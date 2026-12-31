'use strict'

const http = require('node:http')
const https = require('node:https')
const zlib = require('node:zlib')
const dns = require('node:dns/promises')
const ipaddr = require('ipaddr.js')
const { lazy } = require('../lazy')
const cheerio = lazy(() => require('cheerio'))
const { searchWeb } = require('./engines')
const { resolveProvider, missingConfiguration, searchThroughProvider } = require('./searchProviders')

const MAX_BYTES = 2 * 1024 * 1024

// En deçà, une page HTML est « presque vide » : sans doute construite par JavaScript, ou page
// d'attente. Seuil commun avec WebFetch d'Hector Code.
const THIN_PAGE_CHARS = 400

const isHtml = (type) => type === 'text/html' || type === 'application/xhtml+xml'

// Formats lisibles par défaut (outils du chat). Un appelant peut en accepter
// d'autres avec l'option `types` : type exact, ou « famille/* » (ex. text/*).
const DEFAULT_TYPES = ['text/html', 'application/xhtml+xml', 'text/plain', 'application/json']

function acceptsType(type, types = DEFAULT_TYPES) {
  return types.some((t) => t === type || (t.endsWith('/*') && type.startsWith(t.slice(0, -1))))
}

function parseUrl(value) {
  let url
  try { url = new URL(value) } catch { throw new Error('URL invalide.') }
  if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password) {
    throw new Error('Seules les URL HTTP(S) sans identifiants sont acceptées.')
  }
  return url
}

function isPublicAddress(address) {
  try {
    let ip = ipaddr.parse(address)
    if (ip.kind() === 'ipv6' && ip.isIPv4MappedAddress()) ip = ip.toIPv4Address()
    return ip.range() === 'unicast'
  } catch { return false }
}

function abortable(promise, signal) {
  signal.throwIfAborted()
  return new Promise((resolve, reject) => {
    const abort = () => reject(signal.reason)
    signal.addEventListener('abort', abort, { once: true })
    promise.then(resolve, reject).finally(() => signal.removeEventListener('abort', abort))
  })
}

