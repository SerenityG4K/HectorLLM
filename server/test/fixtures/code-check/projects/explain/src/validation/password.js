'use strict'

// Renvoie un message d'erreur si le mot de passe est trop faible, sinon null.
function checkPassword(password) {
  if (typeof password !== 'string' || password.length < 10) return 'Le mot de passe doit contenir au moins 10 caractères.'
  if (!/[0-9]/.test(password) || !/[a-z]/i.test(password)) return 'Le mot de passe doit mêler lettres et chiffres.'
  return null
}

module.exports = { checkPassword }
