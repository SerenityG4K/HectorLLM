'use strict'

// Edge / Chrome sans fenêtre (backend « headless », contrat §2.3) : repli quand la fenêtre
// d'Hector n'est pas connectée, et navigateur des tests.
//   - exécutable : réglage code.browserPath, sinon Edge puis Chrome détectés ;
//   - profil dédié <dataDir>/browser/headless (jamais celui de l'utilisateur) ;
//   - port CDP choisi par le navigateur (--remote-debugging-port=0), lu dans sa sortie
//     d'erreur ou dans le fichier DevToolsActivePort du profil ;
//   - un Edge sans fenêtre resté ouvert sur ce profil (serveur arrêté brutalement) est
//     repris plutôt que relancé (le profil est verrouillé par l'instance existante) ;
//   - arrêt : Browser.close par CDP, puis arbre de processus tué ; arrêt forcé à la sortie
//     du processus Node.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { spawn, spawnSync, execFile } = require('node:child_process')
const { fetchVersion } = require('./cdp')

const isWin = process.platform === 'win32'

function isFile(p) {
  try { return fs.statSync(p).isFile() } catch { return false }
}

function whichAll(name) {
  const dirs = String(process.env.PATH || '').split(path.delimiter).filter(Boolean)
  const exts = isWin ? ['.exe', ''] : ['']
  const out = []
  for (const d of dirs) for (const e of exts) {
    const p = path.join(d, name + e)
    if (isFile(p)) out.push(p)
  }
  return out
}

/** Emplacements connus d'Edge puis de Chrome / Chromium. */
function candidates() {
  if (isWin) {
    const pf = process.env.ProgramFiles || 'C:\\Program Files'
    const pf86 = process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)'
    const local = process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local')
    return [
      path.join(pf86, 'Microsoft', 'Edge', 'Application', 'msedge.exe'),
      path.join(pf, 'Microsoft', 'Edge', 'Application', 'msedge.exe'),
      path.join(local, 'Microsoft', 'Edge', 'Application', 'msedge.exe'),
      path.join(pf, 'Google', 'Chrome', 'Application', 'chrome.exe'),
      path.join(pf86, 'Google', 'Chrome', 'Application', 'chrome.exe'),
      path.join(local, 'Google', 'Chrome', 'Application', 'chrome.exe'),
      path.join(local, 'Chromium', 'Application', 'chrome.exe'),
    ]
  }
  if (process.platform === 'darwin') {
    return [
      '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
      '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
      '/Applications/Chromium.app/Contents/MacOS/Chromium',
    ]
  }
  return [
    ...whichAll('microsoft-edge'), ...whichAll('microsoft-edge-stable'), '/opt/microsoft/msedge/msedge',
    ...whichAll('google-chrome'), ...whichAll('google-chrome-stable'), ...whichAll('chromium'), ...whichAll('chromium-browser'),
  ]
}

/**
 * Exécutable Chromium à utiliser : `custom` (réglage code.browserPath) s'il existe, sinon le
 * premier Edge / Chrome trouvé ; null si aucun.
 */
function findBrowser(custom = '') {
  const c = String(custom || '').trim().replace(/^["']|["']$/g, '')
  if (c) return isFile(c) ? c : null
  return candidates().find(isFile) || null
}

function taskkillPath() {
  return path.join(process.env.SystemRoot || process.env.windir || 'C:\\Windows', 'System32', 'taskkill.exe')
}

function isRunning(child) {
  return !!(child && child.pid) && child.exitCode === null && child.signalCode === null
}

function killTree(child) {
  if (!child || !child.pid || !isRunning(child)) return Promise.resolve(false)
  if (!isWin) {
    try { process.kill(-child.pid, 'SIGKILL') } catch { try { child.kill('SIGKILL') } catch { /* déjà terminé */ } }
    return Promise.resolve(true)
  }
  return new Promise((resolve) => {
    execFile(taskkillPath(), ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, timeout: 10000 }, () => {
      if (isRunning(child)) { try { child.kill() } catch { /* déjà terminé */ } }
      resolve(true)
    })
  })
}

function killTreeSync(child) {
  if (!child || !child.pid || !isRunning(child)) return
  if (!isWin) {
    try { process.kill(-child.pid, 'SIGKILL') } catch { /* déjà terminé */ }
    return
  }
  try { spawnSync(taskkillPath(), ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, timeout: 5000, stdio: 'ignore' }) } catch { /* ignoré */ }
}

// Instances lancées par ce processus : arrêtées de force à sa sortie.
const live = new Set()
let exitHook = false
function ensureExitHook() {
  if (exitHook) return
  exitHook = true
  process.on('exit', () => {
    for (const inst of live) killTreeSync(inst.child)
    live.clear()
  })
}

