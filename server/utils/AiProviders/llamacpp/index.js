'use strict'

// Provider llama.cpp — llama-server : API compatible OpenAI + routes natives.
// La baseUrl inclut /v1 (ex. http://127.0.0.1:8080/v1) ; les routes natives sont à la racine.
//   GET  /models            -> modèles ; en mode routeur (--models-dir, --models-preset) chacun
//                              porte son état (status.value : loaded, loading, unloaded,
//                              sleeping…) et ses arguments (status.args) ; sinon un seul, celui
//                              de -m (id = chemin du fichier, ou --alias)
//   GET  /props             -> fenêtre d'un emplacement (default_generation_settings.n_ctx),
//                              capacités du gabarit (chat_template_caps), modalités, veille ;
//                              en mode routeur, `?model=` choisit le modèle (chargé seulement)
//   POST {baseUrl}/chat/completions -> chat en streaming (SSE) ; en mode routeur, `model`
//                              choisit le modèle, chargé à la demande (--models-autoload)
//
// Fenêtre de contexte : celle d'un emplacement (une requête ne peut pas dépasser son slot ;
// -c divisé par --parallel sans --kv-unified), lue dans /props, sinon meta.n_ctx de /v1/models,
// sinon -c / --ctx-size des arguments d'un modèle du routeur pas encore chargé.
//
// Raisonnement (vérifié sur b13171, déc. 2026) :
//   - `reasoning_effort` par requête est transmis au gabarit ; `none` coupe la réflexion ; un
//     niveau que le gabarit ne rend pas est refusé (400). Hector n'envoie que les niveaux
//     annoncés dans chat_template_caps.reasoning_effort_levels (le plus proche sinon). « Par
//     défaut » n'envoie rien : --reasoning-effort et --reasoning-budget du serveur s'appliquent.
//   - le raisonnement passé, renvoyé dans reasoning_content, est replacé par le gabarit dans
//     <think>…</think> (contrairement à LM Studio, qui le recolle après un bloc vide) ;
//     chat_template_kwargs est pris par requête (preserve_thinking).

const { OpenAICompatibleProvider } = require('../openaiCompatible')
const { llamacppLevels, llamacppEffort, llamacppCapabilities } = require('../../reasoning')
const { sizeFrom } = require('../../modelSize')

// Réponses natives gardées un court instant : la liste des modèles, la fenêtre et les niveaux
// sont demandés coup sur coup (menu des modèles, début de tour).
const CACHE_TTL = 10 * 1000
const NATIVE_TIMEOUT = 8000
const cache = new Map()

function resetLlamaCppCache() {
  cache.clear()
}

/** État d'un modèle du routeur (null hors mode routeur). */
function stateOf(m) {
  const s = m?.status
  if (typeof s === 'string') return s
  return typeof s?.value === 'string' ? s.value : null
}

/** Modèle prêt à répondre sans chargement (les routes GET ne réveillent pas un modèle en veille). */
function isLoaded(m) {
  const s = stateOf(m)
  return s === 'loaded' || s === 'sleeping'
}

/** Taille de contexte passée en argument (-c N, --ctx-size N, --ctx-size=N). */
function ctxFromArgs(args) {
  if (!Array.isArray(args)) return null
  for (let i = 0; i < args.length; i++) {
    const a = String(args[i])
    const eq = /^(?:-c|--ctx-size)=(\d+)$/.exec(a)
    const n = eq ? Number(eq[1]) : (a === '-c' || a === '--ctx-size') ? Number(args[i + 1]) : NaN
    if (Number.isInteger(n) && n > 0) return n
  }
  return null
}

/** Fenêtre d'un emplacement d'après /props. */
function slotContext(props) {
  const n = props?.default_generation_settings?.n_ctx
  return Number.isInteger(n) && n > 0 ? n : null
}

/** Nom lisible : un alias, sinon le nom du fichier sans .gguf (l'id est alors un chemin). */
function labelOf(m) {
  const id = String(m?.id || '')
  const alias = Array.isArray(m?.aliases) ? m.aliases.find((a) => typeof a === 'string' && a && !/[\\/]/.test(a)) : null
  if (alias) return alias
  if (!/[\\/]/.test(id) || !/\.gguf$/i.test(id)) return id
  return id.split(/[\\/]/).pop().replace(/\.gguf$/i, '')
}

class LlamaCppProvider extends OpenAICompatibleProvider {
  static get type() {
    return 'llamacpp'
  }

  static get label() {
    return 'llama.cpp'
  }

  static get defaultBaseUrl() {
    return 'http://127.0.0.1:8080/v1'
  }

  static get defaultMaxRetries() {
    return 0
  }

  // llama.cpp nomme ce paramètre repeat_penalty.
  get repeatPenaltyKey() {
    return 'repeat_penalty'
  }

