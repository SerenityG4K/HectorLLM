'use strict'
// Complément « connectors » (ex. scénario demo+connectors) : un faux service MCP protégé
// par OAuth 2.1 (server/test/fixtures/fake-oauth-mcp.js, lancé sur un port libre), les
// outils du chat activés, et un faux modèle qui appelle un outil de connecteur.
//
// Le vrai catalogue reçoit deux services de test : « Wiki de test » (OAuth, un clic) et
// « Gmail de test » (accès Google : pas d'enregistrement dynamique, liste des outils publique,
// appels réservés au compte connecté, client déclaré 999-test.apps.googleusercontent.com).
//
// Routes de test :
//   GET  /fake/oauth/url          adresse du faux service MCP (à saisir comme connecteur)
//                                  (?google=1 : celle du faux service Google)
//   POST /fake/oauth/browser      joue le navigateur : suit l'adresse d'autorisation du
//                                  parcours en cours puis revient sur HectorLLM
//   GET  /fake/oauth/stats        enregistrements, jetons, appels d'outils du faux service
//
// Faux modèle : un message qui contient « page wiki » déclenche tool_search("wiki"), puis
// l'appel de mcp__wiki__create_page { title: "Plan du projet" }, puis une réponse finale
// qui cite le résultat de l'outil (ou son refus). Un message qui contient « ajoute le wiki »
// déclenche tool_search("connector_add"), puis connector_add { name: "Wiki IA", url: <faux
// service> } (accord, connexion du compte), puis une réponse qui cite son résultat.

const path = require('node:path')

module.exports = (ctx) => {
  const { app, port, settings, lastUserText, requireServer, SERVER } = ctx
  const { startFakeOAuthMcp } = require(path.join(SERVER, 'test/fixtures/fake-oauth-mcp'))
  const service = startFakeOAuthMcp()
  const google = startFakeOAuthMcp({ dcr: false, publicList: true })
  settings.saveSettings({ tools: { ...settings.loadSettings().tools, enabled: true } })
  const catalog = requireServer('utils/connectors/catalog')
  Promise.all([service, google]).then(([w, g]) => {
    const redirect = `http://localhost:${port}/api/connectors/oauth/callback`
    g.provider.clients.set('999-test.apps.googleusercontent.com', { client_id: '999-test.apps.googleusercontent.com', client_secret: 'GOCSPX-test', redirect_uris: [redirect], token_endpoint_auth_method: 'client_secret_post', grant_types: ['authorization_code', 'refresh_token'], response_types: ['code'] })
    catalog._setEntries([
      ...catalog.catalog(),
      { id: 'wiki-test', name: 'Wiki de test', url: w.url, auth: 'oauth', category: 'Tests', description: 'Service de test à compte.' },
      { id: 'gmail-test', name: 'Gmail de test', url: g.url, auth: 'google', category: 'Tests', description: 'Service de test façon Google.', oauth: { app: 'google', scope: 'mcp' } },
    ])
  })

  app.get('/fake/oauth/url', async (req, res) => res.json({ url: (await (req.query.google ? google : service)).url }))
  app.get('/fake/oauth/stats', async (req, res) => {
    const { stats } = await (req.query.google ? google : service)
    res.json({ registrations: stats.registrations, tokens: stats.tokens, refreshes: stats.refreshes, calls: stats.calls, lastAuthorize: stats.lastAuthorize || null })
  })
  app.post('/fake/oauth/browser', async (_req, res) => {
    const flows = requireServer('utils/connectors/oauth')._flows
    const flow = [...flows.values()].at(-1)
    if (!flow?.provider?.authorizationUrl) return res.status(409).json({ error: 'Aucun parcours OAuth en cours.' })
    const consent = await fetch(flow.provider.authorizationUrl, { redirect: 'manual' })
    const back = new URL(consent.headers.get('location'))
    const page = await fetch(`http://127.0.0.1:${port}${back.pathname}${back.search}`)
    res.json({ status: page.status, html: (await page.text()).slice(0, 2000) })
  })

  // Faux modèle : ajout d'un connecteur par l'IA.
  app.post('/fake/v1/chat/completions', async (req, res, next) => {
    const body = req.body || {}
    const messages = body.messages || []
    if (!/ajoute le wiki/i.test(lastUserText(messages)) || !body.stream) return next()
    const lastUser = messages.map((m) => m.role).lastIndexOf('user')
    const lastTool = messages.slice(lastUser + 1).reverse().find((m) => m.role === 'tool')
    const parsed = (() => { try { return JSON.parse(lastTool?.content) } catch { return null } })()
    const n = Date.now()
    let delta
    if (!lastTool) {
      delta = { tool_calls: [{ index: 0, id: `call_search_${n}`, type: 'function', function: { name: 'tool_search', arguments: JSON.stringify({ query: 'connector_add' }) } }] }
    } else if (Array.isArray(parsed?.tools) && !parsed.added) {
      const { url } = await service
      delta = { tool_calls: [{ index: 0, id: `call_add_${n}`, type: 'function', function: { name: 'connector_add', arguments: JSON.stringify({ name: 'Wiki IA', url, reason: 'Pour lire et créer vos pages.' }) } }] }
    } else {
      delta = { content: `Connecteur : ${parsed?.result || parsed?.error || lastTool.content}` }
    }
    res.setHeader('Content-Type', 'text/event-stream')
    res.setHeader('Cache-Control', 'no-cache')
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta }] }) + '\n\n')
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: delta.tool_calls ? 'tool_calls' : 'stop' }], usage: { prompt_tokens: 100, completion_tokens: 10, total_tokens: 110 } }) + '\n\n')
    res.end('data: [DONE]\n\n')
  })

  // Faux modèle : appels d'outils au format compatible OpenAI (en flux).
  app.post('/fake/v1/chat/completions', (req, res, next) => {
    const body = req.body || {}
    const messages = body.messages || []
    if (!/page wiki/i.test(lastUserText(messages)) || !body.stream) return next()
    // Seulement ce tour-ci (après le dernier message de l'utilisateur).
    const lastUser = messages.map((m) => m.role).lastIndexOf('user')
    const lastTool = messages.slice(lastUser + 1).reverse().find((m) => m.role === 'tool')
    const toolsOffered = (body.tools || []).map((t) => t.function?.name)
    const parsed = (() => { try { return JSON.parse(lastTool?.content) } catch { return null } })()
    const n = Date.now()
    let delta
    if (!lastTool) {
      delta = { tool_calls: [{ index: 0, id: `call_search_${n}`, type: 'function', function: { name: 'tool_search', arguments: JSON.stringify({ query: 'wiki' }) } }] }
    } else if (Array.isArray(parsed?.tools) && toolsOffered.includes('mcp__wiki__create_page')) {
      delta = { tool_calls: [{ index: 0, id: `call_page_${n}`, type: 'function', function: { name: 'mcp__wiki__create_page', arguments: JSON.stringify({ title: 'Plan du projet' }) } }] }
    } else {
      let content = ''
      try { content = JSON.parse(lastTool.content).content || JSON.parse(lastTool.content).error || '' } catch { content = String(lastTool.content) }
      delta = { content: `Résultat du connecteur : ${content}` }
    }
    res.setHeader('Content-Type', 'text/event-stream')
    res.setHeader('Cache-Control', 'no-cache')
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta }] }) + '\n\n')
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: delta.tool_calls ? 'tool_calls' : 'stop' }], usage: { prompt_tokens: 100, completion_tokens: 10, total_tokens: 110 } }) + '\n\n')
    res.end('data: [DONE]\n\n')
  })
}
