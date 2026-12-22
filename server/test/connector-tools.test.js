'use strict'

// Connecteurs ajoutés par l'IA : outils du chat (connector_*) avec carte d'accord et attente
// de la connexion du compte, et McpConfig d'Hector Code (portée « connector »), contre le faux
// service OAuth (test/fixtures/fake-oauth-mcp.js).

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-connector-tools-test-'))
process.env.HECTOR_DATA_DIR = dir
const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const authStore = require('../models/connectorAuth')
const store = require('../utils/connectors/store')
const agent = require('../utils/connectors/agent')
const catalog = require('../utils/connectors/catalog')
const approvals = require('../utils/tools/approvals')
const mcp = require('../utils/code/mcp')
const { createApp } = require('../app')
const { runChat } = require('../utils/tools/run')
const { getTools } = require('../utils/tools')
const { McpConfig } = require('../utils/code/tools/mcpConfig')
const { startFakeOAuthMcp } = require('./fixtures/fake-oauth-mcp')

after(async () => {
  await mcp.closeAll()
  catalog._setEntries(null)
  getDb().close()
  assert.ok(path.basename(dir).startsWith('hector-connector-tools-test-'))
  fs.rmSync(dir, { recursive: true, force: true })
})

async function listen(t) {
  const server = createApp().listen(0, '127.0.0.1')
  await new Promise((r) => server.once('listening', r))
  t.after(async () => { server.closeAllConnections(); await new Promise((r) => server.close(r)) })
  const port = server.address().port
  // Adresse de retour OAuth des outils : le port réel du serveur.
  require('../utils/code/browser/url-policy').registerServerPort(port)
  return { port }
}

function reset() {
  settings.saveSettings({ connectors: [], tools: { ...settings.loadSettings().tools, enabled: true, mcpServers: [] } })
  for (const id of Object.keys(authStore._readAll())) authStore.remove(id)
}

/** Navigateur simulé : suit la page d'autorisation, puis la page de retour d'HectorLLM. */
async function signIn(url, port) {
  const back = new URL((await fetch(url, { redirect: 'manual' })).headers.get('location'))
  const res = await fetch(`http://127.0.0.1:${port}${back.pathname}${back.search}`)
  assert.equal(res.status, 200, await res.text())
}

/** Modèle scripté : une suite d'appels d'outils, puis « Fait. ». `check(round, tools)` contrôle. */
function scripted(steps) {
  let round = 0
  return {
    async streamChat({ tools, onToken }) {
      const step = steps[round++]
      if (!step) { onToken('Fait.'); return {} }
      if (step.expect) assert.ok(tools.some((t) => t.function.name === step.expect), `outil ${step.expect} chargé`)
      return { toolCalls: [{ id: `c${round}${Math.random().toString(36).slice(2, 7)}`, name: step.name, arguments: JSON.stringify(step.args || {}) }] }
    },
  }
}

function chat({ steps, conversationId, onTool, journal, scheduled = false }) {
  const cfg = settings.loadSettings()
  return runChat({ provider: scripted(steps), messages: [], tools: getTools(cfg), journal, context: { settings: cfg, getSettings: settings.loadSettings, deferredTools: true, conversationId, scheduled }, onToken() {}, onTool })
}

