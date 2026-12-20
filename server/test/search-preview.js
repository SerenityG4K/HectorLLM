'use strict'
// Vérification manuelle de la recherche web dans l'interface réelle : un fournisseur
// LLM simulé demande web_search, mais l'outil, lui, interroge vraiment les moteurs.
// Aucune donnée de l'utilisateur n'est touchée — tout vit dans un dossier temporaire.
const fs = require('node:fs'), os = require('node:os'), path = require('node:path')
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-search-preview-'))
process.env.HECTOR_DATA_DIR = dir
const { createApp } = require('../app')
const conversations = require('../models/conversation')
const settings = require('../models/setting')
const { getDb } = require('../utils/database')

const port = Number(process.argv[2]) || 3188
// Fixée ici plutôt que passée en argument : selon le shell, un accent transmis en
// ligne de commande arrive déformé et l'on croirait à tort le moteur fautif.
const query = 'nouveaux parfums Kilian Paris 2026 sorties'
const app = createApp()

settings.saveSettings({
  onboarded: true, activeProviderId: 'lmstudio', activeModel: 'Modèle de validation',
  tools: { enabled: true, webSearch: true, webFetch: true, files: true, widgets: true, searchProvider: '', searxngUrl: '' },
  providers: [{ id: 'lmstudio', type: 'lmstudio', label: 'Simulé', baseUrl: `http://127.0.0.1:${port}/fixture`, enabled: true }],
})
conversations.createConversation({ id: 'recherche', title: 'Vérification de la recherche' })

app.get('/fixture/models', (_req, res) => res.json({ data: [{ id: 'Modèle de validation' }] }))
app.post('/fixture/chat/completions', (req, res) => {
  res.setHeader('Content-Type', 'text/event-stream')
  const send = (...chunks) => res.end(chunks.map((c) => `data: ${JSON.stringify(c)}\n\n`).join('') + 'data: [DONE]\n\n')
  const results = req.body.messages.findLast((m) => m.role === 'tool' && m.name === 'web_search')

  if (!results) {
    return send({ choices: [{ delta: { tool_calls: [{ index: 0, id: 'call_1', function: { name: 'web_search', arguments: JSON.stringify({ query }) } }] }, finish_reason: 'tool_calls' }] })
  }
  // Le second tour reçoit les vrais résultats : on les restitue pour qu'ils soient
  // visibles à l'écran, comme le ferait un modèle qui cite ses sources.
  let text
  try {
    const parsed = JSON.parse(results.content)
    text = parsed.results?.length
      ? `${parsed.results.length} sources via ${(parsed.engines || []).join(' + ')} :\n\n`
        + parsed.results.map((r, i) => `${i + 1}. [${r.title}](${r.url}) — ${(r.engines || []).join('+')}`).join('\n')
      : `Aucun résultat. Réponse brute : ${results.content.slice(0, 400)}`
  } catch { text = `Résultat illisible : ${results.content.slice(0, 400)}` }
  send({ choices: [{ delta: { content: text }, finish_reason: 'stop' }] }, { choices: [], usage: { total_tokens: 120 } })
})

app.use(require('express').static(path.resolve(__dirname, '../../frontend/dist')))
const server = app.listen(port, '127.0.0.1', () => console.log(`Vérification recherche http://127.0.0.1:${port} · données temporaires ${dir}`))
function stop() {
  server.closeAllConnections(); server.close(); getDb().close()
  if (path.dirname(path.resolve(dir)) === path.resolve(os.tmpdir()) && path.basename(dir).startsWith('hector-search-preview-')) fs.rmSync(dir, { recursive: true, force: true })
  process.exit(0)
}
process.on('SIGINT', stop); process.on('SIGTERM', stop)
