'use strict'

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

// Une base et une mémoire jetables : aucun accès aux conversations de l'utilisateur.
const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-tools-test-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const memory = require('../models/memoryDoc')
const memoryLog = require('../models/memoryLog')
const conversations = require('../models/conversation')
const { registry, getTools, validateArguments, validateSettings } = require('../utils/tools')
const { runChat } = require('../utils/tools/run')
const { isPublicAddress, parseUrl, requestText, extractPage, webSearch } = require('../utils/tools/web')
const { LMStudioProvider } = require('../utils/AiProviders/lmstudio')
const { OllamaProvider } = require('../utils/AiProviders/ollama')
const { createApp } = require('../app')

after(() => {
  getDb().close()
  const resolved = path.resolve(testDir)
  assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
  assert.ok(path.basename(resolved).startsWith('hector-tools-test-'))
  fs.rmSync(resolved, { recursive: true, force: true })
})

async function serve(t, handler) {
  const server = http.createServer(handler)
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(async () => {
    server.closeAllConnections()
    await new Promise((resolve) => server.close(resolve))
  })
  return `http://127.0.0.1:${server.address().port}`
}

async function body(req) {
  const chunks = []
  for await (const chunk of req) chunks.push(chunk)
  return JSON.parse(Buffer.concat(chunks).toString())
}

function sse(res, ...chunks) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream' })
  for (const chunk of chunks) res.write(`data: ${JSON.stringify(chunk)}\n\n`)
  res.end('data: [DONE]\n\n')
}

const enabled = () => ({ ...settings.defaults(), tools: { enabled: true, webFetch: true, webSearch: true, searxngUrl: 'http://localhost:8080' } })
const call = (name, args = {}) => ({ name, arguments: JSON.stringify(args) })

test('les réglages filtrent réellement les outils et les écritures de régénération', () => {
  assert.equal(getTools(settings.defaults()).length, 0)
  const s = enabled()
  assert.ok(getTools(s).some((t) => t.name === 'tool_search'))
  assert.ok(getTools(s, { readOnly: true }).every((t) => !t.mutates))
  s.privacy.generateMemory = false
  assert.ok(getTools(s).filter((t) => t.name.startsWith('memory_')).every((t) => !t.mutates))
  s.privacy.searchConversations = false
  assert.ok(getTools(s).every((t) => !['memory', 'conversations'].includes(t.group) && !t.name.startsWith('memory_') && t.name !== 'search_conversations'))
  // La recherche ne dépend plus d'un service à configurer : sans instance SearXNG,
  // les moteurs intégrés prennent le relais et l'outil reste offert au modèle.
  s.tools.searxngUrl = ''
  assert.ok(getTools(s).some((t) => t.name === 'web_search'))
  s.tools.webSearch = false
  assert.ok(!getTools(s).some((t) => t.name === 'web_search'))
  assert.throws(() => validateSettings({ enabled: 'true' }))
  assert.throws(() => validateSettings({ searxngUrl: 'file:///private' }))
  assert.throws(() => validateSettings({ executable: 'cmd.exe' }))
})

test('arguments invalides, paramètres inconnus et faits multilignes sont refusés', () => {
  const add = registry.find((t) => t.name === 'memory_add')
  for (const args of ['oops', 'null', '[]', '{}', '{"section":"Other","fact":"A"}', '{"section":"Work context","fact":"a\\nb"}', '{"section":"Work context","fact":"a","command":"x"}']) {
    assert.throws(() => validateArguments(add, args))
  }
})

test('mémoire : ajout dédupliqué, correction, suppression et journal annulable', () => {
  memory.writeMemory('# Memory\n')
  const ctx = { userContent: 'Remember my work context.' }
  const execute = (name, args) => registry.find((t) => t.name === name).execute(args, ctx)
  const args = { section: 'Work context', fact: 'The user develops HectorLLM.' }
  assert.equal(execute('memory_add', args).status, 'added')
  assert.equal(execute('memory_add', args).status, 'already_saved')
  assert.equal(execute('memory_update', { ...args, target: 'develops HectorLLM', fact: 'The user maintains HectorLLM.' }).status, 'updated')
  assert.equal(execute('memory_remove', { section: args.section, target: 'maintains HectorLLM' }).status, 'removed')
  const entries = memoryLog.readLog()
  assert.equal(entries.length, 3)
  assert.equal(entries[2].ops[0].removed, 'The user maintains HectorLLM.')
  memoryLog.undoEntry(entries[2].id)
  assert.match(memory.readMemory(), /maintains HectorLLM/)
  execute('memory_add', { ...args, fact: 'The user maintains another project.' })
  assert.throws(() => execute('memory_remove', { section: args.section, target: 'maintains' }), /exactement un fait/)
})

