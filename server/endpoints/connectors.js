'use strict'

// Connecteurs (/api/connectors) : liste et état, catalogue, création, modification, retrait,
// connexion d'un compte (OAuth), déconnexion, outils et leurs politiques.
//
//   GET    /                      { connectors, catalog, apps, redirectUrl }  (?probe=1 : connecte d'abord)
//   POST   /                      crée un connecteur                     → { connector }
//   POST   /catalog/:entry        ajoute un service du catalogue et le connecte (un clic)
//   PUT    /apps/:name            client OAuth partagé (Google) : { clientId, clientSecret }
//   GET    /:id                   état                                   (?probe=1)
//   PATCH  /:id                   modifie                                → { connector }
//   DELETE /:id                   retire (jetons oubliés)
//   POST   /:id/connect           connecte ; { authorizationUrl } s'il faut ouvrir le navigateur
//   POST   /:id/disconnect        oublie les jetons du compte
//   POST   /:id/reconnect         relance la connexion
//   GET    /:id/tools             outils et politiques effectives (connecte au besoin)
//   PUT    /:id/policies          { readPolicy?, writePolicy?, tools?: { nom: politique|null } }
//   GET    /oauth/callback        retour du serveur d'autorisation (page HTML)
//
// Aucune réponse ne contient de jeton, d'en-tête secret ni de variable d'environnement.

const { Router } = require('express')
const store = require('../utils/connectors/store')
const oauth = require('../utils/connectors/oauth')
const { ConnectorError } = require('../utils/connectors')

const router = Router()

// Protection anti « DNS rebinding » : seul un hôte local pilote les connecteurs (le retour
// OAuth arrive aussi sur http://localhost:<port>).
const ALLOWED_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d{1,5})?$/i
router.use((req, res, next) => {
  if (ALLOWED_HOST.test(String(req.headers.host || ''))) return next()
  res.status(403).json({ error: 'Hôte non autorisé.' })
})

const wrap = (fn) => (req, res, next) => Promise.resolve().then(() => fn(req, res)).catch((err) => {
  if (err instanceof ConnectorError || (Number.isInteger(err?.status) && err.status < 600)) {
    // `code` : action attendue de l'interface (ex. « google_app_required » : accès Google à configurer).
    return res.status(err.status).json({ error: err.message, ...(typeof err.code === 'string' && /^[a-z_]+$/.test(err.code) ? { code: err.code } : {}) })
  }
  next(err)
})

/** Port réel de ce serveur (adresse de retour OAuth). */
function portOf(req) {
  return req.socket?.localPort || Number(process.env.PORT) || 3001
}

function catalog() {
  try { return require('../utils/connectors/catalog').catalog() } catch { return [] }
}

async function probeAll(list) {
  await Promise.all(list.map((c) => store.probe(c, { waitMs: 8000 }).catch(() => null)))
}

function appsView() {
  const apps = store.apps()
  for (const [name, info] of Object.entries(oauth.APPS)) if (apps[name]) Object.assign(apps[name], { name: info.name, setupUrl: info.setupUrl, docs: info.docs })
  return apps
}

router.get('/', wrap(async (req, res) => {
  const list = store.all()
  if (req.query.probe === '1') await probeAll(list)
  res.json({ connectors: list.map((c) => store.publicView(c)), catalog: catalog(), apps: appsView(), redirectUrl: oauth.redirectUrlFor(portOf(req)) })
}))

router.put('/apps/:name', wrap(async (req, res) => {
  await store.setApp(req.params.name, req.body || {})
  res.json({ apps: appsView() })
}))

/**
 * Connexion d'un connecteur : directe d'abord (jetons valides, serveur sans compte,
 * en-têtes fixes, serveur local), sinon parcours OAuth (adresse à ouvrir dans le
 * navigateur). Un service qui répond sans compte mais annonce OAuth (Gmail) demande aussi
 * la connexion du compte : sans elle, ses outils échoueraient.
 */
async function connect(c, req) {
  await require('../utils/code/mcp').closeConnector(c.id)
  let conn = await store.probe(c)
  const signedOut = conn?.status === 'connected' && conn.authAvailable && !oauth.authState(c).tokens
  const needsLogin = c.kind === 'remote' && (conn?.needsAuth || signedOut)
  if (!needsLogin) return { connector: store.publicView(c, { conn }) }
  const flow = await oauth.beginFlow(c, { port: portOf(req) })
  if (flow.authorized) {
    await require('../utils/code/mcp').closeConnector(c.id)
    conn = await store.probe(c)
    return { connector: store.publicView(c, { conn }) }
  }
  return { connector: store.publicView(c, { conn }), authorizationUrl: flow.authorizationUrl, redirectUrl: flow.redirectUrl }
}

router.post('/catalog/:entry', wrap(async (req, res) => {
  const e = require('../utils/connectors/catalog').entry(req.params.entry)
  if (!e) throw new ConnectorError('Service inconnu du catalogue.', 404)
  if (e.auth === 'token' || e.auth === 'oauth-client') throw new ConnectorError(`${e.name} demande d’abord une clé ou un identifiant client : utilisez son formulaire.`, 400)
  // Accès partagé manquant (Google) : rien n'est créé, l'interface propose de le configurer.
  if (e.oauth?.app && !oauth.appConfig(e.oauth.app)) {
    const name = oauth.APPS[e.oauth.app]?.name || e.oauth.app
    throw Object.assign(new ConnectorError(`Configurez d’abord votre accès ${name} (une seule fois, pour tous les services ${name}).`, 409), { code: `${e.oauth.app}_app_required` })
  }
  const c = store.create({
    name: e.name, url: e.url, kind: 'remote', catalogId: e.id, description: e.description,
    ...(e.oauth ? { oauth: { ...e.oauth } } : {}),
  })
  res.status(201).json(await connect(c, req))
}))

