'use strict'

// Traduction des erreurs des fournisseurs en messages français actionnables.
// Le détail d'origine (tronqué) est toujours conservé en fin de message : il sert au
// diagnostic et aux détections en aval (ex. débordement de contexte côté moteur,
// dont l'expression régulière reconnaît « context window »). Un serveur lancé par l'utilisateur
// (type et adresse donnés) a ses propres messages : voir localErrors.js.

const { localServer, classifyLocal, describeLocal, describeUnreachable, shortDetail, isLocalHost } = require('./localErrors')

class ProviderError extends Error {
  constructor(message, { kind = 'request', status = null, detail = '', retryAfterMs = null, cause } = {}) {
    super(message)
    this.name = 'ProviderError'
    this.kind = kind
    this.status = status
    this.detail = detail
    this.retryAfterMs = retryAfterMs
    if (cause) this.cause = cause
  }
}

const CONTEXT_RE = /context[ _-]?(length|window|size)|n_ctx|keep the first \d+ tokens|prompt (is )?too long|maximum context|too many tokens|exceeds? (the )?(maximum|available) (number of )?(input )?(tokens|context)|input token count|context_length_exceeded|reduce the length of the messages/i
const QUOTA_RE = /insufficient_quota|exceeded your current quota|quota (has been )?exceeded|exceeded .*quota|billing|credit balance|out of credits|payment required/i
const AUTH_RE = /api[ _-]?key (not valid|invalid|is invalid)|invalid[ _-]?(x-)?api[ _-]?key|incorrect api key|API_KEY_INVALID|authentication_error|invalid authentication/i
const OVERLOAD_RE = /overloaded|UNAVAILABLE|temporarily unavailable|over capacity/i

/** Catégorie d'une erreur HTTP : auth, permission, quota, rate, model, context, too_large, overloaded, server, request. */
function classify({ status = null, detail = '', code = '' }) {
  const text = `${code} ${detail}`
  if (CONTEXT_RE.test(text)) return 'context'
  if (status === 401 || /authentication_error|invalid_api_key/.test(code) || (status === 400 && AUTH_RE.test(text))) return 'auth'
  if (status === 402 || /billing_error|insufficient_quota/.test(code) || QUOTA_RE.test(text)) return 'quota'
  if (status === 403 || /permission_error|PERMISSION_DENIED/.test(code)) return 'permission'
  if (status === 404 || /model_not_found|not_found_error|NOT_FOUND/.test(code)) return 'model'
  if (status === 413 || /request_too_large/.test(code)) return 'too_large'
  if (status === 429 || /rate_limit/.test(code)) return 'rate'
  if (status === 529 || /overloaded_error/.test(code) || (status >= 500 && OVERLOAD_RE.test(text))) return 'overloaded'
  if (status >= 500 || /api_error|INTERNAL/.test(code)) return 'server'
  return 'request'
}

function describe(kind, { label, model, status }) {
  const http = status ? ` (HTTP ${status})` : ''
  const name = model ? `« ${model} »` : 'ce modèle'
  switch (kind) {
    case 'auth': return `${label} a refusé la clé API${http} : vérifiez-la dans Réglages › Fournisseurs (clé révoquée, mal copiée ou d’un autre compte).`
    case 'permission': return `${label} refuse l’accès${http} : la clé n’a pas les droits nécessaires (modèle, région, ou API non activée pour ce compte).`
    case 'quota': return `Quota ou crédit épuisé chez ${label}${http} : vérifiez la facturation et les limites de votre compte.`
    case 'rate': return `${label} limite le débit des requêtes${http} : patientez quelques instants puis réessayez.`
    case 'model': return `Modèle ${name} introuvable ou inaccessible chez ${label}${http} : choisissez un modèle de la liste (Réglages › Fournisseurs › Tester).`
    case 'context': return `Contexte trop long pour ${name} : la conversation dépasse la fenêtre de contexte du modèle (context window). Raccourcissez-la, compactez-la ou ouvrez une nouvelle discussion.`
    case 'too_large': return `Requête trop volumineuse pour ${label}${http} : réduisez les pièces jointes ou la longueur de l’historique.`
    case 'overloaded': return `${label} est momentanément surchargé${http} : réessayez dans un instant.`
    case 'server': return `Erreur du service ${label}${http} : réessayez dans un instant.`
    default: return `Requête refusée par ${label}${http}.`
  }
}

