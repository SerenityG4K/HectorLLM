'use strict'

// Outils shell de Hector Code : Bash (Git Bash sous Windows), PowerShell, et les
// tâches d'arrière-plan (TaskOutput, TaskStop — anciennement BashOutput, KillShell ;
// registre et notifications dans ../background.js).
//
// Chaque commande lance un NOUVEAU processus ; seul le dossier courant persiste
// d'un appel à l'autre, grâce à une sentinelle imprimée après la commande et
// retirée de la sortie. La commande de l'utilisateur ne passe jamais par la
// ligne de commande du processus : sous Windows, le runtime MSYS de Git Bash
// réinterprète les antislashs des arguments (« a\\b » devient « a\b ») et
// PowerShell 5.1 lancé avec -EncodedCommand sérialise ses erreurs en CLIXML.
// Elle est donc transmise par une variable d'environnement (ou un fichier
// temporaire si elle est trop longue) et exécutée par un petit amorçage fixe.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const crypto = require('node:crypto')
const { spawn, spawnSync, execFile, execFileSync } = require('node:child_process')
const { StringDecoder } = require('node:string_decoder')
const { isWin, toPosix, normalizeInputPath, isInsideAny, samePath } = require('../paths')
const { truncateForModel } = require('../output')

// Marqueurs écrits par l'amorçage (construits par morceaux pour qu'un `cat` ou un
// `grep` de ce fichier ne soit pas pris pour une vraie sentinelle).
const CWD_MARK = '<<<HECTOR_' + 'CWD>>>'
const PID_MARK = '<<<HECTOR_' + 'PID>>>'
// Codes de sortie de la dernière commande et de chaque étape de son tube (PIPESTATUS),
// relevés juste après la commande : un `cargo build | tail` qui échoue sort avec le code
// de `tail` (0) ; on le signale quand même.
const PIPE_MARK = '<<<HECTOR_' + 'PIPE>>>'
const PIPE_CAPTURE = '\n__hector_st=("$?" "${PIPESTATUS[@]}")'
/** Code de sortie d'une étape coupée par la commande suivante du tube (SIGPIPE) : normal. */
const SIGPIPE_EXIT = 141
const PID_LINE_RE = new RegExp(`^${PID_MARK}(\\d+)\\r?\\n`)

const DEFAULT_TIMEOUT_MS = 120000
const MAX_TIMEOUT_MS = 600000
const OUTPUT_MAX = 30000
const OUTPUT_HEAD = 20000
const OUTPUT_TAIL = 10000
// Au-delà, le script passe par un fichier temporaire (une variable d'environnement
// Windows est limitée à 32 767 caractères).
const INLINE_SCRIPT_MAX = 30000
// Délai laissé aux tuyaux après la fin du shell : un processus lancé avec `&` peut
// les garder ouverts indéfiniment, on n'attend donc pas leur fermeture.
const EXIT_GRACE_MS = 300
const KILL_GRACE_MS = 5000
const PROGRESS_INTERVAL_MS = 250
const LIVE_OUTPUT_MAX = 200000
// Sortie conservée EN ENTIER jusqu'à cette taille : au-delà de ce que le modèle peut lire,
// output.js la sauvegarde sur disque et lui en montre le début et la fin.
const FULL_OUTPUT_KEEP = 2000000
const BACKGROUND_BUFFER_MAX = 1000000
const BACKGROUND_WAIT_MS = 2000
const MAX_FINISHED_SHELLS = 50

// ---------------------------------------------------------------------------
// Détection des shells

function isFile(p) {
  try { return fs.statSync(p).isFile() } catch {
    // Alias d'exécution (WindowsApps) : lien d'analyse que stat ne suit pas.
    try { return fs.lstatSync(p).isSymbolicLink() || /\\WindowsApps\\/i.test(p) } catch { return false }
  }
}

function isDirectory(p) {
  try { return fs.statSync(p).isDirectory() } catch { return false }
}

/** Exécutables `name` présents dans le PATH, dans l'ordre. */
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

// Le bash.exe de System32 (ou l'alias WindowsApps) lance WSL : jamais celui-là.
function isWslLauncher(p) {
  return /\\windows\\(system32|sysnative)\\|\\microsoft\\windowsapps\\/i.test(p)
}

function findGitBash() {
  const env = process.env
  if (env.HECTOR_GIT_BASH_PATH && isFile(env.HECTOR_GIT_BASH_PATH)) return path.normalize(env.HECTOR_GIT_BASH_PATH)
  const roots = []
  for (const base of [env.ProgramFiles, env.ProgramW6432, env['ProgramFiles(x86)'], env.LOCALAPPDATA && path.join(env.LOCALAPPDATA, 'Programs'), 'C:\\Program Files']) {
    if (base) roots.push(path.join(base, 'Git'))
  }
  // git.exe du PATH : <Git>\cmd\git.exe, <Git>\bin\git.exe ou <Git>\mingw64\bin\git.exe.
  for (const git of whichAll('git.exe')) {
    let dir = path.dirname(git)
    for (let i = 0; i < 3; i++) { roots.push(dir); dir = path.dirname(dir) }
  }
  for (const root of roots) {
    const candidate = path.join(root, 'bin', 'bash.exe')
    if (isFile(candidate)) return candidate
  }
  // `git --exec-path` → <Git>/mingw64/libexec/git-core
  try {
    const execPath = execFileSync('git', ['--exec-path'], { encoding: 'utf8', timeout: 3000, windowsHide: true, stdio: ['ignore', 'pipe', 'ignore'] }).trim()
    let dir = path.normalize(execPath)
    for (let i = 0; i < 4 && execPath; i++) {
      dir = path.dirname(dir)
      const candidate = path.join(dir, 'bin', 'bash.exe')
      if (isFile(candidate)) return candidate
    }
  } catch { /* git absent */ }
  // Dernier recours : un bash.exe du PATH (MSYS2, Cygwin…), en préférant le lanceur
  // <racine>\bin\bash.exe qui prépare l'environnement (PATH, MSYSTEM, HOME).
  for (const candidate of whichAll('bash.exe')) {
    if (isWslLauncher(candidate)) continue
    const launcher = path.join(path.dirname(candidate), '..', '..', 'bin', 'bash.exe')
    if (/[\\/]usr[\\/]bin$/i.test(path.dirname(candidate)) && isFile(launcher)) return path.normalize(launcher)
    return candidate
  }
  return null
}

function findPosixBash() {
  const inPath = whichAll('bash')[0]
  if (inPath) return inPath
  return ['/bin/bash', '/usr/bin/bash', '/usr/local/bin/bash', '/opt/homebrew/bin/bash'].find(isFile) || null
}

