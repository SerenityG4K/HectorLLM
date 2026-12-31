'use strict'

// Contexte de Hector Code : estimation du nombre de tokens d'un historique, élagage
// des vieilles sorties d'outils et compaction (résumé) quand la fenêtre du modèle se
// remplit.
//
// Stratégie en deux temps, d'après opencode (MIT) — idées réimplémentées ici :
//  1. élagage « collant » par lots : au-delà d'une réserve récente protégée, les
//     sorties d'outils plus anciennes sont remplacées par un marqueur, une fois pour
//     toutes (le moteur persiste le résultat : l'historique reste stable, le cache KV
//     n'est invalidé qu'à ce moment-là) ;
//  2. si cela ne suffit pas, résumé d'une TRANSCRIPTION sérialisée de la partie
//     ancienne ; la fin récente est conservée mot pour mot et le résumé précédent est
//     mis à jour plutôt que refait.

// Estimation volontairement pessimiste (code + JSON ≈ 3 caractères par token) :
// mieux vaut compacter un peu tôt que déborder de la fenêtre du modèle.
const CHARS_PER_TOKEN = 3
// Part réelle de cette estimation, au moins : elle sert de plancher au compte du serveur (Ollama
// ne compte pas les jetons servis par son cache) et le remplace quand il n'en donne pas.
const USAGE_FLOOR = 0.75
const MESSAGE_OVERHEAD = 4
const IMAGE_TOKENS = 800
const DEFAULT_CONTEXT = 32768

// Élagage (valeurs d'opencode, plafonnées pour les petites fenêtres des modèles locaux).
const PRUNE_PROTECT = 40000
const PRUNE_MINIMUM = 20000
const PRUNED_TOOL_RESULT = '[Old tool result content cleared]'
// Sorties petites ou précieuses (rapport de sous-agent, réponses de l'utilisateur,
// approbation du plan) : jamais élaguées.
const PROTECTED_TOOLS = new Set(['Task', 'AskUserQuestion', 'ExitPlanMode', 'TodoWrite'])

// Queue récente gardée mot pour mot lors d'un résumé.
const MIN_TAIL_TOKENS = 2000
const MAX_TAIL_TOKENS = 15000
// Transcription : sortie d'un outil bornée comme chez opencode, puis de plus en plus
// courte si la transcription ne tient pas dans la fenêtre.
const TOOL_TEXT_STEPS = [2000, 600, 200]

function validContext(contextLength) {
  return Number.isFinite(contextLength) && contextLength > 0 ? Math.floor(contextLength) : DEFAULT_CONTEXT
}

function textTokens(text) {
  return text ? Math.ceil(String(text).length / CHARS_PER_TOKEN) : 0
}

function contentTokens(content) {
  if (content == null) return 0
  if (typeof content === 'string') return textTokens(content)
  if (Array.isArray(content)) {
    return content.reduce((n, part) => {
      if (!part || typeof part !== 'object') return n + textTokens(part)
      if (part.type === 'image_url' || part.type === 'image') return n + IMAGE_TOKENS
      return n + textTokens(part.text ?? '')
    }, 0)
  }
  return textTokens(JSON.stringify(content))
}

function messageTokens(m) {
  if (!m || typeof m !== 'object') return textTokens(m)
  let n = MESSAGE_OVERHEAD + contentTokens(m.content)
  for (const call of m.tool_calls || []) {
    n += MESSAGE_OVERHEAD + textTokens(call.function?.name) + textTokens(call.function?.arguments)
  }
  return n
}

/**
 * Estime le nombre de tokens d'un historique OpenAI (ou d'un message, d'un texte,
 * d'une liste de définitions d'outils).
 * @param {Array|object|string} messages
 */
function estimateTokens(messages) {
  if (messages == null) return 0
  if (typeof messages === 'string') return textTokens(messages)
  if (Array.isArray(messages)) {
    // Le raisonnement des étapes du tour en cours (après le dernier message user) est
    // renvoyé au modèle : il compte ; celui des tours précédents n'est plus envoyé.
    let start = 0
    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i]?.role === 'user') {
        start = i + 1
        break
      }
    }
    return messages.reduce((n, m, i) => {
      if (!(m && typeof m === 'object' && (m.role || m.content !== undefined))) return n + textTokens(JSON.stringify(m))
      const reasoning = i >= start && m.role === 'assistant' && typeof m.provider_data?.reasoning === 'string' ? textTokens(m.provider_data.reasoning) : 0
      return n + messageTokens(m) + reasoning
    }, 0)
  }
  return messages.role || messages.content !== undefined ? messageTokens(messages) : textTokens(JSON.stringify(messages))
}