test('LM Studio assemble les appels fragmentés, leur ordre et le raisonnement', async (t) => {
  let request
  const url = await serve(t, async (req, res) => {
    request = await body(req)
    sse(res,
      { choices: [{ delta: { reasoning_content: 'Réflexion' } }] },
      { choices: [{ delta: { tool_calls: [{ index: 1, id: 'b', function: { name: 'memory_read', arguments: '{}' } }, { index: 0, id: 'a', function: { name: 'web_', arguments: '{"que' } }] } }] },
      { choices: [{ delta: { tool_calls: [{ index: 0, function: { name: 'search', arguments: 'ry":"Hector"}' } }] }, finish_reason: 'tool_calls' }] },
      { usage: { prompt_tokens: 30, completion_tokens: 5, total_tokens: 35 }, choices: [] })
  })
  let text = ''
  let usage
  const result = await new LMStudioProvider({ baseUrl: url, model: 'test' }).streamChat({
    messages: [{ role: 'user', content: 'search' }], tools: [{ type: 'function' }],
    onToken: (token) => { text += token }, onUsage: (u) => { usage = u },
  })
  assert.equal(request.tool_choice, 'auto')
  assert.equal(result.toolCalls[0].name, 'web_search')
  assert.deepEqual(JSON.parse(result.toolCalls[0].arguments), { query: 'Hector' })
  assert.equal(result.toolCalls[1].name, 'memory_read')
  assert.equal(text, '<think>Réflexion</think>')
  assert.equal(usage.totalTokens, 35)
})

test('Ollama traduit historique, images et réponses d’outils au protocole natif', async (t) => {
  let request
  const url = await serve(t, async (req, res) => {
    request = await body(req)
    res.writeHead(200, { 'Content-Type': 'application/x-ndjson' })
    res.write(JSON.stringify({ message: { thinking: 'Analyse', tool_calls: [{ function: { name: 'memory_read', arguments: {} } }] } }) + '\n')
    res.end(JSON.stringify({ done: true, done_reason: 'stop', prompt_eval_count: 20, eval_count: 2 }) + '\n')
  })
  const result = await new OllamaProvider({ baseUrl: url, model: 'test' }).streamChat({
    messages: [
      { role: 'user', content: [{ type: 'text', text: 'Image' }, { type: 'image_url', image_url: { url: 'data:image/png;base64,AAAA' } }] },
      { role: 'assistant', content: '', tool_calls: [{ id: 'a', type: 'function', function: { name: 'memory_read', arguments: '{}' } }] },
      { role: 'tool', name: 'memory_read', tool_call_id: 'a', content: '{}' },
    ], onToken: () => {},
  })
  assert.equal(request.tools, undefined)
  assert.deepEqual(request.messages[0].images, ['AAAA'])
  assert.equal(request.messages[0].content, 'Image')
  assert.deepEqual(request.messages[1].tool_calls[0].function.arguments, {})
  assert.equal(request.messages[2].tool_name, 'memory_read')
  assert.equal(request.messages[2].tool_call_id, undefined)
  assert.equal(result.toolCalls[0].name, 'memory_read')
})

