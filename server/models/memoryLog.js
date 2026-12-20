'use strict'

// Journal des modifications de la mémoire (le « diff/undo » de l'espace mémoire).
//
// À la différence de Claude (qui logue des INSTRUCTIONS et régénère tout chaque
// nuit), on mute la mémoire de façon INCRÉMENTALE — donc on logue les OPÉRATIONS
// elles-mêmes. Chaque entrée porte un flag source (auto | user) et la liste des
// ops effectuées ; comme chaque op connaît son INVERSE, l'undo est exact.
//
// Stockage : memory-log.json à côté de MEMORY.md (lisible, versionnable).

const path = require('path')
const fs = require('fs')
const { dataDir } = require('../utils/database')
const memoryDoc = require('./memoryDoc')

function logPath() {
  return path.join(dataDir(), 'memory-log.json')
}

function readLog() {
  try {
    const raw = fs.readFileSync(logPath(), 'utf8')
    const arr = JSON.parse(raw)
    return Array.isArray(arr) ? arr : []
  } catch {
    return []
  }
}

function writeLog(entries) {
  fs.mkdirSync(path.dirname(logPath()), { recursive: true })
  fs.writeFileSync(logPath(), JSON.stringify(entries, null, 2), 'utf8')
}

/**
 * Ajoute une entrée au journal. `ops` = liste de { type:'add'|'update'|'remove',
 * section, fact?, removed? }. `source` = 'auto' | 'user' | 'import'. `context` = texte du
 * prompt (user) ou déclencheur (auto). Renvoie l'entrée créée, ou null si ops vide.
 */
function appendEntry({ source, context, ops, at }) {
  if (!Array.isArray(ops) || ops.length === 0) return null
  const entries = readLog()
  const id = (entries.reduce((m, e) => Math.max(m, e.id || 0), 0) || 0) + 1
  const entry = {
    id,
    at: at || Date.now(),
    source: source === 'auto' || source === 'import' ? source : 'user',
    context: String(context || ''),
    ops,
    undone: false,
  }
  entries.push(entry)
  writeLog(entries)
  return entry
}

// Inverse d'une opération, appliqué de façon déterministe sur MEMORY.md.
function revertOp(op) {
  if (op.type === 'file') {
    const files = require('./memoryFiles')
    if (files.read(op.path) !== op.after) return { ok: false, result: 'changed_since' }
    files.restore(op.path, op.before)
    return { ok: true }
  }
  if (op.type === 'add') return memoryDoc.removeFact(op.section, op.fact)
  if (op.type === 'remove') return memoryDoc.addFact(op.section, op.removed)
  if (op.type === 'update') return memoryDoc.updateFact(op.section, op.fact, op.removed)
  return { ok: false, result: 'unknown_op' }
}

/**
 * Annule une entrée : applique l'inverse de chaque op (ordre inverse), marque
 * l'entrée comme `undone`. Renvoie { ok, reverted, total, content }.
 */
function undoEntry(id) {
  const entries = readLog()
  const entry = entries.find((e) => e.id === Number(id))
  if (!entry) return { ok: false, error: 'not_found' }
  if (entry.undone) return { ok: false, error: 'already_undone' }

  let reverted = 0
  for (const op of [...entry.ops].reverse()) {
    const res = revertOp(op)
    if (res && res.ok !== false) reverted++
  }
  entry.undone = reverted === entry.ops.length
  writeLog(entries)
  return { ok: true, reverted, total: entry.ops.length, content: memoryDoc.readMemory() }
}

module.exports = { readLog, appendEntry, undoEntry, logPath }
