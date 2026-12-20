'use strict'

// Serveurs MCP de Hector Code : configuration (réglages, .mcp.json, ${VAR}), pool de
// connexions (stdio et HTTP, repli SSE), outils dynamiques mcp__serveur__outil, ressources,
// permissions, tour complet du moteur (ToolSearch puis appel MCP), routes et /mcp.
// Le faux serveur (fixtures/fake-mcp-server.js) tourne en vrai processus stdio.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const crypto = require('node:crypto')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-mcp-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb } = require('../utils/database')
const settingsStore = require('../models/setting')
const sessions = require('../models/codeSession')
const engine = require('../utils/code/engine')
const registry = require('../utils/code/tools')
const permissions = require('../utils/code/permissions')
const commands = require('../utils/code/commands')
const { samePath, normalizeInputPath } = require('../utils/code/paths')
const mcp = require('../utils/code/mcp')
const mcpTools = require('../utils/code/tools/mcp')
const { createFakeServer, LONG_NAME } = require('./fixtures/fake-mcp-server')

const FIXTURE = path.join(__dirname, 'fixtures', 'fake-mcp-server.js')
const isWin = process.platform === 'win32'
const dirs = []
const httpServers = []

after(async () => {
  await mcp.closeAll()
  for (const s of httpServers) { try { s.closeAllConnections?.(); s.close() } catch { /* déjà fermé */ } }
  try { getDb().close() } catch { /* noop */ }
  for (const dir of [testDir, ...dirs]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

// --- Outillage ------------------------------------------------------------------------------

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

function tmp(prefix = 'hector-mcp-proj-') {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), prefix))
  dirs.push(d)
  return d
}

function fakeServer(name = 'fake', extra = {}) {
  return { name, type: 'stdio', command: process.execPath, args: [FIXTURE], env: {}, enabled: true, ...extra }
}

function settingsWith(code = {}) {
  const s = settingsStore.defaults()
  s.code = { ...s.code, ...code }
  return s
}

async function load(settings, root, { sessionId = 'sess-load' } = {}) {
  const notices = []
  const tools = await mcpTools.loadDynamicTools({ settings, projectRoot: root, sessionId, notice: (level, text) => notices.push({ level, text }) })
  return { tools, notices, byName: Object.fromEntries(tools.map((t) => [t.name, t])) }
}

function isAlive(pid) {
  try { process.kill(pid, 0); return true } catch (err) { return err.code === 'EPERM' }
}

async function waitFor(fn, ms = 8000) {
  const end = Date.now() + ms
  while (Date.now() < end) {
    if (await fn()) return true
    await sleep(50)
  }
  return false
}

function connOf(name, source = 'user') {
  return [...mcp._pool.values()].find((c) => c.name === name && c.source === source) || null
}

async function dropServer(name, source = 'user') {
  for (const [key, conn] of [...mcp._pool]) {
    if (conn.name === name && conn.source === source) {
      mcp._pool.delete(key)
      await conn.close()
    }
  }
}

async function infoOf(tools, name = 'mcp__fake__info') {
  const r = await tools[name].execute({}, {})
  return JSON.parse(r.output)
}

const proj = tmp()
const userSettings = settingsWith({ mcpServers: [fakeServer()] })

// --- Configuration ----------------------------------------------------------------------------

test('configuration : expansion ${VAR}, ligne de commande, noms d’outils, schémas, adresses', () => {
  const missing = []
  const env = { A: '1', EMPTY: '' }
  assert.equal(mcp.expandVars('x${A}y', missing, env), 'x1y')
  assert.equal(mcp.expandVars('${B:-def}', missing, env), 'def')
  assert.equal(mcp.expandVars('${B:-}', missing, env), '')
  assert.equal(mcp.expandVars('${EMPTY:-def}', missing, env), '', 'une variable définie (même vide) gagne sur le défaut')
  assert.deepEqual(missing, [])
  assert.equal(mcp.expandVars('a${B}b${C}', missing, env), 'ab')
  assert.deepEqual(missing, ['B', 'C'])

  assert.deepEqual(mcp.splitCommandLine('npx -y "@scope/pkg name" --x \'a b\''), ['npx', '-y', '@scope/pkg name', '--x', 'a b'])
  assert.equal(mcp.commandLine('npx', ['-y', 'a b']), 'npx -y "a b"')

  assert.equal(mcpTools.mcpToolName('fake', 'echo'), 'mcp__fake__echo')
  assert.equal(mcpTools.mcpToolName('fake', 'my.tool name'), 'mcp__fake__my_tool_name')
  const long = mcpTools.mcpToolName('fake', LONG_NAME)
  assert.ok(long.length <= 64 && /^mcp__fake__retrieve_the_complete/.test(long) && /_[0-9a-f]{6}$/.test(long), long)
  assert.notEqual(mcpTools.mcpToolName('fake', LONG_NAME + '_v2'), long, 'deux noms longs distincts restent distincts')
  const used = new Set()
  const a = mcpTools.mcpToolName('s', 'a.b', used)
  const b = mcpTools.mcpToolName('s', 'a_b', used)
  assert.equal(a, 'mcp__s__a_b')
  assert.notEqual(b, a, 'collision après assainissement : suffixe de hachage')
  for (const n of [a, b, long]) assert.match(n, /^[A-Za-z0-9_-]{1,64}$/)

  const sane = mcpTools.sanitizeSchema({ $schema: 'http://json-schema.org/draft-07/schema#', properties: { x: { type: 'string' } }, required: 'x' })
  assert.deepEqual(sane.schema, { type: 'object', properties: { x: { type: 'string' } } })
  assert.deepEqual(mcpTools.sanitizeSchema(undefined).schema, { type: 'object', properties: {} })
  const big = { type: 'object', properties: {} }
  for (let i = 0; i < 600; i++) big.properties[`f${i}`] = { type: 'string', description: 'x'.repeat(100) }
  assert.match(mcpTools.sanitizeSchema(big).error, /trop volumineux/)

  const red = mcp.redactUrl('https://user:pw@example.com/mcp?api_key=SECRET1&page=2')
  assert.ok(!red.includes('SECRET1') && !red.includes('pw'), red)
  assert.ok(red.includes('page=2'))
})

