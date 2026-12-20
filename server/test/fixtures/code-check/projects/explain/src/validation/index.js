'use strict'

// Validation des données d'inscription : renvoie une copie normalisée ou lève ValidationError.
const { ValidationError } = require('../errors')
const { assertEmail } = require('./email')
const { checkPassword } = require('./password')
const { isBlank, normalizeName } = require('../utils/strings')

function validateSignup(body = {}) {
  const name = normalizeName(body.name)
  if (isBlank(name)) throw new ValidationError('name', 'missing_name', 'Le nom est obligatoire.')
  const email = assertEmail(body.email)
  const problem = checkPassword(body.password)
  if (problem) throw new ValidationError('password', 'weak_password', problem)
  return { name, email, password: body.password }
}

module.exports = { validateSignup }
