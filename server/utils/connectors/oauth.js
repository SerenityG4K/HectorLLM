'use strict'

// OAuth 2.1 des connecteurs distants (spécification d'autorisation de MCP) : découverte du
// serveur d'autorisation (RFC 9728 / RFC 8414), enregistrement dynamique du client
// (RFC 7591) sauf identifiant client fourni, code d'autorisation avec PKCE, rafraîchissement.
// Le protocole lui-même est celui du SDK MCP (`auth()`) ; ce module fournit le stockage et
// le parcours dans HectorLLM :
//
//   1. « Connecter » (POST /api/connectors/:id/connect) : beginFlow() prépare un parcours
//      (état aléatoire, adresse de retour sur ce serveur) et renvoie l'adresse d'autorisation,
//      que le client ouvre dans le navigateur de l'utilisateur ;
//   2. le serveur d'autorisation renvoie le navigateur sur
//      http://localhost:<port>/api/connectors/oauth/callback?code=…&state=… : finishFlow()
//      échange le code contre des jetons (enregistrés à part, models/connectorAuth.js) ;
//   3. les connexions du pool (utils/code/mcp.js) utilisent backgroundProvider() : il fournit
//      les jetons, les rafraîchit au besoin (via le transport du SDK), et signale seulement
//      qu'une connexion est requise quand il n'y a plus rien à rafraîchir (jamais de
//      navigateur ouvert sans action de l'utilisateur).
//
// Applications partagées (settings.connectorApps) : un service qui n'accepte que les
// applications déclarées chez lui (Google : Gmail, Drive, Agenda…) utilise un seul client
// OAuth, configuré une fois, pour tous ses connecteurs (`oauth.app`).

const crypto = require('node:crypto')
const store = require('../../models/connectorAuth')

const CALLBACK_PATH = '/api/connectors/oauth/callback'
// « localhost » comme Claude Code : la spécification MCP exige une adresse de retour
// « localhost » ou https, et c'est la forme que les serveurs d'autorisation acceptent.
const REDIRECT_HOST = 'localhost'
const FLOW_TTL_MS = 15 * 60 * 1000
const FETCH_TIMEOUT_MS = 20000

// Applications partagées connues : adresse de la configuration en une page chez l'éditeur.
const APPS = {
  google: {
    name: 'Google',
    setupUrl: 'https://console.cloud.google.com/auth/overview/personal?apis=ws,wsmcp,tasksmcp&clientType=desktop&isAgent=true',
    docs: 'https://developers.google.com/workspace/guides/configure-mcp-servers',
  },
}

let sdkAuth = null
function sdk() {
  if (!sdkAuth) sdkAuth = require('@modelcontextprotocol/sdk/client/auth.js')
  return sdkAuth
}

function redirectUrlFor(port) {
  return `http://${REDIRECT_HOST}:${Number(port) || 3001}${CALLBACK_PATH}`
}

function clientMetadata(connector, redirectUrl) {
  const confidential = !!connector.oauth?.clientSecret
  return {
    client_name: 'HectorLLM',
    // Application de bureau (spécification MCP, enregistrement dynamique) : l'adresse de
    // retour en boucle locale est alors acceptée.
    application_type: 'native',
    redirect_uris: [redirectUrl],
    grant_types: ['authorization_code', 'refresh_token'],
    response_types: ['code'],
    token_endpoint_auth_method: confidential ? 'client_secret_post' : 'none',
    ...(connector.oauth?.scope ? { scope: connector.oauth.scope } : {}),
  }
}

/**
 * Requêtes du protocole OAuth : délai borné ; hors de cette machine, https seulement (les
 * adresses viennent des métadonnées du serveur distant).
 */
