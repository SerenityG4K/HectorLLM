'use strict'

// Endpoints de la mémoire persistante « memory tool ».
//   GET  /api/memory        -> { content } du document MEMORY.md (créé si absent)
//   POST /api/memory/agent  -> SSE : exécute l'agent mémoire sur un prompt
//
// L'agent (utils/memoryAgent.js) est le SEUL à écrire dans MEMORY.md ; l'UI ne
// fait que lui soumettre des prompts. Le flux SSE émet :
//   event: step     data: {"tool":"…","summary":"…"}   (étapes/outils, UX live)
//   event: memory   data: {"content":"…"}              (MEMORY.md à jour)
//   event: message  data: {"text":"…"}                 (réponse finale de l'agent)
//   event: done     data: {}
//   event: error    data: {"message":"…"}
//   GET  /api/memory/import -> { sources, prompt, maxChars } (guide de l'import)
//   POST /api/memory/import -> SSE : importe la mémoire d'un autre assistant (mêmes
//        événements, plus « progress » {"part","parts"} ; « message » = bilan en français)

const { Router } = require('express')
const settings = require('../models/setting')
const memoryDoc = require('../models/memoryDoc')
const memoryLog = require('../models/memoryLog')
const convo = require('../models/conversation')
const runtime = require('../utils/runtimeState')
const { runMemoryAgent, ingestConversation, reviewRecentMemory, importMemory, IMPORT_SOURCES, EXPORT_PROMPT, IMPORT_MAX_CHARS } = require('../utils/memoryAgent')
const { providerFromConfig } = require('../utils/AiProviders')

const router = Router()
router.get('/files', (_req, res) => res.json({ files: require('../models/memoryFiles').listFiles() }))
router.get('/file', (req, res) => {
  try { res.json({ path: req.query.path, content: require('../models/memoryFiles').read(req.query.path) }) }
  catch (e) { res.status(400).json({ error: e.message }) }
})

function sse(res, event, data) {
  res.write(`event: ${event}\n`)
  res.write(`data: ${JSON.stringify(data)}\n\n`)
}

// GET /api/memory -> contenu du document (créé avec un gabarit s'il manque).
router.get('/', (_req, res) => {
  res.json({ content: memoryDoc.readMemory() })
})

// POST /api/memory/agent -> SSE
router.post('/agent', async (req, res) => {
  const { providerId, model, messages } = req.body || {}
  if (!providerId || !model || !Array.isArray(messages) || messages.length === 0) {
    return res.status(400).json({ error: 'Requête agent mémoire invalide.' })
  }

  const cfg = settings.getProvider(providerId)
  if (!cfg) return res.status(404).json({ error: `Fournisseur introuvable : ${providerId}` })

  res.writeHead(200, {
    'Content-Type': 'text/event-stream',
    'Cache-Control': 'no-cache',
    Connection: 'keep-alive',
    'X-Accel-Buffering': 'no',
  })
  res.flushHeaders?.()

  let provider
  try {
    provider = providerFromConfig(cfg, model)
  } catch (err) {
    sse(res, 'error', { message: err.message })
    return res.end()
  }

  const controller = new AbortController()
  let finished = false
  res.on('close', () => {
    if (!finished) controller.abort()
  })

  // Prompt de l'utilisateur (contexte de l'entrée de journal côté « user »).
  const userPrompt =
    [...messages].reverse().find((m) => m.role === 'user')?.content || ''

  try {
    const { message, ops } = await runMemoryAgent({
      provider,
      messages,
      userName: settings.loadSettings().userName,
      signal: controller.signal,
      onStep: (step) => sse(res, 'step', step),
      onMemory: (content) => sse(res, 'memory', { content }),
    })
    // Journalise les modifications demandées par l'utilisateur (flag « user »).
    if (ops && ops.length) {
      memoryLog.appendEntry({ source: 'user', context: userPrompt, ops })
    }
    // Garantit que l'UI affiche l'état final du document.
    sse(res, 'memory', { content: memoryDoc.readMemory() })
    sse(res, 'message', { text: message })
    finished = true
    sse(res, 'done', {})
    try {
      res.end()
    } catch {
      /* noop */
    }
  } catch (err) {
    if (controller.signal.aborted) {
      try {
        res.end()
      } catch {
        /* noop */
      }
      return
    }
    sse(res, 'error', { message: err.message || String(err) })
    try {
      res.end()
    } catch {
      /* noop */
    }
  }
})

