'use strict'

/**
 * Installation de la reconnaissance vocale dans `<données>/speech/` (docs/contrat-voix.md, §1.2) :
 *   engine/<version>/   programmes de whisper.cpp
 *   models/<fichier>    modèles
 *   tmp/                audio d'un appel, effacé aussitôt
 *
 * Un fichier ne prend son nom qu'une fois complet, sa taille et son empreinte vérifiées : ce qui
 * est présent est utilisable. Rien n'est téléchargé sans demande (POST /api/speech/install).
 */

const fs = require('node:fs')
const fsp = require('node:fs/promises')
const path = require('node:path')
const crypto = require('node:crypto')
const { execFile } = require('node:child_process')
const { dataDir } = require('../database')
const catalogue = require('./catalogue')
const { PROGRAMS } = require('./engine')

const USER_AGENT = 'HectorLLM'
/** Place des programmes décompressés, et marge laissée au disque. */
const ENGINE_UNPACKED = 80 * 1024 * 1024
const DISK_MARGIN = 300 * 1024 * 1024

const tuning = {
  /** Reprises après une coupure sans aucun octet reçu, et attente avant chacune. */
  attempts: 4,
  retryDelayMs: (n) => n * 1500,
  /** Aucun octet pendant ce temps : la connexion est considérée comme coupée. */
  stallMs: 45000,
  freeBytes: async (dir) => {
    const s = await fsp.statfs(dir)
    return Number(s.bavail) * Number(s.bsize)
  },
}

const root = () => path.join(dataDir(), 'speech')
const modelFile = (m) => path.join(root(), 'models', m.file)
const engineDir = () => path.join(root(), 'engine', catalogue.engine().version)

function fail(status, message, code) {
  return Object.assign(new Error(message), { status, ...(code ? { code } : {}) })
}

const sizeOf = (file) => { try { const s = fs.statSync(file); return s.isFile() ? s.size : -1 } catch { return -1 } }

/** HECTOR_SPEECH_FAKE seul : tout est réputé installé ; avec un catalogue de test, l'état vient du disque. */
const pretend = () => !!process.env.HECTOR_SPEECH_FAKE && !process.env.HECTOR_SPEECH_CATALOGUE

const hasPrograms = (dir) => Object.values(PROGRAMS).every((p) => sizeOf(path.join(dir, p.exe)) > 0)
const engineInstalled = () => pretend() || hasPrograms(engineDir())
const modelInstalled = (m) => pretend() || sizeOf(modelFile(m)) === m.size

function unsupportedReason() {
  if (process.env.HECTOR_SPEECH_FAKE) return null
  return process.platform === 'win32' && process.arch === 'x64' ? null : 'La reconnaissance vocale d’Hector fonctionne seulement sur Windows 64 bits (x64).'
}

// --- Téléchargement ------------------------------------------------------------------------------

let job = null
let download = null

const snapshot = () => (download ? { ...download } : null)

const sleep = (ms, signal) => new Promise((resolve) => {
  const t = setTimeout(done, ms)
  function done() { clearTimeout(t); signal.removeEventListener('abort', done); resolve() }
  signal.addEventListener('abort', done, { once: true })
})

/** Une tentative : reprend le fichier partiel après `have` octets ; `onBytes` reçoit le total présent. */
async function attempt(item, part, have, signal, onBytes) {
  const stall = new AbortController()
  let timer = null
  const alive = () => { clearTimeout(timer); timer = setTimeout(() => stall.abort(), tuning.stallMs) }
  let fh = null
  alive()
  try {
    const res = await fetch(item.url, {
      headers: { 'User-Agent': USER_AGENT, 'Accept-Encoding': 'identity', ...(have ? { Range: `bytes=${have}-` } : {}) },
      signal: AbortSignal.any([signal, stall.signal]),
    })
    if (!res.ok || !res.body) {
      await res.body?.cancel().catch(() => {})
      const err = fail(502, `Le téléchargement a été refusé (le serveur a répondu ${res.status}).`)
      // Refus définitif, sauf surcharge passagère du serveur.
      err.fatal = res.status < 500 && res.status !== 429 && res.status !== 408
      throw err
    }
    // Reprise ignorée par le serveur : tout est renvoyé depuis le début.
    if (have && res.status !== 206) have = 0
    fh = await fsp.open(part, have ? 'r+' : 'w')
    onBytes(have)
    for await (const chunk of res.body) {
      alive()
      if (have + chunk.length > item.size) throw Object.assign(fail(502, 'Le fichier reçu est plus grand que prévu : il a changé sur le serveur. Rien n’a été installé.'), { fatal: true })
      await fh.write(chunk, 0, chunk.length, have).catch((err) => {
        throw Object.assign(fail(507, err.code === 'ENOSPC' ? 'Le disque est plein.' : `Écriture impossible (${err.code || err.message}).`), { fatal: true })
      })
      have += chunk.length
      onBytes(have)
    }
  } finally {
    clearTimeout(timer)
    await fh?.close().catch(() => {})
  }
  if (have < item.size) throw new Error('flux interrompu')
}

