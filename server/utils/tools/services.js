'use strict'
const { requestText } = require('./web')
const { text, integer, number } = require('./schema')
const delay = require('node:timers/promises').setTimeout

async function json(url, signal) { return JSON.parse((await requestText(url, { signal })).text) }
async function keyedJson(url, options, signal) {
  const response = await fetch(url, { ...options, redirect: 'error', signal: signal ? AbortSignal.any([signal, AbortSignal.timeout(15000)]) : AbortSignal.timeout(15000) })
  if (!response.ok) throw new Error(`Le connecteur a répondu HTTP ${response.status}. Vérifiez sa clé et son quota.`)
  const reader = response.body.getReader()
  let size = 0
  const chunks = []
  try {
    while (true) { const { done, value } = await reader.read(); if (done) break; size += value.length; if (size > 2000000) throw new Error('Réponse du connecteur trop volumineuse.'); chunks.push(Buffer.from(value)) }
    return JSON.parse(Buffer.concat(chunks).toString('utf8'))
  } finally { await reader.cancel().catch(() => {}) }
}
let nextPlaceRequest = 0
const placeCache = new Map()

async function places({ query }, ctx) {
  if (ctx.settings.tools.placesProvider === 'google') {
    if (!ctx.settings.tools.googlePlacesKey) throw new Error('Le connecteur Google Places nécessite une clé API.')
    const data = await keyedJson('https://places.googleapis.com/v1/places:searchText', {
      method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Goog-Api-Key': ctx.settings.tools.googlePlacesKey,
        'X-Goog-FieldMask': 'places.id,places.displayName,places.formattedAddress,places.location,places.googleMapsUri,places.photos' },
      body: JSON.stringify({ textQuery: query, pageSize: 5, languageCode: 'fr' }),
    }, ctx.signal)
    const places = []
    for (const p of (data.places || []).slice(0, 5)) {
      const item = { id: p.id, name: p.displayName?.text, address: p.formattedAddress, latitude: p.location?.latitude, longitude: p.location?.longitude, url: p.googleMapsUri }
      const photo = p.photos?.[0]
      if (photo && /^places\/[a-zA-Z0-9_-]+\/photos\/[a-zA-Z0-9_-]+$/.test(photo.name)) {
        try {
          const image = await keyedJson(`https://places.googleapis.com/v1/${photo.name}/media?maxWidthPx=600&skipHttpRedirect=true`, { headers: { 'X-Goog-Api-Key': ctx.settings.tools.googlePlacesKey } }, ctx.signal)
          item.photo = image.photoUri
          item.photoAttributions = (photo.authorAttributions || []).map((a) => ({ name: a.displayName, url: a.uri?.startsWith('//') ? 'https:' + a.uri : a.uri }))
        } catch (error) { if (ctx.signal?.aborted) throw error; item.photoUnavailable = true }
      }
      places.push(item)
    }
    return { provider: 'Google Places', attribution: 'Google Maps', places }
  }
  const key = query.toLowerCase().trim()
  if (placeCache.has(key)) return placeCache.get(key)
  const wait = Math.max(0, nextPlaceRequest - Date.now())
  nextPlaceRequest = Date.now() + wait + 1100
  await delay(wait, undefined, { signal: ctx.signal })
  const data = await json(`https://nominatim.openstreetmap.org/search?format=jsonv2&addressdetails=1&limit=5&q=${encodeURIComponent(query)}`, ctx.signal)
  const result = { provider: 'OpenStreetMap / Nominatim', attribution: '© OpenStreetMap contributors', places: data.map((p) => ({ name: p.name || p.display_name.split(',')[0], address: p.display_name, latitude: Number(p.lat), longitude: Number(p.lon), url: `https://www.openstreetmap.org/${p.osm_type}/${p.osm_id}` })) }
  if (placeCache.size > 100) placeCache.delete(placeCache.keys().next().value)
  placeCache.set(key, result)
  return result
}

