'use strict'

// Mode orchestrateur d'Hector Code : serveur MCP (transport « Streamable HTTP », sans état)
// qui permet à un agent extérieur — Claude Code par exemple — de créer des sessions,
// d'envoyer des messages au modèle, d'attendre la fin des tours, de lire la transcription
// et de répondre aux demandes de permission. Les messages envoyés ainsi sont de genre
// 'orchestrator' : l'interface les montre dans une bulle distincte, avec leur auteur.
//
//   POST /api/code/orchestrator/mcp   point d'entrée MCP (JSON-RPC)
//   GET  /api/code/orchestrator/info  état du mode et commande d'ajout à Claude Code
//
// Désactivé par défaut (réglage code.orchestrator). Un orchestrateur n'a PAS les pouvoirs de
// l'utilisateur :
//   - ses tours n'exécutent rien (commandes, terminal intégré, « ! ») : refus par
//     utils/code/permissions.js, quels que soient le mode et les règles ;
//   - leur mode de permission est plafonné au mode Auto (acceptEdits), et il ne peut pas
//     mettre une session « Sans permissions » ;
//   - lui seul ne valide rien : autoriser un appel, répondre à une question et approuver un
//     plan restent à l'utilisateur, dans la fenêtre d'HectorLLM ; respond ne sait que refuser.
// Le modèle, lui, reçoit à chaque message un rappel qui dit d'où vient la demande et refuse
// les actions destructrices tant que l'utilisateur ne les a pas validées (utils/code/prompt.js).
//
// Exemple : claude mcp add --transport http hector http://127.0.0.1:3001/api/code/orchestrator/mcp

const fs = require('node:fs')
const path = require('node:path')
const { Router } = require('express')

const settings = require('../models/setting')
const runtime = require('../utils/code/runtime')
const orchestrator = require('../utils/code/orchestrator')
const { providerFromConfig } = require('../utils/AiProviders')
const { isInside, normalizeInputPath } = require('../utils/code/paths')
const { lazy } = require('../utils/lazy')

// Serveur MCP et ses schémas : 15 Mo, pour ceux qui branchent un orchestrateur seulement.
const mcp = lazy(() => ({
  z: require('zod').z,
  McpServer: require('@modelcontextprotocol/sdk/server/mcp.js').McpServer,
  StreamableHTTPServerTransport: require('@modelcontextprotocol/sdk/server/streamableHttp.js').StreamableHTTPServerTransport,
}))

const router = Router()

// Protection anti « DNS rebinding » (comme endpoints/code.js, codeBrowser.js, codeTerminal.js) :
// seul un hôte local peut piloter l'agent. Une page web dont le domaine résout vers 127.0.0.1
// garde son propre nom dans l'en-tête Host, et n'atteint donc pas ce serveur.
const ALLOWED_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d{1,5})?$/i
router.use((req, res, next) => {
  if (ALLOWED_HOST.test(String(req.headers.host || ''))) return next()
  res.status(403).json({ error: 'Hôte non autorisé.' })
})

const codeApi = () => require('./code').orchestration
const sessions = () => require('../models/codeSession')

const SERVER_NAME = 'hector-orchestrator'
const DEFAULT_AUTHOR = 'Orchestrateur'
const MAX_READ_BYTES = 256 * 1024

const enabled = () => settings.loadSettings().code?.orchestrator === true

function mcpUrl(req) {
  const host = req?.headers?.host || `127.0.0.1:${process.env.HECTOR_PORT || process.env.PORT || 3001}`
  return `http://${host}/api/code/orchestrator/mcp`
}

router.get('/info', (req, res) => {
  const url = mcpUrl(req)
  res.json({ enabled: enabled(), url, claudeCommand: `claude mcp add --transport http hector ${url}` })
})

// --- Outils ---------------------------------------------------------------------------------

const text = (t) => ({ content: [{ type: 'text', text: String(t) }] })
const fail = (t) => ({ content: [{ type: 'text', text: String(t) }], isError: true })