// Résolution vérifiée ET épinglée sur la connexion : pas de seconde résolution
// DNS entre le contrôle d'adresse et l'envoi. Chaque redirection est recontrôlée.
// Seule l'origine SearXNG configurée par l'utilisateur peut être locale.
async function requestText(value, { signal, trustedOrigin, lookup = dns.lookup, method = 'GET', form, json, headers, timeout = 15000, types } = {}) {
  const deadline = AbortSignal.timeout(timeout)
  const combined = signal ? AbortSignal.any([signal, deadline]) : deadline
  let url = parseUrl(value)
  let verb = form || json ? 'POST' : method
  let body = form ? new URLSearchParams(form).toString() : json ? JSON.stringify(json) : null
  const contentType = json ? 'application/json' : 'application/x-www-form-urlencoded'
  for (let redirects = 0; redirects <= 3; redirects++) {
    combined.throwIfAborted()
    const hostname = url.hostname.replace(/^\[|\]$/g, '')
    const addresses = await abortable(lookup(hostname, { all: true }), combined)
    if (!addresses.length) throw new Error('Adresse du site introuvable.')
    if (url.origin !== trustedOrigin && addresses.some(({ address }) => !isPublicAddress(address))) {
      throw new Error('La lecture web est limitée aux sites publics (adresses locales et privées interdites).')
    }
    const result = await new Promise((resolve, reject) => {
      const req = (url.protocol === 'https:' ? https : http).request(url, {
        method: verb,
        signal: combined,
        agent: false,
        lookup: (_host, options, cb) => options.all
          ? cb(null, addresses)
          : cb(null, addresses[0].address, addresses[0].family),
        headers: {
          'User-Agent': 'HectorLLM/0.1 (web tools)',
          Accept: 'text/html, text/plain, application/json;q=0.9',
          ...headers,
          'Accept-Encoding': 'gzip, deflate, br',
          ...(body === null ? {} : { 'Content-Type': contentType, 'Content-Length': Buffer.byteLength(body) }),
        },
      }, (res) => {
        if ([301, 302, 303, 307, 308].includes(res.statusCode)) {
          res.destroy()
          return resolve({ redirect: res.headers.location, status: res.statusCode })
        }
        if (res.statusCode < 200 || res.statusCode >= 300) {
          res.destroy()
          return reject(new Error(`Le site a répondu HTTP ${res.statusCode}.`))
        }
        const type = (res.headers['content-type'] || '').split(';')[0].trim().toLowerCase()
        if (!acceptsType(type, types)) {
          res.destroy()
          // Avec une liste explicite, le type reçu est nommé : l'appelant peut l'expliquer.
          return reject(new Error(types
            ? `Format non pris en charge (${type || 'type inconnu'}).`
            : 'Format non pris en charge : utilisez une page HTML ou du texte.'))
        }
        // La limite porte sur les octets décompressés : compter le corps compressé
        // laisserait une archive minuscule se déplier en gigaoctets.
        const encoding = (res.headers['content-encoding'] || '').split(',')[0].trim().toLowerCase()
        const decoder = { gzip: zlib.createGunzip, deflate: zlib.createInflate, br: zlib.createBrotliDecompress }[encoding]
        if (encoding && !decoder) {
          res.destroy()
          return reject(new Error(`Compression non prise en charge (${encoding}).`))
        }
        const stream = decoder ? res.pipe(decoder()) : res
        const overflow = () => {
          reject(new Error('Page trop volumineuse (maximum 2 Mo).'))
          res.destroy()
        }
        let raw = 0
        let size = 0
        const chunks = []
        if (decoder) res.on('data', (chunk) => { raw += chunk.length; if (raw > MAX_BYTES) overflow() })
        stream.on('data', (chunk) => {
          size += chunk.length
          if (size > MAX_BYTES) overflow()
          else chunks.push(chunk)
        })
        stream.on('error', reject)
        res.on('error', reject)
        res.on('aborted', () => reject(new Error('Lecture de la page interrompue.')))
        stream.on('end', () => resolve({ text: Buffer.concat(chunks).toString('utf8'), type, url: url.href }))
      })
      req.on('error', reject)
      if (body === null) req.end()
      else req.end(body)
    })
    if (result.text !== undefined) return result
    if (!result.redirect) throw new Error('Redirection sans destination.')
    url = parseUrl(new URL(result.redirect, url).href)
    // 307/308 rejouent la requête telle quelle ; 301/302/303 la ramènent à un GET nu.
    if (![307, 308].includes(result.status)) { verb = 'GET'; body = null }
  }
  throw new Error('Trop de redirections (maximum 3).')
}

function extractPage({ text, type, url }, { full = false } = {}) {
  let title = url
  let content = text
  const links = []
  if (isHtml(type)) {
    const $ = cheerio().load(text)
    title = $('title').first().text().trim() || url
    $('script, style, noscript, nav, footer, header, aside, form, iframe, svg, [hidden], [aria-hidden="true"]').remove()
    $('a[href]').slice(0, 200).each((_i, element) => {
      try { links.push({ title: $(element).text().trim().slice(0, 150), url: parseUrl(new URL($(element).attr('href'), url).href).href }) } catch { /* non-web link */ }
    })
    $('br').replaceWith('\n')
    $('p, h1, h2, h3, h4, li, div, section, tr').append('\n')
    const main = $('main, article, [role="main"]').first()
    content = (main.length ? main : $('body')).text()
  }
  content = content.replace(/[ \t]+/g, ' ').replace(/ *\n */g, '\n').replace(/\n{3,}/g, '\n\n').trim()
  if (!content) throw Object.assign(new Error('Aucun texte lisible dans cette page. Le site peut nécessiter JavaScript.'), { jsRendered: isHtml(type) })
  return { title: title.slice(0, 300), url, content: full ? content : content.slice(0, 10000), links, truncated: !full && content.length > 10000 }
}

