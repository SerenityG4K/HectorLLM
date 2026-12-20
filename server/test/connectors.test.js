'use strict'

// Connecteurs : modèle (validation, masquage, migration), API REST, OAuth de bout en bout
// contre un faux service protégé (test/fixtures/fake-oauth-mcp.js), outils du chat avec
// demande d'accord, et intégration à Hector Code (politiques, /mcp).

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-connectors-test-'))
process.env.HECTOR_DATA_DIR = dir
const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const authStore = require('../models/connectorAuth')
const connectors = require('../utils/connectors')
const store = require('../utils/connectors/store')
const oauth = require('../utils/connectors/oauth')
const mcp = require('../utils/code/mcp')
const { createApp } = require('../app')
const { runChat } = require('../utils/tools/run')
const { getTools } = require('../utils/tools')
const { startFakeOAuthMcp } = require('./fixtures/fake-oauth-mcp')

after(async () => {
  await mcp.closeAll()
  getDb().close()
  assert.ok(path.basename(dir).startsWith('hector-connectors-test-'))
  fs.rmSync(dir, { recursive: true, force: true })
})

async function listen(t) {
  const server = createApp().listen(0, '127.0.0.1')
  await new Promise((r) => server.once('listening', r))
  t.after(async () => { server.closeAllConnections(); await new Promise((r) => server.close(r)) })
  const base = `http://127.0.0.1:${server.address().port}`
  const api = async (method, url, body) => {
    const res = await fetch(base + url, { method, headers: body ? { 'Content-Type': 'application/json' } : {}, body: body ? JSON.stringify(body) : undefined })
    const text = await res.text()
    let json = null
    try { json = JSON.parse(text) } catch { json = text }
    return { status: res.status, body: json }
  }
  return { base, api, port: server.address().port }
}

function reset() {
  settings.saveSettings({ connectors: [], tools: { ...settings.loadSettings().tools, mcpServers: [] } })
  for (const id of Object.keys(authStore._readAll())) authStore.remove(id)
}

test('modèle : identifiants, adresses, politiques, masquage et migration', () => {
  const c = connectors.normalize({ name: 'Google Drive', url: 'https://drive.example.com/mcp', headers: { Authorization: 'Bearer secret-123456' } })
  assert.equal(c.id, 'google-drive')
  assert.deepEqual([c.kind, c.transport, c.enabled, c.chat, c.code, c.readPolicy, c.writePolicy], ['remote', 'auto', true, true, true, 'allow', 'ask'])
  assert.equal(connectors.slug('Google Drive', ['google-drive']), 'google-drive-2')
  assert.equal(connectors.slug('Électricité'), 'electricite')
  assert.throws(() => connectors.normalize({ name: 'X', url: 'http://example.com/mcp' }), /https/)
  assert.ok(connectors.normalize({ name: 'Local', url: 'http://127.0.0.1:9000/mcp' }))
  assert.throws(() => connectors.normalize({ name: 'X', url: 'ftp://x' }), /http/)
  assert.throws(() => connectors.normalize({ name: 'X', id: 'Majuscule', url: 'https://x.org' }), /Identifiant/)
  assert.throws(() => connectors.normalize({ name: 'X', id: 'x', url: 'https://x.org' }, { taken: ['x'] }), (e) => e.status === 409)
  assert.equal(connectors.normalize({ name: 'X', url: 'https://x.org' }, { taken: ['x'] }).id, 'x-2')
  assert.throws(() => connectors.normalize({ name: 'X', kind: 'local' }), /Commande/)
  assert.throws(() => connectors.normalize({ name: 'X', url: 'https://x.org', writePolicy: 'maybe' }), /Politique/)
  assert.throws(() => connectors.normalize({ name: 'X', url: 'https://x.org', headers: { 'Bad Header': '1' } }), /En-têtes/)
  assert.throws(() => connectors.normalize({ name: 'X', url: 'https://x.org', oauth: { clientSecret: 's' } }), /identifiant du client/)
  // Masquage : jamais de secret, et le masque renvoyé tel quel garde la valeur.
  const m = connectors.masked({ ...c, oauth: { clientId: 'cid', clientSecret: 'very-secret-value' } })
  assert.equal(m.headers.Authorization, '••••3456')
  assert.equal(m.oauth.clientSecret, '••••alue')
  const kept = connectors.normalize({ ...m }, { previous: { ...c, oauth: { clientId: 'cid', clientSecret: 'very-secret-value' } } })
  assert.equal(kept.headers.Authorization, 'Bearer secret-123456')
  assert.equal(kept.oauth.clientSecret, 'very-secret-value')
  // Politiques : outil > catégorie ; lecture seule autorisée, écriture demandée par défaut.
  assert.equal(connectors.policyFor(c, 'read', true), 'allow')
  assert.equal(connectors.policyFor(c, 'write', false), 'ask')
  assert.equal(connectors.policyFor({ ...c, toolPolicies: { write: 'deny' } }, 'write', false), 'deny')
  assert.equal(connectors.hasStaticAuth(c), true)
  assert.equal(connectors.hasStaticAuth({ headers: { 'X-Trace': '1' } }), false)
  // Migration des anciens serveurs MCP du chat.
  const migrated = connectors.migrateLegacy({ tools: { mcpServers: [{ id: 'docs', url: 'https://docs.example.com/mcp', enabled: true, allowWrites: false, token: 'tok' }, { id: 'rw', url: 'https://rw.example.com/mcp', enabled: false, allowWrites: true }] }, connectors: [] })
  assert.equal(migrated.migrated, 2)
  assert.deepEqual(migrated.connectors.map((x) => [x.id, x.chat, x.code, x.writePolicy, x.enabled]), [['docs', true, false, 'deny', true], ['rw', true, false, 'ask', false]])
  assert.equal(migrated.connectors[0].headers.Authorization, 'Bearer tok')
  assert.equal(connectors.migrateLegacy({ tools: { mcpServers: [{ id: 'docs', url: 'https://docs.example.com/mcp' }] }, connectors: migrated.connectors }).migrated, 0, 'pas de doublon')
})

