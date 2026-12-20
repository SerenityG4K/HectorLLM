'use strict'

// Lecture et écriture des connecteurs dans les réglages (settings.connectors), et vue
// publique avec leur état de connexion. Les routes (endpoints/connectors.js) et le menu des
// outils du chat passent par ici ; aucune réponse ne contient de secret.

const settings = require('../../models/setting')
const authStore = require('../../models/connectorAuth')
const connectors = require('./index')
const { ConnectorError } = connectors

function mcp() {
  return require('../code/mcp')
}

function all() {
  return connectors.list(settings.loadSettings())
}

function get(id) {
  const c = connectors.find(settings.loadSettings(), id)
  if (!c) throw new ConnectorError(`Connecteur « ${id} » introuvable.`, 404)
  return c
}

function save(list) {
  settings.saveSettings({ connectors: list })
}

/** Crée un connecteur ; renvoie sa configuration complète. */
function create(input) {
  const list = all()
  if (list.length >= connectors.MAX_CONNECTORS) throw new ConnectorError(`${connectors.MAX_CONNECTORS} connecteurs au plus.`)
  const c = connectors.normalize(input, { taken: list.map((x) => x.id) })
  save([...list, c])
  return c
}

/**
 * Modifie un connecteur (champs absents conservés, secrets masqués gardés). Un changement
 * d'adresse oublie les jetons ; un changement d'identifiant les suit.
 */
async function update(id, patch) {
  const list = all()
  const index = list.findIndex((c) => c.id === id)
  if (index === -1) throw new ConnectorError(`Connecteur « ${id} » introuvable.`, 404)
  const previous = list[index]
  const next = connectors.normalize(patch, { previous, taken: list.filter((_, i) => i !== index).map((c) => c.id) })
  list[index] = next
  save(list)
  if (next.id !== previous.id) authStore.rename(previous.id, next.id)
  if (next.kind !== 'remote' || next.url !== previous.url || JSON.stringify(next.oauth || null) !== JSON.stringify(previous.oauth || null)) {
    authStore.remove(next.id)
    require('./oauth').logout(previous)
  }
  await mcp().closeConnector(previous.id)
  return next
}

async function remove(id) {
  const list = all()
  const c = list.find((x) => x.id === id)
  if (!c) throw new ConnectorError(`Connecteur « ${id} » introuvable.`, 404)
  save(list.filter((x) => x.id !== id))
  require('./oauth').logout(c)
  authStore.remove(id)
  await mcp().closeConnector(id)
}

/** Politiques des outils : { readPolicy?, writePolicy?, tools?: { nom: politique|null } }. */
function setPolicies(id, { readPolicy, writePolicy, tools } = {}) {
  const list = all()
  const index = list.findIndex((c) => c.id === id)
  if (index === -1) throw new ConnectorError(`Connecteur « ${id} » introuvable.`, 404)
  const c = list[index]
  const toolPolicies = { ...(c.toolPolicies || {}) }
  if (tools !== undefined) {
    if (!tools || typeof tools !== 'object' || Array.isArray(tools)) throw new ConnectorError('Politiques des outils invalides.')
    for (const [name, p] of Object.entries(tools)) {
      if (p === null || p === '' || p === 'default') delete toolPolicies[name]
      else toolPolicies[name] = p
    }
  }
  const next = connectors.normalize({ ...c, ...(readPolicy !== undefined ? { readPolicy } : {}), ...(writePolicy !== undefined ? { writePolicy } : {}), toolPolicies }, { previous: c, taken: list.filter((_, i) => i !== index).map((x) => x.id) })
  list[index] = next
  save(list)
  return next
}

/** Politique d'un seul outil (« Toujours autoriser » depuis une demande du chat). */
function setToolPolicy(id, tool, policy) {
  return setPolicies(id, { tools: { [tool]: policy } })
}

// ---------------------------------------------------------------------------
// Vue publique

function spec(c) {
  return mcp().resolveServers({ settings: { connectors: [c] } }).specs.find((s) => s.source === 'connector')
}

function connection(c) {
  const s = spec(c)
  return s ? mcp().findConnection(s) : null
}

