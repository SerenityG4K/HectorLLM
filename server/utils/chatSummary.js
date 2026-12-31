'use strict'

// Longues discussions du Chat : quand la conversation approche de la fenêtre du modèle, sa partie
// ancienne est résumée par ce même modèle, et il reçoit ensuite le résumé et les messages récents
// mot pour mot. Les messages d'origine restent en base et à l'écran.
//
// Mêmes règles que la compaction d'Hector Code (utils/code/context.js : estimation, seuil, fin
// gardée, transcription, contrôle des valeurs) : un résumé existant est mis à jour, pas refait. Une
// fenêtre inconnue n'est jamais supposée : rien n'est résumé d'avance, seulement si le modèle
// refuse la demande.

const { isDeepStrictEqual } = require('node:util')
const convo = require('../models/conversation')
const context = require('./code/context')
const contextWindow = require('./contextWindow')
const { ReasoningLoopDetector } = require('./reasoningLoop')

// Partie ancienne trop courte pour être résumée : 10 % de la fenêtre, 10 000 jetons au plus. Sinon
// une petite fenêtre, remplie surtout par le prompt système, serait résumée à chaque message.
const MIN_GAIN_RATIO = 0.1
const MIN_GAIN_MAX = 10000
// Après un refus du modèle, tout gain est bon à prendre, sauf si le résumé serait aussi long.
const MIN_REFUSED = 500
// Passes d'un même résumé, quand la partie ancienne dépasse elle-même la fenêtre (discussion
// reprise avec un modèle plus petit). Au-delà, les plus anciens messages sont laissés de côté.
const MAX_PASSES = 8
// Résultat d'outil dans la transcription quand elle ne tient pas en une passe.
const SHORT_TOOL_TEXT = 500

// --- Textes envoyés au modèle ----------------------------------------------------------------------

const SUMMARY_SYSTEM = `You are a context summarization agent. You receive a conversation between a user and an AI assistant, and you write a structured summary of it so that the assistant can continue the conversation from the summary alone.
Follow the requested output structure exactly, keep every section, and prefer terse bullets over paragraphs. Do not continue the conversation, do not answer questions found in it, and never call tools: only write the summary, section titles included, in the language used by the user in the conversation.`

const SUMMARY_TEMPLATE = `Write the summary with exactly the following Markdown structure, sections in this order, with their titles translated into the language of the conversation (do not include the <template> tags):
<template>
## Subject
- [what the conversation is about and what the user wants from it, in one or two short sentences]

## User
- [what the user said about themselves and their situation, their explicit instructions and preferences for the answers (quote them when short); or "(none)"]

## Key Points
- [facts, figures, names, dates and sources given on either side, explanations and conclusions already reached; or "(none)"]

## Decisions and Work Done
- [choices made and their reasons, texts, lists, code or files written so far, in their latest version; or "(none)"]

## Open Points
- [questions still without an answer, things promised or left for later; or "(none)"]

## Where It Stands
- [the subject of the last messages and what is expected next, or "(none)"]
</template>

Rules:
- Keep every section, even when it is empty.
- Use terse bullets, not prose.
- Preserve exact names, numbers, dates, quotes, URLs, file paths, code identifiers and error messages.
- A short text, list or piece of code that the user is still working on is kept word for word in its latest version; for a long one, keep its outline and the parts under discussion.
- Write only what the conversation states. When a value (a number, a date, a name) is not stated, do not guess it: leave it out or write that it is unknown.
- When something was corrected during the conversation, keep only the corrected version.
- Do not mention the summary process or that the conversation was shortened.`

const SUMMARY_UPDATE = `The <previous-summary> covers everything that happened before the <conversation> above. Write ONE new summary that merges both: the previous summary is discarded afterwards, so anything you do not carry over is lost.
- Carry over what the user said about themselves, their instructions and preferences, the key points, the decisions and the open points of the previous summary, even when the conversation does not mention them again; drop only what is settled and no longer useful.
- The conversation is more recent: where it contradicts the previous summary, keep the conversation's version.
- Add the new facts, decisions and work from the conversation.
- Remove from "Open Points" what has been answered, and update "Subject" and "Where It Stands" to the current state of the conversation.`

