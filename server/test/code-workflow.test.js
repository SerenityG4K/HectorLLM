'use strict'

// Outil Workflow (tools/workflow.js) : analyse du script (meta littéral pur, syntaxe), bac à
// sable (thread dédié + contexte vm sans require/process), agent() avec et sans schéma,
// parallel(), pipeline(), plafond de concurrence, tâche de fond (notification, TaskOutput,
// TaskStop), workflows enregistrés, aperçu et décision de permission. Faux ctx : aucun modèle.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-workflow-'))
process.env.HECTOR_DATA_DIR = testDir
const background = require('../utils/code/background')
const { SessionTasks } = background
const wf = require('../utils/code/tools/workflow')
const { Workflow, createWorkflowTool, parseWorkflowScript } = wf
const permissions = require('../utils/code/permissions')
const registry = require('../utils/code/tools')

background.setDeps({ runtime: { emit() {} } })

const projects = []
after(() => {
  for (const dir of [testDir, ...projects]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

// --- Outillage --------------------------------------------------------------------------

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

function project(files = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-workflow-proj-'))
  projects.push(dir)
  for (const [name, content] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true })
    fs.writeFileSync(path.join(dir, name), content)
  }
  return dir
}

const META = "export const meta = { name: 'test-flow', description: 'A test workflow', phases: [{ title: 'One' }, { title: 'Two', detail: 'second' }] }"

/** Faux sous-agent : `reply(prompt, call)` → texte (ou { text, toolCalls }) ; suit la concurrence. */
function fakeAgents(reply = (p) => `report: ${p.split('\n')[0]}`, { delay = 5 } = {}) {
  const state = { calls: [], running: 0, max: 0, aborted: 0 }
  state.run = async ({ prompt, subagentType, description, signal, onStep }) => {
    const call = { prompt, subagentType, description, index: state.calls.length }
    state.calls.push(call)
    state.running++
    state.max = Math.max(state.max, state.running)
    try {
      onStep?.('Read', 'src/a.js', 1)
      const wait = typeof delay === 'function' ? delay(prompt, call) : delay
      await new Promise((resolve, reject) => {
        const timer = setTimeout(resolve, wait)
        signal?.addEventListener?.('abort', () => { clearTimeout(timer); state.aborted++; reject(Object.assign(new Error('aborted'), { name: 'AbortError' })) }, { once: true })
      })
      const out = await reply(prompt, call)
      if (out instanceof Error) throw out
      return typeof out === 'object' && out !== null ? { toolCalls: 2, agentId: `agent_${call.index + 1}`, ...out } : { text: String(out), toolCalls: 2, agentId: `agent_${call.index + 1}` }
    } finally {
      state.running--
    }
  }
  return state
}

function makeCtx({ agents = fakeAgents(), root = null, settings = { code: {} }, providerInfo = { isLocal: true }, ...rest } = {}) {
  const dir = root || project()
  const reg = new SessionTasks('wf-test', { persistIds: false })
  return {
    sessionId: 'wf-test', root: dir, projectRoot: dir, cwd: dir, dataDir: testDir, background: reg,
    settings, providerInfo, isSubagent: false, toolCallId: 'call_1',
    runHeadlessAgent: agents.run,
    agents,
    ...rest,
  }
}

/** Lance un workflow et attend sa fin : { entry, ctx, res, notes }. */
async function run(script, { args, ctx = makeCtx(), tool = Workflow, input = null, timeout = 15000 } = {}) {
  const params = input || { script, ...(args !== undefined ? { args } : {}) }
  const prepared = await tool.prepare(params, ctx)
  const res = await tool.execute(params, ctx, prepared)
  const entry = ctx.background.get(res.display.taskId)
  await entry.meta.wait(timeout)
  return { entry, ctx, res, prepared, notes: ctx.background.drain() }
}

const body = (code) => `${META}\n${code}`

// --- Analyse du script ------------------------------------------------------------------

test('meta : littéral pur accepté (commentaires, bloc Markdown, export facultatif, phases en texte)', () => {
  const parsed = parseWorkflowScript(`// en-tête
/* bloc */
export const meta = {
  name: "audit", // commentaire
  description: 'Audit the code',
  phases: ['Find', { title: \`Verify\`, detail: 'one per finding', extra: [1, -2.5, 0x10, true, null] }],
  whenToUse: 'audits',
}
return meta.name`)
  assert.deepEqual(parsed.meta, { name: 'audit', description: 'Audit the code', phases: [{ title: 'Find' }, { title: 'Verify', detail: 'one per finding' }], whenToUse: 'audits' })
  assert.match(parsed.wrapped, /^\(async function \(\) \{ 'use strict';\n/)
  assert.match(parsed.wrapped, / {7}const meta = \{/) // « export » remplacé par des espaces

  const fenced = parseWorkflowScript("```js\nconst meta = { name: 'x', description: 'y' }\nreturn 1\n```")
  assert.equal(fenced.meta.name, 'x')
  assert.equal(fenced.lineShift, 1)
  assert.deepEqual(fenced.meta.phases, [])
})

test('meta : tout ce qui n\'est pas littéral est refusé avec la position', () => {
  const cases = [
    ["export const meta = { name: NAME, description: 'd' }", /"NAME" is a variable or expression.*line 1, column 29/],
    ["export const meta = { name: make('x'), description: 'd' }", /"make\(\.\.\.\)" is a function call/],
    ["export const meta = { ...base, name: 'x', description: 'd' }", /a spread/],
    ["export const meta = { name: `x-${v}`, description: 'd' }", /interpolation/],
    ["export const meta = { name, description: 'd' }", /shorthand property "name"/],
    ["export const meta = { [k]: 'x', description: 'd' }", /computed key/],
    ["export const meta = { name: 'x', description: 'd', get size() { return 1 } }", /accessor or method/],
    ["export const meta = { name: 'x', description: 'd', n: 1 + 2 }", /follows a value/],
    ["export const meta = { name: 'x', description: 'd', list: [1,,2] }", /empty element/],
    ["export const meta = { name: 'x', description: 'd', big: 10n }", /BigInt/],
    ["export const meta = {\n  name: 'x',\n  description: 'd',\n  phases: [{ title: TITLE }],\n}", /line 4, column 21/],
    ["export const meta = { name: 'x', description: 'd'", /never closed/],
  ]
  for (const [script, re] of cases) assert.throws(() => parseWorkflowScript(script), (err) => re.test(err.message) && /pure literal/.test(err.message), script)
  assert.throws(() => parseWorkflowScript("phase('x')\nreturn 1"), /must begin with `export const meta = \{\.\.\.\}`[\s\S]*name: 'review-changes'/)
  assert.throws(() => parseWorkflowScript("export const meta = { description: 'd' }"), /meta\.name is required/)
  assert.throws(() => parseWorkflowScript("export const meta = { name: 'x' }"), /meta\.description is required/)
  assert.throws(() => parseWorkflowScript("export const meta = { name: 'x', description: 'd', phases: 'A' }"), /meta\.phases must be an array/)
  assert.throws(() => parseWorkflowScript("export const meta = { name: 'x', description: 'd', phases: [{ detail: 'no title' }] }"), /meta\.phases\[0\] must be an object with a non-empty title/)
})

test('syntaxe : erreur localisée (ligne, colonne, extrait) avec la consigne adaptée', () => {
  assert.throws(() => parseWorkflowScript(body('const a = 1\nfunction f(x: string) { return x }\nreturn a')), (err) => {
    assert.match(err.message, /syntax error at line 3, column 13: SyntaxError: Unexpected token ':'/)
    assert.match(err.message, / {2}3 \| function f\(x: string\) \{ return x \}\n {4}\| {13}\^/)
    assert.match(err.message, /not TypeScript/)
    return true
  })
  assert.throws(() => parseWorkflowScript(body("import fs from 'node:fs'\nreturn 1")), /line 2[\s\S]*no import or export/)
  assert.throws(() => parseWorkflowScript(body('const x = (1 + \nreturn x')), /syntax error/)
  assert.throws(() => parseWorkflowScript(body('if (true) {\nreturn 1')), /at the end of the script[\s\S]*unclosed/)
  // Bloc Markdown : les lignes restent celles du texte envoyé.
  assert.throws(() => parseWorkflowScript('```js\n' + body('let = 3') + '\n```'), /line 3/)
  // Le script n'est jamais exécuté à l'analyse.
  assert.doesNotThrow(() => parseWorkflowScript(body('while (true) {}')))
})

// --- Exécution : bac à sable --------------------------------------------------------------

test('bac à sable : ni require, ni process, ni génération de code ; Date/Math.random bornés ; console → log', async () => {
  const { entry, notes } = await run(body(`
const probe = (fn) => { try { return fn() } catch (e) { return e.name + ': ' + e.message } }
console.log('via console', 42)
return {
  require: typeof require, process: typeof process, fetch: typeof fetch, timers: typeof setTimeout, buffer: typeof Buffer,
  escape1: probe(() => this === undefined ? 'strict' : 'sloppy'),
  escape2: probe(() => agent.constructor.constructor('return process')()),
  escape3: probe(() => globalThis.constructor.constructor('return process')()),
  escape4: probe(() => ({}).constructor.constructor('return typeof process')()),
  evalCall: probe(() => eval('1 + 1')),
  prepare: probe(() => { Error.prepareStackTrace = (e, frames) => frames; return typeof new Error('x').stack }),
  now: probe(() => Date.now()),
  bare: probe(() => new Date()),
  dated: new Date('2026-01-02T03:04:05Z').toISOString(),
  isDate: new Date(0) instanceof Date,
  random: probe(() => Math.random()),
  max: Math.max(1, 3),
  args: args,
}`), { args: { files: ['a.js'] } })
  assert.equal(entry.status, 'completed')
  const r = JSON.parse(entry.result)
  assert.equal(r.require, 'undefined')
  assert.equal(r.process, 'undefined')
  assert.equal(r.fetch, 'undefined')
  assert.equal(r.timers, 'undefined')
  assert.equal(r.buffer, 'undefined')
  assert.equal(r.escape1, 'strict')
  for (const k of ['escape2', 'escape3', 'escape4', 'evalCall']) assert.match(r[k], /EvalError: Code generation from strings disallowed/, k)
  assert.match(r.prepare, /TypeError|string/)
  assert.match(r.now, /Date\.now\(\) is not available in workflow scripts/)
  assert.match(r.bare, /new Date\(\) without arguments is not available/)
  assert.equal(r.dated, '2026-01-02T03:04:05.000Z')
  assert.equal(r.isDate, true)
  assert.match(r.random, /Math\.random\(\) is not available/)
  assert.equal(r.max, 3)
  assert.deepEqual(r.args, { files: ['a.js'] })
  assert.match(fs.readFileSync(entry.outputFile, 'utf8'), /log: via console 42/)
  assert.equal(notes.length, 1)
  assert.equal(notes[0].status, 'completed')
})

test('agent() sans schéma : rapport texte, consigne de workflow, type et libellé transmis', async () => {
  const agents = fakeAgents((p) => `found 2 issues in ${/Review (\S+)/.exec(p)[1]}`)
  const { entry, ctx, res } = await run(body(`
phase('One')
const a = await agent('Review a.js for bugs', { label: 'review a.js' })
const b = await agent('Review b.js for bugs', { agentType: 'Explore', phase: 'Two' })
return [a, b]`), { ctx: makeCtx({ agents }) })
  assert.equal(entry.status, 'completed')
  assert.deepEqual(JSON.parse(entry.result), ['found 2 issues in a.js', 'found 2 issues in b.js'])
  assert.equal(agents.calls.length, 2)
  assert.equal(agents.calls[0].subagentType, 'general-purpose')
  assert.equal(agents.calls[0].description, 'review a.js')
  assert.match(agents.calls[0].prompt, /^Review a\.js for bugs\n\n<system-reminder>You are one step of an automated workflow/)
  assert.equal(agents.calls[1].subagentType, 'Explore')
  assert.equal(agents.calls[1].description, 'Review b.js for bugs')
  const log = fs.readFileSync(entry.outputFile, 'utf8')
  assert.match(log, /Phase: One/)
  assert.match(log, /agent #1 started: review a\.js \[One\]/)
  assert.match(log, /agent #2 started: Review b\.js for bugs \[Two\] \(Explore\)/)
  assert.match(log, /agent #1 completed: review a\.js \(2 tool calls\)\n {4}found 2 issues in a\.js/)
  assert.equal(ctx.background.get(res.display.taskId).steps, 4)
})

test('agent() avec schéma : extraction tolérante, relance avec les erreurs, null au second échec', async () => {
  const SCHEMA = "{ type: 'object', properties: { count: { type: 'integer' }, items: { type: 'array', items: { type: 'string' } } }, required: ['count', 'items'], additionalProperties: false }"
  const agents = fakeAgents((p) => {
    if (p.startsWith('fenced')) return 'Here is the result:\n```json\n{"count": "2", "items": ["a", "b"], "extra": 1}\n```'
    if (p.startsWith('prose')) return 'Result: {"count": 1, "items": ["x"]} as requested.'
    if (p.startsWith('retry')) return p.includes('<previous_attempt>') ? '{"count": 3, "items": []}' : '{"count": "many"}'
    if (p.startsWith('never')) return 'I could not do it.'
    return '{}'
  })
  const { entry } = await run(body(`
const S = ${SCHEMA}
return {
  fenced: await agent('fenced task', { schema: S }),
  prose: await agent('prose task', { schema: S }),
  retried: await agent('retry task', { schema: S }),
  never: await agent('never task', { schema: S }),
}`), { ctx: makeCtx({ agents }) })
  assert.equal(entry.status, 'completed')
  const r = JSON.parse(entry.result.split('\n\n(')[0])
  assert.deepEqual(r.fenced, { count: 2, items: ['a', 'b'] }) // types convertis, propriété en trop retirée
  assert.deepEqual(r.prose, { count: 1, items: ['x'] })
  assert.deepEqual(r.retried, { count: 3, items: [] })
  assert.equal(r.never, null)
  const prompts = agents.calls.map((c) => c.prompt)
  assert.match(prompts[0], /exactly ONE JSON object matching the JSON Schema below[\s\S]*"required": \[\n\s+"count"/)
  const retry = prompts.find((p) => p.startsWith('retry') && p.includes('<previous_attempt>'))
  assert.match(retry, /<previous_attempt>\n\{"count": "many"\}\n<\/previous_attempt>/)
  assert.match(retry, /count must be integer/)
  assert.match(retry, /missing required property "items"/)
  assert.equal(prompts.filter((p) => p.startsWith('never')).length, 2)
  assert.match(entry.result, /1 of 4 agents failed or returned no valid result/)
  assert.match(fs.readFileSync(entry.outputFile, 'utf8'), /retrying once[\s\S]*still no valid JSON object after the retry/)
})

test('agent() : schéma invalide, prompt vide, type d\'agent inconnu et option ignorée → erreurs dans le script', async () => {
  const agents = fakeAgents((p) => (p.startsWith('typed') ? new Error('Unknown subagent_type "nope". Available agents: general-purpose, Explore.') : 'ok'))
  const { entry } = await run(body(`
const errs = []
for (const fn of [
  () => agent('x', { schema: { type: 'array', items: {} } }),
  () => agent('x', { schema: { type: 'object', properties: { a: { type: 'string' } }, required: ['b'] } }),
  () => agent('x', { schema: { type: 'object', properties: { a: { type: 'nonsense' } } } }),
  () => agent(''),
  () => agent(42),
  () => agent('x', 'not options'),
  () => agent('typed', { agentType: 'nope' }),
]) { try { await fn(); errs.push('no error') } catch (e) { errs.push(e.name + ': ' + e.message) } }
errs.push(await agent('model option', { model: 'big', label: 'm' }))
return errs`), { ctx: makeCtx({ agents }) })
  const errs = JSON.parse(entry.result.split('\n\n(')[0])
  assert.match(errs[0], /^TypeError: agent\(\) option schema must describe an object at its root/)
  assert.match(errs[1], /required lists "b", which is not defined in properties/)
  assert.match(errs[2], /not a valid JSON Schema/)
  assert.match(errs[3], /non-empty prompt string/)
  assert.match(errs[4], /expects the prompt \(a string\)/)
  assert.match(errs[5], /must be an options object/)
  assert.match(errs[6], /^Error: agent\(\) option agentType: Unknown subagent_type "nope"/)
  assert.equal(errs[7], 'ok')
  assert.match(fs.readFileSync(entry.outputFile, 'utf8'), /option "model" is not supported by Hector Code and was ignored/)
})

test('parallel() : barrière, erreurs → null, jamais de rejet ; mauvais usage → erreur', async () => {
  const agents = fakeAgents((p) => (p.startsWith('boom') ? new Error('model crashed') : p.split(' ')[0]))
  const { entry } = await run(body(`
const out = await parallel([
  () => agent('a task'),
  () => { throw new Error('sync fail') },
  async () => { await agent('b task'); throw new TypeError('late fail') },
  () => agent('boom task'),
  agent('c task'),
  () => 'plain',
])
let misuse = ''
try { await parallel('nope') } catch (e) { misuse = e.message }
return { out, misuse }`), { ctx: makeCtx({ agents }) })
  assert.equal(entry.status, 'completed')
  const r = JSON.parse(entry.result.split('\n\n(')[0])
  assert.deepEqual(r.out, ['a', null, null, null, 'c', 'plain'])
  assert.match(r.misuse, /parallel\(\) expects an array of functions/)
  const log = fs.readFileSync(entry.outputFile, 'utf8')
  assert.match(log, /parallel\(\) failed for item 1 \(line \d+\): Error: sync fail → null/)
  assert.match(log, /parallel\(\) failed for item 2 \(line \d+\): TypeError: late fail → null/)
  assert.match(log, /agent #\d+ failed: model crashed/)
  assert.match(entry.result, /2 parallel\(\)\/pipeline\(\) items failed/)
})

test('pipeline() : ordre conservé, éléments indépendants (pas de barrière), étape qui lève → null', async () => {
  const events = []
  const agents = fakeAgents((p) => { events.push(`end ${p.split('\n')[0]}`); return p.split('\n')[0].toUpperCase() }, {
    delay: (p) => { events.push(`start ${p.split('\n')[0]}`); return p.startsWith('s1 slow') ? 150 : 10 },
  })
  const ctx = makeCtx({ agents, settings: { code: { workflowConcurrency: 2 } } })
  const { entry } = await run(body(`
const out = await pipeline(['slow', 'fast', 'bad'],
  (item) => agent('s1 ' + item),
  (prev, item, index) => { if (item === 'bad') throw new Error('stage 2 refused ' + index); return agent('s2 ' + item + ' after ' + prev) },
  (prev, item, index) => prev + ' #' + index,
)
return out`), { ctx })
  assert.equal(entry.status, 'completed')
  assert.deepEqual(JSON.parse(entry.result.split('\n\n(')[0]), ['S2 SLOW AFTER S1 SLOW #0', 'S2 FAST AFTER S1 FAST #1', null])
  // « fast » atteint l'étape 2 pendant que « slow » est encore à l'étape 1.
  assert.ok(events.indexOf('start s2 fast after S1 FAST') < events.indexOf('end s1 slow'), events.join(' | '))
  assert.ok(!agents.calls.some((c) => c.prompt.startsWith('s2 bad')))
  assert.match(fs.readFileSync(entry.outputFile, 'utf8'), /pipeline\(\) stage 2 failed for item 2 \(line \d+\): Error: stage 2 refused 2 → null/)
})

test('concurrence : plafond du réglage, automatique selon le fournisseur, file d\'attente et 200 agents au plus', async () => {
  const script = body('return (await parallel(Array.from({ length: 8 }, (_, i) => () => agent(`task ${i}`)))).length')
  for (const [settings, providerInfo, expected] of [
    [{ code: { workflowConcurrency: 3 } }, { isLocal: true }, 3],
    [{ code: {} }, { isLocal: false }, 4],
    [{ code: {} }, { isLocal: true }, 1],
    [{ code: { workflowConcurrency: null } }, undefined, 1],
  ]) {
    const agents = fakeAgents(undefined, { delay: 20 })
    const { entry } = await run(script, { ctx: makeCtx({ agents, settings, providerInfo }) })
    assert.equal(entry.result, '8')
    assert.equal(agents.max, expected, JSON.stringify({ settings, providerInfo }))
    assert.equal(agents.calls.length, 8)
  }
  assert.equal(wf.concurrencyFor({ settings: { code: { workflowConcurrency: 40 } } }), 16)

  const capped = createWorkflowTool({ maxAgents: 3 })
  const { entry } = await run(body(`
const got = []
for (let i = 0; i < 5; i++) {
  try { got.push(await agent('task ' + i)) } catch (e) { got.push(e.name + ': ' + e.message) }
}
return got`), { tool: capped })
  const got = JSON.parse(entry.result)
  assert.equal(got.length, 5)
  assert.match(got[3], /^RangeError: This workflow has already started 3 agents, the maximum for one workflow/)
})

test('erreur du script → tâche failed, notification avec ligne, colonne, extrait et conseil', async () => {
  const agents = fakeAgents((p) => (p.startsWith('broken') ? new Error('down') : 'fine'))
  const { entry, notes } = await run(body(`
const ok = await agent('first')
const review = await agent('broken one', { schema: { type: 'object', properties: { findings: { type: 'array' } } } })
return review.findings.length`), { ctx: makeCtx({ agents }) })
  assert.equal(entry.status, 'failed')
  assert.match(entry.result, /^The workflow script failed at line 5, column 15: TypeError: Cannot read properties of null \(reading 'findings'\)/)
  assert.match(entry.result, / {2}5 \| return review\.findings\.length\n {4}\| {15}\^/)
  assert.match(entry.result, /agent\(\) resolves to null when an agent fails/)
  assert.match(entry.result, /Agents: 2 started \(1 completed, 1 failed\) before the error/)
  assert.equal(notes.length, 1)
  assert.equal(notes[0].status, 'failed')
  assert.equal(notes[0].kind, 'workflow')
  assert.match(notes[0].summary, /Workflow "test-flow" failed \(2 agents, 1 failed\)/)
  const xml = background.formatNote(notes[0])
  assert.match(xml, /<task-type>workflow<\/task-type>[\s\S]*<status>failed<\/status>[\s\S]*<result>\nThe workflow script failed at line 5/)

  // Valeur levée qui n'est pas une Error, variable inconnue.
  const thrown = await run(body("throw 'plain text'"))
  assert.match(thrown.entry.result, /^The workflow script failed: Error: plain text/)
  const undef = await run(body('return fs.readFileSync("x")'))
  assert.match(undef.entry.result, /line 2, column 1: ReferenceError: fs is not defined[\s\S]*no require, process, file system/)
})

test('boucles infinies et promesses orphelines : arrêt net du thread du script', async () => {
  const quick = createWorkflowTool({ syncTimeoutMs: 300, heartbeatMs: 100 })
  const sync = await run(body('while (true) {}'), { tool: quick })
  assert.equal(sync.entry.status, 'failed')
  assert.match(sync.entry.result, /ran for more than 300 ms without awaiting anything \(an infinite loop/)
  const later = await run(body("await agent('first')\nlet n = 0\nwhile (true) { n++ }"), { tool: quick })
  assert.equal(later.entry.status, 'failed')
  assert.match(later.entry.result, /without awaiting anything[\s\S]*Agents: 1 started \(1 completed\)/)
  const stalled = await run(body('await new Promise(() => {})\nreturn 1'))
  assert.equal(stalled.entry.status, 'failed')
  assert.match(stalled.entry.result, /waiting for a promise that can never settle/)
})

test('valeur de retour : texte tel quel, objet en JSON indenté, vide, bornée, agents non attendus arrêtés', async () => {
  assert.equal((await run(body("return 'plain text'"))).entry.result, 'plain text')
  assert.equal((await run(body('return { a: [1, 2] }'))).entry.result, '{\n  "a": [\n    1,\n    2\n  ]\n}')
  assert.equal((await run(body('log("nothing")'))).entry.result, '(The workflow script returned no value.)')
  const big = await run(body("return 'x'.repeat(25000)"))
  assert.equal(big.entry.status, 'completed')
  assert.ok(big.entry.result.length < 20500)
  assert.match(big.entry.result, /\[\.\.\. 5000 more characters: the complete result is in .*task-workflow_1\.log \.\.\.\]/)
  assert.ok(fs.readFileSync(big.entry.outputFile, 'utf8').includes('x'.repeat(25000)))
  const cyclic = await run(body('const a = {}; a.self = a; return a'))
  assert.match(cyclic.entry.result, /could not be serialized as JSON/)

  const agents = fakeAgents(undefined, { delay: 400 })
  const orphan = await run(body("agent('forgotten')\nreturn 'early'"), { ctx: makeCtx({ agents }) })
  assert.equal(orphan.entry.status, 'completed')
  assert.match(orphan.entry.result, /^early\n\n\(Note: 1 agent still running when the script returned was stopped/)
  assert.equal(agents.aborted, 1)
})

test('TaskOutput (progression, block) et TaskStop (killed, signal propagé, pas de notification)', async () => {
  const { tools: shellTools } = require('../utils/code/tools/shell')
  const TaskOutput = shellTools.find((t) => t.name === 'TaskOutput')
  const TaskStop = shellTools.find((t) => t.name === 'TaskStop')
  const agents = fakeAgents(undefined, { delay: 60000 })
  const ctx = makeCtx({ agents, settings: { code: { workflowConcurrency: 2 } } })
  const script = body("phase('Two')\nlog('starting')\nreturn await parallel([1, 2, 3].map((i) => () => agent('long task ' + i, { label: 'long ' + i })))")
  const params = { script }
  const res = await Workflow.execute(params, ctx, await Workflow.prepare(params, ctx))
  const id = res.display.taskId
  for (let i = 0; i < 200 && agents.running < 2; i++) await sleep(10)
  assert.equal(agents.running, 2)
  const entry = ctx.background.get(id)
  assert.equal(entry.activity, 'Phase Two · 0/3 agents')

  const out = await TaskOutput.execute({ task_id: id }, ctx)
  assert.match(out.output, /<task_type>workflow<\/task_type>\n<status>running<\/status>\n<activity>Phase Two · 0\/3 agents<\/activity>/)
  assert.match(out.output, /Phase: Two \(phases: One → Two\)/)
  assert.match(out.output, /Agents: 3 started \(0 completed, 2 running, 1 queued\); at most 200 per workflow, up to 2 at a time/)
  assert.match(out.output, /- #1 long 1 \[Two\]: 1 tool call, last: Read src\/a\.js/)
  assert.match(out.output, /Recent log:\n\[[\d:]+\] starting/)
  const filtered = await TaskOutput.execute({ task_id: id, filter: 'long 2' }, ctx)
  assert.match(filtered.output, /- #2 long 2/)
  assert.doesNotMatch(filtered.output, /long 1/)

  const stopped = await TaskStop.execute({ task_id: id }, ctx)
  assert.match(stopped.output, /Successfully stopped task: workflow_1/)
  assert.equal(entry.status, 'killed')
  assert.equal(agents.aborted, 2)
  assert.equal(agents.calls.length, 2) // l'agent en file d'attente n'est jamais lancé
  assert.match(entry.result, /^The workflow was stopped before it finished\. Agents: 3 started \(0 completed, 3 stopped\)/)
  assert.deepEqual(ctx.background.drain(), []) // arrêt voulu par le modèle : pas de notification

  // Arrêt par l'utilisateur (interface) : notification « killed ».
  const ctx2 = makeCtx({ agents: fakeAgents(undefined, { delay: 60000 }) })
  const res2 = await Workflow.execute(params, ctx2, await Workflow.prepare(params, ctx2))
  for (let i = 0; i < 200 && ctx2.agents.running < 1; i++) await sleep(10)
  assert.equal(ctx2.background.stop(res2.display.taskId, { source: 'user' }), true)
  const entry2 = ctx2.background.get(res2.display.taskId)
  await entry2.meta.wait(5000)
  assert.equal(entry2.status, 'killed')
  const notes = ctx2.background.drain()
  assert.equal(notes.length, 1)
  assert.equal(notes[0].status, 'killed')
  assert.match(notes[0].summary, /Workflow "test-flow" was stopped/)

  // block : attend la fin, puis le résultat.
  const ctx3 = makeCtx({ agents: fakeAgents(undefined, { delay: 50 }) })
  const res3 = await Workflow.execute({ script: body("return await agent('short')") }, ctx3)
  const blocked = await TaskOutput.execute({ task_id: res3.display.taskId, block: true, timeout: 10000 }, ctx3)
  assert.match(blocked.output, /<status>completed<\/status>\n<output>\nreport: short\n<\/output>/)
})

test('échéance globale : workflow arrêté en échec', async () => {
  const tool = createWorkflowTool({ deadlineMs: 150 })
  const agents = fakeAgents(undefined, { delay: 60000 })
  const { entry, notes } = await run(body("return await agent('endless')"), { tool, ctx: makeCtx({ agents }) })
  assert.equal(entry.status, 'failed')
  assert.match(entry.result, /exceeded its time limit \(150 ms\) and was stopped/)
  assert.equal(agents.aborted, 1)
  assert.equal(notes[0].status, 'failed')
})

test('sources : workflows enregistrés par nom (projet puis données), scriptPath limité au projet', async () => {
  const saved = (name, desc) => `export const meta = { name: '${name}', description: '${desc}' }\nreturn 'ran ' + meta.name + ' with ' + JSON.stringify(args)`
  const root = project({
    '.hector/workflows/audit.js': saved('audit', 'project audit'),
    '.hector/workflows/shared.js': saved('shared-project', 'project wins'),
    'scripts/flow.js': saved('flow', 'from a path'),
  })
  fs.mkdirSync(path.join(testDir, 'workflows'), { recursive: true })
  fs.writeFileSync(path.join(testDir, 'workflows', 'personal.js'), saved('personal', 'user workflow'))
  fs.writeFileSync(path.join(testDir, 'workflows', 'shared.js'), saved('shared-user', 'user loses'))
  const outside = project({ 'evil.js': saved('evil', 'outside') })
  const ctx = () => makeCtx({ root })

  assert.deepEqual(wf.listSavedWorkflows(ctx()).map((w) => `${w.name}:${w.source}`), ['audit:project', 'shared:project', 'personal:user'])
  assert.equal((await run(null, { ctx: ctx(), input: { name: 'audit', args: [1] } })).entry.result, 'ran audit with [1]')
  assert.equal((await run(null, { ctx: ctx(), input: { name: 'personal' } })).entry.result, 'ran personal with undefined')
  assert.equal((await run(null, { ctx: ctx(), input: { name: 'shared' } })).entry.result, 'ran shared-project with undefined')
  assert.equal((await run(null, { ctx: ctx(), input: { scriptPath: 'scripts/flow.js' } })).entry.result, 'ran flow with undefined')
  const prepared = await Workflow.prepare({ name: 'audit' }, ctx())
  assert.equal(prepared.workflow.origin, 'project')

  await assert.rejects(Workflow.prepare({ name: 'missing' }, ctx()), /No saved workflow named "missing"\. Saved workflows: audit, shared, personal\./)
  await assert.rejects(Workflow.prepare({ scriptPath: path.join(outside, 'evil.js') }, ctx()), /scriptPath must be inside the project .* is outside\. Pass the script inline/)
  await assert.rejects(Workflow.prepare({ scriptPath: '../evil.js' }, ctx()), /not found|outside/)
  await assert.rejects(Workflow.prepare({ scriptPath: 'scripts/notes.txt' }, ctx()), /must point to a JavaScript file/)
  await assert.rejects(Workflow.prepare({ script: body('return 1'), name: 'audit' }, ctx()), /exactly one of script, name or scriptPath \(got script and name\)/)
  await assert.rejects(Workflow.prepare({}, ctx()), /Provide the workflow to run[\s\S]*Saved workflows: audit/)
  if (process.platform !== 'win32') {
    fs.symlinkSync(path.join(outside, 'evil.js'), path.join(root, '.hector', 'workflows', 'link.js'))
    assert.ok(!wf.listSavedWorkflows(ctx()).some((w) => w.name === 'link'))
  }
  // Erreur dans un fichier enregistré : le chemin est cité.
  fs.writeFileSync(path.join(root, '.hector', 'workflows', 'broken.js'), "export const meta = { name: X, description: 'd' }")
  await assert.rejects(Workflow.prepare({ name: 'broken' }, ctx()), /broken\.js: meta must be a pure literal/)
})

test('normalisation des arguments : alias, nom avec chemin, script réduit à un chemin', () => {
  const norm = (raw) => registry.normalizeArgs(Workflow, raw)
  assert.deepEqual(norm({ code: 'x', arguments: { a: 1 } }), { script: 'x', args: { a: 1 } })
  assert.deepEqual(norm({ workflow: 'audit.js' }), { name: 'audit' })
  assert.deepEqual(norm({ name: '.hector/workflows/audit.js' }), { scriptPath: '.hector/workflows/audit.js' })
  assert.deepEqual(norm({ script: 'scripts/flow.js' }), { scriptPath: 'scripts/flow.js' })
  assert.deepEqual(norm({ path: 'a.js', args: '["a"]' }), { scriptPath: 'a.js', args: '["a"]' }) // args transmis tel quel
  assert.doesNotThrow(() => registry.validateInput(Workflow, { script: 'x', args: [1, { b: 2 }] }))
  assert.throws(() => registry.validateInput(Workflow, { script: 'x', other: 1 }), /unexpected parameter/)
})

test('aperçu (prepare) et display : formes du contrat', async () => {
  const long = body(`// ${'padding '.repeat(700)}\nreturn 1`)
  const ctx = makeCtx()
  const { preview } = await Workflow.prepare({ script: long }, ctx)
  assert.deepEqual(Object.keys(preview), ['type', 'name', 'description', 'phases', 'script'])
  assert.equal(preview.type, 'workflow')
  assert.equal(preview.name, 'test-flow')
  assert.equal(preview.description, 'A test workflow')
  assert.deepEqual(preview.phases, [{ title: 'One' }, { title: 'Two', detail: 'second' }])
  assert.ok(preview.script.startsWith(META))
  assert.match(preview.script, /\n\/\/ … \(\d+ more characters\)$/)
  assert.ok(preview.script.length < 4100)

  const { res, entry } = await run(body('return 1'), { ctx })
  assert.deepEqual(res.display, { name: 'test-flow', description: 'A test workflow', taskId: 'workflow_1', phases: [{ title: 'One' }, { title: 'Two', detail: 'second' }] })
  assert.match(res.output, /^Workflow "test-flow" started in the background with ID workflow_1\.\nPhases: One → Two\.\nIts agents run one at a time/)
  assert.match(res.output, /don't poll it[\s\S]*TaskOutput workflow_1[\s\S]*TaskStop workflow_1/)
  const view = ctx.background.list().find((t) => t.id === entry.id)
  assert.equal(view.kind, 'workflow')
  assert.equal(view.name, 'test-flow')
  assert.equal(view.description, 'A test workflow')

  await assert.rejects(Workflow.execute({ script: body('return 1') }, { ...makeCtx(), isSubagent: true }), /not available inside a subagent/)
  await assert.rejects(Workflow.execute({ script: body('return 1') }, { ...makeCtx(), runHeadlessAgent: undefined }), /subagents cannot be started here/)
})

test('outil et permissions : différé, réservé à l\'agent principal, confirmation par défaut, règle Workflow', () => {
  assert.equal(Workflow.name, 'Workflow')
  assert.equal(Workflow.kind, 'workflow')
  assert.equal(Workflow.readOnly, false)
  assert.equal(Workflow.mainOnly, true)
  assert.equal(Workflow.deferred, true)
  assert.equal(Workflow.enabled({ isSubagent: false, code: {} }), true)
  assert.equal(Workflow.enabled({ isSubagent: true, code: {} }), false)
  assert.equal(Workflow.enabled({ isSubagent: false, code: { workflow: false } }), false)
  assert.match(Workflow.description, /<task-notification>[\s\S]*export const meta = \{[\s\S]*pipeline\(args\.files,[\s\S]*TaskStop <id>/)

  const main = registry.buildToolset({ settings: { code: {} }, toolSearch: 'always' })
  assert.ok(main.byName.Workflow)
  assert.ok(main.deferred.includes('Workflow'))
  assert.ok(!registry.buildToolset({ settings: { code: {} }, isSubagent: true }).byName.Workflow)
  assert.ok(!registry.buildToolset({ settings: { code: { workflow: false } } }).byName.Workflow)
  assert.equal(registry.searchTools(main.tools, 'select:Workflow')[0]?.name, 'Workflow')

  const root = project()
  const decide = (mode, rules = {}) => permissions.decide({ tool: Workflow, input: { script: body('return 1') }, ctx: { root, cwd: root, mode, dataDir: testDir }, rules: { allow: [], deny: [], ...rules } })
  assert.equal(decide('default').behavior, 'ask')
  assert.equal(decide('acceptEdits').behavior, 'ask')
  assert.equal(decide('default', { allow: ['Workflow'] }).behavior, 'allow')
  assert.equal(decide('plan').behavior, 'deny')
  assert.equal(decide('bypassPermissions').behavior, 'allow')
  assert.equal(decide('bypassPermissions', { deny: ['Workflow'] }).behavior, 'deny')
  assert.equal(permissions.decide({ tool: 'Workflow', input: {}, ctx: { root, mode: 'default', dataDir: testDir }, rules: { allow: [], deny: [] } }).behavior, 'ask')
})

// --- Bout en bout : moteur réel, sous-agents headless réels, faux fournisseur ---------------

/** Faux fournisseur aiguillé : sous-agents (premier message user contenant SUBTASK) / agent principal. */
function routedProvider({ main = [], sub = () => ({ content: 'ok' }) }) {
  const calls = []
  let m = 0
  return {
    model: 'fake-model',
    baseUrl: 'http://fake.test/workflow',
    calls,
    // 64k : le prompt détaillé et ses outils dépassent le seuil de compaction de 32k (18 déc. 2026).
    async getContextLength() { return 65536 },
    async generateTitle() { return 'Titre' },
    async streamChat({ messages, tools = [], signal, onToken, onUsage }) {
      const firstUser = messages.find((x) => x.role === 'user')
      const text = typeof firstUser?.content === 'string' ? firstUser.content : JSON.stringify(firstUser?.content || '')
      const lane = text.includes('SUBTASK') ? 'sub' : 'main'
      calls.push({ lane, messages: JSON.parse(JSON.stringify(messages)), tools: tools.map((t) => t.function.name) })
      const r = lane === 'sub' ? await sub({ text, messages, signal }) : main[m++]
      if (!r) throw new Error(`Scénario ${lane} épuisé`)
      if (r.content) onToken(r.content)
      onUsage?.({ promptTokens: 100, completionTokens: 10, totalTokens: 110 })
      return { toolCalls: (r.calls || []).map((c) => ({ id: '', name: c.name, arguments: JSON.stringify(c.args ?? {}) })) }
    },
  }
}

test('bout en bout : demande d\'autorisation avec le script, sous-agents headless, notification au tour suivant', async () => {
  const { getDb } = require('../utils/database')
  const sessions = require('../models/codeSession')
  const engine = require('../utils/code/engine')
  const { defaults } = require('../models/setting')
  try {
    const root = project({ 'a.js': 'export const a = 1\n' })
    const script = `export const meta = { name: 'e2e', description: 'End-to-end workflow', phases: [{ title: 'Scan' }] }
phase('Scan')
const [text, data] = await parallel([
  () => agent('SUBTASK plain: describe a.js', { label: 'describe' }),
  () => agent('SUBTASK structured: count exports', { schema: { type: 'object', properties: { exports: { type: 'integer' } }, required: ['exports'] } }),
])
return { text, exports: data?.exports }`
    const provider = routedProvider({
      main: [
        { content: 'Je lance le workflow.', calls: [{ name: 'Workflow', args: { script, args: { files: ['a.js'] } } }] },
        { content: 'Workflow lancé.' },
        { content: 'Le workflow a fini.' },
      ],
      sub: ({ text }) => (text.startsWith('SUBTASK plain') ? { content: 'a.js exports one constant.' } : { content: '```json\n{"exports": 1}\n```' }),
    })
    const sid = 'wf-e2e'
    sessions.createSession({ id: sid, root, mode: 'default', providerId: 'fake', model: 'fake-model' })
    const asked = []
    const settings = defaults()
    const turn = (text, n) => engine.runTurn({
      sessionId: sid, provider, settings,
      input: { userMessageId: `u${n}`, assistantMessageId: `a${n}`, text, display: text, kind: 'prompt', images: [] },
      emit: () => {}, interact: { permission: async (req) => { asked.push(req); return { decision: 'allow' } } },
    })
    const first = await turn('Lance le workflow.', 1)
    assert.equal(first.status, 'completed', first.error)
    assert.equal(asked.length, 1)
    assert.equal(asked[0].tool, 'Workflow')
    assert.equal(asked[0].preview.type, 'workflow')
    assert.equal(asked[0].preview.name, 'e2e')
    assert.match(asked[0].preview.script, /^export const meta = \{ name: 'e2e'/)
    const launch = provider.calls.filter((c) => c.lane === 'main')[1].messages.filter((x) => x.role === 'tool')[0].content
    assert.match(launch, /^Workflow "e2e" started in the background with ID workflow_1\./)

    const reg = background.forSession(sid)
    const entry = reg.get('workflow_1')
    await entry.meta.wait(15000)
    assert.equal(entry.status, 'completed', entry.result)
    assert.deepEqual(JSON.parse(entry.result), { text: 'a.js exports one constant.', exports: 1 })
    const subs = provider.calls.filter((c) => c.lane === 'sub')
    assert.equal(subs.length, 2)
    assert.ok(!subs[0].tools.includes('Workflow') && !subs[0].tools.includes('Agent'), 'les sous-agents n\'ont ni Workflow ni Agent')
    assert.match(subs[1].messages.find((x) => x.role === 'user').content, /exactly ONE JSON object matching the JSON Schema/)
    assert.deepEqual(engine.listAgentRecords(sid).map((a) => a.status), ['completed', 'completed'])

    const second = await turn('Alors ?', 2)
    assert.equal(second.status, 'completed', second.error)
    const last = provider.calls.filter((c) => c.lane === 'main').at(-1)
    const lastUser = [...last.messages].reverse().find((x) => x.role === 'user')
    const content = Array.isArray(lastUser.content) ? lastUser.content.map((p) => p.text || '').join('\n') : String(lastUser.content)
    assert.match(content, /<task-notification>\n<task-id>workflow_1<\/task-id>\n<task-type>workflow<\/task-type>\n<status>completed<\/status>\n<summary>Workflow "e2e" completed \(2 agents\)<\/summary>\n<result>\n\{\n {2}"text": "a\.js exports one constant\.",/)
  } finally {
    try { getDb().close() } catch { /* base non ouverte */ }
  }
})

test('extraction JSON tolérante des réponses d\'agents', () => {
  const S = wf.compileSchema({ type: 'object', properties: { ok: { type: 'boolean' } }, required: ['ok'] })
  assert.deepEqual(wf.checkStructured('{"ok": true}', S), { ok: true, value: { ok: true } })
  assert.deepEqual(wf.checkStructured('Sure.\n```json\n{"ok": "false"}\n```\nDone.', S).value, { ok: false })
  assert.deepEqual(wf.checkStructured('The {braces} in prose, then {"ok": true} at the end.', S).value, { ok: true })
  assert.deepEqual(wf.checkStructured("{ok: true, 'trailing': 1,}", S).value, { ok: true, trailing: 1 })
  assert.match(wf.checkStructured('no json here', S).detail, /contained no JSON object/)
  assert.match(wf.checkStructured('[1, 2]', S).detail, /root is not an object/)
  assert.match(wf.checkStructured('{"other": 1}', S).detail, /missing required property "ok"/)
  assert.deepEqual(wf.compileSchema({ properties: { a: { type: 'string' } } }).schema.type, 'object') // type implicite
  assert.doesNotThrow(() => wf.compileSchema({ $schema: 'https://json-schema.org/draft/2020-12/schema', type: 'object', properties: {} }))
})
