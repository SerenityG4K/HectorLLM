'use strict'

// Taille d'un modèle et choix de la version des prompts système (petit ou gros modèle).
//
// Les prompts du Chat et d'Hector Code existent en deux versions :
//   - « small » : écrite pour les modèles locaux de 4B à 35B (consignes explicites, pas-à-pas,
//     seuils, exemples d'appels) ;
//   - « large » : pour les modèles qui n'ont pas besoin de ce mode d'emploi (principes et
//     informations utiles, sans seuils ni marche à suivre imposée).
// Un modèle servi par une API cloud est toujours « large ». Un modèle local l'est à partir de
// LARGE_MIN_PARAMS milliards de paramètres au total, MoE compris (gpt-oss-120b, GLM-4.5-Air
// 106B le sont ; Qwen4 35B-A3B ne l'est pas). Taille inconnue : « small », la formulation
// historique des modèles locaux (un gros modèle s'accommode des consignes en trop ; un petit
// laissé sans repères travaille mal).
//
// Sources de la taille, de la plus sûre à la moins sûre :
//   - le nombre exact annoncé par le serveur (Ollama : general.parameter_count de /api/show ;
//     llama.cpp, ou serveur compatible OpenAI local : meta.n_params de /models) ;
//   - la taille annoncée en texte (LM Studio : params_string de /api/v1/models ; Ollama :
//     details.parameter_size) ;
//   - le nom du modèle (« Qwen4 35B A3B », « gpt-oss-120b », « mixtral-8x7b »).
// LM Studio annonce parfois une taille absurde (« 256x23B » pour un 35B, vu en déc. 2026) :
// au-delà de MAX_PLAUSIBLE, la valeur est écartée au profit de la source suivante.

const LARGE_MIN_PARAMS = 70 // milliards de paramètres (total)
const MAX_PLAUSIBLE = 2000 // milliards : au-delà, métadonnée fausse
const CACHE_TTL = 10 * 60 * 1000
const MISS_TTL = 60 * 1000 // taille introuvable : redemandée au bout d'une minute
const LOOKUP_TIMEOUT = 3000

const PROFILES = ['small', 'large']
const UNIT = { m: 0.001, b: 1, t: 1000 }

const cache = new Map()

function resetModelSizeCache() {
  cache.clear()
}

function plausible(n) {
  return Number.isFinite(n) && n > 0 && n <= MAX_PLAUSIBLE
}

/** Arrondi lisible (35, 7.6, 0.5) : les tailles viennent de textes ou de comptes exacts. */
function round(n) {
  return n >= 10 ? Math.round(n) : Math.round(n * 10) / 10
}

/**
 * Taille écrite dans un texte (nom de modèle, « 35B », « 8.0B », « 567M », « 8x7B »), en
 * milliards : { total, active? } ou null. « A3B » (MoE) donne les paramètres actifs ; une taille
 * collée à une lettre (« q4 », « e4b », « qwen4 ») n'en est pas une. Plusieurs tailles : la plus
 * grande (« qwen2.5-7b-instruct-1m » → 7, pas 1M).
 */
function parseParams(text) {
  const s = String(text ?? '').toLowerCase()
  if (!s) return null
  let total = 0
  for (const m of s.matchAll(/(?<![a-z0-9.])(\d+(?:\.\d+)?)\s?([mbt])(?![a-z0-9])/g)) {
    const n = Number(m[1]) * UNIT[m[2]]
    if (plausible(n) && n > total) total = n
  }
  if (!total) {
    // Experts × taille d'un expert (Mixtral 8x7B : borne haute, les couches communes comptent une fois).
    for (const m of s.matchAll(/(?<![a-z0-9.])(\d+)\s?x\s?(\d+(?:\.\d+)?)([mbt])(?![a-z0-9])/g)) {
      const n = Number(m[1]) * Number(m[2]) * UNIT[m[3]]
      if (plausible(n) && n > total) total = n
    }
  }
  if (!total) return null
  const out = { total: round(total) }
  const act = /(?<![a-z0-9])a(\d+(?:\.\d+)?)b(?![a-z0-9])/.exec(s)
  if (act && Number(act[1]) > 0 && Number(act[1]) < total) out.active = round(Number(act[1]))
  return out
}

/**
 * Taille d'après plusieurs sources, de la plus sûre à la moins sûre : un nombre exact de
 * paramètres (`exact`), puis des textes (`texts`, dans l'ordre). Les paramètres actifs d'un MoE
 * viennent du premier texte qui les donne. { total, active?, source } ou null.
 */
