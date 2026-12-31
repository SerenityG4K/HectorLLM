'use strict'

// Petit outillage XML pour les formats de bureautique : arbre domhandler produit par cheerio en
// mode XML (noms avec préfixe, « w:p », entités décodées) et parcours simples.

const { lazy } = require('../lazy')
const cheerio = lazy(() => require('cheerio'))

/**
 * Racine (document) d'un texte XML. `strip` : préfixe d'espace de noms retiré des noms
 * d'éléments (« x:row » → « row »), pour les classeurs écrits avec un préfixe explicite.
 */
function parseXml(text, { strip = null } = {}) {
  const root = cheerio().load(String(text || ''), { xml: true }).root()[0]
  if (strip) {
    const prefix = `${strip}:`
    const walk = (n) => {
      for (const c of n.children || []) {
        if (c.name && c.name.startsWith(prefix)) c.name = c.name.slice(prefix.length)
        walk(c)
      }
    }
    walk(root)
  }
  return root
}

const isTag = (n) => n && (n.type === 'tag' || n.type === 'script' || n.type === 'style')

/** Enfants éléments, éventuellement d'un nom donné (ou d'une liste de noms). */
function kids(node, name) {
  const list = (node?.children || []).filter(isTag)
  if (!name) return list
  const names = Array.isArray(name) ? name : [name]
  return list.filter((c) => names.includes(c.name))
}

/** Premier enfant d'un nom donné. */
function kid(node, name) {
  return (node?.children || []).find((c) => isTag(c) && c.name === name) || null
}

/** Chemin d'enfants : `path(node, 'w:pPr', 'w:pStyle')`. */
function path(node, ...names) {
  let cur = node
  for (const n of names) { cur = kid(cur, n); if (!cur) return null }
  return cur
}

/** Premier descendant d'un nom donné (parcours en profondeur). */
function find(node, name) {
  for (const c of node?.children || []) {
    if (!isTag(c)) continue
    if (c.name === name) return c
    const deep = find(c, name)
    if (deep) return deep
  }
  return null
}

/** Tous les descendants d'un nom donné, dans l'ordre du document. */
function findAll(node, name, out = []) {
  for (const c of node?.children || []) {
    if (!isTag(c)) continue
    if (c.name === name) out.push(c)
    else findAll(c, name, out)
  }
  return out
}

const attr = (node, name) => (node?.attribs ? node.attribs[name] : undefined)

/** Texte brut de tous les nœuds texte d'un sous-arbre. */
function textOf(node) {
  if (!node) return ''
  if (node.type === 'text' || node.type === 'cdata') return node.data || (node.children || []).map(textOf).join('')
  return (node.children || []).map(textOf).join('')
}

/** Échappe le contenu d'une cellule de tableau Markdown (une ligne, barres échappées). */
function cell(text) {
  return String(text || '').replace(/\s*\n+\s*/g, ' ').replace(/\|/g, '\\|').trim()
}

/** Tableau Markdown (première ligne = en-tête), lignes complétées à la même largeur. */
function markdownTable(rows) {
  const clean = rows.filter((r) => r.some((c) => String(c || '').trim()))
  if (!clean.length) return ''
  const width = Math.max(...clean.map((r) => r.length))
  if (width < 2) return clean.map((r) => cell(r[0])).join('\n')
  const line = (r) => `| ${Array.from({ length: width }, (_, i) => cell(r[i])).join(' | ')} |`
  return [line(clean[0]), `| ${Array(width).fill('---').join(' | ')} |`, ...clean.slice(1).map(line)].join('\n')
}

/** Valeur CSV (guillemets si nécessaire). */
function csvValue(v) {
  const s = String(v ?? '')
  return /[",\n\r]/.test(s) || /^\s|\s$/.test(s) ? `"${s.replace(/"/g, '""')}"` : s
}

/** Lignes en CSV, colonnes et lignes vides de fin retirées. */
function toCsv(rows) {
  let last = rows.length
  while (last > 0 && !rows[last - 1].some((c) => String(c ?? '') !== '')) last--
  const kept = rows.slice(0, last).map((r) => {
    let w = r.length
    while (w > 0 && String(r[w - 1] ?? '') === '') w--
    return r.slice(0, w)
  })
  return kept.map((r) => r.map(csvValue).join(',')).join('\n')
}

module.exports = { parseXml, kids, kid, path, find, findAll, attr, textOf, markdownTable, toCsv, cell }
