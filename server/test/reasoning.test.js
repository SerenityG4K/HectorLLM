'use strict'

// Contrôle du raisonnement (utils/reasoning.js) : niveaux proposés par modèle, traduction
// dans le paramètre de chaque fournisseur, conservation du raisonnement renvoyé, routes.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

// Base jetable AVANT tout require touchant la base.
const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-reasoning-test-'))
process.env.HECTOR_DATA_DIR = testDir
// Faux dossier de LM Studio (jamais l'installation réelle).
const lmHome = path.join(testDir, 'lmstudio')
process.env.HECTOR_LMSTUDIO_HOME = lmHome

const { getDb } = require('../utils/database')
const { createApp } = require('../app')
const reasoning = require('../utils/reasoning')
const { LMStudioProvider } = require('../utils/AiProviders/lmstudio')
const { OpenAICompatibleProvider } = require('../utils/AiProviders/openaiCompatible')
const { OllamaProvider } = require('../utils/AiProviders/ollama')
const { OpenAIProvider } = require('../utils/AiProviders/openai')
const { AnthropicProvider } = require('../utils/AiProviders/anthropic')
const { GeminiProvider } = require('../utils/AiProviders/gemini')
const thinking = require('../utils/AiProviders/lmstudio/thinking')
const settings = require('../models/setting')

function writeFile(rel, content) {
  const file = path.join(lmHome, ...rel.split('/'))
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, typeof content === 'string' ? content : JSON.stringify(content))
}

const QWEN_TEMPLATE = "{%- set preserve_thinking = preserve_thinking | default(true) -%}"
const GEMMA_TEMPLATE = "{%- set preserve_thinking = preserve_thinking | default(false) -%}"
const BONSAI_TEMPLATE = "{%- if preserve_thinking is undefined or preserve_thinking is true or loop.index0 > ns.last_query_index %}"

// Installation LM Studio de test : un modèle du Hub réglé par l'utilisateur, un modèle du Hub
// à sa valeur par défaut, un modèle du Hub sans ce champ (gabarit), un GGUF seul (gabarit).
writeFile('hub/models/qwen/qwen-preso/model.yaml', `model: qwen/qwen-preso
customFields:
  - key: reasoningEffort
    type: select
    defaultValue: high
  - key: preserveThinking
    displayName: Preserve Thinking
    type: boolean
    defaultValue: true
    effects:
      - type: setJinjaVariable
        variable: preserve_thinking
`)
writeFile('.internal/user-concrete-model-default-config/qwen/qwen-preso.json', { operation: { fields: [{ key: 'ext.virtualModel.customField.qwen.qwenpreso.preserveThinking', value: false }] } })
writeFile('hub/models/qwen/qwen-defaut/model.yaml', `model: qwen/qwen-defaut
customFields:
  - key: preserveThinking
    type: boolean
    defaultValue: true
`)
writeFile('hub/models/google/gemma-test/model.yaml', `model: google/gemma-test
customFields:
  - key: enableThinking
    type: boolean
    defaultValue: true
`)
writeFile('.internal/model-index-cache.json', { models: [
  { indexedModelIdentifier: 'google/gemma-test', metadata: { gguf: { chatTemplate: GEMMA_TEMPLATE } } },
  { indexedModelIdentifier: 'qwen/qwen-defaut', metadata: { gguf: { chatTemplate: QWEN_TEMPLATE } } },
  { indexedModelIdentifier: 'prism-ml/Bonsai-GGUF/Bonsai-Q2_0.gguf', defaultIdentifier: 'bonsai-test', autoIdentifiers: ['bonsai-test', 'prism-ml/bonsai-test'], metadata: { gguf: { chatTemplate: BONSAI_TEMPLATE } } },
] })

after(() => {
  getDb().close()
  fs.rmSync(testDir, { recursive: true, force: true })
})

const ids = (caps) => caps.levels.map((l) => l.id)

