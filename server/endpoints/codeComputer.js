'use strict'

// Contrôle de l'ordinateur d'Hector Code (/api/code/computer, docs/contrat-ordinateur.md §1) :
//   GET  /host/events  flux SSE de l'hôte (la fenêtre d'Hector) : hello, request, pill, forget
//   POST /host/result  réponse à une requête → 204
//   POST /host/state   état de l'hôte (écrans, place de la pastille) → 204
//   POST /host/stop    arrêt demandé par l'utilisateur (Arrêter, Échap) → 204
//   GET  /state        état pour l'interface et le diagnostic

const { Router } = require('express')

const computer = () => require('../utils/code/computer')

const router = Router()

// Protection anti « DNS rebinding » (comme /api/code) : seul un hôte local pilote l'ordinateur.
const ALLOWED_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d{1,5})?$/i
router.use((req, res, next) => {
  if (!ALLOWED_HOST.test(String(req.headers.host || ''))) return res.status(403).json({ error: 'Hôte non autorisé.' })
  next()
})

const reply = (fn) => (req, res) => {
  try {
    fn(req)
    res.status(204).end()
  } catch (err) {
    res.status(err.status || 400).json({ error: err.message })
  }
}

router.get('/host/events', (req, res) => {
  const c = computer()
  c.wire()
  c.host.attach(req, res)
})

router.post('/host/result', reply((req) => computer().host.resolveResult(req.body)))
router.post('/host/state', reply((req) => computer().host.updateState(req.body)))
router.post('/host/stop', reply((req) => computer().host.stop(req.body)))

router.get('/state', (_req, res) => {
  res.json(computer().status())
})

module.exports = router
