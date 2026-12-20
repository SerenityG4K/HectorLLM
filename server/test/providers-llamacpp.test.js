'use strict'

// Fournisseur llama.cpp (llama-server) contre un faux serveur local : modèle unique et mode
// routeur, fenêtre de contexte, niveaux de raisonnement annoncés par le gabarit, requête de chat.

const { test, after, beforeEach } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-llamacpp-test-'))
process.env.HECTOR_DATA_DIR = testDir

const { getDb } = require('../utils/database')
const { providerFromConfig, providerTypes, isLocalType } = require('../utils/AiProviders')
const { resetLlamaCppCache, labelOf, ctxFromArgs } = require('../utils/AiProviders/llamacpp')
const reasoning = require('../utils/reasoning')

after(() => {
  getDb().close()
  fs.rmSync(testDir, { recursive: true, force: true })
})

beforeEach(() => resetLlamaCppCache())

const QWEN_CAPS = { supports_reasoning_effort: true, reasoning_effort_levels: ['low', 'high', 'xhigh'], reasoning_effort_rejected: ['minimal', 'medium', 'max'], supports_preserve_reasoning: true }
const FILE = 'C:\\models\\Qwen4-35B-A3B-Q4_K_M.gguf'

/** Faux llama-server : routes données, requêtes relevées. */
async function fakeServer(t, routes) {
  const seen = []
  const server = http.createServer(async (req, res) => {
    const chunks = []
    for await (const c of req) chunks.push(c)
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : null
    seen.push({ method: req.method, url: req.url, body })
    const route = routes[`${req.method} ${req.url.split('?')[0]}`]
    if (!route) { res.writeHead(404, { 'Content-Type': 'application/json' }); return res.end('{"error":{"code":404,"message":"File Not Found","type":"not_found_error"}}') }
    route(req, res, body)
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(async () => {
    server.closeAllConnections()
    await new Promise((resolve) => server.close(resolve))
  })
  return { base: `http://127.0.0.1:${server.address().port}`, seen }
}

function json(res, value) {
  res.writeHead(200, { 'Content-Type': 'application/json' })
  res.end(JSON.stringify(value))
}

function chatStream(res) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream' })
  for (const delta of [{ reasoning_content: 'Je lis.' }, { content: 'Fini.' }]) res.write(`data: ${JSON.stringify({ choices: [{ delta }] })}\n\n`)
  res.write(`data: ${JSON.stringify({ choices: [{ delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 10, completion_tokens: 3, total_tokens: 13 } })}\n\n`)
  res.end('data: [DONE]\n\n')
}

/** Routes d'un llama-server à modèle unique (-c 131072 -np 4 sans --kv-unified : 32 768 par emplacement). */
function singleRoutes(caps = QWEN_CAPS) {
  const models = { object: 'list', data: [{ id: FILE, aliases: [FILE], object: 'model', owned_by: 'llamacpp', meta: { n_ctx: 131072, n_ctx_train: 1048576 } }] }
  return {
    'GET /models': (_q, res) => json(res, models),
    'GET /v1/models': (_q, res) => json(res, models),
    'GET /props': (_q, res) => json(res, { default_generation_settings: { n_ctx: 32768, params: {} }, total_slots: 4, chat_template_caps: caps, modalities: { vision: true }, is_sleeping: false }),
    'POST /v1/chat/completions': (_q, res) => chatStream(res),
  }
}

test('catalogue : type llama.cpp local, adresse par défaut du port 8080', () => {
  const t = providerTypes().find((p) => p.type === 'llamacpp')
  assert.deepEqual({ label: t.label, base: t.defaultBaseUrl, local: t.local, cloud: t.cloud, key: t.keySupported }, { label: 'llama.cpp', base: 'http://127.0.0.1:8080/v1', local: true, cloud: false, key: true })
  assert.equal(isLocalType('llamacpp'), true)
})

test('nom lisible et taille de contexte des arguments', () => {
  assert.equal(labelOf({ id: FILE }), 'Qwen4-35B-A3B-Q4_K_M')
  assert.equal(labelOf({ id: FILE, aliases: [FILE, 'qwen4'] }), 'qwen4', 'alias de --alias')
  assert.equal(labelOf({ id: 'ggml-org/gemma-3-4b-it-GGUF:Q4_K_M' }), 'ggml-org/gemma-3-4b-it-GGUF:Q4_K_M', 'identifiant du routeur gardé')
  assert.equal(ctxFromArgs(['llama-server', '-c', '8192']), 8192)
  assert.equal(ctxFromArgs(['--ctx-size=65536']), 65536)
  assert.equal(ctxFromArgs(['--ctx-size', '16384', '-ngl', '99']), 16384)
  assert.equal(ctxFromArgs(['-ngl', '99']), null)
  assert.equal(ctxFromArgs(null), null)
})

test('modèle unique : nom, fenêtre d’un emplacement, quel que soit le modèle demandé', async (t) => {
  const { base } = await fakeServer(t, singleRoutes())
  const p = providerFromConfig({ type: 'llamacpp', baseUrl: base + '/v1' }, 'C:\\ancien\\autre.gguf')
  assert.deepEqual(await p.listModels(), [{ id: FILE, label: 'Qwen4-35B-A3B-Q4_K_M', contextLength: 32768 }])
  assert.equal(await p.getContextLength(), 32768, '/props (emplacement) passe avant meta.n_ctx (total)')
  assert.equal(await p.getContextLength(FILE), 32768)
})

test('modèle unique sans /props : meta.n_ctx de /v1/models', async (t) => {
  const routes = singleRoutes()
  delete routes['GET /props']
  const { base } = await fakeServer(t, routes)
  const p = providerFromConfig({ type: 'llamacpp', baseUrl: base + '/v1' }, FILE)
  assert.equal(await p.getContextLength(), 131072)
  assert.equal((await p.listModels())[0].contextLength, 131072)
})

test('niveaux de raisonnement : ceux que le gabarit accepte, ramenés au plus proche à l’envoi', async (t) => {
  const { base, seen } = await fakeServer(t, singleRoutes())
  const p = providerFromConfig({ type: 'llamacpp', baseUrl: base + '/v1' }, FILE)
  const caps = await p.reasoningCapabilities()
  assert.deepEqual(caps.levels.map((l) => l.id), ['default', 'none', 'low', 'high', 'xhigh'])
  assert.match(caps.levels[0].note, /--reasoning-effort/)
  assert.match(caps.preserve.find((x) => x.id === 'session').note, /preserve_thinking: true/)

  const sent = []
  for (const level of ['default', 'medium', 'max', 'none', 'low']) {
    await p.streamChat({ messages: [{ role: 'user', content: 'x' }], options: { reasoning: level }, onToken() {} })
    const chat = seen.filter((r) => r.method === 'POST').at(-1).body
    sent.push(Object.hasOwn(chat, 'reasoning_effort') ? chat.reasoning_effort : '(rien)')
  }
  assert.deepEqual(sent, ['(rien)', 'high', 'xhigh', 'none', 'low'])
})

test('requête de chat : raisonnement passé renvoyé, preserve_thinking pour toute la session, repeat_penalty', async (t) => {
  const { base, seen } = await fakeServer(t, singleRoutes())
  const p = providerFromConfig({ type: 'llamacpp', baseUrl: base + '/v1' }, FILE)
  let text = ''
  const messages = [
    { role: 'user', content: 'a' },
    { role: 'assistant', content: '<think>R1</think>b' },
    { role: 'user', content: 'c' },
  ]
  await p.streamChat({ messages, options: { preserveThinking: 'session', repeatPenalty: 1.1 }, onToken: (s) => { text += s } })
  assert.equal(text, '<think>Je lis.</think>Fini.')
  const body = seen.find((r) => r.method === 'POST').body
  assert.equal(body.model, FILE)
  assert.deepEqual(body.chat_template_kwargs, { preserve_thinking: true })
  assert.equal(body.messages[1].content, 'b')
  assert.equal(body.messages[1].reasoning_content, 'R1')
  assert.equal(body.repeat_penalty, 1.1)
  assert.ok(!Object.hasOwn(body, 'reasoning_effort'), 'rien envoyé par défaut')
})

test('gabarit sans niveaux annoncés : « Sans » seulement ; gabarit qui lit le niveau sans liste : niveaux génériques', () => {
  assert.deepEqual(reasoning.llamacppCapabilities({}, {}).levels.map((l) => l.id), ['default', 'none'])
  assert.deepEqual(reasoning.llamacppCapabilities({ supports_reasoning_effort: true }).levels.map((l) => l.id), ['default', 'none', 'low', 'medium', 'high', 'xhigh', 'max'])
  assert.deepEqual(reasoning.llamacppCapabilities({ reasoning_effort_levels: ['minimal', 'medium', 'high'] }).levels.map((l) => [l.id, l.note || '']), [
    ['default', reasoning.llamacppCapabilities(null).levels[0].note], ['none', 'Réflexion coupée (reasoning_effort: none) si le modèle raisonne.'],
    ['low', 'Envoyé comme « minimal », le plus bas de ce modèle.'], ['medium', ''], ['high', ''],
  ])
  assert.equal(reasoning.llamacppEffort('low', ['minimal', 'medium', 'high']), 'medium', 'à égalité, le plus haut')
  assert.equal(reasoning.llamacppEffort('max', []), 'xhigh', 'niveaux inconnus : comme un serveur compatible')
  assert.match(reasoning.llamacppCapabilities({ supports_preserve_reasoning: false }, { scope: 'chat' }).preserve.find((x) => x.id === 'session').note, /même effet/)
  assert.equal(reasoning.llamacppCapabilities(null, { scope: 'chat' }).preserve.find((x) => x.id === 'session').label, 'Toute la conversation')
})

test('mode routeur : tous les modèles avec leur état ; /props seulement pour un modèle chargé', async (t) => {
  const models = {
    data: [
      { id: 'qwen4-35b', status: { value: 'loaded', args: ['llama-server', '-c', '131072'] } },
      { id: 'gemma-3-4b', status: { value: 'unloaded', args: ['llama-server', '--ctx-size', '8192'] } },
      { id: 'phi-4', status: { value: 'unloaded' } },
    ],
  }
  const { base, seen } = await fakeServer(t, {
    'GET /models': (_q, res) => json(res, models),
    'GET /props': (req, res) => {
      const model = new URL(req.url, 'http://x').searchParams.get('model')
      if (model !== 'qwen4-35b') { res.writeHead(400); return res.end('{"error":{"message":"model not loaded"}}') }
      json(res, { default_generation_settings: { n_ctx: 65536 }, chat_template_caps: QWEN_CAPS })
    },
    'POST /v1/chat/completions': (_q, res) => chatStream(res),
  })
  const p = providerFromConfig({ type: 'llamacpp', baseUrl: base + '/v1' }, 'qwen4-35b')
  assert.deepEqual(await p.listModels(), [
    { id: 'qwen4-35b', label: 'qwen4-35b', contextLength: 65536, state: 'loaded' },
    { id: 'gemma-3-4b', label: 'gemma-3-4b', contextLength: 8192, state: 'unloaded' },
    { id: 'phi-4', label: 'phi-4', state: 'unloaded' },
  ])
  const propsCalls = seen.filter((r) => r.url.startsWith('/props'))
  assert.equal(propsCalls.length, 1, 'aucun chargement provoqué par la liste')
  assert.match(propsCalls[0].url, /model=qwen4-35b/)
  assert.match(propsCalls[0].url, /autoload=false/)

  assert.equal(await p.getContextLength('gemma-3-4b'), 8192, 'pas chargé : -c de ses arguments')
  assert.equal(await p.getContextLength('phi-4'), null)
  assert.equal(await p.getContextLength('absent'), null, 'routeur : pas de supposition')

  // Modèle pas encore chargé : niveaux génériques, et le chat le demande par son nom.
  const cold = providerFromConfig({ type: 'llamacpp', baseUrl: base + '/v1' }, 'phi-4')
  assert.deepEqual((await cold.reasoningCapabilities()).levels.map((l) => l.id), ['default', 'none', 'low', 'medium', 'high', 'xhigh', 'max'])
  await cold.streamChat({ messages: [{ role: 'user', content: 'x' }], options: { reasoning: 'medium' }, onToken() {} })
  const chat = seen.filter((r) => r.method === 'POST').at(-1).body
  assert.equal(chat.model, 'phi-4')
  assert.equal(chat.reasoning_effort, 'medium')
  assert.equal(seen.filter((r) => r.url.startsWith('/props')).length, 1, 'toujours aucun /props pour un modèle non chargé')
})

test('serveur arrêté : erreur claire à la liste, null pour la fenêtre et niveaux génériques', async () => {
  const p = providerFromConfig({ type: 'llamacpp', baseUrl: 'http://127.0.0.1:1/v1' }, 'm')
  await assert.rejects(p.listModels(), /llama\.cpp|127\.0\.0\.1:1/)
  assert.equal(await p.getContextLength(), null)
  assert.ok((await p.reasoningCapabilities()).levels.length > 2)
})

// --- Essais Qwen4 du 14 déc. 2026 (docs/essais-qwen4-2026-12-14.md) -----------------------

test('serveur local éteint : « est-il lancé ? » au lieu d’Internet, proxy ou pare-feu (n° 8)', () => {
  const { networkError } = require('../utils/AiProviders/errors')
  const refused = Object.assign(new Error('fetch failed'), { cause: { code: 'ECONNREFUSED' } })
  for (const url of ['http://127.0.0.1:8081/v1', 'http://localhost:1234/v1', 'http://[::1]:8080', 'http://127.0.1.1:5000']) {
    const msg = networkError({ label: 'LLamaCPP', url, cause: refused }).message
    assert.match(msg, /le serveur ne répond pas sur ce port : est-il lancé \?/, url)
    assert.doesNotMatch(msg, /Internet/, url)
  }
  const remote = networkError({ label: 'OpenAI', url: 'https://api.openai.com/v1', cause: refused }).message
  assert.match(remote, /vérifiez la connexion Internet, le proxy ou le pare-feu\. \(ECONNREFUSED\)/)
})

test('LM Studio : modèle pas encore chargé → taille de contexte inconnue, pas son maximum (n° 10)', async (t) => {
  let state = 'not-loaded'
  const { base } = await fakeServer(t, {
    'GET /api/v0/models': (_req, res) => json(res, { data: [state === 'loaded'
      ? { id: 'qwen4', state, loaded_context_length: 131072, max_context_length: 1048576 }
      : { id: 'qwen4', state, max_context_length: 1048576 }] }),
  })
  const p = providerFromConfig({ type: 'lmstudio', baseUrl: `${base}/v1` }, 'qwen4')
  assert.equal(await p.getContextLength(), null)
  state = 'loaded'
  assert.equal(await p.getContextLength(), 131072)
})

test('LM Studio : état du modèle lu pour attendre son rechargement (n° 20)', async (t) => {
  let state = 'not-loaded'
  const { base } = await fakeServer(t, {
    'GET /api/v0/models': (_req, res) => json(res, { data: [{ id: 'qwen4', state, max_context_length: 1048576 }] }),
  })
  const p = providerFromConfig({ type: 'lmstudio', baseUrl: `${base}/v1` }, 'qwen4')
  assert.equal(await p.modelState(), 'not-loaded')
  state = 'loaded'
  assert.equal(await p.modelState(), 'loaded')
  assert.equal(await p.modelState('autre'), null, 'modèle absent de la liste')
  const down = providerFromConfig({ type: 'lmstudio', baseUrl: 'http://127.0.0.1:9/v1' }, 'qwen4')
  assert.equal(await down.modelState(), null, 'serveur injoignable')
})