const UNNAMED = 'le serveur du modèle'

/**
 * Erreur HTTP traduite (le détail d'origine est ajouté en fin de message). `type` et `baseUrl`
 * font reconnaître un serveur de l'utilisateur ; `promptTokens`, `contextTokens` : tailles
 * données par le serveur quand le contexte déborde.
 */
function providerError({ label = UNNAMED, model, type, baseUrl, status = null, detail = '', code = '', kind, retryAfterMs = null, promptTokens, contextTokens, cause }) {
  const server = localServer({ type, baseUrl })
  const generic = kind || classify({ status, detail, code })
  const k = server && !kind ? classifyLocal(generic, { status, detail, code }) : generic
  const clean = String(detail || '').replace(/\s+/g, ' ').trim().slice(0, 400)
  const text = (server && describeLocal(k, { server, label, model, status, code, detail, promptTokens, contextTokens })) || describe(k, { label, model, status })
  const shown = server ? shortDetail(clean) : clean
  const message = text + (shown ? ` Détail : ${shown}` : '')
  return new ProviderError(message, { kind: k, status, detail: clean, retryAfterMs, cause })
}

/** Échec réseau (DNS, connexion refusée, TLS, proxy…). */
function networkError({ label = UNNAMED, type, url, cause }) {
  let host = ''
  let hostname = ''
  try {
    const u = new URL(url)
    host = u.host
    hostname = u.hostname
  } catch { /* noop */ }
  const timedOut = cause?.name === 'TimeoutError'
  // Le code d'une DOMException est un nombre sans intérêt ici.
  const code = [cause?.cause?.code, cause?.code].find((c) => typeof c === 'string' && c)
  const reason = code || cause?.cause?.message || cause?.message || String(cause || '')
  const server = localServer({ type, baseUrl: url })
  if (server) {
    return new ProviderError(
      `Impossible de joindre ${label}${host ? ` (${host})` : ''} : ${describeUnreachable({ server, hostname, timedOut })}${timedOut ? '' : ` (${reason})`}`,
      { kind: 'network', cause },
    )
  }
  // Serveur sur cette machine : Internet, proxy et pare-feu n'y sont pour rien.
  const advice = isLocalHost(hostname)
    ? 'le serveur ne répond pas sur ce port : est-il lancé ?'
    : 'vérifiez la connexion Internet, le proxy ou le pare-feu.'
  return new ProviderError(
    `Impossible de joindre ${label}${host ? ` (${host})` : ''} : ${advice} (${reason})`,
    { kind: 'network', cause },
  )
}

function missingKeyError(label, envKeys = []) {
  const env = envKeys.length ? ` ou définissez la variable d’environnement ${envKeys.join(' ou ')}` : ''
  return new ProviderError(`Aucune clé API pour ${label} : ajoutez-la dans Réglages › Fournisseurs${env}.`, { kind: 'auth' })
}

/** Erreur JSON recopiée dans un texte (« … failed: {"error":{…}} ») ; null s'il n'y en a pas. */
function nestedError(text) {
  const start = text.indexOf('{')
  if (start === -1) return null
  try {
    const data = JSON.parse(text.slice(start, text.lastIndexOf('}') + 1))
    return data.error || typeof data.message === 'string' ? data : null
  } catch {
    return null
  }
}

/**
 * Message lisible, codes et tailles d'un corps d'erreur : JSON (OpenAI, Anthropic, Gemini,
 * llama-server, Ollama, LM Studio, FastAPI) ou texte brut. Un serveur qui relaie son moteur met
 * parfois l'erreur JSON de celui-ci dans la sienne : c'est le message le plus profond qui compte.
 */
