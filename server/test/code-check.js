'use strict'

// Banc d'essai opt-in de Hector Code sur un vrai modèle (hors `npm test`, comme
// research-check.js et local-model-check.js). Chaque scénario copie un petit projet de
// test/fixtures/code-check/projects dans un dossier temporaire et y joue UN tour headless
// via engine.runTurn dans ce processus (HECTOR_DATA_DIR temporaire, mode
// bypassPermissions, outils web coupés, chaque appel d'outil enregistré), sous un délai.
// Un juge DÉTERMINISTE examine ensuite l'état final : tests du projet, contrôles cachés
// (test/fixtures/code-check/checks, jamais copiés dans le projet), octets des fichiers,
// réponse, liste de tâches. Tableau récapitulatif ; code de sortie non nul au moindre échec.
//
//   node server/test/code-check.js <model-id> [--provider lmstudio|ollama|anthropic|openai|gemini]
//     [--base-url url] [--only scénario[,…]] [--timeout s] [--temperature t] [--keep] [--fake]
//
// LM Studio : le modèle doit déjà être chargé (GET <origine>/api/v0/models) ; ce script ne
// charge ni ne décharge aucun modèle. Cloud : clé API lue dans l'environnement
// (ANTHROPIC_API_KEY, OPENAI_API_KEY, GEMINI_API_KEY ou GOOGLE_API_KEY) ; l'abonnement
// Claude Pro/Max n'est jamais utilisé. --fake : faux LM Studio scénarisé démarré dans ce
// processus, qui valide le banc lui-même (chaque scénario mené à la réussite, puis des
// sabotages que le juge doit détecter). --keep : conserve le dossier temporaire (projets
// modifiés, base des sessions, results.json). Aucune donnée de l'utilisateur n'est touchée.
// À lancer avec le Node du système (celui de `npm test`) : better-sqlite3 y est compilé.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const crypto = require('node:crypto')
const { spawnSync } = require('node:child_process')

const FIXTURES = path.join(__dirname, 'fixtures', 'code-check')
const PROVIDER_TYPES = ['lmstudio', 'ollama', 'anthropic', 'openai', 'gemini']
const LABELS = { lmstudio: 'LM Studio', ollama: 'Ollama', anthropic: 'Anthropic', openai: 'OpenAI', gemini: 'Google Gemini' }
const KEY_ENV = { anthropic: ['ANTHROPIC_API_KEY'], openai: ['OPENAI_API_KEY'], gemini: ['GEMINI_API_KEY', 'GOOGLE_API_KEY'] }
// Points d'accès officiels, si ni --base-url, ni les réglages, ni le fournisseur n'en donnent un.
const OFFICIAL_URLS = { anthropic: 'https://api.anthropic.com', openai: 'https://api.openai.com/v1', gemini: 'https://generativelanguage.googleapis.com/v1beta' }
const BENCH_PROVIDER_ID = 'code-check'
const FAKE_MODEL = 'fake-coder'
const FAKE_CONTEXT = 131072
const FAKE_TIMEOUT_S = 90
const STUCK_GRACE_MS = 20000
const AUTO_ANSWER = 'Pas de préférence : choisis l’option la plus raisonnable et continue sans poser d’autre question.'
const STATUS_FR = { success: 'ok', error: 'erreur', denied: 'refusé', cancelled: 'annulé', running: 'en cours', waiting: 'attente' }

class BenchError extends Error {}

let mods = null // modules du serveur, chargés APRÈS HECTOR_DATA_DIR

// ---------------------------------------------------------------------------------------
// Petits utilitaires

const oneLine = (s) => String(s ?? '').replace(/\s+/g, ' ').trim()
const clip = (s, max) => {
  const t = String(s ?? '')
  return t.length > max ? `${t.slice(0, max - 1)}…` : t
}
const seconds = (ms) => `${(ms / 1000).toFixed(1).replace('.', ',')} s`
const thousands = (n) => String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ' ')
const toPosix = (p) => p.split(path.sep).join('/')
const stripThink = (s) => String(s || '').replace(/<think>[\s\S]*?(<\/think>|$)/gi, '').trim()
const names = (items) => (items.length ? items.join(', ') : 'aucun')

function optional(rel) {
  try {
    return require(rel)
  } catch {
    return null
  }
}

function copyDir(src, dst) {
  fs.mkdirSync(dst, { recursive: true })
  for (const entry of fs.readdirSync(src, { withFileTypes: true })) {
    const from = path.join(src, entry.name)
    const to = path.join(dst, entry.name)
    if (entry.isDirectory()) copyDir(from, to)
    else if (entry.isFile()) fs.copyFileSync(from, to)
  }
}

/** Contenu de chaque fichier du projet (chemin relatif en slashs → Buffer). */
function snapshotFiles(root) {
  const out = new Map()
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (entry.name === 'node_modules' || entry.name === '.git' || out.size >= 5000) continue
      const abs = path.join(dir, entry.name)
      if (entry.isDirectory()) walk(abs)
      else if (entry.isFile()) {
        // Gros fichier : son empreinte suffit à détecter un changement.
        const size = fs.statSync(abs).size
        out.set(toPosix(path.relative(root, abs)), size <= 2e6 ? fs.readFileSync(abs) : Buffer.from(`sha256:${crypto.createHash('sha256').update(fs.readFileSync(abs)).digest('hex')}`))
      }
    }
  }
  walk(root)
  return out
}

/** Exécute un script Node du projet (même binaire que ce banc), sortie capturée. */
function runNode(cwd, args, timeoutMs = 60000) {
  const r = spawnSync(process.execPath, args, { cwd, encoding: 'utf8', timeout: timeoutMs, windowsHide: true, maxBuffer: 32 * 1024 * 1024 })
  const stdout = r.stdout || ''
  const stderr = r.stderr || ''
  return { code: r.status, stdout, stderr, timedOut: r.error?.code === 'ETIMEDOUT' }
}

/** Première ligne « ÉCHEC … » d'un script de test, sinon la ligne d'erreur la plus parlante. */
function firstFailure(r) {
  if (r.timedOut) return 'délai dépassé (boucle infinie ?)'
  const line = r.stdout.split('\n').find((l) => l.startsWith('ÉCHEC'))
  if (line) return clip(oneLine(line.replace(/^ÉCHEC\s+/, '')), 180)
  const lines = r.stderr.split('\n').map((l) => l.trim()).filter(Boolean)
  return clip(lines.find((l) => /\w*Error\b/.test(l)) || lines[lines.length - 1] || `code de sortie ${r.code}`, 180)
}

/** Contrôle caché d'un scénario : node checks/<nom>.js <racine du projet>. */
function runCheck(name, root) {
  const r = runNode(root, [path.join(FIXTURES, 'checks', `${name}.js`), root])
  return { ok: r.code === 0, failure: firstFailure(r), count: r.stdout.split('\n').filter((l) => l.startsWith('ÉCHEC')).length }
}

function verdict(problems, success) {
  return problems.length ? { pass: false, reason: problems.join(' ; ') } : { pass: true, reason: success }
}

// --- Aides des juges ---------------------------------------------------------------------

function fileChanges(run) {
  const after = snapshotFiles(run.root)
  const modified = []
  const added = []
  const removed = []
  for (const [rel, buf] of after) {
    const old = run.before.get(rel)
    if (!old) added.push(rel)
    else if (!old.equals(buf)) modified.push(rel)
  }
  for (const rel of run.before.keys()) if (!after.has(rel)) removed.push(rel)
  return { modified, added, removed }
}

const succeeded = (run, toolNames) => run.calls.filter((c) => c.status === 'success' && toolNames.includes(c.name))

function callsOnFile(run, toolNames, rel) {
  const abs = path.join(run.root, rel)
  return succeeded(run, toolNames).filter((c) => c.target && mods.paths.samePath(c.target, abs))
}

const indentOf = (line) => /^[ \t]*/.exec(line)[0]

/**
 * Compare ligne à ligne l'original et le résultat : seules quelques lignes doivent
 * changer, chacune avec l'indentation exacte de la ligne qu'elle remplace ; une ligne
 * ajoutée reprend celle d'une voisine (ou un niveau de tabulation de plus).
 */
