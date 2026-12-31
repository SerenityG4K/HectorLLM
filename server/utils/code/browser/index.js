'use strict'

// Gestionnaire du navigateur intégré d'Hector Code (contrat §2.2). Le serveur fait foi : il
// pilote les pages par CDP, que la vue soit dans le panneau de la fenêtre d'Hector (backend
// « pane » : vues WebView2 du client, port CDP donné par l'hôte) ou dans un Edge sans
// fenêtre lancé par le serveur (backend « headless » : repli et tests).
//
// Un navigateur par session Code (essais Qwen4, n° 24) : chaque onglet appartient à une
// session (ou à aucune), chaque session a son onglet actif et ne voit ni ne pilote les onglets
// des autres. Profil séparé par session : profil WebView2 nommé dans le panneau (le client),
// contexte de navigation isolé dans Edge sans fenêtre. Un client qui n'annonce pas
// `perSession` dans son état garde l'ancien fonctionnement (onglets partagés).
//
// API : status, ensure, openTab, closeTab, selectTab, page, activity, requestShow, domainOf,
// approvedDomain, approveDomain, forgetSession, shutdown (+ quelques fonctions de service
// pour les outils). `sessionId` (options) : session de l'appel ; absent = toutes.

const path = require('node:path')
const crypto = require('node:crypto')
const { EventEmitter } = require('node:events')
const { Connection, fetchVersion } = require('./cdp')
const headless = require('./headless')
const host = require('./host')
const policy = require('./url-policy')
const { agentCall } = require('./page-scripts')

const IDLE_MS = 15 * 60 * 1000
const OPEN_TIMEOUT_MS = 15000
const LOAD_TIMEOUT_MS = 15000
const ACTION_NAV_TIMEOUT_MS = 10000
const CONSOLE_MAX = 500
const NETWORK_MAX = 500
const EVENTS_MAX = 100
// Délai après la dernière action du modèle sur un onglet du panneau pendant lequel une
// navigation lui est encore attribuée (et non à l'utilisateur).
const MODEL_GRACE_MS = 5000
const WORLD_NAME = 'hector'

const sleep = (ms) => new Promise((r) => { const t = setTimeout(r, ms); t.unref?.() })

/** Clé de session d'un onglet : identifiant, ou null (aucune session). */
function sessionKey(sessionId) {
  return sessionId === undefined || sessionId === null || sessionId === '' ? null : String(sessionId)
}

// Approbations de domaine par l'utilisateur valables pour toutes les sessions (client sans
// navigateur par session : onglets partagés).
const ALL_SESSIONS = Symbol('toutes les sessions')

const ALPHABET = 'abcdefghijklmnopqrstuvwxyz0123456789'
/** Identifiant d'onglet : « t » + 8 caractères [a-z0-9] (contrat §1.4). */
function newTabId() {
  return 't' + Array.from(crypto.randomBytes(8), (b) => ALPHABET[b % 36]).join('')
}

function dataDir() {
  try { return require('../../database').dataDir() } catch { return process.env.HECTOR_DATA_DIR || path.join(require('node:os').homedir(), '.hectorllm') }
}

function settingsCode(settings) {
  if (settings && typeof settings === 'object') return settings.code || {}
  try { return require('../../../models/setting').loadSettings().code || {} } catch { return {} }
}

// --- Objets distants (console, JavaScript) --------------------------------------------------

function previewText(p) {
  if (!p) return ''
  const items = (p.properties || []).map((x) => (p.subtype === 'array' ? '' : `${x.name}: `) + (x.type === 'string' ? JSON.stringify(x.value) : x.value))
  const more = p.overflow ? ', …' : ''
  return p.subtype === 'array' ? `[${items.join(', ')}${more}]` : `{${items.join(', ')}${more}}`
}

/** RemoteObject CDP → texte lisible (arguments de console). */
function remoteText(o) {
  if (!o) return ''
  if (o.type === 'string') return String(o.value)
  if (o.unserializableValue !== undefined) return String(o.unserializableValue)
  if (o.type === 'undefined') return 'undefined'
  if (o.value !== undefined) return o.value === null ? 'null' : typeof o.value === 'object' ? JSON.stringify(o.value) : String(o.value)
  if (o.preview && (o.subtype === 'array' || !o.subtype)) return previewText(o.preview)
  return String(o.description || o.className || o.type)
}

function exceptionText(details) {
  if (!details) return 'Unknown error'
  const ex = details.exception
  let text = (ex && (ex.description || remoteText(ex))) || details.text || 'Uncaught error'
  if (/^Uncaught$/.test(details.text || '') && ex?.description) text = ex.description
  return String(text).split('\n').slice(0, 6).join('\n')
}

// Objets rendus par leur description plutôt que sérialisés en JSON.
const NOT_JSON_SUBTYPES = new Set(['node', 'error', 'regexp', 'date', 'promise', 'proxy', 'weakmap', 'weakset', 'map', 'set', 'generator', 'iterator', 'arraybuffer', 'typedarray', 'dataview', 'wasmvalue', 'trustedtype'])

const CONSOLE_LEVELS = { log: 'log', info: 'info', warning: 'warn', warn: 'warn', error: 'error', debug: 'debug', verbose: 'debug', assert: 'error', trace: 'debug', dir: 'log', dirxml: 'log', table: 'log', count: 'log', timeEnd: 'log' }

// --- Page -----------------------------------------------------------------------------------

/** Onglet vierge : about:blank, ou la page `data:` de repli du client (« Nouvel onglet »). */
function isBlankPage(url) {
  const u = String(url || '').trim().toLowerCase()
  return !u || u === 'about:blank' || (u.startsWith('data:') && u.includes('hector-blank'))
}
/**
 * Identité de la base ouverte, gardée dans son en-tête. La fenêtre n'efface les profils de
 * navigation des sessions absentes de notre liste que s'ils viennent de cette base : une autre
 * (essai, dossier de données changé, base remise à neuf) ne sait rien d'eux.
 */
function databaseId() {
  const db = require('../../database').getDb()
  let id = db.pragma('application_id', { simple: true })
  if (!id) db.pragma(`application_id = ${(id = require('node:crypto').randomInt(1, 2 ** 31 - 1))}`)
  return String(id)
}


/** Une cible CDP « page » attachée (un onglet du panneau ou d'Edge sans fenêtre). */
class Page extends EventEmitter {
  constructor(backend, targetInfo, session) {
    super()
    this.setMaxListeners(0)
    this.backend = backend
    this.targetId = targetInfo.targetId
    this.session = session
    this.tabId = null
    this.url = targetInfo.url || ''
    this.title = targetInfo.title || ''
    this.loading = false
    this.mainFrameId = targetInfo.targetId
    this.openerId = targetInfo.openerId || null
    this.createdAt = Date.now()
    this.console = []
    this.consoleTotal = 0
    this.network = new Map()
    this.inflight = new Set()
    this.navSeq = 0
    this.loadSeq = 0
    this.startSeq = 0
    this.events = []
    this.eventSeq = 0
    this.world = null
    this.shotScale = 1
    this.shotCount = 0
    this.modelActive = 0
    this.lastModelAt = 0
    this.emulation = null
    this.closed = false
    this.ready = null
    // Session propriétaire (Edge sans fenêtre ; dans le panneau, elle vient de l'état de l'hôte).
    this.sessionKey = null
  }

  get name() {
    return this.backend.name
  }

