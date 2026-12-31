'use strict'

// Longues discussions du Chat (utils/chatSummary.js) : partie ancienne résumée par le modèle de la
// discussion quand elle approche de sa fenêtre, messages récents gardés mot pour mot. Faux LM Studio.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const { randomUUID } = require('node:crypto')

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-chat-summary-test-'))
process.env.HECTOR_DATA_DIR = dir
const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const conversations = require('../models/conversation')
const schedules = require('../utils/schedules')
const { stripThink } = require('../utils/AiProviders/messages')
const { ChatContext, writeSummary } = require('../utils/chatSummary')
const { createApp } = require('../app')

after(() => {
  getDb().close()
  assert.equal(path.dirname(path.resolve(dir)), path.resolve(os.tmpdir()))
  fs.rmSync(dir, { recursive: true, force: true })
})

async function listen(t, handler) {
  const server = http.createServer(handler)
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(() => { server.closeAllConnections(); return new Promise((resolve) => server.close(resolve)) })
  return `http://127.0.0.1:${server.address().port}`
}

const isSummary = (body) => body.messages[0].content.startsWith('You are a context summarization agent')
const OVERFLOW = { status: 400, error: 'The number of tokens to keep from the initial prompt is greater than the context length.' }

/**
 * Serveur d'Hector devant un faux LM Studio. `window` : fenêtre du modèle chargé (null : pas
 * chargé). `reply(body, n)` et `summarize(body, n)` rendent un texte, { tool, args }, { status, error }
 * ou null (rien n'est écrit : le modèle réfléchit).
 */
async function start(t, { window = 32768, reply = () => 'Réponse.', summarize = () => '## Sujet\n- Résumé du début', tools = false } = {}) {
  const lm = { window, reply, summarize, asks: [], summaries: [], closed: 0, usage: 1000 }
  const url = await listen(t, async (req, res) => {
    if (req.method === 'GET') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: [{ id: 'test', state: lm.window ? 'loaded' : 'not-loaded', ...(lm.window ? { loaded_context_length: lm.window } : {}) }] }))
    }
    const chunks = []
    for await (const c of req) chunks.push(c)
    const body = JSON.parse(Buffer.concat(chunks).toString())
    const list = isSummary(body) ? lm.summaries : lm.asks
    list.push(body)
    const r = await (isSummary(body) ? lm.summarize : lm.reply)(body, list.length)
    if (r?.status) {
      res.writeHead(r.status, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ error: { message: r.error } }))
    }
    res.on('close', () => { lm.closed++ })
    res.writeHead(200, { 'Content-Type': 'text/event-stream' })
    if (r === null) return res.flushHeaders()
    const delta = r.tool ? { tool_calls: [{ index: 0, id: 'c1', function: { name: r.tool, arguments: JSON.stringify(r.args) } }] } : { content: r }
    res.write(`data: ${JSON.stringify({ choices: [{ delta, finish_reason: r.tool ? 'tool_calls' : 'stop' }] })}\n\n`)
    res.write(`data: ${JSON.stringify({ choices: [], usage: { prompt_tokens: lm.usage - 10, completion_tokens: 10, total_tokens: lm.usage } })}\n\n`)
    res.end('data: [DONE]\n\n')
  })
  settings.saveSettings({
    activeProviderId: 'lmstudio', activeModel: 'test',
    providers: [{ id: 'lmstudio', type: 'lmstudio', baseUrl: `${url}/v1`, enabled: true }],
    tools: { enabled: tools, webSearch: false, webFetch: false },
  })
  const base = await listen(t, createApp())
  const api = (method, route, body, signal) => fetch(base + route, { method, signal, headers: { 'Content-Type': 'application/json' }, body: body && JSON.stringify(body) })
  /** Un tour : événements reçus, dans l'ordre. */
  const turn = async (conversationId, extra = {}) => {
    const id = randomUUID().slice(0, 8)
    const res = await api('POST', '/api/chat', { conversationId, providerId: 'lmstudio', model: 'test', userMessageId: `u-${id}`, assistantMessageId: `a-${id}`, userContent: 'La question du jour', ...extra })
    const events = [...(await res.text()).matchAll(/event: (\w+)\ndata: (.*)\n/g)].map((m) => ({ event: m[1], ...JSON.parse(m[2]) }))
    return { events, summary: events.filter((e) => e.event === 'summary').map(({ event: _e, ...rest }) => rest), names: [...new Set(events.map((e) => e.event))] }
  }
  return { lm, api, turn }
}

