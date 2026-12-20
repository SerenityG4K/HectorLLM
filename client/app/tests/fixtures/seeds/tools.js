'use strict'
// Complément « tools » (ex. scénario demo+settings+tools) : réglages d'Hector Code avec des
// serveurs MCP (dont des secrets, que GET /api/settings masque) et un projet récent qui
// déclare un serveur (.mcp.json), et routes MCP / LSP du contrat des outils jouées par le
// serveur de test (`/api/code/mcp/servers`, `/project-decision`, `/reconnect`,
// `/api/code/lsp/servers`), sans lancer de vrai serveur MCP ni de serveur de langage.
//
// Ces routes passent AVANT celles de l'application (le serveur répond 404 à toute route
// /api inconnue) : elles restent celles du test même quand les vraies existent.
//
// Routes de test : GET /fake/mcp/reconnects (noms reconnectés) et GET /fake/settings/code
// (réglages `code` enregistrés, secrets en clair : vérifier qu'un masque les a gardés).

const fs = require('node:fs')
const path = require('node:path')

/** Déclare une route avant les routeurs de l'application (après l'analyse du corps JSON). */
function early(app, method, route, handler) {
  app[method](route, handler)
  const stack = app._router.stack
  const layer = stack.pop()
  const i = stack.findIndex((l) => l.name === 'router')
  stack.splice(i === -1 ? stack.length : i, 0, layer)
}

const PROJECT_SERVER = 'base-de-donnees'

module.exports = (ctx) => {
  const { app, dataDir, settings } = ctx
  const project = path.join(dataDir, 'projet-mcp')
  fs.mkdirSync(project, { recursive: true })
  fs.writeFileSync(path.join(project, '.mcp.json'), JSON.stringify({ mcpServers: { [PROJECT_SERVER]: { command: 'npx', args: ['-y', '@exemple/mcp-postgres'] } } }, null, 2))
  const current = settings.loadSettings().code || {}
  settings.saveSettings({
    code: {
      recentDirs: [project, ...(current.recentDirs || [])].slice(0, 10),
      mcpServers: [
        { name: 'fichiers', type: 'stdio', command: 'npx', args: ['-y', '@modelcontextprotocol/server-filesystem', project], env: { GITHUB_TOKEN: 'ghp_secret_de_test_1234', DEBUG: '1' }, enabled: true },
        { name: 'docs', type: 'http', url: 'https://mcp.exemple.org/mcp', headers: { Authorization: 'Bearer secret-de-test-9876' }, enabled: true },
      ],
    },
  })

  const reconnects = []
  const decisionOf = (root, name) => settings.loadSettings().code?.mcpProjectServers?.[root]?.[name] || 'pending'
  const userServers = () => settings.loadSettings().code?.mcpServers || []

  early(app, 'get', '/api/code/mcp/servers', (req, res) => {
    const servers = userServers().map((s) => {
      const remote = s.type === 'http' || s.type === 'sse'
      const base = { name: s.name, source: 'user', type: s.type, ...(remote ? { url: s.url } : { command: [s.command, ...(s.args || [])].join(' ') }), enabled: s.enabled !== false, tools: 0, resources: 0, toolNames: [], warnings: [] }
      if (s.enabled === false) return { ...base, status: 'disabled' }
      if (remote) return { ...base, status: 'error', error: 'Connexion refusée par https://mcp.exemple.org/mcp (401 : jeton refusé).' }
      if (s.name === 'fichiers') {
        return { ...base, status: 'connected', tools: 3, resources: 1, toolNames: ['read_file', 'write_file', 'list_directory'], warnings: ['Outil « write_file » : schéma d’entrée corrigé (propriété « mode » sans type).'] }
      }
      return { ...base, status: 'connected', tools: 1, resources: 0, toolNames: ['ping'] }
    })
    const root = typeof req.query.root === 'string' ? req.query.root : ''
    if (root && fs.existsSync(path.join(root, '.mcp.json'))) {
      const approval = decisionOf(root, PROJECT_SERVER)
      const status = approval === 'approved' ? 'connected' : approval === 'denied' ? 'disabled' : 'pending'
      const connected = status === 'connected'
      servers.push({ name: PROJECT_SERVER, source: 'project', type: 'stdio', command: 'npx -y @exemple/mcp-postgres', enabled: true, approval, status, tools: connected ? 4 : 0, resources: 0, toolNames: connected ? ['query', 'tables', 'schema', 'explain'] : [], warnings: [] })
    }
    res.json({ servers })
  })

  early(app, 'post', '/api/code/mcp/project-decision', (req, res) => {
    const { root, name, decision } = req.body || {}
    if (typeof root !== 'string' || !root || typeof name !== 'string' || !['approved', 'denied'].includes(decision)) {
      return res.status(400).json({ error: 'Décision invalide.' })
    }
    const all = { ...(settings.loadSettings().code?.mcpProjectServers || {}) }
    all[root] = { ...(all[root] || {}), [name]: decision }
    settings.saveSettings({ code: { mcpProjectServers: all } })
    res.json({ ok: true })
  })

  early(app, 'post', '/api/code/mcp/reconnect', (req, res) => {
    const { name, root } = req.body || {}
    if (typeof name !== 'string' || !name) return res.status(400).json({ error: 'Nom manquant.' })
    const user = userServers().find((s) => s.name === name)
    if (name === PROJECT_SERVER && typeof root === 'string' && root) {
      const approval = decisionOf(root, name)
      if (approval !== 'approved') return res.status(409).json({ error: `Le serveur MCP « ${name} » attend votre accord pour ce projet.` })
    } else if (!user) {
      return res.status(404).json({ error: `Serveur MCP inconnu : ${name}.` })
    } else if (user.enabled === false) {
      return res.status(409).json({ error: `Le serveur MCP « ${name} » est désactivé.` })
    }
    reconnects.push(name)
    res.json({ ok: true })
  })

  early(app, 'get', '/api/code/lsp/servers', (_req, res) => {
    const user = (settings.loadSettings().code?.lspServers || []).map((s) => ({ name: s.name, extensions: s.extensions, command: s.command, available: false, source: 'user', running: false }))
    res.json({
      servers: [
        { name: 'rust-analyzer', extensions: ['.rs'], command: 'rust-analyzer', available: true, path: 'C:\\outils\\rust-analyzer.exe', source: 'builtin', running: true },
        { name: 'typescript', extensions: ['.ts', '.tsx', '.js', '.jsx'], command: 'typescript-language-server', available: false, source: 'builtin', running: false },
        { name: 'pyright', extensions: ['.py'], command: 'pyright-langserver', available: true, path: 'C:\\outils\\pyright-langserver.cmd', source: 'builtin', running: false },
        ...user,
      ],
    })
  })

  app.get('/fake/mcp/reconnects', (_req, res) => res.json(reconnects))
  app.get('/fake/settings/code', (_req, res) => res.json(settings.loadSettings().code || {}))
}
