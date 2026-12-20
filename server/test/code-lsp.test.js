'use strict'

// Tests de l'outil LSP de Hector Code (intelligence de code par serveurs de langage) et des
// diagnostics après une modification. Un faux serveur (fixtures/fake-lsp.js) joue le
// serveur de langage : toutes les opérations, plantages, délais, indexation, arbre de
// processus, lanceurs .cmd de Windows. Un vrai serveur (rust-analyzer) est essayé s'il est
// installé. Données et projets dans des dossiers temporaires (jamais ~/.hectorllm).

const { test, before, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const { spawnSync } = require('node:child_process')

// Base jetable AVANT tout require touchant la base (route GET /servers).
const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-lsp-'))
process.env.HECTOR_DATA_DIR = dataDir
const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-lsp-work-'))
const project = path.join(workDir, 'mon projet é')

const lsp = require('../utils/code/lsp')
const proto = require('../utils/code/lsp/protocol')
const servers = require('../utils/code/lsp/servers')
const { LSP } = require('../utils/code/tools/lsp')
const registry = require('../utils/code/tools')
const { checkAfterWrite } = require('../utils/code/diagnostics')

const FAKE = path.join(__dirname, 'fixtures', 'fake-lsp.js')
const isWin = process.platform === 'win32'
const SPECIAL_ARGS = ['--label=a b&c', 'say "hi" & bye', 'x|y<z>', 'caret^here', 'C:\\dir with space\\', 'é😀']

const MAIN = [
  '// demo',
  'function helper(a, b)',
  '  return a',
  'function main()',
  '  const s = "😀é"; helper(1, 2)',
  '  helper(3, 4)',
  '  other()',
  'function other()',
  '  return 1',
  'class Shape',
  '  method area()',
  '  method perimeter()',
  'impl Shape',
  '',
].join('\n')
const LIB = 'function util()\n  helper(5, 6)\nconst LIMIT = 10\n'

const file = (name) => path.join(project, name)
let dbLoaded = false

function register(name, ext, modes = [], extra = []) {
  return lsp.registerServer({ name, command: process.execPath, args: [FAKE, `--mode=${modes.join(',')}`, ...extra], extensions: [ext] })
}

/** Options du gestionnaire : valeurs par défaut, sans la courte attente « juste après le démarrage ». */
function options(patch = {}) {
  lsp.setOptions()
  return lsp.setOptions({ startupGraceMs: 0, ...patch })
}

function makeCtx(extra = {}) {
  const progress = []
  return {
    root: project, cwd: project, dirs: [project], settings: { code: {} }, sessionId: 'lsp-test',
    signal: new AbortController().signal, progress: (p) => progress.push(p), progressLog: progress, ...extra,
  }
}

/** Appel comme le moteur : outil du registre (buildToolset), normalisation, validation, exécution. */
async function call(raw, ctx = makeCtx()) {
  const tool = registry.resolveTool(registry.buildToolset({ settings: ctx.settings, root: ctx.root }), 'LSP')
  assert.ok(tool, 'LSP présent dans le registre')
  const args = registry.normalizeArgs(tool, raw)
  registry.validateInput(tool, args)
  return tool.execute(args, ctx)
}

async function callError(raw, ctx) {
  try {
    await call(raw, ctx)
  } catch (err) {
    return err.message
  }
  assert.fail('an error was expected')
}

function alive(pid) {
  if (!pid) return false
  try {
    process.kill(pid, 0)
    return true
  } catch (err) {
    return err.code === 'EPERM'
  }
}

async function waitFor(pred, ms = 5000) {
  const end = Date.now() + ms
  while (Date.now() < end) {
    if (await pred()) return true
    await new Promise((r) => setTimeout(r, 50))
  }
  return false
}

/** Descendants d'un processus (Windows : CIM ; ailleurs : ps). */
function descendants(pid) {
  const r = isWin
    ? spawnSync('powershell', ['-NoProfile', '-NonInteractive', '-Command', 'Get-CimInstance Win32_Process | ForEach-Object { "$($_.ProcessId) $($_.ParentProcessId)" }'], { encoding: 'utf8', timeout: 30000, windowsHide: true })
    : spawnSync('ps', ['-A', '-o', 'pid=,ppid='], { encoding: 'utf8', timeout: 30000 })
  const pairs = String(r.stdout || '').split(/\r?\n/).map((l) => l.trim().split(/\s+/).map(Number)).filter((p) => p.length === 2 && p.every(Number.isInteger))
  const out = []
  const walk = (p) => {
    for (const [child, parent] of pairs) {
      if (parent === p && child !== p && !out.includes(child)) {
        out.push(child)
        walk(child)
      }
    }
  }
  walk(pid)
  return out
}

const fakeState = (name, root = project) => lsp.getInstance(name, root).client.request('fake/state', undefined, { timeoutMs: 5000 })

before(() => {
  fs.mkdirSync(project, { recursive: true })
  fs.writeFileSync(file('main.fk'), MAIN)
  fs.writeFileSync(file('lib.fk'), LIB)
  fs.writeFileSync(file('notes.txt'), 'plain text\n')
  // Paquet npm local + lanceurs de node_modules/.bin (détection dans le projet).
  const pkg = path.join(project, 'node_modules', 'fake-lsp-pkg')
  const bin = path.join(project, 'node_modules', '.bin')
  fs.mkdirSync(pkg, { recursive: true })
  fs.mkdirSync(bin, { recursive: true })
  fs.writeFileSync(path.join(pkg, 'server.js'), `require(${JSON.stringify(FAKE)})\n`)
  fs.writeFileSync(path.join(bin, 'fake-shim.cmd'), [
    '@ECHO off', 'GOTO start', ':find_dp0', 'SET dp0=%~dp0', 'EXIT /b', ':start', 'SETLOCAL', 'CALL :find_dp0', '',
    'IF EXIST "%dp0%\\node.exe" (', '  SET "_prog=%dp0%\\node.exe"', ') ELSE (', '  SET "_prog=node"', '  SET PATHEXT=%PATHEXT:;.JS;=;%', ')', '',
    'endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\\..\\fake-lsp-pkg\\server.js" %*', '',
  ].join('\r\n'))
  fs.writeFileSync(path.join(bin, 'fake-shim'), `#!/bin/sh\nexec "${process.execPath}" "$(dirname "$0")/../fake-lsp-pkg/server.js" "$@"\n`, { mode: 0o755 })
  register('fake-lsp', '.fk')
  options()
})

after(async () => {
  await lsp.stopAll()
  lsp.resetRegisteredServers()
  lsp.setSearchPath(null)
  lsp.setOptions()
  if (dbLoaded) require('../utils/database').getDb().close()
  for (const dir of [dataDir, workDir]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    assert.ok(path.basename(resolved).startsWith('hector-code-lsp-'))
    fs.rmSync(resolved, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 })
  }
})

