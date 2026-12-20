'use strict'

// Tâches planifiées de Hector Code : expressions cron (cron.js), planificateur
// (scheduler.js : persistance, minuteries, décalage, expiration, réveil, /loop, /crons) et
// outils CronCreate / CronDelete / CronList / ScheduleWakeup (tools/schedule.js).
// Horloge, minuteries, réveil et diffusion sont factices ; la base est jetable.

// Fuseau fixé avant toute date : échéances et changements d'heure déterministes.
process.env.TZ = 'Europe/Paris'

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-scheduler-test-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb } = require('../utils/database')
const { defaults } = require('../models/setting')
const sessions = require('../models/codeSession')
const cron = require('../utils/code/cron')
const scheduler = require('../utils/code/scheduler')
const commands = require('../utils/code/commands')
const registry = require('../utils/code/tools')

after(() => {
  scheduler.setDeps(null)
  try { getDb().close() } catch { /* déjà fermée */ }
  const resolved = path.resolve(testDir)
  assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
  assert.ok(path.basename(resolved).startsWith('hector-code-scheduler-test-'))
  fs.rmSync(resolved, { recursive: true, force: true })
})

// --- Outillage -------------------------------------------------------------------------------

const MIN = 60 * 1000
const HOUR = 60 * MIN
const DAY = 24 * HOUR
const local = (y, mo, d, h = 0, mi = 0, s = 0) => new Date(y, mo - 1, d, h, mi, s).getTime()
const iso = (t) => (t == null ? null : new Date(t).toISOString())
const START = local(2026, 12, 5, 10, 2) // samedi 5 décembre 2026, 10 h 02
const tick = () => new Promise((resolve) => setImmediate(resolve))
const tzOk = new Date(2027, 2, 28, 2, 30).getHours() === 3

let counter = 0
function newSession(extra = {}) {
  return sessions.createSession({ id: `sched-${++counter}`, root: testDir, providerId: 'fake', model: 'fake', ...extra })
}

const stateOf = (id) => sessions.getSession(id).state

/**
 * Banc d'essai : horloge (h.clock), minuteries enregistrées (h.timers), prompts enfilés
 * (h.queued, retirés par cancelPrompts), événements diffusés (h.events), réglages (h.settings).
 */
function harness({ clock = START, commandsDep = null } = {}) {
  const h = { clock, timers: [], events: [], queued: [], cancels: 0, busy: false, settings: { code: { cron: true } } }
  scheduler.setDeps(null)
  scheduler.setDeps({
    now: () => h.clock,
    setTimeout: (fn, ms) => {
      const t = { fn, ms, at: h.clock + ms, cleared: false, unrefed: false, unref() { t.unrefed = true; return t } }
      h.timers.push(t)
      return t
    },
    clearTimeout: (t) => { if (t) t.cleared = true },
    wake: {
      enqueuePrompt: (sessionId, p) => { h.queued.push({ sessionId, ...p }); return true },
      cancelPrompts: (sessionId, predicate) => {
        h.cancels++
        const before = h.queued.length
        h.queued = h.queued.filter((p) => !(p.sessionId === sessionId && (!predicate || predicate(p))))
        return before - h.queued.length
      },
    },
    runtime: { emit: (sessionId, e) => h.events.push({ sessionId, ...e }), isBusy: () => h.busy },
    loadSettings: () => h.settings,
    ...(commandsDep ? { commands: commandsDep } : {}),
  })
  scheduler.init()
  h.active = () => h.timers.filter((t) => !t.cleared)
  h.timer = () => h.active().at(-1)
  h.crons = (sessionId) => h.events.filter((e) => e.type === 'crons' && e.sessionId === sessionId)
  return h
}

function settingsWith(code = {}) {
  const s = defaults()
  s.code = { ...s.code, ...code }
  return s
}

const tools = (code = {}, extra = {}) => registry.buildToolset({ settings: settingsWith({ toolSearch: 'always', ...code }), shellInfo: { bash: null, powershell: null }, ...extra })

async function runTool(name, args, ctx) {
  const { byName } = tools()
  const tool = byName[name]
  return tool.execute(registry.validateInput(tool, registry.normalizeArgs(tool, args)), ctx)
}

// --- cron.js : analyse ----------------------------------------------------------------------

test('cron : syntaxe acceptée (valeurs, listes, intervalles, pas, 7 = dimanche, raccourcis) et normalisation', () => {
  const s = cron.parseCron('*/15 0-6/2 1,15 */3 1-5')
  assert.deepEqual(s.minute, [0, 15, 30, 45])
  assert.deepEqual(s.hour, [0, 2, 4, 6])
  assert.deepEqual(s.dom, [1, 15])
  assert.deepEqual(s.month, [1, 4, 7, 10])
  assert.deepEqual(s.dow, [1, 2, 3, 4, 5])
  assert.deepEqual(cron.parseCron('5/20 * * * *').minute, [5, 25, 45], '« a/pas » = de a au maximum')
  assert.deepEqual(cron.parseCron('0 9 * * 7').dow, [0], '7 = dimanche')
  assert.deepEqual(cron.parseCron('0 9 * * 0,7').dow, [0])
  assert.deepEqual(cron.parseCron('0 9 * * 5-7').dow, [0, 5, 6])
  assert.equal(cron.parseCron('  "0   9 * * *" ').expr, '0 9 * * *', 'guillemets et espaces tolérés')
  assert.equal(cron.parseCron('`*/5 * * * *`').expr, '*/5 * * * *')
  assert.equal(cron.parseCron('@hourly').expr, '0 * * * *')
  assert.equal(cron.parseCron('@daily').expr, '0 0 * * *')
  const full = cron.parseCron('0 0 1-31 * 0-7')
  assert.equal(full.domRestricted, false)
  assert.equal(full.dowRestricted, false)
  const both = cron.parseCron('0 0 13 * 5')
  assert.ok(both.domRestricted && both.dowRestricted)
  assert.equal(cron.isValidCron('0 9 * * 1-5'), true)
  assert.equal(cron.isValidCron('0 9 * *'), false)
})

