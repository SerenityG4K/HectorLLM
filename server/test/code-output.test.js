'use strict'

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-output-'))
process.env.HECTOR_DATA_DIR = testDir
const { truncateForModel, outputRoot, cleanupOldOutputs } = require('../utils/code/output')

after(() => fs.rmSync(testDir, { recursive: true, force: true }))

test('une sortie courte reste intacte', () => {
  assert.deepEqual(truncateForModel('a\nb'), { text: 'a\nb', truncated: false })
})

test('une sortie longue est sauvegardée en entier avec un aperçu et l’étape suivante', () => {
  const text = Array.from({ length: 5000 }, (_, i) => `ligne ${i + 1}`).join('\n')
  const r = truncateForModel(text, { sessionId: 's1', id: 'call_1' })
  assert.equal(r.truncated, true)
  assert.ok(r.file.startsWith(outputRoot()))
  assert.equal(fs.readFileSync(r.file, 'utf8'), text)
  assert.match(r.text, /^ligne 1\n/)
  assert.match(r.text, /more lines omitted/)
  assert.ok(r.text.includes(r.file))
  assert.match(r.text, /Grep on that file/)
  assert.ok(!r.text.includes('ligne 5000\n'))
})

test('mode both : le début et la fin (là où sont les erreurs) sont conservés', () => {
  const text = Array.from({ length: 4000 }, (_, i) => `l${i + 1}`).join('\n') + '\nERREUR FINALE'
  const r = truncateForModel(text, { sessionId: 's1', id: 'bash', direction: 'both' })
  assert.match(r.text, /^l1\n/)
  assert.match(r.text, /ERREUR FINALE/)
  assert.match(r.text, /lines omitted/)
})

test('limite en octets avec une ligne géante, et nettoyage des vieux fichiers', () => {
  const r = truncateForModel('x'.repeat(200000), { sessionId: 's2', id: 'grep' })
  assert.equal(r.truncated, true)
  assert.ok(Buffer.byteLength(r.text) < 60000)
  const old = Date.now() + 8 * 24 * 3600 * 1000
  assert.ok(cleanupOldOutputs(old) >= 1)
  assert.equal(fs.existsSync(r.file), false)
})
