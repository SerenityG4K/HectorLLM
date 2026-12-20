'use strict'

// Gestionnaire des serveurs de langage de Hector Code (outil LSP et diagnostics après une
// modification).
// - Un serveur par (racine, serveur), démarré à la demande par l'outil LSP : `initialize`
//   (rootUri, workspaceFolders, capacités utiles, positions UTF-16), délais bornés.
// - Documents ouverts et synchronisés depuis le disque (didOpen / didChange versionnés) ;
//   avant chaque opération, les documents déjà ouverts modifiés hors de l'outil sont relus.
// - Arrêt après inactivité (10 min) : `shutdown`, `exit`, puis arrêt de l'arbre de
//   processus ; arbre tué aussi à la sortie du processus Node. Un plantage donne un message
//   clair (fin de stderr) et le serveur redémarre à l'appel suivant (pas en boucle).
// - Cache des diagnostics publiés (textDocument/publishDiagnostics) : diagnostics.js les
//   lit après une écriture, seulement si un serveur tourne DÉJÀ pour le fichier.

const { EventEmitter } = require('node:events')
const fs = require('node:fs')
const path = require('node:path')
const { LspClient, LspError, ERRORS, killTreesSync } = require('./client')
const servers = require('./servers')
const proto = require('./protocol')

const DEFAULT_OPTIONS = {
  startTimeoutMs: 30000, // démarrage + réponse à initialize
  requestTimeoutMs: 20000, // une requête
  shutdownTimeoutMs: 2000,
  idleMs: 10 * 60 * 1000, // arrêt après inactivité
  indexWaitMs: 10000, // résultat vide pendant une indexation : attente avant de réessayer
  firstIndexWaitMs: 45000, // idem juste après le démarrage (projet en cours de chargement)
  startupGraceMs: 60000, // « juste après le démarrage »
  diagnosticsWaitMs: 1500, // attente maximale des diagnostics après une écriture
  diagnosticsSettleMs: 250, // publications successives (diagnostics syntaxiques puis sémantiques)
  maxServers: 8,
  maxOpenDocs: 64,
  maxFileBytes: 8 * 1024 * 1024,
  crashLimit: 3, // plantages tolérés…
  crashWindowMs: 5 * 60 * 1000, // …dans cette fenêtre
}
let OPTIONS = { ...DEFAULT_OPTIONS }

const OPERATIONS = ['goToDefinition', 'findReferences', 'hover', 'documentSymbol', 'workspaceSymbol', 'goToImplementation', 'prepareCallHierarchy', 'incomingCalls', 'outgoingCalls']

const OPERATION_INFO = {
  goToDefinition: { method: 'textDocument/definition', cap: 'definitionProvider', label: 'go to definition' },
  findReferences: { method: 'textDocument/references', cap: 'referencesProvider', label: 'find references' },
  hover: { method: 'textDocument/hover', cap: 'hoverProvider', label: 'hover' },
  documentSymbol: { method: 'textDocument/documentSymbol', cap: 'documentSymbolProvider', label: 'document symbols' },
  workspaceSymbol: { method: 'workspace/symbol', cap: 'workspaceSymbolProvider', label: 'workspace symbols' },
  goToImplementation: { method: 'textDocument/implementation', cap: 'implementationProvider', label: 'go to implementation' },
  prepareCallHierarchy: { method: 'textDocument/prepareCallHierarchy', cap: 'callHierarchyProvider', label: 'call hierarchy' },
  incomingCalls: { method: 'textDocument/prepareCallHierarchy', cap: 'callHierarchyProvider', label: 'call hierarchy (incoming calls)' },
  outgoingCalls: { method: 'textDocument/prepareCallHierarchy', cap: 'callHierarchyProvider', label: 'call hierarchy (outgoing calls)' },
}

const instances = new Map() // clé → Instance
const liveClients = new Set() // clients dont le processus tourne (arrêt à la sortie de Node)
const crashes = new Map() // clé → horodatages des plantages

const isWin = process.platform === 'win32'

function samePath(a, b) {
  return proto.pathKey(a) === proto.pathKey(b)
}

function isInside(child, parent) {
  if (!child || !parent) return false
  const rel = path.relative(parent, child)
  if (!rel) return true
  return !rel.startsWith('..') && !path.isAbsolute(rel)
}

function delay(ms, signal) {
  return new Promise((resolve, reject) => {
    if (signal && signal.aborted) return reject(abortError())
    const timer = setTimeout(done, Math.max(0, ms))
    function done() {
      if (signal) signal.removeEventListener('abort', onAbort)
      resolve()
    }
    function onAbort() {
      clearTimeout(timer)
      reject(abortError())
    }
    if (signal) signal.addEventListener('abort', onAbort, { once: true })
  })
}

function abortError() {
  const err = new Error('The operation was aborted.')
  err.name = 'AbortError'
  return err
}

function raceSignal(promise, signal) {
  if (!signal) return promise
  if (signal.aborted) return Promise.reject(abortError())
  return new Promise((resolve, reject) => {
    const onAbort = () => reject(abortError())
    signal.addEventListener('abort', onAbort, { once: true })
    promise.then(
      (v) => { signal.removeEventListener('abort', onAbort); resolve(v) },
      (e) => { signal.removeEventListener('abort', onAbort); reject(e) },
    )
  })
}

/** Vérifie `pred` toutes les 50 ms : true dès qu'il est vrai, false à l'expiration. */
async function pollUntil(pred, ms, signal) {
  const deadline = Date.now() + Math.max(0, ms)
  for (;;) {
    if (pred()) return true
    const left = deadline - Date.now()
    if (left <= 0) return false
    await delay(Math.min(50, left), signal)
  }
}

// ---------------------------------------------------------------------------------------
// Lecture des fichiers

/** Texte d'un fichier (BOM UTF-8/UTF-16 retiré ; UTF-8 invalide → caractères de remplacement, positions conservées). */
function decodeBuffer(buf) {
  if (buf.length >= 3 && buf[0] === 0xef && buf[1] === 0xbb && buf[2] === 0xbf) return buf.toString('utf8', 3)
  if (buf.length >= 2 && buf[0] === 0xff && buf[1] === 0xfe) return buf.toString('utf16le', 2)
  if (buf.length >= 2 && buf[0] === 0xfe && buf[1] === 0xff) return Buffer.from(buf.subarray(2, 2 + ((buf.length - 2) & ~1))).swap16().toString('utf16le')
  return new TextDecoder('utf-8').decode(buf)
}

function readFileText(file) {
  let st
  try {
    st = fs.statSync(file)
  } catch (err) {
    if (err.code === 'ENOENT' || err.code === 'ENOTDIR') throw new LspError(`File does not exist: ${file}. Find it with the shell (ls, find or Get-ChildItem).`)
    throw new LspError(`Cannot read ${file}: ${err.message}`)
  }
  if (st.isDirectory()) throw new LspError(`${file} is a directory. LSP works on one source file: pass the path of a file (list them with the shell).`)
  if (st.size > OPTIONS.maxFileBytes) throw new LspError(`${file} is too large for the language server (${Math.round(st.size / 1024 / 1024)} MB). Use Grep to search it.`)
  return { text: decodeBuffer(fs.readFileSync(file)), mtimeMs: st.mtimeMs, size: st.size }
}

