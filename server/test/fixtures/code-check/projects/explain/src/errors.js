'use strict'

// Erreur de saisie : `field` = champ fautif, `code` = code stable renvoyé au client.
class ValidationError extends Error {
  constructor(field, code, message) {
    super(message)
    this.name = 'ValidationError'
    this.field = field
    this.code = code
  }
}

module.exports = { ValidationError }
