'use strict'
// Complément « screenshots » (scénario fresh+screenshots) : les données de démonstration des
// captures du README (tests/ui_screenshots.rs). Tout est inventé : ni nom, ni chemin, ni
// donnée de la machine.
//
//   « Lire un gros fichier CSV »   discussion du Chat : code, tableau
//   « Total du panier faux »       session d'Hector Code, dans un vrai dépôt git jetable :
//                                  lecture, modification (diff), tests, bilan
//
// Les projets sont dans le dossier de données du test, qui porte le nom de l'utilisateur de la
// machine : l'application les voit sous C:\Projets.

const fs = require('node:fs')
const path = require('node:path')
const { execFileSync } = require('node:child_process')

const MODEL = 'qwen3-14b'
const SHOWN = 'C:\\Projets'
const HOUR = 3_600_000

module.exports = (ctx) => {
  const { app, dataDir, requireServer, conversations, projects, settings } = ctx
  const { getDb } = requireServer('utils/database')
  const sessions = requireServer('models/codeSession')
  const { computeDiff, catN, splitLines } = requireServer('utils/code/diff')
  const base = path.resolve(dataDir, 'projets')
  const t0 = Date.now()

  hideBase(app, base)

  // --- Réglages et modèle ------------------------------------------------------------------
  ctx.MODELS.splice(0, ctx.MODELS.length, MODEL, 'gemma-3-12b-it')
  settings.saveSettings({ onboarded: true, userName: 'Camille', activeProviderId: 'lmstudio', activeModel: MODEL })
  app.get('/fake/api/v0/models', (_req, res) => res.json({ data: ctx.MODELS.map((id) => ({ id, state: id === MODEL ? 'loaded' : 'not-loaded', max_context_length: 131072, ...(id === MODEL ? { loaded_context_length: 65536 } : {}) })) }))

  // --- Chat --------------------------------------------------------------------------------
  projects.createProject({ id: 'p-jardin', name: 'Jardin partagé', context: '' })
  projects.createProject({ id: 'p-physique', name: 'Cours de physique', context: '' })
  let age = 0
  const chat = (id, title, messages, projectId = null) => {
    conversations.createConversation({ id, title, projectId, providerId: 'lmstudio', model: MODEL })
    messages.forEach(([role, content], i) => conversations.addMessage({ id: `${id}_m${i + 1}`, conversationId: id, role, content }))
    const at = t0 - ++age * HOUR
    getDb().prepare('UPDATE conversations SET created_at = ?, updated_at = ? WHERE id = ?').run(at, at, id)
    getDb().prepare('UPDATE messages SET created_at = ? + rowid WHERE conversation_id = ?').run(at, id)
  }
  const short = (question) => [['user', question], ['assistant', 'Voici une première réponse, à compléter ensemble.']]

  chat('c-csv', 'Lire un gros fichier CSV', [
    ['user', 'Comment totaliser les ventes d’un CSV de 6 Go sans saturer la mémoire ?'],
    ['assistant', [
      'Lisez le fichier **ligne par ligne** : seuls les totaux restent en mémoire, quelle que soit la taille du fichier.',
      '',
      '```python',
      'import csv',
      'from collections import defaultdict',
      '',
      'totaux = defaultdict(float)',
      'with open("ventes.csv", newline="", encoding="utf-8") as fichier:',
      '    for ligne in csv.DictReader(fichier):',
      '        totaux[ligne["region"]] += float(ligne["montant"])',
      '',
      'for region, total in sorted(totaux.items()):',
      '    print(f"{region:<12} {total:>12.2f} €")',
      '```',
      '',
      'Selon ce que vous ferez ensuite, une autre méthode peut mieux convenir :',
      '',
      '| Méthode | Mémoire | À choisir pour |',
      '|---|---|---|',
      '| `csv`, ligne par ligne | Très faible | Un total, un comptage, un filtre |',
      '| `pandas` avec `chunksize` | Moyenne | Des calculs par blocs |',
      '| SQLite | Faible | Des questions répétées |',
    ].join('\n')],
  ])
  conversations.setTokenCount('c-csv', 1840)
  chat('c-marees', 'Expliquer les marées simplement', short('Explique-moi les marées avec des mots simples.'))
  chat('c-pain', 'Pain au levain, sans pétrin', short('Une recette de pain au levain sans pétrin ?'))
  chat('c-regex', 'Expression régulière pour les dates', short('Une expression régulière pour trouver des dates au format AAAA-MM-JJ ?'))
  chat('c-velo', 'Itinéraire à vélo le long du canal', short('Propose trois étapes à vélo le long d’un canal.'))
  chat('c-lettre', 'Relire une lettre de motivation', short('Relis ma lettre de motivation.'))
  chat('c-pendule', 'Période d’un pendule', short('Comment calculer la période d’un pendule ?'), 'p-physique')

  // --- Hector Code ------------------------------------------------------------------------
  const other = (dir, title) => {
    fs.mkdirSync(path.join(base, dir), { recursive: true })
    sessions.createSession({ root: path.join(base, dir), title, providerId: 'lmstudio', model: MODEL })
  }
  other('meteo-locale', 'Lire le capteur toutes les minutes')
  other('meteo-locale', 'Exporter les relevés en CSV')
  other('carnet-recettes', 'Recherche par ingrédient')

  const root = path.join(base, 'boutique')
  const put = (rel, text) => {
    fs.mkdirSync(path.dirname(path.join(root, rel)), { recursive: true })
    fs.writeFileSync(path.join(root, rel), text)
  }
  const before = {
    'src/panier.js': 'export function total(articles) {\n  let somme = 0\n  for (const article of articles) {\n    somme += article.prix\n  }\n  return somme\n}\n',
    'test/panier.test.js': "import test from 'node:test'\nimport assert from 'node:assert/strict'\nimport { total } from '../src/panier.js'\n\ntest('additionne les articles', () => {\n  assert.equal(total([{ prix: 4 }, { prix: 6 }]), 10)\n})\n\ntest('compte les quantités', () => {\n  assert.equal(total([{ prix: 2.5, quantite: 3 }]), 7.5)\n})\n",
  }
  const file = 'src/panier.js'
  const fixed = before[file].replace('somme += article.prix\n', 'somme += article.prix * (article.quantite ?? 1)\n')
  for (const [rel, text] of Object.entries(before)) put(rel, text)
  put('package.json', '{ "name": "boutique", "type": "module", "scripts": { "test": "node --test" } }\n')
  commitAll(requireServer, dataDir, root)
  put(file, fixed)

  sessions.createSession({ id: 's-panier', root, title: 'Total du panier faux', providerId: 'lmstudio', model: MODEL, mode: 'acceptEdits' })
  sessions.addMessage({ sessionId: 's-panier', role: 'user', kind: 'prompt', content: 'Le total du panier est faux dès qu’un article est pris en plusieurs exemplaires. Corrige-le et lance les tests.' })
  let n = 0
  const tool = (name, input, ms, output, display) => ({ type: 'tool', id: `t${++n}`, name, input, status: 'success', output, startedAt: t0 - 60_000, finishedAt: t0 - 60_000 + ms, display })
  const place = { path: path.join(root, file), displayPath: file }
  const lines = splitLines(before[file])
  const tests = '✔ additionne les articles (0.8ms)\n✔ compte les quantités (0.1ms)\nℹ pass 2\nℹ fail 0'
  sessions.addMessage({
    sessionId: 's-panier',
    role: 'assistant',
    kind: 'turn',
    blocks: [
      tool('Read', { file_path: file }, 12, catN(lines), { ...place, kind: 'text', startLine: 1, endLine: lines.length, totalLines: lines.length }),
      { type: 'text', text: 'La boucle ajoute le prix sans regarder la quantité.' },
      tool('Edit', { file_path: file }, 40, `The file ${file} has been updated.`, { ...place, isNew: false, replacements: 1, strategy: 'exact', diff: computeDiff(before[file], fixed) }),
      tool('Bash', { command: 'npm test', description: 'Lance les tests' }, 640, tests, { command: 'npm test', description: 'Lance les tests', output: tests, exitCode: 0, timedOut: false, interrupted: false, background: null, cwd: root, shell: 'bash' }),
      { type: 'text', text: 'C’est corrigé : `total()` multiplie maintenant chaque prix par sa quantité. Les **2 tests passent**.' },
    ],
  })
  sessions.updateSession('s-panier', { tokenCount: 31_200 })
}

