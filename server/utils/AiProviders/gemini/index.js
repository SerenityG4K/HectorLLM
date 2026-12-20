'use strict'

// Fournisseur Google Gemini — API native generateContent (clé API requise).
//   GET  {base}/v1beta/models                                   -> modèles (inputTokenLimit = contexte)
//   POST {base}/v1beta/models/{m}:streamGenerateContent?alt=sse -> flux SSE de GenerateContentResponse
// En-tête `x-goog-api-key`. Points délicats (documentation officielle, 2026-09) :
//   - les « thought signatures » sont des métadonnées attachées à n'importe quelle
//     partie : il faut renvoyer les parties du modèle EXACTEMENT telles que reçues
//     (providerData.parts) ;
//   - réponses d'outils = parties functionResponse regroupées dans UN tour user ;
//   - schémas d'outils en parametersJsonSchema (JSON Schema), repli sur un `parameters`
//     assaini (sous-ensemble OpenAPI) si l'API le refuse ;
//   - aucun paramètre d'échantillonnage n'est envoyé sauf ceux réglés par l'utilisateur.

const crypto = require('node:crypto')
const { LLMProvider } = require('../base')
const { iterateSSE, sleep, modelFetchInit, isIdleTimeout, idleTimeoutError, streamCutError } = require('../stream')
const { ProviderError, networkError, httpError, retryDelay, missingKeyError, providerError } = require('../errors')
const { providerDataOf, stripThink, contentParts, textOf, parseArguments, splitLeadingSystem, asReminder, isErrorResult } = require('../messages')
const { geminiThinking, normalizeLevel } = require('../../reasoning')

// Valeur documentée par Google pour un appel de fonction dont la signature n'existe pas
// (historique produit par un autre modèle) : saute la validation de signature.
const DUMMY_SIGNATURE = 'skip_thought_signature_validator'
const BLOCKED = ['SAFETY', 'RECITATION', 'BLOCKLIST', 'PROHIBITED_CONTENT', 'SPII', 'IMAGE_SAFETY', 'LANGUAGE']

// Cache des catalogues par (base, clé) : contexte et capacité de réflexion des modèles.
const catalogs = new Map()

class GeminiProvider extends LLMProvider {
  static get type() {
    return 'gemini'
  }

  static get label() {
    return 'Google Gemini'
  }

  static get defaultBaseUrl() {
    return 'https://generativelanguage.googleapis.com'
  }

