'use strict'

// Hooks de Hector Code, sémantique Claude Code. Des commandes shell configurées par
// l'utilisateur (settings.code.hooks — jamais par un dépôt) reçoivent l'événement en
// JSON sur stdin :
//   - code 2 → blocage (raison = stderr) ;
//   - code 0 → stdout ajouté au contexte pour UserPromptSubmit / SessionStart, ou
//     JSON de contrôle ({ decision: 'block', reason }, { continue: false },
//     hookSpecificOutput.{ additionalContext, permissionDecision }) ;
//   - autre code, délai dépassé, erreur de lancement → non bloquant (noté dans results).
// Exécution via bash (Git Bash sous Windows), sinon PowerShell sous Windows.

const fs = require('node:fs')
const path = require('node:path')
const { spawn } = require('node:child_process')

const isWin = process.platform === 'win32'
const TOOL_EVENTS = new Set(['PreToolUse', 'PostToolUse'])
const CONTEXT_EVENTS = new Set(['UserPromptSubmit', 'SessionStart'])
const DEFAULT_TIMEOUT_S = 60
const MAX_TIMEOUT_S = 600
const MAX_CAPTURE = 1024 * 1024
const MAX_CONTEXT = 20000
const KILL_GRACE_MS = 3000
// Préambule PowerShell : pas de barre de progression (CLIXML parasite), UTF-8 en entrée/sortie.
const PS_PREAMBLE = "$ProgressPreference='SilentlyContinue';try{[Console]::InputEncoding=[Text.Encoding]::UTF8}catch{};try{[Console]::OutputEncoding=[Text.Encoding]::UTF8}catch{};"

let fallbackShells = null

// Détection minimale si tools/shell.js n'est pas (encore) disponible.
function fallbackDetect() {
  if (fallbackShells) return fallbackShells
  const isFile = (p) => {
    try { return !!p && fs.statSync(p).isFile() } catch { return false }
  }
  let bash = null
  let powershell = null
  if (isWin) {
    const roots = [
      process.env.ProgramFiles, process.env['ProgramFiles(x86)'], process.env.ProgramW6432,
      process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, 'Programs'), 'C:\\Program Files',
    ].filter(Boolean)
    // Jamais C:\Windows\System32\bash.exe (WSL) : uniquement Git Bash.
    bash = roots.map((r) => path.join(r, 'Git', 'bin', 'bash.exe')).find(isFile) || null
    const ps = path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe')
    powershell = isFile(ps) ? ps : 'powershell.exe'
  } else {
    bash = ['/bin/bash', '/usr/bin/bash', '/usr/local/bin/bash', '/bin/sh'].find(isFile) || null
  }
  fallbackShells = { bash, powershell }
  return fallbackShells
}

function detect() {
  try {
    const shell = require('./tools/shell')
    if (typeof shell.detectShells === 'function') {
      const found = shell.detectShells()
      if (found && (found.bash || found.powershell)) return found
    }
  } catch { /* module absent : détection locale */ }
  return fallbackDetect()
}

function pickShell(shellInfo) {
  const info = shellInfo && typeof shellInfo === 'object' ? shellInfo : detect()
  if (info.bash) return { kind: 'bash', file: info.bash }
  if (isWin && info.powershell) return { kind: 'powershell', file: info.powershell }
  if (!isWin && !shellInfo) return { kind: 'bash', file: '/bin/sh' }
  return null
}

function matcherMatches(matcher, subject, event) {
  if (!TOOL_EVENTS.has(event) && event !== 'SessionStart') return true
  if (matcher === undefined || matcher === null || matcher === '' || matcher === '*') return true
  if (typeof matcher !== 'string') return false
  if (subject === undefined || subject === null) return event === 'SessionStart'
  try {
    return new RegExp(`^(?:${matcher})$`).test(String(subject))
  } catch {
    return matcher === String(subject)
  }
}

