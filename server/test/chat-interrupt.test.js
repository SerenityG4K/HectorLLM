'use strict'

// Chat : « Envoyer maintenant » (`interrupt` sur POST /api/chat) coupe la réponse en cours de la
// discussion ; le modèle voit ce qu'il en avait écrit, puis le nouveau message.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-chat-interrupt-test-'))
process.env.HECTOR_DATA_DIR = dir
const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const conversations = require('../models/conversation')
const { createApp } = require('../app')

after(() => {
  getDb().close()
  assert.equal(path.dirname(path.resolve(dir)), path.resolve(os.tmpdir()))
  fs.rmSync(dir, { recursive: true, force: true })
})

async function listen(t, handler) {
  const server = http.createServer(handler)
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(async () => {
    server.closeAllConnections()
    await new Promise((resolve) => server.close(resolve))
  })
  return `http://127.0.0.1:${server.address().port}`
}

/** Modèle : écrit « Début n » puis se tait, sauf si le dernier message demande de répondre. */
async function start(t) {
  const requests = []
  let closed = 0
  const llm = await listen(t, async (req, res) => {
    if (req.method === 'GET') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: [{ id: 'test', state: 'loaded', loaded_context_length: 32768 }] }))
    }
    const chunks = []
    for await (const c of req) chunks.push(c)
    const body = JSON.parse(Buffer.concat(chunks).toString())
    const say = (content, more = {}) => res.write(`data: ${JSON.stringify({ choices: [{ delta: { content }, ...more }] })}\n\n`)
    res.writeHead(200, { 'Content-Type': 'text/event-stream' })
    if (body.messages?.[0]?.content?.startsWith?.('Donne un titre')) {
      say('Un titre', { finish_reason: 'stop' })
      return res.end('data: [DONE]\n\n')
    }
    requests.push(body)
    if (String(body.messages.at(-1).content).includes('Réponds')) {
      say('Voilà.', { finish_reason: 'stop' })
      return res.end('data: [DONE]\n\n')
    }
    res.on('close', () => { closed++ })
    say(`Début ${requests.length}`)
  })
  settings.saveSettings({ activeProviderId: 'lmstudio', activeModel: 'test', providers: [{ id: 'lmstudio', type: 'lmstudio', baseUrl: `${llm}/v1`, enabled: true }] })
  const base = await listen(t, createApp())
  const send = (conversationId, n, userContent, extra = {}) => fetch(`${base}/api/chat`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ conversationId, providerId: 'lmstudio', model: 'test', userMessageId: `${conversationId}-u${n}`, assistantMessageId: `${conversationId}-a${n}`, userContent, ...extra }),
  })
  const until = async (what, ok) => {
    for (let i = 0; i < 200; i++) {
      if (ok()) return
      await new Promise((resolve) => setTimeout(resolve, 25))
    }
    assert.fail(`délai dépassé : ${what}`)
  }
  return { requests, send, until, closed: () => closed }
}

const shape = (id) => conversations.getConversation(id).messages.map((m) => [m.role, m.content])

test('interrupt : la réponse en cours est coupée et gardée, le message suivant part aussitôt', async (t) => {
  const { requests, send, until, closed } = await start(t)
  conversations.createConversation({ id: 'c1' })
  conversations.createConversation({ id: 'c2' })
  const first = (await send('c1', 1, 'Raconte')).text()
  const other = send('c2', 1, 'Autre discussion')
  await until('les deux réponses commencées', () => requests.length === 2)
  // Le temps que le premier jeton arrive au serveur.
  await new Promise((resolve) => setTimeout(resolve, 150))

  // Refusé avant tout : rien n'est coupé.
  assert.equal((await send('c1', 2, 'x', { interrupt: true, attachments: [{ upload: 'absent', name: 'x.txt' }] })).status, 410)
  assert.equal(closed(), 0)

  const at = Date.now()
  const text = await (await send('c1', 2, 'Réponds maintenant', { interrupt: true })).text()
  assert.ok(Date.now() - at < 4000, 'sans attendre le modèle')
  assert.match(text, /event: done/)
  assert.doesNotMatch(await first, /event: done/, 'le premier flux finit sans « done »')
  await until('requête du modèle abandonnée', () => closed() === 1)

  const [ask, partial, next] = requests.at(-1).messages.slice(-3)
  assert.deepEqual([ask.role, partial.role, next.role], ['user', 'assistant', 'user'])
  assert.match(partial.content, /^Début \d$/)
  assert.deepEqual(shape('c1'), [['user', 'Raconte'], ['assistant', partial.content], ['user', 'Réponds maintenant'], ['assistant', 'Voilà.']])
  assert.equal(closed(), 1, 'l’autre discussion continue')
  await (await other).body.cancel()
})

test('interrupt : deux envois en même temps se suivent, aucun message perdu', async (t) => {
  const { requests, send, until } = await start(t)
  conversations.createConversation({ id: 'c3' })
  const first = (await send('c3', 1, 'Raconte')).text()
  await until('réponse commencée', () => requests.length === 1)
  const at = Date.now()
  const [a, b] = await Promise.all([send('c3', 2, 'Réponds un', { interrupt: true }), send('c3', 3, 'Réponds deux', { interrupt: true })])
  await Promise.all([a.text(), b.text(), first])
  assert.ok(Date.now() - at < 5000, 'ils ne s’attendent pas l’un l’autre')
  const asks = shape('c3').filter(([role]) => role === 'user').map(([, content]) => content)
  assert.equal(asks[0], 'Raconte')
  assert.deepEqual(asks.slice(1).sort(), ['Réponds deux', 'Réponds un'])
  assert.equal(shape('c3').at(-1)[1], 'Voilà.', 'le dernier a sa réponse')
})
