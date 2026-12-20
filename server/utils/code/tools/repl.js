'use strict'

// Outil REPL : le « Code Mode » de Claude Code. Le modèle écrit du JavaScript qui appelle
// ses outils comme des fonctions asynchrones (`await Read({ file_path })`) au lieu de faire
// les appels un par un : utile pour une suite mécanique (lire plusieurs fichiers, chercher
// puis lire chaque résultat, appliquer la même modification à beaucoup de fichiers).
//
// Chaque appel d'outil du code passe par la chaîne normale du moteur (ctx.callTool :
// alias, validation, hooks, permission, budget d'appels) et s'affiche sous le bloc REPL.
// Désactivé par défaut (réglage code.codeMode).
//
// Isolement (même principe que tools/workflow.js) : le code tourne dans un thread de travail
// qui lui est propre, dans un contexte vm sans require, process, minuteries ni réseau, sans
// génération de code à partir de chaînes. Les fonctions offertes au code sont définies DANS
// ce contexte ; les seules fonctions de l'hôte (le pont) y restent enfermées dans une
// fermeture et n'échangent que des chaînes JSON. Une boucle infinie, synchrone ou après un
// await, est détectée (le thread ne répond plus) et le thread est arrêté : le serveur, lui,
// ne bloque jamais.

const vm = require('node:vm')
const { Worker } = require('node:worker_threads')

const TOTAL_TIMEOUT_MS = 10 * 60 * 1000
const BUSY_TIMEOUT_MS = 5000
const HEARTBEAT_MS = 1000
const MAX_LOG_CHARS = 40000
const MAX_RESULT_CHARS = 20000
const MEMORY_LIMIT_MB = 256
// Outils qu'un code REPL ne peut pas appeler (récursion, orchestration, chargement d'outils).
const EXCLUDED = new Set(['REPL', 'Agent', 'Workflow', 'ToolSearch'])
const SCRIPT_FILE = 'repl.js'

const DESCRIPTION = `Runs JavaScript code that calls your tools as async functions, to chain many tool calls in one step (Code Mode).

Every tool is available as an async function named after it: it takes the same input object as the tool and returns the tool's text result (the same text you would get from a direct call). Tools whose name is not a valid identifier are in the \`tools\` object (\`await tools['name']({...})\`).

Example:
  const files = (await Grep({ pattern: 'test', glob: 'src/**/*.test.js' })).split('\\n').filter((l) => l.endsWith('.test.js'))
  for (const f of files) {
    const text = await Read({ file_path: f })
    if (text.includes('describe.only')) console.log(f)
  }
  return files.length

Usage notes:
- Use it for mechanical sequences: read several files, search then read each match, apply the same edit to many files, collect facts from many places. For one or two calls, call the tools directly.
- What you get back: everything printed with console.log (also console.info / warn / error) and the value you return (serialized as JSON). Print only what you need: the output is limited to about ${MAX_LOG_CHARS} characters.
- Every tool call goes through the usual checks: a refused or failed call throws an Error whose message is the tool's error (catch it to continue, or let it end the script). Calls count toward your tool-call budget and appear to the user under this REPL call.
- Plain JavaScript only (no TypeScript, no require or import, no timers, no file system or network access except through the tools). The code is the body of an async function: top-level await works, use return to give a value.
- Read before you edit still applies (Edit and Write refuse files you have not read in this session).
- Limits: ${TOTAL_TIMEOUT_MS / 60000} minutes per run; code that computes for more than ${BUSY_TIMEOUT_MS / 1000} seconds without calling a tool is stopped. Image results are reduced to their text.`

function serialize(value) {
  if (value === undefined) return ''
  if (typeof value === 'string') return value
  try {
    const json = JSON.stringify(value, null, 2)
    return json === undefined ? String(value) : json
  } catch {
    return String(value)
  }
}

function clip(text, max) {
  const s = String(text ?? '')
  return s.length > max ? `${s.slice(0, max)}\n[... ${s.length - max} more characters truncated ...]` : s
}

/** Code enveloppé dans une fonction async (non appelée) ; ligne 1 du code = ligne 1 du fichier. */
function wrap(code) {
  return `(async () => {\n${code}\n})`
}

/** Erreur de syntaxe localisée (ligne et colonne du code du modèle). */
function syntaxMessage(err) {
  const m = new RegExp(`${SCRIPT_FILE.replace('.', '\\.')}:(\\d+)`).exec(String(err?.stack || ''))
  const line = m ? Math.max(1, Number(m[1])) : null
  return `SyntaxError${line ? ` (line ${line})` : ''}: ${err?.message || err}`
}

// --- Bac à sable (exécuté dans le thread du code) ------------------------------------------

