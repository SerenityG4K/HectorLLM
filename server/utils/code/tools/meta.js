'use strict'

// Outils « méta » de Hector Code : ils n'agissent ni sur le disque ni sur les
// processus, mais sur le déroulé du travail (liste de tâches, sous-agents et messages
// aux sous-agents, questions à l'utilisateur, entrée et sortie du mode plan). Le moteur fournit ctx.todos,
// ctx.runSubagent et ctx.interact (voir engine.js).

const STATUSES = ['pending', 'in_progress', 'completed']

// --- TodoWrite -------------------------------------------------------------------------

const TODO_DESCRIPTION = `Create and manage a structured task list for the current coding session. It helps you track progress, organize complex tasks and show the user that you are thorough. The user sees this list live.

When to use it (use it proactively):
1. Complex multi-step tasks: 3 or more distinct steps or actions.
2. Non-trivial tasks that need careful planning or several operations.
3. The user explicitly asks for a todo list.
4. The user gives several tasks (numbered or comma-separated).
5. After receiving new instructions: capture the requirements as todos immediately.
6. When you start a task: mark it in_progress BEFORE beginning. Ideally exactly one task is in_progress at a time.
7. When you finish a task: mark it completed immediately and add any follow-up task you discovered.

When NOT to use it:
- A single, straightforward task, or something that takes fewer than 3 trivial steps.
- Purely conversational or informational requests.

Task states:
- pending: not started yet
- in_progress: currently being worked on (exactly one at a time)
- completed: finished successfully

Rules:
- Each call REPLACES the whole list: always send every task, with its current status.
- Mark tasks completed as soon as they are done; do not batch completions.
- Only mark a task completed when it is FULLY done. If tests fail, the implementation is partial or you hit an unresolved error, keep it in_progress and add a new task describing what must be resolved.
- Remove tasks that are no longer relevant.
- content is the imperative form ("Run the tests"); activeForm is the present continuous form shown while the task is in progress ("Running the tests").

Example: the user asks "Add a dark mode toggle to the settings page, then run the tests and the build". Create: 1) Add the toggle component to the settings page, 2) Add dark mode state management, 3) Implement the dark theme styles, 4) Run the tests and fix any failure, 5) Run the build and fix any error. Then mark the first one in_progress and start working.`

const STATUS_SYNONYMS = {
  todo: 'pending', 'to do': 'pending', open: 'pending', not_started: 'pending', notstarted: 'pending', planned: 'pending', waiting: 'pending', new: 'pending',
  doing: 'in_progress', active: 'in_progress', started: 'in_progress', working: 'in_progress', current: 'in_progress', ongoing: 'in_progress', wip: 'in_progress', progress: 'in_progress', inprogress: 'in_progress',
  done: 'completed', complete: 'completed', finished: 'completed', success: 'completed', succeeded: 'completed', resolved: 'completed', closed: 'completed', ok: 'completed',
}

function todoStatus(value) {
  const s = String(value ?? '').trim().toLowerCase().replace(/[\s-]+/g, '_')
  if (STATUSES.includes(s)) return s
  return STATUS_SYNONYMS[s] || STATUS_SYNONYMS[s.replace(/_/g, '')] || STATUS_SYNONYMS[s.replace(/_/g, ' ')] || value
}

/** Tolérance avant validation : tâches en simple texte, statuts synonymes, activeForm absent. */
function normalizeTodos(args) {
  let list = args.todos
  if (!Array.isArray(list)) return args
  list = list.map((item) => {
    if (typeof item === 'string') return { content: item, status: 'pending' }
    if (!item || typeof item !== 'object') return item
    const out = { ...item }
    // Appelé avant ET après le renommage des clés : un « state » brut sera renommé ensuite.
    if (out.status !== undefined) out.status = todoStatus(out.status)
    else if (out.state === undefined && out.Status === undefined) out.status = 'pending'
    if (typeof out.content === 'string') out.content = out.content.trim()
    if (typeof out.activeForm === 'string') out.activeForm = out.activeForm.trim()
    if (!out.activeForm) delete out.activeForm
    return out
  })
  return { ...args, todos: list }
}

