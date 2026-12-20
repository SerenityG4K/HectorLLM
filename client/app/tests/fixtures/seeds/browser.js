'use strict'
// Complément « browser » du serveur de test (scénario demo+browser) : un petit site local
// sur un second port (l'origine du serveur d'Hector est refusée par la politique d'URL) et
// des routes /fixture/browser/* qui pilotent le VRAI gestionnaire du navigateur du serveur
// (même processus) : événements bruts envoyés à l'hôte, état reçu, onglets ouverts par le
// serveur, évaluation par CDP dans une page du panneau, exécution directe d'un outil
// Browser* (sans modèle). Sert aux tests du protocole hôte du client et à l'essai réel avec
// WebView2.
//
//   GET  /fixture/browser/info               { siteUrl, hostConnected, host: <état reçu>, status }
//   POST /fixture/browser/send   <événement>  envoyé tel quel au client (open, close, show…)
//   POST /fixture/browser/open   { url }      gestionnaire.openTab → { tabId }
//   POST /fixture/browser/eval   { tabId, expression } → { value } (CDP Runtime.evaluate)
//   POST /fixture/browser/tool   { name, input, sessionId? } → { output, display } (outil réel)
//   POST /fixture/browser/dialog { tabId, accept }     ferme un dialogue JavaScript (session CDP du serveur)

const http = require('node:http')
const path = require('node:path')
const fs = require('node:fs')

const STYLE = `
  body { font: 15px/1.5 "Segoe UI", system-ui, sans-serif; margin: 0; color: #24292f; background: #fff; }
  header { background: #2f6f73; color: #fff; padding: 18px 28px; }
  header h1 { margin: 0; font-size: 22px; font-weight: 600; }
  main { padding: 20px 28px; max-width: 720px; }
  .card { border: 1px solid #d0d7de; border-radius: 10px; padding: 14px 18px; margin: 14px 0; }
  button { font: inherit; padding: 6px 14px; border-radius: 6px; border: 1px solid #2f6f73; background: #2f6f73; color: #fff; cursor: pointer; }
  a { color: #0b62c4; margin-right: 14px; }
  @media (prefers-color-scheme: dark) { body { background: #16191d; color: #e6edf3; } .card { border-color: #30363d; } }
`

function page(title, body) {
  return `<!doctype html><html lang="fr"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>${title}</title><style>${STYLE}</style></head><body>${body}</body></html>`
}

const PAGES = {
  '/': page('Accueil de test', `
    <header><h1>Site de démonstration</h1></header>
    <main>
      <p>Page servie par le serveur de test pour vérifier le navigateur intégré d’Hector Code.</p>
      <div class="card">
        <label for="nom">Nom</label> <input id="nom" placeholder="Votre nom">
        <button id="envoyer" onclick="document.getElementById('etat').textContent = 'Envoyé'">Envoyer</button>
        <p id="etat">En attente</p>
      </div>
      <p><a href="/deux">Deuxième page</a><a href="/deux" target="_blank">Dans un nouvel onglet</a><a href="/rapport.bin">Télécharger le rapport</a></p>
      <p><button id="alerte" onclick="alert('Bonjour depuis la page')">Afficher une alerte</button></p>
    </main>`),
  '/deux': page('Deuxième page', `<header><h1>Deuxième page</h1></header><main><p>Arrivé par un lien.</p><p><a href="/">Retour à l’accueil</a></p></main>`),
}

module.exports = (ctx) => {
  const { app, requireServer, dataDir } = ctx
  const B = requireServer('utils/code/browser')
  const registry = requireServer('utils/code/tools/index')
  const browserTools = requireServer('utils/code/tools/browser')
  const host = B.host
  // Le panneau du client seulement : jamais d'Edge sans fenêtre lancé par les tests.
  const settings = { code: { browserBackend: 'pane' } }
  B.updateConfig(settings)

  const site = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://x')
    if (url.pathname === '/rapport.bin') {
      res.writeHead(200, { 'Content-Type': 'application/octet-stream', 'Content-Disposition': 'attachment; filename="rapport.bin"' })
      return res.end(Buffer.alloc(2048, 7))
    }
    const html = PAGES[url.pathname]
    if (!html) {
      res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' })
      return res.end('Introuvable')
    }
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
    res.end(html)
  })
  site.listen(0, '127.0.0.1')
  const siteUrl = () => `http://127.0.0.1:${site.address()?.port}/`

  const projectDir = path.join(dataDir, 'browser-project')
  fs.mkdirSync(projectDir, { recursive: true })
  // `sessionId` : session de l'appel (un navigateur par session, n° 24 des essais Qwen4).
  const toolCtx = (sessionId = 'fixture-browser') => ({
    sessionId, root: projectDir, projectRoot: projectDir, dirs: [projectDir], cwd: projectDir,
    settings, signal: AbortSignal.timeout(60000), mode: 'default',
  })

  const fail = (res, err) => res.status(500).json({ error: String(err?.message || err) })

  app.get('/fixture/browser/info', (_req, res) => {
    res.json({ siteUrl: siteUrl(), hostConnected: host.connected, host: host.state, status: B.status() })
  })

  app.post('/fixture/browser/send', (req, res) => {
    res.json({ sent: host.send(req.body || {}) })
  })

  app.post('/fixture/browser/open', async (req, res) => {
    try {
      const tabId = await B.openTab(String(req.body?.url || ''), { foreground: req.body?.foreground !== false, settings })
      res.json({ tabId })
    } catch (err) { fail(res, err) }
  })

  app.post('/fixture/browser/eval', async (req, res) => {
    try {
      const page = await B.page(req.body?.tabId || null, { settings, create: false })
      if (!page) return res.status(404).json({ error: 'aucun onglet' })
      const r = await page.send('Runtime.evaluate', { expression: String(req.body?.expression || ''), returnByValue: true, awaitPromise: true }, { timeoutMs: 10000 })
      res.json({ value: r.result?.value ?? null, type: r.result?.type, url: page.url, title: page.title, tabId: page.tabId })
    } catch (err) { fail(res, err) }
  })

  app.post('/fixture/browser/tool', async (req, res) => {
    try {
      const tool = browserTools.tools.find((t) => t.name === req.body?.name)
      if (!tool) return res.status(404).json({ error: 'outil inconnu' })
      const input = registry.validateInput(tool, registry.normalizeArgs(tool, req.body?.input || {}))
      const r = await tool.execute(input, toolCtx(typeof req.body?.sessionId === 'string' && req.body.sessionId ? req.body.sessionId : undefined))
      res.json({ output: r.output, display: r.display, images: (r.images || []).length })
    } catch (err) { fail(res, err) }
  })

  app.post('/fixture/browser/dialog', async (req, res) => {
    try {
      const page = B.findPage(req.body?.tabId || null)
      if (!page) return res.status(404).json({ error: 'aucun onglet' })
      await page.session.send('Page.handleJavaScriptDialog', { accept: req.body?.accept !== false }, { timeoutMs: 5000 })
      res.json({ closed: true })
    } catch (err) { fail(res, err) }
  })

  // Arrêt du serveur de test : site fermé, connexions CDP coupées.
  process.on('exit', () => { try { site.close() } catch { /* déjà fermé */ } })
}