/**
 * API du code, évaluée DANS le contexte vm (son texte y est réévalué : aucune fermeture sur
 * ce module). Seules des chaînes passent par bridgeCall / bridgePost. Renvoie setMain(fn).
 */
function replRuntime(bridgeCall, bridgePost, namesJson) {
  'use strict'
  const G = globalThis
  const stringify = JSON.stringify
  const parse = JSON.parse
  const define = Object.defineProperty
  const freeze = Object.freeze
  const apply = Reflect.apply
  const promiseThen = Promise.prototype.then
  const ErrorCtor = Error
  const IDENT = /^[A-Za-z_$][\w$]*$/

  const fixed = (obj, key, value) => {
    try { define(obj, key, { value, writable: false, enumerable: false, configurable: false }) } catch {
      try { obj[key] = value } catch { /* propriété figée par le moteur */ }
    }
  }
  const text = (v) => {
    if (typeof v === 'string') return v
    try { const s = stringify(v); if (typeof s === 'string') return s } catch { /* non sérialisable */ }
    try { return String(v) } catch { return '[value]' }
  }
  const describe = (e) => {
    try {
      if (e && typeof e === 'object') return { name: String(e.name || 'Error'), message: String(e.message ?? '') }
      return { name: 'Error', message: String(e) }
    } catch {
      return { name: 'Error', message: '(an error that cannot be described)' }
    }
  }
  const send = (op, payload) => { bridgePost(op, stringify(payload)) }

  const tools = Object.create(null)
  for (const name of parse(namesJson)) {
    const fn = async function (input) {
      let payload
      try {
        payload = stringify({ name, input: input === undefined ? {} : input })
      } catch (e) {
        throw new TypeError(`The input of ${name}() must be a plain JSON object (${describe(e).message}).`)
      }
      const r = parse(await bridgeCall('tool', payload))
      if (r && r.error) throw new ErrorCtor(`${name}: ${String(r.error.message)}`)
      return r && typeof r.value === 'string' ? r.value : ''
    }
    define(fn, 'name', { value: name })
    tools[name] = fn
    if (IDENT.test(name) && !(name in G)) fixed(G, name, fn)
  }
  freeze(tools)
  fixed(G, 'tools', tools)
  const log = (level) => (...parts) => send('log', { level, text: parts.map(text).join(' ') })
  fixed(G, 'console', freeze({ log: log('log'), info: log('info'), warn: log('warn'), error: log('error'), debug: log('log') }))
  // Pas de formatage de pile programmable : aucun accès aux cadres de l'hôte.
  fixed(ErrorCtor, 'prepareStackTrace', undefined)

  const result = (v) => {
    if (v === undefined) return { empty: true }
    if (typeof v === 'string') return { text: v }
    let s
    try { s = stringify(v, null, 2) } catch (e) { return { text: text(v), note: `the returned value could not be serialized as JSON (${describe(e).message})` } }
    return s === undefined ? { empty: true } : { text: s }
  }
  let main = null
  define(G, '__hectorStart', {
    configurable: true,
    value() {
      delete G.__hectorStart
      const fn = main
      main = null
      if (typeof fn !== 'function') return
      let p
      try { p = fn() } catch (e) { send('done', { ok: false, error: describe(e) }); return }
      apply(promiseThen, p, [(v) => send('done', { ok: true, ...result(v) }), (e) => send('done', { ok: false, error: describe(e) })])
    },
  })
  return function setMain(fn) { main = fn }
}

/** Point d'entrée du thread (évalué tel quel : aucune fermeture sur ce module). */
function workerMain() {
  const { parentPort, workerData } = require('node:worker_threads')
  const vm = require('node:vm')
  const pending = new Map()
  let seq = 0
  let finished = false
  const send = (msg) => { try { parentPort.postMessage(msg) } catch { /* port fermé */ } }
  function bridgeCall(op, json) {
    return new Promise((resolve) => {
      if (typeof op !== 'string' || typeof json !== 'string') { resolve('{"error":{"message":"Invalid call."}}'); return }
      const id = ++seq
      pending.set(id, resolve)
      send({ t: 'call', id, op, json })
    })
  }
  function bridgePost(op, json) {
    if (typeof op !== 'string' || typeof json !== 'string') return
    if (op === 'done') finished = true
    send({ t: 'post', op, json })
  }
  // Plus aucun appel en attente et code non terminé : rien ne pourra plus le réveiller.
  const checkStall = () => setImmediate(() => { if (!finished && pending.size === 0) send({ t: 'stalled' }) })
  parentPort.on('message', (msg) => {
    if (!msg || typeof msg !== 'object') return
    if (msg.t === 'ping') send({ t: 'pong' })
    else if (msg.t === 'reply') {
      const resolve = pending.get(msg.id)
      if (!resolve) return
      pending.delete(msg.id)
      resolve(typeof msg.json === 'string' ? msg.json : '{"value":""}')
      checkStall()
    }
  })
  process.on('unhandledRejection', () => { /* la promesse principale porte l'erreur */ })
  try {
    const base = vm.constants && vm.constants.DONT_CONTEXTIFY !== undefined ? vm.constants.DONT_CONTEXTIFY : Object.create(null)
    const context = vm.createContext(base, { name: 'hector-repl', codeGeneration: { strings: false, wasm: false } })
    const runtime = new vm.Script(`(${workerData.runtime})`, { filename: 'repl-runtime.js' }).runInContext(context, { timeout: 2000 })
    const setMain = runtime(bridgeCall, bridgePost, workerData.namesJson)
    const main = new vm.Script(workerData.code, { filename: workerData.filename, lineOffset: -1 }).runInContext(context, { timeout: workerData.busyMs })
    setMain(main)
    vm.runInContext('__hectorStart()', context, { timeout: workerData.busyMs, filename: 'repl-runtime.js' })
    checkStall()
  } catch (e) {
    finished = true
    send({ t: 'fatal', error: { name: String(e?.name || 'Error'), message: String(e?.message ?? e) } })
  }
}

