'use strict'

// Taille de contexte d'un modèle (utils/contextWindow) : relue quand le modèle a pu être rechargé
// avec une autre fenêtre, jamais supposée à la place de la vraie. Faux LM Studio.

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
