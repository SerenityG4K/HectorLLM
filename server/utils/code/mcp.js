'use strict'

// Serveurs MCP de Hector Code : configuration, pool de connexions, état et commande /mcp.
//
// Sources :
//   - serveurs utilisateur : settings.code.mcpServers (stdio ou http), disponibles partout ;
//   - serveurs du projet : <racine>/.mcp.json au format de Claude Code, lancés seulement
//     après approbation de l'utilisateur (settings.code.mcpProjectServers[racine][nom]) ;
//   - connecteurs : settings.connectors (Réglages › Connecteurs, utils/connectors), partagés
//     avec le chat ; source « connector », une connexion commune à toutes les racines,
//     OAuth au besoin (utils/connectors/oauth.js).
//
// Pool : une connexion par (source, nom, empreinte de la configuration résolue), partagée
// entre les sessions ; les serveurs stdio et ceux d'un projet sont propres à la racine du
// projet (dossier de lancement, racines MCP « roots »). Connexion paresseuse (premier
// loadDynamicTools d'un tour), listes d'outils et de ressources en cache rafraîchies sur
// notification list_changed, reconnexion au tour suivant après un échec, fermeture après
// 30 min sans usage et à la sortie du processus (arbre de processus tué pour stdio).
// Les en-têtes et variables d'environnement ne quittent jamais ce module (ni journal, ni
// API) : la vue publique montre la commande ou l'adresse telles qu'écrites, sans secret.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const crypto = require('node:crypto')
const { execFile, spawnSync } = require('node:child_process')
const { pathToFileURL } = require('node:url')
const { isWin, normalizeInputPath, samePath } = require('./paths')

const NAME_RE = /^[A-Za-z0-9_-]{1,64}$/
const MAX_SERVERS = 50
const MAX_TOOLS = 500
const MAX_RESOURCES = 1000
const MAX_PAGES = 50
const STDERR_MAX = 16 * 1024
const CLIENT_INFO = { name: 'hector-code', version: (() => { try { return require('../../package.json').version || '0.1.0' } catch { return '0.1.0' } })() }

// Durée maximale d'un appel d'outil MCP : très longue par défaut (une génération de vidéo,
// un rendu, une compilation durent souvent bien plus qu'une minute) ; l'arrêt du tour
// (Stop) annule l'appel à tout moment. MCP_TOOL_TIMEOUT (ms), la variable de Claude Code,
// fixe une autre limite.
const MAX_TIMER_MS = 2 ** 31 - 1 // au-delà, setTimeout se déclenche aussitôt
const DEFAULT_TOOL_TIMEOUT_MS = 100_000_000 // ≈ 28 h
function toolTimeoutMs(env = process.env) {
  const v = Number(env.MCP_TOOL_TIMEOUT)
  return Number.isFinite(v) && v > 0 ? Math.min(Math.round(v), MAX_TIMER_MS) : DEFAULT_TOOL_TIMEOUT_MS
}

// Délais (modifiables par les tests via configure()).
const timings = {
  waitMs: 10000, // attente des connexions au début d'un tour (elles continuent ensuite en arrière-plan)
  retryWaitMs: 2000, // attente d'une nouvelle tentative après un échec (un serveur muet ne ralentit pas chaque tour)
  connectTimeoutMs: 30000, // poignée de main complète (npx peut télécharger le paquet au premier lancement)
  listTimeoutMs: 15000,
  callTimeoutMs: toolTimeoutMs(), // relancé à chaque notification de progression
  callMaxTotalMs: null, // pas de plafond total (null) : seuls callTimeoutMs et Stop arrêtent un appel
  httpTimeoutMs: 0, // attente des en-têtes et silence du corps d'une requête HTTP (0 = aucune limite)
  readTimeoutMs: 30000,
  idleMs: 30 * 60 * 1000,
  sweepMs: 60 * 1000,
  gracefulMs: 1000, // fin de stdin → arrêt propre, avant de tuer l'arbre
  refreshDebounceMs: 150,
}

// Variables du serveur HectorLLM qui ne doivent pas fuir dans les serveurs lancés (même
// liste que les commandes shell : port, dossier de données, Electron).
const PRIVATE_ENV = /^(PORT|HECTOR_PORT|HECTOR_DEV|HECTOR_DATA_DIR|ELECTRON_RUN_AS_NODE|ELECTRON_NO_ATTACH_CONSOLE|__HECTOR_\w*)$/i

let connectorsModule = null
function connectors() {
  if (!connectorsModule) connectorsModule = require('../connectors')
  return connectorsModule
}

let sdk = null
function loadSdk() {
  if (sdk) return sdk
  sdk = {
    Client: require('@modelcontextprotocol/sdk/client/index.js').Client,
    StdioClientTransport: require('@modelcontextprotocol/sdk/client/stdio.js').StdioClientTransport,
    StreamableHTTPClientTransport: require('@modelcontextprotocol/sdk/client/streamableHttp.js').StreamableHTTPClientTransport,
    SSEClientTransport: require('@modelcontextprotocol/sdk/client/sse.js').SSEClientTransport,
    types: require('@modelcontextprotocol/sdk/types.js'),
    UnauthorizedError: require('@modelcontextprotocol/sdk/client/auth.js').UnauthorizedError,
  }
  return sdk
}

const isPlainObject = (v) => !!v && typeof v === 'object' && !Array.isArray(v)

// ---------------------------------------------------------------------------
// Configuration

/** Nom de serveur utilisable dans un nom d'outil (« mon.serveur » → « mon_serveur »). */
function sanitizeName(name) {
  return String(name ?? '').replace(/[^A-Za-z0-9_-]/g, '_').slice(0, 64)
}

const VAR_RE = /\$\{([A-Za-z_][A-Za-z0-9_]*)(?::-([^}]*))?\}/g

/**
 * Expansion façon Claude Code : ${VAR} et ${VAR:-défaut}. Les variables absentes sans
 * défaut sont ajoutées à `missing` (le serveur n'est alors pas lancé).
 */
function expandVars(value, missing = [], env = process.env) {
  if (typeof value !== 'string') return value
  return value.replace(VAR_RE, (_m, name, def) => {
    const v = env[name]
    if (v !== undefined) return v
    if (def !== undefined) return def
    if (!missing.includes(name)) missing.push(name)
    return ''
  })
}

/** Découpe une ligne de commande (guillemets simples ou doubles ; antislashs littéraux). */
function splitCommandLine(line) {
  const out = []
  let cur = ''
  let quote = null
  let has = false
  for (const ch of String(line)) {
    if (quote) {
      if (ch === quote) quote = null
      else cur += ch
    } else if (ch === '"' || ch === "'") {
      quote = ch
      has = true
    } else if (/\s/.test(ch)) {
      if (cur || has) out.push(cur)
      cur = ''
      has = false
    } else {
      cur += ch
    }
  }
  if (cur || has) out.push(cur)
  return out
}

