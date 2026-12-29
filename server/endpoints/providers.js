'use strict'

// Fournisseurs LLM (instances configurées). Les clés API ne quittent JAMAIS le serveur :
// les réponses exposent seulement `hasApiKey` et `apiKeyHint` (4 derniers caractères).
//
//   GET    /api/providers                 -> instances (vue publique)
//   GET    /api/providers/types           -> catalogue des types (préréglages de l'UI)
//   POST   /api/providers                 -> crée { type, label, baseUrl, apiKey?, options?, enabled? }
//   PATCH  /api/providers/:id             -> modifie (apiKey absent ou '' = conservée, null = effacée)
//   DELETE /api/providers/:id             -> supprime (l'actif passe à un autre fournisseur)
//   POST   /api/providers/test            -> { type, baseUrl, apiKey?, id? } → { ok, models?, error? } (rien n'est enregistré)
//   GET    /api/providers/:id/models      -> modèles disponibles
//   GET    /api/providers/:id/context     -> { contextLength } du modèle (?model=), ou null

const { Router } = require('express')
const settings = require('../models/setting')
const { providerFromConfig, providerTypes, PROVIDERS } = require('../utils/AiProviders')
const contextWindow = require('../utils/contextWindow')

const router = Router()

const LIMITS = { label: 80, baseUrl: 2048, apiKey: 4000 }

/** Valide et normalise un patch de fournisseur ; lève une erreur en français. */
function cleanPatch(body, { creating = false } = {}) {
  const b = body && typeof body === 'object' && !Array.isArray(body) ? body : {}
  const out = {}
  if (creating) {
    if (!PROVIDERS[b.type]) throw new Error(`Type de fournisseur inconnu : ${b.type}`)
    out.type = b.type
  }
  if (b.label !== undefined) {
    if (typeof b.label !== 'string' || !b.label.trim() || b.label.length > LIMITS.label) throw new Error('Nom de fournisseur invalide.')
    out.label = b.label.trim()
  }
  if (b.baseUrl !== undefined) {
    if (typeof b.baseUrl !== 'string' || b.baseUrl.length > LIMITS.baseUrl) throw new Error('URL de base invalide.')
    const url = b.baseUrl.trim()
    if (url) {
      let parsed
      try { parsed = new URL(url) } catch { throw new Error('URL de base invalide.') }
      if (!['http:', 'https:'].includes(parsed.protocol) || parsed.username || parsed.password) throw new Error('L’URL doit être en http(s), sans identifiants.')
    }
    out.baseUrl = url
  }
  if (b.apiKey !== undefined) {
    if (b.apiKey !== null && (typeof b.apiKey !== 'string' || b.apiKey.length > LIMITS.apiKey || /[\r\n\0]/.test(b.apiKey))) throw new Error('Clé API invalide.')
    out.apiKey = b.apiKey === null ? null : b.apiKey.trim()
  }
  if (b.enabled !== undefined) {
    if (typeof b.enabled !== 'boolean') throw new Error('« enabled » doit être un booléen.')
    out.enabled = b.enabled
  }
  if (b.options !== undefined) {
    if (b.options !== null && (typeof b.options !== 'object' || Array.isArray(b.options))) throw new Error('Options de fournisseur invalides.')
    const o = b.options || {}
    const opts = {}
    if (o.effort) {
      if (!['low', 'medium', 'high', 'xhigh', 'max'].includes(o.effort)) throw new Error('Effort inconnu.')
      opts.effort = o.effort
    }
    if (o.reasoningEffort) {
      if (!['minimal', 'none', 'low', 'medium', 'high', 'xhigh'].includes(o.reasoningEffort)) throw new Error('Effort de raisonnement inconnu.')
      opts.reasoningEffort = o.reasoningEffort
    }
    if (o.maxTokens !== undefined && o.maxTokens !== null && o.maxTokens !== '') {
      if (!Number.isInteger(o.maxTokens) || o.maxTokens < 1 || o.maxTokens > 1000000) throw new Error('Longueur maximale invalide (entier positif).')
      opts.maxTokens = o.maxTokens
    }
    if (o.thinking !== undefined && o.thinking !== null && o.thinking !== false) {
      if (!(o.thinking === true || (Number.isInteger(o.thinking) && o.thinking >= 1024))) throw new Error('Réglage de réflexion invalide.')
      opts.thinking = o.thinking
    }
    out.options = opts
  }
  return out
}

