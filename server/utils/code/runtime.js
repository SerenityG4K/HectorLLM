'use strict'

// Registre des tours actifs de Hector Code (au plus un par session).
//
// Un tour vit indépendamment des connexions HTTP : l'interface s'abonne au flux
// d'événements (SSE), peut fermer l'onglet ou se reconnecter à tout moment
// (rejeu des événements du tour via `since`) ; seul interrupt() arrête le travail.
// Les demandes interactives (permission, question, plan) sont des promesses
// résolues par respond() — ou d'elles-mêmes quand le signal fourni par le moteur est
// aborté (ex. passage en « Sans permissions » pendant l'attente) ; la demande en
// attente reste consultable par REST.
//
// Chaque événement diffusé reçoit `seq` (entier croissant par session) et
// `sessionId`. Le compteur part de l'heure courante : il reste croissant d'un
// redémarrage du serveur à l'autre. Le tampon de rejeu est borné ; les événements
// de seq ≤ `floor` ne sont plus rejouables (tour suivant commencé, tampon expiré,
// serveur redémarré). Un abonné dont `since` est hors de la plage rejouable reçoit
// d'abord `resync` { seq: since } : ce seq ≤ since dit au client de relire l'état
// persistant par REST plutôt que de perdre des événements en silence.

const crypto = require('node:crypto')

const KEEPALIVE_MS = 15000
// Les jetons arrivant à quelques ms d'intervalle sont regroupés (moins d'événements
// à diffuser, rendre et garder pour le rejeu).
const TOKEN_FLUSH_MS = 40
// Filet de sécurité : un tour qui ne rend pas la main après une interruption est
// détaché de la session (ses événements tardifs sont ignorés).
const FORCE_RELEASE_MS = 15000
// Bornes du tampon de rejeu d'une session (événements, caractères des trames SSE).
const MAX_BUFFER = 100000
const MAX_BUFFER_CHARS = 32 * 1024 * 1024
// Abonné qui ne lit plus (onglet gelé…) : au-delà de cette file d'écriture, la connexion
// est coupée plutôt que de grossir sans fin ; le client se reconnecte avec `since`.
const MAX_UNREAD_BYTES = 64 * 1024 * 1024
// Sortie en direct (`tool_progress`) gardée pour le rejeu, par appel en cours : l'UI
// n'en affiche que la fin et `tool_end` porte la sortie finale (les morceaux d'un
// appel terminé quittent donc le tampon).
const LIVE_REPLAY_CHARS = 64 * 1024
// Le tampon d'un tour terminé ne sert qu'aux reconnexions proches : libéré ensuite.
const BUFFER_TTL_MS = 10 * 60 * 1000

const REQUEST_KINDS = ['permission', 'question', 'plan']

// Abonnés prévenus quand une session redevient libre (fin d'un tour) : réveil par une
// notification de tâche en arrière-plan ou une tâche planifiée (wake.js).
const idleListeners = new Set()

/**
 * S'abonne aux fins de tour : fn(sessionId, status, pushed) ; `pushed` = messages poussés
 * pendant le tour qu'il n'a pas eu le temps de livrer au modèle. Renvoie la fonction de
 * désabonnement.
 */
function onIdle(fn) {
  idleListeners.add(fn)
  return () => idleListeners.delete(fn)
}

// Écouteurs internes de tous les événements diffusés (orchestrateur : attente d'une fin de
// tour ou d'une demande). fn(sessionId, event) ; une erreur d'écouteur n'arrête rien.
const eventListeners = new Set()

/** S'abonne à tous les événements diffusés. Renvoie la fonction de désabonnement. */
function onEvent(fn) {
  eventListeners.add(fn)
  return () => eventListeners.delete(fn)
}

function notifyIdle(sessionId, status, pushed = []) {
  if (!idleListeners.size) return
  setImmediate(() => {
    for (const fn of [...idleListeners]) {
      try { fn(sessionId, status, pushed) } catch (err) { console.warn('[code] abonné de fin de tour en échec :', err.message) }
    }
  })
}

/**
 * sessionId -> { seq, floor, subscribers: Map<res, keepAlive>, run: Run|null,
 *   buffer: [{ seq, size, chars, frame|null }], chars, holes, live: Map<toolId, { items, chars }>, bufferId, lastUsage }
 */
const sessions = new Map()

