'use strict'

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

// Base jetable : jamais les données réelles de l'utilisateur.
const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-session-test-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb, migrate } = require('../utils/database')
const store = require('../models/codeSession')

after(() => {
  getDb().close()
  const resolved = path.resolve(testDir)
  assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
  assert.ok(path.basename(resolved).startsWith('hector-code-session-test-'))
  fs.rmSync(resolved, { recursive: true, force: true })
})

let counter = 0
const uid = (prefix) => `${prefix}-${++counter}`
const pause = (ms = 5) => new Promise((resolve) => setTimeout(resolve, ms))

function newSession(extra = {}) {
  return store.createSession({ id: uid('s'), root: testDir, providerId: 'lmstudio', model: 'qwen', ...extra })
}

function add(sessionId, role, fields = {}) {
  return store.addMessage({ id: uid('m'), sessionId, role, ...fields })
}

// Enveloppe du résumé attendue : celle de context.js (A6) si disponible, sinon le repli du contrat.
function expectedWrapper(summary) {
  try {
    const fn = require('../utils/code/context').compactWrapper
    if (typeof fn === 'function') return fn(summary)
  } catch { /* module pas encore livré */ }
  return `This session is being continued from a previous conversation that ran out of context. The conversation is summarized below:\n<summary>\n${summary}\n</summary>\nThe summary was written by a model and can be wrong about details: before you rely on a specific value from it (a number, a setting, the content of a file), check it in the files or in a command's output.\nContinue from where it left off without asking the user further questions.`
}

const call = (id, name, args) => ({ id, type: 'function', function: { name, arguments: JSON.stringify(args) } })