test('niveaux proposés : adaptés au fournisseur et au modèle, « Par défaut » toujours en premier', () => {
  const lm = reasoning.capabilities('lmstudio', 'qwen/qwen4-35b-a3b')
  assert.deepEqual(ids(lm), ['default', 'none', 'low', 'medium', 'high', 'xhigh', 'max'])
  assert.match(lm.levels.find((l) => l.id === 'max').note, /xhigh/)
  assert.deepEqual(lm.preserve.map((p) => p.id), ['turn', 'session', 'off'])
  // Modèle OpenAI qui ne raisonne pas : seul « Par défaut ».
  assert.deepEqual(ids(reasoning.capabilities('openai', 'gpt-4.1')), ['default'])
  assert.match(reasoning.capabilities('openai', 'gpt-5').levels.find((l) => l.id === 'none').note, /minimal/)
  // gpt-oss sous Ollama ne désactive pas son raisonnement.
  assert.match(reasoning.capabilities('ollama', 'gpt-oss:20b').levels.find((l) => l.id === 'none').note, /low/)
  // Claude et Gemini gèrent eux-mêmes la conservation.
  assert.match(reasoning.capabilities('anthropic', 'claude-opus-5').preserve[0].note, /sans effet/)
  assert.match(reasoning.capabilities('gemini', 'gemini-3-pro').levels.find((l) => l.id === 'medium').note, /high/)
  for (const caps of [lm, reasoning.capabilities('anthropic', 'x'), reasoning.capabilities('gemini', 'gemini-2.5-flash')]) {
    assert.equal(caps.levels[0].id, 'default')
    assert.equal(caps.levels[0].label, 'Par défaut')
  }
})

test('traduction des niveaux : LM Studio, OpenAI, Ollama, Gemini', () => {
  assert.equal(reasoning.compatEffort('default'), null)
  assert.equal(reasoning.compatEffort('none'), 'none')
  assert.equal(reasoning.compatEffort('max'), 'xhigh', 'LM Studio refuse « max »')
  assert.equal(reasoning.compatEffort('on'), null, '« on » est propre à LM Studio')
  assert.equal(reasoning.lmstudioEffort('default'), null)
  assert.equal(reasoning.lmstudioEffort('none'), 'none')
  assert.equal(reasoning.lmstudioEffort('on'), 'high', 'modèle off/on : toute valeur sauf none active la réflexion')
  assert.equal(reasoning.lmstudioEffort('max'), 'xhigh')
  assert.equal(reasoning.openaiEffort('on', 'gpt-5'), null)
  assert.equal(reasoning.ollamaThink('on', 'qwen3'), true)
  assert.equal(reasoning.ollamaThink('on', 'gpt-oss:20b'), undefined)
  assert.equal(reasoning.geminiThinking('on', 'gemini-3-pro'), null)
  assert.equal(reasoning.validateLevel('on'), 'on')
  assert.equal(reasoning.openaiEffort('high', 'gpt-4.1'), null, 'modèle sans raisonnement : rien')
  assert.equal(reasoning.openaiEffort('none', 'gpt-5'), 'minimal')
  assert.equal(reasoning.openaiEffort('none', 'gpt-5.1'), 'none')
  assert.equal(reasoning.openaiEffort('max', 'gpt-5'), 'high')
  assert.equal(reasoning.openaiEffort('max', 'gpt-5.2'), 'xhigh')
  assert.equal(reasoning.ollamaThink('default', 'qwen3'), undefined)
  assert.equal(reasoning.ollamaThink('none', 'qwen3'), false)
  assert.equal(reasoning.ollamaThink('medium', 'qwen3'), true)
  assert.equal(reasoning.ollamaThink('none', 'gpt-oss:20b'), 'low')
  assert.equal(reasoning.ollamaThink('max', 'gpt-oss:20b'), 'high')
  assert.deepEqual(reasoning.geminiThinking('none', 'gemini-2.5-flash'), { thinkingBudget: 0 })
  assert.deepEqual(reasoning.geminiThinking('none', 'gemini-2.5-pro'), { thinkingBudget: 128 })
  assert.deepEqual(reasoning.geminiThinking('max', 'gemini-2.5-flash'), { thinkingBudget: 24576 })
  assert.deepEqual(reasoning.geminiThinking('medium', 'gemini-3-pro'), { thinkingLevel: 'high' })
  assert.deepEqual(reasoning.geminiThinking('none', 'gemini-3-flash'), { thinkingLevel: 'minimal' })
  assert.equal(reasoning.normalizeLevel('bidon'), 'default')
  assert.throws(() => reasoning.validateLevel('bidon'), /Niveau de raisonnement inconnu/)
  assert.throws(() => reasoning.validatePreserve('toujours'), /Conservation du raisonnement inconnue/)
})

