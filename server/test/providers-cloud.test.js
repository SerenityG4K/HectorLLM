'use strict'

// Fournisseurs cloud (Anthropic, OpenAI, Gemini) et routes des fournisseurs, contre de
// faux serveurs locaux : aucune vraie API n'est appelée, aucune clé réelle n'est utilisée.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-providers-test-'))
process.env.HECTOR_DATA_DIR = testDir
for (const k of ['ANTHROPIC_API_KEY', 'OPENAI_API_KEY', 'GEMINI_API_KEY', 'GOOGLE_API_KEY']) delete process.env[k]

const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const { createApp } = require('../app')
const { getLLMProvider, providerFromConfig } = require('../utils/AiProviders')
const { resetAnthropicCache } = require('../utils/AiProviders/anthropic')
const { resetGeminiCache, sanitizeSchema } = require('../utils/AiProviders/gemini')

after(() => {
  getDb().close()
  fs.rmSync(testDir, { recursive: true, force: true })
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

async function readBody(req) {
  const chunks = []
  for await (const c of req) chunks.push(c)
  const text = Buffer.concat(chunks).toString()
  return text ? JSON.parse(text) : null
}

function sseLines(res, events, named = false) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream' })
  for (const e of events) res.write((named ? `event: ${e.type}\n` : '') + `data: ${JSON.stringify(e)}\n\n`)
  res.end()
}

async function api(base, method, url, body) {
  const res = await fetch(base + url, { method, headers: body ? { 'Content-Type': 'application/json' } : undefined, body: body ? JSON.stringify(body) : undefined })
  return { status: res.status, body: await res.json() }
}

async function appServer(t) {
  const app = createApp()
  const server = app.listen(0, '127.0.0.1')
  await new Promise((r) => server.once('listening', r))
  t.after(async () => { server.closeAllConnections(); await new Promise((r) => server.close(r)) })
  return `http://127.0.0.1:${server.address().port}`
}

// --- Réglages et routes ---------------------------------------------------------------------

test('les clés API ne sortent jamais du serveur ; un patch sans clé la conserve, null l’efface', async (t) => {
  const base = await appServer(t)
  const created = await api(base, 'POST', '/api/providers', { type: 'anthropic', apiKey: 'sk-ant-api03-secret-ABCD' })
  assert.equal(created.status, 201)
  assert.equal(created.body.id, 'anthropic')
  assert.equal(created.body.hasApiKey, true)
  assert.equal(created.body.apiKeyHint, '…ABCD')
  assert.equal(created.body.apiKey, undefined)
  assert.equal(created.body.baseUrl, 'https://api.anthropic.com')

  const all = await api(base, 'GET', '/api/settings')
  assert.ok(!JSON.stringify(all.body).includes('secret'))
  // L'UI renvoie la liste masquée telle quelle : la clé enregistrée survit.
  await api(base, 'POST', '/api/settings', { providers: all.body.providers })
  assert.equal(settings.getProvider('anthropic').apiKey, 'sk-ant-api03-secret-ABCD')
  const listed = await api(base, 'GET', '/api/providers')
  assert.ok(!JSON.stringify(listed.body).includes('secret'))

  await api(base, 'PATCH', '/api/providers/anthropic', { label: 'Claude perso', apiKey: '' })
  assert.equal(settings.getProvider('anthropic').apiKey, 'sk-ant-api03-secret-ABCD')
  assert.equal(settings.getProvider('anthropic').label, 'Claude perso')
  const cleared = await api(base, 'PATCH', '/api/providers/anthropic', { apiKey: null })
  assert.equal(cleared.body.hasApiKey, false)
  assert.equal(settings.getProvider('anthropic').apiKey, undefined)

  assert.equal((await api(base, 'POST', '/api/providers', { type: 'inconnu' })).status, 400)
  assert.equal((await api(base, 'POST', '/api/providers', { type: 'openai', baseUrl: 'ftp://x' })).status, 400)
  const second = await api(base, 'POST', '/api/providers', { type: 'anthropic', apiKey: 'k2' })
  assert.equal(second.body.id, 'anthropic-2')
})

test('suppression : l’actif est remplacé et un fournisseur par défaut supprimé ne réapparaît pas', async (t) => {
  const base = await appServer(t)
  settings.saveSettings({ activeProviderId: 'ollama', activeModel: 'llama' })
  const del = await api(base, 'DELETE', '/api/providers/ollama')
  assert.equal(del.status, 200)
  assert.notEqual(del.body.activeProviderId, 'ollama')
  assert.equal(del.body.activeModel, null)
  assert.ok(!settings.loadSettings().providers.some((p) => p.id === 'ollama'))
  // Recréé : il reprend sa place.
  const again = await api(base, 'POST', '/api/providers', { type: 'ollama' })
  assert.equal(again.body.id, 'ollama')
  assert.ok(settings.loadSettings().providers.some((p) => p.id === 'ollama'))
  assert.equal((await api(base, 'DELETE', '/api/providers/absent')).status, 404)
})

test('types exposés et test de connexion sans enregistrement (clé enregistrée réutilisée)', async (t) => {
  const fake = await serve(t, (req, res) => {
    if (req.headers.authorization !== 'Bearer sk-test') { res.writeHead(401, { 'Content-Type': 'application/json' }); return res.end(JSON.stringify({ error: { message: 'Incorrect API key provided', type: 'invalid_request_error', code: 'invalid_api_key' } })) }
    res.writeHead(200, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify({ data: [{ id: 'gpt-5.5', created: 3 }, { id: 'text-embedding-3-large', created: 2 }, { id: 'gpt-4.1', created: 1 }] }))
  })
  const base = await appServer(t)
  const types = await api(base, 'GET', '/api/providers/types')
  assert.deepEqual(types.body.map((x) => x.type).sort(), ['anthropic', 'gemini', 'llamacpp', 'lmstudio', 'ollama', 'openai', 'openai-compatible'])
  assert.equal(types.body.find((x) => x.type === 'anthropic').keyRequired, true)

  const ok = await api(base, 'POST', '/api/providers/test', { type: 'openai', baseUrl: fake + '/v1', apiKey: 'sk-test' })
  assert.equal(ok.body.ok, true)
  assert.deepEqual(ok.body.models.map((m) => m.id), ['gpt-5.5', 'gpt-4.1'])
  assert.equal(ok.body.models.find((m) => m.id === 'gpt-4.1').contextLength, 1047576)
  const bad = await api(base, 'POST', '/api/providers/test', { type: 'openai', baseUrl: fake + '/v1', apiKey: 'faux' })
  assert.equal(bad.body.ok, false)
  assert.match(bad.body.error, /OpenAI a refusé la clé API/)
  // Instance enregistrée : le test sans ressaisir la clé utilise celle du serveur.
  const created = await api(base, 'POST', '/api/providers', { type: 'openai', baseUrl: fake + '/v1', apiKey: 'sk-test' })
  const reuse = await api(base, 'POST', '/api/providers/test', { id: created.body.id, type: 'openai', baseUrl: fake + '/v1' })
  assert.equal(reuse.body.ok, true)
  const noKey = await api(base, 'POST', '/api/providers/test', { type: 'openai', baseUrl: fake + '/v1' })
  assert.equal(noKey.body.ok, false)
  assert.match(noKey.body.error, /Aucune clé API pour OpenAI/)
})

// --- OpenAI ---------------------------------------------------------------------------------

test('OpenAI : aucun paramètre d’inférence d’office, provider_data retirée, appels d’outils', async (t) => {
  const seen = []
  const fake = await serve(t, async (req, res) => {
    seen.push(await readBody(req))
    sseLines(res, [
      { choices: [{ delta: { content: 'Je lis.' } }] },
      { choices: [{ delta: { tool_calls: [{ index: 0, id: 'call_abc', function: { name: 'Read', arguments: '{"file_path":"a.js"}' } }] } }] },
      { choices: [{ delta: {}, finish_reason: 'tool_calls' }], usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 } },
    ])
    res.end()
  })
  const p = getLLMProvider({ type: 'openai', baseUrl: fake + '/v1', model: 'gpt-4.1', apiKey: 'k' })
  const history = [
    { role: 'system', content: 'sys' },
    { role: 'user', content: 'hello' },
    { role: 'assistant', content: '<think>x</think>ok', provider_data: { type: 'anthropic', data: { content: [] } } },
    { role: 'user', content: 'suite' },
  ]
  let text = ''
  const out = await p.streamChat({ messages: history, tools: [{ type: 'function', function: { name: 'Read', parameters: { type: 'object', properties: {} } } }], options: {}, onToken: (x) => { text += x } })
  const body = seen[0]
  assert.equal(body.temperature, undefined)
  assert.equal(body.top_p, undefined)
  assert.equal(body.max_completion_tokens, undefined)
  assert.equal(body.reasoning_effort, undefined)
  assert.ok(!JSON.stringify(body.messages).includes('provider_data'))
  assert.equal(body.messages[2].content, 'ok')
  assert.equal(text, 'Je lis.')
  assert.deepEqual(out.toolCalls, [{ id: 'call_abc', name: 'Read', arguments: '{"file_path":"a.js"}' }])

  // Valeurs réglées par l'utilisateur : envoyées ; jamais de température à un modèle de raisonnement.
  await p.streamChat({ messages: history, options: { temperature: 0.3, topP: 0.8, maxTokens: 500 }, onToken() {} })
  assert.equal(seen[1].temperature, 0.3)
  assert.equal(seen[1].top_p, 0.8)
  assert.equal(seen[1].max_completion_tokens, 500)
  const r = getLLMProvider({ type: 'openai', baseUrl: fake + '/v1', model: 'gpt-5.5', apiKey: 'k' })
  await r.streamChat({ messages: history, options: { temperature: 0.3 }, onToken() {} })
  assert.equal(seen[2].temperature, undefined)
})

