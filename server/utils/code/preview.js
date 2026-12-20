'use strict'

// Serveurs de développement d'Hector Code (contrat §2.7) : configurations lues dans
// <racine>/.hector/launch.json (sinon .claude/launch.json, même format que Claude Code),
// processus lancés par le serveur et liés à lui (arrêtés avec lui), journal en anneau
// (2000 lignes) doublé d'un fichier code-output/preview/<id>.log.
//
//   { "version": "0.0.1", "configurations": [
//       { "name": "web", "runtimeExecutable": "npm", "runtimeArgs": ["run", "dev"], "port": 5173,
//         "url"?: "http://localhost:5173", "cwd"?: "app", "env"?: { "KEY": "value" } } ] }
//
// Le navigateur n'est utilisé qu'à travers son API publique (ensure, openTab,
// page(tabId).navigate, status) : voir tools/preview.js.

const fs = require('node:fs')
const net = require('node:net')
const path = require('node:path')
const { spawn, spawnSync, execFile } = require('node:child_process')

const isWin = process.platform === 'win32'
const RING_MAX = 2000
const START_TIMEOUT_MS = 60000
const LAUNCH_FILES = [['.hector', 'launch.json'], ['.claude', 'launch.json']]
// Variables du serveur HectorLLM à ne pas transmettre (PORT ferait démarrer l'appli sur le
// port d'Hector) — même liste que shell.js.
const PRIVATE_ENV = /^(PORT|HECTOR_PORT|HECTOR_DEV|HECTOR_DATA_DIR|ELECTRON_RUN_AS_NODE|ELECTRON_NO_ATTACH_CONSOLE|__HECTOR_\w*)$/i
const ERROR_LINE = /\b(error|errors|exception|failed|failure|fatal|panic|unhandled|traceback|ERR!|EADDRINUSE|ENOENT|cannot find|not found)\b/i

const EXAMPLE = `{
  "version": "0.0.1",
  "configurations": [
    { "name": "web", "runtimeExecutable": "npm", "runtimeArgs": ["run", "dev"], "port": 5173 }
  ]
}`

const servers = new Map()
let seq = 0

function outputRoot() {
  return require('./output').outputRoot()
}

function stripAnsi(s) {
  // eslint-disable-next-line no-control-regex
  return String(s).replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '').replace(/\x1b\][^\x07]*(\x07|\x1b\\)/g, '').replace(/[\x00-\x08\x0b\x0c\x0e-\x1f]/g, '')
}

// --- Configurations -------------------------------------------------------------------------

/** Fichier de configurations du projet (.hector puis .claude) ; null si aucun. */
function launchFile(root) {
  for (const parts of LAUNCH_FILES) {
    const file = path.join(root, ...parts)
    try { if (fs.statSync(file).isFile()) return file } catch { /* absent */ }
  }
  return null
}

function configError(file, detail) {
  return new Error(`Invalid ${file}: ${detail}. Expected format:\n${EXAMPLE}`)
}

function normalizeConfig(c, i, file) {
  if (!c || typeof c !== 'object' || Array.isArray(c)) throw configError(file, `configuration #${i + 1} is not an object`)
  const name = typeof c.name === 'string' && c.name.trim() ? c.name.trim() : null
  if (!name) throw configError(file, `configuration #${i + 1} has no "name"`)
  const exe = typeof c.runtimeExecutable === 'string' ? c.runtimeExecutable.trim() : ''
  if (!exe) throw configError(file, `configuration "${name}" has no "runtimeExecutable" (e.g. "npm")`)
  if (/[\r\n\0]/.test(exe)) throw configError(file, `configuration "${name}" has an invalid "runtimeExecutable"`)
  let args = c.runtimeArgs ?? []
  if (typeof args === 'string') args = args.trim() ? args.trim().split(/\s+/) : []
  if (!Array.isArray(args) || !args.every((a) => typeof a === 'string' || typeof a === 'number')) throw configError(file, `"runtimeArgs" of "${name}" must be an array of strings`)
  args = args.map(String)
  if (args.some((a) => /[\r\n\0]/.test(a))) throw configError(file, `"runtimeArgs" of "${name}" contain a line break`)
  const port = c.port === undefined || c.port === null || c.port === '' ? null : Number(c.port)
  if (port !== null && (!Number.isInteger(port) || port < 1 || port > 65535)) throw configError(file, `"port" of "${name}" must be a port number`)
  let url = typeof c.url === 'string' && c.url.trim() ? c.url.trim() : null
  if (url) {
    try {
      const u = new URL(url)
      if (u.protocol !== 'http:' && u.protocol !== 'https:') throw new Error('scheme')
    } catch { throw configError(file, `"url" of "${name}" must be an http(s) address`) }
  }
  if (!url && port) url = `http://localhost:${port}`
  if (!port && !url) throw configError(file, `configuration "${name}" needs "port" (or "url") so Hector knows when the server is ready`)
  const env = {}
  if (c.env !== undefined) {
    if (!c.env || typeof c.env !== 'object' || Array.isArray(c.env)) throw configError(file, `"env" of "${name}" must be an object of strings`)
    for (const [k, v] of Object.entries(c.env)) {
      if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(k) || (typeof v !== 'string' && typeof v !== 'number' && typeof v !== 'boolean')) throw configError(file, `"env" of "${name}" must map names to strings`)
      env[k] = String(v)
    }
  }
  const cwd = typeof c.cwd === 'string' && c.cwd.trim() ? c.cwd.trim() : null
  return { name, runtimeExecutable: exe, runtimeArgs: args, port, url, cwd, env }
}

