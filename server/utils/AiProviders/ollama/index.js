'use strict'

// Provider Ollama — API native (https://github.com/ollama/ollama/blob/main/docs/api.md).
//   GET  {baseUrl}/api/tags   -> modèles installés
//   POST {baseUrl}/api/chat   -> chat en streaming (NDJSON)
//   GET  {baseUrl}/api/ps     -> modèles chargés, avec leur fenêtre (context_length)
//   POST {baseUrl}/api/show   -> fiche d'un modèle (réglages du Modelfile, maximum, taille)
//
// Fenêtre de contexte : Ollama la choisit au chargement (4k sous 24 Go de mémoire vidéo), bien
// en dessous du maximum du modèle, et coupe en silence le début d'une conversation plus longue.
// Seule celle de /api/ps est donc sûre. Hector n'envoie pas `num_ctx` : elle se règle dans
// Ollama (réglage de l'appli, OLLAMA_CONTEXT_LENGTH, Modelfile).

const { LLMProvider } = require('../base')
const { fetchOrThrow, iterateLines, streamCutError } = require('../stream')
const { ProviderError, streamedError } = require('../errors')
const { replayedReasoning, keepsReasoning, stripThink } = require('../messages')
const { ollamaThink, normalizeLevel } = require('../../reasoning')
const { sizeFrom } = require('../../modelSize')

/** Nom complet et comparable : « llama3 » = « llama3:latest » = « registry.ollama.ai/library/llama3:latest ». */
function fullName(model) {
  const name = String(model || '').trim().toLowerCase().replace(/^registry\.ollama\.ai\//, '').replace(/^library\//, '')
  return /:[^/]*$/.test(name) ? name : `${name}:latest`
}

const positive = (n) => (Number.isInteger(n) && n > 0 ? n : null)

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

  async get(path) {
    const res = await fetchOrThrow(this.baseUrl + path, { method: 'GET' }, this.who)
    return res.json()
  }

  /** Fiche d'un modèle installé (POST /api/show ; ne le charge pas). */
  async show(model) {
    const res = await fetchOrThrow(`${this.baseUrl}/api/show`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ model }),
    }, { ...this.who, model })
    return res.json()
  }

  async listModels() {
    const data = await this.get('/api/tags')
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
    }, this.who)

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
      if (obj.error) throw streamedError(obj.error, this.who)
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

  // Fenêtre choisie au chargement : le même modèle peut être rechargé avec une autre.
  get contextTtl() {
    return 5000
  }

  get loadsModels() {
    return true
  }

  /**
   * Fenêtre du modèle chargé (/api/ps). Pas chargé, ou Ollama trop ancien pour la dire : le
   * `num_ctx` de son Modelfile, sinon inconnue ; jamais le maximum du modèle, sauf pour un modèle
   * hébergé par Ollama (jamais chargé ici, et servi avec son maximum).
   */
  async getContextLength(model) {
    try {
      const target = model || this.model
      const { models } = await this.get('/api/ps')
      const name = fullName(target)
      const loaded = (Array.isArray(models) ? models : []).find((m) => m && [m.name, m.model].some((n) => n && fullName(n) === name))
      if (positive(loaded?.context_length)) return loaded.context_length

      const data = await this.show(target)
      const max = positive(Object.entries(data?.model_info || {}).find(([k]) => k.endsWith('.context_length'))?.[1])
      if (data?.remote_host || data?.remote_model) return max
      const set = positive(Number(/^\s*num_ctx\s+"?(\d+)"?\s*$/m.exec(data?.parameters || '')?.[1]))
      // Au-delà du maximum du modèle, Ollama ramène la fenêtre à ce maximum.
      return set && max ? Math.min(set, max) : set
    } catch {
      return null
    }
  }

  // /api/show : general.parameter_count (exact), sinon details.parameter_size (« 8.0B »).
  async getModelSize(model) {
    try {
      const target = model || this.model
      const data = await this.show(target)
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
