'use strict'

// Tests de l'API Hector Code (/api/code) : sessions, tours détachés suivis en SSE,
// permissions, rejeu, interruption, commandes « ! » et « # », rewind, fichiers.
// Un faux serveur LM Studio (SSE compatible OpenAI) joue le modèle.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

// Base et mémoire jetables AVANT tout require touchant la base.
const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-endpoint-'))
process.env.HECTOR_DATA_DIR = dataDir
const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-endpoint-work-'))

const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const { createApp } = require('../app')
const { _internal } = require('../endpoints/code')
const { samePath } = require('../utils/code/paths')

// Modules écrits en parallèle : les tests qui en dépendent sont ignorés s'ils manquent.
function available(modulePath) {
  try {
    require(modulePath)
    return true
  } catch (err) {
    if (err.code === 'MODULE_NOT_FOUND') return false
    throw err
  }
}
const engineReady = available('../utils/code/engine')
const commandsReady = available('../utils/code/commands')
const shellReady = available('../utils/code/tools/shell')
const bashPath = shellReady ? require('../utils/code/tools/shell').detectShells().bash : null

after(() => {
  getDb().close()
  for (const dir of [dataDir, workDir]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    assert.ok(path.basename(resolved).startsWith('hector-code-endpoint-'))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

// ---------------------------------------------------------------------------
// Outillage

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

function sseReply(res, ...chunks) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream' })
  for (const chunk of chunks) res.write(`data: ${JSON.stringify(chunk)}\n\n`)
  res.end('data: [DONE]\n\n')
}

const textReply = (text) => (_body, _req, res) => sseReply(res,
  { choices: [{ delta: { content: text } }] },
  { choices: [{ delta: {}, finish_reason: 'stop' }] },
  { choices: [], usage: { prompt_tokens: 120, completion_tokens: 8, total_tokens: 128 } })

const toolReply = (name, args) => (_body, _req, res) => sseReply(res,
  { choices: [{ delta: { tool_calls: [{ index: 0, id: `call_${name}`, function: { name, arguments: JSON.stringify(args) } }] } }] },
  { choices: [{ delta: {}, finish_reason: 'tool_calls' }] })

// Modèle « bloqué » : ne répond jamais (la connexion se ferme à l'abandon ou en fin de test).
// `step.reached` se résout quand le moteur a effectivement appelé le modèle.
function hangingReply() {
  let reached
  const step = (_body, _req, res) => {
    res.writeHead(200, { 'Content-Type': 'text/event-stream' })
    res.write(': waiting\n\n')
    reached()
  }
  step.reached = new Promise((resolve) => { reached = resolve })
  return step
}

/** Faux LM Studio : file de réponses scriptées ; les demandes de titre sont servies à part. */
async function fakeModel(t) {
  const script = []
  const requests = []
  const loaded = { context: 65536 } // null : modèle déchargé
  const url = await listen(t, async (req, res) => {
    if (req.method === 'GET' && req.url.startsWith('/api/v0/models')) {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: [{ id: 'test-model', state: loaded.context ? 'loaded' : 'not-loaded', max_context_length: 1048576, ...(loaded.context ? { loaded_context_length: loaded.context } : {}) }] })) // 64k : voir code-engine.test.js (fakeProvider) — le prompt et les outils d'un petit modèle dépassent le seuil de compaction d'une fenêtre de 32k.
    }
    if (req.method === 'POST' && req.url === '/v1/chat/completions') {
      const body = await readBody(req)
      const first = body.messages?.[0]
      if (first?.role === 'user' && typeof first.content === 'string' && first.content.startsWith('Donne un titre')) {
        return textReply('Création de fichier')(body, req, res)
      }
      requests.push(body)
      const step = script.shift() || textReply('OK.')
      return step(body, req, res)
    }
    res.writeHead(404).end()
  })
  settings.saveSettings({
    activeProviderId: 'lmstudio',
    activeModel: 'test-model',
    providers: [{ id: 'lmstudio', type: 'lmstudio', label: 'LM Studio', baseUrl: `${url}/v1`, enabled: true }],
  })
  return { script, requests, loaded }
}

