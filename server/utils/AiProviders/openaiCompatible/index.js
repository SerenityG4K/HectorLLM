'use strict'

// Base partagée des fournisseurs compatibles OpenAI (Chat Completions en SSE) :
// serveurs locaux (llama.cpp, vLLM, LocalAI…), services distants (OpenRouter,
// Groq, Mistral, DeepSeek…) ; LM Studio et OpenAI en héritent.
//   GET  {baseUrl}/models            -> modèles disponibles
//   POST {baseUrl}/chat/completions  -> chat en streaming (SSE)
// La baseUrl inclut déjà /v1 (ex. https://openrouter.ai/api/v1). Clé API optionnelle
// (en-tête Authorization: Bearer).

const { LLMProvider } = require('../base')
const { iterateLines, sleep, modelFetchInit, isIdleTimeout, idleTimeoutError, streamCutError } = require('../stream')
const { ProviderError, networkError, httpError, streamedError, retryDelay, isLocalHost } = require('../errors')
const { CALL_ID_RE, providerDataOf, replayedReasoning, keepsReasoning, stripThink, idMapper } = require('../messages')
const { compatEffort, normalizeLevel } = require('../../reasoning')
const { sizeFrom } = require('../../modelSize')

const MISTRAL_RE = /mistral|devstral|codestral|pixtral|mixtral|magistral|ministral/i

class OpenAICompatibleProvider extends LLMProvider {
  static get type() {
    return 'openai-compatible'
  }

  static get label() {
    return 'Compatible OpenAI'
  }

  static get defaultBaseUrl() {
    return 'http://127.0.0.1:8000/v1'
  }

  static get keySupported() {
    return true
  }

  static get defaultMaxRetries() {
    return 2
  }

  /** Paramètres retirés puis renvoyés si le serveur les refuse (400 qui les nomme). */
  get degradable() {
    return ['temperature', 'top_p', 'top_k', 'min_p', 'repetition_penalty', 'repeat_penalty', 'reasoning_effort', 'chat_template_kwargs', 'stream_options', 'max_completion_tokens', 'max_tokens', 'parallel_tool_calls']
  }

  headers() {
    const headers = { 'Content-Type': 'application/json' }
    const key = this.resolveApiKey()
    if (key) headers.Authorization = `Bearer ${key}`
    return headers
  }

  networkError(err, url) {
    return networkError({ ...this.who, url, cause: err })
  }

  async httpError(res) {
    return httpError(res, this.who)
  }

  /** Erreur signalée dans le flux ({ error: { message, type, code } }). */
  streamError(error) {
    return streamedError(error, this.who)
  }

  async request(path, { method = 'GET', body, signal } = {}) {
    const url = this.baseUrl + path
    const headers = this.headers() // peut lever (clé manquante) : hors du traitement réseau
    let res
    try {
      res = await fetch(url, await modelFetchInit({ method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal }))
    } catch (err) {
      if (signal?.aborted) throw signal.reason ?? err
      if (isIdleTimeout(err)) throw idleTimeoutError(this.label, err)
      throw this.networkError(err, url)
    }
    if (!res.ok) throw await this.httpError(res)
    return res
  }

  /** Requête de chat avec réessais : retrait d'un paramètre refusé, puis délais sur 429/5xx. */
  async postChat(body, signal) {
    let degraded = 0
    let retries = 0
    for (;;) {
      try {
        return await this.request('/chat/completions', { method: 'POST', body, signal })
      } catch (err) {
        if (signal?.aborted) throw signal.reason ?? err
        const detail = `${err.detail || ''} ${err.message || ''}`
        const key = err.status === 400 && degraded < 4
          ? this.degradable.find((k) => Object.hasOwn(body, k) && new RegExp(`\\b${k}\\b`, 'i').test(detail))
          : null
        if (key) {
          delete body[key]
          degraded++
          continue
        }
        const wait = retries < this.maxRetries ? retryDelay(err, retries) : null
        if (wait == null) throw err
        retries++
        await sleep(wait, signal)
      }
    }
  }

