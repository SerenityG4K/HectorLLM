'use strict'

// Client du protocole Chrome DevTools (CDP) sans dépendance : WebSocket global de Node 24,
// sessions « flatten » (un seul WebSocket pour le navigateur et toutes ses pages, chaque
// message portant son sessionId), délais par commande et annulation.
//
//   const conn = await Connection.open(wsUrl)
//   const { sessionId } = await conn.send('Target.attachToTarget', { targetId, flatten: true })
//   const page = conn.session(sessionId)
//   page.on('Page.loadEventFired', …) ; await page.send('Page.navigate', { url })

const { EventEmitter } = require('node:events')

const DEFAULT_TIMEOUT_MS = 30000

class CdpError extends Error {
  constructor(message, { code, method } = {}) {
    super(message)
    this.name = 'CdpError'
    this.code = code
    this.method = method
  }
}

/** GET http://127.0.0.1:<port>/json/version → { webSocketDebuggerUrl, Browser, … } */
async function fetchVersion(port, { timeoutMs = 3000, host = '127.0.0.1' } = {}) {
  const res = await fetch(`http://${host}:${port}/json/version`, { signal: AbortSignal.timeout(timeoutMs) })
  if (!res.ok) throw new Error(`HTTP ${res.status} sur /json/version`)
  const json = await res.json()
  if (!json || typeof json.webSocketDebuggerUrl !== 'string') throw new Error('Réponse /json/version sans webSocketDebuggerUrl.')
  return json
}

class Session extends EventEmitter {
  constructor(conn, id) {
    super()
    this.setMaxListeners(0)
    this.conn = conn
    this.id = id
    this.detached = false
  }

  send(method, params = {}, opts = {}) {
    if (this.detached) return Promise.reject(new CdpError(`Session détachée (${method}).`, { code: 'detached', method }))
    return this.conn.send(method, params, this.id, opts)
  }
}

class Connection extends EventEmitter {
  constructor(ws, url) {
    super()
    this.setMaxListeners(0)
    this.ws = ws
    this.url = url
    this.nextId = 1
    this.pending = new Map()
    this.sessions = new Map()
    this.closed = false
    ws.addEventListener('message', (ev) => this.onMessage(ev.data))
    ws.addEventListener('close', () => this.onClose())
    ws.addEventListener('error', () => { /* 'close' suit toujours */ })
  }

