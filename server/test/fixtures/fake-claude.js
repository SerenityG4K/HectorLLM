'use strict'

// Faux binaire Claude Code pour les tests du moteur « Claude Code · abonnement » :
// même protocole que `claude -p --input-format stream-json --output-format stream-json
// --permission-prompt-tool stdio` (messages JSON par ligne, control_request/response,
// hook HTTP PreToolUse lu dans le fichier --settings). Le scénario est choisi par le texte
// du message utilisateur (« scenario:<nom> »). Journal JSON (argv, environnement, messages
// reçus) écrit dans FAKE_CLAUDE_LOG à la sortie.

const fs = require('node:fs')
const path = require('node:path')
const http = require('node:http')
const crypto = require('node:crypto')

const argv = process.argv.slice(2)
// Sous-commandes interrogées par status.js.
if (argv[0] === '--version') {
  process.stdout.write('9.9.9 (Claude Code)\n')
  process.exit(0)
}
if (argv[0] === 'auth' && argv[1] === 'status') {
  process.stdout.write(JSON.stringify({ loggedIn: true, authMethod: 'claude.ai', apiProvider: 'firstParty' }) + '\n')
  process.exit(0)
}
const flag = (name) => {
  const i = argv.indexOf(name)
  if (i >= 0) return argv[i + 1]
  const eq = argv.find((a) => a.startsWith(`${name}=`))
  return eq ? eq.slice(name.length + 1) : undefined
}
const received = []
const log = {
  argv,
  cwd: process.cwd(),
  env: { ANTHROPIC_API_KEY: process.env.ANTHROPIC_API_KEY ?? null, CLAUDECODE: process.env.CLAUDECODE ?? null, NO_PROXY: process.env.NO_PROXY ?? process.env.no_proxy ?? null },
  settings: null,
  received,
}
const settingsFile = flag('--settings')
try { log.settings = JSON.parse(fs.readFileSync(settingsFile, 'utf8')) } catch { /* absent */ }

function writeLog() {
  if (process.env.FAKE_CLAUDE_LOG) fs.writeFileSync(process.env.FAKE_CLAUDE_LOG, JSON.stringify(log))
}
function exit(code) {
  writeLog()
  process.exit(code)
}

const resumeId = flag('--resume')
if (resumeId === 'missing-session') {
  process.stderr.write(`No conversation found with session ID: ${resumeId}\n`)
  exit(1)
}
const fork = argv.includes('--fork-session')
const sessionId = resumeId && !fork ? resumeId : `fake-${crypto.randomUUID()}`
let mode = flag('--permission-mode') || 'default'
const model = flag('--model') || 'claude-fake-5'

const out = (obj) => process.stdout.write(JSON.stringify({ session_id: sessionId, ...obj }) + '\n')
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

// --- Entrée : lignes JSON ; réponses de contrôle attendues par request_id --------------------

const waiting = new Map()
let interrupted = false
let onUser = null
let stdinEnded = false
let buffer = ''
process.stdin.setEncoding('utf8')
process.stdin.on('data', (chunk) => {
  buffer += chunk
  let i
  while ((i = buffer.indexOf('\n')) >= 0) {
    const line = buffer.slice(0, i).trim()
    buffer = buffer.slice(i + 1)
    if (!line) continue
    let msg
    try { msg = JSON.parse(line) } catch { continue }
    received.push(msg)
    if (msg.type === 'control_response') {
      const r = msg.response || {}
      const w = waiting.get(r.request_id)
      if (w) { waiting.delete(r.request_id); w(r.response) }
    } else if (msg.type === 'control_request') {
      const sub = msg.request?.subtype
      if (sub === 'set_permission_mode') mode = msg.request.mode
      if (sub === 'interrupt') {
        interrupted = true
        for (const [id, w] of waiting) { waiting.delete(id); w(null) }
      }
      process.stdout.write(JSON.stringify({ type: 'control_response', response: { subtype: 'success', request_id: msg.request_id, response: {} } }) + '\n')
    } else if (msg.type === 'user' && onUser) {
      const fn = onUser
      onUser = null
      fn(msg)
    }
  }
})
process.stdin.on('end', () => { stdinEnded = true })

