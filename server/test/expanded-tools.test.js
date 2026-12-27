'use strict'
const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-expanded-test-'))
process.env.HECTOR_DATA_DIR = dir
const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const conversations = require('../models/conversation')
const memory = require('../models/memoryFiles')
const memoryLog = require('../models/memoryLog')
const { registry, getTools, validateArguments, definition, validateSettings } = require('../utils/tools')
const { workspace, safePath } = require('../utils/tools/storage')
const { runChat } = require('../utils/tools/run')
const { discoverConnectors } = require('../utils/tools/mcp')
const mcpPool = require('../utils/code/mcp')
const { webFetch, extractPage, imageSearch, collectUrls } = require('../utils/tools/web')
const { createApp } = require('../app')
const fixtures = require('./widget-fixtures')
const cfg = () => ({ ...settings.defaults(), tools: { ...settings.defaults().tools, enabled: true, weather: true, places: true } })
const tool = (name) => registry.find((t) => t.name === name)
const execute = (name, args, ctx = {}) => tool(name).execute(validateArguments(tool(name), args), { settings: cfg(), conversationId: 'files', state: {}, ...ctx })
const call = (name, args = {}) => ({ name, arguments: JSON.stringify(args) })
async function serve(t, handler) {
  const server = http.createServer(handler)
  await new Promise((r) => server.listen(0, '127.0.0.1', r))
  t.after(async () => { server.closeAllConnections(); await new Promise((r) => server.close(r)) })
  return `http://127.0.0.1:${server.address().port}`
}
async function body(req) { const chunks = []; for await (const c of req) chunks.push(c); return JSON.parse(Buffer.concat(chunks)) }
after(() => { getDb().close(); assert.equal(path.dirname(path.resolve(dir)), path.resolve(os.tmpdir())); assert.ok(path.basename(dir).startsWith('hector-expanded-test-')); fs.rmSync(dir, { recursive: true, force: true }) })

test('catalogue complet : schémas valides et tous les widgets produisent des données structurées', () => {
  const names = registry.filter((t) => !t.legacy).map((t) => t.name)
  assert.equal(new Set(names).size, names.length)
  // 39 outils + 3 outils de tâches planifiées (schedule_create, schedule_list, schedule_delete)
  // + 5 outils de connecteurs (connector_list, connector_add, connector_update, connector_remove, connector_connect)
  // + 9 outils du navigateur intégré (browser_navigate, browser_read_page, browser_find, browser_action,
  // browser_form_input, browser_page_text, browser_listen, browser_javascript, browser_tabs) + run_code.
  assert.equal(names.length, 57)
  for (const n of ['schedule_create', 'schedule_list', 'schedule_delete', 'connector_list', 'connector_add', 'connector_update', 'connector_remove', 'connector_connect']) assert.ok(names.includes(n), n)
  const Ajv = require('ajv'); const ajv = new Ajv({ strict: false })
  for (const t of registry) ajv.compile(definition(t).function.parameters)
  for (const [name, args] of Object.entries(fixtures)) {
    const result = execute(name, args, { state: { designRead: true } })
    assert.ok(result.widget.type, name)
  }
  assert.throws(() => execute('quiz_display_v0', { ...fixtures.quiz_display_v0, questions: [{ ...fixtures.quiz_display_v0.questions[0], correct_index: 4 }] }), /choix/)
  assert.throws(() => execute('comparison_card_display_v0', { ...fixtures.comparison_card_display_v0, criteria: [{ label: 'Test', values: ['A', 'B', 'C'] }] }), /valeur/)
  assert.throws(() => execute('visualize_show_widget', fixtures.visualize_show_widget), /read_me/)
})