function authFetch(connector) {
  const local = (() => { try { return require('./index').isLoopbackHost(new URL(connector.url).hostname) } catch { return false } })()
  return (input, init = {}) => {
    let target
    try { target = new URL(typeof input === 'string' || input instanceof URL ? input : input.url) } catch { return Promise.reject(new Error('Adresse OAuth invalide.')) }
    if (target.protocol !== 'https:' && !(local && target.protocol === 'http:' && require('./index').isLoopbackHost(target.hostname))) {
      return Promise.reject(new Error(`Adresse OAuth refusée (https attendu) : ${target.origin}`))
    }
    const signal = init.signal ? AbortSignal.any([init.signal, AbortSignal.timeout(FETCH_TIMEOUT_MS)]) : AbortSignal.timeout(FETCH_TIMEOUT_MS)
    return fetch(input, { ...init, signal })
  }
}

/** Stockage commun aux deux fournisseurs (jetons, client, découverte). */
class StoredProvider {
  constructor(connector) {
    this.connector = connector
    this.id = connector.id
    this.url = connector.url
  }

  entry() {
    return store.get(this.id, this.url)
  }

  patch(values) {
    store.update(this.id, this.url, values)
  }

  get clientMetadata() {
    return clientMetadata(this.connector, String(this.redirectUrl))
  }

  clientInformation() {
    const fixed = fixedClient(this.connector)
    if (fixed) return fixed
    return this.entry().client || undefined
  }

  saveClientInformation(info) {
    // Un client fourni par l'utilisateur (ou l'application partagée) n'est jamais remplacé.
    if (fixedClient(this.connector)) return
    this.patch({ client: info })
  }

  tokens() {
    return this.entry().tokens || undefined
  }

  saveTokens(tokens) {
    const previous = this.entry().tokens
    // Un rafraîchissement sans nouveau jeton de rafraîchissement garde l'ancien (RFC 6749 §6).
    const refresh = tokens.refresh_token || previous?.refresh_token
    this.patch({
      tokens: {
        ...tokens,
        ...(refresh ? { refresh_token: refresh } : {}),
        obtained_at: Date.now(),
        ...(Number.isFinite(tokens.expires_in) ? { expires_at: Date.now() + tokens.expires_in * 1000 } : {}),
      },
    })
  }

  saveDiscoveryState(state) {
    this.patch({ discovery: state })
  }

  discoveryState() {
    return this.entry().discovery || undefined
  }

  invalidateCredentials(scope) {
    const fields = {
      all: ['client', 'tokens', 'verifier', 'discovery'],
      client: ['client'],
      tokens: ['tokens'],
      verifier: ['verifier'],
      discovery: ['discovery'],
    }[scope] || []
    if (!fields.length) return
    this.patch(Object.fromEntries(fields.map((f) => [f, undefined])))
  }
}

/** Fournisseur des connexions du pool : jamais d'ouverture du navigateur. */
class BackgroundProvider extends StoredProvider {
  constructor(connector) {
    super(connector)
    this.authRequired = false
    this.authAttempted = false
    // Pas d'enregistrement de client en arrière-plan : il n'a lieu qu'à la demande de
    // l'utilisateur (« Connecter »). Sans client, le SDK s'arrête (connexion requise).
    this.saveClientInformation = undefined
  }

  discoveryState() {
    // Premier appel du SDK quand le serveur a répondu 401 : une authentification est en jeu.
    this.authAttempted = true
    return super.discoveryState()
  }

  clientInformation() {
    const info = super.clientInformation()
    if (!info) this.authRequired = true
    return info
  }

  // Le SDK traite l'absence d'adresse de retour comme un échange sans utilisateur
  // (client_credentials) : on donne celle de l'enregistrement (ou celle par défaut).
  get redirectUrl() {
    return this.entry().redirectUrl || redirectUrlFor(process.env.PORT || 3001)
  }

  // Une connexion de fond ne remplace pas le vérificateur d'un parcours en cours.
  saveCodeVerifier() {}

  codeVerifier() {
    return this.entry().verifier || ''
  }