test('raisonnement du tour en cours renvoyé au même modèle (LM Studio, compatible OpenAI, Ollama)', async (t) => {
  const { OpenAICompatibleProvider } = require('../utils/AiProviders/openaiCompatible')
  const pd = (type, reasoning, model = 'test') => ({ type, model, data: null, reasoning })
  const history = (type) => [
    { role: 'user', content: 'Première demande' },
    { role: 'assistant', content: '', tool_calls: [{ id: 'a', type: 'function', function: { name: 'LS', arguments: '{}' } }], provider_data: pd(type, 'ancien raisonnement') },
    { role: 'tool', tool_call_id: 'a', name: 'LS', content: 'x' },
    { role: 'assistant', content: 'Fait.' },
    { role: 'user', content: 'Deuxième demande' },
    { role: 'assistant', content: '', tool_calls: [{ id: 'b', type: 'function', function: { name: 'LS', arguments: '{}' } }], provider_data: pd(type, 'raisonnement en cours') },
    { role: 'tool', tool_call_id: 'b', name: 'LS', content: 'y' },
    { role: 'assistant', content: '', tool_calls: [{ id: 'c', type: 'function', function: { name: 'LS', arguments: '{}' } }], provider_data: pd(type, 'autre modèle', 'autre') },
    { role: 'tool', tool_call_id: 'c', name: 'LS', content: 'z' },
  ]
  for (const Provider of [LMStudioProvider, OpenAICompatibleProvider]) {
    const sent = new Provider({ baseUrl: 'http://127.0.0.1:1/v1', model: 'test' }).convertMessages(history(Provider.type))
    assert.equal(sent[1].reasoning_content, undefined, `${Provider.type} : tour précédent sans raisonnement`)
    assert.equal(sent[5].reasoning_content, 'raisonnement en cours', `${Provider.type} : tour en cours`)
    assert.equal(sent[7].reasoning_content, undefined, `${Provider.type} : raisonnement d’un autre modèle jamais transmis`)
    assert.ok(!JSON.stringify(sent).includes('provider_data'))
  }
  let request
  const url = await serve(t, async (req, res) => {
    request = await body(req)
    res.writeHead(200, { 'Content-Type': 'application/x-ndjson' })
    res.end(JSON.stringify({ message: { content: 'ok' }, done: true, done_reason: 'stop' }) + '\n')
  })
  await new OllamaProvider({ baseUrl: url, model: 'test' }).streamChat({ messages: history('ollama'), onToken: () => {} })
  assert.equal(request.messages[1].thinking, undefined)
  assert.equal(request.messages[5].thinking, 'raisonnement en cours')
  assert.equal(request.messages[7].thinking, undefined)
  assert.ok(!JSON.stringify(request.messages).includes('provider_data'))
})

test('un flux tronqué ne valide jamais un appel d’outil', async (t) => {
  const url = await serve(t, (_req, res) => {
    res.writeHead(200, { 'Content-Type': 'text/event-stream' })
    res.end('data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"memory_read","arguments":"{}"}}]}}]}\n\n')
  })
  await assert.rejects(new LMStudioProvider({ baseUrl: url, model: 'test' }).streamChat({ messages: [], onToken() {} }), /interrompu/)
})

test('la boucle renvoie les erreurs au modèle, ne réexécute pas les doublons et termine', async () => {
  let turn = 0
  let executions = 0
  const events = []
  const journal = []
  const provider = { async streamChat({ messages, onToken }) {
    turn++
    if (turn === 1) return { toolCalls: [call('unknown'), { name: 'test', arguments: 'oops' }, call('test', { value: 'a' }), call('test', { value: 'a' })] }
    assert.equal(messages.filter((m) => m.role === 'tool').length, 4)
    onToken('Résultat confirmé.')
    return { toolCalls: [] }
  } }
  await runChat({ provider, messages: [], tools: [{ name: 'test', label: 'Test', properties: { value: { type: 'string', maxLength: 10 } }, execute: () => { executions++; return { value: 42 } } }], journal, onToken() {}, onTool: (e) => events.push(e) })
  assert.equal(executions, 1)
  assert.equal(events.filter((e) => e.status === 'error').length, 2)
  assert.equal(events.filter((e) => e.cached).length, 1)
  assert.equal(journal.at(-1).content, 'Résultat confirmé.')
})

test('une boucle insistante est bornée et le dernier tour ne propose plus d’outils', async () => {
  let turns = 0
  let executions = 0
  const provider = { async streamChat({ tools, onToken }) {
    turns++
    if (!tools.length) { onToken('Limite atteinte.'); return { toolCalls: [] } }
    return { toolCalls: [call('test', { value: String(turns) }), call('test', { value: String(turns) + 'b' })] }
  } }
  await runChat({ provider, messages: [], tools: [{ name: 'test', properties: { value: { maxLength: 10 } }, execute: () => { executions++; return {} } }], onToken() {} })
  // Budget de 20 appels (deux par tour) : dix tours avec outils, puis un dernier sans.
  assert.equal(executions, 20)
  assert.equal(turns, 11)
})

test('désactiver un outil pendant la génération empêche son exécution', async () => {
  let executions = 0
  let turn = 0
  const events = []
  await runChat({
    provider: { async streamChat({ onToken }) {
      if (++turn === 1) return { toolCalls: [call('test')] }
      onToken('Outil désactivé.')
      return { toolCalls: [] }
    } },
    messages: [], tools: [{ name: 'test', properties: {}, enabled: () => true, execute: () => { executions++; return {} } }],
    context: { getSettings: () => ({ tools: { enabled: false } }) }, onToken() {}, onTool: (event) => events.push(event),
  })
  assert.equal(executions, 0)
  assert.match(events[0].error, /désactivé/)
})

