'use strict'

// Utilitaires HTTP/streaming partagés par les classes de providers.
// Le main process d'Electron (Node 18+) fournit `fetch` et les Web Streams
// globalement — aucune dépendance HTTP externe.

const { networkError, httpError } = require('./errors')

// --- Délai sans données des requêtes au modèle ------------------------------------------------
// Le fetch de Node (undici) abandonne une requête qui ne reçoit rien pendant 300 s, en
// attendant les en-têtes comme entre deux morceaux du corps (« terminated »). Un long prompt
// traité sur un GPU chargé n'envoie rien avant son premier jeton : les requêtes au modèle
// passent par un répartiteur qui attend 1000 s.

const MODEL_IDLE_TIMEOUT_MS = 1000 * 1000
const GLOBAL_DISPATCHER = Symbol.for('undici.globalDispatcher.1')
const TIMEOUT_CODES = new Set(['UND_ERR_BODY_TIMEOUT', 'UND_ERR_HEADERS_TIMEOUT'])
let idleTimeoutMs = MODEL_IDLE_TIMEOUT_MS
let dispatcherPromise = null

/**
 * Répartiteur undici de Node avec le délai des requêtes au modèle ; undefined (répartiteur
 * par défaut) s'il ne peut être créé ou si un autre répartiteur global est installé
 * (mandataire, NODE_USE_ENV_PROXY), pour ne jamais le contourner.
 */
function modelDispatcher() {
  if (!dispatcherPromise) {
    dispatcherPromise = (async () => {
      // L'undici intégré à Node se charge au premier fetch et installe alors son répartiteur
      // global : sa classe Agent n'est accessible que par lui. Une adresse sans schéma connu
      // le charge sans aucune connexion.
      if (!globalThis[GLOBAL_DISPATCHER]) await fetch('hector-init:').catch(() => {})
      const Agent = globalThis[GLOBAL_DISPATCHER]?.constructor
      if (typeof Agent !== 'function' || Agent.name !== 'Agent') return undefined
      return new Agent({ headersTimeout: idleTimeoutMs, bodyTimeout: idleTimeoutMs })
    })().catch(() => undefined)
  }
  return dispatcherPromise
}

/**
 * Un texte coupé au milieu d'un émoji laisse un demi-caractère, que JSON.stringify écrit « \ud83d ».
 * Les serveurs de modèles écrits hors de JavaScript refusent alors toute la requête, et la session
 * avec : il devient « � ». (Un émoji entier est écrit tel quel, jamais échappé.)
 */
const wholeText = (body) => (typeof body === 'string' && body.includes('\\ud') ? body.replace(/\\(?:u(d[89a-f][0-9a-f]{2})|[^])/g, (m, half) => (half ? '\\ufffd' : m)) : body)

/** Options de fetch pour une requête au modèle (avec le répartiteur s'il existe). */
async function modelFetchInit(init) {
  if (init?.body) init = { ...init, body: wholeText(init.body) }
  const dispatcher = await modelDispatcher()
  return dispatcher ? { ...init, dispatcher } : init
}

/** Change le délai (tests) ; le répartiteur suivant l'applique. */
function setModelIdleTimeout(ms) {
  idleTimeoutMs = ms > 0 ? ms : MODEL_IDLE_TIMEOUT_MS
  const previous = dispatcherPromise
  dispatcherPromise = null
  previous?.then((d) => d?.close?.()).catch(() => {})
}

/** L'erreur vient-elle du délai sans données (en-têtes ou corps) ? */
function isIdleTimeout(err) {
  return [err?.code, err?.cause?.code, err?.cause?.cause?.code].some((c) => TIMEOUT_CODES.has(c))
}

/** Erreur lisible pour un délai dépassé : `who` = nom du fournisseur. */
function idleTimeoutError(who, cause) {
  const seconds = Math.round(idleTimeoutMs / 1000)
  const err = new Error(`${who || 'Le serveur du modèle'} n’a rien envoyé pendant ${seconds} s : requête abandonnée. Le prompt est peut-être très long, ou le serveur est occupé par une autre requête ; réessayez quand il est libre.`)
  err.kind = 'timeout'
  if (cause) err.cause = cause
  return err
}

// --- Connexion coupée en cours de réponse ------------------------------------------------------
// Le serveur du modèle qui s'arrête net (moteur planté, mémoire GPU pleine, modèle déchargé)
// ferme la connexion : undici lève alors « terminated » (cause : « other side closed »).

const DROP_CODES = new Set(['UND_ERR_SOCKET', 'UND_ERR_CLOSED', 'ECONNRESET', 'EPIPE', 'ECONNABORTED'])

