'use strict'

// Questions à côté d'une session Hector Code (« /btw », comme Claude Code) : une question sur
// le travail en cours, posée sans interrompre le tour et sans rien ajouter à la conversation.
// Le modèle voit ce que voit la session (prompt système, messages, résultats d'outils déjà
// reçus, y compris ceux du tour en cours, mais pas la réponse qu'il est en train d'écrire)
// et les derniers échanges à côté ; il n'a AUCUN outil et répond en une fois. Les échanges
// sont gardés à part (table code_btw, les KEEP derniers par session) : ils n'entrent jamais
// dans l'historique du modèle de la session.

const crypto = require('node:crypto')
const { getDb } = require('../database')
const context = require('./context')

/** Échanges gardés par session, et vus par la question suivante (comme Claude Code). */
const KEEP = 20
const MAX_QUESTION = 20000

// --- Stockage -------------------------------------------------------------------------------

function rowOf(r) {
  return { id: r.id, question: r.question, answer: r.answer, createdAt: r.created_at }
}

/** Échanges d'une session, du plus ancien au plus récent. */
function list(sessionId) {
  return getDb()
    .prepare('SELECT * FROM code_btw WHERE session_id = ? ORDER BY created_at ASC, rowid ASC')
    .all(sessionId)
    .map(rowOf)
}

/** Ajoute un échange et ne garde que les KEEP derniers. */
function add({ sessionId, question, answer, id = crypto.randomUUID(), createdAt = Date.now() }) {
  const db = getDb()
  db.prepare('INSERT INTO code_btw (id, session_id, question, answer, created_at) VALUES (?, ?, ?, ?, ?)').run(id, sessionId, question, answer, createdAt)
  db.prepare(`DELETE FROM code_btw WHERE session_id = ? AND rowid NOT IN (
      SELECT rowid FROM code_btw WHERE session_id = ? ORDER BY created_at DESC, rowid DESC LIMIT ?)`).run(sessionId, sessionId, KEEP)
  return { id, question, answer, createdAt }
}

/** Efface les échanges d'une session ; rend leur nombre. */
function clear(sessionId) {
  return getDb().prepare('DELETE FROM code_btw WHERE session_id = ?').run(sessionId).changes
}

// --- Messages envoyés au modèle ---------------------------------------------------------------

/**
 * Consigne de la question (texte de Claude Code pour /btw, adapté : la session peut être au
 * repos, et une question suivante voit celle-ci).
 */
function sideReminder({ busy }) {
  return `<system-reminder>This is a side question from the user. You must answer this question directly in a single response.

IMPORTANT CONTEXT:
- You are a separate, lightweight agent spawned to answer this one question
${busy
    ? '- The main agent is NOT interrupted - it continues working independently in the background'
    : '- The main agent is idle and is not affected - this question and your answer stay out of its conversation'}
- You share the conversation context but are a completely separate instance
- Do NOT reference being interrupted or what you were "previously doing" - that framing is incorrect

CRITICAL CONSTRAINTS:
- You have NO tools available - you cannot read files, run commands, search, or take any actions
- This is a one-off response - the user may ask another side question later, which will see this one and your answer
- You can ONLY provide information based on what you already know from the conversation context
- NEVER say things like "Let me try...", "I'll now...", "Let me check...", or promise to take any action
- If you don't know the answer, say so - do not offer to look it up or investigate

Simply answer the question with the information you have. Write your answer in the language of the question.
</system-reminder>`
}

const EARLIER = '<system-reminder>Earlier side question from the user, answered outside the main conversation.</system-reminder>'

const questionBlock = (q) => `<question>\n${q}\n</question>`

/** Contenu d'un message en liste de parties (texte et images). */
function parts(content) {
  if (Array.isArray(content)) return content
  return typeof content === 'string' && content ? [{ type: 'text', text: content }] : []
}

/**
 * Ajoute un message ; deux messages user de suite n'en font qu'un (gabarits qui exigent
 * l'alternance : la session peut finir sur la demande du tour qui commence).
 */
