'use strict'

// DAO (modèle) conversations & messages. Toutes les fonctions sont synchrones
// (better-sqlite3) et opèrent sur la base unique exposée par utils/database.

const { getDb } = require('../utils/database')
const { normalizeLevel, normalizePreserve } = require('../utils/reasoning')

function rowToConversation(r) {
  return {
    id: r.id,
    projectId: r.project_id || null,
    title: r.title,
    providerId: r.provider_id,
    model: r.model,
    reasoning: normalizeLevel(r.reasoning),
    preserveThinking: normalizePreserve(r.preserve_thinking),
    tokenCount: r.token_count ?? 0,
    pinned: !!r.pinned,
    memorySyncedAt: r.memory_synced_at ?? 0,
    closedAt: r.closed_at || null,
    createdAt: r.created_at,
    updatedAt: r.updated_at,
  }
}

// Parse la colonne JSON `attachments` (renvoie [] si vide/invalide).
function parseAttachments(json) {
  if (!json) return []
  try {
    const arr = JSON.parse(json)
    return Array.isArray(arr) ? arr : []
  } catch {
    return []
  }
}

// Une fermeture brutale peut laisser un appel sans résultat dans le journal.
// Complète le protocole avant de le rejouer, sans réexécuter l'action incertaine.
function recoverToolHistory(history) {
  const result = []
  for (let i = 0; i < history.length; i++) {
    const message = history[i]
    if (message.role === 'tool') continue
    result.push(message)
    if (!message.tool_calls?.length) continue
    const replies = new Map()
    while (history[i + 1]?.role === 'tool') {
      const reply = history[++i]
      replies.set(reply.tool_call_id, reply)
    }
    for (const call of message.tool_calls) {
      result.push(replies.get(call.id) || {
        role: 'tool', tool_call_id: call.id, name: call.function.name,
        content: JSON.stringify({ error: 'Tour interrompu avant enregistrement du résultat. Vérifiez l’état actuel avant toute nouvelle action ; l’exécution précédente est incertaine.' }),
      })
    }
  }
  return result
}

function rowToMessage(m) {
  const attachments = parseAttachments(m.attachments)
  return {
    id: m.id,
    role: m.role,
    content: m.content,
    error: m.error || undefined,
    attachments: attachments.length ? attachments : undefined,
    toolEvents: parseAttachments(m.tool_events),
    mentions: m.mentions ? parseAttachments(m.mentions) : undefined,
    createdAt: m.created_at,
  }
}

/**
 * Métadonnées de TOUTES les discussions (sans messages), épinglées en premier
 * puis les plus récentes. Le frontend les regroupe par projet (ou « libres » si
 * project_id est NULL).
 */
function listConversations() {
  return getDb()
    .prepare('SELECT * FROM conversations ORDER BY pinned DESC, updated_at DESC')
    .all()
    .map(rowToConversation)
}

/** Conversation complète avec ses messages, ou null. */
function getConversation(id) {
  const db = getDb()
  const c = db.prepare('SELECT * FROM conversations WHERE id = ?').get(id)
  if (!c) return null
  const messages = db
    .prepare(
      'SELECT * FROM messages WHERE conversation_id = ? ORDER BY created_at ASC, rowid ASC'
    )
    .all(id)
    .map(rowToMessage)
  return { ...rowToConversation(c), summary: getSummary(id), messages }
}

function createConversation({
  id,
  projectId = null,
  title = 'Nouvelle conversation',
  providerId = null,
  model = null,
  reasoning = 'default',
  preserveThinking = 'turn',
}) {
  const now = Date.now()
  const db = getDb()
  db.prepare(
    `INSERT INTO conversations (id, project_id, title, provider_id, model, reasoning, preserve_thinking, created_at, updated_at)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`
  ).run(id, projectId, title, providerId, model, normalizeLevel(reasoning), normalizePreserve(preserveThinking), now, now)
  return rowToConversation(
    db.prepare('SELECT * FROM conversations WHERE id = ?').get(id)
  )
}

