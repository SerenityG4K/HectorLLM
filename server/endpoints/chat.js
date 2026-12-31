'use strict'

// Endpoint de chat en streaming (Server-Sent Events).
//
// POST /api/chat  (corps JSON) répond en `text/event-stream` avec :
//   event: attachments data: {"messageId": "...", "attachments": [...]}  (fichiers joints rattachés)
//   event: title  data: {"title": "..."}  (premier message : avant la réponse, sinon après `done`)
//   event: summary data: {"state": "running" | "done" | "failed", ...}  (début d'une longue
//                  discussion résumé avant la réponse : utils/chatSummary.js)
//   event: token  data: {"token": "..."}
//   event: done   data: {}
//   event: error  data: {"message": "..."}
//
// Le serveur est autoritaire sur la persistance : il enregistre le message
// utilisateur puis le message assistant (contenu accumulé) en base.
//
// ANNULATION : pas d'endpoint dédié — le client ferme simplement la requête
// (AbortController). On détecte `req.close` pour annuler l'appel au LLM en amont
// et persister le contenu partiel déjà reçu.

const { Router } = require('express')
const settings = require('../models/setting')
const convo = require('../models/conversation')
const projects = require('../models/project')
const memoryDoc = require('../models/memoryDoc')
const { chatSystemPrompt } = require('../utils/systemPrompt')
const { providerFromConfig, isLocalType } = require('../utils/AiProviders')
const modelSize = require('../utils/modelSize')
const { normalizeProvider } = require('../utils/code/prompt')
const { inferenceOptions } = require('../utils/inference')
const { deriveTitle, titleBefore, titleAfter } = require('../utils/autoTitle')
const runtime = require('../utils/runtimeState')
const { getTools, definition, TOOL_PROMPT, DISCOVERY_PROMPT } = require('../utils/tools')
const { runChat } = require('../utils/tools/run')
const uploads = require('../utils/chatUploads')
const { ChatContext } = require('../utils/chatSummary')

const router = Router()

function sse(res, event, data) {
  res.write(`event: ${event}\n`)
  res.write(`data: ${JSON.stringify(data)}\n\n`)
}

