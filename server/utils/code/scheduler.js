'use strict'

// Planificateur des tâches de session de Hector Code (CronCreate / CronDelete / CronList,
// ScheduleWakeup et la commande /loop), comme Claude Code :
//
// - une tâche = { id (8 caractères), cron (5 champs, heure locale), prompt, recurring,
//   createdAt, expiresAt? (récurrente : création + 30 jours), lastFiredAt?, loop? (créée par
//   /loop) }, gardée dans `session.state.crons` (50 au plus par session) ;
// - à l'échéance, le prompt est confié à wake.enqueuePrompt (kind 'scheduled', clé
//   'cron:<id>') : il s'exécute dès que la session est libre, une seule fois même si
//   plusieurs échéances passent pendant un long tour ; aucune exécution manquée (serveur
//   arrêté) n'est rattrapée ;
// - une ponctuelle se supprime après son exécution ; une récurrente expire 30 jours après sa
//   création (sa première échéance à partir de l'expiration est la dernière, puis elle est
//   supprimée) ;
// - décalage déterministe par identifiant (pour étaler la charge) : une récurrente part en
//   retard d'au plus la moitié de l'écart jusqu'à l'échéance suivante, plafonné à 30 min
//   (aucun pour les fréquences de 5 min ou moins) ; une ponctuelle tombant pile sur :00 ou
//   :30 peut partir jusqu'à 90 s en avance ;
// - une minuterie par session vers la prochaine échéance (bornée à 2^31−1 ms, réarmée,
//   unref) ; une session supprimée est oubliée quand sa minuterie se déclenche (ou par
//   forget()) ;
// - ScheduleWakeup (/loop sans intervalle : le modèle choisit le délai de l'itération
//   suivante) : un réveil ponctuel gardé dans `session.state.loop` ({ prompt, reason,
//   delaySeconds, wakeAt, startedAt, lastWakeAt, stoppedAt }), enfilé avec la clé 'loop'.
//
// La liste des tâches est diffusée à l'interface (`{ type: 'crons', jobs }`) à la création,
// à la suppression et à chaque exécution.

const crypto = require('node:crypto')
const cron = require('./cron')

const MAX_JOBS = 50
const EXPIRY_MS = 30 * 24 * 3600 * 1000
const MAX_TIMER_MS = 2 ** 31 - 1
const MAX_DELAY_MS = 30 * 60 * 1000
const NO_JITTER_PERIOD_MS = 5 * 60 * 1000
const EARLY_MS = 90 * 1000
const WAKEUP_MIN_S = 60
const WAKEUP_MAX_S = 3600
const MAX_PROMPT_CHARS = 20000
const DISPLAY_CHARS = 200
const RETRY_MS = 60 * 1000

// --- Dépendances (injectables pour les tests) ------------------------------------------

const LOADERS = {
  now: () => () => Date.now(),
  setTimeout: () => (fn, ms) => setTimeout(fn, ms),
  clearTimeout: () => (handle) => clearTimeout(handle),
  sessions: () => require('../../models/codeSession'),
  wake: () => require('./wake'),
  runtime: () => require('./runtime'),
  loadSettings: () => () => require('../../models/setting').loadSettings(),
  commands: () => require('./commands'),
}
let overrides = {}

function dep(name) {
  return overrides[name] != null ? overrides[name] : LOADERS[name]()
}

/**
 * Remplace des dépendances (tests) : { now, setTimeout, clearTimeout, sessions, wake, runtime,
 * loadSettings, commands }. Fusionné avec les précédentes ; null rétablit celles par défaut.
 */
function setDeps(next) {
  overrides = next == null ? {} : { ...overrides, ...next }
}

const now = () => Number(dep('now')())

// --- État en mémoire ----------------------------------------------------------------------

const timers = new Map() // sessionId → { handle, at }
const plans = new Map() // sessionId → Map(jobId → { nominal, fireAt, final })
const wakeups = new Map() // sessionId → wakeAt (réveil ScheduleWakeup en attente)

// --- Utilitaires ----------------------------------------------------------------------------

