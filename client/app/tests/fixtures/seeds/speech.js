'use strict'
// Complément « speech » du serveur de test (scénario demo+speech) : un faux /api/speech
// conforme à docs/contrat-voix.md (§1.1), devant le vrai. Rien n'est téléchargé ni transcrit :
// l'installation avance toute seule, et la transcription rend une phrase convenue. L'audio
// reçu est mesuré (format, durée, volume), pas gardé.
//
// Pilotage par les tests :
//   POST /fixture/speech  { ready?, installed?, hold?, text?, live?, delay?, fail?, supported?, reason?, engine? }
//        live : réponses aux aperçus pendant l'écoute, dans l'ordre, la dernière se répétant :
//        { min?, text?, segments? } (`min` : attend un extrait de tant de secondes). Sans elles,
//        les aperçus échouent, et la dictée se transcrit à la fin.
//        engine: 'fake' laisse passer vers le VRAI routeur, avec le faux moteur des tests du serveur
//        (`delay` : son attente) ; 'none' : le même routeur, sans rien d'installé.
//   GET  /fixture/speech  → { requests, aborted, previews, warmed, last: { seconds, rate, channels, bits, peak, language, live } }
//        requests, aborted et last ne comptent pas les aperçus.

const path = require('node:path')
const express = require('express')

const ENGINE = 9_168_428
const MODELS = [
  { id: 'whisper-small-q5', label: 'Whisper Small', description: 'Une centaine de langues. Suffit pour dicter au calme, moins précis que les autres.', size: 190_085_487 },
  { id: 'parakeet-v3-q4k', label: 'Parakeet v3', description: 'Rapide et précis. Français, anglais et 23 autres langues européennes, reconnues d’elles-mêmes.', size: 415_611_879 },
  { id: 'whisper-turbo-q5', label: 'Whisper Large v3 Turbo', description: 'Une centaine de langues, avec une bonne précision, mais nettement plus lent sur le processeur.', size: 574_041_195 },
]