/**
 * Configurations du projet.
 * @returns {{ file: string|null, configurations: object[] }} — lève une Error (anglais) si le fichier est invalide.
 */
function readLaunch(root) {
  const file = launchFile(root)
  if (!file) return { file: null, configurations: [] }
  let json
  try {
    json = JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''))
  } catch (err) {
    throw configError(file, `not valid JSON (${err.message})`)
  }
  const list = Array.isArray(json) ? json : json?.configurations
  if (!Array.isArray(list)) throw configError(file, '"configurations" must be an array')
  const configurations = list.map((c, i) => normalizeConfig(c, i, file))
  const names = new Set()
  for (const c of configurations) {
    if (names.has(c.name.toLowerCase())) throw configError(file, `two configurations are named "${c.name}"`)
    names.add(c.name.toLowerCase())
  }
  return { file, configurations }
}

function quoteArg(a) {
  return /^[A-Za-z0-9_@%+=:,./\\-]+$/.test(a) ? a : `"${a.replace(/(["\\$`])/g, '\\$1')}"`
}

/** Ligne de commande d'une configuration (affichage et règles Bash / PowerShell). */
function commandLine(cfg) {
  return [cfg.runtimeExecutable, ...cfg.runtimeArgs].map(quoteArg).join(' ')
}

/** Choisit la configuration : `name` (insensible à la casse), ou la seule. */
function pickConfig(launch, name) {
  const list = launch.configurations
  if (!launch.file) {
    throw new Error(`No dev server configuration: create .hector/launch.json (or .claude/launch.json) at the project root, for example:\n${EXAMPLE}\nUse the command and port of the project's dev server (see package.json scripts). To open an address that is already running, call PreviewStart with url instead.`)
  }
  if (!list.length) throw new Error(`${launch.file} has no configuration. Add one, for example:\n${EXAMPLE}`)
  if (name) {
    const hit = list.find((c) => c.name.toLowerCase() === String(name).trim().toLowerCase())
    if (!hit) throw new Error(`No configuration named "${name}" in ${launch.file}. Configurations: ${list.map((c) => c.name).join(', ')}.`)
    return hit
  }
  if (list.length > 1) throw new Error(`${launch.file} has several configurations: give name (${list.map((c) => c.name).join(', ')}).`)
  return list[0]
}

// --- Processus ------------------------------------------------------------------------------

function childEnv(extra) {
  const env = {}
  for (const [k, v] of Object.entries(process.env)) if (!PRIVATE_ENV.test(k) && typeof v === 'string') env[k] = v
  // Le serveur de dev ne doit pas ouvrir le navigateur de l'utilisateur (create-react-app…).
  env.BROWSER = 'none'
  env.HECTOR_CODE = '1'
  Object.assign(env, extra || {})
  return env
}

function isFile(p) {
  try { return fs.statSync(p).isFile() } catch { return false }
}