/** Message d'erreur lisible (HttpError du routeur Hector Code ou Error). */
const errorText = (err) => String(err?.message || err || 'Erreur inconnue')

function requireSession(id) {
  const s = sessions().getSession(String(id || ''))
  if (!s) throw new Error(`Session not found: ${id}. Use list_sessions to see the existing sessions.`)
  return s
}

/** Dernier message « humain » (utilisateur ou orchestrateur) : début du tour courant. */
function lastTurnStart(sessionId) {
  return sessions().lastUserMessageId(sessionId)
}

async function contextOf(session) {
  try {
    return await codeApi().sessionContextLength(session, settings.loadSettings())
  } catch {
    return null
  }
}

async function report(sessionId, { fromMessageId, wait, detail, newOnly = false }) {
  const session = sessions().getSession(sessionId)
  const contextLength = session ? await contextOf(session) : null
  return orchestrator.turnReport(sessionId, { fromMessageId, wait, detail, contextLength, newOnly })
}

const RUN_KIND_LABEL = {
  notification: 'started automatically by a background task notification',
  scheduled: 'started by a scheduled task',
  compact: 'compacting the context',
  memory: 'saving a memory note',
  bash: 'running a shell command typed by the user',
}

/** Tour en cours sans demande en attente : ce qu'il est, pour un message « occupé » explicite. */
function busyText(id) {
  const run = runtime.getRun(id)
  const secs = run ? Math.round((Date.now() - run.startedAt) / 1000) : 0
  const what = run && RUN_KIND_LABEL[run.kind] ? ` (${RUN_KIND_LABEL[run.kind]})` : ''
  return `A turn is already running in this session${what}, started ${secs} s ago: call wait_for_turn (or interrupt) first.`
}

function sessionLine(s) {
  const busy = runtime.isBusy(s.id)
  const pending = runtime.pendingRequest(s.id)
  const state = pending ? `waiting (${pending.kind})` : busy ? 'running' : 'idle'
  const reasoning = s.reasoning && s.reasoning !== 'default' ? ` · reasoning ${s.reasoning}` : ''
  const preserve = s.preserveThinking && s.preserveThinking !== 'turn' ? ` · keeps reasoning: ${s.preserveThinking}` : ''
  return `- ${s.id} · "${s.title}" · ${state} · ${s.engine === 'claude-code' ? 'Claude Code' : `${s.providerId || '?'} / ${s.model || '?'}`} · mode ${s.mode}${reasoning}${preserve} · ${s.root}`
}

const waitFields = (z) => ({
  timeout_seconds: z.number().int().min(1).max(orchestrator.MAX_WAIT_S).optional()
    .describe(`How long to wait for the turn to end or to ask something (default ${orchestrator.DEFAULT_WAIT_S}, at most ${orchestrator.CALL_WAIT_S} per call: MCP clients commonly abort a call after 60 s). On timeout the turn keeps running: call wait_for_turn again.`),
  detail: z.enum(['brief', 'full']).optional().describe('brief (default): short excerpts of tool outputs; full: long excerpts and reasoning.'),
  new_only: z.boolean().optional().describe('Only the lines added since your last report of this same turn (default false: the whole turn).'),
})

// Modes qu'un orchestrateur peut demander : « Sans permissions » lui est fermé (il n'a pas
// l'autorité de l'utilisateur). Un tour qu'il envoie est de toute façon plafonné au mode
// Auto par les permissions, même si l'utilisateur a mis la session « Sans permissions ».
const ORCHESTRATOR_MODES = ['default', 'acceptEdits', 'plan']
// Seul l'utilisateur valide : un orchestrateur n'a pas son autorité, et c'est par la demande
// d'autorisation (ou AskUserQuestion) que le modèle fait valider une action risquée.
const APPROVAL_IS_THE_USERS = 'Only the user can approve a request: allowing a call, answering a question and approving a plan are theirs, in the HectorLLM window. An orchestrator can refuse (decision "deny", or approved false) with feedback telling the model what to do instead, interrupt the turn, or send another message.'
const MODE_NOTE = 'Permission mode: default asks before edits and commands; acceptEdits (shown as "Auto") accepts file edits in the project and has a classifier judge the other actions that would need approval; plan is read-only. bypassPermissions is not available to an orchestrator.'

