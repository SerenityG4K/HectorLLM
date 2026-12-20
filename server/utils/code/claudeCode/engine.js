'use strict'

// Moteur « Claude Code · abonnement » d'Hector Code.
//
// Un tour = une exécution du binaire Claude Code OFFICIEL installé sur la machine, non
// modifié, dans le dossier de la session, avec le compte auquel l'utilisateur s'y est
// lui-même connecté (règles d'Anthropic : voir status.js). HectorLLM ne lit ni ne
// manipule aucun identifiant : il pilote `claude -p` comme le fait le SDK Agent officiel
// (messages JSON sur stdin/stdout) et traduit ce qu'il reçoit dans le protocole
// d'événements d'Hector Code (spec §12) : transcription, demandes de permission,
// questions, plan, todos et retour arrière fonctionnent comme avec le moteur Hector.
//
//   claude -p --input-format stream-json --output-format stream-json --verbose
//          --include-partial-messages --permission-mode <mode> --permission-prompt-tool stdio
//          --settings <fichier du tour> [--resume <id> [--resume-session-at=<uuid> --fork-session]]
//          [--model <alias>] [--add-dir <dossier>...]
//
// - Permissions : Claude Code applique d'abord ses propres règles ; ce qu'il veut faire
//   confirmer arrive en `control_request` can_use_tool, passe par les règles et le mode
//   d'Hector Code (permissions.js, mêmes noms d'outils), puis, s'il faut demander, par
//   l'interface (interact.permission). Questions (AskUserQuestion) et plan (ExitPlanMode)
//   passent par le même canal. Les règles « Refuser » d'Hector Code sont transmises à
//   Claude Code dans le fichier de réglages du tour.
// - Mode : un changement pendant le tour est transmis à Claude Code (set_permission_mode)
//   et réévalue la demande affichée (spec §25).
// - Retour arrière : un hook HTTP PreToolUse (hookServer.js) sauvegarde chaque fichier
//   juste avant sa modification ; revenir en arrière dans la conversation fait reprendre
//   Claude Code au dernier message conservé (--resume-session-at, dans une branche
//   --fork-session : la session d'origine reste intacte).
// - Contexte : il vit dans la session Claude Code (reprise par --resume) ; la colonne
//   `history` des messages reste vide et `external_id` note le point de reprise du tour.
// - Inférence : aucun paramètre imposé (température, longueur de réponse…) ; seul le
//   modèle choisi est transmis (--model), sinon Claude Code prend celui du compte.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { spawn } = require('node:child_process')
const { randomUUID } = require('node:crypto')
const { createHookServer } = require('./hookServer')
const { findClaudeCode, claudeEnv, launchSpec } = require('./status')
const { applyEvent } = require('../engine')
const { computeDiff } = require('../diff')
const { normalizeInputPath, isInside, displayPath } = require('../paths')
const { MODES } = require('../settings')

const EDIT_TOOLS = new Set(['Edit', 'Write', 'MultiEdit', 'NotebookEdit'])
// Anciens noms d'outils de Claude Code → nom actuel (celui des outils d'Hector et de l'interface).
const UI_NAMES = { Task: 'Agent', KillBash: 'TaskStop', KillShell: 'TaskStop', BashOutput: 'TaskOutput' }
const LABELS = {
  Bash: 'Commande', PowerShell: 'Commande', Read: 'Lecture', Write: 'Écriture', Edit: 'Modification',
  MultiEdit: 'Modifications', NotebookEdit: 'Notebook', Glob: 'Recherche de fichiers', Grep: 'Recherche dans le code',
  LS: 'Liste', WebSearch: 'Recherche web', WebFetch: 'Lecture web', TodoWrite: 'Tâches', Agent: 'Sous-agent',
  AskUserQuestion: 'Question', ExitPlanMode: 'Plan', EnterPlanMode: 'Mode plan', TaskOutput: 'Sortie de tâche', TaskStop: 'Arrêt de tâche',
  TaskCreate: 'Nouvelle tâche', TaskGet: 'Tâche', TaskList: 'Liste des tâches', TaskUpdate: 'Mise à jour de tâche',
  SendMessage: 'Message à un agent', ListAgents: 'Agents', Skill: 'Skill', ToolSearch: 'Recherche d’outils',
  CronCreate: 'Tâche planifiée', CronDelete: 'Suppression de tâche planifiée', CronList: 'Tâches planifiées', ScheduleWakeup: 'Réveil',
  Monitor: 'Moniteur', EnterWorktree: 'Worktree', ExitWorktree: 'Sortie du worktree', LSP: 'Intelligence de code',
  PushNotification: 'Notification', SendUserFile: 'Fichiers', ReportFindings: 'Constats', Workflow: 'Workflow',
  ListMcpResourcesTool: 'Ressources MCP', ReadMcpResourceTool: 'Ressource MCP',
}
// Alias de modèle de Claude Code (ou identifiant complet) ; « default » = modèle du compte.
const MODEL_RE = /^(?:best|fable|mythos|opus|sonnet|haiku|opusplan|claude-[a-z0-9.-]+)(?:\[1m\])?$/i
const UI_OUTPUT_MAX = 20000
const SNAPSHOT_MAX = 5 * 1024 * 1024
const PLAN_FILE_MAX = 512 * 1024
const KILL_GRACE_MS = 5000
const EXIT_GRACE_MS = 10000
// Dossier de Claude Code (plans, réglages) : jamais sauvegardé pour le retour arrière.
const CLAUDE_DIR = path.join(os.homedir(), '.claude')
const REJECTED = 'The user doesn\'t want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file).'

function clip(text, max = UI_OUTPUT_MAX) {
  const s = String(text ?? '')
  if (s.length <= max) return s
  const head = Math.floor(max * 0.7)
  return s.slice(0, head) + `\n\n[... ${s.length - max} caractères ...]\n\n` + s.slice(s.length - (max - head))
}

/** Texte d'un contenu de résultat d'outil (chaîne ou blocs). */
function resultText(content) {
  if (typeof content === 'string') return content
  if (!Array.isArray(content)) return content == null ? '' : JSON.stringify(content)
  return content.map((b) => (b?.type === 'text' ? b.text : b?.type === 'image' ? '[image]' : '')).filter(Boolean).join('\n')
}

