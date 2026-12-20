'use strict'

// Fondations de la transposition des outils de Claude Code : registre des tâches en
// arrière-plan (background.js), réveil (wake.js), sous-agents en arrière-plan et reprise
// (Agent run_in_background, SendMessage, ListAgents), outils différés (ToolSearch),
// EnterPlanMode, notifications livrées au modèle. Faux fournisseur scénarisé : aucun réseau.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-background-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb } = require('../utils/database')
const { defaults } = require('../models/setting')
const sessions = require('../models/codeSession')
const engine = require('../utils/code/engine')
const background = require('../utils/code/background')
const wake = require('../utils/code/wake')
const runtime = require('../utils/code/runtime')
const registry = require('../utils/code/tools')

const projects = []

after(() => {
  try { getDb().close() } catch { /* noop */ }
  for (const dir of [testDir, ...projects]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

// --- Outillage --------------------------------------------------------------------------

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

async function waitFor(pred, timeout = 10000) {
  const start = Date.now()
  while (Date.now() - start < timeout) {
    if (await pred()) return true
    await sleep(20)
  }
  return false
}

function project(files = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-background-proj-'))
  projects.push(dir)
  for (const [name, content] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true })
    fs.writeFileSync(path.join(dir, name), content)
  }
  return dir
}

function settingsWith(code = {}) {
  const s = defaults()
  s.code = { ...s.code, ...code }
  return s
}

/**
 * Faux fournisseur aiguillé : les appels d'un sous-agent (premier message user contenant
 * `marker`) suivent le scénario `sub`, les autres le scénario `main`. Une étape = { content, calls }
 * ou fonction ({ messages, tools, signal }) → étape (éventuellement asynchrone).
 */
function routedProvider({ main = [], sub = [], marker = 'SUBTASK' } = {}) {
  const calls = []
  const idx = { main: 0, sub: 0 }
  return {
    model: 'fake-model',
    baseUrl: 'http://fake.test/background',
    calls,
    async getContextLength() { return 65536 }, // 64k : voir code-engine.test.js (fakeProvider) — le prompt et les outils d'un petit modèle dépassent le seuil de compaction d'une fenêtre de 32k.
    async generateTitle() { return 'Titre' },
    async streamChat({ messages, tools = [], signal, onToken, onUsage }) {
      const firstUser = messages.find((m) => m.role === 'user')
      const text = typeof firstUser?.content === 'string' ? firstUser.content : JSON.stringify(firstUser?.content || '')
      const lane = text.includes(marker) ? 'sub' : 'main'
      calls.push({ lane, messages: JSON.parse(JSON.stringify(messages)), tools: tools.map((t) => t.function.name) })
      const script = lane === 'sub' ? sub : main
      const step = script[idx[lane]++]
      if (!step) throw new Error(`Scénario ${lane} épuisé`)
      const r = typeof step === 'function' ? await step({ messages, tools: tools.map((t) => t.function.name), signal }) : step
      if (r.content) onToken(r.content)
      onUsage?.({ promptTokens: 100, completionTokens: 10, totalTokens: 110 })
      return { toolCalls: (r.calls || []).map((c) => ({ id: '', name: c.name, arguments: JSON.stringify(c.args ?? {}) })) }
    },
  }
}

let seq = 0
async function runTurn({ sessionId, root, provider, text = 'Fais le travail.', code = {}, mode = 'default', interact = {}, kind = 'prompt', deps }) {
  if (!sessions.getSession(sessionId)) sessions.createSession({ id: sessionId, root, mode, providerId: 'fake', model: 'fake-model' })
  const events = []
  const userMessageId = `u${++seq}`
  const assistantMessageId = `a${seq}`
  const result = await engine.runTurn({
    sessionId, provider, settings: settingsWith(code),
    input: { userMessageId, assistantMessageId, text, display: text, kind, images: [] },
    emit: (e) => events.push(e), interact, deps,
  })
  return { result, events, userMessageId, assistantMessageId }
}

const toolResults = (call) => call.messages.filter((m) => m.role === 'tool')
const textOf = (content) => (Array.isArray(content) ? content.map((p) => p.text || '').join('\n') : String(content ?? ''))

// --- Registre des tâches en arrière-plan ---------------------------------------------------

test('registre : création, sortie, fin notifiée, arrêt par le modèle sans notification, recherche par nom', async () => {
  const reg = new background.SessionTasks('reg-1', { persistIds: false })
  const a = reg.create({ kind: 'shell', description: 'Serveur de dev', command: 'npm run dev', stop: () => true })
  assert.equal(a.id, 'shell_1')
  assert.equal(reg.create({ kind: 'shell', description: 'x' }).id, 'shell_2')
  const ag = reg.create({ kind: 'agent', name: 'Chercheur', description: 'Explorer le code' })
  assert.equal(ag.id, 'agent_1')
  assert.equal(reg.find('chercheur'), ag, 'recherche par nom insensible à la casse')
  assert.equal(reg.find('AGENT_1'), ag)

  reg.append(a.id, 'ligne 1\n')
  reg.append(a.id, 'ligne 2\n')
  assert.equal(fs.readFileSync(a.outputFile, 'utf8'), 'ligne 1\nligne 2\n')
  assert.ok(a.outputFile.startsWith(path.join(testDir, 'code-output')), 'fichier de sortie dans code-output (lisible par Read)')

  reg.finish(a.id, { status: 'failed', exitCode: 2 })
  const [note] = reg.drain()
  assert.equal(note.taskId, 'shell_1')
  assert.equal(note.status, 'failed')
  assert.match(note.summary, /^Background command "Serveur de dev" failed with exit code 2$/)
  const text = background.formatNote(note)
  assert.match(text, /^<task-notification>\n<task-id>shell_1<\/task-id>\n<task-type>shell<\/task-type>\n<status>failed<\/status>\n<summary>.+<\/summary>\n<output-file>.+task-shell_1\.log<\/output-file>\n<\/task-notification>$/)
  assert.equal(background.displayNotes([note]), 'Commande shell_1 en échec')

  // Arrêt demandé par le modèle (TaskStop) : il le sait, aucune notification.
  let stopped = false
  const b = reg.create({ kind: 'monitor', description: 'Journaux', stop: () => { stopped = true; return true } })
  assert.equal(reg.stop(b.id, { source: 'model' }), true)
  assert.equal(stopped, true)
  reg.finish(b.id, { status: 'killed' })
  assert.equal(reg.hasNotes(), false)
  // Arrêt par l'utilisateur : le modèle est prévenu.
  const c = reg.create({ kind: 'shell', description: 'c', stop: () => true })
  reg.stop(c.id, { source: 'user' })
  reg.finish(c.id, { status: 'killed' })
  assert.equal(reg.drain()[0].status, 'killed')
  assert.equal(reg.stop('inconnu'), false)

  // Événements successifs d'un moniteur non livrés : fusionnés.
  reg.notify({ taskId: 'monitor_9', kind: 'monitor', status: 'running', summary: '1 event', events: ['a'] })
  reg.notify({ taskId: 'monitor_9', kind: 'monitor', status: 'running', summary: '2 events', events: ['b'] })
  const merged = reg.drain()
  assert.equal(merged.length, 1)
  assert.deepEqual(merged[0].events, ['a', 'b'])
  assert.match(background.formatNote(merged[0]), /<events>\na\nb\n<\/events>/)

  // Reprise d'une tâche terminée (SendMessage) et vue publique.
  reg.finish(ag.id, { status: 'completed', result: 'Rapport' })
  reg.drain()
  assert.equal(reg.reopen(ag.id).status, 'running')
  const view = reg.list().find((t) => t.id === ag.id)
  assert.deepEqual(Object.keys(view).sort(), ['activity', 'command', 'description', 'exitCode', 'finishedAt', 'id', 'kind', 'name', 'outputFile', 'startedAt', 'status', 'steps'].sort())
})

test('registre : identifiants persistés dans l’état de la session, jamais réutilisés', () => {
  sessions.createSession({ id: 'reg-persist', root: project() })
  const first = new background.SessionTasks('reg-persist')
  assert.equal(first.nextId('shell'), 'shell_1')
  assert.equal(first.nextId('shell'), 'shell_2')
  assert.equal(first.nextId('agent'), 'agent_1')
  // Nouveau registre (redémarrage du serveur) : le compteur continue.
  const second = new background.SessionTasks('reg-persist')
  assert.equal(second.nextId('shell'), 'shell_3')
  assert.deepEqual(sessions.getSession('reg-persist').state.taskSeq, { shell: 3, agent: 1 })
})

test('état de session : fusion, suppression par null, fonction de mise à jour', () => {
  sessions.createSession({ id: 'state-1', root: project() })
  assert.deepEqual(sessions.getSession('state-1').state, {})
  assert.deepEqual(sessions.updateSessionState('state-1', { a: 1, b: [1, 2] }), { a: 1, b: [1, 2] })
  assert.deepEqual(sessions.updateSessionState('state-1', (s) => ({ a: s.a + 1, b: null })), { a: 2 })
  assert.deepEqual(sessions.getSession('state-1').state, { a: 2 })
  assert.equal(sessions.updateSessionState('inconnue', { a: 1 }), null)
})

// --- Réveil -------------------------------------------------------------------------------

test('réveil : notification d’une session libre → tour autonome ; réglage coupé → attente du prochain message', async () => {
  const started = []
  let allow = true
  wake.setStarter(async (sessionId, input) => {
    started.push({ sessionId, ...input })
    return { ok: true }
  }, { canWake: () => allow })
  try {
    const reg = background.forSession('wake-1')
    reg.notify({ taskId: 'shell_1', kind: 'shell', status: 'completed', summary: 'Background command "x" completed (exit code 0)' })
    assert.ok(await waitFor(() => started.length === 1))
    assert.equal(started[0].kind, 'notification')
    assert.match(started[0].text, /^<task-notification>\n<task-id>shell_1<\/task-id>/)
    assert.equal(started[0].display, 'Commande shell_1 terminée')
    assert.equal(reg.hasNotes(), false, 'notifications retirées pour le tour autonome')

    // Réveil interdit (réglage autoWake) : la notification reste en file.
    allow = false
    reg.notify({ taskId: 'shell_2', kind: 'shell', status: 'completed', summary: 's' })
    await sleep(700)
    assert.equal(started.length, 1)
    assert.equal(reg.hasNotes(), true)

    // Demande planifiée : même file, clé dédoublonnée.
    allow = true
    reg.drain()
    wake.enqueuePrompt('wake-2', { text: 'Vérifie le déploiement', display: '⏰ Vérifie', key: 'cron:abc' })
    wake.enqueuePrompt('wake-2', { text: 'Vérifie le déploiement (2)', display: '⏰ Vérifie', key: 'cron:abc' })
    assert.equal(wake.pendingPrompts('wake-2').length, 1)
    assert.ok(await waitFor(() => started.length === 2))
    assert.deepEqual({ kind: started[1].kind, text: started[1].text }, { kind: 'scheduled', text: 'Vérifie le déploiement (2)' })

    // Session occupée : le démarreur répond « busy » → la demande est remise en tête.
    wake.setStarter(async () => ({ ok: false, busy: true }), { canWake: () => true })
    wake.enqueuePrompt('wake-3', { text: 'p', key: 'k' })
    await sleep(700)
    assert.equal(wake.pendingPrompts('wake-3').length, 1)
    assert.equal(wake.cancelPrompts('wake-3'), 1)
  } finally {
    wake.setStarter(null)
    wake.forget('wake-1')
    wake.forget('wake-2')
    wake.forget('wake-3')
    background.dispose('wake-1')
  }
})

test('réveil : garde-fou contre les réveils en rafale (notice, puis attente)', async () => {
  let count = 0
  const notices = []
  const sid = 'wake-burst'
  const unsubscribe = []
  wake.setStarter(async () => { count++; return { ok: true } }, { canWake: () => true })
  const originalEmit = runtime.emit
  runtime.emit = (id, event) => { if (id === sid && event.type === 'notice') notices.push(event.text); return originalEmit(id, event) }
  try {
    for (let i = 0; i < wake.MAX_WAKES + 3; i++) {
      wake.enqueuePrompt(sid, { text: `p${i}`, key: `k${i}` })
      await wake.tryWake(sid)
    }
    assert.equal(count, wake.MAX_WAKES)
    assert.equal(notices.length, 1)
    assert.match(notices[0], /Réveils automatiques suspendus/)
  } finally {
    runtime.emit = originalEmit
    for (const u of unsubscribe) u()
    wake.setStarter(null)
    wake.forget(sid)
  }
})

// --- Sous-agents en arrière-plan, notifications, reprise ------------------------------------

test('Agent en arrière-plan : retour immédiat, rapport en notification jointe au tour suivant', async () => {
  const root = project()
  let release
  const gate = new Promise((r) => { release = r })
  const provider = routedProvider({
    main: [
      { content: 'Je lance une recherche.', calls: [{ name: 'Agent', args: { description: 'Chercher X', prompt: 'SUBTASK : trouve X.', run_in_background: true, name: 'chercheur' } }] },
      { content: 'Recherche lancée en arrière-plan.' },
      // Tour suivant : la notification est jointe au message de l'utilisateur.
      { content: 'Le rapport dit : X est dans a.js.' },
    ],
    sub: [async () => { await gate; return { content: 'RAPPORT-BG : X est dans a.js.' } }],
  })
  const sid = 'bg-agent'
  const first = await runTurn({ sessionId: sid, root, provider, text: 'Cherche X.' })
  assert.equal(first.result.status, 'completed', first.result.error)
  const launch = toolResults(provider.calls.find((c) => c.lane === 'main' && toolResults(c).length))[0].content
  assert.match(launch, /^Async agent launched successfully\.\nagentId: agent_1 \(name: chercheur\)/)
  const end = first.events.find((e) => e.type === 'tool_end' && e.status === 'success')
  assert.equal(end.display.background, true)
  assert.equal(end.display.agentId, 'agent_1')

  const reg = background.forSession(sid)
  const entry = reg.get('agent_1')
  assert.equal(entry.kind, 'agent')
  assert.equal(entry.status, 'running', 'l’agent tourne après la fin du tour')
  assert.deepEqual(engine.listAgentRecords(sid).map((a) => [a.id, a.name, a.status, a.background]), [['agent_1', 'chercheur', 'running', true]])

  release()
  assert.ok(await waitFor(() => reg.get('agent_1').status === 'completed'))
  assert.ok(reg.hasNotes())
  assert.match(fs.readFileSync(entry.outputFile, 'utf8'), /general-purpose agent started: Chercher X[\s\S]*RAPPORT-BG/)

  const second = await runTurn({ sessionId: sid, root, provider, text: 'Alors ?' })
  assert.equal(second.result.status, 'completed', second.result.error)
  const call = provider.calls.filter((c) => c.lane === 'main').at(-1)
  const lastUser = textOf([...call.messages].reverse().find((m) => m.role === 'user').content)
  assert.match(lastUser, /^Alors \?/)
  assert.match(lastUser, /<task-notification>\n<task-id>agent_1<\/task-id>\n<task-type>agent<\/task-type>\n<status>completed<\/status>\n<summary>Agent "chercheur" completed<\/summary>\n<result>\nRAPPORT-BG : X est dans a\.js\.\n<\/result>/)
  assert.equal(reg.hasNotes(), false)
})

test('Agent en arrière-plan : une demande d’autorisation est refusée (personne ne peut répondre)', async () => {
  const root = project()
  const provider = routedProvider({
    main: [
      { calls: [{ name: 'Agent', args: { prompt: 'SUBTASK : écris un fichier.', run_in_background: true } }] },
      { content: 'Lancé.' },
    ],
    sub: [
      { calls: [{ name: 'Write', args: { file_path: path.join(root, 'out.txt'), content: 'x' } }] },
      { content: 'Impossible d’écrire.' },
    ],
  })
  const sid = 'bg-deny'
  const r = await runTurn({ sessionId: sid, root, provider, interact: { permission: () => { throw new Error('ne doit pas être appelé') } } })
  assert.equal(r.result.status, 'completed', r.result.error)
  const reg = background.forSession(sid)
  assert.ok(await waitFor(() => reg.get('agent_1')?.status === 'completed'))
  const subCall = provider.calls.filter((c) => c.lane === 'sub')[1]
  assert.match(toolResults(subCall)[0].content, /^Permission to use Write has been denied\. This agent runs in the background and cannot ask the user for permission/)
  assert.ok(!fs.existsSync(path.join(root, 'out.txt')))
})

test('Agent en arrière-plan, mode Auto : ses appels sont jugés par le classifieur ; sans verdict, refus (n° 43)', async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const outside = project()
  const judged = []
  const verdicts = ['{"decision":"allow","reason":"Demandé par l’utilisateur."}', '{"decision":"block","reason":"Hors de la demande."}', 'Je ne sais pas.']
  const judge = {
    model: 'juge',
    async streamChat({ messages, onToken }) {
      judged.push(messages)
      onToken(verdicts.shift() || 'rien')
      return { toolCalls: [] }
    },
  }
  const provider = routedProvider({
    main: [
      { calls: [{ name: 'Agent', args: { prompt: 'SUBTASK : écris a.txt, b.txt et c.txt dans le dossier d’à côté.', run_in_background: true } }] },
      { content: 'Lancé.' },
    ],
    sub: [
      { calls: [{ name: 'Write', args: { file_path: path.join(outside, 'a.txt'), content: 'a' } }] },
      { calls: [{ name: 'Write', args: { file_path: path.join(outside, 'b.txt'), content: 'b' } }] },
      { calls: [{ name: 'Write', args: { file_path: path.join(outside, 'c.txt'), content: 'c' } }] },
      { content: 'Fini.' },
    ],
  })
  const sid = 'bg-auto'
  const r = await runTurn({
    sessionId: sid, root, provider, mode: 'acceptEdits',
    text: 'Écris a.txt à côté du projet, avec un assistant.',
    code: { autoModeModel: { providerId: 'ollama', model: 'juge' } },
    deps: { providerFactory: () => judge },
    interact: { permission: () => { throw new Error('ne doit pas être appelé') } },
  })
  assert.equal(r.result.status, 'completed', r.result.error)
  const reg = background.forSession(sid)
  assert.ok(await waitFor(() => reg.get('agent_1')?.status === 'completed'))
  // Autorisé → écrit ; bloqué → raison donnée à l'agent ; sans verdict → refus (personne à qui demander).
  assert.equal(fs.readFileSync(path.join(outside, 'a.txt'), 'utf8'), 'a')
  assert.ok(!fs.existsSync(path.join(outside, 'b.txt')))
  assert.ok(!fs.existsSync(path.join(outside, 'c.txt')))
  const last = provider.calls.filter((c) => c.lane === 'sub').at(-1)
  const results = toolResults(last).map((m) => m.content)
  assert.match(results[1], /^Permission to use Write has been denied by the auto mode reviewer\. Reason: Hors de la demande\./)
  assert.match(results[2], /^Permission to use Write has been denied\. This agent runs in the background and cannot ask the user for permission/)
  // Le classifieur voit la demande de l'utilisateur et, à part, la tâche écrite par l'agent principal.
  assert.equal(judged.length, 3)
  const shown = judged[0][1].content
  assert.match(shown, /User requests \(oldest first; the last one is the current request\):\n- Écris a\.txt à côté du projet, avec un assistant\./)
  assert.match(shown, /Task the main agent gave to this sub-agent \(general-purpose\) \(written by the agent, not by the user\):\n- SUBTASK : écris a\.txt, b\.txt et c\.txt dans le dossier d’à côté\./)
  assert.doesNotMatch(shown, /system-reminder/)
  assert.match(shown, /Recent actions of the sub-agent/)
})

