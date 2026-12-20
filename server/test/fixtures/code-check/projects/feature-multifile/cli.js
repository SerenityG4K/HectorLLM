#!/usr/bin/env node
'use strict'

// Point d'entrée : node cli.js <commande> [options] (voir src/help.js).
const path = require('node:path')
const { parseArgs, UsageError } = require('./src/args')
const { loadTasks } = require('./src/store')
const { formatTasks } = require('./src/format')
const { HELP } = require('./src/help')

const DATA_FILE = process.env.TASKS_FILE || path.join(__dirname, 'data', 'tasks.json')

function main(argv) {
  const { command, flags } = parseArgs(argv)
  if (command === 'help') {
    process.stdout.write(HELP)
    return 0
  }
  if (command === 'list') {
    let tasks = loadTasks(DATA_FILE)
    if (flags.done) tasks = tasks.filter((t) => t.done)
    if (flags.pending) tasks = tasks.filter((t) => !t.done)
    process.stdout.write(formatTasks(tasks))
    return 0
  }
  throw new UsageError(`Commande inconnue : ${command}`)
}

try {
  process.exitCode = main(process.argv.slice(2))
} catch (err) {
  if (!(err instanceof UsageError)) throw err
  process.stderr.write(`${err.message}\nVoir : node cli.js --help\n`)
  process.exitCode = 2
}
