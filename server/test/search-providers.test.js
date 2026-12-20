'use strict'

const { test } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-providers-test-'))
process.env.HECTOR_DATA_DIR = testDir

const {
  PROVIDER_IDS, catalogue, resolveProvider, missingConfiguration, searchThroughProvider,
} = require('../utils/tools/searchProviders')
const { getTools, validateSettings } = require('../utils/tools')
const settings = require('../models/setting')

const base = () => ({ ...settings.defaults(), tools: { enabled: true, webFetch: true, webSearch: true } })

test('le catalogue décrit chaque moteur sans jamais renvoyer de secret', () => {
  const list = catalogue()
  assert.deepEqual(list.map((p) => p.id), PROVIDER_IDS)
  for (const provider of list) {
    assert.ok(provider.label && provider.hint, `${provider.id} : libellé ou explication manquant`)
    assert.ok(Array.isArray(provider.needs))
    for (const need of provider.needs) {
      assert.ok(['url', 'key', 'engineId'].includes(need), `${provider.id} : besoin inconnu ${need}`)
      // Un champ demandé doit être nommé, sinon l'UI affiche une étiquette vide.
      assert.ok(provider[`${need === 'url' ? 'url' : need}Label`], `${provider.id} : étiquette manquante pour ${need}`)
    }
    assert.doesNotMatch(JSON.stringify(provider), /apiKey|token|secret/i)
  }
})

test('un réglage antérieur au choix de moteur garde son sens', () => {
  assert.equal(resolveProvider({}), 'builtin')
  assert.equal(resolveProvider({ searxngUrl: '  ' }), 'builtin')
  // Installation existante : l'URL seule voulait dire « cherche par SearXNG ».
  assert.equal(resolveProvider({ searxngUrl: 'http://127.0.0.1:8080' }), 'searxng')
  assert.equal(resolveProvider({ searchProvider: '', searxngUrl: 'http://127.0.0.1:8080' }), 'searxng')
  // Un choix explicite prime, même si une ancienne URL traîne.
  assert.equal(resolveProvider({ searchProvider: 'builtin', searxngUrl: 'http://127.0.0.1:8080' }), 'builtin')
  assert.equal(resolveProvider({ searchProvider: 'tavily' }), 'tavily')
})

test('un moteur choisi mais incomplet n’est pas proposé au modèle', () => {
  assert.equal(missingConfiguration({ searchProvider: 'builtin' }), null)

  const cases = [
    ['searxng', {}, /adresse/i],
    ['brave', {}, /clé/i],
    ['tavily', {}, /clé/i],
    ['serper', {}, /clé/i],
    ['google', { searchApiKey: 'k' }, /identifiant/i],
  ]
  for (const [searchProvider, extra, expected] of cases) {
    assert.match(missingConfiguration({ searchProvider, ...extra }) || '', expected, `${searchProvider} : manque non signalé`)
    const s = base()
    Object.assign(s.tools, { searchProvider, ...extra })
    assert.ok(!getTools(s).some((t) => t.name === 'web_search'), `${searchProvider} : outil offert malgré la configuration incomplète`)
    assert.ok(!getTools(s).some((t) => t.name === 'suggest_research'), `${searchProvider} : recherche approfondie offerte à tort`)
  }

  // Une fois complet, l'outil revient.
  const s = base()
  Object.assign(s.tools, { searchProvider: 'google', searchApiKey: 'k', searchEngineId: 'cx', research: true })
  assert.equal(missingConfiguration(s.tools), null)
  assert.ok(getTools(s).some((t) => t.name === 'web_search'))
})

test('les réglages de moteur sont validés', () => {
  assert.throws(() => validateSettings({ searchProvider: 'moteur-inconnu' }), /Fournisseur de recherche inconnu/)
  validateSettings({ searchProvider: '' })
  for (const id of PROVIDER_IDS) validateSettings({ searchProvider: id })
  validateSettings({ searchApiKey: 'abc', searchEngineId: 'cx' })
  assert.throws(() => validateSettings({ searchApiKey: 'a\nb' }))
  assert.throws(() => validateSettings({ searchApiKey: 'x'.repeat(1001) }))
})

