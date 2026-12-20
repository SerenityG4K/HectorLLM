'use strict'

// Contrôle syntaxique rapide après une écriture de Hector Code (Write, Edit,
// NotebookEdit). Idée reprise de la boucle LSP d'opencode (MIT) : l'erreur revient au modèle
// dans le résultat de l'outil, tant qu'il a encore sa modification en tête. D'abord des
// vérifications déterministes, bornées (3 s au total) et qui ne lèvent jamais — JSON.parse,
// esbuild s'il est résoluble, `node --check`, compile() de Python. Ensuite, si un serveur de
// langage tourne DÉJÀ pour le fichier (démarré par l'outil LSP), ses erreurs (typage,
// noms inconnus…), dans le même budget ; jamais de démarrage de serveur depuis ce chemin.
// Dans le doute (outil absent, délai dépassé, dialecte non standard, serveur encore en
// chargement), aucun diagnostic : un faux positif pousserait le modèle à « corriger » du
// code valide.

const { spawn } = require('node:child_process')
const path = require('node:path')
const { catLine } = require('./diff')

const CHECK_BUDGET_MS = 3000
const MAX_CHECK_BYTES = 2 * 1024 * 1024
const MAX_PROCESS_OUTPUT = 64 * 1024
const MAX_DIAGNOSTICS = 5
// Serveur de langage déjà démarré : attente maximale de ses diagnostics, erreurs montrées au modèle.
const LSP_WAIT_MS = 1500
const LSP_MIN_WAIT_MS = 100
const LSP_SHOWN = 3
// Détection de Python : un lanceur bloqué ne doit pas manger tout le budget.
const PYTHON_PROBE_MS = 1500

const JS_LOADERS = { '.js': 'jsx', '.jsx': 'jsx', '.mjs': 'js', '.cjs': 'js', '.ts': 'ts', '.mts': 'ts', '.cts': 'ts', '.tsx': 'tsx' }
const PLAIN_JS = new Set(['.js', '.jsx', '.mjs', '.cjs'])
const JSON_EXTENSIONS = new Set(['.json', '.jsonc', '.ipynb', '.geojson', '.webmanifest'])
const PYTHON_EXTENSIONS = new Set(['.py', '.pyw', '.pyi'])
// JSON avec commentaires (et virgules finales) par convention de l'outil qui le lit.
const JSONC_NAMES = new Set([
  'devcontainer.json', '.devcontainer.json', '.eslintrc.json', '.babelrc.json', 'deno.json', 'biome.json',
  'turbo.json', 'tslint.json', 'typedoc.json', 'api-extractor.json',
])
// En-tête Flow : esbuild ne sait pas lire ses annotations de type.
const FLOW_PRAGMA = /@(?:no)?flow\b/
// Syntaxe IPython d'une cellule (magies, shell, aide) : ce n'est pas du Python compilable.
const IPYTHON_SYNTAX = /^\s*[%!?]|\?\s*$|=\s*[%!](?!=)/m
// Échec d'un contrôle CommonJS dû à la syntaxe des modules ES : on recontrôle en module.
const ESM_ONLY = /Cannot use import statement outside a module|Unexpected token 'export'|Cannot use 'import\.meta' outside a module|await is only valid in async functions and the top level bodies of modules/
// PyCF_ALLOW_TOP_LEVEL_AWAIT (Python ≥ 3.8) : `await` au niveau supérieur, permis dans une cellule.
const PY_TOP_LEVEL_AWAIT = 0x2000
const PY_CHECK = [
  'import sys, json',
  'src = sys.stdin.buffer.read()',
  'try:',
  '    compile(src, sys.argv[1], "exec", int(sys.argv[2]), True)',
  'except SyntaxError as e:',
  '    sys.stdout.write(json.dumps({"msg": e.msg, "line": e.lineno, "col": e.offset}))',
  '    sys.exit(3)',
].join('\n')

/**
 * @typedef Diagnostic
 * @property {string} source    'json'|'esbuild'|'node'|'python', ou la source d'un serveur de langage ('ts', 'Pyright'…)
 * @property {number} line      1 = première ligne
 * @property {number} column    1 = premier caractère
 * @property {string} message   texte du vérificateur (anglais)
 */