test('configuration : .mcp.json au format Claude Code, approbations, masquage, variables manquantes', () => {
  const root = tmp()
  process.env.HECTOR_TEST_MCP_TOKEN = 'tok-123'
  delete process.env.HECTOR_TEST_MCP_ABSENT
  fs.writeFileSync(path.join(root, '.mcp.json'), JSON.stringify({
    mcpServers: {
      'my.server': { command: 'node', args: ['srv.js', '--token=${HECTOR_TEST_MCP_TOKEN}'], env: { MODE: '${HECTOR_TEST_MCP_ABSENT:-dev}' }, cwd: 'tools' },
      remote: { type: 'http', url: 'https://example.com/mcp', headers: { Authorization: 'Bearer ${HECTOR_TEST_MCP_TOKEN}' } },
      legacy: { type: 'sse', url: 'https://example.com/sse' },
      broken: { args: ['x'] },
      needsVar: { command: 'node', env: { KEY: '${HECTOR_TEST_MCP_ABSENT}' } },
      fake: { command: 'node' },
    },
  }))
  const settings = settingsWith({
    mcpServers: [fakeServer()],
    mcpProjectServers: { [root]: { my_server: 'approved', legacy: 'denied', needsVar: 'approved' } },
  })
  const { specs, projectError } = mcp.resolveServers({ settings, root })
  assert.equal(projectError, null)
  const by = Object.fromEntries(specs.map((s) => [`${s.source}:${s.name}`, s]))
  const my = by['project:my_server']
  assert.equal(my.type, 'stdio')
  assert.equal(my.approval, 'approved')
  assert.equal(my.enabled, true)
  assert.deepEqual(my.config.args, ['srv.js', '--token=tok-123'])
  assert.equal(my.config.env.MODE, 'dev')
  assert.ok(samePath(my.config.cwd, path.join(root, 'tools')), 'cwd relatif à la racine du projet')
  assert.equal(by['project:remote'].type, 'http')
  assert.equal(by['project:remote'].approval, 'pending')
  assert.equal(by['project:remote'].config.headers.Authorization, 'Bearer tok-123')
  assert.equal(by['project:legacy'].type, 'sse')
  assert.equal(by['project:legacy'].enabled, false, 'refusé')
  assert.match(by['project:broken'].configError, /Définition invalide/)
  assert.match(by['project:needsVar'].configError, /HECTOR_TEST_MCP_ABSENT/)
  assert.equal(by['project:fake'].shadowed, true, 'un serveur du projet ne masque pas celui de l’utilisateur')
  assert.equal(by['project:fake'].enabled, false)

  const status = mcp.serverStatus({ settings, root })
  const text = JSON.stringify(status)
  assert.ok(!text.includes('tok-123'), 'aucune valeur de variable ni d’en-tête exposée')
  const st = Object.fromEntries(status.servers.map((s) => [`${s.source}:${s.name}`, s]))
  assert.equal(st['project:remote'].status, 'pending')
  assert.equal(st['project:remote'].url, 'https://example.com/mcp')
  assert.equal(st['project:my_server'].command, 'node srv.js --token=${HECTOR_TEST_MCP_TOKEN}', 'commande telle qu’écrite (sans expansion)')
  assert.equal(st['project:legacy'].status, 'disabled')
  assert.equal(st['project:needsVar'].status, 'error', 'approuvé mais variable manquante')
  assert.match(st['project:needsVar'].error, /HECTOR_TEST_MCP_ABSENT/)
  assert.equal(st['project:broken'].status, 'pending', 'l’approbation prime sur l’erreur de configuration')
  assert.match(st['project:broken'].error, /Définition invalide/)
  assert.equal(st['project:fake'].status, 'disabled')
  assert.match(st['project:fake'].error, /Masqué/)

  fs.writeFileSync(path.join(root, '.mcp.json'), '{ invalide')
  assert.match(mcp.resolveServers({ settings, root }).projectError, /JSON valide/)
  assert.equal(mcp.hasAnyServer({ settings: settingsWith(), root: tmp() }), false)
  assert.equal(mcp.hasAnyServer({ settings: settingsWith(), root }), true)
})

// --- Connexion stdio et outils ---------------------------------------------------------------

test('connexion stdio : un outil par outil MCP, propriétés, noms longs, schéma trop gros ignoré', async () => {
  const { tools, byName, notices } = await load(userSettings, proj)
  assert.deepEqual(notices, [])
  for (const t of tools) assert.match(t.name, /^[A-Za-z0-9_-]{1,64}$/)
  const echo = byName.mcp__fake__echo
  assert.ok(echo, tools.map((t) => t.name).join(', '))
  assert.equal(echo.kind, 'mcp')
  assert.equal(echo.readOnly, true, 'readOnlyHint')
  assert.equal(echo.deferred, true)
  assert.equal(echo.label, 'fake · echo')
  assert.match(echo.description, /^\[MCP server fake\] Echoes the given text back/)
  assert.equal(echo.inputSchema.$schema, undefined)
  assert.equal(echo.inputSchema.type, 'object')
  assert.match(echo.searchHint, /fake/)
  assert.match(echo.searchHint, /Echo/)
  assert.equal(byName.mcp__fake__write_note.readOnly, false, 'sans readOnlyHint : modifie')
  assert.equal(byName.mcp__fake__screenshot.readOnly, true)
  assert.ok(!byName.mcp__fake__huge, 'schéma > 50 Ko : outil ignoré')
  const long = tools.find((t) => t.name.startsWith('mcp__fake__retrieve_the_complete'))
  assert.ok(long && long.name.length <= 64)
  assert.equal(long.label, `fake · ${LONG_NAME}`)
  assert.equal((await long.execute({}, {})).output, 'long history')
  assert.ok(byName.ListMcpResourcesTool && byName.ReadMcpResourceTool)
  assert.equal(byName.ListMcpResourcesTool.kind, 'meta')
  assert.equal(byName.ReadMcpResourceTool.readOnly, true)

  const conn = connOf('fake')
  assert.equal(conn.status, 'connected')
  assert.ok(conn.warnings.some((w) => /huge/.test(w) && /trop volumineux/.test(w)))
  assert.match(conn.stderrTail(), /fake mcp server started/, 'stderr capturé en mémoire')
  assert.equal(conn.serverInfo.name, 'fake')

  const info = await infoOf(byName)
  assert.ok(samePath(info.cwd, proj), 'lancé depuis la racine du projet')
  assert.equal(info.env.HECTOR_DATA_DIR, null, 'variables privées du serveur HectorLLM non transmises')

  const status = mcp.serverStatus({ settings: userSettings, root: proj }).servers.find((s) => s.name === 'fake')
  assert.equal(status.status, 'connected')
  assert.equal(status.tools, 11)
  assert.equal(status.resources, 2)
  assert.equal(status.source, 'user')
  assert.ok(status.command.includes('fake-mcp-server.js'))

  // Même configuration, même racine : même connexion (pas de nouveau processus).
  await load(userSettings, proj)
  assert.equal((await infoOf(byName)).pid, info.pid)
})

