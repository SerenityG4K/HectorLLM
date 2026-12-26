'use strict'

// Titre automatique (utils/autoTitle.js) : demandé au modèle AVANT le premier message d'une
// discussion ou d'une session Code, borné, annulable, avec un secours après la réponse.

const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-titre-'))
process.env.HECTOR_DATA_DIR = dataDir
process.env.HECTOR_LMSTUDIO_HOME = path.join(dataDir, 'lmstudio')

const { createApp } = require('../app')
const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const conversations = require('../models/conversation')
const sessions = require('../models/codeSession')
const { LLMProvider } = require('../utils/AiProviders/base')
const { deriveTitle, titleBefore, titleAfter } = require('../utils/autoTitle')

const bashPath = (() => { try { return require('../utils/code/tools/shell').detectShells().bash || null } catch { return null } })()

test.after(() => {
  getDb().close()
  fs.rmSync(dataDir, { recursive: true, force: true })
})

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

async function waitFor(what, fn, ms = 8000) {
  const end = Date.now() + ms
  for (;;) {
    const v = await fn()
    if (v) return v
    if (Date.now() > end) assert.fail(`délai dépassé : ${what}`)
    await sleep(15)
  }
}

async function listen(t, handler) {
  const server = http.createServer(handler)
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(() => { server.closeAllConnections(); return new Promise((resolve) => server.close(resolve)) })
  return `http://127.0.0.1:${server.address().port}`
}

// --- Fournisseur factice (sans réseau) -------------------------------------------------------

/** Fournisseur dont la réponse est une suite de morceaux ; `null` = attendre l'annulation. */
class Scripted extends LLMProvider {
  constructor(chunks, { delay = 0 } = {}) {
    super({})
    this.chunks = chunks
    this.delay = delay
    this.calls = []
    this.aborted = false
  }

  async streamChat({ messages, options, signal, onToken }) {
    this.calls.push({ messages, options })
    signal?.addEventListener('abort', () => { this.aborted = true })
    for (const c of this.chunks) {
      if (c === null) await new Promise((_, reject) => signal.addEventListener('abort', () => reject(new Error('coupé')), { once: true }))
      if (this.delay) await sleep(this.delay)
      signal?.throwIfAborted()
      onToken(c)
    }
    return { toolCalls: [] }
  }
}

const ask = (chunks, extra = {}) => titleBefore({ provider: new Scripted(chunks), text: 'Écris un poème sur la mer', settings: {}, ...extra })

test('titre provisoire : début du texte sur une ligne', () => {
  assert.equal(deriveTitle('  a \n  b '), 'a b')
  assert.equal(deriveTitle('x'.repeat(60)), 'x'.repeat(48) + '…')
  assert.equal(deriveTitle(null), '')
})

test('avant la réponse : le message seul est envoyé, raisonnement coupé et rien d’autre d’ajouté', async () => {
  const provider = new Scripted(['Poème ', 'sur la mer'])
  assert.equal(await titleBefore({ provider, text: 'Écris un poème sur la mer', settings: {} }), 'Poème sur la mer')
  const [{ messages, options }] = provider.calls
  assert.equal(messages.length, 1)
  assert.match(messages[0].content, /^Donne un titre très court[\s\S]*Ne réponds pas au message[\s\S]*Utilisateur : Écris un poème sur la mer\n\nTitre :$/)
  assert.doesNotMatch(messages[0].content, /Assistant :/)
  assert.deepEqual(options, { reasoning: 'none', purpose: 'title' }, 'le serveur du modèle décide du reste')
})

test('raisonnement refusé par le serveur : la requête repart une fois sans ce réglage', async () => {
  class Refusing extends Scripted {
    constructor(error) { super(['Un titre']); this.error = error }
    async streamChat(o) {
      if (!o.options.reasoning) return super.streamChat(o)
      this.calls.push({ options: o.options })
      throw this.error
    }
  }
  for (const error of [Object.assign(new Error('refusé'), { status: 400 }), new Error('HTTP 400 Bad Request — reasoning_effort')]) {
    const provider = new Refusing(error)
    assert.equal(await titleBefore({ provider, text: 'x', settings: {} }), 'Un titre')
    assert.deepEqual(provider.calls.map((c) => c.options), [{ reasoning: 'none', purpose: 'title' }, { purpose: 'title' }])
  }
  // Une panne ou un refus d'accès ne se règle pas en renvoyant la même demande.
  for (const error of [Object.assign(new Error('clé refusée'), { status: 401 }), new Error('Connexion impossible')]) {
    const provider = new Refusing(error)
    assert.equal(await titleBefore({ provider, text: 'x', settings: {} }), '')
    assert.equal(provider.calls.length, 1)
  }
})

