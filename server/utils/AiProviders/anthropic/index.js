'use strict'

// Fournisseur Anthropic (API Claude) — SDK officiel @anthropic-ai/sdk, clé API de la Console.
//
// L'abonnement Claude (Pro/Max, connexion claude.ai) n'est volontairement PAS pris en
// charge : la documentation d'Anthropic interdit à une application tierce de proposer la
// connexion claude.ai ou les limites d'un abonnement sans accord préalable. Seule une clé
// API explicite authentifie les requêtes : jamais de jeton OAuth, de profil
// `ant auth login` ni d'ANTHROPIC_AUTH_TOKEN (résolution automatique désactivée).
//
// D'après la référence officielle claude-api (2026-09) :
//   - Models API : contexte (max_input_tokens), sortie max (max_tokens) et capacités
//     (réflexion adaptative/enabled, niveaux d'effort), lus en direct et mis en cache ;
//   - réflexion adaptative avec résumés (display: summarized) et liaison des blocs signés
//     en mode drop_block (bêta thinking-binding-controls) : un historique élagué ou
//     compacté ne provoque pas de 400 ; sur un 400 « Invalid signature in thinking
//     block », tous les blocs de réflexion sont retirés et la requête rejouée une fois ;
//   - jamais de temperature/top_p (rejetés par les modèles récents) ;
//   - cache de prompt : point explicite sur le dernier bloc système + cache automatique ;
//   - outils en eager_input_streaming : le JSON brut des arguments est rendu tel quel,
//     les boucles le valident strictement (d'où le flux d'événements bruts plutôt que
//     l'assistant .stream(), qui abandonnerait tout le flux sur un JSON illisible) ;
//   - arrêts refusal / max_tokens / pause_turn ; repli serveur `fallbacks: 'default'`.

const crypto = require('node:crypto')
const { lazy } = require('../../lazy')
const { LLMProvider } = require('../base')
const { ProviderError, providerError, networkError, missingKeyError } = require('../errors')
const {
  CALL_ID_RE, providerDataOf, stripThink, contentParts, textOf, parseArguments, idMapper, asReminder, isErrorResult, clone,
} = require('../messages')
const { normalizeLevel, ANTHROPIC_BUDGETS } = require('../../reasoning')

const BETA_BINDING = 'thinking-binding-controls-2026-08-01'
const BETA_FALLBACK = 'server-side-fallback-2026-07-01'
const DEFAULT_MAX_TOKENS = 64000
const DEFAULT_THINKING_BUDGET = 16000
const EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max']
const FALLBACK_MODELS = /^claude-(fable-5|opus-5)/
const IMAGE_TYPES = ['image/jpeg', 'image/png', 'image/gif', 'image/webp']
const MODEL_TTL = 10 * 60 * 1000
const MODEL_FAIL_TTL = 60 * 1000
const MAX_CONTINUATIONS = 5
const REFUSAL_LABELS = {
  cyber: 'cybersécurité',
  bio: 'biologie',
  reasoning_extraction: 'extraction du raisonnement',
  frontier_llm: 'modèles d’IA de pointe',
}

// Catalogue des modèles par (hôte, empreinte de clé) et fonctions refusées par l'API
// pour (hôte, modèle) : une fonction refusée une fois n'est plus renvoyée.
const catalogs = new Map()
const rejected = new Map()

const sdk = lazy(() => {
  const { Anthropic, APIError, APIConnectionError, APIConnectionTimeoutError } = require('@anthropic-ai/sdk')
  class HectorAnthropic extends Anthropic {
    // Aucune résolution automatique d'identifiants locaux (profils, jetons OAuth).
    _shouldResolveDefaultCredentials() {
      return false
    }
  }
  return { HectorAnthropic, APIError, APIConnectionError, APIConnectionTimeoutError }
})

class AnthropicProvider extends LLMProvider {
  static get type() {
    return 'anthropic'
  }

  static get label() {
    return 'Anthropic'
  }

  static get defaultBaseUrl() {
    return 'https://api.anthropic.com'
  }

  static get envKeys() {
    return ['ANTHROPIC_API_KEY']
  }

  static get keyRequired() {
    return true
  }

  static get cloud() {
    return true
  }

  static get defaultMaxRetries() {
    return 2
  }

