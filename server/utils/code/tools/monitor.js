'use strict'

// Outil Monitor de Hector Code (comme dans Claude Code) : lance une commande — ou ouvre une
// connexion WebSocket — en arrière-plan et transmet au modèle chaque ligne produite comme un
// événement, dans des <task-notification> (registre ../background.js, réveil ../wake.js).
//
//   - commande : ShellManager de la session (Git Bash ou PowerShell ; arbre de processus tué
//     à l'arrêt) ; sortie déjà nettoyée, découpée en lignes avec un reste ; chaque ligne non
//     vide (stdout et stderr) = un événement, tronqué au-delà de 2 000 caractères ;
//   - WebSocket : globalThis.WebSocket (Node 22+) ; chaque message texte = un événement, un
//     message binaire = « [binary frame, N bytes] » ; serveurs publics seulement (toutes les
//     adresses DNS contrôlées) ; un message de plus de 1 Mio met fin à la surveillance ;
//   - événements envoyés par lots (≈ 1 s ou 50 lignes) ; débit borné : au-delà d'un plafond
//     par minute, les lignes sont comptées et signalées au lieu d'être envoyées, et un flot
//     continu arrête le moniteur ; tout est aussi copié dans le fichier de la tâche ;
//   - échéance (timeout_ms) : arrêt et UNE notification de fin ; TaskStop : arrêt sans
//     notification ; TaskOutput : nouvelles lignes depuis la dernière lecture (read).

const fs = require('node:fs')
const dns = require('node:dns')
const ipaddr = require('ipaddr.js')

const DEFAULT_TIMEOUT_MS = 300000
const MAX_TIMEOUT_MS = 1800000
const MIN_TIMEOUT_MS = 1000

const DEFAULT_LIMITS = Object.freeze({
  batchMs: 1000, // lignes proches regroupées en une seule notification
  batchMax: 50, // lot envoyé sans attendre au-delà de ce nombre de lignes
  maxEventChars: 2000, // ligne plus longue : tronquée (texte complet dans le fichier)
  rateWindowMs: 60000, // fenêtre glissante du plafond de débit
  rateMaxEvents: 60, // événements par fenêtre
  rateMaxChars: 20000, // caractères d'événements par fenêtre (contextes de 32k)
  floodStopMs: 180000, // dépassement continu au-delà duquel le moniteur est arrêté
  unreadMaxChars: 1000000, // lignes gardées pour TaskOutput
  carryMaxChars: 65536, // « ligne » sans fin de ligne : coupée au-delà
  maxMessageBytes: 1024 * 1024, // message WebSocket : au-delà, fin de la surveillance
  openWaitMs: 5000, // attente de l'ouverture du WebSocket avant de rendre la main
  killGraceMs: 6000, // fin forcée si le processus ou le socket ne se ferme pas
  readWaitMs: 2000, // TaskOutput sans nouvelle ligne : attente maximale
  readSettleMs: 150, // puis, dès qu'une ligne arrive, le reste de la rafale
})

let limits = { ...DEFAULT_LIMITS }

// Dépendances remplaçables (tests) : contrôle d'adresse, résolution DNS, classe WebSocket.
const deps = {
  /** (hostname) => Promise<void> : lève une erreur si l'hôte est refusé ; null = contrôle par défaut. */
  checkAddress: null,
  lookup: (host, options) => dns.promises.lookup(host, options),
  /** Classe WebSocket ; null = globalThis.WebSocket. */
  WebSocket: null,
}

/**
 * Remplace des dépendances ou des limites (tests) : { checkAddress?, lookup?, WebSocket?, limits? }.
 * @returns {() => void} restauration de l'état précédent
 */
function setDeps(overrides = {}) {
  const previous = { deps: { ...deps }, limits: { ...limits } }
  const { limits: lim, ...rest } = overrides || {}
  for (const key of Object.keys(rest)) if (Object.prototype.hasOwnProperty.call(deps, key)) deps[key] = rest[key]
  if (lim && typeof lim === 'object') limits = { ...limits, ...lim }
  return () => {
    Object.assign(deps, previous.deps)
    limits = previous.limits
  }
}

// ---------------------------------------------------------------------------
// Utilitaires

function isPlainObject(v) {
  return v !== null && typeof v === 'object' && !Array.isArray(v)
}

function oneLine(text, max = 120) {
  const s = String(text ?? '').replace(/\s+/g, ' ').trim()
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

function plural(n, word) {
  return `${n} ${word}${n === 1 ? '' : 's'}`
}

/** 300000 → « 5m », 90000 → « 1m30s », 1500 → « 2s ». */
function formatDuration(ms) {
  const total = Math.max(0, Math.round(Number(ms) / 1000))
  if (total < 60) return `${total}s`
  const h = Math.floor(total / 3600)
  const m = Math.floor((total % 3600) / 60)
  const s = total % 60
  if (h) return `${h}h${m ? `${m}m` : ''}`
  return s ? `${m}m${s}s` : `${m}m`
}

function isDirectory(p) {
  try { return fs.statSync(p).isDirectory() } catch { return false }
}

function stripAnsi(text) {
  try { return require('./shell').stripAnsi(text) } catch { return String(text ?? '') }
}

// Texte d'un message WebSocket : sans ANSI, fins de ligne LF, sans caractères de contrôle.
function cleanText(text) {
  return stripAnsi(text)
    .replace(/\r\n?/g, '\n')
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f﻿]/g, '')
    .replace(/\s+$/, '')
}

function truncateEvent(text) {
  const max = limits.maxEventChars
  return text.length > max ? `${text.slice(0, max)} … [${text.length - max} more characters in the output file]` : text
}

function registryOf(ctx) {
  return ctx.background || require('../background').forSession(ctx.sessionId)
}

function classifyDanger(command, shell) {
  try { return require('../permissions').classifyCommand(command, shell)?.danger ?? null } catch { return null }
}

// ---------------------------------------------------------------------------
// Validation des entrées

// Commande fournie par le modèle : bloc de code Markdown englobant toléré.
function commandOf(raw) {
  let command = typeof raw === 'string' ? raw : ''
  const fenced = /^\s*```[\w-]*[ \t]*\r?\n([\s\S]*?)\r?\n```\s*$/.exec(command)
  if (fenced) command = fenced[1]
  if (!command.trim()) throw new Error('The command is empty. Put the shell command whose output lines should become events in the "command" parameter.')
  return command
}

