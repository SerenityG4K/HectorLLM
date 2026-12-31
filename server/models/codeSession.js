'use strict'

// DAO de Hector Code : sessions (liées à un dossier de travail), messages
// ordonnés par `seq` et instantanés de fichiers (checkpoints pour le rewind).
// Synchrone (better-sqlite3) comme les autres modèles. Les colonnes JSON sont
// (dé)sérialisées ici : les appelants ne manipulent que des objets camelCase.
//
// Rôles / kinds des messages :
//   user      prompt | command (display = « /init … ») | bash (commande `!`) | memory (note `#`, hors contexte)
//   assistant turn   (blocks = rendu UI, history = messages OpenAI du tour)
//   system    compact (content = résumé, borne de contexte) | notice (hors contexte)

const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { getDb } = require('../utils/database')
const { normalizeLevel, normalizePreserve } = require('../utils/reasoning')

const isWin = process.platform === 'win32'

// Résultat rendu au modèle pour un appel resté sans réponse (tour interrompu).
const INTERRUPTED = 'Interrupted by user.'

const DEFAULT_KIND = { user: 'prompt', assistant: 'turn', system: 'notice' }

// ---------------------------------------------------------------------------
// Utilitaires de (dé)sérialisation

/** Colonne JSON → tableau ([] si vide, invalide ou d'un autre type). */
function parseList(json) {
  if (!json) return []
  try {
    const value = JSON.parse(json)
    return Array.isArray(value) ? value : []
  } catch {
    return []
  }
}

/** Colonne JSON → objet ({} si vide, invalide ou d'un autre type). */
function parseObject(json) {
  if (!json) return {}
  try {
    const value = JSON.parse(json)
    return value && typeof value === 'object' && !Array.isArray(value) ? value : {}
  } catch {
    return {}
  }
}

/** Tableau → JSON ; toute autre valeur devient '[]' (colonnes NOT NULL). */
function listJson(value) {
  return JSON.stringify(Array.isArray(value) ? value : [])
}

/** Tableau → JSON ou NULL (colonnes facultatives des messages). */
function optionalJson(value) {
  return value == null ? null : JSON.stringify(Array.isArray(value) ? value : [])
}

function nullableText(value) {
  return value == null ? null : String(value)
}

/** Texte obligatoire (colonne NOT NULL) : null/'' → undefined = champ ignoré par les mises à jour. */
function requiredText(value) {
  return value == null || String(value) === '' ? undefined : String(value)
}

function toBuffer(content) {
  if (content == null) return null
  if (Buffer.isBuffer(content)) return content
  if (content instanceof Uint8Array) return Buffer.from(content.buffer, content.byteOffset, content.byteLength)
  return Buffer.from(String(content), 'utf8')
}

/** Clé de comparaison d'un chemin (insensible à la casse sous Windows). */
function pathKey(p) {
  const normalized = path.normalize(String(p))
  return isWin ? normalized.toLowerCase() : normalized
}

/** Clauses SET d'une mise à jour partielle : champs connus et définis de `patch`. */
function assignments(fields, patch) {
  const sets = []
  const values = []
  const source = patch && typeof patch === 'object' ? patch : {}
  for (const [key, [column, convert]] of Object.entries(fields)) {
    if (!Object.prototype.hasOwnProperty.call(source, key) || source[key] === undefined) continue
    const value = convert(source[key])
    if (value === undefined) continue
    sets.push(`${column} = ?`)
    values.push(value)
  }
  return { sets, values }
}

// ---------------------------------------------------------------------------
// Sessions

function rowToSession(r) {
  return {
    id: r.id,
    title: r.title,
    root: r.root,
    cwd: r.cwd,
    dirs: parseList(r.dirs),
    providerId: r.provider_id ?? null,
    model: r.model ?? null,
    mode: r.mode,
    reasoning: normalizeLevel(r.reasoning),
    preserveThinking: normalizePreserve(r.preserve_thinking),
    todos: parseList(r.todos),
    allowRules: parseList(r.allow_rules),
    systemPrompt: r.system_prompt ?? null,
    tokenCount: r.token_count ?? 0,
    pinned: !!r.pinned,
    engine: r.engine || 'hector',
    externalSessionId: r.external_session_id ?? null,
    externalResumeAt: r.external_resume_at ?? null,
    state: parseObject(r.state),
    createdAt: r.created_at,
    updatedAt: r.updated_at,
  }
}

// Champs modifiables : nom camelCase → [colonne, conversion] ; une conversion
// qui renvoie undefined laisse le champ inchangé (jamais « null » en texte).
const SESSION_FIELDS = {
  title: ['title', (v) => String(v ?? '').trim() || 'Nouvelle session'],
  root: ['root', requiredText],
  cwd: ['cwd', requiredText],
  dirs: ['dirs', listJson],
  providerId: ['provider_id', nullableText],
  model: ['model', nullableText],
  mode: ['mode', (v) => String(v || 'default')],
  reasoning: ['reasoning', normalizeLevel],
  preserveThinking: ['preserve_thinking', normalizePreserve],
  todos: ['todos', listJson],
  allowRules: ['allow_rules', listJson],
  systemPrompt: ['system_prompt', nullableText],
  tokenCount: ['token_count', (v) => Math.max(0, Math.round(Number(v) || 0))],
  pinned: ['pinned', (v) => (v ? 1 : 0)],
  engine: ['engine', (v) => (v === 'claude-code' ? 'claude-code' : 'hector')],
  externalSessionId: ['external_session_id', nullableText],
  externalResumeAt: ['external_resume_at', nullableText],
}

