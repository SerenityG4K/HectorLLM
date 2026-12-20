'use strict'

// Factory des providers LLM (équivalent de `getLLMProvider` d'AnythingLLM).
//
// AJOUTER UN PROVIDER
// 1. Créer server/utils/AiProviders/<nom>/index.js exportant une classe qui étend
//    LLMProvider (voir ./base.js) et expose `static get type()` (+ label, defaultBaseUrl,
//    keyRequired/keySupported, envKeys, cloud).
// 2. L'enregistrer dans PROVIDERS ci-dessous.
// Le renderer lit le catalogue des types (GET /api/providers/types) : aucune liste en dur côté UI.

const { OllamaProvider } = require('./ollama')
const { LMStudioProvider } = require('./lmstudio')
const { OpenAICompatibleProvider } = require('./openaiCompatible')
const { LlamaCppProvider } = require('./llamacpp')
const { OpenAIProvider } = require('./openai')
const { AnthropicProvider } = require('./anthropic')
const { GeminiProvider } = require('./gemini')

const PROVIDERS = {
  [LMStudioProvider.type]: LMStudioProvider,
  [LlamaCppProvider.type]: LlamaCppProvider,
  [OllamaProvider.type]: OllamaProvider,
  [AnthropicProvider.type]: AnthropicProvider,
  [OpenAIProvider.type]: OpenAIProvider,
  [GeminiProvider.type]: GeminiProvider,
  [OpenAICompatibleProvider.type]: OpenAICompatibleProvider,
}

/**
 * Instancie le provider correspondant au `type`.
 * @param {{ type: string, baseUrl?: string, model?: string|null, apiKey?: string, options?: object, id?: string, label?: string }} config
 * @returns {import('./base').LLMProvider}
 */
function getLLMProvider({ type, baseUrl, model = null, apiKey, options, id, label }) {
  const Provider = PROVIDERS[type]
  if (!Provider) throw new Error(`Type de provider non supporté : ${type}`)
  return new Provider({ baseUrl, model, apiKey, options, id, label })
}

/** Provider d'une instance configurée (réglages), avec son modèle. */
function providerFromConfig(cfg, model = null) {
  if (!cfg) throw new Error('Fournisseur introuvable.')
  return getLLMProvider({ type: cfg.type, baseUrl: cfg.baseUrl, model, apiKey: cfg.apiKey, options: cfg.options, id: cfg.id, label: cfg.label })
}

/** Le type s'exécute-t-il sur la machine (aucune donnée ne sort) ? */
function isLocalType(type) {
  return type === 'ollama' || type === 'lmstudio' || type === 'llamacpp'
}

function listProviderTypes() {
  return Object.keys(PROVIDERS)
}

/** Catalogue des types pour l'UI (préréglages d'ajout). */
function providerTypes() {
  return Object.values(PROVIDERS).map((P) => ({
    type: P.type,
    label: P.label,
    defaultBaseUrl: P.defaultBaseUrl,
    keyRequired: !!P.keyRequired,
    keySupported: !!P.keySupported,
    envKeys: P.envKeys || [],
    cloud: !!P.cloud,
    local: isLocalType(P.type),
  }))
}

module.exports = { getLLMProvider, providerFromConfig, listProviderTypes, providerTypes, isLocalType, PROVIDERS }