/** URL du WebSocket : ws:// ou wss:// (http(s) converti, fragment retiré, identifiants refusés). */
function parseWsUrl(raw) {
  let s = String(raw ?? '').trim().replace(/^<(.*)>$/, '$1').replace(/^(["'`])(.*)\1$/, '$2').trim()
  if (!s) throw new Error('ws.url is empty. Give the WebSocket URL to open, e.g. { "ws": { "url": "wss://example.com/events" } }.')
  if (!/^[a-z][a-z0-9+.-]*:/i.test(s)) {
    // Hôte nu (« stream.example.com/feed ») : wss implicite.
    if (/^[a-z0-9-]+(\.[a-z0-9-]+)+(:\d+)?(\/|\?|$)/i.test(s)) s = `wss://${s}`
    else throw new Error(`Invalid WebSocket URL "${s}". Give a full ws:// or wss:// URL (e.g. wss://example.com/events).`)
  }
  let url
  try { url = new URL(s) } catch { throw new Error(`Invalid WebSocket URL "${s}". Give a full ws:// or wss:// URL (e.g. wss://example.com/events).`) }
  if (url.protocol === 'http:') url.protocol = 'ws:'
  else if (url.protocol === 'https:') url.protocol = 'wss:'
  if (url.protocol !== 'ws:' && url.protocol !== 'wss:') {
    throw new Error(`Unsupported URL scheme "${url.protocol}" for ws.url: the ws source opens ws:// or wss:// URLs. To watch anything else, use command.`)
  }
  if (url.username || url.password) throw new Error('WebSocket URLs containing credentials (user:password@) are not supported. Pass a token the way the server expects it (often a query parameter).')
  url.hash = ''
  return url
}

const PROTOCOL_RE = /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/

/** Sous-protocoles : jetons RFC 6455, sans doublon (les doublons sont retirés). */
function parseProtocols(value) {
  if (value === undefined || value === null || value === '') return []
  const list = typeof value === 'string' ? value.split(',') : value
  if (!Array.isArray(list)) throw new Error('ws.protocols must be an array of subprotocol names, e.g. ["v1"].')
  const out = []
  for (const item of list) {
    const p = typeof item === 'string' ? item.trim() : String(item ?? '').trim()
    if (!p) continue
    if (!PROTOCOL_RE.test(p)) throw new Error(`Invalid WebSocket subprotocol "${p}": a subprotocol is a single token without spaces, commas, quotes or slashes (e.g. "v1", "graphql-ws").`)
    if (!out.includes(p)) out.push(p)
  }
  return out
}

/** Source de la surveillance : { type: 'command', command } ou { type: 'ws', url, protocols }. */
function sourceOf(input) {
  const hasCommand = typeof input?.command === 'string' && input.command.trim() !== ''
  const hasWs = input?.ws !== undefined && input?.ws !== null && input?.ws !== ''
  if (hasCommand && hasWs) throw new Error('Give either command or ws, not both: a monitor watches one source. Start a second Monitor for the other one.')
  if (hasWs) {
    if (!isPlainObject(input.ws)) throw new Error('ws must be an object such as { "url": "wss://example.com/events", "protocols": ["v1"] }.')
    return { type: 'ws', url: parseWsUrl(input.ws.url), protocols: parseProtocols(input.ws.protocols) }
  }
  if (!hasCommand) {
    throw new Error('Monitor needs a source: command (a shell command whose output lines become events, e.g. "tail -f logs/app.log | grep --line-buffered ERROR") or ws ({ "url": "wss://…" }) to stream the messages of a WebSocket.')
  }
  return { type: 'command', command: commandOf(input.command) }
}

function descriptionOf(input, src) {
  const d = typeof input?.description === 'string' ? oneLine(input.description, 300) : ''
  if (d) return d
  return src.type === 'ws' ? `WebSocket ${src.url.host}` : oneLine(src.command, 80)
}

const SHELL_NAMES = {
  bash: 'bash', sh: 'bash', 'git bash': 'bash', gitbash: 'bash', 'git-bash': 'bash', zsh: 'bash', msys: 'bash', mingw: 'bash',
  powershell: 'powershell', pwsh: 'powershell', ps: 'powershell', ps1: 'powershell', posh: 'powershell', 'windows powershell': 'powershell',
}

function shellName(value) {
  if (typeof value !== 'string') return null
  return SHELL_NAMES[value.trim().toLowerCase().replace(/\.exe$/, '')] || null
}

/** Shell de la commande : celui demandé (s'il existe), sinon bash, sinon PowerShell. */
function resolveShell(requested, ctx) {
  let info = ctx?.shellInfo
  if (!info || typeof info !== 'object') {
    try { info = require('./shell').detectShells() } catch { info = {} }
  }
  const want = shellName(requested)
  if (want === 'bash' && !info.bash) {
    throw new Error(`Bash is not available on this machine (on Windows, install Git for Windows to get Git Bash).${info.powershell ? ' Use shell: "powershell" with a PowerShell command instead.' : ''}`)
  }
  if (want === 'powershell' && !info.powershell) {
    throw new Error(`PowerShell is not available on this machine.${info.bash ? ' Use shell: "bash" (or omit shell) with a bash command instead.' : ''}`)
  }
  if (want) return want
  if (info.bash) return 'bash'
  if (info.powershell) return 'powershell'
  throw new Error('No shell is available on this machine to run a command (neither Git Bash nor PowerShell was found). Install Git for Windows, or monitor a WebSocket with the ws parameter instead.')
}

/** Échéance effective (ms) : défaut 5 min ; une valeur < 1000 est comprise comme des secondes ; plafond 30 min. */
function resolveTimeout(value) {
  let ms = Number(value)
  if (value === null || value === undefined || value === '' || !Number.isFinite(ms) || ms <= 0) return { timeoutMs: DEFAULT_TIMEOUT_MS, capped: false }
  if (ms < MIN_TIMEOUT_MS) ms *= 1000
  ms = Math.round(ms)
  if (ms > MAX_TIMEOUT_MS) return { timeoutMs: MAX_TIMEOUT_MS, capped: true }
  return { timeoutMs: Math.max(ms, MIN_TIMEOUT_MS), capped: false }
}

// « 5m », « 30 s », « 2 minutes », « 1500ms » → millisecondes (null si illisible).
function parseDurationText(value) {
  if (typeof value !== 'string') return null
  const m = /^\s*(\d+(?:\.\d+)?)\s*(ms|milliseconds?|s|secs?|seconds?|m|mins?|minutes?|h|hrs?|hours?)\s*$/i.exec(value)
  if (!m) return null
  const n = Number(m[1])
  const unit = m[2].toLowerCase()
  if (unit.startsWith('ms') || unit.startsWith('milli')) return n
  if (unit.startsWith('s')) return n * 1000
  if (unit.startsWith('m')) return n * 60000
  return n * 3600000
}

// ---------------------------------------------------------------------------
// Contrôle des adresses (WebSocket)

const LOCAL_NAME_RE = /(^|\.)(localhost|local|internal|home\.arpa)$/i

let publicCheck = null
function localIsPublic(address) {
  try {
    let ip = ipaddr.parse(address)
    if (ip.kind() === 'ipv6' && ip.isIPv4MappedAddress()) ip = ip.toIPv4Address()
    return ip.range() === 'unicast'
  } catch { return false }
}

// Même garde que les outils web (server/utils/tools/web.js) : seule la plage « unicast »
// publique passe (privé, bouclage, link-local — dont 169.254.169.254 —, CGNAT, ULA… refusés).
function isPublic(address) {
  if (!publicCheck) {
    try { publicCheck = require('../../tools/web').isPublicAddress } catch { publicCheck = null }
    if (typeof publicCheck !== 'function') publicCheck = localIsPublic
  }
  return publicCheck(address)
}

function rangeOf(address) {
  try {
    let ip = ipaddr.parse(address)
    if (ip.kind() === 'ipv6' && ip.isIPv4MappedAddress()) ip = ip.toIPv4Address()
    const names = { private: 'private', loopback: 'loopback', linkLocal: 'link-local', uniqueLocal: 'private (unique local)', carrierGradeNat: 'shared (carrier-grade NAT)', unspecified: 'unspecified', broadcast: 'broadcast', multicast: 'multicast', reserved: 'reserved' }
    return names[ip.range()] || 'non-public'
  } catch { return 'invalid' }
}

function refused(host, why) {
  return new Error(`Monitor only connects to public WebSocket servers: ${host} ${why}. Localhost, private, loopback, link-local and cloud metadata addresses are refused. To watch a local server, use command instead with a small script that connects and prints each message (e.g. a node script).`)
}

/**
 * Contrôle par défaut d'un hôte WebSocket : nom local refusé, adresse IP littérale vérifiée,
 * sinon résolution DNS de TOUTES les adresses (une seule adresse non publique suffit à refuser).
 */
async function checkPublicHost(hostname, { lookup = deps.lookup } = {}) {
  const host = String(hostname ?? '').replace(/^\[|\]$/g, '').replace(/\.$/, '').toLowerCase()
  if (!host) throw new Error('The WebSocket URL has no host name. Give a full URL such as wss://example.com/events.')
  if (LOCAL_NAME_RE.test(host)) throw refused(host, 'is a local host name')
  if (ipaddr.isValid(host)) {
    if (!isPublic(host)) throw refused(host, `is a ${rangeOf(host)} address`)
    return
  }
  let addresses
  try {
    addresses = await lookup(host, { all: true })
  } catch (err) {
    throw new Error(`Could not resolve the host ${host} (${err?.code || err?.message || err}). Check the host name in ws.url.`)
  }
  const list = (Array.isArray(addresses) ? addresses : [addresses])
    .map((a) => (typeof a === 'string' ? a : a?.address))
    .filter(Boolean)
  if (!list.length) throw new Error(`The host ${host} has no address. Check the host name in ws.url.`)
  const bad = list.find((a) => !isPublic(a))
  if (bad) throw refused(host, `resolves to ${bad} (a ${rangeOf(bad)} address)`)
}

function checkHost(hostname) {
  return typeof deps.checkAddress === 'function' ? Promise.resolve(deps.checkAddress(hostname)) : checkPublicHost(hostname)
}

// ---------------------------------------------------------------------------
// Une surveillance en cours : découpage en lignes, lots, débit, lecture, fin.

class MonitorRun {
  constructor({ reg, description, timeoutMs, kind, shell = null }) {
    this.reg = reg
    this.kind = kind // 'command' | 'ws'
    this.shell = shell
    this.label = oneLine(description, 120)
    this.timeoutMs = timeoutMs
    this.entry = null
    this.id = null
    this.pending = []
    this.batchTimer = null
    this.carry = ''
    this.skippingLine = false
    this.unread = []
    this.unreadChars = 0
    this.unreadDropped = 0
    this.linesSeen = 0
    this.eventCount = 0
    this.rate = []
    this.rateChars = 0
    this.suppressed = 0
    this.skippedTotal = 0
    this.floodSince = 0
    this.lastSkipAt = 0
    this.skipTimer = null
    this.deadlineTimer = null
    this.safetyTimer = null
    this.endReason = null
    this.finalizing = false
    this.ended = false
    // Démarrage d'un WebSocket : un échec immédiat devient l'erreur de l'outil, sans notification.
    this.quiet = false
    this.waiters = new Set()
    this.stopSource = null
    this.info = {}
  }

  attach(entry) {
    this.entry = entry
    this.id = entry.id
  }

  get unit() {
    return this.kind === 'ws' ? 'message' : 'line'
  }

  // --- Entrées -------------------------------------------------------------------------

  /** Morceau de sortie d'une commande (déjà nettoyé) : copié dans le fichier, découpé en lignes. */
  ingest(text) {
    if (!text) return
    this.reg.append(this.id, text)
    if (this.ended) return
    const parts = (this.carry + text).split('\n')
    const rest = parts.pop()
    this.carry = ''
    for (const line of parts) {
      if (this.skippingLine) { this.skippingLine = false; continue }
      this.pushLine(line)
    }
    if (this.skippingLine) return
    if (rest.length > limits.carryMaxChars) {
      // Ligne sans fin : émise (tronquée) maintenant, sa suite ignorée jusqu'au prochain saut.
      this.pushLine(rest)
      this.skippingLine = true
      return
    }
    this.carry = rest
  }

  flushCarry() {
    if (this.carry && !this.skippingLine) this.pushLine(this.carry)
    this.carry = ''
    this.skippingLine = false
  }

  pushLine(raw) {
    const line = String(raw).replace(/\s+$/, '')
    if (!line.trim()) return
    this.linesSeen++
    this.keepUnread(line)
    this.emitEvent(truncateEvent(line))
  }

  /** Message reçu par le WebSocket (texte ou binaire). */
  message(data) {
    if (this.ended || this.endReason) return
    if (typeof data === 'string') {
      const bytes = Buffer.byteLength(data, 'utf8')
      if (bytes > limits.maxMessageBytes) return this.tooLarge(bytes)
      const text = cleanText(data)
      this.reg.append(this.id, `${text}\n`)
      if (!text.trim()) return
      this.linesSeen++
      this.keepUnread(text)
      this.emitEvent(truncateEvent(text))
      return
    }
    const bytes = Number(data?.byteLength ?? data?.size ?? data?.length ?? 0) || 0
    if (bytes > limits.maxMessageBytes) return this.tooLarge(bytes)
    const line = `[binary frame, ${bytes} bytes]`
    this.reg.append(this.id, `${line}\n`)
    this.linesSeen++
    this.keepUnread(line)
    this.emitEvent(line)
  }

  tooLarge(bytes) {
    this.info.tooLarge = bytes
    this.reg.append(this.id, `[message of ${bytes} bytes not saved: over the ${limits.maxMessageBytes}-byte limit]\n`)
    this.end('too-large')
  }

  keepUnread(text) {
    this.unread.push(text)
    this.unreadChars += text.length + 1
    while (this.unreadChars > limits.unreadMaxChars && this.unread.length > 1) {
      this.unreadChars -= this.unread.shift().length + 1
      this.unreadDropped++
    }
    this.wake()
  }

  // --- Événements : débit, lots ---------------------------------------------------------

  emitEvent(text) {
    if (this.ended) return
    if (!this.admit(text.length)) {
      this.skip()
      return
    }
    this.eventCount++
    this.pending.push(text)
    // Fin engagée (échéance, arrêt) : les derniers événements partiront avec la notification de fin.
    if (this.finalizing || this.endReason) return
    if (this.pending.length >= limits.batchMax) this.flush()
    else this.scheduleBatch()
  }

  /** Ligne d'information (débit) : jamais comptée ni limitée. */
  notice(text) {
    if (this.ended) return
    this.pending.push(text)
    if (!this.finalizing && !this.endReason) this.scheduleBatch()
  }

  // Fenêtre glissante : au plus rateMaxEvents événements et rateMaxChars caractères.
  admit(len) {
    const now = Date.now()
    while (this.rate.length && now - this.rate[0].t >= limits.rateWindowMs) this.rateChars -= this.rate.shift().len
    if (this.rate.length >= limits.rateMaxEvents || (this.rate.length && this.rateChars + len > limits.rateMaxChars)) return false
    this.rate.push({ t: now, len })
    this.rateChars += len
    return true
  }

  skip() {
    const now = Date.now()
    this.suppressed++
    this.skippedTotal++
    // Début d'un dépassement (aucun depuis une fenêtre entière) : le modèle est prévenu tout de suite.
    if (!this.lastSkipAt || now - this.lastSkipAt >= limits.rateWindowMs) {
      this.floodSince = now
      this.notice(`[rate limit reached (${limits.rateMaxEvents} events or ${limits.rateMaxChars} characters per minute): further ${this.unit}s are skipped until the rate drops; they stay in the output file. If this keeps happening, stop this monitor and restart it with a tighter filter.]`)
    }
    this.lastSkipAt = now
    if (now - this.floodSince >= limits.floodStopMs) {
      this.end('flood')
      return
    }
    this.scheduleSkipReport()
  }

  // Compte des lignes sautées signalé dès que la fenêtre se libère (même si la sortie s'est tue).
  scheduleSkipReport() {
    if (this.skipTimer || this.ended) return
    const oldest = this.rate[0]
    const delay = oldest ? Math.max(20, limits.rateWindowMs - (Date.now() - oldest.t)) : 20
    this.skipTimer = setTimeout(() => {
      this.skipTimer = null
      this.reportSkipped()
    }, delay)
    this.skipTimer.unref?.()
  }

  reportSkipped() {
    if (this.ended || this.endReason || !this.suppressed) return
    const n = this.suppressed
    this.suppressed = 0
    this.notice(`[${plural(n, this.unit)} skipped by the rate limit; they are in the output file]`)
  }

  scheduleBatch() {
    if (this.batchTimer || this.ended) return
    this.batchTimer = setTimeout(() => this.flush(), limits.batchMs)
    this.batchTimer.unref?.()
  }

  /** Arrêt demandé par le modèle (TaskStop) : il le sait, plus aucune notification. */
  silenced() {
    return !!(this.entry?.stopRequested && this.entry.stopSource === 'model')
  }

  flush() {
    clearTimeout(this.batchTimer)
    this.batchTimer = null
    if (!this.pending.length || this.endReason || this.ended) return
    const events = this.pending.splice(0)
    if (this.silenced()) return
    // Les lots non encore livrés sont fusionnés par le registre : le résumé compte le tout.
    const notes = Array.isArray(this.reg.notes) ? this.reg.notes : []
    const last = notes[notes.length - 1]
    const merged = last && last.taskId === this.id && last.status === 'running' && Array.isArray(last.events) ? last.events.length : 0
    const total = merged + events.length
    this.reg.notify({ taskId: this.id, kind: 'monitor', status: 'running', summary: `Monitor "${this.label}" emitted ${plural(total, 'event')}`, events })
  }

  // --- Fin ------------------------------------------------------------------------------

  armDeadline() {
    this.deadlineTimer = setTimeout(() => this.end('deadline'), this.timeoutMs)
    this.deadlineTimer.unref?.()
  }

  /** Engage la fin (échéance, flot, arrêt, message trop gros) : la source est arrêtée, finalize suit. */
  end(reason) {
    if (this.ended || this.endReason) return
    this.endReason = reason
    clearTimeout(this.batchTimer)
    this.batchTimer = null
    clearTimeout(this.deadlineTimer)
    try { this.stopSource?.() } catch { /* déjà arrêtée */ }
    // Filet : processus ou socket qui ne se ferme pas.
    this.safetyTimer = setTimeout(() => this.finalize({ forced: true }), limits.killGraceMs)
    this.safetyTimer.unref?.()
  }

  /** Arrêt demandé par le registre (TaskStop ou interface). */
  requestStop() {
    if (this.ended) return false
    this.end('stop')
    return true
  }

  /**
   * Fin effective : derniers événements, statut final et UNE notification de fin (sauf arrêt
   * par le modèle ou échec au démarrage rapporté comme erreur de l'outil).
   * @param {{ exitCode?: number|null, closeCode?: number, closeReason?: string, forced?: boolean }} info
   */
  finalize(info = {}) {
    if (this.ended || this.finalizing) return
    this.finalizing = true
    this.flushCarry()
    this.ended = true
    for (const timer of [this.batchTimer, this.deadlineTimer, this.safetyTimer, this.skipTimer]) clearTimeout(timer)
    const events = this.pending.splice(0)
    if (this.suppressed) {
      events.push(`[${plural(this.suppressed, this.unit)} skipped by the rate limit; they are in the output file]`)
      this.suppressed = 0
    }
    const { status, exitCode, summary } = this.outcome(info)
    if (this.entry) {
      this.reg.finish(this.id, { status, exitCode, notify: false })
      if (!this.quiet && !this.silenced()) {
        this.reg.notify({
          taskId: this.id,
          kind: 'monitor',
          status: this.entry.status || status,
          summary,
          ...(events.length ? { events } : {}),
          ...(this.entry.outputFile ? { outputFile: this.entry.outputFile } : {}),
        })
      }
    }
    this.wake()
  }

  countsText() {
    const skipped = this.skippedTotal ? `, ${plural(this.skippedTotal, this.unit)} skipped by the rate limit` : ''
    return `${plural(this.eventCount, 'event')}${skipped}`
  }

  outcome(info) {
    const label = `Monitor "${this.label}"`
    const counts = this.countsText()
    switch (this.endReason) {
      case 'stop':
        return { status: 'killed', exitCode: null, summary: `${label} was stopped${this.entry?.stopSource === 'user' ? ' by the user' : ''} (${counts}).` }
      case 'deadline': {
        const what = this.kind === 'ws'
          ? 'the WebSocket feed'
          : 'the command (every stage of a pipe must flush each line: grep --line-buffered, awk fflush(), python -u)'
        return {
          status: 'completed',
          exitCode: null,
          summary: this.eventCount
            ? `${label} expired after ${formatDuration(this.timeoutMs)} (timeout_ms) with ${counts} and was stopped. Call Monitor again to re-arm it if you still need the watch.`
            : `${label} expired after ${formatDuration(this.timeoutMs)} (timeout_ms) with no events and was stopped. If you expected events, check ${what} and its filter, then call Monitor again.`,
        }
      }
      case 'flood': {
        const how = this.kind === 'ws'
          ? 'subscribe to a filtered feed, or use a command that filters the messages'
          : 'grep --line-buffered -E "..." in Bash, Select-String in PowerShell'
        return {
          status: 'killed',
          exitCode: null,
          summary: `${label} was stopped automatically: it kept exceeding the rate limit (${limits.rateMaxEvents} events per minute) for ${formatDuration(limits.floodStopMs)} (${counts}). Restart it with a tighter filter that keeps only the ${this.unit}s you would act on (${how}).`,
        }
      }
      case 'too-large':
        return {
          status: 'failed',
          exitCode: null,
          summary: `${label} ended: a message of ${this.info.tooLarge} bytes exceeded the 1 MiB limit (${counts}). Subscribe to a smaller or filtered feed, or watch the stream with a command (e.g. a node script that prints only what you need).`,
        }
      default:
        break
    }
    if (this.kind === 'ws') return this.wsOutcome(info, label, counts)
    const code = Number.isInteger(info.exitCode) ? info.exitCode : null
    if (code === 0) return { status: 'completed', exitCode: 0, summary: `${label} ended: the command exited with code 0 (${counts}).` }
    if (code === null) return { status: 'failed', exitCode: null, summary: `${label} ended: the command was terminated without an exit code (${counts}). See the output file for its last lines.` }
    const hint = code === 127 && this.shell === 'bash' ? ' Exit code 127 means "command not found": check the program name or call it by its full path.' : ''
    return {
      status: 'failed',
      exitCode: code,
      summary: `${label} ended: the command failed with exit code ${code} (${counts}).${hint} See the output file for its full output; fix the command and call Monitor again if you still need the watch.`,
    }
  }

  wsOutcome(info, label, counts) {
    const code = Number.isInteger(info.closeCode) ? info.closeCode : null
    const reason = info.closeReason ? ` (${oneLine(info.closeReason, 200)})` : ''
    const error = this.info.lastError ? `; error: ${oneLine(this.info.lastError, 200)}` : ''
    if (code === 1000 || code === 1001) {
      return { status: 'completed', exitCode: null, summary: `${label} ended: the WebSocket closed with code ${code}${reason} (${counts}).` }
    }
    if (!this.info.opened) {
      return { status: 'failed', exitCode: null, summary: `${label} ended: the WebSocket connection could not be established (close code ${code ?? 'unknown'}${error}). Check the URL and that the server accepts WebSocket connections, then call Monitor again.` }
    }
    return { status: 'failed', exitCode: null, summary: `${label} ended: the WebSocket closed with code ${code ?? 'unknown'}${reason}${error} (${counts}). Call Monitor again to reconnect if you still need the watch.` }
  }

  // --- Lecture (TaskOutput) et attentes ---------------------------------------------------

  /** Nouvelles lignes depuis la dernière lecture (filtrées), avec le statut. */
  async read({ filter = null, block = false, timeoutMs = 30000, signal } = {}) {
    if (!this.ended) {
      if (block) await this.waitEnd(timeoutMs, signal)
      else if (!this.unread.length) {
        await this.waitChange(limits.readWaitMs, signal)
        // Une rafale arrive souvent en plusieurs morceaux : brève attente pour la lire d'un bloc.
        if (this.unread.length && !this.ended && !signal?.aborted) await this.waitEnd(limits.readSettleMs, signal)
      }
    }
    let items = this.unread.splice(0)
    this.unreadChars = 0
    const dropped = this.unreadDropped
    this.unreadDropped = 0
    let re = null
    if (filter instanceof RegExp) re = new RegExp(filter.source, filter.flags.replace(/[gy]/g, ''))
    else if (filter) re = new RegExp(String(filter))
    if (re) items = items.filter((line) => re.test(line))
    const parts = []
    if (dropped) parts.push(`[... ${plural(dropped, `earlier ${this.unit}`)} dropped before being read: see the output file ...]`)
    if (items.length) parts.push(items.join('\n'))
    else if (this.linesSeen) parts.push(re ? '(no new output matching the filter since the last read)' : '(no new output since the last read)')
    return { status: this.entry?.status || (this.ended ? 'completed' : 'running'), output: parts.join('\n') }
  }

  waitFor(predicate, ms, signal) {
    if (predicate() || signal?.aborted) return Promise.resolve()
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer)
        this.waiters.delete(check)
        signal?.removeEventListener('abort', done)
        resolve()
      }
      const check = () => { if (predicate()) done() }
      const timer = setTimeout(done, Math.max(0, Number(ms) || 0))
      this.waiters.add(check)
      signal?.addEventListener('abort', done, { once: true })
    })
  }

  waitChange(ms, signal) {
    return this.waitFor(() => this.ended || this.unread.length > 0, ms, signal)
  }

  waitEnd(ms, signal) {
    return this.waitFor(() => this.ended, ms, signal)
  }

  wake() {
    for (const check of [...this.waiters]) check()
  }
}

