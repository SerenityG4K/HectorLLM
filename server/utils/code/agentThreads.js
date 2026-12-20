'use strict'

// Fil de chaque sous-agent (essais Qwen4, n° 50 : « voir ce que les agents se disent entre
// eux ») : la consigne de l'agent principal, ce que le sous-agent écrit en cours de route, ses
// appels d'outils, les messages suivants (SendMessage), ses rapports et la fin. Gardé en
// mémoire et écrit sur disque (<dataDir>/code-agents/<session>/<agent>.json) : relu après un
// redémarrage, effacé avec la session. Hors du contexte du modèle : c'est pour l'utilisateur.

const fs = require('node:fs')
const path = require('node:path')
const { dataDir } = require('../database')

const MAX_ENTRIES = 600
const TEXT_MAX = 20000
const INPUT_MAX = 1200
const OUTPUT_MAX = 2000
const FLUSH_MS = 250

const threads = new Map() // `${session}\u0000${agent}` → fil
const timers = new Map()

const SAFE = /^[A-Za-z0-9_.-]{1,120}$/

function root() {
  return path.join(dataDir(), 'code-agents')
}

function dirOf(sessionId) {
  return path.join(root(), String(sessionId))
}

function fileOf(sessionId, agentId) {
  return path.join(dirOf(sessionId), `${agentId}.json`)
}

function key(sessionId, agentId) {
  return `${sessionId}\u0000${agentId}`
}

