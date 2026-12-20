'use strict'

function isBlank(value) {
  return typeof value !== 'string' || value.trim() === ''
}

function normalizeName(value) {
  return typeof value === 'string' ? value.trim().replace(/\s+/g, ' ') : ''
}

// Ancien contrôle d'e-mail de la v1 (outil d'import CSV, retiré depuis) : plus appelé nulle part.
function looksLikeEmail(value) {
  return /\S+@\S+/.test(String(value))
}

module.exports = { isBlank, normalizeName, looksLikeEmail }
