'use strict'

// Méta-moteur intégré : la recherche web n'exige ni clé d'API, ni compte, ni instance
// à héberger. Plusieurs moteurs publics sont interrogés en parallèle sur les mêmes
// pages HTML qu'un navigateur reçoit, puis leurs classements sont fusionnés. Aucun
// moteur n'est indispensable : celui qui bloque, ralentit ou change de gabarit est
// mis en quarantaine et les autres répondent à sa place. La redondance tient ici lieu
// de disponibilité — c'est le seul moyen d'être stable sans contrat d'API.

const { lazy } = require('../lazy')
const cheerio = lazy(() => require('cheerio'))

const PER_ENGINE = 12
const PER_DOMAIN = 2
const RRF_K = 60
const CACHE_TTL = 5 * 60 * 1000
const CACHE_MAX = 40
const BACKOFF = [2, 5, 15, 60].map((minutes) => minutes * 60 * 1000)
// Interroger tous les moteurs à chaque requête est le moyen le plus sûr de se faire
// bloquer par tous : on avance par vagues de deux index distincts et l'on s'arrête dès
// que la moisson suffit.
const WAVE = 2
const ENOUGH = 8

// Les pages de résultats publiques renvoient 403 à un client qui n'annonce pas un
// navigateur ; l'en-tête est donc celui d'un navigateur courant, sans autre artifice.
const USER_AGENT = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36'
const HTML_HEADERS = {
  'User-Agent': USER_AGENT,
  Accept: 'text/html,application/xhtml+xml;q=0.9,*/*;q=0.8',
  'Accept-Language': 'fr-FR,fr;q=0.9,en-US;q=0.8,en;q=0.7',
}

const TRACKING = /^(utm_|fbclid|gclid|msclkid|mc_[ce]id|igshid|yclid|dclid|_ga$|ref$|ref_src$|spm$|si$)/i

// Clé de rapprochement entre moteurs : deux moteurs qui citent la même page doivent
// produire la même clé, sans quoi la fusion ne verrait jamais d'accord entre eux.
function canonical(href) {
  const url = new URL(href)
  url.hash = ''
  url.username = ''
  url.password = ''
  url.protocol = 'https:'
  url.hostname = url.hostname.toLowerCase().replace(/^(www|m|mobile|amp)\./, '')
  for (const key of [...url.searchParams.keys()]) if (TRACKING.test(key)) url.searchParams.delete(key)
  url.searchParams.sort()
  if (url.pathname.length > 1 && url.pathname.endsWith('/')) url.pathname = url.pathname.slice(0, -1)
  return url.href.replace(/\?$/, '')
}

