'use strict'

// Tâches planifiées du chat : une consigne (« fais-moi un résumé de l'actualité tech ») exécutée
// à heure fixe ou régulièrement, comme un message envoyé à Hector, dans une nouvelle
// conversation à chaque exécution ou toujours dans la même. Elles tournent tant que le
// serveur d'HectorLLM tourne ; une échéance manquée (application fermée) est rattrapée une
// fois au démarrage suivant.
//
// Fréquences : once (date + heure), hourly (minute), daily, weekdays, weekly (jour),
// monthly (jour du mois), cron (expression à 5 champs). Stockage : models/schedule.js.

const { randomUUID } = require('node:crypto')
const cron = require('./code/cron')
const dao = require('../models/schedule')

const FREQUENCIES = ['once', 'hourly', 'daily', 'weekdays', 'weekly', 'monthly', 'cron']
const TARGETS = ['new', 'same']
const MAX_TITLE = 80
const MAX_PROMPT = 8000
const MAX_SCHEDULES = 50
const TICK_MS = 30 * 1000
// Exécutions récentes gardées pour les notifications de l'interface.
const MAX_RUNS = 50

const WEEKDAYS = {
  dimanche: 0, lundi: 1, mardi: 2, mercredi: 3, jeudi: 4, vendredi: 5, samedi: 6,
  sunday: 0, monday: 1, tuesday: 2, wednesday: 3, thursday: 4, friday: 5, saturday: 6,
  dim: 0, lun: 1, mar: 2, mer: 3, jeu: 4, ven: 5, sam: 6, sun: 0, mon: 1, tue: 2, wed: 3, thu: 4, fri: 5, sat: 6,
}

const pad = (n) => String(n).padStart(2, '0')

class ScheduleError extends Error {}
const fail = (msg) => { throw new ScheduleError(msg) }

function parseTime(time, { required = true } = {}) {
  if (time == null || time === '') {
    if (required) fail('Heure manquante (format HH:MM, par exemple 08:30).')
    return { h: 0, m: 0 }
  }
  const m = /^\s*(\d{1,2})\s*[:hH]\s*(\d{2})?\s*$/.exec(String(time))
  if (!m) fail(`Heure invalide « ${time} » (format HH:MM, par exemple 08:30).`)
  const h = Number(m[1])
  const min = Number(m[2] || 0)
  if (h > 23 || min > 59) fail(`Heure invalide « ${time} ».`)
  return { h, m: min }
}

function parseWeekday(day) {
  if (Number.isInteger(day) && day >= 0 && day <= 7) return day % 7
  const key = String(day ?? '').trim().toLowerCase().normalize('NFD').replace(/[̀-ͯ]/g, '')
  if (/^[0-7]$/.test(key)) return Number(key) % 7
  if (Object.hasOwn(WEEKDAYS, key)) return WEEKDAYS[key]
  fail(`Jour de la semaine invalide « ${day ?? ''} » (lundi … dimanche).`)
}

/**
 * Fréquence (champs du formulaire ou de l'outil) → { cron, runAt }.
 * { frequency, time, weekday, day, date, cron }
 */
function normalizeFrequency(input = {}, now = Date.now()) {
  const frequency = String(input.frequency || (input.cron ? 'cron' : '')).trim()
  if (!FREQUENCIES.includes(frequency)) fail(`Fréquence inconnue « ${frequency} » (${FREQUENCIES.join(', ')}).`)
  if (frequency === 'once') {
    const dm = /^\s*(\d{4})-(\d{2})-(\d{2})\s*$/.exec(String(input.date || ''))
    if (!dm) fail('Date manquante ou invalide pour une exécution unique (format AAAA-MM-JJ).')
    const { h, m } = parseTime(input.time)
    const at = new Date(Number(dm[1]), Number(dm[2]) - 1, Number(dm[3]), h, m, 0, 0)
    if (Number.isNaN(at.getTime()) || at.getMonth() !== Number(dm[2]) - 1) fail(`Date invalide « ${input.date} ».`)
    if (at.getTime() <= now) fail(`Cette date est déjà passée (${formatDate(at.getTime())}).`)
    return { cron: null, runAt: at.getTime() }
  }
  if (frequency === 'cron') {
    const expr = String(input.cron || '').trim()
    if (!cron.isValidCron(expr)) {
      try { cron.parseCron(expr) } catch (err) { fail(`Expression cron invalide : ${err.message}`) }
      fail(`Expression cron invalide « ${expr} ».`)
    }
    return { cron: cron.cleanExpression(expr), runAt: null }
  }
  if (frequency === 'hourly') {
    const minute = input.time != null && input.time !== '' ? parseTime(input.time).m : Number.isInteger(input.minute) ? input.minute : 0
    if (minute < 0 || minute > 59) fail('Minute invalide (0 à 59).')
    return { cron: `${minute} * * * *`, runAt: null }
  }
  const { h, m } = parseTime(input.time)
  if (frequency === 'daily') return { cron: `${m} ${h} * * *`, runAt: null }
  if (frequency === 'weekdays') return { cron: `${m} ${h} * * 1-5`, runAt: null }
  if (frequency === 'weekly') return { cron: `${m} ${h} * * ${parseWeekday(input.weekday)}`, runAt: null }
  const day = Number(input.day)
  if (!Number.isInteger(day) || day < 1 || day > 31) fail('Jour du mois invalide (1 à 31).')
  return { cron: `${m} ${h} ${day} * *`, runAt: null }
}