test('réglages : migration au chargement et au démarrage, connecteurs masqués et intouchables par /api/settings', async (t) => {
  reset()
  getDb().prepare('INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value')
    .run('app_settings', JSON.stringify({ ...settings.loadSettings(), connectors: [], tools: { ...settings.loadSettings().tools, mcpServers: [{ id: 'old', url: 'https://old.example.com/mcp', enabled: true, allowWrites: false, token: 'abcdefghijkl' }] } }))
  assert.deepEqual(settings.loadSettings().connectors.map((c) => c.id), ['old'])
  assert.deepEqual(settings.loadSettings().tools.mcpServers, [])
  store.migrateOnStartup()
  const raw = JSON.parse(getDb().prepare('SELECT value FROM settings WHERE key = ?').get('app_settings').value)
  assert.deepEqual([raw.tools.mcpServers.length, raw.connectors.length], [0, 1])
  const { api } = await listen(t)
  const got = await api('GET', '/api/settings')
  assert.equal(got.body.connectors[0].headers.Authorization, '••••ijkl')
  assert.ok(!JSON.stringify(got.body).includes('abcdefghijkl'))
  await api('POST', '/api/settings', { connectors: [] })
  assert.equal(settings.loadSettings().connectors.length, 1, 'POST /api/settings ignore les connecteurs')
  reset()
})

test('API : création, liste, catalogue, modification, politiques et retrait', async (t) => {
  reset()
  const { api, port } = await listen(t)
  const created = await api('POST', '/api/connectors', { name: 'Docs', url: 'https://docs.example.com/mcp', headers: { 'X-Api-Key': 'key-1234567890' }, catalogId: 'context7' })
  assert.equal(created.status, 201)
  assert.equal(created.body.connector.id, 'docs')
  assert.equal(created.body.connector.headers['X-Api-Key'], '••••7890')
  assert.equal(created.body.connector.auth.mode, 'headers')
  assert.equal(created.body.connector.status, 'disconnected')
  assert.equal((await api('POST', '/api/connectors', { name: 'Docs', id: 'docs', url: 'https://x.org' })).status, 409)
  assert.equal((await api('POST', '/api/connectors', { name: 'Bad', url: 'http://example.com' })).status, 400)
  const list = await api('GET', '/api/connectors')
  assert.equal(list.body.redirectUrl, `http://localhost:${port}/api/connectors/oauth/callback`)
  assert.ok(list.body.catalog.some((e) => e.id === 'notion' && e.auth === 'oauth' && e.url.startsWith('https://')))
  assert.ok(list.body.catalog.every((e) => ['oauth', 'oauth-client', 'token', 'google', 'none'].includes(e.auth)))
  assert.ok(!JSON.stringify(list.body).includes('key-1234567890'))
  // Modification : le masque garde le secret ; désactivation pour le chat.
  const patched = await api('PATCH', '/api/connectors/docs', { name: 'Docs internes', chat: false, headers: { 'X-Api-Key': '••••7890' } })
  assert.equal(patched.status, 200)
  assert.equal(store.get('docs').headers['X-Api-Key'], 'key-1234567890')
  assert.deepEqual([patched.body.connector.name, patched.body.connector.chat], ['Docs internes', false])
  // Renommage de l'identifiant : les jetons suivent.
  authStore.update('docs', 'https://docs.example.com/mcp', { tokens: { access_token: 'a' } })
  await api('PATCH', '/api/connectors/docs', { id: 'docs-2' })
  assert.equal(authStore.get('docs-2', 'https://docs.example.com/mcp').tokens.access_token, 'a')
  // Changement d'adresse : les jetons sont oubliés.
  await api('PATCH', '/api/connectors/docs-2', { url: 'https://docs2.example.com/mcp' })
  assert.deepEqual(authStore.get('docs-2', 'https://docs2.example.com/mcp'), {})
  // Politiques.
  const pol = await api('PUT', '/api/connectors/docs-2/policies', { writePolicy: 'deny', tools: { search: 'ask' } })
  assert.equal(pol.status, 200)
  assert.deepEqual([store.get('docs-2').writePolicy, store.get('docs-2').toolPolicies.search], ['deny', 'ask'])
  await api('PUT', '/api/connectors/docs-2/policies', { tools: { search: null } })
  assert.deepEqual(store.get('docs-2').toolPolicies, {})
  assert.equal((await api('PUT', '/api/connectors/docs-2/policies', { readPolicy: 'never' })).status, 400)
  // Connecteur local.
  const local = await api('POST', '/api/connectors', { name: 'Fichiers', kind: 'local', command: 'npx', args: ['-y', 'pkg'], env: { API_TOKEN: 'local-secret-xyz' } })
  assert.equal(local.body.connector.env.API_TOKEN, '••••-xyz')
  assert.equal(local.body.connector.auth.mode, 'none')
  // Retrait.
  assert.equal((await api('DELETE', '/api/connectors/docs-2')).status, 200)
  assert.equal((await api('GET', '/api/connectors/docs-2')).status, 404)
  assert.equal((await api('DELETE', '/api/connectors/docs-2')).status, 404)
  // Hôte non local refusé.
  const status = await new Promise((resolve, reject) => {
    require('node:http').get({ host: '127.0.0.1', port, path: '/api/connectors', headers: { Host: 'evil.example.com' } }, (res) => { res.resume(); resolve(res.statusCode) }).on('error', reject)
  })
  assert.equal(status, 403)
  reset()
})

