'use strict'

// Politique d'URL du navigateur intégré (contrat §2.4) : une seule fonction décide quelles
// adresses le modèle peut ouvrir, et sous quelle forme.
//   - autorisés : http:, https:, about:blank, data: (texte), file: (soumis aux permissions) ;
//   - refusés avec un message clair : javascript:, chrome:, edge:, devtools:, view-source:,
//     chrome-extension: et tout autre schéma ; l'origine du serveur Hector lui-même (un
//     modèle ne doit pas piloter l'API d'Hector par le navigateur) ;
//   - réseau local (localhost, 127.0.0.0/8, ::1, *.localhost, *.test) : autorisé sans
//     demande (serveurs de développement).
// Les messages d'erreur sont en anglais : ils sont destinés au modèle.

const path = require('node:path')
const { pathToFileURL, fileURLToPath } = require('node:url')

// Ports d'écoute du serveur Hector (bloqués sur les hôtes de bouclage). Le port configuré
// au démarrage est connu d'office ; index.js et les routes du navigateur ajoutent le port
// réellement utilisé (tests, port dynamique).
const ownPorts = new Set([Number(process.env.PORT || 3001)])

/** Déclare un port d'écoute du serveur Hector (bloqué dans le navigateur). */
function registerServerPort(port) {
  const n = Number(port)
  if (Number.isInteger(n) && n > 0 && n < 65536) ownPorts.add(n)
}

function serverPorts() {
  return [...ownPorts]
}

const LOOPBACK_V4 = /^127(?:\.\d{1,3}){3}$/

/** Hôte de bouclage (127.0.0.0/8, ::1, localhost, *.localhost, 0.0.0.0, ::ffff:127.x). */
function isLoopbackHost(hostname) {
  const h = String(hostname || '').toLowerCase().replace(/^\[|\]$/g, '').replace(/\.$/, '')
  if (!h) return false
  if (h === 'localhost' || h.endsWith('.localhost')) return true
  if (LOOPBACK_V4.test(h) || h === '0.0.0.0') return true
  if (h === '::1' || h === '::' || h === '0:0:0:0:0:0:0:1') return true
  const mapped = /^::ffff:(.+)$/.exec(h)
  if (mapped) {
    const v4 = mapped[1]
    if (LOOPBACK_V4.test(v4) || v4 === '0.0.0.0') return true
    // Forme hexadécimale normalisée par WHATWG URL (::ffff:7f00:1).
    const hex = /^([0-9a-f]{1,4}):([0-9a-f]{1,4})$/.exec(v4)
    if (hex && (parseInt(hex[1], 16) >> 8) === 127) return true
  }
  return false
}

/** Réseau local autorisé sans demande : bouclage, *.localhost, *.test. */
function isLocalHost(hostname) {
  const h = String(hostname || '').toLowerCase().replace(/^\[|\]$/g, '').replace(/\.$/, '')
  return isLoopbackHost(h) || h === 'test' || h.endsWith('.test')
}

function effectivePort(u) {
  if (u.port) return Number(u.port)
  return u.protocol === 'https:' ? 443 : u.protocol === 'http:' ? 80 : null
}

/** Vrai si l'URL vise le serveur Hector lui-même (hôte de bouclage + port d'écoute). */
function isHectorOrigin(raw) {
  let u
  try { u = raw instanceof URL ? raw : new URL(String(raw)) } catch { return false }
  if (u.protocol !== 'http:' && u.protocol !== 'https:') return false
  return isLoopbackHost(u.hostname) && ownPorts.has(effectivePort(u))
}

/** Motifs pour Network.setBlockedURLs : requêtes des pages vers l'API d'Hector. */
function blockedUrlPatterns() {
  const out = []
  for (const port of ownPorts) {
    for (const host of ['127.0.0.1', 'localhost', '[::1]', '0.0.0.0']) {
      out.push(`http://${host}:${port}/*`, `https://${host}:${port}/*`)
    }
  }
  return out
}

