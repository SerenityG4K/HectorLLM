'use strict'

// Skills de Hector Code, au format de Claude Code : un dossier par skill, avec un
// SKILL.md (en-tête YAML facultatif + instructions en Markdown) et d'éventuels fichiers
// annexes (scripts, modèles, références) que le modèle lit à la demande.
//
// Sources, de la plus prioritaire à la moins prioritaire (un doublon est ignoré) :
//   <projet>/.hector/skills/<nom>/SKILL.md
//   <projet>/.claude/skills/<nom>/SKILL.md   (compatibilité Claude Code)
//   <dataDir>/skills/<nom>/SKILL.md          (skills de l'utilisateur, toutes sessions)
//
// Le modèle invoque un skill avec l'outil Skill (tools/skill.js) ; l'utilisateur avec
// /nom : ce module est aussi un greffon de commandes (commands(root), lu par
// commands.js), qui ajoute /skills. SKILL.md est relu à chaque invocation ; un cache
// invalidé par date de modification et taille évite de le reparser à chaque tour.
// Textes d'interface en français, textes destinés au modèle en anglais.

const fs = require('node:fs')
const path = require('node:path')
const { parseFrontmatter, expandCommand, splitArgs, BUILTIN_COMMANDS } = require('./commands')
const { isInside, toPosix, displayPath } = require('./paths')

const MAX_SKILL_BYTES = 256 * 1024
const MAX_SKILLS_PER_DIR = 200
const MAX_NAME = 64
const MAX_DESCRIPTION = 1024
const MAX_TOOLS = 50
const MAX_CACHE = 1000
const MAX_FILES_LISTED = 40
const MAX_SHELL_COMMANDS = 20
// Nom de skill : lettres (accents compris), chiffres et « _ . : - », sans séparateur de chemin.
const NAME_RE = /^[\p{L}\p{N}][\p{L}\p{N}_.:-]*$/u

const REPLY_LANGUAGE = "Write your final answer in the user's language (the language of their previous messages; French if there are none)."

// ---------------------------------------------------------------------------
// Utilitaires

function safeDataDir() {
  try { return require('../database').dataDir() } catch { return null }
}

function realPath(p) {
  try { return fs.realpathSync.native(p) } catch { return null }
}

/**
 * Texte d'un fichier : UTF-8 (BOM facultatif) ou UTF-16 avec BOM — ce qu'écrit
 * `Out-File` de Windows PowerShell 5.1 ; null si binaire.
 */
function decodeText(buf) {
  const even = (start) => start + ((buf.length - start) & ~1)
  if (buf[0] === 0xff && buf[1] === 0xfe) return buf.subarray(2, even(2)).toString('utf16le')
  if (buf[0] === 0xfe && buf[1] === 0xff) return Buffer.from(buf.subarray(2, even(2))).swap16().toString('utf16le')
  if (buf.subarray(0, 8192).includes(0)) return null
  return buf.toString('utf8').replace(/^﻿/, '')
}

/** Valeur d'une clé d'en-tête quelle que soit sa graphie (allowed-tools, allowed_tools, allowedTools). */
function pick(data, name) {
  const want = name.replace(/[-_\s]/g, '').toLowerCase()
  for (const [k, v] of Object.entries(data || {})) {
    if (k.replace(/[-_\s]/g, '').toLowerCase() === want) return v
  }
  return undefined
}

function str(value) {
  if (value == null) return ''
  if (Array.isArray(value)) return value.map((v) => String(v)).join(', ').trim()
  return String(value).trim()
}

function clip(text, max) {
  const s = String(text ?? '')
  return s.length > max ? `${s.slice(0, max - 1).trimEnd()}…` : s
}

/** Texte sur une ligne (descriptions en bloc YAML « > » ou « | »). */
function oneLine(text) {
  return String(text ?? '').replace(/\s+/g, ' ').trim()
}

const isTrue = (v) => v === true || /^(true|yes|oui|on|1)$/i.test(str(v))
const isFalse = (v) => v === false || /^(false|no|non|off|0)$/i.test(str(v))

