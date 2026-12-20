'use strict'

// Demandes d'accord du chat : un outil de connecteur réglé sur « demander » suspend le tour
// (flux SSE ouvert, événement `tool` au statut « approval ») jusqu'à la réponse de
// l'utilisateur (POST /api/tools/approve) ou l'annulation du tour.
//
// Décisions : « once » (autoriser cet appel), « always » (autoriser et retenir la politique
// « allow » pour cet outil), « deny » (refuser cet appel).

const DECISIONS = ['once', 'always', 'deny']
const MAX_WAIT_MS = 60 * 60 * 1000

const pending = new Map() // « conversation\0appel » → { resolve, reject, timer, conversationId }

const keyOf = (conversationId, toolCallId) => `${conversationId}\u0000${toolCallId}`

/** Attend la décision de l'utilisateur ; rejette si le tour est annulé. */
function wait({ conversationId, toolCallId, signal }) {
  const key = keyOf(conversationId, toolCallId)
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(signal.reason || new Error('Tour annulé.'))
    const done = (fn, value) => {
      const p = pending.get(key)
      if (!p) return
      pending.delete(key)
      clearTimeout(p.timer)
      signal?.removeEventListener('abort', onAbort)
      fn(value)
    }
    const onAbort = () => done(reject, signal.reason || new Error('Tour annulé.'))
    // Sans réponse au bout d'une heure : l'appel est refusé (le tour se termine).
    const timer = setTimeout(() => done(resolve, 'deny'), MAX_WAIT_MS)
    timer.unref?.()
    pending.set(key, { resolve: (v) => done(resolve, v), reject: (e) => done(reject, e), timer, conversationId })
    signal?.addEventListener('abort', onAbort, { once: true })
  })
}

/** Réponse de l'utilisateur. Renvoie faux si aucune demande n'attend cet appel. */
function answer({ conversationId, toolCallId, decision }) {
  if (!DECISIONS.includes(decision)) throw Object.assign(new Error('Décision invalide (once, always ou deny).'), { status: 400 })
  const p = pending.get(keyOf(conversationId, toolCallId))
  if (!p) return false
  p.resolve(decision)
  return true
}

/** Demandes en attente d'une conversation (identifiants d'appels). */
function pendingFor(conversationId) {
  return [...pending.entries()].filter(([, p]) => p.conversationId === conversationId).map(([k]) => k.split('\u0000')[1])
}

/** Fin d'un tour : toute demande restée en suspens est refusée. */
function cancelFor(conversationId) {
  if (!conversationId) return
  for (const [k, p] of [...pending]) if (p.conversationId === conversationId) { pending.delete(k); clearTimeout(p.timer); p.resolve('deny') }
}

module.exports = { wait, answer, pendingFor, cancelFor, DECISIONS }