/** Image en data URL → bloc image de l'entrée stream-json. */
function imageBlock(att) {
  const m = /^data:([^;,]+);base64,(.*)$/s.exec(String(att?.dataUrl || ''))
  return m ? { type: 'image', source: { type: 'base64', media_type: m[1], data: m[2].replace(/\s+/g, '') } } : null
}

/** Modèle à passer à --model, ou null (modèle par défaut du compte). */
function modelArg(model) {
  const m = String(model || '').trim()
  return m && m.toLowerCase() !== 'default' && MODEL_RE.test(m) ? m : null
}

function isValidModel(model) {
  return model == null || model === '' || String(model).toLowerCase() === 'default' || MODEL_RE.test(String(model))
}

/** Fenêtre de contexte plausible, en attendant celle que Claude Code publie en fin de tour. */
function contextFor(model) {
  const m = String(model || '')
  if (/\[1m\]/i.test(m)) return 1000000
  return /haiku/i.test(m) ? 200000 : 1000000
}

function safePath(p, cwd) {
  try { return normalizeInputPath(p, { cwd }) } catch { return null }
}

function readText(abs, max) {
  try {
    const st = fs.statSync(abs)
    if (!st.isFile() || st.size > max) return null
    return fs.readFileSync(abs, 'utf8')
  } catch {
    return null
  }
}

/** Contenu d'un fichier après l'appel d'édition, calculé depuis son entrée ; null si impossible. */
function projectEdit(tool, input, before) {
  if (tool === 'Write') return typeof input?.content === 'string' ? input.content : null
  if (before == null) return null
  const one = (text, e) => {
    const from = String(e?.old_string ?? '')
    const to = String(e?.new_string ?? '')
    if (!from || !text.includes(from)) return null
    return e.replace_all ? text.split(from).join(to) : text.replace(from, () => to)
  }
  if (tool === 'Edit') return one(before, input)
  if (tool === 'MultiEdit') {
    let text = before
    for (const e of Array.isArray(input?.edits) ? input.edits : []) {
      text = one(text, e)
      if (text == null) return null
    }
    return text
  }
  return null
}

/** Chemin du fichier visé par un appel d'édition. */
function editPath(input) {
  const p = input?.file_path ?? input?.notebook_path ?? input?.path
  return typeof p === 'string' && p ? p : null
}

class ClaudeCodeTurn {
  constructor(opts) {
    this.opts = opts
    this.deps = opts.deps || {}
    this.sessions = this.deps.sessions || require('../../../models/codeSession')
    this.permissions = this.deps.permissions || require('../permissions')
    this.settingsStore = this.deps.settingsStore || require('../../../models/setting')
    this.settings = opts.settings || {}
    this.signal = opts.signal || new AbortController().signal
    this.interact = opts.interact || {}
    this.input = opts.input || {}
    this.messages = []
    this.blocks = new Map() // id → dernier état émis du bloc
    this.displays = new Map() // id → display fixé par HectorLLM (questions, plan)
    this.before = new Map() // tool_use_id → contenu du fichier juste avant l'appel (hook)
    this.lastBefore = new Map() // chemin → contenu avant sa dernière modification
    this.previews = new Map() // tool_use_id → aperçu montré dans la demande de permission
    this.denied = new Set()
    this.asks = new Map() // request_id Claude Code → { auto, tool, input }
    this.streamed = new Set() // messages dont le texte est arrivé en direct (stream_event)
    this.thinkOpen = false
    this.content = ''
    this.stdinOpen = false
    this.stoppedByUser = false
    this.lastUuid = null
  }

  // --- Événements & persistance -------------------------------------------------------

  emit(event) {
    this.messages = applyEvent(this.messages, event)
    if (event.type === 'tool_start') this.blocks.set(event.block.id, { ...(this.blocks.get(event.block.id) || {}), ...event.block })
    if (event.type === 'tool_end' && this.blocks.has(event.id)) this.blocks.set(event.id, { ...this.blocks.get(event.id), status: event.status })
    try { this.opts.emit?.(event) } catch { /* diffusion en échec : le tour continue */ }
    if (['tool_end', 'permission_request', 'question_request', 'plan_request', 'todos'].includes(event.type)) this.persist()
    else if (event.type === 'token' || event.type === 'tool_start') this.persistSoon()
  }

  persistSoon() {
    if (this.timer) return
    this.timer = setTimeout(() => { this.timer = null; this.persist() }, 400)
    this.timer.unref?.()
  }

  persist(extra = {}) {
    clearTimeout(this.timer)
    this.timer = null
    const msg = this.messages.find((m) => m.id === this.assistantId)
    if (!msg) return
    try { this.sessions.updateMessage(this.sessionId, this.assistantId, { blocks: msg.blocks || [], content: this.content, ...extra }) } catch { /* noop */ }
  }

  notice(level, text) {
    this.emit({ type: 'notice', level, text })
  }

  token(text) {
    if (!text) return
    this.content += text
    this.emit({ type: 'token', messageId: this.assistantId, text })
  }

  openThink() {
    if (!this.thinkOpen) { this.token('<think>'); this.thinkOpen = true }
  }

  closeThink() {
    if (this.thinkOpen) { this.token('</think>\n\n'); this.thinkOpen = false }
  }

  // --- Blocs d'outils -------------------------------------------------------------------

  toolStart(block, parentId) {
    if (!block?.id || this.blocks.has(block.id)) return
    const name = UI_NAMES[block.name] || block.name || 'Outil'
    const input = block.input && typeof block.input === 'object' ? block.input : {}
    this.emit({
      type: 'tool_start',
      messageId: this.assistantId,
      block: {
        type: 'tool', id: block.id, name, label: LABELS[name] || name, input, status: 'running',
        ...(parentId ? { parentId } : {}), startedAt: Date.now(),
      },
    })
    if (name === 'TodoWrite' && Array.isArray(input.todos)) {
      const todos = input.todos.map((t) => ({ content: String(t?.content || ''), status: t?.status || 'pending', activeForm: String(t?.activeForm || t?.content || '') }))
      this.saveTodos(todos)
    }
    // TaskUpdate de Claude Code : appliqué au panneau des tâches dès l'appel.
    if (name === 'TaskUpdate') this.applyTaskUpdate(input)
  }

  saveTodos(todos) {
    try { this.sessions.updateSession(this.sessionId, { todos }) } catch { /* noop */ }
    this.emit({ type: 'todos', todos })
  }

