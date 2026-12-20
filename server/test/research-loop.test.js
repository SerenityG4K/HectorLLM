'use strict'

// La boucle de recherche vue du modèle : ce qu'il lit dans le prompt, dans les
// définitions d'outils et dans chaque résultat doit le conduire de la recherche à la
// lecture des pages, puis à une réponse sourcée — sans jamais s'arrêter aux extraits.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-loop-test-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb } = require('../utils/database')
const { defaults } = require('../models/setting')
const { BASE_SYSTEM_PROMPT } = require('../utils/systemPrompt')
const { registry, getTools, definition, TOOL_PROMPT } = require('../utils/tools')
const { runChat } = require('../utils/tools/run')
const { webSearch, searchNext, fetchNext } = require('../utils/tools/web')
const { saveArtifact } = require('../utils/tools/storage')

after(() => {
  getDb().close()
  const resolved = path.resolve(testDir)
  assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
  assert.ok(path.basename(resolved).startsWith('hector-loop-test-'))
  fs.rmSync(resolved, { recursive: true, force: true })
})

const cfg = () => {
  const s = defaults()
  Object.assign(s.tools, { enabled: true, webSearch: true, webFetch: true, files: true, searchProvider: '', searxngUrl: '' })
  return s
}
const tool = (name) => registry.find((t) => t.name === name)
const call = (name, args = {}) => ({ name, arguments: JSON.stringify(args) })

async function serve(t, handler) {
  const server = http.createServer(handler)
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(() => new Promise((resolve) => { server.closeAllConnections(); server.close(resolve) }))
  return `http://127.0.0.1:${server.address().port}`
}

test('chaque résultat porte l’étape suivante : lire avant de répondre, continuer une page tronquée', () => {
  const page = { truncated: true, totalCharacters: 42000, file: { path: 'web/abc.txt' }, url: 'https://exemple.fr/doc', title: 'Doc [officielle]' }
  const cut = fetchNext(page)
  assert.match(cut, /16000 of 42000/)
  assert.match(cut, /"web\/abc\.txt"/, 'le chemin exact à passer à view doit figurer')
  assert.match(cut, /view/)
  assert.match(cut, /start_line/)
  // Le lien est livré prêt à coller, crochets du titre neutralisés pour rester du Markdown valide.
  assert.match(cut, /\[Doc officielle\]\(https:\/\/exemple\.fr\/doc\)/)
  assert.match(fetchNext({ ...page, title: undefined }), /\[exemple\.fr\]\(https:\/\/exemple\.fr\/doc\)/, 'sans titre, l’hôte sert d’étiquette')
  // Sans conversation, pas de fichier : l'indice ne doit pas promettre un chemin.
  assert.doesNotMatch(fetchNext({ ...page, file: undefined }), /view/)
  const whole = fetchNext({ ...page, truncated: false })
  assert.match(whole, /Complete page text/)
  assert.match(whole, /\[Doc officielle\]\(https:\/\/exemple\.fr\/doc\)/)
  assert.match(whole, /search again/)

  assert.match(searchNext([]), /Search again/)
  assert.match(searchNext([{}, {}]), /Few leads/)
  assert.match(searchNext([{}, {}, {}, {}, {}]), /web_fetch/)
  assert.doesNotMatch(searchNext([{}, {}, {}, {}, {}]), /Few leads/)
})

test('web_search transmet l’indice quel que soit le fournisseur (ici SearXNG)', async (t) => {
  const url = await serve(t, (_req, res) => {
    res.writeHead(200, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify({ results: Array.from({ length: 6 }, (_, i) => ({ title: `Source ${i}`, url: `https://exemple.fr/${i}`, content: 'extrait' })) }))
  })
  const s = cfg(); Object.assign(s.tools, { searchProvider: 'searxng', searxngUrl: url })
  const found = await webSearch({ query: 'essai' }, { settings: s })
  assert.equal(found.results.length, 6)
  assert.match(found.next, /web_fetch/)
})