test('fichiers : création exclusive, remplacement unique, lecture numérotée et isolement', () => {
  execute('create_file', { path: 'outputs/note.txt', content: 'Bonjour\nBonjour\nFin' })
  assert.throws(() => execute('create_file', { path: 'outputs/note.txt', content: 'écrasé' }), /EEXIST/)
  assert.throws(() => execute('str_replace', { path: 'outputs/note.txt', old_str: 'Bonjour', new_str: 'non' }), /exactement une/)
  execute('str_replace', { path: 'outputs/note.txt', old_str: 'Fin', new_str: '$& terminé' })
  const read = execute('view', { path: 'outputs/note.txt', start_line: 2, end_line: 3 })
  assert.equal(read.content, '2: Bonjour\n3: $& terminé')
  const presented = execute('present_files', { paths: ['outputs/note.txt'] })
  assert.match(presented.files[0].url, /api\/artifacts/)
  for (const p of ['../secret', 'a/../../secret', 'C:/Windows/win.ini', '/etc/passwd', 'a\\b', 'NUL', 'a:stream', 'trail.']) assert.throws(() => safePath(workspace('files'), p))
  assert.throws(() => execute('view', { path: 'outputs/note.txt' }, { conversationId: 'another' }), /ENOENT/)
  fs.linkSync(safePath(workspace('files'), 'outputs/note.txt'), path.join(workspace('files'), 'linked.txt'))
  assert.throws(() => execute('view', { path: 'linked.txt' }), /liens physiques/)
  fs.unlinkSync(path.join(workspace('files'), 'linked.txt'))
})

test('mémoire multifichier : cycle complet, lecture groupée, annulation avec détection de conflit', () => {
  execute('memory_write', { path: 'projects/hector.md', content: 'Première note' })
  execute('memory_append', { path: 'projects/hector.md', line: 'Seconde note' })
  execute('memory_str_replace', { path: 'projects/hector.md', old_str: 'Seconde', new_str: 'Dernière' })
  assert.equal(execute('memory_read', { paths: ['projects/hector.md', 'missing.md'] }).files[0].content, 'Première note\nDernière note\n')
  assert.ok(execute('memory_list', {}).entries.some((f) => f.path === 'projects/hector.md' && f.modifiedAt && f.size))
  const edit = memoryLog.readLog().at(-1)
  execute('memory_append', { path: 'projects/hector.md', line: 'Ajout récent' })
  const conflict = memoryLog.undoEntry(edit.id)
  assert.equal(conflict.reverted, 0)
  assert.equal(memoryLog.readLog().find((e) => e.id === edit.id).undone, false)
  execute('memory_delete', { path: 'projects/hector.md' })
  assert.equal(memory.read('projects/hector.md'), null)
  memoryLog.undoEntry(memoryLog.readLog().at(-1).id)
  assert.match(memory.read('projects/hector.md'), /Ajout récent/)
  assert.throws(() => execute('memory_write', { path: '../secret.md', content: 'x' }))
})

test('découverte : un outil différé est refusé avant chargement puis exécuté', async () => {
  let round = 0; const events = []; const journal = []
  const provider = { async streamChat({ tools, onToken }) {
    round++
    if (round === 1) { assert.ok(!tools.some((t) => t.function.name === 'create_file')); return { toolCalls: [call('create_file', { path: 'deferred.txt', content: 'interdit' }), call('tool_search', { query: 'create_file' })] } }
    if (round === 2) { assert.ok(tools.some((t) => t.function.name === 'create_file')); return { toolCalls: [call('create_file', { path: 'deferred.txt', content: 'autorisé' })] } }
    onToken('Fait.'); return {}
  } }
  await runChat({ provider, tools: getTools(cfg()), context: { settings: cfg(), deferredTools: true, conversationId: 'deferred' }, messages: [], journal, onToken() {}, onTool: (e) => events.push(e) })
  assert.match(events[0].error, /différé/)
  assert.equal(fs.readFileSync(safePath(workspace('deferred'), 'deferred.txt'), 'utf8'), 'autorisé')
  assert.equal(journal.filter((m) => m.role === 'tool').length, 3)
})

test('historique : recherche ancrée, fenêtre temporelle et clôture conservée', async () => {
  conversations.createConversation({ id: 'past', title: 'Ancien projet' })
  for (let i = 0; i < 5; i++) conversations.addMessage({ id: `past${i}`, conversationId: 'past', role: i % 2 ? 'assistant' : 'user', content: i === 2 ? 'repère unique' : 'Autre message' })
  assert.equal(execute('conversation_search', { query: 'repère' }).results[0].messageId, 'past2')
  assert.equal(execute('read_conversation', { conversation_id: 'past', message_id: 'past2', before: 1, after: 1 }).messages.length, 3)
  assert.ok(execute('recent_chats', {}).conversations.some((c) => c.id === 'past'))
  assert.throws(() => execute('recent_chats', { since: 'invalid' }), /dates/)
  const journal = []
  await runChat({ provider: { async streamChat() { return { toolCalls: [call('end_conversation', { message: 'À bientôt.' }), call('create_file', { path: 'never.txt', content: 'x' })] } } }, messages: [], tools: getTools(cfg()), context: { settings: cfg(), conversationId: 'past' }, journal, onToken() {} })
  assert.ok(conversations.getConversation('past').closedAt)
  assert.equal(conversations.getConversation('past').messages.length, 5)
  assert.equal(journal.at(-1).content, 'À bientôt.')
  assert.ok(!fs.existsSync(safePath(workspace('past'), 'never.txt')))
  assert.equal(conversations.forkConversation({ sourceId: 'past', throughMessageId: 'past2', newId: 'past-fork' }).closedAt, null)
})

