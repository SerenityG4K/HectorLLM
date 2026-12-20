'use strict'

// Mentions « @ » des zones de saisie (utils/mentions.js).
//
//   GET /api/mentions?q=&kinds=path,session,conversation,app&sessionId=
//     → { items: [{ kind: 'file'|'folder'|'session'|'conversation'|'app', label, detail, value, … }] }
//   (sessionId : chemins relatifs résolus depuis le dossier de cette session Hector Code)

const { Router } = require('express')
const mentions = require('../utils/mentions')

const router = Router()

router.get('/', async (req, res) => {
  try {
    const q = typeof req.query.q === 'string' ? req.query.q : ''
    const kinds = typeof req.query.kinds === 'string' && req.query.kinds ? req.query.kinds : mentions.KINDS
    let root = null
    if (typeof req.query.sessionId === 'string' && req.query.sessionId) {
      root = require('../models/codeSession').getSession(req.query.sessionId)?.root || null
    }
    res.json(await mentions.search({ q, kinds, root }))
  } catch (err) {
    res.status(500).json({ error: err.message || 'Erreur serveur' })
  }
})

module.exports = router
