'use strict'

// Taille des modèles et version des prompts (petit / gros modèle) : utils/modelSize,
// getModelSize des fournisseurs locaux, prompts Code et Chat.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const http = require('node:http')

const modelSize = require('../utils/modelSize')
const { LMStudioProvider } = require('../utils/AiProviders/lmstudio')
const { OllamaProvider } = require('../utils/AiProviders/ollama')
const { LlamaCppProvider, resetLlamaCppCache } = require('../utils/AiProviders/llamacpp')
const { OpenAICompatibleProvider } = require('../utils/AiProviders/openaiCompatible')
const prompt = require('../utils/code/prompt')
const chat = require('../utils/systemPrompt')

const servers = []
after(() => Promise.all(servers.map((s) => new Promise((r) => s.close(r)))))

/** Faux serveur : routes { 'GET /path': body } ; renvoie son origine. */
async function fakeServer(routes) {
  const server = http.createServer((req, res) => {
    const body = routes[`${req.method} ${req.url.split('?')[0]}`]
    if (body === undefined) {
      res.writeHead(404)
      return res.end()
    }
    res.writeHead(200, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify(typeof body === 'function' ? body(req) : body))
  })
  await new Promise((r) => server.listen(0, '127.0.0.1', r))
  servers.push(server)
  return `http://127.0.0.1:${server.address().port}`
}

test('parseParams : tailles écrites dans les noms', () => {
  const p = modelSize.parseParams
  assert.deepEqual(p('Qwen4 35B A3B'), { total: 35, active: 3 })
  assert.deepEqual(p('qwen/qwen4-35b-a3b'), { total: 35, active: 3 })
  assert.deepEqual(p('qwen3-coder-480b-a35b-instruct'), { total: 480, active: 35 })
  assert.deepEqual(p('gpt-oss-120b'), { total: 120 })
  assert.deepEqual(p('Meta-Llama-3.3-70B-Instruct-Q4_K_M'), { total: 70 })
  assert.deepEqual(p('llama-3.2-3b'), { total: 3 })
  assert.deepEqual(p('8.0B'), { total: 8 })
  assert.deepEqual(p('smollm2-360m'), { total: 0.4 })
  assert.deepEqual(p('mixtral-8x7b-instruct'), { total: 56 }, 'MoE « experts × taille »')
  assert.deepEqual(p('qwen2.5-7b-instruct-1m'), { total: 7 }, 'la plus grande taille, pas « 1m »')
  // Pas des tailles : collées à une lettre, ou absurdes.
  assert.equal(p('gemma-3n-e4b-it'), null)
  assert.equal(p('phi-4'), null)
  assert.equal(p('model-q4_k_m'), null)
  assert.equal(p('256x23B'), null, 'métadonnée fausse de LM Studio écartée')
  assert.equal(p(''), null)
  assert.equal(p(null), null)
})

test('sizeFrom : nombre exact, puis textes dans l’ordre ; actifs pris où ils sont', () => {
  assert.deepEqual(modelSize.sizeFrom({ exact: 8030261248, texts: ['8.0B', 'llama3.1:8b'], source: 'server' }), { total: 8, source: 'server' })
  assert.deepEqual(modelSize.sizeFrom({ texts: ['256x23B', 'Qwen4 35B A3B', 'qwen4-35b-a3b-uncensored'], source: 'server' }), { total: 35, active: 3, source: 'name' })
  assert.deepEqual(modelSize.sizeFrom({ texts: ['35B', 'Qwen4 35B A3B'], source: 'server' }), { total: 35, active: 3, source: 'server' })
  assert.deepEqual(modelSize.sizeFrom({ exact: 116.8e9, texts: ['gpt-oss-120b-a5b'] }), { total: 117, active: 5, source: 'server' })
  assert.equal(modelSize.sizeFrom({ exact: 0, texts: [null, ''] }), null)
})

