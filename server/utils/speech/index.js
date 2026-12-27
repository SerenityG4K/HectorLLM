'use strict'

/**
 * Reconnaissance vocale locale (docs/contrat-voix.md, §1).
 *
 *   status()                       état complet (GET /api/speech/status)
 *   ready()                        moteur et modèle choisi installés ?
 *   transcribeFile(wav, options)   → { text, segments: [{ start, end, text }], language, durationMs }
 *   warmUp()                       charge le modèle d'avance : une dictée commence
 *   install(id), cancel(), removeModel(id), configure({ model, language })
 *   sweepOnce()                    efface ce qu'un arrêt brutal a laissé (au lancement)
 *
 * `transcribeFile` : `wav` = chemin (ou octets) d'un WAV PCM 16 bits, mono, 16 kHz ; options
 * { language: 'auto'|'fr'|… (défaut : le réglage), signal: AbortSignal, onProgress: (0..1) => void,
 * live: true (extrait d'une dictée en cours : le modèle reste chargé pour le suivant) } ;
 * `start` et `end` en secondes. Un audio vide ou silencieux rend un texte vide. Rejette avec
 * err.code = 'not_installed' si le moteur ou le modèle manque, 'bad_audio' si le fichier n'est pas
 * le WAV attendu, et err.name = 'AbortError' après un arrêt.
 *
 * Tout se passe sur cette machine et sur le processeur. Ni l'audio ni le texte ne vont dans un
 * journal, et l'audio de travail (`<données>/speech/tmp/`) est effacé après chaque appel.
 *
 * Tests : HECTOR_SPEECH_FAKE=<script.js> remplace les programmes (test/fixtures/fake-speech.js) et
 * tout est réputé installé, sauf si HECTOR_SPEECH_CATALOGUE donne aussi un catalogue de test.
 */

const catalogue = require('./catalogue')
const installer = require('./install')
const engine = require('./engine')
const wavs = require('./wav')
const { normalizeLanguage, normalizeSpeech } = require('./settings')

/** Les programmes lisent mal un extrait de moins d'une seconde : complété par du silence. */
const MIN_FRAMES = Math.round(wavs.RATE * 1.2)

function setting() {
  return normalizeSpeech(require('../../models/setting').loadSettings().speech)
}

function save(patch) {
  require('../../models/setting').saveSettings({ speech: patch })
}

/** Modèle choisi, à défaut le premier installé, à défaut le plus léger. */
function currentModel(chosen = setting().model) {
  const list = catalogue.models()
  return list.find((m) => m.id === chosen) || list.find(installer.modelInstalled) || list[0]
}

let swept = false

/** Restes d'un arrêt brutal d'Hector (audio de travail, téléchargement partiel) : une fois, au lancement. */
function sweepOnce() {
  if (swept) return
  swept = true
  engine.sweep(installer.root()).catch(() => {})
  installer.sweep().catch(() => {})
}

function status() {
  sweepOnce()
  const reason = installer.unsupportedReason()
  const { model: chosen, language } = setting()
  const current = currentModel(chosen)
  const engineInfo = catalogue.engine()
  const installed = installer.engineInstalled()
  return {
    supported: !reason,
    reason,
    ready: !reason && installed && installer.modelInstalled(current),
    engine: { installed, version: engineInfo.version, size: engineInfo.size },
    models: catalogue.models().map((m) => ({ id: m.id, label: m.label, description: m.description, size: m.size, installed: installer.modelInstalled(m), recommended: m.recommended })),
    model: current.id,
    language,
    download: installer.snapshot(),
  }
}

function ready() {
  return !installer.unsupportedReason() && installer.engineInstalled() && installer.modelInstalled(currentModel())
}

async function install(id) {
  await installer.install(id, (done) => save({ model: done }))
  return status()
}

async function cancel() {
  await installer.cancel()
  return status()
}

async function removeModel(id) {
  await engine.cool()
  await installer.removeModel(id)
  if (setting().model === id) save({ model: null })
  return status()
}

/** Réglages de la dictée ; une valeur inconnue est refusée (400). */
function configure(patch) {
  const bad = (message) => Object.assign(new Error(message), { status: 400 })
  const next = {}
  if (patch?.model !== undefined) {
    if (patch.model !== null && !catalogue.findModel(patch.model)) throw bad('Modèle de reconnaissance vocale inconnu.')
    next.model = patch.model
  }
  if (patch?.language !== undefined) {
    next.language = normalizeLanguage(patch.language)
    if (!next.language) throw bad('Langue inconnue : « auto » ou un code comme « fr » ou « en ».')
  }
  if (Object.keys(next).length) save(next)
  if (next.model !== undefined) engine.cool()
  return status()
}

/** Ce qu'il faut au moteur pour lancer le programme d'un modèle. */
const programOf = (model) => ({ kind: model.kind, root: installer.root(), engineDir: installer.engineDir(), model: `models/${model.file}` })

function warmUp() {
  if (ready()) engine.warmUp(programOf(currentModel()))
}

async function transcribeFile(source, { language, signal, onProgress, live = false } = {}) {
  if (!ready()) {
    throw Object.assign(new Error(installer.unsupportedReason() || 'La reconnaissance vocale n’est pas installée : installez-la dans Réglages › Voix.'), { code: 'not_installed', status: 409 })
  }
  sweepOnce()
  const model = currentModel()
  const program = engine.PROGRAMS[model.kind]
  const lang = normalizeLanguage(language === undefined ? setting().language : language) || 'auto'
  const wav = await wavs.openWav(source)
  try {
    const total = wav.frames
    const duration = total / wavs.RATE
    const levels = await wavs.measure(wav, signal)
    if (signal?.aborted) throw engine.aborted()
    // Les modèles inventent du texte dans le silence : ces morceaux ne leur sont pas donnés.
    const chunks = wavs.planChunks(levels, total, program.chunkSeconds).filter((c) => !wavs.isSilent(levels, c.start, c.end))
    const work = chunks.reduce((n, c) => n + c.end - c.start, 0)
    const texts = []
    const segments = []
    let detected = null
    let done = 0
    const report = (frames) => { try { onProgress?.(work ? Math.min(1, frames / work) : 1) } catch { /* l'affichage ne doit rien arrêter */ } }
    for (const { start, end } of chunks) {
      const frames = end - start
      let pcm = await wav.read(start, frames)
      if (pcm.length < MIN_FRAMES * 2) pcm = Buffer.concat([pcm], MIN_FRAMES * 2)
      const r = await engine.transcribeChunk({
        ...programOf(model), wav: wavs.encodeWav(pcm), seconds: frames / wavs.RATE, language: lang, live, signal,
        onProgress: (p) => report(done + p * frames),
      })
      done += frames
      report(done)
      if (!r.text) continue
      texts.push(r.text)
      detected = detected || r.language
      const from = start / wavs.RATE
      const to = end / wavs.RATE
      const at = (s) => Math.round(Math.min(to, Math.max(from, from + s)) * 100) / 100
      // Sans horodatage : un seul segment, de la durée du morceau.
      const list = r.segments.length ? r.segments : [{ start: 0, end: to - from, text: r.text }]
      for (const s of list) segments.push({ start: at(s.start), end: Math.max(at(s.start), at(s.end)), text: s.text })
    }
    if (!chunks.length) report(0)
    return { text: texts.join(' '), segments, language: detected, durationMs: Math.round(duration * 1000) }
  } finally {
    await wav.close().catch(() => {})
  }
}

module.exports = { status, ready, warmUp, transcribeFile, install, cancel, removeModel, configure, sweepOnce }
