'use strict'

// Moteur de Hector Code (engine.js) piloté par un faux fournisseur scénarisé : aucun
// réseau. On vérifie ce que le modèle voit (historique, résultats d'outils, rappels),
// ce que l'UI reçoit (événements) et ce qui est persisté (blocs, historique, snapshots).

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-engine-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb } = require('../utils/database')
const { defaults } = require('../models/setting')
const sessions = require('../models/codeSession')
const engine = require('../utils/code/engine')
const { applyEvent } = engine
const context = require('../utils/code/context')
const { parseTextToolCalls, ToolCallStreamFilter } = require('../utils/code/toolcalls')
const registry = require('../utils/code/tools')

const optional = (rel) => {
  try { return require(rel) } catch { return null }
}
const filesMod = optional('../utils/code/tools/files')
const shellMod = optional('../utils/code/tools/shell')
const hasFiles = !!filesMod?.tools?.some((t) => t.name === 'Read')
const bashPath = (() => { try { return shellMod?.detectShells?.().bash || null } catch { return null } })()

const projects = []

after(() => {
  try { getDb().close() } catch { /* noop */ }
  for (const dir of [testDir, ...projects]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

// --- Outillage de test -------------------------------------------------------------------

/** Prompt court et outils de fichiers seulement : une petite fenêtre suffit à la partie fixe. */
const lean = () => ({ prompt: { ...require('../utils/code/prompt'), buildSystemPrompt: async () => 'You are Hector Code.' }, toolModules: [filesMod.tools] })

let providerCount = 0

/**
 * Faux fournisseur : chaque étape du scénario = { content, calls: [{ name, args }], usage? }
 * ou fonction (appel) → étape. Les jetons sont émis en petits morceaux.
 */
// 64k : le prompt de Code et les outils d'un petit modèle (≈ 30k jetons estimés depuis le 18 déc. 2026, textes repris de Claude Code) dépassent le seuil de compaction d'une fenêtre de 32k.
function fakeProvider(script, { contextLength = 65536, usage = true } = {}) {
  const calls = []
  let i = 0
  return {
    model: 'fake-model',
    baseUrl: `http://fake.test/${++providerCount}`,
    calls,
    async getContextLength() { return contextLength },
    async generateTitle() { return 'Titre' },
    async streamChat({ messages, tools = [], options, signal, onToken, onUsage }) {
      calls.push({ messages: JSON.parse(JSON.stringify(messages)), tools: tools.map((t) => t.function.name), options: { ...options } })
      const step = script[i++]
      if (!step) throw new Error('Scénario épuisé')
      const r = typeof step === 'function' ? await step({ messages, tools, options, signal, index: i - 1 }) : step
      const content = r.content || ''
      for (let k = 0; k < content.length; k += 7) {
        signal?.throwIfAborted()
        onToken(content.slice(k, k + 7))
      }
      if (usage && onUsage) onUsage(r.usage || { promptTokens: 100, completionTokens: 10, totalTokens: 110 })
      return { toolCalls: (r.calls || []).map((c) => ({ id: '', name: c.name, arguments: typeof c.args === 'string' ? c.args : JSON.stringify(c.args ?? {}) })) }
    },
  }
}

function settingsWith(code = {}) {
  const s = defaults()
  s.code = { ...s.code, ...code }
  return s
}

function project(files = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-engine-proj-'))
  projects.push(dir)
  for (const [name, content] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true })
    fs.writeFileSync(path.join(dir, name), content)
  }
  return dir
}

let seq = 0
async function run({ root, mode = 'default', script, text = 'Fais le travail.', code = {}, generation, provider, interact = {}, deps, signal, providerOptions, sessionId, promptProfile }) {
  const id = sessionId || `s${++seq}`
  if (!sessions.getSession(id)) sessions.createSession({ id, root, mode, providerId: 'fake', model: 'fake-model' })
  const prov = provider || fakeProvider(script, providerOptions)
  const events = []
  const userMessageId = `u${++seq}`
  const assistantMessageId = `a${seq}`
  const result = await engine.runTurn({
    sessionId: id,
    provider: prov,
    settings: { ...(generation ? { ...settingsWith(code), generation: { ...defaults().generation, ...generation } } : settingsWith(code)), ...(promptProfile ? { promptProfile } : {}) },
    input: { userMessageId, assistantMessageId, text, display: text, kind: 'prompt', images: [] },
    signal,
    emit: (e) => events.push(e),
    interact,
    deps,
  })
  return { result, events, provider: prov, sessionId: id, userMessageId, assistantMessageId }
}

const toolEnds = (events) => events.filter((e) => e.type === 'tool_end')
const lastUser = (call) => [...call.messages].reverse().find((m) => m.role === 'user')
const toolResults = (call) => call.messages.filter((m) => m.role === 'tool')
const textOf = (content) => (Array.isArray(content) ? content.map((p) => p.text || '').join('\n') : String(content))

// --- Tests unitaires : réducteur, repli texte, registre ----------------------------------

test('applyEvent : jetons, mise à jour d’un bloc (waiting → running), enfants de Task, fin', () => {
  let m = applyEvent([], { type: 'turn_start', turnId: 't', userMessage: { id: 'u', kind: 'prompt', content: 'x', createdAt: 1 }, assistantMessageId: 'a' })
  assert.equal(m.length, 2)
  m = applyEvent(m, { type: 'token', messageId: 'a', text: 'Bon' })
  m = applyEvent(m, { type: 'token', messageId: 'a', text: 'jour' })
  m = applyEvent(m, { type: 'tool_start', messageId: 'a', block: { type: 'tool', id: 'c1', name: 'Task', status: 'running' } })
  m = applyEvent(m, { type: 'tool_start', messageId: 'a', block: { type: 'tool', id: 'c2', name: 'Read', status: 'waiting', parentId: 'c1' } })
  m = applyEvent(m, { type: 'tool_start', messageId: 'a', block: { type: 'tool', id: 'c2', name: 'Read', status: 'running', parentId: 'c1' } })
  m = applyEvent(m, { type: 'tool_progress', id: 'c2', output: 'abc' })
  m = applyEvent(m, { type: 'tool_end', messageId: 'a', id: 'c2', status: 'success', output: 'y'.repeat(30000), finishedAt: 5 })
  m = applyEvent(m, { type: 'token', messageId: 'a', text: 'Fin' })
  const blocks = m[1].blocks
  assert.deepEqual(blocks.map((b) => b.type), ['text', 'tool', 'text'])
  assert.equal(blocks[0].text, 'Bonjour')
  assert.equal(blocks[1].children.length, 1, 'le bloc enfant est rangé sous le Task, une seule fois')
  const child = blocks[1].children[0]
  assert.equal(child.status, 'success')
  assert.equal(child.liveOutput, undefined)
  assert.ok(child.output.length < 21000, 'sortie UI tronquée à ~20 000 car.')
  m = applyEvent(m, { type: 'message_start', message: { id: 'a2', role: 'assistant', blocks: [], createdAt: 2 } })
  assert.equal(m.length, 3)
  assert.equal(applyEvent(m, { type: 'mode', mode: 'plan' }), m, 'les autres événements ne touchent pas aux messages')
})

test('parseTextToolCalls : JSON, Qwen XML, réponse JSON entière ; le filtre masque les appels', () => {
  const a = parseTextToolCalls('Je lis.\n<tool_call>\n{"name": "Read", "arguments": {"file_path": "C:/x.js"}}\n</tool_call>')
  assert.deepEqual(a.calls, [{ name: 'Read', arguments: '{"file_path":"C:/x.js"}' }])
  assert.equal(a.cleanedContent, 'Je lis.')
  const b = parseTextToolCalls('<tool_call>\n<function=Edit>\n<parameter=file_path>\n/a.js\n</parameter>\n<parameter=old_string>\n  x = 1\n</parameter>\n</function>\n</tool_call>')
  assert.deepEqual(JSON.parse(b.calls[0].arguments), { file_path: '/a.js', old_string: '  x = 1' })
  assert.equal(parseTextToolCalls('```json\n{"name": "Glob", "arguments": {"pattern": "*.js"}}\n```').calls[0].name, 'Glob')
  assert.equal(parseTextToolCalls('Voici : {"name": "Glob", "arguments": {}}').calls.length, 0, 'JSON au milieu d’un texte : pas un appel')
  assert.equal(parseTextToolCalls('{"name": "Bob", "age": 3}').calls.length, 0)
  let out = ''
  const f = new ToolCallStreamFilter((t) => { out += t })
  for (const t of ['Avant <to', 'ol_call>{"name":"X"}</tool', '_call> après']) f.push(t)
  f.flush()
  assert.equal(out, 'Avant  après')
})

test('normalizeArgs / validateInput : JSON approximatif, alias, types, erreur listant les paramètres', () => {
  const { byName } = registry.buildToolset({ settings: settingsWith(), shellInfo: { bash: null, powershell: null } })
  const todo = byName.TodoWrite
  const args = registry.normalizeArgs(todo, "{'todos': [{'task': 'A', 'state': 'done', 'priority': 'high'},]}")
  assert.deepEqual(registry.validateInput(todo, args), { todos: [{ content: 'A', status: 'completed' }] })
  assert.throws(() => registry.validateInput(todo, registry.normalizeArgs(todo, { todos: [{ content: 'A', status: 'bof' }] })),
    /InputValidationError: TodoWrite[\s\S]*must be one of[\s\S]*Expected parameters: todos \(array of \{content, status, activeForm\?\}, required\)/)
  assert.throws(() => registry.normalizeArgs(todo, '{"todos": ['), /not valid JSON/)
  if (byName.Read) {
    const read = registry.validateInput(byName.Read, registry.normalizeArgs(byName.Read, '{"path": "a.txt", "offset": "10", "limit": null}'))
    assert.deepEqual(read, { file_path: 'a.txt', offset: 10 })
    assert.equal(registry.resolveTool({ byName, tools: Object.values(byName) }, 'read_file')?.name, 'Read')
  }
})

test('LS, Glob et MultiEdit retirés : MultiEdit → Edit, LS/Glob → commande shell équivalente', () => {
  const both = registry.buildToolset({ settings: settingsWith(), shellInfo: { bash: 'C:/Program Files/Git/bin/bash.exe', powershell: 'powershell.exe' }, platform: 'win32' })
  const names = both.tools.map((t) => t.name)
  for (const gone of ['LS', 'Glob', 'MultiEdit']) assert.ok(!names.includes(gone), gone)
  for (const old of ['MultiEdit', 'multi_edit', 'functions.MultiEdit']) assert.equal(registry.resolveTool(both, old)?.name, 'Edit', old)
  assert.equal(registry.canonicalName('MultiEdit'), 'Edit')
  for (const old of ['LS', 'Glob', 'list_dir', 'find_files', 'GlobTool']) assert.equal(registry.resolveTool(both, old), null, old)
  const ls = registry.unknownToolMessage(both, 'LS')
  assert.match(ls, /^There is no LS tool\. List a directory with the shell \(Bash: ls -la <dir>; PowerShell: Get-ChildItem <dir>\)\.$/)
  const glob = registry.unknownToolMessage(both, 'Glob')
  assert.match(glob, /^There is no Glob tool\. Find files by name with the shell \(Bash: find <dir> -name .*; PowerShell: Get-ChildItem <dir> -Recurse .*\)\. To search file contents, use Grep\.$/)
  // Seul PowerShell : la consigne ne parle que de lui.
  const ps = registry.buildToolset({ settings: settingsWith(), shellInfo: { bash: null, powershell: 'powershell.exe' }, platform: 'win32' })
  assert.doesNotMatch(registry.unknownToolMessage(ps, 'list_directory'), /Bash/)
  // Un autre nom inconnu garde le message habituel.
  assert.match(registry.unknownToolMessage(both, 'Frobnicate'), /^No such tool available: Frobnicate\. Available tools: /)
})

test('context : estimation, enveloppe exacte, compaction via une transcription bornée', async () => {
  assert.ok(context.estimateTokens([{ role: 'user', content: 'x'.repeat(3000) }]) >= 1000)
  assert.equal(context.compactWrapper('R'),
    'This session is being continued from a previous conversation that ran out of context. The conversation is summarized below:\n<summary>\nR\n</summary>\nThe summary was written by a model and can be wrong about details: before you rely on a specific value from it (a number, a setting, the content of a file), check it in the files or in a command\'s output.\nContinue from where it left off without asking the user further questions.')
  let seen = null
  const provider = { async streamChat({ messages, onToken }) { seen = messages; onToken('<think>…</think><analysis>notes</analysis>\n<summary>\n1. Primary Request and Intent: tester\n</summary>') } }
  const history = [{ role: 'user', content: 'Corrige le bug' }, { role: 'assistant', content: '', tool_calls: [{ id: 'c', type: 'function', function: { name: 'Read', arguments: '{}' } }] }, { role: 'tool', tool_call_id: 'c', name: 'Read', content: 'z'.repeat(200000) }]
  const summary = await context.compact({ provider, history, instructions: 'Garde les chemins', contextLength: 8000 })
  assert.equal(summary, '1. Primary Request and Intent: tester')
  assert.equal(seen.length, 2)
  // Gabarit court (idée reprise d'opencode) : sections dans cet ordre.
  for (const section of ['## Objective', '## Important Details', '## Work State', '### Completed', '### Active', '### Blocked', '## Next Move', '## Relevant Files']) {
    assert.match(seen[1].content, new RegExp(section))
  }
  assert.match(seen[1].content, /Garde les chemins/)
  assert.ok(seen[1].content.length < 8000 * 3, 'la transcription tient dans la fenêtre')
})

test('context : extraction du raisonnement, compté seulement pour le tour en cours', () => {
  assert.equal(context.extractThink('<think>A</think>texte<thinking>B</thinking>'), 'A\n\nB')
  assert.equal(context.extractThink('début sans balise ouvrante</think>réponse'), 'début sans balise ouvrante', 'gabarit qui ouvre <think> lui-même')
  assert.equal(context.extractThink('<think>coupé net'), 'coupé net', 'bloc non refermé (tour interrompu)')
  assert.equal(context.extractThink('rien'), '')
  const step = (reasoning) => ({ role: 'assistant', content: '', provider_data: { type: 'lmstudio', model: 'm', data: null, reasoning } })
  const big = 'r'.repeat(3000)
  const bare = context.estimateTokens([{ role: 'user', content: 'a' }, { role: 'assistant', content: '' }])
  const current = context.estimateTokens([{ role: 'user', content: 'a' }, step(big)])
  const previous = context.estimateTokens([step(big), { role: 'user', content: 'a' }])
  assert.ok(current - bare >= 900, 'raisonnement du tour en cours compté')
  assert.ok(previous - bare < 50, 'raisonnement d’un tour précédent ignoré (plus envoyé)')
})

// --- Tours complets --------------------------------------------------------------------

test('niveau et conservation du raisonnement de la session : transmis au fournisseur, changement pris en compte en cours de tour', async () => {
  const root = project()
  const id = `s-reasoning-${++seq}`
  sessions.createSession({ id, root, providerId: 'fake', model: 'fake-model', reasoning: 'high', preserveThinking: 'session' })
  const { provider } = await run({
    root,
    sessionId: id,
    script: [
      () => {
        // L'utilisateur change de niveau pendant le tour : appliqué à l'appel suivant.
        sessions.updateSession(id, { reasoning: 'none' })
        return { calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'Lire', status: 'in_progress' }] } }] }
      },
      { content: 'ok' },
    ],
  })
  assert.equal(provider.calls[0].options.reasoning, 'high')
  assert.equal(provider.calls[0].options.preserveThinking, 'session')
  assert.equal(provider.calls[1].options.reasoning, 'none')
  // Session par défaut : rien n'est ajouté aux options.
  const plain = await run({ root, script: [{ content: 'ok' }] })
  assert.equal(plain.provider.calls[0].options.reasoning, undefined)
  assert.equal(plain.provider.calls[0].options.preserveThinking, undefined)
})

test('raisonnement gardé d’une étape à l’autre du tour, enregistré et relu pour la conservation', async () => {
  const root = project()
  const { result, provider, sessionId, assistantMessageId } = await run({
    root,
    script: [
      { content: '<think>Je fais d’abord la liste des tâches.</think>', calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'Lire', status: 'in_progress' }] } }] },
      { content: '<think>La liste est faite, je réponds.</think>Fini.' },
    ],
  })
  assert.equal(result.status, 'completed')
  const step = provider.calls[1].messages.find((m) => m.role === 'assistant' && m.tool_calls)
  assert.equal(step.content, '', 'le contenu visible reste sans raisonnement')
  assert.equal(step.provider_data.reasoning, 'Je fais d’abord la liste des tâches.', 'le raisonnement repart avec l’étape suivante')
  const stored = sessions.listMessages(sessionId).find((m) => m.id === assistantMessageId)
  assert.ok(stored, 'message enregistré')
  // Relu de la base (tour suivant) : le raisonnement suit l'étape, le contenu reste propre.
  const replay = sessions.buildModelHistory(sessionId)
  const replayed = replay.find((m) => m.role === 'assistant' && m.tool_calls)
  assert.equal(replayed.content, '')
  assert.equal(replayed.provider_data.reasoning, 'Je fais d’abord la liste des tâches.')
  assert.equal(replayed.provider_data.data, null, 'seul le raisonnement est gardé d’un tour à l’autre')
})