// --- Gemini ---------------------------------------------------------------------------------

test('Gemini : flux natif, réflexion, appels de fonction et parties rejouées telles que reçues', async (t) => {
  resetGeminiCache()
  const seen = []
  let round = 0
  const fake = await serve(t, async (req, res) => {
    if (req.method === 'GET') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ models: [
        { name: 'models/gemini-3.5-pro', displayName: 'Gemini 3.5 Pro', inputTokenLimit: 1048576, supportedGenerationMethods: ['generateContent'] },
        { name: 'models/text-embedding-004', supportedGenerationMethods: ['embedContent'] },
      ] }))
    }
    seen.push({ url: req.url, key: req.headers['x-goog-api-key'], body: await readBody(req) })
    round++
    if (round === 1) {
      return sseLines(res, [
        { candidates: [{ content: { role: 'model', parts: [{ text: 'Je réfléchis', thought: true }] } }] },
        { candidates: [{ content: { role: 'model', parts: [{ text: 'Je lis ' }] } }] },
        { candidates: [{ content: { role: 'model', parts: [{ text: 'le fichier.' }] } }] },
        { candidates: [{ content: { role: 'model', parts: [{ functionCall: { name: 'Read', args: { file_path: 'a.js' } }, thoughtSignature: 'SIG123' }] }, finishReason: 'STOP' }], usageMetadata: { promptTokenCount: 20, candidatesTokenCount: 8, thoughtsTokenCount: 4, totalTokenCount: 32 } },
      ])
    }
    return sseLines(res, [{ candidates: [{ content: { role: 'model', parts: [{ text: 'Fini.' }] }, finishReason: 'STOP' }] }])
  })
  const p = providerFromConfig({ type: 'gemini', baseUrl: fake, apiKey: 'gk' }, 'gemini-3.5-pro')
  assert.equal(await p.getContextLength(), 1048576)
  assert.deepEqual((await p.listModels()).map((m) => m.id), ['gemini-3.5-pro'])

  const tools = [{ type: 'function', function: { name: 'Read', description: 'Lire', parameters: { type: 'object', properties: { file_path: { type: 'string', minLength: 1 } }, required: ['file_path'], additionalProperties: false } } }]
  let text = ''
  let usage = null
  const first = await p.streamChat({ messages: [{ role: 'system', content: 'Tu es Hector.' }, { role: 'user', content: 'Lis a.js' }], tools, options: {}, onToken: (x) => { text += x }, onUsage: (u) => { usage = u } })
  assert.match(seen[0].url, /\/v1beta\/models\/gemini-3\.5-pro:streamGenerateContent\?alt=sse$/)
  assert.equal(seen[0].key, 'gk')
  assert.deepEqual(seen[0].body.systemInstruction, { parts: [{ text: 'Tu es Hector.' }] })
  assert.ok(seen[0].body.tools[0].functionDeclarations[0].parametersJsonSchema)
  assert.equal(seen[0].body.generationConfig.temperature, undefined, 'aucun échantillonnage imposé')
  assert.equal(text, '<think>Je réfléchis</think>Je lis le fichier.')
  assert.deepEqual(usage, { promptTokens: 20, completionTokens: 12, totalTokens: 32 })
  assert.equal(first.toolCalls.length, 1)
  assert.equal(first.toolCalls[0].name, 'Read')
  // Parties intactes (la signature reste sur l'appel, aucun id ajouté) + id apparié à part.
  const fcPart = first.providerData.parts.find((x) => x.functionCall)
  assert.equal(fcPart.thoughtSignature, 'SIG123')
  assert.equal(fcPart.functionCall.id, undefined)
  assert.deepEqual(first.providerData.callIds, [first.toolCalls[0].id])

  const history = [
    { role: 'system', content: 'Tu es Hector.' },
    { role: 'user', content: 'Lis a.js' },
    { role: 'assistant', content: 'Je lis le fichier.', tool_calls: [{ id: first.toolCalls[0].id, type: 'function', function: { name: 'Read', arguments: first.toolCalls[0].arguments } }], provider_data: { type: 'gemini', model: 'gemini-3.5-pro', data: first.providerData } },
    { role: 'tool', tool_call_id: first.toolCalls[0].id, name: 'Read', content: 'console.log(1)' },
    { role: 'user', content: [{ type: 'image_url', image_url: { url: 'data:image/png;base64,AAAA' } }] },
  ]
  await p.streamChat({ messages: history, tools, options: { temperature: 0.4 }, onToken() {} })
  const contents = seen[1].body.contents
  assert.deepEqual(contents.map((c) => c.role), ['user', 'model', 'user'])
  assert.deepEqual(contents[1].parts, first.providerData.parts, 'parties du modèle renvoyées telles quelles')
  // Réponse d'outil (sans id : l'appel d'origine n'en avait pas) + image dans le même tour user.
  assert.deepEqual(contents[2].parts[0], { functionResponse: { name: 'Read', response: { output: 'console.log(1)' } } })
  assert.deepEqual(contents[2].parts[1], { inlineData: { mimeType: 'image/png', data: 'AAAA' } })
  assert.equal(seen[1].body.generationConfig.temperature, 0.4)
})