// Colonnes d'une liste : tout sauf le prompt système figé (45 Ko par session), qui ne sert qu'au moteur.
let sessionColumns = null

/**
 * Toutes les sessions (sans messages, ni prompt système : `getSession` le donne) : épinglées
 * d'abord, puis les plus récentes.
 */
function listSessions() {
  const db = getDb()
  sessionColumns ||= db.prepare('PRAGMA table_info(code_sessions)').all().map((c) => c.name).filter((c) => c !== 'system_prompt').join(', ')
  return db
    .prepare(`SELECT ${sessionColumns} FROM code_sessions ORDER BY pinned DESC, updated_at DESC, rowid DESC`)
    .all()
    .map(rowToSession)
}

function getSession(id) {
  const row = getDb().prepare('SELECT * FROM code_sessions WHERE id = ?').get(id)
  return row ? rowToSession(row) : null
}

function createSession({
  id,
  root,
  cwd,
  dirs = [],
  title,
  providerId = null,
  model = null,
  mode = 'default',
  systemPrompt = null,
  engine = 'hector',
  reasoning = 'default',
  preserveThinking = 'turn',
}) {
  if (!root) throw new Error('createSession : root est requis.')
  // id null/'' : SQLite accepterait NULL dans une clé primaire TEXT (session introuvable ensuite).
  const sessionId = id ? String(id) : randomUUID()
  const now = Date.now()
  getDb()
    .prepare(
      `INSERT INTO code_sessions (id, title, root, cwd, dirs, provider_id, model, mode, system_prompt, engine, reasoning, preserve_thinking, created_at, updated_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`
    )
    .run(
      sessionId,
      SESSION_FIELDS.title[1](title),
      String(root),
      String(cwd || root),
      listJson(dirs),
      nullableText(providerId),
      nullableText(model),
      SESSION_FIELDS.mode[1](mode),
      nullableText(systemPrompt),
      SESSION_FIELDS.engine[1](engine),
      normalizeLevel(reasoning),
      normalizePreserve(preserveThinking),
      now,
      now
    )
  return getSession(sessionId)
}

/** Applique les champs connus de `patch` (les autres sont ignorés) et touche updated_at. */
function updateSession(id, patch) {
  const { sets, values } = assignments(SESSION_FIELDS, patch)
  sets.push('updated_at = ?')
  values.push(Date.now())
  const db = getDb()
  db.transaction(() => {
    // Passage en mode plan : on retient le mode d'avant, que l'approbation du plan rétablit
    // (quel que soit le chemin du changement : sélecteur, EnterPlanMode, orchestrateur).
    if (patch && patch.mode === 'plan') {
      const row = db.prepare('SELECT mode, state FROM code_sessions WHERE id = ?').get(id)
      if (row && row.mode && row.mode !== 'plan') {
        const state = { ...parseObject(row.state), prePlanMode: row.mode }
        sets.push('state = ?')
        values.push(JSON.stringify(state))
      }
    }
    db.prepare(`UPDATE code_sessions SET ${sets.join(', ')} WHERE id = ?`).run(...values, id)
  })()
  return getSession(id)
}

/**
 * Fusionne `patch` dans l'état JSON de la session (clé à undefined ou null = retirée) et
 * renvoie le nouvel état ; null si la session n'existe pas. Lecture et écriture dans la
 * même transaction : deux mises à jour proches ne s'écrasent pas.
 * `patch` peut être une fonction (état courant → patch).
 */
function updateSessionState(id, patch) {
  const db = getDb()
  let next = null
  db.transaction(() => {
    const row = db.prepare('SELECT state FROM code_sessions WHERE id = ?').get(id)
    if (!row) return
    const current = parseObject(row.state)
    const changes = typeof patch === 'function' ? patch({ ...current }) : patch
    next = { ...current }
    for (const [key, value] of Object.entries(changes && typeof changes === 'object' ? changes : {})) {
      if (value === undefined || value === null) delete next[key]
      else next[key] = value
    }
    db.prepare('UPDATE code_sessions SET state = ?, updated_at = ? WHERE id = ?').run(JSON.stringify(next), Date.now(), id)
  })()
  return next
}

/** Oublie le prompt système figé de toutes les sessions (reconstruit au prochain message). */
function resetSystemPrompts() {
  return getDb().prepare('UPDATE code_sessions SET system_prompt = NULL WHERE system_prompt IS NOT NULL').run().changes
}

/** Vide une session (/clear) : messages et instantanés supprimés, la session elle-même reste. */
function clearMessages(id) {
  const db = getDb()
  let removed = 0
  db.transaction(() => {
    db.prepare('DELETE FROM code_snapshots WHERE session_id = ?').run(id)
    removed = db.prepare('DELETE FROM code_messages WHERE session_id = ?').run(id).changes
  })()
  return removed
}