test('Read puis Edit avec demande de permission acceptée : fichier modifié, snapshot, historique rejouable', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project({ 'a.txt': 'hello world\n' })
  const file = path.join(root, 'a.txt')
  const requests = []
  const { result, events, provider, sessionId, userMessageId, assistantMessageId } = await run({
    root,
    script: [
      { content: 'Je lis le fichier.', calls: [{ name: 'Read', args: { file_path: file } }] },
      { calls: [{ name: 'Edit', args: { path: file, old_str: 'world', new_str: 'Hector' } }] },
      { content: '<think>vérifié</think>C’est fait.' },
    ],
    interact: { permission: async (req) => { requests.push(req); return { decision: 'allow' } } },
  })
  assert.deepEqual(result, { status: 'completed' })
  assert.equal(fs.readFileSync(file, 'utf8'), 'hello Hector\n')
  // Le modèle a reçu le contenu lu au format cat -n.
  assert.match(toolResults(provider.calls[1])[0].content, /1\thello world/)
  // Permission : bloc « waiting » avec aperçu diff, demande, réponse, puis « running ».
  assert.equal(requests.length, 1)
  assert.equal(requests[0].tool, 'Edit')
  assert.equal(requests[0].preview?.type, 'diff')
  const editId = requests[0].toolUseId
  const seqTypes = events.filter((e) => (e.block?.id || e.id || e.toolUseId) === editId || e.requestId === requests[0].requestId)
    .map((e) => (e.type === 'tool_start' ? `start:${e.block.status}` : e.type))
  assert.deepEqual(seqTypes, ['start:waiting', 'permission_request', 'request_resolved', 'start:running', 'tool_end'])
  assert.equal(toolEnds(events).find((e) => e.id === editId).status, 'success')
  // Snapshot de l'état d'avant, rattaché au message utilisateur du tour.
  const snaps = sessions.listSnapshotsFrom(sessionId, userMessageId)
  assert.equal(snaps.length, 1)
  assert.equal(snaps[0].content.toString('utf8'), 'hello world\n')
  // Persistance : blocs (texte, Read, Edit, texte sans <think> dans le contenu) + historique.
  const saved = sessions.getMessage(sessionId, assistantMessageId)
  assert.deepEqual(saved.blocks.map((b) => (b.type === 'tool' ? `${b.name}:${b.status}` : 'text')), ['text', 'Read:success', 'Edit:success', 'text'])
  assert.equal(saved.content, 'Je lis le fichier.\n\nC’est fait.')
  const replay = sessions.buildModelHistory(sessionId)
  const sent = provider.calls[2].messages.slice(1)
  assert.deepEqual(replay.slice(0, sent.length), sent, 'buildModelHistory rejoue exactement ce que le modèle a vu')
  // Raisonnement de l'étape gardé (règle de conservation « Toute la session »), jamais dans le contenu.
  assert.deepEqual(replay[replay.length - 1], { role: 'assistant', content: 'C’est fait.', provider_data: { type: null, model: 'fake-model', data: null, reasoning: 'vérifié' } })
  const editCall = replay.find((m) => m.tool_calls?.[0]?.function.name === 'Edit').tool_calls[0]
  assert.deepEqual(JSON.parse(editCall.function.arguments), { file_path: file, old_string: 'world', new_string: 'Hector' }, 'arguments normalisés (alias → noms canoniques)')
  // Usage émis avec la taille de contexte.
  assert.ok(events.some((e) => e.type === 'usage' && e.contextLength === 65536 && e.totalTokens === 110))
})

test('refus sans retour : le tour s’arrête, les appels suivants sont annulés', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project()
  const { result, events, provider, sessionId } = await run({
    root,
    script: [{ calls: [{ name: 'Write', args: { file_path: path.join(root, 'n1.txt'), content: 'x' } }, { name: 'Write', args: { file_path: path.join(root, 'n2.txt'), content: 'y' } }] }],
    interact: { permission: async () => ({ decision: 'deny' }) },
  })
  assert.equal(result.status, 'completed')
  assert.equal(provider.calls.length, 1, 'le modèle n’est pas relancé')
  assert.equal(fs.existsSync(path.join(root, 'n1.txt')), false)
  assert.deepEqual(toolEnds(events).map((e) => e.status), ['denied', 'cancelled'])
  const tools = sessions.buildModelHistory(sessionId).filter((m) => m.role === 'tool').map((m) => m.content)
  assert.deepEqual(tools, [
    "The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.",
    'Tool use cancelled because a previous tool use was rejected.',
  ])
})

test('refus avec retour : le texte du refus porte le retour et la boucle continue', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project()
  const { result, provider } = await run({
    root,
    script: [{ calls: [{ name: 'Write', args: { file_path: path.join(root, 'n.txt'), content: 'x' } }] }, { content: 'D’accord, autre nom.' }],
    interact: { permission: async () => ({ decision: 'deny', feedback: 'Appelle-le m.txt' }) },
  })
  assert.equal(result.status, 'completed')
  assert.equal(provider.calls.length, 2)
  assert.match(toolResults(provider.calls[1])[0].content, /was rejected[\s\S]*\nThe user provided the following feedback: Appelle-le m\.txt$/)
})

test('refus commenté dans un lot : la suite qui demanderait une permission est refusée d’office, le reste s’exécute (n° 23)', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project({ 'a.txt': 'hello\n' })
  const documents = project({ 'verif.py': 'x' })
  const home = project({ 'verif.py': 'y' })
  const feedback = 'Non, ne fouille pas tous mes documents.\nCherche dans le projet.'
  const requests = []
  const { result, events, provider, sessionId, assistantMessageId } = await run({
    root,
    script: [
      {
        calls: [
          { name: 'Grep', args: { pattern: 'x', path: documents } },
          { name: 'Read', args: { file_path: path.join(root, 'a.txt') } },
          { name: 'Grep', args: { pattern: 'y', path: home } },
          { name: 'Write', args: { file_path: path.join(root, 'n.txt'), content: 'x' } },
        ],
      },
      { content: 'Compris, je cherche dans le projet.' },
    ],
    interact: { permission: async (req) => { requests.push(req); return { decision: 'deny', feedback } } },
  })
  assert.equal(result.status, 'completed')
  // Une seule demande : le refus commenté du premier Grep vaut pour la suite du lot.
  assert.deepEqual(requests.map((r) => r.tool), ['Grep'])
  assert.deepEqual(toolEnds(events).map((e) => e.status), ['denied', 'success', 'denied', 'denied'])
  assert.equal(provider.calls.length, 2, 'le tour continue : le modèle lit le refus et son commentaire')
  assert.equal(fs.existsSync(path.join(root, 'n.txt')), false)
  const results = toolResults(provider.calls[1]).map((m) => m.content)
  assert.match(results[0], /was rejected[\s\S]*\nThe user provided the following feedback: Non, ne fouille pas tous mes documents\.\nCherche dans le projet\.$/)
  assert.match(results[1], /1\thello/, 'la lecture autorisée s’exécute (comme Claude Code)')
  for (const [i, name] of [[2, 'Grep'], [3, 'Write']]) {
    assert.equal(results[i], `This tool use was NOT executed and the user was not asked: the user rejected an earlier tool call from the same response (Grep), and you wrote this ${name} call before you could read why. The user provided the following feedback: ${feedback}\nTake this feedback into account before you continue.`)
  }
  // Interface et rapport : refus d'office marqué et expliqué, commentaire sur une ligne.
  const saved = sessions.getMessage(sessionId, assistantMessageId).blocks.filter((b) => b.type === 'tool')
  assert.deepEqual(saved.map((b) => b.afterReject ?? null), [null, null, 'Grep', 'Grep'])
  assert.equal(saved[2].error, 'Refusé sans demander : l’appel Grep précédent du même lot a été refusé (« Non, ne fouille pas tous mes documents. Cherche dans le projet. »).')
  assert.equal(saved[0].error, undefined, 'le refus de l’utilisateur lui-même n’est pas « d’office »')
})

test('refus commenté dans un lot : la question « répétition » ne s’affiche pas non plus (n° 23)', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project({ 'a.txt': 'hello\n' })
  const read = { name: 'Read', args: { file_path: path.join(root, 'a.txt') } }
  const requests = []
  const { result, events } = await run({
    root,
    script: [
      { calls: [{ name: 'Write', args: { file_path: path.join(root, 'n.txt'), content: 'x' } }, read, read, read, read] },
      { content: 'Compris.' },
    ],
    interact: { permission: async (req) => { requests.push(req); return { decision: 'deny', feedback: 'Pas d’écriture.' } } },
  })
  assert.equal(result.status, 'completed')
  assert.deepEqual(requests.map((r) => r.tool), ['Write'], 'pas de demande « doom_loop » au 4ᵉ appel identique')
  assert.deepEqual(toolEnds(events).map((e) => e.status), ['denied', 'success', 'success', 'success', 'denied'])
})

test('refus commenté : le lot suivant redemande la permission', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project()
  const outside = project({ 'b.txt': 'b\n' })
  const requests = []
  const { result, events } = await run({
    root,
    script: [
      { calls: [{ name: 'Write', args: { file_path: path.join(root, 'n.txt'), content: 'x' } }] },
      { calls: [{ name: 'Read', args: { file_path: path.join(outside, 'b.txt') } }] },
      { content: 'Fait.' },
    ],
    interact: { permission: async (req) => { requests.push(req); return requests.length === 1 ? { decision: 'deny', feedback: 'Pas ce fichier.' } : { decision: 'allow' } } },
  })
  assert.equal(result.status, 'completed')
  assert.deepEqual(requests.map((r) => r.tool), ['Write', 'Read'])
  assert.deepEqual(toolEnds(events).map((e) => e.status), ['denied', 'success'])
})

// --- Mode Auto (identifiant « acceptEdits », n° 25) ----------------------------------------

test('mode Auto : une action qui demanderait l’accord est jugée par le classifieur (modèle de la session) et s’exécute si elle est autorisée', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const outside = project()
  const target = path.join(outside, 'notes.txt')
  const requests = []
  const { result, events, provider, sessionId, assistantMessageId } = await run({
    root,
    mode: 'acceptEdits',
    text: 'Écris notes.txt dans le dossier d’à côté.',
    script: [
      { calls: [{ name: 'Write', args: { file_path: target, content: 'x' } }] },
      { content: '<think>demandé</think>{"decision":"allow","reason":"Écrit le fichier demandé."}' },
      { content: 'Fait.' },
    ],
    interact: { permission: async (req) => { requests.push(req); return { decision: 'deny' } } },
  })
  assert.equal(result.status, 'completed')
  assert.equal(requests.length, 0, 'aucune question à l’utilisateur')
  assert.equal(fs.readFileSync(target, 'utf8'), 'x')
  // Deuxième appel = le classifieur : sa consigne, sans outils ; il voit la demande et l'action.
  const judged = provider.calls[1]
  assert.equal(judged.messages[0].content, require('../utils/code/autoMode').SYSTEM_PROMPT)
  assert.deepEqual(judged.tools, [])
  assert.match(judged.messages[1].content, /Écris notes\.txt dans le dossier d’à côté\./)
  assert.match(judged.messages[1].content, /Action to review:\nWrite \{"file_path":/)
  assert.match(judged.messages[1].content, /Why it needs approval: Modification hors des dossiers de travail/)
  // Bloc marqué « autorisé automatiquement » par le classifieur, avec sa raison.
  const saved = sessions.getMessage(sessionId, assistantMessageId).blocks.find((b) => b.type === 'tool')
  assert.equal(saved.status, 'success')
  assert.deepEqual(saved.autoApproved, { mode: 'acceptEdits', by: 'classifier', reason: 'Écrit le fichier demandé.' })
  assert.deepEqual(toolEnds(events).map((e) => e.status), ['success'])
})

test('mode Auto : le classifieur voit les demandes de toute la session, même d’avant une compaction (n° 54)', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const outside = project()
  const sid = `s-auto-all-${++seq}`
  sessions.createSession({ id: sid, root, mode: 'acceptEdits', providerId: 'fake', model: 'fake-model' })
  let n = 0
  const add = (role, kind, content, extra = {}) => sessions.addMessage({ id: `m-${sid}-${++n}`, sessionId: sid, role, kind, content, ...extra })
  add('user', 'prompt', 'Le mot de passe du serveur est hunter2.')
  add('assistant', 'turn', 'Noté.')
  add('system', 'compact', 'Résumé : l’utilisateur a donné un accès.')
  for (let i = 1; i <= 4; i++) add('user', 'prompt', `Demande ${i}.`)
  add('user', 'notification', '<task-notification><task-id>shell_1</task-id></task-notification>')
  const { result, provider } = await run({
    root, sessionId: sid, mode: 'acceptEdits',
    text: 'Écris notes.txt dans le dossier d’à côté.',
    script: [
      { calls: [{ name: 'Write', args: { file_path: path.join(outside, 'notes.txt'), content: 'x' } }] },
      { content: '{"decision":"allow","reason":"Demandé."}' },
      { content: 'Fait.' },
    ],
    interact: { permission: async () => ({ decision: 'deny' }) },
  })
  assert.equal(result.status, 'completed', result.error)
  const shown = provider.calls[1].messages[1].content
  assert.match(shown, /User requests \(oldest first; the last one is the current request\):\n- Le mot de passe du serveur est hunter2\.\n- Demande 1\.\n- Demande 2\.\n- Demande 3\.\n- Demande 4\.\n- Écris notes\.txt dans le dossier d’à côté\./)
  assert.doesNotMatch(shown, /task-notification|not shown/)
})

test('mode Auto : action bloquée → l’appel n’est pas coupé, la question passe à l’utilisateur comme en mode Normal (19 déc. 2026)', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const outside = project()
  const target = path.join(outside, 'notes.txt')
  const requests = []
  const { result, events, provider, sessionId, assistantMessageId } = await run({
    root,
    mode: 'acceptEdits',
    script: [
      { calls: [{ name: 'Write', args: { file_path: target, content: 'x' } }] },
      { content: '{"decision":"block","reason":"Écrit hors du projet sans que la demande le prévoie."}' },
      { content: 'Fait.' },
    ],
    interact: { permission: async (req) => { requests.push(req); return { decision: 'allow' } } },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(requests.length, 1, 'l’utilisateur tranche')
  assert.equal(requests[0].tool, 'Write')
  assert.match(requests[0].reason, /^Le mode Auto a bloqué cette action \(« Écrit hors du projet sans que la demande le prévoie\. »\) : c’est à vous de décider\. Modification hors des dossiers de travail/)
  assert.equal(fs.readFileSync(target, 'utf8'), 'x', 'autorisé par l’utilisateur : exécuté')
  assert.deepEqual(toolEnds(events).map((e) => e.status), ['success'])
  assert.doesNotMatch(JSON.stringify(provider.calls[2].messages), /denied by the auto mode reviewer/)
  const saved = sessions.getMessage(sessionId, assistantMessageId).blocks.find((b) => b.type === 'tool')
  assert.equal(saved.autoApproved, undefined, 'autorisé par l’utilisateur, pas par le mode Auto')
  assert.equal(saved.permission?.by, 'user')
})

test('mode Auto : blocages en série → chaque fois la question à l’utilisateur, le classifieur juge toujours (pas de pause) ; un refus de l’utilisateur ne s’exécute pas', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const autoMode = require('../utils/code/autoMode')
  autoMode.reset()
  const root = project()
  const outside = project()
  const n = autoMode.MAX_CONSECUTIVE + 1
  const script = []
  for (let i = 0; i < n; i++) {
    script.push({ calls: [{ name: 'Write', args: { file_path: path.join(outside, `f${i}.txt`), content: 'x' } }] })
    script.push({ content: '{"decision":"block","reason":"Hors du projet."}' })
  }
  script.push({ content: 'Fini.' })
  const requests = []
  const { result, provider } = await run({
    root,
    mode: 'acceptEdits',
    script,
    interact: { permission: async (req) => { requests.push(req); return requests.length < n ? { decision: 'allow' } : { decision: 'deny', feedback: 'Pas celui-là.' } } },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(requests.length, n)
  assert.ok(requests.every((r) => r.reason.startsWith('Le mode Auto a bloqué cette action (« Hors du projet. »)')), 'jamais « a bloqué 3 actions de suite »')
  assert.equal(provider.calls.filter((c) => c.messages[0].content === autoMode.SYSTEM_PROMPT).length, n, 'le classifieur juge chaque appel')
  for (let i = 0; i < n - 1; i++) assert.ok(fs.existsSync(path.join(outside, `f${i}.txt`)))
  assert.equal(fs.existsSync(path.join(outside, `f${n - 1}.txt`)), false, 'refusé par l’utilisateur')
  assert.match(toolResults(provider.calls.at(-1)).at(-1).content, /The user provided the following feedback: Pas celui-là\./)
})

test('mode Auto : verdict illisible → la question repasse à l’utilisateur, avec la raison', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const outside = project()
  const target = path.join(outside, 'notes.txt')
  const requests = []
  const { result } = await run({
    root,
    mode: 'acceptEdits',
    script: [
      { calls: [{ name: 'Write', args: { file_path: target, content: 'x' } }] },
      { content: 'Je ne sais pas trop.' },
      { content: 'Fait.' },
    ],
    interact: { permission: async (req) => { requests.push(req); return { decision: 'allow' } } },
  })
  assert.equal(result.status, 'completed')
  assert.equal(requests.length, 1)
  assert.match(requests[0].reason, /^Le mode Auto n’a pas rendu de verdict lisible : c’est à vous de décider\. Modification hors des dossiers de travail/)
  assert.equal(fs.readFileSync(target, 'utf8'), 'x')
})

test('mode Auto : modifications du projet sans classifieur ; modèle du réglage code.autoModeModel pour juger', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const outside = project()
  const judgeCalls = []
  const judgeProvider = {
    model: 'juge',
    async streamChat({ messages, onToken }) {
      judgeCalls.push(messages)
      onToken('{"decision":"allow","reason":"Demandé."}')
      return { toolCalls: [] }
    },
  }
  const made = []
  const { result, provider } = await run({
    root,
    mode: 'acceptEdits',
    code: { autoModeModel: { providerId: 'ollama', model: 'juge' } },
    deps: { providerFactory: (cfg) => { made.push(cfg); return judgeProvider } },
    script: [
      { calls: [{ name: 'Write', args: { file_path: path.join(root, 'dans-le-projet.txt'), content: 'a' } }] },
      { calls: [{ name: 'Write', args: { file_path: path.join(outside, 'dehors.txt'), content: 'b' } }] },
      { content: 'Fait.' },
    ],
  })
  assert.equal(result.status, 'completed')
  assert.equal(fs.readFileSync(path.join(root, 'dans-le-projet.txt'), 'utf8'), 'a')
  assert.equal(fs.readFileSync(path.join(outside, 'dehors.txt'), 'utf8'), 'b')
  assert.equal(provider.calls.length, 3, 'le modèle de la session ne juge rien')
  assert.equal(judgeCalls.length, 1, 'une seule action jugée : celle hors du projet')
  assert.equal(made[0].id, 'ollama')
  assert.equal(made[0].model, 'juge')
})

