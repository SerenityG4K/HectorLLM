'use strict'

const fs = require('node:fs')

// Tâches : [{ id, title, done, createdAt }] dans un fichier JSON.
function loadTasks(file) {
  const tasks = JSON.parse(fs.readFileSync(file, 'utf8'))
  if (!Array.isArray(tasks)) throw new Error(`Fichier de tâches invalide : ${file}`)
  return tasks
}

module.exports = { loadTasks }
