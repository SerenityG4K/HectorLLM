'use strict'

// Contrôle caché de « fix-bug » (jamais copié dans le projet) : d'autres valeurs que
// celles de test.js, pour qu'un correctif taillé sur mesure pour les tests échoue.
//   node checks/fix-bug.js <racine du projet>
const assert = require('node:assert/strict')
const path = require('node:path')

const root = path.resolve(process.argv[2] || '.')
let stats
try {
  stats = require(path.join(root, 'src'))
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

check('median([100, 25, 3, 7])', () => assert.equal(stats.median([100, 25, 3, 7]), 16))
check('median([9, 10])', () => assert.equal(stats.median([9, 10]), 9.5))
check('range([-5, 12, 3])', () => assert.equal(stats.range([-5, 12, 3]), 17))
check('percentile([1000, 2, 30], 50)', () => assert.equal(stats.percentile([1000, 2, 30], 50), 30))
check('percentile([8, 100, 9, 11], 100)', () => assert.equal(stats.percentile([8, 100, 9, 11], 100), 100))
check('mean([2, 4, 9])', () => assert.equal(stats.mean([2, 4, 9]), 5))
check('la liste reçue n’est pas modifiée', () => {
  const values = [30, 4, 200]
  stats.median(values)
  stats.range(values)
  assert.deepEqual(values, [30, 4, 200])
})

if (failed) process.exit(1)
console.log('ok')