function summaryRequest(transcript, previous) {
  const parts = [`Here is the conversation so far:\n\n<conversation>\n${transcript}\n</conversation>`]
  if (previous) {
    parts.push(`Here is the summary of the conversation before the <conversation> above:\n\n<previous-summary>\n${previous}\n</previous-summary>`)
    parts.push(SUMMARY_UPDATE)
  } else {
    parts.push('Create a summary of the conversation in the <conversation> tags above, so that the assistant can continue it.')
  }
  parts.push(SUMMARY_TEMPLATE)
  return parts.join('\n\n')
}

/** Ce qui remplace les messages résumés, en tête du premier message gardé. */
function summaryNotice(summary, { canSearch }) {
  return `<conversation_summary>
This conversation is too long for the context window: its first ${summary.messages} messages are replaced by the summary below. The messages after it are the most recent ones, word for word.

${summary.text}

The summary was written by a model and can be wrong or incomplete about details.${canSearch ? ' The original messages are still stored: when a detail matters and is not here, find it with conversation_search.' : ''} Continue the conversation from where it stands, without bringing up the summary.
</conversation_summary>`
}

// --- Rédaction du résumé ----------------------------------------------------------------------------

const OVERFLOW_RE = /context[ _-]?(length|window|size|overflow)|n_ctx|prompt (is )?too long|maximum context|too many tokens|exceeds? (the )?(available )?context|keep the first \d+ tokens/i

/** Le modèle a-t-il refusé la demande parce qu'elle dépasse sa fenêtre ? */
const isContextOverflow = (err) => err?.kind === 'context' || OVERFLOW_RE.test(String(err?.message || err || ''))

/** Texte coupé au milieu au-delà de `max` caractères. */
function cut(text, max) {
  if (text.length <= max) return text
  const head = Math.floor(max * 0.7)
  return `${text.slice(0, head)}\n[... ${text.length - max} characters omitted ...]\n${text.slice(text.length - (max - head))}`
}

const cutContent = (content, max) => (typeof content === 'string' ? cut(content, max)
  : Array.isArray(content) ? content.map((p) => (p?.type === 'text' ? { ...p, text: cut(String(p.text ?? ''), max) } : p)) : content)

/** Transcription d'un message de la discussion, en `max` caractères au plus. */
function transcriptOf(row, max, toolText = Infinity) {
  const messages = row.messages.map((m) => ({ ...m, content: cutContent(m.content, m.role === 'tool' ? toolText : Math.floor(max * 0.8)) }))
  return context.buildTranscript(messages, max)
}

const lengthOf = (texts) => texts.reduce((n, t) => n + t.length + 2, 0)

/** Transcriptions des messages : résultats d'outils raccourcis, puis plus anciens laissés de côté, si c'est trop long. */
function transcripts(rows, max) {
  let texts = rows.map((r) => transcriptOf(r, max)).filter(Boolean)
  if (lengthOf(texts) > max) texts = rows.map((r) => transcriptOf(r, max, SHORT_TOOL_TEXT)).filter(Boolean)
  let total = lengthOf(texts)
  let from = 1
  while (total > max * MAX_PASSES && from < texts.length - 1) total -= texts[from++].length + 2
  return from === 1 ? texts : [texts[0], `[... ${from - 1} earlier messages omitted ...]`, ...texts.slice(from)]
}

/** Une génération du modèle, sans outils ; coupée si elle tourne en boucle. */
async function generate({ provider, options, signal }, messages) {
  let out = ''
  const loop = new ReasoningLoopDetector()
  const own = new AbortController()
  await provider.streamChat({
    messages,
    tools: [],
    options,
    signal: AbortSignal.any([signal, own.signal]),
    onToken: (token) => {
      out += token
      if (loop.push(token)) own.abort(new Error('le modèle tourne en boucle'))
    },
  })
  own.signal.throwIfAborted()
  return context.extractSummary(out)
}