const TodoWrite = {
  name: 'TodoWrite',
  label: 'Liste de tâches',
  kind: 'meta',
  readOnly: true,
  // Remplacé par TaskCreate / TaskGet / TaskList / TaskUpdate quand code.taskTools vaut 'tasks'.
  enabled: (env) => env?.code?.taskTools !== 'tasks',
  description: TODO_DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      todos: {
        type: 'array',
        description: 'The complete updated todo list (replaces the previous one).',
        items: {
          type: 'object',
          properties: {
            content: { type: 'string', minLength: 1, description: 'The task, in imperative form ("Fix the login bug").' },
            status: { type: 'string', enum: STATUSES },
            activeForm: { type: 'string', description: 'Present continuous form shown while in progress ("Fixing the login bug").' },
          },
          required: ['content', 'status'],
          additionalProperties: false,
        },
      },
    },
    required: ['todos'],
    additionalProperties: false,
  },
  aliases: { tasks: 'todos', items: 'todos', todo_list: 'todos', todoList: 'todos', list: 'todos', todo: 'todos' },
  normalize: normalizeTodos,
  async execute(input, ctx) {
    const todos = input.todos.map((t) => ({ content: t.content, status: t.status, activeForm: t.activeForm || t.content }))
    ctx.todos.set(todos)
    let output = 'Todos have been modified successfully. Ensure that you continue to use the todo list to track your progress. Please proceed with the current tasks if applicable'
    // Gros modèle (utils/modelSize) : la confirmation seule, sans étape suivante dictée.
    if (ctx.promptProfile === 'large') return { output, display: { todos } }
    const remaining = todos.filter((t) => t.status !== 'completed').length
    const active = todos.filter((t) => t.status === 'in_progress').length
    if (remaining && active !== 1) {
      output += `\n\nNote: ${active} tasks are in_progress while ${remaining} are not completed. Keep exactly one task in_progress: the one you are working on now.`
    } else if (remaining) {
      // Étape suivante au point de décision : un petit modèle suit ce qu'il lit ici.
      output += `\n\nNow work on: ${todos.find((t) => t.status === 'in_progress').content}`
    } else if (todos.length) {
      output += '\n\nAll todos are completed. If the work is verified, write your final report now.'
    }
    return { output, display: { todos } }
  },
}

// --- Agent (anciennement Task) ---------------------------------------------------------------

const DEFAULT_AGENT = 'general-purpose'

function describeAgents(agents) {
  return agents.map((a) => {
    const tools = Array.isArray(a.tools) && a.tools.length ? a.tools.join(', ') : 'all tools except Agent'
    return `- ${a.name}: ${String(a.description || '').trim() || 'Custom agent.'} (Tools: ${tools})`
  }).join('\n')
}

// Section « When to use » de l'outil Agent de Claude Code (mêmes mots ; le coût est ici du
// temps de modèle plutôt que des jetons facturés). Commune aux deux versions.
const WHEN_TO_USE_AGENT = `When to use:
A fresh agent costs more than it looks. It knows only what you put in the prompt, and you see only the summary it sends back — both handoffs drop detail, and neither of you can tell what the other missed. You can't watch it work, only wait or cancel. Its mistakes come back in the same confident register as its findings, and an agent handed your hypothesis tends to return it confirmed. Several at once spend model time the user didn't ask for (with a local model they run one after another). Weigh that time against the accuracy it buys: the user waits for agents you did not need, and waits again for work you redo because you skipped one.

Reach for this when you have independent work to hand off, when the user asks for a side quest that shouldn't block your main thread, or when answering would mean reading across several files — delegate that and you keep the conclusion, not the file dumps.

Do the work yourself when it is a handful of tool calls or a lookup whose target you already know; don't delegate a check you could run inline. Delegate review only when you want a read that isn't anchored on yours — then give it the code, not your conclusion. Once you've delegated something, don't also run it yourself; wait for the result. When in doubt, don't spawn.

When you do spawn one, brief it like the peer it is: state the goal and what you have already ruled out, point it at the files and docs worth reading instead of retyping them, and keep the scope explicit and narrow. That brief is the only context it will have, so it is your first lever on every cost above — and if you cannot write a clear one, you do not understand the task well enough to hand it off.`