function collectUrls(value, urls = new Set()) {
  if (typeof value === 'string') {
    for (const match of value.matchAll(/https?:\/\/[^\s<>"'`\\]+/g)) {
      try { const u = parseUrl(match[0].replace(/[),.;\]}]+$/, '')); u.hash = ''; urls.add(u.href) } catch { /* texte non URL */ }
    }
  } else if (Array.isArray(value)) value.forEach((v) => collectUrls(v, urls))
  else if (value && typeof value === 'object') Object.values(value).forEach((v) => collectUrls(v, urls))
  return urls
}

async function webFetch({ url }, context) {
  const target = parseUrl(url); target.hash = ''
  if (!require('./urlTrust').canOpen(target.href, context)) throw new Error('Cette URL n’est pas encore apparue dans la conversation : ni l’utilisateur, ni une recherche, ni une page lue ne l’a donnée telle quelle (une adresse que vous avez écrite, assemblée ou notée ne compte pas). Ensuite : retrouvez-la avec une recherche web, ou demandez à l’utilisateur de la coller dans son message.')
  const page = await requestText(url, { signal: context.signal })
  // Le navigateur intégré n'est nommé que s'il est appelable dans ce tour : réglage actif, outil
  // présent (la recherche approfondie n'a que les outils web) et utilisateur là pour donner son
  // accord (pas dans une tâche planifiée).
  const browser = !context.scheduled && context.canUse?.('browser_navigate') === true
  let result
  try {
    result = extractPage(page, { full: true })
  } catch (err) {
    if (!err.jsRendered || !browser) throw err
    throw new Error(`Aucun texte lisible dans cette page : elle est sans doute construite par JavaScript, que web_fetch n’exécute pas. Ensuite : ouvrez-la dans le navigateur intégré avec browser_navigate {"url": "${page.url}"}, puis lisez-la avec browser_page_text.`)
  }
  if (context.conversationId) {
    const { saveArtifact } = require('./storage')
    result.file = saveArtifact(context.conversationId, `web/${require('node:crypto').randomUUID()}.txt`, result.content)
  }
  result.totalCharacters = result.content.length
  result.truncated = result.content.length > 16000
  result.content = result.content.slice(0, 16000)
  const thin = browser && isHtml(page.type) && result.totalCharacters < THIN_PAGE_CHARS
  const next = fetchNext(result, context.promptProfile, { thin })
  if (next) result.next = next
  return result
}

// L'étape suivante est écrite dans le résultat lui-même : c'est ce que le modèle a
// sous les yeux au moment de décider, bien plus que le prompt système du début.
// Gros modèle (profile 'large', utils/modelSize) : seulement ce qu'il ne peut pas deviner (texte
// coupé, chemin du texte complet), sans étape dictée.
// `thin` : page HTML presque vide, et navigateur intégré appelable. « Complete page text » ferait
// croire que la page a été lue. L'ouverture reste conditionnelle : une page peut être courte par
// nature, et l'ouvrir demande l'accord de l'utilisateur.
function fetchNext({ truncated, totalCharacters, file, url, title }, profile = null, { thin = false } = {}) {
  const little = `Little text came back (${totalCharacters} characters): the page may be built by JavaScript, which web_fetch does not run, or show a placeholder.`
  if (profile === 'large') {
    if (thin) return `${little} The built-in browser (browser_navigate) shows it as a person would see it.`
    if (!truncated) return ''
    return `Only the first 16000 of ${totalCharacters} characters are shown.` + (file ? ` The complete text is saved at "${file.path}" (readable with view).` : '')
  }
  // La citation est livrée prête à coller : demander « cite la source » ne suffit pas
  // à un petit modèle, lui donner le lien Markdown exact, si.
  const label = String(title || '').replace(/[[\]]/g, '').trim() || new URL(url).hostname
  const cite = `In your answer, cite this page with the Markdown link [${label.slice(0, 80)}](${url}) next to the facts taken from it.`
  if (thin) return `${little} If what you need is not in this text, open the page in the built-in browser with browser_navigate {"url": "${url}"}, then read it with browser_page_text. ${cite}`
  if (!truncated) return `Complete page text. ${cite} If the question depends on details this page does not settle, read another result or search again with different words.`
  return `Only the first 16000 of ${totalCharacters} characters are shown.`
    + (file ? ` The complete text is saved at "${file.path}": call view with that path and a start_line to keep reading if the part you need is missing.` : '')
    + ` ${cite}`
}

