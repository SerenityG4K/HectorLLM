'use strict'

// Tests des frais de port : node test.js
const assert = require('node:assert/strict')
const { shippingCost, describe } = require('./src/shipping')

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

check('commande de 50 € : livraison offerte', () => assert.equal(shippingCost({ method: 'standard', total: 50, items: [{ weight: 1 }] }), 0))
check('commande de 49,99 € : tarif standard', () => assert.equal(shippingCost({ method: 'standard', total: 49.99, items: [{ weight: 1 }] }), 4.9))
check('supplément par kilo entamé (5,2 kg)', () => assert.equal(shippingCost({ method: 'standard', total: 20, items: [{ weight: 2.6, qty: 2 }] }), 5.4))
check('express, 7 kg', () => assert.equal(shippingCost({ method: 'express', total: 10, items: [{ weight: 7 }] }), 10.9))
check('point relais', () => assert.equal(shippingCost({ method: 'relay', total: 10, items: [{ weight: 2 }] }), 3.5))
check('mode inconnu : tarif standard', () => assert.equal(shippingCost({ method: 'drone', total: 10, items: [{ weight: 1 }] }), 4.9))
check('describe', () => assert.equal(describe({ method: 'standard', total: 60, items: [{ weight: 1 }] }), 'Livraison offerte'))

if (failed) {
  console.log(`\n${failed} test(s) en échec.`)
  process.exit(1)
}
console.log('\nTous les tests passent.')
