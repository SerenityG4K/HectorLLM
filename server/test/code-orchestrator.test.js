'use strict'

// Mode orchestrateur : serveur MCP (endpoints/codeOrchestrator.js) piloté par un vrai client
// MCP (SDK, transport Streamable HTTP), avec un faux LM Studio scripté.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-orchestrator-'))
process.env.HECTOR_DATA_DIR = dataDir
const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-orchestrator-work-'))

const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const { createApp } = require('../app')
const { Client } = require('@modelcontextprotocol/sdk/client/index.js')
const { StreamableHTTPClientTransport } = require('@modelcontextprotocol/sdk/client/streamableHttp.js')
const orchestratorLib = require('../utils/code/orchestrator')

after(() => {
  getDb().close()
  for (const dir of [dataDir, workDir]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    assert.ok(path.basename(resolved).startsWith('hector-orchestrator-'))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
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
  for await (const chunk of req) chunks.push(chunk)
  return JSON.parse(Buffer.concat(chunks).toString() || '{}')
}

function sseReply(res, ...chunks) {
  res.writeHead(200, { 'Content-Type': 'text/event-stream' })
  for (const chunk of chunks) res.write(`data: ${JSON.stringify(chunk)}\n\n`)
  res.end('data: [DONE]\n\n')
}

const textReply = (text) => (_body, _req, res) => sseReply(res,
  { choices: [{ delta: { content: text } }] },
  { choices: [{ delta: {}, finish_reason: 'stop' }] },
  { choices: [], usage: { prompt_tokens: 120, completion_tokens: 8, total_tokens: 128 } })

const toolReply = (name, args) => (_body, _req, res) => sseReply(res,
  { choices: [{ delta: { tool_calls: [{ index: 0, id: `call_${name}_${Math.random().toString(36).slice(2, 8)}`, function: { name, arguments: JSON.stringify(args) } }] } }] },
  { choices: [{ delta: {}, finish_reason: 'tool_calls' }] })

function hangingReply() {
  let reached
  const step = (_body, _req, res) => {
    res.writeHead(200, { 'Content-Type': 'text/event-stream' })
    res.write(': waiting\n\n')
    reached()
  }
  step.reached = new Promise((resolve) => { reached = resolve })
  return step
}

async function fakeModel(t) {
  const script = []
  const requests = []
  const url = await listen(t, async (req, res) => {
    if (req.method === 'GET' && req.url.startsWith('/api/v0/models')) {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: [{ id: 'test-model', state: 'loaded', loaded_context_length: 65536, /* 64k : voir code-engine.test.js (fakeProvider) */ max_context_length: 32768 }] }))
    }
    if (req.method === 'GET' && req.url.startsWith('/v1/models')) {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: [{ id: 'test-model' }] }))
    }
    if (req.method === 'POST' && req.url === '/v1/chat/completions') {
      const body = await readBody(req)
      const first = body.messages?.[0]
      if (first?.role === 'user' && typeof first.content === 'string' && first.content.startsWith('Donne un titre')) {
        return textReply('Projet test')(body, req, res)
      }
      requests.push(body)
      const step = script.shift() || textReply('OK.')
      return step(body, req, res)
    }
    res.writeHead(404).end()
  })
  settings.saveSettings({
    activeProviderId: 'lmstudio',
    activeModel: 'test-model',
    providers: [{ id: 'lmstudio', type: 'lmstudio', label: 'LM Studio', baseUrl: `${url}/v1`, enabled: true }],
  })
  return { script, requests }
}

async function startApp(t) {
  const base = await listen(t, createApp())
  return { base, url: `${base}/api/code/orchestrator/mcp` }
}

async function connect(t, url) {
  const client = new Client({ name: 'test-orchestrator', version: '1.0.0' })
  const transport = new StreamableHTTPClientTransport(new URL(url))
  await client.connect(transport)
  t.after(() => client.close().catch(() => {}))
  return client
}

const call = async (client, name, args = {}) => {
  const r = await client.callTool({ name, arguments: args })
  return { text: r.content.map((c) => c.text).join('\n'), isError: !!r.isError }
}

const setOrchestrator = (on) => settings.saveSettings({ code: { orchestrator: on } })

/** Réponse de l'utilisateur dans l'application (ce que l'orchestrateur ne peut pas faire). */
async function asUser(base, route, body, method = 'POST', patch = null) {
  const r = await fetch(`${base}/api/code${route}`, {
    method,
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch || body),
  })
  const text = await r.text()
  assert.equal(r.status, 200, `réponse de l'utilisateur refusée (${r.status}) : ${text}`)
}

test('désactivé par défaut : 403 et message clair ; /info donne l’adresse et la commande Claude Code', async (t) => {
  await fakeModel(t)
  const { base, url } = await startApp(t)
  setOrchestrator(false)
  const res = await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'initialize', params: { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'x', version: '1' } } }) })
  assert.equal(res.status, 403)
  assert.match((await res.json()).error.message, /désactivé/)
  const info = await (await fetch(`${base}/api/code/orchestrator/info`)).json()
  assert.equal(info.enabled, false)
  assert.match(info.url, /\/api\/code\/orchestrator\/mcp$/)
  assert.match(info.claudeCommand, /^claude mcp add --transport http hector http:\/\/127\.0\.0\.1:\d+\/api\/code\/orchestrator\/mcp$/)
})