test('profileFor : cloud toujours gros ; local gros à partir de 70B ; inconnu petit', () => {
  const f = modelSize.profileFor
  assert.equal(f({ isLocal: false }), 'large')
  assert.equal(f({ isLocal: false, size: { total: 3 } }), 'large')
  assert.equal(f({ isLocal: true, size: { total: 70 } }), 'large')
  assert.equal(f({ isLocal: true, size: { total: 69.9 } }), 'small')
  assert.equal(f({ isLocal: true, size: { total: 35, active: 3 } }), 'small')
  assert.equal(f({ isLocal: true, size: null }), 'small')
  assert.equal(f({ isLocal: null, size: { total: 120 } }), 'large')
  assert.equal(modelSize.LARGE_MIN_PARAMS, 70)
})

test('resolveProfile : serveur interrogé une fois (cache), repli sur le nom, cloud jamais interrogé', async () => {
  modelSize.resetModelSizeCache()
  let asked = 0
  const provider = { constructor: { type: 'fake' }, baseUrl: 'http://fake.test/a', getModelSize: async () => { asked++; return { total: 72, source: 'server' } } }
  assert.deepEqual(await modelSize.resolveProfile({ provider, model: 'x', isLocal: true }), { profile: 'large', size: { total: 72, source: 'server' } })
  await modelSize.resolveProfile({ provider, model: 'x', isLocal: true })
  assert.equal(asked, 1, 'taille gardée en cache')

  const failing = { constructor: { type: 'fake' }, baseUrl: 'http://fake.test/b', getModelSize: async () => { throw new Error('hors ligne') } }
  assert.deepEqual(await modelSize.resolveProfile({ provider: failing, model: 'mistral-small-24b', isLocal: true }), { profile: 'small', size: { total: 24, source: 'name' } })

  const cloud = { constructor: { type: 'anthropic' }, getModelSize: async () => { throw new Error('ne doit pas être appelé') } }
  assert.deepEqual(await modelSize.resolveProfile({ provider: cloud, model: 'claude', isLocal: false }), { profile: 'large', size: null })
  assert.equal(modelSize.describeSize({ total: 35, active: 3 }), '35B (3B actifs)')
  assert.equal(modelSize.describeSize(null), '')
})

test('LM Studio : params_string de /api/v1/models, nom d’affichage si la taille annoncée est absurde', async () => {
  const origin = await fakeServer({
    'GET /api/v1/models': {
      models: [
        { key: 'qwen/qwen4-35b-a3b', display_name: 'Qwen4 35B A3B', params_string: '35B', loaded_instances: [{ id: 'qwen/qwen4-35b-a3b' }], variants: ['qwen/qwen4-35b-a3b@q4_k_m'] },
        { key: 'qwen4-35b-a3b-uncensored', display_name: 'Qwen4 35B A3B Uncensored', params_string: '256x23B', loaded_instances: [] },
        { key: 'big-local', display_name: 'Big Local', params_string: '120B', loaded_instances: [] },
      ],
    },
  })
  const lm = (model) => new LMStudioProvider({ baseUrl: `${origin}/v1`, model })
  assert.deepEqual(await lm('qwen/qwen4-35b-a3b').getModelSize(), { total: 35, active: 3, source: 'server' })
  assert.deepEqual(await lm('x').getModelSize('qwen/qwen4-35b-a3b@q4_k_m'), { total: 35, active: 3, source: 'server' }, 'variante')
  assert.deepEqual(await lm('qwen4-35b-a3b-uncensored').getModelSize(), { total: 35, active: 3, source: 'name' })
  assert.deepEqual(await lm('big-local').getModelSize(), { total: 120, source: 'server' })
  assert.equal(await lm('absent').getModelSize(), null)
  modelSize.resetModelSizeCache()
  assert.equal((await modelSize.resolveProfile({ provider: lm('big-local'), model: 'big-local', isLocal: true })).profile, 'large')
})

test('Ollama : general.parameter_count de /api/show', async () => {
  const origin = await fakeServer({
    'POST /api/show': () => ({ details: { parameter_size: '70.6B' }, model_info: { 'general.parameter_count': 70553706496, 'llama.context_length': 131072 } }),
  })
  const o = new OllamaProvider({ baseUrl: origin, model: 'llama3.3:latest' })
  assert.deepEqual(await o.getModelSize(), { total: 71, source: 'server' })
  const down = new OllamaProvider({ baseUrl: 'http://127.0.0.1:9', model: 'llama3.1:8b' })
  assert.equal(await down.getModelSize(), null)
})