// --- Budgets ---------------------------------------------------------------------

/** Fenêtre utile : contexte moins une réserve de sortie (min(20k, 25 %)), comme opencode. */
function usableContext(contextLength) {
  const ctx = validContext(contextLength)
  return Math.max(1024, ctx - Math.min(20000, Math.floor(ctx * 0.25)))
}

/** Seuil de compaction : le ratio réglé par l'utilisateur, sans dépasser la fenêtre utile. */
function compactionThreshold(contextLength, ratio = 0.8) {
  const ctx = validContext(contextLength)
  const r = Number.isFinite(ratio) && ratio > 0 && ratio <= 1 ? ratio : 0.8
  return Math.floor(Math.min(ctx * r, usableContext(ctx)))
}

/** Élagage : sorties récentes protégées (≤ 30 % du contexte) et gain minimal (≤ 15 %). */
function pruneLimits(contextLength) {
  const ctx = validContext(contextLength)
  return { protect: Math.min(PRUNE_PROTECT, Math.floor(ctx * 0.3)), minimum: Math.min(PRUNE_MINIMUM, Math.floor(ctx * 0.15)) }
}

/** Queue conservée mot pour mot : ≈ 25 % de la fenêtre utile, entre 2k et 15k tokens. */
function tailBudget(contextLength) {
  return Math.min(MAX_TAIL_TOKENS, Math.max(MIN_TAIL_TOKENS, Math.floor(usableContext(contextLength) * 0.25)))
}

// --- Élagage ---------------------------------------------------------------------

function partsText(content) {
  if (content == null) return ''
  if (typeof content === 'string') return content
  if (Array.isArray(content)) {
    return content.map((p) => (p?.type === 'image_url' || p?.type === 'image' ? '[image]' : p?.text ?? '')).filter(Boolean).join('\n')
  }
  return JSON.stringify(content)
}

/**
 * Sorties d'outils à élaguer (idée d'opencode) : en remontant l'historique, les
 * `protect` premiers tokens de sorties sont gardés ; au-delà, tout est candidat.
 * Rien n'est élagué si le gain reste sous `minimum` (un lot, pas un grignotage
 * appel après appel qui invaliderait le cache à chaque requête). S'arrête à la
 * première sortie déjà élaguée : ce qui la précède l'a été au même moment.
 * Les résultats pas encore vus par le modèle (après le dernier message assistant)
 * ne sont jamais élagués ; ils comptent dans la réserve protégée.
 * @param {Array} messages  historique OpenAI
 * @param {{ contextLength?: number, protect?: number, minimum?: number }} opts
 * @returns {{ ids: Set<string>, freed: number }}  identifiants d'appels (tool_call_id)
 */
function planPrune(messages, { contextLength, protect, minimum } = {}) {
  const list = Array.isArray(messages) ? messages : []
  const limits = pruneLimits(contextLength)
  const keep = Number.isFinite(protect) ? protect : limits.protect
  const least = Number.isFinite(minimum) ? minimum : limits.minimum
  const markerTokens = textTokens(PRUNED_TOOL_RESULT)
  const ids = new Set()
  let seen = 0
  let freed = 0
  let from = list.length - 1
  for (; from >= 0 && list[from]?.role !== 'assistant'; from--) {
    if (list[from]?.role === 'tool') seen += textTokens(partsText(list[from].content))
  }
  for (let i = from; i >= 0; i--) {
    const m = list[i]
    if (!m || m.role !== 'tool') continue
    const text = partsText(m.content)
    if (text === PRUNED_TOOL_RESULT) break
    if (PROTECTED_TOOLS.has(m.name) || m.tool_call_id == null || m.tool_call_id === '') continue
    const tokens = textTokens(text)
    seen += tokens
    if (seen <= keep || tokens <= markerTokens) continue
    ids.add(String(m.tool_call_id))
    freed += tokens - markerTokens
  }
  return ids.size && freed >= least ? { ids, freed } : { ids: new Set(), freed: 0 }
}