function buildServer() {
  const { z, McpServer } = mcp()
  const WAIT_FIELDS = waitFields(z)
  const MODE_ENUM = z.enum(ORCHESTRATOR_MODES)
  const server = new McpServer({ name: SERVER_NAME, version: '1.0.0' }, {
    instructions: [
      'Hector Code orchestrator: drive Hector Code sessions (a coding agent running on a local model) as a supervisor.',
      'Typical loop: list_models → create_session (project folder) → send_message (waits for the turn) → read the report;',
      'check what the model wrote with read_file; send the next instruction.',
      'Messages you send appear to the user in a distinct "orchestrator" bubble, and the model is told the request is not the user\'s.',
      'What the server refuses an orchestrator: a turn you send never uses the integrated terminal, never runs a « ! » command (it would skip every check),',
      'and never schedules work for later, whatever the permission mode; its mode is capped at acceptEdits ("Auto").',
      'Shell commands run as usual: the model can build, run the tests and check its work, the Auto classifier judging what would need approval;',
      'a destructive command (deleting files the session did not create, git reset --hard, a force push…) is flagged and refused at once, and the model goes on without it;',
      'the Auto classifier\'s failure to judge a call (unreadable verdict…) refuses it too, rather than waiting for a user who may be away.',
      'Only the user can approve a request — respond can refuse (decision "deny", approved false) with feedback, nothing else, so a call waiting for approval waits for the user.',
      `Each call waits at most ${orchestrator.CALL_WAIT_S} s (MCP clients commonly abort a call after 60 s, as Claude Code does by default: « The operation timed out »); when the turn is still running, call wait_for_turn again.`,
    ].join(' '),
  })

  server.registerTool('list_models', {
    title: 'List providers and models',
    description: 'List the configured model providers of HectorLLM and the models each one offers (the active provider and model are marked). Use the ids with create_session or update_session.',
    inputSchema: {},
  }, async () => {
    const s = settings.loadSettings()
    const lines = []
    for (const cfg of s.providers || []) {
      if (cfg.enabled === false) continue
      const active = cfg.id === s.activeProviderId
      let models = []
      let err = null
      try {
        models = await Promise.race([
          providerFromConfig(cfg).listModels(),
          new Promise((_, reject) => setTimeout(() => reject(new Error('timeout')), 8000)),
        ])
      } catch (e) { err = errorText(e) }
      lines.push(`Provider ${cfg.id} (${cfg.label || cfg.type})${active ? ' [active]' : ''}${err ? ` — unavailable: ${err}` : ''}`)
      for (const m of Array.isArray(models) ? models : []) {
        const id = typeof m === 'string' ? m : m?.id || m?.name
        if (!id) continue
        const mark = active && id === s.activeModel ? ' [active]' : ''
        const extra = typeof m === 'object' && m ? [m.loaded === true ? 'loaded' : m.loaded === false ? 'not loaded' : null, m.contextLength ? `${m.contextLength} ctx` : null].filter(Boolean).join(', ') : ''
        lines.push(`  - ${id}${mark}${extra ? ` (${extra})` : ''}`)
      }
    }
    return text(lines.join('\n') || 'No provider configured.')
  })

  server.registerTool('list_sessions', {
    title: 'List sessions',
    description: 'List the Hector Code sessions (id, title, state, provider/model, permission mode, project folder), most recent first.',
    inputSchema: { limit: z.number().int().min(1).max(200).optional().describe('Maximum number of sessions (default 30).') },
  }, async ({ limit }) => {
    const list = sessions().listSessions().slice(0, limit || 30)
    return text(list.length ? list.map(sessionLine).join('\n') : 'No session yet.')
  })

  server.registerTool('create_session', {
    title: 'Create a session',
    description: 'Create an Hector Code session on a project folder. The folder is created if it does not exist (create_dir, default true). Without provider_id/model, the active provider and model of HectorLLM are used. The mode defaults to acceptEdits ("Auto"), the working mode of an orchestrator. Returns the session id.',
    inputSchema: {
      root: z.string().min(1).describe('Absolute path of the project folder.'),
      title: z.string().max(200).optional(),
      provider_id: z.string().optional().describe('Provider id from list_models (e.g. lmstudio).'),
      model: z.string().optional().describe('Model id from list_models.'),
      mode: MODE_ENUM.optional().describe(MODE_NOTE),
      create_dir: z.boolean().optional(),
      reasoning: z.enum(['default', 'none', 'low', 'medium', 'high', 'xhigh', 'max']).optional()
        .describe('Reasoning level: default sends nothing (the model decides); none … max are translated for the model (e.g. reasoning_effort for LM Studio, effort for Claude).'),
      preserve_thinking: z.enum(['turn', 'session', 'off']).optional()
        .describe('Which past reasoning is sent back to the model: turn (steps of the current turn, default), session (all turns), off (never).'),
    },
  }, async ({ root, title, provider_id: providerId, model, mode, create_dir: createDir, reasoning, preserve_thinking: preserveThinking }) => {
    try {
      const abs = path.resolve(normalizeInputPath(root))
      if (createDir !== false && !fs.existsSync(abs)) fs.mkdirSync(abs, { recursive: true })
      // Mode Auto par défaut : c'est le mode de travail d'un orchestrateur (éditions du
      // projet acceptées, le reste jugé par le classifieur ou soumis à l'utilisateur).
      const session = codeApi().createSessionFrom({ root: abs, title, providerId, model, mode: mode || 'acceptEdits', engine: 'hector', reasoning, preserveThinking })
      return text(`Session created: ${session.id}\n${sessionLine(session)}`)
    } catch (err) {
      return fail(errorText(err))
    }
  })

  server.registerTool('update_session', {
    title: 'Update a session',
    description: 'Change the title, permission mode, provider, model, reasoning level or reasoning preservation of a session. A mode or reasoning change also applies to a turn in progress.',
    inputSchema: {
      session_id: z.string(),
      title: z.string().max(200).optional(),
      mode: MODE_ENUM.optional().describe(MODE_NOTE),
      provider_id: z.string().optional(),
      model: z.string().optional(),
      reasoning: z.enum(['default', 'none', 'low', 'medium', 'high', 'xhigh', 'max']).optional()
        .describe('Reasoning level: default sends nothing (the model decides); none … max are translated for the model (e.g. reasoning_effort for LM Studio, effort for Claude).'),
      preserve_thinking: z.enum(['turn', 'session', 'off']).optional()
        .describe('Which past reasoning is sent back to the model: turn (steps of the current turn, default), session (all turns), off (never).'),
    },
  }, async ({ session_id: id, title, mode, provider_id: providerId, model, reasoning, preserve_thinking: preserveThinking }) => {
    try {
      const body = {}
      if (title !== undefined) body.title = title
      if (mode !== undefined) body.mode = mode
      if (providerId !== undefined) body.providerId = providerId
      if (model !== undefined) body.model = model
      if (reasoning !== undefined) body.reasoning = reasoning
      if (preserveThinking !== undefined) body.preserveThinking = preserveThinking
      const before = runtime.pendingRequest(id)
      const s = codeApi().updateSessionFrom(id, body)
      let note = ''
      if (before && mode !== undefined) {
        // Le nouveau mode peut autoriser (ou refuser) d'office la demande en attente.
        await new Promise((resolve) => setTimeout(resolve, 200))
        const still = runtime.pendingRequest(id)
        if (!still || still.requestId !== before.requestId) note = `\nThe pending request ${before.requestId} was resolved automatically by the new mode: no respond needed for it.`
      }
      return text(`Session updated.\n${sessionLine(s)}${note}`)
    } catch (err) {
      return fail(errorText(err))
    }
  })

  server.registerTool('send_message', {
    title: 'Send a message to the model',
    description: 'Send a message to the model of a session, as the orchestrator (shown in a distinct bubble). By default waits until the turn ends or the model needs a decision (permission, question, plan) and returns a report of the turn: the model\'s replies, its tool calls with their status, and any pending request. Slash commands (/compact, /help…) work as for the user.',
    inputSchema: {
      session_id: z.string(),
      text: z.string().min(1).max(200000),
      author: z.string().max(60).optional().describe(`Name shown on the bubble (default "${DEFAULT_AUTHOR}").`),
      wait: z.boolean().optional().describe('Wait for the turn (default true). false returns as soon as the turn has started.'),
      ...WAIT_FIELDS,
    },
  }, async ({ session_id: id, text: message, author, wait, timeout_seconds: timeoutS, detail, new_only: newOnly }, extra) => {
    try {
      requireSession(id)
      // Un tour qui vient de finir peut être suivi d'un tour automatique (notification d'une
      // tâche en arrière-plan, message poussé) : courte attente, puis message explicite.
      if (runtime.isBusy(id) && !runtime.pendingRequest(id)) await runtime.waitIdle(id, 3000)
      if (runtime.isBusy(id)) {
        const pending = runtime.pendingRequest(id)
        return fail(pending
          ? `A turn is waiting for a decision in this session: answer it first.\n${orchestrator.pendingLines(pending).join('\n')}`
          : busyText(id))
      }
      const started = await codeApi().startTurnFrom(id, { text: message, origin: 'orchestrator', author: author || DEFAULT_AUTHOR })
      if (started.type === 'info') return text(started.markdown || '(no output)')
      if (started.type === 'cleared') return text('Session cleared: history and context are empty, the next message starts a fresh conversation.')
      if (wait === false) return text(`Turn started (${started.type}). Call wait_for_turn to get the report.`)
      const w = await orchestrator.waitForTurn(id, { timeoutS, signal: extra?.signal })
      return text(await report(id, { fromMessageId: started.userMessageId, wait: w, detail, newOnly }))
    } catch (err) {
      return fail(errorText(err))
    }
  })

  server.registerTool('wait_for_turn', {
    title: 'Wait for the current turn',
    description: 'Wait until the running turn of a session ends or needs a decision, then return the report of that turn (same format as send_message). Returns immediately with the last turn if the session is idle.',
    inputSchema: { session_id: z.string(), ...WAIT_FIELDS },
  }, async ({ session_id: id, timeout_seconds: timeoutS, detail, new_only: newOnly }, extra) => {
    try {
      requireSession(id)
      const w = await orchestrator.waitForTurn(id, { timeoutS, signal: extra?.signal })
      return text(await report(id, { fromMessageId: lastTurnStart(id), wait: w, detail, newOnly }))
    } catch (err) {
      return fail(errorText(err))
    }
  })

  server.registerTool('respond', {
    title: 'Answer a pending request',
    description: 'Refuse the pending request of a session (its request_id is in the report): a permission (decision "deny"), or a plan (approved false), with optional feedback telling the model what to do instead — the turn then continues. Only the user, in the HectorLLM window, can APPROVE a request (allow a call, answer a question, approve a plan): an orchestrator cannot, so a call waiting for approval waits for them. Then waits for the turn like send_message (wait, default true).',
    inputSchema: {
      session_id: z.string(),
      request_id: z.string(),
      decision: z.enum(['allow', 'deny']).optional().describe('Permission request: "deny" (an orchestrator cannot allow a call — only the user can).'),
      feedback: z.string().max(4000).optional().describe('Message to the model with the refusal: what to do instead (the turn continues with it).'),
      answers: z.record(z.string(), z.string()).optional().describe('Questions are the user\'s to answer: an orchestrator cannot.'),
      approved: z.boolean().optional().describe('Plan request: false (an orchestrator cannot approve a plan — only the user can).'),
      wait: z.boolean().optional(),
      ...WAIT_FIELDS,
    },
  }, async (args, extra) => {
    const { session_id: id, request_id: requestId } = args
    try {
      requireSession(id)
      const kind = runtime.getRun(id)?.pendingKind(requestId)
      if (!kind) return fail(`No pending request ${requestId} in this session (already answered, resolved automatically by a mode change, or the turn ended).`)
      let response
      if (kind === 'permission') {
        if (args.decision !== 'deny') return fail(APPROVAL_IS_THE_USERS)
        response = { decision: 'deny', ...(args.feedback ? { feedback: args.feedback } : {}) }
      } else if (kind === 'question') {
        // Le modèle pose la question à l'utilisateur : c'est son avis qu'il attend, et c'est
        // par là qu'il fait valider une action risquée demandée par un orchestrateur.
        return fail(APPROVAL_IS_THE_USERS)
      } else {
        if (args.approved !== false) return fail(APPROVAL_IS_THE_USERS)
        response = { approved: false, ...(args.feedback ? { feedback: args.feedback } : {}) }
      }
      const invalid = codeApi().validateResponse(kind, response)
      if (invalid) return fail(invalid)
      if (!runtime.respond(id, requestId, { ...response, by: 'orchestrator' })) return fail('The request was already answered or the turn ended.')
      if (args.wait === false) return text('Answer sent.')
      const w = await orchestrator.waitForTurn(id, { timeoutS: args.timeout_seconds, signal: extra?.signal })
      return text(await report(id, { fromMessageId: lastTurnStart(id), wait: w, detail: args.detail, newOnly: args.new_only }))
    } catch (err) {
      return fail(errorText(err))
    }
  })

  server.registerTool('interrupt', {
    title: 'Interrupt the turn',
    description: 'Stop the running turn of a session (like the user pressing Stop).',
    inputSchema: { session_id: z.string() },
  }, async ({ session_id: id }) => {
    try {
      requireSession(id)
      const done = runtime.interrupt(id)
      if (done) await runtime.waitIdle(id, 5000)
      return text(done ? 'Turn interrupted.' : 'No turn was running.')
    } catch (err) {
      return fail(errorText(err))
    }
  })

  server.registerTool('get_transcript', {
    title: 'Read the transcript',
    description: 'Read the last messages of a session as text: user/orchestrator messages, model replies, tool calls with their status and output excerpts.',
    inputSchema: {
      session_id: z.string(),
      last_messages: z.number().int().min(0).max(500).optional().describe('Number of last messages (default 6, 0 = all).'),
      detail: z.enum(['brief', 'full']).optional(),
    },
  }, async ({ session_id: id, last_messages: last, detail }) => {
    try {
      requireSession(id)
      return text(orchestrator.transcript(id, { last: last ?? 6, detail }))
    } catch (err) {
      return fail(errorText(err))
    }
  })

  server.registerTool('get_session', {
    title: 'Session status',
    description: 'State of a session: running or idle, pending request, permission mode, model, context usage, todo list, background tasks.',
    inputSchema: { session_id: z.string() },
  }, async ({ session_id: id }) => {
    try {
      const s = requireSession(id)
      const lines = [sessionLine(s)]
      const usage = runtime.lastUsage(id)
      const ctx = await contextOf(s)
      const used = usage?.promptTokens ?? s.tokenCount
      if (used != null) lines.push(`Context: ${used}${ctx ? ` / ${ctx}` : ''} tokens`)
      const todos = Array.isArray(s.todos) ? s.todos : []
      if (todos.length) {
        lines.push('Todo list:')
        for (const t of todos) lines.push(`  [${t.status === 'completed' ? 'x' : t.status === 'in_progress' ? '~' : ' '}] ${t.content || t.subject || ''}`)
      }
      let tasks = []
      try { tasks = codeApi().taskList(id) || [] } catch { tasks = [] }
      if (tasks.length) {
        lines.push('Background tasks:')
        for (const t of tasks) lines.push(`  ${t.id} (${t.kind}) ${t.status} — ${t.description || t.command || ''}`)
      }
      const pending = runtime.pendingRequest(id)
      if (pending) lines.push('', ...orchestrator.pendingLines(pending))
      lines.push(`Messages: ${sessions().countMessages(id)}`)
      return text(lines.join('\n'))
    } catch (err) {
      return fail(errorText(err))
    }
  })

  server.registerTool('read_file', {
    title: 'Read a project file',
    description: 'Read a text file of a session\'s project (path relative to the project folder or absolute inside it), to check what the model wrote. Read-only.',
    inputSchema: {
      session_id: z.string(),
      path: z.string().min(1),
      offset: z.number().int().min(1).optional().describe('First line (1-based).'),
      limit: z.number().int().min(1).max(5000).optional().describe('Number of lines (default 400).'),
    },
  }, async ({ session_id: id, path: rel, offset, limit }) => {
    try {
      const s = requireSession(id)
      const roots = [s.root, ...(Array.isArray(s.dirs) ? s.dirs : [])]
      const abs = normalizeInputPath(rel, { cwd: s.root })
      if (!roots.some((r) => isInside(abs, r))) return fail('This path is outside the session\'s project folders.')
      const st = fs.statSync(abs)
      if (st.isDirectory()) {
        const entries = fs.readdirSync(abs, { withFileTypes: true }).filter((e) => !['node_modules', '.git'].includes(e.name))
        return text(entries.map((e) => `${e.name}${e.isDirectory() ? '/' : ''}`).sort().join('\n') || '(empty folder)')
      }
      if (st.size > MAX_READ_BYTES * 8) return fail(`File too large (${st.size} bytes).`)
      const lines = fs.readFileSync(abs, 'utf8').split('\n')
      const start = (offset || 1) - 1
      const slice = lines.slice(start, start + (limit || 400))
      const body = slice.map((l, i) => `${String(start + i + 1).padStart(5)}\t${l}`).join('\n')
      const more = start + slice.length < lines.length ? `\n[… ${lines.length - start - slice.length} more lines]` : ''
      return text(`${abs} (${lines.length} lines)\n${body}${more}`)
    } catch (err) {
      return fail(err?.code === 'ENOENT' ? `File not found: ${rel}` : errorText(err))
    }
  })

  return server
}