test('llama.cpp : meta.n_params de /models, sinon le nom du fichier', async () => {
  resetLlamaCppCache()
  const origin = await fakeServer({
    'GET /models': { data: [{ id: 'C:/models/Qwen3-32B-Q4_K_M.gguf', meta: { n_params: 32762123264, n_ctx_train: 40960 } }] },
  })
  const l = new LlamaCppProvider({ baseUrl: `${origin}/v1`, model: 'C:/models/Qwen3-32B-Q4_K_M.gguf' })
  assert.deepEqual(await l.getModelSize(), { total: 33, source: 'server' })
  resetLlamaCppCache()
  const named = await fakeServer({ 'GET /models': { data: [{ id: 'gpt-oss-120b', aliases: ['gpt-oss-120b'] }] } })
  const n = new LlamaCppProvider({ baseUrl: `${named}/v1`, model: 'gpt-oss-120b' })
  assert.deepEqual(await n.getModelSize(), { total: 120, source: 'name' })
  resetLlamaCppCache()
})

test('serveur compatible OpenAI local (llama-server déclaré ainsi) : meta.n_params de /v1/models', async () => {
  const origin = await fakeServer({
    'GET /v1/models': { data: [{ id: 'local-model', meta: { n_params: 72706203648 } }] },
  })
  const c = new OpenAICompatibleProvider({ baseUrl: `${origin}/v1`, model: 'local-model' })
  assert.deepEqual(await c.getModelSize(), { total: 73, source: 'server' })
  const plain = await fakeServer({ 'GET /v1/models': { data: [{ id: 'qwen2.5-coder-32b-instruct' }, { id: 'autre' }] } })
  assert.deepEqual(await new OpenAICompatibleProvider({ baseUrl: `${plain}/v1` }).getModelSize('qwen2.5-coder-32b-instruct'), { total: 32, source: 'name' })
})

const promptOpts = {
  root: 'C:/projet', platform: 'win32', shellInfo: { bash: 'C:/Program Files/Git/bin/bash.exe', powershell: 'powershell.exe' },
  model: 'm', contextLength: 131072, git: { isRepo: false }, memoryFiles: [],
}

