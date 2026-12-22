'use strict'

// Connecteurs gérés par l'IA : outils du chat (connector_*, utils/tools/connectors.js) et
// McpConfig d'Hector Code (portée « connector », utils/code/tools/mcpConfig.js).
//
// Chaque écriture passe par l'accord de l'utilisateur (carte du chat, demande de permission
// d'Hector Code), jamais par une politique « toujours ». Après l'ajout, la connexion est
// essayée aussitôt ; si le service demande un compte, sa page de connexion s'ouvre dans le
// navigateur (événement `signin` pour l'interface) et l'outil attend le retour : le modèle
// peut se servir des outils du connecteur dans la même réponse.
//
// Les secrets (en-têtes, variables d'environnement, secret OAuth) ne sortent jamais d'ici :
// ni dans la sortie du modèle, ni dans l'affichage (noms seulement).

const store = require('./store')
const connectors = require('./index')
const { ConnectorError } = connectors

const SIGNIN_WAIT_MS = 10 * 60 * 1000 // attente de la connexion du compte dans le navigateur
const POLL_MS = 400
const READY_WAIT_MS = 30000 // après la connexion du compte : chargement des outils
const TOOL_NAMES_SHOWN = 40

const timings = { signinWaitMs: SIGNIN_WAIT_MS, pollMs: POLL_MS, readyWaitMs: READY_WAIT_MS }

const oauth = () => require('./oauth')
const catalog = () => require('./catalog')
const mcp = () => require('../code/mcp')
const sleep = (ms, signal) => new Promise((resolve) => {
  const t = setTimeout(resolve, ms)
  signal?.addEventListener('abort', () => { clearTimeout(t); resolve() }, { once: true })
})

/** Port d'écoute du serveur (adresse de retour OAuth). */
function serverPort() {
  try {
    const ports = require('../code/browser/url-policy').serverPorts()
    if (ports.length) return ports[0]
  } catch { /* navigateur facultatif */ }
  return Number(process.env.PORT) || 3001
}

const isPlainObject = (v) => !!v && typeof v === 'object' && !Array.isArray(v)

function stringMap(v) {
  const out = {}
  if (!isPlainObject(v)) return out
  for (const [k, x] of Object.entries(v)) if (k && x !== null && x !== undefined) out[k] = String(x)
  return out
}

// ---------------------------------------------------------------------------
// Lecture

/** Connecteur par identifiant ou par nom (casse ignorée) ; null s'il n'existe pas. */
function find(ref) {
  const want = String(ref ?? '').trim().toLowerCase()
  if (!want) return null
  const list = store.all()
  return list.find((c) => c.id.toLowerCase() === want) || list.find((c) => c.name.toLowerCase() === want) || null
}

function requireConnector(ref, tool) {
  const c = find(ref)
  if (!c) throw new ConnectorError(`No connector "${ref}". ${tool} lists them with their ids.`, 404)
  return c
}

/** Description sans secret (modèle, carte d'accord, affichage). */
function describe(c) {
  const out = { id: c.id, name: c.name, kind: c.kind, enabled: c.enabled !== false, chat: c.chat !== false, code: c.code !== false }
  if (c.catalogId) out.catalog = c.catalogId
  if (c.description) out.description = c.description
  if (c.kind === 'remote') {
    out.url = mcp().redactUrl(c.url)
    if (c.transport && c.transport !== 'auto') out.transport = c.transport
    const headers = Object.keys(c.headers || {})
    if (headers.length) out.headers = headers
    if (c.oauth?.clientId) out.oauthClient = c.oauth.clientId
    if (c.oauth?.app) out.oauthApp = c.oauth.app
  } else {
    out.command = mcp().commandLine(c.command, c.args || [])
    const env = Object.keys(c.env || {})
    if (env.length) out.env = env
    if (c.cwd) out.cwd = c.cwd
  }
  return out
}

/** Où le connecteur sert, en anglais (modèle). */
function scopeText(c) {
  if (c.chat !== false && c.code !== false) return 'chat and Hector Code'
  if (c.chat !== false) return 'chat only'
  if (c.code !== false) return 'Hector Code only'
  return 'nowhere (chat and code both off)'
}

function toolNamesOf(c, conn) {
  if (!conn || conn.status !== 'connected') return []
  const { mcpToolName } = require('../code/tools/mcp')
  const used = new Set()
  return (conn.tools || []).filter((t) => typeof t?.name === 'string' && t.name.trim()).map((t) => mcpToolName(c.id, t.name.trim(), used))
}

