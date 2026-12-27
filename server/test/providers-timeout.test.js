'use strict'

// Délai sans données des requêtes au modèle (1000 s au lieu des 300 s du fetch de Node),
// contre de faux serveurs locaux ; le délai est raccourci pour les tests.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-providers-timeout-'))
process.env.HECTOR_DATA_DIR = testDir

const { getLLMProvider } = require('../utils/AiProviders')
const stream = require('../utils/AiProviders/stream')

after(() => {
  stream.setModelIdleTimeout(0)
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

const chunk = (content, extra = {}) => `data: ${JSON.stringify({ choices: [{ index: 0, delta: { content }, finish_reason: null }], ...extra })}\n\n`
const history = [{ role: 'user', content: 'Bonjour' }]

/** Flux OpenAI : en-têtes tout de suite, puis `pauseMs` sans rien avant le premier jeton. */
function slowStream({ headersAfterMs = 0, pauseMs = 0 }) {
  return (req, res) => {
    req.resume()
    setTimeout(() => {
      res.writeHead(200, { 'content-type': 'text/event-stream' })
      res.flushHeaders()
      setTimeout(() => {
        if (res.destroyed) return
        res.write(chunk('Salut'))
        res.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`)
        res.end('data: [DONE]\n\n')
      }, pauseMs)
    }, headersAfterMs)
  }
}

test('délai par défaut : 1000 s, par un répartiteur de l’undici de Node', async () => {
  assert.equal(stream.MODEL_IDLE_TIMEOUT_MS, 1000 * 1000)
  const dispatcher = await stream.modelDispatcher()
  assert.equal(dispatcher?.constructor?.name, 'Agent')
  const init = await stream.modelFetchInit({ method: 'GET' })
  assert.equal(init.dispatcher, dispatcher)
  assert.equal(init.method, 'GET')
})

test('silence plus long que le délai pendant le flux : message clair, pas « terminated »', async (t) => {
  stream.setModelIdleTimeout(1000)
  t.after(() => stream.setModelIdleTimeout(0))
  const base = await serve(t, slowStream({ pauseMs: 3000 }))
  const p = getLLMProvider({ type: 'openai-compatible', baseUrl: base + '/v1', model: 'm' })
  const started = Date.now()
  await assert.rejects(p.streamChat({ messages: history, options: {}, onToken() {} }), (err) => {
    assert.match(err.message, /n’a rien envoyé pendant 1 s : requête abandonnée\. Le prompt est peut-être très long, ou le serveur est occupé/)
    assert.equal(err.kind, 'timeout')
    return true
  })
  // Coupé par le délai réglé (1 s), et non par celui de Node (300 s).
  assert.ok(Date.now() - started < 2800, `coupé après ${Date.now() - started} ms`)
})

test('silence plus court que le délai : la réponse arrive', async (t) => {
  stream.setModelIdleTimeout(4000)
  t.after(() => stream.setModelIdleTimeout(0))
  const base = await serve(t, slowStream({ pauseMs: 1500 }))
  const p = getLLMProvider({ type: 'openai-compatible', baseUrl: base + '/v1', model: 'm' })
  let text = ''
  await p.streamChat({ messages: history, options: {}, onToken: (x) => { text += x } })
  assert.equal(text, 'Salut')
})

test('en-têtes trop tardifs : erreur du délai nommant le fournisseur (OpenAI compatible, Ollama)', async (t) => {
  stream.setModelIdleTimeout(1000)
  t.after(() => stream.setModelIdleTimeout(0))
  const base = await serve(t, slowStream({ headersAfterMs: 3000 }))
  const p = getLLMProvider({ type: 'openai-compatible', label: 'Serveur local', baseUrl: base + '/v1', model: 'm' })
  await assert.rejects(p.streamChat({ messages: history, options: {}, onToken() {} }), /n’a rien envoyé pendant 1 s : requête abandonnée/)
  await assert.rejects(stream.fetchOrThrow(base + '/api/chat', { method: 'POST', body: '{}' }), /^Error: Le serveur du modèle n’a rien envoyé pendant 1 s/)
})

test('Arrêter pendant l’attente : interruption, pas une erreur de délai', async (t) => {
  stream.setModelIdleTimeout(5000)
  t.after(() => stream.setModelIdleTimeout(0))
  const base = await serve(t, slowStream({ pauseMs: 4000 }))
  const p = getLLMProvider({ type: 'openai-compatible', baseUrl: base + '/v1', model: 'm' })
  const controller = new AbortController()
  setTimeout(() => controller.abort(new Error('arrêt demandé')), 500)
  await assert.rejects(p.streamChat({ messages: history, options: {}, onToken() {}, signal: controller.signal }), (err) => {
    assert.doesNotMatch(String(err?.message), /n’a rien envoyé/)
    return true
  })
})

test('serveur du modèle arrêté net pendant la réponse : erreur « dropped » lisible, pas « terminated » (n° 20)', async (t) => {
  const base = await serve(t, (req, res) => {
    req.resume()
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    res.write(chunk('Début de répon'))
    setTimeout(() => res.socket.destroy(), 100)
  })
  for (const type of ['openai-compatible', 'lmstudio']) {
    const p = getLLMProvider({ type, baseUrl: base + '/v1', model: 'm' })
    let text = ''
    await assert.rejects(p.streamChat({ messages: history, options: {}, onToken: (x) => { text += x } }), (err) => {
      assert.equal(err.kind, 'dropped', `${type} : ${err.message}`)
      assert.match(err.message, /^Le serveur du modèle a coupé la connexion pendant la réponse \(modèle arrêté, planté ou rechargé \?\)/)
      assert.ok(stream.isConnectionDrop(err))
      return true
    })
    assert.equal(text, 'Début de répon', type)
  }
  // Flux fermé proprement mais sans sa fin : même catégorie.
  const cut = await serve(t, (req, res) => {
    req.resume()
    res.writeHead(200, { 'content-type': 'text/event-stream' })
    res.end(chunk('a'))
  })
  const p = getLLMProvider({ type: 'openai-compatible', baseUrl: cut + '/v1', model: 'm' })
  await assert.rejects(p.streamChat({ messages: history, options: {}, onToken() {} }), (err) => err.kind === 'dropped')
  // Reconnaissance des erreurs brutes de Node.
  assert.ok(stream.isConnectionDrop(Object.assign(new TypeError('terminated'), { cause: Object.assign(new Error('other side closed'), { code: 'UND_ERR_SOCKET' }) })))
  assert.ok(stream.isConnectionDrop(Object.assign(new Error('read ECONNRESET'), { code: 'ECONNRESET' })))
  assert.equal(stream.isConnectionDrop(new Error('HTTP 400 Bad Request')), false)
})

test('un émoji coupé en deux ne rend pas la requête illisible pour le serveur du modèle', async () => {
  const send = async (value) => (await stream.modelFetchInit({ method: 'POST', body: JSON.stringify(value) })).body
  const cut = await send({ a: 'x😀'.slice(0, 2), b: '😀 \\ud83d', c: '😀'.slice(1) + '\n' })
  assert.doesNotMatch(cut.replace(/\\\\/g, ''), /\\ud/)
  assert.deepEqual(JSON.parse(cut), { a: 'x\ufffd', b: '😀 \\ud83d', c: '\ufffd\n' })
  const whole = JSON.stringify({ a: 'é 😀 \\ "' })
  assert.equal(await send({ a: 'é 😀 \\ "' }), whole)
  assert.equal((await stream.modelFetchInit({ method: 'GET' })).body, undefined)
})
