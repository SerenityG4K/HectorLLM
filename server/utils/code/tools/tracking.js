'use strict'

// Suivi des tâches de Hector Code, façon Claude Code : TaskCreate, TaskGet, TaskList et
// TaskUpdate. Ils remplacent TodoWrite quand le réglage code.taskTools vaut 'tasks' (voir
// meta.js) et sont donnés aussi aux sous-agents, dont ctx.todos est une liste locale.
//
// Stockage : la liste de la session (ctx.todos.get() / set(), session.todos côté moteur),
// dont le panneau des tâches lit content / activeForm / status. Chaque élément :
//   { id, content (= sujet), description, status, activeForm, owner?, blockedBy, blocks, metadata? }
// Les identifiants sont des nombres en texte (« 1 », « 2 »…), croissants et jamais réutilisés :
// le dernier numéro attribué est gardé dans session.state.todoSeq (session.state.taskSeq
// appartient au registre des tâches de fond, background.js). Un élément sans id (écrit par
// TodoWrite) en reçoit un à la première lecture. blocks / blockedBy restent symétriques et
// ne forment jamais de cycle.
//
// « Le modèle propose, le code garantit » : identifiants approximatifs (« #3 », 3, « task 3 »),
// statuts synonymes, clés d'autres harnais ; une mise à jour est vérifiée en entier (tâche
// inconnue, cycle de dépendances) avant d'être appliquée, et le résultat porte l'étape suivante.

const { todoStatus } = require('./meta')

const STATUSES = ['pending', 'in_progress', 'completed']
const UPDATE_STATUSES = [...STATUSES, 'deleted']
// Tâches citées au plus dans un message (erreurs, tâches débloquées…).
const MAX_CITED = 30

// Statuts propres à TaskUpdate, en plus des synonymes de TodoWrite (todoStatus).
const STATUS_EXTRA = {
  deleted: 'deleted', delete: 'deleted', removed: 'deleted', remove: 'deleted', cancelled: 'deleted', canceled: 'deleted', cancel: 'deleted',
  dropped: 'deleted', drop: 'deleted', abandoned: 'deleted', obsolete: 'deleted', skipped: 'deleted', skip: 'deleted', wontfix: 'deleted',
  wontdo: 'deleted', discarded: 'deleted', discard: 'deleted', irrelevant: 'deleted', duplicate: 'deleted',
  blocked: 'pending', onhold: 'pending', paused: 'pending', postponed: 'pending', deferred: 'pending', backlog: 'pending', queued: 'pending', ready: 'pending',
  inreview: 'in_progress', review: 'in_progress', reviewing: 'in_progress', testing: 'in_progress', running: 'in_progress', inprogres: 'in_progress',
  verified: 'completed', fixed: 'completed', implemented: 'completed', passed: 'completed', completed: 'completed', accomplished: 'completed',
}

const hasOwn = (o, k) => Object.prototype.hasOwnProperty.call(o, k)
// Clés d'arguments (ASCII) : casse et séparateurs ignorés.
const loose = (s) => String(s ?? '').toLowerCase().replace(/[^a-z0-9]/g, '')
// Textes de tâches (toutes écritures) : casse, espaces et ponctuation finale ignorés.
const sameText = (a, b) => {
  const key = (s) => String(s ?? '').normalize('NFKC').toLowerCase().replace(/\s+/g, ' ').replace(/[\s.!?…:;]+$/u, '').trim()
  return key(a) === key(b)
}
const isPlainObject = (v) => !!v && typeof v === 'object' && !Array.isArray(v)

