'use strict'

// Réveil d'une session Hector Code inactive, comme Claude Code : quand une tâche en
// arrière-plan se termine (ou qu'un moniteur émet), ou quand une tâche planifiée arrive à
// échéance, un tour « autonome » démarre sans message de l'utilisateur. Son message user
// (kind 'notification' ou 'scheduled') porte les <task-notification> ou la consigne
// planifiée ; l'interface l'affiche comme un message système.
//
// - Pendant un tour, rien ici : le moteur joint lui-même les notifications au prochain
//   résultat d'outil (ou au message de l'utilisateur au tour suivant).
// - Session libre : réveil après un court délai (les notifications proches sont regroupées).
// - Garde-fou : au plus MAX_WAKES réveils par fenêtre de WAKE_WINDOW_MS ; au-delà, les
//   notifications attendent le prochain message de l'utilisateur.
//
// Le démarrage effectif d'un tour (fournisseur, persistance, diffusion) est fourni par
// endpoints/code.js via setStarter() : ce module n'en dépend pas.

const runtime = require('./runtime')
const background = require('./background')

const WAKE_DELAY_MS = 400
const MAX_WAKES = 30
const WAKE_WINDOW_MS = 10 * 60 * 1000
const MAX_QUEUED_PROMPTS = 50

/** async (sessionId, { kind, text, display }) => { ok: boolean, busy?: boolean, skip?: boolean, error?: string } */
let starter = null
/** (sessionId, kind) => boolean : réveil permis (réglages, moteur de la session). */
let canWake = () => true
let initialized = false
const prompts = new Map() // sessionId → [{ kind, text, display, key }]
const timers = new Map() // sessionId → timer
const wakes = new Map() // sessionId → horodatages des réveils récents
const throttled = new Set() // sessions prévenues de la suspension des réveils

/**
 * Branche le démarreur de tours autonomes et s'abonne aux fins de tour et aux
 * notifications (idempotent).
 */
function setStarter(fn, { canWake: allow } = {}) {
  starter = typeof fn === 'function' ? fn : null
  canWake = typeof allow === 'function' ? allow : () => true
  if (initialized) return
  initialized = true
  runtime.onIdle((sessionId) => schedule(sessionId))
  background.onAnyNotify((_note, sessionId) => { if (sessionId) schedule(sessionId) })
}

/**
 * Dépose une demande autonome (tâche planifiée, itération de /loop) : exécutée dès que la
 * session est libre. `key` (facultatif) : une demande de même clé déjà en attente est remplacée.
 */
function enqueuePrompt(sessionId, { text, display = '', kind = 'scheduled', key = null, loadTools = null } = {}) {
  if (!sessionId || typeof text !== 'string' || !text.trim()) return false
  const queue = prompts.get(sessionId) || []
  const item = { kind, text, display: String(display || ''), key: key == null ? null : String(key) }
  if (Array.isArray(loadTools) && loadTools.length) item.loadTools = loadTools.filter((n) => typeof n === 'string')
  const i = item.key ? queue.findIndex((p) => p.key === item.key) : -1
  if (i !== -1) queue[i] = item
  else queue.push(item)
  if (queue.length > MAX_QUEUED_PROMPTS) queue.splice(0, queue.length - MAX_QUEUED_PROMPTS)
  prompts.set(sessionId, queue)
  schedule(sessionId)
  return true
}

/** Demandes autonomes en attente d'une session (copie). */
function pendingPrompts(sessionId) {
  return (prompts.get(sessionId) || []).map((p) => ({ ...p }))
}

/** Retire les demandes en attente qui satisfont `predicate` (toutes sans prédicat). */
function cancelPrompts(sessionId, predicate = null) {
  const queue = prompts.get(sessionId)
  if (!queue) return 0
  const kept = predicate ? queue.filter((p) => !predicate(p)) : []
  const removed = queue.length - kept.length
  if (kept.length) prompts.set(sessionId, kept)
  else prompts.delete(sessionId)
  return removed
}

function schedule(sessionId, delay = WAKE_DELAY_MS) {
  if (!sessionId || timers.has(sessionId)) return
  const timer = setTimeout(() => {
    timers.delete(sessionId)
    tryWake(sessionId).catch((err) => console.warn('[hector-code] réveil en échec :', err?.message || err))
  }, delay)
  timer.unref?.()
  timers.set(sessionId, timer)
}

function allowWake(sessionId) {
  const now = Date.now()
  const recent = (wakes.get(sessionId) || []).filter((t) => now - t < WAKE_WINDOW_MS)
  wakes.set(sessionId, recent)
  if (recent.length >= MAX_WAKES) return false
  recent.push(now)
  throttled.delete(sessionId)
  return true
}

function notice(sessionId, text) {
  try { runtime.emit(sessionId, { type: 'notice', level: 'warn', text }) } catch { /* facultatif */ }
}

/** Démarre un tour autonome si la session est libre et que quelque chose attend. */
async function tryWake(sessionId) {
  if (!starter || runtime.isBusy(sessionId)) return false
  const reg = background.peek(sessionId)
  const queue = prompts.get(sessionId) || []
  const permitted = (kind) => {
    try { return !!canWake(sessionId, kind) } catch { return false }
  }
  // Notifications sans réveil permis (réglage) : elles attendent le prochain message.
  const hasNotes = !!reg?.hasNotes() && permitted('notification')
  if (queue.length && !permitted(queue[0].kind || 'scheduled')) {
    prompts.delete(sessionId)
    queue.length = 0
  }
  if (!hasNotes && !queue.length) return false
  if (!allowWake(sessionId)) {
    if (!throttled.has(sessionId)) {
      throttled.add(sessionId)
      notice(sessionId, 'Réveils automatiques suspendus pour quelques minutes (trop de notifications en peu de temps) : elles seront transmises avec votre prochain message.')
    }
    return false
  }
  let input
  let notes = null
  let prompt = null
  if (hasNotes) {
    notes = reg.drain()
    input = { kind: 'notification', text: background.formatNotes(notes), display: background.displayNotes(notes) }
  } else {
    prompt = queue.shift()
    if (!queue.length) prompts.delete(sessionId)
    input = { kind: prompt.kind || 'scheduled', text: prompt.text, display: prompt.display, ...(prompt.loadTools ? { loadTools: prompt.loadTools } : {}) }
  }
  let result
  try {
    result = (await starter(sessionId, input)) || { ok: false }
  } catch (err) {
    result = { ok: false, error: err?.message || String(err) }
  }
  if (result.ok) return true
  // Pas de tour : les notifications restent pour le prochain tour (réveil plus tard ou
  // message de l'utilisateur) ; une demande planifiée est remise en tête si la session
  // était simplement occupée.
  if (notes) reg.restore(notes)
  if (prompt && (result.busy || result.skip)) {
    const q = prompts.get(sessionId) || []
    if (result.busy) q.unshift(prompt)
    if (q.length) prompts.set(sessionId, q)
  }
  if (!result.busy && !result.skip && result.error) notice(sessionId, `Réveil automatique impossible : ${result.error}`)
  return false
}

/** Oublie l'état de réveil d'une session (suppression). */
function forget(sessionId) {
  clearTimeout(timers.get(sessionId))
  timers.delete(sessionId)
  prompts.delete(sessionId)
  wakes.delete(sessionId)
  throttled.delete(sessionId)
}

module.exports = { setStarter, enqueuePrompt, pendingPrompts, cancelPrompts, schedule, tryWake, forget, MAX_WAKES, WAKE_WINDOW_MS }