function findPowerShell() {
  const env = process.env
  if (!isWin) return whichAll('pwsh')[0] || null
  // PowerShell 7+ (pwsh) d'abord : version stable la plus récente, préversions ensuite.
  const candidates = []
  for (const base of new Set([env.ProgramFiles, env.ProgramW6432, 'C:\\Program Files'].filter(Boolean))) {
    const dir = path.join(base, 'PowerShell')
    let versions = []
    try { versions = fs.readdirSync(dir) } catch { continue }
    versions.sort((a, b) => (/preview/i.test(a) - /preview/i.test(b)) || (parseFloat(b) || 0) - (parseFloat(a) || 0))
    for (const v of versions) candidates.push(path.join(dir, v, 'pwsh.exe'))
  }
  candidates.push(...whichAll('pwsh.exe'))
  const pwsh = candidates.find(isFile)
  if (pwsh) return pwsh
  const system = path.join(env.SystemRoot || env.windir || 'C:\\Windows', 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe')
  if (isFile(system)) return system
  return whichAll('powershell.exe')[0] || null
}

let shellCache = null

/** Shells disponibles, détectés une fois par processus : { bash, powershell } (chemins ou null). */
function detectShells({ refresh = false } = {}) {
  if (!shellCache || refresh) {
    shellCache = { bash: isWin ? findGitBash() : findPosixBash(), powershell: findPowerShell() }
  }
  return { ...shellCache }
}

// ---------------------------------------------------------------------------
// Nettoyage et bornage de la sortie

// CSI (7 et 8 bits), OSC (terminé par BEL ou ST), DCS/SOS/PM/APC, puis les
// séquences d'échappement courtes (ESC ( B, ESC =, ESC 7…).
const ANSI_RE = /\u009b[0-?]*[ -/]*[@-~]|\u001b\[[0-?]*[ -/]*[@-~]|\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)|\u001b[PX^_][^\u001b]*\u001b\\|\u001b[ -/]*[0-OQ-WYZ\\`a-~]/g

/** Retire les séquences d'échappement ANSI (couleurs, curseur, titres, liens). */
function stripAnsi(text) {
  return String(text ?? '').replace(ANSI_RE, '')
}

// Texte lisible par le modèle : sans ANSI, fins de ligne LF, lignes réécrites par
// un retour chariot réduites à leur dernier état (barres de progression),
// surfrappes (« a\bb ») résolues, caractères de contrôle et BOM retirés.
function sanitize(text) {
  let t = stripAnsi(text).replace(/\r+\n/g, '\n').replace(/[^\n]*\r/g, '')
  for (let i = 0; i < 8 && t.includes('\b'); i++) {
    const next = t.replace(/[^\n\b]\b/g, '')
    if (next === t) break
    t = next
  }
  return t.replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f\ufeff]/g, '')
}

/**
 * Tronque une sortie trop longue en gardant le début et la fin.
 * @param {string} text
 * @param {{ max?: number, head?: number, tail?: number }} [opts]
 */
function truncateOutput(text, { max = OUTPUT_MAX, head = OUTPUT_HEAD, tail = OUTPUT_TAIL } = {}) {
  const s = String(text ?? '')
  if (s.length <= max) return s
  return `${s.slice(0, head)}\n\n[... ${s.length - head - tail} characters truncated ...]\n\n${s.slice(s.length - tail)}`
}

// Décodage d'un flux de sortie : UTF-8, sauf un morceau manifestement en UTF-16LE (un octet
// nul après chaque caractère ASCII). Des programmes Windows écrivent ainsi dans un tuyau (wsl.exe
// sans WSL_UTF8, wmic…) ; lus en UTF-8, chaque « \r\0\n\0 » passait pour un retour en début de
// ligne et la sortie entière disparaissait au nettoyage. Morceau par morceau : une commande peut
// mêler les deux (« wsl -l; echo fini »).
function looksUtf16le(buf) {
  if (buf.length >= 2 && buf[0] === 0xff && buf[1] === 0xfe) return true
  const n = Math.min(buf.length, 512) >> 1
  if (n < 2) return false
  let wide = 0
  for (let i = 0; i < n; i++) if (buf[2 * i + 1] === 0 && buf[2 * i] !== 0) wide++
  return wide >= n * 0.9
}

class OutputDecoder {
  constructor() {
    this.utf8 = new StringDecoder('utf8')
    this.carry = null // dernier octet d'un morceau UTF-16 de longueur impaire
  }

  push(chunk) {
    if (typeof chunk === 'string') return chunk
    let buf = this.carry ? Buffer.concat([this.carry, chunk]) : chunk
    this.carry = null
    if (!looksUtf16le(buf)) return this.utf8.write(buf)
    const pending = this.utf8.end() // fin d'un caractère UTF-8 coupé avant ce morceau
    if (buf.length % 2) {
      this.carry = buf.subarray(buf.length - 1)
      buf = buf.subarray(0, buf.length - 1)
    }
    return pending + buf.toString('utf16le').replace(/^\ufeff/, '')
  }

  end() {
    const rest = this.carry ? this.utf8.write(this.carry) : ''
    this.carry = null
    return rest + this.utf8.end()
  }
}

// Nettoyage incrémental d'un flux : une séquence ANSI ou un « \r\n » coupés entre
// deux morceaux sont retenus jusqu'au morceau suivant.
class StreamCleaner {
  constructor() { this.carry = '' }

  push(chunk) {
    let text = this.carry + chunk
    this.carry = ''
    const esc = text.lastIndexOf('\u001b')
    if (esc !== -1 && text.length - esc < 256 && stripAnsi(text.slice(esc)).startsWith('\u001b')) {
      this.carry = text.slice(esc)
      text = text.slice(0, esc)
    }
    const cr = /\r+$/.exec(text)
    if (cr) {
      this.carry = cr[0] + this.carry
      text = text.slice(0, cr.index)
    }
    return sanitize(text)
  }

  flush() {
    const text = this.carry
    this.carry = ''
    return sanitize(text)
  }
}

function partialSuffix(text, mark) {
  for (let k = Math.min(mark.length - 1, text.length); k > 0; k--) {
    if (text.endsWith(mark.slice(0, k))) return k
  }
  return 0
}

// Filtre de la sortie standard : retire la ligne d'identifiant MSYS écrite en
// premier par l'amorçage bash (Windows) et retient la sentinelle de dossier.
// La DERNIÈRE sentinelle fait foi : une commande qui affiche ce fichier source
// ne trompe donc pas le suivi du dossier.
class StdoutFilter {
  constructor({ pid = false, cwd = false } = {}) {
    this.expectPid = pid
    this.trackCwd = cwd
    this.head = ''
    this.held = ''
    this.pid = null
  }

  push(chunk) {
    let text = chunk
    if (this.expectPid) {
      this.head += text
      const nl = this.head.indexOf('\n')
      if (nl === -1 && this.head.length < 64) return ''
      this.expectPid = false
      text = this.head
      this.head = ''
      const m = PID_LINE_RE.exec(text)
      if (m) {
        this.pid = Number(m[1])
        text = text.slice(m[0].length)
      }
    }
    if (!this.trackCwd) return text
    this.held += text
    const at = this.held.lastIndexOf(CWD_MARK)
    let cut = at !== -1 ? at : this.held.length - partialSuffix(this.held, CWD_MARK)
    // Une « sentinelle » suivie de beaucoup de texte n'était pas la nôtre.
    if (at !== -1 && this.held.length - at > 8192) cut = this.held.length - partialSuffix(this.held, CWD_MARK)
    const out = this.held.slice(0, cut)
    this.held = this.held.slice(cut)
    return out
  }

  /**
   * Fin du flux : { rest, cwd, pipe } — texte restant à émettre, dossier brut (ou null) et
   * codes de sortie relevés après la commande (ligne qui suit la sentinelle de dossier).
   */
  finish() {
    let rest = this.head + this.held
    this.head = ''
    this.held = ''
    let cwd = null
    let pipe = null
    if (this.trackCwd && rest.startsWith(CWD_MARK)) {
      const nl = rest.indexOf('\n')
      cwd = (nl === -1 ? rest.slice(CWD_MARK.length) : rest.slice(CWD_MARK.length, nl)).trim() || null
      rest = nl === -1 ? '' : rest.slice(nl + 1)
      if (rest.startsWith(PIPE_MARK)) {
        const end = rest.indexOf('\n')
        pipe = parsePipeStatus(end === -1 ? rest.slice(PIPE_MARK.length) : rest.slice(PIPE_MARK.length, end))
        rest = end === -1 ? '' : rest.slice(end + 1)
      }
    }
    return { rest, cwd, pipe }
  }
}

// Accumulateur borné : garde le début, une fenêtre glissante de la fin et le total.
class OutputCollector {
  constructor({ head = OUTPUT_HEAD, window = FULL_OUTPUT_KEEP } = {}) {
    this.headMax = head
    this.windowMax = window
    this.head = ''
    this.tail = ''
    this.total = 0
  }

  push(text) {
    if (!text) return
    this.total += text.length
    let rest = text
    if (this.head.length < this.headMax) {
      const take = this.headMax - this.head.length
      this.head += rest.slice(0, take)
      rest = rest.slice(take)
    }
    if (!rest) return
    this.tail += rest
    if (this.tail.length > this.windowMax * 1.5) this.tail = this.tail.slice(-this.windowMax)
  }

  /**
   * Texte final mis en forme par `polish` : COMPLET tant qu'il tient dans la fenêtre (la
   * troncature pour le modèle — avec sauvegarde, output.js — et pour l'UI se fait ensuite) ;
   * au-delà, début + fin de la fenêtre.
   */
  finish(polish = (t) => t) {
    if (this.head.length + this.tail.length === this.total) return polish(this.head + this.tail)
    const head = polish(this.head)
    const tail = polish(this.tail).slice(-FULL_OUTPUT_KEEP)
    return `${head}\n\n[... ${Math.max(0, this.total - head.length - tail.length)} characters truncated ...]\n\n${tail}`
  }
}

// Mise en forme finale : lignes vides de tête et blancs de fin retirés. La sortie
// formatée de PowerShell (tableaux) est de plus débarrassée des espaces de fin de
// ligne et de ses lignes vides en série.
function polisher(shell) {
  return (text) => {
    let t = text
    if (shell === 'powershell') t = t.split('\n').map((line) => line.trimEnd()).join('\n').replace(/\n{3,}/g, '\n\n')
    return t.replace(/^\n+/, '').trimEnd()
  }
}

// ---------------------------------------------------------------------------
// Lancement des processus

// Variables du serveur HectorLLM qui ne doivent pas fuir dans les commandes (un
// `npm run dev` hériterait sinon du port du serveur ou de son dossier de données).
const PRIVATE_ENV = /^(PORT|HECTOR_PORT|HECTOR_DEV|HECTOR_DATA_DIR|HECTOR_CLIENT_EXE|ELECTRON_RUN_AS_NODE|ELECTRON_NO_ATTACH_CONSOLE|__HECTOR_\w*)$/i

function shellEnv(extra) {
  const env = {}
  for (const [key, value] of Object.entries(process.env)) if (!PRIVATE_ENV.test(key)) env[key] = value
  Object.assign(env, {
    HECTOR_CODE: '1',
    // Aucun éditeur ni pager ne doit attendre une saisie : stdin est fermé.
    GIT_EDITOR: 'true',
    EDITOR: 'true',
    VISUAL: 'true',
    GIT_PAGER: 'cat',
    PAGER: 'cat',
    GIT_TERMINAL_PROMPT: '0',
    NO_COLOR: '1',
    FORCE_COLOR: '0',
    TERM: 'dumb',
    // Python écrit sinon dans la page de code ANSI quand sa sortie est redirigée.
    PYTHONIOENCODING: 'utf-8',
    // wsl.exe écrit sinon en UTF-16 quand sa sortie est redirigée (voir OutputDecoder).
    WSL_UTF8: '1',
  })
  if (extra && typeof extra === 'object') Object.assign(env, extra)
  return env
}

const BASH_RUN = 'if [ -n "$__HECTOR_SCRIPT_FILE" ]; then __hector_f=$__HECTOR_SCRIPT_FILE; unset __HECTOR_SCRIPT __HECTOR_SCRIPT_FILE; . "$__hector_f"; '
  + 'else __hector_s=$__HECTOR_SCRIPT; unset __HECTOR_SCRIPT __HECTOR_SCRIPT_FILE; eval "$__hector_s"; fi'

// Amorçage bash (aucun antislash : il passe par la ligne de commande). Sous
// Windows il annonce d'abord son identifiant MSYS, qui est aussi celui de son
// groupe de processus : c'est ce qui permet de tuer les tâches `&` orphelines.
function bashBootstrap(trackCwd) {
  const pid = isWin ? `echo "${PID_MARK}$$"; ` : ''
  // Avec le suivi du dossier, la commande se termine par PIPE_CAPTURE : son code de
  // sortie est alors __hector_st[0] (celui de la commande elle-même, pas de la capture).
  const cwd = trackCwd
    ? `; __hector_ec=$?; [ -n "\${__hector_st+x}" ] && __hector_ec=\${__hector_st[0]}; echo; echo "${CWD_MARK}$(pwd -W 2>/dev/null || pwd)"; echo "${PIPE_MARK}\${__hector_st[*]}"; exit $__hector_ec`
    : ''
  return pid + BASH_RUN + cwd
}

/** Codes relevés par PIPE_CAPTURE : [code de la commande, code de chaque étape du tube]. */
function parsePipeStatus(raw) {
  const codes = String(raw || '').trim().split(/\s+/).filter(Boolean).map(Number)
  return codes.length >= 2 && codes.every(Number.isInteger) ? codes : null
}

/**
 * Échec masqué par un tube : la commande sort avec 0 (code de la dernière étape) mais une
 * étape précédente a échoué (hors SIGPIPE, normal quand `head` ferme le tube). Renvoie
 * { index, count, code } (index à partir de 0), ou null.
 */
// --- Indices vers le bon outil -----------------------------------------------------------------
// Un petit modèle suit mieux un indice dans le résultat d'un outil qu'une consigne du prompt.

// Page qui n'existe qu'avec JavaScript (ou une vérification que seul un vrai navigateur passe).
const JS_ONLY_PAGE = /Client Challenge|Just a moment\.\.\.|Checking your browser|Enable JavaScript and cookies|(?:need to|please) enable JavaScript|enable JavaScript to (?:run|view|continue)|cf-chl-|challenge-platform|_Incapsula_|px-captcha|Attention Required! \| Cloudflare/i
const FETCH_COMMAND = /\b(?:curl|wget|Invoke-WebRequest|Invoke-RestMethod|iwr|irm)\b/i
// Source HTML d'une page (essais Qwen4, n° 26 : le modèle lisait la source pour « voir » une page).
const HTML_OUTPUT = /<!doctype html|<html[\s>]|<head[\s>]|<body[\s>]/i

/**
 * Note pour une page récupérée en ligne de commande : sa source ne montre pas ce que
 * l'utilisateur voit (choix de l'utilisateur du 16 déc. 2026 : l'orientation va dans le
 * résultat de l'outil, pas dans le prompt).
 */
function renderNote(url, tab) {
  const source = 'This is the page\'s HTML source as the server sends it: it does not show what the user sees (the layout and styles applied, images, what scripts draw or change, e.g. in a canvas).'
  // Page déjà ouverte dans un onglet de la session (n° 33) : on montre cet onglet.
  if (tab) {
    const title = tab.title ? ` ("${String(tab.title).slice(0, 80).replace(/"/g, "'")}")` : ''
    return `${source} This page is already open in the built-in browser, tab ${tab.tabId}${title}. Next: to see it as the user sees it, take a screenshot of that tab with BrowserAction {"action": "screenshot", "tabId": "${tab.tabId}"}; to read what its scripts put in the page, use BrowserReadPage or BrowserJavascript on that tab.`
  }
  return `${source} Next: to see the page as the user sees it, open it in the built-in browser with BrowserNavigate {"url": "${url}"}, then take a screenshot with BrowserAction {"action": "screenshot"}.`
}

/** Adresse ramenée à une forme comparable (hôte local unifié, sans fragment ni « / » final). */
function sameUrlKey(raw) {
  try {
    const u = new URL(raw)
    const host = /^(localhost|127\.0\.0\.1|\[::1\])$/i.test(u.hostname) ? 'localhost' : u.hostname.toLowerCase()
    return `${u.protocol}//${host}:${u.port || (u.protocol === 'https:' ? '443' : '80')}${u.pathname.replace(/\/+$/, '') || '/'}${u.search}`
  } catch {
    return null
  }
}

