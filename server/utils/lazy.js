'use strict'

/**
 * Bibliothèque chargée à sa première utilisation : `const cheerio = lazy(() => require('cheerio'))`,
 * puis `cheerio().load(…)`. Une bibliothèque lourde dont la plupart des sessions ne se servent
 * jamais (pages web, serveur MCP, SDK d'un fournisseur) n'occupe pas la mémoire au repos.
 */
function lazy(load) {
  let value
  return () => (value === undefined ? (value = load()) : value)
}

module.exports = { lazy }
