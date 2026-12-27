'use strict'

// Instants et extraits d'un enregistrement (paramètre `time` de Read) : « 1:00-3:30 »,
// « 12:30- », « -2:00 », « 90s to 2m30s », ou un seul moment, « 0:45 ».

/** Durée lue autour d'un moment donné seul, en secondes. */
const MOMENT_SECONDS = 10

const EXAMPLES = 'use minutes:seconds, e.g. time: "1:00-3:30" for a part, "12:30-" to go on from there, or "0:45" for one moment'

/** « 1:23:45 », « 3:30 », « 90 », « 90.5s », « 1h02m03s », « 2 min » → secondes ; NaN sinon. */
function seconds(text) {
  const t = String(text).trim().toLowerCase()
  const clock = /^(?:(\d+):)?(\d+):(\d{1,2}(?:[.,]\d+)?)$/.exec(t)
  if (clock) return Number(clock[1] || 0) * 3600 + Number(clock[2]) * 60 + Number(clock[3].replace(',', '.'))
  if (/^\d+(?:\.\d+)?$/.test(t)) return Number(t)
  const units = /^(?:(\d+)\s*h(?:ours?|rs?)?)?\s*(?:(\d+)\s*m(?:in(?:ute)?s?|n)?)?\s*(?:(\d+(?:\.\d+)?)\s*s(?:ec(?:ond)?s?)?)?$/.exec(t)
  if (!t || !units) return NaN
  return Number(units[1] || 0) * 3600 + Number(units[2] || 0) * 60 + Number(units[3] || 0)
}

/**
 * Extrait demandé → { start, end } en secondes, `end` à null pour « jusqu'au bout ». Lève une
 * erreur lisible par le modèle.
 */
function parseTime(spec) {
  const text = String(spec ?? '').trim()
  const parts = text.split(/\s*(?:-+>?|–|—|→|\.{2,}|\bto\b|\buntil\b)\s*/i)
  const [from, to] = parts
  if (!text || parts.length > 2 || (!from && !to)) throw new Error(`Invalid time "${text}": ${EXAMPLES}.`)
  const start = from ? seconds(from) : 0
  const end = to === undefined ? start + MOMENT_SECONDS : /^(?:|end|the end)$/i.test(to) ? null : seconds(to)
  if (Number.isNaN(start) || Number.isNaN(end)) throw new Error(`Invalid time "${text}": ${EXAMPLES}.`)
  if (end !== null && end <= start) throw new Error(`Invalid time "${text}": the end must come after the start (${EXAMPLES}).`)
  return { start, end }
}

/** 75.4 → « 1:15 », 3725 → « 1:02:05 » ; `pad` : « 01:15 », pour une suite d'instants. */
function clock(value, { pad = false } = {}) {
  const total = Math.max(0, Math.floor(value + 1e-6))
  const two = (n) => String(n).padStart(2, '0')
  const [h, m, s] = [Math.floor(total / 3600), Math.floor((total % 3600) / 60), total % 60]
  if (h) return `${h}:${two(m)}:${two(s)}`
  return `${pad ? two(m) : m}:${two(s)}`
}

/** Instants d'une suite, au dixième de seconde quand deux d'entre eux se confondraient. */
function clocks(values) {
  const plain = values.map((v) => clock(v, { pad: true }))
  if (new Set(plain).size === plain.length) return plain
  return values.map((v) => {
    const tenths = Math.round(v * 10)
    return `${clock(Math.floor(tenths / 10), { pad: true })}.${tenths % 10}`
  })
}

module.exports = { parseTime, clock, clocks }
