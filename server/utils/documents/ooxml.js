'use strict'

// Documents Office Open XML (Word, Excel, PowerPoint 2007 et suivants) → texte Markdown pour le
// modèle : titres, listes, tableaux, liens, notes de bas de page et commentaires (Word) ;
// feuilles en CSV (Excel) ; diapositives et notes de l'orateur (PowerPoint).

const posix = require('node:path').posix
const { readText } = require('./zip')
const { parseXml, kids, kid, path, find, findAll, attr, textOf, markdownTable, toCsv } = require('./xml')

/** Relations d'une partie : `Map<rId, { target, type, external }>` (cible résolue). */
function relations(entries, part) {
  const relsName = posix.join(posix.dirname(part), '_rels', posix.basename(part) + '.rels')
  const xml = readText(entries, relsName)
  const map = new Map()
  if (!xml) return map
  for (const r of findAll(parseXml(xml), 'Relationship')) {
    const external = attr(r, 'TargetMode') === 'External'
    const raw = attr(r, 'Target') || ''
    const target = external ? raw : raw.startsWith('/') ? raw.slice(1) : posix.normalize(posix.join(posix.dirname(part), raw))
    map.set(attr(r, 'Id'), { target, type: attr(r, 'Type') || '', external })
  }
  return map
}

/** Nombre de pages ou de diapositives annoncé par docProps/app.xml. */
function appStat(entries, name) {
  const xml = readText(entries, 'docProps/app.xml')
  if (!xml) return undefined
  const n = Number(textOf(find(parseXml(xml), name)))
  return Number.isFinite(n) && n > 0 ? n : undefined
}

// --- Word -------------------------------------------------------------------------------------

function wordStyles(entries) {
  const out = new Map()
  const xml = readText(entries, 'word/styles.xml')
  if (!xml) return out
  for (const s of findAll(parseXml(xml), 'w:style')) {
    if (attr(s, 'w:type') !== 'paragraph') continue
    const name = (attr(kid(s, 'w:name'), 'w:val') || '').toLowerCase()
    const outline = attr(path(s, 'w:pPr', 'w:outlineLvl'), 'w:val')
    let level = 0
    const m = /^heading\s*(\d)$/.exec(name)
    if (m) level = Number(m[1])
    else if (name === 'title') level = 1
    else if (outline != null && Number(outline) < 9) level = Number(outline) + 1
    out.set(attr(s, 'w:styleId'), { level, list: name.includes('list bullet') ? 'bullet' : name.includes('list number') ? 'decimal' : null })
  }
  return out
}

/** Format de chaque niveau de liste : `Map<numId, Map<ilvl, 'bullet' | 'decimal' | …>>`. */
function wordNumbering(entries) {
  const out = new Map()
  const xml = readText(entries, 'word/numbering.xml')
  if (!xml) return out
  const root = parseXml(xml)
  const abstract = new Map()
  for (const a of findAll(root, 'w:abstractNum')) {
    const levels = new Map()
    for (const l of kids(a, 'w:lvl')) levels.set(Number(attr(l, 'w:ilvl') || 0), attr(kid(l, 'w:numFmt'), 'w:val') || 'bullet')
    abstract.set(attr(a, 'w:abstractNumId'), levels)
  }
  for (const n of findAll(root, 'w:num')) {
    out.set(attr(n, 'w:numId'), abstract.get(attr(kid(n, 'w:abstractNumId'), 'w:val')) || new Map())
  }
  return out
}

function wordNotes(entries, part, tag) {
  const out = new Map()
  const xml = readText(entries, part)
  if (!xml) return out
  for (const n of findAll(parseXml(xml), tag)) {
    const type = attr(n, 'w:type')
    if (type === 'separator' || type === 'continuationSeparator' || type === 'continuationNotice') continue
    out.set(attr(n, 'w:id'), n)
  }
  return out
}

