'use strict'

// Tâches planifiées du chat : fréquences, routes, exécution réelle par le chemin du chat
// (faux fournisseur), conversation nouvelle ou reprise, exécution unique, échec, création
// par Hector depuis une discussion.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-schedules-test-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const conversations = require('../models/conversation')
const dao = require('../models/schedule')
const schedules = require('../utils/schedules')
const { createApp } = require('../app')

after(() => {
  schedules.stop()
  getDb().close()
  const resolved = path.resolve(testDir)
  assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
  assert.ok(path.basename(resolved).startsWith('hector-schedules-test-'))
  fs.rmSync(resolved, { recursive: true, force: true })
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

async function body(req) {
  const chunks = []
  for await (const chunk of req) chunks.push(chunk)
  return JSON.parse(Buffer.concat(chunks).toString() || '{}')
}

function sse(res, ...chunks) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream' })
  for (const chunk of chunks) res.write(`data: ${JSON.stringify(chunk)}\n\n`)
  res.end('data: [DONE]\n\n')
}

/** Faux LM Studio : répond par `reply(request)` (texte ou appel d'outil). */
async function fakeProvider(t, reply) {
  const requests = []
  const url = await serve(t, async (req, res) => {
    if (req.method === 'GET') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: [{ id: 'test', state: 'loaded', loaded_context_length: 32768 }] }))
    }
    const request = await body(req)
    requests.push(request)
    const r = reply(request)
    if (r.tool) return sse(res, { choices: [{ delta: { tool_calls: [{ index: 0, id: `c${requests.length}`, function: { name: r.tool, arguments: JSON.stringify(r.args || {}) } }] }, finish_reason: 'tool_calls' }] })
    sse(res, { choices: [{ delta: { content: r.text }, finish_reason: 'stop' }] }, { choices: [], usage: { prompt_tokens: 50, completion_tokens: 5, total_tokens: 55 } })
  })
  settings.saveSettings({
    activeProviderId: 'lmstudio', activeModel: 'test',
    providers: [{ id: 'lmstudio', type: 'lmstudio', baseUrl: `${url}/v1`, enabled: true }],
    tools: { enabled: true, schedules: true, webSearch: false, webFetch: false },
  })
  return requests
}

test('fréquences : expressions cron, exécution unique, erreurs claires', () => {
  const now = new Date(2026, 11, 6, 10, 0).getTime()
  assert.deepEqual(schedules.normalizeFrequency({ frequency: 'daily', time: '08:30' }, now), { cron: '30 8 * * *', runAt: null })
  assert.deepEqual(schedules.normalizeFrequency({ frequency: 'weekdays', time: '7h' }, now), { cron: '0 7 * * 1-5', runAt: null })
  assert.deepEqual(schedules.normalizeFrequency({ frequency: 'weekly', time: '18:00', weekday: 'Vendredi' }, now), { cron: '0 18 * * 5', runAt: null })
  assert.deepEqual(schedules.normalizeFrequency({ frequency: 'monthly', time: '09:00', day: 1 }, now), { cron: '0 9 1 * *', runAt: null })
  assert.deepEqual(schedules.normalizeFrequency({ frequency: 'hourly', time: '00:15' }, now), { cron: '15 * * * *', runAt: null })
  assert.deepEqual(schedules.normalizeFrequency({ frequency: 'cron', cron: ' "0 12 * * 0" ' }, now), { cron: '0 12 * * 0', runAt: null })
  const once = schedules.normalizeFrequency({ frequency: 'once', date: '2026-12-07', time: '09:15' }, now)
  assert.equal(once.runAt, new Date(2026, 11, 7, 9, 15).getTime())
  assert.throws(() => schedules.normalizeFrequency({ frequency: 'once', date: '2026-12-05', time: '09:00' }, now), /déjà passée/)
  assert.throws(() => schedules.normalizeFrequency({ frequency: 'once', date: '2026-02-30', time: '09:00' }, now), /Date invalide/)
  assert.throws(() => schedules.normalizeFrequency({ frequency: 'daily', time: '25:00' }, now), /Heure invalide/)
  assert.throws(() => schedules.normalizeFrequency({ frequency: 'daily' }, now), /Heure manquante/)
  assert.throws(() => schedules.normalizeFrequency({ frequency: 'weekly', time: '08:00', weekday: 'jamais' }, now), /Jour de la semaine/)
  assert.throws(() => schedules.normalizeFrequency({ frequency: 'cron', cron: '99 * * * *' }, now), /cron invalide/)
  assert.throws(() => schedules.normalizeFrequency({ frequency: 'souvent' }, now), /Fréquence inconnue/)
  assert.equal(schedules.describe({ cron: '0 8 * * *' }), 'tous les jours à 8 h')
  assert.equal(schedules.describe({ cron: '30 9 * * 1-5' }), 'du lundi au vendredi à 9 h 30')
  assert.match(schedules.describe({ runAt: new Date(2026, 11, 7, 9, 15).getTime() }), /^une fois, le 7 décembre 2026 à 09:15$/)
})