test('chat : connector_add demande l’accord, ouvre la connexion du compte et attend le retour', async (t) => {
  reset()
  const fake = await startFakeOAuthMcp()
  t.after(() => fake.close())
  t.after(() => mcp.closeAll())
  const { port } = await listen(t)
  const events = []
  const journal = []
  const run = chat({
    conversationId: 'conv-add',
    journal,
    steps: [
      { name: 'tool_search', args: { query: 'connector' } },
      { name: 'connector_add', expect: 'connector_add', args: { name: 'Wiki', url: fake.url, description: 'Le wiki de l’équipe.', reason: 'Pour lire vos pages.' } },
      { name: 'tool_search', args: { query: 'wiki' } },
      { name: 'mcp__wiki__whoami', expect: 'mcp__wiki__whoami' },
    ],
    onTool: (e) => {
      events.push(structuredClone(e))
      if (e.name !== 'connector_add') return
      if (e.status === 'approval') setImmediate(() => approvals.answer({ conversationId: 'conv-add', toolCallId: e.id, decision: 'once' }))
      if (e.status === 'signin') setImmediate(() => signIn(e.signin.url, port).catch((err) => console.error(err)))
    },
  })
  await run
  const add = events.filter((e) => e.name === 'connector_add')
  assert.deepEqual([...new Set(add.map((e) => e.status))], ['approval', 'running', 'signin', 'success'])
  const ask = add.find((e) => e.status === 'approval')
  assert.equal(ask.approval.kind, 'connector')
  assert.equal(ask.approval.action, 'add')
  assert.deepEqual([ask.approval.connector.id, ask.approval.connector.name, ask.approval.connector.kind, ask.approval.connector.chat, ask.approval.connector.code], ['wiki', 'Wiki', 'remote', true, true])
  assert.equal(ask.approval.reason, 'Pour lire vos pages.')
  const signin = add.find((e) => e.status === 'signin')
  assert.equal(signin.signin.open, true, 'page ouverte d’elle-même après l’accord')
  assert.match(signin.signin.url, /\/authorize\?/)
  const done = add.at(-1)
  assert.equal(done.approved, 'once')
  assert.equal(done.signin, undefined)
  assert.equal(done.result.status, 'connected')
  assert.ok(done.result.tools.includes('mcp__wiki__whoami'))
  assert.match(done.result.result, /^Connected \(the user signed in\): 3 tools/)
  // Le connecteur sert dans la même réponse.
  const who = events.filter((e) => e.name === 'mcp__wiki__whoami').at(-1)
  assert.equal(who.status, 'success')
  assert.equal(who.result.content, 'demo-user')
  assert.equal(store.get('wiki').description, 'Le wiki de l’équipe.')
  assert.ok(require('../utils/connectors/oauth').authState(store.get('wiki')).tokens)
})

