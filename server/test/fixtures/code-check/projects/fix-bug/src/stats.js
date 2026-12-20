'use strict'

const { sortNumbers } = require('./sort')

function assertNumbers(values) {
  if (!Array.isArray(values) || values.length === 0) throw new TypeError('Une liste non vide de nombres est attendue.')
  for (const v of values) {
    if (typeof v !== 'number' || Number.isNaN(v)) throw new TypeError(`Valeur invalide : ${v}`)
  }
}

function mean(values) {
  assertNumbers(values)
  return values.reduce((sum, v) => sum + v, 0) / values.length
}

function median(values) {
  assertNumbers(values)
  const sorted = sortNumbers(values)
  const mid = Math.floor(sorted.length / 2)
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2
}

// Centile par interpolation linéaire (p entre 0 et 100).
function percentile(values, p) {
  assertNumbers(values)
  if (p < 0 || p > 100) throw new RangeError('Le centile doit être compris entre 0 et 100.')
  const sorted = sortNumbers(values)
  const rank = (p / 100) * (sorted.length - 1)
  const low = Math.floor(rank)
  const high = Math.ceil(rank)
  return sorted[low] + (sorted[high] - sorted[low]) * (rank - low)
}

function range(values) {
  assertNumbers(values)
  const sorted = sortNumbers(values)
  return sorted[sorted.length - 1] - sorted[0]
}

module.exports = { mean, median, percentile, range }