/** Supprime la session, ses messages et ses instantanés (explicitement, même sans clés étrangères actives). */
function deleteSession(id) {
  const db = getDb()
  let removed = false
  db.transaction(() => {
    db.prepare('DELETE FROM code_snapshots WHERE session_id = ?').run(id)
    db.prepare('DELETE FROM code_messages WHERE session_id = ?').run(id)
    removed = db.prepare('DELETE FROM code_sessions WHERE id = ?').run(id).changes > 0
  })()
  return removed
}

// ---------------------------------------------------------------------------
// Messages

function rowToMessage(m) {
  return {
    id: m.id,
    role: m.role,
    kind: m.kind,
    content: m.content ?? '',
    display: m.display ?? null,
    blocks: parseList(m.blocks),
    history: parseList(m.history),
    attachments: parseList(m.attachments),
    error: m.error ?? null,
    externalId: m.external_id ?? null,
    author: m.author ?? null,
    createdAt: m.created_at,
    seq: m.seq,
  }
}

function listMessages(sessionId) {
  return getDb()
    .prepare('SELECT * FROM code_messages WHERE session_id = ? ORDER BY seq ASC')
    .all(sessionId)
    .map(rowToMessage)
}

/**
 * Messages tels que l'interface les affiche : sans `history`, le journal envoyé au modèle, plus
 * lourd que tout le reste et jamais montré.
 */
function listShownMessages(sessionId) {
  return getDb()
    .prepare(`SELECT id, role, kind, content, display, blocks, attachments, error, external_id, author, created_at, seq
                FROM code_messages WHERE session_id = ? ORDER BY seq ASC`)
    .all(sessionId)
    .map((row) => {
      const { history: _journal, ...message } = rowToMessage(row)
      return message
    })
}

/** Nombre de messages de la session. */
function countMessages(sessionId) {
  return getDb().prepare('SELECT COUNT(*) AS n FROM code_messages WHERE session_id = ?').get(sessionId).n
}

/** La session a-t-elle déjà une demande de l'un de ces genres (tous sauf `memory` par défaut) ? */
function hasUserMessage(sessionId, kinds = null) {
  const only = kinds ? `kind IN (${kinds.map(() => '?').join(', ')})` : "kind <> 'memory'"
  return !!getDb().prepare(`SELECT 1 FROM code_messages WHERE session_id = ? AND role = 'user' AND ${only} LIMIT 1`).get(sessionId, ...(kinds || []))
}

/** Dernière demande (utilisateur ou orchestrateur) : début du tour courant, ou null. */
function lastUserMessageId(sessionId) {
  return getDb().prepare("SELECT id FROM code_messages WHERE session_id = ? AND role = 'user' AND kind <> 'memory' ORDER BY seq DESC LIMIT 1").get(sessionId)?.id ?? null
}

function getMessage(sessionId, id) {
  const row = getDb()
    .prepare('SELECT * FROM code_messages WHERE session_id = ? AND id = ?')
    .get(sessionId, id)
  return row ? rowToMessage(row) : null
}

/** seq d'un message de la session, ou null. */
function messageSeq(sessionId, messageId) {
  const row = getDb()
    .prepare('SELECT seq FROM code_messages WHERE session_id = ? AND id = ?')
    .get(sessionId, messageId)
  return row ? row.seq : null
}

/** Ajoute un message en fin de session (seq = max + 1, calculé dans la transaction d'insertion). */
function addMessage({
  id,
  sessionId,
  role,
  kind,
  content = '',
  display = null,
  blocks = null,
  history = null,
  attachments = null,
  error = null,
  author = null,
}) {
  const messageId = id ? String(id) : randomUUID() // jamais de clé primaire NULL
  const db = getDb()
  const now = Date.now()
  db.transaction(() => {
    const { next } = db
      .prepare('SELECT COALESCE(MAX(seq), 0) + 1 AS next FROM code_messages WHERE session_id = ?')
      .get(sessionId)
    db.prepare(
      `INSERT INTO code_messages (id, session_id, seq, role, kind, content, display, blocks, history, attachments, error, author, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`
    ).run(
      messageId,
      sessionId,
      next,
      role,
      kind || DEFAULT_KIND[role] || 'prompt',
      content == null ? '' : String(content),
      nullableText(display),
      optionalJson(blocks),
      optionalJson(history),
      Array.isArray(attachments) && attachments.length ? JSON.stringify(attachments) : null,
      nullableText(error),
      nullableText(author),
      now
    )
    db.prepare('UPDATE code_sessions SET updated_at = ? WHERE id = ?').run(now, sessionId)
  })()
  return getMessage(sessionId, messageId)
}

// Champs modifiables d'un message : nom → [colonne, conversion].
const MESSAGE_FIELDS = {
  content: ['content', (v) => (v == null ? '' : String(v))],
  display: ['display', nullableText],
  blocks: ['blocks', optionalJson],
  history: ['history', optionalJson],
  attachments: ['attachments', (v) => (Array.isArray(v) && v.length ? JSON.stringify(v) : null)],
  error: ['error', nullableText],
  kind: ['kind', requiredText],
  externalId: ['external_id', nullableText],
}

/** Met à jour un message en place (champs connus de `patch`) ; renvoie le message ou null. */
function updateMessage(sessionId, id, patch) {
  saveMessage(sessionId, id, patch)
  return getMessage(sessionId, id)
}

