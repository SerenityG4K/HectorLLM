'use strict'

// Provider LM Studio — API compatible OpenAI (« Local Server »).
// La baseUrl inclut déjà /v1 (ex. http://127.0.0.1:1234/v1).
//   GET  {baseUrl}/models            -> modèles chargés
//   POST {baseUrl}/chat/completions  -> chat en streaming (SSE)
//
// Repose sur la base compatible OpenAI partagée : messages transmis tels quels (seule
// la clé interne provider_data est retirée), mêmes messages d'erreur, pas de nouvelle
// tentative. Clé API optionnelle (jeton d'authentification du serveur LM Studio).
//
// Raisonnement : réglages du modèle côté serveur (voir ./thinking.js).
//   - Niveau : options annoncées par LM Studio pour ce modèle, envoyées dans
//     `reasoning_effort` (lmstudioEffort) qu'il traduit.
//   - Conservation : Preserve Thinking du modèle dans LM Studio, lu puis appliqué par Hector
//     (LM Studio ne le prend pas par requête et recolle dans le contenu le raisonnement
//     renvoyé) : activé → tout le raisonnement de la session part dans `reasoning_content` ;
//     sinon, celui des étapes du tour en cours (sans lui, le modèle repartirait de zéro à
//     chaque appel d'outil). Le choix de conservation de la session est ignoré ici.
//
// Pas de variables de gabarit par requête (vérifié sur LM Studio 0.4.30, déc. 2026) :
// chat_template_kwargs est ignoré ; le gabarit est celui du chargement (le champ
// promptTemplate par requête du SDK est ignoré) ; /v1/completions avec un texte rendu par
// Hector perd les jetons spéciaux (</think>, <tool_call>) et donc la séparation réflexion /
// réponse / appels. Les niveaux au-delà de off/on passent par la fiche du modèle dans LM
// Studio (model.yaml, champs personnalisés), qu'il annonce alors dans /api/v1/models.

const { OpenAICompatibleProvider } = require('../openaiCompatible')
const { replayedReasoning, keepsReasoning, stripThink } = require('../messages')
const { lmstudioEffort, lmstudioCapabilities, lmstudioPreserve } = require('../../reasoning')
const thinking = require('./thinking')
const { sizeFrom } = require('../../modelSize')

class LMStudioProvider extends OpenAICompatibleProvider {
  static get type() {
    return 'lmstudio'
  }

  static get label() {
    return 'LM Studio'
  }

  static get defaultBaseUrl() {
    return 'http://127.0.0.1:1234/v1'
  }

  static get defaultMaxRetries() {
    return 0
  }

  get degradable() {
    return []
  }

  // LM Studio nomme ce paramètre repeat_penalty (comme llama.cpp).
  get repeatPenaltyKey() {
    return 'repeat_penalty'
  }

  networkError(err, url) {
    return new Error(`Connexion impossible à ${url}. Le serveur est-il démarré ? (${err.message})`)
  }

  async httpError(res) {
    let detail = ''
    try {
      detail = await res.text()
    } catch {
      /* noop */
    }
    if (res.status === 401 || res.status === 403) {
      return new Error(`LM Studio a refusé la requête (HTTP ${res.status}) : le serveur exige un jeton d’API. Renseignez-le dans Réglages › Fournisseurs. — ${detail.slice(0, 300)}`)
    }
    return new Error(`HTTP ${res.status} ${res.statusText} — ${detail.slice(0, 500)}`)
  }

  streamError(error) {
    return new Error(error.message || String(error))
  }

  effortFor(level) {
    return lmstudioEffort(level)
  }

  // LM Studio ignore chat_template_kwargs : rien à passer au gabarit.
  templateKwargs() {
    return null
  }

  /** Preserve Thinking de ce modèle dans LM Studio (thinking.preserveOf). */
  preserveInfo() {
    return thinking.preserveOf(this.baseUrl, this.model)
  }

  buildBody({ messages, tools = [], options = {} }) {
    return super.buildBody({ messages, tools, options: { ...options, preserveThinking: lmstudioPreserve(this.preserveInfo()) } })
  }

