'use strict'
// Complément « instructions » (scénario demo+instructions) : le serveur de test refuse
// l'enregistrement d'instructions personnalisées dont un titre contient « Refus », comme
// le ferait la validation du vrai serveur (utils/customInstructions.js), pour vérifier
// que la fenêtre des réglages affiche l'erreur et reste ouverte. L'interface empêche
// déjà les dépassements de longueur : ce refus ne peut pas venir d'elle autrement.

/** Déclare une route avant les routeurs de l'application (après l'analyse du corps JSON). */
function early(app, method, route, handler) {
  app[method](route, handler)
  const stack = app._router.stack
  const layer = stack.pop()
  const i = stack.findIndex((l) => l.name === 'router')
  stack.splice(i === -1 ? stack.length : i, 0, layer)
}

module.exports = (ctx) => {
  early(ctx.app, 'post', '/api/settings', (req, res, next) => {
    const list = req.body && req.body.customInstructions
    const n = Array.isArray(list) ? list.findIndex((i) => /refus/i.test(String(i && i.title))) : -1
    if (n >= 0) return res.status(400).json({ error: `Instruction ${n + 1} : refusée par le serveur de test.` })
    next()
  })
}