const RUNTIME_SOURCE = replRuntime.toString()
const WORKER_SOURCE = `'use strict';(${workerMain.toString()})()`

/**
 * Exécute le code dans un thread isolé.
 * @param {{ code: string, names: string[], onTool: (name, input) => Promise<string>, onLog: (level, text) => void,
 *           signal?: AbortSignal, totalMs?: number, busyMs?: number }} opts
 *   onTool lève une Error (message destiné au code) si l'appel échoue.
 * @returns {Promise<{ ok: boolean, text?: string, empty?: boolean, note?: string, error?: { name, message }, interrupted?: boolean }>}
 */
function runSandboxed({ code, names, onTool, onLog, signal = null, totalMs = TOTAL_TIMEOUT_MS, busyMs = BUSY_TIMEOUT_MS }) {
  return new Promise((resolve) => {
    let settled = false
    let lastPong = Date.now()
    const worker = new Worker(WORKER_SOURCE, {
      eval: true,
      workerData: { runtime: RUNTIME_SOURCE, code: wrap(code), filename: SCRIPT_FILE, namesJson: JSON.stringify(names), busyMs },
      resourceLimits: { maxOldGenerationSizeMb: MEMORY_LIMIT_MB },
      stdout: true,
      stderr: true,
    })
    const finish = (r) => {
      if (settled) return
      settled = true
      clearInterval(heartbeat)
      clearTimeout(deadline)
      signal?.removeEventListener?.('abort', onAbort)
      worker.terminate().catch(() => {})
      resolve(r)
    }
    const fail = (name, message) => finish({ ok: false, error: { name, message } })
    const heartbeat = setInterval(() => {
      if (Date.now() - lastPong > busyMs + HEARTBEAT_MS) {
        fail('Error', `The code computed for more than ${Math.round(busyMs / 1000)} seconds without calling a tool (an infinite loop?) and was stopped.`)
        return
      }
      try { worker.postMessage({ t: 'ping' }) } catch { /* thread arrêté */ }
    }, HEARTBEAT_MS)
    heartbeat.unref?.()
    const deadline = setTimeout(() => fail('Error', `The code did not finish within ${Math.round(totalMs / 60000)} minutes and was stopped.`), totalMs)
    deadline.unref?.()
    function onAbort() { finish({ ok: false, interrupted: true, error: { name: 'AbortError', message: 'Interrupted.' } }) }
    if (signal?.aborted) return onAbort()
    signal?.addEventListener?.('abort', onAbort, { once: true })

    worker.on('message', async (msg) => {
      if (!msg || typeof msg !== 'object' || settled) return
      lastPong = Date.now()
      if (msg.t === 'pong') return
      if (msg.t === 'stalled') return fail('Error', 'The code is waiting for something that can never happen (a promise that is never resolved) and was stopped.')
      if (msg.t === 'fatal') {
        const e = msg.error || {}
        const busy = /Script execution timed out/i.test(String(e.message))
        return fail(e.name || 'Error', busy ? `The code computed for more than ${Math.round(busyMs / 1000)} seconds without calling a tool (an infinite loop?) and was stopped.` : String(e.message || 'The code failed.'))
      }
      if (msg.t === 'post') {
        let payload = {}
        try { payload = JSON.parse(msg.json) } catch { /* message illisible */ }
        if (msg.op === 'log') onLog(String(payload.level || 'log'), String(payload.text ?? ''))
        else if (msg.op === 'done') finish(payload.ok ? { ok: true, text: payload.text, empty: !!payload.empty, note: payload.note } : { ok: false, error: payload.error || { name: 'Error', message: 'The code failed.' } })
        return
      }
      if (msg.t === 'call' && msg.op === 'tool') {
        let reply
        try {
          const { name, input } = JSON.parse(msg.json)
          const value = await onTool(String(name), input && typeof input === 'object' ? input : {})
          reply = { value: String(value ?? '') }
        } catch (err) {
          reply = { error: { message: String(err?.message || err) } }
        }
        lastPong = Date.now()
        if (!settled) {
          try { worker.postMessage({ t: 'reply', id: msg.id, json: JSON.stringify(reply) }) } catch { /* thread arrêté */ }
        }
      }
    })
    worker.on('error', (err) => {
      const memory = /heap|memory|ERR_WORKER_OUT_OF_MEMORY/i.test(`${err?.code || ''} ${err?.message || ''}`)
      fail('Error', memory ? `The code used more than ${MEMORY_LIMIT_MB} MB of memory and was stopped.` : `The code runner failed: ${err?.message || err}`)
    })
    worker.on('exit', () => fail('Error', 'The code runner stopped unexpectedly.'))
  })
}