test('après la réponse : l’échange complet, borné', async () => {
  const provider = new Scripted(['Un titre'])
  assert.equal(await titleAfter({ provider, text: 'q'.repeat(9000), answer: 'r'.repeat(9000), settings: {} }), 'Un titre')
  const { content } = provider.calls[0].messages[0]
  assert.match(content, /^Donne un titre très court \(3 à 6 mots\) résumant cet échange/)
  assert.match(content, /\nAssistant : r{3000}\n/)
  assert.ok(content.length < 6500)
})

test('réponse nettoyée : raisonnement, mise en forme, « Titre : », explications', async () => {
  assert.equal(await ask(['<think>', 'Voyons…\nmer', '</think>', '\n\n« Poème marin ».']), 'Poème marin')
  assert.equal(await ask(['**Titre : Poème marin**\n\nVoilà !']), 'Poème marin')
  assert.equal(await ask(['# "Poème marin"\n']), 'Poème marin')
  assert.equal(await ask(['Titre provisoire du projet']), 'Titre provisoire du projet')
  assert.equal(await ask(['<think>raisonnement jamais fermé']), '')
  assert.equal(await ask(['']), '')
})

test('un modèle qui répond au message au lieu de le titrer est coupé, rien n’est gardé', async () => {
  const provider = new Scripted([...Array(200).fill('La mer, la mer, toujours recommencée. '), null])
  assert.equal(await titleBefore({ provider, text: 'Écris un poème', settings: {} }), '')
  assert.equal(provider.aborted, true)
  // Un long raisonnement, lui, ne compte pas comme une réponse.
  assert.equal(await ask(['<think>', ...Array(50).fill('je réfléchis encore '), '</think>', 'Poème marin']), 'Poème marin')
})

test('bornes : attente du premier jeton, puis durée d’écriture ; annulation ; erreurs silencieuses', async () => {
  const silent = new Scripted([null])
  assert.equal(await titleBefore({ provider: silent, text: 'x', settings: {}, limits: { firstTokenMs: 30 } }), '')
  assert.equal(silent.aborted, true, 'la requête est vraiment annulée')
  const slow = new Scripted(['<think>', ...Array(100).fill('hum ')], { delay: 10 })
  assert.equal(await titleBefore({ provider: slow, text: 'x', settings: {}, limits: { firstTokenMs: 5000, writeMs: 40 } }), '')
  assert.equal(slow.aborted, true)
  // Le premier jeton tarde plus que la durée d'écriture : les deux bornes sont distinctes.
  assert.equal(await titleBefore({ provider: new Scripted(['Tardif'], { delay: 80 }), text: 'x', settings: {}, limits: { firstTokenMs: 5000, writeMs: 40 } }), 'Tardif')

  const stop = new AbortController()
  const stopped = new Scripted([null])
  setTimeout(() => stop.abort(), 20)
  assert.equal(await titleBefore({ provider: stopped, text: 'x', settings: {}, signal: stop.signal }), '')
  assert.equal(stopped.aborted, true)
  const never = new Scripted(['Titre'])
  assert.equal(await titleBefore({ provider: never, text: 'x', settings: {}, signal: stop.signal }), '')
  assert.equal(never.calls.length, 0, 'déjà arrêté : aucune requête')

  assert.equal(await titleBefore({ provider: { generateTitle: async () => { throw new Error('panne') } }, text: 'x', settings: {} }), '')
  assert.equal(await titleBefore({ provider: {}, text: 'x', settings: {} }), '')
  const empty = new Scripted(['Titre'])
  assert.equal(await titleBefore({ provider: empty, text: '  ', settings: {} }), '')
  assert.equal(empty.calls.length, 0, 'rien à titrer : aucune requête')
})

// --- De bout en bout -------------------------------------------------------------------------

const isTitle = (body) => typeof body.messages?.[0]?.content === 'string' && body.messages[0].content.startsWith('Donne un titre')

/** Faux LM Studio : `log` note l'ordre des requêtes ; `title(res, n)` répond aux titres. */
async function fakeModel(t, title) {
  const log = []
  const bodies = []
  const url = await listen(t, async (req, res) => {
    if (req.method === 'GET') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: [{ id: 'test', state: 'loaded', loaded_context_length: 65536 }] }))
    }
    const chunks = []
    for await (const c of req) chunks.push(c)
    const body = JSON.parse(Buffer.concat(chunks).toString())
    const kind = isTitle(body) ? 'titre' : 'message'
    log.push(kind)
    bodies.push(body)
    res.writeHead(200, { 'Content-Type': 'text/event-stream' })
    if (kind === 'titre') return title(res, log.filter((k) => k === 'titre').length, log)
    say(res, 'Bonjour !')
  })
  settings.saveSettings({ activeProviderId: 'lmstudio', activeModel: 'test', providers: [{ id: 'lmstudio', type: 'lmstudio', baseUrl: `${url}/v1`, enabled: true }] })
  return { log, bodies }
}

