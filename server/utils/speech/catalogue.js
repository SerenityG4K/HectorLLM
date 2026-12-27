'use strict'

/**
 * Ce que la reconnaissance vocale peut installer (docs/contrat-voix.md, §1.5) : le moteur
 * (binaires officiels de whisper.cpp) et les modèles, avec leur taille et leur empreinte.
 *
 * HECTOR_SPEECH_CATALOGUE=<fichier.json> (tests) remplace des adresses, tailles et empreintes :
 *   { "engine": { "url", "size", "sha256" }, "models": { "<id>": { "url", "size", "sha256" } } }
 */

const fs = require('node:fs')

const ENGINE = {
  version: 'b5907',
  file: 'whisper-bin-x64.zip',
  url: 'https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip',
  size: 9168428,
  sha256: 'ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b',
}

/** Du plus léger au plus lourd. `kind` : programme qui lit le modèle (voir engine.js). */
const MODELS = [
  {
    id: 'whisper-small-q5',
    kind: 'whisper',
    label: 'Whisper Small',
    description: 'Une centaine de langues. Suffit pour dicter au calme, moins précis que les autres.',
    file: 'ggml-small-q5_1.bin',
    url: 'https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin',
    size: 190085487,
    sha256: 'ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb',
  },
  {
    id: 'parakeet-v3-q4k',
    kind: 'parakeet',
    label: 'Parakeet v3',
    description: 'Rapide et précis. Français, anglais et 23 autres langues européennes, reconnues d’elles-mêmes.',
    file: 'ggml-parakeet-tdt-0.6b-v3-q4_k.bin',
    url: 'https://huggingface.co/ggml-org/parakeet-GGUF/resolve/main/ggml-parakeet-tdt-0.6b-v3-q4_k.bin',
    size: 415611879,
    sha256: '8b205b8b39c6535e153de6fb11c51db46125d45c4f16ba496fe41a0fe71b885e',
  },
  {
    id: 'whisper-turbo-q5',
    kind: 'whisper',
    label: 'Whisper Large v3 Turbo',
    description: 'Une centaine de langues, avec une bonne précision, mais nettement plus lent sur le processeur.',
    file: 'ggml-large-v3-turbo-q5_0.bin',
    url: 'https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin',
    size: 574041195,
    sha256: '394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2',
  },
]

function overrides() {
  const file = process.env.HECTOR_SPEECH_CATALOGUE
  if (!file) return {}
  try { return JSON.parse(fs.readFileSync(file, 'utf8')) || {} } catch { return {} }
}

function engine() {
  return { ...ENGINE, ...overrides().engine }
}

/** Du plus léger au plus lourd ; le premier est proposé par défaut (`recommended`). */
function models() {
  const o = overrides().models || {}
  return MODELS.map((m) => ({ ...m, ...o[m.id] }))
    .sort((a, b) => a.size - b.size)
    .map((m, i) => ({ ...m, recommended: i === 0 }))
}

function findModel(id) {
  return models().find((m) => m.id === id) || null
}

const MODEL_IDS = MODELS.map((m) => m.id)

module.exports = { engine, models, findModel, MODEL_IDS }
