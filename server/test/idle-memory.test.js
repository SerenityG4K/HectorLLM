'use strict'

// Mémoire rendue au repos (utils/idleMemory.js), dans un Node lancé comme par l'application.

const { test } = require('node:test')
const assert = require('node:assert/strict')
const { execFileSync } = require('node:child_process')
const path = require('node:path')

const run = (flags, code) => JSON.parse(execFileSync(process.execPath, [...flags, '-e', code], { cwd: path.join(__dirname, '..'), encoding: 'utf8' }))

const GARBAGE = `
  const idle = require('./utils/idleMemory')
  const used = () => process.memoryUsage().heapUsed / 1048576
  let junk = Array.from({ length: 400000 }, (_, i) => ({ i, text: 'x' + i }))
  const full = used(); junk = null
`

test('au repos, la mémoire inutile est ramassée', () => {
  const m = run(['--max-semi-space-size=4', '--expose-gc'], `${GARBAGE}; idle.settle(); console.log(JSON.stringify({ full, after: used() }))`)
  assert.ok(m.full - m.after > 15, `${m.full} → ${m.after} Mo`)
})

test('pendant une réponse du Chat, rien n’est ramassé', () => {
  const m = run(['--max-semi-space-size=4', '--expose-gc'], `${GARBAGE}
    require('./utils/runtimeState').beginChat(); idle.active(); idle.settle()
    console.log(JSON.stringify({ full, after: used() })); process.exit()`)
  assert.ok(m.full - m.after < 5, `${m.full} → ${m.after} Mo`)
})

test('sans --expose-gc, rien ne se passe', () => {
  assert.deepEqual(run([], "require('./utils/idleMemory').active(); console.log(JSON.stringify({ ok: true }))"), { ok: true })
})
