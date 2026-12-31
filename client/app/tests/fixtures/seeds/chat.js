'use strict'
// Complément « chat » du serveur de test (scénario demo+chat) : taille de contexte
// du modèle de test, une discussion clôturée, une discussion avec l'activité des
// outils (sources web, météo, fichiers, image, erreur, appel interrompu) et une
// galerie de tous les widgets, construits par les vrais outils du serveur à
// partir de server/test/widget-fixtures.js, et une longue discussion, que le serveur résume
// pour de vrai au message suivant (le faux fournisseur écrit le résumé).

const zlib = require('node:zlib')

// PNG en mémoire (dégradé), sans dépendance : en-tête, IHDR, IDAT, IEND.
function crc32(buf) {
  let c = ~0
  for (const b of buf) {
    c ^= b
    for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1))
  }
  return ~c >>> 0
}
function chunk(type, data) {
  const len = Buffer.alloc(4)
  len.writeUInt32BE(data.length)
  const body = Buffer.concat([Buffer.from(type, 'ascii'), data])
  const crc = Buffer.alloc(4)
  crc.writeUInt32BE(crc32(body))
  return Buffer.concat([len, body, crc])
}
function png(width, height) {
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(width, 0)
  ihdr.writeUInt32BE(height, 4)
  ihdr[8] = 8 // profondeur
  ihdr[9] = 2 // RVB
  const raw = Buffer.alloc((width * 3 + 1) * height)
  for (let y = 0; y < height; y++) {
    const row = y * (width * 3 + 1)
    for (let x = 0; x < width; x++) {
      const i = row + 1 + x * 3
      raw[i] = 224 - Math.round((x / width) * 120)
      raw[i + 1] = 175 - Math.round((y / height) * 90)
      raw[i + 2] = 160
    }
  }
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', ihdr), chunk('IDAT', zlib.deflateSync(raw)), chunk('IEND', Buffer.alloc(0))])
}

// Longue discussion : assez de texte pour approcher la fenêtre du modèle de test.
const STEPS = [
  ['Je prépare dix jours en Norvège en juin. Par où commencer ?', 'Commencez par **Bergen**, puis remontez la côte vers les fjords.'],
  ['Faut-il louer une voiture ?', 'Oui, sauf si vous restez entre Oslo et Bergen : le train suffit alors.'],
  ['Quel équipement pour les randonnées ?', 'Une veste imperméable, des chaussures montantes, une carte et une **boussole**.'],
  ['Et pour dormir près du Geiranger ?', 'Les chalets de camping (*hytter*) sont simples et bien placés.'],
  ['Le ferry se réserve-t-il à l’avance ?', 'Non pour les petites traversées ; oui pour l’Hurtigruten.'],
  ['Quel budget prévoir par jour ?', 'Comptez 150 € par personne, repas compris, en cuisinant le soir.'],
  ['Peut-on voir le soleil de minuit ?', 'Seulement au nord du cercle polaire : à Bodø ou aux Lofoten.'],
  ['Alors ajoutons les Lofoten.', 'Prenez l’avion de Bergen à Bodø, puis le ferry vers Moskenes.'],
]
const ADVICE = Array.from({ length: 9 }, (_, i) => `${i + 1}. Vérifiez la météo la veille et gardez une journée de marge : les routes de montagne et les traversées ferment parfois sans prévenir, même en juin, et les logements des petits villages se remplissent vite. Notez les horaires, les adresses et les numéros utiles, car le réseau est absent dans plusieurs vallées.`).join('\n')
const SUMMARY = '## Sujet\n- Dix jours en Norvège en juin, de Bergen aux Lofoten.\n\n## Points clés\n- Budget : **150 €** par jour et par personne.\n- Équipement : veste imperméable, carte et boussole.\n\n## Où on en est\n- Avion de Bergen à Bodø, puis ferry vers Moskenes.'

