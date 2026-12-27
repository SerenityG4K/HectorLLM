'use strict'

/**
 * Appel des programmes de whisper.cpp : un processus par morceau d'audio, un seul à la fois.
 *
 * Les chemins passés au programme sont relatifs et en ASCII, depuis le dossier `<données>/speech` :
 * il lit ses arguments dans la page de code de Windows, puis ouvre le modèle comme s'ils étaient
 * en UTF-8. Un dossier d'utilisateur accentué le ferait échouer.
 */

const fs = require('node:fs')
const fsp = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const crypto = require('node:crypto')
const { spawn } = require('node:child_process')
const parse = require('./parse')

/** Sortie gardée au plus (un morceau de 5 min en fait environ 300 Ko). */
const MAX_OUTPUT = 32 * 1024 * 1024

/**
 * `chunkSeconds` : durée d'un morceau (Parakeet lit tout son morceau d'un coup : sa mémoire en
 * dépend). `slowest` : temps de calcul admis par seconde d'audio avant d'arrêter le programme.
 */
const PROGRAMS = {
  parakeet: {
    exe: 'parakeet-cli.exe',
    chunkSeconds: 300,
    slowest: 4,
    args: ({ model, wav, threads }) => ['-m', model, '-f', wav, '-t', String(threads), '--no-gpu', '--print-segments'],
    parse: ({ stdout, stderr }) => parse.parseParakeet({ stdout, stderr }),
  },
  whisper: {
    exe: 'whisper-cli.exe',
    chunkSeconds: 600,
    slowest: 6,
    // -sns : pas de « [Musique] » ; -np -pp : rien d'autre que le texte et l'avancement.
    args: ({ model, wav, out, threads, language }) => ['-m', model, '-f', wav, '-l', language, '-t', String(threads), '-ng', '-sns', '-np', '-pp', '-oj', '-of', out],
    parse: ({ stdout, json }) => parse.parseWhisper({ stdout, json }),
  },
}

const limits = {
  /** Délai d'un appel : chargement du modèle, puis durée de l'audio. */
  timeoutMs: (program, seconds) => 120000 + seconds * 1000 * program.slowest,
}

function threads() {
  return Math.max(2, Math.min(8, Math.floor(os.availableParallelism() / 2)))
}

function aborted() {
  return Object.assign(new Error('Transcription arrêtée.'), { name: 'AbortError', code: 'aborted' })
}

function failure(message) {
  return Object.assign(new Error(message), { status: 500, code: 'engine_failed' })
}

// --- Un seul programme à la fois, dans l'ordre des demandes ----------------------------------
// Le tour est rendu après chaque morceau : une dictée passe entre deux morceaux d'une longue vidéo.

const waiting = []
let busy = false

function acquire(signal) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(aborted())
    if (!busy) {
      busy = true
      return resolve()
    }
    const onAbort = () => {
      waiting.splice(waiting.indexOf(go), 1)
      reject(aborted())
    }
    const go = () => {
      signal?.removeEventListener('abort', onAbort)
      resolve()
    }
    signal?.addEventListener('abort', onAbort, { once: true })
    waiting.push(go)
  })
}

function release() {
  const next = waiting.shift()
  if (next) next()
  else busy = false
}

// --- Fermeture d'Hector pendant une transcription : ni processus ni audio laissés derrière --------

const live = new Map()
let exitHook = false

function track(child, files) {
  live.set(child, files)
  if (exitHook) return
  exitHook = true
  process.on('exit', () => {
    for (const [c, list] of live) {
      try { c.kill('SIGKILL') } catch { /* déjà terminé */ }
      for (const f of list) { try { fs.rmSync(f, { force: true, maxRetries: 5, retryDelay: 50 }) } catch { /* balayé au prochain lancement */ } }
    }
  })
}

/** Codes de sortie de Windows quand le programme n'a pas pu démarrer. */
function crashMessage(code) {
  const status = code >>> 0
  if (status === 0xc0000135) return 'Il manque à Windows le composant « Microsoft Visual C++ 2015-2022 (x64) », nécessaire à la reconnaissance vocale.'
  if (status === 0xc000001d) return 'Ce processeur est trop ancien pour la reconnaissance vocale.'
  if (status === 0xc0000017 || status === 0xc000012d) return 'Mémoire insuffisante pour la reconnaissance vocale : fermez des applications, puis réessayez.'
  return null
}

