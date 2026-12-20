'use strict'

// Outils partagés de conversion de l'historique canonique (format OpenAI Chat
// Completions : system / user / assistant{tool_calls} / tool) vers les formats natifs.
// Toutes les conversions sont DÉTERMINISTES : un même historique donne les mêmes
// octets d'une requête à l'autre (cache de préfixe, blocs de réflexion signés).

const crypto = require('node:crypto')

const CALL_ID_RE = /^[A-Za-z0-9_-]{1,64}$/

/** Copie des messages sans la clé interne provider_data (jamais envoyée à une API). */
function stripProviderData(messages) {
  return (messages || []).map((m) => {
    if (!m || typeof m !== 'object' || !Object.hasOwn(m, 'provider_data')) return m
    const { provider_data: _internal, ...rest } = m
    return rest
  })
}

/** Données du fournisseur rangées sur un message, si elles viennent du même type (et du même modèle si précisé). */
function providerDataOf(m, type, model) {
  const pd = m?.provider_data
  if (!pd || typeof pd !== 'object' || pd.type !== type || pd.data == null) return null
  if (model !== undefined && pd.model !== model) return null
  return pd.data
}

/** Début du tour en cours : index qui suit le dernier message user (0 s'il n'y en a pas). */
function turnStart(messages) {
  const list = messages || []
  for (let i = list.length - 1; i >= 0; i--) {
    if (list[i]?.role === 'user') return i + 1
  }
  return 0
}

/**
 * Raisonnement d'une étape (provider_data.reasoning, rangé par la boucle d'Hector Code), s'il
 * vient du même type de fournisseur (et du même modèle si précisé) ; sinon ''. À renvoyer
 * seulement pour les étapes du tour en cours (index >= turnStart), comme les gabarits Qwen.
 */
function reasoningOf(m, type, model) {
  const pd = m?.provider_data
  if (!pd || typeof pd !== 'object' || pd.type !== type || typeof pd.reasoning !== 'string' || !pd.reasoning) return ''
  if (model !== undefined && pd.model !== model) return ''
  return pd.reasoning
}

/** Raisonnement écrit dans le contenu (<think>…</think>, bloc non fermé compris), ou ''. */
function inlineThink(text) {
  const parts = []
  for (const m of String(text ?? '').matchAll(/<think>([\s\S]*?)(?:<\/think>|$)/gi)) {
    if (m[1].trim()) parts.push(m[1].trim())
  }
  return parts.join('\n\n')
}

/**
 * Règle de conservation du raisonnement (utils/reasoning.js) : renvoie le prédicat « faut-il
 * renvoyer le raisonnement du message d'index i ? ». turn : étapes du tour en cours (après le
 * dernier message user, comme les gabarits Qwen) ; session : toujours ; off : jamais.
 */
function keepsReasoning(messages, preserve = 'turn') {
  if (preserve === 'off') return () => false
  if (preserve === 'session') return () => true
  const start = turnStart(messages)
  return (i) => i >= start
}

/**
 * Raisonnement d'un message assistant à renvoyer au modèle : celui rangé par Hector Code
 * (même fournisseur et même modèle), sinon celui écrit dans le contenu (historique du chat).
 */
function replayedReasoning(m, type, model) {
  return reasoningOf(m, type, model) || (typeof m?.content === 'string' ? inlineThink(m.content) : '')
}

/** Texte visible d'une réponse : raisonnement <think>…</think> retiré (bloc non fermé inclus). */
function stripThink(text) {
  return String(text ?? '').replace(/<think>[\s\S]*?(<\/think>|$)/gi, '').trim()
}

function parseDataUrl(url) {
  const m = /^data:([^;,]+)(?:;[^,;]*)*;base64,([\s\S]*)$/i.exec(String(url || ''))
  return m ? { mediaType: m[1].trim().toLowerCase(), data: m[2].replace(/\s+/g, '') } : null
}

