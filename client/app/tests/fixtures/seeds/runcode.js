'use strict'
// Complément « runcode » du serveur de test (scénario demo+runcode) : le faux modèle appelle
// run_code, que le VRAI serveur exécute dans son bac à sable (server/utils/tools/code.js).
//   « trie les ventes » → une colonne qui n'existe pas (erreur), puis le bon code : tableau
//                         imprimé, fichier créé, moyenne ; puis une réponse
//   « en python »       → du Python (refusé avec son équivalent), puis une réponse
//   « tous les couples » → un tableau qui ne cesse de grossir (arrêté : mémoire), puis une réponse
// GET /fixture/runcode/results : ce que le modèle a reçu de l'outil, dans l'ordre.

const SCRIPTS = [
  {
    match: /trie les ventes/i,
    codes: [
      'const ventes = parseCSV(files["ventes.csv"]);\nconsole.log(ventes.length + " lignes lues");\nmean(ventes, "montant");',
      `// Ventes par ville, de la plus grosse à la plus petite.
const ventes = parseCSV(files["ventes.csv"]);
const parVille = new Map();
for (const { ville, prix, quantite } of ventes) {
  parVille.set(ville, (parVille.get(ville) ?? 0) + prix * quantite);
}
const lignes = [...parVille].map(([ville, total]) => ({ ville, total: round(total, 2) }));
lignes.sort((a, b) => b.total - a.total);
console.table(lignes);
save("ventes triées.csv", lignes);
round(mean(lignes, "total"), 2);`,
    ],
    answer: 'Lyon arrive en tête. Le tableau trié est dans **ventes triées.csv** ; la moyenne par ville est de 203,17 €.',
  },
  {
    match: /en python/i,
    codes: ['def aire(r):\n    return 3.14159 * r ** 2\n\nprint(f"{aire(2)}")'],
    answer: 'Je recommence en JavaScript.',
  },
  {
    match: /tous les couples/i,
    codes: ['const couples = [];\nwhile (true) couples.push(new Array(1e5).fill(1.5));'],
    answer: 'Il y en a trop pour les garder tous : je vais les compter.',
  },
]

module.exports = (ctx) => {
  const { app, settings } = ctx
  settings.saveSettings({ tools: { enabled: true } })
  let received = []

  app.post('/fake/v1/chat/completions', (req, res, next) => {
    const messages = req.body?.messages || []
    const script = SCRIPTS.find((s) => s.match.test(ctx.lastUserText(messages)))
    if (!script || !req.body.stream || !(req.body.tools || []).some((t) => t.function?.name === 'run_code')) return next()
    const lastUser = messages.map((m) => m.role).lastIndexOf('user')
    const results = messages.slice(lastUser + 1).filter((m) => m.role === 'tool').map((m) => m.content)
    if (results.length) received = results
    const code = script.codes[results.length]
    const chunks = code === undefined
      ? script.answer.split(/(?<= )/).map((content) => ({ content }))
      : [
          { tool_calls: [{ index: 0, id: `call_code_${Date.now()}_${results.length}`, type: 'function', function: { name: 'run_code', arguments: '' } }] },
          { tool_calls: [{ index: 0, function: { arguments: JSON.stringify({ code }) } }] },
        ]
    res.setHeader('Content-Type', 'text/event-stream')
    for (const delta of chunks) res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta }] }) + '\n\n')
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: code === undefined ? 'stop' : 'tool_calls' }], usage: { prompt_tokens: 100, completion_tokens: 20, total_tokens: 120 } }) + '\n\n')
    res.end('data: [DONE]\n\n')
  })
  app.get('/fixture/runcode/results', (_req, res) => res.json({ results: received }))
}