test('exécution : nouvelle conversation à chaque fois, consigne et contexte de tâche, échéance suivante', async (t) => {
  const requests = await fakeProvider(t, () => ({ text: 'Voici le résumé du jour.' }))
  const s = schedules.createSchedule({ title: 'Résumé tech', prompt: 'Résume l’actualité tech du jour.', frequency: 'daily', time: '08:00' })
  assert.equal(s.enabled, true)
  assert.ok(s.nextRun > Date.now())
  assert.equal(s.frequency, 'tous les jours à 8 h')
  // Échéance passée (application fermée à 8 h) : rattrapée au prochain tick.
  dao.updateSchedule(s.id, { nextRun: Date.now() - 60000 })
  const before = schedules.recentRuns(0).last
  await schedules.tick()
  await schedules.idle()
  const after = schedules.getSchedule(s.id)
  assert.equal(after.lastStatus, 'completed', after.lastError)
  assert.equal(after.runCount, 1)
  assert.ok(after.nextRun > Date.now(), 'prochaine exécution replanifiée')
  const conv = conversations.getConversation(after.lastConversationId)
  assert.match(conv.title, /^Résumé tech · \d\d\/\d\d \d\d:\d\d$/, 'titre de la tâche gardé')
  assert.deepEqual(conv.messages.map((m) => [m.role, m.content]), [['user', 'Résume l’actualité tech du jour.'], ['assistant', 'Voici le résumé du jour.']])
  const system = requests.at(-1).messages[0]
  assert.equal(system.role, 'system')
  assert.match(system.content, /started automatically by the scheduled task "Résumé tech"/)
  assert.match(system.content, /Current local date and time: \w+, \d+ \w+ \d{4}, \d\d:\d\d/)
  assert.equal(requests.at(-1).messages.filter((m) => m.role === 'system').length, 1)
  const runs = schedules.recentRuns(before)
  assert.equal(runs.runs.length, 1)
  assert.equal(runs.runs[0].status, 'completed')
  assert.equal(runs.runs[0].conversationId, conv.id)

  // Deuxième exécution : une autre conversation.
  dao.updateSchedule(s.id, { nextRun: Date.now() - 1000 })
  await schedules.tick()
  await schedules.idle()
  assert.notEqual(schedules.getSchedule(s.id).lastConversationId, conv.id)
  schedules.deleteSchedule(s.id)
})

test('toujours la même conversation ; exécution unique désactivée après ; échec sans modèle', async (t) => {
  await fakeProvider(t, () => ({ text: 'Fait.' }))
  const same = schedules.createSchedule({ title: 'Journal', prompt: 'Note du jour.', frequency: 'daily', time: '20:00', target: 'same' })
  for (let i = 0; i < 2; i++) {
    await schedules.runSchedule(same.id, { manual: true })
  }
  const s = schedules.getSchedule(same.id)
  const conv = conversations.getConversation(s.conversationId)
  assert.equal(conv.title, 'Journal')
  assert.equal(conv.messages.length, 4, 'les deux exécutions dans la même conversation')

  const tomorrow = new Date(Date.now() + 86400000)
  const date = `${tomorrow.getFullYear()}-${String(tomorrow.getMonth() + 1).padStart(2, '0')}-${String(tomorrow.getDate()).padStart(2, '0')}`
  const once = schedules.createSchedule({ title: 'Rappel', prompt: 'Rappelle-moi le dentiste.', frequency: 'once', date, time: '09:00' })
  assert.match(once.frequency, /^une fois, le /)
  dao.updateSchedule(once.id, { nextRun: Date.now() - 1000 })
  await schedules.tick()
  await schedules.idle()
  const done = schedules.getSchedule(once.id)
  assert.equal(done.lastStatus, 'completed')
  assert.equal(done.enabled, false)
  assert.equal(done.nextRun, null)

  settings.saveSettings({ activeModel: null })
  const r = await schedules.runSchedule(same.id, { manual: true })
  assert.equal(r.status, 'failed')
  assert.match(schedules.getSchedule(same.id).lastError, /Aucun modèle/)
  settings.saveSettings({ activeModel: 'test' })
})

