'use strict'

// Outils fichiers de Hector Code : Read, Write, Edit (une modification ou une liste `edits` ;
// MultiEdit en est un alias depuis le 17 déc. 2026), NotebookEdit.
// Parité Claude Code (noms, paramètres, messages) et tolérances déterministes pour les
// petits modèles : alias, chemins relatifs, préfixes de numéros de ligne recopiés depuis
// une lecture, guillemets typographiques, espaces et indentation (cascade de correspondance
// d'Edit, voir plus bas). Chaque échec dit au modèle quoi faire ensuite ; après chaque
// écriture, un contrôle syntaxique rapide (diagnostics.js) lui signale le code cassé.
// Les permissions sont décidées par le moteur, pas ici.

const fs = require('node:fs')
const path = require('node:path')
const crypto = require('node:crypto')
const { StringDecoder } = require('node:string_decoder')
const { normalizeInputPath, displayPath, samePath, toPosix } = require('../paths')
const { MAX_LINE_CHARS, toLF, splitLines, catLine, catN, computeDiff, changeSnippet } = require('../diff')
const { getFileState, sha1, sha1File, NOT_READ_ERROR, MODIFIED_ERROR } = require('../fileState')
const { checkAfterWrite } = require('../diagnostics')

const DEFAULT_LIMIT = 2000
// Sortie de Read : sous la coupe du moteur (60 000 car., coupés AU MILIEU) pour que la
// lecture s'arrête sur une ligne entière avec une note de continuation exacte.
const MAX_OUTPUT_CHARS = 50000
// Quand le moteur fournit ctx.contextLength : une lecture n'occupe pas plus d'environ
// un quart du contexte (≈ 4 caractères par jeton), sans descendre sous ce plancher.
const MIN_OUTPUT_CHARS = 8000
const MAX_TEXT_BYTES = 10 * 1024 * 1024
const MAX_EDIT_BYTES = 20 * 1024 * 1024
const MAX_IMAGE_BYTES = 5 * 1024 * 1024
const MAX_DIR_ENTRIES = 1000
const CELL_OUTPUT_CHARS = 2000
const MAX_NOTEBOOK_IMAGES = 4

const IMAGE_TYPES = { png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', bmp: 'image/bmp' }
// Formats binaires connus : refusés même si les premiers octets ne contiennent pas de NUL.
const BINARY_EXTENSIONS = new Set([
  'pdf', 'zip', 'gz', 'tgz', 'bz2', 'xz', 'zst', '7z', 'rar', 'tar', 'jar', 'war', 'class', 'exe', 'dll', 'so',
  'dylib', 'o', 'obj', 'a', 'lib', 'pdb', 'bin', 'iso', 'dmg', 'msi', 'pyc', 'pyo', 'wasm', 'node', 'woff',
  'woff2', 'ttf', 'otf', 'eot', 'ico', 'icns', 'tif', 'tiff', 'psd', 'heic', 'avif', 'mp3', 'mp4', 'm4a', 'wav',
  'flac', 'ogg', 'oga', 'opus', 'avi', 'mov', 'mkv', 'webm', 'wmv', 'sqlite', 'sqlite3', 'db', 'doc', 'docx',
  'xls', 'xlsx', 'ppt', 'pptx', 'odt', 'ods', 'odp', 'blend', 'fbx', 'glb', 'gguf', 'safetensors', 'onnx',
])

const NO_CHANGES_ERROR = 'No changes to make: old_string and new_string are exactly the same, so nothing was written. If the file already contains what you want, go on to the next step; otherwise put the corrected text in new_string.'

// ---------------------------------------------------------------------------------------
// Chemins, erreurs système

function fileStateOf(ctx) {
  return ctx.fileState || getFileState(ctx.sessionId || 'default', null)
}

/**
 * Chemin absolu d'une entrée du modèle (relatif = contre le cwd de session). Une mention
 * « @src/app.js » recopiée depuis le message de l'utilisateur désigne `src/app.js` quand
 * seul ce dernier existe.
 */
function resolvePath(raw, ctx) {
  if (typeof raw === 'string' && /^\s*https?:\/\//i.test(raw)) {
    throw new Error(`${raw.trim()} is a URL, not a local file. Use WebFetch to read web pages.`)
  }
  const opts = { cwd: ctx.cwd || ctx.root, bashTmp: true }
  const abs = normalizeInputPath(raw, opts)
  const trimmed = typeof raw === 'string' ? raw.trim() : ''
  if (trimmed.length > 1 && trimmed[0] === '@' && !fs.existsSync(abs)) {
    try {
      const alt = normalizeInputPath(trimmed.slice(1), opts)
      if (fs.existsSync(alt)) return alt
    } catch { /* garde le chemin littéral */ }
  }
  return abs
}

function statOrNull(abs) {
  try {
    return fs.statSync(abs)
  } catch (err) {
    if (err.code === 'ENOENT' || err.code === 'ENOTDIR') return null
    throw fsError(err, abs, 'access')
  }
}

function fsError(err, abs, verb) {
  switch (err.code) {
    case 'EACCES':
    case 'EPERM':
      return new Error(`Cannot ${verb} ${abs}: permission denied (the file may be read-only, protected, or locked by another program).`)
    case 'EBUSY':
      return new Error(`Cannot ${verb} ${abs}: the file is locked by another program. Close it and try again.`)
    case 'ENOTDIR':
    case 'EEXIST':
      return new Error(`Cannot ${verb} ${abs}: a component of the parent path is a file, not a directory.`)
    case 'EISDIR':
      return new Error(`Cannot ${verb} ${abs}: it is a directory, not a file.`)
    case 'ENOSPC':
      return new Error(`Cannot ${verb} ${abs}: no space left on the device.`)
    default:
      return new Error(`Cannot ${verb} ${abs}: ${err.message}`)
  }
}

function abortIfNeeded(ctx) {
  if (ctx.signal && ctx.signal.aborted) {
    const err = new Error('The operation was aborted.')
    err.name = 'AbortError'
    throw err
  }
}

const mb = (bytes) => (bytes / 1024 / 1024).toFixed(1)

/** Nombre maximal de caractères d'une sortie de Read (voir MAX_OUTPUT_CHARS). */
function outputBudget(ctx) {
  const tokens = Number(ctx && ctx.contextLength)
  if (!Number.isFinite(tokens) || tokens <= 0) return MAX_OUTPUT_CHARS
  return Math.max(MIN_OUTPUT_CHARS, Math.min(MAX_OUTPUT_CHARS, Math.floor(tokens)))
}

function isRelativeInput(raw) {
  if (typeof raw !== 'string') return false
  const r = raw.trim().replace(/^(["'`])(.*)\1$/, '$2').trim()
  return Boolean(r) && !(path.isAbsolute(r) || /^[a-zA-Z]:/.test(r) || r.startsWith('~') || /^file:/i.test(r))
}

// Distance d'édition bornée (abandon dès que toute la ligne dépasse `max`).
function levenshtein(a, b, max) {
  if (Math.abs(a.length - b.length) > max) return max + 1
  let prev = Array.from({ length: b.length + 1 }, (_, j) => j)
  for (let i = 1; i <= a.length; i++) {
    const cur = [i]
    let rowMin = i
    for (let j = 1; j <= b.length; j++) {
      cur[j] = Math.min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1))
      if (cur[j] < rowMin) rowMin = cur[j]
    }
    if (rowMin > max) return max + 1
    prev = cur
  }
  return prev[b.length]
}

/** Jusqu'à `limit` entrées de `dir` dont le nom ressemble à `name` (casse, extension, fautes). */
function similarNames(dir, name, limit = 5) {
  let entries
  try {
    entries = fs.readdirSync(dir)
  } catch {
    return []
  }
  const target = name.toLowerCase()
  const stem = target.replace(/\.[^.]*$/, '')
  const max = Math.max(2, Math.floor(target.length / 3))
  const scored = []
  for (const entry of entries) {
    const low = entry.toLowerCase()
    const entryStem = low.replace(/\.[^.]*$/, '')
    let score
    if (low === target) score = 0
    else if (stem && entryStem === stem) score = 1
    else {
      const d = levenshtein(low, target, max)
      if (d <= max) score = 2 + d / Math.max(1, target.length)
      else if (stem.length >= 3 && entryStem.length >= 3 && (entryStem.includes(stem) || stem.includes(entryStem))) score = 4
    }
    if (score !== undefined) scored.push({ entry, score })
  }
  scored.sort((a, b) => a.score - b.score || a.entry.localeCompare(b.entry))
  return scored.slice(0, limit).map((s) => path.join(dir, s.entry))
}

/** Erreur « fichier absent » avec des pistes concrètes (noms proches, autre dossier de travail). */
function missingFileError(abs, raw, ctx, { edit = false } = {}) {
  const lines = [`File does not exist: ${abs}.`]
  const hints = []
  const suggestions = []
  const cwd = ctx.cwd || ctx.root
  // « src/app.js:42 » recopié d'une sortie de Grep ou d'un compilateur.
  const withLine = typeof raw === 'string' ? /^(.+?):(\d+)(?::\d+)?$/.exec(raw.trim()) : null
  if (withLine) {
    try {
      const alt = normalizeInputPath(withLine[1], { cwd })
      const st = statOrNull(alt)
      if (st && st.isFile()) {
        suggestions.push(alt)
        hints.push(`(The path ends with a line number: pass the file path alone, with offset=${withLine[2]} to start reading at that line.)`)
      }
    } catch { /* pas un chemin exploitable */ }
  }
  const relative = isRelativeInput(raw)
  if (relative) {
    // Chemin relatif résolu contre le cwd : existe-t-il depuis la racine ou un dossier additionnel ?
    for (const dir of [ctx.root, ...(ctx.dirs || [])].filter(Boolean)) {
      try {
        const alt = normalizeInputPath(raw, { cwd: dir })
        if (!samePath(alt, abs) && statOrNull(alt)) suggestions.push(alt)
      } catch { /* entrée inutilisable depuis ce dossier */ }
    }
  }
  const parent = path.dirname(abs)
  let parentStat
  try { parentStat = statOrNull(parent) } catch { parentStat = undefined /* dossier parent inaccessible */ }
  if (parentStat && parentStat.isDirectory()) suggestions.push(...similarNames(parent, path.basename(abs)))
  else if (parentStat === null) lines.push(`The parent directory ${parent} does not exist either.`)
  else if (parentStat) lines.push(`${parent} is a file, not a directory.`)
  const unique = suggestions.filter((s, i) => suggestions.findIndex((o) => samePath(o, s)) === i).slice(0, 5)
  if (unique.length) lines.push(`Did you mean: ${unique.join(', ')}?`)
  // Motif glob passé comme chemin : Read ne lit qu'un fichier à la fois.
  if (typeof raw === 'string' && /[*?]/.test(raw)) {
    hints.push(`(file_path must be the path of one existing file, not a glob pattern: list the files matching "${toPosix(raw.trim())}" with the shell (ls, find or Get-ChildItem), then Read them.)`)
  }
  lines.push(...hints)
  if (relative && cwd) lines.push(`(Relative paths are resolved against the current working directory: ${cwd}.)`)
  lines.push(edit ? 'Find the file with the shell (ls, find or Get-ChildItem), or use Write to create a new file.' : 'Find the file with the shell (ls, find or Get-ChildItem).')
  return new Error(lines.join('\n'))
}

// ---------------------------------------------------------------------------------------
// Encodage, fins de ligne

const utf8Strict = new TextDecoder('utf-8', { fatal: true })

// Windows-1252 (fichiers Windows hérités, CSV d'Excel FR…) : 0x80-0x9F portent la
// ponctuation typographique (’ “ ” … – — €) au lieu des contrôles C1 du Latin-1. Les
// 5 octets non définis gardent leur valeur : le décodage reste réversible octet pour octet.
const CP1252_HIGH = '\u20ac\u0081\u201a\u0192\u201e\u2026\u2020\u2021\u02c6\u2030\u0160\u2039\u0152\u008d\u017d\u008f'
  + '\u0090\u2018\u2019\u201c\u201d\u2022\u2013\u2014\u02dc\u2122\u0161\u203a\u0153\u009d\u017e\u0178'
const CP1252_BYTES = new Map([...CP1252_HIGH].map((c, i) => [c, 0x80 + i]))

function decodeCp1252(buffer) {
  return buffer.toString('latin1').replace(/[\u0080-\u009f]/g, (c) => CP1252_HIGH[c.charCodeAt(0) - 0x80])
}

/** Octets Windows-1252, ou null si un caractère n'y est pas représentable. */
function encodeCp1252(text) {
  const out = Buffer.allocUnsafe(text.length)
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i)
    if (code < 0x80 || (code >= 0xa0 && code <= 0xff)) out[i] = code
    else {
      const byte = CP1252_BYTES.get(text[i])
      if (byte === undefined) return null
      out[i] = byte
    }
  }
  return out
}

/**
 * Décode un fichier texte en retenant de quoi le réécrire à l'identique :
 * BOM UTF-8, UTF-16 LE/BE (fichiers PowerShell 5.1), repli Windows-1252 si l'UTF-8 est invalide.
 */
function decodeText(buffer) {
  if (buffer.length >= 3 && buffer[0] === 0xef && buffer[1] === 0xbb && buffer[2] === 0xbf) {
    return { text: buffer.toString('utf8', 3), encoding: 'utf8', bom: true }
  }
  if (buffer.length >= 2 && buffer[0] === 0xff && buffer[1] === 0xfe) {
    return { text: buffer.toString('utf16le', 2), encoding: 'utf16le', bom: true }
  }
  if (buffer.length >= 2 && buffer[0] === 0xfe && buffer[1] === 0xff) {
    const body = Buffer.from(buffer.subarray(2, 2 + ((buffer.length - 2) & ~1)))
    return { text: body.swap16().toString('utf16le'), encoding: 'utf16be', bom: true }
  }
  try {
    return { text: utf8Strict.decode(buffer), encoding: 'utf8', bom: false }
  } catch {
    return { text: decodeCp1252(buffer), encoding: 'windows-1252', bom: false }
  }
}

/** Réencode avec l'encodage d'origine. `converted` = fichier Windows-1252 passé en UTF-8. */
function encodeText(text, { encoding = 'utf8', bom = false } = {}) {
  // Le BOM est rajouté ici : un U+FEFF recopié en tête du texte le doublerait.
  const body = bom && text.charCodeAt(0) === 0xfeff ? text.slice(1) : text
  switch (encoding) {
    case 'utf16le':
      return { buffer: Buffer.concat([Buffer.from(bom ? [0xff, 0xfe] : []), Buffer.from(body, 'utf16le')]), converted: false }
    case 'utf16be':
      return { buffer: Buffer.concat([Buffer.from(bom ? [0xfe, 0xff] : []), Buffer.from(body, 'utf16le').swap16()]), converted: false }
    case 'windows-1252':
    case 'latin1': {
      // Un caractère non représentable serait détruit : on bascule tout le fichier en UTF-8.
      const bytes = encodeCp1252(body)
      return bytes ? { buffer: bytes, converted: false } : { buffer: Buffer.from(body, 'utf8'), converted: true }
    }
    default:
      return { buffer: Buffer.concat([Buffer.from(bom ? [0xef, 0xbb, 0xbf] : []), Buffer.from(body, 'utf8')]), converted: false }
  }
}

function hasUtf16Bom(buffer) {
  return buffer.length >= 2 && ((buffer[0] === 0xff && buffer[1] === 0xfe) || (buffer[0] === 0xfe && buffer[1] === 0xff))
}