async function fetchFile(item, part, signal, onBytes) {
  let have = 0
  for (let failures = 0; ;) {
    const before = have
    try {
      return await attempt(item, part, have, signal, (n) => { have = n; onBytes(n) })
    } catch (err) {
      if (signal.aborted || err.fatal) throw err
      failures = have > before ? 1 : failures + 1
      if (failures >= tuning.attempts) {
        throw err.status ? err : fail(502, 'La connexion a été coupée pendant le téléchargement. Vérifiez votre connexion à Internet, puis réessayez.')
      }
      await sleep(tuning.retryDelayMs(failures), signal)
      if (signal.aborted) throw err
    }
  }
}

async function sha256(file, signal) {
  const h = crypto.createHash('sha256')
  for await (const chunk of fs.createReadStream(file, { highWaterMark: 1024 * 1024, signal })) h.update(chunk)
  return h.digest('hex')
}

/** Un antivirus peut tenir un instant un fichier qui vient d'être écrit. */
async function rename(from, to) {
  for (let i = 0; ; i++) {
    try { return await fsp.rename(from, to) } catch (err) {
      if (i >= 20 || !['EPERM', 'EACCES', 'EBUSY'].includes(err.code)) throw err
      await new Promise((r) => setTimeout(r, 150))
    }
  }
}

const remove = (p) => fsp.rm(p, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })

function tarExe() {
  // Le tar de Windows (bsdtar) lit les .zip ; celui de Git (GNU) non : chemin explicite.
  const sys = path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe')
  return fs.existsSync(sys) ? sys : 'tar'
}

/** Dossier de l'archive qui contient les programmes (« Release\ » dans les versions actuelles). */
function findPrograms(dir, depth = 3) {
  if (hasPrograms(dir)) return dir
  if (!depth) return null
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const found = e.isDirectory() && findPrograms(path.join(dir, e.name), depth - 1)
    if (found) return found
  }
  return null
}

async function unpackEngine(zip, signal) {
  const work = path.dirname(zip)
  await fsp.mkdir(path.join(work, 'out'), { recursive: true })
  // Chemins relatifs : un dossier d'utilisateur accentué ne gêne pas tar.
  await new Promise((resolve, reject) => {
    execFile(tarExe(), ['-xf', path.basename(zip), '-C', 'out'], { cwd: work, windowsHide: true, timeout: 300000, signal }, (err) => (err ? reject(signal.aborted ? err : fail(500, 'L’archive du moteur n’a pas pu être décompressée.')) : resolve()))
  })
  const found = findPrograms(path.join(work, 'out'))
  if (!found) throw fail(500, 'L’archive du moteur est incomplète : parakeet-cli.exe ou whisper-cli.exe manque.')
  await remove(engineDir())
  await fsp.mkdir(path.dirname(engineDir()), { recursive: true })
  await rename(found, engineDir())
}

const gigabytes = (n) => `${(n / 1e9).toLocaleString('fr-FR', { maximumFractionDigits: 1 })} Go`

/** Fichiers partiels d'une installation interrompue par la fermeture d'Hector. */
async function clearPartial() {
  await remove(path.join(root(), 'download'))
}