/** Remplace en place la sortie des appels `ids` par le marqueur ; renvoie le nombre de messages changés. */
function applyPrune(messages, ids) {
  let count = 0
  if (!ids || !ids.size) return 0
  for (const m of messages || []) {
    if (m && m.role === 'tool' && ids.has(String(m.tool_call_id)) && m.content !== PRUNED_TOOL_RESULT) {
      m.content = PRUNED_TOOL_RESULT
      count++
    }
  }
  return count
}

// --- Queue conservée ---------------------------------------------------------------

/**
 * Début possible de la queue : un message assistant (avec ses résultats d'outils), ou
 * un message user qui ne complète pas des résultats d'outils (images renvoyées).
 */
function isTailStart(messages, i) {
  const m = messages[i]
  if (!m) return false
  if (m.role === 'assistant') return true
  return m.role === 'user' && (i === 0 || messages[i - 1]?.role !== 'tool')
}

/**
 * Index du début de la queue récente gardée mot pour mot : le plus ancien début
 * possible dont la queue tient dans `budget` tokens (messages.length = aucune).
 */
function selectTail(messages, budget) {
  const list = messages || []
  let used = 0
  let start = list.length
  for (let i = list.length - 1; i >= 0; i--) {
    used += messageTokens(list[i])
    if (used > budget) break
    if (isTailStart(list, i)) start = i
  }
  return start
}

// --- Résumé ----------------------------------------------------------------------

const WRAPPER_HEAD = 'This session is being continued from a previous conversation that ran out of context. The conversation is summarized below:\n<summary>\n'
// Un résumé peut se tromper sur une valeur (essais Qwen4 : « de 11 à 12 » au lieu de 10) :
// relire la source avant d'affirmer une valeur qu'il donne.
const WRAPPER_TAIL = '\n</summary>\nThe summary was written by a model and can be wrong about details: before you rely on a specific value from it (a number, a setting, the content of a file), check it in the files or in a command\'s output.\nContinue from where it left off without asking the user further questions.'
// Fin des enveloppes d'avant (reconnue dans un historique déjà formé).
const LEGACY_WRAPPER_TAIL = '\n</summary>\nContinue from where it left off without asking the user further questions.'

/** Message utilisateur qui remplace un historique compacté (texte exact partagé avec models/codeSession). */
function compactWrapper(summary) {
  return WRAPPER_HEAD + String(summary || '').trim() + WRAPPER_TAIL
}

/**
 * Sépare le résumé d'une compaction précédente (1er message, éventuellement fusionné
 * avec le message user suivant) du reste de l'historique.
 * @returns {{ previousSummary: string, messages: Array }}
 */
function splitPreviousSummary(history) {
  const list = Array.isArray(history) ? history : []
  const first = list[0]
  if (!first || first.role !== 'user') return { previousSummary: '', messages: list }
  const parts = Array.isArray(first.content) ? first.content : null
  const textIndex = parts ? parts.findIndex((p) => p && p.type === 'text') : -1
  const text = parts ? (textIndex === -1 ? '' : String(parts[textIndex].text ?? '')) : String(first.content ?? '')
  if (!text.startsWith(WRAPPER_HEAD)) return { previousSummary: '', messages: list }
  let tail = WRAPPER_TAIL
  let end = text.indexOf(tail, WRAPPER_HEAD.length)
  if (end === -1) {
    tail = LEGACY_WRAPPER_TAIL
    end = text.indexOf(tail, WRAPPER_HEAD.length)
  }
  if (end === -1) return { previousSummary: '', messages: list }
  const previousSummary = text.slice(WRAPPER_HEAD.length, end).trim()
  const rest = text.slice(end + tail.length).replace(/^\s+/, '')
  let remainder = null
  if (parts) {
    const others = parts.filter((_, i) => i !== textIndex)
    const content = rest ? [{ type: 'text', text: rest }, ...others] : others
    if (content.length) remainder = { role: 'user', content }
  } else if (rest) {
    remainder = { role: 'user', content: rest }
  }
  return { previousSummary, messages: remainder ? [remainder, ...list.slice(1)] : list.slice(1) }
}

