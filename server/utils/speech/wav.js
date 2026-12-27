'use strict'

/**
 * Lecture des WAV de la reconnaissance vocale : PCM 16 bits, mono, 16 kHz (rien d'autre).
 *
 *   openWav(chemin | Buffer)      → { frames, read(début, nombre), close() }
 *   measure(wav, signal)          → niveau (RMS) de chaque fenêtre de 100 ms
 *   isSilent(levels, a, b)        → rien d'audible entre deux échantillons ?
 *   planChunks(levels, frames, s) → morceaux de `s` secondes au plus, coupés aux silences
 *   encodeWav(pcm)                → octets d'un WAV complet
 */

const fsp = require('node:fs/promises')

const RATE = 16000
/** Fenêtre de mesure du niveau : 100 ms. */
const WINDOW = RATE / 10
/**
 * En dessous de ce niveau (sur 32768, environ −64 dBFS), une fenêtre est muette : micro coupé ou
 * fichier vide. Une voix faible devant un micro mal réglé reste bien au-dessus.
 */
const SILENCE_RMS = 20
/** Fenêtres audibles nécessaires : le clic d'une touche n'en fait qu'une. */
const MIN_AUDIBLE = 2
/** Recherche du silence où couper : dans les 30 dernières secondes du morceau. */
const CUT_SEARCH = 30 * RATE
/** Lecture par blocs de 64 fenêtres, pour rendre la main entre deux. */
const BLOCK = WINDOW * 64

function badAudio(message) {
  return Object.assign(new Error(message), { status: 400, code: 'bad_audio' })
}

const FORMAT_ERROR = 'Format audio non pris en charge : un WAV PCM 16 bits, mono, 16 kHz est attendu.'

async function reader(source) {
  if (Buffer.isBuffer(source)) {
    return { size: source.length, read: async (pos, len) => source.subarray(pos, Math.min(pos + len, source.length)), close: async () => {} }
  }
  let fh
  try { fh = await fsp.open(source, 'r') } catch { throw badAudio('Fichier audio introuvable ou illisible.') }
  const { size } = await fh.stat()
  return {
    size,
    read: async (pos, len) => {
      const buf = Buffer.alloc(Math.max(0, Math.min(len, size - pos)))
      let got = 0
      while (got < buf.length) {
        const { bytesRead } = await fh.read(buf, got, buf.length - got, pos + got)
        if (!bytesRead) break
        got += bytesRead
      }
      return buf.subarray(0, got)
    },
    close: () => fh.close(),
  }
}

/** Position et taille des données, après vérification du format. */
async function locate(r) {
  const head = await r.read(0, 12)
  if (head.length < 12 || head.toString('latin1', 0, 4) !== 'RIFF' || head.toString('latin1', 8, 12) !== 'WAVE') throw badAudio('Ce n’est pas un fichier WAV.')
  let pos = 12
  let format = false
  while (pos + 8 <= r.size) {
    const h = await r.read(pos, 8)
    const id = h.toString('latin1', 0, 4)
    const size = h.readUInt32LE(4)
    if (id === 'fmt ') {
      const f = await r.read(pos + 8, Math.min(size, 40))
      if (f.length < 16) throw badAudio(FORMAT_ERROR)
      let tag = f.readUInt16LE(0)
      // WAVE_FORMAT_EXTENSIBLE : le vrai format est au début du sous-format.
      if (tag === 0xfffe && f.length >= 26) tag = f.readUInt16LE(24)
      if (tag !== 1 || f.readUInt16LE(2) !== 1 || f.readUInt32LE(4) !== RATE || f.readUInt16LE(14) !== 16) throw badAudio(FORMAT_ERROR)
      format = true
    } else if (id === 'data') {
      if (!format) throw badAudio(FORMAT_ERROR)
      // Taille inconnue (flux : 0xFFFFFFFF) ou fichier tronqué : on s'arrête à la fin du fichier.
      return { offset: pos + 8, bytes: Math.min(size, r.size - pos - 8) }
    }
    pos += 8 + size + (size % 2)
  }
  if (!format) throw badAudio(FORMAT_ERROR)
  return { offset: r.size, bytes: 0 }
}

async function openWav(source) {
  const r = await reader(source)
  try {
    const { offset, bytes } = r.size ? await locate(r) : { offset: 0, bytes: 0 }
    const frames = Math.floor(bytes / 2)
    return {
      frames,
      read: (start, count) => r.read(offset + start * 2, Math.max(0, Math.min(count, frames - start)) * 2),
      close: r.close,
    }
  } catch (err) {
    await r.close()
    throw err
  }
}

/** Écart type d'une fenêtre : un décalage continu du micro ne compte pas comme du son. */
function level(buf) {
  const n = buf.length >> 1
  if (!n) return 0
  let sum = 0
  let squares = 0
  for (let i = 0; i < n; i++) {
    const v = buf.readInt16LE(i * 2)
    sum += v
    squares += v * v
  }
  return Math.sqrt(Math.max(0, squares / n - (sum / n) ** 2))
}

async function measure(wav, signal) {
  const levels = new Float32Array(Math.ceil(wav.frames / WINDOW))
  for (let at = 0; at < wav.frames; at += BLOCK) {
    if (signal?.aborted) break
    const block = await wav.read(at, BLOCK)
    for (let i = 0; i < block.length; i += WINDOW * 2) levels[(at + i / 2) / WINDOW] = level(block.subarray(i, i + WINDOW * 2))
    await new Promise(setImmediate)
  }
  return levels
}

function isSilent(levels, start, end) {
  let audible = 0
  for (let i = Math.floor(start / WINDOW); i < Math.min(levels.length, Math.ceil(end / WINDOW)); i++) {
    if (levels[i] >= SILENCE_RMS && ++audible >= MIN_AUDIBLE) return false
  }
  return true
}

/** Endroit le plus calme (300 ms) entre deux échantillons. */
function quietest(levels, from, to) {
  let best = to
  let min = Infinity
  for (let i = Math.floor(from / WINDOW); (i + 3) * WINDOW <= to; i++) {
    const v = levels[i] + levels[i + 1] + levels[i + 2]
    // À égalité, le plus tardif : des morceaux aussi longs que possible.
    if (v <= min) { min = v; best = i * WINDOW + WINDOW * 1.5 }
  }
  return best
}

function planChunks(levels, frames, seconds) {
  const max = Math.floor(seconds * RATE)
  const chunks = []
  let start = 0
  // Un reste de moins de 10 % est laissé au dernier morceau plutôt que d'en faire un de trop.
  while (frames - start > max * 1.1) {
    const end = quietest(levels, start + Math.max(max - CUT_SEARCH, max / 2), start + max)
    chunks.push({ start, end })
    start = end
  }
  if (frames > start) chunks.push({ start, end: frames })
  return chunks
}

function encodeWav(pcm) {
  const h = Buffer.alloc(44)
  h.write('RIFF', 0, 'latin1')
  h.writeUInt32LE(36 + pcm.length, 4)
  h.write('WAVEfmt ', 8, 'latin1')
  h.writeUInt32LE(16, 16)
  h.writeUInt16LE(1, 20)
  h.writeUInt16LE(1, 22)
  h.writeUInt32LE(RATE, 24)
  h.writeUInt32LE(RATE * 2, 28)
  h.writeUInt16LE(2, 32)
  h.writeUInt16LE(16, 34)
  h.write('data', 36, 'latin1')
  h.writeUInt32LE(pcm.length, 40)
  return Buffer.concat([h, pcm])
}

module.exports = { RATE, WINDOW, openWav, measure, isSilent, planChunks, encodeWav }
