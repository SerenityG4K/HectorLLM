'use strict'

// Anciens formats binaires Office (97-2003) et messages Outlook, lus dans leur fichier OLE :
//  - Word .doc : table des morceaux (« piece table ») du flux WordDocument, [MS-DOC] ;
//  - Excel .xls : enregistrements BIFF8 du flux Workbook, [MS-XLS] (feuilles en CSV) ;
//  - PowerPoint .ppt : atomes de texte du flux « PowerPoint Document », [MS-PPT] ;
//  - Outlook .msg : propriétés MAPI (objet, expéditeur, destinataires, corps, pièces jointes).

const { readCfb, stream } = require('./cfb')
const { toCsv } = require('./xml')
const { _internal: { serialDate, isDateFormat } } = require('./ooxml')

const cp1252 = new TextDecoder('windows-1252')

// --- Word ------------------------------------------------------------------------------------

/** Texte Word brut → texte lisible (champs, cellules, sauts, caractères spéciaux). */
function cleanWordText(raw) {
  // Champs : \x13 instruction \x14 résultat \x15 → résultat (champs imbriqués compris).
  let out = ''
  const stack = []
  for (const ch of raw) {
    if (ch === '\x13') { stack.push(false); continue }
    if (ch === '\x14') { if (stack.length) stack[stack.length - 1] = true; continue }
    if (ch === '\x15') { stack.pop(); continue }
    if (stack.length && !stack[stack.length - 1]) continue
    out += ch
  }
  return out
    .replace(/\x07\x07/g, '\n')
    .replace(/\x07/g, '\t')
    .replace(/\r/g, '\n')
    .replace(/[\x0b]/g, '\n')
    .replace(/\x0c/g, '\n\n')
    .replace(/\x1e/g, '-')
    .replace(/[\x01\x02\x03\x04\x05\x08\x1f]/g, '')
    .replace(/ /g, ' ')
    .replace(/[ \t]+\n/g, '\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim()
}

function doc(buf) {
  const cfb = readCfb(buf)
  const word = stream(cfb, 'WordDocument')
  if (!word || word.length < 0x200) throw new Error('Document Word invalide (flux WordDocument absent).')
  if (word.readUInt16LE(0) !== 0xa5ec) throw new Error('Document Word invalide (signature).')
  const flags = word.readUInt16LE(0x0a)
  if (flags & 0x0100) throw new Error('Ce document Word est protégé par un mot de passe.')
  const nFib = word.readUInt16LE(0x02)
  if (nFib < 0xc1) throw new Error('Document Word 6/95 trop ancien : enregistrez-le au format .docx.')
  const table = stream(cfb, flags & 0x0200 ? '1Table' : '0Table')
  if (!table) throw new Error('Document Word invalide (flux de table absent).')

  // FIB : FibBase (32 o), csw + fibRgW, cslw + fibRgLw, cbRgFcLcb + fibRgFcLcb.
  let p = 32
  const csw = word.readUInt16LE(p); p += 2 + csw * 2
  const cslw = word.readUInt16LE(p); const rgLw = p + 2; p += 2 + cslw * 4
  const rgFcLcb = p + 2
  const lw = (i) => word.readInt32LE(rgLw + i * 4)
  const ccp = { text: lw(3), ftn: lw(4), hdd: lw(5), atn: lw(7), edn: lw(8), txbx: lw(9), hdrTxbx: lw(10) }
  const fcClx = word.readUInt32LE(rgFcLcb + 33 * 8)
  const lcbClx = word.readUInt32LE(rgFcLcb + 33 * 8 + 4)
  if (!lcbClx || fcClx + lcbClx > table.length) throw new Error('Document Word invalide (table des morceaux absente).')

  // Clx : Prc* (0x01) puis Pcdt (0x02) → PlcPcd.
  let q = fcClx
  while (q < fcClx + lcbClx && table[q] === 0x01) q += 3 + table.readUInt16LE(q + 1)
  if (table[q] !== 0x02) throw new Error('Document Word invalide (Pcdt introuvable).')
  const lcb = table.readUInt32LE(q + 1)
  const plc = q + 5
  const n = Math.floor((lcb - 4) / 12)
  let raw = ''
  for (let i = 0; i < n; i++) {
    const cpStart = table.readUInt32LE(plc + i * 4)
    const cpEnd = table.readUInt32LE(plc + (i + 1) * 4)
    const pcd = plc + (n + 1) * 4 + i * 8
    const fcValue = table.readUInt32LE(pcd + 2)
    const compressed = (fcValue & 0x40000000) !== 0
    const fc = fcValue & 0x3fffffff
    const len = Math.max(0, cpEnd - cpStart)
    raw += compressed
      ? cp1252.decode(word.subarray(fc / 2, fc / 2 + len))
      : word.subarray(fc, fc + len * 2).toString('utf16le')
  }
  // Ordre des sous-documents : texte, notes de bas de page, en-têtes, commentaires, notes de
  // fin, zones de texte, zones de texte des en-têtes.
  let at = 0
  const take = (len) => { const s = raw.slice(at, at + Math.max(0, len)); at += Math.max(0, len); return s }
  const main = take(ccp.text)
  const footnotes = take(ccp.ftn)
  take(ccp.hdd)
  const comments = take(ccp.atn)
  const endnotes = take(ccp.edn)
  const boxes = take(ccp.txbx)
  const parts = [cleanWordText(main)]
  if (cleanWordText(boxes)) parts.push(`## Text boxes\n\n${cleanWordText(boxes)}`)
  if (cleanWordText(footnotes)) parts.push(`## Footnotes\n\n${cleanWordText(footnotes)}`)
  if (cleanWordText(endnotes)) parts.push(`## Endnotes\n\n${cleanWordText(endnotes)}`)
  if (cleanWordText(comments)) parts.push(`## Comments\n\n${cleanWordText(comments)}`)
  return { format: 'doc', text: parts.filter(Boolean).join('\n\n') }
}

// --- PowerPoint ------------------------------------------------------------------------------

const RT = { slide: 0x03ee, notes: 0x03f0, notesAtom: 0x03f1, mainMaster: 0x03f8, slideListWithText: 0x0ff0, slidePersistAtom: 0x03f3, textChars: 0x0fa0, textBytes: 0x0fa8, handout: 0x0fc9, persistDirectory: 0x1772 }

/**
 * Texte d'une présentation 97-2003. L'ordre d'affichage vient de la liste des diapositives
 * (SlideListWithText, instance 0), qui porte aussi le texte des espaces réservés ; le texte des
 * autres zones est dans le conteneur de chaque diapositive, retrouvé par le répertoire des
 * objets persistants ; les notes sont reliées à leur diapositive par son identifiant.
 */
function ppt(buf) {
  const cfb = readCfb(buf)
  const s = stream(cfb, 'PowerPoint Document')
  if (!s) throw new Error('Présentation PowerPoint invalide (flux « PowerPoint Document » absent).')
  if (stream(cfb, 'EncryptedSummary')) throw new Error('Cette présentation est protégée par un mot de passe.')
  const persist = new Map()
  const list = []
  const containers = new Map()
  const textOfAtom = (type, body, stop) => (type === RT.textChars ? s.subarray(body, stop).toString('utf16le') : cp1252.decode(s.subarray(body, stop))).replace(/\r|\x0b/g, '\n').trim()
  const walk = (start, end, ctx) => {
    let p = start
    while (p + 8 <= end) {
      const verInst = s.readUInt16LE(p)
      const type = s.readUInt16LE(p + 2)
      const len = s.readUInt32LE(p + 4)
      const body = p + 8
      const stop = Math.min(end, body + len)
      if ((verInst & 0x0f) === 0x0f) {
        if (type === RT.mainMaster || type === RT.handout) { p = body + len; continue }
        let next = ctx
        if (type === RT.slide || type === RT.notes) {
          next = { kind: type === RT.slide ? 'slide' : 'notes', texts: [], slideIdRef: null }
          containers.set(p, next)
        } else if (type === RT.slideListWithText) next = { kind: 'list', instance: verInst >> 4 }
        walk(body, stop, next)
      } else if (type === RT.persistDirectory) {
        let q = body
        while (q + 4 <= stop) {
          const head = s.readUInt32LE(q)
          const id = head & 0xfffff
          const count = head >>> 20
          for (let k = 0; k < count && q + 8 + k * 4 <= stop; k++) persist.set(id + k, s.readUInt32LE(q + 4 + k * 4))
          q += 4 + count * 4
        }
      } else if (type === RT.slidePersistAtom && ctx.kind === 'list' && ctx.instance === 0) {
        list.push({ persistIdRef: s.readUInt32LE(body), slideId: s.readUInt32LE(body + 12), texts: [] })
      } else if (type === RT.notesAtom && ctx.kind === 'notes') {
        ctx.slideIdRef = s.readUInt32LE(body)
      } else if (type === RT.textChars || type === RT.textBytes) {
        const text = textOfAtom(type, body, stop)
        // « * » : champ (numéro de diapositive, date) d'un espace réservé.
        if (!text || text === '*') { p = body + len; continue }
        if (ctx.kind === 'list' && ctx.instance === 0 && list.length) list[list.length - 1].texts.push(text)
        else if (ctx.kind === 'slide' || ctx.kind === 'notes') ctx.texts.push(text)
      }
      p = body + len
    }
  }
  walk(0, s.length, {})
  const slides = [...containers.values()].filter((c) => c.kind === 'slide')
  const notes = [...containers.values()].filter((c) => c.kind === 'notes' && c.slideIdRef)
  const parts = list.map((entry, i) => {
    const container = containers.get(persist.get(entry.persistIdRef)) || (persist.size ? null : slides[i])
    const lines = [`## Slide ${i + 1}`, ...entry.texts, ...(container?.texts || [])]
    const n = notes.filter((c) => c.slideIdRef === entry.slideId).flatMap((c) => c.texts).filter((t) => !/^\d+$/.test(t))
    if (n.length) lines.push(`Speaker notes:\n${n.join('\n')}`)
    return lines.join('\n\n')
  })
  return { format: 'ppt', text: parts.join('\n\n'), slides: list.length || undefined }
}

// --- Excel -----------------------------------------------------------------------------------

const DATE_IDS = new Set([14, 15, 16, 17, 18, 19, 20, 21, 22, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 45, 46, 47, 50, 51, 52, 53, 54, 55, 56, 57, 58])

/** Lecteur d'enregistrements BIFF8 qui recolle les CONTINUE (0x003C) d'un enregistrement. */
function records(wb) {
  const list = []
  let p = 0
  while (p + 4 <= wb.length) {
    const type = wb.readUInt16LE(p)
    const len = wb.readUInt16LE(p + 2)
    const data = wb.subarray(p + 4, p + 4 + len)
    if (type === 0x003c && list.length) list[list.length - 1].continues.push(data)
    else list.push({ type, offset: p, data, continues: [] })
    p += 4 + len
  }
  return list
}

/**
 * Lecture séquentielle de chaînes Unicode BIFF8 à cheval sur des CONTINUE : au début d'un
 * CONTINUE, au milieu des caractères d'une chaîne, un octet d'options redonne la largeur.
 */
class Reader {
  constructor(rec) { this.parts = [rec.data, ...rec.continues]; this.i = 0; this.p = 0 }
  get buf() { return this.parts[this.i] }
  ensure() { while (this.i < this.parts.length && this.p >= this.buf.length) { this.i++; this.p = 0 } return this.i < this.parts.length }
  u8() { this.ensure(); return this.buf[this.p++] }
  u16() { return this.u8() | (this.u8() << 8) }
  u32() { return (this.u16() | (this.u16() << 16)) >>> 0 }
  skip(n) { while (n > 0 && this.ensure()) { const k = Math.min(n, this.buf.length - this.p); this.p += k; n -= k } }
  chars(cch, high) {
    let out = ''
    while (cch > 0) {
      if (this.p >= (this.buf?.length ?? 0)) {
        if (!this.ensure()) break
        high = (this.u8() & 1) === 1
      }
      const avail = Math.floor((this.buf.length - this.p) / (high ? 2 : 1))
      const k = Math.min(cch, avail)
      if (k <= 0) { this.p = this.buf.length; continue }
      const slice = this.buf.subarray(this.p, this.p + k * (high ? 2 : 1))
      out += high ? slice.toString('utf16le') : cp1252.decode(slice)
      this.p += slice.length
      cch -= k
    }
    return out
  }
  /** XLUnicodeRichExtendedString (SST). */
  richString() {
    const cch = this.u16()
    const flags = this.u8()
    const runs = flags & 0x08 ? this.u16() : 0
    const ext = flags & 0x04 ? this.u32() : 0
    const text = this.chars(cch, (flags & 1) === 1)
    this.skip(runs * 4 + ext)
    return text
  }
}

/** XLUnicodeString d'un tampon (cch sur 2 octets, ou 1 si `short`). */
function unicodeString(buf, at, short = false) {
  const cch = short ? buf[at] : buf.readUInt16LE(at)
  const flags = buf[at + (short ? 1 : 2)]
  const start = at + (short ? 2 : 3)
  return flags & 1 ? buf.subarray(start, start + cch * 2).toString('utf16le') : cp1252.decode(buf.subarray(start, start + cch))
}

function rkValue(rk) {
  let v
  if (rk & 0x02) v = rk >> 2
  else {
    const b = Buffer.alloc(8)
    b.writeUInt32LE(0, 0)
    b.writeUInt32LE((rk & 0xfffffffc) >>> 0, 4)
    v = b.readDoubleLE(0)
  }
  return rk & 0x01 ? v / 100 : v
}

const number = (v) => (Number.isInteger(v) ? String(v) : String(Number(v.toPrecision(15))))

function xls(buf) {
  const cfb = readCfb(buf)
  const wb = stream(cfb, 'Workbook')
  if (!wb) {
    if (stream(cfb, 'Book')) throw new Error('Classeur Excel 5/95 trop ancien : enregistrez-le au format .xlsx.')
    throw new Error('Classeur Excel invalide (flux Workbook absent).')
  }
  const recs = records(wb)
  const sheets = []
  const formats = new Map()
  const xfFormats = []
  const sst = []
  let date1904 = false
  // Globaux du classeur : jusqu'au premier EOF.
  let i = 0
  for (; i < recs.length; i++) {
    const r = recs[i]
    if (r.type === 0x000a) break
    if (r.type === 0x002f) throw new Error('Ce classeur Excel est protégé par un mot de passe.')
    if (r.type === 0x0085) sheets.push({ offset: r.data.readUInt32LE(0), hidden: r.data[4] !== 0, kind: r.data[5], name: unicodeString(r.data, 6, true) })
    else if (r.type === 0x041e) formats.set(r.data.readUInt16LE(0), unicodeString(r.data, 2))
    else if (r.type === 0x00e0) xfFormats.push(r.data.readUInt16LE(2))
    else if (r.type === 0x0022) date1904 = r.data.readUInt16LE(0) === 1
    else if (r.type === 0x00fc) {
      const rd = new Reader(r)
      rd.u32()
      const unique = rd.u32()
      for (let k = 0; k < unique && rd.ensure(); k++) sst.push(rd.richString())
    }
  }
  const isDate = (ixfe) => {
    const id = xfFormats[ixfe]
    return id != null && (DATE_IDS.has(id) || (formats.has(id) && isDateFormat(formats.get(id))))
  }
  const show = (v, ixfe) => (isDate(ixfe) ? serialDate(v, date1904) : number(v))
  const byOffset = new Map(recs.map((r, k) => [r.offset, k]))
  const parts = []
  for (const sh of sheets) {
    if (sh.kind !== 0) continue
    let k = byOffset.get(sh.offset)
    if (k == null) continue
    const rows = []
    const set = (r, c, v) => { (rows[r] ||= [])[c] = v }
    let pendingString = null
    for (k++; k < recs.length; k++) {
      const r = recs[k]
      const d = r.data
      if (r.type === 0x000a) break
      switch (r.type) {
        case 0x00fd: set(d.readUInt16LE(0), d.readUInt16LE(2), sst[d.readUInt32LE(6)] ?? ''); break
        case 0x0204: set(d.readUInt16LE(0), d.readUInt16LE(2), unicodeString(d, 6)); break
        case 0x0203: set(d.readUInt16LE(0), d.readUInt16LE(2), show(d.readDoubleLE(6), d.readUInt16LE(4))); break
        case 0x027e: set(d.readUInt16LE(0), d.readUInt16LE(2), show(rkValue(d.readInt32LE(6)), d.readUInt16LE(4))); break
        case 0x00bd: {
          const row = d.readUInt16LE(0)
          let col = d.readUInt16LE(2)
          for (let p = 4; p + 6 <= d.length - 2; p += 6, col++) set(row, col, show(rkValue(d.readInt32LE(p + 2)), d.readUInt16LE(p)))
          break
        }
        case 0x0205: set(d.readUInt16LE(0), d.readUInt16LE(2), d[7] ? '#ERROR' : d[6] ? 'TRUE' : 'FALSE'); break
        case 0x0006: {
          const row = d.readUInt16LE(0)
          const col = d.readUInt16LE(2)
          if (d.readUInt16LE(12) === 0xffff) {
            const t = d[6]
            if (t === 0) pendingString = { row, col }
            else if (t === 1) set(row, col, d[8] ? 'TRUE' : 'FALSE')
            else if (t === 2) set(row, col, '#ERROR')
            else set(row, col, '')
          } else set(row, col, show(d.readDoubleLE(6), d.readUInt16LE(4)))
          break
        }
        case 0x0207:
          if (pendingString) {
            const rd = new Reader(r)
            const cch = rd.u16()
            set(pendingString.row, pendingString.col, rd.chars(cch, (rd.u8() & 1) === 1))
            pendingString = null
          }
          break
        default:
      }
    }
    const csv = toCsv(Array.from(rows, (x) => Array.from(x || [], (v) => v ?? '')))
    parts.push(`## Sheet: ${sh.name}${sh.hidden ? ' (hidden)' : ''}\n\n${csv ? '```csv\n' + csv + '\n```' : '(empty)'}`)
  }
  return { format: 'xls', text: parts.join('\n\n'), sheets: sheets.filter((s) => s.kind === 0).length }
}

// --- Outlook ---------------------------------------------------------------------------------

function msgProp(cfb, prefix, id) {
  const hex = id.toString(16).toUpperCase().padStart(4, '0')
  const unicode = stream(cfb, `${prefix}__substg1.0_${hex}001F`)
  if (unicode) return unicode.toString('utf16le').replace(/\0+$/, '')
  const ansi = stream(cfb, `${prefix}__substg1.0_${hex}001E`)
  return ansi ? cp1252.decode(ansi).replace(/\0+$/, '') : ''
}

/** Date d'envoi (PR_CLIENT_SUBMIT_TIME) lue dans le flux des propriétés fixes. */
function msgDate(cfb) {
  const props = stream(cfb, '__properties_version1.0')
  if (!props) return ''
  for (let p = 32; p + 16 <= props.length; p += 16) {
    const tag = props.readUInt32LE(p)
    if (tag === 0x00390040 || tag === 0x0e060040) {
      const ft = props.readBigUInt64LE(p + 8)
      const ms = Number(ft / 10000n) - 11644473600000
      const d = new Date(ms)
      if (!Number.isNaN(d.getTime())) return d.toISOString().replace('T', ' ').slice(0, 16) + ' UTC'
    }
  }
  return ''
}

function msg(buf) {
  const cfb = readCfb(buf)
  const subject = msgProp(cfb, '', 0x0037)
  const fromName = msgProp(cfb, '', 0x0c1a)
  const fromAddr = msgProp(cfb, '', 0x0c1f) || msgProp(cfb, '', 0x5d01)
  const to = msgProp(cfb, '', 0x0e04)
  const cc = msgProp(cfb, '', 0x0e03)
  let body = msgProp(cfb, '', 0x1000)
  if (!body) {
    const html = stream(cfb, '__substg1.0_10130102')
    if (html) body = require('../code/tools/web').htmlToMarkdown(html.toString('utf8')).markdown
  }
  const attachments = new Set()
  for (const k of cfb.streams.keys()) {
    const m = /^(__attach_version1\.0_#[0-9A-F]{8})\//i.exec(k)
    if (m) attachments.add(m[1])
  }
  const names = [...attachments].map((a) => msgProp(cfb, `${a}/`, 0x3707) || msgProp(cfb, `${a}/`, 0x3704)).filter(Boolean)
  const head = [
    fromName || fromAddr ? `From: ${fromName}${fromAddr && fromAddr !== fromName ? ` <${fromAddr}>` : ''}` : '',
    to ? `To: ${to}` : '',
    cc ? `Cc: ${cc}` : '',
    msgDate(cfb) ? `Date: ${msgDate(cfb)}` : '',
    subject ? `Subject: ${subject}` : '',
  ].filter(Boolean)
  const tail = names.length ? `\n\nAttachments (not included): ${names.join(', ')}` : ''
  return { format: 'msg', text: `${head.join('\n')}\n\n${String(body || '').replace(/\r\n?/g, '\n').trim()}${tail}`.trim() }
}

module.exports = { doc, ppt, xls, msg, _internal: { cleanWordText, rkValue } }
