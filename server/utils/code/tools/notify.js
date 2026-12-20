'use strict'

// Outils de restitution à l'utilisateur, façon Claude Code : PushNotification (notification de
// bureau), SendUserFile (carte de fichiers dans la transcription, avec « Ouvrir » et « Afficher
// dans l'explorateur ») et ReportFindings (constats typés d'une revue de code, rendus en liste
// par l'interface). Aucun n'agit sur le projet : ils ne font que présenter.
//
// PushNotification passe par ctx.emit({ type: 'push', title, message }) (événement hors
// transcription, voir engine.js emitExtra) ; les deux autres ne vivent que par leur `display`.

const fs = require('node:fs')
const path = require('node:path')
const { normalizeInputPath, toPosix, isWin } = require('../paths')

const hasOwn = (o, k) => Object.prototype.hasOwnProperty.call(o, k)
const loose = (s) => String(s ?? '').toLowerCase().replace(/[^a-z0-9]/g, '')
const isPlainObject = (v) => !!v && typeof v === 'object' && !Array.isArray(v)

/** Coupe un texte à `max` caractères (points de suspension compris). */
function cut(text, max) {
  const s = String(text ?? '')
  return s.length > max ? `${s.slice(0, max - 1).trimEnd()}…` : s
}

/** Renomme les clés approximatives (casse et séparateurs ignorés, puis alias) ; une clé canonique présente l'emporte. */
function renameKeys(args, canonical, aliases = {}) {
  const byLoose = new Map()
  for (const c of canonical) byLoose.set(loose(c), c)
  for (const [alias, target] of Object.entries(aliases)) if (!byLoose.has(loose(alias))) byLoose.set(loose(alias), target)
  const out = {}
  for (const [k, v] of Object.entries(args || {})) if (canonical.includes(k)) out[k] = v
  for (const [k, v] of Object.entries(args || {})) {
    if (canonical.includes(k)) continue
    const target = byLoose.get(loose(k))
    if (!target) out[k] = v
    else if (!hasOwn(out, target)) out[target] = v
  }
  return out
}

// --- PushNotification --------------------------------------------------------------------------

const PUSH_MESSAGE_MAX = 200
const PUSH_TITLE_MAX = 80
const PUSH_DEFAULT_TITLE = 'Hector Code'
// Même notification renvoyée dans ce délai : pas envoyée une seconde fois.
const PUSH_DEDUPE_MS = 120000
const lastPush = new Map() // sessionId → { key, at }

const PUSH_ALIASES = { text: 'message', body: 'message', content: 'message', msg: 'message', notification: 'message', summary: 'message', heading: 'title', subject: 'title', header: 'title' }

function normalizePush(args) {
  const out = renameKeys(args, ['message', 'title'], PUSH_ALIASES)
  // Une notification tient sur une ligne : espaces et sauts de ligne fusionnés, longueur bornée.
  if (typeof out.message === 'string') out.message = cut(out.message.replace(/\s+/g, ' ').trim(), PUSH_MESSAGE_MAX)
  if (typeof out.title === 'string') {
    out.title = cut(out.title.replace(/\s+/g, ' ').trim(), PUSH_TITLE_MAX)
    if (!out.title) delete out.title
  } else if (out.title === null) delete out.title
  return out
}

