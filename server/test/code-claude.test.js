'use strict'

// Moteur « Claude Code · abonnement » (utils/code/claudeCode) piloté contre un faux
// binaire (fixtures/fake-claude.js) qui parle le même protocole que `claude -p` en flux
// JSON : on vérifie ce que Claude Code reçoit (arguments, environnement, réponses de
// contrôle), ce que l'interface reçoit (événements) et ce qui est persisté.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-claude-'))
process.env.HECTOR_DATA_DIR = testDir
process.env.ANTHROPIC_API_KEY = 'sk-ant-test-ne-doit-pas-fuiter'
const { getDb } = require('../utils/database')
const sessions = require('../models/codeSession')
const modeBus = require('../utils/code/modeBus')
const { runClaudeCodeTurn, resumePointBefore, modelArg } = require('../utils/code/claudeCode/engine')
const { codeDefaults } = require('../utils/code/settings')

const FAKE = path.join(__dirname, 'fixtures', 'fake-claude.js')
const projects = []

after(() => {
  delete process.env.ANTHROPIC_API_KEY
  try { getDb().close() } catch { /* noop */ }
  for (const dir of [testDir, ...projects]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

function project() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-cc-project-'))
  projects.push(dir)
  fs.writeFileSync(path.join(dir, 'a.txt'), 'alpha\n')
  return dir
}

function newSession(extra = {}) {
  const root = project()
  return sessions.createSession({ root, cwd: root, engine: 'claude-code', ...extra })
}

function store(code = {}) {
  const state = { code: { ...codeDefaults(), ...code } }
  return {
    state,
    loadSettings: () => state,
    saveSettings: (patch) => { if (patch.code) state.code = { ...state.code, ...patch.code } },
  }
}

let logCount = 0
async function turn(session, text, { interact = {}, signal, images, onEvent, settingsStore = store() } = {}) {
  const logFile = path.join(testDir, `fake-${++logCount}.json`)
  const events = []
  const result = await runClaudeCodeTurn({
    sessionId: session.id,
    settings: settingsStore.loadSettings(),
    input: { text, images },
    signal,
    emit: (e) => { events.push(e); onEvent?.(e) },
    interact,
    deps: { command: { file: process.execPath, args: [FAKE] }, env: { FAKE_CLAUDE_LOG: logFile }, settingsStore },
  })
  const log = JSON.parse(fs.readFileSync(logFile, 'utf8'))
  const messages = sessions.listMessages(session.id)
  return { result, events, log, messages, assistant: messages.filter((m) => m.role === 'assistant').pop() }
}

const tokens = (events) => events.filter((e) => e.type === 'token').map((e) => e.text).join('')
const blockOf = (msg, id) => {
  const walk = (list) => {
    for (const b of list || []) {
      if (b?.id === id) return b
      const hit = walk(b?.children)
      if (hit) return hit
    }
    return null
  }
  return walk(msg?.blocks)
}
const arg = (log, name) => {
  const i = log.argv.indexOf(name)
  return i >= 0 ? log.argv[i + 1] : undefined
}

test('tour texte : protocole du SDK, environnement nettoyé, flux, usage et persistance', async () => {
  const session = newSession()
  const { result, events, log, messages, assistant } = await turn(session, 'Bonjour')
  assert.equal(result.status, 'completed')
  // Arguments : mode headless en flux JSON, permissions par le protocole stdio.
  for (const a of ['-p', '--verbose', '--include-partial-messages']) assert.ok(log.argv.includes(a), a)
  assert.equal(arg(log, '--input-format'), 'stream-json')
  assert.equal(arg(log, '--output-format'), 'stream-json')
  assert.equal(arg(log, '--permission-prompt-tool'), 'stdio')
  assert.equal(arg(log, '--permission-mode'), 'default')
  assert.ok(!log.argv.includes('--resume'))
  assert.ok(!log.argv.includes('--model'), 'modèle du compte par défaut')
  // Jamais la clé d'API de l'environnement (sinon facturation API au lieu de l'abonnement).
  assert.equal(log.env.ANTHROPIC_API_KEY, null)
  assert.match(log.env.NO_PROXY, /127\.0\.0\.1/)
  // Fichier de réglages du tour : hook HTTP de sauvegarde, supprimé après le tour.
  const hook = log.settings.hooks.PreToolUse[0]
  assert.equal(hook.matcher, 'Edit|Write|MultiEdit|NotebookEdit')
  assert.equal(hook.hooks[0].type, 'http')
  assert.match(hook.hooks[0].url, /^http:\/\/127\.0\.0\.1:\d+\/hook$/)
  assert.ok(hook.hooks[0].headers['X-Hector-Token'])
  assert.equal(fs.existsSync(arg(log, '--settings')), false)
  // Entrée : initialisation du protocole de contrôle, puis le message utilisateur.
  assert.equal(log.received[0].type, 'control_request')
  assert.equal(log.received[0].request.subtype, 'initialize')
  assert.equal(log.received[1].type, 'user')
  assert.deepEqual(log.received[1].message.content, [{ type: 'text', text: 'Bonjour' }])
  assert.equal(log.stdinEnded, true, 'entrée fermée après le résultat')
  // Événements et persistance.
  assert.equal(events[0].type, 'turn_start')
  assert.equal(tokens(events), 'Bonjour depuis le faux Claude Code.')
  const usage = events.find((e) => e.type === 'usage')
  assert.deepEqual([usage.promptTokens, usage.completionTokens, usage.contextLength], [42, 7, 400000])
  assert.equal(messages.length, 2)
  assert.equal(assistant.content, 'Bonjour depuis le faux Claude Code.')
  const current = sessions.getSession(session.id)
  assert.match(current.externalSessionId, /^fake-/)
  assert.equal(assistant.externalId, `${current.externalSessionId}:uuid-msg_1`)
})

test('reprise de session, modèle choisi, images', async () => {
  const session = newSession({ model: 'opus' })
  await turn(session, 'premier')
  const sid = sessions.getSession(session.id).externalSessionId
  const { log } = await turn(session, 'second', { images: [{ name: 'x.png', dataUrl: 'data:image/png;base64,AAAA' }] })
  assert.equal(arg(log, '--resume'), sid)
  assert.ok(!log.argv.includes('--fork-session'))
  assert.equal(arg(log, '--model'), 'opus')
  assert.equal(log.images, 1)
  assert.equal(modelArg('default'), null)
  assert.equal(modelArg('sonnet[1m]'), 'sonnet[1m]')
  assert.equal(modelArg('--dangerously-skip-permissions'), null)
})

test('retour arrière : reprise au dernier message conservé, dans une branche', async () => {
  const session = newSession()
  await turn(session, 'un')
  await turn(session, 'deux')
  const before = sessions.listMessages(session.id)
  const firstAssistant = before.filter((m) => m.role === 'assistant')[0]
  const secondUser = before.filter((m) => m.role === 'user')[1]
  const point = resumePointBefore(before, secondUser.id)
  assert.equal(`${point.externalSessionId}:${point.externalResumeAt}`, firstAssistant.externalId)
  sessions.rewind(session.id, secondUser.id, { code: false, conversation: true })
  sessions.updateSession(session.id, point)
  const { log } = await turn(session, 'deux bis')
  assert.equal(arg(log, '--resume'), point.externalSessionId)
  assert.ok(log.argv.includes(`--resume-session-at=${point.externalResumeAt}`))
  assert.ok(log.argv.includes('--fork-session'))
  const after = sessions.getSession(session.id)
  assert.notEqual(after.externalSessionId, point.externalSessionId, 'branche : nouvel identifiant')
  assert.equal(after.externalResumeAt, null)
  // Retour avant le tout premier tour : nouvelle session Claude Code.
  const firstUser = sessions.listMessages(session.id).find((m) => m.role === 'user')
  assert.deepEqual(resumePointBefore(sessions.listMessages(session.id), firstUser.id), { externalSessionId: null, externalResumeAt: null })
})

test('session Claude Code introuvable : nouvelle session avec un avertissement', async () => {
  const session = newSession()
  sessions.updateSession(session.id, { externalSessionId: 'missing-session' })
  const { result, events } = await turn(session, 'Bonjour')
  assert.equal(result.status, 'completed')
  assert.ok(events.some((e) => e.type === 'notice' && e.level === 'warn' && /introuvable/.test(e.text)))
  assert.match(sessions.getSession(session.id).externalSessionId, /^fake-/)
})

test('permission demandée à l’interface puis accordée, règle « toujours autoriser » retenue', async () => {
  const session = newSession()
  const asked = []
  const interact = { permission: async (req) => { asked.push(req); return { decision: 'allow', rule: 'Bash(npm test:*)', scope: 'session' } } }
  const { result, events, log, assistant } = await turn(session, 'scenario:bash', { interact })
  assert.equal(result.status, 'completed')
  assert.equal(asked.length, 1)
  assert.equal(asked[0].tool, 'Bash')
  assert.equal(asked[0].preview.type, 'command')
  assert.equal(asked[0].preview.command, 'npm test')
  assert.ok(events.some((e) => e.type === 'permission_request' && e.toolUseId === 'toolu_bash'))
  const response = log.received.find((m) => m.type === 'control_response')
  assert.equal(response.response.subtype, 'success')
  assert.equal(response.response.response.behavior, 'allow')
  assert.deepEqual(response.response.response.updatedInput, { command: 'npm test', description: 'Lance les tests' })
  const block = blockOf(assistant, 'toolu_bash')
  assert.equal(block.status, 'success')
  assert.equal(block.display.exitCode, 0)
  assert.deepEqual(sessions.getSession(session.id).allowRules, ['Bash(npm test:*)'])
  // Tour suivant : la règle de session autorise sans demander.
  const again = await turn(session, 'scenario:bash', { interact: { permission: async () => { throw new Error('ne doit pas demander') } } })
  assert.equal(again.result.status, 'completed')
  assert.ok(!again.events.some((e) => e.type === 'permission_request'))
})

test('refus sans consigne : Claude Code est interrompu, le tour se termine normalement', async () => {
  const session = newSession()
  const { result, log, assistant } = await turn(session, 'scenario:bash', { interact: { permission: async () => ({ decision: 'deny' }) } })
  assert.equal(result.status, 'completed')
  const response = log.received.find((m) => m.type === 'control_response').response.response
  assert.equal(response.behavior, 'deny')
  assert.equal(response.interrupt, true)
  assert.equal(blockOf(assistant, 'toolu_bash').status, 'denied')
})

test('refus avec consigne : transmise à Claude Code qui continue', async () => {
  const session = newSession()
  const { result, log, events } = await turn(session, 'scenario:bash', { interact: { permission: async () => ({ decision: 'deny', feedback: 'utilise yarn' }) } })
  assert.equal(result.status, 'completed')
  const response = log.received.find((m) => m.type === 'control_response').response.response
  assert.equal(response.behavior, 'deny')
  assert.ok(!response.interrupt)
  assert.match(response.message, /utilise yarn/)
  assert.match(tokens(events), /Les tests passent/)
})

test('commande en échec : code de sortie dans le rendu', async () => {
  const session = newSession()
  const { assistant } = await turn(session, 'scenario:bash-fail', { interact: { permission: async () => ({ decision: 'allow' }) } })
  const block = blockOf(assistant, 'toolu_fail')
  assert.equal(block.status, 'error')
  assert.equal(block.display.exitCode, 3)
})

test('modification de fichier : aperçu, sauvegarde par le hook HTTP, diff, restauration', async () => {
  const session = newSession()
  const file = path.join(session.root, 'a.txt')
  let preview = null
  const interact = { permission: async (req) => { preview = req.preview; return { decision: 'allow' } } }
  const { result, log, assistant, messages } = await turn(session, `scenario:edit file=${file}`, { interact })
  assert.equal(result.status, 'completed')
  assert.equal(preview.type, 'diff')
  assert.equal(preview.displayPath, 'a.txt')
  assert.equal(fs.readFileSync(file, 'utf8'), 'beta\n')
  assert.equal(log.hookStatus, 200)
  assert.deepEqual(JSON.parse(log.hookBody), {})
  const edit = blockOf(assistant, 'toolu_edit')
  assert.equal(edit.status, 'success')
  assert.ok(edit.display.diff, 'diff calculé')
  const write = blockOf(assistant, 'toolu_write')
  assert.equal(write.display.isNew, true)
  // « Restaurer le code » : a.txt revient, le fichier créé disparaît.
  const user = messages.find((m) => m.role === 'user')
  const restored = sessions.rewind(session.id, user.id, { code: true, conversation: false })
  assert.equal(fs.readFileSync(file, 'utf8'), 'alpha\n')
  assert.equal(fs.existsSync(path.join(session.root, 'nouveau.txt')), false)
  assert.equal(restored.failed.length, 0)
})

test('mode « accepter les modifications » : édition dans le projet sans demande', async () => {
  const session = newSession({ mode: 'acceptEdits' })
  const file = path.join(session.root, 'a.txt')
  const { result, events, log } = await turn(session, `scenario:edit file=${file}`, { interact: { permission: async () => { throw new Error('ne doit pas demander') } } })
  assert.equal(result.status, 'completed')
  assert.equal(arg(log, '--permission-mode'), 'acceptEdits')
  assert.ok(!events.some((e) => e.type === 'permission_request'))
  assert.equal(fs.readFileSync(file, 'utf8'), 'beta\n')
})

test('questions : réponses transmises (choix multiples joints), rendu conservé', async () => {
  const session = newSession()
  const interact = { question: async () => ({ answers: { 'Quelle base ?': 'SQLite', 'Quels tests ?': ['Unitaires', 'E2E'] } }) }
  const { result, log, assistant } = await turn(session, 'scenario:question', { interact })
  assert.equal(result.status, 'completed')
  assert.deepEqual(log.answers, { 'Quelle base ?': 'SQLite', 'Quels tests ?': 'Unitaires, E2E' })
  const block = blockOf(assistant, 'toolu_q')
  assert.equal(block.status, 'success')
  assert.deepEqual(block.display.answers['Quels tests ?'], ['Unitaires', 'E2E'])
})

test('plan approuvé : mode transmis à Claude Code et enregistré', async () => {
  const session = newSession({ mode: 'plan' })
  let seen = null
  const interact = { plan: async (req) => { seen = req; return { approved: true, mode: 'acceptEdits' } } }
  const { result, events, log, assistant } = await turn(session, 'scenario:plan', { interact })
  assert.equal(result.status, 'completed')
  assert.equal(arg(log, '--permission-mode'), 'plan')
  assert.match(seen.plan, /Faire X/)
  assert.equal(log.planDecision.behavior, 'allow')
  assert.equal(log.modeAfterPlan, 'acceptEdits')
  assert.equal(sessions.getSession(session.id).mode, 'acceptEdits')
  assert.ok(events.some((e) => e.type === 'mode' && e.mode === 'acceptEdits'))
  assert.equal(blockOf(assistant, 'toolu_plan').display.approved, true)
})

test('passage en « Sans permissions » pendant la demande : accordée d’office et transmise', async () => {
  const session = newSession()
  const interact = { permission: () => new Promise(() => {}) }
  const onEvent = (e) => {
    if (e.type !== 'permission_request') return
    setTimeout(() => {
      sessions.updateSession(session.id, { mode: 'bypassPermissions' })
      modeBus.emitModeChange(session.id, 'bypassPermissions', 'user')
    }, 20)
  }
  const { result, events, log } = await turn(session, 'scenario:mode-switch', { interact, onEvent })
  assert.equal(result.status, 'completed')
  const resolved = events.find((e) => e.type === 'request_resolved')
  assert.equal(resolved.response.decision, 'allow')
  assert.equal(resolved.response.auto, true)
  assert.equal(log.decision.behavior, 'allow')
  assert.equal(log.modeAfter, 'bypassPermissions')
})

test('interruption : demande close, interruption propre envoyée, tour interrompu', async () => {
  const session = newSession()
  const controller = new AbortController()
  const interact = { permission: () => new Promise(() => {}) }
  const onEvent = (e) => { if (e.type === 'permission_request') setTimeout(() => controller.abort(), 20) }
  const { result, log, assistant } = await turn(session, 'scenario:interrupt', { interact, signal: controller.signal, onEvent })
  assert.equal(result.status, 'interrupted')
  assert.equal(log.interrupted, true)
  assert.ok(log.received.some((m) => m.type === 'control_request' && m.request.subtype === 'interrupt'))
  assert.equal(blockOf(assistant, 'toolu_int').status, 'cancelled')
})

test('sous-agent : appels imbriqués, texte du sous-agent non diffusé, tâches', async () => {
  const session = newSession()
  const { result, events, assistant } = await turn(session, 'scenario:subagent')
  assert.equal(result.status, 'completed')
  assert.ok(!tokens(events).includes('texte du sous-agent'))
  const task = blockOf(assistant, 'toolu_task')
  assert.equal(task.name, 'Agent')
  assert.equal(task.children.length, 1)
  assert.equal(task.children[0].id, 'toolu_read')
  assert.equal(task.children[0].status, 'success')
  assert.equal(task.display.report, 'Rapport du sous-agent.')
  assert.ok(events.some((e) => e.type === 'todos' && e.todos[0].content === 'Tâche 1'))
  assert.equal(sessions.getSession(session.id).todos[0].status, 'in_progress')
})

test('TaskCreate / TaskUpdate de Claude Code : panneau des tâches alimenté (identifiants, statut, dépendances)', async () => {
  const session = newSession()
  const { result, events } = await turn(session, 'scenario:tasks')
  assert.equal(result.status, 'completed')
  const todos = sessions.getSession(session.id).todos
  assert.deepEqual(todos.map((t) => [t.id, t.content, t.status, t.blockedBy]), [['1', 'Lire le code', 'in_progress', []], ['2', 'Corriger', 'pending', ['1']]])
  assert.equal(todos[0].activeForm, 'Lecture du code')
  assert.ok(events.filter((e) => e.type === 'todos').length >= 4)
})

test('règles « Refuser » d’Hector Code transmises à Claude Code', async () => {
  const session = newSession()
  const { log } = await turn(session, 'Bonjour', { settingsStore: store({ permissions: { allow: [], deny: ['Bash(rm:*)', 'WebFetch(domain:example.com)'] } }) })
  assert.deepEqual(log.settings.permissions.deny, ['Bash(rm:*)', 'WebFetch(domain:example.com)'])
})

test('compte non connecté et arrêt inattendu : messages clairs', async () => {
  const session = newSession()
  const auth = await turn(session, 'scenario:auth')
  assert.equal(auth.result.status, 'error')
  assert.match(auth.result.error, /n’est pas connecté à votre compte/)
  assert.equal(auth.assistant.error, auth.result.error)
  assert.equal(tokens(auth.events), '', 'le message d’erreur synthétique n’est pas une réponse')
  const limit = await turn(session, 'scenario:rate-limit')
  assert.equal(limit.result.status, 'error')
  assert.match(limit.result.error, /Limite d’utilisation.*5-hour limit reached/)
  const crash = await turn(session, 'scenario:crash')
  assert.equal(crash.result.status, 'error')
  assert.match(crash.result.error, /sans résultat \(code 2\).*something broke/s)
})

test('binaire introuvable : erreur explicite, rien n’est enregistré', async () => {
  const session = newSession()
  const result = await runClaudeCodeTurn({
    sessionId: session.id,
    settings: { code: { claudeCodePath: path.join(testDir, 'absent', 'claude.exe') } },
    input: { text: 'Bonjour' },
    emit: () => {},
  })
  assert.equal(result.status, 'error')
  assert.match(result.error, /n’est pas installé/)
  assert.equal(sessions.listMessages(session.id).length, 0)
})
