'use strict'

// Provider Ollama — API native (https://github.com/ollama/ollama/blob/main/docs/api.md).
//   GET  {baseUrl}/api/tags   -> modèles installés
//   POST {baseUrl}/api/chat   -> chat en streaming (NDJSON)

const { LLMProvider } = require('../base')
const { fetchOrThrow, iterateLines, streamCutError } = require('../stream')
const { ProviderError } = require('../errors')
const { replayedReasoning, keepsReasoning, stripThink } = require('../messages')
const { ollamaThink, normalizeLevel } = require('../../reasoning')
const { sizeFrom } = require('../../modelSize')

class OllamaProvider extends LLMProvider {
  static get type() {
    return 'ollama'
  }

  static get label() {
    return 'Ollama'
  }

  static get defaultBaseUrl() {
    return 'http://127.0.0.1:11434'
  }

  async listModels() {
    const res = await fetchOrThrow(`${this.baseUrl}/api/tags`, { method: 'GET' })
    const data = await res.json()
    return (data.models || []).map((m) => ({ id: m.name, label: m.name }))
  }

  async streamChat({ messages, tools = [], options = {}, signal, onToken, onUsage }) {
    const keep = keepsReasoning(messages, options.preserveThinking)
    const think = ollamaThink(normalizeLevel(options.reasoning), this.model)
    const res = await fetchOrThrow(`${this.baseUrl}/api/chat`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        model: this.model,
        messages: messages.map((message, i) => {
          // provider_data : donnée interne des boucles, jamais envoyée. Le raisonnement repart
          // dans `thinking` (champ natif d'Ollama) selon la règle de conservation, jamais
          // dans le texte.
          const reasoning = message.role === 'assistant' && keep(i) ? replayedReasoning(message, 'ollama', this.model) : ''
          const { provider_data: _internal, ...m } = message
          if (m.role === 'assistant' && typeof m.content === 'string') m.content = stripThink(m.content)
          if (reasoning) m.thinking = reasoning
          if (m.role === 'tool') {
            m.tool_name = m.name
            delete m.name
            delete m.tool_call_id
          }
          if (m.tool_calls) m.tool_calls = m.tool_calls.map((call) => {
            let args
            try { args = JSON.parse(call.function.arguments) } catch { args = { invalid_json: call.function.arguments } }
            return { function: { name: call.function.name, arguments: args } }
          })
          if (Array.isArray(m.content)) {
            m.images = m.content.filter((p) => p.type === 'image_url').map((p) => p.image_url.url.split(',')[1])
            m.content = m.content.filter((p) => p.type === 'text').map((p) => p.text).join('\n')
          }
          return m
        }),
        ...(tools.length ? { tools } : {}),
        // Niveau de raisonnement choisi : `think` (booléen, ou niveau pour gpt-oss).
        ...(think !== undefined ? { think } : {}),
        stream: true,
        // Ollama attend les paramètres d'inférence sous la clé `options`. Seules les
        // valeurs réglées par l'utilisateur partent (undefined = omis) : sinon ce sont
        // les réglages du modèle (Modelfile) qui s'appliquent.
        options: {
          temperature: options.temperature,
          top_p: options.topP,
          top_k: options.topK,
          min_p: options.minP,
          repeat_penalty: options.repeatPenalty,
          num_predict: options.maxTokens,
        },
      }),
      signal,
    })

    const calls = []
    let completed = false
    let inReasoning = false
    for await (const line of iterateLines(res, signal)) {
      const trimmed = line.trim()
      if (!trimmed) continue
      let obj
      try {
        obj = JSON.parse(trimmed)
      } catch {
        continue
      }
      if (obj.error) throw new Error(obj.error)
      if (obj.message?.thinking) {
        if (!inReasoning) { onToken('<think>'); inReasoning = true }
        onToken(obj.message.thinking)
      }
      const piece = obj.message?.content
      if (piece) {
        if (inReasoning) { onToken('</think>'); inReasoning = false }
        onToken(piece)
      }
      for (const call of obj.message?.tool_calls || []) {
        if (calls.length >= 16) throw new Error('Trop d’appels d’outils dans une réponse.')
        const args = typeof call.function?.arguments === 'string' ? call.function.arguments : JSON.stringify(call.function?.arguments ?? {})
        const name = call.function?.name || ''
        if (args.length > 300000 || name.length > 100) throw new Error('Appel d’outil trop volumineux.')
        calls.push({ id: call.id, name, arguments: args })
      }
      if (obj.done) {
        completed = true
        if (calls.length && obj.done_reason === 'length') throw new ProviderError('Appel d’outil incomplet : limite du modèle atteinte.', { kind: 'incomplete' })
        // Le chunk final porte les compteurs de tokens.
        if (onUsage && (obj.prompt_eval_count != null || obj.eval_count != null)) {
          const promptTokens = obj.prompt_eval_count || 0
          const completionTokens = obj.eval_count || 0
          onUsage({ promptTokens, completionTokens, totalTokens: promptTokens + completionTokens })
        }
        break
      }
    }
    if (inReasoning) onToken('</think>')
    signal?.throwIfAborted()
    if (!completed) throw streamCutError()
    return { toolCalls: calls }
  }

  // /api/show renvoie model_info avec une clé "<arch>.context_length".
  async getContextLength(model) {
    try {
      const res = await fetchOrThrow(`${this.baseUrl}/api/show`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ model: model || this.model }),
      })
      const data = await res.json()
      const info = data.model_info || {}
      const key = Object.keys(info).find((k) => k.endsWith('.context_length'))
      return key ? info[key] : null
    } catch {
      return null
    }
  }

  // /api/show : general.parameter_count (exact), sinon details.parameter_size (« 8.0B »).
  async getModelSize(model) {
    try {
      const target = model || this.model
      const res = await fetchOrThrow(`${this.baseUrl}/api/show`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ model: target }),
      })
      const data = await res.json()
      return sizeFrom({
        exact: data?.model_info?.['general.parameter_count'],
        texts: [data?.details?.parameter_size, target],
        source: 'server',
      })
    } catch {
      return null
    }
  }
}

module.exports = { OllamaProvider }
