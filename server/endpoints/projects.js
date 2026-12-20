'use strict'

const { Router } = require('express')
const projects = require('../models/project')

const router = Router()

// GET    /api/projects        -> liste (ordre de création)
router.get('/', (_req, res) => res.json(projects.listProjects()))

// POST   /api/projects        -> crée (id généré côté client)
router.post('/', (req, res) => {
  const { id, name, context } = req.body || {}
  if (!id) return res.status(400).json({ error: 'id requis' })
  res.status(201).json(projects.createProject({ id, name, context }))
})

// PATCH  /api/projects/:id     -> renomme et/ou met à jour le contexte
router.patch('/:id', (req, res) => {
  const { name, context } = req.body || {}
  const updated = projects.updateProject(req.params.id, { name, context })
  if (!updated) return res.status(404).json({ error: 'Projet introuvable' })
  res.json(updated)
})

// DELETE /api/projects/:id     -> supprime (cascade discussions + messages)
router.delete('/:id', (req, res) => {
  projects.deleteProject(req.params.id)
  res.status(204).end()
})

module.exports = router