/** Onglet du navigateur intégré de cette session qui montre déjà `url` (null : aucun). */
function openTabFor(url, ctx) {
  const key = sameUrlKey(url)
  if (!key) return null
  try {
    const st = require('../browser').status({ sessionId: ctx?.sessionId })
    const tabs = (st?.tabs || []).filter((t) => sameUrlKey(t.url) === key)
    return tabs.find((t) => t.active) || tabs[0] || null
  } catch {
    return null
  }
}
// Commande qui examine ou produit un PDF autrement qu'en le lisant.
const PDF_BYTES_COMMAND = /\b(?:python3?|py|node|grep|strings|xxd|od|hexdump|head|tail|cat|wc|file|curl|wget|Get-Content|Format-Hex)\b/i
const hintsGiven = new Map()

/** Vrai la première fois que `key` est vu dans cette session (indice donné une seule fois). */
function firstTime(ctx, key) {
  const id = ctx?.sessionId || 'default'
  let seen = hintsGiven.get(id)
  if (!seen) {
    if (hintsGiven.size > 200) hintsGiven.clear()
    seen = new Set()
    hintsGiven.set(id, seen)
  }
  if (seen.has(key)) return false
  seen.add(key)
  return true
}

/** Indices ajoutés au résultat d'une commande : navigateur intégré, lecture des PDF. */
function toolHints(command, output, ctx) {
  const notes = []
  const has = (name) => !!ctx?.toolset?.byName?.[name]
  if (has('BrowserNavigate') && FETCH_COMMAND.test(command) && JS_ONLY_PAGE.test(output)) {
    const url = (/https?:\/\/[^\s"'<>`]+/.exec(command) || [])[0]
    if (url && firstTime(ctx, `browser:${url}`)) {
      notes.push(`This page needs a real browser (JavaScript, or a check that only a browser passes): a command-line download only gets this placeholder. Next: open it in the built-in browser with BrowserNavigate {"url": "${url}"}, then read it with BrowserPageText or BrowserReadPage; if it shows a check or a sign-in, ask the user to complete it in the browser pane.`)
    }
  } else if (has('BrowserNavigate') && FETCH_COMMAND.test(command) && HTML_OUTPUT.test(output)) {
    const url = (/https?:\/\/[^\s"'<>`]+/.exec(command) || [])[0]
    if (url && firstTime(ctx, `render:${url}`)) notes.push(renderNote(url, openTabFor(url, ctx)))
  }
  if (has('Read') && /\.pdf\b/i.test(command) && PDF_BYTES_COMMAND.test(command) && firstTime(ctx, 'pdf')) {
    notes.push('To see what a PDF contains, read it with Read (file_path, pages: "1-5"): each page comes as its text and its image. Its bytes, its size or its structure do not show what is on the pages.')
  }
  return notes.length ? `\n\n${notes.join('\n')}` : ''
}

function hiddenPipeFailure(pipe) {
  if (!Array.isArray(pipe) || pipe.length < 3 || pipe[0] !== 0) return null
  const stages = pipe.slice(1)
  for (let i = 0; i < stages.length - 1; i++) {
    if (stages[i] !== 0 && stages[i] !== SIGPIPE_EXIT) return { index: i, count: stages.length, code: stages[i] }
  }
  return null
}

const PS_BOOTSTRAP = '$__hector_boot = $env:__HECTOR_PS; Remove-Item Env:__HECTOR_PS; . ([ScriptBlock]::Create($__hector_boot))'

// Littéral PowerShell : les apostrophes typographiques délimitent aussi les chaînes.
function psQuote(value) {
  return `'${String(value).replace(/['‘’‚‛]/g, '$&$&')}'`
}

// Script PowerShell complet : sortie UTF-8, commande compilée À L'EXÉCUTION (une
// erreur de syntaxe est donc rapportée proprement, en UTF-8), sortie formatée
// vidée avant la sentinelle (Out-Default), erreurs terminales rattrapées.
function psWrapper(cwd, trackCwd) {
  return [
    '$__hector_u8 = New-Object System.Text.UTF8Encoding $false',
    'try { [Console]::OutputEncoding = $__hector_u8 } catch { }',
    '$OutputEncoding = $__hector_u8',
    "$ProgressPreference = 'SilentlyContinue'",
    "if ($PSStyle) { $PSStyle.OutputRendering = 'PlainText' }",
    `Set-Location -LiteralPath ${psQuote(cwd)}`,
    'if ($env:__HECTOR_PS_FILE) { $__hector_code = [IO.File]::ReadAllText($env:__HECTOR_PS_FILE) } else { $__hector_code = $env:__HECTOR_PS_CODE }',
    'Remove-Item Env:__HECTOR_PS_CODE, Env:__HECTOR_PS_FILE -ErrorAction SilentlyContinue',
    '$__hector_ok = $true',
    'try {',
    '  . { . ([ScriptBlock]::Create($__hector_code)) } | Out-Default',
    '} catch {',
    '  $__hector_ok = $false',
    '  [Console]::Error.WriteLine(($_ | Out-String).TrimEnd())',
    '}',
    '$__hector_ec = if ($__hector_ok) { 0 } elseif ($LASTEXITCODE -is [int] -and $LASTEXITCODE -ne 0) { $LASTEXITCODE } else { 1 }',
    trackCwd ? `[Console]::Out.Write("\`n${CWD_MARK}" + (Get-Location).ProviderPath + "\`n")` : '',
    'exit $__hector_ec',
  ].join('\n')
}

function writeTempScript(ext, content) {
  const file = path.join(os.tmpdir(), `hector-code-${process.pid}-${crypto.randomBytes(6).toString('hex')}${ext}`)
  fs.writeFileSync(file, content, { encoding: 'utf8', mode: 0o600 })
  return file
}

// Processus vivants (premier plan et arrière-plan), tués à l'arrêt du serveur.
const liveChildren = new Set()

function spawnShell({ command, shell = 'bash', executable, cwd, env, trackCwd = false, input = false }) {
  if (shell !== 'bash' && shell !== 'powershell') throw new Error(`Unknown shell "${shell}". Use "bash" or "powershell".`)
  const exe = executable || detectShells()[shell]
  if (!exe) {
    throw new Error(shell === 'bash'
      ? 'Bash is not available on this machine (on Windows, install Git for Windows to get Git Bash). Use the PowerShell tool instead.'
      : 'PowerShell is not available on this machine. Use the Bash tool instead.')
  }
  const dir = cwd || process.cwd()
  if (!isDirectory(dir)) throw new Error(`The working directory does not exist: ${dir}`)
  const childEnv = shellEnv(env)
  let tempFile = null
  let args
  if (shell === 'powershell') {
    // `$?` doit être lu juste après la dernière instruction de la commande.
    const code = `${command}\n$__hector_ok = $?`
    if (code.length > INLINE_SCRIPT_MAX) childEnv.__HECTOR_PS_FILE = tempFile = writeTempScript('.ps1', code)
    else childEnv.__HECTOR_PS_CODE = code
    childEnv.__HECTOR_PS = psWrapper(dir, trackCwd)
    args = ['-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', PS_BOOTSTRAP]
  } else {
    // Codes de sortie du tube relevés juste après la commande (suivi du dossier seulement :
    // l'amorçage rétablit alors le code de la commande elle-même).
    const script = trackCwd ? command + PIPE_CAPTURE : command
    if (script.length > INLINE_SCRIPT_MAX) {
      tempFile = writeTempScript('.sh', script)
      childEnv.__HECTOR_SCRIPT_FILE = isWin ? toPosix(tempFile) : tempFile
    } else {
      childEnv.__HECTOR_SCRIPT = script
    }
    args = ['-c', bashBootstrap(trackCwd)]
  }
  let child
  try {
    child = spawn(exe, args, {
      cwd: dir,
      env: childEnv,
      stdio: [input ? 'pipe' : 'ignore', 'pipe', 'pipe'],
      windowsHide: true,
      detached: !isWin,
    })
  } catch (err) {
    if (tempFile) fs.rm(tempFile, { force: true }, () => {})
    throw new Error(`Failed to start ${shell} (${exe}): ${err.message}`)
  }
  child.hectorShell = shell
  child.hectorExe = exe
  liveChildren.add(child)
  const release = () => {
    liveChildren.delete(child)
    if (tempFile) { fs.rm(tempFile, { force: true }, () => {}); tempFile = null }
  }
  child.once('exit', release)
  child.once('error', release)
  ensureExitHook()
  return child
}

// ---------------------------------------------------------------------------
// Arrêt d'un arbre de processus

function taskkillPath() {
  return path.join(process.env.SystemRoot || process.env.windir || 'C:\\Windows', 'System32', 'taskkill.exe')
}

// kill.exe de MSYS, à côté du bash utilisé (<Git>\usr\bin\kill.exe).
function msysKillPath(bashExe) {
  if (!bashExe) return null
  const dir = path.dirname(bashExe)
  return [path.join(dir, '..', 'usr', 'bin', 'kill.exe'), path.join(dir, 'kill.exe')].map((p) => path.normalize(p)).find(isFile) || null
}

function isRunning(child) {
  return Boolean(child && child.pid) && child.exitCode === null && child.signalCode === null
}

function msysKillArgs(child) {
  const kill = child.hectorShell === 'bash' && child.hectorMsysPid ? msysKillPath(child.hectorExe) : null
  return kill ? [kill, ['-9', '--', `-${child.hectorMsysPid}`]] : null
}

/**
 * Tue un processus et toute sa descendance : `taskkill /T /F` sous Windows (plus le
 * groupe MSYS pour les tâches de fond de Git Bash), le groupe de processus ailleurs.
 * @returns {Promise<boolean>} vrai si le processus tournait encore
 */
function killTree(child) {
  if (!child || !child.pid) return Promise.resolve(false)
  const running = isRunning(child)
  if (!isWin) {
    try { process.kill(-child.pid, 'SIGKILL') } catch {
      if (running) { try { child.kill('SIGKILL') } catch { /* déjà terminé */ } }
    }
    return Promise.resolve(running)
  }
  const msys = msysKillArgs(child)
  const killGroup = (done) => {
    if (!msys) return done()
    execFile(msys[0], msys[1], { windowsHide: true, timeout: 5000 }, () => done())
  }
  // Racine déjà terminée : son PID a pu être réattribué, seul le groupe MSYS est sûr.
  if (!running) return new Promise((resolve) => killGroup(() => resolve(false)))
  return new Promise((resolve) => {
    execFile(taskkillPath(), ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, timeout: 10000 }, (err) => {
      if (err && isRunning(child)) { try { child.kill() } catch { /* déjà terminé */ } }
      killGroup(() => resolve(true))
    })
  })
}

function killTreeSync(child) {
  if (!child || !child.pid) return
  if (!isWin) {
    try { process.kill(-child.pid, 'SIGKILL') } catch { /* déjà terminé */ }
    return
  }
  if (isRunning(child)) {
    try { spawnSync(taskkillPath(), ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, timeout: 5000, stdio: 'ignore' }) } catch { /* ignoré */ }
  }
  const msys = msysKillArgs(child)
  if (msys) {
    try { spawnSync(msys[0], msys[1], { windowsHide: true, timeout: 5000, stdio: 'ignore' }) } catch { /* ignoré */ }
  }
}

let exitHookInstalled = false
function ensureExitHook() {
  if (exitHookInstalled) return
  exitHookInstalled = true
  process.on('exit', () => {
    for (const child of liveChildren) killTreeSync(child)
    liveChildren.clear()
  })
}

// ---------------------------------------------------------------------------
// Exécution au premier plan

// Chemin absolu imprimé par la sentinelle (C:/x de `pwd -W`, /c/x, C:\x, /x), ou
// null si le shell n'est pas dans un dossier du système de fichiers.
function parseCwd(raw, base) {
  if (!raw) return null
  const looksAbsolute = isWin ? /^([a-zA-Z]:[\\/]?|\\\\|\/\/|\/[a-zA-Z](\/|$))/.test(raw) : raw.startsWith('/')
  if (!looksAbsolute) return null
  try { return normalizeInputPath(raw, { cwd: base }) } catch { return null }
}

/**
 * Exécute une commande jusqu'à sa fin (ou son délai, ou l'annulation).
 * stdout et stderr sont fusionnés dans l'ordre d'arrivée, nettoyés (ANSI, CR) et
 * bornés à 30 000 caractères (début et fin conservés) ; `stdout`/`stderr` séparés
 * sont fournis en plus (hooks). La sentinelle de dossier est retirée.
 * @param {object} opts
 * @param {string} opts.command
 * @param {'bash'|'powershell'} [opts.shell]
 * @param {string} [opts.executable]  chemin du shell (défaut : detectShells())
 * @param {string} [opts.cwd]
 * @param {number} [opts.timeoutMs]   défaut 120 000
 * @param {AbortSignal} [opts.signal]
 * @param {(chunk: string) => void} [opts.onOutput]   sortie nettoyée, en direct
 * @param {object} [opts.env]          variables ajoutées à l'environnement de base
 * @param {string} [opts.input]        texte écrit sur stdin (sinon stdin est fermé)
 * @param {boolean} [opts.trackCwd]    sentinelle de dossier (défaut true)
 * @returns {Promise<{ output: string, stdout: string, stderr: string, exitCode: number|null, signal: string|null, timedOut: boolean, interrupted: boolean, newCwd: string|null, pipeStatus: number[]|null }>}
 *   pipeStatus (bash avec suivi du dossier) : [code de la commande, code de chaque étape de son dernier tube].
 */
function runCommand({ command, shell = 'bash', executable, cwd, timeoutMs, signal, onOutput, env, input, trackCwd = true } = {}) {
  if (typeof command !== 'string') return Promise.reject(new Error('The command must be a string.'))
  const dir = cwd || process.cwd()
  const limit = Number(timeoutMs) > 0 ? Number(timeoutMs) : DEFAULT_TIMEOUT_MS
  if (signal?.aborted) {
    return Promise.resolve({ output: '', stdout: '', stderr: '', exitCode: null, signal: null, timedOut: false, interrupted: true, newCwd: null })
  }
  let child
  try {
    child = spawnShell({ command, shell, executable, cwd: dir, env, trackCwd, input: input != null })
  } catch (err) {
    return Promise.reject(err)
  }
  return new Promise((resolve, reject) => {
    const merged = new OutputCollector()
    const outOnly = new OutputCollector()
    const errOnly = new OutputCollector()
    const filter = new StdoutFilter({ pid: isWin && shell === 'bash', cwd: trackCwd })
    const cleanOut = new StreamCleaner()
    const cleanErr = new StreamCleaner()
    const decodeOut = new OutputDecoder()
    const decodeErr = new OutputDecoder()
    let timedOut = false
    let interrupted = false
    let killed = false
    let settled = false
    let exitCode = null
    let exitSignal = null
    let graceTimer = null
    let killTimer = null

    const emit = (text, own) => {
      if (!text) return
      merged.push(text)
      own.push(text)
      if (onOutput) { try { onOutput(text) } catch { /* l'affichage en direct ne doit pas casser la commande */ } }
    }
    const onStdout = (data) => {
      const text = filter.push(decodeOut.push(data))
      if (filter.pid && !child.hectorMsysPid) child.hectorMsysPid = filter.pid
      emit(cleanOut.push(text), outOnly)
    }
    child.stdout.on('data', onStdout)
    child.stderr.on('data', (data) => emit(cleanErr.push(decodeErr.push(data)), errOnly))
    if (input != null) {
      child.stdin.on('error', () => { /* le processus peut ignorer stdin */ })
      child.stdin.end(String(input))
    }

    const kill = () => {
      if (killed) return
      killed = true
      killTree(child)
      killTimer = setTimeout(finalize, KILL_GRACE_MS)
    }
    const timer = setTimeout(() => {
      // Processus déjà terminé (seuls ses tuyaux sont attendus) : pas de dépassement.
      if (child.exitCode !== null || child.signalCode !== null) return
      timedOut = true
      kill()
    }, limit)
    const onAbort = () => { interrupted = true; kill() }
    signal?.addEventListener('abort', onAbort, { once: true })

    child.on('error', (err) => {
      if (settled || child.pid) return
      settled = true
      clearTimeout(timer)
      signal?.removeEventListener('abort', onAbort)
      reject(new Error(`Failed to start ${shell} (${child.hectorExe}): ${err.message}`))
    })
    child.on('exit', (code, sig) => {
      exitCode = code
      exitSignal = sig
      graceTimer = setTimeout(finalize, EXIT_GRACE_MS)
    })
    child.on('close', finalize)

    function finalize() {
      if (settled) return
      settled = true
      clearTimeout(timer)
      clearTimeout(graceTimer)
      clearTimeout(killTimer)
      signal?.removeEventListener('abort', onAbort)
      child.stdout.removeAllListeners('data')
      child.stderr.removeAllListeners('data')
      child.stdout.destroy()
      child.stderr.destroy()
      const outTail = decodeOut.end()
      if (outTail) emit(cleanOut.push(filter.push(outTail)), outOnly)
      emit(cleanErr.push(decodeErr.end()), errOnly)
      const { rest, cwd: rawCwd, pipe } = filter.finish()
      emit(cleanOut.push(rest), outOnly)
      emit(cleanOut.flush(), outOnly)
      emit(cleanErr.flush(), errOnly)
      const polish = polisher(shell)
      resolve({
        output: merged.finish(polish),
        stdout: outOnly.finish(polish),
        stderr: errOnly.finish(polish),
        exitCode: killed ? null : exitCode,
        signal: killed ? null : exitSignal,
        timedOut,
        interrupted,
        newCwd: killed ? null : parseCwd(rawCwd, dir),
        pipeStatus: killed ? null : pipe,
      })
    }
  })
}

// ---------------------------------------------------------------------------
// Shells d'arrière-plan

class ShellManager {
  constructor(sessionId = null) {
    this.sessionId = sessionId
    this.shells = new Map()
    this.seq = 0
  }

  /**
   * Lance une commande en arrière-plan ; renvoie son identifiant (« shell_1 »… ou `id`).
   * `onOutput(text)` reçoit la sortie nettoyée au fil de l'eau ; `onExit(rec)` est appelé une
   * fois le processus terminé (rec.status : 'completed' ou 'killed', rec.exitCode).
   */
  start({ command, shell = 'bash', executable, cwd, env, id: wantedId = null, onOutput = null, onExit = null } = {}) {
    if (typeof command !== 'string' || !command.trim()) throw new Error('The command is empty.')
    const child = spawnShell({ command, shell, executable, cwd, env, trackCwd: false })
    let id = typeof wantedId === 'string' && wantedId && !this.shells.has(wantedId) ? wantedId : `shell_${++this.seq}`
    while (!wantedId && this.shells.has(id)) id = `shell_${++this.seq}`
    const rec = {
      id, command, shell, cwd: cwd || process.cwd(), child,
      status: 'running', exitCode: null, startedAt: Date.now(), finishedAt: null,
      unread: '', dropped: 0, waiters: new Set(), done: false,
    }
    let exitResolve
    rec.exited = new Promise((resolve) => { exitResolve = resolve })
    const filter = new StdoutFilter({ pid: isWin && shell === 'bash' })
    const cleanOut = new StreamCleaner()
    const cleanErr = new StreamCleaner()
    const decodeOut = new OutputDecoder()
    const decodeErr = new OutputDecoder()
    const push = (text) => {
      if (!text) return
      if (onOutput) {
        try { onOutput(text) } catch { /* abonné défaillant */ }
      }
      rec.unread += text
      if (rec.unread.length > BACKGROUND_BUFFER_MAX) {
        const drop = rec.unread.length - BACKGROUND_BUFFER_MAX
        rec.unread = rec.unread.slice(drop)
        rec.dropped += drop
      }
      this.#notify(rec)
    }
    child.stdout.on('data', (data) => {
      const text = filter.push(decodeOut.push(data))
      if (filter.pid && !child.hectorMsysPid) child.hectorMsysPid = filter.pid
      push(cleanOut.push(text))
    })
    child.stderr.on('data', (data) => push(cleanErr.push(decodeErr.push(data))))
    let graceTimer = null
    const finish = () => {
      if (rec.done) return
      rec.done = true
      clearTimeout(graceTimer)
      child.stdout.removeAllListeners('data')
      child.stderr.removeAllListeners('data')
      child.stdout.destroy()
      child.stderr.destroy()
      const outTail = decodeOut.end()
      if (outTail) push(cleanOut.push(filter.push(outTail)))
      push(cleanErr.push(decodeErr.end()))
      push(cleanOut.push(filter.finish().rest))
      push(cleanOut.flush())
      push(cleanErr.flush())
      if (rec.status === 'running') rec.status = 'completed'
      rec.finishedAt = Date.now()
      this.#notify(rec)
      exitResolve()
      if (onExit) {
        try { onExit({ id: rec.id, status: rec.status, exitCode: rec.exitCode, command: rec.command }) } catch { /* abonné défaillant */ }
      }
    }
    child.on('error', (err) => {
      push(`Failed to start ${shell}: ${err.message}\n`)
      finish()
    })
    child.on('exit', (code) => {
      if (rec.status === 'running') rec.exitCode = code
      graceTimer = setTimeout(finish, EXIT_GRACE_MS)
    })
    child.on('close', finish)
    this.shells.set(id, rec)
    this.#prune()
    return id
  }

  has(id) {
    return this.shells.has(id)
  }

  /** Nouvelle sortie depuis la dernière lecture (filtrée ligne à ligne) ; null si l'id est inconnu. */
  read(id, { filter } = {}) {
    const rec = this.shells.get(id)
    if (!rec) return null
    let output = rec.unread
    rec.unread = ''
    if (rec.dropped) {
      output = `[... ${rec.dropped} earlier characters were dropped because they were not read in time ...]\n${output}`
      rec.dropped = 0
    }
    if (filter) {
      const re = filter instanceof RegExp ? new RegExp(filter.source, filter.flags.replace(/[gy]/g, '')) : new RegExp(String(filter))
      // Ligne encore incomplète d'un shell actif : gardée pour la prochaine lecture.
      const lastNl = output.lastIndexOf('\n')
      if (rec.status === 'running' && lastNl !== output.length - 1) {
        rec.unread = output.slice(lastNl + 1)
        output = output.slice(0, lastNl + 1)
      }
      output = output.split('\n').filter((line) => line && re.test(line)).join('\n')
    }
    return { status: rec.status, exitCode: rec.exitCode, output }
  }

  /** Attend (au plus `ms`) de la nouvelle sortie ou la fin du shell. */
  wait(id, ms = BACKGROUND_WAIT_MS, signal) {
    const rec = this.shells.get(id)
    if (!rec || rec.unread || rec.done || rec.status !== 'running' || signal?.aborted) return Promise.resolve()
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer)
        rec.waiters.delete(done)
        signal?.removeEventListener('abort', done)
        resolve()
      }
      const timer = setTimeout(done, ms)
      rec.waiters.add(done)
      signal?.addEventListener('abort', done, { once: true })
    })
  }

  /** Attend (au plus `ms`) la fin effective du processus. */
  waitForExit(id, ms = KILL_GRACE_MS) {
    const rec = this.shells.get(id)
    if (!rec || rec.done) return Promise.resolve()
    return new Promise((resolve) => {
      const timer = setTimeout(resolve, ms)
      rec.exited.then(() => { clearTimeout(timer); resolve() })
    })
  }

  /** Tue un shell en cours (et sa descendance) ; faux s'il est inconnu ou déjà fini. */
  kill(id) {
    const rec = this.shells.get(id)
    if (!rec || rec.status !== 'running') return false
    rec.status = 'killed'
    rec.exitCode = null
    killTree(rec.child)
    this.#notify(rec)
    return true
  }

  list() {
    return [...this.shells.values()].map((rec) => ({
      id: rec.id, command: rec.command, shell: rec.shell, cwd: rec.cwd,
      status: rec.status, exitCode: rec.exitCode, startedAt: rec.startedAt, finishedAt: rec.finishedAt,
    }))
  }

  killAll() {
    for (const rec of this.shells.values()) if (rec.status === 'running') this.kill(rec.id)
  }

  #notify(rec) {
    for (const waiter of [...rec.waiters]) waiter()
  }

  // Oublie les plus anciens shells terminés au-delà d'un plafond.
  #prune() {
    const finished = [...this.shells.values()].filter((rec) => rec.status !== 'running')
    for (const rec of finished.slice(0, Math.max(0, finished.length - MAX_FINISHED_SHELLS))) this.shells.delete(rec.id)
  }
}

