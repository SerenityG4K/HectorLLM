'use strict'

// WebSearch et WebFetch de Hector Code, entièrement hors ligne : la couche réseau est
// remplacée (setNetwork) ou pointée sur un serveur HTTP local. Aucun moteur réel.

const { test, after, afterEach } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const zlib = require('node:zlib')

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-web-'))
process.env.HECTOR_DATA_DIR = dataDir
const web = require('../utils/code/tools/web')
const { WebSearch, WebFetch, htmlToMarkdown, selectRelevant, normalizeFetchUrl, setNetwork } = web
const { requestText } = require('../utils/tools/web')

let restore = null
afterEach(() => {
  if (restore) restore()
  restore = null
})

after(() => {
  const resolved = path.resolve(dataDir)
  assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
  fs.rmSync(resolved, { recursive: true, force: true })
})

const ctx = (extra = {}) => ({ sessionId: 'sess-1', dataDir, settings: { tools: {}, code: {} }, signal: undefined, ...extra })

async function fetchTool(input, context = ctx()) {
  const prepared = await WebFetch.prepare(input, context)
  return WebFetch.execute(input, context, prepared)
}

async function serve(t, handler) {
  const server = http.createServer(handler)
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(async () => {
    server.closeAllConnections()
    await new Promise((resolve) => server.close(resolve))
  })
  return `http://127.0.0.1:${server.address().port}`
}

const PAGE = `<!doctype html><html><head><title>Array.prototype.map() - JavaScript | MDN</title>
<script>track()</script><style>body{}</style></head><body>
<header><nav><a href="/">Home</a></nav></header><aside>Related links</aside>
<main><article><header><h1>Array.prototype.map()</h1></header>
<p>The <code>map()</code> method of <a href="/docs/Array">Array</a> creates a <strong>new array</strong>.</p>
<h2 id="syntax">Syntax<a href="#syntax">¶</a></h2>
<pre class="notranslate"><code class="language-js">map(callbackFn)
map(callbackFn, thisArg)</code></pre>
<h2>Parameters</h2>
<table><tr><th>Name</th><th>Description</th></tr><tr><td><code>callbackFn</code></td><td>Runs for | each element.</td></tr></table>
<ol><li>First</li><li>Second<ul><li>Nested</li></ul></li></ol>
<img src="/img/diagram.png" alt="Diagram"><img src="data:image/png;base64,AAAA" alt="inline"><img src="/deco.png">
<form><input name="q"><button>Search</button></form>
</article></main><footer>Copyright footer</footer></body></html>`