/** Octet NUL dans les 8 premiers Ko (hors UTF-16) = binaire. */
function isBinary(buffer) {
  if (hasUtf16Bom(buffer)) return false
  return buffer.subarray(0, 8192).includes(0)
}

/** Fin de ligne dominante ('\r\n' ou '\n'), null si le texte n'a aucun saut de ligne. */
function detectEol(text) {
  let crlf = 0
  let lf = 0
  for (let i = text.indexOf('\n'); i !== -1; i = text.indexOf('\n', i + 1)) {
    if (i > 0 && text[i - 1] === '\r') crlf++
    else lf++
  }
  if (!crlf && !lf) return null
  return crlf > lf ? '\r\n' : '\n'
}

function withEol(lfText, eol) {
  return eol === '\r\n' ? lfText.replace(/\n/g, '\r\n') : lfText
}

const conversionNote = 'Note: the file was not valid UTF-8 (it was read as Windows-1252); it was saved as UTF-8 because the new text contains characters that Windows-1252 cannot encode.'

// ---------------------------------------------------------------------------------------
// Read

function binaryError(abs, size) {
  const ext = path.extname(abs).toLowerCase()
  return new Error(`Cannot read binary file: ${abs} (${ext ? `${ext}, ` : ''}${size} bytes). Read supports text files, images (PNG, JPG, GIF, WEBP, BMP), PDF files, audio, video and Jupyter notebooks. Use Bash if a converter for this format is installed.`)
}

function toInt(value) {
  if (value === undefined || value === null || value === '') return null
  const n = Number(value)
  return Number.isFinite(n) ? Math.floor(n) : null
}

const stripCR = (line) => (line.endsWith('\r') ? line.slice(0, -1) : line)

/** Liste non récursive d'un dossier (Read toléré sur un dossier). */
function listDirectory(abs, ctx) {
  let entries
  try {
    entries = fs.readdirSync(abs, { withFileTypes: true })
  } catch (err) {
    throw fsError(err, abs, 'list')
  }
  const items = entries.map((e) => {
    let dir = e.isDirectory()
    if (e.isSymbolicLink()) {
      try { dir = fs.statSync(path.join(abs, e.name)).isDirectory() } catch { /* lien cassé */ }
    }
    return { name: e.name, dir }
  })
  items.sort((a, b) => (a.dir === b.dir ? a.name.localeCompare(b.name) : a.dir ? -1 : 1))
  const lines = [`${abs} is a directory. Its entries:`]
  if (!items.length) lines.push('(empty directory)')
  const budget = outputBudget(ctx)
  let size = lines[0].length
  let shown = 0
  for (const item of items) {
    const line = `- ${item.name}${item.dir ? '/' : ''}`
    if (shown >= MAX_DIR_ENTRIES || size + line.length + 1 > budget) break
    lines.push(line)
    size += line.length + 1
    shown++
  }
  if (items.length > shown) lines.push(`... and ${items.length - shown} more entries.`)
  lines.push('', 'Use Read with the path of a file to read it, or the shell (ls, find or Get-ChildItem) to explore the tree.')
  return {
    output: lines.join('\n'),
    display: { path: abs, displayPath: displayPath(abs, ctx.root), kind: 'directory', startLine: null, endLine: null, totalLines: items.length, entries: items.length },
  }
}

function readImage(abs, st, ext, ctx) {
  if (st.size > MAX_IMAGE_BYTES) {
    throw new Error(`Image file is too large to show (${mb(st.size)} MB, maximum 5 MB): ${abs}.`)
  }
  let buffer
  try { buffer = fs.readFileSync(abs) } catch (err) { throw fsError(err, abs, 'read') }
  fileStateOf(ctx).recordRead(abs, { buffer, stat: st })
  return {
    output: `Image file ${abs} (${st.size} bytes) shown to you as an image.`,
    images: [`data:${IMAGE_TYPES[ext]};base64,${buffer.toString('base64')}`],
    display: { path: abs, displayPath: displayPath(abs, ctx.root), kind: 'image', startLine: null, endLine: null, totalLines: null, size: st.size, mime: IMAGE_TYPES[ext] },
  }
}

/**
 * PDF : texte et image de chaque page demandée (utils/code/pdf.js), comme un lecteur de PDF.
 * Sans `pages`, seulement un PDF de 10 pages au plus ; 20 pages au plus par appel.
 */
async function readPdfFile(abs, st, input, ctx) {
  const pdf = require('../pdf')
  pdf.checkPdfSize(st.size, abs)
  let buffer
  try { buffer = fs.readFileSync(abs) } catch (err) { throw fsError(err, abs, 'read') }
  const r = await pdf.readPdf(buffer, { pages: input.pages, maxImages: pdf.imageBudget(ctx?.contextLength), signal: ctx?.signal })
  const shown = r.pages.map((p) => p.n)
  const first = shown[0]
  const last = shown[shown.length - 1]
  const contiguous = shown.every((n, i) => i === 0 || n === shown[i - 1] + 1)
  const range = shown.length === 1 ? `page ${first}` : contiguous ? `pages ${first}-${last}` : `pages ${shown.join(', ')}`
  const lines = [`PDF file ${abs} (${st.size} bytes, ${r.total} page${r.total > 1 ? 's' : ''}): ${range} below, each as its text and as an image of the page (shown to you if the model supports vision).`]
  const budget = outputBudget(ctx)
  let size = lines[0].length
  let cutAt = null
  const blank = []
  for (const p of r.pages) {
    if (p.blank) blank.push(p.n)
    const note = p.blank ? '(this page looks blank: almost nothing is drawn on it)' : !p.text ? '(no text layer on this page: a scanned image, a drawing or a picture — look at its image)' : ''
    const block = `\n--- Page ${p.n} of ${r.total} ---\n${p.text}${p.text && note ? '\n' : ''}${note}`
    if (cutAt === null && size + block.length > budget) {
      cutAt = p.n
      const room = Math.max(0, budget - size - 80)
      if (room > 200) lines.push(block.slice(0, room) + '…')
      continue
    }
    if (cutAt === null) {
      lines.push(block)
      size += block.length
    }
  }
  if (cutAt !== null) lines.push(`\n(The text stops in page ${cutAt}: one result cannot hold more. Read on with pages: "${cutAt}-${Math.min(r.total, cutAt + 4)}"; read fewer pages per call.)`)
  const noImage = r.pages.filter((p) => p.imageSkipped).map((p) => p.n)
  if (noImage.length) lines.push(`\nImages of page${noImage.length > 1 ? 's' : ''} ${noImage.join(', ')} left out to save context (text only above): read ${noImage.length > 1 ? 'them' : 'it'} again with pages: "${noImage[0]}${noImage.length > 1 ? `-${noImage[noImage.length - 1]}` : ''}" to see ${noImage.length > 1 ? 'them' : 'it'}.`)
  if (blank.length) lines.push(`\nBlank-looking page${blank.length > 1 ? 's' : ''}: ${blank.join(', ')}.`)
  const after = Math.max(...shown)
  if (cutAt === null && after < r.total) lines.push(`\n(Showing ${range} of ${r.total}. Use pages: "${after + 1}-${Math.min(r.total, after + 10)}" to read on.)`)
  return {
    output: lines.join('\n'),
    images: r.pages.filter((p) => p.image).map((p) => `data:image/jpeg;base64,${p.image}`),
    display: {
      path: abs, displayPath: displayPath(abs, ctx.root), kind: 'pdf', startLine: null, endLine: null, totalLines: null,
      size: st.size, totalPages: r.total, pages: shown, blankPages: blank, images: r.pages.filter((p) => p.image).length,
    },
  }
}

/**
 * Audio ou vidéo (utils/media) : durée, paroles horodatées si la reconnaissance vocale est
 * installée, et images réparties d'une vidéo. `time` : un extrait ; 30 minutes au plus par appel.
 */
async function readMediaFile(abs, st, input, ctx) {
  const media = require('../../media')
  const { clock, clocks } = require('../../media/time')
  if (!st.size) throw new Error(`${abs} is an empty file (0 bytes): it holds no sound and no picture.`)
  const kind = media.kindOf(path.extname(abs).slice(1).toLowerCase())
  const dp = displayPath(abs, ctx.root)
  let shown = null
  const onStage = (stage, progress = null) => {
    // Quelques pas suffisent à une barre d'avancement.
    if (shown && shown.stage === stage && progress !== null && progress < 1 && progress - shown.progress < 0.02) return
    shown = { stage, progress }
    try { ctx.progress?.({ display: { path: abs, displayPath: dp, kind, stage, progress } }) } catch { /* affichage seulement */ }
  }
  let r
  try {
    r = await media.readMedia(abs, st, { time: input.time, maxImages: require('../pdf').imageBudget(ctx?.contextLength), signal: ctx?.signal, onStage })
  } catch (err) {
    if (err.name === 'AbortError' || /^(Invalid time|time starts) /.test(err.message)) throw err
    throw new Error(`Cannot read ${kind} file ${abs}: ${err.message}.`)
  }
  const video = r.kind === 'video'
  const duration = r.durationMs === null ? null : r.durationMs / 1000
  const facts = [duration === null ? 'unknown length' : `${clock(Math.round(duration))} long`, video && `${r.width}x${r.height}`, video && !r.hasAudio && 'no sound']
  const range = `${clock(r.start)}-${clock(r.end)}`
  const lines = [`${video ? 'Video' : 'Audio'} file ${abs} (${st.size} bytes): ${facts.filter(Boolean).join(', ')}.${r.whole ? '' : ` Part read: ${range}.`}`]
  if (r.images.length) {
    const times = clocks(r.images.map((i) => i.timeMs / 1000)).join(', ')
    lines.push(`${r.images.length > 1 ? `${r.images.length} pictures of the video, taken` : 'One picture of the video, taken'} at ${times}${r.images.length > 1 ? ', in this order' : ''} (shown to you as images if the model supports vision).`)
  } else if (video) lines.push(`No picture could be taken from the video${r.imagesError ? ` (${r.imagesError})` : ''}.`)

  const t = r.transcript
  let cutAt = null
  if (t.state === 'ok') {
    lines.push(`\nTranscript${t.language ? ` (language: ${t.language})` : ''}, each line with its time in the file:`)
    const budget = outputBudget(ctx)
    const head = lines.length
    let size = lines.join('\n').length
    for (const s of t.segments) {
      const line = `[${clock(s.start, { pad: true })}] ${s.text}`
      if (size + line.length + 1 > budget && lines.length > head) {
        cutAt = s.start
        break
      }
      lines.push(line)
      size += line.length + 1
    }
  } else if (t.state === 'silent') lines.push(`\nNo speech was recognized in ${r.whole ? 'it' : 'this part'} (silence, music or noise).`)
  else if (t.state === 'not_installed') lines.push('\nNo transcript: speech recognition is not installed in HectorLLM, so what is said is unknown.\nNext: if you need the words, tell the user to install it in Réglages › Voix, then Read this file again.')
  else if (t.state === 'unsupported') lines.push('\nNo transcript: HectorLLM has no speech recognition for this system, so what is said is unknown.')
  else if (t.state === 'failed') lines.push(`\nNo transcript, what is said is unknown: ${t.error || 'the sound could not be transcribed'}`)
  if (r.soundEnd !== null) lines.push(`\n(The sound stops at ${clock(r.soundEnd)}: the file may be damaged or cut, or silent after that.)`)
  const toEnd = r.more || (duration !== null && r.end >= duration - 1)
  if (cutAt !== null) lines.push(`\n(The transcript stops at ${clock(cutAt)}: one result cannot hold more. Use time: "${clock(cutAt)}-${toEnd ? '' : clock(r.end)}" to read on.)`)
  else if (r.more) lines.push(`\n(Read up to ${clock(r.end)} of ${clock(duration)}: one call reads at most ${media.MAX_SPAN / 60} minutes. Use time: "${clock(r.end)}-" to read on.)`)
  return {
    output: lines.join('\n'),
    ...(r.images.length ? { images: r.images.map((i) => i.url) } : {}),
    display: {
      path: abs, displayPath: dp, kind: r.kind, startLine: null, endLine: null, totalLines: null, size: st.size,
      durationMs: r.durationMs, part: r.whole ? null : { start: r.start, end: r.end }, width: r.width || null, height: r.height || null,
      images: r.images.length, transcript: t.state, language: t.language || null,
    },
  }
}

const sourceText = (value) => (Array.isArray(value) ? value.join('') : typeof value === 'string' ? value : '')
const cellLabel = (cell, index) => (cell && typeof cell.id === 'string' && cell.id ? cell.id : `cell-${index}`)
const stripAnsi = (s) => s.replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '')

function renderCellOutputs(cell, images) {
  const parts = []
  for (const out of Array.isArray(cell.outputs) ? cell.outputs : []) {
    if (!out || typeof out !== 'object') continue
    if (out.output_type === 'stream') parts.push(sourceText(out.text))
    else if (out.output_type === 'error') {
      parts.push([`${out.ename || 'Error'}: ${out.evalue || ''}`, ...(Array.isArray(out.traceback) ? out.traceback.map(stripAnsi) : [])].join('\n'))
    } else if (out.data && typeof out.data === 'object') {
      const imageType = ['image/png', 'image/jpeg'].find((t) => typeof out.data[t] === 'string' || Array.isArray(out.data[t]))
      if (imageType && images && images.length < MAX_NOTEBOOK_IMAGES) {
        images.push(`data:${imageType};base64,${sourceText(out.data[imageType]).replace(/\s+/g, '')}`)
        parts.push('[image output shown to you as an image]')
      } else if (out.data['text/plain'] !== undefined) {
        parts.push(sourceText(out.data['text/plain']))
      } else if (imageType) {
        parts.push('[image output]')
      }
    }
  }
  let text = parts.filter(Boolean).join('\n').replace(/\r\n/g, '\n')
  if (text.length > CELL_OUTPUT_CHARS) text = `${text.slice(0, CELL_OUTPUT_CHARS)}\n… [output truncated]`
  return text
}

/**
 * Rendu texte d'un notebook : `<cell id="…" type="…">source</cell>` (+ sorties texte).
 * @returns {{ text: string, images: string[], cells: number, shown: number, language: string }}
 */
function renderNotebook(nb, { outputs = true, maxChars = Infinity } = {}) {
  const cells = Array.isArray(nb && nb.cells) ? nb.cells : []
  const meta = (nb && nb.metadata) || {}
  const language = (meta.language_info && meta.language_info.name) || (meta.kernelspec && meta.kernelspec.language) || 'python'
  const images = []
  const blocks = []
  let size = 0
  let shown = 0
  for (let i = 0; i < cells.length; i++) {
    const cell = cells[i] || {}
    const id = cellLabel(cell, i)
    let block = `<cell id="${id}" type="${cell.cell_type || 'code'}">${sourceText(cell.source)}</cell>`
    if (outputs && cell.cell_type === 'code') {
      const out = renderCellOutputs(cell, images)
      if (out) block += `\n<cell-output id="${id}">${out}</cell-output>`
    }
    if (shown > 0 && size + block.length > maxChars) break
    blocks.push(block)
    size += block.length + 2
    shown++
  }
  return { text: blocks.join('\n\n'), images, cells: cells.length, shown, language }
}