  currentTodos() {
    try {
      const list = this.sessions.getSession(this.sessionId)?.todos
      return Array.isArray(list) ? list.map((t) => ({ ...t })) : []
    } catch {
      return []
    }
  }

  /** TaskCreate réussi : la tâche (identifiant donné par Claude Code dans le résultat) rejoint le panneau. */
  applyTaskCreate(input, text) {
    const id = /Task #(\w+)/.exec(String(text || ''))?.[1]
    const subject = String(input?.subject || input?.content || '').trim()
    if (!id || !subject) return
    const todos = this.currentTodos().filter((t) => String(t.id) !== id)
    todos.push({ id, content: subject, description: String(input?.description || ''), status: 'pending', activeForm: String(input?.activeForm || subject), blockedBy: [], blocks: [] })
    this.saveTodos(todos)
  }

  applyTaskUpdate(input) {
    const id = String(input?.taskId ?? input?.id ?? '').replace(/^#/, '').trim()
    if (!id) return
    let todos = this.currentTodos()
    const i = todos.findIndex((t) => String(t.id) === id)
    if (i === -1) return
    if (input.status === 'deleted') {
      todos = todos.filter((t) => String(t.id) !== id).map((t) => ({
        ...t,
        blockedBy: (t.blockedBy || []).filter((x) => String(x) !== id),
        blocks: (t.blocks || []).filter((x) => String(x) !== id),
      }))
    } else {
      const t = { ...todos[i] }
      if (['pending', 'in_progress', 'completed'].includes(input.status)) t.status = input.status
      if (typeof input.subject === 'string' && input.subject.trim()) t.content = input.subject.trim()
      if (typeof input.description === 'string') t.description = input.description
      if (typeof input.activeForm === 'string' && input.activeForm.trim()) t.activeForm = input.activeForm.trim()
      if (typeof input.owner === 'string') t.owner = input.owner
      const add = (list, more) => [...new Set([...(list || []), ...(Array.isArray(more) ? more.map(String) : [])])]
      t.blockedBy = add(t.blockedBy, input.addBlockedBy)
      t.blocks = add(t.blocks, input.addBlocks)
      todos[i] = t
    }
    this.saveTodos(todos)
  }

  setStatus(id, status) {
    const block = this.blocks.get(id)
    if (block && block.status !== status && (block.status === 'running' || block.status === 'waiting')) {
      this.emit({ type: 'tool_start', messageId: this.assistantId, block: { ...block, status } })
    }
  }

  toolEnd(result) {
    const id = result?.tool_use_id
    const block = id ? this.blocks.get(id) : null
    if (!block || (block.status !== 'running' && block.status !== 'waiting')) return
    const text = resultText(result.content)
    const status = this.denied.has(id) ? 'denied' : result.is_error ? 'error' : 'success'
    const display = this.display(block, text, status)
    if (block.name === 'TaskCreate' && status === 'success') this.applyTaskCreate(block.input, text)
    const ev = { type: 'tool_end', messageId: this.assistantId, id, status, output: clip(text), finishedAt: Date.now() }
    if (display) ev.display = display
    // Commande exécutée avec un code de sortie ≠ 0 : le rendu de la commande suffit.
    if (status === 'error' && !(display && 'exitCode' in display)) ev.error = clip(text, 2000)
    this.emit(ev)
  }

  display(block, text, status) {
    const fixed = this.displays.get(block.id)
    if (fixed) return fixed
    const { name, input = {} } = block
    const root = this.session.root
    if (name === 'Bash' || name === 'PowerShell') {
      if (status === 'denied') return null
      const exit = /(?:^|\n)(?:Error: )?Exit code:? (-?\d+)/.exec(text)
      const exitCode = exit ? Number(exit[1]) : status === 'success' ? 0 : null
      if (exitCode == null) return null
      return { command: String(input.command || ''), description: String(input.description || ''), output: clip(text), exitCode, timedOut: /timed out/i.test(text) && exitCode !== 0 }
    }
    if (status !== 'success') return null
    if (name === 'Agent') {
      const children = [...this.blocks.values()].filter((b) => b.parentId === block.id).length
      return { toolCalls: children, report: text }
    }
    if (name === 'TodoWrite' && Array.isArray(input.todos)) return { todos: input.todos }
    const file = editPath(input)
    const abs = file ? safePath(file, this.session.cwd) : null
    if (name === 'Read' && abs) return { path: abs, displayPath: displayPath(abs, root) }
    if (EDIT_TOOLS.has(name) && abs) {
      const snap = this.before.get(block.id)
      const known = snap || this.lastBefore.has(abs)
      const before = snap ? snap.text : this.lastBefore.get(abs) ?? null
      let after = projectEdit(name, input, before)
      if (after == null || after === before) after = readText(abs, SNAPSHOT_MAX)
      let diff = null
      if (known && after != null) diff = computeDiff(before ?? '', after)
      else if (this.previews.get(block.id)?.diff) diff = this.previews.get(block.id).diff
      else if (name === 'Edit') diff = computeDiff(String(input.old_string ?? ''), String(input.new_string ?? ''))
      const isNew = snap ? !snap.existed : /File created successfully/i.test(text)
      return { path: abs, displayPath: displayPath(abs, root), diff, isNew, ...(name === 'MultiEdit' ? { replacements: (input.edits || []).length } : {}) }
    }
    return null
  }

  // --- Permissions, questions, plan ------------------------------------------------------

  currentMode() {
    try {
      const mode = this.sessions.getSession(this.sessionId)?.mode
      if (MODES.includes(mode)) this.mode = mode
    } catch { /* noop */ }
    return this.mode
  }

  /** Mode d'avant le passage en plan (retenu en base, sinon pendant ce tour), à rétablir à l'approbation. */
  modeBeforePlan() {
    let saved = null
    try { saved = this.sessions.getSession(this.sessionId)?.state?.prePlanMode } catch { /* base indisponible */ }
    const mode = saved || this.prePlanMode
    return MODES.includes(mode) && mode !== 'plan' ? mode : 'default'
  }

  /** Nouveau mode : enregistré et diffusé (sauf s'il vient de l'utilisateur), transmis à Claude Code. */
  setMode(mode, { fromUser = false } = {}) {
    if (!MODES.includes(mode)) return
    const changed = mode !== this.mode
    if (changed && mode === 'plan') this.prePlanMode = this.mode
    this.mode = mode
    if (!fromUser && changed) {
      try { this.sessions.updateSession(this.sessionId, { mode }) } catch { /* noop */ }
      this.emit({ type: 'mode', mode })
      try { (this.deps.modeBus || require('../modeBus')).emitModeChange(this.sessionId, mode, 'engine') } catch { /* noop */ }
    }
    this.control({ subtype: 'set_permission_mode', mode })
  }

  rules() {
    let settings = this.settings
    try { settings = this.settingsStore.loadSettings?.() || settings } catch { /* réglages du tour */ }
    let sessionRules = []
    try { sessionRules = this.sessions.getSession(this.sessionId)?.allowRules || [] } catch { /* noop */ }
    try {
      return this.permissions.collectRules({ settings, root: this.session.root, sessionRules })
    } catch {
      return { allow: [...sessionRules], deny: [] }
    }
  }

  decide(tool, input) {
    const mode = this.currentMode()
    const file = EDIT_TOOLS.has(tool) ? editPath(input) : null
    // Mode plan : Claude Code écrit son plan dans ~/.claude/plans, seule écriture permise.
    if (mode === 'plan' && file) {
      const abs = safePath(file, this.session.cwd)
      if (abs && isInside(abs, path.join(CLAUDE_DIR, 'plans'))) return { behavior: 'allow', reason: '', suggestions: [] }
    }
    try {
      const ctx = { root: this.session.root, cwd: this.session.cwd, dirs: this.session.dirs || [], mode }
      const d = this.permissions.decide({ tool: UI_NAMES[tool] || tool, input, ctx, rules: this.rules() })
      if (d && ['allow', 'ask', 'deny'].includes(d.behavior)) return { reason: '', suggestions: [], ...d }
    } catch (err) {
      return { behavior: 'ask', reason: `Vérification des permissions impossible : ${err.message}`, suggestions: [] }
    }
    return { behavior: mode === 'bypassPermissions' ? 'allow' : 'ask', reason: '', suggestions: [] }
  }

  async request(kind, payload, toolUseId, auto) {
    const fn = this.interact?.[kind]
    if (typeof fn !== 'function') throw new Error('Aucun canal interactif pour demander à l’utilisateur.')
    const requestId = randomUUID()
    const req = { requestId, ...payload }
    if (toolUseId) this.setStatus(toolUseId, 'waiting')
    this.emit({ type: `${kind}_request`, ...req })
    const turnSignal = this.signal
    let response = null
    try {
      response = await new Promise((resolve, reject) => {
        let done = false
        const finish = (ok, value) => {
          if (done) return
          done = true
          turnSignal.removeEventListener('abort', onAbort)
          auto?.signal.removeEventListener('abort', onAuto)
          if (ok) resolve(value)
          else reject(value)
        }
        function onAbort() { finish(false, new Error('Tour interrompu.')) }
        function onAuto() {
          const reason = auto.signal.reason
          if (reason instanceof Error) finish(false, reason)
          else finish(true, reason)
        }
        if (turnSignal.aborted) return onAbort()
        if (auto?.signal.aborted) return onAuto()
        turnSignal.addEventListener('abort', onAbort, { once: true })
        auto?.signal.addEventListener('abort', onAuto, { once: true })
        Promise.resolve()
          .then(() => fn(req, auto ? { signal: auto.signal } : {}))
          .then((v) => finish(true, v), (e) => finish(false, e))
      })
    } finally {
      this.emit({ type: 'request_resolved', requestId, response })
    }
    if (toolUseId) this.setStatus(toolUseId, 'running')
    return response
  }

  /** Demande can_use_tool de Claude Code → réponse { behavior, ... }. */
  async permissionFor(req, auto) {
    const tool = String(req.tool_name || '')
    const input = req.input && typeof req.input === 'object' ? req.input : {}
    const toolUseId = typeof req.tool_use_id === 'string' ? req.tool_use_id : null
    if (toolUseId && !this.blocks.has(toolUseId)) this.toolStart({ id: toolUseId, name: tool, input }, null)

    if (tool === 'AskUserQuestion') {
      const questions = Array.isArray(input.questions) ? input.questions : []
      const response = await this.request('question', { toolUseId, questions }, toolUseId, auto)
      const given = response?.answers && typeof response.answers === 'object' ? response.answers : {}
      const answers = {}
      for (const [q, a] of Object.entries(given)) answers[q] = Array.isArray(a) ? a.map(String).join(', ') : String(a ?? '')
      if (toolUseId) this.displays.set(toolUseId, { questions, answers: given })
      return { behavior: 'allow', updatedInput: { ...input, answers } }
    }

    if (tool === 'ExitPlanMode') {
      let plan = typeof input.plan === 'string' ? input.plan : ''
      if (!plan && typeof input.planFilePath === 'string') plan = readText(input.planFilePath, PLAN_FILE_MAX) || ''
      const response = (await this.request('plan', { toolUseId, plan }, toolUseId, auto)) || {}
      const feedback = typeof response.feedback === 'string' ? response.feedback.trim() : ''
      if (response.approved) {
        const mode = MODES.includes(response.mode) && response.mode !== 'plan' ? response.mode : this.modeBeforePlan()
        if (toolUseId) this.displays.set(toolUseId, { plan, approved: true, mode, ...(feedback ? { feedback } : {}) })
        this.setMode(mode)
        // Une approbation n'a pas de message propre : le commentaire voyage avec le plan approuvé.
        const updatedInput = feedback && typeof input.plan === 'string'
          ? { ...input, plan: `${input.plan}\n\n## User feedback on the plan (take it into account while implementing)\n${feedback}` }
          : input
        return { behavior: 'allow', updatedInput }
      }
      if (toolUseId) {
        this.displays.set(toolUseId, { plan, approved: false, feedback })
        this.denied.add(toolUseId)
      }
      return { behavior: 'deny', message: `The user doesn't want to proceed with this plan yet.${feedback ? ` Feedback: ${feedback}` : ''} Stay in plan mode, revise the plan and present it again with ExitPlanMode.` }
    }

    const d = this.decide(tool, input)
    if (d.behavior === 'allow') return { behavior: 'allow', updatedInput: input }
    if (d.behavior === 'deny') {
      if (toolUseId) this.denied.add(toolUseId)
      return { behavior: 'deny', message: d.message || d.reason || 'Permission denied by the HectorLLM rules.' }
    }

    const uiName = UI_NAMES[tool] || tool
    const preview = this.preview(tool, input)
    if (toolUseId && preview) this.previews.set(toolUseId, preview)
    const response = await this.request('permission', {
      toolUseId, tool: uiName, label: LABELS[uiName] || uiName, input, preview,
      reason: d.reason || 'Claude Code demande votre autorisation.',
      suggestions: Array.isArray(d.suggestions) ? d.suggestions : [],
    }, toolUseId, auto)
    if (response?.auto === true) {
      // Résolue d'office par un changement de mode.
      if (response.decision === 'allow') return { behavior: 'allow', updatedInput: input }
      if (toolUseId) this.denied.add(toolUseId)
      return { behavior: 'deny', message: this.decide(tool, input).message || 'Permission denied after a permission mode change.' }
    }
    if (response?.decision === 'allow') {
      this.applyPermissionResponse(response)
      return { behavior: 'allow', updatedInput: input }
    }
    if (toolUseId) this.denied.add(toolUseId)
    const feedback = typeof response?.feedback === 'string' ? response.feedback.trim() : ''
    if (feedback) return { behavior: 'deny', message: `${REJECTED} To tell you how to proceed, the user said:\n${feedback}` }
    // Refus sans consigne : le tour s'arrête et attend l'utilisateur (comme dans Claude Code).
    this.stoppedByUser = true
    return { behavior: 'deny', message: `${REJECTED} STOP what you are doing and wait for the user to tell you how to proceed.`, interrupt: true }
  }

  applyPermissionResponse(response) {
    const rule = typeof response.rule === 'string' ? response.rule.trim() : ''
    if (rule) {
      let valid = true
      try { this.permissions.parseRule?.(rule) } catch { valid = false }
      if (valid && response.scope === 'project') this.addProjectRule(rule)
      else if (valid) this.addSessionRule(rule)
    }
    if (typeof response.mode === 'string' && MODES.includes(response.mode)) this.setMode(response.mode)
  }

  addSessionRule(rule) {
    try {
      const rules = this.sessions.getSession(this.sessionId)?.allowRules || []
      if (!rules.includes(rule)) this.sessions.updateSession(this.sessionId, { allowRules: [...rules, rule] })
    } catch { /* noop */ }
  }

  addProjectRule(rule) {
    try {
      const current = this.settingsStore.loadSettings()
      const code = current.code || {}
      const key = normalizeInputPath(this.session.root)
      const projectRules = { ...(code.projectRules || {}) }
      const allow = projectRules[key]?.allow || []
      if (!allow.includes(rule)) projectRules[key] = { ...(projectRules[key] || {}), allow: [...allow, rule] }
      this.settingsStore.saveSettings({ code: { ...code, projectRules } })
    } catch (err) {
      this.notice('warn', `Règle de projet non enregistrée (${err.message}) : elle s’applique à cette session seulement.`)
      this.addSessionRule(rule)
    }
  }

  preview(tool, input) {
    if (tool === 'Bash' || tool === 'PowerShell') {
      const shell = tool === 'Bash' ? 'bash' : 'powershell'
      let danger = null
      try { danger = this.permissions.classifyCommand(String(input.command || ''), shell).danger } catch { /* noop */ }
      return { type: 'command', shell, command: String(input.command || ''), description: String(input.description || ''), danger }
    }
    if (EDIT_TOOLS.has(tool)) {
      const file = editPath(input)
      const abs = file ? safePath(file, this.session.cwd) : null
      if (!abs) return null
      const before = readText(abs, SNAPSHOT_MAX)
      const after = projectEdit(tool, input, before)
      const diff = after != null
        ? computeDiff(before ?? '', after)
        : tool === 'Edit' ? computeDiff(String(input.old_string ?? ''), String(input.new_string ?? '')) : null
      return { type: 'diff', path: abs, displayPath: displayPath(abs, this.session.root), isNew: before == null && !fs.existsSync(abs), diff }
    }
    if (tool === 'WebFetch' && typeof input.url === 'string') {
      let domain = ''
      try { domain = new URL(input.url).hostname } catch { /* noop */ }
      return { type: 'fetch', url: input.url, domain }
    }
    return null
  }

  /** Changement de mode par l'utilisateur pendant le tour (spec §25). */
  onModeChange({ mode, source }) {
    if (source === 'engine' || !MODES.includes(mode)) return
    this.setMode(mode, { fromUser: true })
    for (const entry of this.asks.values()) {
      if (!entry.tool || entry.tool === 'AskUserQuestion' || entry.tool === 'ExitPlanMode') continue
      const d = this.decide(entry.tool, entry.input)
      if (d.behavior === 'allow') entry.auto.abort({ decision: 'allow', auto: true, reason: 'mode', mode })
      else if (d.behavior === 'deny') entry.auto.abort({ decision: 'deny', auto: true, reason: 'mode', mode })
    }
  }

  // --- Sauvegardes (hook PreToolUse) ----------------------------------------------------

  onHook(payload) {
    if (payload?.hook_event_name && payload.hook_event_name !== 'PreToolUse') return {}
    const file = editPath(payload?.tool_input)
    const abs = file ? safePath(file, payload.cwd || this.session.cwd) : null
    if (!abs || isInside(abs, CLAUDE_DIR)) return {}
    let existed = false
    let content = null
    try {
      const st = fs.statSync(abs)
      existed = st.isFile()
      if (existed && st.size <= SNAPSHOT_MAX) content = fs.readFileSync(abs)
    } catch { /* fichier absent : il sera créé */ }
    const text = existed && content ? content.toString('utf8') : null
    if (typeof payload.tool_use_id === 'string') this.before.set(payload.tool_use_id, { text, existed })
    this.lastBefore.set(abs, text)
    // Trop gros pour être sauvegardé : pas de point de restauration (fichier laissé tel quel).
    if (existed && content === null) return {}
    try {
      this.sessions.addSnapshot({ sessionId: this.sessionId, messageId: this.input.userMessageId, path: abs, existed, content })
    } catch { /* noop */ }
    return {}
  }

  // --- Flux de Claude Code ---------------------------------------------------------------

  send(obj) {
    if (!this.stdinOpen || !this.child) return
    try { this.child.stdin.write(JSON.stringify(obj) + '\n') } catch { /* processus terminé */ }
  }

  control(request) {
    this.send({ type: 'control_request', request_id: randomUUID(), request })
  }

  endInput() {
    if (!this.stdinOpen) return
    this.stdinOpen = false
    try { this.child.stdin.end() } catch { /* noop */ }
  }

  async onControlRequest(msg) {
    const id = msg.request_id
    const req = msg.request || {}
    if (req.subtype !== 'can_use_tool') {
      this.send({ type: 'control_response', response: { subtype: 'error', request_id: id, error: `Unsupported control request: ${req.subtype}` } })
      return
    }
    const auto = new AbortController()
    this.asks.set(id, { auto, tool: String(req.tool_name || ''), input: req.input || {} })
    let response
    try {
      response = await this.permissionFor(req, auto)
    } catch (err) {
      response = { behavior: 'deny', message: `HectorLLM could not ask the user (${err?.message || err}).` }
    } finally {
      this.asks.delete(id)
    }
    this.send({ type: 'control_response', response: { subtype: 'success', request_id: id, response } })
  }

  handle(msg) {
    if (!msg || typeof msg !== 'object') return
    if (msg.type === 'control_request') {
      this.onControlRequest(msg).catch(() => {})
      return
    }
    if (msg.type === 'control_cancel_request') {
      this.asks.get(msg.request_id)?.auto.abort(new Error('Demande annulée par Claude Code.'))
      return
    }
    if (msg.type === 'control_response' || msg.type === 'keep_alive') return
    if (typeof msg.session_id === 'string' && msg.session_id && msg.session_id !== this.externalId) {
      this.externalId = msg.session_id
      try { this.sessions.updateSession(this.sessionId, { externalSessionId: msg.session_id, externalResumeAt: null }) } catch { /* noop */ }
    }
    const parent = msg.parent_tool_use_id || null
    if (!parent && typeof msg.uuid === 'string' && (msg.type === 'assistant' || msg.type === 'user')) this.lastUuid = msg.uuid
    switch (msg.type) {
      case 'system':
        if (msg.subtype === 'init') {
          this.initSeen = true
          if (msg.model) this.model = msg.model
        } else if (msg.subtype === 'api_retry') {
          this.notice('warn', `Claude Code réessaie la requête${msg.attempt ? ` (tentative ${msg.attempt}${msg.max_retries ? `/${msg.max_retries}` : ''})` : ''}.`)
        } else if (msg.subtype === 'compact_boundary') {
          const pre = msg.compact_metadata?.pre_tokens
          this.notice('info', `Claude Code a compacté son contexte${Number.isFinite(pre) ? ` (${pre.toLocaleString('fr-FR')} jetons auparavant)` : ''}.`)
        }
        break
      case 'stream_event': {
        if (parent) break // texte des sous-agents : non diffusé (leurs appels d'outils le sont)
        const e = msg.event || {}
        if (e.type === 'message_start') {
          if (e.message?.id) this.streamed.add(e.message.id)
          if (e.message?.usage) this.lastUsage = { ...e.message.usage }
        } else if (e.type === 'content_block_delta') {
          if (e.delta?.type === 'text_delta') { this.closeThink(); this.token(e.delta.text) }
          else if (e.delta?.type === 'thinking_delta' && e.delta.thinking) { this.openThink(); this.token(e.delta.thinking) }
        } else if (e.type === 'content_block_start' && e.content_block?.type !== 'thinking') {
          this.closeThink()
        } else if (e.type === 'message_delta' && e.usage) {
          this.lastUsage = { ...(this.lastUsage || {}), ...Object.fromEntries(Object.entries(e.usage).filter(([, v]) => v != null)) }
        }
        break
      }
      case 'assistant': {
        const m = msg.message || {}
        // Erreur d'API rendue par Claude Code sous forme de message (connexion expirée,
        // limite d'utilisation…) : pas une réponse, elle sert à qualifier l'erreur du tour.
        if (msg.error || msg.is_api_error_message) {
          const text = (Array.isArray(m.content) ? m.content : []).filter((b) => b?.type === 'text').map((b) => b.text).join('\n')
          this.apiError = { kind: String(msg.error || 'unknown'), text }
          break
        }
        const streamed = !!m.id && this.streamed.has(m.id)
        for (const b of Array.isArray(m.content) ? m.content : []) {
          if (b?.type === 'tool_use') { if (!parent) this.closeThink(); this.toolStart(b, parent) }
          else if (!parent && !streamed && b?.type === 'text' && b.text) { this.closeThink(); this.token(b.text) }
          else if (!parent && !streamed && b?.type === 'thinking' && b.thinking) { this.openThink(); this.token(b.thinking) }
        }
        if (!parent && !streamed && m.usage) this.lastUsage = { ...m.usage }
        break
      }
      case 'user': {
        const content = msg.message?.content
        if (Array.isArray(content)) for (const b of content) if (b?.type === 'tool_result') this.toolEnd(b)
        break
      }
      case 'result':
        this.result = msg
        // Tour terminé : fin de l'entrée, Claude Code se ferme.
        this.endInput()
        break
      default:
        break
    }
  }

  // --- Tour ------------------------------------------------------------------------------

  command() {
    if (this.deps.command) return this.deps.command // tests : { file, args }
    const file = findClaudeCode(this.settings)
    if (!file) throw new Error(NOT_INSTALLED)
    return { file, args: [] }
  }

  /** Fichier de réglages du tour : hook HTTP de sauvegarde et règles de refus d'Hector Code. */
  writeSettings(hook) {
    const deny = (this.rules().deny || []).filter((r) => typeof r === 'string' && r.trim())
    const settings = {
      hooks: {
        PreToolUse: [{
          matcher: 'Edit|Write|MultiEdit|NotebookEdit',
          hooks: [{ type: 'http', url: hook.url, headers: { 'X-Hector-Token': hook.token }, timeout: 30 }],
        }],
      },
      ...(deny.length ? { permissions: { deny } } : {}),
    }
    const file = path.join(os.tmpdir(), `hector-claude-${randomUUID()}.json`)
    fs.writeFileSync(file, JSON.stringify(settings), { mode: 0o600 })
    return file
  }

  args(settingsFile, resume) {
    const mode = MODES.includes(this.mode) ? this.mode : 'default'
    const args = [
      '-p', '--input-format', 'stream-json', '--output-format', 'stream-json', '--verbose', '--include-partial-messages',
      '--permission-mode', mode, '--permission-prompt-tool', 'stdio', '--settings', settingsFile,
    ]
    if (resume?.id) {
      args.push('--resume', resume.id)
      if (resume.at) args.push(`--resume-session-at=${resume.at}`, '--fork-session')
    }
    const model = modelArg(this.session.model)
    if (model) args.push('--model', model)
    for (const d of this.session.dirs || []) if (d && !isInside(d, this.session.root)) args.push('--add-dir', d)
    return args
  }

  spawnOnce(settingsFile, text, attachments, resume) {
    return new Promise((resolve) => {
      let base
      try { base = this.command() } catch (err) { return resolve({ error: err.message }) }
      const spec = launchSpec(base.file, [...(base.args || []), ...this.args(settingsFile, resume)])
      let child
      try {
        child = spawn(spec.command, spec.args, {
          cwd: this.session.cwd || this.session.root,
          env: claudeEnv(this.deps.env || {}),
          stdio: ['pipe', 'pipe', 'pipe'],
          windowsHide: true,
          windowsVerbatimArguments: spec.verbatim,
        })
      } catch (err) {
        return resolve({ error: `Impossible de lancer Claude Code : ${err.message}` })
      }
      this.child = child
      this.stdinOpen = true
      this.initSeen = false
      this.result = null
      let stderr = ''
      let buffer = ''
      let killTimer = null
      const kill = () => {
        const killTree = this.deps.killTree || require('../tools/shell').killTree
        Promise.resolve()
          .then(() => killTree(child))
          .catch(() => { try { child.kill() } catch { /* noop */ } })
      }
      child.stdin.on('error', () => { this.stdinOpen = false })
      child.stdout.setEncoding('utf8')
      child.stdout.on('data', (chunk) => {
        buffer += chunk
        let i
        while ((i = buffer.indexOf('\n')) >= 0) {
          const line = buffer.slice(0, i).trim()
          buffer = buffer.slice(i + 1)
          if (!line) continue
          let msg
          try { msg = JSON.parse(line) } catch { continue }
          this.handle(msg)
          if (msg.type === 'result' && !killTimer) {
            // Sortie attendue juste après le résultat ; sinon le processus est arrêté.
            killTimer = setTimeout(kill, EXIT_GRACE_MS)
            killTimer.unref?.()
          }
        }
      })
      child.stderr.setEncoding('utf8')
      child.stderr.on('data', (c) => { stderr = (stderr + c).slice(-8000) })
      const onAbort = () => {
        // Interruption propre (comme le SDK), puis arrêt forcé si Claude Code tarde.
        this.control({ subtype: 'interrupt' })
        for (const entry of this.asks.values()) entry.auto.abort(new Error('Tour interrompu.'))
        clearTimeout(killTimer)
        killTimer = setTimeout(() => { this.endInput(); kill() }, KILL_GRACE_MS)
        killTimer.unref?.()
      }
      if (this.signal.aborted) onAbort()
      else this.signal.addEventListener('abort', onAbort, { once: true })
      child.on('error', (err) => {
        this.signal.removeEventListener('abort', onAbort)
        clearTimeout(killTimer)
        this.stdinOpen = false
        resolve({ error: `Claude Code n’a pas pu démarrer : ${err.message}` })
      })
      child.on('close', (code) => {
        this.signal.removeEventListener('abort', onAbort)
        clearTimeout(killTimer)
        this.stdinOpen = false
        if (buffer.trim()) { try { this.handle(JSON.parse(buffer.trim())) } catch { /* ligne incomplète */ } }
        const stale = !!resume?.id && !this.initSeen && /no conversation found|session .*not found|could not find .*session/i.test(stderr)
        resolve({ code, stderr, staleResume: stale })
      })
      // Comme le SDK : initialisation du protocole de contrôle, puis le message utilisateur.
      // L'entrée reste ouverte (permissions, interruption, changement de mode) jusqu'au résultat.
      this.control({ subtype: 'initialize' })
      // Chemins des images jointes (fichier d'origine ou image collée enregistrée) : comme
      // pour le moteur hector (codeSession.userMessage), le modèle peut agir sur le fichier.
      const note = this.sessions.attachmentNote?.(attachments) || ''
      const said = note ? (text ? `${text}\n\n${note}` : note) : text
      const content = [...(said ? [{ type: 'text', text: said }] : []), ...attachments.map(imageBlock).filter(Boolean)]
      this.send({ type: 'user', session_id: '', message: { role: 'user', content }, parent_tool_use_id: null })
    })
  }

  async run() {
    this.sessionId = this.opts.sessionId
    this.session = this.sessions.getSession(this.sessionId)
    if (!this.session) return { status: 'error', error: 'Session introuvable.' }
    this.mode = MODES.includes(this.session.mode) ? this.session.mode : 'default'
    if (!this.deps.command && !findClaudeCode(this.settings)) return { status: 'error', error: NOT_INSTALLED }
    const userMessageId = this.input.userMessageId || randomUUID()
    this.assistantId = this.input.assistantMessageId || randomUUID()
    this.input = { ...this.input, userMessageId }
    this.externalId = this.session.externalSessionId || null

    const text = typeof this.input.text === 'string' ? this.input.text : ''
    const kind = this.input.kind === 'command' ? 'command' : 'prompt'
    const attachments = (Array.isArray(this.input.images) ? this.input.images : []).filter((a) => typeof a?.dataUrl === 'string')
    const display = typeof this.input.display === 'string' ? this.input.display : null
    const userMsg = this.sessions.addMessage({ id: userMessageId, sessionId: this.sessionId, role: 'user', kind, content: text, display, attachments })
    this.emit({
      type: 'turn_start',
      turnId: this.opts.turnId || userMessageId,
      userMessage: { id: userMessageId, role: 'user', kind, content: text, display, attachments, createdAt: userMsg?.createdAt ?? Date.now() },
      assistantMessageId: this.assistantId,
    })
    this.sessions.addMessage({ id: this.assistantId, sessionId: this.sessionId, role: 'assistant', kind: 'turn', content: '', blocks: [], history: [] })

    const hook = await createHookServer((payload) => this.onHook(payload))
    const unsubscribe = (this.deps.modeBus || require('../modeBus')).onModeChange(this.sessionId, (evt) => this.onModeChange(evt))
    let settingsFile = null
    try {
      settingsFile = this.writeSettings(hook)
      const resume = this.externalId ? { id: this.externalId, at: this.session.externalResumeAt || null } : null
      let outcome = await this.spawnOnce(settingsFile, text, attachments, resume)
      // Session Claude Code introuvable (supprimée, autre machine) : nouvelle session.
      if (outcome.staleResume && !this.signal.aborted) {
        this.externalId = null
        try { this.sessions.updateSession(this.sessionId, { externalSessionId: null, externalResumeAt: null }) } catch { /* noop */ }
        this.notice('warn', 'La session Claude Code précédente est introuvable : une nouvelle session commence (le contexte précédent n’est pas repris).')
        outcome = await this.spawnOnce(settingsFile, text, attachments, null)
      }
      return this.finish(outcome)
    } finally {
      unsubscribe()
      hook.close()
      if (settingsFile) { try { fs.rmSync(settingsFile, { force: true }) } catch { /* noop */ } }
    }
  }

  finish(outcome) {
    this.closeThink()
    // Appels restés ouverts : interrompus, ou sans résultat.
    for (const [id, block] of this.blocks) {
      if (block.status === 'running' || block.status === 'waiting') {
        this.emit({ type: 'tool_end', messageId: this.assistantId, id, status: 'cancelled', output: '', finishedAt: Date.now() })
      }
    }
    const r = this.result
    const u = this.lastUsage || r?.usage
    if (u) {
      const promptTokens = (u.input_tokens || 0) + (u.cache_read_input_tokens || 0) + (u.cache_creation_input_tokens || 0)
      const completionTokens = u.output_tokens || 0
      let contextLength = contextFor(this.model || this.session.model)
      for (const [name, mu] of Object.entries(r?.modelUsage || {})) {
        if (Number.isFinite(mu?.contextWindow) && mu.contextWindow > 0 && (!this.model || name === this.model)) contextLength = mu.contextWindow
      }
      this.emit({ type: 'usage', promptTokens, completionTokens, totalTokens: promptTokens + completionTokens, contextLength })
      try { this.sessions.updateSession(this.sessionId, { tokenCount: promptTokens + completionTokens }) } catch { /* noop */ }
    }
    if (!this.content && typeof r?.result === 'string' && r.result && !r.is_error) this.token(r.result)
    const externalId = this.externalId && this.lastUuid ? `${this.externalId}:${this.lastUuid}` : null
    this.persist(externalId ? { externalId } : {})

    const fail = (error) => {
      try { this.sessions.updateMessage(this.sessionId, this.assistantId, { error }) } catch { /* noop */ }
      return { status: 'error', error }
    }
    if (this.signal.aborted) return { status: 'interrupted' }
    if (outcome.error) return fail(outcome.error)
    if (this.stoppedByUser) return { status: 'completed' }
    if (this.apiError || (r && (r.is_error || (r.subtype && r.subtype !== 'success')))) {
      const kind = this.apiError?.kind || ''
      const detail = String(this.apiError?.text || (typeof r?.result === 'string' && r.result) || (Array.isArray(r?.errors) && r.errors.join(' ')) || r?.subtype || '').trim()
      if (kind === 'authentication_failed' || /api key|authenticat|log ?in|credential|oauth/i.test(detail)) return fail(NOT_LOGGED_IN)
      if (kind === 'rate_limit') return fail(`Limite d’utilisation de votre compte Claude atteinte : ${detail || 'réessayez plus tard'}.`)
      if (kind === 'billing_error') return fail(`Problème d’abonnement ou de facturation côté Claude : ${detail || 'vérifiez votre compte'}.`)
      if (r?.subtype === 'error_max_turns') return fail('Claude Code s’est arrêté : nombre maximal d’étapes atteint.')
      return fail(`Claude Code a signalé une erreur : ${detail.slice(0, 500) || 'erreur inconnue'}`)
    }
    if (!r) {
      const err = String(outcome.stderr || '').trim()
      if (/unknown option|unknown argument/i.test(err)) {
        return fail(`Cette version de Claude Code ne reconnaît pas une option utilisée par HectorLLM : mettez-la à jour (« claude update »). ${err.slice(-300)}`)
      }
      if (/api key|not logged in|log ?in|authenticat/i.test(err)) return fail(NOT_LOGGED_IN)
      return fail(`Claude Code s’est arrêté sans résultat (code ${outcome.code ?? '?'}).${err ? ' ' + err.slice(-400) : ''}`)
    }
    return { status: 'completed' }
  }
}

const NOT_INSTALLED = 'Claude Code n’est pas installé sur cette machine : installez-le (https://code.claude.com/docs/en/setup), connectez-vous avec votre abonnement, puis réessayez.'
const NOT_LOGGED_IN = 'Claude Code n’est pas connecté à votre compte (ou la connexion a expiré) : reconnectez-vous avec « Se connecter » dans le choix du moteur, ou « claude auth login » dans un terminal.'

/**
 * Tour d'une session « Claude Code · abonnement ». Même contrat que engine.runTurn.
 * @param {{ sessionId, settings, input: { userMessageId, assistantMessageId, text, display, kind, images },
 *           signal?, emit?, interact?, turnId?, deps? }} opts
 *   deps (tests) : command { file, args }, sessions, permissions, settingsStore, modeBus, killTree, env
 * @returns {Promise<{ status: 'completed'|'interrupted'|'error', error?: string }>}
 */
async function runClaudeCodeTurn(opts) {
  const turn = new ClaudeCodeTurn(opts || {})
  try {
    return await turn.run()
  } catch (err) {
    if (turn.signal.aborted) return { status: 'interrupted' }
    return { status: 'error', error: err?.message || String(err) }
  }
}

/**
 * Point de reprise après un retour arrière de la conversation au message `messageId`
 * (liste des messages AVANT le retour arrière) : champs de session à enregistrer.
 * Aucun tour conservé avec un point connu : nouvelle session Claude Code.
 */
function resumePointBefore(messages, messageId) {
  const target = messages.find((m) => m.id === messageId)
  if (!target) return null
  const prev = messages
    .filter((m) => m.seq < target.seq && m.role === 'assistant' && typeof m.externalId === 'string' && m.externalId.includes(':'))
    .pop()
  if (!prev) return { externalSessionId: null, externalResumeAt: null }
  const i = prev.externalId.indexOf(':')
  return { externalSessionId: prev.externalId.slice(0, i), externalResumeAt: prev.externalId.slice(i + 1) }
}

module.exports = { runClaudeCodeTurn, resumePointBefore, modelArg, isValidModel, contextFor, launchSpec, ClaudeCodeTurn }
