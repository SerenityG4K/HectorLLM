'use strict'

/**
 * Écoute d'une vidéo ou d'un audio d'une page du navigateur intégré (outil BrowserListen,
 * docs/contrat-navigateur.md, §2.9) : les paroles horodatées, reconnues sur cette machine
 * (utils/speech). Rien n'est gardé sur le disque.
 *
 *   players(page, ref?)  → { players, total, frames, url, title } (page-scripts.js, `media`)
 *   listen(page, player, { time, signal, onStage }) →
 *     { live, duration|null, start, end, more, stopped, transcript: { state, language, segments, error } }
 *
 * Deux façons d'avoir le son :
 *   - « capture » : le lecteur joue, muet et jusqu'à 3 fois plus vite, et son son est capté dans
 *     la page. C'est la seule pour un flux (YouTube, direct) ;
 *   - « file » : le fichier du lecteur est chargé (download.js), puis lu comme un fichier vidéo
 *     (utils/media). Bien plus rapide pour un long passage, et la seule possible quand le fichier
 *     vient d'un autre site que la page : la capture y est interdite.
 *
 * `transcript.state` : comme utils/media ('ok', 'silent', 'no_audio', 'not_installed',
 * 'unsupported', 'failed'). `more` : il reste de la vidéo après `end`. `stopped` : pourquoi
 * l'écoute s'est arrêtée avant ('paused', 'stalled', 'changed', 'navigated', 'looped',
 * 'slow'), ou null.
 * Une vidéo impossible à écouter lève une Error dont `code` dit pourquoi.
 */

const fsp = require('node:fs/promises')
const path = require('node:path')
const media = require('../../media')
const { parseTime, clock } = require('../../media/time')
const { encodeWav, RATE } = require('../../speech/wav')
const { download } = require('./download')

/** Direct : durée écoutée par défaut et au plus, en secondes. */
const LIVE_SPAN = 60
const LIVE_MAX = 5 * 60
/** En deçà, la capture est aussi rapide que le chargement du fichier entier. */
const SHORT_SPAN = 60
/** Fichier chargé au plus, en octets. */
const MAX_FILE = 600 * 1024 * 1024
/** Sans nouveau son pendant ce temps, l'écoute s'arrête. */
const STALL_MS = 30000
/** Publicité qui n’en finit pas. */
const AD_MS = 240000
const POLL_MS = 400
/**
 * La page peut ramener son lecteur en arrière ou le ralentir sans fin : le son gardé et le temps
 * passé ont leurs propres bornes, au-delà de la durée demandée (secondes). Remplaçables par les tests.
 */
const limits = { sound: 60, time: 10 * 60 }

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const failure = (code, message) => Object.assign(new Error(message || code), { code })

/** Type annoncé → extension comprise par utils/media. */
const EXTENSIONS = {
  'video/mp4': 'mp4', 'video/webm': 'webm', 'video/quicktime': 'mov', 'video/x-matroska': 'mkv', 'video/x-m4v': 'm4v',
  'audio/mpeg': 'mp3', 'audio/mp3': 'mp3', 'audio/mp4': 'm4a', 'audio/x-m4a': 'm4a', 'audio/aac': 'aac', 'audio/ogg': 'ogg', 'audio/opus': 'opus',
  'audio/webm': 'webm', 'audio/wav': 'wav', 'audio/x-wav': 'wav', 'audio/wave': 'wav', 'audio/flac': 'flac', 'audio/x-flac': 'flac', 'video/ogg': 'ogg',
}

const players = (page, ref) => page.agent('media', ref || null)

// --- Passages déjà écoutés ----------------------------------------------------------------------------

/**
 * En mémoire seulement : la suite d'une transcription trop longue pour un résultat, ou un passage
 * redemandé, ne se réécoute pas.
 */
const heard = new Map()
const MAX_HEARD = 30
/** Un passage connu en partie seulement est resservi s'il en reste au moins autant, en secondes. */
const WORTH = 60

const heardKey = (page, player, duration, voice) => JSON.stringify([page.url, player.src, Math.round(duration || 0), voice.model, voice.language])

