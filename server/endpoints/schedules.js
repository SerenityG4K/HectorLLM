'use strict'

// Tâches planifiées du chat (utils/schedules.js).
//
//   GET    /api/schedules               -> { schedules: [...] } (fréquence décrite en français)
//   POST   /api/schedules               -> crée { title, prompt, frequency, time, weekday, day, date, cron, target, providerId, model, enabled }
//   PATCH  /api/schedules/:id           -> modifie (mêmes champs, tous facultatifs)
//   DELETE /api/schedules/:id
//   POST   /api/schedules/:id/run       -> exécute maintenant (202 ; la fin apparaît dans /runs)
//   GET    /api/schedules/runs?since=N  -> { runs: [...], last } : exécutions récentes (notifications)

const { Router } = require('express')
const schedules = require('../utils/schedules')

const router = Router()

function handle(res, fn) {
  try {
    return fn()
  } catch (err) {
    if (err instanceof schedules.ScheduleError) return res.status(400).json({ error: err.message })
    console.error('[schedules]', err)
    return res.status(500).json({ error: err.message || 'Erreur serveur' })
  }
}

router.get('/', (_req, res) => handle(res, () => res.json({ schedules: schedules.listSchedules() })))

router.get('/runs', (req, res) => {
  const since = Number(req.query.since)
  res.json(schedules.recentRuns(Number.isFinite(since) ? since : 0))
})

router.post('/', (req, res) => handle(res, () => res.status(201).json(schedules.createSchedule(req.body || {}))))

router.patch('/:id', (req, res) => handle(res, () => {
  if (!schedules.getSchedule(req.params.id)) return res.status(404).json({ error: 'Tâche planifiée introuvable.' })
  res.json(schedules.updateSchedule(req.params.id, req.body || {}))
}))

router.delete('/:id', (req, res) => {
  if (!schedules.deleteSchedule(req.params.id)) return res.status(404).json({ error: 'Tâche planifiée introuvable.' })
  res.status(204).end()
})

router.post('/:id/run', (req, res) => {
  if (!schedules.getSchedule(req.params.id)) return res.status(404).json({ error: 'Tâche planifiée introuvable.' })
  schedules.runSchedule(req.params.id, { manual: true }).catch((err) => console.warn('[schedules] exécution manuelle en échec :', err.message))
  res.status(202).json({ started: true })
})

module.exports = router