const managers = new Map()

/** ShellManager de la session (créé à la demande). */
function getShellManager(sessionId) {
  const key = sessionId || 'default'
  let manager = managers.get(key)
  if (!manager) {
    manager = new ShellManager(sessionId || null)
    managers.set(key, manager)
  }
  return manager
}

/** Tue les shells de la session et oublie son gestionnaire. */
function disposeShellManager(sessionId) {
  const key = sessionId || 'default'
  const manager = managers.get(key)
  if (!manager) return
  manager.killAll()
  managers.delete(key)
}

// ---------------------------------------------------------------------------
// Outils

// Texte du paramètre `description` des outils Bash et PowerShell de Claude Code, tel qu'Anthropic
// l'écrit (décision de l'utilisateur du 18 déc. 2026).
const COMMAND_DESCRIPTION_HINT = 'Clear, concise description of what this command does in active voice. Never use words like "complex" or "risk" in the description - just describe what it does.\n\n'
  + 'Say what the command does in plain words: do not echo the command\'s text, its flags, or file paths - the user reads this description, often without seeing the command.\n\n'
  + 'For simple commands (git, npm, standard CLI tools), keep it brief (5-10 words):\n'
  + '- ls → "List files in current directory"\n'
  + '- git status → "Show working tree status"\n'
  + '- npm install → "Install package dependencies"\n\n'
  + 'For commands that are harder to parse at a glance (piped commands, obscure flags, etc.), add enough context to clarify what it does:\n'
  + '- find . -name "*.tmp" -exec rm {} \\; → "Find and delete all .tmp files recursively"\n'
  + '- git reset --hard origin/main → "Discard all local changes and match remote main"\n'
  + '- curl -s url | jq \'.data[]\' → "Fetch JSON from URL and extract data array elements"'

