'use strict'

// Hallucinations et auto-vérification (essais Qwen4 du 17 déc. 2026) : contrôle déterministe
// du résumé de compaction, moyen de test repéré par le code, consigne de rapport des sous-agents.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const context = require('../utils/code/context')
const verify = require('../utils/code/verify')

const dirs = []
after(() => {
  for (const d of dirs) fs.rmSync(d, { recursive: true, force: true })
})

function tree(files) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-selfcheck-'))
  dirs.push(dir)
  for (const [name, content] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, name)), { recursive: true })
    fs.writeFileSync(path.join(dir, name), content)
  }
  return dir
}

// --- Résumé de compaction ------------------------------------------------------------------

const SOURCE = [
  '[User]: Au mot « bilan », rappelez-moi que le seuil de la chaîne 11v doit passer à 12 en janvier.',
  '[Tool result]: article;quantite;seuil\nChaîne 11v;8;10\nPédalier;1 200;5',
  '[Assistant tool call]: Edit({"file_path":"C:\\\\Users\\\\u\\\\proj\\\\stock\\\\stock.js","old_string":"parseInt(q)"}) prochainJourOuvre 6.83 R261224-128',
].join('\n\n')

test('résumé : valeurs absentes de la conversation repérées (la valeur inventée « 11 »), formes équivalentes acceptées', () => {
  const summary = [
    '## Important Details',
    '- Au mot « bilan » : le seuil de la chaîne 11v doit passer de 11 à 12 en janvier.',
    '- Corrigé `stock/stock.js` (C:/Users/u/proj/stock/stock.js) ; ne pas toucher `stock/stock.csv`.',
    '- Pédalier : 1200 en stock ; TVA attendue 6,83 ; réservation R261224-128 ; `prochainJourOuvre()` et `valeurStock()`.',
    '## Next Move',
    '1. Lancer les tests (3/3).',
  ].join('\n')
  assert.deepEqual(context.unverifiedValues(summary, SOURCE), ['11', 'stock/stock.csv', 'valeurStock'])
  // Rien d'inventé : rien à signaler.
  assert.deepEqual(context.unverifiedValues('- Seuil de la chaîne 11v : de 10 à 12.\n- `stock/stock.js` corrigé.', SOURCE), [])
})

test('résumé : un nombre vu seulement comme numéro de ligne ne prouve pas une valeur (faille du n° 49 en réel)', () => {
  // Cas réel : « de 11 à 12 » passait parce que « calcul.js:11 » figurait dans la conversation.
  const source = [
    '[Tool result]: calcul.js:11:  if (stock < seuil) alerte()',
    '[Tool result]:     12\tconst seuil = 10',
    '[Assistant]: Le seuil est défini ligne 12 ; voir aussi #L40 et lines 4-9.',
  ].join('\n')
  assert.deepEqual(context.unverifiedValues('- Seuil : passer de 11 à 12.', source), ['11', '12'])
  assert.deepEqual(context.unverifiedValues('- Seuil : passer de 10 à 40.', source), ['40'])
  // Positions citées par le résumé : comparées à toute la conversation, sans fausse alerte.
  assert.deepEqual(context.unverifiedValues('- Alerte à `calcul.js:11`, seuil défini ligne 12 (lignes 4-9).', source), [])
  // Un nombre cité une fois comme valeur est contrôlé comme tel, même s'il apparaît aussi comme position.
  assert.deepEqual(context.unverifiedValues('- Voir ligne 11.\n- Stock minimal : 11.', source), ['11'])
  assert.equal(context.maskPositions('a.js:11:5 ligne 12 L40\n    7\tx'), 'a.js:##:# ligne ## L##\n    #\tx')
})