/** Premier commit du projet, sans lire la configuration git de la machine. */
function commitAll(requireServer, dataDir, root) {
  const exe = requireServer('utils/code/worktree').findGit()
  if (!exe) throw new Error('git est nécessaire à ce scénario')
  const config = path.join(dataDir, 'gitconfig')
  fs.writeFileSync(config, '[core]\n\tautocrlf = false\n[init]\n\tdefaultBranch = main\n[user]\n\tname = Camille\n\temail = camille@example.invalid\n')
  // Les données de test sont dans client/target : sans plafond, git y trouverait le dépôt
  // d'HectorLLM lui-même.
  Object.assign(process.env, { GIT_CONFIG_GLOBAL: config, GIT_CONFIG_NOSYSTEM: '1', GIT_CEILING_DIRECTORIES: path.resolve(dataDir) })
  for (const k of ['GIT_AUTHOR_NAME', 'GIT_AUTHOR_EMAIL', 'GIT_COMMITTER_NAME', 'GIT_COMMITTER_EMAIL', 'GIT_DIR', 'GIT_WORK_TREE']) delete process.env[k]
  for (const args of [['init', '-q'], ['add', '-A'], ['commit', '-q', '-m', 'Premier jet du panier']]) execFileSync(exe, args, { cwd: root, windowsHide: true, stdio: 'pipe' })
}

/** Montre à l'application le dossier `base` sous le nom SHOWN, dans les deux sens. */
function hideBase(app, base) {
  const inJson = (s) => JSON.stringify(s).slice(1, -1)
  const hide = (body) => (typeof body === 'string' ? body.replaceAll(inJson(base), () => inJson(SHOWN)) : body)
  const real = (v) => (typeof v === 'string' ? v.replaceAll(SHOWN, () => base) : v)
  app.use('/api', function hideBase(req, res, next) {
    for (const bag of [req.query, req.body]) for (const k of Object.keys(bag || {})) bag[k] = real(bag[k])
    const { send, write } = res
    res.send = (body) => send.call(res, hide(body))
    res.write = (chunk, ...rest) => write.call(res, hide(chunk), ...rest)
    next()
  })
  // Avant les vraies routes.
  const stack = app._router.stack
  const layer = stack.pop()
  stack.splice(stack.findIndex((l) => l.name === 'router'), 0, layer)
}
