'use strict'

// Construction de l'app Express (séparée de l'écoute réseau pour rester testable).

const express = require('express')
const cors = require('cors')

const settingsRouter = require('./endpoints/settings')
const providersRouter = require('./endpoints/providers')
const projectsRouter = require('./endpoints/projects')
const conversationsRouter = require('./endpoints/conversations')
const memoryRouter = require('./endpoints/memory')
const chatRouter = require('./endpoints/chat')

// Erreurs de lecture du corps (body-parser) : message clair plutôt qu'une erreur 500.
const BODY_ERRORS = {
  'entity.too.large': 'Requête trop volumineuse : réduisez la taille ou le nombre des images jointes.',
  'entity.parse.failed': 'Corps de requête JSON invalide.',
  'encoding.unsupported': 'Encodage de la requête non pris en charge.',
  'charset.unsupported': 'Jeu de caractères de la requête non pris en charge.',
}

function createApp() {
  const app = express()

  // Refuse browser requests from remote websites before reading or mutating local data.
  app.use((req, res, next) => {
    const origin = req.headers.origin
    if (origin && origin !== 'null') {
      try { if (!['127.0.0.1', 'localhost', '[::1]'].includes(new URL(origin).hostname)) return res.status(403).json({ error: 'Origine non autorisée.' }) }
      catch { return res.status(403).json({ error: 'Origine invalide.' }) }
    }
    next()
  })
  app.use(cors({ origin: true }))
  // Hector Code accepte jusqu'à 10 images collées par message : limite plus large
  // (le corps déjà lu n'est pas relu par l'analyseur général).
  app.use('/api/code', express.json({ limit: '48mb' }))
  app.use(express.json({ limit: '8mb' }))

  app.get('/api/health', (_req, res) => res.json({ ok: true }))

  app.use('/api/settings', settingsRouter)
  app.use('/api/providers', providersRouter)
  app.use('/api/projects', projectsRouter)
  app.use('/api/conversations', conversationsRouter)
  app.use('/api/memory', memoryRouter)
  app.use('/api/chat/uploads', require('./endpoints/chatUploads'))
  app.use('/api/chat', chatRouter)
  app.use('/api/schedules', require('./endpoints/schedules'))
  app.use('/api/mentions', require('./endpoints/mentions'))
  app.use('/api/reasoning', require('./endpoints/reasoning'))
  app.use('/api/artifacts', require('./endpoints/artifacts'))
  app.use('/api/tools', require('./endpoints/tools'))
  app.use('/api/connectors', require('./endpoints/connectors'))
  app.use('/api/research', require('./endpoints/research'))
  // Mises à jour de l'application (versions publiées sur GitHub).
  app.use('/api/update', require('./endpoints/update'))
  // Reconnaissance vocale locale (dictée, lecture audio et vidéo).
  app.use('/api/speech', require('./endpoints/speech'))
  // Hector Code (agent de programmation) : sessions, tours en SSE, rewind…
  // Routeurs facultatifs d'Hector Code (serveurs MCP, serveurs de langage, navigateur, terminal, git) :
  // absents = ignorés.
  for (const [mount, rel] of [['/api/code/mcp', './endpoints/codeMcp'], ['/api/code/lsp', './endpoints/codeLsp'], ['/api/code/orchestrator', './endpoints/codeOrchestrator'], ['/api/code/browser', './endpoints/codeBrowser'], ['/api/code/terminal', './endpoints/codeTerminal'], ['/api/code/git', './endpoints/codeGit'], ['/api/code/computer', './endpoints/codeComputer']]) {
    try {
      app.use(mount, require(rel))
    } catch (err) {
      if (err.code !== 'MODULE_NOT_FOUND' || !String(err.message).includes(rel.slice(2))) console.warn(`[code] routeur ${rel} indisponible : ${err.message}`)
    }
  }
  app.use('/api/code', require('./endpoints/code'))

  app.use('/api', (_req, res) => res.status(404).json({ error: 'Not found' }))

  // Gestionnaire d'erreurs centralisé : les erreurs « client » (4xx) gardent leur statut.
  // eslint-disable-next-line no-unused-vars
  app.use((err, _req, res, _next) => {
    const status = Number.isInteger(err?.status) && err.status >= 400 && err.status < 600 ? err.status : 500
    if (status >= 500) console.error('[server] erreur:', err)
    if (res.headersSent) return
    const message = BODY_ERRORS[err?.type] || (status < 500 && err?.expose !== false && err?.message) || err?.message || 'Erreur serveur'
    res.status(status).json({ error: message })
  })

  return app
}

module.exports = { createApp }