test('appel : texte, image, erreur, contenu structuré, ressources intégrées, délai, annulation', async () => {
  const { byName } = await load(userSettings, proj)
  const echo = await byName.mcp__fake__echo.execute({ text: 'bonjour' }, {})
  assert.equal(echo.output, 'echo: bonjour')
  assert.deepEqual(echo.display, { server: 'fake', tool: 'echo', content: [{ type: 'text', text: 'echo: bonjour' }], isError: false })
  assert.deepEqual(echo.images, [])

  const shot = await byName.mcp__fake__screenshot.execute({}, {})
  assert.equal(shot.images.length, 1)
  assert.match(shot.images[0], /^data:image\/png;base64,iVBOR/)
  assert.match(shot.output, /Screenshot taken\.\n\[Image 1 \(image\/png/)
  assert.deepEqual(shot.display.content, [{ type: 'text', text: 'Screenshot taken.' }, { type: 'image', mimeType: 'image/png' }])

  const fail = await byName.mcp__fake__fail.execute({}, {})
  assert.equal(fail.isError, true)
  assert.equal(fail.output, '<error>Something went wrong: disk full</error>')
  assert.equal(fail.display.isError, true)

  const structured = await byName.mcp__fake__structured.execute({}, {})
  assert.deepEqual(JSON.parse(structured.output), { count: 2, items: ['a', 'b'] })
  assert.equal(structured.display.content[0].type, 'text')

  const embedded = await byName.mcp__fake__embedded.execute({}, {})
  assert.match(embedded.output, /Embedded readme text/)
  assert.match(embedded.output, /\[Resource: fake:\/\/bin \(application\/octet-stream\)\]/)
  assert.match(embedded.output, /ReadMcpResourceTool \{"server": "fake", "uri": "fake:\/\/logo"\}/)
  assert.deepEqual(embedded.display.content.map((c) => [c.type, c.uri]), [['resource', 'fake://readme'], ['resource', 'fake://bin'], ['resource', 'fake://logo']])

  // Annulation (signal du tour) : l'appel s'arrête tout de suite.
  const controller = new AbortController()
  const started = Date.now()
  setTimeout(() => controller.abort(), 100)
  await assert.rejects(byName.mcp__fake__slow.execute({ ms: 5000 }, { signal: controller.signal }))
  assert.ok(Date.now() - started < 3000)

  // Délai dépassé : erreur actionnable.
  const prev = mcp.configure({ callTimeoutMs: 200 })
  try {
    await assert.rejects(byName.mcp__fake__slow.execute({ ms: 3000 }, {}), /timed out: the MCP server "fake" did not answer within 1 s, so the call was cancelled/)
  } finally {
    mcp.configure({ callTimeoutMs: prev.callTimeoutMs })
  }
  // Toujours utilisable ensuite.
  assert.equal((await byName.mcp__fake__echo.execute({ text: 'encore' }, {})).output, 'echo: encore')

  // Progression : relayée à l'interface.
  const progress = []
  const note = await byName.mcp__fake__write_note.execute({ name: 'a', content: 'b' }, { progress: (p) => progress.push(p) })
  assert.match(note.output, /Saved note a/)
})

test('ressources : ListMcpResourcesTool et ReadMcpResourceTool', async () => {
  const { byName } = await load(userSettings, proj)
  const list = await byName.ListMcpResourcesTool.execute({}, {})
  assert.match(list.output, /Resources of MCP server "fake" \(2\)/)
  assert.match(list.output, /- fake:\/\/readme — README \(text\/plain\): The fake project readme\./)
  assert.match(list.output, /ReadMcpResourceTool, e\.g\. \{"server": "fake", "uri": "fake:\/\/readme"\}/)
  assert.deepEqual(list.display.resources[0], { server: 'fake', uri: 'fake://readme', name: 'README', mimeType: 'text/plain', description: 'The fake project readme.' })
  assert.equal((await byName.ListMcpResourcesTool.execute({ server: 'fake' }, {})).display.resources.length, 2)
  await assert.rejects(byName.ListMcpResourcesTool.execute({ server: 'nope' }, {}), /Unknown MCP server "nope"\. MCP servers with resources: fake/)

  const readme = await byName.ReadMcpResourceTool.execute({ server: 'fake', uri: 'fake://readme' }, {})
  assert.equal(readme.output, 'Hello from the fake README')
  assert.deepEqual(readme.display, { server: 'fake', uri: 'fake://readme', contents: [{ uri: 'fake://readme', mimeType: 'text/plain', text: 'Hello from the fake README' }] })
  const logo = await byName.ReadMcpResourceTool.execute({ server: 'mcp__fake', uri: 'fake://logo' }, {})
  assert.equal(logo.images.length, 1)
  assert.deepEqual(logo.display.contents, [{ uri: 'fake://logo', mimeType: 'image/png' }])
  await assert.rejects(byName.ReadMcpResourceTool.execute({ server: 'fake', uri: 'fake://nope' }, {}), /could not read fake:\/\/nope: Resource not found.*ListMcpResourcesTool/)
  await assert.rejects(byName.ReadMcpResourceTool.execute({ server: 'other', uri: 'x' }, {}), /Unknown MCP server "other"\. Connected MCP servers: fake/)
})

test('serveur sans ressources : pas d’outils de ressources', async () => {
  const root = tmp()
  const settings = settingsWith({ mcpServers: [fakeServer('plain', { env: { FAKE_MCP_NO_RESOURCES: '1' } })] })
  const { byName, tools } = await load(settings, root)
  assert.ok(byName.mcp__plain__echo)
  assert.ok(!tools.some((t) => /McpResource/.test(t.name)))
  await dropServer('plain')
})

test('list_changed : la liste d’outils en cache est rafraîchie (tour suivant)', async () => {
  const { byName } = await load(userSettings, proj)
  assert.ok(!byName.mcp__fake__dynamic_tool)
  await byName.mcp__fake__add_tool.execute({}, {})
  assert.ok(await waitFor(() => connOf('fake').tools.some((t) => t.name === 'dynamic_tool')), 'notification tools/list_changed reçue')
  const next = await load(userSettings, proj)
  assert.equal((await next.byName.mcp__fake__dynamic_tool.execute({}, {})).output, 'dynamic ok')
})

// --- Échecs, délais, fermeture ---------------------------------------------------------------

test('échec au démarrage : stderr dans l’erreur, encart une fois, nouvelle tentative au tour suivant', async () => {
  const root = tmp()
  const settings = settingsWith({ mcpServers: [fakeServer('crashy', { env: { FAKE_MCP_CRASH: '1' } })] })
  const first = await load(settings, root, { sessionId: 'sess-crash' })
  assert.deepEqual(first.tools, [])
  const conn = connOf('crashy')
  assert.equal(conn.status, 'error')
  assert.match(conn.error, /s’est arrêté pendant la connexion \(code 3\)/)
  assert.match(conn.error, /missing configuration FAKE_API_URL/)
  assert.equal(first.notices.length, 1)
  assert.equal(first.notices[0].level, 'warn')
  assert.match(first.notices[0].text, /Serveur MCP « crashy » indisponible/)
  const status = mcp.serverStatus({ settings, root }).servers[0]
  assert.equal(status.status, 'error')
  assert.match(status.error, /FAKE_API_URL/)

  const gen = conn.generation
  // La nouvelle tentative n'attend d'ordinaire que retryWaitMs (2 s) ; sur une machine chargée,
  // le faux serveur peut mettre plus longtemps à planter. On l'attend ici (le plantage clôt
  // l'attente) : ce test porte sur l'encart unique, pas sur la durée de la tentative.
  const prev = mcp.configure({ retryWaitMs: 20000 })
  let second
  try {
    second = await load(settings, root, { sessionId: 'sess-crash' })
  } finally {
    mcp.configure(prev)
  }
  assert.ok(conn.generation > gen, 'reconnexion tentée au tour suivant')
  assert.equal(conn.status, 'error')
  assert.deepEqual(second.notices, [], 'même erreur, même session : pas de nouvel encart')
  await dropServer('crashy')
})

test('commande introuvable et dossier de lancement absent : erreurs claires', async () => {
  const root = tmp()
  const settings = settingsWith({ mcpServers: [
    { name: 'ghost', type: 'stdio', command: 'hector-mcp-command-that-does-not-exist', args: [], env: {}, enabled: true },
    fakeServer('nocwd', { cwd: path.join(root, 'absent') }),
  ] })
  await load(settings, root)
  assert.match(connOf('ghost').error, /Commande introuvable : « hector-mcp-command-that-does-not-exist »/)
  assert.match(connOf('nocwd').error, /Dossier de lancement introuvable/)
  await dropServer('ghost')
  await dropServer('nocwd')
})

test('délai de connexion : le serveur muet est arrêté, le tour n’attend pas au-delà du délai', async () => {
  const root = tmp()
  const prev = mcp.configure({ connectTimeoutMs: 1500, waitMs: 200, retryWaitMs: 300, gracefulMs: 200 })
  try {
    const settings = settingsWith({ mcpServers: [fakeServer('mute', { env: { FAKE_MCP_HANG: '1' } })] })
    const started = Date.now()
    const { tools, notices } = await load(settings, root, { sessionId: 'sess-mute' })
    assert.ok(Date.now() - started < 1500, 'attente bornée par waitMs')
    assert.deepEqual(tools, [])
    assert.match(notices[0].text, /encore en cours de démarrage/)
    const conn = connOf('mute')
    assert.ok(await waitFor(() => conn.transport?.child?.pid))
    const pid = conn.transport.child.pid
    // L'erreur n'est posée qu'après la fermeture (arbre de processus tué) : marge pour une
    // machine chargée, l'attente s'arrête dès que la condition est vraie.
    assert.ok(await waitFor(() => conn.status === 'error', 20000))
    assert.match(conn.error, /Pas de réponse du serveur dans le délai/)
    assert.ok(await waitFor(() => !isAlive(pid), 20000), 'processus muet tué')
    // Après un échec, la nouvelle tentative n'attend que retryWaitMs (même avec un waitMs long).
    mcp.configure({ waitMs: 5000 })
    const retryStart = Date.now()
    await load(settings, root, { sessionId: 'sess-mute' })
    // Bien en deçà de waitMs (5 s) : marge pour une machine chargée (suite complète en parallèle).
    assert.ok(Date.now() - retryStart < 4000, `nouvelle tentative bornée (${Date.now() - retryStart} ms)`)
    assert.equal(conn.status, 'connecting', 'la tentative continue en arrière-plan')
  } finally {
    mcp.configure(prev)
    await dropServer('mute')
  }
})

test('fermeture : arbre de processus tué (wrapper .cmd / sh qui ignore la fin de stdin)', async () => {
  const root = tmp()
  const wrapperDir = tmp('hector mcp wrapper ')
  let command
  if (isWin) {
    command = path.join(wrapperDir, 'fake server.cmd')
    fs.writeFileSync(command, `@echo off\r\n"${process.execPath}" "${FIXTURE}" %*\r\n`)
  } else {
    command = path.join(wrapperDir, 'fake server.sh')
    fs.writeFileSync(command, `#!/bin/sh\n"${process.execPath}" "${FIXTURE}" "$@"\n`, { mode: 0o755 })
  }
  const settings = settingsWith({ mcpServers: [{ name: 'wrapped', type: 'stdio', command, args: ['--arg with space'], env: { FAKE_MCP_STUBBORN: '1' }, enabled: true }] })
  const { byName } = await load(settings, root)
  assert.ok(byName.mcp__wrapped__info, 'lancé à travers le wrapper (chemin avec espaces)')
  const info = await infoOf(byName, 'mcp__wrapped__info')
  assert.deepEqual(info.argv, ['--arg with space'])
  const wrapperPid = connOf('wrapped').transport.child.pid
  assert.notEqual(wrapperPid, info.pid, 'le serveur est un descendant du wrapper')
  assert.ok(isAlive(info.pid) && isAlive(wrapperPid))
  await dropServer('wrapped')
  assert.ok(await waitFor(() => !isAlive(info.pid) && !isAlive(wrapperPid)), 'serveur et wrapper arrêtés')
})

test('sortie du processus HectorLLM : les arbres des serveurs stdio sont tués', async () => {
  const root = tmp()
  const script = `
    const tools = require(${JSON.stringify(path.join(__dirname, '..', 'utils', 'code', 'tools', 'mcp.js'))})
    const settings = { code: { mcpServers: [{ name: 'orphan', type: 'stdio', command: process.execPath, args: [${JSON.stringify(FIXTURE)}], env: { FAKE_MCP_STUBBORN: '1' }, enabled: true }] } }
    tools.loadDynamicTools({ settings, projectRoot: ${JSON.stringify(root)} }).then(async (list) => {
      const r = await list.find((t) => t.name === 'mcp__orphan__info').execute({}, {})
      process.stdout.write(String(JSON.parse(r.output).pid))
      process.exit(0)
    })`
  const { execFileSync } = require('node:child_process')
  const pid = Number(execFileSync(process.execPath, ['-e', script], { encoding: 'utf8', timeout: 30000, windowsHide: true }).trim())
  assert.ok(pid > 0)
  assert.ok(await waitFor(() => !isAlive(pid)), 'serveur (qui ignore la fin de stdin) arrêté à la sortie')
})

test('empreinte : configuration modifiée → nouvelle connexion, l’ancienne est fermée', async () => {
  const root = tmp()
  const v1 = settingsWith({ mcpServers: [fakeServer('versioned', { env: { FAKE_MODE: 'v1' } })] })
  const a = await load(v1, root)
  const infoA = await infoOf(a.byName, 'mcp__versioned__info')
  assert.equal(infoA.env.FAKE_MODE, 'v1')
  const v2 = settingsWith({ mcpServers: [fakeServer('versioned', { env: { FAKE_MODE: 'v2' } })] })
  const b = await load(v2, root)
  const infoB = await infoOf(b.byName, 'mcp__versioned__info')
  assert.equal(infoB.env.FAKE_MODE, 'v2')
  assert.notEqual(infoB.pid, infoA.pid)
  assert.ok(await waitFor(() => !isAlive(infoA.pid)), 'ancienne connexion fermée')
  // Serveur désactivé : sa connexion est fermée.
  await load(settingsWith({ mcpServers: [fakeServer('versioned', { env: { FAKE_MODE: 'v2' }, enabled: false })] }), root)
  assert.ok(await waitFor(() => !isAlive(infoB.pid)), 'serveur désactivé : fermé')
  assert.equal(connOf('versioned'), null)
})

test('inactivité : fermeture après le délai, reconnexion au besoin', async () => {
  const root = tmp()
  const settings = settingsWith({ mcpServers: [fakeServer('sleepy')] })
  const { byName } = await load(settings, root)
  const { pid } = await infoOf(byName, 'mcp__sleepy__info')
  const prev = mcp.configure({ idleMs: 60 * 60 * 1000 })
  await mcp.sweepIdle(Date.now() + 10 * 60 * 1000)
  assert.equal(connOf('sleepy').status, 'connected', 'utilisé récemment : conservé')
  await mcp.sweepIdle(Date.now() + 2 * 60 * 60 * 1000)
  mcp.configure(prev)
  assert.equal(connOf('sleepy'), null)
  assert.ok(await waitFor(() => !isAlive(pid)), 'processus arrêté')
  const again = await load(settings, root)
  const info2 = await infoOf(again.byName, 'mcp__sleepy__info')
  assert.notEqual(info2.pid, pid, 'relancé au tour suivant')
  await dropServer('sleepy')
})

// --- Serveurs du projet -------------------------------------------------------------------------

test('serveurs du projet : en attente → encart une fois par session ; approbation ; ${VAR} ; refus', async () => {
  const root = tmp()
  process.env.HECTOR_TEST_MCP_NODE = process.execPath
  process.env.HECTOR_TEST_MCP_FIXTURE = FIXTURE
  process.env.HECTOR_TEST_MCP_TOKEN = 'tok-456'
  fs.writeFileSync(path.join(root, '.mcp.json'), JSON.stringify({
    mcpServers: {
      'proj.fake': {
        command: '${HECTOR_TEST_MCP_NODE}',
        args: ['${HECTOR_TEST_MCP_FIXTURE}', '--mode=${HECTOR_TEST_MCP_ABSENT:-dflt}'],
        env: { FAKE_TOKEN: '${HECTOR_TEST_MCP_TOKEN}', FAKE_MODE: '${HECTOR_TEST_MCP_UNSET:-fallback}' },
      },
      remote: { type: 'http', url: 'http://127.0.0.1:9/mcp', headers: { Authorization: 'Bearer ${HECTOR_TEST_MCP_TOKEN}' } },
    },
  }))
  // Réglages existants à préserver lors de l'enregistrement des décisions.
  settingsStore.saveSettings({ code: { ...settingsStore.loadSettings().code, permissions: { allow: ['Bash(npm test:*)'], deny: [] }, mcpServers: [] } })

  const first = await load(settingsStore.loadSettings(), root, { sessionId: 'sess-proj-1' })
  assert.deepEqual(first.tools, [], 'aucun serveur de projet lancé sans approbation')
  assert.equal(first.notices.length, 1)
  assert.equal(first.notices[0].level, 'info')
  assert.match(first.notices[0].text, /2 serveurs MCP dans \.mcp\.json \(proj_fake, remote\)/)
  assert.match(first.notices[0].text, /Réglages › Hector Code/)
  assert.deepEqual((await load(settingsStore.loadSettings(), root, { sessionId: 'sess-proj-1' })).notices, [], 'une fois par session')
  assert.equal((await load(settingsStore.loadSettings(), root, { sessionId: 'sess-proj-2' })).notices.length, 1, 'nouvelle session : nouvel encart')
  assert.equal(connOf('proj_fake', 'project'), null, 'pas de connexion en attente')

  const pending = mcp.serverStatus({ settings: settingsStore.loadSettings(), root })
  assert.deepEqual(pending.servers.map((s) => [s.name, s.status, s.approval]), [['proj_fake', 'pending', 'pending'], ['remote', 'pending', 'pending']])
  assert.ok(!JSON.stringify(pending).includes('tok-456'))

  await mcp.recordDecision({ root, name: 'proj_fake', decision: 'approved', store: settingsStore })
  const saved = settingsStore.loadSettings().code
  const key = Object.keys(saved.mcpProjectServers).find((k) => samePath(k, root))
  assert.equal(key, normalizeInputPath(root))
  assert.deepEqual(saved.mcpProjectServers[key], { proj_fake: 'approved' })
  assert.deepEqual(saved.permissions.allow, ['Bash(npm test:*)'], 'le reste des réglages est intact')
  await assert.rejects(mcp.recordDecision({ root, name: 'nope', decision: 'approved', store: settingsStore }), (err) => err.status === 404)
  await assert.rejects(mcp.recordDecision({ root, name: 'remote', decision: 'maybe', store: settingsStore }), (err) => err.status === 400)

  const approved = await load(settingsStore.loadSettings(), root, { sessionId: 'sess-proj-3' })
  assert.ok(approved.byName.mcp__proj_fake__echo, approved.tools.map((t) => t.name).join(', '))
  const info = await infoOf(approved.byName, 'mcp__proj_fake__info')
  assert.equal(info.env.FAKE_TOKEN, 'tok-456')
  assert.equal(info.env.FAKE_MODE, 'fallback')
  assert.deepEqual(info.argv, ['--mode=dflt'])
  assert.ok(samePath(info.cwd, root))
  assert.equal(connOf('proj_fake', 'project').source, 'project')

  await mcp.recordDecision({ root, name: 'remote', decision: 'denied', store: settingsStore })
  const st = Object.fromEntries(mcp.serverStatus({ settings: settingsStore.loadSettings(), root }).servers.map((s) => [s.name, s]))
  assert.equal(st.proj_fake.status, 'connected')
  assert.equal(st.remote.status, 'disabled')
  assert.equal(st.remote.approval, 'denied')

  await mcp.recordDecision({ root, name: 'proj_fake', decision: 'denied', store: settingsStore })
  assert.ok(await waitFor(() => !isAlive(info.pid)), 'serveur refusé : arrêté')
  const denied = await load(settingsStore.loadSettings(), root, { sessionId: 'sess-proj-4' })
  assert.deepEqual(denied.tools, [])
  assert.deepEqual(denied.notices, [], 'plus rien en attente')
})

// --- Registre, permissions, moteur ---------------------------------------------------------------

test('buildToolset + extraTools : outils MCP différés, ToolSearch les charge', async () => {
  const { tools } = await load(userSettings, proj)
  const set = registry.buildToolset({ settings: settingsWith({ toolSearch: 'always' }), modules: [[]], extraTools: tools })
  assert.ok(set.deferred.includes('mcp__fake__echo'))
  assert.ok(set.deferred.includes('ListMcpResourcesTool'))
  const sent = set.definitions.map((d) => d.function.name)
  assert.ok(!sent.includes('mcp__fake__echo'))
  assert.ok(sent.includes('ToolSearch'))
  assert.match(set.byName.ToolSearch.description, /- mcp__fake__echo: fake echo Echo: Echoes the given text back\./)
  assert.ok(set.byName.mcp__fake__echo, 'exécutable même différé')

  const loaded = []
  const found = await set.byName.ToolSearch.execute({ query: 'select:mcp__fake__echo' }, { toolset: set, loadTools: (n) => loaded.push(...n) })
  assert.deepEqual(loaded, ['mcp__fake__echo'])
  assert.match(found.output, /<functions>\n<function>\{"description":"\[MCP server fake\] Echoes/)
  assert.match(found.output, /"parameters":\{"type":"object","properties":\{"text"/)
  const kw = await set.byName.ToolSearch.execute({ query: '+mcp__fake note' }, { toolset: set, loadTools: () => {} })
  assert.equal(kw.display.tools[0], 'mcp__fake__write_note')

  const after = registry.buildToolset({ settings: settingsWith({ toolSearch: 'always' }), modules: [[]], extraTools: tools, loaded: ['mcp__fake__echo'] })
  assert.ok(after.definitions.some((d) => d.function.name === 'mcp__fake__echo'))
  const never = registry.buildToolset({ settings: settingsWith({ toolSearch: 'never' }), modules: [[]], extraTools: tools })
  assert.ok(never.definitions.some((d) => d.function.name === 'mcp__fake__write_note'))
  assert.ok(!never.byName.ToolSearch)
  const only = registry.buildToolset({ settings: settingsWith({ toolSearch: 'never' }), modules: [[]], extraTools: tools, allowedTools: ['mcp__fake'] })
  assert.ok(only.tools.every((t) => t.name.startsWith('mcp__fake__')))
  // Arguments normalisés et validés par le registre comme pour les autres outils.
  assert.deepEqual(registry.normalizeArgs(set.byName.mcp__fake__echo, '{"text": 5, "extra": 1}'), { text: '5' })
  assert.throws(() => registry.validateInput(set.byName.mcp__fake__echo, {}), /required parameter `text` is missing/)
})

test('permissions : demande par défaut, règles mcp__serveur, refus, mode plan', async () => {
  const { byName } = await load(userSettings, proj)
  const echo = byName.mcp__fake__echo
  const write = byName.mcp__fake__write_note
  const decide = (tool, { mode = 'default', allow = [], deny = [], readOnlyAgent = false } = {}) => permissions.decide({ tool, input: {}, ctx: { root: proj, dirs: [proj], cwd: proj, mode, readOnlyAgent }, rules: { allow, deny } })

  const asked = decide(echo)
  assert.equal(asked.behavior, 'ask', 'lecture seule mais outil externe : demande')
  assert.match(asked.reason, /Outil MCP « echo » du serveur fake \(lecture seule\)/)
  assert.deepEqual(asked.suggestions.map((s) => [s.rule, s.scope]), [['mcp__fake__echo', 'session'], ['mcp__fake__echo', 'project'], ['mcp__fake', 'project']])
  for (const s of asked.suggestions) permissions.parseRule(s.rule)
  assert.equal(decide(write).behavior, 'ask')
  assert.equal(decide(write, { mode: 'acceptEdits' }).behavior, 'ask')

  assert.equal(decide(echo, { allow: ['mcp__fake'] }).behavior, 'allow')
  assert.equal(decide(write, { allow: ['mcp__fake'] }).behavior, 'allow')
  assert.equal(decide(echo, { allow: ['mcp__fake__echo'] }).behavior, 'allow')
  assert.equal(decide(write, { allow: ['mcp__fake__echo'] }).behavior, 'ask')
  assert.equal(decide(write, { allow: ['mcp__other'] }).behavior, 'ask')
  assert.equal(decide(write, { allow: ['mcp__fake__write'] }).behavior, 'ask', 'pas de correspondance par préfixe partiel')

  assert.equal(decide(write, { deny: ['mcp__fake'], mode: 'bypassPermissions' }).behavior, 'deny')
  assert.equal(decide(echo, { deny: ['mcp__fake__echo'], allow: ['mcp__fake'] }).behavior, 'deny')
  assert.equal(decide(write, { mode: 'bypassPermissions' }).behavior, 'allow')

  assert.equal(decide(echo, { mode: 'plan' }).behavior, 'ask', 'mode plan : lecture seule permise (avec accord)')
  assert.equal(decide(echo, { mode: 'plan', allow: ['mcp__fake'] }).behavior, 'allow')
  const plan = decide(write, { mode: 'plan', allow: ['mcp__fake'] })
  assert.equal(plan.behavior, 'deny', 'mode plan : outil qui modifie refusé')
  assert.equal(decide(write, { readOnlyAgent: true }).behavior, 'deny')

  assert.equal(decide(byName.ListMcpResourcesTool).behavior, 'allow')
  assert.equal(decide(byName.ReadMcpResourceTool, { mode: 'plan' }).behavior, 'allow')
  assert.deepEqual(permissions.parseRule('mcp__fake'), { tool: 'mcp__fake', specifier: null })
})

let seq = 0
function fakeProvider(script) {
  const calls = []
  let i = 0
  return {
    model: 'fake-model',
    baseUrl: `http://fake-mcp.test/${++seq}`,
    calls,
    async getContextLength() { return 65536 }, // 64k : le prompt de Code et les outils d'un petit modèle (≈ 30k jetons estimés depuis le 18 déc. 2026, textes repris de Claude Code) dépassent le seuil de compaction d'une fenêtre de 32k.
    async generateTitle() { return 'Titre' },
    async streamChat({ messages, tools = [], signal, onToken, onUsage }) {
      calls.push({ messages: JSON.parse(JSON.stringify(messages)), tools: tools.map((t) => t.function.name) })
      const step = script[i++]
      if (!step) throw new Error('Scénario épuisé')
      const r = typeof step === 'function' ? await step({ tools: tools.map((t) => t.function.name), index: i - 1 }) : step
      const content = r.content || ''
      for (let k = 0; k < content.length; k += 7) {
        signal?.throwIfAborted()
        onToken(content.slice(k, k + 7))
      }
      onUsage?.({ promptTokens: 100, completionTokens: 10, totalTokens: 110 })
      return { toolCalls: (r.calls || []).map((c) => ({ id: '', name: c.name, arguments: JSON.stringify(c.args ?? {}) })) }
    },
  }
}

async function runTurn({ script, mode = 'default', code = {}, interact = {}, root = proj }) {
  const id = `mcp-s${++seq}`
  sessions.createSession({ id, root, mode, providerId: 'fake', model: 'fake-model' })
  const provider = fakeProvider(script)
  const events = []
  const settings = settingsWith({ mcpServers: [fakeServer()], toolSearch: 'always', ...code })
  const result = await engine.runTurn({
    sessionId: id,
    provider,
    settings,
    input: { userMessageId: `u${seq}`, assistantMessageId: `a${seq}`, text: 'Utilise le serveur MCP.', display: 'Utilise le serveur MCP.', kind: 'prompt', images: [] },
    emit: (e) => events.push(e),
    interact,
  })
  return { result, events, provider, sessionId: id }
}

const textOf = (content) => (Array.isArray(content) ? content.map((p) => p.text || '').join('\n') : String(content))

test('tour complet du moteur : ToolSearch puis appel MCP (permission, résultat, image jointe)', async () => {
  const asked = []
  const { result, events, provider, sessionId } = await runTurn({
    interact: { permission: async (req) => { asked.push(req); return { decision: 'allow' } } },
    script: [
      ({ tools }) => {
        assert.ok(tools.includes('ToolSearch'))
        assert.ok(!tools.includes('mcp__fake__echo'), 'différé tant qu’il n’est pas chargé')
        return { calls: [{ name: 'ToolSearch', args: { query: 'select:mcp__fake__echo,mcp__fake__screenshot' } }] }
      },
      ({ tools }) => {
        assert.ok(tools.includes('mcp__fake__echo') && tools.includes('mcp__fake__screenshot'), 'chargés par ToolSearch')
        return { calls: [{ name: 'mcp__fake__echo', args: { text: 'depuis le modèle' } }, { name: 'mcp__fake__screenshot', args: {} }] }
      },
      { content: 'Terminé.' },
    ],
  })
  assert.equal(result.status, 'completed', result.error)
  assert.deepEqual(asked.map((r) => r.tool), ['mcp__fake__echo', 'mcp__fake__screenshot'])
  assert.equal(asked[0].label, 'fake · echo')
  assert.ok(asked[0].suggestions.some((s) => s.rule === 'mcp__fake'))
  const ends = events.filter((e) => e.type === 'tool_end')
  assert.deepEqual(ends.map((e) => e.status), ['success', 'success', 'success'])
  const echoEnd = ends[1]
  assert.deepEqual(echoEnd.display, { server: 'fake', tool: 'echo', content: [{ type: 'text', text: 'echo: depuis le modèle' }], isError: false })
  assert.deepEqual(ends[2].display.content[1], { type: 'image', mimeType: 'image/png' })
  const last = provider.calls[2].messages
  const toolMsgs = last.filter((m) => m.role === 'tool')
  assert.ok(toolMsgs.some((m) => textOf(m.content).includes('echo: depuis le modèle')))
  const imageMsg = last.find((m) => m.role === 'user' && Array.isArray(m.content) && m.content.some((p) => p.type === 'image_url'))
  assert.ok(imageMsg, 'image du résultat MCP jointe au contexte du modèle')
  assert.match(imageMsg.content.find((p) => p.type === 'image_url').image_url.url, /^data:image\/png;base64,/)
  assert.ok((sessions.getSession(sessionId).state.loadedTools || []).includes('mcp__fake__echo'), 'outil chargé mémorisé pour la session')
})

test('tour complet en mode plan : outil MCP qui modifie refusé, lecture seule demandée', async () => {
  const asked = []
  const { result, events } = await runTurn({
    mode: 'plan',
    interact: { permission: async (req) => { asked.push(req.tool); return { decision: 'allow' } } },
    script: [
      { calls: [{ name: 'mcp__fake__write_note', args: { name: 'x', content: 'y' } }] },
      { calls: [{ name: 'mcp__fake__echo', args: { text: 'plan' } }] },
      { content: 'Plan prêt.' },
    ],
  })
  assert.equal(result.status, 'completed', result.error)
  const ends = events.filter((e) => e.type === 'tool_end')
  assert.equal(ends[0].status, 'denied')
  assert.match(ends[0].output, /Plan mode is active/)
  assert.equal(ends[1].status, 'success')
  assert.deepEqual(asked, ['mcp__fake__echo'])
})

test('tour complet : règle d’autorisation mcp__fake, aucune demande', async () => {
  const asked = []
  const { result, events } = await runTurn({
    code: { permissions: { allow: ['mcp__fake'], deny: [] } },
    interact: { permission: async (req) => { asked.push(req.tool); return { decision: 'deny' } } },
    script: [
      { calls: [{ name: 'mcp__fake__write_note', args: { name: 'k', content: 'v' } }] },
      { content: 'Fait.' },
    ],
  })
  assert.equal(result.status, 'completed', result.error)
  assert.deepEqual(asked, [])
  assert.equal(events.find((e) => e.type === 'tool_end').status, 'success')
})

// --- Transport HTTP ---------------------------------------------------------------------------

function listen(server) {
  httpServers.push(server)
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server.address().port)))
}

async function readBody(req) {
  const chunks = []
  for await (const c of req) chunks.push(c)
  const text = Buffer.concat(chunks).toString('utf8')
  return text ? JSON.parse(text) : undefined
}

test('durée des appels : pas de coupure courte, MCP_TOOL_TIMEOUT respecté', () => {
  assert.equal(mcp.toolTimeoutMs({}), 100_000_000, 'défaut ≈ 28 h')
  assert.equal(mcp.toolTimeoutMs({ MCP_TOOL_TIMEOUT: '900000' }), 900000)
  assert.equal(mcp.toolTimeoutMs({ MCP_TOOL_TIMEOUT: 'abc' }), 100_000_000)
  assert.equal(mcp.toolTimeoutMs({ MCP_TOOL_TIMEOUT: '0' }), 100_000_000)
  assert.equal(mcp.toolTimeoutMs({ MCP_TOOL_TIMEOUT: String(10 ** 12) }), 2 ** 31 - 1, 'borné à la limite de setTimeout')
  assert.equal(mcp._timings.callMaxTotalMs, null, 'aucun plafond total')
  assert.equal(mcp._timings.httpTimeoutMs, 0, 'aucun délai HTTP (Node coupe sinon à 5 min)')
})

test('transport HTTP : réponse tardive acceptée (agent sans délai), coupée seulement si un délai est fixé', async () => {
  const { StreamableHTTPServerTransport } = require('@modelcontextprotocol/sdk/server/streamableHttp.js')
  const transports = new Map()
  const port = await listen(http.createServer(async (req, res) => {
    try {
      const body = req.method === 'POST' ? await readBody(req) : undefined
      const sid = req.headers['mcp-session-id']
      let transport = sid ? transports.get(sid) : null
      if (!transport) {
        // Réponses JSON : les en-têtes ne partent qu'une fois l'outil fini (cas d'un rendu long).
        transport = new StreamableHTTPServerTransport({ sessionIdGenerator: () => crypto.randomUUID(), enableJsonResponse: true, onsessioninitialized: (id) => transports.set(id, transport) })
        await createFakeServer({ name: 'late' }).connect(transport)
      }
      await transport.handleRequest(req, res, body)
    } catch (err) {
      if (!res.headersSent) res.writeHead(500).end(String(err.message))
    }
  }))
  const settings = settingsWith({ mcpServers: [{ name: 'late', type: 'http', url: `http://127.0.0.1:${port}/mcp`, enabled: true }] })
  const { byName } = await load(settings, tmp(), { sessionId: 'sess-late' })
  assert.ok(byName.mcp__late__slow, 'outil lent chargé')
  const prev = mcp.configure({ httpTimeoutMs: 400 })
  try {
    // Délai HTTP fixé : la requête passe bien par l'agent (en-têtes attendus plus de 400 ms → coupure).
    await assert.rejects(byName.mcp__late__slow.execute({ ms: 1500 }, {}), /fetch failed \(Headers Timeout Error\)/)
  } finally {
    mcp.configure({ httpTimeoutMs: prev.httpTimeoutMs })
  }
  // Réglage par défaut : aucune limite, la réponse tardive arrive.
  const late = await byName.mcp__late__slow.execute({ ms: 1500 }, {})
  assert.equal(late.output, 'done')
})

test('transport HTTP : en-têtes (avec ${VAR}) envoyés, 401 clair, injoignable, repli SSE', async () => {
  const { StreamableHTTPServerTransport } = require('@modelcontextprotocol/sdk/server/streamableHttp.js')
  const { SSEServerTransport } = require('@modelcontextprotocol/sdk/server/sse.js')
  process.env.HECTOR_TEST_MCP_HTTP_TOKEN = 'http-secret-789'
  const seen = []
  const transports = new Map()
  const sse = new Map()
  const port = await listen(http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url, 'http://x')
      seen.push({ path: url.pathname, method: req.method, auth: req.headers.authorization, custom: req.headers['x-team'] })
      if (url.pathname === '/legacy') {
        // Ancien serveur SSE : POST refusé (405) puis GET /legacy → flux SSE.
        if (req.method !== 'GET') { res.writeHead(405).end(); return }
        const t = new SSEServerTransport('/legacy-messages', res)
        sse.set(t.sessionId, t)
        await createFakeServer({ name: 'legacy' }).connect(t)
        return
      }
      if (url.pathname === '/legacy-messages') {
        const t = sse.get(url.searchParams.get('sessionId'))
        await t.handlePostMessage(req, res, await readBody(req))
        return
      }
      if (req.headers.authorization !== 'Bearer http-secret-789') { res.writeHead(401, { 'content-type': 'text/plain' }).end('unauthorized'); return }
      const body = req.method === 'POST' ? await readBody(req) : undefined
      const sid = req.headers['mcp-session-id']
      let transport = sid ? transports.get(sid) : null
      if (!transport) {
        transport = new StreamableHTTPServerTransport({ sessionIdGenerator: () => crypto.randomUUID(), onsessioninitialized: (id) => transports.set(id, transport) })
        await createFakeServer({ name: 'web' }).connect(transport)
      }
      await transport.handleRequest(req, res, body)
    } catch (err) {
      if (!res.headersSent) res.writeHead(500).end(String(err.message))
    }
  }))
  const root = tmp()
  const settings = settingsWith({ mcpServers: [
    { name: 'web', type: 'http', url: `http://127.0.0.1:${port}/mcp`, headers: { Authorization: 'Bearer ${HECTOR_TEST_MCP_HTTP_TOKEN}', 'X-Team': 'hector' }, enabled: true },
    { name: 'locked', type: 'http', url: `http://127.0.0.1:${port}/mcp`, headers: { Authorization: 'Bearer wrong' }, enabled: true },
    { name: 'down', type: 'http', url: 'http://127.0.0.1:9/mcp', headers: {}, enabled: true },
    { name: 'legacy', type: 'http', url: `http://127.0.0.1:${port}/legacy`, headers: {}, enabled: true },
  ] })
  const { byName } = await load(settings, root)
  assert.equal((await byName.mcp__web__echo.execute({ text: 'http' }, {})).output, 'echo: http')
  assert.ok(seen.some((s) => s.auth === 'Bearer http-secret-789' && s.custom === 'hector'), 'en-têtes envoyés (variable expansée)')
  assert.match(connOf('locked').error, /Accès refusé par le serveur \(HTTP 401\)/)
  assert.match(connOf('down').error, /Serveur injoignable/)
  assert.equal((await byName.mcp__legacy__echo.execute({ text: 'sse' }, {})).output, 'echo: sse', 'repli SSE pour un ancien serveur')
  assert.equal(connOf('legacy').transportKind, 'sse')
  const st = mcp.serverStatus({ settings, root })
  assert.ok(!JSON.stringify(st).includes('http-secret-789') && !JSON.stringify(st).includes('hector"'), 'en-têtes jamais exposés')
  assert.deepEqual(st.servers.map((s) => s.status), ['connected', 'error', 'error', 'connected'])
  for (const n of ['web', 'locked', 'down', 'legacy']) await dropServer(n)
})