/** Exécutable résolu (PATH, PATHEXT sous Windows) ; null si introuvable. */
function resolveExecutable(cmd, cwd, env) {
  const exts = isWin ? String(env.PATHEXT || '.COM;.EXE;.BAT;.CMD').split(';').filter(Boolean).map((e) => e.toLowerCase()) : ['']
  const withExt = (base) => {
    if (isWin && path.extname(base) && isFile(base)) return base
    for (const e of exts) if (isFile(base + e)) return base + e
    return !isWin && isFile(base) ? base : null
  }
  // Chemin (absolu, ou relatif avec ./) : depuis le dossier de travail ; nom seul : PATH.
  if (path.isAbsolute(cmd) || /[\\/]/.test(cmd)) return withExt(path.resolve(cwd, cmd))
  for (const d of String(env.PATH || env.Path || '').split(path.delimiter).filter(Boolean)) {
    const hit = withExt(path.join(d, cmd))
    if (hit) return hit
  }
  return null
}

function cmdQuote(a) {
  return /^[A-Za-z0-9_@+=:,./\\-]+$/.test(a) ? a : `"${a.replace(/"/g, '""')}"`
}

function spawnServer(cfg, cwd) {
  const env = childEnv(cfg.env)
  const exe = resolveExecutable(cfg.runtimeExecutable, cwd, env)
  if (!exe) throw new Error(`"${cfg.runtimeExecutable}" was not found (PATH searched from ${cwd}). Check runtimeExecutable in the launch configuration "${cfg.name}" (e.g. "npm", "node", "python").`)
  const opts = { cwd, env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true, detached: !isWin }
  if (isWin && /\.(cmd|bat)$/i.test(exe)) {
    // Les .cmd (npm, npx, yarn…) passent par cmd.exe ; ligne citée telle quelle.
    const line = [exe, ...cfg.runtimeArgs].map(cmdQuote).join(' ')
    return { child: spawn(env.ComSpec || process.env.ComSpec || 'cmd.exe', ['/d', '/s', '/c', `"${line}"`], { ...opts, windowsVerbatimArguments: true }), exe }
  }
  return { child: spawn(exe, cfg.runtimeArgs, opts), exe }
}

function taskkillPath() {
  return path.join(process.env.SystemRoot || process.env.windir || 'C:\\Windows', 'System32', 'taskkill.exe')
}

function isRunning(child) {
  return !!(child && child.pid) && child.exitCode === null && child.signalCode === null
}

function killTree(child) {
  if (!isRunning(child)) return Promise.resolve(false)
  if (!isWin) {
    try { process.kill(-child.pid, 'SIGTERM') } catch { try { child.kill('SIGTERM') } catch { /* fini */ } }
    return new Promise((resolve) => {
      const t = setTimeout(() => {
        try { process.kill(-child.pid, 'SIGKILL') } catch { try { child.kill('SIGKILL') } catch { /* fini */ } }
        resolve(true)
      }, 2000)
      child.once('exit', () => { clearTimeout(t); resolve(true) })
    })
  }
  return new Promise((resolve) => {
    execFile(taskkillPath(), ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, timeout: 10000 }, () => {
      if (isRunning(child)) { try { child.kill() } catch { /* fini */ } }
      resolve(true)
    })
  })
}

function killTreeSync(child) {
  if (!isRunning(child)) return
  if (!isWin) {
    try { process.kill(-child.pid, 'SIGKILL') } catch { /* fini */ }
    return
  }
  try { spawnSync(taskkillPath(), ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, timeout: 5000, stdio: 'ignore' }) } catch { /* ignoré */ }
}

let exitHook = false
function ensureExitHook() {
  if (exitHook) return
  exitHook = true
  process.on('exit', () => {
    for (const s of servers.values()) {
      killTreeSync(s.child)
      try { if (s.fd !== null) fs.closeSync(s.fd) } catch { /* fermé */ }
    }
  })
}

/** Le port accepte-t-il une connexion (127.0.0.1 ou ::1) ? */
function portOpen(port, host) {
  const hosts = host ? [host] : ['127.0.0.1', '::1']
  return new Promise((resolve) => {
    let pending = hosts.length
    let done = false
    for (const h of hosts) {
      const sock = net.connect({ port, host: h })
      const end = (ok) => {
        sock.destroy()
        if (done) return
        if (ok) { done = true; resolve(true); return }
        if (--pending === 0) resolve(false)
      }
      sock.setTimeout(1000, () => end(false))
      sock.once('connect', () => end(true))
      sock.once('error', () => end(false))
    }
  })
}

