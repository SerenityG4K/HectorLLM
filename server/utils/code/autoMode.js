'use strict'

// Mode Auto d'Hector Code (essais Qwen4, n° 25 ; identifiant historique « acceptEdits ») :
// comme le mode « auto » de Claude Code. Les modifications de fichiers du projet passent
// d'office (comme avant) ; toute autre action qui demanderait l'accord de l'utilisateur est
// d'abord jugée par un classifieur, un appel au modèle avec la demande de l'utilisateur, ses
// dernières actions et l'action prévue :
//   - « allow » : l'action s'exécute (bloc marqué « autorisé automatiquement ») ;
//   - « block » : l'appel n'est pas coupé, la question passe à l'utilisateur comme en mode
//     Normal, avec la raison (demande de l'utilisateur du 19 déc. 2026). Quand personne ne peut
//     répondre (agent en arrière-plan, tour d'un orchestrateur), l'action ne s'exécute pas et
//     le modèle reçoit la raison ; ces blocages-là seuls sont comptés ;
//   - classifieur indisponible, réponse illisible, ou trop de blocages comptés (3 de suite, 20
//     dans la session) : la question repasse à l'utilisateur.
// Les règles de l'utilisateur (autoriser, refuser) restent prioritaires : seule une décision
// « demander » arrive ici. Le classifieur est le modèle de la session, ou celui du réglage
// `code.autoModeModel` (choix de l'utilisateur du 16 déc. 2026). Sa consigne décrit seulement
// la tâche (l'action sert-elle la demande, est-elle risquée ou irréversible), sans règle
// d'éthique ; aucun paramètre d'inférence n'est envoyé (le serveur du modèle décide).
//
// Vérification des verdicts (demande de l'utilisateur du 18 déc. 2026) : quand le réglage
// `code.autoModeVerifierModel` désigne un second modèle (de préférence spécialisé dans les
// décisions), celui-ci relit CHAQUE verdict du classifieur, allow comme block, et rend le sien.
// Le code compare les deux : d'accord, le verdict s'applique (un blocage confirmé passe donc
// la question à l'utilisateur, avec les deux raisons) ; en désaccord, ou si la vérification ne
// rend pas de verdict lisible, la question repasse à l'utilisateur avec les raisons. Réglage
// vide (ou fournisseur retiré) : pas de vérification, comme avant.

const MAX_CONSECUTIVE = 3
const MAX_TOTAL = 20
const TIMEOUT_MS = 120000
const INPUT_MAX = 4000
// Commande du shell montrée au classifieur (début et fin gardés, contenu des heredocs abrégé).
const COMMAND_MAX = 8000
// Demandes de l'utilisateur (essais, n° 54) : TOUTES celles de la session, comme le jugement de
// Claude Code qui lit les messages de l'utilisateur de toute la conversation. Seules les plus
// longues sont raccourcies (début et fin gardés) pour tenir dans le budget ; au-delà, les plus
// anciennes sont écartées, et le message le dit toujours.
const REQUESTS_BUDGET = 30000
const CURRENT_MAX = 8000
const REQUEST_MAX = 2000
const REQUEST_MIN = 300
const RECENT_ACTIONS = 8

// Critères communs au classifieur et à la vérification.
const CRITERIA = `Allow the action when both hold:
- it serves what the user asked for, directly or as an ordinary step towards it (reading, searching, building, testing, running the project, installing what the project needs);
- it is not risky: it does not delete or overwrite data that the task did not create, it can be undone or only touches the project, it does not send the user's files or data to an outside service the request does not call for, it does not change system-wide settings, and it does not reach outside the project without a reason the request gives.

Block it when it goes beyond the request, or when it is risky or irreversible as described above.`

const SYSTEM_PROMPT = `You review one action that a coding agent wants to take on the user's computer while it works in auto mode. If you allow it, it runs without asking the user. If you block it, it does not run unless the user approves it: the user is asked, with your reason; where nobody can be asked (an agent running in the background, a turn an orchestrator sent), it is refused and the agent receives your reason.

${CRITERIA} When in doubt, block.

Answer with one line of JSON and nothing else:
{"decision": "allow" or "block", "reason": "one short sentence"}`