/** Résumé demandé deux fois au plus : un petit modèle rend parfois un texte vide. */
async function ask(model, messages) {
  let failure = new Error('le modèle a rendu un résumé vide')
  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      const summary = await generate(model, messages)
      if (summary) return summary
    } catch (err) {
      model.signal.throwIfAborted()
      if (isContextOverflow(err)) throw err
      failure = err
    }
  }
  throw failure
}

// « et/ou », « km/h » : deux mots séparés par une barre, pas un chemin mal recopié.
const invented = (summary, source) => context.unverifiedValues(summary, source).filter((v) => !/^\p{L}+\/\p{L}+$/u.test(v))

/** Une passe : le résumé, réécrit une fois s'il cite des valeurs absentes de ce que le modèle a lu. */
async function summarizePart(model, transcript, previous) {
  const base = [{ role: 'system', content: SUMMARY_SYSTEM }, { role: 'user', content: summaryRequest(transcript, previous) }]
  const summary = await ask(model, base)
  const source = `${transcript}\n\n${previous}`
  const missing = invented(summary, source)
  if (!missing.length) return summary
  try {
    const again = await ask(model, [...base, { role: 'assistant', content: summary }, {
      role: 'user',
      content: `These values in your summary do not appear in the conversation: ${missing.map((v) => `\`${v}\``).join(', ')}. Write the whole summary again with the same structure, keeping only what the conversation states: leave a value out, or write that it is unknown, rather than guess it.`,
    }])
    return invented(again, source).length <= missing.length ? again : summary
  } catch {
    model.signal.throwIfAborted()
    return summary
  }
}

/**
 * Résume `rows` (messages de la discussion) à la suite du résumé précédent, en autant de passes
 * qu'il en faut pour que chacune tienne dans la fenêtre.
 * @param {{ provider, options, signal: AbortSignal }} model
 * @param {{ rows: Array, previous?: string, window: number, scale?: number }} input
 *   scale : jetons réels par jeton estimé, d'après le dernier compte du modèle
 */
async function writeSummary(model, { rows, previous = '', window, scale = 1 }) {
  // Place laissée à la réponse et à un éventuel raisonnement.
  const reserve = Math.min(8192, Math.max(1024, Math.floor(window * 0.25)))
  let share = 1
  const room = (summary) => {
    const fixed = context.estimateTokens(SUMMARY_SYSTEM) + context.estimateTokens(summaryRequest('', summary)) + 200
    return Math.floor(Math.max(1000, (window - reserve) / Math.max(1, scale) - fixed) * context.CHARS_PER_TOKEN * share)
  }
  for (;;) {
    try {
      let summary = previous
      const texts = transcripts(rows, room(previous))
      if (!texts.length) throw new Error('il ne contient aucun texte')
      while (texts.length) {
        const max = room(summary)
        const part = [cut(texts.shift(), max)]
        while (texts.length && lengthOf(part) + texts[0].length <= max) part.push(texts.shift())
        // Une coupe peut laisser une moitié d'émoji, que des serveurs de modèles refusent.
        summary = await summarizePart(model, part.join('\n\n').toWellFormed(), summary)
      }
      return summary
    } catch (err) {
      // Estimation trop basse : une seule reprise, par parties deux fois plus courtes.
      if (share < 1 || !isContextOverflow(err)) throw err
      share = 0.5
    }
  }
}

// --- Contexte d'un tour -----------------------------------------------------------------------------

/** Message avec le résumé en tête : pas deux messages de l'utilisateur de suite, que des gabarits refusent. */
function withNotice(message, notice) {
  if (typeof message.content === 'string') return { ...message, content: `${notice}\n\n${message.content}` }
  const [first, ...rest] = message.content
  return { ...message, content: first?.type === 'text' ? [{ ...first, text: `${notice}\n\n${first.text}` }, ...rest] : [{ type: 'text', text: notice }, first, ...rest].filter(Boolean) }
}

class ChatContext {
  /**
   * @param {{ conversationId: string, system: string, tools: Array, provider: object, model: string,
   *           options: object, signal: AbortSignal, beforeMessageId?: string, onEvent: Function }} o
   *   tools : définitions envoyées au modèle ; beforeMessageId : réponse régénérée ;
   *   onEvent({ state, … }) : avancement du résumé (événement SSE `summary`)
   */
  constructor({ conversationId, system, tools, provider, model, options, signal, beforeMessageId, onEvent }) {
    Object.assign(this, { conversationId, provider, model, options, signal, onEvent })
    this.system = { role: 'system', content: system }
    this.canSearch = tools.some((t) => t.function?.name === 'conversation_search')
    this.fixed = context.estimateTokens(this.system) + context.estimateTokens(JSON.stringify(tools))
    this.rows = convo.getHistoryRows(conversationId, { beforeMessageId })
    // La demande en cours, jamais résumée.
    this.request = this.rows.findLastIndex((r) => r.role === 'user')
    const stored = convo.getSummary(conversationId)
    const through = stored ? this.rows.findIndex((r) => r.id === stored.throughMessageId) : -1
    this.summary = through !== -1 && through < this.request ? stored : null
    // Premier message envoyé tel quel.
    this.first = this.summary ? through + 1 : 0
    this.minScale = context.USAGE_FLOOR
    this.failed = false
    this.recovered = false
  }

  /** Messages à envoyer au modèle : ceux d'une discussion sans résumé sont inchangés. */
  messages() {
    const kept = this.rows.slice(this.first).flatMap((r) => r.messages)
    if (!this.summary) return [this.system, ...kept]
    const notice = summaryNotice(this.summary, this)
    return kept[0]?.role === 'user' ? [this.system, withNotice(kept[0], notice), ...kept.slice(1)] : [this.system, { role: 'user', content: notice }, ...kept]
  }

  /**
   * Messages d'où viennent les adresses que web_fetch peut ouvrir (utils/tools/urlTrust.js) : les
   * vrais, pas le résumé, que le modèle a écrit. Sans résumé : ceux qui sont envoyés.
   */
  sources(journal = []) {
    return this.summary ? [...this.rows.flatMap((r) => r.messages), ...journal] : undefined
  }

  /** Jetons estimés d'un message ; le raisonnement des réponses passées n'est pas renvoyé au modèle. */
  tokensOf(row) {
    row.tokens ??= row.messages.reduce((n, m) => n + context.estimateTokens(
      m.role === 'assistant' && typeof m.content === 'string' && this.options.preserveThinking !== 'session' ? { ...m, content: context.stripThink(m.content) } : m), 0)
    return row.tokens
  }

  sum(from, to = this.rows.length) {
    let n = 0
    for (let i = from; i < to; i++) n += this.tokensOf(this.rows[i])
    return n
  }

  /** Taille de la demande : { pure } estimée, { used } corrigée par le dernier compte du modèle. */
  size(extra = 0) {
    const pure = this.fixed + (this.summary ? context.estimateTokens(summaryNotice(this.summary, this)) : 0) + this.sum(this.first) + extra
    const measure = convo.getTokenMeasure(this.conversationId)
    const at = measure ? this.rows.findIndex((r) => r.id === measure.throughMessageId) : -1
    let reported = 0
    if (at >= this.first) {
      // Le raisonnement de cette réponse a été compté, mais il n'est pas renvoyé.
      const row = this.rows[at]
      const thinking = row.messages.reduce((n, m) => n + context.estimateTokens(m), 0) - this.tokensOf(row)
      reported = measure.tokens - Math.round(thinking * context.USAGE_FLOOR) + this.sum(at + 1) + extra
    }
    return { pure, used: Math.max(reported, Math.round(pure * this.minScale)) }
  }

  /**
   * Début de la fin gardée mot pour mot : le message de l'utilisateur le plus ancien qui tient dans
   * la moitié de la place restante. Rend `this.first` quand il n'y a rien à résumer.
   */
  tailStart(window, scale, extra = 0) {
    const room = context.compactionThreshold(window) / scale - this.fixed - this.sum(this.request) - extra
    const budget = Math.min(context.tailBudget(window), Math.max(0, Math.floor(room / 2)))
    let start = this.request
    let used = 0
    for (let i = this.request - 1; i >= this.first; i--) {
      used += this.tokensOf(this.rows[i])
      if (used > budget) break
      if (this.rows[i].role === 'user') start = i
    }
    return start
  }

  /** La demande seule, sans rien de la discussion, dépasse-t-elle déjà la fenêtre ? */
  hopeless(window, scale, extra = 0) {
    return (this.fixed + this.sum(this.request) + extra) * scale >= window
  }

  /** Avant l'envoi : résume la partie ancienne si la conversation approche de la fenêtre du modèle. */
  async fit() {
    if (this.first >= this.request) return
    // Un serveur qui charge ses modèles vient peut-être de charger celui-ci : toujours redemandée.
    const window = await contextWindow.read(this.provider, this.model, { fresh: this.provider.loadsModels })
    this.signal.throwIfAborted()
    if (!window) return
    const { pure, used } = this.size()
    if (used <= context.compactionThreshold(window)) return
    const scale = used / pure
    const start = this.tailStart(window, scale)
    if (this.hopeless(window, scale) || this.sum(this.first, start) * scale < Math.min(MIN_GAIN_MAX, window * MIN_GAIN_RATIO)) return
    await this.summarize(start, window)
  }

  /**
   * Le modèle a refusé la demande : si elle dépassait sa fenêtre, résume une fois et rend true (le
   * tour repart). `journal` : ce que le tour a déjà fait (appels d'outils), gardé tel quel.
   */
  async recover(err, journal) {
    if (this.recovered || this.failed || this.signal.aborted || !isContextOverflow(err)) return false
    // Une réponse déjà commencée ne se recommence pas.
    const last = journal.at(-1)
    if (this.first >= this.request || (last?.role === 'assistant' && !last.tool_calls?.length)) return false
    this.recovered = true
    const known = await contextWindow.read(this.provider, this.model, { fresh: true })
    const extra = context.estimateTokens(journal)
    const before = this.size(extra)
    // Fenêtre inconnue : on sait seulement que cette demande la dépasse.
    const window = known || Math.max(2048, Math.floor(before.used / 2))
    // Elle était donc plus longue qu'estimé.
    if (known) this.minScale = Math.max(this.minScale, known / before.pure)
    const scale = this.size(extra).used / before.pure
    if (known && this.hopeless(known, scale, extra)) return false
    const tail = this.tailStart(window, scale, extra)
    const start = tail > this.first ? tail : this.request
    return this.sum(this.first, start) >= MIN_REFUSED && this.summarize(start, window, extra)
  }

  /** Résume jusqu'au message `start` exclu et garde le résumé. Rend false si c'est impossible. */
  async summarize(start, window, extra = 0) {
    const { pure, used } = this.size(extra)
    const scale = used / pure
    this.onEvent({ state: 'running' })
    try {
      const covered = this.rows.slice(0, start)
      const text = await writeSummary({ provider: this.provider, options: this.options, signal: this.signal }, {
        rows: covered.slice(this.first), previous: this.summary?.text, window, scale,
      })
      this.signal.throwIfAborted()
      if (context.estimateTokens(text) >= this.sum(this.first, start) + context.estimateTokens(this.summary?.text)) throw new Error('le résumé est aussi long que les messages')
      // Un message résumé peut avoir été modifié ou supprimé pendant la rédaction.
      const now = convo.getHistoryRows(this.conversationId)
      if (!covered.every((r, i) => now[i]?.id === r.id && isDeepStrictEqual(now[i].messages, r.messages))) throw new Error('la discussion a été modifiée entre-temps')
      const summary = { text, messages: start, throughMessageId: covered.at(-1).id }
      convo.saveSummary(this.conversationId, summary)
      this.summary = summary
      this.first = start
    } catch (err) {
      this.signal.throwIfAborted()
      this.failed = true
      this.onEvent({ state: 'failed', message: `Le début de la discussion n’a pas pu être résumé : ${err.message}` })
      return false
    }
    this.minScale = Math.max(this.minScale, scale)
    this.onEvent({ state: 'done', throughMessageId: this.summary.throughMessageId, messages: this.summary.messages, before: used, after: this.size(extra).used })
    return true
  }
}

module.exports = { ChatContext, writeSummary, isContextOverflow, SUMMARY_SYSTEM }
