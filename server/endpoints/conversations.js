'use strict'

const { Router } = require('express')
const convo = require('../models/conversation')
const reasoningLib = require('../utils/reasoning')
const { searchConversations } = require('../utils/chatSearch')

const router = Router()

// GET    /api/conversations    -> toutes les métadonnées (sans messages)
router.get('/', (_req, res) => res.json(convo.listConversations()))

// GET    /api/conversations/search?q=…&limit=30  -> discussions où figurent tous les mots
router.get('/search', async (req, res, next) => {
  // Une nouvelle lettre tapée abandonne la demande précédente.
  const left = new AbortController()
  res.on('close', () => left.abort())
  try {
    const q = typeof req.query.q === 'string' ? req.query.q : ''
    res.json(await searchConversations(q, { limit: Number(req.query.limit), signal: left.signal }))
  } catch (err) {
    if (!left.signal.aborted) next(err)
  }
})

// GET    /api/conversations/:id    -> conversation complète (avec messages, et le résumé de son
//        début s'il y en a un : { throughMessageId, text, messages, createdAt })
router.get('/:id', (req, res) => {
  const c = convo.getConversation(req.params.id)
  if (!c) return res.status(404).json({ error: 'Conversation introuvable' })
  res.json(c)
})

// POST   /api/conversations        -> crée (l'id est généré côté client)
/** `reasoning` / `preserveThinking` d'un corps de requête, validés (lève une erreur). */
function reasoningFrom(body) {
  const out = {}
  if (body.reasoning !== undefined) out.reasoning = reasoningLib.validateLevel(body.reasoning)
  if (body.preserveThinking !== undefined) out.preserveThinking = reasoningLib.validatePreserve(body.preserveThinking)
  return out
}

router.post('/', (req, res) => {
  const { id, projectId, title, providerId, model } = req.body || {}
  if (!id) return res.status(400).json({ error: 'id requis' })
  let reasoning
  try { reasoning = reasoningFrom(req.body || {}) } catch (err) { return res.status(400).json({ error: err.message }) }
  res.status(201).json(convo.createConversation({ id, projectId, title, providerId, model, ...reasoning }))
})

// PATCH  /api/conversations/:id    -> renomme, (dés)épingle, niveau et conservation du raisonnement
router.patch('/:id', (req, res) => {
  const body = req.body || {}
  let reasoning
  try { reasoning = reasoningFrom(body) } catch (err) { return res.status(400).json({ error: err.message }) }
  if (typeof body.title === 'string') convo.renameConversation(req.params.id, body.title)
  if (typeof body.pinned === 'boolean') convo.setPinned(req.params.id, body.pinned)
  if (Object.keys(reasoning).length) convo.setConversationReasoning(req.params.id, reasoning)
  res.json({ ok: true })
})

// DELETE /api/conversations/:id    -> supprime (cascade sur les messages)
router.delete('/:id', (req, res) => {
  convo.deleteConversation(req.params.id)
  // Son navigateur (onglets, profil) disparaît avec elle.
  require('../utils/tools/browser').forgetConversation(req.params.id)
  res.status(204).end()
})

// POST   /api/conversations/:id/fork   -> duplique en une nouvelle discussion
//        contenant les messages jusqu'au message `throughMessageId` inclus.
//        Corps : { newId, throughMessageId, title? }. Renvoie la nouvelle conv.
router.post('/:id/fork', (req, res) => {
  const { newId, throughMessageId, title } = req.body || {}
  if (!newId) return res.status(400).json({ error: 'newId requis' })
  const conv = convo.forkConversation({
    sourceId: req.params.id,
    throughMessageId,
    newId,
    title,
  })
  if (!conv) return res.status(404).json({ error: 'Conversation introuvable' })
  res.status(201).json(conv)
})

// PATCH  /api/conversations/:id/messages/:mid  -> modifie le contenu d'un message
router.patch('/:id/messages/:mid', (req, res) => {
  const { content } = req.body || {}
  if (typeof content !== 'string') return res.status(400).json({ error: 'content requis' })
  convo.updateMessageContent(req.params.id, req.params.mid, content)
  res.json({ ok: true })
})

// DELETE /api/conversations/:id/messages/:mid  -> supprime un message
router.delete('/:id/messages/:mid', (req, res) => {
  convo.deleteMessage(req.params.id, req.params.mid)
  res.status(204).end()
})

module.exports = router
