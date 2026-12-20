'use strict'

// Hôte du navigateur (contrat §1) : la fenêtre d'Hector (client Rust) qui héberge les vues
// WebView2. Le serveur lui parle par un flux SSE (GET host/events : hello, open, close, select,
// show, activity, forget) et reçoit son état par POST host/state (port CDP, onglets,
// visibilité ; avec `perSession`, la session de chaque onglet et la session affichée).
//   - ouvrir le flux = hôte présent ; une nouvelle connexion remplace l'ancienne ;
//   - fermeture du flux = hôte absent (le serveur repasse en headless, onglets oubliés) ;
//   - commentaire « : ping » toutes les 15 s.

const { EventEmitter } = require('node:events')

const PING_MS = 15000
const TAB_ID_RE = /^t[a-z0-9]{5,11}$/
// Identifiant de session Code (UUID en pratique) : texte court sans caractère de contrôle.
const SESSION_ID_RE = /^[^\u0000-\u001f]{1,200}$/

function emptyState() {
  return { cdpPort: null, tabs: [], activeTab: null, visible: false, paneOpen: false, error: null, perSession: false, session: null }
}

/** Session d'un onglet ou affichée : texte, ou null (aucune session). */
function sessionField(v, what) {
  if (v === undefined || v === null || v === '') return null
  if (typeof v !== 'string' || !SESSION_ID_RE.test(v)) throw new HostError(`${what} invalide : identifiant de session attendu (texte de 200 caractères au plus) ou null.`)
  return v
}

class HostError extends Error {
  constructor(message) {
    super(message)
    this.status = 400
  }
}

/**
 * Valide et normalise un état envoyé par le client (lève HostError en français si invalide).
 * Champs inconnus ignorés (évolutions du client sans casser le serveur).
 */
function normalizeState(body) {
  if (!body || typeof body !== 'object' || Array.isArray(body)) throw new HostError('État de l’hôte invalide : objet JSON attendu.')
  const out = emptyState()
  if (body.cdpPort !== undefined && body.cdpPort !== null) {
    const p = Number(body.cdpPort)
    if (!Number.isInteger(p) || p < 1 || p > 65535) throw new HostError('Port CDP invalide (entier de 1 à 65535, ou null).')
    out.cdpPort = p
  }
  if (body.tabs !== undefined) {
    if (!Array.isArray(body.tabs) || body.tabs.length > 200) throw new HostError('Liste d’onglets invalide (200 au plus).')
    const seen = new Set()
    for (const t of body.tabs) {
      if (!t || typeof t !== 'object') throw new HostError('Onglet invalide.')
      const id = String(t.tabId || '')
      if (!TAB_ID_RE.test(id)) throw new HostError(`Identifiant d’onglet invalide : « ${id.slice(0, 40)} » (t suivi de 5 à 11 caractères a-z0-9).`)
      if (seen.has(id)) continue
      seen.add(id)
      out.tabs.push({
        tabId: id,
        url: typeof t.url === 'string' ? t.url.slice(0, 8192) : '',
        title: typeof t.title === 'string' ? t.title.slice(0, 1000) : '',
        loading: t.loading === true,
        // Un navigateur par session (client qui l'annonce) : session de l'onglet, onglet actif de sa session.
        sessionId: sessionField(t.sessionId, 'Session de l’onglet'),
        active: t.active === true,
        // La page est rendue (à l'écran, ou hors de la zone visible pendant que le modèle agit) : capturable.
        rendered: t.rendered === true,
      })
    }
  }
  out.perSession = body.perSession === true
  out.session = sessionField(body.session, 'Session affichée')
  if (body.activeTab !== undefined && body.activeTab !== null) {
    const a = String(body.activeTab)
    if (!TAB_ID_RE.test(a)) throw new HostError('Onglet actif invalide.')
    out.activeTab = a
  }
  out.visible = body.visible === true
  out.paneOpen = body.paneOpen === true
  if (body.error !== undefined && body.error !== null) {
    if (typeof body.error !== 'string') throw new HostError('Erreur de l’hôte invalide : texte attendu.')
    out.error = body.error.slice(0, 2000) || null
  }
  return out
}

class Host extends EventEmitter {
  constructor() {
    super()
    this.setMaxListeners(0)
    this.res = null
    this.state = emptyState()
    this.pingTimer = null
    this.connectedAt = 0
    this.helloInfo = null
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
    this.connectedAt = Date.now()
    // Complément du bonjour (liste des sessions existantes : le client efface les profils des autres).
    let extra = {}
    try { extra = (this.helloInfo && this.helloInfo()) || {} } catch { extra = {} }
    this.write({ type: 'hello', ...extra })
    this.pingTimer = setInterval(() => {
      if (this.res !== res) return
      try { res.write(': ping\n\n') } catch { this.detach(res) }
    }, PING_MS)
    this.pingTimer.unref?.()
    res.on('close', () => this.detach(res))
    // Client parti avant l'écoute : 'close' a pu être émis.
    if (res.destroyed || res.writableEnded) this.detach(res)
    if (old) this.emit('replace')
    this.emit('connect')
  }

  /** Flux fermé : hôte absent, son état est oublié. */
  detach(res) {
    if (res && this.res !== res) return
    if (!this.res) return
    this.res = null
    if (this.pingTimer) clearInterval(this.pingTimer)
    this.pingTimer = null
    const prev = this.state
    this.state = emptyState()
    this.emit('disconnect', prev)
    this.emit('state', prev, this.state)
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

  /** Envoie un événement au client (open, close, select, show, activity) ; faux si absent. */
  send(event) {
    if (!event || typeof event.type !== 'string') return false
    return this.write(event)
  }

  /** Nouvel état du client (POST host/state). */
  updateState(body) {
    const next = normalizeState(body)
    const prev = this.state
    this.state = next
    this.emit('state', prev, next)
    return next
  }

  /**
   * Attend que `pred(state)` soit vrai (vérifié à chaque état reçu) ; rend vrai, ou faux
   * après `timeoutMs` ou si l'hôte se déconnecte.
   */
  waitFor(pred, { timeoutMs = 2000, signal } = {}) {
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
module.exports.normalizeState = normalizeState
module.exports.emptyState = emptyState
module.exports.TAB_ID_RE = TAB_ID_RE
