'use strict'

// Client JSON-RPC 2.0 d'un serveur de langage, sur stdio : messages précédés d'un en-tête
// `Content-Length` (longueur en OCTETS du corps UTF-8). Lancement du processus (plan de
// servers.js : .cmd de npm exécutés sans cmd.exe), requêtes bornées dans le temps et
// annulables ($/cancelRequest), réponses aux requêtes du serveur, arrêt propre
// (shutdown puis exit) et, en dernier recours, arrêt de tout l'arbre de processus
// (taskkill /T sous Windows : un serveur lancé par un .cmd ou par le proxy rustup a des enfants).

const { spawn, execFile, spawnSync } = require('node:child_process')
const { EventEmitter } = require('node:events')
const path = require('node:path')

const isWin = process.platform === 'win32'
const MAX_STDERR = 8 * 1024
const MAX_HEADER = 64 * 1024
const MAX_MESSAGE = 256 * 1024 * 1024

// Codes d'erreur JSON-RPC / LSP utiles.
const ERRORS = {
  MethodNotFound: -32601,
  RequestCancelled: -32800,
  ContentModified: -32801,
  ServerCancelled: -32802,
  ServerNotInitialized: -32002,
}

/** Erreur d'un échange avec le serveur (message anglais, destiné au modèle). */
class LspError extends Error {
  constructor(message, { code = null, method = null, data } = {}) {
    super(message)
    this.name = 'LspError'
    this.code = code
    this.method = method
    if (data !== undefined) this.data = data
  }
}

function taskkillPath() {
  return path.join(process.env.SystemRoot || process.env.windir || 'C:\\Windows', 'System32', 'taskkill.exe')
}

function isRunning(child) {
  return Boolean(child && child.pid) && child.exitCode === null && child.signalCode === null
}

/** Tue un processus et sa descendance (asynchrone). */
function killTree(child) {
  if (!child || !child.pid) return Promise.resolve(false)
  const running = isRunning(child)
  if (!isWin) {
    try { process.kill(-child.pid, 'SIGKILL') } catch {
      if (running) { try { child.kill('SIGKILL') } catch { /* déjà terminé */ } }
    }
    return Promise.resolve(running)
  }
  // Racine terminée : son PID a pu être réattribué à un autre programme, on n'y touche plus.
  if (!running) return Promise.resolve(false)
  return new Promise((resolve) => {
    execFile(taskkillPath(), ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, timeout: 10000 }, (err) => {
      if (err && isRunning(child)) { try { child.kill() } catch { /* déjà terminé */ } }
      resolve(true)
    })
  })
}

/** Variante synchrone (gestionnaire `exit` du processus Node). */
function killTreeSync(child) {
  if (!child || !child.pid) return
  if (!isWin) {
    try { process.kill(-child.pid, 'SIGKILL') } catch { try { child.kill('SIGKILL') } catch { /* déjà terminé */ } }
    return
  }
  if (!isRunning(child)) return
  try { spawnSync(taskkillPath(), ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, timeout: 5000, stdio: 'ignore' }) } catch { /* ignoré */ }
}

/** Plusieurs arbres d'un coup (un seul taskkill sous Windows : sortie rapide du processus Node). */
function killTreesSync(children) {
  const list = children.filter((c) => c && c.pid)
  if (!list.length) return
  if (!isWin) {
    list.forEach(killTreeSync)
    return
  }
  const running = list.filter(isRunning)
  if (!running.length) return
  const args = running.flatMap((c) => ['/pid', String(c.pid)])
  try { spawnSync(taskkillPath(), [...args, '/T', '/F'], { windowsHide: true, timeout: 5000, stdio: 'ignore' }) } catch { /* ignoré */ }
}

function abortError() {
  const err = new Error('The operation was aborted.')
  err.name = 'AbortError'
  return err
}

/**
 * Connexion à un serveur de langage.
 * Événements : 'notification' (method, params), 'exit' ({ code, signal, expected }), 'stderr' (texte).
 */
class LspClient extends EventEmitter {
  /**
   * @param {{ name: string, plan: { command: string, args: string[], options?: object },
   *           cwd?: string, env?: object, onRequest?: (method, params) => any }} opts
   *   plan = commande réellement lancée (voir servers.spawnPlan)
   */
  constructor({ name, plan, cwd, env, onRequest } = {}) {
    super()
    this.name = name || 'language server'
    this.plan = plan
    this.cwd = cwd
    this.env = env
    this.onRequest = onRequest || null
    this.proc = null
    this.nextId = 0
    this.pending = new Map()
    this.chunks = []
    this.size = 0
    this.expected = null
    this.stderr = ''
    this.exited = false
    this.exitInfo = null
    this.stopping = false
  }

  get pid() { return this.proc ? this.proc.pid : null }

  get alive() { return Boolean(this.proc) && !this.exited }

