'use strict'

// Outil run_code : JavaScript exécuté dans un bac à sable (sandbox/), pour que le modèle calcule au
// lieu de deviner, trie un CSV joint ou convertisse des données. Le code n'a ni disque, ni réseau,
// ni module : il reçoit les fichiers de la discussion et rend du texte et des fichiers. Rien n'en
// sort, donc rien n'est demandé à l'utilisateur (approvals.js).

const fs = require('node:fs')
const path = require('node:path')
const { workspace, safePath, saveArtifact } = require('./storage')
const { text } = require('./schema')
const { collectUrls } = require('./web')
const { markWritten, isWritten } = require('./urlTrust')
const sandbox = require('./sandbox')
const { prepare, looksLikePython, pythonHelp } = require('./sandbox/source')

const EXTRACTED_DIR = '.extracted'
// Fichiers donnés au code : l'ensemble tient dans la mémoire du bac à sable.
const MAX_FILES = 200
const MAX_FILES_BYTES = 25 * 1024 * 1024
const MAX_CODE_CHARS = 100000

// --- Fichiers de la discussion ------------------------------------------------------------------

/** Chemins des fichiers de l'espace : pièces jointes d'abord, puis le reste, sans suivre de lien. */
function listFiles(root, { uploadsOnly }) {
  const out = []
  const walk = (dir, skip = []) => {
    let entries
    try { entries = fs.readdirSync(safePath(root, dir), { withFileTypes: true }) } catch { return }
    for (const e of entries) {
      const rel = dir ? `${dir}/${e.name}` : e.name
      if (out.length >= MAX_FILES || skip.includes(rel)) continue
      if (e.isDirectory()) walk(rel)
      else if (e.isFile()) { try { safePath(root, rel); out.push(rel) } catch { /* lien physique : ignoré */ } }
    }
  }
  walk('uploads')
  if (!uploadsOnly) walk('', ['uploads', EXTRACTED_DIR])
  return out
}

/** Texte extrait d'un document joint, sauf si le fichier a été modifié depuis (comme view). */
function extractedText(root, rel) {
  try {
    const side = safePath(root, `${EXTRACTED_DIR}/${rel}.md`)
    return fs.statSync(side).mtimeMs + 1000 < fs.statSync(safePath(root, rel)).mtimeMs ? null : fs.readFileSync(side, 'utf8')
  } catch { return null }
}

/** Texte d'un fichier : le sien, ou celui qu'on en a extrait (PDF, Word, classeur…). */
function fileText(root, rel, bytes) {
  const raw = require('../documents/text').decodeText(bytes)
  const extracted = extractedText(root, rel)
  // Même début : un fichier texte (autre jeu de caractères, gros fichier), le sien est complet.
  // Sinon un document lisible comme du texte (RTF, HTML, e-mail) : l'extrait.
  if (raw && (extracted === null || raw.text.startsWith(extracted.slice(0, 1000)))) return raw.text
  return extracted ?? undefined
}

/**
 * Fichiers donnés au code, dans la limite de mémoire : ceux qu'il nomme passent d'abord, les
 * autres restent dans la liste avec la raison (`missing`).
 */
function conversationFiles(conversationId, code, { uploadsOnly = false } = {}) {
  if (!conversationId || !/\bfiles\b/.test(code)) return []
  const root = workspace(conversationId)
  const paths = listFiles(root, { uploadsOnly })
  const names = new Set()
  const files = paths.map((rel) => {
    const base = path.posix.basename(rel)
    const name = rel.startsWith('uploads/') && !names.has(base) ? base : rel
    names.add(name)
    return { name, path: rel, size: fs.statSync(safePath(root, rel)).size }
  })
  const wantBytes = /bytes/i.test(code)
  let left = MAX_FILES_BYTES
  for (const f of [...files].sort((a, b) => Number(code.includes(path.posix.basename(b.path))) - Number(code.includes(path.posix.basename(a.path))))) {
    if (f.size > left) {
      f.missing = `"${f.name}" is too large for run_code (${(f.size / 1048576).toFixed(1)} MB, ${MAX_FILES_BYTES / 1048576} MB in all).`
      continue
    }
    const bytes = fs.readFileSync(safePath(root, f.path))
    left -= bytes.length
    f.text = fileText(root, f.path, bytes)
    if (f.text === undefined || wantBytes) f.base64 = bytes.toString('base64')
  }
  return files
}

/** Range les fichiers produits dans outputs/, sans jamais écraser (« nom (2).csv »). */
function saveFiles(conversationId, files) {
  const { cleanName } = require('../chatUploads')
  return files.map(({ name, content }) => {
    const clean = cleanName(name)
    const ext = path.extname(clean)
    const stem = clean.slice(0, clean.length - ext.length)
    for (let n = 1; ; n++) {
      try { return saveArtifact(conversationId, `outputs/${n === 1 ? clean : `${stem} (${n})${ext}`}`, content) } catch (err) {
        if (err.code !== 'EEXIST' || n > 500) throw err
      }
    }
  })
}