  apiBase() {
    return this.baseUrl.replace(/\/v1$/i, '') || AnthropicProvider.defaultBaseUrl
  }

  client() {
    const apiKey = this.resolveApiKey()
    if (!apiKey) throw missingKeyError(this.label, this.constructor.envKeys)
    if (/^sk-ant-oat/i.test(apiKey)) {
      throw new ProviderError(
        'Ce jeton est un jeton de connexion claude.ai (abonnement Claude Pro/Max) : il ne peut pas être utilisé ici. Créez une clé API dans la Console Anthropic (console.anthropic.com) et renseignez-la dans Réglages › Fournisseurs.',
        { kind: 'auth' },
      )
    }
    return new (sdk().HectorAnthropic)({ apiKey, authToken: null, baseURL: this.apiBase(), maxRetries: this.maxRetries })
  }

  rejectKey() {
    return `${this.apiBase()}|${this.model}`
  }

  // --- Modèles ------------------------------------------------------------------------------

  async catalog({ signal, refresh = false } = {}) {
    const client = this.client()
    const key = `${this.apiBase()}|${crypto.createHash('sha256').update(this.resolveApiKey()).digest('hex').slice(0, 16)}`
    const cached = catalogs.get(key)
    if (cached && !refresh && Date.now() - cached.at < (cached.error ? MODEL_FAIL_TTL : MODEL_TTL)) {
      if (cached.error) throw cached.error
      return cached
    }
    try {
      const list = []
      for await (const m of client.models.list({ limit: 1000 }, { signal })) {
        list.push(m)
        if (list.length >= 1000) break
      }
      const entry = { at: Date.now(), list, byId: new Map(list.map((m) => [m.id, m])), aliases: new Map() }
      catalogs.set(key, entry)
      return entry
    } catch (err) {
      if (signal?.aborted) throw signal.reason ?? err
      const error = this.translate(err)
      catalogs.set(key, { at: Date.now(), error })
      throw error
    }
  }

  /** Fiche du modèle (Models API), ou null si indisponible. Les alias sont résolus par retrieve. */
  async modelInfo(model = this.model, signal) {
    let entry
    try {
      entry = await this.catalog({ signal })
    } catch (err) {
      if (signal?.aborted) throw signal.reason ?? err
      return null
    }
    if (entry.byId.has(model)) return entry.byId.get(model)
    if (entry.aliases.has(model)) return entry.aliases.get(model)
    let info = null
    try {
      info = await this.client().models.retrieve(model, {}, { signal })
    } catch (err) {
      if (signal?.aborted) throw signal.reason ?? err
    }
    entry.aliases.set(model, info)
    return info
  }

  async listModels({ signal } = {}) {
    const entry = await this.catalog({ signal, refresh: true })
    return entry.list.map((m) => ({
      id: m.id,
      label: m.display_name || m.id,
      ...(Number.isInteger(m.max_input_tokens) ? { contextLength: m.max_input_tokens } : {}),
    }))
  }

  async getContextLength(model) {
    try {
      const info = await this.modelInfo(model || this.model)
      return Number.isInteger(info?.max_input_tokens) ? info.max_input_tokens : null
    } catch {
      return null
    }
  }

  // --- Requête ------------------------------------------------------------------------------

