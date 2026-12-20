'use strict'

// Expressions cron à 5 champs de Hector Code (CronCreate, /loop), comme Claude Code :
// « minute heure jour-du-mois mois jour-de-la-semaine », en heure locale.
//
// - Syntaxe : `*`, valeurs, listes `1,15,30`, intervalles `1-5`, pas `*/15`, `1-10/2`, `5/15`
//   (= 5-59/15). Jour de semaine : 0 ou 7 = dimanche … 6 = samedi.
// - Refusé avec une erreur claire : noms (MON, JAN), L, W, ?, #, champ des secondes.
//   Les raccourcis @hourly, @daily, @weekly, @monthly, @yearly sont traduits.
// - Jour du mois ET jour de semaine contraints (aucun des deux ne couvre tout) : l'un ou
//   l'autre suffit (règle de cron). Sinon, seul le champ contraint compte.
// - Changements d'heure (calcul sur l'heure murale, puis conversion en instant) :
//   · heure sautée (passage à l'heure d'été) : une tâche à heure fixe (champ des heures
//     contraint) part à la fin du trou ; une tâche « toutes les N minutes » l'ignore ;
//   · heure répétée (passage à l'heure d'hiver) : une tâche à heure fixe ne part qu'une
//     fois ; une tâche périodique suit le temps réel (les deux passages comptent).

const FIELDS = [
  { key: 'minute', label: 'minute', min: 0, max: 59 },
  { key: 'hour', label: 'hour', min: 0, max: 23 },
  { key: 'dom', label: 'day-of-month', min: 1, max: 31 },
  { key: 'month', label: 'month', min: 1, max: 12 },
  { key: 'dow', label: 'day-of-week', min: 0, max: 7 },
]

const MACROS = {
  '@yearly': '0 0 1 1 *',
  '@annually': '0 0 1 1 *',
  '@monthly': '0 0 1 * *',
  '@weekly': '0 0 * * 0',
  '@daily': '0 0 * * *',
  '@midnight': '0 0 * * *',
  '@hourly': '0 * * * *',
}

const USAGE = 'Use 5 fields "minute hour day-of-month month day-of-week" in local time, e.g. "*/5 * * * *" (every 5 minutes), "0 9 * * 1-5" (weekdays at 09:00), "30 14 6 12 *" (December 6 at 14:30).'

// Recherche bornée : 8 ans couvrent un 29 février précis (2096 → 2104).
const MAX_DAYS = 8 * 366 + 2
// Lecture de l'heure murale avant `from` : une heure répétée peut être postérieure à `from`.
const LOOKBACK_MS = 3 * 3600 * 1000

function cronError(expr, detail) {
  return new Error(`Invalid cron expression "${expr}": ${detail}. ${USAGE}`)
}