/** Liste pour le modèle : connecteurs avec leur état, et le catalogue des services connus. */
function listView({ withCatalog = true } = {}) {
  const list = store.all().map((c) => {
    const view = store.publicView(c)
    return { ...describe(c), status: view.status, ...(view.error ? { error: view.error } : {}), ...(Number.isFinite(view.tools) ? { tools: view.tools } : {}) }
  })
  const out = { connectors: list }
  if (withCatalog) {
    const taken = new Set(store.all().map((c) => c.catalogId).filter(Boolean))
    out.catalog = catalog().catalog().map((e) => ({
      id: e.id, name: e.name, url: e.url, auth: e.auth, ...(e.category ? { category: e.category } : {}),
      ...(e.auth === 'token' ? { needs: e.tokenLabel || 'API key' } : {}), ...(taken.has(e.id) ? { added: true } : {}),
    }))
  }
  return out
}

// ---------------------------------------------------------------------------
// Définition demandée par le modèle

/**
 * Corps d'un nouveau connecteur à partir des arguments du modèle.
 * `input` : { name, url | command (+ args, env, cwd), transport, headers, oauth_client_id,
 * oauth_client_secret, oauth_scope, description, chat, code, catalog, api_key }.
 * `allowLocal` : faux dans le chat (le chat ne lance rien sur la machine).
 */
function buildNew(input, { allowLocal }) {
  const a = input || {}
  const flags = {}
  if (typeof a.chat === 'boolean') flags.chat = a.chat
  if (typeof a.code === 'boolean') flags.code = a.code
  if (typeof a.enabled === 'boolean') flags.enabled = a.enabled
  if (a.catalog) {
    const e = catalog().entry(String(a.catalog).trim())
    if (!e) throw new ConnectorError(`Unknown catalog service "${a.catalog}": use an id from the catalog list, or give url for a custom connector.`, 404)
    const body = { name: String(a.name || e.name).trim() || e.name, url: e.url, kind: 'remote', catalogId: e.id, description: e.description, ...flags }
    if (e.oauth) body.oauth = { ...e.oauth }
    if (e.auth === 'token') {
      const key = String(a.api_key ?? '').trim()
      if (!key) throw new ConnectorError(`${e.name} needs ${e.tokenLabel || 'an API key'}: ask the user for it, then pass it as api_key.`)
      body.headers = { [e.header || 'Authorization']: `${e.prefix ?? ''}${key}` }
    }
    if (e.auth === 'oauth-client') {
      if (!String(a.oauth_client_id ?? '').trim()) throw new ConnectorError(`${e.name} only accepts declared applications: the user must create an OAuth client at the service, then give its id (oauth_client_id) and secret (oauth_client_secret). Redirect URL to declare: ${oauth().redirectUrlFor(serverPort())}.`)
      body.oauth = { clientId: String(a.oauth_client_id).trim(), ...(a.oauth_client_secret ? { clientSecret: String(a.oauth_client_secret) } : {}), ...(a.oauth_scope ? { scope: String(a.oauth_scope) } : {}) }
    }
    if (e.oauth?.app && !oauth().appConfig(e.oauth.app)) {
      const app = oauth().APPS[e.oauth.app]?.name || e.oauth.app
      throw new ConnectorError(`${e.name} goes through the user's ${app} access, which is not set up yet. Ask the user to add ${e.name} once in Settings › Connectors (Add a connector › ${e.name}): HectorLLM guides the ${app} setup there.`, 409)
    }
    return body
  }
  const name = String(a.name ?? '').trim()
  if (!name) throw new ConnectorError('name is required (shown to the user, e.g. "Notion").')
  const url = typeof a.url === 'string' ? a.url.trim() : ''
  const command = typeof a.command === 'string' ? a.command.trim() : ''
  if (url && command) throw new ConnectorError('Give url (a remote MCP server) or command (a local one), not both.')
  const body = { name, ...flags }
  if (a.description) body.description = String(a.description).slice(0, 300)
  if (command) {
    if (!allowLocal) throw new ConnectorError('The chat only adds remote connectors (an https:// URL). A local MCP server (a command) is added in Hector Code, or by the user in Settings › Connectors.')
    body.kind = 'local'
    body.command = command
    body.args = Array.isArray(a.args) ? a.args.map(String) : typeof a.args === 'string' && a.args.trim() ? mcp().splitCommandLine(a.args) : []
    body.env = stringMap(a.env)
    if (a.cwd) body.cwd = String(a.cwd)
    return body
  }
  if (!url) throw new ConnectorError(allowLocal ? 'Give url (the remote MCP server address) or command (a local MCP server).' : 'url is required: the address of the remote MCP server (https://…, from the service documentation).')
  body.kind = 'remote'
  body.url = url
  if (a.transport) body.transport = String(a.transport).toLowerCase() === 'streamable-http' ? 'http' : String(a.transport).toLowerCase()
  body.headers = stringMap(a.headers)
  const clientId = String(a.oauth_client_id ?? '').trim()
  if (clientId || a.oauth_scope) body.oauth = { ...(clientId ? { clientId } : {}), ...(a.oauth_client_secret ? { clientSecret: String(a.oauth_client_secret) } : {}), ...(a.oauth_scope ? { scope: String(a.oauth_scope) } : {}) }
  return body
}

