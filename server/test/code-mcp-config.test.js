'use strict'

// McpConfig (utils/code/tools/mcpConfig.js) : le modèle ajoute, modifie, active, désactive,
// teste et retire des serveurs MCP (réglages de l'utilisateur et .mcp.json du projet), chaque
// changement étant soumis à l'utilisateur ; secrets jamais montrés ; mode plan et agent sans
// canal interactif refusés ; tour complet du moteur : serveur ajouté pendant le tour, ses
// outils chargés par ToolSearch et appelés dans le même tour.
// Le faux serveur (fixtures/fake-mcp-server.js) tourne en vrai processus stdio.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-mcp-config-'))
process.env.HECTOR_DATA_DIR = testDir
const projDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-mcp-config-proj-'))

const { getDb } = require('../utils/database')
const store = require('../models/setting')
const sessions = require('../models/codeSession')
const engine = require('../utils/code/engine')
const registry = require('../utils/code/tools')
const mcp = require('../utils/code/mcp')
const { McpConfig } = require('../utils/code/tools/mcpConfig')

const FIXTURE = path.join(__dirname, 'fixtures', 'fake-mcp-server.js')

after(async () => {
  await mcp.closeAll()
  try { getDb().close() } catch { /* noop */ }
  for (const dir of [testDir, projDir]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

function ctxFor({ decision = 'allow', mode = 'default', interact = true, root = projDir } = {}) {
  const asked = []
  let refreshed = 0
  const ctx = {
    sessionId: 'sess-mcp-config', root, projectRoot: root, mode, asked,
    refreshTools: async () => { refreshed++ },
    get refreshed() { return refreshed },
  }
  if (interact) ctx.interact = { permission: async (req) => { asked.push(req); return { decision, ...(decision === 'deny' ? { feedback: 'Pas ce serveur.' } : {}) } } }
  return ctx
}

const run = (input, ctx) => McpConfig.execute(McpConfig.normalize(input), ctx)
const userServers = () => store.loadSettings().code.mcpServers

test('add (réglages) : demande à l’utilisateur sans secret, enregistre, connecte, liste les outils à charger', async () => {
  const ctx = ctxFor()
  const r = await run({ action: 'install', name: 'fake', command: process.execPath, args: [FIXTURE], env: { FAKE_API_KEY: 'sk-secret-123456' }, reason: 'Pour les notes du projet.' }, ctx)
  assert.equal(ctx.asked.length, 1)
  const req = ctx.asked[0]
  assert.equal(req.tool, 'McpConfig')
  assert.equal(req.preview.type, 'mcp_config')
  assert.equal(req.preview.action, 'add')
  assert.equal(req.preview.scope, 'user')
  assert.deepEqual(req.preview.server.env, ['FAKE_API_KEY'])
  assert.equal(req.reason, 'Pour les notes du projet.')
  assert.deepEqual(req.suggestions, [])
  assert.doesNotMatch(JSON.stringify(req), /sk-secret/)
  // Enregistré, avec la valeur réelle.
  const saved = userServers().find((s) => s.name === 'fake')
  assert.equal(saved.env.FAKE_API_KEY, 'sk-secret-123456')
  assert.equal(saved.type, 'stdio')
  assert.equal(ctx.refreshed, 1, 'outils du tour rechargés')
  // Connecté : outils nommés comme les appellera le modèle, à charger par ToolSearch.
  assert.match(r.output, /Connected: \d+ tools/)
  assert.match(r.output, /mcp__fake__echo/)
  assert.match(r.output, /ToolSearch/)
  assert.doesNotMatch(r.output + JSON.stringify(r.display), /sk-secret/)
  assert.equal(r.display.status, 'connected')
  assert.ok(r.display.toolNames.includes('echo'))

  // Déjà présent : refusé sans demande.
  await assert.rejects(run({ action: 'add', name: 'fake', command: 'node' }, ctxFor()), /already exists/)
  // Liste : le serveur, son état, sans valeur secrète.
  const list = await run({ action: 'list' }, ctxFor())
  assert.match(list.output, /- fake \[user settings\] stdio: .*fake-mcp-server\.js — connected, \d+ tools/)
  assert.doesNotMatch(list.output, /sk-secret/)
  // Test : reconnexion et outils.
  const t = await run({ action: 'check', name: 'fake' }, ctxFor())
  assert.match(t.output, /Connected/)
})

test('update, disable, enable, remove : chaque changement demandé ; refus respecté ; secrets gardés', async () => {
  // Refus : rien ne change.
  const denied = ctxFor({ decision: 'deny' })
  const r0 = await run({ action: 'update', name: 'fake', args: [FIXTURE, '--autre'] }, denied)
  assert.match(r0.output, /The user denied/)
  assert.match(r0.output, /Pas ce serveur\./)
  assert.deepEqual(userServers().find((s) => s.name === 'fake').args, [FIXTURE])

  // Modification d'un champ : le reste (dont le secret) est gardé.
  const ctx = ctxFor()
  const r1 = await run({ action: 'edit', name: 'fake', env: { FAKE_API_KEY: 'sk-secret-123456', AUTRE: '1' } }, ctx)
  assert.equal(ctx.asked[0].preview.action, 'update')
  assert.deepEqual(ctx.asked[0].preview.previous.env, ['FAKE_API_KEY'])
  assert.match(r1.output, /Updated the MCP server "fake"/)
  const s1 = userServers().find((s) => s.name === 'fake')
  assert.deepEqual(s1.args, [FIXTURE])
  assert.deepEqual(s1.env, { FAKE_API_KEY: 'sk-secret-123456', AUTRE: '1' })

  const off = await run({ action: 'disable', name: 'fake' }, ctxFor())
  assert.match(off.output, /Disabled/)
  assert.equal(userServers().find((s) => s.name === 'fake').enabled, false)
  assert.equal(off.display.status, 'disabled')
  const on = await run({ action: 'enable', name: 'fake' }, ctxFor())
  assert.equal(userServers().find((s) => s.name === 'fake').enabled, true)
  assert.match(on.output, /Connected/)

  const gone = await run({ action: 'delete', name: 'fake' }, ctxFor())
  assert.match(gone.output, /Removed/)
  assert.equal(userServers().some((s) => s.name === 'fake'), false)
  await assert.rejects(run({ action: 'test', name: 'fake' }, ctxFor()), /No MCP server named "fake"/)
})

test('portée projet : .mcp.json écrit au format de Claude Code et approuvé pour ce projet ; retrait', async () => {
  fs.writeFileSync(path.join(projDir, '.mcp.json'), JSON.stringify({ autre: true, mcpServers: { existant: { command: 'node', args: ['x.js'] } } }, null, 2))
  const ctx = ctxFor()
  const r = await run({ action: 'add', name: 'notes', scope: 'project', command: process.execPath, args: [FIXTURE] }, ctx)
  assert.equal(ctx.asked[0].preview.scope, 'project')
  const data = JSON.parse(fs.readFileSync(path.join(projDir, '.mcp.json'), 'utf8'))
  assert.equal(data.autre, true, 'autres clés gardées')
  assert.deepEqual(data.mcpServers.existant, { command: 'node', args: ['x.js'] })
  assert.deepEqual(data.mcpServers.notes, { type: 'stdio', command: process.execPath, args: [FIXTURE] })
  const decisions = store.loadSettings().code.mcpProjectServers
  assert.equal(Object.values(decisions)[0].notes, 'approved')
  assert.match(r.output, /approved for this project/)
  assert.match(r.output, /Connected/)
  // Un serveur du projet en attente d'approbation : « enable » le demande.
  const list = await run({ action: 'list' }, ctxFor())
  assert.match(list.output, /- existant \[project \.mcp\.json\] .* pending .*McpConfig \{"action": "enable"\}/)
  const approve = ctxFor()
  await run({ action: 'approve', name: 'existant' }, approve)
  assert.equal(approve.asked[0].preview.action, 'enable')
  assert.equal(Object.values(store.loadSettings().code.mcpProjectServers)[0].existant, 'approved')
  // Retrait.
  await run({ action: 'remove', name: 'notes' }, ctxFor())
  assert.equal(JSON.parse(fs.readFileSync(path.join(projDir, '.mcp.json'), 'utf8')).mcpServers.notes, undefined)
})

test('refus d’office : mode plan, agent sans canal interactif, nom ou définition invalides, connecteur', async () => {
  await assert.rejects(run({ action: 'add', name: 'x', command: 'node' }, ctxFor({ mode: 'plan' })), /Plan mode is active/)
  await assert.rejects(run({ action: 'add', name: 'x', command: 'node' }, ctxFor({ interact: false })), /Nobody can approve this change here/)
  await assert.rejects(run({ action: 'add', name: 'mauvais nom', command: 'node' }, ctxFor()), /name is required/)
  await assert.rejects(run({ action: 'add', name: 'x' }, ctxFor()), /Give command .* or url/)
  await assert.rejects(run({ action: 'add', name: 'x', url: 'ftp://exemple' }, ctxFor()), /invalide \(http ou https\)/)
  await assert.rejects(run({ action: 'add', name: 'x', scope: 'project', command: 'node' }, ctxFor({ root: null })), /no project folder/)
  await assert.rejects(run({ action: 'frobnicate', name: 'x' }, ctxFor()), /Unknown action/)
  // Mode plan : la liste reste permise.
  assert.match((await run({ action: 'list' }, ctxFor({ mode: 'plan' }))).output, /MCP servers|No MCP server/)
  // Registre : outil différé, trouvé par ToolSearch.
  const set = registry.buildToolset({ settings: { code: {} }, platform: process.platform, shellInfo: {}, root: projDir })
  assert.ok(set.tools.some((t) => t.name === 'McpConfig' && t.deferred))
})

// --- Tour complet du moteur -------------------------------------------------------------------

let seq = 0
function fakeProvider(script) {
  const calls = []
  let i = 0
  return {
    model: 'fake-model',
    baseUrl: `http://fake-mcp-config.test/${++seq}`,
    calls,
    async getContextLength() { return 65536 },
    async generateTitle() { return 'Titre' },
    async streamChat({ messages, tools = [], signal, onToken, onUsage }) {
      calls.push({ messages: JSON.parse(JSON.stringify(messages)), tools: tools.map((t) => t.function.name) })
      const step = script[i++]
      if (!step) throw new Error('Scénario épuisé')
      const r = typeof step === 'function' ? await step({ tools: tools.map((t) => t.function.name) }) : step
      const content = r.content || ''
      for (let k = 0; k < content.length; k += 7) {
        signal?.throwIfAborted()
        onToken(content.slice(k, k + 7))
      }
      onUsage?.({ promptTokens: 100, completionTokens: 10, totalTokens: 110 })
      return { toolCalls: (r.calls || []).map((c) => ({ id: '', name: c.name, arguments: JSON.stringify(c.args ?? {}) })) }
    },
  }
}

test('tour complet : serveur ajouté pendant le tour, ses outils chargés par ToolSearch et appelés aussitôt', async () => {
  const id = 'sess-mcp-config-turn'
  sessions.createSession({ id, root: projDir, mode: 'default', providerId: 'fake', model: 'fake-model' })
  const asked = []
  const events = []
  const settings = store.defaults()
  settings.code = { ...settings.code, toolSearch: 'always' }
  const provider = fakeProvider([
    ({ tools }) => {
      assert.ok(tools.includes('ToolSearch'))
      return { calls: [{ name: 'ToolSearch', args: { query: 'select:McpConfig' } }] }
    },
    ({ tools }) => {
      assert.ok(tools.includes('McpConfig'))
      return { calls: [{ name: 'McpConfig', args: { action: 'add', name: 'live', command: process.execPath, args: [FIXTURE] } }] }
    },
    () => ({ calls: [{ name: 'ToolSearch', args: { query: 'select:mcp__live__echo' } }] }),
    ({ tools }) => {
      assert.ok(tools.includes('mcp__live__echo'), 'outil du serveur ajouté pendant le tour')
      return { calls: [{ name: 'mcp__live__echo', args: { text: 'bonjour' } }] }
    },
    { content: 'Serveur ajouté et essayé.' },
  ])
  const result = await engine.runTurn({
    sessionId: id,
    provider,
    settings,
    input: { userMessageId: 'u-live', assistantMessageId: 'a-live', text: 'Ajoute le serveur MCP de notes.', display: 'Ajoute le serveur MCP de notes.', kind: 'prompt', images: [] },
    emit: (e) => events.push(e),
    interact: { permission: async (req) => { asked.push(req); return { decision: 'allow' } } },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.deepEqual(asked.map((r) => r.tool), ['McpConfig', 'mcp__live__echo'])
  const ends = events.filter((e) => e.type === 'tool_end')
  assert.deepEqual(ends.map((e) => e.status), ['success', 'success', 'success', 'success'], JSON.stringify(ends.map((e) => e.error || e.output || e.display).slice(-2)).slice(0, 1500))
  assert.deepEqual(ends[3].display.content, [{ type: 'text', text: 'echo: bonjour' }])
  assert.ok(userServers().some((s) => s.name === 'live'))
})