/** Première ligne non vide d'un corps Markdown (description de repli). */
function firstLine(body, max = 200) {
  const line = String(body || '').split('\n').map((l) => l.replace(/^#+\s*/, '').trim()).find(Boolean) || ''
  return clip(line, max)
}

function cleanName(value) {
  const s = str(value).replace(/\s+/g, '-')
  return s.length <= MAX_NAME && NAME_RE.test(s) ? s : ''
}

/** Découpe aux séparateurs situés hors parenthèses (« Bash(git add:*) » reste entier). */
function splitTop(text, isSep) {
  const out = []
  let depth = 0
  let start = 0
  for (let i = 0; i < text.length; i++) {
    const ch = text[i]
    if (ch === '(') depth++
    else if (ch === ')') depth = Math.max(0, depth - 1)
    else if (depth === 0 && isSep(ch)) {
      out.push(text.slice(start, i))
      start = i + 1
    }
  }
  out.push(text.slice(start))
  return out.map((s) => s.trim()).filter(Boolean)
}

/**
 * allowed-tools : « Read, Grep, Bash(git add:*) », « Read Grep » ou liste YAML.
 * Informatif dans Hector Code (affiché, et cité au modèle comme outils à privilégier).
 * @returns {string[]|null}
 */
function parseToolList(value) {
  if (value == null || value === '' || value === false) return null
  let items = Array.isArray(value)
    ? value.map((v) => String(v ?? '').trim()).filter(Boolean)
    : splitTop(String(value), (c) => c === ',')
  if (!Array.isArray(value) && items.length === 1) items = splitTop(items[0], (c) => /\s/.test(c))
  const out = [...new Set(items.map((s) => clip(s, 200)))].slice(0, MAX_TOOLS)
  return out.length ? out : null
}

function code(text) {
  const s = String(text ?? '')
  const ticks = s.includes('`') ? '``' : '`'
  return `${ticks}${ticks.length > 1 ? ' ' : ''}${s}${ticks.length > 1 ? ' ' : ''}${ticks}`
}

function cell(text) {
  return String(text ?? '').replace(/\|/g, '\\|').replace(/\r?\n/g, ' ')
}

// ---------------------------------------------------------------------------
// Lecture (cache invalidé par date de modification et taille)

const cache = new Map()

/** En-tête et corps d'un SKILL.md ({ data, body }) ; null si absent, trop gros ou binaire. */
function readSkillFile(file) {
  let st
  try { st = fs.statSync(file) } catch { cache.delete(file); return null }
  if (!st.isFile() || st.size > MAX_SKILL_BYTES) return null
  const hit = cache.get(file)
  if (hit && hit.mtimeMs === st.mtimeMs && hit.size === st.size) return hit.parsed
  let text
  try { text = decodeText(fs.readFileSync(file)) } catch { return null }
  if (text == null) return null
  const parsed = parseFrontmatter(text)
  if (cache.size >= MAX_CACHE) cache.clear()
  cache.set(file, { mtimeMs: st.mtimeMs, size: st.size, parsed })
  return parsed
}

// ---------------------------------------------------------------------------
// Découverte

/** Dossiers de skills, du plus prioritaire au moins prioritaire. */
function skillSources(root) {
  const out = []
  if (root) {
    // `jail` : un lien symbolique d'un dépôt ne sort pas du projet.
    out.push({ dir: path.join(root, '.hector', 'skills'), source: 'project', origin: '.hector', jail: root })
    out.push({ dir: path.join(root, '.claude', 'skills'), source: 'project', origin: '.claude', jail: root })
  }
  const data = safeDataDir()
  if (data) out.push({ dir: path.join(data, 'skills'), source: 'user', origin: 'user', jail: null })
  return out
}

/** SKILL.md d'un dossier de skill (casse tolérée sur les systèmes sensibles à la casse). */
function findSkillFile(folder) {
  const direct = path.join(folder, 'SKILL.md')
  try {
    if (fs.statSync(direct).isFile()) return direct
  } catch { /* absent, ou écrit avec une autre casse */ }
  let entries
  try { entries = fs.readdirSync(folder, { withFileTypes: true }) } catch { return null }
  const hit = entries.find((e) => e.name.toLowerCase() === 'skill.md')
  if (!hit) return null
  const file = path.join(folder, hit.name)
  try { return fs.statSync(file).isFile() ? file : null } catch { return null }
}

function buildSkill({ file, folder, folderName, source, origin }) {
  const parsed = readSkillFile(file)
  if (!parsed) return null
  const { data, body } = parsed
  const content = String(body || '').trim()
  if (!content) return null
  const name = cleanName(pick(data, 'name')) || cleanName(folderName)
  if (!name) return null
  const hint = pick(data, 'argument-hint')
  const fork = str(pick(data, 'context')).toLowerCase() === 'fork'
  return {
    name,
    description: clip(str(pick(data, 'description')) || firstLine(content) || `Skill ${name}`, MAX_DESCRIPTION),
    whenToUse: clip(str(pick(data, 'when_to_use')), MAX_DESCRIPTION) || null,
    // « argument-hint: [fichier] » est une liste YAML d'un élément : on rend le texte écrit.
    argumentHint: hint ? clip(Array.isArray(hint) ? `[${hint.join(', ')}]` : String(hint).trim(), 200) || null : null,
    allowedTools: parseToolList(pick(data, 'allowed-tools')),
    model: clip(str(pick(data, 'model')), 100) || null,
    disableModelInvocation: isTrue(pick(data, 'disable-model-invocation')),
    userInvocable: !isFalse(pick(data, 'user-invocable')),
    context: fork ? 'fork' : null,
    agent: fork ? clip(str(pick(data, 'agent')), 100) || null : null,
    source,
    origin,
    path: file,
    dir: folder,
    body: content,
  }
}

function scanSource({ dir, source, origin, jail }) {
  let entries
  try { entries = fs.readdirSync(dir, { withFileTypes: true }) } catch { return [] }
  entries.sort((a, b) => a.name.localeCompare(b.name))
  const realJail = jail ? realPath(jail) || path.resolve(jail) : null
  const out = []
  for (const e of entries) {
    if (out.length >= MAX_SKILLS_PER_DIR) break
    if (e.name.startsWith('.')) continue
    const folder = path.join(dir, e.name)
    let isDir = e.isDirectory()
    if (!isDir && e.isSymbolicLink()) {
      try { isDir = fs.statSync(folder).isDirectory() } catch { continue }
    }
    if (!isDir) continue
    const file = findSkillFile(folder)
    if (!file) continue
    if (realJail) {
      // Lien (fichier ou dossier, jonction comprise) vers l'extérieur du dépôt : ignoré.
      const real = realPath(file)
      if (!real || !isInside(real, realJail)) continue
    }
    const skill = buildSkill({ file, folder, folderName: e.name, source, origin })
    if (skill) out.push(skill)
  }
  return out
}

/**
 * Skills disponibles, du plus prioritaire au moins prioritaire (projet .hector, projet
 * .claude, utilisateur) ; un nom déjà pris (casse ignorée) est ignoré.
 * @returns {{ name, description, whenToUse, argumentHint, allowedTools: string[]|null, model,
 *   disableModelInvocation, userInvocable, context: 'fork'|null, agent, source: 'project'|'user',
 *   origin: '.hector'|'.claude'|'user', path, dir, body }[]}
 */
function listSkills(root) {
  const out = []
  const taken = new Set()
  for (const src of skillSources(root)) {
    for (const skill of scanSource(src)) {
      const key = skill.name.toLowerCase()
      if (taken.has(key)) continue
      taken.add(key)
      out.push(skill)
    }
  }
  return out
}

const keyOf = (s) => String(s ?? '').trim().toLowerCase().replace(/[\s_]+/g, '-')
const looseOf = (s) => String(s ?? '').toLowerCase().replace(/[^\p{L}\p{N}]/gu, '')

/** Nom demandé nettoyé : guillemets, « /nom », chemin « …/nom/SKILL.md ». */
function cleanRequestedName(value) {
  let s = String(value ?? '').trim().replace(/^["'`]+|["'`]+$/g, '').trim()
  const m = /([^\\/]+)[\\/]+skill\.md$/i.exec(s)
  if (m) s = m[1]
  return s.replace(/^\/+/, '').trim()
}

/** Élément d'une liste ({ name }) par nom approximatif (casse, espaces/soulignés, ponctuation). */
function findByName(list, name) {
  const wanted = cleanRequestedName(name)
  if (!wanted) return null
  const loose = looseOf(wanted)
  return list.find((s) => s.name === wanted)
    || list.find((s) => s.name.toLowerCase() === wanted.toLowerCase())
    || list.find((s) => keyOf(s.name) === keyOf(wanted))
    || (loose ? list.find((s) => looseOf(s.name) === loose) : null)
    || null
}

/** Skill par nom (« /Deploy », « deploy », « code review » → code-review…) ; null si inconnu. */
function getSkill(name, root) {
  return findByName(listSkills(root), name)
}

// ---------------------------------------------------------------------------
// Développement du contenu

const DIR_MARK = ''
const SESSION_MARK = ''
const HIGH_ARG_RE = /(\d+)/g

/**
 * Substitue les variables d'un skill en une seule passe (un « $1 » écrit dans les
 * arguments n'est pas réinterprété) : $ARGUMENTS, $1…$9 (expandCommand de commands.js :
 * sans marqueur, les arguments sont ajoutés à la fin), $ARGUMENTS[N] (à partir de 0) et
 * ${HECTOR_SKILL_DIR} / ${CLAUDE_SKILL_DIR}, ${HECTOR_SESSION_ID} / ${CLAUDE_SESSION_ID}.
 * Un skill qui utilise $0 numérote ses arguments à partir de zéro (convention des skills
 * de Claude Code : $0 = premier argument) ; sinon $1 est le premier (commandes).
 */
function expandSkill(body, args, { dir = '', sessionId = '' } = {}) {
  const raw = String(body ?? '')
  const text = String(args ?? '').trim()
  const argv = splitArgs(text)
  const zeroBased = /\$0(?!\d)/.test(raw)
  const prepared = raw
    .replace(/\$\{(?:HECTOR|CLAUDE)_SKILL_DIR\}/g, DIR_MARK)
    .replace(/\$\{(?:HECTOR|CLAUDE)_SESSION_ID\}/g, SESSION_MARK)
    .replace(/\$ARGUMENTS\[(\d+)\]|\$(\d)(?!\d)/g, (m, index, n) => {
      const i = index !== undefined ? Number(index) : zeroBased ? Number(n) : Number(n) - 1
      if (!(i >= 0)) return m
      // $1…$9 pour expandCommand ; au-delà, un repère remplacé après coup.
      return i <= 8 ? `$${i + 1}` : `${i}`
    })
  return expandCommand(prepared, text)
    .replace(HIGH_ARG_RE, (_, i) => argv[Number(i)] ?? '')
    .split(DIR_MARK).join(toPosix(dir))
    .split(SESSION_MARK).join(String(sessionId || ''))
}

/**
 * Commandes « !`commande` » (et blocs « ```! ») des skills de Claude Code, exécutées par
 * Claude Code avant le chargement du skill. Hector Code ne les exécute pas : il les
 * laisse telles quelles et demande au modèle de les lancer lui-même au besoin.
 */
function shellCommandsIn(text) {
  const s = String(text || '')
  const out = []
  for (const m of s.matchAll(/^```!\s*\n([\s\S]*?)\n```/gm)) out.push(m[1].trim())
  for (const m of s.matchAll(/(^|[^\w`])!`([^`\n]+)`/gm)) out.push(m[2].trim())
  return [...new Set(out.filter(Boolean))].slice(0, MAX_SHELL_COMMANDS)
}

/** Fichiers annexes d'un skill (chemins relatifs, profondeur 2, bornés) ; SKILL.md exclu. */
function supportingFiles(dir, max = MAX_FILES_LISTED) {
  const files = []
  let more = false
  const walk = (current, rel, depth) => {
    let entries
    try { entries = fs.readdirSync(current, { withFileTypes: true }) } catch { return }
    entries.sort((a, b) => a.name.localeCompare(b.name))
    for (const e of entries) {
      if (e.name.startsWith('.') || e.name === 'node_modules' || e.name === '__pycache__') continue
      if (!rel && e.name.toLowerCase() === 'skill.md') continue
      if (files.length >= max) {
        more = true
        return
      }
      const relName = rel ? `${rel}/${e.name}` : e.name
      // Les liens ne sont pas suivis (boucles, sorties du dossier) : listés comme fichiers.
      if (e.isDirectory()) {
        if (depth >= 1) files.push(`${relName}/`)
        else walk(path.join(current, e.name), relName, depth + 1)
      } else {
        files.push(relName)
      }
    }
  }
  walk(dir, '', 0)
  return { files, more }
}

function shellToolName(shellInfo) {
  if (shellInfo && shellInfo.bash) return 'Bash'
  if (shellInfo && shellInfo.powershell) return 'PowerShell'
  return null
}

/** Notes jointes au contenu d'un skill (commandes non exécutées, outils à privilégier). */
function skillNotes(skill, content, { shellTool = null } = {}) {
  const notes = []
  const commands = shellCommandsIn(content)
  if (commands.length) {
    notes.push(`Note: this skill contains shell commands written as !\`command\`, which Claude Code runs before loading a skill. Hector Code does not run them automatically: they appear above exactly as written. If you need their output, run them yourself with the ${shellTool || 'Bash or PowerShell'} tool, then use the results where the skill refers to them:\n${commands.map((c) => `- ${c}`).join('\n')}`)
  }
  if (skill.allowedTools) {
    notes.push(`Tools this skill is designed to use (allowed-tools): ${skill.allowedTools.join(', ')}. Prefer them for this task; every call still goes through the usual permission checks.`)
  }
  return notes
}

/**
 * Contenu d'un skill prêt à être donné au modèle.
 * @returns {{ content: string, baseDir: string, files: string[], more: boolean, notes: string[] }}
 */
function renderSkill(skill, args, { sessionId = '', shellInfo = null } = {}) {
  const content = expandSkill(skill.body, args, { dir: skill.dir, sessionId })
  const { files, more } = supportingFiles(skill.dir)
  return { content, baseDir: toPosix(skill.dir), files, more, notes: skillNotes(skill, content, { shellTool: shellToolName(shellInfo) }) }
}

/** « Base directory for this skill: … » et fichiers annexes. */
function baseLines(rendered) {
  const lines = [`Base directory for this skill: ${rendered.baseDir}`]
  if (rendered.files.length) {
    lines.push(`Supporting files in this directory (read them with Read when the instructions refer to them): ${rendered.files.join(', ')}${rendered.more ? ', …' : ''}`)
  }
  return lines
}

// ---------------------------------------------------------------------------
// Commandes /nom et /skills (greffon de commands.js)

function sessionRootOf(ctx, fallback) {
  return (ctx && (ctx.root || (ctx.session && ctx.session.root))) || fallback || null
}

/** Message envoyé au modèle quand l'utilisateur tape /nom (skill exécuté dans la conversation). */
function userSkillPrompt(skill, args, ctx = {}) {
  const rendered = renderSkill(skill, args, {
    sessionId: (ctx.session && ctx.session.id) || '',
    shellInfo: (ctx.info && (ctx.info.shellInfo || ctx.info.shells)) || null,
  })
  const head = [`<command-name>/${skill.name}</command-name>`]
  if (args) head.push(`<command-args>${args}</command-args>`)
  head.push(`The user invoked the skill /${skill.name}${args ? ` with the arguments: ${args}` : ''}. The skill is loaded below: follow its instructions now to handle the request. Do not call the Skill tool for "${skill.name}": it is already loaded.`)
  const parts = [head.join('\n'), baseLines(rendered).join('\n'), rendered.content, ...rendered.notes]
  if (skill.context === 'fork') parts.push('This skill is configured to run in a separate subagent, but it can only be invoked by the user: carry out its instructions yourself.')
  parts.push(REPLY_LANGUAGE)
  return parts.join('\n\n')
}

/** /nom d'un skill « context: fork » : le modèle le lance avec l'outil Skill (sous-agent). */
function forkCommandPrompt(skill, args) {
  const call = JSON.stringify(args ? { skill: skill.name, args } : { skill: skill.name })
  const head = [`<command-name>/${skill.name}</command-name>`]
  if (args) head.push(`<command-args>${args}</command-args>`)
  head.push(`The user invoked the skill /${skill.name}${args ? ` with the arguments: ${args}` : ''}. This skill runs in a separate subagent: call the Skill tool now with ${call}, then give the user the conclusions of the subagent's report.`)
  return [head.join('\n'), REPLY_LANGUAGE].join('\n\n')
}

function resolveSkillCommand(name, args, ctx = {}, rootParam = null) {
  const root = sessionRootOf(ctx, rootParam)
  const skill = getSkill(name, root)
  if (!skill || !skill.userInvocable) {
    return { type: 'error', message: `Skill introuvable : /${name} (son SKILL.md a-t-il été déplacé ou supprimé ?). Tapez /skills pour la liste.` }
  }
  const text = String(args ?? '').trim()
  const display = `/${skill.name}${text ? ` ${text}` : ''}`
  if (skill.context === 'fork' && !skill.disableModelInvocation) {
    return { type: 'prompt', text: forkCommandPrompt(skill, text), display, kind: 'command' }
  }
  return { type: 'prompt', text: userSkillPrompt(skill, text, ctx), display, kind: 'command' }
}

const ORIGIN_LABELS = { '.hector': 'projet (.hector)', '.claude': 'projet (.claude)', user: 'utilisateur' }

function invocationLabel(s) {
  if (s.userInvocable && !s.disableModelInvocation) return `vous (/${s.name}) et Hector`
  if (s.userInvocable) return `vous seulement (/${s.name})`
  if (!s.disableModelInvocation) return 'Hector seulement'
  return 'désactivé (ni /nom, ni Hector)'
}

function optionsLabel(s) {
  const out = []
  if (s.context === 'fork') out.push(`sous-agent ${s.agent || 'general-purpose'}`)
  if (s.allowedTools) out.push(`outils : ${s.allowedTools.join(', ')}`)
  if (s.model) out.push(`modèle ${s.model} (ignoré)`)
  return out.join(' · ') || '—'
}

function skillDetails(s, root) {
  const lines = [`**${s.userInvocable ? '/' : ''}${s.name}**${s.argumentHint ? ' ' + code(s.argumentHint) : ''} — ${oneLine(s.description)}`, '']
  if (s.whenToUse) lines.push(`- **Quand l’utiliser** : ${oneLine(s.whenToUse)}`)
  lines.push(`- **Source** : ${ORIGIN_LABELS[s.origin] || s.source} — ${code(s.path)}`)
  lines.push(`- **Invocation** : ${invocationLabel(s)}`)
  lines.push(`- **Exécution** : ${s.context === 'fork' ? `dans un sous-agent ${code(s.agent || 'general-purpose')}, qui renvoie son rapport` : 'dans la conversation'}`)
  if (s.allowedTools) lines.push(`- **Outils à privilégier** (${code('allowed-tools')}, indicatif) : ${s.allowedTools.map(code).join(', ')}`)
  if (s.model) lines.push(`- **Modèle demandé** : ${code(s.model)} — ignoré : Hector Code garde le modèle de la session.`)
  const { files, more } = supportingFiles(s.dir)
  if (files.length) lines.push(`- **Fichiers annexes** : ${files.map(code).join(', ')}${more ? ', …' : ''}`)
  if (root && s.source === 'project') lines.push(`- **Dossier** : ${code(displayPath(s.dir, root))}`)
  return lines.join('\n')
}

function creationHelp() {
  const data = safeDataDir()
  const userPath = data ? path.join(data, 'skills', '<nom>', 'SKILL.md') : 'skills/<nom>/SKILL.md du dossier de données'
  return [
    '**Créer un skill**',
    '',
    `Un skill est un dossier contenant un fichier ${code('SKILL.md')} : un en-tête, puis les instructions (Markdown) qu’Hector suit quand le skill est invoqué. Placez-le dans :`,
    `- ${code('.hector/skills/<nom>/SKILL.md')} du projet (${code('.claude/skills/')} est aussi lu, pour la compatibilité avec Claude Code) ;`,
    `- ${code(userPath)} pour toutes vos sessions.`,
    'En cas de doublon, le projet (.hector, puis .claude) l’emporte sur vos skills personnels ; une commande intégrée garde toujours son nom.',
    '',
    '```markdown',
    '---',
    'name: mon-skill',
    'description: Ce que fait le skill et quand s’en servir (Hector la lit pour décider de l’invoquer)',
    'argument-hint: [fichier]',
    '---',
    'Instructions à suivre. $ARGUMENTS reçoit les arguments de /mon-skill.',
    '```',
    '',
    'Champs facultatifs de l’en-tête :',
    `- ${code('when_to_use')} : situations où l’invoquer (ajoutées à la description) ;`,
    `- ${code('allowed-tools')} : outils à privilégier (indicatif : les autorisations habituelles s’appliquent) ;`,
    `- ${code('disable-model-invocation: true')} : invocable seulement par vous, avec /nom ;`,
    `- ${code('user-invocable: false')} : invocable seulement par Hector (pas de /nom) ;`,
    `- ${code('context: fork')} et ${code('agent: <type>')} (general-purpose par défaut) : exécuté par un sous-agent, qui renvoie son rapport ;`,
    `- ${code('model')} : ignoré par Hector Code.`,
    '',
    `Dans les instructions, ${code('$ARGUMENTS')} reçoit tous les arguments, ${code('$1')}…${code('$9')} ou ${code('$ARGUMENTS[0]')}… chacun d’eux (si le skill utilise ${code('$0')}, la numérotation part de zéro, comme dans Claude Code) et ${code('${HECTOR_SKILL_DIR}')} (ou ${code('${CLAUDE_SKILL_DIR}')}) le dossier du skill. Hector lit au besoin les fichiers annexes du dossier (scripts, modèles, références). Les commandes ${code('!`commande`')} ne sont pas exécutées d’office : Hector les lance lui-même s’il en a besoin.`,
  ]
}

/** Contenu de /skills (liste et aide) ou de /skills <nom> (détails d'un skill). */
function skillsMarkdown(args, ctx = {}, rootParam = null) {
  const root = sessionRootOf(ctx, rootParam)
  const list = listSkills(root)
  const wanted = String(args ?? '').trim()
  if (wanted) {
    const found = findByName(list, wanted)
    if (found) return skillDetails(found, root)
    const known = list.length ? `Skills disponibles : ${list.map((s) => code(s.name)).join(', ')}.` : 'Aucun skill pour ce projet.'
    return `Skill inconnu : ${code(wanted)}. ${known} Tapez ${code('/skills')} pour la liste et l’aide.`
  }
  const lines = ['**Skills**', '']
  if (list.length) {
    lines.push('| Skill | Description | Source | Invocation | Options | Fichier |', '| --- | --- | --- | --- | --- | --- |')
    for (const s of list) {
      lines.push(`| ${cell(code((s.userInvocable ? '/' : '') + s.name + (s.argumentHint ? ' ' + s.argumentHint : '')))} | ${cell(clip(oneLine(s.description), 160))} | ${ORIGIN_LABELS[s.origin] || s.source} | ${cell(invocationLabel(s))} | ${cell(optionsLabel(s))} | ${cell(code(displayPath(s.path, root)))} |`)
    }
    lines.push('', `Hector invoque de lui-même les skills dont la description correspond à votre demande ; ${code('/<nom> [arguments]')} en lance un directement, ${code('/skills <nom>')} en affiche le détail.`)
  } else {
    lines.push('Aucun skill pour ce projet.')
  }
  lines.push('', ...creationHelp())
  return lines.join('\n')
}

/**
 * Greffon de commandes (commands.js) : /skills, puis un /nom par skill invocable par
 * l'utilisateur. Les commandes intégrées gardent la priorité (commands.js s'en charge).
 */
function commands(root) {
  const list = [{
    name: 'skills',
    description: 'Lister les skills (instructions spécialisées) et expliquer comment en créer',
    argumentHint: '[skill]',
    source: 'builtin',
    resolve: (args, ctx) => ({ type: 'info', markdown: skillsMarkdown(args, ctx || {}, root) }),
  }]
  for (const skill of listSkills(root)) {
    if (!skill.userInvocable) continue
    list.push({
      name: skill.name,
      description: clip(oneLine(skill.description), 300),
      argumentHint: skill.argumentHint,
      source: skill.source,
      path: skill.path,
      kind: 'skill',
      resolve: (args, ctx) => resolveSkillCommand(skill.name, args, ctx || {}, root),
    })
  }
  return list
}

/** Commande intégrée de ce nom (« /help », « clear »…), ou null. */
function builtinCommand(name) {
  const n = cleanRequestedName(name).toLowerCase()
  return BUILTIN_COMMANDS.find((c) => c.name === n || (c.aliases || []).includes(n)) || (n === 'skills' ? { name: 'skills' } : null)
}

module.exports = {
  commands,
  listSkills,
  getSkill,
  findByName,
  cleanRequestedName,
  expandSkill,
  renderSkill,
  baseLines,
  shellCommandsIn,
  supportingFiles,
  parseToolList,
  skillsMarkdown,
  resolveSkillCommand,
  builtinCommand,
  pick,
  isTrue,
  oneLine,
  clip,
  REPLY_LANGUAGE,
}