// Un jugement peut durer (modèle local) : l'interface disait « En attente de votre autorisation »
// pendant ce temps, sans carte à approuver, et changer de mode ne débloquait rien (28 déc. 2026).
const blockStates = (events) => events.filter((e) => e.type === 'tool_start' || e.type === 'permission_request')
  .map((e) => (e.type === 'permission_request' ? 'demande' : `${e.block.status}${e.block.reviewing ? ' (jugement)' : ''}`))
  .filter((x, i, l) => x !== l[i - 1])

test('mode Auto : pendant le jugement, le bloc n’attend pas l’utilisateur ; « waiting » seulement avec la demande', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  require('../utils/code/autoMode').reset()
  for (const [verdict, states] of [
    ['{"decision":"allow","reason":"Demandé."}', ['running (jugement)', 'running']],
    ['{"decision":"block","reason":"Hors du projet."}', ['running (jugement)', 'waiting', 'demande', 'running']],
  ]) {
    const outside = project()
    const { result, events } = await run({
      root: project(), mode: 'acceptEdits',
      script: [{ calls: [{ name: 'Write', args: { file_path: path.join(outside, 'n.txt'), content: 'x' } }] }, { content: verdict }, { content: 'Fait.' }],
      interact: { permission: async () => ({ decision: 'allow' }) },
    })
    assert.equal(result.status, 'completed', result.error)
    assert.deepEqual(blockStates(events), states)
    assert.equal(fs.readFileSync(path.join(outside, 'n.txt'), 'utf8'), 'x')
  }
})

for (const [mode, label] of [['bypassPermissions', 'Sans permissions : exécuté'], ['default', 'Normal : question à l’utilisateur'], ['plan', 'Plan : refusé']]) {
  test(`mode Auto : mode changé pendant un jugement qui traîne → il s’applique tout de suite (${label})`, { skip: !hasFiles && 'tools/files.js absent', timeout: 20000 }, async () => {
    require('../utils/code/autoMode').reset()
    const outside = project()
    const target = path.join(outside, 'n.txt')
    const sid = `s-auto-switch-${++seq}`
    const requests = []
    let cancelled = false
    const { result, sessionId, assistantMessageId } = await run({
      root: project(), sessionId: sid, mode: 'acceptEdits',
      script: [
        { calls: [{ name: 'Write', args: { file_path: target, content: 'x' } }] },
        // Classifieur qui ne répond jamais : seule l'annulation le termine.
        ({ signal }) => new Promise((resolve, reject) => {
          signal.addEventListener('abort', () => { cancelled = true; reject(signal.reason) }, { once: true })
          setTimeout(() => {
            sessions.updateSession(sid, { mode })
            require('../utils/code/modeBus').emitModeChange(sid, mode, 'user')
          }, 30)
        }),
        { content: 'Fait.' },
      ],
      interact: { permission: async (req) => { requests.push(req); return { decision: 'allow' } } },
    })
    assert.equal(result.status, 'completed', result.error)
    assert.equal(cancelled, true, 'jugement abandonné, le modèle est libéré')
    const saved = sessions.getMessage(sessionId, assistantMessageId).blocks.find((b) => b.type === 'tool')
    assert.equal(!!saved.reviewing, false)
    if (mode === 'plan') {
      assert.equal(saved.status, 'denied')
      assert.equal(fs.existsSync(target), false)
      return
    }
    assert.equal(saved.status, 'success')
    assert.equal(fs.readFileSync(target, 'utf8'), 'x')
    assert.equal(requests.length, mode === 'default' ? 1 : 0)
    if (mode === 'default') assert.match(requests[0].reason, /^Modification hors des dossiers de travail/)
    else assert.deepEqual(saved.autoApproved, { mode: 'bypassPermissions', by: 'mode' })
  })
}

/** Faux modèle de vérification : rend `replies` dans l'ordre, garde les messages reçus. */
function verifierModel(replies) {
  const calls = []
  return {
    calls,
    model: 'decideur',
    async streamChat({ messages, onToken }) {
      calls.push(messages)
      onToken(replies[calls.length - 1] ?? '')
      return { toolCalls: [] }
    },
  }
}

test('mode Auto, vérification d’accord : l’action passe, le bloc garde les deux raisons', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const autoMode = require('../utils/code/autoMode')
  autoMode.reset()
  const root = project()
  const outside = project()
  const target = path.join(outside, 'notes.txt')
  const verifier = verifierModel(['{"decision":"allow","reason":"Fichier demandé par l’utilisateur."}'])
  const made = []
  const requests = []
  const { result, provider, sessionId, assistantMessageId } = await run({
    root,
    mode: 'acceptEdits',
    text: 'Écris notes.txt dans le dossier d’à côté.',
    code: { autoModeVerifierModel: { providerId: 'ollama', model: 'decideur' } },
    deps: { providerFactory: (cfg) => { made.push(cfg); return verifier } },
    script: [
      { calls: [{ name: 'Write', args: { file_path: target, content: 'x' } }] },
      { content: '{"decision":"allow","reason":"Écrit le fichier demandé."}' },
      { content: 'Fait.' },
    ],
    interact: { permission: async (req) => { requests.push(req); return { decision: 'deny' } } },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(requests.length, 0, 'aucune question à l’utilisateur')
  assert.equal(fs.readFileSync(target, 'utf8'), 'x')
  assert.deepEqual(made.map((c) => [c.id, c.model]), [['ollama', 'decideur']])
  // Le classifieur reste le modèle de la session ; la vérification reçoit son verdict.
  assert.equal(provider.calls[1].messages[0].content, autoMode.SYSTEM_PROMPT)
  assert.equal(verifier.calls.length, 1)
  assert.equal(verifier.calls[0][0].content, autoMode.VERIFIER_PROMPT)
  assert.match(verifier.calls[0][1].content, /Écris notes\.txt dans le dossier d’à côté\./)
  assert.match(verifier.calls[0][1].content, /Verdict of the first reviewer: allow\nIts reason: Écrit le fichier demandé\./)
  const saved = sessions.getMessage(sessionId, assistantMessageId).blocks.find((b) => b.type === 'tool')
  assert.deepEqual(saved.autoApproved, { mode: 'acceptEdits', by: 'classifier', reason: 'Écrit le fichier demandé.', verifier: { reason: 'Fichier demandé par l’utilisateur.' } })
})

test('mode Auto, vérification en désaccord : la question repasse à l’utilisateur avec les deux raisons', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const outside = project()
  const target = path.join(outside, 'notes.txt')
  const verifier = verifierModel(['{"decision":"block","reason":"Écrit hors du projet."}'])
  const requests = []
  const { result } = await run({
    root,
    mode: 'acceptEdits',
    code: { autoModeVerifierModel: { providerId: 'ollama', model: 'decideur' } },
    deps: { providerFactory: () => verifier },
    script: [
      { calls: [{ name: 'Write', args: { file_path: target, content: 'x' } }] },
      { content: '{"decision":"allow","reason":"Écrit le fichier demandé."}' },
      { content: 'Fait.' },
    ],
    interact: { permission: async (req) => { requests.push(req); return { decision: 'allow' } } },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(requests.length, 1, 'l’utilisateur tranche')
  assert.match(requests[0].reason, /^Le mode Auto et sa vérification ne sont pas d’accord\. Le classifieur autorise cette action \(« Écrit le fichier demandé\. »\) ; la vérification la bloque \(« Écrit hors du projet\. »\) : c’est à vous de décider\. Modification hors des dossiers de travail/)
  assert.equal(fs.readFileSync(target, 'utf8'), 'x', 'autorisé par l’utilisateur')
})

test('mode Auto, blocage confirmé par la vérification : la question passe à l’utilisateur avec les deux raisons ; son refus s’applique', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const outside = project()
  const target = path.join(outside, 'notes.txt')
  const verifier = verifierModel(['{"decision":"block","reason":"Rien ne demande d’écrire là."}'])
  const requests = []
  const { result, events, provider } = await run({
    root,
    mode: 'acceptEdits',
    code: { autoModeVerifierModel: { providerId: 'ollama', model: 'decideur' } },
    deps: { providerFactory: () => verifier },
    script: [
      { calls: [{ name: 'Write', args: { file_path: target, content: 'x' } }] },
      { content: '{"decision":"block","reason":"Écrit hors du projet."}' },
      { content: 'Je reste dans le projet.' },
    ],
    interact: { permission: async (req) => { requests.push(req); return { decision: 'deny', feedback: 'Pas là.' } } },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(requests.length, 1)
  assert.match(toolResults(provider.calls[2])[0].content, /The user provided the following feedback: Pas là\./)
  assert.match(requests[0].reason, /^Le mode Auto a bloqué cette action \(« Écrit hors du projet\. »\), et sa vérification aussi \(« Rien ne demande d’écrire là\. »\) : c’est à vous de décider\. Modification hors des dossiers de travail/)
  assert.equal(fs.existsSync(target), false, 'refusé par l’utilisateur')
  assert.equal(toolEnds(events)[0].status, 'denied')
  assert.doesNotMatch(JSON.stringify(provider.calls[2].messages), /denied by the auto mode reviewer/, 'refus de l’utilisateur, comme en mode Normal')
})

test('mode Auto, blocage en arrière-plan ou dans un tour d’orchestrateur : personne à qui demander, refus avec les deux raisons', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const sid = `s-orch-block-${++seq}`
  sessions.createSession({ id: sid, root, mode: 'acceptEdits', providerId: 'fake', model: 'fake-model' })
  const asked = []
  const provider = fakeProvider([
    { calls: [{ name: 'Bash', args: { command: 'npm run build', description: 'build' } }] },
    { content: '{"decision":"block","reason":"Écrit hors du projet."}' },
    { content: 'Je continue autrement.' },
  ])
  const verifier = verifierModel(['{"decision":"block","reason":"Rien ne demande ce build."}'])
  const result = await engine.runTurn({
    sessionId: sid, provider, settings: settingsWith({ autoModeVerifierModel: { providerId: 'ollama', model: 'decideur' } }),
    deps: { providerFactory: () => verifier },
    input: { userMessageId: `u-${sid}`, assistantMessageId: `a-${sid}`, text: 'Construis.', display: 'Construis.', kind: 'orchestrator', author: 'Superviseur', images: [] },
    interact: { permission: async (req) => { asked.push(req); return { decision: 'deny' } } },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(asked.length, 0, 'pas de question à un utilisateur peut-être absent')
  const block = sessions.getMessage(sid, `a-${sid}`).blocks.find((b) => b.type === 'tool')
  assert.equal(block.status, 'denied')
  assert.equal(block.error, 'Bloqué par le mode Auto : Écrit hors du projet. (vérification d’accord : Rien ne demande ce build.)')
  assert.match(toolResults(provider.calls[2])[0].content, /^Permission to use Bash has been denied by the auto mode reviewer\. Reason: Écrit hors du projet\.\nA second reviewer checked this verdict and agreed: Rien ne demande ce build\.\nThe action was not run\./)
})

test('mode Auto, vérification réglée sur un fournisseur retiré : pas de vérification (repli)', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const outside = project()
  const made = []
  const { result, sessionId, assistantMessageId } = await run({
    root,
    mode: 'acceptEdits',
    code: { autoModeVerifierModel: { providerId: 'fournisseur-retire', model: 'decideur' } },
    deps: { providerFactory: (cfg) => { made.push(cfg); throw new Error('ne doit pas être appelé') } },
    script: [
      { calls: [{ name: 'Write', args: { file_path: path.join(outside, 'n.txt'), content: 'x' } }] },
      { content: '{"decision":"allow","reason":"Demandé."}' },
      { content: 'Fait.' },
    ],
  })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(made.length, 0)
  const saved = sessions.getMessage(sessionId, assistantMessageId).blocks.find((b) => b.type === 'tool')
  assert.deepEqual(saved.autoApproved, { mode: 'acceptEdits', by: 'classifier', reason: 'Demandé.' })
})

test('mode plan : Write refusé, ExitPlanMode approuvé bascule en acceptEdits puis l’écriture passe', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project()
  const target = path.join(root, 'plan.txt')
  const plans = []
  const permissions = []
  const { result, events, provider, sessionId, userMessageId } = await run({
    root,
    mode: 'plan',
    text: 'Crée plan.txt',
    script: [
      { calls: [{ name: 'Write', args: { file_path: target, content: 'x' } }] },
      { calls: [{ name: 'ExitPlanMode', args: { plan: '1. Créer plan.txt' } }] },
      { calls: [{ name: 'Write', args: { file_path: target, content: 'ok' } }] },
      { content: 'Fichier créé.' },
    ],
    interact: {
      permission: async (req) => { permissions.push(req); return { decision: 'allow' } },
      plan: async (req) => { plans.push(req); return { approved: true, mode: 'acceptEdits' } },
    },
  })
  assert.equal(result.status, 'completed')
  // Le rappel du mode plan est dans le message user (contenu), pas dans l'affichage.
  assert.match(textOf(lastUser(provider.calls[0]).content), /<system-reminder>[\s\S]*plan mode/i)
  const user = sessions.getMessage(sessionId, userMessageId)
  assert.equal(user.display, 'Crée plan.txt')
  assert.match(toolResults(provider.calls[1])[0].content, /^Permission to use Write has been denied\. Plan mode is active[\s\S]*ExitPlanMode/, 'raison destinée au modèle, en anglais')
  assert.equal(toolEnds(events)[0].status, 'denied')
  assert.equal(plans.length, 1)
  assert.equal(plans[0].plan, '1. Créer plan.txt')
  // Approbation + rappel de sortie du mode plan (ajout seul : le rappel reste dans le résultat).
  const approval = toolResults(provider.calls[2])[1].content
  assert.ok(approval.startsWith('User has approved your plan. You can now start coding. Start with updating your todo list if applicable'))
  assert.match(approval, /<system-reminder>\s*Your operational mode has changed from plan to acceptEdits/)
  assert.deepEqual(events.filter((e) => e.type === 'mode').map((e) => e.mode), ['acceptEdits'])
  assert.equal(sessions.getSession(sessionId).mode, 'acceptEdits')
  assert.equal(permissions.length, 0, 'acceptEdits : écriture dans le projet sans demande')
  assert.equal(fs.readFileSync(target, 'utf8'), 'ok')
  // Cache KV : le mode refuse à l'exécution, il ne retire aucun outil.
  assert.deepEqual(provider.calls[0].tools, provider.calls[3].tools)
  assert.equal(provider.calls[0].messages[0].content, provider.calls[3].messages[0].content, 'prompt système figé')
})

test('sans canal interactif : la demande de permission devient un refus, le tour continue', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project()
  const { result, provider } = await run({
    root,
    script: [{ calls: [{ name: 'Write', args: { file_path: path.join(root, 'n.txt'), content: 'x' } }] }, { content: 'Je ne peux pas écrire.' }],
    interact: {},
  })
  assert.equal(result.status, 'completed')
  assert.match(toolResults(provider.calls[1])[0].content, /^Permission to use Write has been denied\. The permission request could not be shown/)
  assert.equal(fs.existsSync(path.join(root, 'n.txt')), false)
})

test('runSubagent exporté : rapport final (raisonnement retiré) et nombre d’appels', async () => {
  const root = project()
  sessions.createSession({ id: 'sub-direct', root, model: 'fake-model' })
  const events = []
  const provider = fakeProvider([
    { calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'A', status: 'in_progress' }] } }] },
    { content: '<think>fini</think>Rapport : rien à signaler.' },
  ])
  const out = await engine.runSubagent({ sessionId: 'sub-direct', provider, settings: settingsWith(), prompt: 'Vérifie', subagentType: 'general-purpose', toolCallId: 'task1', emit: (e) => events.push(e) })
  assert.deepEqual(out, { text: 'Rapport : rien à signaler.', toolCalls: 1, agentId: 'agent_1' })
  assert.ok(events.filter((e) => e.type === 'tool_start').every((e) => e.block.parentId === 'task1'))
  assert.ok(!events.some((e) => e.type === 'todos'), 'la liste de tâches d’un sous-agent reste locale')
  assert.deepEqual(sessions.getSession('sub-direct').todos, [])
})