  /** Modèles exposés par /models (+ taille de contexte quand le serveur la publie). */
  async listModels() {
    const res = await this.request('/models')
    const data = await res.json()
    return (data.data || []).map((m) => {
      const contextLength = contextOf(m)
      return contextLength ? { id: m.id, label: m.id, contextLength } : { id: m.id, label: m.id }
    })
  }

  /** Serveur de cette machine (llama-server, vLLM…) : il peut être relancé avec une autre fenêtre. */
  get contextTtl() {
    let host = ''
    try { host = new URL(this.baseUrl).hostname } catch { /* adresse illisible */ }
    return isLocalHost(host) ? 5000 : super.contextTtl
  }

  async getContextLength(model) {
    try {
      const res = await this.request('/models')
      const data = await res.json()
      const target = model || this.model
      const list = data.data || []
      // Un serveur à modèle unique (llama-server sans routeur) sert ce modèle quel que
      // soit l'identifiant demandé : sa fenêtre est alors celle de la requête.
      const found = list.find((m) => m.id === target || m.aliases?.includes?.(target)) || (list.length === 1 ? list[0] : null)
      return contextOf(found) || null
    } catch {
      return null
    }
  }

  /**
   * Taille du modèle : meta.n_params de /models quand le serveur la publie (llama-server),
   * sinon son nom. Appelé seulement pour un serveur local (utils/modelSize).
   */
  async getModelSize(model) {
    try {
      const res = await this.request('/models')
      const data = await res.json()
      const target = model || this.model
      const list = data.data || []
      const found = list.find((m) => m.id === target || m.aliases?.includes?.(target)) || (list.length === 1 ? list[0] : null)
      return sizeFrom({ exact: found?.meta?.n_params, texts: [target] })
    } catch {
      return null
    }
  }

  isMistral() {
    return MISTRAL_RE.test(this.model || '') || /mistral\.ai/i.test(this.baseUrl)
  }

  /**
   * Historique canonique → messages envoyés. provider_data retirée ; raisonnement
   * <think> retiré du contenu des réponses passées, mais renvoyé dans reasoning_content
   * selon la règle de conservation `preserve` (turn par défaut : étapes du tour en cours,
   * même modèle) ; quelques exigences connues de serveurs compatibles (identifiants
   * Mistral, reasoning_content de DeepSeek).
   */
  convertMessages(messages, preserve = 'turn') {
    const mistral = this.isMistral()
    // Mistral exige des identifiants d'appels de 9 caractères alphanumériques
    // (d'après opencode, MIT) ; ailleurs, seuls les ids non conformes sont remplacés.
    const mapId = mistral
      ? idMapper({ pattern: /^[A-Za-z0-9]{9}$/, prefix: '', length: 9 })
      : idMapper({ pattern: CALL_ID_RE })
    const deepseek = /deepseek/i.test(this.model || '')
    const list = messages || []
    const keep = keepsReasoning(list, preserve)
    const out = []
    for (const [i, m] of list.entries()) {
      if (!m || typeof m !== 'object') continue
      const { provider_data: _internal, ...msg } = m
      if (msg.role === 'assistant') {
        const reasoning = keep(i) ? replayedReasoning(m, this.constructor.type, this.model) : ''
        if (typeof msg.content === 'string') msg.content = stripThink(msg.content)
        const data = providerDataOf(m, this.constructor.type, this.model)
        if (typeof data?.reasoning_content === 'string' && keep(i)) msg.reasoning_content = data.reasoning_content
        else if (reasoning) msg.reasoning_content = reasoning
        // DeepSeek (mode réflexion) exige reasoning_content sur les réponses passées
        // qui appellent des outils — d'après opencode (MIT).
        else if (deepseek && msg.tool_calls?.length && msg.reasoning_content == null) msg.reasoning_content = ''
        if (Array.isArray(msg.tool_calls)) msg.tool_calls = msg.tool_calls.map((c) => ({ ...c, id: mapId(c.id) }))
      } else if (msg.role === 'tool') {
        msg.tool_call_id = mapId(msg.tool_call_id)
      }
      // Mistral refuse un message utilisateur juste après un résultat d'outil
      // (d'après opencode, MIT) : court tour assistant intercalé.
      if (mistral && msg.role === 'user' && out[out.length - 1]?.role === 'tool') out.push({ role: 'assistant', content: 'Done.' })
      out.push(msg)
    }
    return out
  }