/**
 * Domaine d'une URL pour les permissions et l'affichage : nom d'hôte en minuscules, sans
 * « www. » ni point final ; 'file' pour un fichier local ; null pour about:/data: ou une
 * adresse illisible.
 */
function domainOf(raw) {
  let u
  try { u = raw instanceof URL ? raw : new URL(String(raw)) } catch { return null }
  if (u.protocol === 'file:') return 'file'
  if (u.protocol !== 'http:' && u.protocol !== 'https:') return null
  const h = u.hostname.toLowerCase().replace(/^\[|\]$/g, '').replace(/\.$/, '')
  return h.startsWith('www.') && h.split('.').length > 2 ? h.slice(4) : h
}

/** Vrai si `host` est `domain` ou l'un de ses sous-domaines. */
function domainCovers(domain, host) {
  const d = String(domain || '').toLowerCase()
  const h = String(host || '').toLowerCase()
  return !!d && !!h && (h === d || h.endsWith(`.${d}`))
}

const DATA_TEXT = /^data:(?:text\/[a-z0-9.+-]+|image\/svg\+xml)?(?:;[^,]*)?,/i
const BLOCKED_SCHEMES = ['javascript:', 'chrome:', 'edge:', 'devtools:', 'view-source:', 'chrome-extension:', 'extension:', 'blob:', 'filesystem:', 'chrome-search:', 'chrome-untrusted:', 'edge-untrusted:', 'intent:', 'ws:', 'wss:', 'ftp:', 'mailto:', 'tel:']

