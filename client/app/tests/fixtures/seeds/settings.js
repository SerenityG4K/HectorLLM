'use strict'
// Complément « settings » (scénario demo+settings) : données des tests d'interface des
// réglages. Rien ne part vers un fournisseur réel : Ollama est désactivé (le panneau
// n'interroge pas un vrai serveur local) et le fournisseur ajouté vise le faux serveur.

module.exports = (ctx) => {
  const { settings, FAKE, requireServer } = ctx
  settings.saveSettings({ providers: [{ id: 'ollama', enabled: false }] })
  // Serveur compatible OpenAI local avec une clé fictive (affichage « Clé enregistrée … »).
  settings.createProvider({ type: 'openai-compatible', label: 'Serveur maison', baseUrl: FAKE, apiKey: 'cle-de-test-1234' })

  // Mémoire : un document rempli et deux entrées de journal (vous / auto).
  const memoryDoc = requireServer('models/memoryDoc')
  memoryDoc.writeMemory([
    '# Memory',
    '',
    '## Preferences',
    '- Prefers concise answers.',
    '- Writes in French.',
    '',
    '## Projects',
    '- Building a static website called « Site vitrine ».',
    '',
  ].join('\n'))
  const memoryLog = requireServer('models/memoryLog')
  memoryLog.appendEntry({
    source: 'user',
    context: 'Retiens que je préfère des réponses concises',
    ops: [{ type: 'add', section: 'Preferences', fact: 'Prefers concise answers.' }],
  })
  memoryLog.appendEntry({
    source: 'auto',
    context: 'Revue après inactivité',
    ops: [{ type: 'add', section: 'Projects', fact: 'Building a static website called « Site vitrine ».' }],
  })

  // Import d'une mémoire : l'agent mémoire range un souvenir (« Miso ») puis termine.
  ctx.app.post('/fake/v1/chat/completions', (req, res, next) => {
    const messages = (req.body && req.body.messages) || []
    const first = messages.find((m) => m.role === 'user')
    if (!first || !String(first.content).startsWith('MEMORY IMPORT')) return next()
    const done = messages.some((m) => m.role === 'assistant')
    const action = done
      ? { action: 'finish', args: { message: 'J’ai ajouté le prénom de votre chat ; le reste était déjà connu.' } }
      : { action: 'add_fact', args: { section: 'Personal context', fact: 'Has a cat named Miso.' } }
    res.setHeader('Content-Type', 'text/event-stream')
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: { content: JSON.stringify(action) } }] }) + '\n\n')
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }) + '\n\n')
    res.end('data: [DONE]\n\n')
  })
}
