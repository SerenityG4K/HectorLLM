'use strict'

// Diffs structurés de Hector Code : aperçus des éditions (UI, demandes de permission)
// et extraits `cat -n` renvoyés au modèle après une modification. Tout est comparé
// en fins de ligne LF : une conversion CRLF ne doit pas apparaître comme un changement.

const { structuredPatch } = require('diff')

// Au-delà, une ligne est coupée à l'affichage (même borne que Read).
const MAX_LINE_CHARS = 2000
// Un diff de Myers peut exploser sur deux gros fichiers sans rapport : on borne son
// temps et on se replie sur un diff grossier (préfixe/suffixe communs).
const DIFF_TIMEOUT_MS = 1000

function toLF(text) {
  return String(text ?? '').replace(/\r\n/g, '\n')
}

/** Lignes d'un texte (LF ou CRLF), sans l'élément vide créé par le saut de ligne final. */
function splitLines(text) {
  const s = toLF(text)
  if (!s) return []
  const lines = s.split('\n')
  if (lines[lines.length - 1] === '') lines.pop()
  return lines
}

/** Une ligne au format `cat -n` : numéro aligné sur 6 colonnes, tabulation, contenu. */
function catLine(n, line) {
  const text = line.length > MAX_LINE_CHARS ? `${line.slice(0, MAX_LINE_CHARS)}… [line truncated]` : line
  return `${String(n).padStart(6)}\t${text}`
}

/** Lignes numérotées façon `cat -n` à partir de `startLine` (1 = première ligne). */
function catN(lines, startLine = 1) {
  return lines.map((line, i) => catLine(startLine + i, line)).join('\n')
}

/**
 * Extrait `cat -n` autour d'une ligne (1-based) : `radius` lignes avant `aroundLine`
 * et après `endLine` (par défaut la même ligne).
 */
function snippet(content, aroundLine, radius = 4, endLine = aroundLine) {
  const lines = splitLines(content)
  if (!lines.length) return ''
  const start = Math.max(1, Math.min(lines.length, aroundLine) - radius)
  const end = Math.min(lines.length, Math.max(aroundLine, endLine) + radius)
  return catN(lines.slice(start - 1, end), start)
}

// Hunk unique « tout ce qui est entre le préfixe et le suffixe communs a changé ».
function coarseHunks(a, b, context) {
  const A = splitLines(a)
  const B = splitLines(b)
  let p = 0
  while (p < A.length && p < B.length && A[p] === B[p]) p++
  let s = 0
  while (s < A.length - p && s < B.length - p && A[A.length - 1 - s] === B[B.length - 1 - s]) s++
  if (p === A.length && p === B.length) return []
  const from = Math.max(0, p - context)
  const lead = A.slice(from, p).map((l) => ` ${l}`)
  const removed = A.slice(p, A.length - s).map((l) => `-${l}`)
  const added = B.slice(p, B.length - s).map((l) => `+${l}`)
  const trail = A.slice(A.length - s, Math.min(A.length, A.length - s + context)).map((l) => ` ${l}`)
  return [{
    oldStart: from + 1,
    oldLines: lead.length + removed.length + trail.length,
    newStart: from + 1,
    newLines: lead.length + added.length + trail.length,
    lines: [...lead, ...removed, ...added, ...trail],
  }]
}

function rawHunks(a, b, context) {
  let patch
  try {
    patch = structuredPatch('a', 'b', a, b, '', '', { context, timeout: DIFF_TIMEOUT_MS })
  } catch {
    patch = null
  }
  if (!patch) return coarseHunks(a, b, context)
  return patch.hunks
    .map((h) => ({
      oldStart: h.oldStart,
      oldLines: h.oldLines,
      newStart: h.newStart,
      newLines: h.newLines,
      // « \ No newline at end of file » n'intéresse ni l'UI ni le modèle.
      lines: h.lines.filter((l) => !l.startsWith('\\')),
    }))
    .filter((h) => h.lines.some((l) => l[0] === '+' || l[0] === '-'))
}

/**
 * Diff structuré entre deux contenus (DiffData, consommé par l'UI).
 * @returns {{ hunks: Array<{oldStart:number, oldLines:number, newStart:number, newLines:number, lines:string[]}>, added:number, removed:number, truncated:boolean }}
 */
function computeDiff(before, after, { context = 3, maxLines = 400 } = {}) {
  const a = toLF(before)
  const b = toLF(after)
  if (a === b) return { hunks: [], added: 0, removed: 0, truncated: false }
  const hunks = rawHunks(a, b, context)
  let added = 0
  let removed = 0
  for (const h of hunks) {
    for (const l of h.lines) {
      if (l[0] === '+') added++
      else if (l[0] === '-') removed++
    }
  }
  // Aperçu borné : les statistiques restent celles du diff complet. Les lignes géantes
  // (fichier minifié) sont coupées comme dans Read : l'aperçu part dans les événements et la base.
  const clip = (l) => (l.length > MAX_LINE_CHARS + 1 ? `${l.slice(0, MAX_LINE_CHARS + 1)}… [line truncated]` : l)
  const kept = []
  let budget = maxLines
  let truncated = false
  for (const h of hunks) {
    if (budget <= 0) { truncated = true; break }
    if (h.lines.length <= budget) {
      kept.push({ ...h, lines: h.lines.map(clip) })
      budget -= h.lines.length
      continue
    }
    const lines = h.lines.slice(0, budget).map(clip)
    kept.push({
      oldStart: h.oldStart,
      oldLines: lines.filter((l) => l[0] !== '+').length,
      newStart: h.newStart,
      newLines: lines.filter((l) => l[0] !== '-').length,
      lines,
    })
    truncated = true
    budget = 0
  }
  return { hunks: kept, added, removed, truncated }
}

/**
 * Extrait `cat -n` du NOUVEAU contenu couvrant chaque zone modifiée ± `radius` lignes
 * (zones proches fusionnées, séparées par « ... »). Sert de retour après Edit.
 */
function changeSnippet(before, after, { radius = 4, maxLines = 200 } = {}) {
  const b = toLF(after)
  const lines = splitLines(b)
  if (!lines.length) return '(the file is now empty)'
  const hunks = rawHunks(toLF(before), b, radius)
  if (!hunks.length) return snippet(b, 1, 0, Math.min(lines.length, 2 * radius + 1))
  const parts = []
  let budget = maxLines
  let truncated = false
  for (const h of hunks) {
    const start = Math.min(lines.length, Math.max(1, h.newStart))
    const end = Math.min(lines.length, Math.max(start, h.newStart + h.newLines - 1))
    const wanted = end - start + 1
    if (budget <= 0) { truncated = true; break }
    const count = Math.min(wanted, budget)
    parts.push(catN(lines.slice(start - 1, start - 1 + count), start))
    budget -= count
    if (count < wanted) { truncated = true; break }
  }
  let out = parts.join('\n...\n')
  if (truncated) out += '\n... (snippet truncated)'
  return out
}

module.exports = { MAX_LINE_CHARS, toLF, splitLines, catLine, catN, snippet, computeDiff, changeSnippet }