function hostOfUrl(url) {
  try {
    const u = new URL(url)
    const h = u.hostname.replace(/^\[|\]$/g, '')
    return h === 'localhost' ? null : h
  } catch { return null }
}

function portOfUrl(url) {
  try {
    const u = new URL(url)
    return Number(u.port) || (u.protocol === 'https:' ? 443 : 80)
  } catch { return null }
}

// --- Journal ---------------------------------------------------------------------------------

function pushLine(s, line, stream) {
  const text = stripAnsi(line).replace(/\s+$/, '')
  if (!text && stream === 'stderr') return
  s.total++
  s.ring.push(text)
  if (s.ring.length > RING_MAX) s.ring.splice(0, s.ring.length - RING_MAX)
  if (s.fd !== null) {
    try { fs.writeSync(s.fd, `${text}\n`) } catch { /* disque plein : anneau seul */ }
  }
}

function attachOutput(s, stream, name) {
  let partial = ''
  stream.setEncoding('utf8')
  stream.on('data', (chunk) => {
    const parts = (partial + chunk).split(/\r?\n|\r(?!\n)/)
    partial = parts.pop()
    // Ligne interminable (barre de progression…) : coupée.
    if (partial.length > 8000) { parts.push(partial); partial = '' }
    for (const p of parts) pushLine(s, p, name)
  })
  stream.on('end', () => { if (partial) pushLine(s, partial, name); partial = '' })
}

// --- API ---------------------------------------------------------------------------------------

function view(s) {
  return {
    serverId: s.id, name: s.name, command: s.command, url: s.url, port: s.port, pid: s.pid,
    status: s.status, startedAt: s.startedAt, root: s.root, ...(s.exitCode !== null && s.exitCode !== undefined ? { exitCode: s.exitCode } : {}),
  }
}

function sameRoot(a, b) {
  const n = (p) => (isWin ? path.resolve(p).toLowerCase() : path.resolve(p))
  return n(a) === n(b)
}

/** Serveur lancé pour cette configuration et toujours vivant. */
function findRunning(root, name) {
  for (const s of servers.values()) {
    if (s.status === 'running' || s.status === 'starting') {
      if (sameRoot(s.root, root) && s.name.toLowerCase() === String(name).toLowerCase() && isRunning(s.child)) return s
    }
  }
  return null
}

/**
 * Lance la configuration (ou réutilise celle qui tourne déjà) et attend que son port réponde
 * (≤ 60 s) ou que le processus s'arrête.
 * @returns {Promise<{ server: object, reused: boolean }>}  server.status 'running' | 'failed'
 */
async function start({ root, name, signal, timeoutMs = START_TIMEOUT_MS } = {}) {
  const launch = readLaunch(root)
  const cfg = pickConfig(launch, name)
  const running = findRunning(root, cfg.name)
  if (running) {
    if (running.status === 'starting') await waitReady(running, { signal, timeoutMs })
    return { server: running, reused: true }
  }
  const cwd = cfg.cwd ? path.resolve(root, cfg.cwd) : root
  try {
    if (!fs.statSync(cwd).isDirectory()) throw new Error('not a directory')
  } catch {
    throw new Error(`The working directory of "${cfg.name}" does not exist: ${cwd}. Fix "cwd" in ${launch.file}.`)
  }
  const port = cfg.port || portOfUrl(cfg.url)
  const host = hostOfUrl(cfg.url)
  if (port && await portOpen(port, host)) {
    const err = new Error(`Port ${port} is already in use by another process, so "${cfg.name}" cannot start there. If it is this app's dev server started outside Hector, open it with PreviewStart {"url": "${cfg.url}"}; otherwise stop that process or change "port" in ${launch.file}.`)
    err.code = 'EADDRINUSE'
    throw err
  }
  const id = `preview_${++seq}`
  const dir = path.join(outputRoot(), 'preview')
  let fd = null
  const logFile = path.join(dir, `${id}.log`)
  try {
    fs.mkdirSync(dir, { recursive: true })
    fd = fs.openSync(logFile, 'w')
  } catch { fd = null }
  const s = {
    id, name: cfg.name, root, cwd, command: commandLine(cfg), port, url: cfg.url, pid: null, child: null,
    status: 'starting', startedAt: Date.now(), exitCode: null, ring: [], total: 0, logFile: fd !== null ? logFile : null, fd,
  }
  let spawned
  try {
    spawned = spawnServer(cfg, cwd)
  } catch (err) {
    if (fd !== null) { try { fs.closeSync(fd) } catch { /* fermé */ } }
    throw err
  }
  const child = spawned.child
  s.child = child
  s.pid = child.pid || null
  servers.set(id, s)
  ensureExitHook()
  pushLine(s, `$ ${s.command}  (cwd ${cwd})`, 'meta')
  attachOutput(s, child.stdout, 'stdout')
  attachOutput(s, child.stderr, 'stderr')
  s.exited = new Promise((resolve) => {
    const done = (code, sig) => {
      if (s.exitCode === null) s.exitCode = code ?? (sig ? `signal ${sig}` : null)
      if (s.status === 'running' || s.status === 'starting') s.status = s.status === 'starting' ? 'failed' : 'exited'
      setTimeout(() => {
        if (s.fd !== null) { try { fs.closeSync(s.fd) } catch { /* fermé */ } s.fd = null }
      }, 200).unref?.()
      resolve()
    }
    child.once('exit', done)
    child.once('error', (err) => {
      pushLine(s, `Failed to start: ${err.message}`, 'meta')
      done(null, null)
    })
  })
  await waitReady(s, { signal, timeoutMs })
  return { server: s, reused: false }
}

