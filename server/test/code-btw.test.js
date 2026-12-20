'use strict'

// Questions à côté (« /btw », utils/code/btw.js) : messages envoyés au modèle (contexte de la
// session, échanges précédents, consigne sans outils, réduction quand le contexte manque), et
// de bout en bout par l'API HTTP contre un faux LM Studio : réponse en flux, rien d'ajouté à
// la conversation, échanges gardés et vus par la question suivante, question posée pendant un
// tour sans l'interrompre, une seule à la fois, effacement (DELETE et /clear).

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-btw-'))
process.env.HECTOR_DATA_DIR = dataDir
const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-btw-work-'))

const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const { createApp } = require('../app')
const btw = require('../utils/code/btw')

after(() => {
  try { getDb().close() } catch { /* noop */ }
  for (const dir of [dataDir, workDir]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
})

const text = (m) => (typeof m?.content === 'string' ? m.content : JSON.stringify(m?.content))
const isSide = (body) => text(body.messages?.at(-1)).includes('This is a side question from the user')

// --- Messages --------------------------------------------------------------------------------

test('messages : prompt système et conversation de la session, échanges précédents, consigne sans outils en dernier', () => {
  const history = [
    { role: 'user', content: 'Corrige le parseur.' },
    { role: 'assistant', content: null, tool_calls: [{ id: 'c1', type: 'function', function: { name: 'Read', arguments: '{"file_path":"a.js"}' } }] },
    { role: 'tool', tool_call_id: 'c1', content: 'const a = 1' },
    { role: 'assistant', content: 'Corrigé.' },
  ]
  const { messages, trimmed } = btw.buildMessages({
    systemPrompt: 'PROMPT DE LA SESSION',
    history,
    exchanges: [{ question: 'Quel fichier ?', answer: '<think>hmm</think>a.js' }],
    question: 'Pourquoi ce choix ?',
    busy: false,
    contextLength: 65536,
  })
  assert.equal(trimmed, null)
  assert.deepEqual(messages.slice(0, 5).map((m) => m.role), ['system', 'user', 'assistant', 'tool', 'assistant'])
  assert.equal(messages[0].content, 'PROMPT DE LA SESSION')
  // Échange précédent : question marquée, réponse sans raisonnement.
  assert.match(messages[5].content, /Earlier side question[\s\S]*<question>\nQuel fichier \?\n<\/question>/)
  assert.deepEqual(messages[6], { role: 'assistant', content: 'a.js' })
  const last = messages.at(-1)
  assert.equal(last.role, 'user')
  assert.match(last.content, /^<system-reminder>This is a side question from the user\./)
  assert.match(last.content, /You have NO tools available/)
  assert.match(last.content, /The main agent is idle and is not affected/)
  assert.match(last.content, /<question>\nPourquoi ce choix \?\n<\/question>$/)
  // Pendant un tour : le tour continue sans être interrompu.
  const busy = btw.buildMessages({ systemPrompt: 'P', history, question: 'Q', busy: true }).messages.at(-1).content
  assert.match(busy, /The main agent is NOT interrupted - it continues working independently in the background/)
})

test('messages : la demande du tour qui commence et la question ne font qu’un message user (alternance)', () => {
  const { messages } = btw.buildMessages({ systemPrompt: 'P', history: [{ role: 'user', content: 'Lance les tests.' }], question: 'Ça prend combien de temps ?', busy: true })
  assert.deepEqual(messages.map((m) => m.role), ['system', 'user'])
  assert.match(messages[1].content, /^Lance les tests\.\n\n<system-reminder>This is a side question/)
  // Contenu en parties (image jointe) : parties mises bout à bout.
  const img = { type: 'image_url', image_url: { url: 'data:image/png;base64,AAAA' } }
  const withImage = btw.buildMessages({ systemPrompt: 'P', history: [{ role: 'user', content: [{ type: 'text', text: 'Regarde.' }, img] }], question: 'Q' }).messages
  assert.equal(withImage.length, 2)
  assert.deepEqual(withImage[1].content.slice(0, 2), [{ type: 'text', text: 'Regarde.' }, img])
  assert.match(withImage[1].content[2].text, /side question/)
})

test('messages : contexte trop petit → anciens échanges retirés, puis transcription de la conversation', () => {
  const exchanges = Array.from({ length: 10 }, (_, i) => ({ question: `Question ${i} ${'q'.repeat(400)}`, answer: `Réponse ${i} ${'r'.repeat(400)}` }))
  const history = [{ role: 'user', content: 'Début.' }, { role: 'assistant', content: 'Fin.' }]
  const some = btw.buildMessages({ systemPrompt: 'P', history, exchanges, question: 'Q', contextLength: 4096 })
  assert.equal(some.trimmed, 'exchanges')
  const kept = some.messages.filter((m) => m.role === 'user' && /Earlier side question/.test(m.content))
  assert.ok(kept.length > 0 && kept.length < 10, String(kept.length))
  // Les plus récents restent.
  assert.match(kept.at(-1).content, /Question 9/)
  // Conversation énorme : sa transcription (partie récente), sans échanges.
  const long = Array.from({ length: 200 }, (_, i) => ({ role: i % 2 ? 'assistant' : 'user', content: `message ${i} ${'x'.repeat(300)}` }))
  const huge = btw.buildMessages({ systemPrompt: 'P', history: long, exchanges, question: 'Q', contextLength: 4096 })
  assert.equal(huge.trimmed, 'conversation')
  assert.deepEqual(huge.messages.map((m) => m.role), ['system', 'user'])
  assert.match(huge.messages[1].content, /too long to be shown in full[\s\S]*message 199/)
  assert.doesNotMatch(huge.messages[1].content, /Earlier side question/)
})

// --- De bout en bout ---------------------------------------------------------------------------

async function listen(t, handler) {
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
  for await (const chunk of req) chunks.push(chunk)
  return JSON.parse(Buffer.concat(chunks).toString() || '{}')
}

function sseReply(res, words) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream' })
  for (const w of words) res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: w } }] })}\n\n`)
  res.write(`data: ${JSON.stringify({ choices: [{ delta: {}, finish_reason: 'stop' }] })}\n\n`)
  res.end('data: [DONE]\n\n')
}

/** Faux LM Studio : réponses du tour principal (`main`, éventuellement retenues) et des questions à côté. */
async function fakeModel(t) {
  const state = { main: [], side: [], hold: null, sideHold: null, sideReply: ['<think>Je relis.</think>', 'Réponse ', 'à côté.'] }
  const url = await listen(t, async (req, res) => {
    if (req.method === 'GET' && req.url.startsWith('/api/v0/models')) {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: [{ id: 'test-model', loaded_context_length: 65536 }] }))
    }
    if (req.method === 'POST' && req.url === '/v1/chat/completions') {
      const body = await readBody(req)
      const first = body.messages?.[0]
      if (first?.role === 'user' && typeof first.content === 'string' && first.content.startsWith('Donne un titre')) return sseReply(res, ['Titre'])
      if (isSide(body)) {
        state.side.push(body)
        if (state.sideHold) await state.sideHold.promise
        if (res.destroyed) return
        return sseReply(res, state.sideReply)
      }
      state.main.push(body)
      if (state.hold) await state.hold.promise
      return sseReply(res, ['Réponse ', 'principale.'])
    }
    res.writeHead(404).end()
  })
  const current = settings.loadSettings()
  settings.saveSettings({
    activeProviderId: 'lmstudio',
    activeModel: 'test-model',
    providers: [{ id: 'lmstudio', type: 'lmstudio', label: 'LM Studio', baseUrl: `${url}/v1`, enabled: true }],
    code: { ...current.code },
  })
  return state
}

async function startApp(t) {
  const base = await listen(t, createApp())
  const api = async (method, route, body) => {
    const res = await fetch(`${base}/api/code${route}`, {
      method,
      headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
    const raw = await res.text()
    let data = null
    try { data = raw ? JSON.parse(raw) : null } catch { data = raw }
    return { status: res.status, data, raw }
  }
  /** Question à côté : événements SSE du flux (jusqu'à sa fin). */
  const ask = async (sessionId, question) => {
    const r = await api('POST', `/sessions/${sessionId}/btw`, { question })
    if (r.status !== 200) return { status: r.status, data: r.data, events: [] }
    const events = r.raw.split('\n\n').map((f) => f.split('\n').filter((l) => l.startsWith('data:')).map((l) => l.slice(5).trim()).join('')).filter(Boolean).map((d) => JSON.parse(d))
    return { status: 200, events }
  }
  return { base, api, ask }
}

async function waitIdle(api, id) {
  for (let i = 0; i < 200; i++) {
    const s = await api('GET', `/sessions/${id}`)
    if (!s.data.session?.busy && !s.data.busy) return s
    await new Promise((r) => setTimeout(r, 50))
  }
  throw new Error('session toujours occupée')
}

test('API : réponse en flux, hors de la conversation ; échanges gardés et vus par la suivante ; effacement', async (t) => {
  const model = await fakeModel(t)
  const { api, ask } = await startApp(t)
  const root = path.join(workDir, 'btw')
  fs.mkdirSync(root, { recursive: true })
  const session = (await api('POST', '/sessions', { root, id: 'sess-btw' })).data
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'Explique le projet.' })).status, 202)
  const before = await waitIdle(api, session.id)
  const messagesBefore = before.data.messages.length

  // La commande est annoncée (complétion « / ») et gérée par l'interface.
  const commands = await api('GET', `/commands?sessionId=${session.id}`)
  assert.equal(commands.data.find((c) => c.name === 'btw')?.argumentHint, '<question>')
  const viaTurn = await api('POST', `/sessions/${session.id}/turn`, { text: '/btw Une question ?' })
  assert.equal(viaTurn.status, 400, 'gérée par l’interface')
  assert.equal(viaTurn.data.data?.action ?? viaTurn.data.action, 'btw')

  const r = await ask(session.id, 'Qu’as-tu répondu ?')
  assert.equal(r.status, 200, JSON.stringify(r.data))
  assert.deepEqual(r.events.map((e) => e.type).filter((x) => x !== 'token'), ['start', 'done'])
  assert.equal(r.events[0].busy, false)
  assert.equal(r.events.filter((e) => e.type === 'token').map((e) => e.text).join(''), '<think>Je relis.</think>Réponse à côté.')
  const done = r.events.at(-1)
  assert.equal(done.exchange.question, 'Qu’as-tu répondu ?')
  assert.equal(done.exchange.answer, '<think>Je relis.</think>Réponse à côté.')

  // Requête du modèle : prompt système de la session, conversation, aucun outil.
  const sent = model.side[0]
  assert.ok(!sent.tools || sent.tools.length === 0, 'aucun outil')
  assert.equal(sent.messages[0].role, 'system')
  assert.equal(sent.messages[0].content, model.main[0].messages[0].content, 'même prompt système que la session')
  assert.ok(sent.messages.some((m) => m.role === 'assistant' && text(m).includes('Réponse principale.')))
  assert.match(text(sent.messages.at(-1)), /<question>\nQu’as-tu répondu \?\n<\/question>/)

  // Rien d'ajouté à la conversation de la session.
  const afterOne = await api('GET', `/sessions/${session.id}`)
  assert.equal(afterOne.data.messages.length, messagesBefore)
  const listedOne = await api('GET', `/sessions/${session.id}/btw`)
  assert.equal(listedOne.data.running, false)
  assert.deepEqual(listedOne.data.exchanges.map((e) => e.question), ['Qu’as-tu répondu ?'])

  // La question suivante voit la précédente (sans son raisonnement).
  await ask(session.id, 'Et en une phrase ?')
  const second = model.side[1]
  const earlier = second.messages.findIndex((m) => m.role === 'user' && text(m).includes('Earlier side question') && text(m).includes('Qu’as-tu répondu ?'))
  assert.ok(earlier > 0)
  assert.deepEqual(second.messages[earlier + 1], { role: 'assistant', content: 'Réponse à côté.' })
  // Le tour suivant de la session, lui, ne voit pas les questions à côté.
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'Continue.' })).status, 202)
  await waitIdle(api, session.id)
  assert.ok(!model.main.at(-1).messages.some((m) => /side question|Qu’as-tu répondu/.test(text(m))))

  // Erreurs : question vide, session inconnue.
  assert.equal((await ask(session.id, '   ')).status, 400)
  assert.equal((await ask('inconnue', 'Q')).status, 404)

  // Effacement.
  assert.equal((await api('DELETE', `/sessions/${session.id}/btw`)).data.cleared, 2)
  assert.deepEqual((await api('GET', `/sessions/${session.id}/btw`)).data.exchanges, [])
  await ask(session.id, 'Une de plus.')
  assert.equal((await api('GET', `/sessions/${session.id}/btw`)).data.exchanges.length, 1)
  // /clear vide aussi les questions à côté.
  await api('POST', `/sessions/${session.id}/turn`, { text: '/clear' })
  assert.deepEqual((await api('GET', `/sessions/${session.id}/btw`)).data.exchanges, [])
})

test('API : pendant un tour, la question répond sans l’interrompre ; les 20 dernières gardées', async (t) => {
  const model = await fakeModel(t)
  const { api, ask } = await startApp(t)
  const root = path.join(workDir, 'btw-busy')
  fs.mkdirSync(root, { recursive: true })
  const session = (await api('POST', '/sessions', { root, id: 'sess-btw-busy' })).data
  let release
  model.hold = { promise: new Promise((r) => { release = r }) }
  t.after(() => release())
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'Tâche longue.' })).status, 202)
  for (let i = 0; i < 100 && !model.main.length; i++) await new Promise((r) => setTimeout(r, 20))
  assert.equal(model.main.length, 1, 'le tour principal attend le modèle')

  const r = await ask(session.id, 'Où en es-tu ?')
  assert.equal(r.status, 200)
  assert.equal(r.events[0].busy, true)
  assert.equal(r.events.at(-1).type, 'done')
  assert.match(text(model.side[0].messages.at(-1)), /continues working independently in the background/)
  // La demande du tour en cours est dans le contexte de la question.
  assert.ok(model.side[0].messages.some((m) => m.role === 'user' && text(m).includes('Tâche longue.')))
  const busy = await api('GET', `/sessions/${session.id}`)
  assert.ok(busy.data.session?.busy || busy.data.busy, 'le tour continue')

  release()
  const done = await waitIdle(api, session.id)
  assert.ok(done.data.messages.some((m) => m.role === 'assistant' && JSON.stringify(m).includes('Réponse principale.')), 'le tour a fini normalement')
  assert.ok(!done.data.messages.some((m) => JSON.stringify(m).includes('Où en es-tu')))

  // Les 20 dernières gardées.
  for (let i = 0; i < 22; i++) btw.add({ sessionId: session.id, question: `q${i}`, answer: `a${i}`, createdAt: Date.now() + i })
  const kept = (await api('GET', `/sessions/${session.id}/btw`)).data.exchanges
  assert.equal(kept.length, 20)
  assert.equal(kept[0].question, 'q2')
  assert.equal(kept.at(-1).question, 'q21')
})

test('API : une seconde question pendant que la première écrit est refusée (409) ; fermer le flux l’arrête sans rien garder', async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = path.join(workDir, 'btw-one')
  fs.mkdirSync(root, { recursive: true })
  const session = (await api('POST', '/sessions', { root, id: 'sess-btw-one' })).data
  let releaseSide
  model.sideHold = { promise: new Promise((r) => { releaseSide = r }) }
  t.after(() => releaseSide())
  const controller = new AbortController()
  const res = await fetch(`${base}/api/code/sessions/${session.id}/btw`, {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ question: 'Longue ?' }), signal: controller.signal,
  })
  assert.equal(res.status, 200)
  const reader = res.body.getReader()
  const { value } = await reader.read()
  assert.match(Buffer.from(value).toString(), /"type":"start"/)
  const second = await api('POST', `/sessions/${session.id}/btw`, { question: 'Encore ?' })
  assert.equal(second.status, 409)
  assert.equal((await api('GET', `/sessions/${session.id}/btw`)).data.running, true)
  controller.abort()
  let running = true
  for (let i = 0; i < 100 && running; i++) {
    running = (await api('GET', `/sessions/${session.id}/btw`)).data.running
    if (running) await new Promise((r) => setTimeout(r, 20))
  }
  assert.equal(running, false, 'arrêtée quand le client ferme le flux')
  releaseSide()
  await new Promise((r) => setTimeout(r, 100))
  assert.deepEqual((await api('GET', `/sessions/${session.id}/btw`)).data.exchanges, [], 'rien d’enregistré')
})