// Les moteurs masquent les liens derrière une redirection de mesure : la destination
// réelle est portée par le lien lui-même, inutile de la suivre — et la suivre
// signalerait le clic au moteur.
function unwrap(href, base) {
  const url = new URL(href, base)
  if (!['http:', 'https:'].includes(url.protocol)) throw new Error('Lien non web.')
  for (const key of ['uddg', 'url', 'u3']) {
    const inner = url.searchParams.get(key)
    if (inner && /^https?:\/\//i.test(inner)) return new URL(inner).href
  }
  const bing = url.searchParams.get('u')
  if (bing && /^a1[A-Za-z0-9_-]+$/.test(bing)) {
    const decoded = Buffer.from(bing.slice(2), 'base64url').toString('utf8')
    if (/^https?:\/\//i.test(decoded)) return new URL(decoded).href
  }
  const yahoo = url.pathname.match(/\/RU=([^/]+)\//)
  if (yahoo) {
    const decoded = decodeURIComponent(yahoo[1])
    if (/^https?:\/\//i.test(decoded)) return new URL(decoded).href
  }
  if (/duckduckgo\.com\/y\.js/i.test(url.href)) throw new Error('Annonce.')
  return url.href
}

const clean = (value) => cheerio().load(`<div>${value || ''}</div>`).text().replace(/\s+/g, ' ').trim()

// Mots vides, et surtout mots creux : ce sont eux qui font dérailler un moteur vers
// une définition de dictionnaire, et eux dont la présence dans un résultat ne prouve
// rien. Les écarter suffit à distinguer une vraie réponse d'un contresens.
const STOPWORDS = new Set([
  'dans', 'pour', 'avec', 'sans', 'plus', 'tout', 'tous', 'cette', 'comment', 'pourquoi',
  'quel', 'quelle', 'faire', 'entre', 'chez', 'leur', 'leurs', 'être', 'etre', 'sont',
  'meilleur', 'meilleure', 'meilleurs', 'meilleures', 'nouveau', 'nouveaux', 'nouvel',
  'nouvelle', 'nouvelles', 'facon', 'definition', 'definitions', 'signification',
  // Mots d'intention : ils disent ce qu'on cherche, jamais de quoi il s'agit.
  'prix', 'tarif', 'tarifs', 'cout', 'couts', 'moyen', 'moyenne', 'date', 'dates',
  'liste', 'guide', 'avis', 'price', 'cost', 'average', 'list', 'guide', 'review',
  'about', 'what', 'when', 'where', 'which', 'best', 'from', 'with', 'this', 'that',
  'have', 'does', 'your', 'their', 'meaning', 'definitions', 'newest',
])

// Langue probable de la requête. Sans cette indication, Bing prend une question
// française pour une demande de définition et sert le dictionnaire.
const FRENCH = /[àâçéèêëîïôûùüÿœ]|\b(le|la|les|des|une?|du|dans|pour|quoi|comment|pourquoi|qui|quel|quelle|nouveaux?|nouvelles?|meilleures?|sorties?|prix|avis)\b/i
const isFrench = (query) => FRENCH.test(query)

// Mots porteurs d'une requête, accents et pluriels aplatis pour la comparaison.
function keywords(value) {
  return [...new Set(String(value || '').normalize('NFD').replace(/[̀-ͯ]/g, '').toLowerCase()
    .split(/[^a-z0-9]+/).filter((word) => word.length > 3 && !STOPWORDS.has(word)).map((word) => word.replace(/s$/, '')))]
}
function rows($, selector, base, pick) {
  const results = []
  $(selector).each((_index, element) => {
    try {
      const row = pick($(element), $)
      if (!row?.url || !row.title) return
      results.push({ title: clean(row.title).slice(0, 300), url: unwrap(row.url, base), snippet: clean(row.snippet).slice(0, 900) })
    } catch { /* résultat illisible ou publicité : ignoré, jamais bloquant */ }
  })
  return results
}

// Une page d'anti-robot répond 200 avec un corps vide de résultats : sans ce contrôle,
// un moteur bloqué passerait pour un moteur sans réponse et ne serait jamais écarté.
function refuse(text, marker) {
  if (marker.test(text)) throw new Error('Moteur temporairement bloqué (anti-robot).')
}

// Un moteur = une famille d'index, une requête à construire et un gabarit à lire.
// Ajouter un moteur ne demande de toucher ni à la fusion ni à la quarantaine.
const ENGINES = [
  {
    id: 'duckduckgo', label: 'DuckDuckGo', family: 'duckduckgo', weight: 1,
    build: (query) => ({ url: 'https://html.duckduckgo.com/html/', method: 'POST', form: { q: query }, headers: HTML_HEADERS }),
    extract: (text, url) => {
      refuse(text, /anomaly-modal|unusual traffic|challenge-form/i)
      return rows(cheerio().load(text), 'div.result:not(.result--ad):not(.result--no-result)', url, ($row) => ({
        url: $row.find('a.result__a').first().attr('href'),
        title: $row.find('a.result__a').first().text(),
        snippet: $row.find('.result__snippet').first().text(),
      }))
    },
  },
  {
    id: 'duckduckgo-lite', label: 'DuckDuckGo Lite', family: 'duckduckgo', weight: 0.9,
    build: (query) => ({ url: 'https://lite.duckduckgo.com/lite/', method: 'POST', form: { q: query }, headers: HTML_HEADERS }),
    extract: (text, url) => {
      refuse(text, /anomaly-modal|unusual traffic|challenge-form/i)
      return rows(cheerio().load(text), 'a.result-link', url, ($link) => ({
        url: $link.attr('href'),
        title: $link.text(),
        snippet: $link.closest('tr').next().find('.result-snippet').text(),
      }))
    },
  },
  {
    id: 'bing', label: 'Bing', family: 'bing', weight: 1,
    // setlang/cc ne sont pas cosmétiques : sans eux, « nouveaux parfums … » revient
    // en définitions de dictionnaire du premier mot.
    build: (query) => ({
      url: `https://www.bing.com/search?q=${encodeURIComponent(query)}&form=QBLH`
        + (isFrench(query) ? '&setlang=fr&cc=FR' : '&setlang=en&cc=US'),
      headers: HTML_HEADERS,
    }),
    extract: (text, url) => rows(cheerio().load(text), '#b_results > li.b_algo', url, ($row) => ({
      url: $row.find('h2 a').first().attr('href'),
      title: $row.find('h2').first().text(),
      snippet: $row.find('.b_caption p, .b_algoSlug, p').first().text(),
    })),
  },
  {
    // Yahoo sert l'index de Bing : même famille, donc jamais interrogé en même temps.
    // Il vaut surtout comme relève quand Bing refuse.
    id: 'yahoo', label: 'Yahoo', family: 'bing', weight: 0.8,
    build: (query) => ({ url: `https://search.yahoo.com/search?p=${encodeURIComponent(query)}`, headers: HTML_HEADERS }),
    extract: (text, url) => rows(cheerio().load(text), '#web .algo, ol.searchCenterMiddle > li', url, ($row) => ({
      url: $row.find('h3 a, a[href]').first().attr('href'),
      title: $row.find('h3').first().text(),
      snippet: $row.find('.compText, p').first().text(),
    })),
  },
  {
    // Index tchèque, mais généraliste et multilingue — surtout, il n'emprunte ni à
    // Microsoft ni à DuckDuckGo, et ses liens ne passent pas par une redirection.
    // Ses classes CSS sont hachées et changent : seule la structure h3 > a est sûre.
    id: 'seznam', label: 'Seznam', family: 'seznam', weight: 0.7,
    build: (query) => ({ url: `https://search.seznam.cz/?q=${encodeURIComponent(query)}`, headers: HTML_HEADERS }),
    extract: (text, url) => {
      const $ = cheerio().load(text)
      return rows($, 'h3 > a[href^="http"]', url, ($link) => {
        const card = $link.closest('h3').parent()
        const title = $link.text().replace(/\s+/g, ' ').trim()
        let snippet = ''
        card.find('div, p').each((_index, node) => {
          const candidate = $(node).text().replace(/\s+/g, ' ').trim()
          if (candidate.length > snippet.length && !/^https?:\/\//.test(candidate) && !candidate.includes(title)) snippet = candidate
        })
        return { url: $link.attr('href'), title, snippet }
      })
    },
  },
  {
    // Le seul grand index sans lien avec Microsoft ni DuckDuckGo, mais il coupe très
    // vite : sa quarantaine fera le tri, aucun marqueur ne le devine à l'avance.
    id: 'brave', label: 'Brave Search', family: 'brave', weight: 0.9,
    build: (query) => ({ url: `https://search.brave.com/search?q=${encodeURIComponent(query)}&source=web`, headers: HTML_HEADERS }),
    extract: (text, url) => rows(cheerio().load(text), '#results .snippet[data-type="web"], #results div.snippet', url, ($row) => ({
      url: $row.find('a[href^="http"]').first().attr('href'),
      title: $row.find('.title, .snippet-title').first().text() || $row.find('a[href^="http"]').first().text(),
      snippet: $row.find('.snippet-description, .snippet-content-truncate').first().text(),
    })),
  },
  {
    // Filet de sécurité : une API ouverte, sans clé, qui n'applique pas d'anti-robot.
    // Elle n'est interrogée que si les moteurs généralistes n'ont rien rendu.
    id: 'wikipedia', label: 'Wikipédia', family: 'wikipedia', weight: 0.5, fallback: true,
    build: (query) => ({
      url: `https://${isFrench(query) ? 'fr' : 'en'}.wikipedia.org/w/api.php`
        + `?action=query&list=search&format=json&srlimit=8&srsearch=${encodeURIComponent(query)}`,
      headers: { 'User-Agent': 'HectorLLM/0.1 (assistant de bureau local)', Accept: 'application/json' },
    }),
    extract: (text, url, query) => {
      const host = new URL(url).origin
      // La recherche plein texte de Wikipédia rend volontiers un article qui ne
      // partage qu'un mot creux avec la question. Un article hors sujet servi comme
      // source vaut moins qu'un aveu d'échec : on ne garde que les titres qui
      // reprennent un mot porteur de la requête.
      const words = keywords(query)
      return (JSON.parse(text).query?.search || []).map((entry) => ({
        title: clean(entry.title).slice(0, 300),
        url: `${host}/wiki/${encodeURIComponent(String(entry.title).replace(/ /g, '_'))}`,
        snippet: clean(entry.snippet).slice(0, 900),
      })).filter((entry) => !words.length || keywords(entry.title).some((word) => words.includes(word)))
    },
  },
]

const quarantine = new Map()
const cache = new Map()
const lastCall = new Map()

function available(engine, now = Date.now()) {
  const state = quarantine.get(engine.id)
  return !state || state.until <= now
}

function penalise(id, now = Date.now()) {
  const failures = (quarantine.get(id)?.failures || 0) + 1
  quarantine.set(id, { failures, until: now + BACKOFF[Math.min(failures, BACKOFF.length) - 1] })
}

function absolve(id) {
  quarantine.delete(id)
}

// Une coupure réseau ne dit rien sur le moteur : seuls un refus explicite du serveur ou
// un silence pendant que les autres répondent valent mise à l'écart.
const looksBlocked = (reason) => /HTTP (4\d\d|202)|anti-robot|bloqué/i.test(reason || '')
// Un moteur qui laisse expirer le délai coûte plus cher qu'il ne rapporte : le
// réinterroger à chaque recherche ajoute son attente à toutes les suivantes.
const timedOut = (reason) => /abort|timeout|ETIMEDOUT|ECONNRESET|socket hang up/i.test(reason || '')

// Fusion par rang réciproque : un lien cité par deux moteurs passe devant un lien que
// seul le premier moteur place haut. C'est l'accord entre index qui fait le classement,
// pas la confiance dans un moteur en particulier.
function fuse(harvest, limit) {
  const merged = new Map()
  for (const { engine, results } of harvest) {
    results.slice(0, PER_ENGINE).forEach((result, rank) => {
      let key
      try { key = canonical(result.url) } catch { return }
      const entry = merged.get(key) || { ...result, snippet: result.snippet || '', score: 0, engines: [] }
      entry.score += engine.weight / (RRF_K + rank + 1)
      if (!entry.engines.includes(engine.id)) entry.engines.push(engine.id)
      if ((result.snippet || '').length > entry.snippet.length) entry.snippet = result.snippet
      if (!entry.title && result.title) entry.title = result.title
      merged.set(key, entry)
    })
  }
  const perDomain = new Map()
  const ranked = []
  const overflow = []
  const keep = (entry) => ({ title: entry.title, url: entry.url, snippet: entry.snippet, engines: entry.engines })
  for (const entry of [...merged.values()].sort((a, b) => b.score - a.score || b.engines.length - a.engines.length)) {
    const host = new URL(entry.url).hostname.replace(/^www\./, '')
    const seen = perDomain.get(host) || 0
    if (seen >= PER_DOMAIN) { overflow.push(entry); continue }
    perDomain.set(host, seen + 1)
    ranked.push(keep(entry))
    if (ranked.length >= limit) return ranked
  }
  // Le plafond par domaine sert à éviter dix pages du même site, pas à rendre une
  // liste vide : quand un sujet ne vit que sur un ou deux domaines, on complète.
  for (const entry of overflow) {
    if (ranked.length >= limit) break
    ranked.push(keep(entry))
  }
  return ranked
}

// Un moteur mal aiguillé ne renvoie pas une erreur : il renvoie dix résultats
// parfaitement formés qui parlent d'autre chose — Bing répondant « nouveaux parfums
// Kilian » par des définitions de « nouveau ». Seul le recouvrement avec les mots de
// la requête distingue ce cas d'une vraie réponse, et il doit rester indulgent : une
// bonne page ne répète pas forcément tout l'énoncé.
function onTopic(results, text) {
  const words = keywords(text)
  if (!words.length) return results
  // Un seul mot porteur suffit : une page pertinente ne reprend pas tout l'énoncé, et
  // les mots creux — ceux qu'un contresens partagerait — ont déjà été retirés.
  return results.filter((result) => {
    let address = result.url
    try { address = decodeURIComponent(result.url) } catch { /* URL déjà lisible ou mal encodée */ }
    const haystack = keywords(`${result.title} ${result.snippet} ${address}`)
    return words.some((word) => haystack.includes(word))
  })
}

async function query(engine, text, fetchText, signal) {
  const request = engine.build(text)
  const response = await fetchText(request, signal)
  const results = engine.extract(response.text, request.url, text)
  if (!Array.isArray(results)) throw new Error('Extraction invalide.')
  const kept = onTopic(results, text)
  // Tout écarter veut dire que le moteur a compris autre chose que la question :
  // ce n'est pas un blocage, seulement une réponse inutilisable.
  if (results.length && !kept.length) throw new Error(`${engine.label} a répondu à côté de la requête.`)
  return kept
}

async function run(engines, text, fetchText, signal, now) {
  for (const engine of engines) lastCall.set(engine.id, now)
  const settled = await Promise.allSettled(engines.map((engine) => query(engine, text, fetchText, signal)))
  const harvest = []
  const failed = []
  settled.forEach((outcome, index) => {
    const engine = engines[index]
    if (outcome.status === 'fulfilled' && outcome.value.length) {
      absolve(engine.id)
      harvest.push({ engine, results: outcome.value })
    } else {
      failed.push({ engine, empty: outcome.status === 'fulfilled', reason: outcome.reason?.message })
    }
  })
  return { harvest, failed }
}

// Une vague ne prend jamais deux moteurs du même index : deux vues du même classement
// n'apprennent rien de plus et doublent la charge sur le même hôte.
function wave(pool, used, size) {
  const picked = []
  const families = new Set()
  for (const engine of pool) {
    if (used.has(engine.id) || families.has(engine.family)) continue
    families.add(engine.family)
    picked.push(engine)
    if (picked.length >= size) break
  }
  return picked
}

/**
 * Interroge les moteurs par vagues successives et rend un classement fusionné.
 * `fetchText` est injecté par l'appelant : c'est lui qui porte les garde-fous réseau.
 */
async function searchWeb({ query: text, limit = 10, fetchText, signal, engines = ENGINES, now = Date.now() }) {
  if (!text?.trim()) throw new Error('Requête de recherche vide.')
  const key = text.trim().toLowerCase()
  const hit = cache.get(key)
  if (hit && now - hit.at < CACHE_TTL) return { ...hit.value, cached: true }

  // Le moteur sollicité le plus anciennement passe devant : la charge se répartit
  // d'une recherche à l'autre sans jamais écarter un moteur dont on a besoin.
  const pool = engines.filter((engine) => !engine.fallback && available(engine, now))
    .sort((a, b) => (lastCall.get(a.id) || 0) - (lastCall.get(b.id) || 0))

  const harvest = []
  const failures = []
  const used = new Set()
  while (harvest.length === 0 || fuse(harvest, limit).length < ENOUGH) {
    const batch = wave(pool, used, WAVE)
    if (!batch.length) break
    for (const engine of batch) used.add(engine.id)
    const round = await run(batch, text, fetchText, signal, now)
    harvest.push(...round.harvest)
    failures.push(...round.failed)
  }

  // Un moteur muet alors que d'autres ont répondu filtre la requête ; un moteur qui
  // refuse explicitement se signale de lui-même. Le reste est mis sur le compte du réseau.
  for (const failure of failures) {
    const inutilisable = failure.empty || timedOut(failure.reason)
    if (looksBlocked(failure.reason) || (inutilisable && harvest.length)) penalise(failure.engine.id, now)
  }

  if (!harvest.length) {
    const backups = engines.filter((engine) => engine.fallback && available(engine, now))
    if (backups.length) harvest.push(...(await run(backups, text, fetchText, signal, now)).harvest)
  }

  if (!harvest.length) {
    const detail = failures.map((failure) => `${failure.engine.label} : ${failure.empty ? 'aucun résultat' : failure.reason || 'échec'}`).join(' · ')
    throw new Error(`Aucun moteur n’a répondu. ${detail || 'Vérifiez la connexion réseau.'}`)
  }

  const value = { query: text, results: fuse(harvest, limit), engines: harvest.map(({ engine }) => engine.id) }
  cache.set(key, { at: now, value })
  if (cache.size > CACHE_MAX) cache.delete(cache.keys().next().value)
  return value
}

function engineStatus(now = Date.now()) {
  return ENGINES.map((engine) => ({
    id: engine.id, label: engine.label, fallback: !!engine.fallback,
    available: available(engine, now),
    retryInSeconds: available(engine, now) ? 0 : Math.ceil((quarantine.get(engine.id).until - now) / 1000),
  }))
}

function reset() {
  quarantine.clear()
  cache.clear()
  lastCall.clear()
}

module.exports = { ENGINES, searchWeb, engineStatus, canonical, unwrap, fuse, reset, USER_AGENT, HTML_HEADERS }
