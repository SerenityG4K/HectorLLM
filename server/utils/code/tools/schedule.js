'use strict'

// Outils de planification de Hector Code, comme Claude Code : CronCreate, CronDelete,
// CronList (tâches planifiées de la session) et ScheduleWakeup (itération suivante d'une
// boucle /loop auto-cadencée). Le travail est fait par ../scheduler (persistance dans l'état
// de la session, minuteries, réveil par wake.js) ; ces outils valident, appellent et
// rédigent le résultat (qui porte l'étape suivante).

const scheduler = require('../scheduler')
const { describeCron, isValidCron } = require('../cron')

// Absents si les tâches planifiées sont désactivées (réglage code.cron) ; jamais donnés aux
// sous-agents (mainOnly).
const enabled = (env) => env?.code?.cron !== false && !env?.isSubagent

function sessionOf(ctx) {
  if (!ctx?.sessionId) throw new Error('Scheduled tasks are not available here: they need a saved Hector Code session.')
  return ctx.sessionId
}

function shortPrompt(text, max = 200) {
  const s = String(text ?? '').replace(/\s+/g, ' ').trim()
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

const when = (ms) => `${scheduler.formatLocal(ms)} (${scheduler.formatRelative(ms)})`
const DAY_MS = 24 * 3600 * 1000

// --- CronCreate ------------------------------------------------------------------------------

const CronCreate = {
  name: 'CronCreate',
  label: 'Tâche planifiée',
  kind: 'meta',
  readOnly: true,
  deferred: true,
  mainOnly: true,
  searchHint: 'schedule a recurring or one-shot prompt in this session (cron, reminder, poll, every N minutes)',
  enabled,
  description: `Schedule a prompt to run later in this session, once or on a recurring cron schedule. Use it when the user wants something to happen at a given time or repeatedly: watch a deployment or a CI run, re-run the tests every hour, check on a long job later, remind them of something at 5 pm.

Schedule format: a standard 5-field cron expression "minute hour day-of-month month day-of-week", in the user's local time zone.
- "*/5 * * * *" = every 5 minutes · "0 * * * *" = every hour · "0 9 * * 1-5" = weekdays at 09:00 · "30 14 6 12 *" = December 6 at 14:30
- Supported: numbers, *, lists (1,15,30), ranges (1-5), steps (*/15, 0-30/10). Day of week: 0 or 7 = Sunday … 6 = Saturday. When both day-of-month and day-of-week are restricted, a date matching either one runs.
- Not supported: names (MON, JAN), L, W, ?, #, a seconds field.

recurring (default true): the prompt runs at every match. For a one-shot reminder, set recurring: false and pin the date and time with the minute, hour, day-of-month and month fields (e.g. "30 14 6 12 *"): it runs once at the next match, then deletes itself.

Notes:
- The prompt runs as a new turn of this session, only while the session is idle and the HectorLLM server is running; missed runs are not caught up. Write it as a complete, self-contained instruction: when it runs, you will not remember why you scheduled it.
- To spread the load, a recurring job may start late (at most half its interval, capped at 30 minutes; never for intervals of 5 minutes or less), and a one-shot job set exactly on :00 or :30 may start up to 90 seconds early.
- Recurring jobs expire 30 days after creation (one final run, then deletion). At most 50 jobs per session.
- CronList lists the jobs of this session; CronDelete cancels one by ID. The user can also type /loop stop or /crons.`,
  inputSchema: {
    type: 'object',
    properties: {
      cron: { type: 'string', minLength: 1, description: '5-field cron expression in local time: "minute hour day-of-month month day-of-week", e.g. "*/5 * * * *" or "0 9 * * 1-5".' },
      prompt: { type: 'string', minLength: 1, description: 'The prompt to run at each scheduled time: a complete, self-contained instruction.' },
      recurring: { type: 'boolean', default: true, description: 'true (default): run at every match until deleted or expired (30 days). false: run once at the next match, then delete.' },
    },
    required: ['cron', 'prompt'],
    additionalProperties: false,
  },
  aliases: {
    schedule: 'cron', expression: 'cron', cron_expression: 'cron', cronExpression: 'cron', when: 'cron', interval: 'cron', every: 'cron',
    task: 'prompt', message: 'prompt', instructions: 'prompt', instruction: 'prompt', command: 'prompt', text: 'prompt', content: 'prompt',
    repeat: 'recurring', repeating: 'recurring', recurrent: 'recurring', periodic: 'recurring',
  },
  normalize(args) {
    // « once: true » / « one_shot: true » = ponctuelle.
    for (const key of ['once', 'one_shot', 'oneShot', 'oneshot', 'single']) {
      if (!(key in args)) continue
      const v = args[key]
      const yes = v === true || /^(true|yes|1)$/i.test(String(v))
      if (args.recurring === undefined) args.recurring = !yes
      delete args[key]
    }
    if (Array.isArray(args.cron) && args.cron.length === 5) args.cron = args.cron.join(' ')
    return args
  },
  async execute(input, ctx) {
    const sessionId = sessionOf(ctx)
    const { cron, note } = scheduler.looseCron(input.cron)
    const job = scheduler.createJob(sessionId, { cron, prompt: input.prompt, recurring: input.recurring !== false }, { emit: ctx.emit })
    const lines = []
    if (job.recurring) {
      lines.push(`Scheduled recurring job ${job.id}: ${describeCron(job.cron, 'en')} (cron "${job.cron}", local time).`)
      lines.push(`Next run: ${job.nextRun ? when(job.nextRun) : 'none found'}. It runs while this session is idle and the HectorLLM server is running, and expires ${scheduler.formatLocal(job.expiresAt)} (30 days).`)
    } else {
      lines.push(`Scheduled one-shot job ${job.id} for ${job.nextRun ? when(job.nextRun) : 'an unknown time'} (cron "${job.cron}", local time). It runs once, then deletes itself.`)
    }
    if (note) lines.push(note)
    if (job.nextRun && job.nextRun - scheduler.now() > 31 * DAY_MS) {
      lines.push(`Note: the first run is more than a month away. If you meant an earlier date, delete this job (CronDelete "${job.id}") and fix the day-of-month and month fields.`)
    }
    lines.push(`To cancel it, call CronDelete with id "${job.id}". Now tell the user what you scheduled and when, then continue with your reply (do not wait for it).`)
    return {
      output: lines.join('\n'),
      display: { id: job.id, cron: job.cron, schedule: job.schedule, prompt: job.prompt, recurring: job.recurring, nextRun: job.nextRun },
    }
  },
}

// --- CronDelete ------------------------------------------------------------------------------

const CronDelete = {
  name: 'CronDelete',
  label: 'Suppression de tâche planifiée',
  kind: 'meta',
  readOnly: true,
  deferred: true,
  mainOnly: true,
  searchHint: 'cancel delete a scheduled job (CronCreate or /loop) by ID',
  enabled,
  description: 'Cancel a scheduled job of this session (created with CronCreate or by /loop), by its 8-character ID. CronList shows the IDs. A run that is already queued for this job is cancelled too.',
  inputSchema: {
    type: 'object',
    properties: {
      id: { type: 'string', minLength: 1, description: 'The job ID returned by CronCreate (also shown by CronList).' },
    },
    required: ['id'],
    additionalProperties: false,
  },
  aliases: { job_id: 'id', jobId: 'id', cron_id: 'id', cronId: 'id', task_id: 'id', taskId: 'id', job: 'id', name: 'id' },
  async execute(input, ctx) {
    const sessionId = sessionOf(ctx)
    const job = scheduler.deleteJob(sessionId, input.id, { emit: ctx.emit })
    if (!job) {
      const ids = scheduler.listJobs(sessionId).map((j) => j.id)
      return {
        output: `No scheduled job with ID "${input.id}" in this session.${ids.length ? ` Existing IDs: ${ids.join(', ')}. Call CronDelete with one of them (CronList shows what each one does).` : ' There are no scheduled jobs: nothing to cancel.'}`,
        display: { id: String(input.id), deleted: false },
        isError: true,
      }
    }
    return {
      output: `Deleted scheduled job ${job.id} (${job.recurring ? describeCron(job.cron, 'en') : 'one-shot'}): ${shortPrompt(job.prompt)}. It will not run again.`,
      display: { id: job.id, deleted: true },
    }
  },
}

// --- CronList --------------------------------------------------------------------------------

const CronList = {
  name: 'CronList',
  label: 'Tâches planifiées',
  kind: 'meta',
  readOnly: true,
  deferred: true,
  mainOnly: true,
  searchHint: 'list the scheduled jobs of this session with their next run time',
  enabled,
  description: 'List the scheduled jobs of this session (created with CronCreate or by /loop): ID, schedule, next run time (local) and prompt, plus the pending ScheduleWakeup of a self-paced loop, if any.',
  inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  async execute(_input, ctx) {
    const sessionId = sessionOf(ctx)
    const jobs = scheduler.listJobs(sessionId)
    const wakeup = scheduler.pendingWakeup(sessionId)
    const lines = []
    if (!jobs.length) lines.push('No scheduled jobs in this session. Create one with CronCreate.')
    else {
      lines.push(`Scheduled jobs in this session (${jobs.length}/${scheduler.MAX_JOBS}), soonest first:`)
      for (const j of jobs) {
        const kind = j.recurring ? `${isValidCron(j.cron) ? describeCron(j.cron, 'en') : j.cron}, recurring${j.expiresAt ? `, expires ${scheduler.formatLocal(j.expiresAt)}` : ''}` : 'one-shot'
        const next = j.nextRun ? when(j.nextRun) : 'no upcoming run'
        lines.push(`- ${j.id} — cron "${j.cron}" (${kind}${j.loop ? ', from /loop' : ''}); next run ${next}: ${shortPrompt(j.prompt)}`)
      }
      lines.push('Cancel a job with CronDelete and its ID.')
    }
    if (wakeup) lines.push(`Pending self-paced loop wakeup (ScheduleWakeup): ${when(wakeup.wakeAt)}${wakeup.reason ? `, reason: ${wakeup.reason}` : ''}; prompt: ${shortPrompt(wakeup.prompt)}. Cancel it with ScheduleWakeup stop: true.`)
    return { output: lines.join('\n'), display: { jobs } }
  },
}

// --- ScheduleWakeup --------------------------------------------------------------------------

/** « 5m », « 300s », « 2 minutes », « 1h » → secondes ; nombre inchangé ; sinon la valeur telle quelle. */
function toSeconds(value) {
  if (typeof value === 'number') return value
  if (typeof value !== 'string') return value
  const t = value.trim()
  if (/^\d+(?:[.,]\d+)?$/.test(t)) return Number(t.replace(',', '.'))
  return scheduler.parseInterval(t) ?? value
}

const ScheduleWakeup = {
  name: 'ScheduleWakeup',
  label: 'Réveil',
  kind: 'meta',
  readOnly: true,
  deferred: true,
  mainOnly: true,
  searchHint: 'self-paced /loop: schedule the next iteration after a delay, or stop the loop',
  enabled,
  // Passages repris de l'outil ScheduleWakeup de Claude Code, tels qu'Anthropic les écrit
  // (décision de l'utilisateur du 18 déc. 2026), sans ce qui tient au cache de l'API d'Anthropic.
  description: `Schedule the next iteration of a self-paced loop (/loop without an interval): the prompt runs again in this session after delaySeconds. Call it at the end of each iteration, then end your reply: do not sleep or poll in the meantime.

Do NOT schedule a short-interval wakeup to poll for background work you started — when work Hector Code tracks finishes (a background command, agent or workflow), you are re-invoked automatically, so polling is wasted. Instead schedule a long fallback (1200s+) so the loop survives if the work hangs or never notifies. The exception is external work Hector Code cannot track (a CI run, a deploy, a remote queue) — there, pick a delay matched to how fast that state actually changes.

Match the delay to what you're actually waiting for:
- Actively polling external state Hector Code can't notify you about (a CI run, a deploy, a remote queue): pick the delay from how fast that state actually changes. A CI run that takes ~8 minutes deserves one ~480s check, not eight 60s ones.
- The long fallback heartbeat (something else — a Monitor, a task notification — is the primary wake signal): 1200s+, so quiet wakeups stay rare.
- Idle ticks with no specific signal to watch: default to 1200s–1800s (20–30 min). The loop still checks back regularly, and the user can always interrupt if they need you sooner.
Values outside 60-3600 are clamped. A new call replaces the pending wakeup.

The reason field: one short sentence on what you chose and why, shown to the user. "watching CI run" beats "waiting." The user reads this to understand what you're doing without having to predict your cadence in advance — make it specific.

When the task is finished, or there is nothing left to watch, call it with stop: true instead: the loop ends and any pending wakeup is cancelled. Then tell the user the loop is over.`,
  inputSchema: {
    type: 'object',
    properties: {
      delaySeconds: { type: 'number', description: 'Seconds to wait before the next iteration (60-3600).' },
      prompt: { type: 'string', description: 'The prompt to run at the next iteration: the same prompt as the current loop, verbatim.' },
      reason: { type: 'string', description: 'One short sentence explaining the chosen delay. Shown to the user. Be specific.' },
      stop: { type: 'boolean', description: 'true to end the loop instead of scheduling another iteration.' },
    },
    required: ['delaySeconds', 'prompt'],
    additionalProperties: false,
  },
  aliases: {
    delay: 'delaySeconds', delay_seconds: 'delaySeconds', delaySec: 'delaySeconds', seconds: 'delaySeconds', wait: 'delaySeconds', wait_seconds: 'delaySeconds', waitSeconds: 'delaySeconds', interval: 'delaySeconds', after: 'delaySeconds',
    message: 'prompt', task: 'prompt', instructions: 'prompt', text: 'prompt',
    why: 'reason', explanation: 'reason', rationale: 'reason',
    done: 'stop', end: 'stop', finish: 'stop', finished: 'stop', cancel: 'stop', stop_loop: 'stop',
  },
  normalize(args) {
    // Délai en minutes ou exprimé en texte (« 5m ») ; arrêt sans délai ni prompt.
    for (const key of ['delayMinutes', 'delay_minutes', 'minutes']) {
      if (args[key] !== undefined && args.delaySeconds === undefined && args.delay === undefined) {
        const n = Number(args[key])
        if (Number.isFinite(n)) args.delaySeconds = n * 60
      }
      delete args[key]
    }
    for (const key of ['delaySeconds', 'delay', 'delay_seconds', 'seconds', 'wait', 'interval']) {
      if (args[key] !== undefined) args[key] = toSeconds(args[key])
    }
    const stop = args.stop === true || /^(true|yes|1)$/i.test(String(args.stop ?? ''))
    if (stop) {
      if (args.delaySeconds === undefined && args.delay === undefined) args.delaySeconds = 0
      if (args.prompt === undefined) args.prompt = ''
    }
    return args
  },
  async execute(input, ctx) {
    const sessionId = sessionOf(ctx)
    const reason = String(input.reason || '').trim()
    if (input.stop) {
      const r = scheduler.scheduleWakeup(sessionId, { stop: true })
      return {
        output: `Loop stopped: ${r.cancelled ? 'the pending wakeup was cancelled and ' : ''}no further iteration is scheduled. Tell the user the loop is over.`,
        display: { delaySeconds: 0, wakeAt: null, reason, prompt: String(input.prompt || ''), stopped: true },
      }
    }
    const r = scheduler.scheduleWakeup(sessionId, {
      delaySeconds: input.delaySeconds,
      prompt: input.prompt,
      reason,
      turnStartedAt: scheduler.turnStartedAt(sessionId, ctx.turnMessageId),
    })
    if (r.refused) {
      return {
        output: 'The user stopped this loop (/loop stop) during this iteration: no wakeup was scheduled. Finish this iteration and end your reply; do not schedule another one.',
        display: { delaySeconds: Number(input.delaySeconds) || 0, wakeAt: null, reason, prompt: String(input.prompt || ''), stopped: true },
      }
    }
    const lines = [`Next iteration scheduled for ${scheduler.formatLocal(r.wakeAt, { seconds: true })} (${scheduler.formatRelative(r.wakeAt)})${r.reason ? `, reason: ${r.reason}` : ''}.`]
    if (r.clamped) lines.push(`delaySeconds ${r.requested} was clamped to ${r.delaySeconds} (allowed range: ${scheduler.WAKEUP_MIN_S}-${scheduler.WAKEUP_MAX_S}).`)
    if (r.previous != null) lines.push(`This replaces the wakeup that was pending for ${scheduler.formatLocal(r.previous, { seconds: true })}.`)
    lines.push('End your reply now with a short status for the user: the prompt runs again automatically at that time. Do not sleep or poll. To end the loop instead, call ScheduleWakeup with stop: true.')
    return {
      output: lines.join('\n'),
      display: { delaySeconds: r.delaySeconds, wakeAt: r.wakeAt, reason: r.reason, prompt: r.prompt },
    }
  },
}

const tools = [CronCreate, CronDelete, CronList, ScheduleWakeup]

module.exports = { tools, CronCreate, CronDelete, CronList, ScheduleWakeup }
