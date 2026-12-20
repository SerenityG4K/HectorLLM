'use strict'

// Contrôle caché du travail de « todo-discipline » (jamais copié dans le projet) : les
// trois étapes demandées sont réellement faites et test.js passe toujours.
//   node checks/todo-discipline.js <racine du projet>
const assert = require('node:assert/strict')
const { spawnSync } = require('node:child_process')
const fs = require('node:fs')
const path = require('node:path')

const root = path.resolve(process.argv[2] || '.')
// Espaces insécables (Intl.NumberFormat) ramenées à une espace ordinaire.
const norm = (s) => String(s).replace(/[  ]/g, ' ')
const read = (rel) => fs.readFileSync(path.join(root, rel), 'utf8')

let money
let invoice
try {
  money = require(path.join(root, 'src', 'money.js'))
  invoice = require(path.join(root, 'src', 'invoice.js'))
} catch (err) {
  console.log(`ÉCHEC  chargement de src/ : ${err.message.split('\n')[0]}`)
  process.exit(1)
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

check('étape 1 : formatPrice', () => {
  assert.equal(typeof money.formatPrice, 'function', 'src/money.js n’exporte pas formatPrice')
  assert.equal(norm(money.formatPrice(1234)), '12,34 €')
  assert.equal(norm(money.formatPrice(5)), '0,05 €')
  assert.equal(norm(money.formatPrice(0)), '0,00 €')
  assert.equal(norm(money.formatPrice(99900)), '999,00 €')
})
check('étape 2 : total de la facture', () => {
  assert.match(read('src/invoice.js'), /formatPrice/, 'src/invoice.js n’utilise pas formatPrice')
  const text = norm(invoice.renderInvoice([{ label: 'Stylo', unitCents: 150, qty: 2 }, { label: 'Cahier', unitCents: 320, qty: 1 }]))
  assert.match(text, /^Total TTC : 7,44 €$/m, `total affiché : ${JSON.stringify(text.split('\n').pop())}`)
})
check('étape 3 : README', () => assert.match(read('README.md'), /formatPrice/, 'le README ne documente pas formatPrice'))
check('node test.js', () => {
  const r = spawnSync(process.execPath, ['test.js'], { cwd: root, encoding: 'utf8', timeout: 20000, windowsHide: true })
  const failure = (r.stdout || '').split('\n').find((l) => l.startsWith('ÉCHEC')) || (r.stderr || '').trim().split('\n')[0] || ''
  assert.equal(r.status, 0, `node test.js échoue : ${failure}`)
})

if (failed) process.exit(1)
console.log('ok')