function oneLine(text, max = DISPLAY_CHARS) {
  const s = String(text ?? '').replace(/\s+/g, ' ').trim()
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

/** Fraction déterministe dans [0, 1) tirée d'un identifiant (FNV-1a 32 bits). */
function fraction(id, salt = '') {
  let h = 0x811c9dc5
  for (const ch of `${salt}${id}`) {
    h ^= ch.codePointAt(0)
    h = Math.imul(h, 0x01000193) >>> 0
  }
  return h / 2 ** 32
}

function cronEnabled() {
  try { return dep('loadSettings')()?.code?.cron !== false } catch { return true }
}

const DAYS_EN = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']
const DAYS_FR = ['dim.', 'lun.', 'mar.', 'mer.', 'jeu.', 'ven.', 'sam.']
const MONTHS_FR = ['janv.', 'févr.', 'mars', 'avr.', 'mai', 'juin', 'juil.', 'août', 'sept.', 'oct.', 'nov.', 'déc.']
const pad = (n) => String(n).padStart(2, '0')

/** « Sat 2026-12-05 14:35 » (heure locale, pour le modèle). */
function formatLocal(ms, { seconds = false } = {}) {
  if (!Number.isFinite(ms)) return 'unknown'
  const d = new Date(ms)
  return `${DAYS_EN[d.getDay()]} ${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}${seconds ? `:${pad(d.getSeconds())}` : ''}`
}

/** « in 4 min », « in 2 h 10 min », « in 3 days » (pour le modèle). */
function formatRelative(ms, from = now()) {
  const diff = ms - from
  if (!Number.isFinite(diff)) return ''
  if (diff <= 0) return 'now'
  const s = Math.round(diff / 1000)
  if (s < 60) return `in ${s} s`
  const min = Math.round(s / 60)
  if (min < 60) return `in ${min} min`
  const h = Math.floor(min / 60)
  if (h < 48) return `in ${h} h${min % 60 ? ` ${min % 60} min` : ''}`
  return `in ${Math.round(h / 24)} days`
}

/** « sam. 5 déc. 14:35 » (heure locale, pour l'interface) ; l'année si elle diffère. */
function formatFr(ms, from = now()) {
  if (!Number.isFinite(ms)) return '—'
  const d = new Date(ms)
  const year = d.getFullYear() !== new Date(from).getFullYear() ? ` ${d.getFullYear()}` : ''
  return `${DAYS_FR[d.getDay()]} ${d.getDate()} ${MONTHS_FR[d.getMonth()]}${year} ${pad(d.getHours())}:${pad(d.getMinutes())}`
}

// --- Tâches : lecture, validation, écriture -----------------------------------------------

function validJob(job) {
  if (!job || typeof job !== 'object' || typeof job.id !== 'string' || !job.id) return false
  if (typeof job.prompt !== 'string' || !job.prompt.trim()) return false
  if (!Number.isFinite(Number(job.createdAt))) return false
  return cron.isValidCron(job.cron)
}

function jobsOf(state) {
  const list = state && Array.isArray(state.crons) ? state.crons : []
  return list.filter(validJob).map((j) => ({ ...j, recurring: j.recurring !== false, createdAt: Number(j.createdAt) }))
}

function getSession(sessionId) {
  try { return dep('sessions').getSession(sessionId) } catch { return undefined }
}

function requireSession(sessionId) {
  const session = sessionId ? getSession(sessionId) : null
  if (!session) throw new Error('Scheduled tasks need a saved session: this session was not found.')
  return session
}

/** Applique `fn(jobs) → jobs` à la liste persistée ; renvoie la nouvelle liste. */
function writeJobs(sessionId, fn) {
  let out = null
  dep('sessions').updateSessionState(sessionId, (state) => {
    out = fn(jobsOf(state))
    return { crons: out.length ? out : null }
  })
  return out || []
}

function newId(jobs) {
  const taken = new Set(jobs.map((j) => j.id))
  for (;;) {
    const id = crypto.randomBytes(4).toString('hex')
    if (!taken.has(id)) return id
  }
}

// --- Échéances et décalage -------------------------------------------------------------------

/** Retard d'une occurrence récurrente : moitié de l'écart jusqu'à la suivante, plafonné. */
function recurringDelay(job, nominal) {
  const following = cron.nextRun(job.cron, nominal)
  if (following == null) return 0
  const period = following - nominal
  if (period <= NO_JITTER_PERIOD_MS) return 0
  // Secondes entières : des heures d'exécution lisibles.
  return Math.floor((fraction(job.id) * Math.min(period / 2, MAX_DELAY_MS)) / 1000) * 1000
}

/** Avance d'une ponctuelle tombant pile sur :00 ou :30 (secondes entières). */
function oneShotAdvance(job, nominal) {
  const m = new Date(nominal).getMinutes()
  return m === 0 || m === 30 ? Math.floor((fraction(job.id, 'early') * EARLY_MS) / 1000) * 1000 : 0
}

/**
 * Prochaine exécution d'une tâche : { nominal (échéance cron), fireAt (avec décalage),
 * final (dernière exécution) } ou null. `after` : échéance nominale déjà traitée (exclue).
 */
function planFor(job, at = now(), after = null) {
  if (!cron.isValidCron(job.cron)) return null
  if (!job.recurring) {
    // Ponctuelle : la première échéance après la création, fixe.
    const nominal = cron.nextRun(job.cron, job.createdAt)
    if (nominal == null || (after != null && nominal <= after)) return null
    return { nominal, fireAt: Math.max(nominal - oneShotAdvance(job, nominal), job.createdAt), final: true }
  }
  let base = Math.max(job.createdAt || 0, Number(job.lastFiredAt) || 0, at - MAX_DELAY_MS - 60000, after ?? -Infinity)
  for (let i = 0; i < 200; i++) {
    const nominal = cron.nextRun(job.cron, base)
    if (nominal == null) return null
    const fireAt = nominal + recurringDelay(job, nominal)
    // Échéance dont l'heure (décalée) est passée — ou tombe à l'instant même où l'on vient de
    // traiter les échéances dues : manquée, pas de rattrapage.
    if (fireAt > at) return { nominal, fireAt, final: job.expiresAt != null && fireAt >= Number(job.expiresAt) }
    base = nominal
  }
  return null
}

/** Accorde les plans en mémoire avec la liste persistée (nouveaux calculés, disparus oubliés). */
function syncPlans(sessionId, jobs, at = now()) {
  let plan = plans.get(sessionId)
  if (!plan) plans.set(sessionId, (plan = new Map()))
  const ids = new Set(jobs.map((j) => j.id))
  for (const id of [...plan.keys()]) if (!ids.has(id)) plan.delete(id)
  for (const job of jobs) {
    if (plan.has(job.id)) continue
    const p = planFor(job, at)
    if (p) plan.set(job.id, p)
  }
  if (!plan.size) plans.delete(sessionId)
  return plan
}

/** Arme (ou désarme) la minuterie de la session vers sa prochaine échéance. */
function arm(sessionId, minDelay = 0) {
  const existing = timers.get(sessionId)
  if (existing) {
    try { dep('clearTimeout')(existing.handle) } catch { /* minuterie déjà partie */ }
    timers.delete(sessionId)
  }
  let at = Infinity
  for (const p of plans.get(sessionId)?.values() || []) if (p.fireAt < at) at = p.fireAt
  const wakeAt = wakeups.get(sessionId)
  if (wakeAt != null && wakeAt < at) at = wakeAt
  if (!Number.isFinite(at)) return null
  const delay = Math.min(Math.max(minDelay, at - now()), MAX_TIMER_MS)
  const handle = dep('setTimeout')(() => onTimer(sessionId), delay)
  handle?.unref?.()
  timers.set(sessionId, { handle, at })
  return at
}

function onTimer(sessionId) {
  timers.delete(sessionId)
  runDue(sessionId).catch((err) => {
    console.warn('[hector-code] tâche planifiée en échec :', err?.message || err)
    // Réessai plus tard plutôt qu'une boucle immédiate.
    if (!timers.has(sessionId)) arm(sessionId, RETRY_MS)
  })
}

// --- Vue publique et diffusion ----------------------------------------------------------------

const DAY_NAMES_FR = ['dimanche', 'lundi', 'mardi', 'mercredi', 'jeudi', 'vendredi', 'samedi']

/** « une fois, le samedi 6 décembre à 9 h » (l'année si elle diffère). */
function onceLabel(nominal, from = now()) {
  if (!Number.isFinite(nominal)) return 'une fois'
  const d = new Date(nominal)
  const year = d.getFullYear() !== new Date(from).getFullYear() ? ` ${d.getFullYear()}` : ''
  const h = d.getHours()
  const m = d.getMinutes()
  const time = m === 0 && h === 0 ? 'minuit' : m === 0 && h === 12 ? 'midi' : m === 0 ? `${h} h` : `${h} h ${pad(m)}`
  return `une fois, le ${DAY_NAMES_FR[d.getDay()]} ${d.getDate() === 1 ? '1er' : d.getDate()} ${cron.MONTHS_FR[d.getMonth()]}${year} à ${time}`
}

/** Forme CronList du contrat (+ expiresAt, lastFiredAt, loop). */
function publicJob(job, plan, at = now()) {
  return {
    id: job.id,
    cron: job.cron,
    schedule: job.recurring ? cron.describeCron(job.cron) : onceLabel(plan?.nominal ?? cron.nextRun(job.cron, job.createdAt), at),
    prompt: job.prompt,
    recurring: job.recurring,
    nextRun: plan ? plan.fireAt : null,
    createdAt: job.createdAt,
    expiresAt: job.expiresAt ?? null,
    lastFiredAt: job.lastFiredAt ?? null,
    loop: !!job.loop,
  }
}

/** Tâches planifiées d'une session (forme CronList), de la plus proche à la plus lointaine. */
function listJobs(sessionId) {
  const session = getSession(sessionId)
  if (!session) return []
  const at = now()
  const jobs = jobsOf(session.state)
  const plan = syncPlans(sessionId, jobs, at)
  if (!timers.has(sessionId) && (plans.has(sessionId) || wakeups.has(sessionId))) arm(sessionId)
  return jobs
    .map((j) => publicJob(j, plan.get(j.id), at))
    .sort((a, b) => (a.nextRun ?? Infinity) - (b.nextRun ?? Infinity) || a.createdAt - b.createdAt)
}

function emitJobs(sessionId, emit = null) {
  const event = { type: 'crons', jobs: listJobs(sessionId) }
  try {
    if (typeof emit === 'function') emit(event)
    else dep('runtime').emit(sessionId, event)
  } catch { /* diffusion facultative */ }
}

// --- Création, suppression -------------------------------------------------------------------

/**
 * Crée une tâche planifiée. Lève une Error (anglais, actionnable) si l'expression est
 * invalide, le prompt vide ou la limite de 50 tâches atteinte.
 * @returns la tâche (forme CronList)
 */
function createJob(sessionId, { cron: expr, prompt, recurring = true, loop = false } = {}, { emit = null } = {}) {
  const session = requireSession(sessionId)
  const spec = cron.parseCron(expr)
  const text = String(prompt ?? '').trim()
  if (!text) throw new Error('The prompt is empty: give the complete instruction to run at each scheduled time.')
  if (text.length > MAX_PROMPT_CHARS) throw new Error(`The prompt is too long (${text.length} characters, maximum ${MAX_PROMPT_CHARS}). Shorten it, or put the details in a file and ask to read it.`)
  const at = now()
  if (cron.nextRun(spec, at) == null) {
    throw new Error(`The cron expression "${spec.expr}" never matches a date (e.g. February 30). Check the day-of-month and month fields.`)
  }
  const existing = jobsOf(session.state)
  if (existing.length >= MAX_JOBS) {
    throw new Error(`This session already has ${MAX_JOBS} scheduled jobs (the maximum). Delete some with CronDelete (CronList shows them) before creating another.`)
  }
  const job = { id: newId(existing), cron: spec.expr, prompt: text, recurring: recurring !== false, createdAt: at }
  if (job.recurring) job.expiresAt = at + EXPIRY_MS
  if (loop) job.loop = true
  const jobs = writeJobs(sessionId, (list) => [...list.filter((j) => j.id !== job.id), job])
  syncPlans(sessionId, jobs, at)
  arm(sessionId)
  emitJobs(sessionId, emit)
  return publicJob(job, plans.get(sessionId)?.get(job.id), at)
}

/** Identifiant tolérant : espaces, guillemets, « # », casse. */
function normalizeId(id) {
  return String(id ?? '').trim().replace(/^["'`#]+|["'`]+$/g, '').trim().toLowerCase()
}

/** Supprime une tâche ; renvoie la tâche supprimée (forme CronList) ou null si elle n'existe pas. */
function deleteJob(sessionId, id, { emit = null } = {}) {
  const session = getSession(sessionId)
  if (!session) return null
  const key = normalizeId(id)
  const found = key ? jobsOf(session.state).find((j) => j.id.toLowerCase() === key) : null
  if (!found) return null
  const jobs = writeJobs(sessionId, (list) => list.filter((j) => j.id !== found.id))
  plans.get(sessionId)?.delete(found.id)
  try { dep('wake').cancelPrompts(sessionId, (p) => p.key === `cron:${found.id}`) } catch { /* rien en attente */ }
  syncPlans(sessionId, jobs)
  arm(sessionId)
  emitJobs(sessionId, emit)
  return publicJob(found, null)
}

/** Tâche (forme CronList) par identifiant, ou null. */
function getJob(sessionId, id) {
  const key = normalizeId(id)
  return listJobs(sessionId).find((j) => j.id.toLowerCase() === key) || null
}

// --- Exécution ---------------------------------------------------------------------------------

/**
 * Prompt réellement envoyé : une commande à prompt (« /review », commande personnalisée,
 * skill…) est développée à chaque exécution, comme si l'utilisateur la tapait.
 */
async function expandPrompt(session, prompt) {
  return (await expandCommand(session, prompt)).text
}

/** Comme expandPrompt, avec les outils différés que la commande précharge (ex. /review). */
async function expandCommand(session, prompt) {
  const text = String(prompt || '')
  const m = /^\/([^\s/]\S*)/.exec(text)
  if (!m || ['loop', 'crons'].includes(m[1].toLowerCase())) return { text, loadTools: null }
  try {
    let settings = {}
    try { settings = dep('loadSettings')() || {} } catch { /* réglages par défaut */ }
    const r = await dep('commands').resolveInput(text, { root: session.root, session, settings, info: {} })
    if (r && r.type === 'prompt' && typeof r.text === 'string' && r.text.trim()) return { text: r.text, loadTools: Array.isArray(r.loadTools) ? r.loadTools : null }
  } catch { /* prompt envoyé tel quel */ }
  return { text, loadTools: null }
}

function scheduledText(text, job, { next, final }) {
  const where = `job ${job.id}: ${job.recurring ? cron.describeCron(job.cron, 'en') : 'one-shot'}, cron "${job.cron}"${job.loop ? ', started by the user with /loop' : ''}`
  const lines = [`This prompt was scheduled with CronCreate (${where}) and started automatically; the user may not be watching. Do the task, then end with a short summary of what you did or found.`]
  if (!job.recurring) lines.push('This was a one-shot job: it has been deleted.')
  else if (final) lines.push(`This was the last run: recurring jobs expire 30 days after creation, so job ${job.id} has been deleted. If the user still needs it, create it again with CronCreate.`)
  else {
    if (next) lines.push(`It runs again ${formatLocal(next.fireAt)} (${formatRelative(next.fireAt)}).`)
    lines.push(job.loop ? `To stop it, the user types /loop stop (or you call CronDelete with id "${job.id}").` : `To stop it, call CronDelete with id "${job.id}".`)
  }
  return `${text}\n\n<system-reminder>\n${lines.join(' ')}\n</system-reminder>`
}

function loopText(text, loop) {
  const why = String(loop.reason || '').trim()
  return `${text}\n\n<system-reminder>\nSelf-paced /loop iteration: you scheduled this wakeup with ScheduleWakeup${why ? ` (reason: ${why})` : ''}. Do this iteration now; the user may not be watching. At the end, call ScheduleWakeup again with the same prompt and a delaySeconds chosen from what you are waiting for, or with stop: true if the task is finished or there is nothing left to watch.\n</system-reminder>`
}

function enqueue(sessionId, item) {
  try { return dep('wake').enqueuePrompt(sessionId, item) } catch (err) {
    console.warn('[hector-code] tâche planifiée non transmise :', err?.message || err)
    return false
  }
}

/**
 * Traite les échéances passées d'une session (appelé par sa minuterie) : enfile les prompts,
 * met à jour ou supprime les tâches, rediffuse la liste et réarme la minuterie.
 * @returns {Promise<{ fired: string[], loop: boolean, enabled: boolean }>}
 */
async function runDue(sessionId) {
  const session = getSession(sessionId)
  if (session === null) {
    // Session supprimée : plus rien à planifier pour elle.
    forget(sessionId)
    return { fired: [], loop: false, enabled: false }
  }
  if (!session) throw new Error('base des sessions indisponible')
  const at = now()
  const enabled = cronEnabled()
  const jobs = jobsOf(session.state)
  const plan = syncPlans(sessionId, jobs, at)
  const due = jobs
    .filter((j) => plan.get(j.id) && plan.get(j.id).fireAt <= at)
    .sort((a, b) => plan.get(a.id).fireAt - plan.get(b.id).fireAt)
  const fired = []
  if (due.length) {
    const removed = new Set()
    const fires = new Set()
    for (const job of due) {
      const p = plan.get(job.id)
      plan.delete(job.id)
      let next = null
      if (!job.recurring || p.final) removed.add(job.id)
      else {
        const updated = enabled ? { ...job, lastFiredAt: at } : job
        if (enabled) fires.add(job.id)
        next = planFor(updated, at, p.nominal)
        if (next) plan.set(job.id, next)
        else removed.add(job.id)
      }
      fired.push({ job, next, final: removed.has(job.id) && job.recurring })
    }
    if (!plan.size) plans.delete(sessionId)
    writeJobs(sessionId, (list) => list
      .filter((j) => !removed.has(j.id))
      .map((j) => (fires.has(j.id) ? { ...j, lastFiredAt: at } : j)))
  }
  // Réveil d'une boucle auto-cadencée (ScheduleWakeup).
  let loop = null
  const wakeAt = wakeups.get(sessionId)
  if (wakeAt != null && wakeAt <= at) {
    wakeups.delete(sessionId)
    const current = session.state?.loop && typeof session.state.loop === 'object' ? session.state.loop : {}
    if (typeof current.prompt === 'string' && current.prompt.trim()) loop = current
    dep('sessions').updateSessionState(sessionId, (state) => {
      const l = state.loop && typeof state.loop === 'object' ? { ...state.loop } : {}
      delete l.wakeAt
      return { loop: { ...l, lastWakeAt: at } }
    })
  }
  arm(sessionId)
  if (fired.length) emitJobs(sessionId)
  if (enabled) {
    for (const f of fired) {
      const { text, loadTools } = await expandCommand(session, f.job.prompt)
      enqueue(sessionId, {
        kind: 'scheduled',
        text: scheduledText(text, f.job, f),
        display: `⏰ ${oneLine(f.job.prompt)}`,
        key: `cron:${f.job.id}`,
        ...(loadTools ? { loadTools } : {}),
      })
    }
    if (loop) {
      const { text, loadTools } = await expandCommand(session, loop.prompt)
      // Itération de boucle auto-cadencée : ScheduleWakeup préchargé (l'itération doit le rappeler).
      enqueue(sessionId, { kind: 'scheduled', text: loopText(text, loop), display: `⏰ ${oneLine(loop.prompt)}`, key: 'loop', loadTools: [...new Set(['ScheduleWakeup', ...(loadTools || [])])] })
    }
  }
  return { fired: fired.map((f) => f.job.id), loop: !!loop, enabled }
}

// --- ScheduleWakeup et boucles ------------------------------------------------------------------

function loopState(session) {
  const l = session?.state?.loop
  return l && typeof l === 'object' ? l : {}
}

/** Début du tour en cours (création du message user qui l'a lancé), ou null. */
function turnStartedAt(sessionId, messageId) {
  if (!messageId) return null
  try {
    const m = dep('sessions').getMessage(sessionId, messageId)
    return Number.isFinite(Number(m?.createdAt)) ? Number(m.createdAt) : null
  } catch { return null }
}

/**
 * Programme (ou arrête) l'itération suivante d'une boucle auto-cadencée.
 * - stop: true → { stopped: true, cancelled } : réveil en attente et prompts 'loop' annulés ;
 * - boucle arrêtée par l'utilisateur pendant ce tour (stoppedAt ≥ turnStartedAt) → { refused: true } ;
 * - sinon → { wakeAt, delaySeconds, requested, clamped, previous, prompt, reason }.
 */
function scheduleWakeup(sessionId, { delaySeconds, prompt, reason = '', stop = false, turnStartedAt: turnStart = null } = {}) {
  const session = requireSession(sessionId)
  const at = now()
  const loop = loopState(session)
  const wake = dep('wake')
  if (stop) {
    const had = wakeups.has(sessionId) || loop.wakeAt != null
    wakeups.delete(sessionId)
    let cancelled = 0
    try { cancelled = wake.cancelPrompts(sessionId, (p) => p.key === 'loop') || 0 } catch { /* rien en attente */ }
    dep('sessions').updateSessionState(sessionId, { loop: { stoppedAt: at } })
    arm(sessionId)
    return { stopped: true, cancelled: had || cancelled > 0 }
  }
  if (loop.stoppedAt != null && turnStart != null && Number(loop.stoppedAt) >= turnStart) {
    return { refused: true, stoppedAt: Number(loop.stoppedAt) }
  }
  const requested = Number(delaySeconds)
  if (!Number.isFinite(requested)) throw new Error(`delaySeconds must be a number of seconds between ${WAKEUP_MIN_S} and ${WAKEUP_MAX_S}.`)
  const delay = Math.min(WAKEUP_MAX_S, Math.max(WAKEUP_MIN_S, Math.round(requested)))
  const text = String(prompt ?? '').trim() || String(loop.prompt || '').trim()
  if (!text) throw new Error('The prompt is empty: pass the prompt to run at the next iteration (the same prompt as this one).')
  if (text.length > MAX_PROMPT_CHARS) throw new Error(`The prompt is too long (${text.length} characters, maximum ${MAX_PROMPT_CHARS}).`)
  const wakeAt = at + delay * 1000
  const previous = wakeups.has(sessionId) ? wakeups.get(sessionId) : null
  wakeups.set(sessionId, wakeAt)
  // Une itération déjà en file serait un doublon de celle qu'on programme.
  try { wake.cancelPrompts(sessionId, (p) => p.key === 'loop') } catch { /* rien en attente */ }
  const why = String(reason ?? '').trim()
  dep('sessions').updateSessionState(sessionId, {
    loop: {
      prompt: text,
      reason: why,
      delaySeconds: delay,
      wakeAt,
      startedAt: Number(loop.startedAt) || at,
      ...(loop.lastWakeAt != null ? { lastWakeAt: loop.lastWakeAt } : {}),
    },
  })
  arm(sessionId)
  return { wakeAt, delaySeconds: delay, requested, clamped: delay !== requested, previous, prompt: text, reason: why }
}

/** Réveil ScheduleWakeup en attente : { wakeAt, prompt, reason, delaySeconds } ou null. */
function pendingWakeup(sessionId) {
  const session = getSession(sessionId)
  if (!session) return null
  const loop = loopState(session)
  const wakeAt = wakeups.has(sessionId) ? wakeups.get(sessionId) : Number(loop.wakeAt)
  if (!Number.isFinite(wakeAt)) return null
  return { wakeAt, prompt: loop.prompt || '', reason: loop.reason || '', delaySeconds: loop.delaySeconds ?? null }
}

/** Démarre une boucle auto-cadencée (/loop sans intervalle) : remplace un réveil en attente. */
function startDynamicLoop(sessionId, prompt) {
  requireSession(sessionId)
  wakeups.delete(sessionId)
  try { dep('wake').cancelPrompts(sessionId, (p) => p.key === 'loop') } catch { /* rien en attente */ }
  dep('sessions').updateSessionState(sessionId, { loop: { prompt: String(prompt || '').trim(), startedAt: now() } })
  arm(sessionId)
}

/**
 * Arrête les boucles de la session (/loop stop) : tâches créées par /loop, réveil
 * ScheduleWakeup en attente et prompts déjà en file.
 * @returns {{ jobs: object[], wakeup: object|null, cancelled: number }}
 */
function stopLoop(sessionId, { emit = null } = {}) {
  const session = getSession(sessionId)
  if (!session) return { jobs: [], wakeup: null, cancelled: 0 }
  const at = now()
  const loopJobs = jobsOf(session.state).filter((j) => j.loop)
  const wakeup = pendingWakeup(sessionId)
  const ids = new Set(loopJobs.map((j) => j.id))
  if (loopJobs.length) {
    writeJobs(sessionId, (list) => list.filter((j) => !ids.has(j.id)))
    for (const id of ids) plans.get(sessionId)?.delete(id)
  }
  wakeups.delete(sessionId)
  let cancelled = 0
  try { cancelled = dep('wake').cancelPrompts(sessionId, (p) => p.key === 'loop' || [...ids].some((id) => p.key === `cron:${id}`)) || 0 } catch { /* rien en attente */ }
  dep('sessions').updateSessionState(sessionId, { loop: { stoppedAt: at } })
  arm(sessionId)
  if (loopJobs.length) emitJobs(sessionId, emit)
  return { jobs: loopJobs.map((j) => publicJob(j, null, at)), wakeup, cancelled }
}

// --- Démarrage et oubli ----------------------------------------------------------------------

/** Tâche à retirer au démarrage : ponctuelle passée, récurrente expirée, cron invalide. */
function expiredAtStart(job, at) {
  if (!job.recurring) {
    const nominal = cron.nextRun(job.cron, job.createdAt)
    return nominal == null || nominal <= at
  }
  return job.expiresAt != null && Number(job.expiresAt) <= at
}

/**
 * Recharge les tâches de toutes les sessions (démarrage du serveur) : retire les ponctuelles
 * passées, les récurrentes expirées et les réveils manqués (pas de rattrapage), puis arme
 * les minuteries. Idempotent.
 * @returns {{ sessions: number, jobs: number, removed: number }}
 */
function init() {
  for (const t of timers.values()) {
    try { dep('clearTimeout')(t.handle) } catch { /* déjà partie */ }
  }
  timers.clear()
  plans.clear()
  wakeups.clear()
  let list = []
  try { list = dep('sessions').listSessions() } catch (err) {
    console.warn('[hector-code] tâches planifiées non rechargées :', err?.message || err)
    return { sessions: 0, jobs: 0, removed: 0 }
  }
  const at = now()
  const summary = { sessions: 0, jobs: 0, removed: 0 }
  for (const session of list) {
    const state = session?.state || {}
    const raw = Array.isArray(state.crons) ? state.crons : []
    const loop = state.loop && typeof state.loop === 'object' ? state.loop : null
    if (!raw.length && loop?.wakeAt == null) continue
    const keep = jobsOf(state).filter((j) => !expiredAtStart(j, at))
    const dropped = raw.length - keep.length
    const missedWakeup = loop?.wakeAt != null && !(Number(loop.wakeAt) > at)
    if (loop?.wakeAt != null && !missedWakeup) wakeups.set(session.id, Number(loop.wakeAt))
    if (dropped || missedWakeup) {
      try {
        const ids = new Set(keep.map((j) => j.id))
        dep('sessions').updateSessionState(session.id, (current) => {
          const patch = {}
          if (dropped) {
            const kept = jobsOf(current).filter((j) => ids.has(j.id))
            patch.crons = kept.length ? kept : null
          }
          if (missedWakeup) {
            const l = { ...(current.loop || {}) }
            delete l.wakeAt
            patch.loop = l
          }
          return patch
        })
      } catch (err) {
        console.warn('[hector-code] tâches planifiées non nettoyées :', err?.message || err)
      }
    }
    summary.removed += dropped
    if (keep.length || wakeups.has(session.id)) summary.sessions++
    summary.jobs += keep.length
    syncPlans(session.id, keep, at)
    arm(session.id)
  }
  return summary
}

/** Oublie une session (suppression) : minuterie désarmée, plans et réveil en mémoire effacés. */
function forget(sessionId) {
  const t = timers.get(sessionId)
  if (t) {
    try { dep('clearTimeout')(t.handle) } catch { /* déjà partie */ }
  }
  timers.delete(sessionId)
  plans.delete(sessionId)
  wakeups.delete(sessionId)
}

/** Échéance de la minuterie armée pour une session (tests, diagnostic), ou null. */
function timerAt(sessionId) {
  return timers.get(sessionId)?.at ?? null
}

// --- /loop : intervalles -------------------------------------------------------------------------

// Intervalles exprimables exactement en cron (minutes) : diviseurs de 60, diviseurs de 24 h,
// un jour, une semaine.
const CLEAN_MINUTES = [1, 2, 3, 4, 5, 6, 10, 12, 15, 20, 30, 60, 120, 180, 240, 360, 480, 720, 1440, 10080]

const UNITS = [
  { re: /^(s|sec|secs|seconds?|secondes?)$/i, seconds: 1 },
  { re: /^(m|mn|min|mins|minutes?)$/i, seconds: 60 },
  { re: /^(h|hr|hrs|hours?|heures?)$/i, seconds: 3600 },
  { re: /^(d|j|days?|jours?)$/i, seconds: 86400 },
  { re: /^(w|wk|weeks?|semaines?)$/i, seconds: 604800 },
]
const UNIT_WORDS = 's|sec|secs|seconds?|secondes?|m|mn|min|mins|minutes?|h|hr|hrs|hours?|heures?|d|j|days?|jours?|w|wk|weeks?|semaines?'

function unitSeconds(word) {
  return UNITS.find((u) => u.re.test(word))?.seconds ?? null
}

/** « 5m », « 30s », « 2 h », « 1d » → secondes, ou null. */
function parseInterval(text) {
  const m = new RegExp(`^(\\d+(?:[.,]\\d+)?)\\s*(${UNIT_WORDS})$`, 'i').exec(String(text || '').trim())
  if (!m) return null
  const n = Number(m[1].replace(',', '.'))
  const unit = unitSeconds(m[2])
  return n > 0 && unit ? n * unit : null
}

/** « 5 minutes », « 2 heures », « 1 jour », « 1 semaine » (interface). */
function intervalLabel(minutes) {
  if (minutes % 10080 === 0) return minutes === 10080 ? '1 semaine' : `${minutes / 10080} semaines`
  if (minutes % 1440 === 0) return minutes === 1440 ? '1 jour' : `${minutes / 1440} jours`
  if (minutes % 60 === 0) return minutes === 60 ? '1 heure' : `${minutes / 60} heures`
  return minutes === 1 ? '1 minute' : `${minutes} minutes`
}

/**
 * Intervalle (secondes) → cron : arrondi au plus proche intervalle exprimable exactement
 * (égalité : le plus long). `at` fixe le jour d'une boucle hebdomadaire.
 * @returns {{ cron, minutes, requestedSeconds, rounded: boolean, label }}
 */
function intervalToCron(seconds, at = now()) {
  const wanted = Math.max(1, seconds / 60)
  let best = CLEAN_MINUTES[0]
  for (const c of CLEAN_MINUTES) {
    if (Math.abs(c - wanted) < Math.abs(best - wanted) || Math.abs(c - wanted) === Math.abs(best - wanted)) best = c
    if (c > wanted) break
  }
  const minutes = best
  let expr
  if (minutes < 60) expr = minutes === 1 ? '* * * * *' : `*/${minutes} * * * *`
  else if (minutes === 60) expr = '0 * * * *'
  else if (minutes < 1440) expr = `0 */${minutes / 60} * * *`
  else if (minutes === 1440) expr = '0 0 * * *'
  else expr = `0 0 * * ${new Date(at).getDay()}`
  return { cron: expr, minutes, requestedSeconds: seconds, rounded: minutes * 60 !== seconds, label: intervalLabel(minutes) }
}

/**
 * Sépare l'intervalle du prompt de /loop : en tête (« 5m vérifie », « 5 min vérifie ») ou
 * en fin (« vérifie every 5 minutes », « vérifie toutes les 2 heures », « … chaque jour »).
 * @returns {{ seconds: number|null, prompt: string, raw: string|null }}
 */
function splitLoopArgs(args) {
  const text = String(args || '').trim()
  const lead = /^(\S+)(?:\s+([\s\S]*))?$/.exec(text)
  if (lead) {
    const seconds = parseInterval(lead[1])
    if (seconds) return { seconds, prompt: (lead[2] || '').trim(), raw: lead[1] }
    const two = new RegExp(`^(\\d+(?:[.,]\\d+)?)\\s+(${UNIT_WORDS})(?:\\s+([\\s\\S]*))?$`, 'i').exec(text)
    if (two) return { seconds: parseInterval(`${two[1]}${two[2]}`), prompt: (two[3] || '').trim(), raw: `${two[1]} ${two[2]}` }
  }
  const trail = new RegExp(`^([\\s\\S]*?)[\\s,;]+(?:every|each|toutes?\\s+les|tous\\s+les|chaque)\\s+(?:(\\d+(?:[.,]\\d+)?)\\s*)?(${UNIT_WORDS})\\.?$`, 'i').exec(text)
  if (trail && trail[1].trim()) {
    const seconds = parseInterval(`${trail[2] || '1'}${trail[3]}`)
    if (seconds) return { seconds, prompt: trail[1].trim(), raw: `${trail[2] ? `${trail[2]} ` : ''}${trail[3]}` }
  }
  return { seconds: null, prompt: text, raw: null }
}

/**
 * Expression d'un outil tolérée : une expression cron, ou un intervalle (« 5m », « every 2
 * hours ») converti. → { cron, note } (note anglaise si conversion ou arrondi).
 */
function looseCron(value) {
  const text = cron.cleanExpression(value)
  if (cron.isValidCron(text)) return { cron: text, note: null }
  const m = new RegExp(`^(?:every|each)?\\s*(\\d+(?:[.,]\\d+)?)?\\s*(${UNIT_WORDS})$`, 'i').exec(text)
  const seconds = m ? parseInterval(`${m[1] || '1'}${m[2]}`) : null
  if (!seconds) return { cron: text, note: null }
  const conv = intervalToCron(seconds)
  const note = `The interval "${text}" was converted to the cron expression "${conv.cron}"${conv.rounded ? ` (rounded to every ${conv.minutes} minute${conv.minutes > 1 ? 's' : ''}, the nearest interval cron can express exactly)` : ''}.`
  return { cron: conv.cron, note }
}

// --- Greffon de commandes : /loop, /crons ----------------------------------------------------

function cell(text) {
  return String(text ?? '').replace(/\|/g, '\\|').replace(/\s+/g, ' ').trim()
}

function sessionError() {
  return { type: 'error', message: 'Cette commande demande une session Hector Code ouverte.' }
}

function settingsOf(ctx) {
  if (ctx?.settings && typeof ctx.settings === 'object') return ctx.settings
  try { return dep('loadSettings')() || {} } catch { return {} }
}

const LOOP_USAGE = [
  '**/loop** — répéter un prompt dans cette session',
  '',
  '- `/loop 5m <prompt>` : toutes les 5 minutes (unités : s, m, h, d ; l’intervalle est arrondi au plus proche exprimable en cron) ; l’intervalle peut aussi finir le prompt (« … toutes les 2 heures »).',
  '- `/loop <prompt>` : Hector choisit lui-même le délai avant chaque itération (outil ScheduleWakeup) et arrête la boucle quand le travail est fini.',
  '- `/loop stop` : arrêter les boucles de la session.',
  '',
  'Une commande peut servir de prompt (`/loop 30m /review`). Les itérations s’exécutent quand la session est inactive, tant que HectorLLM tourne ; une boucle à intervalle expire au bout de 30 jours. `/crons` liste les tâches planifiées.',
].join('\n')

function loopStatus(sessionId) {
  const jobs = listJobs(sessionId).filter((j) => j.loop)
  const wakeup = pendingWakeup(sessionId)
  const lines = []
  for (const j of jobs) lines.push(`- \`${j.id}\` ${j.schedule} — prochaine itération ${formatFr(j.nextRun)} : ${cell(oneLine(j.prompt, 80))}`)
  if (wakeup) lines.push(`- boucle auto-cadencée — prochaine itération ${formatFr(wakeup.wakeAt)}${wakeup.reason ? ` (${cell(wakeup.reason)})` : ''} : ${cell(oneLine(wakeup.prompt, 80))}`)
  return lines.length ? `**Boucles actives**\n\n${lines.join('\n')}` : 'Aucune boucle active dans cette session.'
}

async function resolveLoop(args, ctx = {}) {
  const session = ctx.session
  if (!session?.id) return sessionError()
  // Session Claude Code : erreur sans effet ; le point d'entrée transmet alors la saisie telle
  // quelle à Claude Code, qui a son propre /loop.
  if (session.engine === 'claude-code') return { type: 'error', message: '/loop est géré par Claude Code dans cette session.' }
  const text = String(args || '').trim()
  const runtime = dep('runtime')
  if (/^(stop|off|arr[eê]t(er)?|cancel|annuler|end|fin)$/i.test(text)) {
    const r = stopLoop(session.id)
    if (!r.jobs.length && !r.wakeup && !r.cancelled) return { type: 'info', markdown: 'Aucune boucle active dans cette session.' }
    const parts = []
    for (const j of r.jobs) parts.push(`- tâche \`${j.id}\` supprimée (${j.schedule}) : ${cell(oneLine(j.prompt, 80))}`)
    if (r.wakeup) parts.push(`- itération prévue ${formatFr(r.wakeup.wakeAt)} annulée : ${cell(oneLine(r.wakeup.prompt, 80))}`)
    else if (r.cancelled) parts.push('- itération en attente annulée')
    let busy = false
    try { busy = !!runtime.isBusy(session.id) } catch { /* inconnu */ }
    if (busy) parts.push('', 'L’itération en cours se termine normalement ; aucune autre ne sera programmée.')
    return { type: 'info', markdown: `**Boucle arrêtée**\n\n${parts.join('\n')}` }
  }
  if (!text) return { type: 'info', markdown: `${LOOP_USAGE}\n\n${loopStatus(session.id)}` }
  if (settingsOf(ctx).code?.cron === false) return { type: 'error', message: 'Les tâches planifiées sont désactivées (Réglages › Hector Code) : /loop est indisponible.' }
  let busy = false
  try { busy = !!runtime.isBusy(session.id) } catch { /* inconnu */ }
  if (busy) return { type: 'error', message: 'Un tour est en cours : relancez /loop quand il sera terminé (ou interrompez-le).' }

  const { seconds, prompt, raw } = splitLoopArgs(text)
  if (!prompt) return { type: 'error', message: `Indiquez le prompt à répéter après l’intervalle (par exemple : /loop ${raw || '5m'} vérifie le déploiement).` }
  if (/^\/loop(\s|$)/i.test(prompt)) return { type: 'error', message: '/loop ne peut pas répéter /loop.' }
  const display = `/loop ${text}`
  let expanded = prompt
  if (/^\/[^\s/]/.test(prompt)) {
    try {
      const r = await dep('commands').resolveInput(prompt, { ...ctx, session })
      if (r?.type === 'prompt' && typeof r.text === 'string' && r.text.trim()) expanded = r.text
      else if (r?.type === 'error') return { type: 'error', message: `/loop : ${r.message}` }
      else if (r && r.type !== 'prompt') return { type: 'error', message: `/loop ne peut répéter qu’un prompt ou une commande qui produit un prompt (${prompt.split(/\s/)[0]} n’en produit pas).` }
    } catch { /* prompt envoyé tel quel */ }
  }

  if (seconds == null) {
    startDynamicLoop(session.id, prompt)
    const reminder = [
      'The user started a self-paced loop with /loop: do this task now, then repeat it at intervals you choose.',
      'At the end of EVERY iteration, call ScheduleWakeup with:',
      `- prompt: ${JSON.stringify(prompt)} (the same prompt, verbatim)`,
      '- delaySeconds: when to run the next iteration (60-3600), chosen from what you are waiting for: short (60-300) when something is about to change (a build or a deployment finishing), longer (1800-3600) when nothing is expected soon',
      '- reason: a few words explaining the delay',
      'When the task is complete, or there is nothing left to watch, call ScheduleWakeup with stop: true instead and tell the user the loop is over. The user can stop the loop at any time with /loop stop.',
    ].join('\n')
    return { type: 'prompt', text: `${expanded}\n\n<system-reminder>\n${reminder}\n</system-reminder>`, display, kind: 'command', loadTools: ['ScheduleWakeup'] }
  }

  const conv = intervalToCron(seconds)
  let job
  try {
    job = createJob(session.id, { cron: conv.cron, prompt, recurring: true, loop: true })
  } catch (err) {
    const limit = /maximum/.test(err.message)
    return { type: 'error', message: limit ? `Cette session a déjà ${MAX_JOBS} tâches planifiées (le maximum) : supprimez-en avec /crons delete <id> ou /loop stop.` : `/loop : ${err.message}` }
  }
  if (conv.rounded) {
    try { runtime.emit(session.id, { type: 'notice', level: 'info', text: `/loop : l’intervalle ${raw} n’est pas exprimable exactement en cron ; arrondi à ${conv.label}.` }) } catch { /* facultatif */ }
  }
  const reminder = [
    `The user started a recurring loop with /loop: this prompt now runs ${cron.describeCron(job.cron, 'en')} (cron "${job.cron}", job ${job.id}, local time) whenever the session is idle, until it is stopped or expires in 30 days. This is the first run: do the task now. Later runs arrive automatically as scheduled prompts.`,
    conv.rounded ? `The requested interval (${raw}) cannot be expressed exactly with cron, so it was rounded to every ${conv.minutes} minute${conv.minutes > 1 ? 's' : ''}: mention it to the user.` : '',
    `To stop the loop, the user types /loop stop (or you call CronDelete with id "${job.id}").`,
  ].filter(Boolean).join(' ')
  return { type: 'prompt', text: `${expanded}\n\n<system-reminder>\n${reminder}\n</system-reminder>`, display, kind: 'command', loadTools: ['CronDelete'] }
}

function cronsMarkdown(sessionId, settings) {
  const jobs = listJobs(sessionId)
  const wakeup = pendingWakeup(sessionId)
  const lines = []
  if (!jobs.length && !wakeup) lines.push('Aucune tâche planifiée dans cette session.')
  if (jobs.length) {
    lines.push(`**Tâches planifiées** (${jobs.length} / ${MAX_JOBS})`, '', '| ID | Fréquence | Prochaine exécution | Prompt |', '| --- | --- | --- | --- |')
    for (const j of jobs) {
      const tag = j.loop ? ' (/loop)' : ''
      lines.push(`| \`${j.id}\` | ${cell(j.schedule)}${tag} | ${j.nextRun ? formatFr(j.nextRun) : '—'} | ${cell(oneLine(j.prompt, 100))} |`)
    }
  }
  if (wakeup) {
    lines.push('', `**Boucle auto-cadencée** : prochaine itération ${formatFr(wakeup.wakeAt)}${wakeup.reason ? ` (${cell(wakeup.reason)})` : ''} — ${cell(oneLine(wakeup.prompt, 100))}`)
  }
  lines.push('', 'Supprimez une tâche avec `/crons delete <id>`, arrêtez les boucles avec `/loop stop`, ou demandez-le à Hector. Les tâches s’exécutent quand la session est inactive, tant que HectorLLM tourne (sans rattrapage) ; les récurrentes expirent 30 jours après leur création.')
  if (settings?.code?.cron === false) lines.push('', '⚠ Les tâches planifiées sont désactivées dans les réglages : elles ne s’exécuteront pas.')
  return lines.join('\n')
}

async function resolveCrons(args, ctx = {}) {
  const session = ctx.session
  if (!session?.id) return sessionError()
  if (session.engine === 'claude-code') return { type: 'info', markdown: 'Les tâches planifiées de cette session sont gérées par Claude Code (demandez-lui de les lister).' }
  const text = String(args || '').trim()
  const del = /^(delete|del|rm|remove|suppr(imer)?|supprime)\s+(\S+)$/i.exec(text)
  if (del) {
    const job = deleteJob(session.id, del[3])
    if (!job) return { type: 'error', message: `Aucune tâche planifiée « ${del[3]} » dans cette session (voir /crons).` }
    return { type: 'info', markdown: `Tâche \`${job.id}\` supprimée (${job.schedule}) : ${cell(oneLine(job.prompt, 100))}` }
  }
  if (/^(clear|purge|tout\s+supprimer|vider)$/i.test(text)) {
    const jobs = listJobs(session.id)
    for (const j of jobs) deleteJob(session.id, j.id)
    return { type: 'info', markdown: jobs.length ? `${jobs.length} tâche${jobs.length > 1 ? 's' : ''} planifiée${jobs.length > 1 ? 's' : ''} supprimée${jobs.length > 1 ? 's' : ''}.` : 'Aucune tâche planifiée dans cette session.' }
  }
  if (text) return { type: 'error', message: 'Usage : /crons, /crons delete <id> ou /crons clear.' }
  return { type: 'info', markdown: cronsMarkdown(session.id, settingsOf(ctx)) }
}

/** Commandes fournies à commands.js (greffon). */
function commands() {
  return [
    {
      name: 'loop',
      description: 'Répéter un prompt à intervalle régulier (ou à un rythme choisi par Hector)',
      argumentHint: '[intervalle] <prompt> | stop',
      source: 'builtin',
      resolve: resolveLoop,
    },
    {
      name: 'crons',
      description: 'Lister les tâches planifiées de la session',
      argumentHint: '[delete <id> | clear]',
      aliases: ['schedules'],
      source: 'builtin',
      resolve: resolveCrons,
    },
  ]
}

module.exports = {
  init,
  forget,
  listJobs,
  getJob,
  createJob,
  deleteJob,
  describeCron: cron.describeCron,
  nextRun: cron.nextRun,
  setDeps,
  now,
  runDue,
  planFor,
  scheduleWakeup,
  pendingWakeup,
  startDynamicLoop,
  stopLoop,
  turnStartedAt,
  intervalToCron,
  parseInterval,
  splitLoopArgs,
  looseCron,
  formatLocal,
  formatRelative,
  formatFr,
  timerAt,
  commands,
  MAX_JOBS,
  EXPIRY_MS,
  MAX_TIMER_MS,
  WAKEUP_MIN_S,
  WAKEUP_MAX_S,
}
