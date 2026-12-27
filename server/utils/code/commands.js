'use strict'

// Commandes slash de Hector Code : intégrées (/help, /init, /review…) et
// personnalisées (fichiers Markdown façon Claude Code : <root>/.hector/commands,
// <dataDir>/commands et, par compatibilité, <root>/.claude/commands).
//
// resolveInput() est l'unique aiguillage d'une saisie : elle part au modèle
// (prompt), s'exécute directement (« !commande »), s'ajoute à HECTOR.md
// (« #note »), déclenche une compaction, affiche une information, revient à
// l'interface (commandes « client ») ou produit une erreur lisible. Textes UI en
// français, prompts destinés au modèle en anglais (étapes numérotées courtes et
// livrable explicite : ils doivent tenir sur un modèle local de 9B).

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { normalizeInputPath, samePath, displayPath, isInside } = require('./paths')
const { MODES } = require('./settings')

// ---------------------------------------------------------------------------
// Prompts des commandes intégrées (adaptés de Claude Code)

const REPLY_LANGUAGE = "Write your final answer in the user's language (the language of their previous messages; French if there are none)."

const INIT_PROMPT = `Analyze this codebase and write a HECTOR.md file for it. Future Hector Code sessions in this repository read this file first: it must help them be productive quickly.

Steps:
1. Look at the project layout: list the project root with the shell (ls, or Get-ChildItem in PowerShell).
2. Read the documentation and manifests that exist: README*, package.json, pyproject.toml, Cargo.toml, go.mod, Makefile…, the CI workflows (.github/workflows/), and the instructions written for other coding agents (CLAUDE.md, AGENTS.md, .cursorrules, .cursor/rules/, .github/copilot-instructions.md).
3. Read the main entry points and a few representative modules to understand the architecture. Search with Grep, and find files by name with the shell, instead of reading every file; in a large codebase, use the Agent tool with the Explore agent.
4. Write the file with the Write tool, following "Content" and "Rules" below. If HECTOR.md already exists, Read it first and improve it with Edit instead: keep what is correct, fix what is outdated, add what is missing.
5. Reply with 2-3 sentences summarizing what HECTOR.md contains, or what you changed in it. ${REPLY_LANGUAGE}

Content:
- The commands used to develop: install, build, lint, run the tests, run a single test.
- The high-level architecture: the "big picture" that takes several files to understand (the main modules, how they fit together, where the data flows).
- What is not obvious from the code: conventions, gotchas, the required environment, platform specifics (for example Windows shells), anything a newcomer would get wrong.
- The important parts of the README and of the other agents' instructions.

Rules:
- Start the file with exactly these lines:
\`\`\`
# HECTOR.md

This file provides guidance to Hector Code (the coding agent of HectorLLM) when working with code in this repository.
\`\`\`
- Only write what you found in the files you read: never invent a command, a script, or a section such as "Common Development Tasks", "Tips for Development" or "Support and Documentation".
- Keep it concise (usually under 150 lines) and don't repeat yourself.
- Leave out what is easy to discover (a list of every file or component) and generic advice ("write unit tests", "provide helpful error messages", "never commit secrets").
- Write it in the language of the project's existing documentation (English if there is none).`

const REVIEW_PROMPT = `You are an expert code reviewer. Review the changes given by the "Review target" at the end and report your findings. Do not modify any files.

Steps:
1. Get the changes:
   - a pull request number or URL: run \`gh pr view <number>\` for its description and \`gh pr diff <number>\` for its diff. If \`gh\` is not installed or not authenticated, say so and stop.
   - a branch name: run \`git log --oneline <main>..<branch>\` and \`git diff <main>...<branch>\`, where <main> is the main branch.
   - nothing: run \`git status\` and \`git diff HEAD\` (staged and unstaged changes), and read the untracked files that belong to the change. If there are no local changes, review the commits of the current branch that are not on the main branch. If there is still nothing, say that there is nothing to review and stop.
2. For each changed file, Read the code around the changed lines until you understand what the change does. Never judge code you have not read.
3. Check the changes for: correctness (logic errors, edge cases, error handling), the project's conventions, performance, test coverage, and security (injection, secrets, unsafe input handling).
4. Keep only the issues you can point to in the code: Read the lines again and make sure of how each one fails. If the change looks good, say so.
5. Write the review as your final answer, in two parts:
   - First call ReportFindings once with every verified issue, most severe first (an empty list if there is none). For each one: file, line, summary (what is wrong and a concrete fix), failure_scenario (the input or sequence that makes it fail, and the consequence), severity ("important": a bug or risk introduced by the change; "pre_existing": a real problem in the code it touches that was already there; "nit": style or minor maintainability), a kebab-case category (e.g. logic-error, missing-test) and verdict ("CONFIRMED" if you traced the failure in the code, "PLAUSIBLE" otherwise). If ReportFindings is not available, list them in your answer as \`file_path:line_number\` bullets instead.
   - Then a short summary: what the change does in 2-4 sentences, your overall verdict, the most important issues, and what the tests cover or miss. Do not repeat every finding: the user sees them as a list.
Keep it concise. ${REPLY_LANGUAGE}`

const SECURITY_REVIEW_PROMPT = `You are a senior security engineer. Do a focused security review of the pending changes in this repository and report only high-confidence vulnerabilities that these changes introduce. This is not a general code review. Do not modify any files.

Steps:
1. Get the changes with read-only commands: \`git status\`, \`git diff HEAD\` (uncommitted changes) and, if the current branch has commits that are not on the main branch, \`git log --oneline <main>..HEAD\` and \`git diff <main>...HEAD\`. If there are no changes, say so and stop.
2. Understand the existing security model: frameworks, sanitization and validation helpers, authentication middleware (Grep, Read).
3. Examine only the code added or modified by these changes, for the categories listed below. Trace untrusted input from where it enters to sensitive sinks (queries, shell commands, file paths, HTML output, deserialization…).
4. For each candidate, Read the surrounding code to confirm that it is reachable and exploitable. Drop it unless you are at least 80% confident: missing a theoretical issue is better than reporting a false positive.
5. Write the report as your final answer: first call ReportFindings once with the confirmed vulnerabilities, most severe first, as described below (an empty list if there is none); then write a short summary of what you checked and found.

Categories to examine:
- Input validation: SQL/NoSQL injection, command injection, path traversal, template injection, XXE, LDAP/XPath injection.
- Authentication and authorization: bypasses, privilege escalation, broken session handling, insecure direct object references.
- Cryptography and secrets: hard-coded keys, tokens or passwords; weak algorithms; predictable randomness; disabled certificate validation.
- Code execution: deserialization of untrusted data, eval of user input, unsafe YAML/pickle loading, prototype pollution.
- Data exposure: sensitive data in logs or responses, debug endpoints, overly permissive CORS.
- Web: cross-site scripting (reflected, stored, DOM), server-side request forgery, open redirects, CSRF where relevant.

Do not report: denial of service or resource exhaustion, missing rate limiting, secrets stored on disk that are otherwise protected, theoretical race conditions, outdated dependencies, missing hardening without a concrete vulnerability, issues only in tests or documentation, log spoofing, regex denial of service, memory safety issues in memory-safe languages, missing authorization checks in client-side code only, user-controlled content in AI prompts.

ReportFindings fields, for each vulnerability:
- file and line: where the vulnerable code is.
- summary: the vulnerability and the recommended fix.
- failure_scenario: the exploit scenario (what an attacker sends or does, and what happens).
- severity: "important" for a High or Medium vulnerability introduced by these changes, "pre_existing" for one in the code they touch that was already there. Never "nit": report only high-confidence vulnerabilities.
- category: the kebab-case vulnerability class (e.g. sql-injection, command-injection, path-traversal, xss, ssrf, auth-bypass, hardcoded-secret).
- verdict: "CONFIRMED" if you traced the input to the sink, "PLAUSIBLE" otherwise.
If ReportFindings is not available, write one Markdown block per vulnerability instead (\`file_path:line_number\`, severity, description, exploit scenario, recommendation).

If there are no findings, call ReportFindings with an empty list, write "No high-confidence vulnerabilities found in these changes." and list briefly what you checked. ${REPLY_LANGUAGE}`

