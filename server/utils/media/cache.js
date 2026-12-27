'use strict'

/**
 * Transcriptions déjà faites, dans `<données>/speech/cache/` : un fichier JSON par
 * enregistrement (chemin, taille, date), modèle et langue, qui contient les extraits transcrits.
 * Relire le même passage, ou une partie, ne refait donc pas le calcul.
 *
 *   key(file, stat, speech)          → nom du fichier de cache
 *   find(key, start, end)            → { info, part } | null
 *   store(key, info, part)
 *
 * `info` : { durationMs, hasAudio, hasVideo, width, height } ; `part` : { start, end, language,
 * heard (fin du son extrait), segments: [{ start, end, text }] }, en secondes depuis le début de l'enregistrement.
 */

const fsp = require('node:fs/promises')
const path = require('node:path')
const crypto = require('node:crypto')
const { dataDir } = require('../database')

const VERSION = 1
/** Enregistrements gardés, et extraits par enregistrement : les plus récents. */
const MAX_FILES = 200
const MAX_PARTS = 20
/** Un segment plus long n'est pas horodaté (voir speech/index.js) : on ne peut pas le découper. */
const MAX_CUT_SECONDS = 60

const root = () => path.join(dataDir(), 'speech', 'cache')

function key(file, stat, { model, language }) {
  const id = JSON.stringify([VERSION, path.resolve(file), stat.size, Math.round(stat.mtimeMs), model || '', language || ''])
  return crypto.createHash('sha256').update(id).digest('hex').slice(0, 40)
}

async function load(name) {
  try {
    const data = JSON.parse(await fsp.readFile(path.join(root(), `${name}.json`), 'utf8'))
    return data.version === VERSION && data.info && Array.isArray(data.parts) ? data : null
  } catch {
    return null
  }
}

async function find(name, start, end) {
  const data = await load(name)
  if (!data) return null
  const last = Number(data.info.durationMs) > 0 ? data.info.durationMs / 1000 : Infinity
  const until = Math.min(end ?? Infinity, last)
  const same = (a, b) => a === b || Math.abs(a - b) < 0.05
  for (const p of data.parts) {
    const stop = Math.min(p.end ?? Infinity, last)
    if (same(p.start, start) && same(stop, until)) return { info: data.info, part: p }
    if (p.start <= start && stop >= until - 0.05 && p.segments.every((s) => s.end - s.start <= MAX_CUT_SECONDS)) {
      return { info: data.info, part: { ...p, start, end: until, segments: p.segments.filter((s) => s.end > start && s.start < until) } }
    }
  }
  return null
}

async function store(name, info, part) {
  const dir = root()
  const parts = [part, ...((await load(name))?.parts || [])].slice(0, MAX_PARTS)
  await fsp.mkdir(dir, { recursive: true })
  const tmp = path.join(dir, `${name}.${process.pid}.${crypto.randomBytes(4).toString('hex')}.tmp`)
  try {
    await fsp.writeFile(tmp, JSON.stringify({ version: VERSION, info, parts }))
    await fsp.rename(tmp, path.join(dir, `${name}.json`))
  } catch (err) {
    await fsp.rm(tmp, { force: true }).catch(() => {})
    throw err
  }
  await prune(dir)
}

async function prune(dir) {
  const names = await fsp.readdir(dir)
  if (names.length <= MAX_FILES) return
  const files = await Promise.all(names.map(async (n) => ({ n, at: (await fsp.stat(path.join(dir, n)).catch(() => null))?.mtimeMs ?? 0 })))
  files.sort((a, b) => b.at - a.at)
  for (const f of files.slice(MAX_FILES)) await fsp.rm(path.join(dir, f.n), { force: true }).catch(() => {})
}

module.exports = { key, find, store }