// ---------------------------------------------------------------------------
// Démarrage

function startCommand(ctx, { command, description, timeoutMs, capped, shell }) {
  const reg = registryOf(ctx)
  const manager = ctx.shells || require('./shell').getShellManager(ctx.sessionId)
  const root = ctx.root || ctx.cwd || process.cwd()
  let cwd = ctx.cwd || root
  let moved = false
  if (!isDirectory(cwd)) {
    cwd = root
    moved = true
  }
  const run = new MonitorRun({ reg, description, timeoutMs, kind: 'command', shell })
  const entry = reg.create({
    kind: 'monitor',
    description,
    command,
    meta: { shell, wait: (ms, signal) => run.waitEnd(ms, signal) },
    stop: () => run.requestStop(),
    read: (opts) => run.read(opts),
  })
  run.attach(entry)
  let shellId
  try {
    shellId = manager.start({
      id: entry.id,
      command,
      shell,
      executable: ctx.shellInfo?.[shell] || undefined,
      cwd,
      // Python garde sinon sa sortie en tampon quand elle part dans un tuyau.
      env: { PYTHONUNBUFFERED: '1' },
      onOutput: (text) => run.ingest(text),
      onExit: (rec) => run.finalize({ exitCode: rec?.exitCode }),
    })
  } catch (err) {
    run.quiet = true
    run.finalize({ exitCode: null })
    throw new Error(`Could not start the monitor: ${err.message}`)
  }
  run.stopSource = () => manager.kill(shellId)
  run.armDeadline()

  const file = entry.outputFile ? String(entry.outputFile).replace(/\\/g, '/') : null
  const lines = [
    `Monitor started with task ID: ${entry.id} (${shell === 'powershell' ? 'PowerShell' : 'bash'}, stops automatically after ${formatDuration(timeoutMs)}).`,
    'Each line the command prints (stdout and stderr) arrives as an event in a <task-notification>; lines printed within about a second are batched. Do not poll or sleep: keep working, or end your turn if you are only waiting — the events will come to you.',
    `Use TaskOutput with task_id "${entry.id}" to read its new output on demand, and TaskStop to stop it as soon as you no longer need it. At expiry you get one notification; call Monitor again to re-arm it if needed.`,
  ]
  if (capped) lines.push(`Note: timeout_ms was capped to ${MAX_TIMEOUT_MS} (30 minutes).`)
  if (moved) lines.push(`Note: the current directory no longer exists, so the command runs in ${root}.`)
  if (file) lines.push(`Full output: ${file}`)
  return {
    output: lines.join('\n'),
    display: { taskId: entry.id, command, description, timeoutMs, shell },
  }
}

