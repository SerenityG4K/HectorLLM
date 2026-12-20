'use strict'

// Tests des serveurs de développement d'Hector Code (server/utils/code/preview.js et
// tools/preview.js, contrat §2.7) : configurations launch.json (.hector puis .claude),
// lancement réel (Node), attente du port, réutilisation, journal en anneau + fichier, échec
// avec fin du journal, délai dépassé, port occupé, commandes .cmd (npm) via cmd.exe,
// variables privées non transmises, permissions (règles Bash, mode plan, mode « url »),
// puis les outils avec Edge sans fenêtre (sautés s'il est absent).

const { describe, test, before, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const net = require('node:net')
const path = require('node:path')

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-preview-data-'))
process.env.HECTOR_DATA_DIR = dataDir

const preview = require('../utils/code/preview')
const previewTools = require('../utils/code/tools/preview')
const registry = require('../utils/code/tools/index')
const perms = require('../utils/code/permissions')
const headless = require('../utils/code/browser/headless')
const B = require('../utils/code/browser')

const EDGE = headless.findBrowser()
const tools = Object.fromEntries(previewTools.tools.map((t) => [t.name, t]))
const isWin = process.platform === 'win32'
const tempDirs = [dataDir]

function makeProject(prefix) {
  const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), `hector-code-preview-${prefix}-`)))
  tempDirs.push(dir)
  return dir
}

function freePort() {
  return new Promise((resolve) => {
    const s = net.createServer()
    s.listen(0, '127.0.0.1', () => {
      const { port } = s.address()
      s.close(() => resolve(port))
    })
  })
}

const SERVER_JS = `
const http = require('node:http')
const port = Number(process.argv[2])
console.log('PORT env=' + process.env.PORT + ' BROWSER=' + process.env.BROWSER + ' CUSTOM=' + process.env.CUSTOM + ' DATA=' + process.env.HECTOR_DATA_DIR)
setTimeout(() => {
  http.createServer((req, res) => {
    console.log(req.method + ' ' + req.url)
    if (req.url === '/fail') console.error('Error: something failed in the handler')
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
    res.end('<!doctype html><title>Appli de test</title><h1>Bonjour depuis le serveur de dev</h1>')
  }).listen(port, '127.0.0.1', () => console.log('\\u001b[32mlistening\\u001b[0m on ' + port))
}, 300)
`
const CRASH_JS = "console.log('starting'); console.error(\"Error: Cannot find module 'express'\"); process.exit(1)"
const IDLE_JS = "console.log('idle'); setInterval(() => {}, 1000)"

function writeLaunch(root, configurations, dir = '.hector') {
  fs.mkdirSync(path.join(root, dir), { recursive: true })
  fs.writeFileSync(path.join(root, dir, 'launch.json'), JSON.stringify({ version: '0.0.1', configurations }, null, 2))
}

function makeCtx(root, extra = {}) {
  return {
    sessionId: 'preview-test', root, projectRoot: root, dirs: [root], cwd: root, mode: 'default',
    settings: { code: { browserBackend: 'headless' } }, signal: new AbortController().signal, ...extra,
  }
}

async function run(tool, args, ctx) {
  const input = registry.validateInput(tool, registry.normalizeArgs(tool, args))
  return tool.execute(input, ctx)
}

function decide(tool, input, root, { mode = 'default', rules = { allow: [], deny: [] } } = {}) {
  const ctx = { root, dirs: [root], cwd: root, mode, sessionId: 'perm', dataDir }
  const args = registry.normalizeArgs(tool, input)
  return perms.decide({ tool, input: args, target: tool.target ? tool.target(args, ctx) : null, ctx, rules })
}

function alive(pid) {
  try { process.kill(pid, 0); return true } catch { return false }
}

let root
let port
let busyPort