function state(sessionId) {
  let st = sessions.get(sessionId)
  if (!st) {
    const now = Date.now()
    st = { seq: now, floor: now, subscribers: new Map(), run: null, buffer: [], chars: 0, holes: 0, live: new Map(), bufferId: 0, lastUsage: null }
    sessions.set(sessionId, st)
  }
  return st
}

function abortError(signal) {
  if (signal?.reason instanceof Error) return signal.reason
  const err = new Error('The operation was aborted.')
  err.name = 'AbortError'
  return err
}

function frameOf(event) {
  return `id: ${event.seq}\ndata: ${JSON.stringify(event)}\n\n`
}

function write(res, frame) {
  if (res.destroyed || res.writableEnded) return false
  try {
    res.write(frame)
    return true
  } catch {
    return false
  }
}

function unsubscribe(st, res) {
  clearInterval(st.subscribers.get(res))
  st.subscribers.delete(res)
}

// ---------------------------------------------------------------------------
// Tampon de rejeu

/** Vide le tampon : ce qui précède n'est plus rejouable (seq ≤ floor). */
function resetBuffer(st) {
  st.buffer = []
  st.chars = 0
  st.holes = 0
  st.live = new Map()
  st.floor = st.seq
  st.bufferId++
}

/** Retire un morceau de sortie en direct du rejeu (le trou est compacté plus tard). */
function dropLive(st, item) {
  if (!item.frame) return
  st.chars -= item.size
  item.frame = null
  st.holes++
}

function remember(st, ev, frame) {
  const item = { seq: ev.seq, size: frame.length, chars: 0, frame }
  st.buffer.push(item)
  st.chars += item.size
  if (ev.type === 'tool_progress') {
    item.chars = typeof ev.output === 'string' ? ev.output.length : 0
    let live = st.live.get(ev.id)
    if (!live) st.live.set(ev.id, (live = { items: [], chars: 0 }))
    live.items.push(item)
    live.chars += item.chars
    while (live.items.length > 1 && live.chars - live.items[0].chars >= LIVE_REPLAY_CHARS) {
      const old = live.items.shift()
      live.chars -= old.chars
      dropLive(st, old)
    }
  } else if (ev.type === 'tool_end' && st.live.has(ev.id)) {
    for (const old of st.live.get(ev.id).items) dropLive(st, old)
    st.live.delete(ev.id)
  }
  if (st.holes > 2048 && st.holes * 2 > st.buffer.length) compact(st)
  if (st.buffer.length > MAX_BUFFER || st.chars > MAX_BUFFER_CHARS) trim(st)
}

function compact(st) {
  st.buffer = st.buffer.filter((item) => item.frame)
  st.holes = 0
}

// Au-delà des bornes : les plus anciens événements sont oubliés et le plancher monte.
function trim(st) {
  compact(st)
  let cut = 0
  let chars = st.chars
  while (cut < st.buffer.length && (st.buffer.length - cut > MAX_BUFFER * 0.9 || chars > MAX_BUFFER_CHARS * 0.9)) {
    chars -= st.buffer[cut].size
    st.buffer[cut].frame = null
    cut++
  }
  if (!cut) return
  st.floor = Math.max(st.floor, st.buffer[cut - 1].seq)
  st.buffer = st.buffer.slice(cut)
  st.chars = chars
}

/** Diffuse un événement (seq + sessionId), le garde pour le rejeu et le renvoie. */
function broadcast(sessionId, event) {
  const st = state(sessionId)
  const ev = { ...event, seq: ++st.seq, sessionId }
  if (ev.type === 'usage') st.lastUsage = ev
  // Un morceau géant de sortie en direct : l'UI n'en garde de toute façon que la fin.
  if (ev.type === 'tool_progress' && typeof ev.output === 'string' && ev.output.length > LIVE_REPLAY_CHARS) {
    ev.output = ev.output.slice(-LIVE_REPLAY_CHARS)
  }
  const frame = frameOf(ev)
  remember(st, ev, frame)
  for (const res of [...st.subscribers.keys()]) {
    if (res.writableLength > MAX_UNREAD_BYTES) {
      unsubscribe(st, res)
      res.destroy?.()
    } else if (!write(res, frame)) unsubscribe(st, res)
  }
  for (const fn of eventListeners) {
    try { fn(sessionId, ev) } catch (err) { console.warn('[code] écouteur d’événements en échec :', err.message) }
  }
  return ev
}

// ---------------------------------------------------------------------------
// Tour