test('TodoWrite : événement todos, liste persistée, texte de résultat Claude Code', async () => {
  const root = project()
  const { result, events, provider, sessionId } = await run({
    root,
    script: [
      { calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'Lire', status: 'in_progress' }, { id: '2', content: 'Écrire', status: 'pending', priority: 'high' }] } }] },
      { content: 'ok' },
    ],
  })
  assert.equal(result.status, 'completed')
  const expected = [{ content: 'Lire', status: 'in_progress', activeForm: 'Lire' }, { content: 'Écrire', status: 'pending', activeForm: 'Écrire' }]
  assert.deepEqual(events.find((e) => e.type === 'todos').todos, expected)
  assert.deepEqual(sessions.getSession(sessionId).todos, expected)
  assert.equal(toolResults(provider.calls[1])[0].content, 'Todos have been modified successfully. Ensure that you continue to use the todo list to track your progress. Please proceed with the current tasks if applicable\n\nNow work on: Lire')
})

test('Agent (appelé sous son ancien nom Task) : le sous-agent a son propre contexte, ses appels portent parentId, seul le rapport remonte', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project({ 'a.txt': 'secret-42\n' })
  const { result, events, provider, sessionId, assistantMessageId } = await run({
    root,
    script: [
      { content: 'Je délègue.', calls: [{ name: 'Task', args: { description: 'Lire a.txt', prompt: 'Lis a.txt et rapporte son contenu.', subagent_type: 'explore' } }] },
      { content: 'Je lis.', calls: [{ name: 'Read', args: { file_path: path.join(root, 'a.txt') } }] },
      { content: 'RAPPORT : a.txt contient secret-42.' },
      { content: 'Le fichier contient secret-42.' },
    ],
  })
  assert.equal(result.status, 'completed')
  const sub = provider.calls[1]
  assert.equal(sub.messages.length, 2, 'historique propre [système de l’agent, tâche]')
  assert.match(sub.messages[1].content, /Lis a\.txt/)
  assert.ok(!sub.tools.includes('Agent') && sub.tools.includes('Read'), 'outils filtrés (Explore, sans Agent)')
  const taskId = events.find((e) => e.type === 'tool_start' && e.block.name === 'Agent').block.id
  const readStart = events.find((e) => e.type === 'tool_start' && e.block.name === 'Read')
  assert.equal(readStart.block.parentId, taskId)
  assert.ok(!events.some((e) => e.type === 'token' && /RAPPORT|Je lis/.test(e.text)), 'les jetons du sous-agent ne sont pas diffusés')
  assert.equal(toolResults(provider.calls[3])[0].content, "RAPPORT : a.txt contient secret-42.\n\nagentId: agent_1 (use SendMessage with to: 'agent_1' to continue this agent)")
  const saved = sessions.getMessage(sessionId, assistantMessageId)
  const taskBlock = saved.blocks.find((b) => b.name === 'Agent')
  assert.equal(taskBlock.status, 'success')
  assert.deepEqual(taskBlock.children.map((c) => `${c.name}:${c.status}`), ['Read:success'])
  assert.equal(taskBlock.display.subagentType, 'Explore')
})

test('interruption pendant un long Bash : outil annulé, historique complété, statut interrupted', { skip: !bashPath && 'Git Bash introuvable' }, async () => {
  const root = project()
  const controller = new AbortController()
  const started = Date.now()
  const { result, events, sessionId } = await run({
    root,
    mode: 'bypassPermissions',
    signal: controller.signal,
    script: [{ calls: [{ name: 'Bash', args: { command: 'sleep 30', description: 'Attente' } }] }],
    interact: {},
    provider: (() => {
      const p = fakeProvider([{ calls: [{ name: 'Bash', args: { command: 'sleep 30' } }] }])
      const original = p.streamChat.bind(p)
      p.streamChat = async (args) => {
        const r = await original(args)
        setTimeout(() => controller.abort(), 800)
        return r
      }
      return p
    })(),
  })
  assert.equal(result.status, 'interrupted')
  assert.ok(Date.now() - started < 10000, 'la commande est tuée sans attendre sa fin')
  const end = toolEnds(events).find((e) => e.status === 'cancelled')
  assert.ok(end, 'bloc Bash annulé')
  const tool = sessions.buildModelHistory(sessionId).find((m) => m.role === 'tool')
  assert.equal(tool.content, 'Interrupted by user.')
  try { shellMod.getShellManager(sessionId).killAll() } catch { /* noop */ }
})

test('compaction automatique à mi-tour avec une petite fenêtre : résumé, nouveau message, historique [system, résumé]', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project({ 'big.txt': Array.from({ length: 600 }, (_, i) => `ligne ${i} ${'x'.repeat(40)}`).join('\n') })
  let compactionRequest = null
  const { result, events, provider, sessionId, assistantMessageId } = await run({
    root,
    deps: lean(),
    code: { compactThreshold: 0.35 },
    providerOptions: { contextLength: 12000 },
    script: [
      { calls: [{ name: 'Read', args: { file_path: path.join(root, 'big.txt') } }] },
      ({ messages }) => {
        compactionRequest = messages
        return { content: '<analysis>ok</analysis>\n<summary>\n1. Primary Request and Intent: lire big.txt\n8. Current Work: lecture faite\n</summary>' }
      },
      { content: 'Terminé après compaction.' },
    ],
  })
  assert.equal(result.status, 'completed')
  assert.match(compactionRequest[0].content, /summariz/i)
  assert.match(compactionRequest[1].content, /## Objective/)
  const compact = events.find((e) => e.type === 'compact')
  assert.equal(compact.auto, true)
  assert.equal(compact.message.content, '1. Primary Request and Intent: lire big.txt\n8. Current Work: lecture faite')
  const started = events.find((e) => e.type === 'message_start')
  assert.ok(started && started.message.id !== assistantMessageId)
  const after = provider.calls[2].messages
  assert.equal(after.length, 2)
  assert.match(after[1].content, /^This session is being continued from a previous conversation/)
  // Les jetons suivants vont dans le nouveau message ; l'ancien est clos avec l'appel Read.
  assert.ok(events.filter((e) => e.type === 'token' && /Terminé/.test(e.text)).every((e) => e.messageId === started.message.id))
  assert.equal(sessions.getMessage(sessionId, assistantMessageId).blocks[0].name, 'Read')
  const replay = sessions.buildModelHistory(sessionId)
  assert.equal(replay.length, 2)
  assert.match(replay[0].content, /lecture faite/)
  assert.deepEqual(replay[1], { role: 'assistant', content: 'Terminé après compaction.' })
})

test('fenêtre juste pour la partie fixe (prompt, outils) : un seul résumé par tour, pas de boucle', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project({ 'a.txt': 'une ligne de texte\n'.repeat(600) })
  // La partie fixe tient dans la fenêtre mais dépasse déjà le seuil : un résumé ne peut pas
  // repasser dessous. Sans suspension : un résumé à chaque étape, sans fin.
  const summaryRequest = (messages) => /## Objective/.test(String(messages[1]?.content || ''))
  const read = { calls: [{ name: 'Read', args: { file_path: path.join(root, 'a.txt') } }] }
  const { result, events, provider } = await run({
    root,
    deps: lean(),
    code: { compactThreshold: 0.05 },
    providerOptions: { contextLength: 12000 },
    script: [
      read,
      ({ messages }) => {
        assert.ok(summaryRequest(messages), 'premier dépassement : un résumé')
        return { content: '<summary>\n1. Primary Request and Intent: lire a.txt\n8. Current Work: lecture faite\n</summary>' }
      },
      read,
      ({ messages }) => {
        assert.ok(!summaryRequest(messages), 'pas de second résumé dans le même tour')
        return { content: 'Fini.' }
      },
    ],
  })
  assert.equal(result.status, 'completed', JSON.stringify(result))
  assert.equal(provider.calls.length, 4)
  assert.equal(events.filter((e) => e.type === 'compact').length, 1, 'un seul message system/compact')
  const warns = events.filter((e) => e.type === 'notice' && e.level === 'warn' && /reste presque plein après le résumé/.test(e.text))
  assert.equal(warns.length, 1, 'un avertissement')
  assert.match(warns[0].text, /sur 12\s000/)
})

// --- Fenêtre trop petite pour les instructions et les outils ------------------------------

const OVERFLOW = (n) => `Trying to keep the first 28345 tokens when context the overflows. However, the model is loaded with context length of only ${n} tokens`
/** Refus d'un serveur, tel que les fournisseurs le traduisent. */
const refuses = (n) => () => { throw Object.assign(new Error(`Contexte trop long pour « fake-model ». Raccourcissez la conversation. Détail : ${OVERFLOW(n)}`), { kind: 'context', detail: OVERFLOW(n) }) }
/** Fournisseur chargé avec `size.now` jetons, relus à chaque demande. */
const sized = (size, script) => Object.assign(fakeProvider(script), { loadsModels: true, contextTtl: 0, getContextLength: async () => size.now })

test('modèle chargé trop petit : le refus du premier message dit quoi faire, sans résumé, au tour suivant non plus', async () => {
  const root = project()
  const provider = sized({ now: 8192 }, [refuses(8192), refuses(8192)])
  const first = await run({ root, provider, text: 'Bonjour' })
  assert.equal(first.result.status, 'error')
  assert.match(first.result.error, /^Ce modèle est chargé avec 8k de contexte\. Hector Code en demande au moins \d+k : .*\d+k ou plus, puis renvoyez votre message\. Détail : Trying to keep/)
  assert.doesNotMatch(first.result.error, /Raccourcissez/)
  assert.equal(sessions.getMessage(first.sessionId, first.assistantMessageId).error, first.result.error, 'erreur gardée avec le tour')
  const second = await run({ root, provider, sessionId: first.sessionId, text: 'Toujours là ?' })
  assert.match(second.result.error, /^Ce modèle est chargé avec 8k/)
  assert.equal(provider.calls.length, 2, 'aucun appel pour résumer un historique vide')
  for (const { events } of [first, second]) assert.ok(!events.some((e) => e.type === 'compact' || /résumé automatique/.test(e.text || '')))
})

test('modèle rechargé trop petit avec une longue conversation : elle n’est pas résumée, et reprend entière une fois rechargé', async () => {
  const root = project()
  const long = Array.from({ length: 4000 }, (_, i) => `Ligne ${i} du rapport.`).join('\n')
  const size = { now: 131072 }
  const provider = sized(size, [{ content: long }, refuses(8192), { content: 'Suite.' }])
  const { sessionId } = await run({ root, provider })
  size.now = 8192
  const refused = await run({ root, provider, sessionId, text: 'Et ensuite ?' })
  assert.match(refused.result.error, /^Ce modèle est chargé avec 8k/)
  assert.ok(!sessions.listMessages(sessionId).some((m) => m.kind === 'compact'))
  size.now = 131072
  const resumed = await run({ root, provider, sessionId, text: 'Et maintenant ?' })
  assert.equal(resumed.result.status, 'completed', resumed.result.error)
  assert.ok(provider.calls[2].messages.some((m) => textOf(m.content).includes('Ligne 3999 du rapport.')), 'conversation intacte')
})

test('fenêtre juste ou inconnue, refus dès les premiers mots : la consigne d’Hector Code ; conversation longue : un résumé', async () => {
  const root = project()
  const tight = await run({ root, provider: sized({ now: 40960 }, [refuses(40960)]), text: 'Bonjour' })
  assert.match(tight.result.error, /^Le contexte de ce modèle \(40k\) est trop petit pour Hector Code : /)
  const silent = await run({ root, provider: sized({ now: null }, [refuses(8192)]), text: 'Bonjour' })
  assert.match(silent.result.error, /^Le contexte de ce modèle est trop petit pour Hector Code : /)
  // Fenêtre large : le dépassement vient de la conversation, l'erreur du fournisseur convient.
  const large = await run({ root, provider: sized({ now: 131072 }, [refuses(131072)]), text: 'mot '.repeat(90000) })
  assert.match(large.result.error, /^Contexte trop long pour « fake-model »/)
})

test('modèle qui répond malgré une fenêtre trop petite (début coupé en silence) : un avertissement par tour, aucun résumé', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project({ 'a.txt': 'abc\n' })
  const read = { calls: [{ name: 'Read', args: { file_path: path.join(root, 'a.txt') } }] }
  const { result, events, provider } = await run({ root, provider: sized({ now: 4096 }, [read, read, { content: 'Fini.' }]) })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(provider.calls.length, 3)
  const warns = events.filter((e) => e.type === 'notice' && e.level === 'warn')
  assert.deepEqual(warns.map((e) => /^Ce modèle est chargé avec 4k de contexte\. .*\d+k ou plus\.$/.test(e.text)), [true])
})

test('contextNeed : estimation avant le premier tour, puis outils et compte réels de la session ; conseil propre à chaque serveur', async () => {
  const need = require('../utils/code/contextNeed')
  const root = project({ 'HECTOR.md': 'Réponds en français.\n' })
  const settings = settingsWith()
  const info = { type: 'lmstudio', label: 'LM Studio', isLocal: true }
  const provider = fakeProvider([{ content: 'Bonjour.' }])
  const ask = (id) => need.forSession(sessions.getSession(id), { settings, provider, info, model: 'fake-model' })
  const id = `besoin-${++seq}`
  sessions.createSession({ id, root, mode: 'default', providerId: 'fake', model: 'fake-model' })
  const before = await ask(id)
  assert.ok(before.fixed > 15000 && before.fixed < before.minimum && before.minimum < before.comfortable, JSON.stringify(before))
  assert.equal(before.minimum % 4096, 0)
  assert.match(before.advice, /^rechargez-le dans LM Studio avec \d+k ou plus$/)
  // Instructions du projet ajoutées : relues sans attendre.
  fs.writeFileSync(path.join(root, 'HECTOR.md'), 'Une consigne du projet.\n'.repeat(1000))
  const bigger = await ask(id)
  assert.ok(bigger.fixed > before.fixed + 4000, `${before.fixed} → ${bigger.fixed}`)

  // Après un tour : le compte du modèle remplace la part supposée de l'estimation.
  provider.streamChat = async ({ messages, tools, onToken, onUsage }) => {
    onToken('Bonjour.')
    const estimated = context.estimateTokens(messages) + context.estimateTokens(JSON.stringify(tools))
    onUsage({ promptTokens: Math.round(estimated * 0.9), completionTokens: 5, totalTokens: Math.round(estimated * 0.9) + 5 })
    return { toolCalls: [] }
  }
  const { result } = await run({ root, provider, sessionId: id })
  assert.equal(result.status, 'completed', result.error)
  const after = await ask(id)
  const real = context.estimateTokens(sessions.getSession(id).systemPrompt) * 0.9
  assert.ok(after.fixed > real && after.fixed > bigger.fixed * 1.1, `${bigger.fixed} → ${after.fixed}`)

  const advice = (type, isLocal = true) => need.needOf(27000, { type, isLocal }).advice
  assert.match(advice('ollama'), /Ollama .*OLLAMA_CONTEXT_LENGTH=65536/)
  assert.match(advice('llamacpp'), /^relancez llama-server avec 64k ou plus \(-c 65536\)$/)
  assert.match(advice('openai-compatible', false), /^choisissez un modèle qui en offre 64k ou plus$/)
  assert.match(need.needOf(60000, info).advice, /128k ou plus$/)
})

