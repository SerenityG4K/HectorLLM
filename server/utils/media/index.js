'use strict'

/**
 * Lecture d'un fichier audio ou vidéo pour l'outil Read d'Hector Code (docs/contrat-voix.md,
 * §3) : durée, paroles horodatées, et images réparties d'une vidéo. Le son et les images sont
 * extraits par `extract.js`, les paroles reconnues sur cette machine par `utils/speech`.
 *
 *   kindOf(extension)  → 'audio' | 'video' | null
 *   readMedia(file, stat, { time, maxImages, keep, signal, onStage }) →
 *     { kind, durationMs|null, hasAudio, width, height, start, end, whole, more,
 *       images: [{ timeMs, url }], imagesError, soundEnd, transcript: { state, language, segments, error } }
 *
 * `keep: false` : rien n'est gardé en cache (média d'une page web, voir code/browser/listen.js).
 * `transcript.state` : 'ok', 'silent' (rien de reconnu), 'no_audio', 'not_installed',
 * 'unsupported' (pas de reconnaissance vocale sur ce système), 'failed'.
 * `soundEnd` : instant où le son s'arrête bien avant la fin de la partie lue (fichier abîmé ou coupé,
 * piste plus courte que les images) ; null sinon.
 * `more` : la lecture s'arrête avant la fin demandée (MAX_SPAN) ; elle reprend à `end`.
 */

const fsp = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const cache = require('./cache')
const { extract } = require('./extract')
const { parseTime, clock } = require('./time')

const AUDIO = new Set(['mp3', 'wav', 'm4a', 'aac', 'ogg', 'opus', 'flac', 'wma'])
const VIDEO = new Set(['mp4', 'm4v', 'mov', 'mkv', 'webm', 'avi', 'wmv'])
/** Durée lue au plus par appel, en secondes. */
const MAX_SPAN = 30 * 60
/** Écart toléré entre la fin du son et celle de la partie lue, en secondes. */
const SOUND_GAP = 5
const TEMP_PREFIX = 'hector-media-'

const kindOf = (ext) => (AUDIO.has(ext) ? 'audio' : VIDEO.has(ext) ? 'video' : null)

/** Remplaçable dans les tests. */
const deps = {
  speech: () => require('../speech'),
  extract,
}

/** Module de reconnaissance vocale et ses réglages, ou { missing } s'il n'est pas prêt. */
async function speechState() {
  try {
    const speech = deps.speech()
    const { supported, model, language } = await speech.status()
    if (supported === false) return { missing: 'unsupported' }
    if (!(await speech.ready())) return { missing: 'not_installed' }
    return { speech, model, language: language || 'auto' }
  } catch {
    return { missing: 'not_installed' }
  }
}

// --- Dossier de travail : la voix n'y reste jamais ---------------------------------------------------

let swept = false

/** Restes d'un arrêt brutal, une fois par lancement. */
async function sweep() {
  if (swept) return
  swept = true
  for (const name of await fsp.readdir(os.tmpdir()).catch(() => [])) {
    if (!name.startsWith(TEMP_PREFIX)) continue
    const dir = path.join(os.tmpdir(), name)
    const stat = await fsp.stat(dir).catch(() => null)
    if (stat && Date.now() - stat.mtimeMs > 6 * 3600 * 1000) await fsp.rm(dir, { recursive: true, force: true }).catch(() => {})
  }
}

async function withTempDir(work) {
  await sweep()
  const dir = await fsp.mkdtemp(path.join(os.tmpdir(), TEMP_PREFIX))
  try {
    return await work(dir)
  } finally {
    await fsp.rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 }).catch(() => {})
  }
}

let queue = Promise.resolve()

/** Une lecture à la fois : plusieurs vidéos décodées ensemble prendraient toute la mémoire. */
function inTurn(work) {
  const mine = queue.then(work)
  queue = mine.catch(() => {})
  return mine
}

// --- Lecture -----------------------------------------------------------------------------------------

/** Instant où s'arrête le son extrait (WAV 16 kHz, mono, 16 bits) ; null si le fichier est vide. */
async function endOfSound(wav, start) {
  const bytes = (await fsp.stat(wav)).size - 44
  return bytes > 0 ? start + bytes / 32000 : null
}