test('Gemini : repli sur un schéma assaini et sur la signature factice si l’API les exige', async (t) => {
  resetGeminiCache()
  const seen = []
  const fake = await serve(t, async (req, res) => {
    const body = await readBody(req)
    seen.push(body)
    const decl = body.tools?.[0]?.functionDeclarations?.[0]
    if (decl?.parametersJsonSchema) {
      res.writeHead(400, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ error: { code: 400, status: 'INVALID_ARGUMENT', message: 'Invalid JSON payload received. Unknown name "parametersJsonSchema"' } }))
    }
    const call = body.contents.find((c) => c.role === 'model')?.parts.find((x) => x.functionCall)
    if (call && !call.thoughtSignature) {
      res.writeHead(400, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ error: { code: 400, status: 'INVALID_ARGUMENT', message: 'Function call is missing a thought_signature in functionCall parts.' } }))
    }
    sseLines(res, [{ candidates: [{ content: { role: 'model', parts: [{ text: 'ok' }] }, finishReason: 'STOP' }] }])
  })
  const p = providerFromConfig({ type: 'gemini', baseUrl: fake, apiKey: 'gk' }, 'gemini-3.5-flash')
  // Historique produit par un AUTRE fournisseur : pas de signature d'origine.
  const history = [
    { role: 'user', content: 'go' },
    { role: 'assistant', content: '', tool_calls: [{ id: 'toolu_1', type: 'function', function: { name: 'Read', arguments: '{"file_path":"a"}' } }] },
    { role: 'tool', tool_call_id: 'toolu_1', name: 'Read', content: 'x' },
  ]
  const tools = [{ type: 'function', function: { name: 'Read', parameters: { type: 'object', properties: { file_path: { type: ['string', 'null'], pattern: '.+' } }, additionalProperties: false } } }]
  await p.streamChat({ messages: history, tools, onToken() {} })
  const last = seen[seen.length - 1]
  assert.deepEqual(last.tools[0].functionDeclarations[0].parameters, { type: 'OBJECT', properties: { file_path: { type: 'STRING', nullable: true } } })
  assert.equal(last.contents[1].parts[0].thoughtSignature, 'skip_thought_signature_validator')
  assert.equal(last.contents[1].parts[0].functionCall.id, 'toolu_1')
  assert.equal(last.contents[2].parts[0].functionResponse.id, 'toolu_1')
  assert.deepEqual(sanitizeSchema({ type: 'string', const: 'a', default: 'a' }), { type: 'STRING', enum: ['a'] })
})