// ---------------------------------------------------------------------------------------
// Outils externes (résolus paresseusement, remplaçables par les tests)

let esbuildModule // undefined = pas encore cherché ; null = indisponible
let esbuildBroken = false
let pythonCache // undefined = inconnu ; null = absent ; { cmd, args }
let pythonPending = null
let pythonGeneration = 0

function loadEsbuild() {
  if (esbuildBroken) return null
  if (esbuildModule === undefined) {
    try {
      esbuildModule = require(require.resolve('esbuild'))
    } catch {
      esbuildModule = null
    }
  }
  return esbuildModule
}

/**
 * Pour les tests : impose esbuild (module ou null) et/ou l'interpréteur Python
 * ({ cmd, args } ou null) ; une clé présente avec undefined rétablit la détection.
 */
function setCheckers(opts = {}) {
  if ('esbuild' in opts) {
    esbuildModule = opts.esbuild
    esbuildBroken = false
  }
  if ('python' in opts) {
    pythonCache = opts.python
    pythonPending = null
    pythonGeneration++
  }
}

const remaining = (env) => env.deadline - Date.now()

/**
 * Lance un processus court, entrée sur stdin, sorties bornées. Jamais d'exception :
 * { code, stdout, stderr } ou { failed: 'error'|'timeout'|'aborted' }.
 */
function runProcess(cmd, args, { input, env, timeoutMs, signal } = {}) {
  return new Promise((resolve) => {
    if (signal && signal.aborted) return resolve({ failed: 'aborted' })
    if (!(timeoutMs > 0)) return resolve({ failed: 'timeout' })
    let child
    try {
      child = spawn(cmd, args, { env: env || process.env, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] })
    } catch {
      return resolve({ failed: 'error' })
    }
    let stdout = ''
    let stderr = ''
    let settled = false
    let timer = null
    const onAbort = () => finish({ failed: 'aborted' })
    function finish(result) {
      if (settled) return
      settled = true
      clearTimeout(timer)
      if (signal) signal.removeEventListener('abort', onAbort)
      if (result.failed && child.exitCode === null) {
        try { child.kill() } catch { /* déjà terminé */ }
      }
      resolve(result)
    }
    timer = setTimeout(() => finish({ failed: 'timeout' }), timeoutMs)
    if (signal) signal.addEventListener('abort', onAbort, { once: true })
    child.stdout.setEncoding('utf8')
    child.stderr.setEncoding('utf8')
    child.stdout.on('data', (d) => { if (stdout.length < MAX_PROCESS_OUTPUT) stdout += d })
    child.stderr.on('data', (d) => { if (stderr.length < MAX_PROCESS_OUTPUT) stderr += d })
    child.on('error', () => finish({ failed: 'error' }))
    child.on('close', (code) => finish({ code, stdout, stderr }))
    child.stdin.on('error', () => { /* processus terminé avant d'avoir tout lu */ })
    child.stdin.end(input === undefined ? '' : input)
  })
}

/** Interpréteur Python 3 (mis en cache ; l'alias « python » du Microsoft Store est écarté). */
function findPython(env) {
  if (pythonCache !== undefined) return Promise.resolve(pythonCache)
  if (!pythonPending) {
    const generation = pythonGeneration
    pythonPending = (async () => {
      const candidates = process.platform === 'win32'
        ? [['python', []], ['py', ['-3']], ['python3', []]]
        : [['python3', []], ['python', []]]
      let uncertain = false
      for (const [cmd, args] of candidates) {
        const r = await runProcess(cmd, [...args, '-c', 'import sys; sys.stdout.write(str(sys.version_info[0]))'], {
          timeoutMs: Math.min(PYTHON_PROBE_MS, remaining(env)),
        })
        if (r.failed === 'timeout' || r.failed === 'aborted') uncertain = true
        else if (!r.failed && r.code === 0 && Number(r.stdout.trim()) >= 3) return { cmd, args }
      }
      return uncertain ? undefined : null
    })().then((found) => {
      // Un délai dépassé ne prouve pas l'absence : la détection sera retentée.
      if (generation === pythonGeneration) {
        if (found !== undefined) pythonCache = found
        pythonPending = null
      }
      return found
    })
  }
  return pythonPending
}