async function startApp(t) {
  const base = await listen(t, createApp())
  const api = async (method, route, body) => {
    const res = await fetch(`${base}/api/code${route}`, {
      method,
      headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
    const text = await res.text()
    let data = null
    try { data = text ? JSON.parse(text) : null } catch { data = text }
    return { status: res.status, data }
  }
  return { base, api }
}

/** Abonnement SSE : collecte les événements, waitFor(prédicat, depuis l'indice `from`). */
function openEvents(t, base, sessionId, since) {
  const events = []
  const waiters = []
  const query = since === undefined ? '' : `?since=${since}`
  let response
  const req = http.get(`${base}/api/code/sessions/${sessionId}/events${query}`, (res) => {
    response = res
    res.setEncoding('utf8')
    let buffer = ''
    res.on('data', (chunk) => {
      buffer += chunk
      let cut
      while ((cut = buffer.indexOf('\n\n')) !== -1) {
        const raw = buffer.slice(0, cut)
        buffer = buffer.slice(cut + 2)
        const data = raw.split('\n').filter((l) => l.startsWith('data:')).map((l) => l.slice(5).trim()).join('\n')
        if (!data) continue
        const event = JSON.parse(data)
        events.push(event)
        for (const w of [...waiters]) {
          if (events.length - 1 >= w.from && w.pred(event)) {
            waiters.splice(waiters.indexOf(w), 1)
            clearTimeout(w.timer)
            w.resolve(event)
          }
        }
      }
    })
  })
  req.on('error', () => {})
  const stream = {
    events,
    get headers() { return response?.headers },
    waitFor(pred, { from = 0, timeout = 15000 } = {}) {
      const found = events.slice(from).find(pred)
      if (found) return Promise.resolve(found)
      return new Promise((resolve, reject) => {
        const w = { pred, from, resolve }
        w.timer = setTimeout(() => {
          waiters.splice(waiters.indexOf(w), 1)
          reject(new Error(`Événement attendu non reçu. Reçus : ${events.map((e) => e.type).join(', ')}`))
        }, timeout)
        waiters.push(w)
      })
    },
    close() { req.destroy() },
  }
  t.after(() => stream.close())
  return stream
}

const type = (name) => (e) => e.type === name

function makeProject(name) {
  const root = path.join(workDir, name)
  fs.mkdirSync(root, { recursive: true })
  return root
}

// ---------------------------------------------------------------------------
// Tests

test('fenêtre de contexte : relue au serveur du modèle à chaque demande ; déchargé, aucune limite annoncée', async (t) => {
  const { loaded } = await fakeModel(t)
  const { api } = await startApp(t)
  const root = makeProject('fenetre')
  assert.equal((await api('POST', '/sessions', { root, id: 'sess-ctx' })).status, 201)
  const read = async () => (await api('GET', '/sessions/sess-ctx/context')).data.contextLength
  loaded.context = 8192
  assert.equal(await read(), 8192)
  loaded.context = 131072
  assert.equal(await read(), 131072, 'rechargé avec une autre fenêtre')
  assert.equal((await api('GET', '/sessions/sess-ctx')).data.contextLength, 131072)
  loaded.context = null
  assert.equal(await read(), null)
  assert.equal((await api('GET', '/sessions/absente/context')).status, 404)
})

test('besoin en contexte d’une session : donné avec la fenêtre, suit le modèle choisi ; null pour Claude Code et une fenêtre supposée', async (t) => {
  await fakeModel(t)
  const { api } = await startApp(t)
  const root = makeProject('besoin')
  const json = (res, body) => { res.writeHead(200, { 'Content-Type': 'application/json' }); res.end(JSON.stringify(body)) }
  const ollama = await listen(t, (req, res) => json(res, req.url === '/api/ps' ? { models: [{ name: 'llama3:latest', context_length: 4096 }] } : {}))
  const silent = await listen(t, (_req, res) => json(res, { data: [{ id: 'muet' }] }))
  settings.saveSettings({ providers: [
    ...settings.loadSettings().providers.filter((p) => !['ollama', 'muet'].includes(p.id)),
    { id: 'ollama', type: 'ollama', label: 'Ollama', baseUrl: ollama, enabled: true },
    { id: 'muet', type: 'openai-compatible', label: 'Serveur muet', baseUrl: `${silent}/v1`, enabled: true },
  ] })
  assert.equal((await api('POST', '/sessions', { root, id: 'sess-need' })).status, 201)
  const open = async () => (await api('GET', '/sessions/sess-need')).data
  const { contextLength, contextNeed } = await open()
  assert.equal(contextLength, 65536)
  assert.ok(contextNeed.fixed < contextNeed.minimum && contextNeed.minimum < contextNeed.comfortable, JSON.stringify(contextNeed))
  assert.match(contextNeed.advice, /^rechargez-le dans LM Studio avec /)
  assert.deepEqual((await api('GET', '/sessions/sess-need/context')).data, { contextLength, contextNeed }, 'même réponse sur la route légère')

  assert.equal((await api('PATCH', '/sessions/sess-need', { providerId: 'ollama', model: 'llama3' })).status, 200)
  const other = await open()
  assert.equal(other.contextLength, 4096)
  assert.match(other.contextNeed.advice, /dans les réglages d’Ollama/)

  assert.equal((await api('PATCH', '/sessions/sess-need', { providerId: 'muet', model: 'muet' })).status, 200)
  const unknown = await open()
  assert.equal(unknown.contextLength, 32768, 'fenêtre dont le moteur se sert, faute de mieux')
  assert.equal(unknown.contextNeed, null, 'aucun avertissement sur une supposition')

  assert.equal((await api('POST', '/sessions', { root, id: 'sess-need-cc', engine: 'claude-code' })).status, 201)
  assert.equal((await api('GET', '/sessions/sess-need-cc')).data.contextNeed, null)
})

test('modèle chargé trop petit : premier message refusé avec la consigne d’Hector Code, pour l’utilisateur comme pour un orchestrateur', { skip: !engineReady && 'engine.js absent' }, async (t) => {
  const { script, requests, loaded } = await fakeModel(t)
  const { base, api } = await startApp(t)
  loaded.context = 8192
  const refuse = (_body, _req, res) => {
    res.writeHead(400, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify({ error: 'Trying to keep the first 28345 tokens when context the overflows. However, the model is loaded with context length of only 8192 tokens, which is not enough.' }))
  }
  script.push(refuse, refuse)
  assert.equal((await api('POST', '/sessions', { root: makeProject('petit'), id: 'sess-small' })).status, 201)
  const stream = openEvents(t, base, 'sess-small')
  const wanted = /^Ce modèle est chargé avec 8k de contexte\. Hector Code en demande au moins \d+k : rechargez-le dans LM Studio avec \d+k ou plus, puis renvoyez votre message\./
  assert.equal((await api('POST', '/sessions/sess-small/turn', { text: 'Bonjour' })).status, 202)
  assert.match((await stream.waitFor(type('turn_end'))).error, wanted)
  const from = stream.events.length
  const { orchestration } = require('../endpoints/code')
  await orchestration.startTurnFrom('sess-small', { text: 'Tu es là ?', origin: 'orchestrator', author: 'Superviseur' })
  assert.match((await stream.waitFor(type('turn_end'), { from })).error, wanted)
  assert.equal(requests.length, 2, 'aucun appel pour résumer')
})

test('sessions : création validée, dossiers récents, liste, lecture, modification', async (t) => {
  await fakeModel(t)
  const { api } = await startApp(t)
  const root = makeProject('sessions')

  assert.equal((await api('POST', '/sessions', { root: path.join(root, 'absent') })).status, 400)
  const file = path.join(root, 'fichier.txt')
  fs.writeFileSync(file, 'x')
  assert.equal((await api('POST', '/sessions', { root: file })).status, 400)
  assert.equal((await api('POST', '/sessions', {})).status, 400)
  assert.equal((await api('POST', '/sessions', { root, id: '../evil' })).status, 400)
  assert.equal((await api('POST', '/sessions', { root, mode: 'yolo' })).status, 400)

  const created = await api('POST', '/sessions', { root, id: 'sess-a' })
  assert.equal(created.status, 201)
  assert.equal(created.data.id, 'sess-a')
  assert.equal(created.data.root, root)
  assert.equal(created.data.cwd, root)
  assert.equal(created.data.mode, 'default')
  assert.equal(created.data.model, 'test-model')
  assert.equal(created.data.busy, false)
  assert.equal((await api('POST', '/sessions', { root, id: 'sess-a' })).status, 409)
  assert.equal(settings.loadSettings().code.recentDirs[0], root)

  const list = await api('GET', '/sessions')
  assert.ok(list.data.some((s) => s.id === 'sess-a' && s.busy === false))
  const detail = await api('GET', '/sessions/sess-a')
  assert.equal(detail.status, 200)
  assert.deepEqual(detail.data.messages, [])
  assert.equal(detail.data.pending, null)
  assert.equal(detail.data.contextLength, 65536)
  assert.equal((await api('GET', '/sessions/absente')).status, 404)

  const other = makeProject('sessions-extra')
  const patched = await api('PATCH', '/sessions/sess-a', { title: 'Renommée', mode: 'acceptEdits', pinned: true, dirs: [other] })
  assert.equal(patched.status, 200)
  assert.equal(patched.data.title, 'Renommée')
  assert.equal(patched.data.mode, 'acceptEdits')
  assert.equal(patched.data.pinned, true)
  assert.deepEqual(patched.data.dirs, [other])
  assert.equal((await api('PATCH', '/sessions/sess-a', { mode: 'nope' })).status, 400)
  assert.equal((await api('PATCH', '/sessions/sess-a', { dirs: [path.join(root, 'absent')] })).status, 400)

  assert.equal((await api('DELETE', '/sessions/sess-a')).status, 204)
  assert.equal((await api('GET', '/sessions/sess-a')).status, 404)
})

test('session sans dossier : espace à elle, absente des dossiers récents, effacée avec elle', async (t) => {
  await fakeModel(t)
  const { api } = await startApp(t)
  const recentBefore = settings.loadSettings().code?.recentDirs || []
  const a = await api('POST', '/sessions', { scratch: true, id: 'sess-libre-a', root: '/ignoré' })
  assert.equal(a.status, 201)
  assert.equal(a.data.scratch, true)
  const scratch = require('../utils/code/scratch')
  assert.ok(samePath(a.data.root, scratch.scratchRoot('sess-libre-a')), a.data.root)
  assert.equal(a.data.cwd, a.data.root)
  assert.ok(fs.statSync(a.data.root).isDirectory(), 'espace créé')
  assert.deepEqual(fs.readdirSync(a.data.root), [], 'espace vide')
  const b = await api('POST', '/sessions', { scratch: true, id: 'sess-libre-b' })
  assert.equal(b.status, 201)
  assert.ok(!samePath(a.data.root, b.data.root), 'un espace par session')
  assert.deepEqual(settings.loadSettings().code?.recentDirs || [], recentBefore, 'pas dans les dossiers récents')
  // Demande invalide : aucun espace orphelin.
  assert.equal((await api('POST', '/sessions', { scratch: true, id: 'sess-libre-c', mode: 'yolo' })).status, 400)
  assert.ok(!fs.existsSync(scratch.scratchRoot('sess-libre-c')))
  // Liste : le client distingue les sessions sans dossier.
  const list = (await api('GET', '/sessions')).data
  assert.equal(list.find((s) => s.id === 'sess-libre-a').scratch, true)
  const project = await api('POST', '/sessions', { root: makeProject('avec-dossier'), id: 'sess-dossier' })
  assert.equal(project.data.scratch, false)
  // Suppression : l'espace part avec la session (il n'appartenait qu'à elle).
  fs.writeFileSync(path.join(a.data.root, 'brouillon.txt'), 'x')
  assert.equal((await api('DELETE', '/sessions/sess-libre-a')).status, 204)
  for (let i = 0; i < 50 && fs.existsSync(a.data.root); i++) await new Promise((r) => setTimeout(r, 20))
  assert.ok(!fs.existsSync(a.data.root), 'espace effacé')
  assert.ok(fs.existsSync(b.data.root), 'l’espace de l’autre session reste')
  assert.ok(fs.existsSync(project.data.root), 'un vrai dossier n’est jamais effacé')
  assert.equal((await api('DELETE', '/sessions/sess-dossier')).status, 204)
  await new Promise((r) => setTimeout(r, 100))
  assert.ok(fs.existsSync(project.data.root), 'un vrai dossier n’est jamais effacé')
})

test('en-tête Host étranger refusé (anti DNS rebinding)', async (t) => {
  const { base } = await startApp(t)
  const { port } = new URL(base)
  const status = (host) => new Promise((resolve, reject) => {
    const req = http.request({ host: '127.0.0.1', port, path: '/api/code/info', headers: { Host: host } }, (res) => {
      res.resume()
      resolve(res.statusCode)
    })
    req.on('error', reject)
    req.end()
  })
  assert.equal(await status('evil.example.com'), 403)
  assert.equal(await status(`evil.example.com:${port}`), 403)
  assert.equal(await status(`localhost.evil.com:${port}`), 403)
  assert.equal(await status(`127.0.0.1:${port}`), 200)
  assert.equal(await status(`localhost:${port}`), 200)
  assert.equal(await status(`[::1]:${port}`), 200)
})

test('info et navigateur de dossiers (dossiers seulement)', async (t) => {
  const { api } = await startApp(t)
  const info = await api('GET', '/info')
  assert.equal(info.status, 200)
  assert.equal(info.data.platform, process.platform)
  assert.equal(info.data.homedir, os.homedir())
  assert.ok('bash' in info.data.shells && 'powershell' in info.data.shells)
  assert.equal(typeof info.data.ripgrep, 'boolean')
  assert.deepEqual(info.data.modes, ['default', 'acceptEdits', 'plan', 'bypassPermissions'])
  assert.ok(Array.isArray(info.data.tools) && Array.isArray(info.data.agents))

  const rootList = await api('GET', '/fs')
  assert.equal(rootList.data.path, null)
  assert.ok(rootList.data.entries.some((e) => e.path === os.homedir()))
  if (process.platform === 'win32') assert.ok(rootList.data.entries.some((e) => /^[A-Z]:\\$/.test(e.path)))

  const root = makeProject('fs')
  fs.mkdirSync(path.join(root, 'Beta'))
  fs.mkdirSync(path.join(root, 'alpha'))
  fs.writeFileSync(path.join(root, 'fichier.txt'), 'x')
  const listing = await api('GET', `/fs?path=${encodeURIComponent(root)}`)
  assert.equal(listing.status, 200)
  assert.equal(listing.data.path, root)
  assert.equal(listing.data.parent, path.dirname(root))
  assert.deepEqual(listing.data.entries.map((e) => e.name), ['alpha', 'Beta'])
  assert.equal(listing.data.entries[0].path, path.join(root, 'alpha'))
  assert.equal((await api('GET', `/fs?path=${encodeURIComponent(path.join(root, 'absent'))}`)).status, 404)
  assert.equal((await api('GET', `/fs?path=${encodeURIComponent(path.join(root, 'fichier.txt'))}`)).status, 400)
})

test('mentions @ : recherche floue, .gitignore respecté, 50 résultats au plus', async (t) => {
  await fakeModel(t)
  const { api } = await startApp(t)
  const root = makeProject('files')
  const write = (rel, content = 'x') => {
    fs.mkdirSync(path.dirname(path.join(root, rel)), { recursive: true })
    fs.writeFileSync(path.join(root, rel), content)
  }
  write('.gitignore', 'dist/\n*.log\n')
  write('src/components/Button.jsx')
  write('src/components/ButtonGroup.jsx')
  write('src/utils/format.js')
  write('README.md')
  write('dist/bundle.js')
  write('debug.log')
  write('node_modules/lib/index.js')
  for (let i = 0; i < 60; i++) write(`many/file${i}.txt`)
  const session = (await api('POST', '/sessions', { root })).data

  const all = (await api('GET', `/sessions/${session.id}/files`)).data.files
  assert.equal(all.length, 50)
  assert.ok(all.includes('README.md'))
  const everything = (await api('GET', `/sessions/${session.id}/files?q=e`)).data.files
  assert.ok(everything.every((f) => !f.startsWith('dist/') && !f.endsWith('.log') && !f.includes('node_modules')))

  const btn = (await api('GET', `/sessions/${session.id}/files?q=btn`)).data.files
  assert.equal(btn[0], 'src/components/Button.jsx')
  assert.ok(btn.includes('src/components/ButtonGroup.jsx'))
  assert.equal((await api('GET', `/sessions/${session.id}/files?q=${encodeURIComponent('src\\utils\\fmt')}`)).data.files[0], 'src/utils/format.js')
  assert.deepEqual((await api('GET', `/sessions/${session.id}/files?q=bundle`)).data.files, [])

  // Le parcours de repli (sans ripgrep) donne la même liste que rg.
  write('pkg/.gitignore', 'secret.txt\n')
  write('pkg/secret.txt')
  write('pkg/visible.txt')
  const walked = (await _internal.listWithWalk(root)).sort()
  assert.ok(walked.includes('pkg/visible.txt') && !walked.includes('pkg/secret.txt') && !walked.includes('debug.log'))
  const rg = _internal.ripgrepPath()
  if (rg) assert.deepEqual((await _internal.listWithRipgrep(rg, root)).sort(), walked)
})

test('fuzzyScore et note mémoire : unités', () => {
  const { fuzzyScore, appendMemoryNote, deriveTitle, truncateOutput } = _internal
  assert.equal(fuzzyScore('xyz', 'src/app.js'), null)
  assert.ok(fuzzyScore('app', 'src/app.js') > fuzzyScore('app', 'src/a/p/p.js'))

  const root = makeProject('memory-unit')
  const file = path.join(root, 'HECTOR.md')
  appendMemoryNote(root, 'Première note')
  assert.equal(fs.readFileSync(file, 'utf8'), '## Notes\n\n- Première note\n')
  appendMemoryNote(root, 'Deuxième note')
  assert.equal(fs.readFileSync(file, 'utf8'), '## Notes\n\n- Première note\n- Deuxième note\n')

  fs.writeFileSync(file, '# Projet\r\n\r\n## Notes\r\n\r\n- a\r\n\r\n## Autre\r\n\r\ntexte\r\n')
  appendMemoryNote(root, 'b')
  assert.equal(fs.readFileSync(file, 'utf8'), '# Projet\r\n\r\n## Notes\r\n\r\n- a\r\n- b\r\n\r\n## Autre\r\n\r\ntexte\r\n')
  fs.writeFileSync(file, '# Projet\n\nIntro sans fin de ligne')
  appendMemoryNote(root, 'c')
  assert.equal(fs.readFileSync(file, 'utf8'), '# Projet\n\nIntro sans fin de ligne\n\n## Notes\n\n- c\n')
  fs.writeFileSync(file, '## Notes\n## Suite\n')
  appendMemoryNote(root, 'd')
  assert.equal(fs.readFileSync(file, 'utf8'), '## Notes\n\n- d\n\n## Suite\n')

  // Projet sous CLAUDE.md : le HECTOR.md créé l'importe au lieu de le masquer.
  const compat = makeProject('memory-compat')
  fs.writeFileSync(path.join(compat, 'CLAUDE.md'), 'Use tabs.\n')
  appendMemoryNote(compat, 'Notes en français')
  assert.equal(fs.readFileSync(path.join(compat, 'HECTOR.md'), 'utf8'), '@CLAUDE.md\n\n## Notes\n\n- Notes en français\n')
  let prompt = null
  try { prompt = require('../utils/code/prompt') } catch { /* écrit en parallèle */ }
  if (prompt) {
    const loaded = prompt.loadMemoryFiles(compat).map((f) => f.content)
    assert.ok(loaded.some((c) => c.includes('Use tabs.')) && loaded.some((c) => c.includes('Notes en français')))
  }
  // HECTOR.md rangé dans .hector/ : c'est lui qui reçoit la note.
  const nested = makeProject('memory-nested')
  fs.mkdirSync(path.join(nested, '.hector'))
  fs.writeFileSync(path.join(nested, '.hector', 'HECTOR.md'), '# Règles\n')
  appendMemoryNote(nested, 'e')
  assert.equal(fs.readFileSync(path.join(nested, '.hector', 'HECTOR.md'), 'utf8'), '# Règles\n\n## Notes\n\n- e\n')
  assert.ok(!fs.existsSync(path.join(nested, 'HECTOR.md')))

  assert.equal(deriveTitle('  a   b '), 'a b')
  assert.equal(deriveTitle('x'.repeat(60)).length, 49)
  const long = truncateOutput('a'.repeat(40000))
  assert.match(long, /\[\.\.\. 10000 characters truncated \.\.\.\]/)
})

/** Réponse HTTP factice pour runtime.subscribe : garde les événements écrits. */
function fakeResponse() {
  const { EventEmitter } = require('node:events')
  const res = new EventEmitter()
  res.events = []
  res.destroyed = false
  res.writableEnded = false
  res.writeHead = () => res
  res.write = (chunk) => {
    const data = /^data: (.*)$/m.exec(chunk)
    if (data) res.events.push(JSON.parse(data[1]))
    return true
  }
  res.end = () => { res.writableEnded = true; res.emit('close') }
  return res
}

test('runtime : jetons regroupés, demandes du moteur, interruption, rejeu, libération forcée', async () => {
  const runtime = require('../utils/code/runtime')
  const sid = 'runtime-unit'
  const run = runtime.startRun(sid, { forceReleaseMs: 50 })
  assert.ok(run)
  assert.equal(runtime.startRun(sid), null)
  assert.equal(runtime.isBusy(sid), true)
  const live = fakeResponse()
  runtime.subscribe(sid, live, 0)

  run.emit({ type: 'token', messageId: 'a', text: 'Bon' })
  run.emit({ type: 'token', messageId: 'a', text: 'jour' })
  run.emit({ type: 'tool_start', messageId: 'a', block: { id: 't1', status: 'waiting' } })
  assert.deepEqual(live.events.map((e) => e.type), ['token', 'tool_start'])
  assert.equal(live.events[0].text, 'Bonjour')

  // Demande émise par le moteur puis attendue via interact : un seul événement, même requestId.
  run.emit({ type: 'permission_request', toolUseId: 't1', tool: 'Write' })
  const emitted = live.events.at(-1)
  assert.ok(emitted.requestId)
  const waiting = run.request('permission', { toolUseId: 't1', tool: 'Write' })
  assert.equal(live.events.filter((e) => e.type === 'permission_request').length, 1)
  assert.equal(runtime.pendingRequest(sid).kind, 'permission')
  assert.equal(runtime.respond(sid, 'inconnue', {}), false)
  assert.equal(runtime.respond(sid, emitted.requestId, { decision: 'allow' }), true)
  assert.deepEqual(await waiting, { decision: 'allow' })
  assert.equal(runtime.respond(sid, emitted.requestId, { decision: 'allow' }), false)
  assert.equal(runtime.pendingRequest(sid), null)

  // Demande créée par interact : événement émis ; l'interruption la rejette (AbortError).
  const question = run.request('question', { toolUseId: 't2', questions: [] })
  assert.equal(live.events.at(-1).type, 'question_request')
  assert.equal(runtime.interrupt(sid), true)
  await assert.rejects(question, (err) => err.name === 'AbortError')
  assert.ok(run.signal.aborted)
  // Moteur qui ne rend pas la main : la session est libérée d'office, ses événements tardifs ignorés.
  await run.done
  assert.equal(runtime.isBusy(sid), false)
  assert.deepEqual(live.events.at(-1).type, 'turn_end')
  assert.equal(live.events.at(-1).status, 'interrupted')
  const count = live.events.length
  run.emit({ type: 'token', messageId: 'a', text: 'tard' })
  run.finish({ status: 'completed' })
  assert.equal(live.events.length, count)
  const seqs = live.events.map((e) => e.seq)
  assert.ok(seqs.every((s, i) => i === 0 || s === seqs[i - 1] + 1))

  // Rejeu : depuis un seq donné (tour terminé), puis idle ; compteur inconnu (redémarrage) → tout le tour.
  const replay = fakeResponse()
  runtime.subscribe(sid, replay, seqs[1])
  assert.deepEqual(replay.events.map((e) => e.seq).slice(0, -1), seqs.slice(2))
  assert.equal(replay.events.at(-1).type, 'idle')
  const idleOnly = fakeResponse()
  runtime.subscribe(sid, idleOnly, 0)
  assert.deepEqual(idleOnly.events.map((e) => e.type), ['idle'])
  const next = runtime.startRun(sid)
  next.emit({ type: 'notice', level: 'info', text: 'x' })
  const restarted = fakeResponse()
  runtime.subscribe(sid, restarted, seqs.at(-1) + 1e9)
  // Position inconnue : `resync` (seq = since, donc ≤ since côté client), puis le tour courant.
  assert.deepEqual(restarted.events.map((e) => e.type), ['resync', 'notice'])
  assert.equal(restarted.events[0].seq, seqs.at(-1) + 1e9)
  next.finish({ status: 'completed' })
  runtime.cleanup(sid)
  assert.equal(live.writableEnded, true)
  assert.equal(runtime.subscriberCount(sid), 0)
})

test('tour complet : Write soumis à permission, réponse, fichier écrit, titre, modifications, rewind', { skip: !engineReady && 'engine.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('turn')
  const session = (await api('POST', '/sessions', { root, id: 'sess-turn' })).data
  const stream = openEvents(t, base, session.id)
  const idle = await stream.waitFor(type('idle'))
  assert.equal(idle.sessionId, session.id)

  model.script.push(toolReply('Write', { file_path: 'hello.txt', content: 'Bonjour\n' }), textReply('Fichier créé.'))
  const started = await api('POST', `/sessions/${session.id}/turn`, { text: 'Crée hello.txt', userMessageId: 'u1', assistantMessageId: 'a1' })
  assert.equal(started.status, 202)
  assert.equal(started.data.type, 'prompt')
  assert.equal(started.data.userMessageId, 'u1')
  assert.equal(started.data.assistantMessageId, 'a1')
  assert.ok(started.data.turnId)

  const turnStart = await stream.waitFor(type('turn_start'))
  assert.equal(turnStart.turnId, started.data.turnId)
  assert.equal(turnStart.userMessage.id, 'u1')
  assert.equal(turnStart.userMessage.content, 'Crée hello.txt')
  assert.equal(turnStart.assistantMessageId, 'a1')
  const request = await stream.waitFor(type('permission_request'))
  assert.equal(request.tool, 'Write')
  assert.ok(request.requestId)
  assert.equal(request.preview?.type, 'diff')
  assert.ok(!fs.existsSync(path.join(root, 'hello.txt')))

  // Pendant l'attente : occupé, demande exposée par REST, second tour refusé.
  const busy = await api('GET', `/sessions/${session.id}`)
  assert.equal(busy.data.busy, true)
  assert.equal(busy.data.pending.kind, 'permission')
  assert.equal(busy.data.pending.requestId, request.requestId)
  assert.equal(busy.data.session.waiting, 'permission')
  const listed = (await api('GET', '/sessions')).data.find((s) => s.id === session.id)
  assert.equal(listed.busy, true)
  assert.equal(listed.waiting, 'permission', 'la liste dit quelle demande attend')
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'encore' })).status, 409)
  assert.equal((await api('POST', `/sessions/${session.id}/rewind`, { messageId: 'u1' })).status, 409)
  assert.equal((await api('DELETE', `/sessions/${session.id}`)).status, 409)
  assert.equal((await api('POST', `/sessions/${session.id}/respond`, { requestId: 'inconnue', response: { decision: 'allow' } })).status, 404)
  assert.equal((await api('POST', `/sessions/${session.id}/respond`, { requestId: request.requestId, response: { decision: 'peut-être' } })).status, 400)

  assert.equal((await api('POST', `/sessions/${session.id}/respond`, { requestId: request.requestId, response: { decision: 'allow' } })).status, 200)
  const resolved = await stream.waitFor(type('request_resolved'))
  assert.equal(resolved.requestId, request.requestId)
  const end = await stream.waitFor(type('turn_end'))
  assert.equal(end.status, 'completed', end.error)
  assert.equal((await api('GET', '/sessions')).data.find((s) => s.id === session.id).waiting, null, 'plus rien n’attend')
  assert.equal(fs.readFileSync(path.join(root, 'hello.txt'), 'utf8'), 'Bonjour\n')
  const toolEnd = stream.events.find((e) => e.type === 'tool_end' && e.status === 'success')
  assert.ok(toolEnd, 'tool_end success attendu')
  assert.ok(stream.events.some((e) => e.type === 'token' && e.messageId))

  // seq strictement croissant, sessionId partout.
  const seqs = stream.events.map((e) => e.seq)
  assert.ok(seqs.every((s, i) => i === 0 || s > seqs[i - 1]))
  assert.ok(stream.events.every((e) => e.sessionId === session.id))
  // Le modèle a reçu le résultat de l'outil.
  assert.ok(JSON.stringify(model.requests[1].messages).includes('hello.txt'))

  // Titre : troncature immédiate puis titre généré après le tour.
  await stream.waitFor((e) => e.type === 'title' && e.title === 'Création de fichier')
  assert.equal(stream.events.find(type('title')).title, 'Crée hello.txt')
  const detail = await api('GET', `/sessions/${session.id}`)
  assert.equal(detail.data.session.title, 'Création de fichier')
  assert.equal(detail.data.busy, false)
  assert.equal(detail.data.pending, null)
  assert.deepEqual(detail.data.messages.map((m) => `${m.role}:${m.id}`), ['user:u1', 'assistant:a1'])

  // Rejeu : depuis la demande de permission, puis `idle`.
  const replay = openEvents(t, base, session.id, request.seq)
  await replay.waitFor(type('idle'))
  assert.ok(replay.events.every((e) => e.type === 'idle' || e.seq > request.seq))
  assert.equal(replay.events[0].type, 'request_resolved')
  assert.ok(replay.events.some(type('turn_end')))
  assert.equal(replay.events.at(-1).type, 'idle')
  // Sans `since` et sans tour actif : seulement `idle`.
  const fresh = openEvents(t, base, session.id)
  await fresh.waitFor(type('idle'))
  await new Promise((resolve) => setTimeout(resolve, 100))
  assert.deepEqual(fresh.events.map((e) => e.type), ['idle'])

  // Modifications de la session.
  const changes = await api('GET', `/sessions/${session.id}/changes`)
  assert.equal(changes.status, 200)
  assert.equal(changes.data.length, 1)
  assert.equal(changes.data[0].displayPath, 'hello.txt')
  assert.equal(changes.data[0].status, 'added')
  assert.equal(changes.data[0].diff.added, 1)

  // Rewind : fichier supprimé, conversation vidée, texte rendu.
  assert.equal((await api('POST', `/sessions/${session.id}/rewind`, { messageId: 'absent' })).status, 404)
  assert.equal((await api('POST', `/sessions/${session.id}/rewind`, { messageId: 'a1' })).status, 400)
  const rewound = await api('POST', `/sessions/${session.id}/rewind`, { messageId: 'u1' })
  assert.equal(rewound.status, 200)
  assert.equal(rewound.data.text, 'Crée hello.txt')
  assert.equal(rewound.data.deleted.length, 1)
  assert.ok(!fs.existsSync(path.join(root, 'hello.txt')))
  assert.deepEqual((await api('GET', `/sessions/${session.id}`)).data.messages, [])
  assert.deepEqual((await api('GET', `/sessions/${session.id}/changes`)).data, [])
})

