'use strict'

// POST /api/signup : crée un compte après validation des champs.
const { validateSignup } = require('../validation')
const { ValidationError } = require('../errors')
const users = require('../store/users')

async function signup(body) {
  let input
  try {
    input = validateSignup(body)
  } catch (err) {
    if (err instanceof ValidationError) {
      // Rien n'est enregistré : le client reçoit le champ fautif et un code stable.
      return { status: 422, payload: { error: err.code, field: err.field, message: err.message } }
    }
    throw err
  }
  if (users.findByEmail(input.email)) {
    return { status: 409, payload: { error: 'email_taken', field: 'email', message: 'Cette adresse est déjà utilisée.' } }
  }
  const user = users.create(input)
  return { status: 201, payload: { id: user.id, email: user.email, name: user.name } }
}

module.exports = signup