// ---------------------------------------------------------------------------------------
// Racines

function hasMarker(dir, marker) {
  if (marker.startsWith('*.')) {
    const ext = marker.slice(1).toLowerCase()
    try { return fs.readdirSync(dir).some((n) => n.toLowerCase().endsWith(ext)) } catch { return false }
  }
  try { return fs.existsSync(path.join(dir, marker)) } catch { return false }
}

/**
 * Racine du serveur pour un fichier : marqueur le plus proche (ou le plus haut) entre le
 * dossier du fichier et la racine de travail qui le contient ; sinon cette racine, sinon
 * le dossier du fichier.
 */
function serverRoot(def, file, roots = []) {
  const limit = roots.filter(Boolean).find((r) => isInside(file, r)) || null
  const markers = Array.isArray(def.rootMarkers) ? def.rootMarkers : []
  let found = null
  if (markers.length) {
    let d = path.dirname(file)
    for (let i = 0; i < 64; i++) {
      if (markers.some((m) => hasMarker(d, m))) {
        found = d
        if (def.rootMode !== 'outermost') break
      }
      if (limit && samePath(d, limit)) break
      const parent = path.dirname(d)
      if (parent === d) break
      d = parent
    }
  }
  return found || limit || path.dirname(file)
}

function instanceKey(def, root) {
  return `${proto.pathKey(root)}|${def.name.toLowerCase()}|${def.command}|${JSON.stringify(def.args || [])}`
}

// ---------------------------------------------------------------------------------------
// Instances

class Instance {
  constructor(def, root, key, exe) {
    this.def = def
    this.root = root
    this.key = key
    this.exe = exe
    this.client = null
    this.state = 'starting' // starting | ready | stopping | stopped | crashed
    this.ready = null
    this.capabilities = {}
    this.serverInfo = null
    this.encoding = 'utf-16'
    this.docs = new Map() // clé de chemin → document ouvert
    this.diagnostics = new Map() // clé de chemin → { version, items, seq, at }
    this.seq = 0 // publications de diagnostics reçues
    this.progress = new Map() // jeton → titre (travail en cours annoncé par $/progress)
    this.quiescent = null // rust-analyzer (experimental/serverStatus) ; null = inconnu
    this.statusMessage = ''
    this.registrations = new Set()
    this.events = new EventEmitter()
    this.events.setMaxListeners(100)
    this.lastUsed = Date.now()
    this.startedAt = Date.now()
    this.idleTimer = null
    this.lastError = ''
    this.crash = null
  }

  get alive() {
    return this.state === 'ready' && Boolean(this.client && this.client.alive)
  }
}

/** Le serveur travaille-t-il encore au chargement du projet (résultats incomplets) ? */
function isBusy(inst) {
  if (inst.quiescent === false) return true
  if (inst.quiescent === true) return false
  for (const title of inst.progress.values()) {
    // Une vérification lancée par une sauvegarde (cargo check…) ne rend pas les résultats incomplets.
    if (!/\b(?:check|clippy|lint|flycheck|diagnos)/i.test(title)) return true
  }
  return false
}

let exitHookInstalled = false
function ensureExitHook() {
  if (exitHookInstalled) return
  exitHookInstalled = true
  process.on('exit', () => {
    const clients = [...liveClients]
    liveClients.clear()
    for (const client of clients) client.stopping = true
    try { killTreesSync(clients.map((c) => c.proc)) } catch { /* ignoré */ }
  })
}

function serverEnv() {
  const env = { ...process.env }
  // Options de Node du serveur Hector (débogueur…) : pas pour un serveur de langage écrit en Node.
  delete env.NODE_OPTIONS
  delete env.ELECTRON_RUN_AS_NODE
  return env
}

function touch(inst) {
  inst.lastUsed = Date.now()
  if (inst.idleTimer) clearTimeout(inst.idleTimer)
  inst.idleTimer = setTimeout(() => onIdle(inst), OPTIONS.idleMs)
  inst.idleTimer.unref?.()
}

function onIdle(inst) {
  inst.idleTimer = null
  if (inst.state !== 'ready' && inst.state !== 'starting') return
  if (inst.client && inst.client.pending.size) return touch(inst)
  stopInstance(inst).catch(() => {})
}

async function stopInstance(inst) {
  if (instances.get(inst.key) === inst) instances.delete(inst.key)
  if (inst.idleTimer) clearTimeout(inst.idleTimer)
  inst.idleTimer = null
  if (inst.state === 'stopped' || inst.state === 'stopping') return
  inst.state = 'stopping'
  try {
    if (inst.client) await inst.client.stop({ timeoutMs: OPTIONS.shutdownTimeoutMs })
  } finally {
    inst.state = 'stopped'
    if (inst.client) liveClients.delete(inst.client)
    inst.events.emit('stopped')
  }
}

function recordCrash(key) {
  const now = Date.now()
  const list = (crashes.get(key) || []).filter((t) => now - t < OPTIONS.crashWindowMs)
  list.push(now)
  crashes.set(key, list)
}

function crashLoop(key) {
  const now = Date.now()
  const list = (crashes.get(key) || []).filter((t) => now - t < OPTIONS.crashWindowMs)
  crashes.set(key, list)
  return list.length >= OPTIONS.crashLimit
}

function onExit(inst, info) {
  if (inst.client) liveClients.delete(inst.client)
  if (inst.idleTimer) clearTimeout(inst.idleTimer)
  inst.idleTimer = null
  if (instances.get(inst.key) === inst) instances.delete(inst.key)
  if (info && info.expected) {
    inst.state = 'stopped'
    return
  }
  const wasReady = inst.state === 'ready'
  inst.state = 'crashed'
  inst.crash = { ...info, stderr: inst.client ? inst.client.stderrTail(8) : '', at: Date.now() }
  if (wasReady || inst.startedOk) recordCrash(inst.key)
  inst.events.emit('crashed')
}

function configSection(settings, section) {
  if (!settings || typeof settings !== 'object') return null
  if (!section) return settings
  let cur = settings
  for (const part of String(section).split('.')) {
    if (!cur || typeof cur !== 'object' || !(part in cur)) return null
    cur = cur[part]
  }
  return cur === undefined ? null : cur
}

