'use strict'

// Recherche dans les discussions du Chat : titres et texte des messages, sans tenir compte des
// majuscules ni des accents (GET /api/conversations/search).
//
// Lecture directe de la base, sans index à tenir : les discussions sont parcourues de la plus
// récente à la plus ancienne, par petites pages, et la recherche s'arrête dès qu'elle a assez de
// résultats. Elle rend la main au serveur toutes les SLICE_MS. Les sorties d'outils, le contenu des
// fichiers joints et le raisonnement ne sont pas lus.

const convo = require('../models/conversation')
const { withMappedFile } = require('./database')
const { stripThink } = require('./code/context')

const LIMIT = 30
const LIMIT_MAX = 100
const MATCHES = 3        // extraits par discussion, les plus récents
const PAGE = 100         // messages lus à la fois
const SLICE_MS = 15      // travail continu entre deux pauses
const MAX_QUERY = 200
const MAX_TERMS = 10
const SNIPPET = 160
const AROUND = 700       // texte examiné de chaque côté du mot pour en faire un extrait

// --- Mots cherchés -------------------------------------------------------------------------------

// Accents écrits à part de leur lettre (texte venu d'un Mac) : le texte est recomposé avant d'être lu.
const LOOSE_ACCENT = /[\u0300-\u036f]/
let variants = null

/** Lettres accentuées de chaque lettre de base (« e » → « éèêëÉ… »), dans tous les alphabets. */
function accented(base) {
  if (!variants) {
    variants = new Map()
    for (let code = 0xc0; code < 0x2000; code++) {
      const letter = String.fromCharCode(code)
      const plain = letter.normalize('NFD')[0].toLowerCase()
      if (plain !== letter) variants.set(plain, (variants.get(plain) || '') + letter)
    }
  }
  return variants.get(base) || ''
}

/** Une lettre de la recherche, sous toutes les formes où elle peut être écrite. */
function letterPattern(char) {
  if (char === '\'') return '[\'’ʼ]'
  if (char.length > 1 || !/\p{L}/u.test(char)) return char.replace(/[.*+?^${}()|[\]\\/-]/g, '\\$&')
  return `[${char}${accented(char)}]`
}

/** Mot sans majuscules ni accents ; « œ » devient « oe », que le clavier permet de taper. */
function plainWord(word) {
  return [...word.normalize('NFC').toLowerCase()]
    .map((c) => { const d = c.normalize('NFD'); return LOOSE_ACCENT.test(d) ? d[0] : c })
    .join('').replace(/œ/g, 'oe').replace(/æ/g, 'ae').replace(/[’ʼ]/g, '\'')
}

function termPattern(word) {
  const source = plainWord(word).split(/(oe|ae)/).map((part) => {
    const letters = [...part].map(letterPattern).join('')
    return part === 'oe' ? `(?:${letters}|œ)` : part === 'ae' ? `(?:${letters}|æ)` : letters
  }).join('')
  return new RegExp(source, 'gi')
}

/** Mots de la recherche, le plus long d'abord (le plus rare) ; aucun pour moins de deux caractères. */
function parseTerms(query) {
  const text = String(query ?? '').slice(0, MAX_QUERY).trim()
  if ([...text].length < 2) return []
  const raw = text.split(/\s+/)
  // La ponctuation autour d'un mot n'en fait pas partie (« Bonjour, ça va ? »), sauf si rien d'autre
  // n'est cherché.
  const words = raw.map((w) => w.replace(/^[.,;:!?()"«»“”…]+|[.,;:!?()"«»“”…]+$/g, '')).filter(Boolean)
  const unique = [...new Set((words.length ? words : raw).map(plainWord))]
  return unique.sort((a, b) => b.length - a.length).slice(0, MAX_TERMS).map(termPattern)
}

const has = (pattern, text) => { pattern.lastIndex = 0; return pattern.test(text) }
const hasAll = (terms, text) => terms.every((t) => has(t, text)) || (LOOSE_ACCENT.test(text) && terms.every((t) => has(t, text.normalize('NFC'))))

// --- Extrait -------------------------------------------------------------------------------------

/** Endroit du texte où le plus de mots cherchés se suivent de près. */
function bestPlace(text, terms) {
  const found = []
  terms.forEach((term, n) => {
    term.lastIndex = 0
    for (let m, i = 0; i < 20 && (m = term.exec(text)); i++) found.push([m.index, n])
  })
  found.sort((a, b) => a[0] - b[0])
  let best = found[0]?.[0] ?? 0
  let most = 1
  for (const [at] of found) {
    const near = new Set(found.filter(([i]) => i >= at && i < at + SNIPPET * 0.6).map(([, n]) => n)).size
    if (near > most) { most = near; best = at }
  }
  return best
}

