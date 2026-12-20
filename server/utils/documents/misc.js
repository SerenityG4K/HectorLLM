'use strict'

// Autres formats utiles dans un chat : RTF, e-mail (.eml), livre EPUB, carnet Jupyter, page
// HTML, liste du contenu d'une archive ZIP.

const posix = require('node:path').posix
const { readText } = require('./zip')
const { parseXml, findAll, find, attr, textOf } = require('./xml')
const { decodeText } = require('./text')

const htmlToMarkdown = (...args) => require('../code/tools/web').htmlToMarkdown(...args)

// --- RTF -------------------------------------------------------------------------------------

// Destinations sans texte pour le lecteur (tables, images, métadonnées, champs d'instruction).
const RTF_SKIP = new Set(['fonttbl', 'colortbl', 'stylesheet', 'info', 'pict', 'object', 'listtable', 'listoverridetable', 'rsidtbl', 'generator', 'xmlnstbl', 'themedata', 'colorschememapping', 'datastore', 'latentstyles', 'pgdsctbl', 'mmathPr', 'fldinst', 'header', 'headerl', 'headerr', 'headerf', 'footer', 'footerl', 'footerr', 'footerf', 'filetbl', 'revtbl', 'protusertbl', 'bkmkstart', 'bkmkend', 'nonshppict', 'blipuid', 'datafield', 'objdata', 'formfield', 'atnauthor', 'atnid', 'atntime', 'atnref', 'wgrffmtfilter', 'xmlopen', 'xmlclose'])
const RTF_CHARS = { par: '\n', line: '\n', sect: '\n\n', page: '\n\n', tab: '\t', cell: '\t', row: '\n', emdash: '—', endash: '–', bullet: '•', lquote: '‘', rquote: '’', ldblquote: '“', rdblquote: '”', emspace: ' ', enspace: ' ', qmspace: ' ' }
const CODEPAGES = { 874: 'windows-874', 932: 'shift_jis', 936: 'gbk', 949: 'euc-kr', 950: 'big5', 1250: 'windows-1250', 1251: 'windows-1251', 1252: 'windows-1252', 1253: 'windows-1253', 1254: 'windows-1254', 1255: 'windows-1255', 1256: 'windows-1256', 1257: 'windows-1257', 1258: 'windows-1258', 10000: 'macintosh' }

function decoderFor(cp) {
  try { return new TextDecoder(CODEPAGES[cp] || 'windows-1252') } catch { return new TextDecoder('windows-1252') }
}