/** Parties normalisées d'un contenu OpenAI : [{ type:'text', text } | { type:'image', url, mediaType?, data? }]. */
function contentParts(content) {
  if (content == null) return []
  if (typeof content === 'string') return content ? [{ type: 'text', text: content }] : []
  if (!Array.isArray(content)) return [{ type: 'text', text: String(content) }]
  const parts = []
  for (const p of content) {
    if (!p) continue
    if (typeof p === 'string') {
      if (p) parts.push({ type: 'text', text: p })
    } else if (p.type === 'text' && typeof p.text === 'string') {
      if (p.text) parts.push({ type: 'text', text: p.text })
    } else if (p.type === 'image_url') {
      const url = typeof p.image_url === 'string' ? p.image_url : p.image_url?.url
      if (!url) continue
      const data = parseDataUrl(url)
      parts.push(data ? { type: 'image', url, mediaType: data.mediaType, data: data.data } : { type: 'image', url })
    }
  }
  return parts
}

/** Texte brut d'un contenu (parties texte jointes). */
function textOf(content) {
  return contentParts(content).filter((p) => p.type === 'text').map((p) => p.text).join('\n')
}

/** Arguments d'appel (chaîne JSON) → objet ; ne lève jamais (JSON invalide conservé tel quel). */
function parseArguments(args) {
  if (args && typeof args === 'object' && !Array.isArray(args)) return args
  if (typeof args !== 'string' || !args.trim()) return {}
  try {
    const value = JSON.parse(args)
    return value && typeof value === 'object' && !Array.isArray(value) ? value : { value }
  } catch {
    return { invalid_json: args }
  }
}

/**
 * Traduction déterministe des identifiants d'appels d'outils pour une requête :
 * un id conforme au motif est gardé, sinon remplacé par un hachage stable
 * (le même id donne toujours le même résultat, pour l'appel comme pour sa réponse).
 */
function idMapper({ pattern = CALL_ID_RE, prefix = 'call_', length = 24 } = {}) {
  const cache = new Map()
  return (id) => {
    const key = String(id ?? '')
    if (cache.has(key)) return cache.get(key)
    const out = key && pattern.test(key)
      ? key
      : prefix + crypto.createHash('sha256').update(key).digest('hex').slice(0, length)
    cache.set(key, out)
    return out
  }
}

/** Rappel système inséré dans un tour utilisateur (jamais de message system au milieu). */
function asReminder(text) {
  const t = String(text || '').trim()
  if (!t) return ''
  return /^<system-reminder>[\s\S]*<\/system-reminder>$/.test(t) ? t : `<system-reminder>\n${t}\n</system-reminder>`
}

/** Messages system de tête (texte) et reste de l'historique. */
function splitLeadingSystem(messages) {
  const list = Array.isArray(messages) ? messages : []
  const system = []
  let i = 0
  while (i < list.length && list[i]?.role === 'system') {
    const text = textOf(list[i].content)
    if (text.trim()) system.push(text)
    i++
  }
  return { system, rest: list.slice(i) }
}

/** Résultat d'outil qui décrit un échec (convention des boucles : <error>… ou {"error": …}). */
function isErrorResult(content) {
  const text = typeof content === 'string' ? content.trim() : ''
  if (!text) return false
  if (text.startsWith('<error>')) return true
  if (!text.startsWith('{')) return false
  try {
    const value = JSON.parse(text)
    return !!value && typeof value === 'object' && !Array.isArray(value) && Object.keys(value).length === 1 && typeof value.error === 'string'
  } catch {
    return false
  }
}

function clone(value) {
  return value == null ? value : JSON.parse(JSON.stringify(value))
}

module.exports = {
  CALL_ID_RE,
  stripProviderData,
  providerDataOf,
  reasoningOf,
  turnStart,
  inlineThink,
  keepsReasoning,
  replayedReasoning,
  stripThink,
  parseDataUrl,
  contentParts,
  textOf,
  parseArguments,
  idMapper,
  asReminder,
  splitLeadingSystem,
  isErrorResult,
  clone,
}