const PushNotification = {
  name: 'PushNotification',
  label: 'Notification',
  kind: 'meta',
  readOnly: true,
  mainOnly: true,
  deferred: true,
  searchHint: 'desktop notification: alert the user that a long task finished or needs them',
  enabled: (env) => env?.code?.pushNotifications !== false && !env?.isSubagent,
  description: `Send a desktop notification to the user, visible even when the Hector Code window is not in front.

When to use it:
- The user asked to be notified ("ping me when the build is done", « préviens-moi quand c'est fini »): send it when that moment comes.
- At the end of a long task you ran on your own — a turn started by a <task-notification> or by a scheduled task — when the user is probably away: one notification with the outcome.
- During such an autonomous turn, when you are blocked and need the user's decision to continue.

When NOT to use it:
- For progress updates or for each step: at most one notification per finished task.
- When the user is chatting with you right now: your reply is enough.

Notes:
- message: one short, self-contained sentence (200 characters at most) in the user's language, saying what finished and the outcome ("Build fixed: the 42 tests pass").
- title: optional, short (default "${PUSH_DEFAULT_TITLE}").`,
  inputSchema: {
    type: 'object',
    properties: {
      message: { type: 'string', minLength: 1, maxLength: PUSH_MESSAGE_MAX, description: 'The notification text: one short sentence, 200 characters at most.' },
      title: { type: 'string', maxLength: PUSH_TITLE_MAX, description: `Optional title (default "${PUSH_DEFAULT_TITLE}").` },
    },
    required: ['message'],
    additionalProperties: false,
  },
  aliases: PUSH_ALIASES,
  normalize: normalizePush,
  async execute(input, ctx) {
    const title = input.title || PUSH_DEFAULT_TITLE
    const message = input.message
    if (typeof ctx.emit !== 'function') {
      return {
        output: 'The desktop notification could not be delivered in this session. Tell the user in your reply instead.',
        display: { title, message, delivered: false },
      }
    }
    const key = `${title}\n${message}`
    const sessionKey = ctx.sessionId || ''
    const previous = lastPush.get(sessionKey)
    const now = Date.now()
    if (previous && previous.key === key && now - previous.at < PUSH_DEDUPE_MS) {
      return {
        output: 'This exact notification was already sent less than 2 minutes ago: it was not sent again. Do not repeat notifications; continue your work, or end your turn with your final report.',
        display: { title, message, delivered: false },
      }
    }
    ctx.emit({ type: 'push', title, message })
    // Mémoire bornée : les entrées trop anciennes pour servir au dédoublonnage partent.
    if (lastPush.size > 200) for (const [k, v] of lastPush) if (now - v.at >= PUSH_DEDUPE_MS) lastPush.delete(k)
    lastPush.set(sessionKey, { key, at: now })
    return {
      output: `Desktop notification sent to the user: "${message}". Do not send another one for the same event; if your work is done, end your turn with your final report.`,
      display: { title, message, delivered: true },
    }
  },
}

// --- SendUserFile ----------------------------------------------------------------------------

const MAX_FILES = 20
const FILE_ALIASES = {
  file: 'files', path: 'files', paths: 'files', file_path: 'files', file_paths: 'files', filepath: 'files', filename: 'files', filenames: 'files',
  attachment: 'files', attachments: 'files', documents: 'files', items: 'files', targets: 'files',
  message: 'caption', text: 'caption', description: 'caption', note: 'caption', comment: 'caption', title: 'caption', label: 'caption', summary: 'caption',
}

/** Une entrée de `files` → chemin brut (texte) ou null. */
function fileEntry(item) {
  if (typeof item === 'string') return item.trim() || null
  if (typeof item === 'number') return String(item)
  if (isPlainObject(item)) {
    const p = [item.path, item.file_path, item.filePath, item.file, item.filename, item.name].find((v) => typeof v === 'string' && v.trim())
    return p ? p.trim() : null
  }
  return null
}