  redirectToAuthorization() {
    this.authRequired = true
  }
}

/** Fournisseur d'un parcours lancé par l'utilisateur (« Connecter »). */
class FlowProvider extends StoredProvider {
  constructor(connector, redirectUrl, state) {
    super(connector)
    this._redirectUrl = redirectUrl
    this._state = state
    this.authorizationUrl = null
  }

  get redirectUrl() {
    return this._redirectUrl
  }

  state() {
    return this._state
  }

  clientInformation() {
    const info = super.clientInformation()
    // Client enregistré pour une autre adresse de retour (port changé) : nouvel enregistrement.
    if (info && !fixedClient(this.connector) && Array.isArray(info.redirect_uris) && !info.redirect_uris.includes(this._redirectUrl)) return undefined
    return info
  }

  saveClientInformation(info) {
    super.saveClientInformation(info)
    this.patch({ redirectUrl: this._redirectUrl })
  }

  saveCodeVerifier(verifier) {
    this.patch({ verifier, redirectUrl: this._redirectUrl })
  }

  codeVerifier() {
    const v = this.entry().verifier
    if (!v) throw new Error('Vérificateur PKCE introuvable : relancez la connexion.')
    return v
  }

  redirectToAuthorization(url) {
    this.authorizationUrl = decorateAuthorizationUrl(url).toString()
  }
}

/**
 * Client fixe d'un connecteur : le sien (Modifier › Avancé), sinon celui de l'application
 * partagée (`oauth.app`) ; undefined pour un enregistrement dynamique.
 */
function fixedClient(connector) {
  const o = connector?.oauth
  if (o?.clientId) return { client_id: o.clientId, ...(o.clientSecret ? { client_secret: o.clientSecret } : {}) }
  const app = o?.app ? appConfig(o.app) : null
  if (app?.clientId) return { client_id: app.clientId, ...(app.clientSecret ? { client_secret: app.clientSecret } : {}) }
  return undefined
}

/** Client OAuth d'une application partagée (réglages), ou null. */
function appConfig(name) {
  try {
    const apps = require('../../models/setting').loadSettings().connectorApps
    const a = apps && typeof apps === 'object' ? apps[name] : null
    return a && typeof a.clientId === 'string' && a.clientId ? a : null
  } catch {
    return null
  }
}

/**
 * Google ne donne un jeton de rafraîchissement qu'avec `access_type=offline` (et le redonne
 * à chaque consentement avec `prompt=consent`) : sans lui, il faudrait se reconnecter toutes
 * les heures.
 */
function decorateAuthorizationUrl(url) {
  const u = new URL(url.toString())
  if (u.hostname === 'accounts.google.com') {
    if (!u.searchParams.has('access_type')) u.searchParams.set('access_type', 'offline')
    if (!u.searchParams.has('prompt')) u.searchParams.set('prompt', 'consent')
  }
  return u
}

// ---------------------------------------------------------------------------
// Découverte : le serveur annonce-t-il OAuth ?

const advertised = new Map() // adresse → { at, value }
const ADVERTISED_TTL_MS = 10 * 60 * 1000

/**
 * Vrai si le serveur publie des métadonnées de ressource protégée (RFC 9728) qui désignent
 * un serveur d'autorisation. Certains services (Gmail…) répondent sans compte à
 * l'initialisation et à la liste des outils, mais exigent un jeton pour les appeler.
 */
async function advertisesOAuth(connector) {
  if (connector?.kind !== 'remote' || !connector.url) return false
  const hit = advertised.get(connector.url)
  if (hit && Date.now() - hit.at < ADVERTISED_TTL_MS) return hit.value
  let value = false
  try {
    const meta = await sdk().discoverOAuthProtectedResourceMetadata(connector.url, {}, authFetch(connector))
    value = Array.isArray(meta?.authorization_servers) && meta.authorization_servers.length > 0
  } catch {
    value = false
  }
  advertised.set(connector.url, { at: Date.now(), value })
  return value
}