test('API : choix persisté, téléchargements confinés, conversation clôturée et origine externe', async (t) => {
  const url = await serve(t, createApp())
  conversations.createConversation({ id: 'answer' })
  conversations.addMessage({ id: 'answer-a', conversationId: 'answer', role: 'assistant' })
  conversations.updateMessageTools('answer', 'answer-a', [{ id: 'choice', name: 'ask_user_input_v0', status: 'success', result: execute('ask_user_input_v0', fixtures.ask_user_input_v0) }], [])
  const payload = { conversationId: 'answer', messageId: 'answer-a', toolCallId: 'choice', answer: 'Réponse courte' }
  const post = (route, data) => fetch(url + route, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) })
  const answer = await post('/api/tools/answer', payload)
  assert.equal(answer.status, 200); assert.match((await answer.json()).prompt, /Réponse courte/)
  assert.equal((await post('/api/tools/answer', payload)).status, 409)
  execute('create_file', { path: 'report.txt', content: 'Rapport exact' }, { conversationId: 'answer' })
  const download = await fetch(url + '/api/artifacts/answer?path=report.txt')
  assert.match(download.headers.get('content-disposition'), /attachment/)
  assert.equal(await download.text(), 'Rapport exact')
  assert.equal((await fetch(url + '/api/artifacts/answer?path=..%2Fsecret')).status, 400)
  assert.equal((await fetch(url + '/api/settings', { headers: { Origin: 'https://untrusted.example' } })).status, 403)
  conversations.closeConversation('answer')
  assert.equal((await post('/api/chat', { conversationId: 'answer', providerId: 'lmstudio', model: 'test', userContent: 'test', userMessageId: 'closed-u', assistantMessageId: 'closed-a' })).status, 409)
})

test('web : provenance obligatoire, extraction intégrale et recherche de cinq images', async (t) => {
  await assert.rejects(webFetch({ url: 'https://example.com/unseen' }, { knownUrls: new Set() }), /pas encore apparue/)
  assert.ok(collectUrls('Lien : https://example.com/a.').has('https://example.com/a'))
  const content = 'Texte complet. '.repeat(3000)
  assert.equal(extractPage({ type: 'text/plain', text: content, url: 'https://example.com' }, { full: true }).content, content.trim())
  const url = await serve(t, (req, res) => { assert.equal(new URL(req.url, 'http://local').searchParams.get('categories'), 'images'); res.setHeader('Content-Type', 'application/json'); res.end(JSON.stringify({ results: Array.from({ length: 8 }, (_, i) => ({ title: 'Photo ' + i, url: 'https://example.com/' + i, img_src: 'https://example.com/' + i + '.png' })) })) })
  assert.equal((await imageSearch({ query: 'paysage' }, { settings: { tools: { searxngUrl: url } } })).images.length, 5)
})

