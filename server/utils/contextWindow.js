'use strict'

// Taille de la fenêtre de contexte d'un modèle, demandée au serveur qui le sert. Une seule
// mémoire pour le moteur d'Hector Code, les routes et les deux compteurs de jetons.
//
// Un serveur local (LM Studio, llama.cpp, Ollama) fixe la fenêtre au chargement : l'utilisateur
// peut recharger le même modèle avec une autre à tout moment. Gardée cinq ou dix minutes,
// l'ancienne restait affichée (8k au lieu de 128k, 29 déc. 2026) et déclenchait des résumés
// bien trop tôt.
// Chaque fournisseur dit donc combien de temps sa réponse vaut (`contextTtl`), et s'il charge
// ses modèles lui-même (`loadsModels` : fenêtre inconnue tant que le modèle n'est pas chargé).

/** Fenêtre supposée quand le serveur ne la dit pas. */
const DEFAULT_CONTEXT = 32768
/** Durée d'une réponse « inconnue » : un serveur éteint met du temps à répondre qu'il l'est. */
const UNKNOWN_MS = 30 * 1000
/** Un fournisseur qui ne précise rien : la fenêtre est propre au modèle. */
const FIXED_MS = 10 * 60 * 1000
/** Attente maximale d'une lecture (au-delà : la dernière valeur lue). */
const TIMEOUT_MS = 3000

// clé → { at, value (null : inconnue), last (dernière connue), pending (lecture en cours) }
const entries = new Map()

function entryOf(provider, model) {
  const key = `${provider?.constructor?.type || ''}|${provider?.baseUrl || ''}|${model || ''}`
  let e = entries.get(key)
  if (!e) entries.set(key, (e = { at: 0, value: null, last: null, pending: null }))
  return e
}

async function ask(provider, model, e) {
  let value = null
  try {
    value = await provider?.getContextLength?.(model)
  } catch { /* inconnue */ }
  value = Number.isFinite(value) && value > 0 ? Math.floor(value) : null
  Object.assign(e, { at: Date.now(), value, pending: null, ...(value ? { last: value } : {}) })
  return value
}

/**
 * Fenêtre du modèle d'après son serveur, ou null si elle est inconnue (modèle pas chargé,
 * serveur éteint ou qui ne la dit pas).
 * @param {{ fresh?: boolean, timeoutMs?: number }} [opts]  fresh : redemandée au serveur même
 *   si la dernière réponse est récente.
 */
async function read(provider, model, { fresh = false, timeoutMs = TIMEOUT_MS } = {}) {
  const e = entryOf(provider, model)
  if (!fresh && e.at && Date.now() - e.at < (e.value ? provider?.contextTtl ?? FIXED_MS : UNKNOWN_MS)) return e.value
  e.pending ||= ask(provider, model, e)
  let timer
  const late = new Promise((resolve) => { timer = setTimeout(() => resolve(e.value), timeoutMs) })
  try {
    return await Promise.race([e.pending, late])
  } finally {
    clearTimeout(timer)
  }
}

/**
 * Fenêtre avec laquelle travailler : { value, known }. Inconnue : la dernière lue pour ce modèle
 * (LM Studio l'a déchargé après une pause), sinon DEFAULT_CONTEXT, et `known` est faux.
 */
async function resolve(provider, model, opts) {
  const value = await read(provider, model, opts)
  return { value: value ?? entryOf(provider, model).last ?? DEFAULT_CONTEXT, known: value !== null }
}

/**
 * Fenêtre à montrer, ou null : une limite supposée ne s'affiche pas quand le serveur donnera la
 * vraie au chargement. S'il ne la dit jamais, c'est celle dont le moteur se sert.
 */
async function shown(provider, model, opts) {
  return (await read(provider, model, opts)) ?? (provider?.loadsModels ? null : DEFAULT_CONTEXT)
}

module.exports = { read, resolve, shown, DEFAULT_CONTEXT }
