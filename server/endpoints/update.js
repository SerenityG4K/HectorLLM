'use strict'

// Mises à jour par GitHub Releases (utils/update.js) :
//   GET  /api/update            état (version courante, dernière publiée, téléchargement,
//                               et ce qui travaille encore : sessions, chats, commandes)
//   POST /api/update/check      { current } : lit la dernière version publiée
//   POST /api/update/download   télécharge, vérifie (SHA-256) et décompresse la mise à jour
// Le remplacement des fichiers se fait application fermée (HectorLLM.exe --apply-update).

const { Router } = require('express')
const update = require('../utils/update')

const router = Router()

router.get('/', (_req, res) => res.json(update.snapshot()))

router.post('/check', async (req, res, next) => {
  try {
    const current = typeof req.body?.current === 'string' ? req.body.current.slice(0, 40) : undefined
    res.json(await update.check({ current }))
  } catch (err) {
    next(err)
  }
})

router.post('/download', async (_req, res, next) => {
  try {
    res.status(202).json(await update.download())
  } catch (err) {
    next(err)
  }
})

module.exports = router
