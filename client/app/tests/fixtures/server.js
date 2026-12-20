'use strict'
// Serveur de test du client natif : le VRAI serveur HectorLLM (server/app.js), sur
// un dossier de données jetable, plus un faux fournisseur compatible OpenAI
// (/fake/v1) qui répond en flux sans GPU. Ne touche jamais ~/.hectorllm.
//
//   node server.js <port> <dossier-de-données> <scénario>
//
// Scénario : « fresh » (premier démarrage, assistant de bienvenue) ou « demo »
// (discussions, projets et réglages remplis), éventuellement suivi de compléments
// « +nom » : « demo+code » charge aussi seeds/code.js. Un complément exporte
// `(ctx) => void` ; il peut ajouter des données et des routes (prioritaires sur
// le faux fournisseur par défaut, qui est déclaré après).

const fs = require('node:fs')
const path = require('node:path')

const [, , portArg, dataDir, scenario = 'demo'] = process.argv
if (!portArg || !dataDir) {
  console.error('usage : node server.js <port> <dossier-de-données> [fresh|demo]')
  process.exit(2)
}
fs.mkdirSync(dataDir, { recursive: true })
process.env.HECTOR_DATA_DIR = dataDir
// Réglages de LM Studio (Preserve Thinking…) : dossier vide, jamais l'installation réelle.
if (!process.env.HECTOR_LMSTUDIO_HOME) process.env.HECTOR_LMSTUDIO_HOME = path.join(dataDir, 'lmstudio')
// Projets jetables rangés dans client/target/tmp : ils n'héritent pas des consignes du
// dépôt (client/AGENTS.md…), qui gonfleraient le prompt système des tests.
if (!process.env.HECTOR_MEMORY_CEILING) process.env.HECTOR_MEMORY_CEILING = path.dirname(path.resolve(dataDir))
const port = Number(portArg)
const SERVER = path.resolve(__dirname, '../../../../server')
// Mises à jour : jamais le vrai GitHub. La fausse API répond ici (404 sans complément :
// aucune version publiée ; seeds/update.js en publie une).
process.env.HECTOR_UPDATE_API = `http://127.0.0.1:${port}/fake-github`
process.env.HECTOR_UPDATE_REPO = 'exemple/HectorLLM'

const { createApp } = require(path.join(SERVER, 'app'))
const settings = require(path.join(SERVER, 'models/setting'))
const conversations = require(path.join(SERVER, 'models/conversation'))
const projects = require(path.join(SERVER, 'models/project'))
const { getDb } = require(path.join(SERVER, 'utils/database'))

const app = createApp()
const FAKE = `http://127.0.0.1:${port}/fake/v1`
const MODELS = ['modele-test', 'autre-modele']

// --- Faux fournisseur --------------------------------------------------------------

const RICH_REPLY = [
  '## Plan proposé',
  '',
  'Voici une réponse **riche** avec du `code en ligne`, une liste et un tableau :',
  '',
  '1. Lire le fichier `src/main.rs`',
  '2. Corriger la fonction *parse*',
  '3. Lancer les tests',
  '',
  '| Étape | Durée |',
  '|-------|------:|',
  '| Lecture | 2 min |',
  '| Tests | 5 min |',
  '',
  '```rust',
  'fn main() {',
  '    println!("Bonjour, Hector !");',
  '}',
  '```',
  '',
  '> Une citation pour finir, avec un [lien](https://example.org).',
].join('\n')

function lastUserText(messages) {
  const m = [...(messages || [])].reverse().find((x) => x.role === 'user')
  if (!m) return ''
  if (typeof m.content === 'string') return m.content
  if (Array.isArray(m.content)) return m.content.map((p) => p.text || '').join(' ')
  return ''
}

function replyFor(text) {
  if (/titre|title/i.test(text) && text.length > 400) return 'Discussion de test'
  // Titre automatique (discussions et sessions Hector Code).
  if (/^Donne un titre très court/i.test(text.trim())) return 'Titre de test'
  if (/riche|markdown/i.test(text)) return RICH_REPLY
  return `Bien reçu : « ${text.slice(0, 80)} ». Ceci est une réponse du modèle de test.`
}

