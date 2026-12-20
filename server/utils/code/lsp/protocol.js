'use strict'

// Conversions du protocole LSP, sans état :
// - URI file:// ↔ chemins (Windows d'abord : lecteurs « c%3A », UNC, caractères encodés) ;
// - positions : le protocole compte les lignes à partir de 0 et les colonnes en unités
//   UTF-16 (encodage négocié) ; Hector Code affiche lignes et colonnes à partir de 1, en
//   caractères (points de code), comme un éditeur ;
// - genres de symboles, identifiants de langage, nettoyage du Markdown des survols.

const path = require('node:path')

const isWin = process.platform === 'win32'

// ---------------------------------------------------------------------------------------
// URI

/** Segment de chemin encodé comme le fait VS Code (« : » → %3A, espaces, accents…). */
function encodeSegment(s) {
  return encodeURIComponent(s).replace(/[!'()*]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`)
}

/**
 * Chemin absolu → URI file:// au format de VS Code (`file:///c%3A/Users/x/a%20b.ts`) :
 * c'est la forme que tous les serveurs de langage reçoivent de leur client de référence.
 */
function pathToUri(p, { win = isWin } = {}) {
  if (!win) return `file://${path.posix.resolve(String(p)).split('/').map(encodeSegment).join('/')}`
  let abs = path.win32.resolve(String(p)).replace(/\\/g, '/')
  if (abs.startsWith('//')) {
    // UNC : \\serveur\partage\x → file://serveur/partage/x
    const rest = abs.slice(2)
    const slash = rest.indexOf('/')
    const host = slash === -1 ? rest : rest.slice(0, slash)
    const tail = slash === -1 ? '/' : rest.slice(slash)
    return `file://${host.toLowerCase()}${tail.split('/').map(encodeSegment).join('/')}`
  }
  if (/^[A-Za-z]:/.test(abs)) abs = `/${abs[0].toLowerCase()}${abs.slice(1)}`
  return `file://${abs.split('/').map(encodeSegment).join('/')}`
}

/**
 * URI file:// (toutes les formes rencontrées : `file:///C:/x`, `file:///c%3A/x`,
 * `file:/c:/x`, `file://serveur/partage/x`) → chemin absolu du système ; null si ce n'est
 * pas un fichier local (jdt://, untitled:…). Lecteur en majuscule, comme paths.js.
 */
function uriToPath(uri, { win = isWin } = {}) {
  if (typeof uri !== 'string') return null
  const m = /^file:(?:\/\/([^/?#]*))?([^?#]*)/i.exec(uri.trim())
  if (!m) return null
  let host = m[1] || ''
  let p = m[2] || '/'
  const decode = (s) => {
    try { return decodeURIComponent(s) } catch { return s.replace(/%([0-9a-fA-F]{2})/g, (x, h) => String.fromCharCode(parseInt(h, 16))) }
  }
  host = decode(host)
  p = decode(p)
  if (!p.startsWith('/')) p = `/${p}`
  if (win) {
    if (host && host.toLowerCase() !== 'localhost') return path.win32.normalize(`\\\\${host}${p.replace(/\//g, '\\')}`)
    if (/^\/[A-Za-z]:/.test(p)) p = p.slice(1)
    else if (/^\/[A-Za-z]\|/.test(p)) p = `${p[1]}:${p.slice(3)}` // forme ancienne « /c|/x »
    let out = path.win32.normalize(p.replace(/\//g, '\\'))
    if (/^[a-z]:/.test(out)) out = out[0].toUpperCase() + out.slice(1)
    if (out.length > 3) out = out.replace(/\\+$/, '')
    return out
  }
  const out = path.posix.normalize(p)
  return host && host !== 'localhost' ? `//${host}${out}` : out.length > 1 ? out.replace(/\/+$/, '') : out
}

/** Clé de comparaison d'un chemin (insensible à la casse sous Windows). */
function pathKey(p, { win = isWin } = {}) {
  const n = win ? path.win32.normalize(String(p)) : path.posix.normalize(String(p))
  return win ? n.toLowerCase() : n
}

// ---------------------------------------------------------------------------------------
// Texte et positions

/** Lignes au sens du protocole (séparateurs \r\n, \r ou \n). */
function splitLines(text) {
  return String(text).split(/\r\n|\r|\n/)
}

/**
 * Colonne affichée (1 = premier caractère, en points de code) → caractère du protocole
 * (0-based) dans l'encodage négocié ('utf-16' par défaut, 'utf-8' ou 'utf-32').
 * Une colonne au-delà de la fin vise la fin de ligne.
 */
function toServerCharacter(lineText, column, encoding = 'utf-16') {
  let units = 0
  let col = 1
  for (const ch of String(lineText)) {
    if (col >= column) break
    units += encoding === 'utf-8' ? Buffer.byteLength(ch, 'utf8') : encoding === 'utf-32' ? 1 : ch.length
    col++
  }
  return units
}

/** Caractère du protocole (0-based, encodage négocié) → colonne affichée (1-based, en points de code). */
function fromServerCharacter(lineText, character, encoding = 'utf-16') {
  const target = Math.max(0, Number(character) || 0)
  let units = 0
  let col = 1
  for (const ch of String(lineText)) {
    if (units >= target) return col
    units += encoding === 'utf-8' ? Buffer.byteLength(ch, 'utf8') : encoding === 'utf-32' ? 1 : ch.length
    col++
  }
  // Au-delà de la fin de ligne (fin de ligne, ou texte désynchronisé) : on ne dépasse pas d'un caractère.
  return col
}

const IDENT = /[\p{L}\p{N}_$]/u

/** Mot (identifiant) qui couvre l'indice UTF-16 `index` de la ligne, ou null. */
function wordAt(lineText, index) {
  const s = String(lineText)
  if (index < 0 || index >= s.length || !IDENT.test(charAt(s, index))) return null
  let start = index
  while (start > 0 && IDENT.test(charBefore(s, start))) start -= charBefore(s, start).length
  let end = index
  while (end < s.length && IDENT.test(charAt(s, end))) end += charAt(s, end).length
  return { start, end, text: s.slice(start, end) }
}

function charAt(s, i) {
  const cp = s.codePointAt(i)
  return cp === undefined ? '' : String.fromCodePoint(cp)
}

function charBefore(s, i) {
  if (i <= 0) return ''
  const low = s.charCodeAt(i - 1)
  if (low >= 0xdc00 && low <= 0xdfff && i >= 2) {
    const high = s.charCodeAt(i - 2)
    if (high >= 0xd800 && high <= 0xdbff) return s.slice(i - 2, i)
  }
  return s[i - 1]
}

/**
 * Indice UTF-16 d'un identifiant proche de `index` : l'indice lui-même s'il tombe sur un
 * identifiant, sinon le caractère précédent (position juste après un mot, comme le curseur
 * d'un éditeur), sinon le premier identifiant à droite, sinon le plus proche à gauche.
 */
function snapToWord(lineText, index) {
  const s = String(lineText)
  if (wordAt(s, index)) return index
  if (index > 0 && wordAt(s, index - 1)) return wordAt(s, index - 1).start
  for (let i = Math.max(0, index); i < s.length; i++) if (IDENT.test(charAt(s, i))) return i
  for (let i = Math.min(index, s.length); i > 0;) {
    const c = charBefore(s, i)
    i -= c.length
    if (IDENT.test(c)) return wordAt(s, i)?.start ?? i
  }
  return Math.min(Math.max(0, index), s.length)
}

/** Occurrences « mot entier » de `name` dans la ligne (indices UTF-16 de début). */
function findWord(lineText, name) {
  const s = String(lineText)
  const out = []
  if (!name) return out
  let i = s.indexOf(name)
  while (i !== -1) {
    const before = charBefore(s, i)
    const after = charAt(s, i + name.length)
    const boundedLeft = !before || !IDENT.test(before) || !IDENT.test(charAt(name, 0))
    const boundedRight = !after || !IDENT.test(after) || !IDENT.test(charBefore(name, name.length))
    if (boundedLeft && boundedRight) out.push(i)
    i = s.indexOf(name, i + 1)
  }
  return out
}

/** Indice UTF-16 → colonne 1-based en points de code. */
function indexToColumn(lineText, index) {
  return fromServerCharacter(lineText, index, 'utf-16')
}

/** Colonne 1-based en points de code → indice UTF-16. */
function columnToIndex(lineText, column) {
  return toServerCharacter(lineText, column, 'utf-16')
}

// ---------------------------------------------------------------------------------------
// Genres de symboles (SymbolKind) et identifiants de langage

const SYMBOL_KINDS = [
  null, 'file', 'module', 'namespace', 'package', 'class', 'method', 'property', 'field', 'constructor', 'enum',
  'interface', 'function', 'variable', 'constant', 'string', 'number', 'boolean', 'array', 'object', 'key', 'null',
  'enum member', 'struct', 'event', 'operator', 'type parameter',
]

function symbolKindName(kind) {
  return SYMBOL_KINDS[kind] || 'symbol'
}

const LANGUAGE_IDS = {
  '.ts': 'typescript', '.mts': 'typescript', '.cts': 'typescript', '.tsx': 'typescriptreact',
  '.js': 'javascript', '.mjs': 'javascript', '.cjs': 'javascript', '.jsx': 'javascriptreact',
  '.py': 'python', '.pyi': 'python', '.pyw': 'python',
  '.rs': 'rust', '.go': 'go',
  '.c': 'c', '.h': 'c', '.cc': 'cpp', '.cpp': 'cpp', '.cxx': 'cpp', '.c++': 'cpp', '.hh': 'cpp', '.hpp': 'cpp', '.hxx': 'cpp', '.h++': 'cpp',
  '.ipp': 'cpp', '.inl': 'cpp', '.m': 'objective-c', '.mm': 'objective-cpp',
  '.sh': 'shellscript', '.bash': 'shellscript', '.lua': 'lua', '.cs': 'csharp', '.java': 'java',
  '.kt': 'kotlin', '.kts': 'kotlin', '.swift': 'swift', '.dart': 'dart', '.rb': 'ruby', '.php': 'php', '.zig': 'zig',
  '.hs': 'haskell', '.lhs': 'haskell', '.ml': 'ocaml', '.mli': 'ocaml', '.ex': 'elixir', '.exs': 'elixir',
  '.json': 'json', '.jsonc': 'jsonc', '.yaml': 'yaml', '.yml': 'yaml', '.toml': 'toml',
  '.css': 'css', '.scss': 'scss', '.less': 'less', '.html': 'html', '.htm': 'html',
  '.vue': 'vue', '.svelte': 'svelte', '.tf': 'terraform', '.tfvars': 'terraform-vars',
}

function languageIdFor(file, override) {
  if (typeof override === 'string' && override.trim()) return override.trim()
  const ext = path.extname(String(file)).toLowerCase()
  return LANGUAGE_IDS[ext] || ext.slice(1) || 'plaintext'
}

// ---------------------------------------------------------------------------------------
// Survol (hover) : Markdown du serveur → texte lisible

const ENTITIES = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' ', '#39': "'" }

function markdownToText(md) {
  const out = []
  const lines = String(md).replace(/\r\n?/g, '\n').split('\n')
  let fence = null
  for (const raw of lines) {
    const f = /^\s*(```+|~~~+)/.exec(raw)
    if (f) {
      if (!fence) fence = f[1]
      else if (raw.trim().startsWith(fence)) fence = null
      continue
    }
    if (fence) {
      out.push(raw.replace(/\s+$/, ''))
      continue
    }
    let l = raw
    if (/^\s*(?:-{3,}|\*{3,}|_{3,})\s*$/.test(l)) { out.push(''); continue }
    l = l.replace(/<br\s*\/?>/gi, ' ')
      .replace(/<\/?[a-zA-Z][^>]*>/g, '')
      .replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1')
      .replace(/\[([^\]]+)\]\((?:[^()]|\([^)]*\))*\)/g, '$1')
      .replace(/&(amp|lt|gt|quot|apos|nbsp|#39);/g, (_, e) => ENTITIES[e])
      .replace(/\\([\\`*_{}[\]()#+\-.!|<>~])/g, '$1')
      .replace(/^\s{0,3}#{1,6}\s+/, '')
      .replace(/\*\*([^*]+)\*\*/g, '$1')
      .replace(/__([^_]+)__/g, '$1')
      .replace(/(\S)[ \t]{2,}(?=\S)/g, '$1 ')
      .replace(/\s+$/, '')
    out.push(l)
  }
  return out.join('\n').replace(/\n{3,}/g, '\n\n').trim()
}

/** Contenu d'une réponse textDocument/hover (MarkupContent, MarkedString ou liste) → texte. */
function hoverText(contents, max = 4000) {
  const parts = []
  const add = (c) => {
    if (c == null) return
    if (typeof c === 'string') parts.push(markdownToText(c))
    else if (Array.isArray(c)) c.forEach(add)
    else if (typeof c === 'object') {
      if (typeof c.language === 'string' && typeof c.value === 'string') parts.push(c.value.trim())
      else if (c.kind === 'plaintext' && typeof c.value === 'string') parts.push(c.value.trim())
      else if (typeof c.value === 'string') parts.push(markdownToText(c.value))
    }
  }
  add(contents)
  let text = parts.filter(Boolean).join('\n\n').replace(/\n{3,}/g, '\n\n').trim()
  if (text.length > max) text = `${text.slice(0, max - 1)}…`
  return text
}

module.exports = {
  isWin,
  pathToUri,
  uriToPath,
  pathKey,
  splitLines,
  toServerCharacter,
  fromServerCharacter,
  indexToColumn,
  columnToIndex,
  wordAt,
  snapToWord,
  findWord,
  symbolKindName,
  SYMBOL_KINDS,
  languageIdFor,
  LANGUAGE_IDS,
  markdownToText,
  hoverText,
}
