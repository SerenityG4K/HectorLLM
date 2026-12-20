'use strict'

// Navigateur intégré d'Hector Code (/api/code/browser, contrat docs/contrat-navigateur.md §1) :
//   GET  /host/events  flux SSE de l'hôte (la fenêtre d'Hector) : open, close, select, show, activity
//   POST /host/state   état de l'hôte (port CDP, onglets, visibilité) → 204
//   GET  /state        état pour l'interface et le diagnostic

const { Router } = require('express')

const browser = () => require('../utils/code/browser')
const policy = () => require('../utils/code/browser/url-policy')

const router = Router()

// Protection anti « DNS rebinding » (comme /api/code) : seul un hôte local pilote l'agent.
const ALLOWED_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d{1,5})?$/i
router.use((req, res, next) => {
  if (!ALLOWED_HOST.test(String(req.headers.host || ''))) return res.status(403).json({ error: 'Hôte non autorisé.' })
  // Port réellement utilisé par le serveur : bloqué dans le navigateur (politique d'URL).
  policy().registerServerPort(req.socket?.localPort)
  next()
})

router.get('/host/events', (req, res) => {
  browser().host.attach(req, res)
})

router.post('/host/state', (req, res) => {
  try {
    browser().host.updateState(req.body)
    res.status(204).end()
  } catch (err) {
    res.status(err.status || 400).json({ error: err.message })
  }
})

router.get('/state', (_req, res) => {
  res.json(browser().status())
})

module.exports = router