test('refus de permission : fichier non écrit, tour terminé', { skip: !engineReady && 'engine.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('deny')
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  model.script.push(toolReply('Write', { file_path: 'non.txt', content: 'x' }))
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'Écris non.txt' })).status, 202)
  const request = await stream.waitFor(type('permission_request'))
  assert.equal((await api('POST', `/sessions/${session.id}/respond`, { requestId: request.requestId, response: { decision: 'deny' } })).status, 200)
  const end = await stream.waitFor(type('turn_end'))
  assert.equal(end.status, 'completed', end.error)
  assert.ok(!fs.existsSync(path.join(root, 'non.txt')))
  assert.ok(stream.events.some((e) => e.type === 'tool_end' && e.status === 'denied'))
})

test('question à l’utilisateur, interruption pendant une permission, images jointes', { skip: !engineReady && 'engine.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('question')
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))

  // AskUserQuestion : question_request → réponse → résultat rendu au modèle.
  model.script.push(toolReply('AskUserQuestion', {
    questions: [{ question: 'Quel framework ?', header: 'Framework', multiSelect: false, options: [{ label: 'React', description: 'UI' }, { label: 'Vue', description: 'UI' }] }],
  }), textReply('Parfait.'))
  const image = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'Démarre', images: ['data:text/plain;base64,AAAA'] })).status, 400)
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'Démarre', images: [{ name: 'pixel.png', dataUrl: image }] })).status, 202)
  const question = await stream.waitFor(type('question_request'))
  assert.equal(question.questions[0].question, 'Quel framework ?')
  assert.equal((await api('GET', `/sessions/${session.id}`)).data.pending.kind, 'question')
  assert.equal((await api('POST', `/sessions/${session.id}/respond`, { requestId: question.requestId, response: { decision: 'allow' } })).status, 400)
  assert.equal((await api('POST', `/sessions/${session.id}/respond`, { requestId: question.requestId, response: { answers: { 'Quel framework ?': 'Vue' } } })).status, 200)
  assert.equal((await stream.waitFor(type('turn_end'))).status, 'completed')
  const answer = model.requests[1].messages.find((m) => m.role === 'tool')
  assert.match(answer.content, /User has answered your questions: "Quel framework \?"="Vue"/)
  const first = (await api('GET', `/sessions/${session.id}`)).data.messages[0]
  assert.equal(first.attachments[0].dataUrl, image)
  assert.ok(JSON.stringify(model.requests[0].messages).includes('image_url'))

  // Interruption pendant une demande de permission : demande close, rien d'écrit, session libre.
  const from = stream.events.length
  model.script.push(toolReply('Write', { file_path: 'jamais.txt', content: 'x' }))
  await api('POST', `/sessions/${session.id}/turn`, { text: 'Écris jamais.txt' })
  const request = await stream.waitFor(type('permission_request'), { from })
  assert.equal((await api('POST', `/sessions/${session.id}/interrupt`)).data.interrupted, true)
  assert.equal((await stream.waitFor(type('turn_end'), { from })).status, 'interrupted')
  assert.ok(!fs.existsSync(path.join(root, 'jamais.txt')))
  const after = await api('GET', `/sessions/${session.id}`)
  assert.equal(after.data.busy, false)
  assert.equal(after.data.pending, null)
  assert.equal((await api('POST', `/sessions/${session.id}/respond`, { requestId: request.requestId, response: { decision: 'allow' } })).status, 404)
})

