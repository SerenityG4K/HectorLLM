'use strict'

// Connecteurs : serveurs MCP configurés une fois (Réglages › Connecteurs) et proposés au
// chat comme à Hector Code, à la manière des connecteurs de Claude.
//
//   - distants (`remote`) : adresse Streamable HTTP (repli SSE), authentification OAuth 2.1
//     découverte automatiquement (oauth.js), ou en-têtes fixes (jeton d'API) ;
//   - locaux (`local`) : commande lancée sur la machine (stdio), variables d'environnement.
//
// Chaque outil d'un connecteur suit une politique : « allow » (toujours autoriser), « ask »
// (demander à chaque appel), « deny » (jamais proposé au modèle). Par défaut, les outils
// déclarés en lecture seule par le serveur (readOnlyHint) sont autorisés, les autres demandés.
//
// Stockage : settings.connectors (liste). Les secrets d'OAuth sont ailleurs
// (models/connectorAuth.js) ; les en-têtes, variables et le secret du client OAuth sont
// masqués dans toute réponse de l'API (« •••• » + 4 derniers caractères).

const ID_RE = /^[a-z0-9][a-z0-9_-]{0,39}$/
const MAX_CONNECTORS = 50
const POLICIES = ['allow', 'ask', 'deny']
const KINDS = ['remote', 'local']
const TRANSPORTS = ['auto', 'http', 'sse']
const SECRET_NAME_RE = /token|key|secret|passw|pwd|auth|bearer|cookie|credential|session/i
// Applications OAuth partagées (settings.connectorApps), voir oauth.js.
const APP_NAMES = ['google']
const MASK = '••••'

const isPlainObject = (v) => !!v && typeof v === 'object' && !Array.isArray(v)

class ConnectorError extends Error {
  constructor(message, status = 400) {
    super(message)
    this.status = status
  }
}

// ---------------------------------------------------------------------------
// Normalisation et validation

function str(v, max, label, { required = false, line = true } = {}) {
  if (v === undefined || v === null) v = ''
  if (typeof v !== 'string') throw new ConnectorError(`${label} invalide.`)
  const s = v.trim()
  if (required && !s) throw new ConnectorError(`${label} manquant.`)
  if (s.length > max) throw new ConnectorError(`${label} trop long (${max} caractères au plus).`)
  if (/\0/.test(s) || (line && /[\r\n]/.test(s))) throw new ConnectorError(`${label} invalide.`)
  return s
}