test('LM Studio et compatibles OpenAI : reasoning_effort seulement s’il est choisi, sinon celui de l’instance', () => {
  const msgs = [{ role: 'user', content: 'x' }]
  const lm = new LMStudioProvider({ baseUrl: 'http://127.0.0.1:1/v1', model: 'qwen' })
  assert.equal(lm.buildBody({ messages: msgs }).reasoning_effort, undefined, 'par défaut : rien')
  assert.equal(lm.buildBody({ messages: msgs, options: { reasoning: 'max' } }).reasoning_effort, 'xhigh')
  assert.equal(lm.buildBody({ messages: msgs, options: { reasoning: 'none' } }).reasoning_effort, 'none')
  const withInstance = new OpenAICompatibleProvider({ baseUrl: 'http://127.0.0.1:1/v1', model: 'm', options: { reasoningEffort: 'low' } })
  assert.equal(withInstance.buildBody({ messages: msgs }).reasoning_effort, 'low', 'réglage de l’instance gardé par défaut')
  assert.equal(withInstance.buildBody({ messages: msgs, options: { reasoning: 'high' } }).reasoning_effort, 'high', 'le choix de la session prime')
  const openai = new OpenAIProvider({ apiKey: 'sk-test', model: 'gpt-5.2' })
  assert.equal(openai.buildBody({ messages: msgs, options: { reasoning: 'max' } }).reasoning_effort, 'xhigh')
  // « Toute la session » : preserve_thinking passé au gabarit (llama.cpp, vLLM), jamais par défaut.
  assert.deepEqual(withInstance.buildBody({ messages: msgs, options: { preserveThinking: 'session' } }).chat_template_kwargs, { preserve_thinking: true })
  assert.equal(withInstance.buildBody({ messages: msgs }).chat_template_kwargs, undefined)
  assert.equal(withInstance.buildBody({ messages: msgs, options: { preserveThinking: 'off' } }).chat_template_kwargs, undefined)
  assert.ok(withInstance.degradable.includes('chat_template_kwargs'), 'retiré si le serveur le refuse')
  // LM Studio l'ignore : jamais envoyé ; « Activé » part comme high.
  assert.equal(lm.buildBody({ messages: msgs, options: { preserveThinking: 'session' } }).chat_template_kwargs, undefined)
  assert.equal(lm.buildBody({ messages: msgs, options: { reasoning: 'on' } }).reasoning_effort, 'high')
})

test('LM Studio : Preserve Thinking lu dans ses réglages (utilisateur, model.yaml, gabarit)', () => {
  thinking.clearCache()
  const local = 'http://127.0.0.1:1234/v1'
  assert.deepEqual(thinking.preserveOf(local, 'qwen/qwen-preso'), { value: false, source: 'user', configurable: true }, 'réglage de l’utilisateur')
  assert.deepEqual(thinking.preserveOf(local, 'qwen/qwen-defaut'), { value: true, source: 'model', configurable: true }, 'défaut du model.yaml')
  assert.deepEqual(thinking.preserveOf(local, 'google/gemma-test'), { value: false, source: 'template', configurable: false }, 'champ absent : gabarit')
  assert.deepEqual(thinking.preserveOf(local, 'bonsai-test'), { value: true, source: 'template', configurable: false }, 'GGUF seul : gabarit')
  assert.deepEqual(thinking.preserveOf(local, 'inconnu'), { value: null, source: null, configurable: false })
  assert.equal(thinking.preserveOf('http://192.168.1.20:1234/v1', 'qwen/qwen-preso').remote, true, 'LM Studio distant : illisible')
  assert.equal(thinking.preserveOf(local, '../../etc/x').value, null, 'chemin refusé')
  assert.equal(thinking.templateDefault('{{ messages }}'), null)
  assert.equal(thinking.yamlDefault('customFields:\n  - key: preserveThinking\n    defaultValue: false\n'), false)
})

