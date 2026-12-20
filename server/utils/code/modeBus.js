'use strict'

// Canal des changements de mode de permission d'une session (Hector Code).
// Le mode peut changer PENDANT un tour (sélecteur de l'UI, Maj+Tab, /mode) : l'endpoint
// publie ici, le moteur écoute et applique le nouveau mode dès l'appel d'outil suivant —
// y compris à une demande de permission déjà affichée, qu'il résout d'elle-même si le
// nouveau mode l'autorise (ex. passage en « Sans permissions »).

const { EventEmitter } = require('node:events')

const bus = new EventEmitter()
bus.setMaxListeners(0)

/**
 * Publie un changement de mode.
 * @param {string} sessionId
 * @param {string} mode
 * @param {'user'|'engine'} source  'engine' = changement décidé par le tour lui-même (ExitPlanMode…)
 */
function emitModeChange(sessionId, mode, source = 'user') {
  bus.emit(String(sessionId), { mode, source })
}

/** Abonne `listener({ mode, source })` aux changements d'une session ; renvoie la désinscription. */
function onModeChange(sessionId, listener) {
  const key = String(sessionId)
  bus.on(key, listener)
  return () => bus.off(key, listener)
}

module.exports = { emitModeChange, onModeChange }