/** Discussion de `n` échanges d'environ `size` caractères par message. */
function discussion(id, n, size = 3000) {
  conversations.createConversation({ id, title: id })
  for (let i = 0; i < n; i++) {
    conversations.addMessage({ id: `${id}-u${i}`, conversationId: id, role: 'user', content: `Demande ${i} : ${'mot '.repeat(size / 4)}` })
    conversations.addMessage({ id: `${id}-a${i}`, conversationId: id, role: 'assistant', content: `<think>secret</think>Réponse ${i} : ${'mot '.repeat(size / 4)}` })
  }
}

const stored = (id) => conversations.getConversation(id).summary
const save = (id, throughMessageId, messages = 2) => conversations.saveSummary(id, { throughMessageId, text: `jusqu’à ${throughMessageId}`, messages })

test('discussion courte : rien ne change dans la demande au modèle', async (t) => {
  const { lm, api, turn } = await start(t)
  discussion('courte', 3)
  const { summary, names } = await turn('courte')
  assert.deepEqual([summary, names], [[], ['token', 'done']])
  assert.equal(lm.summaries.length, 0)
  const [ask] = lm.asks
  assert.deepEqual(ask.messages.slice(1).map((m) => m.content), conversations.getHistory('courte').slice(0, -1).map((m) => (m.role === 'assistant' ? stripThink(m.content) : m.content)))
  assert.equal((await (await api('GET', '/api/conversations/courte')).json()).summary, null)
})

test('longue discussion : le début est résumé avant la réponse, la suite reste mot pour mot', async (t) => {
  const { lm, api, turn } = await start(t)
  discussion('longue', 12)
  const { events, summary } = await turn('longue')
  assert.deepEqual(summary.map((s) => s.state), ['running', 'done'])
  assert.ok(events.findIndex((e) => e.state === 'done') < events.findIndex((e) => e.event === 'token'), 'avant les jetons')
  const { throughMessageId, messages, before, after } = summary[1]
  assert.ok(before > 24576 && after < before * 0.8, `${before} → ${after}`)
  assert.equal(throughMessageId, `longue-a${messages / 2 - 1}`, 'le résumé s’arrête à une réponse')

  // La demande de résumé : la partie ancienne seule, sans raisonnement ni paramètre ajouté.
  const [request] = lm.summaries
  assert.deepEqual(Object.keys(request).sort(), Object.keys(lm.asks[0]).sort(), 'aucun paramètre d’inférence')
  const text = request.messages[1].content
  assert.ok(text.includes('[User]: Demande 0 :') && text.includes(`[Assistant]: Réponse ${messages / 2 - 1} :`))
  assert.ok(!text.includes(`Demande ${messages / 2} :`) && !text.includes('secret') && !text.includes('question du jour'))

  // La demande de réponse : résumé en tête du premier message gardé, rôles alternés.
  const [ask] = lm.asks
  assert.deepEqual(ask.messages.map((m) => m.role), ['system', ...Array.from({ length: 24 - messages + 1 }, (_, i) => (i % 2 ? 'assistant' : 'user'))])
  assert.ok(ask.messages[1].content.startsWith('<conversation_summary>\n') && ask.messages[1].content.includes('- Résumé du début'))
  assert.ok(ask.messages[1].content.endsWith(conversations.getHistory('longue')[messages].content))
  assert.equal(ask.messages.at(-1).content, 'La question du jour')

  // Les messages d'origine restent là ; le résumé est rendu avec la discussion.
  const conv = await (await api('GET', '/api/conversations/longue')).json()
  assert.equal(conv.messages.length, 26)
  assert.deepEqual({ ...conv.summary, createdAt: 0 }, { throughMessageId, text: '## Sujet\n- Résumé du début', messages, createdAt: 0 })

  // Tour suivant : même début de demande (gardé en cache par le serveur du modèle), pas d'autre résumé.
  assert.deepEqual((await turn('longue')).summary, [])
  assert.deepEqual(lm.asks[1].messages.slice(1, -2), ask.messages.slice(1))

  // Régénérer ou modifier un message récent garde le résumé.
  const last = conversations.getConversation('longue').messages.at(-1).id
  assert.deepEqual((await turn('longue', { mode: 'regenerate', regenerateMessageId: last })).summary, [])
  assert.ok(lm.asks[2].messages[1].content.startsWith('<conversation_summary>'))
  assert.deepEqual(lm.asks[2].messages.slice(1), lm.asks[1].messages.slice(1))
})