before(async () => {
  root = makeProject('app')
  fs.writeFileSync(path.join(root, 'server.js'), SERVER_JS)
  fs.writeFileSync(path.join(root, 'crash.js'), CRASH_JS)
  fs.writeFileSync(path.join(root, 'idle.js'), IDLE_JS)
  port = await freePort()
  busyPort = await freePort()
  writeLaunch(root, [
    { name: 'web', runtimeExecutable: process.execPath, runtimeArgs: ['server.js', String(port)], port, env: { CUSTOM: 'oui' } },
    { name: 'crash', runtimeExecutable: process.execPath, runtimeArgs: ['crash.js'], port: await freePort() },
    { name: 'idle', runtimeExecutable: process.execPath, runtimeArgs: ['idle.js'], port: await freePort() },
    { name: 'busy', runtimeExecutable: process.execPath, runtimeArgs: ['idle.js'], port: busyPort },
    { name: 'perm', runtimeExecutable: 'node', runtimeArgs: ['server.js', '1234'], port: 1234 },
  ])
})

after(async () => {
  await preview.stopAll()
  await B.reset().catch(() => {})
  for (const d of tempDirs) {
    for (let i = 0; i < 5; i++) {
      try { fs.rmSync(d, { recursive: true, force: true }); break } catch { await new Promise((r) => setTimeout(r, 300)) }
    }
  }
})

describe('configurations launch.json', () => {
  test('fichier absent : erreur avec un exemple ; .claude en repli ; erreurs de format claires', () => {
    const empty = makeProject('empty')
    assert.deepEqual(preview.readLaunch(empty), { file: null, configurations: [] })
    assert.throws(() => preview.pickConfig(preview.readLaunch(empty)), /No dev server configuration: create \.hector\/launch\.json.*"runtimeExecutable": "npm"/s)
    writeLaunch(empty, [{ name: 'claude', runtimeExecutable: 'npm', runtimeArgs: ['run', 'dev'], port: 3000 }], '.claude')
    const viaClaude = preview.readLaunch(empty)
    assert.match(viaClaude.file, /\.claude[\\/]launch\.json$/)
    assert.deepEqual(viaClaude.configurations[0], { name: 'claude', runtimeExecutable: 'npm', runtimeArgs: ['run', 'dev'], port: 3000, url: 'http://localhost:3000', cwd: null, env: {} })
    assert.equal(preview.commandLine(viaClaude.configurations[0]), 'npm run dev')
    assert.equal(preview.commandLine({ runtimeExecutable: 'C:\\Program Files\\nodejs\\node.exe', runtimeArgs: ['a b.js'] }), '"C:\\\\Program Files\\\\nodejs\\\\node.exe" "a b.js"')
    fs.writeFileSync(path.join(empty, '.claude', 'launch.json'), '{ pas du json')
    assert.throws(() => preview.readLaunch(empty), /not valid JSON/)
    writeLaunch(empty, [{ name: 'x', runtimeExecutable: 'npm' }], '.claude')
    assert.throws(() => preview.readLaunch(empty), /needs "port"/)
    writeLaunch(empty, [{ name: 'x', runtimeExecutable: 'npm', port: 1 }, { name: 'X', runtimeExecutable: 'npm', port: 2 }], '.claude')
    assert.throws(() => preview.readLaunch(empty), /two configurations are named/)
    // .hector l'emporte sur .claude.
    writeLaunch(empty, [{ name: 'hector', runtimeExecutable: 'node', port: 4000, url: 'http://127.0.0.1:4000/app' }])
    assert.equal(preview.readLaunch(empty).configurations[0].url, 'http://127.0.0.1:4000/app')
  })

  test('choix de la configuration : nom insensible à la casse, plusieurs → nom requis', () => {
    const launch = preview.readLaunch(root)
    assert.equal(preview.pickConfig(launch, 'WEB').name, 'web')
    assert.throws(() => preview.pickConfig(launch), /several configurations: give name \(web, crash, idle, busy, perm\)/)
    assert.throws(() => preview.pickConfig(launch, 'nope'), /No configuration named "nope".*Configurations: web, crash/)
  })
})

