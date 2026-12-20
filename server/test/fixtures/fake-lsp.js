'use strict'

// Faux serveur de langage pour test/code-lsp.test.js (JSON-RPC sur stdio, en-têtes
// Content-Length). Langage jouet : au niveau supérieur `function NOM(…)`, `class NOM`,
// `const NOM`, `let NOM` ; `method NOM(…)` indenté sous une classe ; `impl NOM` ; un appel
// est `NOM(`. Positions en unités UTF-16 (indices des chaînes JS), comme le protocole.
//
// Options (arguments) : --mode=a,b (crash-start, crash-hover, hang-definition, indexing,
// child, ignore-exit, no-diagnostics, no-callhierarchy, stdout-noise, split) ; --index-ms=N ; --diag-ms=N.
// Requête propre au test : `fake/state` (arguments reçus, documents, initialize, configuration).

const fs = require('node:fs')
const path = require('node:path')
const { fileURLToPath, pathToFileURL } = require('node:url')
const { spawn } = require('node:child_process')

const argv = process.argv.slice(2)
const modes = new Set(argv.filter((a) => a.startsWith('--mode=')).flatMap((a) => a.slice(7).split(',')).filter(Boolean))
const opt = (name, def) => {
  const a = argv.find((x) => x.startsWith(`--${name}=`))
  return a ? a.slice(name.length + 3) : def
}
const INDEX_MS = Number(opt('index-ms', '600'))
const DIAG_MS = Number(opt('diag-ms', '30'))

if (modes.has('crash-start')) {
  process.stderr.write('fake-lsp: missing runtime (simulated startup failure)\n')
  process.exit(2)
}

const state = { argv, execPath: process.execPath, pid: process.pid, childPid: null, init: null, config: null, shutdown: false, indexing: false }
const docs = new Map() // clé de chemin → { uri, version, text }
let rootPath = null
let nextId = 1000
const waiting = new Map()

if (modes.has('child')) {
  const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore', windowsHide: true })
  state.childPid = child.pid
}

// --- Transport -----------------------------------------------------------------------------

function write(msg) {
  const body = Buffer.from(JSON.stringify(msg), 'utf8')
  const data = Buffer.concat([Buffer.from(`Content-Length: ${body.length}\r\n\r\n`, 'ascii'), body])
  if (modes.has('stdout-noise')) process.stdout.write('[fake-lsp] log line written to stdout by mistake\n')
  if (!modes.has('split')) {
    process.stdout.write(data)
    return
  }
  // Morceaux de 1 à 7 octets : coupe les en-têtes et les caractères multi-octets.
  for (let i = 0; i < data.length;) {
    const n = 1 + (i % 7)
    process.stdout.write(data.subarray(i, i + n))
    i += n
  }
}

const respond = (id, result) => write({ jsonrpc: '2.0', id, result })
const notify = (method, params) => write({ jsonrpc: '2.0', method, params })
function request(method, params) {
  const id = nextId++
  write({ jsonrpc: '2.0', id, method, params })
  return new Promise((resolve) => waiting.set(id, resolve))
}

let buffer = Buffer.alloc(0)
process.stdin.on('data', (chunk) => {
  buffer = Buffer.concat([buffer, chunk])
  for (;;) {
    const end = buffer.indexOf('\r\n\r\n')
    if (end === -1) return
    const m = /Content-Length:\s*(\d+)/i.exec(buffer.subarray(0, end).toString('ascii'))
    if (!m) {
      buffer = buffer.subarray(end + 4)
      continue
    }
    const len = Number(m[1])
    if (buffer.length < end + 4 + len) return
    const body = buffer.subarray(end + 4, end + 4 + len).toString('utf8')
    buffer = buffer.subarray(end + 4 + len)
    let msg
    try { msg = JSON.parse(body) } catch { continue }
    handle(msg)
  }
})
process.stdin.on('end', () => {
  if (!modes.has('ignore-exit')) process.exit(state.shutdown ? 0 : 1)
})

// --- Modèle du langage jouet ---------------------------------------------------------------

const keyOf = (p) => (process.platform === 'win32' ? path.resolve(p).toLowerCase() : path.resolve(p))
const toPath = (uri) => fileURLToPath(uri)
const toUri = (p) => pathToFileURL(p).href // forme « file:///C:/… » : différente de celle du client

