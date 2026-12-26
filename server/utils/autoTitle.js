'use strict'

// Titre automatique d'une discussion (Chat) ou d'une session Hector Code.
//
//   - titre provisoire : début du premier message (`deriveTitle`), affiché tout de suite ;
//   - `titleBefore` : requête envoyée au modèle AVANT le premier message, à partir de ce seul
//     message. Le titre est donc là dès le début de la réponse, et le serveur du modèle garde en
//     cache la conversation elle-même (la requête de titre ne passe plus derrière elle) ;
//   - `titleAfter` : secours, après la réponse, quand la première requête n'a rien donné
//     (message fait d'une image seule, modèle trop lent, réponse inutilisable).
//
// Le premier message attend ce titre : la requête est donc bornée, annulée avec le tour, et son
// échec est toujours silencieux ('' : le titre provisoire reste).

const { inferenceOptions } = require('./inference')

const MAX_MESSAGE = 3000

// Bornes d'une requête : attente du premier jeton (chargement du modèle, file d'attente : le
// message aurait attendu autant), puis durée de l'écriture (raisonnement compris, pour un modèle
// qui ne le coupe pas).
const BEFORE = { firstTokenMs: 120000, writeMs: 30000 }
const AFTER = { firstTokenMs: 120000, writeMs: 120000 }

/** Titre provisoire : début du texte sur une ligne. */
function deriveTitle(text) {
  const t = String(text || '').replace(/\s+/g, ' ').trim()
  return t.length > 48 ? t.slice(0, 48) + '…' : t
}

/**
 * Options d'inférence d'un titre : celles de l'utilisateur, plus le raisonnement coupé (sa
 * demande : le premier message attend le titre). C'est la seule valeur ajoutée ; la conversation
 * elle-même garde son propre niveau.
 */
function titleOptions(settings) {
  return { ...inferenceOptions(settings), reasoning: 'none' }
}

/** Le serveur a-t-il refusé la requête telle quelle (paramètre qu'il ne connaît pas) ? */
function isRejected(err) {
  return [400, 422].includes(err?.status) || /\bHTTP (400|422)\b/.test(err?.message || '')
}

/** Requête de titre ; refusée avec le raisonnement coupé, elle repart une fois sans ce réglage. */
async function request(provider, messages, options, control) {
  try {
    return await provider.generateTitle(messages, options, control)
  } catch (err) {
    if (control.signal.aborted || !isRejected(err)) throw err
    const { reasoning: _refused, ...rest } = options
    return provider.generateTitle(messages, rest, control)
  }
}

/** Demande un titre dans les bornes données ; '' si rien d'utilisable n'arrive à temps. */
async function ask(provider, messages, options, { signal, firstTokenMs, writeMs }) {
  if (typeof provider?.generateTitle !== 'function' || signal?.aborted) return ''
  const own = new AbortController()
  const stop = () => own.abort()
  let timer = setTimeout(stop, firstTokenMs)
  let started = false
  const onToken = () => {
    if (started || own.signal.aborted) return
    started = true
    clearTimeout(timer)
    timer = setTimeout(stop, writeMs)
  }
  signal?.addEventListener('abort', stop, { once: true })
  try {
    const stopped = new Promise((resolve) => own.signal.addEventListener('abort', () => resolve(''), { once: true }))
    const title = await Promise.race([request(provider, messages, options, { signal: own.signal, onToken }), stopped])
    return typeof title === 'string' ? title.trim() : ''
  } catch {
    return ''
  } finally {
    clearTimeout(timer)
    signal?.removeEventListener('abort', stop)
  }
}

/**
 * Titre demandé avant le premier message, d'après son seul texte. '' sans texte.
 * @param {{ provider: object, text: string, settings: object, signal?: AbortSignal,
 *           limits?: { firstTokenMs?: number, writeMs?: number } }} o
 */
async function titleBefore({ provider, text, settings, signal, limits = {} }) {
  const content = String(text || '').trim().slice(0, MAX_MESSAGE)
  if (!content) return ''
  return ask(provider, [{ role: 'user', content }], titleOptions(settings), { ...BEFORE, ...limits, signal })
}

/** Titre demandé après la réponse, d'après l'échange complet (secours de `titleBefore`). */
async function titleAfter({ provider, text, answer, settings, signal, limits = {} }) {
  const messages = [{ role: 'user', content: String(text || '').slice(0, MAX_MESSAGE) }]
  if (answer) messages.push({ role: 'assistant', content: String(answer).slice(0, MAX_MESSAGE) })
  return ask(provider, messages, titleOptions(settings), { ...AFTER, ...limits, signal })
}

module.exports = { deriveTitle, titleBefore, titleAfter, BEFORE, AFTER }