  /** Réglages d'une requête, déduits des capacités du modèle et des refus déjà constatés. */
  requestState(info, options = {}) {
    const caps = info?.capabilities || null
    const refused = rejected.get(this.rejectKey()) || new Set()
    const modelMax = Number.isInteger(info?.max_tokens) && info.max_tokens > 0 ? info.max_tokens : null
    // max_tokens est obligatoire chez Anthropic : sans valeur choisie par l'utilisateur
    // (Paramètres d'inférence ou options de l'instance), on prend la SORTIE MAXIMALE du
    // modèle — aucune limite arbitraire. DEFAULT_MAX_TOKENS ne sert que si la fiche du
    // modèle est indisponible.
    const userMax = [options.maxTokens, this.options.maxTokens].find((v) => Number.isInteger(v) && v > 0)
    const wanted = userMax ?? modelMax ?? DEFAULT_MAX_TOKENS
    const state = {
      maxTokens: modelMax ? Math.min(modelMax, wanted) : wanted,
      thinking: null,
      budget: 0,
      binding: false,
      display: !refused.has('display'),
      effort: refused.has('effort') ? null : effortFor(caps, this.options.effort, options.purpose),
      fallbacks: FALLBACK_MODELS.test(this.model || '') && !refused.has('fallbacks'),
      eager: !refused.has('eager'),
      cache: !refused.has('cache'),
      stripThinking: false,
      stripFallbackBlocks: false,
    }
    const types = caps?.thinking?.types
    const byDefault = ADAPTIVE_BY_DEFAULT.test(this.model || '')
    // Niveau de raisonnement de la session / conversation (utils/reasoning.js) ; « default »
    // garde le comportement de l'instance (options effort / thinking des Réglages).
    // « on » (propre à LM Studio, reste d'un changement de fournisseur) : comportement par défaut.
    const level = normalizeLevel(options.reasoning) === 'on' ? 'default' : normalizeLevel(options.reasoning)
    if (level === 'none') {
      state.effort = null
      state.thinking = refused.has('thinking') || refused.has('thinking-off') ? null : thinkingOff(types, byDefault)
      // Modèle qui réfléchit toujours : pour un titre, l'effort le plus bas en tient lieu.
      const always = refused.has('thinking-off') || types?.disabled?.supported === false
      if (!state.thinking && always && options.purpose === 'title' && !refused.has('effort')) state.effort = effortFor(caps, 'low')
    } else if (level !== 'default') {
      if (!refused.has('effort')) state.effort = effortFor(caps, level, options.purpose)
      if (!refused.has('thinking')) {
        if (types?.adaptive?.supported || (!types && byDefault)) state.thinking = 'adaptive'
        else if (types?.enabled?.supported || !types) {
          state.thinking = 'enabled'
          state.budget = ANTHROPIC_BUDGETS[level]
          fitBudget(state)
        }
      }
    } else if (!refused.has('thinking')) {
      if (types?.adaptive?.supported && (byDefault || this.options.thinking)) state.thinking = 'adaptive'
      else if (!types && byDefault) state.thinking = 'adaptive'
      else if (types?.enabled?.supported && this.options.thinking) {
        state.thinking = 'enabled'
        state.budget = Number.isInteger(this.options.thinking) && this.options.thinking >= 1024 ? this.options.thinking : DEFAULT_THINKING_BUDGET
        fitBudget(state)
      }
    }
    state.binding = (state.thinking === 'adaptive' || state.thinking === 'enabled') && !refused.has('binding')
    return state
  }

  buildParams({ messages, tools, state }) {
    const { system, messages: converted } = this.convertMessages(messages, state)
    const params = { model: this.model, max_tokens: state.maxTokens, messages: converted }
    if (system.length) {
      params.system = system.map((text) => ({ type: 'text', text }))
      // Point de cache explicite sur le préfixe figé (outils + système, rendus en tête).
      if (state.cache) params.system[params.system.length - 1].cache_control = { type: 'ephemeral' }
    }
    const toolParams = this.toolParams(tools, state)
    if (toolParams.length) params.tools = toolParams
    // Cache automatique : le point avance avec la conversation.
    if (state.cache) params.cache_control = { type: 'ephemeral' }
    const betas = []
    if (state.thinking === 'adaptive') params.thinking = { type: 'adaptive', ...(state.display ? { display: 'summarized' } : {}) }
    else if (state.thinking === 'enabled') params.thinking = { type: 'enabled', budget_tokens: state.budget }
    else if (state.thinking) params.thinking = { type: state.thinking } // disabled, between_tools
    if (params.thinking && state.binding) {
      params.thinking.block_binding = { prefix_mismatch_behavior: 'drop_block' }
      betas.push(BETA_BINDING)
    }
    if (state.effort) params.output_config = { effort: state.effort }
    if (state.fallbacks) {
      params.fallbacks = 'default'
      betas.push(BETA_FALLBACK)
    }
    if (betas.length) params.betas = betas
    return params
  }