function defaultFakeRoutes() {
app.get('/fake-github/repos/exemple/HectorLLM/releases/latest', (_req, res) => res.status(404).json({ message: 'Not Found' }))
app.get('/fake/v1/models', (_req, res) => res.json({ object: 'list', data: MODELS.map((id) => ({ id, object: 'model' })) }))

app.post('/fake/v1/chat/completions', (req, res) => {
  const body = req.body || {}
  const text = lastUserText(body.messages)
  const reply = replyFor(text)
  if (!body.stream) {
    return res.json({ choices: [{ index: 0, message: { role: 'assistant', content: reply }, finish_reason: 'stop' }], usage: { prompt_tokens: 50, completion_tokens: 20, total_tokens: 70 } })
  }
  res.setHeader('Content-Type', 'text/event-stream')
  res.setHeader('Cache-Control', 'no-cache')
  const slow = /lent|slow/i.test(text)
  const chunks = []
  if (/réfléchis|think/i.test(text)) {
    for (const w of 'Je réfléchis à la question posée.'.split(/(?<= )/)) chunks.push({ reasoning_content: w })
  }
  for (const w of reply.split(/(?<= )/)) chunks.push({ content: w })
  let i = 0
  let closed = false
  res.on('close', () => { closed = true })
  const tick = () => {
    if (closed) return
    if (i < chunks.length) {
      res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: chunks[i++] }] }) + '\n\n')
      setTimeout(tick, slow ? 400 : 8)
      return
    }
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 120, completion_tokens: 40, total_tokens: 160 } }) + '\n\n')
    res.end('data: [DONE]\n\n')
  }
  tick()
})
}

// --- Données ------------------------------------------------------------------------

function seedDemo() {
  settings.saveSettings({
    onboarded: true,
    userName: 'Alex',
    activeProviderId: 'lmstudio',
    activeModel: 'modele-test',
    providers: [{ id: 'lmstudio', baseUrl: FAKE }],
  })
  const now = Date.now()
  projects.createProject({ id: 'p-site', name: 'Site vitrine', context: 'Site statique en HTML et CSS.' })
  projects.createProject({ id: 'p-these', name: 'Thèse', context: '' })
  const conv = (id, title, projectId = null) => conversations.createConversation({ id, title, projectId, providerId: 'lmstudio', model: 'modele-test' })
  conv('c-rich', 'Réponse riche en Markdown')
  conv('c-court', 'Question rapide')
  conv('c-site', 'Maquette de la page d’accueil', 'p-site')
  conversations.setPinned('c-court', true)
  conversations.addMessage({ id: 'c-rich_m1', conversationId: 'c-rich', role: 'user', content: 'Montre-moi une réponse riche en markdown.' })
  conversations.addMessage({ id: 'c-rich_m2', conversationId: 'c-rich', role: 'assistant', content: '<think>Je prépare un exemple complet.</think>' + RICH_REPLY })
  conversations.addMessage({ id: 'c-court_m1', conversationId: 'c-court', role: 'user', content: 'Quelle heure est-il à Tokyo ?' })
  conversations.addMessage({ id: 'c-court_m2', conversationId: 'c-court', role: 'assistant', content: 'Il est environ **15 h** à Tokyo (UTC+9).' })
  conversations.addMessage({ id: 'c-site_m1', conversationId: 'c-site', role: 'user', content: 'Propose une structure de page.' })
  conversations.addMessage({ id: 'c-site_m2', conversationId: 'c-site', role: 'assistant', content: '- En-tête\n- Héros\n- Services\n- Contact' })
  void now
}

function seedFresh() {
  settings.saveSettings({ providers: [{ id: 'lmstudio', baseUrl: FAKE }] })
}

const [base, ...extras] = scenario.split('+')
if (base === 'fresh') seedFresh()
else seedDemo()

const ctx = { app, port, dataDir, FAKE, MODELS, RICH_REPLY, SERVER, settings, conversations, projects, lastUserText, requireServer: (p) => require(path.join(SERVER, p)) }
for (const name of extras) {
  if (!/^[a-z0-9-]+$/.test(name)) throw new Error('complément invalide : ' + name)
  require(path.join(__dirname, 'seeds', name + '.js'))(ctx)
}
defaultFakeRoutes()

const server = app.listen(port, '127.0.0.1', () => console.log(`[fixture] prêt sur ${port} (${scenario})`))

function stop() {
  try { server.closeAllConnections(); server.close() } catch { /* déjà fermé */ }
  try { getDb().close() } catch { /* déjà fermée */ }
  process.exit(0)
}
process.on('SIGINT', stop)
process.on('SIGTERM', stop)
// Lancé par les tests Rust (stdin en tube) : on s'arrête quand le test ferme stdin.
if (process.env.FIXTURE_WATCH_STDIN === '1') {
  process.stdin.on('end', stop)
  process.stdin.resume()
}