test('appels Agent d’une même réponse : lancés ensemble ; leurs demandes d’autorisation, une à la fois (n° 45)', async () => {
  const root = project()
  const outside = project()
  const started = { A: false, B: false }
  let showing = 0
  let most = 0
  const asked = []
  // Chaque sous-agent attend que l'autre ait commencé : lancés l'un après l'autre, ils échoueraient.
  const step = (me, other) => async () => {
    started[me] = true
    if (!(await waitFor(() => started[other], 5000))) throw new Error(`${me} lancé seul : appels exécutés l’un après l’autre`)
    return { calls: [{ name: 'Write', args: { file_path: path.join(outside, `${me}.txt`), content: me } }] }
  }
  const provider = routedProvider({ main: [], sub: [] })
  const scripts = {
    main: [
      { calls: [{ name: 'Agent', args: { description: 'Agent A', prompt: 'TACHE-A : écris A.txt' } }, { name: 'Agent', args: { description: 'Agent B', prompt: 'TACHE-B : écris B.txt' } }] },
      { content: 'Les deux ont fini.' },
    ],
    A: [step('A', 'B'), { content: 'Rapport A' }],
    B: [step('B', 'A'), { content: 'Rapport B' }],
  }
  const idx = { main: 0, A: 0, B: 0 }
  provider.streamChat = async ({ messages, tools = [], signal, onToken, onUsage }) => {
    const first = messages.find((m) => m.role === 'user')
    const text = typeof first?.content === 'string' ? first.content : JSON.stringify(first?.content || '')
    const lane = text.includes('TACHE-A') ? 'A' : text.includes('TACHE-B') ? 'B' : 'main'
    provider.calls.push({ lane, messages: JSON.parse(JSON.stringify(messages)), tools: tools.map((t) => t.function.name) })
    const st = scripts[lane][idx[lane]++]
    if (!st) throw new Error(`Scénario ${lane} épuisé`)
    const r = typeof st === 'function' ? await st({ messages, signal }) : st
    if (r.content) onToken(r.content)
    onUsage?.({ promptTokens: 100, completionTokens: 10, totalTokens: 110 })
    return { toolCalls: (r.calls || []).map((c) => ({ id: '', name: c.name, arguments: JSON.stringify(c.args ?? {}) })) }
  }
  const r = await runTurn({
    sessionId: 'parallel-agents', root, provider,
    interact: {
      permission: async (req) => {
        asked.push(req)
        showing++
        most = Math.max(most, showing)
        await sleep(80)
        showing--
        return { decision: 'allow' }
      },
    },
  })
  assert.equal(r.result.status, 'completed', r.result.error)
  assert.equal(asked.length, 2)
  assert.equal(most, 1, 'une seule demande affichée à la fois')
  assert.equal(fs.readFileSync(path.join(outside, 'A.txt'), 'utf8'), 'A')
  assert.equal(fs.readFileSync(path.join(outside, 'B.txt'), 'utf8'), 'B')
  // Résultats rendus au modèle dans l'ordre des appels.
  const final = provider.calls.filter((c) => c.lane === 'main').at(-1)
  const reports = toolResults(final).map((m) => m.content)
  assert.match(reports[0], /Rapport A/)
  assert.match(reports[1], /Rapport B/)
})