function renameConversation(id, title) {
  getDb()
    .prepare('UPDATE conversations SET title = ?, updated_at = ? WHERE id = ?')
    .run(title, Date.now(), id)
}

function setConversationModel(id, providerId, model) {
  getDb()
    .prepare(
      'UPDATE conversations SET provider_id = ?, model = ?, updated_at = ? WHERE id = ?'
    )
    .run(providerId, model, Date.now(), id)
}

/** Niveau et conservation du raisonnement de la conversation (valeurs déjà validées). */
function setConversationReasoning(id, { reasoning, preserveThinking } = {}) {
  const sets = []
  const values = []
  if (reasoning !== undefined) { sets.push('reasoning = ?'); values.push(normalizeLevel(reasoning)) }
  if (preserveThinking !== undefined) { sets.push('preserve_thinking = ?'); values.push(normalizePreserve(preserveThinking)) }
  if (!sets.length) return
  sets.push('updated_at = ?')
  values.push(Date.now())
  getDb().prepare(`UPDATE conversations SET ${sets.join(', ')} WHERE id = ?`).run(...values, id)
}

function closeConversation(id) {
  getDb().prepare('UPDATE conversations SET closed_at = COALESCE(closed_at, ?) WHERE id = ?').run(Date.now(), id)
}

function touchConversation(id) {
  getDb()
    .prepare('UPDATE conversations SET updated_at = ? WHERE id = ?')
    .run(Date.now(), id)
}

/**
 * Met à jour le nombre de tokens occupés par la conversation (contexte). `throughMessageId` :
 * dernier message compté, la réponse qui vient d'être écrite.
 */
function setTokenCount(id, tokenCount, throughMessageId = null) {
  getDb()
    .prepare('UPDATE conversations SET token_count = ?, token_count_through = ? WHERE id = ?')
    .run(tokenCount, throughMessageId, id)
}

/** Dernier compte de tokens rendu par le modèle, s'il vaut encore : { tokens, throughMessageId } ou null. */
function getTokenMeasure(id) {
  const row = getDb().prepare('SELECT token_count, token_count_through FROM conversations WHERE id = ?').get(id)
  return row?.token_count > 0 && row.token_count_through ? { tokens: row.token_count, throughMessageId: row.token_count_through } : null
}

/** Résumé le plus avancé du début de la conversation, ou null (utils/chatSummary.js). */
function getSummary(id) {
  return getDb()
    .prepare(
      `SELECT s.through_message_id AS throughMessageId, s.text, s.messages, s.created_at AS createdAt
         FROM conversation_summaries s JOIN messages m ON m.id = s.through_message_id
        WHERE s.conversation_id = ? ORDER BY m.rowid DESC LIMIT 1`
    )
    .get(id) || null
}

/** Garde le résumé des `messages` premiers messages, jusqu'à `throughMessageId` compris. */
function saveSummary(id, { throughMessageId, text, messages }) {
  const db = getDb()
  db.prepare(
    `INSERT OR REPLACE INTO conversation_summaries (through_message_id, conversation_id, text, messages, created_at)
     VALUES (?, ?, ?, ?, ?)`
  ).run(throughMessageId, id, text, messages, Date.now())
  // Le dernier compte de tokens portait sur les messages entiers.
  db.prepare('UPDATE conversations SET token_count_through = NULL WHERE id = ?').run(id)
}

/** Le contenu de ce message change ou disparaît : oublie les résumés et le compte de tokens qui le couvrent. */
function forgetFrom(conversationId, messageId) {
  const rowid = getMessageRowid(conversationId, messageId)
  if (rowid == null) return
  const db = getDb()
  db.prepare(
    `DELETE FROM conversation_summaries
      WHERE conversation_id = ? AND (SELECT rowid FROM messages WHERE id = through_message_id) >= ?`
  ).run(conversationId, rowid)
  db.prepare(
    `UPDATE conversations SET token_count_through = NULL
      WHERE id = ? AND (SELECT rowid FROM messages WHERE id = token_count_through) >= ?`
  ).run(conversationId, rowid)
}