test('LM Studio : niveaux annoncés par le serveur, conservation qui suit son réglage', async () => {
  thinking.clearCache()
  const bonsai = reasoning.lmstudioCapabilities({ supported: true, options: ['off', 'on'], default: 'on' }, { value: true, source: 'template', configurable: false })
  assert.deepEqual(ids(bonsai), ['default', 'none', 'on'])
  assert.match(bonsai.levels[0].note, /Activé/)
  assert.deepEqual(bonsai.preserve, [])
  assert.equal(bonsai.preserveFixed.label, 'Toute la session')
  assert.match(bonsai.preserveFixed.note, /gabarit/)
  const qwen4 = reasoning.lmstudioCapabilities({ supported: true, options: ['off', 'low', 'high', 'xhigh', 'on'], default: 'high' }, { value: false, source: 'user' }, { scope: 'chat' })
  assert.deepEqual(ids(qwen4), ['default', 'none', 'low', 'high', 'xhigh'], '« on » d’un modèle à niveaux = « Par défaut »')
  assert.match(qwen4.levels[0].note, /Élevé/)
  assert.equal(qwen4.preserveFixed.label, 'Tour en cours')
  assert.match(qwen4.preserveFixed.note, /réglages de ce modèle/)
  assert.deepEqual(ids(reasoning.lmstudioCapabilities({ supported: false, options: [], default: null }, null)), ['default'])
  assert.deepEqual(ids(reasoning.lmstudioCapabilities(null, null)), ['default', 'none', 'low', 'medium', 'high', 'xhigh', 'max'], 'serveur muet : liste générique')
  assert.equal(reasoning.lmstudioCapabilities(null, { value: true }, { scope: 'chat' }).preserveFixed.label, 'Toute la conversation')

  // Le corps envoyé suit le réglage de LM Studio, pas celui de la session.
  const pd = (text, model) => ({ type: 'lmstudio', model, data: null, reasoning: text })
  const history = (model) => [
    { role: 'user', content: 'a' },
    { role: 'assistant', content: 'b', provider_data: pd('avant', model) },
    { role: 'user', content: 'c' },
    { role: 'assistant', content: '', tool_calls: [{ id: 'x', type: 'function', function: { name: 'LS', arguments: '{}' } }], provider_data: pd('pendant', model) },
    { role: 'tool', tool_call_id: 'x', content: 'ok' },
  ]
  const keeps = new LMStudioProvider({ baseUrl: 'http://127.0.0.1:1234/v1', model: 'qwen/qwen-defaut' })
  const sent = keeps.buildBody({ messages: history('qwen/qwen-defaut'), options: { preserveThinking: 'off' } }).messages
  assert.equal(sent[1].reasoning_content, 'avant', 'Preserve Thinking activé : tours précédents renvoyés')
  assert.equal(sent[3].reasoning_content, 'pendant')
  const drops = new LMStudioProvider({ baseUrl: 'http://127.0.0.1:1234/v1', model: 'qwen/qwen-preso' })
  const sent2 = drops.buildBody({ messages: history('qwen/qwen-preso'), options: { preserveThinking: 'session' } }).messages
  assert.equal(sent2[1].reasoning_content, undefined, 'désactivé : tour précédent non renvoyé')
  assert.equal(sent2[3].reasoning_content, 'pendant', 'tour en cours toujours renvoyé')

  // Lecture des options sur l'API native (faux LM Studio).
  const server = http.createServer((req, res) => {
    if (req.url !== '/api/v1/models') { res.writeHead(404); return res.end() }
    res.writeHead(200, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify({ models: [
      { key: 'qwen/qwen-defaut', capabilities: { reasoning: { allowed_options: ['off', 'low', 'high', 'on'], default: 'high' } }, loaded_instances: [{ id: 'qwen/qwen-defaut:2' }] },
      { key: 'plain', capabilities: { vision: false } },
    ] }))
  })
  await new Promise((r) => server.listen(0, '127.0.0.1', r))
  try {
    const url = `http://127.0.0.1:${server.address().port}/v1`
    assert.deepEqual(await thinking.reasoningOf(url, 'qwen/qwen-defaut:2'), { supported: true, options: ['off', 'low', 'high', 'on'], default: 'high' }, 'instance chargée reconnue')
    assert.deepEqual(await thinking.reasoningOf(url, 'plain'), { supported: false, options: [], default: null })
    assert.equal(await thinking.reasoningOf(url, 'absent'), null)
    const caps = await new LMStudioProvider({ baseUrl: url, model: 'qwen/qwen-defaut' }).reasoningCapabilities()
    assert.deepEqual(ids(caps), ['default', 'none', 'low', 'high'])
    assert.equal(caps.preserveFixed.label, 'Toute la session')
  } finally {
    server.closeAllConnections()
    await new Promise((r) => server.close(r))
  }
  assert.equal(await thinking.reasoningOf('http://127.0.0.1:1/v1', 'x'), null, 'serveur injoignable')
})