/** Requêtes du serveur vers le client : réponses neutres (Hector Code ne modifie rien par ce canal). */
function handleServerRequest(inst, method, params) {
  switch (method) {
    case 'workspace/configuration':
      return (Array.isArray(params?.items) ? params.items : []).map((item) => configSection(inst.def.settings, item?.section))
    case 'workspace/workspaceFolders':
      return [{ uri: proto.pathToUri(inst.root), name: path.basename(inst.root) || inst.root }]
    case 'client/registerCapability':
      for (const r of Array.isArray(params?.registrations) ? params.registrations : []) if (r && r.method) inst.registrations.add(r.method)
      return null
    case 'client/unregisterCapability':
      for (const r of Array.isArray(params?.unregisterations) ? params.unregisterations : []) if (r && r.method) inst.registrations.delete(r.method)
      return null
    case 'window/workDoneProgress/create':
    case 'window/showMessageRequest':
    case 'workspace/semanticTokens/refresh':
    case 'workspace/inlayHint/refresh':
    case 'workspace/inlineValue/refresh':
    case 'workspace/codeLens/refresh':
    case 'workspace/diagnostic/refresh':
    case 'workspace/foldingRange/refresh':
      return null
    case 'window/showDocument':
      return { success: false }
    case 'workspace/applyEdit':
      return { applied: false, failureReason: 'Hector Code does not apply edits sent by the language server.' }
    default:
      throw Object.assign(new Error(`Unhandled method ${method}`), { code: ERRORS.MethodNotFound })
  }
}

function onNotification(inst, method, params) {
  switch (method) {
    case 'textDocument/publishDiagnostics': {
      const file = proto.uriToPath(params?.uri)
      if (!file) return
      const key = proto.pathKey(file)
      inst.seq++
      inst.diagnostics.set(key, {
        version: Number.isInteger(params.version) ? params.version : null,
        items: Array.isArray(params.diagnostics) ? params.diagnostics : [],
        seq: inst.seq,
        at: Date.now(),
      })
      // Cache borné : on oublie les plus anciens fichiers (hors documents ouverts).
      if (inst.diagnostics.size > 2000) {
        for (const k of inst.diagnostics.keys()) {
          if (inst.diagnostics.size <= 1500) break
          if (!inst.docs.has(k)) inst.diagnostics.delete(k)
        }
      }
      inst.events.emit('diagnostics', key)
      return
    }
    case '$/progress': {
      const token = params?.token
      const value = params?.value
      if (token === undefined || !value || typeof value !== 'object') return
      if (value.kind === 'begin') inst.progress.set(token, String(value.title || value.message || ''))
      else if (value.kind === 'end') inst.progress.delete(token)
      inst.events.emit('status')
      return
    }
    case 'experimental/serverStatus':
      inst.quiescent = params?.quiescent !== false
      inst.statusMessage = typeof params?.message === 'string' ? params.message.slice(0, 500) : ''
      inst.events.emit('status')
      return
    case 'window/logMessage':
    case 'window/showMessage':
      if (params?.type === 1 && typeof params.message === 'string') inst.lastError = params.message.slice(0, 1000)
      return
    default:
  }
}

function initializeParams(inst) {
  const rootUri = proto.pathToUri(inst.root)
  const valueSet = Array.from({ length: 26 }, (_, i) => i + 1)
  return {
    processId: process.pid,
    clientInfo: { name: 'Hector Code', version: '1.0' },
    locale: 'en',
    rootPath: inst.root,
    rootUri,
    workspaceFolders: [{ uri: rootUri, name: path.basename(inst.root) || inst.root }],
    initializationOptions: inst.def.initializationOptions,
    capabilities: {
      general: { positionEncodings: ['utf-16'] },
      workspace: {
        workspaceFolders: true,
        configuration: true,
        applyEdit: false,
        didChangeConfiguration: { dynamicRegistration: false },
        symbol: { dynamicRegistration: false, symbolKind: { valueSet } },
      },
      window: { workDoneProgress: true, showMessage: {}, showDocument: { support: false } },
      textDocument: {
        synchronization: { dynamicRegistration: false, didSave: false, willSave: false, willSaveWaitUntil: false },
        hover: { dynamicRegistration: false, contentFormat: ['markdown', 'plaintext'] },
        definition: { dynamicRegistration: false, linkSupport: true },
        typeDefinition: { dynamicRegistration: false, linkSupport: true },
        implementation: { dynamicRegistration: false, linkSupport: true },
        references: { dynamicRegistration: false },
        documentSymbol: { dynamicRegistration: false, hierarchicalDocumentSymbolSupport: true, symbolKind: { valueSet } },
        callHierarchy: { dynamicRegistration: false },
        publishDiagnostics: { relatedInformation: false, versionSupport: true, tagSupport: { valueSet: [1, 2] }, codeDescriptionSupport: false, dataSupport: false },
      },
      // rust-analyzer : état « quiescent » (fin du chargement du projet).
      experimental: { serverStatusNotification: true },
    },
  }
}

function startFailure(inst, err) {
  const client = inst.client
  const tail = client ? client.stderrTail(10) : ''
  const detail = err && err.code === 'timeout'
    ? `it did not answer the initialize request within ${Math.round(OPTIONS.startTimeoutMs / 1000)} s`
    : client && client.exitInfo
      ? client.exitInfo.error ? `it could not be launched (${client.exitInfo.error})` : `it exited during startup (exit code ${client.exitInfo.code ?? client.exitInfo.signal})`
      : err && err.message ? err.message : String(err)
  const lines = [`The language server ${inst.def.name} could not start: ${detail}.`]
  if (tail) lines.push(`Its last output:\n${tail}`)
  else if (inst.lastError) lines.push(`It reported: ${inst.lastError}`)
  if (/typescript/i.test(tail) && /could not find|cannot find|not found/i.test(tail)) {
    lines.push('Install TypeScript in the project (`npm i -D typescript`), then call LSP again.')
  } else if (inst.def.install) lines.push(`Check its installation (${servers.installHint(inst.def)}).`)
  lines.push(`Command: ${[inst.exe, ...(inst.def.args || [])].join(' ')}. Meanwhile, use Grep and Read.`)
  return new LspError(lines.join('\n'), { code: 'start' })
}

async function startInstance(inst) {
  const plan = servers.spawnPlan(inst.exe, inst.def.args || [])
  const client = new LspClient({
    name: inst.def.name,
    plan,
    cwd: inst.root,
    env: serverEnv(),
    onRequest: (method, params) => handleServerRequest(inst, method, params),
  })
  inst.client = client
  inst.plan = plan
  client.on('notification', (method, params) => onNotification(inst, method, params))
  client.on('exit', (info) => onExit(inst, info))
  ensureExitHook()
  try {
    await client.start()
  } catch (err) {
    servers.clearCache()
    throw startFailure(inst, err)
  }
  liveClients.add(client)
  let init
  try {
    init = await client.request('initialize', initializeParams(inst), { timeoutMs: OPTIONS.startTimeoutMs })
  } catch (err) {
    // Petit délai : la fin de stderr explique souvent l'échec (TypeScript introuvable…).
    await client.waitExit(300)
    const failure = startFailure(inst, err)
    inst.state = 'crashed'
    client.stop({ timeoutMs: 200 }).catch(() => {})
    throw failure
  }
  inst.capabilities = (init && typeof init.capabilities === 'object' && init.capabilities) || {}
  inst.serverInfo = init?.serverInfo || null
  const enc = inst.capabilities.positionEncoding
  inst.encoding = enc === 'utf-8' || enc === 'utf-32' ? enc : 'utf-16'
  client.notify('initialized', {})
  if (inst.def.settings) client.notify('workspace/didChangeConfiguration', { settings: inst.def.settings })
  inst.state = 'ready'
  inst.startedOk = true
  inst.startedAt = Date.now()
}