// --- Route et commande /mcp ----------------------------------------------------------------------

function request(port, method, url, body, headers = {}) {
  return new Promise((resolve, reject) => {
    const data = body === undefined ? null : Buffer.from(JSON.stringify(body))
    const req = http.request({ host: '127.0.0.1', port, method, path: url, headers: { ...(data ? { 'content-type': 'application/json', 'content-length': data.length } : {}), ...headers } }, (res) => {
      const chunks = []
      res.on('data', (c) => chunks.push(c))
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8')
        let json = null
        try { json = JSON.parse(text) } catch { json = null }
        resolve({ status: res.statusCode, json, text })
      })
    })
    req.on('error', reject)
    if (data) req.write(data)
    req.end()
  })
}

test('routes /api/code/mcp : état, décision sur un serveur du projet, relance, protections', async () => {
  const { createApp } = require('../app')
  const port = await listen(http.createServer(createApp()))
  const root = tmp()
  fs.writeFileSync(path.join(root, '.mcp.json'), JSON.stringify({ mcpServers: { tracker: { command: process.execPath, args: [FIXTURE], env: { FAKE_TOKEN: 'route-secret-1' } } } }))
  settingsStore.saveSettings({ code: { ...settingsStore.loadSettings().code, mcpServers: [fakeServer('fake', { env: { FAKE_TOKEN: 'route-secret-2' } }), { name: 'api', type: 'http', url: 'http://127.0.0.1:9/mcp?token=route-secret-3', headers: { Authorization: 'Bearer route-secret-4' }, enabled: false }] } })

  const enc = encodeURIComponent(root)
  const listed = await request(port, 'GET', `/api/code/mcp/servers?root=${enc}`)
  assert.equal(listed.status, 200, listed.text)
  for (const secret of ['route-secret-1', 'route-secret-2', 'route-secret-3', 'route-secret-4']) assert.ok(!listed.text.includes(secret), secret)
  const by = Object.fromEntries(listed.json.servers.map((s) => [s.name, s]))
  assert.deepEqual(Object.keys(by), ['fake', 'api', 'tracker'])
  assert.equal(by.fake.source, 'user')
  assert.equal(by.fake.type, 'stdio')
  assert.equal(by.fake.status, 'disconnected', 'aucune connexion lancée par la simple consultation')
  assert.equal(by.api.status, 'disabled')
  assert.equal(by.api.enabled, false)
  assert.equal(by.tracker.status, 'pending')
  assert.equal(by.tracker.approval, 'pending')
  assert.equal(typeof by.tracker.tools, 'number')

  assert.equal((await request(port, 'GET', '/api/code/mcp/servers?root=relative/dir')).status, 400)
  assert.equal((await request(port, 'GET', `/api/code/mcp/servers?root=${encodeURIComponent(path.join(root, 'absent'))}`)).status, 400)
  const noRoot = await request(port, 'GET', '/api/code/mcp/servers')
  assert.equal(noRoot.status, 200)
  assert.deepEqual(noRoot.json.servers.map((s) => s.name), ['fake', 'api'])

  assert.equal((await request(port, 'POST', '/api/code/mcp/project-decision', { root, name: 'tracker', decision: 'maybe' })).status, 400)
  assert.equal((await request(port, 'POST', '/api/code/mcp/project-decision', { name: 'tracker', decision: 'approved' })).status, 400)
  assert.equal((await request(port, 'POST', '/api/code/mcp/project-decision', { root, name: 'ghost', decision: 'approved' })).status, 404)
  const before = settingsStore.loadSettings().code
  const ok = await request(port, 'POST', '/api/code/mcp/project-decision', { root, name: 'tracker', decision: 'approved' })
  assert.deepEqual(ok.json, { ok: true })
  const afterSave = settingsStore.loadSettings().code
  assert.equal(afterSave.mcpProjectServers[Object.keys(afterSave.mcpProjectServers).find((k) => samePath(k, root))].tracker, 'approved')
  assert.deepEqual(afterSave.permissions, before.permissions)
  assert.deepEqual(afterSave.mcpServers, before.mcpServers)

  const pendingNow = await request(port, 'GET', `/api/code/mcp/servers?root=${enc}`)
  assert.equal(pendingNow.json.servers.find((s) => s.name === 'tracker').status, 'disconnected', 'approuvé, lancé au prochain tour')

  const re = await request(port, 'POST', '/api/code/mcp/reconnect', { name: 'tracker', root })
  assert.equal(re.status, 200, re.text)
  assert.equal(re.json.ok, true)
  assert.equal(re.json.server.status, 'connected')
  assert.ok(re.json.server.tools > 0)
  const after = await request(port, 'GET', `/api/code/mcp/servers?root=${enc}`)
  assert.equal(after.json.servers.find((s) => s.name === 'tracker').status, 'connected')
  assert.equal((await request(port, 'POST', '/api/code/mcp/reconnect', { name: 'ghost', root })).status, 404)
  assert.equal((await request(port, 'POST', '/api/code/mcp/reconnect', { name: 'api', root })).status, 409)
  assert.equal((await request(port, 'POST', '/api/code/mcp/reconnect', {})).status, 400)

  assert.equal((await request(port, 'GET', '/api/code/mcp/servers', undefined, { host: 'evil.example' })).status, 403, 'hôte non local refusé')
  await dropServer('tracker', 'project')
  settingsStore.saveSettings({ code: { ...settingsStore.loadSettings().code, mcpServers: [] } })
})