// Commandes à lancer pour cet événement (dédoublonnées, comme Claude Code).
function matchingHooks(groups, event, payload) {
  if (!Array.isArray(groups)) return []
  const subject = TOOL_EVENTS.has(event) ? payload?.tool_name : event === 'SessionStart' ? payload?.source : undefined
  const seen = new Set()
  const list = []
  for (const group of groups) {
    if (!group || typeof group !== 'object' || !Array.isArray(group.hooks)) continue
    if (!matcherMatches(group.matcher, subject, event)) continue
    for (const h of group.hooks) {
      if (!h || h.type !== 'command' || typeof h.command !== 'string' || !h.command.trim() || seen.has(h.command)) continue
      seen.add(h.command)
      const timeout = Number.isFinite(h.timeout) && h.timeout > 0 ? Math.min(h.timeout, MAX_TIMEOUT_S) : DEFAULT_TIMEOUT_S
      list.push({ command: h.command, timeout, matcher: group.matcher ?? '' })
    }
  }
  return list
}

function killTree(child) {
  if (!child || !child.pid) return
  if (isWin) {
    try {
      spawn('taskkill', ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' }).on('error', () => {})
    } catch { /* processus déjà terminé */ }
    return
  }
  try { process.kill(-child.pid, 'SIGKILL') } catch {
    try { child.kill('SIGKILL') } catch { /* déjà terminé */ }
  }
}

// PowerShell sérialise son flux d'erreur en CLIXML quand stdin est redirigé : on en
// extrait le texte des erreurs et on jette les enregistrements de progression.
function decodeClixml(text) {
  if (!text.includes('#< CLIXML')) return text
  const unescape = (s) => s
    .replace(/_x([0-9A-Fa-f]{4})_/g, (_, h) => String.fromCharCode(parseInt(h, 16)))
    .replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&amp;/g, '&')
  return text
    .replace(/#< CLIXML\r?\n?/g, '')
    .replace(/<Objs[\s\S]*?<\/Objs>/g, (block) => {
      const parts = []
      block.replace(/<S S="Error">([\s\S]*?)<\/S>/g, (_, t) => { parts.push(unescape(t)); return '' })
      return parts.join('')
    })
}

function runOne(hook, input, shell, cwd, env, signal) {
  return new Promise((resolve) => {
    const started = Date.now()
    const result = { command: hook.command, matcher: hook.matcher, exitCode: null, stdout: '', stderr: '', timedOut: false, interrupted: false, durationMs: 0 }
    if (signal?.aborted) {
      result.interrupted = true
      result.error = 'Interrupted before start.'
      return resolve(result)
    }
    const args = shell.kind === 'bash'
      ? ['-c', hook.command]
      : ['-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-EncodedCommand',
          Buffer.from(PS_PREAMBLE + hook.command, 'utf16le').toString('base64')]
    let child
    try {
      child = spawn(shell.file, args, { cwd, env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true, detached: !isWin })
    } catch (err) {
      result.error = err.message
      return resolve(result)
    }
    const out = []
    const errOut = []
    let outLen = 0
    let errLen = 0
    let done = false
    let grace = null
    child.stdout.on('data', (d) => { if (outLen < MAX_CAPTURE) { out.push(d); outLen += d.length } })
    child.stderr.on('data', (d) => { if (errLen < MAX_CAPTURE) { errOut.push(d); errLen += d.length } })
    const finish = (code) => {
      if (done) return
      done = true
      clearTimeout(timer)
      clearTimeout(grace)
      signal?.removeEventListener('abort', onAbort)
      result.exitCode = code
      result.stdout = Buffer.concat(out).toString('utf8').replace(/^\uFEFF/, '')
      const stderr = Buffer.concat(errOut).toString('utf8')
      result.stderr = shell.kind === 'powershell' ? decodeClixml(stderr) : stderr
      result.durationMs = Date.now() - started
      resolve(result)
    }
    const stop = () => {
      if (done || grace) return
      killTree(child)
      // Un petit-enfant peut garder les tubes ouverts : on n'attend pas indéfiniment.
      grace = setTimeout(() => {
        child.stdout.destroy()
        child.stderr.destroy()
        finish(null)
      }, KILL_GRACE_MS)
    }
    const timer = setTimeout(() => { result.timedOut = true; stop() }, hook.timeout * 1000)
    const onAbort = () => { result.interrupted = true; stop() }
    signal?.addEventListener('abort', onAbort, { once: true })
    child.on('error', (err) => { result.error = err.message; finish(null) })
    child.on('close', (code) => finish(result.timedOut || result.interrupted ? null : code))
    child.stdin.on('error', () => { /* le hook n'a pas lu stdin */ })
    child.stdin.end(input)
  })
}

function parseControl(stdout) {
  const t = stdout.trim()
  if (!t.startsWith('{') || !t.endsWith('}')) return null
  try {
    const json = JSON.parse(t)
    return json && typeof json === 'object' && !Array.isArray(json) ? json : null
  } catch {
    return null
  }
}

const text = (v) => (typeof v === 'string' ? v.trim() : '')

/**
 * Exécute les hooks configurés pour `event`.
 * @param {'PreToolUse'|'PostToolUse'|'UserPromptSubmit'|'Stop'|'SessionStart'} event
 * @param {object} payload  { session_id?, cwd?, tool_name?, tool_input?, tool_response?, prompt?, source? }
 * @param {{ settings, root, cwd, shellInfo, signal, sessionId? }} opts
 * @returns {Promise<{ blocked: boolean, reason: string, additionalContext: string, results: object[],
 *   permissionDecision: 'allow'|'ask'|null, systemMessages: string[] }>}
 */
async function runHooks(event, payload = {}, { settings, root, cwd, shellInfo, signal, sessionId } = {}) {
  const outcome = { blocked: false, reason: '', additionalContext: '', results: [], permissionDecision: null, systemMessages: [] }
  const hooks = matchingHooks(settings?.code?.hooks?.[event], event, payload || {})
  if (!hooks.length) return outcome

  const isDir = (p) => {
    try { return !!p && fs.statSync(p).isDirectory() } catch { return false }
  }
  const workDir = [root, cwd].find(isDir) || process.cwd()
  const projectDir = root || workDir
  const input = JSON.stringify({ session_id: sessionId ?? null, cwd: cwd || projectDir, ...(payload || {}), hook_event_name: event })
  const env = { ...process.env, HECTOR_CODE: '1', HECTOR_PROJECT_DIR: projectDir, CLAUDE_PROJECT_DIR: projectDir }
  const shell = pickShell(shellInfo)
  if (!shell) {
    outcome.results = hooks.map((h) => ({ command: h.command, matcher: h.matcher, exitCode: null, stdout: '', stderr: '', error: 'No shell available to run hooks.' }))
    return outcome
  }

  const results = await Promise.all(hooks.map((h) => runOne(h, input, shell, workDir, env, signal)))
  const reasons = []
  const contexts = []
  for (const r of results) {
    const stdout = r.stdout.trim()
    if (r.exitCode === 2) {
      r.blocked = true
      reasons.push(text(r.stderr) || stdout || `Blocked by hook: ${r.command}`)
      continue
    }
    if (r.exitCode !== 0) {
      if (!r.error) {
        r.error = r.timedOut ? `Timed out after ${hooks.find((h) => h.command === r.command)?.timeout ?? DEFAULT_TIMEOUT_S}s.`
          : r.interrupted ? 'Interrupted.' : `Exit code ${r.exitCode}${text(r.stderr) ? `: ${text(r.stderr).slice(0, 500)}` : ''}`
      }
      continue
    }
    const json = parseControl(stdout)
    if (!json) {
      if (stdout && CONTEXT_EVENTS.has(event)) contexts.push(stdout)
      continue
    }
    r.json = json
    const specific = json.hookSpecificOutput && typeof json.hookSpecificOutput === 'object' ? json.hookSpecificOutput : {}
    if (json.decision === 'block' || json.continue === false || specific.permissionDecision === 'deny') {
      r.blocked = true
      reasons.push(text(json.reason) || text(json.stopReason) || text(specific.permissionDecisionReason) || `Blocked by hook: ${r.command}`)
    } else if (specific.permissionDecision === 'ask' || specific.permissionDecision === 'allow' || json.decision === 'approve') {
      const decision = specific.permissionDecision || 'allow'
      if (outcome.permissionDecision !== 'ask') outcome.permissionDecision = decision
    }
    if (text(specific.additionalContext)) contexts.push(text(specific.additionalContext))
    if (text(json.systemMessage)) outcome.systemMessages.push(text(json.systemMessage))
  }
  outcome.results = results
  outcome.blocked = reasons.length > 0
  outcome.reason = reasons.join('\n')
  const context = contexts.join('\n\n')
  outcome.additionalContext = context.length > MAX_CONTEXT ? `${context.slice(0, MAX_CONTEXT)}\n[... hook output truncated ...]` : context
  return outcome
}

module.exports = { runHooks }