function recall(key, start, end) {
  for (const p of heard.get(key) || []) {
    if (p.start > start || (p.end < end - 1 && p.end - start < WORTH)) continue
    const stop = Math.min(end, p.end)
    return { ...p, start, end: stop, segments: p.segments.filter((s) => s.end > start && s.start < stop) }
  }
  return null
}

function remember(key, part) {
  const parts = [part, ...(heard.get(key) || [])].slice(0, 10)
  heard.delete(key)
  heard.set(key, parts)
  while (heard.size > MAX_HEARD) heard.delete(heard.keys().next().value)
}

// --- Capture ------------------------------------------------------------------------------------------

/** Échantillons à `from` Hz → 16 000 Hz (moyenne en descendant, interpolation en montant). */
function resample(pcm, from) {
  if (Math.abs(from - RATE) < 1) return pcm
  const ratio = from / RATE
  const out = new Int16Array(Math.floor(pcm.length / ratio))
  for (let i = 0; i < out.length; i++) {
    const at = i * ratio
    const a = Math.floor(at)
    if (ratio > 1) {
      const b = Math.min(pcm.length, Math.max(a + 1, Math.floor(at + ratio)))
      let sum = 0
      for (let j = a; j < b; j++) sum += pcm[j]
      out[i] = sum / (b - a)
    } else {
      const next = pcm[Math.min(pcm.length - 1, a + 1)]
      out[i] = pcm[a] + (next - pcm[a]) * (at - a)
    }
  }
  return out
}

function decode(text) {
  const parts = text.split(' ').filter(Boolean).map((t) => Buffer.from(t, 'base64'))
  const all = Buffer.concat(parts)
  return new Int16Array(all.buffer.slice(all.byteOffset, all.byteOffset + (all.length & ~1)))
}

/** Son reçu de la page : des échantillons à 16 kHz, et l'instant de la vidéo de chacun. */
class Recording {
  constructor() {
    this.parts = []
    this.length = 0
    /** Repères { at: échantillon, time: instant de la vidéo } à la fin de chaque morceau. */
    this.marks = []
  }

  add({ sampleRate, rate, time, pcm }) {
    const samples = resample(decode(pcm), sampleRate / rate)
    if (!samples.length) return
    this.parts.push(samples)
    this.length += samples.length
    this.marks.push({ at: this.length, time, from: time - samples.length / RATE })
  }

  /** Instant de la vidéo d'un moment de l'enregistrement, en secondes. */
  timeAt(second) {
    const at = second * RATE
    const mark = this.marks.find((m) => at <= m.at) || this.marks.at(-1)
    return mark ? Math.max(mark.from, mark.time - Math.max(0, mark.at - at) / RATE) : second
  }

  wav() {
    const pcm = Buffer.alloc(this.length * 2)
    let at = 0
    for (const p of this.parts) {
      Buffer.from(p.buffer, p.byteOffset, p.byteLength).copy(pcm, at)
      at += p.byteLength
    }
    return encodeWav(pcm)
  }
}

const REFUSED = {
  protected: 'this video is copy-protected (DRM): the browser does not let anything record its sound.',
  other_site: 'the browser does not let the page\'s sound be recorded, because the video comes from another site, and its file could not be loaded separately.',
  not_loaded: 'the player did not start: the video may need a click, a sign-in or a choice on the page first.',
  held: 'the page pauses it at once, probably because it waits for something first (a cookie banner, a sign-in, a warning to accept). Take a screenshot or read the page, deal with what it asks, then call BrowserListen again.',
  silent_player: 'the player stopped loading before any sound came. Reload the page with BrowserNavigate {"url": "reload"}, then call BrowserListen again.',
  ad: 'an advertisement was still playing after 3 minutes.',
  unsupported: 'this browser cannot record the sound of a page.',
}