test('conservation : tour en cours, toute la session ou jamais ; raisonnement du chat retiré du texte', () => {
  const pd = (reasoningText, model = 'm') => ({ type: 'lmstudio', model, data: null, reasoning: reasoningText })
  const history = [
    { role: 'user', content: 'Première demande' },
    // Chat : raisonnement écrit dans le contenu.
    { role: 'assistant', content: '<think>raisonnement du chat</think>Réponse 1' },
    { role: 'user', content: 'Deuxième demande' },
    { role: 'assistant', content: '', tool_calls: [{ id: 'a', type: 'function', function: { name: 'LS', arguments: '{}' } }], provider_data: pd('étape en cours') },
    { role: 'tool', tool_call_id: 'a', name: 'LS', content: 'x' },
  ]
  const lm = new LMStudioProvider({ baseUrl: 'http://127.0.0.1:1/v1', model: 'm' })
  const turn = lm.convertMessages(history)
  assert.equal(turn[1].content, 'Réponse 1', 'le raisonnement ne reste jamais dans le texte')
  assert.equal(turn[1].reasoning_content, undefined, 'tour précédent : non renvoyé')
  assert.equal(turn[3].reasoning_content, 'étape en cours')
  const session = lm.convertMessages(history, 'session')
  assert.equal(session[1].reasoning_content, 'raisonnement du chat', 'toute la session : renvoyé')
  assert.equal(session[3].reasoning_content, 'étape en cours')
  const off = lm.convertMessages(history, 'off')
  assert.ok(off.every((m) => m.reasoning_content === undefined), 'jamais : rien n’est renvoyé')
  assert.ok(!JSON.stringify(off).includes('provider_data'))
  // Même règle pour les serveurs compatibles OpenAI (via le corps de requête).
  const compat = new OpenAICompatibleProvider({ baseUrl: 'http://127.0.0.1:1/v1', model: 'm' })
  const body = compat.buildBody({ messages: history.map((m) => (m.provider_data ? { ...m, provider_data: { ...m.provider_data, type: 'openai-compatible' } } : m)), options: { preserveThinking: 'session' } })
  assert.equal(body.messages[1].reasoning_content, 'raisonnement du chat')
  assert.equal(body.messages[3].reasoning_content, 'étape en cours')
})

test('Ollama : think selon le niveau, raisonnement renvoyé dans thinking selon la règle', async (t) => {
  const seen = []
  const server = http.createServer(async (req, res) => {
    const chunks = []
    for await (const c of req) chunks.push(c)
    seen.push(JSON.parse(Buffer.concat(chunks).toString()))
    res.writeHead(200, { 'Content-Type': 'application/x-ndjson' })
    res.end(JSON.stringify({ message: { content: 'ok' }, done: true, done_reason: 'stop' }) + '\n')
  })
  await new Promise((r) => server.listen(0, '127.0.0.1', r))
  t.after(async () => { server.closeAllConnections(); await new Promise((r) => server.close(r)) })
  const url = `http://127.0.0.1:${server.address().port}`
  const messages = [{ role: 'user', content: 'a' }, { role: 'assistant', content: '<think>avant</think>Réponse' }, { role: 'user', content: 'b' }]
  await new OllamaProvider({ baseUrl: url, model: 'qwen3' }).streamChat({ messages, onToken() {} })
  await new OllamaProvider({ baseUrl: url, model: 'qwen3' }).streamChat({ messages, options: { reasoning: 'none', preserveThinking: 'session' }, onToken() {} })
  await new OllamaProvider({ baseUrl: url, model: 'gpt-oss:20b' }).streamChat({ messages, options: { reasoning: 'max' }, onToken() {} })
  assert.equal(seen[0].think, undefined, 'par défaut : rien')
  assert.equal(seen[0].messages[1].content, 'Réponse')
  assert.equal(seen[0].messages[1].thinking, undefined)
  assert.equal(seen[1].think, false)
  assert.equal(seen[1].messages[1].thinking, 'avant', 'toute la session : renvoyé')
  assert.equal(seen[2].think, 'high')
})

