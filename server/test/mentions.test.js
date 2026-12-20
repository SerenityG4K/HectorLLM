'use strict'

// Mentions « @ » : recherche (chemins, sessions, conversations), contexte joint au message
// (fichiers, images, dossiers, sessions, conversations, applications, fenêtres) et
// intégration au chat et à Hector Code (contexte envoyé au modèle, texte affiché intact).

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-mentions-test-'))
process.env.HECTOR_DATA_DIR = path.join(testDir, 'data')
const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const conversations = require('../models/conversation')
const sessions = require('../models/codeSession')
const mentions = require('../utils/mentions')
const { createApp } = require('../app')

after(() => {
  getDb().close()
  const resolved = path.resolve(testDir)
  assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
  fs.rmSync(resolved, { recursive: true, force: true })
})

const proj = path.join(testDir, 'Projet Démo')
fs.mkdirSync(path.join(proj, 'src'), { recursive: true })
fs.writeFileSync(path.join(proj, 'src', 'app.js'), 'console.log("bonjour")\n')
fs.writeFileSync(path.join(proj, 'notes.md'), '# Notes\nLe mot secret est girafe.\n')
fs.writeFileSync(path.join(proj, 'data.bin'), Buffer.from([1, 2, 0, 3, 4]))
// PNG 1×1 transparent.
fs.writeFileSync(path.join(proj, 'logo.png'), Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=', 'base64'))

test('recherche : complétion de chemins, points de départ, sessions et conversations', async () => {
  const sep = path.sep
  const listed = (await mentions.search({ q: `${proj}${sep}` })).items
  assert.deepEqual(listed.map((i) => [i.kind, i.label]), [['folder', 'src'], ['file', 'data.bin'], ['file', 'logo.png'], ['file', 'notes.md']])
  const prefix = (await mentions.search({ q: path.join(proj, 'no') })).items
  assert.deepEqual(prefix.map((i) => i.value), [path.join(proj, 'notes.md')])
  // Relatif à la racine d'une session.
  const rel = (await mentions.search({ q: 'src/a', root: proj })).items
  assert.deepEqual(rel.map((i) => i.value), [path.join(proj, 'src', 'app.js')])
  // Rien tapé : dossier du projet et dossiers usuels.
  const start = (await mentions.search({ q: '', kinds: 'path', root: proj })).items
  assert.equal(start[0].value, proj)
  assert.ok(start.some((i) => i.value === os.homedir()))

  sessions.createSession({ id: 'sess-demo', root: proj, cwd: proj, title: 'Refonte du formulaire' })
  conversations.createConversation({ id: 'conv-demo', title: 'Recette de la tarte' })
  const found = (await mentions.search({ q: 'formul', kinds: 'session,conversation' })).items
  assert.deepEqual(found.map((i) => [i.kind, i.value]), [['session', 'sess-demo']])
  const accents = (await mentions.search({ q: 'TARTE', kinds: 'session,conversation' })).items
  assert.deepEqual(accents.map((i) => i.value), ['conv-demo'])
  assert.ok(mentions.isPathLike('C:\\Users') && mentions.isPathLike('~/x') && mentions.isPathLike('src/a') && !mentions.isPathLike('formul'))
})

test('contexte : fichier texte, binaire, image, dossier, session, conversation, application, fenêtre', async () => {
  sessions.addMessage({ sessionId: 'sess-demo', role: 'user', kind: 'prompt', content: 'Ajoute la validation de l’email.' })
  sessions.addMessage({ sessionId: 'sess-demo', role: 'assistant', kind: 'turn', blocks: [{ type: 'text', text: 'Validation ajoutée dans form.js.' }] })
  conversations.addMessage({ id: 'c1', conversationId: 'conv-demo', role: 'user', content: 'Une tarte aux pommes ?' })
  conversations.addMessage({ id: 'c2', conversationId: 'conv-demo', role: 'assistant', content: '<think>…</think>Il faut 4 pommes.' })
  const r = await mentions.expand([
    { kind: 'file', value: path.join(proj, 'notes.md'), label: 'notes.md' },
    { kind: 'file', value: path.join(proj, 'data.bin'), label: 'data.bin' },
    { kind: 'file', value: path.join(proj, 'logo.png'), label: 'logo.png' },
    { kind: 'folder', value: proj, label: 'Projet Démo' },
    { kind: 'session', value: 'sess-demo', label: 'Refonte du formulaire' },
    { kind: 'conversation', value: 'conv-demo', label: 'Recette' },
    { kind: 'app', value: 'C:\\Apps\\Blender\\blender.exe', label: 'Blender' },
    { kind: 'window', label: 'main.rs — Visual Studio Code', app: 'Code.exe' },
    { kind: 'window', label: 'Réduite', app: 'x.exe', captured: false },
    { kind: 'inconnu', value: 'x' },
    { kind: 'file', value: path.join(proj, 'notes.md'), label: 'doublon' },
  ], { mode: 'code' })
  assert.equal(r.mentions.length, 9, 'type inconnu et doublon ignorés')
  assert.match(r.text, /^<mentions>\nThe user referenced these items with @/)
  assert.match(r.text, /<mentioned_file path="[^"]*notes\.md" lines="3">\n# Notes\nLe mot secret est girafe\./)
  assert.match(r.text, /data\.bin">\n\[Binary file, 5 bytes/)
  assert.match(r.text, /logo\.png">\n\[Image attached to this message\.\]/)
  assert.equal(r.images.length, 1)
  assert.match(r.images[0].dataUrl, /^data:image\/png;base64,/)
  assert.match(r.text, /<mentioned_folder path="[^"]*Projet Démo" entries="4">\nsrc\/\ndata\.bin/)
  assert.match(r.text, /<mentioned_session title="Refonte du formulaire"[\s\S]*Ajoute la validation[\s\S]*Validation ajoutée/)
  assert.match(r.text, /<mentioned_conversation title="Recette de la tarte">[\s\S]*\[assistant\] Il faut 4 pommes\./)
  assert.doesNotMatch(r.text, /<think>/)
  assert.match(r.text, /<mentioned_app name="Blender" launch="C:\\Apps\\Blender\\blender\.exe" \/>/)
  assert.match(r.text, /<mentioned_window title="main\.rs — Visual Studio Code" app="Code\.exe">\nA screenshot of this window is attached/)
  assert.match(r.text, /title="Réduite" app="x\.exe">\nThe window could not be captured/)

  // Mode code : un fichier du projet n'est pas recopié (le modèle le lit).
  const code = await mentions.expand([{ kind: 'file', value: path.join(proj, 'notes.md') }], { mode: 'code', root: proj })
  assert.match(code.text, /Project file: read it with the Read tool/)
  assert.doesNotMatch(code.text, /girafe/)
  // Image mentionnée : son chemin suit (donné au modèle avec les images jointes).
  assert.equal(r.images[0].path, path.join(proj, 'logo.png'))
  // Fichier joint dans la saisie : seulement son chemin, rien n'est lu, où qu'il soit.
  const joined = await mentions.expand([
    { kind: 'file', value: path.join(proj, 'notes.md'), label: 'notes.md', attached: true },
    { kind: 'file', value: path.join(proj, 'absent.pdf'), label: 'absent.pdf', attached: true },
  ], { mode: 'code', root: path.join(proj, 'src') })
  assert.match(joined.text, /<attached_file path="[^"]*notes\.md" bytes="\d+">\nThe user attached this file\. It stays where it is, at this path: read it with the Read tool/)
  assert.doesNotMatch(joined.text, /girafe/)
  assert.match(joined.text, /<attached_file path="[^"]*absent\.pdf">\n\[File not found\.\]/)
  assert.deepEqual(joined.images, [])
  assert.deepEqual((await mentions.expand([])).text, '')
  assert.match((await mentions.expand([{ kind: 'file', value: path.join(proj, 'absent.txt') }], { mode: 'code' })).text, /File not found/)
})

test('chat : fichiers et dossiers viennent du client, jamais du disque du serveur', async () => {
  const r = await mentions.expand([
    { kind: 'file', value: path.join(proj, 'notes.md'), label: 'notes.md', attached: true },
    { kind: 'file', value: path.join(proj, 'logo.png'), label: 'logo.png' },
    { kind: 'folder', value: 'D:\\Client\\Dossier', label: 'Dossier', listing: 'a.txt\nsous-dossier/' },
    { kind: 'folder', value: proj, label: 'Projet Démo' },
  ])
  assert.doesNotMatch(r.text, /girafe/, 'le contenu du fichier ne vient pas du disque')
  assert.equal(r.images.length, 0)
  assert.match(r.text, /<mentioned_file name="notes\.md">\n\[Attached to this message/)
  assert.match(r.text, /<mentioned_file name="logo\.png">\n\[The app could not send this file/)
  assert.match(r.text, /<mentioned_folder path="D:\\Client\\Dossier" entries="2">\na\.txt\nsous-dossier\//)
  assert.match(r.text, /Projet Démo">\n\[The app did not send this folder's listing/)
  assert.doesNotMatch(r.text, /data\.bin/, 'le dossier n\'est pas lu sur le disque')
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

async function readBody(req) {
  const chunks = []
  for await (const c of req) chunks.push(c)
  return JSON.parse(Buffer.concat(chunks).toString() || '{}')
}

function textReply(res, text) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream' })
  res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: text }, finish_reason: 'stop' }] })}\n\n`)
  res.end('data: [DONE]\n\n')
}

test('chat et Hector Code : contexte des mentions envoyé au modèle, texte affiché intact', async (t) => {
  const requests = []
  const url = await listen(t, async (req, res) => {
    if (req.method === 'GET') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: [{ id: 'test', state: 'loaded', loaded_context_length: 32768 }] }))
    }
    const body = await readBody(req)
    if (body.messages?.[0]?.content?.startsWith?.('Donne un titre')) return textReply(res, 'Titre')
    requests.push(body)
    textReply(res, 'Le mot est girafe.')
  })
  settings.saveSettings({ activeProviderId: 'lmstudio', activeModel: 'test', providers: [{ id: 'lmstudio', type: 'lmstudio', baseUrl: `${url}/v1`, enabled: true }] })
  const base = await listen(t, createApp())

  // Recherche par la route.
  const route = await (await fetch(`${base}/api/mentions?q=${encodeURIComponent('src/a')}&sessionId=sess-demo`)).json()
  assert.deepEqual(route.items.map((i) => i.label), ['app.js'])

  // Chat : le client envoie les octets du fichier mentionné, puis le message.
  conversations.createConversation({ id: 'chat-m' })
  const up = await (await fetch(`${base}/api/chat/uploads?name=notes.md`, { method: 'POST', headers: { 'Content-Type': 'application/octet-stream' }, body: fs.readFileSync(path.join(proj, 'notes.md')) })).json()
  const res = await fetch(`${base}/api/chat`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({
    conversationId: 'chat-m', userMessageId: 'u1', assistantMessageId: 'a1', providerId: 'lmstudio', model: 'test',
    userContent: 'Quel est le mot secret dans @notes.md ?',
    attachments: [{ upload: up.id, name: 'notes.md' }],
    mentions: [{ kind: 'file', value: path.join(proj, 'notes.md'), label: 'notes.md', attached: true }],
  }) })
  assert.match(await res.text(), /event: attachments\ndata: .*uploads\/notes\.md/)
  const sent = requests.at(-1).messages.at(-1)
  assert.equal(sent.role, 'user')
  assert.match(sent.content, /^Quel est le mot secret dans @notes\.md \?\n\n<attachments>[\s\S]*girafe[\s\S]*<mentions>[\s\S]*Attached to this message/)
  const stored = conversations.getConversation('chat-m').messages[0]
  assert.equal(stored.content, 'Quel est le mot secret dans @notes.md ?', 'la bulle garde le texte tapé')
  assert.deepEqual(stored.mentions.map((m) => [m.kind, m.label]), [['file', 'notes.md']])
  assert.deepEqual(stored.attachments.map((a) => [a.kind, a.path]), [['file', 'uploads/notes.md']])

  // Message suivant : le contexte de la mention reste dans l'historique du modèle.
  await (await fetch(`${base}/api/chat`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ conversationId: 'chat-m', userMessageId: 'u2', assistantMessageId: 'a2', providerId: 'lmstudio', model: 'test', userContent: 'Et en anglais ?' }) })).text()
  assert.match(JSON.stringify(requests.at(-1).messages), /girafe/)

  // Hector Code : texte affiché = texte tapé ; le modèle reçoit le contexte (dossier, session).
  const other = path.join(testDir, 'autre')
  fs.mkdirSync(other)
  const code = await fetch(`${base}/api/code/sessions`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ root: other }) })
  const sid = (await code.json()).id
  const turn = await fetch(`${base}/api/code/sessions/${sid}/turn`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({
    text: 'Reprends le travail de @session:"Refonte du formulaire"',
    mentions: [{ kind: 'session', value: 'sess-demo', label: 'Refonte du formulaire' }],
  }) })
  assert.equal(turn.status, 202)
  const require_ = require('../utils/code/runtime')
  await require_.waitIdle(sid, 15000)
  const msgs = sessions.listMessages(sid)
  assert.equal(msgs[0].display, 'Reprends le travail de @session:"Refonte du formulaire"')
  assert.match(msgs[0].content, /<mentioned_session title="Refonte du formulaire"/)
  assert.match(JSON.stringify(requests.at(-1).messages), /Validation ajoutée dans form\.js/)
})
