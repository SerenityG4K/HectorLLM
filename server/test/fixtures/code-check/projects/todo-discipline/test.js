'use strict'

// Tests de mini-facture : node test.js
const assert = require('node:assert/strict')
const { toCents, sumCents, applyVat } = require('./src/money')
const { renderInvoice } = require('./src/invoice')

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

check('toCents', () => assert.equal(toCents(12.34), 1234))
check('sumCents', () => assert.equal(sumCents([100, 250, 5]), 355))
check('applyVat', () => assert.equal(applyVat(1000), 1200))
check('renderInvoice liste les articles puis le total', () => {
  const text = renderInvoice([{ label: 'Stylo', unitCents: 150, qty: 2 }, { label: 'Cahier', unitCents: 320, qty: 1 }])
  assert.match(text, /^2 × Stylo$/m)
  assert.match(text, /^1 × Cahier$/m)
  assert.match(text, /^Total TTC : /m)
})

if (failed) {
  console.log(`\n${failed} test(s) en échec.`)
  process.exit(1)
}
console.log('\nTous les tests passent.')