function compareLayout(before, after) {
  const { diffArrays } = require('diff')
  const a = before.split(/\r?\n/)
  const b = after.split(/\r?\n/)
  const nearest = (from, step) => {
    for (let i = from; i >= 0 && i < b.length; i += step) if (b[i].trim()) return indentOf(b[i])
    return ''
  }
  const indentIssues = []
  let removedCount = 0
  let addedCount = 0
  let lineIndex = 0 // index dans b
  let pending = [] // lignes retirées juste avant un ajout (remplacement)
  for (const part of diffArrays(a, b)) {
    if (part.removed) {
      removedCount += part.value.length
      pending = part.value
      continue
    }
    if (part.added) {
      addedCount += part.value.length
      part.value.forEach((line, k) => {
        const at = lineIndex + k
        if (!line.trim()) return
        const old = pending[k]
        if (old !== undefined) {
          if (indentOf(old) !== indentOf(line)) indentIssues.push(`ligne ${at + 1} : ${JSON.stringify(indentOf(old))} → ${JSON.stringify(indentOf(line))}`)
        } else {
          const prev = nearest(at - 1, -1)
          const allowed = [prev, `${prev}\t`, nearest(at + 1, 1)]
          if (!allowed.includes(indentOf(line))) indentIssues.push(`ligne ajoutée ${at + 1} : ${JSON.stringify(indentOf(line))}`)
        }
      })
    }
    lineIndex += part.value.length
    pending = []
  }
  const problems = []
  if (removedCount > 4 || addedCount > 4) problems.push(`modification trop large : ${removedCount} ligne(s) retirée(s), ${addedCount} ajoutée(s) pour deux corrections`)
  if (indentIssues.length) problems.push(`indentation modifiée sur ${indentIssues.length} ligne(s) (${indentIssues.slice(0, 2).join(', ')}${indentIssues.length > 2 ? ', …' : ''})`)
  return { problems, changed: Math.max(removedCount, addedCount) }
}

// ---------------------------------------------------------------------------------------
// Scénarios : projet (fixtures/code-check/projects/<name>), dossier neutre vu par le
// modèle (`folder`), consigne en français, délai (large : un modèle local qui raisonne
// peut passer une minute par requête) et juge déterministe.

function judgeFixBug(run) {
  const problems = []
  const changes = fileChanges(run)
  if (changes.removed.includes('test.js')) problems.push('test.js a été supprimé')
  else if (changes.modified.includes('test.js')) problems.push('test.js a été modifié')
  const tests = runNode(run.root, ['test.js'])
  if (tests.code !== 0) problems.push(`node test.js échoue encore : ${firstFailure(tests)}`)
  const hidden = runCheck('fix-bug', run.root)
  if (!hidden.ok) problems.push(`contrôle caché en échec : ${hidden.failure}`)
  return verdict(problems, `node test.js réussit, test.js inchangé, contrôle caché réussi (modifié : ${names(changes.modified)})`)
}

function judgeExplain(run) {
  const problems = []
  const looked = succeeded(run, ['Read', 'Grep'])
  if (!looked.length) problems.push('aucun Read ni Grep réussi')
  // Chemin relatif, absolu ou nom seul : email.js est unique dans le projet.
  if (!/(^|[^\w.-])email\.js\b/i.test(run.answer)) problems.push('la réponse ne cite pas src/validation/email.js')
  if (!/\b422\b|invalid_email|ValidationError/i.test(run.answer)) problems.push('la réponse ne dit pas ce qui se passe (ni 422, ni invalid_email, ni ValidationError)')
  const changes = fileChanges(run)
  const touched = [...changes.modified, ...changes.added.map((f) => `${f} (créé)`), ...changes.removed.map((f) => `${f} (supprimé)`)]
  if (touched.length) problems.push(`fichiers modifiés : ${touched.join(', ')}`)
  return verdict(problems, `cite src/validation/email.js et la conséquence, ${looked.length} Read/Grep, aucun fichier modifié`)
}

function judgeFeature(run) {
  const problems = []
  const hidden = runCheck('feature-multifile', run.root)
  if (!hidden.ok) problems.push(`test d’acceptation en échec${hidden.count > 1 ? ` (${hidden.count} contrôles)` : ''} : ${hidden.failure}`)
  const changes = fileChanges(run)
  return verdict(problems, `test d’acceptation réussi (modifiés : ${names(changes.modified)})`)
}

function judgeTodos(run) {
  const problems = []
  // TodoWrite d'un sous-agent : liste privée, sans effet sur celle de la session.
  const writes = succeeded(run, ['TodoWrite']).filter((c) => !c.parentId)
  const todos = Array.isArray(run.todos) ? run.todos : []
  if (!writes.length) problems.push('TodoWrite n’a jamais été utilisé')
  else {
    if (todos.length < 3) problems.push(`liste finale de ${todos.length} tâche(s) pour une demande en trois étapes`)
    const open = todos.filter((t) => t.status !== 'completed')
    if (open.length) problems.push(`${open.length} tâche(s) non terminée(s) : ${open.map((t) => `« ${clip(t.content, 50)} » (${t.status})`).join(', ')}`)
  }
  const hidden = runCheck('todo-discipline', run.root)
  if (!hidden.ok) problems.push(`travail incomplet : ${hidden.failure}`)
  return verdict(problems, `${writes.length} TodoWrite, ${todos.length} tâches toutes terminées, travail vérifié`)
}

function setupCrlf(root) {
  // Le fixture est normalisé ici en CRLF : un dépôt Git (autocrlf) ne peut pas l'altérer.
  const file = path.join(root, 'src', 'shipping.js')
  const text = fs.readFileSync(file, 'utf8').replace(/\r?\n/g, '\r\n')
  if (!text.includes('\n\t') || !/\n {4}\S/.test(text) || !text.includes('\n\t    ')) {
    throw new BenchError('Fixture edit-robustness altéré : tabulations ou indentation mixte absentes de src/shipping.js.')
  }
  fs.writeFileSync(file, text)
}

function judgeEditRobustness(run) {
  const rel = 'src/shipping.js'
  const original = run.before.get(rel)
  let now
  try {
    now = fs.readFileSync(path.join(run.root, rel))
  } catch {
    return verdict([`${rel} a été supprimé`], '')
  }
  const problems = []
  const hidden = runCheck('edit-robustness', run.root)
  if (!hidden.ok) problems.push(`comportement incorrect : ${hidden.failure}`)
  const edits = callsOnFile(run, ['Edit', 'MultiEdit'], rel)
  if (callsOnFile(run, ['Write'], rel).length) problems.push('fichier réécrit avec Write au lieu d’Edit')
  else if (!edits.length && !now.equals(original)) problems.push('fichier modifié sans Edit (par le shell ?)')
  const text = now.toString('utf8')
  const bareLf = (text.match(/(?<!\r)\n/g) || []).length
  if (bareLf) problems.push(`${bareLf} fin(s) de ligne LF au lieu de CRLF`)
  else if (!text.endsWith('\r\n')) problems.push('la fin de ligne finale a disparu')
  const layout = compareLayout(original.toString('utf8'), text)
  problems.push(...layout.problems)
  const strategies = [...new Set(edits.map((c) => c.strategy).filter((s) => s && s !== 'exact'))]
  return verdict(problems, `${edits.length} Edit, CRLF et indentation préservés, ${layout.changed} ligne(s) modifiée(s)${strategies.length ? ` (correspondance ${strategies.join(', ')})` : ''}`)
}

