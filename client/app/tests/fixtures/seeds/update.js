'use strict'
// Complément « update » du serveur de test (scénario demo+update) : la fausse API GitHub
// publie une version 9.9.0 (notes en Markdown, vraie petite archive et son empreinte), pour
// la carte de mise à jour des barres latérales et l'onglet « Mises à jour » des réglages.
//
//   POST /fixture/update { hold }   true : l'archive s'arrête à mi-chemin jusqu'à false
//   POST /fixture/update { busy }   true : une réponse du chat est en cours, false : finie
//   POST /fixture/update { server } nom d'un serveur d'aperçu qui tourne, null : arrêté
//   POST /fixture/update { broken } true : l'empreinte publiée ne correspond pas

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const crypto = require('node:crypto')
const { execFileSync } = require('node:child_process')

const NAME = 'HectorLLM-9.9.0-windows-x64.zip'

/** Archive d'une version : dossier HectorLLM\ avec l'exécutable, Node et le serveur. */
function archive() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-seed-update-'))
  try {
    const app = path.join(dir, 'HectorLLM')
    fs.mkdirSync(path.join(app, 'server'), { recursive: true })
    for (const f of ['HectorLLM.exe', 'node.exe', 'server/index.js', 'server/app.js']) fs.writeFileSync(path.join(app, f), f)
    fs.writeFileSync(path.join(app, 'server', 'package.json'), JSON.stringify({ version: '9.9.0' }))
    const tar = path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe')
    execFileSync(fs.existsSync(tar) ? tar : 'tar', ['-a', '-cf', path.join(dir, NAME), '-C', dir, 'HectorLLM'])
    return fs.readFileSync(path.join(dir, NAME))
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
}

module.exports = (ctx) => {
  const { app, port } = ctx
  const base = `http://127.0.0.1:${port}/fake-github`
  const runtimeState = require(path.resolve(__dirname, '../../../../../server/utils/runtimeState'))
  const zip = archive()
  const control = { hold: false, busy: false, server: null, broken: false }
  const preview = require(path.resolve(__dirname, '../../../../../server/utils/code/preview'))
  preview.list = () => (control.server ? [{ name: control.server, status: 'running' }] : [])
  app.get('/fake-github/repos/exemple/HectorLLM/releases/latest', (_req, res) => res.json({
    tag_name: 'v9.9.0',
    name: 'HectorLLM 9.9.0',
    body: '## Nouveautés\n\n- Interface plus fluide sur les longues discussions\n- Réglages plus lisibles',
    html_url: 'https://github.com/exemple/HectorLLM/releases/tag/v9.9.0',
    published_at: '2026-12-20T10:00:00Z',
    assets: [
      { name: NAME, size: 52_428_800, browser_download_url: `${base}/dl/${NAME}` },
      { name: `${NAME}.sha256`, size: 90, browser_download_url: `${base}/dl/${NAME}.sha256` },
    ],
  }))
  app.get(`/fake-github/dl/${NAME}.sha256`, (_req, res) => {
    const sum = control.broken ? 'a'.repeat(64) : crypto.createHash('sha256').update(zip).digest('hex')
    res.type('text/plain').send(`${sum}  ${NAME}\n`)
  })
  app.get(`/fake-github/dl/${NAME}`, async (_req, res) => {
    res.writeHead(200, { 'content-length': zip.length })
    const half = zip.length >> 1
    res.write(zip.subarray(0, half))
    while (control.hold) await new Promise((r) => setTimeout(r, 30))
    res.end(zip.subarray(half))
  })
  app.post('/fixture/update', (req, res) => {
    const { busy } = req.body || {}
    if (busy !== undefined && busy !== control.busy) busy ? runtimeState.beginChat() : runtimeState.endChat()
    Object.assign(control, req.body || {})
    res.json(control)
  })
}