test('Stop annule un outil en cours et clôt les appels non exécutés dans l’historique', async () => {
  const controller = new AbortController()
  const events = []
  const journal = []
  const tool = { name: 'slow', properties: {}, execute: async (_args, { signal }) => {
    controller.abort()
    signal.throwIfAborted()
  } }
  await assert.rejects(runChat({ provider: { async streamChat() { return { toolCalls: [call('slow'), call('slow')] } } }, messages: [], tools: [tool], signal: controller.signal, journal, onToken() {}, onTool: (e) => events.push(e) }))
  assert.equal(events.at(-1).status, 'cancelled')
  assert.equal(journal.filter((m) => m.role === 'tool').length, 2)
})

test('web : refus des adresses privées, IPv6 mappées, protocoles et identifiants', async () => {
  for (const address of ['127.0.0.1', '10.0.0.1', '169.254.169.254', '192.168.1.1', '::1', 'fe80::1', '::ffff:127.0.0.1', '100.64.0.1', '224.0.0.1']) assert.equal(isPublicAddress(address), false, address)
  assert.equal(isPublicAddress('8.8.8.8'), true)
  assert.equal(isPublicAddress('2606:4700:4700::1111'), true)
  assert.throws(() => parseUrl('file:///etc/passwd'))
  assert.throws(() => parseUrl('https://user:password@example.com'))
  await assert.rejects(requestText('https://example.com', { lookup: async () => [{ address: '127.0.0.1', family: 4 }] }), /privées/)
})

test('web : redirections recontrôlées, taille limitée et HTML nettoyé', async (t) => {
  const url = await serve(t, (req, res) => {
    if (req.url === '/redirect') { res.writeHead(302, { Location: 'http://localhost:12345/private' }); return res.end() }
    res.writeHead(200, { 'Content-Type': 'text/plain' })
    res.end('x'.repeat(2 * 1024 * 1024 + 1))
  })
  await assert.rejects(requestText(url + '/redirect', { trustedOrigin: url }), /privées/)
  await assert.rejects(requestText(url, { trustedOrigin: url }), /volumineuse/)
  const page = extractPage({ type: 'text/html', url: 'https://example.com', text: '<title>Essai</title><nav>Menu</nav><main><h1>Titre</h1><p>Bonjour &amp; merci.</p><script>secret()</script></main>' })
  assert.equal(page.title, 'Essai')
  assert.match(page.content, /Bonjour & merci/)
  assert.doesNotMatch(page.content, /Menu|secret/)
})

test('SearXNG reçoit uniquement la requête et renvoie dix sources structurées', async (t) => {
  const url = await serve(t, (req, res) => {
    const requestUrl = new URL(req.url, 'http://localhost')
    assert.equal(requestUrl.pathname, '/search')
    assert.equal(requestUrl.searchParams.get('q'), 'Hector & local')
    assert.equal(requestUrl.searchParams.get('format'), 'json')
    res.writeHead(200, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify({ results: Array.from({ length: 12 }, (_, i) => ({ title: `Source ${i}`, url: `https://example.com/${i}`, content: '<b>Extrait</b>' })) }))
  })
  const results = await webSearch({ query: 'Hector & local' }, { settings: { tools: { searxngUrl: url } } })
  assert.equal(results.results.length, 10)
  assert.equal(results.results[0].snippet, 'Extrait')
})

test('une fermeture brutale est récupérée sans rejouer une action incertaine', () => {
  conversations.createConversation({ id: 'crash' })
  conversations.addMessage({ id: 'crash-a', conversationId: 'crash', role: 'assistant' })
  conversations.updateMessageTools('crash', 'crash-a', [], [{ role: 'assistant', content: '', tool_calls: [
    { id: 'unfinished', type: 'function', function: { name: 'memory_add', arguments: '{}' } },
  ] }])
  const history = conversations.getHistory('crash')
  assert.equal(history[1].role, 'tool')
  assert.equal(history[1].tool_call_id, 'unfinished')
  assert.match(history[1].content, /incertaine/)
})