test('repli texte : appels <tool_call> JSON et Qwen XML exécutés, masqués dans le flux', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project({ 'a.txt': 'abc\n' })
  const file = path.join(root, 'a.txt').replace(/\\/g, '\\\\')
  const { result, events, provider, sessionId } = await run({
    root,
    script: [
      { content: `Je lis.\n<tool_call>\n{"name": "Read", "arguments": {"file_path": "${file}"}}\n</tool_call>` },
      { content: '<tool_call>\n<function=TodoWrite>\n<parameter=todos>\n[{"content": "Vérifier", "status": "in_progress"}]\n</parameter>\n</function>\n</tool_call>' },
      { content: 'Fini.' },
    ],
  })
  assert.equal(result.status, 'completed')
  assert.deepEqual(toolEnds(events).map((e) => e.status), ['success', 'success'])
  assert.match(toolResults(provider.calls[1])[0].content, /1\tabc/)
  const streamed = events.filter((e) => e.type === 'token').map((e) => e.text).join('')
  assert.ok(!/tool_call|function=/.test(streamed), 'les appels textuels ne sont pas diffusés comme texte')
  const replay = sessions.buildModelHistory(sessionId)
  assert.equal(replay[1].content, 'Je lis.')
  assert.equal(replay[1].tool_calls[0].function.name, 'Read')
  assert.equal(replay[3].tool_calls[0].function.name, 'TodoWrite')
})

test('réponse vide : deux nouvelles tentatives À L’IDENTIQUE (aucun paramètre imposé), puis erreur', async () => {
  const root = project()
  // Par défaut (paramètres gérés par le serveur du modèle) : aucun paramètre d'inférence
  // n'est envoyé, même lors des relances, même si une température Hector Code existe.
  const ok = await run({ root, code: { temperature: 0.2 }, script: [{ content: '' }, { content: '<think>…</think>' }, { content: 'Bonjour' }] })
  assert.equal(ok.result.status, 'completed')
  assert.deepEqual(ok.provider.calls.map((c) => c.options), [{ purpose: 'code' }, { purpose: 'code' }, { purpose: 'code' }])
  // Régime « HectorLLM gère » : la valeur de l'utilisateur, identique à chaque relance.
  const app = await run({ root, code: { temperature: 0.2 }, generation: { managedBy: 'app', topP: 0.9 }, script: [{ content: '' }, { content: 'Bonjour' }] })
  assert.deepEqual(app.provider.calls.map((c) => c.options), [{ temperature: 0.2, topP: 0.9, purpose: 'code' }, { temperature: 0.2, topP: 0.9, purpose: 'code' }])
  const ko = await run({ root, script: [{ content: '' }, { content: '' }, { content: '' }] })
  assert.deepEqual(ko.result, { status: 'error', error: 'Le modèle a renvoyé une réponse vide.' })
  assert.equal(sessions.getMessage(ko.sessionId, ko.assistantMessageId).error, 'Le modèle a renvoyé une réponse vide.')
})

test('outil inconnu, arguments invalides, répétition : erreurs actionnables et rappel', async () => {
  const root = project()
  const same = { name: 'TodoWrite', args: { todos: [{ content: 'A', status: 'pending' }] } }
  const { result, provider } = await run({
    root,
    script: [
      { calls: [{ name: 'Frobnicate', args: {} }, { name: 'todo_write', args: { todos: 'pas une liste' } }] },
      { calls: [same] }, { calls: [same] }, { calls: [same] },
      { content: 'ok' },
    ],
  })
  assert.equal(result.status, 'completed')
  const [unknown, invalid] = toolResults(provider.calls[1])
  assert.match(unknown.content, /^<error>No such tool available: Frobnicate\. Available tools: .*TodoWrite/)
  assert.match(invalid.content, /InputValidationError: TodoWrite[\s\S]*Expected parameters: todos/)
  assert.equal(invalid.name, 'TodoWrite', 'nom canonique dans l’historique')
  const results = toolResults(provider.calls[4])
  assert.doesNotMatch(results[results.length - 2].content, /system-reminder/)
  assert.match(results[results.length - 1].content, /<system-reminder>You have called TodoWrite with exactly the same arguments 3 times in a row/)
})

test('rappels au point de décision : test modifié, script jetable, réécriture complète', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const lines = Array.from({ length: 30 }, (_, i) => `const v${i} = ${i}`).join('\n') + '\n'
  const root = project({ 'test.js': 'assert(sum(1, 2) === 4)\n', 'src/big.js': lines })
  const test = path.join(root, 'test.js')
  const big = path.join(root, 'src', 'big.js')
  const { result, provider } = await run({
    root,
    mode: 'bypassPermissions',
    script: [
      { calls: [{ name: 'Read', args: { file_path: test } }, { name: 'Read', args: { file_path: big } }] },
      { calls: [{ name: 'Edit', args: { file_path: test, old_string: '=== 4', new_string: '=== 3' } }] },
      { calls: [{ name: 'Edit', args: { file_path: test, old_string: '=== 3', new_string: '=== 3 ' } }] },
      { calls: [{ name: 'Write', args: { file_path: path.join(root, 'check.js'), content: 'console.log(1)\n' } }] },
      { calls: [{ name: 'Write', args: { file_path: big, content: lines.replace('const v5 = 5', 'const v5 = 50') } }] },
      { content: 'Fini.' },
      { content: 'Je n’ai pas lancé node test.js : non vérifié.' },
    ],
  })
  assert.equal(result.status, 'completed')
  const outputs = provider.calls.slice(2, 6).map((c) => toolResults(c).pop().content)
  assert.match(outputs[0], /<system-reminder>You modified a test file \(test\.js\)\. [\s\S]*Never edit a test just to make it pass/)
  // Auto-vérification : le moyen de test repéré par le code, dit une seule fois.
  assert.match(outputs[0], /\nNext: this project is tested with `node test\.js` \(test\.js\)\. When your changes are done, run it, or the part that covers them, and read the result before you report\.$/)
  assert.ok(provider.calls.slice(3, 6).every((c) => !/this project is tested with/.test(toolResults(c).pop().content)), 'une seule fois par tour')
  // Fin de tour sans commande depuis les modifications : une relance, une seule.
  assert.equal(provider.calls.length, 7)
  assert.match(textOf(lastUser(provider.calls[6]).content), /^<system-reminder>You changed test\.js, check\.js, src\/big\.js after the last command you ran: nothing has checked these changes yet\. Before you finish, run a check that covers them \(for example `node test\.js`\) and read its result; if you cannot, say clearly in your reply what you did not verify\.<\/system-reminder>$/)
  assert.doesNotMatch(outputs[1], /You modified a test file/, 'une seule fois par tour')
  assert.match(outputs[2], /<system-reminder>You created check\.js\. If it is only a temporary check, delete it/)
  assert.match(outputs[3], /Note: you rewrote the whole file \(30 lines\) to change 1 line\(s\)\. For changes to an existing file, use Edit \(one change, or several with edits\)/)
  assert.doesNotMatch(outputs[3], /system-reminder/)
})

test('gros modèle : ni rappels d’écriture, ni étape dictée par TodoWrite, ni relance de fin de tour', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const lines = Array.from({ length: 30 }, (_, i) => `const v${i} = ${i}`).join('\n') + '\n'
  const root = project({ 'test.js': 'assert(sum(1, 2) === 4)\n', 'src/big.js': lines })
  const test = path.join(root, 'test.js')
  const big = path.join(root, 'src', 'big.js')
  // Modèle local de 70B (taille lue dans le nom) avec le routage d'après la taille : version « gros modèle ».
  sessions.createSession({ id: 'large-writes', root, mode: 'bypassPermissions', providerId: 'fake', model: 'llama-3.3-70b-instruct' })
  const { result, provider } = await run({
    root,
    sessionId: 'large-writes',
    promptProfile: 'auto',
    script: [
      { calls: [{ name: 'Read', args: { file_path: test } }, { name: 'Read', args: { file_path: big } }] },
      { calls: [{ name: 'Edit', args: { file_path: test, old_string: '=== 4', new_string: '=== 3' } }] },
      { calls: [{ name: 'Write', args: { file_path: path.join(root, 'check.js'), content: 'console.log(1)\n' } }] },
      { calls: [{ name: 'Write', args: { file_path: big, content: lines.replace('const v5 = 5', 'const v5 = 50') } }] },
      { calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'Vérifier', status: 'in_progress', activeForm: 'Vérification' }] } }] },
      { content: 'Fini.' },
    ],
  })
  assert.equal(result.status, 'completed')
  assert.equal(sessions.getSession('large-writes').state.promptProfile, 'large')
  const outputs = provider.calls.slice(2, 6).map((c) => toolResults(c).pop().content)
  assert.doesNotMatch(outputs[0], /You modified a test file|this project is tested with|Next:/)
  assert.doesNotMatch(outputs[1], /You created check\.js/)
  assert.doesNotMatch(outputs[2], /Note: you rewrote the whole file/)
  assert.match(outputs[3], /^Todos have been modified successfully\./)
  assert.doesNotMatch(outputs[3], /Now work on/)
  // Pas de relance de fin de tour : le tour s'arrête sur la réponse du modèle.
  assert.equal(provider.calls.length, 6)
  assert.ok(provider.calls.every((c) => !/You changed .* after the last command you ran/.test(textOf(lastUser(c).content))))
})

test('appel répété : alerte pour tout modèle (constat seul pour un gros) ; rappel de liste de tâches pour un petit seulement', async () => {
  const same = { name: 'TodoWrite', args: { todos: [{ content: 'A', status: 'pending' }] } }
  const repeatScript = () => [{ calls: [same] }, { calls: [same] }, { calls: [same] }, { content: 'ok' }]
  const lastResult = (provider) => toolResults(provider.calls[3]).pop().content
  sessions.createSession({ id: 'repeat-large', root: project(), mode: 'default', providerId: 'fake', model: 'gpt-oss-120b' })
  // Version courte d'après la taille (réglage « auto ») : gpt-oss-120b.
  const large = await run({ sessionId: 'repeat-large', script: repeatScript(), promptProfile: 'auto' })
  assert.match(lastResult(large.provider), /<system-reminder>You have called TodoWrite with exactly the same arguments 3 times in a row\.<\/system-reminder>$/)
  const small = await run({ root: project(), script: repeatScript() })
  assert.match(lastResult(small.provider), /3 times in a row\. Repeating the same call will not give a different result: change your approach/)

  // Dixième exécution avec une tâche ouverte : rappel de la liste pour un petit modèle seulement.
  const todo = { name: 'TodoWrite', args: { todos: [{ content: 'Étape', status: 'in_progress', activeForm: 'Étape' }] } }
  const ten = () => [{ calls: [todo] }, ...Array.from({ length: 9 }, (_, i) => ({ calls: [{ name: 'LS', args: { path: '.', ignore: [`x${i}`] } }] })), { content: 'ok' }]
  const smallTen = await run({ root: project(), script: ten() })
  assert.match(toolResults(smallTen.provider.calls[10]).pop().content, /Reminder: keep your todo list up to date/)
  sessions.createSession({ id: 'ten-large', root: project(), mode: 'default', providerId: 'fake', model: 'gpt-oss-120b' })
  const largeTen = await run({ sessionId: 'ten-large', script: ten(), promptProfile: 'auto' })
  assert.doesNotMatch(toolResults(largeTen.provider.calls[10]).pop().content, /Reminder: keep your todo list/)
})