function workspaceFiles() {
  const out = []
  const ext = new Set([...docs.values()].map((d) => path.extname(toPath(d.uri)).toLowerCase()))
  const walk = (dir, depth) => {
    if (depth > 6) return
    let entries = []
    try { entries = fs.readdirSync(dir, { withFileTypes: true }) } catch { return }
    for (const e of entries) {
      if (e.name === 'node_modules' || e.name.startsWith('.')) continue
      const p = path.join(dir, e.name)
      if (e.isDirectory()) walk(p, depth + 1)
      else if (ext.has(path.extname(e.name).toLowerCase())) out.push(p)
    }
  }
  if (rootPath) walk(rootPath, 0)
  for (const d of docs.values()) {
    const p = toPath(d.uri)
    if (!out.some((x) => keyOf(x) === keyOf(p))) out.push(p)
  }
  return out
}

function textOf(p) {
  const d = docs.get(keyOf(p))
  if (d) return d.text
  try { return fs.readFileSync(p, 'utf8') } catch { return '' }
}

const linesOf = (text) => text.split(/\r\n|\r|\n/)
const DEF = /^(function|class|const|let)\s+([A-Za-z_]\w*)/
const METHOD = /^(\s+)method\s+([A-Za-z_]\w*)/
const KINDS = { function: 12, class: 5, const: 14, let: 13, method: 6 }

function defsOf(p) {
  const out = []
  let currentClass = null
  linesOf(textOf(p)).forEach((line, i) => {
    let m = DEF.exec(line)
    if (m) {
      const col = line.indexOf(m[2], m[1].length)
      const def = { name: m[2], kind: m[1], line: i, col, path: p, children: [], container: null }
      out.push(def)
      currentClass = m[1] === 'class' ? def : null
      return
    }
    m = METHOD.exec(line)
    if (m && currentClass) {
      const col = line.indexOf(m[2], m[1].length + 6)
      currentClass.children.push({ name: m[2], kind: 'method', line: i, col, path: p, children: [], container: currentClass.name })
    }
  })
  return out
}

function allDefs() {
  const out = []
  for (const p of workspaceFiles()) for (const d of defsOf(p)) out.push(d, ...d.children)
  return out
}

const range = (line, col, len) => ({ start: { line, character: col }, end: { line, character: col + len } })
const location = (d) => ({ uri: toUri(d.path), range: range(d.line, d.col, d.name.length) })

function wordAt(uri, pos) {
  const line = linesOf(textOf(toPath(uri)))[pos.line] || ''
  const re = /[A-Za-z_]\w*/g
  let m
  while ((m = re.exec(line))) {
    if (pos.character >= m.index && pos.character <= m.index + m[0].length) return m[0]
  }
  return null
}

function occurrences(name, p) {
  const out = []
  const re = new RegExp(`\\b${name}\\b`, 'g')
  linesOf(textOf(p)).forEach((line, i) => {
    let m
    while ((m = re.exec(line))) out.push({ uri: toUri(p), range: range(i, m.index, name.length) })
  })
  return out
}

function functionBody(def) {
  const lines = linesOf(textOf(def.path))
  const body = []
  for (let i = def.line + 1; i < lines.length; i++) {
    if (/^\S/.test(lines[i])) break
    body.push({ line: i, text: lines[i] })
  }
  return body
}

function callItem(d) {
  return { name: d.name, kind: KINDS[d.kind], detail: `fake ${d.kind}`, uri: toUri(d.path), range: range(d.line, 0, d.col + d.name.length), selectionRange: range(d.line, d.col, d.name.length), data: { name: d.name } }
}

function docSymbol(d) {
  return {
    name: d.name,
    kind: KINDS[d.kind],
    detail: d.kind === 'function' ? '(…)' : '',
    range: range(d.line, 0, d.col + d.name.length),
    selectionRange: range(d.line, d.col, d.name.length),
    children: d.children.map(docSymbol),
  }
}