const CAPS = { thinking: { supported: true, types: { adaptive: { supported: true }, enabled: { supported: true } } }, effort: { supported: true, low: { supported: true }, medium: { supported: true }, high: { supported: true }, xhigh: { supported: false }, max: { supported: true } } }

test('Anthropic : sans → réflexion désactivée ; niveau → effort le plus proche ; budget sans réflexion adaptative', () => {
  const opus5 = new AnthropicProvider({ apiKey: 'sk-ant-test', model: 'claude-opus-5' })
  const info = { capabilities: CAPS, max_tokens: 128000 }
  const none = opus5.requestState(info, { reasoning: 'none' })
  assert.equal(none.thinking, 'disabled')
  assert.equal(none.effort, null)
  assert.deepEqual(opus5.buildParams({ messages: [{ role: 'user', content: 'x' }], tools: [], state: none }).thinking, { type: 'disabled' })
  const xhigh = opus5.requestState(info, { reasoning: 'xhigh' })
  assert.equal(xhigh.thinking, 'adaptive')
  assert.equal(xhigh.effort, 'high', 'xhigh non accepté par ce modèle : ramené à high')
  assert.equal(opus5.requestState(info, {}).effort, null, 'par défaut : aucun effort imposé')
  const older = new AnthropicProvider({ apiKey: 'sk-ant-test', model: 'claude-sonnet-4-5' })
  const enabledOnly = { capabilities: { thinking: { supported: true, types: { enabled: { supported: true } } } }, max_tokens: 64000 }
  const medium = older.requestState(enabledOnly, { reasoning: 'medium' })
  assert.equal(medium.thinking, 'enabled')
  assert.equal(medium.budget, reasoning.ANTHROPIC_BUDGETS.medium)
  assert.equal(older.requestState(enabledOnly, { reasoning: 'none' }).thinking, null, 'déjà désactivée sans paramètre')
})

test('Gemini : niveau (Gemini 3) ou budget (2.5) de réflexion, résumés toujours demandés', () => {
  const state = () => ({ plainSchemas: false, thoughts: true, reasoning: true, dummySignatures: false, callIds: new Map() })
  const msgs = [{ role: 'user', content: 'x' }]
  const g3 = new GeminiProvider({ apiKey: 'k', model: 'gemini-3-pro' })
  assert.deepEqual(g3.buildBody({ messages: msgs, options: { reasoning: 'medium' } }, state()).generationConfig.thinkingConfig, { includeThoughts: true, thinkingLevel: 'high' })
  assert.deepEqual(g3.buildBody({ messages: msgs }, state()).generationConfig.thinkingConfig, { includeThoughts: true }, 'par défaut : rien de plus')
  const flash = new GeminiProvider({ apiKey: 'k', model: 'gemini-2.5-flash' })
  assert.deepEqual(flash.buildBody({ messages: msgs, options: { reasoning: 'none' } }, state()).generationConfig.thinkingConfig, { includeThoughts: true, thinkingBudget: 0 })
  // Réglage refusé (400) : on y renonce et on réessaie.
  const s = state()
  assert.equal(flash.degrade({ status: 400, message: 'Invalid value at generation_config.thinking_config.thinking_budget' }, s), true)
  assert.equal(s.reasoning, false)
  assert.equal(flash.buildBody({ messages: msgs, options: { reasoning: 'none' } }, s).generationConfig.thinkingConfig.thinkingBudget, undefined)
})