function normalizeSendFiles(args) {
  const out = renameKeys(args, ['files', 'caption'], FILE_ALIASES)
  let files = out.files
  if (typeof files === 'string') {
    const t = files.trim()
    let parsed
    if (/^\[/.test(t)) {
      try { parsed = JSON.parse(t) } catch { /* chemin entre crochets ? gardé tel quel */ }
    }
    // Un seul chemin : jamais découpé sur les virgules (« rapport, version 2.pdf » est un nom valide).
    files = Array.isArray(parsed) ? parsed : t.includes('\n') ? t.split(/\r?\n/) : [t]
  } else if (isPlainObject(files)) files = [files]
  if (Array.isArray(files)) out.files = [...new Set(files.map(fileEntry).filter(Boolean))]
  if (typeof out.caption === 'string') {
    out.caption = out.caption.trim()
    if (!out.caption) delete out.caption
  } else if (out.caption === null) delete out.caption
  return out
}

/** Taille lisible pour le modèle (anglais). */
function formatSize(bytes) {
  if (!Number.isFinite(bytes)) return '?'
  if (bytes < 1024) return `${bytes} B`
  const units = ['KB', 'MB', 'GB', 'TB']
  let v = bytes / 1024
  let i = 0
  while (v >= 1024 && i < units.length - 1) { v /= 1024; i++ }
  return `${v >= 10 ? Math.round(v) : Math.round(v * 10) / 10} ${units[i]}`
}

const SendUserFile = {
  name: 'SendUserFile',
  label: 'Fichiers',
  kind: 'meta',
  readOnly: true,
  deferred: true,
  searchHint: 'send show present files or folders to the user (open, reveal in explorer)',
  description: `Present files or folders to the user: they appear as a card in the transcript, with buttons to open each one or show it in the file explorer. Their contents are not read and not sent to you.

Use this for any file the user would want to see — a generated diagram, a report, a screenshot, a built artifact — and you want it surfaced, not just mentioned. Send deliverables as they are produced, not batched at the end of the task: a complete draft or a meaningfully updated version of the thing the user asked for is worth sending mid-task, so they can follow progress and redirect early. Do NOT send routine working files — scratch files, debug output, partial fragments, or every incremental save of something you're still actively editing; each call renders a file card in the conversation, and a stream of cards for one file is noise. Re-send a file only when it has meaningfully changed since the last send.

When to use it:
- You created or exported something the user will want to open: a report, an image, a PDF, a build artifact, an archive, an output folder.
- The user asks where a file is, or asks you to show or send them a file.

When NOT to use it:
- For the source files of a code change: the user sees your edits in the transcript; cite them as file_path:line_number.
- To read a file yourself: use Read.

Notes:
- files: 1 to ${MAX_FILES} paths, absolute or relative to the current working directory. Every path must exist; folders are allowed.
- caption: optional short sentence shown with the files, in the user's language. Add a caption when a one-liner of context helps ("the failing case is row 42", "before vs after"). Skip it if the file speaks for itself.
- Files must already exist on the local filesystem — the tool presents files, it doesn't fetch URLs or render content. When unsure of a path, verify it first; absolute paths avoid ambiguity about the working directory.
- Afterwards, do not paste the files' contents in your reply: say in one line what each one is.`,
  inputSchema: {
    type: 'object',
    properties: {
      files: { type: 'array', minItems: 1, maxItems: MAX_FILES, items: { type: 'string', minLength: 1 }, description: `Paths of the files or folders to present (1 to ${MAX_FILES}), absolute or relative to the working directory.` },
      caption: { type: 'string', description: 'Optional short caption shown with the files.' },
    },
    required: ['files'],
    additionalProperties: false,
  },
  aliases: FILE_ALIASES,
  normalize: normalizeSendFiles,
  async execute(input, ctx) {
    const cwd = ctx.cwd || ctx.root || process.cwd()
    const files = []
    const missing = []
    const seen = new Set()
    for (const raw of input.files) {
      let abs
      try {
        abs = normalizeInputPath(raw, { cwd, bashTmp: true })
      } catch (err) {
        missing.push(`"${raw}" (${err.message})`)
        continue
      }
      const key = isWin ? abs.toLowerCase() : abs
      if (seen.has(key)) continue
      seen.add(key)
      let st
      try {
        st = fs.statSync(abs)
      } catch {
        missing.push(`${toPosix(abs)}${toPosix(abs) !== toPosix(raw) ? ` (from "${raw}")` : ''}`)
        continue
      }
      const isDir = st.isDirectory()
      files.push({ path: abs, name: path.basename(abs) || abs, size: isDir ? 0 : st.size, isDir, exists: true })
    }
    if (missing.length) {
      throw new Error(`${missing.length === 1 ? 'This path does' : 'These paths do'} not exist: ${missing.join(', ')} (relative paths are resolved from ${toPosix(cwd)}). Nothing was sent: check the paths with the shell (ls or Get-ChildItem), then call SendUserFile again with existing files only.`)
    }
    const caption = input.caption || ''
    const lines = files.map((f) => `- ${toPosix(f.path)} (${f.isDir ? 'folder' : formatSize(f.size)})`)
    const what = files.length === 1 ? (files[0].isDir ? 'a folder' : 'a file') : `${files.length} ${files.every((f) => f.isDir) ? 'folders' : files.some((f) => f.isDir) ? 'files and folders' : 'files'}`
    return {
      output: `Presented ${what} to the user (a card in the transcript lets them open ${files.length === 1 ? 'it' : 'each one'} or show it in the file explorer):\n${lines.join('\n')}\nDo not paste the contents in your reply; say in one line what ${files.length === 1 ? 'it is' : 'each one is'}.`,
      display: { files, caption },
    }
  },
}

// --- ReportFindings ----------------------------------------------------------------------------

const MAX_FINDINGS = 32
const SHORT_SUMMARY_MAX = 60
const SEVERITIES = ['important', 'pre_existing', 'nit']
const VERDICTS = ['CONFIRMED', 'PLAUSIBLE']
const FINDING_KEYS = ['file', 'line', 'summary', 'failure_scenario', 'severity', 'category', 'short_summary', 'verdict']
const FINDING_ALIASES = {
  path: 'file', file_path: 'file', filepath: 'file', filename: 'file', location: 'file', where: 'file',
  line_number: 'line', lineno: 'line', start_line: 'line', lines: 'line', line_start: 'line', row: 'line',
  description: 'summary', message: 'summary', issue: 'summary', problem: 'summary', title: 'summary', text: 'summary', finding: 'summary', details: 'summary', explanation: 'summary',
  scenario: 'failure_scenario', impact: 'failure_scenario', consequence: 'failure_scenario', exploit: 'failure_scenario', exploit_scenario: 'failure_scenario',
  reproduction: 'failure_scenario', repro: 'failure_scenario', trigger: 'failure_scenario', failure: 'failure_scenario', how_it_fails: 'failure_scenario', attack_scenario: 'failure_scenario',
  priority: 'severity', level: 'severity', criticality: 'severity', importance: 'severity',
  type: 'category', kind: 'category', vulnerability: 'category', vuln_type: 'category', tag: 'category',
  short: 'short_summary', headline: 'short_summary', brief: 'short_summary', one_liner: 'short_summary',
  status: 'verdict', confidence: 'verdict', confirmed: 'verdict',
}
// Correctifs proposés dans un champ à part (ancien format des revues) : ajoutés au résumé.
const FIX_KEYS = ['recommendation', 'fix', 'suggestion', 'suggested_fix', 'remediation', 'solution']

const SEVERITY_SYNONYMS = {
  important: 'important', high: 'important', critical: 'important', major: 'important', bug: 'important', error: 'important', blocker: 'important',
  medium: 'important', severe: 'important', security: 'important', must_fix: 'important', mustfix: 'important', p0: 'important', p1: 'important', p2: 'important',
  pre_existing: 'pre_existing', preexisting: 'pre_existing', existing: 'pre_existing', legacy: 'pre_existing', old: 'pre_existing', previous: 'pre_existing', unrelated: 'pre_existing',
  nit: 'nit', nits: 'nit', nitpick: 'nit', low: 'nit', minor: 'nit', style: 'nit', trivial: 'nit', cosmetic: 'nit', suggestion: 'nit', info: 'nit', informational: 'nit', optional: 'nit', p3: 'nit',
}
const VERDICT_SYNONYMS = {
  confirmed: 'CONFIRMED', verified: 'CONFIRMED', true: 'CONFIRMED', yes: 'CONFIRMED', certain: 'CONFIRMED', definite: 'CONFIRMED', proven: 'CONFIRMED', high: 'CONFIRMED',
  plausible: 'PLAUSIBLE', likely: 'PLAUSIBLE', possible: 'PLAUSIBLE', probable: 'PLAUSIBLE', unconfirmed: 'PLAUSIBLE', suspected: 'PLAUSIBLE', potential: 'PLAUSIBLE', medium: 'PLAUSIBLE', low: 'PLAUSIBLE', maybe: 'PLAUSIBLE',
}

function severityOf(value) {
  if (SEVERITIES.includes(value)) return value
  const key = String(value ?? '').trim().toLowerCase().replace(/[\s-]+/g, '_')
  return SEVERITY_SYNONYMS[key] || SEVERITY_SYNONYMS[key.replace(/_/g, '')] || value
}

function verdictOf(value) {
  if (VERDICTS.includes(value)) return value
  if (value === true) return 'CONFIRMED'
  if (value === false) return 'PLAUSIBLE'
  // Confiance chiffrée (0.9 ou 90) : confirmé à partir de 80 %.
  if (typeof value === 'number' && Number.isFinite(value)) return (value > 1 ? value / 100 : value) >= 0.8 ? 'CONFIRMED' : 'PLAUSIBLE'
  const key = String(value ?? '').trim().toLowerCase().replace(/[^a-z]/g, '')
  return VERDICT_SYNONYMS[key] || value
}

/** « SQL Injection », « nullPointer », « logic_error » → « sql-injection », « null-pointer », « logic-error ». */
function kebab(value) {
  return String(value ?? '').replace(/([a-z0-9])([A-Z])/g, '$1-$2').toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '')
}