test('connecteur HTTP réel dans le chat : découverte, schéma, politiques et exécution via le SDK client', async (t) => {
  const url = await serve(t, async (req, res) => {
    if (req.method !== 'POST') { res.writeHead(405); return res.end() }
    const message = await body(req)
    if (message.id === undefined) { res.writeHead(202); return res.end() }
    assert.equal(req.headers.authorization, 'Bearer test-token')
    let result
    if (message.method === 'initialize') result = { protocolVersion: '2025-03-26', capabilities: { tools: {} }, serverInfo: { name: 'fixture', version: '1' } }
    if (message.method === 'tools/list') result = { tools: [{ name: 'lookup', description: 'Look up a value', inputSchema: { type: 'object', properties: { query: { type: 'string' } }, required: ['query'] }, annotations: { readOnlyHint: true } }, { name: 'erase', description: 'Erase data', inputSchema: { type: 'object' } }] }
    if (message.method === 'tools/call') result = { content: [{ type: 'text', text: 'Found: ' + message.params.arguments.query }] }
    res.setHeader('Content-Type', 'application/json'); res.end(JSON.stringify({ jsonrpc: '2.0', id: message.id, result }))
  })
  t.after(() => mcpPool.closeAll())
  const s = cfg(); s.connectors = [{ id: 'fixture', name: 'Fixture', kind: 'remote', url, transport: 'auto', headers: { Authorization: 'Bearer test-token' }, enabled: true, chat: true, code: false, readPolicy: 'allow', writePolicy: 'deny', toolPolicies: {} }]
  const state = {}
  const found = await discoverConnectors(s, 'fixture', state)
  assert.deepEqual(found.errors, [])
  assert.deepEqual(found.tools.map((x) => x.name), ['mcp__fixture__lookup'], 'écriture refusée : jamais proposée')
  assert.equal(found.tools[0].label, 'Fixture · lookup')
  assert.throws(() => validateArguments(found.tools[0], {}))
  assert.equal(found.tools[0].policy(s), 'allow')
  const result = await found.tools[0].execute({ query: 'Paris' }, {})
  assert.equal(result.content, 'Found: Paris')
  assert.equal((await discoverConnectors(s, 'fixture', state)).tools[0], found.tools[0], 'même outil (même nom) d’une recherche à l’autre')
  s.connectors[0].writePolicy = 'ask'
  const both = await discoverConnectors(s, 'erase', {})
  assert.deepEqual(both.tools.map((x) => x.name), ['mcp__fixture__erase'])
  assert.equal(both.tools[0].policy(s), 'ask')
  assert.equal((await discoverConnectors(s, 'erase', {}, null, true)).tools.length, 0, 'régénération : lecture seule')
  s.connectors[0].chat = false
  assert.equal(found.tools[0].enabled(s), false)
})

test('sport : connecteur multisport configurable, sans repli OpenLigaDB', async (t) => {
  const url = await serve(t, async (req, res) => { assert.equal(req.headers.authorization, 'Bearer sports-test'); const args = await body(req); assert.equal(args.sport, 'basketball'); res.setHeader('Content-Type', 'application/json'); res.end(JSON.stringify({ coverage: 'fixture basketball', scores: [{ home: 90, away: 85 }] })) })
  const s = cfg(); Object.assign(s.tools, { sports: true, sportsProvider: 'connector', sportsUrl: url, sportsApiKey: 'sports-test' })
  assert.ok(tool('fetch_sports_data').enabled(s))
  const result = await execute('fetch_sports_data', { sport: 'basketball', operation: 'scores', query: 'Finale 2026' }, { settings: s })
  assert.equal(result.data.scores[0].home, 90)
  assert.throws(() => validateSettings({ sportsProvider: 'openligadb' }))
  s.tools.sportsUrl = ''; assert.equal(tool('fetch_sports_data').enabled(s), false)
})