test('résumé mis à jour, pas refait, quand la discussion s’allonge encore', async (t) => {
  const { lm, turn } = await start(t, { summarize: (_body, n) => `- Résumé ${'un deux'.split(' ')[n - 1]}` })
  discussion('suite', 12)
  const first = (await turn('suite')).summary[1]
  for (let i = 0; i < 8; i++) {
    conversations.addMessage({ id: `s-u${i}`, conversationId: 'suite', role: 'user', content: `Suite ${i} : ${'mot '.repeat(700)}` })
    conversations.addMessage({ id: `s-a${i}`, conversationId: 'suite', role: 'assistant', content: 'mot '.repeat(700) })
  }
  const second = (await turn('suite')).summary[1]
  assert.ok(second.messages > first.messages)
  const text = lm.summaries[1].messages[1].content
  assert.ok(text.includes('<previous-summary>\n- Résumé un\n</previous-summary>'))
  assert.ok(!text.includes('Demande 0 :') && text.includes(`Demande ${first.messages / 2} :`), 'seulement ce qui suit le premier résumé')
  assert.equal(stored('suite').text, '- Résumé deux')
  assert.ok(lm.asks.at(-1).messages[1].content.includes('- Résumé deux') && !lm.asks.at(-1).messages[1].content.includes('- Résumé un'))
})

test('le compte réel du modèle corrige l’estimation, tant qu’il vaut encore', async (t) => {
  const { lm, turn } = await start(t)
  lm.usage = 30000
  discussion('compte', 4)
  assert.deepEqual((await turn('compte')).summary, [], 'courte d’après l’estimation')
  const { summary } = await turn('compte')
  assert.deepEqual(summary.map((s) => s.state), ['running', 'done'], 'le modèle a compté 30 000 jetons')
  assert.ok(summary[1].before >= 30000)
  // Compte fait avant la suppression d'un message : il ne dit plus rien.
  discussion('compte2', 4)
  await turn('compte2')
  conversations.deleteMessage('compte2', 'compte2-u1')
  assert.deepEqual((await turn('compte2')).summary, [])
})

test('fenêtre inconnue : rien n’est supposé ; le modèle refuse la demande → un résumé, un seul autre essai', async (t) => {
  const { lm, turn } = await start(t, { window: null, reply: (_body, n) => (n === 1 ? OVERFLOW : 'Me revoilà.') })
  discussion('refus', 12)
  const { summary, names, events } = await turn('refus')
  assert.deepEqual(summary.map((s) => s.state), ['running', 'done'])
  assert.deepEqual(names, ['summary', 'token', 'done'])
  assert.equal(events.find((e) => e.event === 'token').token, 'Me revoilà.')
  assert.deepEqual([lm.asks[0].messages.length, lm.asks[1].messages[1].content.startsWith('<conversation_summary>')], [26, true])

  // Le modèle vient d'être chargé : sa fenêtre est connue dès le message suivant.
  lm.window = 32768
  discussion('chargee', 12)
  assert.deepEqual((await turn('chargee')).summary.map((s) => s.state), ['running', 'done'])
  assert.equal(lm.asks.length, 3, 'plus besoin d’un refus')
  lm.window = null

  // Refusée encore : l'erreur normale, sans tourner en rond.
  lm.reply = () => OVERFLOW
  lm.asks.length = 0
  discussion('refus2', 12)
  const again = await turn('refus2')
  assert.equal(lm.asks.length, 2)
  assert.deepEqual(again.names, ['summary', 'error'])
  assert.ok(conversations.getConversation('refus2').messages.at(-1).error)

  // Une autre erreur ne déclenche rien.
  lm.reply = () => ({ status: 500, error: 'panne' })
  lm.asks.length = 0
  discussion('panne', 12)
  assert.deepEqual((await turn('panne')).names, ['error'])
  assert.equal(lm.asks.length, 1)
})

