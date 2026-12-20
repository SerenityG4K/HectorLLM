'use strict'

// Instructions personnalisées multiples : validation, normalisation, portées (chat / code),
// section du prompt système, et prompt figé des sessions d'Hector Code reconstruit au changement.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-custom-instr-'))
process.env.HECTOR_DATA_DIR = dataDir

const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const { createApp } = require('../app')
const ci = require('../utils/customInstructions')
const prompt = require('../utils/code/prompt')
const sessions = require('../models/codeSession')

after(() => {
  getDb().close()
  const resolved = path.resolve(dataDir)
  assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
  fs.rmSync(resolved, { recursive: true, force: true })
})

test('validation : forme, limites, portée, doublons', () => {
  assert.throws(() => ci.validate('x'), /liste est attendue/)
  assert.throws(() => ci.validate([{ title: 'a' }]), /texte manquant/)
  assert.throws(() => ci.validate([{ text: 'a', scope: 'tout' }]), /portée inconnue/)
  assert.throws(() => ci.validate([{ text: 'a', enabled: 'oui' }]), /booléen/)
  assert.throws(() => ci.validate([{ id: 'x', text: 'a' }, { id: 'x', text: 'b' }]), /en double/)
  assert.throws(() => ci.validate([{ text: 'a'.repeat(ci.MAX_TEXT + 1) }]), /trop long/)
  assert.throws(() => ci.validate(Array.from({ length: ci.MAX_ITEMS + 1 }, () => ({ text: 'a' }))), /au maximum/)
  ci.validate([{ text: 'Réponds en français.' }, { id: 'style', title: 'Style', text: 'Code sobre.', enabled: false, scope: 'code' }])
})

test('normalisation, filtrage par usage et section de prompt', () => {
  const list = ci.normalize([
    { title: ' Langue ', text: 'Réponds toujours en français.' },
    { id: 'code1', title: 'Tests', text: 'Écris un test pour chaque correction.', scope: 'code' },
    { id: 'chat1', text: 'Sois bref.', scope: 'chat' },
    { id: 'off', text: 'Jamais appliquée.', enabled: false },
    { id: 'vide', text: '   ' },
  ])
  assert.equal(list.length, 5)
  assert.ok(list[0].id && list[0].enabled === true && list[0].scope === 'all' && list[0].title === 'Langue')
  const s = { customInstructions: list }
  assert.deepEqual(ci.activeFor(s, 'code').map((i) => i.text), ['Réponds toujours en français.', 'Écris un test pour chaque correction.'])
  assert.deepEqual(ci.activeFor(s, 'chat').map((i) => i.text), ['Réponds toujours en français.', 'Sois bref.'])
  const section = ci.promptSection(s, 'code')
  assert.match(section, /^# Custom instructions\n/)
  assert.match(section, /## Langue\nRéponds toujours en français\.\n\n## Tests\nÉcris un test/)
  assert.doesNotMatch(section, /Jamais appliquée|Sois bref/)
  assert.equal(ci.promptSection({ customInstructions: [] }, 'chat'), '')
  assert.equal(ci.promptSection({}, 'code'), '')
})

test('prompt système d’Hector Code et des sous-agents', async () => {
  const s = { customInstructions: [{ id: 'a', title: 'Commits', text: 'Messages de commit en français.', scope: 'code' }, { id: 'b', text: 'Chat seulement.', scope: 'chat' }] }
  const root = fs.mkdtempSync(path.join(dataDir, 'proj-'))
  const main = await prompt.buildSystemPrompt({ root, settings: s, model: 'm', git: { isRepo: false }, memoryFiles: [] })
  assert.match(main, /# Custom instructions[\s\S]*## Commits\nMessages de commit en français\./)
  assert.doesNotMatch(main, /Chat seulement/)
  // Avant les rappels finaux (fin du prompt stable).
  assert.ok(main.indexOf('# Custom instructions') > main.indexOf('# Environment') || main.includes('<env>'))
  const agent = prompt.buildAgentSystemPrompt({ systemPrompt: 'You are a helper.', tools: [] }, { root, settings: s, memoryFiles: [] })
  assert.match(agent, /Messages de commit en français/)
})

async function listen(t, handler) {
  const server = http.createServer(handler)
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(async () => {
    server.closeAllConnections()
    await new Promise((resolve) => server.close(resolve))
  })
  return `http://127.0.0.1:${server.address().port}`
}

test('route des réglages : validation, identifiants, prompts des sessions réinitialisés au changement', async (t) => {
  const base = await listen(t, createApp())
  const post = async (body) => {
    const res = await fetch(`${base}/api/settings`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) })
    return { status: res.status, data: await res.json() }
  }
  assert.equal((await post({ customInstructions: [{ title: 'x' }] })).status, 400)

  const root = fs.mkdtempSync(path.join(dataDir, 'sess-'))
  const s = sessions.createSession({ root, title: 't', systemPrompt: 'ancien prompt' })
  assert.equal(sessions.getSession(s.id).systemPrompt, 'ancien prompt')

  // Instruction propre au chat : le prompt des sessions de code ne change pas.
  const chatOnly = await post({ customInstructions: [{ text: 'Sois bref.', scope: 'chat' }] })
  assert.equal(chatOnly.status, 200)
  assert.equal(chatOnly.data.customInstructions.length, 1)
  assert.match(chatOnly.data.customInstructions[0].id, /^[A-Za-z0-9_-]+$/)
  assert.equal(sessions.getSession(s.id).systemPrompt, 'ancien prompt')

  // Instruction qui touche Hector Code : prompt figé oublié (reconstruit au prochain message).
  const withCode = await post({ customInstructions: [...chatOnly.data.customInstructions, { title: 'Style', text: 'Fonctions courtes.' }] })
  assert.equal(withCode.status, 200)
  assert.equal(withCode.data.customInstructions[1].scope, 'all')
  assert.equal(sessions.getSession(s.id).systemPrompt, null)
  assert.deepEqual(settings.loadSettings().customInstructions.map((i) => i.text), ['Sois bref.', 'Fonctions courtes.'])
})