/** Texte sans la mise en forme Markdown qui encombrerait une ligne d'extrait. */
function withoutMarkdown(text) {
  return text
    .replace(/^[ \t]*(?:```|~~~).*$/gm, ' ')
    .replace(/!?\[([^\]\n]*)\]\([^)\s]*(?:\s+"[^"\n]*")?\)/g, '$1')
    .replace(/^[ \t]*\|?[ \t]*:?-{3,}[-:| \t]*$/gm, ' ')
    .replace(/^[ \t]*(?:>[ \t]?)*(?:#{1,6}[ \t]+|[-*+][ \t]+(?:\[[ xX]\][ \t]+)?)?/gm, '')
    .replace(/(?<![\w*])\*{1,3}(?=\S)|(?<=\S)\*{1,3}(?![\w*])|`+|~~/g, '')
    .replace(/[ \t]*\|[ \t]*/g, ' ')
}

// Une moitié d'émoji laissée par une coupe rendrait la réponse illisible pour le client.
const oneLine = (text) => text.replace(/\p{Surrogate}/gu, '').replace(/\s+/g, ' ')

/** Extrait d'une ligne, centré sur les mots trouvés. */
function snippetOf(text, terms) {
  const at = bestPlace(text, terms)
  const from = Math.max(0, at - AROUND)
  const before = text.slice(from, at)
  const after = text.slice(at, at + AROUND)
  // \0 garde la place du mot pendant le nettoyage ; il disparaît avec l'adresse d'un lien.
  let line = oneLine(withoutMarkdown(`${before}\0${after}`))
  if (!line.includes('\0')) line = oneLine(`${before}\0${after}`)
  line = line.trim()
  const mark = line.indexOf('\0')
  line = line.replace('\0', '')
  const more = at + AROUND < text.length
  let start = Math.max(0, Math.min(mark - SNIPPET * 0.45, line.length - SNIPPET))
  let end = Math.min(line.length, start + SNIPPET)
  // Coupes aux espaces voisines plutôt qu'au milieu d'un mot.
  if (start > 0) { const gap = line.slice(start, mark).search(/\s/); if (gap !== -1) start += gap + 1 }
  if (end < line.length) { const gap = line.lastIndexOf(' ', end); if (gap > end - 25 && gap > mark) end = gap }
  start = Math.floor(start)
  return `${start > 0 || from > 0 ? '…' : ''}${oneLine(line.slice(start, end)).trim()}${end < line.length || more ? '…' : ''}`
}

// --- Recherche -----------------------------------------------------------------------------------

/** Rend la main au serveur quand le travail continu dépasse SLICE_MS ; lève si c'est annulé. */
function breather(signal) {
  let since = performance.now()
  return async () => {
    signal?.throwIfAborted()
    if (performance.now() - since < SLICE_MS) return
    await new Promise((resolve) => setImmediate(resolve))
    since = performance.now()
  }
}

/** Messages d'une discussion où figurent tous les mots : leur nombre et les plus récents. */
async function scan(conversationId, terms, breathe) {
  let count = 0
  const recent = []
  for (let offset = 0; ; offset += PAGE) {
    const rows = convo.readTexts(conversationId, { offset, limit: PAGE })
    for (const [position, content] of rows) {
      if (!hasAll(terms, content)) continue
      const message = convo.messageAt(position)
      const thinks = message.role === 'assistant' && /<\/?think/i.test(content)
      const text = (thinks ? stripThink(content) : content).normalize('NFC')
      if (thinks && !hasAll(terms, text)) continue
      count++
      recent.push({ ...message, text })
      if (recent.length > MATCHES) recent.shift()
    }
    await breathe()
    if (rows.length < PAGE) return { count, recent: recent.reverse() }
  }
}

/**
 * Discussions où figurent tous les mots de `query`, dans le titre ou dans un même message : celles
 * dont le titre convient d'abord, puis les plus récentes.
 * @param {string} query
 * @param {{ limit?: number, signal?: AbortSignal }} [opts]  signal : demande abandonnée
 */
async function searchConversations(query, { limit = LIMIT, signal } = {}) {
  const terms = parseTerms(query)
  if (!terms.length) return []
  const max = Math.min(LIMIT_MAX, Math.max(1, Math.floor(limit) || LIMIT))
  return withMappedFile(() => search(terms, max, signal))
}

async function search(terms, max, signal) {
  const breathe = breather(signal)
  const all = convo.listConversations()
    .map((c) => ({ ...c, named: hasAll(terms, c.title) }))
    .sort((a, b) => b.named - a.named || b.updatedAt - a.updatedAt)
  const results = []
  for (const c of all) {
    if (results.length >= max) break
    const { count, recent } = await scan(c.id, terms, breathe)
    if (!count && !c.named) continue
    results.push({
      conversationId: c.id, title: c.title, projectId: c.projectId, updatedAt: c.updatedAt, count,
      matches: recent.map((m) => ({ messageId: m.id, role: m.role, snippet: snippetOf(m.text, terms), createdAt: m.createdAt })),
    })
  }
  return results
}

module.exports = { searchConversations, parseTerms, snippetOf, SLICE_MS }