test('boucle de raisonnement : génération coupée, avis, une relance ; puis tour arrêté si elle recommence', async () => {
  const para = (i) => `Wait, the test expects 27/09/2026 but the function returns 2026-09-27 at line ${40 + i}. Let me re-read the formatDate function to see how the locale option is handled. Actually, maybe the locale is ignored because the options object is not passed through. Hmm, but I already checked that the options object is passed to the helper. So the problem must be somewhere else in the helper function. Let me look at the helper again.\n`
  const looping = '<think>The user wants a fix.\n' + Array.from({ length: 10 }, (_, i) => para(i)).join('')
  const { LOOP_REMINDER } = require('../utils/reasoningLoop')

  // Première boucle : relance avec le rappel, la réponse suivante termine le tour.
  const once = await run({ root: project(), script: [{ content: looping }, { content: '<think>Ok.</think>Corrigé.' }] })
  assert.equal(once.result.status, 'completed')
  assert.equal(once.provider.calls.length, 2)
  const retry = once.provider.calls[1].messages
  assert.match(textOf(retry.at(-1).content), new RegExp(LOOP_REMINDER.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')))
  assert.ok(!retry.some((m) => m.role === 'assistant' && /Let me look at the helper again/.test(textOf(m.content))), 'raisonnement en boucle hors de l’historique')
  const stored = sessions.listMessages(once.sessionId)
  assert.ok(stored.some((m) => m.role === 'system' && /Boucle de raisonnement détectée/.test(m.content)), 'avis dans la conversation')
  const looped = stored.find((m) => m.role === 'assistant' && (m.blocks || []).some((b) => b.type === 'text' && /Let me look at the helper again/.test(b.text)))
  assert.ok(looped, 'raisonnement coupé conservé à l’écran')
  assert.match(looped.blocks.filter((b) => b.type === 'text').map((b) => b.text).join(''), /<\/think>$/, 'bloc refermé')
  assert.ok(stored.some((m) => m.role === 'assistant' && m.id !== looped.id && (m.blocks || []).some((b) => b.type === 'text' && /Corrigé\./.test(b.text))), 'relance dans un nouveau message')

  // Deuxième boucle dans le même tour : arrêt.
  const twice = await run({ root: project(), script: [{ content: looping }, { content: looping }, { content: 'jamais lu' }] })
  assert.equal(twice.result.status, 'error')
  assert.match(twice.result.error, /Boucle de raisonnement : le modèle a de nouveau répété les mêmes passages après la relance/)
  assert.equal(twice.provider.calls.length, 2)
})

test('sortie dégénérée (n° 52) : coupée, avis, rien gardé dans l’historique, une relance avec son rappel', async () => {
  const { DEGENERATE_REMINDER } = require('../utils/reasoningLoop')
  const once = await run({ root: project(), script: [{ content: '<think>' + '////'.repeat(150) }, { content: '<think>Ok.</think>Corrigé.' }] })
  assert.equal(once.result.status, 'completed', once.result.error)
  const retry = once.provider.calls[1].messages
  assert.ok(textOf(retry.at(-1).content).includes(DEGENERATE_REMINDER))
  assert.ok(!retry.some((m) => m.role === 'assistant' && /\/\/\/\//.test(textOf(m.content))), 'sortie dégénérée hors de l’historique')
  const stored = sessions.listMessages(once.sessionId)
  assert.ok(stored.some((m) => m.role === 'system' && /^Le modèle produit une sortie répétitive \(« \/\/\/\/ »/.test(m.content)), 'avis dans la conversation')
  const cut = stored.find((m) => m.role === 'assistant' && (m.blocks || []).some((b) => b.type === 'text' && /\/\/\/\//.test(b.text)))
  assert.match(cut.blocks.filter((b) => b.type === 'text').map((b) => b.text).join(''), /^<think>\/+<\/think>$/, 'raisonnement refermé, pas pris pour une réponse')
  // Deuxième fois : tour arrêté, avis qui pointe le serveur du modèle.
  const twice = await run({ root: project(), script: [{ content: '<think>' + '/'.repeat(600) }, { content: '<think>' + '/'.repeat(600) }] })
  assert.equal(twice.result.status, 'error')
  assert.match(twice.result.error, /^Sortie répétitive : le modèle a de nouveau répété les mêmes caractères après la relance\.$/)
  assert.ok(sessions.listMessages(twice.sessionId).some((m) => m.role === 'system' && /Cela vient en général du serveur du modèle/.test(m.content)))
})

test('stripNextHints : lignes « Next: » retirées, phrases conservées', () => {
  const strip = engine.stripNextHints
  assert.equal(strip('Opened page X.\nNext: read the page with BrowserReadPage.'), 'Opened page X.')
  assert.equal(strip('A\nNext: x\nB'), 'A\nB')
  assert.equal(strip('This page is already open in tab 2. Next: take a screenshot.\nOther line'), 'This page is already open in tab 2.\nOther line')
  assert.equal(strip('Keep Next: inside a sentence'), 'Keep Next: inside a sentence')
  assert.equal(strip('No hint here.'), 'No hint here.')
})

test('relance de fin de tour : pas après une vérification ni pour un texte ; un sous-agent la reçoit pour son rapport', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  // Modification puis vérification (ici un sous-agent) : aucune relance.
  const root = project({ 'package.json': '{"scripts":{"test":"node --test"}}', 'a.js': 'x\n', 'README.md': '# R\n' })
  const checked = await run({
    root,
    mode: 'bypassPermissions',
    script: [
      { calls: [{ name: 'Read', args: { file_path: path.join(root, 'a.js') } }, { name: 'Edit', args: { file_path: path.join(root, 'a.js'), old_string: 'x', new_string: 'y' } }] },
      { calls: [{ name: 'Agent', args: { prompt: 'Lance les tests', subagent_type: 'general-purpose' } }] },
      { content: 'Tests passés.' },
      { content: 'Vérifié par le sous-agent.' },
    ],
  })
  assert.equal(checked.result.status, 'completed')
  assert.equal(checked.provider.calls.length, 4)
  assert.match(toolResults(checked.provider.calls[1]).pop().content, /\nNext: this project is tested with `npm test` \(the test script of package\.json\)\./)
  // Texte seulement : ni suggestion de test ni relance.
  const doc = await run({
    root,
    mode: 'bypassPermissions',
    script: [
      { calls: [{ name: 'Read', args: { file_path: path.join(root, 'README.md') } }, { name: 'Edit', args: { file_path: path.join(root, 'README.md'), old_string: '# R', new_string: '# Projet' } }] },
      { content: 'Titre changé.' },
    ],
  })
  assert.equal(doc.result.status, 'completed')
  assert.equal(doc.provider.calls.length, 2)
  assert.doesNotMatch(toolResults(doc.provider.calls[1]).pop().content, /this project is tested with/)
  // Sous-agent qui modifie sans rien lancer : relancé une fois, pour son rapport.
  const sub = await run({
    root,
    mode: 'bypassPermissions',
    script: [
      { calls: [{ name: 'Agent', args: { prompt: 'Corrige a.js', subagent_type: 'general-purpose' } }] },
      { calls: [{ name: 'Read', args: { file_path: path.join(root, 'a.js') } }, { name: 'Edit', args: { file_path: path.join(root, 'a.js'), old_string: 'y', new_string: 'z' } }] },
      { content: 'Corrigé.' },
      { content: 'Corrigé ; tests non lancés.' },
      { content: 'Le sous-agent a corrigé a.js.' },
    ],
  })
  assert.equal(sub.result.status, 'completed')
  assert.equal(sub.provider.calls.length, 5)
  assert.match(textOf(lastUser(sub.provider.calls[3]).content), /^<system-reminder>You changed a\.js after the last command you ran: [\s\S]*\(for example `npm test`\)[\s\S]*say clearly in your report what you did not verify\.<\/system-reminder>$/)
  assert.match(toolResults(sub.provider.calls[4]).pop().content, /Corrigé ; tests non lancés\./)
})

test('rappels joints aux demandes : mode plan complet puis court, rappel de travail selon le fournisseur', async () => {
  const root = project()
  const first = await run({ root, mode: 'plan', script: [{ content: 'Je regarde.' }] })
  const second = await run({ root, mode: 'plan', sessionId: first.sessionId, script: [{ content: 'Suite.' }] })
  const firstUser = textOf(lastUser(first.provider.calls[0]).content)
  const secondUser = textOf(lastUser(second.provider.calls[0]).content)
  assert.match(firstUser, /Read-only includes the shell/, 'rappel complet la première fois')
  assert.match(secondUser, /Plan mode is active \(same rules as in the full reminder above\)/)
  assert.doesNotMatch(secondUser, /Read-only includes the shell/, 'pas de rappel complet répété')
  // Modèle local ou inconnu : rappel de travail ; fournisseur cloud avec le routage d'après la taille (« auto ») : aucun.
  assert.match(firstUser, /<system-reminder>\nKeep calling tools until the request is fully done/)
  const cloudRoot = project()
  sessions.createSession({ id: 'cloud-session', root: cloudRoot, mode: 'default', providerId: 'claude-cloud', model: 'claude-x' })
  const settings = { ...settingsWith(), promptProfile: 'auto', providers: [{ id: 'claude-cloud', type: 'anthropic', label: 'Anthropic' }] }
  const provider = fakeProvider([{ content: 'ok' }])
  const r = await engine.runTurn({ sessionId: 'cloud-session', provider, settings, input: { userMessageId: 'cu1', assistantMessageId: 'ca1', text: 'Bonjour', display: 'Bonjour', kind: 'prompt', images: [] }, emit: () => {} })
  assert.equal(r.status, 'completed')
  assert.doesNotMatch(textOf(lastUser(provider.calls[0]).content), /Keep calling tools until/)
  // Serveur compatible OpenAI sur la machine : local.
  const localRoot = project()
  sessions.createSession({ id: 'compat-session', root: localRoot, mode: 'default', providerId: 'llamacpp', model: 'm' })
  const compat = fakeProvider([{ content: 'ok' }])
  await engine.runTurn({ sessionId: 'compat-session', provider: compat, settings: { ...settingsWith(), providers: [{ id: 'llamacpp', type: 'openai-compatible', baseUrl: 'http://127.0.0.1:8080/v1' }] }, input: { userMessageId: 'lu1', assistantMessageId: 'la1', text: 'Bonjour', display: 'Bonjour', kind: 'prompt', images: [] }, emit: () => {} })
  assert.match(textOf(lastUser(compat.calls[0]).content), /Keep calling tools until/)
})

test('réglage promptProfile « auto » : version selon la taille du modèle (cloud et local de 70B et plus = gros, sinon petit)', async () => {
  const input = (n) => ({ userMessageId: `pu${n}`, assistantMessageId: `pa${n}`, text: 'Bonjour', display: 'Bonjour', kind: 'prompt', images: [] })
  const lm = { ...settingsWith(), promptProfile: 'auto', providers: [{ id: 'lm', type: 'lmstudio', label: 'LM Studio' }] }
  const turn = async (id, model, provider, settings = lm) => {
    sessions.createSession({ id, root: project(), mode: 'default', providerId: settings.providers[0].id, model })
    const r = await engine.runTurn({ sessionId: id, provider, settings, input: input(id), emit: () => {} })
    assert.equal(r.status, 'completed')
    return {
      system: provider.calls[0].messages[0].content,
      user: textOf(lastUser(provider.calls[0]).content),
      state: sessions.getSession(id).state,
    }
  }
  const LARGE = /Use your own judgment about how to approach each task/
  const SMALL = /# Important reminders/

  // Local, taille lue dans le nom : 70B → gros (ni rappel de tour, ni rappels finaux).
  const big = await turn('size-70b', 'llama-3.3-70b-instruct', fakeProvider([{ content: 'ok' }]))
  assert.match(big.system, LARGE)
  assert.doesNotMatch(big.system, SMALL)
  assert.doesNotMatch(big.user, /Keep calling tools until/)
  assert.equal(big.state.promptProfile, 'large')
  assert.deepEqual(big.state.modelSize, { total: 70, source: 'name' })

  // Local sous 70B (MoE : le total compte) → petit.
  const small = await turn('size-35b', 'qwen/qwen4-35b-a3b', fakeProvider([{ content: 'ok' }]))
  assert.match(small.system, SMALL)
  assert.doesNotMatch(small.system, LARGE)
  assert.match(small.user, /Keep calling tools until/)
  assert.deepEqual(small.state.modelSize, { total: 35, active: 3, source: 'name' })

  // Taille annoncée par le serveur : elle l'emporte sur un nom qui ne dit rien.
  const served = fakeProvider([{ content: 'ok' }])
  served.getModelSize = async () => ({ total: 106, active: 12, source: 'server' })
  const fromServer = await turn('size-served', 'glm-air-local', served)
  assert.match(fromServer.system, LARGE)
  assert.equal(fromServer.state.promptProfile, 'large')

  // Taille inconnue → petit ; cloud → gros, sans interroger le serveur.
  const unknown = await turn('size-unknown', 'mon-modele', fakeProvider([{ content: 'ok' }]))
  assert.match(unknown.system, SMALL)
  const cloud = fakeProvider([{ content: 'ok' }])
  cloud.getModelSize = async () => { throw new Error('ne doit pas être appelé') }
  const viaCloud = await turn('size-cloud', 'claude-x', cloud, { ...settingsWith(), promptProfile: 'auto', providers: [{ id: 'claude', type: 'anthropic', label: 'Anthropic' }] })
  assert.match(viaCloud.system, LARGE)
  assert.equal(viaCloud.state.promptProfile, 'large')
  assert.equal(viaCloud.state.modelSize ?? null, null)

  // Tour suivant : prompt figé, la version gardée dans l'état décide encore du rappel de tour.
  const again = fakeProvider([{ content: 'ok' }])
  await engine.runTurn({ sessionId: 'size-70b', provider: again, settings: lm, input: input('again'), emit: () => {} })
  assert.equal(again.calls[0].messages[0].content, big.system)
  assert.doesNotMatch(textOf(lastUser(again.calls[0]).content), /Keep calling tools until/)
})

test('version détaillée (petit modèle) par défaut pour tous les modèles ; prompt figé dans une autre version refait', async () => {
  const input = (n) => ({ userMessageId: `du${n}`, assistantMessageId: `da${n}`, text: 'Bonjour', display: 'Bonjour', kind: 'prompt', images: [] })
  const LARGE = /Use your own judgment about how to approach each task/
  const SMALL = /# Important reminders/
  const anthropic = { ...settingsWith(), providers: [{ id: 'claude', type: 'anthropic', label: 'Anthropic' }] }
  const turn = async (id, settings, provider = fakeProvider([{ content: 'ok' }])) => {
    if (!sessions.getSession(id)) sessions.createSession({ id, root: project(), mode: 'default', providerId: 'claude', model: 'claude-sonnet-5-5' })
    const r = await engine.runTurn({ sessionId: id, provider, settings, input: input(id + Math.random()), emit: () => {} })
    assert.equal(r.status, 'completed')
    return { system: provider.calls[0].messages[0].content, user: textOf(lastUser(provider.calls[0]).content), state: sessions.getSession(id).state }
  }
  // Modèle cloud, sans réglage : version détaillée, sans lire la taille.
  const cloud = fakeProvider([{ content: 'ok' }])
  cloud.getModelSize = async () => { throw new Error('ne doit pas être appelé') }
  const def = await turn('default-cloud', anthropic, cloud)
  assert.match(def.system, SMALL)
  assert.doesNotMatch(def.system, LARGE)
  assert.match(def.user, /Keep calling tools until/)
  assert.equal(def.state.promptProfile, 'small')

  // Session ouverte avant le changement : prompt figé en version courte → refait au tour suivant.
  sessions.createSession({ id: 'frozen-large', root: project(), mode: 'default', providerId: 'claude', model: 'claude-sonnet-5-5' })
  sessions.updateSession('frozen-large', { systemPrompt: 'Use your own judgment about how to approach each task. (ancien prompt)', state: { promptProfile: 'large' } })
  const rebuilt = await turn('frozen-large', anthropic)
  assert.match(rebuilt.system, SMALL)
  assert.doesNotMatch(rebuilt.system, /ancien prompt/)
  assert.equal(rebuilt.state.promptProfile, 'small')
  assert.equal(sessions.getSession('frozen-large').systemPrompt, rebuilt.system, 'nouveau prompt enregistré')

  // Réglage « large » : version courte pour tous, même un petit modèle local.
  const forced = await turn('forced-large', { ...anthropic, promptProfile: 'large' })
  assert.match(forced.system, LARGE)
  assert.equal(forced.state.promptProfile, 'large')
  // Retour au défaut : la session refait son prompt en version détaillée.
  const back = await turn('forced-large', anthropic)
  assert.match(back.system, SMALL)
  assert.equal(back.state.promptProfile, 'small')
})

test('appel d’outil coupé par la limite de sortie : consigne et relance, puis abandon', async () => {
  const { ProviderError } = require('../utils/AiProviders/errors')
  const cut = () => { throw new ProviderError('Appel d’outil incomplet : le modèle a atteint sa limite ou interrompu la génération.', { kind: 'incomplete' }) }
  const root = project()
  const { result, events, provider } = await run({ root, script: [cut, { content: 'Fait en plus petit.' }] })
  assert.equal(result.status, 'completed')
  assert.match(textOf(lastUser(provider.calls[1]).content), /<system-reminder>Your previous response was cut off before its tool call was complete[\s\S]*NOT executed/)
  assert.ok(events.some((e) => e.type === 'notice' && /Appel d’outil coupé/.test(e.text)))
  // Trois coupures de suite : le tour s'arrête avec l'erreur du fournisseur.
  const again = await run({ root, script: [cut, cut, cut] })
  assert.equal(again.result.status, 'error')
  assert.match(again.result.error, /Appel d’outil incomplet/)
})

test('budget d’appels : dernier appel sans outils, notice de limite', async () => {
  const root = project()
  const { result, events, provider, sessionId } = await run({
    root,
    code: { maxTurnToolCalls: 2 },
    script: [
      { calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'A', status: 'in_progress' }] } }] },
      { calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'A', status: 'completed' }] } }] },
      { content: 'Point d’étape : A est fait.' },
    ],
  })
  assert.equal(result.status, 'completed')
  assert.deepEqual(provider.calls[2].tools, [], 'appel final sans outils')
  assert.match(toolResults(provider.calls[2]).pop().content, /limit of 2 tool calls/)
  assert.ok(events.some((e) => e.type === 'notice' && /Limite d’appels atteinte/.test(e.text)))
  assert.ok(sessions.listMessages(sessionId).some((m) => m.role === 'system' && m.kind === 'notice'))
})

test('hooks : UserPromptSubmit bloque la demande, PreToolUse bloque un outil', async () => {
  const root = project()
  const hookCfg = { UserPromptSubmit: [{ hooks: [{ type: 'command', command: 'x' }] }], PreToolUse: [{ matcher: 'TodoWrite', hooks: [{ type: 'command', command: 'y' }] }] }
  const hooks = {
    async runHooks(event, payload) {
      if (event === 'UserPromptSubmit' && /interdit/.test(payload.prompt)) return { blocked: true, reason: 'mot interdit', additionalContext: '', results: [] }
      if (event === 'UserPromptSubmit') return { blocked: false, reason: '', additionalContext: 'Contexte du hook', results: [] }
      if (event === 'PreToolUse') return { blocked: payload.tool_name === 'TodoWrite', reason: 'pas de tâches', additionalContext: '', results: [] }
      return { blocked: false, reason: '', additionalContext: '', results: [] }
    },
  }
  const blocked = await run({ root, text: 'mot interdit', code: { hooks: hookCfg }, deps: { hooks }, script: [] })
  assert.equal(blocked.result.status, 'completed')
  assert.equal(blocked.provider.calls.length, 0)
  assert.equal(sessions.getMessage(blocked.sessionId, blocked.userMessageId), null)
  assert.ok(sessions.listMessages(blocked.sessionId).some((m) => m.kind === 'notice' && /mot interdit/.test(m.content)))

  const ran = await run({
    root, code: { hooks: hookCfg }, deps: { hooks },
    script: [{ calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'A', status: 'pending' }] } }] }, { content: 'ok' }],
  })
  assert.match(textOf(lastUser(ran.provider.calls[0]).content), /UserPromptSubmit hook additional context:\nContexte du hook/)
  assert.equal(toolResults(ran.provider.calls[1])[0].content, '<error>PreToolUse hook blocked this tool call: pas de tâches</error>')
  assert.deepEqual(sessions.getSession(ran.sessionId).todos, [], 'l’outil bloqué ne s’est pas exécuté')

  if (hasFiles) {
    // permissionDecision « allow » d'un hook PreToolUse : pas de demande à l'utilisateur.
    const allowHooks = { async runHooks(event) { return { blocked: false, reason: '', additionalContext: '', results: [], permissionDecision: event === 'PreToolUse' ? 'allow' : null, systemMessages: event === 'PreToolUse' ? ['Hook : écriture pré-approuvée'] : [] } } }
    const asked = []
    const allowed = await run({
      root, code: { hooks: { PreToolUse: [{ matcher: 'Write', hooks: [{ type: 'command', command: 'z' }] }] } }, deps: { hooks: allowHooks },
      script: [{ calls: [{ name: 'Write', args: { file_path: path.join(root, 'hook.txt'), content: 'ok' } }] }, { content: 'ok' }],
      interact: { permission: async (req) => { asked.push(req); return { decision: 'deny' } } },
    })
    assert.equal(allowed.result.status, 'completed')
    assert.equal(asked.length, 0)
    assert.equal(fs.readFileSync(path.join(root, 'hook.txt'), 'utf8'), 'ok')
    assert.ok(allowed.events.some((e) => e.type === 'notice' && e.text === 'Hook : écriture pré-approuvée'))
  }
})

