'use strict'

// Reconnaissance vocale locale (/api/speech, docs/contrat-voix.md §1) :
//   GET    /status        moteur, modèles, réglages, installation en cours
//   PATCH  /              { model?, language? } → état
//   POST   /install       { model } → 202 et l'état ; télécharge en tâche de fond
//   POST   /cancel        arrête l'installation, efface les fichiers partiels → état
//   DELETE /models/:id    → état
//   POST   /warm          une dictée commence : charge le modèle d'avance → 204
//   POST   /transcribe?language=auto|fr|…[&live=partial|final]   corps = WAV 16 kHz mono
//          → { text, segments: [{ start, end, text }], language, durationMs, elapsedMs }
//          live : aperçu pendant l'écoute, ou fin de la dictée ; le modèle reste chargé
// Erreurs : { error, code? }. Ni l'audio ni le texte ne sont écrits dans un journal.

const express = require('express')
const { normalizeLanguage } = require('../utils/speech/settings')

const speech = () => require('../utils/speech')

// Fenêtre fermée pendant une transcription : le serveur est tué net et la voix reste sur le
// disque. Effacée au lancement suivant, même si personne ne dicte plus.
setTimeout(() => { try { speech().sweepOnce() } catch { /* au prochain usage */ } }, 1000).unref()

const router = express.Router()

const MAX_AUDIO_BYTES = 64 * 1024 * 1024
const AUDIO_TYPES = ['audio/wav', 'audio/x-wav', 'audio/wave', 'audio/vnd.wave']

// Protection anti « DNS rebinding » (comme /api/code), et pages web tenues à l'écart (comme le
// terminal) : le client natif n'envoie jamais d'en-tête Origin, une page toujours.
const ALLOWED_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d{1,5})?$/i
router.use((req, res, next) => {
  if (!ALLOWED_HOST.test(String(req.headers.host || ''))) return res.status(403).json({ error: 'Hôte non autorisé.' })
  if (req.headers.origin !== undefined) return res.status(403).json({ error: 'Origine non autorisée : la reconnaissance vocale n’accepte que le client d’Hector.' })
  next()
})

function fail(res, err) {
  const status = Number.isInteger(err?.status) && err.status >= 400 && err.status < 600 ? err.status : 500
  // Erreur imprévue : son origine seulement, jamais son contenu.
  if (!err?.status) console.error('[voix]', err?.code || err?.name || 'erreur', String(err?.stack || '').split('\n').find((l) => /^\s+at /.test(l))?.trim() || '')
  res.status(status).json({ error: err?.status ? err.message : 'La reconnaissance vocale a rencontré une erreur imprévue.', ...(typeof err?.code === 'string' ? { code: err.code } : {}) })
}

const guarded = (fn) => async (req, res) => {
  try { await fn(req, res) } catch (err) { fail(res, err) }
}

router.get('/status', guarded((_req, res) => { res.json(speech().status()) }))

router.patch('/', guarded((req, res) => { res.json(speech().configure(req.body)) }))

router.post('/install', guarded(async (req, res) => { res.status(202).json(await speech().install(req.body?.model)) }))

router.post('/cancel', guarded(async (_req, res) => { res.json(await speech().cancel()) }))

router.delete('/models/:id', guarded(async (req, res) => { res.json(await speech().removeModel(req.params.id)) }))

router.post('/warm', guarded((_req, res) => { speech().warmUp(); res.status(204).end() }))

function audioOnly(req, res, next) {
  const type = String(req.headers['content-type'] || '').split(';')[0].trim().toLowerCase()
  if (!AUDIO_TYPES.includes(type)) return res.status(415).json({ error: 'Un corps « audio/wav » est attendu.' })
  if (!normalizeLanguage(req.query.language)) return res.status(400).json({ error: 'Langue inconnue : « auto » ou un code comme « fr » ou « en ».' })
  next()
}

router.post('/transcribe', audioOnly, express.raw({ type: () => true, limit: MAX_AUDIO_BYTES }), guarded(async (req, res) => {
  const started = Date.now()
  const abort = new AbortController()
  res.on('close', () => { if (!res.writableEnded) abort.abort() })
  try {
    const r = await speech().transcribeFile(Buffer.isBuffer(req.body) ? req.body : Buffer.alloc(0), {
      language: req.query.language || undefined,
      live: req.query.live !== undefined,
      signal: abort.signal,
    })
    res.json({ text: r.text, segments: r.segments, language: r.language, durationMs: r.durationMs, elapsedMs: Date.now() - started })
  } catch (err) {
    if (!abort.signal.aborted) throw err
  }
}))

// Corps refusé avant le gestionnaire : message propre à l'audio.
// eslint-disable-next-line no-unused-vars
router.use((err, _req, res, next) => {
  if (err?.type === 'entity.too.large') return res.status(413).json({ error: `Enregistrement trop long (${MAX_AUDIO_BYTES / 1048576} Mo au plus).`, code: 'too_large' })
  if (err?.type === 'request.aborted') return res.destroy()
  next(err)
})

module.exports = router