module.exports = (ctx) => {
  const { app, conversations } = ctx
  const { registry, validateArguments } = ctx.requireServer('utils/tools')
  const { saveArtifact } = ctx.requireServer('utils/tools/storage')
  const fixtures = ctx.requireServer('test/widget-fixtures')

  // « panne » dans le message : le fournisseur répond par une erreur HTTP.
  app.post('/fake/v1/chat/completions', (req, res, next) => {
    if (!/panne/i.test(ctx.lastUserText(req.body?.messages))) return next()
    res.status(500).json({ error: { message: 'Panne simulée du fournisseur.' } })
  })

  // Résumé du début d'une longue discussion, demandé par le serveur au modèle.
  //   POST /fixture/summary { hold?, fail? }   hold : la rédaction attend le prochain appel
  const summary = { hold: false, fail: false, waiting: [] }
  app.post('/fixture/summary', (req, res) => {
    Object.assign(summary, { hold: false, fail: false }, req.body)
    if (!summary.hold) for (const go of summary.waiting.splice(0)) go()
    res.json({})
  })
  app.post('/fake/v1/chat/completions', async (req, res, next) => {
    const system = req.body?.messages?.[0]
    if (system?.role !== 'system' || !/context summarization agent/.test(JSON.stringify(system.content))) return next()
    if (summary.hold) await new Promise((go) => summary.waiting.push(go))
    if (summary.fail) return res.status(500).json({ error: { message: 'Résumé impossible.' } })
    if (!req.body.stream) return res.json({ choices: [{ index: 0, message: { role: 'assistant', content: SUMMARY }, finish_reason: 'stop' }] })
    res.setHeader('Content-Type', 'text/event-stream')
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: { content: SUMMARY } }] }) + '\n\n')
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }) + '\n\n')
    res.end('data: [DONE]\n\n')
  })

  // Recherche dans les discussions : celle du serveur, en panne à la demande.
  //   POST /fixture/search { fail }
  let searchFails = false
  app.post('/fixture/search', (req, res) => { searchFails = !!req.body.fail; res.json({}) })
  app.get('/api/conversations/search', (_req, res, next) => (searchFails ? res.status(500).json({ error: 'Panne simulée.' }) : next()))
  // Avant les vraies routes de l'application.
  const stack = app._router.stack
  const layer = stack.pop()
  stack.splice(stack.findIndex((l) => l.name === 'router'), 0, layer)

  // API native de LM Studio : taille de contexte du modèle de test.
  //   POST /fixture/context { loaded }   fenêtre du modèle chargé, null : modèle déchargé
  let loaded = 32768
  app.post('/fixture/context', (req, res) => { loaded = req.body.loaded; res.json({ loaded }) })
  app.get('/fake/api/v0/models', (_req, res) => res.json({ data: ctx.MODELS.map((id) => ({ id, max_context_length: 1048576, state: loaded ? 'loaded' : 'not-loaded', ...(loaded ? { loaded_context_length: loaded } : {}) })) }))

  // --- Longue discussion ---
  conversations.createConversation({ id: 'c-long', title: 'Voyage en Norvège', providerId: 'lmstudio', model: 'modele-test' })
  STEPS.forEach(([question, answer], i) => {
    conversations.addMessage({ id: `c-long_u${i + 1}`, conversationId: 'c-long', role: 'user', content: question })
    conversations.addMessage({ id: `c-long_a${i + 1}`, conversationId: 'c-long', role: 'assistant', content: `${answer}\n\n${ADVICE}` })
  })

  // --- Discussion clôturée ---
  conversations.createConversation({ id: 'c-close', title: 'Discussion clôturée', providerId: 'lmstudio', model: 'modele-test' })
  conversations.addMessage({ id: 'c-close_m1', conversationId: 'c-close', role: 'user', content: 'Dernière question ?' })
  conversations.addMessage({ id: 'c-close_m2', conversationId: 'c-close', role: 'assistant', content: 'Dernière réponse avant la clôture.' })
  conversations.closeConversation('c-close')

  // --- Activité des outils ---
  conversations.createConversation({ id: 'c-tools', title: 'Météo et sources', providerId: 'lmstudio', model: 'modele-test' })
  const image = png(320, 160)
  conversations.addMessage({ id: 'c-tools_m1', conversationId: 'c-tools', role: 'user', content: 'Quel temps fait-il à Lyon ? Voici une capture.', attachments: [{ name: 'capture.png', type: 'image/png', dataUrl: 'data:image/png;base64,' + image.toString('base64') }] })
  conversations.addMessage({ id: 'c-tools_m2', conversationId: 'c-tools', role: 'assistant', content: 'Il fait **doux** à Lyon cette semaine ; les sources sont ci-dessus.' })
  const report = saveArtifact('c-tools', 'rapport.md', '# Rapport\n\nContenu de démonstration.\n')
  const picture = saveArtifact('c-tools', 'graphique.png', image)
  conversations.updateMessageTools('c-tools', 'c-tools_m2', [
    { id: 't-web', name: 'web_search', label: 'Recherche sur le Web', status: 'success', arguments: { query: 'météo Lyon' }, result: { results: [{ title: 'Prévisions pour Lyon', url: 'https://example.org/meteo/lyon', snippet: 'Temps doux et ensoleillé.' }, { title: 'Normales saisonnières', url: 'https://example.org/normales', snippet: '' }] } },
    { id: 't-weather', name: 'weather', label: 'Météo', status: 'success', arguments: { query: 'Lyon' }, result: { timezone: 'Europe/Paris', current: { time: '2026-12-05T14:00', temperature_2m: 12.4, wind_speed_10m: 9, relative_humidity_2m: 71 }, daily: { time: ['2026-12-05', '2026-12-06'], temperature_2m_min: [6.1, 5.2], temperature_2m_max: [13, 11.5], precipitation_probability_max: [10, 40] } } },
    { id: 't-files', name: 'present_files', label: 'Fichiers disponibles', status: 'success', result: { files: [report] } },
    { id: 't-image', name: 'plot', label: 'Image produite', status: 'success', result: { image: picture } },
    { id: 't-fail', name: 'web_fetch', label: 'Lecture d’une page', status: 'error', arguments: { url: 'https://example.org/indisponible' }, error: 'La page ne répond pas.' },
    { id: 't-stop', name: 'web_fetch', label: 'Lecture interrompue', status: 'running', arguments: { url: 'https://example.org/long' } },
  ], [])
  conversations.setTokenCount('c-tools', 9876)

  // --- Galerie des widgets (dans l'ordre des fixtures) ---
  conversations.createConversation({ id: 'c-widgets', title: 'Galerie des widgets', providerId: 'lmstudio', model: 'modele-test' })
  conversations.addMessage({ id: 'c-widgets_m0', conversationId: 'c-widgets', role: 'user', content: 'Montre-moi tous les widgets.' })
  for (const [name, args] of Object.entries(fixtures)) {
    const t = registry.find((x) => x.name === name)
    if (!t) continue
    const id = 'w-' + name
    conversations.addMessage({ id, conversationId: 'c-widgets', role: 'assistant', content: '' })
    conversations.updateMessageTools('c-widgets', id, [{ id, name, label: t.label, status: 'success', result: t.execute(validateArguments(t, args), { state: { designRead: true } }) }], [])
  }
  conversations.addMessage({ id: 'w-research', conversationId: 'c-widgets', role: 'assistant', content: '' })
  conversations.updateMessageTools('c-widgets', 'w-research', [{ id: 'w-research', name: 'suggest_research', label: 'Recherche approfondie', status: 'success', result: { widget: { type: 'research', title: 'Recherche approfondie', topic: 'Démonstration locale', scope: 'Validation du lancement et de l’annulation.' } } }], [])
}
