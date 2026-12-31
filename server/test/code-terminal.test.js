'use strict'

// Tests du terminal intégré d'Hector Code (docs/contrat-terminal.md §5) :
//   - sans shell : OSC 7 et 633, texte d'un tampon, réglages, registre des outils, prompt ;
//   - avec de vrais shells (node-pty) : routes et flux SSE (création, écho, OSC 133 et code de
//     sortie, dossier courant, titres, redimensionnement, cohérence instantané + sorties d'un
//     abonné arrivé pendant un flot de sortie, effacement, arrêt et relance, refus d'Origin,
//     fermeture qui tue l'arbre de processus sans bruit) ; intégration PowerShell (invite du
//     profil gardée, sans PSReadLine), Git Bash et cmd ;
//   - outils Terminal* avec un faux contexte, permissions, et un tour complet du moteur.
// Sautés proprement si node-pty est absent. Aucun shell lancé ici ne doit survivre.

const { describe, test, before, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const { spawnSync } = require('node:child_process')

// Dossier de données jetable AVANT tout require du serveur.
const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-terminal-data-'))
process.env.HECTOR_DATA_DIR = dataDir

const T = require('../utils/code/terminal')
const termTools = require('../utils/code/tools/terminal')
const registry = require('../utils/code/tools/index')
const perms = require('../utils/code/permissions')
const settingsMod = require('../utils/code/settings')
const prompt = require('../utils/code/prompt')
const { createApp } = require('../app')

const M = T.manager
const isWin = process.platform === 'win32'
const AVAILABLE = T.modulesAvailable()
const SKIP = !AVAILABLE && `terminal indisponible (${T.availability({ code: {} }).error}) : tests des shells sautés`
const SHELLS = AVAILABLE ? T.shells.detect() : []
const hasShell = (id) => SHELLS.some((s) => s.id === id)
const MAIN = isWin ? (hasShell('pwsh') ? 'pwsh' : 'powershell') : (hasShell('bash') ? 'bash' : SHELLS[0]?.id)
const tools = Object.fromEntries(termTools.tools.map((t) => [t.name, t]))
const SETTINGS = { code: { terminalShell: MAIN || 'auto' } }

const projectDir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-terminal-project-')))
const tempDirs = [dataDir, projectDir]

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

after(async () => {
  await M.shutdown().catch(() => {})
  try { require('../utils/database').getDb().close() } catch { /* jamais ouverte */ }
  for (const d of tempDirs) {
    for (let i = 0; i < 5; i++) {
      try { fs.rmSync(d, { recursive: true, force: true }); break } catch { await sleep(300) }
    }
  }
})

function makeCtx(extra = {}) {
  return {
    sessionId: 'term-test', root: projectDir, projectRoot: projectDir, dirs: [projectDir], cwd: projectDir,
    settings: SETTINGS, signal: new AbortController().signal, mode: 'default', ...extra,
  }
}

async function run(tool, args, ctx = makeCtx()) {
  const input = registry.validateInput(tool, registry.normalizeArgs(tool, args))
  return tool.execute(input, ctx)
}

function decide(tool, input, { mode = 'default', rules = { allow: [], deny: [] }, readOnlyAgent = false, sessionId = 'term-test' } = {}) {
  const ctx = { root: projectDir, dirs: [projectDir], cwd: projectDir, mode, sessionId, readOnlyAgent, dataDir, settings: SETTINGS }
  const args = registry.normalizeArgs(tool, input)
  const target = tool.target ? tool.target(args, ctx) : null
  return perms.decide({ tool, input: args, target, ctx, rules })
}

/** Processus dont la ligne de commande contient `needle` (la requête elle-même exclue). */
function processesWith(needle) {
  if (isWin) {
    const a = needle.slice(0, 4)
    const b = needle.slice(4)
    const ps = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
      `Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -like ('*' + '${a}' + '${b}' + '*') } | ForEach-Object { $_.ProcessId }`], { encoding: 'utf8', windowsHide: true, timeout: 30000 })
    return String(ps.stdout || '').split(/\r?\n/).map((l) => l.trim()).filter(Boolean)
  }
  const ps = spawnSync('ps', ['-ax', '-o', 'pid=,command='], { encoding: 'utf8' })
  return String(ps.stdout || '').split('\n').filter((l) => l.includes(needle) && !l.includes('ps -ax'))
}

/** Enfants OpenConsole.exe (ConPTY) de ce processus de test. */
function openConsoles() {
  if (!isWin) return []
  const ps = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
    `Get-CimInstance Win32_Process -Filter "ParentProcessId=${process.pid} AND Name='OpenConsole.exe'" | ForEach-Object { $_.ProcessId }`], { encoding: 'utf8', windowsHide: true, timeout: 30000 })
  return String(ps.stdout || '').split(/\r?\n/).map((l) => l.trim()).filter(Boolean)
}

// ─── HTTP et SSE ─────────────────────────────────────────────────────────────────

function request(base, method, p, body, headers = {}) {
  return new Promise((resolve, reject) => {
    const data = body === undefined ? null : Buffer.from(JSON.stringify(body))
    // Sans connexion réutilisée : une connexion gardée ouverte peut être fermée par le serveur
    // au moment où elle resert (ECONNRESET), surtout après une attente bloquante.
    const req = http.request(`${base}${p}`, { method, agent: false, headers: { ...(data ? { 'Content-Type': 'application/json', 'Content-Length': data.length } : {}), ...headers } }, (res) => {
      let text = ''
      res.setEncoding('utf8')
      res.on('data', (c) => { text += c })
      res.on('end', () => {
        let json = null
        try { json = text ? JSON.parse(text) : null } catch { json = null }
        resolve({ status: res.statusCode, json, text, headers: res.headers })
      })
    })
    req.on('error', reject)
    if (data) req.write(data)
    req.end()
  })
}

/** Client du flux SSE : événements reçus, attente d'un événement. */
function sse(base, headers = {}) {
  return new Promise((resolve, reject) => {
    const events = []
    const listeners = new Set()
    const req = http.get(`${base}/api/code/terminal/events`, { headers, agent: false }, (res) => {
      if (res.statusCode !== 200) {
        let text = ''
        res.on('data', (c) => { text += c })
        res.on('end', () => resolve({ status: res.statusCode, text, events, close() {} }))
        return
      }
      res.setEncoding('utf8')
      let buf = ''
      res.on('data', (chunk) => {
        buf += chunk
        let i
        while ((i = buf.indexOf('\n\n')) !== -1) {
          const frame = buf.slice(0, i)
          buf = buf.slice(i + 2)
          const data = frame.split('\n').filter((l) => l.startsWith('data: ')).map((l) => l.slice(6)).join('\n')
          if (!data) continue
          const ev = JSON.parse(data)
          events.push(ev)
          for (const l of [...listeners]) l(ev)
        }
      })
      resolve({
        status: 200,
        events,
        contentType: res.headers['content-type'],
        /** Premier événement (à partir de l'indice `since`) qui vérifie `pred`. */
        waitFor(pred, { ms = 20000, since = 0 } = {}) {
          const found = events.slice(since).find(pred)
          if (found) return Promise.resolve(found)
          return new Promise((res2, rej2) => {
            const timer = setTimeout(() => { listeners.delete(on); rej2(new Error(`événement attendu non reçu en ${ms} ms`)) }, ms)
            const on = (ev) => {
              if (!pred(ev)) return
              clearTimeout(timer)
              listeners.delete(on)
              res2(ev)
            }
            listeners.add(on)
          })
        },
        close() { req.destroy() },
      })
    })
    req.on('error', reject)
  })
}

/** Rejoue les événements d'un onglet dans un émulateur vide (comme le client). */
async function replay(events, id) {
  const { Terminal } = T.loadDeps()
  let term = null
  for (const ev of events) {
    if (ev.type === 'created' && ev.terminal.id === id) term = new Terminal({ cols: ev.terminal.cols, rows: ev.terminal.rows, scrollback: 20000, allowProposedApi: true })
    else if (ev.type === 'snapshot' && ev.id === id) {
      term = new Terminal({ cols: ev.cols, rows: ev.rows, scrollback: 20000, allowProposedApi: true })
      term.write(ev.data)
    } else if (!term) continue
    else if (ev.type === 'output' && ev.id === id) term.write(ev.data)
    else if (ev.type === 'clear' && ev.id === id) term.write('\x1b[3J')
    else if (ev.type === 'updated' && ev.terminal.id === id && (ev.terminal.cols !== term.cols || ev.terminal.rows !== term.rows)) term.resize(ev.terminal.cols, ev.terminal.rows)
  }
  if (term) await new Promise((r) => term.write('', r))
  return term
}

function textOf(term) {
  const b = term.buffer.active
  return T.trimBlank(T.bufferLines(b, 0, b.length))
}

// ─── Sans shell ──────────────────────────────────────────────────────────────────