function errorBodyDetail(text) {
  const out = { detail: String(text || '').trim(), code: '', status: null, retryDelayMs: null, promptTokens: null, contextTokens: null }
  let data
  try { data = JSON.parse(text) } catch { data = nestedError(out.detail) }
  if (typeof data === 'string') out.detail = data.trim()
  const codes = []
  for (let depth = 0; data && typeof data === 'object' && depth < 4; depth++) {
    const root = Array.isArray(data) ? data[0] : data
    const e = root?.error ?? root
    const details = Array.isArray(e?.details) ? e.details : []
    codes.push(...[e?.code, e?.type, e?.status, ...details.map((d) => d?.reason)].filter((v) => typeof v === 'string' && v))
    out.status ??= [e?.status, e?.code].find((v) => Number.isInteger(v) && v >= 400 && v < 600) ?? null
    if (Number.isInteger(e?.n_prompt_tokens)) out.promptTokens = e.n_prompt_tokens
    if (Number.isInteger(e?.n_ctx)) out.contextTokens = e.n_ctx
    const delay = details.find((d) => typeof d?.retryDelay === 'string')?.retryDelay
    if (delay && /^\d+(\.\d+)?s$/.test(delay)) out.retryDelayMs = Math.round(parseFloat(delay) * 1000)
    // FastAPI : `detail` est un texte, ou la liste des champs refusés.
    const field = Array.isArray(root?.detail) ? root.detail[0] : null
    const refused = field?.msg ? [field.loc?.at?.(-1), field.msg].filter(Boolean).join(' : ') : root?.detail
    const message = [e, e?.message, root?.message, refused].find((v) => typeof v === 'string' && v.trim())
    if (!message) break
    out.detail = message.trim()
    data = nestedError(out.detail)
  }
  out.code = codes.join(' ')
  return out
}

/** Délai demandé par l'en-tête retry-after (secondes ou date HTTP), en ms. */
function retryAfterHeader(res) {
  const value = res?.headers?.get?.('retry-after')
  if (!value) return null
  const seconds = Number(value)
  if (Number.isFinite(seconds)) return Math.max(0, Math.round(seconds * 1000))
  const date = Date.parse(value)
  return Number.isFinite(date) ? Math.max(0, date - Date.now()) : null
}

/** Erreur traduite depuis une réponse HTTP non OK (`who` : { label, model, type, baseUrl }). */
async function httpError(res, who) {
  let text = ''
  try { text = await res.text() } catch { /* noop */ }
  const { retryDelayMs, status: _inBody, ...body } = errorBodyDetail(text)
  // Le libellé anglais du code HTTP (« Bad Request ») n'aide pas : le code est déjà dans le message.
  const detail = body.detail || (localServer(who) ? '' : res.statusText)
  return providerError({ ...who, ...body, status: res.status, detail, retryAfterMs: retryDelayMs ?? retryAfterHeader(res) })
}

/** Erreur signalée dans le flux, statut HTTP 200 déjà envoyé : texte ou objet `error`. */
function streamedError(error, who) {
  const { retryDelayMs: _late, ...body } = errorBodyDetail(typeof error === 'string' ? error : JSON.stringify(error))
  return providerError({ ...who, ...body })
}

/** Vaut-il la peine de réessayer (avant tout jeton émis) ? Délai conseillé en ms, ou null. */
function retryDelay(err, attempt) {
  if (!(err instanceof ProviderError)) return null
  const backoff = [1000, 3000, 6000][attempt] ?? 6000
  if (err.kind === 'rate' || err.kind === 'quota') {
    if (err.kind === 'quota' && err.retryAfterMs == null) return null
    const wait = err.retryAfterMs ?? backoff
    return wait <= 15000 ? wait : null
  }
  if (['overloaded', 'server'].includes(err.kind) && err.status !== 501) return err.retryAfterMs != null && err.retryAfterMs <= 15000 ? err.retryAfterMs : backoff
  return null
}

module.exports = { ProviderError, classify, providerError, networkError, missingKeyError, errorBodyDetail, httpError, streamedError, retryDelay, isLocalHost, CONTEXT_RE }
