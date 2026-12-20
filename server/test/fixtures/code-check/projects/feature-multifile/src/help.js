'use strict'

const HELP = `Usage : node cli.js <commande> [options]

Commandes :
  list        Affiche les tâches
  help        Affiche cette aide

Options de list :
  --done      Seulement les tâches terminées
  --pending   Seulement les tâches à faire
`

module.exports = { HELP }