function docx(entries) {
  const main = 'word/document.xml'
  const xml = readText(entries, main)
  if (xml == null) throw new Error('Document Word invalide (word/document.xml manquant).')
  const styles = wordStyles(entries)
  const numbering = wordNumbering(entries)
  const rels = relations(entries, main)
  const footnotes = wordNotes(entries, 'word/footnotes.xml', 'w:footnote')
  const endnotes = wordNotes(entries, 'word/endnotes.xml', 'w:endnote')
  const counters = new Map()
  const noteRefs = []

  // Texte d'un paragraphe (ou d'une portion) ; les zones de texte des dessins suivent à part.
  const inline = (node, extra) => {
    let out = ''
    for (const c of node.children || []) {
      if (c.type === 'text') continue
      switch (c.name) {
        case 'w:t': out += textOf(c); break
        case 'w:tab': case 'w:ptab': out += '\t'; break
        case 'w:br': case 'w:cr': out += '\n'; break
        case 'w:noBreakHyphen': out += '-'; break
        case 'w:softHyphen': break
        case 'w:del': case 'w:delText': case 'w:instrText': case 'w:rPr': case 'w:pPr': case 'w:fldChar': break
        case 'w:hyperlink': {
          const text = inline(c, extra)
          const rel = rels.get(attr(c, 'r:id'))
          out += rel?.external && text.trim() && /^(https?|mailto):/i.test(rel.target) ? `[${text}](${rel.target})` : text
          break
        }
        case 'w:footnoteReference': case 'w:endnoteReference': {
          const id = attr(c, 'w:id')
          const kind = c.name === 'w:footnoteReference' ? 'footnote' : 'endnote'
          noteRefs.push({ kind, id })
          out += `[^${kind === 'footnote' ? '' : 'e'}${id}]`
          break
        }
        case 'w:drawing': case 'w:pict': case 'w:object': {
          const desc = find(c, 'wp:docPr')
          const label = (attr(desc, 'descr') || attr(desc, 'title') || '').trim()
          if (label) out += `[Image: ${label}]`
          for (const box of findAll(c, 'w:txbxContent')) extra.push(...blocks(box))
          break
        }
        default: out += inline(c, extra)
      }
    }
    return out
  }

  const paragraph = (p) => {
    const pPr = kid(p, 'w:pPr')
    const styleId = attr(path(pPr, 'w:pStyle'), 'w:val')
    const style = styles.get(styleId) || {}
    const outline = attr(path(pPr, 'w:outlineLvl'), 'w:val')
    const level = style.level || (outline != null && Number(outline) < 9 ? Number(outline) + 1 : 0)
    const extra = []
    let text = inline(p, extra).replace(/[ \t]+$/g, '')
    const numPr = path(pPr, 'w:numPr')
    if (text.trim() && level) text = `${'#'.repeat(Math.min(level, 6))} ${text.trim()}`
    else if (text.trim() && (numPr || style.list)) {
      const numId = attr(kid(numPr, 'w:numId'), 'w:val')
      const ilvl = Number(attr(kid(numPr, 'w:ilvl'), 'w:val') || 0)
      const fmt = numId ? numbering.get(numId)?.get(ilvl) : style.list
      if (numId !== '0') {
        const indent = '  '.repeat(ilvl)
        if (fmt && fmt !== 'bullet' && fmt !== 'none') {
          const key = `${numId}:${ilvl}`
          const n = (counters.get(key) || 0) + 1
          counters.set(key, n)
          // Un niveau supérieur repart de 1 pour ses sous-niveaux.
          for (const k of counters.keys()) if (k.startsWith(`${numId}:`) && Number(k.split(':')[1]) > ilvl) counters.delete(k)
          text = `${indent}${n}. ${text.trim()}`
        } else text = `${indent}- ${text.trim()}`
      }
    }
    return [text, ...extra]
  }

  const table = (tbl) => {
    const rows = []
    for (const tr of kids(tbl, 'w:tr')) {
      const row = []
      for (const tc of kids(tr, ['w:tc', 'w:sdt']).flatMap((c) => (c.name === 'w:sdt' ? kids(kid(c, 'w:sdtContent'), 'w:tc') : [c]))) {
        row.push(blocks(tc).filter((b) => b.trim()).join(' / '))
        const span = Number(attr(path(tc, 'w:tcPr', 'w:gridSpan'), 'w:val') || 1)
        for (let i = 1; i < span; i++) row.push('')
      }
      rows.push(row)
    }
    return markdownTable(rows)
  }

  function blocks(container) {
    const out = []
    for (const c of kids(container)) {
      if (c.name === 'w:p') out.push(...paragraph(c))
      else if (c.name === 'w:tbl') out.push(table(c))
      else if (c.name === 'w:sdt') out.push(...blocks(kid(c, 'w:sdtContent')))
      else if (c.name === 'w:customXml' || c.name === 'w:ins' || c.name === 'w:smartTag') out.push(...blocks(c))
    }
    return out
  }

  const body = path(parseXml(xml), 'w:document', 'w:body')
  const parts = [joinBlocks(blocks(body))]
  const notes = []
  for (const ref of noteRefs) {
    const node = (ref.kind === 'footnote' ? footnotes : endnotes).get(ref.id)
    if (!node) continue
    notes.push(`[^${ref.kind === 'footnote' ? '' : 'e'}${ref.id}]: ${blocks(node).filter((b) => b.trim()).join(' ').trim()}`)
  }
  if (notes.length) parts.push(notes.join('\n'))
  const commentsXml = readText(entries, 'word/comments.xml')
  if (commentsXml) {
    const list = findAll(parseXml(commentsXml), 'w:comment').map((c) => {
      const who = attr(c, 'w:author')
      const text = blocks(c).filter((b) => b.trim()).join(' ').trim()
      return text ? `- ${who ? `${who} : ` : ''}${text}` : ''
    }).filter(Boolean)
    if (list.length) parts.push(`## Comments\n${list.join('\n')}`)
  }
  return { format: 'docx', text: parts.filter((p) => p.trim()).join('\n\n'), pages: appStat(entries, 'Pages') }
}