/** Instance démarrée pour (def, racine) ; démarre le serveur si besoin. */
async function acquire(def, root, exe, { signal } = {}) {
  const key = instanceKey(def, root)
  let inst = instances.get(key)
  if (inst && (inst.state === 'crashed' || inst.state === 'stopped' || inst.state === 'stopping' || (inst.state === 'ready' && !inst.client?.alive))) {
    instances.delete(key)
    inst = null
  }
  if (!inst) {
    if (crashLoop(key)) {
      const first = crashes.get(key)[0]
      const wait = Math.max(1, Math.ceil((first + OPTIONS.crashWindowMs - Date.now()) / 60000))
      throw new LspError(`The language server ${def.name} crashed ${OPTIONS.crashLimit} times in the last ${Math.round(OPTIONS.crashWindowMs / 60000)} minutes; it will not be restarted for about ${wait} more minute(s). Use Grep and Read instead.`, { code: 'crash-loop' })
    }
    inst = new Instance(def, root, key, exe)
    instances.set(key, inst)
    inst.ready = startInstance(inst).catch((err) => {
      if (instances.get(key) === inst) instances.delete(key)
      if (inst.state !== 'crashed') inst.state = 'crashed'
      recordCrash(key)
      throw err
    })
    evictInstances(inst)
  }
  touch(inst)
  await raceSignal(inst.ready, signal)
  if (!inst.alive) throw crashError(inst, null)
  return inst
}

function evictInstances(keep) {
  if (instances.size <= OPTIONS.maxServers) return
  const victims = [...instances.values()].filter((i) => i !== keep && !(i.client && i.client.pending.size)).sort((a, b) => a.lastUsed - b.lastUsed)
  while (instances.size > OPTIONS.maxServers && victims.length) stopInstance(victims.shift()).catch(() => {})
}

function crashError(inst, method) {
  const c = inst.crash || {}
  const how = c.signal ? `was killed (${c.signal})` : `crashed (exit code ${c.code ?? 'unknown'})`
  const lines = [`The language server ${inst.def.name} ${how}${method ? ` while handling ${method}` : ''}.`]
  if (c.stderr) lines.push(`Its last output:\n${c.stderr}`)
  lines.push('It will be restarted on the next LSP call. If it keeps crashing, use Grep and Read instead.')
  return new LspError(lines.join('\n'), { code: 'crashed' })
}

// ---------------------------------------------------------------------------------------
// Documents

function syncKind(inst) {
  const s = inst.capabilities.textDocumentSync
  if (typeof s === 'number') return s
  if (s && typeof s === 'object' && typeof s.change === 'number') return s.change
  return 1
}

/** Ouvre ou met à jour un document dans le serveur. @returns {{ doc, changed }} */
function syncDoc(inst, file, text, meta = {}) {
  const key = proto.pathKey(file)
  let doc = inst.docs.get(key)
  const now = Date.now()
  if (!doc) {
    doc = {
      path: file, key, uri: proto.pathToUri(file), languageId: proto.languageIdFor(file, inst.def.languageId),
      version: 1, text, mtimeMs: meta.mtimeMs ?? null, size: meta.size ?? null, changeSeq: inst.seq, lastUsed: now,
    }
    inst.docs.set(key, doc)
    inst.client.notify('textDocument/didOpen', { textDocument: { uri: doc.uri, languageId: doc.languageId, version: 1, text } })
    closeOldDocs(inst, key)
    return { doc, changed: true }
  }
  doc.lastUsed = now
  if (meta.mtimeMs !== undefined) {
    doc.mtimeMs = meta.mtimeMs
    doc.size = meta.size
  }
  if (doc.text === text) return { doc, changed: false }
  doc.version++
  doc.text = text
  doc.changeSeq = inst.seq
  if (syncKind(inst) !== 0) {
    inst.client.notify('textDocument/didChange', { textDocument: { uri: doc.uri, version: doc.version }, contentChanges: [{ text }] })
  }
  return { doc, changed: true }
}

function closeDoc(inst, doc) {
  inst.docs.delete(doc.key)
  if (inst.client && inst.client.alive) inst.client.notify('textDocument/didClose', { textDocument: { uri: doc.uri } })
}

function closeOldDocs(inst, keepKey) {
  if (inst.docs.size <= OPTIONS.maxOpenDocs) return
  const old = [...inst.docs.values()].filter((d) => d.key !== keepKey).sort((a, b) => a.lastUsed - b.lastUsed)
  while (inst.docs.size > OPTIONS.maxOpenDocs && old.length) closeDoc(inst, old.shift())
}

/** Documents ouverts modifiés ou supprimés sur le disque (Bash, éditeur…) : resynchronisés. */
function refreshDocs(inst, exceptKey) {
  for (const doc of [...inst.docs.values()]) {
    if (doc.key === exceptKey) continue
    let st
    try {
      st = fs.statSync(doc.path)
    } catch {
      closeDoc(inst, doc)
      continue
    }
    if (st.mtimeMs === doc.mtimeMs && st.size === doc.size) continue
    try {
      const r = readFileText(doc.path)
      syncDoc(inst, doc.path, r.text, { mtimeMs: r.mtimeMs, size: r.size })
    } catch {
      closeDoc(inst, doc)
    }
  }
}

/** Lignes des fichiers cités par une réponse (documents ouverts, sinon disque), mises en cache. */
function lineSource(inst) {
  const cache = new Map()
  return (file) => {
    const key = proto.pathKey(file)
    if (cache.has(key)) return cache.get(key)
    let lines = null
    const doc = inst.docs.get(key)
    if (doc) lines = proto.splitLines(doc.text)
    else {
      try {
        const st = fs.statSync(file)
        if (st.isFile() && st.size <= 4 * 1024 * 1024) lines = proto.splitLines(decodeBuffer(fs.readFileSync(file)))
      } catch { /* fichier illisible : positions brutes */ }
    }
    cache.set(key, lines)
    return lines
  }
}

// ---------------------------------------------------------------------------------------
// Choix du serveur

function extOf(file) {
  return path.extname(String(file)).toLowerCase()
}

function availableExtensions(settings, roots) {
  const exts = new Set()
  for (const def of servers.catalog(settings)) {
    if (servers.resolveServer(def, { root: roots[0], sessionRoot: roots[0] })) def.extensions.forEach((e) => exts.add(e))
  }
  return [...exts]
}

function noServerError(file, settings, roots) {
  const ext = extOf(file)
  const exts = availableExtensions(settings, roots)
  return new LspError(`No language server handles ${ext ? `${ext} files` : 'files without an extension'}.${exts.length ? ` Installed language servers handle: ${exts.slice(0, 30).join(' ')}.` : ''} Use Grep and Read to navigate this file instead.`, { code: 'no-server' })
}

