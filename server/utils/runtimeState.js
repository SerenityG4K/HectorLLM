'use strict'

// État runtime partagé entre endpoints (un seul modèle local = un seul GPU).
// Sert à éviter la CONTENTION : ne pas lancer la passe mémoire automatique
// pendant qu'un chat streame, et ne pas empiler plusieurs ingestions.

let chatStreaming = 0 // nb de chats en cours de streaming
let ingestRunning = false

module.exports = {
  beginChat() {
    chatStreaming++
  },
  endChat() {
    chatStreaming = Math.max(0, chatStreaming - 1)
  },
  /** Réponses de chat en cours d'écriture. */
  chatCount() {
    return chatStreaming
  },
  isChatStreaming() {
    return chatStreaming > 0
  },
  beginIngest() {
    if (ingestRunning) return false
    ingestRunning = true
    return true
  },
  endIngest() {
    ingestRunning = false
  },
  isIngesting() {
    return ingestRunning
  },
}