async function sports(args, ctx) {
  if (ctx.settings.tools.sportsProvider === 'connector') {
    if (!ctx.settings.tools.sportsUrl) throw new Error('Configurez l’URL du connecteur sportif multisport.')
    return { provider: 'Connecteur sportif', data: await keyedJson(ctx.settings.tools.sportsUrl, {
      method: 'POST', headers: { 'Content-Type': 'application/json', ...(ctx.settings.tools.sportsApiKey ? { Authorization: `Bearer ${ctx.settings.tools.sportsApiKey}` } : {}) }, body: JSON.stringify(args),
    }, ctx.signal) }
  }
  if (ctx.settings.tools.sportsProvider === 'api-football') {
    if (!['football', 'soccer'].includes(args.sport.toLowerCase())) throw new Error('Ce connecteur couvre uniquement le football. Configurez un connecteur multisport ou utilisez les outils MCP disponibles.')
    if (!args.match_id && (!args.league || !args.season)) throw new Error('league et season requis pour API-Football.')
    if (!ctx.settings.tools.sportsApiKey) throw new Error('Le connecteur API-Football nécessite une clé API.')
    const route = args.operation === 'standings' ? 'standings' : args.operation === 'statistics' ? 'fixtures/statistics' : 'fixtures'
    const url = new URL('https://v3.football.api-sports.io/' + route)
    if (args.operation === 'statistics') { if (!args.match_id) throw new Error('match_id requis.'); url.searchParams.set('fixture', args.match_id) }
    else if (args.match_id) url.searchParams.set('id', args.match_id)
    else { url.searchParams.set('league', args.league); url.searchParams.set('season', args.season) }
    const data = await keyedJson(url, { headers: { 'x-apisports-key': ctx.settings.tools.sportsApiKey } }, ctx.signal)
    if (data.errors && Object.keys(data.errors).length) throw new Error('API-Football : ' + JSON.stringify(data.errors).slice(0, 500))
    return { provider: 'API-Football', data: (data.response || []).slice(0, 30) }
  }
  throw new Error('Aucun connecteur sportif configuré.')
}

const tools = [
  { name: 'weather_fetch', label: 'Météo', group: 'services', description: 'Current weather and up to 7 forecast days at explicit coordinates, via Open-Meteo. Temperatures °C, wind km/h. Do not guess the user’s location.',
    properties: { latitude: number('Latitude.', -90, 90), longitude: number('Longitude.', -180, 180), days: integer('Forecast days.', 1, 7, { default: 5 }) }, required: ['latitude', 'longitude'], enabled: (s) => s.tools?.weather === true,
    execute: async ({ latitude, longitude, days }, ctx) => ({ provider: 'Open-Meteo', url: 'https://open-meteo.com/', ...await json(`https://api.open-meteo.com/v1/forecast?latitude=${latitude}&longitude=${longitude}&forecast_days=${days}&timezone=auto&current=temperature_2m,relative_humidity_2m,weather_code,wind_speed_10m&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max`, ctx.signal) }) },
  { name: 'places_search', label: 'Recherche de lieux', group: 'services', description: 'Find places/businesses. Free OpenStreetMap search by default; Google Places connector when configured. Returns coordinates, addresses and available photo URLs with attribution. Respect provider attribution.',
    properties: { query: text('Place or business and city.', 300, { minLength: 1 }) }, enabled: (s) => s.tools?.places === true && (s.tools.placesProvider !== 'google' || !!s.tools.googlePlacesKey), execute: places },
  { name: 'fetch_sports_data', label: 'Résultats sportifs', group: 'services', description: 'Scores, standings or detailed statistics through a configured sports connector. Specify any sport and a precise query. Coverage depends on the connector; API-Football only covers football. Never invent unavailable data.',
    properties: { sport: text('Sport requested.', 80, { minLength: 1 }), operation: { enum: ['scores', 'standings', 'statistics'] }, query: text('Competition, teams, dates and requested statistics.', 500, { minLength: 1 }), league: text('Provider league identifier when known.', 80), season: integer('Season starting year.', 2000, 2100), match_id: integer('Specific match identifier.', 1, 1e10) }, required: ['sport', 'operation', 'query'],
    enabled: (s) => s.tools?.sports === true && (s.tools.sportsProvider === 'connector' ? !!s.tools.sportsUrl : s.tools.sportsProvider === 'api-football' && !!s.tools.sportsApiKey), execute: sports },
]
module.exports = { tools, keyedJson }
