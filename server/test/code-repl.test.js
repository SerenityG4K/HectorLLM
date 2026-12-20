'use strict'

// Outil REPL (« Code Mode » de Claude Code) : du JavaScript qui appelle les outils comme des
// fonctions, chaque appel passant par la chaîne normale du moteur (permissions, blocs enfants).

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-repl-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb } = require('../utils/database')
const { defaults } = require('../models/setting')
const sessions = require('../models/codeSession')
const engine = require('../utils/code/engine')
const registry = require('../utils/code/tools')
const { REPL } = require('../utils/code/tools/repl')

const projects = []
after(() => {
  try { getDb().close() } catch { /* noop */ }
  for (const dir of [testDir, ...projects]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

function project(files = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-repl-proj-'))
  projects.push(dir)
  for (const [name, content] of Object.entries(files)) fs.writeFileSync(path.join(dir, name), content)
  return dir
}

function settingsWith(code = {}) {
  const s = defaults()
  s.code = { ...s.code, ...code }
  return s
}

function scripted(steps) {
  const calls = []
  let i = 0
  return {
    model: 'fake-model',
    baseUrl: 'http://fake.test/repl',
    calls,
    async getContextLength() { return 65536 }, // 64k : le prompt de Code et les outils d'un petit modèle (≈ 30k jetons estimés depuis le 18 déc. 2026, textes repris de Claude Code) dépassent le seuil de compaction d'une fenêtre de 32k.
    async streamChat({ messages, tools = [], onToken, onUsage }) {
      calls.push({ messages: JSON.parse(JSON.stringify(messages)), tools: tools.map((t) => t.function.name) })
      const step = steps[i++]
      if (!step) throw new Error('Scénario épuisé')
      const r = typeof step === 'function' ? await step({ messages }) : step
      if (r.content) onToken(r.content)
      onUsage?.({ promptTokens: 100, completionTokens: 10, totalTokens: 110 })
      return { toolCalls: (r.calls || []).map((c) => ({ id: '', name: c.name, arguments: JSON.stringify(c.args ?? {}) })) }
    },
  }
}

let seq = 0
async function turn({ root, steps, code = { codeMode: true }, mode = 'default', interact = {} }) {
  const sessionId = `repl-${++seq}`
  sessions.createSession({ id: sessionId, root, mode, providerId: 'fake', model: 'fake-model' })
  const provider = scripted(steps)
  const events = []
  const result = await engine.runTurn({
    sessionId, provider, settings: settingsWith(code),
    input: { userMessageId: `u${seq}`, assistantMessageId: `a${seq}`, text: 'Go', display: 'Go', kind: 'prompt', images: [] },
    emit: (e) => events.push(e), interact,
  })
  return { result, events, provider, sessionId }
}

const lastTool = (call) => call.messages.filter((m) => m.role === 'tool').at(-1).content

test('REPL : absent par défaut, présent avec code.codeMode', () => {
  assert.ok(!registry.buildToolset({ settings: settingsWith() }).byName.REPL)
  assert.ok(registry.buildToolset({ settings: settingsWith({ codeMode: true }) }).byName.REPL)
})

test('REPL : appels d’outils imbriqués (blocs enfants), console et valeur de retour', async () => {
  const root = project({ 'a.txt': 'secret-42\n', 'b.txt': 'rien\n' })
  const code = `
    const hits = []
    for (const name of ['a.txt', 'b.txt']) {
      const text = await Read({ file_path: ${JSON.stringify(root)} + '/' + name })
      if (text.includes('secret')) hits.push(name)
    }
    console.log('trouvés :', hits.length)
    return { hits, sandbox: [typeof require, typeof process, typeof fetch] }
  `
  const { result, events, provider } = await turn({
    root,
    steps: [
      { calls: [{ name: 'REPL', args: { code, description: 'Cherche le secret' } }] },
      { content: 'Le secret est dans a.txt.' },
    ],
  })
  assert.equal(result.status, 'completed', result.error)
  const out = lastTool(provider.calls[1])
  assert.match(out, /^Console output:\ntrouvés : 1\n\nReturn value:\n\{\n  "hits": \[\n    "a\.txt"\n  \],\n  "sandbox": \[\n    "undefined",\n    "undefined",\n    "undefined"\n  \]\n\}$/)
  const replStart = events.find((e) => e.type === 'tool_start' && e.block.name === 'REPL')
  const reads = events.filter((e) => e.type === 'tool_start' && e.block.name === 'Read' && e.block.status === 'running')
  assert.equal(reads.length, 2)
  assert.ok(reads.every((e) => e.block.parentId === replStart.block.id), 'les appels du code sont des enfants du bloc REPL')
  const end = events.find((e) => e.type === 'tool_end' && e.id === replStart.block.id)
  assert.equal(end.status, 'success')
  assert.deepEqual({ calls: end.display.calls, description: end.display.description }, { calls: 2, description: 'Cherche le secret' })
})

test('REPL : un appel refusé lève une erreur que le code peut rattraper ; erreur non rattrapée → résultat d’erreur', async () => {
  const root = project({ 'a.txt': 'x\n' })
  const caught = `
    try { await Write({ file_path: ${JSON.stringify(path.join(root, 'n.txt'))}, content: 'y' }) }
    catch (e) { console.log('refusé :', e instanceof Error, e.message.startsWith('Write: Permission to use Write has been denied')) }
    return 1
  `
  const { result, provider } = await turn({
    root,
    mode: 'plan',
    steps: [
      { calls: [{ name: 'REPL', args: { code: caught } }] },
      { calls: [{ name: 'REPL', args: { code: `await Write({ file_path: ${JSON.stringify(path.join(root, 'n.txt'))}, content: 'y' })` } }] },
      { calls: [{ name: 'REPL', args: { code: 'const x = ;' } }] },
      { calls: [{ name: 'REPL', args: { code: 'await REPL({ code: "1" })' } }] },
      { content: 'ok' },
    ],
  })
  assert.equal(result.status, 'completed', result.error)
  assert.match(lastTool(provider.calls[1]), /^Console output:\nrefusé : true true\n\nReturn value:\n1$/)
  assert.match(lastTool(provider.calls[2]), /^<error>Error: Write: Permission to use Write has been denied\./)
  assert.match(lastTool(provider.calls[3]), /^<error>SyntaxError \(line \d+(, column \d+)?\): Unexpected token/)
  assert.match(lastTool(provider.calls[4]), /REPL is not defined/)
  assert.ok(!fs.existsSync(path.join(root, 'n.txt')))
})

test('REPL : exécution directe (faux contexte) — boucles infinies arrêtées, bac à sable étanche, sortie bornée', async () => {
  const calls = []
  const ctx = { callTool: async (name, input) => { calls.push([name, input]); return { output: 'ok' } }, toolset: { tools: [{ name: 'Read' }, { name: 'mcp-x' }, { name: 'REPL' }] }, signal: new AbortController().signal }
  const loop = await REPL.execute({ code: 'while (true) {}' }, ctx)
  assert.equal(loop.isError, true)
  assert.match(loop.output, /computed for more than 5 seconds without calling a tool/)
  // Boucle infinie APRÈS un await : le serveur ne bloque pas, le thread est arrêté.
  const started = Date.now()
  const late = await REPL.execute({ code: 'await Read({}); for (;;) {}' }, ctx)
  assert.match(late.output, /computed for more than 5 seconds/)
  assert.ok(Date.now() - started < 15000)
  // Promesse jamais résolue.
  const stalled = await REPL.execute({ code: 'await new Promise(() => {})' }, ctx)
  assert.match(stalled.output, /a promise that is never resolved/)
  // Évasions classiques : aucune fonction de l'hôte, génération de code interdite.
  const escape = await REPL.execute({
    code: `
      const tries = {
        fnCtor: () => Read.constructor('return process')(),
        asyncCtor: () => (async () => {}).constructor('return process')(),
        consoleCtor: () => console.log.constructor('return process')(),
        globalCtor: () => globalThis.constructor.constructor('return process')(),
        toolsProto: () => Object.getPrototypeOf(tools),
        errCtor: async () => { try { await Read(42n) } catch (e) { return e.constructor.constructor('return process')() } },
        evalStr: () => eval('1 + 1'),
      }
      const out = {}
      for (const [k, f] of Object.entries(tools ? tries : {})) {
        try { const v = await f(); out[k] = v === null ? 'null' : typeof v } catch (e) { out[k] = e.name }
      }
      return { out, globals: [typeof require, typeof process, typeof setTimeout, typeof fetch, typeof REPL] }
    `,
  }, ctx)
  assert.equal(escape.isError, false, escape.output)
  const parsed = JSON.parse(escape.output.replace(/^Return value:\n/, ''))
  assert.deepEqual(parsed.globals, ['undefined', 'undefined', 'undefined', 'undefined', 'undefined'])
  assert.deepEqual(parsed.out, { fnCtor: 'EvalError', asyncCtor: 'EvalError', consoleCtor: 'EvalError', globalCtor: 'EvalError', toolsProto: 'null', errCtor: 'EvalError', evalStr: 'EvalError' })
  // Outil au nom non identifiant ; appel sans retour ; sortie bornée ; bloc Markdown toléré.
  const named = await REPL.execute({ code: "return await tools['mcp-x']({ a: 1 }) + (typeof Read)" }, ctx)
  assert.equal(named.output, 'Return value:\nokfunction')
  assert.deepEqual(calls.at(-1), ['mcp-x', { a: 1 }])
  const quiet = await REPL.execute({ code: 'await Read({})' }, ctx)
  assert.match(quiet.output, /^\(no output: the code made 1 tool call, printed nothing and returned nothing\)$/)
  const big = await REPL.execute({ code: 'for (let i = 0; i < 5000; i++) console.log("x".repeat(50))' }, ctx)
  assert.match(big.output, /\[\.\.\. console output truncated \.\.\.\]$/)
  assert.equal(REPL.normalize({ code: '```js\nreturn 2\n```' }).code, 'return 2')
  // Interruption du tour : le thread est arrêté et l'interruption remonte.
  const controller = new AbortController()
  const slow = { ...ctx, signal: controller.signal, callTool: () => new Promise(() => {}) }
  setTimeout(() => controller.abort(), 200)
  await assert.rejects(REPL.execute({ code: 'await Read({})' }, slow))
})