test('notification reçue pendant un tour : gardée dans la transcription, à sa place, et dans le rapport (n° 47)', async () => {
  const root = project({ 'a.txt': 'contenu' })
  const sid = 'bg-midturn'
  const reg = background.forSession(sid)
  const provider = routedProvider({
    main: [
      () => {
        // Une commande en arrière-plan se termine pendant que le modèle travaille.
        reg.notify({ taskId: 'shell_9', kind: 'shell', status: 'completed', summary: 'Background command "npm run build" completed (exit code 0)' })
        return { calls: [{ name: 'Read', args: { file_path: path.join(root, 'a.txt') } }] }
      },
      { content: 'Le build est fini.' },
    ],
  })
  const r = await runTurn({ sessionId: sid, root, provider, text: 'Cherche X.' })
  assert.equal(r.result.status, 'completed', r.result.error)
  // Le modèle a reçu la notification avec le résultat de Read.
  const final = provider.calls.filter((c) => c.lane === 'main').at(-1)
  assert.match(toolResults(final).at(-1).content, /<task-notification>\n<task-id>shell_9<\/task-id>/)
  // Transcription : message assistant, notification, suite du tour dans un nouveau message.
  const rows = sessions.listMessages(sid).map((m) => `${m.role}/${m.kind}`)
  const at = rows.indexOf('system/notification')
  assert.ok(at > 0, rows.join(', '))
  assert.equal(rows[at - 1], 'assistant/turn')
  assert.equal(rows[at + 1], 'assistant/turn')
  const row = sessions.listMessages(sid)[at]
  assert.equal(row.content, 'Tâche en arrière-plan : Commande shell_9 terminée')
  // Historique rejoué : la notification n'y est qu'une fois (dans le résultat de Read).
  const replay = JSON.stringify(sessions.buildModelHistory(sid))
  assert.equal(replay.split('<task-id>shell_9</task-id>').length - 1, 1)
  assert.match(require('../utils/code/orchestrator').transcript(sid, { detail: 'brief' }), /\[background notification\] Commande shell_9 terminée/)
})

