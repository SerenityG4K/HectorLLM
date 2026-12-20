'use strict'

// Shells du terminal intégré (contrat §2.6) et leur lancement avec l'intégration shell (§2.5) :
//   - Windows : pwsh (PowerShell 7, si trouvé), powershell (Windows PowerShell), cmd (Invite de
//     commandes), bash (Git Bash, si trouvé — même détection que les outils Bash/PowerShell) ;
//   - ailleurs : $SHELL, bash, zsh, sh trouvés ;
//   - « auto » = pwsh sinon powershell sous Windows, $SHELL sinon bash ailleurs ;
//   - réglage code.terminalShell : un de ces identifiants, ou le chemin d'un exécutable.
// Intégration : PowerShell par -EncodedCommand (integration.ps1, après le profil), bash par
// --rcfile (integration.bash copié dans <données>/terminal/), cmd par la variable PROMPT ;
// autres shells sans intégration.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const isWin = process.platform === 'win32'

const LABELS = {
  pwsh: 'PowerShell 7',
  powershell: 'Windows PowerShell',
  cmd: 'Invite de commandes',
  bash: isWin ? 'Git Bash' : 'Bash',
  zsh: 'Zsh',
  sh: 'sh',
  fish: 'Fish',
}

// Titre par défaut d'un onglet (numéroté s'il existe déjà).
const TITLES = {
  pwsh: 'PowerShell',
  powershell: 'PowerShell',
  cmd: 'Invite de commandes',
  bash: isWin ? 'Git Bash' : 'Bash',
  zsh: 'Zsh',
  sh: 'sh',
  fish: 'Fish',
}

// Variables du serveur HectorLLM à ne pas transmettre (PORT ferait démarrer une appli sur le
// port d'Hector) — même liste que shell.js et preview.js.
const PRIVATE_ENV = /^(PORT|HECTOR_PORT|HECTOR_DEV|HECTOR_DATA_DIR|ELECTRON_RUN_AS_NODE|ELECTRON_NO_ATTACH_CONSOLE|__HECTOR_\w*)$/i

// Invite de cmd : fin de commande, dossier courant (OSC 7, chemin brut), invite encadrée.
const CMD_PROMPT = '$e]133;D$e\\$e]7;$P$e\\$e]133;A$e\\$P$G$e]133;B$e\\'

function isFile(p) {
  try { return fs.statSync(p).isFile() } catch {
    try { return fs.lstatSync(p).isSymbolicLink() || /\\WindowsApps\\/i.test(p) } catch { return false }
  }
}

function whichAll(name) {
  const found = []
  for (const raw of String(process.env.PATH || process.env.Path || '').split(path.delimiter)) {
    const dir = raw.trim().replace(/^"(.*)"$/, '$1')
    if (!dir) continue
    const candidate = path.join(dir, name)
    if (isFile(candidate)) found.push(candidate)
  }
  return found
}

function systemRoot() {
  return process.env.SystemRoot || process.env.windir || 'C:\\Windows'
}

/** Famille d'un shell pour l'intégration et les permissions : powershell, bash, cmd ou other. */
function familyOf(id) {
  if (id === 'pwsh' || id === 'powershell') return 'powershell'
  if (id === 'bash' || id === 'zsh' || id === 'sh') return 'bash'
  if (id === 'cmd') return 'cmd'
  return 'other'
}

/** Identifiant d'un exécutable d'après son nom (pwsh.exe → pwsh) ; 'custom' si inconnu. */
function idOfExecutable(file) {
  const base = path.basename(String(file || '')).toLowerCase().replace(/\.exe$/, '')
  if (['pwsh', 'powershell', 'cmd', 'bash', 'zsh', 'sh', 'fish'].includes(base)) return base
  return 'custom'
}

let cache = null

/**
 * Shells disponibles sur la machine du serveur, dans l'ordre du menu :
 * [{ id, label, path }] (détectés une fois par processus).
 */