// ---------------------------------------------------------------------------
// Parcours en cours

const flows = new Map() // état → { id, url, provider, createdAt }
// Parcours revenus du navigateur dont l'échange du code est en cours (id → nombre) : encore
// « en attente » pour qui suit la connexion (utils/connectors/agent.js).
const finishing = new Map()
// Dernier échec d'un parcours (refus dans le navigateur, échange refusé), par connecteur.
const flowErrors = new Map()

function sweepFlows(now = Date.now()) {
  for (const [state, f] of flows) if (now - f.createdAt > FLOW_TTL_MS) flows.delete(state)
}

function cancelFlows(id) {
  for (const [state, f] of flows) if (f.id === id) flows.delete(state)
}

function pendingFlow(id) {
  sweepFlows()
  for (const f of flows.values()) if (f.id === id) return f
  return null
}

/** Message lisible d'une erreur du protocole (sans jeton ni secret). */
function describeError(err) {
  const msg = String(err?.message || err || 'erreur inconnue')
  if (/dynamic client registration/i.test(msg)) {
    return 'Ce serveur n’accepte pas l’enregistrement automatique d’une application : indiquez l’identifiant client OAuth fourni par le service (Modifier › Avancé).'
  }
  if (/HTTP 404|not found|does not support|discovery/i.test(msg) && /metadata|discover/i.test(msg)) {
    return `Le serveur ne publie pas de configuration OAuth exploitable (${msg.slice(0, 200)}).`
  }
  if (/redirect_uri|redirect uri/i.test(msg)) {
    return `Adresse de retour refusée par le serveur d’autorisation (${msg.slice(0, 200)}). Si le service exige un client enregistré, déclarez-y l’adresse de retour indiquée dans Modifier › Avancé.`
  }
  if (/invalid_client/i.test(msg)) return 'Client OAuth refusé par le serveur : vérifiez l’identifiant et le secret (Modifier › Avancé).'
  if (/timeout|aborted/i.test(msg)) return 'Le serveur d’autorisation n’a pas répondu à temps.'
  return msg.slice(0, 400)
}

/**
 * Prépare la connexion d'un compte : renvoie { authorizationUrl } à ouvrir dans le
 * navigateur, ou { authorized: true } si des jetons valides ont pu être obtenus sans
 * l'utilisateur (rafraîchissement).
 */
async function beginFlow(connector, { port } = {}) {
  sweepFlows()
  cancelFlows(connector.id)
  flowErrors.delete(connector.id)
  const app = connector.oauth?.app
  if (app && !connector.oauth?.clientId && !appConfig(app)) {
    const name = APPS[app]?.name || app
    throw Object.assign(new Error(`Configurez d’abord votre accès ${name} (une seule fois, pour tous les services ${name}).`), { status: 409, code: `${app}_app_required` })
  }
  const state = crypto.randomBytes(24).toString('base64url')
  const redirectUrl = redirectUrlFor(port)
  const provider = new FlowProvider(connector, redirectUrl, state)
  let result
  try {
    // Portée choisie (catalogue ou Avancé) : prioritaire sur la liste complète du serveur.
    result = await sdk().auth(provider, { serverUrl: connector.url, ...(connector.oauth?.scope ? { scope: connector.oauth.scope } : {}), fetchFn: authFetch(connector) })
  } catch (err) {
    throw Object.assign(new Error(describeError(err)), { status: 502 })
  }
  if (result === 'AUTHORIZED') return { authorized: true }
  if (!provider.authorizationUrl) throw Object.assign(new Error('Le serveur n’a pas fourni d’adresse d’autorisation.'), { status: 502 })
  const target = new URL(provider.authorizationUrl)
  if (!['https:', 'http:'].includes(target.protocol)) throw Object.assign(new Error('Adresse d’autorisation invalide.'), { status: 502 })
  flows.set(state, { id: connector.id, url: connector.url, provider, createdAt: Date.now() })
  return { authorizationUrl: provider.authorizationUrl, redirectUrl, state }
}