// Consignes de Claude Code sur les attentes inutiles, communes à Bash et PowerShell (petit modèle).
const SLEEP_NOTES = `  - Avoid unnecessary sleep commands:
    - Do not sleep between commands that can run immediately — just run them.
    - If your command is long running and you would like to be notified when it finishes — simply run your command using \`run_in_background\`. There is no need to sleep in this case.
    - Do not retry failing commands in a sleep loop — diagnose the root cause or consider an alternative approach.
    - If waiting for a background task you started with \`run_in_background\`, you will be notified when it completes — do not poll.
    - If you must poll an external process, use a check command rather than sleeping first.
    - If you must sleep, keep the duration short to avoid blocking the user.`

function commandSchema(shellName) {
  return {
    type: 'object',
    properties: {
      command: { type: 'string', description: `The ${shellName} command to execute` },
      timeout: { type: 'number', description: 'Optional timeout in milliseconds (max 600000)' },
      description: { type: 'string', description: COMMAND_DESCRIPTION_HINT },
      run_in_background: { type: 'boolean', description: 'Set to true to run this command in the background. You are notified when it finishes; use TaskOutput to read its output meanwhile and TaskStop to stop it.' },
    },
    required: ['command'],
    additionalProperties: false,
  }
}

const BASH_DESCRIPTION = `Executes a bash command and returns its output (stdout and stderr merged, in arrival order).

On Windows this is Git Bash: use POSIX syntax and forward slashes (C:/Users/me/project or /c/Users/me/project) and /dev/null instead of NUL. Windows programs (git, node, npm, npx, python, .exe and .cmd tools) can be called directly. Git Bash converts /tmp/... and /c/... paths for Windows programs such as node and python only in their arguments and environment variables, not inside a script, a heredoc or inline code (node -e "...", python -c "..."): there /tmp/x means C:\\tmp\\x, which is not Git Bash's /tmp. Inside code, use a relative path or a drive path such as C:/...

Each call starts a fresh bash process. The working directory persists between calls (a \`cd\` carries over to the next call, but leaving the working directories resets it to the project root). Environment variables, shell variables, functions, aliases and activated virtualenvs do NOT persist: set them up again in the same command.

IMPORTANT: This tool is for terminal operations like git, npm, builds, tests and running programs, and for listing directories and finding files. DO NOT use it to read, write, edit or search the contents of files: use the dedicated tools instead.
  - Read files: Read (NOT cat/head/tail)
  - Edit files: Edit (NOT sed/awk)
  - Write files: Write (NOT echo > or cat <<EOF)
  - Search file contents: Grep (NOT grep or rg)
  - Talk to the user: write it in your reply (NOT echo/printf)
List directories and find files by name with your own command (ls -la <dir>, find <dir> -name "*.ts" -not -path "*/node_modules/*"). Keep the output small: target a directory, exclude node_modules and .git, and avoid ls -R on a whole project.

Before executing the command:
1. Directory verification: if the command creates new directories or files, first check with ls that the parent directory exists and is the right location.
2. Quoting: always quote paths that contain spaces with double quotes:
   - cd "C:/Users/me/My Documents" (correct)
   - cd C:/Users/me/My Documents (incorrect: will fail)
   - python "C:/path with spaces/script.py" (correct)

Usage notes:
  - The command argument is required. Give a clear 5-10 word \`description\` of what it does.
  - Optional \`timeout\` in milliseconds (max 600000 = 10 minutes). Default: 120000 (2 minutes) unless configured otherwise. On timeout the command and all its child processes are killed.
  - Very long output is not lost: the full text is saved to a file, and you see its beginning and its end (where errors and the exit code are) plus the file path — use Grep or Read with offset/limit on that file instead of re-running the command.
  - Never pipe a build, test, lint or install command into head, tail or grep: the pipe replaces the command's exit code with the filter's (a failure then looks like a success) and can cut off the error. Use the command's own quiet options instead (-q, --silent, a single test file, a reporter that prints only failures). Filtering is fine for listing commands (git log, ls, find).
  - stdin is closed: nothing can be typed into the command. Use non-interactive flags (-y, --yes, --no-edit, --non-interactive) and never use interactive programs (git rebase -i, git add -i, vim, nano, less, REPLs without a script).
  - Processes that keep running: a web app you need to check in the browser starts with PreviewStart, and any other dev server or watcher with TerminalRun (a terminal tab the user sees), when those tools are available. Long one-shot commands (builds, installs, big test suites), and dev servers or watchers when those tools are missing, use run_in_background: true here. The call returns at once with a task ID; you are notified automatically when the command finishes (do not poll it or sleep). Read its new output with TaskOutput (or Read/Grep its output file) and stop it with TaskStop. Do not add "&" yourself. To react to each new line of output (a log, a watcher), use Monitor instead. To wait on a condition, run an until-loop with run_in_background (until grep -q "Ready" dev.log; do sleep 0.5; done), not a long foreground sleep.
  - Command output is displayed to you, not reliably to the user: say in your reply what matters.
  - Several commands: if they are independent, make several Bash calls in the same response. If they depend on each other, chain them in ONE call with && (e.g. npm install && npm test); use ; only when later commands must run even if earlier ones fail. Do not separate commands with newlines (newlines are fine inside quoted strings).
  - Keep the working directory stable: prefer absolute paths to cd (pytest C:/proj/tests rather than cd C:/proj && pytest tests), unless the user asks you to change directory.
  - A non-zero exit code is reported at the end of the output as "Exit code: N".
${SLEEP_NOTES}

# Committing changes with git

Only create commits when the user explicitly asks you to; if it is unclear, ask first. Git safety protocol:
  - NEVER update the git config.
  - NEVER run destructive or irreversible git commands (push --force, reset --hard, clean -f, checkout -- ., branch -D) unless the user explicitly requests them. NEVER force-push to main/master: warn the user if they ask for it.
  - NEVER skip hooks (--no-verify, --no-gpg-sign...) unless the user explicitly asks for it.
  - Never use git commit --amend unless the user asks for it.
  - Never commit files that likely contain secrets (.env, credentials, private keys); warn the user if they ask you to.
  - GitHub notifies the owner of any \`@name\` written in a PR, issue, or comment. Write a bare \`@name\` only for a real login you mean to notify. Put roles, placeholders, and code (\`@human\`, \`@reviewer\`, \`@types/node\`) in backticks or drop the \`@\`, even when copied from project files.

When asked to commit:
  1. Run in parallel: git status (untracked files), git diff and git diff --staged (the changes), git log --oneline -10 (the repository's message style).
  2. Draft a concise commit message (1-2 sentences) focused on the "why" rather than the "what", in the style of the repository ("add" = new feature, "update" = improvement, "fix" = bug fix...).
  3. Stage the relevant files by name (not git add -A or git add . when unrelated or untracked files are around), then commit with the message passed through a heredoc to keep its formatting (the closing EOF must be alone at the start of its line):
git commit -m "$(cat <<'EOF'
Commit message here.
EOF
)"
     Then run git status to check that the commit succeeded.
  4. If a pre-commit hook fails or changes files, the commit did not happen: fix the problem (or stage the files the hook changed) and run the same commit again — never --amend, which would modify the previous commit.
  - If there is nothing to commit, do not create an empty commit. Never push unless the user asks.

# Creating pull requests

Use the gh CLI for GitHub tasks (issues, pull requests, checks, releases); if it is not installed or not authenticated, tell the user. When asked to create a pull request:
  1. Run in parallel: git status, git diff, whether the branch tracks a remote and is up to date, and git log + git diff <base-branch>...HEAD to see ALL the commits of the branch (not just the latest one).
  2. Draft a title and a summary that cover all these commits.
  3. Create a branch if needed, push it with -u if needed, then create the pull request with a heredoc body:
gh pr create --title "the pr title" --body "$(cat <<'EOF'
## Summary
<1-3 bullet points>

## Test plan
<checklist of how to verify the change>
EOF
)"
  4. Give the pull request URL to the user.`

