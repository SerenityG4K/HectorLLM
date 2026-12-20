'use strict'

// DAO des tâches planifiées du chat (table chat_schedules). La logique (fréquences,
// prochaine exécution, lancement) est dans utils/schedules.js.

const { randomUUID } = require('node:crypto')
const { getDb } = require('../utils/database')

function rowToSchedule(r) {
  if (!r) return null
  return {
    id: r.id,
    title: r.title,
    prompt: r.prompt,
    cron: r.cron ?? null,
    runAt: r.run_at ?? null,
    enabled: !!r.enabled,
    target: r.target === 'same' ? 'same' : 'new',
    conversationId: r.conversation_id ?? null,
    projectId: r.project_id ?? null,
    providerId: r.provider_id ?? null,
    model: r.model ?? null,
    nextRun: r.next_run ?? null,
    lastRun: r.last_run ?? null,
    lastStatus: r.last_status ?? null,
    lastError: r.last_error ?? null,
    lastConversationId: r.last_conversation_id ?? null,
    runCount: r.run_count ?? 0,
    createdAt: r.created_at,
    updatedAt: r.updated_at,
  }
}

// Champs modifiables : nom → colonne.
const FIELDS = {
  title: 'title',
  prompt: 'prompt',
  cron: 'cron',
  runAt: 'run_at',
  enabled: 'enabled',
  target: 'target',
  conversationId: 'conversation_id',
  projectId: 'project_id',
  providerId: 'provider_id',
  model: 'model',
  nextRun: 'next_run',
  lastRun: 'last_run',
  lastStatus: 'last_status',
  lastError: 'last_error',
  lastConversationId: 'last_conversation_id',
  runCount: 'run_count',
}

const toDb = (key, v) => (key === 'enabled' ? (v ? 1 : 0) : v === undefined ? null : v)

/** Tâches, la prochaine à s'exécuter d'abord (les désactivées à la fin). */
function listSchedules() {
  return getDb()
    .prepare('SELECT * FROM chat_schedules ORDER BY enabled DESC, next_run IS NULL, next_run ASC, created_at ASC')
    .all()
    .map(rowToSchedule)
}

function getSchedule(id) {
  return rowToSchedule(getDb().prepare('SELECT * FROM chat_schedules WHERE id = ?').get(String(id || '')))
}

function createSchedule(fields) {
  const id = fields.id || randomUUID()
  const now = Date.now()
  getDb().prepare(
    `INSERT INTO chat_schedules (id, title, prompt, cron, run_at, enabled, target, conversation_id, project_id, provider_id, model, next_run, created_at, updated_at)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`
  ).run(
    id, fields.title, fields.prompt, fields.cron ?? null, fields.runAt ?? null, fields.enabled === false ? 0 : 1,
    fields.target === 'same' ? 'same' : 'new', fields.conversationId ?? null, fields.projectId ?? null,
    fields.providerId ?? null, fields.model ?? null, fields.nextRun ?? null, now, now,
  )
  return getSchedule(id)
}

function updateSchedule(id, patch) {
  const sets = []
  const values = []
  for (const [key, col] of Object.entries(FIELDS)) {
    if (!Object.hasOwn(patch, key)) continue
    sets.push(`${col} = ?`)
    values.push(toDb(key, patch[key]))
  }
  if (!sets.length) return getSchedule(id)
  sets.push('updated_at = ?')
  values.push(Date.now())
  getDb().prepare(`UPDATE chat_schedules SET ${sets.join(', ')} WHERE id = ?`).run(...values, id)
  return getSchedule(id)
}

function deleteSchedule(id) {
  return getDb().prepare('DELETE FROM chat_schedules WHERE id = ?').run(String(id || '')).changes > 0
}

/** Tâches actives dont l'échéance est passée. */
function dueSchedules(now = Date.now()) {
  return getDb()
    .prepare('SELECT * FROM chat_schedules WHERE enabled = 1 AND next_run IS NOT NULL AND next_run <= ? ORDER BY next_run ASC')
    .all(now)
    .map(rowToSchedule)
}

module.exports = { listSchedules, getSchedule, createSchedule, updateSchedule, deleteSchedule, dueSchedules }