  /** Active les domaines CDP utiles et installe les auditeurs. */
  async init() {
    const s = this.session
    s.on('Page.frameNavigated', ({ frame }) => {
      if (frame.parentId) return
      this.mainFrameId = frame.id
      const prev = this.url
      this.url = frame.url + (frame.urlFragment || '')
      this.navSeq++
      this.world = null
      // Nouveau document : console et réseau repartent de zéro (comme les DevTools), en gardant
      // la requête du document lui-même (statut HTTP de la navigation).
      this.console = []
      if (frame.loaderId && this.network.has(frame.loaderId)) {
        for (const id of [...this.network.keys()]) {
          if (id === frame.loaderId) break
          this.network.delete(id)
          this.inflight.delete(id)
        }
      }
      this.emit('navigated', { url: this.url, prev })
      this.backend.manager.observeNavigation(this, prev, this.url)
      this.syncBackground()
    })
    s.on('Page.navigatedWithinDocument', ({ frameId, url }) => {
      if (frameId !== this.mainFrameId) return
      const prev = this.url
      this.url = url
      this.navSeq++
      this.backend.manager.observeNavigation(this, prev, url)
    })
    s.on('Page.frameStartedLoading', ({ frameId }) => {
      if (frameId !== this.mainFrameId) return
      this.loading = true
      this.startSeq++
    })
    s.on('Page.frameStoppedLoading', ({ frameId }) => {
      if (frameId !== this.mainFrameId) return
      this.loading = false
      this.emit('stopped')
    })
    s.on('Page.loadEventFired', () => {
      this.loading = false
      this.loadSeq++
      this.emit('load')
    })
    s.on('Page.domContentEventFired', () => this.emit('dom'))
    s.on('Page.javascriptDialogOpening', (p) => this.onDialog(p))
    s.on('Runtime.executionContextsCleared', () => { this.world = null })
    s.on('Runtime.executionContextDestroyed', ({ executionContextId }) => { if (executionContextId === this.world) this.world = null })
    s.on('Runtime.consoleAPICalled', (p) => {
      const frame = p.stackTrace?.callFrames?.[0]
      this.pushConsole({
        level: CONSOLE_LEVELS[p.type] || 'log',
        text: (p.args || []).map(remoteText).join(' ').slice(0, 4000) || (p.type === 'assert' ? 'Assertion failed' : ''),
        source: 'console-api',
        url: frame?.url || undefined,
        line: frame ? frame.lineNumber + 1 : undefined,
        time: Math.round(p.timestamp || Date.now()),
      })
    })
    s.on('Runtime.exceptionThrown', ({ timestamp, exceptionDetails: d }) => {
      this.pushConsole({ level: 'error', text: `Uncaught ${exceptionText(d)}`.replace(/^Uncaught Uncaught/, 'Uncaught').slice(0, 4000), source: 'exception', url: d?.url || undefined, line: d ? d.lineNumber + 1 : undefined, time: Math.round(timestamp || Date.now()) })
    })
    s.on('Log.entryAdded', ({ entry }) => {
      this.pushConsole({ level: CONSOLE_LEVELS[entry.level] || 'log', text: String(entry.text || '').slice(0, 4000), source: entry.source, url: entry.url || undefined, line: entry.lineNumber !== undefined ? entry.lineNumber + 1 : undefined, time: Math.round(entry.timestamp || Date.now()) })
    })
    s.on('Network.requestWillBeSent', (p) => {
      const prev = this.network.get(p.requestId)
      const entry = prev || { requestId: p.requestId, method: p.request.method, url: p.request.url, type: p.type || 'Other', status: null, mimeType: '', started: p.wallTime ? Math.round(p.wallTime * 1000) : Date.now(), ts: p.timestamp }
      if (prev && p.redirectResponse) {
        // Redirection : la requête garde son identifiant ; l'adresse finale est retenue.
        entry.redirects = (entry.redirects || 0) + 1
        entry.url = p.request.url
      }
      this.network.set(p.requestId, entry)
      this.inflight.add(p.requestId)
      if (this.network.size > NETWORK_MAX) this.network.delete(this.network.keys().next().value)
    })
    s.on('Network.responseReceived', ({ requestId, type, response }) => {
      const e = this.network.get(requestId)
      if (!e) return
      e.status = response.status
      e.mimeType = response.mimeType || ''
      e.type = type || e.type
      if (response.fromDiskCache || response.fromServiceWorker) e.cached = true
    })
    s.on('Network.loadingFinished', ({ requestId, encodedDataLength, timestamp }) => {
      const e = this.network.get(requestId)
      if (e) {
        e.size = Math.round(encodedDataLength || 0)
        if (e.ts && timestamp) e.durationMs = Math.round((timestamp - e.ts) * 1000)
        e.done = true
      }
      this.inflight.delete(requestId)
      this.emit('net')
    })
    s.on('Network.loadingFailed', ({ requestId, errorText, canceled, blockedReason, timestamp }) => {
      const e = this.network.get(requestId)
      if (e) {
        e.failed = blockedReason ? `blocked (${blockedReason})` : canceled ? 'canceled' : errorText || 'failed'
        if (e.ts && timestamp) e.durationMs = Math.round((timestamp - e.ts) * 1000)
        e.done = true
      }
      this.inflight.delete(requestId)
      this.emit('net')
    })
    s.on('detached', () => this.markClosed())

    const quiet = { timeoutMs: 10000 }
    await Promise.all([
      s.send('Page.enable', {}, quiet),
      s.send('Runtime.enable', {}, quiet),
      s.send('Network.enable', { maxTotalBufferSize: 16 * 1024 * 1024, maxResourceBufferSize: 4 * 1024 * 1024 }, quiet),
      s.send('Log.enable', {}, quiet).catch(() => {}),
    ])
    // Requêtes des pages vers l'API d'Hector bloquées (en plus de la politique de navigation).
    await s.send('Network.setBlockedURLs', { urls: policy.blockedUrlPatterns() }, quiet).catch(() => {})
    try {
      const { frameTree } = await s.send('Page.getFrameTree', {}, quiet)
      this.mainFrameId = frameTree.frame.id
      this.url = frameTree.frame.url + (frameTree.frame.urlFragment || '')
    } catch { /* cible fermée entre-temps */ }
    this.syncBackground()
  }

  /**
   * Fond par défaut de la page, là où elle ne peint rien (donc aussi dans ses captures) :
   * blanc, comme dans un navigateur. Les vues du panneau ont le fond du thème de l'appli
   * (sombre en sombre), que garde un onglet vierge. Le client ne voit pas les navigations
   * faites par CDP : c'est au serveur de le poser (essais Qwen4, n° 31).
   */
  syncBackground() {
    if (this.backend.name !== 'pane' || this.closed) return
    const white = !isBlankPage(this.url)
    if (this.whiteBackground === white) return
    this.whiteBackground = white
    this.session.send('Emulation.setDefaultBackgroundColorOverride', white ? { color: { r: 255, g: 255, b: 255, a: 1 } } : {}, { timeoutMs: 5000 })
      .catch(() => { this.whiteBackground = undefined })
  }

  pushConsole(entry) {
    this.consoleTotal++
    this.console.push(entry)
    if (this.console.length > CONSOLE_MAX) this.console.splice(0, this.console.length - CONSOLE_MAX)
  }

  pushEvent(ev) {
    this.events.push({ seq: ++this.eventSeq, ...ev })
    if (this.events.length > EVENTS_MAX) this.events.splice(0, this.events.length - EVENTS_MAX)
  }

  /** Dialogues JS : acceptés d'office quand le modèle agit (ou sans panneau), signalés. */
  onDialog({ type, message, defaultPrompt }) {
    const auto = this.name === 'headless' || this.modelActive > 0 || Date.now() - this.lastModelAt < 1000
    if (!auto) return
    const promptText = type === 'prompt' ? String(defaultPrompt || '') : undefined
    this.session.send('Page.handleJavaScriptDialog', { accept: true, ...(promptText !== undefined ? { promptText } : {}) }, { timeoutMs: 5000 }).catch(() => {})
    this.pushEvent({ kind: 'dialog', type, message: String(message || '').slice(0, 500), accepted: true })
  }

  markClosed() {
    if (this.closed) return
    this.closed = true
    this.emit('closed')
  }

  send(method, params, opts) {
    if (this.closed) return Promise.reject(new Error(`The tab ${this.tabId || this.targetId} was closed. Call BrowserTabs to list the open tabs.`))
    return this.session.send(method, params, opts)
  }

  // --- Évaluation ------------------------------------------------------------------

  async worldId() {
    if (this.world) return this.world
    const { executionContextId } = await this.send('Page.createIsolatedWorld', { frameId: this.mainFrameId, worldName: WORLD_NAME, grantUniveralAccess: false }, { timeoutMs: 10000 })
    this.world = executionContextId
    return executionContextId
  }