test('Agent en arrière-plan arrêté (TaskStop) : statut killed, pas de notification', async () => {
  const root = project()
  const provider = routedProvider({
    main: [
      { calls: [{ name: 'Agent', args: { prompt: 'SUBTASK : attends.', run_in_background: true } }] },
      { content: 'Lancé.' },
    ],
    sub: [({ signal }) => new Promise((_, reject) => signal.addEventListener('abort', () => reject(Object.assign(new Error('aborted'), { name: 'AbortError' })), { once: true }))],
  })
  const sid = 'bg-stop'
  await runTurn({ sessionId: sid, root, provider })
  const reg = background.forSession(sid)
  assert.ok(await waitFor(() => provider.calls.some((c) => c.lane === 'sub')))
  assert.equal(reg.stop('agent_1', { source: 'model' }), true)
  assert.ok(await waitFor(() => reg.get('agent_1').status === 'killed'))
  assert.equal(reg.hasNotes(), false)
  assert.equal(engine.listAgentRecords(sid)[0].status, 'killed')
})

test('SendMessage : un agent terminé reprend avec tout son contexte ; ListAgents', async () => {
  const root = project()
  const provider = routedProvider({
    main: [
      { calls: [{ name: 'Agent', args: { description: 'Analyse', prompt: 'SUBTASK : analyse le module.' } }] },
      { content: 'Analyse faite.' },
      { calls: [{ name: 'SendMessage', args: { to: 'agent_1', message: 'Et les tests ?', summary: 'Question sur les tests' } }] },
      { calls: [{ name: 'ListAgents', args: {} }] },
      { content: 'Fini.' },
    ],
    sub: [
      { content: 'R1 : module analysé.' },
      ({ messages }) => {
        // Reprise : l'historique du sous-agent contient sa tâche, son premier rapport et le message.
        const roles = messages.map((m) => m.role)
        assert.deepEqual(roles, ['system', 'user', 'assistant', 'user'])
        assert.equal(messages[2].content, 'R1 : module analysé.')
        assert.equal(messages[3].content, 'Et les tests ?')
        return { content: 'R2 : trois tests manquent.' }
      },
    ],
  })
  const sid = 'send-msg'
  const first = await runTurn({ sessionId: sid, root, provider, text: 'Analyse.' })
  assert.equal(first.result.status, 'completed', first.result.error)
  const second = await runTurn({ sessionId: sid, root, provider, text: 'Demande-lui pour les tests.' })
  assert.equal(second.result.status, 'completed', second.result.error)
  const mainCalls = provider.calls.filter((c) => c.lane === 'main')
  assert.equal(toolResults(mainCalls[3]).at(-1).content, "R2 : trois tests manquent.\n\nagentId: agent_1 (use SendMessage with to: 'agent_1' to continue this agent)")
  const listed = toolResults(mainCalls[4]).at(-1).content
  assert.match(listed, /^Subagents of this session \(most recent first\):\n- agent_1 \[completed\] general-purpose: Analyse$/)
  // SendMessage est différé : chargé seulement si la fenêtre l'exige ; ici, appel direct accepté.
  const ends = second.events.filter((e) => e.type === 'tool_end')
  assert.equal(ends[0].display.agentId, 'agent_1')
  assert.equal(ends[0].display.summary, 'Question sur les tests')
  await assert.rejects(
    engine.runSubagent({ sessionId: sid, provider: routedProvider({}), settings: settingsWith(), prompt: 'SUBTASK', subagentType: 'inconnu' }),
    /Unknown subagent_type "inconnu"/,
  )
})