// ---------------------------------------------------------------------------------------
// Positions

function lineAt(text, line) {
  const l = text.split('\n')[line - 1]
  return l === undefined ? '' : l.replace(/\r$/, '')
}

function positionOf(text, index) {
  let line = 1
  let lineStart = 0
  for (let i = text.indexOf('\n'); i !== -1 && i < index; i = text.indexOf('\n', i + 1)) {
    line++
    lineStart = i + 1
  }
  return { line, column: index - lineStart + 1 }
}

// ---------------------------------------------------------------------------------------
// JSON

function isJsoncFile(file) {
  const base = path.basename(file).toLowerCase()
  return path.extname(base) === '.jsonc' || /^(?:ts|js)config(?:\..+)?\.json$/.test(base) || JSONC_NAMES.has(base)
    || /[\\/]\.vscode[\\/][^\\/]+$/i.test(file)
}

// Fin d'une chaîne JSON commencée en `i` (index du guillemet fermant, ou du saut de ligne).
function stringEnd(s, i) {
  let j = i + 1
  while (j < s.length && s[j] !== '"' && s[j] !== '\n') j += s[j] === '\\' ? 2 : 1
  return j
}

/** Commentaires `//` et `/* *\/` remplacés par des espaces (sauts de ligne et positions conservés). */
function blankComments(s) {
  let out = ''
  let i = 0
  while (i < s.length) {
    const c = s[i]
    if (c === '"') {
      const j = stringEnd(s, i)
      out += s.slice(i, j + 1)
      i = j + 1
    } else if (c === '/' && s[i + 1] === '/') {
      let j = s.indexOf('\n', i)
      if (j === -1) j = s.length
      out += ' '.repeat(j - i)
      i = j
    } else if (c === '/' && s[i + 1] === '*') {
      let j = s.indexOf('*/', i + 2)
      j = j === -1 ? s.length : j + 2
      out += s.slice(i, j).replace(/[^\n]/g, ' ')
      i = j
    } else {
      out += c
      i++
    }
  }
  return out
}

/** Virgules finales (`,` suivie de `}` ou `]`) remplacées par des espaces. */
function blankTrailingCommas(s) {
  const chars = s.split('')
  let comma = -1
  for (let i = 0; i < chars.length; i++) {
    const c = chars[i]
    if (c === '"') {
      i = stringEnd(s, i)
      comma = -1
    } else if (c === ',') comma = i
    else if ((c === '}' || c === ']') && comma !== -1) {
      chars[comma] = ' '
      comma = -1
    } else if (!/\s/.test(c)) comma = -1
  }
  return chars.join('')
}

/**
 * Première erreur d'un texte JSON ({ index, message }), ou null s'il est valide. Sert à
 * localiser l'erreur : les messages de JSON.parse n'ont pas toujours de position et
 * recopient parfois tout le texte.
 */
