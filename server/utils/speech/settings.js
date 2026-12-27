'use strict'

// Réglage « speech » (models/setting.js) : modèle choisi et langue de la dictée.
//   model    identifiant du catalogue, ou null = le premier modèle installé
//   language 'auto' ou code de langue ('fr', 'en'…)

const { MODEL_IDS } = require('./catalogue')

/** Langues que whisper.cpp accepte (un code inconnu l'arrête) ; Parakeet reconnaît seul la sienne. */
const LANGUAGES = new Set((
  'en zh de es ru ko fr ja pt tr pl ca nl ar sv it id hi fi vi he uk el ms cs ro da hu ta no th ur hr bg lt la mi ml cy sk te fa '
  + 'lv bn sr az sl kn et mk br eu is hy ne mn bs kk sq sw gl mr pa si km sn yo so af oc ka be tg sd gu am yi lo uz fo ht ps tk nn '
  + 'mt sa lb my bo tl mg as tt haw ln ha ba jw su yue'
).split(' '))

function speechDefaults() {
  return { model: null, language: 'auto' }
}

/** « fr », « FR », « fr-FR » → 'fr' ; « auto » ou vide → 'auto' ; inconnu → null. */
function normalizeLanguage(value) {
  if (value === undefined || value === null || value === '') return 'auto'
  if (typeof value !== 'string') return null
  const code = value.trim().toLowerCase().split(/[-_]/)[0]
  return code === 'auto' || LANGUAGES.has(code) ? code : null
}

/** Applique `patch` au réglage `base` ; une valeur invalide laisse l'ancienne. */
function normalizeSpeech(patch, base = speechDefaults()) {
  const out = { ...speechDefaults(), ...base }
  if (!patch || typeof patch !== 'object' || Array.isArray(patch)) return out
  if (patch.model === null || patch.model === '') out.model = null
  else if (MODEL_IDS.includes(patch.model)) out.model = patch.model
  if (patch.language !== undefined) out.language = normalizeLanguage(patch.language) || out.language
  return out
}

module.exports = { LANGUAGES, speechDefaults, normalizeLanguage, normalizeSpeech }