// ---------------------------------------------------------------------------------------
// Protocole

test('protocole : URI file:// ↔ chemins Windows (lecteur, %3A, UNC, accents) et POSIX', () => {
  const win = { win: true }
  assert.equal(proto.pathToUri('C:\\Users\\x\\mon projet é\\a.ts', win), 'file:///c%3A/Users/x/mon%20projet%20%C3%A9/a.ts')
  assert.equal(proto.pathToUri('c:\\a#b\\(x).ts', win), 'file:///c%3A/a%23b/%28x%29.ts')
  assert.equal(proto.pathToUri('\\\\Serveur\\partage\\x.ts', win), 'file://serveur/partage/x.ts')
  for (const uri of ['file:///c%3A/Users/x/a%20b.ts', 'file:///C:/Users/x/a%20b.ts', 'file:///c:/Users/x/a b.ts', 'file:/C:/Users/x/a%20b.ts', 'file:///C%3a/Users/x/a%20b.ts']) {
    assert.equal(proto.uriToPath(uri, win), 'C:\\Users\\x\\a b.ts', uri)
  }
  assert.equal(proto.uriToPath('file:///c%3A/mon%20projet%20%C3%A9/a.ts', win), 'C:\\mon projet é\\a.ts')
  assert.equal(proto.uriToPath('file://serveur/partage/x.ts', win), '\\\\serveur\\partage\\x.ts')
  assert.equal(proto.uriToPath('file:///c%3A/', win), 'C:\\')
  assert.equal(proto.uriToPath('untitled:Untitled-1', win), null)
  assert.equal(proto.uriToPath('jdt://contents/x.class', win), null)
  // Aller-retour.
  for (const p of ['C:\\Users\\camille\\a b\\é😀.rs', 'D:\\x\\100%.ts', 'C:\\x\\a+b;c,d.py']) assert.equal(proto.uriToPath(proto.pathToUri(p, win), win), p)
  // POSIX.
  const posix = { win: false }
  assert.equal(proto.pathToUri('/home/u/mon projet/a.ts', posix), 'file:///home/u/mon%20projet/a.ts')
  assert.equal(proto.uriToPath('file:///home/u/mon%20projet/a.ts', posix), '/home/u/mon projet/a.ts')
  assert.equal(proto.pathKey('C:\\Users\\X\\A.ts', win), proto.pathKey('c:\\users\\x\\a.TS', win))
})

test('protocole : colonnes UTF-16 et UTF-8 ↔ caractères, identifiants, Markdown des survols', () => {
  const line = 'a😀b é c'
  // Colonne 3 (« b ») : 1 unité pour « a », 2 pour l'emoji.
  assert.equal(proto.toServerCharacter(line, 3), 3)
  assert.equal(proto.fromServerCharacter(line, 3), 3)
  assert.equal(proto.toServerCharacter(line, 3, 'utf-8'), 5)
  assert.equal(proto.fromServerCharacter(line, 5, 'utf-8'), 3)
  assert.equal(proto.toServerCharacter(line, 3, 'utf-32'), 2)
  assert.equal(proto.toServerCharacter(line, 99), line.length) // au-delà de la fin : fin de ligne
  assert.equal(proto.fromServerCharacter(line, 2), 3) // milieu d'une paire de substitution : caractère suivant
  const s = '  const s = "😀é"; helper(1, 2)'
  const i = s.indexOf('helper')
  assert.equal(proto.indexToColumn(s, i), 19)
  assert.equal(proto.columnToIndex(s, 19), i)
  assert.deepEqual(proto.wordAt(s, i + 2), { start: i, end: i + 6, text: 'helper' })
  assert.equal(proto.snapToWord(s, i + 6), i) // juste après le mot (curseur d'éditeur)
  assert.equal(proto.snapToWord('   foo()', 0), 3) // espaces de tête → identifiant à droite
  assert.equal(proto.snapToWord('x = (   ', 7), 0) // rien à droite → identifiant à gauche
  assert.deepEqual(proto.findWord('helper(helpers, helper)', 'helper'), [0, 16])
  assert.deepEqual(proto.findWord('café_x café', 'café'), [7])
  const text = proto.hoverText({ kind: 'markdown', value: '```ts\nfunction f(a: number): string\n```\n---\n**Docs** for [f](https://x.y/f(1)) <br> a\\_b &amp; c\n\n\n\nend' })
  assert.equal(text, 'function f(a: number): string\n\nDocs for f a_b & c\n\nend')
  assert.equal(proto.hoverText([{ language: 'rust', value: 'fn x()' }, 'plain *text*']), 'fn x()\n\nplain *text*')
  assert.equal(proto.hoverText({ kind: 'plaintext', value: 'a <b>' }), 'a <b>')
  assert.equal(proto.languageIdFor('x.tsx'), 'typescriptreact')
  assert.equal(proto.languageIdFor('x.vue', 'vue-custom'), 'vue-custom')
  assert.equal(proto.symbolKindName(12), 'function')
})

// ---------------------------------------------------------------------------------------
// Registre, arguments

test('outil : présent dans le registre (différé), absent si code.lsp est false ou sans serveur installé', () => {
  const on = registry.buildToolset({ settings: { code: { toolSearch: 'always' } }, root: project })
  assert.ok(on.byName.LSP, 'LSP activé')
  assert.ok(on.deferred.includes('LSP'), 'LSP est différé (ToolSearch)')
  assert.equal(on.byName.LSP.kind, 'read')
  assert.equal(on.byName.LSP.readOnly, true)
  assert.match(on.byName.LSP.searchHint, /definition/)
  assert.deepEqual(LSP.target({ operation: 'hover', filePath: 'main.fk', line: 1, character: 1 }, makeCtx()), { paths: [file('main.fk')] })
  const off = registry.buildToolset({ settings: { code: { lsp: false } }, root: project })
  assert.equal(off.byName.LSP, undefined)
  // Aucun serveur détectable : outil absent.
  const empty = fs.mkdtempSync(path.join(workDir, 'empty-'))
  lsp.resetRegisteredServers()
  lsp.setSearchPath([empty])
  try {
    assert.equal(registry.buildToolset({ settings: { code: {} }, root: empty }).byName.LSP, undefined)
    // Un serveur de l'utilisateur suffit à l'activer.
    const withUser = registry.buildToolset({ settings: { code: { lspServers: [{ name: 'u', command: process.execPath, args: [FAKE], extensions: ['.u'] }] } }, root: empty })
    assert.ok(withUser.byName.LSP)
  } finally {
    lsp.setSearchPath(null)
    register('fake-lsp', '.fk')
  }
})

