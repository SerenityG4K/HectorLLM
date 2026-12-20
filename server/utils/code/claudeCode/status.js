'use strict'

// Binaire Claude Code officiel (moteur « Claude Code · abonnement ») : détection, état
// de connexion et ouverture de la connexion.
//
// Règles d'Anthropic (page « Legal and compliance », vérifiée le 2026-09-27) : une
// application peut lancer le binaire Claude Code NON MODIFIÉ dans lequel l'utilisateur se
// connecte lui-même avec son abonnement ; elle ne doit ni implémenter la connexion
// claude.ai, ni lire, stocker ou relayer ses identifiants. D'où :
//   - l'état vient UNIQUEMENT de `claude auth status --json` (jamais des fichiers
//     d'identifiants de ~/.claude ni du trousseau) ;
//   - la connexion s'ouvre dans un terminal VISIBLE (`claude auth login`), où
//     l'utilisateur suit lui-même le parcours d'Anthropic.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { execFile, spawn } = require('node:child_process')

const isWin = process.platform === 'win32'
const CACHE_MS = 30 * 1000
let cache = null

// Variables retirées de l'environnement de Claude Code :
//   - ANTHROPIC_API_KEY / ANTHROPIC_AUTH_TOKEN : présentes dans l'environnement de
//     HectorLLM, elles feraient facturer l'API au lieu d'utiliser l'abonnement connecté ;
//   - CLAUDECODE, CLAUDE_CODE_ENTRYPOINT, CLAUDE_CODE_SSE_PORT : marques d'une session
//     Claude Code parente (HectorLLM lancé depuis Claude Code) qui ne concernent pas ce
//     processus.
const STRIPPED_ENV = ['ANTHROPIC_API_KEY', 'ANTHROPIC_AUTH_TOKEN', 'CLAUDECODE', 'CLAUDE_CODE_ENTRYPOINT', 'CLAUDE_CODE_SSE_PORT']

/** Environnement d'un processus Claude Code lancé par HectorLLM. */
function claudeEnv(extra = {}) {
  const env = { ...process.env }
  for (const key of Object.keys(env)) {
    if (STRIPPED_ENV.includes(isWin ? key.toUpperCase() : key)) delete env[key]
  }
  // Le hook HTTP de sauvegarde vise 127.0.0.1 : jamais via un proxy d'entreprise.
  const noProxyKey = Object.keys(env).find((k) => k.toUpperCase() === 'NO_PROXY') || 'NO_PROXY'
  const noProxy = String(env[noProxyKey] || '').split(',').map((s) => s.trim()).filter(Boolean)
  for (const host of ['127.0.0.1', 'localhost']) if (!noProxy.includes(host)) noProxy.push(host)
  env[noProxyKey] = noProxy.join(',')
  return { ...env, ...extra }
}

function isFile(p) {
  try { return fs.statSync(p).isFile() } catch { return false }
}

/** Recherche dans le PATH (sans passer par un shell). */
function onPath(names) {
  const dirs = String(process.env.PATH || '').split(path.delimiter).filter(Boolean)
  for (const dir of dirs) {
    for (const name of names) {
      const p = path.join(dir, name)
      // Jamais le « bash » de WSL ni un lanceur du système : on ne cherche que « claude ».
      if (isFile(p)) return p
    }
  }
  return null
}

/**
 * Chemin du binaire Claude Code, ou null.
 * Ordre : réglage `code.claudeCodePath`, PATH, installation native (~/.local/bin),
 * installation npm globale.
 */
function findClaudeCode(settings) {
  const configured = String(settings?.code?.claudeCodePath || '').trim()
  if (configured) return isFile(configured) ? configured : null
  const names = isWin ? ['claude.exe', 'claude.cmd'] : ['claude']
  const found = onPath(names)
  if (found) return found
  const home = os.homedir()
  const candidates = isWin
    ? [path.join(home, '.local', 'bin', 'claude.exe'), path.join(process.env.APPDATA || path.join(home, 'AppData', 'Roaming'), 'npm', 'claude.cmd')]
    : [path.join(home, '.local', 'bin', 'claude'), path.join(home, '.claude', 'local', 'claude'), '/usr/local/bin/claude', '/opt/homebrew/bin/claude']
  return candidates.find(isFile) || null
}