/** Épingle / désépingle une conversation. */
function setPinned(id, pinned) {
  getDb()
    .prepare('UPDATE conversations SET pinned = ? WHERE id = ?')
    .run(pinned ? 1 : 0, id)
}

function deleteConversation(id) {
  // ON DELETE CASCADE supprime les messages associés.
  getDb().prepare('DELETE FROM conversations WHERE id = ?').run(id)
  // Fichiers joints et fichiers créés par le modèle partent avec elle.
  try { require('../utils/tools/storage').removeWorkspace(id) } catch { /* déjà absent ou inaccessible */ }
}

/** Marque la conversation comme « ingérée en mémoire » jusqu'à l'instant `ts`. */
function markMemorySynced(id, ts = Date.now()) {
  getDb().prepare('UPDATE conversations SET memory_synced_at = ? WHERE id = ?').run(ts, id)
}

/**
 * La conversation a-t-elle du contenu UTILISATEUR nouveau depuis la dernière
 * ingestion mémoire ? (déclencheur de la passe automatique).
 */
function needsMemorySync(id) {
  const row = getDb()
    .prepare(
      `SELECT 1 FROM messages m
         JOIN conversations c ON c.id = m.conversation_id
        WHERE m.conversation_id = ? AND m.role = 'user'
          AND m.created_at > COALESCE(c.memory_synced_at, 0)
        LIMIT 1`
    )
    .get(id)
  return !!row
}

function addMessage({ id, conversationId, role, content = '', error = null, attachments = null, mentions = null, context = null }) {
  const now = Date.now()
  const attachJson =
    Array.isArray(attachments) && attachments.length ? JSON.stringify(attachments) : null
  const mentionsJson = Array.isArray(mentions) && mentions.length ? JSON.stringify(mentions) : null
  getDb()
    .prepare(
      `INSERT INTO messages (id, conversation_id, role, content, error, attachments, mentions, context, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`
    )
    .run(id, conversationId, role, content, error, attachJson, mentionsJson, context || null, now)
  return { id, conversationId, role, content, error: error || undefined, createdAt: now }
}

/** rowid (ordre d'insertion monotone) d'un message, ou null s'il n'existe pas. */
function getMessageRowid(conversationId, messageId) {
  const row = getDb()
    .prepare('SELECT rowid FROM messages WHERE id = ? AND conversation_id = ?')
    .get(messageId, conversationId)
  return row ? row.rowid : null
}

/** Supprime UN message d'une conversation. */
function deleteMessage(conversationId, messageId) {
  forgetFrom(conversationId, messageId)
  getDb()
    .prepare('DELETE FROM messages WHERE id = ? AND conversation_id = ?')
    .run(messageId, conversationId)
  touchConversation(conversationId)
}

/**
 * Met à jour le contenu (et l'erreur) d'un message en place. Option
 * `touchCreatedAt` : rafraîchit aussi la date d'envoi (created_at) — utilisé
 * quand l'utilisateur MODIFIE son message (= nouvel envoi).
 */
function updateMessageContent(conversationId, messageId, content, error = null, { touchCreatedAt = false } = {}) {
  forgetFrom(conversationId, messageId)
  if (touchCreatedAt) {
    getDb()
      .prepare(
        'UPDATE messages SET content = ?, error = ?, created_at = ? WHERE id = ? AND conversation_id = ?'
      )
      .run(content, error, Date.now(), messageId, conversationId)
  } else {
    getDb()
      .prepare('UPDATE messages SET content = ?, error = ? WHERE id = ? AND conversation_id = ?')
      .run(content, error, messageId, conversationId)
  }
  touchConversation(conversationId)
}