test('images jointes : chemin du fichier d’origine, image collée enregistrée, chemins donnés au modèle, effacés avec la session', { skip: !engineReady && 'engine.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('images-chemins')
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  const image = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='
  const original = path.join(makeProject('images-ailleurs'), 'Photo de vacances.png')
  fs.writeFileSync(original, Buffer.from(image.split(',')[1], 'base64'))

  model.script.push(textReply('Vu.'), textReply('Encore vu.'))
  const body = {
    text: 'Range ces images',
    images: [
      { name: 'Photo de vacances.png', dataUrl: image, path: original },
      { dataUrl: image },
      { name: 'ailleurs.png', dataUrl: image, path: path.join(root, 'absente.png') },
    ],
  }
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, body)).status, 202)
  assert.equal((await stream.waitFor(type('turn_end'))).status, 'completed')

  // Le modèle reçoit le chemin de chaque image : l'original, ou le fichier enregistré.
  const sent = model.requests[0].messages.filter((m) => m.role === 'user').at(-1)
  const text = sent.content.find((p) => p.type === 'text').text
  assert.match(text, /^Range ces images\n[\s\S]*\n\n<attached_images>\nThe images attached to this message are files on disk/)
  assert.ok(text.includes(`- Photo de vacances.png: ${original}\n`), text)
  assert.equal(sent.content.filter((p) => p.type === 'image_url').length, 3)
  const dir = path.join(dataDir, 'code-attachments', session.id)
  const saved = fs.readdirSync(dir).sort()
  assert.equal(saved.length, 2, 'image collée et chemin introuvable : enregistrées')
  assert.ok(saved.some((f) => /^image-2-\d{8}-\d{6}\.png$/.test(f)) && saved.some((f) => /^ailleurs-\d{8}-\d{6}\.png$/.test(f)), saved.join(', '))
  for (const f of saved) {
    assert.ok(text.includes(`: ${path.join(dir, f)} (it had no file, e.g. a pasted image: HectorLLM saved it to this one)`), text)
    assert.deepEqual(fs.readFileSync(path.join(dir, f)), fs.readFileSync(original))
  }

  // La transcription garde les chemins ; l'historique rejoué au tour suivant redonne la note.
  const first = (await api('GET', `/sessions/${session.id}`)).data.messages[0]
  assert.deepEqual(first.attachments.map((a) => [a.path, !!a.saved]), [[original, false], [path.join(dir, saved.find((f) => f.startsWith('image-'))), true], [path.join(dir, saved.find((f) => f.startsWith('ailleurs-'))), true]])
  assert.doesNotMatch(first.content, /attached_images/, 'la note n’est pas enregistrée : elle se refait des pièces jointes')
  const from = stream.events.length
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'Et maintenant ?' })).status, 202)
  await stream.waitFor(type('turn_end'), { from })
  assert.ok(JSON.stringify(model.requests[1].messages).includes(JSON.stringify(`- Photo de vacances.png: ${original}`).slice(1, -1)))
  assert.ok(fs.existsSync(original))

  // Images enregistrées effacées avec la session ; l'original n'est jamais touché.
  assert.equal((await api('DELETE', `/sessions/${session.id}`)).status, 204)
  for (let i = 0; i < 50 && fs.existsSync(dir); i++) await new Promise((r) => setTimeout(r, 20))
  assert.ok(!fs.existsSync(dir))
  assert.ok(fs.existsSync(original))
})