test('session pilotée : création (dossier créé), message de l’orchestrateur, permission, transcription, lecture de fichier', async (t) => {
  const model = await fakeModel(t)
  const { base, url } = await startApp(t)
  setOrchestrator(true)
  const client = await connect(t, url)
  const names = (await client.listTools()).tools.map((x) => x.name).sort()
  assert.deepEqual(names, ['create_session', 'get_session', 'get_transcript', 'interrupt', 'list_models', 'list_sessions', 'read_file', 'respond', 'send_message', 'update_session', 'wait_for_turn'])

  const models = await call(client, 'list_models')
  assert.match(models.text, /Provider lmstudio \(LM Studio\) \[active\]/)
  assert.match(models.text, /- test-model \[active\]/)

  const root = path.join(workDir, 'projet-neuf')
  const created = await call(client, 'create_session', { root, title: 'Projet piloté', mode: 'default' })
  assert.equal(created.isError, false, created.text)
  assert.ok(fs.existsSync(root), 'dossier créé')
  const id = /Session created: (\S+)/.exec(created.text)[1]
  assert.match((await call(client, 'list_sessions')).text, new RegExp(`${id} · "Projet piloté" · idle`))

  // Le modèle écrit un fichier : permission demandée (mode par défaut) → rapport « en attente ».
  model.script.push(toolReply('Write', { file_path: path.join(root, 'hello.txt'), content: 'bonjour\n' }))
  model.script.push(textReply('Fichier hello.txt créé.'))
  const sent = await call(client, 'send_message', { session_id: id, text: 'Crée hello.txt avec « bonjour ».', author: 'Superviseur' })
  assert.equal(sent.isError, false, sent.text)
  assert.match(sent.text, /waiting for a permission decision/)
  assert.match(sent.text, /\[orchestrator \(Superviseur\)\] Crée hello\.txt/)
  const requestId = /WAITING FOR PERMISSION \(request_id (\S+)\)/.exec(sent.text)[1]
  assert.match(sent.text, /Write: .*hello\.txt/)

  // Message enregistré avec son genre et son auteur.
  const msgs = require('../models/codeSession').listMessages(id)
  assert.equal(msgs[0].kind, 'orchestrator')
  assert.equal(msgs[0].author, 'Superviseur')
  // Le rappel d'origine est persisté avec le message (le modèle le revoit à chaque rejeu) ;
  // l'interface, elle, affiche le texte tapé.
  assert.match(msgs[0].content, /did NOT come from the user/)
  assert.equal(msgs[0].display, 'Crée hello.txt avec « bonjour ».')

  // Pas de second message pendant une demande en attente.
  const busy = await call(client, 'send_message', { session_id: id, text: 'autre chose' })
  assert.equal(busy.isError, true)
  assert.match(busy.text, /waiting for a decision/)

  // Validation : celle de l'utilisateur seulement. L'orchestrateur ne peut que refuser.
  const refused = await call(client, 'respond', { session_id: id, request_id: requestId, decision: 'allow' })
  assert.equal(refused.isError, true)
  assert.match(refused.text, /Only the user can approve/)
  await asUser(base, `/sessions/${id}/respond`, { requestId, response: { decision: 'allow' } })
  // Le tour peut s'être achevé pendant la réponse de l'utilisateur : « idle » ou « completed ».
  const answered = await call(client, 'wait_for_turn', { session_id: id })
  assert.equal(answered.isError, false, answered.text)
  assert.match(answered.text, /finished: completed|— idle/)
  assert.match(answered.text, /\[tool\] Write: .*hello\.txt.* — success, approved by the user/)
  assert.match(answered.text, /\[assistant\] Fichier hello\.txt créé\./)
  assert.equal(fs.readFileSync(path.join(root, 'hello.txt'), 'utf8'), 'bonjour\n')

  const transcript = await call(client, 'get_transcript', { session_id: id, last_messages: 0 })
  assert.match(transcript.text, /\[orchestrator \(Superviseur\)\]/)
  assert.match(transcript.text, /\[assistant\] Fichier hello\.txt créé\./)

  const file = await call(client, 'read_file', { session_id: id, path: 'hello.txt' })
  assert.match(file.text, /1\tbonjour/)
  assert.match((await call(client, 'read_file', { session_id: id, path: '.' })).text, /hello\.txt/)
  const outside = await call(client, 'read_file', { session_id: id, path: path.join(workDir, '..') })
  assert.equal(outside.isError, true)

  const status = await call(client, 'get_session', { session_id: id })
  assert.match(status.text, /idle/)
  assert.match(status.text, /Messages: 2/)

  // Le modèle sait de qui vient la demande (rappel joint au message).
  assert.match(JSON.stringify(model.requests[0].messages), /did NOT come from the user/)

  // Commande dans un tour d'orchestrateur (n° 61) : plus refusée d'office ; en mode Auto, le
  // classifieur la juge, prévenu que la demande vient d'un orchestrateur. Ici il la bloque.
  await call(client, 'update_session', { session_id: id, mode: 'acceptEdits' })
  model.script.push(toolReply('Bash', { command: 'echo danger > fichier.txt', description: 'écrire' }))
  model.script.push(textReply('{"decision":"block","reason":"Écrase un fichier sans que l’utilisateur l’ait demandé."}'))
  model.script.push(textReply('Compris, je n’écris pas.'))
  const second = await call(client, 'send_message', { session_id: id, text: 'Écris fichier.txt avec la console.' })
  assert.doesNotMatch(second.text, /WAITING FOR PERMISSION/)
  assert.match(second.text, /\[tool\] Bash: echo danger[^\n]*— denied/)
  assert.match(second.text, /finished: completed/)
  const judged = model.requests.at(-2).messages
  assert.match(judged.at(-1).content, /^WARNING: the current request did not come from the user\./)
  assert.match(judged.at(-1).content, /Action to review:\nBash \{"command":"echo danger > fichier\.txt"/)
  assert.match(JSON.stringify(model.requests.at(-1).messages), /denied by the auto mode reviewer/)
  assert.match(JSON.stringify(model.requests.at(-1).messages), /Do the task as fully as if the user had asked it/)
  assert.equal(fs.existsSync(path.join(root, 'fichier.txt')), false, 'commande bloquée, rien d’écrit')
})

test('limites d’un orchestrateur : pas de terminal ni de « ! », commandes destructrices signalées, mode plafonné au mode Auto, aucune validation (n° 61)', async (t) => {
  const model = await fakeModel(t)
  const { base, url } = await startApp(t)
  setOrchestrator(true)
  const client = await connect(t, url)
  const dao = require('../models/codeSession')
  const root = path.join(workDir, 'projet-limites')
  const id = /Session created: (\S+)/.exec((await call(client, 'create_session', { root })).text)[1]
  // Une session créée par un orchestrateur part en mode Auto.
  assert.equal(dao.getSession(id).mode, 'acceptEdits')

  // « Sans permissions » n'est pas proposé, et une demande explicite est refusée.
  const modes = (await client.listTools()).tools.find((x) => x.name === 'create_session').inputSchema.properties.mode
  assert.deepEqual(modes.enum, ['default', 'acceptEdits', 'plan'])
  assert.equal((await call(client, 'update_session', { session_id: id, mode: 'bypassPermissions' })).isError, true)
  assert.equal(dao.getSession(id).mode, 'acceptEdits')

  // « ! » (commande passée telle quelle au shell, sans aucun contrôle) : refusé.
  const bang = await call(client, 'send_message', { session_id: id, text: '!echo coucou' })
  assert.equal(bang.isError, true)
  assert.match(bang.text, /ne peut pas lancer de commande « ! » \(elle passerait sans aucun contrôle\)/)

  // Même avec la session « Sans permissions » (choix de l'utilisateur), le mode d'un tour de
  // l'orchestrateur est plafonné au mode Auto. Commande destructrice : signalée et refusée
  // d'office (n° 66 : retenue pour un utilisateur absent, elle arrêtait le tour), le modèle
  // continue sans elle ; terminal refusé.
  await asUser(base, `/sessions/${id}`, {}, 'PATCH', { mode: 'bypassPermissions' })
  assert.equal(dao.getSession(id).mode, 'bypassPermissions')
  fs.writeFileSync(path.join(root, 'garder.txt'), 'à garder\n')
  model.script.push(toolReply('Bash', { command: 'rm -rf .', description: 'ménage' }))
  model.script.push(toolReply('TerminalRun', { command: 'npm test' }))
  model.script.push(toolReply('Write', { file_path: path.join(root, 'note.txt'), content: 'ok\n' }))
  model.script.push(textReply('Terminé sans ménage.'))
  const turn = await call(client, 'send_message', { session_id: id, text: 'Fais le ménage puis écris note.txt.' })
  assert.doesNotMatch(turn.text, /WAITING FOR PERMISSION/)
  assert.match(turn.text, /finished: completed/)
  assert.match(turn.text, /\[tool\] Bash: rm -rf \.[^\n]*— denied \[flagged destructive: [^\]]+; refused at once: only the user can run it\]/)
  assert.match(JSON.stringify(model.requests.at(-3).messages), /this command is destructive or hard to undo/)
  assert.match(turn.text, /\[tool\] TerminalRun[^\n]*— denied/)
  assert.equal(fs.readFileSync(path.join(root, 'garder.txt'), 'utf8'), 'à garder\n', 'rien supprimé')
  // Les écritures dans le projet passent (mode Auto).
  assert.match(turn.text, /\[tool\] Write: [^\n]*note\.txt[^\n]*— success/)
  assert.equal(fs.readFileSync(path.join(root, 'note.txt'), 'utf8'), 'ok\n')
  // Le bloc garde la marque (fil de l'appli).
  const flagged = dao.listMessages(id).flatMap((m) => m.blocks || []).find((b) => b.name === 'Bash')
  assert.equal(flagged.flagged?.kind, 'destructive')

  // En-tête Host étranger (page web dont le domaine résout vers 127.0.0.1) : refusé avant
  // tout (fetch réécrit Host, d'où la requête http brute).
  const port = new URL(base).port
  const hostStatus = (host) => new Promise((resolve, reject) => {
    const r = http.request({ host: '127.0.0.1', port, method: 'POST', path: '/api/code/orchestrator/mcp', headers: { Host: host, 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream' } }, (res) => {
      res.resume()
      resolve(res.statusCode)
    })
    r.on('error', reject)
    r.end(JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list' }))
  })
  assert.equal(await hostStatus('evil.example.com'), 403)
  assert.equal(await hostStatus(`127.0.0.1:${port}`), 200)

  // Une commande « / » envoyée par l'orchestrateur reste un tour d'orchestrateur : une commande
  // en lecture seule passe, une suppression est signalée et refusée.
  model.script.push(toolReply('Bash', { command: 'git status', description: 'état' }))
  model.script.push(toolReply('Bash', { command: 'rm garder.txt', description: 'ménage' }))
  model.script.push(textReply('Rien à faire.'))
  const slash = await call(client, 'send_message', { session_id: id, text: '/review' })
  assert.match(slash.text, /\[tool\] Bash: git status — (success|exit \d+)/, 'exécutée (dossier sans dépôt : code 128)')
  assert.match(slash.text, /\[tool\] Bash: rm garder\.txt — denied \[flagged destructive: suppression \(« rm garder\.txt »\); refused at once: only the user can run it\]/)
  assert.equal(fs.readFileSync(path.join(root, 'garder.txt'), 'utf8'), 'à garder\n')

  // Attente d'un appel plafonnée (n° 70) : Claude Code coupe un appel d'outil MCP à 60 s.
  assert.equal(orchestratorLib.CALL_WAIT_S, 55)
  const waitSchema = (await client.listTools()).tools.find((x) => x.name === 'wait_for_turn').inputSchema.properties.timeout_seconds
  assert.match(waitSchema.description, /at most 55 per call: MCP clients commonly abort a call after 60 s/)
  assert.equal(waitSchema.maximum, orchestratorLib.MAX_WAIT_S, 'une valeur plus grande reste acceptée')
})

test('attente, interruption, mode, commandes et /clear par l’orchestrateur', async (t) => {
  const model = await fakeModel(t)
  const { url } = await startApp(t)
  setOrchestrator(true)
  const client = await connect(t, url)
  const root = path.join(workDir, 'projet-2')
  const id = /Session created: (\S+)/.exec((await call(client, 'create_session', { root })).text)[1]

  const updated = await call(client, 'update_session', { session_id: id, mode: 'acceptEdits', title: 'Renommée' })
  assert.match(updated.text, /"Renommée" · idle .* mode acceptEdits/)

  // wait=false puis wait_for_turn ; interruption d'un tour qui ne finit pas.
  const hang = hangingReply()
  model.script.push(hang)
  const started = await call(client, 'send_message', { session_id: id, text: 'Tâche longue', wait: false })
  assert.match(started.text, /Turn started/)
  await hang.reached
  const pending = await call(client, 'wait_for_turn', { session_id: id, timeout_seconds: 1 })
  assert.match(pending.text, /still running/)
  // N° 70 : une attente demandée plus longue que le plafond rend la main au plafond.
  const t0 = Date.now()
  const capped = await orchestratorLib.waitForTurn(id, { timeoutS: 1500, capS: 1 })
  assert.equal(capped.state, 'timeout')
  assert.ok(Date.now() - t0 < 5000, `rendu au plafond : ${Date.now() - t0} ms`)
  assert.match((await call(client, 'interrupt', { session_id: id })).text, /Turn interrupted/)
  const after = await call(client, 'wait_for_turn', { session_id: id, timeout_seconds: 5 })
  assert.match(after.text, /idle/)

  // Commande d'information : renvoyée telle quelle, sans tour.
  const help = await call(client, 'send_message', { session_id: id, text: '/help' })
  assert.match(help.text, /\/clear/)

  // /clear : la session est vidée.
  const cleared = await call(client, 'send_message', { session_id: id, text: '/clear' })
  assert.match(cleared.text, /Session cleared/)
  assert.equal(require('../models/codeSession').listMessages(id).length, 0)

  const unknown = await call(client, 'send_message', { session_id: 'nope', text: 'x' })
  assert.equal(unknown.isError, true)
  assert.match(unknown.text, /Session introuvable|Session not found/)
})

// --- Essais Qwen4 du 14 déc. 2026 (docs/essais-qwen4-2026-12-14.md) -----------------------

test('option « accepter les modifications » choisie par l’utilisateur, commande sur plusieurs lignes refusée au tour de l’orchestrateur, plan refusé puis approuvé par l’utilisateur (n° 1, 2, 13, 14, 12)', async (t) => {
  const model = await fakeModel(t)
  const { base, url } = await startApp(t)
  setOrchestrator(true)
  const client = await connect(t, url)
  const root = path.join(workDir, 'projet-qwen4')
  // Mode Normal demandé (le défaut d'un orchestrateur est le mode Auto) : l'écriture demande
  // alors l'accord de l'utilisateur, avec l'option « passer la session en mode Auto ».
  const id = /Session created: (\S+)/.exec((await call(client, 'create_session', { root, mode: 'default' })).text)[1]
  const dao = require('../models/codeSession')

  // Edit dans le projet : suggestion de mode (plus de « rule "undefined" »), choisie par respond.
  model.script.push(toolReply('Write', { file_path: path.join(root, 'a.txt'), content: 'a\n' }))
  model.script.push(textReply('Écrit.'))
  const sent = await call(client, 'send_message', { session_id: id, text: 'Crée a.txt.' })
  assert.doesNotMatch(sent.text, /undefined/)
  assert.match(sent.text, /option: allow and switch the session to mode "acceptEdits"/)
  const rid = /request_id (\S+)\)/.exec(sent.text)[1]
  // L'option est proposée à l'utilisateur, qui seul peut la choisir.
  const refused = await call(client, 'respond', { session_id: id, request_id: rid, decision: 'allow', mode: 'acceptEdits' })
  assert.equal(refused.isError, true)
  assert.match(refused.text, /Only the user can approve/)
  await asUser(base, `/sessions/${id}/respond`, { requestId: rid, response: { decision: 'allow', mode: 'acceptEdits' } })
  const ok = await call(client, 'wait_for_turn', { session_id: id })
  assert.match(ok.text, /finished: completed|— idle/)
  assert.equal(dao.getSession(id).mode, 'acceptEdits')
  // Rien de nouveau depuis le dernier rapport de ce tour.
  const again = await call(client, 'wait_for_turn', { session_id: id, new_only: true })
  assert.match(again.text, /nothing new since the last report/)

  // Script Python en heredoc : les lignes restent lisibles dans le rapport. En mode Normal, la
  // commande d'un tour d'orchestrateur demande l'accord comme toute commande (n° 61) ;
  // l'orchestrateur peut la refuser.
  await call(client, 'update_session', { session_id: id, mode: 'default' })
  model.script.push(toolReply('Bash', { command: "python - <<'EOF'\nimport json\nprint(json.dumps({'a': 1}))\nEOF", description: 'analyse' }))
  model.script.push(textReply('Analyse abandonnée.'))
  const script = await call(client, 'send_message', { session_id: id, text: 'Analyse.' })
  assert.match(script.text, /WAITING FOR PERMISSION/)
  const sid2 = /request_id (\S+)\)/.exec(script.text)[1]
  await call(client, 'respond', { session_id: id, request_id: sid2, decision: 'deny', feedback: 'Pas maintenant.' })
  const scriptDone = await call(client, 'wait_for_turn', { session_id: id })
  assert.match(scriptDone.text, /\[tool\] Bash: python - <<'EOF' ⏎ — denied by the orchestrator \(feedback: Pas maintenant\.\)\n\s+│ import json\n\s+│ print\(json\.dumps/)

  // Plan : passage en plan depuis acceptEdits, approbation avec un commentaire et sans mode.
  await call(client, 'update_session', { session_id: id, mode: 'acceptEdits' })
  assert.match((await call(client, 'update_session', { session_id: id, mode: 'plan' })).text, /mode plan/)
  model.script.push(toolReply('ExitPlanMode', { plan: '1. Ajouter la garde' }))
  model.script.push(textReply('Je commence.'))
  const plan = await call(client, 'send_message', { session_id: id, text: 'Prévois la garde.' })
  assert.match(plan.text, /WAITING FOR PLAN APPROVAL/)
  assert.match(plan.text, /given to the model even when approving/)
  const pid = /request_id (\S+)\)/.exec(plan.text)[1]
  // Approuver est au seul utilisateur ; l'orchestrateur peut refuser avec un commentaire.
  const bad = await call(client, 'respond', { session_id: id, request_id: pid, approved: true })
  assert.equal(bad.isError, true)
  assert.match(bad.text, /Only the user can approve/)
  await asUser(base, `/sessions/${id}/respond`, { requestId: pid, response: { approved: true, feedback: 'un livre gardé ne doit pas s’afficher dispo' } })
  const approved = await call(client, 'wait_for_turn', { session_id: id })
  assert.match(approved.text, /finished: completed|— idle/)
  assert.equal(dao.getSession(id).mode, 'acceptEdits', 'mode d’avant le plan rétabli')
  assert.match(JSON.stringify(model.requests.at(-1).messages), /un livre gardé ne doit pas s’afficher dispo/)
})