/** Texte sur une ligne, coupé à `max` caractères. */
function clip(text, max) {
  const s = String(text ?? '').replace(/\s+/g, ' ').trim()
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

/** Statut demandé par le modèle → 'pending' | 'in_progress' | 'completed' | 'deleted' (sinon la valeur reçue). */
function taskStatus(value) {
  const base = todoStatus(value)
  if (UPDATE_STATUSES.includes(base)) return base
  const key = String(value ?? '').trim().toLowerCase().replace(/['’]/g, '').replace(/[\s-]+/g, '_')
  return STATUS_EXTRA[key] || STATUS_EXTRA[key.replace(/_/g, '')] || value
}

/** Identifiant de tâche : « #3 », 3, « 3 », « task 3 », « Task #3: … », « 03 » → « 3 ». */
function parseId(value) {
  if (isPlainObject(value)) return parseId(value.id ?? value.taskId ?? value.task_id)
  if (typeof value === 'number' && Number.isFinite(value) && value >= 0) return String(Math.trunc(value))
  if (typeof value !== 'string') return value
  const s = value.trim()
  const m = /^(?:tasks?|t[âa]ches?|todos?|items?|ids?)?[\s#n°º.:_-]*(\d+)\b/i.exec(s)
  return m ? m[1].replace(/^0+(?=\d)/, '') : s.replace(/^#\s*/, '')
}

/** Liste d'identifiants : tableau, « 1, 2 », « #1 #2 », « [1, 2] », nombre seul. */
function parseIdList(value) {
  if (value === undefined || value === null) return value
  const out = []
  for (const item of Array.isArray(value) ? value : [value]) {
    if (typeof item === 'string') {
      const digits = item.match(/\d+/g)
      if (digits && digits.length > 1) out.push(...digits.map((d) => d.replace(/^0+(?=\d)/, '')))
      else out.push(parseId(item))
    } else out.push(parseId(item))
  }
  return [...new Set(out.filter((x) => x !== '' && x !== undefined && x !== null))]
}

/**
 * Renomme les clés approximatives vers les clés canoniques (comparaison insensible à la
 * casse et aux séparateurs, puis table d'alias). Une clé canonique déjà présente l'emporte ;
 * les clés inconnues sont gardées (le registre les retire ensuite).
 */
function renameKeys(args, canonical, aliases = {}) {
  const byLoose = new Map()
  for (const c of canonical) byLoose.set(loose(c), c)
  for (const [alias, target] of Object.entries(aliases)) if (!byLoose.has(loose(alias))) byLoose.set(loose(alias), target)
  const out = {}
  for (const [k, v] of Object.entries(args || {})) if (canonical.includes(k)) out[k] = v
  for (const [k, v] of Object.entries(args || {})) {
    if (canonical.includes(k)) continue
    const target = byLoose.get(loose(k))
    if (!target) out[k] = v
    else if (!hasOwn(out, target)) out[target] = v
  }
  return out
}

/** « - [ ] 1. Lancer les tests » → « Lancer les tests ». */
function stripMarker(text) {
  const s = String(text).replace(/^(?:[-*•]\s+|\d+[.)]\s+|\[[ xX]?\]\s*)+/, '').trim()
  return s || String(text).trim()
}

/** Sujet tiré d'une description : première ligne, première phrase, 80 caractères au plus. */
function subjectFrom(description) {
  const first = String(description).trim().split(/\r?\n/)[0]
  const sentence = /^(.+?[.!?])(\s|$)/.exec(first)?.[1] || first
  return clip(stripMarker(sentence.replace(/[.]$/, '')), 80)
}

/** Métadonnées : objet tel quel, JSON en texte, sinon { note: texte }. */
function normalizeMetadata(out) {
  if (!hasOwn(out, 'metadata')) return
  const m = out.metadata
  if (m === null || m === undefined || m === '') { delete out.metadata; return }
  if (typeof m === 'string') {
    const t = m.trim()
    if (/^\{/.test(t)) {
      try {
        const parsed = JSON.parse(t)
        if (isPlainObject(parsed)) { out.metadata = parsed; return }
      } catch { /* texte libre */ }
    }
    out.metadata = { note: t }
  }
}

/** Champs de texte d'une tâche : sujet sur une ligne (le reste devient la description), forme active. */
function normalizeTexts(out, { fillDescription }) {
  if (typeof out.subject === 'string') {
    const lines = out.subject.replace(/\r\n?/g, '\n').split('\n').map((l) => l.trim()).filter(Boolean)
    out.subject = lines.length ? stripMarker(lines[0]) : ''
    if (lines.length > 1 && !(typeof out.description === 'string' && out.description.trim())) out.description = lines.slice(1).join('\n')
  }
  if (typeof out.description === 'string') out.description = out.description.replace(/\r\n?/g, '\n').trim()
  if (fillDescription) {
    if ((out.subject === undefined || out.subject === '') && typeof out.description === 'string' && out.description) out.subject = subjectFrom(out.description)
    if (out.description === undefined || out.description === null) out.description = ''
  }
  if (typeof out.activeForm === 'string') {
    out.activeForm = out.activeForm.replace(/\r\n?/g, '\n').split('\n')[0].trim()
    if (!out.activeForm) delete out.activeForm
  } else if (out.activeForm === null) delete out.activeForm
}

// --- Normalisation des arguments ---------------------------------------------------------------

const CREATE_KEYS = ['subject', 'description', 'activeForm', 'metadata']
const CREATE_ALIASES = {
  title: 'subject', name: 'subject', task: 'subject', content: 'subject', summary: 'subject', heading: 'subject', text: 'subject', todo: 'subject', label: 'subject',
  details: 'description', detail: 'description', body: 'description', notes: 'description', note: 'description', desc: 'description',
  acceptance_criteria: 'description', criteria: 'description', done_when: 'description', definition_of_done: 'description',
  active_form: 'activeForm', spinner: 'activeForm', spinner_text: 'activeForm', present_continuous: 'activeForm', in_progress_text: 'activeForm', progress_text: 'activeForm',
  meta: 'metadata',
}
// Clés d'un lot de tâches (habitude de TodoWrite) : refusé avec la liste des appels à faire.
const BATCH_KEYS = ['tasks', 'todos', 'items', 'subtasks', 'list', 'steps', 'tasklist', 'todolist']

/** Brouillon de tâche (élément d'un lot) : { subject, description?, activeForm? } ou null. */
function taskDraft(item) {
  if (typeof item === 'string' || typeof item === 'number') {
    const subject = stripMarker(String(item).trim())
    return subject ? { subject } : null
  }
  if (!isPlainObject(item)) return null
  const d = renameKeys(item, CREATE_KEYS, CREATE_ALIASES)
  const draft = {}
  for (const k of ['subject', 'description', 'activeForm']) if (typeof d[k] === 'string' && d[k].trim()) draft[k] = d[k].trim()
  if (!draft.subject && draft.description) draft.subject = subjectFrom(draft.description)
  return draft.subject ? draft : null
}

function batchError(drafts) {
  const shown = drafts.slice(0, 12).map((d) => `- ${JSON.stringify({ subject: d.subject, description: d.description || '', ...(d.activeForm ? { activeForm: d.activeForm } : {}) })}`)
  if (drafts.length > shown.length) shown.push(`- … (${drafts.length - shown.length} more)`)
  return new Error(`TaskCreate creates ONE task per call, and this call contains ${drafts.length}: nothing was created. Call TaskCreate once for each task (several calls can share one reply):\n${shown.join('\n')}`)
}

function normalizeCreate(args) {
  const out = renameKeys(args, CREATE_KEYS, CREATE_ALIASES)
  const batchKey = Object.keys(out).find((k) => BATCH_KEYS.includes(loose(k)) && Array.isArray(out[k]))
  const list = Array.isArray(out.subject) ? out.subject : batchKey ? out[batchKey] : null
  if (list) {
    const drafts = list.map(taskDraft).filter(Boolean)
    if (drafts.length > 1) throw batchError(drafts)
    if (Array.isArray(out.subject)) delete out.subject
    if (batchKey) delete out[batchKey]
    if (drafts.length === 1) for (const [k, v] of Object.entries(drafts[0])) if (out[k] === undefined || out[k] === null || out[k] === '') out[k] = v
  } else if (isPlainObject(out.subject)) {
    // { subject: { title, description } } : une tâche emballée.
    const draft = taskDraft(out.subject)
    delete out.subject
    if (draft) for (const [k, v] of Object.entries(draft)) if (out[k] === undefined || out[k] === '') out[k] = v
  }
  normalizeTexts(out, { fillDescription: true })
  normalizeMetadata(out)
  return out
}

const ID_ALIASES = {
  id: 'taskId', task_id: 'taskId', task: 'taskId', task_number: 'taskId', number: 'taskId', num: 'taskId', todo_id: 'taskId', item: 'taskId', item_id: 'taskId', ref: 'taskId',
}
const UPDATE_KEYS = ['taskId', 'status', 'subject', 'description', 'activeForm', 'owner', 'addBlocks', 'addBlockedBy', 'metadata']
const UPDATE_ALIASES = {
  ...ID_ALIASES,
  state: 'status', new_status: 'status', title: 'subject', name: 'subject', content: 'subject', text: 'subject', summary: 'subject',
  details: 'description', detail: 'description', body: 'description', notes: 'description', desc: 'description',
  active_form: 'activeForm', spinner: 'activeForm', spinner_text: 'activeForm', present_continuous: 'activeForm',
  assignee: 'owner', assigned_to: 'owner', agent: 'owner', claimed_by: 'owner', worker: 'owner',
  blocks: 'addBlocks', add_blocks: 'addBlocks', blocking: 'addBlocks', blocks_tasks: 'addBlocks', before: 'addBlocks',
  blocked_by: 'addBlockedBy', add_blocked_by: 'addBlockedBy', depends_on: 'addBlockedBy', dependencies: 'addBlockedBy', depends: 'addBlockedBy',
  after: 'addBlockedBy', requires: 'addBlockedBy', waits_for: 'addBlockedBy', wait_for: 'addBlockedBy', prerequisites: 'addBlockedBy', add_dependencies: 'addBlockedBy',
  meta: 'metadata',
}

function normalizeUpdate(args) {
  const out = renameKeys(args, UPDATE_KEYS, UPDATE_ALIASES)
  if (hasOwn(out, 'taskId')) out.taskId = parseId(out.taskId)
  if (out.status !== undefined && out.status !== null) out.status = taskStatus(out.status)
  else delete out.status
  normalizeTexts(out, { fillDescription: false })
  if (out.subject === null) delete out.subject
  if (out.description === null) delete out.description
  if (out.owner === null) out.owner = ''
  else if (typeof out.owner === 'string') out.owner = out.owner.trim()
  for (const key of ['addBlocks', 'addBlockedBy']) {
    if (out[key] === null || out[key] === undefined) delete out[key]
    else out[key] = parseIdList(out[key])
  }
  normalizeMetadata(out)
  return out
}

function normalizeGet(args) {
  const out = renameKeys(args, ['taskId'], ID_ALIASES)
  if (hasOwn(out, 'taskId')) out.taskId = parseId(out.taskId)
  return out
}

// --- Liste des tâches (lecture, réparation, écriture) -----------------------------------------

// Dernier numéro attribué, par liste : ctx.todos est le même objet pour toute la vie d'un
// agent (sous-agent : liste locale) ; le tour principal le garde aussi dans l'état de session.
const sequences = new WeakMap()

function highWater(ctx) {
  let n = Number(sequences.get(ctx.todos)) || 0
  if (!ctx.isSubagent && typeof ctx.sessionState === 'function') {
    try { n = Math.max(n, Number(ctx.sessionState()?.todoSeq) || 0) } catch { /* état facultatif */ }
  }
  return n
}

function recordHighWater(ctx, n) {
  if (n > (Number(sequences.get(ctx.todos)) || 0)) sequences.set(ctx.todos, n)
  if (ctx.isSubagent || typeof ctx.updateState !== 'function') return
  try {
    const known = typeof ctx.sessionState === 'function' ? Number(ctx.sessionState()?.todoSeq) || 0 : 0
    if (n > known) ctx.updateState({ todoSeq: n })
  } catch { /* état facultatif : le maximum de la liste prend le relais */ }
}

const idList = (v) => (Array.isArray(v) ? v : []).map((x) => (x === null || x === undefined ? '' : String(x).trim())).filter(Boolean)

/**
 * Lit la liste (copies : rien n'est modifié en place), complète les éléments incomplets
 * (id, description, forme active, relations) et rétablit la symétrie des dépendances.
 * @returns {{ tasks: object[], seq: number, changed: boolean }}
 */
function loadTasks(ctx) {
  if (!ctx?.todos || typeof ctx.todos.get !== 'function' || typeof ctx.todos.set !== 'function') {
    throw new Error('The task list is not available in this session.')
  }
  const raw = ctx.todos.get()
  const list = Array.isArray(raw) ? raw : []
  let seq = highWater(ctx)
  // Un élément sans texte n'est pas une tâche (liste abîmée) : il disparaît.
  const items = list.filter((item) => isPlainObject(item) && String(item.content ?? item.subject ?? '').trim())
  const seen = new Set()
  for (const item of items) {
    const id = item.id === null || item.id === undefined ? '' : String(item.id).trim()
    if (/^\d+$/.test(id)) seq = Math.max(seq, Number(id))
  }
  const tasks = items.map((item) => {
    let id = item.id === null || item.id === undefined ? '' : String(item.id).trim()
    if (!id || seen.has(id)) id = String(++seq)
    seen.add(id)
    const content = String(item.content ?? item.subject ?? '').trim()
    let status = STATUSES.includes(item.status) ? item.status : todoStatus(item.status)
    if (!STATUSES.includes(status)) status = 'pending'
    const activeForm = typeof item.activeForm === 'string' && item.activeForm.trim() ? item.activeForm.trim() : content
    const task = { id, content, description: typeof item.description === 'string' ? item.description : '', status, activeForm }
    if (typeof item.owner === 'string' && item.owner.trim()) task.owner = item.owner.trim()
    task.blockedBy = idList(item.blockedBy)
    task.blocks = idList(item.blocks)
    if (isPlainObject(item.metadata) && Object.keys(item.metadata).length) task.metadata = { ...item.metadata }
    return task
  })
  // Relations : seulement entre tâches existantes, sans boucle sur soi, symétriques, sans doublon.
  const ids = new Set(tasks.map((t) => t.id))
  const byId = new Map(tasks.map((t) => [t.id, t]))
  for (const t of tasks) {
    t.blockedBy = [...new Set(t.blockedBy.filter((x) => ids.has(x) && x !== t.id))]
    t.blocks = [...new Set(t.blocks.filter((x) => ids.has(x) && x !== t.id))]
  }
  for (const t of tasks) {
    for (const b of t.blocks) if (!byId.get(b).blockedBy.includes(t.id)) byId.get(b).blockedBy.push(t.id)
    for (const a of t.blockedBy) if (!byId.get(a).blocks.includes(t.id)) byId.get(a).blocks.push(t.id)
  }
  const changed = JSON.stringify(tasks) !== JSON.stringify(list)
  return { tasks, seq, changed }
}

/** Écrit la liste (événement « todos » côté moteur) et retient le dernier numéro attribué. */
function saveTasks(ctx, tasks, seq) {
  ctx.todos.set(tasks.map((t) => ({ ...t, blockedBy: [...t.blockedBy], blocks: [...t.blocks], ...(t.metadata ? { metadata: { ...t.metadata } } : {}) })))
  recordHighWater(ctx, seq)
}

/** Liste prête à l'emploi ; les ids attribués à la lecture sont enregistrés tout de suite. */
function currentTasks(ctx) {
  const state = loadTasks(ctx)
  if (state.changed) saveTasks(ctx, state.tasks, state.seq)
  return state
}

/** Forme `task` du contrat d'affichage. */
function view(t) {
  return {
    id: t.id,
    subject: t.content,
    description: t.description,
    status: t.status,
    activeForm: t.activeForm,
    ...(t.owner ? { owner: t.owner } : {}),
    blockedBy: [...t.blockedBy],
    blocks: [...t.blocks],
  }
}

const findTask = (tasks, id) => tasks.find((t) => t.id === String(id)) || null
const openBlockers = (tasks, t) => t.blockedBy.filter((id) => findTask(tasks, id)?.status !== 'completed')
const refs = (ids) => ids.map((id) => `#${id}`).join(', ')
const withStatus = (tasks, ids) => ids.map((id) => `#${id} (${findTask(tasks, id)?.status || 'unknown'})`).join(', ')

/** Première tâche en attente dont toutes les dépendances sont terminées (ordre de la liste). */
function nextAvailable(tasks, exceptId = null) {
  return tasks.find((t) => t.status === 'pending' && t.id !== exceptId && !openBlockers(tasks, t).length) || null
}

function citeTasks(tasks) {
  if (!tasks.length) return 'The task list is empty: create tasks with TaskCreate.'
  const shown = tasks.slice(0, MAX_CITED).map((t) => `#${t.id} ${clip(t.content, 60)} [${t.status}]`)
  return `Existing tasks: ${shown.join(', ')}${tasks.length > shown.length ? `, … (${tasks.length - shown.length} more)` : ''}.`
}

function notFound(tasks, id) {
  return new Error(`Task #${id} not found. ${citeTasks(tasks)} Use the number shown after # as taskId${tasks.length ? ' (call TaskList to see the whole list)' : ''}.`)
}

/** Mise en garde quand plusieurs tâches d'un même propriétaire sont en cours. */
function activeWarning(tasks) {
  const groups = new Map()
  for (const t of tasks) {
    if (t.status !== 'in_progress') continue
    const key = t.owner || ''
    groups.set(key, [...(groups.get(key) || []), t])
  }
  for (const [owner, list] of groups) {
    if (list.length > 1) {
      return `Note: ${list.length} tasks${owner ? ` owned by ${owner}` : ''} are in_progress (${refs(list.map((t) => t.id))}). Keep exactly one task in_progress — the one you are working on now: mark the finished ones completed, or set the others back to pending.`
    }
  }
  return ''
}

/**
 * Étape suivante d'après l'état de la liste. Gros modèle (profile 'large', utils/modelSize) :
 * l'état seul, sans consigne.
 */
function nextStep(tasks, profile = null) {
  if (!tasks.length) return 'The task list is empty.'
  const active = tasks.find((t) => t.status === 'in_progress')
  if (profile === 'large') {
    if (active) return `Task #${active.id} is in progress: ${active.content}.`
    const next = nextAvailable(tasks)
    if (next) return `Next available task: #${next.id} ${next.content}.`
    const pending = tasks.filter((t) => t.status === 'pending')
    if (pending.length) return `Every remaining task is blocked: ${pending.slice(0, MAX_CITED).map((t) => `#${t.id} (blocked by ${refs(openBlockers(tasks, t))})`).join(', ')}.`
    return 'All tasks are completed.'
  }
  if (active) return `Continue with task #${active.id} (in_progress): ${active.content}. Mark it completed with TaskUpdate as soon as it is fully done.`
  const next = nextAvailable(tasks)
  if (next) return `Next available task: #${next.id} ${next.content}. Set it in_progress with TaskUpdate before you start working on it.`
  const pending = tasks.filter((t) => t.status === 'pending')
  if (pending.length) {
    const blocked = pending.slice(0, MAX_CITED).map((t) => `#${t.id} (blocked by ${refs(openBlockers(tasks, t))})`)
    return `Every remaining task is blocked: ${blocked.join(', ')}. Complete the blocking tasks first.`
  }
  return 'All tasks are completed. If the work is verified (the checks you ran after your last edit pass), write your final report to the user now.'
}

function countLine(tasks) {
  const n = (s) => tasks.filter((t) => t.status === s).length
  return `${tasks.length} task${tasks.length > 1 ? 's' : ''}: ${n('completed')} completed, ${n('in_progress')} in progress, ${n('pending')} pending.`
}

// --- Outils ----------------------------------------------------------------------------------

const enabled = (env) => env?.code?.taskTools === 'tasks'

const TaskCreate = {
  name: 'TaskCreate',
  label: 'Nouvelle tâche',
  kind: 'meta',
  readOnly: true,
  enabled,
  description: `Create a task in the task list of the current coding session. The task list helps you track progress, organize complex work and show the user that you are thorough: they see it live.

When to use it (proactively):
1. Complex multi-step tasks: 3 or more distinct steps or actions.
2. Non-trivial tasks that need careful planning or several operations.
3. The user explicitly asks for a todo list or a task list.
4. The user gives several things to do (numbered or comma-separated): one task each.
5. After receiving new instructions: capture the requirements as tasks immediately.
6. Work you discover while implementing (a follow-up fix, a failing test to repair): add it as a new task.

When NOT to use it:
- A single, straightforward task, or something that takes fewer than 3 trivial steps.
- Purely conversational or informational requests.

Fields:
- subject: a brief title in imperative form ("Run the tests").
- description: what needs to be done, with enough context and acceptance criteria to know when it is done.
- activeForm: the present continuous form shown while the task is in progress ("Running the tests"). Always provide it.

Notes:
- One task per call; several TaskCreate calls can share one reply. Every task starts as pending.
- Then use TaskUpdate: set a task in_progress BEFORE you start it, completed as soon as it is done, and addBlockedBy when a task must wait for another one.
- Check TaskList first to avoid creating duplicate tasks.`,
  inputSchema: {
    type: 'object',
    properties: {
      subject: { type: 'string', minLength: 1, description: 'A brief title in imperative form, e.g. "Fix the authentication bug in the login flow".' },
      description: { type: 'string', description: 'What needs to be done: context, details and how to tell it is done (acceptance criteria).' },
      activeForm: { type: 'string', description: 'Present continuous form shown while the task is in progress, e.g. "Fixing the authentication bug".' },
      metadata: { type: 'object', additionalProperties: true, description: 'Arbitrary metadata to attach to the task.' },
    },
    required: ['subject', 'description'],
    additionalProperties: false,
  },
  aliases: CREATE_ALIASES,
  normalize: normalizeCreate,
  async execute(input, ctx) {
    const { tasks, seq } = currentTasks(ctx)
    const subject = stripMarker(String(input.subject).trim())
    const description = String(input.description ?? '').trim()
    // Doublon d'une tâche pas encore terminée (même sujet, description identique ou absente) :
    // rien n'est créé, le modèle retrouve la tâche existante.
    const same = tasks.find((t) => t.status !== 'completed' && sameText(t.content, subject) && (!description || t.description.trim() === description))
    if (same) {
      return {
        output: `Task #${same.id} already exists with this subject (status: ${same.status}): no new task was created. Use TaskUpdate with taskId "${same.id}" to change it.\n\n${nextStep(tasks, ctx.promptProfile)}`,
        display: { task: view(same) },
      }
    }
    const id = String(seq + 1)
    const task = { id, content: subject, description, status: 'pending', activeForm: input.activeForm ? String(input.activeForm).trim() : subject, blockedBy: [], blocks: [] }
    if (isPlainObject(input.metadata)) {
      const metadata = Object.fromEntries(Object.entries(input.metadata).filter(([, v]) => v !== null && v !== undefined))
      if (Object.keys(metadata).length) task.metadata = metadata
    }
    tasks.push(task)
    saveTasks(ctx, tasks, seq + 1)
    if (ctx.promptProfile === 'large') return { output: `Task #${id} created successfully: ${subject}`, display: { task: view(task) } }
    const active = tasks.find((t) => t.status === 'in_progress')
    const next = active
      ? `Task #${active.id} is in progress: keep working on it, and set #${id} in_progress with TaskUpdate when you start it.`
      : `Create the other tasks first if there are more, then set task #${nextAvailable(tasks)?.id || id} in_progress with TaskUpdate before you start working on it.`
    return { output: `Task #${id} created successfully: ${subject}\n\n${next}`, display: { task: view(task) } }
  },
}

const TaskGet = {
  name: 'TaskGet',
  label: 'Tâche',
  kind: 'meta',
  readOnly: true,
  enabled,
  description: `Retrieve one task from the task list by its ID, with all its details: subject, description, status, owner and dependencies (blockedBy: the tasks that must be completed before it can start; blocks: the tasks waiting for it).

When to use it:
- Before starting a task, to read its full description and acceptance criteria.
- To check its dependencies: a task whose blockedBy list still has unfinished tasks should not be started yet.

Use TaskList to see all tasks in summary form.`,
  inputSchema: {
    type: 'object',
    properties: {
      taskId: { type: 'string', minLength: 1, description: 'The ID of the task to retrieve (the number shown as #N, e.g. "3").' },
    },
    required: ['taskId'],
    additionalProperties: false,
  },
  aliases: ID_ALIASES,
  normalize: normalizeGet,
  async execute(input, ctx) {
    const { tasks } = currentTasks(ctx)
    const task = findTask(tasks, input.taskId)
    if (!task) throw notFound(tasks, input.taskId)
    const lines = [`Task #${task.id}: ${task.content}`, `Status: ${task.status}`, `Description: ${task.description || '(none)'}`]
    if (task.activeForm && task.activeForm !== task.content) lines.push(`Active form: ${task.activeForm}`)
    if (task.owner) lines.push(`Owner: ${task.owner}`)
    if (task.blockedBy.length) lines.push(`Blocked by: ${withStatus(tasks, task.blockedBy)}`)
    if (task.blocks.length) lines.push(`Blocks: ${withStatus(tasks, task.blocks)}`)
    if (task.metadata) lines.push(`Metadata: ${JSON.stringify(task.metadata)}`)
    const open = openBlockers(tasks, task)
    if (ctx.promptProfile === 'large') {
      const state = task.status === 'completed' ? 'This task is completed.' : open.length ? `It is blocked by ${withStatus(tasks, open)}, not completed yet.` : ''
      return { output: state ? `${lines.join('\n')}\n\n${state}` : lines.join('\n'), display: { task: view(task) } }
    }
    let hint
    if (task.status === 'completed') hint = `This task is completed. ${nextStep(tasks)}`
    else if (open.length) hint = `It is blocked by ${withStatus(tasks, open)}, not completed yet: finish ${open.length > 1 ? 'those tasks' : `#${open[0]}`} first.`
    else if (task.status === 'in_progress') hint = 'It is in progress: mark it completed with TaskUpdate as soon as it is fully done.'
    else hint = 'Set it in_progress with TaskUpdate before you start working on it.'
    return { output: `${lines.join('\n')}\n\n${hint}`, display: { task: view(task) } }
  },
}

const TaskList = {
  name: 'TaskList',
  label: 'Liste des tâches',
  kind: 'meta',
  readOnly: true,
  enabled,
  description: `List all the tasks of the task list: ID, status, subject, owner and the unfinished tasks that block each one, followed by a progress summary and the next task to work on.

When to use it:
- To see where you are and which task is next (pending and not blocked); prefer the lowest ID when several are available, since earlier tasks often set up later ones.
- After completing a task, to find newly unblocked work.
- After the user says "continue" (« continue », « vas-y »): resume at the first unfinished task.

Use TaskGet with an ID for the full description of one task.`,
  inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  async execute(_input, ctx) {
    const { tasks } = currentTasks(ctx)
    if (!tasks.length) {
      return { output: ctx.promptProfile === 'large' ? 'No tasks found.' : 'No tasks found. When the work has 3 or more steps, create one task per step with TaskCreate.', display: { tasks: [] } }
    }
    const lines = tasks.map((t) => {
      const open = openBlockers(tasks, t)
      return `#${t.id} [${t.status}] ${t.content}${t.owner ? ` (owner: ${t.owner})` : ''}${open.length ? ` [blocked by ${refs(open)}]` : ''}`
    })
    const warning = activeWarning(tasks)
    const output = [lines.join('\n'), '', countLine(tasks), nextStep(tasks, ctx.promptProfile), ...(warning ? [warning] : [])].join('\n')
    return { output, display: { tasks: tasks.map(view) } }
  },
}

/** Vrai si `to` est atteignable depuis `from` en suivant les arêtes « bloque ». */
function reaches(tasks, from, to) {
  const stack = [from]
  const seen = new Set()
  while (stack.length) {
    const id = stack.pop()
    if (id === to) return true
    if (seen.has(id)) continue
    seen.add(id)
    stack.push(...(findTask(tasks, id)?.blocks || []))
  }
  return false
}

const TaskUpdate = {
  name: 'TaskUpdate',
  label: 'Mise à jour de tâche',
  kind: 'meta',
  readOnly: true,
  enabled,
  description: `Update a task of the task list: its status, its details or its dependencies.

Status workflow: pending → in_progress → completed; "deleted" removes the task for good.
- Set a task in_progress BEFORE you start working on it. Keep exactly one task in_progress at a time.
- Mark it completed as soon as it is done; do not batch completions.
- ONLY mark a task completed when it is FULLY done. If tests fail, the implementation is partial, or you hit an unresolved error or a missing file or dependency, keep it in_progress and create a new task describing what must be resolved.
- Delete a task that is no longer relevant or was created by mistake.

Other fields:
- subject, description, activeForm: change the task's text when the requirements change or become clearer.
- owner: the agent that works on the task (an empty string removes it).
- addBlockedBy: IDs of tasks that must be completed before this one can start; addBlocks: IDs of tasks that cannot start until this one is completed.
- metadata: keys merged into the task's metadata (a null value deletes the key).

Examples:
- Start a task: {"taskId": "1", "status": "in_progress"}
- Finish it: {"taskId": "1", "status": "completed"}
- Task 3 must wait for task 2: {"taskId": "3", "addBlockedBy": ["2"]}
- Remove a task: {"taskId": "4", "status": "deleted"}`,
  inputSchema: {
    type: 'object',
    properties: {
      taskId: { type: 'string', minLength: 1, description: 'The ID of the task to update (the number shown as #N, e.g. "3").' },
      status: { type: 'string', enum: UPDATE_STATUSES, description: 'New status of the task; "deleted" removes it.' },
      subject: { type: 'string', minLength: 1, description: 'New title, in imperative form.' },
      description: { type: 'string', description: 'New description.' },
      activeForm: { type: 'string', description: 'New present continuous form shown while the task is in progress.' },
      owner: { type: 'string', description: 'New owner of the task (an agent name); an empty string removes the owner.' },
      addBlocks: { type: 'array', items: { type: 'string' }, description: 'IDs of tasks that cannot start until this one is completed.' },
      addBlockedBy: { type: 'array', items: { type: 'string' }, description: 'IDs of tasks that must be completed before this one can start.' },
      metadata: { type: 'object', additionalProperties: true, description: 'Metadata keys to merge into the task (a null value deletes the key).' },
    },
    required: ['taskId'],
    additionalProperties: false,
  },
  aliases: UPDATE_ALIASES,
  normalize: normalizeUpdate,
  async execute(input, ctx) {
    const { tasks, seq } = currentTasks(ctx)
    const task = findTask(tasks, input.taskId)
    if (!task) throw notFound(tasks, input.taskId)
    const id = task.id

    // Suppression : la tâche et toutes ses références disparaissent.
    if (input.status === 'deleted') {
      const before = view(task)
      const linked = [...new Set([...task.blocks, ...task.blockedBy])]
      tasks.splice(tasks.indexOf(task), 1)
      for (const t of tasks) {
        t.blockedBy = t.blockedBy.filter((x) => x !== id)
        t.blocks = t.blocks.filter((x) => x !== id)
      }
      saveTasks(ctx, tasks, seq)
      const lines = [`Task #${id} deleted: ${task.content}.`]
      if (linked.length) lines.push(`It was also removed from the dependencies of ${refs(linked)}.`)
      lines.push('', nextStep(tasks, ctx.promptProfile))
      return { output: lines.join('\n'), display: { task: before, changes: ['status'], deleted: true } }
    }

    const requested = UPDATE_KEYS.filter((k) => k !== 'taskId' && input[k] !== undefined)
    if (!requested.length) {
      throw new Error(`Nothing to update: besides taskId, give at least one of status, subject, description, activeForm, owner, addBlocks, addBlockedBy or metadata. For example {"taskId": "${id}", "status": "completed"}.`)
    }

    // Dépendances vérifiées en entier avant toute modification (tâches connues, pas de cycle).
    const addBlocks = (input.addBlocks || []).map(String)
    const addBlockedBy = (input.addBlockedBy || []).map(String)
    const unknown = [...new Set([...addBlocks, ...addBlockedBy])].filter((x) => x !== id && !findTask(tasks, x))
    if (unknown.length) {
      throw new Error(`Unknown task ID${unknown.length > 1 ? 's' : ''} in the dependencies: ${refs(unknown)}. ${citeTasks(tasks)} Nothing was changed.`)
    }
    if (addBlocks.includes(id) || addBlockedBy.includes(id)) throw new Error(`Task #${id} cannot block or wait for itself. Nothing was changed.`)
    const changes = []
    const edge = (from, to) => {
      // from bloque to ; refusé si to bloque déjà from, directement ou par d'autres tâches.
      const a = findTask(tasks, from)
      const b = findTask(tasks, to)
      if (a.blocks.includes(to)) return false
      if (reaches(tasks, to, from)) {
        throw new Error(`Cannot make #${to} wait for #${from}: #${from} already waits for #${to} (directly or through other tasks), so this would create a dependency cycle. Nothing was changed.`)
      }
      a.blocks.push(to)
      b.blockedBy.push(from)
      return true
    }
    let blocksAdded = false
    let blockedByAdded = false
    for (const to of addBlocks) blocksAdded = edge(id, to) || blocksAdded
    for (const from of addBlockedBy) blockedByAdded = edge(from, id) || blockedByAdded

    if (input.subject !== undefined && input.subject !== task.content) {
      // Forme active par défaut (= ancien sujet) : elle suit le nouveau sujet.
      if (task.activeForm === task.content && input.activeForm === undefined) task.activeForm = input.subject
      task.content = input.subject
      changes.push('subject')
    }
    if (input.description !== undefined && input.description !== task.description) {
      task.description = input.description
      changes.push('description')
    }
    if (input.activeForm !== undefined && input.activeForm !== task.activeForm) {
      task.activeForm = input.activeForm
      changes.push('activeForm')
    }
    if (input.owner !== undefined && input.owner !== (task.owner || '')) {
      if (input.owner) task.owner = input.owner
      else delete task.owner
      changes.push('owner')
    }
    if (input.metadata !== undefined) {
      const merged = { ...(task.metadata || {}) }
      for (const [k, v] of Object.entries(input.metadata)) {
        if (v === null || v === undefined) delete merged[k]
        else merged[k] = v
      }
      if (JSON.stringify(merged) !== JSON.stringify(task.metadata || {})) {
        if (Object.keys(merged).length) task.metadata = merged
        else delete task.metadata
        changes.push('metadata')
      }
    }
    if (blocksAdded) changes.push('blocks')
    if (blockedByAdded) changes.push('blockedBy')
    const previous = task.status
    if (input.status !== undefined && input.status !== previous) {
      task.status = input.status
      changes.push('status')
    }

    if (!changes.length) {
      const values = requested.filter((k) => !['addBlocks', 'addBlockedBy', 'metadata'].includes(k)).map((k) => `${k}: ${clip(k === 'subject' ? task.content : task[k] || '(none)', 60)}`)
      return {
        output: `Task #${id} unchanged: it already has ${values.length ? `these values (${values.join(', ')})` : 'these dependencies and metadata'}.\n\n${nextStep(tasks, ctx.promptProfile)}`,
        display: { task: view(task), changes: [] },
      }
    }
    saveTasks(ctx, tasks, seq)

    const lines = [`Updated task #${id} ${changes.join(', ')}.`]
    const open = openBlockers(tasks, task)
    if (changes.includes('status') && task.status === 'in_progress') {
      if (open.length) lines.push(`Warning: task #${id} is blocked by ${withStatus(tasks, open)}, not completed yet. Finish ${open.length > 1 ? 'those tasks' : `#${open[0]}`} first unless the dependency no longer applies.`)
      // Gros modèle : pas de consigne, la description de la tâche suffit à reprendre le fil.
      if (ctx.promptProfile !== 'large') lines.push('', `Now work on task #${id}: ${task.content}.`)
      if (task.description) lines.push(`Description: ${clip(task.description, 400)}`)
      if (ctx.promptProfile !== 'large') lines.push('Mark it completed with TaskUpdate as soon as it is fully done.')
      const warning = activeWarning(tasks)
      if (warning) lines.push(warning)
    } else if (changes.includes('status') && task.status === 'completed') {
      if (open.length) lines.push(`Warning: task #${id} was completed while ${withStatus(tasks, open)}, which it waits for, ${open.length > 1 ? 'are' : 'is'} not completed. Check that the dependency is really satisfied.`)
      const unblocked = task.blocks.map((b) => findTask(tasks, b)).filter((t) => t && t.status === 'pending' && !openBlockers(tasks, t).length)
      if (unblocked.length) lines.push(`Now unblocked: ${unblocked.slice(0, MAX_CITED).map((t) => `#${t.id} ${t.content}`).join(', ')}.`)
      lines.push('', nextStep(tasks, ctx.promptProfile))
      const warning = activeWarning(tasks)
      if (warning) lines.push(warning)
    } else if (changes.includes('status')) {
      lines.push('', nextStep(tasks, ctx.promptProfile))
    } else if (blockedByAdded && task.status === 'in_progress' && open.length) {
      lines.push(`Warning: task #${id} is in_progress but now waits for ${withStatus(tasks, open)}. Finish ${open.length > 1 ? 'those tasks' : `#${open[0]}`} first, or set #${id} back to pending.`)
    }
    return { output: lines.join('\n'), display: { task: view(task), changes } }
  },
}

const tools = [TaskCreate, TaskGet, TaskList, TaskUpdate]

module.exports = {
  tools, TaskCreate, TaskGet, TaskList, TaskUpdate,
  taskStatus, parseId, parseIdList, loadTasks, view, nextStep,
}