module.exports = (ctx) => {
  const { app } = ctx
  const s = {
    supported: true, reason: null, engine: false, installed: new Set(), model: MODELS[0].id, language: 'auto', download: null,
    // Part du téléchargement où l'installation attend (1 : elle va au bout).
    hold: 1,
    text: 'Bonjour, ceci est un essai.', delay: 0, fail: null,
    live: [], given: null, previews: 0, warmed: 0,
    requests: 0, aborted: 0, last: null, timer: null, real: false,
  }

  const status = () => ({
    supported: s.supported,
    reason: s.reason,
    ready: s.supported && s.engine && s.installed.has(s.model),
    engine: { installed: s.engine, version: 'b5907', size: ENGINE },
    models: MODELS.map((m, i) => ({ ...m, installed: s.installed.has(m.id), recommended: i === 0 })),
    model: s.model,
    language: s.language,
    download: s.download,
  })

  function stop() {
    clearInterval(s.timer)
    s.timer = null
  }

  function advance() {
    const d = s.download
    if (d.state === 'downloading') {
      d.received = Math.min(Math.round(d.total * s.hold), d.received + Math.round(d.total * 0.12))
      if (s.fail === 'install') {
        stop()
        Object.assign(d, { state: 'error', error: 'Téléchargement interrompu : la connexion a été coupée. Réessayez.' })
      } else if (d.received >= d.total) d.state = 'verifying'
    } else if (d.state === 'verifying') d.state = 'extracting'
    else {
      stop()
      s.engine = true
      s.installed.add(d.model)
      s.model = d.model
      s.download = null
    }
  }

  const router = express.Router()
  router.use((_req, _res, next) => next(s.real ? 'router' : undefined))
  router.use(express.json())
  router.get('/status', (_req, res) => res.json(status()))
  router.patch('/', (req, res) => {
    if (req.body.model !== undefined) s.model = req.body.model || MODELS[0].id
    if (req.body.language !== undefined) s.language = req.body.language
    res.json(status())
  })
  router.post('/install', (req, res) => {
    const m = MODELS.find((x) => x.id === req.body.model)
    if (!m) return res.status(400).json({ error: 'Modèle de reconnaissance vocale inconnu.' })
    if (s.timer) return res.status(409).json({ error: 'Une installation est déjà en cours.' })
    s.download = { model: m.id, state: 'downloading', received: 0, total: m.size + (s.engine ? 0 : ENGINE), error: null }
    s.timer = setInterval(advance, 60)
    res.status(202).json(status())
  })
  router.post('/cancel', (_req, res) => {
    stop()
    s.download = null
    res.json(status())
  })
  router.delete('/models/:id', (req, res) => {
    s.installed.delete(req.params.id)
    if (s.model === req.params.id) s.model = [...s.installed][0] || MODELS[0].id
    res.json(status())
  })
  router.post('/warm', (_req, res) => {
    s.warmed += 1
    res.status(204).end()
  })
  router.post('/transcribe', express.raw({ type: 'audio/wav', limit: '64mb' }), (req, res) => {
    const b = req.body
    if (!Buffer.isBuffer(b) || b.toString('latin1', 0, 4) !== 'RIFF') return res.status(415).json({ error: 'Un corps « audio/wav » est attendu.' })
    let peak = 0
    for (let i = 44; i + 1 < b.length; i += 2) peak = Math.max(peak, Math.abs(b.readInt16LE(i)))
    const rate = b.readUInt32LE(24)
    if (req.query.live === 'partial') {
      const seconds = b.readUInt32LE(40) / 2 / rate
      s.previews += 1
      if (s.live.length && seconds >= (s.live[0].min || 0)) s.given = s.live.length > 1 ? s.live.shift() : s.live[0]
      if (!s.given) return res.status(500).json({ error: 'Pas d’aperçu.' })
      const { text, segments = text ? [{ start: 0, end: seconds, text }] : [] } = s.given
      return res.json({ text: segments.map((x) => x.text).join(' '), segments, language: 'fr', durationMs: seconds * 1000, elapsedMs: 0 })
    }
    s.requests += 1
    s.last = { rate, channels: b.readUInt16LE(22), bits: b.readUInt16LE(34), seconds: b.readUInt32LE(40) / 2 / rate, bytes: b.length, peak, language: req.query.language, live: req.query.live }
    if (!status().ready) return res.status(409).json({ error: 'La reconnaissance vocale n’est pas installée : installez-la dans Réglages › Voix.', code: 'not_installed' })
    if (s.fail === 'transcribe') return res.status(500).json({ error: 'Le moteur de reconnaissance vocale s’est arrêté. Réessayez.' })
    const timer = setTimeout(() => res.json({ text: s.text, segments: [], language: 'fr', durationMs: Math.round(s.last.seconds * 1000), elapsedMs: s.delay }), s.delay)
    res.on('close', () => {
      clearTimeout(timer)
      if (!res.writableEnded) s.aborted += 1
    })
  })
  router.use((_req, res) => res.status(404).json({ error: 'Not found' }))

  app.use('/api/speech', router)
  // Avant le vrai routeur.
  const stack = app._router.stack
  const layer = stack.pop()
  const i = stack.findIndex((l) => l.name === 'router')
  stack.splice(i === -1 ? stack.length : i, 0, layer)

  app.get('/fixture/speech', (_req, res) => res.json({ requests: s.requests, aborted: s.aborted, previews: s.previews, warmed: s.warmed, last: s.last, status: status() }))
  app.post('/fixture/speech', (req, res) => {
    const b = req.body || {}
    if (b.ready) {
      s.engine = true
      s.installed.add(MODELS[0].id)
    }
    for (const id of b.installed || []) s.installed.add(id)
    if (b.installed) s.engine = true
    for (const k of ['hold', 'text', 'delay', 'fail', 'supported', 'reason']) if (b[k] !== undefined) s[k] = b[k]
    if (b.live) Object.assign(s, { live: b.live, given: null })
    if (b.engine) {
      s.real = true
      if (b.engine === 'fake') process.env.HECTOR_SPEECH_FAKE = path.join(ctx.SERVER, 'test', 'fixtures', 'fake-speech.js')
      else delete process.env.HECTOR_SPEECH_FAKE
      process.env.FAKE_SPEECH_DELAY_MS = String(s.delay)
    }
    res.json(status())
  })
}