  toolParams(tools, state) {
    const out = []
    for (const t of tools || []) {
      const fn = t?.function || t
      if (!fn || typeof fn.name !== 'string' || !fn.name) continue
      const schema = fn.parameters && typeof fn.parameters === 'object' && !Array.isArray(fn.parameters) ? fn.parameters : {}
      const tool = { name: fn.name }
      if (typeof fn.description === 'string' && fn.description) tool.description = fn.description
      tool.input_schema = schema.type === 'object' ? schema : Object.assign({ properties: {} }, schema, { type: 'object' })
      if (state.eager) tool.eager_input_streaming = true
      out.push(tool)
    }
    return out
  }

  /**
   * Historique canonique (OpenAI) → { system, messages } Anthropic :
   * systèmes de tête → `system` ; systèmes au milieu → <system-reminder> dans le tour
   * utilisateur voisin ; assistant → blocs d'origine (provider_data, même modèle) ou
   * texte visible + tool_use ; résultats d'outils consécutifs → UN message user de
   * tool_result (images et texte qui suivent dans le même message) ; data URL → image base64.
   */
  convertMessages(messages, state = {}) {
    const mapId = idMapper({ pattern: CALL_ID_RE, prefix: 'toolu_' })
    const list = (messages || []).filter((m) => m && typeof m === 'object')
    const system = []
    let i = 0
    for (; i < list.length && (list[i].role === 'system' || list[i].role === 'developer'); i++) {
      const text = textOf(list[i].content)
      if (text.trim()) system.push(text)
    }
    const out = []
    let pending = [] // rappels en attente d'un tour utilisateur
    let open = null // tool_use du dernier message assistant encore sans résultat
    const lastUser = () => (out[out.length - 1]?.role === 'user' ? out[out.length - 1] : null)
    const pushUser = (blocks) => {
      if (!blocks.length) return
      const last = lastUser()
      if (last) last.content.push(...blocks)
      else out.push({ role: 'user', content: blocks })
    }
    const flushPending = () => {
      if (!pending.length) return
      pushUser(pending.map((text) => ({ type: 'text', text })))
      pending = []
    }
    // Appel resté sans résultat (historique interrompu) : le protocole exige une paire.
    const closeOpen = () => {
      if (open?.size) pushUser([...open.keys()].map((id) => ({ type: 'tool_result', tool_use_id: id, content: 'Interrupted by user.', is_error: true })))
      open = null
    }
    for (; i < list.length; i++) {
      const m = list[i]
      if (m.role === 'system' || m.role === 'developer') {
        const reminder = asReminder(textOf(m.content))
        if (!reminder) continue
        if (!open?.size && lastUser()) lastUser().content.push({ type: 'text', text: reminder })
        else pending.push(reminder)
      } else if (m.role === 'tool') {
        const id = mapId(m.tool_call_id)
        if (open?.has(id)) {
          open.delete(id)
          pushUser([this.toolResult(id, m.content)])
          if (!open.size) {
            open = null
            flushPending()
          }
        } else {
          pushUser([{ type: 'text', text: `[Result of ${m.name || 'tool'}]\n${textOf(m.content)}` }])
        }
      } else if (m.role === 'assistant') {
        closeOpen()
        flushPending()
        const blocks = this.assistantBlocks(m, mapId, state)
        if (!blocks.length) continue
        const last = out[out.length - 1]
        if (last?.role === 'assistant') last.content.push(...blocks)
        else out.push({ role: 'assistant', content: blocks })
        const uses = blocks.filter((b) => b.type === 'tool_use')
        open = uses.length ? new Map(uses.map((b) => [b.id, b.name])) : null
      } else {
        closeOpen()
        const blocks = [...pending.map((text) => ({ type: 'text', text })), ...this.userBlocks(m.content)]
        pending = []
        pushUser(blocks)
      }
    }
    closeOpen()
    flushPending()
    if (!out.length || out[0].role !== 'user') out.unshift({ role: 'user', content: [{ type: 'text', text: '(conversation start)' }] })
    return { system, messages: out }
  }