// Lancement sans shell ; seul un .cmd/.bat (installation npm sous Windows) passe par
// cmd.exe, la ligne entière entre guillemets (règle de /s) et chaque argument cité.
function cmdQuote(arg) {
  const s = String(arg)
  return s && !/[\s"^&|<>()%!,;=]/.test(s) ? s : `"${s.replace(/"/g, '""')}"`
}

/** { command, args, verbatim } pour lancer `file` avec `args`. */
function launchSpec(file, args) {
  if (isWin && /\.(cmd|bat)$/i.test(file)) {
    const line = [file, ...args].map(cmdQuote).join(' ')
    return { command: process.env.ComSpec || 'cmd.exe', args: ['/d', '/s', '/c', `"${line}"`], verbatim: true }
  }
  return { command: file, args, verbatim: false }
}

/** Exécute le binaire et renvoie stdout. */
function run(file, args, { timeout = 20000 } = {}) {
  return new Promise((resolve, reject) => {
    const spec = launchSpec(file, args)
    execFile(spec.command, spec.args, { timeout, windowsHide: true, windowsVerbatimArguments: spec.verbatim, maxBuffer: 1024 * 1024, env: claudeEnv({ NO_COLOR: '1' }) }, (err, stdout, stderr) => {
      if (err && !stdout) return reject(new Error(String(stderr || err.message).trim().slice(0, 500)))
      resolve(String(stdout || ''))
    })
  })
}

/**
 * État du binaire : { installed, path, version, loggedIn, authMethod, apiProvider, error? }.
 * Mis en cache 30 s (refresh pour forcer).
 */
async function claudeCodeStatus({ settings, refresh = false } = {}) {
  const file = findClaudeCode(settings)
  if (!refresh && cache && cache.path === file && Date.now() - cache.at < CACHE_MS) return cache.value
  let value
  if (!file) {
    value = { installed: false, path: null, version: null, loggedIn: false, authMethod: null, apiProvider: null }
  } else {
    value = { installed: true, path: file, version: null, loggedIn: false, authMethod: null, apiProvider: null }
    try {
      value.version = (await run(file, ['--version'])).trim().split('\n')[0].slice(0, 80) || null
    } catch (err) {
      value.error = `Claude Code ne répond pas : ${err.message}`
    }
    try {
      const out = await run(file, ['auth', 'status', '--json'])
      const status = JSON.parse(out.slice(out.indexOf('{')))
      value.loggedIn = status.loggedIn === true
      value.authMethod = typeof status.authMethod === 'string' ? status.authMethod : null
      value.apiProvider = typeof status.apiProvider === 'string' ? status.apiProvider : null
    } catch (err) {
      if (!value.error) value.error = `État de connexion illisible : ${err.message}`
    }
  }
  cache = { at: Date.now(), path: file, value }
  return value
}

function forgetStatus() {
  cache = null
}

/**
 * Ouvre un terminal VISIBLE qui lance `claude auth login` : l'utilisateur s'y connecte
 * lui-même (parcours d'Anthropic). Ne lit ni ne récupère rien. Renvoie immédiatement.
 */
function openLogin({ settings } = {}) {
  const file = findClaudeCode(settings)
  if (!file) throw new Error('Claude Code n’est pas installé : installez-le (https://code.claude.com/docs/en/setup) puis réessayez.')
  forgetStatus()
  let child
  if (isWin) {
    // start "titre" cmd /k "<claude>" auth login — la fenêtre reste ouverte à la fin.
    child = spawn(process.env.ComSpec || 'cmd.exe', ['/d', '/c', 'start', '"Claude Code — connexion"', 'cmd', '/k', `"${file}" auth login`], {
      detached: true, stdio: 'ignore', windowsVerbatimArguments: true, env: claudeEnv(),
    })
  } else if (process.platform === 'darwin') {
    const script = `tell application "Terminal" to do script "${file.replace(/"/g, '\\"')} auth login"`
    child = spawn('osascript', ['-e', script, '-e', 'tell application "Terminal" to activate'], { detached: true, stdio: 'ignore', env: claudeEnv() })
  } else {
    child = spawn('x-terminal-emulator', ['-e', file, 'auth', 'login'], { detached: true, stdio: 'ignore', env: claudeEnv() })
  }
  child.on('error', () => {})
  child.unref()
  return { opened: true, path: file }
}

module.exports = { findClaudeCode, claudeCodeStatus, forgetStatus, openLogin, claudeEnv, launchSpec }