// --- Outil --------------------------------------------------------------------------------------

const REPL = {
  name: 'REPL',
  label: 'Code',
  kind: 'meta',
  readOnly: true,
  enabled: (env) => env?.code?.codeMode === true,
  searchHint: 'run javascript code mode chain tool calls',
  description: DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      code: { type: 'string', minLength: 1, description: 'The JavaScript code to run (body of an async function; tools are async functions).' },
      description: { type: 'string', description: 'A short (5-10 word) description of what the code does, shown to the user.' },
    },
    required: ['code'],
    additionalProperties: false,
  },
  aliases: { script: 'code', js: 'code', javascript: 'code', source: 'code', program: 'code' },
  normalize(args) {
    if (typeof args.code === 'string') {
      const fenced = /^\s*```(?:js|javascript|ts|typescript)?[ \t]*\r?\n([\s\S]*?)\r?\n```\s*$/.exec(args.code)
      if (fenced) args.code = fenced[1]
    }
    return args
  },
  async execute(input, ctx) {
    if (typeof ctx.callTool !== 'function') throw new Error('Code Mode is not available in this session.')
    const description = typeof input.description === 'string' ? input.description.trim() : ''
    try {
      new vm.Script(wrap(input.code), { filename: SCRIPT_FILE, lineOffset: -1 })
    } catch (err) {
      const message = syntaxMessage(err)
      return {
        output: `<error>${message}. Fix the code and call REPL again.</error>`,
        isError: true,
        display: { description, logs: '', result: '', calls: 0, error: message },
      }
    }
    const logs = []
    let logChars = 0
    let logDropped = false
    let calls = 0
    let stopTurn = false
    const names = (Array.isArray(ctx.toolset?.tools) ? ctx.toolset.tools : []).map((t) => t.name).filter((n) => !EXCLUDED.has(n))
    const run = await runSandboxed({
      code: input.code,
      names,
      signal: ctx.signal,
      onLog: (level, text) => {
        const line = level === 'log' || level === 'info' ? text : `[${level}] ${text}`
        if (logChars + line.length > MAX_LOG_CHARS) { logDropped = true; return }
        logChars += line.length + 1
        logs.push(line)
      },
      onTool: async (name, toolInput) => {
        calls++
        try {
          const r = await ctx.callTool(name, toolInput)
          return r.output
        } catch (err) {
          if (err?.stopTurn) stopTurn = true
          throw new Error(String(err?.message || err).replace(/^<error>|<\/error>$/g, ''))
        }
      },
    })
    if (run.interrupted) ctx.signal?.throwIfAborted?.()
    const logText = logs.join('\n') + (logDropped ? '\n[... console output truncated ...]' : '')
    const resultText = run.ok && !run.empty ? clip(run.text, MAX_RESULT_CHARS) : ''
    const parts = []
    if (logText.trim()) parts.push(`Console output:\n${logText}`)
    if (!run.ok) parts.push(`${run.error?.name && run.error.name !== 'Error' ? run.error.name : 'Error'}: ${run.error?.message || 'The code failed.'}`)
    else if (resultText) parts.push(`Return value:\n${resultText}${run.note ? `\n(${run.note})` : ''}`)
    if (!parts.length) parts.push(`(no output: the code made ${calls} tool call${calls === 1 ? '' : 's'}, printed nothing and returned nothing)`)
    const output = parts.join('\n\n')
    return {
      output: run.ok ? output : `<error>${output}</error>`,
      isError: !run.ok,
      stopTurn,
      display: { description, logs: clip(logText, 8000), result: clip(resultText, 4000), calls, ...(run.ok ? {} : { error: String(run.error?.message || 'The code failed.') }) },
    }
  },
}

module.exports = { tools: [REPL], REPL, runSandboxed }