function launch({ command, args, cwd, files, signal, timeoutMs, onProgress }) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(aborted())
    const notStarted = (err) => failure(err.code === 'ENOENT'
      ? 'Le moteur de reconnaissance vocale est introuvable. Réinstallez-le dans Réglages › Voix.'
      : `Le moteur de reconnaissance vocale n’a pas pu démarrer (${err.code || err.message}).`)
    let child
    // Un exécutable abîmé fait lever spawn, au lieu d'émettre « error ».
    try { child = spawn(command, args, { cwd, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] }) } catch (err) { return reject(notStarted(err)) }
    track(child, files)
    const out = { stdout: [], stderr: [] }
    let size = 0
    let stopped = null
    let tail = ''
    let reached = 0
    const stop = (err) => {
      stopped = stopped || err
      try { child.kill('SIGKILL') } catch { /* déjà terminé */ }
    }
    const onAbort = () => stop(aborted())
    signal?.addEventListener('abort', onAbort, { once: true })
    const timer = setTimeout(() => stop(failure('La transcription a pris trop de temps et a été arrêtée.')), timeoutMs)
    for (const name of ['stdout', 'stderr']) {
      child[name].on('data', (chunk) => {
        size += chunk.length
        if (size <= MAX_OUTPUT) out[name].push(chunk)
        if (name !== 'stderr' || !onProgress) return
        // La fin de la lecture précédente est gardée : une ligne peut arriver en deux fois.
        tail = (tail + chunk.toString('latin1')).slice(-200)
        const p = parse.progress(tail)
        if (p !== null && p > reached) onProgress(reached = p)
      })
    }
    let settled = false
    const finish = (err, code) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      signal?.removeEventListener('abort', onAbort)
      live.delete(child)
      if (stopped || err) reject(stopped || err)
      else resolve({ code, stdout: Buffer.concat(out.stdout), stderr: Buffer.concat(out.stderr) })
    }
    child.on('error', (err) => finish(notStarted(err)))
    child.on('close', (code) => finish(null, code))
  })
}

/**
 * Transcrit un morceau. `wav` : octets d'un WAV complet ; `root` : `<données>/speech` ; `model` :
 * chemin du modèle relatif à `root` ; `engineDir` : dossier des programmes.
 * → { text, segments (secondes depuis le début du morceau), language }
 */
async function transcribeChunk({ kind, root, engineDir, model, wav, seconds, language = 'auto', signal, onProgress }) {
  const program = PROGRAMS[kind]
  await acquire(signal)
  const id = `${process.pid}-${crypto.randomUUID()}`
  const tmp = path.join(root, 'tmp')
  const files = [path.join(tmp, `${id}.wav`), path.join(tmp, `${id}.json`)]
  try {
    await fsp.mkdir(tmp, { recursive: true })
    await fsp.writeFile(files[0], wav)
    const args = program.args({ model, wav: `tmp/${id}.wav`, out: `tmp/${id}`, threads: threads(), language })
    const fake = process.env.HECTOR_SPEECH_FAKE
    const r = await launch({
      command: fake ? process.execPath : path.join(engineDir, program.exe),
      args: fake ? [path.resolve(fake), program.exe.replace(/\.exe$/, ''), ...args] : args,
      cwd: root, files, signal, onProgress,
      timeoutMs: limits.timeoutMs(program, seconds),
    })
    const json = await fsp.readFile(files[1]).catch(() => null)
    const result = program.parse({ stdout: r.stdout, stderr: r.stderr, json })
    const said = parse.engineError(r.stderr)
    if (r.code !== 0 || (said && !result.text)) {
      throw failure(crashMessage(r.code) || `Le moteur de reconnaissance vocale a échoué (${said || `code ${r.code}`}).`)
    }
    return result
  } finally {
    // Ni la voix ni le texte ne restent sur le disque, quoi qu'il arrive.
    for (const f of files) await fsp.rm(f, { force: true, maxRetries: 10, retryDelay: 50 }).catch(() => {})
    release()
  }
}

function isRunning(pid) {
  if (!pid) return false
  try { process.kill(pid, 0); return true } catch (err) { return err.code === 'EPERM' }
}

/** Audio laissé par un serveur tué net : son nom commence par le numéro de ce processus. */
async function sweep(root) {
  const tmp = path.join(root, 'tmp')
  for (const name of await fsp.readdir(tmp).catch(() => [])) {
    const file = path.join(tmp, name)
    const stat = await fsp.stat(file).catch(() => null)
    if (!stat) continue
    // Numéro repris par un autre programme : trois heures dépassent tout appel.
    if (!isRunning(parseInt(name, 10)) || Date.now() - stat.mtimeMs > 3 * 3600 * 1000) await fsp.rm(file, { force: true, recursive: true }).catch(() => {})
  }
}

module.exports = { PROGRAMS, limits, transcribeChunk, sweep, aborted }