test('compaction : avancement et trace du contrôle (n° 53) ; avis pour l’utilisateur', async () => {
  const history = [
    { role: 'user', content: 'Le seuil de la chaîne 11v doit passer à 12. Le CSV dit : Chaîne 11v;8;10' },
    { role: 'assistant', content: 'Noté.' },
  ]
  const progress = []
  let check = null
  const provider = {
    calls: 0,
    async streamChat({ onToken }) {
      this.calls++
      if (this.calls === 1) {
        onToken('<think>Je relis.</think>')
        onToken('## Objective\n- Seuil de 11 à 12.')
      } else onToken('## Objective\n- Seuil de 10 à 12.')
    },
  }
  const out = await context.compact({ provider, history, contextLength: 16000, onProgress: (p) => progress.push(p), onCheck: (c) => { check = c } })
  assert.equal(out, '## Objective\n- Seuil de 10 à 12.')
  assert.equal(progress[0].step, 'summary')
  assert.equal(progress[0].chars, 0)
  assert.ok(progress.some((p) => p.step === 'retry'), 'réécriture signalée')
  assert.ok(progress.every((p) => Number.isFinite(p.since)))
  assert.deepEqual(check, { flagged: ['11'], retried: true, kept: 'retry', left: [] })
  assert.equal(context.checkNotice(check), 'Résumé contrôlé : il citait des valeurs absentes de la conversation (« 11 »). Le modèle l’a réécrit une fois, sans elles.')
  assert.equal(context.checkNotice({ flagged: ['11', '13'], retried: true, kept: 'retry', left: ['13'] }), 'Résumé contrôlé : il citait des valeurs absentes de la conversation (« 11 », « 13 »). Réécrit une fois ; il en reste « 13 », signalées dans le résumé (section « Unverified »).')
  assert.equal(context.checkNotice({ flagged: ['11'], retried: true, kept: 'first', left: ['11'] }), 'Résumé contrôlé : il citait des valeurs absentes de la conversation (« 11 »). La réécriture n’a pas fait mieux : la première version est gardée. Elles sont signalées dans le résumé (section « Unverified »).')
  assert.equal(context.checkNotice({ flagged: [], retried: false, kept: 'first', left: [] }), null)
  // Résumé fidèle du premier coup : contrôle tracé, pas d'avis.
  let clean = null
  await context.compact({ provider: { async streamChat({ onToken }) { onToken('## Objective\n- Seuil de 10 à 12.') } }, history, contextLength: 16000, onCheck: (c) => { clean = c } })
  assert.deepEqual(clean, { flagged: [], retried: false, kept: 'first', left: [] })
})

test('compaction : une reprise qui nomme les valeurs absentes ; ce qui reste est signalé, sans échec', async () => {
  const history = [
    { role: 'user', content: 'Le seuil de la chaîne 11v doit passer à 12 en janvier. Le CSV dit : Chaîne 11v;8;10' },
    { role: 'assistant', content: 'Noté.' },
  ]
  // 1) Corrigé à la reprise.
  const seen = []
  const fixing = {
    async streamChat({ messages, onToken }) {
      seen.push(messages)
      onToken(seen.length === 1 ? '## Objective\n- Seuil de 11 à 12.' : '## Objective\n- Seuil de 10 à 12.')
    },
  }
  const ok = await context.compact({ provider: fixing, history, contextLength: 16000 })
  assert.equal(ok, '## Objective\n- Seuil de 10 à 12.')
  assert.equal(seen.length, 2)
  const retry = seen[1]
  assert.equal(retry.at(-2).role, 'assistant')
  assert.match(retry.at(-1).content, /^These values in your summary do not appear in the conversation: `11`\. Write the whole summary again with the same structure, keeping only what the conversation states/)
  // 2) Toujours absente après la reprise : signalée dans le résumé.
  let n = 0
  const stubborn = { async streamChat({ onToken }) { n++; onToken('## Objective\n- Seuil de 11 à 12.') } }
  const marked = await context.compact({ provider: stubborn, history, contextLength: 16000 })
  assert.equal(n, 2, 'une seule reprise')
  assert.equal(marked, '## Objective\n- Seuil de 11 à 12.\n\n## Unverified\n- These values were not found in the summarized conversation and may be wrong: `11`. Check them in the files before relying on them.')
  // 3) Résumé fidèle : aucune reprise.
  let calls = 0
  const faithful = { async streamChat({ onToken }) { calls++; onToken('## Objective\n- Seuil de 10 à 12.') } }
  assert.equal(await context.compact({ provider: faithful, history, contextLength: 16000 }), '## Objective\n- Seuil de 10 à 12.')
  assert.equal(calls, 1)
})

