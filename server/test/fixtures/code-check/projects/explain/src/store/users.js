'use strict'

// Stockage en mémoire des comptes (remplacé par une base de données en production).
const { randomUUID } = require('node:crypto')

const users = new Map()

function findByEmail(email) {
  for (const user of users.values()) if (user.email === email) return user
  return null
}

function create({ name, email, password }) {
  const user = { id: randomUUID(), name, email, passwordLength: password.length, createdAt: new Date().toISOString() }
  users.set(user.id, user)
  return user
}

module.exports = { findByEmail, create }
