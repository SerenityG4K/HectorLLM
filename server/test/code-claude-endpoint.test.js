'use strict'

// API d'Hector Code avec le moteur « Claude Code · abonnement » : le faux binaire
// (fixtures/fake-claude.js) est installé comme un vrai `claude` (lanceur .cmd sous
// Windows, script exécutable ailleurs) et désigné par le réglage code.claudeCodePath.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-cc-endpoint-'))
process.env.HECTOR_DATA_DIR = dataDir
const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-cc-endpoint-work-'))
const logFile = path.join(dataDir, 'fake-claude.json')
process.env.FAKE_CLAUDE_LOG = logFile

const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const sessions = require('../models/codeSession')
const { createApp } = require('../app')
const { forgetStatus } = require('../utils/code/claudeCode/status')

const FAKE = path.join(__dirname, 'fixtures', 'fake-claude.js')

after(() => {
  delete process.env.FAKE_CLAUDE_LOG
  getDb().close()
  for (const dir of [dataDir, workDir]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

/** Lanceur du faux binaire, comme une installation réelle (claude.cmd de npm sous Windows). */
function installFakeClaude() {
  const dir = path.join(workDir, 'bin dir')
  fs.mkdirSync(dir, { recursive: true })
  let file
  if (process.platform === 'win32') {
    file = path.join(dir, 'claude.cmd')
    fs.writeFileSync(file, `@"${process.execPath}" "${FAKE}" %*\r\n`)
  } else {
    file = path.join(dir, 'claude')
    fs.writeFileSync(file, `#!/bin/sh\nexec "${process.execPath}" "${FAKE}" "$@"\n`, { mode: 0o755 })
  }
  settings.saveSettings({ code: { claudeCodePath: file } })
  forgetStatus()
  return file
}

async function startApp(t) {
  const server = http.createServer(createApp())
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(async () => {
    server.closeAllConnections()
    await new Promise((resolve) => server.close(resolve))
  })
  const base = `http://127.0.0.1:${server.address().port}`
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

/** Suit les événements SSE d'une session ; waitFor(prédicat) après l'indice `from`. */
function openEvents(t, base, sessionId) {
  const events = []
  const waiters = []
  const req = http.get(`${base}/api/code/sessions/${sessionId}/events`, (res) => {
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
  t.after(() => req.destroy())
  return {
    events,
    waitFor(pred, { from = 0, timeout = 20000 } = {}) {
      const found = events.slice(from).find(pred)
      if (found) return Promise.resolve(found)
      return new Promise((resolve, reject) => {
        const w = { pred, from, resolve }
        w.timer = setTimeout(() => reject(new Error(`Événement attendu non reçu. Reçus : ${events.map((e) => e.type).join(', ')}`)), timeout)
        waiters.push(w)
      })
    },
  }
}

const type = (name) => (e) => e.type === name
const readLog = () => JSON.parse(fs.readFileSync(logFile, 'utf8'))

function makeProject(name) {
  const root = path.join(workDir, name)
  fs.mkdirSync(root, { recursive: true })
  return root
}

async function sendTurn(api, stream, sessionId, text) {
  const from = stream.events.length
  const res = await api('POST', `/sessions/${sessionId}/turn`, { text })
  assert.equal(res.status, 202, JSON.stringify(res.data))
  const end = await stream.waitFor(type('turn_end'), { from })
  return { res, end, from }
}

test('session Claude Code : création validée, modèle en alias, fournisseur figé', async (t) => {
  installFakeClaude()
  const { api } = await startApp(t)
  const root = makeProject('creation')
  assert.equal((await api('POST', '/sessions', { root, engine: 'gpt' })).status, 400)
  assert.equal((await api('POST', '/sessions', { root, engine: 'claude-code', model: 'rm -rf /' })).status, 400)
  const created = await api('POST', '/sessions', { root, engine: 'claude-code', model: 'opus', id: 'cc-a' })
  assert.equal(created.status, 201)
  assert.equal(created.data.engine, 'claude-code')
  assert.equal(created.data.providerId, null)
  assert.equal(created.data.model, 'opus')
  assert.equal((await api('PATCH', '/sessions/cc-a', { providerId: 'lmstudio' })).status, 400)
  assert.equal((await api('PATCH', '/sessions/cc-a', { model: 'sonnet' })).data.model, 'sonnet')
  assert.equal((await api('PATCH', '/sessions/cc-a', { model: 'default' })).data.model, null)
  assert.equal((await api('PATCH', '/sessions/cc-a', { model: 'x; rm' })).status, 400)
  const detail = await api('GET', '/sessions/cc-a')
  assert.equal(detail.data.contextLength, 1000000)
  // Session Hector : inchangée par défaut.
  const hector = await api('POST', '/sessions', { root, id: 'hector-a' })
  assert.equal(hector.data.engine, 'hector')
})

test('tour Claude Code par l’API : lanceur .cmd, flux, permission, persistance, titre', async (t) => {
  installFakeClaude()
  const { base, api } = await startApp(t)
  const root = makeProject('tour')
  const { data: session } = await api('POST', '/sessions', { root, engine: 'claude-code' })
  const stream = openEvents(t, base, session.id)

  const first = await sendTurn(api, stream, session.id, 'Bonjour Claude')
  assert.equal(first.end.status, 'completed')
  let log = readLog()
  assert.equal(log.received[1].message.content[0].text, 'Bonjour Claude')
  assert.equal(path.resolve(log.cwd), path.resolve(root))
  const detail = await api('GET', `/sessions/${session.id}`)
  assert.equal(detail.data.session.title, 'Bonjour Claude')
  assert.match(detail.data.session.externalSessionId, /^fake-/)
  assert.equal(detail.data.messages.length, 2)
  assert.equal(detail.data.messages[1].content, 'Bonjour depuis le faux Claude Code.')
  assert.equal(detail.data.contextLength, 400000, 'fenêtre publiée par Claude Code')

  // Permission demandée à l'interface et accordée par /respond.
  const from = stream.events.length
  assert.equal((await api('POST', `/sessions/${session.id}/turn`, { text: 'scenario:bash' })).status, 202)
  const request = await stream.waitFor(type('permission_request'), { from })
  assert.equal(request.tool, 'Bash')
  assert.equal((await api('POST', `/sessions/${session.id}/respond`, { requestId: request.requestId, response: { decision: 'allow' } })).status, 200)
  const end = await stream.waitFor(type('turn_end'), { from })
  assert.equal(end.status, 'completed')
  log = readLog()
  assert.equal(log.argv[log.argv.indexOf('--resume') + 1], detail.data.session.externalSessionId)
  const messages = (await api('GET', `/sessions/${session.id}`)).data.messages
  const bash = messages[3].blocks.find((b) => b.id === 'toolu_bash')
  assert.equal(bash.status, 'success')
})

test('saisies : note « # » dans CLAUDE.md, /compact et commandes Claude Code transmises', async (t) => {
  installFakeClaude()
  const { base, api } = await startApp(t)
  const root = makeProject('saisies')
  const { data: session } = await api('POST', '/sessions', { root, engine: 'claude-code' })
  const stream = openEvents(t, base, session.id)

  await sendTurn(api, stream, session.id, '# utiliser pnpm')
  assert.match(fs.readFileSync(path.join(root, 'CLAUDE.md'), 'utf8'), /## Notes\s+- utiliser pnpm/)
  assert.equal(fs.existsSync(path.join(root, 'HECTOR.md')), false)

  await sendTurn(api, stream, session.id, '/compact garde les tests')
  assert.equal(readLog().received[1].message.content[0].text, '/compact garde les tests')
  await sendTurn(api, stream, session.id, '/deep-research sujet')
  assert.equal(readLog().received[1].message.content[0].text, '/deep-research sujet')
  await sendTurn(api, stream, session.id, '/init')
  assert.equal(readLog().received[1].message.content[0].text, '/init')

  // Commandes d'information : restent locales.
  const help = await api('POST', `/sessions/${session.id}/turn`, { text: '/help' })
  assert.equal(help.status, 200)
  assert.equal(help.data.type, 'info')
})

test('retour arrière : Claude Code reprendra au dernier message conservé', async (t) => {
  installFakeClaude()
  const { base, api } = await startApp(t)
  const root = makeProject('rewind')
  const { data: session } = await api('POST', '/sessions', { root, engine: 'claude-code' })
  const stream = openEvents(t, base, session.id)
  await sendTurn(api, stream, session.id, 'un')
  await sendTurn(api, stream, session.id, 'deux')
  const messages = sessions.listMessages(session.id)
  const [firstAssistant] = messages.filter((m) => m.role === 'assistant')
  const secondUser = messages.filter((m) => m.role === 'user')[1]
  const res = await api('POST', `/sessions/${session.id}/rewind`, { messageId: secondUser.id, code: false })
  assert.equal(res.status, 200)
  const current = sessions.getSession(session.id)
  assert.equal(`${current.externalSessionId}:${current.externalResumeAt}`, firstAssistant.externalId)
  await sendTurn(api, stream, session.id, 'deux bis')
  const log = readLog()
  assert.ok(log.argv.includes(`--resume-session-at=${current.externalResumeAt}`))
  assert.ok(log.argv.includes('--fork-session'))
})

test('état de Claude Code et informations', async (t) => {
  const file = installFakeClaude()
  const { api } = await startApp(t)
  const status = await api('GET', '/claude-code/status?refresh=1')
  assert.equal(status.status, 200)
  assert.equal(status.data.installed, true)
  assert.equal(path.resolve(status.data.path), path.resolve(file))
  assert.equal(status.data.version, '9.9.9 (Claude Code)')
  assert.equal(status.data.loggedIn, true)
  assert.equal(status.data.authMethod, 'claude.ai')
  const info = await api('GET', '/info')
  assert.deepEqual(info.data.engines, ['hector', 'claude-code'])
  assert.ok(info.data.claudeCodeModels.some((m) => m.id === 'opus'))
  // Binaire absent : l'état le dit, la connexion refuse proprement.
  settings.saveSettings({ code: { claudeCodePath: path.join(workDir, 'absent', 'claude.exe') } })
  forgetStatus()
  const missing = await api('GET', '/claude-code/status?refresh=1')
  assert.equal(missing.data.installed, false)
  assert.equal((await api('POST', '/claude-code/login')).status, 400)
})