/** Blocs séparés par une ligne vide, sauf les éléments de liste consécutifs. */
function joinBlocks(list) {
  const isItem = (s) => /^\s*(-|\d+\.) /.test(s)
  let out = ''
  let prev = null
  for (const b of list) {
    if (!b.trim()) continue
    if (prev !== null) out += isItem(prev) && isItem(b) ? '\n' : '\n\n'
    out += b
    prev = b
  }
  return out
}

// --- PowerPoint -------------------------------------------------------------------------------

/** Paragraphes DrawingML (`a:p`) d'un corps de texte. */
function drawingParagraphs(txBody) {
  return kids(txBody, 'a:p').map((p) => {
    let s = ''
    const walk = (n) => {
      for (const c of n.children || []) {
        if (c.name === 'a:t') s += textOf(c)
        else if (c.name === 'a:br') s += '\n'
        else if (c.name === 'a:tab') s += '\t'
        else if (c.name === 'a:r' || c.name === 'a:fld') walk(c)
      }
    }
    walk(p)
    const lvl = Number(attr(kid(p, 'a:pPr'), 'lvl') || 0)
    const bullet = kid(kid(p, 'a:pPr'), 'a:buChar') || kid(kid(p, 'a:pPr'), 'a:buAutoNum')
    return s.trim() ? `${bullet || lvl ? `${'  '.repeat(lvl)}- ` : ''}${s.trim()}` : ''
  }).filter(Boolean)
}

/** Texte d'un arbre de formes (diapositive ou notes), dans l'ordre. */
function shapeTree(node, { skip = [] } = {}) {
  const out = []
  for (const c of kids(node)) {
    if (c.name === 'p:sp') {
      const ph = attr(path(c, 'p:nvSpPr', 'p:nvPr', 'p:ph'), 'type')
      if (skip.includes(ph)) continue
      const paras = drawingParagraphs(kid(c, 'p:txBody'))
      if (!paras.length) continue
      if (ph === 'title' || ph === 'ctrTitle') out.push(`### ${paras.join(' ').replace(/^- /, '')}`)
      else out.push(paras.join('\n'))
    } else if (c.name === 'p:grpSp') out.push(...shapeTree(c, { skip }))
    else if (c.name === 'p:graphicFrame') {
      const tbl = find(c, 'a:tbl')
      if (tbl) out.push(markdownTable(kids(tbl, 'a:tr').map((tr) => kids(tr, 'a:tc').map((tc) => drawingParagraphs(kid(tc, 'a:txBody')).join(' ')))))
    } else if (c.name === 'p:pic') {
      const label = (attr(path(c, 'p:nvPicPr', 'p:cNvPr'), 'descr') || '').trim()
      if (label) out.push(`[Image: ${label}]`)
    } else if (c.name === 'mc:AlternateContent') {
      const choice = kid(c, 'mc:Choice') || kid(c, 'mc:Fallback')
      if (choice) out.push(...shapeTree(choice, { skip }))
    }
  }
  return out
}

function pptx(entries) {
  const main = 'ppt/presentation.xml'
  const xml = readText(entries, main)
  if (xml == null) throw new Error('Présentation PowerPoint invalide (ppt/presentation.xml manquant).')
  const rels = relations(entries, main)
  const slides = findAll(parseXml(xml), 'p:sldId').map((s) => rels.get(attr(s, 'r:id'))?.target).filter(Boolean)
  const parts = []
  slides.forEach((part, i) => {
    const sx = readText(entries, part)
    if (sx == null) return
    const root = parseXml(sx)
    const hidden = attr(kid(root, 'p:sld'), 'show') === '0'
    const content = shapeTree(path(root, 'p:sld', 'p:cSld', 'p:spTree'), { skip: ['sldNum', 'dt', 'ftr'] })
    const lines = [`## Slide ${i + 1}${hidden ? ' (hidden)' : ''}`, ...content]
    const notesRel = [...relations(entries, part).values()].find((r) => r.type.endsWith('/notesSlide'))
    const nx = notesRel && readText(entries, notesRel.target)
    if (nx) {
      const notes = shapeTree(path(parseXml(nx), 'p:notes', 'p:cSld', 'p:spTree'), { skip: ['sldNum', 'sldImg', 'hdr', 'dt', 'ftr'] })
      if (notes.length) lines.push(`Speaker notes:\n${notes.join('\n')}`)
    }
    parts.push(lines.join('\n\n'))
  })
  return { format: 'pptx', text: parts.join('\n\n'), slides: slides.length }
}