test('migration : tables présentes et migrate() rejouable', () => {
  const db = getDb()
  migrate(db)
  migrate(db)
  for (const table of ['code_sessions', 'code_messages', 'code_snapshots', 'conversations', 'messages']) {
    assert.ok(db.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?").get(table), table)
  }
  const cols = (t) => db.prepare(`PRAGMA table_info(${t})`).all().map((c) => c.name)
  assert.deepEqual(cols('code_sessions'), ['id', 'title', 'root', 'cwd', 'dirs', 'provider_id', 'model', 'mode', 'todos',
    'allow_rules', 'system_prompt', 'token_count', 'pinned', 'created_at', 'updated_at',
    // Moteur « Claude Code · abonnement » (colonnes ajoutées par migration).
    'engine', 'external_session_id', 'external_resume_at', 'state',
    // Contrôle du raisonnement (niveau et conservation).
    'reasoning', 'preserve_thinking'])
  assert.deepEqual(cols('code_messages'), ['id', 'session_id', 'seq', 'role', 'kind', 'content', 'display', 'blocks',
    'history', 'attachments', 'error', 'created_at', 'external_id', 'author'])
  assert.deepEqual(cols('code_snapshots'), ['id', 'session_id', 'message_id', 'path', 'existed', 'content', 'created_at'])
  // Base neuve en mémoire : même schéma, sans erreur.
  const Database = require('better-sqlite3')
  const mem = new Database(':memory:')
  migrate(mem)
  migrate(mem)
  assert.ok(mem.prepare("SELECT 1 FROM sqlite_master WHERE name = 'idx_code_messages_session'").get())
  mem.close()
})

test('sessions : création, défauts, mise à jour et JSON', async () => {
  const s = newSession()
  assert.equal(s.title, 'Nouvelle session')
  assert.equal(s.root, testDir)
  assert.equal(s.cwd, testDir)
  assert.deepEqual(s.dirs, [])
  assert.equal(s.mode, 'default')
  assert.deepEqual(s.todos, [])
  assert.deepEqual(s.allowRules, [])
  assert.equal(s.systemPrompt, null)
  assert.equal(s.tokenCount, 0)
  assert.equal(s.pinned, false)
  assert.equal(s.providerId, 'lmstudio')
  assert.equal(s.model, 'qwen')
  assert.equal(typeof s.createdAt, 'number')
  assert.equal(store.getSession('absente'), null)

  // id null (et non undefined) : un identifiant est généré, jamais de clé primaire NULL.
  const generated = store.createSession({ id: null, root: testDir })
  assert.match(generated.id, /^[0-9a-f-]{36}$/)
  const m = store.addMessage({ id: null, sessionId: generated.id, role: 'user', content: 'x' })
  assert.match(m.id, /^[0-9a-f-]{36}$/)
  assert.equal(getDb().prepare('SELECT COUNT(*) AS n FROM code_messages WHERE id IS NULL').get().n, 0)
  assert.throws(() => store.createSession({ root: '' }), /root/)
  store.deleteSession(generated.id)

  const custom = store.createSession({ id: uid('s'), root: 'C:\\proj', cwd: 'C:\\proj\\src', title: 'Refonte', providerId: null,
    model: null, mode: 'plan', systemPrompt: 'SYSTEM' })
  assert.equal(custom.cwd, 'C:\\proj\\src')
  assert.equal(custom.mode, 'plan')
  assert.equal(custom.systemPrompt, 'SYSTEM')
  assert.equal(custom.providerId, null)

  await pause()
  const todos = [{ content: 'Écrire les tests', status: 'in_progress', activeForm: 'Écriture des tests' }]
  const updated = store.updateSession(s.id, {
    title: 'Session « test »', cwd: path.join(testDir, 'sub'), dirs: ['D:\\autre'], mode: 'acceptEdits', todos,
    allowRules: ['Bash(npm test:*)'], systemPrompt: 'Figé', tokenCount: 1234.6, pinned: true, providerId: 'ollama',
    model: 'gemma', unknown: 'ignoré', id: 'jamais-modifié',
  })
  assert.equal(updated.id, s.id)
  assert.equal(updated.title, 'Session « test »')
  assert.deepEqual(updated.dirs, ['D:\\autre'])
  assert.deepEqual(updated.todos, todos)
  assert.deepEqual(updated.allowRules, ['Bash(npm test:*)'])
  assert.equal(updated.systemPrompt, 'Figé')
  assert.equal(updated.tokenCount, 1235)
  assert.equal(updated.pinned, true)
  assert.equal(updated.mode, 'acceptEdits')
  assert.equal(updated.providerId, 'ollama')
  assert.ok(updated.updatedAt > s.updatedAt)
  assert.equal(updated.createdAt, s.createdAt)

  // undefined = champ inchangé ; null remet à zéro les champs facultatifs.
  const partial = store.updateSession(s.id, { title: undefined, systemPrompt: null, pinned: false })
  assert.equal(partial.title, 'Session « test »')
  assert.equal(partial.systemPrompt, null)
  assert.equal(partial.pinned, false)
  assert.equal(store.updateSession('absente', { title: 'x' }), null)

  // Colonnes obligatoires : null/'' ignorés (jamais la chaîne « null ») ; patch absent toléré.
  const kept = store.updateSession(s.id, { root: null, cwd: '', mode: null, title: '   ' })
  assert.equal(kept.root, testDir)
  assert.equal(kept.cwd, path.join(testDir, 'sub'))
  assert.equal(kept.mode, 'default')
  assert.equal(kept.title, 'Nouvelle session')
  assert.equal(store.updateSession(s.id, null).id, s.id)
  assert.equal(store.updateSession(s.id).id, s.id)
})

test('sessions : ordre de la liste (épinglées puis plus récentes) et suppression en cascade', async () => {
  for (const s of store.listSessions()) store.deleteSession(s.id)
  const a = newSession({ title: 'A' })
  await pause()
  const b = newSession({ title: 'B' })
  await pause()
  const c = newSession({ title: 'C' })
  assert.deepEqual(store.listSessions().map((s) => s.title), ['C', 'B', 'A'])
  await pause()
  store.updateSession(a.id, { title: 'A2' })
  assert.deepEqual(store.listSessions().map((s) => s.title), ['A2', 'C', 'B'])
  store.updateSession(b.id, { pinned: true })
  assert.deepEqual(store.listSessions().map((s) => s.title), ['B', 'A2', 'C'])
  assert.equal(store.listSessions()[0].messages, undefined)

  const m = add(c.id, 'user', { content: 'x' })
  store.addSnapshot({ sessionId: c.id, messageId: m.id, path: path.join(testDir, 'f.txt'), existed: false })
  assert.equal(store.deleteSession(c.id), true)
  assert.equal(store.getSession(c.id), null)
  assert.deepEqual(store.listMessages(c.id), [])
  assert.equal(getDb().prepare('SELECT COUNT(*) AS n FROM code_snapshots WHERE session_id = ?').get(c.id).n, 0)
  assert.equal(store.deleteSession(c.id), false)
})

test('messages : seq par session, défauts, JSON et mises à jour', async () => {
  const s1 = newSession()
  const s2 = newSession()
  const before = store.getSession(s1.id).updatedAt
  await pause()
  const attachments = [{ name: 'a.png', type: 'image/png', dataUrl: 'data:image/png;base64,AAAA' }]
  const u = add(s1.id, 'user', { content: 'Bonjour', attachments })
  const other = add(s2.id, 'user', { content: 'Autre session' })
  const blocks = [{ type: 'text', text: 'Salut' }, { type: 'tool', id: 'c1', name: 'Read', status: 'success', input: { file_path: 'x' } }]
  const history = [{ role: 'assistant', content: '', tool_calls: [call('c1', 'Read', { file_path: 'x' })] },
    { role: 'tool', tool_call_id: 'c1', name: 'Read', content: 'ok' }]
  const a = add(s1.id, 'assistant', { blocks, history })
  const n = add(s1.id, 'system', { content: 'Avis' })
  const cmd = add(s1.id, 'user', { kind: 'command', content: 'Analyse le dépôt…', display: '/init' })

  assert.deepEqual([u.seq, a.seq, n.seq, cmd.seq], [1, 2, 3, 4])
  assert.equal(other.seq, 1)
  assert.equal(u.kind, 'prompt')
  assert.equal(a.kind, 'turn')
  assert.equal(n.kind, 'notice')
  assert.equal(cmd.kind, 'command')
  assert.equal(cmd.display, '/init')
  assert.equal(u.display, null)
  assert.equal(u.error, null)
  assert.deepEqual(u.attachments, attachments)
  assert.deepEqual(u.blocks, [])
  assert.deepEqual(u.history, [])
  assert.deepEqual(a.blocks, blocks)
  assert.deepEqual(a.history, history)
  assert.equal(a.content, '')
  assert.ok(store.getSession(s1.id).updatedAt > before, 'addMessage touche la session')

  assert.deepEqual(store.listMessages(s1.id).map((m) => m.id), [u.id, a.id, n.id, cmd.id])
  assert.deepEqual(Object.keys(store.listMessages(s1.id)[0]).sort(),
    ['attachments', 'author', 'blocks', 'content', 'createdAt', 'display', 'error', 'externalId', 'history', 'id', 'kind', 'role', 'seq'])
  assert.equal(store.getMessage(s2.id, u.id), null, 'un message appartient à sa session')
  assert.equal(store.getMessage(s1.id, u.id).content, 'Bonjour')

  const changed = store.updateMessage(s1.id, a.id, { content: 'Salut', blocks: [{ type: 'text', text: 'Salut !' }], error: 'boom', history: null })
  assert.equal(changed.content, 'Salut')
  assert.deepEqual(changed.blocks, [{ type: 'text', text: 'Salut !' }])
  assert.deepEqual(changed.history, [])
  assert.equal(changed.error, 'boom')
  assert.equal(store.updateMessage(s1.id, a.id, { error: null }).error, null)
  assert.equal(store.updateMessage(s2.id, a.id, { content: 'intrus' }), null)
  assert.equal(store.getMessage(s1.id, a.id).content, 'Salut')
  assert.equal(store.updateMessage(s1.id, a.id, {}).content, 'Salut')
  assert.equal(store.updateMessage(s1.id, a.id, null).content, 'Salut')
  assert.equal(store.updateMessage(s1.id, a.id, { kind: null }).kind, 'turn', 'kind NOT NULL : null ignoré')
  assert.equal(store.updateMessage(s1.id, a.id, { attachments: [] }).attachments.length, 0)

  // Colonne JSON corrompue : lue comme vide plutôt que de casser la session.
  getDb().prepare('UPDATE code_messages SET blocks = ? WHERE id = ?').run('{pas du json', a.id)
  assert.deepEqual(store.getMessage(s1.id, a.id).blocks, [])
})

test('messages : deleteMessagesFrom (inclusif par défaut) et reprise de seq', () => {
  const s = newSession()
  const ids = ['un', 'deux', 'trois', 'quatre'].map((content, i) => add(s.id, i % 2 ? 'assistant' : 'user', { content }).id)
  const snapPath = path.join(testDir, 'x.txt')
  store.addSnapshot({ sessionId: s.id, messageId: ids[2], path: snapPath, existed: false })
  assert.equal(store.deleteMessagesFrom(s.id, ids[2], { inclusive: false }), 1)
  assert.deepEqual(store.listMessages(s.id).map((m) => m.content), ['un', 'deux', 'trois'])
  assert.equal(store.deleteMessagesFrom(s.id, ids[2]), 1)
  assert.deepEqual(store.listMessages(s.id).map((m) => m.content), ['un', 'deux'])
  assert.equal(getDb().prepare('SELECT COUNT(*) AS n FROM code_snapshots WHERE session_id = ?').get(s.id).n, 0,
    'les instantanés des messages supprimés disparaissent')
  assert.equal(store.deleteMessagesFrom(s.id, 'inconnu'), 0)
  assert.equal(add(s.id, 'user', { content: 'cinq' }).seq, 3)

  // Un instantané orphelin (message jamais enregistré) ne survit pas à une troncature :
  // sinon chaque rewind ultérieur le traiterait comme « le tour le plus récent ».
  store.addSnapshot({ sessionId: s.id, messageId: 'jamais-enregistré', path: snapPath, existed: true, content: 'périmé' })
  store.addSnapshot({ sessionId: s.id, messageId: ids[0], path: snapPath, existed: false })
  assert.equal(store.deleteMessagesFrom(s.id, ids[1]), 2)
  const left = getDb().prepare('SELECT message_id FROM code_snapshots WHERE session_id = ?').all(s.id)
  assert.deepEqual(left.map((r) => r.message_id), [ids[0]])
})

test('buildModelHistory : prompt, commande, bash, mémoire, notice et fusion des messages user', () => {
  const s = newSession()
  add(s.id, 'user', { content: 'Corrige le bug' })
  add(s.id, 'assistant', { content: '<think>je réfléchis</think>C’est corrigé.' })
  add(s.id, 'user', { kind: 'memory', content: 'Toujours utiliser pnpm', display: '#Toujours utiliser pnpm' })
  add(s.id, 'system', { kind: 'notice', content: 'Limite d’appels atteinte' })
  add(s.id, 'user', { kind: 'bash', content: '<bash-input>ls</bash-input>\n<bash-stdout>a.js</bash-stdout>', display: '!ls' })
  add(s.id, 'user', { kind: 'command', content: 'Review the changes.', display: '/review' })
  const history = store.buildModelHistory(s.id)
  assert.deepEqual(history, [
    { role: 'user', content: 'Corrige le bug' },
    { role: 'assistant', content: 'C’est corrigé.' },
    { role: 'user', content: '<bash-input>ls</bash-input>\n<bash-stdout>a.js</bash-stdout>\n\nReview the changes.' },
  ])
  assert.ok(history.every((m) => m.role !== 'system'))
  assert.deepEqual(store.buildModelHistory('absente'), [])
})

test('buildModelHistory : repart du DERNIER compact, remplacé par un message user de résumé', () => {
  const s = newSession()
  add(s.id, 'user', { content: 'ancien 1' })
  add(s.id, 'assistant', { content: 'ancienne réponse' })
  add(s.id, 'system', { kind: 'compact', content: 'Premier résumé' })
  add(s.id, 'user', { content: 'ancien 2' })
  add(s.id, 'assistant', { content: 'réponse 2' })
  add(s.id, 'system', { kind: 'compact', content: 'Résumé final' })
  add(s.id, 'user', { content: 'Continue la tâche' })
  add(s.id, 'assistant', { content: 'Je continue.' })
  const history = store.buildModelHistory(s.id)
  assert.deepEqual(history, [
    { role: 'user', content: expectedWrapper('Résumé final') + '\n\nContinue la tâche' },
    { role: 'assistant', content: 'Je continue.' },
  ])
  assert.match(history[0].content, /Résumé final/)
  assert.doesNotMatch(JSON.stringify(history), /ancien|Premier résumé/)

  // Compaction à mi-tour : le tour se poursuit dans un nouveau message assistant.
  const t = newSession()
  add(t.id, 'user', { content: 'Grosse tâche' })
  add(t.id, 'assistant', { content: 'partie 1' })
  add(t.id, 'system', { kind: 'compact', content: 'Résumé mi-tour' })
  add(t.id, 'assistant', { history: [
    { role: 'assistant', content: '', tool_calls: [call('k1', 'LS', {})] },
    { role: 'tool', tool_call_id: 'k1', name: 'LS', content: '- src/' },
  ] })
  assert.deepEqual(store.buildModelHistory(t.id), [
    { role: 'user', content: expectedWrapper('Résumé mi-tour') },
    { role: 'assistant', content: '', tool_calls: [call('k1', 'LS', {})] },
    { role: 'tool', tool_call_id: 'k1', name: 'LS', content: '- src/' },
  ])
})

test('buildModelHistory : images en parties multimodales', () => {
  const s = newSession()
  add(s.id, 'user', { content: 'Que montre cette capture ?', attachments: [
    { name: 'a.png', type: 'image/png', dataUrl: 'data:image/png;base64,AAAA' },
    { name: 'sans-donnees.png', type: 'image/png' },
    'data:image/jpeg;base64,BBBB',
    // Jamais transmis : pas une image en data URL (le fournisseur Ollama n'accepte que du base64).
    { name: 'notes.txt', type: 'text/plain', dataUrl: 'data:text/plain;base64,QQ==' },
    { name: 'mauvais-type', type: 'application/pdf', dataUrl: 'data:image/png;base64,EEEE' },
    'https://example.com/distante.png',
  ] })
  add(s.id, 'assistant', { content: 'Une erreur.' })
  add(s.id, 'user', { content: '  \n', attachments: [{ name: 'b.png', type: 'image/png', dataUrl: 'data:image/png;base64,CCCC' }] })
  add(s.id, 'user', { content: 'Et celle-ci ?' })
  assert.deepEqual(store.buildModelHistory(s.id), [
    { role: 'user', content: [
      { type: 'text', text: 'Que montre cette capture ?' },
      { type: 'image_url', image_url: { url: 'data:image/png;base64,AAAA' } },
      { type: 'image_url', image_url: { url: 'data:image/jpeg;base64,BBBB' } },
    ] },
    { role: 'assistant', content: 'Une erreur.' },
    { role: 'user', content: [
      { type: 'image_url', image_url: { url: 'data:image/png;base64,CCCC' } },
      { type: 'text', text: 'Et celle-ci ?' },
    ] },
  ])
})

test('buildModelHistory : appels interrompus réparés, résultats orphelins écartés, images d’outils conservées', () => {
  const s = newSession()
  add(s.id, 'user', { content: 'Lis deux fichiers' })
  const imageMessage = { role: 'user', content: [{ type: 'image_url', image_url: { url: 'data:image/png;base64,DDDD' } }] }
  add(s.id, 'assistant', { content: 'ignoré car history prime', history: [
    { role: 'tool', tool_call_id: 'orphan', name: 'Read', content: 'orphelin' },
    { role: 'assistant', content: '<think>plan</think>Je lis.', tool_calls: [
      call('r1', 'Read', { file_path: 'a' }),
      { id: 'r2', function: { name: 'Read', arguments: { file_path: 'b' } } },
      { function: { name: 'SansId', arguments: '{}' } },
    ] },
    { role: 'tool', tool_call_id: 'r2', name: 'Read', content: 'B' },
    { role: 'tool', tool_call_id: 'r2', name: 'Read', content: 'doublon' },
    imageMessage,
    { role: 'system', content: 'jamais transmis' },
    { role: 'assistant', content: '', tool_calls: [call('r3', 'Bash', { command: 'npm test' })] },
  ] })
  add(s.id, 'user', { content: 'Pourquoi t’es-tu arrêté ?' })
  const history = store.buildModelHistory(s.id)
  assert.deepEqual(history, [
    { role: 'user', content: 'Lis deux fichiers' },
    { role: 'assistant', content: 'Je lis.', tool_calls: [call('r1', 'Read', { file_path: 'a' }), call('r2', 'Read', { file_path: 'b' })] },
    { role: 'tool', tool_call_id: 'r1', name: 'Read', content: 'Interrupted by user.' },
    { role: 'tool', tool_call_id: 'r2', name: 'Read', content: 'B' },
    imageMessage,
    { role: 'assistant', content: '', tool_calls: [call('r3', 'Bash', { command: 'npm test' })] },
    { role: 'tool', tool_call_id: 'r3', name: 'Bash', content: 'Interrupted by user.' },
    { role: 'user', content: 'Pourquoi t’es-tu arrêté ?' },
  ])
  assert.ok(history.every((m) => m.role !== 'system'))
})

test('buildModelHistory : historique canonique (images intercalées, JSON invalide, champs propres au fournisseur)', () => {
  const s = newSession()
  add(s.id, 'user', { content: 'Regarde les captures' })
  const image = { role: 'user', content: [{ type: 'image_url', image_url: { url: 'data:image/png;base64,FFFF' } }] }
  add(s.id, 'assistant', { history: [
    { role: 'assistant', content: '<think>deux lectures</think>', reasoning_content: 'raisonnement', provider_extra: 1, tool_calls: [
      call('i1', 'Read', { file_path: 'a.png' }),
      call('i2', 'Read', { file_path: 'b.png' }),
      call('i1', 'Read', { file_path: 'doublon' }),
      { id: 'sans-nom', type: 'function', function: { arguments: '{}' } },
    ] },
    // Image du premier outil intercalée avant le second résultat : aucun résultat perdu.
    { role: 'tool', tool_call_id: 'i1', name: 'Read', content: 'Image file a.png shown to you as an image.', extra: true },
    image,
    { role: 'tool', tool_call_id: 'i2', name: 'Read', content: [{ type: 'text', text: 'partie 1' }, { type: 'text', text: 'partie 2' }] },
    { role: 'assistant', content: '', tool_calls: [
      { id: 'j1', type: 'function', function: { name: 'Bash', arguments: '{"command": "ls' } },
      { id: 'j2', type: 'function', function: { name: 'Glob', arguments: JSON.stringify(JSON.stringify({ pattern: '*.js' })) } },
      { id: 'j3', type: 'function', function: { name: 'LS', arguments: '' } },
      { id: 'j4', type: 'function', function: { name: 'LS', arguments: '[1]' } },
    ] },
    { role: 'tool', tool_call_id: 'j1', content: 'InputValidationError' },
    { role: 'tool', tool_call_id: 'j2', name: 'Glob', content: 'No files found' },
    { role: 'tool', tool_call_id: 'j3', name: 'LS', content: '- a/' },
    { role: 'tool', tool_call_id: 'j4', name: 'LS', content: '- b/' },
    { role: 'assistant', content: 'Deux captures.', refusal: null },
  ] })
  const history = store.buildModelHistory(s.id)
  assert.deepEqual(history, [
    { role: 'user', content: 'Regarde les captures' },
    { role: 'assistant', content: '', tool_calls: [call('i1', 'Read', { file_path: 'a.png' }), call('i2', 'Read', { file_path: 'b.png' })] },
    { role: 'tool', tool_call_id: 'i1', name: 'Read', content: 'Image file a.png shown to you as an image.' },
    { role: 'tool', tool_call_id: 'i2', name: 'Read', content: 'partie 1\npartie 2' },
    image,
    { role: 'assistant', content: '', tool_calls: [
      { id: 'j1', type: 'function', function: { name: 'Bash', arguments: JSON.stringify({ invalid_json: '{"command": "ls' }) } },
      { id: 'j2', type: 'function', function: { name: 'Glob', arguments: JSON.stringify({ pattern: '*.js' }) } },
      { id: 'j3', type: 'function', function: { name: 'LS', arguments: '{}' } },
      { id: 'j4', type: 'function', function: { name: 'LS', arguments: JSON.stringify({ invalid_json: '[1]' }) } },
    ] },
    { role: 'tool', tool_call_id: 'j1', name: 'Bash', content: 'InputValidationError' },
    { role: 'tool', tool_call_id: 'j2', name: 'Glob', content: 'No files found' },
    { role: 'tool', tool_call_id: 'j3', name: 'LS', content: '- a/' },
    { role: 'tool', tool_call_id: 'j4', name: 'LS', content: '- b/' },
    { role: 'assistant', content: 'Deux captures.' },
  ])
  // Chaque argument est une chaîne JSON d'objet (re-parsée par LM Studio / llama.cpp pour le gabarit).
  for (const m of history) {
    for (const c of m.tool_calls || []) {
      const parsed = JSON.parse(c.function.arguments)
      assert.ok(parsed && typeof parsed === 'object' && !Array.isArray(parsed), c.id)
    }
  }
  assert.deepEqual(store.repairToolHistory(null), [])
})

test('buildModelHistory : réponse finale absente du journal complétée par les blocs', () => {
  const s = newSession()
  add(s.id, 'user', { content: 'Lis a.js' })
  // Journal arrêté au dernier résultat d'outil ; la réponse finale n'existe que dans les blocs.
  add(s.id, 'assistant', {
    content: 'Je lis.Voici le résumé.',
    blocks: [
      { type: 'text', text: 'Je lis.' },
      { type: 'tool', id: 'k1', name: 'Read', status: 'success' },
      { type: 'text', text: '<think>court</think>Voici le résumé.' },
    ],
    history: [
      { role: 'assistant', content: 'Je lis.', tool_calls: [call('k1', 'Read', { file_path: 'a.js' })] },
      { role: 'tool', tool_call_id: 'k1', name: 'Read', content: '1\tx' },
    ],
  })
  add(s.id, 'user', { content: 'Et b.js ?' })
  // Journal complet (réponse finale incluse) : rien n'est ajouté.
  add(s.id, 'assistant', {
    blocks: [{ type: 'tool', id: 'k2', name: 'Read', status: 'success' }, { type: 'text', text: 'b.js est vide.' }],
    history: [
      { role: 'assistant', content: '', tool_calls: [call('k2', 'Read', { file_path: 'b.js' })] },
      { role: 'tool', tool_call_id: 'k2', name: 'Read', content: 'empty' },
      { role: 'assistant', content: 'b.js est vide.' },
    ],
  })
  add(s.id, 'user', { content: 'Et c.js ?' })
  // Tour interrompu pendant l'outil : résultat « Interrupted by user. », aucun texte après l'outil.
  add(s.id, 'assistant', {
    blocks: [{ type: 'text', text: 'Je regarde.' }, { type: 'tool', id: 'k3', name: 'Read', status: 'cancelled' }],
    history: [{ role: 'assistant', content: 'Je regarde.', tool_calls: [call('k3', 'Read', { file_path: 'c.js' })] }],
  })
  assert.deepEqual(store.buildModelHistory(s.id), [
    { role: 'user', content: 'Lis a.js' },
    { role: 'assistant', content: 'Je lis.', tool_calls: [call('k1', 'Read', { file_path: 'a.js' })] },
    { role: 'tool', tool_call_id: 'k1', name: 'Read', content: '1\tx' },
    { role: 'assistant', content: 'Voici le résumé.' },
    { role: 'user', content: 'Et b.js ?' },
    { role: 'assistant', content: '', tool_calls: [call('k2', 'Read', { file_path: 'b.js' })] },
    { role: 'tool', tool_call_id: 'k2', name: 'Read', content: 'empty' },
    { role: 'assistant', content: 'b.js est vide.' },
    { role: 'user', content: 'Et c.js ?' },
    { role: 'assistant', content: 'Je regarde.', tool_calls: [call('k3', 'Read', { file_path: 'c.js' })] },
    { role: 'tool', tool_call_id: 'k3', name: 'Read', content: 'Interrupted by user.' },
  ])
})

test('buildModelHistory : raisonnement retiré, réponses vides écartées, repli sur les blocs', () => {
  assert.equal(store.stripThink('<think>a</think>Réponse'), 'Réponse')
  assert.equal(store.stripThink('<THINKING>a</THINKING>Réponse <think>b</think>fin'), 'Réponse fin')
  assert.equal(store.stripThink('  <think>interrompu en plein raisonnement'), '')
  // Comme l'interface : un bloc non fermé masque la suite, où qu'il commence.
  assert.equal(store.stripThink('Début de réponse <think>interrompu'), 'Début de réponse')
  assert.equal(store.stripThink('raisonnement du gabarit</think>\n\nRéponse'), 'Réponse')
  assert.equal(store.stripThink('r1</think>r2</thinking>Réponse <think>x</think>fin'), 'Réponse fin')
  assert.equal(store.stripThink('Texte normal'), 'Texte normal')
  assert.equal(store.stripThink(null), '')

  const s = newSession()
  add(s.id, 'user', { content: 'Q1' })
  add(s.id, 'assistant', { content: '<think>seulement du raisonnement</think>' })
  add(s.id, 'user', { content: 'Q2' })
  add(s.id, 'assistant', { content: '', blocks: [{ type: 'text', text: '<think>x</think>Depuis ' }, { type: 'tool', id: 't' }, { type: 'text', text: 'les blocs' }] })
  add(s.id, 'user', { content: 'Q3' })
  add(s.id, 'assistant', { error: 'Le modèle a planté', content: '' })
  add(s.id, 'assistant', { content: '<think>interrompu' })
  add(s.id, 'user', { content: 'Q4' })
  add(s.id, 'assistant', { history: [{ role: 'assistant', content: '<think>rien</think>' }] })
  add(s.id, 'assistant', { content: 'Première.' })
  add(s.id, 'assistant', { content: 'Seconde.' })
  assert.deepEqual(store.buildModelHistory(s.id), [
    { role: 'user', content: 'Q1\n\nQ2' },
    { role: 'assistant', content: 'Depuis\n\nles blocs' },
    { role: 'user', content: 'Q3\n\nQ4' },
    { role: 'assistant', content: 'Première.\n\nSeconde.' },
  ])
})

test('instantanés : unicité (message, chemin), contenu binaire et sélection par seq', () => {
  const s = newSession()
  const u1 = add(s.id, 'user', { content: 'tour 1' })
  add(s.id, 'assistant', { content: 'ok' })
  const u2 = add(s.id, 'user', { content: 'tour 2' })
  const file = path.join(testDir, 'a.bin')
  const binary = Buffer.from([0, 255, 13, 10, 1])
  assert.equal(store.addSnapshot({ sessionId: s.id, messageId: u1.id, path: file, existed: true, content: binary }), true)
  assert.equal(store.addSnapshot({ sessionId: s.id, messageId: u1.id, path: file, existed: true, content: Buffer.from('plus tard') }), false)
  assert.equal(store.addSnapshot({ sessionId: s.id, messageId: u2.id, path: file, existed: true, content: Buffer.alloc(0) }), true)
  assert.equal(store.addSnapshot({ sessionId: s.id, messageId: u2.id, path: path.join(testDir, 'nouveau.txt'), existed: false, content: Buffer.from('ignoré') }), true)
  assert.equal(store.addSnapshot({ sessionId: s.id, messageId: u2.id, path: path.join(testDir, 'texte.txt'), existed: true, content: 'é\r\n' }), true)

  const all = store.listSnapshotsFrom(s.id, u1.id)
  assert.equal(all.length, 4)
  assert.deepEqual(all.map((x) => x.messageId), [u1.id, u2.id, u2.id, u2.id])
  assert.ok(all[0].id < all[1].id)
  assert.ok(Buffer.isBuffer(all[0].content) && all[0].content.equals(binary))
  assert.ok(Buffer.isBuffer(all[1].content) && all[1].content.length === 0, 'fichier vide conservé')
  assert.deepEqual({ existed: all[2].existed, content: all[2].content }, { existed: false, content: null })
  assert.equal(all[3].content.toString('utf8'), 'é\r\n')
  assert.deepEqual(store.listSnapshotsFrom(s.id, u2.id).map((x) => x.messageId), [u2.id, u2.id, u2.id])
  assert.deepEqual(store.listSnapshotsFrom(s.id, 'inconnu'), [])

  assert.equal(store.deleteSnapshotsFrom(s.id, u2.id), 3)
  assert.deepEqual(store.listSnapshotsFrom(s.id, u1.id).map((x) => x.messageId), [u1.id])
})

// Scénario réel sur disque : deux tours modifient, créent et suppriment des fichiers.
function scenario() {
  const root = fs.mkdtempSync(path.join(testDir, 'projet-'))
  const s = newSession({ root })
  const p = (name) => path.join(root, name)
  fs.writeFileSync(p('a.txt'), 'v0\r\nligne 2\r\n')
  fs.mkdirSync(p('lib'))
  fs.writeFileSync(p('lib/c.txt'), 'c0')
  fs.writeFileSync(p('d.bin'), Buffer.from([1, 2, 3, 0, 4]))

  // Simule FileState.snapshot : état d'avant, juste avant chaque écriture.
  const touch = (messageId, file, write) => {
    const existed = fs.existsSync(file)
    store.addSnapshot({ sessionId: s.id, messageId, path: file, existed, content: existed ? fs.readFileSync(file) : null })
    write()
  }
  const u1 = add(s.id, 'user', { content: 'Tour 1' })
  touch(u1.id, p('a.txt'), () => fs.writeFileSync(p('a.txt'), 'v1\r\n'))
  touch(u1.id, p('b.txt'), () => fs.writeFileSync(p('b.txt'), 'créé au tour 1'))
  add(s.id, 'assistant', { content: 'Fait.' })
  const u2 = add(s.id, 'user', { kind: 'command', content: 'Prompt développé', display: '/refactor lib' })
  touch(u2.id, p('a.txt'), () => fs.writeFileSync(p('a.txt'), 'v2'))
  touch(u2.id, p('a.txt'), () => fs.writeFileSync(p('a.txt'), 'v2 bis')) // même tour : premier instantané conservé
  touch(u2.id, p('lib/c.txt'), () => fs.rmSync(p('lib'), { recursive: true }))
  touch(u2.id, p('nouveau/dossier/e.txt'), () => {
    fs.mkdirSync(p('nouveau/dossier'), { recursive: true })
    fs.writeFileSync(p('nouveau/dossier/e.txt'), 'e')
  })
  touch(u2.id, p('d.bin'), () => fs.writeFileSync(p('d.bin'), 'texte'))
  add(s.id, 'assistant', { content: 'Refactorisé.' })
  return { s, p, u1, u2 }
}

test('rewind : code seul, puis code + conversation, sur de vrais fichiers', () => {
  const { s, p, u1, u2 } = scenario()

  const codeOnly = store.rewind(s.id, u2.id, { code: true, conversation: false })
  assert.equal(codeOnly.text, '/refactor lib')
  assert.deepEqual(codeOnly.failed, [])
  assert.deepEqual(codeOnly.restored.sort(), [p('a.txt'), p('d.bin'), p('lib/c.txt')].sort())
  assert.deepEqual(codeOnly.deleted, [p('nouveau/dossier/e.txt')])
  assert.equal(fs.readFileSync(p('a.txt'), 'utf8'), 'v1\r\n')
  assert.equal(fs.readFileSync(p('lib/c.txt'), 'utf8'), 'c0', 'dossier parent recréé')
  assert.ok(fs.readFileSync(p('d.bin')).equals(Buffer.from([1, 2, 3, 0, 4])), 'binaire exact')
  assert.equal(fs.existsSync(p('nouveau/dossier/e.txt')), false)
  assert.equal(fs.readFileSync(p('b.txt'), 'utf8'), 'créé au tour 1', 'tour 1 intact')
  assert.equal(store.listMessages(s.id).length, 4, 'conversation intacte')

  // Rejouer le même rewind ne réécrit rien : tout est déjà dans l'état d'origine.
  const again = store.rewind(s.id, u2.id, { code: true, conversation: false })
  assert.deepEqual([again.restored, again.deleted, again.failed], [[], [], []])

  const full = store.rewind(s.id, u1.id)
  assert.equal(full.text, 'Tour 1')
  assert.deepEqual(full.failed, [])
  assert.deepEqual(full.restored, [p('a.txt')])
  assert.deepEqual(full.deleted, [p('b.txt')])
  assert.equal(fs.readFileSync(p('a.txt'), 'utf8'), 'v0\r\nligne 2\r\n')
  assert.equal(fs.existsSync(p('b.txt')), false)
  assert.deepEqual(store.listMessages(s.id), [])
  assert.deepEqual(store.changedFiles(s.id), [])
})

test('rewind : conversation seule, échecs collectés et message inconnu', () => {
  const { s, p, u1, u2 } = scenario()

  const conv = store.rewind(s.id, u2.id, { code: false, conversation: true })
  assert.deepEqual([conv.restored, conv.deleted, conv.failed], [[], [], []])
  assert.equal(conv.text, '/refactor lib')
  assert.equal(fs.readFileSync(p('a.txt'), 'utf8'), 'v2 bis', 'fichiers non touchés')
  assert.deepEqual(store.listMessages(s.id).map((m) => m.content), ['Tour 1', 'Fait.'])
  assert.deepEqual(store.listSnapshotsFrom(s.id, u1.id).map((x) => path.basename(x.path)), ['a.txt', 'b.txt'])

  // a.txt remplacé par un dossier : échec noté, les autres fichiers sont traités.
  fs.rmSync(p('a.txt'))
  fs.mkdirSync(p('a.txt'))
  const partial = store.rewind(s.id, u1.id, { code: true, conversation: false })
  assert.equal(partial.failed.length, 1)
  assert.equal(partial.failed[0].path, p('a.txt'))
  assert.equal(typeof partial.failed[0].error, 'string')
  assert.deepEqual(partial.deleted, [p('b.txt')])

  assert.throws(() => store.rewind(s.id, 'inconnu'), (error) => error.status === 404)
  // Rewind ciblant un message assistant : pas de texte à recomposer.
  const a = store.listMessages(s.id).find((m) => m.role === 'assistant')
  assert.equal(store.rewind(s.id, a.id, { code: false, conversation: false }).text, '')
})

test('rewind : même taille mais contenu différent, parent devenu fichier, chemin relatif', () => {
  const root = fs.mkdtempSync(path.join(testDir, 'cas-'))
  const s = newSession({ root })
  const u = add(s.id, 'user', { content: 'Tour' })
  const same = path.join(root, 'meme-taille.txt')
  fs.writeFileSync(same, 'abc')
  store.addSnapshot({ sessionId: s.id, messageId: u.id, path: same, existed: true, content: fs.readFileSync(same) })
  fs.writeFileSync(same, 'xyz')
  // Fichier créé au tour dans un dossier désormais remplacé par un fichier : déjà absent, pas un échec.
  const created = path.join(root, 'dossier', 'nouveau.txt')
  store.addSnapshot({ sessionId: s.id, messageId: u.id, path: created, existed: false })
  fs.writeFileSync(path.join(root, 'dossier'), 'je suis un fichier')
  // Chemin relatif (jamais produit par FileState) : refusé plutôt que résolu contre le cwd du serveur.
  store.addSnapshot({ sessionId: s.id, messageId: u.id, path: 'relatif.txt', existed: true, content: 'x' })

  const result = store.rewind(s.id, u.id, { code: true, conversation: false })
  assert.deepEqual(result.restored, [same])
  assert.equal(fs.readFileSync(same, 'utf8'), 'abc')
  assert.deepEqual(result.deleted, [])
  assert.deepEqual(result.failed.map((f) => f.path), ['relatif.txt'])
  assert.equal(fs.existsSync(path.resolve('relatif.txt')), false)
})

test('changedFiles : premier instantané de chaque chemin', () => {
  const { s, p, u1 } = scenario()
  const changes = store.changedFiles(s.id)
  assert.deepEqual(changes.map((c) => c.path), [p('a.txt'), p('b.txt'), p('lib/c.txt'), p('nouveau/dossier/e.txt'), p('d.bin')])
  const byName = Object.fromEntries(changes.map((c) => [path.basename(c.path), c]))
  assert.equal(byName['a.txt'].existedBefore, true)
  assert.equal(byName['a.txt'].before.toString('utf8'), 'v0\r\nligne 2\r\n', 'état d’avant le tour 1')
  assert.deepEqual({ existedBefore: byName['b.txt'].existedBefore, before: byName['b.txt'].before }, { existedBefore: false, before: null })
  assert.ok(byName['d.bin'].before.equals(Buffer.from([1, 2, 3, 0, 4])))

  if (process.platform === 'win32') {
    // Même fichier, casse différente : un seul chemin sous Windows.
    store.addSnapshot({ sessionId: s.id, messageId: u1.id, path: p('A.TXT'), existed: true, content: 'autre' })
    assert.equal(store.changedFiles(s.id).filter((c) => path.basename(c.path).toLowerCase() === 'a.txt').length, 1)
  }
})
