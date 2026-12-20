'use strict'
// Vérification opt-in de la boucle de recherche sur un modèle LM Studio déjà chargé :
// le modèle reçoit exactement le préfixe système du chat et de vrais outils web, et
// l'on observe s'il lit les pages au lieu de répondre depuis les extraits.
// Ne charge ni ne décharge aucun modèle ; aucune donnée de l'utilisateur n'est touchée.
//   node server/test/research-check.js <model-id> ["question"]
const fs = require('node:fs'), os = require('node:os'), path = require('node:path')
const model = process.argv[2]
if (!model) { console.error('Usage: node server/test/research-check.js <loaded-model-id> ["question"]'); process.exit(1) }
const question = process.argv[3] || 'Quelle est la dernière version LTS de Node.js et jusqu’à quand est-elle maintenue ? Donne la date de fin de support.'
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-research-check-'))
process.env.HECTOR_DATA_DIR = dir
const { defaults } = require('../models/setting')
const { BASE_SYSTEM_PROMPT } = require('../utils/systemPrompt')
const { getTools, TOOL_PROMPT, DISCOVERY_PROMPT } = require('../utils/tools')
const { runChat } = require('../utils/tools/run')
const { LMStudioProvider } = require('../utils/AiProviders/lmstudio')

const cfg = defaults()
Object.assign(cfg.tools, { enabled: true, webSearch: true, webFetch: true, files: true, searchProvider: '', searxngUrl: '' })
cfg.privacy = { searchConversations: false, generateMemory: false }
const tools = getTools(cfg)
// Même assemblage que server/endpoints/chat.js, pour juger le prompt réel et non un extrait.
const messages = [
  { role: 'system', content: BASE_SYSTEM_PROMPT },
  { role: 'system', content: TOOL_PROMPT + '\n' + DISCOVERY_PROMPT + '\nInitial tools: ' + tools.filter((t) => t.core).map((t) => t.name).join(', ') },
  { role: 'user', content: question },
]

let answer = ''
const events = []
const started = Date.now()
runChat({
  provider: new LMStudioProvider({ baseUrl: 'http://127.0.0.1:1234/v1', model }), tools, messages,
  context: { settings: cfg, deferredTools: true, conversationId: 'research-check' },
  options: { temperature: 0.2, max_tokens: 2500 }, signal: AbortSignal.timeout(6 * 60 * 1000),
  onToken: (t) => { answer += t },
  onTool: (e) => {
    if (e.status === 'running') return
    events.push(e)
    const detail = e.name === 'web_search' ? `"${e.arguments?.query}" → ${e.result?.results?.length ?? 0} résultats via ${(e.result?.engines || []).join('+')}`
      : e.name === 'web_fetch' ? `${e.arguments?.url} → ${e.result?.totalCharacters ?? 0} car${e.result?.truncated ? ' (tronqué)' : ''}`
        : JSON.stringify(e.arguments).slice(0, 120)
    console.log(`[${((Date.now() - started) / 1000).toFixed(0).padStart(3)}s] ${e.name.padEnd(11)} ${e.status.padEnd(7)} ${e.error || detail}`)
  },
}).then(() => {
  const searches = events.filter((e) => e.name === 'web_search' && e.status === 'success')
  const fetched = events.filter((e) => e.name === 'web_fetch' && e.status === 'success')
  const clean = answer.replace(/<think>[\s\S]*?<\/think>/gi, '')
  // Le filet « Sources consultées » de la boucle garantit la provenance ; on distingue
  // ce que le modèle a cité de lui-même de ce que le code a dû ajouter.
  const marker = '\n\nSources consultées : '
  const bare = (url) => url.replace(/^https?:\/\//, '').replace(/\/$/, '')
  const body = clean.split(marker)[0]
  const citedByModel = fetched.filter((e) => body.includes(bare(e.result.url))).length
  const sourcesAppended = clean.includes(marker)
  const verdict = {
    model, elapsedSeconds: Math.round((Date.now() - started) / 10) / 100,
    searches: searches.map((e) => e.arguments.query), pagesRead: fetched.map((e) => e.result.url), citedByModel, sourcesAppended,
    success: searches.length >= 1 && fetched.length >= 1 && (citedByModel >= 1 || sourcesAppended),
  }
  console.log('\n=== RÉPONSE ===\n' + clean.trim() + '\n')
  console.log(JSON.stringify(verdict, null, 2))
  if (!verdict.success) process.exitCode = 1
}).catch((e) => { console.error('ÉCHEC :', e.message); process.exitCode = 1 }).finally(() => {
  if (path.dirname(path.resolve(dir)) === path.resolve(os.tmpdir()) && path.basename(dir).startsWith('hector-research-check-')) fs.rmSync(dir, { recursive: true, force: true })
})
