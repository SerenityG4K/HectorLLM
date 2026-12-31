'use strict'

// Taille de contexte d'un modèle (utils/contextWindow) : relue quand le modèle a pu être rechargé
// avec une autre fenêtre, jamais supposée à la place de la vraie. Faux LM Studio, faux Ollama.

const test = require('node:test')
const assert = require('node:assert/strict')
const http = require('node:http')

const contextWindow = require('../utils/contextWindow')
const { providerFromConfig } = require('../utils/AiProviders')

/** Faux LM Studio : `state.loaded` = fenêtre du modèle chargé, null s'il ne l'est pas. */
async function lmStudio(t, state) {
  state.reads = 0
  const server = http.createServer((_req, res) => {
    state.reads++
    const model = { id: 'qwen4', max_context_length: 1048576, state: state.loaded ? 'loaded' : 'not-loaded', ...(state.loaded ? { loaded_context_length: state.loaded } : {}) }
    setTimeout(() => {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ data: [model] }))
    }, state.delay || 0)
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(() => { server.closeAllConnections(); server.close() })
  return providerFromConfig({ type: 'lmstudio', baseUrl: `http://127.0.0.1:${server.address().port}/v1` }, 'qwen4')
}

/** Fournisseur factice qui compte ses lectures. */
function fake(value, props = {}) {
  const p = { baseUrl: `http://fake/${Math.random()}`, model: 'm', reads: 0, value, async getContextLength() { p.reads++; return p.value }, ...props }
  return p
}

test('LM Studio : modèle rechargé de 8k à 128k → la nouvelle fenêtre est lue, pas l’ancienne', async (t) => {
  const state = { loaded: 8192 }
  const p = await lmStudio(t, state)
  assert.equal(await contextWindow.read(p, 'qwen4'), 8192)
  state.loaded = 131072
  assert.equal(await contextWindow.read(p, 'qwen4', { fresh: true }), 131072)
  assert.equal(await contextWindow.read(p, 'qwen4'), 131072, 'et gardée pour les lectures suivantes')
  assert.ok(p.contextTtl <= 5000, 'une lecture ordinaire suit aussi, en quelques secondes')
})

test('LM Studio : modèle déchargé → fenêtre inconnue à l’écran ; le moteur garde la dernière lue, sans la tenir pour sûre', async (t) => {
  const state = { loaded: 131072 }
  const p = await lmStudio(t, state)
  assert.deepEqual(await contextWindow.resolve(p, 'qwen4'), { value: 131072, known: true })
  state.loaded = null
  assert.equal(await contextWindow.shown(p, 'qwen4', { fresh: true }), null, 'ni l’ancienne, ni 32k supposés')
  assert.deepEqual(await contextWindow.resolve(p, 'qwen4', { fresh: true }), { value: 131072, known: false })
})

test('modèle jamais lu : 32k supposés par le moteur, montrés seulement si le serveur ne dit jamais la fenêtre', async (t) => {
  const p = await lmStudio(t, { loaded: null })
  assert.deepEqual(await contextWindow.resolve(p, 'qwen4'), { value: 32768, known: false })
  assert.equal(await contextWindow.shown(p, 'qwen4'), null, 'LM Studio la dira une fois le modèle chargé')
  assert.equal(await contextWindow.shown(fake(null), 'm'), 32768, 'c’est la fenêtre dont le moteur se sert')
})

test('fenêtre propre au modèle (service distant) : lue une fois ; une réponse vide est redemandée si on y tient', async () => {
  const cloud = fake(1000000)
  for (let i = 0; i < 3; i++) assert.equal(await contextWindow.read(cloud, 'm'), 1000000)
  assert.equal(cloud.reads, 1)
  const silent = fake(null)
  await contextWindow.read(silent, 'm')
  await contextWindow.read(silent, 'm')
  assert.equal(silent.reads, 1, 'serveur éteint : pas d’attente à chaque ouverture de session')
  silent.value = 4096
  assert.equal(await contextWindow.read(silent, 'm', { fresh: true }), 4096)
})

test('lectures simultanées partagées ; serveur trop lent → dernière valeur lue', async (t) => {
  const state = { loaded: 65536 }
  const p = await lmStudio(t, state)
  assert.deepEqual(await Promise.all([1, 2, 3].map(() => contextWindow.read(p, 'qwen4'))), [65536, 65536, 65536])
  assert.equal(state.reads, 1)
  Object.assign(state, { loaded: 131072, delay: 150 })
  assert.equal(await contextWindow.read(p, 'qwen4', { fresh: true, timeoutMs: 20 }), 65536)
  await new Promise((resolve) => setTimeout(resolve, 250))
  assert.equal(await contextWindow.read(p, 'qwen4'), 131072, 'la réponse tardive a servi')
})