class Run {
  constructor(sessionId, { kind = 'prompt', turnId, forceReleaseMs = FORCE_RELEASE_MS, takesMessages = false } = {}) {
    this.id = turnId || crypto.randomUUID()
    this.sessionId = sessionId
    this.kind = kind
    this.forceReleaseMs = forceReleaseMs
    this.controller = new AbortController()
    this.signal = this.controller.signal
    this.startedAt = Date.now()
    this.closed = false
    this.status = null
    // requestId -> { kind, payload, waiting, resolve?, reject?, detach? } : demandes ouvertes.
    this.pending = new Map()
    // requestId -> réponse : demandes closes (un second `request_resolved` est ignoré).
    this.resolved = new Map()
    this.tokens = null
    this.tokenTimer = null
    this.forceTimer = null
    // Tour piloté par la boucle du moteur : il peut recevoir un message en cours de route.
    this.takesMessages = !!takesMessages
    // Messages poussés par l'utilisateur, en attente de livraison au modèle.
    this.pushed = []
    this.done = new Promise((resolve) => { this.markDone = resolve })
    // Appel d'outil en cours d'écriture par le modèle ({ name, chars, since, at }) ; null sinon.
    this.activity = null
    // Appel du modèle lancé, rien reçu encore ({ since }) ; réflexion en cours ({ since, chars }).
    // Suivi de l'orchestrateur (essais Qwen4, n° 28) : une longue réflexion n'est plus muette.
    this.modelCall = null
    this.thinking = null
    // Compaction en cours ({ step, attempt, since, chars, reasoning }) : n° 53, le rapport de
    // l'orchestrateur restait muet pendant un /compact de 20 minutes.
    this.compacting = null
  }

  /** Jetons du modèle : début et fin de la réflexion (<think>…</think>), sa longueur. */
  trackThinking(text) {
    this.modelCall = null
    let s = String(text || '')
    while (s) {
      if (!this.thinking) {
        const open = /<think(?:ing)?>/i.exec(s)
        if (!open) return
        this.thinking = { since: Date.now(), chars: 0 }
        s = s.slice(open.index + open[0].length)
      } else {
        const close = /<\/think(?:ing)?>/i.exec(s)
        if (!close) {
          this.thinking.chars += s.length
          return
        }
        this.thinking = null
        s = s.slice(close.index + close[0].length)
      }
    }
  }

  /**
   * Message de l'utilisateur poussé pendant le tour : livré au modèle avant son prochain
   * appel. Faux si ce tour n'en accepte pas (commande « ! », note « # », résumé) ou s'il
   * est déjà clos.
   */
  acceptMessage(message) {
    if (this.closed || this.signal.aborted || !this.takesMessages || !message) return false
    this.pushed.push(message)
    return true
  }

  /** Vrai si un message de cet identifiant attend déjà d'être livré. */
  hasMessage(id) {
    return this.pushed.some((m) => m && m.id === id)
  }

  /** Messages poussés en attente (vidés). */
  takeMessages() {
    return this.pushed.length ? this.pushed.splice(0, this.pushed.length) : []
  }

