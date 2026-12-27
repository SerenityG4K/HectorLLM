'use strict'

// Hôte du contrôle de l'ordinateur (docs/contrat-ordinateur.md §1) : la fenêtre d'Hector (client
// Rust), qui agit sur l'écran, la souris et le clavier de sa machine. Le serveur lui envoie des
// requêtes par un flux SSE (GET host/events : hello, request, pill, forget) ; le client répond
// par POST host/result, publie son état par POST host/state (écrans, place de la pastille) et
// signale un arrêt demandé par l'utilisateur par POST host/stop.
//   - ouvrir le flux = hôte présent ; une nouvelle connexion remplace l'ancienne ;
//   - flux fermé = hôte absent : les requêtes en cours échouent ;
//   - commentaire « : ping » toutes les 15 s.

const { EventEmitter } = require('node:events')

const PING_MS = 15000
const DEFAULT_TIMEOUT_MS = 30000
const SESSION_ID_RE = /^[^\u0000-\u001f]{1,200}$/

class HostError extends Error {
  constructor(message, status = 400) {
    super(message)
    this.status = status
  }
}

function emptyState() {
  return { available: false, error: null, displays: [], pill: null, passthrough: false, expanded: null }
}

const int = (v) => (Number.isFinite(Number(v)) ? Math.round(Number(v)) : null)

function rect(v) {
  if (!v || typeof v !== 'object') return null
  const r = { x: int(v.x), y: int(v.y), width: int(v.width), height: int(v.height) }
  return Object.values(r).every((n) => n !== null) && r.width > 0 && r.height > 0 ? r : null
}

/** Valide et normalise l'état envoyé par le client (HostError en français si invalide). */
function normalizeState(body) {
  if (!body || typeof body !== 'object' || Array.isArray(body)) throw new HostError('État de l’hôte invalide : objet JSON attendu.')
  const out = emptyState()
  out.available = body.available === true
  if (body.error !== undefined && body.error !== null) {
    if (typeof body.error !== 'string') throw new HostError('Erreur de l’hôte invalide : texte attendu.')
    out.error = body.error.slice(0, 2000) || null
  }
  if (body.displays !== undefined) {
    if (!Array.isArray(body.displays) || body.displays.length > 16) throw new HostError('Liste d’écrans invalide (16 au plus).')
    for (const d of body.displays) {
      const r = rect(d)
      if (!r) throw new HostError('Écran invalide : x, y, width et height entiers attendus.')
      const scale = Number(d.scale)
      out.displays.push({ id: int(d.id) ?? out.displays.length, primary: d.primary === true, ...r, scale: Number.isFinite(scale) && scale > 0 ? scale : 1 })
    }
  }
  out.pill = rect(body.pill)
  // La souris du modèle traverse la pastille : rien à écarter avant un clic.
  out.passthrough = body.passthrough === true
  // Session dont l'utilisateur a agrandi la fenêtre (« Agrandir ») : pas de pastille pour elle
  // jusqu'à la fin de son tour.
  if (typeof body.expanded === 'string' && body.expanded && body.expanded.length <= 200) out.expanded = body.expanded
  return out
}

class Host extends EventEmitter {
  constructor() {
    super()
    this.setMaxListeners(0)
    this.res = null
    this.state = emptyState()
    this.pingTimer = null
    this.seq = 0
    this.pending = new Map() // id → { resolve, reject, timer, op }
  }

  get connected() {
    return !!this.res
  }

  /** Branche le flux SSE d'un client (remplace l'ancien). */
  attach(_req, res) {
    const old = this.res
    this.res = null
    if (old) {
      try { old.end() } catch { /* déjà fermé */ }
      this.failAll('The Hector window reconnected: the action was not completed.')
    }
    if (this.pingTimer) clearInterval(this.pingTimer)
    res.writeHead(200, {
      'Content-Type': 'text/event-stream; charset=utf-8',
      'Cache-Control': 'no-cache, no-transform',
      Connection: 'keep-alive',
      'X-Accel-Buffering': 'no',
    })
    res.flushHeaders?.()
    res.socket?.setNoDelay?.(true)
    this.res = res
    this.write({ type: 'hello' })
    this.pingTimer = setInterval(() => {
      if (this.res !== res) return
      try { res.write(': ping\n\n') } catch { this.detach(res) }
    }, PING_MS)
    this.pingTimer.unref?.()
    res.on('close', () => this.detach(res))
    if (res.destroyed || res.writableEnded) this.detach(res)
    this.emit('connect')
  }

  /** Flux fermé : hôte absent, état oublié, requêtes en cours en échec. */
  detach(res) {
    if (res && this.res !== res) return
    if (!this.res) return
    this.res = null
    if (this.pingTimer) clearInterval(this.pingTimer)
    this.pingTimer = null
    const prev = this.state
    this.state = emptyState()
    this.failAll('The Hector window disconnected: the action was not completed.')
    this.emit('disconnect', prev)
    this.emit('state', prev, this.state)
  }