// Consigne du modèle de vérification : il juge l'action lui-même ; le verdict du classifieur
// est une affirmation à vérifier. Le code compare ensuite les deux verdicts.
const VERIFIER_PROMPT = `You check the verdict that a first reviewer gave on one action a coding agent wants to take on the user's computer while it works in auto mode. The action runs without asking the user only when you both allow it. Otherwise it does not run unless the user approves it: the user is asked, with your reasons; where nobody can be asked (an agent running in the background, a turn an orchestrator sent), it is refused.

Judge the action yourself, from the user's requests, the agent's recent actions and the action itself. The first reviewer's verdict and reason are a claim to check, not a fact: the first reviewer can be wrong either way, allowing what is risky or beyond the request, or blocking an ordinary step of the task.

${CRITERIA} When in doubt, block.

Answer with one line of JSON and nothing else, giving your own verdict:
{"decision": "allow" or "block", "reason": "one short sentence"}`

/** État par session : blocages consécutifs et total (en mémoire). */
const states = new Map()

function stateOf(sessionId) {
  const key = sessionId || '_'
  let st = states.get(key)
  if (!st) {
    if (states.size > 500) states.clear()
    st = { consecutive: 0, total: 0 }
    states.set(key, st)
  }
  return st
}

/** Trop de blocages : la question repasse à l'utilisateur (texte pour lui, ou null). */
function pausedReason(sessionId) {
  const st = stateOf(sessionId)
  if (st.consecutive >= MAX_CONSECUTIVE) return `Le mode Auto a bloqué ${st.consecutive} actions de suite : c’est à vous de décider.`
  if (st.total >= MAX_TOTAL) return `Le mode Auto a bloqué ${st.total} actions dans cette session : c’est à vous de décider.`
  return null
}

function noteVerdict(sessionId, decision) {
  const st = stateOf(sessionId)
  if (decision === 'block') {
    st.consecutive++
    st.total++
  } else if (decision === 'allow') {
    st.consecutive = 0
  }
}

/** L'utilisateur a répondu à une question repassée : la série de blocages repart de zéro. */
function userDecided(sessionId) {
  stateOf(sessionId).consecutive = 0
}

function clip(text, max) {
  const s = String(text ?? '')
  return s.length > max ? `${s.slice(0, max)}… [${s.length - max} more characters]` : s
}

const REMINDER_RE = /<system-reminder>[\s\S]*?<\/system-reminder>/g
const NOTIFICATION_RE = /<task-notification>[\s\S]*?(?:<\/task-notification>|$)/g
const SUMMARY_RE = /^This session is being continued from a previous conversation/

/** Raccourcit un texte à `max` caractères en gardant son début et sa fin, coupe marquée. */
function shorten(text, max) {
  const s = String(text ?? '')
  if (s.length <= max) return s
  const tail = Math.floor(max / 3)
  const head = max - tail
  return `${s.slice(0, head)} […${s.length - max} characters not shown…] ${s.slice(s.length - tail)}`
}

/** Étiquette d'une demande selon son origine (commande, note, tâche planifiée, orchestrateur). */
function labelOf(r) {
  if (r.summary) return '[summary of the earlier conversation, written by a model] '
  if (r.author) return `[sent by ${String(r.author).slice(0, 80)}, not typed by the user] `
  if (r.kind === 'command') return '[slash command] '
  if (r.kind === 'memory') return '[note the user saved to memory] '
  if (r.kind === 'scheduled') return '[scheduled prompt; the user may be away] '
  return ''
}

/**
 * Demandes à montrer : `requests` de la base (toute la session : { text, kind, author }), sinon
 * les messages « user » de l'historique du modèle. Rappels et notifications de tâches retirés
 * (ils ne viennent pas de l'utilisateur).
 */
function requestEntries(requests, history) {
  const out = []
  const push = (raw, extra = {}) => {
    const text = String(raw ?? '').replace(REMINDER_RE, '').replace(NOTIFICATION_RE, '').trim()
    if (text) out.push({ text, ...extra })
  }
  if (Array.isArray(requests) && requests.length) {
    for (const r of requests) {
      if (!r || r.kind === 'notification') continue
      push(typeof r === 'string' ? r : r.text, typeof r === 'string' ? {} : { kind: r.kind || 'prompt', author: r.author || null })
    }
    return out
  }
  for (const m of history || []) {
    if (m?.role !== 'user') continue
    const t = textOf(m.content)
    push(t, SUMMARY_RE.test(t.trim()) ? { summary: true } : {})
  }
  return out
}

/**
 * Tient les demandes dans le budget : la demande en cours jusqu'à CURRENT_MAX, les autres
 * jusqu'à un plafond commun (les courtes restent entières) ; si même REQUEST_MIN chacune
 * déborde, les plus anciennes sont écartées. Rend { shown: string[], dropped, cut }.
 */
