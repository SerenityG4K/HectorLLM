'use strict'

// Bac à sable de run_code : un processus Node par appel, sans aucun droit (child.js), lancé et
// surveillé ici. Le code n'a que ce qu'on lui donne : les fichiers de la discussion, en chaînes.
// Son bilan est une donnée non fiable, bornée et relue champ par champ.

const path = require('node:path')
const { spawn } = require('node:child_process')
const { contextRuntime } = require('./context')
const { LOADER, MAIN } = require('./child')

const TIMEOUT_MS = 20000
// Démarrage et bilan compris : au-delà, le processus est tué sans rien attendre de lui.
const KILL_GRACE_MS = 4000
const MEMORY_MB = 512
// Octets hors du tas (tableaux typés), que --max-old-space-size ne borne pas : voir context.js.
const MAX_BUFFER_BYTES = 1024 * 1024 * 1024
const MAX_OUTPUT_CHARS = 10000
const MAX_VALUE_CHARS = 4000
const MAX_SAVED_FILES = 20
const MAX_SAVED_BYTES = 20 * 1024 * 1024
const MAX_CONCURRENT = 2
// Sortie du processus : une ligne JSON, seule partie analysée ici, puis les octets des fichiers.
// Un bilan forgé ne coûte donc que ces tailles : analyser 80 Mo de JSON en prenait 3 Go au serveur.
const MAX_HEADER_BYTES = 512 * 1024
const MAX_STDOUT_BYTES = MAX_SAVED_BYTES + 4 * 1024 * 1024

const FLAGS = ['--permission', '--disallow-code-generation-from-strings', `--max-old-space-size=${MEMORY_MB}`, '--no-warnings', '--input-type=commonjs']

// Sous Windows, libuv ajoute ces variables à tout environnement qui ne les donne pas : les
// donner vides est la seule façon de ne transmettre ni nom d'utilisateur, ni dossiers, ni PATH.
// SYSTEMROOT reste : Node ne démarre pas sans lui (générateur aléatoire de Windows).
// TZ : à l'heure de Paris, new Date(2026, 2, 15) puis setDate(+ 90) et toISOString() rendent la
// veille, et un écart de dates compte 91,96 jours. En temps universel, un jour reste un jour.
function emptyEnv() {
  const env = { TZ: 'UTC' }
  if (process.platform !== 'win32') return env
  for (const name of ['HOMEDRIVE', 'HOMEPATH', 'LOGONSERVER', 'PATH', 'SYSTEMDRIVE', 'TEMP', 'USERDOMAIN', 'USERNAME', 'USERPROFILE', 'WINDIR']) env[name] = ''
  env.SYSTEMROOT = process.env.SystemRoot || 'C:\\Windows'
  return env
}

/** Node sait-il enfermer un processus (--permission, à partir de 22.13) ? Sinon, pas d'outil. */
function supported() {
  return process.allowedNodeEnvironmentFlags.has('--permission') && require('node:vm').constants?.DONT_CONTEXTIFY !== undefined
}

// --- Appels simultanés ------------------------------------------------------------------------

let running = 0
const waiting = []

function acquire(signal) {
  if (running < MAX_CONCURRENT) { running++; return Promise.resolve() }
  return new Promise((resolve, reject) => {
    const entry = { go: () => { signal?.removeEventListener('abort', onAbort); running++; resolve() } }
    const onAbort = () => { waiting.splice(waiting.indexOf(entry), 1); reject(signal.reason) }
    signal?.addEventListener('abort', onAbort, { once: true })
    waiting.push(entry)
  })
}

function release() {
  running--
  waiting.shift()?.go()
}

// --- Exécution ----------------------------------------------------------------------------------

const text = (v, max) => (typeof v === 'string' ? v.slice(0, max) : '')
const count = (v) => (Number.isFinite(v) && v > 0 ? Math.round(v) : 0)