test('OAuth de bout en bout : connexion requise, autorisation, jetons, outils, rafraîchissement et déconnexion', async (t) => {
  reset()
  const fake = await startFakeOAuthMcp()
  t.after(() => fake.close())
  t.after(() => mcp.closeAll())
  const { api, port } = await listen(t)
  await api('POST', '/api/connectors', { name: 'Wiki', url: fake.url })
  assert.equal(store.get('wiki').kind, 'remote')

  // Sans compte connecté : « connexion requise », et aucun client enregistré en arrière-plan.
  const probed = await api('GET', '/api/connectors/wiki?probe=1')
  assert.equal(probed.body.connector.status, 'needs_auth')
  assert.match(probed.body.connector.error, /Connecter/)
  assert.equal(fake.stats.registrations, 0)

  // « Connecter » : enregistrement dynamique (application native), adresse d'autorisation.
  const started = await api('POST', '/api/connectors/wiki/connect')
  assert.equal(started.status, 200, JSON.stringify(started.body))
  assert.ok(started.body.authorizationUrl, JSON.stringify(started.body))
  assert.equal(fake.stats.registrations, 1)
  assert.equal(fake.stats.rawRegistration.application_type, 'native')
  assert.equal(fake.stats.rawRegistration.client_name, 'HectorLLM')
  assert.deepEqual(fake.stats.lastRegistration.redirect_uris, [`http://localhost:${port}/api/connectors/oauth/callback`])
  const authUrl = new URL(started.body.authorizationUrl)
  assert.equal(authUrl.searchParams.get('code_challenge_method'), 'S256')
  assert.equal(authUrl.searchParams.get('redirect_uri'), `http://localhost:${port}/api/connectors/oauth/callback`)
  assert.ok(authUrl.searchParams.get('state'))
  assert.equal((await api('GET', '/api/connectors/wiki')).body.connector.auth.pending, true)

  // Le « navigateur » suit l'autorisation (consentement immédiat) puis revient sur HectorLLM.
  const consent = await fetch(authUrl, { redirect: 'manual' })
  assert.equal(consent.status, 302)
  const back = new URL(consent.headers.get('location'))
  assert.equal(back.pathname, '/api/connectors/oauth/callback')
  // État inconnu : refusé sans échange.
  const forged = await fetch(`http://127.0.0.1:${port}${back.pathname}?code=x&state=forged`)
  assert.equal(forged.status, 400)
  assert.match(await forged.text(), /inconnue ou expirée/)
  const page = await fetch(`http://127.0.0.1:${port}${back.pathname}${back.search}`)
  assert.equal(page.status, 200)
  const html = await page.text()
  assert.match(html, /Wiki est connecté/)
  assert.match(page.headers.get('content-security-policy'), /default-src 'none'/)
  assert.equal(fake.stats.tokens, 1)
  // Réutiliser l'état : refusé (usage unique).
  assert.equal((await fetch(`http://127.0.0.1:${port}${back.pathname}${back.search}`)).status, 400)

  // Jetons enregistrés à part, jamais exposés.
  const saved = authStore.get('wiki', fake.url)
  assert.ok(saved.tokens.access_token && saved.tokens.refresh_token && saved.client.client_id)
  assert.equal(saved.verifier, undefined, 'vérificateur PKCE effacé après usage')
  const listed = await api('GET', '/api/connectors?probe=1')
  assert.ok(!JSON.stringify(listed.body).includes(saved.tokens.access_token))
  assert.ok(!JSON.stringify(await api('GET', '/api/settings')).includes(saved.tokens.access_token))
  const wiki = listed.body.connectors.find((c) => c.id === 'wiki')
  assert.equal(wiki.status, 'connected', JSON.stringify(wiki))
  assert.equal(wiki.tools, 3)
  assert.equal(wiki.auth.tokens, true)
  assert.equal(wiki.server.name, 'fake-oauth')

  // Outils et politiques effectives.
  const tools = await api('GET', '/api/connectors/wiki/tools')
  assert.deepEqual(tools.body.tools.map((x) => [x.name, x.readOnly, x.policy, x.destructive]), [['whoami', true, 'allow', false], ['create_page', false, 'ask', false], ['delete_page', false, 'ask', true]])

  // Jeton d'accès périmé : rafraîchi sans l'utilisateur à la connexion suivante.
  fake.expireAccessTokens()
  await mcp.closeConnector('wiki')
  const refreshed = await api('GET', '/api/connectors/wiki?probe=1')
  assert.equal(refreshed.body.connector.status, 'connected', JSON.stringify(refreshed.body.connector))
  assert.equal(fake.stats.refreshes, 1)
  assert.notEqual(authStore.get('wiki', fake.url).tokens.access_token, saved.tokens.access_token)

  // « Connecter » avec des jetons valides : rien à ouvrir.
  const again = await api('POST', '/api/connectors/wiki/connect')
  assert.equal(again.body.authorizationUrl, undefined)
  assert.equal(again.body.connector.status, 'connected')
  assert.equal(fake.stats.registrations, 1)

  // Déconnexion : jetons oubliés, connexion requise de nouveau.
  const out = await api('POST', '/api/connectors/wiki/disconnect')
  assert.equal(out.body.connector.auth.tokens, false)
  assert.equal(authStore.get('wiki', fake.url).tokens, undefined)
  assert.equal((await api('GET', '/api/connectors/wiki?probe=1')).body.connector.status, 'needs_auth')
  reset()
})