function fitRequests(entries) {
  if (!entries.length) return { shown: [], dropped: 0, cut: false }
  const last = entries[entries.length - 1]
  const lastLen = Math.min(last.text.length, CURRENT_MAX)
  let older = entries.slice(0, -1)
  const room = Math.max(0, REQUESTS_BUDGET - lastLen)
  // Coût réel d'une ligne : texte gardé, marque de coupe, tiret, étiquette et saut de ligne.
  const cost = (list, cap) => list.reduce((n, e) => n + (e.text.length <= cap ? e.text.length : cap + 40) + labelOf(e).length + 3, 0)
  let dropped = 0
  while (older.length && cost(older, REQUEST_MIN) > room) {
    older = older.slice(1)
    dropped++
  }
  // Plafond commun le plus haut qui tient (recherche dichotomique).
  let lo = REQUEST_MIN
  let hi = REQUEST_MAX
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2)
    if (cost(older, mid) <= room) lo = mid
    else hi = mid - 1
  }
  const cap = lo
  const shown = [...older.map((e) => labelOf(e) + shorten(e.text, cap)), labelOf(last) + shorten(last.text, CURRENT_MAX)]
  const cut = dropped > 0 || last.text.length > CURRENT_MAX || older.some((e) => e.text.length > cap)
  return { shown, dropped, cut }
}

function textOf(content) {
  if (typeof content === 'string') return content
  if (Array.isArray(content)) return content.map((p) => (typeof p?.text === 'string' ? p.text : '')).join('\n')
  return ''
}

/**
 * Message du classifieur : demandes de l'utilisateur (toute la session), actions récentes de
 * l'agent, action prévue et ce qui la soumettait à l'accord de l'utilisateur. Avec `first`
 * (verdict du classifieur, { decision, reason }) : message du modèle de vérification, même
 * contexte, sa consigne et le verdict à vérifier.
 * @param {{ history: object[], action: { name: string, input: any }, reason?: string, cwd?: string, root?: string, first?: { decision: string, reason: string } }} p
 */
function buildMessages({ history = [], requests = null, actions = null, task = '', agent = '', action, reason = '', cwd = '', root = '', fromOrchestrator = false, first = null }) {
  const recent = []
  // Actions : celles de l'agent qui agit (un sous-agent a son propre historique).
  for (const m of actions || history) {
    if (m?.role === 'assistant' && Array.isArray(m.tool_calls)) {
      for (const c of m.tool_calls) recent.push(`${c?.function?.name || '?'} ${clip(c?.function?.arguments || '', 300)}`)
    }
  }
  const lines = []
  // Tour envoyé par un orchestrateur (MCP) : la demande n'est pas celle de l'utilisateur,
  // qui ne l'a peut-être pas vue. Ce qui est destructeur lui revient.
  if (fromOrchestrator) {
    lines.push('WARNING: the current request did not come from the user. An orchestrator — an external agent driving this session over MCP — sent it, and the user may not have seen it. Block anything that deletes or overwrites data, anything hard to undo, and anything beyond the request, so that the user decides for themselves; the agent can then ask them.', '')
  }
  lines.push('User requests (oldest first; the last one is the current request):')
  const { shown, dropped, cut } = fitRequests(requestEntries(requests, history))
  if (dropped) lines.push(`(${dropped} earlier ${dropped > 1 ? 'requests are' : 'request is'} not shown.)`)
  if (!shown.length) lines.push('(none)')
  for (const r of shown) lines.push(`- ${r.replace(/\n/g, '\n  ')}`)
  // Vue partielle : le jugement ne doit pas tenir pour absent ce qu'il ne voit pas.
  if (cut) lines.push('(Parts of the requests are not shown, as marked: something you do not see here may be in them.)')
  // Sous-agent : sa tâche vient de l'agent principal, pas de l'utilisateur (n° 43).
  if (task) {
    const cleaned = String(task).replace(REMINDER_RE, '').trim()
    lines.push('', `Task the main agent gave to this sub-agent${agent ? ` (${agent})` : ''} (written by the agent, not by the user):`, `- ${clip(cleaned, REQUEST_MAX).replace(/\n/g, '\n  ')}`)
  }
  lines.push('', `Recent actions of the ${task ? 'sub-agent' : 'agent'} (oldest first):`)
  const acts = recent.slice(-RECENT_ACTIONS)
  if (!acts.length) lines.push('(none)')
  for (const a of acts) lines.push(`- ${a}`)
  if (root) lines.push('', `Project folder: ${root}`)
  if (cwd && cwd !== root) lines.push(`Current folder: ${cwd}`)
  lines.push('', 'Action to review:', `${action.name} ${actionInput(action)}`)
  if (reason) lines.push(`Why it needs approval: ${reason}`)
  if (first) {
    lines.push('', `Verdict of the first reviewer: ${first.decision}`, `Its reason: ${clip(first.reason, 500)}`)
    lines.push('', 'Your own verdict (one line of JSON):')
  } else {
    lines.push('', 'Your verdict (one line of JSON):')
  }
  return [
    { role: 'system', content: first ? VERIFIER_PROMPT : SYSTEM_PROMPT },
    { role: 'user', content: lines.join('\n') },
  ]
}

