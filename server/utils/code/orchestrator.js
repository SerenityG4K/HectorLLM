'use strict'

// Orchestrateur d'Hector Code : un agent extérieur (Claude Code, un script…) pilote des
// sessions par MCP (endpoints/codeOrchestrator.js) — créer une session, envoyer un message,
// attendre la fin du tour, lire la transcription, répondre aux demandes de permission.
//
// Ce module ne parle pas MCP : il attend les tours (runtime) et met en forme ce qui s'est
// passé, en texte compact destiné à un modèle superviseur. Les messages envoyés par
// l'orchestrateur sont de genre 'orchestrator' (bulle distincte dans l'interface).

const runtime = require('./runtime')

const sessions = () => require('../../models/codeSession')

// Attente par défaut d'un tour (s) et plafond : au-delà, on rend la main avec l'état
// « en cours » (l'orchestrateur rappelle wait_for_turn). 50 s : certains clients MCP
// (Claude Code) abandonnent un appel vers 60 s alors que le tour continue ici.
const DEFAULT_WAIT_S = 50
const MAX_WAIT_S = 1800
// Attente réelle d'un appel, quelle que soit la valeur demandée (n° 70) : Claude Code coupe
// tout appel d'outil MCP à 60 s (« The operation timed out », réglage MCP_TOOL_TIMEOUT), et un
// orchestrateur qui demandait 110 à 1500 s n'obtenait jamais de rapport. MAX_WAIT_S reste
// accepté (pas d'erreur de validation) ; l'appel rend la main à 55 s avec l'état du tour.
const CALL_WAIT_S = 55
// Coupe des textes dans les comptes rendus : bref (aperçu) / complet (lecture attentive).
const LIMITS = {
  brief: { text: 1500, input: 300, output: 600 },
  full: { text: 12000, input: 4000, output: 6000 },
}

const plural = (n, one, many) => `${n} ${n > 1 ? many : one}`

function cut(text, max) {
  const s = String(text ?? '')
  if (s.length <= max) return s
  const head = Math.max(0, Math.floor(max * 0.7))
  const tail = Math.max(0, max - head - 40)
  return `${s.slice(0, head)}\n[… ${s.length - head - tail} characters cut …]\n${s.slice(s.length - tail)}`
}

