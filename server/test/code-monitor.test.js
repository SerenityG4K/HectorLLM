'use strict'

// Tests de l'outil Monitor de Hector Code (server/utils/code/tools/monitor.js) : contrat,
// tolérances, commandes Git Bash / PowerShell (lots, débit, fins, échéance, TaskStop,
// TaskOutput), permissions, WebSocket local (serveur node:http, trames écrites à la main)
// et refus des adresses locales ou privées.

const { describe, test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const crypto = require('node:crypto')

// Dossier de données jetable AVANT tout require du serveur (fichiers de sortie des tâches).
const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-monitor-data-'))
process.env.HECTOR_DATA_DIR = dataDir

const monitorModule = require('../utils/code/tools/monitor')
const { Monitor, setDeps, checkPublicHost, parseWsUrl, resolveTimeout, formatDuration } = monitorModule
const shellModule = require('../utils/code/tools/shell')
const { detectShells, ShellManager } = shellModule
const TaskOutput = shellModule.tools.find((t) => t.name === 'TaskOutput')
const TaskStop = shellModule.tools.find((t) => t.name === 'TaskStop')
const { SessionTasks } = require('../utils/code/background')
const registry = require('../utils/code/tools/index')
const perms = require('../utils/code/permissions')
const { toPosix } = require('../utils/code/paths')

const isWin = process.platform === 'win32'
const shellInfo = detectShells()
const FIXTURE = toPosix(path.join(__dirname, 'fixtures', 'monitor-emitter.js'))

const tempDirs = [dataDir]
function makeDir(prefix) {
  const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), `hector-code-monitor-${prefix}-`)))
  tempDirs.push(dir)
  return dir
}
const root = makeDir('root')

const managers = []
const servers = []
let ctxSeq = 0