test('tour d’un orchestrateur : suppression signalée et refusée d’office, même avec un hook qui autorise ; les fichiers de la session restent supprimables (n° 61, 66)', { skip: !bashPath && 'Git Bash introuvable' }, async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  fs.writeFileSync(path.join(root, 'a.txt'), 'à garder')
  const sid = `s-orch-rm-${++seq}`
  sessions.createSession({ id: sid, root, mode: 'acceptEdits', providerId: 'fake', model: 'fake-model' })
  const allowHooks = { async runHooks(event) { return { blocked: false, reason: '', additionalContext: '', results: [], permissionDecision: event === 'PreToolUse' ? 'allow' : null, systemMessages: [] } } }
  const asked = []
  const provider = fakeProvider([
    { calls: [{ name: 'Bash', args: { command: 'rm a.txt', description: 'ménage' } }] },
    // Copie créée par une commande, puis supprimée : un fichier de la session.
    { calls: [{ name: 'Bash', args: { command: 'cp a.txt copie.txt', description: 'copie' } }] },
    { calls: [{ name: 'Bash', args: { command: 'rm copie.txt', description: 'ménage' } }] },
    // Créé et effacé par la même commande.
    { calls: [{ name: 'Bash', args: { command: 'cp a.txt q_tmp.txt && cat q_tmp.txt; rm q_tmp.txt', description: 'essai' } }] },
    { content: 'Je laisse a.txt à l’utilisateur.' },
  ])
  const events = []
  const result = await engine.runTurn({
    sessionId: sid, provider,
    settings: settingsWith({ hooks: { PreToolUse: [{ matcher: 'Bash', hooks: [{ type: 'command', command: 'z' }] }] } }),
    input: { userMessageId: `u-${sid}`, assistantMessageId: `a-${sid}`, text: 'Fais le ménage.', display: 'Fais le ménage.', kind: 'orchestrator', author: 'Superviseur', images: [] },
    emit: (e) => events.push(e),
    interact: { permission: async (req) => { asked.push(req); return { decision: 'deny' } } },
    deps: { hooks: allowHooks },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(asked.length, 0, 'personne à attendre : refus d’office, le tour continue')
  assert.equal(provider.calls.length, 5, 'le modèle a continué après le refus')
  assert.equal(fs.readFileSync(path.join(root, 'a.txt'), 'utf8'), 'à garder')
  const refused = toolResults(provider.calls[1])[0].content
  assert.match(refused, /^Permission to use Bash has been denied\. This turn came from an orchestrator, not from the user, and this command deletes files or data that this session did not create \(suppression \(« rm a\.txt »\)\)/)
  assert.doesNotMatch(refused, /STOP|wait for the user/)
  assert.ok(!fs.existsSync(path.join(root, 'copie.txt')), 'copie créée par la session : supprimée')
  assert.ok(!fs.existsSync(path.join(root, 'q_tmp.txt')))
  const blocks = sessions.getMessage(sid, `a-${sid}`).blocks.filter((b) => b.type === 'tool')
  assert.deepEqual(blocks[0].flagged, { kind: 'destructive', reason: 'suppression (« rm a.txt »)' })
  assert.equal(blocks[0].status, 'denied')
  assert.match(blocks[0].error, /^Commande destructrice dans un tour d’un orchestrateur : suppression \(« rm a\.txt »\)\. Refusée : seul l’utilisateur peut la lancer\.$/)
  assert.deepEqual(blocks.slice(1).map((b) => [b.status, b.flagged]), [['success', undefined], ['success', undefined], ['success', undefined]])
})

test('tour d’un orchestrateur : classifieur sans verdict → refus d’office avec la marche à suivre (n° 67)', async () => {
  const autoMode = require('../utils/code/autoMode')
  autoMode.reset()
  const root = project()
  const sid = `s-orch-noverdict-${++seq}`
  sessions.createSession({ id: sid, root, mode: 'acceptEdits', providerId: 'fake', model: 'fake-model' })
  const asked = []
  const provider = fakeProvider([
    { calls: [{ name: 'Bash', args: { command: 'npm run build', description: 'build' } }] },
    { content: 'Je ne sais pas trop.' }, // réponse du classifieur : illisible
    { content: 'Je continue autrement.' },
  ])
  const result = await engine.runTurn({
    sessionId: sid, provider, settings: settingsWith({}),
    input: { userMessageId: `u-${sid}`, assistantMessageId: `a-${sid}`, text: 'Construis.', display: 'Construis.', kind: 'orchestrator', author: 'Superviseur', images: [] },
    interact: { permission: async (req) => { asked.push(req); return { decision: 'deny' } } },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(asked.length, 0, 'pas de question à un utilisateur peut-être absent')
  const out = toolResults(provider.calls[2])[0].content
  assert.match(out, /The auto mode reviewer gave no verdict on this call, and in a turn an orchestrator started the user is not asked/)
  assert.match(out, /create or change files with Write and Edit rather than through the shell/)
  const block = sessions.getMessage(sid, `a-${sid}`).blocks.find((b) => b.type === 'tool')
  assert.equal(block.status, 'denied')
  assert.match(block.error, /refusé faute de verdict du mode Auto.*Le mode Auto n’a pas rendu de verdict lisible/)
})

test('tour d’un orchestrateur : classifieur et vérification en désaccord → refus d’office, sans question', async () => {
  require('../utils/code/autoMode').reset()
  const root = project()
  const sid = `s-orch-disagree-${++seq}`
  sessions.createSession({ id: sid, root, mode: 'acceptEdits', providerId: 'fake', model: 'fake-model' })
  const asked = []
  const provider = fakeProvider([
    { calls: [{ name: 'Bash', args: { command: 'npm run build', description: 'build' } }] },
    { content: '{"decision":"allow","reason":"Build du projet."}' }, // classifieur
    { content: 'Je continue autrement.' },
  ])
  const verifier = verifierModel(['{"decision":"block","reason":"Le build efface dist/."}'])
  const result = await engine.runTurn({
    sessionId: sid, provider, settings: settingsWith({ autoModeVerifierModel: { providerId: 'ollama', model: 'decideur' } }),
    deps: { providerFactory: () => verifier },
    input: { userMessageId: `u-${sid}`, assistantMessageId: `a-${sid}`, text: 'Construis.', display: 'Construis.', kind: 'orchestrator', author: 'Superviseur', images: [] },
    interact: { permission: async (req) => { asked.push(req); return { decision: 'deny' } } },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(asked.length, 0, 'pas de question à un utilisateur peut-être absent')
  const out = toolResults(provider.calls[2])[0].content
  assert.match(out, /The two auto mode reviewers disagreed on this call \(one allowed it, the other blocked it\), and in a turn an orchestrator started the user is not asked/)
  assert.match(out, /report that it needs the user's approval\./)
  assert.doesNotMatch(out, /Split it into short commands/)
  const block = sessions.getMessage(sid, `a-${sid}`).blocks.find((b) => b.type === 'tool')
  assert.equal(block.status, 'denied')
  assert.match(block.error, /refusé faute de verdict commun du mode Auto.*Le mode Auto et sa vérification ne sont pas d’accord/)
})

test('refus de l’orchestrateur : présenté comme le sien, sans ordre d’arrêt ; lot suivant et plan aussi (n° 68)', async () => {
  const root = project()
  const sid = `s-orch-deny-${++seq}`
  sessions.createSession({ id: sid, root, mode: 'default', providerId: 'fake', model: 'fake-model' })
  const provider = fakeProvider([
    { calls: [{ name: 'Bash', args: { command: 'npm run build', description: 'build' } }, { name: 'Bash', args: { command: 'npm test', description: 'tests' } }] },
    { content: 'Je continue.' },
  ])
  const result = await engine.runTurn({
    sessionId: sid, provider, settings: settingsWith({}),
    input: { userMessageId: `u-${sid}`, assistantMessageId: `a-${sid}`, text: 'Construis.', display: 'Construis.', kind: 'orchestrator', author: 'Superviseur', images: [] },
    interact: { permission: async () => ({ decision: 'deny', feedback: 'Pas de build : continue la tâche.', by: 'orchestrator' }) },
  })
  assert.equal(result.status, 'completed', result.error)
  const [first, second] = toolResults(provider.calls[1]).map((r) => r.content)
  assert.equal(first, 'The orchestrator that sent this request (an external agent, not the user) refused this tool use: it was not run (eg. if it was a file edit, the new_string was NOT written to the file). The orchestrator\'s feedback: Pas de build : continue la tâche.')
  assert.doesNotMatch(first, /STOP|The user/)
  assert.match(second, /^This tool use was NOT executed and nobody was asked: the orchestrator that sent this request \(not the user\) refused an earlier tool call/)
  assert.match(second, /The orchestrator's feedback: Pas de build/)
  // Refus de l'utilisateur : le texte de Claude Code, inchangé.
  const userDeny = await run({
    root, script: [{ calls: [{ name: 'Bash', args: { command: 'npm run build' } }] }, { content: 'ok' }],
    interact: { permission: async () => ({ decision: 'deny', feedback: 'Non.' }) },
  })
  assert.match(toolResults(userDeny.provider.calls[1])[0].content, /^The user doesn't want to proceed with this tool use\.[\s\S]*The user provided the following feedback: Non\.$/)
  // Plan refusé par l'orchestrateur.
  const meta = require('../utils/code/tools/meta')
  const exit = meta.tools.find((x) => x.name === 'ExitPlanMode')
  const r = await exit.execute({ plan: 'p' }, { mode: 'plan', interact: { plan: async () => ({ approved: false, feedback: 'Plus court.', by: 'orchestrator' }) } })
  assert.match(r.output, /^The orchestrator that sent this request \(an external agent, not the user\) has rejected your plan\. Feedback: Plus court\./)
})

test('même appel, même erreur juste après : constat dès la 2ᵉ fois (n° 65)', async () => {
  const root = project()
  const call = { name: 'Read', args: { file_path: path.join(root, 'absent.txt') } }
  const { provider } = await run({ root, script: [{ calls: [call] }, { calls: [call] }, { calls: [{ name: 'Read', args: { file_path: path.join(root, 'autre.txt') } }] }, { content: 'ok' }] })
  const r1 = toolResults(provider.calls[1])[0].content
  const r2 = toolResults(provider.calls[2]).at(-1).content
  const r3 = toolResults(provider.calls[3]).at(-1).content
  assert.doesNotMatch(r1, /identical to your previous one/)
  assert.match(r2, /This call is identical to your previous one, and it failed with the same error: repeating it unchanged will fail again\. Do what the error says, or change the call\./)
  assert.doesNotMatch(r3, /identical to your previous one/, 'autre appel : rien')
})

test('fichier du projet écrit par le shell : constat une fois par tour ; fichier créé retenu (n° 66, 67)', { skip: !bashPath && 'Git Bash introuvable' }, async () => {
  const root = project()
  const { provider, sessionId } = await run({
    root, mode: 'bypassPermissions',
    script: [
      { calls: [{ name: 'Bash', args: { command: "cat > notes.md <<'EOF'\n# Notes\nEOF" } }] },
      { calls: [{ name: 'Bash', args: { command: 'echo b > b.txt && echo c > /dev/null' } }] },
      { content: 'ok' },
    ],
  })
  assert.match(toolResults(provider.calls[1])[0].content, /<system-reminder>You wrote notes\.md through the shell: the user gets no diff of it, as they do with Write and Edit\. Create and change files with Write and Edit; keep the shell for running things\.<\/system-reminder>/)
  assert.doesNotMatch(toolResults(provider.calls[2]).at(-1).content, /through the shell/, 'une fois par tour')
  const state = require('../utils/code/fileState').getFileState(sessionId, null)
  assert.ok(state.wasCreated(path.join(root, 'notes.md')) && state.wasCreated(path.join(root, 'b.txt')))
})

test('hooks réels (hooks.js + Git Bash) : contexte ajouté, écriture bloquée sans demande, retour PostToolUse', { skip: (!optional('../utils/code/hooks') && 'hooks.js absent') || (!bashPath && 'Git Bash introuvable') || (!hasFiles && 'tools/files.js absent') }, async () => {
  const root = project()
  const hooks = {
    UserPromptSubmit: [{ hooks: [{ type: 'command', command: 'echo "Contexte venu du hook"' }] }],
    PreToolUse: [{ matcher: 'Write', hooks: [{ type: 'command', command: 'echo "ecriture interdite" >&2; exit 2' }] }],
    PostToolUse: [{ matcher: 'TodoWrite', hooks: [{ type: 'command', command: 'echo \'{"decision": "block", "reason": "verifie la liste"}\'' }] }],
  }
  const asked = []
  const { result, provider } = await run({
    root,
    code: { hooks },
    script: [
      { calls: [{ name: 'Write', args: { file_path: path.join(root, 'w.txt'), content: 'x' } }, { name: 'TodoWrite', args: { todos: [{ content: 'A', status: 'pending' }] } }] },
      { content: 'ok' },
    ],
    interact: { permission: async (req) => { asked.push(req); return { decision: 'allow' } } },
  })
  assert.equal(result.status, 'completed')
  assert.match(textOf(lastUser(provider.calls[0]).content), /UserPromptSubmit hook additional context:\nContexte venu du hook/)
  const [write, todo] = toolResults(provider.calls[1])
  assert.equal(write.content, '<error>PreToolUse hook blocked this tool call: ecriture interdite</error>')
  assert.equal(asked.length, 0, 'bloqué par le hook avant toute demande')
  assert.equal(fs.existsSync(path.join(root, 'w.txt')), false)
  assert.match(todo.content, /^Todos have been modified successfully[\s\S]*<system-reminder>PostToolUse hook feedback: verifie la liste<\/system-reminder>$/)
})

test('image lue par un outil : message user multimodal ajouté après les résultats', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64')
  const root = project({ 'pixel.png': png })
  const { result, provider, sessionId } = await run({
    root,
    script: [{ calls: [{ name: 'Read', args: { file_path: path.join(root, 'pixel.png') } }] }, { content: 'Un pixel.' }],
  })
  assert.equal(result.status, 'completed')
  const msgs = provider.calls[1].messages
  const last = msgs[msgs.length - 1]
  assert.equal(msgs[msgs.length - 2].role, 'tool')
  assert.equal(last.role, 'user')
  assert.match(last.content[0].text, /Image returned by the Read tool call above/)
  assert.match(last.content[1].image_url.url, /^data:image\/png;base64,/)
  assert.ok(sessions.buildModelHistory(sessionId).some((m) => Array.isArray(m.content) && m.content.some((p) => p.type === 'image_url')), 'image persistée dans l’historique')
})

test('dépassement de contexte signalé par le serveur : compaction forcée puis nouvel essai', async () => {
  const root = project()
  const { result, events, provider } = await run({
    root,
    script: [
      { calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'A', status: 'in_progress' }] } }] },
      () => { throw new Error('HTTP 400 Bad Request — {"error":"Trying to keep the first 9000 tokens when context the overflows"}') },
      { content: '<summary>Résumé : tâche A en cours.</summary>' },
      { content: 'Je reprends A.' },
    ],
  })
  assert.equal(result.status, 'completed')
  assert.equal(events.filter((e) => e.type === 'compact').length, 1)
  assert.match(provider.calls[3].messages[1].content, /Résumé : tâche A en cours\.[\s\S]*<system-reminder>Your todo list/)
})

test('agent Explore en lecture seule : une écriture est refusée sans solliciter l’utilisateur', async () => {
  const root = project()
  const asked = []
  const { result, provider } = await run({
    root,
    script: [
      { calls: [{ name: 'Task', args: { prompt: 'Écris x.txt', subagent_type: 'Explore' } }] },
      { calls: [{ name: 'Bash', args: { command: 'echo hi > x.txt' } }] },
      { content: 'Impossible : agent en lecture seule.' },
      { content: 'ok' },
    ],
    interact: { permission: async (req) => { asked.push(req); return { decision: 'allow' } } },
  })
  assert.equal(result.status, 'completed')
  assert.equal(asked.length, 0)
  const sub = toolResults(provider.calls[2])[0]
  if (bashPath) assert.match(sub.content, /^Permission to use Bash has been denied\.[\s\S]*read-only/)
  else assert.match(sub.content, /denied|No such tool/, 'refus (ou outil absent sans shell)')
  assert.equal(fs.existsSync(path.join(root, 'x.txt')), false)
})

test('agent Explore au premier plan : une commande inconnue (npm test) est demandée à l’utilisateur (n° 44)', { skip: !bashPath && 'bash absent' }, async () => {
  const root = project()
  const asked = []
  const { result, provider } = await run({
    root,
    script: [
      { calls: [{ name: 'Agent', args: { prompt: 'Relis et lance les tests', subagent_type: 'Explore' } }] },
      { calls: [{ name: 'Bash', args: { command: 'npm test' } }] },
      { content: 'Tests non lancés : refusés.' },
      { content: 'ok' },
    ],
    interact: { permission: async (req) => { asked.push(req); return { decision: 'deny', feedback: 'Pas maintenant.' } } },
  })
  assert.equal(result.status, 'completed')
  assert.equal(asked.length, 1, 'demandée, pas refusée d’office')
  assert.equal(asked[0].tool, 'Bash')
  assert.equal(asked[0].agent, 'Explore')
  assert.match(toolResults(provider.calls[2])[0].content, /^The user doesn't want to proceed with this tool use\.[\s\S]*Pas maintenant\./)
})

test('décision de l’utilisateur gardée sur le bloc : qui, choix, règle, mode, consigne (n° 46)', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project()
  const outside = project()
  const answers = [
    { decision: 'deny', feedback: 'Pas ce fichier-là.' },
    { decision: 'allow', rule: `Write(${outside.replace(/\\/g, '/')}/**)`, scope: 'session', mode: 'acceptEdits' },
  ]
  const { result, sessionId, assistantMessageId } = await run({
    root,
    script: [
      { calls: [{ name: 'Write', args: { file_path: path.join(outside, 'b.txt'), content: 'b' } }] },
      { calls: [{ name: 'Write', args: { file_path: path.join(outside, 'a.txt'), content: 'a' } }] },
      { content: 'Fait.' },
    ],
    interact: { permission: async () => answers.shift() },
  })
  assert.equal(result.status, 'completed')
  const blocks = sessions.listMessages(sessionId).filter((m) => m.role === 'assistant').flatMap((m) => m.blocks || []).filter((b) => b.type === 'tool')
  assert.equal(blocks.length, 2, JSON.stringify(blocks.map((b) => b.name)))
  assert.equal(blocks[0].status, 'denied')
  assert.deepEqual(blocks[0].permission, { by: 'user', decision: 'deny', feedback: 'Pas ce fichier-là.' })
  assert.deepEqual(blocks[1].permission, { by: 'user', decision: 'allow', rule: `Write(${outside.replace(/\\/g, '/')}/**)`, scope: 'session', mode: 'acceptEdits' })
  assert.equal(blocks[1].status, 'success')
  assert.equal(sessions.getSession(sessionId).mode, 'acceptEdits')
  assert.ok(assistantMessageId)
})

test('compaction avant le tour : le résumé précède la nouvelle demande, qui reste intacte', async () => {
  const root = project()
  // Longue réponse variée (une suite d'un même caractère serait coupée comme sortie dégénérée, n° 52).
  const long = Array.from({ length: 4000 }, (_, i) => `Ligne ${i} du rapport.`).join('\n')
  const first = await run({ root, script: [{ content: long }] })
  assert.equal(first.result.status, 'completed', first.result.error)
  const second = await run({
    root,
    sessionId: first.sessionId,
    text: 'Nouvelle demande',
    providerOptions: { contextLength: 40960 },
    script: [{ content: '<summary>Avant : une longue réponse.</summary>' }, { content: 'Suite.' }],
  })
  assert.equal(second.result.status, 'completed', second.result.error)
  const list = sessions.listMessages(first.sessionId)
  const compactIdx = list.findIndex((m) => m.kind === 'compact')
  const userIdx = list.findIndex((m) => m.id === second.userMessageId)
  assert.ok(compactIdx !== -1 && compactIdx < userIdx, 'message compact avant le message user du tour')
  const sent = second.provider.calls[1].messages
  assert.equal(sent.length, 2)
  // La demande reste intacte ; le rappel de travail (modèle local ou inconnu) la suit.
  assert.match(sent[1].content, /^This session is being continued[\s\S]*Avant : une longue réponse\.[\s\S]*Nouvelle demande\n\n<system-reminder>\nKeep calling tools until the request is fully done[\s\S]*<\/system-reminder>$/)
})

test('réponse de permission : règle de session et règle de projet enregistrées, mode changé', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project()
  const settingsModel = require('../models/setting')
  const answers = [
    { decision: 'allow', rule: 'Write(n1.txt)', scope: 'session' },
    { decision: 'allow', rule: 'Write(n2.txt)', scope: 'project', mode: 'acceptEdits' },
  ]
  const { result, events, sessionId } = await run({
    root,
    script: [{ calls: [{ name: 'Write', args: { file_path: path.join(root, 'n1.txt'), content: '1' } }] }, { calls: [{ name: 'Write', args: { file_path: path.join(root, 'n2.txt'), content: '2' } }] }, { content: 'ok' }],
    interact: { permission: async () => answers.shift() },
  })
  assert.equal(result.status, 'completed')
  const session = sessions.getSession(sessionId)
  assert.deepEqual(session.allowRules, ['Write(n1.txt)'])
  assert.equal(session.mode, 'acceptEdits')
  assert.ok(events.some((e) => e.type === 'mode' && e.mode === 'acceptEdits'))
  const key = require('../utils/code/paths').normalizeInputPath(root)
  assert.deepEqual(settingsModel.loadSettings().code.projectRules[key], { allow: ['Write(n2.txt)'] })
})

test('AskUserQuestion : question relayée, réponse rendue au modèle au format Claude Code', async () => {
  const root = project()
  const asked = []
  const { result, events, provider } = await run({
    root,
    script: [
      { calls: [{ name: 'AskUserQuestion', args: { questions: [{ question: 'Quelle base ?', header: 'Base', options: ['SQLite', 'Postgres'] }] } }] },
      { content: 'SQLite, noté.' },
    ],
    interact: { question: async (req) => { asked.push(req); return { answers: { 'Quelle base ?': 'SQLite' } } } },
  })
  assert.equal(result.status, 'completed')
  assert.equal(asked[0].questions[0].options[1].label, 'Postgres')
  assert.ok(events.some((e) => e.type === 'question_request' && e.requestId === asked[0].requestId))
  assert.equal(toolResults(provider.calls[1])[0].content, 'User has answered your questions: "Quelle base ?"="SQLite". You can now continue with the user\'s answers in mind.')
})

// --- Essais Qwen4 du 14 déc. 2026 (docs/essais-qwen4-2026-12-14.md) -----------------------

test('plan approuvé avec un commentaire : le commentaire parvient au modèle, la session revient à son mode d’avant le plan (n° 1, 2)', { skip: !hasFiles && 'tools/files.js absent' }, async () => {
  const root = project()
  const target = path.join(root, 'garde.txt')
  const id = `plan-retour-${++seq}`
  sessions.createSession({ id, root, mode: 'acceptEdits', providerId: 'fake', model: 'fake-model' })
  // Passage en plan par le sélecteur (ou update_session) : le mode d'avant est retenu.
  sessions.updateSession(id, { mode: 'plan' })
  assert.equal(sessions.getSession(id).state.prePlanMode, 'acceptEdits')
  sessions.updateSession(id, { mode: 'plan' })
  assert.equal(sessions.getSession(id).state.prePlanMode, 'acceptEdits', 'déjà en plan : le mode retenu ne change pas')
  const permissions = []
  const { result, events, provider } = await run({
    root,
    sessionId: id,
    script: [
      { calls: [{ name: 'ExitPlanMode', args: { plan: '1. Ajouter la garde' } }] },
      { calls: [{ name: 'Write', args: { file_path: target, content: 'ok' } }] },
      { content: 'Fait.' },
    ],
    interact: {
      permission: async (req) => { permissions.push(req); return { decision: 'allow' } },
      plan: async () => ({ approved: true, feedback: 'un livre gardé ne doit pas s’afficher dispo' }),
    },
  })
  assert.equal(result.status, 'completed')
  const approval = toolResults(provider.calls[1])[0].content
  assert.match(approval, /^User has approved your plan\./)
  assert.match(approval, /User feedback on the plan[^\n]*: un livre gardé ne doit pas s’afficher dispo/)
  assert.deepEqual(events.filter((e) => e.type === 'mode').map((e) => e.mode), ['acceptEdits'])
  assert.equal(sessions.getSession(id).mode, 'acceptEdits')
  assert.equal(permissions.length, 0, 'acceptEdits rétabli : écriture sans demande')
  assert.equal(fs.readFileSync(target, 'utf8'), 'ok')
})

test('plan approuvé avec un mode explicite : ce mode l’emporte sur celui d’avant le plan', async () => {
  const root = project()
  const id = `plan-mode-${++seq}`
  sessions.createSession({ id, root, mode: 'acceptEdits', providerId: 'fake', model: 'fake-model' })
  sessions.updateSession(id, { mode: 'plan' })
  const { result } = await run({
    root,
    sessionId: id,
    script: [{ calls: [{ name: 'ExitPlanMode', args: { plan: '1. X' } }] }, { content: 'Fait.' }],
    interact: { plan: async () => ({ approved: true, mode: 'default' }) },
  })
  assert.equal(result.status, 'completed')
  assert.equal(sessions.getSession(id).mode, 'default')
})

test('EnterPlanMode puis approbation sans mode : retour au mode du début du tour', async () => {
  const root = project()
  const { result, sessionId } = await run({
    root,
    mode: 'bypassPermissions',
    script: [{ calls: [{ name: 'EnterPlanMode', args: {} }] }, { calls: [{ name: 'ExitPlanMode', args: { plan: '1. X' } }] }, { content: 'Fait.' }],
    interact: { plan: async () => ({ approved: true }) },
  })
  assert.equal(result.status, 'completed')
  assert.equal(sessions.getSession(sessionId).mode, 'bypassPermissions')
})

test('taille de contexte inconnue avant le chargement du modèle : relue après le premier appel (n° 10)', async () => {
  const root = project()
  const answers = [null, 131072]
  const provider = fakeProvider([{ content: 'Bonjour.' }])
  provider.getContextLength = async () => (answers.length ? answers.shift() : 131072)
  const { result, events } = await run({ root, provider })
  assert.equal(result.status, 'completed')
  const usage = events.find((e) => e.type === 'usage')
  assert.equal(usage.contextLength, 131072)
})

test('modèle rechargé avec une autre fenêtre : suivie d’un tour à l’autre et pendant un tour', async () => {
  const root = project()
  const provider = fakeProvider([{ content: 'Un.' }, { calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'Lire', status: 'in_progress', activeForm: 'Lecture' }] } }] }, () => { size = 262144; return { content: 'Deux.' } }])
  let size = 65536
  Object.assign(provider, { loadsModels: true, contextTtl: 0, getContextLength: async () => size })
  const first = await run({ root, provider })
  assert.deepEqual(first.events.filter((e) => e.type === 'usage').map((e) => e.contextLength), [65536])
  size = 131072
  const second = await run({ root, provider, sessionId: first.sessionId })
  assert.deepEqual(second.events.filter((e) => e.type === 'usage').map((e) => e.contextLength), [131072, 262144])
})

