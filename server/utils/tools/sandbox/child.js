'use strict'

// Processus enfant de run_code. Rien ici ne s'exécute dans le serveur : le TEXTE de ces fonctions
// part par l'entrée standard d'un `node --permission` sans aucun droit (index.js), qui n'a donc
// pas de fichier à lire. Le code du modèle a pu être dicté par une page web piégée ; plusieurs
// barrières indépendantes le tiennent :
//  1. un contexte vm neuf, sans aucun objet de Node (context.js), sans eval ni Function ;
//  2. le royaume principal vidé avant de lancer le code (lockdown) : s'il en sort, il n'y trouve ni
//     process, ni require, ni réseau, et ne peut pas y créer de fonction à partir d'un texte ;
//  3. les droits de Node (--permission) : ni disque, ni processus, ni thread, ni module natif ;
//  4. un processus à lui, à l'environnement vide, à la mémoire et à la durée bornées.

/** Premier code exécuté (argument -e) : lit l'entrée standard et lance `main`. */
const LOADER = `'use strict'
const fs = require('node:fs')
const chunks = []
for (;;) {
  const part = Buffer.allocUnsafe(1 << 16)
  let n = 0
  try { n = fs.readSync(0, part, 0, part.length, null) } catch (e) {
    if (e.code === 'EAGAIN') continue
    if (e.code !== 'EOF') throw e
  }
  if (!n) break
  chunks.push(part.subarray(0, n))
}
const input = Buffer.concat(chunks)
const cut = input.indexOf(10)
const job = JSON.parse(input.toString('utf8', 0, cut))
new (require('node:vm').Script)(job.main, { filename: 'sandbox.js' }).runInThisContext()(require, job, input.toString('utf8', cut + 1))`

/**
 * Vide le royaume principal : réseau, modules, process, objets globaux de Node. Irréversible.
 * Le réseau est la seule chose que --permission laisse ouverte (Node 24) : il est fermé au plus
 * bas, sur les prototypes des poignées natives (TCP, tubes nommés, UDP, DNS), que toutes les
 * couches de Node traversent (net, tls, http, fetch, WebSocket).
 */
function lockdown(require) {
  'use strict'
  const deny = () => { throw new Error('Not available in the sandbox.') }
  const { getOwnPropertyDescriptor, defineProperty, getPrototypeOf, setPrototypeOf, freeze } = Object
  const { ownKeys, deleteProperty } = Reflect
  const G = globalThis
  const process = G.process
  const closeAll = (target, keep = []) => {
    for (const key of ownKeys(target)) {
      if (keep.includes(key)) continue
      const d = getOwnPropertyDescriptor(target, key)
      if (typeof d.value === 'function') { try { defineProperty(target, key, { ...d, value: deny }) } catch { /* figée */ } }
    }
  }

  const net = require('node:net')
  const dgram = require('node:dgram')
  const dns = require('node:dns')
  // Une poignée de chaque sorte, sans rien écouter ni joindre : TCP lié à un port local, tube pris
  // sur l'entrée standard (déjà lue), UDP et DNS non liés.
  const tcp = net._createServerHandle('127.0.0.1', 0, 4)
  const pipe = net._createServerHandle(null, null, null, 0)
  const udp = dgram._createSocketHandle(null, null, 'udp4')
  const resolver = new dns.Resolver()._handle
  const handles = [tcp, pipe, udp, resolver]
  if (handles.some((h) => !h || typeof h !== 'object')) throw new Error('The network could not be closed.')
  for (const h of handles) {
    const proto = getPrototypeOf(h)
    if (h !== resolver) h.close()
    closeAll(proto, ['constructor'])
    freeze(proto)
  }
  for (const m of [net, dgram, dns, dns.promises]) { closeAll(m); freeze(m) }

  const Module = require('node:module')
  closeAll(Module)
  closeAll(Module.prototype, ['constructor'])
  for (const ext of ownKeys(Module._extensions)) delete Module._extensions[ext]
  for (const id of ownKeys(Module._cache)) delete Module._cache[id]
  freeze(Module)
  freeze(Module.prototype)

  // process : plus rien (kill, env, binding, dlopen, getBuiltinModule, report, stdout…).
  for (const key of ownKeys(process)) {
    if (!deleteProperty(process, key)) { try { defineProperty(process, key, { value: undefined, writable: false }) } catch { /* vérifié plus bas */ } }
  }
  setPrototypeOf(process, null)

  // Objets globaux : seulement ceux du langage.
  const standard = new Set(['Object', 'Function', 'Array', 'Number', 'parseFloat', 'parseInt', 'Infinity', 'NaN', 'undefined', 'Boolean', 'String', 'Symbol', 'Date', 'Promise', 'RegExp', 'Error', 'AggregateError', 'EvalError', 'RangeError', 'ReferenceError', 'SyntaxError', 'TypeError', 'URIError', 'JSON', 'Math', 'Map', 'BigInt', 'Set', 'Iterator', 'WeakMap', 'WeakSet', 'WeakRef', 'Proxy', 'Reflect', 'ArrayBuffer', 'Uint8Array', 'DataView'])
  for (const key of ownKeys(G)) {
    if (standard.has(key)) continue
    if (!deleteProperty(G, key)) { try { defineProperty(G, key, { value: undefined, writable: false }) } catch { /* vérifié plus bas */ } }
  }
  // Trois propriétés figées par Node restent sur process, sans pouvoir : des booléens, un nom, une
  // question sur les droits.
  const inert = ['features', 'argv0', 'permission']
  const left = [...ownKeys(process).filter((k) => process[k] !== undefined && !inert.includes(k)), ...ownKeys(G).filter((k) => !standard.has(k) && G[k] !== undefined)]
  if (left.length) throw new Error(`The sandbox could not be closed (${left.map(String).join(', ')}).`)

  // Objets du langage figés : un objet du royaume principal qui fuirait ne permet pas de
  // détourner les fonctions que ce processus appelle encore.
  const seen = new Set()
  const harden = (root) => {
    const todo = [root]
    while (todo.length) {
      const o = todo.pop()
      if (o === null || (typeof o !== 'object' && typeof o !== 'function') || seen.has(o) || o === G) continue
      seen.add(o)
      if (!ArrayBuffer.isView(o)) freeze(o)
      todo.push(getPrototypeOf(o))
      for (const key of ownKeys(o)) {
        const d = getOwnPropertyDescriptor(o, key)
        if (d) todo.push(d.value, d.get, d.set)
      }
    }
  }
  for (const key of ownKeys(G)) harden(G[key])
  for (const sample of [function* () {}, async () => {}, async function* () {}, [][Symbol.iterator](), new Map().entries(), new Set().values(), ''[Symbol.iterator](), ''.matchAll(/a/g), (function* () {})()]) harden(sample)
}

