'use strict'

class UsageError extends Error {}

// Options acceptées par commande : toute autre option est refusée.
const OPTIONS = {
  list: ['--done', '--pending'],
  help: [],
}

function parseArgs(argv) {
  const words = argv.filter((a) => !a.startsWith('--'))
  const options = argv.filter((a) => a.startsWith('--'))
  if (options.includes('--help')) return { command: 'help', flags: {} }
  const command = words[0] || 'help'
  if (!OPTIONS[command]) throw new UsageError(`Commande inconnue : ${command}`)
  const flags = {}
  for (const option of options) {
    if (!OPTIONS[command].includes(option)) throw new UsageError(`Option inconnue pour « ${command} » : ${option}`)
    flags[option.slice(2)] = true
  }
  if (flags.done && flags.pending) throw new UsageError('--done et --pending ne peuvent pas être combinées.')
  return { command, flags }
}

module.exports = { parseArgs, UsageError, OPTIONS }