function updateMessageTools(conversationId, messageId, events, history) {
  getDb().prepare('UPDATE messages SET tool_events = ?, tool_history = ? WHERE id = ? AND conversation_id = ?')
    .run(JSON.stringify(events), JSON.stringify(history), messageId, conversationId)
}

function updateToolEvents(conversationId, messageId, events) {
  getDb().prepare('UPDATE messages SET tool_events = ? WHERE id = ? AND conversation_id = ?').run(JSON.stringify(events), messageId, conversationId)
}

/**
 * Supprime tous les messages situés APRÈS `messageId` (option `inclusive` pour
 * supprimer aussi celui-ci). Sert à « rejouer » depuis un message édité : on
 * coupe la suite (désormais caduque) avant de régénérer une réponse.
 */
function deleteMessagesFrom(conversationId, messageId, { inclusive = false } = {}) {
  const rowid = getMessageRowid(conversationId, messageId)
  if (rowid == null) return
  const op = inclusive ? '>=' : '>'
  getDb()
    .prepare(`DELETE FROM messages WHERE conversation_id = ? AND rowid ${op} ?`)
    .run(conversationId, rowid)
  touchConversation(conversationId)
}

/**
 * Duplique une conversation en une NOUVELLE, en copiant les messages depuis le
 * début jusqu'au message `throughMessageId` INCLUS (« fork à partir d'ici »).
 * Conserve projet, fournisseur, modèle, ordre, pièces jointes et résumés du début.
 * Renvoie la nouvelle conversation complète (avec ses messages), ou null si la source manque.
 */
function forkConversation({ sourceId, throughMessageId, newId, title }) {
  const db = getDb()
  const src = db.prepare('SELECT * FROM conversations WHERE id = ?').get(sourceId)
  if (!src) return null
  const cutoff = getMessageRowid(sourceId, throughMessageId)
  const rows = db
    .prepare(
      `SELECT * FROM messages WHERE conversation_id = ?${
        cutoff != null ? ' AND rowid <= ?' : ''
      } ORDER BY created_at ASC, rowid ASC`
    )
    .all(...(cutoff != null ? [sourceId, cutoff] : [sourceId]))
  const now = Date.now()
  db.prepare(
    `INSERT INTO conversations (id, project_id, title, provider_id, model, token_count, created_at, updated_at)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?)`
  ).run(
    newId,
    src.project_id,
    title || src.title,
    src.provider_id,
    src.model,
    src.token_count ?? 0,
    now,
    now
  )
  const insert = db.prepare(
    `INSERT INTO messages (id, conversation_id, role, content, error, attachments, created_at, tool_events, tool_history, mentions, context)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`
  )
  const copyAll = db.transaction((list) => {
    const rewrite = (value) => value?.replaceAll(`/api/artifacts/${encodeURIComponent(sourceId)}?`, `/api/artifacts/${encodeURIComponent(newId)}?`) ?? value
    const ids = new Map(list.map((m, i) => [m.id, `${newId}_m${i}`]))
    for (const m of list) {
      insert.run(ids.get(m.id), newId, m.role, m.content, m.error, m.attachments, m.created_at, rewrite(m.tool_events), rewrite(m.tool_history), m.mentions, m.context)
    }
    // Résumés et compte de tokens qui ne couvrent que des messages copiés.
    const summaries = db.prepare('SELECT * FROM conversation_summaries WHERE conversation_id = ?').all(sourceId)
    const keep = db.prepare('INSERT INTO conversation_summaries (through_message_id, conversation_id, text, messages, created_at) VALUES (?, ?, ?, ?, ?)')
    for (const s of summaries) {
      if (ids.has(s.through_message_id)) keep.run(ids.get(s.through_message_id), newId, s.text, s.messages, s.created_at)
    }
    db.prepare('UPDATE conversations SET token_count_through = ? WHERE id = ?').run(ids.get(src.token_count_through) ?? null, newId)
  })
  try { require('../utils/tools/storage').copyWorkspace(sourceId, newId) }
  catch (error) { db.prepare('DELETE FROM conversations WHERE id = ?').run(newId); throw error }
  copyAll(rows)
  return getConversation(newId)
}