  /** Appelle une fonction de l'agent injecté (monde isolé) ; erreurs du script → Error. */
  async agent(method, ...args) {
    for (let attempt = 0; attempt < 3; attempt++) {
      let r
      try {
        const contextId = await this.worldId()
        r = await this.send('Runtime.evaluate', { expression: agentCall(method, ...args), contextId, returnByValue: true, awaitPromise: false, userGesture: true }, { timeoutMs: 20000 })
      } catch (err) {
        // Contexte détruit par une navigation : nouveau monde isolé.
        if (/context|Execution context|Cannot find/i.test(err.message) && attempt < 2) {
          this.world = null
          await sleep(150)
          continue
        }
        throw err
      }
      if (r.exceptionDetails) {
        const text = exceptionText(r.exceptionDetails).replace(/^(Uncaught )?(Error|TypeError): /, '').split('\n')[0]
        if (/Cannot find context|Execution context was destroyed/i.test(text) && attempt < 2) {
          this.world = null
          await sleep(150)
          continue
        }
        const err = new Error(text)
        if (/no longer on the page|not a known ref/.test(text)) err.code = 'stale_ref'
        throw err
      }
      return r.result?.value
    }
    throw new Error('The page kept navigating: try again once it has finished loading.')
  }

  /** Évalue du JavaScript dans la page (monde principal, comme la console). */
  async evaluate(code, { timeoutMs = 30000, signal } = {}) {
    const group = 'hector-js'
    try {
      const r = await this.send('Runtime.evaluate', {
        expression: code, objectGroup: group, awaitPromise: true, returnByValue: false, userGesture: true, replMode: true, generatePreview: true, timeout: timeoutMs,
      }, { timeoutMs: timeoutMs + 3000, signal })
      if (r.exceptionDetails) return { error: exceptionText(r.exceptionDetails), type: 'error' }
      const o = r.result || {}
      let type = o.subtype ? `${o.type}:${o.subtype}` : o.type
      let value
      if (o.type === 'undefined') value = undefined
      else if (o.objectId && o.type === 'object' && !NOT_JSON_SUBTYPES.has(o.subtype)) {
        try {
          const v = await this.send('Runtime.callFunctionOn', { objectId: o.objectId, functionDeclaration: 'function(){ return this }', returnByValue: true }, { timeoutMs: 10000 })
          value = v.result?.value
        } catch {
          value = remoteText(o)
          type += ' (not serializable)'
        }
      } else if (o.value !== undefined) value = o.value
      else if (o.unserializableValue !== undefined) value = o.unserializableValue
      else value = remoteText(o)
      if (o.type === 'object' && o.subtype === 'node') value = o.description
      return { value, type }
    } finally {
      this.send('Runtime.releaseObjectGroup', { objectGroup: group }, { timeoutMs: 5000 }).catch(() => {})
    }
  }

  // --- Navigation -------------------------------------------------------------------

  /** Attend un événement de chargement postérieur à `afterSeq` (vrai) ou le délai (faux). */
  waitForLoad(afterSeq, { timeoutMs = LOAD_TIMEOUT_MS, signal } = {}) {
    if (this.loadSeq > afterSeq) return Promise.resolve(true)
    return new Promise((resolve) => {
      let done = false
      const finish = (v) => {
        if (done) return
        done = true
        clearTimeout(timer)
        this.off('load', check)
        this.off('closed', onClosed)
        signal?.removeEventListener?.('abort', onAbort)
        resolve(v)
      }
      const check = () => { if (this.loadSeq > afterSeq) finish(true) }
      const onClosed = () => finish(false)
      const onAbort = () => finish(false)
      const timer = setTimeout(() => finish(false), timeoutMs)
      timer.unref?.()
      this.on('load', check)
      this.on('closed', onClosed)
      signal?.addEventListener?.('abort', onAbort, { once: true })
    })
  }

  /** Laisse les requêtes lancées après le chargement se terminer (≤ maxMs, 300 ms de calme). */
  async settle({ maxMs = 1500, quietMs = 300, signal } = {}) {
    const end = Date.now() + maxMs
    let quietSince = this.inflight.size ? 0 : Date.now()
    while (Date.now() < end && !signal?.aborted && !this.closed) {
      if (this.inflight.size === 0) {
        if (!quietSince) quietSince = Date.now()
        if (Date.now() - quietSince >= quietMs) return
      } else quietSince = 0
      await sleep(50)
    }
  }

  /** URL, titre et état de chargement à jour (lus dans la page). */
  async refreshInfo() {
    try {
      const r = await this.send('Runtime.evaluate', { expression: '({ url: location.href, title: document.title, readyState: document.readyState })', returnByValue: true }, { timeoutMs: 5000 })
      const v = r.result?.value
      if (v && typeof v.url === 'string') {
        this.url = v.url
        this.title = String(v.title || '')
        this.loading = v.readyState === 'loading'
      }
    } catch { /* page occupée (dialogue, chargement) : valeurs connues */ }
    return { url: this.url, title: this.title, loading: this.loading }
  }

  /**
   * Ouvre une adresse (déjà vérifiée par la politique d'URL) et attend son chargement.
   * @returns {Promise<{ finalUrl, title, status: number|null, loading: boolean, download?: boolean }>}
   */
  async navigate(url, { signal, timeoutMs = LOAD_TIMEOUT_MS } = {}) {
    const before = this.loadSeq
    const evBefore = this.eventSeq
    const r = await this.send('Page.navigate', { url }, { signal, timeoutMs: timeoutMs + 5000 })
    if (r.errorText) {
      if (r.isDownload || /ERR_ABORTED/.test(r.errorText) && this.events.some((e) => e.seq > evBefore && e.kind === 'download')) {
        const info = await this.refreshInfo()
        return { finalUrl: info.url, title: info.title, status: null, loading: false, download: true }
      }
      const err = new Error(`Navigation to ${url} failed: ${r.errorText}.`)
      err.code = r.errorText
      throw err
    }
    let loading = false
    if (r.loaderId) {
      loading = !(await this.waitForLoad(before, { timeoutMs, signal }))
      if (!loading) await this.settle({ signal })
    } else {
      await sleep(100)
    }
    const doc = r.loaderId ? this.network.get(r.loaderId) : null
    const info = await this.refreshInfo()
    return { finalUrl: info.url, title: info.title, status: doc?.status ?? null, loading: loading || info.loading }
  }

  /** Précédent (-1) / suivant (+1) dans l'historique de l'onglet. */
  async history(delta, { signal } = {}) {
    const { currentIndex, entries } = await this.send('Page.getNavigationHistory', {}, { timeoutMs: 10000 })
    const target = entries[currentIndex + delta]
    if (!target) return null
    const before = this.loadSeq
    const navBefore = this.navSeq
    await this.send('Page.navigateToHistoryEntry', { entryId: target.id }, { signal, timeoutMs: 10000 })
    // Retour depuis le cache (bfcache) : pas d'événement load, seulement frameNavigated.
    const end = Date.now() + LOAD_TIMEOUT_MS
    while (Date.now() < end && !signal?.aborted && this.loadSeq <= before) {
      if (this.navSeq > navBefore && !this.loading) break
      await sleep(50)
    }
    await this.settle({ signal, maxMs: 1000 })
    const info = await this.refreshInfo()
    return { finalUrl: info.url, title: info.title, status: null, loading: info.loading }
  }

  async reload({ signal } = {}) {
    const before = this.loadSeq
    await this.send('Page.reload', { ignoreCache: false }, { signal, timeoutMs: 10000 })
    const ok = await this.waitForLoad(before, { signal })
    if (ok) await this.settle({ signal })
    const info = await this.refreshInfo()
    return { finalUrl: info.url, title: info.title, status: null, loading: !ok || info.loading }
  }

  // --- Actions ----------------------------------------------------------------------

  /** Repère avant une action (navigation, dialogues, nouveaux onglets qu'elle provoque). */
  mark() {
    return { navSeq: this.navSeq, loadSeq: this.loadSeq, startSeq: this.startSeq, eventSeq: this.eventSeq, url: this.url }
  }

  /**
   * Après une action : si elle a lancé une navigation, attend son chargement (≤ 10 s).
   * @returns {Promise<{ navigated: boolean, loading: boolean, events: object[] }>}
   */
  async afterAction(mark, { signal, waitMs = 250 } = {}) {
    await sleep(waitMs)
    // Fenêtre ouverte par la page pendant l'action : attendre qu'elle soit rattachée (≤ 2 s).
    if (this.backend.attaching.size) {
      await Promise.race([Promise.allSettled([...this.backend.attaching.values()]), sleep(2000)])
    }
    let loading = false
    if (this.startSeq !== mark.startSeq || this.loading) {
      const ok = await this.waitForLoad(mark.loadSeq, { timeoutMs: ACTION_NAV_TIMEOUT_MS, signal })
      loading = !ok && this.loading
      if (ok) await this.settle({ signal, maxMs: 1000 })
    } else if (this.inflight.size) {
      await this.settle({ signal, maxMs: 800 })
    }
    if (this.navSeq !== mark.navSeq) await this.refreshInfo()
    return { navigated: this.navSeq !== mark.navSeq, loading, events: this.events.filter((e) => e.seq > mark.eventSeq) }
  }