function publish(uri) {
  if (modes.has('no-diagnostics')) return
  const d = docs.get(keyOf(toPath(uri)))
  if (!d) return
  const diagnostics = []
  if (state.indexing) {
    // Projet en cours de chargement : faux positif typique (import non résolu).
    diagnostics.push({ range: range(0, 0, 1), severity: 1, message: 'Unresolved import (project still loading)', source: 'fake', code: 'E0' })
  } else {
    linesOf(d.text).forEach((line, i) => {
      let idx = line.indexOf('ERROR')
      if (idx !== -1) diagnostics.push({ range: range(i, idx, 5), severity: 1, message: `Fake error: ${line.slice(idx + 5).trim() || 'here'}\nsecond line of details`, source: 'fake', code: 'E1' })
      idx = line.indexOf('WARN')
      if (idx !== -1) diagnostics.push({ range: range(i, idx, 4), severity: 2, message: 'Fake warning', source: 'fake' })
    })
  }
  notify('textDocument/publishDiagnostics', { uri: d.uri, version: d.version, diagnostics })
}

function schedulePublish(uri) {
  setTimeout(() => publish(uri), DIAG_MS)
}

// --- Méthodes ------------------------------------------------------------------------------

let indexTimer = null

function endIndexing() {
  if (!state.indexing) return
  clearTimeout(indexTimer)
  state.indexing = false
  notify('$/progress', { token: 'fake-index', value: { kind: 'end' } })
  for (const d of docs.values()) publish(d.uri)
}

async function startIndexing() {
  // Occupé dès `initialized` ; la progression n'est annoncée qu'après l'aller-retour de create.
  state.indexing = true
  await request('window/workDoneProgress/create', { token: 'fake-index' })
  notify('$/progress', { token: 'fake-index', value: { kind: 'begin', title: 'Indexing', percentage: 0 } })
  indexTimer = setTimeout(endIndexing, INDEX_MS)
}

