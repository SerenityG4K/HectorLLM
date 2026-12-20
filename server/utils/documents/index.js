'use strict'

// Extraction du texte des fichiers joints au chat. Le client envoie les octets du fichier (il
// peut tourner sur une autre machine que le serveur) ; le serveur en tire un texte lisible par
// le modèle : code et texte (tout jeu de caractères), PDF, Word, Excel, PowerPoint (récents et
// 97-2003), OpenDocument, RTF, EPUB, e-mails (.eml, .msg), carnets Jupyter, HTML, liste d'une
// archive ZIP. Un PDF sans texte (scan) est rendu en images de pages pour un modèle de vision.
//
//   extract(buffer, name) → { format, label, kind, text, pages?, sheets?, slides?, note?, images? }
//     kind : 'text' (fichier texte, code compris), 'document' (format converti), 'image'
//            (image jointe telle quelle), 'binary' (contenu illisible, seul le nom est connu).

const path = require('node:path')
const zip = require('./zip')
const cfb = require('./cfb')
const { decodeText } = require('./text')
const ooxml = require('./ooxml')
const odf = require('./odf')
const legacy = require('./legacy')
const misc = require('./misc')

// Texte extrait conservé au plus (au-delà : coupé, avec une note).
const MAX_TEXT_CHARS = 20 * 1024 * 1024
// PDF sans couche de texte : pages rendues en images (modèle de vision), au plus.
const SCANNED_PAGE_IMAGES = 8
const IMAGE_MAX_SIDE = 1280

// Langage des fichiers de code (bloc de code et libellé).
const CODE = {
  js: 'JavaScript', mjs: 'JavaScript', cjs: 'JavaScript', jsx: 'JavaScript (JSX)', ts: 'TypeScript', tsx: 'TypeScript (TSX)', py: 'Python', pyw: 'Python', rb: 'Ruby', rs: 'Rust', go: 'Go',
  java: 'Java', kt: 'Kotlin', kts: 'Kotlin', scala: 'Scala', swift: 'Swift', c: 'C', h: 'C', cpp: 'C++', cc: 'C++', cxx: 'C++', hpp: 'C++', hh: 'C++', hxx: 'C++', cs: 'C#', fs: 'F#',
  m: 'Objective-C', mm: 'Objective-C++', php: 'PHP', pl: 'Perl', pm: 'Perl', lua: 'Lua', r: 'R', jl: 'Julia', dart: 'Dart', ex: 'Elixir', exs: 'Elixir', erl: 'Erlang', hs: 'Haskell',
  clj: 'Clojure', ml: 'OCaml', zig: 'Zig', nim: 'Nim', v: 'V', sol: 'Solidity', vb: 'Visual Basic', vbs: 'VBScript', bas: 'BASIC', pas: 'Pascal', f90: 'Fortran', asm: 'Assembleur', s: 'Assembleur',
  sh: 'Shell', bash: 'Bash', zsh: 'Zsh', fish: 'Fish', ps1: 'PowerShell', psm1: 'PowerShell', psd1: 'PowerShell', bat: 'Batch', cmd: 'Batch', sql: 'SQL', graphql: 'GraphQL', gql: 'GraphQL',
  css: 'CSS', scss: 'SCSS', sass: 'Sass', less: 'Less', vue: 'Vue', svelte: 'Svelte', astro: 'Astro', glsl: 'GLSL', hlsl: 'HLSL', wgsl: 'WGSL', cmake: 'CMake', mk: 'Makefile', gradle: 'Gradle',
  tf: 'Terraform', hcl: 'HCL', nix: 'Nix', proto: 'Protocol Buffers', tex: 'LaTeX', bib: 'BibTeX', gd: 'GDScript', cu: 'CUDA', ino: 'Arduino',
}
const TEXT = {
  txt: 'Texte', text: 'Texte', log: 'Journal', md: 'Markdown', markdown: 'Markdown', mdx: 'MDX', rst: 'reStructuredText', adoc: 'AsciiDoc', org: 'Org', csv: 'CSV', tsv: 'TSV', json: 'JSON', jsonl: 'JSON Lines',
  ndjson: 'JSON Lines', json5: 'JSON5', yaml: 'YAML', yml: 'YAML', toml: 'TOML', ini: 'INI', cfg: 'Configuration', conf: 'Configuration', env: 'Variables d’environnement', properties: 'Properties',
  xml: 'XML', xsd: 'XML', xsl: 'XSLT', svg: 'SVG', plist: 'Property list', srt: 'Sous-titres', vtt: 'Sous-titres', diff: 'Diff', patch: 'Diff', lock: 'Verrou', gitignore: 'Gitignore', dockerfile: 'Dockerfile',
  ics: 'Calendrier', vcf: 'Contact', reg: 'Registre Windows', tsx: 'TypeScript (TSX)',
}
const FENCE = { js: 'javascript', mjs: 'javascript', cjs: 'javascript', jsx: 'jsx', ts: 'typescript', tsx: 'tsx', py: 'python', rb: 'ruby', rs: 'rust', go: 'go', java: 'java', kt: 'kotlin', cs: 'csharp', cpp: 'cpp', cc: 'cpp', hpp: 'cpp', c: 'c', h: 'c', php: 'php', sh: 'bash', bash: 'bash', ps1: 'powershell', sql: 'sql', css: 'css', scss: 'scss', html: 'html', json: 'json', yaml: 'yaml', yml: 'yaml', toml: 'toml', xml: 'xml', md: 'markdown', swift: 'swift', lua: 'lua', r: 'r', dart: 'dart', vue: 'vue', svelte: 'svelte' }