  /** Démarre le processus ; rejette si le lancement échoue (exécutable absent, accès refusé). */
  start() {
    if (this.proc) return Promise.resolve()
    const { command, args = [], options = {} } = this.plan || {}
    return new Promise((resolve, reject) => {
      let child
      try {
        child = spawn(command, args, {
          cwd: this.cwd,
          env: this.env || process.env,
          stdio: ['pipe', 'pipe', 'pipe'],
          windowsHide: true,
          // Groupe de processus à part (POSIX) : tout l'arbre s'arrête d'un coup.
          detached: !isWin,
          ...options,
        })
      } catch (err) {
        reject(err)
        return
      }
      this.proc = child
      let started = false
      child.once('spawn', () => {
        started = true
        resolve()
      })
      child.on('error', (err) => {
        if (!started) {
          this.exited = true
          reject(err)
        } else this._onExit(null, null, err)
      })
      // Fin signalée après la fermeture des sorties (dernières lignes de stderr, derniers
      // messages) ; un petit-enfant qui garderait les tubes ouverts ne la retarde pas plus de 300 ms.
      let closed = false
      child.once('close', (code, signal) => {
        closed = true
        this._onExit(code, signal)
      })
      child.on('exit', (code, signal) => {
        if (closed) return
        setTimeout(() => this._onExit(code, signal), 300).unref?.()
      })
      child.stdout.on('data', (chunk) => this._onData(chunk))
      child.stdout.on('error', () => { /* tube fermé */ })
      child.stderr.setEncoding('utf8')
      child.stderr.on('data', (text) => {
        this.stderr = (this.stderr + text).slice(-MAX_STDERR)
        this.emit('stderr', text)
      })
      child.stderr.on('error', () => { /* tube fermé */ })
      child.stdin.on('error', () => { /* serveur terminé avant d'avoir tout lu */ })
    })
  }

  /** Fin de la sortie d'erreur du serveur (pour les messages d'erreur). */
  stderrTail(maxLines = 12) {
    const lines = this.stderr.replace(/\r/g, '').split('\n').map((l) => l.trimEnd()).filter(Boolean)
    return lines.slice(-maxLines).join('\n').slice(-2000)
  }

  _onExit(code, signal, err = null) {
    if (this.exited) return
    this.exited = true
    this.exitInfo = { code, signal, error: err ? err.message : null, expected: this.stopping }
    const reason = this.describeExit()
    for (const [id, entry] of this.pending) {
      this.pending.delete(id)
      entry.settle(new LspError(`${reason} while handling ${entry.method}.`, { code: 'exited', method: entry.method }))
    }
    this.emit('exit', this.exitInfo)
  }

  /** « The language server X exited (exit code 1) » + fin de stderr. */
  describeExit() {
    const info = this.exitInfo || {}
    const how = info.error ? `failed (${info.error})` : info.signal ? `was killed (${info.signal})` : `exited (exit code ${info.code})`
    const tail = this.stderrTail(6)
    return `The language server ${this.name} ${how}${tail ? `. Its last output:\n${tail}\n` : ''}`
  }

  // --- Lecture des messages -------------------------------------------------------------

  _onData(chunk) {
    this.chunks.push(chunk)
    this.size += chunk.length
    try {
      this._drain()
    } catch {
      // Flux illisible : on repart de zéro plutôt que de bloquer la connexion.
      this.chunks = []
      this.size = 0
      this.expected = null
    }
  }

  _take() {
    const buf = this.chunks.length === 1 ? this.chunks[0] : Buffer.concat(this.chunks, this.size)
    this.chunks = [buf]
    return buf
  }

  _keep(buf) {
    this.chunks = buf.length ? [buf] : []
    this.size = buf.length
  }

  _drain() {
    for (;;) {
      if (this.expected === null) {
        if (!this.size) return
        const buf = this._take()
        const end = buf.indexOf('\r\n\r\n')
        if (end === -1) {
          // En-tête incomplet ; au-delà d'une taille raisonnable, c'est du bruit sur stdout.
          if (buf.length > MAX_HEADER) this._keep(Buffer.alloc(0))
          return
        }
        const header = buf.subarray(0, end).toString('latin1')
        const m = /(?:^|[\r\n])\s*Content-Length\s*:\s*(\d+)/i.exec(header)
        if (!m) {
          // Journal écrit sur stdout par le serveur : on se recale sur le prochain en-tête.
          const next = buf.indexOf('Content-Length', 1)
          this._keep(next === -1 ? buf.subarray(end + 4) : buf.subarray(next))
          continue
        }
        const length = Number(m[1])
        if (!(length >= 0 && length <= MAX_MESSAGE)) {
          this._keep(buf.subarray(end + 4))
          continue
        }
        this.expected = length
        this._keep(buf.subarray(end + 4))
      }
      if (this.size < this.expected) return
      const buf = this._take()
      const body = buf.subarray(0, this.expected)
      this._keep(buf.subarray(this.expected))
      this.expected = null
      let msg
      try {
        msg = JSON.parse(body.toString('utf8'))
      } catch {
        continue
      }
      this._dispatch(msg)
    }
  }