test('cron : erreurs claires (noms, L W ? #, secondes, bornes, intervalle inversé, pas nul, vide)', () => {
  const cases = [
    ['0 9 * * MON', /names are not supported in the day-of-week field/],
    ['0 9 * JAN *', /names are not supported in the month field/],
    ['0 9 L * *', /special characters L, W, \? and # are not supported/],
    ['0 9 15W * *', /special characters/],
    ['0 9 ? * 1', /special characters/],
    ['0 9 * * 5#2', /special characters/],
    ['0 0 9 * * *', /expected 5 fields .* got 6 \(a seconds field is not supported\)/],
    ['0 9 * *', /expected 5 fields .* got 4/],
    ['0 24 * * *', /24 is out of range for the hour field \(0-23\)/],
    ['60 * * * *', /out of range for the minute field/],
    ['0 0 0 * *', /out of range for the day-of-month field \(1-31\)/],
    ['0 0 * 13 *', /out of range for the month field/],
    ['0 0 * * 8', /out of range for the day-of-week field/],
    ['5-1 * * * *', /range "5-1" is reversed/],
    ['*/0 * * * *', /step "\/0" must be between 1 and 59/],
    ['1,,2 * * * *', /empty item/],
    ['', /the expression is empty/],
    ['@reboot', /unknown shortcut/],
  ]
  for (const [expr, re] of cases) {
    assert.throws(() => cron.parseCron(expr), (err) => {
      assert.match(err.message, re, expr)
      assert.match(err.message, /^Invalid cron expression/)
      assert.match(err.message, /Use 5 fields "minute hour day-of-month month day-of-week" in local time/, 'erreur actionnable')
      return true
    })
  }
})

// --- cron.js : prochaines échéances ---------------------------------------------------------------

test('nextRun : échéances usuelles, strictement après, jour du mois OU jour de semaine, fin de mois, bissextile, jamais', () => {
  assert.equal(cron.nextRun('*/5 * * * *', START), local(2026, 12, 5, 10, 5))
  assert.equal(cron.nextRun('* * * * *', START + 30000), local(2026, 12, 5, 10, 3))
  assert.equal(cron.nextRun('15 * * * *', START), local(2026, 12, 5, 10, 15))
  assert.equal(cron.nextRun('0 9 * * *', START), local(2026, 12, 6, 9, 0))
  assert.equal(cron.nextRun('0 9 * * *', local(2026, 12, 6, 9, 0)), local(2026, 12, 7, 9, 0), 'strictement après')
  assert.equal(cron.nextRun('30 18 * * 1-5', START), local(2026, 12, 7, 18, 30), 'samedi → lundi')
  assert.equal(cron.nextRun('30 18 * * 1-5', local(2026, 12, 11, 19, 0)), local(2026, 12, 14, 18, 30), 'vendredi soir → lundi')
  assert.equal(cron.nextRun('0 8 1 * *', START), local(2027, 1, 1, 8, 0))
  // Jour du mois ET jour de semaine contraints : l'un ou l'autre suffit.
  assert.equal(cron.nextRun('0 0 13 * 5', START), local(2026, 12, 11), 'vendredi 11 (jour de semaine)')
  assert.equal(cron.nextRun('0 0 13 * 5', local(2026, 12, 11, 1)), local(2026, 12, 13), 'dimanche 13 (jour du mois)')
  assert.equal(cron.nextRun('0 0 13 * *', START), local(2026, 12, 13))
  assert.equal(cron.nextRun('0 0 * * 5', START), local(2026, 12, 11))
  assert.equal(cron.nextRun('0 0 */10 * 1', START), local(2026, 12, 7), 'pas sur le jour du mois = contraint : OU')
  // Fin de mois : les mois sans 31 sont sautés ; 29 février des années bissextiles.
  assert.equal(cron.nextRun('0 0 31 * *', local(2026, 12, 31, 1)), local(2027, 1, 31))
  assert.equal(cron.nextRun('0 0 31 * *', local(2027, 1, 31, 1)), local(2027, 3, 31), 'février et avril sautés')
  assert.equal(cron.nextRun('0 0 29 2 *', START), local(2028, 2, 29))
  assert.equal(cron.nextRun('0 0 30 2 *', START), null, '30 février : jamais')
  assert.equal(cron.nextRun('0 0 31 4,6,9,11 *', START), null)
  assert.equal(cron.nextRun(cron.parseCron('0 12 * * 6'), START), local(2026, 12, 5, 12), 'spécification déjà analysée acceptée')
})

test('nextRun : changements d’heure en Europe/Paris (heure fixe une fois, fin du trou ; périodique en temps réel)', { skip: !tzOk && 'fuseau Europe/Paris indisponible' }, () => {
  // Passage à l'heure d'été : dimanche 28 mars 2027, 2 h → 3 h.
  assert.equal(iso(cron.nextRun('30 2 * * *', local(2027, 3, 28, 0, 0))), '2027-03-28T01:00:00.000Z', 'heure fixe sautée : à la fin du trou (3 h)')
  assert.equal(iso(cron.nextRun('30 2 * * *', Date.parse('2027-03-28T01:00:00Z'))), '2027-03-29T00:30:00.000Z', 'une seule fois')
  assert.equal(iso(cron.nextRun('*/30 * * * *', local(2027, 3, 28, 1, 45))), '2027-03-28T01:00:00.000Z', 'périodique : les minutes inexistantes sont ignorées')
  // Passage à l'heure d'hiver : dimanche 31 octobre 2027, 3 h → 2 h (2 h-3 h vécu deux fois).
  assert.equal(iso(cron.nextRun('30 2 * * *', local(2027, 10, 31, 0, 0))), '2027-10-31T00:30:00.000Z')
  assert.equal(iso(cron.nextRun('30 2 * * *', Date.parse('2027-10-31T00:31:00Z'))), '2027-11-01T01:30:00.000Z', 'heure fixe répétée : une seule exécution')
  assert.equal(iso(cron.nextRun('0 * * * *', Date.parse('2027-10-31T00:30:00Z'))), '2027-10-31T01:00:00.000Z', 'périodique : second passage compté')
  assert.equal(iso(cron.nextRun('* * * * *', Date.parse('2027-10-31T00:57:00Z'))), '2027-10-31T00:58:00.000Z', 'ordre du temps réel respecté')
  // Toutes les 5 minutes pendant 3 heures réelles autour de chaque changement : 36 exécutions, croissantes.
  for (const [from, to] of [['2027-10-30T23:59:00Z', '2027-10-31T03:00:00Z'], ['2027-03-27T23:59:00Z', '2027-03-28T03:00:00Z']]) {
    let t = Date.parse(from)
    let n = 0
    for (;;) {
      const next = cron.nextRun('*/5 * * * *', t)
      assert.ok(next > t)
      if (next >= Date.parse(to)) break
      t = next
      n++
    }
    assert.equal(n, 36, from)
  }
})

// --- cron.js : description ---------------------------------------------------------------------

test('describeCron : français lisible, anglais pour le modèle, repli sur l’expression', () => {
  const fr = {
    '* * * * *': 'toutes les minutes',
    '*/5 * * * *': 'toutes les 5 minutes',
    '15 * * * *': 'toutes les heures à la minute 15',
    '0 * * * *': 'toutes les heures',
    '0 */2 * * *': 'toutes les 2 heures',
    '0 9 * * *': 'tous les jours à 9 h',
    '30 18 * * 1-5': 'du lundi au vendredi à 18 h 30',
    '0 8 1 * *': 'le 1er de chaque mois à 8 h',
    '0 9 1,15 * *': 'les 1er et 15 de chaque mois à 9 h',
    '0 0 * * 3': 'tous les mercredis à minuit',
    '0 12 * * 0,6': 'le week-end à midi',
    '0 9 * * 1,3,5': 'les lundis, mercredis et vendredis à 9 h',
    '5 9 25 12 *': 'chaque année le 25 décembre à 9 h 05',
    '0 9,12,18 * * *': 'tous les jours à 9 h, midi et 18 h',
    '*/15 9-17 * * 1-5': 'toutes les 15 minutes, de 9 h à 17 h 45, du lundi au vendredi',
    '0 9 * 6-8 *': 'tous les jours à 9 h, de juin à août',
    '0 0 13 * 5': 'le 13 de chaque mois et tous les vendredis à minuit',
  }
  for (const [expr, text] of Object.entries(fr)) assert.equal(cron.describeCron(expr), text, expr)
  assert.equal(cron.describeCron('5-59/10 3,7,11,15,19,23 * * *'), 'selon l’expression cron `5-59/10 3,7,11,15,19,23 * * *`')
  assert.equal(cron.describeCron('n’importe quoi'), 'selon l’expression cron `n’importe quoi`')
  assert.equal(scheduler.describeCron('*/5 * * * *'), 'toutes les 5 minutes', 'réexporté par le planificateur')
  const en = {
    '*/5 * * * *': 'every 5 minutes',
    '15 * * * *': 'every hour at minute 15',
    '0 9 * * *': 'every day at 09:00',
    '30 18 * * 1-5': 'on weekdays (Monday to Friday) at 18:30',
    '0 8 1 * *': 'on day 1 of every month at 08:00',
    '0 9 * * 1': 'every Monday at 09:00',
  }
  for (const [expr, text] of Object.entries(en)) assert.equal(cron.describeCron(expr, 'en'), text, expr)
  assert.equal(cron.describeCron('5-59/10 3,7,11,15,19,23 * * *', 'en'), 'on the cron schedule "5-59/10 3,7,11,15,19,23 * * *"')
})

// --- Planificateur ------------------------------------------------------------------------------

test('createJob : identifiant de 8 caractères, forme persistée, prochaine exécution, minuterie, diffusion crons', () => {
  const h = harness()
  const s = newSession()
  const job = scheduler.createJob(s.id, { cron: ' */10 * * * * ', prompt: '  Vérifie le déploiement  ' })
  assert.match(job.id, /^[0-9a-f]{8}$/)
  assert.deepEqual(Object.keys(job).sort(), ['createdAt', 'cron', 'expiresAt', 'id', 'lastFiredAt', 'loop', 'nextRun', 'prompt', 'recurring', 'schedule'])
  assert.equal(job.cron, '*/10 * * * *')
  assert.equal(job.schedule, 'toutes les 10 minutes')
  assert.equal(job.prompt, 'Vérifie le déploiement')
  assert.equal(job.recurring, true)
  assert.equal(job.createdAt, START)
  assert.equal(job.expiresAt, START + 30 * DAY)
  const nominal = local(2026, 12, 5, 10, 10)
  assert.ok(job.nextRun >= nominal && job.nextRun <= nominal + 5 * MIN, 'retard ≤ moitié de l’intervalle (5 min)')
  assert.deepEqual(stateOf(s.id).crons, [{ id: job.id, cron: '*/10 * * * *', prompt: 'Vérifie le déploiement', recurring: true, createdAt: START, expiresAt: START + 30 * DAY }])
  const t = h.timer()
  assert.equal(t.ms, job.nextRun - START)
  assert.equal(t.unrefed, true, 'minuterie unref')
  assert.equal(scheduler.timerAt(s.id), job.nextRun)
  const ev = h.crons(s.id).at(-1)
  assert.equal(ev.jobs.length, 1)
  assert.equal(ev.jobs[0].id, job.id)
  for (const key of ['id', 'cron', 'schedule', 'prompt', 'recurring', 'nextRun', 'createdAt']) assert.ok(key in ev.jobs[0], key)
  // Ponctuelle : pas d'expiration, libellé daté.
  const once = scheduler.createJob(s.id, { cron: '15 14 6 12 *', prompt: 'Rappel', recurring: false })
  assert.equal(once.recurring, false)
  assert.equal(once.expiresAt, null)
  assert.equal(once.schedule, 'une fois, le dimanche 6 décembre à 14 h 15')
  assert.equal(once.nextRun, local(2026, 12, 6, 14, 15), 'pas d’avance hors :00 / :30')
  assert.deepEqual(scheduler.listJobs(s.id).map((j) => j.id), [job.id, once.id], 'triées par prochaine exécution')
  assert.equal(scheduler.timerAt(s.id), job.nextRun, 'une minuterie par session, vers la plus proche')
  assert.equal(h.active().length, 1)
})

test('createJob : limite de 50, expression invalide ou jamais satisfaite, prompt vide ou trop long, session inconnue', () => {
  harness()
  const s = newSession()
  assert.throws(() => scheduler.createJob(s.id, { cron: '0 9 * * MON', prompt: 'x' }), /names are not supported/)
  assert.throws(() => scheduler.createJob(s.id, { cron: '0 0 30 2 *', prompt: 'x' }), /never matches a date/)
  assert.throws(() => scheduler.createJob(s.id, { cron: '0 9 * * *', prompt: '   ' }), /prompt is empty/)
  assert.throws(() => scheduler.createJob(s.id, { cron: '0 9 * * *', prompt: 'x'.repeat(20001) }), /too long/)
  assert.throws(() => scheduler.createJob('absente', { cron: '0 9 * * *', prompt: 'x' }), /session was not found/)
  const ids = new Set()
  for (let i = 0; i < scheduler.MAX_JOBS; i++) ids.add(scheduler.createJob(s.id, { cron: `${i % 60} * * * *`, prompt: `tâche ${i}` }).id)
  assert.equal(ids.size, 50, 'identifiants uniques')
  assert.throws(() => scheduler.createJob(s.id, { cron: '0 9 * * *', prompt: 'une de trop' }), /already has 50 scheduled jobs \(the maximum\)\. Delete some with CronDelete/)
  assert.equal(stateOf(s.id).crons.length, 50)
})

test('décalage : déterministe par identifiant, borné (moitié de l’écart, 30 min), nul pour ≤ 5 min ; ponctuelle en avance ≤ 90 s sur :00/:30', () => {
  harness()
  const delay = (id, expr) => {
    const p = scheduler.planFor({ id, cron: expr, prompt: 'x', recurring: true, createdAt: START, expiresAt: START + 30 * DAY }, START)
    return p.fireAt - p.nominal
  }
  const ids = Array.from({ length: 24 }, (_, i) => `id${String(i).padStart(6, '0')}`)
  const hourly = ids.map((id) => delay(id, '0 * * * *'))
  for (const d of hourly) assert.ok(d >= 0 && d < 30 * MIN, 'horaire : ≤ 30 min (moitié d’une heure)')
  for (const id of ids) assert.ok(delay(id, '0 9 * * *') < 30 * MIN, 'quotidienne : plafonnée à 30 min')
  for (const id of ids) assert.ok(delay(id, '*/10 * * * *') < 5 * MIN, 'toutes les 10 min : ≤ 5 min')
  for (const id of ids) assert.equal(delay(id, '*/5 * * * *'), 0, '≤ 5 min : aucun décalage')
  for (const id of ids) assert.equal(delay(id, '* * * * *'), 0)
  assert.ok(new Set(hourly).size > 12, 'étalé selon l’identifiant')
  assert.deepEqual(ids.map((id) => delay(id, '0 * * * *')), hourly, 'déterministe')
  // Même fraction pour un même identifiant, quel que soit l'intervalle ; secondes entières.
  for (const id of ids.slice(0, 5)) assert.ok(Math.abs(delay(id, '0 * * * *') / 6 - delay(id, '*/10 * * * *')) <= 1000)
  for (const d of hourly) assert.equal(d % 1000, 0)
  // Ponctuelles : avance seulement pile sur :00 ou :30, au plus 90 s, jamais avant la création.
  const early = (id, expr, createdAt = START) => {
    const p = scheduler.planFor({ id, cron: expr, prompt: 'x', recurring: false, createdAt }, START)
    return p.nominal - p.fireAt
  }
  const advances = ids.map((id) => early(id, '0 11 5 12 *'))
  for (const a of advances) assert.ok(a >= 0 && a <= 90 * 1000)
  assert.ok(advances.some((a) => a > 0))
  for (const id of ids) assert.equal(early(id, '30 11 5 12 *') <= 90 * 1000, true)
  for (const id of ids) assert.equal(early(id, '15 11 5 12 *'), 0, 'ni :00 ni :30 : à l’heure')
  for (const id of ids) assert.ok(early(id, '3 10 5 12 *', START) <= 60 * 1000, 'jamais avant la création')
})

test('exécution : horloge factice et faux réveil — prompt enfilé (clé, texte, affichage), lastFiredAt, prochaine échéance, sans rattrapage', async () => {
  const h = harness()
  const s = newSession()
  const long = `Vérifie le déploiement ${'et les journaux '.repeat(30)}`
  const job = scheduler.createJob(s.id, { cron: '*/10 * * * *', prompt: long })
  assert.deepEqual(await scheduler.runDue(s.id), { fired: [], loop: false, enabled: true }, 'rien avant l’échéance')
  assert.equal(h.queued.length, 0)
  // La minuterie se déclenche à l'heure prévue.
  h.clock = job.nextRun
  h.timer().fn()
  await tick()
  assert.equal(h.queued.length, 1)
  const q = h.queued[0]
  assert.equal(q.kind, 'scheduled')
  assert.equal(q.key, `cron:${job.id}`)
  assert.ok(q.text.startsWith(long.trim()))
  assert.match(q.text, /<system-reminder>\nThis prompt was scheduled with CronCreate \(job [0-9a-f]{8}: every 10 minutes, cron "\*\/10 \* \* \* \*"\) and started automatically; the user may not be watching\./)
  assert.match(q.text, new RegExp(`To stop it, call CronDelete with id "${job.id}"\\.\\n</system-reminder>$`))
  assert.match(q.text, /It runs again \w{3} 2026-12-05 10:2\d \(in \d+ min\)/)
  assert.ok(q.display.startsWith('⏰ Vérifie le déploiement'))
  assert.equal(q.display.length, 2 + 200, '⏰ + prompt raccourci à 200 caractères')
  assert.ok(q.display.endsWith('…'))
  assert.equal(stateOf(s.id).crons[0].lastFiredAt, job.nextRun)
  const after = scheduler.listJobs(s.id)[0]
  assert.ok(after.nextRun > h.clock && after.nextRun <= local(2026, 12, 5, 10, 25))
  assert.equal(after.lastFiredAt, job.nextRun)
  assert.equal(h.crons(s.id).at(-1).jobs[0].nextRun, after.nextRun, 'liste rediffusée à l’exécution')
  assert.equal(scheduler.timerAt(s.id), after.nextRun, 'réarmée')
  // Serveur « endormi » 3 heures : une seule exécution, pas de rattrapage, prochaine dans le futur.
  h.clock += 3 * HOUR
  const r = await scheduler.runDue(s.id)
  assert.deepEqual(r.fired, [job.id])
  assert.equal(h.queued.length, 2)
  const next = scheduler.listJobs(s.id)[0].nextRun
  assert.ok(next > h.clock && next <= h.clock + 15 * MIN)
  assert.deepEqual((await scheduler.runDue(s.id)).fired, [], 'rien de plus')
})

test('ponctuelle : exécutée une fois puis supprimée ; la minuterie se désarme', async () => {
  const h = harness()
  const s = newSession()
  const job = scheduler.createJob(s.id, { cron: '0 11 5 12 *', prompt: 'Relance les tests', recurring: false })
  assert.ok(job.nextRun <= local(2026, 12, 5, 11) && job.nextRun >= local(2026, 12, 5, 11) - 90 * 1000)
  h.clock = job.nextRun
  const r = await scheduler.runDue(s.id)
  assert.deepEqual(r.fired, [job.id])
  assert.match(h.queued[0].text, /This was a one-shot job: it has been deleted\./)
  assert.match(h.queued[0].text, /job [0-9a-f]{8}: one-shot/)
  assert.equal(stateOf(s.id).crons, undefined, 'liste vide : clé retirée')
  assert.deepEqual(h.crons(s.id).at(-1).jobs, [])
  assert.equal(scheduler.timerAt(s.id), null)
  h.clock += DAY
  assert.deepEqual((await scheduler.runDue(s.id)).fired, [])
})

test('expiration : une récurrente s’exécute une dernière fois après 30 jours, puis se supprime', async () => {
  const h = harness()
  const s = newSession()
  const job = scheduler.createJob(s.id, { cron: '0 * * * *', prompt: 'Rapport horaire' })
  // 30 jours et 10 minutes plus tard (minuterie en retard) : une exécution, pas la dernière…
  h.clock = START + 30 * DAY + 10 * MIN
  assert.deepEqual((await scheduler.runDue(s.id)).fired, [job.id])
  assert.doesNotMatch(h.queued[0].text, /last run/)
  const pending = scheduler.listJobs(s.id)[0]
  assert.ok(pending.nextRun >= job.expiresAt, 'la suivante tombe après l’expiration')
  // … la suivante est la dernière.
  h.clock = pending.nextRun
  assert.deepEqual((await scheduler.runDue(s.id)).fired, [job.id])
  assert.match(h.queued[1].text, /This was the last run: recurring jobs expire 30 days after creation, so job [0-9a-f]{8} has been deleted\./)
  assert.deepEqual(scheduler.listJobs(s.id), [])
  assert.equal(stateOf(s.id).crons, undefined)
})

test('init : recharge depuis la base, retire ponctuelles passées, récurrentes expirées, cron invalide et réveil manqué, réarme', () => {
  const h = harness()
  const s = newSession()
  // Identifiant dont l'occurrence de 10 h (passée de 2 min) tombe encore dans sa fenêtre de retard.
  const probe = (id) => scheduler.planFor({ id, cron: '0 10 * * *', prompt: 'x', recurring: true, createdAt: START - 2 * DAY }, START - HOUR)
  let inWindow = null
  for (let i = 0; i < 200 && !inWindow; i++) {
    const id = `f${String(i).padStart(7, '0')}`
    if (probe(id).fireAt - local(2026, 12, 5, 10) > 5 * MIN) inWindow = id
  }
  assert.ok(inWindow)
  const jobs = [
    { id: 'aaaaaaaa', cron: '0 12 5 12 *', prompt: 'ponctuelle à venir', recurring: false, createdAt: START - HOUR },
    { id: 'bbbbbbbb', cron: '0 9 5 12 *', prompt: 'ponctuelle passée', recurring: false, createdAt: START - 2 * HOUR },
    { id: 'cccccccc', cron: '*/5 * * * *', prompt: 'expirée', recurring: true, createdAt: START - 31 * DAY, expiresAt: START - DAY },
    { id: 'dddddddd', cron: '0 * * * *', prompt: 'horaire', recurring: true, createdAt: START - DAY, expiresAt: START + 29 * DAY },
    { id: 'eeeeeeee', cron: 'pas un cron', prompt: 'invalide', recurring: true, createdAt: START },
    { id: inWindow, cron: '0 10 * * *', prompt: 'quotidienne', recurring: true, createdAt: START - 2 * DAY, expiresAt: START + 28 * DAY, lastFiredAt: START - DAY },
  ]
  sessions.updateSessionState(s.id, { crons: jobs, loop: { prompt: 'boucle', reason: 'build', wakeAt: START - MIN, startedAt: START - HOUR } })
  const summary = scheduler.init()
  assert.ok(summary.removed >= 3)
  const st = stateOf(s.id)
  assert.deepEqual(st.crons.map((j) => j.id), ['aaaaaaaa', 'dddddddd', inWindow])
  assert.equal(st.loop.wakeAt, undefined, 'réveil manqué : pas de rattrapage')
  assert.equal(st.loop.prompt, 'boucle')
  const list = scheduler.listJobs(s.id)
  const byId = Object.fromEntries(list.map((j) => [j.id, j]))
  assert.equal(byId[inWindow].nextRun, probe(inWindow).fireAt, 'occurrence encore dans sa fenêtre : gardée pour aujourd’hui')
  assert.ok(byId.dddddddd.nextRun >= local(2026, 12, 5, 11))
  assert.ok(byId.aaaaaaaa.nextRun <= local(2026, 12, 5, 12))
  assert.equal(scheduler.timerAt(s.id), Math.min(...list.map((j) => j.nextRun)))
  assert.ok(h.active().some((t) => t.at === scheduler.timerAt(s.id)))
  // Idempotent : un second init ne retire plus rien pour cette session.
  scheduler.init()
  assert.deepEqual(stateOf(s.id).crons.map((j) => j.id), ['aaaaaaaa', 'dddddddd', inWindow])
})

test('minuterie : bornée à 2^31−1 ms puis réarmée ; session supprimée → désarmée ; forget()', async () => {
  const h = harness()
  const s = newSession()
  const far = scheduler.createJob(s.id, { cron: '0 9 1 6 *', prompt: 'Rappel de juin', recurring: false })
  assert.ok(far.nextRun - START > scheduler.MAX_TIMER_MS)
  assert.equal(h.timer().ms, scheduler.MAX_TIMER_MS)
  h.clock += scheduler.MAX_TIMER_MS
  h.timer().fn()
  await tick()
  assert.equal(h.queued.length, 0, 'pas encore l’heure')
  const farTimer = h.timer()
  assert.equal(farTimer.ms, Math.min(scheduler.MAX_TIMER_MS, far.nextRun - h.clock), 'réarmée vers la même échéance')
  assert.equal(farTimer.unrefed, true)
  assert.equal(scheduler.timerAt(s.id), far.nextRun)
  // Session supprimée : la minuterie se déclenche, ne fait rien et se désarme.
  const gone = newSession()
  const job = scheduler.createJob(gone.id, { cron: '*/5 * * * *', prompt: 'x' })
  sessions.deleteSession(gone.id)
  h.clock = job.nextRun
  h.timers.find((t) => !t.cleared && t.at === job.nextRun).fn()
  await tick()
  assert.equal(h.queued.length, 0)
  assert.equal(scheduler.timerAt(gone.id), null)
  // forget() : désarme tout de suite.
  assert.equal(farTimer.cleared, false)
  scheduler.forget(s.id)
  assert.equal(farTimer.cleared, true)
  assert.equal(scheduler.timerAt(s.id), null)
})

test('réglage code.cron désactivé : rien n’est enfilé, la ponctuelle manquée disparaît, la récurrente avance', async () => {
  const h = harness()
  h.settings = { code: { cron: false } }
  const s = newSession()
  const once = scheduler.createJob(s.id, { cron: '15 10 5 12 *', prompt: 'ponctuelle', recurring: false })
  const rec = scheduler.createJob(s.id, { cron: '*/5 * * * *', prompt: 'récurrente' })
  h.clock = local(2026, 12, 5, 10, 15)
  const r = await scheduler.runDue(s.id)
  assert.equal(r.enabled, false)
  assert.deepEqual(r.fired.sort(), [once.id, rec.id].sort())
  assert.equal(h.queued.length, 0)
  const st = stateOf(s.id).crons
  assert.deepEqual(st.map((j) => j.id), [rec.id])
  assert.equal(st[0].lastFiredAt, undefined, 'non exécutée')
  assert.equal(scheduler.listJobs(s.id)[0].nextRun, local(2026, 12, 5, 10, 20), 'strictement après l’instant du traitement')
  assert.equal(scheduler.timerAt(s.id), local(2026, 12, 5, 10, 20))
})

test('vrai module wake : demande en file (kind, clé, affichage), dédoublonnée par clé, annulée par CronDelete', async () => {
  const h = harness()
  const wake = require('../utils/code/wake')
  scheduler.setDeps({ wake })
  const s = newSession()
  const job = scheduler.createJob(s.id, { cron: '*/5 * * * *', prompt: 'Vérifie la file' })
  h.clock = job.nextRun
  await scheduler.runDue(s.id)
  h.clock += 5 * MIN
  await scheduler.runDue(s.id)
  const pending = wake.pendingPrompts(s.id)
  assert.equal(pending.length, 1, 'une seule demande en attente pour la tâche')
  assert.equal(pending[0].kind, 'scheduled')
  assert.equal(pending[0].key, `cron:${job.id}`)
  assert.equal(pending[0].display, '⏰ Vérifie la file')
  scheduler.deleteJob(s.id, job.id)
  assert.deepEqual(wake.pendingPrompts(s.id), [])
  wake.forget(s.id)
})

test('prompt commande (« /review … ») développé à chaque exécution', async () => {
  const seen = []
  const h = harness({ commandsDep: { resolveInput: async (text, ctx) => { seen.push({ text, root: ctx.root, session: ctx.session?.id }); return { type: 'prompt', text: `DÉVELOPPÉ(${text})`, kind: 'command' } } } })
  const s = newSession()
  const job = scheduler.createJob(s.id, { cron: '*/5 * * * *', prompt: '/review main' })
  h.clock = job.nextRun
  await scheduler.runDue(s.id)
  assert.deepEqual(seen, [{ text: '/review main', root: testDir, session: s.id }])
  assert.ok(h.queued[0].text.startsWith('DÉVELOPPÉ(/review main)\n\n<system-reminder>'))
  assert.equal(h.queued[0].display, '⏰ /review main')
})

test('ScheduleWakeup (planificateur) : délai borné, réveil persistant rechargé par init, exécution, remplacement, arrêt, refus après /loop stop', async () => {
  const h = harness()
  const s = newSession()
  const r = scheduler.scheduleWakeup(s.id, { delaySeconds: 10, prompt: 'Surveille le build', reason: 'build en cours' })
  assert.equal(r.delaySeconds, 60)
  assert.equal(r.clamped, true)
  assert.equal(r.wakeAt, START + 60 * 1000)
  assert.equal(scheduler.scheduleWakeup(s.id, { delaySeconds: 99999, prompt: 'Surveille le build' }).delaySeconds, 3600)
  assert.throws(() => scheduler.scheduleWakeup(s.id, { delaySeconds: 'bientôt', prompt: 'x' }), /delaySeconds must be a number/)
  const again = scheduler.scheduleWakeup(s.id, { delaySeconds: 300, prompt: 'Surveille le build', reason: 'build en cours' })
  assert.equal(again.previous, START + 3600 * 1000, 'remplace le réveil en attente')
  assert.equal(stateOf(s.id).loop.wakeAt, START + 300 * 1000)
  assert.equal(scheduler.timerAt(s.id), START + 300 * 1000)
  // Rechargé au démarrage.
  scheduler.init()
  assert.equal(scheduler.timerAt(s.id), START + 300 * 1000)
  assert.equal(scheduler.pendingWakeup(s.id).reason, 'build en cours')
  h.clock = START + 300 * 1000
  const fired = await scheduler.runDue(s.id)
  assert.equal(fired.loop, true)
  const q = h.queued.at(-1)
  assert.equal(q.key, 'loop')
  assert.equal(q.kind, 'scheduled')
  assert.equal(q.display, '⏰ Surveille le build')
  assert.match(q.text, /^Surveille le build\n\n<system-reminder>\nSelf-paced \/loop iteration: you scheduled this wakeup with ScheduleWakeup \(reason: build en cours\)\./)
  assert.match(q.text, /call ScheduleWakeup again with the same prompt/)
  assert.equal(stateOf(s.id).loop.wakeAt, undefined)
  assert.equal(stateOf(s.id).loop.lastWakeAt, h.clock)
  assert.equal(scheduler.pendingWakeup(s.id), null)
  // Programmer l'itération suivante annule une itération déjà en file (doublon).
  scheduler.scheduleWakeup(s.id, { delaySeconds: 120, prompt: 'Surveille le build' })
  assert.equal(h.queued.filter((p) => p.key === 'loop').length, 0)
  // Arrêt.
  h.queued.push({ sessionId: s.id, key: 'loop', text: 'x' })
  const stop = scheduler.scheduleWakeup(s.id, { stop: true })
  assert.deepEqual(stop, { stopped: true, cancelled: true })
  assert.deepEqual(stateOf(s.id).loop, { stoppedAt: h.clock })
  assert.equal(h.queued.length, 0)
  assert.equal(scheduler.timerAt(s.id), null)
  // Arrêtée pendant ce tour : refus ; tour postérieur : accepté.
  assert.deepEqual(scheduler.scheduleWakeup(s.id, { delaySeconds: 120, prompt: 'p', turnStartedAt: h.clock - 1000 }), { refused: true, stoppedAt: h.clock })
  assert.equal(scheduler.scheduleWakeup(s.id, { delaySeconds: 120, prompt: 'p', turnStartedAt: h.clock + 1000 }).delaySeconds, 120)
  assert.equal(stateOf(s.id).loop.stoppedAt, undefined)
})

// --- /loop et /crons -----------------------------------------------------------------------------

const loopCmd = () => scheduler.commands().find((c) => c.name === 'loop')
const cronsCmd = () => scheduler.commands().find((c) => c.name === 'crons')

test('/loop : intervalles convertis en cron, arrondis au plus proche exprimable', () => {
  harness()
  const table = {
    '30s': ['* * * * *', true],
    '1m': ['* * * * *', false],
    '5m': ['*/5 * * * *', false],
    '7m': ['*/6 * * * *', true],
    '45min': ['0 * * * *', true],
    '90m': ['0 */2 * * *', true],
    '2h': ['0 */2 * * *', false],
    '5h': ['0 */6 * * *', true],
    '12h': ['0 */12 * * *', false],
    '1d': ['0 0 * * *', false],
    '1j': ['0 0 * * *', false],
    '3d': ['0 0 * * *', true],
    '1w': [`0 0 * * ${new Date(START).getDay()}`, false],
    '30d': [`0 0 * * ${new Date(START).getDay()}`, true],
  }
  for (const [text, [expr, rounded]] of Object.entries(table)) {
    const conv = scheduler.intervalToCron(scheduler.parseInterval(text))
    assert.equal(conv.cron, expr, text)
    assert.equal(conv.rounded, rounded, text)
  }
  assert.equal(scheduler.intervalToCron(300).label, '5 minutes')
  assert.equal(scheduler.intervalToCron(7200).label, '2 heures')
  assert.equal(scheduler.parseInterval('vérifie'), null)
  const split = (t) => { const r = scheduler.splitLoopArgs(t); return [r.seconds, r.prompt] }
  assert.deepEqual(split('5m vérifie le build'), [300, 'vérifie le build'])
  assert.deepEqual(split('5 min vérifie le build'), [300, 'vérifie le build'])
  assert.deepEqual(split('vérifie le build toutes les 2 heures'), [7200, 'vérifie le build'])
  assert.deepEqual(split('check the deploy every 15 minutes'), [900, 'check the deploy'])
  assert.deepEqual(split('vérifie la file chaque jour'), [86400, 'vérifie la file'])
  assert.deepEqual(split('check every hour'), [3600, 'check'])
  assert.deepEqual(split('vérifie le build'), [null, 'vérifie le build'])
  assert.deepEqual(split('5m'), [300, ''])
})

test('/loop avec intervalle : tâche récurrente (loop) créée, prompt immédiat avec rappel, arrondi signalé', async () => {
  const h = harness()
  const s = newSession()
  const ctx = { root: testDir, session: s, settings: settingsWith() }
  const r = await commands.resolveInput('/loop 5m vérifie le build', ctx)
  assert.equal(r.type, 'prompt')
  assert.equal(r.kind, 'command')
  assert.equal(r.display, '/loop 5m vérifie le build')
  assert.deepEqual(r.loadTools, ['CronDelete'])
  const [job] = stateOf(s.id).crons
  assert.equal(job.cron, '*/5 * * * *')
  assert.equal(job.prompt, 'vérifie le build')
  assert.equal(job.loop, true)
  assert.equal(job.recurring, true)
  assert.ok(r.text.startsWith('vérifie le build\n\n<system-reminder>\nThe user started a recurring loop with /loop: this prompt now runs every 5 minutes'))
  assert.match(r.text, new RegExp(`job ${job.id}`))
  assert.match(r.text, new RegExp(`the user types /loop stop \\(or you call CronDelete with id "${job.id}"\\)`))
  assert.doesNotMatch(r.text, /rounded/)
  assert.equal(h.crons(s.id).at(-1).jobs[0].loop, true)
  // Arrondi : rappel au modèle et avis à l'interface.
  const r7 = await loopCmd().resolve('7m relance les tests', ctx)
  assert.match(r7.text, /The requested interval \(7m\) cannot be expressed exactly with cron, so it was rounded to every 6 minutes: mention it to the user\./)
  assert.ok(h.events.some((e) => e.type === 'notice' && /l’intervalle 7m n’est pas exprimable exactement en cron ; arrondi à 6 minutes/.test(e.text)))
  // Intervalle en fin de prompt ; commande comme prompt (développée maintenant, gardée brute).
  const rt = await loopCmd().resolve('surveille la CI toutes les 2 heures', ctx)
  assert.equal(rt.display, '/loop surveille la CI toutes les 2 heures')
  const rv = await loopCmd().resolve('30m /review', ctx)
  assert.ok(rv.text.startsWith(commands.REVIEW_PROMPT.slice(0, 40)))
  const crons = stateOf(s.id).crons
  assert.deepEqual(crons.map((j) => j.cron), ['*/5 * * * *', '*/6 * * * *', '0 */2 * * *', '*/30 * * * *'])
  assert.equal(crons[3].prompt, '/review')
})

test('/loop : refus sans effet (sans session, session Claude Code, tour en cours, réglage désactivé, prompt absent, /loop imbriqué, commande d’information)', async () => {
  const h = harness()
  const s = newSession()
  const ctx = { root: testDir, session: s, settings: settingsWith() }
  assert.equal((await loopCmd().resolve('5m x', {})).type, 'error')
  assert.match((await loopCmd().resolve('5m x', {})).message, /demande une session/)
  const claude = newSession({ engine: 'claude-code' })
  assert.equal((await loopCmd().resolve('5m x', { session: claude })).type, 'error', 'transmis tel quel à Claude Code')
  h.busy = true
  assert.match((await loopCmd().resolve('5m x', ctx)).message, /Un tour est en cours/)
  h.busy = false
  assert.match((await loopCmd().resolve('5m x', { ...ctx, settings: settingsWith({ cron: false }) })).message, /désactivées/)
  assert.match((await loopCmd().resolve('5m', ctx)).message, /Indiquez le prompt à répéter/)
  assert.match((await loopCmd().resolve('5m /loop 2m x', ctx)).message, /ne peut pas répéter \/loop/)
  assert.match((await loopCmd().resolve('5m /status', ctx)).message, /qu’un prompt ou une commande qui produit un prompt/)
  assert.equal(stateOf(s.id).crons, undefined, 'aucune tâche créée')
  const usage = await loopCmd().resolve('', ctx)
  assert.equal(usage.type, 'info')
  assert.match(usage.markdown, /`\/loop 5m <prompt>`/)
  assert.match(usage.markdown, /Aucune boucle active/)
})

test('/loop sans intervalle : boucle auto-cadencée, ScheduleWakeup préchargé et consigne complète', async () => {
  harness()
  const s = newSession()
  sessions.updateSessionState(s.id, { loop: { stoppedAt: START - 1 } })
  const r = await loopCmd().resolve('surveille le déploiement', { root: testDir, session: s, settings: settingsWith() })
  assert.equal(r.type, 'prompt')
  assert.deepEqual(r.loadTools, ['ScheduleWakeup'])
  assert.equal(r.display, '/loop surveille le déploiement')
  assert.ok(r.text.startsWith('surveille le déploiement\n\n<system-reminder>\nThe user started a self-paced loop with /loop'))
  assert.match(r.text, /At the end of EVERY iteration, call ScheduleWakeup with:\n- prompt: "surveille le déploiement" \(the same prompt, verbatim\)/)
  assert.match(r.text, /call ScheduleWakeup with stop: true instead/)
  assert.deepEqual(stateOf(s.id).loop, { prompt: 'surveille le déploiement', startedAt: START }, 'nouvelle boucle : ancien arrêt oublié')
  assert.equal(stateOf(s.id).crons, undefined)
})

test('/loop stop : supprime les tâches de /loop et le réveil en attente, garde les autres tâches', async () => {
  const h = harness()
  const s = newSession()
  const ctx = { root: testDir, session: s, settings: settingsWith() }
  const keep = scheduler.createJob(s.id, { cron: '0 9 * * *', prompt: 'tâche CronCreate' })
  await loopCmd().resolve('5m boucle A', ctx)
  const loopJob = stateOf(s.id).crons.find((j) => j.loop)
  scheduler.scheduleWakeup(s.id, { delaySeconds: 600, prompt: 'boucle B', reason: 'attente' })
  h.queued.push({ sessionId: s.id, key: `cron:${loopJob.id}`, text: 'en file' }, { sessionId: s.id, key: `cron:${keep.id}`, text: 'garde' })
  h.busy = true
  const r = await loopCmd().resolve('stop', ctx)
  assert.equal(r.type, 'info')
  assert.match(r.markdown, /\*\*Boucle arrêtée\*\*/)
  assert.match(r.markdown, new RegExp(`tâche \`${loopJob.id}\` supprimée \\(toutes les 5 minutes\\)`))
  assert.match(r.markdown, /itération prévue .* annulée : boucle B/)
  assert.match(r.markdown, /L’itération en cours se termine normalement/)
  assert.deepEqual(stateOf(s.id).crons.map((j) => j.id), [keep.id])
  assert.deepEqual(stateOf(s.id).loop, { stoppedAt: START })
  assert.deepEqual(h.queued.map((p) => p.key), [`cron:${keep.id}`], 'seules les itérations de boucle en file sont annulées')
  assert.equal(scheduler.pendingWakeup(s.id), null)
  h.busy = false
  for (const word of ['off', 'arrêt']) assert.match((await loopCmd().resolve(word, ctx)).markdown, /Aucune boucle active/)
})

test('/crons : tableau des tâches, suppression, vidage, alias, liste des commandes', async () => {
  harness()
  const s = newSession()
  const ctx = { root: testDir, session: s, settings: settingsWith() }
  assert.match((await commands.resolveInput('/crons', ctx)).markdown, /Aucune tâche planifiée dans cette session/)
  const a = scheduler.createJob(s.id, { cron: '30 18 * * 1-5', prompt: 'Résumé | du jour' })
  const b = scheduler.createJob(s.id, { cron: '*/5 * * * *', prompt: 'Vérifie', loop: true })
  scheduler.scheduleWakeup(s.id, { delaySeconds: 900, prompt: 'boucle', reason: 'déploiement' })
  const md = (await commands.resolveInput('/crons', ctx)).markdown
  assert.match(md, /\*\*Tâches planifiées\*\* \(2 \/ 50\)/)
  assert.match(md, /\| ID \| Fréquence \| Prochaine exécution \| Prompt \|/)
  assert.match(md, new RegExp(`\\| \`${a.id}\` \\| du lundi au vendredi à 18 h 30 \\| lun\\. 7 déc\\. 18:\\d\\d \\| Résumé \\\\\\| du jour \\|`))
  assert.match(md, new RegExp(`\\| \`${b.id}\` \\| toutes les 5 minutes \\(/loop\\) \\| sam\\. 5 déc\\. 10:05 \\| Vérifie \\|`))
  assert.match(md, /\*\*Boucle auto-cadencée\*\* : prochaine itération sam\. 5 déc\. 10:17 \(déploiement\)/)
  assert.match((await cronsCmd().resolve('', { ...ctx, settings: settingsWith({ cron: false }) })).markdown, /désactivées dans les réglages/)
  assert.match((await commands.resolveInput(`/crons delete ${a.id.toUpperCase()}`, ctx)).markdown, new RegExp(`Tâche \`${a.id}\` supprimée`))
  assert.match((await commands.resolveInput('/crons delete zzzzzzzz', ctx)).message, /Aucune tâche planifiée « zzzzzzzz »/)
  assert.match((await commands.resolveInput('/schedules clear', ctx)).markdown, /1 tâche planifiée supprimée/)
  assert.equal(stateOf(s.id).crons, undefined)
  assert.equal((await cronsCmd().resolve('', {})).type, 'error')
  const listed = commands.listCommands(testDir).filter((c) => c.name === 'loop' || c.name === 'crons')
  assert.deepEqual(listed.map((c) => c.name).sort(), ['crons', 'loop'])
  assert.ok(listed.every((c) => c.description && c.argumentHint))
})

// --- Outils --------------------------------------------------------------------------------------

test('outils via buildToolset : présents, différés, réservés à l’agent principal, retirés si code.cron vaut false', () => {
  const names = ['CronCreate', 'CronDelete', 'CronList', 'ScheduleWakeup']
  const set = tools()
  for (const n of names) {
    const t = set.byName[n]
    assert.ok(t, n)
    assert.equal(t.kind, 'meta')
    assert.equal(t.readOnly, true)
    assert.equal(t.mainOnly, true)
    assert.equal(t.deferred, true)
    assert.ok(t.label && t.searchHint)
    assert.ok(set.deferred.includes(n), `${n} différé`)
    assert.ok(!set.definitions.some((d) => d.function.name === n))
  }
  assert.ok(set.byName.ToolSearch)
  assert.deepEqual(registry.searchTools(set.tools, 'select:CronCreate,ScheduleWakeup').map((t) => t.name), ['CronCreate', 'ScheduleWakeup'])
  assert.equal(registry.searchTools(set.tools, 'schedule recurring prompt')[0].name, 'CronCreate')
  const loaded = tools({}, { loaded: ['CronCreate'] })
  assert.ok(loaded.definitions.some((d) => d.function.name === 'CronCreate'))
  const sub = tools({}, { isSubagent: true })
  for (const n of names) assert.equal(sub.byName[n], undefined, `${n} absent des sous-agents`)
  const off = tools({ cron: false })
  for (const n of names) assert.equal(off.byName[n], undefined, `${n} absent si code.cron = false`)
  assert.equal(registry.resolveTool(set, 'schedule_wakeup').name, 'ScheduleWakeup')
  assert.equal(registry.resolveTool(set, 'create_cron').name, 'CronCreate')
})

test('outils : CronCreate / CronList / CronDelete de bout en bout (tolérances, sorties, display)', async () => {
  const h = harness()
  const s = newSession()
  const emitted = []
  const ctx = { sessionId: s.id, emit: (e) => emitted.push(e) }
  const r = await runTool('CronCreate', { schedule: '"0 9 * * 1-5"', task: 'Prépare le point du matin' }, ctx)
  const [job] = stateOf(s.id).crons
  assert.deepEqual(Object.keys(r.display).sort(), ['cron', 'id', 'nextRun', 'prompt', 'recurring', 'schedule'])
  assert.deepEqual(r.display, { id: job.id, cron: '0 9 * * 1-5', schedule: 'du lundi au vendredi à 9 h', prompt: 'Prépare le point du matin', recurring: true, nextRun: r.display.nextRun })
  assert.ok(r.display.nextRun >= local(2026, 12, 7, 9) && r.display.nextRun < local(2026, 12, 7, 9, 30))
  assert.match(r.output, new RegExp(`^Scheduled recurring job ${job.id}: on weekdays \\(Monday to Friday\\) at 09:00 \\(cron "0 9 \\* \\* 1-5", local time\\)\\.`))
  assert.match(r.output, /Next run: Mon 2026-12-07 09:\d\d \(in 4\d h/)
  assert.match(r.output, /expires Mon 2027-01-04 10:02 \(30 days\)/)
  assert.match(r.output, new RegExp(`To cancel it, call CronDelete with id "${job.id}"\\. Now tell the user what you scheduled and when`))
  assert.equal(emitted.at(-1).type, 'crons', 'diffusé par ctx.emit')
  assert.equal(h.crons(s.id).length, 0, 'pas de double diffusion')
  // Ponctuelle (« once ») et intervalle converti.
  const once = await runTool('CronCreate', { cron: '30 14 6 12 *', prompt: 'Rappelle la réunion', once: true }, ctx)
  assert.equal(once.display.recurring, false)
  assert.match(once.output, /^Scheduled one-shot job [0-9a-f]{8} for Sun 2026-12-06 14:(28|29|30) \(in \d+ h/)
  assert.match(once.output, /It runs once, then deletes itself\./)
  const conv = await runTool('CronCreate', { cron: 'every 7 minutes', prompt: 'Sonde', recurring: 'yes' }, ctx)
  assert.equal(conv.display.cron, '*/6 * * * *')
  assert.match(conv.output, /The interval "every 7 minutes" was converted to the cron expression "\*\/6 \* \* \* \*" \(rounded to every 6 minutes/)
  const far = await runTool('CronCreate', { cron: '0 9 1 3 *', prompt: 'Bilan annuel', recurring: false }, ctx)
  assert.match(far.output, /more than a month away/)
  await assert.rejects(runTool('CronCreate', { cron: '0 9 * * MON', prompt: 'x' }, ctx), /names are not supported/)
  await assert.rejects(runTool('CronCreate', { cron: '0 9 * * *' }, ctx), /InputValidationError: CronCreate[\s\S]*prompt/)
  await assert.rejects(runTool('CronCreate', { cron: '0 9 * * *', prompt: 'x' }, {}), /need a saved Hector Code session/)
  // CronList.
  const list = await runTool('CronList', {}, ctx)
  assert.equal(list.display.jobs.length, 4)
  assert.match(list.output, /^Scheduled jobs in this session \(4\/50\), soonest first:/)
  assert.match(list.output, new RegExp(`- ${job.id} — cron "0 9 \\* \\* 1-5" \\(on weekdays \\(Monday to Friday\\) at 09:00, recurring, expires .*\\); next run Mon 2026-12-07 09:\\d\\d .*: Prépare le point du matin`))
  assert.match(list.output, /one-shot\); next run Sun 2026-12-06/)
  // CronDelete : inconnue puis connue (identifiant tolérant).
  const missing = await runTool('CronDelete', { id: 'zzzzzzzz' }, ctx)
  assert.equal(missing.isError, true)
  assert.deepEqual(missing.display, { id: 'zzzzzzzz', deleted: false })
  assert.match(missing.output, /No scheduled job with ID "zzzzzzzz" in this session\. Existing IDs: /)
  h.queued.push({ sessionId: s.id, key: `cron:${job.id}`, text: 'en file' })
  const del = await runTool('CronDelete', { job_id: ` "${job.id.toUpperCase()}" ` }, ctx)
  assert.deepEqual(del.display, { id: job.id, deleted: true })
  assert.match(del.output, new RegExp(`^Deleted scheduled job ${job.id} \\(on weekdays \\(Monday to Friday\\) at 09:00\\): Prépare le point du matin\\. It will not run again\\.`))
  assert.equal(h.queued.length, 0, 'exécution en file annulée')
  assert.equal(emitted.at(-1).jobs.length, 3)
  const empty = await runTool('CronList', {}, { sessionId: newSession().id })
  assert.match(empty.output, /^No scheduled jobs in this session\. Create one with CronCreate\./)
  assert.deepEqual(empty.display, { jobs: [] })
})

test('outils : ScheduleWakeup (délai toléré et borné, remplacement, arrêt, refus après /loop stop pendant le tour)', async () => {
  const h = harness()
  const s = newSession()
  const ctx = { sessionId: s.id }
  const r = await runTool('ScheduleWakeup', { delay: '5m', prompt: 'Surveille la CI', reason: 'pipeline en cours' }, ctx)
  assert.deepEqual(r.display, { delaySeconds: 300, wakeAt: START + 300 * 1000, reason: 'pipeline en cours', prompt: 'Surveille la CI' })
  assert.match(r.output, /^Next iteration scheduled for Sat 2026-12-05 10:07:00 \(in 5 min\), reason: pipeline en cours\./)
  assert.match(r.output, /End your reply now .* Do not sleep or poll\. To end the loop instead, call ScheduleWakeup with stop: true\./)
  const clamped = await runTool('ScheduleWakeup', { delaySeconds: 10, prompt: 'Surveille la CI' }, ctx)
  assert.equal(clamped.display.delaySeconds, 60)
  assert.match(clamped.output, /delaySeconds 10 was clamped to 60 \(allowed range: 60-3600\)\./)
  assert.match(clamped.output, /This replaces the wakeup that was pending for Sat 2026-12-05 10:07:00\./)
  const minutes = await runTool('ScheduleWakeup', { minutes: 20, prompt: 'Surveille la CI' }, ctx)
  assert.equal(minutes.display.delaySeconds, 1200)
  await assert.rejects(runTool('ScheduleWakeup', { prompt: 'x' }, ctx), /InputValidationError: ScheduleWakeup[\s\S]*delaySeconds/)
  const stop = await runTool('ScheduleWakeup', { done: true }, ctx)
  assert.deepEqual(stop.display, { delaySeconds: 0, wakeAt: null, reason: '', prompt: '', stopped: true })
  assert.match(stop.output, /^Loop stopped: the pending wakeup was cancelled and no further iteration is scheduled\./)
  assert.equal(scheduler.pendingWakeup(s.id), null)
  // L'utilisateur tape /loop stop pendant l'itération en cours : le réveil suivant est refusé.
  const turn = sessions.addMessage({ sessionId: s.id, role: 'user', kind: 'scheduled', content: 'Surveille la CI' })
  h.clock = turn.createdAt + 1000
  await loopCmd().resolve('stop', { session: s, settings: settingsWith() })
  const refused = await runTool('ScheduleWakeup', { delaySeconds: 300, prompt: 'Surveille la CI', reason: 'encore' }, { ...ctx, turnMessageId: turn.id })
  assert.equal(refused.display.stopped, true)
  assert.equal(refused.display.wakeAt, null)
  assert.match(refused.output, /^The user stopped this loop \(\/loop stop\) during this iteration: no wakeup was scheduled\./)
  assert.equal(scheduler.pendingWakeup(s.id), null)
})