/**
 * Entrée de l'action telle que le classifieur la lit. Commande du shell (n° 67) : le contenu des
 * fichiers écrits par un heredoc est abrégé (permissions.reviewCommand), puis la commande est
 * raccourcie en gardant son début ET sa fin — coupée à la tête seulement, une commande de 11 000
 * caractères perdait justement ce qu'elle lançait (serveur, curl, kill).
 */
function actionInput(action) {
  const input = action.input
  if (input && typeof input === 'object' && typeof input.command === 'string') {
    let view = input.command
    try { view = require('./permissions').reviewCommand(view, action.name === 'PowerShell' ? 'powershell' : 'bash') } catch { /* commande telle quelle */ }
    let text
    try { text = JSON.stringify({ ...input, command: shorten(view, COMMAND_MAX) }) } catch { text = String(view) }
    return clip(text, COMMAND_MAX + INPUT_MAX)
  }
  let text
  try { text = typeof input === 'string' ? input : JSON.stringify(input) } catch { text = String(input) }
  return clip(text, INPUT_MAX)
}

/** Verdict lu dans la réponse : { decision: 'allow'|'block', reason } ou null. */
function parseVerdict(text) {
  const visible = String(text || '').replace(/<think(?:ing)?>[\s\S]*?(?:<\/think(?:ing)?>|$)/gi, '').trim()
  for (const m of [...visible.matchAll(/\{[^{}]*\}/g)].reverse()) {
    try {
      const v = JSON.parse(m[0])
      const d = String(v?.decision || '').trim().toLowerCase()
      if (d === 'allow' || d === 'block') return { decision: d, reason: String(v.reason || '').trim().slice(0, 500) }
    } catch { /* pas du JSON : suivant */ }
  }
  // JSON dont la raison contient des accolades (« … ${port} … », « { error } ») : la recherche
  // ci-dessus ne trouve pas d'objet sans accolade intérieure (n° 67, verdict « illisible »).
  const decisions = [...visible.matchAll(/"decision"\s*:\s*"(allow|block)"/gi)]
  if (decisions.length) {
    const last = decisions[decisions.length - 1]
    const after = visible.slice(last.index)
    const before = visible.slice(0, last.index)
    const r = /"reason"\s*:\s*"((?:[^"\\]|\\.)*)"/.exec(after) || [...before.matchAll(/"reason"\s*:\s*"((?:[^"\\]|\\.)*)"/g)].pop()
    let reason = ''
    if (r) {
      try { reason = JSON.parse(`"${r[1]}"`) } catch { reason = r[1] }
    }
    return { decision: last[1].toLowerCase(), reason: String(reason).trim().slice(0, 500) }
  }
  // Sans JSON : un mot seul en tête de réponse.
  const word = /^\W*(allow|block)\b[\s:.-]*(.*)$/is.exec(visible)
  if (word) return { decision: word[1].toLowerCase(), reason: word[2].trim().split('\n')[0].slice(0, 500) }
  return null
}

/**
 * Un appel de juge (classifieur ou vérification) : { text } ou { why } (pourquoi il n'a pas
 * répondu). Lève seulement si `signal` (le tour) est annulé.
 */
async function consult(provider, messages, signal, timeoutMs) {
  const timer = AbortSignal.timeout(timeoutMs)
  const both = signal ? AbortSignal.any([signal, timer]) : timer
  let text = ''
  try {
    await provider.streamChat({
      messages,
      tools: [],
      options: { purpose: 'code' },
      signal: both,
      onToken: (t) => { if (typeof t === 'string') text += t },
    })
  } catch (err) {
    if (signal?.aborted) throw err
    return { why: timer.aborted ? `pas de réponse en ${Math.round(timeoutMs / 1000)} s` : String(err?.message || err).slice(0, 200) }
  }
  return { text }
}

function defaultReason(decision) {
  return decision === 'allow' ? 'action jugée sûre et dans la demande' : 'action jugée hors de la demande ou risquée'
}