async function waitReady(s, { signal, timeoutMs = START_TIMEOUT_MS } = {}) {
  const end = Date.now() + timeoutMs
  const host = hostOfUrl(s.url)
  while (Date.now() < end) {
    if (signal?.aborted) {
      await stop(s.id)
      throw signal.reason || new Error('Annulé.')
    }
    if (s.status !== 'starting') return s
    if (!isRunning(s.child)) {
      await Promise.race([s.exited, new Promise((r) => setTimeout(r, 500))])
      s.status = 'failed'
      return s
    }
    if (s.port && await portOpen(s.port, host)) {
      s.status = 'running'
      return s
    }
    await new Promise((r) => setTimeout(r, 250))
  }
  // Délai dépassé : le serveur ne répond pas, il est arrêté pour ne pas rester orphelin.
  await stop(s.id)
  s.status = 'failed'
  s.timedOut = true
  return s
}

/** Arrête un serveur (arbre de processus). */
async function stop(id) {
  const s = servers.get(id)
  if (!s) return null
  const wasRunning = isRunning(s.child)
  await killTree(s.child)
  await Promise.race([s.exited, new Promise((r) => setTimeout(r, 3000))])
  if (s.status === 'running' || s.status === 'starting') s.status = 'stopped'
  else if (wasRunning) s.status = 'stopped'
  return { server: s, stopped: wasRunning }
}

function get(id) {
  return servers.get(String(id || '').trim()) || null
}

function list() {
  return [...servers.values()].map(view)
}

/** Dernières lignes du journal (filtrées : niveau erreur, texte). */
function logs(id, { level = 'all', lines = 50, search } = {}) {
  const s = get(id)
  if (!s) return null
  let all = s.ring
  const filtered = level === 'error' || !!search
  if (level === 'error') all = all.filter((l) => ERROR_LINE.test(l))
  if (search) {
    const needle = String(search).toLowerCase()
    all = all.filter((l) => l.toLowerCase().includes(needle))
  }
  const n = Math.max(1, Math.min(2000, Number(lines) || 50))
  return { server: s, lines: all.slice(-n), total: all.length, filtered }
}

function tail(s, n = 20) {
  return s.ring.slice(-n)
}

/** Arrête tous les serveurs (arrêt du serveur Hector, tests). */
async function stopAll() {
  await Promise.all([...servers.keys()].map((id) => stop(id)))
}

/** Oublie les serveurs arrêtés (tests). */
function forgetStopped() {
  for (const [id, s] of servers) if (!isRunning(s.child)) servers.delete(id)
}

module.exports = {
  launchFile, readLaunch, pickConfig, commandLine, start, stop, stopAll, get, list, logs, tail, view, findRunning, portOpen, forgetStopped, EXAMPLE, RING_MAX,
}
