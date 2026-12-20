'use strict'

// Fournisseur OpenAI (API Chat Completions, clé API requise).
//   GET  https://api.openai.com/v1/models
//   POST https://api.openai.com/v1/chat/completions   (stream: true)
// D'après la documentation officielle (2026-09) : `max_completion_tokens` (max_tokens est
// obsolète et incompatible avec les modèles de raisonnement) ; pas de `temperature` pour
// les modèles de raisonnement (gpt-5*, gpt-6*, o-series) et nouvelle tentative sans elle
// sur un 400 qui la refuse ; `reasoning_effort` optionnel ; les modèles « -pro » ne sont
// pas servis par Chat Completions ; identifiants d'appels limités à 40 caractères.

const { OpenAICompatibleProvider } = require('../openaiCompatible')
const { missingKeyError } = require('../errors')
const { stripThink, idMapper, contentParts } = require('../messages')
const { openaiEffort, normalizeLevel } = require('../../reasoning')

// Fenêtres de contexte publiées (tokens), du préfixe le plus précis au plus général.
const KNOWN_CONTEXT = [
  [/^gpt-6/, 1050000],
  [/^gpt-5\.[4-9]-(mini|nano)/, 400000],
  [/^gpt-5\.[4-9]/, 1050000],
  [/^gpt-5/, 400000],
  [/^gpt-4\.1/, 1047576],
  [/^gpt-4o/, 128000],
  [/^gpt-4-32k/, 32768],
  [/^gpt-4-(0314|0613)/, 8192],
  [/^gpt-4-/, 128000],
  [/^gpt-4$/, 8192],
  [/^gpt-3\.5-turbo/, 16385],
  [/^o1-(mini|preview)/, 128000],
  [/^o[134]/, 200000],
  [/^gpt-oss/, 131072],
]

// Modèles non conversationnels ou absents de Chat Completions.
const EXCLUDED = /embedding|whisper|tts|transcribe|dall-e|image|audio|realtime|moderation|davinci|babbage|search|computer-use|codex|deep-research|-pro(?:-|$)|sora|live|instruct|translate/i
const CHAT_MODEL = /^(gpt-|o\d|chatgpt-)/i

const IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/jpg', 'image/webp', 'image/gif']

class OpenAIProvider extends OpenAICompatibleProvider {
  static get type() {
    return 'openai'
  }

  static get label() {
    return 'OpenAI'
  }

  static get defaultBaseUrl() {
    return 'https://api.openai.com/v1'
  }

  static get envKeys() {
    return ['OPENAI_API_KEY']
  }

  static get keyRequired() {
    return true
  }

  static get cloud() {
    return true
  }

  headers() {
    const key = this.resolveApiKey()
    if (!key) throw missingKeyError(this.label, this.constructor.envKeys)
    return { 'Content-Type': 'application/json', Authorization: `Bearer ${key}` }
  }

  /** Modèles de raisonnement : gpt-5 et suivants, o1/o3/o4… */
  isReasoningModel(model = this.model) {
    const id = String(model || '').replace(/^openai\//i, '')
    return /^(o\d|gpt-(?:[5-9]|\d{2,})(?:[.-]|$))/i.test(id)
  }

  convertMessages(messages) {
    // OpenAI refuse les champs inconnus et les identifiants de plus de 40 caractères.
    const mapId = idMapper({ pattern: /^[A-Za-z0-9_-]{1,40}$/, prefix: 'call_', length: 32 })
    const out = []
    for (const m of messages || []) {
      if (!m || typeof m !== 'object') continue
      if (m.role === 'assistant') {
        const msg = { role: 'assistant', content: typeof m.content === 'string' ? stripThink(m.content) : m.content ?? '' }
        if (Array.isArray(m.tool_calls) && m.tool_calls.length) {
          msg.tool_calls = m.tool_calls.map((c) => ({
            id: mapId(c.id),
            type: 'function',
            function: { name: c.function?.name || '', arguments: typeof c.function?.arguments === 'string' ? c.function.arguments : JSON.stringify(c.function?.arguments ?? {}) },
          }))
          if (!msg.content) msg.content = null
        }
        out.push(msg)
      } else if (m.role === 'tool') {
        out.push({ role: 'tool', tool_call_id: mapId(m.tool_call_id), content: typeof m.content === 'string' ? m.content : JSON.stringify(m.content ?? '') })
      } else if (m.role === 'system' || m.role === 'developer' || m.role === 'user') {
        out.push({ role: m.role, content: userContent(m.content) })
      }
    }
    return out
  }

  buildBody({ messages, tools = [], options = {} }) {
    const reasoning = this.isReasoningModel()
    const body = {
      model: this.model,
      messages: this.convertMessages(messages),
      stream: true,
      stream_options: { include_usage: true },
    }
    if (tools.length) {
      body.tools = tools
      body.tool_choice = 'auto'
    }
    // Uniquement les valeurs réglées par l'utilisateur (jamais d'effort ni de longueur
    // choisis d'office) ; les modèles de raisonnement refusent temperature/top_p.
    if (!reasoning && typeof options.temperature === 'number') body.temperature = options.temperature
    if (!reasoning && typeof options.topP === 'number') body.top_p = options.topP
    // Niveau de raisonnement de la session / conversation, sinon celui de l'instance.
    const effort = openaiEffort(normalizeLevel(options.reasoning), this.model) ?? (typeof this.options.reasoningEffort === 'string' && this.options.reasoningEffort ? this.options.reasoningEffort : null)
    if (reasoning && effort) body.reasoning_effort = effort
    const maxTokens = Number.isInteger(options.maxTokens) ? options.maxTokens : this.options.maxTokens
    if (Number.isInteger(maxTokens) && maxTokens > 0) body.max_completion_tokens = maxTokens
    return body
  }

  providerDataFrom() {
    return null
  }

  async listModels() {
    const res = await this.request('/models')
    const data = await res.json()
    return (data.data || [])
      .filter((m) => typeof m?.id === 'string' && CHAT_MODEL.test(m.id) && !EXCLUDED.test(m.id))
      .sort((a, b) => (b.created || 0) - (a.created || 0) || a.id.localeCompare(b.id))
      .map((m) => {
        const contextLength = knownContext(m.id)
        return contextLength ? { id: m.id, label: m.id, contextLength } : { id: m.id, label: m.id }
      })
  }

  async getContextLength(model) {
    return knownContext(model || this.model)
  }
}

function knownContext(model) {
  const id = String(model || '').replace(/^openai\//i, '')
  return KNOWN_CONTEXT.find(([re]) => re.test(id))?.[1] ?? null
}

/** Contenu utilisateur : texte, ou parties multimodales (formats d'image acceptés par OpenAI). */
function userContent(content) {
  if (typeof content === 'string' || content == null) return content ?? ''
  const parts = contentParts(content).map((p) => {
    if (p.type === 'text') return { type: 'text', text: p.text }
    if (p.data && !IMAGE_TYPES.includes(p.mediaType)) return { type: 'text', text: `[Image omitted: ${p.mediaType} is not supported by this model.]` }
    return { type: 'image_url', image_url: { url: p.url } }
  })
  return parts.length ? parts : ''
}

module.exports = { OpenAIProvider, knownContext }
