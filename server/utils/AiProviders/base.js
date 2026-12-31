'use strict'

// Classe de base des fournisseurs LLM.
//
// Chaque backend (Ollama, LM Studio, compatible OpenAI, OpenAI, Anthropic, Gemini)
// en hérite et implémente :
//   - listModels()  -> Promise<Array<{ id, label, contextLength? }>>
//   - streamChat({ messages, tools, options, signal, onToken, onUsage })
//       -> Promise<{ toolCalls: [{ id, name, arguments }], providerData?, stopReason? }>
//
// Contrat étendu (spec §24, rétro-compatible) :
//   - options : { temperature, purpose: 'chat'|'code'|'title'|'memory', effort } ;
//     chaque fournisseur ignore ce qu'il ne sait pas appliquer ;
//   - providerData : données opaques (JSON) que le fournisseur doit retrouver au tour
//     suivant ; les boucles les rangent sur le message assistant sous
//     `provider_data: { type, model, data }` et les persistent avec l'historique ;
//   - les messages reçus peuvent porter `provider_data` : tout fournisseur la retire
//     avant l'envoi et n'en tient compte que si le type (et le modèle) correspondent.
//
// Cette abstraction reprend l'esprit de `server/utils/AiProviders` d'AnythingLLM :
// une instance par configuration, interface commune, fabriquée par getLLMProvider
// (voir ./index.js).

const { stripThink } = require('./messages')

class LLMProvider {
  /**
   * @param {{ baseUrl?: string, model?: string|null, apiKey?: string|null, options?: object|null,
   *           id?: string|null, label?: string|null, maxRetries?: number }} config
   */
  constructor({ baseUrl, model = null, apiKey = null, options = null, id = null, label = null, maxRetries } = {}) {
    this.baseUrl = LLMProvider.cleanBaseUrl(baseUrl || this.constructor.defaultBaseUrl)
    this.model = model
    // Clé saisie par l'utilisateur ('' = absente : repli sur l'environnement).
    this.apiKey = typeof apiKey === 'string' ? apiKey.trim() : ''
    this.options = options && typeof options === 'object' && !Array.isArray(options) ? { ...options } : {}
    this.id = id || null
    this.label = (typeof label === 'string' && label.trim()) || this.constructor.label
    this.maxRetries = Number.isInteger(maxRetries) && maxRetries >= 0 ? maxRetries : this.constructor.defaultMaxRetries
  }

  /** Identifiant d'implémentation, surchargé par chaque sous-classe. */
  static get type() {
    return 'base'
  }

  /** Nom lisible du type (préréglage de l'UI). */
  static get label() {
    return 'Fournisseur'
  }

  /** URL de base proposée à la création d'une instance. */
  static get defaultBaseUrl() {
    return ''
  }

  /** Variables d'environnement de repli pour la clé API (dans l'ordre). */
  static get envKeys() {
    return []
  }

  /** La clé API est-elle indispensable ? */
  static get keyRequired() {
    return false
  }

  /** Une clé API peut-elle être saisie (optionnelle ou requise) ? */
  static get keySupported() {
    return this.keyRequired
  }

  /** Service toujours distant : les messages quittent la machine. */
  static get cloud() {
    return false
  }

  /** Nouvelles tentatives sur 429/5xx avant le début du flux (0 pour les serveurs locaux). */
  static get defaultMaxRetries() {
    return 0
  }

  /** Normalise une baseUrl en retirant le(s) slash(es) final/finaux. */
  static cleanBaseUrl(baseUrl) {
    return String(baseUrl || '').trim().replace(/\/+$/, '')
  }

  /** Serveur interrogé, pour ses messages d'erreur (errors.js). */
  get who() {
    return { label: this.label, model: this.model, type: this.constructor.type, baseUrl: this.baseUrl }
  }

  /** Clé effective : saisie, sinon première variable d'environnement définie du type. */
  resolveApiKey() {
    if (this.apiKey) return this.apiKey
    for (const name of this.constructor.envKeys) {
      const value = process.env[name]
      if (typeof value === 'string' && value.trim()) return value.trim()
    }
    return ''
  }

  // eslint-disable-next-line no-unused-vars
  async listModels() {
    throw new Error(`${this.constructor.name}.listModels() non implémenté`)
  }

  // streamChat reçoit aussi un onUsage optionnel, appelé une fois en fin de flux
  // avec { promptTokens, completionTokens, totalTokens } quand le backend le fournit.
  // tools : définitions JSON ; renvoie { toolCalls: [{ id, name, arguments }] }.
  // eslint-disable-next-line no-unused-vars
  async streamChat({ messages, tools, options, signal, onToken, onUsage }) {
    throw new Error(`${this.constructor.name}.streamChat() non implémenté`)
  }

  /**
   * Taille de la fenêtre de contexte du modèle (en tokens), ou null si inconnue.
   * Surchargé par les providers qui savent l'obtenir.
   */
  // eslint-disable-next-line no-unused-vars
  async getContextLength(model) {
    return null
  }