test('prompt Code : version petit modèle (guidée) et gros modèle (principes), choisie par profile', async () => {
  const small = await prompt.buildSystemPrompt({ ...promptOpts, profile: 'small' })
  const large = await prompt.buildSystemPrompt({ ...promptOpts, profile: 'large' })
  // Petit modèle : pas-à-pas, seuils, exemples d'appels, rappels finaux.
  assert.match(small, /in small verified steps/)
  assert.match(small, /After two fixes that didn't work/)
  assert.match(small, /\[calls Read:/)
  assert.match(small, /# Important reminders/)
  // Gros modèle : jugement du modèle, rien de tout cela.
  assert.match(large, /Use your own judgment about how to approach each task/)
  for (const re of [/in small verified steps/, /After two fixes/, /\[calls /, /# Important reminders/, /write a large new file in parts/, /2-3 searches failed/]) {
    assert.doesNotMatch(large, re)
  }
  // Ce qui reste commun : informations utiles et règles du projet.
  for (const re of [/NEVER commit/, /# Care with the user's machine/, /# Permission modes/, /Windows PowerShell 5\.1/, /# Project memory \(HECTOR\.md\)/, /Never stop, restart or reconfigure the model server/]) {
    assert.match(large, re)
    assert.match(small, re)
  }
  assert.ok(large.length < small.length * 0.75, `gros modèle plus court (${large.length} / ${small.length})`)
  // LS, Glob et MultiEdit retirés (17 déc. 2026) : lister et trouver des fichiers passe par le shell.
  for (const p of [small, large]) {
    assert.doesNotMatch(p, /\bGlob\b|\bLS\b|MultiEdit/)
    assert.match(p, /List directories and find files by name with the shell/)
    assert.match(p, /several changes to one file/)
  }
})

test('prompt Code : sans profile, cloud = gros, local ou inconnu = petit', async () => {
  const cloud = await prompt.buildSystemPrompt({ ...promptOpts, provider: { type: 'anthropic', label: 'Anthropic API', isLocal: false } })
  const local = await prompt.buildSystemPrompt({ ...promptOpts, provider: { type: 'lmstudio', label: 'LM Studio', isLocal: true } })
  const unknown = await prompt.buildSystemPrompt(promptOpts)
  assert.match(cloud, /Use your own judgment/)
  assert.doesNotMatch(cloud, /Never stop, restart or reconfigure the model server/, 'pas de serveur local à protéger')
  assert.match(local, /# Important reminders/)
  assert.match(unknown, /# Important reminders/)
  assert.equal(prompt.promptProfile('large', { isLocal: true }), 'large')
  assert.equal(prompt.promptProfile('nimporte', { isLocal: false }), 'large')
  assert.equal(prompt.promptProfile(undefined, null), 'small')
})

test('prompt Chat : version petit modèle inchangée, gros modèle sans repères chiffrés ni « local » imposé', () => {
  assert.equal(chat.chatSystemPrompt('small'), chat.BASE_SYSTEM_PROMPT)
  assert.equal(chat.chatSystemPrompt(undefined), chat.BASE_SYSTEM_PROMPT)
  const large = chat.chatSystemPrompt('large')
  assert.equal(large, chat.LARGE_SYSTEM_PROMPT)
  assert.match(chat.BASE_SYSTEM_PROMPT, /Smaller models are faster but weaker/)
  assert.match(chat.BASE_SYSTEM_PROMPT, /takes several searches, each\nfollowed by reading the best pages/)
  for (const re of [/Smaller models are faster but weaker/, /takes several searches, each\nfollowed by reading the best pages/, /entirely from the active local model/, /chatting with\nlocal large language models/]) {
    assert.doesNotMatch(large, re)
  }
  // Mêmes attentes, formulées en principes ; sections communes identiques.
  for (const re of [/<web_research>/, /Search results are leads, not evidence/, /twenty tool calls/, /web_fetch only\naccepts URLs that have already appeared/, /<memory_system>/, /<projects>/, /<file_attachments>/, /<privacy_when_using_tools>/, /cloud API/]) {
    assert.match(large, re)
  }
  assert.match(large, /^<hector_behavior>\n\n<about_hector>\n/)
  assert.match(large, /<\/projects>\n\n<\/hector_behavior>$/)
})

// --- Sous-agents, outils et indices des résultats -------------------------------------------

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const agents = require('../utils/code/agents')
const registry = require('../utils/code/tools')
const tracking = require('../utils/code/tools/tracking')
const chatTools = require('../utils/tools')
const { fetchNext, searchNext } = require('../utils/tools/web')

test('sous-agents : version gros modèle des agents intégrés et personnalisés, choisie par profile', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-agents-size-'))
  try {
    fs.mkdirSync(path.join(dir, '.hector', 'agents'), { recursive: true })
    fs.writeFileSync(path.join(dir, '.hector', 'agents', 'reviewer.md'), '---\nname: reviewer\ndescription: Relit le code\n---\nYou review code for bugs.\n')
    fs.writeFileSync(path.join(dir, '.hector', 'agents', 'bare.md'), '---\nname: bare\ndescription: Agent sans corps\n---\n')
    const list = agents.listAgents(dir)
    const opts = { root: dir, platform: 'win32', memoryFiles: [] }
    for (const name of ['general-purpose', 'Explore', 'Plan']) {
      const def = list.find((a) => a.name === name)
      const small = prompt.buildAgentSystemPrompt(def, { ...opts, profile: 'small' })
      const large = prompt.buildAgentSystemPrompt(def, { ...opts, profile: 'large' })
      assert.ok(large.startsWith(def.systemPromptLarge), `${name} : version gros modèle`)
      assert.ok(small.startsWith(def.systemPrompt), `${name} : version petit modèle`)
      assert.ok(large.length < small.length, `${name} : plus court`)
      // Seuils et marche à suivre : petits modèles seulement.
      for (const re of [/about 10 searches/, /about 25 tool calls/, /Never announce a search instead of making the call/, /^Steps:$/m]) assert.doesNotMatch(large, re, `${name} ${re}`)
      // Informations communes : lecture seule, rapport, notes de sous-agent.
      assert.match(large, /You are a subagent launched by the main Hector Code agent/)
      if (def.readOnly) assert.match(large, /READ-ONLY MODE/)
    }
    const reviewer = list.find((a) => a.name === 'reviewer')
    assert.match(prompt.buildAgentSystemPrompt(reviewer, { ...opts, profile: 'large' }), /^You review code for bugs\.\n\nNotes:\n- You are a subagent launched by the main Hector Code agent with the Agent tool\. Your reply without/)
    const bare = list.find((a) => a.name === 'bare')
    assert.match(bare.systemPromptLarge, /^You are a subagent of Hector Code[^\n]*Use your own judgment about how to go about it\.[\s\S]*\n\nYour specialization: Agent sans corps\n\nNotes:/)
    // Cloud sans profile explicite : gros modèle.
    const cloud = prompt.buildAgentSystemPrompt(list[0], { ...opts, provider: { type: 'anthropic', isLocal: false } })
    assert.ok(cloud.startsWith(list[0].systemPromptLarge))
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('outils de Code : descriptions gros modèle reprises de Claude Code ; petit modèle détaillé', () => {
  const env = { settings: {}, platform: 'win32', shellInfo: { bash: 'C:/Program Files/Git/bin/bash.exe', powershell: 'powershell.exe' }, toolSearch: 'never' }
  const small = registry.buildToolset(env)
  const large = registry.buildToolset({ ...env, profile: 'large' })
  const desc = (ts, name) => ts.definitions.find((d) => d.function.name === name).function.description
  // Petit modèle (et sans profile) : la description habituelle de chaque outil, telle quelle.
  for (const t of small.tools) assert.equal(desc(small, t.name), t.description)
  const dropped = {
    Read: /few hundred lines|many tiny slices/,
    Edit: /compare it with new_string/,
    Write: /Never include the line-number prefix/,
    Grep: /Start with files_with_matches|the Task tool/,
  }
  for (const [name, re] of Object.entries(dropped)) {
    assert.match(desc(small, name), re, `${name} (petit)`)
    assert.doesNotMatch(desc(large, name), re, `${name} (gros)`)
  }
  assert.match(desc(large, 'Grep'), /Use the Agent tool \(Explore\)/)
  // Gros modèle : le texte des descriptions de Claude Code (décision du 18 déc. 2026).
  for (const [name, re] of Object.entries({
    Read: /^Reads a file from the local filesystem\.\n\n- `file_path` must be an absolute path\.[\s\S]*When you already know which part of the file you need, only read that part[\s\S]*Do NOT re-read a file you just edited to verify/,
    Edit: /^Performs exact string replacement in a file\.[\s\S]*Strip the Read line prefix \(line number \+ tab\) before matching\.[\s\S]*`edits: \[/,
    Write: /^Writes a file to the local filesystem, overwriting if one exists\.\n\nWhen to use: creating a new file, or fully replacing one you've already Read\./,
    Grep: /^Content search built on ripgrep\.[\s\S]*Ripgrep, not grep — escape literal braces/,
    Bash: /^Executes a bash command[\s\S]*Git Bash converts `\/tmp\/\.\.\.`[\s\S]*GitHub notifies the owner of any `@name`[\s\S]*git diff <base>\.\.\.HEAD/,
    PowerShell: /^Executes a given PowerShell command with optional timeout\.[\s\S]*Exit-code note: `-ErrorAction SilentlyContinue`/,
    Agent: /^Launch a new agent to handle complex, multi-step tasks\.[\s\S]*A fresh agent costs more than it looks\.[\s\S]*brief it like the peer it is[\s\S]*Never fabricate or predict a pending agent's results/,
  })) assert.match(desc(large, name), re, `${name} (gros)`)
  // Petit modèle : descriptions détaillées, complétées des passages de Claude Code.
  for (const [name, re] of Object.entries({
    Read: /When you already know which part of the file you need[\s\S]*Do NOT re-read a file you just edited/,
    Bash: /Command output is displayed to you, not reliably to the user[\s\S]*Avoid unnecessary sleep commands[\s\S]*GitHub notifies the owner of any `@name`/,
    PowerShell: /NEVER use New-Item -Force on a file[\s\S]*Give helper functions a new Verb-Noun name[\s\S]*Exit-code note/,
    Agent: /A fresh agent costs more than it looks[\s\S]*When in doubt, don't spawn[\s\S]*To read a specific file path|reading a specific file path \(Read\)/,
  })) assert.match(desc(small, name), re, `${name} (petit)`)
  // Communs aux deux versions : AskUserQuestion et le paramètre description des commandes.
  for (const ts of [small, large]) {
    assert.match(desc(ts, 'AskUserQuestion'), /^Use this tool only when you are blocked on a decision that is genuinely the user's to make[\s\S]*Reserve this for decisions where the user's answer changes what you do next/)
    const param = ts.definitions.find((d) => d.function.name === 'Bash').function.parameters.properties.description.description
    assert.match(param, /^Clear, concise description of what this command does in active voice\. Never use words like "complex" or "risk"[\s\S]*do not echo the command's text/)
  }
  // Un outil sans variante garde le même texte dans les deux versions.
  assert.equal(desc(large, 'TaskOutput'), desc(small, 'TaskOutput'))
  // Mêmes paramètres.
  assert.deepEqual(large.definitions.map((d) => [d.function.name, d.function.parameters]), small.definitions.map((d) => [d.function.name, d.function.parameters]))
})

test('ToolSearch : la définition chargée suit la version du prompt', async () => {
  const env = { settings: {}, platform: 'win32', shellInfo: { bash: 'b', powershell: 'p' }, toolSearch: 'always' }
  const ts = registry.buildToolset(env)
  const search = ts.byName.ToolSearch
  assert.ok(search, 'ToolSearch présent quand des outils sont différés')
  const deferredName = ts.deferred[0]
  const run = async (profile) => (await search.execute({ query: `select:${deferredName}` }, { toolset: ts, promptProfile: profile, loadTools: () => {} })).output
  const tool = ts.byName[deferredName]
  assert.ok((await run('small')).includes(JSON.stringify(tool.description).slice(1, 60)))
  assert.equal(registry.describe(tool, 'large'), tool.descriptionLarge || tool.description)
  const withVariant = { name: 'X', description: 'petit', descriptionLarge: 'gros' }
  assert.equal(registry.describe(withVariant, 'large'), 'gros')
  assert.equal(registry.describe(withVariant, 'small'), 'petit')
  assert.equal(registry.describe(withVariant), 'petit')
  assert.equal(registry.largeDescription('a\n- drop me\nb', { drop: ['- drop me'], replace: [['b', 'c']] }), 'a\nc')
})

test('outils de tâches : état seul pour un gros modèle, étape dictée pour un petit', async () => {
  const fakeCtx = (profile) => {
    const list = []
    return { promptProfile: profile, isSubagent: true, todos: { get: () => list.slice(), set: (next) => list.splice(0, list.length, ...next) } }
  }
  for (const profile of ['small', 'large']) {
    const ctx = fakeCtx(profile)
    const created = (await tracking.TaskCreate.execute({ subject: 'Lancer les tests', description: 'npm test' }, ctx)).output
    const started = (await tracking.TaskUpdate.execute({ taskId: '1', status: 'in_progress' }, ctx)).output
    const done = (await tracking.TaskUpdate.execute({ taskId: '1', status: 'completed' }, ctx)).output
    if (profile === 'large') {
      assert.equal(created, 'Task #1 created successfully: Lancer les tests')
      assert.doesNotMatch(started, /Now work on|Mark it completed/)
      assert.match(started, /Description: npm test/)
      assert.match(done, /All tasks are completed\.$/)
      assert.doesNotMatch(done, /final report/)
    } else {
      assert.match(created, /set task #1 in_progress with TaskUpdate before you start/)
      assert.match(started, /Now work on task #1: Lancer les tests\.[\s\S]*Mark it completed with TaskUpdate/)
      assert.match(done, /write your final report to the user now/)
    }
  }
  assert.equal((await tracking.TaskList.execute({}, fakeCtx('large'))).output, 'No tasks found.')
  assert.match((await tracking.TaskList.execute({}, fakeCtx('small'))).output, /create one task per step with TaskCreate/)
  const tasks = [{ id: '1', content: 'A', status: 'in_progress', blockedBy: [], blocks: [] }]
  assert.equal(tracking.nextStep(tasks, 'large'), 'Task #1 is in progress: A.')
  assert.match(tracking.nextStep(tasks), /Mark it completed with TaskUpdate/)
})

test('Chat : définitions et indices web selon la version (gros modèle : sans quotas ni étape dictée)', () => {
  const all = chatTools.getTools({ tools: { enabled: true, webSearch: true, webFetch: true } })
  const search = all.find((t) => t.name === 'web_search')
  const fetch = all.find((t) => t.name === 'web_fetch')
  const small = chatTools.definition(search).function
  const large = chatTools.definition(search, 'large').function
  assert.equal(small.description, search.description)
  assert.match(small.description, /one to six words/)
  assert.doesNotMatch(large.description, /one to six words|two or three most relevant|never run the same query twice/)
  assert.match(large.description, /Snippets are previews, not evidence/)
  assert.match(small.parameters.properties.query.description, /one to six specific words/)
  assert.equal(large.parameters.properties.query.description, 'The search query. No private user data.')
  assert.deepEqual(Object.keys(large.parameters.properties), Object.keys(small.parameters.properties))
  assert.doesNotMatch(chatTools.definition(fetch, 'large').function.description, /two or three most relevant|a snippet alone is never enough/)
  // Outil sans variante : même définition.
  const view = all.find((t) => t.name === 'view')
  if (view) assert.deepEqual(chatTools.definition(view, 'large'), chatTools.definition(view))

  const page = { truncated: true, totalCharacters: 40000, file: { path: 'web/x.txt' }, url: 'https://exemple.fr/doc', title: 'Doc' }
  assert.equal(fetchNext(page, 'large'), 'Only the first 16000 of 40000 characters are shown. The complete text is saved at "web/x.txt" (readable with view).')
  assert.equal(fetchNext({ ...page, truncated: false }, 'large'), '')
  assert.match(fetchNext(page), /cite this page with the Markdown link/)
  assert.equal(searchNext([{}, {}, {}], 'large'), null)
  assert.match(searchNext([{}, {}, {}]), /leads, not evidence/)
})

test('réglage promptProfile : version détaillée par défaut, « auto » d\'après la taille, « large » forcée', async () => {
  assert.equal(modelSize.DEFAULT_PROFILE_SETTING, 'small')
  assert.equal(modelSize.profileSetting({}), 'small')
  assert.equal(modelSize.profileSetting(null), 'small')
  assert.equal(modelSize.profileSetting({ promptProfile: 'nimporte' }), 'small')
  assert.equal(modelSize.profileSetting({ promptProfile: 'auto' }), 'auto')
  assert.equal(require('../models/setting').defaults().promptProfile, 'small')
  const never = { getModelSize: async () => { throw new Error('ne doit pas être appelé') } }
  // Par défaut : version détaillée pour un modèle cloud comme pour un 70B local, sans lire la taille.
  assert.deepEqual(await modelSize.chooseProfile({ settings: {}, provider: never, model: 'claude-sonnet-5-5', isLocal: false }), { profile: 'small', size: null, setting: 'small' })
  assert.deepEqual(await modelSize.chooseProfile({ settings: {}, provider: never, model: 'llama-3.3-70b', isLocal: true }), { profile: 'small', size: null, setting: 'small' })
  // « large » : version courte pour tous.
  assert.equal((await modelSize.chooseProfile({ settings: { promptProfile: 'large' }, provider: never, model: 'qwen-7b', isLocal: true })).profile, 'large')
  // « auto » : le routage d'avant (cloud = gros ; local d'après la taille).
  assert.equal((await modelSize.chooseProfile({ settings: { promptProfile: 'auto' }, model: 'claude-x', isLocal: false })).profile, 'large')
  const auto = await modelSize.chooseProfile({ settings: { promptProfile: 'auto' }, model: 'qwen/qwen4-35b-a3b', isLocal: true })
  assert.equal(auto.profile, 'small')
  assert.equal(auto.setting, 'auto')
})