async function transcribe(voice, media, { start, signal, onStage }) {
  onStage?.('transcribe', 0)
  try {
    const r = await voice.speech.transcribeFile(media.audio, { language: voice.language, signal, onProgress: (p) => onStage?.('transcribe', p) })
    const segments = (r.segments || [])
      .map((s) => ({ start: start + s.start, end: start + s.end, text: String(s.text || '').replace(/\s+/g, ' ').trim() }))
      .filter((s) => s.text)
    return { state: segments.length ? 'ok' : 'silent', language: r.language || null, segments }
  } catch (err) {
    if (signal?.aborted || err.name === 'AbortError') throw err
    if (err.code === 'not_installed') return { state: 'not_installed', segments: [] }
    return { state: 'failed', segments: [], error: err.message }
  }
}

async function readMedia(file, stat, { time = null, maxImages = 0, keep = true, signal, onStage } = {}) {
  const asked = time ? parseTime(time) : { start: 0, end: null }
  const { start } = asked
  const limit = start + MAX_SPAN
  const end = asked.end === null ? limit : Math.min(asked.end, limit)
  return inTurn(() => read(file, stat, { start, end, limit, asked, maxImages, keep, signal, onStage }))
}

async function read(file, stat, { start, end, limit, asked, maxImages, keep, signal, onStage }) {
  signal?.throwIfAborted()
  const voice = await speechState()
  const name = voice.missing || !keep ? null : cache.key(file, stat, voice)
  const known = name && await cache.find(name, start, end)
  const frames = kindOf(path.extname(file).slice(1).toLowerCase()) === 'video' ? maxImages : 0

  return withTempDir(async (dir) => {
    let media = null
    if (known && (!frames || !known.info.hasVideo)) {
      media = { ...known.info, audio: null, frames: [] }
    } else {
      onStage?.('extract')
      media = await deps.extract({ file, dir, start, end, frames, audio: !voice.missing && !known, signal })
    }
    const duration = media.durationMs === null ? null : media.durationMs / 1000
    if (duration !== null && start >= duration && !media.frames.length && !media.audio) {
      throw new Error(`time starts at ${clock(start)}, but this recording is ${clock(duration)} long: choose a time before that.`)
    }

    const heard = known ? known.part.heard ?? null : media.audio ? await endOfSound(media.audio, start) : null
    let transcript
    if (known) transcript = { state: known.part.segments.length ? 'ok' : 'silent', language: known.part.language, segments: known.part.segments }
    else if (!media.hasAudio) transcript = { state: 'no_audio', segments: [] }
    else if (voice.missing) transcript = { state: voice.missing, segments: [] }
    else if (media.audioError) transcript = { state: 'failed', segments: [], error: media.audioError }
    else if (!media.audio) transcript = { state: 'silent', segments: [] }
    else {
      transcript = await transcribe(voice, media, { start, signal, onStage })
      if (name && (transcript.state === 'ok' || transcript.state === 'silent')) {
        const { durationMs, hasAudio, hasVideo, width, height } = media
        const part = { start, end, heard, language: transcript.language || null, segments: transcript.segments }
        await cache.store(name, { durationMs, hasAudio, hasVideo, width, height }, part).catch(() => {})
      }
    }

    const images = []
    for (const f of media.frames) images.push({ timeMs: f.timeMs, url: `data:image/jpeg;base64,${(await fsp.readFile(f.path)).toString('base64')}` })
    const stop = duration === null ? end : Math.min(end, duration)
    // Une seconde de grâce : un reste plus court ne vaut pas un second appel.
    const left = duration !== null && duration > stop + 1
    return {
      kind: media.hasVideo ? 'video' : 'audio',
      durationMs: media.durationMs, hasAudio: media.hasAudio, width: media.width, height: media.height,
      start, end: stop,
      whole: start === 0 && !left,
      more: left && (asked.end === null || asked.end > limit),
      images, imagesError: media.videoError || null, transcript,
      soundEnd: heard !== null && duration !== null && stop - heard > SOUND_GAP ? heard : null,
    }
  })
}

/** Lignes « [02:15] texte » d'une transcription, dans la place donnée ; `cutAt` : instant où elle s'arrête faute de place. */
function transcriptLines(segments, room) {
  const lines = []
  let size = 0
  for (const s of segments) {
    const line = `[${clock(s.start, { pad: true })}] ${s.text}`
    if (lines.length && size + line.length + 1 > room) return { lines, cutAt: s.start }
    lines.push(line)
    size += line.length + 1
  }
  return { lines, cutAt: null }
}

module.exports = { kindOf, readMedia, speechState, transcribe, withTempDir, transcriptLines, MAX_SPAN, _deps: deps }