test('OAuth : serveur sans enregistrement dynamique → message clair, identifiant client accepté', async (t) => {
  reset()
  const fake = await startFakeOAuthMcp({ dcr: false })
  t.after(() => fake.close())
  t.after(() => mcp.closeAll())
  const { api, port } = await listen(t)
  await api('POST', '/api/connectors', { name: 'Fermé', url: fake.url })
  const refused = await api('POST', '/api/connectors/ferme/connect')
  assert.equal(refused.status, 502)
  assert.match(refused.body.error, /identifiant client OAuth/)
  // Client déclaré chez l'éditeur (adresse de retour de HectorLLM) : le parcours aboutit.
  const redirect = `http://localhost:${port}/api/connectors/oauth/callback`
  fake.provider.clients.set('my-client', { client_id: 'my-client', redirect_uris: [redirect], token_endpoint_auth_method: 'none', grant_types: ['authorization_code', 'refresh_token'], response_types: ['code'] })
  await api('PATCH', '/api/connectors/ferme', { oauth: { clientId: 'my-client' } })
  const started = await api('POST', '/api/connectors/ferme/connect')
  assert.ok(started.body.authorizationUrl, JSON.stringify(started.body))
  assert.equal(new URL(started.body.authorizationUrl).searchParams.get('client_id'), 'my-client')
  const back = new URL((await fetch(started.body.authorizationUrl, { redirect: 'manual' })).headers.get('location'))
  assert.equal((await fetch(`http://127.0.0.1:${port}${back.pathname}${back.search}`)).status, 200)
  assert.equal((await api('GET', '/api/connectors/ferme?probe=1')).body.connector.status, 'connected')
  // Refus de l'utilisateur chez le service : page d'erreur, pas de jeton.
  await api('POST', '/api/connectors/ferme/disconnect')
  const second = await api('POST', '/api/connectors/ferme/connect')
  const state = new URL(second.body.authorizationUrl).searchParams.get('state')
  const denied = await fetch(`http://127.0.0.1:${port}/api/connectors/oauth/callback?error=access_denied&state=${state}`)
  assert.equal(denied.status, 400)
  assert.match(await denied.text(), /autorisation refusée/)
  assert.equal(authStore.get('ferme', fake.url).tokens, undefined)
  reset()
})