test('serveur compatible OpenAI : relu en quelques secondes sur cette machine, rarement à distance', () => {
  const at = (type, baseUrl) => providerFromConfig({ type, baseUrl }, 'm')
  assert.ok(at('openai-compatible', 'http://127.0.0.1:8081/v1').contextTtl <= 5000)
  assert.ok(at('llamacpp', 'http://192.168.1.20:8080').contextTtl <= 5000)
  assert.ok(at('openai-compatible', 'https://openrouter.ai/api/v1').contextTtl >= 60000)
})

/**
 * Faux Ollama : `state.loaded` = entrées de /api/ps, `state.show` = réponse de /api/show. Une
 * requête de chat charge le modèle avec la fenêtre `state.window`, comme le vrai.
 */
async function ollama(t, state, model = 'llama3') {
  state.chats = []
  const server = http.createServer(async (req, res) => {
    const chunks = []
    for await (const c of req) chunks.push(c)
    const send = (value) => { res.writeHead(200, { 'Content-Type': 'application/json' }); res.end(JSON.stringify(value) + '\n') }
    if (req.url === '/api/ps') return send({ models: state.loaded })
    if (req.url === '/api/show') return send(state.show)
    state.chats.push(JSON.parse(Buffer.concat(chunks).toString()))
    state.loaded = [{ name: 'llama3:latest', model: 'llama3:latest', context_length: state.window }]
    send({ message: { content: 'Bonjour' }, done: true })
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(() => { server.closeAllConnections(); server.close() })
  return providerFromConfig({ type: 'ollama', baseUrl: `http://127.0.0.1:${server.address().port}` }, model)
}
const SHOW = { parameters: 'stop                           "<|eot_id|>"\ntemperature                    0.7', model_info: { 'general.architecture': 'llama', 'llama.context_length': 131072 } }

test('Ollama : fenêtre du modèle chargé (/api/ps), jamais son maximum ; inconnue avant le premier message', async (t) => {
  const state = { loaded: [], show: SHOW, window: 4096 }
  const p = await ollama(t, state)
  assert.deepEqual(await contextWindow.resolve(p, 'llama3'), { value: 32768, known: false })
  assert.equal(await contextWindow.shown(p, 'llama3'), null, 'ni 128k, ni 32k supposés')

  await p.streamChat({ messages: [{ role: 'user', content: 'x' }], onToken() {} })
  assert.ok(!JSON.stringify(state.chats).includes('num_ctx'), 'la fenêtre reste celle du serveur')
  assert.deepEqual(await contextWindow.resolve(p, 'llama3', { fresh: true }), { value: 4096, known: true }, 'chargé par la requête')
  assert.ok(p.contextTtl <= 5000, 'rechargé avec une autre fenêtre : suivi en quelques secondes')

  state.loaded = []
  assert.deepEqual(await contextWindow.resolve(p, 'llama3', { fresh: true }), { value: 4096, known: false }, 'déchargé après une pause')
})

test('Ollama : noms équivalents, un autre modèle chargé ne compte pas', async (t) => {
  const state = { loaded: [{ name: 'qwen4:8b', model: 'qwen4:8b', context_length: 65536 }, { name: 'llama3:latest', model: 'llama3:latest', context_length: 8192 }], show: SHOW }
  const p = await ollama(t, state)
  for (const name of ['llama3', 'llama3:latest', 'Llama3', 'registry.ollama.ai/library/llama3']) assert.equal(await p.getContextLength(name), 8192, name)
  assert.equal(await p.getContextLength('qwen4:8b'), 65536)
  assert.equal(await p.getContextLength('qwen4'), null, 'qwen4:latest est un autre modèle')
  assert.equal(await p.getContextLength('hf.co/bartowski/llama3'), null)
})

test('Ollama : num_ctx du Modelfile quand /api/ps ne dit rien ; ancienne version sans context_length → inconnue', async (t) => {
  const withCtx = (n) => ({ ...SHOW, parameters: `num_ctx                        ${n}\nstop    "<|eot_id|>"` })
  const state = { loaded: [], show: withCtx(16384) }
  const p = await ollama(t, state)
  assert.equal(await p.getContextLength(), 16384)
  state.show = withCtx(1000000)
  assert.equal(await p.getContextLength(), 131072, 'ramené au maximum du modèle, comme le fait Ollama')
  Object.assign(state, { loaded: [{ name: 'llama3:latest', model: 'llama3:latest', size: 1 }], show: SHOW })
  assert.equal(await p.getContextLength(), null)
  // Modèle hébergé par Ollama : jamais chargé ici, servi avec son maximum.
  Object.assign(state, { loaded: [], show: { ...SHOW, remote_host: 'https://ollama.com:443', remote_model: 'llama3' } })
  assert.equal(await p.getContextLength(), 131072)
  const down = providerFromConfig({ type: 'ollama', baseUrl: 'http://127.0.0.1:1' }, 'llama3')
  assert.equal(await contextWindow.read(down, 'llama3'), null, 'serveur éteint')
})