test('outil : arguments approximatifs des petits modèles (alias, opérations, position « 12:5 »)', () => {
  const n = (raw) => registry.normalizeArgs(LSP, raw)
  assert.deepEqual(n({ op: 'definition', file_path: 'main.fk', line: '6', column: 3 }), { operation: 'goToDefinition', filePath: 'main.fk', line: 6, character: 3 })
  assert.deepEqual(n({ operation: 'find_references', path: 'main.fk:6:3' }), { operation: 'findReferences', filePath: 'main.fk', line: 6, character: 3 })
  assert.deepEqual(n({ operation: 'callers', filePath: 'C:\\x\\main.fk', position: { line: 2, character: 10 } }), { operation: 'incomingCalls', filePath: 'C:\\x\\main.fk', line: 2, character: 10 })
  assert.deepEqual(n({ operation: 'textDocument/hover', filePath: 'a.fk', line: '4:7' }), { operation: 'hover', filePath: 'a.fk', line: 4, character: 7 })
  assert.deepEqual(n({ operation: 'workspace_symbols', filePath: 'a.fk', symbol: '`helper()`' }), { operation: 'workspaceSymbol', filePath: 'a.fk', query: 'helper' })
  assert.deepEqual(n({ operation: 'outline', filePath: 'a.fk', line: 0, character: -4, query: '' }), { operation: 'documentSymbol', filePath: 'a.fk', line: 1, character: 1 })
  for (const raw of [{ op: 'definition', file_path: 'main.fk', line: '6', column: 3 }, { operation: 'outline', filePath: 'a.fk' }]) registry.validateInput(LSP, n(raw))
  assert.throws(() => registry.validateInput(LSP, n({ operation: 'rename', filePath: 'a.fk' })), /must be one of/)
})

// ---------------------------------------------------------------------------------------
// Opérations