// GET /api/memory/import -> sources proposées, prompt d'export, taille maximale.
router.get('/import', (_req, res) => {
  res.json({ sources: IMPORT_SOURCES, prompt: EXPORT_PROMPT, maxChars: IMPORT_MAX_CHARS })
})

function plural(n, one, many) {
  return `${n} ${n > 1 ? many : one}`
}

// POST /api/memory/import { source, text, providerId?, model? } -> SSE. L'agent mémoire range
// l'export partie par partie, sans rien retirer ; une entrée de journal « import » (annulable).
// Fermer le flux arrête l'import (ce qui est déjà rangé reste, et entre au journal).
router.post('/import', async (req, res) => {
  const { source, text } = req.body || {}
  const sourceId = IMPORT_SOURCES.some((s) => s.id === source) ? source : 'other'
  if (typeof text !== 'string' || !text.trim()) return res.status(400).json({ error: 'Rien à importer : collez la réponse de l’autre assistant ou ajoutez des fichiers.' })
  if (text.length > IMPORT_MAX_CHARS) return res.status(400).json({ error: `Export trop long (${IMPORT_MAX_CHARS.toLocaleString('fr-FR')} caractères au plus) : importez-le en plusieurs fois.` })
  const appSettings = settings.loadSettings()
  const providerId = req.body.providerId || appSettings.activeProviderId
  const model = req.body.model || appSettings.activeModel
  const cfg = providerId ? settings.getProvider(providerId) : null
  if (!cfg || !model) return res.status(400).json({ error: 'Choisissez un fournisseur et un modèle actifs (Réglages) pour importer une mémoire.' })
  let provider
  try { provider = providerFromConfig(cfg, model) } catch (err) { return res.status(400).json({ error: err.message }) }
  if (!runtime.beginIngest()) return res.status(409).json({ error: 'L’agent mémoire travaille déjà (passe automatique) : réessayez dans un instant.' })

  res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-cache', Connection: 'keep-alive', 'X-Accel-Buffering': 'no' })
  res.flushHeaders?.()
  const controller = new AbortController()
  let finished = false
  res.on('close', () => { if (!finished) controller.abort() })
  const label = (IMPORT_SOURCES.find((s) => s.id === sourceId) || {}).label || 'Autre'
  let result = { ops: [], messages: [], parts: 0 }
  try {
    result = await importMemory({
      provider,
      text,
      source: sourceId,
      userName: appSettings.userName,
      signal: controller.signal,
      onStep: (step) => sse(res, 'step', step),
      onMemory: (content) => sse(res, 'memory', { content }),
      onProgress: (p) => sse(res, 'progress', p),
    })
  } catch (err) {
    if (!controller.signal.aborted) sse(res, 'error', { message: err.message || String(err) })
  } finally {
    runtime.endIngest()
  }
  const { ops } = result
  if (ops.length) memoryLog.appendEntry({ source: 'import', context: `Import depuis ${sourceId === 'other' ? 'un autre assistant' : label}`, ops })
  if (controller.signal.aborted) {
    try { res.end() } catch { /* noop */ }
    return
  }
  const added = ops.filter((o) => o.type === 'add').length
  const updated = ops.filter((o) => o.type === 'update').length
  const head = ops.length
    ? `Import terminé : ${plural(added, 'souvenir ajouté', 'souvenirs ajoutés')}${updated ? `, ${plural(updated, 'mis à jour', 'mis à jour')}` : ''}.`
    : 'Import terminé : rien de nouveau à retenir (tout est déjà en mémoire, ou rien ne vous concernait).'
  sse(res, 'memory', { content: memoryDoc.readMemory() })
  sse(res, 'message', { text: [head, ...result.messages].join('\n\n'), added, updated, parts: result.parts })
  finished = true
  sse(res, 'done', {})
  try { res.end() } catch { /* noop */ }
})