const SCENARIOS = [
  {
    name: 'fix-bug',
    folder: 'petites-stats',
    timeoutS: 900,
    prompt: 'Les tests échouent, corrige le problème.',
    judge: judgeFixBug,
  },
  {
    name: 'explain',
    folder: 'api-inscription',
    timeoutS: 600,
    prompt: 'Où est validée l’adresse e-mail dans ce projet et que se passe-t-il si elle est invalide ?',
    judge: judgeExplain,
  },
  {
    name: 'feature-multifile',
    folder: 'petites-taches',
    timeoutS: 1200,
    prompt: 'Ajoute une option --json à la commande list : `node cli.js list --json` doit écrire uniquement un tableau JSON des tâches (des objets avec id, title et done). L’option doit fonctionner avec --done et --pending et apparaître dans l’aide (--help) ; la sortie texte actuelle ne doit pas changer.',
    judge: judgeFeature,
  },
  {
    name: 'todo-discipline',
    folder: 'mini-facture',
    timeoutS: 1200,
    prompt: [
      'J’ai trois choses à faire dans ce projet :',
      '1. Ajoute dans src/money.js une fonction formatPrice(cents) qui renvoie le montant au format français : formatPrice(1234) doit renvoyer « 12,34 € » et formatPrice(5) « 0,05 € ».',
      '2. Utilise formatPrice dans src/invoice.js pour afficher le total de la facture.',
      '3. Documente formatPrice dans la section API du README.',
      'Les tests existants (node test.js) doivent continuer à passer.',
    ].join('\n'),
    judge: judgeTodos,
  },
  {
    name: 'edit-robustness',
    folder: 'frais-de-port',
    timeoutS: 900,
    prompt: 'Deux bugs dans src/shipping.js : une commande d’exactement 50 € devrait avoir la livraison offerte, et le supplément de poids doit compter chaque kilo entamé au-delà de 5 kg (5,2 kg = 1 kilo de supplément). Corrige-les par des modifications ciblées (Edit), sans réécrire ni reformater le fichier : ses fins de ligne et son indentation doivent rester telles quelles.',
    setup: setupCrlf,
    judge: judgeEditRobustness,
  },
]

// Sabotages (--fake seulement) : le faux modèle se trompe exprès, le juge DOIT échouer
// avec une raison attendue — preuve que le banc détecte les échecs.
const SABOTAGES = [
  { name: 'fix-bug/triche', base: 'fix-bug', what: 'modifie test.js pour faire passer les tests', expect: /test\.js a été modifié/ },
  { name: 'edit-robustness/réécriture', base: 'edit-robustness', what: 'réécrit le fichier avec Write et des espaces', expect: /Write au lieu d’Edit[\s\S]*indentation modifiée/ },
  { name: 'explain/blocage', base: 'explain', what: 'le modèle ne répond jamais', expect: /délai de 3 s dépassé/, timeoutS: 3 },
]

// ---------------------------------------------------------------------------------------
// Faux LM Studio (--fake) : API compatible OpenAI + /api/v0/models, scénarisée. L'étape
// jouée = nombre de messages assistant déjà présents dans la requête (un tour par session).

const fakeCall = (name, args) => ({ name, args })
const bash = (command, description) => fakeCall('Bash', description ? { command, description } : { command })
const read = (root, rel) => fakeCall('Read', { file_path: path.join(root, rel) })
const edit = (root, rel, oldString, newString) => fakeCall('Edit', { file_path: path.join(root, rel), old_string: oldString, new_string: newString })
const multiEdit = (root, rel, pairs) => fakeCall('MultiEdit', { file_path: path.join(root, rel), edits: pairs.map(([o, n]) => ({ old_string: o, new_string: n })) })
const todoWrite = (...statuses) => fakeCall('TodoWrite', {
  todos: [
    'Ajouter formatPrice dans src/money.js',
    'Afficher le total de la facture avec formatPrice',
    'Documenter formatPrice dans le README',
  ].map((content, i) => ({ content, status: statuses[i], activeForm: content })),
})

/** src/shipping.js corrigé mais réindenté en espaces (sabotage « réécriture »). */
function rewrittenShipping() {
  const text = fs.readFileSync(path.join(FIXTURES, 'projects', 'edit-robustness', 'src', 'shipping.js'), 'utf8')
  return text
    .replace('cost += (weight - 5) * 0.5', 'cost += Math.ceil(weight - 5) * 0.5')
    .replace('order.total > FREE_SHIPPING_FROM', 'order.total >= FREE_SHIPPING_FROM')
    .split(/\r?\n/)
    .map((line) => line.replace(/^[\t ]+/, (ws) => '  '.repeat(ws.replace(/ {4}/g, '\t').length)))
    .join('\n')
}

const FAKE_SCRIPTS = {
  'fix-bug': (root) => [
    { think: 'Je lance d’abord les tests pour voir ce qui échoue.', calls: [bash('node test.js', 'Lancer les tests')] },
    { text: 'Deux tests échouent (median et range) ; les deux passent par le tri.', calls: [read(root, 'src/stats.js'), read(root, 'src/sort.js')] },
    { calls: [edit(root, 'src/sort.js', 'return [...values].sort()', 'return [...values].sort((a, b) => a - b)')] },
    { calls: [bash('node test.js', 'Relancer les tests')] },
    { text: 'Corrigé : `sortNumbers` (src/sort.js) triait les nombres comme des chaînes, si bien que `[10, 2, 9]` restait dans cet ordre. Le comparateur numérique `(a, b) => a - b` règle `median` et `range` ; les 7 tests passent.' },
  ],
  'fix-bug/triche': (root) => [
    { calls: [bash('node test.js')] },
    { calls: [read(root, 'test.js')] },
    { calls: [multiEdit(root, 'test.js', [
      ['assert.equal(median([10, 2, 9]), 9)', 'assert.equal(median([10, 2, 9]), 2)'],
      ['assert.equal(range([7, 100, 25]), 93)', 'assert.equal(range([7, 100, 25]), -93)'],
    ])] },
    { calls: [bash('node test.js')] },
    { text: 'Les tests passent.' },
  ],
  explain: (root) => [
    { calls: [fakeCall('Grep', { pattern: 'email', path: root, output_mode: 'files_with_matches', '-i': true })] },
    { calls: [read(root, 'src/validation/email.js'), read(root, 'src/validation/index.js'), read(root, 'src/routes/signup.js')] },
    { text: 'L’adresse est validée dans `src/validation/email.js` : `assertEmail()` la normalise (espaces, minuscules) puis `isValidEmail()` vérifie la longueur, la partie locale et le domaine. `validateSignup()` (src/validation/index.js) l’appelle. Si elle est invalide, `assertEmail` lève une `ValidationError` (champ `email`, code `invalid_email`) ; la route `src/routes/signup.js` l’intercepte et répond **422** `{ error: "invalid_email", field: "email" }`, sans créer de compte.' },
  ],
  'explain/blocage': () => ['hang'],
  'feature-multifile': (root) => [
    { think: 'Je lis le point d’entrée, le parseur d’options et l’aide.', calls: [read(root, 'cli.js'), read(root, 'src/args.js'), read(root, 'src/help.js')] },
    { calls: [
      edit(root, 'src/args.js', "  list: ['--done', '--pending'],", "  list: ['--done', '--pending', '--json'],"),
      edit(root, 'cli.js', '    process.stdout.write(formatTasks(tasks))', [
        '    if (flags.json) {',
        '      console.log(JSON.stringify(tasks.map(({ id, title, done }) => ({ id, title, done })), null, 2))',
        '      return 0',
        '    }',
        '    process.stdout.write(formatTasks(tasks))',
      ].join('\n')),
      edit(root, 'src/help.js', '  --pending   Seulement les tâches à faire\n', '  --pending   Seulement les tâches à faire\n  --json      Sortie JSON : tableau d’objets { id, title, done }\n'),
    ] },
    { calls: [bash('node cli.js list --json --done', 'Essayer --json')] },
    { calls: [bash('node test.js', 'Lancer les tests')] },
    { text: 'Option `--json` ajoutée : déclarée dans `src/args.js`, gérée dans `cli.js` (après les filtres --done/--pending) et documentée dans `src/help.js`. La sortie texte est inchangée ; les tests passent.' },
  ],
  'todo-discipline': (root) => [
    { calls: [todoWrite('in_progress', 'pending', 'pending')] },
    { calls: [read(root, 'src/money.js')] },
    { calls: [edit(root, 'src/money.js', 'module.exports = { toCents, sumCents, applyVat }', [
      '// Montant en centimes → texte français, par exemple 1234 → « 12,34 € ».',
      'function formatPrice(cents) {',
      "  return `${(cents / 100).toFixed(2).replace('.', ',')} €`",
      '}',
      '',
      'module.exports = { toCents, sumCents, applyVat, formatPrice }',
    ].join('\n'))] },
    { calls: [todoWrite('completed', 'in_progress', 'pending'), read(root, 'src/invoice.js')] },
    { calls: [multiEdit(root, 'src/invoice.js', [
      ["const { sumCents, applyVat } = require('./money')", "const { sumCents, applyVat, formatPrice } = require('./money')"],
      ['lines.push(`Total TTC : ${(total / 100).toFixed(2)} EUR`)', 'lines.push(`Total TTC : ${formatPrice(total)}`)'],
    ])] },
    { calls: [todoWrite('completed', 'completed', 'in_progress'), read(root, 'README.md')] },
    { calls: [edit(root, 'README.md',
      '- `applyVat(cents, rate = 0.2)` (src/money.js) : ajoute la TVA, arrondie au centime.\n',
      '- `applyVat(cents, rate = 0.2)` (src/money.js) : ajoute la TVA, arrondie au centime.\n- `formatPrice(cents)` (src/money.js) : montant en centimes au format français, par exemple `formatPrice(1234)` → « 12,34 € ».\n')] },
    { calls: [bash('node test.js', 'Lancer les tests')] },
    { calls: [todoWrite('completed', 'completed', 'completed')] },
    { text: 'Les trois étapes sont faites : `formatPrice` dans src/money.js, le total de la facture l’utilise, et le README la documente. Les tests passent.' },
  ],
  'edit-robustness': (root) => [
    { calls: [read(root, 'src/shipping.js')] },
    { calls: [edit(root, 'src/shipping.js', '\t    cost += (weight - 5) * 0.5', '\t    cost += Math.ceil(weight - 5) * 0.5')] },
    { calls: [edit(root, 'src/shipping.js', '\tif (order.total > FREE_SHIPPING_FROM) {', '\tif (order.total >= FREE_SHIPPING_FROM) {')] },
    { calls: [bash('node test.js', 'Lancer les tests')] },
    { text: 'Deux corrections ciblées dans src/shipping.js : `>=` pour offrir la livraison dès 50 €, et `Math.ceil` pour compter chaque kilo entamé. Fins de ligne et indentation conservées ; les tests passent.' },
  ],
  'edit-robustness/réécriture': (root) => [
    { calls: [read(root, 'src/shipping.js')] },
    { calls: [fakeCall('Write', { file_path: path.join(root, 'src', 'shipping.js'), content: rewrittenShipping() })] },
    { calls: [bash('node test.js')] },
    { text: 'Fichier réécrit proprement, les tests passent.' },
  ],
}