function readNotebook(abs, st, buffer, ctx) {
  let nb
  try {
    nb = JSON.parse(decodeText(buffer).text)
  } catch {
    return null // JSON invalide : lu comme un fichier texte
  }
  if (!nb || !Array.isArray(nb.cells)) return null
  const r = renderNotebook(nb, { maxChars: outputBudget(ctx) })
  let output = `Jupyter notebook ${abs}: ${r.cells} cells (language: ${r.language}). Pass a cell id to NotebookEdit to change a cell.\n\n${r.text || '(no cells)'}`
  if (r.shown < r.cells) {
    output += `\n\n(Showing cells 1-${r.shown} of ${r.cells}: the notebook is too large to show at once. Use Grep to search it.)`
  }
  fileStateOf(ctx).recordRead(abs, { buffer, stat: st, partial: r.shown < r.cells })
  return {
    output,
    ...(r.images.length ? { images: r.images } : {}),
    display: { path: abs, displayPath: displayPath(abs, ctx.root), kind: 'notebook', startLine: 1, endLine: r.shown, totalLines: r.cells, cells: r.cells },
  }
}

/** Fenêtre de lignes d'un très gros fichier, lue par blocs (mémoire bornée). */
function streamWindow(abs, start, count) {
  const fd = fs.openSync(abs, 'r')
  try {
    const head = Buffer.alloc(8192)
    const headLen = fs.readSync(fd, head, 0, head.length, 0)
    const h = head.subarray(0, headLen)
    let encoding = 'utf8'
    let pos = 0
    if (h[0] === 0xef && h[1] === 0xbb && h[2] === 0xbf) pos = 3
    else if (h[0] === 0xff && h[1] === 0xfe) { encoding = 'utf16le'; pos = 2 }
    else if (h.includes(0)) return null
    const decoder = new StringDecoder(encoding)
    const end = start + count - 1
    const lines = []
    let lineNo = 0
    let carry = ''
    const take = (line) => {
      lineNo++
      if (lineNo >= start && lineNo <= end) lines.push(line)
    }
    const chunk = Buffer.allocUnsafe(1 << 20)
    let n
    while ((n = fs.readSync(fd, chunk, 0, chunk.length, pos)) > 0) {
      pos += n
      const parts = (carry + decoder.write(chunk.subarray(0, n))).split('\n')
      carry = parts.pop()
      for (const part of parts) take(part)
      // Une ligne géante (fichier minifié) : seul son début sera affiché.
      if (carry.length > 1 << 20) carry = carry.slice(0, MAX_LINE_CHARS + 1)
    }
    const rest = carry + decoder.end()
    if (rest) take(rest)
    return { lines, total: lineNo }
  } finally {
    fs.closeSync(fd)
  }
}

function readText(abs, st, input, ctx) {
  const offset = toInt(input.offset)
  const limit = toInt(input.limit)
  const windowed = offset !== null || limit !== null
  if (st.size > MAX_TEXT_BYTES && !windowed) {
    throw new Error(`File is too large to read at once (${mb(st.size)} MB, the maximum without offset/limit is 10 MB): ${abs}. Use offset and limit to read a specific range of lines, or use Grep to search for specific content.`)
  }
  const start = Math.max(1, offset || 1)
  const count = Math.max(1, limit || DEFAULT_LIMIT)
  const fileState = fileStateOf(ctx)
  const dp = displayPath(abs, ctx.root)
  let lines
  let total
  let buffer = null
  if (st.size > MAX_TEXT_BYTES) {
    const r = streamWindow(abs, start, count)
    if (!r) throw binaryError(abs, st.size)
    lines = r.lines
    total = r.total
  } else {
    try { buffer = fs.readFileSync(abs) } catch (err) { throw fsError(err, abs, 'read') }
    if (isBinary(buffer)) throw binaryError(abs, st.size)
    const { text } = decodeText(buffer)
    if (!text) {
      fileState.recordRead(abs, { buffer, stat: st })
      return {
        output: '<system-reminder>Warning: the file exists but the contents are empty.</system-reminder>',
        display: { path: abs, displayPath: dp, kind: 'text', startLine: 0, endLine: 0, totalLines: 0 },
      }
    }
    const all = splitLines(text)
    total = all.length
    lines = all.slice(start - 1, start - 1 + count)
  }
  if (start > total) {
    fileState.recordRead(abs, { buffer, stat: st, partial: true })
    return {
      output: `<system-reminder>Warning: the file exists but is shorter than the provided offset (${start}). The file has ${total} lines.</system-reminder>`,
      display: { path: abs, displayPath: dp, kind: 'text', startLine: start, endLine: start - 1, totalLines: total },
    }
  }
  const budget = outputBudget(ctx)
  const out = []
  let size = 0
  for (let i = 0; i < lines.length; i++) {
    const line = catLine(start + i, stripCR(lines[i]))
    if (out.length && size + line.length + 1 > budget) break
    out.push(line)
    size += line.length + 1
  }
  const endLine = start + out.length - 1
  let output = out.join('\n')
  if (endLine < total) output += `\n\n(Showing lines ${start}-${endLine} of ${total}. Use offset=${endLine + 1} to read more.)`
  fileState.recordRead(abs, { buffer, stat: st, partial: start > 1 || endLine < total || !buffer })
  return { output, display: { path: abs, displayPath: dp, kind: 'text', startLine: start, endLine, totalLines: total } }
}

async function executeRead(input, ctx) {
  const abs = resolvePath(input.file_path, ctx)
  const st = statOrNull(abs)
  if (!st) throw missingFileError(abs, input.file_path, ctx)
  if (st.isDirectory()) return listDirectory(abs, ctx)
  if (!st.isFile()) throw new Error(`${abs} is not a regular file.`)
  const ext = path.extname(abs).slice(1).toLowerCase()
  if (IMAGE_TYPES[ext]) return readImage(abs, st, ext, ctx)
  if (ext === 'pdf') return readPdfFile(abs, st, input, ctx)
  if (input.pages !== undefined && input.pages !== null && input.pages !== '') {
    throw new Error(`pages only applies to PDF files; ${abs} is not a PDF. Use offset and limit to read a part of a text file.`)
  }
  if (require('../../media').kindOf(ext)) return readMediaFile(abs, st, input, ctx)
  if (input.time !== undefined && input.time !== null && input.time !== '') {
    throw new Error(`time only applies to audio and video files; ${abs} is neither. Use offset and limit to read a part of a text file.`)
  }
  if (ext === 'ipynb' && st.size <= MAX_TEXT_BYTES) {
    let buffer
    try { buffer = fs.readFileSync(abs) } catch (err) { throw fsError(err, abs, 'read') }
    const nb = readNotebook(abs, st, buffer, ctx)
    if (nb) return nb
  }
  if (BINARY_EXTENSIONS.has(ext)) throw binaryError(abs, st.size)
  return readText(abs, st, input, ctx)
}

// ---------------------------------------------------------------------------------------
// Correspondance des éditions (Edit, une ou plusieurs)
//
// Cascade déterministe, de la plus stricte à la plus tolérante ; la première stratégie qui
// trouve au moins une zone l'emporte :
//   exact → gouttière de numéros de ligne retirée → guillemets → espaces de fin de ligne
//   → indentation flexible → lignes égales après trim → ancres de bloc → espaces normalisés
//   → échappements normalisés → bornes trimées → contexte.
// Les stratégies floues (à partir de « indentation flexible ») sont reprises d'opencode (MIT),
// lui-même issu de Cline / Gemini CLI, et réimplémentées sur des plages d'index (pas de
// recherche de chaîne après coup). Améliorations : new_string est ré-indenté du décalage
// d'indentation constaté (opencode l'insère tel quel) ; une zone seulement ressemblante doit
// être unique, même avec replace_all ; une zone démesurée par rapport à old_string est refusée.

// Gouttière de Read recopiée : « espaces + numéro + tabulation » (ou la flèche de Claude Code).
const LINE_PREFIX = /^ *\d+(?:\t|→)/
// Même gouttière à la largeur exacte de Read (`String(n).padStart(6)`) : seule forme retirée
// de new_string, où un « 1\t… » peut être du contenu (TSV). Une ligne vide recopiée a pu
// perdre sa tabulation (« ␣␣␣␣␣3 ») : forme nue, acceptée seulement complétée par des espaces.
const GUTTER = '(?: {5}\\d| {4}\\d{2}| {3}\\d{3}| {2}\\d{4}| \\d{5}|\\d{6,})(?:\\t|→)'
const READ_PREFIX = new RegExp(`^${GUTTER}`)
const READ_BARE = /^(?: {5}\d| {4}\d{2}| {3}\d{3}| {2}\d{4}| \d{5})$/
const FILE_GUTTER = new RegExp(`^${GUTTER}`, 'm')
// Formats de gouttière reconnus dans old_string : Read de Hector et Claude Code, puis ceux
// d'autres harnais que le modèle a pu apprendre — opencode (« 12: »), Roo/Kilo (« 12 | »),
// forme compacte (« 12| »). Ces derniers pouvant être du contenu (YAML, tableaux), ils
// exigent une numérotation consécutive.
const TAB_GUTTER = { prefix: LINE_PREFIX, bare: READ_BARE, file: FILE_GUTTER, consecutive: false }
const EXACT_GUTTER = { prefix: READ_PREFIX, bare: READ_BARE, file: FILE_GUTTER, consecutive: false }
const GUTTER_FORMATS = [
  TAB_GUTTER,
  { prefix: /^ *\d+: /, bare: /^ *\d+:$/, file: /^ *\d+: /m, consecutive: true },
  { prefix: /^ *\d+ \| /, bare: /^ *\d+ \|$/, file: /^ *\d+ \| /m, consecutive: true },
  { prefix: /^ *\d+\|/, bare: /^ *\d+\|$/, file: /^ *\d+\|/m, consecutive: true },
]
const CURLY_QUOTES = /[‘’“”]/
const straighten = (s) => s.replace(/[‘’]/g, "'").replace(/[“”]/g, '"')

function findAll(haystack, needle) {
  const hits = []
  if (!needle) return hits
  for (let i = haystack.indexOf(needle); i !== -1; i = haystack.indexOf(needle, i + needle.length)) hits.push(i)
  return hits
}

const bodyOf = (lines) => (lines[lines.length - 1] === '' ? lines.slice(0, -1) : lines)
const stripGutterLine = (l, format) => (format.prefix.test(l) ? l.replace(format.prefix, '') : format.bare.test(l) ? '' : l)

function numberedInSequence(lines) {
  const first = Number(/^ *(\d+)/.exec(lines[0])[1])
  return lines.every((l, i) => Number(/^ *(\d+)/.exec(l)[1]) === first + i)
}

/**
 * Texte recopié d'une sortie de lecture : chaque ligne porte la même gouttière (au moins une
 * ligne avec contenu). @returns {{ text: string, format: object } | null}
 */
function stripLinePrefixes(s, formats = GUTTER_FORMATS) {
  const lines = s.split('\n')
  const body = bodyOf(lines)
  for (const format of formats) {
    if (!body.some((l) => format.prefix.test(l)) || !body.every((l) => format.prefix.test(l) || format.bare.test(l))) continue
    if (format.consecutive && !numberedInSequence(body)) continue
    return { text: lines.map((l) => stripGutterLine(l, format)).join('\n'), format }
  }
  return null
}

/**
 * Gouttière dans new_string, qui finirait écrite dans le fichier. Avec `format` : old_string
 * portait déjà cette gouttière, new_string mêle lignes recopiées et lignes nouvelles ; sinon
 * toutes les lignes doivent porter la gouttière exacte de Read. Jamais si le fichier contient
 * lui-même de telles lignes.
 */
function stripNewGutter(newLF, fileLF, { format = null } = {}) {
  if (!newLF) return null
  const f = format || EXACT_GUTTER
  const lines = newLF.split('\n')
  const body = bodyOf(lines)
  if (!body.some((l) => f.prefix.test(l))) return null
  if (!format && !body.every((l) => f.prefix.test(l) || f.bare.test(l))) return null
  if (f.file.test(fileLF)) return null
  return lines.map((l) => stripGutterLine(l, f)).join('\n')
}