test('le prompt et les définitions désignent la lecture comme l’étape obligatoire', () => {
  assert.match(BASE_SYSTEM_PROMPT, /<web_research>/)
  assert.doesNotMatch(BASE_SYSTEM_PROMPT, /<web_search>/, 'l’ancienne section ne doit pas subsister')
  assert.match(BASE_SYSTEM_PROMPT, /never answers from snippets alone/)
  assert.match(BASE_SYSTEM_PROMPT, /never ends a turn right after a search without having read anything/)
  assert.match(BASE_SYSTEM_PROMPT, /twenty calls/)
  assert.doesNotMatch(BASE_SYSTEM_PROMPT, /a single lookup for a single fact/, 'la formule qui incitait à s’arrêter tôt doit disparaître')
  assert.match(TOOL_PROMPT, /leads, not evidence/)

  const search = definition(tool('web_search')).function
  assert.match(search.description, /web_fetch/)
  assert.match(search.description, /never run the same query twice/)
  assert.match(search.parameters.properties.query.description, /Vary the wording/)
  const fetch = definition(tool('web_fetch')).function
  assert.match(fetch.description, /view/)
  assert.match(fetch.description, /never guess, construct or shorten/)
  assert.match(definition(tool('view')).function.description, /web_fetch/)
})

test('view est préchargé avec les outils web : continuer une page ne demande aucune découverte', () => {
  const initial = getTools(cfg()).filter((t) => t.core).map((t) => t.name)
  for (const name of ['web_search', 'web_fetch', 'view', 'tool_search']) assert.ok(initial.includes(name), `${name} doit être initial`)
  const noFiles = cfg(); noFiles.tools.files = false
  assert.ok(!getTools(noFiles).some((t) => t.name === 'view'), 'sans fichiers, view reste absent')
})

test('une recherche répétée à l’identique est signalée au modèle au lieu d’être rejouée', async (t) => {
  const search = tool('web_search')
  const oldSearch = search.execute
  t.after(() => { search.execute = oldSearch })
  let executions = 0
  search.execute = async ({ query }) => { executions++; return { query, results: [{ title: 'Piste', url: 'https://source.example/a', snippet: '…' }], engines: ['test'] } }

  let seen
  const provider = { async streamChat({ messages, onToken }) {
    const results = messages.filter((m) => m.role === 'tool')
    if (results.length < 2) return { toolCalls: [call('web_search', { query: 'même requête' })] }
    seen = JSON.parse(results.at(-1).content)
    onToken('Fini.'); return {}
  } }
  const events = []
  await runChat({ provider, tools: getTools(cfg()), messages: [], context: { settings: cfg(), deferredTools: true, conversationId: 'repeat' }, onToken() {}, onTool: (e) => events.push(e) })

  assert.equal(executions, 1, 'les moteurs ne sont interrogés qu’une fois')
  assert.match(seen.repeated, /Identical call/)
  assert.equal(events.filter((e) => e.name === 'web_search' && e.status === 'success').length, 2)
})

