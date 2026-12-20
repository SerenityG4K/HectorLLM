'use strict'
// Isolated manual UI check; never opens the user's data directory.
const fs = require('node:fs'), os = require('node:os'), path = require('node:path')
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-ui-preview-'))
process.env.HECTOR_DATA_DIR = dir
const { createApp } = require('../app')
const conversations = require('../models/conversation')
const settings = require('../models/setting')
const { registry, validateArguments } = require('../utils/tools')
const { saveArtifact } = require('../utils/tools/storage')
const { getDb } = require('../utils/database')
const fixtures = require('./widget-fixtures')
const app = createApp()
const port = 3187
settings.saveSettings({ onboarded: true, activeModel: 'Modèle de validation', tools: { enabled: true, widgets: true, files: true, research: true, webFetch: true, webSearch: true, searxngUrl: `http://127.0.0.1:${port}` }, providers: [{ id: 'lmstudio', baseUrl: `http://127.0.0.1:${port}/fixture` }] })
conversations.createConversation({ id: 'widgets', title: 'Galerie des widgets' })
conversations.createConversation({ id: 'choices', title: 'Questions et recherche' })
for (const [name, args] of Object.entries(fixtures)) {
  const conversationId = name === 'ask_user_input_v0' ? 'choices' : 'widgets'
  const t = registry.find((t) => t.name === name)
  conversations.addMessage({ id: name, conversationId, role: 'assistant', content: '' })
  conversations.updateMessageTools(conversationId, name, [{ id: name, name, label: t.label, status: 'success', result: t.execute(validateArguments(t, args), { state: { designRead: true } }) }], [])
}
const file = saveArtifact('widgets', 'rapport.md', '# Exemple de rapport\n\nTéléchargement fonctionnel.\n')
conversations.addMessage({ id: 'file', conversationId: 'widgets', role: 'assistant', content: 'Tous les exemples de cette galerie utilisent des données de démonstration.' })
conversations.updateMessageTools('widgets', 'file', [{ id: 'file', name: 'present_files', label: 'Fichiers disponibles', status: 'success', result: { files: [file] } }], [])
conversations.addMessage({ id: 'research', conversationId: 'choices', role: 'assistant', content: '' })
conversations.updateMessageTools('choices', 'research', [{ id: 'research', name: 'suggest_research', label: 'Recherche approfondie', status: 'success', result: { widget: { type: 'research', title: 'Recherche approfondie', topic: 'Démonstration locale', scope: 'Validation du lancement et de l’annulation.' } } }], [])
app.get('/fixture/models', (_req, res) => res.json({ data: [{ id: 'Modèle de validation' }] }))
app.post('/fixture/chat/completions', (req, res) => {
  res.setHeader('Content-Type', 'text/event-stream')
  if (req.body.messages.some((m) => m.content?.includes?.('Démonstration locale'))) return
  res.end('data: ' + JSON.stringify({ choices: [{ delta: { content: 'Votre choix a été reçu.' }, finish_reason: 'stop' }], usage: { total_tokens: 25 } }) + '\n\ndata: [DONE]\n\n')
})
app.use(require('express').static(path.resolve(__dirname, '../../frontend/dist')))
const server = app.listen(port, '127.0.0.1', () => console.log(`Preview http://127.0.0.1:${port} · temporary data ${dir}`))
function stop() {
  server.closeAllConnections(); server.close()
  getDb().close()
  if (path.dirname(path.resolve(dir)) === path.resolve(os.tmpdir()) && path.basename(dir).startsWith('hector-ui-preview-')) fs.rmSync(dir, { recursive: true, force: true })
  process.exit(0)
}
process.on('SIGINT', stop); process.on('SIGTERM', stop)