function append(list, message) {
  const prev = list[list.length - 1]
  if (prev?.role === 'user' && message.role === 'user') {
    const joined = typeof prev.content === 'string' && typeof message.content === 'string'
      ? `${prev.content}\n\n${message.content}`
      : [...parts(prev.content), ...parts(message.content)]
    list[list.length - 1] = { role: 'user', content: joined }
  } else list.push(message)
}

/**
 * Messages de la question. `history` : historique de la session (sans message system),
 * `exchanges` : échanges à côté précédents. Ce qui dépasse le contexte est retiré : les plus
 * anciens échanges à côté d'abord, puis la conversation est remplacée par sa transcription
 * (partie la plus récente), comme pour la compaction.
 */
function buildMessages({ systemPrompt, history = [], exchanges = [], question, busy = false, contextLength = 32768 }) {
  const ctx = Math.max(2048, Number(contextLength) || 32768)
  // Réserve : la réponse (et un éventuel raisonnement).
  const reserve = Math.min(8192, Math.max(1024, Math.floor(ctx * 0.25)))
  const budget = ctx - reserve
  const final = { role: 'user', content: `${sideReminder({ busy })}\n\n${questionBlock(question)}` }
  const compose = (conversation, earlier) => {
    const out = systemPrompt ? [{ role: 'system', content: systemPrompt }] : []
    for (const m of conversation) append(out, m)
    for (const e of earlier) {
      append(out, { role: 'user', content: `${EARLIER}\n\n${questionBlock(e.question)}` })
      out.push({ role: 'assistant', content: context.stripThink(e.answer) || '(no answer)' })
    }
    append(out, final)
    return out
  }
  let earlier = exchanges.slice(-KEEP)
  for (;;) {
    const messages = compose(history, earlier)
    if (context.estimateTokens(messages) <= budget) return { messages, trimmed: earlier.length < exchanges.length ? 'exchanges' : null }
    if (!earlier.length) break
    earlier = earlier.slice(1)
  }
  // Conversation trop longue : sa transcription, partie la plus récente.
  const fixed = context.estimateTokens(compose([], [])) + 200
  const transcript = context.buildTranscript(history, Math.max(2000, (budget - fixed) * 3))
  const conversation = transcript.trim() ? [{ role: 'user', content: `<system-reminder>The conversation so far is too long to be shown in full; here is its transcript (most recent part):\n\n${transcript}\n</system-reminder>` }] : []
  return { messages: compose(conversation, []), trimmed: 'conversation' }
}

// --- Réponse ----------------------------------------------------------------------------------

/**
 * Pose la question au modèle, sans outils. `onToken(text)` reçoit le flux (raisonnement
 * `<think>` compris). Rend la réponse complète (brute). Lève une erreur si elle est vide ou
 * si le modèle boucle.
 */
async function ask({ provider, messages, options = {}, signal, onToken = () => {} }) {
  if (!provider || typeof provider.streamChat !== 'function') throw new Error('Aucun modèle disponible pour répondre.')
  const { ReasoningLoopDetector } = require('../reasoningLoop')
  const loop = new ReasoningLoopDetector()
  const stop = new AbortController()
  const callSignal = signal ? AbortSignal.any([signal, stop.signal]) : stop.signal
  let out = ''
  let found = null
  try {
    await provider.streamChat({
      messages,
      tools: [],
      options: { ...(options || {}), purpose: 'code' },
      signal: callSignal,
      onToken: (t) => {
        if (typeof t !== 'string' || !t || found) return
        out += t
        onToken(t)
        found = loop.push(t)
        if (found) stop.abort()
      },
    })
  } catch (err) {
    if (!found || signal?.aborted) throw err
  }
  signal?.throwIfAborted?.()
  if (found) throw new Error(found.kind === 'degenerate' ? 'Sortie répétitive : le modèle répétait les mêmes caractères sans fin.' : 'Boucle de raisonnement : le modèle répétait les mêmes passages dans sa réflexion.')
  if (!context.stripThink(out).trim()) throw new Error('Le modèle a renvoyé une réponse vide.')
  return out
}

module.exports = { KEEP, MAX_QUESTION, list, add, clear, sideReminder, buildMessages, ask }