/** Connecteur vu par l'interface : configuration masquée, état, authentification, outils. */
function publicView(c, { conn = undefined } = {}) {
  const live = conn === undefined ? connection(c) : conn
  const s = spec(c)
  let status = 'disconnected'
  let error = null
  if (!connectors.activeIn(c, null)) status = 'disabled'
  else if (s?.configError) { status = 'error'; error = s.configError }
  else if (live?.status === 'connected' && live.authAvailable && !require('./oauth').authState(c).tokens) {
    status = 'needs_auth'
    error = 'Connexion au compte requise : cliquez sur « Connecter ».'
  } else if (live?.status === 'connected') status = 'connected'
  else if (live?.status === 'connecting') status = 'connecting'
  else if (live?.status === 'error') { status = live.needsAuth ? 'needs_auth' : 'error'; error = live.error }
  const oauth = require('./oauth')
  const auth = oauth.authState(c)
  const view = {
    ...connectors.masked(c),
    status,
    ...(error ? { error } : {}),
    auth: { mode: c.kind === 'local' ? 'none' : connectors.hasStaticAuth(c) ? 'headers' : 'oauth', ...auth },
    tools: live?.status === 'connected' ? live.tools.length : null,
  }
  if (live?.status === 'connected') {
    if (live.serverInfo?.name) view.server = { name: String(live.serverInfo.name).slice(0, 200), version: String(live.serverInfo.version || '').slice(0, 50) }
    if (live.instructions) view.instructions = String(live.instructions).slice(0, 2000)
  }
  return view
}

/** Outils d'un connecteur connecté, avec leur politique effective. */
function toolsView(c, conn) {
  if (!conn || conn.status !== 'connected') return []
  return conn.tools.filter((t) => t && typeof t.name === 'string').map((t) => {
    const readOnly = t.annotations?.readOnlyHint === true
    const own = c.toolPolicies?.[t.name]
    return {
      name: t.name,
      title: String(t.title || t.annotations?.title || '').slice(0, 200),
      description: String(t.description || '').replace(/\s+/g, ' ').trim().slice(0, 600),
      readOnly,
      destructive: t.annotations?.destructiveHint === true && !readOnly,
      policy: connectors.policyFor(c, t.name, readOnly),
      custom: connectors.POLICIES.includes(own),
    }
  })
}

/**
 * Connecte un connecteur (attente bornée) : utile pour afficher son état réel et ses outils.
 * Une connexion en échec est retentée.
 */
async function probe(c, { waitMs = 15000 } = {}) {
  if (!connectors.activeIn(c, null)) return null
  const s = spec(c)
  if (!s || s.configError) return null
  // Réglages complets : la synchronisation du pool ne doit pas fermer les autres connexions.
  const { all: conns } = await mcp().connectServers({ settings: settings.loadSettings(), scope: 'any', quiet: true, waitMs, only: (x) => x.source === 'connector' && x.name === c.id })
  return conns.find((x) => x.source === 'connector' && x.name === c.id) || null
}

// ---------------------------------------------------------------------------
// Applications OAuth partagées (Google…)

function apps() {
  return connectors.publicApps(settings.loadSettings())
}

/**
 * Enregistre (ou retire, sans identifiant) le client d'une application partagée. Un client
 * changé invalide les jetons des connecteurs qui l'utilisent (émis pour l'ancien).
 */
async function setApp(name, input) {
  const current = settings.loadSettings()
  const all = { ...(current.connectorApps && typeof current.connectorApps === 'object' ? current.connectorApps : {}) }
  const previous = all[name] || null
  const next = connectors.normalizeApp(name, input, previous)
  if (next) all[name] = next
  else delete all[name]
  settings.saveSettings({ connectorApps: all })
  if (previous?.clientId !== next?.clientId || previous?.clientSecret !== next?.clientSecret) {
    for (const c of connectors.list(settings.loadSettings()).filter((x) => x.oauth?.app === name && !x.oauth?.clientId)) {
      require('./oauth').logout(c)
      authStore.update(c.id, c.url, { client: undefined })
      await mcp().closeConnector(c.id)
    }
  }
  return apps()
}

/** Persiste au démarrage la migration des anciens serveurs MCP du chat. */
function migrateOnStartup() {
  const current = settings.loadSettings()
  const { getDb } = require('../database')
  const row = getDb().prepare('SELECT value FROM settings WHERE key = ?').get('app_settings')
  let stored = {}
  try { stored = row ? JSON.parse(row.value) : {} } catch { stored = {} }
  if (Array.isArray(stored?.tools?.mcpServers) && stored.tools.mcpServers.length) {
    settings.saveSettings({ connectors: current.connectors, tools: { mcpServers: [] } })
    console.log(`[connecteurs] ${stored.tools.mcpServers.length} serveur(s) MCP du chat convertis en connecteurs.`)
  }
}

module.exports = { all, get, create, update, remove, setPolicies, setToolPolicy, publicView, toolsView, probe, connection, migrateOnStartup, apps, setApp }