// Chaque fournisseur parle un dialecte JSON différent : ces cas figent la lecture de
// chacun, sans qu'aucune requête ne sorte de la machine.
test('chaque fournisseur d’API construit sa requête et lit sa réponse', async () => {
  const bodies = {
    brave: JSON.stringify({ web: { results: [{ title: 'Titre <b>Brave</b>', url: 'https://exemple.fr/brave', description: 'Extrait <em>Brave</em>' }] } }),
    tavily: JSON.stringify({ results: [{ title: 'Titre Tavily', url: 'https://exemple.fr/tavily', content: 'Extrait Tavily' }] }),
    serper: JSON.stringify({ organic: [{ title: 'Titre Serper', link: 'https://exemple.fr/serper', snippet: 'Extrait Serper' }] }),
    google: JSON.stringify({ items: [{ title: 'Titre Google', link: 'https://exemple.fr/google', snippet: 'Extrait Google' }] }),
  }
  const tools = { searchApiKey: 'clé-secrète', searchEngineId: 'cx-123' }

  for (const [id, body] of Object.entries(bodies)) {
    let seen = null
    const results = await searchThroughProvider({
      id, query: 'traité de Versailles', limit: 10, tools,
      fetchText: (request) => { seen = request; return Promise.resolve({ text: body }) },
    })

    assert.equal(results.length, 1, `${id} : résultat non lu`)
    assert.equal(results[0].url, `https://exemple.fr/${id}`)
    assert.match(results[0].title, /^Titre /, `${id} : balises HTML non nettoyées`)
    assert.match(results[0].snippet, /^Extrait /)
    assert.deepEqual(results[0].engines, [id])

    // La clé part par en-tête ou par corps, jamais dans l'URL où elle finirait
    // dans les journaux — sauf Google, dont l'API ne sait faire autrement.
    const decode = (value) => { try { return decodeURIComponent(value) } catch { return value } }
    const wire = decode(JSON.stringify({ url: seen.url, headers: seen.headers, json: seen.json }))
    assert.match(wire, /clé-secrète/, `${id} : clé non transmise`)
    if (id !== 'google') assert.doesNotMatch(decode(seen.url), /clé-secrète/, `${id} : clé exposée dans l’URL`)
    assert.match(decode(seen.url + JSON.stringify(seen.json || {})), /traité de Versailles/i, `${id} : requête non transmise`)
  }
})

test('une requête vide est refusée quel que soit le moteur', async () => {
  const { webSearch } = require('../utils/tools/web')
  for (const searchProvider of ['builtin', 'brave', 'tavily', 'serper']) {
    const tools = { searchProvider, searchApiKey: 'k' }
    for (const query of ['', '  ', 'a']) {
      await assert.rejects(webSearch({ query }, { settings: { tools } }), /vide/, `${searchProvider} : « ${query} » accepté`)
    }
  }
})

test('une réponse illisible du fournisseur est signalée comme telle', async () => {
  await assert.rejects(
    searchThroughProvider({ id: 'brave', query: 'x', limit: 5, tools: { searchApiKey: 'k' }, fetchText: () => Promise.resolve({ text: '<html>503</html>' }) }),
    /réponse illisible/,
  )
})

test('les résultats sans URL exploitable sont écartés', async () => {
  const body = JSON.stringify({ results: [
    { title: 'Bon', url: 'https://exemple.fr/ok', content: 'oui' },
    { title: 'Sans URL', url: '', content: 'non' },
    { title: 'Protocole interdit', url: 'javascript:alert(1)', content: 'non' },
    { url: 'https://exemple.fr/sans-titre', content: 'non' },
  ] })
  const results = await searchThroughProvider({
    id: 'tavily', query: 'x', limit: 10, tools: { searchApiKey: 'k' }, fetchText: () => Promise.resolve({ text: body }),
  })
  assert.deepEqual(results.map((r) => r.url), ['https://exemple.fr/ok'])
})

process.on('exit', () => fs.rmSync(testDir, { recursive: true, force: true }))
