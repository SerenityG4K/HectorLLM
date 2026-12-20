'use strict'

// Ce que LM Studio règle lui-même pour le raisonnement d'un modèle (arguments côté serveur).
//
// 1. Options de raisonnement : API native `GET <origine>/api/v1/models` →
//    `capabilities.reasoning = { allowed_options: ['off', 'low', …, 'on'], default }`. Sur
//    /v1/chat/completions, LM Studio traduit `reasoning_effort` vers ces options (constaté
//    en déc. 2026 : `none` coupe la réflexion ; sur un modèle off/on, toute autre valeur
//    l'active ; `off`/`on` y sont refusés, `reasoning` et `chat_template_kwargs` ignorés).
//
// 2. Preserve Thinking : réglage du modèle dans LM Studio, transmis au gabarit Jinja
//    (`preserve_thinking`). Il ne se règle pas par requête, et LM Studio recolle dans le
//    contenu le raisonnement qu'un client renvoie (derrière un bloc <think> vide) : le
//    gabarit ne peut donc pas l'appliquer à ce qu'Hector envoie. Hector lit ce réglage et
//    l'applique lui-même : vrai → tout le raisonnement de la session est renvoyé ; faux →
//    seulement celui du tour en cours (comme le gabarit). Ordre de lecture :
//      a. valeur de l'utilisateur : `.internal/user-concrete-model-default-config/<modèle>.json`
//         (champ `ext.virtualModel.customField.<…>.preserveThinking`) ;
//      b. valeur par défaut du model.yaml du Hub (`hub/models/<modèle>/model.yaml`) ;
//      c. valeur par défaut du gabarit (`preserve_thinking | default(true)`, `preserve_thinking
//         is undefined or …` : vrai), lu dans `.internal/model-index-cache.json`.
//    Seulement pour un LM Studio local : dossier `~/.lmstudio` (ou celui de
//    `~/.lmstudio-home-pointer` ; `HECTOR_LMSTUDIO_HOME` pour les tests).

const fs = require('fs')
const os = require('os')
const path = require('path')

const TTL_MS = 5000
const FETCH_TIMEOUT_MS = 3000
const memo = new Map()

function remember(key, compute) {
  const hit = memo.get(key)
  if (hit && Date.now() - hit.at < TTL_MS) return hit.value
  const value = compute()
  memo.set(key, { at: Date.now(), value })
  return value
}

/** Oublie les lectures mises en cache (tests). */
function clearCache() {
  memo.clear()
}

/** Origine (sans /v1) d'une baseUrl LM Studio. */
function originOf(baseUrl) {
  return String(baseUrl || '').replace(/\/+$/, '').replace(/\/v1$/, '')
}

function isLocal(baseUrl) {
  try {
    const host = new URL(baseUrl).hostname.replace(/^\[|\]$/g, '').toLowerCase()
    return host === 'localhost' || host === '::1' || /^127\./.test(host)
  } catch {
    return false
  }
}

/**
 * Dossier de LM Studio sur cette machine, ou null. Sous `node --test`, jamais l'installation
 * réelle : seulement le dossier de `HECTOR_LMSTUDIO_HOME` (tests reproductibles).
 */
function lmstudioHome() {
  if (process.env.HECTOR_LMSTUDIO_HOME) return process.env.HECTOR_LMSTUDIO_HOME
  if (process.env.NODE_TEST_CONTEXT) return null
  try {
    const pointed = fs.readFileSync(path.join(os.homedir(), '.lmstudio-home-pointer'), 'utf8').trim()
    if (pointed) return pointed
  } catch {
    /* pas de pointeur : dossier par défaut */
  }
  return path.join(os.homedir(), '.lmstudio')
}

function readJson(file) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'))
  } catch {
    return null
  }
}

function readText(file) {
  try {
    return fs.readFileSync(file, 'utf8')
  } catch {
    return null
  }
}