  /** Nom du paramètre de pénalité de répétition sur ce serveur (vLLM, OpenRouter : repetition_penalty). */
  get repeatPenaltyKey() {
    return 'repetition_penalty'
  }

  buildBody({ messages, tools = [], options = {} }) {
    const body = {
      model: this.model,
      messages: this.convertMessages(messages, options.preserveThinking),
      ...(tools.length ? { tools, tool_choice: 'auto' } : {}),
      stream: true,
      // Demande l'usage de tokens dans un dernier chunk (compteur de contexte).
      stream_options: { include_usage: true },
    }
    // Échantillonnage et longueur : uniquement les valeurs réglées par l'utilisateur
    // (Réglages · Paramètres d'inférence ou options de l'instance) ; sinon le serveur décide.
    if (typeof options.temperature === 'number') body.temperature = options.temperature
    if (typeof options.topP === 'number') body.top_p = options.topP
    if (Number.isInteger(options.topK)) body.top_k = options.topK
    if (typeof options.minP === 'number') body.min_p = options.minP
    if (typeof options.repeatPenalty === 'number') body[this.repeatPenaltyKey] = options.repeatPenalty
    const maxTokens = Number.isInteger(options.maxTokens) ? options.maxTokens : this.options.maxTokens
    if (Number.isInteger(maxTokens) && maxTokens > 0) body.max_tokens = maxTokens
    // Niveau de raisonnement de la session / conversation, sinon celui de l'instance.
    const effort = this.effortFor(normalizeLevel(options.reasoning)) ?? (typeof this.options.reasoningEffort === 'string' && this.options.reasoningEffort ? this.options.reasoningEffort : null)
    if (effort) body.reasoning_effort = effort
    const kwargs = this.templateKwargs(options)
    if (kwargs) body.chat_template_kwargs = kwargs
    return body
  }

  /** Valeur de `reasoning_effort` pour un niveau d'Hector (null : rien à envoyer). */
  effortFor(level) {
    return compatEffort(level)
  }

  /**
   * Variables passées au gabarit du serveur (llama.cpp, vLLM : `chat_template_kwargs`).
   * « Toute la session » : `preserve_thinking: true`, pour que le gabarit garde le
   * raisonnement des tours précédents qu'Hector renvoie. Rien sinon.
   */
  templateKwargs(options = {}) {
    return options.preserveThinking === 'session' ? { preserve_thinking: true } : null
  }

  async streamChat({ messages, tools = [], options = {}, signal, onToken, onUsage, onToolDelta }) {
    const body = this.buildBody({ messages, tools, options })
    const res = await this.postChat(body, signal)
    return this.consumeStream(res, { signal, onToken, onUsage, onToolDelta })
  }

  /** Données à rejouer au tour suivant (DeepSeek : reasoning_content diffusé à part). */
  providerDataFrom({ reasoning, field }) {
    return field === 'reasoning_content' && reasoning ? { reasoning_content: reasoning } : null
  }

