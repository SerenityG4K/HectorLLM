'use strict'
// Complément « update » du serveur de test (scénario demo+update) : la fausse API GitHub
// publie une version 9.9.0 (notes en Markdown, archive et empreinte), pour l'onglet
// « Mises à jour » des réglages. Les tests tournent depuis les sources : l'application se
// dit « compilée depuis les sources », elle prévient sans proposer de télécharger.

module.exports = (ctx) => {
  const { app, port } = ctx
  const base = `http://127.0.0.1:${port}/fake-github`
  app.get('/fake-github/repos/exemple/HectorLLM/releases/latest', (_req, res) => res.json({
    tag_name: 'v9.9.0',
    name: 'HectorLLM 9.9.0',
    body: '## Nouveautés\n\n- Interface plus fluide sur les longues discussions\n- Réglages plus lisibles',
    html_url: 'https://github.com/exemple/HectorLLM/releases/tag/v9.9.0',
    published_at: '2026-12-20T10:00:00Z',
    assets: [
      { name: 'HectorLLM-9.9.0-windows-x64.zip', size: 52_428_800, browser_download_url: `${base}/dl/HectorLLM-9.9.0-windows-x64.zip` },
      { name: 'HectorLLM-9.9.0-windows-x64.zip.sha256', size: 90, browser_download_url: `${base}/dl/HectorLLM-9.9.0-windows-x64.zip.sha256` },
    ],
  }))
}