  /**
   * Durée (ms) pendant laquelle la fenêtre lue reste valable (utils/contextWindow) : longue quand
   * elle est propre au modèle, courte quand le serveur la fixe au chargement.
   */
  get contextTtl() {
    return 10 * 60 * 1000
  }

  /** Le serveur charge ses modèles à la demande : fenêtre inconnue avant, connue après. */
  get loadsModels() {
    return false
  }

  /**
   * Nombre de paramètres du modèle tel que le serveur l'annonce : { total, active?, source }
   * en milliards (voir utils/modelSize), ou null. Surchargé par les serveurs locaux qui le
   * disent ; sans lui, la taille se déduit du nom du modèle.
   */
  // eslint-disable-next-line no-unused-vars
  async getModelSize(model) {
    return null
  }

  /**
   * Complétion non-streamée : accumule les tokens de streamChat et renvoie le
   * texte final (raisonnement <think> retiré). Brique réutilisable pour les
   * tâches internes (titre, mémoire…) sans dupliquer la couche réseau.
   * @param {Array<{role:string,content:string}>} messages
   * @param {object} [options]  options d'inférence (ex. { temperature, purpose })
   * @returns {Promise<string>}
   */
  async complete(messages, options = {}) {
    let out = ''
    await this.streamChat({
      messages,
      options,
      onToken: (t) => {
        out += t
      },
    })
    return out.replace(/<think>[\s\S]*?<\/think>/gi, '').trim()
  }

  /**
   * Génère un titre court pour une conversation, en réutilisant streamChat
   * (donc l'implémentation réseau spécifique au provider). Renvoie '' pour une
   * sortie vide ou inutilisable — l'appelant gère le repli (utils/autoTitle.js).
   * @param {Array<{role:string,content:string}>} messages  premier message seul (titre demandé
   *        avant la réponse), ou premier échange
   * @param {object} [options]  options d'inférence de l'utilisateur (utils/inference.js) ;
   *        aucune valeur propre au titre n'est ajoutée (le serveur du modèle décide)
   * @param {{ signal?: AbortSignal, onToken?: Function }} [control]  annulation, et suivi des
   *        jetons reçus (raisonnement compris)
   */
  async generateTitle(messages, options = {}, { signal, onToken } = {}) {
    // On construit UN SEUL message user contenant l'échange : si on rejoue les
    // rôles en terminant par un message assistant, beaucoup de modèles croient le
    // tour terminé et renvoient un contenu vide.
    const exchange = messages
      .map((m) => `${m.role === 'user' ? 'Utilisateur' : 'Assistant'} : ${m.content}`)
      .join('\n')
    // Sans réponse à résumer, un petit modèle est tenté de répondre au message lui-même.
    const alone = !messages.some((m) => m.role === 'assistant')
    const prompt = {
      role: 'user',
      content:
        (alone
          ? 'Donne un titre très court (3 à 6 mots) à la conversation qui commence par le message ci-dessous, en français, ' +
            'sans guillemets ni ponctuation finale. Ne réponds pas au message et ne fais pas ce qu’il demande : ' +
            'réponds uniquement par le titre.\n\n'
          : 'Donne un titre très court (3 à 6 mots) résumant cet échange, en français, ' +
            'sans guillemets ni ponctuation finale. Réponds uniquement par le titre.\n\n') +
        exchange +
        '\n\nTitre :',
    }
    // Un modèle qui répond au message au lieu de le titrer peut écrire longtemps : au-delà de
    // TITLE_MAX_OUTPUT caractères visibles, la génération est coupée et rien n'est gardé.
    const own = new AbortController()
    const stop = () => own.abort()
    if (signal?.aborted) stop()
    signal?.addEventListener('abort', stop, { once: true })
    let raw = ''
    let tooLong = false
    try {
      await this.streamChat({
        messages: [prompt],
        options: { ...options, purpose: 'title' },
        signal: own.signal,
        onToken: (t) => {
          raw += t
          onToken?.(t)
          if (!tooLong && raw.length > TITLE_MAX_OUTPUT && stripThink(raw).length > TITLE_MAX_OUTPUT) {
            tooLong = true
            stop()
          }
        },
      })
    } catch (err) {
      if (!tooLong) throw err
    } finally {
      signal?.removeEventListener('abort', stop)
    }
    return tooLong ? '' : cleanTitle(raw)
  }
}

const TITLE_MAX_OUTPUT = 300

/** Titre tiré d'une réponse : première ligne visible, sans mise en forme ni « Titre : ». */
function cleanTitle(raw) {
  const line = stripThink(raw).split(/[\r\n]+/).map((l) => l.trim()).find(Boolean) || ''
  return line
    .replace(/^[#*_\s]+|[*_\s]+$/g, '')
    .replace(/^(?:titre|title)\s*:\s*/i, '')
    .replace(/^["'«»“”*_\s]+|["'«»“”*_\s.]+$/g, '')
    .trim()
    .slice(0, 80)
}

module.exports = { LLMProvider }