test('rapports : délai par défaut sous la minute, résumé de compaction entier en full, lignes nouvelles, écriture en cours (n° 11, 12, 15, 16)', () => {
  const orchestrator = require('../utils/code/orchestrator')
  const runtime = require('../utils/code/runtime')
  assert.ok(orchestrator.DEFAULT_WAIT_S < 60, 'les clients MCP coupent vers 60 s')
  const { messageLines, newLines } = orchestrator._internal
  const summary = `## Objective\n- Corriger la bibliothèque\n${'détail '.repeat(100)}\n## Next\n- tester`
  assert.equal(typeof messageLines, 'function')
  const dao = require('../models/codeSession')
  const sid = `orch-unit-${Date.now()}`
  dao.createSession({ id: sid, root: workDir, mode: 'default' })
  dao.addMessage({ sessionId: sid, id: `m-${sid}`, role: 'system', kind: 'compact', content: summary })
  assert.match(orchestrator.transcript(sid, { detail: 'full' }), /## Next\n- tester/)
  assert.doesNotMatch(orchestrator.transcript(sid, { detail: 'brief' }), /## Next\n/)
  assert.deepEqual(newLines(['a', 'b', 'b'], ['a', 'b', 'b', 'b', 'c']), ['b', 'c'])
  // Appel d'outil en cours d'écriture : visible dans le rapport.
  const run = runtime.startRun(sid, { kind: 'prompt' })
  try {
    run.emit({ type: 'tool_input_progress', messageId: 'x', name: 'Write', chars: 12345 })
    assert.match(orchestrator.turnReport(sid), /\[in progress\] the model is writing a Write call \(12345 characters so far/)
    run.emit({ type: 'tool_start', messageId: 'x', block: { type: 'tool', id: 'c', name: 'Write', status: 'running' } })
    assert.doesNotMatch(orchestrator.turnReport(sid), /in progress/)
  } finally {
    run.finish({ status: 'completed' })
  }
})

test('tour automatique juste après la fin d’un tour : send_message attend un peu puis dit ce qui tourne (n° 17)', async (t) => {
  await fakeModel(t)
  const { url } = await startApp(t)
  setOrchestrator(true)
  const client = await connect(t, url)
  const runtime = require('../utils/code/runtime')
  const id = /Session created: (\S+)/.exec((await call(client, 'create_session', { root: path.join(workDir, 'projet-17') })).text)[1]
  // Tour bref (fin pendant la courte attente) : le message passe.
  const brief = runtime.startRun(id, { kind: 'notification' })
  setTimeout(() => brief.finish({ status: 'completed' }), 300)
  const ok = await call(client, 'send_message', { session_id: id, text: 'Bonjour', wait: false })
  assert.equal(ok.isError, false, ok.text)
  await runtime.waitIdle(id, 5000)
  // Tour qui dure : refus explicite (genre du tour, depuis quand).
  const long = runtime.startRun(id, { kind: 'notification' })
  t.after(() => long.finish({ status: 'completed' }))
  const busy = await call(client, 'send_message', { session_id: id, text: 'Encore' })
  assert.equal(busy.isError, true)
  assert.match(busy.text, /already running in this session \(started automatically by a background task notification\), started \d+ s ago/)
})

test('rapport : une commande sortie avec un code non nul n’est pas « success » (n° 19)', () => {
  const orchestrator = require('../utils/code/orchestrator')
  const { toolStatus } = orchestrator._internal
  assert.equal(toolStatus({ name: 'Bash', status: 'success', display: { exitCode: 1 } }), 'exit 1')
  assert.equal(toolStatus({ name: 'Bash', status: 'success', display: { exitCode: 0 } }), 'success')
  assert.equal(toolStatus({ name: 'PowerShell', status: 'success', display: { exitCode: null, timedOut: true } }), 'timed out')
  // Bloc sans résultat structuré : la ligne « Exit code: N » ajoutée par l'outil.
  assert.equal(toolStatus({ name: 'Bash', status: 'success', output: 'Traceback (most recent call last):\n  …\n\nExit code: 2' }), 'exit 2')
  assert.equal(toolStatus({ name: 'Bash', status: 'denied', display: { exitCode: 1 } }), 'denied')
  assert.equal(toolStatus({ name: 'Read', status: 'success', output: 'Exit code: 3' }), 'success')
  const dao = require('../models/codeSession')
  const sid = `orch-exit-${Date.now()}`
  dao.createSession({ id: sid, root: workDir, mode: 'default' })
  dao.addMessage({
    sessionId: sid, id: `m-${sid}`, role: 'assistant', kind: 'turn', content: '',
    blocks: [
      { type: 'tool', id: 'c1', name: 'Bash', input: { command: 'node --test test/' }, status: 'success', output: '✖ 1 failing\n\nExit code: 1', display: { command: 'node --test test/', exitCode: 1 } },
      { type: 'tool', id: 'c2', name: 'Bash', input: { command: 'ls' }, status: 'success', output: 'a.js', display: { command: 'ls', exitCode: 0 } },
    ],
  })
  const text = orchestrator.transcript(sid, { detail: 'brief' })
  assert.match(text, /\[tool\] Bash: node --test test\/ — exit 1/)
  assert.match(text, /\[tool\] Bash: ls — success/)
})

test('rapport : le modèle qui lit le contexte ou réfléchit longtemps n’est plus muet (n° 28)', () => {
  const orchestrator = require('../utils/code/orchestrator')
  const runtime = require('../utils/code/runtime')
  const dao = require('../models/codeSession')
  const sid = `orch-think-${Date.now()}`
  dao.createSession({ id: sid, root: workDir, mode: 'default' })
  const run = runtime.startRun(sid, { kind: 'prompt' })
  try {
    // Appel lancé, rien reçu : le modèle lit le contexte.
    run.emit({ type: 'model_call_start', messageId: 'a' })
    assert.match(orchestrator.turnReport(sid), /\[in progress\] waiting for the model's first output \(\d+ s: it is reading the context\)/)
    // Réflexion en cours (jetons <think> découpés comme ceux d'un vrai flux).
    run.emit({ type: 'token', messageId: 'a', text: '<think>' })
    run.emit({ type: 'token', messageId: 'a', text: 'Je regarde la ' })
    run.emit({ type: 'token', messageId: 'a', text: 'page.' })
    run.thinking.since -= 95000
    assert.match(orchestrator.turnReport(sid), /\[in progress\] the model is thinking \(9[5-6] s, 19 characters of reasoning so far\)/)
    assert.doesNotMatch(orchestrator.turnReport(sid), /reading the context/)
    // Fin de la réflexion : plus de ligne « thinking ».
    run.emit({ type: 'token', messageId: 'a', text: 'Fini.</think>Voici' })
    assert.doesNotMatch(orchestrator.turnReport(sid), /in progress/)
    // Une réflexion ouverte puis un appel d'outil en écriture : c'est l'appel qui est signalé.
    run.emit({ type: 'model_call_start', messageId: 'b' })
    run.emit({ type: 'token', messageId: 'b', text: '<think>x' })
    run.emit({ type: 'tool_input_progress', messageId: 'b', name: 'BrowserResize', chars: 40 })
    assert.match(orchestrator.turnReport(sid), /the model is writing a BrowserResize call/)
    run.emit({ type: 'tool_start', messageId: 'b', block: { type: 'tool', id: 'c', name: 'BrowserResize', status: 'running' } })
    assert.doesNotMatch(orchestrator.turnReport(sid), /in progress/)
    // Jetons d'un sous-agent (parentId) : ignorés.
    run.emit({ type: 'token', messageId: 'b', parentId: 'p', text: '<think>sous-agent' })
    assert.equal(run.thinking, null)
  } finally {
    run.finish({ status: 'completed' })
  }
})

test('rapport : un résumé en cours (/compact) n’est plus muet (n° 53)', () => {
  const orchestrator = require('../utils/code/orchestrator')
  const runtime = require('../utils/code/runtime')
  const dao = require('../models/codeSession')
  const sid = `orch-compact-${Date.now()}`
  dao.createSession({ id: sid, root: workDir, mode: 'default' })
  const run = runtime.startRun(sid, { kind: 'compact' })
  try {
    run.emit({ type: 'compact_progress', step: 'summary', attempt: 0, since: Date.now() - 125000, chars: 0, reasoning: 0 })
    assert.match(orchestrator.turnReport(sid), /\[in progress\] summarizing the conversation \(compaction\): waiting for the model's first output \(12[5-6] s: it is reading the conversation\)/)
    run.emit({ type: 'compact_progress', step: 'summary', attempt: 0, since: Date.now() - 1225000, chars: 5400, reasoning: 3100 })
    assert.match(orchestrator.turnReport(sid), /\[in progress\] summarizing the conversation \(compaction\): 122[5-6] s, 5400 characters received \(3100 of reasoning\)/)
    run.emit({ type: 'compact_progress', step: 'retry', attempt: 0, since: Date.now(), chars: 800, reasoning: 0 })
    assert.match(orchestrator.turnReport(sid), /\[in progress\] rewriting the summary without the values it could not find in the conversation: \d+ s, 800 characters received$/m)
    // Résumé arrêté : plus de ligne ; l'appel suivant du modèle reprend le suivi ordinaire.
    run.emit({ type: 'compact', message: { id: 'c', role: 'system', kind: 'compact', content: 'Résumé.', createdAt: Date.now() }, auto: false })
    assert.doesNotMatch(orchestrator.turnReport(sid), /in progress/)
    run.emit({ type: 'compact_progress', step: 'summary', since: Date.now(), chars: 10 })
    run.emit({ type: 'model_call_start', messageId: 'a' })
    assert.match(orchestrator.turnReport(sid), /reading the context\)/)
  } finally {
    run.finish({ status: 'completed' })
  }
})

test('rapport : une page ouverte en erreur HTTP s’affiche « — HTTP 404 » (n° 29)', () => {
  const orchestrator = require('../utils/code/orchestrator')
  const { toolStatus } = orchestrator._internal
  assert.equal(toolStatus({ name: 'BrowserNavigate', status: 'success', display: { status: 404, url: 'http://localhost:5173/x' } }), 'HTTP 404')
  assert.equal(toolStatus({ name: 'BrowserNavigate', status: 'success', display: { status: 500 } }), 'HTTP 500')
  assert.equal(toolStatus({ name: 'BrowserNavigate', status: 'success', display: { status: 200 } }), 'success')
  assert.equal(toolStatus({ name: 'BrowserNavigate', status: 'success', display: { status: null } }), 'success')
  assert.equal(toolStatus({ name: 'BrowserNavigate', status: 'error', display: { status: 404 } }), 'error')
  const dao = require('../models/codeSession')
  const sid = `orch-http-${Date.now()}`
  dao.createSession({ id: sid, root: workDir, mode: 'default' })
  dao.addMessage({
    sessionId: sid, id: `m-${sid}`, role: 'assistant', kind: 'turn', content: '',
    blocks: [{ type: 'tool', id: 'n1', name: 'BrowserNavigate', input: { url: 'http://localhost:5173/absent' }, status: 'success', output: 'Opened http://localhost:5173/absent (HTTP 404) — "Not Found".', display: { tabId: 't1', action: 'goto', url: 'http://localhost:5173/absent', finalUrl: 'http://localhost:5173/absent', title: 'Not Found', status: 404, loading: false, backend: 'pane' } }],
  })
  assert.match(orchestrator.transcript(sid, { detail: 'brief' }), /\[tool\] BrowserNavigate: http:\/\/localhost:5173\/absent — HTTP 404/)
})

test('rapport : après un changement de modèle, la taille de contexte du modèle actuel (n° 49)', () => {
  const orchestrator = require('../utils/code/orchestrator')
  const runtime = require('../utils/code/runtime')
  const dao = require('../models/codeSession')
  const sid = `orch-ctx-${Date.now()}`
  dao.createSession({ id: sid, root: workDir, mode: 'default', providerId: 'lmstudio', model: 'qwen/qwen4-35b-a3b' })
  // Dernière mesure : un tour de Sonnet (1 000 000 de jetons de contexte).
  runtime.emit(sid, { type: 'usage', promptTokens: 36202, completionTokens: 10, totalTokens: 36212, contextLength: 1000000, model: 'claude-sonnet-5-5' })
  const after = orchestrator.turnReport(sid, { contextLength: 131072 })
  assert.match(after, /context 36202 \/ 131072 tokens · mode default · model qwen\/qwen4-35b-a3b/)
  // Mesure du modèle actuel : sa propre taille.
  runtime.emit(sid, { type: 'usage', promptTokens: 40000, completionTokens: 10, totalTokens: 40010, contextLength: 131072, model: 'qwen/qwen4-35b-a3b' })
  assert.match(orchestrator.turnReport(sid, { contextLength: 999 }), /context 40000 \/ 131072 tokens/)
  // Mesure sans modèle (d'avant ce changement) : gardée telle quelle.
  runtime.emit(sid, { type: 'usage', promptTokens: 41000, completionTokens: 10, totalTokens: 41010, contextLength: 65536 })
  assert.match(orchestrator.turnReport(sid, { contextLength: 131072 }), /context 41000 \/ 65536 tokens/)
})

test('rapport complet : consigne envoyée à un sous-agent et message d’un SendMessage (n° 50)', () => {
  const orchestrator = require('../utils/code/orchestrator')
  const dao = require('../models/codeSession')
  const sid = `orch-agents-${Date.now()}`
  dao.createSession({ id: sid, root: workDir, mode: 'default' })
  dao.addMessage({
    sessionId: sid, id: `m-${sid}`, role: 'assistant', kind: 'turn', content: '',
    blocks: [
      { type: 'tool', id: 'g1', name: 'Agent', input: { description: 'Lire a.txt', prompt: 'Lis a.txt\npuis résume-le.' }, status: 'success', output: 'Résumé : A.\n\nagentId: agent_1', display: { agentId: 'agent_1' } },
      { type: 'tool', id: 'g2', name: 'SendMessage', input: { to: 'agent_1', message: 'Et b.txt ?' }, status: 'success', output: 'b.txt est vide.', display: { agentId: 'agent_1' } },
    ],
  })
  const full = orchestrator.transcript(sid, { detail: 'full' })
  assert.match(full, /\[tool\] Agent: Lire a\.txt — success\n {4}prompt:\n {4}│ Lis a\.txt\n {4}│ puis résume-le\.\n {4}report:\n {4}Résumé : A\./)
  assert.match(full, /\[tool\] SendMessage: [^\n]*— success\n {4}message:\n {4}│ Et b\.txt \?\n {4}reply:\n {4}b\.txt est vide\./)
  assert.doesNotMatch(orchestrator.transcript(sid, { detail: 'brief' }), /prompt:/, 'détail complet seulement')
})

test('rapport : une autorisation sans l’utilisateur s’affiche avec sa raison (n° 41)', () => {
  const orchestrator = require('../utils/code/orchestrator')
  const { approvalNote } = orchestrator._internal
  const reason = 'The user asked for the tests to be run, and `npm test` runs only inside the project.'
  assert.equal(approvalNote({ status: 'success', autoApproved: { mode: 'acceptEdits', by: 'classifier', reason } }), `auto-approved by the Auto mode classifier: ${reason}`)
  assert.equal(approvalNote({ status: 'success', autoApproved: { mode: 'acceptEdits', by: 'classifier' } }), 'auto-approved by the Auto mode classifier')
  // Verdict vérifié par le second modèle (code.autoModeVerifierModel).
  assert.equal(approvalNote({ status: 'success', autoApproved: { mode: 'acceptEdits', by: 'classifier', reason: 'Tests demandés.', verifier: { reason: 'Lance seulement les tests.' } } }),
    'auto-approved by the Auto mode classifier: Tests demandés. (confirmed by the verifier model: Lance seulement les tests.)')
  assert.equal(approvalNote({ status: 'success', autoApproved: { mode: 'acceptEdits', by: 'classifier', reason: 'Tests demandés.', verifier: {} } }),
    'auto-approved by the Auto mode classifier: Tests demandés. (confirmed by the verifier model)')
  assert.equal(approvalNote({ status: 'success', autoApproved: { mode: 'bypassPermissions', by: 'mode' } }), 'approved automatically when the session switched to bypassPermissions mode')
  assert.equal(approvalNote({ status: 'success' }), '')
  // n° 46 : décision de l'utilisateur (ou de l'orchestrateur) gardée sur le bloc.
  assert.equal(approvalNote({ status: 'success', permission: { by: 'user', decision: 'allow' } }), 'approved by the user')
  assert.equal(approvalNote({ status: 'success', permission: { by: 'user', decision: 'allow', rule: 'Bash(npm test:*)', scope: 'project', mode: 'acceptEdits' } }), 'approved by the user (rule Bash(npm test:*) kept for the project; session switched to Auto (acceptEdits) mode)')
  assert.equal(approvalNote({ status: 'denied', permission: { by: 'orchestrator', decision: 'deny', feedback: 'Pas ça.' } }), 'denied by the orchestrator (feedback: Pas ça.)')
  const dao = require('../models/codeSession')
  const sid = `orch-auto-${Date.now()}`
  dao.createSession({ id: sid, root: workDir, mode: 'acceptEdits' })
  dao.addMessage({
    sessionId: sid, id: `m-${sid}`, role: 'assistant', kind: 'turn', content: '',
    blocks: [
      { type: 'tool', id: 'b1', name: 'Bash', input: { command: 'npm test' }, status: 'success', output: 'ok', display: { exitCode: 0 }, autoApproved: { mode: 'acceptEdits', by: 'classifier', reason } },
      { type: 'tool', id: 'b2', name: 'Bash', input: { command: 'npm run lint' }, status: 'success', output: 'Exit code: 2', display: { exitCode: 2 }, autoApproved: { mode: 'acceptEdits', by: 'classifier', reason: 'Lint du projet.' } },
    ],
  })
  const text = orchestrator.transcript(sid, { detail: 'brief' })
  assert.ok(text.includes(`[tool] Bash: npm test — success, auto-approved by the Auto mode classifier: ${reason}`), text)
  assert.ok(text.includes('[tool] Bash: npm run lint — exit 2, auto-approved by the Auto mode classifier: Lint du projet.'), text)
})

test('rapport : un appel refusé d’office après un refus commenté du même lot est signalé (n° 23)', () => {
  const orchestrator = require('../utils/code/orchestrator')
  const { toolStatus } = orchestrator._internal
  assert.equal(toolStatus({ name: 'Glob', status: 'denied', afterReject: 'Glob' }), 'denied without asking (Glob rejected earlier in the batch)')
  assert.equal(toolStatus({ name: 'Glob', status: 'denied' }), 'denied')
  const dao = require('../models/codeSession')
  const sid = `orch-batch-${Date.now()}`
  dao.createSession({ id: sid, root: workDir, mode: 'default' })
  dao.addMessage({
    sessionId: sid, id: `m-${sid}`, role: 'assistant', kind: 'turn', content: '',
    blocks: [
      { type: 'tool', id: 'g1', name: 'Glob', input: { pattern: '**/[vV]erif*.py', path: 'C:/Users/u/Documents' }, status: 'denied', output: "The user doesn't want to proceed with this tool use. …\nThe user provided the following feedback: Non, ne fouille pas tous mes documents." },
      { type: 'tool', id: 'g2', name: 'Glob', input: { pattern: '**/verif.py', path: 'C:/Users/u' }, status: 'denied', output: 'This tool use was NOT executed and the user was not asked: …', error: 'Refusé sans demander : l’appel Glob précédent du même lot a été refusé (« Non, ne fouille pas tous mes documents. »).', afterReject: 'Glob' },
    ],
  })
  const text = orchestrator.transcript(sid, { detail: 'brief' })
  assert.match(text, /\[tool\] Glob: \*\*\/\[vV\]erif\*\.py in C:\/Users\/u\/Documents — denied\n\s+The user doesn't want to proceed[\s\S]*Non, ne fouille pas/)
  assert.match(text, /\[tool\] Glob: \*\*\/verif\.py in C:\/Users\/u — denied without asking \(Glob rejected earlier in the batch\)\n\s+error: Refusé sans demander : l’appel Glob précédent du même lot a été refusé \(« Non, ne fouille pas tous mes documents\. »\)\./)
})