const POWERSHELL_DESCRIPTION = `Executes a PowerShell command on Windows and returns its output (success output, warnings and errors, in arrival order). It runs PowerShell 7 (pwsh) when it is installed, otherwise Windows PowerShell 5.1: the system prompt says which one, with its pitfalls.

Use it for Windows-specific work: processes, services, registry, environment, network configuration, .NET APIs, tools that expect PowerShell or cmd. When the Bash tool is also available, it is usually simpler for git, npm and other cross-platform commands.

Each call starts a fresh PowerShell process. The current location persists between calls (Set-Location / cd carries over, but leaving the working directories resets it to the project root). Variables, functions, imported modules and $env: changes do NOT persist.

IMPORTANT: do not use it to read, write, edit or search the contents of files: use the dedicated tools instead: Read (NOT Get-Content/cat), Edit (NOT -replace with Set-Content), Write (NOT Set-Content/Out-File), Grep (NOT Select-String). List directories and find files by name here, with your own command (Get-ChildItem <dir>, Get-ChildItem <dir> -Recurse -Filter *.ts | Where-Object FullName -notmatch 'node_modules'). Keep the output small: target a directory and exclude node_modules and .git.

PowerShell notes:
  - Windows PowerShell 5.1 only: no && and || (parser error: use A; if ($?) { B }, or A; B to chain unconditionally), and no ?:, ?? or ?. operators; ConvertFrom-Json returns a PSCustomObject, not a hashtable (-AsHashtable is not available).
  - Environment variables: $env:NAME to read, $env:NAME = 'value' to set (not %NAME%, not export NAME=).
  - Bash commands do not exist: Get-ChildItem -Force (ls -la), Remove-Item -Recurse -Force (rm -rf), Select-String (grep), Get-ChildItem -Recurse -Filter *.js (find), New-Item -ItemType File (touch — NEVER use New-Item -Force on a file: it truncates existing content), New-Item -ItemType Directory -Force (mkdir -p), (Get-Command x).Source (which), Get-Content -TotalCount N / -Tail N (head / tail), 2>$null (2>/dev/null).
  - Give helper functions a new Verb-Noun name such as Read-Doc, also in script files. A built-in alias (rd, rm, del, ri, sc, mv and others) runs instead of a function with the same name, with no warning.
  - Registry access uses PSDrive prefixes: \`HKLM:\\SOFTWARE\\...\`, \`HKCU:\\...\` — NOT raw \`HKEY_LOCAL_MACHINE\\...\`
  - Do not add 2>&1 to native executables: in 5.1 every stderr line becomes an error record and $? turns false even on success. stderr is already captured for you.
  - Nothing can be answered interactively: add -Confirm:$false to destructive cmdlets (and -Force for read-only or hidden items); never use Read-Host, Get-Credential, pause or Out-GridView.
  - Don't write files with Set-Content, Out-File or >: use the Write tool. In 5.1 they write UTF-16 or ANSI by default, and -Encoding utf8 adds a BOM (which breaks JSON parsers and shebang lines).
  - Call an executable whose path contains spaces with the call operator: & "C:\\Program Files\\App\\app.exe" arg1. Quote paths that contain spaces.
  - Single quotes are literal, double quotes expand $variables. Multi-line strings: here-strings @' ... '@ with the closing '@ at the start of its line.
  - For arguments containing -, @, or other characters PowerShell parses as operators, use the stop-parsing token: \`git log --% --format=%H\`
  - Exit-code note: \`-ErrorAction SilentlyContinue\` suppresses error OUTPUT but the cmdlet failure still causes this tool to report exit 1. To make a cmdlet failure truly non-fatal, promote it to terminating and swallow it: \`try { Cmdlet ... -ErrorAction Stop } catch {}\`.

Usage notes:
  - The command argument is required. Give a clear 5-10 word \`description\` of what it does.
  - Optional \`timeout\` in milliseconds (max 600000 = 10 minutes). Default: 120000 (2 minutes) unless configured otherwise. On timeout the command and all its child processes are killed.
  - Very long output is not lost: the full text is saved to a file, and you see its beginning and its end plus the file path (use Grep or Read on it).
  - Processes that keep running: a web app to check in the browser → PreviewStart, other dev servers and watchers → TerminalRun, when those tools are available. Long one-shot commands (builds, installs, big test suites), and dev servers or watchers when those tools are missing, use run_in_background: true: you are notified when they finish, read their output with TaskOutput and stop them with TaskStop.
  - A failed statement is reported at the end of the output as "Exit code: N" (the native exit code when the last command was an executable).
  - Command output is displayed to you, not reliably to the user: say in your reply what matters.
${SLEEP_NOTES}
  - Git: only commit when the user explicitly asks. NEVER update the git config, skip hooks (--no-verify) or run destructive commands (push --force, reset --hard, clean -f) unless the user explicitly asks, and never force-push to main/master; if a hook fails, investigate and fix the underlying issue. Review git status, git diff and git log before committing, never commit secrets, and do not push unless asked. Use several -m flags for a multi-paragraph commit message. GitHub notifies the owner of any \`@name\` written in a PR, issue, or comment: write a bare \`@name\` only for a real login you mean to notify.`

// Versions « gros modèle » (utils/modelSize) : le texte des descriptions de Claude Code, tel
// qu'Anthropic l'écrit (décision de l'utilisateur du 18 déc. 2026), avec ce qui est propre à
// Hector (Git Bash sous Windows, TaskOutput/TaskStop, PreviewStart et TerminalRun, étapes de
// commit et de pull request auxquelles renvoie le prompt système).
const BASH_DESCRIPTION_LARGE = `Executes a bash command and returns its output (stdout and stderr merged).

On Windows this tool runs Git Bash (POSIX sh), not cmd.exe or PowerShell. Use Unix shell syntax: \`/dev/null\` not \`NUL\`, forward slashes, \`$VAR\` not \`%VAR%\` or \`$env:VAR\`. Do not use PowerShell here-strings (\`@'…'@\`) or backtick continuation here — for multi-line strings use a heredoc.

Git Bash converts \`/tmp/...\` and \`/c/...\` paths for Windows programs such as python and node only in arguments and environment variables, not inside a script, a heredoc or inline code, even where \`$HOME\` or \`$(pwd)\` put them there. Inside code, use a relative path or a drive path such as \`C:/...\`, or pass the path as an argument. \`/tmp\` is usually not \`C:/tmp\`. Do not give \`/tmp/...\` paths to Read or Write, which look for them on the current drive.

- \`cd\` carries to the next call if the command ends inside the working directories; outside them the shell returns to the project root. Prefer absolute paths. Shell state (env vars, functions, activated virtualenvs) does not persist.
- Use Read, Edit, Write and Grep for the contents of files, not \`cat\`, \`sed\`, \`echo >\` or \`grep\`; list directories and find files by name here.
- stdin is closed: use non-interactive flags (\`-y\`, \`--no-edit\`). Interactive programs belong in the integrated terminal (TerminalRun).
- Command output is displayed to you, not reliably to the user. Very long output is saved to a file whose path the result gives: read or search it instead of running the command again.
- Don't pipe a build, test, lint or install command into \`head\`, \`tail\` or \`grep\`: the pipe hides its exit code.
- \`timeout\` is in milliseconds: default 120000, max 600000.
- \`run_in_background\` runs the command detached: it keeps running across turns and you are notified when it exits. No \`&\` needed. Read its output with TaskOutput, stop it with TaskStop; do not poll it. A web app to check in the browser starts with PreviewStart, another dev server or watcher with TerminalRun, when those tools are available.

# Git
- Interactive flags (\`-i\`, e.g. \`git rebase -i\`, \`git add -i\`) are not supported in this environment.
- Use the \`gh\` CLI for GitHub operations (PRs, issues, API).
- GitHub notifies the owner of any \`@name\` written in a PR, issue, or comment. Write a bare \`@name\` only for a real login you mean to notify. Put roles, placeholders, and code (\`@human\`, \`@reviewer\`, \`@types/node\`) in backticks or drop the \`@\`, even when copied from project files.
- Commit or push only when the user asks. Never change the git config, skip hooks, amend, force-push or run \`reset --hard\` / \`clean -f\` unless asked; if a hook fails, the commit did not happen: fix the cause and commit again.
- Do not commit files that likely contain secrets (.env, credentials, private keys). Warn the user if they specifically request to commit those files.
- To commit: look at \`git status\`, \`git diff\` and \`git log\` first, stage your files by name, and pass the message through a heredoc (\`git commit -m "$(cat <<'EOF' … EOF)"\`). For a pull request, review every commit of the branch (\`git log\` and \`git diff <base>...HEAD\`), push with \`-u\`, then \`gh pr create\` with a heredoc body, and give the user its URL.`

const POWERSHELL_DESCRIPTION_LARGE = `Executes a given PowerShell command with optional timeout. Working directory persists between commands; shell state (variables, functions) does not. It runs PowerShell 7 (pwsh) when it is installed, otherwise Windows PowerShell 5.1: the system prompt says which one, with its pitfalls.

IMPORTANT: This tool is for terminal operations via PowerShell: git, npm, docker, and PS cmdlets. DO NOT use it to read, write, edit or search the contents of files - use the specialized tools for this instead (Read, Edit, Write, Grep). Listing directories and finding files by name (Get-ChildItem) is fine here.

Before executing the command, please follow these steps:

1. Directory Verification:
   - If the command will create new directories or files, first use \`Get-ChildItem\` (or \`ls\`) to verify the parent directory exists and is the correct location

2. Command Execution:
   - Always quote file paths that contain spaces with double quotes
   - Capture the output of the command.

PowerShell Syntax Notes:
   - Variables use $ prefix: $myVar = "value"
   - Escape character is backtick (\`), not backslash
   - Use Verb-Noun cmdlet naming: Get-ChildItem, Set-Location, New-Item, Remove-Item
   - Give helper functions a new Verb-Noun name such as Read-Doc, also in script files. A built-in alias (rd, rm, del, ri, sc, mv and others) runs instead of a function with the same name, with no warning.
   - Pipe operator | works similarly to bash but passes objects, not text
   - Registry access uses PSDrive prefixes: \`HKLM:\\SOFTWARE\\...\`, \`HKCU:\\...\` — NOT raw \`HKEY_LOCAL_MACHINE\\...\`
   - Environment variables: read with \`$env:NAME\`, set with \`$env:NAME = "value"\` (NOT \`Set-Variable\` or bash \`export\`)
   - Call native exe with spaces in path via call operator: \`& "C:\\Program Files\\App\\app.exe" arg1 arg2\`
   - touch → \`if (-not (Test-Path path)) { New-Item -ItemType File path }\` (NEVER use \`New-Item -Force\` on a file — it truncates existing content)

Exit-code note: \`-ErrorAction SilentlyContinue\` suppresses error OUTPUT but the cmdlet failure still causes this tool to report exit 1. To make a cmdlet failure truly non-fatal, promote it to terminating and swallow it: \`try { Cmdlet ... -ErrorAction Stop } catch {}\` (without \`-ErrorAction Stop\`, non-terminating errors skip the \`catch\` and still exit 1).

Interactive and blocking commands (stdin is closed — console prompts read EOF or error immediately; GUI prompts can still block until timeout):
   - NEVER use \`Read-Host\`, \`Get-Credential\`, \`Out-GridView\`, \`$Host.UI.PromptForChoice\`, or \`pause\`
   - Destructive cmdlets (\`Remove-Item\`, \`Stop-Process\`, \`Clear-Content\`, etc.) may prompt for confirmation. Add \`-Confirm:$false\` when you intend the action to proceed. Use \`-Force\` for read-only/hidden items.
   - Never use \`git rebase -i\`, \`git add -i\`, or other commands that open an interactive editor

Passing multiline strings (commit messages, file content) to native executables:
   - Use a single-quoted here-string so PowerShell does not expand \`$\` or backticks inside. The closing \`'@\` MUST be at column 0 (no leading whitespace) on its own line.
   - For arguments containing \`-\`, \`@\`, or other characters PowerShell parses as operators, use the stop-parsing token: \`git log --% --format=%H\`

Usage notes:
  - You can specify an optional timeout in milliseconds (up to 600000ms / 10 minutes). If not specified, commands will timeout after 120000ms (2 minutes).
  - Very long output is saved to a file whose path the result gives: read or search it instead of running the command again.
  - You can use the \`run_in_background\` parameter to run the command in the background. Only use this if you don't need the result immediately and are OK being notified when the command completes later; read its output with TaskOutput and stop it with TaskStop. A web app to check in the browser starts with PreviewStart, another dev server or watcher with TerminalRun, when those tools are available.
  - When issuing multiple commands:
    - If the commands are independent, make multiple PowerShell tool calls in a single message.
    - If the commands depend on each other and must run sequentially, chain them in a single PowerShell call (on 5.1: \`A; if ($?) { B }\`).
    - DO NOT use newlines to separate commands (newlines are ok in quoted strings and here-strings)
  - Avoid unnecessary \`Start-Sleep\` commands: you will be notified when a background command completes — do not poll, and do not retry failing commands in a sleep loop.
  - For git commands:
    - Commit or push only when the user asks. Prefer to create a new commit rather than amending an existing commit.
    - Before running destructive operations (e.g., git reset --hard, git push --force, git checkout --), consider whether there is a safer alternative that achieves the same goal. Only use destructive operations when they are truly the best approach.
    - Never skip hooks (--no-verify) or bypass signing (--no-gpg-sign, -c commit.gpgsign=false) unless the user has explicitly asked for it. If a hook fails, investigate and fix the underlying issue.
    - Do not commit files that likely contain secrets (.env, credentials.json, private keys). Warn the user if they specifically request to commit those files.
    - GitHub notifies the owner of any \`@name\` written in a PR, issue, or comment: write a bare \`@name\` only for a real login you mean to notify.`