// GET /api/providers -> instances configurées (sans les clés)
router.get('/', (_req, res) => {
  res.json(settings.loadSettings().providers.map(settings.publicProvider))
})

// GET /api/providers/types -> types disponibles (label, URL par défaut, clé requise…)
router.get('/types', (_req, res) => res.json(providerTypes()))

// POST /api/providers -> crée une instance
router.post('/', (req, res) => {
  let patch
  try { patch = cleanPatch(req.body, { creating: true }) } catch (err) { return res.status(400).json({ error: err.message }) }
  const Provider = PROVIDERS[patch.type]
  const created = settings.createProvider({
    label: Provider.label,
    baseUrl: Provider.defaultBaseUrl,
    ...patch,
  })
  res.status(201).json(settings.publicProvider(created))
})

// POST /api/providers/test -> teste une configuration sans rien enregistrer
router.post('/test', async (req, res) => {
  const b = req.body || {}
  const stored = typeof b.id === 'string' ? settings.getProvider(b.id) : null
  const type = b.type || stored?.type
  if (!PROVIDERS[type]) return res.status(400).json({ ok: false, error: `Type de fournisseur inconnu : ${type}` })
  let patch
  try { patch = cleanPatch({ baseUrl: b.baseUrl, apiKey: b.apiKey }) } catch (err) { return res.status(400).json({ ok: false, error: err.message }) }
  // Clé non ressaisie : celle déjà enregistrée pour cette instance (jamais renvoyée).
  const apiKey = patch.apiKey || (stored?.type === type ? stored.apiKey : undefined)
  const cfg = { type, baseUrl: patch.baseUrl || stored?.baseUrl || PROVIDERS[type].defaultBaseUrl, apiKey, options: stored?.options, label: stored?.label || PROVIDERS[type].label }
  try {
    const provider = providerFromConfig(cfg)
    const models = await provider.listModels()
    res.json({ ok: true, models })
  } catch (err) {
    res.json({ ok: false, error: err.message || String(err) })
  }
})

// PATCH /api/providers/:id -> modifie une instance
router.patch('/:id', (req, res) => {
  let patch
  try { patch = cleanPatch(req.body) } catch (err) { return res.status(400).json({ error: err.message }) }
  const updated = settings.updateProvider(req.params.id, patch)
  if (!updated) return res.status(404).json({ error: `Fournisseur introuvable : ${req.params.id}` })
  res.json(settings.publicProvider(updated))
})

// DELETE /api/providers/:id -> supprime une instance
router.delete('/:id', (req, res) => {
  const next = settings.deleteProvider(req.params.id)
  if (!next) return res.status(404).json({ error: `Fournisseur introuvable : ${req.params.id}` })
  res.json({ ok: true, activeProviderId: next.activeProviderId, activeModel: next.activeModel })
})

// GET /api/providers/:id/models -> modèles dispo chez le fournisseur
router.get('/:id/models', async (req, res) => {
  try {
    const cfg = settings.getProvider(req.params.id)
    if (!cfg) {
      return res.status(404).json({ error: `Fournisseur introuvable : ${req.params.id}` })
    }
    res.json(await providerFromConfig(cfg).listModels())
  } catch (err) {
    // Serveur injoignable, clé refusée… : 502 (erreur en amont), message traduit.
    res.status(502).json({ error: err.message || String(err) })
  }
})

// GET /api/providers/:id/context?model=... -> { contextLength } (ou null)
router.get('/:id/context', async (req, res) => {
  try {
    const cfg = settings.getProvider(req.params.id)
    if (!cfg) {
      return res.status(404).json({ error: `Fournisseur introuvable : ${req.params.id}` })
    }
    const provider = providerFromConfig(cfg, req.query.model)
    // Demandée par le client quand elle a pu changer : jamais une valeur gardée.
    const contextLength = await contextWindow.read(provider, req.query.model, { fresh: true })
    res.json({ contextLength })
  } catch {
    // La taille de contexte est un bonus : on ne casse rien si indisponible.
    res.json({ contextLength: null })
  }
})

module.exports = router