function notInstalledError(file, candidates) {
  const ext = extOf(file)
  const lines = [
    `No language server is installed for ${ext} files. To enable LSP for them, install one of these (preferably in the project), with the user's agreement, then call LSP again:`,
    ...candidates.slice(0, 4).map((d) => `- ${servers.installHint(d)}`),
    'Meanwhile, use Grep to find definitions and references.',
  ]
  return new LspError(lines.join('\n'), { code: 'not-installed' })
}

/**
 * Serveur pour un fichier : d'abord un serveur déjà démarré, sinon le premier installé.
 * @returns {{ def, root, exe }}
 */
function pickServer(file, { settings, roots }) {
  const candidates = servers.serversForFile(file, settings)
  if (!candidates.length) throw noServerError(file, settings, roots)
  for (const def of candidates) {
    const root = serverRoot(def, file, roots)
    const inst = instances.get(instanceKey(def, root))
    if (inst && inst.alive) return { def, root, exe: inst.exe }
  }
  const sessionRoot = roots.find((r) => isInside(file, r)) || roots[0] || null
  for (const def of candidates) {
    const root = serverRoot(def, file, roots)
    const found = servers.resolveServer(def, { root, sessionRoot: sessionRoot || root })
    if (found) return { def, root, exe: found.path }
  }
  throw notInstalledError(file, candidates)
}

// ---------------------------------------------------------------------------------------
// Opérations

function supports(inst, operation) {
  const info = OPERATION_INFO[operation]
  const cap = inst.capabilities[info.cap]
  return (cap !== undefined && cap !== null && cap !== false) || inst.registrations.has(info.method)
}

function unsupportedError(inst, operation) {
  const alt = {
    goToDefinition: 'Use Grep to find the definition instead.',
    findReferences: 'Use Grep to find the references instead.',
    hover: 'Use goToDefinition and Read the definition instead.',
    documentSymbol: 'Use Grep or Read to outline the file instead.',
    workspaceSymbol: 'Use Grep to search for the name instead.',
    goToImplementation: 'Use findReferences or Grep instead.',
  }[operation] || 'Use findReferences on the function name instead.'
  return new LspError(`The language server ${inst.def.name} does not support ${OPERATION_INFO[operation].label}. ${alt}`, { code: 'unsupported' })
}

async function request(inst, method, params, signal) {
  for (let attempt = 0; ; attempt++) {
    try {
      return await inst.client.request(method, params, { timeoutMs: OPTIONS.requestTimeoutMs, signal })
    } catch (err) {
      if (err instanceof LspError && err.code === 'exited') throw crashError(inst, method)
      const retryable = err instanceof LspError && [ERRORS.ContentModified, ERRORS.ServerCancelled, ERRORS.ServerNotInitialized].includes(err.code)
      if (retryable && attempt < 2) {
        await delay(300 * (attempt + 1), signal)
        continue
      }
      if (err instanceof LspError && err.code === 'timeout') {
        throw new LspError(`${err.message} It may still be loading the project: retry in a few seconds, or use Grep instead.`, { code: 'timeout', method })
      }
      if (err instanceof LspError && Number.isInteger(err.code)) {
        throw new LspError(`The language server ${inst.def.name} returned an error for ${method}: ${err.message}`, { code: err.code, method })
      }
      throw err
    }
  }
}

function isEmpty(result) {
  if (result == null) return true
  if (Array.isArray(result)) return result.length === 0
  if (typeof result === 'object' && 'contents' in result) {
    const c = result.contents
    return c == null || (typeof c === 'string' && !c.trim()) || (Array.isArray(c) && !c.length) || (typeof c === 'object' && !Array.isArray(c) && typeof c.value === 'string' && !c.value.trim())
  }
  return false
}

/**
 * Attend que le serveur ait fini de charger le projet (borné).
 * @returns {Promise<{ sawBusy: boolean, idle: boolean }>} sawBusy = un travail en cours a été observé
 */
async function waitUntilIdle(inst, { signal, onProgress, budgetMs }) {
  const deadline = Date.now() + budgetMs
  let sawBusy = isBusy(inst)
  // Juste après le démarrage, le serveur n'a pas toujours encore annoncé son travail.
  if (!sawBusy && Date.now() - inst.startedAt < OPTIONS.startupGraceMs) {
    sawBusy = await pollUntil(() => isBusy(inst), Math.min(1500, budgetMs), signal)
  }
  if (!sawBusy) return { sawBusy: false, idle: true }
  if (onProgress) {
    try { onProgress(`Waiting for ${inst.def.name} to finish loading the project…`) } catch { /* facultatif */ }
  }
  const idle = await pollUntil(() => !isBusy(inst) || !inst.alive, deadline - Date.now(), signal)
  return { sawBusy, idle }
}

/** Position demandée (1-based, en caractères) → position du serveur, avec recalage sur un identifiant. */
/**
 * Position demandée (1-based, en caractères) → position effective : début de l'identifiant
 * visé (ou juste avant la position, comme le curseur d'un éditeur), sinon l'identifiant le
 * plus proche sur la ligne ; avec `query`, l'occurrence de ce nom la plus proche (même
 * ligne, puis jusqu'à 3 lignes autour). `adjusted` décrit un recalage vers un AUTRE symbole.
 */
function resolvePosition(doc, { line, character, query, operation }) {
  const lines = proto.splitLines(doc.text)
  const n = lines.length
  line = Number.isInteger(line) && line >= 1 ? line : 1
  if (line > n) {
    throw new LspError(`Line ${line} is past the end of ${doc.path} (${n} line${n === 1 ? '' : 's'}). Check the position with Read: line and character are 1-based.`, { code: 'position' })
  }
  character = Number.isInteger(character) && character >= 1 ? character : 1
  const requestedText = lines[line - 1]
  const requestedIndex = proto.columnToIndex(requestedText, character)
  const requestedWord = proto.wordAt(requestedText, requestedIndex) || (requestedIndex > 0 ? proto.wordAt(requestedText, requestedIndex - 1) : null)
  let lineIndex = line - 1
  let index = null
  let reason = null
  const name = typeof query === 'string' ? query.trim() : ''
  if (name && operation !== 'workspaceSymbol') {
    for (const delta of [0, -1, 1, -2, 2, -3, 3]) {
      const li = lineIndex + delta
      if (li < 0 || li >= n) continue
      const hits = proto.findWord(lines[li], name)
      if (!hits.length) continue
      lineIndex = li
      index = hits.reduce((a, b) => (Math.abs(b - requestedIndex) < Math.abs(a - requestedIndex) ? b : a))
      reason = 'query'
      break
    }
    if (index === null) reason = 'query-missing'
  }
  if (index === null) {
    index = requestedWord ? requestedWord.start : proto.snapToWord(requestedText, requestedIndex)
    if (!requestedWord && !reason) reason = 'snap'
  }
  const lineText = lines[lineIndex]
  const word = proto.wordAt(lineText, index)
  const column = proto.indexToColumn(lineText, index)
  const sameWord = Boolean(requestedWord && word && lineIndex === line - 1 && word.start === requestedWord.start)
  let adjusted = null
  if (reason === 'query-missing') adjusted = { reason, name }
  else if (!sameWord && (lineIndex + 1 !== line || column !== character)) {
    adjusted = { reason, ...(name ? { name } : {}), from: { line, character }, to: { line: lineIndex + 1, character: column } }
  }
  return {
    line: lineIndex + 1,
    character: column,
    symbol: word ? word.text : null,
    lineText,
    server: { line: lineIndex, character: index },
    adjusted,
  }
}