// --- Résultat -----------------------------------------------------------------------------------

/**
 * Résultat transmis tel quel (JSON), mais opaque à collectUrls : une adresse assemblée par le code
 * ne devient pas une adresse « déjà vue » que web_fetch accepterait d'ouvrir (urlTrust.js).
 */
class CodeResult {
  #data
  constructor(data) { this.#data = data }
  toJSON() { return this.#data }
}

/**
 * Les adresses imprimées qui viennent d'une pièce jointe, elles, sont connues. Pas celles d'un
 * fichier créé ou modifié par le modèle : save() puis une relecture feraient passer une adresse
 * assemblée par le code.
 */
function rememberUrls(printed, files, ctx) {
  if (!ctx.knownUrls || !/https?:/.test(printed)) return
  const inFiles = new Set()
  for (const f of files) if (f.text && f.path.startsWith('uploads/') && !isWritten(ctx, f.path)) collectUrls(f.text, inFiles)
  for (const url of collectUrls(printed)) if (inFiles.has(url)) ctx.knownUrls.add(url)
}

const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`

/** Erreur de code pour le modèle : ce qui a échoué, où, ce qui était déjà imprimé, et la suite. */
function failure(code, run) {
  const { error, stopped } = run
  const seconds = sandbox.TIMEOUT_MS / 1000
  let what
  let next = 'fix the code and call run_code again with the whole corrected code.'
  if (stopped === 'timeout') {
    what = `The code was stopped after ${seconds} seconds: an endless loop, or too much work.`
    next = 'check how each loop ends, or do less work, then call run_code again.'
  } else if (stopped === 'memory' || stopped === 'output') {
    what = stopped === 'memory' ? `The code was stopped: it used more than ${sandbox.MEMORY_MB} MB of memory.` : 'The code was stopped: it produced too much data.'
    next = 'keep only the rows and columns you need, then call run_code again.'
  } else if (stopped || (!error && run.state === 'pending')) {
    what = stopped ? 'The code stopped unexpectedly, without a result.' : 'The code never finished: it waits for a promise that nothing resolves.'
  } else if (/^(?:SyntaxError|ReferenceError)$/.test(error.name) && looksLikePython(code, error.message)) {
    return { python: true, message: `${pythonHelp(code)}\nNext: rewrite the code in JavaScript and call run_code again.` }
  } else {
    let message = error.message
    if (/import statement outside a module|dynamic import callback/.test(message)) message = 'import is not available: there are no modules here. files, parseCSV, toCSV, sum, mean, median, stdev, round and save are already there.'
    const lines = code.split('\n')
    const source = error.line ? lines[error.line - 1]?.trim() ?? '' : ''
    // « const sum = sum(rows) » : l'aide est cachée par la variable du même nom.
    const hidden = /^Cannot access '(\w+)' before initialization$/.exec(message)?.[1]
    if (hidden && new RegExp(`\\b(?:const|let)\\s+${hidden}\\s*=.*\\b${hidden}\\b`).test(source)) next = `give this variable another name: one called ${hidden} hides the ${hidden} you use on the same line. Then call run_code again with the whole corrected code.`
    // « const rows = f()⏎[a, b] » se lit f()[a, b] : l'erreur de V8 ne le laisse pas deviner.
    const before = lines.slice(0, Math.max(0, error.line - 1)).findLast((l) => l.trim())?.trim() || ''
    if (/^[[(]/.test(source) && /[\w)\]}"'`]$/.test(before)) next = 'a line that starts with [ or ( continues the line before it: end that line with ";", then call run_code again.'
    what = `${error.name}: ${message}${error.line ? `\nLine ${error.line}: ${source.slice(0, 200)}` : ''}`
  }
  const printed = run.output?.trim() ? `\nPrinted before that:\n${run.output.trim().slice(0, 3000)}` : ''
  return { message: `${what}${printed}\nNext: ${next}` }
}

/**
 * Entier affiché en entier alors qu'un nombre de JavaScript n'en garde que 15 à 17 chiffres :
 * 123456789 * 987654321 finit par 5260 au lieu de 5269, sans rien qui le signale.
 */
function roundedInteger(printed) {
  return (printed.match(/(?<![\w.,])\d{16,21}(?![\w]|[.,]\d)/g) || [])
    .some((d) => Number(d) > Number.MAX_SAFE_INTEGER && String(Number(d)) === d && d.replace(/0+$/, '').length > 15)
}