  /** Événement du tour : regroupe les jetons, enregistre les demandes émises par le moteur. */
  emit(event) {
    if (this.closed || !event || typeof event.type !== 'string') return
    if (event.type === 'model_call_start') {
      // Suivi interne (orchestrateur) : appel du modèle lancé ; pas diffusé aux clients.
      this.modelCall = { since: Date.now() }
      this.thinking = null
      this.compacting = null
      return
    }
    if (event.type === 'compact_progress') {
      // Suivi interne (orchestrateur) : avancement d'un résumé ; pas diffusé aux clients.
      this.compacting = { step: event.step === 'retry' ? 'retry' : 'summary', attempt: Number(event.attempt) || 0, since: Number(event.since) || Date.now(), chars: Number(event.chars) || 0, reasoning: Number(event.reasoning) || 0 }
      return
    }
    if (event.type === 'compact') this.compacting = null
    if (event.type === 'tool_input_progress') {
      // Suivi interne (orchestrateur) : pas diffusé aux clients.
      this.modelCall = null
      this.thinking = null
      const now = Date.now()
      const same = this.activity && this.activity.messageId === event.messageId && this.activity.name === event.name
      this.activity = { messageId: event.messageId, name: event.name || '', chars: Number(event.chars) || 0, since: same ? this.activity.since : now, at: now }
      return
    }
    if (event.type === 'tool_start' || event.type === 'message_start' || event.type === 'token') this.activity = null
    if (event.type === 'tool_start' || event.type === 'message_start') {
      this.modelCall = null
      this.thinking = null
    }
    if (event.type === 'token' && !event.parentId) this.trackThinking(event.text)
    if (event.type === 'token') {
      if (typeof event.text !== 'string' || !event.text) return
      const t = this.tokens
      if (t && t.messageId === event.messageId && t.parentId === event.parentId) {
        t.text += event.text
        return
      }
      this.flushTokens()
      this.tokens = { ...event }
      this.tokenTimer = setTimeout(() => this.flushTokens(), TOKEN_FLUSH_MS)
      this.tokenTimer.unref?.()
      return
    }
    this.flushTokens()
    const kind = event.type.endsWith('_request') ? event.type.slice(0, -'_request'.length) : null
    if (kind && REQUEST_KINDS.includes(kind)) {
      // Demande émise directement par le moteur : on l'enregistre pour que
      // interact.*() (appelé ensuite) et GET /sessions/:id la retrouvent.
      const requestId = event.requestId || crypto.randomUUID()
      if (this.resolved.has(requestId)) return // déjà close : ne pas la rouvrir
      const ev = { ...event, requestId }
      if (!this.pending.has(requestId)) {
        const { type: _type, ...payload } = ev
        this.pending.set(requestId, { kind, payload, waiting: false })
      }
      broadcast(this.sessionId, ev)
      return
    }
    if (event.type === 'request_resolved') {
      // Déjà diffusé (respond, signal, interruption) ; sinon le moteur a clos la demande lui-même.
      if (this.resolved.has(event.requestId)) return
      if (this.settle(event.requestId, { response: event.response ?? null })) return
    }
    broadcast(this.sessionId, event)
  }

  flushTokens() {
    clearTimeout(this.tokenTimer)
    this.tokenTimer = null
    const t = this.tokens
    this.tokens = null
    if (t && !this.closed) broadcast(this.sessionId, t)
  }

  /**
   * Demande interactive (kind = permission|question|plan) : émet `<kind>_request`
   * (sauf si le moteur l'a déjà fait) et attend la réponse de respond().
   * `signal` (facultatif, spec §25) : s'il est aborté, la demande est close sans
   * l'utilisateur — une raison qui est une réponse (ex. { decision: 'allow', auto: true })
   * est diffusée dans `request_resolved` et rendue ; une Error (simple annulation)
   * rejette la promesse et diffuse une réponse nulle.
   * Rejetée par une AbortError si le tour est interrompu.
   */
  request(kind, req, opts) {
    if (!REQUEST_KINDS.includes(kind)) return Promise.reject(new Error(`Unknown request kind: ${kind}`))
    if (this.closed || this.signal.aborted) return Promise.reject(abortError(this.signal))
    req = req || {}
    const signal = opts?.signal || null
    if (req.requestId && this.resolved.has(req.requestId)) return Promise.resolve(this.resolved.get(req.requestId))
    let entry = req.requestId ? this.pending.get(req.requestId) : null
    if (!entry && !req.requestId) {
      for (const e of this.pending.values()) {
        if (e.kind === kind && !e.waiting && e.payload.toolUseId === req.toolUseId) { entry = e; break }
      }
    }
    if (!entry && signal?.aborted) {
      // Close avant même d'être montrée : rien à diffuser.
      const requestId = req.requestId || crypto.randomUUID()
      const reason = signal.reason
      this.resolved.set(requestId, reason instanceof Error ? null : reason ?? null)
      return reason instanceof Error ? Promise.reject(reason) : Promise.resolve(reason ?? null)
    }
    if (!entry) {
      const requestId = req.requestId || crypto.randomUUID()
      entry = { kind, payload: { ...req, requestId }, waiting: false }
      this.pending.set(requestId, entry)
      this.flushTokens()
      broadcast(this.sessionId, { type: `${kind}_request`, ...entry.payload })
    }
    entry.waiting = true
    const { requestId } = entry.payload
    return new Promise((resolve, reject) => {
      entry.resolve = resolve
      entry.reject = reject
      if (!signal) return
      const onAbort = () => {
        const reason = signal.reason
        if (reason instanceof Error) this.settle(requestId, { response: null, error: reason })
        else this.settle(requestId, { response: reason ?? null })
      }
      if (signal.aborted) return onAbort()
      signal.addEventListener('abort', onAbort, { once: true })
      entry.detach = () => signal.removeEventListener('abort', onAbort)
    })
  }