  _dispatch(msg) {
    if (!msg || typeof msg !== 'object') return
    const hasId = msg.id !== undefined && msg.id !== null
    if (typeof msg.method === 'string') {
      if (hasId) this._serverRequest(msg)
      else {
        try { this.emit('notification', msg.method, msg.params) } catch { /* écouteur fautif : ignoré */ }
      }
      return
    }
    if (!hasId) return
    const entry = this.pending.get(msg.id)
    if (!entry) return
    this.pending.delete(msg.id)
    if (msg.error) {
      const e = msg.error
      entry.settle(new LspError(String(e.message || 'Unknown error'), { code: e.code ?? null, method: entry.method, data: e.data }))
    } else entry.settle(null, msg.result === undefined ? null : msg.result)
  }

  async _serverRequest(msg) {
    let result = null
    let error = null
    try {
      if (!this.onRequest) throw Object.assign(new Error(`Unhandled method ${msg.method}`), { code: ERRORS.MethodNotFound })
      result = await this.onRequest(msg.method, msg.params)
      if (result === undefined) result = null
    } catch (err) {
      error = { code: Number.isInteger(err?.code) ? err.code : -32603, message: String(err?.message || err) }
    }
    this._send(error ? { jsonrpc: '2.0', id: msg.id, error } : { jsonrpc: '2.0', id: msg.id, result })
  }

  // --- Écriture -------------------------------------------------------------------------

  _send(obj) {
    if (!this.alive || !this.proc.stdin.writable) return false
    const body = Buffer.from(JSON.stringify(obj), 'utf8')
    try {
      this.proc.stdin.write(Buffer.concat([Buffer.from(`Content-Length: ${body.length}\r\n\r\n`, 'ascii'), body]))
      return true
    } catch {
      return false
    }
  }

  notify(method, params) {
    return this._send(params === undefined ? { jsonrpc: '2.0', method } : { jsonrpc: '2.0', method, params })
  }

  /**
   * Requête au serveur. Rejette avec une LspError (code 'timeout', 'exited' ou code
   * JSON-RPC) ou une AbortError si `signal` est déclenché ($/cancelRequest envoyé).
   */
  request(method, params, { timeoutMs = 20000, signal } = {}) {
    if (signal && signal.aborted) return Promise.reject(abortError())
    if (!this.alive) return Promise.reject(new LspError(`${this.exitInfo ? this.describeExit() : `The language server ${this.name} is not running`} (${method}).`, { code: 'exited', method }))
    const id = ++this.nextId
    return new Promise((resolve, reject) => {
      const entry = { method, timer: null, onAbort: null, settle: null }
      entry.settle = (err, value) => {
        clearTimeout(entry.timer)
        if (signal && entry.onAbort) signal.removeEventListener('abort', entry.onAbort)
        if (err) reject(err)
        else resolve(value)
      }
      if (timeoutMs > 0) {
        entry.timer = setTimeout(() => {
          if (!this.pending.has(id)) return
          this.pending.delete(id)
          this.notify('$/cancelRequest', { id })
          entry.settle(new LspError(`The language server ${this.name} did not answer ${method} within ${Math.round(timeoutMs / 100) / 10} s.`, { code: 'timeout', method }))
        }, timeoutMs)
      }
      if (signal) {
        entry.onAbort = () => {
          if (!this.pending.has(id)) return
          this.pending.delete(id)
          this.notify('$/cancelRequest', { id })
          entry.settle(abortError())
        }
        signal.addEventListener('abort', entry.onAbort, { once: true })
      }
      this.pending.set(id, entry)
      if (!this._send(params === undefined ? { jsonrpc: '2.0', id, method } : { jsonrpc: '2.0', id, method, params })) {
        this.pending.delete(id)
        entry.settle(new LspError(`Could not send ${method} to the language server ${this.name}: its input is closed.`, { code: 'exited', method }))
      }
    })
  }

  /** Attend la fin du processus (true) ou l'expiration du délai (false). */
  waitExit(timeoutMs) {
    if (!this.proc || this.exited) return Promise.resolve(true)
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.off('exit', onExit)
        resolve(false)
      }, Math.max(0, timeoutMs))
      const onExit = () => {
        clearTimeout(timer)
        resolve(true)
      }
      this.once('exit', onExit)
    })
  }

  /**
   * Arrêt propre : `shutdown` (borné), `exit`, attente de la fin du processus, puis arrêt
   * de l'arbre de processus (les enfants d'un .cmd ou du proxy rustup survivraient sinon).
   */
  async stop({ timeoutMs = 2000 } = {}) {
    this.stopping = true
    if (this.alive) {
      try { await this.request('shutdown', undefined, { timeoutMs }) } catch { /* serveur bloqué : arrêt forcé */ }
      this.notify('exit')
      try { this.proc.stdin.end() } catch { /* déjà fermé */ }
      await this.waitExit(Math.min(1000, timeoutMs))
    }
    await killTree(this.proc)
  }

  /** Arrêt immédiat de l'arbre de processus (synchrone : fin du processus Node). */
  killSync() {
    this.stopping = true
    killTreeSync(this.proc)
  }
}

module.exports = { LspClient, LspError, ERRORS, killTree, killTreeSync, killTreesSync, isRunning }