test('htmlToMarkdown : contenu principal, titres, code, tableaux, liens absolus', () => {
  const { title, markdown } = htmlToMarkdown(PAGE, { url: 'https://developer.mozilla.org/en-US/docs/Web/map' })
  assert.equal(title, 'Array.prototype.map() - JavaScript | MDN')
  assert.match(markdown, /^# Array\.prototype\.map\(\)/)
  assert.match(markdown, /\[Array\]\(https:\/\/developer\.mozilla\.org\/docs\/Array\)/)
  assert.match(markdown, /\*\*new array\*\*/)
  assert.match(markdown, /## Syntax\n\n```js\nmap\(callbackFn\)\nmap\(callbackFn, thisArg\)\n```/)
  assert.match(markdown, /\| Name \| Description \|\n\| --- \| --- \|\n\| `callbackFn` \| Runs for \\\| each element\. \|/)
  assert.match(markdown, /1\. First\n2\. Second\n {3}- Nested/)
  assert.match(markdown, /!\[Diagram\]\(https:\/\/developer\.mozilla\.org\/img\/diagram\.png\)/)
  for (const noise of ['track()', 'Home', 'Related links', 'Copyright footer', '¶', 'data:image', 'deco.png', 'Search']) {
    assert.ok(!markdown.includes(noise), `bruit restant : ${noise}`)
  }
})

test('htmlToMarkdown : page sans <main>, grands formulaires conservés', () => {
  const aspx = `<html><head><title>Old</title></head><body><form id="aspnetForm"><div>${'<p>Legacy content paragraph with details.</p>'.repeat(40)}</div></form></body></html>`
  const { markdown } = htmlToMarkdown(aspx, { url: 'https://legacy.example.com/page.aspx' })
  assert.match(markdown, /Legacy content paragraph/)
  const bare = htmlToMarkdown('<p>Just <em>text</em></p>', {})
  assert.equal(bare.markdown, 'Just _text_')
  assert.equal(bare.title, '')
})

function longDoc() {
  const sections = []
  for (let i = 0; i < 80; i++) {
    const body = i === 57
      ? 'The retry policy uses exponential backoff with jitter. Set maxRetries in the client options to configure retries. '
      : `Unrelated filler about topic number ${i}, nothing to see here at all. `
    sections.push(`## Section ${i}\n\n${body.repeat(8)}`)
  }
  return `# Client guide\n\nThis guide explains the client.\n\n${sections.join('\n\n')}`
}

test('selectRelevant : début conservé, passages pertinents, ordre du document, budget', () => {
  const doc = longDoc()
  assert.deepEqual(selectRelevant('court', 'retries'), { text: 'court', selected: false })
  const res = selectRelevant(doc, 'How do I configure retries and backoff?', { budget: 4000, head: 500 })
  assert.equal(res.selected, true)
  assert.ok(res.text.length <= 4000, `longueur ${res.text.length}`)
  assert.ok(res.text.startsWith(doc.slice(0, 400)))
  assert.match(res.text, /## Section 57\n\nThe retry policy uses exponential backoff/)
  assert.match(res.text, /\[…\]/)
  const i57 = res.text.indexOf('Section 57')
  const i58 = res.text.indexOf('Section 58')
  assert.ok(i58 === -1 || i58 > i57, 'ordre du document conservé')
  // Demande sans mot utile : simple début du texte.
  const plain = selectRelevant(doc, 'the of and', { budget: 3000 })
  assert.equal(plain.selected, false)
  assert.ok(doc.startsWith(plain.text) && plain.text.length <= 3000)
})

test('normalizeFetchUrl : https, GitHub/GitLab/Gist bruts, adresses locales refusées', () => {
  assert.equal(normalizeFetchUrl('http://example.com/a#frag'), 'https://example.com/a')
  assert.equal(normalizeFetchUrl('https://github.com/o/r/blob/main/src/a.js?plain=1#L3'), 'https://raw.githubusercontent.com/o/r/main/src/a.js')
  assert.equal(normalizeFetchUrl('github.com/o/r/blob/v1.2/docs/README.md'), 'https://raw.githubusercontent.com/o/r/v1.2/docs/README.md')
  assert.equal(normalizeFetchUrl('https://github.com/o/r/raw/main/x.txt'), 'https://raw.githubusercontent.com/o/r/main/x.txt')
  assert.equal(normalizeFetchUrl('https://github.com/o/r'), 'https://github.com/o/r')
  assert.equal(normalizeFetchUrl('https://gitlab.com/g/p/-/blob/main/x.py'), 'https://gitlab.com/g/p/-/raw/main/x.py')
  assert.equal(normalizeFetchUrl('https://gist.github.com/u/abc123'), 'https://gist.githubusercontent.com/u/abc123/raw')
  assert.equal(normalizeFetchUrl(' <docs.python.org/3/> '), 'https://docs.python.org/3/')
  assert.throws(() => normalizeFetchUrl('http://localhost:3000/'), /only reads public websites; localhost .*Bash \(e\.g\. curl\)/)
  assert.throws(() => normalizeFetchUrl('https://192.168.1.10/x'), /local or private address/)
  assert.throws(() => normalizeFetchUrl('https://[::1]/'), /local or private address/)
  assert.throws(() => normalizeFetchUrl('https://user:pw@example.com'), /credentials/)
  assert.throws(() => normalizeFetchUrl('file:///etc/passwd'), /use Read/)
  assert.throws(() => normalizeFetchUrl('not a url'), /Invalid URL/)
  assert.throws(() => normalizeFetchUrl(''), /url parameter is empty/)
})

test('WebFetch : Markdown, format de sortie, fichier complet enregistré, réécriture GitHub', async () => {
  const calls = []
  restore = setNetwork({
    requestText: async (url, options) => {
      calls.push({ url, options })
      return { text: PAGE, type: 'text/html', url: 'https://developer.mozilla.org/en-US/docs/Web/map' }
    },
  })
  const prepared = await WebFetch.prepare({ url: 'http://developer.mozilla.org/en-US/docs/Web/map' })
  assert.deepEqual(prepared.preview, { type: 'fetch', url: 'https://developer.mozilla.org/en-US/docs/Web/map', domain: 'developer.mozilla.org' })
  assert.deepEqual(WebFetch.target({ url: 'http://developer.mozilla.org/x' }), { url: 'https://developer.mozilla.org/x', domain: 'developer.mozilla.org' })
  const res = await fetchTool({ url: 'http://developer.mozilla.org/en-US/docs/Web/map', prompt: 'syntax' })
  assert.equal(calls.length, 1)
  assert.equal(calls[0].url, 'https://developer.mozilla.org/en-US/docs/Web/map')
  assert.ok(calls[0].options.types.includes('text/*'))
  assert.ok(calls[0].options.types.includes('application/json'))
  const { file } = res.display
  assert.ok(file.startsWith(path.join(dataDir, 'code-web', 'sess-1') + path.sep))
  assert.match(path.basename(file), /^[0-9a-f-]{36}\.md$/)
  const saved = fs.readFileSync(file, 'utf8')
  assert.match(saved, /^URL: https:\/\/developer\.mozilla\.org\/en-US\/docs\/Web\/map\nTitle: Array\.prototype\.map\(\) - JavaScript \| MDN\n\n# Array\.prototype\.map\(\)/)
  const lines = res.output.split('\n')
  assert.equal(lines[0], 'URL: https://developer.mozilla.org/en-US/docs/Web/map')
  assert.equal(lines[1], 'Title: Array.prototype.map() - JavaScript | MDN')
  assert.equal(lines[2], '')
  assert.equal(lines[3], '# Array.prototype.map()')
  assert.equal(lines.at(-1), `(Complete page: ${res.display.characters} characters, also saved at ${file}.) Cite this page as [Array.prototype.map() - JavaScript | MDN](https://developer.mozilla.org/en-US/docs/Web/map).`)
  assert.equal(res.display.title, 'Array.prototype.map() - JavaScript | MDN')
  assert.equal(res.display.finalUrl, 'https://developer.mozilla.org/en-US/docs/Web/map')

  // Même URL dans les 15 minutes : servie par le cache.
  await fetchTool({ url: 'https://developer.mozilla.org/en-US/docs/Web/map', prompt: 'parameters' })
  assert.equal(calls.length, 1)

  // Fichier GitHub : lu en brut, texte rendu tel quel.
  restore()
  const rawCalls = []
  restore = setNetwork({
    requestText: async (url) => {
      rawCalls.push(url)
      return { text: 'const x = 1\n', type: 'text/plain', url }
    },
  })
  const raw = await fetchTool({ url: 'https://github.com/o/r/blob/main/src/x.js' })
  assert.deepEqual(rawCalls, ['https://raw.githubusercontent.com/o/r/main/src/x.js'])
  assert.match(raw.output, /^URL: https:\/\/raw\.githubusercontent\.com\/o\/r\/main\/src\/x\.js\nTitle: x\.js \(raw\.githubusercontent\.com\)\n\nconst x = 1\n\n\(Complete page: 11 characters/)
})

test('WebFetch : page longue tronquée, sélection selon le prompt, note exacte', async () => {
  const doc = longDoc().repeat(3)
  restore = setNetwork({ requestText: async (url) => ({ text: doc, type: 'text/markdown', url }) })
  const selected = await fetchTool({ url: 'https://docs.example.com/guide.md', prompt: 'configure retries with exponential backoff' })
  const file = selected.display.file
  assert.equal(fs.readFileSync(file, 'utf8'), `URL: https://docs.example.com/guide.md\nTitle: Client guide\n\n${doc.trim()}\n`)
  const note = selected.output.split('\n').at(-1)
  const m = /^\(Showing (\d+) of (\d+) characters, selected for your prompt\. The full text is saved at (.+): use Read with offset to see the rest\.\) Cite this page as \[Client guide\]\(https:\/\/docs\.example\.com\/guide\.md\)\.$/.exec(note)
  assert.ok(m, note)
  assert.equal(Number(m[2]), doc.trim().length)
  assert.ok(Number(m[1]) <= 20000)
  assert.equal(m[3], file)
  assert.match(selected.output, /exponential backoff with jitter/)

  const truncated = await fetchTool({ url: 'https://docs.example.com/other.md' })
  const note2 = truncated.output.split('\n').at(-1)
  assert.match(note2, /^\(Showing \d+ of \d+ characters\. The full text is saved at .+: use Read with offset to see the rest\.\) Cite this page as \[Client guide\]/)
  assert.ok(!note2.includes('selected for your prompt'))
})

test('WebFetch : erreurs réseau traduites en étapes suivantes', async () => {
  const failWith = (message) => setNetwork({ requestText: async () => { throw new Error(message) } })
  restore = failWith('Le site a répondu HTTP 404.')
  await assert.rejects(fetchTool({ url: 'https://example.com/missing' }), /HTTP 404 for https:\/\/example\.com\/missing\. The page does not exist.*WebSearch/)
  restore()
  restore = failWith('Format non pris en charge (application/pdf).')
  await assert.rejects(fetchTool({ url: 'https://example.com/a.pdf' }), /Unsupported content type \(application\/pdf\)/)
  restore()
  restore = failWith('La lecture web est limitée aux sites publics (adresses locales et privées interdites).')
  await assert.rejects(fetchTool({ url: 'https://intranet.example.com/' }), /only reads public websites; intranet\.example\.com resolves to a local or private address/)
  restore()
  restore = failWith('Page trop volumineuse (maximum 2 Mo).')
  await assert.rejects(fetchTool({ url: 'https://example.com/huge' }), /larger than 2 MB/)
  restore()
  restore = setNetwork({ requestText: async (url) => ({ text: 'PK\u0003\u0004\u0000\u0000binary', type: 'application/octet-stream', url }) })
  await assert.rejects(fetchTool({ url: 'https://example.com/file.zip' }), /binary content/)
  restore()
  restore = setNetwork({ requestText: async (url) => ({ text: '<html><body><div id="app"></div><script>boot()</script></body></html>', type: 'text/html', url }) })
  await assert.rejects(fetchTool({ url: 'https://spa.example.com/' }), /rendered by JavaScript/)
  await assert.rejects(WebFetch.prepare({ url: 'http://127.0.0.1:8080/' }), /local or private address/)
})

test('WebFetch : désactivable, schéma et alias', () => {
  assert.equal(WebFetch.enabled({ settings: { code: { webFetch: false } } }), false)
  assert.equal(WebFetch.enabled({ settings: { code: {} } }), true)
  assert.equal(WebFetch.kind, 'web')
  assert.equal(WebFetch.readOnly, true)
  assert.deepEqual(WebFetch.inputSchema.required, ['url'])
  assert.equal(WebFetch.aliases.link, 'url')
  assert.equal(WebFetch.aliases.query, 'prompt')
})

test('requestText : option types rétro-compatible (serveur local)', async (t) => {
  const bodies = {
    '/md': ['text/markdown; charset=utf-8', '# Title\n\nHello'],
    '/pdf': ['application/pdf', '%PDF-1.4'],
    '/json': ['application/json', '{"a":1}'],
    '/gz': ['text/x-python', zlib.gzipSync('print("hi")\n')],
  }
  const url = await serve(t, (req, res) => {
    const [type, body] = bodies[req.url]
    res.writeHead(200, { 'Content-Type': type, ...(req.url === '/gz' ? { 'Content-Encoding': 'gzip' } : {}) })
    res.end(body)
  })
  // Défaut inchangé : même liste, même message.
  await assert.rejects(requestText(`${url}/md`, { trustedOrigin: url }), { message: 'Format non pris en charge : utilisez une page HTML ou du texte.' })
  assert.equal((await requestText(`${url}/json`, { trustedOrigin: url })).text, '{"a":1}')
  // Avec types : familles « text/* », type exact, et type refusé nommé.
  const md = await requestText(`${url}/md`, { trustedOrigin: url, types: ['text/*'] })
  assert.deepEqual({ text: md.text, type: md.type }, { text: '# Title\n\nHello', type: 'text/markdown' })
  await assert.rejects(requestText(`${url}/json`, { trustedOrigin: url, types: ['text/*'] }), { message: 'Format non pris en charge (application/json).' })
  await assert.rejects(requestText(`${url}/pdf`, { trustedOrigin: url, types: web.FETCH_TYPES }), /application\/pdf/)
  assert.equal((await requestText(`${url}/gz`, { trustedOrigin: url, types: web.FETCH_TYPES })).text, 'print("hi")\n')
})

test('WebFetch de bout en bout via requestText (serveur local, types réels)', async (t) => {
  const url = await serve(t, (req, res) => {
    if (req.url === '/doc') {
      res.writeHead(200, { 'Content-Type': 'text/markdown' })
      return res.end('# Local doc\n\nSome **markdown** content.\n')
    }
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
    res.end(PAGE)
  })
  // Seule l'adresse change : types, en-têtes, décompression et limites restent ceux de WebFetch.
  restore = setNetwork({
    requestText: (target, options) => requestText(`${url}${new URL(target).pathname}`, { ...options, trustedOrigin: url }),
  })
  const doc = await fetchTool({ url: 'https://docs.example.org/doc' }, ctx({ sessionId: 'e2e' }))
  assert.match(doc.output, /\nTitle: Local doc\n\n# Local doc\n\nSome \*\*markdown\*\* content\.\n\n\(Complete page/)
  const page = await fetchTool({ url: 'https://docs.example.org/page' }, ctx({ sessionId: 'e2e' }))
  assert.match(page.output, /```js\nmap\(callbackFn\)/)
  assert.ok(page.display.file.includes(`${path.sep}code-web${path.sep}e2e${path.sep}`))
})

function searchResults(n, host = 'example.com') {
  return Array.from({ length: n }, (_, i) => ({ title: `Result [${i}]`, url: `https://${i % 2 ? 'docs.' : ''}${host}/p${i}`, snippet: `Snippet   ${i}\nline` }))
}

test('WebSearch : format exact, filtres de domaines, relance site:', async () => {
  const queries = []
  restore = setNetwork({
    webSearch: async ({ query }, { settings }) => {
      assert.ok(settings)
      queries.push(query)
      if (query.includes('site:python.org')) return { query, results: [{ title: 'Py', url: 'https://docs.python.org/3/x', snippet: 'py doc' }] }
      return { query, results: searchResults(3) }
    },
  })
  const res = await WebSearch.execute({ query: 'hector code' }, ctx())
  assert.equal(res.output, [
    'Web search results for "hector code":',
    '',
    '1. [Result 0](https://example.com/p0)',
    '   Snippet 0 line',
    '2. [Result 1](https://docs.example.com/p1)',
    '   Snippet 1 line',
    '3. [Result 2](https://example.com/p2)',
    '   Snippet 2 line',
    '',
    'These are leads, not evidence: read the relevant pages with WebFetch before relying on details, and cite them as Markdown links.',
  ].join('\n'))
  assert.deepEqual(res.display, { query: 'hector code', results: [
    { title: 'Result [0]', url: 'https://example.com/p0', snippet: 'Snippet 0 line' },
    { title: 'Result [1]', url: 'https://docs.example.com/p1', snippet: 'Snippet 1 line' },
    { title: 'Result [2]', url: 'https://example.com/p2', snippet: 'Snippet 2 line' },
  ] })
  const allowed = await WebSearch.execute({ query: 'qq', allowed_domains: ['https://docs.example.com/'] }, ctx())
  assert.deepEqual(allowed.display.results.map((r) => r.url), ['https://docs.example.com/p1'])
  const sub = await WebSearch.execute({ query: 'qq', allowed_domains: ['example.com'], blocked_domains: ['docs.example.com'] }, ctx())
  assert.deepEqual(sub.display.results.map((r) => r.url), ['https://example.com/p0', 'https://example.com/p2'])
  queries.length = 0
  const site = await WebSearch.execute({ query: 'asyncio', allowed_domains: ['python.org'] }, ctx())
  assert.deepEqual(queries, ['asyncio', 'asyncio site:python.org'])
  assert.match(site.output, /^Web search results for "asyncio site:python\.org":\n\n1\. \[Py\]\(https:\/\/docs\.python\.org\/3\/x\)/)
})

test('WebSearch : aucun résultat, erreurs, activation', async () => {
  restore = setNetwork({ webSearch: async ({ query }) => ({ query, results: [] }) })
  const none = await WebSearch.execute({ query: 'zzqx' }, ctx())
  assert.match(none.output, /^No results found for "zzqx"\.\n\nSearch again with different words/)
  await assert.rejects(WebSearch.execute({ query: 'a' }, ctx()), /too short/)
  restore()
  restore = setNetwork({ webSearch: async () => { throw new Error('Aucun moteur n’a répondu. Vérifiez la connexion réseau.') } })
  await assert.rejects(WebSearch.execute({ query: 'test' }, ctx()), /^Error: No search engine answered|No search engine answered/)
  assert.equal(WebSearch.enabled({ settings: { tools: {}, code: {} } }), true)
  assert.equal(WebSearch.enabled({ settings: { tools: {}, code: { webSearch: false } } }), false)
  assert.equal(WebSearch.enabled({ settings: { tools: { searchProvider: 'brave' }, code: {} } }), false)
  assert.equal(WebSearch.enabled({ settings: { tools: { searchProvider: 'brave', searchApiKey: 'k' }, code: {} } }), true)
  const normalized = WebSearch.normalize({ query: '  x y ', allowed_domains: 'a.com, www.b.org' })
  assert.deepEqual(normalized, { query: 'x y', allowed_domains: ['a.com', 'b.org'] })
  assert.equal(WebSearch.inputSchema.properties.query.minLength, 2)
})

test('contrat des outils web', () => {
  assert.deepEqual(web.tools.map((t) => t.name), ['WebSearch', 'WebFetch'])
  for (const tool of web.tools) {
    assert.equal(tool.kind, 'web')
    assert.equal(tool.readOnly, true)
    assert.equal(tool.inputSchema.additionalProperties, false)
    assert.ok(tool.description.length > 200)
  }
})

test('WebFetch sur une adresse locale : renvoi vers le navigateur et une capture plutôt que curl (n° 26)', async () => {
  const withBrowser = ctx({ toolset: { byName: { BrowserNavigate: {} } } })
  for (const url of ['http://127.0.0.1:4180/ticket.html', 'http://localhost:5173/']) {
    await assert.rejects(WebFetch.prepare({ url }, withBrowser), (err) => {
      assert.ok(err.message.startsWith(`WebFetch only reads public websites, and ${url} is a local address. Next: to see this page as the user sees it, open it in the built-in browser with BrowserNavigate {"url": "${url}"}, then take a screenshot with BrowserAction {"action": "screenshot"}; the HTML source (curl) does not show the layout or what scripts draw. To query a local API, use Bash`), err.message)
      return true
    })
  }
  // Sans navigateur intégré : le message d'avant (curl, Read).
  await assert.rejects(WebFetch.prepare({ url: 'http://localhost:5173/' }, ctx()), /is a local or private address\. To query a local server, use Bash \(e\.g\. curl\); to read a local file, use Read\./)
  // Nom public qui se résout en adresse privée : même renvoi.
  restore = setNetwork({ requestText: async () => { throw new Error('Seuls les sites publics sont permis (adresses privées refusées).') } })
  await assert.rejects(fetchTool({ url: 'https://intranet.example.com/' }, withBrowser), /is a local address\. Next: to see this page as the user sees it, open it in the built-in browser with BrowserNavigate \{"url": "https:\/\/intranet\.example\.com\/"\}/)
})

test('WebFetch : page presque vide → ouvrir dans le navigateur intégré s’il est là ; PDF → curl puis Read', async () => {
  restore = setNetwork({ requestText: async (url) => ({ text: '<html><body><div id="root"></div><noscript>Enable JavaScript</noscript></body></html>', type: 'text/html', url }) })
  const withBrowser = ctx({ toolset: { byName: { BrowserNavigate: {} } } })
  // Aucun texte : l'erreur mène au navigateur intégré, ou à une autre source sans lui.
  await assert.rejects(fetchTool({ url: 'https://app.example.com/' }, withBrowser), /the page is built by JavaScript, which WebFetch does not run\. Next: open it in the built-in browser with BrowserNavigate \{"url": "https:\/\/app\.example\.com\/"\}/)
  await assert.rejects(fetchTool({ url: 'https://app.example.com/bare' }), /probably rendered by JavaScript\. Try another source/)

  // Un peu de texte (page d'attente) : note en fin de résultat.
  restore()
  restore = setNetwork({ requestText: async (url) => ({ text: '<html><head><title>Client Challenge</title></head><body><p>Checking your browser…</p></body></html>', type: 'text/html', url }) })
  const thin = await fetchTool({ url: 'https://shop.example.com/' }, withBrowser)
  assert.match(thin.output, /\nLittle text came back: the page may be built by JavaScript or show a placeholder\. Next: open it in the built-in browser with BrowserNavigate \{"url": "https:\/\/shop\.example\.com\/"\}/)
  const plain = await fetchTool({ url: 'https://shop.example.com/other' })
  assert.doesNotMatch(plain.output, /BrowserNavigate/)
  // Réponse JSON ou texte courte par nature : pas de note « page JavaScript » (essai n° 60).
  restore()
  restore = setNetwork({ requestText: async (url) => ({ text: '{"amount":1,"base":"GBP","date":"2026-12-17","rates":{"EUR":1.1926}}', type: 'application/json', url }) })
  const json = await fetchTool({ url: 'https://api.example.com/latest?from=GBP&to=EUR' }, withBrowser)
  assert.match(json.output, /"EUR": 1\.1926/)
  assert.doesNotMatch(json.output, /Little text came back|BrowserNavigate/)
  restore()
  restore = setNetwork({ requestText: async (url) => ({ text: 'OK', type: 'text/plain', url }) })
  assert.doesNotMatch((await fetchTool({ url: 'https://status.example.com/health' }, withBrowser)).output, /Little text came back/)

  restore()
  restore = setNetwork({ requestText: async () => { throw new Error('Format non pris en charge (application/pdf)') } })
  await assert.rejects(fetchTool({ url: 'https://example.com/doc.pdf' }), /For a PDF or an image, download it with a shell command \(curl -L -o <file> "<url>"\) and read the file with Read, which shows PDF pages/)
  assert.match(WebFetch.description, /without running JavaScript.*Open such a page in the built-in browser/s)
})

test('WebFetch : gros JSON coupé au milieu, coupes numérotées et invitation à Grep (essais Qwen4, n° 7)', async () => {
  const versions = []
  for (let major = 25; major >= 18; major--) for (let minor = 30; minor >= 0; minor--) versions.push({ version: `v${major}.${minor}.0`, date: '2026-01-01', files: ['linux-x64', 'win-x64-msi', 'osx-arm64-tar'], npm: '11.0.0', lts: major % 2 === 0 ? 'Krypton' : false })
  const text = `[\n${versions.map((v) => JSON.stringify(v)).join(',\n')}\n]`
  restore = setNetwork({ requestText: async (url) => ({ text, type: 'application/json', url }) })
  const r = await fetchTool({ url: 'https://nodejs.org/dist/index.json', prompt: 'latest v24 version' })
  assert.match(r.output, /This is JSON \(a list of 248 elements\) and only parts of it are shown/)
  assert.match(r.output, /Grep on .+index|Grep on /)
  const saved = fs.readFileSync(r.display.file, 'utf8').split('\n')
  const marks = [...r.output.matchAll(/\[… lines (\d+)–(\d+) of the saved file omitted \((\d+) lines\) …\]/g)]
  assert.ok(marks.length > 0, 'les coupes disent quelles lignes manquent')
  for (const [, a, b, n] of marks) {
    assert.equal(Number(b) - Number(a) + 1, Number(n))
    // Les lignes annoncées comme omises ne sont pas dans l'extrait, celles qui les bordent oui.
    assert.ok(!r.output.includes(saved[Number(a) - 1]), `ligne ${a} omise`)
    assert.ok(Number(b) >= saved.length - 1 || !r.output.includes(saved[Number(b) - 1]), `ligne ${b} omise`)
  }
  // Sans prompt : coupe en fin, numérotée aussi.
  const plain = await fetchTool({ url: 'https://nodejs.org/dist/index2.json' })
  const end = /\[… lines (\d+)–(\d+) of the saved file omitted/.exec(plain.output)
  assert.ok(end)
  const savedPlain = fs.readFileSync(plain.display.file, 'utf8').split('\n')
  assert.ok(!plain.output.includes(savedPlain[Number(end[1]) - 1]))
  assert.ok(plain.output.includes(savedPlain[Number(end[1]) - 2]), 'la ligne d’avant la coupe est montrée')
})