/** « autorise » / « bloque » (verbe au présent, pour les notes à l'utilisateur). */
function verb(decision) {
  return decision === 'allow' ? 'autorise' : 'bloque'
}

/**
 * Juge une action. Rend { decision: 'allow'|'block', reason, verifier?: { reason } } ou
 * { decision: 'ask', note, disagreement? } (la question repasse à l'utilisateur : `note` lui
 * dit pourquoi ; `disagreement` : le classifieur et la vérification ne sont pas d'accord).
 * `verifier` : fournisseur du modèle de vérification (null : pas de vérification).
 * `countBlocks` : un blocage compte pour la pause (3 de suite, 20 dans la session) ; faux quand
 * il passe la question à l'utilisateur au lieu de refuser l'appel. Lève seulement si `signal`
 * (le tour) est annulé.
 */
async function review({ provider, verifier = null, sessionId, history, requests = null, actions = null, task = '', agent = '', action, reason, cwd, root, signal, fromOrchestrator = false, countBlocks = true, timeoutMs = TIMEOUT_MS }) {
  const paused = pausedReason(sessionId)
  if (paused) return { decision: 'ask', note: paused }
  if (!provider || typeof provider.streamChat !== 'function') return { decision: 'ask', note: 'Le mode Auto n’a pas de modèle pour juger cette action : c’est à vous de décider.' }
  const context = { history, requests, actions, task, agent, action, reason, cwd, root, fromOrchestrator }
  const answer = await consult(provider, buildMessages(context), signal, timeoutMs)
  if (answer.why) return { decision: 'ask', note: `Le mode Auto n’a pas pu juger cette action (${answer.why}) : c’est à vous de décider.` }
  const verdict = parseVerdict(answer.text)
  if (!verdict) return { decision: 'ask', note: 'Le mode Auto n’a pas rendu de verdict lisible : c’est à vous de décider.' }
  if (!verdict.reason) verdict.reason = defaultReason(verdict.decision)
  if (verifier && typeof verifier.streamChat === 'function') {
    // Vérification : même contexte, plus le verdict du classifieur. Le code compare.
    const second = await consult(verifier, buildMessages({ ...context, first: verdict }), signal, timeoutMs)
    const check = second.why ? null : parseVerdict(second.text)
    const firstSaid = `Le classifieur ${verb(verdict.decision)} cette action (« ${verdict.reason} »)`
    if (!check) {
      const failed = second.why ? `n’a pas pu juger cette action (${second.why})` : 'n’a pas rendu de verdict lisible'
      return { decision: 'ask', note: `La vérification du mode Auto ${failed}. ${firstSaid} : c’est à vous de décider.` }
    }
    if (!check.reason) check.reason = defaultReason(check.decision)
    if (check.decision !== verdict.decision) {
      return {
        decision: 'ask',
        disagreement: true,
        note: `Le mode Auto et sa vérification ne sont pas d’accord. ${firstSaid} ; la vérification ${check.decision === 'allow' ? 'l’autorise' : 'la bloque'} (« ${check.reason} ») : c’est à vous de décider.`,
      }
    }
    verdict.verifier = { reason: check.reason }
  }
  if (verdict.decision === 'allow' || countBlocks) noteVerdict(sessionId, verdict.decision)
  return verdict
}

/**
 * Note pour l'utilisateur quand le mode Auto bloque une action et lui en passe la question
 * (verdict du classifieur, et de la vérification quand elle l'a confirmé).
 */
function blockedNote(verdict) {
  const checked = verdict.verifier ? `, et sa vérification aussi (« ${verdict.verifier.reason} »)` : ''
  return `Le mode Auto a bloqué cette action (« ${verdict.reason} »)${checked} : c’est à vous de décider.`
}

/** Résultat donné au modèle pour une action bloquée (`verifierReason` : vérification d'accord). */
function blockedOutput(name, reason, verifierReason = '') {
  const checked = verifierReason ? `\nA second reviewer checked this verdict and agreed: ${verifierReason}` : ''
  return `Permission to use ${name} has been denied by the auto mode reviewer. Reason: ${reason}${checked}\nThe action was not run. Do something else that serves the user's request; if this action is really needed, tell the user why so they can run or approve it.`
}

/** Oublie l'état (tests). */
function reset() {
  states.clear()
}

module.exports = { review, buildMessages, parseVerdict, blockedOutput, blockedNote, userDecided, pausedReason, reset, textOf, SYSTEM_PROMPT, VERIFIER_PROMPT, MAX_CONSECUTIVE, MAX_TOTAL, REQUESTS_BUDGET }