function taskDescription(agents) {
  const list = agents?.length
    ? describeAgents(agents)
    : `- ${DEFAULT_AGENT}: General-purpose agent for researching complex questions, searching for code and executing multi-step tasks. (Tools: all tools except Agent)`
  return `Launch a new agent that handles a complex, multi-step task autonomously, with its own fresh context window.

Available agent types and the tools they have access to:
${list}

Set subagent_type to choose the agent (default: ${DEFAULT_AGENT}).

${WHEN_TO_USE_AGENT}
- Examples where an agent helps: open-ended searches across the codebase ("where is X handled?", "how does Y work?") that would take many searches and reads; independent research or analysis sub-tasks; a self-contained piece of work you can hand off.
- Examples where you do it yourself: reading a specific file path (Read); finding a specific definition like "class Foo" (Grep); searching within 2-3 known files (Read); tasks unrelated to the agent descriptions above.

Usage notes:
1. The agent runs until it finishes, then returns ONE final report to you. The user sees it only inside the Agent block of the transcript: give them the conclusions that matter yourself.
2. Each agent starts from scratch and cannot ask you follow-up questions. Your prompt must be a complete, self-contained task description: the goal, the relevant context and file paths, the constraints, and exactly what information the report must contain.
3. Tell the agent clearly whether it should write code or only research (search, read files, run read-only commands).
4. Its mistakes come back in the same confident register as its findings: verify critical claims (e.g. with Read) before acting on them or reporting them to the user.
5. run_in_background: true starts the agent and returns immediately with its agent ID; you are notified automatically (a <task-notification> with its report) when it finishes — do NOT poll it or sleep while waiting. Meanwhile, work on something that does not overlap with its task, or tell the user what you launched and end your reply. Never fabricate or predict a pending agent's results — the notification is never something you write yourself; if the user asks before it arrives, say it's still running. A background agent cannot ask the user for permission: anything that would need approval is refused (in Auto mode, the reviewer may allow an action that is safe and within the user's request), so give it read-only or pre-approved work.
6. Several Agent calls in the same message run at the same time, in the foreground: you get all their reports, and their permission requests are shown to the user one after the other. To run independent tasks in parallel while keeping the user able to approve what they need, send several Agent calls in a single message rather than running them in the background.
7. Every result includes the agent's ID. To give a finished (or running background) agent follow-up instructions with its context intact, use SendMessage with that ID (or with the name you gave it); a new Agent call starts from scratch.
8. isolation: "worktree" runs the agent in a temporary git worktree (an isolated copy of the repository): its changes do not touch your working tree, and the result tells you the worktree path and branch if it changed anything.`
}

/**
 * Version « gros modèle » (utils/modelSize) : le texte de la description de l'outil Agent de
 * Claude Code, tel qu'Anthropic l'écrit (décision de l'utilisateur du 18 déc. 2026), adapté à
 * Hector (pas de fork ; agents au premier plan par défaut ; un GPU local les fait tourner l'un
 * après l'autre).
 */