const TASK_OUTPUT_DESCRIPTION = `Retrieves the output and status of a background task: a command started with run_in_background (Bash or PowerShell), a background agent, a monitor or a workflow.
  - Takes the task ID returned when the task was started (e.g. "shell_1", "agent_2", "monitor_1"); a named agent's name also works.
  - Commands and monitors: returns only the NEW output since the last read, with the status (running, completed, failed or killed) and the exit code once finished. With no new output yet, waits up to 2 seconds — or, with block: true, until the task finishes (at most timeout ms).
  - Agents and workflows: the status, the current activity and, once finished, the report.
  - Optional filter (commands and monitors): a regular expression; only the matching lines are returned (the other lines of this read are discarded).
  - You are notified automatically when a background task finishes: you don't need to poll it. Use this tool to look at the output of a command still running in the background. The complete output is also saved to the task's output file (given in the notification), which you can Grep or Read.`

const TASK_STOP_DESCRIPTION = `Stops a running background task by its ID (or a named agent's name): a command started with run_in_background (with all its child processes), a background agent, a monitor or a workflow.
  - Use it to stop dev servers, watchers, monitors or agents you no longer need, and before you finish if you started processes the user does not need.
  - A task you stop yourself sends no completion notification.`

// Commande fournie par le modèle : bloc de code Markdown englobant toléré.
function commandOf(input) {
  let command = typeof input?.command === 'string' ? input.command : ''
  const fenced = /^\s*```[\w-]*[ \t]*\r?\n([\s\S]*?)\r?\n```\s*$/.exec(command)
  if (fenced) command = fenced[1]
  if (!command.trim()) throw new Error('The command is empty. Put the shell command to run in the "command" parameter.')
  return command
}

function isBackground(input) {
  return input?.run_in_background === true || input?.run_in_background === 'true'
}

/** Délai effectif (ms) : défaut des réglages ; une valeur < 1000 est comprise comme des secondes. */
function resolveTimeout(value, settings) {
  const configured = Number(settings?.code?.bashTimeoutMs)
  const fallback = configured > 0 ? Math.min(configured, MAX_TIMEOUT_MS) : DEFAULT_TIMEOUT_MS
  let ms = Number(value)
  if (value === null || value === undefined || value === '' || !Number.isFinite(ms) || ms <= 0) return fallback
  if (ms < 1000) ms *= 1000
  return Math.min(Math.max(Math.round(ms), 1000), MAX_TIMEOUT_MS)
}

function formatSeconds(ms) {
  return `${Math.round(ms / 100) / 10}s`
}

function classifyDanger(command, shell) {
  try {
    const result = require('../permissions').classifyCommand(command, shell)
    return result?.danger ?? null
  } catch {
    return null
  }
}

function managerOf(ctx) {
  return ctx.shells || getShellManager(ctx.sessionId)
}

/**
 * Dossier courant du shell hors de la racine du projet (essais, n° 51 : après un `cd`, un `ls`
 * ne montrait qu'un sous-dossier, et le modèle a cru des dossiers absents) : le résultat dit
 * où la commande a tourné, ou que le shell reste désormais ailleurs.
 */
function cwdNote(ran, after, root) {
  if (!root || samePath(after, root)) return ''
  if (!samePath(after, ran)) return `\n\nThe shell's current directory is now ${after} (project root: ${root}): the next commands, and Grep without a path, start there.`
  return `\n\nRan in ${ran} (project root: ${root}).`
}

function updateCwd(ctx, dir) {
  if (typeof ctx.setCwd === 'function') ctx.setCwd(dir)
  else ctx.cwd = dir
}

// Sortie en direct vers l'UI : au plus 4 émissions par seconde, volume borné.
function liveProgress(ctx) {
  if (typeof ctx.progress !== 'function') return { push() {}, flush() {} }
  let pending = ''
  let last = 0
  let timer = null
  let sent = 0
  let capped = false
  const send = () => {
    clearTimeout(timer)
    timer = null
    if (!pending) return
    const output = pending
    pending = ''
    last = Date.now()
    try { ctx.progress({ output }) } catch { /* affichage seulement */ }
  }
  return {
    push(text) {
      if (capped || !text) return
      if (sent + text.length > LIVE_OUTPUT_MAX) {
        text = `${text.slice(0, LIVE_OUTPUT_MAX - sent)}\n[... live output truncated ...]\n`
        capped = true
      }
      sent += text.length
      pending += text
      const wait = PROGRESS_INTERVAL_MS - (Date.now() - last)
      if (wait <= 0) send()
      else if (!timer) timer = setTimeout(send, wait)
    },
    flush: send,
  }
}

function registryOf(ctx) {
  return ctx.background || require('../background').forSession(ctx.sessionId)
}

/**
 * Lance une commande en arrière-plan, enregistrée comme tâche de la session : sortie copiée
 * dans son fichier, notification au modèle quand elle se termine (sauf arrêt par TaskStop).
 */
function startBackground(ctx, { command, description, shell, executable, cwd }) {
  const manager = managerOf(ctx)
  const reg = registryOf(ctx)
  let shellId = null
  const entry = reg.create({
    kind: 'shell',
    description: description || command,
    command,
    meta: { shell },
    stop: () => (shellId ? manager.kill(shellId) : false),
  })
  try {
    shellId = manager.start({
      id: entry.id, command, shell, executable, cwd,
      onOutput: (text) => reg.append(entry.id, text),
      onExit: (rec) => {
        const status = rec.status === 'killed' ? 'killed' : rec.exitCode && rec.exitCode !== 0 ? 'failed' : 'completed'
        reg.finish(entry.id, { status, exitCode: rec.exitCode })
      },
    })
  } catch (err) {
    reg.finish(entry.id, { status: 'failed', notify: false })
    throw err
  }
  return { id: shellId, outputFile: entry.outputFile || null }
}

async function executeShell(shell, input, ctx) {
  const command = commandOf(input)
  const description = typeof input.description === 'string' ? input.description.trim() : ''
  const root = ctx.root || ctx.cwd || process.cwd()
  const dirs = Array.isArray(ctx.dirs) && ctx.dirs.length ? ctx.dirs : [root]
  let cwd = ctx.cwd || root
  let reset = false
  // Dossier courant supprimé (ou jamais valide) : on repart de la racine.
  if (!isDirectory(cwd)) {
    cwd = root
    updateCwd(ctx, root)
    reset = true
  }
  const resetNote = () => (reset ? `\n\nShell cwd was reset to ${root}` : '')

  const executable = ctx.shellInfo?.[shell] || undefined
  if (isBackground(input)) {
    const { id, outputFile } = startBackground(ctx, { command, description, shell, executable, cwd })
    const file = outputFile ? ` Its complete output is saved to ${outputFile.replace(/\\/g, '/')}.` : ''
    return {
      output: `Command running in background with ID: ${id}. You will be notified automatically when it finishes (don't poll it). Use TaskOutput with task_id "${id}" to read its new output meanwhile, and TaskStop to stop it.${file}${resetNote()}`,
      display: { command, description, output: '', exitCode: null, timedOut: false, interrupted: false, background: id, cwd, shell, outputFile },
    }
  }

  const timeoutMs = resolveTimeout(input.timeout, ctx.settings)
  const progress = liveProgress(ctx)
  const res = await runCommand({ command, shell, executable, cwd, timeoutMs, signal: ctx.signal, onOutput: progress.push })
  progress.flush()
  if (res.interrupted) {
    ctx.signal?.throwIfAborted()
    const err = new Error('The command was interrupted.')
    err.name = 'AbortError'
    throw err
  }

  if (res.newCwd && !samePath(res.newCwd, cwd)) {
    if (isInsideAny(res.newCwd, dirs) && isDirectory(res.newCwd)) {
      updateCwd(ctx, res.newCwd)
    } else {
      updateCwd(ctx, root)
      reset = true
    }
  }

  let output = res.output || '(no output)'
  const hidden = res.timedOut ? null : hiddenPipeFailure(res.pipeStatus)
  if (res.timedOut) {
    output += `\n\nCommand timed out after ${formatSeconds(timeoutMs)} and was killed.`
  } else if (res.exitCode !== null && res.exitCode !== 0) {
    output += `\n\nExit code: ${res.exitCode}`
    if (res.exitCode === 127 && shell === 'bash') output += '\n(Exit code 127 means "command not found": check the program name or call it by its full path.)'
  } else if (res.exitCode === null && res.signal) {
    output += `\n\nThe command was terminated by signal ${res.signal}.`
  } else if (hidden) {
    output += `\n\nExit code: 0 from the last command of the pipe, but command ${hidden.index + 1} of ${hidden.count} in the pipe exited with code ${hidden.code}.`
  }
  output += resetNote()
  if (!reset) output += cwdNote(cwd, ctx.cwd || cwd, root)
  output += toolHints(command, res.output || '', ctx)
  return {
    // Trop long : texte complet sauvegardé, début + fin (erreurs, code de sortie) montrés
    // au modèle avec le chemin du fichier à relire (Grep / Read).
    output: truncateForModel(output, { sessionId: ctx.sessionId, id: ctx.toolCallId, direction: 'both' }).text,
    display: {
      // Échec masqué par un tube : l'interface montre le code de l'étape en échec.
      command, description, output: truncateOutput(res.output || ''), exitCode: hidden ? hidden.code : res.exitCode, timedOut: res.timedOut,
      interrupted: false, background: null, cwd, shell,
      ...(hidden ? { pipeStatus: res.pipeStatus.slice(1) } : {}),
    },
  }
}