function quoteArg(a) {
  const s = String(a)
  return s === '' || /[\s"]/.test(s) ? `"${s.replace(/"/g, '\\"')}"` : s
}

/** Ligne de commande affichable (telle qu'écrite dans la configuration, sans expansion). */
function commandLine(command, args) {
  return [String(command || ''), ...(Array.isArray(args) ? args : [])].map((a, i) => (i === 0 && !/[\s"]/.test(a) ? a : quoteArg(a))).join(' ').trim()
}

const SECRET_PARAM = /(key|token|secret|pass|auth|sig|session|code|credential)/i

/** Adresse affichable : identifiants retirés, valeurs des paramètres sensibles masquées. */
function redactUrl(raw) {
  const s = String(raw || '')
  try {
    const u = new URL(s)
    if (u.username || u.password) { u.username = u.username ? '…' : ''; u.password = '' }
    for (const [k] of [...u.searchParams]) if (SECRET_PARAM.test(k)) u.searchParams.set(k, '…')
    return u.toString()
  } catch {
    return s.replace(/\/\/[^/@]*@/, '//…@')
  }
}

/** Fichier .mcp.json d'un projet : { servers: [{ name, rawName, def }], error } (jamais d'exception). */
function readProjectConfig(root) {
  if (!root) return { servers: [], error: null, exists: false }
  const file = path.join(root, '.mcp.json')
  let text
  try { text = fs.readFileSync(file, 'utf8') } catch (err) {
    return err.code === 'ENOENT' || err.code === 'ENOTDIR' ? { servers: [], error: null, exists: false } : { servers: [], error: `.mcp.json illisible : ${err.message}`, exists: true }
  }
  let data
  try { data = JSON.parse(text.replace(/^\uFEFF/, '')) } catch (err) {
    return { servers: [], error: `.mcp.json n’est pas un JSON valide : ${err.message}`, exists: true }
  }
  const map = isPlainObject(data?.mcpServers) ? data.mcpServers : null
  if (!map) return { servers: [], error: isPlainObject(data) && data.mcpServers === undefined ? null : '.mcp.json : la clé « mcpServers » doit être un objet.', exists: true }
  const servers = []
  const seen = new Set()
  for (const [rawName, def] of Object.entries(map).slice(0, MAX_SERVERS)) {
    const name = sanitizeName(rawName)
    if (!name || seen.has(name.toLowerCase())) continue
    seen.add(name.toLowerCase())
    servers.push({ name, rawName, def })
  }
  return { servers, error: null, exists: true }
}

function stringList(v) {
  return Array.isArray(v) ? v.filter((x) => x !== null && x !== undefined).map(String) : []
}

function stringMap(v) {
  const out = {}
  if (!isPlainObject(v)) return out
  for (const [k, x] of Object.entries(v)) if (x !== null && x !== undefined && typeof k === 'string' && k) out[k] = String(x)
  return out
}

function normalizeType(type, def) {
  const t = String(type || '').toLowerCase().replace(/[^a-z]/g, '')
  if (t === 'stdio') return 'stdio'
  if (t === 'http' || t === 'streamablehttp') return 'http'
  if (t === 'sse') return 'sse'
  if (!t) return typeof def?.command === 'string' ? 'stdio' : typeof def?.url === 'string' ? 'http' : null
  return null
}

/**
 * Résout une définition (utilisateur ou projet) : { type, raw, config, configError }.
 * `config` contient les valeurs expansées (secrets compris) ; `raw` la forme écrite.
 */
function resolveDefinition(def, { root }) {
  const type = normalizeType(def?.type, def)
  if (!isPlainObject(def) || !type) {
    return { type: type || 'stdio', raw: {}, config: null, configError: 'Définition invalide : « command » (stdio) ou « url » (http, sse) attendu.' }
  }
  const missing = []
  if (type === 'stdio') {
    const raw = { command: typeof def.command === 'string' ? def.command : '', args: stringList(def.args), cwd: typeof def.cwd === 'string' ? def.cwd : '' }
    if (!raw.command.trim()) return { type, raw, config: null, configError: 'Commande manquante.' }
    let command = expandVars(raw.command.trim(), missing)
    let args = raw.args.map((a) => expandVars(a, missing))
    // Ligne complète saisie dans « command » (« npx -y paquet ») : découpée.
    if (!args.length && /\s/.test(command) && !fs.existsSync(command)) {
      const parts = splitCommandLine(command)
      if (parts.length > 1) { command = parts[0]; args = parts.slice(1) }
    }
    const env = {}
    for (const [k, v] of Object.entries(stringMap(def.env))) env[k] = expandVars(v, missing)
    let cwd = root || os.homedir()
    if (raw.cwd.trim()) {
      try { cwd = normalizeInputPath(expandVars(raw.cwd, missing), { cwd: root || os.homedir() }) } catch { return { type, raw, config: null, configError: `Dossier de lancement invalide : ${raw.cwd}` } }
    }
    if (missing.length) return { type, raw, config: null, configError: `Variable${missing.length > 1 ? 's' : ''} d’environnement non définie${missing.length > 1 ? 's' : ''} : ${missing.join(', ')} (utilisez \${VAR:-valeur} pour une valeur par défaut).` }
    return { type, raw, config: { command, args, env, cwd }, configError: null }
  }
  const raw = { url: typeof def.url === 'string' ? def.url : '' }
  const url = expandVars(raw.url.trim(), missing)
  const headers = {}
  for (const [k, v] of Object.entries(stringMap(def.headers))) headers[k] = expandVars(v, missing)
  if (missing.length) return { type, raw, config: null, configError: `Variable${missing.length > 1 ? 's' : ''} d’environnement non définie${missing.length > 1 ? 's' : ''} : ${missing.join(', ')} (utilisez \${VAR:-valeur} pour une valeur par défaut).` }
  let parsed = null
  try { parsed = new URL(url) } catch { parsed = null }
  if (!parsed || !['http:', 'https:'].includes(parsed.protocol)) return { type, raw, config: null, configError: `Adresse invalide (http ou https attendu) : ${redactUrl(raw.url)}` }
  return { type, raw, config: { url: parsed.toString(), headers }, configError: null }
}

function projectDecision(settings, root, name) {
  const all = settings?.code?.mcpProjectServers
  if (!root || !isPlainObject(all)) return 'pending'
  const key = Object.keys(all).find((k) => { try { return samePath(k, root) } catch { return false } })
  const d = key && isPlainObject(all[key]) ? all[key][name] : undefined
  return d === 'approved' || d === 'denied' ? d : 'pending'
}

function normalizeRoot(root) {
  if (!root || typeof root !== 'string') return null
  try { return normalizeInputPath(root) } catch { return null }
}

/**
 * Serveurs déclarés pour un projet (sans connexion).
 * @returns {{ specs: object[], projectError: string|null }}
 *   spec = { name, source, type, raw, config, configError, enabled, approval?, shadowed?, root }
 */
function resolveServers({ settings = {}, root = null } = {}) {
  const projectRoot = normalizeRoot(root)
  const specs = []
  const userNames = new Set()
  const list = Array.isArray(settings?.code?.mcpServers) ? settings.code.mcpServers : []
  for (const s of list.slice(0, MAX_SERVERS)) {
    if (!isPlainObject(s) || typeof s.name !== 'string' || !NAME_RE.test(s.name) || userNames.has(s.name.toLowerCase())) continue
    userNames.add(s.name.toLowerCase())
    const r = resolveDefinition(s, { root: projectRoot })
    specs.push({ name: s.name, source: 'user', ...r, enabled: s.enabled !== false, root: projectRoot })
  }
  // Connecteurs (Réglages › Connecteurs) : partagés avec le chat, une connexion pour toutes
  // les racines. Actifs dans le pool s'ils servent au chat OU à Hector Code ; `scopes` dit où.
  for (const c of connectors().list(settings)) {
    const r = resolveDefinition(connectors().toDefinition(c), { root: null })
    specs.push({
      name: c.id, label: c.name, source: 'connector', ...r,
      enabled: connectors().activeIn(c, null),
      scopes: { chat: c.chat !== false, code: c.code !== false },
      connector: c,
      oauth: c.kind === 'remote' && !connectors().hasStaticAuth(c),
      // Service public du catalogue : utilisable sans compte, même s'il propose OAuth.
      authOptional: c.catalogId ? require('../connectors/catalog').entry(c.catalogId)?.auth === 'none' : false,
      shadowed: userNames.has(c.id.toLowerCase()),
      root: null,
    })
  }
  const project = readProjectConfig(projectRoot)
  for (const p of project.servers) {
    const r = resolveDefinition(p.def, { root: projectRoot })
    const approval = projectDecision(settings, projectRoot, p.name)
    const shadowed = userNames.has(p.name.toLowerCase())
    specs.push({ name: p.name, source: 'project', ...r, enabled: approval === 'approved' && !shadowed, approval, shadowed, root: projectRoot })
  }
  return { specs, projectError: project.error }
}

/** Vrai si un serveur pourrait être configuré (évite de charger le SDK pour rien). */
function hasAnyServer({ settings = {}, root = null, scope = 'code' } = {}) {
  if (connectors().list(settings).some((c) => connectors().activeIn(c, scope))) return true
  if (scope === 'chat') return false
  if (Array.isArray(settings?.code?.mcpServers) && settings.code.mcpServers.length) return true
  const r = normalizeRoot(root)
  if (!r) return false
  try { return fs.statSync(path.join(r, '.mcp.json')).isFile() } catch { return false }
}

function comparableRoot(root) {
  if (!root) return ''
  const n = path.normalize(root)
  return isWin ? n.toLowerCase() : n
}

// Portée d'une connexion : les serveurs stdio (dossier de lancement, roots) et ceux d'un
// projet sont propres à la racine ; un serveur http de l'utilisateur est partagé.
function scopeOf(spec) {
  if (spec.source === 'connector') return ''
  return spec.source === 'project' || spec.type === 'stdio' ? comparableRoot(spec.root) : ''
}

function fingerprint(spec) {
  return crypto.createHash('sha256').update(JSON.stringify({ type: spec.type, config: spec.config, oauth: !!spec.oauth, client: spec.oauth ? spec.connector?.oauth || null : null })).digest('hex').slice(0, 16)
}

function keyOf(spec) {
  return [spec.source, spec.name.toLowerCase(), scopeOf(spec), fingerprint(spec)].join('\u0000')
}

// ---------------------------------------------------------------------------
// Processus stdio : arrêt de l'arbre

const liveChildren = new Set()
let exitHookInstalled = false

function taskkillPath() {
  return path.join(process.env.SystemRoot || process.env.windir || 'C:\\Windows', 'System32', 'taskkill.exe')
}

function isRunning(child) {
  return Boolean(child && child.pid) && child.exitCode === null && child.signalCode === null
}

function posixTree(pid) {
  const out = [pid]
  try {
    const r = spawnSync('ps', ['-A', '-o', 'pid=,ppid='], { encoding: 'utf8', timeout: 3000 })
    if (r.status !== 0) return out
    const kids = new Map()
    for (const line of String(r.stdout).split('\n')) {
      const [p, pp] = line.trim().split(/\s+/).map(Number)
      if (!p || !pp) continue
      if (!kids.has(pp)) kids.set(pp, [])
      kids.get(pp).push(p)
    }
    for (let i = 0; i < out.length && out.length < 500; i++) for (const k of kids.get(out[i]) || []) if (!out.includes(k)) out.push(k)
  } catch { /* ps indisponible : la racine seule */ }
  return out
}

/** Tue un processus et sa descendance (taskkill /T sous Windows). */
function killTree(child) {
  if (!child?.pid) return Promise.resolve()
  if (!isWin) {
    for (const p of posixTree(child.pid).reverse()) { try { process.kill(p, 'SIGKILL') } catch { /* déjà terminé */ } }
    return Promise.resolve()
  }
  return new Promise((resolve) => {
    execFile(taskkillPath(), ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, timeout: 10000 }, () => {
      if (isRunning(child)) { try { child.kill() } catch { /* déjà terminé */ } }
      resolve()
    })
  })
}

/** Version synchrone (sortie du processus) : un seul taskkill pour tous les arbres. */
function killTreesSync(children) {
  const running = [...children].filter(isRunning)
  if (!running.length) return
  if (!isWin) {
    for (const child of running) for (const p of posixTree(child.pid).reverse()) { try { process.kill(p, 'SIGKILL') } catch { /* déjà terminé */ } }
    return
  }
  const args = running.flatMap((c) => ['/pid', String(c.pid)])
  try { spawnSync(taskkillPath(), [...args, '/T', '/F'], { windowsHide: true, timeout: 10000, stdio: 'ignore' }) } catch { /* ignoré */ }
}

function waitExit(child, ms) {
  if (!isRunning(child)) return Promise.resolve(true)
  return new Promise((resolve) => {
    const done = (v) => { clearTimeout(timer); child.removeListener('exit', onExit); resolve(v) }
    const onExit = () => done(true)
    const timer = setTimeout(() => done(!isRunning(child)), ms)
    timer.unref?.()
    child.once('exit', onExit)
  })
}

/** Arrêt propre (fin de stdin), puis arbre tué s'il traîne. */
async function stopChild(child, { graceful = true } = {}) {
  if (!isRunning(child)) return
  try { child.stdin?.end() } catch { /* déjà fermé */ }
  if (graceful && await waitExit(child, timings.gracefulMs)) return
  await killTree(child)
  await waitExit(child, 3000)
}

function ensureExitHook() {
  if (exitHookInstalled) return
  exitHookInstalled = true
  process.on('exit', () => {
    killTreesSync(liveChildren)
    liveChildren.clear()
  })
}

let StdioTransportClass = null
function stdioTransportClass() {
  if (StdioTransportClass) return StdioTransportClass
  const { StdioClientTransport } = loadSdk()
  // Transport stdio du SDK (cross-spawn : npx, .cmd et .bat passent par cmd.exe avec un
  // échappement correct sous Windows), complété par : arrêt de l'ARBRE de processus
  // (cmd.exe → npx → node), suivi du code de sortie, annulation pendant le lancement.
  StdioTransportClass = class HectorStdioTransport extends StdioClientTransport {
    async start() {
      await super.start()
      const child = this._process
      this.child = child || null
      if (child) {
        liveChildren.add(child)
        ensureExitHook()
        child.once('exit', (code, signal) => { this.exitInfo = { code, signal } })
        child.once('close', () => liveChildren.delete(child))
      }
      if (this.cancelled) await this.close()
    }

    async close() {
      // _process : fermeture demandée pendant le lancement (avant l'événement « spawn »).
      const child = this.child || this._process
      if (isRunning(child)) await stopChild(child, { graceful: !this.cancelled })
      await super.close()
    }
  }
  return StdioTransportClass
}

// ---------------------------------------------------------------------------
// Connexion

// Requêtes HTTP vers les serveurs MCP distants : fetch d'undici avec un agent sans les
// délais par défaut de Node (5 min d'attente des en-têtes, 5 min de silence dans le corps).
// Ils couperaient un appel long d'un serveur qui ne répond qu'à la fin (réponse JSON) ou
// qui se tait pendant le travail (flux SSE). La durée d'un appel reste bornée par
// callTimeoutMs et par l'arrêt du tour ; le flux de notifications reste ouvert.
let http = null
function mcpFetch(input, init) {
  if (typeof Request !== 'undefined' && input instanceof Request) return fetch(input, init)
  const ms = timings.httpTimeoutMs
  if (!http || http.ms !== ms) {
    const undici = require('undici')
    http?.dispatcher.close().catch(() => {})
    http = { ms, fetch: undici.fetch, dispatcher: new undici.Agent({ headersTimeout: ms, bodyTimeout: ms }) }
  }
  return http.fetch(input, { ...init, dispatcher: http.dispatcher })
}

function withTimeout(promise, ms, message) {
  let timer
  return Promise.race([
    promise,
    new Promise((_, reject) => { timer = setTimeout(() => reject(Object.assign(new Error(message || 'timeout'), { code: 'ETIMEDOUT' })), ms); timer.unref?.() }),
  ]).finally(() => clearTimeout(timer))
}

function decodeBytes(buf) {
  if (!buf.length) return ''
  try { return new TextDecoder('utf-8', { fatal: true }).decode(buf) } catch { /* page de code Windows */ }
  try { return new TextDecoder('windows-1252').decode(buf) } catch { return buf.toString('latin1') }
}

function childEnv(extra) {
  const env = {}
  for (const [k, v] of Object.entries(process.env)) if (!PRIVATE_ENV.test(k) && typeof v === 'string') env[k] = v
  // Python écrit sinon dans la page de code ANSI quand sa sortie est redirigée.
  if (!Object.keys(env).some((k) => k.toUpperCase() === 'PYTHONIOENCODING')) env.PYTHONIOENCODING = 'utf-8'
  for (const [k, v] of Object.entries(extra || {})) {
    // Windows : les noms de variables ne tiennent pas compte de la casse (Path / PATH).
    if (isWin) for (const existing of Object.keys(env)) if (existing !== k && existing.toLowerCase() === k.toLowerCase()) delete env[existing]
    env[k] = v
  }
  if (isWin) {
    // Le SDK ajoute ses variables par défaut (PATH, APPDATA…) sous leur propre casse : on
    // adopte la même pour qu'une valeur (celle de la configuration surtout) ne soit pas
    // doublée d'une autre (« Path » + « PATH » dans le bloc d'environnement du processus).
    let defaults = []
    try { defaults = require('@modelcontextprotocol/sdk/client/stdio.js').DEFAULT_INHERITED_ENV_VARS || [] } catch { defaults = [] }
    for (const name of defaults) {
      const existing = Object.keys(env).find((k) => k !== name && k.toUpperCase() === name.toUpperCase())
      if (existing && env[name] === undefined) {
        env[name] = env[existing]
        delete env[existing]
      }
    }
  }
  return env
}

function errorCode(err) {
  return err?.code ?? err?.cause?.code
}

class Connection {
  constructor(spec, key) {
    this.key = key
    this.name = spec.name
    this.source = spec.source
    this.type = spec.type
    this.root = spec.root || null
    this.config = spec.config
    this.status = 'disconnected' // 'connecting' | 'connected' | 'error' | 'disconnected'
    this.error = null // message français (interface)
    this.errorEn = null // message anglais (modèle)
    this.client = null
    this.transport = null
    this.tools = []
    this.resources = []
    this.capabilities = null
    this.serverInfo = null
    this.instructions = null
    this.warnings = []
    this.stderrChunks = []
    this.stderrBytes = 0
    this.lastUsed = Date.now()
    this.inflight = 0
    this.connecting = null
    this.generation = 0
    this.refreshTimers = {}
    this.connectedAt = null
    this.transportKind = spec.type
    this.label = spec.label || spec.name
    // Connecteur distant sans en-tête d'authentification : OAuth au besoin (jetons fournis
    // et rafraîchis par le fournisseur de fond, connexion du compte depuis les réglages).
    this.connectorId = spec.source === 'connector' ? spec.connector?.id || spec.name : null
    this.authProvider = spec.oauth && spec.connector ? require('../connectors/oauth').backgroundProvider(spec.connector) : null
    this.needsAuth = false
    this.authOptional = !!spec.authOptional
    // Connecté sans jeton à un service qui annonce OAuth (Gmail : liste des outils publique,
    // appels réservés aux comptes connectés) : le compte reste à connecter.
    this.authAvailable = false
  }

  touch() {
    this.lastUsed = Date.now()
  }

  warn(text) {
    if (this.warnings.includes(text)) return
    this.warnings.push(text)
    if (this.warnings.length > 20) this.warnings.shift()
    console.warn(`[hector-code] MCP ${this.name} : ${text}`)
  }

  appendStderr(chunk) {
    const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(String(chunk))
    this.stderrChunks.push(buf)
    this.stderrBytes += buf.length
    while (this.stderrBytes > STDERR_MAX && this.stderrChunks.length > 1) this.stderrBytes -= this.stderrChunks.shift().length
  }

  /** Fin de la sortie d'erreur du serveur (diagnostic), au plus `max` caractères. */
  stderrTail(max = 1200) {
    const text = decodeBytes(Buffer.concat(this.stderrChunks)).replace(/\r\n/g, '\n').trim()
    return text.length > max ? `…${text.slice(-max)}` : text
  }

  hasResources() {
    return this.status === 'connected' && !!this.capabilities?.resources
  }

  connect() {
    if (this.status === 'connected' && this.client) return Promise.resolve(this)
    if (this.connecting) return this.connecting
    this.connecting = this.doConnect().finally(() => { this.connecting = null })
    // Connexion poursuivie en arrière-plan quand l'appelant n'attend plus : pas de rejet non géré.
    this.connecting.catch(() => {})
    return this.connecting
  }

  createTransport(kind) {
    const s = loadSdk()
    if (kind === 'stdio') {
      const Transport = stdioTransportClass()
      const t = new Transport({ command: this.config.command, args: this.config.args, env: childEnv(this.config.env), cwd: this.config.cwd, stderr: 'pipe' })
      t.stderr?.on('data', (chunk) => this.appendStderr(chunk))
      return t
    }
    const url = new URL(this.config.url)
    const origin = url.origin
    const authFetch = this.authProvider ? require('../connectors/oauth').authFetch(this.authProvider.connector) : null
    const ownHeaders = Object.keys(this.config.headers || {}).map((k) => k.toLowerCase())
    // Les requêtes restent sur l'origine configurée (les en-têtes ne partent jamais ailleurs).
    // Exception : avec OAuth, le SDK interroge aussi le serveur d'autorisation (souvent une
    // autre origine) ; ces requêtes partent sans les en-têtes configurés, en https.
    const guardedFetch = (input, init) => {
      const target = new URL(typeof input === 'string' || input instanceof URL ? input : input.url)
      if (target.origin !== origin) {
        if (!authFetch) return Promise.reject(new Error(`The MCP server tried to send a request to another origin (${target.origin}).`))
        const headers = new Headers(init?.headers || {})
        for (const h of ownHeaders) headers.delete(h)
        return authFetch(input, { ...init, headers })
      }
      return mcpFetch(input, { ...init, redirect: 'error' })
    }
    const requestInit = { headers: { ...this.config.headers } }
    const auth = this.authProvider ? { authProvider: this.authProvider } : {}
    if (kind === 'sse') return new s.SSEClientTransport(url, { requestInit, fetch: guardedFetch, ...auth })
    return new s.StreamableHTTPClientTransport(url, { requestInit, fetch: guardedFetch, ...auth })
  }

  async doConnect() {
    const gen = ++this.generation
    this.status = 'connecting'
    this.error = null
    this.errorEn = null
    this.needsAuth = false
    if (this.authProvider) { this.authProvider.authRequired = false; this.authProvider.authAttempted = false }
    this.lastExitInfo = null
    this.stderrChunks = []
    this.stderrBytes = 0
    const kinds = this.type === 'http' ? ['http', 'sse'] : [this.type]
    let lastErr = null
    for (let i = 0; i < kinds.length; i++) {
      try {
        await this.attempt(kinds[i], gen)
        this.authAvailable = false
        if (this.authProvider && !this.authOptional && !(await this.authProvider.tokens())) {
          this.authAvailable = await require('../connectors/oauth').advertisesOAuth(this.authProvider.connector)
          if (gen !== this.generation) throw new Error('superseded')
        }
        this.status = 'connected'
        this.connectedAt = Date.now()
        this.transportKind = kinds[i]
        this.touch()
        ensureSweeper()
        return this
      } catch (err) {
        lastErr = err
        if (gen !== this.generation) throw err
        // http : repli SSE seulement pour un ancien serveur (POST refusé : 404 / 405).
        const code = errorCode(err)
        if (this.isAuthError(err)) break
        if (!(kinds[i] === 'http' && (code === 404 || code === 405))) break
      }
    }
    if (gen === this.generation) {
      const { fr, en } = this.describeError(lastErr)
      this.needsAuth = this.isAuthError(lastErr)
      this.status = 'error'
      this.error = fr
      this.errorEn = en
      this.tools = []
      this.resources = []
      this.capabilities = null
    }
    throw new Error(this.error || lastErr?.message || 'MCP connection failed')
  }

  async attempt(kind, gen) {
    const { Client, types } = loadSdk()
    const transport = this.createTransport(kind)
    const roots = this.type === 'stdio' && this.root
    const client = new Client(CLIENT_INFO, { capabilities: roots ? { roots: { listChanged: false } } : {} })
    if (roots) {
      const root = this.root
      client.setRequestHandler(types.ListRootsRequestSchema, async () => ({ roots: [{ uri: pathToFileURL(root).href, name: path.basename(root) || root }] }))
    }
    client.setNotificationHandler(types.ToolListChangedNotificationSchema, () => this.scheduleRefresh('tools', gen))
    client.setNotificationHandler(types.ResourceListChangedNotificationSchema, () => this.scheduleRefresh('resources', gen))
    this.lastTransportError = null
    transport.onerror = (err) => { this.lastTransportError = err }
    client.onerror = (err) => { this.lastTransportError = this.lastTransportError || err }
    client.onclose = () => this.onClosed(gen)
    this.client = client
    this.transport = transport
    if (kind === 'stdio' && this.config.cwd) {
      let ok = false
      try { ok = fs.statSync(this.config.cwd).isDirectory() } catch { ok = false }
      if (!ok) throw Object.assign(new Error(`cwd not found: ${this.config.cwd}`), { code: 'ENOCWD' })
    }
    try {
      await withTimeout(client.connect(transport, { timeout: timings.connectTimeoutMs }), timings.connectTimeoutMs + 1000, 'connect timeout')
      if (gen !== this.generation) throw new Error('superseded')
      this.capabilities = client.getServerCapabilities() || {}
      this.serverInfo = client.getServerVersion() || null
      this.instructions = client.getInstructions() || null
      const [tools, resources] = await Promise.all([
        this.capabilities.tools ? this.listAll('tools', client) : [],
        this.capabilities.resources ? this.listAll('resources', client).catch((err) => { this.warn(`liste des ressources indisponible (${err.message})`); return [] }) : [],
      ])
      if (gen !== this.generation) throw new Error('superseded')
      this.tools = tools
      this.resources = resources
    } catch (err) {
      if (this.client === client) { this.client = null; this.transport = null }
      transport.cancelled = true
      try { await withTimeout(client.close(), 8000) } catch { /* déjà fermé */ }
      // Code de sortie du processus (diagnostic de l'échec), le transport n'étant plus suivi.
      this.lastExitInfo = transport.exitInfo || null
      throw err
    }
  }

  async listAll(kind, client = this.client) {
    const method = kind === 'tools' ? 'listTools' : 'listResources'
    const max = kind === 'tools' ? MAX_TOOLS : MAX_RESOURCES
    const out = []
    let cursor
    for (let page = 0; page < MAX_PAGES && out.length < max; page++) {
      const r = await client[method](cursor ? { cursor } : {}, { timeout: timings.listTimeoutMs })
      const items = Array.isArray(r?.[kind]) ? r[kind] : []
      out.push(...items)
      cursor = r?.nextCursor
      if (!cursor) break
    }
    return out.slice(0, max)
  }

  scheduleRefresh(kind, gen) {
    clearTimeout(this.refreshTimers[kind])
    this.refreshTimers[kind] = setTimeout(async () => {
      if (gen !== this.generation || this.status !== 'connected' || !this.client) return
      try {
        const list = await this.listAll(kind)
        if (gen === this.generation) this[kind] = list
      } catch (err) {
        this.warn(`rafraîchissement de la liste (${kind}) en échec : ${err.message}`)
      }
    }, timings.refreshDebounceMs)
    this.refreshTimers[kind].unref?.()
  }

  onClosed(gen) {
    if (gen !== this.generation) return
    if (this.status === 'connecting') return // l'échec est décrit par doConnect
    if (this.status !== 'connected') return
    const exit = this.transport?.exitInfo
    const tail = this.type === 'stdio' ? this.stderrTail(600) : ''
    const how = exit && exit.code !== null && exit.code !== undefined ? ` (code ${exit.code})` : exit?.signal ? ` (${exit.signal})` : ''
    this.status = 'error'
    this.error = `Le serveur s’est arrêté${how}.${tail ? ` Sortie d’erreur : ${tail}` : ''} Il sera relancé au prochain message.`
    this.errorEn = `The MCP server "${this.name}" stopped${how}.${tail ? ` Its stderr ends with: ${tail}` : ''} It will be restarted at the start of the next turn.`
    this.client = null
    this.transport = null
  }

  /** Échec dû à l'absence (ou l'expiration) d'une connexion au compte du connecteur. */
  isAuthError(err) {
    if (!this.authProvider) return false
    const { UnauthorizedError } = loadSdk()
    return err instanceof UnauthorizedError || this.authProvider.authRequired || this.authProvider.authAttempted || errorCode(err) === 401
  }

  describeError(err) {
    if (this.isAuthError(err) && !this.authProvider.authRequired && !(err instanceof loadSdk().UnauthorizedError) && errorCode(err) !== 401) {
      // Le serveur a demandé une authentification (401) mais la négociation OAuth a échoué.
      const why = require('../connectors/oauth').describeError(err)
      return {
        fr: `Ce service demande une authentification que HectorLLM n’a pas pu préparer (${why}). Essayez « Connecter », ou indiquez sa clé d’API dans un en-tête (Modifier › Avancé).`,
        en: `The connector "${this.label}" requires authentication that could not be set up (${String(err?.message || err).slice(0, 200)}). Tell the user to connect it in HectorLLM settings › Connectors.`,
      }
    }
    if (this.isAuthError(err)) {
      return {
        fr: 'Connexion au compte requise : cliquez sur « Connecter » dans Réglages › Connecteurs.',
        en: `The connector "${this.label}" needs the user to sign in to their account first (HectorLLM settings › Connectors › Connect). Tell the user; do not retry until they have connected it.`,
      }
    }
    const code = errorCode(err)
    const te = this.lastTransportError
    const tCode = errorCode(te)
    const tail = this.type === 'stdio' ? this.stderrTail(800) : ''
    const tailFr = tail ? ` Sortie d’erreur : ${tail}` : ''
    const tailEn = tail ? ` Server stderr: ${tail}` : ''
    if (this.type === 'stdio') {
      const cmd = this.config?.command || ''
      if (code === 'ENOCWD') return { fr: `Dossier de lancement introuvable : ${this.config.cwd}`, en: `The working directory of the MCP server "${this.name}" does not exist (${this.config.cwd}).` }
      if (code === 'ENOENT' || tCode === 'ENOENT') {
        return { fr: `Commande introuvable : « ${cmd} ». Vérifiez qu’elle est installée et accessible dans le PATH, ou indiquez son chemin complet.`, en: `The command of the MCP server "${this.name}" was not found (${cmd}).` }
      }
      if (code === 'EACCES' || tCode === 'EACCES') return { fr: `Commande non exécutable : « ${cmd} ».`, en: `The command of the MCP server "${this.name}" is not executable (${cmd}).` }
      const exit = this.lastExitInfo || this.transport?.exitInfo
      const closed = code === -32000 || /connection closed/i.test(String(err?.message))
      if (closed) {
        const how = exit?.code !== null && exit?.code !== undefined ? ` (code ${exit.code})` : ''
        return { fr: `Le processus s’est arrêté pendant la connexion${how}.${tailFr}`, en: `The MCP server "${this.name}" exited during startup${how}.${tailEn}` }
      }
    }
    if (code === -32001 || code === 'ETIMEDOUT' || /timed? ?out/i.test(String(err?.message))) {
      const s = Math.round(timings.connectTimeoutMs / 1000)
      return { fr: `Pas de réponse du serveur dans le délai (${s} s).${tailFr}`, en: `The MCP server "${this.name}" did not answer within ${s} s.${tailEn}` }
    }
    if (typeof code === 'number' && code >= 400 && code < 600) {
      if (code === 401 || code === 403) return { fr: `Accès refusé par le serveur (HTTP ${code}) : vérifiez les en-têtes d’authentification (Authorization…).`, en: `The MCP server "${this.name}" refused access (HTTP ${code}).` }
      return { fr: `Le serveur a répondu HTTP ${code}.`, en: `The MCP server "${this.name}" answered HTTP ${code}.` }
    }
    const netCode = errorCode(err?.cause) || (typeof code === 'string' ? code : null)
    if (this.type !== 'stdio' && (netCode || /fetch failed/i.test(String(err?.message)))) {
      const why = /redirect/i.test(String(err?.cause?.message || '')) ? 'redirection refusée : indiquez l’adresse finale' : netCode || 'réseau'
      return { fr: `Serveur injoignable (${why}) : ${redactUrl(this.config?.url)}`, en: `The MCP server "${this.name}" is unreachable (${netCode || 'network error'}).` }
    }
    const msg = String(err?.message || err || 'erreur inconnue').slice(0, 500)
    return { fr: `${msg}${tailFr}`, en: `${msg}${tailEn}` }
  }

  async close() {
    this.generation++
    const client = this.client
    const transport = this.transport
    this.client = null
    this.transport = null
    for (const t of Object.values(this.refreshTimers)) clearTimeout(t)
    this.refreshTimers = {}
    if (this.status !== 'error') this.status = 'disconnected'
    if (transport) transport.cancelled = true
    try { if (client) await withTimeout(client.close(), 10000) } catch { /* déjà fermé */ }
    if (!client && transport) { try { await withTimeout(transport.close(), 10000) } catch { /* noop */ } }
    if (this.status === 'disconnected') { this.tools = []; this.resources = [] }
  }

  ensureReady() {
    if (this.status === 'connected' && this.client) return
    const why = this.errorEn || (this.status === 'connecting' ? `The MCP server "${this.name}" is still starting.` : `The MCP server "${this.name}" is not connected.`)
    throw Object.assign(new Error(`${why} Hector Code reconnects MCP servers at the start of the next turn: continue without this server for now, or tell the user.`), { mcpNotReady: true })
  }

  async callTool(name, args, { signal, onProgress } = {}) {
    this.ensureReady()
    const client = this.client
    this.inflight++
    this.touch()
    try {
      return await client.callTool({ name, arguments: args || {} }, undefined, {
        signal,
        timeout: timings.callTimeoutMs,
        resetTimeoutOnProgress: true,
        ...(timings.callMaxTotalMs ? { maxTotalTimeout: timings.callMaxTotalMs } : {}),
        ...(onProgress ? { onprogress: onProgress } : {}),
      })
    } finally {
      this.inflight--
      this.touch()
    }
  }

  async readResource(uri, { signal } = {}) {
    this.ensureReady()
    const client = this.client
    this.inflight++
    this.touch()
    try {
      return await client.readResource({ uri }, { signal, timeout: timings.readTimeoutMs })
    } finally {
      this.inflight--
      this.touch()
    }
  }

  /** Liste des ressources relue au serveur (cache en repli). */
  async refreshResources() {
    this.ensureReady()
    this.touch()
    try {
      this.resources = await this.listAll('resources')
      return { resources: this.resources, stale: false }
    } catch (err) {
      return { resources: this.resources, stale: true, error: err.message }
    }
  }
}

// ---------------------------------------------------------------------------
// Pool

const pool = new Map() // key → Connection
let sweeper = null

function ensureSweeper() {
  if (sweeper) return
  sweeper = setInterval(sweepIdle, timings.sweepMs)
  sweeper.unref?.()
}

function stopSweeperIfEmpty() {
  if (pool.size || !sweeper) return
  clearInterval(sweeper)
  sweeper = null
}

/** Ferme les connexions inutilisées depuis `idleMs` (aucun appel en cours). */
async function sweepIdle(now = Date.now()) {
  const closing = []
  for (const [key, conn] of pool) {
    if (conn.inflight > 0 || conn.connecting) continue
    if (now - conn.lastUsed < timings.idleMs) continue
    pool.delete(key)
    closing.push(conn.close().catch(() => {}))
  }
  await Promise.all(closing)
  stopSweeperIfEmpty()
}

function sameIdentity(conn, spec) {
  return conn.source === spec.source && conn.name.toLowerCase() === spec.name.toLowerCase() && scopeOfConn(conn) === scopeOf(spec)
}

function scopeOfConn(conn) {
  if (conn.source === 'connector') return ''
  return conn.source === 'project' || conn.type === 'stdio' ? comparableRoot(conn.root) : ''
}

/**
 * Le serveur est-il proposé dans ce mode ? « code » : serveurs d'Hector Code et connecteurs
 * activés pour lui (un serveur des réglages du même nom l'emporte) ; « chat » : connecteurs
 * activés pour le chat seulement.
 */
function inScope(spec, scope) {
  if (spec.source !== 'connector') return scope !== 'chat'
  if (scope === 'chat') return spec.scopes?.chat !== false
  if (scope === 'code') return spec.scopes?.code !== false && !spec.shadowed
  return true
}

function dropConnection(key) {
  const conn = pool.get(key)
  if (!conn) return Promise.resolve()
  pool.delete(key)
  return conn.close().catch(() => {})
}

/**
 * Connexions des serveurs actifs d'un projet (créées au besoin) ; ferme celles dont la
 * configuration a changé ou qui ne sont plus actives (désactivées, refusées, retirées).
 */
function syncPool(settings, root) {
  const { specs, projectError } = resolveServers({ settings, root })
  const active = specs.filter((s) => s.enabled && !s.configError && s.config)
  const keep = new Set(active.map(keyOf))
  const userNames = new Set(specs.filter((s) => s.source === 'user' && s.enabled && !s.configError).map((s) => s.name.toLowerCase()))
  const rootScope = comparableRoot(normalizeRoot(root))
  for (const [key, conn] of [...pool]) {
    if (keep.has(key)) continue
    // Configuration modifiée ou serveur désactivé/refusé : l'ancienne connexion est fermée.
    if (specs.some((s) => sameIdentity(conn, s))) { dropConnection(key); continue }
    // Serveur utilisateur retiré des réglages (toutes racines confondues).
    if (conn.source === 'user' && !userNames.has(conn.name.toLowerCase())) { dropConnection(key); continue }
    // Connecteur retiré des réglages.
    if (conn.source === 'connector' && !specs.some((s) => s.source === 'connector' && s.name.toLowerCase() === conn.name.toLowerCase())) { dropConnection(key); continue }
    // Serveur retiré du .mcp.json de ce projet.
    if (conn.source === 'project' && scopeOfConn(conn) === rootScope) dropConnection(key)
  }
  const conns = active.map((spec) => {
    const key = keyOf(spec)
    let conn = pool.get(key)
    if (!conn) {
      conn = new Connection(spec, key)
      pool.set(key, conn)
    }
    return { spec, conn }
  })
  return { specs, conns, projectError }
}

// Encarts déjà montrés, par session (une fois chacun).
const shown = new Map() // sessionId → Set(clé)

function noticeOnce(sessionId, key, fn) {
  if (!sessionId) return
  let set = shown.get(sessionId)
  if (!set) {
    if (shown.size > 1000) shown.delete(shown.keys().next().value)
    set = new Set()
    shown.set(sessionId, set)
  }
  if (set.has(key)) return
  set.add(key)
  try { fn() } catch { /* encart facultatif */ }
}

function defaultNotice(sessionId) {
  return (level, text) => {
    try { require('./runtime').emit(sessionId, { type: 'notice', level, text }) } catch { /* diffusion facultative */ }
  }
}

function plural(n, one, many) {
  return n > 1 ? many : one
}

/**
 * Connecte les serveurs actifs d'un projet (attente bornée : les connexions lentes se
 * poursuivent en arrière-plan) et signale une fois par session les serveurs en attente
 * d'approbation, en échec ou encore en démarrage.
 * @returns {Promise<{ conns: Connection[], specs: object[], projectError: string|null }>} connexions prêtes
 */
async function connectServers({ settings = {}, root = null, sessionId = null, signal = null, notice = null, waitMs = timings.waitMs, quiet = false, scope = 'code', only = null } = {}) {
  const synced = syncPool(settings, root)
  const { projectError } = synced
  const keep = (spec) => inScope(spec, scope) && (typeof only !== 'function' || only(spec))
  const specs = synced.specs.filter(keep)
  const conns = synced.conns.filter((c) => keep(c.spec))
  const say = quiet ? null : (typeof notice === 'function' ? notice : sessionId ? defaultNotice(sessionId) : null)
  const sid = sessionId || (say ? 'local' : null)
  if (say) {
    if (projectError) noticeOnce(sid, `project-error:${projectError}`, () => say('warn', `Serveurs MCP du projet ignorés : ${projectError}`))
    const pending = specs.filter((s) => s.source === 'project' && s.approval === 'pending' && !s.shadowed)
    if (pending.length) {
      const names = pending.map((s) => s.name)
      noticeOnce(sid, `pending:${names.join(',')}`, () => say('info', `Ce projet déclare ${plural(names.length, 'un serveur MCP', `${names.length} serveurs MCP`)} dans .mcp.json (${names.join(', ')}) : ${plural(names.length, 'il n’est pas lancé', 'ils ne sont pas lancés')} sans votre accord. Approuvez-${plural(names.length, 'le', 'les')} ou refusez-${plural(names.length, 'le', 'les')} dans Réglages › Hector Code › Serveurs MCP.`))
    }
    for (const s of specs) {
      if (s.configError && (s.source === 'user' ? s.enabled : s.approval === 'approved')) {
        noticeOnce(sid, `config:${s.source}:${s.name}:${s.configError}`, () => say('warn', `Serveur MCP « ${s.name} » ignoré : ${s.configError}`))
      }
    }
  }
  // Première connexion : attente jusqu'à waitMs ; nouvelle tentative après un échec : attente
  // courte (la connexion se poursuit en arrière-plan et servira au tour suivant).
  const first = []
  const retries = []
  for (const { conn } of conns) {
    conn.touch()
    if (conn.status === 'connected') continue
    const retry = conn.status === 'error'
    const p = conn.connect().catch(() => {})
    ;(retry ? retries : first).push(p)
  }
  if (first.length || retries.length) {
    let timer
    let retryTimer
    let onAbort
    const retriesDone = retries.length
      ? Promise.race([Promise.all(retries), new Promise((resolve) => { retryTimer = setTimeout(resolve, Math.max(0, Math.min(waitMs, timings.retryWaitMs))); retryTimer.unref?.() })])
      : null
    await Promise.race([
      Promise.all([...first, ...(retriesDone ? [retriesDone] : [])]),
      new Promise((resolve) => { timer = setTimeout(resolve, Math.max(0, waitMs)); timer.unref?.() }),
      new Promise((resolve) => {
        if (!signal) return
        if (signal.aborted) return resolve()
        onAbort = resolve
        signal.addEventListener('abort', onAbort, { once: true })
      }),
    ])
    clearTimeout(timer)
    clearTimeout(retryTimer)
    if (onAbort) signal.removeEventListener('abort', onAbort)
  }
  if (say) {
    for (const { conn } of conns) {
      // Même nature d'erreur (sans la sortie d'erreur ni les nombres : pid, horodatage) : un seul encart.
      const kind = String(conn.error || '').split(' Sortie d’erreur')[0].replace(/\d+/g, '#')
      const what = conn.source === 'connector' ? `Connecteur « ${conn.label} »` : `Serveur MCP « ${conn.name} »`
      if (conn.status === 'error') noticeOnce(sid, `error:${conn.key}:${kind}`, () => say('warn', `${what} indisponible : ${conn.error}`))
      else if (conn.status === 'connecting') noticeOnce(sid, `slow:${conn.key}`, () => say('info', `${what} encore en cours de démarrage : ses outils seront disponibles au prochain message.`))
    }
  }
  return { conns: conns.map((c) => c.conn).filter((c) => c.status === 'connected'), all: conns.map((c) => c.conn), specs, projectError }
}

/** Connexion existante d'un serveur (sans la créer). */
function findConnection(spec, { anyRoot = false } = {}) {
  if (spec.config) {
    const exact = pool.get(keyOf(spec))
    if (exact) return exact
  }
  if (!anyRoot) return null
  let best = null
  for (const conn of pool.values()) {
    if (conn.source === spec.source && conn.name.toLowerCase() === spec.name.toLowerCase() && (!best || conn.lastUsed > best.lastUsed)) best = conn
  }
  return best
}

function publicStatus(spec, conn) {
  // L'approbation (ou la désactivation) prime ; une erreur de configuration reste signalée.
  const cfg = spec.configError ? { error: spec.configError } : {}
  if (spec.source === 'project') {
    if (spec.shadowed) return { status: 'disabled', error: `Masqué par le serveur « ${spec.name} » de vos réglages (même nom).` }
    if (spec.approval === 'pending') return { status: 'pending', ...cfg }
    if (spec.approval === 'denied') return { status: 'disabled' }
  } else if (!spec.enabled) {
    return { status: 'disabled', ...cfg }
  }
  if (spec.configError) return { status: 'error', error: spec.configError }
  if (!conn) return { status: 'disconnected' }
  if (conn.status === 'connected') return { status: 'connected' }
  if (conn.status === 'connecting') return { status: 'connecting' }
  if (conn.status === 'error' && conn.needsAuth) return { status: 'needs_auth', error: conn.error }
  if (conn.status === 'error') return { status: 'error', error: conn.error || 'Erreur inconnue.' }
  return { status: 'disconnected' }
}

/** Vue publique d'un serveur (route /servers, /mcp) : jamais d'en-tête ni de variable. */
function publicEntry(spec, conn) {
  const out = { name: spec.name, source: spec.source, type: spec.type }
  if (spec.source === 'connector') {
    out.label = spec.label || spec.name
    out.scopes = { chat: spec.scopes?.chat !== false, code: spec.scopes?.code !== false }
    if (spec.shadowed) out.shadowed = true
  }
  if (spec.type === 'stdio') out.command = commandLine(spec.raw.command, spec.raw.args)
  else out.url = redactUrl(spec.raw.url)
  out.enabled = spec.source === 'project' ? spec.approval === 'approved' && !spec.shadowed : spec.enabled
  if (spec.source === 'project') out.approval = spec.approval
  const st = publicStatus(spec, conn)
  out.status = st.status
  if (st.error) out.error = st.error
  const live = st.status === 'connected' && conn
  out.tools = live ? conn.tools.length : 0
  out.resources = live ? conn.resources.length : 0
  out.toolNames = live ? conn.tools.map((t) => String(t?.name || '')).filter(Boolean) : []
  if (conn?.warnings?.length && live) out.warnings = [...conn.warnings]
  return out
}

/** État des serveurs d'un projet (sans connexion). */
function serverStatus({ settings = {}, root = null, scope = 'code' } = {}) {
  const resolved = resolveServers({ settings, root })
  const { projectError } = resolved
  const specs = resolved.specs.filter((s) => inScope(s, scope) || (scope === 'code' && s.source === 'connector' && s.scopes?.code !== false))
  const r = normalizeRoot(root)
  const servers = specs.map((spec) => publicEntry(spec, findConnection(spec, { anyRoot: !r })))
  return { servers, ...(projectError ? { projectError } : {}) }
}

/**
 * Ferme puis reconnecte un serveur actif (utilisateur ou projet approuvé).
 * @returns {Promise<{ ok: boolean, error?: string, server?: object, status?: number }>} status = code HTTP d'un refus
 */
async function reconnect({ settings = {}, root = null, name, source = null } = {}) {
  const { specs } = resolveServers({ settings, root })
  const wanted = String(name || '').trim().toLowerCase()
  const matches = specs.filter((s) => s.name.toLowerCase() === wanted)
  const spec = matches.find((s) => s.source === (source || 'user')) || (source ? null : matches.find((s) => s.source === 'connector') || matches[0])
  if (!spec) return { ok: false, status: 404, error: `Serveur MCP « ${name} » introuvable${root ? ' (réglages ou .mcp.json de ce projet)' : ' dans vos réglages'}.` }
  if (spec.source === 'project' && spec.approval === 'pending') return { ok: false, status: 409, error: `Le serveur « ${spec.name} » du projet attend votre approbation.` }
  if (!spec.enabled) return { ok: false, status: 409, error: spec.source === 'connector' ? `Le connecteur « ${spec.label} » est désactivé.` : `Le serveur « ${spec.name} » est désactivé${spec.source === 'project' ? (spec.shadowed ? ' (masqué par le serveur du même nom de vos réglages)' : ' (refusé pour ce projet)') : ''}.` }
  if (spec.configError) return { ok: false, error: spec.configError, server: publicEntry(spec, null) }
  const key = keyOf(spec)
  // Relancer un serveur le relance partout (toutes racines) ; la connexion de ce projet
  // (ou, sans projet, une connexion de test lancée depuis le dossier personnel) est rouverte.
  const closing = []
  for (const [k, conn] of [...pool]) {
    if (k === key || (conn.source === spec.source && conn.name.toLowerCase() === spec.name.toLowerCase() && (spec.source !== 'project' || scopeOfConn(conn) === scopeOf(spec)))) closing.push(dropConnection(k))
  }
  await Promise.all(closing)
  const { conns } = syncPool(settings, root)
  const entry = conns.find((c) => c.conn.key === key)
  if (!entry) return { ok: false, error: 'Connexion impossible.' }
  try {
    await entry.conn.connect()
    return { ok: true, server: publicEntry(spec, entry.conn) }
  } catch {
    return { ok: false, error: entry.conn.error || 'Connexion impossible.', server: publicEntry(spec, entry.conn) }
  }
}

/**
 * Enregistre la décision de l'utilisateur sur un serveur d'un projet (fusion dans
 * code.mcpProjectServers, le reste des réglages intact). Une connexion refusée est fermée.
 */
async function recordDecision({ root, name, decision, store = null } = {}) {
  if (decision !== 'approved' && decision !== 'denied') throw Object.assign(new Error('Décision invalide (approved ou denied).'), { status: 400 })
  const projectRoot = normalizeRoot(root)
  if (!projectRoot) throw Object.assign(new Error('Dossier de projet invalide.'), { status: 400 })
  const project = readProjectConfig(projectRoot)
  if (project.error) throw Object.assign(new Error(project.error), { status: 400 })
  const found = project.servers.find((s) => s.name === name) || project.servers.find((s) => s.name.toLowerCase() === String(name).toLowerCase())
  if (!found) throw Object.assign(new Error(`Serveur « ${name} » absent du fichier .mcp.json de ce projet.`), { status: 404 })
  const settingsStore = store || require('../../models/setting')
  const current = settingsStore.loadSettings()
  const all = { ...((current.code && current.code.mcpProjectServers) || {}) }
  const key = Object.keys(all).find((k) => { try { return samePath(k, projectRoot) } catch { return false } }) || projectRoot
  all[key] = { ...(isPlainObject(all[key]) ? all[key] : {}), [found.name]: decision }
  require('./settings').validateCodeSettings({ mcpProjectServers: all })
  settingsStore.saveSettings({ code: { mcpProjectServers: all } })
  if (decision === 'denied') {
    const closing = []
    for (const [k, conn] of [...pool]) {
      if (conn.source === 'project' && conn.name.toLowerCase() === found.name.toLowerCase() && scopeOfConn(conn) === comparableRoot(projectRoot)) closing.push(dropConnection(k))
    }
    await Promise.all(closing)
  }
  return { name: found.name, decision, root: key }
}

/** Ferme la connexion d'un connecteur (déconnexion du compte, retrait). */
async function closeConnector(id) {
  const closing = []
  for (const [k, conn] of [...pool]) if (conn.source === 'connector' && conn.name.toLowerCase() === String(id).toLowerCase()) closing.push(dropConnection(k))
  await Promise.all(closing)
}

/** Ferme toutes les connexions (tests, arrêt). */
async function closeAll() {
  const all = [...pool.values()]
  pool.clear()
  await Promise.all(all.map((c) => c.close().catch(() => {})))
  killTreesSync(liveChildren)
  stopSweeperIfEmpty()
}

/** Ajuste les délais (tests). Renvoie les valeurs précédentes. */
function configure(values = {}) {
  const prev = { ...timings }
  for (const [k, v] of Object.entries(values)) {
    if (k in timings && ((Number.isFinite(v) && v >= 0) || (v === null && k === 'callMaxTotalMs'))) timings[k] = v
  }
  if (values.sweepMs !== undefined && sweeper) { clearInterval(sweeper); sweeper = null; if (pool.size) ensureSweeper() }
  return prev
}

// ---------------------------------------------------------------------------
// Commande /mcp

const STATUS_LABELS = {
  connected: 'connecté',
  disconnected: 'non connecté',
  error: 'erreur',
  pending: 'en attente d’approbation',
  disabled: 'désactivé',
  connecting: 'connexion…',
  needs_auth: 'connexion au compte requise',
}

function cell(s) {
  return String(s ?? '').replace(/\|/g, '\\|').replace(/[\r\n]+/g, ' ').trim()
}

function code(s) {
  const t = String(s ?? '')
  return t.includes('`') ? `\`\` ${t} \`\`` : `\`${t}\``
}

function statusMarkdown({ servers, projectError, root }) {
  const lines = ['## Serveurs MCP', '']
  if (!servers.length) {
    lines.push('Aucun serveur MCP configuré pour ce projet.', '')
  } else {
    lines.push('| Serveur | Source | Transport | Statut | Outils | Ressources |', '|---|---|---|---|---|---|')
    for (const s of servers) {
      const source = s.source === 'project' ? 'projet (.mcp.json)' : s.source === 'connector' ? `connecteur (${cell(s.label || s.name)})` : 'utilisateur'
      const live = s.status === 'connected'
      lines.push(`| ${cell(s.name)} | ${source} | ${s.type} | ${STATUS_LABELS[s.status] || s.status} | ${live ? s.tools : '–'} | ${live ? s.resources : '–'} |`)
    }
    lines.push('')
    const errors = servers.filter((s) => s.error)
    if (errors.length) {
      lines.push('**Erreurs**', '')
      for (const s of errors) lines.push(`- **${cell(s.name)}** : ${cell(s.error)}`)
      lines.push('')
    }
    const pending = servers.filter((s) => s.status === 'pending')
    if (pending.length) {
      lines.push(`**En attente** : ${pending.map((s) => `${code(s.name)} (${cell(s.command || s.url || '')})`).join(', ')} — approuvez ou refusez ${plural(pending.length, 'ce serveur', 'ces serveurs')} dans Réglages › Hector Code › Serveurs MCP ; ${plural(pending.length, 'il n’est', 'ils ne sont')} pas lancé${plural(pending.length, '', 's')} d’ici là.`, '')
    }
    const live = servers.filter((s) => s.status === 'connected' && s.toolNames?.length)
    for (const s of live) {
      const names = s.toolNames.slice(0, 30).map((n) => code(n)).join(', ')
      lines.push(`- Outils de ${code(s.name)} : ${names}${s.toolNames.length > 30 ? `, … (${s.toolNames.length} au total)` : ''}`)
    }
    if (live.length) lines.push('')
  }
  if (projectError) lines.push(`**.mcp.json** : ${cell(projectError)}`, '')
  lines.push(
    '### Configuration',
    '',
    '- **Serveurs utilisateur** : Réglages › Hector Code › Serveurs MCP (stdio : commande, arguments, variables d’environnement ; http : adresse et en-têtes). Ils servent dans tous les projets.',
    `- **Serveurs du projet** : fichier ${code('.mcp.json')} à la racine du projet${root ? ` (${code(root)})` : ''}, au format de Claude Code : ${code('{"mcpServers": {"nom": {"command": "npx", "args": ["-y", "paquet"]}}}')} ou ${code('{"type": "http", "url": "https://…", "headers": {…}}')} (${code('sse')} aussi), avec ${code('${VAR}')} et ${code('${VAR:-défaut}')}. Un serveur de projet n’est lancé qu’après votre approbation dans Réglages › Hector Code › Serveurs MCP.`,
    '- **Connecteurs** : Réglages › Connecteurs (services distants avec connexion au compte, ou serveurs locaux), partagés avec le chat ; ceux activés pour Hector Code apparaissent ici.',
    `- Les serveurs sont lancés au premier message qui en a besoin et fermés après 30 min d’inutilisation ; ${code('/mcp reconnect <nom>')} relance un serveur.`,
    '',
    '### Permissions',
    '',
    `Chaque outil s’appelle ${code('mcp__<serveur>__<outil>')} et demande votre accord, sauf règle d’autorisation : ${code('mcp__github')} (tous les outils du serveur) ou ${code('mcp__github__create_issue')} (un seul). Les règles de refus suivent la même forme. En mode plan, seuls les outils déclarés en lecture seule par le serveur (readOnlyHint) sont permis.`,
    `Les outils MCP sont chargés à la demande par Hector (ToolSearch) ; ${code('ListMcpResourcesTool')} et ${code('ReadMcpResourceTool')} lisent les ressources des serveurs qui en proposent.`,
  )
  return lines.join('\n')
}

function sessionRoot(ctx, fallback) {
  return ctx?.root || ctx?.session?.root || fallback || null
}

function commands(root) {
  return [{
    name: 'mcp',
    description: 'Afficher l’état des serveurs MCP (outils, ressources, erreurs) et l’aide',
    argumentHint: '[reconnect <nom>]',
    source: 'builtin',
    async resolve(args, ctx = {}) {
      let settings = ctx.settings
      if (!settings) { try { settings = require('../../models/setting').loadSettings() } catch { settings = {} } }
      const r = sessionRoot(ctx, root)
      const m = /^\s*(reconnect|restart|reconnecter|relancer)\b\s*(\S*)/i.exec(String(args || ''))
      let head = ''
      if (m) {
        if (!m[2]) return { type: 'error', message: 'Indiquez le serveur à relancer : /mcp reconnect <nom>.' }
        const res = await reconnect({ settings, root: r, name: m[2] })
        head = res.ok ? `Serveur ${code(m[2])} relancé.\n\n` : `Relance de ${code(m[2])} impossible : ${res.error}\n\n`
      } else if (hasAnyServer({ settings, root: r })) {
        // Connexion des serveurs actifs pour montrer leur état réel (outils, erreurs).
        try { await connectServers({ settings, root: r, quiet: true }) } catch { /* état affiché tel quel */ }
      }
      const st = serverStatus({ settings, root: r })
      return { type: 'info', markdown: head + statusMarkdown({ ...st, root: r }) }
    },
  }]
}

module.exports = {
  // configuration
  sanitizeName, expandVars, splitCommandLine, commandLine, redactUrl, readProjectConfig, resolveServers, hasAnyServer,
  // connexions
  connectServers, serverStatus, reconnect, recordDecision, closeAll, closeConnector, configure, sweepIdle, findConnection, inScope,
  // durée d'un appel d'outil (ms) ; lecture de MCP_TOOL_TIMEOUT
  callTimeout: () => timings.callTimeoutMs, toolTimeoutMs,
  // commande
  commands, statusMarkdown,
  // tests
  _pool: pool, _liveChildren: liveChildren, _timings: timings, keyOf,
}