  // --- Captures ---------------------------------------------------------------------

  /**
   * Fenêtre visible en pixels CSS : { x, y (document), width, height, dpr }, plus la taille de
   * tout le document (pageWidth, pageHeight), au moins celle de la fenêtre.
   */
  async viewport() {
    const m = await this.send('Page.getLayoutMetrics', {}, { timeoutMs: 10000 })
    const vv = m.cssVisualViewport || m.visualViewport
    const cs = m.cssContentSize || m.contentSize || {}
    let dpr = 1
    try {
      const r = await this.send('Runtime.evaluate', { expression: 'window.devicePixelRatio', returnByValue: true }, { timeoutMs: 5000 })
      dpr = Number(r.result?.value) || 1
    } catch { /* défaut 1 */ }
    const width = Math.max(1, Math.round(vv.clientWidth))
    const height = Math.max(1, Math.round(vv.clientHeight))
    return {
      x: vv.pageX, y: vv.pageY, width, height, dpr,
      pageWidth: Math.max(width, Math.round(Number(cs.width) || 0)),
      pageHeight: Math.max(height, Math.round(Number(cs.height) || 0)),
    }
  }

  /** Capture JPEG de `clip` (px CSS du document) ; `beyond` : partie hors de la fenêtre comprise. */
  async capture(clip, outScale, quality, dpr, { beyond = false } = {}) {
    const r = await this.send('Page.captureScreenshot', {
      format: 'jpeg', quality, captureBeyondViewport: beyond, fromSurface: true,
      clip: { x: clip.x, y: clip.y, width: clip.width, height: clip.height, scale: outScale / dpr },
    }, { timeoutMs: 15000 })
    return r.data
  }
}

// --- Backends -----------------------------------------------------------------------------

/** Une connexion CDP (panneau ou Edge sans fenêtre) et ses pages. */
class Backend {
  constructor(name, manager) {
    this.name = name
    this.manager = manager
    this.conn = null
    this.port = null
    this.targets = new Map() // targetId → Page
    this.expected = new Map() // targetId → { tabId, key } (onglets créés par le serveur en headless)
    this.attaching = new Map() // targetId → Promise<Page|null>
    this.connecting = null
    this.contexts = new Map() // session → Promise<browserContextId> (Edge sans fenêtre : profil par session)
  }

  get connected() {
    return !!this.conn && !this.conn.closed
  }

  pages() {
    return [...this.targets.values()].filter((p) => p.tabId && !p.closed)
  }

  find(tabId) {
    return this.pages().find((p) => p.tabId === tabId) || null
  }

  async connect(wsUrl, port) {
    const conn = await Connection.open(wsUrl, { timeoutMs: 10000 })
    this.conn = conn
    this.port = port
    conn.on('Target.targetCreated', ({ targetInfo }) => this.onTarget(targetInfo))
    conn.on('Target.targetInfoChanged', ({ targetInfo }) => this.onTargetChanged(targetInfo))
    conn.on('Target.targetDestroyed', ({ targetId }) => this.onTargetGone(targetId))
    conn.on('Target.detachedFromTarget', ({ targetId }) => { if (targetId) this.onTargetGone(targetId) })
    conn.on('Browser.downloadWillBegin', (p) => this.manager.onDownload(this, p))
    conn.on('close', () => this.onClose(conn))
    if (this.name === 'headless') {
      await conn.send('Browser.setDownloadBehavior', { behavior: 'deny', eventsEnabled: true }).catch(() => {})
    }
    await conn.send('Target.setDiscoverTargets', { discover: true })
    // Cibles déjà présentes : rattachées tout de suite (les événements targetCreated suivent aussi).
    const { targetInfos } = await conn.send('Target.getTargets')
    await Promise.all(targetInfos.filter((t) => t.type === 'page').map((t) => this.attach(t)))
  }

  onClose(conn) {
    if (this.conn !== conn) return
    this.conn = null
    for (const p of this.targets.values()) p.markClosed()
    this.targets.clear()
    this.attaching.clear()
    this.manager.onBackendClosed(this)
  }

  disconnect() {
    const conn = this.conn
    if (conn) conn.close()
  }

  onTarget(info) {
    if (info.type !== 'page') return
    this.attach(info).catch(() => {})
  }

  attach(info) {
    if (this.targets.has(info.targetId)) return Promise.resolve(this.targets.get(info.targetId))
    if (this.attaching.has(info.targetId)) return this.attaching.get(info.targetId)
    const conn = this.conn
    const p = (async () => {
      if (!conn || conn.closed) return null
      let sessionId
      try {
        ({ sessionId } = await conn.send('Target.attachToTarget', { targetId: info.targetId, flatten: true }, undefined, { timeoutMs: 10000 }))
      } catch {
        return null
      }
      const page = new Page(this, info, conn.session(sessionId))
      this.targets.set(info.targetId, page)
      page.ready = page.init().then(() => true, () => false)
      if (!(await page.ready) && page.session.detached) {
        this.targets.delete(info.targetId)
        return null
      }
      await this.manager.adopt(this, page)
      return page
    })()
    this.attaching.set(info.targetId, p)
    p.finally(() => this.attaching.delete(info.targetId))
    return p
  }

  onTargetChanged(info) {
    const page = this.targets.get(info.targetId)
    if (!page) return
    if (info.title !== undefined) page.title = info.title
    if (info.url && info.url !== page.url && !page.navSeq) page.url = info.url
    if (!page.tabId && this.name === 'pane') this.manager.identify(this, page).catch(() => {})
  }

  onTargetGone(targetId) {
    const page = this.targets.get(targetId)
    if (!page) return
    this.targets.delete(targetId)
    page.markClosed()
    this.manager.onPageClosed(this, page)
  }
}

// --- Gestionnaire ----------------------------------------------------------------------------

class BrowserManager extends EventEmitter {
  constructor() {
    super()
    this.setMaxListeners(0)
    this.pane = new Backend('pane', this)
    this.headless = new Backend('headless', this)
    this.headlessProc = null
    this.headlessStarting = null
    this.activeHeadless = null // dernier onglet actif, toutes sessions confondues
    this.activeBySession = new Map() // session → onglet actif (Edge sans fenêtre)
    this.owners = new Map() // tabId → session (onglets ouverts par le serveur)
    this.spare = new Set() // pages vierges d'Edge sans fenêtre (première fenêtre) réutilisables
    this.pendingOpens = new Map() // tabId → { at } (ouvertures demandées à l'hôte)
    this.modelTabs = new Map() // tabId → dernière action du modèle (ms)
    this.sessionDomains = new Map()
    this.userDomains = new Map() // session (ou ALL_SESSIONS) → domaines ouverts par l'utilisateur
    this.downloads = []
    this.config = { backend: 'auto', browserPath: '' }
    this.options = { idleMs: IDLE_MS, profileDir: null }
    this.idleTimer = null
    this.lastUse = 0
    this.onHostState = (prev, next) => this.hostStateChanged(prev, next)
    this.onHostDisconnect = () => this.hostGone()
    host.on('state', this.onHostState)
    host.on('disconnect', this.onHostDisconnect)
    // Bonjour à l'hôte : le serveur sépare les navigateurs par session (`perSession`), et la
    // liste des sessions existantes (le client efface les profils des sessions supprimées).
    host.helloInfo = () => {
      try {
        // Sessions Code, et navigateurs des discussions du Chat (« chat-<id> », utils/tools/browser.js).
        const chats = require('../../tools/browser').existingSessions()
        return { perSession: true, base: databaseId(), sessions: [...require('../../../models/codeSession').listSessions().map((s) => s.id), ...chats] }
      } catch {
        return { perSession: true }
      }
    }
  }

  // --- Configuration ----------------------------------------------------------------

  updateConfig(settings) {
    const code = settingsCode(settings)
    const backend = ['auto', 'pane', 'headless'].includes(code.browserBackend) ? code.browserBackend : 'auto'
    this.config = { backend, browserPath: typeof code.browserPath === 'string' ? code.browserPath : '' }
    return this.config
  }