/** Fournisseur simulé : appelle tool_search puis l'outil voulu, puis répond. */
function scriptedProvider(toolName, args) {
  let round = 0
  return {
    async streamChat({ tools, onToken }) {
      round++
      if (round === 1) return { toolCalls: [{ id: `search${Math.random().toString(36).slice(2, 8)}`, name: 'tool_search', arguments: JSON.stringify({ query: 'wiki' }) }] }
      if (round === 2) {
        assert.ok(tools.some((t) => t.function.name === toolName), `outil ${toolName} chargé`)
        return { toolCalls: [{ id: `call${Math.random().toString(36).slice(2, 8)}`, name: toolName, arguments: JSON.stringify(args) }] }
      }
      onToken('Fait.')
      return {}
    },
  }
}

test('chat : outils du connecteur, accord demandé (une fois, toujours, refus), lecture seule et tâches planifiées', async (t) => {
  reset()
  const fake = await startFakeOAuthMcp()
  t.after(() => fake.close())
  t.after(() => mcp.closeAll())
  const { api } = await listen(t)
  await api('POST', '/api/connectors', { name: 'Wiki', url: fake.url, code: false })
  const started = await api('POST', '/api/connectors/wiki/connect')
  const back = new URL((await fetch(started.body.authorizationUrl, { redirect: 'manual' })).headers.get('location'))
  await fetch(`http://127.0.0.1:${new URL(started.body.authorizationUrl).searchParams.get('redirect_uri').split(':')[2].split('/')[0]}${back.pathname}${back.search}`)
  settings.saveSettings({ tools: { ...settings.loadSettings().tools, enabled: true } })
  const cfg = settings.loadSettings()
  const approvals = require('../utils/tools/approvals')

  // Lecture seule autorisée par défaut : pas de demande.
  let events = []
  await runChat({ provider: scriptedProvider('mcp__wiki__whoami', {}), messages: [], tools: getTools(cfg), context: { settings: cfg, getSettings: settings.loadSettings, deferredTools: true, conversationId: 'conv-a' }, onToken() {}, onTool: (e) => events.push(e) })
  const who = events.filter((e) => e.name === 'mcp__wiki__whoami')
  assert.deepEqual(who.map((e) => e.status), ['running', 'success'])
  assert.equal(who.at(-1).result.content, 'demo-user')
  assert.equal(who.at(-1).label, 'Wiki · whoami')

  // Écriture : demande d'accord, puis « autoriser une fois ».
  events = []
  const asked = new Promise((resolve) => {
    const run = runChat({ provider: scriptedProvider('mcp__wiki__create_page', { title: 'Plan' }), messages: [], tools: getTools(cfg), context: { settings: cfg, getSettings: settings.loadSettings, deferredTools: true, conversationId: 'conv-b' }, onToken() {},
      onTool: (e) => {
        events.push(structuredClone(e))
        if (e.status === 'approval') resolve({ event: e, run })
      } })
    run.catch(() => {})
  })
  const { event, run } = await asked
  assert.deepEqual(event.approval, { id: 'wiki', name: 'Wiki', tool: 'create_page', title: '', readOnly: false, destructive: false })
  assert.deepEqual(event.arguments, { title: 'Plan' })
  assert.equal(fake.stats.calls.filter((c) => c.name === 'create_page').length, 0, 'rien n’est exécuté avant l’accord')
  assert.deepEqual(approvals.pendingFor('conv-b'), [event.id])
  // Par l'API, comme l'interface.
  const { api: api2 } = { api }
  assert.equal((await api2('POST', '/api/tools/approve', { conversationId: 'conv-b', toolCallId: event.id, decision: 'maybe' })).status, 400)
  assert.equal((await api2('POST', '/api/tools/approve', { conversationId: 'conv-b', toolCallId: event.id, decision: 'once' })).status, 200)
  await run
  assert.equal((await api2('POST', '/api/tools/approve', { conversationId: 'conv-b', toolCallId: event.id, decision: 'once' })).status, 409, 'plus rien n’attend')
  const done = events.filter((e) => e.name === 'mcp__wiki__create_page').at(-1)
  assert.equal(done.status, 'success')
  assert.equal(done.approved, 'once')
  assert.equal(fake.stats.calls.filter((c) => c.name === 'create_page').length, 1)
  assert.equal(store.get('wiki').toolPolicies.create_page, undefined)

  // « Toujours autoriser » : la politique est retenue.
  const always = runChat({ provider: scriptedProvider('mcp__wiki__create_page', { title: 'Deux' }), messages: [], tools: getTools(cfg), context: { settings: cfg, getSettings: settings.loadSettings, deferredTools: true, conversationId: 'conv-c' }, onToken() {},
    onTool: (e) => { if (e.status === 'approval') setImmediate(() => approvals.answer({ conversationId: 'conv-c', toolCallId: e.id, decision: 'always' })) } })
  await always
  assert.equal(store.get('wiki').toolPolicies.create_page, 'allow')
  events = []
  await runChat({ provider: scriptedProvider('mcp__wiki__create_page', { title: 'Trois' }), messages: [], tools: getTools(cfg), context: { settings: cfg, getSettings: settings.loadSettings, deferredTools: true, conversationId: 'conv-d' }, onToken() {}, onTool: (e) => events.push(structuredClone(e)) })
  assert.ok(!events.some((e) => e.status === 'approval'), 'plus de demande')
  assert.equal(fake.stats.calls.filter((c) => c.name === 'create_page').length, 3)

  // Refus : l'outil n'est pas exécuté, le modèle reçoit l'erreur.
  events = []
  const journal = []
  await runChat({ provider: scriptedProvider('mcp__wiki__delete_page', { id: '1' }), messages: [], tools: getTools(cfg), context: { settings: cfg, getSettings: settings.loadSettings, deferredTools: true, conversationId: 'conv-e' }, journal, onToken() {},
    onTool: (e) => { events.push(structuredClone(e)); if (e.status === 'approval') setImmediate(() => approvals.answer({ conversationId: 'conv-e', toolCallId: e.id, decision: 'deny' })) } })
  assert.equal(events.filter((e) => e.name === 'mcp__wiki__delete_page').at(-1).status, 'error')
  assert.match(journal.find((m) => m.role === 'tool' && m.name === 'mcp__wiki__delete_page').content, /refusé par l’utilisateur/)
  assert.equal(fake.stats.calls.filter((c) => c.name === 'delete_page').length, 0)

  // Annulation du tour pendant la demande : rien n'est exécuté.
  const controller = new AbortController()
  const cancelled = runChat({ provider: scriptedProvider('mcp__wiki__delete_page', { id: '2' }), messages: [], tools: getTools(cfg), signal: controller.signal, context: { settings: cfg, getSettings: settings.loadSettings, deferredTools: true, conversationId: 'conv-f' }, onToken() {},
    onTool: (e) => { if (e.status === 'approval') setImmediate(() => controller.abort()) } })
  await assert.rejects(cancelled)
  assert.deepEqual(approvals.pendingFor('conv-f'), [])
  assert.equal(fake.stats.calls.filter((c) => c.name === 'delete_page').length, 0)

  // Tâche planifiée : une demande est impossible, l'appel est refusé avec une explication.
  events = []
  await runChat({ provider: scriptedProvider('mcp__wiki__delete_page', { id: '3' }), messages: [], tools: getTools(cfg), context: { settings: cfg, getSettings: settings.loadSettings, deferredTools: true, conversationId: 'conv-g', scheduled: true }, onToken() {}, onTool: (e) => events.push(structuredClone(e)) })
  assert.match(events.filter((e) => e.name === 'mcp__wiki__delete_page').at(-1).error, /tâche planifiée/)

  // Politique « jamais » : l'outil n'est même pas proposé.
  store.setToolPolicy('wiki', 'delete_page', 'deny')
  const found = await require('../utils/tools/mcp').discoverConnectors(settings.loadSettings(), 'wiki', {})
  assert.ok(!found.tools.some((x) => x.name === 'mcp__wiki__delete_page'))
  // Prompt : le connecteur est présenté au modèle.
  assert.match(require('../utils/tools/mcp').promptLine(settings.loadSettings()), /Wiki \(id "wiki"\)/)
  reset()
})

