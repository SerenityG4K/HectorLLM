'use strict'

// Outils web de Hector Code : WebSearch (recherche) et WebFetch (lecture d'une page).
//
// Ils réutilisent la passerelle réseau des outils du chat (server/utils/tools/web.js :
// adresses publiques seulement, DNS épinglé, 2 Mo, fournisseur de recherche configuré)
// et ajoutent ce qu'un agent de code attend : conversion HTML → Markdown, réécriture
// des URL GitHub vers le fichier brut, texte complet enregistré sur disque (lisible
// ensuite par Read), sélection des passages utiles quand la page est longue.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const crypto = require('node:crypto')
const cheerio = require('cheerio')
const TurndownService = require('turndown')

const FETCH_LIMIT = 20000
const HEAD_CHARS = 2000
const FETCH_TIMEOUT_MS = 30000
const CACHE_TTL_MS = 15 * 60 * 1000
const CACHE_SIZE = 30

// Formats textuels acceptés par WebFetch (requestText, option `types`). Le type vide et
// application/octet-stream couvrent les serveurs qui ne déclarent rien d'utile : le
// contenu est alors vérifié (pas d'octets binaires) avant d'être rendu.
const FETCH_TYPES = [
  'text/*', 'application/json', 'application/ld+json', 'application/manifest+json', 'application/vnd.api+json',
  'application/problem+json', 'application/geo+json', 'application/x-ndjson', 'application/xml', 'application/xhtml+xml',
  'application/rss+xml', 'application/atom+xml', 'application/javascript', 'application/x-javascript',
  'application/ecmascript', 'application/x-yaml', 'application/yaml', 'application/toml', 'application/x-sh',
  'application/sql', 'application/graphql', 'application/x-tex', 'application/octet-stream', '',
]

const USER_AGENT = 'Mozilla/5.0 (compatible; HectorCode/0.1; +https://github.com/hectorllm)'

// --- réseau (remplaçable dans les tests) -------------------------------------------------------

const webTools = () => require('../../tools/web')
const network = {
  requestText: (url, options) => webTools().requestText(url, options),
  webSearch: (args, options) => webTools().webSearch(args, options),
}
const cache = new Map()

/** Remplace la couche réseau (tests) ; renvoie la fonction de restauration. */
function setNetwork(overrides = {}) {
  const previous = { ...network }
  Object.assign(network, overrides)
  cache.clear()
  return () => {
    Object.assign(network, previous)
    cache.clear()
  }
}

function dataDirOf(ctx) {
  if (ctx?.dataDir) return ctx.dataDir
  try { return require('../../database').dataDir() } catch { return process.env.HECTOR_DATA_DIR || path.join(os.homedir(), '.hectorllm') }
}

// --- URL ------------------------------------------------------------------------------------

function isLocalHost(hostname) {
  const host = hostname.replace(/^\[|\]$/g, '').toLowerCase()
  if (host === 'localhost' || host.endsWith('.localhost') || host.endsWith('.local') || host.endsWith('.internal')) return true
  const { isPublicAddress } = webTools()
  if (/^[\d.]+$/.test(host) || host.includes(':')) return !isPublicAddress(host)
  return false
}

/**
 * URL demandée → URL réellement lue : https forcé, fragments retirés, fichiers GitHub /
 * GitLab / Gist réécrits vers leur contenu brut. Lève une erreur actionnable sinon.
 */