/** Exécute un travail (`job` : code compilé dans le contexte, bornes) et écrit son bilan. */
function main(require, job, filesJson) {
  'use strict'
  const vm = require('node:vm')
  const fs = require('node:fs')
  const { Buffer } = globalThis
  const exit = process.reallyExit.bind(process)
  const now = performance.now.bind(performance)
  const emit = (bytes) => {
    for (let at = 0; at < bytes.length;) {
      try { at += fs.writeSync(1, bytes, at) } catch (e) { if (e.code !== 'EAGAIN') exit(1) }
    }
    exit(0)
  }

  const context = vm.createContext(vm.constants.DONT_CONTEXTIFY, { name: 'run_code', codeGeneration: { strings: false, wasm: false }, microtaskMode: 'afterEvaluate' })
  // afterEvaluate : les suites d'await s'exécutent dans l'appel, donc sous le même délai.
  const run = (script, timeout) => script.runInContext(context, { timeout: Math.max(1, Math.ceil(timeout)), displayErrors: false })
  const script = (text, filename, lineOffset = 0) => new vm.Script(text, { filename, lineOffset })
  const api = run(script(`(${job.runtime})(${JSON.stringify(JSON.stringify(job.limits))})`, 'helpers.js'), 5000)
  api('files', filesJson)
  // Reprise du contexte pour les étapes qui peuvent lancer du code du modèle ; sans intérêt pour lui.
  const hidden = '__run_code_step'
  run(script(`(api) => { Object.defineProperty(globalThis, '${hidden}', { value: api }) }`, 'helpers.js'), 1000)(api)
  const code = script(job.source, 'code.js', -1)
  const settle = script(`${hidden}('settle')`, 'helpers.js')
  const tick = script(`${hidden}('tick')`, 'helpers.js')

  lockdown(require)

  const started = now()
  const left = () => job.timeoutMs - (now() - started)
  let stopped = ''
  try {
    api('keep', run(code, left()))
    run(settle, left())
    for (let n = 0; n < 10000 && run(tick, left()); n++);
  } catch {
    // Une erreur du code reste dans sa promesse : seul un arrêt arrive jusqu'ici. L'objet reçu
    // n'est ni lu ni rendu au contexte.
    stopped = left() <= 1 ? 'timeout' : 'crash'
  }
  // Une ligne JSON courte (textes bornés, noms des fichiers), puis chaque fichier : sa taille, une
  // fin de ligne, ses octets.
  const parts = [Buffer.from(`{"stopped":"${stopped}","ms":${Math.round(now() - started)},"report":${api('collect')}}\n`, 'utf8')]
  for (let i = 0; i < job.limits.savedFiles; i++) {
    const file = api('file', i)
    if (typeof file !== 'string') break
    const bytes = Buffer.from(file.slice(1), file[0] === 'b' ? 'base64' : 'utf8')
    parts.push(Buffer.from(`${bytes.length}\n`, 'latin1'), bytes)
  }
  emit(Buffer.concat(parts))
}

const MAIN = `(() => { ${lockdown.toString()}\nreturn ${main.toString()} })()`

module.exports = { LOADER, MAIN, lockdown }