// --- Excel ------------------------------------------------------------------------------------

// Formats de nombre prédéfinis qui affichent une date ou une heure.
const DATE_FORMATS = new Set([14, 15, 16, 17, 18, 19, 20, 21, 22, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 45, 46, 47, 50, 51, 52, 53, 54, 55, 56, 57, 58])

function isDateFormat(code) {
  const s = String(code || '').replace(/"[^"]*"/g, '').replace(/\[[^\]]*\]/g, '').replace(/\\./g, '')
  return /[dmyhs]/i.test(s) && !/^general$/i.test(s.trim())
}

/** Série Excel → date ISO (heure gardée si elle n'est pas minuit). */
function serialDate(v, date1904) {
  const n = Number(v)
  if (!Number.isFinite(n)) return String(v)
  const ms = Math.round((n + (date1904 ? 1462 : 0) - 25569) * 86400000)
  const d = new Date(ms)
  if (Number.isNaN(d.getTime())) return String(v)
  const iso = d.toISOString()
  if (n < 1 && n >= 0) return iso.slice(11, 19)
  return iso.endsWith('T00:00:00.000Z') ? iso.slice(0, 10) : iso.slice(0, 19).replace('T', ' ')
}

/** « AB12 » → index de colonne 0-based (27). */
function columnIndex(ref) {
  const letters = /^[A-Z]+/i.exec(ref || '')?.[0]?.toUpperCase() || ''
  let n = 0
  for (const ch of letters) n = n * 26 + (ch.charCodeAt(0) - 64)
  return n - 1
}

function xlsx(entries) {
  const main = 'xl/workbook.xml'
  const xml = readText(entries, main)
  if (xml == null) throw new Error('Classeur Excel invalide (xl/workbook.xml manquant).')
  const wb = parseXml(xml, { strip: 'x' })
  const date1904 = ['1', 'true'].includes(String(attr(find(wb, 'workbookPr'), 'date1904') || '').toLowerCase())
  const rels = relations(entries, main)
  const sharedXml = readText(entries, 'xl/sharedStrings.xml')
  const shared = sharedXml ? findAll(parseXml(sharedXml, { strip: 'x' }), 'si').map((si) => kids(si).filter((c) => c.name === 't' || c.name === 'r').map(textOf).join('')) : []
  const stylesXml = readText(entries, 'xl/styles.xml')
  const dateStyles = []
  if (stylesXml) {
    const st = parseXml(stylesXml, { strip: 'x' })
    const custom = new Map(findAll(st, 'numFmt').map((f) => [Number(attr(f, 'numFmtId')), attr(f, 'formatCode')]))
    const xfs = kids(find(st, 'cellXfs'), 'xf')
    for (const xf of xfs) {
      const id = Number(attr(xf, 'numFmtId') || 0)
      dateStyles.push(DATE_FORMATS.has(id) || (custom.has(id) && isDateFormat(custom.get(id))))
    }
  }
  const sheets = findAll(wb, 'sheet')
  const parts = []
  for (const s of sheets) {
    const name = attr(s, 'name') || 'Sheet'
    const target = rels.get(attr(s, 'r:id'))?.target
    const sx = target && readText(entries, target)
    if (sx == null) continue
    const rows = []
    for (const row of findAll(parseXml(sx, { strip: 'x' }), 'row')) {
      const r = Number(attr(row, 'r') || rows.length + 1) - 1
      const line = []
      let col = 0
      for (const c of kids(row, 'c')) {
        const ref = attr(c, 'r')
        if (ref) col = columnIndex(ref)
        const t = attr(c, 't')
        const v = textOf(kid(c, 'v'))
        let value
        if (t === 's') value = shared[Number(v)] ?? ''
        else if (t === 'inlineStr') value = kids(kid(c, 'is')).filter((x) => x.name === 't' || x.name === 'r').map(textOf).join('')
        else if (t === 'b') value = v === '1' ? 'TRUE' : v === '0' ? 'FALSE' : v
        else if (t === 'str' || t === 'e') value = v
        else if (v !== '' && dateStyles[Number(attr(c, 's') || 0)]) value = serialDate(v, date1904)
        else value = v
        line[col] = value
        col++
      }
      rows[r] = Array.from(line, (x) => x ?? '')
    }
    const csv = toCsv(Array.from(rows, (x) => x || []))
    const state = attr(s, 'state')
    parts.push(`## Sheet: ${name}${state && state !== 'visible' ? ' (hidden)' : ''}\n\n${csv ? '```csv\n' + csv + '\n```' : '(empty)'}`)
  }
  return { format: 'xlsx', text: parts.join('\n\n'), sheets: sheets.length }
}

module.exports = { docx, pptx, xlsx, joinBlocks, _internal: { serialDate, columnIndex, isDateFormat } }
