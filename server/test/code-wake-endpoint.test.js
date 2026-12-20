'use strict'

// Réveil automatique de bout en bout, par l'API HTTP : une commande lancée en arrière-plan
// se termine après la fin du tour → notification → tour autonome (message user de kind
// « notification ») → le modèle la lit. Un faux LM Studio (SSE compatible OpenAI) joue le modèle.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-wake-'))
process.env.HECTOR_DATA_DIR = dataDir
const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-wake-work-'))

const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const { createApp } = require('../app')
const shell = require('../utils/code/tools/shell')

const shells = shell.detectShells()
const useBash = !!shells.bash
const usePs = !useBash && process.platform === 'win32' && !!shells.powershell

after(() => {
  try { getDb().close() } catch { /* noop */ }
  for (const dir of [dataDir, workDir]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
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
  { choices: [{ delta: { tool_calls: [{ index: 0, id: `call_${name}_${Date.now()}`, function: { name, arguments: JSON.stringify(args) } }] } }] },
  { choices: [{ delta: {}, finish_reason: 'tool_calls' }] })

async function fakeModel(t, code = {}) {
  const script = []
  const requests = []
  const url = await listen(t, async (req, res) => {
    if (req.method === 'GET' && req.url.startsWith('/api/v0/models')) {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      // 64k : le prompt détaillé (version par défaut) et ses outils dépassent le seuil de
      // compaction d'une fenêtre de 32k depuis la section « Computer use » (18 déc. 2026).
      return res.end(JSON.stringify({ data: [{ id: 'test-model', loaded_context_length: 65536 }] }))
    }
    if (req.method === 'POST' && req.url === '/v1/chat/completions') {
      const body = await readBody(req)
      const first = body.messages?.[0]
      if (first?.role === 'user' && typeof first.content === 'string' && first.content.startsWith('Donne un titre')) return textReply('Titre')(body, req, res)
      requests.push(body)
      const step = script.shift() || textReply('OK.')
      return step(body, req, res)
    }
    res.writeHead(404).end()
  })
  const current = settings.loadSettings()
  settings.saveSettings({
    activeProviderId: 'lmstudio',
    activeModel: 'test-model',
    providers: [{ id: 'lmstudio', type: 'lmstudio', label: 'LM Studio', baseUrl: `${url}/v1`, enabled: true }],
    code: { ...current.code, ...code },
  })
  return { script, requests }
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
  const stream = {
    events,
    waitFor(pred, { from = 0, timeout = 20000 } = {}) {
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

test('commande en arrière-plan terminée après le tour : la session se réveille et le modèle lit la notification', { skip: !useBash && !usePs && 'aucun shell disponible' }, async (t) => {
  const model = await fakeModel(t, { autoWake: true })
  const { base, api } = await startApp(t)
  const root = path.join(workDir, 'wake')
  fs.mkdirSync(root, { recursive: true })
  const session = (await api('POST', '/sessions', { root, id: 'sess-wake' })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor((e) => e.type === 'idle')

  const tool = useBash ? 'Bash' : 'PowerShell'
  const command = useBash ? 'sleep 1.5 && echo fini-bg' : "Start-Sleep -Milliseconds 1500; Write-Output 'fini-bg'"
  model.script.push(
    toolReply(tool, { command, description: 'Attente puis message', run_in_background: true }),
    textReply('Commande lancée en arrière-plan.'),
    textReply('La commande s’est terminée : fini-bg.'),
  )
  const started = await api('POST', `/sessions/${session.id}/turn`, { text: 'Lance la commande en arrière-plan.' })
  assert.equal(started.status, 202)
  const firstEnd = await stream.waitFor((e) => e.type === 'turn_end')
  assert.equal(firstEnd.status, 'completed', firstEnd.error)
  const firstEndIndex = stream.events.indexOf(firstEnd)

  // Liste des tâches diffusée à l'interface.
  const tasks = await stream.waitFor((e) => e.type === 'tasks' && e.tasks.some((x) => x.id === 'shell_1'))
  assert.equal(tasks.tasks.find((x) => x.id === 'shell_1').kind, 'shell')

  // Tour autonome : message user « notification ».
  const wakeStart = await stream.waitFor((e) => e.type === 'turn_start', { from: firstEndIndex + 1 })
  assert.equal(wakeStart.userMessage.kind, 'notification')
  assert.match(wakeStart.userMessage.content, /^<task-notification>\n<task-id>shell_1<\/task-id>\n<task-type>shell<\/task-type>\n<status>completed<\/status>/)
  assert.equal(wakeStart.userMessage.display, 'Commande shell_1 terminée')
  const wakeEnd = await stream.waitFor((e) => e.type === 'turn_end', { from: stream.events.indexOf(wakeStart) })
  assert.equal(wakeEnd.status, 'completed', wakeEnd.error)

  const last = model.requests.at(-1)
  const lastUser = [...last.messages].reverse().find((m) => m.role === 'user')
  assert.match(typeof lastUser.content === 'string' ? lastUser.content : JSON.stringify(lastUser.content), /<task-notification>/)
  const detail = await api('GET', `/sessions/${session.id}`)
  assert.ok(detail.data.messages.some((m) => m.role === 'user' && m.kind === 'notification'))
  assert.equal(detail.data.tasks.find((x) => x.id === 'shell_1').status, 'completed')
  const one = await api('GET', `/sessions/${session.id}/tasks/shell_1`)
  assert.equal(one.status, 200)
  assert.match(one.data.output, /fini-bg/)
  assert.equal((await api('POST', `/sessions/${session.id}/tasks/shell_1/stop`)).status, 404, 'tâche déjà terminée')
  assert.equal((await api('DELETE', `/sessions/${session.id}?force=1`)).status, 204)
})

test('réveil désactivé (code.autoWake = false) : la notification attend le message suivant', { skip: !useBash && !usePs && 'aucun shell disponible' }, async (t) => {
  const model = await fakeModel(t, { autoWake: false })
  const { base, api } = await startApp(t)
  const root = path.join(workDir, 'nowake')
  fs.mkdirSync(root, { recursive: true })
  const session = (await api('POST', '/sessions', { root, id: 'sess-nowake' })).data
  const stream = openEvents(t, base, session.id)
  await stream.waitFor((e) => e.type === 'idle')
  const tool = useBash ? 'Bash' : 'PowerShell'
  const command = useBash ? 'sleep 1 && echo ok' : "Start-Sleep -Milliseconds 1000; Write-Output 'ok'"
  model.script.push(toolReply(tool, { command, run_in_background: true }), textReply('Lancé.'))
  await api('POST', `/sessions/${session.id}/turn`, { text: 'Lance.' })
  const end = await stream.waitFor((e) => e.type === 'turn_end')
  assert.ok(await stream.waitFor((e) => e.type === 'tasks' && e.tasks.some((x) => x.id === 'shell_1' && x.status === 'completed')))
  await new Promise((r) => setTimeout(r, 1200))
  assert.equal(stream.events.filter((e) => e.type === 'turn_start').length, 1, 'aucun tour autonome')
  model.script.push(textReply('Vu.'))
  await api('POST', `/sessions/${session.id}/turn`, { text: 'Et alors ?' })
  await stream.waitFor((e) => e.type === 'turn_end', { from: stream.events.indexOf(end) + 1 })
  const lastUser = [...model.requests.at(-1).messages].reverse().find((m) => m.role === 'user')
  const content = typeof lastUser.content === 'string' ? lastUser.content : JSON.stringify(lastUser.content)
  assert.match(content, /^Et alors \?[\s\S]*<task-notification>\n<task-id>shell_1<\/task-id>/)
  assert.equal((await api('DELETE', `/sessions/${session.id}?force=1`)).status, 204)
})