function clip(text, max) {
  const s = String(text ?? '')
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

function valid(sessionId, agentId) {
  return SAFE.test(String(sessionId || '')) && SAFE.test(String(agentId || ''))
}

function load(sessionId, agentId) {
  const k = key(sessionId, agentId)
  if (threads.has(k)) return threads.get(k)
  let t = null
  try { t = JSON.parse(fs.readFileSync(fileOf(sessionId, agentId), 'utf8')) } catch { t = null }
  if (t && typeof t === 'object' && Array.isArray(t.entries)) {
    threads.set(k, t)
    return t
  }
  return null
}

function flush(sessionId, agentId) {
  const k = key(sessionId, agentId)
  clearTimeout(timers.get(k))
  timers.delete(k)
  const t = threads.get(k)
  if (!t) return
  try {
    fs.mkdirSync(dirOf(sessionId), { recursive: true })
    const file = fileOf(sessionId, agentId)
    fs.writeFileSync(`${file}.tmp`, JSON.stringify(t))
    fs.renameSync(`${file}.tmp`, file)
  } catch (err) {
    console.warn('[hector-code] fil d’agent non enregistré :', err?.message || err)
  }
}

function schedule(sessionId, agentId) {
  const k = key(sessionId, agentId)
  if (timers.has(k)) return
  const timer = setTimeout(() => flush(sessionId, agentId), FLUSH_MS)
  timer.unref?.()
  timers.set(k, timer)
}

/**
 * Début du fil d'un nouveau sous-agent (un fil plus ancien du même identifiant est remplacé).
 * `prompt` : la consigne écrite par l'agent principal (sans les rappels qu'Hector y ajoute
 * pour le modèle).
 */
function start(sessionId, { id, name = null, subagentType = '', description = '', background = false, prompt = '', workflow = false } = {}) {
  if (!valid(sessionId, id)) return
  const now = Date.now()
  threads.set(key(sessionId, id), {
    id, name: name || null, subagentType: subagentType || '', description: description || '', background: !!background,
    status: 'running', startedAt: now, finishedAt: null, updatedAt: now, entries: [], ...(workflow ? { workflow: true } : {}),
  })
  if (prompt) push(sessionId, id, { kind: 'task', from: 'main', text: prompt })
  else schedule(sessionId, id)
}

/** Reprise d'un agent terminé (SendMessage) : le fil continue, de nouveau en cours. */
function resume(sessionId, agentId, { background } = {}) {
  if (!valid(sessionId, agentId)) return
  const t = load(sessionId, agentId)
  if (!t) return
  t.status = 'running'
  t.finishedAt = null
  if (background !== undefined) t.background = !!background
  t.updatedAt = Date.now()
  schedule(sessionId, agentId)
}

/** Ajoute une entrée : task, text, tool, message, report, end. */
function push(sessionId, agentId, entry) {
  if (!valid(sessionId, agentId)) return
  const t = load(sessionId, agentId)
  if (!t) return
  const e = { ...entry, at: Date.now() }
  if (typeof e.text === 'string') e.text = clip(e.text, TEXT_MAX)
  if (typeof e.input === 'string') e.input = clip(e.input, INPUT_MAX)
  if (typeof e.output === 'string') e.output = clip(e.output, OUTPUT_MAX)
  t.entries.push(e)
  // Au-delà du plafond : on garde la consigne, puis les entrées les plus récentes.
  if (t.entries.length > MAX_ENTRIES) {
    const first = t.entries[0]?.kind === 'task' ? [t.entries[0]] : []
    const dropped = t.entries.length - MAX_ENTRIES
    t.entries = [...first, ...t.entries.slice(first.length + dropped)]
    t.trimmed = (t.trimmed || 0) + dropped
  }
  t.updatedAt = e.at
  schedule(sessionId, agentId)
}

/** Fin d'un passage de l'agent : statut (completed, failed, killed). */
function finish(sessionId, agentId, status, { error = null } = {}) {
  if (!valid(sessionId, agentId)) return
  const t = load(sessionId, agentId)
  if (!t) return
  t.status = status
  t.finishedAt = Date.now()
  t.updatedAt = t.finishedAt
  if (error) push(sessionId, agentId, { kind: 'end', status, text: String(error) })
  flush(sessionId, agentId)
}

function summary(t) {
  const last = [...t.entries].reverse().find((e) => e.kind === 'report')
  return {
    id: t.id, name: t.name || null, subagentType: t.subagentType || '', description: t.description || '',
    background: !!t.background, status: t.status, startedAt: t.startedAt, finishedAt: t.finishedAt || null, updatedAt: t.updatedAt,
    entries: t.entries.length, ...(t.workflow ? { workflow: true } : {}), ...(last ? { report: clip(last.text, 400) } : {}),
  }
}

/** Fils d'une session, du plus ancien au plus récent (résumés). */
function list(sessionId) {
  if (!SAFE.test(String(sessionId || ''))) return []
  const ids = new Set()
  try {
    for (const f of fs.readdirSync(dirOf(sessionId))) if (f.endsWith('.json')) ids.add(f.slice(0, -5))
  } catch { /* aucun fil enregistré */ }
  for (const k of threads.keys()) {
    const [s, a] = k.split('\u0000')
    if (s === sessionId) ids.add(a)
  }
  return [...ids].map((id) => load(sessionId, id)).filter(Boolean).sort((a, b) => a.startedAt - b.startedAt).map(summary)
}

/** Fil complet d'un sous-agent, ou null. */
function get(sessionId, agentId) {
  if (!valid(sessionId, agentId)) return null
  const t = load(sessionId, agentId)
  return t ? { ...summary(t), trimmed: t.trimmed || 0, entries: t.entries } : null
}

/** Session supprimée : ses fils sont oubliés et effacés. */
function forget(sessionId) {
  for (const k of [...threads.keys()]) {
    if (k.startsWith(`${sessionId}\u0000`)) {
      clearTimeout(timers.get(k))
      timers.delete(k)
      threads.delete(k)
    }
  }
  if (!SAFE.test(String(sessionId || ''))) return
  try { fs.rmSync(dirOf(sessionId), { recursive: true, force: true }) } catch { /* déjà absent */ }
}

/** Écrit tout ce qui attend (arrêt du serveur, tests). */
function flushAll() {
  for (const k of [...timers.keys()]) {
    const [s, a] = k.split('\u0000')
    flush(s, a)
  }
}

/** Oublie le cache mémoire (tests : relecture depuis le disque). */
function resetCache() {
  flushAll()
  threads.clear()
}

module.exports = { start, resume, push, finish, list, get, forget, flushAll, resetCache, root }
