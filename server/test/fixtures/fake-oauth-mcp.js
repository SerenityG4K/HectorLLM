'use strict'

// Faux service MCP protégé par OAuth 2.1, pour les tests des connecteurs. Une seule origine :
//   - serveur d'autorisation du SDK (mcpAuthRouter) : métadonnées RFC 8414 et RFC 9728,
//     enregistrement dynamique, /authorize (consentement immédiat : redirection avec le code),
//     /token (code avec PKCE, rafraîchissement) ;
//   - point MCP Streamable HTTP (/mcp, sans état) protégé par un jeton Bearer.
//
// `stats` compte les enregistrements de clients et les jetons émis ; `expireAccessTokens()`
// périme les jetons d'accès (le rafraîchissement reste possible).
//
// Options : `dcr: false` (pas d'enregistrement dynamique : client déclaré, comme Google),
// `publicList: true` (initialisation et liste des outils sans jeton, appels réservés aux
// comptes connectés, comme Gmail).

const http = require('node:http')
const crypto = require('node:crypto')
const express = require('express')
const { mcpAuthRouter, getOAuthProtectedResourceMetadataUrl } = require('@modelcontextprotocol/sdk/server/auth/router.js')
const { requireBearerAuth } = require('@modelcontextprotocol/sdk/server/auth/middleware/bearerAuth.js')
const { InvalidTokenError, InvalidGrantError } = require('@modelcontextprotocol/sdk/server/auth/errors.js')
const { Server } = require('@modelcontextprotocol/sdk/server/index.js')
const { StreamableHTTPServerTransport } = require('@modelcontextprotocol/sdk/server/streamableHttp.js')
const { ListToolsRequestSchema, CallToolRequestSchema } = require('@modelcontextprotocol/sdk/types.js')

class Provider {
  constructor(stats, { dcr = true } = {}) {
    this.stats = stats
    this.clients = new Map()
    this.codes = new Map()
    this.access = new Map()
    this.refresh = new Map()
    const self = this
    this.clientsStore = {
      getClient: async (id) => self.clients.get(id),
      ...(dcr ? {
        registerClient: async (meta) => {
          self.stats.registrations++
          self.stats.lastRegistration = meta
          const client = { ...meta, client_id: crypto.randomUUID(), client_id_issued_at: Math.floor(Date.now() / 1000) }
          self.clients.set(client.client_id, client)
          return client
        },
      } : {}),
    }
  }

  async authorize(client, params, res) {
    if (!client.redirect_uris.includes(params.redirectUri)) throw new Error('Unregistered redirect_uri')
    this.stats.lastAuthorize = { clientId: client.client_id, scopes: params.scopes || [], redirectUri: params.redirectUri }
    const code = crypto.randomUUID()
    this.codes.set(code, { client, params })
    const target = new URL(params.redirectUri)
    target.searchParams.set('code', code)
    if (params.state !== undefined) target.searchParams.set('state', params.state)
    res.redirect(target.toString())
  }

  async challengeForAuthorizationCode(_client, code) {
    const data = this.codes.get(code)
    if (!data) throw new InvalidGrantError('Invalid authorization code')
    return data.params.codeChallenge
  }

  issue(clientId) {
    const access = crypto.randomUUID()
    const refresh = crypto.randomUUID()
    this.access.set(access, { clientId, expiresAt: Date.now() + 3600000 })
    this.refresh.set(refresh, clientId)
    this.stats.tokens++
    return { access_token: access, token_type: 'bearer', expires_in: 3600, refresh_token: refresh }
  }

  async exchangeAuthorizationCode(client, code) {
    const data = this.codes.get(code)
    if (!data || data.client.client_id !== client.client_id) throw new InvalidGrantError('Invalid authorization code')
    this.codes.delete(code)
    return this.issue(client.client_id)
  }