  assistantBlocks(m, mapId, state) {
    const calls = Array.isArray(m.tool_calls) ? m.tool_calls.filter((c) => c && typeof c === 'object') : []
    const data = providerDataOf(m, 'anthropic', this.model)
    if (Array.isArray(data?.content)) {
      // Blocs d'origine rejoués à l'identique (signatures de réflexion comprises) ; seuls
      // l'id et le nom des appels suivent ceux retenus par la boucle.
      const blocks = []
      let k = 0
      let consistent = true
      for (const b of data.content) {
        if (!b || typeof b !== 'object') continue
        if (b.type === 'thinking' || b.type === 'redacted_thinking') {
          if (!state.stripThinking) blocks.push(clone(b))
        } else if (b.type === 'tool_use') {
          const call = calls[k++]
          if (!call) {
            consistent = false
            break
          }
          const input = b.input && typeof b.input === 'object' && !Array.isArray(b.input) ? clone(b.input) : {}
          blocks.push({ type: 'tool_use', id: mapId(call.id), name: call.function?.name || b.name, input })
        } else if (b.type === 'text') {
          if (typeof b.text === 'string' && b.text) blocks.push({ type: 'text', text: b.text })
        } else if (b.type === 'fallback') {
          if (!state.stripFallbackBlocks) blocks.push(clone(b))
        }
      }
      if (consistent && k === calls.length && blocks.some((b) => b.type === 'text' || b.type === 'tool_use')) return blocks
    }
    const blocks = []
    const text = stripThink(textOf(m.content))
    if (text) blocks.push({ type: 'text', text })
    for (const c of calls) {
      blocks.push({ type: 'tool_use', id: mapId(c.id), name: c.function?.name || 'tool', input: parseArguments(c.function?.arguments) })
    }
    return blocks
  }

  userBlocks(content) {
    return contentParts(content).map((p) => (p.type === 'text' ? { type: 'text', text: p.text } : imageBlock(p)))
  }

  toolResult(id, content) {
    const block = { type: 'tool_result', tool_use_id: id }
    const parts = contentParts(content)
    if (parts.length === 1 && parts[0].type === 'text') block.content = parts[0].text
    else if (parts.length) block.content = parts.map((p) => (p.type === 'text' ? { type: 'text', text: p.text } : imageBlock(p)))
    if (isErrorResult(content)) block.is_error = true
    return block
  }

  // --- Flux ---------------------------------------------------------------------------------

  async streamChat({ messages, tools = [], options = {}, signal, onToken = () => {}, onUsage }) {
    const client = this.client()
    const info = await this.modelInfo(this.model, signal)
    signal?.throwIfAborted()
    const state = this.requestState(info, options)
    const resumed = [] // blocs déjà produits avant un pause_turn
    let attempts = 0
    let continuations = 0
    for (;;) {
      const params = this.buildParams({ messages, tools, state })
      if (resumed.length) params.messages.push({ role: 'assistant', content: resumed.slice() })
      let stream
      try {
        stream = await client.beta.messages.create({ ...params, stream: true }, { signal })
      } catch (err) {
        if (signal?.aborted) throw signal.reason ?? err
        if (attempts++ < 8 && this.degrade(err, state)) continue
        throw this.translate(err)
      }
      let result
      try {
        result = await this.consume(stream, { signal, onToken })
      } catch (err) {
        if (signal?.aborted) throw signal.reason ?? err
        throw this.translate(err)
      }
      const { toolCalls, content } = finalize(result.blocks)
      if (result.stopReason === 'pause_turn' && continuations < MAX_CONTINUATIONS) {
        continuations++
        resumed.push(...content)
        continue
      }
      if (result.stopReason === 'refusal') {
        const category = result.stopDetails?.category
        const label = REFUSAL_LABELS[category] || category || 'non précisée'
        const explanation = typeof result.stopDetails?.explanation === 'string' && result.stopDetails.explanation.trim()
          ? ` ${result.stopDetails.explanation.trim()}`
          : ''
        throw new ProviderError(`Claude a refusé cette demande (catégorie : ${label}).${explanation}`, { kind: 'refusal' })
      }
      if (toolCalls.length && ['max_tokens', 'model_context_window_exceeded'].includes(result.stopReason)) {
        throw new ProviderError(
          'Appel d’outil incomplet : Claude a atteint sa limite de sortie (max_tokens) avant de finir l’appel, qui n’a pas été exécuté.',
          { kind: 'incomplete' },
        )
      }
      if (onUsage) {
        const u = result.usage
        const promptTokens = (u.input_tokens || 0) + (u.cache_read_input_tokens || 0) + (u.cache_creation_input_tokens || 0)
        const completionTokens = u.output_tokens || 0
        onUsage({ promptTokens, completionTokens, totalTokens: promptTokens + completionTokens })
      }
      const out = { toolCalls, providerData: { content: [...resumed, ...content] } }
      if (result.stopReason) out.stopReason = result.stopReason
      return out
    }
  }