test('Hector Code : connecteurs dans /mcp et les outils, politiques appliquées, portée respectée', async (t) => {
  reset()
  const fake = await startFakeOAuthMcp()
  t.after(() => fake.close())
  t.after(() => mcp.closeAll())
  const { api, port } = await listen(t)
  await api('POST', '/api/connectors', { name: 'Wiki', url: fake.url, chat: false, readPolicy: 'allow', writePolicy: 'ask', toolPolicies: { create_page: 'allow', delete_page: 'deny' } })
  const started = await api('POST', '/api/connectors/wiki/connect')
  const back = new URL((await fetch(started.body.authorizationUrl, { redirect: 'manual' })).headers.get('location'))
  await fetch(`http://127.0.0.1:${port}${back.pathname}${back.search}`)
  const cfg = settings.loadSettings()
  const { loadDynamicTools } = require('../utils/code/tools/mcp')
  const tools = await loadDynamicTools({ settings: cfg, root: dir })
  const names = tools.map((x) => x.name)
  assert.deepEqual(names.filter((n) => n.startsWith('mcp__wiki__')).sort(), ['mcp__wiki__create_page', 'mcp__wiki__whoami'])
  const create = tools.find((x) => x.name === 'mcp__wiki__create_page')
  assert.equal(create.label, 'Wiki · create_page')
  assert.equal(create.permission().behavior, 'allow')
  const { decide } = require('../utils/code/permissions')
  assert.equal(decide({ tool: create, input: { title: 'x' }, ctx: { root: dir, mode: 'default' } }).behavior, 'allow')
  assert.equal(decide({ tool: create, input: { title: 'x' }, ctx: { root: dir, mode: 'plan' } }).behavior, 'deny', 'mode plan : écriture refusée')
  const out = await create.execute({ title: 'Code' }, {})
  assert.match(out.output, /Page « Code » créée/)
  // /mcp
  const md = mcp.statusMarkdown({ ...mcp.serverStatus({ settings: cfg, root: dir }), root: dir })
  assert.match(md, /\| wiki \| connecteur \(Wiki\) \| http \| connecté \| 3 \|/)
  // Portée : un connecteur réservé au chat n'apparaît pas dans Hector Code, et inversement.
  await api('PATCH', '/api/connectors/wiki', { chat: true, code: false })
  assert.ok(!(await loadDynamicTools({ settings: settings.loadSettings(), root: dir })).some((x) => x.name.startsWith('mcp__wiki__')))
  const chatFound = await require('../utils/tools/mcp').discoverConnectors(settings.loadSettings(), 'wiki', {})
  assert.ok(chatFound.tools.length >= 1)
  reset()
})