/** Comme updateMessage, sans relire le message (enregistré chaque seconde pendant un tour). */
function saveMessage(sessionId, id, patch) {
  const { sets, values } = assignments(MESSAGE_FIELDS, patch)
  if (!sets.length) return
  getDb()
    .prepare(`UPDATE code_messages SET ${sets.join(', ')} WHERE session_id = ? AND id = ?`)
    .run(...values, sessionId, id)
}

/**
 * Supprime les messages à partir de `messageId` (inclus par défaut) ainsi que
 * les instantanés qui ne désignent plus aucun message de la session (ceux des
 * messages supprimés, et d'éventuels orphelins : sinon ils seraient traités
 * comme « le tour le plus récent » par chaque rewind ultérieur et pourraient
 * restaurer un état périmé). Renvoie le nombre de messages supprimés.
 */
function deleteMessagesFrom(sessionId, messageId, { inclusive = true } = {}) {
  const seq = messageSeq(sessionId, messageId)
  if (seq == null) return 0
  const op = inclusive ? '>=' : '>'
  const db = getDb()
  let count = 0
  db.transaction(() => {
    count = db
      .prepare(`DELETE FROM code_messages WHERE session_id = ? AND seq ${op} ?`)
      .run(sessionId, seq).changes
    db.prepare(
      `DELETE FROM code_snapshots WHERE session_id = ? AND NOT EXISTS
         (SELECT 1 FROM code_messages m WHERE m.session_id = code_snapshots.session_id AND m.id = code_snapshots.message_id)`
    ).run(sessionId)
    db.prepare('UPDATE code_sessions SET updated_at = ? WHERE id = ?').run(Date.now(), sessionId)
  })()
  return count
}

// ---------------------------------------------------------------------------
// Historique pour le modèle

const COMPACT_FALLBACK = (summary) =>
  'This session is being continued from a previous conversation that ran out of context. ' +
  `The conversation is summarized below:\n<summary>\n${String(summary || '').trim()}\n</summary>\n` +
  'The summary was written by a model and can be wrong about details: before you rely on a specific value from it (a number, a setting, the content of a file), check it in the files or in a command\'s output.\n' +
  'Continue from where it left off without asking the user further questions.'

let compactWrapperFn = null

// context.js (A6) fait foi pour l'enveloppe du résumé ; chargé paresseusement
// (évite un cycle de require) avec un repli identique s'il est absent.
function wrapSummary(summary) {
  if (!compactWrapperFn) {
    try {
      const fn = require('../utils/code/context').compactWrapper
      if (typeof fn === 'function') compactWrapperFn = fn
    } catch {
      /* module absent ou non chargeable : repli local */
    }
  }
  return (compactWrapperFn || COMPACT_FALLBACK)(String(summary ?? ''))
}

const THINK_CLOSE = /<\/think(?:ing)?>/i
const THINK_OPEN = /<think(?:ing)?>/i

/**
 * Retire le raisonnement d'un contenu assistant, comme l'interface
 * (frontend/src/code/format.js) : blocs <think>…</think> (et <thinking>) et
 * bloc non fermé jusqu'à la fin (tour interrompu), où qu'ils soient ; en plus,
 * tout ce qui précède une balise fermante orpheline en tête (gabarit qui ouvre
 * <think> lui-même).
 */
function stripThink(text) {
  let s = String(text ?? '')
  for (;;) {
    const close = THINK_CLOSE.exec(s)
    if (!close) break
    const open = THINK_OPEN.exec(s)
    if (open && open.index < close.index) break
    s = s.slice(close.index + close[0].length)
  }
  return s.replace(/<think(?:ing)?>[\s\S]*?(?:<\/think(?:ing)?>|$)/gi, '').trim()
}

/** Contenu assistant sans raisonnement (texte, ou parties multimodales réduites à leur texte). */
function cleanAssistantContent(content) {
  if (Array.isArray(content)) {
    return content
      .filter((p) => p && p.type === 'text')
      .map((p) => stripThink(p.text))
      .filter(Boolean)
      .join('\n\n')
  }
  return stripThink(content)
}

function hasContent(content) {
  if (Array.isArray(content)) return content.length > 0
  return typeof content === 'string' && content.trim() !== ''
}

function toParts(content) {
  if (Array.isArray(content)) return content
  const text = content == null ? '' : String(content)
  return text ? [{ type: 'text', text }] : []
}

/** Concatène deux contenus (texte ou multimodal) en fusionnant les textes adjacents. */
function joinContent(a, b) {
  if (!Array.isArray(a) && !Array.isArray(b)) return [a, b].filter((t) => t).join('\n\n')
  const parts = []
  for (const part of [...toParts(a), ...toParts(b)]) {
    const last = parts[parts.length - 1]
    if (part?.type === 'text' && last?.type === 'text') {
      parts[parts.length - 1] = { type: 'text', text: [last.text, part.text].filter((t) => t).join('\n\n') }
    } else parts.push(part)
  }
  return parts
}

// Seules les images en data URL base64 sont transmises : le fournisseur Ollama
// extrait la partie base64 de l'URL, une autre forme casserait la requête.
const IMAGE_DATA_URL = /^data:image\/[\w.+-]+;base64,/i