// --- Anthropic ------------------------------------------------------------------------------

function anthropicServer(t, { models, onMessages }) {
  return serve(t, async (req, res) => {
    if (req.method === 'GET' && req.url.startsWith('/v1/models')) {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: models, has_more: false, first_id: models[0]?.id || null, last_id: models[models.length - 1]?.id || null }))
    }
    const body = await readBody(req)
    return onMessages(req, res, body)
  })
}

const CAPS = { thinking: { supported: true, types: { adaptive: { supported: true }, enabled: { supported: false } } }, effort: { supported: true, low: { supported: true }, medium: { supported: true }, high: { supported: true }, xhigh: { supported: true }, max: { supported: true } }, image_input: { supported: true } }

test('Anthropic : pas de température, sortie maximale du modèle, réflexion seulement si c’est le défaut du modèle', async (t) => {
  resetAnthropicCache()
  const seen = []
  const fake = await anthropicServer(t, {
    models: [
      { id: 'claude-opus-5', display_name: 'Claude Opus 5', max_input_tokens: 1000000, max_tokens: 128000, capabilities: CAPS, type: 'model' },
      { id: 'claude-opus-4-8', display_name: 'Claude Opus 4.8', max_input_tokens: 1000000, max_tokens: 128000, capabilities: CAPS, type: 'model' },
    ],
    onMessages(req, res, body) {
      seen.push({ body, beta: req.headers['anthropic-beta'] || '' })
      sseLines(res, [
        { type: 'message_start', message: { id: 'msg_1', type: 'message', role: 'assistant', model: body.model, content: [], stop_reason: null, usage: { input_tokens: 100, cache_read_input_tokens: 50, output_tokens: 1 } } },
        { type: 'content_block_start', index: 0, content_block: { type: 'thinking', thinking: '', signature: '' } },
        { type: 'content_block_delta', index: 0, delta: { type: 'thinking_delta', thinking: 'Réfléchissons.' } },
        { type: 'content_block_delta', index: 0, delta: { type: 'signature_delta', signature: 'SIG' } },
        { type: 'content_block_stop', index: 0 },
        { type: 'content_block_start', index: 1, content_block: { type: 'text', text: '' } },
        { type: 'content_block_delta', index: 1, delta: { type: 'text_delta', text: 'Je lis.' } },
        { type: 'content_block_stop', index: 1 },
        { type: 'content_block_start', index: 2, content_block: { type: 'tool_use', id: 'toolu_01', name: 'Read', input: {} } },
        { type: 'content_block_delta', index: 2, delta: { type: 'input_json_delta', partial_json: '{"file_path":' } },
        { type: 'content_block_delta', index: 2, delta: { type: 'input_json_delta', partial_json: '"a.js"}' } },
        { type: 'content_block_stop', index: 2 },
        { type: 'message_delta', delta: { stop_reason: 'tool_use' }, usage: { output_tokens: 30 } },
        { type: 'message_stop' },
      ], true)
    },
  })
  const tools = [{ type: 'function', function: { name: 'Read', description: 'Lire', parameters: { type: 'object', properties: { file_path: { type: 'string' } }, required: ['file_path'] } } }]
  const p = providerFromConfig({ type: 'anthropic', baseUrl: fake, apiKey: 'sk-ant-api03-test' }, 'claude-opus-5')
  assert.equal(await p.getContextLength(), 1000000)
  let text = ''
  let usage = null
  const out = await p.streamChat({
    messages: [{ role: 'system', content: 'Tu es Hector.' }, { role: 'user', content: 'Lis a.js' }],
    tools, options: { temperature: 0.9, purpose: 'code' }, onToken: (x) => { text += x }, onUsage: (u) => { usage = u },
  })
  const { body, beta } = seen[0]
  assert.equal(body.temperature, undefined, 'jamais de température chez Anthropic')
  assert.equal(body.max_tokens, 128000, 'sortie maximale du modèle, pas de limite arbitraire')
  assert.equal(body.output_config, undefined, 'aucun effort choisi d’office')
  assert.equal(body.thinking.type, 'adaptive')
  assert.equal(body.thinking.display, 'summarized')
  assert.deepEqual(body.thinking.block_binding, { prefix_mismatch_behavior: 'drop_block' })
  assert.match(beta, /thinking-binding-controls-2026-08-01/)
  assert.equal(body.system[0].text, 'Tu es Hector.')
  assert.equal(text, '<think>Réfléchissons.</think>Je lis.')
  assert.deepEqual(usage, { promptTokens: 150, completionTokens: 30, totalTokens: 180 })
  assert.deepEqual(out.toolCalls, [{ id: 'toolu_01', name: 'Read', arguments: '{"file_path":"a.js"}' }])
  const thinking = out.providerData.content.find((b) => b.type === 'thinking')
  assert.equal(thinking.signature, 'SIG')

  // Tour suivant : blocs d'origine rejoués (signature comprise), résultat d'outil en tour user.
  const history = [
    { role: 'user', content: 'Lis a.js' },
    { role: 'assistant', content: 'Je lis.', tool_calls: [{ id: 'toolu_01', type: 'function', function: { name: 'Read', arguments: '{"file_path":"a.js"}' } }], provider_data: { type: 'anthropic', model: 'claude-opus-5', data: out.providerData } },
    { role: 'tool', tool_call_id: 'toolu_01', name: 'Read', content: 'console.log(1)' },
  ]
  await p.streamChat({ messages: history, tools, onToken() {} })
  const replay = seen[1].body.messages
  assert.equal(replay[1].role, 'assistant')
  assert.equal(replay[1].content.find((b) => b.type === 'thinking').signature, 'SIG')
  assert.equal(replay[2].role, 'user')
  assert.equal(replay[2].content[0].type, 'tool_result')
  assert.equal(replay[2].content[0].tool_use_id, 'toolu_01')

  // Opus 4.8 : pas de réflexion par défaut côté API → HectorLLM n'en ajoute pas.
  const q = providerFromConfig({ type: 'anthropic', baseUrl: fake, apiKey: 'sk-ant-api03-test' }, 'claude-opus-4-8')
  await q.streamChat({ messages: [{ role: 'user', content: 'Bonjour' }], onToken() {} })
  assert.equal(seen[2].body.thinking, undefined)
  // …sauf si l'utilisateur l'a demandé dans les options de l'instance.
  const r = providerFromConfig({ type: 'anthropic', baseUrl: fake, apiKey: 'sk-ant-api03-test', options: { thinking: true, effort: 'high', maxTokens: 4000 } }, 'claude-opus-4-8')
  await r.streamChat({ messages: [{ role: 'user', content: 'Bonjour' }], onToken() {} })
  assert.equal(seen[3].body.thinking.type, 'adaptive')
  assert.deepEqual(seen[3].body.output_config, { effort: 'high' })
  assert.equal(seen[3].body.max_tokens, 4000)
})

