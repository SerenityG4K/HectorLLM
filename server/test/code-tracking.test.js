'use strict'

// Suivi des tâches façon Claude Code (tools/tracking.js) : TaskCreate, TaskGet, TaskList,
// TaskUpdate. Appels passés par le registre comme le fait le moteur (normalizeArgs puis
// validateInput puis execute), sur une liste en mémoire ; puis un tour complet du moteur avec
// un faux fournisseur scénarisé (aucun réseau).

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-tracking-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb } = require('../utils/database')
const { defaults } = require('../models/setting')
const sessions = require('../models/codeSession')
const engine = require('../utils/code/engine')
const registry = require('../utils/code/tools')
const tracking = require('../utils/code/tools/tracking')

const projects = []

after(() => {
  try { getDb().close() } catch { /* noop */ }
  for (const dir of [testDir, ...projects]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

// --- Outillage ---------------------------------------------------------------------------

const NO_SHELL = { bash: null, powershell: null }
const toolset = registry.buildToolset({ settings: { code: { taskTools: 'tasks' } }, shellInfo: NO_SHELL })

/** Contexte minimal : liste en mémoire (copiée comme le moteur), écritures comptées, état de session facultatif. */
function makeCtx(initial = [], { state = null, isSubagent = false } = {}) {
  const list = initial.map((t) => (t && typeof t === 'object' ? { ...t } : t))
  const ctx = {
    sets: 0,
    list,
    isSubagent,
    todos: { get: () => list.slice(), set: (next) => { ctx.sets++; list.splice(0, list.length, ...next) } },
  }
  if (state) {
    ctx.sessionState = () => ({ ...state })
    ctx.updateState = (patch) => Object.assign(state, patch)
  }
  return ctx
}

/** Appel complet d'un outil, comme le moteur : normalisation, validation, exécution. */
async function call(name, args, ctx) {
  const tool = registry.resolveTool(toolset, name)
  assert.ok(tool, `outil ${name} introuvable`)
  const input = registry.validateInput(tool, registry.normalizeArgs(tool, args))
  return tool.execute(input, ctx)
}

const norm = (name, args) => {
  const tool = toolset.byName[name]
  return registry.validateInput(tool, registry.normalizeArgs(tool, args))
}

async function seed(ctx, ...subjects) {
  for (const subject of subjects) await call('TaskCreate', { subject, description: `Faire : ${subject}` }, ctx)
}

// --- Registre ----------------------------------------------------------------------------

test('registre : outils actifs seulement avec taskTools « tasks », non différés, aussi pour les sous-agents, TodoWrite absent', () => {
  const names = ['TaskCreate', 'TaskGet', 'TaskList', 'TaskUpdate']
  const tasks = registry.buildToolset({ settings: { code: { taskTools: 'tasks' } }, shellInfo: NO_SHELL, toolSearch: 'always' })
  for (const n of names) {
    assert.ok(tasks.byName[n], `${n} présent`)
    assert.ok(tasks.definitions.some((d) => d.function.name === n), `${n} envoyé au modèle (jamais différé)`)
    assert.equal(tasks.byName[n].kind, 'meta')
    assert.equal(tasks.byName[n].readOnly, true)
  }
  assert.ok(!tasks.byName.TodoWrite, 'TodoWrite remplacé')
  const order = tasks.tools.map((t) => t.name).filter((n) => names.includes(n))
  assert.deepEqual(order, names, 'ordre stable de Claude Code')

  const todo = registry.buildToolset({ settings: { code: {} }, shellInfo: NO_SHELL })
  assert.ok(todo.byName.TodoWrite)
  for (const n of names) assert.ok(!todo.byName[n], `${n} absent par défaut (taskTools « todo »)`)

  const sub = registry.buildToolset({ settings: { code: { taskTools: 'tasks' } }, shellInfo: NO_SHELL, isSubagent: true })
  for (const n of names) assert.ok(sub.byName[n], `${n} donné aux sous-agents`)

  // Noms approximatifs d'autres harnais.
  assert.equal(registry.resolveTool(tasks, 'create_task').name, 'TaskCreate')
  assert.equal(registry.resolveTool(tasks, 'functions.task_update').name, 'TaskUpdate')
  assert.equal(registry.resolveTool(tasks, 'list_tasks').name, 'TaskList')
  // Schémas façon Claude Code.
  assert.deepEqual(toolset.byName.TaskCreate.inputSchema.required, ['subject', 'description'])
  assert.deepEqual(toolset.byName.TaskUpdate.inputSchema.properties.status.enum, ['pending', 'in_progress', 'completed', 'deleted'])
  assert.deepEqual(toolset.byName.TaskList.inputSchema.properties, {})
})

// --- TaskCreate --------------------------------------------------------------------------

test('TaskCreate : ids croissants, forme d’affichage et de stockage du contrat, étape suivante', async () => {
  const ctx = makeCtx()
  const r1 = await call('TaskCreate', { subject: 'Run the build', description: 'npm run build passes', activeForm: 'Running the build' }, ctx)
  assert.equal(r1.output.split('\n')[0], 'Task #1 created successfully: Run the build')
  assert.match(r1.output, /set task #1 in_progress with TaskUpdate before you start working on it/)
  assert.deepEqual(r1.display, {
    task: { id: '1', subject: 'Run the build', description: 'npm run build passes', status: 'pending', activeForm: 'Running the build', blockedBy: [], blocks: [] },
  })
  const r2 = await call('TaskCreate', { subject: 'Fix the type errors', description: '' }, ctx)
  assert.equal(r2.display.task.id, '2')
  assert.equal(r2.display.task.activeForm, 'Fix the type errors', 'forme active par défaut = sujet')
  assert.deepEqual(ctx.list, [
    { id: '1', content: 'Run the build', description: 'npm run build passes', status: 'pending', activeForm: 'Running the build', blockedBy: [], blocks: [] },
    { id: '2', content: 'Fix the type errors', description: '', status: 'pending', activeForm: 'Fix the type errors', blockedBy: [], blocks: [] },
  ])
  // Une tâche en cours : la nouvelle attend son tour.
  await call('TaskUpdate', { taskId: '1', status: 'in_progress' }, ctx)
  const r3 = await call('TaskCreate', { subject: 'Re-run the build', description: 'green', metadata: { area: 'ci', skip: null } }, ctx)
  assert.match(r3.output, /Task #1 is in progress: keep working on it, and set #3 in_progress with TaskUpdate when you start it\./)
  assert.deepEqual(ctx.list[2].metadata, { area: 'ci' }, 'métadonnées sans valeurs nulles')
  assert.equal(r3.display.task.metadata, undefined, 'métadonnées hors de la forme d’affichage')
})

test('TaskCreate : tolérances (alias, sujet sur plusieurs lignes, puces, description seule, lot)', async () => {
  assert.deepEqual(norm('TaskCreate', { title: 'Lire le code', details: 'Comprendre le parseur', active_form: 'Lecture du code' }),
    { subject: 'Lire le code', description: 'Comprendre le parseur', activeForm: 'Lecture du code' })
  assert.deepEqual(norm('TaskCreate', { content: '- [ ] 2. Écrire les tests\nCouvrir les cas limites\n' }),
    { subject: 'Écrire les tests', description: 'Couvrir les cas limites' })
  assert.deepEqual(norm('TaskCreate', { subject: 'Livrer' }), { subject: 'Livrer', description: '' }, 'description absente tolérée')
  assert.deepEqual(norm('TaskCreate', { description: 'Corriger le bug de connexion. Il plante au second essai.' }),
    { description: 'Corriger le bug de connexion. Il plante au second essai.', subject: 'Corriger le bug de connexion' })
  assert.deepEqual(norm('TaskCreate', '{"subject": "A", "description": "B", "metadata": "priorité haute"}'), { subject: 'A', description: 'B', metadata: { note: 'priorité haute' } })
  assert.deepEqual(norm('TaskCreate', { subject: 'A', description: 'B', activeForm: '  ' }), { subject: 'A', description: 'B' })
  // Lot d'une seule tâche : accepté ; plusieurs : erreur listant les appels à faire, rien de créé.
  assert.deepEqual(norm('TaskCreate', { todos: [{ content: 'Seule', status: 'pending', activeForm: 'Seule en cours' }] }),
    { subject: 'Seule', activeForm: 'Seule en cours', description: '' })
  assert.throws(() => norm('TaskCreate', { tasks: [{ content: 'A' }, 'B', { title: 'C', description: 'c' }] }),
    /^Error: TaskCreate creates ONE task per call, and this call contains 3: nothing was created\. Call TaskCreate once for each task[\s\S]*- \{"subject":"A","description":""\}\n- \{"subject":"B","description":""\}\n- \{"subject":"C","description":"c"\}$/)
  assert.throws(() => norm('TaskCreate', { subject: ['A', 'B'] }), /contains 2/)
  assert.throws(() => norm('TaskCreate', { subject: '  ' }), /InputValidationError: TaskCreate[\s\S]*`subject` must not be empty/)
  assert.throws(() => norm('TaskCreate', {}), /InputValidationError: TaskCreate[\s\S]*required parameter `subject` is missing/)
  // Idempotence : une seconde normalisation ne change rien.
  const tool = toolset.byName.TaskCreate
  const once = tool.normalize({ content: '1. A\nB' })
  assert.deepEqual(tool.normalize({ ...once }), once)
})

test('TaskCreate : une tâche ouverte de même sujet n’est pas recréée', async () => {
  const ctx = makeCtx()
  await call('TaskCreate', { subject: 'Run the tests', description: 'all green' }, ctx)
  const dup = await call('TaskCreate', { subject: 'run  the TESTS', description: '' }, ctx)
  assert.match(dup.output, /^Task #1 already exists with this subject \(status: pending\): no new task was created\. Use TaskUpdate with taskId "1" to change it\./)
  assert.equal(dup.display.task.id, '1')
  assert.equal(ctx.list.length, 1)
  // Description différente : tâche distincte ; tâche terminée : on peut la refaire.
  await call('TaskCreate', { subject: 'Run the tests', description: 'only the parser suite' }, ctx)
  await call('TaskUpdate', { taskId: '1', status: 'completed' }, ctx)
  const again = await call('TaskCreate', { subject: 'Run the tests', description: 'all green' }, ctx)
  assert.equal(again.display.task.id, '3')
  assert.equal(ctx.list.length, 3)

  // Sujets en écritures non latines : comparés tels quels (pas réduits à une chaîne vide).
  const intl = makeCtx()
  await call('TaskCreate', { subject: 'Запустить тесты', description: '' }, intl)
  await call('TaskCreate', { subject: 'Исправить ошибку', description: '' }, intl)
  await call('TaskCreate', { subject: '运行测试', description: '' }, intl)
  assert.deepEqual(intl.list.map((t) => t.id), ['1', '2', '3'])
  const dupIntl = await call('TaskCreate', { subject: 'запустить  тесты.', description: '' }, intl)
  assert.match(dupIntl.output, /^Task #1 already exists/)
})

// --- TaskGet -----------------------------------------------------------------------------

test('TaskGet : détails complets, identifiants approximatifs, erreur actionnable', async () => {
  const ctx = makeCtx()
  await seed(ctx, 'Run the build', 'Fix the errors')
  await call('TaskUpdate', { taskId: '2', addBlockedBy: ['1'], owner: 'agent_1', activeForm: 'Fixing the errors', metadata: { file: 'src/a.ts' } }, ctx)
  for (const taskId of ['2', '#2', 2, 'task 2', 'Task #2: Fix the errors', '02', { id: 2 }]) {
    assert.equal(norm('TaskGet', { taskId }).taskId, '2', `taskId ${JSON.stringify(taskId)}`)
  }
  assert.deepEqual(norm('TaskGet', { id: '#2' }), { taskId: '2' })
  assert.deepEqual(norm('TaskGet', { task_id: 2 }), { taskId: '2' })

  const r = await call('TaskGet', { taskId: '#2' }, ctx)
  assert.equal(r.output, [
    'Task #2: Fix the errors',
    'Status: pending',
    'Description: Faire : Fix the errors',
    'Active form: Fixing the errors',
    'Owner: agent_1',
    'Blocked by: #1 (pending)',
    'Metadata: {"file":"src/a.ts"}',
    '',
    'It is blocked by #1 (pending), not completed yet: finish #1 first.',
  ].join('\n'))
  assert.deepEqual(r.display, {
    task: { id: '2', subject: 'Fix the errors', description: 'Faire : Fix the errors', status: 'pending', activeForm: 'Fixing the errors', owner: 'agent_1', blockedBy: ['1'], blocks: [] },
  })
  const first = await call('TaskGet', { taskId: '1' }, ctx)
  assert.match(first.output, /Blocks: #2 \(pending\)\n\nSet it in_progress with TaskUpdate before you start working on it\.$/)

  await assert.rejects(call('TaskGet', { taskId: '7' }, ctx),
    /^Error: Task #7 not found\. Existing tasks: #1 Run the build \[pending\], #2 Fix the errors \[pending\]\. Use the number shown after # as taskId \(call TaskList to see the whole list\)\.$/)
  await assert.rejects(call('TaskGet', { taskId: '1' }, makeCtx()), /Task #1 not found\. The task list is empty: create tasks with TaskCreate\./)
  assert.throws(() => norm('TaskGet', {}), /required parameter `taskId` is missing/)
})

// --- TaskList ----------------------------------------------------------------------------

test('TaskList : une ligne par tâche, bloqueurs ouverts seulement, résumé et prochaine tâche', async () => {
  const empty = await call('TaskList', {}, makeCtx())
  assert.equal(empty.output, 'No tasks found. When the work has 3 or more steps, create one task per step with TaskCreate.')
  assert.deepEqual(empty.display, { tasks: [] })

  const ctx = makeCtx()
  await seed(ctx, 'Run the build', 'Fix the type errors', 'Re-run the build')
  await call('TaskUpdate', { taskId: '3', addBlockedBy: '#1, #2' }, ctx)
  await call('TaskUpdate', { taskId: '1', status: 'completed' }, ctx)
  await call('TaskUpdate', { taskId: '2', status: 'in_progress', owner: 'main' }, ctx)
  const r = await call('TaskList', { verbose: true }, ctx)
  assert.equal(r.output, [
    '#1 [completed] Run the build',
    '#2 [in_progress] Fix the type errors (owner: main)',
    '#3 [pending] Re-run the build [blocked by #2]',
    '',
    '3 tasks: 1 completed, 1 in progress, 1 pending.',
    'Continue with task #2 (in_progress): Fix the type errors. Mark it completed with TaskUpdate as soon as it is fully done.',
  ].join('\n'))
  assert.deepEqual(r.display.tasks.map((t) => [t.id, t.status, t.blockedBy, t.blocks]), [
    ['1', 'completed', [], ['3']],
    ['2', 'in_progress', [], ['3']],
    ['3', 'pending', ['1', '2'], []],
  ], 'relations complètes dans l’affichage')
  assert.equal(r.display.tasks[1].owner, 'main')
  assert.equal('owner' in r.display.tasks[0], false, 'owner absent quand il n’y en a pas')

  // Deux tâches en cours (même propriétaire) : mise en garde.
  await call('TaskUpdate', { taskId: '3', status: 'in_progress', owner: 'main' }, ctx)
  const two = await call('TaskList', {}, ctx)
  assert.match(two.output, /\nNote: 2 tasks owned by main are in_progress \(#2, #3\)\. Keep exactly one task in_progress/)
  // Propriétaires différents (agents distincts) : légitime.
  await call('TaskUpdate', { taskId: '3', owner: 'agent_2' }, ctx)
  assert.doesNotMatch((await call('TaskList', {}, ctx)).output, /Note:/)
})

// --- TaskUpdate --------------------------------------------------------------------------

test('TaskUpdate : statuts synonymes, en cours puis terminé, tâches débloquées, rapport final', async () => {
  for (const [raw, status] of [['doing', 'in_progress'], ['In Progress', 'in_progress'], ['done', 'completed'], ['FINISHED', 'completed'],
    ['todo', 'pending'], ['blocked', 'pending'], ['on hold', 'pending'], ['cancelled', 'deleted'], ['Removed', 'deleted'], ["won't do", 'deleted']]) {
    assert.equal(norm('TaskUpdate', { taskId: '1', status: raw }).status, status, raw)
  }
  assert.throws(() => norm('TaskUpdate', { taskId: '1', status: 'bof' }), /InputValidationError: TaskUpdate[\s\S]*`status` must be one of: "pending", "in_progress", "completed", "deleted"/)
  assert.deepEqual(norm('TaskUpdate', { id: '#3', state: 'done', title: 'Nouveau', assignee: ' agent_1 ', depends_on: 'task 1 and task 2', blocks: [4, '#5'] }),
    { taskId: '3', status: 'completed', subject: 'Nouveau', owner: 'agent_1', addBlockedBy: ['1', '2'], addBlocks: ['4', '5'] })
  assert.deepEqual(norm('TaskUpdate', { taskId: 3, owner: null }), { taskId: '3', owner: '' }, 'owner null = retirer le propriétaire')
  assert.deepEqual(norm('TaskUpdate', { taskId: '3', addBlockedBy: '[1, 2]' }), { taskId: '3', addBlockedBy: ['1', '2'] })
  assert.deepEqual(norm('TaskUpdate', { taskId: '3', addBlockedBy: 2 }), { taskId: '3', addBlockedBy: ['2'] })

  const ctx = makeCtx()
  await seed(ctx, 'Run the build', 'Fix the type errors', 'Re-run the build')
  await call('TaskUpdate', { taskId: '2', addBlocks: ['3'] }, ctx)
  const start = await call('TaskUpdate', { taskId: '1', status: 'doing' }, ctx)
  assert.equal(start.output, 'Updated task #1 status.\n\nNow work on task #1: Run the build.\nDescription: Faire : Run the build\nMark it completed with TaskUpdate as soon as it is fully done.')
  assert.deepEqual(start.display.changes, ['status'])
  assert.equal(start.display.task.status, 'in_progress')

  const done = await call('TaskUpdate', { taskId: '1', status: 'done' }, ctx)
  assert.equal(done.output, 'Updated task #1 status.\n\nNext available task: #2 Fix the type errors. Set it in_progress with TaskUpdate before you start working on it.')
  await call('TaskUpdate', { taskId: '2', status: 'in_progress' }, ctx)
  const second = await call('TaskUpdate', { taskId: '2', status: 'completed' }, ctx)
  assert.match(second.output, /^Updated task #2 status\.\nNow unblocked: #3 Re-run the build\.\n\nNext available task: #3 Re-run the build\./)
  await call('TaskUpdate', { taskId: '3', status: 'in_progress' }, ctx)
  const last = await call('TaskUpdate', { taskId: '3', status: 'completed' }, ctx)
  assert.equal(last.output, 'Updated task #3 status.\n\nAll tasks are completed. If the work is verified (the checks you ran after your last edit pass), write your final report to the user now.')
  assert.deepEqual(ctx.list.map((t) => t.status), ['completed', 'completed', 'completed'])
})

test('TaskUpdate : mises en garde (bloqueur non terminé, plusieurs tâches en cours)', async () => {
  const ctx = makeCtx()
  await seed(ctx, 'A', 'B', 'C')
  await call('TaskUpdate', { taskId: '2', addBlockedBy: ['1'] }, ctx)
  const early = await call('TaskUpdate', { taskId: '2', status: 'in_progress' }, ctx)
  assert.match(early.output, /^Updated task #2 status\.\nWarning: task #2 is blocked by #1 \(pending\), not completed yet\. Finish #1 first unless the dependency no longer applies\.\n\nNow work on task #2: B\./)
  const second = await call('TaskUpdate', { taskId: '3', status: 'in_progress' }, ctx)
  assert.match(second.output, /\nNote: 2 tasks are in_progress \(#2, #3\)\. Keep exactly one task in_progress — the one you are working on now/)
  const closed = await call('TaskUpdate', { taskId: '2', status: 'completed' }, ctx)
  assert.match(closed.output, /Warning: task #2 was completed while #1 \(pending\), which it waits for, is not completed\. Check that the dependency is really satisfied\./)
  assert.match(closed.output, /Continue with task #3 \(in_progress\): C\./)
  // Une tâche en cours qui se met à attendre une tâche ouverte.
  const wait = await call('TaskUpdate', { taskId: '3', addBlockedBy: ['1'] }, ctx)
  assert.equal(wait.output, 'Updated task #3 blockedBy.\nWarning: task #3 is in_progress but now waits for #1 (pending). Finish #1 first, or set #3 back to pending.')
})

test('TaskUpdate : dépendances symétriques, cycles et tâches inconnues refusés sans rien modifier', async () => {
  const ctx = makeCtx()
  await seed(ctx, 'A', 'B', 'C', 'D')
  const r = await call('TaskUpdate', { taskId: '1', addBlocks: ['2', '3'] }, ctx)
  assert.deepEqual(r.display.changes, ['blocks'])
  await call('TaskUpdate', { taskId: '4', addBlockedBy: ['3'] }, ctx)
  const byId = (id) => ctx.list.find((t) => t.id === id)
  assert.deepEqual([byId('1').blocks, byId('2').blockedBy, byId('3').blockedBy, byId('3').blocks, byId('4').blockedBy], [['2', '3'], ['1'], ['1'], ['4'], ['3']])
  const snapshot = JSON.stringify(ctx.list)
  const sets = ctx.sets
  // 4 attend 3 qui attend 1 : 1 ne peut pas attendre 4 (cycle indirect).
  await assert.rejects(call('TaskUpdate', { taskId: '1', addBlockedBy: ['4'], status: 'in_progress' }, ctx),
    /^Error: Cannot make #1 wait for #4: #4 already waits for #1 \(directly or through other tasks\), so this would create a dependency cycle\. Nothing was changed\.$/)
  // Cycle formé dans le même appel.
  await assert.rejects(call('TaskUpdate', { taskId: '2', addBlocks: ['4'], addBlockedBy: ['4'] }, ctx), /dependency cycle/)
  await assert.rejects(call('TaskUpdate', { taskId: '2', addBlockedBy: ['9', '8'], subject: 'X' }, ctx),
    /^Error: Unknown task IDs in the dependencies: #9, #8\. Existing tasks: #1 A \[pending\], #2 B \[pending\], #3 C \[pending\], #4 D \[pending\]\. Nothing was changed\.$/)
  await assert.rejects(call('TaskUpdate', { taskId: '2', addBlocks: ['2'] }, ctx), /Task #2 cannot block or wait for itself\. Nothing was changed\./)
  assert.equal(JSON.stringify(ctx.list), snapshot, 'mise à jour atomique : rien n’a bougé')
  assert.equal(ctx.sets, sets, 'aucune écriture')
  // Dépendance déjà présente : rien à changer.
  const same = await call('TaskUpdate', { taskId: '2', addBlockedBy: ['1'] }, ctx)
  assert.match(same.output, /^Task #2 unchanged: it already has these dependencies and metadata\./)
  assert.deepEqual(same.display.changes, [])
})

test('TaskUpdate : suppression (tâche et références retirées), sujet, propriétaire, métadonnées, rien à changer', async () => {
  const ctx = makeCtx()
  await seed(ctx, 'A', 'B', 'C')
  await call('TaskUpdate', { taskId: '2', addBlockedBy: ['1'], addBlocks: ['3'] }, ctx)
  const del = await call('TaskUpdate', { taskId: '#2', status: 'cancelled', subject: 'ignoré' }, ctx)
  assert.equal(del.output, 'Task #2 deleted: B.\nIt was also removed from the dependencies of #3, #1.\n\nNext available task: #1 A. Set it in_progress with TaskUpdate before you start working on it.')
  assert.deepEqual(del.display, {
    task: { id: '2', subject: 'B', description: 'Faire : B', status: 'pending', activeForm: 'B', blockedBy: ['1'], blocks: ['3'] },
    changes: ['status'],
    deleted: true,
  })
  assert.deepEqual(ctx.list.map((t) => [t.id, t.blockedBy, t.blocks]), [['1', [], []], ['3', [], []]])
  await assert.rejects(call('TaskGet', { taskId: '2' }, ctx), /Task #2 not found/)

  // Sujet : la forme active par défaut suit ; une forme active explicite est gardée.
  const ren = await call('TaskUpdate', { taskId: '1', subject: 'A bis', description: 'nouvelle description' }, ctx)
  assert.equal(ren.output, 'Updated task #1 subject, description.')
  assert.deepEqual([ctx.list[0].content, ctx.list[0].activeForm, ctx.list[0].description], ['A bis', 'A bis', 'nouvelle description'])
  await call('TaskUpdate', { taskId: '1', activeForm: 'Faisant A' }, ctx)
  await call('TaskUpdate', { taskId: '1', subject: 'A ter' }, ctx)
  assert.equal(ctx.list[0].activeForm, 'Faisant A')

  // Propriétaire posé puis retiré ; métadonnées fusionnées, clé nulle supprimée.
  await call('TaskUpdate', { taskId: '1', owner: 'agent_3', metadata: { a: 1, b: 2 } }, ctx)
  assert.deepEqual([ctx.list[0].owner, ctx.list[0].metadata], ['agent_3', { a: 1, b: 2 }])
  const meta = await call('TaskUpdate', { taskId: '1', owner: '', metadata: { b: null, c: 'x' } }, ctx)
  assert.deepEqual(meta.display.changes, ['owner', 'metadata'])
  assert.equal('owner' in ctx.list[0], false)
  assert.deepEqual(ctx.list[0].metadata, { a: 1, c: 'x' })

  await assert.rejects(call('TaskUpdate', { taskId: '1' }, ctx),
    /^Error: Nothing to update: besides taskId, give at least one of status, subject, description, activeForm, owner, addBlocks, addBlockedBy or metadata\. For example \{"taskId": "1", "status": "completed"\}\.$/)
  const unchanged = await call('TaskUpdate', { taskId: '1', status: 'pending', subject: 'A ter' }, ctx)
  assert.match(unchanged.output, /^Task #1 unchanged: it already has these values \(status: pending, subject: A ter\)\.\n\nNext available task: #1 A ter\./)
  await assert.rejects(call('TaskUpdate', { taskId: '42', status: 'completed' }, ctx), /^Error: Task #42 not found\. Existing tasks: #1 A ter \[pending\], #3 C \[pending\]\./)
})

// --- Liste héritée de TodoWrite, numéros jamais réutilisés -----------------------------------

test('éléments sans id (TodoWrite) : ids attribués à la première utilisation et enregistrés ; numéros jamais réutilisés', async () => {
  const state = {}
  const ctx = makeCtx([
    { content: 'Lire', status: 'completed', activeForm: 'Lecture' },
    { content: 'Écrire', status: 'in_progress', activeForm: 'Écriture' },
    { content: 'Tester', status: 'done' },
    null,
    { content: '   ', status: 'pending' },
  ], { state })
  const r = await call('TaskList', {}, ctx)
  assert.match(r.output, /^#1 \[completed\] Lire\n#2 \[in_progress\] Écrire\n#3 \[completed\] Tester\n/)
  assert.equal(ctx.sets, 1, 'ids enregistrés dès la lecture')
  assert.deepEqual(ctx.list[2], { id: '3', content: 'Tester', description: '', status: 'completed', activeForm: 'Tester', blockedBy: [], blocks: [] })
  assert.equal(state.todoSeq, 3, 'dernier numéro gardé dans l’état de session')
  await call('TaskList', {}, ctx)
  assert.equal(ctx.sets, 1, 'liste déjà propre : aucune écriture de plus')

  // Suppression du dernier numéro : le suivant n'est pas réutilisé.
  await call('TaskUpdate', { taskId: '3', status: 'deleted' }, ctx)
  const created = await call('TaskCreate', { subject: 'Livrer', description: '' }, ctx)
  assert.equal(created.display.task.id, '4')
  assert.equal(state.todoSeq, 4)
  // Tour suivant (nouvel objet ctx.todos, comme le moteur) : le numéro vient de l'état de session.
  await call('TaskUpdate', { taskId: '4', status: 'deleted' }, ctx)
  const nextTurn = makeCtx(ctx.list, { state })
  assert.equal((await call('TaskCreate', { subject: 'Encore', description: '' }, nextTurn)).display.task.id, '5')

  // Doublons d'id et relations orphelines ou asymétriques réparés.
  const messy = makeCtx([
    { id: '7', content: 'X', status: 'pending', blocks: ['8', '99', '7'] },
    { id: '7', content: 'Y', status: 'weird' },
    { id: 8, content: 'Z', status: 'pending', blockedBy: [] },
  ])
  const fixed = await call('TaskList', {}, messy)
  assert.deepEqual(fixed.display.tasks.map((t) => [t.id, t.status, t.blockedBy, t.blocks]), [['7', 'pending', [], ['8']], ['9', 'pending', [], []], ['8', 'pending', ['7'], []]])
})

test('sous-agent : liste locale, l’état de la session n’est pas touché', async () => {
  let touched = false
  const ctx = makeCtx([], { isSubagent: true })
  ctx.sessionState = () => { touched = true; return { todoSeq: 50 } }
  ctx.updateState = () => { touched = true }
  await seed(ctx, 'A', 'B')
  assert.deepEqual(ctx.list.map((t) => t.id), ['1', '2'])
  assert.equal(touched, false)
  await assert.rejects(call('TaskList', {}, { todos: null }), /The task list is not available in this session\./)
})

// --- Tour complet du moteur -------------------------------------------------------------------

function fakeProvider(script) {
  const calls = []
  let i = 0
  return {
    model: 'fake-model',
    baseUrl: 'http://fake.test/tracking',
    calls,
    async getContextLength() { return 65536 }, // 64k : le prompt de Code et les outils d'un petit modèle (≈ 30k jetons estimés depuis le 18 déc. 2026, textes repris de Claude Code) dépassent le seuil de compaction d'une fenêtre de 32k.
    async generateTitle() { return 'Titre' },
    async streamChat({ messages, tools = [], onToken, onUsage }) {
      calls.push({ messages: JSON.parse(JSON.stringify(messages)), tools: tools.map((t) => t.function.name) })
      const step = script[i++]
      if (!step) throw new Error('Scénario épuisé')
      if (step.content) onToken(step.content)
      onUsage?.({ promptTokens: 100, completionTokens: 10, totalTokens: 110 })
      return { toolCalls: (step.calls || []).map((c) => ({ id: '', name: c.name, arguments: JSON.stringify(c.args) })) }
    },
  }
}

test('moteur : TaskCreate / TaskUpdate dans un vrai tour (événements todos, liste et numéro persistés, tour suivant)', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-tracking-proj-'))
  projects.push(root)
  const sessionId = 'tracking-turn'
  sessions.createSession({ id: sessionId, root, mode: 'default', providerId: 'fake', model: 'fake-model' })
  // Compteurs du registre des tâches de fond (background.js) : clé distincte, jamais écrasée.
  sessions.updateSessionState(sessionId, { taskSeq: { shell: 4, agent: 1 } })
  const provider = fakeProvider([
    { calls: [
      { name: 'TaskCreate', args: { subject: 'Lire le code', description: 'Comprendre', activeForm: 'Lecture du code' } },
      { name: 'create_task', args: { title: 'Corriger le bug', description: 'Le test passe' } },
    ] },
    { calls: [{ name: 'TaskUpdate', args: { taskId: '#1', status: 'in_progress' } }] },
    { calls: [{ name: 'TaskUpdate', args: { taskId: 1, status: 'done' } }, { name: 'TaskList', args: {} }] },
    { content: 'Fini.' },
  ])
  const events = []
  const settings = defaults()
  settings.code = { ...settings.code, taskTools: 'tasks' }
  const result = await engine.runTurn({
    sessionId, provider, settings,
    input: { userMessageId: 'u-tracking', assistantMessageId: 'a-tracking', text: 'Corrige le bug', display: 'Corrige le bug', kind: 'prompt', images: [] },
    emit: (e) => events.push(e),
    interact: {},
  })
  assert.equal(result.status, 'completed', result.error)
  assert.ok(provider.calls[0].tools.includes('TaskCreate') && !provider.calls[0].tools.includes('TodoWrite'))
  const results = provider.calls[1].messages.filter((m) => m.role === 'tool')
  assert.match(results[0].content, /^Task #1 created successfully: Lire le code/)
  assert.match(results[1].content, /^Task #2 created successfully: Corriger le bug/)
  const list = provider.calls[3].messages.filter((m) => m.role === 'tool').at(-1).content
  assert.match(list, /^#1 \[completed\] Lire le code\n#2 \[pending\] Corriger le bug\n\n2 tasks: 1 completed, 0 in progress, 1 pending\.\nNext available task: #2 Corriger le bug\./)

  const todosEvents = events.filter((e) => e.type === 'todos')
  assert.ok(todosEvents.length >= 4, 'un événement todos par écriture')
  assert.deepEqual(todosEvents.at(-1).todos.map((t) => [t.id, t.content, t.status, t.activeForm]), [['1', 'Lire le code', 'completed', 'Lecture du code'], ['2', 'Corriger le bug', 'pending', 'Corriger le bug']])
  const saved = sessions.getSession(sessionId)
  assert.deepEqual(saved.todos.map((t) => t.id), ['1', '2'])
  assert.equal(saved.state.todoSeq, 2, 'numéro gardé dans l’état de session')
  assert.deepEqual(saved.state.taskSeq, { shell: 4, agent: 1 }, 'compteurs des tâches de fond intacts')
  const ends = events.filter((e) => e.type === 'tool_end')
  assert.deepEqual(ends.map((e) => e.status), ['success', 'success', 'success', 'success', 'success'])
  const createEnd = events.find((e) => e.type === 'tool_end' && /Task #1 created/.test(e.output))
  assert.deepEqual(createEnd.display.task, { id: '1', subject: 'Lire le code', description: 'Comprendre', status: 'pending', activeForm: 'Lecture du code', blockedBy: [], blocks: [] })

  // Tour suivant : la liste est relue et le prochain numéro continue la séquence.
  const provider2 = fakeProvider([
    { calls: [{ name: 'TaskCreate', args: { subject: 'Relancer les tests', description: '' } }] },
    { content: 'ok' },
  ])
  const r2 = await engine.runTurn({
    sessionId, provider: provider2, settings,
    input: { userMessageId: 'u-tracking-2', assistantMessageId: 'a-tracking-2', text: 'Ajoute une tâche', display: 'Ajoute une tâche', kind: 'prompt', images: [] },
    emit: () => {}, interact: {},
  })
  assert.equal(r2.status, 'completed', r2.error)
  assert.match(provider2.calls[1].messages.filter((m) => m.role === 'tool').at(-1).content, /^Task #3 created successfully: Relancer les tests/)
  assert.equal(sessions.getSession(sessionId).state.todoSeq, 3)
})