const LABELS = {
  pdf: 'PDF', docx: 'Word', doc: 'Word 97-2003', xlsx: 'Excel', xls: 'Excel 97-2003', pptx: 'PowerPoint', ppt: 'PowerPoint 97-2003', odt: 'Texte OpenDocument', ods: 'Classeur OpenDocument',
  odp: 'Présentation OpenDocument', odg: 'Dessin OpenDocument', rtf: 'RTF', eml: 'E-mail', msg: 'E-mail Outlook', epub: 'EPUB', ipynb: 'Carnet Jupyter', html: 'Page HTML', zip: 'Archive ZIP',
}
const IMAGE_EXT = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'avif', 'ico', 'tif', 'tiff', 'heic', 'heif'])
const MEDIA = { mp3: 'audio', wav: 'audio', flac: 'audio', ogg: 'audio', m4a: 'audio', aac: 'audio', opus: 'audio', wma: 'audio', mp4: 'vidéo', mkv: 'vidéo', mov: 'vidéo', avi: 'vidéo', webm: 'vidéo', wmv: 'vidéo', m4v: 'vidéo' }

const extOf = (name) => {
  const base = path.basename(String(name || '')).toLowerCase()
  if (base === 'dockerfile' || base === 'makefile' || base === '.gitignore' || base === '.env') return base.replace(/^\./, '')
  return path.extname(base).slice(1)
}

/** Type MIME approximatif (affichage et téléchargement). */
function mimeOf(name) {
  const ext = extOf(name)
  const known = {
    pdf: 'application/pdf', docx: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document', doc: 'application/msword', xlsx: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
    xls: 'application/vnd.ms-excel', pptx: 'application/vnd.openxmlformats-officedocument.presentationml.presentation', ppt: 'application/vnd.ms-powerpoint', odt: 'application/vnd.oasis.opendocument.text',
    ods: 'application/vnd.oasis.opendocument.spreadsheet', odp: 'application/vnd.oasis.opendocument.presentation', rtf: 'application/rtf', epub: 'application/epub+zip', zip: 'application/zip',
    eml: 'message/rfc822', msg: 'application/vnd.ms-outlook', json: 'application/json', html: 'text/html', htm: 'text/html', csv: 'text/csv', md: 'text/markdown', svg: 'image/svg+xml',
    png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', bmp: 'image/bmp',
  }
  if (known[ext]) return known[ext]
  if (CODE[ext] || TEXT[ext]) return 'text/plain'
  if (MEDIA[ext]) return `${MEDIA[ext] === 'audio' ? 'audio' : 'video'}/${ext}`
  return 'application/octet-stream'
}