test('Anthropic : réflexion coupée selon la fiche du modèle ; un refus ne prive pas les messages suivants de réflexion', async (t) => {
  resetAnthropicCache()
  const types = (off, between) => ({ adaptive: { supported: true }, enabled: { supported: false }, disabled: { supported: off }, between_tools: { supported: between } })
  const model = (id, thinkingTypes) => ({ id, display_name: id, max_input_tokens: 1000000, max_tokens: 128000, capabilities: { ...CAPS, thinking: { supported: true, types: thinkingTypes } }, type: 'model' })
  const seen = []
  const fake = await anthropicServer(t, {
    models: [
      model('claude-haiku-5-5', types(true, false)),
      model('claude-sonnet-5-5', types(false, true)),
      model('claude-opus-5-6', types(false, false)),
      model('claude-opus-5', CAPS.thinking.types), // fiche muette sur `disabled`
    ],
    onMessages(req, res, body) {
      seen.push(body)
      if (body.model === 'claude-opus-5' && body.thinking?.type === 'disabled') {
        res.writeHead(400, { 'Content-Type': 'application/json' })
        return res.end(JSON.stringify({ type: 'error', error: { type: 'invalid_request_error', message: '"thinking.type.disabled" is not supported for this model.' } }))
      }
      sseLines(res, [
        { type: 'message_start', message: { id: 'msg_1', type: 'message', role: 'assistant', model: body.model, content: [], stop_reason: null, usage: { input_tokens: 1, output_tokens: 1 } } },
        { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } },
        { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'Un titre' } },
        { type: 'content_block_stop', index: 0 },
        { type: 'message_delta', delta: { stop_reason: 'end_turn' }, usage: { output_tokens: 3 } },
        { type: 'message_stop' },
      ], true)
    },
  })
  const run = async (id) => {
    seen.length = 0
    const p = providerFromConfig({ type: 'anthropic', baseUrl: fake, apiKey: 'sk-ant-api03-test' }, id)
    assert.equal(await p.generateTitle([{ role: 'user', content: 'Bonjour' }], { reasoning: 'none' }), 'Un titre')
    await p.streamChat({ messages: [{ role: 'user', content: 'Bonjour' }], onToken() {} })
    return seen.map((b) => [b.thinking?.type, b.output_config?.effort])
  }
  assert.deepEqual((await run('claude-haiku-5-5'))[0], ['disabled', undefined])
  assert.deepEqual(await run('claude-sonnet-5-5'), [['between_tools', undefined], ['adaptive', undefined]])
  assert.deepEqual(seen[0].thinking, { type: 'between_tools' }, 'aucun autre champ')
  assert.deepEqual(await run('claude-opus-5-6'), [[undefined, 'low'], ['adaptive', undefined]], 'réfléchit toujours : effort le plus bas, pour le titre seulement')
  assert.deepEqual(await run('claude-opus-5'), [['disabled', undefined], [undefined, undefined], ['adaptive', undefined]], 'refus : le message garde sa réflexion')
  assert.deepEqual(await run('claude-opus-5'), [[undefined, 'low'], ['adaptive', undefined]], 'refus retenu : plus d’aller-retour perdu')
})