test('refus au milieu d’un tour : les appels d’outils faits sont gardés, pas refaits', async (t) => {
  const { lm, turn } = await start(t, { window: null, tools: true, reply: (_body, n) => [{ tool: 'conversation_search', args: { query: 'introuvable' } }, OVERFLOW, 'Rien trouvé.'][n - 1] })
  discussion('outils', 12)
  const { events, summary } = await turn('outils')
  assert.deepEqual(summary.map((s) => s.state), ['running', 'done'])
  assert.deepEqual(events.filter((e) => e.event === 'tool').map((e) => e.status), ['running', 'success'])
  assert.deepEqual(lm.asks[2].messages.slice(-3).map((m) => m.role), ['user', 'assistant', 'tool'])
  assert.ok(lm.asks[2].messages[1].content.includes('find it with conversation_search'))
  const reply = conversations.getHistory('outils').slice(-3)
  assert.deepEqual(reply.map((m) => m.role), ['assistant', 'tool', 'assistant'])
  assert.equal(conversations.getConversation('outils').messages.at(-1).content.trim(), 'Rien trouvé.')
})

test('échec du résumé : le tour continue avec la discussion entière', async (t) => {
  const { lm, turn } = await start(t, { summarize: () => '<think>je ne sais pas</think>' })
  discussion('echec', 12)
  const { summary, names } = await turn('echec')
  assert.equal(summary.length, 2)
  assert.equal(summary[1].state, 'failed')
  assert.match(summary[1].message, /^Le début de la discussion n’a pas pu être résumé : /)
  assert.deepEqual(names, ['summary', 'token', 'done'])
  assert.equal(lm.summaries.length, 2, 'un petit modèle a droit à un autre essai')
  assert.equal(lm.asks[0].messages.length, 26)
  assert.equal(stored('echec'), null)
  for (const [answer, why] of [[(body) => `${body.messages[1].content} mot pour mot`, /aussi long que les messages/], [() => 'x'.repeat(5000), /tourne en boucle/]]) {
    lm.summarize = answer
    assert.match((await turn('echec')).summary[1].message, why)
  }
  assert.equal(stored('echec'), null)
})

test('message modifié pendant le résumé : le résumé n’est pas gardé', async (t) => {
  const { api, turn, lm } = await start(t)
  lm.summarize = async () => { await api('PATCH', '/api/conversations/edite/messages/edite-u0', { content: 'Autre chose' }); return '- Résumé' }
  discussion('edite', 12)
  assert.equal((await turn('edite')).summary[1].state, 'failed')
  assert.equal(stored('edite'), null)
})

test('arrêt pendant le résumé : la demande au modèle est abandonnée, rien n’est gardé', async (t) => {
  const { lm, api } = await start(t, { summarize: () => null })
  discussion('arret', 12)
  const stop = new AbortController()
  const res = await api('POST', '/api/chat', { conversationId: 'arret', providerId: 'lmstudio', model: 'test', userMessageId: 'arret-u', assistantMessageId: 'arret-a', userContent: 'Alors ?' }, stop.signal)
  const { value } = await res.body.getReader().read()
  assert.match(Buffer.from(value).toString(), /event: summary\ndata: \{"state":"running"\}/)
  for (let i = 0; i < 100 && !lm.summaries.length; i++) await new Promise((resolve) => setTimeout(resolve, 20))
  stop.abort()
  for (let i = 0; i < 100 && !lm.closed; i++) await new Promise((resolve) => setTimeout(resolve, 20))
  assert.equal(lm.closed, 1)
  assert.deepEqual([lm.asks.length, stored('arret')], [0, null])
  assert.deepEqual(conversations.getConversation('arret').messages.slice(-2).map((m) => [m.role, m.content, m.error]), [['user', 'Alors ?', undefined], ['assistant', '', undefined]])
})

