'use strict'

// Routes des serveurs de langage de Hector Code (montées sur /api/code/lsp par app.js).
// GET /servers[?root=<dossier absolu>] → { servers: [{ name, extensions, command, available,
//   path?, source: 'builtin'|'user', running, install? }] }
// `root` permet la détection dans <root>/node_modules/.bin et les environnements Python du projet.

const express = require('express')
const fs = require('node:fs')
const path = require('node:path')
const { loadSettings } = require('../models/setting')
const lsp = require('../utils/code/lsp')

const router = express.Router()

function rootParam(value) {
  if (typeof value !== 'string' || !value.trim() || value.length > 4096 || value.includes('\0')) return null
  const p = value.trim()
  if (!path.isAbsolute(p)) return null
  try {
    return fs.statSync(p).isDirectory() ? path.resolve(p) : null
  } catch {
    return null
  }
}

router.get('/servers', (req, res, next) => {
  try {
    const settings = loadSettings()
    res.json({ servers: lsp.listServers({ settings, root: rootParam(req.query.root) }) })
  } catch (err) {
    next(err)
  }
})

module.exports = router
