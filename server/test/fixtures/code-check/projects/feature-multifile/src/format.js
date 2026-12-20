'use strict'

// Affichage texte : une ligne par tâche, « [x] » quand elle est terminée.
function formatTask(task) {
  return `${task.done ? '[x]' : '[ ]'} #${task.id} ${task.title}`
}

function formatTasks(tasks) {
  if (!tasks.length) return 'Aucune tâche.\n'
  return `${tasks.map(formatTask).join('\n')}\n\n${tasks.length} tâche(s)\n`
}

module.exports = { formatTask, formatTasks }