async function capture(page, player, { start, end, span, signal, onStage, touch }) {
  const recording = new Recording()
  let state = null
  const began = Date.now()
  let last = began
  let stopped = null
  let was = null
  signal?.throwIfAborted()
  const url = page.url
  await page.agent('listenStart', { ref: player.ref, start, end: Number.isFinite(end) ? end : null, span })
  try {
    for (;;) {
      await sleep(POLL_MS)
      signal?.throwIfAborted()
      state = await page.agent('listenRead')
      if (state.state === 'none') {
        // Nouveau document : la page a changé pendant l'écoute.
        if (!recording.length) throw failure('navigated', `the page changed (from ${url}) before anything was heard.`)
        stopped = 'navigated'
        break
      }
      for (const c of state.chunks) recording.add(c)
      if (state.chunks.length || state.state !== was) last = Date.now()
      was = state.state
      if (state.state === 'done' || state.state === 'error') break
      if ((state.state === 'listening' && Date.now() - last > STALL_MS) || (state.state === 'ad' && Date.now() - last > AD_MS)) {
        stopped = 'stalled'
        break
      }
      const total = state.live ? span : Math.min(end, state.duration ?? end) - start
      if (recording.length > (total + limits.sound) * RATE || Date.now() - began > (total * 1.25 + limits.time) * 1000) {
        stopped = recording.length > (total + limits.sound) * RATE ? 'looped' : 'slow'
        break
      }
      touch?.()
      const done = state.origin === null ? 0 : state.time - (state.live ? state.origin : start)
      onStage?.(state.state === 'ad' ? 'ad' : 'listen', total > 0 && Number.isFinite(total) ? Math.max(0, Math.min(1, done / total)) : null)
    }
  } finally {
    if (state?.state !== 'done' && state?.state !== 'error') await page.agent('listenStop').catch(() => {})
  }
  if (state.state === 'error' && !recording.length) throw Object.assign(failure(state.code, REFUSED[state.code] || state.error), { duration: state.duration ?? null })
  if (state.state === 'error') stopped = 'stalled'
  if (state.state === 'done' && ['paused', 'stalled', 'changed'].includes(state.reason)) stopped = state.reason
  // Arrêté avant une seconde de son : rien n'a vraiment été entendu, ce n'est pas un silence.
  if (stopped && recording.length < RATE) throw failure(stopped === 'paused' ? 'held' : stopped === 'stalled' ? 'silent_player' : 'not_loaded')
  const origin = state.live ? 0 : start
  const shift = state.live ? recording.marks[0]?.from ?? 0 : 0
  return {
    recording, live: Boolean(state.live), duration: state.duration ?? null, stopped, shift,
    end: recording.length ? Math.max(origin, recording.marks.at(-1).time - shift) : origin,
  }
}

// --- Fichier du lecteur -------------------------------------------------------------------------------

/** Charge le fichier du lecteur dans `dir`, sans suivre une page vers un service de cette machine. */
async function loadFile(page, src, dir, { signal, onStage, touch }) {
  try {
    return await download(src, {
      page: page.url, maxBytes: MAX_FILE, signal,
      name: (type, url) => {
        const named = path.extname(url.pathname).slice(1).toLowerCase()
        const ext = EXTENSIONS[type] || (media.kindOf(named) ? named : null)
        if (!ext) throw new Error(`its type (${type || 'unknown'}) is not a video or audio file.`)
        return path.join(dir, `media.${ext}`)
      },
      onProgress: (p) => { touch?.(); onStage?.('load', p) },
    })
  } catch (err) {
    if (signal?.aborted || err.name === 'AbortError') throw err
    throw failure('failed', err.message)
  }
}

function fromFile(page, player, { time, signal, onStage, touch }) {
  return media.withTempDir(async (dir) => {
    const file = await loadFile(page, player.src, dir, { signal, onStage, touch })
    const r = await media.readMedia(file, await fsp.stat(file), { time, keep: false, signal, onStage: (stage, p) => { touch?.(); onStage?.(stage === 'extract' ? 'load' : stage, p ?? null) } })
    if (r.transcript.state === 'failed') throw failure('failed', r.transcript.error)
    return { live: false, duration: r.durationMs === null ? player.duration : r.durationMs / 1000, start: r.start, end: r.end, stopped: null, transcript: r.transcript }
  })
}