function errorText(ev) {
  const msg = ev?.message || ev?.error?.message || ''
  return typeof msg === 'string' ? msg.trim() : ''
}

async function startWebSocket(ctx, { url, protocols, description, timeoutMs, capped }) {
  await checkHost(url.hostname)
  const WS = deps.WebSocket || globalThis.WebSocket
  if (typeof WS !== 'function') {
    throw new Error('WebSocket is not available in this Node.js version (Node 22 or later is needed). Watch the stream with a command instead (e.g. a node script or websocat).')
  }
  const reg = registryOf(ctx)
  const href = url.href
  const run = new MonitorRun({ reg, description, timeoutMs, kind: 'ws' })
  const entry = reg.create({
    kind: 'monitor',
    description,
    command: href,
    meta: { url: href, wait: (ms, signal) => run.waitEnd(ms, signal) },
    stop: () => run.requestStop(),
    read: (opts) => run.read(opts),
  })
  run.attach(entry)
  run.quiet = true
  let socket
  try {
    socket = protocols.length ? new WS(href, protocols) : new WS(href)
  } catch (err) {
    run.finalize({})
    throw new Error(`Could not open the WebSocket ${href}: ${err?.message || err}`)
  }
  try { socket.binaryType = 'arraybuffer' } catch { /* implémentation sans binaryType */ }
  run.stopSource = () => {
    try { socket.close(1000, 'monitor stopped') } catch {
      try { socket.close() } catch { /* déjà fermé */ }
    }
  }

  let settle
  const startup = new Promise((resolve) => { settle = resolve })
  socket.addEventListener('open', () => {
    run.info.opened = true
    run.info.protocol = socket.protocol || ''
    run.quiet = false
    settle({ ok: true })
  })
  socket.addEventListener('message', (ev) => run.message(ev?.data))
  socket.addEventListener('error', (ev) => {
    const msg = errorText(ev) || 'WebSocket error'
    run.info.lastError = msg
    if (!run.quiet && !run.ended && !run.endReason) run.notice(`[error] ${msg}`)
  })
  socket.addEventListener('close', (ev) => {
    run.finalize({ closeCode: ev?.code, closeReason: ev?.reason })
    settle({ ok: false, code: ev?.code, reason: ev?.reason })
  })
  run.armDeadline()

  // Brève attente de l'ouverture : un échec immédiat (hôte injoignable, refus du serveur)
  // devient l'erreur de l'outil plutôt qu'une notification.
  const timer = setTimeout(() => settle({ pending: true }), limits.openWaitMs)
  const onAbort = () => settle({ aborted: true })
  ctx.signal?.addEventListener('abort', onAbort, { once: true })
  if (ctx.signal?.aborted) onAbort()
  const res = await startup
  clearTimeout(timer)
  ctx.signal?.removeEventListener('abort', onAbort)
  if (res.aborted) {
    run.quiet = true
    run.end('stop')
    const err = new Error('The monitor was interrupted.')
    err.name = 'AbortError'
    throw err
  }
  if (res.pending) run.quiet = false
  if (res.ok === false) {
    const code = Number.isInteger(res.code) ? ` (close code ${res.code})` : ''
    const why = run.info.lastError ? `: ${run.info.lastError}` : ''
    throw new Error(`Could not connect to ${href}${code}${why}. Check the URL (scheme ws:// or wss://, host, port and path) and that the server accepts WebSocket connections${protocols.length ? ' with the requested subprotocols' : ''}.`)
  }

  const file = entry.outputFile ? String(entry.outputFile).replace(/\\/g, '/') : null
  const state = res.ok
    ? `connected to ${href}${run.info.protocol ? ` (subprotocol: ${run.info.protocol})` : ''}`
    : `still connecting to ${href} (you will be notified if the connection fails)`
  const lines = [
    `WebSocket monitor started with task ID: ${entry.id}, ${state}. It closes automatically after ${formatDuration(timeoutMs)}.`,
    'Each message the server sends arrives as an event in a <task-notification>; messages received within about a second are batched, binary messages appear as "[binary frame, N bytes]". Do not poll or sleep: keep working, or end your turn if you are only waiting — the events will come to you.',
    `Use TaskOutput with task_id "${entry.id}" to read new messages on demand, and TaskStop to close the connection as soon as you no longer need it. At expiry you get one notification; call Monitor again to re-arm it if needed.`,
  ]
  if (capped) lines.push(`Note: timeout_ms was capped to ${MAX_TIMEOUT_MS} (30 minutes).`)
  if (file) lines.push(`Full output: ${file}`)
  return {
    output: lines.join('\n'),
    display: { taskId: entry.id, url: href, description, timeoutMs },
  }
}