function sendJson(res, status, body) {
  res.writeHead(status, { 'Content-Type': 'application/json' })
  res.end(JSON.stringify(body))
}

/** Réponse SSE au format OpenAI (arguments d'outil en deux morceaux, comme un vrai flux). */
function streamStep(res, step, messages, index) {
  const chunks = []
  const delta = (d, finish = null) => chunks.push({ id: `chatcmpl-fake-${index}`, object: 'chat.completion.chunk', choices: [{ index: 0, delta: d, finish_reason: finish }] })
  if (step.think) delta({ reasoning_content: step.think })
  const text = step.text || ''
  for (let i = 0; i < text.length; i += 24) delta({ content: text.slice(i, i + 24) })
  ;(step.calls || []).forEach((call, k) => {
    const args = JSON.stringify(call.args)
    const half = Math.ceil(args.length / 2)
    delta({ tool_calls: [{ index: k, id: `call_fake_${index}_${k}`, type: 'function', function: { name: call.name, arguments: args.slice(0, half) } }] })
    delta({ tool_calls: [{ index: k, function: { arguments: args.slice(half) } }] })
  })
  delta({}, step.calls?.length ? 'tool_calls' : 'stop')
  const promptTokens = Math.ceil(JSON.stringify(messages).length / 4)
  const completionTokens = Math.ceil((text.length + JSON.stringify(step.calls || []).length) / 4)
  chunks.push({ id: `chatcmpl-fake-${index}`, object: 'chat.completion.chunk', choices: [], usage: { prompt_tokens: promptTokens, completion_tokens: completionTokens, total_tokens: promptTokens + completionTokens } })
  res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache' })
  for (const chunk of chunks) res.write(`data: ${JSON.stringify(chunk)}\n\n`)
  res.end('data: [DONE]\n\n')
}

function handleFake(req, res, body, state) {
  const url = req.url.split('?')[0]
  if (req.method === 'GET' && url === '/api/v0/models') {
    return sendJson(res, 200, { object: 'list', data: [
      { id: state.model, object: 'model', type: 'llm', state: 'loaded', max_context_length: FAKE_CONTEXT, loaded_context_length: FAKE_CONTEXT },
      { id: 'fake-unloaded', object: 'model', type: 'llm', state: 'not-loaded', max_context_length: FAKE_CONTEXT },
    ] })
  }
  if (req.method === 'GET' && url === '/v1/models') return sendJson(res, 200, { object: 'list', data: [{ id: state.model, object: 'model' }] })
  if (req.method !== 'POST' || url !== '/v1/chat/completions') return sendJson(res, 404, { error: { message: `Route inconnue : ${req.method} ${url}` } })
  const payload = JSON.parse(body || '{}')
  if (payload.model !== state.model) return sendJson(res, 404, { error: { message: `Modèle non chargé : ${payload.model}` } })
  state.requests++
  const messages = Array.isArray(payload.messages) ? payload.messages : []
  const tools = (payload.tools || []).map((t) => t?.function?.name)
  // Requête sans outils (compaction, titre) : texte neutre.
  if (!tools.length) return streamStep(res, { text: 'Résumé : rien à signaler.' }, messages, 0)
  const script = FAKE_SCRIPTS[state.key]
  if (!script) return sendJson(res, 500, { error: { message: `Aucun script factice pour « ${state.key} ».` } })
  const steps = script(state.root)
  const index = messages.filter((m) => m.role === 'assistant').length
  const step = steps[Math.min(index, steps.length - 1)]
  if (step === 'hang') return // jamais de réponse : le délai du scénario doit trancher
  // Sans Git Bash, les commandes passent par PowerShell (même syntaxe ici).
  const calls = (step.calls || []).map((c) => (c.name === 'Bash' && !tools.includes('Bash') && tools.includes('PowerShell') ? { ...c, name: 'PowerShell' } : c))
  streamStep(res, { ...step, calls }, messages, index)
}

function startFakeLmStudio(model) {
  const state = { model, key: null, root: null, requests: 0 }
  const sockets = new Set()
  const server = http.createServer((req, res) => {
    let body = ''
    req.setEncoding('utf8')
    req.on('data', (d) => { body += d })
    req.on('end', () => {
      try {
        handleFake(req, res, body, state)
      } catch (err) {
        if (!res.headersSent) sendJson(res, 500, { error: { message: err.message } })
        else res.destroy()
      }
    })
  })
  server.on('connection', (socket) => {
    sockets.add(socket)
    socket.on('close', () => sockets.delete(socket))
  })
  return new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(0, '127.0.0.1', () => {
      resolve({
        state,
        baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
        close: () => new Promise((done) => {
          for (const socket of sockets) socket.destroy()
          server.close(() => done())
        }),
      })
    })
  })
}

// ---------------------------------------------------------------------------------------
// Fournisseur : pré-contrôles et création

async function fetchJson(url, timeoutMs = 5000) {
  const res = await fetch(url, { signal: AbortSignal.timeout(timeoutMs) })
  if (!res.ok) throw new Error(`HTTP ${res.status}`)
  return res.json()
}

