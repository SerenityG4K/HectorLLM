'use strict'

// Documents OpenDocument (LibreOffice, OpenOffice…) → texte Markdown : texte (odt), classeur
// (ods, en CSV) et présentation (odp, notes comprises). Les variantes « à plat » en un seul
// fichier XML (fodt, fods, fodp) passent par le même chemin.

const { readText } = require('./zip')
const { parseXml, kids, kid, find, findAll, attr, textOf, markdownTable, toCsv } = require('./xml')
const { joinBlocks } = require('./ooxml')

// Répétitions de lignes et de colonnes : un classeur vide en déclare jusqu'à un million.
const MAX_REPEAT = 1000

/** Texte d'un paragraphe ODF (espaces, tabulations, liens, notes de bas de page). */
function inline(node, notes) {
  let out = ''
  for (const c of node.children || []) {
    if (c.type === 'text') { out += c.data; continue }
    switch (c.name) {
      case 'text:s': out += ' '.repeat(Math.min(1000, Number(attr(c, 'text:c') || 1))); break
      case 'text:tab': out += '\t'; break
      case 'text:line-break': out += '\n'; break
      case 'text:note': {
        const citation = textOf(kid(c, 'text:note-citation')) || String(notes.length + 1)
        notes.push(`[^${citation}]: ${blocks(kid(c, 'text:note-body'), notes).filter((b) => b.trim()).join(' ').trim()}`)
        out += `[^${citation}]`
        break
      }
      case 'text:a': {
        const text = inline(c, notes)
        const href = attr(c, 'xlink:href') || ''
        out += /^(https?|mailto):/i.test(href) && text.trim() ? `[${text}](${href})` : text
        break
      }
      case 'office:annotation': case 'office:annotation-end': case 'text:bookmark-ref': case 'text:tracked-changes': break
      case 'draw:frame': case 'draw:a': {
        const label = (textOf(kid(c, 'svg:desc')) || textOf(kid(c, 'svg:title')) || '').trim()
        if (label) out += `[Image: ${label}]`
        const box = find(c, 'draw:text-box')
        if (box) out += ` ${blocks(box, notes).join(' ')}`
        break
      }
      default: out += inline(c, notes)
    }
  }
  return out
}

function table(node, notes) {
  const rows = []
  for (const row of findAll(node, 'table:table-row')) {
    const cells = []
    for (const cell of kids(row, ['table:table-cell', 'table:covered-table-cell'])) {
      const text = blocks(cell, notes).filter((b) => b.trim()).map((b) => b.replace(/^\s*- /, '')).join(' / ')
      const n = Math.min(MAX_REPEAT, Number(attr(cell, 'table:number-columns-repeated') || 1))
      for (let i = 0; i < n; i++) cells.push(text)
    }
    rows.push(cells)
  }
  return markdownTable(rows)
}

function list(node, notes, depth) {
  const out = []
  for (const item of kids(node, ['text:list-item', 'text:list-header'])) {
    let first = true
    for (const c of kids(item)) {
      if (c.name === 'text:list') { out.push(...list(c, notes, depth + 1)); continue }
      for (const b of blocks({ children: [c] }, notes)) {
        if (!b.trim()) continue
        out.push(`${'  '.repeat(depth)}${first ? '- ' : '  '}${b.trim()}`)
        first = false
      }
    }
  }
  return out
}

/** Blocs d'un conteneur de texte (titres, paragraphes, listes, tableaux, sections). */
function blocks(container, notes) {
  const out = []
  for (const c of kids(container)) {
    if (c.name === 'text:h') {
      const level = Math.min(6, Number(attr(c, 'text:outline-level') || 1))
      const t = inline(c, notes).trim()
      if (t) out.push(`${'#'.repeat(level)} ${t}`)
    } else if (c.name === 'text:p') out.push(inline(c, notes).replace(/[ \t]+$/g, ''))
    else if (c.name === 'text:list') out.push(...list(c, notes, 0))
    else if (c.name === 'table:table') out.push(table(c, notes))
    else if (['text:section', 'text:index-body', 'text:table-of-content', 'text:alphabetical-index', 'text:illustration-index', 'text:bibliography', 'text:soft-page-break', 'draw:text-box', 'text:note-body'].includes(c.name)) out.push(...blocks(c, notes))
    else if (c.name === 'draw:frame') {
      const t = inline({ children: [c] }, notes).trim()
      if (t) out.push(t)
    }
  }
  return out
}

/**
 * Valeur d'une cellule de classeur : la valeur typée pour les nombres, dates et booléens (comme
 * pour Excel : « 0.5 » et non « 0,5 » selon la langue du document), sinon le texte affiché.
 */
function cellValue(cell) {
  const type = attr(cell, 'office:value-type')
  const shown = () => kids(cell, 'text:p').map((p) => inline(p, [])).join('\n')
  if (type === 'float' || type === 'percentage' || type === 'currency') return attr(cell, 'office:value') ?? shown()
  if (type === 'date') return (attr(cell, 'office:date-value') || shown()).replace(/T00:00:00(\.0+)?$/, '').replace('T', ' ')
  if (type === 'time') return shown() || attr(cell, 'office:time-value') || ''
  if (type === 'boolean') return attr(cell, 'office:boolean-value') === 'true' ? 'TRUE' : 'FALSE'
  return shown() || attr(cell, 'office:string-value') || ''
}