/** Bilan du processus, relu sans confiance : une ligne JSON, puis chaque fichier après sa taille. */
function readReport(raw) {
  const cut = raw.indexOf(10)
  if (cut < 0 || cut > MAX_HEADER_BYTES) throw new Error('Bilan illisible.')
  const { stopped, ms, report: r } = JSON.parse(raw.toString('utf8', 0, cut))
  const files = []
  let at = cut + 1
  for (const name of Array.isArray(r.files) ? r.files.slice(0, MAX_SAVED_FILES) : []) {
    const start = raw.indexOf(10, at) + 1
    const size = Number(raw.toString('latin1', at, Math.min(start, at + 12)))
    if (!start || !Number.isInteger(size) || size < 0 || start + size > raw.length) throw new Error('Bilan incomplet.')
    at = start + size
    if (typeof name === 'string') files.push({ name: name.slice(0, 300), content: raw.subarray(start, at) })
  }
  return {
    ms: count(ms),
    stopped: ['timeout', 'crash'].includes(stopped) ? stopped : '',
    state: ['done', 'failed'].includes(r.state) ? r.state : 'pending',
    output: text(r.out, MAX_OUTPUT_CHARS),
    outputDropped: count(r.dropped),
    value: text(r.value, MAX_VALUE_CHARS),
    valueDropped: count(r.valueDropped),
    error: r.error && typeof r.error === 'object' ? { name: text(r.error.name, 100) || 'Error', message: text(r.error.message, 2000), line: count(r.error.line) } : null,
    files,
  }
}

function runProcess({ source, files, saveOff, signal, timeoutMs }) {
  return new Promise((resolve, reject) => {
    const started = Date.now()
    const child = spawn(process.execPath, [...FLAGS, '-e', LOADER], {
      cwd: path.parse(process.execPath).root, env: emptyEnv(), stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true,
    })
    const chunks = []
    let size = 0
    let stderr = ''
    let killed = ''
    const kill = (why) => { killed ||= why; child.kill('SIGKILL') }
    const timer = setTimeout(() => kill('timeout'), timeoutMs + KILL_GRACE_MS)
    const onAbort = () => kill('aborted')
    signal?.addEventListener('abort', onAbort, { once: true })
    const finish = (fn, value) => { clearTimeout(timer); signal?.removeEventListener('abort', onAbort); fn(value) }
    const empty = { ms: 0, stopped: '', state: 'pending', output: '', outputDropped: 0, value: '', valueDropped: 0, error: null, files: [] }

    child.on('error', (err) => finish(reject, new Error(`The code could not be started: ${err.message}`)))
    child.stdout.on('data', (c) => { size += c.length; if (size > MAX_STDOUT_BYTES) kill('output'); else chunks.push(c) })
    child.stderr.on('data', (c) => { if (stderr.length < 8192) stderr += c.toString('utf8') })
    child.stdin.on('error', () => { /* processus déjà parti */ })
    child.on('close', () => {
      if (killed === 'aborted') return finish(reject, signal.reason)
      const ms = Date.now() - started
      if (killed) return finish(resolve, { ...empty, ms: Math.min(ms, timeoutMs), stopped: killed })
      try { return finish(resolve, readReport(Buffer.concat(chunks))) } catch { /* pas de bilan */ }
      finish(resolve, { ...empty, ms, stopped: /heap|out of memory|allocation failed/i.test(stderr) ? 'memory' : 'crash', detail: stderr.slice(0, 500) })
    })
    // Priorité normale : plus basse, un processeur occupé (modèle local, compilation) ne laisse
    // rien à ce processus, et « 1 + 1 » finit en « boucle sans fin » au bout du délai.

    const job = {
      main: MAIN, runtime: contextRuntime.toString(), source, timeoutMs,
      limits: { output: MAX_OUTPUT_CHARS, value: MAX_VALUE_CHARS, saved: MAX_SAVED_BYTES, savedFiles: MAX_SAVED_FILES, buffers: MAX_BUFFER_BYTES, saveOff: saveOff || '' },
    }
    child.stdin.end(`${JSON.stringify(job)}\n${JSON.stringify(files)}`)
    if (signal?.aborted) onAbort()
  })
}

/**
 * Exécute un code préparé (source.js). `files` : `[{ name, path, size, text?, base64?, missing? }]`.
 * Renvoie `{ state: done|failed|pending, stopped: ''|timeout|memory|output|crash, ms, output,
 * outputDropped, value, valueDropped, error: { name, message, line } | null, files: [{ name, content }] }`.
 */
async function runCode({ source, files = [], saveOff = '', signal, timeoutMs = TIMEOUT_MS }) {
  if (!supported()) throw new Error('Running code needs Node.js 22.13 or later.')
  signal?.throwIfAborted()
  await acquire(signal)
  try { return await runProcess({ source, files, saveOff, signal, timeoutMs }) } finally { release() }
}

module.exports = { runCode, supported, emptyEnv, FLAGS, TIMEOUT_MS, MEMORY_MB, MAX_OUTPUT_CHARS, MAX_VALUE_CHARS, MAX_CONCURRENT }