// --- Échanges entre agents (n° 50) -------------------------------------------------------------

test('fil d’un sous-agent au premier plan : consigne, texte, appels, rapport ; relu depuis le disque', async () => {
  const threads = require('../utils/code/agentThreads')
  const root = project({ 'a.txt': 'contenu A' })
  const provider = routedProvider({
    main: [
      { calls: [{ name: 'Agent', args: { description: 'Lire a.txt', prompt: 'SUBTASK : lis a.txt et résume-le.' } }] },
      { content: 'Le sous-agent a lu a.txt.' },
    ],
    sub: [
      { content: 'Je lis le fichier.', calls: [{ name: 'Read', args: { file_path: path.join(root, 'a.txt') } }] },
      { content: 'Rapport : a.txt contient « contenu A ».' },
    ],
  })
  const sid = 'thread-fg'
  const r = await runTurn({ sessionId: sid, root, provider, text: 'Fais lire a.txt.' })
  assert.equal(r.result.status, 'completed', r.result.error)
  const t = threads.get(sid, 'agent_1')
  assert.equal(t.status, 'completed')
  assert.equal(t.description, 'Lire a.txt')
  assert.equal(t.subagentType, 'general-purpose')
  assert.deepEqual(t.entries.map((e) => e.kind), ['task', 'text', 'tool', 'report'])
  assert.deepEqual([t.entries[0].from, t.entries[0].text], ['main', 'SUBTASK : lis a.txt et résume-le.'], 'la consigne telle que l’agent principal l’a écrite')
  assert.equal(t.entries[1].text, 'Je lis le fichier.')
  assert.equal(t.entries[2].name, 'Read')
  assert.equal(t.entries[2].status, 'success')
  assert.match(t.entries[2].output, /contenu A/)
  assert.equal(t.entries[3].text, 'Rapport : a.txt contient « contenu A ».')
  // Enregistré : relu après l'oubli du cache (redémarrage du serveur).
  threads.resetCache()
  assert.deepEqual(threads.get(sid, 'agent_1').entries.map((e) => e.kind), ['task', 'text', 'tool', 'report'])
  assert.deepEqual(threads.list(sid).map((a) => [a.id, a.status, a.entries]), [['agent_1', 'completed', 4]])
  // Session supprimée : fils effacés.
  threads.forget(sid)
  assert.equal(threads.get(sid, 'agent_1'), null)
})