function taskDescriptionLarge(agents) {
  const list = agents?.length
    ? describeAgents(agents)
    : `- ${DEFAULT_AGENT}: General-purpose agent for researching complex questions, searching for code and executing multi-step tasks. (Tools: all tools except Agent)`
  return `Launch a new agent to handle complex, multi-step tasks. Each agent type has specific capabilities and tools available to it.

Available agent types and the tools they have access to:
${list}

Specify a subagent_type to select an agent (default: ${DEFAULT_AGENT}).

${WHEN_TO_USE_AGENT}

Never fabricate or predict a pending agent's results — the notification is never something you write yourself; if the user asks before it arrives, say it's still running.

- The agent's final report is not shown to the user (only inside the Agent block) — relay what matters.
- Use SendMessage with the agent's ID or name to continue a previously spawned agent with its context intact; a new Agent call starts fresh.
- \`run_in_background: true\` returns at once and you are notified with the report when the agent completes; meanwhile, don't poll it. A background agent cannot ask the user for approval, so give it read-only or already-allowed work. Several Agent calls in one message run at the same time in the foreground, and their approval requests reach the user.
- \`isolation: "worktree"\` gives the agent its own git worktree (an isolated copy of the repository).`
}

function taskTool(agents) {
  const names = (agents || []).map((a) => a.name).filter((n) => typeof n === 'string' && n)
  const subagentType = { type: 'string', description: 'The type of specialized agent to use.', default: DEFAULT_AGENT }
  if (names.length) subagentType.enum = names.includes(DEFAULT_AGENT) ? names : [DEFAULT_AGENT, ...names]
  return {
    name: 'Agent',
    label: 'Sous-agent',
    kind: 'meta',
    readOnly: true,
    mainOnly: true,
    enabled: (env) => !env?.isSubagent,
    description: taskDescription(agents),
    descriptionLarge: taskDescriptionLarge(agents),
    inputSchema: {
      type: 'object',
      properties: {
        description: { type: 'string', description: 'A short (3-5 word) description of the task.' },
        prompt: { type: 'string', minLength: 1, description: 'The complete, self-contained task for the agent to perform.' },
        subagent_type: subagentType,
        run_in_background: { type: 'boolean', description: 'Run the agent in the background: returns immediately, and you are notified when it completes.' },
        name: { type: 'string', maxLength: 64, description: 'Optional name for the agent, usable instead of its ID with SendMessage, TaskStop and TaskOutput.' },
        isolation: { type: 'string', enum: ['worktree'], description: 'Set to "worktree" to run the agent in a temporary git worktree (an isolated copy of the repository).' },
      },
      required: ['prompt'],
      additionalProperties: false,
    },
    aliases: { agent: 'subagent_type', type: 'subagent_type', agent_type: 'subagent_type', agentType: 'subagent_type', subagent: 'subagent_type', task: 'prompt', instructions: 'prompt', query: 'prompt', message: 'prompt', title: 'description', background: 'run_in_background', async: 'run_in_background', runInBackground: 'run_in_background', agent_name: 'name', worktree: 'isolation' },
    normalize(args) {
      if (!args.description && typeof args.prompt === 'string') {
        args.description = args.prompt.trim().split(/\s+/).slice(0, 5).join(' ').slice(0, 60)
      }
      if (args.isolation === true) args.isolation = 'worktree'
      if (args.isolation === false || args.isolation === null || args.isolation === 'none') delete args.isolation
      if (typeof args.name === 'string') {
        args.name = args.name.trim()
        if (!args.name) delete args.name
      }
      return args
    },
    async execute(input, ctx) {
      if (ctx.isSubagent) throw new Error('Agent is not available inside a subagent. Do the work yourself with your own tools.')
      const subagentType = input.subagent_type || DEFAULT_AGENT
      const description = String(input.description || '').trim()
      const run = await ctx.runSubagent({
        description, prompt: input.prompt, subagentType, toolCallId: ctx.toolCallId,
        background: input.run_in_background === true, name: input.name || null, isolation: input.isolation || null,
      })
      const agentId = run?.agentId || null
      if (run?.background) {
        const lines = [
          `Async agent launched successfully.`,
          `agentId: ${agentId}${input.name ? ` (name: ${input.name})` : ''}`,
          `The agent is working in the background. You will be notified automatically with its report when it completes: do not poll it, and do not duplicate its work. Work on non-overlapping tasks, or briefly tell the user what you launched and end your reply.`,
        ]
        if (run.outputFile) lines.push(`Its progress is logged to ${String(run.outputFile).replace(/\\/g, '/')} (TaskOutput ${agentId} shows the status).`)
        return {
          output: lines.join('\n'),
          display: { description, subagentType, background: true, agentId, name: input.name || null, ...(run.worktree ? { worktree: run.worktree } : {}) },
        }
      }
      const report = String(run?.text || '').trim()
      const parts = [report || `The ${subagentType} agent finished without writing a report (${run?.toolCalls || 0} tool calls). Check the state yourself or launch a new agent with a more precise prompt.`]
      if (run?.worktree) {
        parts.push(run.worktree.changed
          ? `The agent worked in the git worktree ${String(run.worktree.path).replace(/\\/g, '/')} (branch ${run.worktree.branch}); its changes are there, not in your working tree. Review them (git -C <path> diff) and merge the branch if they are good.`
          : 'The agent made no changes in its worktree, which has been removed.')
      }
      if (agentId) parts.push(`agentId: ${agentId} (use SendMessage with to: '${agentId}' to continue this agent)`)
      return {
        output: parts.join('\n\n'),
        display: { description, subagentType, toolCalls: run?.toolCalls || 0, report, agentId, name: input.name || null, ...(run?.worktree ? { worktree: run.worktree } : {}) },
      }
    },
  }
}