/**
 * Changement d'un connecteur existant : seuls les champs donnés changent (en-têtes et
 * variables d'environnement : la table entière, valeurs masquées gardées).
 */
function buildPatch(c, input, { allowLocal }) {
  const a = input || {}
  const patch = {}
  if (a.new_name !== undefined || a.rename !== undefined) patch.name = String(a.new_name ?? a.rename).trim()
  for (const k of ['chat', 'code', 'enabled']) if (typeof a[k] === 'boolean') patch[k] = a[k]
  if (a.description !== undefined) patch.description = String(a.description || '').slice(0, 300)
  if (c.kind === 'local' || a.command !== undefined) {
    if (!allowLocal) throw new ConnectorError('The chat cannot change a local connector (a command on this computer): the user changes it in Settings › Connectors, or Hector Code does.')
  }
  if (a.url !== undefined) {
    if (c.kind !== 'remote') throw new ConnectorError('This connector is local (a command): change command / args instead of url.')
    patch.url = String(a.url).trim()
  }
  if (a.transport !== undefined) patch.transport = String(a.transport).toLowerCase()
  if (a.headers !== undefined) patch.headers = stringMap(a.headers)
  if (a.command !== undefined) {
    if (c.kind !== 'local') throw new ConnectorError('This connector is remote (a URL): change url instead of command.')
    patch.command = String(a.command).trim()
  }
  if (a.args !== undefined) patch.args = Array.isArray(a.args) ? a.args.map(String) : typeof a.args === 'string' && a.args.trim() ? mcp().splitCommandLine(a.args) : []
  if (a.env !== undefined) patch.env = stringMap(a.env)
  if (a.cwd !== undefined) patch.cwd = String(a.cwd || '')
  if (a.oauth_client_id !== undefined || a.oauth_client_secret !== undefined || a.oauth_scope !== undefined) {
    const prev = c.oauth || {}
    patch.oauth = {
      ...(prev.app ? { app: prev.app } : {}),
      clientId: a.oauth_client_id !== undefined ? String(a.oauth_client_id || '').trim() : prev.clientId || '',
      clientSecret: a.oauth_client_secret !== undefined ? String(a.oauth_client_secret || '') : prev.clientSecret ? connectors.maskValue(prev.clientSecret) : '',
      scope: a.oauth_scope !== undefined ? String(a.oauth_scope || '') : prev.scope || '',
    }
  }
  if (!Object.keys(patch).length) throw new ConnectorError('Nothing to change: give the fields to change (url, headers, new_name, chat, code, enabled…).')
  return patch
}

/** Vérifie une définition sans l'enregistrer (mêmes règles que l'interface). */
function validateNew(body) {
  const list = store.all()
  if (list.length >= connectors.MAX_CONNECTORS) throw new ConnectorError(`${connectors.MAX_CONNECTORS} connectors at most: remove one first.`)
  return connectors.normalize(body, { taken: list.map((x) => x.id) })
}

function validatePatch(c, patch) {
  const list = store.all()
  return connectors.normalize(patch, { previous: c, taken: list.filter((x) => x.id !== c.id).map((x) => x.id) })
}

// ---------------------------------------------------------------------------
// Connexion et connexion du compte

/**
 * Connecte le connecteur ; si le service demande un compte, ouvre la connexion (onSignin
 * reçoit { url, name, id }) et attend le retour du navigateur (signal : arrêt du tour).
 * Résultat : { status, tools: [noms], error?, signin?: 'done' | 'timeout' | 'cancelled' | 'failed' }.
 */