test('fil d’un sous-agent en arrière-plan repris par SendMessage : messages et rapports dans l’ordre', async () => {
  const threads = require('../utils/code/agentThreads')
  const root = project()
  const provider = routedProvider({
    main: [
      { calls: [{ name: 'Agent', args: { description: 'Analyse', prompt: 'SUBTASK : analyse le module.', run_in_background: true, name: 'analyste' } }] },
      { content: 'Lancé.' },
      { calls: [{ name: 'SendMessage', args: { to: 'analyste', message: 'Et les tests ?' } }] },
      { content: 'Relancé.' },
    ],
    sub: [
      { content: 'R1 : module analysé.' },
      { content: 'R2 : trois tests manquent.' },
    ],
  })
  const sid = 'thread-bg'
  await runTurn({ sessionId: sid, root, provider, text: 'Analyse en arrière-plan.' })
  const reg = background.forSession(sid)
  assert.ok(await waitFor(() => reg.get('agent_1')?.status === 'completed'))
  reg.drain()
  await runTurn({ sessionId: sid, root, provider, text: 'Demande-lui pour les tests.' })
  assert.ok(await waitFor(() => threads.get(sid, 'agent_1')?.status === 'completed' && threads.get(sid, 'agent_1').entries.length === 4))
  const t = threads.get(sid, 'agent_1')
  assert.equal(t.name, 'analyste')
  assert.equal(t.background, true)
  assert.deepEqual(t.entries.map((e) => [e.kind, e.from, e.text]), [
    ['task', 'main', 'SUBTASK : analyse le module.'],
    ['report', 'agent', 'R1 : module analysé.'],
    ['message', 'main', 'Et les tests ?'],
    ['report', 'agent', 'R2 : trois tests manquent.'],
  ])
  assert.equal(t.entries[1].via, 'notification')
  assert.equal(t.entries[2].resumed, true)
})