  /** Options de service (tests) : délai d'inactivité, dossier du profil sans fenêtre. */
  configure(opts = {}) {
    if (opts.idleMs !== undefined) this.options.idleMs = opts.idleMs
    if (opts.profileDir !== undefined) this.options.profileDir = opts.profileDir
    if (opts.backend !== undefined || opts.browserPath !== undefined) {
      this.config = { ...this.config, ...(opts.backend !== undefined ? { backend: opts.backend } : {}), ...(opts.browserPath !== undefined ? { browserPath: opts.browserPath } : {}) }
    }
  }

  profileDir() {
    return this.options.profileDir || path.join(dataDir(), 'browser', 'headless')
  }

  hostUsable() {
    return host.connected && !host.state.error
  }

  /** Backend que le prochain appel utilisera, sans rien démarrer. */
  backendName() {
    if (this.config.backend === 'headless') return 'headless'
    if (this.config.backend === 'pane') return 'pane'
    return this.hostUsable() ? 'pane' : 'headless'
  }

  backend(name) {
    return name === 'pane' ? this.pane : this.headless
  }

  // --- État -------------------------------------------------------------------------

  /**
   * État du navigateur. `sessionId` donné : onglets et onglet actif de cette session seulement
   * (un navigateur par session) ; absent : tous les onglets (diagnostic).
   */
  status({ sessionId } = {}) {
    const usingPane = this.config.backend !== 'headless' && this.hostUsable()
    const backend = usingPane ? 'pane' : this.headless.connected ? 'headless' : this.config.backend === 'pane' ? 'pane' : null
    const name = backend === 'pane' ? 'pane' : 'headless'
    const mine = (tabId) => this.belongs(tabId, sessionId, name)
    const activeTab = this.activeTabId(name, sessionId)
    let tabs
    if (backend === 'pane') {
      tabs = host.state.tabs.filter((t) => mine(t.tabId)).map((t) => {
        const p = this.pane.find(t.tabId)
        const active = sessionId === undefined && this.perSession() ? t.active : t.tabId === activeTab
        return { tabId: t.tabId, url: t.url || p?.url || '', title: t.title || p?.title || '', loading: !!t.loading, active, ...(this.perSession() ? { sessionId: t.sessionId } : {}) }
      })
    } else {
      tabs = this.headless.pages().filter((p) => mine(p.tabId)).map((p) => {
        const active = sessionId === undefined ? this.activeBySession.get(p.sessionKey) === p.tabId : p.tabId === activeTab
        return { tabId: p.tabId, url: p.url, title: p.title, loading: p.loading, active, sessionId: p.sessionKey }
      })
    }
    // Panneau, un navigateur par session : la page n'est à l'écran que pour la session affichée.
    const shown = !this.perSession() || sessionId === undefined || host.state.session === sessionKey(sessionId)
    return {
      backend,
      hostConnected: host.connected,
      visible: backend === 'pane' ? host.state.visible && shown : false,
      paneOpen: host.state.paneOpen,
      activeTab: activeTab || null,
      tabs,
      ...(this.perSession() ? { perSession: true, session: host.state.session } : {}),
      ...(host.state.error ? { hostError: host.state.error } : {}),
      ...(this.headless.connected ? { headless: { pid: this.headlessProc?.pid ?? null, product: this.headlessProc?.product || '' } } : {}),
    }
  }

  /** Le client héberge un navigateur par session (il l'annonce dans son état). */
  perSession() {
    return host.connected && host.state.perSession === true
  }

  /** Les onglets de ce backend sont-ils séparés par session ? (Edge sans fenêtre : toujours.) */
  scoped(name) {
    return name === 'headless' || this.perSession()
  }

  /** Session propriétaire d'un onglet (null : aucune). */
  ownerOf(tabId) {
    if (this.perSession()) {
      const t = host.state.tabs.find((x) => x.tabId === tabId)
      if (t) return t.sessionId ?? null
    }
    const page = this.headless.find(tabId)
    if (page) return page.sessionKey
    return this.owners.has(tabId) ? this.owners.get(tabId) : null
  }

  /** L'onglet est-il visible pour la session de l'appel ? (`sessionId` absent : oui.) */
  belongs(tabId, sessionId, name = this.backendOf(tabId)) {
    if (sessionId === undefined || !this.scoped(name)) return true
    return this.ownerOf(tabId) === sessionKey(sessionId)
  }

  /** Backend d'un onglet connu (sinon celui du prochain appel). */
  backendOf(tabId) {
    if (this.headless.find(tabId)) return 'headless'
    if (this.pane.find(tabId) || host.state.tabs.some((t) => t.tabId === tabId)) return 'pane'
    return this.backendName()
  }

  /** Onglet actif d'Edge sans fenêtre : de la session donnée, sinon le dernier actif. */
  activeHeadlessTab(sessionId) {
    if (sessionId === undefined) {
      if (this.activeHeadless && this.headless.find(this.activeHeadless)) return this.activeHeadless
      const pages = this.headless.pages()
      this.activeHeadless = pages.length ? pages[pages.length - 1].tabId : null
      return this.activeHeadless
    }
    const key = sessionKey(sessionId)
    const cur = this.activeBySession.get(key)
    if (cur && this.headless.find(cur)) return cur
    const pages = this.headless.pages().filter((p) => p.sessionKey === key)
    const id = pages.length ? pages[pages.length - 1].tabId : null
    if (id) this.activeBySession.set(key, id)
    else this.activeBySession.delete(key)
    return id
  }

  setActiveHeadless(tabId, key) {
    this.activeHeadless = tabId
    this.activeBySession.set(key, tabId)
  }

  activeTabId(name = this.backendName(), sessionId) {
    if (name === 'pane') {
      if (!this.perSession() || sessionId === undefined) return host.state.activeTab || null
      const key = sessionKey(sessionId)
      return host.state.tabs.find((t) => t.active && t.sessionId === key)?.tabId || null
    }
    return this.activeHeadlessTab(sessionId)
  }

  findPage(tabId) {
    if (!tabId) return null
    return this.pane.find(tabId) || this.headless.find(tabId)
  }

  // --- Démarrage --------------------------------------------------------------------

  /** Backend prêt selon code.browserBackend ; renvoie 'pane' ou 'headless'. */
  async ensure({ signal, settings } = {}) {
    if (settings !== undefined) this.updateConfig(settings)
    this.touch()
    const want = this.config.backend
    if (want === 'pane' || (want === 'auto' && this.hostUsable())) {
      if (!host.connected) {
        throw new Error('The browser pane is not available: the Hector window is not connected (setting code.browserBackend = "pane"). Ask the user to open Hector Code in the Hector window, or switch the browser backend to "auto" to use a headless browser.')
      }
      if (host.state.error) throw new Error(`The browser pane is unavailable: ${host.state.error}`)
      if (host.state.cdpPort) await this.connectPane({ signal })
      return 'pane'
    }
    await this.startHeadless({ signal })
    return 'headless'
  }

  async connectPane({ signal } = {}) {
    const port = host.state.cdpPort
    if (!port) return false
    if (this.pane.connected && this.pane.port === port) return true
    if (this.pane.connecting) return this.pane.connecting
    this.pane.connecting = (async () => {
      if (this.pane.connected) this.pane.disconnect()
      const v = await fetchVersion(port, { timeoutMs: 3000 })
      if (signal?.aborted) throw signal.reason || new Error('Annulé.')
      await this.pane.connect(v.webSocketDebuggerUrl, port)
      return true
    })()
    try {
      return await this.pane.connecting
    } catch (err) {
      throw new Error(`Could not connect to the browser pane (CDP port ${port}): ${err.message}`)
    } finally {
      this.pane.connecting = null
    }
  }

  async startHeadless({ signal } = {}) {
    if (this.headless.connected) return
    if (this.headlessStarting) return this.headlessStarting
    this.headlessStarting = (async () => {
      const exe = headless.findBrowser(this.config.browserPath)
      if (!exe) {
        throw new Error(this.config.browserPath
          ? `The browser set in code.browserPath was not found: ${this.config.browserPath}. Fix the path in Hector Code settings, or clear it to use Edge or Chrome.`
          : 'No headless browser available: Microsoft Edge or Google Chrome was not found on this machine. Open the Hector window so the browser pane can be used, or set code.browserPath to a Chromium executable.')
      }
      const proc = await headless.launch({ executable: exe, profileDir: this.profileDir(), signal })
      try {
        await this.headless.connect(proc.wsUrl, proc.port)
      } catch (err) {
        await proc.close(null).catch(() => {})
        throw new Error(`Could not connect to the headless browser: ${err.message}`)
      }
      this.headlessProc = proc
      proc.exited.then(() => {
        if (this.headlessProc === proc) {
          this.headlessProc = null
          this.headless.disconnect()
        }
      })
    })()
    try {
      await this.headlessStarting
    } finally {
      this.headlessStarting = null
    }
  }

