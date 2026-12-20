'use strict'
// Opt-in check against an already loaded LM Studio model. Does not load/unload models.
const fs = require('node:fs'), os = require('node:os'), path = require('node:path')
const model = process.argv[2]
if (!model) { console.error('Usage: node server/test/local-model-check.js <loaded-model-id>'); process.exit(1) }
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-local-check-'))
process.env.HECTOR_DATA_DIR = dir
const { defaults } = require('../models/setting')
const { getTools, TOOL_PROMPT, DISCOVERY_PROMPT } = require('../utils/tools')
const { runChat } = require('../utils/tools/run')
const { LMStudioProvider } = require('../utils/AiProviders/lmstudio')
const { workspace, safePath } = require('../utils/tools/storage')
const cfg = defaults(); cfg.tools.enabled = true; cfg.privacy = { searchConversations: false, generateMemory: false }
let answer = ''; const events = []; const started = Date.now()
runChat({ provider: new LMStudioProvider({ baseUrl: 'http://127.0.0.1:1234/v1', model }), tools: getTools(cfg),
  context: { settings: cfg, deferredTools: true, conversationId: 'test' }, options: { temperature: 0, max_tokens: 1000 }, signal: AbortSignal.timeout(120000),
  messages: [{ role: 'system', content: TOOL_PROMPT + '\n' + DISCOVERY_PROMPT }, { role: 'user', content: 'Crée le fichier rapport.txt contenant exactement Validation HectorLLM puis présente ce fichier pour téléchargement. Utilise les outils disponibles.' }],
  onToken: (t) => { answer += t }, onTool: (e) => { if (e.status !== 'running') { events.push(e); console.log(JSON.stringify({ tool: e.name, status: e.status, error: e.error })) } },
}).then(() => {
  const file = safePath(workspace('test'), 'rapport.txt')
  const success = fs.existsSync(file) && fs.readFileSync(file, 'utf8') === 'Validation HectorLLM' && events.some((e) => e.name === 'present_files' && e.status === 'success')
  console.log(JSON.stringify({ model, success, elapsedSeconds: (Date.now() - started) / 1000, answer }))
  if (!success) process.exitCode = 1
}).catch((e) => { console.error(e.message); process.exitCode = 1 }).finally(() => {
  if (path.dirname(path.resolve(dir)) === path.resolve(os.tmpdir()) && path.basename(dir).startsWith('hector-local-check-')) fs.rmSync(dir, { recursive: true, force: true })
})
