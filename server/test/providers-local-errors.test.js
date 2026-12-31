'use strict'

// Erreurs des serveurs de modèles locaux (Ollama, LM Studio, llama.cpp, compatible OpenAI sur
// cette machine) : message français, geste utile dans CE serveur, détail court tiré du JSON.
// Les corps sont ceux que ces serveurs renvoient, servis par un faux serveur.

const { test } = require('node:test')
const assert = require('node:assert/strict')
const http = require('node:http')

const { providerFromConfig } = require('../utils/AiProviders')
const { titleBefore } = require('../utils/autoTitle')

/** Faux serveur : `reply` = { status, body } ou { stream: [lignes] } pour la requête de chat. */
async function serve(t, reply) {
  const seen = []
  const server = http.createServer(async (req, res) => {
    const chunks = []
    for await (const c of req) chunks.push(c)
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : null
    if (req.method === 'GET') { res.writeHead(404); return res.end() }
    seen.push(body)
    const r = typeof reply === 'function' ? reply(body) : reply
    if (r.stream) {
      res.writeHead(200, { 'Content-Type': 'text/event-stream' })
      return res.end(r.stream.join('\n') + '\n')
    }
    res.writeHead(r.status, { 'Content-Type': 'application/json' })
    res.end(typeof r.body === 'string' ? r.body : JSON.stringify(r.body))
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(() => { server.closeAllConnections(); server.close() })
  return { base: `http://127.0.0.1:${server.address().port}`, seen }
}

const providerAt = (type, base, model = 'qwen4', label) => providerFromConfig({ type, label, baseUrl: type === 'ollama' ? base : `${base}/v1` }, model)

/** Erreur de streamChat pour une réponse donnée. */
async function failure(t, type, reply, { model, label } = {}) {
  const { base, seen } = await serve(t, reply)
  const err = await providerAt(type, base, model, label).streamChat({ messages: [{ role: 'user', content: 'x' }], onToken() {} }).then(() => null, (e) => e)
  assert.ok(err, 'la requête échoue')
  // Jamais de JSON brut, ni deux fois le même détail, ni conseil de service distant.
  assert.doesNotMatch(err.message, /[{}]|\\"|"error"/, err.message)
  assert.ok(err.message.split('Détail :').length <= 2, err.message)
  assert.doesNotMatch(err.message, /révoquée|facturation|Internet|Bad Request|Internal Server Error/, err.message)
  return Object.assign(err, { calls: seen.length })
}

test('contexte dépassé : tailles demandée et chargée, conseil propre au serveur', async (t) => {
  const keep = 'The number of tokens to keep from the initial prompt is greater than the context length'
  const cases = [
    ['lmstudio', { error: `${keep} (n_keep: 7424>= n_ctx: 4096). Try to load the model with a larger context length, or provide a shorter input` }, [7424, 4096], /Rechargez le modèle dans LM Studio/],
    ['lmstudio', { error: { message: 'Trying to keep the first 5633 tokens when context the overflows. However, the model is loaded with context length of only 4096 tokens, which is not enough.' } }, [5633, 4096], /Rechargez le modèle dans LM Studio/],
    ['lmstudio', { error: `${keep}. Try to load the model with a larger context length, or provide a shorter input` }, null, /Rechargez le modèle dans LM Studio/],
    ['lmstudio', { error: 'Cannot truncate prompt with n_keep (17134) >= n_ctx (4096)' }, [17134, 4096], /Rechargez le modèle dans LM Studio/],
    ['llamacpp', { error: { code: 400, message: 'request (40211 tokens) exceeds the available context size (32768 tokens), try increasing it', type: 'exceed_context_size_error', n_prompt_tokens: 40211, n_ctx: 32768 } }, [40211, 32768], /Relancez llama-server .*option -c/],
    // Ollama relaie l'erreur de son moteur, JSON dans le JSON.
    ['ollama', { error: JSON.stringify({ error: { code: 400, message: 'the request exceeds the available context size, try increasing it', type: 'exceed_context_size_error', n_prompt_tokens: 9000, n_ctx: 4096 } }) }, [9000, 4096], /réglages d’Ollama, ou OLLAMA_CONTEXT_LENGTH/],
    ['openai-compatible', { object: 'error', message: "This model's maximum context length is 8192 tokens. However, you requested 9000 tokens (8000 in the messages, 1000 in the completion).", type: 'BadRequestError', code: 400 }, [9000, 8192], /Relancez le serveur/],
  ]
  for (const [type, body, sizes, advice] of cases) {
    const err = await failure(t, type, { status: 400, body })
    assert.equal(err.kind, 'context', err.message)
    assert.equal(err.status, 400)
    // Repère du moteur d'Hector Code (CONTEXT_OVERFLOW_RE) : il résume alors l'historique.
    assert.match(err.message, /^Contexte trop long pour « qwen4 » : .*\(context window\)/)
    assert.match(err.message, advice)
    if (sizes) {
      const [needed, limit] = sizes.map((n) => n.toLocaleString('fr-FR'))
      assert.ok(err.message.includes(`demande au moins ${needed} jetons, mais le modèle est chargé avec ${limit}`), err.message)
    }
  }
})

test('modèle absent, pas chargé, trop gros, sans outils, planté : la cause et le geste', async (t) => {
  const cases = [
    ['ollama', 404, { error: "model 'qwen4' not found" }, 'model', /^Le modèle « qwen4 » est introuvable dans Ollama : téléchargez-le \(« ollama pull qwen4 »\).* Détail : model 'qwen4' not found$/],
    ['ollama', 500, { error: 'model requires more system memory (8.4 GiB) than is available (5.1 GiB)' }, 'memory', /^Pas assez de mémoire pour « qwen4 » .*Détail : model requires more system memory \(8\.4 GiB\)/],
    ['ollama', 400, { error: 'registry.ollama.ai/library/qwen4:latest does not support tools' }, 'unsupported', /^« qwen4 » ne sait pas utiliser les outils/],
    ['ollama', 500, { error: 'llama runner process has terminated: exit status 2' }, 'server', /^Ollama n’a pas pu faire tourner « qwen4 » \(HTTP 500\) : rechargez-le/],
    ['ollama', 401, { error: 'unauthorized', signin_url: 'https://ollama.com/connect' }, 'auth', /ollama signin/],
    ['ollama', 404, '404 page not found', 'model', /^Ollama ne répond pas à cette adresse \(HTTP 404\) .*127\.0\.0\.1:11434/],
    ['lmstudio', 404, { error: { message: 'No models loaded. Please load a model in the developer page or use the `lms load` command.', type: 'invalid_request_error', param: 'model', code: 'model_not_found' } }, 'model', /^Le modèle « qwen4 » n’est pas chargé dans LM Studio : chargez-le/],
    ['lmstudio', 400, { error: 'Failed to load model "qwen4". Error: Model loading was stopped due to insufficient system resources.' }, 'memory', /^Pas assez de mémoire/],
    ['lmstudio', 400, { error: 'Failed to load model "qwen4". Error: Error loading model. (Exit code: 18446744072635812000). Unknown error.' }, 'request', /^LM Studio n’a pas pu faire tourner « qwen4 »/],
    ['lmstudio', 401, { error: { message: 'An LM Studio API token is required to make requests to this server.', code: 'invalid_api_key' } }, 'auth', /^LM Studio exige un jeton d’API valide \(HTTP 401\) : renseignez-le dans Réglages › Fournisseurs/],
    ['llamacpp', 503, { error: { code: 503, message: 'Loading model', type: 'unavailable_error' } }, 'overloaded', /^llama\.cpp charge encore le modèle/],
    ['llamacpp', 500, { error: { code: 500, message: 'image input is not supported - hint: if this is unexpected, you may need to provide the mmproj', type: 'server_error' } }, 'unsupported', /ne lit pas les images/],
    ['openai-compatible', 404, { object: 'error', message: 'The model `qwen4` does not exist.', type: 'NotFoundError', code: 404 }, 'model', /^Le modèle « qwen4 » est introuvable dans Compatible OpenAI/],
    ['openai-compatible', 500, { error: { message: 'CUDA out of memory. Tried to allocate 2.00 GiB.', code: 500 } }, 'memory', /^Pas assez de mémoire/],
    ['lmstudio', 400, '<html><body>Bad</body></html>', 'request', /^LM Studio a refusé la requête \(HTTP 400\)\.$/],
  ]
  for (const [type, status, body, kind, expected] of cases) {
    const err = await failure(t, type, { status, body })
    assert.match(err.message, expected)
    assert.equal(err.kind, kind, err.message)
    assert.equal(err.status, status)
    // Seul un vrai dépassement fait résumer l'historique par le moteur.
    assert.doesNotMatch(err.message, /context[ _-]?(length|window|size)|n_ctx|num_ctx/i)
    if (kind === 'memory' || kind === 'unsupported') assert.equal(err.calls, 1)
  }
})

test('modèle désigné par son fichier : son nom seul dans le message', async (t) => {
  const err = await failure(t, 'llamacpp', { status: 500, body: { error: { code: 500, message: 'Context size has been exceeded.', type: 'server_error' } } }, { model: 'C:\\models\\Qwen4-35B-Q4_K_M.gguf' })
  assert.match(err.message, /^Contexte trop long pour « Qwen4-35B-Q4_K_M » : la conversation dépasse la fenêtre du modèle chargé/)
})

test('erreur arrivée dans le flux : même traduction que par statut HTTP', async (t) => {
  const overflow = 'The number of tokens to keep from the initial prompt is greater than the context length (n_keep: 7424>= n_ctx: 4096).'
  const start = `data: ${JSON.stringify({ choices: [{ index: 0, delta: { content: 'Déb' } }] })}\n`
  const cases = [
    ['lmstudio', ['event: error', `data: ${JSON.stringify({ error: { message: overflow } })}\n`], 'context', /7\s424 jetons/],
    ['lmstudio', ['event: error', `data: ${JSON.stringify({ message: overflow })}\n`], 'context', /7\s424 jetons/],
    ['lmstudio', [start, `data: ${JSON.stringify({ error: 'The model has crashed without additional information. (Exit code: 18446744072635812000)' })}\n`], 'server', /n’a pas pu faire tourner/],
    ['lmstudio', [start, `data: ${JSON.stringify({ error: { message: `Engine protocol predict request failed: ${JSON.stringify({ error: { code: 400, message: 'request (5000 tokens) exceeds the available context size (4096 tokens)', type: 'exceed_context_size_error' } })}` } })}\n`], 'context', /5\s000 jetons.*Détail : request \(5000 tokens\)/],
    ['llamacpp', [start, `data: ${JSON.stringify({ error: { code: 500, message: 'Context size has been exceeded.', type: 'server_error' } })}\n`], 'context', /Relancez llama-server/],
    ['llamacpp', [start, `error: ${JSON.stringify({ code: 500, message: 'Failed to parse input at pos 3', type: 'server_error' })}\n`], 'server', /^llama\.cpp a rencontré une erreur \(HTTP 500\).*Détail : Failed to parse input/],
    // Statut 200 et une erreur JSON à la place du flux.
    ['lmstudio', [JSON.stringify({ error: 'Unexpected endpoint or method. (POST /v1/chat/completions)' })], 'request', /^LM Studio a refusé la requête\. Détail : Unexpected endpoint/],
    ['ollama', [JSON.stringify({ message: { content: 'Déb' } }), JSON.stringify({ error: 'model runner has unexpectedly stopped, this may be due to resource limitations' })], 'server', /^Ollama n’a pas pu faire tourner « qwen4 »/],
  ]
  for (const [type, stream, kind, expected] of cases) {
    const err = await failure(t, type, { stream })
    assert.match(err.message, expected)
    assert.equal(err.kind, kind, err.message)
  }
})

test('serveur éteint : dit lequel démarrer, catégorie « network » lue par le moteur', async () => {
  for (const [type, expected] of [
    ['ollama', /^Impossible de joindre Ollama \(127\.0\.0\.1:1\) : le serveur ne répond pas sur ce port\. Démarrez Ollama .*ollama serve/],
    ['lmstudio', /^Impossible de joindre LM Studio .*Ouvrez LM Studio et démarrez son serveur local/],
    ['llamacpp', /^Impossible de joindre llama\.cpp .*Lancez llama-server/],
    ['openai-compatible', /^Impossible de joindre Compatible OpenAI .*Démarrez-le/],
  ]) {
    const p = providerAt(type, 'http://127.0.0.1:1')
    for (const call of [() => p.streamChat({ messages: [{ role: 'user', content: 'x' }], onToken() {} }), () => p.listModels()]) {
      await assert.rejects(call(), (err) => {
        assert.match(err.message, expected)
        assert.equal(err.kind, 'network')
        assert.doesNotMatch(err.message, /Internet|fetch failed/)
        return true
      })
    }
  }
})

test('serveur compatible à distance : messages d’un service distant, inchangés', () => {
  const { providerError } = require('../utils/AiProviders/errors')
  const at = (baseUrl) => providerError({ label: 'Serveur', model: 'm', type: 'openai-compatible', baseUrl, status: 401, detail: 'Invalid API key' }).message
  assert.match(at('https://openrouter.ai/api/v1'), /a refusé la clé API \(HTTP 401\)/)
  assert.match(at('http://192.168.1.20:8000/v1'), /exige un jeton d’API valide/)
})

test('serveur compatible local : champ refusé façon FastAPI → requête renvoyée sans lui', async (t) => {
  const { base, seen } = await serve(t, (body) => (Object.hasOwn(body, 'top_k')
    ? { status: 400, body: { detail: [{ loc: ['body', 'top_k'], msg: 'Extra inputs are not permitted', type: 'extra_forbidden' }] } }
    : { stream: [`data: ${JSON.stringify({ choices: [{ delta: { content: 'Oui' }, finish_reason: 'stop' }] })}`, 'data: [DONE]'] }))
  let text = ''
  await providerAt('openai-compatible', base).streamChat({ messages: [{ role: 'user', content: 'x' }], options: { topK: 40 }, onToken: (s) => { text += s } })
  assert.equal(text, 'Oui')
  assert.equal(seen.length, 2)
})

test('Ollama : arrêt demandé avant la réponse → interruption, pas « serveur éteint »', async (t) => {
  const server = http.createServer(() => {})
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(() => { server.closeAllConnections(); server.close() })
  const controller = new AbortController()
  setTimeout(() => controller.abort(new Error('arrêt demandé')), 50)
  await assert.rejects(providerAt('ollama', `http://127.0.0.1:${server.address().port}`).streamChat({ messages: [{ role: 'user', content: 'x' }], onToken() {}, signal: controller.signal }), /^Error: arrêt demandé$/)
})

test('titre : réflexion refusée par Ollama → redemandé sans ce réglage', async (t) => {
  const { base, seen } = await serve(t, (body) => (Object.hasOwn(body, 'think')
    ? { status: 400, body: { error: '"qwen4" does not support thinking' } }
    : { stream: [JSON.stringify({ message: { content: 'Un titre' } }), JSON.stringify({ done: true })] }))
  assert.equal(await titleBefore({ provider: providerAt('ollama', base), text: 'Bonjour', settings: {} }), 'Un titre')
  assert.equal(seen.length, 2)
})