  static get envKeys() {
    return ['GEMINI_API_KEY', 'GOOGLE_API_KEY']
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

  /** Nom de modèle sans le préfixe « models/ ». */
  get modelName() {
    return String(this.model || '').replace(/^models\//, '')
  }

  apiRoot() {
    // Tolère une base saisie avec /v1beta (ou /v1).
    return this.baseUrl.replace(/\/v1(beta)?$/i, '') + '/v1beta'
  }

  headers() {
    const key = this.resolveApiKey()
    if (!key) throw missingKeyError(this.label, this.constructor.envKeys)
    return { 'Content-Type': 'application/json', 'x-goog-api-key': key }
  }

  async request(path, { method = 'GET', body, signal } = {}) {
    const url = this.apiRoot() + path
    const headers = this.headers()
    let res
    try {
      res = await fetch(url, await modelFetchInit({ method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal }))
    } catch (err) {
      if (signal?.aborted) throw signal.reason ?? err
      if (isIdleTimeout(err)) throw idleTimeoutError(this.label, err)
      throw networkError({ label: this.label, url, cause: err })
    }
    if (!res.ok) throw await httpError(res, { label: this.label, model: this.modelName })
    return res
  }

  // --- Modèles ---------------------------------------------------------------------------

  async catalog({ refresh = false } = {}) {
    const key = `${this.apiRoot()}|${this.resolveApiKey()}`
    const hit = catalogs.get(key)
    if (hit && !refresh && Date.now() - hit.at < 10 * 60 * 1000) return hit.models
    const models = []
    let pageToken = ''
    for (let page = 0; page < 10; page++) {
      const res = await this.request(`/models?pageSize=1000${pageToken ? `&pageToken=${encodeURIComponent(pageToken)}` : ''}`)
      const data = await res.json()
      models.push(...(data.models || []))
      if (!data.nextPageToken) break
      pageToken = data.nextPageToken
    }
    catalogs.set(key, { at: Date.now(), models })
    return models
  }

  async listModels() {
    const models = await this.catalog({ refresh: true })
    return models
      .filter((m) => (m.supportedGenerationMethods || []).includes('generateContent'))
      .filter((m) => !/embedding|aqa|imagen|veo|tts|image-generation|live/i.test(m.name || ''))
      .map((m) => {
        const id = String(m.name || '').replace(/^models\//, '')
        const out = { id, label: m.displayName ? `${m.displayName} (${id})` : id }
        if (Number.isInteger(m.inputTokenLimit)) out.contextLength = m.inputTokenLimit
        return out
      })
  }

  async modelInfo(model = this.modelName) {
    try {
      const models = await this.catalog()
      return models.find((m) => String(m.name || '').replace(/^models\//, '') === model) || null
    } catch {
      return null
    }
  }

  async getContextLength(model) {
    const info = await this.modelInfo(String(model || this.modelName).replace(/^models\//, ''))
    return Number.isInteger(info?.inputTokenLimit) ? info.inputTokenLimit : null
  }

  // --- Conversion de l'historique --------------------------------------------------------

  /** Parties user (texte + images inline). */
  userParts(content) {
    const parts = []
    for (const p of contentParts(content)) {
      if (p.type === 'text') parts.push({ text: p.text })
      else if (p.data) parts.push({ inlineData: { mimeType: p.mediaType, data: p.data } })
      else parts.push({ text: `[Image: ${p.url}]` })
    }
    return parts
  }

  /** Parties d'un message assistant : celles du modèle si disponibles, sinon reconstruites. */
  modelParts(m, state) {
    const data = providerDataOf(m, 'gemini')
    if (Array.isArray(data?.parts) && data.parts.length) {
      // Parties renvoyées telles que reçues (signatures comprises) ; le k-ième appel de
      // fonction correspond au k-ième id connu de l'historique.
      const parts = JSON.parse(JSON.stringify(data.parts))
      let k = 0
      for (const p of parts) {
        if (!p?.functionCall) continue
        const known = Array.isArray(data.callIds) ? data.callIds[k] : null
        state.callIds.set(known || p.functionCall.id || p.functionCall.name, p.functionCall)
        k++
      }
      return parts
    }
    const parts = []
    const text = typeof m.content === 'string' ? stripThink(m.content) : stripThink(textOf(m.content))
    if (text) parts.push({ text })
    for (const call of m.tool_calls || []) {
      const functionCall = { name: call.function?.name || '', args: parseArguments(call.function?.arguments) }
      if (call.id) functionCall.id = call.id
      const part = { functionCall }
      if (state.dummySignatures) part.thoughtSignature = DUMMY_SIGNATURE
      parts.push(part)
      state.callIds.set(call.id || functionCall.name, functionCall)
    }
    return parts
  }

  /** Historique canonique (OpenAI) → { systemInstruction, contents }. */
  convertMessages(messages, state) {
    const { system, rest } = splitLeadingSystem(messages)
    const contents = []
    const push = (role, parts) => {
      if (!parts.length) return
      const last = contents[contents.length - 1]
      // Tours consécutifs du même rôle fusionnés (réponses d'outils + images, rappels…).
      if (last && last.role === role) last.parts.push(...parts)
      else contents.push({ role, parts })
    }
    const names = new Map()
    for (const m of rest) {
      if (!m || typeof m !== 'object') continue
      if (m.role === 'assistant') {
        for (const c of m.tool_calls || []) names.set(c.id, c.function?.name || '')
        push('model', this.modelParts(m, state))
      } else if (m.role === 'tool') {
        const name = m.name || names.get(m.tool_call_id) || 'tool'
        const call = state.callIds.get(m.tool_call_id) || state.callIds.get(name)
        const text = typeof m.content === 'string' ? m.content : JSON.stringify(m.content ?? '')
        const functionResponse = { name, response: isErrorResult(text) ? { error: text } : { output: text } }
        if (call?.id) functionResponse.id = call.id
        push('user', [{ functionResponse }])
      } else if (m.role === 'system') {
        const reminder = asReminder(textOf(m.content))
        if (reminder) push('user', [{ text: reminder }])
      } else {
        push('user', this.userParts(m.content))
      }
    }
    return { systemInstruction: system.length ? { parts: [{ text: system.join('\n\n') }] } : undefined, contents }
  }

  toolDeclarations(tools, state) {
    return (tools || []).map((t) => {
      const fn = t.function || t
      const decl = { name: fn.name, description: fn.description || '' }
      if (state.plainSchemas) decl.parameters = sanitizeSchema(fn.parameters || { type: 'object', properties: {} })
      else decl.parametersJsonSchema = stripKeys(fn.parameters || { type: 'object', properties: {} }, ['$schema'])
      return decl
    })
  }

  buildBody({ messages, tools = [], options = {} }, state) {
    const { systemInstruction, contents } = this.convertMessages(messages, state)
    const body = { contents }
    if (systemInstruction) body.systemInstruction = systemInstruction
    if (tools.length) {
      body.tools = [{ functionDeclarations: this.toolDeclarations(tools, state) }]
      body.toolConfig = { functionCallingConfig: { mode: 'AUTO' } }
    }
    const gen = {}
    // Paramètres d'échantillonnage : uniquement ceux réglés par l'utilisateur.
    if (typeof options.temperature === 'number') gen.temperature = options.temperature
    if (typeof options.topP === 'number') gen.topP = options.topP
    if (Number.isInteger(options.topK)) gen.topK = options.topK
    const maxTokens = Number.isInteger(options.maxTokens) ? options.maxTokens : this.options.maxTokens
    if (Number.isInteger(maxTokens) && maxTokens > 0) gen.maxOutputTokens = maxTokens
    // Résumés de réflexion affichés dans l'encart « raisonnement » (ne change pas la réflexion
    // elle-même), plus le niveau / budget de réflexion choisi pour la session ou la conversation.
    const thinking = state.reasoning ? geminiThinking(normalizeLevel(options.reasoning), this.model) : null
    if (state.thoughts || thinking) gen.thinkingConfig = { ...(state.thoughts ? { includeThoughts: true } : {}), ...(thinking || {}) }
    if (Object.keys(gen).length) body.generationConfig = gen
    return body
  }

  /** Ajustement après un 400 : renvoie true si une nouvelle tentative a un sens. */
  degrade(err, state) {
    if (err?.status !== 400) return false
    const text = `${err.detail || ''} ${err.message || ''}`
    if (!state.plainSchemas && /parameters_?json_?schema|parametersJsonSchema|Invalid JSON payload.*(function|schema)|Unknown name .*(schema|parameters)/i.test(text)) {
      state.plainSchemas = true
      return true
    }
    // Niveau ou budget de réflexion refusé par ce modèle : on renonce au réglage d'abord.
    if (state.reasoning && /thinking_?(level|budget)|thinkingLevel|thinkingBudget/i.test(text)) {
      state.reasoning = false
      return true
    }
    if (state.thoughts && /thinking|include_?thoughts|thought/i.test(text) && !/signature/i.test(text)) {
      state.thoughts = false
      return true
    }
    if (!state.dummySignatures && /thought_?signature/i.test(text)) {
      state.dummySignatures = true
      return true
    }
    return false
  }

  async streamChat({ messages, tools = [], options = {}, signal, onToken = () => {}, onUsage }) {
    const state = { plainSchemas: false, thoughts: true, reasoning: true, dummySignatures: false, callIds: new Map() }
    let retries = 0
    let res
    for (let attempt = 0; attempt < 8; attempt++) {
      state.callIds = new Map()
      const body = this.buildBody({ messages, tools, options }, state)
      try {
        res = await this.request(`/models/${encodeURIComponent(this.modelName)}:streamGenerateContent?alt=sse`, { method: 'POST', body, signal })
        break
      } catch (err) {
        if (signal?.aborted) throw signal.reason ?? err
        if (this.degrade(err, state)) continue
        const wait = retries < this.maxRetries ? retryDelay(err, retries) : null
        if (wait == null) throw err
        retries++
        await sleep(wait, signal)
      }
    }
    if (!res) throw new ProviderError(`${this.label} a refusé la requête après plusieurs ajustements.`, { kind: 'request' })
    return this.consume(res, { signal, onToken, onUsage })
  }

  async consume(res, { signal, onToken, onUsage }) {
    const parts = []
    const calls = []
    let usage = null
    let finishReason = null
    let inThought = false
    let received = false
    const addText = (part) => {
      const last = parts[parts.length - 1]
      const thought = part.thought === true
      if (last && last.text !== undefined && !last.functionCall && (last.thought === true) === thought && !last.thoughtSignature) {
        last.text += part.text || ''
        if (part.thoughtSignature) last.thoughtSignature = part.thoughtSignature
      } else {
        const copy = { text: part.text || '' }
        if (thought) copy.thought = true
        if (part.thoughtSignature) copy.thoughtSignature = part.thoughtSignature
        parts.push(copy)
      }
    }
    for await (const { data } of iterateSSE(res, signal)) {
      if (!data || data === '[DONE]') continue
      let obj
      try { obj = JSON.parse(data) } catch { continue }
      if (obj.error) throw providerError({ label: this.label, model: this.modelName, status: obj.error.code, detail: obj.error.message, code: obj.error.status })
      received = true
      if (obj.usageMetadata) usage = obj.usageMetadata
      if (obj.promptFeedback?.blockReason) {
        throw new ProviderError(`${this.label} a bloqué la demande (${obj.promptFeedback.blockReason}).`, { kind: 'request' })
      }
      const cand = obj.candidates?.[0]
      if (!cand) continue
      if (cand.finishReason) finishReason = cand.finishReason
      for (const part of cand.content?.parts || []) {
        if (part.functionCall) {
          const copy = JSON.parse(JSON.stringify(part))
          parts.push(copy)
          calls.push(copy.functionCall)
        } else if (typeof part.text === 'string' || part.thoughtSignature) {
          if (part.thought === true) {
            if (!inThought) { onToken('<think>'); inThought = true }
            if (part.text) onToken(part.text)
          } else if (part.text) {
            if (inThought) { onToken('</think>'); inThought = false }
            onToken(part.text)
          }
          addText(part)
        } else {
          // Parties non gérées (code exécuté, etc.) : conservées pour être renvoyées telles quelles.
          parts.push(JSON.parse(JSON.stringify(part)))
        }
      }
    }
    if (inThought) onToken('</think>')
    signal?.throwIfAborted()
    if (!received) throw streamCutError()
    if (BLOCKED.includes(finishReason) && !calls.length && !parts.some((p) => p.text && !p.thought)) {
      throw new ProviderError(`${this.label} a interrompu la réponse (${finishReason}).`, { kind: 'request' })
    }
    if (calls.length && finishReason === 'MAX_TOKENS') {
      throw new ProviderError('Appel d’outil incomplet : le modèle a atteint sa limite de sortie avant de finir l’appel, qui n’a pas été exécuté.', { kind: 'incomplete' })
    }
    if (usage && onUsage) {
      const promptTokens = usage.promptTokenCount || 0
      const completionTokens = (usage.candidatesTokenCount || 0) + (usage.thoughtsTokenCount || 0)
      onUsage({ promptTokens, completionTokens, totalTokens: usage.totalTokenCount || promptTokens + completionTokens })
    }
    const result = {
      toolCalls: calls.map((fc) => ({ id: fc.id || 'call_' + crypto.randomBytes(12).toString('hex'), name: fc.name || '', arguments: JSON.stringify(fc.args ?? {}) })),
    }
    if (finishReason) result.stopReason = finishReason
    // Parties INTACTES (jamais modifiées : signatures) + ids des appels dans l'ordre, pour
    // apparier les réponses d'outils sans toucher aux parties.
    if (parts.length) result.providerData = { parts, callIds: result.toolCalls.map((c) => c.id) }
    return result
  }
}

/** Copie profonde sans certaines clés (à tous les niveaux). */
function stripKeys(value, keys) {
  if (Array.isArray(value)) return value.map((v) => stripKeys(v, keys))
  if (!value || typeof value !== 'object') return value
  const out = {}
  for (const [k, v] of Object.entries(value)) if (!keys.includes(k)) out[k] = stripKeys(v, keys)
  return out
}

const OPENAPI_KEYS = new Set(['type', 'description', 'enum', 'properties', 'required', 'items', 'nullable', 'minItems', 'maxItems', 'minimum', 'maximum', 'anyOf', 'format'])

/** JSON Schema → sous-ensemble OpenAPI accepté par `parameters` (repli). */
function sanitizeSchema(schema) {
  if (Array.isArray(schema)) return schema.map(sanitizeSchema)
  if (!schema || typeof schema !== 'object') return schema
  const out = {}
  for (const [k, v] of Object.entries(schema)) {
    if (!OPENAPI_KEYS.has(k)) continue
    if (k === 'type' && Array.isArray(v)) {
      const types = v.filter((t) => t !== 'null')
      out.type = String(types[0] || 'string').toUpperCase()
      if (v.includes('null')) out.nullable = true
    } else if (k === 'type') out.type = String(v).toUpperCase()
    else if (k === 'properties') out.properties = Object.fromEntries(Object.entries(v || {}).map(([name, s]) => [name, sanitizeSchema(s)]))
    else if (k === 'items' || k === 'anyOf') out[k] = sanitizeSchema(v)
    else if (k === 'format') { if (['enum', 'date-time', 'int32', 'int64', 'float', 'double'].includes(v)) out.format = v }
    else out[k] = v
  }
  if (schema.const !== undefined && !out.enum) out.enum = [schema.const]
  return out
}

function resetGeminiCache() {
  catalogs.clear()
}

module.exports = { GeminiProvider, sanitizeSchema, resetGeminiCache, DUMMY_SIGNATURE }