/** Identifiant de modèle utilisable dans un chemin (sans variante `@…`), ou null. */
function safeKey(model) {
  const key = String(model || '').trim().split('@')[0]
  if (!key || !/^[A-Za-z0-9._\-/]+$/.test(key)) return null
  if (key.split('/').some((part) => !part || part === '.' || part === '..')) return null
  return key
}

// --- Options de raisonnement (API native) ---------------------------------------------

/** Entrée de `/api/v1/models` pour ce modèle (clé, instance chargée ou variante). */
function findModel(list, model) {
  const id = String(model || '')
  const lower = id.toLowerCase()
  return (list || []).find((m) => {
    if (!m || typeof m !== 'object') return false
    const key = String(m.key || '').toLowerCase()
    if (key && (key === lower || lower.startsWith(`${key}@`) || lower.startsWith(`${key}:`))) return true
    if ((m.loaded_instances || []).some((i) => String(i?.id || '').toLowerCase() === lower)) return true
    return (m.variants || []).some((v) => String(v).toLowerCase() === lower)
  }) || null
}

/**
 * Ce que LM Studio annonce pour le raisonnement de ce modèle :
 * `{ supported, options: ['off', …], default }`, ou null (serveur ancien, injoignable,
 * modèle inconnu).
 */
async function reasoningOf(baseUrl, model, headers = {}) {
  const origin = originOf(baseUrl)
  let data
  try {
    const res = await fetch(`${origin}/api/v1/models`, { headers, signal: AbortSignal.timeout(FETCH_TIMEOUT_MS) })
    if (!res.ok) return null
    data = await res.json()
  } catch {
    return null
  }
  const m = findModel(data?.models, model)
  if (!m) return null
  const r = m.capabilities?.reasoning
  if (!r || typeof r !== 'object') return { supported: false, options: [], default: null }
  const options = Array.isArray(r.allowed_options) ? r.allowed_options.filter((o) => typeof o === 'string' && o) : []
  return { supported: options.length > 0, options, default: typeof r.default === 'string' ? r.default : null }
}

// --- Preserve Thinking ---------------------------------------------------------------

/** Champ personnalisé preserveThinking d'un fichier de config de LM Studio (booléen ou null). */
function configValue(config) {
  const fields = config?.operation?.fields
  if (!Array.isArray(fields)) return null
  for (const f of fields) {
    if (typeof f?.key !== 'string' || !/^ext\.virtualModel\.customField\..+\.preserveThinking$/.test(f.key)) continue
    const v = f.value && typeof f.value === 'object' && 'value' in f.value ? f.value.value : f.value
    if (typeof v === 'boolean') return v
  }
  return null
}

