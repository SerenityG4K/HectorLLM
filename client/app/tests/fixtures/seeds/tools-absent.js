'use strict'
// Complément « tools-absent » : un serveur sans les routes MCP et LSP du contrat des outils
// (version antérieure) — elles répondent 404, comme toute route /api inconnue. Le client
// doit le dire sans afficher d'erreur.

function early(app, method, route, handler) {
  app[method](route, handler)
  const stack = app._router.stack
  const layer = stack.pop()
  const i = stack.findIndex((l) => l.name === 'router')
  stack.splice(i === -1 ? stack.length : i, 0, layer)
}

module.exports = (ctx) => {
  const { app } = ctx
  for (const route of ['/api/code/mcp/servers', '/api/code/lsp/servers']) {
    early(app, 'get', route, (_req, res) => res.status(404).json({ error: 'Not found' }))
  }
}