function stripQuotes(s) {
  return String(s ?? '').trim().replace(/^<(.*)>$/, '$1').replace(/^(["'`])(.*)\1$/, '$2').trim()
}

/** Chemin absolu Windows (C:\x, C:/x) ou POSIX (/x) écrit sans schéma file:. */
function looksLikeFilePath(s) {
  return /^[A-Za-z]:[\\/]/.test(s) || /^\\\\/.test(s)
}

/**
 * Adresse demandée par le modèle → URL à ouvrir, avec sa nature.
 * Tolérances : guillemets, schéma absent (localhost:3000 → http://, example.com → https://),
 * chemin de fichier absolu (C:\x\index.html → file:///C:/x/index.html), chemin relatif
 * (/about, ./x, ?q=1, #id) résolu contre la page courante si elle est en http(s).
 * Lève une Error (anglais, actionnable) si l'adresse est refusée.
 * @param {string} raw
 * @param {{ base?: string }} opts  URL de la page courante (adresses relatives)
 * @returns {{ url: string, kind: 'http'|'about'|'data'|'file', domain: string|null, local: boolean, file?: string }}
 */
function parseNavigationUrl(raw, { base } = {}) {
  let s = stripQuotes(raw)
  if (!s) throw new Error('The url parameter is empty. Give a full address such as https://example.com or http://localhost:3000.')
  if (/[\r\n\0]/.test(s)) throw new Error('The url contains a line break or a NUL character. Give a single address.')
  const lower = s.toLowerCase()
  if (lower === 'about:blank') return { url: 'about:blank', kind: 'about', domain: null, local: true }
  if (lower.startsWith('about:')) throw new Error(`Only about:blank can be opened, not ${s}.`)
  if (lower.startsWith('data:')) {
    if (!DATA_TEXT.test(s) && !/^data:,/i.test(s)) throw new Error('Only text data: URLs (data:text/html,…, data:text/plain,…) can be opened.')
    if (s.length > 2 * 1024 * 1024) throw new Error('The data: URL is too long (2 MB at most). Write the content to a file and open it with a file:// URL instead.')
    return { url: s, kind: 'data', domain: null, local: true }
  }
  const blocked = BLOCKED_SCHEMES.find((p) => lower.startsWith(p))
  if (blocked) {
    const why = blocked === 'javascript:'
      ? 'javascript: URLs cannot be opened. To run code in the page, use BrowserJavascript.'
      : `${blocked} URLs cannot be opened in the browser (browser-internal or non-web scheme). Open an http(s) address, a local file (file://) or about:blank.`
    throw new Error(why)
  }
  if (looksLikeFilePath(s)) {
    s = pathToFileURL(path.win32.isAbsolute(s) && process.platform !== 'win32' ? s.replace(/\\/g, '/') : s).href
  } else if (/^(?:\/|\.\.?\/|\?|#)/.test(s) && !/^\/\//.test(s)) {
    // Adresse relative : résolue contre la page courante (comme un lien).
    let b = null
    try { b = base ? new URL(base) : null } catch { b = null }
    if (b && (b.protocol === 'http:' || b.protocol === 'https:')) s = new URL(s, b).href
    else if (process.platform !== 'win32' && s.startsWith('/')) s = pathToFileURL(s).href
    else throw new Error(`"${s}" is a relative address and the current page is not a web page. Give the full URL (https://… or http://localhost:…).`)
  } else if (/^\/\//.test(s)) {
    s = `https:${s}`
  } else if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(s)) {
    // Schéma absent : « localhost:3000 », « 127.0.0.1:5173/x », « example.com/docs ».
    const hostPart = s.split(/[/?#]/)[0]
    const scheme = /^[a-z][a-z0-9+.-]*:(?!\d)/i.test(s) ? null : isLocalHost(hostPart.replace(/:\d+$/, '')) || /^\[?[0-9a-f:.]+\]?(:\d+)?$/i.test(hostPart) ? 'http' : 'https'
    if (!scheme) throw new Error(`Unsupported address "${s}". Open an http(s) address, a local file (file://) or about:blank.`)
    s = `${scheme}://${s}`
  }
  let u
  try { u = new URL(s) } catch { throw new Error(`"${stripQuotes(raw)}" is not a valid address. Give a full URL such as https://example.com/page.`) }
  if (u.protocol === 'file:') {
    let file = null
    try { file = fileURLToPath(u) } catch { throw new Error(`"${s}" is not a valid file URL.`) }
    return { url: u.href, kind: 'file', domain: 'file', local: true, file }
  }
  if (u.protocol !== 'http:' && u.protocol !== 'https:') {
    throw new Error(`${u.protocol} URLs cannot be opened in the browser. Open an http(s) address, a local file (file://) or about:blank.`)
  }
  if (u.username || u.password) throw new Error('Addresses with a user name or password (https://user:pass@host) are refused. Open the page without credentials and ask the user to sign in in the browser pane.')
  if (isHectorOrigin(u)) {
    throw new Error(`${u.origin} is Hector's own server: it cannot be opened in the browser. Open the project's app (its dev server runs on another port) or another site.`)
  }
  return { url: u.href, kind: 'http', domain: domainOf(u), local: isLocalHost(u.hostname) }
}

/** Version sans exception : { ok: true, ...parsed } ou { ok: false, error }. */
function checkNavigationUrl(raw, opts) {
  try { return { ok: true, ...parseNavigationUrl(raw, opts) } } catch (err) { return { ok: false, error: err.message } }
}

/**
 * Page du réseau local, pour les actions (les fichiers sont décidés à part). Un onglet vide ou
 * une page `data:` n'en est pas une : sans site, l'accord par site ne la couvre pas.
 */
function isLocalPageUrl(raw) {
  let u
  try { u = new URL(String(raw)) } catch { return false }
  return (u.protocol === 'http:' || u.protocol === 'https:') && isLocalHost(u.hostname)
}

module.exports = {
  parseNavigationUrl,
  checkNavigationUrl,
  isLocalHost,
  isLoopbackHost,
  isHectorOrigin,
  isLocalPageUrl,
  domainOf,
  domainCovers,
  registerServerPort,
  serverPorts,
  blockedUrlPatterns,
}
