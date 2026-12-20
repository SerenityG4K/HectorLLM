'use strict'

// Sorties d'outils volumineuses (idée reprise d'opencode, MIT) : au-delà des limites,
// le texte COMPLET est écrit sur disque et le modèle reçoit un aperçu suivi de l'étape
// suivante exacte (Grep ou Read avec offset/limit sur ce fichier). Rien n'est perdu,
// et le contexte d'un modèle local n'est pas noyé sous des milliers de lignes.

const fs = require('node:fs')
const path = require('node:path')
const crypto = require('node:crypto')
const { dataDir } = require('../database')

const MAX_LINES = 2000
const MAX_BYTES = 50 * 1024
const RETENTION_MS = 7 * 24 * 3600 * 1000

/** Racine des sorties sauvegardées (toujours lisible par Read, cf. permissions). */
function outputRoot() {
  return path.join(dataDir(), 'code-output')
}

function safeName(value, fallback) {
  const s = String(value || '').replace(/[^a-zA-Z0-9_-]/g, '_').slice(0, 80)
  return s || fallback
}

/** Écrit le texte complet et renvoie son chemin absolu. */
function saveFullOutput({ sessionId, id, text }) {
  const dir = path.join(outputRoot(), safeName(sessionId, 'session'))
  fs.mkdirSync(dir, { recursive: true })
  const file = path.join(dir, `${safeName(id, 'tool')}-${crypto.randomBytes(3).toString('hex')}.txt`)
  fs.writeFileSync(file, text, 'utf8')
  return file
}

// Garde des lignes entières depuis le début (ou la fin) sous deux budgets : lignes et octets.
function takeLines(lines, maxLines, maxBytes, fromEnd) {
  const out = []
  let bytes = 0
  for (let i = 0; i < lines.length && out.length < maxLines; i++) {
    const line = fromEnd ? lines[lines.length - 1 - i] : lines[i]
    const size = Buffer.byteLength(line, 'utf8') + 1
    if (bytes + size > maxBytes) {
      // Une seule ligne géante : on en garde un morceau plutôt que rien.
      if (!out.length) out.push(fromEnd ? line.slice(-Math.floor(maxBytes / 2)) : line.slice(0, Math.floor(maxBytes / 2)))
      break
    }
    out.push(line)
    bytes += size
  }
  return fromEnd ? out.reverse() : out
}

/**
 * Tronque une sortie destinée au modèle.
 * @param {string} text
 * @param {{ sessionId?: string, id?: string, direction?: 'head'|'tail'|'both', maxLines?: number, maxBytes?: number }} opts
 *   direction 'both' (commandes shell) : début + fin, là où se trouvent les erreurs.
 * @returns {{ text: string, truncated: boolean, file?: string }}
 */
function truncateForModel(text, { sessionId, id, direction = 'head', maxLines = MAX_LINES, maxBytes = MAX_BYTES } = {}) {
  const value = String(text ?? '')
  const lines = value.split('\n')
  const totalBytes = Buffer.byteLength(value, 'utf8')
  if (lines.length <= maxLines && totalBytes <= maxBytes) return { text: value, truncated: false }

  let file = null
  try { file = saveFullOutput({ sessionId, id, text: value }) } catch { /* disque plein, droits : aperçu seul */ }
  let preview
  if (direction === 'both') {
    const head = takeLines(lines, Math.floor(maxLines * 0.4), Math.floor(maxBytes * 0.4), false)
    const tail = takeLines(lines.slice(head.length), Math.floor(maxLines * 0.6), Math.floor(maxBytes * 0.6), true)
    const hidden = lines.length - head.length - tail.length
    preview = `${head.join('\n')}\n\n[... ${hidden} lines omitted ...]\n\n${tail.join('\n')}`
  } else {
    const kept = takeLines(lines, maxLines, maxBytes, direction === 'tail')
    const hidden = lines.length - kept.length
    preview = direction === 'tail'
      ? `[... ${hidden} earlier lines omitted ...]\n\n${kept.join('\n')}`
      : `${kept.join('\n')}\n\n[... ${hidden} more lines omitted ...]`
  }
  const size = totalBytes >= 1024 * 1024 ? `${(totalBytes / 1024 / 1024).toFixed(1)} MB` : `${Math.ceil(totalBytes / 1024)} KB`
  const hint = file
    ? `The tool call succeeded but its output was too long (${lines.length} lines, ${size}); only part of it is shown above. The full output is saved at ${file} — use Grep on that file to find what you need, or Read it with offset/limit to view specific sections. Do not re-run the command just to see the rest.`
    : `The tool call succeeded but its output was too long (${lines.length} lines, ${size}); only part of it is shown above.`
  return { text: `${preview}\n\n${hint}`, truncated: true, file: file || undefined }
}

/**
 * Supprime les sorties de plus de 7 jours (appelé au démarrage ; ne lève jamais), y compris
 * dans un sous-dossier de session (captures du navigateur : <session>/browser/).
 */
function cleanupOldOutputs(now = Date.now()) {
  const root = outputRoot()
  let removed = 0
  const sweep = (dir, depth) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const file = path.join(dir, entry.name)
      try {
        if (entry.isFile() && now - fs.statSync(file).mtimeMs > RETENTION_MS) { fs.unlinkSync(file); removed++ }
        else if (entry.isDirectory() && depth > 0) {
          sweep(file, depth - 1)
          if (!fs.readdirSync(file).length) fs.rmdirSync(file)
        }
      } catch { /* fichier disparu entre-temps */ }
    }
  }
  try {
    for (const session of fs.readdirSync(root, { withFileTypes: true })) {
      if (!session.isDirectory()) continue
      const dir = path.join(root, session.name)
      try { sweep(dir, 1) } catch { /* dossier disparu */ }
      try { if (!fs.readdirSync(dir).length) fs.rmdirSync(dir) } catch { /* non vide ou disparu */ }
    }
  } catch { /* dossier absent : rien à nettoyer */ }
  return removed
}

module.exports = { MAX_LINES, MAX_BYTES, outputRoot, saveFullOutput, truncateForModel, cleanupOldOutputs }
