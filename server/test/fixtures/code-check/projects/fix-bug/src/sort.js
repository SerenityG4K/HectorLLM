'use strict'

// Copie triée d'une liste de nombres (la liste d'origine n'est pas modifiée).
function sortNumbers(values) {
  return [...values].sort()
}

module.exports = { sortNumbers }