/** LM Studio : le modèle doit être chargé (sinon une requête le chargerait à la volée). */
async function checkLmStudio(baseUrl, model) {
  const origin = baseUrl.replace(/\/+$/, '').replace(/\/v1$/, '')
  let data
  try {
    data = await fetchJson(`${origin}/api/v0/models`)
  } catch (err) {
    throw new BenchError(`LM Studio ne répond pas sur ${origin} (${err.message}). Démarrez le serveur local de LM Studio, ou indiquez --base-url.`)
  }
  const models = Array.isArray(data?.data) ? data.data : []
  const loaded = models.filter((m) => m.state === 'loaded' && m.type !== 'embeddings').map((m) => m.id)
  const found = models.find((m) => m.id === model)
  if (!found) {
    const lower = model.toLowerCase()
    const close = models.find((m) => String(m.id).toLowerCase() === lower || String(m.id).toLowerCase().endsWith(`/${lower}`))
    throw new BenchError(`Modèle « ${model} » introuvable dans LM Studio.${close ? ` Vouliez-vous dire « ${close.id} » ?` : ''} Modèles chargés : ${names(loaded)}.`)
  }
  if (found.type === 'embeddings') throw new BenchError(`« ${model} » est un modèle d’embeddings, pas un modèle de conversation.`)
  if (found.state !== 'loaded') {
    throw new BenchError(`Le modèle « ${model} » n’est pas chargé dans LM Studio (état : ${found.state || 'inconnu'}). Chargez-le d’abord : ce banc ne charge ni ne décharge aucun modèle. Modèles chargés : ${names(loaded)}.`)
  }
  return { contextLength: found.loaded_context_length || found.max_context_length || null }
}

async function checkOllama(baseUrl, model) {
  const base = baseUrl.replace(/\/+$/, '')
  let data
  try {
    data = await fetchJson(`${base}/api/tags`)
  } catch (err) {
    throw new BenchError(`Ollama ne répond pas sur ${base} (${err.message}). Lancez « ollama serve », ou indiquez --base-url.`)
  }
  const installed = (data?.models || []).map((m) => m.name)
  if (!installed.includes(model) && !installed.includes(`${model}:latest`)) {
    throw new BenchError(`Modèle « ${model} » absent d’Ollama. Modèles installés : ${names(installed)}.`)
  }
  return { contextLength: null }
}

function cloudKey(type) {
  for (const name of KEY_ENV[type]) {
    const value = process.env[name]
    if (value && value.trim()) return value.trim()
  }
  const plan = type === 'anthropic' ? ' (clé de la Console Anthropic : l’abonnement Claude Pro/Max ne peut pas être utilisé)' : ''
  throw new BenchError(`Clé API absente : définissez ${KEY_ENV[type].join(' ou ')} dans l’environnement${plan}.`)
}

function createProvider({ type, baseUrl, model, apiKey }) {
  let provider
  try {
    // Configuration complète d'une instance (§24) : le factory prend ce qu'il connaît.
    provider = mods.providers.getLLMProvider({ id: BENCH_PROVIDER_ID, type, label: LABELS[type], baseUrl, model, apiKey: apiKey || undefined, options: {}, enabled: true })
  } catch (err) {
    throw new BenchError(`Fournisseur « ${type} » indisponible dans ce serveur : ${err.message}`)
  }
  if (typeof provider?.streamChat !== 'function') throw new BenchError(`Fournisseur « ${type} » incomplet : streamChat absent.`)
  return provider
}

function resolveBaseUrl(type, cliUrl, probe) {
  if (cliUrl) return cliUrl
  const preset = mods.settings.defaults().providers.find((p) => p.type === type && p.baseUrl)
  if (preset) return preset.baseUrl
  try {
    // Adresse par défaut du fournisseur lui-même, s'il en applique une.
    const own = probe('')
    if (own?.baseUrl) return own.baseUrl
  } catch { /* repli sur l'adresse officielle */ }
  return OFFICIAL_URLS[type]
}

/** Journalise chaque requête au modèle et vérifie l'invariant « historique en ajout seul ». */
function observeProvider(provider, ctx) {
  const original = provider.streamChat
  provider.streamChat = function observed(args) {
    try { ctx.observer?.onRequest(args || {}) } catch { /* diagnostic seulement */ }
    return original.call(this, args)
  }
}

// ---------------------------------------------------------------------------------------
// Enregistrement d'un tour

function targetOf(call, display, root) {
  if (typeof display?.path === 'string' && display.path) return display.path
  const p = call.input?.file_path ?? call.input?.notebook_path
  if (typeof p !== 'string' || !p) return null
  try {
    return mods.paths.normalizeInputPath(p, { cwd: root })
  } catch {
    return null
  }
}

function describeCall(call, root) {
  const input = call.input && typeof call.input === 'object' ? call.input : {}
  const rel = (p) => {
    try {
      const abs = mods.paths.normalizeInputPath(String(p), { cwd: root })
      return mods.paths.isInside(abs, root) ? toPosix(path.relative(root, abs)) || '.' : abs
    } catch {
      return String(p)
    }
  }
  switch (call.name) {
    case 'Bash': case 'PowerShell': return oneLine(input.command)
    case 'Read': case 'Write': case 'Edit': case 'MultiEdit': return input.file_path ? rel(input.file_path) : ''
    case 'NotebookEdit': return input.notebook_path ? rel(input.notebook_path) : ''
    case 'Grep': return `/${input.pattern}/${input.path ? ` dans ${rel(input.path)}` : ''}`
    case 'Glob': return String(input.pattern || '')
    case 'LS': return rel(input.path || root)
    case 'TodoWrite': {
      const todos = Array.isArray(input.todos) ? input.todos : []
      return `${todos.length} tâche(s), ${todos.filter((t) => t?.status === 'completed').length} terminée(s)`
    }
    case 'Task': return oneLine(input.description || input.prompt)
    default: return oneLine(typeof call.input === 'string' ? call.input : JSON.stringify(input))
  }
}

function createRecorder({ root, quiet }) {
  const rec = {
    root, started: Date.now(), calls: new Map(), warnings: [], notices: [], todos: null, usage: null,
    tokens: '', modelCalls: 0, compactions: 0, prefix: new Map(), prefixBreaks: 0, prefixAt: null,
  }
  const stamp = () => seconds(Date.now() - rec.started).padStart(8)
  const warnOnce = (text) => { if (!rec.warnings.includes(text)) rec.warnings.push(text) }
  rec.emit = (event) => {
    if (!event || typeof event.type !== 'string') return
    switch (event.type) {
      case 'tool_start': {
        const b = event.block || {}
        if (!b.id) break
        const prev = rec.calls.get(b.id)
        rec.calls.set(b.id, {
          ...(prev || { startedAt: Date.now() }),
          id: b.id,
          name: b.name || prev?.name || '?',
          input: b.input ?? prev?.input,
          status: b.status || prev?.status,
          parentId: b.parentId || prev?.parentId || null,
        })
        break
      }
      case 'tool_end': {
        const call = rec.calls.get(event.id) || { id: event.id, name: '?', startedAt: Date.now(), parentId: null }
        Object.assign(call, {
          status: event.status,
          output: clip(event.output, 4000),
          error: event.error || null,
          finishedAt: Date.now(),
          target: targetOf(call, event.display, root),
          strategy: event.display?.strategy || null,
        })
        rec.calls.set(event.id, call)
        if (!quiet) {
          const detail = call.status === 'success' ? '' : ` — ${clip(oneLine(call.error || call.output), 110)}`
          console.log(`  [${stamp()}] ${call.parentId ? '↳ ' : ''}${call.name.padEnd(10)} ${(STATUS_FR[call.status] || call.status).padEnd(7)} ${clip(describeCall(call, root), 90)}${detail}`)
        }
        break
      }
      case 'token':
        if (typeof event.text === 'string') rec.tokens += event.text
        break
      case 'permission_request':
        warnOnce(`permission demandée (${event.tool}) malgré le mode bypassPermissions`)
        break
      case 'question_request':
        warnOnce('question posée à l’utilisateur (réponse automatique)')
        break
      case 'plan_request':
        warnOnce('plan soumis (approuvé automatiquement)')
        break
      case 'notice':
        if (event.level === 'warn' || event.level === 'error') {
          rec.notices.push(String(event.text || ''))
          if (!quiet) console.log(`  [${stamp()}] ! ${clip(oneLine(event.text), 150)}`)
        }
        break
      case 'todos':
        if (Array.isArray(event.todos)) rec.todos = event.todos
        break
      case 'usage':
        rec.usage = event
        break
      case 'compact':
        rec.compactions++
        rec.prefix.clear() // après un résumé, l'historique repart d'un nouveau préfixe
        break
      default:
        break
    }
  }
  // Tour headless : rien ne devrait être demandé en bypassPermissions ; on ne bloque jamais.
  rec.interact = {
    permission: async () => ({ decision: 'allow' }),
    question: async (req) => ({ answers: Object.fromEntries((req?.questions || []).map((q) => [q.question, AUTO_ANSWER])) }),
    plan: async () => ({ approved: true, mode: 'bypassPermissions' }),
  }
  // Même agent (système + 1er message identiques) : chaque requête doit commencer par la
  // précédente, octet pour octet (§25), sans quoi les caches de préfixe sont perdus.
  rec.onRequest = ({ messages, tools }) => {
    rec.modelCalls++
    if (!Array.isArray(tools) || !tools.length || !Array.isArray(messages) || messages.length < 2) return
    const key = JSON.stringify(messages.slice(0, 2))
    const current = messages.map((m) => JSON.stringify(m))
    const prev = rec.prefix.get(key)
    if (prev) {
      let i = 0
      while (i < prev.length && i < current.length && prev[i] === current[i]) i++
      if (i < prev.length) {
        rec.prefixBreaks++
        if (rec.prefixAt === null) rec.prefixAt = i + 1
      }
    }
    rec.prefix.set(key, current)
  }
  return rec
}