// ---------------------------------------------------------------------------
// Outil

const DESCRIPTION = `Start a background monitor that streams events from a long-running command (or a WebSocket) back to you. Each line the command prints is an event: you keep working, and the events arrive in <task-notification> messages (attached to your next tool result, or as a new turn when you are idle). Events arrive on their own schedule: they are not replies from the user.

Pick by how many notifications you need:
- One ("tell me when the server is ready / the build finishes") → use Bash with run_in_background: true and a command that exits when the condition is true, e.g. until grep -q "Ready in" dev.log; do sleep 0.5; done. You get a single notification when it exits. The same goes for a long command where only the final result matters (a build, a test suite).
- One per occurrence, until the monitor expires ("tell me every time an ERROR line appears") → Monitor with a command that never ends (tail -f, a while true loop, a watcher).
- One per occurrence, until a known end ("report each CI step, stop when the run completes") → Monitor with a command that prints lines and then exits.

The command's output is the event stream: every non-empty line it prints (stdout and stderr) becomes an event, and its exit ends the watch (the exit code is reported). Examples:

  # Bash: each matching log line is an event
  tail -f logs/app.log | grep --line-buffered -E "ERROR|Exception|FATAL"

  # Bash: dev server, keeping only the lines you would act on
  npm run dev 2>&1 | grep --line-buffered -E "error|warn|ready|compiled"

  # Bash: poll every 30 s and print a line only when the status changes
  prev=""; while true; do s=$(curl -s https://api.example.com/status || true); [ "$s" != "$prev" ] && echo "status: $s"; prev=$s; sleep 30; done

  # PowerShell (shell: "powershell"): new matching lines of a log file
  Get-Content logs/app.log -Wait -Tail 0 | Select-String -Pattern 'ERROR|Exception' | ForEach-Object { $_.Line }

Cost and output volume: every batch of events wakes you up and fills your context, so filter the output down to the lines you would act on — never stream raw logs. In a pipe every stage must flush each line: grep needs --line-buffered, awk needs fflush(), Python needs -u; never pipe into head (it delivers nothing until N matches). Lines printed within about a second are batched into one notification. Beyond ${DEFAULT_LIMITS.rateMaxEvents} events per minute the extra lines are skipped (they stay in the output file), and a monitor that keeps flooding for ${DEFAULT_LIMITS.floodStopMs / 60000} minutes is stopped: restart it with a tighter filter.

Coverage — silence is not success: when watching for an outcome, match the failure signatures too (Error|FAILED|Traceback|Killed), not only the success marker; otherwise a crash looks exactly like "still running".

Usage notes:
  - Give exactly one source: command or ws.
  - Write a specific description (5-10 words, e.g. "errors in deploy.log", not "watching logs"): it is shown to the user and in every notification.
  - Every monitor expires after timeout_ms (default 300000 = 5 minutes, at most 1800000 = 30 minutes): it is stopped and you get one notification with the event count. Call Monitor again to re-arm it if you still need the watch; for a long watch, use the maximum and re-arm on each expiry.
  - Stop it earlier with TaskStop (no notification follows). TaskOutput reads its new lines on demand; you do not need to poll it — the events come to you.
  - The command runs like a Bash call (same working directory and environment; Git Bash on Windows) unless shell is "powershell"; stdin is closed.

ws source — open a WebSocket and stream each incoming message as an event, without a command:
  { "ws": { "url": "wss://events.example.com/stream", "protocols": ["v1"] }, "description": "deploy events" }
Each text message becomes one event (a multi-line message stays one event; very long messages are truncated, the full text is in the output file). Binary messages are reported as "[binary frame, N bytes]". A message larger than 1 MiB ends the watch, and the socket closing ends it with its close code. Only public servers are allowed (localhost and private addresses are refused: watch a local server with a command instead). The same rate limit applies: subscribe to a filtered feed when one exists. Prefer ws over a command such as websocat: no extra process, no buffering pitfalls.`

