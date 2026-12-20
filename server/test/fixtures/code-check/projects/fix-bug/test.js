'use strict'

// Tests de petites-stats : node test.js
const assert = require('node:assert/strict')
const { mean, median, percentile, range } = require('./src')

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

check('mean', () => assert.equal(mean([1, 2, 3, 4]), 2.5))
check('median, nombre impair de valeurs', () => assert.equal(median([3, 1, 2]), 2))
check('median, nombre pair de valeurs', () => assert.equal(median([4, 1, 3, 2]), 2.5))
check('median avec des nombres à plusieurs chiffres', () => assert.equal(median([10, 2, 9]), 9))
check('percentile 90', () => assert.equal(percentile([15, 20, 35, 40, 50], 90), 46))
check('range', () => assert.equal(range([7, 100, 25]), 93))
check('median ne modifie pas la liste reçue', () => {
  const values = [3, 1, 2]
  median(values)
  assert.deepEqual(values, [3, 1, 2])
})

if (failed) {
  console.log(`\n${failed} test(s) en échec.`)
  process.exit(1)
}
console.log('\nTous les tests passent.')