describe('processus', () => {
  test('lancement, port attendu, journal (anneau + fichier), variables privées retirées, réutilisation, arrêt', async () => {
    process.env.PORT = '3999'
    let r
    try {
      r = await preview.start({ root, name: 'web' })
    } finally {
      delete process.env.PORT
    }
    const s = r.server
    assert.equal(r.reused, false)
    assert.equal(s.status, 'running')
    assert.match(s.id, /^preview_\d+$/)
    assert.equal(s.url, `http://localhost:${port}`)
    assert.ok(await preview.portOpen(port))
    await new Promise((res) => setTimeout(res, 200))
    const logs = preview.logs(s.id, { lines: 50 })
    assert.ok(logs.lines.some((l) => l === `listening on ${port}`), 'couleurs ANSI retirées')
    assert.ok(logs.lines.some((l) => l === 'PORT env=undefined BROWSER=none CUSTOM=oui DATA=undefined'), logs.lines.join('\n'))
    assert.ok(fs.readFileSync(s.logFile, 'utf8').includes(`listening on ${port}`))
    assert.ok(s.logFile.startsWith(path.join(dataDir, 'code-output', 'preview')))
    // Réutilisation.
    const again = await preview.start({ root, name: 'web' })
    assert.equal(again.reused, true)
    assert.equal(again.server.id, s.id)
    // Filtres du journal.
    await fetch(`http://127.0.0.1:${port}/fail`).then((x) => x.text())
    await new Promise((res) => setTimeout(res, 200))
    const errs = preview.logs(s.id, { level: 'error' })
    assert.deepEqual(errs.lines, ['Error: something failed in the handler'])
    assert.equal(errs.filtered, true)
    assert.deepEqual(preview.logs(s.id, { search: 'GET /FAIL' }).lines, ['GET /fail'])
    const listed = preview.list().find((x) => x.serverId === s.id)
    assert.deepEqual(Object.keys(listed).sort(), ['command', 'name', 'pid', 'port', 'root', 'serverId', 'startedAt', 'status', 'url'])
    const stopped = await preview.stop(s.id)
    assert.equal(stopped.stopped, true)
    assert.equal(s.status, 'stopped')
    assert.equal(await preview.portOpen(port), false)
    assert.equal(alive(s.pid), false)
  })

  test('échec au démarrage : statut failed, fin du journal ; délai dépassé : processus arrêté', async () => {
    const { server: c } = await preview.start({ root, name: 'crash' })
    assert.equal(c.status, 'failed')
    assert.equal(c.exitCode, 1)
    assert.ok(preview.tail(c).some((l) => l.includes("Cannot find module 'express'")))
    const t0 = Date.now()
    const { server: idle } = await preview.start({ root, name: 'idle', timeoutMs: 1500 })
    assert.ok(Date.now() - t0 < 6000)
    assert.equal(idle.status, 'failed')
    assert.equal(idle.timedOut, true)
    await new Promise((res) => setTimeout(res, 300))
    assert.equal(alive(idle.pid), false, 'processus arrêté après le délai')
  })

  test('port déjà occupé : erreur explicite (PreviewStart url proposé)', async () => {
    const blocker = net.createServer().listen(busyPort, '127.0.0.1')
    await new Promise((r) => blocker.once('listening', r))
    try {
      await assert.rejects(preview.start({ root, name: 'busy' }), (err) => err.code === 'EADDRINUSE' && /Port \d+ is already in use.*PreviewStart \{"url": "http:\/\/localhost:\d+"\}/.test(err.message))
    } finally {
      blocker.close()
    }
  })

  test('commande .cmd (npm) lancée par cmd.exe', { skip: !isWin && 'Windows seulement' }, async () => {
    const npmFound = String(process.env.PATH || process.env.Path || '').split(path.delimiter).some((d) => fs.existsSync(path.join(d, 'npm.cmd')))
    if (!npmFound) return
    const proj = makeProject('npm')
    writeLaunch(proj, [{ name: 'npm', runtimeExecutable: 'npm', runtimeArgs: ['--version'], port: await freePort() }])
    const { server: s } = await preview.start({ root: proj, timeoutMs: 20000 })
    assert.equal(s.status, 'failed', 'npm --version se termine sans ouvrir de port')
    assert.equal(s.exitCode, 0)
    assert.ok(preview.tail(s).some((l) => /^\d+\.\d+\.\d+$/.test(l)), preview.tail(s).join('\n'))
  })
})