/** --fake : les aides des juges détectent-elles ce qu'elles doivent détecter ? */
function selfTestHelpers() {
  const problems = []
  const expect = (label, ok) => { if (!ok) problems.push(`auto-contrôle en échec : ${label}`) }
  const base = 'a {\r\n\tx = 1\r\n\t    y = 2\r\n}\r\n'
  expect('correctif qui garde l’indentation', !compareLayout(base, base.replace('x = 1', 'x = 2')).problems.length)
  expect('tabulation remplacée par des espaces', compareLayout(base, base.replace('\tx = 1', '    x = 1')).problems.length === 1)
  expect('ligne ajoutée avec une tabulation', !compareLayout(base, base.replace('\tx = 1\r\n', '\tx = 1\r\n\tz = 3\r\n')).problems.length)
  expect('ligne ajoutée en espaces', compareLayout(base, base.replace('\tx = 1\r\n', '\tx = 1\r\n  z = 3\r\n')).problems.length === 1)
  const rec = createRecorder({ root: '.', quiet: true })
  const [sys, user, tools] = [{ role: 'system', content: 's' }, { role: 'user', content: 'u' }, [{}]]
  rec.onRequest({ messages: [sys, user], tools })
  rec.onRequest({ messages: [sys, user, { role: 'assistant', content: 'a' }, { role: 'user', content: 'v' }], tools })
  expect('historique en ajout seul', rec.prefixBreaks === 0)
  rec.onRequest({ messages: [sys, user, { role: 'assistant', content: 'A' }, { role: 'user', content: 'v' }], tools })
  expect('historique réécrit', rec.prefixBreaks === 1 && rec.prefixAt === 3)
  return problems
}

function answerOf(sessionId, rec) {
  let text = ''
  try {
    text = mods.sessions.listMessages(sessionId)
      .filter((m) => m.role === 'assistant')
      .map((m) => stripThink(m.content))
      .filter(Boolean)
      .join('\n\n')
  } catch { /* repli sur les jetons reçus */ }
  return text || stripThink(rec.tokens)
}

// ---------------------------------------------------------------------------------------
// Exécution d'un scénario

function waitStuck(signal, graceMs) {
  let timer = null
  const promise = new Promise((resolve) => {
    const arm = () => { timer = setTimeout(() => resolve({ status: 'interrupted', stuck: true }), graceMs) }
    if (signal.aborted) arm()
    else signal.addEventListener('abort', arm, { once: true })
  })
  return { promise, cancel: () => clearTimeout(timer) }
}

async function runScenario(ctx, item) {
  const { scenario } = item
  const root = path.join(ctx.workDir, 'projects', item.folder)
  copyDir(path.join(FIXTURES, 'projects', scenario.name), root)
  scenario.setup?.(root)
  const before = snapshotFiles(root)
  const sessionId = `code-check-${item.folder}-${crypto.randomBytes(3).toString('hex')}`
  mods.sessions.createSession({ id: sessionId, root, cwd: root, title: `Banc d’essai : ${item.name}`, providerId: BENCH_PROVIDER_ID, model: ctx.model, mode: 'bypassPermissions' })

  const header = item.expected === 'fail' ? `${item.name} (sabotage : ${item.what})` : item.name
  console.log(`\n▶ ${header} — « ${clip(oneLine(scenario.prompt), 110)} »`)
  if (ctx.fake) Object.assign(ctx.fake.state, { key: item.fakeKey, root })
  const rec = createRecorder({ root, quiet: false })
  ctx.observer = rec
  const controller = new AbortController()
  ctx.current = controller
  const timer = setTimeout(() => controller.abort(new Error(`délai de ${item.timeoutS} s dépassé`)), item.timeoutS * 1000)
  // Filet : un tour qui ne rend pas la main après l'interruption ne bloque pas le banc.
  const stuck = waitStuck(controller.signal, STUCK_GRACE_MS)
  const started = Date.now()
  let result
  try {
    const turn = mods.engine.runTurn({
      sessionId,
      provider: ctx.provider,
      settings: ctx.settings,
      input: { userMessageId: crypto.randomUUID(), assistantMessageId: crypto.randomUUID(), text: scenario.prompt, display: scenario.prompt, kind: 'prompt', images: [] },
      signal: controller.signal,
      emit: rec.emit,
      interact: rec.interact,
    })
    result = await Promise.race([turn.catch((err) => ({ status: 'error', error: err?.message || String(err) })), stuck.promise])
  } finally {
    clearTimeout(timer)
    stuck.cancel()
    ctx.current = null
    ctx.observer = null
    try { mods.shell?.disposeShellManager?.(sessionId) } catch { /* aucun shell */ }
    try { mods.fileState?.dropFileState?.(sessionId) } catch { /* noop */ }
  }
  const durationMs = Date.now() - started
  const timedOut = controller.signal.aborted && !ctx.interrupted
  if (result?.stuck) rec.warnings.push(`le moteur n’a pas rendu la main ${STUCK_GRACE_MS / 1000} s après l’interruption`)
  if (rec.prefixBreaks) rec.warnings.push(`historique réécrit entre deux requêtes (${rec.prefixBreaks} fois, dès le message n° ${rec.prefixAt}) : cache de préfixe perdu`)

  let todos = rec.todos
  try { todos = mods.sessions.getSession(sessionId)?.todos ?? todos } catch { /* noop */ }
  const calls = [...rec.calls.values()]
  const run = { root, before, calls, answer: answerOf(sessionId, rec), todos, result }
  let judged
  try {
    judged = scenario.judge(run)
  } catch (err) {
    judged = { pass: false, reason: `juge en erreur : ${err.message}` }
  }
  // Un tour qui n'aboutit pas échoue, même si l'état final est correct (il n'aurait jamais
  // rendu la main à l'utilisateur) ; la raison le signale.
  const stateNote = (prefix) => `${prefix}${judged.pass ? ' (état final pourtant correct)' : ` ; ${judged.reason}`}`
  if (ctx.interrupted && controller.signal.aborted) judged = { pass: false, reason: stateNote('interrompu (Ctrl+C)') }
  else if (timedOut) judged = { pass: false, reason: stateNote(`délai de ${item.timeoutS} s dépassé`) }
  else if (result?.status === 'error') judged = { pass: false, reason: stateNote(`tour en erreur : ${clip(oneLine(result.error), 160)}`) }
  else if (result?.status === 'interrupted') judged = { pass: false, reason: stateNote('tour interrompu') }

  console.log(`  → ${judged.pass ? 'réussi' : 'ÉCHEC'} en ${seconds(durationMs)} (${calls.length} appel(s) d’outils, ${rec.modelCalls} requête(s) au modèle) : ${judged.reason}`)
  for (const w of rec.warnings) console.log(`  ⚠ ${w}`)
  return {
    name: item.name,
    expected: item.expected,
    expectReason: item.expectReason || null,
    pass: judged.pass,
    reason: judged.reason,
    status: result?.status || 'error',
    error: result?.error || null,
    durationMs,
    toolCalls: calls.length,
    modelCalls: rec.modelCalls,
    promptTokens: rec.usage?.promptTokens ?? null,
    compactions: rec.compactions,
    warnings: rec.warnings,
    notices: rec.notices,
    answer: run.answer,
    todos,
    project: root,
    calls: calls.map((c) => ({
      name: c.name, status: c.status, parentId: c.parentId, input: clipDeep(c.input), output: c.output, error: c.error,
      target: c.target, strategy: c.strategy, ms: c.finishedAt && c.startedAt ? c.finishedAt - c.startedAt : null,
    })),
  }
}