async function appServer(t) {
  const app = createApp()
  const server = app.listen(0, '127.0.0.1')
  await new Promise((r) => server.once('listening', r))
  t.after(async () => { server.closeAllConnections(); await new Promise((r) => server.close(r)) })
  return `http://127.0.0.1:${server.address().port}`
}

async function api(base, method, url, body) {
  const res = await fetch(base + url, { method, headers: body ? { 'Content-Type': 'application/json' } : undefined, body: body ? JSON.stringify(body) : undefined })
  const text = await res.text()
  return { status: res.status, body: text ? JSON.parse(text) : null }
}

test('routes : niveaux d’un modèle, sessions et conversations (création, modification, validation)', async (t) => {
  const base = await appServer(t)
  // Faux LM Studio : options du modèle sur l'API native.
  const fake = http.createServer((req, res) => {
    res.writeHead(200, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify({ models: [{ key: 'qwen/qwen-defaut', capabilities: { reasoning: { allowed_options: ['off', 'on'], default: 'on' } } }] }))
  })
  await new Promise((r) => fake.listen(0, '127.0.0.1', r))
  t.after(async () => { fake.closeAllConnections(); await new Promise((r) => fake.close(r)) })
  settings.updateProvider('lmstudio', { baseUrl: `http://127.0.0.1:${fake.address().port}/v1` })
  const caps = await api(base, 'GET', '/api/reasoning?providerId=lmstudio&model=qwen%2Fqwen-defaut')
  assert.equal(caps.status, 200)
  assert.equal(caps.body.type, 'lmstudio')
  assert.deepEqual(ids(caps.body), ['default', 'none', 'on'], 'options annoncées par LM Studio')
  assert.deepEqual(caps.body.preserve, [])
  assert.equal(caps.body.preserveFixed.label, 'Toute la session')
  assert.equal((await api(base, 'GET', '/api/reasoning?providerId=inconnu')).status, 404)
  const chat = await api(base, 'GET', '/api/reasoning?providerId=lmstudio&model=qwen%2Fqwen-defaut&scope=chat')
  assert.equal(chat.body.preserveFixed.label, 'Toute la conversation')
  const unknown = await api(base, 'GET', '/api/reasoning?providerId=lmstudio&model=m')
  assert.deepEqual(ids(unknown.body), ['default', 'none', 'low', 'medium', 'high', 'xhigh', 'max'], 'modèle inconnu de LM Studio : liste générique')

  const root = fs.mkdtempSync(path.join(testDir, 'projet-'))
  const created = await api(base, 'POST', '/api/code/sessions', { root, reasoning: 'high' })
  assert.equal(created.status, 201)
  assert.equal(created.body.reasoning, 'high')
  assert.equal(created.body.preserveThinking, 'turn')
  const patched = await api(base, 'PATCH', `/api/code/sessions/${created.body.id}`, { preserveThinking: 'session', reasoning: 'none' })
  assert.equal(patched.status, 200)
  assert.equal(patched.body.reasoning, 'none')
  assert.equal(patched.body.preserveThinking, 'session')
  const refused = await api(base, 'PATCH', `/api/code/sessions/${created.body.id}`, { reasoning: 'extreme' })
  assert.equal(refused.status, 400)
  assert.match(refused.body.error, /Niveau de raisonnement inconnu/)

  const conv = await api(base, 'POST', '/api/conversations', { id: 'conv-r', providerId: 'lmstudio', model: 'm', reasoning: 'low' })
  assert.equal(conv.status, 201)
  assert.equal(conv.body.reasoning, 'low')
  assert.equal((await api(base, 'PATCH', '/api/conversations/conv-r', { preserveThinking: 'off' })).status, 200)
  const read = await api(base, 'GET', '/api/conversations/conv-r')
  assert.equal(read.body.preserveThinking, 'off')
  assert.equal(read.body.reasoning, 'low')
  assert.equal((await api(base, 'PATCH', '/api/conversations/conv-r', { preserveThinking: 'toujours' })).status, 400)
})