/** Suite conseillée ; un gros modèle ne reçoit que ce qu'il ne peut pas deviner (texte coupé). */
function nextStep(run, files, profile) {
  const cut = run.outputDropped + run.valueDropped
  const parts = []
  if (cut) parts.push(`${plural(cut, 'more character was', 'more characters were')} cut from the output.${profile === 'large' ? '' : ' Print a summary or the first rows; use save("name.csv", text) to give the whole result to the user.'}`)
  if (roundedInteger(`${run.output}\n${run.value}`)) parts.push('The last digits of the whole numbers above 9007199254740991 are rounded, not exact. If they matter, compute with BigInt (123456789n * 987654321n) and call run_code again.')
  if (profile !== 'large') {
    if (!run.output.trim() && !run.value && !files.length) parts.push('The code ran but gave nothing back. End it with the expression you need, or print it with console.log(...), then call run_code again.')
    if (files.length) parts.push(`The user already sees ${files.length > 1 ? 'these files' : 'this file'} as a download card: say what is in ${files.length > 1 ? 'them' : 'it'}, do not copy the content.`)
  }
  return parts.join(' ')
}

async function runCode({ code: raw }, ctx) {
  const settings = ctx.settings || {}
  const filesOff = settings.tools?.files !== true
  const { code, source, error } = prepare(raw)
  const fail = (run) => {
    const { message, python } = failure(code, run)
    // Pour l'interface : l'échec en morceaux (le modèle, lui, lit le message de l'erreur).
    ctx.update?.({ run: {
      durationMs: run.ms || 0, output: run.output || '', stopped: run.stopped || (run.state === 'pending' ? 'pending' : ''), python: !!python,
      ...(run.error ? { error: `${run.error.name}: ${run.error.message}`, line: run.error.line } : {}),
    } })
    throw new Error(message)
  }
  if (error) return fail({ error, state: 'failed' })
  const files = conversationFiles(ctx.conversationId, code, { uploadsOnly: filesOff })
  const saveOff = !ctx.conversationId ? 'save is not available here: print the result instead.'
    : filesOff ? 'save is not available: the user turned chat files off in the settings. Print the result instead.' : ''
  const run = await sandbox.runCode({ source, files, saveOff, signal: ctx.signal })
  if (run.stopped || run.state !== 'done') return fail(run)
  const saved = run.files.length && !saveOff ? saveFiles(ctx.conversationId, run.files) : []
  for (const file of saved) markWritten(ctx, file.path)
  rememberUrls(`${run.output}\n${run.value}`, files, ctx)
  const next = nextStep(run, saved, ctx.promptProfile)
  return new CodeResult({
    ...(run.output.trim() ? { output: run.output.trimEnd() } : {}),
    ...(run.value ? { result: run.value } : {}),
    ...(run.outputDropped || run.valueDropped ? { truncated: true } : {}),
    durationMs: run.ms,
    ...(saved.length ? { files: saved } : {}),
    ...(next ? { next } : {}),
  })
}

// --- Outil ----------------------------------------------------------------------------------------

const ALIASES = ['code', 'script', 'js', 'javascript', 'source', 'program', 'python', 'input']

const HELPERS = 'files["name.csv"] is a file of this conversation (attached by the user or created here): .text (for a PDF, a Word document or a spreadsheet, its extracted text), .bytes, .name. parseCSV(files["name.csv"]) gives an array of objects, one per row, with numbers already converted (for a spreadsheet, add { sheet: "Name" }). toCSV(rows) does the reverse. sum, mean, median and stdev take a list, or rows and a column: sum(rows, "price"). round(x, 2). save("name.csv", content) creates a file the user can download.'

const tools = [
  {
    name: 'run_code', label: 'Exécution de code', group: 'code', core: true, cache: false,
    description: `Run JavaScript and get back what it prints and the value of its last line. Use it whenever the answer depends on an exact figure or on data: arithmetic, percentages, dates, statistics, counting, sorting, searching or converting text, reading an attached CSV or JSON. Compute instead of estimating in your head. JavaScript only, never Python. Already available, nothing to import: ${HELPERS} Dates are in UTC. There is no network, no disk and no module; a run lasts 20 seconds at most and starts from nothing: variables of a previous call are gone. Example: const rows = parseCSV(files["sales.csv"]); console.log(rows.length); round(mean(rows, "amount"), 2)`,
    descriptionLarge: `Run JavaScript in an isolated sandbox and get back what it prints and the value of its last expression (top-level await and return work). For exact figures and data work: arithmetic, dates, statistics, sorting, parsing or converting attached files. Already available: ${HELPERS} Dates are in UTC. No network, disk or modules; 20 seconds at most; nothing is kept between calls.`,
    properties: { code: text('The complete JavaScript code. End with the expression whose value you need, or print with console.log.', MAX_CODE_CHARS, { minLength: 1 }) },
    prepareArgs(args) {
      const given = ALIASES.map((k) => args[k]).map((v) => (Array.isArray(v) ? v.join('\n') : v)).find((v) => typeof v === 'string' && v.trim())
      if (!given) throw new Error('put the JavaScript in "code", for example {"code": "round(1234.5 * 1.2, 2)"}.')
      return { code: given }
    },
    enabled: (s) => s.tools?.codeExecution === true && sandbox.supported(),
    execute: runCode,
  },
]

module.exports = { tools, conversationFiles, CodeResult }