/**
 * Termine un parcours au retour du navigateur.
 * `connectorFor(id)` relit le connecteur (il a pu changer pendant l'autorisation).
 * @returns {Promise<{ id: string }>}
 */
async function finishFlow({ state, code, error, errorDescription }, connectorFor) {
  sweepFlows()
  const flow = typeof state === 'string' ? flows.get(state) : null
  if (!flow) throw Object.assign(new Error('Demande de connexion inconnue ou expirée : relancez « Connecter » depuis HectorLLM.'), { status: 400 })
  flows.delete(state)
  finishing.set(flow.id, (finishing.get(flow.id) || 0) + 1)
  try {
    return await exchange(flow, { code, error, errorDescription }, connectorFor)
  } catch (err) {
    flowErrors.set(flow.id, err.message)
    throw err
  } finally {
    const n = (finishing.get(flow.id) || 1) - 1
    if (n > 0) finishing.set(flow.id, n)
    else finishing.delete(flow.id)
  }
}

async function exchange(flow, { code, error, errorDescription }, connectorFor) {
  if (error) {
    const why = error === 'access_denied' ? 'autorisation refusée' : String(errorDescription || error).slice(0, 300)
    throw Object.assign(new Error(`Connexion annulée par le service (${why}).`), { status: 400, id: flow.id })
  }
  if (typeof code !== 'string' || !code || code.length > 4096) throw Object.assign(new Error('Code d’autorisation manquant.'), { status: 400, id: flow.id })
  const connector = connectorFor(flow.id)
  if (!connector || connector.url !== flow.url) throw Object.assign(new Error('Le connecteur a été modifié ou retiré pendant l’autorisation.'), { status: 409, id: flow.id })
  flow.provider.connector = connector
  try {
    const result = await sdk().auth(flow.provider, { serverUrl: connector.url, authorizationCode: code, ...(connector.oauth?.scope ? { scope: connector.oauth.scope } : {}), fetchFn: authFetch(connector) })
    if (result !== 'AUTHORIZED') throw new Error('Échange du code refusé.')
  } catch (err) {
    throw Object.assign(new Error(describeError(err)), { status: 502, id: flow.id })
  }
  store.update(connector.id, connector.url, { verifier: undefined })
  return { id: flow.id }
}

/** Oublie les jetons d'un connecteur (déconnexion du compte). */
function logout(connector) {
  cancelFlows(connector.id)
  if (connector.url) store.update(connector.id, connector.url, { tokens: undefined, verifier: undefined })
}

/** État de l'authentification (sans secret) : { tokens, expiresAt, clientRegistered }. */
function authState(connector) {
  if (connector?.kind !== 'remote') return { tokens: false }
  const e = store.get(connector.id, connector.url)
  return {
    tokens: !!e.tokens?.access_token,
    ...(e.tokens?.expires_at ? { expiresAt: e.tokens.expires_at } : {}),
    refreshable: !!e.tokens?.refresh_token,
    clientRegistered: !!(fixedClient(connector) || e.client?.client_id),
    pending: !!pendingFlow(connector.id) || finishing.has(connector.id),
  }
}

/** Raison du dernier échec de connexion d'un compte (null s'il n'y en a pas). */
function flowError(id) {
  return flowErrors.get(id) || null
}

function backgroundProvider(connector) {
  return new BackgroundProvider(connector)
}

module.exports = {
  CALLBACK_PATH, APPS, redirectUrlFor, beginFlow, finishFlow, logout, authState, backgroundProvider, authFetch, describeError, pendingFlow, flowError,
  advertisesOAuth, appConfig, fixedClient, decorateAuthorizationUrl,
  _flows: flows, _advertised: advertised,
}