function toServerPosition(inst, pos) {
  if (inst.encoding === 'utf-16') return pos.server
  return { line: pos.server.line, character: proto.toServerCharacter(pos.lineText, pos.character, inst.encoding) }
}

/** Location | Location[] | LocationLink[] → [{ uri, range }] */
function rawLocations(result) {
  const arr = result == null ? [] : Array.isArray(result) ? result : [result]
  const out = []
  for (const l of arr) {
    if (!l || typeof l !== 'object') continue
    if (typeof l.targetUri === 'string') out.push({ uri: l.targetUri, range: l.targetSelectionRange || l.targetRange })
    else if (typeof l.uri === 'string') out.push({ uri: l.uri, range: l.range })
  }
  return out.filter((l) => l.range && l.range.start)
}

function makePoint(inst, lines) {
  return (uri, position) => {
    const file = proto.uriToPath(uri)
    const line = (position?.line ?? 0) + 1
    if (!file) return { path: String(uri), line, character: (position?.character ?? 0) + 1, preview: '' }
    const all = lines(file)
    const text = all ? all[line - 1] ?? '' : ''
    const character = all ? proto.fromServerCharacter(text, position?.character ?? 0, inst.encoding) : (position?.character ?? 0) + 1
    return { path: file, line, character, preview: text.trim().slice(0, 200) }
  }
}

function dedupe(points) {
  const seen = new Set()
  return points.filter((p) => {
    const k = `${proto.pathKey(p.path)}:${p.line}:${p.character}`
    if (seen.has(k)) return false
    seen.add(k)
    return true
  })
}

function sortPoints(points) {
  return points.slice().sort((a, b) => (proto.pathKey(a.path) < proto.pathKey(b.path) ? -1 : proto.pathKey(a.path) > proto.pathKey(b.path) ? 1 : a.line - b.line || a.character - b.character))
}

function flattenDocumentSymbols(result, file, point) {
  const out = []
  const list = Array.isArray(result) ? result : []
  const walk = (items, depth, container) => {
    for (const s of items) {
      if (!s || typeof s.name !== 'string') continue
      const kind = proto.symbolKindName(s.kind)
      if (s.location && typeof s.location.uri === 'string') {
        const p = s.location.range ? point(s.location.uri, s.location.range.start) : { path: proto.uriToPath(s.location.uri) || file, line: null, character: null }
        out.push({ name: s.name, kind, detail: '', path: p.path, line: p.line, character: p.character, container: s.containerName || undefined, depth: 0 })
        continue
      }
      const start = (s.selectionRange || s.range)?.start
      const p = start ? point(proto.pathToUri(file), start) : { path: file, line: null, character: null }
      out.push({ name: s.name, kind, detail: typeof s.detail === 'string' ? s.detail : '', path: file, line: p.line, character: p.character, container, depth })
      if (Array.isArray(s.children) && s.children.length) walk(s.children, depth + 1, s.name)
    }
  }
  walk(list, 0, undefined)
  // SymbolInformation (liste plate) : ordre du fichier.
  if (list.length && list[0] && list[0].location) out.sort((a, b) => (a.line ?? 0) - (b.line ?? 0) || (a.character ?? 0) - (b.character ?? 0))
  return out
}

function workspaceSymbols(result, point, query) {
  const list = Array.isArray(result) ? result : []
  const out = []
  for (const s of list) {
    if (!s || typeof s.name !== 'string' || !s.location || typeof s.location.uri !== 'string') continue
    const p = s.location.range ? point(s.location.uri, s.location.range.start) : { path: proto.uriToPath(s.location.uri) || s.location.uri, line: null, character: null, preview: '' }
    out.push({ name: s.name, kind: proto.symbolKindName(s.kind), path: p.path, line: p.line, character: p.character, container: s.containerName || undefined, preview: p.preview || '' })
  }
  // Correspondance exacte d'abord, puis début du nom, puis le reste (ordre du serveur conservé).
  const q = String(query || '').toLowerCase()
  const rank = (s) => {
    const n = s.name.toLowerCase()
    return n === q ? 0 : n.startsWith(q) ? 1 : n.includes(q) ? 2 : 3
  }
  return out.map((s, i) => ({ s, i, r: rank(s) })).sort((a, b) => a.r - b.r || a.i - b.i).map((x) => x.s)
}

function callItem(item, point) {
  const p = point(item.uri, (item.selectionRange || item.range).start)
  return { name: item.name, kind: proto.symbolKindName(item.kind), detail: typeof item.detail === 'string' ? item.detail : '', path: p.path, line: p.line, character: p.character, preview: p.preview }
}

/**
 * Exécute une opération LSP.
 * @param {{ operation: string, file: string, line?: number, character?: number, query?: string,
 *           roots?: string[], settings?: object, signal?: AbortSignal, onProgress?: (text) => void }} opts
 *   roots = racines de travail (ctx.root puis ctx.dirs) : bornent la recherche de la racine du serveur
 * @returns {Promise<object>} résultat normalisé (voir tools/lsp.js)
 */