const opensQuote = (s, i) => i === 0 || /[\s([{<«–—-]/.test(s[i - 1])
const curl = (text, straight, open, close) => text.replace(new RegExp(straight, 'g'), (q, i, s) => (opensQuote(s, i) ? open : close))
const APOSTROPHE = /(?<=\p{L})'(?=\p{L})/gu

/**
 * Stratégie « quotes » dans un fichier typographique : pour chaque sorte de guillemet,
 * new_string suit le style de la zone remplacée (tout courbe → courbe, tout droit → droit).
 * Zone mixte (délimiteurs de code + apostrophes) : seules les apostrophes entre deux
 * lettres prennent le style courbe.
 */
function matchQuoteStyle(region, text) {
  let out = text
  const dCurly = /[“”]/.test(region)
  const dStraight = region.includes('"')
  if (dCurly && !dStraight) out = curl(out, '"', '“', '”')
  else if (dStraight && !dCurly) out = out.replace(/[“”]/g, '"')
  const sCurly = /[‘’]/.test(region)
  const sStraight = region.includes("'")
  if (sCurly && !sStraight) out = curl(out.replace(APOSTROPHE, '’'), "'", '‘', '’')
  else if (sStraight && !sCurly) out = out.replace(/[‘’]/g, "'")
  else if (sCurly && /\p{L}’\p{L}/u.test(region)) out = out.replace(APOSTROPHE, '’')
  return out
}

/** Fenêtres de lignes entières égales à `base` aux espaces de fin de ligne près. */
function trailingWhitespaceMatches(lf, base) {
  const target = base.split('\n')
  let trailingNewline = false
  if (target.length > 1 && target[target.length - 1] === '') {
    target.pop()
    trailingNewline = true
  }
  const wanted = target.map((l) => l.trimEnd())
  if (!wanted.some(Boolean)) return [] // que des lignes vides : trop ambigu
  const lines = lf.split('\n')
  const starts = []
  let pos = 0
  for (const l of lines) {
    starts.push(pos)
    pos += l.length + 1
  }
  const hits = []
  for (let i = 0; i + wanted.length <= lines.length; i++) {
    let ok = true
    for (let k = 0; k < wanted.length && ok; k++) ok = lines[i + k].trimEnd() === wanted[k]
    if (!ok) continue
    const last = i + wanted.length - 1
    const newlineAfter = last < lines.length - 1
    const end = starts[last] + lines[last].length + (trailingNewline && newlineAfter ? 1 : 0)
    hits.push({ start: starts[i], end, dropTrailingNewline: trailingNewline && !newlineAfter })
    i = last
  }
  return hits
}

// --- Outils des stratégies floues ------------------------------------------------------

const leadingWs = (l) => /^[ \t]*/.exec(l)[0]

/** Lignes du fichier (texte LF) avec leur position ; `count` exclut la ligne vide finale. */
function lineView(lf) {
  const lines = lf.split('\n')
  const starts = new Array(lines.length)
  let pos = 0
  for (let i = 0; i < lines.length; i++) {
    starts[i] = pos
    pos += lines[i].length + 1
  }
  let trimmed = null
  return {
    lines,
    starts,
    count: lines.length > 1 && lf.endsWith('\n') ? lines.length - 1 : lines.length,
    trimmed: () => trimmed || (trimmed = lines.map((l) => l.trim())),
  }
}

/** Lignes de old_string ; un saut de ligne final est retenu à part (la zone l'englobera). */
function findLinesOf(base) {
  const lines = base.split('\n')
  let trailingNewline = false
  if (lines.length > 1 && lines[lines.length - 1] === '') {
    lines.pop()
    trailingNewline = true
  }
  return { lines, trailingNewline }
}

/**
 * Plage des lignes i..j (incluses). `fromFirstChar` : old_string commence au premier
 * caractère de la ligne (indentation non recopiée), la zone aussi.
 */
function lineRange(view, i, j, trailingNewline, { fromFirstChar = false } = {}) {
  const newlineAfter = j < view.lines.length - 1
  return {
    start: view.starts[i] + (fromFirstChar ? leadingWs(view.lines[i]).length : 0),
    end: view.starts[j] + view.lines[j].length + (trailingNewline && newlineAfter ? 1 : 0),
    dropTrailingNewline: trailingNewline && !newlineAfter,
  }
}

function visualWidth(ws, tab) {
  let w = 0
  for (const c of ws) w = c === '\t' ? (Math.floor(w / tab) + 1) * tab : w + 1
  return w
}

/**
 * Décalage d'indentation cohérent entre les lignes de old_string et celles de la zone trouvée
 * (paires [ligne de old_string, ligne du fichier]), sous forme de fonction appliquée à
 * l'indentation d'une ligne de new_string ; null si aucun décalage, ou s'il n'est pas cohérent.
 */
function indentMapper(pairs) {
  const ps = pairs.filter(([o, r]) => o.trim() && r.trim()).map(([o, r]) => [leadingWs(o), leadingWs(r)])
  if (!ps.length || ps.every(([o, r]) => o === r)) return null
  const [o0, r0] = ps[0]
  // Même préfixe ajouté, ou retiré, sur chaque ligne (quel que soit le style).
  if (r0.endsWith(o0)) {
    const p = r0.slice(0, r0.length - o0.length)
    if (p && ps.every(([o, r]) => r === p + o)) return (ind) => p + ind
  }
  if (o0.endsWith(r0)) {
    const p = o0.slice(0, o0.length - r0.length)
    if (p && ps.every(([o, r]) => o === p + r)) return (ind) => (ind.startsWith(p) ? ind.slice(p.length) : ind.slice(Math.min(ind.length, p.length)))
  }
  // Même décalage en colonnes (tabulations ↔ espaces), rendu dans le style de la zone ;
  // à défaut de décalage nul, la plus petite largeur de tabulation qui convient.
  let best = null
  for (const tab of [4, 2, 8]) {
    const d = visualWidth(r0, tab) - visualWidth(o0, tab)
    if (!ps.every(([o, r]) => visualWidth(r, tab) - visualWidth(o, tab) === d)) continue
    if (!best || (d === 0 && best.d !== 0)) best = { tab, d }
  }
  if (!best) return null
  const tabs = ps.some(([, r]) => r.includes('\t')) && ps.every(([, r]) => /^\t* *$/.test(r))
  return (ind) => {
    const w = Math.max(0, visualWidth(ind, best.tab) + best.d)
    return tabs ? '\t'.repeat(Math.floor(w / best.tab)) + ' '.repeat(w % best.tab) : ' '.repeat(w)
  }
}

function reindent(text, mapper, { skipFirst = false } = {}) {
  return text.split('\n').map((line, i) => {
    if ((skipFirst && i === 0) || !line.trim()) return line
    const ind = leadingWs(line)
    return mapper(ind) + line.slice(ind.length)
  }).join('\n')
}

/** Zone de lignes entières : texte de remplacement ré-indenté si un décalage cohérent existe. */
function withReindent(range, newText, pairs, { skipFirst = false } = {}) {
  const mapper = indentMapper(pairs)
  if (!mapper) return range
  const text = reindent(newText, mapper, { skipFirst })
  return text === newText ? range : { ...range, text, reindented: true }
}

// Old_string sans indentation sur sa première ligne : recopiée depuis son premier caractère.
const partialFirstLine = (find) => Boolean(find.lines[0].trim()) && !leadingWs(find.lines[0])

/** Zone i..j appariée ligne à ligne avec old_string, ré-indentée. */
function matchedLines(input, i, j, pairs) {
  const partial = partialFirstLine(input.find)
  const range = lineRange(input.view, i, j, input.find.trailingNewline, { fromFirstChar: partial })
  return withReindent(range, input.newText, partial ? pairs.slice(1) : pairs, { skipFirst: partial })
}

const positional = (input, i) => input.find.lines.map((l, k) => [l, input.view.lines[i + k]])
const reindentClause = (ranges) => (ranges.some((r) => r.reindented) ? '; new_string was re-indented to match the file' : '')

// Similarité de lignes (ancres de bloc) : Levenshtein sur deux rangées, lignes plafonnées.
const SIMILARITY_MAX_CHARS = 500
const ANCHOR_SIMILARITY = 0.65
const MAX_ANCHOR_CANDIDATES = 200
const SIMILARITY_WORK = 30e6 // cellules de Levenshtein au plus par recherche

function editDistance(a, b) {
  if (!a.length) return b.length
  if (!b.length) return a.length
  let prev = new Uint32Array(b.length + 1)
  let cur = new Uint32Array(b.length + 1)
  for (let j = 0; j <= b.length; j++) prev[j] = j
  for (let i = 1; i <= a.length; i++) {
    cur[0] = i
    const ca = a.charCodeAt(i - 1)
    for (let j = 1; j <= b.length; j++) {
      cur[j] = Math.min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (ca === b.charCodeAt(j - 1) ? 0 : 1))
    }
    const t = prev
    prev = cur
    cur = t
  }
  return prev[b.length]
}

/** 1 = lignes identiques (après trim) ; null = budget de calcul épuisé. */
function lineSimilarity(a, b, budget) {
  const x = a.trim().slice(0, SIMILARITY_MAX_CHARS)
  const y = b.trim().slice(0, SIMILARITY_MAX_CHARS)
  if (x === y) return 1
  budget.work -= x.length * y.length
  if (budget.work < 0) return null
  return 1 - editDistance(x, y) / Math.max(x.length, y.length)
}

/**
 * Similarité moyenne des lignes du milieu (hors ancres) : chaque ligne de old_string est
 * comparée à la ligne de même rang depuis le haut et depuis le bas du bloc (une ligne
 * ajoutée ou retirée ne décale pas tout le reste), la meilleure des deux compte.
 */
function middleSimilarity(findLines, fileLines, i, size, budget) {
  const n = findLines.length
  let total = 0
  for (let k = 1; k < n - 1; k++) {
    let best = 0
    for (const at of k === k + size - n ? [k] : [k, k + size - n]) {
      if (at < 1 || at > size - 2) continue
      const s = lineSimilarity(findLines[k], fileLines[i + at], budget)
      if (s === null) return null
      if (s > best) best = s
    }
    total += best
  }
  return total / (n - 2)
}

function ambiguousError(candidates) {
  const list = candidates.slice(0, 10).map((c) => `${c.i + 1}-${c.j + 1}`).join(', ')
  return new Error(`String to replace not found exactly, and ${candidates.length} regions of the file are similar to it (lines ${list}${candidates.length > 10 ? ', …' : ''}), so nothing was replaced. Provide the exact text of the region to replace: copy it from a fresh Read of the file (without the line-number prefix), with enough surrounding lines to be unique.`)
}

// --- Stratégies floues ------------------------------------------------------------------
// Chaque stratégie reçoit { lf, view, find, base, newText } et renvoie null (rien trouvé),
// { error } (zone repérée mais remplacement impossible) ou { ranges, newText?, note }.

// Indentation flexible : mêmes lignes une fois retirée l'indentation commune. Ses zones sont
// un sous-ensemble de celles des « lignes égales après trim » (placée après elles, comme dans
// opencode, elle ne serait jamais atteinte) : placée avant, elle nomme justement le cas le
// plus sûr — tout le bloc décalé d'un même cran — et départage plusieurs zones ressemblantes.
function removeIndentation(lines) {
  const nonEmpty = lines.filter((l) => l.trim())
  if (!nonEmpty.length) return lines.join('\n')
  const min = Math.min(...nonEmpty.map((l) => leadingWs(l).length))
  return lines.map((l) => (l.trim() ? l.slice(min) : l)).join('\n')
}

function indentationFlexible(input) {
  const { view, find } = input
  const n = find.lines.length
  const target = removeIndentation(find.lines)
  if (!target.trim()) return null
  const want = find.lines.map((l) => l.trim())
  const t = view.trimmed()
  const ranges = []
  for (let i = 0; i + n <= view.count; i++) {
    let k = 0
    while (k < n && t[i + k] === want[k]) k++ // filtre rapide : condition nécessaire
    if (k < n || removeIndentation(view.lines.slice(i, i + n)) !== target) continue
    ranges.push(withReindent(lineRange(view, i, i + n - 1, find.trailingNewline), input.newText, positional(input, i)))
    i += n - 1
  }
  return { ranges, note: `old_string matched after normalizing indentation${reindentClause(ranges)}. Verify the result.` }
}

// Lignes égales après trim (indentation et espaces de fin ignorés ligne à ligne).
function lineTrimmed(input) {
  const { view, find } = input
  const want = find.lines.map((l) => l.trim())
  if (!want.some(Boolean)) return null
  const t = view.trimmed()
  const ranges = []
  for (let i = 0; i + want.length <= view.count; i++) {
    let k = 0
    while (k < want.length && t[i + k] === want[k]) k++
    if (k < want.length) continue
    ranges.push(matchedLines(input, i, i + want.length - 1, positional(input, i)))
    i += want.length - 1
  }
  return { ranges, note: `old_string matched after ignoring leading and trailing whitespace on each line${reindentClause(ranges)}. Verify the result.` }
}

// Ancres de bloc : ≥ 3 lignes, première et dernière égales après trim, taille à ±25 %,
// lignes du milieu semblables en moyenne (≥ 0,65) ; la meilleure candidate, si elle est seule.
function blockAnchor(input) {
  const { view, find } = input
  const n = find.lines.length
  if (n < 3) return null
  const first = find.lines[0].trim()
  const last = find.lines[n - 1].trim()
  if (!first || !last) return null
  const delta = Math.max(1, Math.floor(n * 0.25))
  const t = view.trimmed()
  const budget = { work: SIMILARITY_WORK }
  const candidates = []
  for (let i = 0; i < view.count; i++) {
    if (t[i] !== first) continue
    for (let size = Math.max(3, n - delta); size <= n + delta; size++) {
      const j = i + size - 1
      if (j >= view.count) break
      if (t[j] !== last) continue
      if (candidates.length >= MAX_ANCHOR_CANDIDATES) return null // ancres trop banales
      const sim = middleSimilarity(find.lines, view.lines, i, size, budget)
      if (sim === null) return null
      candidates.push({ i, j, sim })
    }
  }
  if (!candidates.length) return null
  const best = Math.max(...candidates.map((c) => c.sim))
  if (best < ANCHOR_SIMILARITY) return null
  const top = candidates.filter((c) => best - c.sim < 1e-9)
  if (top.length > 1) return { error: ambiguousError(top) }
  const { i, j } = top[0]
  const pairs = [[find.lines[0], view.lines[i]], [find.lines[n - 1], view.lines[j]]]
  if (j - i + 1 === n) {
    for (let k = 1; k < n - 1; k++) if (find.lines[k].trim() === view.lines[i + k].trim()) pairs.push([find.lines[k], view.lines[i + k]])
  }
  const range = matchedLines(input, i, j, pairs)
  return {
    ranges: [range],
    note: `old_string did not match exactly; lines ${i + 1}-${j + 1}, which have the same first and last lines and similar lines in between, were replaced${reindentClause([range])}. Verify the result.`,
  }
}

// Espaces normalisés (toute suite d'espaces = une espace) : ligne entière, morceau de ligne,
// ou bloc de même nombre de lignes.
const normWs = (s) => s.replace(/\s+/g, ' ').trim()
const escapeRegExp = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')

function whitespaceNormalized(input) {
  const { view, find, base } = input
  const target = normWs(base)
  if (!target) return null
  const n = find.lines.length
  const norms = view.lines.map(normWs)
  const inline = new RegExp(base.trim().split(/\s+/).map(escapeRegExp).join('\\s+'), 'g')
  const ranges = []
  for (let i = 0; i < view.count; i++) {
    if (!norms[i]) continue
    if (norms[i] === target) {
      ranges.push(matchedLines(input, i, i, [[find.lines[0], view.lines[i]]]))
      continue
    }
    if (!norms[i].includes(target)) continue
    const line = view.lines[i]
    for (const m of line.matchAll(inline)) {
      const start = view.starts[i] + m.index
      const endInLine = m.index + m[0].length
      if (!find.trailingNewline) {
        ranges.push({ start, end: start + m[0].length })
        continue
      }
      // old_string finissait sa ligne : la zone doit finir la sienne.
      if (line.slice(endInLine).trim()) continue
      const whole = lineRange(view, i, i, true)
      ranges.push({ start, end: whole.end, dropTrailingNewline: whole.dropTrailingNewline })
    }
  }
  if (n > 1) {
    const head = normWs(find.lines[0])
    for (let i = 0; i + n <= view.count; i++) {
      if (head && norms[i] !== head && !target.startsWith(norms[i])) continue
      if (normWs(view.lines.slice(i, i + n).join('\n')) === target) ranges.push(matchedLines(input, i, i + n - 1, positional(input, i)))
    }
  }
  // Zones qui se chevauchent (ligne entière et bloc) : la première l'emporte.
  ranges.sort((a, b) => a.start - b.start || b.end - a.end)
  const kept = []
  for (const r of ranges) if (!kept.length || r.start >= kept[kept.length - 1].end) kept.push(r)
  return { ranges: kept, note: `old_string matched after normalizing whitespace${reindentClause(kept)}. Verify the result.` }
}

// Échappements normalisés : old_string sur-échappé (\n, \t, \", \', \`, \\, \$ écrits avec une
// barre oblique de trop). new_string reçoit le même traitement.
const UNESCAPES = { n: '\n', t: '\t', r: '\r', "'": "'", '"': '"', '`': '`', '\\': '\\', '\n': '\n', $: '$' }
const unescapeString = (s) => s.replace(/\\(n|t|r|'|"|`|\\|\n|\$)/g, (m, c) => UNESCAPES[c])

function escapeNormalized(input) {
  const { lf, view, base } = input
  const plain = unescapeString(base)
  if (plain !== base) {
    const hits = findAll(lf, plain)
    if (hits.length) {
      return {
        ranges: hits.map((i) => ({ start: i, end: i + plain.length })),
        newText: unescapeString(input.newText),
        note: 'old_string matched after removing extra backslash escapes (such as \\" or \\n); new_string was unescaped the same way. Verify the result.',
      }
    }
  }
  // Le fichier contient des échappements qu'old_string n'a pas : la zone est repérée, mais
  // aucun remplacement n'est sûr (new_string a sans doute le même défaut).
  const target = findLinesOf(plain).lines
  const n = target.length
  const joined = target.join('\n')
  let slashes = 0 // lignes avec « \ » dans la fenêtre courante
  for (let i = 0; i < Math.min(n, view.count); i++) if (view.lines[i].includes('\\')) slashes++
  for (let i = 0; i + n <= view.count; i++) {
    if (i > 0) {
      if (view.lines[i - 1].includes('\\')) slashes--
      if (view.lines[i + n - 1].includes('\\')) slashes++
    }
    if (!slashes) continue
    const block = view.lines.slice(i, i + n).join('\n')
    if (block === joined || unescapeString(block) !== joined) continue
    const shown = view.lines.slice(i, Math.min(i + n, i + 12))
    return {
      error: new Error(`String to replace not found in file. Lines ${i + 1}-${i + n} match old_string only once backslash escapes are removed: the file contains escape sequences (such as \\" or \\n) that old_string does not have. Copy these lines exactly as they appear in the file, keeping every backslash (without the line-number prefix):\n${catN(shown, i + 1)}`),
    }
  }
  return null
}

// Bornes trimées : old_string entouré d'espaces ou de sauts de ligne en trop.
function trimmedBoundary(input) {
  const { lf, base } = input
  const trimmed = base.trim()
  if (!trimmed || trimmed === base) return null
  const hits = findAll(lf, trimmed)
  if (!hits.length) return null
  const lead = base.slice(0, base.length - base.trimStart().length)
  const trail = base.slice(base.trimEnd().length)
  let text = input.newText
  if (lead && text.startsWith(lead)) text = text.slice(lead.length)
  if (trail && text.endsWith(trail)) text = text.slice(0, text.length - trail.length)
  return {
    ranges: hits.map((i) => ({ start: i, end: i + trimmed.length })),
    newText: text,
    note: 'old_string matched after trimming its leading and trailing whitespace. Verify the result.',
  }
}

// Contexte : ≥ 3 lignes, mêmes première et dernière lignes, même nombre de lignes, au moins
// la moitié des lignes du milieu identiques après trim ; zone unique exigée.
function contextAware(input) {
  const { view, find } = input
  const n = find.lines.length
  if (n < 3) return null
  const first = find.lines[0].trim()
  const last = find.lines[n - 1].trim()
  if (!first || !last) return null
  const t = view.trimmed()
  const found = []
  for (let i = 0; i + n <= view.count; i++) {
    if (t[i] !== first || t[i + n - 1] !== last) continue
    let total = 0
    let same = 0
    for (let k = 1; k < n - 1; k++) {
      const a = t[i + k]
      const b = find.lines[k].trim()
      if (!a && !b) continue
      total++
      if (a === b) same++
    }
    if (total && same / total < 0.5) continue
    found.push({ i, j: i + n - 1 })
    i += n - 1
  }
  if (!found.length) return null
  if (found.length > 1) return { error: ambiguousError(found) }
  const { i, j } = found[0]
  const range = matchedLines(input, i, j, positional(input, i).filter(([a, b]) => a.trim() === b.trim()))
  return {
    ranges: [range],
    note: `old_string did not match exactly; lines ${i + 1}-${j + 1}, which have the same first and last lines and at least half of the lines in between, were replaced${reindentClause([range])}. Verify the result.`,
  }
}

const FUZZY_STRATEGIES = [
  ['indentation-flexible', indentationFlexible],
  ['line-trimmed', lineTrimmed],
  ['block-anchor', blockAnchor],
  ['whitespace-normalized', whitespaceNormalized],
  ['escape-normalized', escapeNormalized],
  ['trimmed-boundary', trimmedBoundary],
  ['context-aware', contextAware],
]

// Ce que la stratégie a normalisé (messages d'erreur).
const STRATEGY_DESC = {
  'line-numbers': 'removing the line-number prefixes',
  quotes: 'normalizing quotes',
  whitespace: 'ignoring trailing whitespace',
  'indentation-flexible': 'normalizing indentation',
  'line-trimmed': 'ignoring leading and trailing whitespace on each line',
  'block-anchor': 'matching its first and last lines',
  'whitespace-normalized': 'normalizing whitespace',
  'escape-normalized': 'removing extra backslash escapes',
  'trimmed-boundary': 'trimming its leading and trailing whitespace',
  'context-aware': 'matching its first and last lines',
}

const countLines = (s) => Math.max(1, s.split('\n').length - (s.endsWith('\n') ? 1 : 0))

/** Zone démesurée par rapport à old_string (critères d'opencode) : on ne remplace pas. */
function isDisproportionate(region, base) {
  const oldLines = countLines(base)
  if (countLines(region) >= Math.max(oldLines + 3, oldLines * 2)) return true
  if (oldLines === 1) return false
  const size = base.trim().length
  return region.trim().length > Math.max(size + 500, size * 4)
}

/**
 * Stratégies déterministes, dans l'ordre ; la première qui trouve au moins une occurrence gagne.
 * `only` (tests) : n'essaie que la stratégie nommée (après retrait éventuel de la gouttière).
 * @returns {{ strategy: string|null, ranges: Array<{start:number,end:number,dropTrailingNewline?:boolean,text?:string}>,
 *             newText: string, base: string, stripped: boolean, quoteStyle?: boolean, note?: string|null, error?: Error }}
 */
function locate(lf, oldLF, newLF, { only = null } = {}) {
  const want = (name) => !only || only === name
  let hits
  if (want('exact')) {
    hits = findAll(lf, oldLF)
    if (hits.length) {
      // Gouttière recopiée dans new_string seulement : elle serait écrite telle quelle.
      const n = stripNewGutter(newLF, lf)
      return { strategy: n === null ? 'exact' : 'line-numbers', ranges: hits.map((i) => ({ start: i, end: i + oldLF.length })), newText: n ?? newLF, base: oldLF, stripped: n !== null }
    }
  }
  let base = oldLF
  let newBase = newLF
  let stripped = false
  const s = stripLinePrefixes(oldLF)
  if (s) {
    base = s.text
    stripped = true
    if (newLF) newBase = (stripLinePrefixes(newLF, [s.format]) || {}).text ?? stripNewGutter(newLF, lf, { format: s.format }) ?? newLF
    hits = want('line-numbers') ? findAll(lf, base) : []
    if (hits.length) return { strategy: 'line-numbers', ranges: hits.map((i) => ({ start: i, end: i + base.length })), newText: newBase, base, stripped }
  }
  // Chaque guillemet typographique est une seule unité UTF-16 : les index restent alignés.
  const fileCurly = CURLY_QUOTES.test(lf)
  if (want('quotes') && (fileCurly || CURLY_QUOTES.test(base))) {
    const straightBase = straighten(base)
    hits = findAll(fileCurly ? straighten(lf) : lf, straightBase)
    if (hits.length) {
      return {
        strategy: 'quotes',
        ranges: hits.map((i) => ({ start: i, end: i + straightBase.length })),
        newText: fileCurly ? newBase : straighten(newBase),
        base,
        stripped,
        quoteStyle: fileCurly,
      }
    }
  }
  if (want('whitespace')) {
    const ws = trailingWhitespaceMatches(lf, base)
    if (ws.length) return { strategy: 'whitespace', ranges: ws, newText: newBase, base, stripped }
  }
  if (base) {
    const input = { lf, base, newText: newBase, view: lineView(lf), find: findLinesOf(base) }
    for (const [name, strategy] of FUZZY_STRATEGIES) {
      if (!want(name)) continue
      const r = strategy(input)
      if (!r) continue
      if (r.error) return { strategy: name, ranges: [], newText: newBase, base, stripped, error: r.error }
      if (!r.ranges.length) continue
      const huge = r.ranges.find((x) => isDisproportionate(lf.slice(x.start, x.end), base))
      if (huge) return { strategy: name, ranges: [], newText: newBase, base, stripped, error: disproportionateError(lf, huge, base) }
      return { strategy: name, ranges: r.ranges, newText: r.newText ?? newBase, base, stripped, note: r.note || null }
    }
  }
  return { strategy: null, ranges: [], newText: newBase, base, stripped }
}

/** Texte LF + fonction de passage d'un index LF vers l'index du texte d'origine (CRLF). */
function lfView(orig) {
  if (!orig.includes('\r\n')) return { lf: orig, toOrig: (p) => p }
  const parts = orig.split('\r\n')
  const crlfAt = [] // index (dans le texte LF) des '\n' issus d'un CRLF
  let pos = 0
  for (let i = 0; i < parts.length - 1; i++) {
    pos += parts[i].length
    crlfAt.push(pos)
    pos += 1
  }
  const toOrig = (p) => {
    let lo = 0
    let hi = crlfAt.length
    while (lo < hi) {
      const mid = (lo + hi) >> 1
      if (crlfAt[mid] < p) lo = mid + 1
      else hi = mid
    }
    return p + lo
  }
  return { lf: parts.join('\n'), toOrig }
}

function lineNumbersAt(lf, positions) {
  const out = []
  let line = 1
  let from = 0
  for (const p of positions) {
    for (let i = lf.indexOf('\n', from); i !== -1 && i < p; i = lf.indexOf('\n', i + 1)) {
      line++
      from = i + 1
    }
    out.push(line)
  }
  return out
}

function bigrams(s) {
  const m = new Map()
  for (let i = 0; i < s.length - 1; i++) {
    const g = s.slice(i, i + 2)
    m.set(g, (m.get(g) || 0) + 1)
  }
  return m
}

function dice(grams, len, s) {
  if (len < 2 || s.length < 2) return 0
  const used = new Map()
  let common = 0
  for (let i = 0; i < s.length - 1; i++) {
    const g = s.slice(i, i + 2)
    const u = used.get(g) || 0
    if (u < (grams.get(g) || 0)) {
      common++
      used.set(g, u + 1)
    }
  }
  return (2 * common) / (len - 1 + s.length - 1)
}

/**
 * Zone du fichier la plus proche de `base` : fenêtre de même hauteur maximisant les lignes
 * identiques après trim (puis égales sans espaces ni casse) ; à défaut, ancrage sur la ligne la
 * plus ressemblante à la première ligne non vide. ≤ 12 lignes, format `cat -n`.
 */
function closestRegion(lf, base) {
  const fileLines = splitLines(lf)
  const oldLines = splitLines(base)
  if (!fileLines.length || !oldLines.length) return null
  const size = Math.min(oldLines.length, fileLines.length)
  const probe = Math.min(size, 60)
  const loose = (s) => s.replace(/\s+/g, '').toLowerCase()
  const ot = oldLines.slice(0, probe).map((l) => l.trim())
  const ol = ot.map(loose)
  const ft = fileLines.map((l) => l.trim())
  const fl = ft.map(loose)
  let best = -1
  let bestScore = 0
  for (let i = 0; i + size <= fileLines.length; i++) {
    let score = 0
    for (let k = 0; k < probe; k++) {
      const o = ot[k]
      const f = ft[i + k]
      if (!o) {
        if (!f) score += 0.05
      } else if (f === o) score += 1
      else if (ol[k] && fl[i + k] === ol[k]) score += 0.6
    }
    if (score > bestScore) {
      bestScore = score
      best = i
    }
  }
  if (bestScore < 0.6) {
    const k0 = ot.findIndex(Boolean)
    if (k0 === -1) return null
    const grams = bigrams(ot[k0])
    let bestLine = -1
    let bestSim = 0
    for (let j = 0; j < ft.length; j++) {
      const sim = dice(grams, ot[k0].length, ft[j])
      if (sim > bestSim) {
        bestSim = sim
        bestLine = j
      }
    }
    if (bestSim < 0.5) return null
    best = Math.max(0, Math.min(fileLines.length - size, bestLine - k0))
  }
  const shown = Math.min(size, 12)
  const lines = fileLines.slice(best, best + shown)
  return { start: best + 1, end: best + shown, lines, text: catN(lines, best + 1) }
}

function indentationNote(fileLines, oldLines) {
  const kinds = (lines) => {
    let tabs = false
    let spaces = false
    for (const l of lines) {
      const lead = /^[ \t]*/.exec(l)[0]
      if (lead.includes('\t')) tabs = true
      else if (lead) spaces = true
    }
    return { tabs, spaces }
  }
  const f = kinds(fileLines)
  const o = kinds(oldLines)
  if (f.tabs && !f.spaces && o.spaces && !o.tabs) return 'Note: the file indents these lines with tabs, but old_string uses spaces.'
  if (f.spaces && !f.tabs && o.tabs && !o.spaces) return 'Note: the file indents these lines with spaces, but old_string uses tabs.'
  return ''
}

function notFoundError(lf, base, { afterPrevious = false } = {}) {
  const region = closestRegion(lf, base)
  const parts = ['String to replace not found in file.']
  if (!lf) {
    parts.push('The file is empty: use an empty old_string with the whole content as new_string (or use Write).')
  } else if (region) {
    parts.push(`The most similar region is lines ${region.start}-${region.end}${afterPrevious ? ' (numbered after applying the previous edits)' : ''}:\n${region.text}`)
    const note = indentationNote(region.lines, splitLines(base))
    if (note) parts.push(note)
    parts.push('Copy the exact text from a fresh Read of the file (without the line-number prefix) and try again.')
  } else {
    parts.push('No similar region was found. Read the file again and copy the exact text to replace (without the line-number prefix).')
  }
  return new Error(parts.join('\n'))
}

function multipleMatchesError(lf, ranges, strategy) {
  const lines = lineNumbersAt(lf, ranges.map((r) => r.start))
  const list = lines.slice(0, 30).join(', ') + (lines.length > 30 ? ', …' : '')
  const fuzzy = strategy && strategy !== 'exact' && STRATEGY_DESC[strategy] ? `\n(old_string matches these regions only after ${STRATEGY_DESC[strategy]}.)` : ''
  return new Error(`Found ${ranges.length} matches of the string to replace, but replace_all is false. To replace all occurrences, set replace_all to true. To replace only one occurrence, please provide more context to uniquely identify the instance.\nMatches at lines: ${list}.${fuzzy}`)
}

function disproportionateError(lf, range, base) {
  const [first] = lineNumbersAt(lf, [range.start])
  const size = countLines(lf.slice(range.start, range.end))
  const oldSize = countLines(base)
  return new Error(`String to replace not found exactly. Its closest match (lines ${first}-${first + size - 1}, ${size} lines) is much larger than old_string (${oldSize} line${oldSize > 1 ? 's' : ''}), so nothing was replaced. Read the file again and copy the exact text to replace into old_string (without the line-number prefix).`)
}

/**
 * Applique UNE édition au texte d'origine (fins de ligne d'origine conservées hors zone éditée ;
 * le texte inséré prend la fin de ligne `eol`). Lève les erreurs destinées au modèle.
 * @returns {{ text: string, replacements: number, strategy: string, stripped: boolean, note: string|null }}
 */
function applyEdit(orig, edit, { eol = detectEol(orig) || '\n', afterPrevious = false } = {}) {
  const oldLF = toLF(edit.old_string)
  const newLF = toLF(edit.new_string)
  const { lf, toOrig } = lfView(orig)
  const m = locate(lf, oldLF, newLF)
  if (m.error) throw m.error
  if (!m.ranges.length) throw notFoundError(lf, m.base, { afterPrevious })
  if (m.ranges.length > 1 && !edit.replace_all) throw multipleMatchesError(lf, m.ranges, m.strategy)
  const pieces = []
  let cursor = 0
  for (const r of m.ranges) {
    const start = toOrig(r.start)
    pieces.push(orig.slice(cursor, start))
    let text = r.text ?? (m.quoteStyle ? matchQuoteStyle(lf.slice(r.start, r.end), m.newText) : m.newText)
    if (r.dropTrailingNewline && text.endsWith('\n')) text = text.slice(0, -1)
    pieces.push(withEol(text, eol))
    cursor = toOrig(r.end)
  }
  pieces.push(orig.slice(cursor))
  const text = pieces.join('')
  if (text === orig) {
    throw new Error(m.strategy === 'exact' ? NO_CHANGES_ERROR : `No changes to make: the text that old_string matched (after ${STRATEGY_DESC[m.strategy] || 'normalization'}) is already identical to new_string.`)
  }
  return { text, replacements: m.ranges.length, strategy: m.strategy, stripped: m.stripped, note: m.note || null }
}

const EDIT_ALIASES = {
  old_str: 'old_string', oldText: 'old_string', old_text: 'old_string', oldString: 'old_string', search: 'old_string', find: 'old_string',
  new_str: 'new_string', newText: 'new_string', new_text: 'new_string', newString: 'new_string', replace: 'new_string', replacement: 'new_string',
  replaceAll: 'replace_all',
}

/** Élément d'édition normalisé (alias imbriqués de la liste `edits` d'Edit inclus). */
function normalizeEdit(raw, prefix = '') {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw new Error(`${prefix}each edit must be an object with old_string and new_string.`)
  const e = {}
  for (const [key, value] of Object.entries(raw)) {
    const canonical = EDIT_ALIASES[key] || key
    if (canonical === key || !(canonical in raw)) e[canonical] = value
  }
  if (typeof e.old_string !== 'string') throw new Error(`${prefix}old_string is required and must be a string.`)
  if (typeof e.new_string !== 'string') throw new Error(`${prefix}new_string is required and must be a string (use an empty string to delete text).`)
  return { old_string: e.old_string, new_string: e.new_string, replace_all: e.replace_all === true || e.replace_all === 'true' }
}

/**
 * Applique des éditions séquentielles à un contenu, tout ou rien (fonction pure).
 * Erreurs préfixées « Edit #i: » quand il y a plusieurs éditions (ou `numbered: true`).
 * @returns {{ content: string, replacements: number, strategies: string[], stripped: boolean, notes: Array<{index:number,text:string}> }}
 */
function applyEdits(content, edits, { eol, numbered = edits.length > 1 } = {}) {
  const lineEnd = eol || detectEol(content) || '\n'
  let text = content
  let replacements = 0
  let stripped = false
  const strategies = []
  const notes = []
  edits.forEach((raw, i) => {
    const prefix = numbered ? `Edit #${i + 1}: ` : ''
    const edit = normalizeEdit(raw, prefix)
    if (edit.old_string === edit.new_string) throw new Error(prefix + NO_CHANGES_ERROR)
    if (edit.old_string === '') {
      if (i === 0 && !text.trim()) {
        text = withEol(toLF(edit.new_string), lineEnd)
        replacements++
        strategies.push('exact')
        return
      }
      throw new Error(prefix + (i === 0
        ? 'Cannot create new file - file already exists. To modify it, put the exact text to replace in old_string.'
        : 'old_string must not be empty (only the first edit may use an empty old_string, to create a new file).'))
    }
    try {
      const r = applyEdit(text, edit, { eol: lineEnd, afterPrevious: numbered && i > 0 })
      text = r.text
      replacements += r.replacements
      stripped = stripped || r.stripped
      strategies.push(r.strategy)
      if (r.note) notes.push({ index: i + 1, text: r.note })
    } catch (err) {
      throw new Error(prefix + err.message)
    }
  })
  return { content: text, replacements, strategies, stripped, notes }
}

// ---------------------------------------------------------------------------------------
// Préparation et écriture communes (Write, Edit, NotebookEdit)

/**
 * Charge un fichier à modifier : binaire refusé, lecture préalable exigée.
 * `creating` (old_string vide) : fichier absent → création ; existant vide → rempli sans
 * lecture préalable (comme Claude Code) ; existant non vide → refus explicite.
 */
function loadEditable(abs, raw, ctx, { creating = false, prefix = '' } = {}) {
  const st = statOrNull(abs)
  if (!st) {
    if (creating) return { exists: false, text: '', encoding: 'utf8', bom: false, hash: null }
    throw missingFileError(abs, raw, ctx, { edit: true })
  }
  if (st.isDirectory()) throw new Error(`${abs} is a directory, not a file. List it with the shell (ls or Get-ChildItem) to find the file to edit inside it.`)
  if (!st.isFile()) throw new Error(`${abs} is not a regular file.`)
  if (st.size > MAX_EDIT_BYTES) throw new Error(`File is too large to edit with this tool (${mb(st.size)} MB, maximum ${MAX_EDIT_BYTES / 1024 / 1024} MB): ${abs}.`)
  let buffer
  try { buffer = fs.readFileSync(abs) } catch (err) { throw fsError(err, abs, 'read') }
  if (isBinary(buffer)) throw new Error(`Cannot edit binary file: ${abs}.`)
  const decoded = decodeText(buffer)
  if (creating) {
    if (decoded.text.trim()) {
      throw new Error(`${prefix}Cannot create new file - file already exists. To modify it, Read it and put the exact text to replace in old_string.`)
    }
  } else {
    fileStateOf(ctx).assertWritable(abs)
  }
  return { exists: true, text: decoded.text, encoding: decoded.encoding, bom: decoded.bom, hash: sha1(buffer) }
}

function diffPreview(abs, ctx, isNew, before, after) {
  return { type: 'diff', path: abs, displayPath: displayPath(abs, ctx.root), isNew, diff: computeDiff(before, after) }
}

/**
 * Écrit le résultat préparé : vérifie que le fichier n'a pas bougé depuis l'aperçu (la demande
 * de permission a pu durer), crée le point de restauration AVANT d'écrire, puis mémorise l'état.
 * @returns {Promise<string|null>} note UI éventuelle du point de restauration
 */
async function commit(state, ctx) {
  abortIfNeeded(ctx)
  const { abs, existed, beforeHash, buffer } = state
  const st = statOrNull(abs)
  if (existed) {
    if (!st || !st.isFile() || sha1File(abs) !== beforeHash) throw new Error(MODIFIED_ERROR)
  } else if (st) {
    throw new Error(st.isDirectory() ? `${abs} is a directory, not a file.` : NOT_READ_ERROR)
  }
  const fileState = fileStateOf(ctx)
  let snap
  try {
    snap = await fileState.snapshot(abs, ctx.turnMessageId)
  } catch (err) {
    // Sans point de restauration, pas d'écriture : le rewind doit toujours pouvoir revenir.
    throw new Error(`Cannot save the restore point of ${abs} (${err.message}), so the file was not modified. Try again.`)
  }
  // Dossiers absents créés pour le fichier : comptés, comme lui, parmi les créations de la session.
  const madeDirs = []
  for (let d = path.dirname(abs); !existed && !statOrNull(d); d = path.dirname(d)) {
    madeDirs.push(d)
    if (path.dirname(d) === d) break
  }
  try {
    fs.mkdirSync(path.dirname(abs), { recursive: true })
    writeInPlace(abs, buffer, existed)
  } catch (err) {
    throw fsError(err, abs, 'write')
  }
  fileState.recordWrite(abs, buffer)
  // Fichier créé par la session (n° 66) : sa suppression dans un tour d'orchestrateur n'est pas destructrice.
  if (!existed && typeof fileState.recordCreated === 'function') {
    fileState.recordCreated(abs)
    for (const d of madeDirs) fileState.recordCreated(d)
  }
  return (snap && snap.note) || null
}

/**
 * Écrit le fichier. Sous Windows, l'ouverture « w » (CREATE_ALWAYS) échoue en EPERM sur un
 * fichier doté de l'attribut caché : on réécrit alors en place (r+ puis troncature).
 */
function writeInPlace(abs, buffer, existed) {
  try {
    fs.writeFileSync(abs, buffer)
  } catch (err) {
    if (!(existed && process.platform === 'win32' && err.code === 'EPERM')) throw err
    const fd = fs.openSync(abs, 'r+')
    try {
      fs.writeSync(fd, buffer, 0, buffer.length, 0)
      fs.ftruncateSync(fd, buffer.length)
    } finally {
      fs.closeSync(fd)
    }
  }
}

const withNote = (display, note) => (note ? { ...display, checkpointNote: note } : display)

// ---------------------------------------------------------------------------------------
// Write

async function prepareWrite(input, ctx) {
  const abs = resolvePath(input.file_path, ctx)
  const content = typeof input.content === 'string' ? input.content : String(input.content ?? '')
  const st = statOrNull(abs)
  if (st && st.isDirectory()) throw new Error(`${abs} is a directory. Write needs the path of a file inside it (for example ${path.join(abs, 'new-file.txt')}).`)
  let file = { exists: false, text: '', encoding: 'utf8', bom: false, hash: null }
  let after = content
  if (st) {
    if (!st.isFile()) throw new Error(`${abs} is not a regular file.`)
    // Un fichier vide (créé par `touch`…) n'a rien à perdre : pas de lecture préalable exigée
    // (vérifié avant la lecture, puis sur le contenu lu s'il s'est rempli entre-temps).
    const fileState = fileStateOf(ctx)
    if (st.size > 0) fileState.assertWritable(abs)
    let buffer
    try { buffer = fs.readFileSync(abs) } catch (err) { throw fsError(err, abs, 'read') }
    if (st.size === 0 && buffer.length > 0) fileState.assertWritable(abs)
    const decoded = isBinary(buffer) ? { text: '', encoding: 'utf8', bom: false } : decodeText(buffer)
    file = { exists: true, ...decoded, hash: sha1(buffer) }
  }
  // Sortie de Read recollée telle quelle (gouttière comprise) : on écrit le contenu, pas la gouttière.
  const unguttered = stripWriteGutter(content, file.text)
  if (unguttered !== null) after = withEol(unguttered, detectEol(content) || '\n')
  // Fin de ligne dominante et BOM du fichier existant conservés.
  const eol = file.exists && detectEol(file.text)
  if (eol) after = withEol(toLF(after), eol)
  const encoded = encodeText(after, file)
  return {
    preview: diffPreview(abs, ctx, !file.exists, file.text, after),
    state: { tool: 'Write', abs, existed: file.exists, beforeHash: file.hash, before: file.text, after, buffer: encoded.buffer, converted: encoded.converted, stripped: unguttered !== null },
  }
}

/**
 * Contenu de Write qui est une sortie de Read recopiée : toutes les lignes portent la gouttière
 * exacte de Read, numérotée 1, 2, 3… (et le fichier existant n'en contient pas). null sinon.
 */
function stripWriteGutter(content, existing) {
  const lines = toLF(content).split('\n')
  const body = bodyOf(lines)
  if (body.length < 2) return null
  for (let i = 0; i < body.length; i++) {
    const m = /^ *(\d+)/.exec(body[i])
    if (!m || Number(m[1]) !== i + 1 || !(READ_PREFIX.test(body[i]) || READ_BARE.test(body[i]))) return null
  }
  if (FILE_GUTTER.test(existing)) return null
  return lines.map((l) => stripGutterLine(l, EXACT_GUTTER)).join('\n')
}

/**
 * Contrôle syntaxique du contenu écrit (voir diagnostics.js) : texte ajouté à la sortie du
 * modèle et diagnostics exposés à l'UI. Borné à 3 s, ne lève jamais.
 */
async function syntaxCheck(output, display, ctx, opts) {
  const diag = await checkAfterWrite({ ...opts, signal: ctx.signal })
  if (!diag) return { output, display }
  return { output: output + diag.output, display: { ...display, diagnostics: diag.diagnostics } }
}

async function executeWrite(input, ctx, prepared) {
  const state = prepared && prepared.state && prepared.state.tool === 'Write' ? prepared.state : (await prepareWrite(input, ctx)).state
  const preview = (prepared && prepared.preview) || diffPreview(state.abs, ctx, !state.existed, state.before, state.after)
  const note = await commit(state, ctx)
  let output = state.existed ? `The file ${state.abs} has been overwritten successfully.` : `File created successfully at: ${state.abs}`
  // Fichier existant réécrit en entier pour quelques lignes : le modèle aurait dû utiliser Edit
  // (Write renvoie tout le fichier et perd ce qu'il n'a pas recopié). Rappel au point de décision,
  // pour un petit modèle seulement (utils/modelSize).
  if (state.existed && preview.diff && ctx?.promptProfile !== 'large') {
    const total = splitLines(state.before).length
    const changed = Math.max(preview.diff.added || 0, preview.diff.removed || 0)
    if (total >= 20 && changed > 0 && changed <= total * 0.3) {
      output += `\n\nNote: you rewrote the whole file (${total} lines) to change ${changed} line(s). For changes to an existing file, use Edit (one change, or several with edits): it keeps the rest of the file intact.`
    }
  }
  if (state.stripped) output += '\n\nNote: every line of content started with the line-number prefix of the Read output; the prefixes were removed before writing. Never include them in the content.'
  if (state.converted) output += `\n\n${conversionNote}`
  const display = withNote({ path: state.abs, displayPath: displayPath(state.abs, ctx.root), isNew: !state.existed, diff: preview.diff, lines: splitLines(state.after).length }, note)
  return syntaxCheck(output, display, ctx, { path: state.abs, text: state.after, before: state.existed ? state.before : null })
}

// ---------------------------------------------------------------------------------------
// Edit (une modification, ou une liste `edits` appliquée dans l'ordre, tout ou rien)

const STRATEGY_NOTES = {
  'line-numbers': 'Note: the line-number prefixes of the Read output were removed from old_string/new_string before editing. Never include them in old_string or new_string.',
  quotes: 'Note: old_string matched after normalizing curly and straight quotes; the new text follows the quote style of the file.',
  whitespace: 'Note: old_string matched after ignoring trailing whitespace differences.',
}

// Libellés français des correspondances tolérantes (display.strategyLabel, pour l'UI).
const STRATEGY_LABELS = {
  'line-numbers': 'numéros de ligne retirés',
  quotes: 'guillemets normalisés',
  whitespace: 'espaces de fin ignorés',
  'indentation-flexible': 'indentation normalisée',
  'line-trimmed': 'espaces de début et de fin de ligne ignorés',
  'block-anchor': 'bloc reconnu par ses lignes de début et de fin',
  'whitespace-normalized': 'espaces normalisés',
  'escape-normalized': 'échappements en trop retirés',
  'trimmed-boundary': 'espaces aux extrémités ignorés',
  'context-aware': 'bloc reconnu par son contexte',
}

async function planEdits(tool, rawPath, rawEdits, ctx, { multi = false } = {}) {
  const abs = resolvePath(rawPath, ctx)
  if (!Array.isArray(rawEdits) || !rawEdits.length) throw new Error('edits must be a non-empty array of { old_string, new_string, replace_all? } objects.')
  if (path.extname(abs).toLowerCase() === '.ipynb') throw new Error('File is a Jupyter Notebook. Use the NotebookEdit tool to edit this file.')
  const edits = rawEdits.map((e, i) => normalizeEdit(e, multi ? `Edit #${i + 1}: ` : ''))
  edits.forEach((e, i) => {
    if (e.old_string === e.new_string) throw new Error((multi ? `Edit #${i + 1}: ` : '') + NO_CHANGES_ERROR)
  })
  const creating = edits[0].old_string === ''
  const file = loadEditable(abs, rawPath, ctx, { creating, prefix: multi ? 'Edit #1: ' : '' })
  const eol = (file.exists && detectEol(file.text)) || '\n'
  const result = applyEdits(file.text, edits, { eol, numbered: multi })
  const encoded = encodeText(result.content, file)
  const strategy = result.strategies.find((s) => s !== 'exact') || 'exact'
  return {
    preview: diffPreview(abs, ctx, !file.exists, file.text, result.content),
    state: {
      tool,
      multi,
      abs,
      existed: file.exists,
      beforeHash: file.hash,
      before: file.text,
      after: result.content,
      buffer: encoded.buffer,
      converted: encoded.converted,
      replacements: result.replacements,
      edits: edits.length,
      replaceAll: edits.some((e) => e.replace_all),
      strategy,
      strategies: result.strategies,
      stripped: result.stripped,
      notes: result.notes,
    },
  }
}

function editNotes(state) {
  const notes = []
  const seen = new Set(state.strategies)
  if (state.stripped && !seen.has('line-numbers')) seen.add('line-numbers')
  for (const s of seen) if (STRATEGY_NOTES[s]) notes.push(STRATEGY_NOTES[s])
  // Correspondances floues : une note par édition (le modèle doit vérifier l'extrait).
  for (const n of state.notes || []) notes.push(state.multi ? `Note (edit #${n.index}): ${n.text}` : `Note: ${n.text}`)
  if (state.converted) notes.push(conversionNote)
  return notes.length ? `\n\n${notes.join('\n')}` : ''
}

async function executeEdits(tool, input, ctx, prepared, plan) {
  const state = prepared && prepared.state && prepared.state.tool === tool ? prepared.state : (await plan()).state
  const preview = (prepared && prepared.preview) || diffPreview(state.abs, ctx, !state.existed, state.before, state.after)
  const note = await commit(state, ctx)
  let output
  if (!state.existed) output = `File created successfully at: ${state.abs}${state.edits > 1 ? ` (${state.edits} edits applied)` : ''}`
  else if (state.multi) output = `Applied ${state.edits} edit${state.edits > 1 ? 's' : ''} to ${state.abs}:\n${changeSnippet(state.before, state.after)}`
  else if (state.replaceAll && state.replacements > 1) {
    output = `The file ${state.abs} has been updated. All ${state.replacements} occurrences were replaced.`
    // Zones seulement ressemblantes : le modèle doit pouvoir vérifier chacune.
    if (state.notes && state.notes.length) output += ` Here's the result of running \`cat -n\` on snippets of the edited file:\n${changeSnippet(state.before, state.after)}`
  } else output = `The file ${state.abs} has been updated. Here's the result of running \`cat -n\` on a snippet of the edited file:\n${changeSnippet(state.before, state.after)}`
  output += editNotes(state)
  const display = { path: state.abs, displayPath: displayPath(state.abs, ctx.root), isNew: !state.existed, diff: preview.diff, replacements: state.replacements, strategy: state.strategy }
  if (state.strategy !== 'exact' && STRATEGY_LABELS[state.strategy]) display.strategyLabel = STRATEGY_LABELS[state.strategy]
  if (state.multi) display.edits = state.edits
  return syntaxCheck(output, withNote(display, note), ctx, { path: state.abs, text: state.after, before: state.existed ? state.before : null })
}

function editsOf(input) {
  let edits = input.edits
  // Certains modèles envoient le tableau sérialisé en chaîne JSON.
  if (typeof edits === 'string') {
    try { edits = JSON.parse(edits) } catch { /* laissé tel quel : erreur explicite plus bas */ }
  }
  if (edits && !Array.isArray(edits) && typeof edits === 'object') edits = [edits]
  return edits
}

/**
 * Modifications demandées à Edit : old_string/new_string (une modification), la liste `edits`
 * (plusieurs, ancien MultiEdit), ou les deux (la modification simple d'abord). multi : liste.
 */
function editRequest(input) {
  const hasSingle = input.old_string !== undefined || input.new_string !== undefined
  const single = hasSingle ? [{ old_string: input.old_string, new_string: input.new_string, replace_all: input.replace_all }] : []
  if (input.edits === undefined) {
    if (!hasSingle) throw new Error('Edit needs old_string and new_string (one change), or edits: [{ old_string, new_string, replace_all? }, …] (several changes to the same file).')
    if (input.old_string === undefined) throw new Error('old_string is missing: pass the exact text to replace (empty string to create a new file).')
    if (input.new_string === undefined) throw new Error('new_string is missing: pass the text that replaces old_string.')
    return { edits: single, multi: false }
  }
  const list = editsOf(input)
  if (!Array.isArray(list) || !list.length) throw new Error('edits must be a non-empty array of { old_string, new_string, replace_all? } objects.')
  return { edits: [...single, ...list], multi: true }
}

// ---------------------------------------------------------------------------------------
// NotebookEdit

function notebookFormat(text) {
  const m = /^\{\r?\n([ \t]+)\S/.exec(text)
  return {
    indent: m ? m[1] : text.includes('\n') ? 1 : 0,
    finalNewline: /\n$/.test(text),
    eol: detectEol(text) || '\n',
  }
}

function serializeNotebook(nb, format) {
  let text = format.indent ? JSON.stringify(nb, null, format.indent) : JSON.stringify(nb)
  if (format.finalNewline) text += '\n'
  return withEol(text, format.eol)
}

/** Source au format nbformat : liste de lignes conservant leur '\n' (ou chaîne si le fichier l'utilise). */
function toSource(text, asList) {
  const lf = toLF(text)
  return asList ? lf.match(/[^\n]*\n|[^\n]+$/g) || [] : lf
}

function findCell(cells, cellId, abs) {
  if (cellId === undefined || cellId === null || cellId === '') return -1
  const id = String(cellId).trim()
  const exact = cells.findIndex((c) => c && c.id === id)
  if (exact !== -1) return exact
  const m = /^(?:cell[-_ ]?)?(\d+)$/i.exec(id)
  if (m) {
    const index = Number(m[1])
    if (index > cells.length) {
      throw new Error(`Cell index ${index} is out of range: the notebook has ${cells.length} cells (cell-0 to cell-${Math.max(0, cells.length - 1)}).`)
    }
    return index
  }
  const ids = cells.slice(0, 30).map((c, i) => cellLabel(c, i))
  throw new Error(`Cell "${id}" not found in ${abs}. Available cell ids: ${ids.join(', ')}${cells.length > 30 ? ', …' : ''}. Read the notebook to see them.`)
}

function newCellId(cells) {
  const used = new Set(cells.map((c) => c && c.id))
  let id
  do id = crypto.randomBytes(4).toString('hex')
  while (used.has(id))
  return id
}

function makeCell(nb, type, source, asList) {
  const usesIds = nb.nbformat > 4 || (nb.nbformat === 4 && nb.nbformat_minor >= 5) || nb.cells.some((c) => c && typeof c.id === 'string')
  const id = usesIds ? newCellId(nb.cells) : undefined
  // Clés dans l'ordre alphabétique, comme les écrit Jupyter.
  if (type === 'code') {
    return { cell_type: 'code', execution_count: null, ...(id ? { id } : {}), metadata: {}, outputs: [], source: toSource(source, asList) }
  }
  return { cell_type: type, ...(id ? { id } : {}), metadata: {}, source: toSource(source, asList) }
}

function setCellType(cell, type) {
  if (cell.cell_type === type) return
  cell.cell_type = type
  if (type === 'code') {
    if (!('execution_count' in cell)) cell.execution_count = null
    if (!Array.isArray(cell.outputs)) cell.outputs = []
  } else {
    delete cell.execution_count
    delete cell.outputs
  }
}

async function prepareNotebookEdit(input, ctx) {
  const abs = resolvePath(input.notebook_path, ctx)
  if (path.extname(abs).toLowerCase() !== '.ipynb') {
    throw new Error('File must be a Jupyter notebook (.ipynb file). For editing other file types, use the Edit tool.')
  }
  const file = loadEditable(abs, input.notebook_path, ctx)
  let nb
  try {
    nb = JSON.parse(file.text)
  } catch (err) {
    throw new Error(`Notebook is not valid JSON (${err.message}). Read it, then repair it with Edit or recreate it with Write.`)
  }
  if (!nb || typeof nb !== 'object' || !Array.isArray(nb.cells)) throw new Error('Notebook has no "cells" array. Read it to inspect its structure.')
  const mode = input.edit_mode || 'replace'
  if (!['replace', 'insert', 'delete'].includes(mode)) throw new Error('edit_mode must be "replace", "insert" or "delete".')
  if (input.cell_type !== undefined && input.cell_type !== null && !['code', 'markdown'].includes(input.cell_type)) {
    throw new Error('cell_type must be "code" or "markdown".')
  }
  const format = notebookFormat(file.text)
  const before = renderNotebook(nb, { outputs: false }).text
  const cells = nb.cells
  const asList = cells.length ? cells.some((c) => c && Array.isArray(c.source)) : true
  const source = typeof input.new_source === 'string' ? input.new_source : String(input.new_source ?? '')
  let index = findCell(cells, input.cell_id, abs)
  let effective = mode
  let summary
  let cellId
  let cellType = input.cell_type || null
  let check = null // cellule de code à contrôler après l'écriture
  // Remplacer « la cellule d'après la dernière » = en ajouter une (tolérance Claude Code).
  if (mode === 'replace' && index === cells.length) {
    effective = 'insert'
    index = cells.length - 1
    cellType = cellType || 'code'
  }
  if (effective === 'replace') {
    if (index === -1) throw new Error('cell_id is required when edit_mode is "replace". Read the notebook to see the cell ids.')
    const cell = cells[index]
    cellId = cellLabel(cell, index)
    const previous = sourceText(cell.source)
    cell.source = toSource(source, Array.isArray(cell.source) || cell.source === undefined)
    if (cellType) setCellType(cell, cellType)
    cellType = cell.cell_type
    const hadOutputs = Array.isArray(cell.outputs) && cell.outputs.length > 0
    if (cell.cell_type === 'code') {
      cell.execution_count = null
      cell.outputs = []
      check = { text: toLF(source), before: toLF(previous) }
    }
    summary = `Updated cell ${cellId} in ${abs}.${hadOutputs ? ' Its outputs were cleared.' : ''}`
  } else if (effective === 'insert') {
    if (!cellType) throw new Error('cell_type is required when edit_mode is "insert" (use "code" or "markdown").')
    // « Après cell-N » avec N = nombre de cellules : ajout en fin de notebook.
    if (index === cells.length) index = cells.length - 1
    const at = index + 1
    const cell = makeCell(nb, cellType, source, asList)
    cells.splice(at, 0, cell)
    cellId = cellLabel(cell, at)
    if (cellType === 'code') check = { text: toLF(source), before: null }
    summary = `Inserted a new ${cellType} cell ${cellId} ${index === -1 ? 'at the beginning of the notebook' : `after cell ${cellLabel(cells[index], index)}`} in ${abs}.`
  } else {
    if (index === -1) throw new Error('cell_id is required when edit_mode is "delete".')
    if (index >= cells.length) throw new Error(`Cell index ${index} is out of range: the notebook has ${cells.length} cells.`)
    cellId = cellLabel(cells[index], index)
    cellType = cells[index] && cells[index].cell_type
    cells.splice(index, 1)
    summary = `Deleted cell ${cellId} from ${abs}. The notebook now has ${cells.length} cells.`
  }
  const text = serializeNotebook(nb, format)
  const encoded = encodeText(text, file)
  const meta = nb.metadata || {}
  const language = (meta.language_info && meta.language_info.name) || (meta.kernelspec && meta.kernelspec.language) || 'python'
  return {
    preview: { type: 'diff', path: abs, displayPath: displayPath(abs, ctx.root), isNew: false, diff: computeDiff(before, renderNotebook(nb, { outputs: false }).text) },
    state: {
      tool: 'NotebookEdit', abs, existed: true, beforeHash: file.hash, buffer: encoded.buffer, converted: encoded.converted,
      summary, cellId, cellType, editMode: effective, check: check && { ...check, cell: cellId, language },
    },
  }
}

async function executeNotebookEdit(input, ctx, prepared) {
  const p = prepared && prepared.state && prepared.state.tool === 'NotebookEdit' ? prepared : await prepareNotebookEdit(input, ctx)
  const { state } = p
  const note = await commit(state, ctx)
  const output = state.summary + (state.converted ? `\n\n${conversionNote}` : '')
  const display = withNote({ path: state.abs, displayPath: displayPath(state.abs, ctx.root), diff: p.preview.diff, cellId: state.cellId, editMode: state.editMode, cellType: state.cellType }, note)
  // Cellule de code d'un notebook Python : sa source est contrôlée (lignes numérotées dans la cellule).
  if (!state.check) return { output, display }
  return syntaxCheck(output, display, ctx, { path: state.abs, ...state.check })
}

// ---------------------------------------------------------------------------------------
// Définitions

const pathTarget = (key) => (input, ctx) => ({ path: resolvePath(input[key], ctx) })

const END_KEYS = ['end_line', 'endLine', 'end', 'to_line', 'last_line', 'line_end']
const START_KEYS = ['offset', 'start_line', 'startLine', 'start', 'line', 'from_line', 'line_start']
const LIMIT_KEYS = ['limit', 'lines', 'max_lines', 'num_lines', 'line_count']
// `view_range: [début, fin]` : éditeur de texte d'Anthropic (fin -1 = jusqu'au bout).
const RANGE_KEYS = ['view_range', 'range', 'line_range', 'lines_range']

/** Plage « 10-20 » / « 10:20 » / [10, 20] → { start, end|null }, sinon null. */
function parseRange(value) {
  if (Array.isArray(value)) {
    const [a, b] = value.map(Number)
    if (value.length !== 2 || !Number.isInteger(a) || !Number.isInteger(b)) return null
    return { start: a, end: b < 0 ? null : b }
  }
  const m = typeof value === 'string' ? /^\s*(\d+)\s*(?:-|–|:|,|\.\.)\s*(\d+)\s*$/.exec(value) : null
  return m ? { start: Number(m[1]), end: Number(m[2]) } : null
}

/**
 * Extrait d'un enregistrement donné autrement que par une chaîne `time` : liste [60, 210], objet
 * { start, end }, ou bornes à part (start_time / end_time, start / end, range), qui désignent
 * des lignes pour un fichier texte : seule l'extension du fichier les distingue.
 */
function normalizeTime(out) {
  const given = (v) => v !== undefined && v !== null && v !== ''
  const join = (a, b) => `${given(a) ? a : 0}-${given(b) ? b : ''}`
  if (Array.isArray(out.time)) out.time = out.time.join('-')
  else if (typeof out.time === 'number') out.time = String(out.time)
  else if (out.time && typeof out.time === 'object') out.time = join(out.time.start ?? out.time.from, out.time.end ?? out.time.to)
  const file = out.file_path ?? out.path ?? out.filePath ?? out.file
  if (given(out.time) || typeof file !== 'string' || !require('../../media').kindOf(path.extname(file.trim()).slice(1).toLowerCase())) return
  const [range, from, to] = [['range', 'view_range'], ['start_time', 'start', 'from'], ['end_time', 'end', 'to']].map((keys) => keys.find((k) => given(out[k])))
  if (!range && !from && !to) return
  const value = out[range]
  out.time = !range ? join(out[from], out[to]) : Array.isArray(value) ? value.join('-') : String(value)
  for (const k of [range, from, to]) delete out[k]
}

/**
 * Hook du registre (appelé sur les clés brutes puis canoniques, donc idempotent) : une
 * fenêtre « start_line/end_line » ou une plage (« 10-20 », view_range) devient offset/limit
 * au lieu d'être ignorée ou refusée ; limit ≤ 0 (« sans limite ») = fenêtre par défaut.
 */
function normalizeReadArgs(args) {
  if (!args || typeof args !== 'object') return args
  const out = { ...args }
  // Pages d'un PDF données en nombre ou en liste (3, [1, 2]) : chaîne « 3 », « 1,2 ».
  if (out.pages !== undefined && out.pages !== null && typeof out.pages !== 'string') {
    out.pages = Array.isArray(out.pages) ? out.pages.join(',') : String(out.pages)
  }
  normalizeTime(out)
  const has = (k) => out[k] !== undefined && out[k] !== null && out[k] !== ''
  for (const k of [...RANGE_KEYS, ...START_KEYS, ...LIMIT_KEYS]) {
    const range = has(k) ? parseRange(out[k]) : null
    if (!range) continue
    for (const key of [...RANGE_KEYS, ...START_KEYS, ...LIMIT_KEYS, ...END_KEYS]) delete out[key]
    out.offset = Math.max(1, range.start)
    if (range.end !== null && range.end >= out.offset) out.limit = range.end - out.offset + 1
    return out
  }
  const endKey = END_KEYS.find(has)
  if (endKey) {
    const end = Number(out[endKey])
    for (const k of END_KEYS) delete out[k]
    const startKey = START_KEYS.find(has)
    const start = Math.max(1, startKey ? Number(out[startKey]) || 1 : 1)
    if (!LIMIT_KEYS.some(has) && Number.isFinite(end) && end >= start) out.limit = Math.floor(end) - Math.floor(start) + 1
  }
  for (const k of LIMIT_KEYS) if (has(k) && Number(out[k]) <= 0) delete out[k]
  return out
}

const Read = {
  name: 'Read',
  label: 'Lecture',
  kind: 'read',
  readOnly: true,
  description: `Reads a file from the local filesystem. You can access any file directly by using this tool.
Assume this tool is able to read all files on the machine. If the user provides a path to a file, assume that path is valid. It is okay to read a file that does not exist; an error will be returned, with similar file names when there are some.

Usage:
- The file_path parameter should be an absolute path (on Windows, e.g. C:\\Users\\name\\project\\src\\app.js). A relative path is resolved against the current working directory.
- By default, it reads up to 2000 lines starting from the beginning of the file.
- Read small files whole (without offset and limit). For a large file, find the lines you need with Grep first, then read a window of a few hundred lines around them with offset and limit.
- Avoid reading a file in many tiny slices (such as 30 lines at a time): read a larger window, or the whole file, instead. Use Grep to find specific content in a large file.
- When you already know which part of the file you need, only read that part. This can be important for larger files.
- Any lines longer than 2000 characters will be truncated.
- Results are returned using cat -n format, with line numbers starting at 1: each line is prefixed by spaces + the line number + a tab. This prefix is NOT part of the file: never copy it into old_string or new_string of Edit.
- The size of one result is limited (fewer than 2000 lines are shown when lines are long). When the file has more lines than shown, the result ends with a note giving the offset to use to continue reading.
- This tool can read images (PNG, JPG, GIF, WEBP, BMP). When reading an image file the contents are presented visually to you (if the current model supports vision).
- This tool can read PDF files (.pdf) like a PDF viewer: each page comes as its text and as an image of the page (shown to you if the current model supports vision), with blank pages and pages without text pointed out. For a PDF of more than 10 pages, you MUST provide the pages parameter (e.g. pages: "1-5"); at most 20 pages per call. To check a PDF you produced or downloaded, read it with this tool: do not judge it from its bytes or its size.
- This tool can read audio files (MP3, WAV, M4A, AAC, OGG, OPUS, FLAC, WMA) and video files (MP4, M4V, MOV, MKV, WEBM, AVI, WMV): you get the length, a transcript of what is said with its times, and for a video pictures taken at regular intervals. Give the time parameter to read one part (e.g. time: "1:00-3:30"); a shorter part shows more detail. At most 30 minutes per call.
- This tool can read Jupyter notebooks (.ipynb files) and returns all cells with their ids and text outputs.
- This tool reads files, not directories. Given a directory it only lists its direct entries: explore directories with the shell (ls, find or Get-ChildItem).
- You can call multiple tools in a single response. It is always better to speculatively read multiple files as a batch that are potentially useful.
- If you read a file that exists but has empty contents you will receive a system reminder warning in place of file contents.
- You must Read a file before modifying it with Edit, Write or NotebookEdit.
- Do NOT re-read a file you just edited to verify — Edit/Write would have errored if the change failed, and Hector Code tracks file state for you.`,
  inputSchema: {
    type: 'object',
    properties: {
      file_path: { type: 'string', description: 'The absolute path to the file to read (a relative path is resolved against the current working directory)' },
      offset: { type: 'integer', minimum: 0, description: 'The line number to start reading from (1 = first line). Only provide if the file is too large to read at once' },
      limit: { type: 'integer', minimum: 1, description: 'The number of lines to read. Only provide if the file is too large to read at once.' },
      pages: { type: 'string', description: 'Page range for PDF files (e.g. "1-5", "3", "10-20"). Only applicable to PDF files. At most 20 pages per request.' },
      time: { type: 'string', description: 'Part of an audio or video file, in minutes:seconds (e.g. "1:00-3:30", "12:30-", "0:45"). Only applicable to audio and video files.' },
    },
    required: ['file_path'],
    additionalProperties: false,
  },
  aliases: { path: 'file_path', filePath: 'file_path', file: 'file_path', start_line: 'offset', line: 'offset', lines: 'limit', max_lines: 'limit', page: 'pages', page_range: 'pages', time_range: 'time', timestamp: 'time', timestamps: 'time', timecode: 'time', at: 'time' },
  normalize: normalizeReadArgs,
  target: pathTarget('file_path'),
  execute: executeRead,
}

const Write = {
  name: 'Write',
  label: 'Écriture',
  kind: 'edit',
  readOnly: false,
  description: `Writes a file to the local filesystem.

Usage:
- This tool will overwrite the existing file if there is one at the provided path.
- If this is an existing file, you MUST use the Read tool first to read the file's contents. This tool will fail if you did not read the file first, or if the file changed since you read it (Read it again in that case).
- ALWAYS prefer editing existing files with Edit: it only sends the changed parts. Use Write to create new files or for complete rewrites.
- NEVER write new files unless they are needed for the task. NEVER proactively create documentation files (*.md) or README files. Only create documentation files if explicitly requested by the user.
- The file_path parameter should be an absolute path; a relative path is resolved against the current working directory. Missing parent directories are created.
- When overwriting a file, its line endings (CRLF or LF) and encoding (including a UTF-8 BOM) are preserved.
- Never include the line-number prefix of the Read output in content.
- After writing, JSON, JavaScript/TypeScript and Python files are checked for syntax errors: if the result reports one, fix it before continuing.
- Only use emojis if the user explicitly requests it. Avoid writing emojis to files unless asked.`,
  inputSchema: {
    type: 'object',
    properties: {
      file_path: { type: 'string', description: 'The absolute path to the file to write (a relative path is resolved against the current working directory)' },
      content: { type: 'string', description: 'The content to write to the file' },
    },
    required: ['file_path', 'content'],
    additionalProperties: false,
  },
  aliases: { path: 'file_path', filePath: 'file_path', text: 'content', contents: 'content', file_text: 'content', data: 'content' },
  target: pathTarget('file_path'),
  prepare: prepareWrite,
  execute: executeWrite,
}

const Edit = {
  name: 'Edit',
  label: 'Modification',
  kind: 'edit',
  readOnly: false,
  description: `Performs exact string replacements in files.

Usage:
- You must use your Read tool at least once in the conversation before editing. This tool will error if you attempt an edit without reading the file, or if the file changed since you read it (Read it again in that case).
- When editing text from Read tool output, ensure you preserve the exact indentation (tabs/spaces) as it appears AFTER the line number prefix. The line number prefix format is: spaces + line number + tab. Everything after that tab is the actual file content to match. The prefix is not part of the file: never copy any part of it into old_string or new_string.
- Before calling Edit with a multi-line old_string, compare it with new_string: every line you omit from new_string is deleted.
- ALWAYS prefer editing existing files in the codebase. NEVER write new files unless the task needs them.
- Only use emojis if the user explicitly requests it. Avoid adding emojis to files unless asked.
- The edit will FAIL if old_string is not unique in the file. Either provide a larger string with more surrounding context to make it unique or use replace_all to change every instance of old_string.
- Use replace_all for replacing and renaming strings across the file. This parameter is useful if you want to rename a variable for instance.
- If old_string does not match exactly, the tool tries tolerant matching (indentation, whitespace, extra escaping) and says so in the result: then check the returned snippet.
- If old_string is not found, the error shows the most similar region of the file with its line numbers: copy the exact text from there (without the prefix) and try again.
- To make several changes to the same file in one call, pass edits: [{ old_string, new_string, replace_all? }, …] instead of old_string/new_string. They are applied in order, each on the result of the previous one, and none is applied if one fails (the error names it: "Edit #2: …").
- To create a new file, pass an empty old_string and the whole content as new_string (or use Write).
- After the edit, JSON, JavaScript/TypeScript and Python files are checked for syntax errors: if the result reports one, fix it before continuing.
- The file_path parameter should be an absolute path; a relative path is resolved against the current working directory. Line endings (CRLF or LF) are handled automatically.`,
  inputSchema: {
    type: 'object',
    properties: {
      file_path: { type: 'string', description: 'The absolute path to the file to modify' },
      old_string: { type: 'string', description: 'The text to replace (exact file content, without the line-number prefix of Read)' },
      new_string: { type: 'string', description: 'The text to replace it with (must be different from old_string)' },
      replace_all: { type: 'boolean', default: false, description: 'Replace all occurrences of old_string (default false)' },
      edits: {
        type: 'array',
        minItems: 1,
        description: 'Several changes to this file, applied in order (instead of old_string/new_string)',
        // Pas de `required` ici : les alias imbriqués (old_str…) sont normalisés par l'outil.
        items: {
          type: 'object',
          properties: {
            old_string: { type: 'string', description: 'The text to replace' },
            new_string: { type: 'string', description: 'The text to replace it with' },
            replace_all: { type: 'boolean', default: false, description: 'Replace all occurrences of old_string (default false).' },
          },
        },
      },
    },
    // old_string/new_string ou edits : vérifié par l'outil (editRequest), message explicite.
    required: ['file_path'],
    additionalProperties: false,
  },
  aliases: {
    path: 'file_path', filePath: 'file_path', changes: 'edits',
    old_str: 'old_string', oldText: 'old_string', old_text: 'old_string', search: 'old_string', find: 'old_string',
    new_str: 'new_string', newText: 'new_string', new_text: 'new_string', replace: 'new_string', replacement: 'new_string',
    replaceAll: 'replace_all',
  },
  target: pathTarget('file_path'),
  prepare: (input, ctx) => {
    const { edits, multi } = editRequest(input)
    return planEdits('Edit', input.file_path, edits, ctx, { multi })
  },
  execute: (input, ctx, prepared) => executeEdits('Edit', input, ctx, prepared, () => Edit.prepare(input, ctx)),
}

const NotebookEdit = {
  name: 'NotebookEdit',
  label: 'Modification de notebook',
  kind: 'edit',
  readOnly: false,
  description: `Completely replaces the contents of a specific cell in a Jupyter notebook (.ipynb file) with new source. Jupyter notebooks are interactive documents that combine code, text, and visualizations, commonly used for data analysis and scientific computing.
- Read the notebook first: Read shows every cell with its id. This tool fails if the notebook was not read, or changed since it was read.
- The notebook_path parameter should be an absolute path; a relative path is resolved against the current working directory.
- cell_id is the id shown by Read (e.g. "a1b2c3d4"); "cell-N" (0-based index) is also accepted.
- Use edit_mode=insert to add a new cell after the cell with the given cell_id (or at the beginning if cell_id is omitted); cell_type is required for inserts.
- Use edit_mode=delete to delete the cell with the given cell_id (pass an empty new_source).
- Replacing a code cell clears its outputs. The notebook's JSON formatting is preserved.`,
  inputSchema: {
    type: 'object',
    properties: {
      notebook_path: { type: 'string', description: 'The absolute path to the Jupyter notebook file to edit' },
      cell_id: { type: 'string', description: 'The ID of the cell to edit (or "cell-N" for the 0-based index N). When inserting a new cell, the new cell will be inserted after the cell with this ID, or at the beginning if not specified.' },
      new_source: { type: 'string', description: 'The new source for the cell' },
      cell_type: { type: 'string', enum: ['code', 'markdown'], description: 'The type of the cell (code or markdown). If not specified, it defaults to the current cell type. If using edit_mode=insert, this is required.' },
      edit_mode: { type: 'string', enum: ['replace', 'insert', 'delete'], description: 'The type of edit to make (replace, insert, delete). Defaults to replace.' },
    },
    required: ['notebook_path', 'new_source'],
    additionalProperties: false,
  },
  aliases: { path: 'notebook_path', file_path: 'notebook_path', filePath: 'notebook_path', source: 'new_source', cell_number: 'cell_id', cellId: 'cell_id', mode: 'edit_mode' },
  // Une suppression sans new_source (paramètre requis mais sans objet) reste valide.
  normalize: (args) => {
    if (!args || typeof args !== 'object') return args
    const mode = args.edit_mode ?? args.mode
    return mode === 'delete' && args.new_source === undefined && args.source === undefined ? { ...args, new_source: '' } : args
  },
  target: pathTarget('notebook_path'),
  prepare: prepareNotebookEdit,
  execute: executeNotebookEdit,
}

// Versions « gros modèle » des descriptions (utils/modelSize : cloud, ou local de 70B et plus) :
// le texte des descriptions de Claude Code, tel qu'Anthropic l'écrit (décision de l'utilisateur du
// 18 déc. 2026), complété de ce qui est propre à Hector (edits, PDF, correspondance tolérante).
// Les versions petit modèle gardent leurs consignes détaillées.
Read.descriptionLarge = `Reads a file from the local filesystem.

- \`file_path\` must be an absolute path.
- By default, returns up to 2000 lines from the beginning of the file (fewer when lines are long; lines over 2000 characters are truncated). A longer file comes as its first part, with a note giving the offset to continue from.
- When you already know which part of the file you need, only read that part (offset and limit). This can be important for larger files.
- Results are returned using cat -n format, with line numbers starting at 1
- Reads images (PNG, JPG, GIF, WEBP, BMP) and presents them visually. Reads PDFs as the text and an image of each page via the \`pages\` parameter (e.g. "1-5", max 20 pages/request; not needed up to 10 pages). Reads audio and video files (MP3, WAV, M4A, MP4, MOV, MKV, WEBM…) as their length, a timed transcript and, for a video, pictures taken at regular intervals; \`time\` (e.g. "1:00-3:30") reads one part, 30 minutes at most per call. Reads Jupyter notebooks (.ipynb) as cells with outputs.
- Reading a directory lists its direct entries; a missing file returns an error with similar names, and an empty file a system reminder rather than content.
- Do NOT re-read a file you just edited to verify — Edit/Write would have errored if the change failed, and Hector Code tracks file state for you.`
Write.descriptionLarge = `Writes a file to the local filesystem, overwriting if one exists.

When to use: creating a new file, or fully replacing one you've already Read. Overwriting an existing file you haven't Read will fail. For partial changes, use Edit instead.

- \`file_path\` must be an absolute path; missing parent directories are created. An overwritten file keeps its line endings and encoding.
- JSON, JavaScript/TypeScript and Python files are checked for syntax errors after writing.`
Edit.descriptionLarge = `Performs exact string replacement in a file.

- You must Read the file in this conversation before editing, or the call will fail (Read it again if it changed since).
- \`old_string\` must match the file exactly, including indentation, and be unique — the edit fails otherwise. Strip the Read line prefix (line number + tab) before matching.
- \`replace_all: true\` replaces every occurrence instead.
- \`edits: [{ old_string, new_string, replace_all? }, …]\` makes several changes to the file in one call, applied in order; none is applied if one fails.
- An empty \`old_string\`, with the whole content as \`new_string\`, creates a new file.
- When \`old_string\` is not found, the error shows the most similar region with its line numbers; a tolerant match (indentation, whitespace, escaping) is reported in the result. JSON, JavaScript/TypeScript and Python files are checked for syntax errors after the edit.`

module.exports = {
  tools: [Read, Write, Edit, NotebookEdit],
  // Aides réutilisables (tests, autres modules).
  catN,
  applyEdit,
  applyEdits,
  normalizeEdit,
  normalizeReadArgs,
  decodeText,
  encodeText,
  detectEol,
  isBinary,
  renderNotebook,
  similarNames,
  closestRegion,
  locateEdit: locate,
  indentMapper,
  isDisproportionate,
  stripLinePrefixes,
}