  /** Événements bruts du flux → blocs, raison d'arrêt, usage ; réflexion diffusée en <think>. */
  async consume(stream, { signal, onToken }) {
    const byIndex = new Map()
    const order = []
    const usage = {}
    let stopReason = null
    let stopDetails = null
    let model = null
    let finished = false
    let thinkOpen = false
    let thinkHasText = false
    const closeThink = () => {
      if (!thinkOpen) return
      onToken('</think>')
      thinkOpen = false
    }
    const emitThinking = (block, text) => {
      if (!thinkOpen) {
        onToken('<think>')
        thinkOpen = true
        thinkHasText = false
      } else if (thinkHasText && !block.separated) {
        onToken('\n\n')
      }
      block.separated = true
      onToken(text)
      thinkHasText = true
    }
    for await (const event of stream) {
      if (!event || typeof event !== 'object') continue
      if (event.type === 'message_start') {
        model = event.message?.model || model
        mergeUsage(usage, event.message?.usage)
      } else if (event.type === 'content_block_start') {
        const cb = event.content_block || {}
        const block = { type: cb.type }
        if (cb.type === 'text') block.text = typeof cb.text === 'string' ? cb.text : ''
        else if (cb.type === 'thinking') {
          block.thinking = typeof cb.thinking === 'string' ? cb.thinking : ''
          block.signature = typeof cb.signature === 'string' ? cb.signature : ''
        } else if (cb.type === 'redacted_thinking') block.data = cb.data
        else if (cb.type === 'tool_use') {
          if (order.filter((i) => byIndex.get(i)?.type === 'tool_use').length >= 64) throw new Error('Trop d’appels d’outils dans une réponse.')
          Object.assign(block, { id: cb.id, name: cb.name, json: '', input: cb.input })
        } else if (cb.type === 'fallback') {
          Object.assign(block, { from: cb.from, to: cb.to })
          if (cb.trigger !== undefined) block.trigger = cb.trigger
        }
        if (cb.type !== 'thinking' && cb.type !== 'redacted_thinking') closeThink()
        byIndex.set(event.index, block)
        order.push(event.index)
        if (block.type === 'text' && block.text) onToken(block.text)
        if (block.type === 'thinking' && block.thinking) emitThinking(block, block.thinking)
      } else if (event.type === 'content_block_delta') {
        const block = byIndex.get(event.index)
        const d = event.delta || {}
        if (!block) continue
        if (d.type === 'text_delta' && typeof d.text === 'string') {
          block.text = (block.text || '') + d.text
          if (d.text) {
            closeThink()
            onToken(d.text)
          }
        } else if (d.type === 'thinking_delta' && typeof d.thinking === 'string') {
          block.thinking = (block.thinking || '') + d.thinking
          if (d.thinking) emitThinking(block, d.thinking)
        } else if (d.type === 'signature_delta' && typeof d.signature === 'string') {
          block.signature = d.signature
        } else if (d.type === 'input_json_delta' && typeof d.partial_json === 'string') {
          block.json = (block.json || '') + d.partial_json
          if (block.json.length > 1000000) throw new Error('Appel d’outil trop volumineux.')
        }
      } else if (event.type === 'message_delta') {
        if (event.delta?.stop_reason) stopReason = event.delta.stop_reason
        if (event.delta?.stop_details) stopDetails = event.delta.stop_details
        mergeUsage(usage, event.usage)
      } else if (event.type === 'message_stop') {
        finished = true
      }
    }
    closeThink()
    signal?.throwIfAborted()
    if (!finished) throw Object.assign(new Error('Le flux du modèle a été interrompu avant sa fin.'), { kind: 'dropped' })
    return { blocks: order.map((i) => byIndex.get(i)), stopReason, stopDetails, usage, model }
  }

