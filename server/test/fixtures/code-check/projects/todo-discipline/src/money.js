'use strict'

// Montants en centimes (entiers) : pas d'erreur d'arrondi des flottants.
function toCents(euros) {
  if (typeof euros !== 'number' || !Number.isFinite(euros)) throw new TypeError(`Montant invalide : ${euros}`)
  return Math.round(euros * 100)
}

function sumCents(values) {
  return values.reduce((total, value) => total + value, 0)
}

function applyVat(cents, rate = 0.2) {
  return Math.round(cents * (1 + rate))
}

module.exports = { toCents, sumCents, applyVat }
