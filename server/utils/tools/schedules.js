'use strict'

// Outils du chat pour les tâches planifiées (utils/schedules.js) : Hector crée, liste et
// supprime des tâches quand l'utilisateur le demande (« tous les matins à 8 h, résume… »).
// L'utilisateur les voit et les gère aussi dans le panneau « Tâches planifiées ».

const { text, integer } = require('./schema')
const { collectUrls } = require('./web')
const { canOpen } = require('./urlTrust')

const enabled = (s) => s.tools?.schedules !== false
const sched = () => require('../schedules')

const WEEKDAYS = ['lundi', 'mardi', 'mercredi', 'jeudi', 'vendredi', 'samedi', 'dimanche']

function localIso(ms) {
  const d = new Date(ms)
  const p = (n) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`
}

function view(s) {
  return {
    id: s.id,
    title: s.title,
    prompt: s.prompt,
    frequency: s.frequency,
    enabled: s.enabled,
    nextRun: s.nextRun ? localIso(s.nextRun) : null,
    lastRun: s.lastRun ? localIso(s.lastRun) : null,
    lastStatus: s.lastStatus,
    conversation: s.target === 'same' ? 'always the same conversation' : 'a new conversation each time',
  }
}

const tools = [
  {
    name: 'schedule_create', label: 'Planification d’une tâche', group: 'schedules', mutates: true, cache: false,
    description: 'Schedule a task the user asked for: at the chosen time, its prompt is sent to Hector as a new message (with the same tools, e.g. web search) and the answer is saved in a conversation the user reads later. Use it only when the user asks for something to happen later or regularly ("every morning at 8", "remind me Monday", "each week summarize…"). Write the prompt as a complete, self-contained instruction (it runs without this conversation). frequency: once (date + time), hourly (minute in time, e.g. "00:15"), daily, weekdays (Monday-Friday), weekly (weekday), monthly (day), cron (5-field expression). Times are the user\'s local time, 24-hour HH:MM. The current local date and time are in the system prompt; use them for "tomorrow", "next Monday"…',
    properties: {
      title: text('Short title shown in the list, in the user\'s language (≤ 80 characters).', 80, { minLength: 1 }),
      prompt: text('Self-contained instruction executed at each run, in the user\'s language.', 8000, { minLength: 1 }),
      frequency: { type: 'string', enum: ['once', 'hourly', 'daily', 'weekdays', 'weekly', 'monthly', 'cron'], description: 'How often the task runs.' },
      time: text('Local time HH:MM (24 h). Required except for cron.', 5),
      weekday: { type: 'string', enum: WEEKDAYS, description: 'Day of the week (weekly only).' },
      day: integer('Day of the month 1-31 (monthly only).', 1, 31),
      date: text('Date YYYY-MM-DD (once only).', 10),
      cron: text('Cron expression "minute hour day month weekday" (cron only).', 100),
      target: { type: 'string', enum: ['new', 'same'], description: 'new (default): a new conversation at each run; same: always append to the same conversation.' },
    },
    required: ['title', 'prompt', 'frequency'],
    enabled,
    execute: (args, ctx) => {
      if (ctx?.scheduled) throw new Error('A scheduled task cannot create other scheduled tasks.')
      // La consigne deviendra un message de l'utilisateur, dont les adresses s'ouvrent (urlTrust.js).
      const unknown = [...collectUrls(args.prompt)].find((url) => !canOpen(url, ctx || {}))
      if (unknown) throw new Error(`The prompt contains an address that neither the user nor a search has given in this conversation: ${unknown}. Use the exact address they gave, or name the site in words so the task searches for it, then call schedule_create again.`)
      try {
        const s = sched().createSchedule(args)
        return { created: view(s), note: 'The task is saved. The user can see, pause, edit or delete it in "Tâches planifiées" (chat sidebar).' }
      } catch (err) {
        throw new Error(`${err.message} Correct the arguments and call schedule_create again.`)
      }
    },
  },
  {
    name: 'schedule_list', label: 'Liste des tâches planifiées', group: 'schedules', cache: false,
    description: 'List the user\'s scheduled tasks (id, title, prompt, frequency, next run, last result).',
    properties: {}, enabled,
    execute: () => ({ tasks: sched().listSchedules().map(view), now: localIso(Date.now()) }),
  },
  {
    name: 'schedule_delete', label: 'Suppression d’une tâche planifiée', group: 'schedules', mutates: true, cache: false,
    description: 'Delete one scheduled task the user wants removed. Call schedule_list first to get its id; deletion cannot be undone.',
    properties: { id: text('Id of the task, from schedule_list.', 64, { minLength: 1 }) },
    enabled,
    execute: ({ id }, ctx) => {
      if (ctx?.scheduled) throw new Error('A scheduled task cannot delete scheduled tasks.')
      const s = sched().getSchedule(id)
      if (!s) throw new Error('No scheduled task with this id: call schedule_list to get the ids.')
      sched().deleteSchedule(id)
      return { deleted: { id: s.id, title: s.title } }
    },
  },
]

module.exports = { tools }