function say(res, text) {
  if (res.destroyed) return
  res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: text }, finish_reason: 'stop' }] })}\n\n`)
  res.end('data: [DONE]\n\n')
}

const postJson = (url, body) => fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) })
const chatBody = (id, n, userContent, extra = {}) => ({ conversationId: id, userMessageId: `${id}-u${n}`, assistantMessageId: `${id}-a${n}`, providerId: 'lmstudio', model: 'test', userContent, ...extra })

test('Chat : le titre est demandé et diffusé avant le premier message, une seule fois', async (t) => {
  const { log, bodies } = await fakeModel(t, (res) => say(res, 'Salutations'))
  const base = await listen(t, createApp())
  conversations.createConversation({ id: 'c1' })
  const stream = await (await postJson(`${base}/api/chat`, chatBody('c1', 1, 'Bonjour Hector'))).text()
  assert.deepEqual(log, ['titre', 'message'])
  assert.ok(stream.indexOf('event: title') !== -1 && stream.indexOf('event: title') < stream.indexOf('event: token'), stream)
  assert.equal(stream.split('event: title').length, 2, 'un seul titre')
  assert.equal(conversations.getConversation('c1').title, 'Salutations')
  await (await postJson(`${base}/api/chat`, chatBody('c1', 2, 'Et ensuite ?'))).text()
  assert.deepEqual(log, ['titre', 'message', 'message'], 'le second message n’est pas titré')
  assert.deepEqual(bodies.map((b) => b.reasoning_effort), ['none', undefined, undefined], 'raisonnement coupé pour le titre seulement')
})

test('Chat : sans titre avant la réponse, il est redemandé après ; la réponse n’en souffre pas', async (t) => {
  const { log, bodies } = await fakeModel(t, (res, n) => say(res, n === 1 ? '' : 'Titre de secours'))
  const base = await listen(t, createApp())
  conversations.createConversation({ id: 'c2' })
  const stream = await (await postJson(`${base}/api/chat`, chatBody('c2', 1, 'Bonjour'))).text()
  assert.deepEqual(log, ['titre', 'message', 'titre'])
  assert.match(bodies[2].messages[0].content, /Assistant : Bonjour !/)
  assert.ok(stream.indexOf('event: done') < stream.indexOf('event: title'), stream)
  assert.equal(conversations.getConversation('c2').title, 'Titre de secours')
  // Image seule : aucun texte à titrer avant la réponse.
  log.length = 0
  conversations.createConversation({ id: 'c3' })
  await (await postJson(`${base}/api/chat`, chatBody('c3', 1, '', { attachments: [{ name: 'a.png', type: 'image/png', dataUrl: 'data:image/png;base64,iVBORw0KGgo=' }] }))).text()
  assert.deepEqual(log, ['message', 'titre'])
})

test('Chat : un titre choisi pendant la requête est gardé', async (t) => {
  await fakeModel(t, (res) => {
    conversations.renameConversation('c4', 'Mon titre')
    say(res, 'Titre du modèle')
  })
  const base = await listen(t, createApp())
  conversations.createConversation({ id: 'c4' })
  const stream = await (await postJson(`${base}/api/chat`, chatBody('c4', 1, 'Bonjour'))).text()
  assert.match(stream, /Bonjour !/)
  assert.doesNotMatch(stream, /event: title/)
  assert.equal(conversations.getConversation('c4').title, 'Mon titre')
})

test('Chat : Stop pendant le titre annule tout, le premier message ne part pas', async (t) => {
  let closed = false
  const { log } = await fakeModel(t, (res) => { res.on('close', () => { closed = true }); res.write(': attente\n\n') })
  const base = await listen(t, createApp())
  conversations.createConversation({ id: 'c5' })
  const stop = new AbortController()
  const pending = fetch(`${base}/api/chat`, { method: 'POST', signal: stop.signal, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(chatBody('c5', 1, 'Bonjour')) }).then((r) => r.text()).catch(() => null)
  await waitFor('requête de titre', () => log.length === 1)
  stop.abort()
  await pending
  await waitFor('requête de titre annulée', () => closed)
  await sleep(100)
  assert.deepEqual(log, ['titre'])
  const conv = conversations.getConversation('c5')
  assert.equal(conv.title, 'Bonjour', 'titre provisoire')
  assert.deepEqual(conv.messages.map((m) => [m.role, m.content]), [['user', 'Bonjour'], ['assistant', '']])
})

test('Code : le titre est demandé avant le premier message, une seule fois', async (t) => {
  const { log, bodies } = await fakeModel(t, (res) => say(res, 'Revue du projet'))
  const base = await listen(t, createApp())
  const root = fs.mkdtempSync(path.join(dataDir, 'projet-'))
  const s = sessions.createSession({ root, providerId: 'lmstudio', model: 'test' })
  const url = `${base}/api/code/sessions/${s.id}`
  const idle = () => waitFor('fin du tour', async () => !(await (await fetch(url)).json()).busy)
  assert.equal((await postJson(`${url}/turn`, { text: 'Relis le projet' })).status, 202)
  await idle()
  assert.deepEqual(log, ['titre', 'message'])
  assert.equal(sessions.getSession(s.id).title, 'Revue du projet')
  assert.equal((await postJson(`${url}/turn`, { text: 'Continue' })).status, 202)
  await waitFor('second message', () => log.length === 3)
  await idle()
  assert.deepEqual(log, ['titre', 'message', 'message'])
  assert.deepEqual(bodies.map((b) => b.reasoning_effort), ['none', undefined, undefined], 'raisonnement coupé pour le titre seulement')
})

test('Code : arrêt pendant le titre — le message reste dans la session, rien ne part au modèle', async (t) => {
  let closed = false
  const { log } = await fakeModel(t, (res) => { res.on('close', () => { closed = true }); res.write(': attente\n\n') })
  const base = await listen(t, createApp())
  const root = fs.mkdtempSync(path.join(dataDir, 'projet-'))
  const s = sessions.createSession({ root, providerId: 'lmstudio', model: 'test' })
  const url = `${base}/api/code/sessions/${s.id}`
  assert.equal((await postJson(`${url}/turn`, { text: 'Relis le projet' })).status, 202)
  await waitFor('requête de titre', () => log.length === 1)
  assert.equal((await (await postJson(`${url}/interrupt`, {})).json()).interrupted, true)
  await waitFor('fin du tour', async () => !(await (await fetch(url)).json()).busy)
  await waitFor('requête de titre annulée', () => closed)
  assert.deepEqual(log, ['titre'])
  assert.equal(sessions.getSession(s.id).title, 'Relis le projet', 'titre provisoire')
  const users = sessions.listMessages(s.id).filter((m) => m.role === 'user')
  assert.deepEqual(users.map((m) => m.display ?? m.content), ['Relis le projet'])
})

test('Code : un message bloqué par un hook ne part pas au modèle, pas même pour le titre', { skip: !bashPath && 'Git Bash introuvable' }, async (t) => {
  const { log } = await fakeModel(t, (res) => say(res, 'Titre du modèle'))
  const code = settings.loadSettings().code
  settings.saveSettings({ code: { ...code, hooks: { UserPromptSubmit: [{ hooks: [{ type: 'command', command: 'echo "mot interdit" >&2; exit 2' }] }] } } })
  t.after(() => settings.saveSettings({ code: { ...settings.loadSettings().code, hooks: {} } }))
  const base = await listen(t, createApp())
  const root = fs.mkdtempSync(path.join(dataDir, 'projet-'))
  const s = sessions.createSession({ root, providerId: 'lmstudio', model: 'test' })
  const url = `${base}/api/code/sessions/${s.id}`
  assert.equal((await postJson(`${url}/turn`, { text: 'Voici un secret' })).status, 202)
  await waitFor('fin du tour', async () => !(await (await fetch(url)).json()).busy)
  assert.ok(sessions.listMessages(s.id).some((m) => m.kind === 'notice' && /mot interdit/.test(m.content)), 'bloqué par le hook')
  await sleep(150)
  assert.deepEqual(log, [], 'aucune requête')
})

test('Code : un titre choisi pendant la requête est gardé', async (t) => {
  let id = null
  await fakeModel(t, (res) => {
    sessions.updateSession(id, { title: 'Mon titre' })
    say(res, 'Titre du modèle')
  })
  const base = await listen(t, createApp())
  const root = fs.mkdtempSync(path.join(dataDir, 'projet-'))
  id = sessions.createSession({ root, providerId: 'lmstudio', model: 'test' }).id
  const url = `${base}/api/code/sessions/${id}`
  await postJson(`${url}/turn`, { text: 'Relis le projet' })
  await waitFor('fin du tour', async () => !(await (await fetch(url)).json()).busy)
  assert.equal(sessions.getSession(id).title, 'Mon titre')
})