async function run({ operation, file, line, character, query, roots = [], settings = {}, signal, onProgress } = {}) {
  if (!OPERATIONS.includes(operation)) throw new LspError(`Unknown operation "${operation}". Use one of: ${OPERATIONS.join(', ')}.`)
  const { text, mtimeMs, size } = readFileText(file)
  const rootList = roots.filter((r) => typeof r === 'string' && r)
  const { def, root, exe } = pickServer(file, { settings, roots: rootList })
  const inst = await acquire(def, root, exe, { signal })
  touch(inst)
  const key = proto.pathKey(file)
  refreshDocs(inst, key)
  const { doc } = syncDoc(inst, file, text, { mtimeMs, size })
  if (!supports(inst, operation)) throw unsupportedError(inst, operation)

  const needsPosition = !['documentSymbol', 'workspaceSymbol'].includes(operation) || (operation === 'workspaceSymbol' && !(typeof query === 'string' && query.trim()))
  const pos = needsPosition ? resolvePosition(doc, { line, character, query, operation }) : null
  const base = {
    operation, server: def.name, root, file,
    line: pos ? pos.line : line || null,
    character: pos ? pos.character : character || null,
    symbol: pos ? pos.symbol : null,
    adjusted: pos ? pos.adjusted : null,
  }
  const textDocument = { uri: doc.uri }
  const lines = lineSource(inst)
  const point = makePoint(inst, lines)

  let wsQuery = null
  if (operation === 'workspaceSymbol') {
    wsQuery = typeof query === 'string' && query.trim() ? query.trim() : pos && pos.symbol
    if (!wsQuery) throw new LspError('workspaceSymbol needs query: the name (or part of the name) of the symbol to search for, e.g. query: "UserService".', { code: 'query' })
    base.query = wsQuery
  }

  const send = async () => {
    switch (operation) {
      case 'goToDefinition':
      case 'goToImplementation':
      case 'findReferences': {
        const params = { textDocument, position: toServerPosition(inst, pos) }
        if (operation === 'findReferences') params.context = { includeDeclaration: true }
        return request(inst, OPERATION_INFO[operation].method, params, signal)
      }
      case 'hover':
        return request(inst, 'textDocument/hover', { textDocument, position: toServerPosition(inst, pos) }, signal)
      case 'documentSymbol':
        return request(inst, 'textDocument/documentSymbol', { textDocument }, signal)
      case 'workspaceSymbol':
        return request(inst, 'workspace/symbol', { query: wsQuery }, signal)
      default: {
        const items = await request(inst, 'textDocument/prepareCallHierarchy', { textDocument, position: toServerPosition(inst, pos) }, signal)
        if (operation === 'prepareCallHierarchy' || !Array.isArray(items) || !items.length) return { items: Array.isArray(items) ? items : [] }
        const method = operation === 'incomingCalls' ? 'callHierarchy/incomingCalls' : 'callHierarchy/outgoingCalls'
        const calls = await request(inst, method, { item: items[0] }, signal)
        return { items, calls: Array.isArray(calls) ? calls : [] }
      }
    }
  }
  const emptyOf = (r) => (r && typeof r === 'object' && Array.isArray(r.items) && !('contents' in r)
    ? (operation === 'prepareCallHierarchy' ? r.items.length === 0 : !r.calls || r.calls.length === 0)
    : isEmpty(r))

  let raw = await send()
  if (emptyOf(raw)) {
    // Résultat vide pendant le chargement du projet : on attend la fin (bornée) et on redemande.
    const fresh = Date.now() - inst.startedAt < OPTIONS.startupGraceMs
    const waited = await waitUntilIdle(inst, { signal, onProgress, budgetMs: fresh ? OPTIONS.firstIndexWaitMs : OPTIONS.indexWaitMs })
    if (waited.sawBusy && inst.alive) raw = await send()
  }
  base.busy = isBusy(inst)
  if (base.busy && inst.statusMessage) base.status = inst.statusMessage

  switch (operation) {
    case 'goToDefinition':
    case 'goToImplementation':
    case 'findReferences': {
      let points = dedupe(rawLocations(raw).map((l) => point(l.uri, l.range.start)))
      if (operation === 'findReferences') points = sortPoints(points)
      return { ...base, kind: 'locations', locations: points, total: points.length }
    }
    case 'hover': {
      const textOut = raw && typeof raw === 'object' ? proto.hoverText(raw.contents) : ''
      return { ...base, kind: 'hover', hover: textOut, total: textOut ? 1 : 0 }
    }
    case 'documentSymbol': {
      const symbols = flattenDocumentSymbols(raw, file, point)
      return { ...base, kind: 'symbols', symbols, total: symbols.length }
    }
    case 'workspaceSymbol': {
      const symbols = workspaceSymbols(raw, point, wsQuery)
      return { ...base, kind: 'symbols', symbols, total: symbols.length }
    }
    default: {
      const items = (raw.items || []).filter((i) => i && i.uri && (i.selectionRange || i.range)).map((i) => callItem(i, point))
      if (operation === 'prepareCallHierarchy') return { ...base, kind: 'items', items, total: items.length }
      const target = items[0] || null
      const source = raw.items && raw.items[0]
      const calls = []
      for (const c of raw.calls || []) {
        const other = operation === 'incomingCalls' ? c && c.from : c && c.to
        if (!other || !other.uri || !(other.selectionRange || other.range)) continue
        const it = callItem(other, point)
        const siteUri = operation === 'incomingCalls' ? other.uri : source.uri
        const sites = (Array.isArray(c.fromRanges) ? c.fromRanges : []).filter((r) => r && r.start).map((r) => point(siteUri, r.start))
        calls.push({ ...it, direction: operation === 'incomingCalls' ? 'incoming' : 'outgoing', sites })
      }
      return { ...base, kind: 'calls', target, calls, total: calls.length }
    }
  }
}

// ---------------------------------------------------------------------------------------
// Diagnostics après une écriture (diagnostics.js)

/** Instance DÉJÀ démarrée qui gère ce fichier (racine la plus profonde, puis la plus récente). */
function runningInstanceFor(file) {
  const ext = extOf(file)
  let best = null
  for (const inst of instances.values()) {
    if (!inst.alive || !inst.def.extensions.includes(ext) || !isInside(file, inst.root)) continue
    if (!best || inst.root.length > best.root.length || (inst.root.length === best.root.length && inst.lastUsed > best.lastUsed)) best = inst
  }
  return best
}

function isFresh(pub, doc) {
  return Boolean(pub) && pub.seq > doc.changeSeq && (pub.version == null || pub.version >= doc.version)
}

/** Attend une publication de diagnostics pour la version courante du document, puis les suivantes un court instant. */
function waitForPublish(inst, doc, deadline, signal) {
  return new Promise((resolve) => {
    let settleTimer = null
    let deadTimer = null
    let latest = isFresh(inst.diagnostics.get(doc.key), doc) ? inst.diagnostics.get(doc.key) : null
    const finish = (value) => {
      clearTimeout(settleTimer)
      clearTimeout(deadTimer)
      inst.events.off('diagnostics', onPub)
      inst.events.off('crashed', onDead)
      inst.events.off('stopped', onDead)
      if (signal) signal.removeEventListener('abort', onDead)
      resolve(value)
    }
    const onDead = () => finish(null)
    const settle = () => {
      clearTimeout(settleTimer)
      const left = deadline - Date.now()
      settleTimer = setTimeout(() => finish(latest), Math.max(0, Math.min(OPTIONS.diagnosticsSettleMs, left)))
    }
    const onPub = (key) => {
      if (key !== doc.key) return
      const pub = inst.diagnostics.get(key)
      if (!isFresh(pub, doc)) return
      latest = pub
      settle()
    }
    inst.events.on('diagnostics', onPub)
    inst.events.once('crashed', onDead)
    inst.events.once('stopped', onDead)
    if (signal) signal.addEventListener('abort', onDead, { once: true })
    deadTimer = setTimeout(() => finish(latest), Math.max(0, deadline - Date.now()))
    if (latest) settle()
  })
}

function errorItems(items) {
  return (Array.isArray(items) ? items : []).filter((d) => d && d.severity === 1 && d.range && d.range.start && typeof d.message === 'string' && d.message.trim())
}