test('chat HTTP : exécution réelle, SSE, persistance, fork et régénération sans réécriture mémoire', async (t) => {
  memory.writeMemory('# Memory\n')
  const requests = []
  const providerUrl = await serve(t, async (req, res) => {
    // Lectures de LM Studio (taille du modèle : /api/v1/models) : ce faux serveur ne sert que le chat.
    if (req.method === 'GET') {
      res.writeHead(404)
      return res.end()
    }
    const request = await body(req)
    // Titre de la discussion, demandé avant le premier message (utils/autoTitle.js).
    if (String(request.messages[0]?.content).startsWith('Donne un titre')) return sse(res, { choices: [{ delta: { content: 'Projet Hector' }, finish_reason: 'stop' }] })
    requests.push(request)
    const toolResult = request.messages.findLast((m) => m.role === 'tool')
    if (!toolResult && !request.messages.some((m) => m.role === 'system' && m.content.includes('read-only'))) {
      return sse(res, { choices: [{ delta: { tool_calls: [{ index: 0, function: { name: 'tool_search', arguments: '{"query":"memory_write"}' } }] }, finish_reason: 'tool_calls' }] })
    }
    if (request.tools?.some((tool) => tool.function.name === 'memory_write') && toolResult?.name === 'tool_search') {
      return sse(res, { choices: [{ delta: { tool_calls: [{ index: 0, id: 'native', function: { name: 'memory_write', arguments: '{"path":"MEMORY.md","content":"The user builds HectorLLM."}' } }] }, finish_reason: 'tool_calls' }] })
    }
    sse(res, { choices: [{ delta: { content: 'C’est enregistré.' }, finish_reason: 'stop' }] }, { choices: [], usage: { prompt_tokens: 80, completion_tokens: 10, total_tokens: 90 } })
  })
  settings.saveSettings({ ...enabled(), providers: [{ id: 'lmstudio', baseUrl: providerUrl }] })
  const url = await serve(t, createApp())
  const post = async (route, data) => fetch(url + route, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) })
  conversations.createConversation({ id: 'integration' })
  const payload = { conversationId: 'integration', userMessageId: 'u1', assistantMessageId: 'a1', providerId: 'lmstudio', model: 'test', userContent: 'Remember that I build HectorLLM.' }
  const response = await post('/api/chat', payload)
  assert.equal(response.status, 200)
  const stream = await response.text()
  assert.match(stream, /event: tool/)
  assert.match(stream, /"status":"success"/)
  assert.match(stream, /event: done/)
  assert.match(memory.readMemory(), /builds HectorLLM/)
  // Un seul message système, en tête (les gabarits Jinja de Qwen… refusent les autres).
  for (const r of requests.filter((x) => Array.isArray(x.tools))) {
    assert.equal(r.messages.filter((m) => m.role === 'system').length, 1)
    assert.equal(r.messages[0].role, 'system')
  }
  assert.match(requests[0].messages[0].content, /<hector_behavior>[\s\S]*Initial tools:/)
  const saved = conversations.getConversation('integration').messages.at(-1)
  assert.equal(saved.toolEvents.length, 2)
  assert.equal(saved.toolEvents[1].result.status, 'saved')
  assert.equal(saved.content, 'C’est enregistré.')
  const history = conversations.getHistory('integration')
  const invocation = history.find((m) => m.tool_calls)
  const result = history.find((m) => m.role === 'tool')
  assert.equal(result.tool_call_id, invocation.tool_calls[0].id)
  assert.equal(history.at(-1).content, saved.content)
  const fork = conversations.forkConversation({ sourceId: 'integration', throughMessageId: 'a1', newId: 'fork' })
  assert.deepEqual(fork.messages.at(-1).toolEvents, saved.toolEvents)
  assert.deepEqual(conversations.getHistory('fork'), history)
  const logCount = memoryLog.readLog().length
  const start = requests.length
  const regenerated = await post('/api/chat', { conversationId: 'integration', providerId: 'lmstudio', model: 'test', mode: 'regenerate', regenerateMessageId: 'a1' })
  assert.match(await regenerated.text(), /event: done/)
  assert.equal(memoryLog.readLog().length, logCount)
  assert.ok(requests[start].tools.every((tool) => !['memory_add', 'memory_update', 'memory_remove'].includes(tool.function.name)))
  assert.ok(conversations.getConversation('integration').messages.at(-1).toolEvents.every((e) => e.name !== 'memory_write'))
  const invalid = await post('/api/settings', { tools: { searxngUrl: 'javascript:alert(1)' } })
  assert.equal(invalid.status, 400)
  assert.equal((await post('/api/chat', { ...payload, mode: 'regenerate', regenerateMessageId: 'u1' })).status, 400)
})