// ---------------------------------------------------------------------------
// Commandes intégrées

const BUILTINS = [
  { name: 'help', type: 'info', description: 'Afficher l’aide et la liste des commandes', argumentHint: '[commande]' },
  { name: 'init', type: 'prompt', description: 'Analyser le projet et créer (ou améliorer) HECTOR.md', argumentHint: '[consignes]' },
  { name: 'review', type: 'prompt', description: 'Relire les modifications en cours, une branche ou une pull request', argumentHint: '[n° de PR | branche]', loadTools: ['ReportFindings'] },
  { name: 'security-review', type: 'prompt', description: 'Revue de sécurité des modifications en cours', argumentHint: '[consignes]', loadTools: ['ReportFindings'] },
  { name: 'compact', type: 'compact', description: 'Résumer la conversation pour libérer du contexte', argumentHint: '[consignes de résumé]' },
  { name: 'btw', type: 'client', description: 'Poser une question à côté, sans interrompre le tour ni l’ajouter à la conversation', argumentHint: '<question>' },
  { name: 'clear', type: 'clear', description: 'Vider l’historique et le contexte de la session', aliases: ['reset'] },
  { name: 'new', type: 'client', description: 'Nouvelle session dans le même dossier' },
  { name: 'model', type: 'client', description: 'Changer le modèle de la session', argumentHint: '[modèle]' },
  { name: 'mode', type: 'client', description: 'Afficher ou changer le mode de permission', argumentHint: '[default | auto | plan | bypassPermissions]' },
  { name: 'effort', type: 'client', description: 'Afficher ou changer le niveau de raisonnement du modèle', argumentHint: '[default | none | low | medium | high | xhigh | max]' },
  { name: 'permissions', type: 'info', description: 'Afficher le mode et les règles de permission' },
  { name: 'cost', type: 'info', description: 'Afficher la consommation de jetons de la session', aliases: ['usage'] },
  { name: 'context', type: 'info', description: 'Afficher l’occupation de la fenêtre de contexte' },
  { name: 'status', type: 'info', description: 'Afficher l’état de la session (dossier, modèle, mode, git…)' },
  { name: 'todos', type: 'info', description: 'Afficher la liste de tâches en cours' },
  { name: 'memory', type: 'info', description: 'Afficher les fichiers mémoire (HECTOR.md) du projet' },
  { name: 'tasks', type: 'info', description: 'Lister les tâches en arrière-plan (commandes, agents, moniteurs)', aliases: ['bashes'] },
  { name: 'agents', type: 'info', description: 'Lister les sous-agents disponibles' },
  { name: 'add-dir', type: 'client', description: 'Ajouter un dossier de travail à la session', argumentHint: '[chemin]' },
  { name: 'git', type: 'client', description: 'Ouvrir le panneau Git : modifications, commits, branches' },
  { name: 'rewind', type: 'client', description: 'Revenir à un message précédent (code et/ou conversation)' },
  { name: 'resume', type: 'client', description: 'Reprendre une autre session', aliases: ['continue'] },
  { name: 'export', type: 'client', description: 'Exporter la transcription en Markdown' },
  { name: 'config', type: 'client', description: 'Ouvrir les réglages d’Hector Code', aliases: ['settings'] },
]

// Mêmes libellés que le sélecteur de l'en-tête et la pastille de la zone de saisie.
const MODE_LABELS = {
  default: 'Normal',
  acceptEdits: 'Auto',
  plan: 'Plan',
  bypassPermissions: 'Sans permissions',
}

const MODE_HINTS = {
  default: 'demande avant chaque modification de fichier et chaque commande non sûre',
  acceptEdits: 'modifications de fichiers du projet appliquées sans demander ; les autres actions qui demanderaient votre accord sont jugées par un classifieur (le modèle de la session, ou celui des réglages), qui autorise ce qui est sûr et dans la demande, bloque le reste, et vous repasse la question après 3 blocages de suite',
  plan: 'lecture seule : Hector explore le code et propose un plan avant de modifier quoi que ce soit',
  bypassPermissions: 'tout est exécuté sans demander, sauf ce que vos règles de refus interdisent',
}

// Alias acceptés par /mode (ceux de l'interface compris : ask, modifs, planning, sans).
const MODE_ALIASES = {
  default: 'default', normal: 'default', defaut: 'default', 'défaut': 'default', ask: 'default',
  acceptedits: 'acceptEdits', accept: 'acceptEdits', 'accept-edits': 'acceptEdits', edits: 'acceptEdits', auto: 'acceptEdits', modifs: 'acceptEdits',
  plan: 'plan', planning: 'plan',
  bypasspermissions: 'bypassPermissions', bypass: 'bypassPermissions', 'sans-permissions': 'bypassPermissions', sans: 'bypassPermissions', yolo: 'bypassPermissions',
}

function findBuiltin(name) {
  const n = String(name || '').toLowerCase()
  return BUILTINS.find((c) => c.name === n || (c.aliases || []).includes(n)) || null
}

// Commandes fournies par d'autres modules de Hector Code (skills, tâches planifiées, MCP…).
// Chaque module exporte `commands(root) → [{ name, description, argumentHint?, aliases?,
// source?, path?, resolve(args, ctx) → résolution (même forme que resolveInput) }]`.
// Un module absent ou en erreur ne fournit simplement aucune commande.
const COMMAND_PLUGINS = ['./skills', './scheduler', './mcp']
const pluginWarned = new Set()

function pluginCommands(root) {
  const out = []
  const taken = new Set(BUILTINS.flatMap((c) => [c.name, ...(c.aliases || [])]))
  for (const rel of COMMAND_PLUGINS) {
    let mod = null
    try {
      mod = require(rel)
    } catch (err) {
      const missing = err.code === 'MODULE_NOT_FOUND' && String(err.message).includes(rel.slice(2))
      if (!missing && !pluginWarned.has(rel)) {
        pluginWarned.add(rel)
        console.warn(`[hector-code] commandes ${rel} indisponibles : ${err.message}`)
      }
      continue
    }
    if (typeof mod?.commands !== 'function') continue
    let list = []
    try { list = mod.commands(root) || [] } catch (err) { console.warn(`[hector-code] commandes ${rel} en échec : ${err.message}`) }
    for (const c of Array.isArray(list) ? list : []) {
      if (!c || typeof c.name !== 'string' || typeof c.resolve !== 'function') continue
      const key = c.name.toLowerCase()
      if (taken.has(key)) continue
      taken.add(key)
      out.push(c)
    }
  }
  return out
}

function findPlugin(name, plugins) {
  const n = String(name || '').toLowerCase()
  return plugins.find((c) => c.name.toLowerCase() === n || (c.aliases || []).some((a) => String(a).toLowerCase() === n)) || null
}

// ---------------------------------------------------------------------------
// Markdown à en-tête (commandes et agents personnalisés)

function unquote(value) {
  const v = String(value).trim()
  if (v.length >= 2 && v[0] === '"' && v[v.length - 1] === '"') {
    try { return JSON.parse(v) } catch { return v.slice(1, -1) }
  }
  if (v.length >= 2 && v[0] === "'" && v[v.length - 1] === "'") return v.slice(1, -1).replace(/''/g, "'")
  return v
}