function jsonError(s) {
  let i = 0
  const n = s.length
  const fail = (message, at = i) => {
    const e = new Error(message)
    e.index = at
    throw e
  }
  const skip = () => {
    while (i < n && (s[i] === ' ' || s[i] === '\t' || s[i] === '\n' || s[i] === '\r')) i++
  }
  // Ce qui se trouve en `at`, pour les messages (« found a string », « Unexpected "}" »).
  const found = (at = i) => {
    if (at >= n) return 'the end of the file'
    const c = s[at]
    if (c === '"') return 'a string'
    if (/\d/.test(c) || (c === '-' && /\d/.test(s[at + 1] || ''))) return 'a number'
    if (/[A-Za-z_$]/.test(c)) return `"${/^[\w$]+/.exec(s.slice(at, at + 40))[0]}"`
    return JSON.stringify(c)
  }
  const string = () => {
    const start = i
    i++
    for (;;) {
      if (i >= n || s[i] === '\n') fail('Unterminated string (a JSON string cannot span several lines: close it, or write a line break as \\n)', start)
      const c = s[i]
      if (c === '"') { i++; return }
      if (c === '\\') {
        const e = s[i + 1]
        if (e !== undefined && '"\\/bfnrt'.includes(e)) i += 2
        else if (e === 'u' && /^[0-9a-fA-F]{4}$/.test(s.slice(i + 2, i + 6))) i += 6
        else fail('Invalid escape sequence in string')
      } else if (c < ' ') fail('Unescaped control character in string')
      else i++
    }
  }
  const NUMBER = /-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/y
  const value = (depth) => {
    if (depth > 2000) fail('Nesting is too deep')
    skip()
    if (i >= n) fail('Unexpected end of the file: a value was expected')
    const c = s[i]
    if (c === '{') {
      i++
      skip()
      if (s[i] === '}') { i++; return }
      for (;;) {
        skip()
        if (s[i] !== '"') fail(s[i] === '}' ? 'Trailing comma before "}"' : `Expected a double-quoted property name, found ${found()}`)
        string()
        skip()
        if (s[i] !== ':') fail(`Expected ":" after the property name, found ${found()}`)
        i++
        value(depth + 1)
        skip()
        if (s[i] === ',') { i++; continue }
        if (s[i] === '}') { i++; return }
        fail(`Expected "," or "}" after the property value, found ${found()}`)
      }
    }
    if (c === '[') {
      i++
      skip()
      if (s[i] === ']') { i++; return }
      for (;;) {
        skip()
        if (s[i] === ']') fail('Trailing comma before "]"')
        value(depth + 1)
        skip()
        if (s[i] === ',') { i++; continue }
        if (s[i] === ']') { i++; return }
        fail(`Expected "," or "]" after the array element, found ${found()}`)
      }
    }
    if (c === '"') return string()
    NUMBER.lastIndex = i
    const num = NUMBER.exec(s)
    if (num) { i += num[0].length; return }
    for (const lit of ['true', 'false', 'null']) {
      if (s.startsWith(lit, i)) { i += lit.length; return }
    }
    fail(`Expected a value, found ${found()}`)
  }
  try {
    value(0)
    skip()
    if (i < n) fail(`Unexpected content after the end of the JSON value: found ${found()}`)
    return null
  } catch (err) {
    return typeof err.index === 'number' ? { index: err.index, message: err.message } : null
  }
}

function parses(s) {
  try {
    JSON.parse(s)
    return true
  } catch {
    return false
  }
}

function checkJson(file, text) {
  // BOM remplacé par une espace : les positions restent celles du texte.
  const src = text.charCodeAt(0) === 0xfeff ? ` ${text.slice(1)}` : text
  if (!src.trim()) return null // fichier vide : volontaire
  let checked = src
  if (isJsoncFile(file)) checked = blankTrailingCommas(blankComments(src))
  else {
    if (parses(src)) return { errors: [] }
    // Des commentaires = JSONC assumé (réglages d'éditeur, configurations d'outils).
    const noComments = blankComments(src)
    if (noComments !== src) checked = blankTrailingCommas(noComments)
    else checked = null
  }
  if (checked !== null && parses(checked)) return { errors: [] }
  const target = checked === null ? src : checked
  const err = jsonError(target)
  if (!err) return null // désaccord avec JSON.parse : pas de diagnostic hasardeux
  return { errors: [{ source: 'json', ...positionOf(target, err.index), message: err.message }] }
}

// ---------------------------------------------------------------------------------------
// JavaScript / TypeScript

/** Colonne esbuild (octets UTF-8, 0 = début) → colonne en caractères (1 = début). */
function charColumn(lineText, byteColumn) {
  const bytes = Buffer.from(lineText || '', 'utf8')
  return bytes.subarray(0, Math.max(0, byteColumn)).toString('utf8').length + 1
}