function readActivePort(profileDir) {
  try {
    const [port, wsPath] = fs.readFileSync(path.join(profileDir, 'DevToolsActivePort'), 'utf8').split(/\r?\n/)
    const n = Number(port)
    return Number.isInteger(n) && n > 0 ? { port: n, wsPath: (wsPath || '').trim() } : null
  } catch {
    return null
  }
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

/**
 * Lance (ou reprend) un navigateur sans fenêtre sur `profileDir`.
 * @param {{ executable: string, profileDir: string, signal?: AbortSignal, timeoutMs?: number, extraArgs?: string[] }} o
 * @returns {Promise<{ port: number, wsUrl: string, product: string, pid: number|null, reused: boolean, executable: string,
 *   exited: Promise<void>, close: (conn?) => Promise<void> }>}
 */
async function launch({ executable, profileDir, signal, timeoutMs = 20000, extraArgs = [] } = {}) {
  if (!executable) throw new Error('No Chromium browser found for headless mode.')
  fs.mkdirSync(profileDir, { recursive: true })

  // Instance restée ouverte sur ce profil : reprise (une seconde instance se fermerait aussitôt,
  // le profil étant verrouillé).
  const previous = readActivePort(profileDir)
  if (previous) {
    try {
      const v = await fetchVersion(previous.port, { timeoutMs: 1500 })
      if (!previous.wsPath || v.webSocketDebuggerUrl.endsWith(previous.wsPath)) {
        return {
          port: previous.port, wsUrl: v.webSocketDebuggerUrl, product: v.Browser || '', pid: null, reused: true, executable,
          exited: new Promise(() => {}),
          async close(conn) {
            try { await conn?.send('Browser.close', {}, undefined, { timeoutMs: 3000 }) } catch { /* déjà fermé */ }
          },
        }
      }
    } catch { /* fichier périmé : lancement normal */ }
    try { fs.rmSync(path.join(profileDir, 'DevToolsActivePort'), { force: true }) } catch { /* ignoré */ }
  }

  const args = [
    '--headless=new',
    '--remote-debugging-port=0',
    '--remote-debugging-address=127.0.0.1',
    `--user-data-dir=${profileDir}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-extensions',
    '--disable-component-extensions-with-background-pages',
    '--disable-background-networking',
    '--disable-sync',
    '--disable-default-apps',
    '--disable-breakpad',
    '--disable-crash-reporter',
    '--mute-audio',
    '--hide-crash-restore-bubble',
    '--disk-cache-size=33554432',
    '--window-size=1280,800',
    ...extraArgs,
    'about:blank',
  ]
  const child = spawn(executable, args, { stdio: ['ignore', 'ignore', 'pipe'], windowsHide: true, detached: !isWin })
  const inst = { child }
  live.add(inst)
  ensureExitHook()
  let stderr = ''
  let wsFromStderr = null
  child.stderr.setEncoding('utf8')
  child.stderr.on('data', (chunk) => {
    if (stderr.length < 20000) stderr += chunk
    const m = /DevTools listening on (ws:\/\/\S+)/.exec(stderr)
    if (m) wsFromStderr = m[1]
  })
  const exited = new Promise((resolve) => {
    child.once('exit', () => { live.delete(inst); resolve() })
    child.once('error', () => { live.delete(inst); resolve() })
  })
  let spawnError = null
  child.once('error', (err) => { spawnError = err })

  const deadline = Date.now() + timeoutMs
  let wsUrl = null
  while (Date.now() < deadline) {
    if (signal?.aborted) break
    if (spawnError) break
    if (!isRunning(child) && child.exitCode !== null) break
    if (wsFromStderr) { wsUrl = wsFromStderr; break }
    const file = readActivePort(profileDir)
    if (file && file.wsPath) { wsUrl = `ws://127.0.0.1:${file.port}${file.wsPath}`; break }
    await sleep(50)
  }
  if (!wsUrl) {
    await killTree(child)
    if (signal?.aborted) throw signal.reason || new Error('Annulé.')
    const tail = stderr.trim().split(/\r?\n/).slice(-5).join('\n')
    if (spawnError) throw new Error(`Could not start the headless browser (${executable}): ${spawnError.message}`)
    throw new Error(`The headless browser did not start within ${Math.round(timeoutMs / 1000)} s (${executable}).${tail ? `\n${tail}` : ''}`)
  }
  const port = Number(new URL(wsUrl).port)
  let product = ''
  try { product = (await fetchVersion(port, { timeoutMs: 3000 })).Browser || '' } catch { /* facultatif */ }
  return {
    port, wsUrl, product, pid: child.pid, reused: false, executable, exited,
    async close(conn) {
      // Fermeture propre (le profil est écrit), puis arbre tué s'il traîne.
      if (conn && !conn.closed) {
        try { await conn.send('Browser.close', {}, undefined, { timeoutMs: 3000 }) } catch { /* déjà fermé */ }
      }
      await Promise.race([exited, sleep(3000)])
      await killTree(child)
      await Promise.race([exited, sleep(2000)])
      live.delete(inst)
    },
  }
}

module.exports = { findBrowser, launch, candidates, killTreeSync }