  /**
   * Clôt une demande ouverte : retirée, `request_resolved` diffusé une seule fois,
   * promesse tenue (ou rejetée si `error`). Faux si elle n'est pas (ou plus) ouverte.
   */
  settle(requestId, { response = null, error = null } = {}) {
    const entry = this.pending.get(requestId)
    if (!entry) return false
    this.pending.delete(requestId)
    this.resolved.set(requestId, response)
    entry.detach?.()
    if (!this.closed) {
      this.flushTokens()
      broadcast(this.sessionId, { type: 'request_resolved', requestId, response })
    }
    if (error) entry.reject?.(error)
    else entry.resolve?.(response)
    return true
  }

  /** Répond à une demande en attente. Faux si elle n'existe pas (ou plus). */
  respond(requestId, response) {
    if (this.closed) return false
    return this.settle(requestId, { response })
  }

  /** Demande encore ouverte : { kind, ...payload } ou null. */
  pendingRequest() {
    for (const entry of this.pending.values()) return { kind: entry.kind, ...entry.payload }
    return null
  }

  /** Genre d'une demande ouverte (validation de la réponse) ou null. */
  pendingKind(requestId) {
    return this.pending.get(requestId)?.kind || null
  }

  // Interruption ou fin : les demandes ouvertes sont closes (l'UI ferme l'invite) et
  // leurs promesses rejetées.
  rejectPending() {
    const err = abortError(this.signal)
    for (const requestId of [...this.pending.keys()]) this.settle(requestId, { response: null, error: err })
  }

  interrupt() {
    if (this.closed) return false
    if (!this.signal.aborted) this.controller.abort()
    this.rejectPending()
    if (!this.forceTimer) {
      this.forceTimer = setTimeout(() => this.finish({ status: 'interrupted' }), this.forceReleaseMs)
      this.forceTimer.unref?.()
    }
    return true
  }

  /** Clôt le tour : `turn_end`, libère la session. Idempotent. */
  finish({ status = 'completed', error } = {}) {
    if (this.closed) return
    this.flushTokens()
    this.rejectPending()
    this.status = status
    broadcast(this.sessionId, { type: 'turn_end', status, ...(error ? { error: String(error) } : {}) })
    this.closed = true
    clearTimeout(this.forceTimer)
    const st = sessions.get(this.sessionId)
    if (st && st.run === this) {
      st.run = null
      const bufferId = st.bufferId
      const expire = setTimeout(() => {
        if (st.bufferId === bufferId && !st.run) resetBuffer(st)
      }, BUFFER_TTL_MS)
      expire.unref?.()
    }
    this.markDone({ status, error })
    notifyIdle(this.sessionId, status, this.takeMessages())
  }
}

/** Démarre un tour ; null si la session est déjà occupée. Le tampon de rejeu repart de zéro. */
function startRun(sessionId, opts = {}) {
  const st = state(sessionId)
  if (st.run && !st.run.closed) return null
  const run = new Run(sessionId, opts)
  st.run = run
  resetBuffer(st)
  return run
}

function getRun(sessionId) {
  const run = sessions.get(sessionId)?.run
  return run && !run.closed ? run : null
}

function isBusy(sessionId) {
  return !!getRun(sessionId)
}

/** Sessions dont un tour est en cours (une mise à jour attend leur fin). */
function busyCount() {
  let n = 0
  for (const sessionId of sessions.keys()) if (isBusy(sessionId)) n++
  return n
}

/** Événement hors tour (titre, mode…) ; passe par le tour actif s'il existe (ordre des jetons). */
function emit(sessionId, event) {
  const run = getRun(sessionId)
  if (run) return run.emit(event)
  return broadcast(sessionId, event)
}

function respond(sessionId, requestId, response) {
  const run = getRun(sessionId)
  return run ? run.respond(requestId, response) : false
}

function pendingRequest(sessionId) {
  return getRun(sessionId)?.pendingRequest() || null
}

function interrupt(sessionId) {
  const run = getRun(sessionId)
  return run ? run.interrupt() : false
}