  async stopHeadless() {
    const proc = this.headlessProc
    const conn = this.headless.conn
    this.headlessProc = null
    this.activeHeadless = null
    this.activeBySession.clear()
    this.headless.contexts.clear()
    this.spare.clear()
    if (proc) await proc.close(conn).catch(() => {})
    this.headless.disconnect()
  }

  /** Usage du navigateur : repousse l'arrêt d'Edge sans fenêtre pour inactivité. */
  touch() {
    this.lastUse = Date.now()
    if (this.idleTimer) clearTimeout(this.idleTimer)
    if (!this.options.idleMs) return
    this.idleTimer = setTimeout(() => {
      this.idleTimer = null
      const busy = this.headless.pages().some((p) => p.modelActive > 0)
      if (busy) return this.touch()
      if (this.headless.connected || this.headlessProc) this.stopHeadless().catch(() => {})
    }, this.options.idleMs)
    this.idleTimer.unref?.()
  }

  // --- Pages : association onglet ↔ cible -------------------------------------------

  /** Nouvelle page attachée : identifie son onglet. */
  async adopt(backend, page) {
    if (backend.name === 'headless') {
      const expected = backend.expected.get(page.targetId)
      if (expected) {
        backend.expected.delete(page.targetId)
        page.tabId = expected.tabId
        page.sessionKey = expected.key
        return
      }
      if (page.openerId) {
        // Nouvelle fenêtre ouverte par une page : devient un onglet (contrat §2.6), de la même session.
        const opener = backend.targets.get(page.openerId)
        page.tabId = newTabId()
        page.sessionKey = opener ? opener.sessionKey : null
        this.setActiveHeadless(page.tabId, page.sessionKey)
        if (opener) opener.pushEvent({ kind: 'newTab', tabId: page.tabId, url: page.url })
        return
      }
      // Fenêtre initiale d'Edge (about:blank) : réutilisée pour le premier onglet.
      this.spare.add(page)
      return
    }
    await this.identify(backend, page)
  }

  /** Panneau : lit le marqueur window.__hectorTab injecté par le client. */
  async identify(backend, page) {
    if (page.tabId || page.closed) return page.tabId
    let id = null
    try {
      const r = await page.send('Runtime.evaluate', { expression: 'window.__hectorTab', returnByValue: true }, { timeoutMs: 3000 })
      id = r.result?.value
    } catch { id = null }
    if (typeof id === 'string' && host.TAB_ID_RE.test(id) && !this.pane.find(id)) {
      page.tabId = id
      this.emit('tab', page)
      return id
    }
    if (!page.identifyHooked) {
      page.identifyHooked = true
      const retry = () => { if (!page.tabId) this.identify(backend, page).catch(() => {}) }
      page.session.on('Runtime.executionContextCreated', ({ context }) => { if (context?.auxData?.isDefault) retry() })
      page.on('navigated', retry)
    }
    return null
  }

  onPageClosed(backend, page) {
    this.spare.delete(page)
    if (backend.name === 'headless') {
      if (this.activeHeadless === page.tabId) this.activeHeadless = null
      if (this.activeBySession.get(page.sessionKey) === page.tabId) this.activeBySession.delete(page.sessionKey)
      if (page.tabId) this.owners.delete(page.tabId)
    }
    this.emit('closed', page)
  }

  onBackendClosed(backend) {
    if (backend.name === 'headless') {
      this.spare.clear()
      this.activeHeadless = null
      this.activeBySession.clear()
      backend.contexts.clear()
    }
  }

  onDownload(backend, p) {
    const page = [...backend.targets.values()].find((x) => x.mainFrameId === p.frameId) || backend.pages().find((x) => x.modelActive > 0)
    const ev = { kind: 'download', url: p.url, filename: p.suggestedFilename || '' }
    this.downloads.push({ ...ev, at: Date.now() })
    if (this.downloads.length > 20) this.downloads.shift()
    if (page) page.pushEvent(ev)
  }

  // --- Hôte -------------------------------------------------------------------------

  hostStateChanged(prev, next) {
    // Port CDP changé (WebView2 relancé) : reconnexion au prochain usage.
    if (this.pane.connected && next.cdpPort !== this.pane.port) this.pane.disconnect()
    // Navigation de l'utilisateur dans le panneau (hors de toute action du modèle) : domaine
    // approuvé, pour la session de l'onglet (un navigateur par session) ou pour toutes.
    const before = new Map((prev?.tabs || []).map((t) => [t.tabId, t.url]))
    for (const t of next.tabs || []) {
      if (!t.url || before.get(t.tabId) === t.url) continue
      if (this.isModelTab(t.tabId)) continue
      this.approveUser(t.url, next.perSession ? t.sessionId ?? null : ALL_SESSIONS)
    }
    // Onglets fermés par le client : propriétaires oubliés.
    const now = new Set((next.tabs || []).map((t) => t.tabId))
    for (const id of before.keys()) if (!now.has(id) && !this.pendingOpens.has(id)) this.owners.delete(id)
  }

  hostGone() {
    // Onglets de l'hôte oubliés ; le serveur repasse en headless pour les appels suivants.
    this.pane.disconnect()
    this.pendingOpens.clear()
    for (const [id] of this.owners) if (!this.headless.find(id)) this.owners.delete(id)
  }

  isModelTab(tabId) {
    const page = this.findPage(tabId)
    if (page && page.modelActive > 0) return true
    const at = Math.max(this.modelTabs.get(tabId) || 0, page?.lastModelAt || 0)
    return Date.now() - at < MODEL_GRACE_MS
  }

  observeNavigation(page, prev, url) {
    if (page.backend.name !== 'pane' || !page.tabId) return
    if (this.isModelTab(page.tabId)) return
    this.approveUser(url, this.perSession() ? this.ownerOf(page.tabId) : ALL_SESSIONS)
  }

  /** Domaine ouvert par l'utilisateur dans le panneau : approuvé pour `bucket` (session ou toutes). */
  approveUser(url, bucket = ALL_SESSIONS) {
    let u
    try { u = new URL(url) } catch { return }
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return
    const d = policy.domainOf(u)
    if (!d) return
    let set = this.userDomains.get(bucket)
    if (!set) {
      set = new Set()
      this.userDomains.set(bucket, set)
    }
    set.add(d)
  }

  // --- Onglets ----------------------------------------------------------------------

  /** Ouvre un onglet (url vide = onglet vierge) ; rend son identifiant une fois la cible prête. */
  async openTab(url, { foreground = true, sessionId, signal, settings } = {}) {
    const name = await this.ensure({ signal, settings })
    const parsed = url ? policy.parseNavigationUrl(url) : null
    const tabId = newTabId()
    const key = sessionKey(sessionId)
    this.modelTabs.set(tabId, Date.now())
    this.owners.set(tabId, key)
    if (name === 'pane') {
      const at = Date.now()
      // Cibles non associées déjà connues : jamais prises pour le nouvel onglet (repli §1.4).
      const before = new Set([...this.pane.targets.values()].filter((p) => !p.tabId).map((p) => p.targetId))
      this.pendingOpens.set(tabId, { at })
      try {
        // `sessionId` : session (et profil) du nouvel onglet, pour un client à navigateur par session.
        if (!host.send({ type: 'open', tabId, url: parsed ? parsed.url : '', foreground: foreground !== false, sessionId: key })) {
          throw new Error('The browser pane is not connected anymore. Try again (a headless browser is used when the Hector window is closed).')
        }
        const page = await this.waitForPaneTab(tabId, { at, before, signal })
        if (page.ready) await page.ready
        page.lastModelAt = Date.now()
        if (parsed) {
          // Le client charge l'adresse : attente de la fin du chargement.
          await this.waitReady(page, { signal })
        }
      } finally {
        this.pendingOpens.delete(tabId)
      }
      if (sessionId && parsed?.domain) this.approveDomain(sessionId, parsed.domain)
      return tabId
    }
    const b = this.headless
    let page = null
    // Première fenêtre d'Edge (contexte par défaut) : réservée aux onglets sans session.
    const spare = key === null ? [...this.spare].find((p) => !p.closed && !p.tabId) : null
    if (spare) {
      this.spare.delete(spare)
      spare.tabId = tabId
      page = spare
    } else {
      const browserContextId = await this.contextFor(key)
      const { targetId } = await b.conn.send('Target.createTarget', { url: 'about:blank', background: foreground === false, ...(browserContextId ? { browserContextId } : {}) }, undefined, { timeoutMs: 10000 })
      b.expected.set(targetId, { tabId, key })
      // L'événement targetCreated a pu être traité avant la réponse : la page attend déjà.
      const early = b.targets.get(targetId)
      if (early && !early.tabId) {
        early.tabId = tabId
        early.sessionKey = key
        this.spare.delete(early)
        b.expected.delete(targetId)
      }
      page = await this.waitFor(() => b.find(tabId), { timeoutMs: OPEN_TIMEOUT_MS, signal })
      if (!page) throw new Error('The headless browser did not open the tab in time.')
    }
    if (page.ready) await page.ready
    page.sessionKey = key
    page.lastModelAt = Date.now()
    if (foreground !== false || !this.activeHeadlessTab(key)) this.setActiveHeadless(tabId, key)
    if (parsed) await page.navigate(parsed.url, { signal })
    if (sessionId && parsed?.domain) this.approveDomain(sessionId, parsed.domain)
    return tabId
  }