/** Enveloppe OOXML / OpenDocument / EPUB d'une archive ZIP (d'après son contenu). */
function zipKind(entries, ext) {
  const mimetype = entries.has('mimetype') ? zip.readText(entries, 'mimetype').trim() : ''
  if (mimetype === 'application/epub+zip') return 'epub'
  if (mimetype.startsWith('application/vnd.oasis.opendocument.')) return 'odf'
  if (entries.has('word/document.xml')) return 'docx'
  if (entries.has('xl/workbook.xml')) return 'xlsx'
  if (entries.has('ppt/presentation.xml')) return 'pptx'
  if (entries.has('content.xml') && ['odt', 'ods', 'odp', 'odg', 'ott', 'ots', 'otp'].includes(ext)) return 'odf'
  return 'zip'
}

function cfbKind(c) {
  const names = [...c.streams.keys()].map((k) => k.toLowerCase())
  if (names.includes('worddocument')) return 'doc'
  if (names.includes('workbook') || names.includes('book')) return 'xls'
  if (names.includes('powerpoint document')) return 'ppt'
  if (names.some((n) => n.startsWith('__substg1.0_'))) return 'msg'
  return null
}

async function pdf(buf, name, { signal } = {}) {
  const { readPdf } = require('../code/pdf')
  const textPass = await readPdf(buf, { allPages: true, images: false, signal })
  const pages = textPass.pages
  const text = pages.map((p) => `## Page ${p.n}\n\n${p.text || '(no text on this page)'}`).join('\n\n')
  const chars = pages.reduce((n, p) => n + p.text.length, 0)
  const out = { format: 'pdf', text, pages: textPass.total }
  // Peu de texte par page : PDF scanné ou fait d'images. Les premières pages partent en images.
  if (chars < 40 * Math.max(1, pages.length)) {
    const n = Math.min(SCANNED_PAGE_IMAGES, textPass.total)
    try {
      const rendered = await readPdf(buf, { pages: `1-${n}`, images: true, signal })
      const base = path.basename(name, path.extname(name))
      out.images = rendered.pages.filter((p) => p.image && !p.blank).map((p) => ({ name: `${base} — page ${p.n}.jpg`, type: 'image/jpeg', dataUrl: `data:image/jpeg;base64,${p.image}` }))
      out.note = chars
        ? `This PDF has very little text (it is probably scanned). ${out.images.length ? `Its first ${out.images.length} page${out.images.length > 1 ? 's are' : ' is'} attached as images.` : ''}`
        : `This PDF has no text layer (it is probably scanned). ${out.images.length ? `Its first ${out.images.length} page${out.images.length > 1 ? 's are' : ' is'} attached as images.` : ''}`
      out.note = out.note.trim()
    } catch { /* images facultatives */ }
  }
  return out
}

/** Image d'un format que le client ne prépare pas (TIFF, AVIF, ICO…) : JPEG redimensionné. */
async function image(buf, name) {
  const { loadImage, createCanvas } = require('@napi-rs/canvas')
  const img = await loadImage(buf)
  const k = Math.min(1, IMAGE_MAX_SIDE / Math.max(img.width, img.height))
  const w = Math.max(1, Math.round(img.width * k))
  const h = Math.max(1, Math.round(img.height * k))
  const canvas = createCanvas(w, h)
  const ctx = canvas.getContext('2d')
  ctx.fillStyle = '#ffffff'
  ctx.fillRect(0, 0, w, h)
  ctx.drawImage(img, 0, 0, w, h)
  const data = await canvas.encode('jpeg', 85)
  return { format: 'image', kind: 'image', text: '', images: [{ name: `${path.basename(name, path.extname(name))}.jpg`, type: 'image/jpeg', dataUrl: `data:image/jpeg;base64,${data.toString('base64')}` }] }
}