/**
 * En-tête YAML simplifié (clés en minuscules) : `clé: valeur`, chaînes entre
 * guillemets, listes `[a, b]` ou à tirets, blocs `|` et `>`.
 * @returns {{ data: object, body: string }}
 */
function parseFrontmatter(source) {
  // Fins de ligne normalis\u00E9es : le corps (prompt d'une commande ou d'un agent) part en LF.
  const text = String(source || '').replace(/^\uFEFF/, '').replace(/\r\n?/g, '\n')
  const m = /^---[ \t]*\r?\n(?:([\s\S]*?)\r?\n)?---[ \t]*(?:\r?\n|$)/.exec(text)
  if (!m) return { data: {}, body: text }
  const data = {}
  const lines = (m[1] || '').split(/\r?\n/)
  for (let i = 0; i < lines.length; i++) {
    const kv = /^([A-Za-z0-9_-]+)\s*:\s*(.*)$/.exec(lines[i])
    if (!kv) continue
    const key = kv[1].toLowerCase()
    let value = kv[2].trim()
    if (/^[|>][+-]?$/.test(value)) {
      const block = []
      while (i + 1 < lines.length && (/^\s+\S/.test(lines[i + 1]) || !lines[i + 1].trim())) block.push(lines[++i])
      const indent = Math.min(...block.filter((l) => l.trim()).map((l) => l.match(/^\s*/)[0].length), Infinity)
      const stripped = block.map((l) => l.slice(Number.isFinite(indent) ? indent : 0))
      // Bloc replié (>) : lignes d'un paragraphe jointes par une espace, paragraphes par \n.
      // Découpage par lignes plutôt qu'avec /\s*\n\s*/ (quadratique sur de longues espaces).
      const paragraphs = [[]]
      for (const l of stripped.join('\n').trim().split('\n')) {
        if (l.trim()) paragraphs[paragraphs.length - 1].push(l.trim())
        else if (paragraphs[paragraphs.length - 1].length) paragraphs.push([])
      }
      value = value[0] === '|'
        ? stripped.join('\n').trim()
        : paragraphs.filter((p) => p.length).map((p) => p.join(' ')).join('\n')
    } else if (value === '') {
      const items = []
      while (i + 1 < lines.length && /^\s*-\s+/.test(lines[i + 1])) items.push(unquote(lines[++i].replace(/^\s*-\s+/, '')))
      value = items.length ? items : ''
    } else if (/^\[[^[\]]*\]$/.test(value)) {
      // Liste en ligne ; « [pr-number] [priority] » (argument-hint façon Claude Code) reste une chaîne.
      value = value.slice(1, -1).split(',').map((s) => unquote(s)).filter(Boolean)
    } else {
      // Pas de retrait des commentaires « # » : une description « corrige #123 » doit rester entière.
      value = unquote(value)
    }
    data[key] = value
  }
  return { data, body: text.slice(m[0].length) }
}

function realPath(p) {
  try { return fs.realpathSync.native(p) } catch { return null }
}

/**
 * Fichiers .md d'un dossier (récursif, bornés) : [{ file, segments }].
 * `jail` (dossier d'un dépôt) : un lien symbolique qui mène hors de ce dossier n'est
 * suivi que vers un vrai fichier Markdown — `.hector/agents/x.md -> ~/.ssh/id_rsa`
 * ne doit pas finir dans un prompt.
 */
function listMarkdownFiles(dir, { maxDepth = 4, max = 500, jail = null } = {}) {
  const out = []
  const realJail = jail ? realPath(jail) || jail : null
  const allowed = (file) => {
    if (!realJail) return true
    const real = realPath(file)
    return !!real && (isInside(real, realJail) || /\.md$/i.test(real))
  }
  const walk = (current, segments) => {
    if (out.length >= max || segments.length > maxDepth) return
    let entries
    try { entries = fs.readdirSync(current, { withFileTypes: true }) } catch { return }
    entries.sort((a, b) => a.name.localeCompare(b.name))
    for (const e of entries) {
      if (out.length >= max) return
      if (e.name.startsWith('.')) continue
      const full = path.join(current, e.name)
      let isDir = e.isDirectory()
      let isFile = e.isFile()
      if (e.isSymbolicLink()) {
        try { const st = fs.statSync(full); isDir = st.isDirectory(); isFile = st.isFile() } catch { continue }
      }
      if (isDir) walk(full, [...segments, e.name])
      else if (isFile && /\.md$/i.test(e.name) && allowed(full)) out.push({ file: full, segments: [...segments, e.name.replace(/\.md$/i, '')] })
    }
  }
  walk(dir, [])
  return out
}

function readText(file, maxBytes = 256 * 1024) {
  try {
    const st = fs.statSync(file)
    if (!st.isFile() || st.size > maxBytes) return null
    return fs.readFileSync(file, 'utf8')
  } catch {
    return null
  }
}