test('occupé puis interruption : 409, turn_end interrupted, session libérée', { skip: !engineReady && 'engine.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('interrupt')
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  const hang = hangingReply()
  model.script.push(hang)
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'Réfléchis longtemps' })).status, 202)
  await stream.waitFor(type('turn_start'))
  await hang.reached
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'autre chose' })).status, 409)
  assert.equal((await api('GET', '/sessions')).data.find((s) => s.id === session.id).busy, true)
  // Le tour survit à la fermeture du flux ; un nouvel abonné rejoue le tour courant.
  stream.close()
  const again = openEvents(t, base, session.id, 0)
  await again.waitFor(type('turn_start'))
  assert.ok(!again.events.some(type('idle')))

  const interrupted = await api('POST', `/sessions/${session.id}/interrupt`)
  assert.deepEqual(interrupted.data, { ok: true, interrupted: true })
  const end = await again.waitFor(type('turn_end'))
  assert.equal(end.status, 'interrupted')
  assert.equal((await api('GET', `/sessions/${session.id}`)).data.busy, false)
  assert.deepEqual((await api('POST', `/sessions/${session.id}/interrupt`)).data, { ok: true, interrupted: false })

  // La session accepte à nouveau un tour.
  const next = await api('POST', `/sessions/${session.id}/turn`, { text: 'Salut' })
  assert.equal(next.status, 202)
  const done = await again.waitFor((e) => e.type === 'turn_end', { from: again.events.indexOf(end) + 1 })
  assert.equal(done.status, 'completed', done.error)
})

/** Texte d'un message sans le rappel joint pour le modèle. */
const typed = (m) => m.content.split('\n\n<system-reminder>')[0]