/** @returns {Promise<{errors: Diagnostic[]}|null|undefined>} undefined = esbuild inutilisable */
async function checkWithEsbuild(esbuild, file, text, loader, env) {
  let timer
  const timeout = new Promise((resolve) => { timer = setTimeout(() => resolve('timeout'), Math.max(0, remaining(env))) })
  const run = Promise.resolve()
    .then(() => esbuild.transform(text, { loader, sourcefile: path.basename(file), logLevel: 'silent' }))
    .then(() => 'ok', (err) => err || new Error('esbuild failed'))
  try {
    const r = await Promise.race([run, timeout])
    if (r === 'timeout') return null
    if (r === 'ok') return { errors: [] }
    const located = Array.isArray(r.errors) ? r.errors.filter((e) => e && e.location) : []
    if (!located.length) {
      // Service esbuild inutilisable (binaire absent, archive asar…) : repli sur node --check.
      esbuildBroken = true
      return undefined
    }
    return {
      errors: located.map((e) => {
        const note = Array.isArray(e.notes) && e.notes.find((x) => x && x.location && x.text)
        const extra = note ? ` (${note.text.replace(/[:.]\s*$/, '')} at line ${note.location.line})` : ''
        return { source: 'esbuild', line: e.location.line, column: charColumn(e.location.lineText, e.location.column), message: `${e.text}${extra}` }
      }),
    }
  } finally {
    clearTimeout(timer)
  }
}

/** Sortie de `node --check` sur stdin → diagnostic (ligne, colonne du ^, message). */
function parseNodeCheck(stderr) {
  const lines = String(stderr || '').replace(/\r/g, '').split('\n')
  const at = lines.findIndex((l) => /^\[stdin\]:\d+\s*$/.test(l))
  const messageLine = lines.find((l) => /^[A-Z]\w*Error(?: \[\w+\])?: /.test(l))
  if (at === -1 || !messageLine) return null
  const line = Number(/:(\d+)\s*$/.exec(lines[at])[1])
  const col = (lines[at + 2] || '').indexOf('^')
  return { source: 'node', line, column: col === -1 ? 1 : col + 1, message: messageLine.replace(/^[A-Z]\w*Error(?: \[\w+\])?: /, '') }
}

async function checkWithNode(file, text, env) {
  const ext = path.extname(file).toLowerCase()
  if (ext !== '.js' && ext !== '.mjs' && ext !== '.cjs') return null // JSX et TypeScript : esbuild seulement
  const order = ext === '.mjs' ? ['module'] : ext === '.cjs' ? ['commonjs'] : ['commonjs', 'module']
  // Electron (production) : son exécutable se comporte comme node avec ELECTRON_RUN_AS_NODE.
  const childEnv = { ...process.env, ELECTRON_RUN_AS_NODE: '1' }
  delete childEnv.NODE_OPTIONS
  for (const type of order) {
    const r = await runProcess(process.execPath, ['--no-warnings', '--check', `--input-type=${type}`], {
      input: Buffer.from(text, 'utf8'), env: childEnv, timeoutMs: remaining(env), signal: env.signal,
    })
    if (r.failed) return null
    if (r.code === 0) return { errors: [] }
    const d = parseNodeCheck(r.stderr)
    if (!d) return null
    if (type === 'commonjs' && order.length > 1 && ESM_ONLY.test(d.message)) continue
    // Sans esbuild, du JSX dans un .js est indiscernable d'une vraie erreur : on s'abstient.
    if (/^Unexpected token '<'/.test(d.message)) return null
    return { errors: [d] }
  }
  return null
}

async function checkScript(file, text, env) {
  const ext = path.extname(file).toLowerCase()
  if (PLAIN_JS.has(ext) && FLOW_PRAGMA.test(text.slice(0, 4096))) return null
  const esbuild = loadEsbuild()
  if (esbuild) {
    const r = await checkWithEsbuild(esbuild, file, text, JS_LOADERS[ext], env)
    if (r !== undefined) return r
  }
  return checkWithNode(file, text, env)
}

// ---------------------------------------------------------------------------------------
// Python

async function checkPython(text, env, { flags = 0 } = {}) {
  const py = await findPython(env)
  if (!py || remaining(env) <= 0) return null
  const r = await runProcess(py.cmd, [...py.args, '-I', '-c', PY_CHECK, 'source.py', String(flags)], {
    input: Buffer.from(text, 'utf8'), timeoutMs: remaining(env), signal: env.signal,
  })
  if (r.failed) return null
  if (r.code === 0) return { errors: [] }
  if (r.code !== 3) return null
  let e
  try { e = JSON.parse(r.stdout) } catch { return null }
  if (!e || !Number.isInteger(e.line) || e.line < 1) return null
  return { errors: [{ source: 'python', line: e.line, column: Number.isInteger(e.col) && e.col > 0 ? e.col : 1, message: String(e.msg || 'invalid syntax') }] }
}