  /** Ajuste la requête après un 400 corrigible ; renvoie true s'il faut réessayer. */
  degrade(err, state) {
    if (!(err instanceof sdk().APIError) || err.status !== 400) return false
    const inner = err.error?.error && typeof err.error.error === 'object' ? err.error.error : err.error
    const text = String(inner?.message || err.message || '')
    const remember = (feature) => {
      const key = this.rejectKey()
      if (!rejected.has(key)) rejected.set(key, new Set())
      rejected.get(key).add(feature)
    }
    if (!state.stripThinking && /signature/i.test(text) && /thinking/i.test(text)) {
      state.stripThinking = true
      return true
    }
    if (!state.stripFallbackBlocks && /fallback/i.test(text)) {
      if (state.fallbacks) remember('fallbacks')
      state.fallbacks = false
      state.stripFallbackBlocks = true
      return true
    }
    if (state.binding && /thinking-binding-controls|block_binding|prefix_mismatch/i.test(text)) {
      state.binding = false
      remember('binding')
      return true
    }
    if (state.eager && /eager_input_streaming/i.test(text)) {
      state.eager = false
      remember('eager')
      return true
    }
    if (state.cache && /cache_control/i.test(text)) {
      state.cache = false
      remember('cache')
      return true
    }
    if (state.effort && /output_config|effort/i.test(text)) {
      state.effort = null
      remember('effort')
      return true
    }
    const limit = /max_tokens:\s*\d+\s*>\s*(\d+)/i.exec(text)
    if (limit && Number(limit[1]) > 0 && Number(limit[1]) < state.maxTokens) {
      state.maxTokens = Number(limit[1])
      fitBudget(state)
      return true
    }
    const window = /exceed context limit:\s*(\d+)\s*\+\s*\d+\s*>\s*(\d+)/i.exec(text)
    if (window) {
      const room = Number(window[2]) - Number(window[1])
      if (room >= 1024 && room < state.maxTokens) {
        state.maxTokens = room
        fitBudget(state)
        return true
      }
    }
    if (state.thinking === 'adaptive' && state.display && /display/i.test(text)) {
      state.display = false
      remember('display')
      return true
    }
    if (state.thinking && /thinking/i.test(text)) {
      // Un modèle qui refuse de couper sa réflexion l'accepte toujours : les deux refus sont
      // retenus à part, sinon elle ne serait plus demandée (ni affichée) aux messages suivants.
      remember(state.thinking === 'disabled' || state.thinking === 'between_tools' ? 'thinking-off' : 'thinking')
      state.thinking = null
      state.binding = false
      return true
    }
    return false
  }

  /** Erreur du SDK → message français actionnable (détail d'origine conservé). */
  translate(err) {
    if (err instanceof ProviderError) return err
    const { APIError, APIConnectionError, APIConnectionTimeoutError } = sdk()
    if (err instanceof APIConnectionTimeoutError) {
      return new ProviderError(`${this.label} ne répond pas (délai dépassé) : réessayez dans un instant.`, { kind: 'network', cause: err })
    }
    if (err instanceof APIConnectionError) return networkError({ label: this.label, url: this.apiBase(), cause: err.cause || err })
    if (err instanceof APIError) {
      const inner = err.error?.error && typeof err.error.error === 'object' ? err.error.error : err.error
      const detail = typeof inner?.message === 'string' ? inner.message : err.message
      const code = [inner?.type, err.type].filter((v) => typeof v === 'string').join(' ')
      return providerError({ label: this.label, model: this.model, status: Number.isInteger(err.status) ? err.status : null, detail, code, cause: err })
    }
    return err
  }
}

/** Niveau d'effort : celui de l'instance (ramené au plus proche supporté), sinon selon l'usage. */
function effortFor(caps, requested, purpose) {
  const effort = caps?.effort
  if (!effort?.supported) return null
  const supported = EFFORTS.filter((level) => effort[level]?.supported)
  if (!supported.length) return null
  const atMost = (level) => {
    for (let i = EFFORTS.indexOf(level); i >= 0; i--) if (supported.includes(EFFORTS[i])) return EFFORTS[i]
    return supported[0]
  }
  // Seul l'effort choisi par l'utilisateur est envoyé (aucun effort d'office selon l'usage).
  void purpose
  if (EFFORTS.includes(requested)) return atMost(requested)
  return null
}