const MONTHS = ['janvier', 'février', 'mars', 'avril', 'mai', 'juin', 'juillet', 'août', 'septembre', 'octobre', 'novembre', 'décembre']

function formatDate(ms) {
  const d = new Date(ms)
  return `le ${d.getDate() === 1 ? '1er' : d.getDate()} ${MONTHS[d.getMonth()]} ${d.getFullYear()} à ${pad(d.getHours())}:${pad(d.getMinutes())}`
}

/** Fréquence en français (« tous les jours à 08:00 », « le 12 décembre 2026 à 09:30 »). */
function describe(s) {
  if (s.runAt) return `une fois, ${formatDate(s.runAt)}`
  if (s.cron) {
    try { return cron.describeCron(s.cron, 'fr') } catch { return s.cron }
  }
  return 'sans échéance'
}

/** Prochaine exécution après `from` (null : aucune). */
function computeNext(s, from = Date.now()) {
  if (s.runAt) return s.runAt > from && !s.lastRun ? s.runAt : null
  if (s.cron) {
    try { return cron.nextRun(s.cron, from) } catch { return null }
  }
  return null
}

function cleanText(v, max, what) {
  if (typeof v !== 'string' || !v.trim()) fail(`${what} manquant.`)
  const t = v.trim()
  if (t.length > max) fail(`${what} trop long (${max} caractères au plus).`)
  return t
}

/** Corps de création (formulaire, outil du chat) → champs de la table. */
function prepareCreate(body = {}, now = Date.now()) {
  if (dao.listSchedules().length >= MAX_SCHEDULES) fail(`${MAX_SCHEDULES} tâches planifiées au plus : supprimez-en une d’abord.`)
  const title = cleanText(body.title, MAX_TITLE, 'Titre')
  const prompt = cleanText(body.prompt, MAX_PROMPT, 'Consigne')
  const target = body.target ?? 'new'
  if (!TARGETS.includes(target)) fail('Destination inconnue (new : une nouvelle conversation à chaque fois ; same : toujours la même).')
  const freq = normalizeFrequency(body, now)
  const fields = {
    title, prompt, ...freq, target,
    enabled: body.enabled !== false,
    providerId: typeof body.providerId === 'string' && body.providerId ? body.providerId : null,
    model: typeof body.model === 'string' && body.model ? body.model : null,
    projectId: typeof body.projectId === 'string' && body.projectId ? body.projectId : null,
  }
  fields.nextRun = fields.enabled ? computeNext(fields, now) : null
  return fields
}

function createSchedule(body, now = Date.now()) {
  return present(dao.createSchedule(prepareCreate(body, now)))
}

/** Modification partielle (titre, consigne, fréquence, activation, destination, modèle). */
function updateSchedule(id, body = {}, now = Date.now()) {
  const s = dao.getSchedule(id)
  if (!s) fail('Tâche planifiée introuvable.')
  const patch = {}
  if (body.title !== undefined) patch.title = cleanText(body.title, MAX_TITLE, 'Titre')
  if (body.prompt !== undefined) patch.prompt = cleanText(body.prompt, MAX_PROMPT, 'Consigne')
  if (body.target !== undefined) {
    if (!TARGETS.includes(body.target)) fail('Destination inconnue (new ou same).')
    patch.target = body.target
  }
  for (const k of ['providerId', 'model', 'projectId']) {
    if (body[k] !== undefined) patch[k] = typeof body[k] === 'string' && body[k] ? body[k] : null
  }
  const reschedule = ['frequency', 'time', 'weekday', 'day', 'date', 'cron'].some((k) => body[k] !== undefined)
  if (reschedule) Object.assign(patch, normalizeFrequency(body, now), { lastRun: null })
  if (body.enabled !== undefined) patch.enabled = body.enabled === true
  const merged = { ...s, ...patch }
  if (reschedule || body.enabled !== undefined) patch.nextRun = merged.enabled ? computeNext(merged, now) : null
  return present(dao.updateSchedule(id, patch))
}

/** Vue publique d'une tâche (description en français). */
function present(s) {
  if (!s) return null
  return { ...s, frequency: describe(s) }
}

function listSchedules() {
  return dao.listSchedules().map(present)
}

// --- Exécution ---------------------------------------------------------------------------------

const runs = [] // exécutions récentes : { id, scheduleId, title, status, conversationId, error, at }
let runSeq = 0
const running = new Set()
let queue = Promise.resolve()
let timer = null