const Agent = taskTool(null)

// --- SendMessage / ListAgents ------------------------------------------------------------------

const SendMessage = {
  name: 'SendMessage',
  label: 'Message à un agent',
  kind: 'meta',
  readOnly: true,
  mainOnly: true,
  deferred: true,
  searchHint: 'continue resume a subagent with follow-up instructions',
  enabled: (env) => !env?.isSubagent,
  description: `Send a message to a subagent you launched with the Agent tool, by its agent ID (e.g. "agent_2") or by the name you gave it.
- A running background agent receives the message before its next step.
- A finished agent is resumed with its whole context intact and works on your message: a foreground agent answers here with its new report; a background agent runs in the background again and you are notified when it finishes.
Use it for follow-up instructions or questions to an agent that already has the relevant context, instead of launching a new agent that would start from scratch.`,
  inputSchema: {
    type: 'object',
    properties: {
      to: { type: 'string', minLength: 1, description: 'The agent ID (from the Agent result) or the agent name.' },
      message: { type: 'string', minLength: 1, description: 'The message: complete instructions or question for the agent.' },
      summary: { type: 'string', description: 'A 5-10 word summary of the message, shown to the user.' },
    },
    required: ['to', 'message'],
    additionalProperties: false,
  },
  aliases: { agent: 'to', agent_id: 'to', agentId: 'to', id: 'to', recipient: 'to', target: 'to', name: 'to', content: 'message', text: 'message', prompt: 'message', instructions: 'message' },
  async execute(input, ctx) {
    if (typeof ctx.sendToAgent !== 'function') throw new Error('Subagents are not available in this session.')
    const r = await ctx.sendToAgent({ to: input.to, message: input.message, summary: input.summary || '', toolCallId: ctx.toolCallId })
    return { output: r.output, display: { to: input.to, summary: input.summary || '', agentId: r.agentId || null, status: r.status || null, report: r.report || null } }
  },
}

