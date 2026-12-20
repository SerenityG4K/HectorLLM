'use strict'

// Terminal intégré d'Hector Code (/api/code/terminal, contrat docs/contrat-terminal.md §2) :
//   GET    /state               { available, error, shells, defaultShell, terminals, view }
//   GET    /events              flux SSE : hello, snapshot, output, created, updated, exited,
//                               closed, clear, show, activity
//   POST   /tabs                nouvel onglet → 201 Term
//   PATCH  /tabs/:id            { title } → Term
//   DELETE /tabs/:id            → 204 (arbre de processus tué)
//   POST   /tabs/:id/input      { data } → 204
//   POST   /tabs/:id/resize     { cols, rows } → 204
//   POST   /tabs/:id/clear      → 204
//   POST   /tabs/:id/restart    → Term
//   POST   /view                { open, activeId } → 204
// Erreurs : { error } en 400/404/409/503.

const { Router } = require('express')

const terminal = () => require('../utils/code/terminal')

const router = Router()

// Protection anti « DNS rebinding » (comme /api/code) : seul un hôte local pilote les shells.
const ALLOWED_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d{1,5})?$/i
router.use((req, res, next) => {
  if (!ALLOWED_HOST.test(String(req.headers.host || ''))) return res.status(403).json({ error: 'Hôte non autorisé.' })
  // Le client natif n'envoie jamais d'en-tête Origin, une page web toujours (même « null ») :
  // une saisie dans un shell ne doit pas être ouverte aux pages, même locales.
  if (req.headers.origin !== undefined) return res.status(403).json({ error: 'Origine non autorisée : le terminal n’accepte que le client d’Hector.' })
  next()
})

function fail(res, err) {
  const status = Number.isInteger(err?.status) && err.status >= 400 && err.status < 600 ? err.status : 500
  if (status >= 500 && status !== 503) console.error('[terminal]', err)
  res.status(status).json({ error: err?.message || 'Erreur du terminal.' })
}

/**
 * Commande sur le terminal : 503 tant que ses modules manquent. `create` : nouveau shell, refusé
 * aussi quand le terminal est désactivé dans les réglages (les onglets ouverts restent utilisables).
 */
function guarded(fn, { create = false } = {}) {
  return async (req, res) => {
    try {
      const T = terminal()
      if (create || !T.modulesAvailable()) T.manager.ensureAvailable()
      await fn(req, res)
    } catch (err) {
      fail(res, err)
    }
  }
}

router.get('/state', (_req, res) => {
  try {
    res.json(terminal().status())
  } catch (err) {
    fail(res, err)
  }
})

router.get('/events', (req, res) => {
  terminal().manager.attach(req, res)
})

router.post('/tabs', guarded((req, res) => {
  const b = req.body && typeof req.body === 'object' && !Array.isArray(req.body) ? req.body : {}
  const t = terminal().manager.create({ cwd: b.cwd, sessionId: b.sessionId, shell: b.shell, cols: b.cols, rows: b.rows, title: b.title, by: 'user' })
  res.status(201).json(t.toJSON())
}, { create: true }))

router.patch('/tabs/:id', guarded((req, res) => {
  const t = terminal().manager.rename(req.params.id, req.body?.title)
  res.json(t.toJSON())
}))

router.delete('/tabs/:id', guarded(async (req, res) => {
  await terminal().manager.close(req.params.id)
  res.status(204).end()
}))

router.post('/tabs/:id/input', guarded((req, res) => {
  terminal().manager.input(req.params.id, req.body?.data)
  res.status(204).end()
}))

router.post('/tabs/:id/resize', guarded((req, res) => {
  terminal().manager.resize(req.params.id, req.body?.cols, req.body?.rows)
  res.status(204).end()
}))

router.post('/tabs/:id/clear', guarded((req, res) => {
  terminal().manager.clear(req.params.id)
  res.status(204).end()
}))

router.post('/tabs/:id/restart', guarded((req, res) => {
  const t = terminal().manager.restart(req.params.id)
  res.json(t.toJSON())
}, { create: true }))

router.post('/view', guarded((req, res) => {
  terminal().manager.setView(req.body)
  res.status(204).end()
}))

module.exports = router
