'use strict'

// Serveurs MCP de Hector Code (/api/code/mcp) : état des serveurs d'un projet, décision de
// l'utilisateur sur les serveurs déclarés par un projet (.mcp.json), relance d'un serveur.
// Aucune réponse ne contient d'en-tête ni de variable d'environnement d'un serveur.

const { Router } = require('express')
const fs = require('node:fs')
const path = require('node:path')

const settings = require('../models/setting')
const { normalizeInputPath } = require('../utils/code/paths')

const mcp = () => require('../utils/code/mcp')

const router = Router()

// Protection anti « DNS rebinding » (comme /api/code) : seul un hôte local pilote l'agent.
const ALLOWED_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d{1,5})?$/i
router.use((req, res, next) => {
  if (ALLOWED_HOST.test(String(req.headers.host || ''))) return next()
  res.status(403).json({ error: 'Hôte non autorisé.' })
})

class HttpError extends Error {
  constructor(status, message) {
    super(message)
    this.status = status
  }
}

/** Racine de projet : chemin absolu d'un dossier existant (400 sinon). */
function projectRoot(input, { required = true } = {}) {
  if (input === undefined || input === null || input === '') {
    if (required) throw new HttpError(400, 'Dossier de projet manquant (root).')
    return null
  }
  if (typeof input !== 'string' || input.length > 4096 || !path.isAbsolute(input.trim().replace(/^["']|["']$/g, ''))) {
    throw new HttpError(400, 'Dossier de projet invalide : un chemin absolu est attendu.')
  }
  let abs
  try { abs = normalizeInputPath(input) } catch { throw new HttpError(400, 'Dossier de projet invalide.') }
  let ok = false
  try { ok = fs.statSync(abs).isDirectory() } catch { ok = false }
  if (!ok) throw new HttpError(400, `Dossier de projet introuvable : ${abs}`)
  return abs
}

const wrap = (fn) => (req, res, next) => Promise.resolve().then(() => fn(req, res)).catch((err) => {
  if (err instanceof HttpError || (Number.isInteger(err?.status) && err.status < 500)) return res.status(err.status).json({ error: err.message })
  next(err)
})

router.get('/servers', wrap(async (req, res) => {
  const root = projectRoot(req.query.root, { required: false })
  res.json(mcp().serverStatus({ settings: settings.loadSettings(), root }))
}))

router.post('/project-decision', wrap(async (req, res) => {
  const body = req.body && typeof req.body === 'object' ? req.body : {}
  const root = projectRoot(body.root)
  if (typeof body.name !== 'string' || !body.name.trim() || body.name.length > 200) throw new HttpError(400, 'Nom de serveur manquant.')
  if (body.decision !== 'approved' && body.decision !== 'denied') throw new HttpError(400, 'Décision invalide : « approved » ou « denied » attendu.')
  await mcp().recordDecision({ root, name: body.name.trim(), decision: body.decision, store: settings })
  res.json({ ok: true })
}))

router.post('/reconnect', wrap(async (req, res) => {
  const body = req.body && typeof req.body === 'object' ? req.body : {}
  if (typeof body.name !== 'string' || !body.name.trim() || body.name.length > 200) throw new HttpError(400, 'Nom de serveur manquant.')
  const root = projectRoot(body.root, { required: false })
  const r = await mcp().reconnect({ settings: settings.loadSettings(), root, name: body.name.trim() })
  if (r.status) throw new HttpError(r.status, r.error)
  res.json({ ok: r.ok, ...(r.error ? { error: r.error } : {}), ...(r.server ? { server: r.server } : {}) })
}))

module.exports = router
