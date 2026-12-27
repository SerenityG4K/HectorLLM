'use strict'

// Navigateur intégré dans le Chat (utils/tools/browser.js) : outils browser_* repris d'Hector Code,
// un navigateur par discussion (session « chat-<id> »), accord par la carte du chat, jamais de
// fichier local, textes réécrits pour le Chat. Partie réelle avec Edge (ou Chrome) sans fenêtre,
// sautée proprement s'il est absent : un tour complet de runChat sur un petit site local.

const { describe, test, before, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-chat-browser-data-'))
process.env.HECTOR_DATA_DIR = dataDir

const chatBrowser = require('../utils/tools/browser')
const { registry, getTools, definition, validateArguments, DISCOVERY_PROMPT, validateSettings } = require('../utils/tools')
const { runChat } = require('../utils/tools/run')
const approvals = require('../utils/tools/approvals')
const B = require('../utils/code/browser')
const headless = require('../utils/code/browser/headless')
const settingsModel = require('../models/setting')
const convo = require('../models/conversation')

const EDGE = headless.findBrowser()
const NO_EDGE = !EDGE && 'Edge / Chrome absent : tests du navigateur réel sautés'

after(async () => {
  await B.reset().catch(() => {})
  try { require('../utils/database').getDb().close() } catch { /* jamais ouverte */ }
  for (let i = 0; i < 5; i++) {
    try { fs.rmSync(dataDir, { recursive: true, force: true }); break } catch { await new Promise((r) => setTimeout(r, 300)) }
  }
})

const tool = (name) => registry.find((t) => t.name === name)
const settingsWith = (tools) => ({ ...settingsModel.loadSettings(), tools: { ...settingsModel.loadSettings().tools, enabled: true, ...tools } })

test('registre : neuf outils browser_*, navigation chargée d’office, réglage tools.browser (actif par défaut)', () => {
  const names = chatBrowser.tools.map((t) => t.name)
  assert.deepEqual(names, ['browser_navigate', 'browser_read_page', 'browser_find', 'browser_action', 'browser_form_input', 'browser_page_text', 'browser_listen', 'browser_javascript', 'browser_tabs'])
  assert.deepEqual(chatBrowser.tools.filter((t) => t.core).map((t) => t.name), ['browser_navigate'])
  assert.equal(settingsModel.loadSettings().tools.browser, true)
  assert.deepEqual(getTools(settingsWith({})).filter((t) => t.group === 'browser').map((t) => t.name), names)
  assert.equal(getTools(settingsWith({ browser: false })).filter((t) => t.group === 'browser').length, 0)
  // Régénération (lecture seule) : on lit et on navigue, on n'agit pas.
  assert.deepEqual(getTools(settingsWith({}), { readOnly: true }).filter((t) => t.group === 'browser').map((t) => t.name), ['browser_navigate', 'browser_read_page', 'browser_find', 'browser_page_text', 'browser_listen', 'browser_tabs'])
  validateSettings({ browser: false })
  assert.throws(() => validateSettings({ browser: 'oui' }), /browser doit être un booléen/)
  assert.match(DISCOVERY_PROMPT, /browser \(a real browser\nwith this conversation's own tabs and sign-ins/)
})

test('définitions : textes du Chat (outils renommés, ni Read, ni curl, ni fichiers du projet)', () => {
  for (const t of chatBrowser.tools) {
    const def = definition(t).function
    const text = def.description + JSON.stringify(def.parameters)
    assert.doesNotMatch(text, /\bBrowser[A-Z]\w+/, `${t.name} cite un outil de Code`)
    assert.doesNotMatch(text, /(with|use) Read\b|Read \{|WebFetch|curl|file:\/\/\/C:|project/, `${t.name} parle de Code`)
  }
  assert.match(definition(tool('browser_navigate')).function.description, /Each conversation has its own browser: its own tabs, cookies and sign-ins\./)
  assert.match(definition(tool('browser_navigate')).function.description, /Local files \(file:\/\/, paths on this computer\) cannot be opened from the chat\./)
  assert.match(definition(tool('browser_read_page')).function.description, /Use the refs with browser_action \(click, hover, scroll_to\), browser_form_input/)
})

test('arguments : alias et remises en forme d’Hector Code avant la validation', () => {
  assert.deepEqual(validateArguments(tool('browser_navigate'), { link: 'example.com' }), { url: 'example.com' })
  assert.deepEqual(validateArguments(tool('browser_action'), { action: 'scroll_down', amount: 2 }), { action: 'scroll', scroll_direction: 'down', scroll_amount: 2 })
  assert.deepEqual(validateArguments(tool('browser_action'), JSON.stringify({ action: 'left_click', x: 10, y: 20 })), { action: 'left_click', coordinate: [10, 20] })
  assert.throws(() => validateArguments(tool('browser_action'), { action: 'voler' }), /Arguments invalides/)
})

test('textes : consignes propres à Code réécrites pour le Chat', () => {
  const t = chatBrowser.chatText
  assert.equal(t('Next: read the page with BrowserReadPage or BrowserPageText; use BrowserAction {"action":"screenshot"}.'), 'Next: read the page with browser_read_page or browser_page_text; use browser_action {"action":"screenshot"}.')
  assert.equal(t('This tab shows a PDF in the browser\'s PDF viewer, for the user to see: its text is not part of the web page, so BrowserPageText, BrowserReadPage and BrowserFind find nothing in it. To read the PDF, download it with a shell command (curl -L -o <file> "<url>"), then read the file with Read (pages: "1-5"): each page comes as its text and its image.'),
    'This tab shows a PDF in the browser\'s PDF viewer, for the user to see: its text is not part of the web page, so browser_page_text, browser_read_page and browser_find find nothing in it. Screenshots (browser_action "screenshot", then "scroll") show its pages as the user sees them.')
  assert.equal(t('Next: to see more pages, scroll down (BrowserAction {"action":"scroll"}) and take another screenshot; to read its text, use Read on the PDF file (download it first if it is online).'), 'Next: to see more pages, scroll down (browser_action {"action":"scroll"}) and take another screenshot.')
  assert.match(t('x\nNext: to read the file, download it with a shell command (curl -L -o <file> "<url>"), then read it with Read (which shows PDF pages and images).'), /^x\nNext: tell the user this address is a file download; they can download it from the browser pane/)
  assert.equal(t('Next: if this page\'s layout matters, also check it at phone size: BrowserResize {"preset":"mobile"}, then take a screenshot (scroll down if needed). To act on what you see, use BrowserFind.'), 'Next: To act on what you see, use browser_find.')
  assert.equal(t('Next: look for the error in the server\'s own output (the terminal, task or log of the dev server); once it is fixed, reload with BrowserNavigate {"url": "reload"}.'), 'Next: the site failed on its side; try again later, or reload with browser_navigate {"url": "reload"}.')
})

test('accord : site nouveau et réseau local demandés, domaine accordé retenu par discussion, fichiers refusés', () => {
  const nav = tool('browser_navigate')
  const ask = (t, args, conv = 'c1') => t.approval(validateArguments(t, args), { conversationId: conv })
  assert.deepEqual(ask(nav, { url: 'https://example.com/a' }), { kind: 'browser', action: 'open', tool: 'browser_navigate', domain: 'example.com', url: 'https://example.com/a', title: 'Ouvrir example.com dans le navigateur' })
  assert.equal(ask(nav, { url: 'http://localhost:5173' }).domain, 'localhost', 'réseau local : demandé dans le Chat')
  assert.equal(ask(nav, { url: 'about:blank' }), null)
  assert.equal(ask(nav, { url: 'back' }), null, 'historique de l’onglet')
  assert.throws(() => ask(nav, { url: 'file:///C:/Users/x/secret.txt' }), /cannot open local files/)
  assert.throws(() => ask(nav, { url: 'C:\\Users\\x\\secret.txt' }), /cannot open local files/)
  assert.equal(ask(tool('browser_tabs'), { action: 'create', url: 'example.org' }).domain, 'example.org')
  assert.equal(ask(tool('browser_tabs'), { action: 'list' }), null)
  // Lecture : jamais demandée ; action dans un onglet vide : refusée, il n'y a pas de site à accorder.
  assert.equal(ask(tool('browser_read_page'), {}), null)
  assert.throws(() => ask(tool('browser_action'), { action: 'left_click', coordinate: [1, 2] }), /no web page/)
  // Domaine accordé dans une discussion : plus de demande là, toujours dans une autre.
  B.approveDomain(chatBrowser.browserKey('c1'), 'example.com')
  assert.equal(ask(nav, { url: 'https://example.com/b' }), null)
  assert.equal(ask(nav, { url: 'https://example.com/b' }, 'c2').domain, 'example.com')
})

test('sessions : navigateurs des discussions annoncés au client, oubliés avec la discussion', async () => {
  const c = convo.createConversation({ id: 'conv-navigateur', title: 'Avec navigateur' })
  assert.ok(chatBrowser.existingSessions().includes('chat-conv-navigateur'))
  const forgotten = []
  const real = B.forgetSession
  B.forgetSession = async (id) => { forgotten.push(id) }
  try {
    const { createApp } = require('../app')
    const server = http.createServer(createApp())
    await new Promise((r) => server.listen(0, '127.0.0.1', r))
    const res = await fetch(`http://127.0.0.1:${server.address().port}/api/conversations/${c.id}`, { method: 'DELETE' })
    assert.ok(res.ok, String(res.status))
    server.closeAllConnections()
    await new Promise((r) => server.close(r))
  } finally { B.forgetSession = real }
  assert.deepEqual(forgotten, ['chat-conv-navigateur'])
  assert.ok(!chatBrowser.existingSessions().includes('chat-conv-navigateur'))
})

// --- Pages que web_fetch ne sait pas lire -------------------------------------------------------

test('web_fetch : page construite par JavaScript → browser_navigate, seulement s’il est appelable', async (t) => {
  const { fetchNext } = require('../utils/tools/web')
  const long = 'Une vraie phrase de contenu. '.repeat(30)
  const pages = {
    '/vide': ['text/html', '<html><head><title>Appli</title></head><body><div id="root"></div><noscript>Activez JavaScript</noscript><script src="/app.js"></script></body></html>'],
    '/attente': ['text/html; charset=utf-8', '<html><head><title>Boutique</title></head><body><p>Chargement…</p></body></html>'],
    '/pleine': ['text/html', `<html><head><title>Article</title></head><body><p>${long}</p></body></html>`],
    '/api': ['application/json', '{"EUR":1.19}'],
    '/texte-vide': ['text/plain', ''],
  }
  const site = http.createServer((req, res) => {
    if (req.url === '/ancienne') { res.writeHead(302, { Location: 'http://spa.example.com/vide' }); return res.end() }
    res.writeHead(200, { 'Content-Type': pages[req.url][0] })
    res.end(pages[req.url][1])
  })
  await new Promise((r) => site.listen(0, '127.0.0.1', r))
  t.after(() => new Promise((r) => { site.closeAllConnections(); site.close(r) }))
  // Nom public résolu sans réseau, connexion ramenée au petit site local.
  t.mock.method(require('node:dns/promises'), 'lookup', async () => [{ address: '93.184.216.34', family: 4 }])
  const request = http.request
  t.mock.method(http, 'request', (url, options, cb) => url.hostname === 'spa.example.com'
    ? request(`http://127.0.0.1:${site.address().port}${url.pathname}`, { ...options, lookup: undefined }, cb)
    : request(url, options, cb))

  const read = async (page, { tools = {}, only = null, ...context } = {}) => {
    const settings = settingsWith({ webFetch: true, ...tools })
    const url = 'http://spa.example.com' + page
    const events = []
    await runChat({
      provider: scripted([{ calls: [['web_fetch', { url }]] }, { text: 'Fini.' }]),
      messages: [{ role: 'user', content: `Lis ${url}` }],
      tools: getTools(settings).filter((x) => !only || only.includes(x.name)),
      context: { conversationId: 'conv-pages', deferredTools: true, settings, getSettings: () => settings, ...context },
      onToken: () => {},
      onTool: (e) => { if (e.status === 'success' || e.status === 'error') events.push(e) },
    })
    assert.equal(events.length, 1)
    return events[0]
  }

  // Aucun texte : l'erreur donne l'appel suivant, avec l'adresse finale après redirection.
  for (const page of ['/vide', '/ancienne']) {
    const empty = await read(page)
    assert.equal(empty.status, 'error')
    assert.match(empty.error, /construite par JavaScript, que web_fetch n’exécute pas\. Ensuite : .*browser_navigate \{"url": "http:\/\/spa\.example\.com\/vide"\}, puis lisez-la avec browser_page_text/)
  }
  // Presque aucun texte : la page n'est pas donnée pour lue en entier, le lien à citer reste.
  const thin = (await read('/attente')).result
  assert.equal(thin.content, 'Chargement…')
  assert.match(thin.next, /^Little text came back \(11 characters\): .*If what you need is not in this text, open the page .*browser_navigate \{"url": "http:\/\/spa\.example\.com\/attente"\}, then read it with browser_page_text\. .*\[Boutique\]\(http:\/\/spa\.example\.com\/attente\)/)
  assert.doesNotMatch(thin.next, /Complete page text/)
  assert.match((await read('/attente', { promptProfile: 'large' })).result.next, /^Little text came back .*The built-in browser \(browser_navigate\) shows it as a person would see it\.$/)
  // Page normale, ou réponse courte par nature (JSON, texte) : rien ne change.
  assert.match((await read('/pleine')).result.next, /^Complete page text\./)
  assert.match((await read('/api')).result.next, /^Complete page text\./)
  assert.doesNotMatch((await read('/texte-vide')).error, /browser_navigate/)

  // Navigateur coupé, absent du tour (recherche approfondie) ou personne pour donner l'accord
  // (tâche planifiée) : il n'est pas proposé.
  for (const without of [{ tools: { browser: false } }, { only: ['web_search', 'web_fetch'] }, { scheduled: true }]) {
    assert.equal((await read('/vide', without)).error, 'Aucun texte lisible dans cette page. Le site peut nécessiter JavaScript.')
    assert.doesNotMatch((await read('/attente', without)).result.next, /browser|Little text/)
  }
  assert.match(fetchNext({ truncated: false, totalCharacters: 11, url: 'https://exemple.fr/', title: 'x' }), /^Complete page text\./)
})

// --- Navigateur réel ----------------------------------------------------------------------------

function startSite() {
  const pages = {
    '/': '<!doctype html><html><head><title>Accueil du test</title></head><body><h1>Bonjour du site</h1><p>Un paragraphe à lire.</p><button onclick="document.title=\'Bouton cliqué\'">Envoyer</button></body></html>',
  }
  const server = http.createServer((req, res) => {
    const body = pages[req.url.split('?')[0]]
    if (!body) { res.writeHead(404); return res.end('absent') }
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
    res.end(body)
  })
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server)))
}

/** Faux modèle : une étape par tour (appels d'outils, ou texte) ; une étape peut lire l'historique. */
function scripted(steps) {
  const seen = []
  let i = 0
  return {
    seen,
    model: 'faux',
    async streamChat({ messages, tools, onToken }) {
      seen.push({ messages: structuredClone(messages), tools: tools.map((t) => t.function.name) })
      let step = steps[Math.min(i++, steps.length - 1)]
      if (typeof step === 'function') step = step(messages)
      if (step.text) { onToken(step.text); return {} }
      return { toolCalls: step.calls.map((c, n) => ({ id: `call_${i}_${n}`, name: c[0], arguments: c[1] })) }
    },
  }
}

async function chatTurn({ conversationId, steps, answer = 'once' }) {
  const settings = settingsWith({})
  const provider = scripted(steps)
  const events = []
  const journal = []
  await runChat({
    provider,
    messages: [{ role: 'system', content: 'test' }, { role: 'user', content: 'Ouvre le site de test.' }],
    tools: getTools(settings),
    context: { conversationId, deferredTools: true, settings, getSettings: () => settings, userContent: 'Ouvre le site de test.' },
    journal,
    signal: new AbortController().signal,
    onToken: () => {},
    onTool: (e) => {
      const i = events.findIndex((x) => x.id === e.id)
      if (i === -1) events.push(e)
      else events[i] = e
      if (e.status === 'approval') setImmediate(() => approvals.answer({ conversationId, toolCallId: e.id, decision: answer }))
    },
  })
  return { events, journal, provider }
}

describe('Edge sans fenêtre : un tour du Chat dans le navigateur', { skip: NO_EDGE }, () => {
  let site
  let base
  before(async () => {
    site = await startSite()
    base = `http://127.0.0.1:${site.address().port}`
    B.configure({ idleMs: 0 })
  })
  after(async () => {
    await B.reset()
    await new Promise((r) => site.close(r))
  })

  test('ouvre (avec accord), lit, capture et clique ; textes et images du Chat ; une discussion ne voit pas le navigateur d’une autre', async () => {
    const { events, journal, provider } = await chatTurn({
      conversationId: 'conv-site',
      steps: [
        { calls: [['browser_navigate', { url: base + '/' }]] },
        { calls: [['browser_read_page', { filter: 'interactive' }]] },
        { calls: [['browser_action', { action: 'screenshot' }]] },
        (messages) => {
          const tree = messages.filter((m) => m.role === 'tool' && m.name === 'browser_read_page').pop()
          const ref = /button "Envoyer" \[(ref_\d+)\]/.exec(JSON.parse(tree.content).result)?.[1]
          assert.ok(ref, tree.content)
          return { calls: [['browser_action', { action: 'left_click', ref }]] }
        },
        { text: 'Le site dit bonjour.' },
      ],
    })
    assert.deepEqual(events.map((e) => [e.name, e.status]), [['browser_navigate', 'success'], ['browser_read_page', 'success'], ['browser_action', 'success'], ['browser_action', 'success']])
    // Réseau local : accord demandé une fois (carte du Chat), pas pour le clic qui suit.
    assert.equal(events[0].approved, 'once')
    assert.equal(events[3].approved, undefined)
    // L'interface reçoit la forme display de Code (miniature comprise), le modèle le texte.
    assert.equal(events[0].browser.title, 'Accueil du test')
    assert.equal(events[0].browser.backend, 'headless')
    assert.match(events[2].browser.image.thumb, /^data:image\/jpeg;base64,/)
    assert.equal(events[2].browser.image.path, undefined, 'pas de chemin du serveur')
    const results = journal.filter((m) => m.role === 'tool').map((m) => JSON.parse(m.content))
    assert.match(results[0].result, /^Opened .* — "Accueil du test" \(HTTP 200\) in tab t\w+\./)
    assert.match(results[0].result, /Browser tools now loaded: browser_read_page, browser_find, browser_action, browser_form_input, browser_page_text, browser_listen, browser_tabs\./)
    assert.match(results[0].result, /Next: read the page with browser_read_page/)
    for (const r of results) assert.doesNotMatch(r.result, /\bBrowser[A-Z]\w+/)
    assert.equal(results[2].imageData, undefined, 'image retirée du résultat texte')
    assert.ok(journal.some((m) => m.role === 'user' && Array.isArray(m.content) && m.content.some((p) => p.type === 'image_url' && p.image_url.url.startsWith('data:image/jpeg'))), 'capture jointe pour le modèle')
    assert.match(results[3].result, /^Clicked button "Envoyer" \[ref_\d+\]/)
    // Les outils chargés par la navigation sont proposés au tour de modèle suivant.
    assert.ok(provider.seen[1].tools.includes('browser_read_page'))
    assert.ok(!provider.seen[0].tools.includes('browser_read_page'), 'différés avant la première page')

    // Une autre discussion : son propre navigateur, sans les onglets de la première.
    const other = await chatTurn({ conversationId: 'conv-autre', steps: [{ calls: [['browser_navigate', { url: 'about:blank' }]] }, { calls: [['browser_tabs', {}]] }, { text: 'ok' }] })
    const tabs = other.events[1].browser.tabs
    assert.equal(tabs.length, 1)
    assert.equal(tabs[0].url, 'about:blank')
    const first = await chatTurn({ conversationId: 'conv-site', steps: [{ calls: [['browser_navigate', { url: 'about:blank' }]] }, { calls: [['browser_tabs', {}]] }, { text: 'ok' }] })
    assert.equal(first.events[1].browser.tabs.length, 1, 'la première discussion garde son onglet, sans celui de l’autre')
  })

  test('fichier local et refus de l’utilisateur : erreur pour le modèle, rien d’ouvert', async () => {
    const { events, journal } = await chatTurn({
      conversationId: 'conv-refus',
      answer: 'deny',
      steps: [{ calls: [['browser_navigate', { url: 'file:///C:/Windows/win.ini' }], ['browser_navigate', { url: 'https://example.com/' }]] }, { text: 'Compris.' }],
    })
    assert.deepEqual(events.map((e) => e.status), ['error', 'error'])
    assert.match(events[0].error, /cannot open local files/)
    assert.equal(events[0].approved, undefined, 'aucune carte pour un fichier')
    assert.equal(events[1].approved, 'deny')
    assert.match(events[1].error, /The user declined/)
    const results = journal.filter((m) => m.role === 'tool').map((m) => JSON.parse(m.content))
    assert.match(results[1].error, /do not open this site or act on this page again unless they ask/)
  })
})