// Prompt de résumé : gabarit court d'opencode (MIT), reformulé pour Hector Code.
const SUMMARY_SYSTEM = `You are a context summarization agent. You receive a conversation between a user and a coding agent, and you write a structured summary of it so that another coding agent can continue the work from the summary alone.
Follow the requested output structure exactly, keep every section, and prefer terse bullets over paragraphs. Do not continue the conversation, do not answer questions found in it, and never call tools: only write the summary, in the language used by the user in the conversation.`

const SUMMARY_TEMPLATE = `Write the summary with exactly the following Markdown structure, sections in this order (do not include the <template> tags):
<template>
## Objective
- [what the user is trying to accomplish, in one or two short sentences]

## Important Details
- [the user's explicit instructions, constraints and preferences (quote them when short), decisions and their reasons, key facts and assumptions, anything needed to continue exactly; or "(none)"]

## Work State
### Completed
- [work finished, facts verified, changes made (with file paths); or "(none)"]

### Active
- [work in progress, partial changes, current investigation; or "(none)"]

### Blocked
- [blockers, failing commands or tests, open questions; or "(none)"]

## Next Move
1. [the immediate next concrete action, or "(none)"]
2. [the action after it, if known, or "(none)"]

## Relevant Files
- [file or directory path: why it matters; or "(none)"]
</template>

Rules:
- Keep every section, even when it is empty.
- Use terse bullets, not prose.
- Preserve exact file paths, symbols, commands, error messages, URLs and identifiers.
- Write only what the conversation states. When a value (a number, a path, a name, a setting) is not stated, do not guess it: leave it out or write that it is unknown.
- If the agent keeps a todo list, reflect its latest state in "Work State".
- Do not mention the summary process or that the context was compacted.`

const SUMMARY_UPDATE = `The <previous-summary> covers everything that happened before the <conversation> above. Write ONE new summary that merges both: the previous summary is discarded afterwards, so anything you do not carry over is lost.
- Carry over the objectives, constraints, user instructions, decisions and open work of the previous summary, even when the conversation does not mention them again; drop only what is finished and no longer useful.
- The conversation is more recent: where it contradicts the previous summary, keep the conversation's version.
- Add the new progress, decisions, constraints and context from the conversation.
- Move finished items from "Active" to "Completed", update "Blocked" when a blocker is resolved, and update "Objective" and "Next Move" to the current state of the work.`

// Gardé pour compatibilité (export historique) : c'est le gabarit du résumé.
const COMPACT_PROMPT = SUMMARY_TEMPLATE

/**
 * Retire le raisonnement : blocs <think>/<thinking> (même non refermés) et tout ce qui
 * précède une balise fermante orpheline (gabarit qui ouvre <think> lui-même). Appliqué
 * jusqu'à stabilité : le résultat est un point fixe, identique à ce que produit
 * models/codeSession à partir de lui (historique rejoué octet pour octet).
 */
function stripThink(text) {
  let s = String(text ?? '')
  for (let round = 0; round < 8; round++) {
    let t = s
    for (;;) {
      const close = /<\/think(?:ing)?>/i.exec(t)
      if (!close) break
      const open = /<think(?:ing)?>/i.exec(t)
      if (open && open.index < close.index) break
      t = t.slice(close.index + close[0].length)
    }
    t = t.replace(/<think(?:ing)?>[\s\S]*?(?:<\/think(?:ing)?>|$)/gi, '').trim()
    if (t === s) return t
    s = t
  }
  return s
}

/**
 * Raisonnement d'une réponse : contenu des blocs <think>/<thinking> (même non refermés) et
 * texte qui précède une balise fermante orpheline en tête — exactement ce que stripThink
 * retire. Blocs séparés par une ligne vide.
 */
function extractThink(text) {
  let s = String(text ?? '')
  const parts = []
  for (;;) {
    const close = /<\/think(?:ing)?>/i.exec(s)
    if (!close) break
    const open = /<think(?:ing)?>/i.exec(s)
    if (open && open.index < close.index) break
    parts.push(s.slice(0, close.index))
    s = s.slice(close.index + close[0].length)
  }
  for (const m of s.matchAll(/<think(?:ing)?>([\s\S]*?)(?:<\/think(?:ing)?>|$)/gi)) parts.push(m[1])
  return parts.map((p) => p.trim()).filter(Boolean).join('\n\n')
}