/** Texte brut (code, Markdown, CSV…). */
function plain(buf, ext) {
  const decoded = decodeText(buf)
  if (!decoded) return null
  return { format: CODE[ext] ? 'code' : 'text', label: CODE[ext] || TEXT[ext] || 'Texte', kind: 'text', text: decoded.text, encoding: decoded.encoding, language: FENCE[ext] || (CODE[ext] ? ext : '') }
}

function binary(ext, note) {
  const media = MEDIA[ext]
  return {
    format: 'binary',
    label: media ? (media === 'audio' ? 'Audio' : 'Vidéo') : ext ? `Fichier .${ext}` : 'Fichier',
    kind: 'binary',
    text: '',
    note: note || (media ? `This is ${media === 'audio' ? 'an audio' : 'a video'} file: its content cannot be read here.` : 'Binary file in a format that cannot be read here: only its name and size are known.'),
  }
}

/**
 * Texte d'un fichier joint. Ne lève pas pour un format inconnu ou illisible : le résultat
 * dit alors ce que le modèle peut en savoir (kind 'binary', note).
 */
async function extract(buf, name, opts = {}) {
  if (!Buffer.isBuffer(buf)) buf = Buffer.from(buf)
  const ext = extOf(name)
  let out
  try {
    out = await convert(buf, name, ext, opts)
  } catch (err) {
    out = { ...binary(ext, `The file could not be read: ${err.message}`), label: LABELS[ext] || binary(ext).label, error: err.message }
  }
  out.label ||= LABELS[out.format] || 'Document'
  out.kind ||= 'document'
  out.mime = mimeOf(name)
  if (out.text && out.text.length > MAX_TEXT_CHARS) {
    out.text = `${out.text.slice(0, MAX_TEXT_CHARS)}\n[… text truncated: the file is too long to keep in full …]`
    out.truncated = true
  }
  return out
}

async function convert(buf, name, ext, opts) {
  const head = buf.subarray(0, 8).toString('latin1')
  if (head.startsWith('%PDF') || (ext === 'pdf' && buf.includes('%PDF'))) return pdf(buf, name, opts)
  if (head.startsWith('{\\rtf')) return misc.rtf(buf)
  if (zip.isZip(buf)) {
    const entries = zip.readZip(buf)
    const kind = zipKind(entries, ext)
    if (kind === 'docx') return ooxml.docx(entries)
    if (kind === 'xlsx') return ooxml.xlsx(entries)
    if (kind === 'pptx') return ooxml.pptx(entries)
    if (kind === 'odf') return odf.fromZip(entries)
    if (kind === 'epub') return misc.epub(entries)
    return misc.zipListing(entries)
  }
  if (cfb.isCfb(buf)) {
    const c = cfb.readCfb(buf)
    const kind = cfbKind(c)
    if (kind === 'doc') return legacy.doc(buf)
    if (kind === 'xls') return legacy.xls(buf)
    if (kind === 'ppt') return legacy.ppt(buf)
    if (kind === 'msg') return legacy.msg(buf)
    return binary(ext, 'OLE compound file of an unknown kind: its content cannot be read here.')
  }
  if (IMAGE_EXT.has(ext) && ext !== 'svg') {
    try { return await image(buf, name) } catch { return binary(ext, 'Image in a format that could not be decoded.') }
  }
  if (MEDIA[ext]) return binary(ext)
  if (ext === 'eml' || ext === 'mht' || ext === 'mhtml') return misc.eml(buf)
  if (ext === 'ipynb') return misc.ipynb(buf)
  if (ext === 'html' || ext === 'htm' || ext === 'xhtml') return misc.html(buf)
  if (['fodt', 'fods', 'fodp', 'fodg'].includes(ext)) {
    const decoded = decodeText(buf)
    if (decoded) return odf.fromXml(decoded.text)
  }
  return plain(buf, ext) || binary(ext)
}

module.exports = { extract, mimeOf, extOf, LABELS, _internal: { decodeText } }