function ask(toolName, input, toolUseId) {
  const requestId = `req-${crypto.randomUUID()}`
  return new Promise((resolve) => {
    waiting.set(requestId, resolve)
    process.stdout.write(JSON.stringify({ type: 'control_request', request_id: requestId, request: { subtype: 'can_use_tool', tool_name: toolName, input, tool_use_id: toolUseId } }) + '\n')
  })
}

function hook(payload) {
  const h = log.settings?.hooks?.PreToolUse?.[0]?.hooks?.[0]
  if (!h || h.type !== 'http') return Promise.resolve(null)
  return new Promise((resolve) => {
    const body = JSON.stringify(payload)
    const req = http.request(h.url, { method: 'POST', headers: { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body), ...(h.headers || {}) } }, (res) => {
      let data = ''
      res.on('data', (c) => { data += c })
      res.on('end', () => resolve({ status: res.statusCode, body: data }))
    })
    req.on('error', () => resolve(null))
    req.end(body)
  })
}

let msgCount = 0
function assistantText(text) {
  const id = `msg_${++msgCount}`
  out({ type: 'stream_event', parent_tool_use_id: null, event: { type: 'message_start', message: { id, usage: { input_tokens: 12, cache_read_input_tokens: 30, output_tokens: 1 } } } })
  for (const part of text.match(/.{1,6}/gs) || []) {
    out({ type: 'stream_event', parent_tool_use_id: null, event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: part } } })
  }
  out({ type: 'stream_event', parent_tool_use_id: null, event: { type: 'message_delta', usage: { output_tokens: 7 } } })
  out({ type: 'assistant', uuid: `uuid-${id}`, parent_tool_use_id: null, message: { id, role: 'assistant', content: [{ type: 'text', text }] } })
}

function toolUse(block, parent = null) {
  const id = `msg_${++msgCount}`
  out({ type: 'assistant', uuid: `uuid-${id}`, parent_tool_use_id: parent, message: { id, role: 'assistant', content: [block] } })
}

function toolResult(toolUseId, content, isError = false, parent = null) {
  out({ type: 'user', uuid: `uuid-r-${toolUseId}`, parent_tool_use_id: parent, message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: toolUseId, content, is_error: isError }] } })
}

function result(extra = {}) {
  out({
    type: 'result', subtype: 'success', is_error: false, result: extra.result ?? 'Terminé.',
    usage: { input_tokens: 100, output_tokens: 20, cache_read_input_tokens: 50 },
    modelUsage: { [model]: { inputTokens: 100, outputTokens: 20, contextWindow: 400000 } },
    ...extra,
  })
}

/** Appel d'outil soumis à permission ; renvoie la réponse (null si interrompu). */
async function guarded(name, input, toolUseId, run) {
  toolUse({ type: 'tool_use', id: toolUseId, name, input })
  let decision = { behavior: 'allow', updatedInput: input }
  if (mode !== 'bypassPermissions' || name === 'AskUserQuestion') decision = await ask(name, input, toolUseId)
  if (!decision) return null
  if (decision.behavior === 'allow') {
    const text = await run(decision.updatedInput || input)
    toolResult(toolUseId, text)
  } else {
    toolResult(toolUseId, decision.message || 'denied', true)
  }
  return decision
}