function clip(text, max) {
  const s = String(text ?? '')
  if (s.length <= max) return s
  return `${s.slice(0, max)}\n[truncated]`
}

/** Entrées de transcription d'un message OpenAI (format d'opencode : [User]: …). */
function renderEntry(m, toolMax) {
  if (!m || typeof m !== 'object') return null
  if (m.role === 'user') {
    const text = partsText(m.content).trim()
    return text ? `[User]: ${text}` : null
  }
  if (m.role === 'assistant') {
    const out = []
    const text = stripThink(partsText(m.content))
    if (text) out.push(`[Assistant]: ${text}`)
    for (const call of m.tool_calls || []) {
      out.push(`[Assistant tool call]: ${call.function?.name || '?'}(${clip(call.function?.arguments || '{}', toolMax)})`)
    }
    return out.length ? out.join('\n') : null
  }
  if (m.role === 'tool') {
    const text = partsText(m.content)
    const error = /^<error>([\s\S]*)<\/error>$/.exec(text.trim())
    return error ? `[Tool error]: ${clip(error[1], toolMax)}` : `[Tool result]: ${clip(text, toolMax)}`
  }
  return null
}

/**
 * Transcription sérialisée qui tient dans `budgetChars` : sorties et arguments d'outils
 * raccourcis d'abord (le plus volumineux, le moins utile au résumé), puis retrait des
 * entrées les plus anciennes en gardant la première demande.
 */
function buildTranscript(history, budgetChars) {
  const messages = (history || []).filter((m) => m && m.role !== 'system')
  let entries = []
  for (const toolMax of TOOL_TEXT_STEPS) {
    entries = messages.map((m) => renderEntry(m, toolMax)).filter(Boolean)
    const total = entries.reduce((n, e) => n + e.length + 2, 0)
    if (total <= budgetChars) return entries.join('\n\n')
  }
  if (!entries.length) return ''
  const first = clip(entries[0], Math.floor(budgetChars * 0.2))
  const tail = []
  let used = first.length + 80
  for (let i = entries.length - 1; i >= 1; i--) {
    const entry = clip(entries[i], Math.max(400, Math.floor(budgetChars * 0.3)))
    if (used + entry.length + 2 > budgetChars) break
    tail.unshift(entry)
    used += entry.length + 2
  }
  const omitted = entries.length - 1 - tail.length
  return [first, omitted > 0 ? `[... ${omitted} earlier entries omitted ...]` : null, ...tail].filter(Boolean).join('\n\n')
}

/**
 * Texte du résumé : contenu des balises <summary> s'il y en a (anciens gabarits),
 * sinon la réponse sans raisonnement, sans <analysis> et sans balises <template>.
 */
function extractSummary(raw) {
  const text = stripThink(raw)
  const tagged = /<summary>([\s\S]*?)(?:<\/summary>|$)/i.exec(text)
  if (tagged && tagged[1].trim()) return tagged[1].trim()
  return text
    .replace(/<analysis>[\s\S]*?(<\/analysis>|$)/gi, '')
    .replace(/<\/?(?:summary|template)>/gi, '')
    .trim()
}

// --- Contrôle du résumé : le modèle propose, le code vérifie ---------------------------
// Valeurs précises du résumé (nombres, chemins, identifiants) absentes de ce que le modèle a
// lu : inventées ou mal recopiées (essais Qwen4 du 17 déc. 2026 : « de 11 à 12 » au lieu de 10).

const VALUE_MAX = 20
const BOUND = '[\\p{L}\\p{N}_]'

/** Texte comparable : minuscules, chemins en « / », espaces unifiés. */
function comparable(text) {
  return String(text ?? '')
    .toLowerCase()
    .replace(/\\\\/g, '/')
    .replace(/\\/g, '/')
    .replace(/[\u00a0\u202f\u2007]/g, ' ')
}

