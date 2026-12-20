'use strict'
const { Router } = require('express')
const research = require('../utils/research')
const router = Router()
router.get('/:conversationId', (req, res) => res.json({ jobs: research.list(req.params.conversationId) }))
router.post('/', (req, res) => { try { res.json(research.start(req.body || {})) } catch (err) { res.status(400).json({ error: err.message }) } })
router.post('/:id/cancel', (req, res) => res.json({ cancelled: research.cancel(req.params.id) }))
module.exports = router