/** Premier entier d'une ligne approximative : 42, « 42 », « L42 », « 42-50 », « 42:7 » ; 0 si aucune (fichier entier). */
function lineOf(value) {
  if (typeof value === 'number' && Number.isFinite(value)) return Math.max(0, Math.trunc(value))
  if (Array.isArray(value)) return lineOf(value[0])
  if (isPlainObject(value)) return lineOf(value.start ?? value.line ?? value.from)
  const m = /\d+/.exec(String(value ?? ''))
  return m ? Number(m[0]) : 0
}

// « src/a.js:42 », « `src/a.js:42:7` », « C:\x\a.js:42 » : chemin et ligne.
const FILE_LINE_RE = /^((?:[A-Za-z]:[\\/])?[^:]+?):(\d+)(?::\d+)?(?:-\d+)?$/

function normalizeFinding(item) {
  if (typeof item === 'string') {
    // « src/a.js:42 — description » : une ligne de revue en texte.
    const m = /^\s*`?((?:[A-Za-z]:[\\/])?[^\s:`]+):(\d+)(?::\d+)?`?\s*[-–—:]?\s*([\s\S]*)$/.exec(item)
    return m ? { file: m[1], line: Number(m[2]), summary: m[3].trim(), failure_scenario: '' } : { summary: item.trim(), failure_scenario: '' }
  }
  if (!isPlainObject(item)) return item
  const raw = renameKeys(item, FINDING_KEYS, FINDING_ALIASES)
  const out = {}
  for (const k of FINDING_KEYS) if (raw[k] !== undefined && raw[k] !== null) out[k] = raw[k]
  if (typeof out.file === 'string') {
    out.file = out.file.trim().replace(/^[`'"]+|[`'"]+$/g, '').trim()
    const m = FILE_LINE_RE.exec(out.file)
    if (m) {
      out.file = m[1]
      if (out.line === undefined || out.line === '') out.line = Number(m[2])
    }
  }
  if (out.line !== undefined) out.line = lineOf(out.line)
  else out.line = 0
  for (const k of ['summary', 'failure_scenario', 'short_summary']) if (typeof out[k] === 'string') out[k] = out[k].trim()
  const fix = FIX_KEYS.map((k) => Object.keys(raw).find((rk) => loose(rk) === loose(k))).filter(Boolean).map((k) => raw[k]).find((v) => typeof v === 'string' && v.trim())
  if (fix && typeof out.summary === 'string' && !out.summary.includes(fix.trim())) out.summary = `${out.summary}${/[.!?]$/.test(out.summary) ? '' : '.'} Fix: ${fix.trim()}`
  if ((out.summary === undefined || out.summary === '') && typeof out.short_summary === 'string' && out.short_summary) out.summary = out.short_summary
  if (out.failure_scenario === undefined) out.failure_scenario = ''
  if (out.severity !== undefined) out.severity = severityOf(out.severity)
  if (out.verdict !== undefined) out.verdict = verdictOf(out.verdict)
  if (out.category !== undefined) {
    out.category = kebab(out.category)
    if (!out.category) delete out.category
  }
  if (typeof out.short_summary === 'string') {
    out.short_summary = cut(out.short_summary.replace(/\s+/g, ' '), SHORT_SUMMARY_MAX)
    if (!out.short_summary) delete out.short_summary
  }
  return out
}