// --- Écoute -------------------------------------------------------------------------------------------

async function fromSound(page, player, voice, { start, end, span, signal, onStage, touch }) {
  const r = await capture(page, player, { start, end, span, signal, onStage, touch })
  const base = { live: r.live, duration: r.duration, start: r.live ? 0 : start, end: Number.isFinite(r.end) ? r.end : start, stopped: r.stopped }
  if (!r.recording.length) return { ...base, transcript: { state: 'silent', segments: [] } }
  const t = await media.transcribe(voice, { audio: r.recording.wav() }, { start: 0, signal, onStage: (stage, p) => { touch?.(); onStage?.(stage, p) } })
  const at = (s) => Math.max(base.start, r.recording.timeAt(s) - r.shift)
  return { ...base, transcript: { ...t, segments: t.segments.map((s) => ({ start: at(s.start), end: at(s.end), text: s.text })) } }
}

async function listen(page, player, { time = null, signal, onStage } = {}) {
  const asked = time ? parseTime(time) : { start: 0, end: null }
  const { start } = asked
  const limit = start + media.MAX_SPAN
  const end = Math.min(asked.end ?? limit, limit)
  const voice = await media.speechState()
  if (voice.missing) return { live: player.live, duration: player.duration, start, end: start, more: false, stopped: null, transcript: { state: voice.missing, segments: [] } }
  if (player.duration !== null && start >= player.duration) throw failure('past_end')

  // Sans durée connue (publicité en cours, lecteur pas encore chargé), la vidéo n'est pas reconnue.
  const known = player.live || player.duration === null ? null : recall(heardKey(page, player, player.duration, voice), start, Math.min(end, player.duration))
  let r
  if (known) {
    r = { live: false, duration: player.duration, start, end: known.end, stopped: null, transcript: { state: known.segments.length ? 'ok' : 'silent', language: known.language, segments: known.segments } }
  } else {
    const touch = () => page.backend?.manager?.touch?.()
    const span = Math.min(LIVE_MAX, asked.end === null ? LIVE_SPAN : asked.end - start)
    const options = { start, end, span, time, signal, onStage, touch }
    const sound = () => fromSound(page, player, voice, options)
    // Un fichier seul (ni flux ni liste de lecture) peut être lu en entier d'un coup.
    const file = player.src && !player.live && !/\.(?:m3u8|mpd)(?:$|[?#])/i.test(player.src) ? () => fromFile(page, player, options) : null
    const long = Math.min(end, player.duration ?? end) - start > SHORT_SPAN
    const ways = !file ? [sound] : long ? [file, sound] : [sound, file]
    let first = null
    for (const way of ways) {
      try {
        r = await way()
        break
      } catch (err) {
        if (signal?.aborted || err.name === 'AbortError' || ['past_end', 'no_audio', 'navigated'].includes(err.code)) throw err
        // La seconde voie échoue aussi : la raison donnée par la page est la plus parlante.
        if (!first || (err.code && err.code !== 'failed')) first = err
      }
    }
    if (!r) throw first
    if (!r.live && ['ok', 'silent'].includes(r.transcript.state) && r.end > start) remember(heardKey(page, player, player.duration ?? r.duration, voice), { start, end: r.end, language: r.transcript.language || null, segments: r.transcript.segments })
  }
  // Une seconde de grâce : un reste plus court ne vaut pas un second appel.
  const left = !r.live && r.duration !== null && r.duration > r.end + 1
  return { ...r, more: left && (asked.end === null || asked.end > r.end + 1) }
}

/** Erreur d'une vidéo impossible à écouter → phrase pour le modèle. */
function explain(err, player) {
  if (err.code === 'past_end') return `time starts after the end: this ${player.kind} is ${clock(Math.round(err.duration ?? player.duration ?? 0))} long. Choose a time before that.`
  return `This ${player.kind} cannot be listened to: ${REFUSED[err.code] || err.message}`
}

module.exports = { players, listen, explain, LIVE_MAX, _limits: limits, _heard: heard, _resample: resample, _Recording: Recording }
