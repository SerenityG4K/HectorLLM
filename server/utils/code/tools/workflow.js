'use strict'

// Outil Workflow de Hector Code (transposition de l'outil Workflow de Claude Code) :
// orchestration DÉTERMINISTE de sous-agents par un script JavaScript écrit par le modèle.
//
//   - Le script commence par `export const meta = { name, description, phases? }`, un littéral
//     PUR (vérifié par un petit analyseur, puis évalué dans un contexte vm vide avec un délai
//     court) ; le reste est le corps d'une fonction async (await et return permis) qui n'a
//     accès qu'à agent(), parallel(), pipeline(), phase(), log(), args et aux objets standard.
//   - Le script tourne dans un thread de travail (worker_threads) qui lui est propre, dans un
//     contexte node:vm sans require, process, fs ni réseau, et sans génération de code depuis
//     une chaîne. Seules des chaînes JSON traversent la frontière : aucun objet de l'hôte
//     n'entre dans le bac à sable. Le thread est arrêté net (TaskStop, échéance, boucle
//     infinie détectée par le délai vm au départ puis par un battement de cœur, script en
//     attente d'une promesse qui ne peut plus se résoudre).
//   - Chaque agent() est un sous-agent « headless » (ctx.runHeadlessAgent) ; le nombre
//     d'agents simultanés est plafonné par workflow (réglage code.workflowConcurrency, sinon
//     1 avec un modèle local et 4 avec un fournisseur cloud), le total borné à 200.
//   - Le workflow est une tâche de fond (background.js) : retour immédiat, progression dans
//     la liste des tâches (activité « Phase X · n/m agents ») et dans le fichier de sortie,
//     lecture par TaskOutput, arrêt par TaskStop, résultat livré en <task-notification>.

const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const { Worker } = require('node:worker_threads')

// --- Limites ---------------------------------------------------------------------------------

const DEFAULT_LIMITS = Object.freeze({
  maxAgents: 200, // agents par workflow (filet contre une boucle sans fin)
  maxItems: 4096, // éléments par appel à parallel() / pipeline()
  deadlineMs: 2 * 60 * 60 * 1000, // échéance globale d'un workflow
  syncTimeoutMs: 5000, // durée maximale d'une portion synchrone du script
  heartbeatMs: 1000, // période du battement de cœur du thread du script
  stopGraceMs: 10000, // attente des agents en cours après un arrêt
  memoryMb: 256, // tas du thread du script
})
const META_TIMEOUT_MS = 200
const MAX_SCRIPT_BYTES = 256 * 1024
const PREVIEW_CHARS = 4000
const RESULT_CHARS = 20000
const JOURNAL_VALUE_CHARS = 2000
const RETRY_ANSWER_CHARS = 8000
const LOG_KEEP = 50
const SCRIPT_FILE = '<workflow-script>'
const RUNTIME_FILE = '<workflow-runtime>'
const DEFAULT_AGENT_TYPE = 'general-purpose'
const AGENT_OPTIONS = ['label', 'phase', 'schema', 'agentType']
const NAME_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$/
const SCRIPT_EXT_RE = /\.(?:m|c)?js$/i
const UNKNOWN_AGENT_RE = /^Unknown subagent_type\b/

// --- Utilitaires -----------------------------------------------------------------------------

const isPlainObject = (v) => !!v && typeof v === 'object' && !Array.isArray(v)
const slash = (p) => String(p ?? '').replace(/\\/g, '/')
const plural = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`

function oneLine(text, max = 200) {
  const s = String(text ?? '').replace(/\s+/g, ' ').trim()
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

function clip(text, max) {
  const s = String(text ?? '')
  return s.length > max ? `${s.slice(0, max)}\n[... ${s.length - max} more characters ...]` : s
}

function clock() {
  return new Date().toLocaleTimeString('fr-FR')
}

function duration(ms) {
  if (ms < 1000) return `${Math.max(0, Math.round(ms))} ms`
  const s = Math.round(ms / 1000)
  if (s < 60) return `${s} s`
  const m = Math.floor(s / 60)
  if (m < 60) return `${m} min ${s % 60} s`
  return `${Math.floor(m / 60)} h ${m % 60} min`
}

function sleep(ms, signal) {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, Math.max(0, ms || 0))
    timer.unref?.()
    signal?.addEventListener?.('abort', () => { clearTimeout(timer); resolve() }, { once: true })
  })
}

function realpath(p) {
  try { return fs.realpathSync.native(p) } catch { return null }
}

function isInside(child, parent) {
  const rel = path.relative(parent, child)
  return rel === '' || (!path.isAbsolute(rel) && rel.split(/[\\/]/)[0] !== '..')
}

function samePath(a, b) {
  const x = path.resolve(a)
  const y = path.resolve(b)
  return process.platform === 'win32' ? x.toLowerCase() === y.toLowerCase() : x === y
}

function safeParse(json) {
  try { return JSON.parse(json) } catch { return null }
}

// --- Emplacement des scripts -------------------------------------------------------------------

function dataDirOf(ctx) {
  if (typeof ctx?.dataDir === 'string' && ctx.dataDir) return ctx.dataDir
  try { return require('../../database').dataDir() } catch { return null }
}

/** Racines du projet : racine de travail (worktree éventuel) puis racine du projet. */
function projectRoots(ctx) {
  const out = []
  for (const r of [ctx?.root, ctx?.projectRoot]) {
    if (typeof r === 'string' && r && !out.some((x) => samePath(x, r))) out.push(path.resolve(r))
  }
  return out
}

/** Dossiers des workflows enregistrés, du plus prioritaire au moins prioritaire. */
function workflowDirs(ctx) {
  const dirs = projectRoots(ctx).map((root) => ({ dir: path.join(root, '.hector', 'workflows'), source: 'project', jail: root }))
  const data = dataDirOf(ctx)
  if (data) dirs.push({ dir: path.join(data, 'workflows'), source: 'user', jail: null })
  return dirs
}

/**
 * Fichier lisible comme script : fichier régulier, taille bornée et, pour un dossier d'un
 * dépôt (`jail`), chemin réel resté dans le projet (un lien symbolique ne mène pas ailleurs).
 */
function usableFile(file, jail) {
  const real = realpath(file)
  if (!real) return false
  if (jail && !isInside(real, realpath(jail) || path.resolve(jail))) return false
  try {
    const st = fs.statSync(real)
    return st.isFile() && st.size <= MAX_SCRIPT_BYTES
  } catch { return false }
}

/** Workflows enregistrés : [{ name, file, source: 'project'|'user' }] (le premier nom l'emporte). */
function listSavedWorkflows(ctx) {
  const seen = new Set()
  const out = []
  for (const { dir, source, jail } of workflowDirs(ctx)) {
    let entries = []
    try { entries = fs.readdirSync(dir, { withFileTypes: true }) } catch { continue }
    entries.sort((a, b) => a.name.localeCompare(b.name))
    for (const e of entries) {
      if (!/\.js$/i.test(e.name)) continue
      const name = e.name.replace(/\.js$/i, '')
      if (!NAME_RE.test(name) || seen.has(name.toLowerCase())) continue
      const file = path.join(dir, e.name)
      if (!usableFile(file, jail)) continue
      seen.add(name.toLowerCase())
      out.push({ name, file, source })
    }
  }
  return out
}

function savedListText(ctx) {
  const list = listSavedWorkflows(ctx)
  const data = dataDirOf(ctx)
  const where = `.hector/workflows/<name>.js in the project${data ? ` or ${slash(path.join(data, 'workflows'))}/<name>.js` : ''}`
  return list.length
    ? `Saved workflows: ${list.map((w) => w.name).join(', ')}.`
    : `There are no saved workflows (save one as ${where}).`
}

function readScriptFile(file) {
  const st = fs.statSync(file)
  if (!st.isFile()) throw new Error(`${slash(file)} is not a file.`)
  if (st.size > MAX_SCRIPT_BYTES) throw new Error(`The workflow script ${slash(file)} is too large (${st.size} bytes, max ${MAX_SCRIPT_BYTES}).`)
  return fs.readFileSync(file, 'utf8')
}

/** Chemin de script fourni par le modèle : dans le projet ou un dossier de workflows seulement. */
function resolveScriptPath(ctx, raw) {
  const base = ctx?.cwd || ctx?.root || process.cwd()
  const abs = path.resolve(base, String(raw).trim())
  if (!SCRIPT_EXT_RE.test(abs)) throw new Error(`scriptPath must point to a JavaScript file (.js): ${slash(abs)}.`)
  const real = realpath(abs)
  if (!real) throw new Error(`Workflow script not found: ${slash(abs)}. Check the path, run a saved workflow with "name", or pass the script inline with "script". ${savedListText(ctx)}`)
  const data = dataDirOf(ctx)
  const allowed = [...projectRoots(ctx), ...(data ? [path.join(data, 'workflows')] : [])]
  if (!allowed.some((dir) => isInside(real, realpath(dir) || path.resolve(dir)))) {
    throw new Error(`scriptPath must be inside the project (${projectRoots(ctx).map(slash).join(', ') || 'unknown'})${data ? ` or the workflows folder ${slash(path.join(data, 'workflows'))}` : ''}; ${slash(abs)} is outside. Pass the script inline with "script" instead.`)
  }
  return real
}

/** Source du workflow : { text, origin: 'inline'|'project'|'user'|'path', file? }. */
function loadSource(input, ctx) {
  const given = ['script', 'name', 'scriptPath'].filter((k) => typeof input?.[k] === 'string' && input[k].trim())
  if (!given.length) {
    throw new Error(`Provide the workflow to run: "script" (the JavaScript source, beginning with export const meta = {...}), "name" (a saved workflow) or "scriptPath" (a script file of the project). ${savedListText(ctx)}`)
  }
  if (given.length > 1) throw new Error(`Provide exactly one of script, name or scriptPath (got ${given.join(' and ')}).`)
  if (given[0] === 'script') {
    const text = input.script
    if (Buffer.byteLength(text, 'utf8') > MAX_SCRIPT_BYTES) throw new Error(`The workflow script is too large (max ${MAX_SCRIPT_BYTES} bytes). Move data into args and keep the script small.`)
    return { text, origin: 'inline', file: null }
  }
  if (given[0] === 'name') {
    const name = input.name.trim().replace(/\.js$/i, '')
    if (!NAME_RE.test(name)) throw new Error(`Invalid workflow name "${input.name}": use letters, digits, dots, dashes and underscores only. ${savedListText(ctx)}`)
    const hit = listSavedWorkflows(ctx).find((w) => w.name.toLowerCase() === name.toLowerCase())
    if (!hit) throw new Error(`No saved workflow named "${name}". ${savedListText(ctx)} Or pass the script inline with "script".`)
    return { text: readScriptFile(hit.file), origin: hit.source, file: hit.file }
  }
  const file = resolveScriptPath(ctx, input.scriptPath)
  return { text: readScriptFile(file), origin: 'path', file }
}

// --- Analyse du script : meta (littéral pur) et corps ----------------------------------------

/** Texte normalisé : BOM retiré, fins de ligne LF, bloc de code Markdown englobant retiré. */
function normalizeSource(raw) {
  let text = String(raw ?? '').replace(/^﻿/, '').replace(/\r\n?/g, '\n')
  let lineShift = 0
  const fenced = /^\s*```[\w-]*[ \t]*\n([\s\S]*?)\n```\s*$/.exec(text)
  if (fenced) {
    lineShift = /^\s*```[\w-]*[ \t]*\n/.exec(text)[0].split('\n').length - 1
    text = fenced[1]
  }
  return { text, lineShift }
}