// --- Outils différés (ToolSearch) ------------------------------------------------------------

function fakeTool(name, { deferred = false } = {}) {
  return {
    name,
    label: name,
    kind: 'meta',
    readOnly: true,
    deferred,
    searchHint: name === 'CronLike' ? 'schedule recurring prompt' : '',
    description: `${name} does something useful. Second sentence.`,
    inputSchema: { type: 'object', properties: { value: { type: 'string' } }, additionalProperties: false },
    async execute(input) { return { output: `${name} ran with ${input.value ?? '(none)'}` } },
  }
}

test('ToolSearch : outils différés absents des définitions, listés par nom, chargés pour la session', async () => {
  const modules = [[fakeTool('Core'), fakeTool('CronLike', { deferred: true }), fakeTool('Rare', { deferred: true })]]
  const off = registry.buildToolset({ modules, toolSearch: 'never' })
  assert.deepEqual(off.definitions.map((d) => d.function.name), ['Core', 'CronLike', 'Rare'])
  assert.equal(off.toolSearch, false)
  const on = registry.buildToolset({ modules, toolSearch: 'always' })
  assert.deepEqual(on.definitions.map((d) => d.function.name), ['Core', 'ToolSearch'])
  assert.deepEqual(on.deferred, ['CronLike', 'Rare'])
  assert.match(on.byName.ToolSearch.description, /Deferred tools available:\n- CronLike: schedule recurring prompt\n- Rare: Rare does something useful\./)
  assert.ok(on.byName.Rare, 'un outil différé reste exécutable')
  // 'auto' : différés seulement s'ils pèsent plus de 10 % de la fenêtre.
  assert.equal(registry.buildToolset({ modules, toolSearch: 'auto', contextLength: 1_000_000 }).toolSearch, false)
  assert.equal(registry.buildToolset({ modules, toolSearch: 'auto', contextLength: 500 }).toolSearch, true)
  // Recherche par mots-clés et « select: ».
  assert.deepEqual(registry.searchTools(on.tools, 'select:rare,CronLike').map((t) => t.name), ['Rare', 'CronLike'])
  assert.deepEqual(registry.searchTools(on.tools, 'recurring schedule').map((t) => t.name)[0], 'CronLike')

  const root = project()
  const sid = 'toolsearch'
  const provider = routedProvider({
    main: [
      ({ tools }) => {
        assert.deepEqual(tools, ['Core', 'ToolSearch'])
        return { calls: [{ name: 'ToolSearch', args: { query: 'select:Rare' } }] }
      },
      ({ tools, messages }) => {
        assert.deepEqual(tools, ['Core', 'Rare', 'ToolSearch'], 'Rare chargé dès l’appel suivant')
        const out = messages.filter((m) => m.role === 'tool').at(-1).content
        assert.match(out, /^<functions>\n<function>\{"description":"Rare does something useful\. Second sentence\.","name":"Rare","parameters":/)
        assert.match(out, /Loaded: Rare\. Call them directly/)
        return { calls: [{ name: 'Rare', args: { value: 'v' } }] }
      },
      { content: 'ok' },
      // Tour suivant : Rare reste chargé.
      ({ tools }) => { assert.deepEqual(tools, ['Core', 'Rare', 'ToolSearch']); return { content: 'encore' } },
    ],
  })
  const r1 = await runTurn({ sessionId: sid, root, provider, code: { toolSearch: 'always' }, deps: { toolModules: modules } })
  assert.equal(r1.result.status, 'completed', r1.result.error)
  assert.deepEqual(sessions.getSession(sid).state.loadedTools, ['Rare'])
  const r2 = await runTurn({ sessionId: sid, root, provider, code: { toolSearch: 'always' }, deps: { toolModules: modules } })
  assert.equal(r2.result.status, 'completed', r2.result.error)
})

// --- EnterPlanMode, renommages ----------------------------------------------------------------

test('EnterPlanMode : passe la session en mode plan, rappel du mode plan joint au résultat', async () => {
  const root = project()
  const provider = routedProvider({
    main: [
      { calls: [{ name: 'EnterPlanMode', args: {} }] },
      ({ messages }) => {
        const out = textOf(messages.filter((m) => m.role === 'tool').at(-1).content)
        assert.match(out, /^Entered plan mode\./)
        assert.match(out, /Plan mode is active/)
        return { calls: [{ name: 'EnterPlanMode', args: {} }] }
      },
      ({ messages }) => {
        assert.match(textOf(messages.filter((m) => m.role === 'tool').at(-1).content), /^You are already in plan mode/)
        return { content: 'Je prépare le plan.' }
      },
    ],
  })
  const sid = 'enter-plan'
  const r = await runTurn({ sessionId: sid, root, provider })
  assert.equal(r.result.status, 'completed', r.result.error)
  assert.equal(sessions.getSession(sid).mode, 'plan')
  assert.ok(r.events.some((e) => e.type === 'mode' && e.mode === 'plan'))
})

test('noms anciens acceptés : Task → Agent, BashOutput → TaskOutput, KillShell → TaskStop', () => {
  const toolset = registry.buildToolset({ shellInfo: { bash: 'bash', powershell: null } })
  assert.equal(registry.resolveTool(toolset, 'Task').name, 'Agent')
  assert.equal(registry.resolveTool(toolset, 'BashOutput').name, 'TaskOutput')
  assert.equal(registry.resolveTool(toolset, 'KillShell').name, 'TaskStop')
  assert.equal(registry.resolveTool(toolset, 'kill_bash').name, 'TaskStop')
  assert.equal(registry.canonicalName('Task'), 'Agent')
  const sub = registry.buildToolset({ shellInfo: { bash: 'bash' }, isSubagent: true, allowedTools: ['Task', 'BashOutput', 'Read'] })
  assert.deepEqual(sub.tools.map((t) => t.name), ['TaskOutput', 'Read'], 'un sous-agent n’a jamais Agent ; anciens noms traduits')
  const meta = toolset.byName.Agent
  assert.deepEqual(Object.keys(meta.inputSchema.properties), ['description', 'prompt', 'subagent_type', 'run_in_background', 'name', 'isolation'])
})

test('tour autonome (notification) : message user de kind notification, sans hook UserPromptSubmit', async () => {
  const root = project()
  const provider = routedProvider({ main: [{ content: 'Je regarde le résultat.' }] })
  const sid = 'autonomous'
  let hookRuns = 0
  const r = await runTurn({
    sessionId: sid, root, provider, kind: 'notification',
    text: '<task-notification>\n<task-id>shell_1</task-id>\n<status>completed</status>\n<summary>done</summary>\n</task-notification>',
    deps: { hooks: { runHooks: async () => { hookRuns++; return {} } } },
    code: { hooks: { UserPromptSubmit: [{ hooks: [{ type: 'command', command: 'echo x' }] }] } },
  })
  assert.equal(r.result.status, 'completed', r.result.error)
  assert.equal(hookRuns, 0, 'pas de hook UserPromptSubmit pour un tour autonome')
  const user = sessions.listMessages(sid).find((m) => m.role === 'user')
  assert.equal(user.kind, 'notification')
  assert.match(textOf(provider.calls[0].messages.at(-1).content), /^<task-notification>/)
})

test('réglages : en-têtes et variables secrets des serveurs MCP masqués, gardés quand le masque revient', () => {
  const settings = require('../models/setting')
  const code = settings.loadSettings().code
  settings.saveSettings({ code: { ...code, mcpServers: [
    { name: 'gh', type: 'http', url: 'https://mcp.example.test/mcp', headers: { Authorization: 'Bearer abcdefghijkl1234', Accept: 'application/json' }, enabled: true },
    { name: 'db', type: 'stdio', command: 'node', args: ['s.js'], env: { DB_PASSWORD: 'p', MODE: 'dev' }, enabled: true },
  ] } })
  const masked = settings.maskSettings(settings.loadSettings())
  assert.deepEqual(masked.code.mcpServers[0].headers, { Authorization: '••••1234', Accept: 'application/json' })
  assert.deepEqual(masked.code.mcpServers[1].env, { DB_PASSWORD: '••••', MODE: 'dev' })
  // Le client renvoie les masques tels quels : les valeurs enregistrées sont gardées.
  settings.saveSettings({ code: masked.code })
  const stored = settings.loadSettings().code.mcpServers
  assert.equal(stored[0].headers.Authorization, 'Bearer abcdefghijkl1234')
  assert.equal(stored[1].env.DB_PASSWORD, 'p')
  // Nouvelle valeur : remplacée.
  settings.saveSettings({ code: { ...masked.code, mcpServers: [{ ...masked.code.mcpServers[0], headers: { Authorization: 'Bearer neuf' } }] } })
  assert.deepEqual(settings.loadSettings().code.mcpServers.map((s) => s.headers?.Authorization), ['Bearer neuf'])
  settings.saveSettings({ code: { ...code, mcpServers: [] } })
})