function sizeFrom({ exact = null, texts = [], source = 'name' } = {}) {
  const parsed = texts.map((t) => (t == null || t === '' ? null : parseParams(t)))
  const active = parsed.find((p) => p && p.active)?.active
  let out = null
  const n = Number(exact) / 1e9
  if (plausible(n)) out = { total: round(n), source: 'server' }
  else {
    const i = parsed.findIndex(Boolean)
    if (i >= 0) out = { total: parsed[i].total, source: i === 0 ? source : 'name' }
  }
  if (!out) return null
  if (active && active < out.total) out.active = active
  return out
}

/** Version des prompts : 'large' pour un modèle cloud ou un gros modèle local, sinon 'small'. */
function profileFor({ isLocal, size } = {}) {
  if (isLocal === false) return 'large'
  return size && size.total >= LARGE_MIN_PARAMS ? 'large' : 'small'
}

function withTimeout(promise, ms) {
  let timer
  return Promise.race([
    promise,
    new Promise((resolve) => { timer = setTimeout(() => resolve(null), ms) }),
  ]).finally(() => clearTimeout(timer))
}

/**
 * Taille du modèle d'un fournisseur (mise en cache) : getModelSize() du fournisseur s'il sait
 * la lire, sinon le nom du modèle. Ne lève jamais ; null si introuvable.
 */
async function resolveModelSize(provider, model) {
  const name = model || provider?.model || ''
  const key = `${provider?.constructor?.type || ''}|${provider?.baseUrl || ''}|${name}`
  const hit = cache.get(key)
  if (hit && Date.now() - hit.at < (hit.value ? CACHE_TTL : MISS_TTL)) return hit.value
  let value = null
  try {
    if (typeof provider?.getModelSize === 'function') value = await withTimeout(provider.getModelSize(name), LOOKUP_TIMEOUT)
  } catch {
    value = null
  }
  if (!value || !plausible(value.total)) value = sizeFrom({ texts: [name] })
  cache.set(key, { at: Date.now(), value })
  return value
}

/**
 * Version des prompts pour ce modèle : { profile, size }. Un fournisseur cloud n'est pas
 * interrogé (toujours 'large').
 * @param {{ provider?, model?: string, isLocal?: boolean|null }} o
 */
async function resolveProfile({ provider, model, isLocal } = {}) {
  if (isLocal === false) return { profile: 'large', size: null }
  const size = await resolveModelSize(provider, model)
  return { profile: profileFor({ isLocal, size }), size }
}

/**
 * Réglage `promptProfile` (réglages applicatifs, Chat et Hector Code) :
 *   - 'small' (défaut depuis le 18 déc. 2026, décision de l'utilisateur) : la version détaillée
 *     des prompts, des descriptions d'outils, des indices et des rappels, pour TOUS les modèles ;
 *   - 'auto' : le choix d'après la taille (petit sous 70B ou taille inconnue, gros pour le cloud
 *     et à partir de 70B : resolveProfile) ;
 *   - 'large' : la version courte pour tous les modèles.
 */
const PROFILE_SETTINGS = ['small', 'auto', 'large']
const DEFAULT_PROFILE_SETTING = 'small'

function profileSetting(settings) {
  const v = settings && settings.promptProfile
  return PROFILE_SETTINGS.includes(v) ? v : DEFAULT_PROFILE_SETTING
}

/**
 * Version des prompts d'après le réglage : { profile, size, setting }. La taille n'est lue
 * (serveur du modèle, puis nom) qu'en mode 'auto'.
 */
async function chooseProfile({ settings, provider, model, isLocal } = {}) {
  const setting = profileSetting(settings)
  if (setting !== 'auto') return { profile: setting, size: null, setting }
  const { profile, size } = await resolveProfile({ provider, model, isLocal })
  return { profile, size, setting }
}

/** Texte court pour l'interface : « 35B (3B actifs) », '' si inconnue. */
function describeSize(size) {
  if (!size || !size.total) return ''
  return `${size.total}B${size.active ? ` (${size.active}B actifs)` : ''}`
}

module.exports = {
  LARGE_MIN_PARAMS,
  PROFILES,
  parseParams,
  sizeFrom,
  profileFor,
  resolveModelSize,
  resolveProfile,
  PROFILE_SETTINGS,
  DEFAULT_PROFILE_SETTING,
  profileSetting,
  chooseProfile,
  describeSize,
  resetModelSizeCache,
}
