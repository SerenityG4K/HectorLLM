'use strict'
// Complément « computer » du serveur de test (scénario demo+computer) : routes
// /fixture/computer/* qui exécutent les VRAIS outils Computer* du serveur (sans modèle) contre
// la fenêtre abonnée au flux de l'hôte, pour vérifier le protocole de bout en bout (contrat
// docs/contrat-ordinateur.md) : serveur réel ↔ `hector_computer::ComputerHost` réel, ordinateur
// simulé côté Rust. Les demandes d'accès sont accordées et relevées.
//
//   GET  /fixture/computer/info   { connected, state, stops, asked }
//   POST /fixture/computer/tool   { name, input, sessionId?, abortAfterMs? } → { output, display, images }
//   POST /fixture/computer/idle   { sessionId? }   fin de tour simulée (pastille retirée)

module.exports = (ctx) => {
  const { app, requireServer } = ctx
  const registry = requireServer('utils/code/tools/index')
  const computerTools = requireServer('utils/code/tools/computer')
  const manager = requireServer('utils/code/computer')
  const host = manager.host
  const stops = []
  const asked = []
  host.on('stop', (sessionId) => stops.push(sessionId))

  const toolCtx = (sessionId, abortMs) => ({
    sessionId,
    root: process.cwd(),
    projectRoot: process.cwd(),
    dirs: [process.cwd()],
    cwd: process.cwd(),
    settings: { code: { computerUse: true } },
    // abortAfterMs : tour interrompu simulé (la requête en cours est annulée chez le client).
    signal: AbortSignal.timeout(abortMs || 60000),
    mode: 'default',
    interact: {
      permission: async (req) => {
        asked.push({ tool: req.tool, preview: req.preview })
        return { decision: 'allow' }
      },
    },
  })

  app.get('/fixture/computer/info', (_req, res) => {
    res.json({ connected: host.connected, state: host.state, stops, asked })
  })

  app.post('/fixture/computer/idle', (req, res) => {
    manager.pillOff(typeof req.body?.sessionId === 'string' && req.body.sessionId ? req.body.sessionId : 'fixture-computer')
    res.json({ ok: true })
  })

  app.post('/fixture/computer/tool', async (req, res) => {
    try {
      const tool = computerTools.tools.find((t) => t.name === req.body?.name)
      if (!tool) return res.status(404).json({ error: 'outil inconnu' })
      const input = registry.validateInput(tool, registry.normalizeArgs(tool, req.body?.input || {}))
      const sessionId = typeof req.body?.sessionId === 'string' && req.body.sessionId ? req.body.sessionId : 'fixture-computer'
      const abortMs = Number.isFinite(req.body?.abortAfterMs) ? Math.max(50, req.body.abortAfterMs) : 0
      const r = await tool.execute(input, toolCtx(sessionId, abortMs))
      res.json({ output: r.output, display: r.display, images: (r.images || []).length })
    } catch (err) {
      res.status(500).json({ error: String(err?.message || err) })
    }
  })
}