  /** Ouvre la connexion WebSocket (délai borné). */
  static open(url, { timeoutMs = 10000, signal } = {}) {
    return new Promise((resolve, reject) => {
      let ws
      try { ws = new WebSocket(url) } catch (err) { reject(err); return }
      let settled = false
      const finish = (err) => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        signal?.removeEventListener?.('abort', onAbort)
        if (err) {
          try { ws.close() } catch { /* déjà fermé */ }
          reject(err)
        } else resolve(new Connection(ws, url))
      }
      const onAbort = () => finish(signal.reason || new Error('Annulé.'))
      const timer = setTimeout(() => finish(new Error(`Connexion CDP impossible (délai de ${timeoutMs} ms dépassé) : ${url}`)), timeoutMs)
      timer.unref?.()
      signal?.addEventListener?.('abort', onAbort, { once: true })
      ws.addEventListener('open', () => finish(null), { once: true })
      ws.addEventListener('error', (ev) => finish(new Error(`Connexion CDP impossible : ${ev?.message || url}`)), { once: true })
      ws.addEventListener('close', () => finish(new Error(`Connexion CDP fermée avant l’ouverture : ${url}`)), { once: true })
    })
  }

  /** Session d'une cible attachée (créée à la demande, événements routés par sessionId). */
  session(sessionId) {
    let s = this.sessions.get(sessionId)
    if (!s) {
      s = new Session(this, sessionId)
      this.sessions.set(sessionId, s)
    }
    return s
  }

  /**
   * Envoie une commande ; la promesse rend `result` ou échoue (CdpError) sur erreur,
   * délai dépassé, annulation ou fermeture.
   */
  send(method, params = {}, sessionId, { timeoutMs = DEFAULT_TIMEOUT_MS, signal } = {}) {
    if (this.closed) return Promise.reject(new CdpError(`Connexion CDP fermée (${method}).`, { code: 'closed', method }))
    if (signal?.aborted) return Promise.reject(signal.reason || new Error('Annulé.'))
    const id = this.nextId++
    const msg = { id, method, params: params || {} }
    if (sessionId) msg.sessionId = sessionId
    return new Promise((resolve, reject) => {
      const entry = { resolve, reject, method, timer: null, signal, onAbort: null }
      if (timeoutMs > 0) {
        entry.timer = setTimeout(() => {
          this.pending.delete(id)
          cleanup(entry)
          reject(new CdpError(`${method} : pas de réponse du navigateur en ${Math.round(timeoutMs / 1000)} s.`, { code: 'timeout', method }))
        }, timeoutMs)
        entry.timer.unref?.()
      }
      if (signal) {
        entry.onAbort = () => {
          this.pending.delete(id)
          cleanup(entry)
          reject(signal.reason || new Error('Annulé.'))
        }
        signal.addEventListener('abort', entry.onAbort, { once: true })
      }
      this.pending.set(id, entry)
      try {
        this.ws.send(JSON.stringify(msg))
      } catch (err) {
        this.pending.delete(id)
        cleanup(entry)
        reject(new CdpError(`${method} : envoi impossible (${err.message}).`, { code: 'closed', method }))
      }
    })
  }

  onMessage(data) {
    let msg
    try { msg = JSON.parse(typeof data === 'string' ? data : Buffer.from(data).toString('utf8')) } catch { return }
    if (msg.id !== undefined) {
      const entry = this.pending.get(msg.id)
      if (!entry) return
      this.pending.delete(msg.id)
      cleanup(entry)
      if (msg.error) entry.reject(new CdpError(`${entry.method} : ${msg.error.message || 'erreur'}${msg.error.data ? ` (${msg.error.data})` : ''}`, { code: msg.error.code, method: entry.method }))
      else entry.resolve(msg.result || {})
      return
    }
    if (!msg.method) return
    if (msg.method === 'Target.detachedFromTarget' && msg.params?.sessionId) {
      const s = this.sessions.get(msg.params.sessionId)
      if (s) {
        s.detached = true
        this.sessions.delete(msg.params.sessionId)
        s.emit('detached', msg.params)
      }
    }
    if (msg.sessionId) {
      const s = this.sessions.get(msg.sessionId)
      if (s) safeEmit(s, msg.method, msg.params || {})
    } else {
      safeEmit(this, msg.method, msg.params || {})
    }
    safeEmit(this, 'event', msg)
  }

  onClose() {
    if (this.closed) return
    this.closed = true
    for (const [, entry] of this.pending) {
      cleanup(entry)
      entry.reject(new CdpError(`${entry.method} : connexion au navigateur perdue.`, { code: 'closed', method: entry.method }))
    }
    this.pending.clear()
    for (const s of this.sessions.values()) {
      s.detached = true
      safeEmit(s, 'detached', {})
    }
    this.sessions.clear()
    safeEmit(this, 'close')
  }

  close() {
    if (this.closed) return
    try { this.ws.close() } catch { /* déjà fermé */ }
    this.onClose()
  }
}

function cleanup(entry) {
  if (entry.timer) clearTimeout(entry.timer)
  if (entry.signal && entry.onAbort) entry.signal.removeEventListener('abort', entry.onAbort)
}

// Un auditeur qui lève ne doit pas casser la boucle de réception.
function safeEmit(emitter, name, payload) {
  try { emitter.emit(name, payload) } catch (err) { console.warn(`[navigateur] auditeur ${name} : ${err.message}`) }
}

module.exports = { Connection, Session, CdpError, fetchVersion, DEFAULT_TIMEOUT_MS }