// Sans cette ligne, dix extraits ressemblent à une réponse : le modèle cite et s'arrête. Un gros
// modèle n'en reçoit pas (null : champ omis).
function searchNext(results, profile = null) {
  if (profile === 'large') return null
  if (!results.length) return 'No usable result. Search again with different words: a synonym, the other language, the official product name, the year.'
  if (results.length < 3) return 'Few leads. Read the relevant ones with web_fetch, then search again with different words before concluding.'
  return 'These are leads, not evidence. Read the two or three most relevant URLs with web_fetch before answering; search again with different words if none fits, never with this same query. Cite only pages you have read.'
}

function searxngEndpoint(configured, extra = {}) {
  const base = parseUrl(configured)
  const url = new URL(base.href)
  url.pathname = url.pathname.replace(/\/$/, '').replace(/\/search$/, '') + '/search'
  url.search = ''
  url.searchParams.set('q', extra.q)
  url.searchParams.set('format', 'json')
  if (extra.categories) url.searchParams.set('categories', extra.categories)
  return { url, origin: base.origin }
}

async function searxngSearch(query, configured, signal) {
  const { url, origin } = searxngEndpoint(configured, { q: query })
  const response = await requestText(url.href, { signal, trustedOrigin: origin })
  let data
  try { data = JSON.parse(response.text) } catch {
    throw new Error('SearXNG doit autoriser le format JSON dans search.formats de settings.yml.')
  }
  if (!Array.isArray(data.results)) throw new Error('Réponse SearXNG invalide : résultats manquants.')
  const results = data.results.filter((r) => {
    try { parseUrl(r.url); return true } catch { return false }
  }).slice(0, 10).map((r) => ({
    title: String(r.title || r.url).slice(0, 300),
    url: parseUrl(r.url).href,
    snippet: cheerio().load(String(r.content || '')).text().slice(0, 900),
  }))
  return { query, results }
}

// Passerelle réseau commune : moteurs et fournisseurs décrivent la requête, les
// garde-fous (adresses publiques uniquement, DNS épinglé, taille et délai bornés)
// restent ici. `trustedOrigin` n'est ouvert que pour un SearXNG choisi par l'utilisateur.
// Une page de résultats répond en une seconde ou deux ; au-delà de sept, le moteur
// est indisponible et l'attendre ne fait que retarder ceux qui répondent.
const fetchThroughGuards = (request, signal) => requestText(request.url, {
  signal, method: request.method, form: request.form, json: request.json,
  headers: request.headers, trustedOrigin: request.trustedOrigin, timeout: 7000,
})