/** « Sunday 6 December 2026, 01:42 (Europe/Paris) » : date et heure locales pour le modèle. */
function localNow(d = new Date()) {
  const date = d.toLocaleDateString('en-GB', { weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' })
  const time = `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
  let tz = ''
  try { tz = Intl.DateTimeFormat().resolvedOptions().timeZone || '' } catch { tz = '' }
  return `${date}, ${time}${tz ? ` (${tz})` : ''}`
}

/**
 * Le fournisseur tourne-t-il sur la machine ou le réseau local ? Type local (Ollama, LM Studio,
 * llama.cpp), sinon d'après l'hôte de sa baseUrl (serveur compatible OpenAI) ; inconnu = local.
 */
function isLocalProvider(cfg) {
  if (isLocalType(cfg.type)) return true
  const info = normalizeProvider({ type: cfg.type, baseUrl: cfg.baseUrl })
  return info?.isLocal !== false
}

/**
 * Version du prompt Chat (utils/modelSize, réglage promptProfile) : la version détaillée
 * ('small') pour tous les modèles par défaut depuis le 18 déc. 2026 ; en mode 'auto', 'large'
 * pour un modèle cloud ou local de 70B et plus (taille gardée en cache : pas d'attente à chaque
 * message), sinon 'small'.
 */
async function chatPromptProfile(cfg, model, isLocal, appSettings) {
  try {
    const { profile } = await modelSize.chooseProfile({ settings: appSettings, provider: providerFromConfig(cfg, model), model, isLocal })
    return profile
  } catch {
    return modelSize.profileSetting(appSettings) === 'auto' && !isLocal ? 'large' : modelSize.profileSetting(appSettings) === 'large' ? 'large' : 'small'
  }
}

// Tours en cours par discussion : Map<conversationId, Set<{ controller, done, close }>>.
const turns = new Map()
// Attente de la fin d'un tour coupé (un outil peut tarder à s'arrêter).
const CUT_WAIT_MS = 10000

function openTurn(conversationId) {
  const turn = { controller: new AbortController() }
  const set = turns.get(conversationId) || new Set()
  turns.set(conversationId, set.add(turn))
  turn.done = new Promise((resolve) => {
    turn.close = () => {
      set.delete(turn)
      if (!set.size && turns.get(conversationId) === set) turns.delete(conversationId)
      resolve()
    }
  })
  return turn
}

/**
 * Coupe les tours de la discussion ouverts avant celui-ci (« Envoyer maintenant ») et attend
 * qu'ils aient enregistré leur réponse partielle : le modèle la voit avant le nouveau message.
 * Seulement les plus anciens : deux envois simultanés ne se coupent pas l'un l'autre.
 */
async function cutOlderTurns(conversationId, turn) {
  const all = [...(turns.get(conversationId) || [])]
  const older = all.slice(0, all.indexOf(turn))
  if (!older.length) return
  for (const t of older) t.controller.abort()
  let timer
  await Promise.race([Promise.all(older.map((t) => t.done)), new Promise((resolve) => { timer = setTimeout(resolve, CUT_WAIT_MS) })])
  clearTimeout(timer)
}

/**
 * Exécute un tour de chat (message, régénération ou resoumission) et diffuse ses
 * événements dans `sink` : la route HTTP (flux SSE) et les tâches planifiées
 * (utils/schedules.js, collecteur en mémoire) passent par le même chemin.
 *
 * sink : { start(), send(event, data), end(), onClose(fn), destroyed }
 * `body.interrupt` : la réponse en cours dans la discussion est coupée d'abord.
 * Renvoie { status, error } si la requête est refusée avant le début du flux, sinon null.
 */
async function runChatTurn(body, sink) {
  const turn = openTurn(body?.conversationId)
  try {
    return await chatTurn(body, sink, turn)
  } finally {
    turn.close()
  }
}

async function chatTurn(body, sink, turn) {
  const { conversationId, userMessageId, assistantMessageId, providerId, model, userContent } =
    body || {}
  // Pièces jointes : images en data URL ({name, type, dataUrl}, pour les modèles de vision) et
  // fichiers envoyés au préalable ({upload: id}, POST /api/chat/uploads), jamais un chemin.
  const rawAttachments = Array.isArray(body?.attachments) ? body.attachments : []
  const images = rawAttachments
    .filter((a) => a && typeof a.dataUrl === 'string' && a.dataUrl.startsWith('data:image/'))
    .map((a) => ({ name: String(a.name || 'image').slice(0, 300), type: String(a.type || 'image/jpeg').slice(0, 100), dataUrl: a.dataUrl }))
  const uploadIds = [...new Set(rawAttachments.filter((a) => a && typeof a.upload === 'string').map((a) => a.upload))]
  // Mode régénération : on ne crée pas de message utilisateur ; on réécrit « en
  // place » le contenu d'un message assistant existant, à partir du contexte qui
  // le précède (les messages suivants restent intacts — non destructif).
  const regenerate = body?.mode === 'regenerate'
  const regenerateMessageId = body?.regenerateMessageId
  // Mode resoumission (édition d'un message utilisateur) : on met à jour le
  // texte du message édité, on COUPE tout ce qui suit (désormais caduc), puis on
  // génère une nouvelle réponse.
  // Tour lancé par une tâche planifiée (utils/schedules.js) : personne n'attend la réponse en
  // direct, et le titre choisi pour la conversation est gardé.
  const scheduledTask = body?.scheduledTask && typeof body.scheduledTask.title === 'string' ? body.scheduledTask : null
  const keepTitle = body?.keepTitle === true
  const resubmit = body?.mode === 'resubmit'
  const editMessageId = body?.editMessageId
  const editContent = body?.editContent
  // Cible où l'on accumule/diffuse : message à régénérer (place) ou nouveau.
  const targetMessageId = regenerate ? regenerateMessageId : assistantMessageId

  if (!conversationId || !providerId || !model) {
    return ({ status: 400, error: 'Requête de chat invalide.' })
  }
  if (regenerate) {
    if (!regenerateMessageId) {
      return ({ status: 400, error: 'regenerateMessageId requis pour la régénération.' })
    }
  } else if (resubmit) {
    if (!editMessageId || typeof editContent !== 'string' || !assistantMessageId) {
      return ({ status: 400, error: 'Paramètres de resoumission invalides.' })
    }
  } else if (!userMessageId || !assistantMessageId || typeof userContent !== 'string') {
    return ({ status: 400, error: 'Requête de chat invalide.' })
  }

  const cfg = settings.getProvider(providerId)
  if (!cfg) return ({ status: 404, error: `Fournisseur introuvable : ${providerId}` })
  const initialConversation = convo.getConversation(conversationId)
  if (!initialConversation) return ({ status: 404, error: 'Conversation introuvable.' })
  if (initialConversation.closedAt) return ({ status: 409, error: 'Cette conversation est clôturée. Créez une nouvelle discussion ou un fork pour continuer.' })
  if (regenerate && !initialConversation.messages.some((m) => m.id === regenerateMessageId && m.role === 'assistant')) {
    return ({ status: 400, error: 'La réponse à régénérer est introuvable.' })
  }
  if (resubmit && !initialConversation.messages.some((m) => m.id === editMessageId && m.role === 'user')) {
    return ({ status: 400, error: 'Le message à modifier est introuvable.' })
  }

  // Fichiers joints : tous doivent être encore en attente avant d'enregistrer quoi que ce soit.
  if (!regenerate && !resubmit && uploadIds.length) {
    if (uploadIds.length > uploads.MAX_FILES_PER_MESSAGE) return ({ status: 400, error: `${uploads.MAX_FILES_PER_MESSAGE} fichiers au plus par message.` })
    const missing = uploadIds.filter((id) => { try { return !uploads.exists(id) } catch { return true } })
    if (missing.length) return ({ status: 410, error: 'Un fichier joint a expiré ou a déjà été envoyé : joignez-le de nouveau.' })
  }

  // Mentions « @ » d'un nouveau message : contenu (fichiers, dossiers, extraits de sessions…)
  // joint pour le modèle ; les images (fichiers image) rejoignent les pièces jointes.
  let mentioned = { text: '', images: [], mentions: [] }
  if (!regenerate && !resubmit && Array.isArray(body?.mentions) && body.mentions.length) {
    try {
      mentioned = await require('../utils/mentions').expand(body.mentions, { mode: 'chat' })
    } catch (err) {
      mentioned = { text: `<mentions>\n[The referenced items could not be read: ${err.message}]\n</mentions>`, images: [], mentions: [] }
    }
  }
  if (body.interrupt === true) {
    await cutOlderTurns(conversationId, turn)
    // Le tour coupé a pu clore la discussion avant de s'arrêter.
    if (convo.getConversation(conversationId)?.closedAt) return ({ status: 409, error: 'Cette conversation est clôturée. Créez une nouvelle discussion ou un fork pour continuer.' })
  }
  // Fichiers joints rattachés à la discussion (uploads/…) ; leur texte part dans le contexte du
  // message, leurs images (pages d'un PDF scanné) avec les autres images.
  const files = []
  if (!regenerate && !resubmit && uploadIds.length) {
    try {
      for (const id of uploadIds) files.push(uploads.claim(id, conversationId))
    } catch (err) {
      return ({ status: 500, error: `Fichier joint illisible : ${err.message}` })
    }
  }
  const view = getTools(settings.loadSettings()).some((t) => t.name === 'view')
  const filesContext = uploads.context(files, { view })
  const allAttachments = [...images, ...files.map((f) => f.attachment), ...files.flatMap((f) => f.images), ...mentioned.images]
  const messageContext = [filesContext, mentioned.text].filter(Boolean).join('\n\n') || null

  sink.start()

  // Titre provisoire du premier message ('' : rien à titrer).
  let provisional = ''
  let projectId = null
  // Persiste le message utilisateur + met à jour les métadonnées (sauf en
  // régénération, où le message utilisateur existe déjà).
  try {
    const conv = convo.getConversation(conversationId)
    projectId = conv?.projectId || null
    if (regenerate) {
      if (!conv) {
        sink.send('error', { message: 'Conversation introuvable.' })
        return sink.end()
      }
      // Repart d'un contenu vide (réécrit à la fin) et purge l'erreur éventuelle.
      convo.updateMessageContent(conversationId, regenerateMessageId, '', null)
      convo.updateMessageTools(conversationId, regenerateMessageId, [], [])
      convo.setConversationModel(conversationId, providerId, model)
    } else if (resubmit) {
      if (!conv) {
        sink.send('error', { message: 'Conversation introuvable.' })
        return sink.end()
      }
      // Applique l'édition (et rafraîchit la date d'envoi = nouvel envoi), coupe
      // tout ce qui suit (réponses caduques), puis on génèrera une nouvelle
      // réponse à partir de l'historique mis à jour.
      convo.updateMessageContent(conversationId, editMessageId, editContent, null, {
        touchCreatedAt: true,
      })
      convo.deleteMessagesFrom(conversationId, editMessageId, { inclusive: false })
      convo.setConversationModel(conversationId, providerId, model)
    } else {
      const isFirst = !conv || conv.messages.length === 0
      convo.addMessage({ id: userMessageId, conversationId, role: 'user', content: userContent, attachments: allAttachments.length ? allAttachments : null, mentions: mentioned.mentions, context: messageContext })
      convo.setConversationModel(conversationId, providerId, model)
      if (isFirst && !keepTitle) {
        provisional = deriveTitle(userContent) || (files[0] ? deriveTitle(files[0].attachment.name) : images.length ? 'Image' : 'Nouvelle conversation')
        convo.renameConversation(conversationId, provisional)
      }
      // Pièces jointes telles qu'enregistrées (chemin des fichiers dans la discussion, pages
      // d'un PDF scanné) : le client met à jour la bulle du message.
      if (files.length) sink.send('attachments', { messageId: userMessageId, attachments: allAttachments })
    }
  } catch (err) {
    sink.send('error', { message: 'Échec d’enregistrement : ' + err.message })
    return sink.end()
  }

  // Préfixe système (ordre) : persona de base + identité (prénom) + mémoire + projet.
  const appSettings = settings.loadSettings()
  // Régénérer une réponse ne rejoue pas ses écritures mémoire déjà effectuées.
  const availableTools = getTools(appSettings, { readOnly: regenerate })
  const privacy = appSettings.privacy || {}
  const systemPrefix = []
  // Persona / cadre de comportement de Hector — injecté en tête de CHAQUE
  // conversation (bonne pratique : prompt système de base stable), dans la version du
  // modèle : petit (local de moins de 70B) ou gros (cloud, ou local de 70B et plus).
  const localModel = isLocalProvider(cfg)
  // La même version vaut pour les descriptions d'outils et les indices de leurs résultats (run.js).
  const promptProfile = await chatPromptProfile(cfg, model, localModel, appSettings)
  // Les sections du prompt propres à un outil (conversations passées, visuels, images,
  // fichiers, fin de conversation) ne partent que si l'outil est disponible ici.
  systemPrefix.push({ role: 'system', content: chatSystemPrompt(promptProfile, { tools: availableTools.map((t) => t.name) }) })
  // Le persona décrit une app locale : avec un fournisseur cloud, le modèle doit le savoir
  // pour ne pas affirmer que tout reste sur la machine.
  if (!localModel) {
    systemPrefix.push({
      role: 'system',
      content: `The active model (${model}) is a cloud model provided by ${cfg.label || cfg.type} through its API: messages in this conversation are sent to that provider over the Internet. Do not claim that the conversation stays on the user's machine.`,
    })
  }
  // Identité : le prénom (collecté à l'onboarding) doit toujours être connu du
  // modèle. Source de vérité = settings.userName ; injecté à chaque discussion.
  const userName = (appSettings.userName || '').trim()
  if (userName) {
    systemPrefix.push({ role: 'system', content: `The user's name is ${userName}.` })
  }
  if (scheduledTask) {
    systemPrefix.push({ role: 'system', content: `This conversation was started automatically by the scheduled task "${scheduledTask.title}", which the user set up in HectorLLM. Nobody is waiting for this reply live: do what the task asks now, with the available tools if needed, and write a complete, self-contained answer the user can read later. Do not ask questions and do not offer follow-ups.` })
  }
  // Instructions personnalisées (Réglages) actives pour le chat, dans l'ordre de l'utilisateur.
  const custom = require('../utils/customInstructions').promptSection(appSettings, 'chat')
  if (custom) systemPrefix.push({ role: 'system', content: custom })
  // Injection de la mémoire persistante (document MEMORY.md géré par l'agent
  // mémoire). Gouvernée par l'interrupteur « Rechercher et référencer les
  // conversations ».
  if (privacy.searchConversations !== false) {
    try {
      const memText = memoryDoc.getInjectableMemory()
      if (memText) {
        systemPrefix.push({
          role: 'system',
          content:
            "Mémoire persistante à propos de l'utilisateur (document MEMORY.md). " +
            'Utilise ces informations si elles sont pertinentes, ignore-les sinon.\n\n' +
            memText,
        })
      }
    } catch {
      /* mémoire indisponible : on continue sans */
    }
  }
  // Contexte partagé du projet.
  if (projectId) {
    const project = projects.getProject(projectId)
    if (project && project.context.trim()) {
      systemPrefix.push({ role: 'system', content: `# Project context\nShared context of the project this conversation belongs to:\n\n${project.context.trim()}` })
    }
  }
  // Connecteurs du chat : le modèle doit savoir qu'ils existent pour aller chercher leurs outils.
  const connectorLine = availableTools.length ? require('../utils/tools/mcp').promptLine(appSettings) : ''
  systemPrefix.push({ role: 'system', content: TOOL_PROMPT + (availableTools.length ? '\n' + DISCOVERY_PROMPT : '') + (connectorLine ? '\n' + connectorLine : '') + '\nInitial tools: ' +
    (availableTools.filter((t) => t.core).map((t) => t.name).join(', ') || 'none') +
    (regenerate ? '\nThis is a regeneration. Previous memory changes remain saved; memory writes are unavailable for this turn.' : '') })
  // État réel de l'accès web : le persona dit « pas de web par défaut », un petit modèle en
  // conclut sinon qu'il ne peut pas chercher alors que les outils sont là.
  const hasWeb = availableTools.some((t) => t.name === 'web_search')
  const hasFetch = availableTools.some((t) => t.name === 'web_fetch')
  systemPrefix.push({ role: 'system', content: hasWeb || hasFetch
    ? `Web access is ON in this conversation: ${[hasWeb && 'web_search', hasFetch && 'web_fetch'].filter(Boolean).join(' and ')} ${hasWeb && hasFetch ? 'are' : 'is'} available. Use ${hasWeb && hasFetch ? 'them' : 'it'} for current, changing or uncertain information (see <web_research>) instead of answering from memory.`
    : 'Web access is OFF in this conversation: no web tool is available. When the person needs current information, say so and mention they can turn on web search with the Outils button above the message box.' })
  // Date et heure locales en dernier : seule la fin du préfixe change d'une minute à l'autre
  // (le reste reste en cache côté serveur du modèle).
  systemPrefix.push({ role: 'system', content: `Current local date and time: ${localNow()}.` })

  let provider
  try {
    provider = providerFromConfig(cfg, model)
  } catch (err) {
    sink.send('error', { message: err.message })
    return sink.end()
  }

  const { controller } = turn
  let aborted = false
  let finished = false
  // IMPORTANT : on écoute `res.on('close')`, PAS `req.on('close')`.
  // req 'close' se déclenche dès que le corps de la requête est entièrement lu
  // (express.json() le consomme avant ce handler) → annulerait le flux aussitôt.
  // res 'close' ne se déclenche qu'à la fin de la réponse ou à une vraie
  // déconnexion du client ; le drapeau `finished` distingue les deux cas.
  sink.onClose(() => {
    if (finished) return
    aborted = true
    controller.abort()
  })

  // Paramètres d'inférence : ceux réglés par l'utilisateur, sinon rien (le serveur du
  // modèle décide). Aucune valeur n'est ajoutée d'office. Niveau et conservation du
  // raisonnement : ceux de la conversation (« default » : rien n'est envoyé).
  const reasoningConv = convo.getConversation(conversationId) || initialConversation
  const options = { ...inferenceOptions(appSettings) }
  if (reasoningConv?.reasoning && reasoningConv.reasoning !== 'default') options.reasoning = reasoningConv.reasoning
  if (reasoningConv?.preserveThinking && reasoningConv.preserveThinking !== 'turn') options.preserveThinking = reasoningConv.preserveThinking
  // Messages envoyés au modèle, le début d'une longue discussion étant remplacé par son résumé.
  // En régénération, on ne prend que le contexte ANTÉRIEUR au message ciblé.
  // Un seul message système : les gabarits de conversation de nombreux modèles (Jinja de
  // Qwen, Gemma…) refusent un message système qui n'est pas le premier (« System message
  // must be at the beginning »).
  const context = new ChatContext({
    conversationId, provider, model, options, signal: controller.signal,
    system: systemPrefix.map((m) => m.content).join('\n\n'),
    tools: availableTools.filter((t) => t.core).map((t) => definition(t, promptProfile)),
    beforeMessageId: regenerate ? regenerateMessageId : undefined,
    onEvent: (data) => { if (!sink.destroyed) sink.send('summary', data) },
  })
  let acc = ''
  let usage = null
  const toolEvents = []
  const toolHistory = []
  let assistantSaved = regenerate

  // Persiste la réponse assistant : réécriture en place (régénération) ou
  // insertion d'un nouveau message (échange normal).
  const persistAssistant = (content, error = null) => {
    if (assistantSaved) {
      convo.updateMessageContent(conversationId, targetMessageId, content, error)
    } else {
      convo.addMessage({ id: assistantMessageId, conversationId, role: 'assistant', content, error })
      assistantSaved = true
    }
    convo.updateMessageTools(conversationId, targetMessageId, toolEvents, toolHistory)
  }

  // Titre donné par le modèle au premier message ; un titre choisi entre-temps par
  // l'utilisateur est gardé. Un message fait d'un fichier seul est titré d'après son nom.
  const named = files.length ? `${userContent ? '\n' : ''}(Fichiers joints : ${files.map((f) => f.attachment.name).join(', ')})` : ''
  const titleInput = { provider, text: `${userContent || ''}${named}`, settings: appSettings }
  let titled = !provisional
  const applyTitle = (title) => {
    if (!title) return
    titled = true
    if (convo.getConversation(conversationId)?.title !== provisional) return
    convo.renameConversation(conversationId, title)
    sink.send('title', { title })
  }

  // Signale qu'un chat occupe le modèle : la passe mémoire automatique ne se
  // lancera pas tant que ce drapeau est levé (évite la contention GPU local).
  runtime.beginChat()
  try {
    persistAssistant('')
    if (sink.destroyed) controller.abort()
    // Le titre d'abord, le premier message ensuite (utils/autoTitle.js).
    if (!titled) applyTitle(await titleBefore({ ...titleInput, signal: controller.signal }))
    controller.signal.throwIfAborted()
    await context.fit()
    const answer = () => runChat({
      provider,
      messages: [...context.messages(), ...toolHistory],
      sources: context.sources(toolHistory),
      tools: availableTools,
      context: { conversationId, deferredTools: true, readOnly: regenerate, scheduled: !!scheduledTask, promptProfile, settings: appSettings, getSettings: settings.loadSettings, userContent: resubmit ? editContent : userContent || '' },
      journal: toolHistory,
      options,
      signal: controller.signal,
      onToken: (token) => {
        acc += token
        sink.send('token', { token })
      },
      onUsage: (u) => {
        usage = u
      },
      onTool: (event) => {
        const index = toolEvents.findIndex((e) => e.id === event.id)
        if (index === -1) toolEvents.push(event)
        else toolEvents[index] = event
        persistAssistant(acc)
        if (!sink.destroyed) sink.send('tool', event)
      },
    })
    try {
      await answer()
    } catch (err) {
      // Demande trop longue pour le modèle malgré tout : un seul autre essai, après un résumé.
      if (!(await context.recover(err, toolHistory))) throw err
      await answer()
    }
    persistAssistant(acc)
    // Met à jour le compteur de tokens de la conversation (contexte occupé).
    if (usage && usage.totalTokens != null) {
      convo.setTokenCount(conversationId, usage.totalTokens, targetMessageId)
    }
    convo.touchConversation(conversationId)
    finished = true
    // Réponse enregistrée : le titre demandé ensuite ne fait attendre personne.
    turn.close()
    sink.send('done', { tokenCount: usage?.totalTokens ?? null, closedAt: convo.getConversation(conversationId)?.closedAt })

    // Secours : pas de titre avant la réponse (image seule, modèle trop lent…), on le
    // redemande avec l'échange complet. Sans succès, le titre provisoire reste.
    if (!titled && acc) applyTitle(await titleAfter({ ...titleInput, answer: acc }))

    // Les écritures mémoire du chat sont journalisées par les outils, au moment
    // de leur exécution. L'agent mémoire dédié reste disponible séparément.

    sink.end()
  } catch (err) {
    if (aborted || controller.signal.aborted) {
      // Stop volontaire : on garde le partiel ; la connexion est déjà fermée.
      try {
        persistAssistant(acc)
        convo.touchConversation(conversationId)
      } catch {
        /* noop */
      }
      sink.end()
    } else {
      try {
        persistAssistant(acc, err.message || String(err))
      } catch {
        /* noop */
      }
      sink.send('error', { message: err.message || String(err) })
      sink.end()
    }
  } finally {
    runtime.endChat()
  }
  return null
}

/** Flux SSE d'une réponse HTTP vu comme un « sink » de runChatTurn. */
function sseSink(res) {
  return {
    start() {
      res.writeHead(200, {
        'Content-Type': 'text/event-stream',
        'Cache-Control': 'no-cache',
        Connection: 'keep-alive',
        'X-Accel-Buffering': 'no',
      })
      res.flushHeaders?.()
    },
    send: (event, data) => sse(res, event, data),
    end() {
      try { res.end() } catch { /* noop */ }
    },
    // IMPORTANT : on écoute `res.on('close')`, PAS `req.on('close')` (voir runChatTurn).
    onClose: (fn) => res.on('close', fn),
    get destroyed() { return res.destroyed },
  }
}

router.post('/', async (req, res) => {
  const refused = await runChatTurn(req.body, sseSink(res))
  if (refused) res.status(refused.status).json({ error: refused.error })
})

module.exports = router
module.exports.runChatTurn = runChatTurn