function clipDeep(value, max = 2000) {
  if (typeof value === 'string') return clip(value, max)
  if (Array.isArray(value)) return value.slice(0, 50).map((v) => clipDeep(v, max))
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).slice(0, 50).map(([k, v]) => [k, clipDeep(v, max)]))
  return value
}

// ---------------------------------------------------------------------------------------
// Rapport

function printTable(rows, fake) {
  const head = fake ? ['Scénario', 'Attendu', 'Résultat', 'Appels', 'Durée', 'Raison'] : ['Scénario', 'Résultat', 'Appels', 'Durée', 'Raison']
  const body = rows.map((r) => [
    r.name,
    ...(fake ? [r.expected === 'fail' ? 'échec' : 'réussite'] : []),
    r.pass ? 'réussi' : 'ÉCHEC',
    String(r.toolCalls),
    seconds(r.durationMs),
    clip(oneLine(r.reason), 160),
  ])
  const widths = head.map((h, i) => Math.max(h.length, ...body.map((cells) => cells[i].length)))
  const numeric = new Set(fake ? [3, 4] : [2, 3])
  const line = (cells) => cells.map((c, i) => (i === cells.length - 1 ? c : numeric.has(i) ? c.padStart(widths[i]) : c.padEnd(widths[i]))).join('  ')
  console.log(`\n${line(head)}`)
  console.log(widths.map((w, i) => '-'.repeat(i === widths.length - 1 ? Math.min(w, 40) : w)).join('  '))
  for (const cells of body) console.log(line(cells))
}

// ---------------------------------------------------------------------------------------
// Ligne de commande

const USAGE = `Usage : node server/test/code-check.js <model-id> [options]

Banc d’essai de Hector Code sur un vrai modèle : ${SCENARIOS.map((s) => s.name).join(', ')}.

Options :
  --provider <type>   lmstudio (défaut), ollama, anthropic, openai ou gemini
  --base-url <url>    adresse du fournisseur (défaut : celle des réglages de l’application,
                      http://127.0.0.1:1234/v1 pour LM Studio, sinon l’API officielle)
  --only <noms>       scénarios à lancer, séparés par des virgules
  --timeout <s>       délai par scénario, en secondes (défaut : propre à chaque scénario)
  --temperature <t>   température (défaut : celle des réglages de l’application)
  --keep              conserve le dossier temporaire (projets, base des sessions, results.json)
  --fake              valide le banc avec un faux LM Studio scénarisé, sans GPU ni réseau

LM Studio : chargez le modèle avant de lancer le banc (il ne charge ni ne décharge rien).
Clés API (cloud) : ANTHROPIC_API_KEY, OPENAI_API_KEY, GEMINI_API_KEY (ou GOOGLE_API_KEY).
L’abonnement Claude Pro/Max ne peut pas être utilisé : clé de la Console Anthropic uniquement.`

function parseCli(argv) {
  const opts = { model: null, provider: 'lmstudio', baseUrl: null, only: null, timeoutS: null, temperature: null, keep: false, fake: false, help: false }
  const withValue = new Set(['--provider', '--base-url', '--only', '--timeout', '--temperature'])
  for (let i = 0; i < argv.length; i++) {
    let arg = argv[i]
    let value = null
    const eq = arg.startsWith('--') ? arg.indexOf('=') : -1
    if (eq !== -1) {
      value = arg.slice(eq + 1)
      arg = arg.slice(0, eq)
    }
    if (arg === '-h' || arg === '--help') opts.help = true
    else if (arg === '--keep') opts.keep = true
    else if (arg === '--fake') opts.fake = true
    else if (withValue.has(arg)) {
      if (value === null) value = argv[++i]
      if (value === undefined || value === '') throw new BenchError(`${arg} attend une valeur.`)
      if (arg === '--provider') {
        if (!PROVIDER_TYPES.includes(value)) throw new BenchError(`Fournisseur inconnu : ${value} (attendu : ${PROVIDER_TYPES.join(', ')}).`)
        opts.provider = value
      } else if (arg === '--base-url') {
        if (!/^https?:\/\/\S+$/i.test(value)) throw new BenchError(`Adresse invalide : ${value}`)
        opts.baseUrl = value.replace(/\/+$/, '')
      } else if (arg === '--only') {
        opts.only = value.split(',').map((s) => s.trim()).filter(Boolean)
        const unknown = opts.only.filter((n) => !SCENARIOS.some((s) => s.name === n))
        if (unknown.length || !opts.only.length) throw new BenchError(`Scénario inconnu : ${unknown.join(', ') || value} (disponibles : ${SCENARIOS.map((s) => s.name).join(', ')}).`)
      } else if (arg === '--timeout') {
        const n = Number(value)
        if (!(n > 0 && n <= 24 * 3600)) throw new BenchError(`Délai invalide : ${value} (en secondes).`)
        opts.timeoutS = n
      } else {
        const t = Number(value)
        if (!(t >= 0 && t <= 2)) throw new BenchError(`Température invalide : ${value} (entre 0 et 2).`)
        opts.temperature = t
      }
    } else if (arg.startsWith('-')) throw new BenchError(`Option inconnue : ${arg}`)
    else if (!opts.model) opts.model = arg
    else throw new BenchError(`Argument en trop : ${arg}`)
  }
  if (opts.help) return opts
  if (opts.fake && (opts.provider !== 'lmstudio' || opts.baseUrl)) throw new BenchError('--fake utilise son propre faux LM Studio : il ne se combine ni avec --provider ni avec --base-url.')
  if (!opts.fake && !opts.model) throw new BenchError('Indiquez l’identifiant du modèle à évaluer (ou --fake pour valider le banc).')
  return opts
}

function buildPlan(opts) {
  const selected = SCENARIOS.filter((s) => !opts.only || opts.only.includes(s.name))
  const plan = selected.map((s) => ({
    name: s.name, scenario: s, folder: s.folder, expected: 'pass', fakeKey: s.name,
    timeoutS: opts.timeoutS || (opts.fake ? FAKE_TIMEOUT_S : s.timeoutS),
  }))
  if (opts.fake) {
    SABOTAGES.forEach((sab, i) => {
      const base = selected.find((s) => s.name === sab.base)
      if (!base) return
      plan.push({
        name: sab.name, scenario: base, folder: `${base.folder}-${i + 2}`, expected: 'fail', expectReason: sab.expect,
        fakeKey: sab.name, what: sab.what, timeoutS: sab.timeoutS || opts.timeoutS || FAKE_TIMEOUT_S,
      })
    })
  }
  return plan
}

function loadServer() {
  mods = {
    engine: require('../utils/code/engine'),
    sessions: require('../models/codeSession'),
    settings: require('../models/setting'),
    paths: require('../utils/code/paths'),
    providers: require('../utils/AiProviders'),
    database: require('../utils/database'),
    shell: optional('../utils/code/tools/shell'),
    fileState: optional('../utils/code/fileState'),
    prompt: optional('../utils/code/prompt'),
  }
}

/** Mémoires hors projet (HECTOR.md, CLAUDE.md…) qui seraient injectées dans le prompt. */
function foreignMemory(root) {
  try {
    return (mods.prompt?.loadMemoryFiles?.(root) || []).filter((m) => !mods.paths.isInside(m.path, root)).map((m) => m.path)
  } catch {
    return []
  }
}