function normalizeFetchUrl(raw) {
  let s = String(raw ?? '').trim().replace(/^<(.*)>$/, '$1').replace(/^(["'`])(.*)\1$/, '$2').trim()
  if (!s) throw new Error('The url parameter is empty. Give a fully-formed URL such as https://example.com/docs/page.')
  if (!/^[a-z][a-z0-9+.-]*:/i.test(s)) {
    // Domaine nu (« docs.python.org/3/ ») : https implicite.
    if (/^(www\.)?[a-z0-9-]+(\.[a-z0-9-]+)+(:\d+)?(\/|\?|$)/i.test(s)) s = `https://${s}`
    else throw new Error(`Invalid URL "${s}". Give a fully-formed http(s) URL (e.g. https://example.com/page).`)
  }
  let url
  try { url = new URL(s) } catch { throw new Error(`Invalid URL "${s}". Give a fully-formed http(s) URL (e.g. https://example.com/page).`) }
  if (url.protocol === 'file:') throw new Error('WebFetch reads web pages only. To read a local file, use Read with its path.')
  if (url.protocol !== 'http:' && url.protocol !== 'https:') throw new Error(`Unsupported URL scheme "${url.protocol}". WebFetch reads http(s) web pages only.`)
  if (url.username || url.password) throw new Error('URLs containing credentials (user:password@) are not supported.')
  if (isLocalHost(url.hostname)) {
    throw Object.assign(new Error(`WebFetch only reads public websites; ${url.hostname} is a local or private address. To query a local server, use Bash (e.g. curl); to read a local file, use Read.`), { localAddress: true })
  }
  url.protocol = 'https:'
  url.hash = ''
  const host = url.hostname.toLowerCase()
  const parts = url.pathname.split('/').filter(Boolean)
  if ((host === 'github.com' || host === 'www.github.com') && parts.length >= 5 && (parts[2] === 'blob' || parts[2] === 'raw')) {
    return `https://raw.githubusercontent.com/${parts[0]}/${parts[1]}/${parts.slice(3).join('/')}`
  }
  if (host === 'gist.github.com' && parts.length === 2) return `https://gist.githubusercontent.com/${parts[0]}/${parts[1]}/raw`
  if (host === 'gitlab.com') {
    const blob = url.pathname.indexOf('/-/blob/')
    if (blob !== -1) return `https://gitlab.com${url.pathname.slice(0, blob)}/-/raw/${url.pathname.slice(blob + 8)}`
  }
  return url.href
}

function hostOf(href) {
  try { return new URL(href).hostname.toLowerCase() } catch { return '' }
}

// Domaine de comparaison (filtres de recherche) : « www. » ne distingue pas deux sites.
const domainOf = (href) => hostOf(href).replace(/^www\./, '')

// --- HTML → Markdown ------------------------------------------------------------------------

function cellText(service, cell, rich) {
  const text = rich ? service.turndown(cell.innerHTML || '') : (cell.textContent || '')
  return text.replace(/\s*\n+\s*/g, ' ').replace(/\|/g, '\\|').trim()
}

function createTurndown() {
  const service = new TurndownService({
    headingStyle: 'atx', codeBlockStyle: 'fenced', bulletListMarker: '-', emDelimiter: '_', hr: '---',
  })
  service.remove(['script', 'style', 'noscript', 'template', 'iframe', 'object', 'embed', 'canvas', 'svg', 'button', 'input', 'select', 'textarea'])
  // Blocs de code : langage lu sur <pre>, <code> ou le conteneur (language-x, lang-x, highlight-x).
  service.addRule('preformatted', {
    filter: 'pre',
    replacement(_content, node) {
      const code = node.querySelector ? node.querySelector('code') : null
      const text = ((code || node).textContent || '').replace(/\n$/, '')
      const classes = [node.getAttribute?.('class'), code?.getAttribute?.('class'), node.parentNode?.getAttribute?.('class')].filter(Boolean).join(' ')
      const lang = (/(?:language|lang|highlight(?:-source)?)-([\w+#.-]+)/i.exec(classes) || [])[1] || ''
      const fence = text.includes('```') ? '~~~~' : '```'
      return `\n\n${fence}${lang}\n${text}\n${fence}\n\n`
    },
  })
  // Tableaux de données → tableaux Markdown ; tableaux de mise en page (imbriqués) → texte.
  service.addRule('table', {
    filter: (node) => node.nodeName === 'TABLE' && !node.querySelector('table'),
    replacement(content, node) {
      const rows = Array.from(node.querySelectorAll('tr'))
      const cells = rows.map((tr) => Array.from(tr.children).filter((c) => c.nodeName === 'TD' || c.nodeName === 'TH'))
      const width = Math.max(0, ...cells.map((r) => r.length))
      const total = cells.reduce((n, r) => n + r.length, 0)
      if (width < 2 || !rows.length) return `\n\n${content}\n\n`
      const rich = total <= 400
      const grid = cells.filter((r) => r.length).map((r) => {
        const texts = r.map((c) => cellText(service, c, rich))
        while (texts.length < width) texts.push('')
        return `| ${texts.join(' | ')} |`
      })
      if (!grid.length) return ''
      grid.splice(1, 0, `| ${Array(width).fill('---').join(' | ')} |`)
      return `\n\n${grid.join('\n')}\n\n`
    },
  })
  // Puces compactes (« - x » plutôt que « -   x ») : même rendu, moins de jetons.
  service.addRule('listItem', {
    filter: 'li',
    replacement(content, node) {
      const parent = node.parentNode
      let prefix = '- '
      if (parent?.nodeName === 'OL') {
        const start = Number(parent.getAttribute('start')) || 1
        prefix = `${start + Array.prototype.indexOf.call(parent.children, node)}. `
      }
      const body = content.replace(/^\n+/, '').replace(/\n+$/, '\n').replace(/\n/gm, `\n${' '.repeat(prefix.length)}`)
      return prefix + body + (node.nextSibling && !/\n$/.test(body) ? '\n' : '')
    },
  })
  // Liens vides (ancres de titres « ¶ », icônes) : sans texte, ils ne servent à rien.
  service.addRule('emptyLink', {
    filter: (node) => node.nodeName === 'A' && !(node.textContent || '').trim() && !node.querySelector('img'),
    replacement: () => '',
  })
  return service
}

let turndown = null

/**
 * Convertit une page HTML en Markdown lisible : bruit retiré (scripts, navigation, pieds de
 * page, formulaires…), contenu principal (main/article) privilégié, liens rendus absolus.
 * @returns {{ title: string, markdown: string }}
 */
function htmlToMarkdown(html, { url } = {}) {
  const $ = cheerio.load(String(html || ''))
  const title = ($('title').first().text() || $('meta[property="og:title"]').attr('content') || $('h1').first().text() || '')
    .replace(/\s+/g, ' ').trim()
  $('script, style, noscript, template, iframe, object, embed, canvas, svg, dialog, link, meta, button, input, select, textarea').remove()
  $('[hidden], [aria-hidden="true"], [style*="display:none"], [style*="display: none"]').remove()
  $('nav, footer, aside, [role="navigation"], [role="banner"], [role="contentinfo"], [role="complementary"]').remove()
  // Un <header> dans l'article porte souvent son titre : seul l'en-tête du site part.
  $('header').each((_i, el) => { if (!$(el).closest('main, article').length) $(el).remove() })
  // ASP.NET enveloppe toute la page dans un <form> : on ne retire que les petits formulaires.
  $('form').each((_i, el) => {
    const node = $(el)
    if (node.text().trim().length < 1000) node.remove()
    else node.replaceWith(node.contents())
  })
  const base = url || 'https://example.invalid/'
  $('a[href]').each((_i, el) => {
    const node = $(el)
    const href = (node.attr('href') || '').trim()
    if (!href || href.startsWith('#') || /^javascript:/i.test(href)) {
      const text = node.text().trim()
      if (!text || /^[¶#§🔗]$/u.test(text)) node.remove()
      else node.replaceWith(node.contents())
      return
    }
    try { node.attr('href', new URL(href, base).href) } catch { node.replaceWith(node.contents()) }
  })
  $('img').each((_i, el) => {
    const node = $(el)
    const src = (node.attr('src') || '').trim()
    const alt = (node.attr('alt') || '').trim()
    if (!alt || !src || /^data:/i.test(src)) return void node.remove()
    try { node.attr('src', new URL(src, base).href) } catch { node.remove() }
  })
  let root = null
  for (const selector of ['main', '[role="main"]', 'article', '#content', '#main-content', '.markdown-body', '.content']) {
    const found = $(selector)
    if (selector === 'article' && found.length > 1) continue
    const el = found.first()
    if (el.length && el.text().trim().length >= 200) { root = el; break }
  }
  const source = root ? $.html(root) : ($('body').length ? $('body').html() : $.html())
  turndown ??= createTurndown()
  let markdown
  try {
    markdown = turndown.turndown(source || '')
  } catch {
    markdown = (root || $('body')).text()
  }
  markdown = markdown
    .replace(/\u00A0/g, ' ')
    .replace(/[ \t]+$/gm, '')
    .replace(/\n{3,}/g, '\n\n')
    .trim()
  return { title, markdown }
}

// --- sélection des passages pertinents -------------------------------------------------------

const STOPWORDS = new Set(('a an and are as at be by for from how in is it of on or that the this to was what when where which who why will with do does did can '
  + 'could should would about into than then there their them they you your me my we our us not no if so any all some more most other also only just like '
  + 'get use using used find show tell give page site web doc docs documentation information info please want need know '
  + 'le la les un une des du de et en est que qui quoi comment pour dans sur par avec ce cette ces il elle ils elles je tu nous vous au aux ou son sa ses '
  + 'leur leurs pas plus sont être avoir fait faire trouver donne donner montre page site').split(' '))

function tokenize(text) {
  return String(text).toLowerCase().normalize('NFD').replace(/[\u0300-\u036F]/g, '').match(/[\p{L}\p{N}_]+/gu) || []
}

function sameTerm(word, term) {
  if (word === term) return true
  const short = word.length < term.length ? word : term
  const long = short === word ? term : word
  return short.length >= 4 && long.length - short.length <= 3 && long.startsWith(short)
}

/** Découpe en passages : un titre ouvre un passage, un paragraphe le ferme au-delà de ~1 200 car. */
function chunkText(text) {
  const chunks = []
  let heading = ''
  let start = 0
  let inFence = false
  const lines = text.split('\n')
  let offset = 0
  const push = (end) => {
    if (end > start) chunks.push({ start, end, heading })
    start = end
  }
  for (const line of lines) {
    const lineStart = offset
    offset += line.length + 1
    if (/^\s*(```|~~~)/.test(line)) inFence = !inFence
    if (!inFence && /^#{1,6}\s/.test(line)) {
      push(lineStart)
      heading = line.trim()
      continue
    }
    const size = lineStart - start
    if (!inFence && !line.trim() && size >= 1200) push(offset)
    else if (size >= 4000) push(lineStart)
  }
  push(text.length)
  // Lignes géantes (JSON minifié…) : découpe brute.
  const out = []
  for (const c of chunks) {
    for (let s = c.start; s < c.end; s += 4000) out.push({ start: s, end: Math.min(c.end, s + 4000), heading: c.heading })
  }
  return out
}

/**
 * Garde les passages d'un long texte les plus liés à `prompt`, dans l'ordre du document,
 * sans dépasser `budget` caractères ; les `head` premiers caractères sont toujours inclus.
 * @returns {{ text: string, selected: boolean }}
 */
function selectRelevant(text, prompt, { budget = FETCH_LIMIT, head = HEAD_CHARS, lineOffset = null } = {}) {
  text = String(text || '')
  if (text.length <= budget) return { text, selected: false }
  const cut = (limit) => {
    if (text.length <= limit) return text.length
    const nl = text.lastIndexOf('\n', limit)
    return nl > limit * 0.6 ? nl : limit
  }
  const terms = [...new Set(tokenize(prompt).filter((t) => (t.length >= 2 || /\d/.test(t)) && !STOPWORDS.has(t)))].slice(0, 24)
  if (!terms.length) return { text: text.slice(0, cut(budget)), selected: false }
  let headEnd = text.indexOf('\n', head)
  if (headEnd === -1 || headEnd > head + 500) headEnd = Math.min(text.length, head)
  const chunks = chunkText(text)
    .map((c) => ({ ...c, start: Math.max(c.start, headEnd) }))
    .filter((c) => c.end > c.start)
  const matchMemo = new Map()
  const termsOf = (word) => {
    let hit = matchMemo.get(word)
    if (hit === undefined) {
      hit = terms.filter((t) => sameTerm(word, t))
      matchMemo.set(word, hit)
    }
    return hit
  }
  const df = new Map()
  for (const c of chunks) {
    c.tf = new Map()
    for (const word of tokenize(text.slice(c.start, c.end))) {
      for (const t of termsOf(word)) c.tf.set(t, (c.tf.get(t) || 0) + 1)
    }
    c.headingTerms = new Set(tokenize(c.heading).flatMap((w) => termsOf(w)))
    for (const t of c.tf.keys()) df.set(t, (df.get(t) || 0) + 1)
  }
  const idf = (t) => Math.log(1 + chunks.length / (1 + (df.get(t) || 0)))
  const promptLower = tokenize(prompt).join(' ')
  for (const c of chunks) {
    let score = 0
    for (const [t, n] of c.tf) score += (1 + Math.log(n)) * idf(t)
    for (const t of c.headingTerms) score += idf(t)
    const distinct = new Set([...c.tf.keys(), ...c.headingTerms]).size
    score *= 1 + 0.5 * Math.max(0, distinct - 1)
    // Expression exacte de la demande (deux mots ou plus) : bonus net.
    if (promptLower.includes(' ') && tokenize(text.slice(c.start, c.end)).join(' ').includes(promptLower)) score *= 2
    c.score = score / Math.sqrt(Math.max(1, (c.end - c.start) / 800))
  }
  const SEP = '\n\n[…]\n\n'
  // `lineOffset` (numéro de ligne du texte dans le fichier sauvegardé, moins 1) : chaque coupe
  // dit quelles lignes manquent, pour les lire avec Read au lieu de croire qu'il n'y a rien.
  const lineAt = (pos) => { let n = 1; for (let k = text.indexOf('\n'); k !== -1 && k < pos; k = text.indexOf('\n', k + 1)) n++; return n }
  const gap = (from, to) => {
    if (lineOffset == null) return SEP
    const a = lineAt(from) + lineOffset
    const b = lineAt(Math.max(from, to - 1)) + lineOffset
    return `\n\n[… lines ${a}–${b} of the saved file omitted (${b - a + 1} lines) …]\n\n`
  }
  let remaining = budget - headEnd - SEP.length - (lineOffset == null ? 0 : 60)
  const picked = new Set()
  const ranked = chunks.map((c, i) => ({ c, i })).filter((x) => x.c.score > 0).sort((a, b) => b.c.score - a.c.score)
  if (!ranked.length) return { text: text.slice(0, cut(budget)), selected: false }
  const take = (i) => {
    if (picked.has(i) || i < 0 || i >= chunks.length) return false
    const c = chunks[i]
    const cost = c.end - c.start + SEP.length + (lineOffset == null ? 0 : 60) + (c.heading ? c.heading.length + 2 : 0)
    if (cost > remaining) return false
    picked.add(i)
    remaining -= cost
    return true
  }
  for (const { i } of ranked) take(i)
  // Budget restant : le passage qui suit chaque passage retenu (la suite d'une explication).
  for (const { i } of ranked) take(i + 1)
  const order = [...picked].sort((a, b) => a - b)
  let out = text.slice(0, headEnd)
  let prevEnd = headEnd
  let prevHeading = null
  for (const i of order) {
    const c = chunks[i]
    const body = text.slice(c.start, c.end)
    if (c.start > prevEnd) {
      out = out.trimEnd() + gap(prevEnd, c.start)
      // Titre de section rappelé si le passage est coupé de son titre.
      if (c.heading && c.heading !== prevHeading && !body.trimStart().startsWith(c.heading)) out += `${c.heading}\n\n`
    }
    out += body
    prevEnd = c.end
    prevHeading = c.heading
  }
  out = out.trimEnd()
  if (prevEnd < text.length) out += gap(prevEnd, text.length).trimEnd()
  return { text: out.trim(), selected: true }
}

// --- erreurs réseau → messages actionnables (anglais, pour le modèle) ---------------------------

/**
 * Adresse locale refusée, navigateur intégré présent (essais Qwen4, n° 26) : une page locale
 * (l'appli de l'utilisateur) se regarde dans le navigateur, avec une capture ; curl ne sert
 * qu'à une API (le renvoi vers curl seul entretenait le réflexe de lire la source).
 */
function localAddressError(err, raw, ctx) {
  if (!err?.localAddress || !ctx?.toolset?.byName?.BrowserNavigate) return err
  const url = String(raw || '').trim()
  return Object.assign(new Error(`WebFetch only reads public websites, and ${url} is a local address. Next: to see this page as the user sees it, open it in the built-in browser with BrowserNavigate {"url": "${url}"}, then take a screenshot with BrowserAction {"action": "screenshot"}; the HTML source (curl) does not show the layout or what scripts draw. To query a local API, use Bash (e.g. curl); to read a local file, use Read.`), { localAddress: true })
}

function fetchError(err, url, signal) {
  if (signal?.aborted) return signal.reason
  const message = String(err?.message || err)
  const domain = hostOf(url)
  const status = /HTTP (\d{3})/.exec(message)
  if (status) {
    const code = Number(status[1])
    const hint = code === 404 || code === 410 ? 'The page does not exist: check the URL, or find the right page with WebSearch.'
      : code === 401 || code === 403 ? 'Access is denied (login required, or the site blocks automated access). Try another source.'
        : code === 429 ? 'The site is rate-limiting requests. Try another source, or wait before retrying.'
          : code >= 500 ? 'The server failed. Retry later or use another source.'
            : 'Try another source.'
    return new Error(`The server answered HTTP ${code} for ${url}. ${hint}`)
  }
  if (err?.name === 'TimeoutError' || /timeout|timed out/i.test(message)) return new Error(`The request to ${url} timed out after ${FETCH_TIMEOUT_MS / 1000}s. Retry once, or use another source.`)
  if (/introuvable|ENOTFOUND|EAI_AGAIN/i.test(message)) return new Error(`Could not resolve the host ${domain}. Check the URL for typos, or find the right address with WebSearch.`)
  if (/sites publics|privées/i.test(message)) return Object.assign(new Error(`WebFetch only reads public websites; ${domain} resolves to a local or private address. To query a local server use Bash (e.g. curl); to read a local file use Read.`), { localAddress: true })
  if (/Format non pris en charge/i.test(message)) {
    const type = /\(([^)]+)\)/.exec(message)?.[1]
    return new Error(`Unsupported content type${type ? ` (${type})` : ''} at ${url}: WebFetch reads text formats only (HTML, Markdown, plain text, JSON, XML, source code). For a PDF or an image, download it with a shell command (curl -L -o <file> "<url>") and read the file with Read, which shows PDF pages and images; a PDF can also be opened in the built-in browser (BrowserNavigate) when it is available.`)
  }
  if (/volumineuse|trop grande|too large/i.test(message)) return new Error(`The page at ${url} is larger than 2 MB and cannot be fetched. Look for a smaller page (a specific section, the raw file, or an API endpoint).`)
  if (/redirections/i.test(message)) return new Error(`Too many redirects (more than 3) for ${url}. Fetch the final URL directly if you know it.`)
  if (/Compression/i.test(message)) return new Error(`The server at ${url} uses an unsupported compression. Try another source.`)
  if (/URL invalide|Seules les URL/i.test(message)) return new Error(`Invalid URL ${url}. Give a fully-formed http(s) URL without credentials.`)
  return new Error(`Could not fetch ${url}: ${message}. Check the URL or try another source.`)
}

function searchError(err, signal) {
  if (signal?.aborted) return signal.reason
  const message = String(err?.message || err).trim()
  if (/manquant|missing|Complétez/i.test(message)) return new Error(`Web search is not configured: ${message} The user must complete the search provider settings (Settings · Tools).`)
  if (/Aucun moteur/i.test(message)) return new Error(`No search engine answered (${message}). Retry later with different words, or fetch a known documentation URL directly with WebFetch.`)
  return new Error(`Web search failed: ${message} Retry with different words, or fetch a known URL directly with WebFetch.`)
}

// --- contenu d'une réponse -------------------------------------------------------------------

function looksLikeHtml(text) {
  return /^\s*(<!doctype html|<html[\s>]|<head[\s>]|<body[\s>])/i.test(text)
}

function titleFromUrl(href) {
  try {
    const u = new URL(href)
    const last = decodeURIComponent(u.pathname.split('/').filter(Boolean).pop() || '')
    return last ? `${last} (${u.hostname})` : u.hostname
  } catch { return href }
}

/** Réponse HTTP → { title, content } en Markdown ou texte brut. */
function toDocument({ text, type, url }) {
  const body = String(text || '').replace(/^\uFEFF/, '')
  const bad = (body.match(/\uFFFD/g) || []).length
  if (body.includes('\u0000') || bad > Math.max(8, body.length / 100)) {
    throw new Error(`The URL ${url} returned binary content${type ? ` (${type})` : ''}, which WebFetch cannot read. Look for an HTML or text version of the document.`)
  }
  const kind = (type || '').toLowerCase()
  if (kind === 'text/html' || kind === 'application/xhtml+xml' || ((!kind || kind === 'application/octet-stream') && looksLikeHtml(body))) {
    const { title, markdown } = htmlToMarkdown(body, { url })
    if (!markdown.trim()) {
      const err = new Error(`No readable text in ${url}: the page is probably rendered by JavaScript. Try another source (documentation site, raw file on GitHub, an API URL).`)
      err.jsRendered = true
      throw err
    }
    return { title: title || titleFromUrl(url), content: markdown, html: true }
  }
  let content = body.replace(/\r\n?/g, '\n')
  let json = null
  if (/json/.test(kind) || /^\s*[[{]/.test(content)) {
    try {
      const data = JSON.parse(content)
      json = { items: Array.isArray(data) ? data.length : null }
      // JSON minifié : indenté pour être lisible et découpable.
      if (content.length < 500000 && content.split('\n').length < 5) content = JSON.stringify(data, null, 2)
    } catch { /* pas du JSON valide : laissé tel quel */ }
  }
  if (!content.trim()) throw new Error(`The page at ${url} is empty.`)
  const heading = /^#\s+(.+)$/m.exec(content)
  return { title: (/markdown/.test(kind) && heading ? heading[1].trim() : '') || titleFromUrl(url), content: content.trim(), ...(json ? { json } : {}) }
}

function saveFullText(ctx, doc, finalUrl) {
  const session = String(ctx?.sessionId || 'default').replace(/[^\w.-]/g, '_') || 'default'
  const dir = path.join(dataDirOf(ctx), 'code-web', session)
  fs.mkdirSync(dir, { recursive: true })
  const file = path.join(dir, `${crypto.randomUUID()}.md`)
  fs.writeFileSync(file, `URL: ${finalUrl}\nTitle: ${doc.title}\n\n${doc.content}\n`)
  return file
}

function cutAtLine(text, limit) {
  if (text.length <= limit) return text
  const nl = text.lastIndexOf('\n', limit)
  return text.slice(0, nl > limit * 0.6 ? nl : limit)
}

async function fetchDocument(url, ctx) {
  const key = `${ctx?.sessionId || ''} ${url}`
  const hit = cache.get(key)
  if (hit && Date.now() - hit.at < CACHE_TTL_MS && (!hit.file || fs.existsSync(hit.file))) return hit
  let response
  try {
    response = await network.requestText(url, {
      signal: ctx?.signal,
      types: FETCH_TYPES,
      timeout: FETCH_TIMEOUT_MS,
      headers: { 'User-Agent': USER_AGENT, Accept: 'text/markdown, text/html;q=0.9, text/plain;q=0.8, application/json;q=0.7, */*;q=0.5' },
    })
  } catch (err) {
    throw fetchError(err, url, ctx?.signal)
  }
  const finalUrl = response.url || url
  const doc = toDocument({ text: response.text, type: response.type, url: finalUrl })
  const entry = { at: Date.now(), finalUrl, type: response.type, ...doc, file: saveFullText(ctx, doc, finalUrl) }
  cache.set(key, entry)
  if (cache.size > CACHE_SIZE) cache.delete(cache.keys().next().value)
  return entry
}

// --- WebSearch --------------------------------------------------------------------------------

function normalizeDomain(value) {
  let d = String(value || '').trim().toLowerCase()
  d = d.replace(/^[a-z][a-z0-9+.-]*:\/\//, '').replace(/^\*?\./, '').replace(/^www\./, '')
  d = d.split(/[/?#:]/)[0]
  return /^[a-z0-9.-]+\.[a-z0-9-]+$|^[a-z0-9-]+$/.test(d) ? d : ''
}

function domainList(value) {
  if (value === undefined || value === null) return []
  const list = Array.isArray(value) ? value : String(value).split(/[\s,;]+/)
  return [...new Set(list.map(normalizeDomain).filter(Boolean))]
}

const inDomain = (host, domain) => host === domain || host.endsWith(`.${domain}`)

function filterResults(results, allowed, blocked) {
  return results.filter((r) => {
    const host = domainOf(r.url)
    if (!host) return false
    if (blocked.some((d) => inDomain(host, d))) return false
    return !allowed.length || allowed.some((d) => inDomain(host, d))
  })
}

function oneLine(value, max) {
  const s = String(value || '').replace(/\s+/g, ' ').trim()
  return s.length > max ? `${s.slice(0, max - 1).trimEnd()}…` : s
}

const SEARCH_NEXT = 'These are leads, not evidence: read the relevant pages with WebFetch before relying on details, and cite them as Markdown links.'

const WEB_SEARCH_DESCRIPTION = `Searches the web and returns the top results (title, URL, snippet) with the search provider configured in HectorLLM.
- Use it for information that changes or that you may not know: library versions, recent APIs, error messages, release notes, current events.
- Results are leads, not evidence: read the relevant pages with WebFetch before relying on details, and cite them as Markdown links [title](url).
- Domain filtering: allowed_domains keeps only results from those sites (e.g. ["docs.python.org"]); blocked_domains removes sites.
- Write short keyword queries. Account for today's date given in <env>: when the user wants the latest information, search for the current year, not a past one.
- If nothing relevant comes back, search again with different words (a synonym, the other language, the official product name); never repeat the same query.`

// En deçà, une page « vide » : sans doute construite par JavaScript (navigateur intégré).
const THIN_PAGE_CHARS = 400

const WEB_FETCH_DESCRIPTION = `Fetches a public web page and returns its content as Markdown.
- Takes a URL and an optional prompt describing what you are looking for in the page.
- HTML is converted to Markdown (navigation, scripts and page chrome removed); text, Markdown, JSON and source files are returned as is.
- HTTP URLs are upgraded to HTTPS. GitHub/GitLab file URLs (github.com/<owner>/<repo>/blob/...) are fetched as raw files.
- At most ${FETCH_LIMIT} characters are returned. When the page is longer and a prompt is given, the sections most relevant to the prompt are selected; the full text is always saved to a local file that you can read with Read (offset/limit) to see the rest.
- Only public websites are reachable: for a local server use Bash (curl), for local files use Read.
- WebFetch reads the HTML the server sends, without running JavaScript: a page built by JavaScript can come back nearly empty or as a placeholder. Open such a page in the built-in browser (BrowserNavigate) when it is available.
- The URL must be fully formed. Only fetch URLs given by the user or found in tool results (e.g. WebSearch); never guess URLs.
- Pages fetched in the last 15 minutes are served from a cache, so fetching the same URL again with another prompt is cheap.
- This tool is read-only. Cite the pages you use as Markdown links [title](url).`

const WebSearch = {
  name: 'WebSearch',
  label: 'Recherche web',
  kind: 'web',
  readOnly: true,
  description: WEB_SEARCH_DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      query: { type: 'string', minLength: 2, description: 'The search query to use (keywords).' },
      allowed_domains: { type: 'array', items: { type: 'string' }, description: 'Only include search results from these domains (e.g. ["developer.mozilla.org"]).' },
      blocked_domains: { type: 'array', items: { type: 'string' }, description: 'Never include search results from these domains.' },
    },
    required: ['query'],
    additionalProperties: false,
  },
  aliases: {
    q: 'query', search: 'query', search_query: 'query', searchQuery: 'query', keywords: 'query', text: 'query', prompt: 'query',
    domains: 'allowed_domains', allowed: 'allowed_domains', include_domains: 'allowed_domains', allowedDomains: 'allowed_domains', site: 'allowed_domains', sites: 'allowed_domains',
    blocked: 'blocked_domains', exclude_domains: 'blocked_domains', excluded_domains: 'blocked_domains', blockedDomains: 'blocked_domains',
  },
  normalize(args) {
    if (!args || typeof args !== 'object') return args
    const out = { ...args }
    if (typeof out.query === 'string') out.query = out.query.trim()
    for (const key of ['allowed_domains', 'blocked_domains']) {
      if (out[key] === null || out[key] === '') delete out[key]
      else if (typeof out[key] === 'string') out[key] = domainList(out[key])
    }
    return out
  },
  enabled(env) {
    const settings = env?.settings || {}
    if (settings.code?.webSearch === false) return false
    try { return !require('../../tools/searchProviders').missingConfiguration(settings.tools || {}) } catch { return false }
  },
  async execute(input, ctx) {
    const args = WebSearch.normalize(input) || {}
    const query = String(args.query || '').trim()
    if (query.length < 2) throw new Error('The query is too short: give at least 2 characters of keywords.')
    const allowed = domainList(args.allowed_domains)
    const blocked = domainList(args.blocked_domains)
    const search = async (q) => {
      try { return await network.webSearch({ query: q }, { settings: ctx?.settings || {}, signal: ctx?.signal }) } catch (err) { throw searchError(err, ctx?.signal) }
    }
    const found = await search(query)
    let results = filterResults(found.results || [], allowed, blocked)
    let usedQuery = query
    if (!results.length && allowed.length === 1 && (found.results || []).length) {
      // Aucun résultat du domaine demandé : on le cible explicitement.
      usedQuery = `${query} site:${allowed[0]}`
      try {
        results = filterResults((await search(usedQuery)).results || [], allowed, blocked)
      } catch (err) {
        if (ctx?.signal?.aborted) throw err
      }
    }
    results = results.slice(0, 10).map((r) => ({ title: oneLine(r.title || r.url, 200), url: r.url, snippet: oneLine(r.snippet, 400) }))
    const display = { query, results }
    if (!results.length) {
      const scope = allowed.length ? ` from ${allowed.join(', ')}` : ''
      return {
        output: `No results found${scope} for "${usedQuery}".\n\nSearch again with different words: a synonym, the other language, the official product name, the year${allowed.length ? ', or without allowed_domains' : ''}.`,
        display,
      }
    }
    const lines = results.map((r, i) => {
      const title = r.title.replace(/[[\]]/g, '')
      return `${i + 1}. [${title}](${r.url})${r.snippet ? `\n   ${r.snippet}` : ''}`
    })
    return { output: `Web search results for "${usedQuery}":\n\n${lines.join('\n')}\n\n${SEARCH_NEXT}`, display }
  },
}

// --- WebFetch ---------------------------------------------------------------------------------

function fetchTarget(input) {
  try {
    const url = normalizeFetchUrl(input?.url)
    return { url, domain: hostOf(url) }
  } catch {
    const raw = String(input?.url ?? '')
    return { url: raw, domain: hostOf(raw) }
  }
}

const WebFetch = {
  name: 'WebFetch',
  label: 'Lecture web',
  kind: 'web',
  readOnly: true,
  description: WEB_FETCH_DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      url: { type: 'string', description: 'The URL to fetch content from (fully formed, http or https).' },
      prompt: { type: 'string', description: 'What you are looking for in the page. Used to select the most relevant sections when the page is long.' },
    },
    required: ['url'],
    additionalProperties: false,
  },
  aliases: {
    link: 'url', uri: 'url', href: 'url', page: 'url', address: 'url', website: 'url', source: 'url',
    query: 'prompt', question: 'prompt', instructions: 'prompt', task: 'prompt', focus: 'prompt', what: 'prompt', information: 'prompt',
  },
  normalize(args) {
    if (!args || typeof args !== 'object') return args
    const out = { ...args }
    if (typeof out.url === 'string') out.url = out.url.trim()
    if (out.prompt === null || (typeof out.prompt === 'string' && !out.prompt.trim())) delete out.prompt
    return out
  },
  enabled: (env) => env?.settings?.code?.webFetch !== false,
  target: (input) => fetchTarget(input),
  async prepare(input, ctx) {
    let url
    try {
      url = normalizeFetchUrl(input?.url)
    } catch (err) {
      throw localAddressError(err, input?.url, ctx)
    }
    return { preview: { type: 'fetch', url, domain: hostOf(url) }, state: { url } }
  },
  async execute(input, ctx, prepared) {
    const args = WebFetch.normalize(input) || {}
    const url = prepared?.state?.url || normalizeFetchUrl(args.url)
    const prompt = typeof args.prompt === 'string' ? args.prompt.trim() : ''
    let doc
    try {
      doc = await fetchDocument(url, ctx)
    } catch (err) {
      // Page construite par JavaScript : le navigateur intégré la montre telle quelle.
      if (err?.jsRendered && ctx?.toolset?.byName?.BrowserNavigate) {
        throw new Error(`No readable text in ${url}: the page is built by JavaScript, which WebFetch does not run. Next: open it in the built-in browser with BrowserNavigate {"url": "${url}"}, then read it with BrowserPageText or BrowserReadPage.`)
      }
      throw localAddressError(err, args.url, ctx)
    }
    const total = doc.content.length
    let body = doc.content
    let selected = false
    if (total > FETCH_LIMIT) {
      // Le fichier sauvegardé commence par « URL: », « Title: » et une ligne vide.
      if (prompt) ({ text: body, selected } = selectRelevant(doc.content, prompt, { budget: FETCH_LIMIT, head: HEAD_CHARS, lineOffset: 3 }))
      else {
        body = cutAtLine(doc.content, FETCH_LIMIT)
        const shown = body.split('\n').length
        const all = doc.content.split('\n').length
        if (all > shown) body += `\n\n[… lines ${shown + 4}–${all + 3} of the saved file omitted (${all - shown} lines) …]`
      }
    }
    const citeTitle = oneLine(doc.title.replace(/[[\]]/g, ''), 80) || hostOf(doc.finalUrl)
    const cite = `Cite this page as [${citeTitle}](${doc.finalUrl}).`
    const redirected = hostOf(doc.finalUrl) !== hostOf(url) ? `Redirected from: ${url}\n` : ''
    let note = body.length < total
      ? `(Showing ${body.length} of ${total} characters${selected ? ', selected for your prompt' : ''}. The full text is saved at ${doc.file}: use Read with offset to see the rest.) ${cite}`
      : `(Complete page: ${total} characters, also saved at ${doc.file}.) ${cite}`
    // JSON coupé : les éléments absents de l'extrait existent quand même (une liste de versions
    // coupée au milieu fait croire que la dernière montrée est la dernière tout court).
    if (doc.json && body.length < total) {
      note += `\nThis is JSON${doc.json.items != null ? ` (a list of ${doc.json.items} elements)` : ''} and only parts of it are shown: the elements in the omitted lines are not in this excerpt, so do not conclude from it which entries exist or which is the latest. Search the whole file with Grep on ${doc.file} (or read the omitted lines with Read).`
    }
    // Très peu de texte dans une page HTML : page construite par JavaScript ou page d'attente.
    // Pas pour une réponse JSON ou texte, courte par nature (essai n° 60 du 18 déc. 2026 : un
    // taux de change de 94 caractères signalé comme page JavaScript).
    if (doc.html && total < THIN_PAGE_CHARS && ctx?.toolset?.byName?.BrowserNavigate) {
      note += `\nLittle text came back: the page may be built by JavaScript or show a placeholder. Next: open it in the built-in browser with BrowserNavigate {"url": "${doc.finalUrl}"} to see it as a person would.`
    }
    return {
      output: `URL: ${doc.finalUrl}\n${redirected}Title: ${doc.title}\n\n${body}\n\n${note}`,
      display: { url: args.url ?? url, finalUrl: doc.finalUrl, title: doc.title, characters: total, file: doc.file },
    }
  },
}

const tools = [WebSearch, WebFetch]

module.exports = { tools, WebSearch, WebFetch, htmlToMarkdown, selectRelevant, normalizeFetchUrl, setNetwork, FETCH_TYPES }