// GET /api/memory/log -> journal des modifications (auto + user).
router.get('/log', (_req, res) => {
  res.json({ entries: memoryLog.readLog() })
})

// POST /api/memory/log/:id/undo -> annule une entrée (applique l'inverse).
router.post('/log/:id/undo', (req, res) => {
  const result = memoryLog.undoEntry(req.params.id)
  if (!result.ok) return res.status(400).json(result)
  res.json({ ok: true, content: result.content, reverted: result.reverted, total: result.total })
})

// POST /api/memory/review -> passe mémoire AUTOMATIQUE GLOBALE : l'agent navigue
// les ~100 derniers messages (toutes discussions) et décide d'ajouter ou non.
// Déclenchée côté client par INACTIVITÉ ou TOUS LES X MESSAGES (au choix de
// l'utilisateur). Répond tout de suite et travaille en arrière-plan.
router.post('/review', async (req, res) => {
  const reason = req.body?.reason
  const appSettings = settings.loadSettings()
  const privacy = appSettings.privacy || {}
  if (!privacy.autoMemory) return res.json({ skipped: 'disabled' })
  if (runtime.isChatStreaming()) return res.json({ skipped: 'chat_busy' })

  const providerId = appSettings.activeProviderId
  const model = appSettings.activeModel
  const cfg = providerId ? settings.getProvider(providerId) : null
  if (!cfg || !model) return res.json({ skipped: 'no_model' })

  if (!runtime.beginIngest()) return res.json({ skipped: 'busy' })
  res.json({ accepted: true })

  const context =
    reason === 'idle'
      ? 'Revue automatique (inactivité)'
      : reason === 'messages'
        ? 'Revue automatique (messages)'
        : 'Revue automatique'
  try {
    const provider = providerFromConfig(cfg, model)
    const { ops } = await reviewRecentMemory({ provider, userName: appSettings.userName })
    if (ops && ops.length) {
      memoryLog.appendEntry({ source: 'auto', context, ops })
    }
  } catch (err) {
    console.error('[memory review]', err.message || err)
  } finally {
    runtime.endIngest()
  }
})

// POST /api/memory/ingest -> passe mémoire AUTOMATIQUE sur une conversation
// (déclenchée en fin de conversation côté client). Répond immédiatement et
// travaille en ARRIÈRE-PLAN ; n'agit que si l'auto est activé, qu'aucun chat ne
// streame, et que la conversation a du nouveau contenu.
router.post('/ingest', async (req, res) => {
  const { conversationId } = req.body || {}
  if (!conversationId) return res.status(400).json({ error: 'conversationId requis' })

  const appSettings = settings.loadSettings()
  const privacy = appSettings.privacy || {}
  if (!privacy.autoMemory) return res.json({ skipped: 'disabled' })
  if (runtime.isChatStreaming()) return res.json({ skipped: 'chat_busy' })
  if (!convo.needsMemorySync(conversationId)) return res.json({ skipped: 'no_new_content' })

  const providerId = appSettings.activeProviderId
  const model = appSettings.activeModel
  const cfg = providerId ? settings.getProvider(providerId) : null
  if (!cfg || !model) return res.json({ skipped: 'no_model' })

  if (!runtime.beginIngest()) return res.json({ skipped: 'busy' })

  // Répond tout de suite : la passe tourne en arrière-plan.
  res.json({ accepted: true })

  const conv = convo.getConversation(conversationId)
  const title = conv?.title || ''
  try {
    const provider = providerFromConfig(cfg, model)
    const { ops } = await ingestConversation({
      provider,
      conversationId,
      userName: appSettings.userName,
    })
    convo.markMemorySynced(conversationId)
    if (ops && ops.length) {
      memoryLog.appendEntry({ source: 'auto', context: `Fin de conversation « ${title} »`, ops })
    }
  } catch (err) {
    // Passe auto silencieuse : on n'impacte pas l'UI, on trace côté serveur.
    console.error('[memory ingest]', err.message || err)
  } finally {
    runtime.endIngest()
  }
})

module.exports = router