test('message résumé modifié, supprimé, régénéré ou renvoyé : les résumés qui le couvrent sont retirés, pas ceux d’avant', async (t) => {
  const { turn } = await start(t)
  const fresh = (id) => {
    discussion(id, 4, 40)
    save(id, `${id}-a0`)
    save(id, `${id}-a2`, 6)
    assert.equal(stored(id).throughMessageId, `${id}-a2`, 'le plus avancé')
  }
  fresh('m1')
  conversations.updateMessageContent('m1', 'm1-u3', 'après le résumé')
  assert.equal(stored('m1').throughMessageId, 'm1-a2')
  conversations.updateMessageContent('m1', 'm1-u1', 'modifié')
  assert.deepEqual({ ...stored('m1'), createdAt: 0 }, { throughMessageId: 'm1-a0', text: 'jusqu’à m1-a0', messages: 2, createdAt: 0 })
  conversations.deleteMessage('m1', 'm1-u0')
  assert.equal(stored('m1'), null)

  fresh('m2')
  conversations.deleteMessage('m2', 'm2-a2')
  assert.equal(stored('m2').throughMessageId, 'm2-a0')
  fresh('m3')
  await turn('m3', { mode: 'regenerate', regenerateMessageId: 'm3-a1' })
  assert.equal(stored('m3').throughMessageId, 'm3-a0')
  fresh('m4')
  await turn('m4', { mode: 'resubmit', editMessageId: 'm4-u0', editContent: 'Reprenons' })
  assert.equal(stored('m4'), null)

  conversations.deleteConversation('m3')
  assert.equal(getDb().prepare("SELECT count(*) AS n FROM conversation_summaries WHERE conversation_id = 'm3'").get().n, 0)
})

test('bifurcation : les résumés de la partie copiée suivent, avec leurs messages et le contexte joint', () => {
  discussion('source', 4, 40)
  conversations.addMessage({ id: 'source-f', conversationId: 'source', role: 'user', content: 'Voici', context: '<attachments>texte du fichier</attachments>', mentions: [{ kind: 'file', label: 'a.txt' }] })
  save('source', 'source-a0')
  save('source', 'source-a2', 6)
  conversations.setTokenCount('source', 900, 'source-a3')
  const whole = conversations.forkConversation({ sourceId: 'source', throughMessageId: 'source-f', newId: 'tout' })
  assert.deepEqual([whole.summary.throughMessageId, whole.summary.messages, whole.summary.text], ['tout_m5', 6, 'jusqu’à source-a2'])
  assert.deepEqual(conversations.getTokenMeasure('tout'), { tokens: 900, throughMessageId: 'tout_m7' })
  assert.deepEqual(conversations.getHistory('tout'), conversations.getHistory('source'))
  assert.equal(whole.messages.at(-1).mentions[0].label, 'a.txt')
  const part = conversations.forkConversation({ sourceId: 'source', throughMessageId: 'source-u1', newId: 'partie' })
  assert.equal(part.summary.throughMessageId, 'partie_m1')
  assert.equal(conversations.getTokenMeasure('partie'), null, 'ce compte portait sur toute la discussion')
  assert.equal(conversations.forkConversation({ sourceId: 'source', throughMessageId: 'source-u0', newId: 'debut' }).summary, null)
})