  /**
   * Edge sans fenêtre : contexte de navigation isolé d'une session (cookies, stockage à part,
   * gardés en mémoire jusqu'à l'arrêt d'Edge). null : contexte par défaut (sans session).
   */
  async contextFor(key) {
    if (key === null) return null
    const b = this.headless
    if (!b.contexts.has(key)) {
      // Promesse gardée : deux ouvertures simultanées partagent le même contexte.
      const p = b.conn.send('Target.createBrowserContext', {}, undefined, { timeoutMs: 10000 }).then((r) => r.browserContextId)
      b.contexts.set(key, p)
      p.catch(() => { if (b.contexts.get(key) === p) b.contexts.delete(key) })
    }
    return b.contexts.get(key)
  }

  async waitFor(fn, { timeoutMs = 5000, signal, stepMs = 50 } = {}) {
    const end = Date.now() + timeoutMs
    for (;;) {
      const v = fn()
      if (v) return v
      if (Date.now() >= end || signal?.aborted) return null
      await sleep(stepMs)
    }
  }

  /** Panneau : attend la cible CDP de l'onglet demandé (marqueur, sinon seule cible nouvelle). */
  async waitForPaneTab(tabId, { at, before = new Set(), signal, timeoutMs = OPEN_TIMEOUT_MS } = {}) {
    const end = Date.now() + timeoutMs
    while (Date.now() < end) {
      if (signal?.aborted) throw signal.reason || new Error('Annulé.')
      if (!host.connected) throw new Error('The Hector window disconnected while opening the tab. Try again.')
      if (host.state.error) throw new Error(`The browser pane is unavailable: ${host.state.error}`)
      if (host.state.cdpPort && (!this.pane.connected || this.pane.port !== host.state.cdpPort)) {
        try { await this.connectPane({ signal }) } catch { /* réessai à l'itération suivante */ }
      }
      const page = this.pane.find(tabId)
      if (page) return page
      // Repli (§1.4) : une seule nouvelle cible non associée depuis la demande → c'est elle.
      if (this.pane.connected && Date.now() - at > 1500 && this.pendingOpens.size === 1) {
        const fresh = [...this.pane.targets.values()].filter((p) => !p.tabId && !p.closed && !before.has(p.targetId))
        if (fresh.length === 1) {
          fresh[0].tabId = tabId
          return fresh[0]
        }
      }
      await sleep(60)
    }
    throw new Error(`The browser pane did not open the tab within ${Math.round(timeoutMs / 1000)} s. Check that the Hector window is open, then try again.`)
  }

  /** Attend que le document de la page soit chargé (onglet ouvert avec une adresse par l'hôte). */
  async waitReady(page, { signal, timeoutMs = LOAD_TIMEOUT_MS } = {}) {
    const end = Date.now() + timeoutMs
    while (Date.now() < end && !signal?.aborted && !page.closed) {
      const info = await page.refreshInfo()
      if (!info.loading && info.url && info.url !== 'about:blank') {
        try {
          const r = await page.send('Runtime.evaluate', { expression: 'document.readyState', returnByValue: true }, { timeoutMs: 3000 })
          if (r.result?.value === 'complete') { await page.settle({ signal, maxMs: 1000 }); return true }
        } catch { /* navigation en cours */ }
      }
      await sleep(100)
    }
    return false
  }

  /** Page d'un onglet de la session de l'appel (erreur claire sinon). */
  ownPage(tabId, sessionId) {
    const page = this.findPage(tabId)
    if (!page || !this.belongs(tabId, sessionId, page.backend.name)) throw new Error(`No browser tab "${tabId}"${page ? ' in this session (each session has its own browser)' : ''}. ${this.tabsHint(sessionId)}`)
    return page
  }

  async closeTab(tabId, { signal, sessionId } = {}) {
    const page = this.ownPage(tabId, sessionId)
    if (page.backend.name === 'pane') {
      host.send({ type: 'close', tabId })
      const gone = await this.waitFor(() => page.closed || !host.state.tabs.some((t) => t.tabId === tabId), { timeoutMs: 3000, signal })
      if (!gone && !page.closed) await this.pane.conn?.send('Target.closeTarget', { targetId: page.targetId }).catch(() => {})
    } else {
      await this.headless.conn?.send('Target.closeTarget', { targetId: page.targetId }, undefined, { timeoutMs: 5000 }).catch(() => {})
      await this.waitFor(() => page.closed, { timeoutMs: 3000, signal })
      if (this.activeHeadless === tabId) this.activeHeadless = null
      if (this.activeBySession.get(page.sessionKey) === tabId) this.activeBySession.delete(page.sessionKey)
    }
    this.modelTabs.delete(tabId)
    this.owners.delete(tabId)
    return true
  }

  async selectTab(tabId, { signal, sessionId } = {}) {
    const page = this.ownPage(tabId, sessionId)
    if (page.backend.name === 'pane') {
      host.send({ type: 'select', tabId })
      // Un navigateur par session : l'onglet devient l'actif de sa session, sans changer la session affichée.
      const selected = (s) => (s.perSession ? s.tabs.some((t) => t.tabId === tabId && t.active) : s.activeTab === tabId)
      await host.waitFor(selected, { timeoutMs: 2000, signal })
    } else {
      this.setActiveHeadless(tabId, page.sessionKey)
      await this.headless.conn?.send('Target.activateTarget', { targetId: page.targetId }).catch(() => {})
    }
    return true
  }

  tabsHint(sessionId) {
    const tabs = this.status({ sessionId }).tabs
    return tabs.length ? `Open tabs: ${tabs.map((t) => `${t.tabId} (${t.url || 'blank'})`).join(', ')}.` : 'No tab is open: BrowserNavigate opens one.'
  }

  /** Page d'un onglet de la session (donné, sinon son actif ; crée un onglet s'il n'y en a aucun). */
  async page(tabId, { signal, settings, create = true, sessionId } = {}) {
    const name = await this.ensure({ signal, settings })
    if (tabId) {
      let page = this.findPage(tabId)
      if (!page && name === 'pane' && host.state.tabs.some((t) => t.tabId === tabId)) {
        if (!this.pane.connected) await this.connectPane({ signal })
        page = await this.waitFor(() => this.pane.find(tabId), { timeoutMs: 5000, signal })
      }
      if (!page) throw new Error(`No browser tab "${tabId}". ${this.tabsHint(sessionId)}`)
      this.ownPage(tabId, sessionId)
      if (page.ready) await page.ready
      return page
    }
    const active = this.activeTabId(name, sessionId)
    if (active) {
      let page = this.findPage(active)
      if (!page && name === 'pane') {
        if (!this.pane.connected && host.state.cdpPort) await this.connectPane({ signal })
        page = await this.waitFor(() => this.pane.find(active), { timeoutMs: 5000, signal })
      }
      if (page) {
        if (page.ready) await page.ready
        return page
      }
    }
    if (!create) return null
    const id = await this.openTab('', { foreground: true, signal, settings, sessionId })
    const page = this.findPage(id)
    if (!page) throw new Error('Could not open a browser tab.')
    if (page.ready) await page.ready
    return page
  }