  /** Choix de raisonnement de ce modèle d'après LM Studio (GET /api/reasoning). */
  async reasoningCapabilities({ scope = 'code' } = {}) {
    let headers = {}
    try {
      const { 'Content-Type': _json, ...rest } = this.headers()
      headers = rest
    } catch {
      /* jeton manquant : lecture sans authentification */
    }
    const info = await thinking.reasoningOf(this.baseUrl, this.model, headers)
    return lmstudioCapabilities(info, this.preserveInfo(), { scope })
  }

  convertMessages(messages, preserve = 'turn') {
    const list = messages || []
    const keep = keepsReasoning(list, preserve)
    return list.map((m, i) => {
      if (!m || typeof m !== 'object') return m
      const thinking = m.role === 'assistant' && typeof m.content === 'string' && /<think>/i.test(m.content)
      const reasoning = m.role === 'assistant' && keep(i) ? replayedReasoning(m, this.constructor.type, this.model) : ''
      if (!reasoning && !thinking && !Object.hasOwn(m, 'provider_data')) return m
      const { provider_data: _internal, ...rest } = m
      // Raisonnement écrit dans le contenu (chat) : retiré du texte, renvoyé à part selon la règle.
      if (thinking) rest.content = stripThink(rest.content)
      if (reasoning) rest.reasoning_content = reasoning
      return rest
    })
  }

  providerDataFrom() {
    return null
  }

  async listModels() {
    const res = await this.request('/models')
    const data = await res.json()
    return (data.data || []).map((m) => ({ id: m.id, label: m.id }))
  }

  // Fenêtre choisie au chargement : le même modèle peut être rechargé avec une autre.
  get contextTtl() {
    return 5000
  }

  get loadsModels() {
    return true
  }

  /** Fiche du modèle dans l'API native LM Studio (hors /v1) : http://host:port/api/v0/models. */
  async nativeModel(model) {
    const origin = this.baseUrl.replace(/\/v1$/, '')
    const res = await fetch(`${origin}/api/v0/models`, { method: 'GET', headers: this.headers() })
    if (!res.ok) return null
    const data = await res.json()
    const target = model || this.model
    return (data.data || []).find((x) => x.id === target) || null
  }

  async getContextLength(model) {
    try {
      const m = await this.nativeModel(model)
      // Modèle pas encore chargé (chargé au premier appel) : la fenêtre réelle est inconnue ; le
      // maximum du modèle (1 M pour certains) la surestimerait d'un facteur 8 ou plus.
      if (Number.isInteger(m?.loaded_context_length) && m.loaded_context_length > 0) return m.loaded_context_length
      return m && m.state !== 'not-loaded' && !('loaded_context_length' in m) ? m.max_context_length ?? null : null
    } catch {
      return null
    }
  }

  /**
   * Taille du modèle d'après l'API native v1 (/api/v1/models : params_string, puis le nom
   * d'affichage et la clé, car params_string est parfois faux : « 256x23B » pour un 35B).
   */
  async getModelSize(model) {
    try {
      const origin = this.baseUrl.replace(/\/v1$/, '')
      const res = await fetch(`${origin}/api/v1/models`, { method: 'GET', headers: this.headers() })
      if (!res.ok) return null
      const data = await res.json()
      const target = model || this.model
      const m = (Array.isArray(data?.models) ? data.models : []).find((x) => x && (x.key === target ||
        (Array.isArray(x.variants) && x.variants.includes(target)) ||
        (Array.isArray(x.loaded_instances) && x.loaded_instances.some((i) => i && i.id === target))))
      if (!m) return null
      return sizeFrom({ texts: [m.params_string, m.display_name, m.key], source: 'server' })
    } catch {
      return null
    }
  }

  /** État du modèle selon LM Studio ('loaded', 'not-loaded'…) ; null s'il ne le dit pas. */
  async modelState(model) {
    try {
      const m = await this.nativeModel(model)
      return typeof m?.state === 'string' ? m.state : null
    } catch {
      return null
    }
  }
}

module.exports = { LMStudioProvider }