test('recherche en arrière-plan : proposition requise, rapport multisource et persistance', async (t) => {
  const research = require('../utils/research')
  const fetchTool = tool('web_fetch'), searchTool = tool('web_search')
  const oldFetch = fetchTool.execute, oldSearch = searchTool.execute
  t.after(() => { fetchTool.execute = oldFetch; searchTool.execute = oldSearch })
  searchTool.execute = async () => ({ results: [{ url: 'https://source-one.example/a' }, { url: 'https://source-two.example/b' }] })
  fetchTool.execute = async ({ url }) => ({ url, content: 'Données vérifiées dans une source de test.' })
  const providerUrl = await serve(t, async (req, res) => {
    const request = await body(req), results = request.messages.filter((m) => m.role === 'tool')
    const calls = !results.length ? [call('web_search', { query: 'test' })] : results.length === 1 ? [call('web_fetch', { url: 'https://source-one.example/a' }), call('web_fetch', { url: 'https://source-two.example/b' })] : []
    res.setHeader('Content-Type', 'text/event-stream')
    const delta = calls.length ? { tool_calls: calls.map((c, i) => ({ index: i, function: c })) } : { content: 'Rapport : [source A](https://source-one.example/a) et [source B](https://source-two.example/b).' }
    res.end('data: ' + JSON.stringify({ choices: [{ delta, finish_reason: calls.length ? 'tool_calls' : 'stop' }] }) + '\n\ndata: [DONE]\n\n')
  })
  const s = cfg(); Object.assign(s.tools, { research: true, webSearch: true, webFetch: true, searxngUrl: providerUrl })
  settings.saveSettings({ ...s, activeModel: 'fixture', providers: [{ id: 'lmstudio', baseUrl: providerUrl }] })
  conversations.createConversation({ id: 'research' })
  conversations.addMessage({ id: 'proposal', conversationId: 'research', role: 'assistant' })
  conversations.updateMessageTools('research', 'proposal', [{ id: 'research-call', status: 'success', result: execute('suggest_research', { topic: 'Recherche de test', scope: 'Comparer deux sources' }) }], [])
  assert.throws(() => research.start({ conversationId: 'research', messageId: 'unknown', toolCallId: 'none' }), /introuvable/)
  const job = research.start({ conversationId: 'research', messageId: 'proposal', toolCallId: 'research-call' })
  assert.equal(research.start({ conversationId: 'research', messageId: 'proposal', toolCallId: 'research-call' }).id, job.id)
  let finished
  for (let n = 0; n < 100; n++) { finished = research.list('research').at(-1); if (finished.status !== 'running') break; await new Promise((r) => setTimeout(r, 20)) }
  assert.equal(finished.status, 'complete', finished.error)
  assert.match(fs.readFileSync(safePath(workspace('research'), finished.file.path), 'utf8'), /source A/)
  assert.ok(conversations.getConversation('research').messages.some((m) => m.id === finished.messageId))
})

test('lecture paginée des longues lignes et fichiers conservés dans une branche', () => {
  conversations.createConversation({ id: 'long' })
  conversations.addMessage({ id: 'long-a', conversationId: 'long', role: 'assistant' })
  execute('create_file', { path: 'long.txt', content: 'x'.repeat(30000) + 'FIN' }, { conversationId: 'long' })
  let result = execute('view', { path: 'long.txt' }, { conversationId: 'long' }), count = 1
  while (result.hasMore && count++ < 10) result = execute('view', { path: 'long.txt', start_line: result.nextLine, start_column: result.nextColumn }, { conversationId: 'long' })
  assert.match(result.content, /FIN$/); assert.equal(result.hasMore, false)
  const files = execute('present_files', { paths: ['long.txt'] }, { conversationId: 'long' })
  conversations.updateMessageTools('long', 'long-a', [{ id: 'present', status: 'success', result: files }], [])
  const fork = conversations.forkConversation({ sourceId: 'long', throughMessageId: 'long-a', newId: 'long-fork' })
  assert.match(fork.messages[0].toolEvents[0].result.files[0].url, /artifacts\/long-fork/)
  assert.ok(fs.existsSync(safePath(workspace('long-fork'), 'long.txt')))
})

test('Google Places : clé côté serveur, photos et attributions disponibles', async (t) => {
  const requests = []
  t.mock.method(global, 'fetch', async (url, options) => {
    requests.push({ url: String(url), options })
    assert.equal(options.headers['X-Goog-Api-Key'], 'google-test')
    assert.equal(options.redirect, 'error')
    assert.ok(!String(url).includes('google-test'))
    const result = String(url).includes('places:searchText') ? { places: [{ id: 'abc', displayName: { text: 'Lieu test' }, formattedAddress: 'Paris', location: { latitude: 48, longitude: 2 }, googleMapsUri: 'https://maps.google.com/', photos: [{ name: 'places/abc/photos/test', authorAttributions: [{ displayName: 'Photographe', uri: '//maps.google.com/contrib/test' }] }] }] } : { photoUri: 'https://lh3.googleusercontent.com/example' }
    return new Response(JSON.stringify(result), { headers: { 'Content-Type': 'application/json' } })
  })
  const s = cfg(); Object.assign(s.tools, { placesProvider: 'google', googlePlacesKey: 'google-test' })
  const result = await execute('places_search', { query: 'Lieu test' }, { settings: s })
  assert.equal(requests.length, 2)
  assert.equal(result.places[0].photoAttributions[0].name, 'Photographe')
  assert.equal(result.places[0].photoAttributions[0].url, 'https://maps.google.com/contrib/test')
  assert.ok(!JSON.stringify(result).includes('google-test'))
})