test('une réponse bâtie sur des pages lues sans les lier reçoit la liste des pages consultées', async (t) => {
  const search = tool('web_search'), fetch = tool('web_fetch')
  const oldSearch = search.execute, oldFetch = fetch.execute
  t.after(() => { search.execute = oldSearch; fetch.execute = oldFetch })
  const url = 'https://source-1.example/page'
  search.execute = async ({ query }) => ({ query, results: [{ title: 'Piste', url, snippet: '…' }], engines: ['test'] })
  fetch.execute = async () => ({ url, title: 'Page [officielle]', content: 'texte', truncated: false, totalCharacters: 5 })

  const run = async (finalText) => {
    const provider = { async streamChat({ messages, onToken }) {
      const results = messages.filter((m) => m.role === 'tool')
      if (!results.length) return { toolCalls: [call('web_search', { query: 'q' })] }
      if (results.length === 1) return { toolCalls: [call('web_fetch', { url })] }
      onToken(finalText); return {}
    } }
    let streamed = ''
    const journal = []
    await runChat({ provider, tools: getTools(cfg()), messages: [], journal, context: { settings: cfg(), deferredTools: true, conversationId: 'cite' }, onToken: (t) => { streamed += t } })
    return { streamed, final: journal.at(-1).content }
  }

  const forgot = await run('<think>je pense à https://source-1.example/page</think>Réponse sans lien.')
  assert.match(forgot.final, /Réponse sans lien\.\n\nSources consultées : \[Page officielle\]\(https:\/\/source-1\.example\/page\)$/, 'le raisonnement caché ne compte pas comme citation')
  assert.match(forgot.streamed, /Sources consultées/, 'le filet est aussi diffusé à l’interface')

  const cited = await run(`D’après [la page](${url}), tout va bien.`)
  assert.doesNotMatch(cited.final, /Sources consultées/, 'une réponse déjà sourcée est laissée telle quelle')
})

test('un modèle qui suit les indices enchaîne recherche, deux lectures, continuation et réponse sourcée', async (t) => {
  const search = tool('web_search'), fetch = tool('web_fetch')
  const oldSearch = search.execute, oldFetch = fetch.execute
  t.after(() => { search.execute = oldSearch; fetch.execute = oldFetch })
  const leads = [1, 2, 3].map((i) => ({ title: `Piste ${i}`, url: `https://source-${i}.example/page`, snippet: 'extrait…' }))
  search.execute = async ({ query }) => ({ query, results: leads, engines: ['test'], next: searchNext(leads) })
  fetch.execute = async ({ url }, ctx) => {
    assert.ok(ctx.knownUrls.has(url), 'l’URL vient bien de la recherche précédente')
    const file = saveArtifact('loop', `web/${new URL(url).hostname}.txt`, 'ligne 1 : contexte\nligne 2 : la réponse vérifiée')
    return { url, title: 'Page', content: 'ligne 1 : contexte', truncated: true, totalCharacters: 40000, file, next: fetchNext({ truncated: true, totalCharacters: 40000, file, url }) }
  }

  const seen = { definitions: [], rounds: 0 }
  const provider = { async streamChat({ messages, tools, onToken }) {
    seen.rounds++
    seen.definitions.push(tools.map((d) => d.function.name))
    const results = messages.filter((m) => m.role === 'tool')
    const last = results.at(-1) && JSON.parse(results.at(-1).content)
    if (!results.length) return { toolCalls: [call('web_search', { query: 'réponse vérifiée' })] }
    if (results.length === 1) {
      assert.match(last.next, /web_fetch/)
      return { toolCalls: [call('web_fetch', { url: leads[0].url }), call('web_fetch', { url: leads[1].url })] }
    }
    if (results.length === 3) {
      assert.match(last.next, /view/)
      return { toolCalls: [call('view', { path: last.file.path, start_line: 2 })] }
    }
    assert.match(last.content, /réponse vérifiée/)
    onToken(`D’après [source 1](${leads[0].url}) et [source 2](${leads[1].url}), la réponse est vérifiée.`)
    return {}
  } }

  const events = [], journal = []
  await runChat({ provider, tools: getTools(cfg()), messages: [], journal, context: { settings: cfg(), deferredTools: true, conversationId: 'loop' }, onToken() {}, onTool: (e) => events.push(e) })

  const done = events.filter((e) => e.status === 'success').map((e) => e.name)
  assert.deepEqual(done, ['web_search', 'web_fetch', 'web_fetch', 'view'])
  assert.equal(seen.rounds, 4, 'quatre tours : recherche, lectures, continuation, réponse')
  assert.ok(seen.definitions[0].includes('view'), 'view figure dans les définitions dès le premier tour')
  assert.match(journal.at(-1).content, /source-1\.example.*source-2\.example/)
})
