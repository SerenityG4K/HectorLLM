'use strict'
// Complément « stress » du serveur de test (scénario demo+stress) : un écran chargé, pour
// mesurer le temps de chaque image (tests/ui_perf.rs).
//   - discussion « c-long » : 120 échanges, réponses en Markdown riche (titres, listes,
//     tableau, blocs de code) ;
//   - session Hector Code « s-long » : 60 demandes, chaque réponse avec du texte, une
//     lecture de 80 lignes, une modification (diff) et une commande avec sa sortie ;
//   - barres latérales remplies : 300 discussions, 80 sessions dans 8 dossiers.

const fs = require('node:fs')
const path = require('node:path')

module.exports = (ctx) => {
  const { conversations, dataDir, RICH_REPLY } = ctx
  const sessions = ctx.requireServer('models/codeSession')

  conversations.createConversation({ id: 'c-long', title: 'Longue discussion chargée', providerId: 'lmstudio', model: 'modele-test' })
  for (let i = 1; i <= 120; i++) {
    conversations.addMessage({ id: `c-long_u${i}`, conversationId: 'c-long', role: 'user', content: `Question numéro ${i} : explique le point ${i} du plan, avec un exemple.` })
    const code = '```js\n' + Array.from({ length: 12 }, (_, k) => `const valeur${k} = calcule(${i}, ${k}) // étape ${k}`).join('\n') + '\n```'
    conversations.addMessage({ id: `c-long_a${i}`, conversationId: 'c-long', role: 'assistant', content: `${RICH_REPLY}\n\n### Exemple ${i}\n\n${code}\n\nEn résumé, le point ${i} tient en trois idées.` })
  }

  // Barres latérales remplies : 300 discussions, 80 sessions réparties dans 8 dossiers.
  for (let i = 1; i <= 300; i++) {
    conversations.createConversation({ id: `c-pile${i}`, title: `Discussion d’archive ${i}`, providerId: 'lmstudio', model: 'modele-test' })
  }
  for (let d = 1; d <= 8; d++) {
    const dir = path.join(dataDir, `dossier-${d}`)
    fs.mkdirSync(dir, { recursive: true })
    for (let k = 1; k <= 10; k++) sessions.createSession({ root: dir, title: `Session ${d}.${k}`, providerId: 'lmstudio', model: 'modele-test' })
  }

  const root = path.join(dataDir, 'projet-charge')
  fs.mkdirSync(root, { recursive: true })
  fs.writeFileSync(path.join(root, 'LISEZMOI.md'), '# Projet chargé\n')
  sessions.createSession({ id: 's-long', root, title: 'Session chargée', providerId: 'lmstudio', model: 'modele-test' })
  const read = Array.from({ length: 80 }, (_, k) => `${String(k + 1).padStart(6)}\tligne ${k + 1} du fichier source`).join('\n')
  const lines = [' function envoie(form) {', '-  const v = form.email.value', '+  const v = form.email.value.trim()', '+  if (!estEmail(v)) return erreur()', '   transmet(v)', ' }']
  const diff = { hunks: [{ oldStart: 10, oldLines: 4, newStart: 10, newLines: 5, lines }], added: 2, removed: 1 }
  const t0 = Date.now() - 3_600_000
  for (let i = 1; i <= 60; i++) {
    sessions.addMessage({ sessionId: 's-long', role: 'user', kind: 'prompt', content: `Étape ${i} : lis le fichier, corrige la validation et lance les tests.` })
    const file = path.join(root, `src/module${i}.js`)
    sessions.addMessage({
      sessionId: 's-long',
      role: 'assistant',
      kind: 'turn',
      blocks: [
        { type: 'text', text: `Je commence l’étape ${i} par la lecture du module.` },
        { type: 'tool', id: `r${i}`, name: 'Read', input: { file_path: `src/module${i}.js` }, status: 'success', output: read, startedAt: t0, finishedAt: t0 + 800, display: { path: file, displayPath: `src/module${i}.js`, kind: 'text', startLine: 1, endLine: 80, totalLines: 240 } },
        { type: 'tool', id: `e${i}`, name: 'Edit', input: { file_path: `src/module${i}.js`, old_string: 'a', new_string: 'b' }, status: 'success', output: 'The file has been updated.', startedAt: t0, finishedAt: t0 + 400, display: { path: file, displayPath: `src/module${i}.js`, replacements: 1, diff } },
        { type: 'tool', id: `b${i}`, name: 'Bash', input: { command: 'npm test', description: 'Lance les tests' }, status: 'success', output: Array.from({ length: 30 }, (_, k) => `  ✓ test ${k + 1} de l’étape ${i}`).join('\n'), startedAt: t0, finishedAt: t0 + 5200 },
        { type: 'text', text: `L’étape ${i} est faite : **validation corrigée**, 30 tests passent.\n\n- \`src/module${i}.js:12\` vérifie l’adresse\n- la sortie des tests est propre` },
      ],
    })
  }
}