test('Google (accès partagé) : catalogue en un clic, service public qui exige un compte pour ses appels', async (t) => {
  reset()
  const catalog = require('../utils/connectors/catalog')
  const fake = await startFakeOAuthMcp({ dcr: false, publicList: true })
  t.after(() => fake.close())
  t.after(() => mcp.closeAll())
  t.after(() => catalog._setEntries(null))
  catalog._setEntries([
    { id: 'gwiki', name: 'G Wiki', url: fake.url, auth: 'google', category: 'Google', description: 'Wiki de test façon Google.', oauth: { app: 'google', scope: 'mcp' } },
    { id: 'public', name: 'Public', url: fake.url, auth: 'none', category: 'Documentation', description: 'Public.' },
    { id: 'keyed', name: 'À clé', url: fake.url, auth: 'token', category: 'Développement', description: 'Clé.' },
  ])
  const { api, port } = await listen(t)
  const redirect = `http://localhost:${port}/api/connectors/oauth/callback`

  // Le vrai catalogue propose Gmail, Drive et Agenda avec l'accès Google.
  catalog._setEntries(null)
  const real = catalog.catalog()
  for (const id of ['gmail', 'google-drive', 'google-calendar']) {
    const e = real.find((x) => x.id === id)
    assert.equal(e.auth, 'google', id)
    assert.equal(e.oauth.app, 'google')
    assert.match(e.url, /^https:\/\/\w+mcp\.googleapis\.com\/mcp\/v1$/)
  }
  assert.match(real.find((x) => x.id === 'gmail').oauth.scope, /gmail\.readonly/)
  catalog._setEntries([
    { id: 'gwiki', name: 'G Wiki', url: fake.url, auth: 'google', category: 'Google', description: 'Wiki de test façon Google.', oauth: { app: 'google', scope: 'mcp' } },
    { id: 'public', name: 'Public', url: fake.url, auth: 'none', category: 'Documentation', description: 'Public.' },
    { id: 'keyed', name: 'À clé', url: fake.url, auth: 'token', category: 'Développement', description: 'Clé.' },
  ])

  // Accès Google pas encore configuré : rien n'est créé, l'interface sait quoi proposer.
  const refused = await api('POST', '/api/connectors/catalog/gwiki')
  assert.equal(refused.status, 409)
  assert.equal(refused.body.code, 'google_app_required')
  assert.equal(store.all().length, 0)
  const listed = await api('GET', '/api/connectors')
  assert.deepEqual(listed.body.apps.google.configured, false)
  assert.match(listed.body.apps.google.setupUrl, /^https:\/\/console\.cloud\.google\.com\/auth\/overview\/personal\?.*clientType=desktop/)
  assert.equal((await api('POST', '/api/connectors/catalog/keyed')).status, 400, 'service à clé : formulaire')
  assert.equal((await api('POST', '/api/connectors/catalog/inconnu')).status, 404)

  // Accès Google : identifiant vérifié, secret exigé et masqué ensuite.
  assert.equal((await api('PUT', '/api/connectors/apps/google', { clientId: 'pas-google', clientSecret: 's' })).status, 400)
  assert.equal((await api('PUT', '/api/connectors/apps/google', { clientId: '123-abc.apps.googleusercontent.com' })).status, 400)
  const clientId = '123-abc.apps.googleusercontent.com'
  const saved = await api('PUT', '/api/connectors/apps/google', { clientId, clientSecret: 'GOCSPX-secret-de-test' })
  assert.equal(saved.status, 200)
  assert.deepEqual([saved.body.apps.google.configured, saved.body.apps.google.clientId, saved.body.apps.google.clientSecret], [true, clientId, '••••test'])
  assert.ok(!JSON.stringify(await api('GET', '/api/settings')).includes('GOCSPX-secret-de-test'))
  // Masque renvoyé tel quel : secret gardé.
  await api('PUT', '/api/connectors/apps/google', { clientId, clientSecret: '••••test' })
  assert.equal(settings.loadSettings().connectorApps.google.clientSecret, 'GOCSPX-secret-de-test')
  fake.provider.clients.set(clientId, { client_id: clientId, client_secret: 'GOCSPX-secret-de-test', redirect_uris: [redirect], token_endpoint_auth_method: 'client_secret_post', grant_types: ['authorization_code', 'refresh_token'], response_types: ['code'] })

  // Un clic : création, connexion (le service répond sans compte mais annonce OAuth), navigateur.
  const added = await api('POST', '/api/connectors/catalog/gwiki')
  assert.equal(added.status, 201, JSON.stringify(added.body))
  const id = added.body.connector.id
  assert.equal(id, 'g-wiki')
  assert.equal(added.body.connector.status, 'needs_auth', 'liste publique, mais appels réservés : compte à connecter')
  assert.ok(added.body.authorizationUrl)
  const auth = new URL(added.body.authorizationUrl)
  assert.equal(auth.searchParams.get('client_id'), clientId, 'client de l’accès partagé')
  assert.equal(auth.searchParams.get('scope'), 'mcp', 'portée du catalogue, pas toute la liste du serveur')
  assert.equal(fake.stats.registrations, 0, 'aucun enregistrement dynamique')
  // Avant la connexion : le chat ne propose pas ses outils (ils échoueraient).
  const before = await require('../utils/tools/mcp').discoverConnectors(settings.loadSettings(), 'whoami', {})
  assert.equal(before.tools.length, 0)
  assert.match(before.errors[0].error, /Connect/)
  // Navigateur : consentement, retour, page qui se ferme seule.
  const back = new URL((await fetch(added.body.authorizationUrl, { redirect: 'manual' })).headers.get('location'))
  assert.deepEqual(fake.stats.lastAuthorize.scopes, ['mcp'])
  const page = await fetch(`http://127.0.0.1:${port}${back.pathname}${back.search}`)
  const html = await page.text()
  assert.match(html, /G Wiki est connecté/)
  const csp = page.headers.get('content-security-policy')
  const nonce = /'nonce-([^']+)'/.exec(csp)[1]
  assert.ok(html.includes(`<script nonce="${nonce}">`) && html.includes('window.close()'), 'seul le script autorisé ferme l’onglet')
  assert.match(csp, /default-src 'none'/)
  const now = await api('GET', `/api/connectors/${id}?probe=1`)
  assert.equal(now.body.connector.status, 'connected', JSON.stringify(now.body.connector))
  const found = await require('../utils/tools/mcp').discoverConnectors(settings.loadSettings(), 'whoami', {})
  assert.equal((await found.tools[0].execute({}, {})).content, 'demo-user', 'appel avec le jeton')

  // Accès Google changé : jetons émis pour l'ancien client oubliés.
  await api('PUT', '/api/connectors/apps/google', { clientId: '456-def.apps.googleusercontent.com', clientSecret: 'autre' })
  assert.equal(authStore.get(id, fake.url).tokens, undefined)
  // Retiré : les connecteurs Google attendent de nouveau l'accès.
  await api('PUT', '/api/connectors/apps/google', { clientId: '' })
  assert.equal((await api('GET', '/api/connectors')).body.apps.google.configured, false)
  const again = await api('POST', `/api/connectors/${id}/connect`)
  assert.equal(again.status, 409)
  assert.equal(again.body.code, 'google_app_required')

  // Service public du catalogue : connecté sans compte, même s'il annonce OAuth.
  const pub = await api('POST', '/api/connectors/catalog/public')
  assert.equal(pub.status, 201)
  assert.equal(pub.body.connector.status, 'connected')
  assert.equal(pub.body.authorizationUrl, undefined)
  reset()
})

test('Google : l’adresse d’autorisation demande un jeton durable (access_type=offline)', () => {
  const { decorateAuthorizationUrl } = oauth
  const g = decorateAuthorizationUrl(new URL('https://accounts.google.com/o/oauth2/v2/auth?client_id=x&scope=a'))
  assert.equal(g.searchParams.get('access_type'), 'offline')
  assert.equal(g.searchParams.get('prompt'), 'consent')
  const kept = decorateAuthorizationUrl(new URL('https://accounts.google.com/o/oauth2/v2/auth?prompt=select_account'))
  assert.equal(kept.searchParams.get('prompt'), 'select_account')
  const other = decorateAuthorizationUrl(new URL('https://auth.example.com/authorize?client_id=x'))
  assert.equal(other.searchParams.get('access_type'), null)
})