  /** Lecture du flux SSE Chat Completions (texte, raisonnement, appels fragmentés, usage). */
  async consumeStream(res, { signal, onToken = () => {}, onUsage, onToolDelta }) {
    let usage = null
    let completed = false
    let finishReason = null
    const calls = new Map()
    // Certains modèles « raisonneurs » envoient le raisonnement dans un champ
    // séparé (delta.reasoning_content / reasoning) plutôt qu'inline dans le
    // contenu. On le ré-encapsule en <think>…</think> pour que le client le
    // traite de façon uniforme (encart de raisonnement repliable).
    let inReasoning = false
    let reasoning = ''
    let field = null
    let failed = false // « event: error » reçu : les données qui suivent sont l'erreur
    for await (const line of iterateLines(res, signal)) {
      const trimmed = line.trim()
      if (!trimmed) continue
      if (!trimmed.startsWith('data:')) {
        if (/^event:\s*error$/.test(trimmed)) failed = true
        // Hors du format : `error: {…}` (anciens llama-server), ou l'erreur JSON seule.
        const bare = /^(?:error:\s*)?(\{.*\})$/.exec(trimmed)
        const error = bare && errorOf(bare[1])
        if (error) throw this.streamError(error)
        continue
      }
      const payload = trimmed.slice('data:'.length).trim()
      if (payload === '[DONE]') { completed = true; break }
      let obj
      try {
        obj = JSON.parse(payload)
      } catch {
        if (failed) throw this.streamError(payload)
        continue
      }
      if (obj.error || failed || obj.object === 'error') throw this.streamError(obj.error || obj)
      if (obj.usage) usage = obj.usage
      if (obj.choices?.[0]?.finish_reason) {
        finishReason = obj.choices[0].finish_reason
        completed = true
      }
      const delta = obj.choices?.[0]?.delta || {}
      for (const part of delta.tool_calls || []) {
        const index = part.index ?? 0
        if (!Number.isInteger(index) || index < 0 || index >= 16) throw new Error('Trop d’appels d’outils dans une réponse.')
        const call = calls.get(index) || { id: '', name: '', arguments: '' }
        if (part.id) call.id = part.id
        if (part.function?.name) call.name += part.function.name
        if (part.function?.arguments) call.arguments += part.function.arguments
        if (call.arguments.length > 300000 || call.name.length > 100) throw new Error('Appel d’outil trop volumineux.')
        calls.set(index, call)
        // Progression d'un appel en cours d'écriture (un Write de 300 lignes peut prendre des minutes).
        if (onToolDelta) try { onToolDelta({ index, name: call.name, chars: call.arguments.length }) } catch { /* facultatif */ }
      }
      const reason = delta.reasoning_content ?? delta.reasoning
      if (reason) {
        if (!inReasoning) {
          onToken('<think>')
          inReasoning = true
        }
        onToken(reason)
        reasoning += reason
        if (delta.reasoning_content != null) field = 'reasoning_content'
      }
      const piece = delta.content || delta.refusal
      if (piece) {
        if (inReasoning) {
          onToken('</think>')
          inReasoning = false
        }
        onToken(piece)
      }
    }
    if (inReasoning) onToken('</think>')
    signal?.throwIfAborted()
    if (!completed) throw streamCutError()
    if (calls.size && !['tool_calls', 'stop'].includes(finishReason)) {
      throw new ProviderError('Appel d’outil incomplet : le modèle a atteint sa limite ou interrompu la génération.', { kind: 'incomplete' })
    }

    if (usage && onUsage) {
      onUsage({
        promptTokens: usage.prompt_tokens,
        completionTokens: usage.completion_tokens,
        totalTokens: usage.total_tokens,
      })
    }
    const result = { toolCalls: [...calls.entries()].sort(([a], [b]) => a - b).map(([, call]) => call) }
    if (finishReason) result.stopReason = finishReason
    const providerData = this.providerDataFrom({ reasoning, field })
    if (providerData) result.providerData = providerData
    return result
  }
}

/** Erreur contenue dans une ligne JSON du corps, ou null. */
function errorOf(json) {
  try {
    const data = JSON.parse(json)
    return data.error || (data.message ? data : null)
  } catch {
    return null
  }
}

/** Taille de contexte publiée par certains serveurs dans /models (llama.cpp : meta.n_ctx, la fenêtre chargée). */
function contextOf(m) {
  if (!m || typeof m !== 'object') return null
  for (const key of ['context_length', 'max_model_len', 'context_window', 'max_context_length', 'loaded_context_length']) {
    const value = m[key] ?? m.top_provider?.[key]
    if (Number.isInteger(value) && value > 0) return value
  }
  const nCtx = m.meta?.n_ctx
  return Number.isInteger(nCtx) && nCtx > 0 ? nCtx : null
}

module.exports = { OpenAICompatibleProvider, ProviderError }