/** Première ligne non vide d'un corps Markdown (description de repli). */
function firstLine(body, max = 100) {
  const line = String(body || '').split(/\r?\n/).map((l) => l.replace(/^#+\s*/, '').trim()).find(Boolean) || ''
  return line.length > max ? line.slice(0, max - 1) + '…' : line
}

function safeDataDir() {
  try { return require('../database').dataDir() } catch { return null }
}

// ---------------------------------------------------------------------------
// Commandes personnalisées

/** Dossiers de commandes, du plus prioritaire au moins prioritaire. */
function commandDirs(root) {
  const dirs = []
  if (root) {
    dirs.push({ dir: path.join(root, '.hector', 'commands'), source: 'project', jail: root })
    dirs.push({ dir: path.join(root, '.claude', 'commands'), source: 'project', jail: root })
  }
  const data = safeDataDir()
  if (data) dirs.push({ dir: path.join(data, 'commands'), source: 'user', jail: null })
  return dirs
}

/** Commandes personnalisées : [{ name, description, argumentHint, source, path, body }]. */
function loadCustomCommands(root) {
  const out = []
  const taken = new Set(BUILTINS.flatMap((c) => [c.name, ...(c.aliases || [])]))
  for (const { dir, source, jail } of commandDirs(root)) {
    for (const { file, segments } of listMarkdownFiles(dir, { jail })) {
      const name = segments.map((s) => s.trim().replace(/\s+/g, '-')).join(':')
      if (!name || taken.has(name.toLowerCase())) continue
      const text = readText(file)
      if (text == null) continue
      const { data, body } = parseFrontmatter(text)
      if (!body.trim()) continue
      taken.add(name.toLowerCase())
      const hint = data['argument-hint'] ?? data.argumenthint ?? data.argument_hint
      out.push({
        name,
        description: String(typeof data.description === 'string' && data.description.trim() ? data.description.trim() : firstLine(body) || 'Commande personnalisée'),
        // « argument-hint: [message] » est une liste YAML d'un élément : on rend le texte écrit.
        argumentHint: hint ? (Array.isArray(hint) ? `[${hint.join(', ')}]` : String(hint)) : null,
        source,
        path: file,
        body: body.trim(),
      })
    }
  }
  return out
}

/**
 * Liste des commandes pour l'autocomplétion (intégrées puis personnalisées).
 * @returns {{ name, description, argumentHint, source: 'builtin'|'project'|'user', path? }[]}
 */
function listCommands(root) {
  const plugins = pluginCommands(root)
  const pluginNames = new Set(plugins.map((c) => c.name.toLowerCase()))
  return [
    ...BUILTINS.map((c) => ({ name: c.name, description: c.description, argumentHint: c.argumentHint || null, source: 'builtin' })),
    ...plugins.map((c) => ({ name: c.name, description: String(c.description || ''), argumentHint: c.argumentHint || null, source: c.source || 'builtin', ...(c.path ? { path: c.path } : {}), ...(c.kind ? { kind: c.kind } : {}) })),
    ...loadCustomCommands(root).filter((c) => !pluginNames.has(c.name.toLowerCase())).map(({ body, ...c }) => c),
  ]
}

/** Découpe des arguments façon shell (guillemets simples ou doubles). */
function splitArgs(args) {
  const out = []
  const re = /"((?:\\.|[^"\\])*)"|'([^']*)'|(\S+)/g
  let m
  while ((m = re.exec(args))) {
    out.push(m[1] !== undefined ? m[1].replace(/\\(["\\])/g, '$1') : m[2] !== undefined ? m[2] : m[3])
  }
  return out
}

/**
 * Substitue $ARGUMENTS et $1…$9 en une seule passe (un « $1 » contenu dans les
 * arguments n'est pas réinterprété) ; sans marqueur, les arguments sont ajoutés à la fin.
 */
function expandCommand(body, args) {
  const text = String(args ?? '')
  const argv = splitArgs(text)
  let used = false
  let out = String(body ?? '').replace(/\$(?:(ARGUMENTS)\b|([1-9])(?!\d))/g, (_, all, n) => {
    used = true
    return all ? text : argv[Number(n) - 1] ?? ''
  })
  if (!used && text) out = `${out.trimEnd()}\n\nARGUMENTS: ${text}`
  return out.trim()
}

// ---------------------------------------------------------------------------
// Mise en forme (informations affichées dans l'UI)

function fmt(n) {
  return Number.isFinite(n) ? Math.round(n).toLocaleString('fr-FR') : '—'
}

function pct(ratio) {
  return `${Math.round(Math.max(0, ratio) * 100)} %`
}

function bar(ratio, width = 20) {
  const filled = Math.max(0, Math.min(width, Math.round(ratio * width)))
  return '█'.repeat(filled) + '░'.repeat(width - filled)
}

function code(text) {
  const s = String(text ?? '')
  const ticks = s.includes('`') ? '``' : '`'
  return `${ticks}${ticks.length > 1 ? ' ' : ''}${s}${ticks.length > 1 ? ' ' : ''}${ticks}`
}

function cell(text) {
  return String(text ?? '').replace(/\|/g, '\\|').replace(/\r?\n/g, ' ')
}

function modeLabel(mode) {
  return MODES.includes(mode) ? MODE_LABELS[mode] : String(mode || '') || MODE_LABELS.default
}

function sessionRoot(ctx) {
  return ctx.root || (ctx.session && ctx.session.root) || null
}

/**
 * Fournisseur du modèle de la session : { type, label, isLocal } (normalizeProvider de
 * prompt.js), ou null s'il est inconnu. ctx.info.provider (même objet que celui passé au
 * prompt système) fait foi ; sinon il se déduit de settings.providers.
 */
function providerOf(ctx) {
  const { normalizeProvider } = require('./prompt')
  const info = ctx.info || {}
  if (info.provider && typeof info.provider === 'object') return normalizeProvider(info.provider)
  const settings = ctx.settings || {}
  const id = info.providerId || (ctx.session && ctx.session.providerId) || settings.activeProviderId || null
  const cfg = id && Array.isArray(settings.providers) ? settings.providers.find((p) => p && p.id === id) : null
  if (cfg) return normalizeProvider({ type: cfg.type, label: cfg.label || info.providerLabel, baseUrl: cfg.baseUrl, isLocal: cfg.isLocal })
  return info.providerLabel ? normalizeProvider({ label: info.providerLabel }) : null
}

/** « LM Studio (local) », « Anthropic · Claude (cloud) »… ; '' si inconnu. */
function providerText(provider) {
  if (!provider || !provider.label) return ''
  const where = provider.isLocal === true ? ' (local)' : provider.isLocal === false ? ' (cloud)' : ''
  return `${provider.label}${where}`
}

function shellInfoOf(ctx) {
  const info = ctx.info || {}
  const direct = info.shellInfo || info.shells
  if (direct && typeof direct === 'object' && !Array.isArray(direct)) return direct
  try {
    return require('./tools/shell').detectShells()
  } catch {
    return null
  }
}

function describeShells(shellInfo) {
  if (!shellInfo) return 'inconnus'
  const list = []
  if (shellInfo.bash) list.push(`Bash (${code(shellInfo.bash)})`)
  if (shellInfo.powershell) list.push(`PowerShell (${code(shellInfo.powershell)})`)
  return list.length ? list.join(', ') : 'aucun (les commandes sont indisponibles)'
}

/** Règles effectives (permissions.collectRules, sinon repli équivalent). */
function effectiveRules(settings, root, session) {
  const sessionRules = (session && session.allowRules) || []
  try {
    const { collectRules } = require('./permissions')
    if (typeof collectRules === 'function') {
      const rules = collectRules({ settings, root, sessionRules })
      if (rules && Array.isArray(rules.allow) && Array.isArray(rules.deny)) return rules
    }
  } catch { /* module indisponible : repli local ci-dessous */ }
  const codeSettings = (settings && settings.code) || {}
  const perms = codeSettings.permissions || {}
  const projectRules = codeSettings.projectRules || {}
  let project = []
  if (root) {
    const key = Object.keys(projectRules).find((k) => samePath(k, root))
    project = (key && projectRules[key] && projectRules[key].allow) || []
  }
  const strings = (list) => (Array.isArray(list) ? list.filter((r) => typeof r === 'string' && r.trim()) : [])
  return {
    allow: [...strings(perms.allow), ...strings(project), ...strings(sessionRules)],
    deny: [...strings(perms.deny), ...repoDenyRules(root)],
  }
}

/** Refus déclarés par le dépôt (<root>/.hector/settings.json) ; ses autorisations sont ignorées. */
function repoDenyRules(root) {
  if (!root) return []
  const text = readText(path.join(root, '.hector', 'settings.json'), 1024 * 1024)
  if (text == null) return []
  try {
    const deny = JSON.parse(text.replace(/^\uFEFF/, ''))?.permissions?.deny
    return Array.isArray(deny) ? deny.filter((r) => typeof r === 'string' && r.trim()) : []
  } catch {
    return []
  }
}

// ---------------------------------------------------------------------------
// Commandes d'information

const SCOPE_LABELS = { user: 'utilisateur', project: 'projet', parent: 'dossier parent' }
const SOURCE_LABELS = { builtin: 'intégrée', project: 'projet', user: 'utilisateur' }
const AGENT_SOURCE_LABELS = { builtin: 'intégré', project: 'projet', user: 'utilisateur' }

function helpMarkdown(args, ctx) {
  const root = sessionRoot(ctx)
  const custom = loadCustomCommands(root)
  const plugins = pluginCommands(root)
  const wanted = String(args || '').trim().replace(/^\//, '')
  if (wanted) {
    const builtin = findBuiltin(wanted)
    const plugin = builtin ? null : findPlugin(wanted, plugins)
    if (plugin) {
      const lines = [`**/${plugin.name}**${plugin.argumentHint ? ' ' + code(plugin.argumentHint) : ''} — ${plugin.description}`]
      if (plugin.path) lines.push('', `Défini dans ${code(plugin.path)}.`)
      return lines.join('\n')
    }
    const found = builtin || custom.find((c) => c.name.toLowerCase() === wanted.toLowerCase())
    if (!found) return `Commande inconnue : ${code('/' + wanted)}. Tapez ${code('/help')} pour la liste complète.`
    const lines = [`**/${found.name}**${found.argumentHint ? ' ' + code(found.argumentHint) : ''} — ${found.description}`]
    if (builtin && builtin.aliases) lines.push('', `Alias : ${builtin.aliases.map((a) => code('/' + a)).join(', ')}`)
    if (!builtin) lines.push('', `Commande ${SOURCE_LABELS[found.source]} définie dans ${code(found.path)}.`)
    return lines.join('\n')
  }
  const lines = [
    '**Hector Code** — l’agent de programmation de HectorLLM : il lit, modifie et exécute le code du dossier de la session, en demandant votre accord selon le mode de permission.',
    '',
    '**Saisie**',
    `- ${code('/commande')} lance une des commandes ci-dessous (liste proposée dès que vous tapez ${code('/')}).`,
    `- ${code('@chemin')} mentionne un fichier du projet (chemins proposés pendant la frappe) pour qu’Hector le lise.`,
    `- ${code('!commande')} exécute directement une commande dans le shell de la session, sans passer par le modèle ; la commande et sa sortie sont ajoutées à la conversation.`,
    `- ${code('#note')} (une seule ligne) ajoute une note à la mémoire du projet (HECTOR.md), chargée par les sessions suivantes.`,
    '- Collez ou déposez une image pour la joindre au message (modèle doté de la vision).',
    '',
    '**Raccourcis** : Entrée envoie (pendant qu’Hector travaille, le message attend la fin du tour) · Maj+Entrée va à la ligne · Échap interrompt Hector · Échap Échap (saisie vide) ouvre le retour en arrière · ↑/↓ parcourent les saisies précédentes.',
    '',
    `**Modes de permission** : ${MODES.map((m) => `${MODE_LABELS[m]} (${MODE_HINTS[m]})`).join(' · ')}. Changez de mode dans l’en-tête, avec ${code('/mode')} ou avec Maj+Tab, qui alterne ${MODE_LABELS.default}, ${MODE_LABELS.acceptEdits} et ${MODE_LABELS.plan} (« ${MODE_LABELS.bypassPermissions} » se choisit explicitement). Un changement fait pendant qu’Hector travaille s’applique à ses actions suivantes.`,
    '',
    `**Retour en arrière** : ${code('/rewind')}, Échap Échap ou « Revenir ici » au survol d’un de vos messages restaurent la conversation et/ou les fichiers modifiés par les outils d’édition d’Hector ; les effets des commandes shell ne sont pas annulés.`,
    '',
    '**Commandes intégrées**',
    '',
    '| Commande | Description |',
    '| --- | --- |',
    ...BUILTINS.map((c) => `| ${cell(code('/' + c.name + (c.argumentHint ? ' ' + c.argumentHint : '')))} | ${cell(c.description)} |`),
    ...plugins.filter((c) => c.kind !== 'skill').map((c) => `| ${cell(code('/' + c.name + (c.argumentHint ? ' ' + c.argumentHint : '')))} | ${cell(String(c.description || ''))} |`),
    '',
  ]
  const skills = plugins.filter((c) => c.kind === 'skill')
  lines.push('**Skills**', '')
  if (skills.length) {
    lines.push('| Skill | Description | Source |', '| --- | --- | --- |')
    for (const c of skills) lines.push(`| ${cell(code('/' + c.name + (c.argumentHint ? ' ' + c.argumentHint : '')))} | ${cell(String(c.description || ''))} | ${SOURCE_LABELS[c.source] || c.source || ''} |`)
    lines.push('', `Hector peut aussi les charger lui-même (outil Skill) quand votre demande correspond. ${code('/skills')} les détaille.`)
  } else {
    lines.push(`Aucun. Un skill est un dossier ${code('.hector/skills/<nom>/')} (projet ; ${code('.claude/skills/')} est aussi lu) ou ${code('skills/<nom>/')} du dossier de données, contenant un ${code('SKILL.md')} : ${code('/skills')} explique comment l’écrire.`)
  }
  lines.push(
    '',
    '**Commandes personnalisées**',
    '',
  )
  if (custom.length) {
    lines.push('| Commande | Description | Source |', '| --- | --- | --- |')
    for (const c of custom) lines.push(`| ${cell(code('/' + c.name + (c.argumentHint ? ' ' + c.argumentHint : '')))} | ${cell(c.description)} | ${SOURCE_LABELS[c.source]} |`)
  } else {
    lines.push(`Aucune. Créez un fichier Markdown dans ${code('.hector/commands/')} (projet ; ${code('.claude/commands/')} est aussi lu) ou ${code('commands/')} du dossier de données (toutes vos sessions) : son nom devient la commande, son contenu le message envoyé à Hector ; ${code('$ARGUMENTS')} et ${code('$1')}…${code('$9')} reçoivent les arguments, un sous-dossier donne ${code('/dossier:nom')}, un en-tête facultatif fixe ${code('description')} et ${code('argument-hint')}.`)
  }
  return lines.join('\n')
}

async function statusMarkdown(args, ctx) {
  const { gitSnapshot, loadMemoryFiles } = require('./prompt')
  const session = ctx.session || {}
  const root = sessionRoot(ctx)
  const lines = ['**État de la session**', '']
  if (session.title || session.id) lines.push(`- **Session** : ${session.title || 'Sans titre'}${session.id ? ` (${code(session.id)})` : ''}`)
  lines.push(`- **Dossier du projet** : ${root ? code(root) : 'inconnu'}`)
  if (session.cwd && root && !samePath(session.cwd, root)) lines.push(`- **Dossier courant du shell** : ${code(session.cwd)}`)
  const extra = (session.dirs || []).filter((d) => !root || !samePath(d, root))
  lines.push(`- **Dossiers additionnels** : ${extra.length ? extra.map(code).join(', ') : 'aucun'}`)
  const model = session.model || (ctx.info && ctx.info.model)
  const providerId = session.providerId || (ctx.info && ctx.info.providerId)
  const via = providerText(providerOf(ctx))
  lines.push(`- **Modèle** : ${model ? code(model) : 'aucun'}${via ? ` · ${via}` : providerId ? ` (fournisseur ${code(providerId)})` : ''}`)
  // Version du prompt système retenue au premier tour avec ce modèle, et ce qui l'a choisie
  // (réglage promptProfile : utils/modelSize).
  const st = session.state && typeof session.state === 'object' ? session.state : {}
  if (session.systemPrompt && (st.promptProfile === 'small' || st.promptProfile === 'large')) {
    const ms = require('../modelSize')
    const size = ms.describeSize(st.modelSize)
    const setting = ms.profileSetting(ctx.settings || {})
    const why = setting === 'auto' ? `choisie d'après la taille du modèle${size ? ` : ${size} détectés` : ''}` : 'réglage des prompts'
    lines.push(`- **Prompt système** : version ${st.promptProfile === 'large' ? 'courte (gros modèle)' : 'détaillée (petit modèle)'} — ${why}`)
  }
  lines.push(`- **Mode** : ${modeLabel(session.mode)}${session.mode ? ` (${code(session.mode)})` : ''}`)
  if (root) {
    const git = await gitSnapshot(root)
    if (git.gitMissing) lines.push('- **Git** : introuvable dans le PATH')
    else if (!git.isRepo) lines.push('- **Git** : ce dossier n’est pas un dépôt git')
    else if (git.gitError) lines.push(`- **Git** : dépôt inutilisable — ${cell(git.gitError)}`)
    else {
      const n = git.statusCount
      const s = n > 1 ? 's' : ''
      let changes = n ? `${git.statusError ? 'au moins ' : ''}${fmt(n)} fichier${s} modifié${s} ou non suivi${s}` : 'aucune modification'
      if (git.statusError && !n) changes = 'état des fichiers indisponible (git status a échoué ou dépassé le délai)'
      lines.push(`- **Git** : branche ${code(git.branch || '?')} · ${changes}`)
    }
  }
  lines.push(`- **Shells** : ${describeShells(shellInfoOf(ctx))}`)
  if (ctx.info && typeof ctx.info.ripgrep === 'boolean') lines.push(`- **Recherche** : ${ctx.info.ripgrep ? 'ripgrep' : 'moteur JavaScript intégré (ripgrep absent)'}`)
  if (root) {
    const files = loadMemoryFiles(root)
    lines.push(`- **Mémoire** : ${files.length ? files.map((f) => code(displayPath(f.path, root))).join(', ') : 'aucun fichier HECTOR.md'}`)
  }
  const context = contextNumbers(ctx)
  if (context.length) lines.push(`- **Contexte** : ${fmt(context.used)} / ${fmt(context.length)} jetons (${pct(context.used / context.length)})`)
  lines.push(`- **Plateforme** : ${(ctx.info && ctx.info.platform) || process.platform} — ${osLabel()}`)
  return lines.join('\n')
}

function osLabel() {
  try { return [typeof os.version === 'function' ? os.version() : '', os.release()].filter(Boolean).join(' ') } catch { return os.release() }
}

/** Estimation en jetons (même règle que le moteur, repli ≈ 3 car./jeton). */
function estimate(text) {
  if (!text) return 0
  try {
    const n = require('./context').estimateTokens(String(text))
    if (Number.isFinite(n)) return n
  } catch { /* context.js indisponible */ }
  return Math.ceil(String(text).length / 3)
}

function contextNumbers(ctx) {
  const session = ctx.session || {}
  const usage = (ctx.info && ctx.info.usage) || {}
  const length = Number(ctx.contextLength) || Number(usage.contextLength) || 0
  const used = Number(usage.promptTokens) > 0 ? Number(usage.promptTokens) : Number(session.tokenCount) || 0
  return { length, used }
}

function costMarkdown(args, ctx) {
  const session = ctx.session || {}
  const usage = (ctx.info && ctx.info.usage) || {}
  const { used } = contextNumbers(ctx)
  const provider = providerOf(ctx)
  const model = session.model || (ctx.info && ctx.info.model)
  const of = model ? ` (${code(model)})` : ''
  let head
  if (provider && provider.isLocal === true) {
    head = `**Coût** : aucun. Hector Code utilise un modèle local${of}${provider.label ? ` servi par ${provider.label}` : ''} : rien n’est facturé.`
  } else if (provider && provider.isLocal === false) {
    head = `**Coût** : facturé par ${provider.label || 'le fournisseur'}${of} selon sa grille tarifaire : chaque appel compte tout le contexte envoyé (prompt système, conversation, résultats d’outils) et les jetons générés. Hector Code n’en calcule pas le montant : consultez la console de votre fournisseur.`
  } else {
    head = `**Coût** : Hector Code ne facture rien. Un modèle local (LM Studio, Ollama) est gratuit ; un fournisseur cloud facture les jetons envoyés et générés selon sa grille${provider && provider.label ? ` (fournisseur de la session : ${provider.label})` : ''}.`
  }
  const lines = [
    head,
    '',
    '| Jetons | Nombre |',
    '| --- | --- |',
    `| Contexte envoyé au dernier appel | ${fmt(used)} |`,
  ]
  if (Number.isFinite(usage.completionTokens)) lines.push(`| Générés au dernier appel | ${fmt(usage.completionTokens)} |`)
  if (Number.isFinite(usage.totalTokens)) lines.push(`| Total du dernier appel | ${fmt(usage.totalTokens)} |`)
  if (Number.isFinite(ctx.info && ctx.info.messageCount)) lines.push(`| Messages dans la session | ${fmt(ctx.info.messageCount)} |`)
  if (session.createdAt) {
    const minutes = Math.max(0, Math.round((Date.now() - session.createdAt) / 60000))
    lines.push('', `Session ouverte depuis ${minutes < 60 ? `${minutes} min` : `${Math.floor(minutes / 60)} h ${String(minutes % 60).padStart(2, '0')}`}.`)
  }
  return lines.join('\n')
}

function contextMarkdown(args, ctx) {
  const session = ctx.session || {}
  const settings = ctx.settings || {}
  const codeSettings = settings.code || {}
  const { length, used } = contextNumbers(ctx)
  if (!length) return 'Taille de la fenêtre de contexte inconnue : sélectionnez un modèle, puis réessayez.'
  const systemText = String(session.systemPrompt || '')
  const system = estimate(systemText)
  const root = sessionRoot(ctx)
  let memory = 0
  if (root) {
    try { memory = estimate(require('./prompt').loadMemoryFiles(root).map((f) => f.content).join('\n\n')) } catch { memory = 0 }
  }
  // Le prompt système est construit au premier message de la session.
  const systemLabel = systemText ? fmt(system) : 'pas encore construit'
  const lines = [
    `**Contexte** · ${session.model ? `${code(session.model)} · ` : ''}fenêtre de ${fmt(length)} jetons`,
    '',
    `${code(bar(used / length))} ${pct(used / length)} — ${fmt(used)} / ${fmt(length)} jetons`,
    '',
  ]
  if (used > 0) {
    lines.push(
      '| Élément | Jetons (≈) |',
      '| --- | --- |',
      `| Prompt système | ${systemLabel} |`,
    )
    if (memory) lines.push(`| … dont mémoire HECTOR.md | ${fmt(memory)} |`)
    lines.push(
      `| Conversation, résultats et définitions d’outils | ${fmt(Math.max(0, used - system))} |`,
      `| Libre | ${fmt(Math.max(0, length - used))} |`,
      '',
    )
  } else if (systemText) {
    lines.push(`Aucun échange pour l’instant. Le prompt système occupe environ ${fmt(system)} jetons${memory ? `, dont ${fmt(memory)} pour HECTOR.md` : ''}.`, '')
  } else {
    lines.push(`Aucun échange pour l’instant. Le prompt système sera construit au premier message${memory ? ` (HECTOR.md : environ ${fmt(memory)} jetons)` : ''}.`, '')
  }
  const threshold = typeof codeSettings.compactThreshold === 'number' ? codeSettings.compactThreshold : 0.8
  if (codeSettings.autoCompact === false) lines.push(`Compaction automatique désactivée. Utilisez ${code('/compact [consignes]')} pour résumer la conversation.`)
  else lines.push(`Compaction automatique à ${pct(threshold)} (${fmt(threshold * length)} jetons). ${code('/compact [consignes]')} résume la conversation dès maintenant.`)
  return lines.join('\n')
}

function todosMarkdown(args, ctx) {
  const todos = (ctx.session && Array.isArray(ctx.session.todos) && ctx.session.todos) || []
  if (!todos.length) return 'Aucune tâche pour le moment.'
  const done = todos.filter((t) => t.status === 'completed').length
  const lines = [`**Tâches** : ${done} / ${todos.length} terminée${done > 1 ? 's' : ''}`, '']
  const closed = new Set(todos.filter((t) => t.status === 'completed' && t.id != null).map((t) => String(t.id)))
  for (const t of todos) {
    const id = t.id != null ? `#${t.id} ` : ''
    const open = Array.isArray(t.blockedBy) ? t.blockedBy.filter((b) => !closed.has(String(b))) : []
    const blocked = open.length ? ` (bloquée par ${open.map((b) => `#${b}`).join(', ')})` : ''
    if (t.status === 'completed') lines.push(`- [x] ${id}~~${t.content}~~`)
    else if (t.status === 'in_progress') lines.push(`- [ ] ${id}**${t.activeForm || t.content}** (en cours)${blocked}`)
    else lines.push(`- [ ] ${id}${t.content}${blocked}`)
  }
  return lines.join('\n')
}

function permissionsMarkdown(args, ctx) {
  const session = ctx.session || {}
  const root = sessionRoot(ctx)
  const rules = effectiveRules(ctx.settings || {}, root, session)
  const list = (items) => (items.length ? items.map((r) => `- ${code(r)}`).join('\n') : '- aucune')
  const mode = MODES.includes(session.mode) ? session.mode : 'default'
  return [
    `**Mode** : ${modeLabel(mode)} (${code(mode)}) — ${MODE_HINTS[mode]}.`,
    `Changez-le dans l’en-tête, avec ${code('/mode')} ou avec Maj+Tab (${MODE_LABELS.default} → ${MODE_LABELS.acceptEdits} → ${MODE_LABELS.plan}) ; « ${MODE_LABELS.bypassPermissions} » se choisit dans l’en-tête ou avec ${code('/mode bypass')}.`,
    '',
    `**Toujours autoriser** (${rules.allow.length})`,
    list(rules.allow),
    '',
    `**Toujours refuser** (${rules.deny.length})`,
    list(rules.deny),
    '',
    'Les règles globales se modifient dans Réglages › Hector Code (' + code('/config') + '). Lors d’une demande d’autorisation, les boutons « Oui, et autoriser … » ajoutent une règle pour la session ou pour le projet. Les refus de ' + code('.hector/settings.json') + ' s’appliquent aussi ; ses autorisations sont ignorées (un dépôt ne peut pas s’accorder de droits).',
  ].join('\n')
}

function tasksMarkdown(args, ctx) {
  let tasks = Array.isArray(ctx.tasks) ? ctx.tasks : null
  if (!tasks) {
    try { tasks = ctx.session?.id ? require('./background').forSession(ctx.session.id).list() : [] } catch { tasks = [] }
  }
  if (!tasks.length) {
    // Compatibilité : shells fournis par l'appelant (anciens points d'entrée).
    const shells = Array.isArray(ctx.shells) ? ctx.shells : []
    tasks = shells.map((s) => ({ id: s.id, kind: 'shell', status: s.status, exitCode: s.exitCode, description: s.command, command: s.command, startedAt: s.startedAt }))
  }
  if (!tasks.length) return 'Aucune tâche en arrière-plan.'
  const status = { running: 'en cours', completed: 'terminée', failed: 'en échec', killed: 'arrêtée' }
  const kinds = { shell: 'Commande', agent: 'Agent', monitor: 'Moniteur', workflow: 'Workflow' }
  const lines = ['| ID | Type | Statut | Description | Démarrée |', '| --- | --- | --- | --- | --- |']
  for (const t of tasks) {
    const state = (status[t.status] || t.status || '?') + (t.status !== 'running' && t.exitCode != null ? ` (code ${t.exitCode})` : '')
    const started = t.startedAt ? new Date(t.startedAt).toLocaleTimeString('fr-FR') : '—'
    const text = String(t.name ? `${t.name} — ${t.description}` : t.description || t.command || '')
    lines.push(`| ${code(t.id)} | ${kinds[t.kind] || t.kind} | ${state} | ${cell(text.length > 80 ? text.slice(0, 79) + '…' : text)} | ${started} |`)
  }
  lines.push('', 'Arrêtez une tâche depuis le panneau des tâches de l’en-tête, ou demandez-le à Hector (outil TaskStop).')
  return lines.join('\n')
}

function memoryMarkdown(args, ctx) {
  const { loadMemoryFiles, memoryPaths } = require('./prompt')
  const root = sessionRoot(ctx)
  const files = loadMemoryFiles(root)
  const paths = memoryPaths(root)
  const lines = ['**Mémoire**', '']
  if (files.length) {
    for (const f of files) {
      const notes = []
      if (f.local) notes.push('privé')
      if (f.compat) notes.push('compatibilité')
      if (f.importedFrom) notes.push(`importé par ${code(path.basename(f.importedFrom))}`)
      if (f.truncated) notes.push('tronqué')
      lines.push(`- ${code(f.path)} — ${SCOPE_LABELS[f.scope] || f.scope}${notes.length ? `, ${notes.join(', ')}` : ''} · ${fmt(f.content.length)} caractères`)
    }
  } else {
    lines.push(`Aucun fichier mémoire. ${code('/init')} analyse le projet et crée HECTOR.md.`)
  }
  lines.push('')
  if (paths.project) lines.push(`Les notes ${code('#')} sont ajoutées à ${code(paths.project)}.`)
  if (paths.user) lines.push(`Consignes pour tous vos projets : ${code(paths.user)}.`)
  lines.push('Les fichiers mémoire sont lus quand le prompt système de la session est construit, à son premier message : une modification s’applique pleinement aux sessions suivantes (' + code('/new') + ' en ouvre une dans le même dossier ; ' + code('/clear') + ' vide la session et recharge ces fichiers au message suivant).')
  return lines.join('\n')
}

function agentsMarkdown(args, ctx) {
  const { listAgents } = require('./agents')
  const agents = listAgents(sessionRoot(ctx))
  const lines = ['| Agent | Rôle | Outils | Source |', '| --- | --- | --- | --- |']
  for (const a of agents) {
    const text = a.summary || a.description
    const desc = text.length > 140 ? text.slice(0, 139) + '…' : text
    const tools = a.tools ? a.tools.join(', ') : 'tous (sauf Agent)'
    lines.push(`| ${code(a.name)} | ${cell(desc)} | ${cell(tools)} | ${AGENT_SOURCE_LABELS[a.source] || a.source} |`)
  }
  lines.push('', `Hector les lance avec l’outil Agent (au premier plan ou en arrière-plan) et peut poursuivre un agent terminé avec SendMessage. Pour créer un agent : ${code('.hector/agents/<nom>.md')} (projet) ou ${code('agents/<nom>.md')} du dossier de données, avec un en-tête ${code('name')}, ${code('description')}, ${code('tools')} (liste séparée par des virgules ; absent = tous les outils sauf Agent), ${code('disallowedTools')} (outils retirés) et, au besoin, ${code('read-only: true')} (toute modification refusée sans vous demander) ; le corps est son prompt système.`)
  return lines.join('\n')
}

const INFO = {
  help: helpMarkdown,
  status: statusMarkdown,
  cost: costMarkdown,
  context: contextMarkdown,
  todos: todosMarkdown,
  permissions: permissionsMarkdown,
  tasks: tasksMarkdown,
  memory: memoryMarkdown,
  agents: agentsMarkdown,
}

// ---------------------------------------------------------------------------
// Commandes à prompt

function buildInitPrompt(args, ctx) {
  const root = sessionRoot(ctx)
  const parts = [INIT_PROMPT]
  if (root) {
    const existing = [path.join(root, 'HECTOR.md'), path.join(root, '.hector', 'HECTOR.md')].find((p) => {
      try { return fs.statSync(p).isFile() } catch { return false }
    })
    parts.push(existing
      ? `A HECTOR.md already exists at ${existing}: Read it first, then improve it.`
      : `The file to create is: ${path.join(root, 'HECTOR.md')}`)
  }
  if (args) parts.push(`Additional instructions from the user: ${args}`)
  return parts.join('\n\n')
}

const PROMPTS = {
  init: buildInitPrompt,
  review: (args) => `${REVIEW_PROMPT}\n\nReview target: ${args || '(none given: review the local uncommitted changes, or the current branch if there are none)'}`,
  'security-review': (args) => (args ? `${SECURITY_REVIEW_PROMPT}\n\nAdditional instructions from the user: ${args}` : SECURITY_REVIEW_PROMPT),
}

// ---------------------------------------------------------------------------
// Commandes client (validées ici, exécutées par l'interface)

function resolveClient(cmd, args, ctx) {
  if (cmd.name === 'mode') {
    if (!args) return { type: 'client', action: 'mode', args: '' }
    const key = args.toLowerCase().replace(/[\s_]+/g, '-')
    // hasOwn : « /mode constructor » ne doit pas renvoyer une fonction du prototype.
    const alias = (k) => (Object.hasOwn(MODE_ALIASES, k) ? MODE_ALIASES[k] : null)
    const mode = MODES.find((m) => m === args) || alias(key) || alias(key.replace(/-/g, ''))
    if (!mode) return { type: 'error', message: `Mode inconnu : ${args}. Modes disponibles : ${MODES.join(', ')}.` }
    return { type: 'client', action: 'mode', args: mode }
  }
  if (cmd.name === 'add-dir') {
    // Sans argument, l'interface ouvre son sélecteur de dossier.
    if (!args) return { type: 'client', action: 'add-dir', args: '' }
    const session = ctx.session || {}
    const root = sessionRoot(ctx)
    let dir
    try {
      dir = normalizeInputPath(args, { cwd: session.cwd || root || process.cwd() })
    } catch {
      return { type: 'error', message: `Chemin invalide : ${args}` }
    }
    let isDir = false
    try { isDir = fs.statSync(dir).isDirectory() } catch { /* absent */ }
    if (!isDir) return { type: 'error', message: `Dossier introuvable : ${dir}` }
    const current = [root, ...(session.dirs || [])].filter(Boolean)
    if (current.some((d) => samePath(d, dir))) return { type: 'error', message: `Ce dossier fait déjà partie des dossiers de travail : ${dir}` }
    const parent = current.find((d) => isInside(dir, d))
    if (parent) return { type: 'error', message: `Ce dossier est déjà accessible : il se trouve dans le dossier de travail ${parent}.` }
    return { type: 'client', action: 'add-dir', args: dir }
  }
  return { type: 'client', action: cmd.name, args }
}

// ---------------------------------------------------------------------------
// Aiguillage

/** Nom de commande le plus proche (fautes de frappe), ou null. */
function suggest(name, names) {
  // Un long « /mot » n'est pas une faute de frappe (et la matrice serait énorme).
  if (name.length > 40) return null
  const n = name.toLowerCase()
  let best = null
  let bestScore = Infinity
  for (const candidate of names) {
    const c = candidate.toLowerCase()
    const score = c.startsWith(n) ? 0 : distance(n, c)
    if (score < bestScore) { best = candidate; bestScore = score }
  }
  return bestScore <= Math.max(1, Math.floor(n.length / 3)) ? best : null
}

/** Distance d'édition avec transpositions (« hlep » → « help » = 1). */
function distance(a, b) {
  const d = Array.from({ length: a.length + 1 }, (_, i) => [i, ...Array(b.length).fill(0)])
  for (let j = 1; j <= b.length; j++) d[0][j] = j
  for (let i = 1; i <= a.length; i++) {
    for (let j = 1; j <= b.length; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1
      d[i][j] = Math.min(d[i - 1][j] + 1, d[i][j - 1] + 1, d[i - 1][j - 1] + cost)
      if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) d[i][j] = Math.min(d[i][j], d[i - 2][j - 2] + 1)
    }
  }
  return d[a.length][b.length]
}

/**
 * Interprète une saisie de l'utilisateur.
 * @param {string} text
 * @param {{ root?, session?, settings?, contextLength?, shells?, info? }} ctx
 *   info (facultatif) : { usage?: { promptTokens, completionTokens, totalTokens }, shellInfo?: { bash, powershell },
 *   ripgrep?: bool, platform?, messageCount?, model?, providerId? }
 * @returns {Promise<
 *     { type: 'prompt', text, display, kind: 'prompt'|'command' }
 *   | { type: 'bash', command } | { type: 'memory', note, path } | { type: 'compact', instructions }
 *   | { type: 'info', markdown } | { type: 'client', action, args } | { type: 'error', message }>}
 */
async function resolveInput(text, ctx = {}) {
  // trim() et non /\s+$/ : ce motif est quadratique sur un long collage d'espaces.
  const input = String(text ?? '').trim()
  if (!input) return { type: 'error', message: 'Message vide.' }

  if (input[0] === '!') {
    const command = input.slice(1).trim()
    if (!command) return { type: 'error', message: 'Indiquez une commande après « ! » (par exemple : !git status).' }
    return { type: 'bash', command }
  }

  // « #note » sur une ligne. Un texte collé qui commence par un titre Markdown
  // (« # Spec\n… ») ou une référence de ticket (« #42 plante ») est une demande :
  // l'aplatir dans HECTOR.md, chargé par toutes les sessions suivantes, serait pire.
  if (input[0] === '#' && !/[\r\n]/.test(input) && !/^#\d/.test(input)) {
    const note = input.replace(/^#+/, '').trim()
    if (!note) return { type: 'error', message: 'Indiquez la note à mémoriser après « # ».' }
    return { type: 'memory', note, path: require('./prompt').memoryPaths(sessionRoot(ctx)).project }
  }

  if (input[0] === '/') {
    const m = /^\/(\S*)(?:\s+([\s\S]*))?$/.exec(input)
    const name = m[1]
    const args = (m[2] || '').trim()
    if (!name) return { type: 'info', markdown: helpMarkdown('', ctx) }

    const builtin = findBuiltin(name)
    if (builtin) {
      switch (builtin.type) {
        case 'info':
          return { type: 'info', markdown: await INFO[builtin.name](args, ctx) }
        case 'compact':
          return { type: 'compact', instructions: args }
        case 'clear':
          return { type: 'clear' }
        case 'client':
          return resolveClient(builtin, args, ctx)
        default:
          return {
            type: 'prompt',
            text: PROMPTS[builtin.name](args, ctx),
            display: `/${builtin.name}${args ? ' ' + args : ''}`,
            kind: 'command',
            // Outils différés dont la commande a besoin (ex. ReportFindings) : préchargés par le moteur.
            ...(builtin.loadTools ? { loadTools: [...builtin.loadTools] } : {}),
          }
      }
    }

    const plugins = pluginCommands(sessionRoot(ctx))
    const plugin = findPlugin(name, plugins)
    if (plugin) {
      try {
        const r = await plugin.resolve(args, ctx)
        if (r && typeof r === 'object') return r
      } catch (err) {
        return { type: 'error', message: `/${plugin.name} : ${err?.message || err}` }
      }
      return { type: 'error', message: `/${plugin.name} n’a rien renvoyé.` }
    }

    const custom = loadCustomCommands(sessionRoot(ctx))
    const found = custom.find((c) => c.name === name) || custom.find((c) => c.name.toLowerCase() === name.toLowerCase())
    if (found) {
      return { type: 'prompt', text: expandCommand(found.body, args), display: `/${found.name}${args ? ' ' + args : ''}`, kind: 'command' }
    }

    // « /usr/bin/x ne marche pas », « /README.md » : un chemin, pas une commande.
    if (/[\\/.]/.test(name)) return { type: 'prompt', text: input, display: input, kind: 'prompt' }
    const close = suggest(name, [...BUILTINS.map((c) => c.name), ...plugins.map((c) => c.name), ...custom.map((c) => c.name)])
    return {
      type: 'error',
      message: `Commande inconnue : /${name.length > 60 ? name.slice(0, 59) + '…' : name}.${close ? ` Vouliez-vous dire /${close} ?` : ''} Tapez /help pour voir les commandes disponibles.`,
    }
  }

  return { type: 'prompt', text: input, display: input, kind: 'prompt' }
}

module.exports = {
  listCommands,
  resolveInput,
  pluginCommands,
  splitArgs,
  loadCustomCommands,
  expandCommand,
  parseFrontmatter,
  listMarkdownFiles,
  BUILTIN_COMMANDS: BUILTINS,
  INIT_PROMPT,
  REVIEW_PROMPT,
  SECURITY_REVIEW_PROMPT,
}