/** Expression nettoyée : guillemets et accents graves autour retirés, espaces normalisés. */
function cleanExpression(expr) {
  let s = String(expr ?? '').trim()
  for (let i = 0; i < 2; i++) {
    const m = /^(["'`])([\s\S]*)\1$/.exec(s)
    if (m) s = m[2].trim()
  }
  return s.replace(/\s+/g, ' ')
}

function parseField(text, field, expr) {
  if (/[a-z]{2,}/i.test(text)) {
    throw cronError(expr, `names are not supported in the ${field.label} field ("${text}"): use numbers (months 1-12, days of week 0-6 with 0 or 7 = Sunday)`)
  }
  if (/[LW?#]/i.test(text)) {
    throw cronError(expr, `the special characters L, W, ? and # are not supported ("${text}" in the ${field.label} field): use numbers, *, lists (1,15), ranges (1-5) and steps (*/15)`)
  }
  const values = new Set()
  for (const part of text.split(',')) {
    if (!part) throw cronError(expr, `empty item in the list "${text}" (${field.label} field)`)
    const pieces = part.split('/')
    if (pieces.length > 2) throw cronError(expr, `"${part}" has more than one "/" (${field.label} field)`)
    const [range, stepText] = pieces
    let step = 1
    if (stepText !== undefined) {
      if (!/^\d+$/.test(stepText)) throw cronError(expr, `the step "/${stepText}" must be a positive whole number (${field.label} field)`)
      step = Number(stepText)
      if (step < 1 || step > field.max) throw cronError(expr, `the step "/${stepText}" must be between 1 and ${field.max} (${field.label} field)`)
    }
    let lo
    let hi
    // Jour de semaine : `*` couvre 0-6 (7 est un doublon de dimanche).
    const top = field.key === 'dow' ? 6 : field.max
    if (range === '*') {
      lo = field.min
      hi = top
    } else if (/^\d+$/.test(range)) {
      lo = Number(range)
      hi = stepText !== undefined ? top : lo
    } else if (/^\d+-\d+$/.test(range)) {
      ;[lo, hi] = range.split('-').map(Number)
      if (lo > hi) throw cronError(expr, `the range "${range}" is reversed (${field.label} field): write it in increasing order (wrap-around ranges are not supported, use a list instead)`)
    } else {
      throw cronError(expr, `"${part}" is not a valid ${field.label} value`)
    }
    for (const v of [lo, hi]) {
      if (v < field.min || v > field.max) throw cronError(expr, `${v} is out of range for the ${field.label} field (${field.min}-${field.max})`)
    }
    for (let v = lo; v <= hi; v += step) values.add(field.key === 'dow' && v === 7 ? 0 : v)
  }
  return [...values].sort((a, b) => a - b)
}

/**
 * Analyse une expression. Lève une Error (anglais, actionnable) si elle est invalide.
 * @returns {{ expr: string, minute: number[], hour: number[], dom: number[], month: number[], dow: number[],
 *            sets: { minute: Set, hour: Set, dom: Set, month: Set, dow: Set }, domRestricted: boolean, dowRestricted: boolean }}
 */
function parseCron(input) {
  if (input && typeof input === 'object' && Array.isArray(input.minute) && input.sets) return input
  const raw = cleanExpression(input)
  if (!raw) throw cronError(raw, 'the expression is empty')
  const expr = MACROS[raw.toLowerCase()] || raw
  if (expr.startsWith('@')) throw cronError(raw, `unknown shortcut "${raw}" (known: ${Object.keys(MACROS).join(', ')})`)
  const parts = expr.split(' ')
  if (parts.length !== 5) {
    const hint = parts.length === 6 ? ' (a seconds field is not supported)' : ''
    throw cronError(raw, `expected 5 fields (minute hour day-of-month month day-of-week), got ${parts.length}${hint}`)
  }
  const spec = { expr }
  FIELDS.forEach((field, i) => { spec[field.key] = parseField(parts[i], field, raw) })
  spec.sets = Object.fromEntries(FIELDS.map((f) => [f.key, new Set(spec[f.key])]))
  spec.domRestricted = spec.dom.length < 31
  spec.dowRestricted = spec.dow.length < 7
  return spec
}

/** Vrai si l'expression est valide. */
function isValidCron(expr) {
  try { parseCron(expr); return true } catch { return false }
}

// --- Prochaine échéance ------------------------------------------------------------------

function weekday(y, mo, d) {
  return new Date(Date.UTC(y, mo - 1, d)).getUTCDay()
}

function dayMatches(spec, y, mo, d) {
  if (!spec.sets.month.has(mo)) return false
  const domOk = spec.sets.dom.has(d)
  const dowOk = spec.sets.dow.has(weekday(y, mo, d))
  if (spec.domRestricted && spec.dowRestricted) return domOk || dowOk
  if (spec.domRestricted) return domOk
  if (spec.dowRestricted) return dowOk
  return true
}

/** Heure murale comparable (AAAAMMJJHHMM). */
function wallKey(y, mo, d, h, m) {
  return (((y * 100 + mo) * 100 + d) * 100 + h) * 100 + m
}

function wallOf(t) {
  const x = new Date(t)
  return wallKey(x.getFullYear(), x.getMonth() + 1, x.getDate(), x.getHours(), x.getMinutes())
}

/** Instant de la fin d'un trou (heure d'été) : premier instant dont l'heure murale dépasse `key`. */
function gapEnd(t, key) {
  let candidate = t
  for (let i = 0; i < 240; i++) {
    const prev = candidate - 60000
    if (wallOf(prev) > key) candidate = prev
    else break
  }
  return candidate
}

/**
 * Prochaine échéance strictement après `from` (ms), en heure locale ; null si l'expression
 * ne correspond à aucune date dans les 8 ans qui viennent (ex. 30 février).
 */
function nextRun(expr, from = Date.now()) {
  const spec = parseCron(expr)
  let fromMs = Number(from)
  if (!Number.isFinite(fromMs)) fromMs = Date.now()
  const hourFixed = spec.hour.length < 24
  const start = new Date(fromMs - LOOKBACK_MS)
  let y = start.getFullYear()
  let mo = start.getMonth() + 1
  let d = start.getDate()
  let firstMinute = start.getHours() * 60 + start.getMinutes()
  // Second passage d'une heure répétée : candidat retenu en attendant de voir si un premier
  // passage plus tôt (en temps réel) existe pour une heure murale suivante.
  let best = null
  for (let i = 0; i < MAX_DAYS; i++) {
    if (dayMatches(spec, y, mo, d)) {
      for (const h of spec.hour) {
        if (h * 60 + 59 < firstMinute) continue
        for (const m of spec.minute) {
          if (h * 60 + m < firstMinute) continue
          const key = wallKey(y, mo, d, h, m)
          const t = new Date(y, mo - 1, d, h, m).getTime()
          const exists = wallOf(t) === key
          let first = null
          if (exists) first = t
          else if (hourFixed) first = gapEnd(t, key)
          if (first !== null && first > fromMs) return best !== null && best < first ? best : first
          if (exists && !hourFixed && best === null) {
            for (const k of [30, 60, 120]) {
              const second = t + k * 60000
              if (second > fromMs && wallOf(second) === key) { best = second; break }
            }
          }
        }
      }
    }
    firstMinute = 0
    const next = new Date(Date.UTC(y, mo - 1, d + 1))
    y = next.getUTCFullYear()
    mo = next.getUTCMonth() + 1
    d = next.getUTCDate()
  }
  return best
}

// --- Description en clair ----------------------------------------------------------------

const DAYS_FR = ['dimanche', 'lundi', 'mardi', 'mercredi', 'jeudi', 'vendredi', 'samedi']
const MONTHS_FR = ['janvier', 'février', 'mars', 'avril', 'mai', 'juin', 'juillet', 'août', 'septembre', 'octobre', 'novembre', 'décembre']
const DAYS_EN = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday']
const MONTHS_EN = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December']

/** Pas régulier depuis le minimum (`*\/N`) : N, sinon null. */
function stepOf(values, min, max) {
  if (values.length < 2 || values[0] !== min) return null
  const s = values[1] - values[0]
  for (let i = 1; i < values.length; i++) if (values[i] - values[i - 1] !== s) return null
  return values[values.length - 1] + s > max ? s : null
}

function contiguous(values) {
  for (let i = 1; i < values.length; i++) if (values[i] !== values[i - 1] + 1) return false
  return values.length > 1
}

function analyze(spec) {
  const field = (values, min, max, size) => ({
    values,
    all: values.length === size,
    single: values.length === 1 ? values[0] : null,
    step: values.length === size ? null : stepOf(values, min, max),
    range: values.length < size && contiguous(values) ? [values[0], values[values.length - 1]] : null,
  })
  return {
    minute: field(spec.minute, 0, 59, 60),
    hour: field(spec.hour, 0, 23, 24),
    dom: field(spec.dom, 1, 31, 31),
    month: field(spec.month, 1, 12, 12),
    dow: field(spec.dow, 0, 6, 7),
  }
}

function joinList(items, and) {
  if (items.length <= 1) return items.join('')
  return `${items.slice(0, -1).join(', ')} ${and} ${items[items.length - 1]}`
}

// Rendu d'une langue : une table de formulations, la logique de composition est commune.
const LANG = {
  fr: {
    and: 'et',
    time(h, m) {
      if (m === 0 && h === 0) return 'minuit'
      if (m === 0 && h === 12) return 'midi'
      return m === 0 ? `${h} h` : `${h} h ${String(m).padStart(2, '0')}`
    },
    at: (times) => `à ${times}`,
    everyMinute: 'toutes les minutes',
    everyMinutes: (n) => `toutes les ${n} minutes`,
    everyHour: (m) => (m ? `toutes les heures à la minute ${m}` : 'toutes les heures'),
    everyHours: (n, m) => `toutes les ${n} heures${m ? `, à la minute ${m}` : ''}`,
    between: (base, from, to) => `${base}, de ${from} à ${to}`,
    daily: (time) => `tous les jours ${time}`,
    weekdays: 'du lundi au vendredi',
    weekend: 'le week-end',
    everyDow: (d) => `tous les ${DAYS_FR[d]}s`,
    dowRange: (a, b) => `du ${DAYS_FR[a]} au ${DAYS_FR[b]}`,
    dowList: (list) => `les ${joinList(list.map((d) => `${DAYS_FR[d]}s`), 'et')}`,
    dom: (d) => (d === 1 ? '1er' : String(d)),
    domMonthly: (list) => (list.length === 1 ? `le ${list[0]} de chaque mois` : `les ${joinList(list, 'et')} de chaque mois`),
    domRange: (a, b) => `du ${a} au ${b} de chaque mois`,
    yearly: (d, mo) => `chaque année le ${d} ${MONTHS_FR[mo - 1]}`,
    both: (a, b) => `${a} et ${b}`,
    month: (list) => `en ${joinList(list.map((m) => MONTHS_FR[m - 1]), 'et')}`,
    monthRange: (a, b) => `de ${MONTHS_FR[a - 1]} à ${MONTHS_FR[b - 1]}`,
    fixed: (days, time) => `${days} ${time}`,
    periodic: (time, days) => `${time}, ${days}`,
    fallback: (expr) => `selon l’expression cron \`${expr}\``,
  },
  en: {
    and: 'and',
    time: (h, m) => `${String(h).padStart(2, '0')}:${String(m).padStart(2, '0')}`,
    at: (times) => `at ${times}`,
    everyMinute: 'every minute',
    everyMinutes: (n) => `every ${n} minutes`,
    everyHour: (m) => (m ? `every hour at minute ${m}` : 'every hour'),
    everyHours: (n, m) => `every ${n} hours${m ? ` at minute ${m}` : ''}`,
    between: (base, from, to) => `${base} from ${from} to ${to}`,
    daily: (time) => `every day ${time}`,
    weekdays: 'on weekdays (Monday to Friday)',
    weekend: 'on weekends',
    everyDow: (d) => `every ${DAYS_EN[d]}`,
    dowRange: (a, b) => `from ${DAYS_EN[a]} to ${DAYS_EN[b]}`,
    dowList: (list) => `on ${joinList(list.map((d) => `${DAYS_EN[d]}s`), 'and')}`,
    dom: (d) => String(d),
    domMonthly: (list) => (list.length === 1 ? `on day ${list[0]} of every month` : `on days ${joinList(list, 'and')} of every month`),
    domRange: (a, b) => `on days ${a} to ${b} of every month`,
    yearly: (d, mo) => `every year on ${MONTHS_EN[mo - 1]} ${d}`,
    both: (a, b) => `${a} and ${b}`,
    month: (list) => `in ${joinList(list.map((m) => MONTHS_EN[m - 1]), 'and')}`,
    monthRange: (a, b) => `from ${MONTHS_EN[a - 1]} to ${MONTHS_EN[b - 1]}`,
    fixed: (days, time) => `${days} ${time}`,
    periodic: (time, days) => `${time}, ${days}`,
    fallback: (expr) => `on the cron schedule "${expr}"`,
  },
}

/** Jours concernés : { text: '' } tous les jours, { text, monthDone } sinon, null si non exprimable. */
function dayPhrase(a, L) {
  const dowText = () => {
    const v = a.dow.values
    if (v.join() === '1,2,3,4,5') return L.weekdays
    if (v.join() === '0,6') return L.weekend
    if (a.dow.single !== null) return L.everyDow(a.dow.single)
    if (a.dow.range) return L.dowRange(a.dow.range[0], a.dow.range[1])
    return L.dowList(v)
  }
  const domText = () => {
    const v = a.dom.values
    if (v.length <= 4) return L.domMonthly(v.map(L.dom))
    if (a.dom.range) return L.domRange(L.dom(a.dom.range[0]), L.dom(a.dom.range[1]))
    return null
  }
  if (a.dom.all && a.dow.all) return { text: '' }
  if (a.dom.all) return { text: dowText() }
  if (a.dow.all) {
    if (a.dom.single !== null && a.month.single !== null) return { text: L.yearly(L.dom(a.dom.single), a.month.single), monthDone: true }
    const text = domText()
    return text ? { text } : null
  }
  const dom = domText()
  return dom ? { text: L.both(dom, dowText()) } : null
}

function monthPhrase(a, L) {
  if (a.month.all) return ''
  if (a.month.range && a.month.values.length > 2) return L.monthRange(a.month.range[0], a.month.range[1])
  if (a.month.values.length <= 4) return L.month(a.month.values)
  return null
}

/** Heures : { periodic: true, text } (toutes les N minutes…) ou { periodic: false, text } (à 9 h…). */
function timePhrase(a, L) {
  const { minute, hour } = a
  const everyMinutes = minute.all ? L.everyMinute : minute.step ? L.everyMinutes(minute.step) : null
  if (everyMinutes && hour.all) return { periodic: true, text: everyMinutes }
  if (minute.single !== null && hour.all) return { periodic: true, text: L.everyHour(minute.single) }
  if (minute.single !== null && hour.step) return { periodic: true, text: L.everyHours(hour.step, minute.single) }
  const hours = hour.range || (hour.single !== null ? [hour.single, hour.single] : null)
  if (everyMinutes && hours) {
    const last = minute.values[minute.values.length - 1]
    return { periodic: true, text: L.between(everyMinutes, L.time(hours[0], minute.values[0]), L.time(hours[1], last)) }
  }
  if (minute.values.length * hour.values.length <= 6) {
    const times = []
    for (const h of hour.values) for (const m of minute.values) times.push(L.time(h, m))
    return { periodic: false, text: L.at(joinList(times, L.and)) }
  }
  return null
}

/**
 * Description en clair d'une expression : « toutes les 5 minutes », « du lundi au vendredi
 * à 18 h 30 », « le 1er de chaque mois à 8 h »… (lang 'fr', par défaut) ou en anglais
 * (lang 'en', pour le modèle). Repli : « selon l’expression cron `…` ».
 */
function describeCron(expr, lang = 'fr') {
  const L = LANG[lang] || LANG.fr
  let spec
  try { spec = parseCron(expr) } catch { return L.fallback(cleanExpression(expr)) }
  const a = analyze(spec)
  const time = timePhrase(a, L)
  const days = dayPhrase(a, L)
  if (!time || !days) return L.fallback(spec.expr)
  const month = days.monthDone ? '' : monthPhrase(a, L)
  if (month === null) return L.fallback(spec.expr)
  let text
  if (!days.text) text = time.periodic ? time.text : L.daily(time.text)
  else text = time.periodic ? L.periodic(time.text, days.text) : L.fixed(days.text, time.text)
  return month ? `${text}, ${month}` : text
}

module.exports = { parseCron, isValidCron, nextRun, describeCron, cleanExpression, MACROS, DAYS_FR, MONTHS_FR, DAYS_EN, MONTHS_EN }