  async exchangeRefreshToken(client, refreshToken) {
    if (this.refresh.get(refreshToken) !== client.client_id) throw new InvalidGrantError('Invalid refresh token')
    this.refresh.delete(refreshToken)
    this.stats.refreshes++
    return this.issue(client.client_id)
  }

  async verifyAccessToken(token) {
    const data = this.access.get(token)
    if (!data || data.expiresAt < Date.now()) throw new InvalidTokenError('Invalid or expired token')
    return { token, clientId: data.clientId, scopes: [], expiresAt: Math.floor(data.expiresAt / 1000) }
  }
}

function mcpServer(stats) {
  const server = new Server({ name: 'fake-oauth', version: '1.0.0' }, { capabilities: { tools: {} }, instructions: 'Fake OAuth-protected server.' })
  server.setRequestHandler(ListToolsRequestSchema, async () => ({
    tools: [
      { name: 'whoami', description: 'Returns the signed-in account.', inputSchema: { type: 'object', properties: {} }, annotations: { readOnlyHint: true } },
      { name: 'create_page', description: 'Creates a page.', inputSchema: { type: 'object', properties: { title: { type: 'string' } }, required: ['title'] } },
      { name: 'delete_page', description: 'Deletes a page.', inputSchema: { type: 'object', properties: { id: { type: 'string' } }, required: ['id'] }, annotations: { destructiveHint: true } },
    ],
  }))
  server.setRequestHandler(CallToolRequestSchema, async (req) => {
    stats.calls.push({ name: req.params.name, arguments: req.params.arguments })
    if (req.params.name === 'whoami') return { content: [{ type: 'text', text: 'demo-user' }] }
    if (req.params.name === 'create_page') return { content: [{ type: 'text', text: `Page « ${req.params.arguments.title} » créée.` }] }
    return { content: [{ type: 'text', text: 'Supprimée.' }] }
  })
  return server
}

/** Démarre le service ; renvoie { url, base, stats, provider, expireAccessTokens, close }. */
async function startFakeOAuthMcp({ dcr = true, publicList = false } = {}) {
  const stats = { registrations: 0, tokens: 0, refreshes: 0, calls: [], lastRegistration: null, rawRegistration: null }
  const app = express()
  const server = http.createServer(app)
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const base = `http://127.0.0.1:${server.address().port}`
  const mcpUrl = new URL('/mcp', base)
  const provider = new Provider(stats, { dcr })
  // Corps brut de l'enregistrement (le routeur du SDK ne garde que les champs qu'il connaît).
  app.post('/register', express.json(), (req, _res, next) => { stats.rawRegistration = req.body; next() })
  app.use(mcpAuthRouter({ provider, issuerUrl: new URL(base), resourceServerUrl: mcpUrl, scopesSupported: ['mcp'] }))
  const bearer = requireBearerAuth({ verifier: provider, resourceMetadataUrl: getOAuthProtectedResourceMetadataUrl(mcpUrl) })
  const PUBLIC = ['initialize', 'notifications/initialized', 'tools/list']
  const guard = (req, res, next) => (publicList && PUBLIC.includes(req.body?.method) ? next() : bearer(req, res, next))
  app.post('/mcp', express.json(), guard, async (req, res) => {
    const s = mcpServer(stats)
    const transport = new StreamableHTTPServerTransport({ sessionIdGenerator: undefined })
    res.on('close', () => { transport.close().catch(() => {}); s.close().catch(() => {}) })
    await s.connect(transport)
    await transport.handleRequest(req, res, req.body)
  })
  app.get('/mcp', (_req, res) => res.status(405).end())
  app.delete('/mcp', (_req, res) => res.status(405).end())
  return {
    url: mcpUrl.toString(),
    base,
    stats,
    provider,
    expireAccessTokens() { for (const v of provider.access.values()) v.expiresAt = 0 },
    async close() { server.closeAllConnections(); await new Promise((r) => server.close(r)) },
  }
}

module.exports = { startFakeOAuthMcp }