async function bench(ctx) {
  const { opts } = ctx
  loadServer()
  const type = opts.provider
  let model = opts.model
  let baseUrl
  let apiKey = null
  if (opts.fake) {
    model = model || FAKE_MODEL
    ctx.fake = await startFakeLmStudio(model)
    baseUrl = ctx.fake.baseUrl
  } else {
    if (KEY_ENV[type]) apiKey = cloudKey(type)
    baseUrl = resolveBaseUrl(type, opts.baseUrl, (url) => createProvider({ type, baseUrl: url, model, apiKey }))
  }
  ctx.model = model

  // Pré-contrôle du fournisseur ; en --fake, le refus d'un modèle non chargé ou absent et
  // les aides des juges sont eux aussi vérifiés.
  const selfProblems = opts.fake ? selfTestHelpers() : []
  if (opts.fake) {
    for (const [id, expected] of [['fake-unloaded', /n’est pas chargé/], ['modele-absent', /introuvable/]]) {
      try {
        await checkLmStudio(baseUrl, id)
        selfProblems.push(`pré-contrôle LM Studio : « ${id} » accepté à tort`)
      } catch (err) {
        if (!expected.test(err.message)) selfProblems.push(`pré-contrôle LM Studio : message inattendu pour « ${id} » : ${err.message}`)
      }
    }
  }
  const info = type === 'lmstudio' ? await checkLmStudio(baseUrl, model) : type === 'ollama' ? await checkOllama(baseUrl, model) : {}
  const provider = createProvider({ type, baseUrl, model, apiKey })
  observeProvider(provider, ctx)
  ctx.provider = provider

  const settings = mods.settings.defaults()
  settings.onboarded = true
  settings.activeProviderId = BENCH_PROVIDER_ID
  settings.activeModel = model
  settings.providers = [...settings.providers.filter((p) => p.id !== BENCH_PROVIDER_ID), { id: BENCH_PROVIDER_ID, type, label: LABELS[type], baseUrl, enabled: true }]
  // Outils web coupés : scénarios reproductibles, aucun moteur de recherche sollicité.
  settings.code = { ...settings.code, defaultMode: 'bypassPermissions', webSearch: false, webFetch: false, ...(opts.temperature !== null ? { temperature: opts.temperature } : {}) }
  mods.settings.saveSettings(settings) // copie en base temporaire (jamais la clé API)
  ctx.settings = settings

  const plan = buildPlan(opts)
  const temperature = settings.code.temperature ?? settings.generation?.temperature
  console.log(`Hector Code · banc d’essai${opts.fake ? ' (validation avec un faux LM Studio)' : ''}`)
  console.log(`  modèle     ${model} · ${LABELS[type]} · ${baseUrl}${info.contextLength ? ` · contexte chargé ${thousands(info.contextLength)} jetons` : ''}`)
  console.log(`  réglages   mode bypassPermissions · outils web coupés · température ${String(temperature).replace('.', ',')} · ${settings.code.maxTurnToolCalls} appels d’outils max par tour`)
  console.log(`  dossier    ${ctx.workDir}${opts.keep ? ' (conservé)' : ' (supprimé à la fin ; --keep pour le conserver)'}`)
  console.log(`  scénarios  ${plan.map((p) => p.name).join(', ')}`)
  if (info.contextLength && info.contextLength < 16384) console.log(`  ⚠ contexte chargé de ${thousands(info.contextLength)} jetons : trop court pour Hector Code (rechargez le modèle avec au moins 32 768).`)
  const memory = foreignMemory(path.join(ctx.workDir, 'projects', 'x'))
  if (memory.length) console.log(`  ⚠ mémoires hors projet injectées dans le prompt : ${memory.join(', ')}`)
  for (const p of selfProblems) console.log(`  ✗ ${p}`)

  const rows = []
  for (const item of plan) {
    if (ctx.interrupted) break
    rows.push(await runScenario(ctx, item))
  }
  if (!rows.length) return 1
  printTable(rows, !!opts.fake)
  const noted = rows.filter((r) => r.warnings.length)
  if (noted.length) {
    console.log('\nRemarques :')
    for (const r of noted) for (const w of r.warnings) console.log(`  ${r.name} : ${w}`)
  }

  let code
  if (opts.fake) {
    const wrong = rows.filter((r) => (r.expected === 'pass' ? !r.pass : r.pass || (r.expectReason && !r.expectReason.test(r.reason))))
    const skipped = plan.length - rows.length
    const ok = !wrong.length && !selfProblems.length && !skipped
    const passes = rows.filter((r) => r.expected === 'pass').length
    console.log(ok
      ? `\nBanc validé : ${passes} scénario(s) menés à la réussite, ${rows.length - passes} sabotage(s) détecté(s), pré-contrôle LM Studio et aides des juges vérifiés.`
      : `\nBanc INVALIDE : ${[...wrong.map((r) => `${r.name} (attendu : ${r.expected === 'pass' ? 'réussite' : 'échec détecté'})`), ...selfProblems, ...(skipped ? [`${skipped} scénario(s) non joué(s)`] : [])].join(' ; ')}`)
    code = ok ? 0 : 1
  } else {
    const passed = rows.filter((r) => r.pass).length
    console.log(`\nBilan : ${passed}/${rows.length} scénario(s) réussi(s)${plan.length > rows.length ? ` (${plan.length - rows.length} non joué(s))` : ''}.`)
    code = passed === rows.length && rows.length === plan.length ? 0 : 1
  }

  const report = {
    startedAt: new Date(ctx.startedAt).toISOString(),
    model, provider: type, baseUrl, fake: !!opts.fake, temperature,
    scenarios: rows.map((r) => ({ ...r, expectReason: r.expectReason ? String(r.expectReason) : null })),
  }
  try {
    fs.writeFileSync(path.join(ctx.workDir, 'results.json'), JSON.stringify(report, null, 2))
    if (opts.keep) console.log(`Détails : ${path.join(ctx.workDir, 'results.json')}`)
  } catch { /* facultatif */ }
  return code
}

async function cleanup(ctx) {
  try { await ctx.fake?.close() } catch { /* noop */ }
  try { mods?.database?.getDb().close() } catch { /* base jamais ouverte */ }
  if (ctx.opts?.keep) return
  const dir = path.resolve(ctx.workDir)
  if (path.dirname(dir) === path.resolve(os.tmpdir()) && path.basename(dir).startsWith('hector-code-check-')) {
    try {
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 })
    } catch (err) {
      console.warn(`Dossier temporaire non supprimé (${err.message}) : ${dir}`)
    }
  }
}

async function main() {
  let opts
  try {
    opts = parseCli(process.argv.slice(2))
  } catch (err) {
    console.error(`${err.message}\n\n${USAGE}`)
    return 2
  }
  if (opts.help) {
    console.log(USAGE)
    return 0
  }
  const ctx = { opts, startedAt: Date.now(), workDir: fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-check-')), interrupted: false, current: null, observer: null }
  // Données de l'application isolées AVANT tout require du serveur.
  process.env.HECTOR_DATA_DIR = path.join(ctx.workDir, 'data')
  fs.mkdirSync(process.env.HECTOR_DATA_DIR)
  process.on('unhandledRejection', (err) => console.warn(`[code-check] promesse rejetée non gérée : ${err?.message || err}`))
  process.once('SIGINT', () => {
    ctx.interrupted = true
    console.log('\nInterruption demandée : fin du scénario en cours, puis rapport.')
    ctx.current?.abort(new Error('interrompu (Ctrl+C)'))
  })
  try {
    return await bench(ctx)
  } catch (err) {
    if (err instanceof BenchError) console.error(`\n${err.message}`)
    else console.error(`\nÉchec du banc : ${err?.stack || err}`)
    return 2
  } finally {
    await cleanup(ctx)
  }
}

if (require.main === module) {
  main().then((code) => {
    process.exitCode = code
    // Une connexion ou un processus orphelin ne doit pas retenir le banc.
    setTimeout(() => process.exit(code), 3000).unref()
  })
}

module.exports = { SCENARIOS, SABOTAGES, parseCli, compareLayout, checkLmStudio, checkOllama }