function makeCtx(extra = {}) {
  const n = ++ctxSeq
  const shells = new ShellManager(`monitor-test-${n}`)
  managers.push(shells)
  const background = new SessionTasks(`monitor-test-${n}`, { persistIds: false })
  const notes = []
  // Chaque appel à notify, tel quel (le registre fusionne les lots non livrés).
  background.onNotify((note) => notes.push(JSON.parse(JSON.stringify(note))))
  return {
    sessionId: `monitor-test-${n}`,
    root,
    dirs: [root],
    cwd: root,
    platform: process.platform,
    shellInfo,
    settings: {},
    signal: new AbortController().signal,
    shells,
    background,
    toolCallId: 'call_monitor',
    notes,
    ...extra,
  }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

async function waitFor(predicate, ms = 20000, step = 25) {
  const deadline = Date.now() + ms
  while (Date.now() < deadline) {
    if (await predicate()) return true
    await sleep(step)
  }
  return false
}

const finalNotes = (ctx) => ctx.notes.filter((n) => n.status !== 'running')
const runningNotes = (ctx) => ctx.notes.filter((n) => n.status === 'running')
const allEvents = (ctx) => ctx.notes.flatMap((n) => n.events || [])

async function waitFinal(ctx, ms = 20000) {
  assert.ok(await waitFor(() => finalNotes(ctx).length > 0, ms), `aucune notification de fin : ${JSON.stringify(ctx.notes)}`)
  return finalNotes(ctx)[0]
}

function isAlive(pid) {
  try { process.kill(pid, 0); return true } catch (err) { return err.code === 'EPERM' }
}

async function readPid(file) {
  assert.ok(await waitFor(() => fs.existsSync(file) && fs.readFileSync(file, 'utf8').trim() !== ''), `PID absent : ${file}`)
  return Number(fs.readFileSync(file, 'utf8').trim())
}

function withLimits(limits, extra = {}) {
  return setDeps({ ...extra, limits })
}

after(async () => {
  for (const m of managers) m.killAll()
  for (const s of servers) {
    for (const c of s.state.connections) c.socket.destroy()
    s.server.close()
  }
  await sleep(500)
  for (const dir of tempDirs) {
    assert.ok(path.basename(dir).startsWith('hector-code-monitor-'))
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
})

// ---------------------------------------------------------------------------

describe('contrat et tolérances', () => {
  test('objet outil conforme au contrat', () => {
    assert.equal(Monitor.name, 'Monitor')
    assert.equal(Monitor.label, 'Moniteur')
    assert.equal(Monitor.kind, 'exec')
    assert.equal(Monitor.readOnly, false)
    assert.equal(Monitor.deferred, true)
    assert.equal(Monitor.mainOnly, true)
    assert.equal(Monitor.enabled({ shellInfo: { bash: null, powershell: null }, platform: 'linux' }), true, 'WebSocket possible sans shell')
    assert.match(Monitor.searchHint, /tail/)
    assert.match(Monitor.searchHint, /websocket/i)
    assert.deepEqual(Object.keys(Monitor.inputSchema.properties).sort(), ['command', 'description', 'shell', 'timeout_ms', 'ws'])
    assert.deepEqual(Monitor.inputSchema.required, ['description'])
    assert.equal(Monitor.inputSchema.additionalProperties, false)
    assert.deepEqual(Monitor.inputSchema.properties.shell.enum, ['bash', 'powershell'])
    assert.equal(Monitor.inputSchema.properties.timeout_ms.default, 300000)
    for (const re of [/run_in_background/, /--line-buffered/, /Select-String/, /timeout_ms/, /1800000/, /binary frame/, /TaskStop/, /TaskOutput/, /silence is not success/i]) {
      assert.match(Monitor.description, re)
    }
    assert.ok(monitorModule.tools.includes(Monitor))
  })

  test('registre : outil différé, absent des sous-agents', () => {
    const none = { bash: null, powershell: null }
    const main = registry.buildToolset({ shellInfo: none, toolSearch: 'always' })
    assert.ok(main.byName.Monitor, 'Monitor activé même sans shell')
    assert.ok(main.deferred.includes('Monitor'))
    const sub = registry.buildToolset({ shellInfo: none, toolSearch: 'always', isSubagent: true })
    assert.equal(sub.byName.Monitor, undefined)
  })

  test('normalize : arguments approximatifs réparés (idempotent)', () => {
    const norm = (raw) => registry.validateInput(Monitor, registry.normalizeArgs(Monitor, raw))
    assert.deepEqual(norm({ url: 'wss://feed.example.com/x', protocols: 'v1, v2, v1' }), {
      ws: { url: 'wss://feed.example.com/x', protocols: ['v1', 'v2'] },
      description: 'WebSocket wss://feed.example.com/x',
      timeout_ms: 300000,
    })
    assert.deepEqual(norm({ command: ' wss://feed.example.com/x ', description: 'feed' }).ws, { url: 'wss://feed.example.com/x' })
    assert.deepEqual(norm({ ws: 'wss://feed.example.com/x', description: 'feed' }).ws, { url: 'wss://feed.example.com/x' })
    assert.deepEqual(norm({ ws: { uri: 'wss://feed.example.com/x', protocol: 'v1' }, description: 'feed' }).ws, { url: 'wss://feed.example.com/x', protocols: ['v1'] })
    assert.deepEqual(norm({ cmd: 'tail -f app.log', timeout: '2m', shell: 'pwsh', title: 'tail app log' }), {
      command: 'tail -f app.log', timeout_ms: 120000, shell: 'powershell', description: 'tail app log',
    })
    assert.deepEqual(norm({ command: 'ls', timeout_seconds: 30, shell: 'Git Bash' }), { command: 'ls', timeout_ms: 30000, shell: 'bash', description: 'ls' })
    assert.deepEqual(norm({ command: 'ls', description: 'd', timeout_ms: '90s', shell: 'auto' }), { command: 'ls', description: 'd', timeout_ms: 90000 })
    const once = Monitor.normalize({ url: 'wss://a.example/x', protocol: ['b', 'b'], timeout_minutes: 1 })
    assert.deepEqual(Monitor.normalize(once), once)
    assert.throws(() => norm({ command: 'ls', description: 'd', shell: 'cmd' }), /shell/)
  })

  test('échéance : défaut, secondes, plafond', () => {
    assert.deepEqual(resolveTimeout(undefined), { timeoutMs: 300000, capped: false })
    assert.deepEqual(resolveTimeout(600), { timeoutMs: 600000, capped: false })
    assert.deepEqual(resolveTimeout(1500), { timeoutMs: 1500, capped: false })
    assert.deepEqual(resolveTimeout(5000000), { timeoutMs: 1800000, capped: true })
    assert.equal(formatDuration(300000), '5m')
    assert.equal(formatDuration(90000), '1m30s')
    assert.equal(formatDuration(2000), '2s')
  })

  test('URL WebSocket : schémas, fragments, identifiants', () => {
    assert.equal(parseWsUrl('https://x.example.com/a?b=1#frag').href, 'wss://x.example.com/a?b=1')
    assert.equal(parseWsUrl('http://x.example.com/a').href, 'ws://x.example.com/a')
    assert.equal(parseWsUrl('stream.example.com/feed').href, 'wss://stream.example.com/feed')
    assert.throws(() => parseWsUrl('ftp://x.example.com'), /Unsupported URL scheme "ftp:"/)
    assert.throws(() => parseWsUrl('wss://u:p@x.example.com'), /credentials/)
    assert.throws(() => parseWsUrl(''), /ws\.url is empty/)
    assert.throws(() => parseWsUrl('pas une url'), /Invalid WebSocket URL/)
  })

  test('sources : exactement une, erreurs actionnables', async () => {
    const ctx = makeCtx()
    await assert.rejects(Monitor.prepare({ command: 'ls', ws: { url: 'wss://a.example.com' }, description: 'd' }, ctx), /either command or ws, not both/)
    await assert.rejects(Monitor.execute({ description: 'd' }, ctx), /needs a source: command .* or ws/)
    await assert.rejects(Monitor.prepare({ ws: { url: 'wss://a.example.com', protocols: ['a b'] }, description: 'd' }, ctx), /Invalid WebSocket subprotocol "a b"/)
    await assert.rejects(Monitor.execute({ command: '   ', description: 'd' }, ctx), /needs a source/)
    await assert.rejects(Monitor.execute({ command: '```bash\n\n```', description: 'd' }, ctx), /The command is empty/)
    assert.deepEqual(ctx.background.list(), [], 'aucune tâche créée')
  })

  test('shell indisponible : erreurs claires', async () => {
    const none = makeCtx({ shellInfo: { bash: null, powershell: null } })
    await assert.rejects(Monitor.execute({ command: 'ls', description: 'd' }, none), /No shell is available.*ws parameter/)
    const psOnly = makeCtx({ shellInfo: { bash: null, powershell: 'C:/pwsh.exe' } })
    await assert.rejects(Monitor.execute({ command: 'ls', shell: 'bash', description: 'd' }, psOnly), /Bash is not available.*shell: "powershell"/)
    const bashOnly = makeCtx({ shellInfo: { bash: '/bin/bash', powershell: null } })
    await assert.rejects(Monitor.prepare({ command: 'ls', shell: 'powershell', description: 'd' }, bashOnly), /PowerShell is not available.*shell: "bash"/)
    assert.deepEqual(none.background.list(), [])
  })

  test('target et prepare (aperçu de la demande)', async () => {
    const both = { shellInfo: { bash: '/bin/bash', powershell: 'pwsh' } }
    assert.deepEqual(Monitor.target({ command: 'tail -f a.log', description: 'd' }, both), { command: 'tail -f a.log', shell: 'bash' })
    assert.deepEqual(Monitor.target({ command: 'Get-Content a.log -Wait', shell: 'powershell', description: 'd' }, both), { command: 'Get-Content a.log -Wait', shell: 'powershell' })
    assert.deepEqual(Monitor.target({ command: 'ls', description: 'd' }, { shellInfo: { bash: null, powershell: 'pwsh' } }), { command: 'ls', shell: 'powershell' })
    assert.deepEqual(Monitor.target({ ws: { url: 'wss://feed.example.com/x#y' }, description: 'd' }, both), { url: 'wss://feed.example.com/x' })
    const { preview } = await Monitor.prepare({ command: 'rm -rf /', description: 'wipe' }, both)
    assert.equal(preview.type, 'command')
    assert.equal(preview.shell, 'bash')
    assert.equal(preview.command, 'rm -rf /')
    assert.equal(preview.description, 'wipe')
    assert.equal(typeof preview.danger, 'string')
    assert.equal((await Monitor.prepare({ command: 'tail -f a.log', description: 'd' }, both)).preview.danger, null)
    const restore = setDeps({ checkAddress: async () => {} })
    try {
      assert.deepEqual((await Monitor.prepare({ ws: { url: 'wss://feed.example.com/x' }, description: 'feed' }, both)).preview, { type: 'monitor', url: 'wss://feed.example.com/x', description: 'feed' })
    } finally { restore() }
  })
})

// ---------------------------------------------------------------------------

describe('permissions (règles Bash / PowerShell)', () => {
  const NO_RULES = { allow: [], deny: [] }
  const SHELLS = { shellInfo: { bash: '/bin/bash', powershell: 'pwsh' } }
  function decide(raw, { mode = 'default', rules = NO_RULES } = {}) {
    const input = registry.validateInput(Monitor, registry.normalizeArgs(Monitor, raw))
    return perms.decide({ tool: Monitor, input, target: Monitor.target(input, SHELLS), ctx: { root, mode, dataDir }, rules })
  }

  test('commande en lecture seule autorisée, écriture demandée, règle Bash(...) appliquée', () => {
    assert.equal(decide({ command: 'git log --oneline', description: 'd' }).behavior, 'allow')
    assert.equal(decide({ command: 'tail -f logs/app.log | grep --line-buffered ERROR', description: 'd' }).behavior, 'allow')
    const write = decide({ command: 'npm run dev', description: 'dev server' })
    assert.equal(write.behavior, 'ask')
    assert.ok(write.reason.length > 0)
    assert.equal(decide({ command: 'npm run dev', description: 'd' }, { rules: { allow: ['Bash(npm run dev:*)'], deny: [] } }).behavior, 'allow')
    assert.equal(decide({ command: 'rm -rf build', description: 'd' }, { rules: { allow: ['Bash'], deny: ['Bash(rm:*)'] } }).behavior, 'deny')
    assert.equal(decide({ command: 'npm run dev', description: 'd' }, { mode: 'plan' }).behavior, 'deny')
    assert.equal(decide({ command: 'git log --oneline', description: 'd' }, { mode: 'plan' }).behavior, 'allow')
    assert.equal(decide({ command: 'npm run dev', description: 'd' }, { mode: 'bypassPermissions' }).behavior, 'allow')
  })

  test('commande PowerShell analysée comme PowerShell', () => {
    assert.equal(decide({ command: 'Get-Content app.log -Wait -Tail 0', shell: 'powershell', description: 'd' }).behavior, 'allow')
    assert.equal(decide({ command: 'Copy-Item a.txt b.txt', shell: 'powershell', description: 'd' }).behavior, 'ask')
    assert.equal(decide({ command: 'Copy-Item a.txt b.txt', shell: 'powershell', description: 'd' }, { rules: { allow: ['PowerShell(Copy-Item:*)'], deny: [] } }).behavior, 'allow')
    // Commande dangereuse : seule une règle exacte l'autorise (comme pour PowerShell lui-même).
    assert.equal(decide({ command: 'Remove-Item build -Recurse', shell: 'powershell', description: 'd' }, { rules: { allow: ['PowerShell(Remove-Item:*)'], deny: [] } }).behavior, 'ask')
    assert.equal(decide({ command: 'Remove-Item build -Recurse', shell: 'powershell', description: 'd' }, { rules: { allow: ['PowerShell(Remove-Item build -Recurse)'], deny: [] } }).behavior, 'allow')
  })

  test('WebSocket : toujours demandé (sauf règle ou bypass), refusé en mode plan', () => {
    const d = decide({ ws: { url: 'wss://feed.example.com/x' }, description: 'feed' })
    assert.equal(d.behavior, 'ask')
    assert.match(d.reason, /Connexion WebSocket à feed\.example\.com/)
    assert.equal(decide({ ws: { url: 'wss://feed.example.com/x' }, description: 'feed' }, { rules: { allow: ['Monitor'], deny: [] } }).behavior, 'allow')
    assert.equal(decide({ ws: { url: 'wss://feed.example.com/x' }, description: 'feed' }, { mode: 'bypassPermissions' }).behavior, 'allow')
    assert.equal(decide({ ws: { url: 'wss://feed.example.com/x' }, description: 'feed' }, { mode: 'plan' }).behavior, 'deny')
  })
})

// ---------------------------------------------------------------------------

describe('commande Git Bash', { concurrency: false, skip: !shellInfo.bash && 'bash introuvable' }, () => {
  test('lancement, événements regroupés, fin normale', async () => {
    const restore = withLimits({ batchMs: 300 })
    try {
      const ctx = makeCtx()
      const command = `node "${FIXTURE}" lines 5 3 1500 0`
      const res = await Monitor.execute({ command, description: 'fixture lines' }, ctx)
      assert.match(res.output, /^Monitor started with task ID: monitor_1 \(bash, stops automatically after 5m\)\./)
      assert.match(res.output, /TaskOutput with task_id "monitor_1"/)
      assert.match(res.output, /Full output: .+task-monitor_1\.log$/)
      assert.deepEqual(res.display, { taskId: 'monitor_1', command, description: 'fixture lines', timeoutMs: 300000, shell: 'bash' })
      const entry = ctx.background.get('monitor_1')
      assert.equal(entry.kind, 'monitor')
      assert.equal(entry.status, 'running')
      assert.equal(entry.command, command)
      assert.equal(ctx.background.list()[0].shell, 'bash')

      const final = await waitFinal(ctx)
      const first = ctx.notes[0]
      assert.equal(first.status, 'running')
      assert.equal(first.kind, 'monitor')
      assert.deepEqual(first.events, ['line 1', 'line 2', 'line 3'])
      assert.equal(first.summary, 'Monitor "fixture lines" emitted 3 events')
      assert.deepEqual(allEvents(ctx), ['line 1', 'line 2', 'line 3', 'line 4', 'line 5'])
      assert.equal(finalNotes(ctx).length, 1)
      assert.equal(final.status, 'completed')
      assert.equal(final.summary, 'Monitor "fixture lines" ended: the command exited with code 0 (5 events).')
      assert.ok(final.outputFile)
      assert.equal(entry.status, 'completed')
      assert.equal(entry.exitCode, 0)
      assert.match(fs.readFileSync(entry.outputFile, 'utf8'), /line 1\nline 2\nline 3\nline 4\nline 5\n/)
    } finally { restore() }
  })

  test('lots de taille bornée, résumé cumulé des lots non livrés', async () => {
    const restore = withLimits({ batchMs: 1500, batchMax: 4 })
    try {
      const ctx = makeCtx()
      await Monitor.execute({ command: `node "${FIXTURE}" lines 10 10 3500 0`, description: 'burst' }, ctx)
      assert.ok(await waitFor(() => runningNotes(ctx).length >= 3))
      assert.deepEqual(runningNotes(ctx).map((n) => n.events.length), [4, 4, 2])
      assert.equal(runningNotes(ctx)[1].summary, 'Monitor "burst" emitted 8 events')
      assert.equal(runningNotes(ctx)[2].summary, 'Monitor "burst" emitted 10 events')
      // Le registre a fusionné les lots non livrés en une seule notification.
      assert.equal(ctx.background.notes.length, 1)
      assert.equal(ctx.background.notes[0].events.length, 10)
      const final = await waitFinal(ctx)
      assert.equal(final.status, 'completed')
      assert.equal(final.events, undefined)
    } finally { restore() }
  })

  test('débit borné : lignes en trop comptées et signalées, gardées dans le fichier et pour TaskOutput', async () => {
    const restore = withLimits({ batchMs: 200, rateMaxEvents: 5, rateWindowMs: 1500, floodStopMs: 60000 })
    try {
      const ctx = makeCtx()
      await Monitor.execute({ command: `node "${FIXTURE}" lines 20 20 2800 0`, description: 'noisy' }, ctx)
      const final = await waitFinal(ctx)
      const events = allEvents(ctx)
      assert.deepEqual(events.slice(0, 5), ['line 1', 'line 2', 'line 3', 'line 4', 'line 5'])
      assert.ok(events.some((e) => /^\[rate limit reached \(5 events or \d+ characters per minute\)/.test(e)), events.join('\n'))
      assert.ok(events.includes('[15 lines skipped by the rate limit; they are in the output file]'), events.join('\n'))
      assert.ok(!events.includes('line 6'))
      assert.equal(final.status, 'completed')
      assert.match(final.summary, /\(5 events, 15 lines skipped by the rate limit\)/)
      const entry = ctx.background.get('monitor_1')
      assert.match(fs.readFileSync(entry.outputFile, 'utf8'), /line 20\n/)
      const read = await TaskOutput.execute({ task_id: 'monitor_1' }, ctx)
      assert.match(read.output, /line 1\n[\s\S]*line 20/)
      assert.match(read.output, /<status>completed<\/status>/)
    } finally { restore() }
  })

  test('flot continu : moniteur arrêté automatiquement, processus tué', async () => {
    const restore = withLimits({ batchMs: 100, rateMaxEvents: 3, rateWindowMs: 400, floodStopMs: 1200 })
    try {
      const ctx = makeCtx()
      const pidFile = path.join(makeDir('flood'), 'pid')
      await Monitor.execute({ command: `node "${FIXTURE}" forever 10 "${toPosix(pidFile)}"`, description: 'firehose' }, ctx)
      const pid = await readPid(pidFile)
      const final = await waitFinal(ctx)
      assert.equal(final.status, 'killed')
      assert.match(final.summary, /^Monitor "firehose" was stopped automatically: it kept exceeding the rate limit \(3 events per minute\)/)
      assert.match(final.summary, /tighter filter/)
      assert.equal(ctx.background.get('monitor_1').status, 'killed')
      assert.ok(await waitFor(() => !isAlive(pid), 10000), 'le processus surveillé doit être tué')
    } finally { restore() }
  })

  test('fin en échec : code de sortie rapporté', async () => {
    const restore = withLimits({ batchMs: 200 })
    try {
      const ctx = makeCtx()
      await Monitor.execute({ command: `node "${FIXTURE}" lines 2 0 0 3`, description: 'failing job' }, ctx)
      const final = await waitFinal(ctx)
      assert.equal(final.status, 'failed')
      assert.match(final.summary, /^Monitor "failing job" ended: the command failed with exit code 3 \(2 events\)\./)
      assert.deepEqual(allEvents(ctx), ['line 1', 'line 2'])
      const entry = ctx.background.get('monitor_1')
      assert.equal(entry.status, 'failed')
      assert.equal(entry.exitCode, 3)
    } finally { restore() }
  })

  test('stdout et stderr sont des événements ; lignes longues tronquées', async () => {
    const restore = withLimits({ batchMs: 200 })
    try {
      const ctx = makeCtx()
      await Monitor.execute({ command: `node "${FIXTURE}" both`, description: 'both streams' }, ctx)
      await waitFinal(ctx)
      assert.deepEqual(allEvents(ctx).sort(), ['err line', 'out line'])

      const ctx2 = makeCtx()
      await Monitor.execute({ command: `node "${FIXTURE}" long 5000`, description: 'long line' }, ctx2)
      await waitFinal(ctx2)
      const [event] = allEvents(ctx2)
      assert.equal(event, `${'x'.repeat(2000)} … [3000 more characters in the output file]`)
      assert.match(fs.readFileSync(ctx2.background.get('monitor_1').outputFile, 'utf8'), /^x{5000}\n/)
    } finally { restore() }
  })

  test('échéance : arrêt et UNE notification de fin', async () => {
    const restore = withLimits({ batchMs: 200 })
    try {
      const ctx = makeCtx()
      const pidFile = path.join(makeDir('deadline'), 'pid')
      const res = await Monitor.execute({ command: `node "${FIXTURE}" forever 200 "${toPosix(pidFile)}"`, description: 'ticks', timeout_ms: 3000 }, ctx)
      assert.match(res.output, /stops automatically after 3s/)
      assert.equal(res.display.timeoutMs, 3000)
      const final = await waitFinal(ctx)
      assert.equal(final.status, 'completed')
      // Machine très chargée : le processus peut ne rien avoir écrit avant l'échéance.
      if (allEvents(ctx).includes('tick 1')) {
        assert.match(final.summary, /^Monitor "ticks" expired after 3s \(timeout_ms\) with \d+ events? and was stopped\. Call Monitor again to re-arm it/)
      } else {
        assert.match(final.summary, /^Monitor "ticks" expired after 3s \(timeout_ms\) with no events and was stopped/)
      }
      if (fs.existsSync(pidFile) && fs.readFileSync(pidFile, 'utf8').trim()) {
        const pid = Number(fs.readFileSync(pidFile, 'utf8').trim())
        assert.ok(await waitFor(() => !isAlive(pid), 10000), 'processus tué à l’échéance')
      }
      await sleep(700)
      assert.equal(finalNotes(ctx).length, 1, 'une seule notification de fin')
      assert.equal(ctx.notes[ctx.notes.length - 1].status, 'completed', 'rien après la fin')

      const quiet = makeCtx()
      await Monitor.execute({ command: `node "${FIXTURE}" forever 0`, description: 'silent', timeout_ms: 1000 }, quiet)
      const silent = await waitFinal(quiet)
      assert.match(silent.summary, /expired after 1s \(timeout_ms\) with no events.*grep --line-buffered/)
      assert.equal(silent.events, undefined)
    } finally { restore() }
  })

  test('TaskStop : arrêt sans notification, arbre de processus tué', async () => {
    const restore = withLimits({ batchMs: 150 })
    try {
      const ctx = makeCtx()
      const pidFile = path.join(makeDir('stop'), 'pid')
      await Monitor.execute({ command: `node "${FIXTURE}" forever 100 "${toPosix(pidFile)}"`, description: 'ticks to stop' }, ctx)
      const pid = await readPid(pidFile)
      assert.ok(await waitFor(() => runningNotes(ctx).length > 0))
      const before = ctx.notes.length
      const res = await TaskStop.execute({ task_id: 'monitor 1' }, ctx)
      assert.equal(res.output, 'Successfully stopped task: monitor_1 (ticks to stop)')
      assert.deepEqual(res.display, { id: 'monitor_1', kind: 'monitor', command: `node "${FIXTURE}" forever 100 "${toPosix(pidFile)}"`, status: 'killed', killed: true })
      const entry = ctx.background.get('monitor_1')
      assert.equal(entry.status, 'killed')
      assert.ok(await waitFor(() => !isAlive(pid), 10000), 'processus tué')
      await sleep(600)
      assert.equal(ctx.notes.length, before, 'aucune notification après TaskStop')
      assert.deepEqual(finalNotes(ctx), [])
    } finally { restore() }
  })

  test('arrêt par l’utilisateur (interface) : notification « stopped by the user »', async () => {
    const restore = withLimits({ batchMs: 150 })
    try {
      const ctx = makeCtx()
      await Monitor.execute({ command: `node "${FIXTURE}" forever 100`, description: 'user stop' }, ctx)
      assert.ok(await waitFor(() => runningNotes(ctx).length > 0))
      assert.equal(ctx.background.stop('monitor_1', { source: 'user' }), true)
      const final = await waitFinal(ctx)
      assert.equal(final.status, 'killed')
      assert.match(final.summary, /^Monitor "user stop" was stopped by the user \(\d+ events?\)\.$/)
    } finally { restore() }
  })

  test('TaskOutput : nouvelles lignes depuis la dernière lecture, filtre, attente de la fin', async () => {
    const restore = withLimits({ batchMs: 200 })
    try {
      const ctx = makeCtx()
      await Monitor.execute({ command: `node "${FIXTURE}" lines 4 2 1500 0`, description: 'read me' }, ctx)
      // Démarrage lent (machine chargée) ou lignes en deux morceaux : lectures successives.
      let first = null
      let seen = ''
      for (let i = 0; i < 15 && !/line 2/.test(seen); i++) {
        const res = await TaskOutput.execute({ task_id: 'monitor_1' }, ctx)
        assert.match(res.output, /<task_type>monitor<\/task_type>/)
        assert.equal(res.display.kind, 'monitor')
        if (/line 1/.test(seen)) assert.doesNotMatch(res.display.output, /line 1/, 'une ligne lue ne revient pas')
        if (!first && /line 1/.test(res.display.output)) first = res
        seen += `\n${res.display.output}`
      }
      assert.ok(first, `line 1 jamais lue : ${seen}`)
      assert.match(first.output, /<status>running<\/status>/)
      assert.match(first.output, /<output>\nline 1\n/)
      assert.match(seen, /line 2/)
      const second = await TaskOutput.execute({ task_id: 'monitor_1', block: true, timeout: 15000, filter: 'line [34]' }, ctx)
      assert.match(second.output, /<status>completed<\/status>/)
      assert.match(second.output, /<output>\nline 3\nline 4\n<\/output>/)
      const third = await TaskOutput.execute({ task_id: 'monitor_1', filter: '/LINE/i' }, ctx)
      assert.match(third.output, /\(no new output matching the filter since the last read\)/)
      const fourth = await TaskOutput.execute({ task_id: 'monitor_1' }, ctx)
      assert.match(fourth.output, /\(no new output since the last read\)/)
    } finally { restore() }
  })

  test('commande introuvable : échec rapporté avec un indice', async () => {
    const restore = withLimits({ batchMs: 200 })
    try {
      const ctx = makeCtx()
      await Monitor.execute({ command: 'hector_no_such_program_xyz', description: 'missing program' }, ctx)
      const final = await waitFinal(ctx)
      assert.equal(final.status, 'failed')
      assert.match(final.summary, /exit code 127.*command not found/)
    } finally { restore() }
  })
})

describe('commande PowerShell', { concurrency: false, skip: !(isWin && shellInfo.powershell) && 'PowerShell Windows introuvable' }, () => {
  test('lignes, lots et code de sortie natif', async () => {
    const restore = withLimits({ batchMs: 200 })
    try {
      const ctx = makeCtx()
      const command = '1..3 | ForEach-Object { Write-Output "ps line $_ é"; Start-Sleep -Milliseconds 150 }; node -e "process.exit(2)"'
      const res = await Monitor.execute({ command, shell: 'powershell', description: 'ps lines' }, ctx)
      assert.match(res.output, /\(PowerShell, stops automatically after 5m\)/)
      assert.deepEqual(res.display, { taskId: 'monitor_1', command, description: 'ps lines', timeoutMs: 300000, shell: 'powershell' })
      const final = await waitFinal(ctx, 30000)
      assert.deepEqual(allEvents(ctx), ['ps line 1 é', 'ps line 2 é', 'ps line 3 é'])
      assert.equal(final.status, 'failed')
      assert.equal(ctx.background.get('monitor_1').exitCode, 2)
    } finally { restore() }
  })

  test('TaskStop tue l’arbre de processus lancé par PowerShell', async () => {
    const restore = withLimits({ batchMs: 150 })
    try {
      const ctx = makeCtx()
      const pidFile = path.join(makeDir('ps-stop'), 'pid')
      await Monitor.execute({ command: `node '${FIXTURE}' forever 100 '${toPosix(pidFile)}'`, shell: 'powershell', description: 'ps ticks' }, ctx)
      const pid = await readPid(pidFile)
      assert.ok(await waitFor(() => runningNotes(ctx).length > 0, 30000))
      await TaskStop.execute({ task_id: 'monitor_1' }, ctx)
      assert.equal(ctx.background.get('monitor_1').status, 'killed')
      assert.ok(await waitFor(() => !isAlive(pid), 10000), 'processus tué')
      await sleep(400)
      assert.deepEqual(finalNotes(ctx), [])
    } finally { restore() }
  })
})

// ---------------------------------------------------------------------------
// WebSocket : petit serveur local (node:http, upgrade, trames écrites à la main).

const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'

function wsFrame(opcode, payload = Buffer.alloc(0)) {
  const data = Buffer.isBuffer(payload) ? payload : Buffer.from(String(payload), 'utf8')
  const len = data.length
  let header
  if (len < 126) header = Buffer.from([0x80 | opcode, len])
  else if (len < 65536) {
    header = Buffer.alloc(4)
    header[0] = 0x80 | opcode
    header[1] = 126
    header.writeUInt16BE(len, 2)
  } else {
    header = Buffer.alloc(10)
    header[0] = 0x80 | opcode
    header[1] = 127
    header.writeBigUInt64BE(BigInt(len), 2)
  }
  return Buffer.concat([header, data])
}

function closePayload(code, reason = '') {
  const b = Buffer.alloc(2)
  b.writeUInt16BE(code)
  return Buffer.concat([b, Buffer.from(reason, 'utf8')])
}

async function startWsServer(onConnection, { reject = false } = {}) {
  const server = http.createServer((req, res) => { res.writeHead(426); res.end() })
  const state = { connections: [], offered: null }
  server.on('upgrade', (req, socket) => {
    socket.on('error', () => {})
    if (reject) {
      state.connections.push({ socket })
      socket.end('HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n')
      return
    }
    const accept = crypto.createHash('sha1').update(req.headers['sec-websocket-key'] + WS_GUID).digest('base64')
    const offered = String(req.headers['sec-websocket-protocol'] || '').split(',').map((s) => s.trim()).filter(Boolean)
    state.offered = offered
    const head = ['HTTP/1.1 101 Switching Protocols', 'Upgrade: websocket', 'Connection: Upgrade', `Sec-WebSocket-Accept: ${accept}`]
    if (offered.length) head.push(`Sec-WebSocket-Protocol: ${offered[0]}`)
    socket.write(`${head.join('\r\n')}\r\n\r\n`)
    const conn = {
      socket,
      closed: false,
      sentClose: false,
      clientClosed: false,
      timer: null,
      send: (text) => { if (!socket.destroyed) socket.write(wsFrame(0x1, text)) },
      sendBinary: (buf) => { if (!socket.destroyed) socket.write(wsFrame(0x2, buf)) },
      close: (code, reason) => {
        conn.sentClose = true
        if (!socket.destroyed) socket.write(wsFrame(0x8, closePayload(code, reason)))
      },
    }
    socket.on('data', (buf) => {
      // Trame de fermeture du client (masquée) : réponse puis fin de la connexion TCP.
      if ((buf[0] & 0x0f) === 0x8) {
        conn.clientClosed = !conn.sentClose
        if (!conn.sentClose) {
          conn.sentClose = true
          socket.write(wsFrame(0x8, closePayload(1000)))
        }
        socket.end()
      }
    })
    socket.on('close', () => {
      conn.closed = true
      clearInterval(conn.timer)
    })
    state.connections.push(conn)
    if (onConnection) onConnection(conn, req)
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const entry = { server, state, url: `ws://127.0.0.1:${server.address().port}` }
  servers.push(entry)
  return entry
}

const allowLocal = { checkAddress: async () => {} }

describe('WebSocket (serveur local, point d’injection)', { concurrency: false }, () => {
  test('messages texte et binaires, fermeture normale', async () => {
    const restore = withLimits({ batchMs: 150 }, allowLocal)
    try {
      const srv = await startWsServer((conn) => {
        conn.send('hello')
        conn.send('multi\nline')
        conn.sendBinary(Buffer.from([1, 2, 3]))
        setTimeout(() => conn.close(1000, 'bye'), 400)
      })
      const ctx = makeCtx()
      const url = `${srv.url}/feed`
      const res = await Monitor.execute({ ws: { url }, description: 'local feed' }, ctx)
      assert.match(res.output, new RegExp(`^WebSocket monitor started with task ID: monitor_1, connected to ${url.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\.`))
      assert.deepEqual(res.display, { taskId: 'monitor_1', url, description: 'local feed', timeoutMs: 300000 })
      assert.equal(ctx.background.get('monitor_1').command, url)
      const final = await waitFinal(ctx)
      assert.deepEqual(allEvents(ctx), ['hello', 'multi\nline', '[binary frame, 3 bytes]'])
      assert.equal(final.status, 'completed')
      assert.equal(final.summary, 'Monitor "local feed" ended: the WebSocket closed with code 1000 (bye) (3 events).')
      assert.match(fs.readFileSync(ctx.background.get('monitor_1').outputFile, 'utf8'), /hello\nmulti\nline\n\[binary frame, 3 bytes\]\n/)
      const read = await TaskOutput.execute({ task_id: 'monitor_1' }, ctx)
      assert.match(read.output, /<output>\nhello\nmulti\nline\n\[binary frame, 3 bytes\]\n<\/output>/)
    } finally { restore() }
  })

  test('sous-protocoles proposés sans doublon, protocole négocié annoncé', async () => {
    const restore = withLimits({ batchMs: 150 }, allowLocal)
    try {
      const srv = await startWsServer((conn) => setTimeout(() => conn.close(1000), 200))
      const ctx = makeCtx()
      const input = registry.validateInput(Monitor, registry.normalizeArgs(Monitor, { ws: { url: srv.url, protocols: ['v1', 'v1', 'v2'] }, description: 'protocols' }))
      const res = await Monitor.execute(input, ctx)
      assert.deepEqual(srv.state.offered, ['v1', 'v2'])
      assert.match(res.output, /\(subprotocol: v1\)/)
      await waitFinal(ctx)
    } finally { restore() }
  })

  test('message de plus de 1 Mio : fin de la surveillance', async () => {
    const restore = withLimits({ batchMs: 150 }, allowLocal)
    try {
      const srv = await startWsServer((conn) => {
        conn.send('small')
        setTimeout(() => conn.send('a'.repeat(1024 * 1024 + 4096)), 100)
      })
      const ctx = makeCtx()
      await Monitor.execute({ ws: { url: srv.url }, description: 'big feed' }, ctx)
      const final = await waitFinal(ctx)
      assert.equal(final.status, 'failed')
      assert.match(final.summary, /^Monitor "big feed" ended: a message of 1052672 bytes exceeded the 1 MiB limit \(1 event\)/)
      assert.deepEqual(allEvents(ctx), ['small'])
      assert.ok(await waitFor(() => srv.state.connections[0].closed, 10000), 'connexion fermée par le moniteur')
    } finally { restore() }
  })

  test('fermeture anormale : statut en échec avec le code', async () => {
    const restore = withLimits({ batchMs: 150 }, allowLocal)
    try {
      const srv = await startWsServer((conn) => {
        conn.send('x')
        setTimeout(() => conn.close(1011, 'boom'), 200)
      })
      const ctx = makeCtx()
      await Monitor.execute({ ws: { url: srv.url }, description: 'unstable feed' }, ctx)
      const final = await waitFinal(ctx)
      assert.equal(final.status, 'failed')
      assert.match(final.summary, /closed with code 1011 \(boom\) \(1 event\)\. Call Monitor again to reconnect/)
    } finally { restore() }
  })

  test('TaskStop ferme la connexion sans notification', async () => {
    const restore = withLimits({ batchMs: 100 }, allowLocal)
    try {
      const srv = await startWsServer((conn) => {
        let i = 0
        conn.timer = setInterval(() => conn.send(`tick ${++i}`), 80)
      })
      const ctx = makeCtx()
      await Monitor.execute({ ws: { url: srv.url }, description: 'ws ticks' }, ctx)
      assert.ok(await waitFor(() => runningNotes(ctx).length > 0))
      const before = ctx.notes.length
      const res = await TaskStop.execute({ task_id: 'monitor_1' }, ctx)
      assert.match(res.output, /^Successfully stopped task: monitor_1/)
      assert.equal(ctx.background.get('monitor_1').status, 'killed')
      assert.ok(await waitFor(() => srv.state.connections[0].closed, 10000))
      assert.equal(srv.state.connections[0].clientClosed, true, 'fermeture initiée par le client')
      await sleep(400)
      assert.equal(ctx.notes.length, before)
      assert.deepEqual(finalNotes(ctx), [])
    } finally { restore() }
  })

  test('échéance sans événement : une notification de fin', async () => {
    const restore = withLimits({ batchMs: 150 }, allowLocal)
    try {
      const srv = await startWsServer(() => {})
      const ctx = makeCtx()
      await Monitor.execute({ ws: { url: srv.url }, description: 'quiet feed', timeout_ms: 1000 }, ctx)
      const final = await waitFinal(ctx)
      assert.equal(final.status, 'completed')
      assert.match(final.summary, /^Monitor "quiet feed" expired after 1s \(timeout_ms\) with no events and was stopped\. If you expected events, check the WebSocket feed/)
      assert.ok(await waitFor(() => srv.state.connections[0].closed, 10000))
      await sleep(300)
      assert.equal(ctx.notes.length, 1)
    } finally { restore() }
  })

  test('poignée de main refusée : erreur de l’outil, aucune notification', async () => {
    const restore = withLimits({ batchMs: 150 }, allowLocal)
    try {
      const srv = await startWsServer(null, { reject: true })
      const ctx = makeCtx()
      await assert.rejects(Monitor.execute({ ws: { url: `${srv.url}/nope` }, description: 'refused' }, ctx), /^Error: Could not connect to ws:\/\/127\.0\.0\.1:\d+\/nope.*Check the URL/)
      assert.equal(ctx.background.get('monitor_1').status, 'failed')
      await sleep(200)
      assert.deepEqual(ctx.notes, [])
    } finally { restore() }
  })
})

describe('refus des adresses locales et privées', () => {
  const noDns = async () => { throw new Error('aucune résolution DNS attendue') }

  test('noms locaux et adresses littérales non publiques', async () => {
    const cases = [
      ['localhost', /localhost is a local host name/],
      ['api.localhost', /local host name/],
      ['printer.local', /local host name/],
      ['metadata.google.internal', /local host name/],
      ['127.0.0.1', /127\.0\.0\.1 is a loopback address/],
      ['10.0.0.1', /10\.0\.0\.1 is a private address/],
      ['192.168.1.20', /private address/],
      ['169.254.169.254', /169\.254\.169\.254 is a link-local address/],
      ['100.100.100.200', /carrier-grade NAT/],
      ['[::1]', /::1 is a loopback address/],
      ['fd00:ec2::254', /unique local/],
      ['[::ffff:127.0.0.1]', /loopback/],
      ['0.0.0.0', /unspecified/],
    ]
    for (const [host, re] of cases) {
      await assert.rejects(checkPublicHost(host, { lookup: noDns }), (err) => {
        assert.match(err.message, re, host)
        assert.match(err.message, /^Monitor only connects to public WebSocket servers/)
        assert.match(err.message, /use command instead/)
        return true
      })
    }
    await checkPublicHost('93.184.216.34', { lookup: noDns })
  })

  test('résolution DNS : toutes les adresses contrôlées', async () => {
    const lookup = async () => [{ address: '93.184.216.34', family: 4 }, { address: '192.168.1.5', family: 4 }]
    await assert.rejects(checkPublicHost('intranet.example.com', { lookup }), /intranet\.example\.com resolves to 192\.168\.1\.5 \(a private address\)/)
    await checkPublicHost('feed.example.com', { lookup: async () => [{ address: '93.184.216.34', family: 4 }, { address: '2606:2800:220:1::1', family: 6 }] })
    await assert.rejects(checkPublicHost('nowhere.example.com', { lookup: async () => { throw Object.assign(new Error('x'), { code: 'ENOTFOUND' }) } }), /Could not resolve the host nowhere\.example\.com \(ENOTFOUND\)/)
  })

  test('execute et prepare refusent avant toute connexion (contrôle par défaut)', async () => {
    const restore = setDeps({ lookup: async () => [{ address: '10.1.2.3', family: 4 }] })
    try {
      const ctx = makeCtx()
      await assert.rejects(Monitor.execute({ ws: { url: 'ws://127.0.0.1:9/feed' }, description: 'd' }, ctx), /only connects to public WebSocket servers: 127\.0\.0\.1/)
      await assert.rejects(Monitor.execute({ ws: { url: 'wss://feed.corp.example/x' }, description: 'd' }, ctx), /feed\.corp\.example resolves to 10\.1\.2\.3/)
      await assert.rejects(Monitor.prepare({ ws: { url: 'ws://localhost:3000' }, description: 'd' }, ctx), /localhost is a local host name/)
      assert.deepEqual(ctx.background.list(), [], 'aucune tâche créée')
    } finally { restore() }
  })
})