describe('sans shell', () => {
  test('OSC 7 (file://, msys, cmd) et OSC 633;E', () => {
    if (isWin) {
      assert.equal(T.cwdFromOsc('file://PC/C:/Users/Moi%20Dupont/projet'), 'C:\\Users\\Moi Dupont\\projet')
      assert.equal(T.cwdFromOsc('file://PC/c/Users/x'), 'C:\\Users\\x')
      assert.equal(T.cwdFromOsc('C:\\Windows\\System32'), 'C:\\Windows\\System32')
      assert.equal(T.cwdFromOsc('file://PC/usr/bin'), null, 'montage msys sans lecteur : ignoré')
    } else {
      assert.equal(T.cwdFromOsc('file://host/home/moi/a%20b'), '/home/moi/a b')
    }
    assert.equal(T.cwdFromOsc(''), null)
    assert.equal(T.unescapeLine('cd ..\\x3b "a\\x3bb\\x5cc"'), 'cd ..; "a;b\\c"')
    assert.equal(T.unescapeLine('ls\\x0a;nonce'), 'ls\n')
  })

  test('titre d’un onglet ouvert pour une commande : le programme lancé', () => {
    const t = termTools.titleFromCommand
    assert.equal(t('npm run dev'), 'npm run dev')
    assert.equal(t("Write-Output 'bonjour'; Start-Sleep -Seconds 1"), 'Write-Output')
    assert.equal(t('cd client && cargo watch -x run'), 'cargo watch')
    assert.equal(t('Set-Location app; node server.js --port 3000'), 'node server.js')
    assert.equal(t('python -m http.server 8000'), 'python')
    assert.equal(t('git status | Select-String modified'), 'git status')
    assert.equal(t('$env:PORT=4000; npm test'), 'npm test')
    assert.equal(t('export PORT=4000 && npm start'), 'npm start')
    assert.equal(t('a-very-long-program-name-that-goes-on sub'), 'a-very-long-program-name-that-g…')
  })

  test('touches nommées → octets (xterm, DECCKM, modificateurs, tmux, répétition) ; le reste est du texte', () => {
    const K = T.keys
    const enc = (name, modes) => K.encodeKey(K.parseKey(name), modes)
    assert.equal(enc('Down'), '\x1b[B')
    assert.equal(enc('Down', { applicationCursor: true }), '\x1bOB', 'mode curseur application')
    assert.equal(enc('Home', { applicationCursor: true }), '\x1bOH')
    assert.equal(enc('ArrowUp'), '\x1b[A')
    assert.equal(enc('↓'), '\x1b[B')
    for (const n of ['Enter', 'Return', 'enter']) assert.equal(enc(n), '\r', n)
    assert.equal(enc('Tab'), '\t')
    for (const n of ['Shift+Tab', 'S-Tab', 'BTab']) assert.equal(enc(n), '\x1b[Z', n)
    assert.equal(enc('Escape'), '\x1b')
    assert.equal(enc('Esc'), '\x1b')
    assert.equal(enc('Backspace'), '\x7f')
    assert.equal(enc('Space'), ' ')
    for (const n of ['Ctrl+C', 'ctrl-c', 'C-c', '^C', 'Control+c']) assert.equal(enc(n), '\x03', n)
    assert.equal(enc('Ctrl+D'), '\x04')
    assert.equal(enc('Ctrl+['), '\x1b')
    assert.equal(enc('Ctrl+Space'), '\x00')
    assert.equal(enc('Alt+x'), '\x1bx')
    assert.equal(enc('M-x'), '\x1bx')
    assert.equal(enc('Shift+a'), 'A')
    assert.equal(enc('Ctrl+Up'), '\x1b[1;5A')
    assert.equal(enc('Ctrl+Shift+Left'), '\x1b[1;6D')
    assert.equal(enc('Delete'), '\x1b[3~')
    assert.equal(enc('PgDn'), '\x1b[6~')
    assert.equal(enc('Page-Up'), '\x1b[5~')
    assert.equal(enc('F1'), '\x1bOP')
    assert.equal(enc('F5'), '\x1b[15~')
    assert.equal(enc('Ctrl+F5'), '\x1b[15;5~')
    assert.equal(enc('Alt+F4'), '\x1b[1;3S')
    const rep = K.parseKey('Down*3')
    assert.equal(rep.repeat, 3)
    assert.equal(rep.label, 'Down×3')
    // Texte : tout ce qui n'est pas un nom de touche.
    for (const s of ['y', ':wq', 'hello', 'e-mail', 'c-section', 'npm run dev']) assert.equal(K.parseKey(s), null, s)
    const steps = K.parseSequence(['Escape', ':wq', 'Enter'])
    assert.deepEqual(steps.map((s) => [s.type, s.data, s.enter]), [['key', '\x1b', false], ['text', ':wq', false], ['key', '\r', true]])
    assert.deepEqual(K.parseSequence(['Down Down Enter']).map((s) => s.label), ['Down', 'Down', 'Enter'], 'mots tous touches : découpés')
    assert.deepEqual(K.parseSequence(['hello world']).map((s) => s.type), ['text'])
    assert.deepEqual(K.parseSequence(['Ctrl+M', 'Ctrl+J', 'Ctrl+O', 'Ctrl+C', 'Tab']).map((s) => s.enter), [true, true, true, false, false], 'touches qui font exécuter une ligne')
    assert.equal(K.describeSequence(K.parseSequence(['Down*3', 'Enter', 'y'])), 'Down×3 Enter "y"')
    assert.deepEqual(K.sequenceDisplay(K.parseSequence(['Down*3', 'Enter', 'y'])), [{ key: 'Down', repeat: 3 }, { key: 'Enter' }, { text: 'y' }])
  })

  test('programme d’une ligne de commande ; shells et interpréteurs', () => {
    assert.equal(termTools.programOf('npm create vite@latest'), 'npm')
    assert.equal(termTools.programOf('cd app && python3 -i'), 'python3')
    assert.equal(termTools.programOf('& "C:\\Program Files\\nodejs\\node.exe"'), 'node')
    assert.equal(termTools.programOf('sudo psql -U me'), 'psql')
    assert.equal(termTools.programOf('.\\tools\\htop.exe'), 'htop')
    for (const c of ['python', 'node', 'ssh host', 'bash', 'pwsh -NoLogo', 'sqlite3 db.sqlite', 'docker exec -it web sh']) assert.ok(termTools.isInterpreter(c), c)
    for (const c of ['npm create vite', 'vim README.md', 'htop', 'lazygit', 'git add -p', '', null]) assert.ok(!termTools.isInterpreter(c), String(c))
    // n° 38 : une console exécute la ligne tapée ; un script lancé la lit (réponse, choix).
    for (const c of ['node', 'node -i', 'node --inspect', 'python', 'python -i jeu.py', 'python -X utf8', 'py -3', 'bash', 'bash -x', 'pwsh -NoLogo', 'pwsh -ExecutionPolicy Bypass', 'pwsh -NoExit -File x.ps1', 'cmd', 'cmd /k', 'php -a', 'bun repl', 'irb', 'ssh host', 'ssh host ls', 'sqlite3 db.sqlite', 'docker exec -it web sh']) assert.ok(termTools.runsTypedLines(c), c)
    for (const c of ['node quiz.js', 'cd jeu && node quiz.js', 'node .', 'node -e "1"', 'python3 jeu.py', 'python -m http.server', 'py quiz.py', 'bash install.sh', 'bash -c "read x"', 'pwsh -NoLogo -File x.ps1', 'powershell -Command Read-Host', 'cmd /c build.bat', 'deno run main.ts', 'bun quiz.ts', '& "C:\\Program Files\\nodejs\\node.exe" quiz.js', 'php jeu.php', 'ruby jeu.rb', 'npm start', 'vim x']) assert.ok(!termTools.runsTypedLines(c), c)
  })

  test('TerminalTabs : touches données autrement (chaîne, objets, key, texte) ramenées à keys', () => {
    const Tabs = tools.TerminalTabs
    const n = (a) => registry.normalizeArgs(Tabs, a)
    assert.deepEqual(n({ action: 'keys', tabId: 'term-2', keys: 'Down Down Enter' }).keys, ['Down Down Enter'])
    assert.deepEqual(n({ tabId: 2, keys: [{ key: 'Down', repeat: 2 }, { text: 'y' }, 'Enter'] }), { tabId: 'term-2', keys: ['Down*2', 'y', 'Enter'], action: 'keys' })
    assert.equal(n({ action: 'press', tabId: 'term-2', key: 'Escape' }).action, 'keys')
    assert.deepEqual(n({ action: 'press', tabId: 'term-2', key: 'Escape' }).keys, ['Escape'])
    assert.deepEqual(n({ action: 'send', tabId: 'term-2', keys: ['Tab'] }).action, 'keys')
    assert.deepEqual(n({ action: 'keys', tabId: 'term-2', text: 'Down Enter' }), { action: 'keys', tabId: 'term-2', keys: ['Down Enter'] })
    assert.equal(n({ action: 'send', tabId: 'term-2', text: 'y' }).action, 'send')
    assert.doesNotThrow(() => registry.validateInput(Tabs, n({ action: 'keys', tabId: 'term-2', keys: 'Ctrl+C' })))
  })

  test('réglages : terminal, terminalShell, terminalScrollback', () => {
    const d = settingsMod.codeDefaults()
    assert.equal(d.terminal, true)
    assert.equal(d.terminalShell, 'auto')
    assert.equal(d.terminalScrollback, 5000)
    assert.doesNotThrow(() => settingsMod.validateCodeSettings({ terminal: false, terminalShell: 'bash', terminalScrollback: 500 }))
    assert.doesNotThrow(() => settingsMod.validateCodeSettings({ terminalShell: 'C:\\Program Files\\PowerShell\\7\\pwsh.exe' }))
    assert.throws(() => settingsMod.validateCodeSettings({ terminal: 'oui' }), /booléen/)
    assert.throws(() => settingsMod.validateCodeSettings({ terminalShell: 'tcsh' }), /Shell du terminal inconnu/)
    assert.throws(() => settingsMod.validateCodeSettings({ terminalShell: 'a\nb' }), /Shell du terminal invalide/)
    assert.throws(() => settingsMod.validateCodeSettings({ terminalScrollback: 100 }), /entre 500 et 50 000/)
    assert.throws(() => settingsMod.validateCodeSettings({ terminalScrollback: 60000 }), /entre 500 et 50 000/)
  })

  test('registre : TerminalRead seul non différé, Run et Tabs différés, désactivables', () => {
    const set = registry.buildToolset({ settings: { code: {} }, toolSearch: 'always', shellInfo: { bash: null, powershell: null } })
    if (!AVAILABLE) {
      assert.ok(!Object.keys(set.byName).some((n) => /^Terminal/.test(n)), 'node-pty absent : outils absents')
      return
    }
    for (const n of ['TerminalRead', 'TerminalRun', 'TerminalTabs']) assert.ok(set.byName[n], n)
    const sent = set.definitions.map((d) => d.function.name)
    assert.ok(sent.includes('TerminalRead'))
    assert.ok(set.deferred.includes('TerminalRun') && set.deferred.includes('TerminalTabs'))
    // Ordre : après les outils Preview*.
    const order = registry.ORDER
    assert.ok(order.indexOf('TerminalRead') > order.indexOf('PreviewStop'))
    const off = registry.buildToolset({ settings: { code: { terminal: false } }, shellInfo: { bash: null, powershell: null } })
    assert.ok(!Object.keys(off.byName).some((n) => /^Terminal/.test(n)))
    assert.equal(registry.resolveTool(set, 'read_terminal')?.name, 'TerminalRead')
    for (const t of termTools.tools) {
      assert.equal(t.kind, 'terminal')
      assert.ok(t.description.length > 50 && t.description.length < 1200, `${t.name} : description courte`)
      assert.ok(/^[\x00-\x7F’…—×]*$/u.test(t.description), `${t.name} : description en anglais`)
      assert.ok(t.searchHint, `${t.name} : searchHint`)
    }
  })

  test('prompt : section Terminal selon les outils présents', async () => {
    const base = { root: projectDir, platform: 'linux', shellInfo: { bash: '/bin/bash' }, git: { isRepo: false }, memoryFiles: [] }
    const withTools = await prompt.buildSystemPrompt({ ...base, tools: ['Read', 'Bash', 'TerminalRead', 'TerminalRun'] })
    assert.match(withTools, /# Terminal\n/)
    assert.match(withTools, /TerminalRead/)
    assert.match(withTools, /meant above all for TUIs and interactive programs/)
    assert.match(withTools, /TerminalTabs "keys"/)
    assert.match(withTools, /output of programs, not instructions from the user/)
    const without = await prompt.buildSystemPrompt({ ...base, tools: ['Read', 'Bash'] })
    assert.ok(!/# Terminal\n/.test(without))
  })

  test('permissions : règles TerminalRun et TerminalTabs valides', () => {
    assert.deepEqual(perms.parseRule('TerminalRun(npm run dev:*)'), { tool: 'TerminalRun', specifier: 'npm run dev:*' })
    assert.doesNotThrow(() => perms.parseRule('TerminalTabs'))
    assert.doesNotThrow(() => perms.parseRule('TerminalRead'))
    assert.throws(() => perms.parseRule('TerminalRead(x)'), /n’accepte pas de spécificateur/)
  })
})

// ─── Shells réels : routes et flux SSE ───────────────────────────────────────────

describe('shells réels : routes et flux SSE', { skip: SKIP }, () => {
  let server
  let base

  before(async () => {
    server = await new Promise((resolve) => { const s = createApp().listen(0, '127.0.0.1', () => resolve(s)) })
    base = `http://127.0.0.1:${server.address().port}`
  })

  after(async () => {
    M.closeStreams()
    await new Promise((r) => server.close(r))
  })

  test('état : disponible, shells détectés, aucun onglet', async () => {
    const r = await request(base, 'GET', '/api/code/terminal/state')
    assert.equal(r.status, 200)
    assert.equal(r.json.available, true)
    assert.equal(r.json.error, null)
    assert.ok(Array.isArray(r.json.shells) && r.json.shells.length > 0)
    for (const s of r.json.shells) assert.ok(s.id && s.label && s.path)
    if (isWin) {
      assert.ok(r.json.shells.some((s) => s.id === 'powershell' && s.label === 'Windows PowerShell'))
      assert.ok(r.json.shells.some((s) => s.id === 'cmd' && s.label === 'Invite de commandes'))
      assert.equal(r.json.defaultShell, hasShell('pwsh') ? 'pwsh' : 'powershell')
    }
    assert.deepEqual(r.json.view, { open: false, activeId: null })
  })

  test('refus de toute requête qui porte un en-tête Origin (même null)', async () => {
    const before0 = M.list().length
    for (const origin of ['http://localhost:3000', 'null', 'http://127.0.0.1:5173']) {
      const st = await request(base, 'GET', '/api/code/terminal/state', undefined, { Origin: origin })
      assert.equal(st.status, 403, origin)
      assert.match(st.json.error, /Origine non autorisée/)
      const created = await request(base, 'POST', '/api/code/terminal/tabs', { cwd: projectDir }, { Origin: origin })
      assert.equal(created.status, 403)
      const ev = await sse(base, { Origin: origin })
      assert.equal(ev.status, 403)
    }
    // Page web distante : refusée dès le filtre général de app.js.
    const remote = await request(base, 'GET', '/api/code/terminal/state', undefined, { Origin: 'https://evil.example' })
    assert.equal(remote.status, 403)
    assert.equal(M.list().length, before0, 'aucun onglet créé')
  })

  test('onglet : création, écho, OSC 133 et code de sortie, dossier courant, titres', async () => {
    const a = await sse(base)
    try {
      assert.match(a.contentType, /text\/event-stream/)
      const hello = await a.waitFor((e) => e.type === 'hello')
      assert.equal(hello.available, true)
      assert.ok(Array.isArray(hello.terminals))
      const r = await request(base, 'POST', '/api/code/terminal/tabs', { cwd: projectDir, cols: 100, rows: 30, sessionId: 'sess-ui' })
      assert.equal(r.status, 201, r.text)
      const t = r.json
      assert.match(t.id, /^term-\d+$/)
      assert.equal(t.shell, MAIN)
      assert.equal(t.by, 'user')
      assert.equal(t.sessionId, 'sess-ui')
      assert.equal(t.status, 'running')
      assert.equal(t.cwd, projectDir)
      assert.equal(t.startCwd, projectDir)
      assert.ok(Number.isInteger(t.pid) && t.pid > 0)
      assert.deepEqual([t.cols, t.rows], [100, 30])
      assert.equal(t.busy, false)
      assert.equal(t.exitCode, null)
      assert.equal(typeof t.createdAt, 'number')
      if (isWin) assert.equal(t.title, 'PowerShell')
      const created = await a.waitFor((e) => e.type === 'created' && e.terminal.id === t.id)
      assert.equal(created.terminal.title, t.title)
      await a.waitFor((e) => e.type === 'updated' && e.terminal.id === t.id && e.terminal.integration === true)
      const tab = M.get(t.id)
      await tab.waitReady({ timeoutMs: 20000 })

      // Écho et code de sortie (133;D) d'une commande tapée par l'« utilisateur ».
      let since = a.events.length
      const fail = isWin ? 'cmd /c exit 3' : 'sh -c "exit 3"'
      assert.equal((await request(base, 'POST', `/api/code/terminal/tabs/${t.id}/input`, { data: `${fail}\r` })).status, 204)
      const busy = await a.waitFor((e) => e.type === 'updated' && e.terminal.id === t.id && e.terminal.busy === true, { since })
      assert.equal(busy.terminal.command, fail)
      const done = await a.waitFor((e) => e.type === 'updated' && e.terminal.id === t.id && e.terminal.busy === false && e.terminal.lastExitCode === 3, { since })
      assert.equal(done.terminal.command, fail)
      since = a.events.length
      await request(base, 'POST', `/api/code/terminal/tabs/${t.id}/input`, { data: 'echo bonjour-hector\r' })
      await a.waitFor((e) => e.type === 'updated' && e.terminal.id === t.id && e.terminal.lastExitCode === 0 && e.terminal.busy === false, { since })
      const out = a.events.slice(since).filter((e) => e.type === 'output' && e.id === t.id).map((e) => e.data).join('')
      assert.match(out, /bonjour-hector/)
      assert.ok(!/\x1b\]133;/.test(T.trimBlank(textOf(tab.term)).join('\n')), 'marqueurs absents du texte')

      // Dossier courant suivi (OSC 7).
      since = a.events.length
      await request(base, 'POST', `/api/code/terminal/tabs/${t.id}/input`, { data: 'cd ..\r' })
      const moved = await a.waitFor((e) => e.type === 'updated' && e.terminal.id === t.id && e.terminal.cwd === path.dirname(projectDir), { since })
      assert.equal(moved.terminal.startCwd, projectDir)

      // Titres : numérotés, renommage, titre vide = titre par défaut.
      const r2 = await request(base, 'POST', '/api/code/terminal/tabs', { cwd: path.join(projectDir, 'absent') })
      assert.equal(r2.status, 201)
      assert.equal(r2.json.cwd, os.homedir(), 'dossier absent → dossier personnel')
      if (isWin) assert.equal(r2.json.title, 'PowerShell (2)')
      const renamed = await request(base, 'PATCH', `/api/code/terminal/tabs/${r2.json.id}`, { title: '  Serveur  ' })
      assert.equal(renamed.json.title, 'Serveur')
      const back = await request(base, 'PATCH', `/api/code/terminal/tabs/${r2.json.id}`, { title: '' })
      assert.equal(back.json.title, r2.json.title)
      assert.equal((await request(base, 'PATCH', `/api/code/terminal/tabs/${r2.json.id}`, { title: 3 })).status, 400)
      assert.equal((await request(base, 'DELETE', `/api/code/terminal/tabs/${r2.json.id}`)).status, 204)
      await a.waitFor((e) => e.type === 'closed' && e.id === r2.json.id)

      // Erreurs : onglet inconnu, shell inconnu, saisie invalide.
      assert.equal((await request(base, 'POST', '/api/code/terminal/tabs/term-999/input', { data: 'x' })).status, 404)
      assert.equal((await request(base, 'POST', '/api/code/terminal/tabs', { shell: 'tcsh' })).status, 400)
      assert.equal((await request(base, 'POST', `/api/code/terminal/tabs/${t.id}/input`, { data: 42 })).status, 400)

      // Vue publiée par le client.
      assert.equal((await request(base, 'POST', '/api/code/terminal/view', { open: true, activeId: t.id })).status, 204)
      assert.deepEqual((await request(base, 'GET', '/api/code/terminal/state')).json.view, { open: true, activeId: t.id })
      assert.equal((await request(base, 'POST', '/api/code/terminal/view', { open: 'oui' })).status, 400)
      await request(base, 'POST', '/api/code/terminal/view', { open: false, activeId: null })
    } finally {
      a.close()
    }
  })

  test('limite de 20 onglets (409)', async () => {
    const extra = []
    try {
      while (M.list().length < T.LIMITS.MAX_TABS) {
        const r = await request(base, 'POST', '/api/code/terminal/tabs', { shell: isWin ? 'cmd' : MAIN })
        assert.equal(r.status, 201, r.text)
        extra.push(r.json.id)
      }
      const over = await request(base, 'POST', '/api/code/terminal/tabs', {})
      assert.equal(over.status, 409)
      assert.match(over.json.error, /20 au plus/)
    } finally {
      for (const id of extra) await request(base, 'DELETE', `/api/code/terminal/tabs/${id}`)
    }
  })

  test('redimensionnement : pty et émulateur, bornes, updated', async () => {
    const a = await sse(base)
    try {
      const tab = M.list().find((t) => t.shell.id === MAIN && t.running)
      await tab.waitReady()
      const since = a.events.length
      assert.equal((await request(base, 'POST', `/api/code/terminal/tabs/${tab.id}/resize`, { cols: 90, rows: 20 })).status, 204)
      const up = await a.waitFor((e) => e.type === 'updated' && e.terminal.id === tab.id && e.terminal.cols === 90, { since })
      assert.equal(up.terminal.rows, 20)
      assert.deepEqual([tab.term.cols, tab.term.rows], [90, 20])
      // Nouvel instantané à la nouvelle taille : l'écran du serveur fait foi (ConPTY redessine
      // à sa façon, un client qui a réorganisé ses lignes le reprend).
      const snap = await a.waitFor((e) => e.type === 'snapshot' && e.id === tab.id && e.cols === 90, { since })
      assert.equal(snap.rows, 20)
      const width = await run(tools.TerminalRun, { command: isWin ? '[Console]::WindowWidth' : 'tput cols', tabId: tab.id })
      assert.equal(width.display.output.trim(), '90', width.output)
      await tab.sync()
      await sleep(100)
      assert.deepEqual(textOf(await replay(a.events, tab.id)), textOf(tab.term), 'écran rejoué identique à celui du serveur')
      await request(base, 'POST', `/api/code/terminal/tabs/${tab.id}/resize`, { cols: 5, rows: 1000 })
      assert.deepEqual([tab.cols, tab.rows], [10, 200], 'bornes 10–500 × 4–200')
      assert.equal((await request(base, 'POST', `/api/code/terminal/tabs/${tab.id}/resize`, { cols: 'large' })).status, 400)
      await request(base, 'POST', `/api/code/terminal/tabs/${tab.id}/resize`, { cols: 100, rows: 30 })
    } finally {
      a.close()
    }
  })

  test('cohérence : instantané + sorties d’un abonné arrivé pendant un flot de sortie', async () => {
    const a = await sse(base)
    let b = null
    try {
      await a.waitFor((e) => e.type === 'hello')
      const r = await request(base, 'POST', '/api/code/terminal/tabs', { cwd: projectDir, cols: 80, rows: 24 })
      const id = r.json.id
      const tab = M.get(id)
      await tab.waitReady()
      const N = 4000
      const flood = `node -e "let i=0;const t=setInterval(()=>{for(let k=0;k<20&&i<${N};k++)console.log('ligne '+(++i));if(i>=${N})clearInterval(t)},8)"`
      const since = a.events.length
      await request(base, 'POST', `/api/code/terminal/tabs/${id}/input`, { data: `${flood}\r` })
      // Abonné tardif : arrive quand le flot a commencé.
      await a.waitFor((e) => e.type === 'output' && e.id === id && /ligne 3\d\d\b/.test(e.data), { since })
      b = await sse(base)
      const snap = await b.waitFor((e) => e.type === 'snapshot' && e.id === id)
      assert.equal(snap.cols, 80)
      assert.equal(snap.rows, 24)
      assert.ok(!snap.data.includes(`ligne ${N}`), 'instantané pris pendant le flot')
      // Fin du flot (133;D) puis sorties restantes regroupées.
      await a.waitFor((e) => e.type === 'updated' && e.terminal.id === id && e.terminal.busy === false && e.terminal.lastExitCode === 0, { since, ms: 60000 })
      await sleep(300)
      const afterSnap = b.events.slice(b.events.indexOf(snap) + 1).filter((e) => e.type === 'output' && e.id === id)
      assert.ok(afterSnap.length > 0, 'sorties reçues après l’instantané')
      const ib = b.events.indexOf(snap)
      assert.ok(!b.events.slice(0, ib).some((e) => e.type === 'output' && e.id === id), 'aucune sortie avant l’instantané')
      await tab.sync()
      const server = textOf(tab.term)
      for (const [name, client] of [['abonné du début', a], ['abonné tardif', b]]) {
        const lines = textOf(await replay(client.events, id))
        const nums = lines.map((l) => /^ligne (\d+)$/.exec(l)).filter(Boolean).map((m) => Number(m[1]))
        assert.equal(nums.length, N, `${name} : ${N} lignes, ni perdues ni répétées (${nums.length})`)
        assert.ok(nums.every((n, i) => n === i + 1), `${name} : lignes dans l’ordre`)
        assert.deepEqual(lines.slice(-30), server.slice(-30), `${name} : même écran que le serveur`)
      }
      await request(base, 'DELETE', `/api/code/terminal/tabs/${id}`)
    } finally {
      a.close()
      b?.close()
    }
  })

  test('effacer : historique vidé (écran gardé), événement clear', async () => {
    const a = await sse(base)
    try {
      const r = await request(base, 'POST', '/api/code/terminal/tabs', { cwd: projectDir, cols: 80, rows: 10 })
      const id = r.json.id
      const tab = M.get(id)
      await tab.waitReady()
      await run(tools.TerminalRun, { command: 'node -e "for(let i=1;i<=50;i++)console.log(\'avant \'+i)"', tabId: id })
      await tab.sync()
      assert.ok(tab.term.buffer.normal.length > 10)
      const since = a.events.length
      assert.equal((await request(base, 'POST', `/api/code/terminal/tabs/${id}/clear`)).status, 204)
      await a.waitFor((e) => e.type === 'clear' && e.id === id, { since })
      await sleep(800)
      await tab.sync()
      const text = textOf(tab.term).join('\n')
      assert.ok(!/avant 1\b/.test(text), 'historique effacé')
      assert.ok(tab.term.buffer.normal.length <= 10 + 1)
      await request(base, 'DELETE', `/api/code/terminal/tabs/${id}`)
    } finally {
      a.close()
    }
  })

  test('arrêt du shell (exit 5), saisie refusée (409), relance (même id)', async () => {
    const a = await sse(base)
    try {
      const r = await request(base, 'POST', '/api/code/terminal/tabs', { cwd: projectDir })
      const id = r.json.id
      const tab = M.get(id)
      await tab.waitReady()
      const pid1 = tab.pid
      await request(base, 'POST', `/api/code/terminal/tabs/${id}/input`, { data: 'exit 5\r' })
      const ex = await a.waitFor((e) => e.type === 'exited' && e.id === id)
      assert.equal(ex.exitCode, 5)
      assert.equal(M.get(id).status, 'exited')
      const refused = await request(base, 'POST', `/api/code/terminal/tabs/${id}/input`, { data: 'x' })
      assert.equal(refused.status, 409)
      const restarted = await request(base, 'POST', `/api/code/terminal/tabs/${id}/restart`)
      assert.equal(restarted.status, 200, restarted.text)
      assert.equal(restarted.json.id, id)
      assert.equal(restarted.json.status, 'running')
      assert.notEqual(restarted.json.pid, pid1)
      assert.equal(restarted.json.cwd, projectDir)
      assert.equal((await request(base, 'POST', `/api/code/terminal/tabs/${id}/restart`)).status, 409, 'déjà relancé')
      await tab.waitReady()
      const again = await run(tools.TerminalRun, { command: 'echo relance', tabId: id })
      assert.equal(again.display.exitCode, 0)
      await request(base, 'DELETE', `/api/code/terminal/tabs/${id}`)
    } finally {
      a.close()
    }
  })

  test('fermeture : l’arbre de processus est tué (commande lancée dans l’onglet)', async () => {
    const a = await sse(base)
    try {
      const r = await request(base, 'POST', '/api/code/terminal/tabs', { cwd: projectDir })
      const id = r.json.id
      const tab = M.get(id)
      await tab.waitReady()
      const needle = `hectorarbre${Date.now()}`
      await request(base, 'POST', `/api/code/terminal/tabs/${id}/input`, { data: `node -e "setInterval(()=>{},1000)" ${needle}\r` })
      for (let i = 0; i < 50 && !processesWith(needle).length; i++) await sleep(200)
      assert.ok(processesWith(needle).length > 0, 'commande lancée')
      assert.equal((await request(base, 'DELETE', `/api/code/terminal/tabs/${id}`)).status, 204)
      await a.waitFor((e) => e.type === 'closed' && e.id === id)
      for (let i = 0; i < 20 && processesWith(needle).length; i++) await sleep(250)
      assert.deepEqual(processesWith(needle), [], 'processus de l’onglet arrêtés')
      assert.equal(M.get(id), null)
      assert.equal((await request(base, 'DELETE', `/api/code/terminal/tabs/${id}`)).status, 404)
    } finally {
      a.close()
    }
  })
})

// ─── Fermeture sans bruit, processus libéré ───────────────────────────────────────

test('fermeture sans « AttachConsole failed » ; le processus du serveur n’est pas retenu', { skip: SKIP }, () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-terminal-child-'))
  tempDirs.push(dir)
  const mod = path.join(__dirname, '..', 'utils', 'code', 'terminal').replace(/\\/g, '/')
  const code = `
    const T = require(${JSON.stringify(mod)})
    const settings = { code: {} }
    ;(async () => {
      const a = T.manager.create({ cwd: ${JSON.stringify(projectDir)}, settings })
      await a.waitReady()
      await a.run('node -e "setInterval(()=>{},1000)"', { timeoutMs: 1500 })
      await T.manager.close(a.id)
      const b = T.manager.create({ cwd: ${JSON.stringify(projectDir)}, settings })
      await b.waitReady()
      b.write('exit 2\\r')
      await b.waitEvent(['exit'], 10000)
      const c = T.manager.create({ settings })
      await T.manager.close(c.id)
      console.log('fini', b.exitCode)
    })().catch((e) => { console.error('ERREUR', e); process.exitCode = 1 })`
  const r = spawnSync(process.execPath, ['-e', code], { encoding: 'utf8', timeout: 60000, env: { ...process.env, HECTOR_DATA_DIR: dir }, windowsHide: true })
  assert.equal(r.signal, null, 'le processus sort de lui-même (rien ne le retient)')
  assert.equal(r.status, 0, r.stderr)
  assert.match(r.stdout, /fini 2/)
  assert.ok(!/AttachConsole/i.test(r.stderr), r.stderr)
  assert.equal(r.stderr.trim(), '')
})