function commandTool({ name, label, shell, description, enabled }) {
  return {
    name,
    label,
    kind: 'exec',
    readOnly: false,
    description,
    inputSchema: commandSchema(shell === 'bash' ? 'bash' : 'PowerShell'),
    aliases: { cmd: 'command', script: 'command' },
    enabled,
    target: (input) => ({ command: typeof input?.command === 'string' ? input.command : '' }),
    async prepare(input) {
      const command = commandOf(input)
      return {
        preview: {
          type: 'command',
          shell,
          command,
          description: typeof input.description === 'string' ? input.description.trim() : '',
          danger: classifyDanger(command, shell),
        },
      }
    },
    execute: (input, ctx) => executeShell(shell, input, ctx),
  }
}

// Identifiant de tâche tolérant : « shell_2 », « shell 2 », « bash_2 », « "agent_1" », « 2 ».
function normalizeTaskId(value, reg) {
  const raw = String(value ?? '').trim().replace(/^["'`]|["'`]$/g, '').trim()
  const typed = /^(shell|bash|agent|monitor|workflow)[\s_-]*(\d+)$/i.exec(raw)
  if (typed) return `${typed[1].toLowerCase() === 'bash' ? 'shell' : typed[1].toLowerCase()}_${Number(typed[2])}`
  if (/^\d+$/.test(raw) && reg) {
    for (const kind of ['shell', 'agent', 'monitor', 'workflow']) if (reg.get(`${kind}_${Number(raw)}`)) return `${kind}_${Number(raw)}`
    return `shell_${Number(raw)}`
  }
  return raw
}

function unknownTaskError(reg, raw) {
  const tasks = reg.list()
  const known = tasks.length
    ? ` Known tasks: ${tasks.slice(0, 15).map((t) => `${t.id}${t.name ? ` (${t.name})` : ''} [${t.status}]: ${t.description.length > 60 ? `${t.description.slice(0, 57)}...` : t.description}`).join('; ')}.`
    : ' No background task has been started in this session: start one with Bash (or PowerShell) and run_in_background: true, or with Agent and run_in_background: true.'
  return new Error(`No background task found with ID "${raw}".${known}`)
}

// « /motif/i » accepté en plus d'un motif nu.
function parseFilter(value) {
  const text = String(value)
  const literal = /^\/([\s\S]+)\/([a-z]*)$/.exec(text)
  try {
    return literal ? new RegExp(literal[1], literal[2].replace(/[gy]/g, '')) : new RegExp(text)
  } catch (err) {
    throw new Error(`Invalid filter regular expression: ${err.message}. Escape special characters or omit the filter.`)
  }
}

const Bash = commandTool({
  name: 'Bash',
  label: 'Commande',
  shell: 'bash',
  description: BASH_DESCRIPTION,
  enabled: (env) => Boolean(env?.shellInfo?.bash),
})
Bash.descriptionLarge = BASH_DESCRIPTION_LARGE

const PowerShell = commandTool({
  name: 'PowerShell',
  label: 'Commande PowerShell',
  shell: 'powershell',
  description: POWERSHELL_DESCRIPTION,
  enabled: (env) => env?.platform === 'win32' && Boolean(env?.shellInfo?.powershell),
})
PowerShell.descriptionLarge = POWERSHELL_DESCRIPTION_LARGE

const BLOCK_DEFAULT_MS = 30000

async function readShellTask(entry, input, ctx) {
  const manager = managerOf(ctx)
  const id = entry.id
  const filter = input.filter ? parseFilter(input.filter) : null
  if (manager.has(id)) {
    if (input.block === true && entry.status === 'running') {
      const limit = Math.min(Math.max(Number(input.timeout) || BLOCK_DEFAULT_MS, 1000), MAX_TIMEOUT_MS)
      await manager.waitForExit(id, limit)
    } else {
      await manager.wait(id, BACKGROUND_WAIT_MS, ctx.signal)
    }
    const { status, exitCode, output } = manager.read(id, { filter })
    return { status, exitCode, text: output.replace(/^\n+/, '').trimEnd() }
  }
  // Shell oublié (redémarrage du serveur…) : la fin du fichier de sortie.
  return { status: entry.status, exitCode: entry.exitCode, text: tailOfFile(entry.outputFile) }
}

function tailOfFile(file, max = 20000) {
  if (!file) return ''
  try {
    const size = fs.statSync(file).size
    const fd = fs.openSync(file, 'r')
    try {
      const len = Math.min(size, max)
      const buf = Buffer.alloc(len)
      fs.readSync(fd, buf, 0, len, size - len)
      return (size > len ? `[... ${size - len} earlier bytes: Read the output file to see them ...]\n` : '') + buf.toString('utf8')
    } finally { fs.closeSync(fd) }
  } catch { return '' }
}

const TaskOutput = {
  name: 'TaskOutput',
  label: 'Sortie de tâche',
  kind: 'meta',
  readOnly: true,
  description: TASK_OUTPUT_DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      task_id: { type: 'string', description: 'The ID of the background task (e.g. "shell_1", "agent_2"), or a named agent\'s name.' },
      filter: { type: 'string', description: 'Optional regular expression to filter the output lines (commands and monitors). Only matching lines are included; the other lines of this read are no longer available.' },
      block: { type: 'boolean', description: 'Wait until the task finishes (at most timeout ms) instead of returning after 2 seconds. Default: false.' },
      timeout: { type: 'number', description: 'Maximum wait in milliseconds with block: true (default 30000, max 600000).' },
    },
    required: ['task_id'],
    additionalProperties: false,
  },
  aliases: { bash_id: 'task_id', shell_id: 'task_id', id: 'task_id', taskId: 'task_id', agent_id: 'task_id', agentId: 'task_id', name: 'task_id', wait: 'block' },
  async execute(input, ctx) {
    const reg = registryOf(ctx)
    const raw = input.task_id ?? input.bash_id ?? input.shell_id ?? input.id ?? input.agent_id ?? input.name
    const entry = reg.find(normalizeTaskId(raw, reg)) || reg.find(raw)
    if (!entry) throw unknownTaskError(reg, raw)
    const file = entry.outputFile ? String(entry.outputFile).replace(/\\/g, '/') : null
    if (entry.kind === 'shell') {
      const { status, exitCode, text } = await readShellTask(entry, input, ctx)
      const empty = input.filter ? '(no new output matching the filter)' : '(no new output)'
      const lines = [`<task_id>${entry.id}</task_id>`, `<status>${status === 'completed' && exitCode ? 'failed' : status}</status>`]
      if (status !== 'running' && exitCode !== null && exitCode !== undefined) lines.push(`<exit_code>${exitCode}</exit_code>`)
      lines.push(text ? `<output>\n${truncateForModel(text, { sessionId: ctx.sessionId, id: ctx.toolCallId, direction: 'both' }).text}\n</output>` : `<output>${empty}</output>`)
      if (status === 'running') lines.push(`(Still running. You will be notified when it finishes; call TaskOutput again to read new output, or TaskStop to stop it.${file ? ` Full output: ${file}` : ''})`)
      return {
        output: lines.join('\n'),
        display: { id: entry.id, kind: 'shell', command: entry.command ?? '', shell: entry.meta?.shell ?? null, status, exitCode, output: truncateOutput(text), filter: input.filter || null, outputFile: file },
      }
    }
    // Agent, moniteur, workflow : lecture propre à la tâche, sinon la fin du fichier.
    let r = null
    if (typeof entry.read === 'function') {
      r = await entry.read({ filter: input.filter ? parseFilter(input.filter) : null, block: input.block === true, timeoutMs: Math.min(Math.max(Number(input.timeout) || BLOCK_DEFAULT_MS, 1000), MAX_TIMEOUT_MS), signal: ctx.signal })
    } else if (input.block === true && entry.status === 'running' && typeof entry.meta?.wait === 'function') {
      await entry.meta.wait(Math.min(Math.max(Number(input.timeout) || BLOCK_DEFAULT_MS, 1000), MAX_TIMEOUT_MS), ctx.signal)
    }
    const status = r?.status || entry.status
    const text = String(r?.output ?? (entry.status !== 'running' && entry.result ? entry.result : tailOfFile(entry.outputFile))).trim()
    const lines = [`<task_id>${entry.id}</task_id>`, `<task_type>${entry.kind}</task_type>`, `<status>${status}</status>`]
    if (entry.activity && status === 'running') lines.push(`<activity>${entry.activity}</activity>`)
    lines.push(text ? `<output>\n${truncateForModel(text, { sessionId: ctx.sessionId, id: ctx.toolCallId, direction: 'both' }).text}\n</output>` : '<output>(no output yet)</output>')
    if (status === 'running') lines.push('(Still running. You will be notified when it finishes.)')
    return {
      output: lines.join('\n'),
      display: { id: entry.id, kind: entry.kind, name: entry.name, command: entry.description, status, exitCode: entry.exitCode, output: truncateOutput(text), outputFile: file },
    }
  },
}

const TaskStop = {
  name: 'TaskStop',
  label: 'Arrêt de tâche',
  kind: 'meta',
  readOnly: true,
  description: TASK_STOP_DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      task_id: { type: 'string', description: 'The ID of the background task to stop (e.g. "shell_1", "agent_2"), or a named agent\'s name.' },
    },
    required: ['task_id'],
    additionalProperties: false,
  },
  aliases: { shell_id: 'task_id', bash_id: 'task_id', id: 'task_id', taskId: 'task_id', agent_id: 'task_id', agentId: 'task_id', name: 'task_id' },
  async execute(input, ctx) {
    const reg = registryOf(ctx)
    const raw = input.task_id ?? input.bash_id ?? input.shell_id ?? input.id ?? input.agent_id ?? input.name
    const entry = reg.find(normalizeTaskId(raw, reg)) || reg.find(raw)
    if (!entry) throw unknownTaskError(reg, raw)
    if (entry.status !== 'running') {
      const code = entry.exitCode !== null && entry.exitCode !== undefined ? `, exit code ${entry.exitCode}` : ''
      return {
        output: `Task ${entry.id} is not running (status: ${entry.status}${code}), so there is nothing to stop.`,
        display: { id: entry.id, kind: entry.kind, command: entry.command || entry.description, status: entry.status, killed: false },
      }
    }
    reg.stop(entry.id, { source: 'model' })
    if (entry.kind === 'shell') await managerOf(ctx).waitForExit(entry.id)
    else if (typeof entry.meta?.wait === 'function') await entry.meta.wait(5000)
    return {
      output: `Successfully stopped task: ${entry.id} (${entry.description})`,
      display: { id: entry.id, kind: entry.kind, command: entry.command || entry.description, status: 'killed', killed: true },
    }
  },
}

const tools = [Bash, PowerShell, TaskOutput, TaskStop]

module.exports = {
  tools,
  detectShells,
  runCommand,
  killTree,
  ShellManager,
  getShellManager,
  disposeShellManager,
  startBackground,
  normalizeTaskId,
  stripAnsi,
  truncateOutput,
  toolHints,
  renderNote,
  // Exposés pour les tests.
  OutputDecoder,
  shellEnv,
}