/**
 * Historique pour l'envoi au modèle, message par message : [{ id, role, messages }], où
 * `messages` est ce que le modèle reçoit pour ce message (plusieurs avec des appels d'outils).
 * Pour les messages porteurs d'images, le contenu est construit au format multimodal compatible
 * OpenAI :
 *   content: [ {type:'text', text}, {type:'image_url', image_url:{url: dataUrl}}, … ]
 * (nécessite un modèle vision). Les messages sans pièce jointe restent en texte.
 *
 * Option `beforeMessageId` : ne renvoie que les messages ANTÉRIEURS à celui-ci
 * (exclu) — utilisé pour régénérer une réponse « en place » à partir du contexte
 * qui la précède.
 */
function getHistoryRows(conversationId, { beforeMessageId } = {}) {
  let sql = 'SELECT id, role, content, attachments, tool_history, context FROM messages WHERE conversation_id = ?'
  const params = [conversationId]
  if (beforeMessageId) {
    const rowid = getMessageRowid(conversationId, beforeMessageId)
    if (rowid != null) {
      sql += ' AND rowid < ?'
      params.push(rowid)
    }
  }
  sql += ' ORDER BY created_at ASC, rowid ASC'
  return getDb()
    .prepare(sql)
    .all(...params)
    .map((m) => ({ id: m.id, role: m.role, messages: modelMessages(m) }))
}

function modelMessages(m) {
  const toolHistory = parseAttachments(m.tool_history)
  if (m.role === 'assistant' && toolHistory.length) return recoverToolHistory(toolHistory)
  const images = parseAttachments(m.attachments).filter((a) => a && a.dataUrl)
  // Contexte des mentions « @ » : envoyé au modèle, jamais affiché dans la bulle.
  const text = m.context ? `${m.content}\n\n${m.context}` : m.content
  if (images.length === 0) return [{ role: m.role, content: text }]
  const parts = []
  if (text) parts.push({ type: 'text', text })
  for (const img of images) {
    parts.push({ type: 'image_url', image_url: { url: img.dataUrl } })
  }
  return [{ role: m.role, content: parts }]
}

/** Le même historique, à plat. */
function getHistory(conversationId, opts) {
  return getHistoryRows(conversationId, opts).flatMap((row) => row.messages)
}

// Extrait un passage autour de la 1ʳᵉ occurrence d'un terme (pour l'aperçu).
function buildSnippet(content, terms, radius = 120) {
  const text = String(content || '').replace(/\s+/g, ' ').trim()
  const lower = text.toLowerCase()
  let idx = -1
  for (const t of terms) {
    const i = lower.indexOf(t)
    if (i !== -1 && (idx === -1 || i < idx)) idx = i
  }
  if (idx === -1) return text.slice(0, radius * 2)
  const start = Math.max(0, idx - radius)
  const end = Math.min(text.length, idx + radius)
  return (start > 0 ? '…' : '') + text.slice(start, end) + (end < text.length ? '…' : '')
}

/**
 * Messages RÉCENTS de l'utilisateur, toutes discussions confondues (sans avoir à
 * deviner de mots-clés). Utilisé par l'agent mémoire (outil `browse_conversations`)
 * pour « lire » l'historique et en extraire des faits.
 */
function recentUserMessages({ limit = 40, maxLen = 320 } = {}) {
  const rows = getDb()
    .prepare(
      `SELECT m.content AS content, m.created_at AS created_at, c.title AS title
         FROM messages m
         JOIN conversations c ON c.id = m.conversation_id
        WHERE m.role = 'user'
        ORDER BY m.created_at DESC
        LIMIT ?`
    )
    .all(limit)
  return rows.map((r) => {
    const text = String(r.content || '').replace(/\s+/g, ' ').trim()
    return {
      title: r.title,
      snippet: text.length > maxLen ? text.slice(0, maxLen) + '…' : text,
      createdAt: r.created_at,
    }
  })
}