function recordRun(entry) {
  runs.push({ id: ++runSeq, at: Date.now(), ...entry })
  while (runs.length > MAX_RUNS) runs.shift()
}

/** Exécutions récentes d'identifiant > since (notifications de l'interface). */
function recentRuns(since = 0) {
  return { runs: runs.filter((r) => r.id > since), last: runSeq }
}

function titleWithDate(title, at) {
  const d = new Date(at)
  return `${title} · ${pad(d.getDate())}/${pad(d.getMonth() + 1)} ${pad(d.getHours())}:${pad(d.getMinutes())}`
}

/** Collecteur d'un tour de chat sans client (voir runChatTurn). */
function collector() {
  const state = { text: '', error: null, done: false, closers: [] }
  return {
    state,
    start() {},
    send(event, data) {
      if (event === 'token' && typeof data?.token === 'string') state.text += data.token
      else if (event === 'error') state.error = String(data?.message || 'Erreur inconnue')
      else if (event === 'done') state.done = true
    },
    end() {},
    onClose(fn) { state.closers.push(fn) },
    destroyed: false,
  }
}

/** Exécute une tâche maintenant : conversation créée (ou reprise), consigne envoyée à Hector. */
async function runSchedule(id, { manual = false } = {}) {
  const s = dao.getSchedule(id)
  if (!s || running.has(id)) return null
  running.add(id)
  const startedAt = Date.now()
  const settings = require('../models/setting').loadSettings()
  const convo = require('../models/conversation')
  let conversationId = null
  let status = 'completed'
  let error = null
  try {
    const providerId = s.providerId || settings.activeProviderId
    const model = s.model || (s.providerId ? null : settings.activeModel)
    if (!providerId || !model) throw new Error('Aucun modèle choisi : choisissez un modèle dans les réglages ou pour cette tâche.')
    const existing = s.target === 'same' && s.conversationId ? convo.getConversation(s.conversationId) : null
    if (existing && !existing.closedAt) conversationId = existing.id
    else {
      conversationId = randomUUID()
      convo.createConversation({ id: conversationId, projectId: s.projectId, title: s.target === 'same' ? s.title : titleWithDate(s.title, startedAt), providerId, model })
    }
    const sink = collector()
    const { runChatTurn } = require('../endpoints/chat')
    const refused = await runChatTurn({
      conversationId,
      userMessageId: randomUUID(),
      assistantMessageId: randomUUID(),
      providerId,
      model,
      userContent: s.prompt,
      scheduledTask: { title: s.title, manual },
      keepTitle: true,
    }, sink)
    if (refused) throw new Error(refused.error)
    if (sink.state.error) throw new Error(sink.state.error)
  } catch (err) {
    status = 'failed'
    error = String(err?.message || err)
  } finally {
    running.delete(id)
  }
  const after = Date.now()
  const current = dao.getSchedule(id)
  if (current) {
    const patch = {
      lastRun: after, lastStatus: status, lastError: error, lastConversationId: conversationId,
      runCount: (current.runCount || 0) + 1,
    }
    if (current.target === 'same' && conversationId) patch.conversationId = conversationId
    // Exécution unique faite : la tâche reste listée, désactivée.
    if (current.runAt && !manual) Object.assign(patch, { enabled: false, nextRun: null })
    else if (current.enabled) patch.nextRun = computeNext({ ...current, lastRun: after }, after)
    dao.updateSchedule(id, patch)
  }
  recordRun({ scheduleId: id, title: s.title, status, conversationId, error })
  return { status, error, conversationId }
}

/** Lance (à la suite, une à la fois) les tâches arrivées à échéance. */
function tick(now = Date.now()) {
  let due = []
  try { due = dao.dueSchedules(now) } catch (err) { console.warn('[schedules] lecture impossible :', err.message); return queue }
  for (const s of due) {
    if (running.has(s.id)) continue
    // Échéance consommée tout de suite : un tick suivant ne relance pas la même.
    dao.updateSchedule(s.id, { nextRun: s.runAt ? null : computeNext(s, now) })
    queue = queue.then(() => runSchedule(s.id)).catch((err) => console.warn('[schedules] exécution en échec :', err.message))
  }
  return queue
}

/** Démarre le planificateur (une vérification toutes les 30 s ; rattrapage immédiat). */
function start({ intervalMs = TICK_MS } = {}) {
  if (timer) return
  timer = setInterval(() => tick(), intervalMs)
  timer.unref?.()
  setImmediate(() => tick())
}

function stop() {
  if (timer) clearInterval(timer)
  timer = null
}

/** File des exécutions (tests : attendre la fin). */
const idle = () => queue

module.exports = {
  FREQUENCIES, ScheduleError, normalizeFrequency, describe, computeNext, formatDate,
  createSchedule, updateSchedule, listSchedules, present, runSchedule, tick, start, stop, idle, recentRuns,
  deleteSchedule: (id) => dao.deleteSchedule(id),
  getSchedule: (id) => present(dao.getSchedule(id)),
}
