'use strict'
// Complément « tasks » (scénario demo+code+tasks) : une session Hector Code dont le
// registre de fond du VRAI serveur (server/utils/code/background.js) contient des tâches
// — une commande en cours (arrêtable), un agent terminé avec son rapport, un moniteur en
// échec —, avec des tâches planifiées et un worktree dans son état (`session.state`).
//
// Route de test (hors /api) : POST /fake/emit/:sessionId diffuse le corps JSON comme un
// événement de la session (push, crons, worktree…), comme le feraient les outils.

const fs = require('node:fs')
const path = require('node:path')

const SESSION = 's-taches'

module.exports = (ctx) => {
  const { app, dataDir, requireServer } = ctx
  const sessions = requireServer('models/codeSession')
  const background = requireServer('utils/code/background')
  const runtime = requireServer('utils/code/runtime')

  // Dossier de projet jetable (dans le dossier de données du test).
  const root = path.join(dataDir, 'projet-taches')
  fs.mkdirSync(root, { recursive: true })
  fs.writeFileSync(path.join(root, 'LISEZMOI.md'), '# Projet avec des tâches\n')

  const now = Date.now()
  sessions.createSession({ id: SESSION, root, title: 'Refonte avec tâches', providerId: 'lmstudio', model: 'modele-test' })
  sessions.updateSessionState(SESSION, {
    // Forme du serveur (server/utils/code/worktree.js) : dossier de travail, racine du
    // worktree, branche, commit de départ (SHA complet), branche de départ.
    worktree: {
      path: path.join(root, '.hector', 'worktrees', 'essai-paiement'),
      worktreePath: path.join(root, '.hector', 'worktrees', 'essai-paiement'),
      branch: 'hector/essai-paiement',
      base: '3f9c2a1b7d4e5f60718293a4b5c6d7e8f9012345',
      baseBranch: 'main',
      originalCwd: root,
      createdAt: now - 900_000,
      created: true,
      name: 'essai-paiement',
    },
    // Forme stockée par le planificateur (server/utils/code/scheduler.js) : le serveur en
    // calcule la fréquence en clair et la prochaine exécution (champ `crons` de la session).
    // Échéances lointaines : rien ne se déclenche pendant un test.
    crons: [
      { id: 'cron_1', cron: '0 9 * * 1-5', prompt: 'Vérifie la CI et résume les échecs éventuels.', recurring: true, createdAt: now - 3_600_000, loop: false },
      { id: 'cron_2', cron: '0 18 24 12 *', prompt: 'Prépare le point de fin d’année.\nListe les tickets fermés.', recurring: false, createdAt: now - 60_000, loop: false },
    ],
  })

  const reg = background.forSession(SESSION)
  // Moniteur en échec (le plus ancien).
  const monitor = reg.create({ kind: 'monitor', description: 'Surveiller les journaux du serveur', command: 'tail -f logs/app.log' })
  monitor.startedAt = now - 600_000
  reg.append(monitor.id, 'tail: logs/app.log: No such file or directory\n')
  reg.finish(monitor.id, { status: 'failed', exitCode: 1, notify: false })
  // Agent terminé avec son rapport (Markdown).
  const agent = reg.create({ kind: 'agent', name: 'explorateur', description: 'Explorer le module de paiement', meta: { subagentType: 'Explore' } })
  agent.startedAt = now - 300_000
  reg.update(agent.id, { steps: 12 })
  reg.append(agent.id, 'Read src/paiement.rs\nGrep "facture" (8 résultats)\nRead src/facture.rs\n')
  reg.finish(agent.id, {
    status: 'completed',
    notify: false,
    result: [
      '## Module de paiement',
      '',
      'Le calcul des montants vit dans `src/paiement.rs` ; les factures PDF dans `src/facture.rs`.',
      '',
      '- **Arrondis** : faits deux fois (à corriger) ;',
      '- **Tests** : aucun pour les remboursements.',
    ].join('\n'),
  })
  agent.finishedAt = agent.startedAt + 45_000
  // Commande en cours : l'arrêt la termine (« killed ») peu après, comme un vrai processus.
  const shell = reg.create({
    kind: 'shell',
    description: 'npm run dev',
    command: 'npm run dev',
    meta: { shell: 'bash' },
    stop: () => {
      setTimeout(() => reg.finish(shell.id, { status: 'killed' }), 50)
      return true
    },
  })
  shell.startedAt = now - 125_000
  reg.append(shell.id, '> projet@1.0.0 dev\n> vite\n\n  VITE v5.4.0  ready in 312 ms\n\n  ➜  Local:   http://localhost:5173/\n')
  reg.update(shell.id, { activity: 'Surveille les fichiers du projet' })

  app.post('/fake/emit/:sessionId', (req, res) => {
    const event = req.body && typeof req.body === 'object' ? req.body : null
    if (!event || typeof event.type !== 'string') return res.status(400).json({ error: 'type manquant' })
    // Le serveur fait foi : un worktree diffusé est aussi enregistré (comme EnterWorktree).
    if (event.type === 'worktree') sessions.updateSessionState(req.params.sessionId, { worktree: event.worktree ?? null })
    runtime.emit(req.params.sessionId, event)
    res.json({ ok: true })
  })
}