// Nombres de position : numéro de ligne d'un fichier (« calcul.js:11 », « a.py:3:7 », « #L11 »),
// « ligne 11 », « lines 4-9 », gouttière de Read ou de Grep. Dans la conversation, ils ne
// prouvent pas une valeur du résumé (n° 49 en réel : « de 11 à 12 » passait grâce à
// « calcul.js:11 »). Dans le résumé, ce sont des positions, comparées à toute la conversation.
const POSITION_BEFORE = /(?:\.[a-z][a-z0-9]{0,5}:(?:\d+:)?|#L|\bL|\b(?:lines?|lignes?|l\.)\s*|\b(?:lines?|lignes?)\s*\d+\s*(?:-|–|à|to|and|et)\s*)$/i
const POSITIONS = [
  /(\.[a-z][a-z0-9]{0,5}):\d+(?::\d+)?/gi,
  /(#L|\bL)\d+/g,
  /\b(lines?|lignes?|l\.)(\s*)\d+(?:\s*(?:-|–|à|to|and|et)\s*\d+)?/gi,
  // Gouttière de Read : en début de ligne, ou juste après « [Tool result]: » (première ligne).
  /(^|\]: )( *)\d+(\t|→)/gm,
]

/** Source où les nombres de position sont masqués (ils ne comptent pas comme valeurs vues). */
function maskPositions(text) {
  let out = String(text ?? '')
  for (const re of POSITIONS) out = out.replace(re, (m) => m.replace(/\d/g, '#'))
  return out
}

/** Valeurs précises d'un résumé : nombres (2 chiffres ou plus, ou décimaux), chemins, fichiers, identifiants. */
function summaryValues(summary) {
  const text = String(summary ?? '')
  const out = new Map()
  const add = (kind, raw) => {
    const value = raw.replace(/[.,:;!?)\]]+$/, '')
    if (!value || out.has(value)) return
    out.set(value, kind)
  }
  for (const m of text.matchAll(/(?<![\p{L}\p{N}_.,])\d+(?:[.,]\d+)?(?![\p{L}\p{N}_])/gu)) {
    if (/^\d$/.test(m[0])) continue
    // Position (« ligne 11 », « calcul.js:11 ») : vérifiée contre toute la conversation.
    // Une seule occurrence comme valeur suffit pour que le nombre soit contrôlé comme tel.
    const before = text.slice(Math.max(0, m.index - 24), m.index)
    const kind = POSITION_BEFORE.test(before) ? 'position' : 'number'
    if (kind === 'number' && out.get(m[0]) === 'position') out.set(m[0], 'number')
    else add(kind, m[0])
  }
  for (const m of text.matchAll(/[\p{L}\p{N}_~.:\/\\-]+/gu)) {
    const w = m[0].replace(/^[.:~-]+/, '')
    if (!/\p{L}/u.test(w)) continue
    if (/[\/\\]/.test(w) && w.length > 2) add('path', w)
    else if (/^[\p{L}\p{N}_-]+\.[a-z][a-z0-9]{0,5}$/iu.test(w.replace(/[.,:;!?]+$/, ''))) add('file', w)
    else if (/_/.test(w) || /\p{Ll}\p{Lu}/u.test(w) || (/\p{L}/u.test(w) && /\p{N}/u.test(w))) add('id', w)
  }
  return out
}