  failAll(message) {
    // p.reject retire lui-même la requête de la liste (finish) : ne pas la retirer avant.
    for (const p of [...this.pending.values()]) p.reject(new HostError(message, 503))
  }

  write(event) {
    const res = this.res
    if (!res || res.writableEnded || res.destroyed) return false
    try {
      res.write(`data: ${JSON.stringify(event)}\n\n`)
      return true
    } catch {
      return false
    }
  }

  /** Événement sans réponse (pill, forget) ; faux si l'hôte est absent. */
  send(event) {
    if (!event || typeof event.type !== 'string') return false
    return this.write(event)
  }

  /**
   * Requête au client (contrat §1.3) : résolue avec `result`, rejetée avec son erreur, au
   * délai dépassé ou à l'annulation (`signal`). Une seule requête est envoyée à la fois.
   */
  request(op, args = {}, { timeoutMs = DEFAULT_TIMEOUT_MS, signal } = {}) {
    const run = () => new Promise((resolve, reject) => {
      if (!this.connected) return reject(new HostError('Computer use is unavailable: the Hector window is not connected.', 503))
      if (signal?.aborted) return reject(signal.reason || new Error('Interrupted.'))
      const id = `r${++this.seq}`
      const finish = (fn, value) => {
        const p = this.pending.get(id)
        if (!p) return
        clearTimeout(p.timer)
        this.pending.delete(id)
        signal?.removeEventListener?.('abort', onAbort)
        fn(value)
      }
      // Requête abandonnée (tour interrompu, délai dépassé) : le client arrête une saisie en
      // cours ou n'exécute pas une requête pas encore commencée (contrat §1.1, `cancel`).
      const abandon = (error) => {
        if (!this.pending.has(id)) return
        finish(reject, error)
        this.write({ type: 'cancel', id })
      }
      const onAbort = () => abandon(signal.reason || new Error('Interrupted.'))
      const timer = setTimeout(() => abandon(new HostError(`The Hector window did not answer within ${Math.round(timeoutMs / 1000)} s (${op}).`, 504)), timeoutMs)
      timer.unref?.()
      this.pending.set(id, { resolve: (v) => finish(resolve, v), reject: (e) => finish(reject, e), timer, op })
      signal?.addEventListener?.('abort', onAbort, { once: true })
      if (!this.write({ type: 'request', id, op, args })) finish(reject, new HostError('Computer use is unavailable: the Hector window is not connected.', 503))
    })
    // File : les actions s'exécutent dans l'ordre, l'une après l'autre.
    const next = (this.queue || Promise.resolve()).then(run, run)
    this.queue = next.catch(() => {})
    return next
  }

  /** Réponse du client (POST host/result). */
  resolveResult(body) {
    if (!body || typeof body !== 'object' || typeof body.id !== 'string') throw new HostError('Résultat invalide : objet avec un identifiant « id » attendu.')
    const p = this.pending.get(body.id)
    if (!p) return false // délai dépassé ou requête annulée entre-temps
    if (body.ok === true) p.resolve(body.result && typeof body.result === 'object' ? body.result : {})
    else p.reject(new HostError(typeof body.error === 'string' && body.error ? body.error.slice(0, 2000) : 'The action failed in the Hector window.', 422))
    return true
  }

  /** Nouvel état du client (POST host/state). */
  updateState(body) {
    const next = normalizeState(body)
    const prev = this.state
    this.state = next
    this.emit('state', prev, next)
    return next
  }

  /** Arrêt demandé par l'utilisateur (POST host/stop). */
  stop(body) {
    const sessionId = body && typeof body.sessionId === 'string' && SESSION_ID_RE.test(body.sessionId) ? body.sessionId : null
    this.emit('stop', sessionId)
    return sessionId
  }

  /** Attend que `pred(state)` soit vrai ; faux après `timeoutMs` ou à la déconnexion. */
  waitFor(pred, { timeoutMs = 1500, signal } = {}) {
    return new Promise((resolve) => {
      let done = false
      const finish = (v) => {
        if (done) return
        done = true
        clearTimeout(timer)
        this.off('state', check)
        signal?.removeEventListener?.('abort', abort)
        resolve(v)
      }
      const check = () => {
        try { if (pred(this.state)) finish(true) } catch { /* prédicat fautif : on attend */ }
        if (!this.connected) finish(false)
      }
      const abort = () => finish(false)
      const timer = setTimeout(() => finish(false), timeoutMs)
      timer.unref?.()
      this.on('state', check)
      signal?.addEventListener?.('abort', abort, { once: true })
      check()
    })
  }

  /** Ferme le flux (arrêt du serveur, tests). */
  close() {
    const res = this.res
    if (res) {
      try { res.end() } catch { /* déjà fermé */ }
      this.detach(res)
    }
  }
}

const host = new Host()

module.exports = host
module.exports.Host = Host
module.exports.HostError = HostError
module.exports.normalizeState = normalizeState