async function handle(msg) {
  if (msg.id !== undefined && msg.method === undefined) {
    const resolve = waiting.get(msg.id)
    waiting.delete(msg.id)
    if (resolve) resolve(msg.result)
    return
  }
  const { id, method, params } = msg
  switch (method) {
    case 'initialize': {
      state.init = { rootUri: params.rootUri, rootPath: params.rootPath, workspaceFolders: params.workspaceFolders, processId: params.processId, capabilities: params.capabilities, clientInfo: params.clientInfo }
      rootPath = params.rootUri ? toPath(params.rootUri) : params.rootPath
      const capabilities = {
        textDocumentSync: { openClose: true, change: 1 },
        definitionProvider: true,
        referencesProvider: true,
        hoverProvider: true,
        documentSymbolProvider: true,
        workspaceSymbolProvider: true,
        implementationProvider: true,
      }
      if (!modes.has('no-callhierarchy')) capabilities.callHierarchyProvider = true
      return respond(id, { capabilities, serverInfo: { name: 'fake-lsp', version: '1.0' } })
    }
    case 'initialized':
      request('workspace/configuration', { items: [{ section: 'fake' }, { section: 'fake.sub' }] }).then((r) => { state.config = r })
      if (modes.has('indexing')) startIndexing()
      return
    case 'shutdown':
      state.shutdown = true
      return respond(id, null)
    case 'exit':
      // Serveur récalcitrant : ignore exit (l'arbre doit alors être tué).
      if (modes.has('ignore-exit')) return
      return process.exit(state.shutdown ? 0 : 1)
    case 'fake/endIndexing':
      return endIndexing()
    case 'fake/state':
      return respond(id, { ...state, docs: [...docs.values()].map((d) => ({ uri: d.uri, version: d.version, length: d.text.length })) })
    case 'textDocument/didOpen':
      docs.set(keyOf(toPath(params.textDocument.uri)), { uri: params.textDocument.uri, version: params.textDocument.version, text: params.textDocument.text })
      return schedulePublish(params.textDocument.uri)
    case 'textDocument/didChange': {
      const d = docs.get(keyOf(toPath(params.textDocument.uri)))
      if (!d) return
      d.version = params.textDocument.version
      d.text = params.contentChanges[params.contentChanges.length - 1].text
      return schedulePublish(params.textDocument.uri)
    }
    case 'textDocument/didClose':
      docs.delete(keyOf(toPath(params.textDocument.uri)))
      return
    case 'textDocument/definition': {
      if (modes.has('hang-definition')) return
      const w = wordAt(params.textDocument.uri, params.position)
      const found = w ? allDefs().filter((d) => d.name === w) : []
      // Une seule définition : Location seule (pas un tableau), comme certains serveurs.
      return respond(id, found.length === 1 ? location(found[0]) : found.map(location))
    }
    case 'textDocument/references': {
      if (state.indexing) return respond(id, [])
      const w = wordAt(params.textDocument.uri, params.position)
      if (!w) return respond(id, [])
      return respond(id, workspaceFiles().flatMap((p) => occurrences(w, p)))
    }
    case 'textDocument/hover': {
      if (modes.has('crash-hover')) {
        process.stderr.write('fake-lsp: simulated crash in hover\n')
        process.exit(7)
      }
      const w = wordAt(params.textDocument.uri, params.position)
      const d = w && allDefs().find((x) => x.name === w)
      if (!d) return respond(id, null)
      const line = linesOf(textOf(d.path))[d.line].trim()
      return respond(id, {
        contents: { kind: 'markdown', value: `\`\`\`fake\n${line}\n\`\`\`\n---\nDefined in **${path.basename(d.path)}** at line ${d.line + 1}. See [the docs](https://example.com/${d.name}).<br>Escaped\\_name &amp; café 😀` },
        range: range(params.position.line, params.position.character, w.length),
      })
    }
    case 'textDocument/documentSymbol':
      return respond(id, defsOf(toPath(params.textDocument.uri)).map(docSymbol))
    case 'workspace/symbol': {
      const q = String(params.query || '').toLowerCase()
      return respond(id, allDefs().filter((d) => d.name.toLowerCase().includes(q)).map((d) => ({ name: d.name, kind: KINDS[d.kind], location: location(d), ...(d.container ? { containerName: d.container } : {}) })))
    }
    case 'textDocument/implementation': {
      const w = wordAt(params.textDocument.uri, params.position)
      const out = []
      for (const p of workspaceFiles()) {
        linesOf(textOf(p)).forEach((line, i) => {
          const m = new RegExp(`^\\s*impl\\s+(${w})\\b`).exec(line)
          if (m) {
            const col = line.indexOf(m[1], line.indexOf('impl') + 4)
            out.push({ targetUri: toUri(p), targetRange: range(i, 0, line.length), targetSelectionRange: range(i, col, w.length) })
          }
        })
      }
      return respond(id, out)
    }
    case 'textDocument/prepareCallHierarchy': {
      const w = wordAt(params.textDocument.uri, params.position)
      const d = w && allDefs().find((x) => x.name === w && x.kind === 'function')
      return respond(id, d ? [callItem(d)] : null)
    }
    case 'callHierarchy/incomingCalls': {
      const name = params.item.name
      const calls = []
      for (const p of workspaceFiles()) {
        for (const f of defsOf(p).filter((d) => d.kind === 'function')) {
          const ranges = []
          for (const { line, text } of functionBody(f)) {
            const re = new RegExp(`\\b${name}\\(`, 'g')
            let m
            while ((m = re.exec(text))) ranges.push(range(line, m.index, name.length))
          }
          if (ranges.length) calls.push({ from: callItem(f), fromRanges: ranges })
        }
      }
      return respond(id, calls)
    }
    case 'callHierarchy/outgoingCalls': {
      const self = allDefs().find((d) => d.name === params.item.name && d.kind === 'function')
      const functions = allDefs().filter((d) => d.kind === 'function')
      const byName = new Map()
      for (const { line, text } of self ? functionBody(self) : []) {
        const re = /\b([A-Za-z_]\w*)\(/g
        let m
        while ((m = re.exec(text))) {
          const target = functions.find((f) => f.name === m[1])
          if (!target) continue
          if (!byName.has(target.name)) byName.set(target.name, { to: callItem(target), fromRanges: [] })
          byName.get(target.name).fromRanges.push(range(line, m.index, m[1].length))
        }
      }
      return respond(id, [...byName.values()])
    }
    default:
      if (id !== undefined) write({ jsonrpc: '2.0', id, error: { code: -32601, message: `Unhandled method ${method}` } })
  }
}

if (modes.has('stdout-noise')) process.stdout.write('fake-lsp starting (noise before the first message)\r\n\r\n')