/** Messages de l'utilisateur, toutes discussions confondues, qui contiennent ce texte. */
function userMessagesWith(text, { limit = 200 } = {}) {
  return getDb()
    .prepare("SELECT content FROM messages WHERE role = 'user' AND content LIKE ? ESCAPE '\\' ORDER BY created_at DESC LIMIT ?")
    .all(`%${String(text).replace(/[\\%_]/g, '\\$&')}%`, limit)
    .map((r) => String(r.content || ''))
}

// Requête préparée une fois par base : la recherche l'exécute pour chaque discussion.
let textsOf = { db: null, statement: null }

/**
 * Textes des messages d'une discussion, dans l'ordre, une page à la fois : [[position, texte], …].
 * Rien d'autre n'est lu : la recherche (utils/chatSearch.js) en parcourt des milliers et ne
 * s'intéresse qu'à quelques-uns (`messageAt`).
 */
function readTexts(conversationId, { offset = 0, limit = 100 } = {}) {
  const db = getDb()
  if (textsOf.db !== db) {
    textsOf = {
      db,
      statement: db.prepare('SELECT rowid, content FROM messages WHERE conversation_id = ? ORDER BY created_at ASC, rowid ASC LIMIT ? OFFSET ?').raw(),
    }
  }
  return textsOf.statement.all(conversationId, limit, offset)
}

/** Message trouvé à cette position : { id, role, createdAt }. */
function messageAt(position) {
  return getDb().prepare('SELECT id, role, created_at AS createdAt FROM messages WHERE rowid = ?').get(position)
}

/**
 * Recherche par mots-clés dans le contenu des messages, TOUTES discussions
 * confondues. Renvoie des extraits avec le titre de la discussion d'origine.
 * Utilisé par l'agent mémoire (outil `search_conversations`).
 */
function searchMessages(query, { limit = 20 } = {}) {
  const terms = String(query || '')
    .toLowerCase()
    .split(/\s+/)
    .map((t) => t.trim())
    .filter((t) => t.length > 1)
  if (terms.length === 0) return []
  // Échappe %, _ et \ pour un LIKE littéral (ESCAPE '\').
  const where = terms.map(() => "LOWER(m.content) LIKE ? ESCAPE '\\'").join(' OR ')
  const params = terms.map((t) => `%${t.replace(/[\\%_]/g, '\\$&')}%`)
  const rows = getDb()
    .prepare(
      `SELECT m.id AS message_id, m.content AS content, m.role AS role, m.created_at AS created_at,
              c.id AS conversation_id, c.title AS title
         FROM messages m
         JOIN conversations c ON c.id = m.conversation_id
        WHERE ${where}
        ORDER BY m.created_at DESC
        LIMIT ?`
    )
    .all(...params, limit)
  return rows.map((r) => ({
    conversationId: r.conversation_id,
    messageId: r.message_id,
    title: r.title,
    role: r.role,
    snippet: buildSnippet(r.content, terms),
    createdAt: r.created_at,
  }))
}

module.exports = {
  listConversations,
  closeConversation,
  getConversation,
  createConversation,
  renameConversation,
  setConversationModel,
  setConversationReasoning,
  touchConversation,
  setTokenCount,
  getTokenMeasure,
  getSummary,
  saveSummary,
  setPinned,
  deleteConversation,
  markMemorySynced,
  needsMemorySync,
  addMessage,
  deleteMessage,
  updateMessageContent,
  updateMessageTools,
  updateToolEvents,
  deleteMessagesFrom,
  forkConversation,
  userMessagesWith,
  getHistory,
  getHistoryRows,
  readTexts,
  messageAt,
  searchMessages,
  recentUserMessages,
}