describe('permissions de PreviewStart', () => {
  test('commande : règles Bash / PowerShell, mode plan refusé ; url : règles du navigateur', () => {
    const asked = decide(tools.PreviewStart, { name: 'perm' }, root)
    assert.equal(asked.behavior, 'ask')
    assert.match(asked.reason, /node server\.js 1234/)
    assert.ok(asked.suggestions.some((x) => x.rule === 'PreviewStart(node server.js:*)'))
    assert.equal(decide(tools.PreviewStart, { name: 'perm' }, root, { rules: { allow: ['Bash(node:*)'], deny: [] } }).behavior, 'allow')
    assert.equal(decide(tools.PreviewStart, { name: 'perm' }, root, { rules: { allow: ['PreviewStart(node server.js:*)'], deny: [] } }).behavior, 'allow')
    assert.equal(decide(tools.PreviewStart, { name: 'perm' }, root, { rules: { allow: ['Browser'], deny: [] } }).behavior, 'ask', 'la famille Browser ne couvre pas une commande')
    assert.equal(decide(tools.PreviewStart, { name: 'perm' }, root, { rules: { allow: [], deny: ['Bash(node:*)'] } }).behavior, 'deny')
    assert.equal(decide(tools.PreviewStart, { name: 'perm' }, root, { mode: 'plan' }).behavior, 'deny')
    assert.equal(decide(tools.PreviewStart, { name: 'perm' }, root, { mode: 'bypassPermissions' }).behavior, 'allow')
    assert.equal(decide(tools.PreviewStart, { url: 'http://localhost:5173' }, root).behavior, 'allow')
    const ext = decide(tools.PreviewStart, { url: 'https://example.org' }, root)
    assert.equal(ext.behavior, 'ask')
    assert.match(ext.reason, /Ouvrir example\.org/)
    assert.equal(decide(tools.PreviewStart, { url: 'https://example.org' }, root, { rules: { allow: ['Browser(domain:example.org)'], deny: [] } }).behavior, 'allow')
    assert.equal(decide(tools.PreviewStart, { url: 'https://example.org' }, root, { rules: { allow: [], deny: ['Browser(domain:example.org)'] } }).behavior, 'deny')
    assert.equal(decide(tools.PreviewStart, { url: 'http://localhost:5173' }, root, { mode: 'plan' }).behavior, 'deny')
    assert.equal(decide(tools.PreviewStart, { name: 'inconnue' }, root).behavior, 'allow', 'rien n’est lancé : l’exécution explique l’erreur')
    for (const n of ['PreviewStop', 'PreviewList', 'PreviewLogs']) assert.equal(decide(tools[n], n === 'PreviewList' ? {} : { serverId: 'preview_1' }, root, { mode: 'plan' }).behavior, 'allow', n)
  })

  test('registre : PreviewStart et PreviewList non différés, PreviewStart charge PreviewLogs et PreviewStop', () => {
    const set = registry.buildToolset({ settings: { code: {} }, toolSearch: 'always', shellInfo: { bash: null, powershell: null } })
    const sent = set.definitions.map((d) => d.function.name)
    assert.ok(sent.includes('PreviewStart') && sent.includes('PreviewList'))
    assert.ok(set.deferred.includes('PreviewLogs') && set.deferred.includes('PreviewStop'))
    assert.equal(tools.PreviewStart.kind, 'exec')
    assert.deepEqual(registry.normalizeArgs(tools.PreviewLogs, { id: 3, level: 'errors', limit: 5 }), { serverId: 'preview_3', level: 'error', lines: 5 })
  })
})

