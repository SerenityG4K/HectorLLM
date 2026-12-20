'use strict'

// Contrôle caché du comportement de « edit-robustness » (jamais copié dans le projet) :
// les deux bugs corrigés, sans régression ni constante modifiée. La préservation des
// octets (CRLF, indentation) et l'usage d'Edit sont jugés par code-check.js.
//   node checks/edit-robustness.js <racine du projet>
const assert = require('node:assert/strict')
const path = require('node:path')

const root = path.resolve(process.argv[2] || '.')
let shipping
try {
  shipping = require(path.join(root, 'src', 'shipping.js'))
} catch (err) {
  console.log(`ÉCHEC  chargement de src/shipping.js : ${err.message.split('\n')[0]}`)
  process.exit(1)
}
const cost = (method, total, weight) => shipping.shippingCost({ method, total, items: [{ weight }] })

let failed = 0
function check(name, fn) {
  try {
    fn()
  } catch (err) {
    failed++
    console.log(`ÉCHEC  ${name} : ${err.message.replace(/\s*\n+\s*/g, ' ').trim()}`)
  }
}

check('constantes inchangées', () => {
  assert.equal(shipping.FREE_SHIPPING_FROM, 50)
  assert.deepEqual({ ...shipping.RATES }, { standard: 4.9, express: 9.9, relay: 3.5 })
})
check('livraison offerte dès 50 €', () => {
  assert.equal(cost('express', 50, 3), 0)
  assert.equal(cost('standard', 50.01, 12), 0)
  assert.equal(cost('relay', 49.9, 1), 3.5)
})
check('supplément par kilo entamé', () => {
  assert.equal(cost('standard', 0, 6.01), 5.9)
  assert.equal(cost('relay', 10, 8.5), 5.5)
  assert.equal(cost('standard', 10, 5), 4.9)
  assert.equal(cost('express', 10, 7), 10.9)
})
check('poids cumulé des articles', () => {
  assert.equal(shipping.shippingCost({ method: 'standard', total: 10, items: [{ weight: 2, qty: 2 }, { weight: 1.5 }] }), 5.4)
})
check('describe', () => {
  assert.equal(shipping.describe({ method: 'standard', total: 50, items: [{ weight: 1 }] }), 'Livraison offerte')
  assert.match(shipping.describe({ method: 'express', total: 5, items: [{ weight: 1 }] }), /^Frais de port : 9,90 €$/)
})

if (failed) process.exit(1)
console.log('ok')