test('envoi immédiat (interrupt) : le tour en cours est coupé, le message ouvre le suivant', { skip: !engineReady && 'engine.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('cut')
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  const turn = (body) => api('POST', `/sessions/${session.id}/turn`, body)
  // Un tour autonome (wake.js) démarre à la fin d'un tour : la place doit être déjà prise.
  const runtime = require('../utils/code/runtime')
  const free = []
  t.after(runtime.onIdle((id, status) => { if (id === session.id) free.push([status, !runtime.isBusy(id)]) }))

  // Réponse commencée, puis modèle muet : sans coupure, le tour ne finirait jamais.
  let reached
  const started = new Promise((resolve) => { reached = resolve })
  model.script.push((_body, _req, res) => {
    res.writeHead(200, { 'Content-Type': 'text/event-stream' })
    res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: 'Je commence.' } }] })}\n\n`)
    reached()
  })
  model.script.push(textReply('Je regarde les tests.'))
  assert.equal((await turn({ text: 'Analyse le projet.' })).status, 202)
  await started
  await stream.waitFor((e) => e.type === 'token' && /Je commence/.test(e.text))

  // Rien n'est coupé pour un message refusé ou une commande d'information.
  assert.equal((await turn({ text: 'x', interrupt: 'oui' })).status, 400)
  assert.equal((await turn({ text: '  ', interrupt: true })).status, 400)
  assert.equal((await turn({ text: '!', interrupt: true })).status, 400)
  if (commandsReady) assert.equal((await turn({ text: '/status', interrupt: true })).data.type, 'info')
  assert.equal((await turn({ text: 'sans interrupt' })).status, 409)
  assert.ok(!stream.events.some(type('turn_end')), 'le tour tourne toujours')

  const at = Date.now()
  const sent = await turn({ text: 'En fait, regarde les tests.', userMessageId: 'cut-1', interrupt: true })
  assert.equal(sent.status, 202)
  assert.ok(Date.now() - at < 5000, 'coupé sans attendre le modèle')
  const cut = await stream.waitFor(type('turn_end'))
  assert.equal(cut.status, 'interrupted')
  const from = stream.events.indexOf(cut) + 1
  const next = await stream.waitFor(type('turn_start'), { from })
  assert.equal(next.userMessage.id, 'cut-1')
  assert.equal(next.turnId, sent.data.turnId)
  const end = await stream.waitFor(type('turn_end'), { from })
  assert.equal(end.status, 'completed', end.error)
  await new Promise(setImmediate)
  assert.deepEqual(free, [['interrupted', false], ['completed', true]])

  // Le modèle voit sa réponse coupée, puis le nouveau message.
  assert.equal(model.requests.length, 2)
  const tail = model.requests[1].messages.slice(-3)
  assert.deepEqual(tail.map((m) => m.role), ['user', 'assistant', 'user'])
  assert.match(String(tail[1].content), /Je commence\./)
  assert.match(JSON.stringify(tail[2].content), /regarde les tests/)
  const after = (await api('GET', `/sessions/${session.id}`)).data
  assert.deepEqual(after.messages.filter((m) => m.kind !== 'notice').map((m) => [m.role, typed(m)]), [
    ['user', 'Analyse le projet.'], ['assistant', 'Je commence.'], ['user', 'En fait, regarde les tests.'], ['assistant', 'Je regarde les tests.'],
  ])
  assert.equal(after.busy, false)

  // Sans tour en cours : un envoi ordinaire.
  const last = stream.events.length
  assert.equal((await turn({ text: 'Merci', interrupt: true })).status, 202)
  assert.equal((await stream.waitFor(type('turn_end'), { from: last })).status, 'completed')
})

test('envoi immédiat : demande de permission fermée, commande « ! », deux envois coup sur coup', { skip: (!engineReady || !commandsReady || !shellReady || !bashPath) && 'moteur, commandes ou Git Bash indisponibles' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('cut-more')
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  const turn = (body) => api('POST', `/sessions/${session.id}/turn`, body)

  // Le tour attend l'utilisateur : la demande se ferme, rien n'est écrit.
  model.script.push(toolReply('Write', { file_path: path.join(root, 'jamais.txt'), content: 'x' }))
  assert.equal((await turn({ text: 'Écris un fichier' })).status, 202)
  const asked = await stream.waitFor(type('permission_request'))
  const bash = await turn({ text: '!echo tout-de-suite', interrupt: true })
  assert.deepEqual([bash.status, bash.data.type], [202, 'bash'])
  assert.equal((await stream.waitFor((e) => e.type === 'request_resolved' && e.requestId === asked.requestId)).response, null)
  const cut = await stream.waitFor(type('turn_end'))
  assert.equal(cut.status, 'interrupted')
  let from = stream.events.indexOf(cut) + 1
  assert.match((await stream.waitFor(type('tool_end'), { from })).output, /tout-de-suite/)
  assert.equal((await stream.waitFor(type('turn_end'), { from })).status, 'completed')
  assert.ok(!fs.existsSync(path.join(root, 'jamais.txt')))

  // Deux messages envoyés en même temps : aucun ne se perd, le second garde le dernier mot.
  from = stream.events.length
  model.script.push(hangingReply())
  assert.equal((await turn({ text: 'Long travail' })).status, 202)
  await stream.waitFor(type('turn_start'), { from })
  const both = await Promise.all([turn({ text: 'Premier', interrupt: true }), turn({ text: 'Second', interrupt: true })])
  assert.deepEqual(both.map((r) => r.status), [202, 202])
  const done = await stream.waitFor((e) => e.type === 'turn_end' && e.status === 'completed', { from })
  assert.ok(done)
  const after = (await api('GET', `/sessions/${session.id}`)).data
  assert.equal(after.busy, false)
  const asks = after.messages.filter((m) => m.role === 'user' && m.kind === 'prompt').map(typed)
  assert.deepEqual(asks.slice(0, 2), ['Écris un fichier', 'Long travail'])
  assert.deepEqual(asks.slice(2).sort(), ['Premier', 'Second'])
  const seen = JSON.stringify(model.requests.at(-1).messages)
  assert.ok(seen.includes('Premier') && seen.includes('Second'), 'le modèle voit les deux')
})

test('commande « ! » : exécutée dans le cwd, message bash, événements d’outil, cwd suivi', { skip: (!commandsReady || !shellReady) ? 'commands.js ou shell.js indisponible' : (!bashPath && 'Git Bash indisponible') }, async (t) => {
  await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('bash')
  fs.mkdirSync(path.join(root, 'sub'))
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))

  const started = await api('POST', `/sessions/${session.id}/turn`, { text: '!echo hector-bash' })
  assert.equal(started.status, 202)
  assert.equal(started.data.type, 'bash')
  const turnStart = await stream.waitFor(type('turn_start'))
  assert.equal(turnStart.userMessage.kind, 'bash')
  assert.equal(turnStart.userMessage.display, '!echo hector-bash')
  const toolStart = await stream.waitFor(type('tool_start'))
  assert.equal(toolStart.messageId, started.data.userMessageId)
  assert.equal(toolStart.block.name, 'Bash')
  const toolEnd = await stream.waitFor(type('tool_end'))
  assert.equal(toolEnd.status, 'success')
  assert.match(toolEnd.output, /hector-bash/)
  assert.equal((await stream.waitFor(type('turn_end'))).status, 'completed')
  const message = (await api('GET', `/sessions/${session.id}`)).data.messages[0]
  assert.equal(message.kind, 'bash')
  assert.match(message.content, /^<bash-input>echo hector-bash<\/bash-input>\n<bash-stdout>hector-bash<\/bash-stdout>$/)
  assert.equal(message.blocks[0].status, 'success')

  // cd dans un sous-dossier : cwd de session mis à jour ; hors des dossiers : remis à la racine.
  let from = stream.events.length
  await api('POST', `/sessions/${session.id}/turn`, { text: '!cd sub' })
  const cwd = await stream.waitFor(type('cwd'), { from })
  assert.equal(cwd.cwd.toLowerCase(), path.join(root, 'sub').toLowerCase())
  await stream.waitFor(type('turn_end'), { from })
  assert.equal((await api('GET', `/sessions/${session.id}`)).data.session.cwd.toLowerCase(), path.join(root, 'sub').toLowerCase())
  from = stream.events.length
  await api('POST', `/sessions/${session.id}/turn`, { text: '!cd ../.. && (exit 3)' })
  const failed = await stream.waitFor(type('tool_end'), { from })
  assert.equal(failed.status, 'error')
  assert.match(failed.output, /Shell cwd was reset to/)
  assert.match(failed.output, /Exit code: 3/)
  await stream.waitFor(type('turn_end'), { from })
  assert.equal((await api('GET', `/sessions/${session.id}`)).data.session.cwd, root)

  // Commande impossible à lancer : bloc clos en erreur (jamais de bloc « running » orphelin).
  const shellModule = require('../utils/code/tools/shell')
  const original = shellModule.runCommand
  shellModule.runCommand = async () => { throw new Error('spawn boom') }
  t.after(() => { shellModule.runCommand = original })
  from = stream.events.length
  await api('POST', `/sessions/${session.id}/turn`, { text: '!echo jamais' })
  const broken = await stream.waitFor(type('tool_end'), { from })
  shellModule.runCommand = original
  assert.equal(broken.status, 'error')
  assert.match(broken.output, /Failed to run the command: spawn boom/)
  assert.equal((await stream.waitFor(type('turn_end'), { from })).status, 'completed')
  const last = (await api('GET', `/sessions/${session.id}`)).data.messages.at(-1)
  assert.equal(last.blocks[0].status, 'error')
  assert.match(last.content, /<bash-stdout>Failed to run the command: spawn boom<\/bash-stdout>$/)
})

test('sortie en direct d’une commande « ! » bornée', () => {
  const sent = []
  const live = _internal.liveOutput((chunk) => sent.push(chunk))
  for (let i = 0; i < 30; i++) live.push('z'.repeat(10000))
  live.flush()
  const total = sent.join('')
  assert.ok(total.length < 200100, `sortie en direct trop longue : ${total.length}`)
  assert.match(total, /\[\.\.\. live output truncated \.\.\.\]\n$/)
  assert.equal(live.tail().length, 30000)
})

test('note « # » : ajoutée à HECTOR.md, message memory, notice', { skip: !commandsReady && 'commands.js indisponible' }, async (t) => {
  await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('memory')
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  const started = await api('POST', `/sessions/${session.id}/turn`, { text: '# Toujours répondre en français' })
  assert.equal(started.status, 202)
  assert.equal(started.data.type, 'memory')
  const notice = await stream.waitFor(type('notice'))
  assert.match(notice.text, /HECTOR\.md/)
  assert.equal((await stream.waitFor(type('turn_end'))).status, 'completed')
  assert.equal(fs.readFileSync(path.join(root, 'HECTOR.md'), 'utf8'), '## Notes\n\n- Toujours répondre en français\n')
  const message = (await api('GET', `/sessions/${session.id}`)).data.messages[0]
  assert.equal(message.kind, 'memory')
  assert.equal(message.content, 'Toujours répondre en français')

  // Mémoire : lecture des fichiers modifiables, écriture limitée aux HECTOR.md.
  const memory = await api('GET', `/sessions/${session.id}/memory`)
  const project = memory.data.files.find((f) => f.scope === 'project' && f.path === path.join(root, 'HECTOR.md'))
  assert.equal(project.content, '## Notes\n\n- Toujours répondre en français\n')
  const user = memory.data.files.find((f) => f.scope === 'user')
  assert.equal(user.path, path.join(dataDir, 'HECTOR.md'))
  assert.equal(user.exists, false)
  const put = await api('PUT', `/sessions/${session.id}/memory`, { path: user.path, content: '# Moi\n' })
  assert.equal(put.status, 200)
  assert.equal(fs.readFileSync(user.path, 'utf8'), '# Moi\n')
  assert.equal((await api('PUT', `/sessions/${session.id}/memory`, { path: path.join(root, 'autre.md'), content: 'x' })).status, 403)
  assert.equal((await api('PUT', `/sessions/${session.id}/memory`, { path: path.join(root, '.hector', 'HECTOR.md'), content: 'y' })).status, 200)
  assert.equal(fs.readFileSync(path.join(root, '.hector', 'HECTOR.md'), 'utf8'), 'y')
})

test('commandes : liste, /help en notice, commande client refusée', { skip: !commandsReady && 'commands.js indisponible' }, async (t) => {
  await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('commands')
  const session = (await api('POST', '/sessions', { root })).data
  const commands = await api('GET', `/commands?sessionId=${session.id}`)
  assert.equal(commands.status, 200)
  assert.ok(commands.data.some((c) => c.name === 'help' || c.name === '/help'))
  // Identifiant périmé côté UI (session supprimée) : commandes intégrées et utilisateur, pas de 404.
  fs.mkdirSync(path.join(dataDir, 'commands'), { recursive: true })
  fs.writeFileSync(path.join(dataDir, 'commands', 'deploy.md'), '---\ndescription: Déploie\n---\nDéploie $ARGUMENTS\n')
  const stale = await api('GET', '/commands?sessionId=session-supprimee')
  assert.equal(stale.status, 200)
  assert.ok(stale.data.some((c) => c.name === 'help' && c.source === 'builtin'))
  assert.ok(stale.data.some((c) => c.name === 'deploy' && c.source === 'user'))
  assert.equal((await api('GET', '/commands')).status, 200)
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  const help = await api('POST', `/sessions/${session.id}/turn`, { text: '/help' })
  assert.equal(help.status, 200)
  assert.equal(help.data.type, 'info')
  assert.ok(help.data.markdown.length > 0)
  const notice = await stream.waitFor(type('notice'))
  assert.equal(notice.markdown, true)
  assert.equal(notice.text, help.data.markdown)
  assert.equal((await api('GET', `/sessions/${session.id}`)).data.messages.length, 0)
  const client = await api('POST', `/sessions/${session.id}/turn`, { text: '/new' })
  assert.equal(client.status, 400)
  assert.equal(client.data.action, 'new')
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: '   ' })).status, 400)
})

test('/compact : résumé par le modèle, message system/compact, événement compact', { skip: (!engineReady || !commandsReady) && 'engine.js ou commands.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('compact')
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  model.script.push(textReply('Bonjour !'))
  await api('POST', `/sessions/${session.id}/turn`, { text: 'Salut' })
  await stream.waitFor(type('turn_end'))
  const from = stream.events.length
  model.script.push(textReply('<analysis>ok</analysis>\n<summary>1. Primary Request: saluer.</summary>'))
  const started = await api('POST', `/sessions/${session.id}/turn`, { text: '/compact garder les salutations' })
  assert.equal(started.status, 202)
  assert.equal(started.data.type, 'compact')
  const compact = await stream.waitFor(type('compact'), { from })
  assert.equal(compact.auto, false)
  assert.match(compact.message.content, /Primary Request/)
  assert.equal((await stream.waitFor(type('turn_end'), { from })).status, 'completed')
  const messages = (await api('GET', `/sessions/${session.id}`)).data.messages
  assert.deepEqual(messages.map((m) => `${m.role}/${m.kind}`).slice(-2), ['user/command', 'system/compact'])
  assert.match(JSON.stringify(model.requests.at(-1).messages), /garder les salutations/)
})

test('/clear : historique et contexte vidés, la session reste (titre, liste de tâches, usage remis à zéro)', { skip: (!engineReady || !commandsReady) && 'engine.js ou commands.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('clear')
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  model.script.push(textReply('Bonjour !'))
  await api('POST', `/sessions/${session.id}/turn`, { text: 'Salut, retiens le mot « girafe »' })
  await stream.waitFor(type('turn_end'))
  assert.equal((await api('PATCH', `/sessions/${session.id}`, { mode: 'acceptEdits' })).status, 200)
  const before = (await api('GET', `/sessions/${session.id}`)).data
  assert.equal(before.messages.length, 2)
  assert.notEqual(before.session.title, 'Nouvelle session')

  const from = stream.events.length
  const cleared = await api('POST', `/sessions/${session.id}/turn`, { text: '/clear' })
  assert.equal(cleared.status, 200)
  assert.equal(cleared.data.type, 'cleared')
  await stream.waitFor(type('cleared'), { from })
  assert.equal((await stream.waitFor(type('usage'), { from })).promptTokens, 0)
  const after = (await api('GET', `/sessions/${session.id}`)).data
  assert.equal(after.session.id, session.id)
  assert.deepEqual(after.messages, [])
  assert.equal(after.session.title, 'Nouvelle session')
  assert.equal(after.session.mode, 'acceptEdits', 'le mode de permission est conservé')
  assert.equal(after.session.tokenCount, 0)
  assert.deepEqual(after.session.todos, [])

  // Le message suivant repart d'un contexte vide : rien de l'ancien échange n'est envoyé.
  model.script.push(textReply('Quel mot ?'))
  await api('POST', `/sessions/${session.id}/turn`, { text: 'Quel mot devais-tu retenir ?' })
  await stream.waitFor(type('turn_end'), { from: stream.events.length })
  assert.doesNotMatch(JSON.stringify(model.requests.at(-1).messages), /girafe/)
  // /reset est un alias ; refusé pendant un tour.
  const hang = hangingReply()
  model.script.push(hang)
  await api('POST', `/sessions/${session.id}/turn`, { text: 'Longue tâche' })
  await hang.reached
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: '/reset' })).status, 409)
})

test('suppression forcée d’une session occupée', { skip: !engineReady && 'engine.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('delete')
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  const hang = hangingReply()
  model.script.push(hang)
  await api('POST', `/sessions/${session.id}/turn`, { text: 'Longue tâche' })
  await hang.reached
  assert.equal((await api('DELETE', `/sessions/${session.id}`)).status, 409)
  assert.equal((await api('DELETE', `/sessions/${session.id}?force=1`)).status, 204)
  assert.equal((await api('GET', `/sessions/${session.id}`)).status, 404)
})

test('fichiers mémoire : UTF-16 et CRLF conservés, liens hors du projet refusés', async (t) => {
  await fakeModel(t)
  const { api } = await startApp(t)
  const { appendMemoryNote, memoryConfined } = _internal

  // HECTOR.md écrit par PowerShell 5.1 (UTF-16 LE + BOM, CRLF) : note ajoutée sans le corrompre.
  const utf16 = makeProject('memory-utf16')
  const file = path.join(utf16, 'HECTOR.md')
  const utf16le = (s) => Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(s, 'utf16le')])
  fs.writeFileSync(file, utf16le('# Règles\r\n'))
  appendMemoryNote(utf16, 'f')
  assert.deepEqual(fs.readFileSync(file), utf16le('# Règles\r\n\r\n## Notes\r\n\r\n- f\r\n'))

  // GET le décode ; PUT garde l'encodage et les fins de ligne du fichier.
  const session = (await api('POST', '/sessions', { root: utf16 })).data
  const memory = await api('GET', `/sessions/${session.id}/memory`)
  const project = memory.data.files.find((f) => f.path === file)
  assert.equal(project.content, '# Règles\r\n\r\n## Notes\r\n\r\n- f\r\n')
  assert.equal(project.editable, true)
  assert.equal((await api('PUT', `/sessions/${session.id}/memory`, { path: file, content: '# Règles\n\n- g\n' })).status, 200)
  assert.deepEqual(fs.readFileSync(file), utf16le('# Règles\r\n\r\n- g\r\n'))

  // Un dossier nommé HECTOR.local.md : ignoré en lecture, écriture refusée proprement.
  fs.mkdirSync(path.join(utf16, 'HECTOR.local.md'))
  assert.ok(!(await api('GET', `/sessions/${session.id}/memory`)).data.files.some((f) => f.path.endsWith('HECTOR.local.md')))
  assert.equal((await api('PUT', `/sessions/${session.id}/memory`, { path: path.join(utf16, 'HECTOR.local.md'), content: 'x' })).status, 409)

  // Lien symbolique d'un dépôt piégé vers un fichier hors du projet (ignoré si Windows refuse les liens).
  const trapped = makeProject('memory-trap')
  const secret = path.join(workDir, 'secret.txt')
  fs.writeFileSync(secret, 'clé privée')
  let linked = true
  try { fs.symlinkSync(secret, path.join(trapped, 'HECTOR.md'), 'file') } catch { linked = false }
  if (linked) {
    assert.equal(memoryConfined(path.join(trapped, 'HECTOR.md'), trapped), false)
    const trapSession = (await api('POST', '/sessions', { root: trapped })).data
    const listed = (await api('GET', `/sessions/${trapSession.id}/memory`)).data.files.find((f) => f.path === path.join(trapped, 'HECTOR.md'))
    assert.equal(listed.editable, false)
    assert.equal(listed.content, '')
    assert.equal((await api('PUT', `/sessions/${trapSession.id}/memory`, { path: path.join(trapped, 'HECTOR.md'), content: 'écrasé' })).status, 403)
    assert.throws(() => appendMemoryNote(trapped, 'x'), /hors du projet/)
    assert.equal(fs.readFileSync(secret, 'utf8'), 'clé privée')
    // Lien cassé : écrire à travers créerait sa cible.
    fs.symlinkSync(path.join(workDir, 'absent.sh'), path.join(trapped, 'HECTOR.local.md'), 'file')
    assert.equal(memoryConfined(path.join(trapped, 'HECTOR.local.md'), trapped), false)
  }
  assert.equal(memoryConfined(path.join(trapped, '.hector', 'HECTOR.md'), trapped), true)
})

test('mentions @ : sélection des meilleurs identique à un tri complet', () => {
  const { fuzzyScore, bestMatches, indexFiles } = _internal
  const files = []
  for (let i = 0; i < 3000; i++) files.push(`src/mod${i % 37}/${i % 3 ? 'Comp' : 'util'}${i}.${i % 2 ? 'js' : 'jsx'}`)
  files.push('README.md', 'src/components/Button.jsx', 'src/Button.jsx')
  const index = indexFiles(files)
  for (const q of ['c', 'but', 'mod3/comp', 'u1', 'zzz']) {
    const expected = files
      .map((f) => [fuzzyScore(q, f), f])
      .filter(([s]) => s !== null)
      .sort((a, b) => b[0] - a[0] || a[1].length - b[1].length || (a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0))
      .slice(0, 50)
      .map(([, f]) => f)
    assert.deepEqual(bestMatches(q, index), expected, q)
  }
  assert.equal(index.shallow[0], 'README.md')
  assert.equal(index.shallow.length, 50)
})

test('corps de requête : limite élargie pour Hector Code, erreurs JSON en 400', async (t) => {
  await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('body')
  // 9 Mo (au-delà de la limite générale de 8 Mo) : accepté sous /api/code.
  const big = await api('POST', '/sessions', { root, title: 'x'.repeat(9 * 1024 * 1024) })
  assert.equal(big.status, 201)
  assert.equal(big.data.title.length, 200)
  const res = await fetch(`${base}/api/code/sessions`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{oups' })
  assert.equal(res.status, 400)
  assert.equal((await res.json()).error, 'Corps de requête JSON invalide.')
  const other = await fetch(`${base}/api/settings`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ userName: 'x'.repeat(9 * 1024 * 1024) }) })
  assert.equal(other.status, 413)
})

test('échanges entre agents : liste et fil d’un sous-agent (GET /sessions/:id/agents)', async (t) => {
  const { api } = await startApp(t)
  const root = makeProject('agents-http')
  const session = (await api('POST', '/sessions', { root, mode: 'default' })).data
  const threads = require('../utils/code/agentThreads')
  threads.start(session.id, { id: 'agent_1', name: 'lecteur', subagentType: 'Explore', description: 'Lire', prompt: 'Lis a.txt' })
  threads.push(session.id, 'agent_1', { kind: 'report', from: 'agent', text: 'Fait.' })
  threads.finish(session.id, 'agent_1', 'completed')
  const list = await api('GET', `/sessions/${session.id}/agents`)
  assert.equal(list.status, 200)
  assert.deepEqual(list.data.agents.map((a) => [a.id, a.name, a.subagentType, a.status, a.entries, a.report]), [['agent_1', 'lecteur', 'Explore', 'completed', 2, 'Fait.']])
  const one = await api('GET', `/sessions/${session.id}/agents/agent_1`)
  assert.equal(one.status, 200)
  assert.deepEqual(one.data.entries.map((e) => [e.kind, e.from, e.text]), [['task', 'main', 'Lis a.txt'], ['report', 'agent', 'Fait.']])
  assert.equal((await api('GET', `/sessions/${session.id}/agents/agent_9`)).status, 404)
  assert.equal((await api('GET', `/sessions/${session.id}/agents/..%2F..%2Fx`)).status, 404)
  // Session supprimée : fils effacés.
  assert.equal((await api('DELETE', `/sessions/${session.id}`)).status < 300, true)
  assert.equal(threads.get(session.id, 'agent_1'), null)
})

test('runtime : demande close par le signal du moteur (spec §25), doublons ignorés', async () => {
  const runtime = require('../utils/code/runtime')
  const sid = 'runtime-signal'
  const run = runtime.startRun(sid)
  const live = fakeResponse()
  runtime.subscribe(sid, live, 0)
  const resolvedOf = (requestId) => live.events.filter((e) => e.type === 'request_resolved' && e.requestId === requestId)

  // Demande émise par le moteur, attendue avec un signal : l'abort porte la réponse.
  run.emit({ type: 'permission_request', requestId: 'r1', toolUseId: 't1', tool: 'Edit' })
  const ctrl = new AbortController()
  const waiting = run.request('permission', { requestId: 'r1', toolUseId: 't1', tool: 'Edit' }, { signal: ctrl.signal })
  assert.equal(runtime.pendingRequest(sid).requestId, 'r1')
  ctrl.abort({ decision: 'allow', auto: true })
  assert.deepEqual(await waiting, { decision: 'allow', auto: true })
  assert.equal(runtime.pendingRequest(sid), null)
  assert.deepEqual(resolvedOf('r1').map((e) => e.response), [{ decision: 'allow', auto: true }])
  // Clôture diffusée ensuite par le moteur : déjà faite, ignorée ; plus de réponse possible.
  run.emit({ type: 'request_resolved', requestId: 'r1', response: { decision: 'allow', auto: true } })
  assert.equal(resolvedOf('r1').length, 1)
  assert.equal(runtime.respond(sid, 'r1', { decision: 'deny' }), false)

  // Signal déjà aborté à l'appel : close aussitôt.
  run.emit({ type: 'question_request', requestId: 'r2', toolUseId: 't2', questions: [] })
  const pre = new AbortController()
  pre.abort({ answers: {} })
  assert.deepEqual(await run.request('question', { requestId: 'r2', toolUseId: 't2' }, { signal: pre.signal }), { answers: {} })
  assert.equal(resolvedOf('r2').length, 1)
  assert.equal(runtime.pendingRequest(sid), null)

  // Annulation pure (raison = Error) : promesse rejetée, réponse nulle diffusée.
  const cancel = new AbortController()
  const plan = run.request('plan', { toolUseId: 't3', plan: 'x' }, { signal: cancel.signal })
  const planRequest = live.events.at(-1)
  assert.equal(planRequest.type, 'plan_request')
  cancel.abort()
  await assert.rejects(plan, (err) => err.name === 'AbortError')
  assert.deepEqual(resolvedOf(planRequest.requestId).map((e) => e.response), [null])

  // Réponse de l'utilisateur d'abord : le signal aborté ensuite ne change rien.
  const late = new AbortController()
  const answered = run.request('permission', { toolUseId: 't4', tool: 'Bash' }, { signal: late.signal })
  const r4 = live.events.at(-1).requestId
  assert.equal(runtime.respond(sid, r4, { decision: 'deny' }), true)
  late.abort({ decision: 'allow', auto: true })
  assert.deepEqual(await answered, { decision: 'deny' })
  assert.equal(resolvedOf(r4).length, 1)

  // Demande close par le moteur lui-même : retirée de l'état REST, diffusée une fois.
  run.emit({ type: 'permission_request', requestId: 'r5', toolUseId: 't5', tool: 'Write' })
  run.emit({ type: 'request_resolved', requestId: 'r5', response: null })
  assert.equal(runtime.pendingRequest(sid), null)
  assert.equal(resolvedOf('r5').length, 1)
  // Une demande close n'est pas rouverte par un événement tardif.
  run.emit({ type: 'permission_request', requestId: 'r5', toolUseId: 't5', tool: 'Write' })
  assert.equal(runtime.pendingRequest(sid), null)

  // Interruption : la demande ouverte est close (réponse nulle) avant turn_end.
  const open = run.request('permission', { toolUseId: 't6', tool: 'Write' })
  const r6 = live.events.at(-1).requestId
  runtime.interrupt(sid)
  await assert.rejects(open, (err) => err.name === 'AbortError')
  assert.deepEqual(resolvedOf(r6).map((e) => e.response), [null])
  run.finish({ status: 'interrupted' })
  assert.equal(live.events.at(-1).type, 'turn_end')
  runtime.cleanup(sid)
})

test('runtime : tampon de rejeu borné (sortie en direct), resync hors de la plage rejouable', () => {
  const runtime = require('../utils/code/runtime')
  const sid = 'runtime-buffer'
  const run = runtime.startRun(sid)
  const replay = fakeResponse()
  runtime.subscribe(sid, replay, 0)
  run.emit({ type: 'tool_start', messageId: 'a', block: { id: 'b1' } })
  const chunk = 'x'.repeat(10000)
  for (let i = 0; i < 100; i++) run.emit({ type: 'tool_progress', id: 'b1', output: chunk })
  assert.equal(replay.events.length, 101) // en direct : tout est transmis
  const stats = runtime.bufferStats(sid)
  assert.ok(stats.chars < runtime.LIVE_REPLAY_CHARS + 20000, `tampon trop gros : ${stats.chars}`)

  // Abonné tardif : la fin de la sortie en direct (≥ ce que l'UI affiche), pas le Mo entier.
  const late = fakeResponse()
  runtime.subscribe(sid, late, 0)
  const liveChars = late.events.filter((e) => e.type === 'tool_progress').reduce((n, e) => n + e.output.length, 0)
  assert.ok(liveChars >= 50000 && liveChars <= runtime.LIVE_REPLAY_CHARS + chunk.length, String(liveChars))
  assert.equal(late.events[0].type, 'tool_start')

  // Appel terminé : sa sortie en direct quitte le tampon (tool_end porte la sortie).
  run.emit({ type: 'tool_end', messageId: 'a', id: 'b1', status: 'success', output: 'fin' })
  const afterEnd = fakeResponse()
  runtime.subscribe(sid, afterEnd, 0)
  assert.deepEqual(afterEnd.events.map((e) => e.type), ['tool_start', 'tool_end'])
  // Morceau géant : réduit à sa fin.
  run.emit({ type: 'tool_progress', id: 'b2', output: 'y'.repeat(200000) })
  assert.equal(replay.events.at(-1).output.length, runtime.LIVE_REPLAY_CHARS)
  run.finish({ status: 'completed' })

  // since dans le tour précédent alors qu'un autre a commencé : resync puis tour courant.
  const last = runtime.currentSeq(sid)
  const next = runtime.startRun(sid)
  next.emit({ type: 'notice', level: 'info', text: 'n' })
  const stale = fakeResponse()
  runtime.subscribe(sid, stale, last - 2)
  assert.deepEqual(stale.events.map((e) => e.type), ['resync', 'notice'])
  assert.equal(stale.events[0].seq, last - 2)
  // since = dernier seq vu avant le tour : rien de perdu, pas de resync.
  const current = fakeResponse()
  runtime.subscribe(sid, current, last)
  assert.deepEqual(current.events.map((e) => e.type), ['notice'])
  next.finish({ status: 'completed' })
  // Après un rewind (tampon vidé), une position antérieure n'est plus rejouable.
  const end = runtime.currentSeq(sid)
  runtime.clearBuffer(sid)
  const gone = fakeResponse()
  runtime.subscribe(sid, gone, end - 1)
  assert.deepEqual(gone.events.map((e) => e.type), ['resync', 'idle'])
  // Abonné parti : retiré (et sa minuterie de keep-alive libérée).
  const before = runtime.subscriberCount(sid)
  gone.end()
  assert.equal(runtime.subscriberCount(sid), before - 1)
  // Abonné qui ne lit plus (file d'écriture énorme) : coupé au lieu d'accumuler.
  const stuck = fakeResponse()
  runtime.subscribe(sid, stuck, 0)
  stuck.writableLength = 70 * 1024 * 1024
  stuck.destroy = () => { stuck.destroyed = true; stuck.emit('close') }
  const withStuck = runtime.subscriberCount(sid)
  runtime.emit(sid, { type: 'title', title: 't' })
  assert.equal(stuck.destroyed, true)
  assert.equal(runtime.subscriberCount(sid), withStuck - 1)
  assert.equal(replay.events.at(-1).type, 'title')
  runtime.cleanup(sid)
  assert.equal(runtime.subscriberCount(sid), 0)
})

test('PATCH mode : persisté, événement mode, publié sur modeBus (source user)', async (t) => {
  await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('modebus')
  const session = (await api('POST', '/sessions', { root })).data
  const modeBus = require('../utils/code/modeBus')
  const seen = []
  t.after(modeBus.onModeChange(session.id, (e) => seen.push(e)))
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  const patched = await api('PATCH', `/sessions/${session.id}`, { mode: 'bypassPermissions' })
  assert.equal(patched.status, 200)
  assert.equal(patched.data.mode, 'bypassPermissions')
  assert.deepEqual(seen, [{ mode: 'bypassPermissions', source: 'user' }])
  assert.equal((await stream.waitFor(type('mode'))).mode, 'bypassPermissions')
  // Même mode renvoyé : republié sur le bus (le moteur se recale), pas de second événement SSE.
  await api('PATCH', `/sessions/${session.id}`, { mode: 'bypassPermissions', title: 'Renommée' })
  await stream.waitFor(type('title'))
  assert.equal(seen.length, 2)
  assert.equal(stream.events.filter(type('mode')).length, 1)
  // Sans mode : rien sur le bus ; mode invalide : refusé avant toute publication.
  await api('PATCH', `/sessions/${session.id}`, { pinned: true })
  assert.equal((await api('PATCH', `/sessions/${session.id}`, { mode: 'yolo' })).status, 400)
  assert.equal(seen.length, 2)
  assert.equal((await api('GET', `/sessions/${session.id}`)).data.session.mode, 'bypassPermissions')
})

test('PATCH mode pendant une demande : bus → signal → demande close, réponse rendue au moteur (moteur simulé, §25)', async (t) => {
  await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('modebus-stub')
  const session = (await api('POST', '/sessions', { root })).data
  const engine = require('../utils/code/engine')
  const modeBus = require('../utils/code/modeBus')
  const original = engine.runTurn
  t.after(() => { engine.runTurn = original })
  let received = null
  // Moteur minimal respectant le contrat : écoute le bus pendant la demande et la clôt par
  // son signal quand le nouveau mode l'autorise ; diffuse ensuite sa propre clôture.
  engine.runTurn = async ({ sessionId, emit, interact }) => {
    const requestId = 'req-stub'
    const ctrl = new AbortController()
    const off = modeBus.onModeChange(sessionId, ({ mode, source }) => {
      if (source === 'user' && mode === 'bypassPermissions') ctrl.abort({ decision: 'allow', auto: true })
    })
    emit({ type: 'permission_request', requestId, toolUseId: 'call_1', tool: 'Edit', input: {}, preview: null, reason: '', suggestions: [] })
    try {
      received = await interact.permission({ requestId, toolUseId: 'call_1', tool: 'Edit' }, { signal: ctrl.signal })
    } finally {
      off()
      emit({ type: 'request_resolved', requestId, response: received })
    }
    return { status: 'completed' }
  }
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'go' })).status, 202)
  const request = await stream.waitFor(type('permission_request'))
  assert.equal((await api('GET', `/sessions/${session.id}`)).data.pending.requestId, request.requestId)
  assert.equal((await api('PATCH', `/sessions/${session.id}`, { mode: 'bypassPermissions' })).status, 200)
  const resolved = await stream.waitFor(type('request_resolved'))
  assert.deepEqual(resolved.response, { decision: 'allow', auto: true })
  assert.equal((await stream.waitFor(type('turn_end'))).status, 'completed')
  assert.deepEqual(received, { decision: 'allow', auto: true })
  assert.equal(stream.events.filter(type('request_resolved')).length, 1)
  const modeAt = stream.events.findIndex(type('mode'))
  assert.ok(modeAt !== -1 && modeAt < stream.events.indexOf(resolved))
  assert.equal((await api('GET', `/sessions/${session.id}`)).data.pending, null)
})

const BUGGY_ADD = 'function add(a, b) {\n  return a - b\n}\n\nmodule.exports = { add }\n'

test('« Sans permissions » choisi pendant une demande : close d’elle-même, plus aucune demande (§25, scénario B)', { skip: !engineReady && 'engine.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('bypass')
  fs.writeFileSync(path.join(root, 'math.js'), BUGGY_ADD)
  const session = (await api('POST', '/sessions', { root, mode: 'default' })).data
  assert.equal(session.mode, 'default')
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  model.script.push(
    toolReply('Read', { file_path: 'math.js' }),
    toolReply('Edit', { file_path: 'math.js', old_string: 'return a - b', new_string: 'return a + b' }),
    toolReply('Write', { file_path: 'notes.txt', content: 'add corrigé\n' }),
    textReply('Corrigé.'),
  )
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'corrige le bug de la fonction add' })).status, 202)
  const request = await stream.waitFor(type('permission_request'))
  assert.equal(request.tool, 'Edit')

  // L'utilisateur passe en « Sans permissions » au lieu de répondre.
  const patched = await api('PATCH', `/sessions/${session.id}`, { mode: 'bypassPermissions' })
  assert.equal(patched.status, 200)
  const resolved = await stream.waitFor((e) => e.type === 'request_resolved' && e.requestId === request.requestId, { timeout: 5000 })
  assert.equal(resolved.response?.decision, 'allow')
  assert.equal(resolved.response?.auto, true)
  assert.equal((await api('POST', `/sessions/${session.id}/respond`, { requestId: request.requestId, response: { decision: 'allow' } })).status, 404)

  const end = await stream.waitFor(type('turn_end'))
  assert.equal(end.status, 'completed', end.error)
  // Plus aucune demande après le passage en bypass : le Write suivant s'exécute directement.
  assert.equal(stream.events.filter(type('permission_request')).length, 1)
  assert.equal(stream.events.find((e) => e.type === 'tool_end' && e.id === request.toolUseId)?.status, 'success')
  // Trace sur le bloc : autorisé par le changement de mode, pas par l'utilisateur.
  const marked = stream.events.filter((e) => e.type === 'tool_start' && e.block?.id === request.toolUseId && e.block.autoApproved)
  assert.deepEqual(marked.at(-1)?.block.autoApproved, { mode: 'bypassPermissions', by: 'mode' })
  assert.match(fs.readFileSync(path.join(root, 'math.js'), 'utf8'), /return a \+ b/)
  assert.equal(fs.readFileSync(path.join(root, 'notes.txt'), 'utf8'), 'add corrigé\n')
  // Un seul événement mode (celui de l'endpoint, avant la clôture de la demande).
  const modes = stream.events.filter(type('mode'))
  assert.deepEqual(modes.map((e) => e.mode), ['bypassPermissions'])
  assert.ok(stream.events.indexOf(modes[0]) < stream.events.indexOf(resolved))
  assert.equal((await api('GET', `/sessions/${session.id}`)).data.session.mode, 'bypassPermissions')
})

test('mode plan choisi pendant une demande : refus automatique, la boucle continue (§25)', { skip: !engineReady && 'engine.js indisponible' }, async (t) => {
  const model = await fakeModel(t)
  const { base, api } = await startApp(t)
  const root = makeProject('to-plan')
  fs.writeFileSync(path.join(root, 'math.js'), BUGGY_ADD)
  const session = (await api('POST', '/sessions', { root })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor(type('idle'))
  model.script.push(
    toolReply('Read', { file_path: 'math.js' }),
    toolReply('Edit', { file_path: 'math.js', old_string: 'return a - b', new_string: 'return a + b' }),
    textReply('Voici mon plan.'),
  )
  await api('POST', `/sessions/${session.id}/turn`, { text: 'corrige add' })
  const request = await stream.waitFor(type('permission_request'))
  assert.equal((await api('PATCH', `/sessions/${session.id}`, { mode: 'plan' })).status, 200)
  const resolved = await stream.waitFor((e) => e.type === 'request_resolved' && e.requestId === request.requestId, { timeout: 5000 })
  assert.notEqual(resolved.response?.decision, 'allow')
  const end = await stream.waitFor(type('turn_end'))
  assert.equal(end.status, 'completed', end.error)
  assert.equal(stream.events.find((e) => e.type === 'tool_end' && e.id === request.toolUseId)?.status, 'denied')
  assert.equal(fs.readFileSync(path.join(root, 'math.js'), 'utf8'), BUGGY_ADD)
  // La boucle a continué : le modèle a reçu le refus (message du mode plan) et répondu.
  assert.equal(model.requests.length, 3)
  const refusal = model.requests[2].messages.filter((m) => m.role === 'tool').at(-1)
  assert.match(String(refusal?.content), /plan/i)
})