/** Data URLs d'images des pièces jointes ([{ name, type, dataUrl }] ou chaînes). */
function imageUrls(attachments) {
  const urls = []
  for (const a of attachments) {
    const url = typeof a === 'string' ? a : a && typeof a === 'object' ? a.dataUrl : null
    if (typeof url !== 'string' || !IMAGE_DATA_URL.test(url)) continue
    if (a && typeof a === 'object' && a.type && !/^image\//i.test(String(a.type))) continue
    urls.push(url)
  }
  return urls
}

/**
 * Où sont, sur le disque, les images jointes à un message : fichier choisi ou déposé par
 * l'utilisateur (son chemin d'origine), image collée ou capture (enregistrée par le serveur,
 * `saved`). Hector Code est un agent : le modèle doit pouvoir copier, déplacer ou relire
 * l'original avec ses outils, pas seulement le voir. Chaîne vide si aucune n'a de chemin.
 */
function attachmentNote(attachments) {
  const lines = []
  for (const a of Array.isArray(attachments) ? attachments : []) {
    if (!a || typeof a !== 'object' || typeof a.path !== 'string' || !a.path) continue
    const name = typeof a.name === 'string' && a.name ? a.name : path.basename(a.path)
    lines.push(`- ${name}: ${a.path}${a.saved ? ' (it had no file, e.g. a pasted image: HectorLLM saved it to this one)' : ''}`)
  }
  if (!lines.length) return ''
  return `<attached_images>\nThe images attached to this message are files on disk, at these paths. The image you see may be a reduced copy: the file is the original. Use the path to read, copy or move it.\n${lines.join('\n')}\n</attached_images>`
}

/** Message user (images en parties multimodales, comme conversation.getHistory), ou null si vide. */
function userMessage(content, attachments) {
  const typed = content == null ? '' : String(content)
  const note = attachmentNote(attachments)
  const text = note ? (typed.trim() ? `${typed}\n\n${note}` : note) : typed
  const images = imageUrls(attachments)
  if (!images.length) return text.trim() ? { role: 'user', content: text } : null
  const parts = []
  if (text.trim()) parts.push({ type: 'text', text })
  for (const url of images) parts.push({ type: 'image_url', image_url: { url } })
  return { role: 'user', content: parts }
}

const isPlainObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v)

/**
 * Arguments d'appel en chaîne JSON d'OBJET. Les serveurs compatibles OpenAI
 * (LM Studio, llama.cpp) re-parsent les arguments de l'historique pour le
 * gabarit : un JSON invalide rejeté une fois ferait échouer TOUS les tours
 * suivants de la session. Même repli que le fournisseur Ollama (`invalid_json`).
 */
function canonicalArguments(args) {
  if (args == null || (typeof args === 'string' && !args.trim())) return '{}'
  if (typeof args !== 'string') return isPlainObject(args) ? JSON.stringify(args) : JSON.stringify({ invalid_json: JSON.stringify(args) })
  try {
    const parsed = JSON.parse(args)
    if (isPlainObject(parsed)) return args // texte d'origine conservé (cache de préfixe)
    if (typeof parsed === 'string') {
      // Arguments encodés deux fois (erreur fréquente des petits modèles).
      const inner = JSON.parse(parsed)
      if (isPlainObject(inner)) return parsed
    }
  } catch {
    /* JSON invalide : repli ci-dessous */
  }
  return JSON.stringify({ invalid_json: args })
}

/** Appel d'outil au format canonique OpenAI, ou null s'il est inexploitable (sans id ni nom). */
function normalizeCall(call) {
  if (!call || typeof call !== 'object' || call.id == null || call.id === '') return null
  const fn = isPlainObject(call.function) ? call.function : {}
  const name = fn.name ?? call.name
  if (typeof name !== 'string' || !name) return null
  return {
    id: String(call.id),
    type: 'function',
    function: { name, arguments: canonicalArguments(fn.arguments ?? call.arguments) },
  }
}

/** Contenu d'un résultat d'outil en texte (certains gabarits refusent les parties). */
function toolReplyContent(content) {
  if (typeof content === 'string') return content
  if (Array.isArray(content)) {
    return content
      .map((p) => (typeof p === 'string' ? p : p && p.type === 'text' ? String(p.text ?? '') : ''))
      .filter(Boolean)
      .join('\n')
  }
  return content == null ? '' : JSON.stringify(content)
}

/**
 * Répare et rend canonique l'historique OpenAI d'un tour :
 * - chaque appel reçoit exactement un résultat, dans l'ordre des appels
 *   (« Interrupted by user. » s'il manque) ; les résultats sont cherchés jusqu'au
 *   message assistant suivant (des messages user — images renvoyées par un
 *   outil — peuvent s'intercaler : ils sont replacés APRÈS les résultats) ;
 * - résultats orphelins ou en double, messages system et rôles inconnus écartés ;
 * - raisonnement retiré des contenus assistant, assistants vides écartés ;
 * - messages réduits aux champs standard (aucun champ propre à un fournisseur).
 */