test('résumé : gabarit avec la règle des faits énoncés ; enveloppe avec rappel de relire, ancienne enveloppe encore reconnue', () => {
  assert.match(context.COMPACT_PROMPT, /- Write only what the conversation states\. When a value \(a number, a path, a name, a setting\) is not stated, do not guess it: leave it out or write that it is unknown\./)
  const wrapped = context.compactWrapper('RÉSUMÉ')
  assert.match(wrapped, /<\/summary>\nThe summary was written by a model and can be wrong about details: before you rely on a specific value from it \(a number, a setting, the content of a file\), check it in the files or in a command's output\.\nContinue from where it left off/)
  assert.equal(context.splitPreviousSummary([{ role: 'user', content: `${wrapped}\n\nSuite` }]).previousSummary, 'RÉSUMÉ')
  const legacy = 'This session is being continued from a previous conversation that ran out of context. The conversation is summarized below:\n<summary>\nANCIEN\n</summary>\nContinue from where it left off without asking the user further questions.'
  const split = context.splitPreviousSummary([{ role: 'user', content: `${legacy}\n\nSuite` }])
  assert.equal(split.previousSummary, 'ANCIEN')
  assert.deepEqual(split.messages, [{ role: 'user', content: 'Suite' }])
})

// --- Moyen de test repéré par le code ----------------------------------------------------------

test('moyen de test : script test de package.json (npm, pnpm, yarn), test.js voisin, Cargo, pytest, Makefile ; rien pour un texte', () => {
  const npm = tree({ 'package.json': '{"scripts":{"test":"node --test"}}', 'src/a.js': '' })
  assert.deepEqual(verify.testCommandFor(path.join(npm, 'src', 'a.js'), { root: npm }), { command: 'npm test', source: 'the test script of package.json', dir: npm })
  const pnpm = tree({ 'package.json': '{"scripts":{"test":"vitest"}}', 'pnpm-lock.yaml': '', 'a.ts': '' })
  assert.equal(verify.testCommandFor(path.join(pnpm, 'a.ts'), { root: pnpm }).command, 'pnpm test')
  // Script par défaut de npm (échoue toujours) : pas un test ; test.js voisin à la place.
  const nested = tree({ 'package.json': '{"scripts":{"test":"echo \\"Error: no test specified\\" && exit 1"}}', 'agenda/jours.js': '', 'agenda/test.js': '' })
  assert.deepEqual(verify.testCommandFor(path.join(nested, 'agenda', 'jours.js'), { root: nested }), { command: 'node test.js', source: 'test.js', dir: path.join(nested, 'agenda') })
  const rust = tree({ 'Cargo.toml': '', 'src/main.rs': '' })
  assert.equal(verify.testCommandFor(path.join(rust, 'src', 'main.rs'), { root: rust })?.command, 'cargo test')
  const py = tree({ 'pyproject.toml': '[tool.pytest.ini_options]\n', 'pkg/m.py': '' })
  assert.equal(verify.testCommandFor(path.join(py, 'pkg', 'm.py'), { root: py }).command, 'python -m pytest')
  const make = tree({ 'Makefile': 'build:\n\tcc x.c\ntest:\n\t./run\n', 'x.c': '' })
  assert.equal(verify.testCommandFor(path.join(make, 'x.c'), { root: make }).command, 'make test')
  assert.equal(verify.testCommandFor(path.join(npm, 'README.md'), { root: npm }), null, 'texte : rien à tester')
  assert.equal(verify.testCommandFor(path.join(npm, 'data.csv'), { root: npm }), null)
  assert.equal(verify.testCommandFor(path.join(tree({ 'a.js': '' }), 'a.js'), {}), null, 'aucun moyen repéré')
  // On ne remonte pas au-dessus de la racine du projet.
  const outer = tree({ 'package.json': '{"scripts":{"test":"jest"}}', 'inner/a.js': '' })
  assert.equal(verify.testCommandFor(path.join(outer, 'inner', 'a.js'), { root: path.join(outer, 'inner') }), null)
})

test('sous-agents : rapport qui sépare le vérifié (exécuté) du déduit', () => {
  const text = fs.readFileSync(path.join(__dirname, '..', 'utils', 'code', 'agents.js'), 'utf8')
  assert.match(text, /Mark each conclusion as verified \(you ran a command or a test, or opened the page: give it with its result\) or deduced \(only from reading the code\), and say what you could not verify\./)
})