/** Valeur par défaut du champ preserveThinking d'un model.yaml (booléen ou null). */
function yamlDefault(text) {
  if (typeof text !== 'string') return null
  const block = /-\s*key:\s*["']?preserveThinking["']?\s*\n([\s\S]*?)(?=\n\s*-\s*key:|\n\S|$)/.exec(text)
  if (!block) return null
  const v = /defaultValue:\s*["']?(true|false)["']?/i.exec(block[1])
  return v ? v[1].toLowerCase() === 'true' : null
}

/** Valeur que le gabarit prend quand preserve_thinking n'est pas fourni (booléen ou null). */
function templateDefault(template) {
  if (typeof template !== 'string' || !/preserve_thinking/.test(template)) return null
  const d = /preserve_thinking\s*\|\s*default\(\s*(true|false|True|False)\s*\)/.exec(template)
  if (d) return d[1].toLowerCase() === 'true'
  if (/preserve_thinking\s+is\s+undefined\s+or\s+preserve_thinking\s+is\s+true/.test(template)) return true
  if (/preserve_thinking\s+is\s+defined\s+and\s+preserve_thinking\s+is\s+true/.test(template)) return false
  return null
}

/** Entrée de l'index des modèles de LM Studio pour cet identifiant. */
function indexEntry(index, model) {
  const lower = String(model || '').toLowerCase()
  const key = (safeKey(model) || '').toLowerCase()
  const models = Array.isArray(index?.models) ? index.models : []
  const ids = (e) => [e.indexedModelIdentifier, e.defaultIdentifier, ...(Array.isArray(e.autoIdentifiers) ? e.autoIdentifiers : [])]
    .filter((v) => typeof v === 'string')
    .map((v) => v.toLowerCase())
  // Le modèle virtuel du Hub (clé exacte) d'abord, puis ses fichiers concrets.
  return models.find((e) => ids(e).includes(lower))
    || models.find((e) => ids(e).includes(key))
    || models.find((e) => typeof e?.indexedModelIdentifier === 'string' && e.indexedModelIdentifier.toLowerCase().startsWith(`${key}@`))
    || null
}

/**
 * Gabarit d'un fichier GGUF absent de l'index (cache des métadonnées de LM Studio) : le seul
 * fichier dont le nom commence par le nom du modèle (« ternary-bonsai-2-27b » →
 * « Ternary-Bonsai-2-27B-Q2_0.gguf »), sinon null.
 */
function cachedTemplate(meta, model) {
  const name = (safeKey(model) || '').split('/').pop().toLowerCase()
  const map = Array.isArray(meta?.json?.map) ? meta.json.map : []
  if (!name) return null
  const hits = map.filter(([p, v]) => {
    const base = String(p).split(/[\\/]/).pop().toLowerCase()
    return (base.startsWith(`${name}-`) || base.startsWith(`${name}.`)) && typeof v?.metadata?.chatTemplate === 'string'
  })
  return hits.length === 1 ? hits[0][1].metadata.chatTemplate : null
}

/**
 * Preserve Thinking de ce modèle dans LM Studio :
 * `{ value: true|false|null, source: 'user'|'model'|'template'|null, configurable }`.
 * `configurable` : LM Studio propose ce réglage pour ce modèle (champ du model.yaml).
 */
function preserveOf(baseUrl, model) {
  if (!isLocal(baseUrl)) return { value: null, source: null, configurable: false, remote: true }
  const key = safeKey(model)
  const home = lmstudioHome()
  if (!key || !home) return { value: null, source: null, configurable: false }
  return remember(`preserve:${home}:${model}`, () => {
    const internal = path.join(home, '.internal')
    const index = readJson(path.join(internal, 'model-index-cache.json'))
    const entry = indexEntry(index, model)
    const yaml = readText(path.join(home, 'hub', 'models', ...key.split('/'), 'model.yaml'))
    const configurable = yamlDefault(yaml) !== null

    // a. Valeur de l'utilisateur (modèle virtuel, puis fichier concret).
    const configs = [key]
    if (typeof entry?.indexedModelIdentifier === 'string' && !entry.indexedModelIdentifier.includes('@')) configs.push(entry.indexedModelIdentifier)
    for (const c of configs) {
      const id = safeKey(c)
      if (!id) continue
      const v = configValue(readJson(path.join(internal, 'user-concrete-model-default-config', ...`${id}.json`.split('/'))))
      if (v !== null) return { value: v, source: 'user', configurable: true }
    }
    // b. Valeur par défaut du model.yaml.
    const d = yamlDefault(yaml)
    if (d !== null) return { value: d, source: 'model', configurable: true }
    // c. Valeur par défaut du gabarit.
    const template = entry?.metadata?.gguf?.chatTemplate ?? (entry ? null : cachedTemplate(readJson(path.join(internal, 'gguf-metadata-cache.json')), model))
    const t = templateDefault(template)
    if (t !== null) return { value: t, source: 'template', configurable }
    return { value: null, source: null, configurable }
  })
}

module.exports = {
  originOf,
  isLocal,
  lmstudioHome,
  findModel,
  reasoningOf,
  configValue,
  yamlDefault,
  templateDefault,
  indexEntry,
  cachedTemplate,
  preserveOf,
  clearCache,
}