// ---------------------------------------------------------------------------------------
// Point d'entrée

/** Vérificateur applicable ('json'|'script'|'python'|'python-cell'), ou null. */
function checkerFor(file, { cell = null, language = null } = {}) {
  if (cell !== null && cell !== undefined) return /^python/i.test(language || '') ? 'python-cell' : null
  const ext = path.extname(String(file || '')).toLowerCase()
  if (JSON_EXTENSIONS.has(ext)) return 'json'
  if (JS_LOADERS[ext]) return 'script'
  if (PYTHON_EXTENSIONS.has(ext)) return 'python'
  return null
}

async function runCheck(kind, file, text, env) {
  switch (kind) {
    case 'json': return checkJson(file, text)
    case 'script': return checkScript(file, text, env)
    case 'python': return checkPython(text, env)
    case 'python-cell': return IPYTHON_SYNTAX.test(text) ? null : checkPython(text, env, { flags: PY_TOP_LEVEL_AWAIT })
    default: return null
  }
}

/** Ligne fautive au format `cat -n` et, dessous, un « ^ » sous la colonne (tabulations conservées). */
function excerpt(text, d) {
  const full = lineAt(text, d.line)
  let shown = full
  let col = Math.max(1, Math.min(d.column, full.length + 1))
  // Ligne géante (code minifié) : fenêtre autour de la colonne.
  if (full.length > 240) {
    const from = Math.max(0, col - 1 - 100)
    const to = Math.min(full.length, col - 1 + 100)
    shown = `${from > 0 ? '…' : ''}${full.slice(from, to)}${to < full.length ? '…' : ''}`
    col = col - from + (from > 0 ? 1 : 0)
  }
  const pad = shown.slice(0, col - 1).replace(/[^\t]/g, ' ')
  return `${catLine(d.line, shown)}\n${' '.repeat(6)}\t${pad}^`
}

const sameError = (a, b, textA, textB) => a.message === b.message && lineAt(textA, a.line).trim() === lineAt(textB, b.line).trim()

// ---------------------------------------------------------------------------------------
// Serveur de langage déjà démarré (outil LSP)

let lspModule // undefined = pas encore chargé ; null = indisponible

function loadLsp() {
  if (lspModule === undefined) {
    try {
      lspModule = require('./lsp')
    } catch {
      lspModule = null
    }
  }
  return lspModule && typeof lspModule.diagnosticsAfterWrite === 'function' ? lspModule : null
}

/**
 * Erreurs (sévérité 1) d'un serveur de langage DÉJÀ en marche pour `file`, dans le budget
 * restant (au plus LSP_WAIT_MS). Ne démarre jamais de serveur ; null = rien à signaler.
 */
async function checkLanguageServer(file, text, env) {
  const lsp = loadLsp()
  if (!lsp) return null
  const budget = Math.min(LSP_WAIT_MS, remaining(env))
  if (budget < LSP_MIN_WAIT_MS) return null
  const r = await lsp.diagnosticsAfterWrite({ path: file, text, timeoutMs: budget, signal: env.signal })
  if (!r || !Array.isArray(r.errors) || !r.errors.length) return null
  const fresh = r.errors.filter((e) => !e.preexisting)
  const old = r.errors.filter((e) => e.preexisting)
  const list = fresh.length ? fresh : old
  const shown = list.slice(0, LSP_SHOWN)
  const errorsWord = (n) => `${n} error${n === 1 ? '' : 's'}`
  const head = fresh.length
    ? `The language server (${r.server}) reports ${errorsWord(fresh.length)} in ${file} — fix ${fresh.length === 1 ? 'it' : 'them'} before continuing:`
    : `The language server (${r.server}) still reports ${errorsWord(old.length)} in ${file} that ${old.length === 1 ? 'was' : 'were'} already there before this edit:`
  const parts = [`\n\n${head}`]
  for (const e of shown) {
    parts.push(`${e.line}:${e.column}: ${e.message}${e.code ? ` (${e.source ? `${e.source} ` : ''}${e.code})` : ''}`)
    parts.push(excerpt(text, e))
  }
  if (list.length > shown.length) parts.push(`(${list.length - shown.length} more not shown.)`)
  if (fresh.length && old.length) parts.push(`(${errorsWord(old.length)} in this file ${old.length === 1 ? 'was' : 'were'} already there before this edit.)`)
  const diagnostics = [...fresh, ...old].slice(0, MAX_DIAGNOSTICS).map((e) => ({
    source: e.source || r.server,
    line: e.line,
    column: e.column,
    message: e.message,
    lineText: e.lineText,
    preexisting: Boolean(e.preexisting),
    server: r.server,
    ...(e.code ? { code: e.code } : {}),
  }))
  return { output: parts.join('\n'), diagnostics }
}