test('chat : refus, secrets masqués, catalogue à clé, tâche planifiée, adresse invalide', async (t) => {
  reset()
  const fake = await startFakeOAuthMcp()
  t.after(() => fake.close())
  t.after(() => mcp.closeAll())
  await listen(t)

  // Refus : rien n'est créé, le modèle l'apprend.
  let events = []
  let journal = []
  await chat({
    conversationId: 'conv-deny', journal,
    steps: [{ name: 'tool_search', args: { query: 'connector_add' } }, { name: 'connector_add', args: { name: 'Wiki', url: fake.url } }],
    onTool: (e) => { events.push(structuredClone(e)); if (e.status === 'approval') setImmediate(() => approvals.answer({ conversationId: 'conv-deny', toolCallId: e.id, decision: 'deny' })) },
  })
  assert.equal(events.filter((e) => e.name === 'connector_add').at(-1).status, 'error')
  assert.match(journal.find((m) => m.role === 'tool' && m.name === 'connector_add').content, /refused to add this connector/)
  assert.deepEqual(store.all(), [])

  // Clé d'API : masquée à l'affichage et dans la carte, enregistrée telle quelle.
  events = []
  await chat({
    conversationId: 'conv-key',
    steps: [{ name: 'tool_search', args: { query: 'connector_add' } }, { name: 'connector_add', args: { name: 'Docs', url: 'http://127.0.0.1:9/mcp', headers: { Authorization: 'Bearer sk-secret-123456789' } } }],
    onTool: (e) => {
      events.push(structuredClone(e))
      // « Toujours » n'existe pas pour ces outils : traité comme une fois.
      if (e.status === 'approval') setImmediate(() => approvals.answer({ conversationId: 'conv-key', toolCallId: e.id, decision: 'always' }))
    },
  })
  assert.ok(!JSON.stringify(events).includes('sk-secret-123456789'), 'aucun secret dans les événements')
  const keyAsk = events.find((e) => e.status === 'approval')
  assert.deepEqual(keyAsk.arguments.headers, { Authorization: '••••' })
  assert.deepEqual(keyAsk.approval.connector.headers, ['Authorization'])
  assert.equal(events.at(-1).approved, 'once')
  assert.equal(store.get('docs').headers.Authorization, 'Bearer sk-secret-123456789')
  assert.notEqual(events.at(-1).result.status, 'connected', 'adresse fictive : échec de la connexion, connecteur gardé')

  // Catalogue : service à clé (clé demandée), puis ajout avec la clé.
  catalog._setEntries([{ id: 'keyed', name: 'Service à clé', url: 'https://keyed.example.com/mcp', auth: 'token', header: 'X-Api-Key', prefix: '', tokenLabel: 'Clé du service', category: 'Tests', description: 'Test.' }])
  t.after(() => catalog._setEntries(null))
  assert.throws(() => agent.buildNew({ catalog: 'keyed' }, { allowLocal: false }), /needs Clé du service: ask the user/)
  assert.throws(() => agent.buildNew({ catalog: 'inconnu' }, { allowLocal: false }), /Unknown catalog service/)
  assert.deepEqual(agent.buildNew({ catalog: 'keyed', api_key: 'k-1' }, { allowLocal: false }).headers, { 'X-Api-Key': 'k-1' })
  const listed = agent.listView()
  assert.deepEqual(listed.catalog.map((e) => [e.id, e.needs]), [['keyed', 'Clé du service']])
  assert.ok(!JSON.stringify(listed).includes('sk-secret'), 'liste sans secret')
  assert.deepEqual(listed.connectors.find((c) => c.id === 'docs').headers, ['Authorization'])

  // Le chat n'ajoute pas de connecteur local.
  assert.throws(() => agent.buildNew({ name: 'Local', command: 'npx' }, { allowLocal: false }), /only adds remote connectors/)
  assert.equal(agent.buildNew({ name: 'Local', command: 'npx', args: '-y pkg' }, { allowLocal: true }).kind, 'local')
  // Définition invalide : erreur au modèle, aucune carte.
  events = []
  journal = []
  await chat({ conversationId: 'conv-bad', journal, steps: [{ name: 'tool_search', args: { query: 'connector_add' } }, { name: 'connector_add', args: { name: 'X', url: 'http://example.com/mcp' } }], onTool: (e) => events.push(structuredClone(e)) })
  assert.ok(!events.some((e) => e.status === 'approval'))
  assert.match(journal.find((m) => m.name === 'connector_add').content, /https/)

  // Tâche planifiée : personne pour donner son accord.
  journal = []
  await chat({ conversationId: 'conv-sched', journal, scheduled: true, steps: [{ name: 'tool_search', args: { query: 'connector_add' } }, { name: 'connector_add', args: { name: 'Wiki', url: fake.url } }], onTool() {} })
  assert.match(journal.find((m) => m.name === 'connector_add').content, /needs the user's approval/)
  assert.equal(store.all().length, 1)
})

test('chat : connector_update, connector_connect (bouton, attente bornée) et connector_remove', async (t) => {
  reset()
  const fake = await startFakeOAuthMcp()
  t.after(() => fake.close())
  t.after(() => mcp.closeAll())
  const { port } = await listen(t)
  store.create({ name: 'Wiki', url: 'https://old.example.com/mcp' })

  // Modification : nouvelle adresse (accord, aperçu avant / après), puis connexion du compte.
  let events = []
  await chat({
    conversationId: 'conv-upd',
    steps: [{ name: 'tool_search', args: { query: 'connector_update' } }, { name: 'connector_update', args: { id: 'Wiki', url: fake.url, chat: true, code: false } }],
    onTool: (e) => {
      events.push(structuredClone(e))
      if (e.status === 'approval') setImmediate(() => approvals.answer({ conversationId: 'conv-upd', toolCallId: e.id, decision: 'once' }))
      if (e.status === 'signin') setImmediate(() => signIn(e.signin.url, port).catch((err) => console.error(err)))
    },
  })
  const ask = events.find((e) => e.status === 'approval')
  assert.equal(ask.approval.action, 'update')
  assert.equal(ask.approval.previous.url, 'https://old.example.com/mcp')
  assert.equal(ask.approval.connector.url, fake.url)
  assert.equal(ask.approval.connector.code, false)
  const updated = events.at(-1)
  assert.equal(updated.status, 'success')
  assert.equal(updated.result.status, 'connected')
  assert.equal(updated.result.available, 'chat only')
  assert.equal(store.get('wiki').code, false)

  // Reconnexion sans compte : bouton (pas d'ouverture automatique), attente bornée.
  require('../utils/connectors/oauth').logout(store.get('wiki'))
  const prev = { ...agent.timings }
  agent.timings.signinWaitMs = 600
  t.after(() => Object.assign(agent.timings, prev))
  events = []
  await chat({ conversationId: 'conv-conn', steps: [{ name: 'tool_search', args: { query: 'connector_connect' } }, { name: 'connector_connect', args: { id: 'wiki' } }], onTool: (e) => events.push(structuredClone(e)) })
  assert.ok(!events.some((e) => e.status === 'approval'), 'se connecter ne demande pas d’accord')
  assert.equal(events.find((e) => e.status === 'signin').signin.open, false)
  assert.match(events.at(-1).result.result, /did not finish signing in/)

  // Retrait : accord, puis connecteur et jetons oubliés.
  events = []
  await chat({
    conversationId: 'conv-rm',
    steps: [{ name: 'tool_search', args: { query: 'connector_remove' } }, { name: 'connector_remove', args: { id: 'wiki' } }],
    onTool: (e) => { events.push(structuredClone(e)); if (e.status === 'approval') setImmediate(() => approvals.answer({ conversationId: 'conv-rm', toolCallId: e.id, decision: 'once' })) },
  })
  assert.equal(events.find((e) => e.status === 'approval').approval.action, 'remove')
  assert.deepEqual(events.at(-1).result, { removed: { id: 'wiki', name: 'Wiki' } })
  assert.deepEqual(store.all(), [])
})

test('Hector Code : McpConfig ajoute, teste, modifie et retire un connecteur (accord, connexion du compte)', async (t) => {
  reset()
  const fake = await startFakeOAuthMcp()
  t.after(() => fake.close())
  t.after(() => mcp.closeAll())
  const { port } = await listen(t)
  const asked = []
  const progress = []
  let refreshed = 0
  const ctx = {
    mode: 'default',
    interact: { permission: async (p) => { asked.push(p); return { decision: 'allow' } } },
    progress: (d) => {
      progress.push(d)
      if (d.display?.signin) setImmediate(() => signIn(d.display.signin.url, port).catch((err) => console.error(err)))
    },
    refreshTools: async () => { refreshed++ },
  }
  const call = (input) => McpConfig.execute(McpConfig.normalize(input), ctx)

  const added = await call({ action: 'add', scope: 'connector', name: 'Wiki partagé', url: fake.url, code: true, chat: false, reason: 'Pour vos pages.' })
  assert.equal(asked[0].label, 'Connecteurs')
  assert.equal(asked[0].preview.scope, 'connector')
  assert.deepEqual(asked[0].preview.server, { name: 'Wiki partagé', type: 'http', url: fake.url, headers: [], enabled: true })
  assert.deepEqual(asked[0].preview.connector, { id: 'wiki-partage', chat: false, code: true })
  assert.equal(progress[0].display.signin.open, true)
  assert.match(added.output, /^Added the connector "Wiki partagé" \(id wiki-partage, available in Hector Code only/)
  assert.match(added.output, /Connected \(the user signed in\): 3 tools — mcp__wiki-partage__whoami/)
  assert.equal(added.display.status, 'connected')
  assert.equal(added.display.tools, 3)
  assert.equal(refreshed, 1)

  // La liste les montre avec leur nom ; test, désactivation et retrait par l'identifiant.
  const listed = await call({ action: 'list' })
  assert.match(listed.output, /- wiki-partage \(“Wiki partagé”\) \[connector\]/)
  const tested = await call({ action: 'test', name: 'wiki-partage' })
  assert.match(tested.output, /Connected: 3 tools/)
  const off = await call({ action: 'disable', name: 'wiki-partage' })
  assert.equal(off.display.status, 'disabled')
  assert.equal(store.get('wiki-partage').enabled, false)
  const renamed = await call({ action: 'update', scope: 'connector', name: 'wiki-partage', new_name: 'Wiki', enabled: true })
  assert.match(renamed.output, /Updated the connector "Wiki"/)
  assert.equal(asked.at(-1).preview.previous.name, 'Wiki partagé')

  // Refus, mode plan, agent sans utilisateur.
  ctx.interact.permission = async () => ({ decision: 'deny', feedback: 'Pas maintenant.' })
  const denied = await call({ action: 'remove', scope: 'connector', name: 'wiki-partage' })
  assert.match(denied.output, /denied this change.*Pas maintenant/)
  assert.equal(store.all().length, 1)
  await assert.rejects(McpConfig.execute({ action: 'remove', scope: 'connector', name: 'wiki-partage' }, { ...ctx, mode: 'plan' }), /Plan mode/)
  await assert.rejects(McpConfig.execute({ action: 'add', scope: 'connector', name: 'X', url: fake.url }, { mode: 'default' }), /Nobody can approve/)
  ctx.interact.permission = async (p) => { asked.push(p); return { decision: 'allow' } }
  const removed = await call({ action: 'remove', name: 'wiki-partage' })
  assert.match(removed.output, /Removed the connector "Wiki"/)
  assert.deepEqual(store.all(), [])

  // Connecteur local (commande) : permis dans Hector Code, aperçu « stdio ».
  asked.length = 0
  const local = await call({ action: 'add', scope: 'connector', name: 'Notes', command: process.execPath, args: [path.join(__dirname, 'fixtures', 'fake-mcp-server.js')], env: { NOTES_TOKEN: 'secret-local-1' } })
  assert.equal(asked[0].preview.server.type, 'stdio')
  assert.deepEqual(asked[0].preview.server.env, ['NOTES_TOKEN'])
  assert.ok(!JSON.stringify(asked).includes('secret-local-1'))
  assert.match(local.output, /Connected: \d+ tools/)
  assert.equal(store.get('notes').env.NOTES_TOKEN, 'secret-local-1')
})

test('connexion du compte : refus dans le navigateur rapporté, parcours « en cours » pendant l’échange, rien sans utilisateur', async (t) => {
  reset()
  const fake = await startFakeOAuthMcp()
  t.after(() => fake.close())
  t.after(() => mcp.closeAll())
  const { port } = await listen(t)
  const oauth = require('../utils/connectors/oauth')
  const c = store.create({ name: 'Wiki', url: fake.url })

  // Refus sur la page du service : l'attente s'arrête, la raison revient au modèle.
  const refused = await agent.connectNow(c, {
    onSignin: (s) => setImmediate(() => {
      const state = new URL(s.url).searchParams.get('state')
      fetch(`http://127.0.0.1:${port}/api/connectors/oauth/callback?state=${encodeURIComponent(state)}&error=access_denied`).catch(() => {})
    }),
  })
  assert.equal(refused.signin, 'failed')
  assert.match(refused.error, /autorisation refusée/)
  assert.match(agent.connectionText(c, refused, { chat: true }), /^Account sign-in failed: Connexion annulée par le service/)

  // Retour du navigateur : tant que le code s'échange, le parcours reste « en attente ».
  const flow = await oauth.beginFlow(c, { port })
  const back = new URL((await fetch(flow.authorizationUrl, { redirect: 'manual' })).headers.get('location'))
  const finishing = oauth.finishFlow({ state: back.searchParams.get('state'), code: back.searchParams.get('code') }, (id) => store.get(id))
  assert.equal(oauth.authState(c).pending, true, 'échange en cours : toujours en attente')
  assert.equal(oauth.authState(c).tokens, false)
  await finishing
  assert.deepEqual([oauth.authState(c).pending, oauth.authState(c).tokens], [false, true])
  assert.equal(oauth.flowError(c.id), null, 'un nouveau parcours efface l’ancien échec')

  // Sans utilisateur (tâche planifiée) : aucun parcours ouvert.
  oauth.logout(c)
  await mcp.closeConnector(c.id)
  const opened = []
  const later = await agent.connectNow(c, { waitForSignin: false, onSignin: (s) => opened.push(s) })
  assert.equal(later.signin, 'required')
  assert.deepEqual(opened, [])
  assert.equal(oauth.authState(c).pending, false)
  assert.match(agent.connectionText(c, later, { chat: true }), /nobody can do it now/)
})