test('Anthropic : signature invalide → blocs de réflexion retirés et une seule nouvelle tentative ; jeton d’abonnement refusé', async (t) => {
  resetAnthropicCache()
  const seen = []
  const fake = await anthropicServer(t, {
    models: [{ id: 'claude-opus-5', display_name: 'Claude Opus 5', max_input_tokens: 1000000, max_tokens: 128000, capabilities: CAPS, type: 'model' }],
    onMessages(req, res, body) {
      seen.push(body)
      if (JSON.stringify(body.messages).includes('"thinking"')) {
        res.writeHead(400, { 'Content-Type': 'application/json' })
        return res.end(JSON.stringify({ type: 'error', error: { type: 'invalid_request_error', message: 'messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation.' } }))
      }
      sseLines(res, [
        { type: 'message_start', message: { id: 'm', type: 'message', role: 'assistant', model: body.model, content: [], stop_reason: null, usage: { input_tokens: 1, output_tokens: 1 } } },
        { type: 'content_block_start', index: 0, content_block: { type: 'text', text: 'Reprise.' } },
        { type: 'content_block_stop', index: 0 },
        { type: 'message_delta', delta: { stop_reason: 'end_turn' }, usage: { output_tokens: 2 } },
        { type: 'message_stop' },
      ], true)
    },
  })
  const p = providerFromConfig({ type: 'anthropic', baseUrl: fake, apiKey: 'sk-ant-api03-test' }, 'claude-opus-5')
  const history = [
    { role: 'user', content: 'a' },
    { role: 'assistant', content: 'b', provider_data: { type: 'anthropic', model: 'claude-opus-5', data: { content: [{ type: 'thinking', thinking: '', signature: 'OLD' }, { type: 'text', text: 'b' }] } } },
    { role: 'user', content: 'c' },
  ]
  let text = ''
  await p.streamChat({ messages: history, onToken: (x) => { text += x } })
  assert.equal(text, 'Reprise.')
  assert.equal(seen.length, 2)
  assert.ok(!JSON.stringify(seen[1].messages).includes('"thinking"'))

  const oauth = providerFromConfig({ type: 'anthropic', baseUrl: fake, apiKey: 'sk-ant-oat01-abonnement' }, 'claude-opus-5')
  await assert.rejects(oauth.streamChat({ messages: [{ role: 'user', content: 'x' }], onToken() {} }), /jeton de connexion claude\.ai/)
})

