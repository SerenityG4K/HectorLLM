'use strict'

const { sumCents, applyVat } = require('./money')

// Facture texte : une ligne par article, puis le total TTC.
function renderInvoice(items, { vatRate = 0.2 } = {}) {
  const lines = items.map((item) => `${item.qty} × ${item.label}`)
  const total = applyVat(sumCents(items.map((item) => item.unitCents * item.qty)), vatRate)
  lines.push(`Total TTC : ${(total / 100).toFixed(2)} EUR`)
  return lines.join('\n')
}

module.exports = { renderInvoice }