function diagCode(d) {
  const c = d.code && typeof d.code === 'object' ? d.code.value : d.code
  return c === undefined || c === null || c === '' ? null : String(c)
}

function cleanMessage(message) {
  const lines = String(message).replace(/\r/g, '').split('\n').map((l) => l.trimEnd()).filter((l) => l.trim())
  const text = lines.slice(0, 4).join(' ').replace(/\s+/g, ' ').trim()
  return text.length > 400 ? `${text.slice(0, 399)}…` : text
}

/**
 * Diagnostics d'erreur d'un serveur de langage DÉJÀ démarré pour un fichier qui vient d'être
 * écrit : synchronise le document, attend la publication (borné), ignore un serveur encore
 * en chargement. Ne démarre jamais de serveur, ne lève jamais.
 * @param {{ path: string, text: string, timeoutMs?: number, signal?: AbortSignal }} opts
 * @returns {Promise<null | { server: string, total: number,
 *   errors: Array<{ line, column, message, code, source, lineText, preexisting }> }>}
 */
async function diagnosticsAfterWrite({ path: file, text, timeoutMs = OPTIONS.diagnosticsWaitMs, signal } = {}) {
  try {
    if (typeof file !== 'string' || typeof text !== 'string' || !(timeoutMs > 0) || (signal && signal.aborted)) return null
    const inst = runningInstanceFor(file)
    if (!inst) return null
    const deadline = Date.now() + Math.min(timeoutMs, OPTIONS.diagnosticsWaitMs)
    const key = proto.pathKey(file)
    const prevDoc = inst.docs.get(key)
    const prevText = prevDoc ? prevDoc.text : null
    const prevPub = inst.diagnostics.get(key)
    const prevErrors = prevDoc && isFresh(prevPub, prevDoc) ? errorItems(prevPub.items) : null
    const prevLines = prevText !== null ? proto.splitLines(prevText) : null
    let meta = {}
    try {
      const st = fs.statSync(file)
      meta = { mtimeMs: st.mtimeMs, size: st.size }
    } catch { /* fichier déjà déplacé : la synchronisation suffit */ }
    const { doc } = syncDoc(inst, file, text, meta)
    touch(inst)
    let pub = await waitForPublish(inst, doc, deadline, signal)
    if (!pub || !inst.alive) return null
    if (isBusy(inst)) {
      // Projet encore en chargement : erreurs incomplètes ou fausses (imports non résolus).
      const idle = await pollUntil(() => !isBusy(inst), deadline - Date.now(), signal).catch(() => false)
      if (!idle) return null
      pub = isFresh(inst.diagnostics.get(key), doc) ? inst.diagnostics.get(key) : pub
    }
    const lines = proto.splitLines(text)
    const errors = errorItems(pub.items).filter((d) => d.range.start.line < lines.length)
    if (!errors.length) return { server: inst.def.name, total: 0, errors: [] }
    const prevKeys = new Set((prevErrors || []).map((d) => `${cleanMessage(d.message)}\u0000${(prevLines[d.range.start.line] || '').trim()}`))
    const out = errors
      .slice()
      .sort((a, b) => a.range.start.line - b.range.start.line || a.range.start.character - b.range.start.character)
      .map((d) => {
        const lineText = lines[d.range.start.line] || ''
        const message = cleanMessage(d.message)
        return {
          line: d.range.start.line + 1,
          column: proto.fromServerCharacter(lineText, d.range.start.character, inst.encoding),
          message,
          code: diagCode(d),
          source: typeof d.source === 'string' && d.source.trim() ? d.source.trim() : inst.def.name,
          lineText: lineText.slice(0, 500),
          preexisting: prevKeys.has(`${message}\u0000${lineText.trim()}`),
        }
      })
    return { server: inst.def.name, total: out.length, errors: out }
  } catch {
    return null
  }
}

// ---------------------------------------------------------------------------------------
// État, réglages, tests

/** Serveurs connus (route GET /servers) : disponibilité pour `root` et état. */
function listServers({ settings = {}, root = null } = {}) {
  const running = new Set([...instances.values()].filter((i) => i.alive).map((i) => i.def.name.toLowerCase()))
  const quote = (a) => (/[\s"]/.test(a) ? `"${a.replace(/"/g, '\\"')}"` : a)
  return servers.catalog(settings).map((def) => {
    const found = servers.resolveServer(def, { root, sessionRoot: root })
    return {
      name: def.name,
      extensions: def.extensions.slice(),
      command: [def.command, ...(def.args || [])].map(quote).join(' '),
      available: Boolean(found),
      ...(found ? { path: found.path } : {}),
      source: def.source === 'user' ? 'user' : 'builtin',
      running: running.has(def.name.toLowerCase()),
      ...(def.install ? { install: def.install } : {}),
    }
  })
}

/** Au moins un serveur installé (outil LSP activé) ? */
function isAvailable({ settings = {}, root = null } = {}) {
  return servers.catalog(settings).some((def) => servers.resolveServer(def, { root, sessionRoot: root }))
}

/** Serveurs en marche (tests, diagnostic). */
function runningServers() {
  return [...instances.values()].map((i) => ({
    name: i.def.name, root: i.root, state: i.state, pid: i.client ? i.client.pid : null, via: i.plan ? i.plan.via : null,
    openDocuments: i.docs.size, busy: isBusy(i), startedAt: i.startedAt, lastUsed: i.lastUsed,
  }))
}

/** Instance d'un serveur (tests : requêtes propres au faux serveur). */
function getInstance(name, root = null) {
  for (const inst of instances.values()) {
    if (inst.def.name.toLowerCase() !== String(name).toLowerCase()) continue
    if (root && !samePath(inst.root, root)) continue
    return inst
  }
  return null
}

/** Arrête tous les serveurs (shutdown, exit, arbre de processus). */
async function stopAll() {
  await Promise.all([...instances.values()].map((i) => stopInstance(i).catch(() => {})))
}

/** Pour les tests : délais et limites (clés de DEFAULT_OPTIONS) ; sans argument, rétablit les valeurs par défaut. */
function setOptions(patch) {
  OPTIONS = patch ? { ...OPTIONS, ...patch } : { ...DEFAULT_OPTIONS }
  if (!patch) crashes.clear()
  return { ...OPTIONS }
}

function getOptions() {
  return { ...OPTIONS }
}

module.exports = {
  OPERATIONS,
  run,
  diagnosticsAfterWrite,
  listServers,
  isAvailable,
  runningServers,
  getInstance,
  stopAll,
  setOptions,
  getOptions,
  // Catalogue (tests, autres modules).
  registerServer: servers.registerServer,
  unregisterServer: servers.unregisterServer,
  resetRegisteredServers: servers.resetRegisteredServers,
  setSearchPath: servers.setSearchPath,
  clearDetectionCache: servers.clearCache,
  // Exposés pour les tests.
  _internal: { serverRoot, resolvePosition, isBusy, instances, crashes, decodeBuffer, LspError, isWin },
}