/** Styles de feuille masquée (`table:display="false"`). */
function hiddenTableStyles(root) {
  const out = new Set()
  for (const st of findAll(root, 'style:style')) {
    if (attr(st, 'style:family') !== 'table') continue
    if (attr(kid(st, 'style:table-properties'), 'table:display') === 'false') out.add(attr(st, 'style:name'))
  }
  return out
}

function spreadsheet(body, hidden = new Set()) {
  const tables = kids(body, 'table:table')
  const parts = []
  for (const t of tables) {
    const rows = []
    for (const row of findAll(t, 'table:table-row')) {
      const cells = []
      for (const cell of kids(row, ['table:table-cell', 'table:covered-table-cell'])) {
        const v = cellValue(cell)
        const n = Math.min(MAX_REPEAT, Number(attr(cell, 'table:number-columns-repeated') || 1))
        for (let i = 0; i < n; i++) cells.push(v)
      }
      const n = Number(attr(row, 'table:number-rows-repeated') || 1)
      // Des lignes vides répétées ne servent qu'à remplir la feuille : une seule suffit.
      const times = cells.some((c) => c !== '') ? Math.min(MAX_REPEAT, n) : 1
      for (let i = 0; i < times; i++) rows.push(cells)
    }
    const csv = toCsv(rows)
    parts.push(`## Sheet: ${attr(t, 'table:name') || 'Sheet'}${hidden.has(attr(t, 'table:style-name')) ? ' (hidden)' : ''}\n\n${csv ? '```csv\n' + csv + '\n```' : '(empty)'}`)
  }
  return { text: parts.join('\n\n'), sheets: tables.length }
}

/** Contenu des formes d'une diapositive (cadres de texte, tableaux, images, groupes). */
function pageItems(node, out = []) {
  for (const c of kids(node)) {
    if (c.name === 'presentation:notes' || c.name === 'office:forms') continue
    if (c.name === 'draw:g') { pageItems(c, out); continue }
    let lines = []
    const box = c.name === 'draw:frame' ? kid(c, 'draw:text-box') : null
    if (box) lines = blocks(box, [])
    else if (c.name === 'draw:frame' && kid(c, 'table:table')) lines = [table(kid(c, 'table:table'), [])]
    else if (c.name === 'draw:frame') {
      const label = (textOf(kid(c, 'svg:desc')) || textOf(kid(c, 'svg:title')) || '').trim()
      if (label) lines = [`[Image: ${label}]`]
    } else lines = blocks(c, [])
    lines = lines.filter((b) => b.trim())
    if (!lines.length) continue
    const cls = attr(c, 'presentation:class')
    out.push(cls === 'title' ? `### ${lines.join(' ')}` : lines.join('\n'))
  }
  return out
}

function presentation(body) {
  const pages = findAll(body, 'draw:page')
  const parts = pages.map((page, i) => {
    const notesNode = kid(page, 'presentation:notes')
    const content = pageItems(page)
    const lines = [`## Slide ${i + 1}${attr(page, 'draw:name') && !/^(page|diapo|slide)\s*\d+$/i.test(attr(page, 'draw:name')) ? ` — ${attr(page, 'draw:name')}` : ''}`, ...content]
    if (notesNode) {
      const notes = findAll(notesNode, 'draw:frame').filter((f) => attr(f, 'presentation:class') === 'notes').flatMap((f) => blocks(find(f, 'draw:text-box') || f, [])).filter((b) => b.trim())
      if (notes.length) lines.push(`Speaker notes:\n${notes.join('\n')}`)
    }
    return lines.join('\n\n')
  })
  return { text: parts.join('\n\n'), slides: pages.length }
}

function pageCount(root) {
  const n = Number(attr(find(root, 'meta:document-statistic'), 'meta:page-count'))
  return Number.isFinite(n) && n > 0 ? n : undefined
}

/** Document OpenDocument à partir de son XML de contenu (et de ses métadonnées). */
function fromXml(contentXml, metaXml) {
  const root = parseXml(contentXml)
  const body = find(root, 'office:body')
  if (!body) throw new Error('Document OpenDocument invalide (office:body manquant).')
  const pages = pageCount(metaXml ? parseXml(metaXml) : root)
  const text = kid(body, 'office:text')
  if (text) {
    const notes = []
    const main = joinBlocks(blocks(text, notes))
    return { format: 'odt', text: [main, notes.join('\n')].filter((p) => p.trim()).join('\n\n'), pages }
  }
  const sheet = kid(body, 'office:spreadsheet')
  if (sheet) return { format: 'ods', ...spreadsheet(sheet, hiddenTableStyles(root)) }
  const pres = kid(body, 'office:presentation')
  if (pres) return { format: 'odp', ...presentation(pres) }
  const drawing = kid(body, 'office:drawing')
  if (drawing) return { format: 'odg', ...presentation(drawing) }
  throw new Error('Type de document OpenDocument non pris en charge.')
}

function fromZip(entries) {
  const content = readText(entries, 'content.xml')
  if (content == null) throw new Error('Document OpenDocument invalide (content.xml manquant).')
  return fromXml(content, readText(entries, 'meta.xml'))
}

module.exports = { fromZip, fromXml }