const SCENARIOS = {
  async text() {
    assistantText('Bonjour depuis le faux Claude Code.')
    result({ result: 'Bonjour depuis le faux Claude Code.' })
  },
  async bash() {
    const d = await guarded('Bash', { command: 'npm test', description: 'Lance les tests' }, 'toolu_bash', async () => '12 tests passed\n')
    if (!d) return result({ subtype: 'error_during_execution', is_error: true, result: 'interrupted' })
    if (d.interrupt) return result({ subtype: 'error_during_execution', is_error: true, result: '[Request interrupted by user for tool use]' })
    assistantText('Les tests passent.')
    result()
  },
  async 'bash-fail'() {
    toolUse({ type: 'tool_use', id: 'toolu_fail', name: 'Bash', input: { command: 'exit 3' } })
    await ask('Bash', { command: 'exit 3' }, 'toolu_fail')
    toolResult('toolu_fail', 'Error: Exit code 3\nboom', true)
    assistantText('La commande a échoué.')
    result()
  },
  async edit(user) {
    const target = /file=(\S+)/.exec(user)?.[1]
    const input = { file_path: target, old_string: 'alpha', new_string: 'beta' }
    await guarded('Edit', input, 'toolu_edit', async (inp) => {
      await hook({ hook_event_name: 'PreToolUse', tool_name: 'Edit', tool_input: inp, tool_use_id: 'toolu_edit', cwd: process.cwd(), session_id: sessionId })
      const before = fs.readFileSync(target, 'utf8')
      fs.writeFileSync(target, before.replace(inp.old_string, inp.new_string))
      return `The file ${target} has been updated.`
    })
    // Écriture d'un nouveau fichier en mode bypass/acceptEdits : hook, sans demande.
    const created = path.join(path.dirname(target), 'nouveau.txt')
    toolUse({ type: 'tool_use', id: 'toolu_write', name: 'Write', input: { file_path: created, content: 'neuf\n' } })
    const hr = await hook({ hook_event_name: 'PreToolUse', tool_name: 'Write', tool_input: { file_path: created, content: 'neuf\n' }, tool_use_id: 'toolu_write', cwd: process.cwd(), session_id: sessionId })
    log.hookStatus = hr?.status ?? null
    log.hookBody = hr?.body ?? null
    fs.writeFileSync(created, 'neuf\n')
    toolResult('toolu_write', `File created successfully at: ${created}`)
    assistantText('Modifié.')
    result()
  },
  async question() {
    const input = { questions: [
      { question: 'Quelle base ?', header: 'Base', multiSelect: false, options: [{ label: 'SQLite', description: '' }, { label: 'Postgres', description: '' }] },
      { question: 'Quels tests ?', header: 'Tests', multiSelect: true, options: [{ label: 'Unitaires', description: '' }, { label: 'E2E', description: '' }] },
    ] }
    let answers = null
    await guarded('AskUserQuestion', input, 'toolu_q', async (inp) => {
      answers = inp.answers
      return `User has answered your questions: ${Object.entries(inp.answers || {}).map(([q, a]) => `"${q}"="${a}"`).join(', ')}.`
    })
    log.answers = answers
    assistantText('Merci.')
    result()
  },
  async plan() {
    const d = await guarded('ExitPlanMode', { plan: '# Plan\n1. Faire X' }, 'toolu_plan', async () => 'User has approved your plan.')
    log.planDecision = d
    await sleep(50)
    log.modeAfterPlan = mode
    result()
  },
  async 'mode-switch'() {
    const d = await guarded('Bash', { command: 'npm run build' }, 'toolu_ms', async () => 'built\n')
    log.decision = d
    await sleep(50)
    log.modeAfter = mode
    result()
  },
  async interrupt() {
    toolUse({ type: 'tool_use', id: 'toolu_int', name: 'Bash', input: { command: 'npm install' } })
    const d = await ask('Bash', { command: 'npm install' }, 'toolu_int')
    log.decision = d
    result({ subtype: 'error_during_execution', is_error: true, result: 'Interrupted' })
  },
  async subagent() {
    toolUse({ type: 'tool_use', id: 'toolu_task', name: 'Task', input: { description: 'Explorer', prompt: 'Explore le code', subagent_type: 'general-purpose' } })
    out({ type: 'stream_event', parent_tool_use_id: 'toolu_task', event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'texte du sous-agent' } } })
    toolUse({ type: 'tool_use', id: 'toolu_read', name: 'Read', input: { file_path: path.join(process.cwd(), 'a.txt') } }, 'toolu_task')
    toolResult('toolu_read', '     1\talpha', false, 'toolu_task')
    toolResult('toolu_task', [{ type: 'text', text: 'Rapport du sous-agent.' }])
    toolUse({ type: 'tool_use', id: 'toolu_todo', name: 'TodoWrite', input: { todos: [{ content: 'Tâche 1', status: 'in_progress', activeForm: 'Tâche 1 en cours' }] } })
    toolResult('toolu_todo', 'Todos have been modified successfully.')
    assistantText('Fini.')
    result()
  },
  // Outils de suivi des tâches de Claude Code (TaskCreate / TaskUpdate) : panneau des tâches.
  async tasks() {
    toolUse({ type: 'tool_use', id: 'toolu_tc1', name: 'TaskCreate', input: { subject: 'Lire le code', description: 'Comprendre', activeForm: 'Lecture du code' } })
    toolResult('toolu_tc1', 'Task #1 created successfully: Lire le code')
    toolUse({ type: 'tool_use', id: 'toolu_tc2', name: 'TaskCreate', input: { subject: 'Corriger', description: 'Corriger le bug' } })
    toolResult('toolu_tc2', 'Task #2 created successfully: Corriger')
    toolUse({ type: 'tool_use', id: 'toolu_tu1', name: 'TaskUpdate', input: { taskId: '1', status: 'in_progress' } })
    toolResult('toolu_tu1', 'Updated task #1 status')
    toolUse({ type: 'tool_use', id: 'toolu_tu2', name: 'TaskUpdate', input: { taskId: '2', addBlockedBy: ['1'] } })
    toolResult('toolu_tu2', 'Updated task #2 blockedBy')
    assistantText('Tâches créées.')
    result()
  },
  async auth() {
    // Forme réelle (Claude Code 2.1) : message synthétique marqué comme erreur d'API.
    const text = 'Failed to authenticate: OAuth session expired and could not be refreshed'
    out({ type: 'assistant', uuid: 'uuid-auth', parent_tool_use_id: null, error: 'authentication_failed', is_api_error_message: true, message: { id: 'msg_auth', model: '<synthetic>', role: 'assistant', content: [{ type: 'text', text }] } })
    result({ is_error: true, result: text, terminal_reason: 'api_error', modelUsage: {} })
  },
  async 'rate-limit'() {
    const text = '5-hour limit reached ∙ resets 3pm'
    out({ type: 'assistant', uuid: 'uuid-rl', parent_tool_use_id: null, error: 'rate_limit', is_api_error_message: true, message: { id: 'msg_rl', model: '<synthetic>', role: 'assistant', content: [{ type: 'text', text }] } })
    result({ is_error: true, result: text, terminal_reason: 'api_error', modelUsage: {} })
  },
  async crash() {
    process.stderr.write('fatal: something broke\n')
    exit(2)
  },
}

onUser = async (msg) => {
  const content = msg.message?.content
  const text = Array.isArray(content) ? content.filter((b) => b.type === 'text').map((b) => b.text).join('\n') : String(content || '')
  log.images = Array.isArray(content) ? content.filter((b) => b.type === 'image').length : 0
  const name = /scenario:([\w-]+)/.exec(text)?.[1] || 'text'
  out({ type: 'system', subtype: 'init', model, permissionMode: mode, cwd: process.cwd(), tools: ['Bash', 'Read', 'Edit', 'Write'] })
  try {
    await (SCENARIOS[name] || SCENARIOS.text)(text)
  } catch (err) {
    process.stderr.write(String(err?.stack || err))
    exit(4)
  }
  // Comme Claude Code : sortie à la fermeture de l'entrée (ou arrêt forcé).
  const deadline = Date.now() + 8000
  while (!stdinEnded && Date.now() < deadline) await sleep(20)
  log.stdinEnded = stdinEnded
  log.interrupted = interrupted
  exit(stdinEnded ? 0 : 3)
}