  /** Le modèle agit sur un onglet (label) ou a fini (null) ; relayé au panneau. */
  activity(tabId, label) {
    const page = this.findPage(tabId)
    if (page) {
      if (label) page.modelActive++
      else page.modelActive = Math.max(0, page.modelActive - 1)
      page.lastModelAt = Date.now()
    }
    if (tabId) this.modelTabs.set(tabId, Date.now())
    this.touch()
    if (page?.backend.name === 'pane' || (!page && host.connected)) host.send({ type: 'activity', tabId, label: label || null })
  }

  /**
   * Demande au client d'ouvrir le panneau (le modèle commence à utiliser le navigateur). Un
   * navigateur par session : seulement si la session de l'appel est celle qui est affichée.
   */
  requestShow(sessionId) {
    if (!host.connected || host.state.paneOpen) return false
    if (this.perSession()) {
      if (sessionId !== undefined && host.state.session !== sessionKey(sessionId)) return false
      return host.send({ type: 'show', sessionId: sessionKey(sessionId) })
    }
    return host.send({ type: 'show' })
  }

  /**
   * Panneau : l'onglet doit être affiché pour une capture (show + select, ≤ 2 s).
   * Lève une Error (anglais) s'il reste masqué.
   * Un navigateur par session : rien n'est imposé à l'affichage. Pendant que le modèle agit sur
   * un onglet qui n'est pas à l'écran (onglet d'arrière-plan, session non affichée), le client
   * rend sa vue hors de la zone visible de la fenêtre, à la taille de la zone de page, et le
   * dit (`rendered`) : la capture attend ce signal. La session agit seule, sans déranger
   * l'utilisateur (une page cachée ne se capture pas de façon sûre).
   */
  async ensureVisible(page, { signal, timeoutMs = 2000 } = {}) {
    if (page.backend.name !== 'pane') return true
    if (this.perSession()) {
      const rendered = (s) => s.tabs.some((t) => t.tabId === page.tabId && t.rendered)
      if (rendered(host.state)) return true
      if (await host.waitFor(rendered, { timeoutMs, signal })) return true
      throw new Error(`The page of tab ${page.tabId} could not be rendered for a screenshot (the Hector window did not confirm it). Use BrowserReadPage or BrowserPageText to read the page instead, then try the screenshot again.`)
    }
    const ok = (s) => s.visible && s.activeTab === page.tabId
    if (ok(host.state)) return true
    if (host.state.activeTab !== page.tabId) host.send({ type: 'select', tabId: page.tabId })
    if (!host.state.paneOpen) host.send({ type: 'show' })
    if (await host.waitFor(ok, { timeoutMs, signal })) return true
    throw new Error('The browser pane is hidden (the user is looking at something else), so no screenshot can be taken. Use BrowserReadPage or BrowserPageText to read the page instead, or ask the user to show the browser pane.')
  }

  // --- Domaines ---------------------------------------------------------------------

  domainOf(url) {
    return policy.domainOf(url)
  }

  /**
   * Domaine approuvé pour la session (navigation permise) ou ouvert par l'utilisateur dans le
   * panneau (dans un onglet de cette session, ou dans le navigateur partagé d'un ancien client).
   */
  approvedDomain(sessionId, domain) {
    const d = String(domain || '').toLowerCase()
    if (!d) return false
    const covers = (set) => !!set && [...set].some((x) => policy.domainCovers(x, d))
    if (covers(this.userDomains.get(ALL_SESSIONS)) || covers(this.userDomains.get(sessionKey(sessionId)))) return true
    const mine = sessionId ? this.sessionDomains.get(sessionId) : null
    return covers(mine)
  }

  approveDomain(sessionId, domain) {
    const d = String(domain || '').toLowerCase()
    if (!d || d === 'file') return
    const key = sessionId || '_'
    let set = this.sessionDomains.get(key)
    if (!set) {
      set = new Set()
      this.sessionDomains.set(key, set)
    }
    set.add(d)
  }

  /** L'onglet existe-t-il dans cette session (cache, synchrone) ? Sinon `page()` le refusera. */
  knownTab(tabId, sessionId) {
    return (!!this.findPage(tabId) || host.state.tabs.some((t) => t.tabId === tabId)) && this.belongs(tabId, sessionId)
  }

  /** URL connue (cache, synchrone) de l'onglet donné ou actif de la session : sert aux permissions. */
  cachedUrl(tabId, sessionId) {
    const id = tabId || this.activeTabId(this.backendName(), sessionId)
    if (!id || !this.belongs(id, sessionId)) return null
    const page = this.findPage(id)
    if (page) return page.url || null
    const t = host.state.tabs.find((x) => x.tabId === id)
    return t ? t.url || null : null
  }

  // --- Sessions ---------------------------------------------------------------------

  /**
   * Session supprimée : son navigateur est fermé et son profil effacé. Panneau : le client
   * ferme ses onglets et efface son profil WebView2 (`forget`) ; client absent, il le fera à
   * sa prochaine connexion (liste des sessions du `hello`). Edge sans fenêtre : onglets
   * fermés, contexte de navigation détruit.
   */
  async forgetSession(sessionId) {
    const key = sessionKey(sessionId)
    if (key === null) return
    if (host.connected) host.send({ type: 'forget', sessionId: key })
    const b = this.headless
    if (b.connected) {
      for (const page of b.pages().filter((p) => p.sessionKey === key)) {
        await b.conn.send('Target.closeTarget', { targetId: page.targetId }, undefined, { timeoutMs: 5000 }).catch(() => {})
      }
      const ctx = b.contexts.get(key)
      b.contexts.delete(key)
      if (ctx) {
        const id = await Promise.resolve(ctx).catch(() => null)
        if (id) await b.conn?.send('Target.disposeBrowserContext', { browserContextId: id }, undefined, { timeoutMs: 5000 }).catch(() => {})
      }
    }
    this.activeBySession.delete(key)
    for (const [id, owner] of this.owners) if (owner === key) this.owners.delete(id)
    this.sessionDomains.delete(key)
    this.userDomains.delete(key)
  }

  // --- Arrêt ------------------------------------------------------------------------

  async shutdown() {
    if (this.idleTimer) clearTimeout(this.idleTimer)
    this.idleTimer = null
    await this.stopHeadless()
    this.pane.disconnect()
    this.pendingOpens.clear()
  }

  /** Oublie l'état (tests). */
  async reset() {
    await this.shutdown()
    this.sessionDomains.clear()
    this.userDomains.clear()
    this.modelTabs.clear()
    this.owners.clear()
    this.activeBySession.clear()
    this.downloads = []
    this.config = { backend: 'auto', browserPath: '' }
  }
}

const manager = new BrowserManager()

module.exports = {
  status: (opts) => manager.status(opts),
  ensure: (opts) => manager.ensure(opts),
  openTab: (url, opts) => manager.openTab(url, opts),
  closeTab: (tabId, opts) => manager.closeTab(tabId, opts),
  selectTab: (tabId, opts) => manager.selectTab(tabId, opts),
  page: (tabId, opts) => manager.page(tabId, opts),
  activity: (tabId, label) => manager.activity(tabId, label),
  requestShow: (sessionId) => manager.requestShow(sessionId),
  domainOf: (url) => manager.domainOf(url),
  approvedDomain: (sessionId, domain) => manager.approvedDomain(sessionId, domain),
  approveDomain: (sessionId, domain) => manager.approveDomain(sessionId, domain),
  forgetSession: (sessionId) => manager.forgetSession(sessionId),
  shutdown: () => manager.shutdown(),
  // Services des outils
  ensureVisible: (page, opts) => manager.ensureVisible(page, opts),
  knownTab: (tabId, sessionId) => manager.knownTab(tabId, sessionId),
  cachedUrl: (tabId, sessionId) => manager.cachedUrl(tabId, sessionId),
  backendName: () => manager.backendName(),
  findPage: (tabId) => manager.findPage(tabId),
  updateConfig: (settings) => manager.updateConfig(settings),
  configure: (opts) => manager.configure(opts),
  reset: () => manager.reset(),
  manager,
  host,
  policy,
  newTabId,
  Page,
}