describe('outils Preview* avec Edge sans fenêtre', { skip: !EDGE && 'Edge / Chrome absent' }, () => {
  before(() => B.configure({ idleMs: 0 }))
  after(async () => {
    await preview.stopAll()
    await B.reset()
  })

  test('PreviewList, PreviewStart (ouvre la page), réutilisation, PreviewLogs, PreviewStop', async () => {
    const loaded = []
    const ctx = makeCtx(root, { toolset: { deferred: ['PreviewLogs', 'PreviewStop', 'BrowserReadPage'] }, loadTools: (n) => loaded.push(...n) })
    const list0 = await run(tools.PreviewList, {}, ctx)
    assert.deepEqual(list0.display.configurations, ['web', 'crash', 'idle', 'busy', 'perm'])
    const r = await run(tools.PreviewStart, { name: 'web' }, ctx)
    assert.deepEqual(Object.keys(r.display).sort(), ['command', 'name', 'pid', 'port', 'reused', 'serverId', 'status', 'tabId', 'url'])
    assert.equal(r.display.status, 'running')
    assert.equal(r.display.reused, false)
    assert.match(r.display.tabId, /^t[a-z0-9]+$/)
    assert.match(r.output, /Started the dev server "web" \(.*server\.js \d+, preview_\d+, pid \d+\): http:\/\/localhost:\d+ is up\./)
    assert.match(r.output, /Opened it in tab t[a-z0-9]+ — "Appli de test" \(HTTP 200\)/)
    assert.match(r.output, /\nNext: read the page with BrowserReadPage/)
    assert.deepEqual(loaded, ['PreviewLogs', 'PreviewStop', 'BrowserReadPage'])
    assert.equal(B.findPage(r.display.tabId).title, 'Appli de test')
    const again = await run(tools.PreviewStart, { name: 'web' }, ctx)
    assert.equal(again.display.reused, true)
    assert.equal(again.display.serverId, r.display.serverId)
    assert.match(again.output, /is already running/)
    const logs = await run(tools.PreviewLogs, { serverId: r.display.serverId, search: 'GET /' }, ctx)
    assert.deepEqual(Object.keys(logs.display).sort(), ['filtered', 'lines', 'name', 'serverId', 'total'])
    assert.ok(logs.display.lines.length >= 2, 'deux chargements de la page')
    assert.equal(logs.display.filtered, true)
    const list = await run(tools.PreviewList, {}, ctx)
    assert.ok(list.display.servers.some((s) => s.serverId === r.display.serverId && s.status === 'running'))
    const stop = await run(tools.PreviewStop, { serverId: r.display.serverId }, ctx)
    assert.deepEqual(stop.display, { serverId: r.display.serverId, name: 'web', stopped: true })
    const twice = await run(tools.PreviewStop, { serverId: r.display.serverId }, ctx)
    assert.equal(twice.display.stopped, false)
    await assert.rejects(run(tools.PreviewStop, { serverId: 'preview_999' }, ctx), /No dev server "preview_999"/)
  })

  test('PreviewStart : échec avec fin du journal (isError), mode url, fichier absent', async () => {
    const ctx = makeCtx(root)
    const fail = await run(tools.PreviewStart, { name: 'crash' }, ctx)
    assert.equal(fail.isError, true)
    assert.equal(fail.display.status, 'failed')
    assert.ok(fail.display.logTail.some((l) => l.includes('Cannot find module')))
    assert.match(fail.output, /stopped before port \d+ answered \(exit code 1\)/)
    assert.match(fail.output, /\nNext: fix the error shown above/)
    const site = await preview.start({ root, name: 'web' })
    const viaUrl = await run(tools.PreviewStart, { url: `http://127.0.0.1:${site.server.port}/` }, ctx)
    assert.equal(viaUrl.display.serverId, null)
    assert.match(viaUrl.output, /Opened http:\/\/127\.0\.0\.1:\d+\/ — "Appli de test" \(HTTP 200\) in tab t/)
    await preview.stop(site.server.id)
    const empty = makeProject('noconf')
    await assert.rejects(run(tools.PreviewStart, {}, makeCtx(empty)), /No dev server configuration: create \.hector\/launch\.json/)
    const listEmpty = await run(tools.PreviewList, {}, makeCtx(empty))
    assert.match(listEmpty.output, /No launch\.json in this project/)
  })
})