function stringMap(v, label, { headers = false } = {}) {
  if (v === undefined || v === null) return {}
  if (!isPlainObject(v) || Object.keys(v).length > 50) throw new ConnectorError(`${label} invalides.`)
  const out = {}
  for (const [k, x] of Object.entries(v)) {
    const key = String(k).trim()
    if (!key) continue
    if (key.length > 200 || (headers ? !/^[A-Za-z0-9!#$%&'*+.^_`|~-]+$/.test(key) : /[=\0\r\n]/.test(key))) throw new ConnectorError(`${label} : nom « ${key} » invalide.`)
    if (typeof x !== 'string' || x.length > 8000 || /[\0\r\n]/.test(x)) throw new ConnectorError(`${label} : valeur de « ${key} » invalide.`)
    out[key] = x
  }
  return out
}

function policy(v, fallback) {
  if (v === undefined || v === null || v === '') return fallback
  if (!POLICIES.includes(v)) throw new ConnectorError('Politique d’outil invalide (allow, ask ou deny).')
  return v
}

function toolPolicies(v) {
  if (v === undefined || v === null) return {}
  if (!isPlainObject(v) || Object.keys(v).length > 1000) throw new ConnectorError('Politiques des outils invalides.')
  const out = {}
  for (const [name, p] of Object.entries(v)) {
    if (!name || name.length > 200) throw new ConnectorError('Nom d’outil invalide.')
    if (p === null || p === undefined || p === '') continue
    out[name] = policy(p)
  }
  return out
}

/** Identifiant libre dérivé du nom : « Google Drive » → « google-drive », puis « google-drive-2 »… */
function slug(name, taken = []) {
  const base = String(name || '').normalize('NFD').replace(/[̀-ͯ]/g, '').toLowerCase()
    .replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 36) || 'connecteur'
  const used = new Set(taken.map((t) => String(t).toLowerCase()))
  if (!used.has(base)) return base
  for (let i = 2; ; i++) if (!used.has(`${base}-${i}`)) return `${base}-${i}`
}

function parseRemoteUrl(raw) {
  let u
  try { u = new URL(raw) } catch { throw new ConnectorError('Adresse invalide : une URL complète en https:// est attendue.') }
  if (!['http:', 'https:'].includes(u.protocol)) throw new ConnectorError('Adresse invalide : http:// ou https:// attendu.')
  if (u.protocol === 'http:' && !isLoopbackHost(u.hostname)) throw new ConnectorError('Une adresse distante doit être en https:// (http:// est réservé aux serveurs de cette machine).')
  if (u.hash) u.hash = ''
  return u.toString()
}

function isLoopbackHost(host) {
  const h = String(host || '').replace(/^\[|\]$/g, '').toLowerCase()
  return h === 'localhost' || h === '::1' || /^127\.\d+\.\d+\.\d+$/.test(h) || h.endsWith('.localhost')
}

/**
 * Connecteur complet et valide à partir d'une saisie (création ou modification).
 * `previous` : connecteur existant (secrets masqués conservés, champs absents gardés).
 */
function normalize(input, { previous = null, taken = [] } = {}) {
  if (!isPlainObject(input)) throw new ConnectorError('Connecteur invalide.')
  const base = previous ? { ...previous } : {}
  const pick = (k) => (Object.hasOwn(input, k) ? input[k] : base[k])
  const name = str(pick('name'), 60, 'Nom', { required: true })
  let id = pick('id')
  if (id === undefined || id === null || id === '') id = slug(name, taken)
  if (typeof id !== 'string' || !ID_RE.test(id)) throw new ConnectorError('Identifiant invalide : lettres minuscules, chiffres, « - » et « _ » (40 au plus).')
  if (taken.some((t) => String(t).toLowerCase() === id.toLowerCase())) throw new ConnectorError(`Un connecteur « ${id} » existe déjà.`, 409)
  const kind = pick('kind') || 'remote'
  if (!KINDS.includes(kind)) throw new ConnectorError('Type de connecteur invalide (remote ou local).')
  const out = {
    id,
    name,
    kind,
    enabled: pick('enabled') !== false,
    chat: pick('chat') !== false,
    code: pick('code') !== false,
    readPolicy: policy(pick('readPolicy'), 'allow'),
    writePolicy: policy(pick('writePolicy'), 'ask'),
    toolPolicies: toolPolicies(pick('toolPolicies')),
  }
  const catalogId = pick('catalogId')
  if (catalogId) out.catalogId = str(catalogId, 60, 'Modèle du catalogue')
  const description = pick('description')
  if (description) out.description = str(description, 300, 'Description')
  if (kind === 'remote') {
    out.url = parseRemoteUrl(str(pick('url'), 2048, 'Adresse', { required: true }))
    out.transport = pick('transport') || 'auto'
    if (!TRANSPORTS.includes(out.transport)) throw new ConnectorError('Transport invalide (auto, http ou sse).')
    out.headers = unmaskMap(stringMap(pick('headers'), 'En-têtes', { headers: true }), base.headers)
    const oauth = pick('oauth')
    if (oauth !== undefined && oauth !== null) {
      if (!isPlainObject(oauth)) throw new ConnectorError('Réglages OAuth invalides.')
      const clientId = str(oauth.clientId, 500, 'Identifiant du client OAuth')
      let clientSecret = str(oauth.clientSecret, 2000, 'Secret du client OAuth')
      if (clientSecret.startsWith(MASK) && base.oauth?.clientSecret && maskValue(base.oauth.clientSecret) === clientSecret) clientSecret = base.oauth.clientSecret
      const scope = str(oauth.scope, 1000, 'Portée OAuth')
      if (clientSecret && !clientId) throw new ConnectorError('Un secret OAuth demande aussi l’identifiant du client.')
      const app = oauth.app === undefined || oauth.app === null || oauth.app === '' ? '' : oauth.app
      if (app && !APP_NAMES.includes(app)) throw new ConnectorError('Application OAuth partagée inconnue.')
      if (clientId || scope || app) out.oauth = { ...(app ? { app } : {}), ...(clientId ? { clientId } : {}), ...(clientSecret ? { clientSecret } : {}), ...(scope ? { scope } : {}) }
    }
  } else {
    out.command = str(pick('command'), 4096, 'Commande', { required: true })
    const args = pick('args')
    if (args !== undefined && args !== null && (!Array.isArray(args) || args.length > 100 || !args.every((a) => typeof a === 'string' && a.length <= 4096 && !/\0/.test(a)))) throw new ConnectorError('Arguments invalides.')
    out.args = Array.isArray(args) ? args : []
    out.env = unmaskMap(stringMap(pick('env'), 'Variables d’environnement'), base.env)
    const cwd = str(pick('cwd'), 4096, 'Dossier de lancement')
    if (cwd) out.cwd = cwd
  }
  return out
}

/** Valide une liste complète (réglages importés, migration). */
function validateList(list) {
  if (!Array.isArray(list) || list.length > MAX_CONNECTORS) throw new ConnectorError(`Liste de connecteurs invalide (${MAX_CONNECTORS} au plus).`)
  const taken = []
  return list.map((c) => {
    const n = normalize(c, { taken })
    taken.push(n.id)
    return n
  })
}

// ---------------------------------------------------------------------------
// Applications OAuth partagées

/** Client d'une application partagée (`{ clientId, clientSecret }`), secret masqué gardé. */
function normalizeApp(name, input, previous = null) {
  if (!APP_NAMES.includes(name)) throw new ConnectorError('Application OAuth partagée inconnue.', 404)
  if (!isPlainObject(input)) throw new ConnectorError('Réglages de l’application invalides.')
  const clientId = str(input.clientId, 500, 'Identifiant du client')
  let clientSecret = str(input.clientSecret, 2000, 'Secret du client')
  if (clientSecret.startsWith(MASK) && previous?.clientSecret && maskValue(previous.clientSecret) === clientSecret) clientSecret = previous.clientSecret
  if (!clientId) return null
  if (name === 'google' && !/^[\w.-]+\.apps\.googleusercontent\.com$/.test(clientId)) {
    throw new ConnectorError('Identifiant client Google invalide : il se termine par « .apps.googleusercontent.com ».')
  }
  if (name === 'google' && !clientSecret) throw new ConnectorError('Collez aussi le secret du client (Google l’exige).')
  return { clientId, ...(clientSecret ? { clientSecret } : {}) }
}

/** Vue publique des applications partagées : identifiant visible, secret masqué. */
function publicApps(settings) {
  const apps = isPlainObject(settings?.connectorApps) ? settings.connectorApps : {}
  const out = {}
  for (const name of APP_NAMES) {
    const a = isPlainObject(apps[name]) ? apps[name] : null
    out[name] = a?.clientId ? { configured: true, clientId: a.clientId, ...(a.clientSecret ? { clientSecret: maskValue(a.clientSecret) } : {}) } : { configured: false }
  }
  return out
}

// ---------------------------------------------------------------------------
// Secrets masqués

function maskValue(value) {
  const v = String(value ?? '')
  return v ? `${MASK}${v.length > 8 ? v.slice(-4) : ''}` : ''
}

function maskMap(map) {
  const out = {}
  for (const [k, v] of Object.entries(map || {})) out[k] = SECRET_NAME_RE.test(k) && typeof v === 'string' ? maskValue(v) : v
  return out
}

function unmaskMap(next, previous) {
  const out = {}
  for (const [k, v] of Object.entries(next || {})) {
    const old = isPlainObject(previous) ? previous[k] : undefined
    out[k] = typeof v === 'string' && v.startsWith(MASK) && typeof old === 'string' && maskValue(old) === v ? old : v
  }
  return out
}

/** Connecteur tel que l'interface le voit : aucun secret en clair. */
function masked(c) {
  const out = { ...c }
  if (c.headers) out.headers = maskMap(c.headers)
  if (c.env) out.env = maskMap(c.env)
  if (c.oauth) out.oauth = { ...c.oauth, ...(c.oauth.clientSecret ? { clientSecret: maskValue(c.oauth.clientSecret) } : {}) }
  return out
}

// ---------------------------------------------------------------------------
// Lecture

/** Liste des connecteurs des réglages (entrées invalides ignorées). */
function list(settings) {
  const raw = Array.isArray(settings?.connectors) ? settings.connectors : []
  const out = []
  const ids = new Set()
  for (const c of raw.slice(0, MAX_CONNECTORS)) {
    if (!isPlainObject(c) || typeof c.id !== 'string' || !ID_RE.test(c.id) || ids.has(c.id.toLowerCase())) continue
    ids.add(c.id.toLowerCase())
    out.push(c)
  }
  return out
}

function find(settings, id) {
  return list(settings).find((c) => c.id === id) || null
}

/** Le connecteur est-il proposé dans ce mode (« chat » ou « code ») ? */
function activeIn(c, scope) {
  return !!c && c.enabled !== false && (scope === 'chat' ? c.chat !== false : scope === 'code' ? c.code !== false : (c.chat !== false || c.code !== false))
}

/** Politique d'un outil : réglage propre à l'outil, sinon celle de sa catégorie. */
function policyFor(c, toolName, readOnly) {
  const own = isPlainObject(c?.toolPolicies) ? c.toolPolicies[toolName] : undefined
  if (POLICIES.includes(own)) return own
  const p = readOnly ? c?.readPolicy : c?.writePolicy
  return POLICIES.includes(p) ? p : readOnly ? 'allow' : 'ask'
}

/** Les en-têtes fixes fournissent-ils déjà l'authentification ? (sinon OAuth au besoin) */
function hasStaticAuth(c) {
  return Object.keys(c?.headers || {}).some((k) => /^(authorization|x-api-key|api-key)$/i.test(k) || /token|key|secret/i.test(k))
}

/**
 * Définition MCP pour le pool de connexions (utils/code/mcp.js) : même forme qu'un serveur
 * des réglages d'Hector Code (type, raw, config, configError).
 */
function toDefinition(c) {
  if (c.kind === 'local') {
    return { type: 'stdio', command: c.command, args: c.args || [], env: c.env || {}, ...(c.cwd ? { cwd: c.cwd } : {}) }
  }
  // « auto » et « http » : Streamable HTTP, repli SSE pour un ancien serveur (404/405).
  return { type: c.transport === 'sse' ? 'sse' : 'http', url: c.url, headers: c.headers || {} }
}

// ---------------------------------------------------------------------------
// Migration : anciens serveurs MCP du chat (settings.tools.mcpServers)

/**
 * Convertit les serveurs MCP de l'ancien onglet « Outils du chat » en connecteurs (chat
 * seulement, écritures refusées si elles l'étaient). Sans effet s'il n'y a rien à migrer.
 * @returns {{ connectors: object[], migrated: number }}
 */
function migrateLegacy(settings) {
  const legacy = Array.isArray(settings?.tools?.mcpServers) ? settings.tools.mcpServers : []
  const current = Array.isArray(settings?.connectors) ? [...settings.connectors] : []
  if (!legacy.length) return { connectors: current, migrated: 0 }
  let migrated = 0
  for (const s of legacy) {
    if (!isPlainObject(s) || typeof s.url !== 'string') continue
    const wanted = String(s.id || '').toLowerCase().replace(/[^a-z0-9_-]/g, '-').replace(/^[^a-z0-9]+/, '').slice(0, 40)
    if (wanted && current.some((c) => c.id === wanted && c.url === s.url)) continue
    try {
      const c = normalize({
        id: wanted && !current.some((c) => c.id === wanted) ? wanted : undefined,
        name: String(s.id || 'MCP').slice(0, 60),
        kind: 'remote',
        url: s.url,
        transport: 'http',
        headers: s.token ? { Authorization: `Bearer ${s.token}` } : {},
        enabled: s.enabled !== false,
        chat: true,
        code: false,
        writePolicy: s.allowWrites ? 'ask' : 'deny',
      }, { taken: current.map((c) => c.id) })
      current.push(c)
      migrated++
    } catch (err) {
      console.warn(`[connecteurs] serveur MCP du chat « ${s.id} » non migré : ${err.message}`)
    }
  }
  return { connectors: current, migrated }
}

module.exports = {
  ID_RE, POLICIES, MAX_CONNECTORS, APP_NAMES, ConnectorError, normalizeApp, publicApps,
  normalize, validateList, slug, list, find, activeIn, policyFor, hasStaticAuth, toDefinition,
  masked, maskValue, migrateLegacy, isLoopbackHost,
}