  /** Racine du serveur (routes natives), sans /v1. */
  get origin() {
    return this.baseUrl.replace(/\/v1$/i, '')
  }

  /** GET d'une route native (JSON). Lève les erreurs traduites du fournisseur. */
  async native(path, { signal } = {}) {
    const url = this.origin + path
    const headers = this.headers()
    const timeout = AbortSignal.timeout(NATIVE_TIMEOUT)
    let res
    try {
      res = await fetch(url, { method: 'GET', headers, signal: signal ? AbortSignal.any([signal, timeout]) : timeout })
    } catch (err) {
      if (signal?.aborted) throw signal.reason ?? err
      throw this.networkError(err, url)
    }
    if (!res.ok) throw await this.httpError(res)
    return res.json()
  }

  /** Même chose, gardée CACHE_TTL ms par serveur et par route. */
  async cached(path, opts) {
    const key = `${this.origin}|${this.resolveApiKey() ? 'k' : ''}|${path}`
    const hit = cache.get(key)
    if (hit && Date.now() - hit.at < CACHE_TTL) return hit.value
    const value = await this.native(path, opts)
    cache.set(key, { at: Date.now(), value })
    return value
  }

  /** { router, list } : modèles du serveur ; mode routeur si au moins un porte un état. */
  async serverModels(opts) {
    const data = await this.cached('/models', opts)
    const list = (Array.isArray(data?.data) ? data.data : []).filter((m) => m && typeof m.id === 'string' && m.id)
    return { router: list.some((m) => stateOf(m) !== null), list }
  }

  /** Entrée du modèle demandé (modèle unique : le seul servi, quel que soit l'identifiant). */
  async entry(model, opts) {
    const { router, list } = await this.serverModels(opts)
    const target = model || this.model
    const found = list.find((m) => m.id === target || (Array.isArray(m.aliases) && m.aliases.includes(target)))
    return { router, model: found || (router ? null : list[0] || null) }
  }

  /**
   * /props du modèle, ou null : en mode routeur, seulement s'il est chargé (une route GET ne
   * doit pas déclencher de chargement).
   */
  async props(model, opts) {
    try {
      const { router, model: m } = await this.entry(model, opts)
      if (router) return m && isLoaded(m) ? await this.cached(`/props?model=${encodeURIComponent(m.id)}&autoload=false`, opts) : null
      return await this.cached('/props', opts)
    } catch {
      return null
    }
  }

  /** Fenêtre d'un modèle de la liste : /props (chargé ou modèle unique), meta.n_ctx, puis -c. */
  async contextOf(m, router) {
    const live = !router || isLoaded(m) ? slotContext(await this.props(m.id)) : null
    const meta = Number.isInteger(m.meta?.n_ctx) && m.meta.n_ctx > 0 ? m.meta.n_ctx : null
    return live || meta || ctxFromArgs(m.status?.args)
  }

  /** Modèles du serveur (tous ceux du routeur, chargés ou non), avec fenêtre et état. */
  async listModels() {
    const { router, list } = await this.serverModels()
    return Promise.all(list.map(async (m) => {
      const out = { id: m.id, label: labelOf(m) }
      const contextLength = await this.contextOf(m, router)
      if (contextLength) out.contextLength = contextLength
      const state = stateOf(m)
      if (state) out.state = state
      return out
    }))
  }

  // Fenêtre fixée au lancement du serveur, ou au chargement du modèle en mode routeur.
  get contextTtl() {
    return 5000
  }

  get loadsModels() {
    return true
  }

  async getContextLength(model) {
    try {
      const { router, model: m } = await this.entry(model)
      return m ? await this.contextOf(m, router) : null
    } catch {
      return null
    }
  }

  /** Taille du modèle : meta.n_params de /models (exact), sinon son nom (alias ou fichier). */
  async getModelSize(model) {
    try {
      const target = model || this.model
      const { model: m } = await this.entry(target)
      return sizeFrom({ exact: m?.meta?.n_params, texts: [m ? labelOf(m) : null, target] })
    } catch {
      return null
    }
  }

  /** Choix de raisonnement de ce modèle d'après llama-server (chat_template_caps de /props). */
  async reasoningCapabilities({ scope = 'code' } = {}) {
    const props = await this.props(this.model)
    return llamacppCapabilities(props?.chat_template_caps || null, { scope })
  }

  effortFor(level) {
    return llamacppEffort(level, this.effortLevels || [])
  }

  async streamChat(args) {
    // Niveaux acceptés par le gabarit, pour n'envoyer qu'un reasoning_effort qu'il rend.
    const props = await this.props(this.model, { signal: args?.signal })
    this.effortLevels = llamacppLevels(props?.chat_template_caps)
    return super.streamChat(args)
  }
}

module.exports = { LlamaCppProvider, resetLlamaCppCache, labelOf, ctxFromArgs }