test('goToDefinition, findReferences, hover : positions UTF-16, chemins avec espace et accent', async () => {
  options()
  const def = await call({ operation: 'goToDefinition', filePath: 'main.fk', line: 6, character: 3 })
  assert.match(def.output, /^Definition of `helper`:\nmain\.fk:2:10: function helper\(a, b\)/)
  assert.match(def.output, /Read .*main\.fk with offset 1/)
  assert.deepEqual(def.display, {
    operation: 'goToDefinition', filePath: file('main.fk'), line: 6, character: 3, server: 'fake-lsp', count: 1,
    locations: [{ path: file('main.fk'), line: 2, character: 10, preview: 'function helper(a, b)' }],
  })

  const refs = await call({ operation: 'findReferences', filePath: file('main.fk'), line: 5, character: 21 })
  assert.equal(refs.display.count, 4)
  assert.equal(refs.display.character, 19, 'colonne en caractères (l’emoji compte pour un)')
  assert.match(refs.output, /^Found 4 references to `helper` in 2 files:/)
  assert.match(refs.output, /lib\.fk:2:3: helper\(5, 6\)\n\nmain\.fk:2:10: function helper\(a, b\)\nmain\.fk:5:19: const s = "😀é"; helper\(1, 2\)\nmain\.fk:6:3: helper\(3, 4\)/)
  assert.deepEqual(refs.display.locations.map((l) => [path.basename(l.path), l.line, l.character]), [['lib.fk', 2, 3], ['main.fk', 2, 10], ['main.fk', 5, 19], ['main.fk', 6, 3]])

  const hover = await call({ operation: 'hover', filePath: 'main.fk', line: 6, character: 5 })
  assert.equal(hover.display.hover, 'function helper(a, b)\n\nDefined in main.fk at line 2. See the docs. Escaped_name & café 😀')
  assert.match(hover.output, /^Hover for `helper` at main\.fk:6:3:\n\nfunction helper\(a, b\)/)
  assert.doesNotMatch(hover.output, /```|<br>|https:/)
})

test('documentSymbol, workspaceSymbol, goToImplementation', async () => {
  options()
  const syms = await call({ operation: 'documentSymbol', filePath: 'main.fk' })
  assert.match(syms.output, /^Symbols in main\.fk \(6\):\n2:10 function helper — \(…\)\n4:10 function main — \(…\)\n8:10 function other — \(…\)\n10:7 class Shape\n {2}11:10 method area\n {2}12:10 method perimeter/)
  assert.deepEqual(syms.display.symbols.find((s) => s.name === 'area'), { name: 'area', kind: 'method', path: file('main.fk'), line: 11, container: 'Shape' })
  assert.equal(syms.display.count, 6)

  const ws = await call({ operation: 'workspaceSymbol', filePath: 'main.fk', query: 'LIM' })
  assert.match(ws.output, /^Found 1 symbol matching "LIM":\nlib\.fk:3:7: constant LIMIT/)
  assert.deepEqual(ws.display.symbols, [{ name: 'LIMIT', kind: 'constant', path: file('lib.fk'), line: 3 }])
  // Sans query : le nom sous la position.
  const ws2 = await call({ operation: 'workspaceSymbol', filePath: 'main.fk', line: 7, character: 4 })
  assert.match(ws2.output, /^Found 1 symbol matching "other":/)
  const none = await call({ operation: 'workspaceSymbol', filePath: 'main.fk', query: 'zzz' })
  assert.match(none.output, /No symbol matching "zzz".*Grep/)

  const impl = await call({ operation: 'goToImplementation', filePath: 'main.fk', line: 10, character: 8 })
  assert.match(impl.output, /^Found 1 implementation of `Shape`:\nmain\.fk:13:6: impl Shape/)
  assert.deepEqual(impl.display.locations, [{ path: file('main.fk'), line: 13, character: 6, preview: 'impl Shape' }])
})

test('hiérarchie d’appels : prepareCallHierarchy, incomingCalls, outgoingCalls', async () => {
  options()
  const item = await call({ operation: 'prepareCallHierarchy', filePath: 'main.fk', line: 2, character: 12 })
  assert.match(item.output, /^Call hierarchy item at main\.fk:2:10:\nmain\.fk:2:10: function helper — fake function\n\(Use incomingCalls/)
  const incoming = await call({ operation: 'incomingCalls', filePath: 'main.fk', line: 2, character: 10 })
  assert.match(incoming.output, /^Found 2 callers of function helper \(main\.fk:2:10\):\nlib\.fk:2:3: in function util: helper\(5, 6\)\n\nmain\.fk:5:19: in function main: const s = "😀é"; helper\(1, 2\) \(\+1 more call at line 6\)/)
  assert.deepEqual(incoming.display.calls, [
    { name: 'util', kind: 'function', path: file('lib.fk'), line: 2, direction: 'incoming' },
    { name: 'main', kind: 'function', path: file('main.fk'), line: 5, direction: 'incoming' },
  ])
  const outgoing = await call({ operation: 'outgoingCalls', filePath: 'main.fk', line: 4, character: 10 })
  assert.match(outgoing.output, /^Found 2 functions called by function main \(main\.fk:4:10\):\nmain\.fk:2:10: function helper — called at lines 5, 6\nmain\.fk:8:10: function other — called at line 7/)
  assert.deepEqual(outgoing.display.calls.map((c) => [c.name, c.line, c.direction]), [['helper', 2, 'outgoing'], ['other', 8, 'outgoing']])
  const noItem = await call({ operation: 'incomingCalls', filePath: 'main.fk', line: 10, character: 7 })
  assert.match(noItem.output, /^No function or method found at `Shape` at main\.fk:10:7/)
  // Serveur sans hiérarchie d'appels : erreur qui propose une autre voie.
  register('fake-nocalls', '.fkn', ['no-callhierarchy'])
  fs.writeFileSync(file('x.fkn'), MAIN)
  const msg = await callError({ operation: 'outgoingCalls', filePath: 'x.fkn', line: 4, character: 10 })
  assert.match(msg, /fake-nocalls does not support call hierarchy \(outgoing calls\)\. Use findReferences/)
})

test('position imprécise : recalage sur l’identifiant, query, ligne hors du fichier, arguments manquants', async () => {
  options()
  // Sur la parenthèse juste après le nom : même symbole, pas de note.
  const paren = await call({ operation: 'goToDefinition', filePath: 'main.fk', line: 6, character: 9 })
  assert.equal(paren.display.character, 3)
  assert.doesNotMatch(paren.output, /Note:/)
  // Dans l'indentation : identifiant le plus proche à droite, avec une note.
  const indent = await call({ operation: 'goToDefinition', filePath: 'main.fk', line: 6, character: 1 })
  assert.equal(indent.display.locations[0].line, 2)
  assert.match(indent.output, /Note: no symbol at 6:1; the position was moved to `helper` at 6:3\./)
  // query corrige une colonne (et une ligne) fausses.
  const q = await call({ operation: 'findReferences', filePath: 'main.fk', line: 6, character: 1, query: 'other' })
  assert.equal(q.display.line, 7)
  assert.match(q.output, /^Found 2 references to `other`/)
  assert.match(q.output, /Note: the position was moved from 6:1 to `other` at 7:3, as given by query\./)
  const missing = await call({ operation: 'hover', filePath: 'main.fk', line: 2, character: 10, query: 'nothere' })
  assert.match(missing.output, /"nothere" was not found near line 2/)
  // Ligne au-delà de la fin, position absente, fichier absent, dossier.
  assert.match(await callError({ operation: 'hover', filePath: 'main.fk', line: 99, character: 1 }), /Line 99 is past the end of .*main\.fk \(14 lines\)/)
  assert.match(await callError({ operation: 'goToDefinition', filePath: 'main.fk' }), /goToDefinition needs line and character.*documentSymbol/)
  assert.match(await callError({ operation: 'hover', filePath: 'absent.fk', line: 1, character: 1 }), /File does not exist: .*absent\.fk.*Find it with the shell/)
  assert.match(await callError({ operation: 'documentSymbol', filePath: '.' }), /is a directory/)
  assert.match(await callError({ operation: 'workspaceSymbol', filePath: 'main.fk' }), /workspaceSymbol needs query/)
})

test('résultats plafonnés avec le total', async () => {
  options()
  const many = ['function target()', '  return 1', ...Array.from({ length: 120 }, (_, i) => `function caller${i}()\n  target()`)].join('\n')
  fs.writeFileSync(file('many.fk'), many)
  try {
    const r = await call({ operation: 'findReferences', filePath: 'many.fk', line: 1, character: 10 })
    assert.equal(r.display.count, 121)
    assert.equal(r.display.locations.length, 50)
    assert.match(r.output, /^Found 121 references to `target`:/)
    assert.match(r.output, /\(Showing the first 50 of 121\./)
    const syms = await call({ operation: 'documentSymbol', filePath: 'many.fk' })
    assert.equal(syms.display.count, 121)
    assert.equal(syms.display.symbols.length, 121)
  } finally {
    fs.rmSync(file('many.fk'))
  }
})

test('aucun serveur pour l’extension, serveur non installé : erreurs actionnables', async () => {
  options()
  assert.match(await callError({ operation: 'documentSymbol', filePath: 'notes.txt' }), /No language server handles \.txt files\. Installed language servers handle: .*\.fk.*Use Grep and Read/)
  lsp.registerServer({ name: 'absent-ls', command: 'definitely-not-installed-lsp-xyz', args: ['--stdio'], extensions: ['.zzq'], install: 'npm i -D absent-ls', installNote: 'in the project' })
  fs.writeFileSync(file('a.zzq'), 'x\n')
  const msg = await callError({ operation: 'documentSymbol', filePath: 'a.zzq' })
  assert.match(msg, /No language server is installed for \.zzq files\. To enable LSP for them, install one of these \(preferably in the project\)/)
  assert.match(msg, /- absent-ls: `npm i -D absent-ls` \(in the project\)/)
  assert.match(msg, /Meanwhile, use Grep/)
  // Serveur intégré : la commande d'installation dans le projet.
  const ts = servers.serversForFile('a.ts', {})
  assert.deepEqual(ts.slice(0, 2).map((s) => s.name), ['typescript-language-server', 'vtsls'])
  assert.match(servers.installHint(ts[0]), /npm i -D typescript-language-server typescript/)
  // Serveur de l'utilisateur prioritaire pour ses extensions.
  const user = servers.serversForFile('a.ts', { code: { lspServers: [{ name: 'mon-ts', command: 'x', extensions: ['.ts'] }] } })
  assert.equal(user[0].name, 'mon-ts')
  assert.equal(user[0].source, 'user')
})

test('serveur bloqué : délai de requête borné, puis l’outil reste utilisable', async () => {
  options({ requestTimeoutMs: 300 })
  register('fake-hang', '.fkh', ['hang-definition'])
  fs.writeFileSync(file('h.fkh'), MAIN)
  const started = Date.now()
  const msg = await callError({ operation: 'goToDefinition', filePath: 'h.fkh', line: 6, character: 3 })
  assert.ok(Date.now() - started < 5000)
  assert.match(msg, /did not answer textDocument\/definition within 0\.3 s\. It may still be loading the project: retry in a few seconds, or use Grep instead\./)
  const ok = await call({ operation: 'documentSymbol', filePath: 'h.fkh' })
  assert.equal(ok.display.count, 6)
  // Annulation par le signal du tour.
  options({ requestTimeoutMs: 20000 })
  const ac = new AbortController()
  setTimeout(() => ac.abort(), 150)
  await assert.rejects(call({ operation: 'goToDefinition', filePath: 'h.fkh', line: 6, character: 3 }, makeCtx({ signal: ac.signal })), { name: 'AbortError' })
})

test('démarrage impossible : message clair avec la sortie d’erreur, pas de redémarrage en boucle', async () => {
  options()
  register('fake-nostart', '.fkx', ['crash-start'])
  fs.writeFileSync(file('s.fkx'), MAIN)
  for (let i = 0; i < 3; i++) {
    const msg = await callError({ operation: 'documentSymbol', filePath: 's.fkx' })
    assert.match(msg, /The language server fake-nostart could not start: it exited during startup \(exit code 2\)\.\nIts last output:\nfake-lsp: missing runtime \(simulated startup failure\)/)
    assert.match(msg, /Meanwhile, use Grep and Read\./)
  }
  const loop = await callError({ operation: 'documentSymbol', filePath: 's.fkx' })
  assert.match(loop, /fake-nostart crashed 3 times in the last 5 minutes; it will not be restarted for about \d+ more minute/)
  // Exécutable détecté mais impossible à lancer (fichier qui n'est pas un programme) : message clair.
  const bad = path.join(workDir, `bad-server${isWin ? '.exe' : ''}`)
  fs.writeFileSync(bad, 'not a program\n', { mode: 0o755 })
  lsp.registerServer({ name: 'fake-bad', command: bad, args: [], extensions: ['.fkb'], install: 'npm i -D fake-bad' })
  fs.writeFileSync(file('b.fkb'), MAIN)
  const badMsg = await callError({ operation: 'documentSymbol', filePath: 'b.fkb' })
  assert.match(badMsg, /The language server fake-bad could not start: (?:spawn|it could not be launched|it exited during startup)/)
  assert.match(badMsg, /Check its installation \(fake-bad: `npm i -D fake-bad`\)/)
})

test('plantage : message clair, redémarrage à l’appel suivant', async () => {
  options()
  register('fake-crash', '.fkc', ['crash-hover'])
  fs.writeFileSync(file('c.fkc'), MAIN)
  const first = await call({ operation: 'documentSymbol', filePath: 'c.fkc' })
  assert.equal(first.display.count, 6)
  const pid1 = lsp.getInstance('fake-crash').client.pid
  const msg = await callError({ operation: 'hover', filePath: 'c.fkc', line: 6, character: 3 })
  assert.match(msg, /The language server fake-crash crashed \(exit code 7\) while handling textDocument\/hover\.\nIts last output:\nfake-lsp: simulated crash in hover\nIt will be restarted on the next LSP call\./)
  assert.equal(lsp.getInstance('fake-crash'), null)
  const again = await call({ operation: 'documentSymbol', filePath: 'c.fkc' })
  assert.equal(again.display.count, 6)
  const pid2 = lsp.getInstance('fake-crash').client.pid
  assert.notEqual(pid1, pid2)
  assert.equal(alive(pid1), false)
})

test('arrêt après inactivité : shutdown puis exit, processus terminé', async () => {
  options({ idleMs: 300 })
  register('fake-idle', '.fki', [])
  fs.writeFileSync(file('i.fki'), MAIN)
  await call({ operation: 'documentSymbol', filePath: 'i.fki' })
  const inst = lsp.getInstance('fake-idle')
  const pid = inst.client.pid
  assert.ok(alive(pid))
  assert.ok(await waitFor(() => !lsp.getInstance('fake-idle'), 5000), 'instance retirée après inactivité')
  assert.ok(await waitFor(() => !alive(pid) && inst.client.exitInfo, 5000), 'processus arrêté')
  // Arrêt propre : le faux serveur sort avec 0 seulement après shutdown puis exit.
  assert.equal(inst.client.exitInfo.code, 0)
  assert.equal(inst.client.exitInfo.expected, true)
  // L'appel suivant le redémarre.
  const r = await call({ operation: 'documentSymbol', filePath: 'i.fki' })
  assert.equal(r.display.count, 6)
})

test('arrêt de l’arbre de processus : serveur qui ignore exit, enfant compris', async () => {
  options({ shutdownTimeoutMs: 300 })
  register('fake-tree', '.fkt', ['child', 'ignore-exit'])
  fs.writeFileSync(file('t.fkt'), MAIN)
  await call({ operation: 'documentSymbol', filePath: 't.fkt' })
  const st = await fakeState('fake-tree')
  assert.ok(st.childPid && alive(st.childPid), 'enfant lancé')
  await lsp.stopAll()
  assert.ok(await waitFor(() => !alive(st.pid) && !alive(st.childPid), 5000), 'serveur et enfant arrêtés')
})

test('flux robuste : journal sur stdout, messages coupés au milieu des caractères multi-octets', async () => {
  options()
  register('fake-noisy', '.fkz', ['stdout-noise', 'split'])
  fs.writeFileSync(file('z.fkz'), MAIN)
  const hover = await call({ operation: 'hover', filePath: 'z.fkz', line: 6, character: 3 })
  assert.equal(hover.display.hover, 'function helper(a, b)\n\nDefined in z.fkz at line 2. See the docs. Escaped_name & café 😀')
  const refs = await call({ operation: 'findReferences', filePath: 'z.fkz', line: 6, character: 3 })
  assert.equal(refs.display.count, 3)
})

test('initialize et documents : racine, capacités, configuration, didOpen/didChange versionnés', async () => {
  options()
  await call({ operation: 'documentSymbol', filePath: 'main.fk' })
  await call({ operation: 'documentSymbol', filePath: 'lib.fk' })
  let st = await fakeState('fake-lsp')
  assert.equal(st.init.rootUri, proto.pathToUri(project))
  assert.deepEqual(st.init.workspaceFolders, [{ uri: proto.pathToUri(project), name: 'mon projet é' }])
  assert.equal(st.init.processId, process.pid)
  assert.deepEqual(st.init.capabilities.general.positionEncodings, ['utf-16'])
  assert.equal(st.init.capabilities.textDocument.documentSymbol.hierarchicalDocumentSymbolSupport, true)
  assert.deepEqual(st.config, [null, null], 'workspace/configuration a reçu une réponse')
  const version = (name) => st.docs.find((d) => proto.uriToPath(d.uri).toLowerCase() === file(name).toLowerCase())
  assert.equal(version('main.fk').version, 1)
  const libVersion = version('lib.fk').version
  // Fichiers modifiés hors de l'outil (Bash, éditeur) : relus avant l'opération suivante.
  fs.writeFileSync(file('lib.fk'), `${LIB}function extra()\n  helper(7, 8)\n`)
  fs.writeFileSync(file('main.fk'), `${MAIN}// fin\n`)
  const refs = await call({ operation: 'findReferences', filePath: 'main.fk', line: 6, character: 3 })
  assert.equal(refs.display.count, 5, 'référence ajoutée dans lib.fk (document ouvert resynchronisé)')
  st = await fakeState('fake-lsp')
  assert.equal(version('main.fk').version, 2)
  assert.equal(version('lib.fk').version, libVersion + 1)
  assert.equal(version('main.fk').length, `${MAIN}// fin\n`.length)
  fs.writeFileSync(file('main.fk'), MAIN)
  fs.writeFileSync(file('lib.fk'), LIB)
})

test('résultat vide pendant l’indexation : attente de la fin, puis nouvelle requête', async () => {
  // Attente « juste après le démarrage » active : le serveur annonce son travail après sa première réponse.
  options({ startupGraceMs: 60000 })
  register('fake-index', '.fkw', ['indexing'], ['--index-ms=800'])
  fs.writeFileSync(file('w.fkw'), MAIN)
  const ctx = makeCtx()
  const r = await call({ operation: 'findReferences', filePath: 'w.fkw', line: 6, character: 3 }, ctx)
  assert.equal(r.display.count, 3)
  assert.doesNotMatch(r.output, /still loading/)
  assert.ok(ctx.progressLog.some((p) => /Waiting for fake-index to finish loading the project/.test(p.output)))
})

// ---------------------------------------------------------------------------------------
// Diagnostics après une modification (diagnostics.js)

test('diagnostics après modification : erreurs du serveur déjà démarré, préexistantes, avertissements ignorés', async () => {
  options()
  const f = file('d.fk')
  fs.writeFileSync(f, MAIN)
  await call({ operation: 'documentSymbol', filePath: 'd.fk' }) // serveur démarré, document ouvert
  // Erreur introduite (après un emoji : colonne en caractères).
  let text = MAIN.replace('  other()', '  other() 😀 ERROR boom')
  fs.writeFileSync(f, text)
  let r = await checkAfterWrite({ path: f, text, before: MAIN })
  assert.ok(r, 'diagnostic attendu')
  assert.match(r.output, /^\n\nThe language server \(fake-lsp\) reports 1 error in .*d\.fk — fix it before continuing:\n7:13: Fake error: boom second line of details \(fake E1\)\n {5}7\t {2}other\(\) 😀 ERROR boom\n {6}\t {12}\^$/)
  assert.deepEqual(r.diagnostics, [{ source: 'fake', line: 7, column: 13, message: 'Fake error: boom second line of details', lineText: '  other() 😀 ERROR boom', preexisting: false, server: 'fake-lsp', code: 'E1' }])
  // Même erreur + une nouvelle : la première est signalée comme préexistante.
  const before2 = text
  text = text.replace('function other()', 'function other() ERROR again')
  fs.writeFileSync(f, text)
  r = await checkAfterWrite({ path: f, text, before: before2 })
  assert.match(r.output, /reports 1 error in .*d\.fk — fix it before continuing:\n8:18: Fake error: again/)
  assert.match(r.output, /\(1 error in this file was already there before this edit\.\)/)
  assert.deepEqual(r.diagnostics.map((d) => [d.line, d.preexisting]), [[8, false], [7, true]])
  // Seulement les erreurs déjà là : signalées comme telles.
  const before3 = text
  text = `${text}// commentaire\n`
  fs.writeFileSync(f, text)
  r = await checkAfterWrite({ path: f, text, before: before3 })
  assert.match(r.output, /still reports 2 errors in .*d\.fk that were already there before this edit:/)
  // Avertissements seulement : rien à signaler.
  text = MAIN.replace('  other()', '  other() WARN')
  fs.writeFileSync(f, text)
  assert.equal(await checkAfterWrite({ path: f, text }), null)
  // Contenu inchangé : diagnostics en cache, réponse immédiate.
  const t0 = Date.now()
  assert.equal(await checkAfterWrite({ path: f, text }), null)
  assert.ok(Date.now() - t0 < 1000)
  // Fichier pas encore ouvert dans le serveur déjà démarré pour la racine : ouvert et vérifié.
  const g = file('fresh.fk')
  const gText = 'function f()\n  ERROR first\n'
  fs.writeFileSync(g, gText)
  r = await checkAfterWrite({ path: g, text: gText })
  assert.match(r.output, /2:3: Fake error: first/)
  // Le contrôle syntaxique garde la priorité (aucun serveur de langage pour .json ici).
  const json = file('broken.json')
  const jsonText = '{ "a": }\n'
  fs.writeFileSync(json, jsonText)
  const syntax = await checkAfterWrite({ path: json, text: jsonText })
  assert.match(syntax.output, /Syntax check failed/)
})

test('diagnostics après modification : jamais de démarrage, indexation ignorée, budget respecté', async () => {
  options()
  // Aucun serveur en marche pour cette extension : rien, et aucun serveur démarré.
  register('fake-cold', '.fkq', [])
  const q = file('cold.fkq')
  fs.writeFileSync(q, 'ERROR x\n')
  assert.equal(await checkAfterWrite({ path: q, text: 'ERROR x\n' }), null)
  assert.equal(lsp.getInstance('fake-cold'), null)
  assert.ok(!lsp.runningServers().some((s) => s.name === 'fake-cold'))

  // Serveur en indexation (diagnostics faux pendant le chargement) : rien, dans le budget.
  register('fake-slowindex', '.fky', ['indexing'], ['--index-ms=6000'])
  const y = file('y.fky')
  fs.writeFileSync(y, MAIN)
  await call({ operation: 'documentSymbol', filePath: 'y.fky' })
  assert.ok(await waitFor(() => lsp.runningServers().find((s) => s.name === 'fake-slowindex')?.busy, 10000))
  let t0 = Date.now()
  const text = `${MAIN}ERROR during indexing\n`
  fs.writeFileSync(y, text)
  assert.equal(await checkAfterWrite({ path: y, text }), null)
  assert.ok(Date.now() - t0 < 3000, `budget respecté (${Date.now() - t0} ms)`)

  // Indexation qui finit pendant l'attente : on attend sa fin dans le budget, puis les vraies erreurs.
  register('fake-quickindex', '.fkv', ['indexing'], ['--index-ms=600000'])
  const v = file('v.fkv')
  fs.writeFileSync(v, MAIN)
  await call({ operation: 'documentSymbol', filePath: 'v.fkv' })
  assert.ok(await waitFor(() => lsp.runningServers().find((s) => s.name === 'fake-quickindex')?.busy, 10000))
  const vText = `${MAIN}ERROR real\n`
  fs.writeFileSync(v, vText)
  setTimeout(() => lsp.getInstance('fake-quickindex').client.notify('fake/endIndexing'), 400)
  const r = await checkAfterWrite({ path: v, text: vText })
  assert.ok(r, 'erreur réelle après l’indexation')
  assert.match(r.output, /14:1: Fake error: real/)
  assert.doesNotMatch(r.output, /Unresolved import/)

  // Serveur qui ne publie rien : rien, après au plus ≈ 1,5 s (budget total de 3 s).
  register('fake-silent', '.fku', ['no-diagnostics'])
  const u = file('u.fku')
  fs.writeFileSync(u, MAIN)
  await call({ operation: 'documentSymbol', filePath: 'u.fku' })
  t0 = Date.now()
  assert.equal(await checkAfterWrite({ path: u, text: `${MAIN}ERROR x\n` }), null)
  const elapsed = Date.now() - t0
  assert.ok(elapsed >= 1300 && elapsed < 3000, `attente bornée (${elapsed} ms)`)
  // Budget presque épuisé par le contrôle syntaxique : pas d'attente.
  t0 = Date.now()
  assert.equal(await checkAfterWrite({ path: u, text: `${MAIN}ERROR y\n`, timeoutMs: 50 }), null)
  assert.ok(Date.now() - t0 < 500)
  // Tour annulé : rien.
  const ac = new AbortController()
  ac.abort()
  assert.equal(await checkAfterWrite({ path: u, text: MAIN, signal: ac.signal }), null)
})

test('sortie du processus Node : arbres des serveurs arrêtés', async () => {
  const script = [
    'const lsp = require(process.argv[1])',
    "lsp.registerServer({ name: 'fake-exit', command: process.execPath, args: [process.argv[2], '--mode=child,ignore-exit'], extensions: ['.fke'] })",
    "lsp.run({ operation: 'documentSymbol', file: process.argv[3], roots: [process.argv[4]] })",
    "  .then(() => lsp.getInstance('fake-exit').client.request('fake/state'))",
    '  .then((st) => { process.stdout.write(JSON.stringify({ pid: st.pid, childPid: st.childPid })); process.exit(0) })',
    '  .catch((e) => { process.stdout.write(JSON.stringify({ error: e.message })); process.exit(1) })',
  ].join('\n')
  fs.writeFileSync(file('e.fke'), MAIN)
  const r = spawnSync(process.execPath, ['-e', script, path.join(__dirname, '..', 'utils', 'code', 'lsp'), FAKE, file('e.fke'), project], { encoding: 'utf8', timeout: 30000, windowsHide: true })
  const out = JSON.parse(r.stdout)
  assert.equal(out.error, undefined, out.error)
  assert.ok(out.pid && out.childPid)
  assert.ok(await waitFor(() => !alive(out.pid) && !alive(out.childPid), 5000), 'serveur et enfant arrêtés avec le processus Node')
})

// ---------------------------------------------------------------------------------------
// Lanceurs Windows

test('Windows : .cmd de npm dans node_modules/.bin lancé sans cmd.exe, arguments intacts', { skip: !isWin && 'Windows uniquement' }, async () => {
  options()
  lsp.registerServer({ name: 'fake-shim', command: 'fake-shim', args: SPECIAL_ARGS, extensions: ['.fks'] })
  fs.writeFileSync(file('s.fks'), MAIN)
  const r = await call({ operation: 'documentSymbol', filePath: 's.fks' })
  assert.equal(r.display.count, 6)
  const info = lsp.runningServers().find((s) => s.name === 'fake-shim')
  assert.equal(info.via, 'node-shim')
  const st = await fakeState('fake-shim')
  assert.deepEqual(st.argv, SPECIAL_ARGS)
  assert.match(path.basename(st.execPath).toLowerCase(), /^node(\.exe)?$/)
  assert.equal(st.pid, info.pid, 'pas de cmd.exe intermédiaire')
  const plan = servers.spawnPlan(path.join(project, 'node_modules', '.bin', 'fake-shim.cmd'), ['--stdio'])
  assert.equal(plan.via, 'node-shim')
  assert.equal(plan.args[0], path.join(project, 'node_modules', 'fake-lsp-pkg', 'server.js'))
})

test('Windows : autre .cmd lancé par cmd.exe (citation des arguments), arbre arrêté', { skip: !isWin && 'Windows uniquement' }, async () => {
  options({ shutdownTimeoutMs: 500 })
  const bin = fs.mkdtempSync(path.join(workDir, 'bin dir '))
  const cmd = path.join(bin, 'fake-cmd.cmd')
  fs.writeFileSync(cmd, `@echo off\r\n"${process.execPath}" "${FAKE}" %*\r\n`)
  lsp.registerServer({ name: 'fake-cmd', command: cmd, args: SPECIAL_ARGS, extensions: ['.fkm'] })
  fs.writeFileSync(file('m.fkm'), MAIN)
  const r = await call({ operation: 'hover', filePath: 'm.fkm', line: 6, character: 3 })
  assert.match(r.display.hover, /^function helper\(a, b\)/)
  const info = lsp.runningServers().find((s) => s.name === 'fake-cmd')
  assert.equal(info.via, 'cmd')
  const st = await fakeState('fake-cmd')
  assert.deepEqual(st.argv, SPECIAL_ARGS)
  assert.notEqual(st.pid, info.pid, 'node est un enfant de cmd.exe')
  await lsp.stopAll()
  assert.ok(await waitFor(() => !alive(info.pid) && !alive(st.pid), 5000), 'cmd.exe et node arrêtés')
  // Recherche sur le PATH : .cmd trouvé sans extension, script sh voisin ignoré.
  fs.writeFileSync(path.join(bin, 'fake-cmd'), '#!/bin/sh\n')
  lsp.setSearchPath([bin])
  try {
    assert.equal(servers.findExecutable('fake-cmd'), cmd)
  } finally {
    lsp.setSearchPath(null)
  }
})

// ---------------------------------------------------------------------------------------
// Route

test('route GET /api/code/lsp/servers : intégrés, utilisateur, détection dans le projet, état', async (t) => {
  options()
  dbLoaded = true
  const settings = require('../models/setting')
  settings.saveSettings({ code: { lspServers: [{ name: 'mon-serveur', command: process.execPath, args: [FAKE], extensions: ['.mine'] }] } })
  lsp.registerServer({ name: 'fake-shim', command: 'fake-shim', args: ['--stdio'], extensions: ['.fks'] })
  await call({ operation: 'documentSymbol', filePath: 'main.fk' })
  const { createApp } = require('../app')
  const server = http.createServer(createApp())
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(async () => {
    server.closeAllConnections()
    await new Promise((resolve) => server.close(resolve))
  })
  const base = `http://127.0.0.1:${server.address().port}/api/code/lsp/servers`
  const get = async (url) => {
    const res = await fetch(url)
    assert.equal(res.status, 200)
    return (await res.json()).servers
  }
  const list = await get(base)
  const byName = Object.fromEntries(list.map((s) => [s.name, s]))
  assert.deepEqual(Object.keys(byName['rust-analyzer']).sort(), ['available', 'command', 'extensions', 'install', 'name', 'running', 'source', ...(byName['rust-analyzer'].path ? ['path'] : [])].sort())
  assert.equal(byName['rust-analyzer'].source, 'builtin')
  assert.deepEqual(byName['rust-analyzer'].extensions, ['.rs'])
  assert.equal(byName['typescript-language-server'].command, 'typescript-language-server --stdio')
  assert.deepEqual(byName['mon-serveur'], { name: 'mon-serveur', extensions: ['.mine'], command: `${/\s/.test(process.execPath) ? `"${process.execPath}"` : process.execPath} ${/\s/.test(FAKE) ? `"${FAKE}"` : FAKE}`, available: true, path: process.execPath, source: 'user', running: false })
  assert.equal(byName['fake-lsp'].running, true)
  assert.equal(byName['fake-lsp'].available, true)
  assert.equal(byName['fake-shim'].available, false, 'hors projet : node_modules/.bin non consulté')
  // ?root= : détection dans <root>/node_modules/.bin.
  const inProject = Object.fromEntries((await get(`${base}?root=${encodeURIComponent(project)}`)).map((s) => [s.name, s]))
  assert.equal(inProject['fake-shim'].available, true)
  assert.equal(path.dirname(inProject['fake-shim'].path), path.join(project, 'node_modules', '.bin'))
  // root invalide (relatif, absent) : ignoré.
  const ignored = Object.fromEntries((await get(`${base}?root=relative%2Fdir`)).map((s) => [s.name, s]))
  assert.equal(ignored['fake-shim'].available, false)
})

// ---------------------------------------------------------------------------------------
// Vrai serveur de langage

test('vrai serveur : rust-analyzer (s’il est installé)', { timeout: 300000 }, async (t) => {
  lsp.setSearchPath(null)
  lsp.resetRegisteredServers()
  options()
  try {
    const def = servers.catalog({}).find((s) => s.name === 'rust-analyzer')
    const found = servers.resolveServer(def, {})
    if (!found) return t.skip('rust-analyzer introuvable')
    // Proxy rustup sans le composant : `--version` échoue.
    const probe = spawnSync(found.path, ['--version'], { encoding: 'utf8', timeout: 30000, windowsHide: true })
    if (probe.status !== 0) return t.skip(`rust-analyzer inutilisable : ${(probe.stderr || '').trim().slice(0, 200)}`)
    const cargo = spawnSync('cargo', ['--version'], { encoding: 'utf8', timeout: 30000, windowsHide: true })
    if (cargo.status !== 0) return t.skip('cargo introuvable')
    const proj = path.join(workDir, 'rust probe é')
    fs.mkdirSync(path.join(proj, 'src'), { recursive: true })
    fs.writeFileSync(path.join(proj, 'Cargo.toml'), '[package]\nname = "lsp_probe"\nversion = "0.1.0"\nedition = "2021"\n\n[dependencies]\n')
    const src = 'fn helper(x: i32) -> i32 {\n    x + 1\n}\n\nfn main() {\n    let v = helper(41);\n    println!("{v}");\n}\n'
    const main = path.join(proj, 'src', 'main.rs')
    fs.writeFileSync(main, src)
    const ctx = makeCtx({ root: proj, cwd: proj, dirs: [proj] })
    const syms = await call({ operation: 'documentSymbol', filePath: main }, ctx)
    assert.match(syms.output, /1:4 function helper/)
    assert.match(syms.output, /5:4 function main/)
    let defn = null
    for (let i = 0; i < 4 && !(defn && defn.display.count); i++) defn = await call({ operation: 'goToDefinition', filePath: main, line: 6, character: 13 }, ctx)
    assert.equal(defn.display.count, 1, defn.output)
    assert.deepEqual([defn.display.locations[0].line, defn.display.locations[0].character], [1, 4])
    assert.equal(proto.pathKey(defn.display.locations[0].path), proto.pathKey(main))
    // Diagnostics après une modification : erreur de syntaxe signalée par le serveur déjà démarré.
    const broken = src.replace('helper(41);', 'helper(41;')
    fs.writeFileSync(main, broken)
    const diag = await checkAfterWrite({ path: main, text: broken })
    assert.ok(diag, 'erreur attendue')
    assert.match(diag.output, /The language server \(rust-analyzer\) reports/)
    assert.equal(diag.diagnostics[0].line, 6)
    // Processus lancé et ses descendants (proxy rustup → vrai serveur → proc-macro-srv),
    // sans regarder les autres rust-analyzer de la machine (éditeur de l'utilisateur).
    const info = lsp.runningServers().find((s) => s.name === 'rust-analyzer')
    const tree = [info.pid, ...descendants(info.pid)]
    await lsp.stopAll()
    assert.ok(await waitFor(() => tree.every((pid) => !alive(pid)), 10000), `rust-analyzer arrêté avec ses enfants (${tree.join(', ')})`)
  } finally {
    register('fake-lsp', '.fk')
  }
})