// --- Transport -------------------------------------------------------------------------------

function jsonRpcError(res, status, message) {
  res.status(status).json({ jsonrpc: '2.0', error: { code: -32000, message }, id: null })
}

router.post('/mcp', async (req, res) => {
  if (!enabled()) {
    return jsonRpcError(res, 403, 'Le mode orchestrateur est désactivé : activez-le dans Réglages › Hector Code › Mode orchestrateur.')
  }
  // Sans état : un serveur et un transport par requête (aucune session MCP à garder).
  const server = buildServer()
  const transport = new (mcp().StreamableHTTPServerTransport)({ sessionIdGenerator: undefined, enableJsonResponse: true })
  res.on('close', () => {
    transport.close().catch(() => {})
    server.close().catch(() => {})
  })
  try {
    await server.connect(transport)
    await transport.handleRequest(req, res, req.body)
  } catch (err) {
    console.error('[orchestrator] requête MCP en échec :', err)
    if (!res.headersSent) jsonRpcError(res, 500, 'Erreur interne du serveur MCP.')
  }
})

router.get('/mcp', (_req, res) => jsonRpcError(res, 405, 'Méthode non autorisée (serveur MCP sans état : utilisez POST).'))
router.delete('/mcp', (_req, res) => jsonRpcError(res, 405, 'Méthode non autorisée (serveur MCP sans état).'))

module.exports = router
module.exports._internal = { buildServer }