function oneLine(text, max) {
  const s = String(text ?? '').replace(/\s+/g, ' ').trim()
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

/**
 * Commande sur plusieurs lignes (heredoc, script) : première ligne, puis les suivantes
 * indentées et marquées « │ », coupées à `max` caractères au total. null si une seule ligne.
 */
function commandLines(input, max, pad = '') {
  const cmd = input && typeof input === 'object' && typeof input.command === 'string' ? input.command.replace(/\r\n?/g, '\n').trim() : ''
  if (!cmd.includes('\n')) return null
  const lines = cut(cmd, max).split('\n')
  return { first: lines[0], rest: lines.slice(1).map((l) => `${pad}    │ ${l}`) }
}

/** Entrée d'un appel d'outil en une ligne lisible (commande, chemin, motif…). */
function inputSummary(name, input, max) {
  if (input == null) return ''
  if (typeof input === 'string') return oneLine(input, max)
  if (typeof input !== 'object') return oneLine(String(input), max)
  const pick = (...keys) => keys.map((k) => input[k]).find((v) => typeof v === 'string' && v.trim())
  // Glob / Grep : le motif compte autant que le dossier (« **/verif.py in C:/Users/… »).
  const searched = (name === 'Glob' || name === 'Grep') && pick('pattern') && pick('path') ? `${input.pattern} in ${input.path}` : null
  const main = searched || pick('command', 'file_path', 'path', 'pattern', 'url', 'query', 'description', 'prompt', 'skill', 'task_id', 'plan')
  if (main) {
    const extra = []
    if (name === 'Edit' || name === 'MultiEdit') {
      const edits = Array.isArray(input.edits) ? input.edits.length : 1
      extra.push(plural(edits, 'edit', 'edits'))
    }
    if (name === 'Write' && typeof input.content === 'string') extra.push(`${input.content.split('\n').length} lines`)
    if (name === 'Read' && (input.offset || input.limit)) extra.push(`lines ${input.offset || 1}+${input.limit || ''}`)
    return oneLine(main, max) + (extra.length ? ` (${extra.join(', ')})` : '')
  }
  if (Array.isArray(input.todos)) {
    return input.todos.map((t) => `[${t.status === 'completed' ? 'x' : t.status === 'in_progress' ? '~' : ' '}] ${oneLine(t.content || t.subject || '', 60)}`).join(' · ').slice(0, max)
  }
  let json = ''
  try { json = JSON.stringify(input) } catch { json = String(input) }
  return oneLine(json, max)
}

/**
 * Statut affiché d'un bloc d'outil. Une commande qui s'est exécutée mais a échoué n'est pas
 * un succès : « exit 1 », « timed out » (le code de sortie vient du résultat de Bash/PowerShell) ;
 * une page ouverte en erreur HTTP non plus : « HTTP 404 ».
 */
function toolStatus(b) {
  const status = b.status || 'unknown'
  // Refusé sans demander : un appel précédent du même lot avait été refusé avec un commentaire.
  if (status === 'denied' && b.afterReject) return `denied without asking (${b.afterReject} rejected earlier in the batch)`
  if (status !== 'success') return status
  const d = b.display && typeof b.display === 'object' ? b.display : null
  if (d?.timedOut) return 'timed out'
  // Page ouverte mais en erreur HTTP (n° 29) : « HTTP 404 », comme « exit 1 » pour une commande.
  if (b.name === 'BrowserNavigate' && Number.isInteger(d?.status) && d.status >= 400) return `HTTP ${d.status}`
  let code = Number.isInteger(d?.exitCode) ? d.exitCode : null
  if (code === null && !d && ['Bash', 'PowerShell'].includes(b.name) && typeof b.output === 'string') {
    // Bloc sans résultat structuré : la ligne « Exit code: N » que l'outil ajoute à sa sortie.
    const found = [...b.output.matchAll(/^Exit code: (\d+)$/gm)].pop()
    if (found) code = Number(found[1])
  }
  return code ? `exit ${code}` : status
}

/**
 * Autorisation donnée sans l'utilisateur (n° 41) : par le classifieur du mode Auto (avec sa
 * raison), ou par le changement de mode qui a levé la demande affichée.
 */
function approvalNote(b) {
  // Décision prise sur la demande (n° 46) : par l'utilisateur dans l'appli, ou par l'orchestrateur.
  const d = b.permission && typeof b.permission === 'object' && (b.permission.by === 'user' || b.permission.by === 'orchestrator') ? b.permission : null
  if (d) {
    const who = d.by === 'orchestrator' ? 'the orchestrator' : 'the user'
    if (d.decision !== 'allow') return `denied by ${who}${d.feedback ? ` (feedback: ${oneLine(d.feedback, 200)})` : ''}`
    const extra = []
    if (d.rule) extra.push(`rule ${d.rule} kept for the ${d.scope === 'project' ? 'project' : 'session'}`)
    if (d.mode) extra.push(`session switched to ${d.mode === 'acceptEdits' ? 'Auto (acceptEdits)' : d.mode} mode`)
    return `approved by ${who}${extra.length ? ` (${extra.join('; ')})` : ''}`
  }
  const a = b.autoApproved
  if (!a || b.status === 'denied') return ''
  if (typeof a === 'object' && a.by === 'classifier') {
    const reason = typeof a.reason === 'string' && a.reason.trim() ? `: ${oneLine(a.reason, 200)}` : ''
    // Verdict vérifié par le second modèle (code.autoModeVerifierModel).
    const v = a.verifier && typeof a.verifier === 'object' ? a.verifier : null
    const checked = v ? ` (confirmed by the verifier model${typeof v.reason === 'string' && v.reason.trim() ? `: ${oneLine(v.reason, 200)}` : ''})` : ''
    return `auto-approved by the Auto mode classifier${reason}${checked}`
  }
  const mode = typeof a === 'string' ? a : typeof a === 'object' && typeof a.mode === 'string' ? a.mode : ''
  return mode ? `approved automatically when the session switched to ${mode === 'acceptEdits' ? 'Auto (acceptEdits)' : mode} mode` : 'approved automatically'
}

/** Lignes d'un bloc d'outil (et de ses enfants, indentés). */
function toolLines(b, limits, depth = 0) {
  const pad = '  '.repeat(depth)
  const status = toolStatus(b)
  const approval = approvalNote(b)
  const multi = commandLines(b.input, limits.input, pad)
  const summary = multi ? `${multi.first} ⏎` : b.input !== undefined ? inputSummary(b.name, b.input, limits.input) : ''
  // Refus : « — denied by the user (…) » plutôt que « — denied, denied by… ».
  let shown = status === 'denied' && approval.startsWith('denied ') ? approval : `${status}${approval ? `, ${approval}` : ''}`
  // Commande destructrice d'un tour d'orchestrateur : refusée d'office depuis le n° 66 (les
  // blocs plus anciens attendaient l'utilisateur, seul à pouvoir l'autoriser : n° 61).
  if (b.flagged && typeof b.flagged === 'object') {
    const what = b.status === 'denied' && !b.permission ? 'refused at once: only the user can run it' : 'only the user can approve it'
    shown += ` [flagged ${b.flagged.kind || 'destructive'}${b.flagged.reason ? `: ${oneLine(b.flagged.reason, 120)}` : ''}; ${what}]`
  }
  const head = `${pad}[tool] ${b.name || '?'}${summary ? `: ${summary}` : ''} — ${shown}`
  const out = [head, ...(multi ? multi.rest : [])]
  // Détail complet : la consigne envoyée à un sous-agent, ou le message d'un SendMessage
  // (échanges entre agents, n° 50) ; le rapport suit dans la sortie.
  const sent = limits === LIMITS.full && b.input && typeof b.input === 'object'
    ? (['Agent', 'Task'].includes(b.name) ? ['prompt', b.input.prompt] : b.name === 'SendMessage' ? ['message', b.input.message] : null)
    : null
  if (sent && typeof sent[1] === 'string' && sent[1].trim()) {
    out.push(`${pad}    ${sent[0]}:`)
    for (const line of cut(sent[1].trim(), limits.output).split('\n')) out.push(`${pad}    │ ${line}`)
    out.push(`${pad}    ${b.name === 'SendMessage' ? 'reply' : 'report'}:`)
  }
  const body = b.error ? `error: ${b.error}` : typeof b.output === 'string' ? b.output : ''
  const showBody = body.trim() && (limits === LIMITS.full || status !== 'success' || ['Bash', 'PowerShell', 'Agent', 'TaskOutput'].includes(b.name))
  if (showBody) {
    for (const line of cut(body.trim(), limits.output).split('\n')) out.push(`${pad}    ${line}`)
  }
  const children = Array.isArray(b.children) ? b.children : []
  for (const c of children) if (c?.type === 'tool') out.push(...toolLines(c, limits, depth + 1))
  return out
}

const KIND_LABEL = {
  prompt: 'user',
  command: 'user command',
  orchestrator: 'orchestrator',
  notification: 'background notification',
  scheduled: 'scheduled task',
  memory: 'memory note',
  bash: 'user shell command',
}

// Rappels joints par le moteur au message de l'utilisateur (invisibles dans l'interface).
const REMINDER_RE = /<system-reminder>[\s\S]*?<\/system-reminder>/g
// Raisonnement écrit dans le texte (« <think>… »), parfois sans balise ouvrante.
const THINK_RE = /<think(?:ing)?>([\s\S]*?)(?:<\/think(?:ing)?>|$)/gi

/** Texte de l'assistant : raisonnement résumé (bref) ou gardé (complet). */
function assistantText(raw, limits) {
  const full = limits === LIMITS.full
  let thinking = ''
  const visible = String(raw || '').replace(THINK_RE, (_, inner) => {
    thinking += `${String(inner).trim()}\n`
    return ''
  }).trim()
  const out = []
  const t = thinking.trim()
  if (t) out.push(full ? `[thinking] ${cut(t, 4000)}` : `[thinking] ${oneLine(t, 220)}`)
  if (visible) out.push(`[assistant] ${cut(visible, limits.text)}`)
  return out
}

/** Un message de la session en texte. */
function messageLines(m, limits) {
  if (m.role === 'user') {
    const who = KIND_LABEL[m.kind] || m.kind || 'user'
    const author = m.kind === 'orchestrator' && m.author ? ` (${m.author})` : ''
    const text = String(m.display || m.content || '').replace(REMINDER_RE, '').trim()
    const att = Array.isArray(m.attachments) && m.attachments.length ? ` [+${plural(m.attachments.length, 'image', 'images')}]` : ''
    return [`[${who}${author}] ${cut(String(text || '').trim(), limits.text)}${att}`]
  }
  if (m.role === 'system') {
    // Résumé de compaction : aperçu en bref, texte entier (avec ses lignes) en complet.
    if (m.kind === 'compact') return [limits === LIMITS.full ? `[context compacted]\n${cut(String(m.content || '').trim(), 40000)}` : `[context compacted] ${oneLine(m.content, 200)}`]
    if (m.kind === 'notice') return [`[notice] ${oneLine(m.content, 400)}`]
    // Tâche en arrière-plan terminée pendant un tour (n° 47), comme celle qui ouvre un tour.
    if (m.kind === 'notification') return [`[background notification] ${oneLine(String(m.content || '').replace(/^Tâche en arrière-plan : /, ''), 400)}`]
    return [`[system/${m.kind}] ${oneLine(m.content, 300)}`]
  }
  const out = []
  const blocks = Array.isArray(m.blocks) ? m.blocks : []
  for (const b of blocks) {
    if (!b) continue
    if (b.type === 'text') {
      out.push(...assistantText(b.text, limits))
    } else if (b.type === 'tool') {
      if (!b.parentId) out.push(...toolLines(b, limits))
    } else if (b.type === 'reasoning' || b.type === 'thinking') {
      const t = String(b.text || '').trim()
      if (t && limits === LIMITS.full) out.push(`[reasoning] ${cut(t, 2000)}`)
    }
  }
  if (!blocks.length && m.content) out.push(...assistantText(m.content, limits))
  if (m.error) out.push(`[turn error] ${oneLine(m.error, 600)}`)
  return out
}

/** Demande en attente (permission, question, plan) en texte, avec la façon d'y répondre. */
function pendingLines(pending) {
  if (!pending) return []
  const id = pending.requestId
  if (pending.kind === 'permission') {
    // Commande sur plusieurs lignes : montrée entière (c'est elle qu'il faut juger).
    const multi = pending.tool === 'doom_loop' ? null : commandLines(pending.input, 6000)
    const what = pending.tool === 'doom_loop' ? `repeated call ${pending.input?.tool || ''}`
      : `${pending.tool}: ${multi ? multi.first : inputSummary(pending.tool, pending.input, 400)}`
    const lines = [`WAITING FOR PERMISSION (request_id ${id}) — ${what}`, ...(multi ? multi.rest : [])]
    if (pending.reason) lines.push(`  reason: ${oneLine(pending.reason, 300)}`)
    const sugg = Array.isArray(pending.suggestions) ? pending.suggestions : []
    for (const s of sugg) {
      if (s?.rule) lines.push(`  option: allow and remember rule "${s.rule}" (scope ${s.scope || 'session'}) — ${s.label}`)
      else if (s?.mode) lines.push(`  option: allow and switch the session to mode "${s.mode}" — ${s.label} (respond with decision "allow", mode "${s.mode}")`)
    }
    lines.push('  → answer with respond(session_id, request_id, decision: "allow" | "deny", optional rule/scope or mode, optional feedback)')
    return lines
  }
  if (pending.kind === 'question') {
    const qs = Array.isArray(pending.questions) ? pending.questions : []
    const lines = [`WAITING FOR ANSWERS (request_id ${id}) — the model asks:`]
    for (const q of qs) {
      lines.push(`  • ${q.question}`)
      for (const o of Array.isArray(q.options) ? q.options : []) lines.push(`      - ${o.label}${o.description ? `: ${oneLine(o.description, 160)}` : ''}`)
    }
    lines.push('  → answer with respond(session_id, request_id, answers: { "<question text>": "<answer>" })')
    return lines
  }
  if (pending.kind === 'plan') {
    return [
      `WAITING FOR PLAN APPROVAL (request_id ${id}):`,
      ...cut(String(pending.plan || ''), 6000).split('\n').map((l) => `  ${l}`),
      '  → answer with respond(session_id, request_id, approved: true|false, optional feedback — given to the model even when approving, optional mode to use after approval: by default the mode the session had before plan mode)',
    ]
  }
  return [`WAITING (${pending.kind}, request_id ${id})`]
}

/**
 * Attend la fin du tour en cours de la session, ou une demande à laquelle répondre, ou le
 * délai. Résout { state: 'idle'|'done'|'waiting'|'timeout', status?, error?, notices }.
 */
function waitForTurn(sessionId, { timeoutS = DEFAULT_WAIT_S, signal = null, capS = CALL_WAIT_S } = {}) {
  const timeoutMs = Math.min(Math.max(Number(timeoutS) || DEFAULT_WAIT_S, 1), MAX_WAIT_S, capS) * 1000
  const notices = []
  return new Promise((resolve) => {
    const run = runtime.getRun(sessionId)
    if (!run) return resolve({ state: 'idle', notices })
    if (runtime.pendingRequest(sessionId)) return resolve({ state: 'waiting', notices })
    let done = false
    let off = null
    let timer = null
    let onAbort = null
    const finish = (value) => {
      if (done) return
      done = true
      off?.()
      clearTimeout(timer)
      if (signal && onAbort) signal.removeEventListener('abort', onAbort)
      resolve({ ...value, notices })
    }
    off = runtime.onEvent((sid, ev) => {
      if (sid !== sessionId || !ev) return
      if (ev.type === 'notice' && ev.text) notices.push(`[${ev.level || 'info'}] ${oneLine(ev.text, 400)}`)
      if (/_request$/.test(ev.type)) setImmediate(() => finish({ state: 'waiting' }))
    })
    run.done.then((r) => finish({ state: 'done', status: r?.status || 'completed', ...(r?.error ? { error: String(r.error) } : {}) }))
    timer = setTimeout(() => finish({ state: 'timeout' }), timeoutMs)
    timer.unref?.()
    if (signal) {
      onAbort = () => finish({ state: 'timeout' })
      if (signal.aborted) onAbort()
      else signal.addEventListener('abort', onAbort, { once: true })
    }
  })
}

/** Messages de la session à partir de `fromMessageId` (inclus) ; tout si absent. */
function messagesFrom(sessionId, fromMessageId) {
  const all = sessions().listMessages(sessionId)
  if (!fromMessageId) return all
  const i = all.findIndex((m) => m.id === fromMessageId)
  return i < 0 ? all : all.slice(i)
}

/** Compte des appels d'outils (récursif) d'une liste de messages. */
function countTools(messages) {
  let n = 0
  const walk = (blocks) => {
    for (const b of blocks || []) {
      if (b?.type !== 'tool') continue
      n++
      walk(b.children)
    }
  }
  for (const m of messages) if (m.role === 'assistant') walk(m.blocks)
  return n
}

// Dernières lignes rapportées par session (mode « nouveau seulement ») : { from, lines }.
const lastReports = new Map()

/** Lignes de `lines` absentes du rapport précédent (comptées avec leurs répétitions). */
function newLines(previous, lines) {
  const seen = new Map()
  for (const l of previous) seen.set(l, (seen.get(l) || 0) + 1)
  const out = []
  for (const l of lines) {
    const n = seen.get(l) || 0
    if (n > 0) seen.set(l, n - 1)
    else out.push(l)
  }
  return out
}

/**
 * Ce que fait le modèle quand rien n'apparaît encore dans la transcription : il écrit un appel
 * d'outil (rien n'apparaît avant la fin de l'appel), il réfléchit (n° 28 : le rapport ne montre
 * que le début de la réflexion, puis restait muet), ou il lit le contexte (rien reçu encore).
 */
function activityLine(sessionId) {
  const run = runtime.getRun(sessionId)
  const secsSince = (t) => Math.max(0, Math.round((Date.now() - t) / 1000))
  // Résumé en cours (/compact ou compaction automatique, n° 53).
  const c = run?.compacting
  if (c) {
    const what = c.step === 'retry' ? 'rewriting the summary without the values it could not find in the conversation' : 'summarizing the conversation (compaction)'
    return c.chars
      ? `[in progress] ${what}: ${secsSince(c.since)} s, ${c.chars} characters received${c.reasoning ? ` (${c.reasoning} of reasoning)` : ''}`
      : `[in progress] ${what}: waiting for the model's first output (${secsSince(c.since)} s: it is reading the conversation)`
  }
  const a = run?.activity
  if (a) return `[in progress] the model is writing a ${a.name || 'tool'} call (${a.chars} characters so far, ${secsSince(a.since)} s) — it runs once fully written`
  const th = run?.thinking
  if (th) return `[in progress] the model is thinking (${secsSince(th.since)} s, ${th.chars} characters of reasoning so far)`
  const call = run?.modelCall
  if (call) return `[in progress] waiting for the model's first output (${secsSince(call.since)} s: it is reading the context)`
  return null
}

/**
 * Compte rendu d'un tour pour l'orchestrateur : état, messages depuis `fromMessageId`,
 * demande en attente, contexte. `newOnly` : seules les lignes de messages absentes du
 * rapport précédent de ce même tour sont données.
 */
function turnReport(sessionId, { fromMessageId = null, wait = null, detail = 'brief', contextLength = null, newOnly = false } = {}) {
  const limits = LIMITS[detail] || LIMITS.brief
  const session = sessions().getSession(sessionId)
  const msgs = messagesFrom(sessionId, fromMessageId)
  const pending = runtime.pendingRequest(sessionId)
  const busy = runtime.isBusy(sessionId)
  const lines = []
  let state
  if (pending) state = `waiting for ${pending.kind === 'permission' ? 'a permission decision' : pending.kind === 'question' ? 'answers' : 'plan approval'}`
  else if (busy) state = 'still running (call wait_for_turn to keep waiting)'
  else if (wait?.state === 'done') state = `finished: ${wait.status || 'completed'}${wait.error ? ` — ${oneLine(wait.error, 400)}` : ''}`
  else state = 'idle'
  lines.push(`Session ${sessionId} — ${state}`)
  const tools = countTools(msgs)
  const usage = runtime.lastUsage(sessionId)
  const used = usage?.promptTokens ?? session?.tokenCount ?? null
  // Dernière mesure faite avec un autre modèle (changement de modèle, n° 49) : la taille de
  // contexte est celle du modèle actuel, pas la sienne.
  const sameModel = !usage?.model || !session?.model || usage.model === session.model
  const ctx = (sameModel ? usage?.contextLength : null) ?? contextLength ?? usage?.contextLength
  const meta = [`${plural(tools, 'tool call', 'tool calls')}`]
  if (used != null) meta.push(`context ${used}${ctx ? ` / ${ctx}` : ''} tokens`)
  if (session) meta.push(`mode ${session.mode}`, `model ${session.model || '?'}`)
  lines.push(meta.join(' · '))
  if (wait?.notices?.length) {
    lines.push('', 'Notices shown to the user:')
    lines.push(...wait.notices.slice(-10).map((n) => `  ${n}`))
  }
  lines.push('')
  const body = []
  for (const m of msgs) body.push(...messageLines(m, limits))
  const previous = lastReports.get(sessionId)
  lastReports.set(sessionId, { from: fromMessageId, detail, lines: body })
  if (newOnly && previous && previous.from === fromMessageId && previous.detail === detail) {
    const fresh = newLines(previous.lines, body)
    lines.push(`[${body.length - fresh.length} lines already reported omitted]`)
    lines.push(...(fresh.length ? fresh : ['(nothing new since the last report)']))
  } else {
    lines.push(...body)
  }
  const activity = !pending && busy ? activityLine(sessionId) : null
  if (activity) lines.push('', activity)
  if (pending) {
    lines.push('')
    lines.push(...pendingLines(pending))
  }
  return lines.join('\n')
}

/** Transcription des `last` derniers messages (0 = tous). */
function transcript(sessionId, { last = 6, detail = 'brief' } = {}) {
  const limits = LIMITS[detail] || LIMITS.brief
  const all = sessions().listMessages(sessionId)
  const n = Number.isInteger(last) && last > 0 ? last : all.length
  const msgs = all.slice(-n)
  const lines = []
  if (all.length > msgs.length) lines.push(`[${all.length - msgs.length} earlier messages not shown]`)
  for (const m of msgs) lines.push(...messageLines(m, limits))
  const pending = runtime.pendingRequest(sessionId)
  if (pending) lines.push('', ...pendingLines(pending))
  return lines.join('\n') || '(no messages yet)'
}

module.exports = {
  DEFAULT_WAIT_S,
  MAX_WAIT_S,
  CALL_WAIT_S,
  waitForTurn,
  turnReport,
  transcript,
  pendingLines,
  inputSummary,
  _internal: { messageLines, cut, oneLine, countTools, newLines, commandLines, lastReports, toolStatus, approvalNote },
}