/**
 * Contrôle d'un contenu qui vient d'être écrit : syntaxe, puis erreurs du serveur de langage
 * s'il tourne déjà pour ce fichier. Ne lève jamais.
 * @param {{ path: string, text: string, before?: string|null, signal?: AbortSignal,
 *           timeoutMs?: number, cell?: string, language?: string }} opts
 *   path = fichier écrit (l'extension choisit le vérificateur) ; text = contenu écrit ;
 *   before = contenu d'avant l'écriture (l'erreur y était-elle déjà ?) ;
 *   cell/language = cellule de notebook (text = sa source, lignes numérotées dans la cellule).
 * @returns {Promise<{ output: string, diagnostics: Array<Diagnostic & { lineText: string, preexisting: boolean, cell?: string }> } | null>}
 *   output = texte à ajouter au résultat de l'outil ; null = rien à signaler (ou pas vérifié)
 */
async function checkAfterWrite({ path: file, text, before = null, signal, timeoutMs = CHECK_BUDGET_MS, cell = null, language = null } = {}) {
  try {
    if (typeof file !== 'string' || typeof text !== 'string' || (signal && signal.aborted)) return null
    const env = { deadline: Date.now() + Math.min(timeoutMs, CHECK_BUDGET_MS), signal }
    const syntax = await checkSyntax({ file, text, before, cell, language, env })
    if (syntax) return syntax
    // Cellule de notebook : ses lignes ne sont pas celles d'un fichier que le serveur connaît.
    if (cell !== null && cell !== undefined) return null
    return await checkLanguageServer(file, text, env)
  } catch {
    return null
  }
}

/** Contrôle syntaxique déterministe (voir checkAfterWrite) ; null = rien à signaler. */
async function checkSyntax({ file, text, before, cell, language, env }) {
  try {
    const kind = checkerFor(file, { cell, language })
    if (!kind || Buffer.byteLength(text, 'utf8') > MAX_CHECK_BYTES) return null
    const result = await runCheck(kind, file, text, env)
    if (!result || !result.errors.length) return null
    const first = result.errors[0]
    let preexisting = false
    if (typeof before === 'string' && before.trim() && Buffer.byteLength(before, 'utf8') <= MAX_CHECK_BYTES && remaining(env) > 0) {
      const prev = await runCheck(kind, file, before, env)
      preexisting = Boolean(prev && prev.errors.length && sameError(prev.errors[0], first, before, text))
    }
    const where = cell ? `${file} (cell ${cell})` : file
    const head = preexisting
      ? `Syntax check failed for ${where} — this error was already there before this edit:`
      : `Syntax check failed for ${where} — fix this before continuing:`
    const output = `\n\n${head}\n${first.line}:${first.column}: ${first.message}\n${excerpt(text, first)}`
    const diagnostics = result.errors.slice(0, MAX_DIAGNOSTICS).map((d) => ({
      source: d.source,
      line: d.line,
      column: d.column,
      message: d.message,
      lineText: lineAt(text, d.line).slice(0, 500),
      preexisting: d === first ? preexisting : false,
      ...(cell ? { cell } : {}),
    }))
    return { output, diagnostics }
  } catch {
    return null
  }
}

module.exports = {
  checkAfterWrite,
  checkerFor,
  // Exposés pour les tests.
  checkJson,
  jsonError,
  blankComments,
  blankTrailingCommas,
  isJsoncFile,
  parseNodeCheck,
  findPython,
  setCheckers,
  CHECK_BUDGET_MS,
  MAX_CHECK_BYTES,
}