/** Valeurs du résumé introuvables dans `source` (ce que le modèle a lu), au plus 20. */
function unverifiedValues(summary, source) {
  const src = comparable(source)
  // « 1 200 » et « 1200 », « 6,83 » et « 6.83 » sont la même valeur.
  const joined = src.replace(/(\d)[ ](?=\d{3}(?!\d))/g, '$1')
  // Une valeur ne se prouve pas par un numéro de ligne : nombres de position masqués.
  const masked = maskPositions(src)
  const maskedJoined = maskPositions(joined)
  const found = (needle, hay) => new RegExp(`(?<!${BOUND})${needle.replace(/[.*+?^\${}()|[\]\\]/g, '\\$&')}(?!${BOUND})`, 'u').test(hay)
  const missing = []
  for (const [value, kind] of summaryValues(summary)) {
    const v = comparable(value)
    if (kind === 'number' || kind === 'position') {
      const forms = [v, v.replace(',', '.'), v.replace('.', ',')]
      const hays = kind === 'number' ? [masked, maskedJoined] : [src, joined]
      if (forms.some((f) => hays.some((h) => found(f, h)))) continue
    } else if (kind === 'path') {
      const bare = v.replace(/^\.\//, '')
      if (src.includes(bare)) continue
    } else if (src.includes(v)) continue
    missing.push(value)
    if (missing.length >= VALUE_MAX) break
  }
  return missing
}

/** Liste lisible de valeurs (« 11 », « 12 »…), au plus 8. */
function valueList(values) {
  const shown = values.slice(0, 8).map((v) => `« ${v} »`).join(', ')
  return values.length > 8 ? `${shown}… (${values.length} en tout)` : shown
}

/**
 * Avis pour l'utilisateur (français) sur le contrôle d'un résumé, ou null s'il n'a rien
 * trouvé. `check` : { flagged, retried, kept: 'first'|'retry', left } (voir compact).
 */
function checkNotice(check) {
  if (!check || !check.flagged?.length) return null
  const head = `Résumé contrôlé : il citait des valeurs absentes de la conversation (${valueList(check.flagged)}).`
  if (check.kept === 'retry' && !check.left.length) return `${head} Le modèle l’a réécrit une fois, sans elles.`
  if (check.kept === 'retry') return `${head} Réécrit une fois ; il en reste ${valueList(check.left)}, signalées dans le résumé (section « Unverified »).`
  const why = check.retried ? ' La réécriture n’a pas fait mieux : la première version est gardée.' : ''
  return `${head}${why} Elles sont signalées dans le résumé (section « Unverified »).`
}

/** Section ajoutée au résumé pour les valeurs qu'il donne sans qu'elles figurent dans la conversation. */
function unverifiedNote(values) {
  return `## Unverified\n- These values were not found in the summarized conversation and may be wrong: ${values.map((v) => `\`${v}\``).join(', ')}. Check them in the files before relying on them.`
}

/** Requête de résumé (transcription, résumé précédent, gabarit, consignes de l'utilisateur). */
function summaryRequest({ transcript, previousSummary, instructions }) {
  const parts = [`Here is the conversation so far:\n\n<conversation>\n${transcript || '(no new messages)'}\n</conversation>`]
  if (previousSummary) {
    parts.push(`Here is the summary of the conversation before the <conversation> above:\n\n<previous-summary>\n${previousSummary}\n</previous-summary>`)
    parts.push(SUMMARY_UPDATE)
  } else {
    parts.push('Create a summary of the conversation in the <conversation> tags above, so that another coding agent can continue the work.')
  }
  parts.push(SUMMARY_TEMPLATE)
  const extra = String(instructions || '').trim()
  if (extra) parts.push(`Additional instructions from the user for this summary:\n${extra}`)
  return parts.join('\n\n')
}

/**
 * Résume un historique pour libérer le contexte. Un résumé précédent en tête de
 * l'historique (enveloppe de compactWrapper) est mis à jour, pas refait.
 * @param {{ provider, history: Array, instructions?: string, signal?: AbortSignal, contextLength?: number, options?: object, onProgress?: Function, onCheck?: Function }} opts
 *   onProgress({ step: 'summary'|'retry', attempt, since, chars, reasoning }) : avancement (au
 *   plus deux fois par seconde ; n° 53) ; onCheck({ flagged, retried, kept, left }) : contrôle
 *   des valeurs, appelé une fois le résumé arrêté (trace, notice)
 *   history = messages OpenAI SANS le prompt système (la queue gardée mot pour mot en est déjà retirée)
 *   options = paramètres d'inférence de l'utilisateur (utils/inference.js), {} par défaut :
 *   aucune température « de compaction » n'est imposée
 * @returns {Promise<string>} résumé (Markdown, sans balises)
 */
const PROGRESS_EVERY_MS = 500

/** Caractères de raisonnement (<think>…) d'une sortie en cours. */
function thinkChars(out) {
  let n = 0
  for (const m of String(out).matchAll(/<think(?:ing)?>([\s\S]*?)(?:<\/think(?:ing)?>|$)/gi)) n += m[1].length
  return n
}

async function compact({ provider, history, instructions = '', signal, contextLength = DEFAULT_CONTEXT, options = {}, onProgress = null, onCheck = null }) {
  if (!provider || typeof provider.streamChat !== 'function') throw new Error('Compaction impossible : aucun modèle disponible.')
  const ctx = validContext(contextLength)
  const { previousSummary, messages } = splitPreviousSummary(history)
  if (!messages.some((m) => m && m.role !== 'system') && previousSummary && !String(instructions || '').trim()) return previousSummary
  // Réserve : la réponse (et un éventuel raisonnement) plus le gabarit lui-même.
  const reserve = Math.min(8192, Math.max(1024, Math.floor(ctx * 0.25)))
  const fixed = estimateTokens(SUMMARY_SYSTEM) + estimateTokens(summaryRequest({ transcript: '', previousSummary, instructions })) + 200
  const budgetTokens = Math.max(1000, ctx - reserve - fixed)
  const transcript = buildTranscript(messages, budgetTokens * CHARS_PER_TOKEN)
  if (!transcript.trim() && !previousSummary) throw new Error('Rien à compacter : la conversation est vide.')
  const request = summaryRequest({ transcript, previousSummary, instructions })
  const base = [{ role: 'system', content: SUMMARY_SYSTEM }, { role: 'user', content: request }]
  const progress = (step, attempt, since, out) => {
    if (typeof onProgress !== 'function') return
    try { onProgress({ step, attempt, since, chars: out.length, reasoning: thinkChars(out) }) } catch { /* suivi facultatif */ }
  }
  const ask = async (messages, step = 'summary') => {
    let lastError = null
    // Deux essais à l'identique : les petits modèles renvoient parfois un contenu vide.
    for (let attempt = 0; attempt < 2; attempt++) {
      let out = ''
      const since = Date.now()
      let last = 0
      progress(step, attempt, since, out)
      try {
        await provider.streamChat({
          messages,
          tools: [],
          options: { ...(options || {}), purpose: 'code' },
          signal,
          onToken: (t) => {
            if (typeof t !== 'string') return
            out += t
            const now = Date.now()
            if (now - last >= PROGRESS_EVERY_MS) {
              last = now
              progress(step, attempt, since, out)
            }
          },
        })
      } catch (err) {
        if (signal?.aborted) throw err
        lastError = err
        continue
      }
      const summary = extractSummary(out)
      if (summary) return { summary }
    }
    return { error: lastError }
  }
  const first = await ask(base)
  if (!first.summary) throw new Error('La compaction a échoué' + (first.error ? ' : ' + first.error.message : ' : le modèle a renvoyé un résumé vide.'))
  // Contrôle : valeurs absentes de ce que le modèle a lu. Une reprise en les nommant ; ce qui
  // reste est signalé dans le résumé. La compaction n'échoue jamais pour cela.
  const source = [transcript, previousSummary, instructions].filter(Boolean).join('\n\n')
  let summary = first.summary
  let missing = unverifiedValues(summary, source)
  const check = { flagged: missing.slice(), retried: false, kept: 'first', left: missing }
  if (missing.length) {
    check.retried = true
    const again = await ask([
      ...base,
      { role: 'assistant', content: summary },
      { role: 'user', content: `These values in your summary do not appear in the conversation: ${missing.map((v) => `\`${v}\``).join(', ')}. Write the whole summary again with the same structure, keeping only what the conversation states: leave a value out, or write that it is unknown, rather than guess it.` },
    ], 'retry')
    if (again.summary) {
      const left = unverifiedValues(again.summary, source)
      if (left.length <= missing.length) {
        summary = again.summary
        missing = left
        check.kept = 'retry'
      }
    }
  }
  check.left = missing
  if (typeof onCheck === 'function') {
    try { onCheck(check) } catch { /* trace facultative */ }
  }
  return missing.length ? `${summary}\n\n${unverifiedNote(missing)}` : summary
}

module.exports = {
  estimateTokens,
  compactWrapper,
  compact,
  buildTranscript,
  extractSummary,
  stripThink,
  extractThink,
  splitPreviousSummary,
  usableContext,
  compactionThreshold,
  pruneLimits,
  tailBudget,
  planPrune,
  applyPrune,
  selectTail,
  summaryRequest,
  summaryValues,
  unverifiedValues,
  maskPositions,
  checkNotice,
  PRUNED_TOOL_RESULT,
  PROTECTED_TOOLS,
  COMPACT_PROMPT,
  SUMMARY_SYSTEM,
  CHARS_PER_TOKEN,
  USAGE_FLOOR,
}