async function connectNow(c, { signal, onSignin, waitForSignin = true } = {}) {
  await mcp().closeConnector(c.id)
  if (!connectors.activeIn(c, null)) return { status: 'disabled', tools: [] }
  let conn = await store.probe(c)
  const signedOut = () => conn?.status === 'connected' && conn.authAvailable && !oauth().authState(c).tokens
  const needsLogin = c.kind === 'remote' && (conn?.needsAuth || signedOut())
  if (!needsLogin) return result(c, conn)
  // Personne pour se connecter (tâche planifiée) : aucun parcours ouvert.
  if (!waitForSignin) return { status: 'needs_auth', tools: [], signin: 'required' }
  let flow
  try {
    flow = await oauth().beginFlow(c, { port: serverPort() })
  } catch (err) {
    return { status: 'needs_auth', tools: [], error: err.message, signin: 'failed' }
  }
  if (flow.authorized) {
    await mcp().closeConnector(c.id)
    conn = await store.probe(c)
    return result(c, conn)
  }
  try { onSignin?.({ id: c.id, name: c.name, url: flow.authorizationUrl }) } catch { /* affichage seulement */ }
  // Retour du navigateur : jetons enregistrés par la page de retour (endpoints/connectors.js).
  const deadline = Date.now() + timings.signinWaitMs
  while (!oauth().authState(c).tokens) {
    if (signal?.aborted) return { status: 'needs_auth', tools: [], signin: 'cancelled' }
    if (Date.now() > deadline) return { status: 'needs_auth', tools: [], signin: 'timeout' }
    // Parcours disparu sans jeton : refusé ou en erreur (la page de retour l'a dit à l'utilisateur).
    if (!oauth().authState(c).pending && !oauth().authState(c).tokens) {
      const why = oauth().flowError(c.id)
      return { status: 'needs_auth', tools: [], signin: 'failed', ...(why ? { error: why } : {}) }
    }
    await sleep(timings.pollMs, signal)
  }
  // Compte connecté : outils chargés (la page de retour relance aussi la connexion).
  const ready = Date.now() + timings.readyWaitMs
  for (;;) {
    conn = await store.probe(c)
    if (conn?.status === 'connected' && !signedOut()) return { ...result(c, conn), signin: 'done' }
    if (Date.now() > ready || signal?.aborted) return { ...result(c, conn), signin: 'done' }
    await sleep(timings.pollMs, signal)
  }
}

function result(c, conn) {
  const view = store.publicView(c, { conn })
  return { status: view.status, tools: toolNamesOf(c, conn), ...(view.error ? { error: view.error } : {}) }
}

/** Phrase pour le modèle après une connexion. */
function connectionText(c, r, { chat }) {
  const how = chat
    ? 'They are deferred: load the ones you need with tool_search (their names, or the connector name) before calling them.'
    : 'They are deferred: load the ones you need with ToolSearch (e.g. "select:NAME") before calling them.'
  if (r.status === 'connected') {
    const shown = r.tools.slice(0, TOOL_NAMES_SHOWN)
    const more = r.tools.length > shown.length ? `, … (${r.tools.length} in all)` : ''
    const usable = chat ? c.chat !== false : c.code !== false
    const where = usable ? how : `It is not available here (${scopeText(c)}).`
    return `Connected${r.signin === 'done' ? ' (the user signed in)' : ''}: ${r.tools.length} tool${r.tools.length === 1 ? '' : 's'}${shown.length ? ` — ${shown.join(', ')}${more}` : ''}. ${where}`
  }
  if (r.status === 'disabled') return 'The connector is disabled (enabled: false): it is saved but not connected.'
  if (r.signin === 'cancelled') return 'Sign-in interrupted (the turn was stopped). The connector is saved; the user can sign in later in Settings › Connectors (Connect).'
  if (r.signin === 'timeout') return `The user did not finish signing in within ${Math.round(timings.signinWaitMs / 60000)} minutes. The connector is saved: they can sign in later (Settings › Connectors › Connect), or ask you to try again.`
  if (r.signin === 'failed') return `Account sign-in failed${r.error ? `: ${r.error}` : ' or was refused in the browser'}. The connector is saved; tell the user, who can retry with Connect in Settings › Connectors.`
  if (r.signin === 'required') return 'The account must be signed in, and nobody can do it now: the user can connect it later in Settings › Connectors (Connect).'
  return `Connection failed: ${r.error || 'unknown error'}. The connector is saved; fix its definition (check the URL, the headers or the command) and try again.`
}

module.exports = {
  find, requireConnector, describe, scopeText, listView, buildNew, buildPatch, validateNew, validatePatch,
  connectNow, connectionText, serverPort, timings, TOOL_NAMES_SHOWN,
}
