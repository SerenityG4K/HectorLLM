'use strict'

// GET /api/reasoning?providerId=<id>&model=<model>
// Niveaux de raisonnement qu'un modèle peut respecter (avec ce qui est réellement envoyé)
// et règles de conservation du raisonnement, pour les contrôles de l'interface.
// Sans providerId : le fournisseur actif ; sans model : le modèle actif. `scope=chat` : libellés
// de la conversation (« Toute la conversation ») au lieu de ceux d'une session Hector Code.
// LM Studio : ce que le serveur annonce et règle pour ce modèle (options de raisonnement,
// Preserve Thinking) ; la conservation y est alors `preserve: []` + `preserveFixed`.

const { Router } = require('express')
const settings = require('../models/setting')
const { capabilities } = require('../utils/reasoning')
const { providerFromConfig } = require('../utils/AiProviders')

const router = Router()

router.get('/', async (req, res) => {
  const s = settings.loadSettings()
  const providerId = typeof req.query.providerId === 'string' && req.query.providerId ? req.query.providerId : s.activeProviderId
  const provider = s.providers.find((p) => p.id === providerId)
  if (!provider) return res.status(404).json({ error: `Fournisseur introuvable : ${providerId}` })
  const model = typeof req.query.model === 'string' && req.query.model ? req.query.model : s.activeModel || ''
  const scope = req.query.scope === 'chat' ? 'chat' : 'code'
  let caps = null
  try {
    const instance = providerFromConfig(provider, model)
    if (typeof instance.reasoningCapabilities === 'function') caps = await instance.reasoningCapabilities({ scope })
  } catch {
    caps = null
  }
  res.json({ providerId: provider.id, type: provider.type, model, ...(caps || capabilities(provider.type, model, { scope })) })
})

module.exports = router
