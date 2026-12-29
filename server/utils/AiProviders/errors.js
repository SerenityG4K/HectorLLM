'use strict'

// Traduction des erreurs des fournisseurs en messages français actionnables.
// Le détail d'origine (tronqué) est toujours conservé en fin de message : il sert au
// diagnostic et aux détections en aval (ex. débordement de contexte côté moteur,
// dont l'expression régulière reconnaît « context window »).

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

const CONTEXT_RE = /context[ _-]?(length|window)|prompt (is )?too long|maximum context|too many tokens|exceeds? (the )?(maximum|available) (number of )?(input )?(tokens|context)|input token count|context_length_exceeded|reduce the length of the messages/i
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

/** Erreur HTTP traduite (le détail d'origine est ajouté en fin de message). */
function providerError({ label, model, status = null, detail = '', code = '', kind, retryAfterMs = null, cause }) {
  const k = kind || classify({ status, detail, code })
  const clean = String(detail || '').replace(/\s+/g, ' ').trim().slice(0, 400)
  const message = describe(k, { label, model, status }) + (clean ? ` Détail : ${clean}` : '')
  return new ProviderError(message, { kind: k, status, detail: clean, retryAfterMs, cause })
}

/** Échec réseau (DNS, connexion refusée, TLS, proxy…). */
function networkError({ label, url, cause }) {
  let host = ''
  let hostname = ''
  try {
    const u = new URL(url)
    host = u.host
    hostname = u.hostname
  } catch { /* noop */ }
  const reason = cause?.cause?.code || cause?.code || cause?.cause?.message || cause?.message || String(cause || '')
  // Serveur sur cette machine : Internet, proxy et pare-feu n'y sont pour rien.
  const advice = isLocalHost(hostname)
    ? 'le serveur ne répond pas sur ce port : est-il lancé ?'
    : 'vérifiez la connexion Internet, le proxy ou le pare-feu.'
  return new ProviderError(
    `Impossible de joindre ${label}${host ? ` (${host})` : ''} : ${advice} (${reason})`,
    { kind: 'network', cause },
  )
}

/** Vrai pour une adresse de cette machine (localhost, 127.x.x.x, ::1, 0.0.0.0). */
function isLocalHost(hostname) {
  const h = String(hostname || '').toLowerCase().replace(/^\[|\]$/g, '')
  return h === 'localhost' || h.endsWith('.localhost') || h === '::1' || h === '0.0.0.0' || /^127(\.\d{1,3}){3}$/.test(h) || h === '::ffff:127.0.0.1'
}

function missingKeyError(label, envKeys = []) {
  const env = envKeys.length ? ` ou définissez la variable d’environnement ${envKeys.join(' ou ')}` : ''
  return new ProviderError(`Aucune clé API pour ${label} : ajoutez-la dans Réglages › Fournisseurs${env}.`, { kind: 'auth' })
}

/** Message lisible et codes d'un corps d'erreur JSON (OpenAI, Anthropic, Gemini) ou texte brut. */
function errorBodyDetail(text) {
  let data
  try { data = JSON.parse(text) } catch { return { detail: String(text || '').trim(), code: '', retryDelayMs: null } }
  const root = Array.isArray(data) ? data[0] : data
  const e = root?.error ?? root
  if (typeof e === 'string') return { detail: e, code: '', retryDelayMs: null }
  const details = Array.isArray(e?.details) ? e.details : []
  const codes = [e?.code, e?.type, e?.status, ...details.map((d) => d?.reason)].filter((v) => typeof v === 'string' && v)
  const delay = details.find((d) => typeof d?.retryDelay === 'string')?.retryDelay
  return {
    detail: String(e?.message || root?.message || text || '').trim(),
    code: codes.join(' '),
    retryDelayMs: delay && /^\d+(\.\d+)?s$/.test(delay) ? Math.round(parseFloat(delay) * 1000) : null,
  }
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

/** Erreur traduite depuis une réponse HTTP non OK. */
async function httpError(res, { label, model }) {
  let text = ''
  try { text = await res.text() } catch { /* noop */ }
  const { detail, code, retryDelayMs } = errorBodyDetail(text)
  return providerError({ label, model, status: res.status, detail: detail || res.statusText, code, retryAfterMs: retryDelayMs ?? retryAfterHeader(res) })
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

module.exports = { ProviderError, classify, providerError, networkError, missingKeyError, errorBodyDetail, httpError, retryDelay, isLocalHost, CONTEXT_RE }
