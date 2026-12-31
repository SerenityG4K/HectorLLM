'use strict'

// Mémoire rendue à Windows quand le serveur se repose.
//
// Node ne ramasse ses miettes que lorsqu'il en a besoin : après le démarrage ou un long tour, il
// garde des dizaines de Mo inutiles tant qu'on ne lui demande plus rien, sur un PC dont le modèle
// local réclame déjà toute la mémoire. Quelques secondes après la dernière activité, on ramasse
// une fois, et seulement s'il y a de quoi.

const v8 = require('node:v8')
const { isChatStreaming } = require('./runtimeState')

const QUIET_MS = 5000
/** Mémoire réservée en trop à partir de laquelle un ramassage vaut sa pause (30 à 60 ms). */
const WORTH_BYTES = 12 * 1024 * 1024

let timer = null

function settle() {
  // Une réponse s'écrit, un tour travaille : on repasse après.
  if (isChatStreaming() || require('./code/runtime').busyCount() > 0) return timer.refresh()
  const before = v8.getHeapStatistics()
  if (before.total_physical_size - before.used_heap_size < WORTH_BYTES && before.used_heap_size - (settle.kept || 0) < WORTH_BYTES) return
  globalThis.gc()
  settle.kept = v8.getHeapStatistics().used_heap_size
}

/**
 * À appeler à chaque activité : le ramassage attend QUIET_MS sans rien. Sans effet si Node n'a pas
 * été lancé avec `--expose-gc` (l'application le fait) : V8 ne permet pas de l'activer sans risque en route.
 */
function active() {
  if (!globalThis.gc) return
  if (timer) timer.refresh()
  else {
    timer = setTimeout(settle, QUIET_MS)
    timer.unref()
  }
}

/** Middleware Express : une requête terminée compte comme une activité. */
function watch(_req, res, next) {
  res.on('close', active)
  next()
}

module.exports = { watch, active, settle, QUIET_MS }
