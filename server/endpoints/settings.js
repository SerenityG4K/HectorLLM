'use strict'

const { Router } = require('express')
const settings = require('../models/setting')
const { validateSettings } = require('../utils/tools')
const { validateGeneration } = require('../utils/inference')
const customInstructions = require('../utils/customInstructions')

const router = Router()

// GET  /api/settings   -> réglages courants (fusionnés avec les défauts), SANS les clés
// API des fournisseurs LLM (seulement hasApiKey / apiKeyHint).
router.get('/', (_req, res) => res.json(settings.maskSettings(settings.loadSettings())))

// GET  /api/settings/search-providers -> fournisseurs disponibles et champs attendus.
// Le serveur reste seul à décrire les fournisseurs : l'UI n'en tient pas une copie.
router.get('/search-providers', (_req, res) => res.json({ providers: require('../utils/tools/searchProviders').catalogue() }))

// POST /api/settings   -> applique un patch et renvoie les réglages fusionnés (masqués).
// Dans `providers`, une clé absente ou vide CONSERVE la clé enregistrée (voir models/setting.js).
router.post('/', (req, res) => {
  const body = req.body || {}
  try {
    if (Object.hasOwn(body, 'tools')) validateSettings(body.tools)
    if (Object.hasOwn(body, 'code')) require('../utils/code/settings').validateCodeSettings(body.code)
    if (Object.hasOwn(body, 'generation')) validateGeneration(body.generation)
    if (Object.hasOwn(body, 'providers') && !Array.isArray(body.providers)) throw new Error('Liste de fournisseurs invalide.')
    if (Object.hasOwn(body, 'customInstructions')) customInstructions.validate(body.customInstructions)
    if (Object.hasOwn(body, 'promptProfile') && !require('../utils/modelSize').PROFILE_SETTINGS.includes(body.promptProfile)) {
      throw new Error('Version des prompts inconnue (small, auto ou large).')
    }
  } catch (err) {
    return res.status(400).json({ error: err.message })
  }
  // La liste des fournisseurs supprimés n'est gérée que par DELETE /api/providers/:id.
  // Les connecteurs ont leur propre API (/api/connectors) : jamais modifiés ici.
  const { removedProviders: _ignored, connectors: _connectors, connectorApps: _apps, ...patch } = body
  const previous = settings.loadSettings()
  const before = Object.hasOwn(patch, 'customInstructions') ? customInstructions.fingerprint(previous, 'code') : null
  const profileChanged = Object.hasOwn(patch, 'promptProfile') && require('../utils/modelSize').profileSetting(previous) !== patch.promptProfile
  if (Object.hasOwn(patch, 'customInstructions')) patch.customInstructions = customInstructions.normalize(patch.customInstructions)
  const saved = settings.saveSettings(patch)
  // Prompt système d'Hector Code figé par session : reconstruit au prochain message des
  // sessions existantes quand les instructions qui les concernent changent.
  // Idem quand la version des prompts change (small, auto, large).
  if (profileChanged || (before !== null && before !== customInstructions.fingerprint(saved, 'code'))) {
    try { require('../models/codeSession').resetSystemPrompts() } catch (err) { console.warn('[settings] prompts des sessions non réinitialisés :', err.message) }
  }
  res.json(settings.maskSettings(saved))
})

module.exports = router