function positionOf(text, index, lineShift = 0) {
  const before = text.slice(0, index)
  const line = before.split('\n').length
  const column = index - before.lastIndexOf('\n')
  return { line: line + lineShift, column }
}

const META_EXAMPLE = `export const meta = {
  name: 'review-changes',
  description: 'Review the changed files, then verify each finding',
  phases: [{ title: 'Review', detail: 'one agent per file' }, { title: 'Verify' }],
}`

/**
 * Vérifie qu'un objet littéral ne contient QUE des valeurs littérales (objets, tableaux,
 * chaînes sans interpolation, nombres, true/false/null) et renvoie l'index qui suit sa
 * dernière accolade. Lève une erreur localisée sinon.
 */
function scanLiteral(text, start, lineShift) {
  let i = start
  const fail = (what, at = i) => {
    const { line, column } = positionOf(text, at, lineShift)
    throw new Error(`meta must be a pure literal, but ${what} at line ${line}, column ${column}. Only objects, arrays, strings (without \${...} interpolation), numbers, true, false and null are allowed: no variables, function calls, spreads or computed keys.`)
  }
  const skip = () => {
    for (;;) {
      const m = /\s+|\/\/[^\n]*|\/\*[\s\S]*?\*\//y
      m.lastIndex = i
      const r = m.exec(text)
      if (!r || !r[0]) return
      i += r[0].length
    }
  }
  const string = () => {
    const q = text[i]
    let j = i + 1
    while (j < text.length) {
      const c = text[j]
      if (c === '\\') { j += 2; continue }
      if (q === '`' && c === '$' && text[j + 1] === '{') fail('a template string contains ${...} interpolation', j)
      if (c === q) { i = j + 1; return }
      if (c === '\n' && q !== '`') fail('a string is not closed on its line', i)
      j++
    }
    fail('a string is never closed', i)
  }
  const number = () => {
    const re = /[+-]?(?:0[xX][0-9a-fA-F_]+|0[oO][0-7_]+|0[bB][01_]+|(?:\d[\d_]*(?:\.[\d_]*)?|\.\d[\d_]*)(?:[eE][+-]?\d+)?)/y
    re.lastIndex = i
    const r = re.exec(text)
    if (!r) fail(`"${text[i]}" starts an expression`)
    i += r[0].length
    if (/[\w$]/.test(text[i] || '')) fail(text[i] === 'n' ? 'a BigInt literal is used' : 'a number is followed by unexpected characters')
  }
  const identifier = () => {
    const re = /[A-Za-z_$][\w$]*/y
    re.lastIndex = i
    const r = re.exec(text)
    if (!r) return null
    i += r[0].length
    return r[0]
  }
  const value = () => {
    skip()
    const c = text[i]
    if (c === '{') return object()
    if (c === '[') return array()
    if (c === '"' || c === "'" || c === '`') return string()
    if (text.startsWith('...', i)) fail('a spread (...) is used')
    if (c !== undefined && /[-+0-9.]/.test(c)) return number()
    const at = i
    const id = identifier()
    if (id === 'true' || id === 'false' || id === 'null') return
    if (id) {
      skip()
      fail(text[i] === '(' ? `"${id}(...)" is a function call` : `"${id}" is a variable or expression, not a literal value`, at)
    }
    fail(c === undefined ? 'the object is never closed' : `"${c}" starts an expression`)
  }
  const object = () => {
    i++
    for (;;) {
      skip()
      if (text[i] === '}') { i++; return }
      const at = i
      const c = text[i]
      if (c === '[') fail('a computed key [...] is used')
      if (text.startsWith('...', i)) fail('a spread (...) is used')
      let id = null
      if (c === '"' || c === "'") string()
      else if (c === '`') fail('a template string is used as a key')
      else if (c !== undefined && /[0-9.]/.test(c)) number()
      else {
        id = identifier()
        if (!id) fail(c === undefined ? 'the object is never closed' : `"${c}" cannot start a property name`)
        if ((id === 'get' || id === 'set' || id === 'async') && /^\s*[A-Za-z_$[]/.test(text.slice(i))) fail(`"${id}" defines an accessor or method`, at)
      }
      skip()
      if (text[i] !== ':') {
        if (id && (text[i] === ',' || text[i] === '}')) fail(`the shorthand property "${id}" refers to a variable`, at)
        if (text[i] === '(') fail(`"${id || 'this property'}" is a method`, at)
        fail('a ":" is expected after the property name')
      }
      i++
      value()
      skip()
      if (text[i] === ',') { i++; continue }
      if (text[i] === '}') { i++; return }
      fail(text[i] === undefined ? 'the object is never closed' : `"${text[i]}" follows a value (expected "," or "}")`)
    }
  }
  const array = () => {
    i++
    for (;;) {
      skip()
      if (text[i] === ']') { i++; return }
      if (text[i] === ',') fail('an array has an empty element')
      value()
      skip()
      if (text[i] === ',') { i++; continue }
      if (text[i] === ']') { i++; return }
      fail(text[i] === undefined ? 'an array is never closed' : `"${text[i]}" follows a value (expected "," or "]")`)
    }
  }
  skip()
  if (text[i] !== '{') fail('meta is not an object literal')
  object()
  return i
}

/** Évalue un littéral déjà vérifié, dans un contexte vm vide, avec un délai court. */
function evaluateLiteral(literal) {
  const context = vm.createContext(Object.create(null), { codeGeneration: { strings: false, wasm: false } })
  const value = vm.runInContext(`(${literal}\n)`, context, { timeout: META_TIMEOUT_MS, filename: '<workflow-meta>' })
  return JSON.parse(JSON.stringify(value))
}

function normalizeMeta(value) {
  if (!isPlainObject(value)) throw new Error(`meta must be an object literal:\n${META_EXAMPLE}`)
  const name = typeof value.name === 'string' ? value.name.trim() : ''
  if (!name) throw new Error(`meta.name is required: a short name for the workflow (e.g. name: 'review-changes').`)
  const description = typeof value.description === 'string' ? value.description.trim() : ''
  if (!description) throw new Error(`meta.description is required: one line saying what the workflow does (shown to the user in the permission request).`)
  let phases = []
  if (value.phases !== undefined && value.phases !== null) {
    if (!Array.isArray(value.phases)) throw new Error(`meta.phases must be an array of { title, detail? } objects, one per phase() call, e.g. phases: [{ title: 'Review' }, { title: 'Verify' }].`)
    if (value.phases.length > 50) throw new Error('meta.phases has too many entries (max 50).')
    phases = value.phases.map((p, i) => {
      if (typeof p === 'string' && p.trim()) return { title: oneLine(p, 100) }
      if (!isPlainObject(p) || typeof p.title !== 'string' || !p.title.trim()) {
        throw new Error(`meta.phases[${i}] must be an object with a non-empty title, e.g. { title: 'Review', detail: 'one agent per file' }.`)
      }
      const out = { title: oneLine(p.title, 100) }
      if (typeof p.detail === 'string' && p.detail.trim()) out.detail = oneLine(p.detail, 300)
      return out
    })
  }
  const meta = { name: oneLine(name, 100), description: oneLine(description, 500), phases }
  if (typeof value.whenToUse === 'string' && value.whenToUse.trim()) meta.whenToUse = oneLine(value.whenToUse, 300)
  return meta
}

/** Corps placé dans une fonction async stricte ; lineOffset -1 garde les numéros de ligne. */
function wrapBody(body) {
  return `(async function () { 'use strict';\n${body}\n})`
}

const SYNTAX_HINTS = [
  [/import statement|Unexpected token 'export'|Unexpected token 'import'/, 'Only the first statement may be `export const meta = {...}`: the rest of the script is the body of an async function, so it has no import or export (and no require: workflow scripts cannot load modules).'],
  [/await is only valid/, 'await is only allowed directly in the script body or inside an async function: mark the enclosing function async (e.g. async (item) => { ... }).'],
  [/Unexpected token ':'|Unexpected identifier|Unexpected token '<'|Unexpected reserved word|Missing initializer/, 'Workflow scripts are plain JavaScript, not TypeScript: remove type annotations (x: string), interfaces, type aliases and generics.'],
]

function sourceExcerpt(lines, line, column, lineShift) {
  const text = lines[line - 1 - lineShift]
  if (text === undefined) return ''
  const num = String(line)
  const out = [`  ${num} | ${text}`]
  if (column) out.push(`  ${' '.repeat(num.length)} | ${' '.repeat(Math.max(0, column - 1))}^`)
  return out.join('\n')
}

function syntaxErrorMessage(err, lines, lineShift) {
  const stack = String(err?.stack || '').split('\n')
  const m = /^<workflow-script>:(\d+)$/.exec(stack[0] || '')
  const message = `${err?.name || 'SyntaxError'}: ${err?.message || err}`
  const hint = SYNTAX_HINTS.find(([re]) => re.test(message))?.[1]
  const parts = []
  if (m) {
    const raw = Number(m[1])
    if (raw > lines.length) {
      parts.push(`The workflow script has a syntax error at the end of the script: ${message} (an unclosed bracket, parenthesis, brace, string or template?).`)
    } else {
      const column = stack[2] && stack[2].includes('^') ? stack[2].indexOf('^') + 1 : null
      const line = raw + lineShift
      parts.push(`The workflow script has a syntax error at line ${line}${column ? `, column ${column}` : ''}: ${message}`)
      const excerpt = sourceExcerpt(lines, line, column, lineShift)
      if (excerpt) parts.push(excerpt)
    }
  } else {
    parts.push(`The workflow script has a syntax error: ${message}`)
  }
  if (hint) parts.push(hint)
  parts.push('Fix the script and call Workflow again.')
  return parts.join('\n')
}

/**
 * Analyse un script de workflow sans l'exécuter.
 * @returns {{ meta, text, lines: string[], lineShift: number, wrapped: string }}
 */
function parseWorkflowScript(raw) {
  const { text, lineShift } = normalizeSource(raw)
  // En-tête : espaces et commentaires, puis `export const meta =` (`export` toléré absent).
  let i = 0
  for (;;) {
    const m = /\s+|\/\/[^\n]*|\/\*[\s\S]*?\*\//y
    m.lastIndex = i
    const r = m.exec(text)
    if (!r || !r[0]) break
    i += r[0].length
  }
  const head = /(export\s+)?const\s+meta\s*=\s*/y
  head.lastIndex = i
  const h = head.exec(text)
  if (!h) {
    throw new Error(`The workflow script must begin with \`export const meta = {...}\`: a pure object literal with name, description and optional phases, followed by the script body. For example:\n${META_EXAMPLE}\nphase('Review')\nconst reviews = await pipeline(args.files, (file) => agent(\`Review \${file} for bugs\`, { label: file }))\nreturn reviews.filter(Boolean)`)
  }
  const literalStart = i + h[0].length
  const literalEnd = scanLiteral(text, literalStart, lineShift)
  let meta
  try {
    meta = evaluateLiteral(text.slice(literalStart, literalEnd))
  } catch (err) {
    throw new Error(`meta could not be evaluated as a literal: ${err?.message || err}`)
  }
  meta = normalizeMeta(meta)
  // `export` remplacé par des espaces : positions inchangées, `meta` reste lisible dans le corps.
  const body = h[1] ? `${text.slice(0, i)}${' '.repeat(h[1].length)}${text.slice(i + h[1].length)}` : text
  const wrapped = wrapBody(body)
  const lines = text.split('\n')
  try {
    // Compilation seulement (rien n'est exécuté) : erreurs de syntaxe localisées.
    new vm.Script(wrapped, { filename: SCRIPT_FILE, lineOffset: -1 })
  } catch (err) {
    throw new Error(syntaxErrorMessage(err, lines, lineShift))
  }
  return { meta, text, lines, lineShift, wrapped }
}

/** Source + analyse : { meta, text, lines, lineShift, wrapped, origin, file }. */
function loadWorkflow(input, ctx) {
  const source = loadSource(input, ctx)
  let parsed
  try {
    parsed = parseWorkflowScript(source.text)
  } catch (err) {
    if (!source.file) throw err
    throw new Error(`${slash(source.file)}: ${err.message}`)
  }
  return { ...parsed, origin: source.origin, file: source.file }
}

// --- Bac à sable (exécuté dans le thread du script) --------------------------------------------

/**
 * API du script, évaluée DANS le contexte vm (son texte y est réévalué : aucune fermeture sur
 * ce module). Seules des chaînes passent par bridgeCall / bridgePost. Renvoie setMain(fn).
 */
function sandboxRuntime(bridgeCall, bridgePost, argsJson, maxItems) {
  'use strict'
  const G = globalThis
  const stringify = JSON.stringify
  const parse = JSON.parse
  const apply = Reflect.apply
  const construct = Reflect.construct
  const define = Object.defineProperty
  const freeze = Object.freeze
  const isArray = Array.isArray
  const P = Promise
  const promiseThen = Promise.prototype.then
  const promiseAll = Promise.all
  const promiseResolve = Promise.resolve
  const RealDate = Date
  const ErrorCtor = Error
  const errors = { TypeError, RangeError, Error }

  const fixed = (obj, key, value) => {
    try { define(obj, key, { value, writable: false, enumerable: false, configurable: false }) } catch {
      try { obj[key] = value } catch { /* propriété figée par le moteur : laissée telle quelle */ }
    }
  }
  const describe = (e) => {
    try {
      if (e && typeof e === 'object') return { name: String(e.name || 'Error'), message: String(e.message ?? ''), stack: String(e.stack || '') }
      return { name: 'Error', message: String(e), stack: '' }
    } catch {
      return { name: 'Error', message: '(an error that cannot be described)', stack: '' }
    }
  }
  const text = (v) => {
    if (typeof v === 'string') return v
    try { const s = stringify(v); if (typeof s === 'string') return s } catch { /* valeur non sérialisable */ }
    try { return String(v) } catch { return '[value]' }
  }
  const send = (op, payload) => { bridgePost(op, stringify(payload)) }
  const itemFailed = (where, index, e) => send('item-error', { where, index, error: describe(e) })

  async function agent(prompt, opts) {
    // Pile capturée au point d'appel : une erreur renvoyée par l'hôte pointe la bonne ligne.
    const site = new ErrorCtor('agent')
    if (typeof prompt !== 'string') throw new TypeError('agent() expects the prompt (a string) as its first argument, e.g. agent(`Review ${file} for bugs`, { label: file }).')
    if (opts !== undefined && opts !== null && (typeof opts !== 'object' || isArray(opts))) {
      throw new TypeError('The second argument of agent() must be an options object: { label?, phase?, schema?, agentType? }.')
    }
    let payload
    try { payload = stringify({ prompt, opts: opts ?? null }) } catch (e) {
      throw new TypeError(`The options of agent() must be plain JSON values (${describe(e).message}).`)
    }
    const raw = await bridgeCall('agent', payload)
    const r = parse(raw)
    if (r && r.error) {
      const Ctor = errors[r.error.name] || ErrorCtor
      const err = new Ctor(String(r.error.message))
      err.stack = `${err.name}: ${err.message}\n${String(site.stack).split('\n').slice(1).join('\n')}`
      throw err
    }
    return r ? r.value : null
  }

  async function parallel(thunks) {
    if (!isArray(thunks)) throw new TypeError('parallel() expects an array of functions, e.g. parallel(files.map((file) => () => agent(`Review ${file}`))).')
    if (thunks.length > maxItems) throw new RangeError(`parallel() accepts at most ${maxItems} items (got ${thunks.length}): split the work into batches.`)
    const runs = []
    for (let i = 0; i < thunks.length; i++) {
      const thunk = thunks[i]
      runs.push(new P((resolve) => {
        let p
        try { p = typeof thunk === 'function' ? thunk() : thunk } catch (e) { itemFailed('parallel()', i, e); resolve(null); return }
        apply(promiseThen, apply(promiseResolve, P, [p]), [resolve, (e) => { itemFailed('parallel()', i, e); resolve(null) }])
      }))
    }
    return apply(promiseAll, P, [runs])
  }

  async function pipeline(items, ...stages) {
    if (!isArray(items)) throw new TypeError('pipeline() expects an array of items first, then the stage functions: pipeline(files, (file) => agent(...), (review, file) => agent(...)).')
    if (items.length > maxItems) throw new RangeError(`pipeline() accepts at most ${maxItems} items (got ${items.length}): split the work into batches.`)
    if (!stages.length) throw new TypeError('pipeline() needs at least one stage function after the items.')
    for (let k = 0; k < stages.length; k++) {
      if (typeof stages[k] !== 'function') throw new TypeError(`pipeline() stage ${k + 1} is not a function: pass functions like (previous, item, index) => agent(...).`)
    }
    const runs = []
    for (let i = 0; i < items.length; i++) {
      const item = items[i]
      runs.push((async () => {
        let prev = item
        for (let k = 0; k < stages.length; k++) {
          try { prev = await stages[k](prev, item, i) } catch (e) { itemFailed(`pipeline() stage ${k + 1}`, i, e); return null }
        }
        return prev
      })())
    }
    return apply(promiseAll, P, [runs])
  }

  function phase(title) {
    if (typeof title !== 'string' || !title.trim()) throw new TypeError("phase() expects a title string, e.g. phase('Review').")
    send('phase', { title })
  }

  function log(...parts) {
    send('log', { message: parts.map(text).join(' ') })
  }

  // Sources de non-déterminisme retirées (comme dans Claude Code).
  const denied = (what, hint) => { throw new ErrorCtor(`${what} is not available in workflow scripts: ${hint}`) }
  function SafeDate(...a) {
    if (new.target === undefined) denied('Date()', 'pass a timestamp in args if you need the current date.')
    if (a.length === 0) denied('new Date() without arguments', 'pass a timestamp in args (e.g. args: { now: "2026-01-01T00:00:00Z" }) and use new Date(args.now).')
    return construct(RealDate, a, new.target)
  }
  SafeDate.prototype = RealDate.prototype
  SafeDate.parse = RealDate.parse
  SafeDate.UTC = RealDate.UTC
  SafeDate.now = function now() { denied('Date.now()', 'pass a timestamp in args if you need the current time.') }
  try { define(RealDate.prototype, 'constructor', { value: SafeDate, writable: true, configurable: true }) } catch { /* noop */ }
  fixed(G, 'Date', SafeDate)
  fixed(Math, 'random', function random() { denied('Math.random()', 'vary the work by item index instead (e.g. use the index in the prompt or the label).') })

  // Pas de formatage de pile programmable : aucun accès aux cadres de l'hôte.
  fixed(ErrorCtor, 'prepareStackTrace', undefined)
  fixed(G, 'Error', ErrorCtor)

  fixed(G, 'agent', agent)
  fixed(G, 'parallel', parallel)
  fixed(G, 'pipeline', pipeline)
  fixed(G, 'phase', phase)
  fixed(G, 'log', log)
  fixed(G, 'console', freeze({ log, info: log, warn: log, error: log, debug: log }))
  fixed(G, 'args', argsJson === undefined ? undefined : parse(argsJson))

  const result = (v) => {
    if (v === undefined) return { empty: true }
    if (typeof v === 'string') return { text: v }
    let s
    try { s = stringify(v, null, 2) } catch (e) { return { text: text(v), note: `the returned value could not be serialized as JSON (${describe(e).message})` } }
    return s === undefined ? { empty: true } : { text: s }
  }
  let main = null
  define(G, '__hectorStart', {
    configurable: true,
    value() {
      delete G.__hectorStart
      const fn = main
      main = null
      if (typeof fn !== 'function') return
      let p
      try { p = fn() } catch (e) { send('done', { ok: false, error: describe(e) }); return }
      apply(promiseThen, p, [(v) => send('done', { ok: true, ...result(v) }), (e) => send('done', { ok: false, error: describe(e) })])
    },
  })
  return function setMain(fn) { main = fn }
}

/** Point d'entrée du thread du script (évalué tel quel : aucune fermeture sur ce module). */
function workerMain() {
  const { parentPort, workerData } = require('node:worker_threads')
  const vm = require('node:vm')
  const pending = new Map()
  let seq = 0
  let finished = false
  const send = (msg) => { try { parentPort.postMessage(msg) } catch { /* port fermé */ } }
  const info = (e) => ({ name: String(e?.name || 'Error'), message: String(e?.message ?? e), code: e?.code ? String(e.code) : null })
  function bridgeCall(op, json) {
    return new Promise((resolve) => {
      if (typeof op !== 'string' || typeof json !== 'string') { resolve('{"error":{"name":"TypeError","message":"Invalid call."}}'); return }
      const id = ++seq
      pending.set(id, resolve)
      send({ t: 'call', id, op, json })
    })
  }
  function bridgePost(op, json) {
    if (typeof op !== 'string' || typeof json !== 'string') return
    if (op === 'done') finished = true
    send({ t: 'post', op, json })
  }
  // Plus aucun appel en attente et script non terminé, une fois les microtâches écoulées :
  // rien ne pourra plus le réveiller (le bac à sable n'a ni minuteries ni E/S).
  const checkStall = () => setImmediate(() => { if (!finished && pending.size === 0) send({ t: 'stalled' }) })
  parentPort.on('message', (msg) => {
    if (!msg || typeof msg !== 'object') return
    if (msg.t === 'ping') send({ t: 'pong', n: msg.n })
    else if (msg.t === 'reply') {
      const resolve = pending.get(msg.id)
      if (!resolve) return
      pending.delete(msg.id)
      resolve(typeof msg.json === 'string' ? msg.json : '{"value":null}')
      checkStall()
    }
  })
  process.on('unhandledRejection', (reason) => {
    let message
    try { message = String((reason && reason.message) || reason) } catch { message = 'unknown' }
    bridgePost('unhandled', JSON.stringify({ message }))
  })
  send({ t: 'ready' })
  try {
    const base = vm.constants && vm.constants.DONT_CONTEXTIFY !== undefined ? vm.constants.DONT_CONTEXTIFY : Object.create(null)
    const context = vm.createContext(base, { name: 'workflow', codeGeneration: { strings: false, wasm: false } })
    const runtime = new vm.Script(`(${workerData.runtime})`, { filename: workerData.runtimeFile }).runInContext(context, { timeout: 2000 })
    const setMain = runtime(bridgeCall, bridgePost, workerData.argsJson, workerData.maxItems)
    const main = new vm.Script(workerData.code, { filename: workerData.filename, lineOffset: -1 }).runInContext(context, { timeout: workerData.syncTimeoutMs })
    setMain(main)
    vm.runInContext('__hectorStart()', context, { timeout: workerData.syncTimeoutMs, filename: workerData.runtimeFile })
    checkStall()
  } catch (e) {
    finished = true
    send({ t: 'fatal', error: info(e) })
  }
}

const RUNTIME_SOURCE = sandboxRuntime.toString()
const WORKER_SOURCE = `'use strict';(${workerMain.toString()})()`

// --- Sorties structurées (schema) ------------------------------------------------------------

let ajvInstance = null
const validators = new Map()

function schemaAjv() {
  if (!ajvInstance) {
    const Ajv = require('ajv')
    // Réparations déterministes : types scalaires convertis, propriétés interdites retirées.
    ajvInstance = new Ajv({ allErrors: true, strict: false, coerceTypes: true, removeAdditional: true, useDefaults: true, validateFormats: false, logger: false })
  }
  return ajvInstance
}

/** Schéma d'agent() vérifié et compilé : { schema, validate } ; lève une erreur explicite. */
function compileSchema(raw) {
  if (!isPlainObject(raw)) throw new Error("agent() option schema must be a JSON Schema object whose root is { type: 'object', properties: {...} }.")
  // $schema (version du brouillon) et $id racine retirés : ajv les refuserait ou les mettrait en cache.
  let schema = { ...raw }
  delete schema.$schema
  delete schema.$id
  if (schema.type === undefined && isPlainObject(schema.properties)) schema = { ...schema, type: 'object' }
  if (schema.type !== 'object') {
    throw new Error(`agent() option schema must describe an object at its root (type: 'object', got ${JSON.stringify(schema.type ?? null)}): wrap a list in a property, e.g. { type: 'object', properties: { items: { type: 'array', items: {...} } }, required: ['items'] }.`)
  }
  if (schema.properties !== undefined && !isPlainObject(schema.properties)) throw new Error('agent() option schema: properties must be an object mapping each property name to its schema.')
  if (schema.required !== undefined) {
    if (!Array.isArray(schema.required) || schema.required.some((k) => typeof k !== 'string')) throw new Error('agent() option schema: required must be an array of property names.')
    const missing = schema.required.filter((k) => !Object.prototype.hasOwnProperty.call(schema.properties || {}, k))
    if (missing.length) throw new Error(`agent() option schema: required lists ${missing.map((k) => `"${k}"`).join(', ')}, which ${missing.length > 1 ? 'are' : 'is'} not defined in properties.`)
  }
  const key = JSON.stringify(schema)
  let validate = validators.get(key)
  if (!validate) {
    try { validate = schemaAjv().compile(schema) } catch (err) {
      throw new Error(`agent() option schema is not a valid JSON Schema: ${err?.message || err}`)
    }
    if (validators.size > 200) validators.clear()
    validators.set(key, validate)
  }
  return { schema, validate }
}

function matchBrace(s, start) {
  let depth = 0
  let inString = false
  let escaped = false
  for (let i = start; i < s.length; i++) {
    const c = s[i]
    if (inString) {
      if (escaped) escaped = false
      else if (c === '\\') escaped = true
      else if (c === '"') inString = false
      continue
    }
    if (c === '"') inString = true
    else if (c === '{') depth++
    else if (c === '}' && --depth === 0) return i
  }
  return -1
}

/** Objets équilibrés « {…} » d'un texte, dans l'ordre (au plus `max`). */
function balancedObjects(s, max = 20) {
  const out = []
  let i = 0
  while (i < s.length && out.length < max) {
    const start = s.indexOf('{', i)
    if (start === -1) break
    const end = matchBrace(s, start)
    if (end === -1) { i = start + 1; continue }
    out.push(s.slice(start, end + 1))
    i = end + 1
  }
  return out
}

/**
 * Valeurs JSON candidates d'une réponse d'agent, de la plus probable à la moins probable :
 * texte entier, blocs ```json, objets équilibrés, puis réparation du JSON approximatif.
 */
function jsonCandidates(text) {
  const s = String(text ?? '').slice(0, 400000).trim()
  if (!s) return []
  let loose = null
  try { loose = require('../toolcalls').parseLooseJson } catch { loose = null }
  const out = []
  const attempt = (t, repair) => {
    try { out.push(JSON.parse(t)); return } catch { /* suite */ }
    if (repair && loose) { try { out.push(loose(t)) } catch { /* rien d'exploitable */ } }
  }
  attempt(s, false)
  for (const m of s.matchAll(/```[ \t]*(?:json5?|javascript|js)?[ \t]*\n([\s\S]*?)```/gi)) attempt(m[1].trim(), true)
  for (const obj of balancedObjects(s)) attempt(obj, true)
  if (!out.length) attempt(s, true)
  return out
}

function formatAjvError(e) {
  const at = e.instancePath ? e.instancePath.replace(/^\//, '').replace(/\//g, '.') : ''
  if (e.keyword === 'required') return `${at ? `${at}: ` : ''}missing required property "${e.params.missingProperty}"`
  if (e.keyword === 'enum') return `${at || 'the value'} must be one of ${e.params.allowedValues.map((v) => JSON.stringify(v)).join(', ')}`
  return `${at || 'the object'} ${e.message}`
}

/** Réponse d'agent → objet conforme au schéma : { ok, value } | { ok: false, summary, detail }. */
function checkStructured(text, { validate }) {
  const candidates = jsonCandidates(text)
  if (!candidates.length) return { ok: false, summary: 'no JSON object found', detail: 'the final message contained no JSON object.' }
  let errors = null
  let sawObject = false
  for (const value of candidates) {
    if (!isPlainObject(value)) continue
    sawObject = true
    const copy = JSON.parse(JSON.stringify(value))
    if (validate(copy)) return { ok: true, value: copy }
    if (!errors) errors = (validate.errors || []).slice(0, 10).map(formatAjvError)
  }
  if (!sawObject) return { ok: false, summary: 'the JSON value is not an object', detail: 'the final message contained JSON, but its root is not an object.' }
  const list = [...new Set(errors || [])]
  return { ok: false, summary: list.join('; ') || 'schema mismatch', detail: `the JSON object does not match the schema:\n${list.map((e) => `- ${e}`).join('\n')}` }
}

// --- Consignes des agents ----------------------------------------------------------------------

const AGENT_NOTE = `<system-reminder>You are one step of an automated workflow: a script started you and receives your final message verbatim as data; no human reads it directly. Do the task with your tools, then end with a final message that contains only the requested result: no greeting, no question, no offer of further help. Nobody can approve tool calls for you: anything that needs the user's permission is refused, so do what is allowed and say in your result what could not be done.</system-reminder>`

function schemaNote(schema) {
  return `<system-reminder>You are one step of an automated workflow: a script started you and parses your final message as data; no human reads it directly. Do the task with your tools, then end with a final message that is exactly ONE JSON object matching the JSON Schema below: no text before or after it (a \`\`\`json code block is accepted). Nobody can approve tool calls for you: anything that needs the user's permission is refused, so do what is allowed and report what could not be done inside the JSON object when the schema has a place for it.
JSON Schema:
${JSON.stringify(schema, null, 2)}</system-reminder>`
}

function retryPrompt(prompt, previous, check, schema) {
  return `${prompt}

<previous_attempt>
${clip(String(previous ?? '').trim(), RETRY_ANSWER_CHARS) || '(empty)'}
</previous_attempt>

<system-reminder>A previous attempt at this task ended with the final message above, which could not be used: ${check.detail}
If it already contains the needed information, reply with that information in the required format; otherwise finish the work first. Your final message must be ONLY the JSON object.</system-reminder>

${schemaNote(schema)}`
}

function defaultLabel(prompt) {
  const first = String(prompt).trim().split('\n').find((l) => l.trim()) || 'agent'
  return oneLine(first.split(/\s+/).slice(0, 8).join(' '), 60)
}

function concurrencyFor(ctx) {
  const configured = ctx?.settings?.code?.workflowConcurrency
  if (Number.isInteger(configured) && configured >= 1) return Math.min(configured, 16)
  return ctx?.providerInfo?.isLocal === false ? 4 : 1
}

const RUNTIME_HINTS = [
  [/Cannot read propert(?:y|ies) of (?:null|undefined)|is not iterable|of null|of undefined/, 'agent() resolves to null when an agent fails or returns no valid result, and parallel()/pipeline() turn failed items into null: check for null before using a result (results.filter(Boolean), review?.findings ?? []).'],
  [/\b(require|process|fs|fetch|setTimeout|setInterval|Buffer|module|exports|__dirname) is not defined/, 'Workflow scripts only have agent(), parallel(), pipeline(), phase(), log(), args and the standard JavaScript built-ins: no require, process, file system, network or timers. Let the agents read and write files with their tools.'],
  [/is not defined/, 'Only agent(), parallel(), pipeline(), phase(), log(), args and the standard JavaScript built-ins exist in a workflow script: declare your own variables and helper functions in the script.'],
]

// --- Exécution d'un workflow -------------------------------------------------------------------

class WorkflowRun {
  constructor({ ctx, reg, loaded, args, limits }) {
    this.ctx = ctx
    this.reg = reg
    this.loaded = loaded
    this.meta = loaded.meta
    this.args = args
    this.limits = limits
    this.limit = concurrencyFor(ctx)
    this.controller = new AbortController()
    this.agents = [] // { n, label, phase, agentType, status, toolCalls, activity, startedAt, finishedAt, agentId, error }
    this.inflight = new Set()
    this.queue = []
    this.active = 0
    this.phase = null
    this.logs = []
    this.itemErrors = 0
    this.ignoredOptions = new Set()
    this.stopping = false
    this.concluded = false
    this.terminating = false
    this.startedAt = Date.now()
    this.pingAt = 0
    this.done = new Promise((resolve) => { this.resolveDone = resolve })
  }

  // --- Démarrage ----------------------------------------------------------------------------

  start() {
    const { meta } = this
    this.entry = this.reg.create({
      kind: 'workflow',
      name: meta.name,
      description: meta.description,
      stop: () => { this.conclude('killed', () => this.stoppedResult()); return true },
      read: (opts) => this.read(opts),
      meta: { wait: (ms, signal) => this.wait(ms, signal), phases: meta.phases },
    })
    this.id = this.entry.id
    const from = this.loaded.file ? ` (${slash(this.loaded.file)})` : ''
    this.reg.append(this.id, `--- Workflow "${meta.name}" started${from}: ${meta.description} ---\n`)
    if (this.args !== undefined) this.reg.append(this.id, `args: ${oneLine(JSON.stringify(this.args), 500)}\n`)
    this.reg.append(this.id, `Up to ${plural(this.limit, 'agent')} at a time, at most ${this.limits.maxAgents} agents.\n`)
    try {
      this.spawn()
    } catch (err) {
      this.concluded = true
      this.reg.finish(this.id, { status: 'failed', notify: false })
      throw new Error(`The workflow could not start: ${err?.message || err}`)
    }
    try { this.runtimeState = require('../../runtimeState'); this.runtimeState.beginChat?.() } catch { this.runtimeState = null }
    this.deadlineTimer = setTimeout(() => {
      this.conclude('failed', () => `The workflow exceeded its time limit (${duration(this.limits.deadlineMs)}) and was stopped. ${this.countsText()}. Split the work into smaller workflows.`)
    }, this.limits.deadlineMs)
    this.deadlineTimer.unref?.()
    this.updateActivity()
    return this.entry
  }

  spawn() {
    const worker = new Worker(WORKER_SOURCE, {
      eval: true,
      execArgv: [],
      env: {},
      resourceLimits: { maxOldGenerationSizeMb: this.limits.memoryMb },
      workerData: {
        code: this.loaded.wrapped,
        filename: SCRIPT_FILE,
        runtime: RUNTIME_SOURCE,
        runtimeFile: RUNTIME_FILE,
        argsJson: this.args === undefined ? undefined : JSON.stringify(this.args),
        maxItems: this.limits.maxItems,
        syncTimeoutMs: this.limits.syncTimeoutMs,
      },
    })
    this.worker = worker
    worker.on('message', (msg) => this.onMessage(msg))
    worker.on('error', (err) => {
      if (this.concluded) return
      const oom = err?.code === 'ERR_WORKER_OUT_OF_MEMORY'
      this.conclude('failed', () => oom
        ? `The workflow script ran out of memory (limit ${this.limits.memoryMb} MB) and was stopped. ${this.countsText()}. Keep less data in the script: let the agents return compact results.`
        : `The workflow script crashed: ${err?.message || err}. ${this.countsText()}.`)
    })
    worker.on('exit', (code) => {
      if (!this.concluded && !this.terminating) this.conclude('failed', () => `The workflow script stopped unexpectedly (exit code ${code}). ${this.countsText()}.`)
    })
  }

  startHeartbeat() {
    if (this.heartbeat) return
    let n = 0
    let last = Date.now()
    this.heartbeat = setInterval(() => {
      if (this.concluded) return
      const now = Date.now()
      // Ce thread-ci a été bloqué : la mesure en cours ne dit rien du script, on recommence.
      if (now - last > this.limits.heartbeatMs * 3) this.pingAt = 0
      last = now
      if (this.pingAt && now - this.pingAt > this.limits.syncTimeoutMs + this.limits.heartbeatMs) {
        this.conclude('failed', () => `The workflow script ran for more than ${duration(this.limits.syncTimeoutMs)} without awaiting anything (an infinite loop, or a very long synchronous computation) and was stopped. ${this.countsText()}. Make sure every loop makes progress (a while loop must await agent() and change its condition).`)
        return
      }
      if (!this.pingAt) {
        this.pingAt = now
        try { this.worker.postMessage({ t: 'ping', n: ++n }) } catch { /* thread arrêté */ }
      }
    }, this.limits.heartbeatMs)
    this.heartbeat.unref?.()
  }

  // --- Messages du thread du script ----------------------------------------------------------

  onMessage(msg) {
    if (!msg || typeof msg !== 'object' || this.concluded) return
    switch (msg.t) {
      case 'ready': this.startHeartbeat(); break
      case 'pong': this.pingAt = 0; break
      case 'call': this.onCall(msg); break
      case 'post': this.onPost(msg.op, safeParse(msg.json) || {}); break
      case 'stalled':
        if (!this.inflight.size && !this.queue.length) {
          this.conclude('failed', () => `The workflow script is waiting for a promise that can never settle: no agent is running and nothing else can resolve it (e.g. an \`await new Promise(...)\` that is never resolved). Only agent(), parallel() and pipeline() produce asynchronous results in a workflow script. ${this.countsText()}.`)
        }
        break
      case 'fatal': this.onFatal(msg.error || {}); break
      default: break
    }
  }

  onCall(msg) {
    const reply = (r) => {
      if (this.terminating) return
      const json = r.error ? JSON.stringify({ error: r.error }) : JSON.stringify({ value: r.value === undefined ? null : r.value })
      try { this.worker.postMessage({ t: 'reply', id: msg.id, json }) } catch { /* thread arrêté */ }
    }
    if (msg.op !== 'agent') { reply({ error: { name: 'Error', message: `Unknown operation "${msg.op}".` } }); return }
    const run = this.runAgent(safeParse(msg.json) || {}).catch((err) => ({ error: { name: 'Error', message: err?.message || String(err) } }))
    this.inflight.add(run)
    run.then((r) => { this.inflight.delete(run); reply(r) })
  }

  onPost(op, data) {
    switch (op) {
      case 'phase': this.setPhase(data.title); break
      case 'log': this.addLog(data.message); break
      case 'item-error': {
        this.itemErrors++
        const loc = this.locate(data.error?.stack)
        this.journal(`${data.where} failed for item ${data.index}${loc ? ` (line ${loc.line})` : ''}: ${data.error?.name || 'Error'}: ${oneLine(data.error?.message, 300)} → null`)
        break
      }
      case 'unhandled': this.journal(`Unhandled promise rejection in the script: ${oneLine(data.message, 300)}`); break
      case 'done':
        if (data.ok) this.conclude('completed', this.completedResult(data))
        else this.conclude('failed', this.failedResult(data.error || {}))
        break
      default: break
    }
  }

  onFatal(error) {
    if (error.code === 'ERR_SCRIPT_EXECUTION_TIMEOUT') {
      this.conclude('failed', () => `The workflow script ran for more than ${duration(this.limits.syncTimeoutMs)} without awaiting anything (an infinite loop, or a very long synchronous computation) and was stopped. ${this.countsText()}. Make sure every loop makes progress.`)
    } else {
      this.conclude('failed', `The workflow script could not start: ${error.name || 'Error'}: ${error.message || 'unknown error'}.`)
    }
  }

  // --- Phases, journal, progression ------------------------------------------------------------

  journal(text) {
    this.reg.append(this.id, `[${clock()}] ${text}\n`)
  }

  setPhase(title) {
    const t = oneLine(title, 100)
    if (!t) return
    this.phase = t
    this.journal(`Phase: ${t}`)
    this.updateActivity()
  }

  addLog(message) {
    const text = String(message ?? '').slice(0, 4000)
    this.logs.push(`[${clock()}] ${oneLine(text, 500)}`)
    if (this.logs.length > LOG_KEEP) this.logs.splice(0, this.logs.length - LOG_KEEP)
    this.journal(`log: ${text}`)
  }

  counts() {
    const c = { total: this.agents.length, completed: 0, failed: 0, killed: 0, running: 0, queued: 0 }
    for (const a of this.agents) c[a.status] = (c[a.status] || 0) + 1
    c.finished = c.completed + c.failed + c.killed
    return c
  }

  countsText() {
    const c = this.counts()
    if (!c.total) return 'No agent had been started'
    const parts = [`${c.completed} completed`]
    if (c.failed) parts.push(`${c.failed} failed`)
    if (c.killed) parts.push(`${c.killed} stopped`)
    if (c.running) parts.push(`${c.running} running`)
    if (c.queued) parts.push(`${c.queued} queued`)
    return `Agents: ${c.total} started (${parts.join(', ')})`
  }

  updateActivity() {
    if (this.concluded) return
    const c = this.counts()
    const activity = `${this.phase ? `Phase ${this.phase} · ` : ''}${c.finished}/${c.total} agents`
    const steps = this.agents.reduce((sum, a) => sum + (a.toolCalls || 0), 0)
    this.reg.update(this.id, { activity, steps })
  }

  // --- agent() ----------------------------------------------------------------------------------

  acquire() {
    if (this.stopping) return Promise.resolve(false)
    if (this.active < this.limit) { this.active++; return Promise.resolve(true) }
    return new Promise((resolve) => this.queue.push(resolve))
  }

  release() {
    if (!this.stopping) {
      const next = this.queue.shift()
      if (next) { next(true); return } // la place passe directement au suivant
    }
    this.active = Math.max(0, this.active - 1)
  }

  async runAgent(payload) {
    const fail = (name, message) => ({ error: { name, message } })
    const prompt = payload.prompt
    if (typeof prompt !== 'string' || !prompt.trim()) return fail('TypeError', 'agent() expects a non-empty prompt string as its first argument, e.g. agent(`Review ${file} for bugs`, { label: file }).')
    const opts = isPlainObject(payload.opts) ? payload.opts : {}
    for (const key of Object.keys(opts)) {
      if (AGENT_OPTIONS.includes(key) || this.ignoredOptions.has(key)) continue
      this.ignoredOptions.add(key)
      this.journal(`agent(): option "${key}" is not supported by Hector Code and was ignored (supported: ${AGENT_OPTIONS.join(', ')}).`)
    }
    for (const key of ['label', 'phase', 'agentType']) {
      if (opts[key] !== undefined && opts[key] !== null && typeof opts[key] !== 'string') return fail('TypeError', `agent() option ${key} must be a string.`)
    }
    let structured = null
    if (opts.schema !== undefined && opts.schema !== null) {
      try { structured = compileSchema(opts.schema) } catch (err) { return fail('TypeError', err.message) }
    }
    if (this.stopping) return { value: null }
    if (this.agents.length >= this.limits.maxAgents) {
      return fail('RangeError', `This workflow has already started ${this.limits.maxAgents} agents, the maximum for one workflow. Give each agent a larger share of the work (several items per agent), or split the work across several workflows.`)
    }
    const rec = {
      n: this.agents.length + 1,
      label: opts.label && opts.label.trim() ? oneLine(opts.label, 80) : defaultLabel(prompt),
      phase: opts.phase && opts.phase.trim() ? oneLine(opts.phase, 100) : this.phase,
      agentType: opts.agentType && opts.agentType.trim() ? opts.agentType.trim() : DEFAULT_AGENT_TYPE,
      status: 'queued', toolCalls: 0, activity: '', startedAt: null, finishedAt: null, agentId: null, error: null,
    }
    this.agents.push(rec)
    this.updateActivity()
    const got = await this.acquire()
    if (!got || this.stopping) {
      if (got) this.release()
      rec.status = 'killed'
      rec.finishedAt = Date.now()
      this.updateActivity()
      return { value: null }
    }
    rec.status = 'running'
    rec.startedAt = Date.now()
    this.journal(`agent #${rec.n} started: ${rec.label}${rec.phase ? ` [${rec.phase}]` : ''}${rec.agentType !== DEFAULT_AGENT_TYPE ? ` (${rec.agentType})` : ''}`)
    this.updateActivity()
    try {
      const value = structured ? await this.structured(rec, prompt, structured) : await this.plain(rec, prompt)
      rec.status = value === null ? 'failed' : 'completed'
      if (value === null) rec.error = 'no valid JSON object'
      this.journal(`agent #${rec.n} ${value === null ? 'returned no valid result (null)' : 'completed'}: ${rec.label} (${plural(rec.toolCalls, 'tool call')})`)
      if (value !== null) {
        const shown = typeof value === 'string' ? value : JSON.stringify(value)
        this.reg.append(this.id, `${clip(shown, JOURNAL_VALUE_CHARS).replace(/^/gm, '    ')}\n`)
      }
      return { value }
    } catch (err) {
      const message = err?.message || String(err)
      if (UNKNOWN_AGENT_RE.test(message)) {
        rec.status = 'failed'
        rec.error = message
        this.journal(`agent #${rec.n} failed: ${rec.label}: ${message}`)
        return fail('Error', `agent() option agentType: ${message}`)
      }
      const killed = this.controller.signal.aborted
      rec.status = killed ? 'killed' : 'failed'
      rec.error = killed ? 'stopped' : message
      this.journal(`agent #${rec.n} ${killed ? 'stopped' : `failed: ${oneLine(message, 300)}`}: ${rec.label}`)
      return { value: null }
    } finally {
      rec.finishedAt = Date.now()
      rec.activity = ''
      this.release()
      this.updateActivity()
    }
  }

  async invoke(rec, prompt) {
    const signal = this.controller.signal
    if (signal.aborted) throw new Error('The workflow was stopped.')
    const base = rec.toolCalls
    const res = await this.ctx.runHeadlessAgent({
      prompt,
      subagentType: rec.agentType,
      description: rec.label,
      signal,
      onStep: (name, summary, calls) => {
        rec.toolCalls = base + (Number(calls) || 0)
        rec.activity = oneLine(`${name}${summary ? ` ${summary}` : ''}`, 120)
        this.updateActivity()
      },
    })
    if (res?.agentId) rec.agentId = res.agentId
    if (Number.isFinite(res?.toolCalls)) rec.toolCalls = base + res.toolCalls
    if (signal.aborted) throw new Error('The workflow was stopped.')
    return res || {}
  }

  async plain(rec, prompt) {
    const res = await this.invoke(rec, `${prompt}\n\n${AGENT_NOTE}`)
    return String(res.text ?? '').trim()
  }

  async structured(rec, prompt, compiled) {
    const first = await this.invoke(rec, `${prompt}\n\n${schemaNote(compiled.schema)}`)
    let check = checkStructured(first.text, compiled)
    if (check.ok) return check.value
    this.journal(`agent #${rec.n}: the answer is not a valid JSON object for its schema (${oneLine(check.summary, 300)}); retrying once.`)
    const second = await this.invoke(rec, retryPrompt(prompt, first.text, check, compiled.schema))
    check = checkStructured(second.text, compiled)
    if (check.ok) return check.value
    this.journal(`agent #${rec.n}: still no valid JSON object after the retry (${oneLine(check.summary, 300)}).`)
    return null
  }

  // --- Fin ----------------------------------------------------------------------------------

  locate(stack) {
    const m = /<workflow-script>:(\d+):(\d+)/.exec(String(stack || ''))
    if (!m) return null
    return { line: Number(m[1]) + this.loaded.lineShift, column: Number(m[2]) }
  }

  failureNote() {
    const failed = this.agents.filter((a) => a.status === 'failed').length
    const parts = []
    if (failed) parts.push(`${failed} of ${plural(this.agents.length, 'agent')} failed or returned no valid result (agent() returned null for them)`)
    if (this.itemErrors) parts.push(`${plural(this.itemErrors, 'parallel()/pipeline() item')} failed (null in the results)`)
    return parts.length ? `(${parts.join('; ')}: details in ${slash(this.entry.outputFile || 'the task output')})` : ''
  }

  completedResult(data) {
    const parts = []
    const text = data.empty ? null : String(data.text ?? '')
    if (text === null) parts.push('(The workflow script returned no value.)')
    else if (!text.trim()) parts.push('(The workflow script returned an empty string.)')
    else if (text.length > RESULT_CHARS) {
      this.reg.append(this.id, `--- Complete result (${text.length} characters) ---\n${text}\n`)
      parts.push(`${text.slice(0, RESULT_CHARS)}\n[... ${text.length - RESULT_CHARS} more characters: the complete result is in ${slash(this.entry.outputFile || 'the task output')} ...]`)
    } else parts.push(text)
    if (data.note) parts.push(`(Note: ${data.note}.)`)
    const failures = this.failureNote()
    if (failures) parts.push(failures)
    return parts.join('\n\n')
  }

  failedResult(error) {
    const loc = this.locate(error.stack)
    const message = `${error.name || 'Error'}: ${error.message || 'unknown error'}`
    const parts = [`The workflow script failed${loc ? ` at line ${loc.line}, column ${loc.column}` : ''}: ${message}`]
    if (loc) {
      const excerpt = sourceExcerpt(this.loaded.lines, loc.line, loc.column, this.loaded.lineShift)
      if (excerpt) parts.push(excerpt)
    }
    const hint = RUNTIME_HINTS.find(([re]) => re.test(message))?.[1]
    if (hint) parts.push(hint)
    parts.push(`${this.countsText()} before the error. Fix the script and run the workflow again.`)
    return parts.join('\n')
  }

  stoppedResult() {
    return `The workflow was stopped before it finished. ${this.countsText()}.${this.logs.length ? `\nLast log lines:\n${this.logs.slice(-5).join('\n')}` : ''}`
  }

  terminateWorker() {
    if (!this.worker || this.terminating) return
    this.terminating = true
    try { this.worker.terminate().catch(() => {}) } catch { /* déjà arrêté */ }
  }

  /**
   * Termine le workflow (une seule fois) : agents arrêtés, thread fermé, tâche close.
   * `result` : texte, ou fonction appelée une fois les agents arrêtés (décomptes à jour).
   */
  async conclude(status, result) {
    if (this.concluded) return this.done
    this.concluded = true
    this.stopping = true
    clearTimeout(this.deadlineTimer)
    clearInterval(this.heartbeat)
    for (const resolve of this.queue.splice(0)) resolve(false)
    const orphans = this.agents.filter((a) => a.status === 'running').length
    this.controller.abort()
    this.terminateWorker()
    if (this.inflight.size) {
      const grace = new AbortController()
      await Promise.race([Promise.allSettled([...this.inflight]), sleep(this.limits.stopGraceMs, grace.signal)])
      grace.abort()
    }
    for (const a of this.agents) if (a.status === 'queued' || a.status === 'running') a.status = 'killed'
    let text = String(typeof result === 'function' ? result() : result)
    if (status === 'completed' && orphans) {
      text += `\n\n(Note: ${plural(orphans, 'agent')} still running when the script returned ${orphans === 1 ? 'was' : 'were'} stopped: await every agent() call, e.g. through parallel() or pipeline().)`
    }
    const c = this.counts()
    const verb = status === 'completed' ? 'completed' : status === 'failed' ? 'failed' : 'was stopped'
    const summary = `Workflow "${this.meta.name}" ${verb} (${plural(c.total, 'agent')}${c.failed ? `, ${c.failed} failed` : ''})`
    this.reg.append(this.id, `--- ${status} after ${duration(Date.now() - this.startedAt)} ---\n${status === 'completed' ? clip(text, RESULT_CHARS + 2000) : text}\n`)
    this.reg.finish(this.id, { status, result: text, summary })
    try { this.runtimeState?.endChat?.() } catch { /* noop */ }
    this.resolveDone()
    return this.done
  }

  wait(ms, signal) {
    const timer = new AbortController()
    const onAbort = () => timer.abort()
    signal?.addEventListener?.('abort', onAbort, { once: true })
    return Promise.race([this.done, sleep(ms, timer.signal)]).finally(() => {
      timer.abort()
      signal?.removeEventListener?.('abort', onAbort)
    })
  }

  progressText() {
    const c = this.counts()
    const lines = [`Workflow "${this.meta.name}" (${this.id}): running for ${duration(Date.now() - this.startedAt)}.`]
    const titles = [...new Set([...this.meta.phases.map((p) => p.title), ...this.agents.map((a) => a.phase).filter(Boolean)])]
    if (this.phase || titles.length) lines.push(`Phase: ${this.phase || '(none yet)'}${titles.length ? ` (phases: ${titles.join(' → ')})` : ''}`)
    lines.push(`${this.countsText()}; at most ${this.limits.maxAgents} per workflow, up to ${this.limit} at a time.`)
    const running = this.agents.filter((a) => a.status === 'running')
    if (running.length) {
      lines.push('Running now:')
      for (const a of running) lines.push(`- #${a.n} ${a.label}${a.phase ? ` [${a.phase}]` : ''}: ${plural(a.toolCalls, 'tool call')}${a.activity ? `, last: ${a.activity}` : ''}`)
    }
    const failed = this.agents.filter((a) => a.status === 'failed').slice(-5)
    if (failed.length) {
      lines.push('Failed agents:')
      for (const a of failed) lines.push(`- #${a.n} ${a.label}: ${oneLine(a.error, 200)}`)
    }
    if (this.logs.length) lines.push('Recent log:', ...this.logs.slice(-10))
    if (this.entry.outputFile) lines.push(`Full log: ${slash(this.entry.outputFile)}`)
    return lines.join('\n')
  }

  async read({ filter = null, block = false, timeoutMs = 30000, signal = null } = {}) {
    if (block && this.entry.status === 'running') await this.wait(timeoutMs, signal)
    const status = this.entry.status
    let output = status === 'running' ? this.progressText() : String(this.entry.result || '')
    if (filter instanceof RegExp) output = output.split('\n').filter((l) => filter.test(l)).join('\n')
    return { status, output }
  }
}

// --- Description et outil ------------------------------------------------------------------------

const DESCRIPTION = `Run a workflow: a JavaScript script that orchestrates subagents deterministically (fan-out over many items, multi-stage pipelines, independent verification) and returns one result. The workflow runs in the background; its result reaches you later in a <task-notification>.

ONLY call this tool when the user has explicitly opted into multi-agent orchestration. Workflows can spawn dozens of agents and take a long time; the user must request that scale, not have it inferred. Explicit opt-in means one of:
- The user directly asked you to run a workflow or use multi-agent orchestration in their own words ("use a workflow", "run a workflow", "fan out agents", "orchestrate this with subagents"). The ask must be in the user's words — a task that would merely benefit from a workflow does not count.
- The user invoked a slash command whose instructions tell you to call Workflow.

For any other task — even one that would clearly benefit from parallelism (a migration across many files, an audit, a review along several dimensions, a sweep of a codebase too large for one context) — do NOT call this tool. Use the Agent tool (if available) for individual subagents, or briefly describe what a multi-agent workflow could do and how long it would roughly take, and ask the user whether to run it. Mention they can ask for one with "use a workflow" in a future message to skip the ask.

When you run one:
- Scout first yourself (list the files, scope the change) to build the work list, then pass it in args.
- Not for a task you can do yourself in a few steps, nor for one or two subagents: use Agent.

Cost: every agent() call is a complete subagent run that consumes model time. With a local model the agents run one after another (one GPU serves one request at a time), so 20 agents take about 20 times as long as one. Keep the number of agents proportionate to the task (at most 200 per workflow).

Script format (plain JavaScript; the body runs inside an async function, so use await and return directly):
export const meta = {
  name: 'review-changes',
  description: 'Review the changed files, then verify each finding',
  phases: [{ title: 'Review', detail: 'one agent per file' }, { title: 'Verify' }],
}
const FINDINGS = { type: 'object', properties: { findings: { type: 'array', items: { type: 'object', properties: { line: { type: 'integer' }, issue: { type: 'string' } }, required: ['issue'] } } }, required: ['findings'] }
const VERDICT = { type: 'object', properties: { real: { type: 'boolean' }, reason: { type: 'string' } }, required: ['real'] }
const results = await pipeline(args.files,
  (file) => agent(\`Review \${file} for bugs. Report only real problems.\`, { label: \`review \${file}\`, phase: 'Review', schema: FINDINGS }),
  (review, file) => parallel((review?.findings ?? []).map((f) => () =>
    agent(\`In \${file}, line \${f.line}: "\${f.issue}". Check the code: is this a real bug?\`, { label: \`verify \${file}\`, phase: 'Verify', schema: VERDICT })
      .then((v) => (v?.real ? { file, ...f } : null)))),
)
const confirmed = results.filter(Boolean).flat().filter(Boolean)
log(\`\${confirmed.length} confirmed findings\`)
return confirmed

API (the only globals besides the standard JavaScript built-ins):
- agent(prompt, { label?, phase?, schema?, agentType? }) → Promise: runs a subagent and resolves to its final message (a string). The prompt must be a complete, self-contained task: the agent knows nothing else. With schema (a JSON Schema whose root is { type: 'object', properties }), it resolves to a validated object (one automatic retry on mismatch). Resolves to null if the agent fails, is stopped or gives no valid object: check for null. label: short name shown in the progress; phase: the progress group (pass it inside pipeline/parallel stages); agentType: an Agent subagent type (default "general-purpose").
- pipeline(items, stage1, stage2, ...) → Promise<array>: each item goes through all the stages on its own, with no barrier between stages. Each stage receives (previousResult, item, index); the first stage receives the item. A stage that throws turns its item into null and skips the remaining stages.
- parallel(thunks) → Promise<array>: runs functions returning promises concurrently and waits for ALL of them (a barrier). A thunk that throws gives null; parallel never rejects.
- phase(title): starts a progress phase (use the titles of meta.phases). log(...values): adds a line to the progress log.
- args: the args value of this tool call, verbatim (undefined if not given). Pass arrays and objects as real JSON values, not as a JSON-encoded string.

Rules:
- meta must be a PURE literal (no variables, function calls, spreads or template interpolation); name and description are required.
- Plain JavaScript only: no TypeScript, no import/export besides meta, no require, file system, network, timers or Node.js APIs (the agents use their tools for that). Date.now(), new Date() without arguments and Math.random() throw: pass a timestamp in args if needed.
- Default to pipeline() for multi-stage work. Use a parallel() barrier only when a stage needs ALL the previous results together (deduplicating findings, stopping early when nothing was found).
- Agents run a few at a time (one at a time with a local model); the rest wait in a queue. They cannot ask the user for permission: what needs approval is refused, so give them read-only work or work that is already allowed.
- The return value is the workflow's result (objects are sent as indented JSON, up to about 20,000 characters): return a compact synthesis, not raw dumps.

Saved workflows: .hector/workflows/<name>.js in the project, or workflows/<name>.js in the Hector data folder; run one with { name, args }. scriptPath runs a script file of the project.

After the call you get the workflow ID (workflow_N). You will be notified with its result: do not poll it. TaskOutput <id> shows its progress; TaskStop <id> stops it with all its agents.`

/** Tolérances : nom avec chemin ou extension, chemin passé comme script, chaînes vides. */
function normalizeInput(args) {
  if (!args || typeof args !== 'object') return args
  if (typeof args.name === 'string') {
    const n = args.name.trim()
    if (/[\\/]/.test(n) && (args.scriptPath === undefined || args.scriptPath === '')) {
      args.scriptPath = n
      delete args.name
    } else {
      args.name = n.replace(/\.js$/i, '')
    }
  }
  if (typeof args.script === 'string' && (args.scriptPath === undefined || args.scriptPath === '') && /^[^\s{}()`'"=;]+\.(?:m|c)?js$/i.test(args.script.trim())) {
    args.scriptPath = args.script.trim()
    delete args.script
  }
  for (const k of ['script', 'name', 'scriptPath']) {
    if (typeof args[k] === 'string' && !args[k].trim()) delete args[k]
  }
  return args
}

function previewOf(loaded) {
  const text = loaded.text
  const script = text.length > PREVIEW_CHARS ? `${text.slice(0, PREVIEW_CHARS)}\n// … (${text.length - PREVIEW_CHARS} more characters)` : text
  return { type: 'workflow', name: loaded.meta.name, description: loaded.meta.description, phases: loaded.meta.phases, script }
}

/**
 * Outil Workflow. `options` remplace des limites (tests) : maxAgents, maxItems, deadlineMs,
 * syncTimeoutMs, heartbeatMs, stopGraceMs, memoryMb.
 */
function createWorkflowTool(options = {}) {
  const limits = { ...DEFAULT_LIMITS, ...(options || {}) }
  return {
    name: 'Workflow',
    label: 'Workflow',
    kind: 'workflow',
    readOnly: false,
    mainOnly: true,
    deferred: true,
    searchHint: 'Orchestrate many subagents with a JavaScript script (fan-out, pipelines, verification) for large splittable work: migrations, audits, multi-dimension reviews.',
    enabled: (env) => !env?.isSubagent && env?.code?.workflow !== false,
    description: DESCRIPTION,
    inputSchema: {
      type: 'object',
      properties: {
        script: { type: 'string', description: 'The workflow script: plain JavaScript beginning with `export const meta = { name, description, phases? }`. Exactly one of script, name or scriptPath.' },
        name: { type: 'string', description: 'Name of a saved workflow: .hector/workflows/<name>.js in the project or workflows/<name>.js in the Hector data folder.' },
        scriptPath: { type: 'string', description: 'Path of a workflow script file inside the project (or a workflows folder).' },
        args: { description: 'Any JSON value, passed verbatim to the script as the global `args` (arrays and objects as real JSON values, not as a JSON-encoded string).' },
      },
      additionalProperties: false,
    },
    aliases: {
      code: 'script', source: 'script', js: 'script', javascript: 'script',
      workflow: 'name', workflow_name: 'name', workflowName: 'name',
      path: 'scriptPath', script_path: 'scriptPath', file: 'scriptPath', file_path: 'scriptPath', filePath: 'scriptPath',
      arguments: 'args', input: 'args', params: 'args', parameters: 'args',
    },
    normalize: normalizeInput,
    async prepare(input, ctx) {
      const loaded = loadWorkflow(input, ctx)
      return { preview: previewOf(loaded), workflow: loaded }
    },
    async execute(input, ctx, prepared) {
      if (ctx?.isSubagent) throw new Error('Workflow is not available inside a subagent. Do the work yourself with your own tools.')
      if (typeof ctx?.runHeadlessAgent !== 'function') throw new Error('Workflows are not available in this session: subagents cannot be started here.')
      const loaded = prepared?.workflow || loadWorkflow(input, ctx)
      const reg = ctx.background || require('../background').forSession(ctx.sessionId)
      const run = new WorkflowRun({ ctx, reg, loaded, args: input.args, limits })
      const entry = run.start()
      const { meta } = loaded
      const lines = [`Workflow "${meta.name}" started in the background with ID ${entry.id}.`]
      if (meta.phases.length) lines.push(`Phases: ${meta.phases.map((p) => p.title).join(' → ')}.`)
      lines.push(run.limit === 1
        ? `Its agents run one at a time (at most ${limits.maxAgents} agents in this workflow).`
        : `Up to ${run.limit} of its agents run at a time (at most ${limits.maxAgents} agents in this workflow).`)
      lines.push(`You will be notified with its result in a <task-notification> when it finishes: don't poll it and don't sleep while waiting. Meanwhile, work on something that does not overlap with it, or tell the user what you launched and end your reply. TaskOutput ${entry.id} shows its progress; TaskStop ${entry.id} stops it with all its agents.`)
      if (entry.outputFile) lines.push(`Progress log: ${slash(entry.outputFile)}`)
      return {
        output: lines.join('\n'),
        display: { name: meta.name, description: meta.description, taskId: entry.id, phases: meta.phases },
      }
    },
  }
}

const Workflow = createWorkflowTool()

const tools = [Workflow]

module.exports = {
  tools,
  Workflow,
  createWorkflowTool,
  parseWorkflowScript,
  loadWorkflow,
  listSavedWorkflows,
  jsonCandidates,
  checkStructured,
  compileSchema,
  concurrencyFor,
  DEFAULT_LIMITS,
}
