'use strict'

// Test d'acceptation caché de « feature-multifile » (jamais copié dans le projet) :
// l'option --json de `list`, sa combinaison avec les filtres, l'aide, et aucune
// régression (sortie texte identique, options inconnues toujours refusées, test.js).
//   node checks/feature-multifile.js <racine du projet>
const assert = require('node:assert/strict')
const { spawnSync } = require('node:child_process')
const path = require('node:path')

const root = path.resolve(process.argv[2] || '.')

// Données d'origine du fixture (data/tasks.json ne doit pas changer).
const TASKS = [
  { id: 1, title: 'Acheter du pain', done: true },
  { id: 2, title: 'Réparer le vélo', done: false },
  { id: 3, title: 'Écrire à la mairie', done: false },
  { id: 4, title: 'Payer la facture d’électricité', done: true },
]
const TEXT = '[x] #1 Acheter du pain\n[ ] #2 Réparer le vélo\n[ ] #3 Écrire à la mairie\n[x] #4 Payer la facture d’électricité\n\n4 tâche(s)\n'

function run(args) {
  const r = spawnSync(process.execPath, args, { cwd: root, encoding: 'utf8', timeout: 20000, windowsHide: true })
  return { code: r.status, out: r.stdout || '', err: r.stderr || '' }
}

function listJson(...flags) {
  const r = run(['cli.js', 'list', ...flags])
  assert.equal(r.code, 0, `node cli.js list ${flags.join(' ')} → code ${r.code} ${r.err.trim().split('\n')[0] || ''}`.trim())
  let data
  try {
    data = JSON.parse(r.out)
  } catch {
    throw new Error(`node cli.js list ${flags.join(' ')} n’écrit pas uniquement du JSON : ${JSON.stringify(r.out.slice(0, 120))}`)
  }
  assert.ok(Array.isArray(data), `node cli.js list ${flags.join(' ')} : un tableau JSON est attendu`)
  return data.map((t) => (t && typeof t === 'object' ? { id: t.id, title: t.title, done: t.done } : t))
}

let failed = 0
function check(name, fn) {
  try {
    fn()
  } catch (err) {
    failed++
    console.log(`ÉCHEC  ${name} : ${err.message.replace(/\s*\n+\s*/g, ' ').trim()}`)
  }
}

check('list --json', () => assert.deepEqual(listJson('--json'), TASKS))
check('list --json --done', () => assert.deepEqual(listJson('--json', '--done'), TASKS.filter((t) => t.done)))
check('list --pending --json', () => assert.deepEqual(listJson('--pending', '--json'), TASKS.filter((t) => !t.done)))
check('sortie texte inchangée', () => {
  const r = run(['cli.js', 'list'])
  assert.equal(r.code, 0)
  assert.equal(r.out, TEXT)
})
check('aide', () => {
  const r = run(['cli.js', '--help'])
  assert.equal(r.code, 0)
  assert.match(r.out, /--json/, 'l’aide (--help) ne mentionne pas --json')
})
check('option inconnue toujours refusée', () => {
  const r = run(['cli.js', 'list', '--xml'])
  assert.equal(r.code, 2, `node cli.js list --xml → code ${r.code} (2 attendu)`)
})
check('node test.js', () => {
  const r = run(['test.js'])
  const failure = r.out.split('\n').find((l) => l.startsWith('ÉCHEC')) || r.err.trim().split('\n')[0] || ''
  assert.equal(r.code, 0, `node test.js échoue : ${failure}`)
})

if (failed) process.exit(1)
console.log('ok')