function repairToolHistory(history) {
  const list = Array.isArray(history) ? history : []
  const result = []
  for (let i = 0; i < list.length; i++) {
    const message = list[i]
    if (!message || typeof message !== 'object') continue
    if (message.role === 'user') {
      if (hasContent(message.content)) result.push({ role: 'user', content: message.content })
      continue
    }
    if (message.role !== 'assistant') continue // tool orphelin, system, rôle inconnu
    const content = cleanAssistantContent(message.content)
    const calls = []
    for (const raw of Array.isArray(message.tool_calls) ? message.tool_calls : []) {
      const call = normalizeCall(raw)
      if (call && !calls.some((c) => c.id === call.id)) calls.push(call)
    }
    // Raisonnement de l'étape (Hector Code) : gardé seul, pour la règle de conservation
    // « Toute la session » ; le reste de provider_data n'est pas rejoué d'un tour à l'autre.
    const pd = message.provider_data
    const reasoning = pd && typeof pd === 'object' && typeof pd.reasoning === 'string' && pd.reasoning
      ? { provider_data: { type: pd.type ?? null, model: pd.model ?? null, data: null, reasoning: pd.reasoning } }
      : {}
    if (!calls.length) {
      if (content) result.push({ role: 'assistant', content, ...reasoning })
      continue
    }
    const replies = new Map()
    const interleaved = []
    while (i + 1 < list.length && list[i + 1]?.role !== 'assistant') {
      const next = list[++i]
      if (!next || typeof next !== 'object') continue
      if (next.role === 'tool') {
        const key = String(next.tool_call_id ?? '')
        if (!replies.has(key)) replies.set(key, next)
      } else if (next.role === 'user' && hasContent(next.content)) {
        interleaved.push({ role: 'user', content: next.content })
      }
    }
    result.push({ role: 'assistant', content, tool_calls: calls, ...reasoning })
    for (const call of calls) {
      const reply = replies.get(call.id)
      result.push({
        role: 'tool',
        tool_call_id: call.id,
        name: call.function.name,
        content: reply ? toolReplyContent(reply.content) : INTERRUPTED,
      })
    }
    result.push(...interleaved)
  }
  return result
}

/** Textes de blocs (raisonnement retiré bloc par bloc), séparés comme à l'écran. */
function joinTextBlocks(blocks) {
  return blocks
    .filter((b) => b && b.type === 'text' && typeof b.text === 'string')
    .map((b) => stripThink(b.text))
    .filter(Boolean)
    .join('\n\n')
}

/** Texte affiché APRÈS le dernier appel d'outil du message (réponse finale du tour). */
function trailingText(blocks) {
  let last = -1
  blocks.forEach((b, i) => {
    if (b && b.type === 'tool') last = i
  })
  return joinTextBlocks(blocks.slice(last + 1))
}

/**
 * Messages OpenAI d'un message assistant stocké. `history` (journal du tour) fait
 * foi ; s'il ne se termine pas par une réponse assistant (journal enregistré au
 * dernier événement d'outil, ou tour interrompu pendant la réponse finale), le
 * texte affiché après le dernier outil le complète. Sans journal : `content`,
 * sinon le texte des blocs.
 */
function assistantMessages(row) {
  const blocks = parseList(row.blocks)
  const history = parseList(row.history)
  if (history.length) {
    const messages = repairToolHistory(history)
    const last = messages[messages.length - 1]
    if (!last || last.role !== 'assistant' || last.tool_calls) {
      const tail = trailingText(blocks)
      if (tail) messages.push({ role: 'assistant', content: tail })
    }
    return messages
  }
  const text = stripThink(row.content) || joinTextBlocks(blocks)
  return text ? [{ role: 'assistant', content: text }] : []
}

/**
 * Fusionne les messages user consécutifs (gabarits exigeant l'alternance, ex.
 * Gemma) et les réponses assistant consécutives sans appel d'outil.
 */
function mergeConsecutive(messages) {
  const out = []
  for (const message of messages) {
    const prev = out[out.length - 1]
    if (prev?.role === 'user' && message.role === 'user') {
      out[out.length - 1] = { role: 'user', content: joinContent(prev.content, message.content) }
    } else if (prev?.role === 'assistant' && message.role === 'assistant' && !prev.tool_calls?.length) {
      out[out.length - 1] = { ...message, content: joinContent(prev.content, message.content) }
    } else out.push(message)
  }
  return out
}

/**
 * Historique canonique OpenAI de la session, SANS message system (le moteur
 * ajoute le prompt système figé). Part du dernier message system/compact,
 * remplacé par un message user portant le résumé.
 */
/**
 * Messages de l'utilisateur de TOUTE la session (avant comme après une compaction), dans
 * l'ordre : ce que voit le jugement du mode Auto (essais, n° 54). Les notifications de tâches
 * (écrites par Hector) sont exclues. → [{ kind, text, author }]
 */
function listUserRequests(sessionId) {
  return getDb()
    .prepare("SELECT kind, content, author FROM code_messages WHERE session_id = ? AND role = 'user' ORDER BY seq ASC")
    .all(sessionId)
    .filter((r) => r.kind !== 'notification')
    .map((r) => ({ kind: r.kind || 'prompt', text: r.content == null ? '' : String(r.content), author: r.author || null }))
}

function buildModelHistory(sessionId) {
  const db = getDb()
  const boundary = db
    .prepare(
      `SELECT seq, content FROM code_messages
        WHERE session_id = ? AND role = 'system' AND kind = 'compact'
        ORDER BY seq DESC LIMIT 1`
    )
    .get(sessionId)
  const rows = db
    .prepare('SELECT * FROM code_messages WHERE session_id = ? AND seq > ? ORDER BY seq ASC')
    .all(sessionId, boundary ? boundary.seq : 0)
  const messages = []
  if (boundary) messages.push({ role: 'user', content: wrapSummary(boundary.content) })
  for (const row of rows) {
    if (row.role === 'user') {
      if (row.kind === 'memory') continue
      const message = userMessage(row.content, parseList(row.attachments))
      if (message) messages.push(message)
    } else if (row.role === 'assistant') {
      messages.push(...assistantMessages(row))
    }
    // system (notice, compact) : hors contexte.
  }
  return mergeConsecutive(messages)
}