/** L'erreur vient-elle d'une connexion fermée par le serveur pendant la réponse ? */
function isConnectionDrop(err) {
  if (!err || err.kind === 'dropped') return !!err
  const chain = [err, err.cause, err.cause?.cause]
  if (chain.some((e) => e && DROP_CODES.has(e.code))) return true
  return chain.some((e) => e && /^terminated$|other side closed|socket hang up/i.test(String(e.message || '')))
}

/** Erreur lisible pour une réponse coupée par le serveur du modèle (`kind: 'dropped'`). */
function droppedError(cause) {
  const reason = cause ? String(cause.cause?.message || cause.message || cause).slice(0, 200) : ''
  const err = new Error(`Le serveur du modèle a coupé la connexion pendant la réponse (modèle arrêté, planté ou rechargé ?)${reason ? ` (${reason})` : ''}.`)
  err.kind = 'dropped'
  if (cause) err.cause = cause
  return err
}

/**
 * Requête au serveur du modèle ; un échec lève une erreur traduite (errors.js).
 * @param {{ label?: string, model?: string|null, type?: string, baseUrl?: string }} [who]  serveur interrogé
 */
async function fetchOrThrow(url, init, who = {}) {
  let res
  try {
    res = await fetch(url, await modelFetchInit(init))
  } catch (err) {
    if (init?.signal?.aborted) throw init.signal.reason ?? err
    if (isIdleTimeout(err)) throw idleTimeoutError(who.label, err)
    throw networkError({ ...who, url, cause: err })
  }
  if (!res.ok) throw await httpError(res, who)
  return res
}

/**
 * Itère ligne par ligne sur un corps de réponse en streaming, en gérant le
 * découpage partiel des chunks (une ligne peut être à cheval sur deux chunks).
 */
async function* iterateLines(res, signal) {
  const reader = res.body.getReader()
  const decoder = new TextDecoder()
  let buffer = ''
  try {
    while (true) {
      if (signal?.aborted) break
      let chunk
      try {
        chunk = await reader.read()
      } catch (err) {
        if (isIdleTimeout(err) && !signal?.aborted) throw idleTimeoutError(null, err)
        if (!signal?.aborted && isConnectionDrop(err)) throw droppedError(err)
        throw err
      }
      const { done, value } = chunk
      if (done) break
      buffer += decoder.decode(value, { stream: true })
      let idx
      while ((idx = buffer.indexOf('\n')) !== -1) {
        const line = buffer.slice(0, idx)
        buffer = buffer.slice(idx + 1)
        yield line
      }
    }
    if (buffer.length > 0) yield buffer
  } finally {
    try {
      await reader.cancel()
    } catch {
      /* noop */
    }
  }
}

/**
 * Événements Server-Sent Events complets : { event, data } (lignes `data:` multiples
 * jointes par '\n', commentaires ignorés, fins de ligne CRLF tolérées).
 */
async function* iterateSSE(res, signal) {
  let event = null
  let data = []
  for await (const raw of iterateLines(res, signal)) {
    const line = raw.endsWith('\r') ? raw.slice(0, -1) : raw
    if (line === '') {
      if (data.length) yield { event, data: data.join('\n') }
      event = null
      data = []
      continue
    }
    if (line.startsWith(':')) continue
    const idx = line.indexOf(':')
    const field = idx === -1 ? line : line.slice(0, idx)
    let value = idx === -1 ? '' : line.slice(idx + 1)
    if (value.startsWith(' ')) value = value.slice(1)
    if (field === 'data') data.push(value)
    else if (field === 'event') event = value
  }
  if (data.length) yield { event, data: data.join('\n') }
}

/** Attente interruptible (rejette avec la raison du signal s'il est aborté). */
function sleep(ms, signal) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(signal.reason)
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort)
      resolve()
    }, Math.max(0, ms))
    const onAbort = () => {
      clearTimeout(timer)
      reject(signal.reason)
    }
    signal?.addEventListener('abort', onAbort, { once: true })
  })
}

/** Flux terminé sans sa marque de fin : réponse coupée (`kind: 'dropped'`). */
function streamCutError() {
  const err = new Error('Le flux du modèle a été interrompu avant sa fin.')
  err.kind = 'dropped'
  return err
}

module.exports = { fetchOrThrow, iterateLines, iterateSSE, sleep, modelFetchInit, modelDispatcher, setModelIdleTimeout, isIdleTimeout, idleTimeoutError, isConnectionDrop, droppedError, streamCutError, MODEL_IDLE_TIMEOUT_MS }