test('Compatible OpenAI : fenêtre de contexte de llama-server (meta.n_ctx, modèle unique servi)', async (t) => {
  // Forme de /v1/models de llama-server : pas de context_length, la fenêtre chargée est dans meta.n_ctx.
  const models = [{ id: 'C:\\models\\qwen4.gguf', aliases: ['qwen4'], object: 'model', owned_by: 'llamacpp', meta: { n_ctx: 131072, n_ctx_train: 1048576 } }]
  const fake = await serve(t, (req, res) => {
    res.writeHead(200, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify({ object: 'list', data: models }))
  })
  const p = providerFromConfig({ type: 'openai-compatible', baseUrl: fake + '/v1' }, 'C:\\models\\qwen4.gguf')
  assert.equal(await p.getContextLength(), 131072, 'meta.n_ctx lu')
  assert.equal(await p.getContextLength('qwen4'), 131072, 'alias reconnu')
  // Modèle d'une ancienne configuration : un serveur à modèle unique sert quand même le sien.
  assert.equal(await p.getContextLength('C:\\models\\autre.gguf'), 131072, 'seul modèle servi')
  assert.deepEqual(await p.listModels(), [{ id: 'C:\\models\\qwen4.gguf', label: 'C:\\models\\qwen4.gguf', contextLength: 131072 }])
  models.push({ id: 'second', meta: { n_ctx: 8192 } })
  assert.equal(await p.getContextLength('inconnu'), null, 'plusieurs modèles : pas de supposition')
})
