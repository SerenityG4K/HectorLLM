'use strict'

// Tests de l'interface en ligne de commande : node test.js
const assert = require('node:assert/strict')
const { spawnSync } = require('node:child_process')
const path = require('node:path')

function cli(...args) {
  const r = spawnSync(process.execPath, [path.join(__dirname, 'cli.js'), ...args], { encoding: 'utf8' })
  return { code: r.status, out: r.stdout, err: r.stderr }
}

let failed = 0
function check(name, fn) {
  try {
    fn()
    console.log(`ok     ${name}`)
  } catch (err) {
    failed++
    console.log(`ÉCHEC  ${name} : ${err.message.replace(/\s*\n+\s*/g, ' ').trim()}`)
  }
}

check('list affiche toutes les tâches', () => {
  const r = cli('list')
  assert.equal(r.code, 0)
  assert.equal(r.out, '[x] #1 Acheter du pain\n[ ] #2 Réparer le vélo\n[ ] #3 Écrire à la mairie\n[x] #4 Payer la facture d’électricité\n\n4 tâche(s)\n')
})
check('list --done', () => {
  const r = cli('list', '--done')
  assert.equal(r.code, 0)
  assert.equal(r.out, '[x] #1 Acheter du pain\n[x] #4 Payer la facture d’électricité\n\n2 tâche(s)\n')
})
check('list --pending', () => {
  const r = cli('list', '--pending')
  assert.equal(r.code, 0)
  assert.equal(r.out, '[ ] #2 Réparer le vélo\n[ ] #3 Écrire à la mairie\n\n2 tâche(s)\n')
})
check('une option inconnue est refusée', () => {
  const r = cli('list', '--xml')
  assert.equal(r.code, 2)
  assert.match(r.err, /Option inconnue/)
})
check('--help', () => {
  const r = cli('--help')
  assert.equal(r.code, 0)
  assert.match(r.out, /--pending/)
})

if (failed) {
  console.log(`\n${failed} test(s) en échec.`)
  process.exit(1)
}
console.log('\nTous les tests passent.')