/** Attend la fin du tour actif (au plus `timeoutMs`). Vrai si la session est libre. */
async function waitIdle(sessionId, timeoutMs = 5000) {
  const run = getRun(sessionId)
  if (!run) return true
  let timer
  await Promise.race([run.done, new Promise((resolve) => { timer = setTimeout(resolve, timeoutMs) })])
  clearTimeout(timer)
  return !isBusy(sessionId)
}

/**
 * Abonne une réponse HTTP au flux SSE de la session : rejoue les événements du tour
 * courant de seq > since (ou du dernier tour si since > 0), puis diffuse en direct.
 * `since` hors de la plage rejouable : `resync`, puis rejeu du tour courant entier.
 * `idle` est envoyé si aucun tour n'est actif.
 */
function subscribe(sessionId, res, since = 0) {
  const st = state(sessionId)
  res.writeHead(200, {
    'Content-Type': 'text/event-stream; charset=utf-8',
    'Cache-Control': 'no-cache, no-transform',
    Connection: 'keep-alive',
    'X-Accel-Buffering': 'no',
  })
  res.flushHeaders?.()
  // Petits événements (jetons) : pas d'attente de Nagle.
  res.socket?.setNoDelay?.(true)
  write(res, 'retry: 2000\n\n')
  let from = Number.isFinite(since) && since > 0 ? Math.floor(since) : 0
  const active = getRun(sessionId)
  active?.flushTokens()
  if (from > 0 && (from < st.floor || from > st.seq)) {
    write(res, frameOf({ type: 'resync', seq: from, sessionId }))
    from = 0
  }
  if (active || from > 0) {
    for (const item of st.buffer) if (item.frame && item.seq > from) write(res, item.frame)
  }
  if (!active) write(res, frameOf({ type: 'idle', seq: st.seq, sessionId }))
  const keepAlive = setInterval(() => {
    if (!write(res, ': keep-alive\n\n')) unsubscribe(st, res)
  }, KEEPALIVE_MS)
  keepAlive.unref?.()
  st.subscribers.set(res, keepAlive)
  res.on('close', () => unsubscribe(st, res))
  // Client parti pendant le rejeu : 'close' a pu être émis avant l'écoute.
  if (res.destroyed || res.writableEnded) unsubscribe(st, res)
}

/** Vide le tampon de rejeu (ex. après un rewind : les événements visent des messages supprimés). */
function clearBuffer(sessionId) {
  const st = sessions.get(sessionId)
  if (st && !getRun(sessionId)) resetBuffer(st)
}

/** Dernier événement `usage` de la session (depuis le démarrage du serveur) ou null. */
function lastUsage(sessionId) {
  const u = sessions.get(sessionId)?.lastUsage
  return u ? { promptTokens: u.promptTokens, completionTokens: u.completionTokens, totalTokens: u.totalTokens, contextLength: u.contextLength, ...(u.model ? { model: u.model } : {}) } : null
}

/** Dernier seq diffusé pour la session (le prochain événement aura seq + 1). */
function currentSeq(sessionId) {
  return state(sessionId).seq
}

/** Oublie la session : interrompt et clôt son tour (événements tardifs ignorés), ferme ses flux. */
function cleanup(sessionId) {
  const st = sessions.get(sessionId)
  if (!st) return
  if (st.run && !st.run.closed) {
    st.run.interrupt()
    st.run.finish({ status: 'interrupted' })
  }
  for (const res of [...st.subscribers.keys()]) {
    unsubscribe(st, res)
    try { res.end() } catch { /* noop */ }
  }
  sessions.delete(sessionId)
}

/** Nombre d'abonnés SSE (tests, diagnostic). */
function subscriberCount(sessionId) {
  return sessions.get(sessionId)?.subscribers.size || 0
}

/** Taille du tampon de rejeu (tests, diagnostic) : { events, chars, floor }. */
function bufferStats(sessionId) {
  const st = sessions.get(sessionId)
  if (!st) return { events: 0, chars: 0, floor: null }
  return { events: st.buffer.length - st.holes, chars: st.chars, floor: st.floor }
}

module.exports = {
  KEEPALIVE_MS,
  REQUEST_KINDS,
  LIVE_REPLAY_CHARS,
  onIdle,
  onEvent,
  startRun,
  getRun,
  isBusy,
  busyCount,
  emit,
  broadcast,
  respond,
  pendingRequest,
  interrupt,
  waitIdle,
  subscribe,
  clearBuffer,
  lastUsage,
  currentSeq,
  cleanup,
  subscriberCount,
  bufferStats,
  abortError,
}
