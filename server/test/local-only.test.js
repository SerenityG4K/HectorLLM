'use strict'

// Aucune page web ne parle au serveur local : fichier HTML ouvert depuis le disque ou cadre isolé
// (origine « null »), page de localhost, site distant, nom de domaine qui résout vers 127.0.0.1.

const os = require('node:os')
const fs = require('node:fs')
const path = require('node:path')
const http = require('node:http')
const test = require('node:test')
const assert = require('node:assert/strict')

const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-local-only-'))
process.env.HECTOR_DATA_DIR = path.join(root, 'data')
const { createApp } = require('../app')

let server
test.before(async () => {
  server = await new Promise((resolve) => { const s = createApp().listen(0, '127.0.0.1', () => resolve(s)) })
})
test.after(() => {
  server.close()
  require('../utils/database').getDb().close()
  fs.rmSync(root, { recursive: true, force: true })
})

/** Requête brute (fetch réécrit Host et refuse certains en-têtes). */
function send(method, url, headers = {}, body) {
  return new Promise((resolve, reject) => {
    const req = http.request({ host: '127.0.0.1', port: server.address().port, method, path: url, headers }, (res) => {
      let text = ''
      res.setEncoding('utf8')
      res.on('data', (d) => { text += d })
      res.on('end', () => resolve({ status: res.statusCode, headers: res.headers, text }))
    })
    req.on('error', reject)
    req.end(body)
  })
}

const ROUTES = ['/api/health', '/api/settings', '/api/providers', '/api/projects', '/api/conversations', '/api/memory', '/api/schedules', '/api/mentions', '/api/tools',
  '/api/connectors', '/api/update', '/api/speech/status', '/api/code/info', '/api/code/sessions', '/api/code/mcp/servers', '/api/code/browser/state', '/api/code/terminal/state', '/api/code/computer/state']
const PAGES = ['null', 'http://localhost:5173', 'http://127.0.0.1:3000', 'https://site.example', 'file://']

test('le client natif (aucun en-tête de navigateur) est servi', async () => {
  for (const url of ['/api/health', '/api/settings', '/api/conversations', '/api/code/sessions']) assert.equal((await send('GET', url)).status, 200, url)
  // fetch de Node (agents, scripts) : `sec-fetch-mode` seul n'est pas la marque d'une page.
  assert.equal((await fetch(`http://127.0.0.1:${server.address().port}/api/health`)).status, 200)
})

test('toute origine est refusée, « null » et localhost compris, sur chaque route', async () => {
  for (const url of ROUTES) {
    for (const origin of PAGES) {
      const r = await send('GET', url, { Origin: origin })
      assert.equal(r.status, 403, `${url} depuis ${origin}`)
      assert.equal(r.headers['access-control-allow-origin'], undefined, 'aucune page n’est autorisée à lire la réponse')
    }
  }
})

test('une page ne peut ni préparer ni lancer une commande', async () => {
  const project = path.join(root, 'projet')
  fs.mkdirSync(project)
  const preflight = await send('OPTIONS', '/api/code/sessions', { Origin: 'null', 'Access-Control-Request-Method': 'POST', 'Access-Control-Request-Headers': 'content-type' })
  assert.equal(preflight.status, 403)
  assert.equal(preflight.headers['access-control-allow-methods'], undefined)
  // Sans préparation (formulaire, texte brut) : refusé aussi, rien n'est créé.
  for (const type of ['application/json', 'text/plain', 'application/x-www-form-urlencoded']) {
    assert.equal((await send('POST', '/api/code/sessions', { Origin: 'null', 'Content-Type': type }, JSON.stringify({ id: 'page', root: project }))).status, 403)
  }
  assert.equal((await send('GET', '/api/code/sessions/page')).status, 404)
  assert.equal((await send('POST', '/api/code/sessions/page/turn', { Origin: 'null', 'Content-Type': 'application/json' }, '{"text":"!echo x"}')).status, 403)
})

test('image, script ou cadre d’une page (sans origine) : refusés', async () => {
  for (const site of ['cross-site', 'same-site']) {
    for (const [mode, dest] of [['no-cors', 'image'], ['no-cors', 'script'], ['navigate', 'iframe'], ['navigate', 'document']]) {
      assert.equal((await send('GET', '/api/settings', { 'Sec-Fetch-Site': site, 'Sec-Fetch-Mode': mode, 'Sec-Fetch-Dest': dest })).status, 403, `${site} ${mode} ${dest}`)
    }
  }
  // Adresse ouverte par l'utilisateur ou par l'application dans le navigateur.
  assert.equal((await send('GET', '/api/health', { 'Sec-Fetch-Site': 'none', 'Sec-Fetch-Mode': 'navigate', 'Sec-Fetch-Dest': 'document' })).status, 200)
})

test('retour d’une connexion OAuth : seule page où un site renvoie le navigateur', async () => {
  const back = { 'Sec-Fetch-Site': 'cross-site', 'Sec-Fetch-Mode': 'navigate', 'Sec-Fetch-Dest': 'document' }
  const r = await send('GET', '/api/connectors/oauth/callback?state=x&code=y', back)
  assert.notEqual(r.status, 403)
  assert.match(r.text, /Connexion impossible/, 'page d’Hector, état inconnu')
  assert.equal((await send('GET', '/api/connectors', back)).status, 403)
  assert.equal((await send('GET', '/api/connectors/oauth/callback?state=x', { ...back, 'Sec-Fetch-Mode': 'no-cors' })).status, 403)
})

test('nom de domaine qui résout vers 127.0.0.1 (rebond DNS) : refusé sur chaque route', async () => {
  const { port } = server.address()
  for (const url of ROUTES) assert.equal((await send('GET', url, { Host: `site.example:${port}` })).status, 403, url)
  for (const host of [`127.0.0.1:${port}`, `localhost:${port}`, `[::1]:${port}`]) assert.equal((await send('GET', '/api/health', { Host: host })).status, 200, host)
})