/** Au lancement : partiels laissés par un arrêt brutal, si rien n'y écrit depuis une heure. */
async function sweep() {
  const dir = path.join(root(), 'download')
  for (const name of job ? [] : await fsp.readdir(dir).catch(() => [])) {
    const stat = await fsp.stat(path.join(dir, name)).catch(() => null)
    if (stat && Date.now() - stat.mtimeMs > 3600 * 1000) await remove(path.join(dir, name)).catch(() => {})
  }
}

async function work(model, { needEngine, needModel }, signal) {
  const dir = path.join(root(), 'download')
  await clearPartial()
  await fsp.mkdir(dir, { recursive: true })
  await fsp.mkdir(path.join(root(), 'models'), { recursive: true })
  let base = 0
  for (const item of [needEngine && catalogue.engine(), needModel && model].filter(Boolean)) {
    const part = path.join(dir, `${item.file}.part`)
    download.state = 'downloading'
    await fetchFile(item, part, signal, (n) => { download.received = base + n })
    download.state = 'verifying'
    if (await sha256(part, signal) !== item.sha256.toLowerCase()) {
      throw fail(502, 'L’empreinte du fichier téléchargé ne correspond pas : fichier corrompu ou modifié. Rien n’a été installé.')
    }
    signal.throwIfAborted()
    if (item === model) await rename(part, modelFile(model))
    else {
      download.state = 'extracting'
      const zip = path.join(dir, item.file)
      await rename(part, zip)
      await unpackEngine(zip, signal)
    }
    base += item.size
  }
}

/**
 * Lance l'installation d'un modèle (et du moteur s'il manque) en tâche de fond ; `onDone(id)` est
 * appelé une fois le modèle prêt. Rejette avant de commencer si elle est impossible.
 */
async function install(id, onDone) {
  const model = catalogue.findModel(id)
  if (!model) throw fail(400, 'Modèle de reconnaissance vocale inconnu.')
  const reason = unsupportedReason()
  if (reason) throw fail(409, reason, 'unsupported')
  if (job) throw fail(409, 'Une installation est déjà en cours.', 'busy')
  const need = { needEngine: !engineInstalled(), needModel: !modelInstalled(model) }
  if (!need.needEngine && !need.needModel) {
    download = null
    return onDone(id)
  }
  const controller = new AbortController()
  const current = { controller, model: id, promise: Promise.resolve() }
  job = current
  const total = (need.needEngine ? catalogue.engine().size : 0) + (need.needModel ? model.size : 0)
  try {
    await fsp.mkdir(root(), { recursive: true })
    const needed = total + (need.needEngine ? ENGINE_UNPACKED : 0) + DISK_MARGIN
    const free = await tuning.freeBytes(root()).catch(() => Infinity)
    if (free < needed) throw fail(507, `Il n’y a pas assez de place sur le disque : il faut ${gigabytes(needed)}, il reste ${gigabytes(free)}.`, 'disk_full')
  } catch (err) {
    job = null
    throw err
  }
  download = { model: id, state: 'downloading', received: 0, total, error: null }
  current.promise = (async () => {
    let error = null
    try { await work(model, need, controller.signal) } catch (err) { error = err }
    // Ménage d'abord : l'état ne dit « fini » qu'une fois une autre installation possible.
    await clearPartial().catch(() => {})
    job = null
    try { if (!error) onDone(id) } catch (err) { error = err }
    if (!error || controller.signal.aborted) download = null
    else download = { ...download, state: 'error', error: error.status ? error.message : `L’installation a échoué (${error.code || error.message}).` }
  })()
}

/** Arrête l'installation en cours et efface ses fichiers partiels ; efface aussi une erreur affichée. */
async function cancel() {
  const current = job
  if (current) {
    current.controller.abort()
    await current.promise
  }
  if (!job) download = null
}

async function removeModel(id) {
  const model = catalogue.findModel(id)
  if (!model) throw fail(404, 'Modèle de reconnaissance vocale inconnu.')
  if (job?.model === id) throw fail(409, 'Ce modèle est en cours d’installation : annulez-la d’abord.', 'busy')
  try {
    await remove(modelFile(model))
  } catch {
    throw fail(409, 'Ce modèle est en cours d’utilisation : réessayez dans un instant.', 'busy')
  }
}

module.exports = { root, modelFile, engineDir, engineInstalled, modelInstalled, unsupportedReason, snapshot, install, cancel, removeModel, sweep, tuning }