async function webSearch({ query }, { settings, signal, promptProfile }) {
  // Interrogé à vide, un moteur ne refuse pas : il rend sa page d'accueil, dont les
  // actualités du jour ressemblent à s'y méprendre à des résultats de recherche.
  if (!query?.trim() || query.trim().length < 2) throw new Error('Requête de recherche vide : précisez les mots-clés.')
  const tools = settings?.tools || {}
  const provider = resolveProvider(tools)
  const missing = missingConfiguration(tools)
  if (missing) throw new Error(`${missing} Complétez les réglages ou revenez aux moteurs intégrés.`)

  if (provider === 'searxng') {
    const found = await searxngSearch(query, tools.searxngUrl.trim(), signal)
    return withNext({ ...found }, searchNext(found.results, promptProfile))
  }
  if (provider !== 'builtin') {
    const results = await searchThroughProvider({
      id: provider, query, limit: 10, tools, fetchText: fetchThroughGuards, signal,
    })
    if (!results.length) throw new Error('Le fournisseur de recherche n’a renvoyé aucun résultat.')
    return withNext({ query, results, engines: [provider] }, searchNext(results, promptProfile))
  }
  const found = await searchWeb({ query, limit: 10, signal, fetchText: fetchThroughGuards })
  return withNext({ query: found.query, results: found.results, engines: found.engines }, searchNext(found.results, promptProfile))
}

function withNext(result, next) {
  if (next) result.next = next
  return result
}

const IMAGE_UA = { 'User-Agent': 'HectorLLM/0.1 (assistant de bureau local)', Accept: 'application/json' }

// Deux banques ouvertes, sans clé ni compte : Openverse agrège des images sous licence
// explicite, Commons prend le relais quand elle ne rend rien.
async function openverseImages(query, signal) {
  const url = `https://api.openverse.org/v1/images/?page_size=5&q=${encodeURIComponent(query)}`
  const data = JSON.parse((await requestText(url, { signal, headers: IMAGE_UA })).text)
  return (data.results || []).map((r) => ({
    title: String(r.title || '').slice(0, 300),
    url: r.foreign_landing_url || r.url,
    image: r.url,
    thumbnail: r.thumbnail || r.url,
    license: [r.license, r.license_version].filter(Boolean).join(' ').toUpperCase() || undefined,
  }))
}

async function commonsImages(query, signal) {
  const url = 'https://commons.wikimedia.org/w/api.php?action=query&format=json&generator=search&gsrnamespace=6'
    + `&gsrlimit=5&prop=imageinfo&iiprop=url&iiurlwidth=800&gsrsearch=${encodeURIComponent(query)}`
  const data = JSON.parse((await requestText(url, { signal, headers: IMAGE_UA })).text)
  return Object.values(data.query?.pages || {}).map((page) => ({
    title: String(page.title || '').replace(/^File:/, '').slice(0, 300),
    url: `https://commons.wikimedia.org/wiki/${encodeURIComponent(String(page.title).replace(/ /g, '_'))}`,
    image: page.imageinfo?.[0]?.url,
    thumbnail: page.imageinfo?.[0]?.thumburl || page.imageinfo?.[0]?.url,
    license: 'Wikimedia Commons',
  }))
}

// Les fournisseurs d'API web ne servent pas tous d'images : hors SearXNG, la
// recherche d'images garde ses banques ouvertes quel que soit le fournisseur choisi.
async function imageSearch({ query }, { settings, signal }) {
  const tools = settings?.tools || {}
  let images
  if (resolveProvider(tools) === 'searxng' && tools.searxngUrl?.trim()) {
    const { url, origin } = searxngEndpoint(tools.searxngUrl.trim(), { q: query, categories: 'images' })
    const data = JSON.parse((await requestText(url.href, { signal, trustedOrigin: origin })).text)
    images = (data.results || []).map((r) => ({ title: String(r.title || '').slice(0, 300), url: r.url, image: r.img_src, thumbnail: r.thumbnail_src || r.img_src }))
  } else {
    images = await openverseImages(query, signal).catch(() => [])
    if (!images.length) images = await commonsImages(query, signal)
  }
  const usable = images.filter((image) => {
    try { parseUrl(image.image); parseUrl(image.url); return true } catch { return false }
  }).slice(0, 5)
  if (!usable.length) throw new Error('Aucune image trouvée pour cette requête.')
  return { query, images: usable }
}

module.exports = { parseUrl, isPublicAddress, acceptsType, requestText, extractPage, webFetch, webSearch, imageSearch, collectUrls, searchNext, fetchNext, THIN_PAGE_CHARS }
