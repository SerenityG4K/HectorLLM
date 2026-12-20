'use strict'

// Règles de validation de l'adresse de contact saisie à l'inscription.
const { ValidationError } = require('../errors')

const MAX_LENGTH = 254
const LOCAL_PART = /^[a-z0-9!#$%&'*+/=?^_`{|}~-]+(\.[a-z0-9!#$%&'*+/=?^_`{|}~-]+)*$/
const DOMAIN = /^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,}$/

function normalizeEmail(value) {
  return typeof value === 'string' ? value.trim().toLowerCase() : ''
}

function isValidEmail(email) {
  if (!email || email.length > MAX_LENGTH) return false
  const at = email.lastIndexOf('@')
  if (at <= 0) return false
  return LOCAL_PART.test(email.slice(0, at)) && DOMAIN.test(email.slice(at + 1))
}

/** Renvoie l'adresse normalisée, ou lève ValidationError (code invalid_email). */
function assertEmail(value) {
  const email = normalizeEmail(value)
  if (!isValidEmail(email)) {
    throw new ValidationError('email', 'invalid_email', 'Adresse invalide.')
  }
  return email
}

module.exports = { MAX_LENGTH, normalizeEmail, isValidEmail, assertEmail }
