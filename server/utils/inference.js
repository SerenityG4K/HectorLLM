'use strict'

// Paramètres d'inférence (échantillonnage, longueur) envoyés aux modèles.
//
// Principe (consigne de l'utilisateur) : HectorLLM n'intervient PAS dans l'inférence
// par défaut. Aucune température, aucun top_p, aucune limite de longueur n'est envoyé :
// ce sont les réglages du modèle dans LM Studio / Ollama (ou les défauts de l'API
// cloud) qui s'appliquent — chat, Hector Code, titres, compaction, agent mémoire.
//
// Deux régimes (Réglages · Fournisseurs & modèle) :
//   - 'server' (défaut) : rien n'est envoyé ;
//   - 'app'             : seules les valeurs que l'utilisateur a renseignées sont
//                         envoyées (champ vide = non envoyé), partout à l'identique.
// Aucune valeur « technique » n'est ajoutée par le code (pas de température spéciale
// pour les titres ou la compaction, pas de relance à température plus haute).
// Chaque fournisseur ne transmet que ce qu'il sait appliquer (voir utils/AiProviders).

const PARAMS = {
  temperature: { min: 0, max: 2, integer: false },
  topP: { min: 0, max: 1, integer: false },
  topK: { min: 1, max: 1000, integer: true },
  minP: { min: 0, max: 1, integer: false },
  repeatPenalty: { min: 0.5, max: 2, integer: false },
  maxTokens: { min: 1, max: 1000000, integer: true },
}

function generationDefaults() {
  return { managedBy: 'server', temperature: null, topP: null, topK: null, minP: null, repeatPenalty: null, maxTokens: null }
}

/** Vrai si les paramètres sont laissés au serveur du modèle (cas par défaut). */
function isServerManaged(settings) {
  return (settings?.generation?.managedBy ?? 'server') !== 'app'
}

function clean(options) {
  const out = {}
  for (const [key, value] of Object.entries(options)) {
    if (value !== null && value !== undefined && value !== '') out[key] = value
  }
  return out
}

/**
 * Options d'inférence de TOUTE génération (conversation, Hector Code, titre, compaction…).
 * @param {object} settings  réglages applicatifs
 * @param {{ temperature?: number|null }} [override]  surcharge explicite de l'utilisateur
 *        (ex. température propre à Hector Code), prise en compte seulement en régime 'app'
 * @returns {object} { temperature?, topP?, topK?, minP?, repeatPenalty?, maxTokens? } — {} par défaut
 */
function inferenceOptions(settings, override = {}) {
  if (isServerManaged(settings)) return {}
  const g = { ...generationDefaults(), ...(settings?.generation || {}) }
  const picked = {}
  for (const key of Object.keys(PARAMS)) picked[key] = g[key]
  if (override.temperature !== null && override.temperature !== undefined) picked.temperature = override.temperature
  return clean(picked)
}

/** Lève une erreur en français si le patch `generation` est invalide. */
function validateGeneration(value) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Paramètres d’inférence invalides.')
  for (const [key, v] of Object.entries(value)) {
    if (key === 'managedBy') {
      if (!['app', 'server'].includes(v)) throw new Error('Gestion des paramètres inconnue (app ou server).')
      continue
    }
    const spec = PARAMS[key]
    if (!spec) throw new Error(`Paramètre d’inférence inconnu : ${key}`)
    if (v === null) continue
    if (typeof v !== 'number' || !Number.isFinite(v) || v < spec.min || v > spec.max || (spec.integer && !Number.isInteger(v))) {
      throw new Error(`${key} doit être ${spec.integer ? 'un entier ' : 'un nombre '}compris entre ${spec.min} et ${spec.max} (ou vide).`)
    }
  }
}

module.exports = { PARAMS, generationDefaults, isServerManaged, inferenceOptions, validateGeneration }