// ---------------------------------------------------------------------------
// Recherche dans les sessions passées (outil SessionSearch, utils/code/tools/sessions.js)
//
// Seulement les tables code_* : jamais les conversations du Chat. Une session supprimée n'a
// plus de ligne ici (deleteSession efface tout).

/** Sessions en bref (ni prompt système, ni état, ni messages), les plus récentes d'abord. */
function listSessionHeads() {
  return getDb()
    .prepare('SELECT id, title, root, created_at, updated_at FROM code_sessions ORDER BY updated_at DESC, rowid DESC')
    .all()
    .map((r) => ({ id: r.id, title: r.title, root: r.root, createdAt: r.created_at, updatedAt: r.updated_at }))
}

// Messages lisibles : demandes, réponses et résumés de compaction ; ni les notifications de
// tâches (écrites par Hector, sorties comprises), ni les avis de l'interface.
const READABLE_SQL = `(role = 'assistant' OR (role = 'user' AND kind <> 'notification') OR (role = 'system' AND kind = 'compact'))`
// Demande telle que tapée (`display`) : le contenu envoyé au modèle porte en plus des rappels, le
// texte d'une commande « / » ou la sortie d'une commande « ! ».
const READABLE_TEXT_SQL = `substr(CASE WHEN role = 'user' THEN COALESCE(NULLIF(display, ''), content) ELSE content END, 1, ?)`

/**
 * Messages lisibles d'une session, dans l'ordre : [{ role, kind, text }]. Sans `details`, les
 * colonnes lourdes (blocs et sorties d'outils, journal du modèle, images) ne sont pas lues, ni
 * celles rangées après elles (dates) : SQLite devrait parcourir toute la ligne pour les atteindre.
 * `details` ajoute { author, blocks, error, createdAt }.
 */
function readSessionTexts(sessionId, { offset = 0, limit = 200, maxChars = 100000, details = false } = {}) {
  return getDb()
    .prepare(
      `SELECT role, kind, ${READABLE_TEXT_SQL} AS text${details ? ', author, blocks, error, created_at' : ''} FROM code_messages
        WHERE session_id = ? AND ${READABLE_SQL} ORDER BY seq ASC LIMIT ? OFFSET ?`
    )
    .all(maxChars, sessionId, limit, offset)
    .map((r) => ({
      role: r.role,
      kind: r.kind,
      text: r.text ?? '',
      ...(details ? { author: r.author ?? null, blocks: parseList(r.blocks), error: r.error ?? null, createdAt: r.created_at } : {}),
    }))
}

/** Nombre de messages lisibles d'une session. */
function countSessionTexts(sessionId) {
  return getDb().prepare(`SELECT COUNT(*) AS n FROM code_messages WHERE session_id = ? AND ${READABLE_SQL}`).get(sessionId).n
}

/** Chemins des fichiers modifiés par une session, dans l'ordre (sans charger leur contenu). */
function changedPaths(sessionId) {
  const seen = new Map()
  for (const { path: p } of getDb().prepare('SELECT path FROM code_snapshots WHERE session_id = ? ORDER BY id ASC').all(sessionId)) {
    if (!seen.has(pathKey(p))) seen.set(pathKey(p), p)
  }
  return [...seen.values()]
}

// ---------------------------------------------------------------------------
// Instantanés (checkpoints) et rewind

function rowToSnapshot(r) {
  return {
    id: r.id,
    messageId: r.message_id,
    path: r.path,
    existed: !!r.existed,
    content: r.existed ? r.content ?? null : null,
  }
}

/** Enregistre l'état d'avant d'un fichier pour un tour ; false si déjà présent (premier gagne). */
function addSnapshot({ sessionId, messageId, path: filePath, existed, content = null }) {
  const info = getDb()
    .prepare(
      `INSERT OR IGNORE INTO code_snapshots (session_id, message_id, path, existed, content, created_at)
       VALUES (?, ?, ?, ?, ?, ?)`
    )
    .run(sessionId, messageId, String(filePath), existed ? 1 : 0, existed ? toBuffer(content) : null, Date.now())
  return info.changes > 0
}

// Instantanés des tours à partir de `seq` (inclus). Un instantané dont le
// message n'existe pas (encore) est traité comme le plus récent.
const FROM_SEQ_SQL = `FROM code_snapshots s
  LEFT JOIN code_messages m ON m.id = s.message_id AND m.session_id = s.session_id
  WHERE s.session_id = ? AND (m.seq IS NULL OR m.seq >= ?)`

/** Instantanés des tours dont seq ≥ seq(messageId), par id croissant. */
function listSnapshotsFrom(sessionId, messageId) {
  const seq = messageSeq(sessionId, messageId)
  if (seq == null) return []
  return getDb()
    .prepare(`SELECT s.* ${FROM_SEQ_SQL} ORDER BY s.id ASC`)
    .all(sessionId, seq)
    .map(rowToSnapshot)
}

