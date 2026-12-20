'use strict'
// Complément « files » du serveur de test (scénario demo+files) : documents de bureautique
// fabriqués par server/test/fixtures/documents.js (le test les écrit sur disque puis les dépose
// sur la fenêtre), et dernière requête reçue par le faux fournisseur (ce que le modèle a lu).

module.exports = (ctx) => {
  const { app } = ctx
  const docs = ctx.requireServer('test/fixtures/documents')
  let last = null

  app.post('/fake/v1/chat/completions', (req, _res, next) => {
    if (!/^Donne un titre/i.test(ctx.lastUserText(req.body?.messages).trim())) last = req.body
    next()
  })
  app.get('/fixture/files/last', (_req, res) => res.json(last || {}))
  app.get('/fixture/files/:name', (req, res) => {
    const make = { 'rapport.docx': docs.makeDocx, 'ventes.xlsx': docs.makeXlsx, 'ancien.xls': docs.makeXls }[req.params.name]
    if (!make) return res.status(404).json({ error: 'inconnu' })
    res.type('application/octet-stream').send(make())
  })
}