function rtf(buf) {
  const src = buf.toString('latin1')
  if (!src.startsWith('{\\rtf')) throw new Error('Fichier RTF invalide.')
  let out = ''
  let state = { skip: false, uc: 1 }
  const stack = []
  let decoder = decoderFor(1252)
  let bytes = []
  let pendingSkip = 0
  let ignorable = false
  const flush = () => { if (bytes.length) { if (!state.skip) out += decoder.decode(Buffer.from(bytes)); bytes = [] } }
  const emit = (s) => { if (pendingSkip > 0) { pendingSkip--; return } if (!state.skip) out += s }
  let i = 0
  while (i < src.length) {
    const ch = src[i]
    if (ch === '{') { flush(); stack.push(state); state = { ...state }; i++; continue }
    if (ch === '}') {
      flush()
      const closing = state
      state = stack.pop() || state
      if (closing.footnote && !state.footnote && !state.skip) out += ']'
      i++
      continue
    }
    if (ch === '\r' || ch === '\n') { i++; continue }
    if (ch !== '\\') { flush(); emit(ch); i++; continue }
    const next = src[i + 1]
    if (next === "'") {
      const hex = parseInt(src.slice(i + 2, i + 4), 16)
      i += 4
      if (pendingSkip > 0) { pendingSkip--; continue }
      if (!Number.isNaN(hex)) bytes.push(hex)
      continue
    }
    flush()
    if (next === '\\' || next === '{' || next === '}') { emit(next); i += 2; continue }
    if (next === '~') { emit(' '); i += 2; continue }
    if (next === '_') { emit('-'); i += 2; continue }
    if (next === '-') { i += 2; continue }
    if (next === '*') { ignorable = true; i += 2; continue }
    if (next === '\n' || next === '\r') { emit('\n'); i += 2; continue }
    const m = /^([a-zA-Z]{1,32})(-?\d{1,10})? ?/.exec(src.slice(i + 1, i + 48))
    if (!m) { i += 2; continue }
    i += 1 + m[0].length
    const word = m[1]
    const param = m[2] != null ? Number(m[2]) : null
    if (ignorable) {
      ignorable = false
      // Destination « \* » inconnue : groupe entier ignoré.
      if (!['shppict'].includes(word)) { state.skip = true; continue }
    }
    if (RTF_SKIP.has(word)) { state.skip = true; continue }
    if (word === 'footnote') { if (!state.skip) out += ' [Footnote: '; state.footnote = true; continue }
    if (word === 'ansicpg' && param) { decoder = decoderFor(param); continue }
    if (word === 'uc' && param != null) { state.uc = param; continue }
    if (word === 'u' && param != null) {
      if (!state.skip) out += String.fromCharCode(param < 0 ? param + 65536 : param)
      pendingSkip = state.uc
      continue
    }
    if (RTF_CHARS[word] != null) emit(RTF_CHARS[word])
  }
  flush()
  return { format: 'rtf', text: out.replace(/\[Footnote:\s+/g, '[Footnote: ').replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim() }
}

// --- E-mail ----------------------------------------------------------------------------------

function decodeWords(s) {
  return String(s || '').replace(/=\?([^?]+)\?([bqBQ])\?([^?]*)\?=(\s+(?==\?))?/g, (_m, cs, enc, data) => {
    try {
      const bytes = /b/i.test(enc) ? Buffer.from(data, 'base64') : Buffer.from(data.replace(/_/g, ' ').replace(/=([0-9A-F]{2})/gi, (_x, h) => String.fromCharCode(parseInt(h, 16))), 'latin1')
      return new TextDecoder(cs.toLowerCase()).decode(bytes)
    } catch { return data }
  })
}

function parseHeaders(block) {
  const headers = new Map()
  for (const line of block.replace(/\r?\n[ \t]+/g, ' ').split(/\r?\n/)) {
    const m = /^([!-9;-~]+):\s*(.*)$/.exec(line)
    if (m && !headers.has(m[1].toLowerCase())) headers.set(m[1].toLowerCase(), m[2])
  }
  return headers
}

function param(value, name) {
  const m = new RegExp(`${name}\\*?=(?:"([^"]*)"|([^;\\s]+))`, 'i').exec(value || '')
  return m ? decodeWords(m[1] ?? m[2]) : ''
}

/** Partie MIME (octets latin1) → `{ text, html, attachments }`. */
function mimePart(raw, out) {
  const split = raw.search(/\r?\n\r?\n/)
  const head = split < 0 ? raw : raw.slice(0, split)
  const body = split < 0 ? '' : raw.slice(split).replace(/^\r?\n\r?\n/, '')
  const h = parseHeaders(head)
  const type = (h.get('content-type') || 'text/plain').toLowerCase()
  const disposition = h.get('content-disposition') || ''
  const filename = param(disposition, 'filename') || param(h.get('content-type'), 'name')
  if (type.startsWith('multipart/')) {
    const boundary = param(h.get('content-type'), 'boundary')
    if (!boundary) return
    for (const part of body.split(`--${boundary}`).slice(1)) {
      if (part.startsWith('--')) break
      mimePart(part.replace(/^\r?\n/, ''), out)
    }
    return
  }
  if (/attachment/i.test(disposition) || (filename && !type.startsWith('text/'))) { out.attachments.push(filename || type); return }
  const cte = (h.get('content-transfer-encoding') || '').toLowerCase()
  let bytes
  if (cte === 'base64') bytes = Buffer.from(body.replace(/\s+/g, ''), 'base64')
  else if (cte === 'quoted-printable') bytes = Buffer.from(body.replace(/=\r?\n/g, '').replace(/=([0-9A-F]{2})/gi, (_x, hx) => String.fromCharCode(parseInt(hx, 16))), 'latin1')
  else bytes = Buffer.from(body, 'latin1')
  let text
  try { text = new TextDecoder(param(h.get('content-type'), 'charset') || 'utf-8').decode(bytes) } catch { text = bytes.toString('utf8') }
  if (type.startsWith('text/plain') && !out.text) out.text = text
  else if (type.startsWith('text/html') && !out.html) out.html = text
  else if (type.startsWith('message/rfc822')) mimePart(text, out)
}

function eml(buf) {
  const raw = buf.toString('latin1')
  const split = raw.search(/\r?\n\r?\n/)
  const h = parseHeaders(split < 0 ? raw : raw.slice(0, split))
  const out = { text: '', html: '', attachments: [] }
  mimePart(raw, out)
  const body = out.text || (out.html ? htmlToMarkdown(out.html).markdown : '')
  const head = ['from', 'to', 'cc', 'date', 'subject'].filter((k) => h.get(k)).map((k) => `${k[0].toUpperCase()}${k.slice(1)}: ${decodeWords(h.get(k))}`)
  const tail = out.attachments.length ? `\n\nAttachments (not included): ${out.attachments.join(', ')}` : ''
  return { format: 'eml', text: `${head.join('\n')}\n\n${body.replace(/\r\n?/g, '\n').trim()}${tail}`.trim() }
}

// --- EPUB ------------------------------------------------------------------------------------

function epub(entries) {
  const container = readText(entries, 'META-INF/container.xml')
  const opfPath = container && attr(find(parseXml(container), 'rootfile'), 'full-path')
  const opfXml = opfPath && readText(entries, opfPath)
  if (!opfXml) throw new Error('Livre EPUB invalide (paquet OPF introuvable).')
  const opf = parseXml(opfXml)
  const base = posix.dirname(opfPath)
  const manifest = new Map(findAll(opf, 'item').map((it) => [attr(it, 'id'), { href: attr(it, 'href'), type: attr(it, 'media-type') }]))
  const title = textOf(find(opf, 'dc:title')).trim()
  const author = textOf(find(opf, 'dc:creator')).trim()
  const chapters = []
  for (const ref of findAll(opf, 'itemref')) {
    const item = manifest.get(attr(ref, 'idref'))
    if (!item?.href) continue
    const name = posix.normalize(posix.join(base, decodeURIComponent(item.href)))
    const html = readText(entries, name)
    if (!html) continue
    const md = htmlToMarkdown(html).markdown.trim()
    if (md) chapters.push(md)
  }
  const head = [title && `# ${title}`, author && `By ${author}`].filter(Boolean).join('\n\n')
  return { format: 'epub', text: [head, ...chapters].filter(Boolean).join('\n\n---\n\n'), chapters: chapters.length }
}

// --- Jupyter ---------------------------------------------------------------------------------

function ipynb(buf) {
  const decoded = decodeText(buf)
  let nb
  try { nb = JSON.parse(decoded?.text || '') } catch { throw new Error('Carnet Jupyter invalide (JSON illisible).') }
  const lang = nb?.metadata?.kernelspec?.language || nb?.metadata?.language_info?.name || ''
  const src = (s) => (Array.isArray(s) ? s.join('') : String(s || ''))
  const parts = []
  for (const cell of nb?.cells || []) {
    const text = src(cell.source).trim()
    if (cell.cell_type === 'markdown' || cell.cell_type === 'raw') { if (text) parts.push(text); continue }
    if (cell.cell_type !== 'code') continue
    parts.push(`\`\`\`${lang}\n${text}\n\`\`\``)
    const outputs = []
    for (const o of cell.outputs || []) {
      if (o.output_type === 'stream') outputs.push(src(o.text))
      else if (o.output_type === 'error') outputs.push(`${o.ename}: ${o.evalue}`)
      else if (o.data?.['text/plain']) outputs.push(src(o.data['text/plain']))
      else if (o.data && Object.keys(o.data).some((k) => k.startsWith('image/'))) outputs.push('[Image output]')
    }
    const joined = outputs.join('\n').trim()
    if (joined) parts.push(`Output:\n\`\`\`\n${joined.length > 4000 ? `${joined.slice(0, 4000)}\n[… output truncated …]` : joined}\n\`\`\``)
  }
  return { format: 'ipynb', text: parts.join('\n\n'), cells: (nb?.cells || []).length }
}

// --- HTML ------------------------------------------------------------------------------------

function html(buf) {
  const decoded = decodeText(buf)
  const { title, markdown } = htmlToMarkdown(decoded ? decoded.text : buf.toString('utf8'))
  return { format: 'html', text: [title && !markdown.startsWith('# ') ? `# ${title}` : '', markdown.trim()].filter(Boolean).join('\n\n') }
}

// --- Archive ZIP -----------------------------------------------------------------------------

function zipListing(entries) {
  const list = [...entries.values()]
  const shown = list.slice(0, 1000).map((e) => `${e.name}  (${e.size} bytes)`)
  const more = list.length > shown.length ? `\n[… ${list.length - shown.length} more entries]` : ''
  return { format: 'zip', text: `ZIP archive, ${list.length} file${list.length > 1 ? 's' : ''} (contents not extracted):\n${shown.join('\n')}${more}`, files: list.length }
}

module.exports = { rtf, eml, epub, ipynb, html, zipListing }