const ListAgents = {
  name: 'ListAgents',
  label: 'Agents',
  kind: 'meta',
  readOnly: true,
  mainOnly: true,
  deferred: true,
  searchHint: 'list subagents you can message with SendMessage',
  enabled: (env) => !env?.isSubagent,
  description: 'List the subagents of this session that you can message with SendMessage: their ID, name, type, status (running, completed, failed, killed) and task description.',
  inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  async execute(_input, ctx) {
    const list = typeof ctx.listAgents === 'function' ? ctx.listAgents() : []
    if (!list.length) return { output: 'No subagents in this session yet. Launch one with the Agent tool.', display: { agents: [] } }
    const lines = list.map((a) => `- ${a.id}${a.name ? ` (name: ${a.name})` : ''} [${a.status}] ${a.subagentType}${a.background ? ', background' : ''}: ${a.description}`)
    return { output: `Subagents of this session (most recent first):\n${lines.join('\n')}`, display: { agents: list } }
  },
}

// --- AskUserQuestion -------------------------------------------------------------------

function normalizeQuestions(args) {
  let list = args.questions
  if (list && !Array.isArray(list) && typeof list === 'object') list = [list]
  if (!Array.isArray(list)) return args
  list = list.map((q) => {
    if (typeof q === 'string') return { question: q, header: headerFrom(q), options: [], multiSelect: false }
    if (!q || typeof q !== 'object') return q
    const out = { ...q }
    if (typeof out.question !== 'string' && typeof out.text === 'string') out.question = out.text
    delete out.text
    if (Array.isArray(out.options)) {
      out.options = out.options.map((o) => {
        if (typeof o === 'string' || typeof o === 'number') return { label: String(o), description: '' }
        if (o && typeof o === 'object') {
          const label = [o.label, o.value, o.title, o.text, o.name].find((v) => typeof v === 'string' && v.trim())
          return { label: label ?? o.label, description: typeof o.description === 'string' ? o.description : '' }
        }
        return o
      })
    }
    if (typeof out.header !== 'string' || !out.header.trim()) out.header = headerFrom(out.question)
    out.header = out.header.trim().slice(0, 12)
    if (out.multiSelect === undefined && out.multi_select !== undefined) out.multiSelect = out.multi_select
    delete out.multi_select
    return out
  })
  return { ...args, questions: list }
}

function headerFrom(question) {
  const words = String(question || 'Question').replace(/[?¿!.:]+/g, ' ').trim().split(/\s+/)
  let header = ''
  for (const w of words) {
    if ((header + ' ' + w).trim().length > 12) break
    header = (header + ' ' + w).trim()
  }
  return header || String(question || 'Question').slice(0, 12)
}