function detect({ refresh = false } = {}) {
  if (cache && !refresh) return cache.map((s) => ({ ...s }))
  const list = []
  if (isWin) {
    let detected = {}
    try { detected = require('../tools/shell').detectShells({ refresh }) } catch { detected = {} }
    const ps = detected.powershell
    if (ps && /pwsh\.exe$/i.test(ps)) list.push({ id: 'pwsh', label: LABELS.pwsh, path: ps })
    const winPs = path.join(systemRoot(), 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe')
    if (isFile(winPs)) list.push({ id: 'powershell', label: LABELS.powershell, path: winPs })
    else if (ps && !/pwsh\.exe$/i.test(ps)) list.push({ id: 'powershell', label: LABELS.powershell, path: ps })
    const cmd = process.env.ComSpec && isFile(process.env.ComSpec) ? process.env.ComSpec : path.join(systemRoot(), 'System32', 'cmd.exe')
    if (isFile(cmd)) list.push({ id: 'cmd', label: LABELS.cmd, path: cmd })
    if (detected.bash) list.push({ id: 'bash', label: LABELS.bash, path: detected.bash })
  } else {
    const seen = new Set()
    const add = (id, file) => {
      if (!file || seen.has(id) || !isFile(file)) return
      seen.add(id)
      list.push({ id, label: LABELS[id] || path.basename(file), path: file })
    }
    const envShell = process.env.SHELL
    if (envShell) {
      const id = idOfExecutable(envShell)
      if (id !== 'custom' && id !== 'cmd' && id !== 'powershell') add(id, envShell)
    }
    for (const id of ['bash', 'zsh', 'sh']) add(id, whichAll(id)[0] || ['/bin', '/usr/bin', '/usr/local/bin', '/opt/homebrew/bin'].map((d) => path.join(d, id)).find(isFile))
  }
  cache = list
  return list.map((s) => ({ ...s }))
}

/**
 * Shell à lancer pour `wanted` (id, chemin d'exécutable, 'auto' ou vide = réglage).
 * @returns {{ id, label, path, family }} ; lève une Error (message en français) si introuvable.
 */
function resolve(wanted, setting = 'auto') {
  const shells = detect()
  const byId = (id) => shells.find((s) => s.id === id)
  const autoShell = () => {
    if (isWin) return byId('pwsh') || byId('powershell') || byId('cmd') || shells[0]
    const envShell = process.env.SHELL ? shells.find((s) => s.path === process.env.SHELL) : null
    return envShell || byId('bash') || shells[0]
  }
  let want = typeof wanted === 'string' && wanted.trim() ? wanted.trim() : (typeof setting === 'string' && setting.trim() ? setting.trim() : 'auto')
  let found = null
  if (want === 'auto') found = autoShell()
  else if (LABELS[want] || want === 'custom') {
    found = byId(want)
    if (!found) {
      const label = LABELS[want] || want
      throw Object.assign(new Error(`Shell indisponible sur cette machine : ${label}.`), { status: 400 })
    }
  } else {
    // Chemin d'un exécutable.
    if (/[\r\n\0]/.test(want) || !isFile(want)) throw Object.assign(new Error(`Shell introuvable : « ${want.slice(0, 300)} ».`), { status: 400 })
    const id = idOfExecutable(want)
    const known = shells.find((s) => s.path.toLowerCase() === want.toLowerCase())
    found = known || { id, label: LABELS[id] || path.basename(want), path: want }
  }
  if (!found) throw Object.assign(new Error('Aucun shell n’a été trouvé sur cette machine.'), { status: 503 })
  return { ...found, family: familyOf(found.id) }
}

/** Identifiant du shell par défaut (réglage résolu), null si aucun. */
function defaultId(setting = 'auto') {
  try { return resolve(null, setting).id } catch { return null }
}

// --- Intégration ----------------------------------------------------------------------------

let psEncoded = null

/** Script PowerShell d'intégration, sans commentaires ni lignes vides, encodé pour -EncodedCommand. */
function powershellEncoded(prelude = '') {
  if (!prelude && psEncoded) return psEncoded
  const src = fs.readFileSync(path.join(__dirname, 'integration.ps1'), 'utf8')
  const body = src.split(/\r?\n/).filter((l) => l.trim() && !/^\s*#/.test(l)).join('\n')
  const encoded = Buffer.from(`${prelude ? `${prelude}\n` : ''}${body}`, 'utf16le').toString('base64')
  if (!prelude) psEncoded = encoded
  return encoded
}

function dataDir() {
  try { return require('../../database').dataDir() } catch { return process.env.HECTOR_DATA_DIR || path.join(os.homedir(), '.hectorllm') }
}

/** Fichier --rcfile de bash, copié (fins de ligne LF) dans <données>/terminal/bashrc. */
function bashRcFile() {
  const src = fs.readFileSync(path.join(__dirname, 'integration.bash'), 'utf8').replace(/\r\n/g, '\n')
  const dir = path.join(dataDir(), 'terminal')
  const file = path.join(dir, 'bashrc')
  let current = null
  try { current = fs.readFileSync(file, 'utf8') } catch { current = null }
  if (current !== src) {
    fs.mkdirSync(dir, { recursive: true })
    fs.writeFileSync(file, src)
  }
  return file
}

/** Environnement du shell : celui du serveur (sans ses variables propres) + TERM… */
function shellEnv(extra = {}) {
  const env = {}
  for (const [k, v] of Object.entries(process.env)) if (!PRIVATE_ENV.test(k) && typeof v === 'string') env[k] = v
  env.TERM = 'xterm-256color'
  env.COLORTERM = 'truecolor'
  env.TERM_PROGRAM = 'HectorLLM'
  // wsl.exe écrit en UTF-8 même quand sa sortie est redirigée (un tuyau dans le terminal).
  env.WSL_UTF8 = '1'
  return { ...env, ...extra }
}

/**
 * Commande de lancement d'un shell avec son intégration.
 * @param {{ id, path, family }} shell
 * @param {{ prelude?: string }} [opts]  prelude : script PowerShell exécuté avant l'intégration (tests)
 * @returns {{ file, args, env, integration: boolean }}
 */
function launch(shell, { prelude = '' } = {}) {
  const fam = shell.family || familyOf(shell.id)
  if (fam === 'powershell') {
    return {
      file: shell.path,
      args: ['-NoLogo', '-NoExit', '-ExecutionPolicy', 'Bypass', '-EncodedCommand', powershellEncoded(prelude)],
      env: shellEnv(),
      integration: true,
    }
  }
  if (shell.id === 'bash') {
    // Git Bash et macOS : configuration d'un shell de connexion (comme leurs terminaux).
    // CHERE_INVOKING : le /etc/profile de MSYS2 reste dans le dossier de départ.
    const login = isWin || process.platform === 'darwin'
    const extra = login ? { HECTOR_SHELL_LOGIN: '1', ...(isWin ? { CHERE_INVOKING: '1' } : {}) } : {}
    return { file: shell.path, args: ['--rcfile', bashRcFile(), '-i'], env: shellEnv(extra), integration: true }
  }
  if (fam === 'cmd') return { file: shell.path, args: [], env: shellEnv({ PROMPT: CMD_PROMPT }), integration: true }
  return { file: shell.path, args: shell.id === 'zsh' || shell.id === 'bash' || shell.id === 'sh' ? ['-i'] : [], env: shellEnv(), integration: false }
}

/** Titre par défaut d'un onglet pour ce shell. */
function defaultTitle(shell) {
  return TITLES[shell.id] || shell.label || path.basename(shell.path || 'shell')
}

module.exports = { detect, resolve, defaultId, launch, familyOf, idOfExecutable, defaultTitle, shellEnv, powershellEncoded, bashRcFile, LABELS, CMD_PROMPT, PRIVATE_ENV }
