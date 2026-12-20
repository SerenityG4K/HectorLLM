'use strict'

// Fichiers joints au chat (utils/chatUploads.js) : le client envoie les octets bruts.
//   POST   /api/chat/uploads?name=<nom>   corps = octets du fichier → 201 { id, name, size, … }
//   DELETE /api/chat/uploads/:id          retire un fichier encore en attente → 204

const express = require('express')
const uploads = require('../utils/chatUploads')

const router = express.Router()

router.post('/', express.raw({ type: () => true, limit: uploads.MAX_UPLOAD_BYTES }), async (req, res, next) => {
  const name = typeof req.query.name === 'string' ? req.query.name : ''
  if (!name.trim()) return res.status(400).json({ error: 'Nom de fichier requis.' })
  const body = Buffer.isBuffer(req.body) ? req.body : Buffer.alloc(0)
  try {
    res.status(201).json(await uploads.stage(body, name))
  } catch (err) {
    if (/volumineux/.test(err.message)) return res.status(413).json({ error: err.message })
    next(err)
  }
})

router.delete('/:id', (req, res) => {
  try {
    uploads.remove(req.params.id)
    res.status(204).end()
  } catch (err) {
    res.status(400).json({ error: err.message })
  }
})

// Corps refusé par express.raw avant le gestionnaire : message propre aux fichiers.
// eslint-disable-next-line no-unused-vars
router.use((err, _req, res, next) => {
  if (err?.type === 'entity.too.large') return res.status(413).json({ error: `Fichier trop volumineux (${uploads.MAX_UPLOAD_BYTES / 1048576} Mo au plus).` })
  next(err)
})

module.exports = router
