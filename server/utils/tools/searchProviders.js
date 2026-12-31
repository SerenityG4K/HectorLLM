'use strict'

// Fournisseurs de recherche au choix de l'utilisateur. Le méta-moteur intégré répond
// sans rien configurer ; ceux-ci existent pour qui préfère la régularité d'un contrat
// d'API, tient à son propre SearXNG, ou cherche depuis une adresse que les moteurs
// publics finissent par bloquer (serveur partagé, VPN, usage intensif).
//
// Chaque fournisseur décrit sa requête et sait lire sa réponse ; la validation des
// réglages, la sortie réseau et le format rendu au modèle restent communs.

const { lazy } = require('../lazy')
const cheerio = lazy(() => require('cheerio'))

const text = (value) => cheerio().load(`<div>${value == null ? '' : value}</div>`).text().replace(/\s+/g, ' ').trim()

const PROVIDERS = {
  // Le méta-moteur intégré : traité à part par webSearch, listé ici pour l'UI.
  builtin: {
    label: 'Moteurs intégrés',
    hint: 'DuckDuckGo, Bing, Yahoo, Seznam et Brave interrogés puis recoupés. Aucune clé, aucun compte.',
    needs: [],
  },

  searxng: {
    label: 'Instance SearXNG',
    hint: 'Votre propre instance, avec « json » autorisé dans search.formats.',
    needs: ['url'],
    urlLabel: 'Adresse de l’instance',
    urlPlaceholder: 'http://127.0.0.1:8080',
  },

  brave: {
    label: 'Brave Search API',
    hint: 'Clé sur api-dashboard.search.brave.com. Le palier gratuit couvre un usage personnel.',
    needs: ['key'],
    keyLabel: 'Clé d’abonnement Brave',
    build: ({ query, key, limit }) => ({
      url: `https://api.search.brave.com/res/v1/web/search?q=${encodeURIComponent(query)}&count=${limit}`,
      headers: { Accept: 'application/json', 'X-Subscription-Token': key },
    }),
    parse: (body) => (JSON.parse(body).web?.results || []).map((r) => ({
      title: text(r.title), url: r.url, snippet: text(r.description),
    })),
  },

  tavily: {
    label: 'Tavily',
    hint: 'Clé sur tavily.com. Conçu pour les agents : extraits plus longs, moins de bruit.',
    needs: ['key'],
    keyLabel: 'Clé d’API Tavily',
    build: ({ query, key, limit }) => ({
      url: 'https://api.tavily.com/search',
      method: 'POST',
      json: { query, max_results: limit, search_depth: 'basic' },
      headers: { Accept: 'application/json', Authorization: `Bearer ${key}` },
    }),
    parse: (body) => (JSON.parse(body).results || []).map((r) => ({
      title: text(r.title), url: r.url, snippet: text(r.content),
    })),
  },

  serper: {
    label: 'Serper (résultats Google)',
    hint: 'Clé sur serper.dev. Renvoie l’index Google.',
    needs: ['key'],
    keyLabel: 'Clé d’API Serper',
    build: ({ query, key, limit }) => ({
      url: 'https://google.serper.dev/search',
      method: 'POST',
      json: { q: query, num: limit },
      headers: { Accept: 'application/json', 'X-API-KEY': key },
    }),
    parse: (body) => (JSON.parse(body).organic || []).map((r) => ({
      title: text(r.title), url: r.link, snippet: text(r.snippet),
    })),
  },

  google: {
    label: 'Google Programmable Search',
    hint: 'Clé d’API Google et identifiant du moteur (cx). 100 requêtes gratuites par jour.',
    needs: ['key', 'engineId'],
    keyLabel: 'Clé d’API Google',
    engineIdLabel: 'Identifiant du moteur (cx)',
    build: ({ query, key, engineId, limit }) => ({
      url: 'https://www.googleapis.com/customsearch/v1'
        + `?key=${encodeURIComponent(key)}&cx=${encodeURIComponent(engineId)}`
        + `&num=${Math.min(limit, 10)}&q=${encodeURIComponent(query)}`,
      headers: { Accept: 'application/json' },
    }),
    parse: (body) => (JSON.parse(body).items || []).map((r) => ({
      title: text(r.title), url: r.link, snippet: text(r.snippet),
    })),
  },
}

const PROVIDER_IDS = Object.keys(PROVIDERS)

// Ce que l'UI a besoin de savoir, sans jamais renvoyer les clés elles-mêmes.
const catalogue = () => PROVIDER_IDS.map((id) => ({
  id,
  label: PROVIDERS[id].label,
  hint: PROVIDERS[id].hint,
  needs: PROVIDERS[id].needs,
  urlLabel: PROVIDERS[id].urlLabel,
  urlPlaceholder: PROVIDERS[id].urlPlaceholder,
  keyLabel: PROVIDERS[id].keyLabel,
  engineIdLabel: PROVIDERS[id].engineIdLabel,
}))

// Un réglage antérieur à ce choix garde son sens : une URL SearXNG seule valait
// autrefois « cherche par SearXNG », et continue de le vouloir dire.
function resolveProvider(tools = {}) {
  const chosen = tools.searchProvider
  if (chosen && PROVIDERS[chosen]) return chosen
  return tools.searxngUrl?.trim() ? 'searxng' : 'builtin'
}

// Dit pourquoi un fournisseur ne peut pas répondre, ou rien s'il est prêt. Sert à la
// fois à masquer l'outil au modèle et à expliquer la situation à l'utilisateur.
function missingConfiguration(tools = {}) {
  const id = resolveProvider(tools)
  const provider = PROVIDERS[id]
  if (provider.needs.includes('url') && !tools.searxngUrl?.trim()) return `${provider.label} : adresse manquante.`
  if (provider.needs.includes('key') && !tools.searchApiKey?.trim()) return `${provider.label} : clé d’API manquante.`
  if (provider.needs.includes('engineId') && !tools.searchEngineId?.trim()) return `${provider.label} : identifiant du moteur manquant.`
  return null
}

async function searchThroughProvider({ id, query, limit, tools, fetchText, signal }) {
  const provider = PROVIDERS[id]
  const request = provider.build({
    query, limit,
    key: tools.searchApiKey?.trim(),
    engineId: tools.searchEngineId?.trim(),
  })
  const response = await fetchText(request, signal)
  let results
  try { results = provider.parse(response.text) } catch {
    throw new Error(`${provider.label} a renvoyé une réponse illisible.`)
  }
  return results.filter((r) => r.title && /^https?:\/\//i.test(r.url || ''))
    .slice(0, limit)
    .map((r) => ({ title: r.title.slice(0, 300), url: r.url, snippet: r.snippet.slice(0, 900), engines: [id] }))
}

module.exports = { PROVIDERS, PROVIDER_IDS, catalogue, resolveProvider, missingConfiguration, searchThroughProvider }