function normalizeFindings(args) {
  const out = renameKeys(args, ['findings', 'level'], { issues: 'findings', results: 'findings', problems: 'findings', items: 'findings', bugs: 'findings', vulnerabilities: 'findings', comments: 'findings', report: 'findings', finding: 'findings', depth: 'level', effort: 'level', review_level: 'level' })
  let list = out.findings
  if (list === undefined) {
    // Un seul constat envoyé à plat ({ file, line, summary… } sans tableau) : emballé.
    // « level » reste alors le niveau de la revue (clé de premier niveau), pas une gravité.
    const flat = renameKeys(Object.fromEntries(Object.entries(args || {}).filter(([k]) => loose(k) !== 'level')), FINDING_KEYS, FINDING_ALIASES)
    if (typeof flat.file === 'string' || typeof flat.summary === 'string') {
      list = [Object.fromEntries(FINDING_KEYS.filter((k) => flat[k] !== undefined).map((k) => [k, flat[k]]))]
    }
  }
  if (typeof list === 'string') {
    const t = list.trim()
    if (/^\[/.test(t)) {
      try { list = JSON.parse(t) } catch { /* laissé au registre */ }
    } else if (!t || /^(none|no findings?|nothing|n\/a|\[\])$/i.test(t)) list = []
  }
  if (isPlainObject(list)) list = [list]
  if (list === null) list = []
  if (Array.isArray(list)) out.findings = list.map(normalizeFinding)
  if (typeof out.level === 'string') {
    out.level = out.level.trim().toLowerCase()
    if (!out.level) delete out.level
  } else if (out.level === null) delete out.level
  return out
}

const severityRank = (f) => {
  const i = SEVERITIES.indexOf(f.severity || 'important')
  return i === -1 ? 0 : i
}

const ReportFindings = {
  name: 'ReportFindings',
  label: 'Constats',
  kind: 'meta',
  readOnly: true,
  deferred: true,
  searchHint: 'report code review findings (bugs, vulnerabilities) as a structured list',
  description: `Report the findings of a code review or security review as a structured list, which Hector Code renders for the user. Call it once, at the end of the review, with every verified finding ordered from most to least severe — or with an empty list if you found nothing. Then give the user a short summary in their language.

Only report issues you verified in the code: point to the exact file and line, and explain concretely how it fails.

Fields of each finding:
- file: path of the file (relative to the project root, or absolute).
- line: the line number where the problem is (1-based).
- summary: what is wrong and how to fix it, in 1-3 sentences.
- failure_scenario: the concrete input or sequence of events that triggers the problem, and its consequence.
- severity: "important" (a bug or risk introduced by the change), "pre_existing" (a real problem in the code it touches that was already there), "nit" (minor: style, naming, small maintainability point).
- category: a short kebab-case label, e.g. "logic-error", "null-dereference", "sql-injection", "missing-test".
- short_summary: a headline of at most ${SHORT_SUMMARY_MAX} characters.
- verdict: "CONFIRMED" if you traced the failure in the code, "PLAUSIBLE" if it is likely but not proven.`,
  inputSchema: {
    type: 'object',
    properties: {
      findings: {
        type: 'array',
        minItems: 0,
        maxItems: MAX_FINDINGS,
        description: `The verified findings, most severe first (0 to ${MAX_FINDINGS}; an empty list if there are none).`,
        items: {
          type: 'object',
          properties: {
            file: { type: 'string', minLength: 1, description: 'Path of the file.' },
            line: { type: 'integer', minimum: 0, description: 'Line number of the problem (1-based; 0 if it concerns the whole file).' },
            summary: { type: 'string', minLength: 1, description: 'What is wrong and how to fix it.' },
            failure_scenario: { type: 'string', description: 'The concrete input or sequence that triggers the problem, and its consequence.' },
            severity: { type: 'string', enum: SEVERITIES, description: 'important: introduced by the change; pre_existing: already there; nit: minor.' },
            category: { type: 'string', description: 'Short kebab-case category, e.g. "logic-error".' },
            short_summary: { type: 'string', maxLength: SHORT_SUMMARY_MAX, description: `Headline of at most ${SHORT_SUMMARY_MAX} characters.` },
            verdict: { type: 'string', enum: VERDICTS, description: 'CONFIRMED if traced in the code, PLAUSIBLE otherwise.' },
          },
          required: ['file', 'line', 'summary', 'failure_scenario'],
          additionalProperties: false,
        },
      },
      level: { type: 'string', description: 'Optional: the review depth or effort level that was requested (e.g. "high").' },
    },
    required: ['findings'],
    additionalProperties: false,
  },
  // Alias des clés de premier niveau et des constats (le registre les applique à tous les niveaux).
  aliases: { ...FINDING_ALIASES, issues: 'findings', results: 'findings', problems: 'findings', bugs: 'findings', vulnerabilities: 'findings' },
  normalize: normalizeFindings,
  async execute(input) {
    // Doublons retirés, puis tri stable du plus grave au moins grave (ordre du modèle conservé à gravité égale).
    const seen = new Set()
    const findings = input.findings
      .map((f) => {
        const out = { file: f.file, line: f.line, summary: f.summary, failure_scenario: f.failure_scenario || '' }
        for (const k of ['severity', 'category', 'short_summary', 'verdict']) if (f[k] !== undefined) out[k] = f[k]
        return out
      })
      .filter((f) => {
        const key = `${f.file}\n${f.line}\n${f.summary}`
        if (seen.has(key)) return false
        seen.add(key)
        return true
      })
      .map((f, i) => ({ f, i }))
      .sort((a, b) => severityRank(a.f) - severityRank(b.f) || a.i - b.i)
      .map(({ f }) => f)
    const display = { findings, ...(input.level ? { level: input.level } : {}) }
    if (!findings.length) {
      return {
        output: 'No findings reported: the user sees that the review found no issue. Now give the user a short summary in their language: what you reviewed and checked, and that you found no issue.',
        display,
      }
    }
    const count = (s) => findings.filter((f) => (f.severity || 'important') === s).length
    const parts = [[count('important'), 'important'], [count('pre_existing'), 'pre-existing'], [count('nit'), count('nit') > 1 ? 'nits' : 'nit']].filter(([n]) => n).map(([n, label]) => `${n} ${label}`)
    return {
      output: `Findings reported: ${findings.length} (${parts.join(', ')}). The user sees them as a list. Now give the user a short summary in their language: your overall verdict and the most important findings, without repeating every detail.`,
      display,
    }
  },
}

const tools = [PushNotification, SendUserFile, ReportFindings]

module.exports = { tools, PushNotification, SendUserFile, ReportFindings, normalizeFinding, formatSize }