const AskUserQuestion = {
  name: 'AskUserQuestion',
  label: 'Question',
  kind: 'meta',
  readOnly: true,
  mainOnly: true,
  enabled: (env) => !env?.isSubagent,
  // Texte de l'outil AskUserQuestion de Claude Code, tel qu'Anthropic l'écrit (décision de
  // l'utilisateur du 18 déc. 2026), avec le format des questions d'Hector. Commun aux deux versions.
  description: `Use this tool only when you are blocked on a decision that is genuinely the user's to make: one you cannot resolve from the request, the code, or sensible defaults. The questions are shown to the user, and the call waits for their answers.

Usage notes:
- 1 to 4 questions per call, each with 2 to 4 clear, mutually exclusive options (label + short description of the implication).
- Users will always be able to select "Other" to provide custom text input: do not add an "Other" option yourself.
- Use multiSelect: true to allow multiple answers to be selected for a question
- If you recommend a specific option, make that the first option in the list and add "(Recommended)" at the end of the label

Plan mode note: To switch into plan mode, use EnterPlanMode (not this tool). Once in plan mode, use this tool to clarify requirements or choose between approaches BEFORE finalizing your plan. Do NOT use this tool to ask "Is my plan ready?", "Should I proceed?", or otherwise reference "the plan" in questions — the user cannot see the plan until you call ExitPlanMode for approval.

Reserve this for decisions where the user's answer changes what you do next — not for choices with a conventional default or facts you can verify in the codebase yourself. In those cases pick the obvious option, mention it in your response, and proceed.

The user may see only the question dialog: tool results and text you wrote earlier in this turn may not be on their screen while it is open. Make each question stand on its own: if it depends on something you found, say so briefly, and name the items you are asking about in the question itself.`,
  inputSchema: {
    type: 'object',
    properties: {
      questions: {
        type: 'array',
        minItems: 1,
        maxItems: 4,
        description: 'Questions to ask the user (1-4).',
        items: {
          type: 'object',
          properties: {
            question: { type: 'string', minLength: 1, description: 'The complete question to ask the user. Should be clear, specific, and end with a question mark. Example: "Which library should we use for date formatting?" If multiSelect is true, phrase it accordingly, e.g. "Which features do you want to enable?"' },
            header: { type: 'string', maxLength: 12, description: 'Very short label displayed as a chip/tag (max 12 chars). Examples: "Auth method", "Library", "Approach".' },
            options: {
              type: 'array',
              minItems: 2,
              maxItems: 4,
              description: 'The available choices for this question. Must have 2-4 options. Each option should be a distinct, mutually exclusive choice (unless multiSelect is enabled). There should be no \'Other\' option, that will be provided automatically.',
              items: {
                type: 'object',
                properties: {
                  label: { type: 'string', minLength: 1, description: 'The display text for this option that the user will see and select. Should be concise (1-5 words) and clearly describe the choice.' },
                  description: { type: 'string', description: 'Explanation of what this option means or what will happen if chosen. Useful for providing context about trade-offs or implications.' },
                },
                required: ['label'],
                additionalProperties: false,
              },
            },
            multiSelect: { type: 'boolean', default: false, description: 'Set to true to allow the user to select multiple options instead of just one. Use when choices are not mutually exclusive.' },
          },
          required: ['question', 'header', 'options'],
          additionalProperties: false,
        },
      },
    },
    required: ['questions'],
    additionalProperties: false,
  },
  aliases: { question: 'questions', items: 'questions' },
  normalize: normalizeQuestions,
  async execute(input, ctx) {
    const questions = input.questions.map((q) => ({
      question: q.question,
      header: q.header,
      options: q.options.map((o) => ({ label: o.label, description: o.description || '' })),
      multiSelect: !!q.multiSelect,
    }))
    const response = await ctx.interact.question(questions)
    const answers = response && typeof response.answers === 'object' && response.answers ? response.answers : {}
    const clean = (v) => (Array.isArray(v) ? v.join(', ') : String(v ?? '')).replace(/"/g, "'").trim()
    const pairs = questions.map((q) => `"${q.question.replace(/"/g, "'")}"="${clean(answers[q.question]) || '(no answer)'}"`)
    return {
      output: `User has answered your questions: ${pairs.join(', ')}. You can now continue with the user's answers in mind.`,
      display: { questions, answers },
    }
  },
}

// --- ExitPlanMode ----------------------------------------------------------------------

const ExitPlanMode = {
  name: 'ExitPlanMode',
  label: 'Plan',
  kind: 'meta',
  readOnly: true,
  mainOnly: true,
  enabled: (env) => !env?.isSubagent,
  description: `Use this tool when you are in plan mode and have finished preparing your plan: it presents the plan to the user for approval and, once approved, lets you start making changes.
- Only use it for tasks that require planning the implementation steps of code changes. For pure research (searching, reading files, understanding the codebase), do NOT use it: just answer.
- The plan must be concrete and complete: the files to change, what changes in each, and how you will verify the result (tests, build).
- Write the plan in Markdown, in the user's language.
- If the user rejects the plan, revise it according to their feedback and call this tool again.`,
  inputSchema: {
    type: 'object',
    properties: {
      plan: { type: 'string', minLength: 1, description: 'The plan you came up with, in Markdown. Should be concise and actionable.' },
    },
    required: ['plan'],
    additionalProperties: false,
  },
  aliases: { content: 'plan', text: 'plan', markdown: 'plan', summary: 'plan', steps: 'plan' },
  normalize(args) {
    if (Array.isArray(args.plan)) args.plan = args.plan.map((s, i) => `${i + 1}. ${typeof s === 'string' ? s : JSON.stringify(s)}`).join('\n')
    return args
  },
  async execute(input, ctx) {
    if (ctx.mode !== 'plan') return { output: 'You are not in plan mode.', display: { plan: input.plan, approved: null } }
    const response = (await ctx.interact.plan(input.plan)) || {}
    const feedback = String(response.feedback || '').trim()
    if (response.approved) {
      // Le commentaire joint à l'approbation fait partie de la consigne : il doit parvenir au modèle.
      const note = feedback ? `\n\nUser feedback on the plan (take it into account while implementing): ${feedback}` : ''
      return {
        output: `User has approved your plan. You can now start coding. Start with updating your todo list if applicable${note}`,
        display: { plan: input.plan, approved: true, mode: response.mode || 'default', ...(feedback ? { feedback } : {}) },
      }
    }
    // Refus de l'orchestrateur (n° 68) : il n'est pas l'utilisateur, le modèle doit le savoir.
    const who = response.by === 'orchestrator' ? 'The orchestrator that sent this request (an external agent, not the user)' : 'User'
    return {
      output: `${who} has rejected your plan. Feedback: ${feedback || '(none)'}. Stay in plan mode and revise the plan.`,
      display: { plan: input.plan, approved: false, feedback },
      // Sans retour, rien à réviser : le tour s'arrête et attend l'utilisateur.
      stopTurn: !feedback,
    }
  },
}

// --- EnterPlanMode ---------------------------------------------------------------------

const EnterPlanMode = {
  name: 'EnterPlanMode',
  label: 'Mode plan',
  kind: 'meta',
  readOnly: true,
  mainOnly: true,
  enabled: (env) => !env?.isSubagent,
  description: `Switch to plan mode to explore the codebase and design an approach for the user to approve BEFORE writing any code.

Use it proactively when you are about to start a non-trivial implementation and getting the user's sign-off first prevents wasted effort:
- a new feature or a change with several reasonable approaches (architecture, libraries, data model);
- a change touching many files or with significant trade-offs;
- unclear requirements that you need to explore before you can propose something concrete.

Do NOT use it for simple tasks (a typo, an obvious bug fix, a small well-specified change), for pure research or questions, or when the user asked you to just do it.

In plan mode you research with read-only tools, may ask clarifying questions with AskUserQuestion, then present the plan with ExitPlanMode; the user approves it (you can then make changes) or gives you feedback.`,
  inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  async execute(_input, ctx) {
    if (ctx.mode === 'plan') return { output: 'You are already in plan mode. Continue researching, then present your plan with ExitPlanMode.', display: { entered: false } }
    if (typeof ctx.setMode !== 'function') throw new Error('Plan mode is not available in this session.')
    ctx.setMode('plan')
    return {
      output: `Entered plan mode. Focus now on exploring the codebase and designing an implementation approach:
1. Explore the codebase to understand the existing patterns and the code you would change.
2. Look at similar features and the project's architectural choices.
3. Consider the possible approaches and their trade-offs.
4. Use AskUserQuestion if you need the user to settle a choice.
5. Design a concrete implementation strategy (files, changes, verification).
6. When ready, present it with ExitPlanMode for approval.
Do NOT write or edit files, and run only read-only commands, until the plan is approved.`,
      display: { entered: true },
    }
  },
}

const Task = Agent

const tools = [TodoWrite, Agent, SendMessage, ListAgents, AskUserQuestion, EnterPlanMode, ExitPlanMode]

module.exports = { tools, taskTool, TodoWrite, Agent, Task, SendMessage, ListAgents, AskUserQuestion, EnterPlanMode, ExitPlanMode, todoStatus, normalizeTodos, DEFAULT_AGENT }