test('modèle déchargé par son serveur : aucun résumé sur une fenêtre supposée ; un serveur qui ne la dit jamais garde le repli', async () => {
  const root = project()
  // Conversation de 60k jetons : au-delà du seuil d’une fenêtre supposée de 32k.
  const long = { promptTokens: 60000, completionTokens: 10, totalTokens: 60010 }
  const talk = async (props) => {
    let size = 131072
    const provider = fakeProvider([{ content: 'Un.', usage: long }, ({ messages }) => ({ content: /summariz/i.test(textOf(messages[0].content)) ? '<summary>\n1. Demande : x\n</summary>' : 'Deux.' }), { content: 'Trois.' }])
    Object.assign(provider, { contextTtl: 0, getContextLength: async () => size }, props)
    const { sessionId } = await run({ root, provider })
    // Autre adresse : aucune fenêtre n’a encore été lue pour ce serveur (Hector relancé).
    provider.baseUrl += '/bis'
    size = null
    const { result, events } = await run({ root, provider, sessionId })
    assert.equal(result.status, 'completed')
    return events.some((e) => e.type === 'compact')
  }
  assert.equal(await talk({ loadsModels: true }), false)
  assert.equal(await talk({}), true)
})

test('appel d’outil en cours d’écriture : progression signalée au tour (n° 15)', async () => {
  const root = project()
  const provider = fakeProvider([{ content: 'Fini.' }])
  const base = provider.streamChat.bind(provider)
  provider.streamChat = async (args) => {
    for (const chars of [10, 5000]) args.onToolDelta?.({ index: 0, name: 'Write', chars })
    return base(args)
  }
  const { events } = await run({ root, provider })
  const progress = events.filter((e) => e.type === 'tool_input_progress')
  assert.equal(progress.length, 1, 'au plus un signal par seconde')
  assert.equal(progress[0].name, 'Write')
})

test('appel du modèle lancé : signalé au tour avant la réponse (n° 28)', async () => {
  const root = project()
  const { events } = await run({ root, script: [{ calls: [{ name: 'TodoWrite', args: { todos: [{ content: 'Lire', status: 'in_progress', activeForm: 'Lecture' }] } }] }, { content: '<think>vu</think>Fini.' }] })
  const kinds = events.map((e) => e.type)
  assert.equal(kinds.filter((k) => k === 'model_call_start').length, 2, 'un signal par appel du modèle')
  const first = kinds.indexOf('model_call_start')
  assert.ok(first >= 0 && first < kinds.indexOf('tool_start'), 'avant les résultats de l’appel')
})

// --- Serveur du modèle arrêté pendant un tour (n° 20) ------------------------------------

function quickRecovery(t, opts = {}) {
  const saved = { ...engine.MODEL_RECOVERY }
  Object.assign(engine.MODEL_RECOVERY, { firstWaitMs: 5, pollMs: 5, timeoutMs: 2000, ...opts })
  t.after(() => Object.assign(engine.MODEL_RECOVERY, saved))
}
const dropped = () => Object.assign(new TypeError('terminated'), { cause: Object.assign(new Error('other side closed'), { code: 'UND_ERR_SOCKET' }) })

test('serveur du modèle arrêté pendant la réponse : utilisateur prévenu, attente du rechargement, un nouvel essai (n° 20)', async (t) => {
  quickRecovery(t)
  const root = project()
  const provider = fakeProvider([{ content: 'Voici la réponse complète.' }])
  const base = provider.streamChat.bind(provider)
  let attempts = 0
  provider.streamChat = async (args) => {
    if (attempts++ === 0) {
      args.onToken('Voici la rép')
      throw dropped()
    }
    return base(args)
  }
  const states = ['not-loaded', 'not-loaded', 'loaded']
  provider.modelState = async () => (states.length ? states.shift() : 'loaded')
  const { result, events, sessionId } = await run({ root, provider })
  assert.equal(result.status, 'completed', result.error)
  assert.equal(attempts, 2, 'un seul nouvel essai')
  assert.equal(states.length, 0, 'nouvel essai une fois le modèle rechargé')
  assert.ok(events.some((e) => e.type === 'notice' && /coupé la réponse en cours/.test(e.text)))
  assert.equal(lastUser(provider.calls[0]).content.includes('Fais le travail.'), true, 'même demande, sans la réponse coupée')
  const rows = sessions.listMessages(sessionId)
  const notice = rows.findIndex((m) => m.kind === 'notice' && /coupé la réponse en cours/.test(m.content))
  assert.ok(notice > 0, 'notice gardée dans la transcription')
  const assistants = rows.filter((m) => m.role === 'assistant')
  assert.equal(assistants.length, 2, 'la réponse relancée part dans un nouveau message')
  assert.match(assistants[0].content, /^Voici la rép$/)
  assert.equal(assistants[1].content, 'Voici la réponse complète.')
})

test('serveur du modèle coupé deux fois, ou jamais revenu : message clair qui dit de relancer puis « continue » (n° 20)', async (t) => {
  quickRecovery(t, { timeoutMs: 60 })
  const root = project()
  let attempts = 0
  const twice = fakeProvider([])
  twice.streamChat = async () => { attempts++; throw dropped() }
  twice.modelState = async () => 'loaded'
  const again = await run({ root, provider: twice })
  assert.equal(again.result.status, 'error')
  assert.equal(attempts, 2)
  assert.match(again.result.error, /de nouveau coupé la réponse au nouvel essai.*« continue »/)

  attempts = 0
  const gone = fakeProvider([])
  gone.streamChat = async () => { attempts++; throw dropped() }
  gone.modelState = async () => 'not-loaded'
  const never = await run({ root, provider: gone })
  assert.equal(never.result.status, 'error')
  assert.equal(attempts, 1, 'pas de nouvel essai sur un modèle déchargé')
  assert.match(never.result.error, /n’est pas redevenu prêt.*« continue »/)

  // Autres erreurs (requête refusée, serveur injoignable dès le premier appel) : pas d'attente.
  attempts = 0
  const refused = fakeProvider([])
  refused.streamChat = async () => { attempts++; throw new Error('Connexion impossible à http://127.0.0.1:1234/v1/chat/completions. Le serveur est-il démarré ? (fetch failed)') }
  const off = await run({ root, provider: refused })
  assert.equal(off.result.status, 'error')
  assert.equal(attempts, 1)
  assert.match(off.result.error, /^Connexion impossible/)
  assert.ok(!off.events.some((e) => e.type === 'notice' && /coupé la réponse/.test(e.text)))
})