test('/mcp : tableau des serveurs, erreurs, aide (configuration, approbation, permissions)', async () => {
  const root = tmp()
  fs.writeFileSync(path.join(root, '.mcp.json'), JSON.stringify({ mcpServers: { waiting: { command: 'node', args: ['x.js'] } } }))
  const settings = settingsWith({ mcpServers: [fakeServer(), { name: 'ghost', type: 'stdio', command: 'hector-mcp-command-that-does-not-exist', args: [], env: {}, enabled: true }] })
  assert.ok(commands.listCommands(root).some((c) => c.name === 'mcp'))
  const r = await commands.resolveInput('/mcp', { root, settings })
  assert.equal(r.type, 'info')
  const md = r.markdown
  assert.match(md, /\| fake \| utilisateur \| stdio \| connecté \| 1[12] \| 2 \|/)
  assert.match(md, /\| ghost \| utilisateur \| stdio \| erreur \| – \| – \|/)
  assert.match(md, /\| waiting \| projet \(\.mcp\.json\) \| stdio \| en attente d’approbation \|/)
  assert.match(md, /\*\*ghost\*\* : Commande introuvable/)
  assert.match(md, /Réglages › Hector Code › Serveurs MCP/)
  assert.match(md, /Réglages › Connecteurs/)
  assert.match(md, /`mcp__github`/)
  assert.match(md, /readOnlyHint/)
  const re = await commands.resolveInput('/mcp reconnect fake', { root, settings })
  assert.match(re.markdown, /^Serveur `fake` relancé\./)
  const bad = await commands.resolveInput('/mcp reconnect', { root, settings })
  assert.equal(bad.type, 'error')
  await dropServer('ghost')
})

test('fermeture générale : closeAll arrête tous les processus des serveurs', async () => {
  const { byName } = await load(userSettings, proj)
  const { pid } = await infoOf(byName)
  const roots = [...mcp._liveChildren].map((c) => c.pid)
  assert.ok(roots.length >= 1)
  await mcp.closeAll()
  assert.equal(mcp._pool.size, 0)
  assert.ok(await waitFor(() => !isAlive(pid) && roots.every((p) => !isAlive(p))), 'aucun processus restant')
  await assert.rejects(byName.mcp__fake__echo.execute({ text: 'x' }, {}), /not connected.*next turn/)
})