test('le résumé n’ouvre aucune adresse à web_fetch : seuls les vrais messages comptent', () => {
  discussion('adresses', 2, 40)
  save('adresses', 'adresses-a0')
  const context = new ChatContext({ conversationId: 'adresses', system: 's', tools: [], options: {}, signal: new AbortController().signal })
  assert.ok(context.messages()[1].content.includes('jusqu’à adresses-a0'))
  assert.deepEqual(context.sources([{ role: 'tool' }]), [...conversations.getHistory('adresses'), { role: 'tool' }])
})

test('tâche planifiée qui reprend la même conversation : résumée elle aussi', async (t) => {
  const { lm } = await start(t)
  discussion('journal', 12)
  const s = schedules.createSchedule({ title: 'Journal', prompt: 'Note du jour.', frequency: 'daily', time: '20:00', target: 'same' })
  require('../models/schedule').updateSchedule(s.id, { conversationId: 'journal' })
  assert.equal((await schedules.runSchedule(s.id, { manual: true })).status, 'completed')
  assert.equal(lm.summaries.length, 1)
  assert.ok(stored('journal'))
})

// --- Rédaction ---------------------------------------------------------------------------------------

/** Modèle factice : `answers` donne chaque réponse d'après la demande. */
function model(answers) {
  const requests = []
  return {
    requests, options: {}, signal: new AbortController().signal,
    provider: {
      async streamChat({ messages, onToken }) {
        requests.push(messages)
        const r = answers(messages.at(-1).content, requests.length)
        if (r instanceof Error) throw r
        onToken(r)
      },
    },
  }
}
const row = (role, content) => ({ id: 'x', role, messages: [{ role, content }] })

test('partie ancienne plus longue que la fenêtre : résumée en plusieurs passes, sans rien perdre', async () => {
  const rows = Array.from({ length: 20 }, (_, i) => row(i % 2 ? 'assistant' : 'user', `[n${i}] ${'mot '.repeat(700)}`))
  const m = model((_text, n) => `- passe ${'abcdefghij'[n - 1]}`)
  const summary = await writeSummary(m, { rows, window: 8192 })
  assert.ok(m.requests.length > 1 && m.requests.length <= 8)
  assert.equal(summary, `- passe ${'abcdefghij'[m.requests.length - 1]}`)
  const all = m.requests.map((r) => r[1].content).join('\n')
  for (let i = 0; i < 20; i++) assert.ok(all.includes(`[n${i}]`), `message ${i}`)
  assert.ok(m.requests.every((r) => r[1].content.length / 3 < 8192 * 0.8))
  assert.ok(m.requests[1][1].content.includes('<previous-summary>\n- passe a\n</previous-summary>'))
})

test('demande de résumé refusée, elle aussi trop longue : reprise par parties plus courtes', async () => {
  const rows = Array.from({ length: 6 }, () => row('user', 'mot '.repeat(1200)))
  rows.push(row('user', '🦒'.repeat(9000)))
  const m = model((text) => (text.length > 14000 ? Object.assign(new Error('trop long'), { kind: 'context' }) : '- fait'))
  assert.equal(await writeSummary(m, { rows, window: 8192 }), '- fait')
  assert.ok(m.requests.every((r) => r[1].content.isWellFormed()), 'aucun émoji coupé en deux')
})

test('valeur inventée : le modèle réécrit une fois, la meilleure version est gardée', async () => {
  const rows = [row('user', 'Le devis est de 1250 euros et/ou un acompte.'), row('assistant', 'Noté.')]
  const fixed = model((_text, n) => (n === 1 ? '- Devis de 1450 euros' : '- Devis de 1250 euros, et/ou acompte'))
  assert.equal(await writeSummary(fixed, { rows, window: 32768 }), '- Devis de 1250 euros, et/ou acompte')
  assert.ok(fixed.requests[1].at(-1).content.includes('`1450`'))
  const worse = model((_text, n) => (n === 1 ? '- Devis de 1450 euros' : '- Devis de 1450 euros le 12 mai'))
  assert.equal(await writeSummary(worse, { rows, window: 32768 }), '- Devis de 1450 euros')
  const right = model(() => '- Devis de 1250 euros, tva/hors taxe')
  await writeSummary(right, { rows, window: 32768 })
  assert.equal(right.requests.length, 1)
})