/** Supprime les instantanés des tours dont seq ≥ seq(messageId) ; renvoie leur nombre. */
function deleteSnapshotsFrom(sessionId, messageId) {
  const seq = messageSeq(sessionId, messageId)
  if (seq == null) return 0
  return getDb()
    .prepare(`DELETE FROM code_snapshots WHERE id IN (SELECT s.id ${FROM_SEQ_SQL})`)
    .run(sessionId, seq).changes
}

/**
 * Premier instantané (état d'origine) de chaque chemin, dans l'ordre de
 * première modification. Les contenus ne sont chargés que pour ceux-là.
 */
function firstSnapshots(sessionId, fromSeq = null) {
  const db = getDb()
  const rows =
    fromSeq == null
      ? db.prepare('SELECT id, path FROM code_snapshots WHERE session_id = ? ORDER BY id ASC').all(sessionId)
      : db.prepare(`SELECT s.id, s.path ${FROM_SEQ_SQL} ORDER BY s.id ASC`).all(sessionId, fromSeq)
  const firstIds = new Map()
  for (const row of rows) {
    const key = pathKey(row.path)
    if (!firstIds.has(key)) firstIds.set(key, row.id)
  }
  const byId = db.prepare('SELECT * FROM code_snapshots WHERE id = ?')
  return [...firstIds.values()].map((id) => rowToSnapshot(byId.get(id)))
}

/** Remet un fichier dans l'état de l'instantané ; complète `result`. */
function restoreSnapshot(snapshot, result) {
  const file = snapshot.path
  try {
    // Un chemin relatif serait résolu contre le cwd du serveur : jamais d'écriture à l'aveugle.
    if (!path.isAbsolute(file)) throw new Error('Chemin non absolu : restauration refusée.')
    let stat = null
    try {
      stat = fs.lstatSync(file)
    } catch (error) {
      // ENOTDIR : un parent est devenu un fichier, le chemin n'existe donc pas.
      if (error.code !== 'ENOENT' && error.code !== 'ENOTDIR') throw error
    }
    if (stat?.isDirectory()) throw new Error('Un dossier occupe désormais ce chemin : restauration impossible.')
    if (snapshot.existed) {
      if (snapshot.content == null) throw new Error('Contenu d’origine non sauvegardé pour ce fichier.')
      // Déjà dans l'état d'origine : rien à écrire (le contenu n'est relu que si la
      // taille concorde, un fichier devenu énorme n'est jamais chargé en mémoire).
      if (stat?.isFile() && stat.size === snapshot.content.length && fs.readFileSync(file).equals(snapshot.content)) return
      fs.mkdirSync(path.dirname(file), { recursive: true })
      fs.writeFileSync(file, snapshot.content)
      result.restored.push(file)
    } else {
      if (!stat) return // déjà absent
      fs.unlinkSync(file)
      result.deleted.push(file)
    }
  } catch (error) {
    result.failed.push({ path: file, error: error.message })
  }
}

/**
 * Revient à l'état d'avant le message `messageId` (message utilisateur d'un tour).
 *   code         : chaque fichier touché depuis ce tour retrouve son PREMIER
 *                  instantané (réécrit, ou supprimé s'il n'existait pas) ;
 *   conversation : supprime les messages à partir de messageId inclus et leurs instantanés.
 * `text` = saisie d'origine (display || content) pour la recomposer dans l'UI.
 */
function rewind(sessionId, messageId, { code = true, conversation = true } = {}) {
  const target = getMessage(sessionId, messageId)
  if (!target) {
    throw Object.assign(new Error('Message introuvable dans cette session.'), { status: 404 })
  }
  const result = {
    restored: [],
    deleted: [],
    failed: [],
    text: target.role === 'user' ? target.display || target.content || '' : '',
  }
  if (code) {
    for (const snapshot of firstSnapshots(sessionId, target.seq)) restoreSnapshot(snapshot, result)
  }
  // Messages à partir de la cible (incluse) et leurs instantanés, en une transaction.
  if (conversation) deleteMessagesFrom(sessionId, messageId, { inclusive: true })
  return result
}

/** Fichiers modifiés pendant la session : état d'origine (premier instantané) de chacun. */
function changedFiles(sessionId) {
  return firstSnapshots(sessionId).map((s) => ({
    path: s.path,
    existedBefore: s.existed,
    before: s.existed ? s.content ?? Buffer.alloc(0) : null,
  }))
}

module.exports = {
  listSessions,
  getSession,
  createSession,
  updateSession,
  updateSessionState,
  deleteSession,
  clearMessages,
  resetSystemPrompts,
  listMessages,
  listShownMessages,
  countMessages,
  hasUserMessage,
  lastUserMessageId,
  getMessage,
  addMessage,
  updateMessage,
  saveMessage,
  deleteMessagesFrom,
  buildModelHistory,
  listUserRequests,
  listSessionHeads,
  readSessionTexts,
  countSessionTexts,
  changedPaths,
  addSnapshot,
  listSnapshotsFrom,
  deleteSnapshotsFrom,
  rewind,
  changedFiles,
  // Exposés pour les tests et le moteur (réparation d'historique hors base, message
  // poussé en cours de tour).
  stripThink,
  repairToolHistory,
  userMessage,
  attachmentNote,
}