router.post('/', wrap(async (req, res) => {
  const c = store.create(req.body || {})
  res.status(201).json({ connector: store.publicView(c) })
}))

// ---------------------------------------------------------------------------
// Retour OAuth (avant les routes /:id)

function escapeHtml(s) {
  return String(s ?? '').replace(/[&<>"']/g, (ch) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[ch])
}

function page(ok, title, text, nonce = null) {
  const color = ok ? '#2f7d4f' : '#b3261e'
  return `<!DOCTYPE html>
<html lang="fr"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>${escapeHtml(title)} — HectorLLM</title>
<style>
  :root { color-scheme: light dark; }
  body { margin: 0; min-height: 100vh; display: grid; place-items: center; font: 15px/1.5 "Segoe UI", system-ui, sans-serif; background: Canvas; color: CanvasText; }
  main { max-width: 440px; padding: 32px; text-align: center; }
  .mark { width: 44px; height: 44px; border-radius: 50%; margin: 0 auto 16px; display: grid; place-items: center; color: #fff; background: ${color}; font-size: 24px; }
  h1 { font-size: 20px; margin: 0 0 8px; }
  p { margin: 0; opacity: .8; }
</style></head>
<body><main><div class="mark" aria-hidden="true">${ok ? '✓' : '!'}</div><h1>${escapeHtml(title)}</h1><p>${escapeHtml(text)}</p></main>${nonce ? `
<script nonce="${nonce}">setTimeout(function () { window.close() }, 2500)</script>` : ''}</body></html>`
}

router.get('/oauth/callback', wrap(async (req, res) => {
  // Seul script permis : fermeture de l'onglet après le succès (le navigateur peut la refuser).
  const nonce = require('node:crypto').randomBytes(16).toString('base64')
  res.set('Cache-Control', 'no-store')
  res.set('Content-Security-Policy', `default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-${nonce}'`)
  const q = req.query || {}
  try {
    const { id } = await oauth.finishFlow({ state: q.state, code: q.code, error: q.error, errorDescription: q.error_description }, (cid) => {
      try { return store.get(cid) } catch { return null }
    })
    const c = store.get(id)
    // Les outils du connecteur sont chargés en arrière-plan ; l'interface suit l'état.
    require('../utils/code/mcp').closeConnector(id).then(() => store.probe(c)).catch(() => {})
    res.type('html').send(page(true, `${c.name} est connecté`, 'HectorLLM revient au premier plan ; cet onglet peut être fermé.', nonce))
  } catch (err) {
    res.status(err.status && err.status < 500 ? err.status : 502).type('html').send(page(false, 'Connexion impossible', err.message))
  }
}))

// ---------------------------------------------------------------------------
// Un connecteur

router.get('/:id', wrap(async (req, res) => {
  const c = store.get(req.params.id)
  const conn = req.query.probe === '1' ? await store.probe(c) : undefined
  res.json({ connector: store.publicView(c, conn ? { conn } : {}) })
}))

router.patch('/:id', wrap(async (req, res) => {
  const c = await store.update(req.params.id, req.body || {})
  res.json({ connector: store.publicView(c) })
}))

router.delete('/:id', wrap(async (req, res) => {
  await store.remove(req.params.id)
  res.json({ ok: true })
}))

router.post('/:id/connect', wrap(async (req, res) => {
  const c = store.get(req.params.id)
  if (c.enabled === false) throw new ConnectorError(`Le connecteur « ${c.name} » est désactivé.`, 409)
  res.json(await connect(c, req))
}))

router.post('/:id/disconnect', wrap(async (req, res) => {
  const c = store.get(req.params.id)
  oauth.logout(c)
  await require('../utils/code/mcp').closeConnector(c.id)
  res.json({ connector: store.publicView(c, { conn: null }) })
}))

router.post('/:id/reconnect', wrap(async (req, res) => {
  const c = store.get(req.params.id)
  await require('../utils/code/mcp').closeConnector(c.id)
  const conn = await store.probe(c)
  res.json({ connector: store.publicView(c, { conn }) })
}))

router.get('/:id/tools', wrap(async (req, res) => {
  const c = store.get(req.params.id)
  let conn = store.connection(c)
  if (!conn || conn.status !== 'connected') conn = await store.probe(c)
  res.json({ connector: store.publicView(c, { conn }), tools: store.toolsView(c, conn) })
}))

router.put('/:id/policies', wrap(async (req, res) => {
  const body = req.body && typeof req.body === 'object' ? req.body : {}
  const c = store.setPolicies(req.params.id, { readPolicy: body.readPolicy, writePolicy: body.writePolicy, tools: body.tools })
  const conn = store.connection(c)
  res.json({ connector: store.publicView(c, { conn }), tools: store.toolsView(c, conn) })
}))

module.exports = router