const COMMAND_KEYS = ['cmd', 'script', 'shell_command', 'command_line', 'commandline', 'run']
const URL_KEYS = ['url', 'websocket', 'websocket_url', 'ws_url', 'wsUrl', 'socket', 'uri', 'endpoint']
const WS_URL_KEYS = ['uri', 'href', 'endpoint', 'address', 'link']
const PROTOCOL_KEYS = ['protocols', 'protocol', 'subprotocols', 'subprotocol']
const TIMEOUT_KEYS = [
  ['timeout', 1], ['timeoutMs', 1], ['timeout_millis', 1], ['deadline_ms', 1], ['deadline', 1],
  ['timeout_seconds', 1000], ['timeout_secs', 1000], ['timeout_sec', 1000], ['timeout_s', 1000],
  ['timeout_minutes', 60000], ['timeout_min', 60000], ['minutes', 60000],
]

const Monitor = {
  name: 'Monitor',
  label: 'Moniteur',
  kind: 'exec',
  readOnly: false,
  deferred: true,
  // Les événements sont livrés à l'agent principal : un sous-agent ne les verrait jamais.
  mainOnly: true,
  searchHint: 'watch logs (tail -f), react to each new line of a command, watcher or dev server, wait for a message, stream websocket events',
  enabled: () => true,
  description: DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      command: { type: 'string', description: 'Shell command or script to run in the background. Each line it prints (stdout and stderr) is an event; its exit ends the watch. Give either command or ws.' },
      ws: {
        type: 'object',
        description: 'WebSocket to open instead of a command. Each text message is an event; binary messages are reported as a placeholder line; the socket closing ends the watch. Cannot be combined with command.',
        properties: {
          url: { type: 'string', description: 'ws:// or wss:// URL of a public server.' },
          protocols: { type: 'array', items: { type: 'string' }, description: 'Optional subprotocols to offer, without duplicates (e.g. ["v1"]).' },
        },
        required: ['url'],
        additionalProperties: false,
      },
      description: { type: 'string', description: 'Short, specific description of what you are monitoring, 5-10 words (shown to the user and in every notification), e.g. "errors in deploy.log".' },
      timeout_ms: { type: 'number', default: DEFAULT_TIMEOUT_MS, description: 'Stop the monitor after this many milliseconds. Default 300000 (5 minutes), at most 1800000 (30 minutes). You are notified at expiry and can re-arm it.' },
      shell: { type: 'string', enum: ['bash', 'powershell'], description: 'Shell that runs the command: "bash" (Git Bash on Windows; the default when available) or "powershell".' },
    },
    required: ['description'],
    additionalProperties: false,
  },
  aliases: { cmd: 'command', script: 'command', websocket: 'ws', timeout: 'timeout_ms', timeoutMs: 'timeout_ms', title: 'description', name: 'description' },

  // Tolérances : URL au premier niveau, commande qui n'est qu'une URL ws://, sous-protocoles
  // en chaîne ou en double, échéance en secondes ou en texte (« 5m »), synonymes de shell,
  // description manquante. Idempotent.
  normalize(args) {
    const a = { ...(args || {}) }
    if (typeof a.command !== 'string' || !a.command.trim()) {
      const alt = COMMAND_KEYS.map((k) => a[k]).find((v) => typeof v === 'string' && v.trim())
      if (alt) a.command = alt
    }
    let ws = a.ws
    if (typeof ws === 'string') {
      const t = ws.trim()
      if (t.startsWith('{')) {
        try { ws = JSON.parse(t) } catch { /* laissé tel quel : la validation le signalera */ }
      } else ws = t ? { url: t } : undefined
    }
    if (ws === undefined || ws === null || ws === false || ws === '') {
      ws = undefined
      const url = URL_KEYS.map((k) => a[k]).find((v) => typeof v === 'string' && v.trim())
      if (url) ws = { url }
      else if (typeof a.command === 'string' && /^\s*wss?:\/\/\S+\s*$/i.test(a.command)) {
        ws = { url: a.command.trim() }
        delete a.command
      }
    }
    if (isPlainObject(ws)) {
      const w = { ...ws }
      if (typeof w.url !== 'string') {
        const alt = WS_URL_KEYS.map((k) => w[k]).find((v) => typeof v === 'string' && v.trim())
        if (alt) w.url = alt
      }
      let protocols = PROTOCOL_KEYS.map((k) => w[k]).find((v) => v !== undefined && v !== null && v !== '')
      if (protocols === undefined) protocols = PROTOCOL_KEYS.map((k) => a[k]).find((v) => v !== undefined && v !== null && v !== '')
      for (const k of [...WS_URL_KEYS, ...PROTOCOL_KEYS]) delete w[k]
      if (typeof protocols === 'string') protocols = protocols.split(',')
      if (Array.isArray(protocols)) {
        const seen = []
        for (const p of protocols) {
          const s = typeof p === 'string' ? p.trim() : String(p ?? '').trim()
          if (s && !seen.includes(s)) seen.push(s)
        }
        if (seen.length) w.protocols = seen
      } else if (protocols !== undefined) w.protocols = protocols
      a.ws = w
    } else if (ws !== undefined) a.ws = ws
    else delete a.ws

    if (typeof a.timeout_ms === 'string') {
      const parsed = parseDurationText(a.timeout_ms)
      if (parsed !== null) a.timeout_ms = parsed
    }
    if (a.timeout_ms === undefined || a.timeout_ms === null || a.timeout_ms === '') {
      for (const [key, factor] of TIMEOUT_KEYS) {
        const raw = a[key]
        if (raw === undefined || raw === null || raw === '') continue
        const text = factor === 1 ? parseDurationText(raw) : null
        const n = text !== null ? text : Number(raw) * factor
        if (Number.isFinite(n) && n > 0) {
          a.timeout_ms = n
          break
        }
      }
    }
    if (a.shell !== undefined) {
      const s = shellName(a.shell)
      if (s) a.shell = s
      else if (typeof a.shell !== 'string' || !a.shell.trim() || /^(default|auto|any)$/i.test(a.shell.trim())) delete a.shell
    }
    if (typeof a.description !== 'string' || !a.description.trim()) {
      const alt = ['title', 'name', 'label', 'summary'].map((k) => a[k]).find((v) => typeof v === 'string' && v.trim())
      if (alt) a.description = alt
      else if (typeof a.command === 'string' && a.command.trim()) a.description = oneLine(a.command, 80)
      else if (isPlainObject(a.ws) && typeof a.ws.url === 'string' && a.ws.url.trim()) a.description = `WebSocket ${oneLine(a.ws.url, 80)}`
    }
    return a
  },

  target(input, ctx) {
    try {
      const src = sourceOf(input)
      if (src.type === 'ws') return { url: src.url.href }
      let shell
      try { shell = resolveShell(input.shell, ctx) } catch { shell = shellName(input.shell) || 'bash' }
      return { command: src.command, shell }
    } catch {
      if (typeof input?.command === 'string') return { command: input.command, shell: shellName(input.shell) || 'bash' }
      if (isPlainObject(input?.ws) && typeof input.ws.url === 'string') return { url: input.ws.url }
      return {}
    }
  },

  // Connexion WebSocket : toujours soumise à l'utilisateur (sauf règle d'autorisation ou mode
  // sans permissions) ; une commande suit les règles Bash / PowerShell (permissions.js).
  permission(sub) {
    const t = sub?.target || {}
    if (typeof t.command === 'string' && t.command) return null
    const url = t.url || sub?.input?.ws?.url
    if (!url) return null
    let host = String(url)
    try { host = new URL(url).host } catch { /* URL brute */ }
    return { behavior: 'ask', reason: `Connexion WebSocket à ${host} : chaque message reçu sera transmis au modèle.` }
  },

  async prepare(input, ctx) {
    const src = sourceOf(input)
    const description = descriptionOf(input, src)
    if (src.type === 'ws') {
      // Refus d'un hôte local ou privé AVANT de demander l'autorisation.
      await checkHost(src.url.hostname)
      return { preview: { type: 'monitor', url: src.url.href, description } }
    }
    const shell = resolveShell(input.shell, ctx)
    return { preview: { type: 'command', shell, command: src.command, description, danger: classifyDanger(src.command, shell) } }
  },

  async execute(input, ctx) {
    const src = sourceOf(input)
    const description = descriptionOf(input, src)
    const { timeoutMs, capped } = resolveTimeout(input.timeout_ms)
    if (src.type === 'ws') return startWebSocket(ctx, { url: src.url, protocols: src.protocols, description, timeoutMs, capped })
    const shell = resolveShell(input.shell, ctx)
    return startCommand(ctx, { command: src.command, description, timeoutMs, capped, shell })
  },
}

const tools = [Monitor]

module.exports = {
  tools,
  Monitor,
  setDeps,
  checkPublicHost,
  parseWsUrl,
  resolveTimeout,
  formatDuration,
  DEFAULT_LIMITS,
  DEFAULT_TIMEOUT_MS,
  MAX_TIMEOUT_MS,
}