test('routes : création validée, modification, pause, exécution, suppression', async (t) => {
  await fakeProvider(t, () => ({ text: 'OK.' }))
  const base = await serve(t, createApp())
  const api = async (method, route, data) => {
    const res = await fetch(`${base}/api/schedules${route}`, { method, headers: data ? { 'Content-Type': 'application/json' } : {}, body: data ? JSON.stringify(data) : undefined })
    const txt = await res.text()
    return { status: res.status, data: txt ? JSON.parse(txt) : null }
  }
  assert.equal((await api('POST', '', { title: 'x', prompt: 'y', frequency: 'daily' })).status, 400)
  const created = await api('POST', '', { title: 'Météo', prompt: 'Donne la météo de Paris.', frequency: 'weekly', weekday: 'lundi', time: '07:30' })
  assert.equal(created.status, 201)
  assert.equal(created.data.frequency, 'tous les lundis à 7 h 30')
  const id = created.data.id
  const paused = await api('PATCH', `/${id}`, { enabled: false })
  assert.equal(paused.data.enabled, false)
  assert.equal(paused.data.nextRun, null)
  const moved = await api('PATCH', `/${id}`, { enabled: true, frequency: 'daily', time: '06:00' })
  assert.equal(moved.data.frequency, 'tous les jours à 6 h')
  assert.ok(moved.data.nextRun > Date.now())
  const list = await api('GET', '')
  assert.ok(list.data.schedules.some((s) => s.id === id))
  const since = (await api('GET', '/runs')).data.last
  assert.equal((await api('POST', `/${id}/run`)).status, 202)
  await schedules.idle()
  for (let i = 0; i < 50 && !(await api('GET', `/runs?since=${since}`)).data.runs.length; i++) await new Promise((r) => setTimeout(r, 50))
  const runs = (await api('GET', `/runs?since=${since}`)).data.runs
  assert.equal(runs.length, 1)
  assert.equal(runs[0].title, 'Météo')
  assert.equal((await api('DELETE', `/${id}`)).status, 204)
  assert.equal((await api('DELETE', `/${id}`)).status, 404)
})

test('Hector crée une tâche depuis le chat ; une tâche planifiée ne peut pas en créer', async (t) => {
  let step = 0
  await fakeProvider(t, (request) => {
    const last = request.messages.at(-1)
    if (last.role === 'user') {
      step = 0
      return { tool: 'tool_search', args: { query: 'schedule_create' } }
    }
    step++
    if (step === 1) return { tool: 'schedule_create', args: { title: 'Actu du matin', prompt: 'Résume les nouvelles du jour.', frequency: 'weekdays', time: '08:00' } }
    return { text: 'C’est planifié : du lundi au vendredi à 8 h.' }
  })
  const base = await serve(t, createApp())
  conversations.createConversation({ id: 'chat-sched' })
  const res = await fetch(`${base}/api/chat`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ conversationId: 'chat-sched', userMessageId: 'u1', assistantMessageId: 'a1', providerId: 'lmstudio', model: 'test', userContent: 'Chaque matin de semaine à 8 h, résume-moi les nouvelles.' }) })
  const stream = await res.text()
  assert.match(stream, /"name":"schedule_create"[^\n]*"status":"success"/)
  const task = schedules.listSchedules().find((s) => s.title === 'Actu du matin')
  assert.ok(task, 'tâche créée')
  assert.equal(task.cron, '0 8 * * 1-5')

  // Pendant une exécution planifiée, l'outil refuse.
  const tool = require('../utils/tools').registry.find((x) => x.name === 'schedule_create')
  assert.throws(() => tool.execute({ title: 'a', prompt: 'b', frequency: 'daily', time: '08:00' }, { scheduled: true }), /cannot create/)
  // Erreur de fréquence : message qui guide le modèle.
  assert.throws(() => tool.execute({ title: 'a', prompt: 'b', frequency: 'daily' }, {}), /Heure manquante.*schedule_create again/)
})
