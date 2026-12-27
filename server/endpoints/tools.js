'use strict'
const { Router } = require('express')
const settings = require('../models/setting')
const conversations = require('../models/conversation')
const { registry } = require('../utils/tools')
const router = Router()

router.get('/', (_req, res) => {
  const cfg = settings.loadSettings()
  res.json({
    tools: registry.filter((t) => !t.legacy).map((t) => ({ name: t.externalName || t.name, wireName: t.name, label: t.label, group: t.group, enabled: cfg.tools.enabled && !!t.enabled(cfg), deferred: !t.core })),
    connectors: require('../utils/tools/mcp').chatConnectors(cfg).map((c) => ({ id: c.id, name: c.name })),
  })
})
router.post('/answer', (req, res) => {
  const { conversationId, messageId, toolCallId, answer } = req.body || {}
  const conv = conversations.getConversation(conversationId)
  if (!conv || conv.closedAt) return res.status(409).json({ error: 'Conversation introuvable ou clôturée.' })
  const msg = conv.messages.find((m) => m.id === messageId)
  const event = msg?.toolEvents.find((e) => e.id === toolCallId && e.result?.widget?.type === 'ask')
  if (!event || typeof answer !== 'string' || !answer.trim() || answer.length > 2000) return res.status(400).json({ error: 'Réponse invalide.' })
  if (event.userAnswer) return res.status(409).json({ error: 'Cette question a déjà une réponse.' })
  event.userAnswer = answer.trim()
  conversations.updateToolEvents(conversationId, messageId, msg.toolEvents)
  // Une option vient du modèle, une réponse libre de l'utilisateur : web_fetch n'ouvre que les
  // adresses de la seconde (utils/tools/urlTrust.js, userText).
  const { question, options } = event.result.widget
  const chosen = (options || []).some((option) => String(option).trim() === event.userAnswer)
  res.json({ ok: true, prompt: `${question}\n${chosen ? 'Mon choix' : 'Ma réponse'} : ${event.userAnswer}` })
})
// Accord de l'utilisateur pour un appel d'outil de connecteur (politique « demander »).
router.post('/approve', (req, res) => {
  const { conversationId, toolCallId, decision } = req.body || {}
  if (typeof conversationId !== 'string' || !conversationId || typeof toolCallId !== 'string' || !toolCallId) return res.status(400).json({ error: 'Demande invalide.' })
  try {
    const found = require('../utils/tools/approvals').answer({ conversationId, toolCallId, decision })
    if (!found) return res.status(409).json({ error: 'Cette demande n’attend plus de réponse (tour terminé ou annulé).' })
    res.json({ ok: true })
  } catch (err) {
    res.status(err.status || 400).json({ error: err.message })
  }
})
module.exports = router