// Modèles dont la réflexion adaptative est le comportement PAR DÉFAUT de l'API : envoyer
// thinking:adaptive n'y change rien à l'inférence (on n'ajoute que l'affichage du résumé et
// la protection de l'historique). Ailleurs (Opus 4.x, Sonnet 4.6, Haiku…), la réflexion
// n'est activée que si l'utilisateur l'a demandée dans les options de l'instance.
const ADAPTIVE_BY_DEFAULT = /^claude-(opus-5|fable-5|mythos-5|sonnet-5)/

/**
 * Valeur de thinking.type qui coupe la réflexion, d'après la fiche du modèle : `disabled`,
 * `between_tools` (Sonnet 5.5), ou null quand il n'y a rien à envoyer (réflexion déjà absente
 * sans paramètre, ou modèle qui réfléchit toujours). Fiche muette : `disabled` si `guess`.
 */
function thinkingOff(types, guess) {
  if (types?.disabled?.supported) return 'disabled'
  if (types?.between_tools?.supported) return 'between_tools'
  return !types?.disabled && guess ? 'disabled' : null
}

/** Budget de réflexion « enabled » : au moins 1024 et strictement sous max_tokens. */
function fitBudget(state) {
  if (state.thinking !== 'enabled') return
  state.budget = Math.min(state.budget, state.maxTokens - 1024)
  if (state.budget < 1024) {
    state.thinking = null
    state.binding = false
  }
}

function mergeUsage(target, usage) {
  if (!usage || typeof usage !== 'object') return
  for (const key of ['input_tokens', 'output_tokens', 'cache_read_input_tokens', 'cache_creation_input_tokens']) {
    if (typeof usage[key] === 'number') target[key] = usage[key]
  }
}

function imageBlock(p) {
  if (p.data) {
    const mediaType = p.mediaType === 'image/jpg' ? 'image/jpeg' : p.mediaType
    if (IMAGE_TYPES.includes(mediaType)) return { type: 'image', source: { type: 'base64', media_type: mediaType, data: p.data } }
    return { type: 'text', text: `[Image omitted: ${p.mediaType} is not supported by this model.]` }
  }
  if (/^https?:\/\//i.test(p.url || '')) return { type: 'image', source: { type: 'url', url: p.url } }
  return { type: 'text', text: '[Image omitted: unsupported source.]' }
}

/**
 * Blocs reçus → appels d'outils et contenu à rejouer. Après un repli serveur en cours de
 * sortie, les blocs du modèle qui a décliné (réflexion, appels) situés avant la dernière
 * frontière `fallback` ne sont ni exécutés ni renvoyés ; le texte reste (référence claude-api).
 */
function finalize(blocks) {
  const boundary = blocks.map((b) => b?.type).lastIndexOf('fallback')
  const kept = boundary > 0 ? blocks.filter((b, i) => i >= boundary || b?.type === 'text') : blocks
  const toolCalls = []
  const content = []
  for (const b of kept) {
    if (!b) continue
    if (b.type === 'tool_use') {
      const input = b.input && typeof b.input === 'object' && !Array.isArray(b.input) ? b.input : {}
      toolCalls.push({ id: b.id, name: b.name, arguments: b.json.trim() ? b.json : JSON.stringify(input) })
    }
    const param = toParam(b)
    if (param) content.push(param)
  }
  return { toolCalls, content }
}

function toParam(b) {
  switch (b.type) {
    case 'text':
      return b.text ? { type: 'text', text: b.text } : null
    case 'thinking':
      return b.signature ? { type: 'thinking', thinking: b.thinking || '', signature: b.signature } : null
    case 'redacted_thinking':
      return typeof b.data === 'string' ? { type: 'redacted_thinking', data: b.data } : null
    case 'tool_use': {
      const input = b.json.trim() ? parseArguments(b.json) : b.input && typeof b.input === 'object' && !Array.isArray(b.input) ? b.input : {}
      return { type: 'tool_use', id: b.id, name: b.name, input }
    }
    case 'fallback':
      return { type: 'fallback', from: b.from, to: b.to, ...(b.trigger !== undefined ? { trigger: b.trigger } : {}) }
    default:
      return null
  }
}

/** Oublie les catalogues et refus mémorisés (tests). */
function resetAnthropicCache() {
  catalogs.clear()
  rejected.clear()
}

module.exports = { AnthropicProvider, resetAnthropicCache, BETA_BINDING, BETA_FALLBACK }