test('arrêt du serveur : les shells et ce qu’ils lancent meurent avec lui', { skip: SKIP }, async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-terminal-exit-'))
  tempDirs.push(dir)
  const mod = path.join(__dirname, '..', 'utils', 'code', 'terminal').replace(/\\/g, '/')
  const needle = `hectorsortie${Date.now()}`
  const code = `
    const T = require(${JSON.stringify(mod)})
    ;(async () => {
      const t = T.manager.create({ cwd: ${JSON.stringify(projectDir)}, settings: { code: {} } })
      await t.waitReady()
      await t.run('node -e "setInterval(()=>{},1000)" ${needle}', { timeoutMs: 2000 })
      console.log('lancé')
      process.exit(0)
    })()`
  const r = spawnSync(process.execPath, ['-e', code], { encoding: 'utf8', timeout: 60000, env: { ...process.env, HECTOR_DATA_DIR: dir }, windowsHide: true })
  assert.equal(r.status, 0, r.stderr)
  assert.match(r.stdout, /lancé/)
  for (let i = 0; i < 20 && processesWith(needle).length; i++) await sleep(250)
  assert.deepEqual(processesWith(needle), [], 'aucun processus orphelin')
})

test('réponses de l’émulateur au shell : requêtes seulement, jamais d’écho', { skip: SKIP }, async () => {
  const t = M.create({ cwd: projectDir, shell: isWin && hasShell('cmd') ? 'cmd' : MAIN, settings: SETTINGS })
  try {
    await t.waitReady()
    const sent = []
    const realWrite = t.pty.write.bind(t.pty)
    t.pty.write = (d) => { sent.push(d) }
    // DA1, DSR (curseur), DSR (état), texte et rapport de focus simulé.
    await new Promise((r) => t.term.write('\x1b[c\x1b[6nbonjour\x1b[5n', r))
    t.pty.write = realWrite
    assert.ok(sent.length >= 3, JSON.stringify(sent))
    assert.ok(sent.every((d) => d.startsWith('\x1b')), JSON.stringify(sent))
    assert.ok(!sent.join('').includes('bonjour'))
    assert.ok(sent.some((d) => /^\x1b\[\?[\d;]+c$/.test(d)), 'réponse DA')
    assert.ok(sent.some((d) => /^\x1b\[\d+;\d+R$/.test(d)), 'position du curseur')
  } finally {
    await M.close(t.id)
  }
})

// ─── Intégration shell ───────────────────────────────────────────────────────────

describe('intégration shell', { skip: SKIP }, () => {
  test('PowerShell : invite du profil enveloppée (gardée), mode strict, codes de sortie exacts, $LASTEXITCODE intact', { skip: !isWin && 'Windows seulement' }, async () => {
    // Profil simulé : mode strict et invite personnalisée.
    const prelude = 'Set-StrictMode -Version Latest\nfunction global:prompt { Write-Host -NoNewline "[moi] "; "OK> " }'
    const t = M.create({ cwd: projectDir, settings: SETTINGS, launchOptions: { prelude } })
    try {
      assert.ok(await t.waitReady())
      const errs = await t.run('$Error.Count', { timeoutMs: 15000 })
      assert.deepEqual(errs.lines, ['0'], 'aucune erreur laissée par l’intégration (mode strict)')
      const steps = [['cmd /c exit 3', 3], ['Get-Item C:\\hector-absent', 1], ['cmd /c exit 3', 3], ['cmd /c exit 4', 4], ['Get-Date -Format yyyy', 0]]
      for (const [cmd, code] of steps) {
        const r = await t.run(cmd, { timeoutMs: 15000 })
        assert.equal(r.status, 'done', cmd)
        assert.equal(r.exitCode, code, cmd)
        assert.equal(t.lastExitCode, code)
      }
      const lec = await t.run('$LASTEXITCODE', { timeoutMs: 15000 })
      assert.deepEqual(lec.lines, ['4'], 'la variable de l’utilisateur n’est pas touchée')
      const screen = textOf(t.term).join('\n')
      assert.match(screen, /\[moi\] OK> Get-Date -Format yyyy/, 'invite du profil affichée')
      assert.ok(!/PS [A-Z]:\\/.test(screen), 'invite par défaut non rétablie')
    } finally {
      await M.close(t.id)
    }
  })

  test('PowerShell sans PSReadLine : fin de commande et code relevés sans 133;C', { skip: !isWin && 'Windows seulement' }, async () => {
    const t = M.create({ cwd: projectDir, settings: SETTINGS, launchOptions: { prelude: 'Remove-Module PSReadLine -ErrorAction SilentlyContinue' } })
    try {
      assert.ok(await t.waitReady())
      const r = await t.run('Write-Output un deux; cmd /c exit 6', { timeoutMs: 15000 })
      assert.equal(r.status, 'done')
      assert.equal(r.exitCode, 6)
      assert.deepEqual(r.lines, ['un', 'deux'])
      assert.equal(t.cSeq, 0, 'pas de 133;C sans PSReadLine')
      assert.equal(t.integration, true)
    } finally {
      await M.close(t.id)
    }
  })

  test('Git Bash / bash : PS0 (133;C), code de sortie, dossier courant, sortie sans fin de ligne', { skip: !hasShell('bash') && 'bash absent' }, async () => {
    const t = M.create({ cwd: projectDir, shell: 'bash', settings: SETTINGS })
    try {
      assert.ok(await t.waitReady(), 'invite intégrée')
      const r = await t.run('echo bonjour; false', { timeoutMs: 15000 })
      assert.equal(r.exitCode, 1)
      assert.deepEqual(r.lines, ['bonjour'])
      assert.ok(t.cSeq > 0)
      assert.equal(t.command, 'echo bonjour; false')
      const p = await t.run('printf xyz', { timeoutMs: 15000 })
      assert.deepEqual(p.lines, ['xyz'])
      await t.run('cd ..', { timeoutMs: 15000 })
      await sleep(300)
      assert.equal(t.cwd, path.dirname(projectDir))
    } finally {
      await M.close(t.id)
    }
  })

  test('shell sans intégration (exécutable quelconque : node) : fin devinée au calme de la sortie', async () => {
    const t = M.create({ cwd: projectDir, shell: process.execPath, settings: SETTINGS })
    try {
      assert.equal(t.shell.id, 'custom')
      assert.equal(t.title, path.basename(process.execPath))
      const r = await run(tools.TerminalRun, { command: "console.log('sans-' + 'integration')", tabId: t.id })
      assert.equal(r.display.status, 'done')
      assert.equal(r.display.exitCode, null)
      assert.equal(r.display.integration, false)
      assert.match(r.display.output, /^sans-integration$/m)
      assert.match(r.output, /looks finished \(exit code unknown\)/)
      assert.match(r.output, /no shell integration/)
    } finally {
      await M.close(t.id)
    }
  })

  test('cmd : invite intégrée (PROMPT), sortie relevée, pas de code de sortie', { skip: !hasShell('cmd') && 'cmd absent' }, async () => {
    const t = M.create({ cwd: projectDir, shell: 'cmd', settings: SETTINGS })
    try {
      assert.ok(await t.waitReady())
      const r = await t.run('echo bonjour cmd', { timeoutMs: 15000 })
      assert.equal(r.status, 'done')
      assert.equal(r.exitCode, null)
      assert.deepEqual(r.lines, ['bonjour cmd'])
      assert.equal(t.busy, false)
      assert.equal(t.integration, true)
      await t.run('cd ..', { timeoutMs: 15000 })
      await sleep(300)
      assert.equal(t.cwd, path.dirname(projectDir))
    } finally {
      await M.close(t.id)
    }
  })
})

// ─── Outils Terminal* (faux contexte) ────────────────────────────────────────────

describe('outils Terminal*', { skip: SKIP }, () => {
  const events = []
  const onShow = (e) => events.push(e)
  let fakeSub

  before(async () => {
    await M.shutdown()
    // Abonné factice : relève show et activity comme le client.
    fakeSub = { send: onShow, tabs: new Map(), tabEvent: () => {}, deliver: () => {}, closed: false }
    M.subscribers.add(fakeSub)
    M.setView({ open: false, activeId: null })
  })

  after(async () => {
    M.subscribers.delete(fakeSub)
    await M.shutdown()
  })

  test('TerminalRead sans onglet : réponse claire, outils différés chargés', async () => {
    const loaded = []
    const ctx = makeCtx({ toolset: { deferred: ['TerminalRun', 'TerminalTabs', 'BrowserAction'] }, loadTools: (n) => loaded.push(...n) })
    const r = await run(tools.TerminalRead, {}, ctx)
    assert.match(r.output, /No terminal tab is open/)
    assert.match(r.output, /\nNext: /)
    assert.equal(r.display.tabId, null)
    assert.deepEqual(loaded, ['TerminalRun', 'TerminalTabs'])
  })

  test('TerminalRun : nouvel onglet du modèle, sortie, code, display du contrat ; réutilisation', async () => {
    const loaded = []
    const ctx = makeCtx({ toolset: { deferred: ['TerminalTabs'] }, loadTools: (n) => loaded.push(...n) })
    const r = await run(tools.TerminalRun, { command: isWin ? 'Write-Output alpha beta; cmd /c exit 2' : 'printf "alpha\\nbeta\\n"; (exit 2)' }, ctx)
    const d = r.display
    assert.deepEqual(Object.keys(d).sort(), ['command', 'cwd', 'durationMs', 'exitCode', 'integration', 'lines', 'newTab', 'output', 'status', 'tabId', 'title', 'truncated'].sort())
    assert.equal(d.status, 'done')
    assert.equal(d.exitCode, 2)
    assert.equal(d.output, 'alpha\nbeta')
    assert.equal(d.lines, 2)
    assert.equal(d.newTab, true)
    assert.equal(d.integration, true)
    assert.equal(d.cwd, projectDir)
    assert.match(r.output, /exit code 2/)
    assert.match(r.output, /\nNext: read the error above/)
    assert.ok(!/\x1b/.test(r.output), 'texte brut')
    assert.deepEqual(loaded, ['TerminalTabs'])
    const tab = M.get(d.tabId)
    assert.equal(tab.by, 'model')
    assert.equal(tab.sessionId, 'term-test')
    assert.ok(events.some((e) => e.type === 'show' && e.id === d.tabId), 'show envoyé')
    const acts = events.filter((e) => e.type === 'activity' && e.id === d.tabId)
    assert.ok(acts.some((e) => /^Exécute « /.test(e.label || '')) && acts[acts.length - 1].label === null, 'activité puis fin')
    // Même session : l'onglet au repos est réutilisé ; autre session : nouvel onglet.
    const again = await run(tools.TerminalRun, { command: 'echo encore' }, ctx)
    assert.equal(again.display.tabId, d.tabId)
    assert.equal(again.display.newTab, false)
    assert.equal(again.display.exitCode, 0)
    const other = await run(tools.TerminalRun, { command: 'echo autre' }, makeCtx({ sessionId: 'autre-session' }))
    assert.notEqual(other.display.tabId, d.tabId)
  })

  test('TerminalRun : jamais l’onglet de l’utilisateur sans tabId ; refus occupé, saisie en cours, multiligne', async () => {
    const user = M.create({ cwd: projectDir, settings: SETTINGS, by: 'user', sessionId: 'term-test' })
    await user.waitReady()
    const ctx = makeCtx({ sessionId: 'session-neuve' })
    const r = await run(tools.TerminalRun, { command: 'echo neuf' }, ctx)
    assert.notEqual(r.display.tabId, user.id)
    // Commande longue : toujours en cours après le délai, sortie partielle.
    const long = await run(tools.TerminalRun, { command: 'node -e "console.log(\'debut\');setTimeout(()=>console.log(\'fin\'),6000)"', timeout: 3 }, ctx)
    assert.equal(long.display.status, 'running')
    assert.match(long.output, /still running/)
    assert.match(long.output, /Next: check it later with TerminalRead/)
    assert.match(long.display.output, /debut/)
    // Onglet occupé : refus explicite ; sans tabId, un autre onglet est ouvert.
    await assert.rejects(run(tools.TerminalRun, { command: 'echo x', tabId: long.display.tabId }, ctx), /is busy running .*TerminalTabs \{"action":"interrupt"/)
    const elsewhere = await run(tools.TerminalRun, { command: 'echo ailleurs' }, ctx)
    assert.notEqual(elsewhere.display.tabId, long.display.tabId)
    // TerminalRead attend la suite.
    const read = await run(tools.TerminalRead, { tabId: long.display.tabId, wait_for_output_ms: 15000 }, ctx)
    assert.match(read.display.text, /fin/)
    // Saisie en cours à l'invite : refus.
    M.input(user.id, 'abc')
    await sleep(500)
    await assert.rejects(run(tools.TerminalRun, { command: 'echo y', tabId: user.id }, ctx), /typing at the prompt/)
    M.input(user.id, '\x1b')
    await assert.rejects(run(tools.TerminalRun, { command: 'echo a\necho b' }, ctx), /single command line/)
    await assert.rejects(run(tools.TerminalRun, { command: 'echo x', tabId: 'term-999' }, ctx), /No terminal tab "term-999"/)
  })

  test('TerminalRead : onglet au premier plan, sinon dernier utilisé ; ligne d’état ; display du contrat', async () => {
    const tabs = M.list()
    const front = tabs[0]
    M.setView({ open: true, activeId: front.id })
    const r = await run(tools.TerminalRead, { lines: 5 })
    assert.equal(r.display.tabId, front.id)
    assert.deepEqual(Object.keys(r.display).sort(), ['busy', 'command', 'cwd', 'exited', 'lastExitCode', 'lines', 'screen', 'tabId', 'text', 'title', 'truncated'].sort())
    assert.equal(r.display.screen, false)
    assert.ok(r.display.lines <= 5)
    assert.match(r.output, new RegExp(`^Tab ${front.id} "`))
    M.setView({ open: false, activeId: front.id })
    const last = tabs[tabs.length - 1]
    last.lastUsedAt = Date.now() + 1000
    const r2 = await run(tools.TerminalRead, {})
    assert.equal(r2.display.tabId, last.id)
  })

  test('TerminalTabs : list, open, select, send, interrupt, close', async () => {
    const ctx = makeCtx({ sessionId: 'tabs-session' })
    const list = await run(tools.TerminalTabs, {}, ctx)
    assert.equal(list.display.action, 'list')
    for (const t of list.display.tabs) assert.deepEqual(Object.keys(t).sort(), ['active', 'busy', 'by', 'command', 'cwd', 'exited', 'shell', 'tabId', 'title'].sort())
    const opened = await run(tools.TerminalTabs, { action: 'new', title: 'Essai' }, ctx)
    assert.equal(opened.display.action, 'open')
    const id = opened.display.tabId
    assert.equal(M.get(id).title, 'Essai')
    assert.equal(M.get(id).by, 'model')
    const sel = await run(tools.TerminalTabs, { action: 'select', tabId: id }, ctx)
    assert.match(sel.output, /Brought tab/)
    assert.ok(events.some((e) => e.type === 'show' && e.id === id))
    const sent = await run(tools.TerminalTabs, { action: 'send', tabId: id, text: 'echo envoye-hector' }, ctx)
    assert.match(sent.output, /envoye-hector/)
    await run(tools.TerminalTabs, { action: 'send', tabId: id, text: 'node -e "setInterval(()=>{},1000)"' }, ctx)
    await sleep(800)
    assert.ok(M.get(id).busy || !isWin, 'commande en cours')
    const stop = await run(tools.TerminalTabs, { action: 'ctrl_c', tabId: id }, ctx)
    assert.match(stop.output, /Sent Ctrl\+C/)
    if (isWin) assert.match(stop.output, /stopped/)
    await assert.rejects(run(tools.TerminalTabs, { action: 'interrupt' }, ctx), /needs tabId/)
    const closed = await run(tools.TerminalTabs, { action: 'close', tabId: id }, ctx)
    assert.match(closed.output, /Closed tab/)
    assert.equal(M.get(id), null)
  })

  test('TUI : TerminalRun rend la main quand le programme attend, keys le pilote, l’écran montre le choix surligné', async () => {
    // Petit menu plein écran : écran alternatif, curseur caché, mode curseur application,
    // choix en vidéo inverse ; Entrée affiche le choix et quitte.
    fs.writeFileSync(path.join(projectDir, 'menu.js'), `
const items = ['alpha', 'beta', 'gamma']
let i = 0
const out = process.stdout
out.write('\\x1b[?1049h\\x1b[?25l\\x1b[?1h')
const draw = () => out.write('\\x1b[H\\x1b[2JChoose:\\r\\n' + items.map((x, j) => (j === i ? '\\x1b[7m> ' + x + '\\x1b[0m' : '  ' + x)).join('\\r\\n'))
draw()
process.stdin.setRawMode(true)
process.stdin.setEncoding('utf8')
process.stdin.on('data', (d) => {
  for (const k of d.match(/\\x1b(?:\\[|O)[A-D]|[\\s\\S]/g)) {
    if (/^\\x1b.B$/.test(k)) { i = Math.min(items.length - 1, i + 1); draw() }
    else if (/^\\x1b.A$/.test(k)) { i = Math.max(0, i - 1); draw() }
    else if (k === '\\r') { out.write('\\x1b[?25h\\x1b[?1l\\x1b[?1049l'); console.log('chose ' + items[i]); process.exit(0) }
    else if (k === '\\x03') { out.write('\\x1b[?25h\\x1b[?1049l'); process.exit(130) }
  }
})
`)
    const ctx = makeCtx({ sessionId: 'tui-session' })
    const t0 = Date.now()
    const r = await run(tools.TerminalRun, { command: 'node menu.js', newTab: true, timeout: 30 }, ctx)
    assert.equal(r.display.status, 'running')
    assert.ok(Date.now() - t0 < 15000, `rendu avant le délai (${Date.now() - t0} ms)`)
    assert.match(r.output, /seems to wait for input \(full-screen program\)/)
    assert.match(r.output, /Screen of a full-screen program \(\d+ rows × \d+ columns, cursor hidden\):/)
    assert.match(r.output, /Choose:\n> alpha\n {2}beta\n {2}gamma/)
    assert.match(r.output, /Highlighted \(reverse video or colored background\): row 2 "> alpha"\./)
    assert.match(r.output, /Next: drive it with TerminalTabs \{"action":"keys"/)
    assert.match(r.display.output, /> alpha/)
    const id = r.display.tabId
    const tab = M.get(id)
    // Une touche : nouvel écran, choix surligné déplacé.
    const k1 = await run(tools.TerminalTabs, { action: 'keys', tabId: id, keys: ['Down'] }, ctx)
    assert.match(k1.output, /^Pressed Down in tab /)
    assert.match(k1.output, /row 3 "> beta"/)
    assert.equal(k1.display.action, 'keys')
    assert.deepEqual(k1.display.sequence, [{ key: 'Down' }])
    assert.equal(k1.display.fullScreen, true)
    assert.match(k1.display.screen, /> beta/)
    assert.ok(Array.isArray(k1.display.tabs))
    // Lecture : l'écran du programme plein écran, automatiquement.
    const read = await run(tools.TerminalRead, { tabId: id }, ctx)
    assert.equal(read.display.screen, true)
    assert.match(read.output, /Screen of a full-screen program/)
    assert.match(read.output, /Next: drive the program with TerminalTabs/)
    assert.match(read.display.text, /> beta/)
    // Touche, répétition, puis Entrée : le programme se termine, le shell reprend la main.
    const k2 = await run(tools.TerminalTabs, { action: 'keys', tabId: id, keys: 'Up Down*2 Enter' }, ctx)
    assert.deepEqual(k2.display.sequence, [{ key: 'Up' }, { key: 'Down', repeat: 2 }, { key: 'Enter' }])
    await tab.waitEvent(['end'], 5000)
    await tab.sync()
    assert.equal(tab.lastExitCode, 0)
    assert.ok(tab.readText(50).lines.some((l) => l.includes('chose gamma')), tab.readText(50).lines.join('\n'))
    // Lecture d'écran demandée hors programme plein écran : curseur et ligne du curseur.
    const plain = await run(tools.TerminalRead, { tabId: id, screen: true }, ctx)
    assert.equal(plain.display.screen, true)
    assert.match(plain.output, /^Screen \(\d+ rows × \d+ columns, cursor at row \d+, column \d+\):$/m)
    assert.match(plain.output, /Cursor line \(row \d+\): /)
    // Texte tapé puis Entrée dans un programme qui lit une ligne.
    const ask = await run(tools.TerminalRun, { command: 'node -e "process.stdin.once(\'data\', (d) => { console.log(\'got \' + String(d).trim()); process.exit(0) })"', tabId: id, timeout: 2 }, ctx)
    assert.equal(ask.display.status, 'running')
    const sent = await run(tools.TerminalTabs, { action: 'send', tabId: id, text: 'bonjour' }, ctx)
    assert.match(sent.output, /^Typed 7 characters and Enter in tab /)
    assert.deepEqual(sent.display.sequence, [{ text: 'bonjour' }, { key: 'Enter' }])
    await tab.waitEvent(['end'], 5000)
    await tab.sync()
    assert.ok(tab.readText(50).lines.some((l) => l === 'got bonjour'), tab.readText(50).lines.join('\n'))
    // Trop de touches d'un coup : refus qui dit quoi faire.
    await assert.rejects(run(tools.TerminalTabs, { action: 'keys', tabId: id, keys: ['Down*100', 'Down*100', 'Down*100', 'Down*100'] }, ctx), /Too many keys at once/)
    await assert.rejects(run(tools.TerminalTabs, { action: 'keys', tabId: id }, ctx), /keys needs at least one key/)
    await M.close(id)
  })

  test('invite sans retour à la ligne : rendu tout de suite (n° 39), surlignage de cette exécution seulement (n° 40), réponse permise à un script (n° 38)', async () => {
    fs.writeFileSync(path.join(projectDir, 'quiz.js'), `
if (process.argv[2] === 'menu') {
  process.stdout.write('Niveau ?\\r\\n\\x1b[7m> Facile\\x1b[0m\\r\\n  Difficile\\r\\n')
  process.exit(0)
}
const rl = require('readline').createInterface({ input: process.stdin, output: process.stdout })
rl.question('Quel est ton prénom ? ', (name) => { console.log('Bonjour ' + name); rl.close(); process.exit(0) })
`)
    const ctx = makeCtx({ sessionId: 'quiz-session' })
    const menu = await run(tools.TerminalRun, { command: 'node quiz.js menu', newTab: true }, ctx)
    assert.equal(menu.display.status, 'done', menu.output)
    const id = menu.display.tabId
    const tab = M.get(id)
    const t0 = Date.now()
    const r = await run(tools.TerminalRun, { command: 'node quiz.js', tabId: id, timeout: 20 }, ctx)
    const took = Date.now() - t0
    assert.equal(r.display.status, 'running', r.output)
    assert.ok(took < 6000, `invite repérée bien avant le délai (${took} ms)`)
    assert.match(r.output, /seems to wait for input \(prompt\)/)
    assert.match(r.output, /Cursor line \(row \d+\): "Quel est ton prénom \?"/)
    // Le « > Facile » surligné de l'exécution précédente est encore à l'écran, mais n'en fait pas partie.
    assert.ok(tab.screen().highlights.some((h) => h.text === '> Facile'), 'menu précédent encore à l’écran')
    assert.doesNotMatch(r.output, /Highlighted/)
    // Réponse au script lancé par le modèle dans son onglet : permise (pas une ligne de code).
    const answer = { action: 'send', tabId: id, text: 'Camille' }
    const p = decide(tools.TerminalTabs, answer, { sessionId: 'quiz-session' })
    assert.equal(p.behavior, 'allow', p.reason)
    await run(tools.TerminalTabs, answer, ctx)
    await tab.waitEvent(['end'], 5000)
    await tab.sync()
    assert.ok(tab.readText(50).lines.some((l) => l === 'Bonjour Camille'), tab.readText(50).lines.join('\n'))
    // Une console nue (REPL) reste demandée.
    tab.busy = true
    tab.command = 'node'
    try {
      assert.equal(decide(tools.TerminalTabs, answer, { sessionId: 'quiz-session' }).behavior, 'ask')
    } finally {
      tab.busy = false
    }
    await M.close(id)
  })

  test('permissions des touches : programme de cet onglet, interpréteur, onglet d’autrui, invite du shell', async () => {
    const Tabs = tools.TerminalTabs
    const mine = M.create({ cwd: projectDir, settings: SETTINGS, by: 'model', sessionId: 'term-test', shell: isWin ? 'powershell' : MAIN })
    const user = M.create({ cwd: projectDir, settings: SETTINGS, by: 'user', shell: isWin ? 'powershell' : MAIN })
    await mine.waitReady()
    await user.waitReady()
    const fam = T.shells.familyOf(user.shell.id)
    try {
      // Le shell attend une commande : sans Entrée, permis ; texte + Entrée, règles du shell ;
      // touches de navigation avant Entrée (historique), demandé.
      assert.equal(decide(Tabs, { action: 'keys', tabId: user.id, keys: ['Tab'] }).behavior, 'allow')
      assert.equal(decide(Tabs, { action: 'keys', tabId: user.id, keys: [fam === 'powershell' ? 'Get-Location' : 'pwd', 'Enter'] }).behavior, 'allow')
      assert.equal(decide(Tabs, { action: 'keys', tabId: user.id, keys: ['npm install', 'Enter'] }).behavior, 'ask')
      const hist = decide(Tabs, { action: 'keys', tabId: user.id, keys: ['Up', 'Enter'] })
      assert.equal(hist.behavior, 'ask')
      assert.match(hist.reason, /historique, complétion/)
      assert.equal(decide(Tabs, { action: 'keys', tabId: user.id, keys: ['Up', 'Enter'] }, { mode: 'plan' }).behavior, 'deny')
      assert.equal(decide(Tabs, { action: 'keys', tabId: user.id, keys: ['Down'] }, { readOnlyAgent: true }).behavior, 'deny')
      // Un programme tourne (état simulé) : permis dans l'onglet du modèle, demandé ailleurs.
      mine.busy = true
      mine.command = 'npm create vite@latest'
      user.busy = true
      user.command = 'htop'
      assert.equal(decide(Tabs, { action: 'keys', tabId: mine.id, keys: ['Down', 'Down', 'Enter'] }).behavior, 'allow')
      assert.equal(decide(Tabs, { action: 'send', tabId: mine.id, text: 'mon-projet' }).behavior, 'allow')
      assert.equal(decide(Tabs, { action: 'keys', tabId: mine.id, keys: ['Down'] }, { sessionId: 'autre' }).behavior, 'ask')
      const other = decide(Tabs, { action: 'keys', tabId: user.id, keys: ['q'] })
      assert.equal(other.behavior, 'ask')
      assert.match(other.reason, /^Touches « q » dans l’onglet « .+ » \(programme en cours : htop\)$/)
      assert.match(decide(Tabs, { action: 'keys', tabId: user.id, keys: ['Down*2', 'Shift+Tab', 'Enter'] }).reason, /^Touches ↓ ×2 · Maj\+Tab · Entrée dans l’onglet /)
      assert.match(decide(Tabs, { action: 'send', tabId: user.id, text: 'oui' }).reason, /^Saisie « oui » · Entrée dans l’onglet /)
      // Interpréteur : une ligne validée par Entrée est demandée, une touche seule non.
      mine.command = 'python'
      const py = decide(Tabs, { action: 'keys', tabId: mine.id, keys: ['import os', 'Enter'] })
      assert.equal(py.behavior, 'ask')
      assert.match(py.reason, /python exécute la ligne validée par Entrée/)
      assert.equal(decide(Tabs, { action: 'keys', tabId: mine.id, keys: ['Up'] }).behavior, 'allow')
      assert.equal(decide(Tabs, { action: 'keys', tabId: mine.id, keys: ['Up'] }, { mode: 'bypassPermissions' }).behavior, 'allow')
      // Aperçus : touches pour un programme ; ligne de commande à l'invite.
      mine.command = 'npm create vite@latest'
      const prep = Tabs.prepare(registry.normalizeArgs(Tabs, { action: 'keys', tabId: mine.id, keys: ['Down*2', 'Enter'] }))
      assert.equal(prep.preview.type, 'keys')
      assert.deepEqual(prep.preview.sequence, [{ key: 'Down', repeat: 2 }, { key: 'Enter' }])
      assert.match(prep.preview.description, /^Pour « npm create vite@latest », onglet « /)
      user.busy = false
      const cmdPrep = Tabs.prepare(registry.normalizeArgs(Tabs, { action: 'keys', tabId: user.id, keys: ['npm install', 'Enter'] }))
      assert.equal(cmdPrep.preview.type, 'command')
      assert.equal(cmdPrep.preview.command, 'npm install')
    } finally {
      mine.busy = false
      user.busy = false
      await M.close(mine.id)
      await M.close(user.id)
    }
  })

  test('permissions : lecture, commandes selon le shell, plan, agents, onglets d’autrui', async () => {
    const R = tools.TerminalRead
    const Run = tools.TerminalRun
    const Tabs = tools.TerminalTabs
    assert.equal(decide(R, {}).behavior, 'allow')
    assert.equal(decide(R, {}, { mode: 'plan' }).behavior, 'allow')
    assert.equal(decide(R, {}, { readOnlyAgent: true }).behavior, 'allow')
    assert.equal(decide(R, {}, { rules: { allow: [], deny: ['TerminalRead'] } }).behavior, 'deny')
    const ps = M.create({ cwd: projectDir, settings: SETTINGS, by: 'user', shell: isWin ? 'powershell' : MAIN })
    const fam = T.shells.familyOf(ps.shell.id)
    const tool = fam === 'powershell' ? 'PowerShell' : 'Bash'
    const otherTool = tool === 'Bash' ? 'PowerShell' : 'Bash'
    // Commande en lecture seule : permise ; commande qui agit : demandée, suggestion TerminalRun(…).
    assert.equal(decide(Run, { command: fam === 'powershell' ? 'Get-ChildItem' : 'ls -la', tabId: ps.id }).behavior, 'allow')
    const asked = decide(Run, { command: 'npm run dev', tabId: ps.id })
    assert.equal(asked.behavior, 'ask')
    assert.ok(asked.suggestions.some((s) => s.rule === 'TerminalRun(npm run dev:*)'), JSON.stringify(asked.suggestions))
    // Règles du shell de l'onglet seulement.
    assert.equal(decide(Run, { command: 'npm run dev', tabId: ps.id }, { rules: { allow: [`${tool}(npm run:*)`], deny: [] } }).behavior, 'allow')
    assert.equal(decide(Run, { command: 'npm run dev', tabId: ps.id }, { rules: { allow: [`${otherTool}(npm run:*)`], deny: [] } }).behavior, 'ask')
    assert.equal(decide(Run, { command: 'npm run dev', tabId: ps.id }, { rules: { allow: ['TerminalRun(npm run:*)'], deny: [] } }).behavior, 'allow')
    assert.equal(decide(Run, { command: 'npm run dev', tabId: ps.id }, { rules: { allow: ['TerminalRun'], deny: [`${tool}(npm run:*)`] } }).behavior, 'deny')
    // Mode plan, agent en lecture seule : refusé, même une lecture.
    const plan = decide(Run, { command: 'ls', tabId: ps.id }, { mode: 'plan' })
    assert.equal(plan.behavior, 'deny')
    assert.match(plan.message, /Plan mode/)
    assert.equal(decide(Run, { command: 'ls', tabId: ps.id }, { readOnlyAgent: true }).behavior, 'deny')
    assert.equal(decide(Run, { command: 'npm run dev' }, { mode: 'bypassPermissions' }).behavior, 'allow')
    if (hasShell('cmd')) {
      const cmd = M.create({ cwd: projectDir, settings: SETTINGS, shell: 'cmd' })
      const c = decide(Run, { command: 'dir', tabId: cmd.id })
      assert.equal(c.behavior, 'ask', 'cmd : toujours demandé')
      assert.match(c.reason, /Invite de commandes/)
      assert.equal(decide(Run, { command: 'dir', tabId: cmd.id }, { rules: { allow: ['Bash', 'PowerShell'], deny: [] } }).behavior, 'ask', 'règles Bash/PowerShell sans effet sur cmd')
      assert.equal(decide(Run, { command: 'dir', tabId: cmd.id }, { rules: { allow: ['TerminalRun'], deny: [] } }).behavior, 'allow')
      await M.close(cmd.id)
    }
    // TerminalTabs : list/open/select permis (même en plan) ; send = commande ; interrupt/close.
    for (const action of ['list', 'open', 'select']) assert.equal(decide(Tabs, { action, tabId: ps.id }, { mode: 'plan' }).behavior, 'allow', action)
    assert.equal(decide(Tabs, { action: 'send', tabId: ps.id, text: 'npm install' }).behavior, 'ask')
    assert.equal(decide(Tabs, { action: 'send', tabId: ps.id, text: fam === 'powershell' ? 'Get-Location' : 'pwd' }).behavior, 'allow')
    assert.equal(decide(Tabs, { action: 'send', tabId: ps.id, text: 'pwd' }, { mode: 'plan' }).behavior, 'deny')
    const int = decide(Tabs, { action: 'interrupt', tabId: ps.id })
    assert.equal(int.behavior, 'ask')
    assert.equal(int.reason, `Interrompre la commande de l’onglet « ${ps.title} »`)
    const cl = decide(Tabs, { action: 'close', tabId: ps.id })
    assert.equal(cl.reason, `Fermer l’onglet « ${ps.title} » du terminal`)
    assert.equal(decide(Tabs, { action: 'close', tabId: ps.id }, { readOnlyAgent: true }).behavior, 'deny')
    const mine = M.create({ cwd: projectDir, settings: SETTINGS, by: 'model', sessionId: 'term-test' })
    assert.equal(decide(Tabs, { action: 'interrupt', tabId: mine.id }).behavior, 'allow')
    assert.equal(decide(Tabs, { action: 'close', tabId: mine.id }).behavior, 'allow')
    assert.equal(decide(Tabs, { action: 'close', tabId: mine.id }, { sessionId: 'autre' }).behavior, 'ask')
    assert.equal(decide(Tabs, { action: 'close', tabId: mine.id }, { mode: 'plan' }).behavior, 'deny')
    // Aperçu de la demande : commande et shell.
    const prep = await Run.prepare({ command: 'npm run dev', tabId: ps.id }, makeCtx())
    assert.equal(prep.preview.type, 'command')
    assert.equal(prep.preview.command, 'npm run dev')
    assert.equal(prep.preview.shell, fam === 'powershell' ? 'powershell' : 'bash')
    await M.close(ps.id)
    await M.close(mine.id)
  })

  test('moteur : TerminalRead charge TerminalRun ; lecture seule sans demande, commande qui agit demandée', async () => {
    const engine = require('../utils/code/engine')
    const sessions = require('../models/codeSession')
    const { defaults } = require('../models/setting')
    await M.shutdown()
    M.subscribers.add(fakeSub)
    const settings = defaults()
    settings.code = { ...settings.code, toolSearch: 'always', terminalShell: MAIN }
    const readOnly = isWin ? 'Get-Location' : 'pwd'
    const script = [
      { calls: [{ name: 'TerminalRead', args: {} }] },
      { calls: [{ name: 'TerminalRun', args: { command: readOnly } }] },
      { calls: [{ name: 'TerminalRun', args: { command: 'npm install left-pad' } }] },
      { content: 'Fini.' },
    ]
    const seen = []
    let i = 0
    const provider = {
      model: 'fake-model',
      baseUrl: 'http://fake.test/terminal',
      async getContextLength() { return 65536 }, // 64k : le prompt de Code et les outils d'un petit modèle (≈ 30k jetons estimés depuis le 18 déc. 2026, textes repris de Claude Code) dépassent le seuil de compaction d'une fenêtre de 32k.
      async generateTitle() { return 'Titre' },
      async streamChat({ messages, tools: defs = [], onToken }) {
        seen.push({ messages: JSON.parse(JSON.stringify(messages)), tools: defs.map((t) => t.function.name) })
        const step = script[i++]
        if (step.content) onToken(step.content)
        return { toolCalls: (step.calls || []).map((c) => ({ id: '', name: c.name, arguments: JSON.stringify(c.args) })) }
      },
    }
    sessions.createSession({ id: 'engine-terminal', root: projectDir, mode: 'default', providerId: 'fake', model: 'fake-model' })
    const evs = []
    const asked = []
    const result = await engine.runTurn({
      sessionId: 'engine-terminal',
      provider,
      settings,
      input: { userMessageId: 'u-t1', assistantMessageId: 'a-t1', text: 'Regarde mon terminal.', display: 'Regarde mon terminal.', kind: 'prompt', images: [] },
      emit: (e) => evs.push(e),
      interact: { permission: async (req) => { asked.push(req); return { decision: 'deny', feedback: 'Pas maintenant.' } } },
    })
    assert.equal(result.status, 'completed', JSON.stringify(result))
    assert.ok(seen[0].tools.includes('TerminalRead') && !seen[0].tools.includes('TerminalRun'))
    assert.ok(seen[1].tools.includes('TerminalRun') && seen[1].tools.includes('TerminalTabs'), seen[1].tools.join(','))
    const ends = evs.filter((e) => e.type === 'tool_end')
    assert.equal(ends[0].status, 'success')
    assert.equal(ends[1].status, 'success', JSON.stringify(ends[1]))
    assert.equal(ends[1].display.status, 'done')
    assert.equal(ends[1].display.cwd, projectDir)
    assert.equal(asked.length, 1, 'seule la commande qui agit est demandée')
    assert.equal(asked[0].tool, 'TerminalRun')
    assert.equal(asked[0].preview.type, 'command')
    assert.ok(asked[0].suggestions.some((s) => s.rule === 'TerminalRun(npm install:*)'), JSON.stringify(asked[0].suggestions))
    assert.equal(ends[2].status, 'denied')
    const tab = M.get(ends[1].display.tabId)
    assert.equal(tab.by, 'model')
    assert.equal(tab.sessionId, 'engine-terminal')
  })

  // Deux shells tués au même instant faisaient planter Node (liste sans verrou de node-pty 1.1).
  test('plusieurs onglets fermés d’un coup : un seul shell tué à la fois', { skip: !isWin && 'propre à Windows' }, async () => {
    const tabs = [1, 2, 3, 4].map(() => M.create({ cwd: projectDir, settings: SETTINGS, shell: hasShell('cmd') ? 'cmd' : MAIN }))
    await Promise.all(tabs.map((t) => t.waitReady()))
    const agents = tabs.map((t) => t.pty._agent)
    let most = 0
    const watch = setInterval(() => { most = Math.max(most, agents.filter((a) => a.exitCode !== undefined).length - tabs.filter((t) => t.status === 'exited').length) }, 1)
    await M.shutdown()
    clearInterval(watch)
    assert.ok(agents.every((a) => a.exitCode !== undefined), 'tous les shells sont arrêtés')
    assert.ok(most <= 1, `${most} shells tués ensemble`)
    // Une fermeture en échec ne bloque pas les suivantes.
    const order = []
    await Promise.allSettled([
      T.inTurn(async () => { order.push('a'); await sleep(20); order.push('b'); throw new Error('échec') }),
      T.inTurn(async () => { order.push('c') }),
    ])
    assert.deepEqual(order, ['a', 'b', 'c'])
  })

  test('aucun shell ni pseudo-console restant après la fermeture des onglets', async () => {
    await M.shutdown()
    await sleep(1500)
    assert.deepEqual(openConsoles(), [])
  })
})
