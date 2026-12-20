'use strict'
const { Router } = require('express')
const fs = require('node:fs')
const { workspace, safePath } = require('../utils/tools/storage')
const conversations = require('../models/conversation')
const router = Router()
router.get('/:id', (req, res) => {
  if (!conversations.getConversation(req.params.id)) return res.status(404).json({ error: 'Conversation introuvable.' })
  try {
    const file = safePath(workspace(req.params.id), req.query.path)
    if (!fs.statSync(file).isFile()) return res.status(400).json({ error: 'Un fichier est requis.' })
    res.setHeader('X-Content-Type-Options', 'nosniff')
    res.setHeader('Content-Security-Policy', "default-src 'none'; sandbox")
    if (req.query.inline === '1' && /\.(png|jpe?g|gif|webp)$/i.test(file)) return res.sendFile(file)
    res.download(file)
  } catch (err) { res.status(400).json({ error: err.message }) }
})
module.exports = router
