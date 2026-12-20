'use strict'

// Boucles de raisonnement : un modèle qui, dans sa réflexion (<think>…</think>), repasse sans
// fin par les mêmes passages. Repérées par le code, pendant le flux, sans appel au modèle ni
// coût notable (choix de l'utilisateur du 17 déc. 2026 : « par le code », plutôt que par le
// classifieur du mode Auto). Le Chat (utils/tools/run.js) et Hector Code (code/engine.js)
// coupent alors la génération, le signalent, et relancent le modèle une fois.
//
// Détection volontairement tolérante (demande de l'utilisateur : attendre six ou sept
// répétitions avant de juger) : un passage doit revenir REPEATS fois. Deux signes, vérifiés
// seulement dans le raisonnement en cours (bloc <think> ouvert) :
//   - cycle de phrases : parmi les WINDOW dernières phrases longues (≥ MIN_SENTENCE caractères),
//     au moins CYCLE_HITS en sont à leur REPEATS-ième occurrence ou plus (comparées sans casse,
//     espaces ni nombres : « ligne 42 » et « ligne 43 » comptent pour la même) ;
//   - répétition mécanique : les TAIL derniers caractères apparaissent au moins REPEATS fois,
//     sans chevauchement, dans les TAIL_SPAN derniers (paragraphe recopié, « Wait, Wait… »).
// Les vérifications commencent après MIN_REASONING caractères et ont lieu tous les
// CHECK_EVERY caractères reçus.
//
// Troisième signe, la sortie dégénérée (essais, n° 52 : une réflexion faite uniquement de
// « //// », sans fin, mémoire GPU pleine du côté de LM Studio) : la fin du texte n'est plus
// qu'un motif de 1 à RUN_PERIOD caractères répété sur RUN_REASONING caractères dans le
// raisonnement, ou RUN_TEXT dans le texte visible (où un filet ou un tableau peut être
// légitime). Vérifiée tous les RUN_CHECK_EVERY caractères, dès le début du flux.

const MIN_REASONING = 1500
const CHECK_EVERY = 300
const MIN_SENTENCE = 40
const REPEATS = 7
const WINDOW = 10
const CYCLE_HITS = 8
const TAIL = 200
const TAIL_SPAN = 12000 // assez pour REPEATS copies d'un paragraphe d'environ 1 700 caractères
const RUN_PERIOD = 4
const RUN_REASONING = 200
const RUN_TEXT = 600
const RUN_CHECK_EVERY = 32

const OPEN_RE = /<think(?:ing)?>/gi
const CLOSE_RE = /<\/think(?:ing)?>/gi

/** Phrase comparable : minuscules, espaces réduits, nombres neutralisés, ponctuation finale ôtée. */
function normalize(sentence) {
  return sentence.toLowerCase().replace(/\d+(?:[.,]\d+)*/g, '#').replace(/\s+/g, ' ').replace(/[\s.!?…:;,]+$/, '').trim()
}

/** Cycle de phrases : vrai si la fin du texte ressasse des phrases déjà vues REPEATS - 1 fois. */
function sentenceCycle(text) {
  const seen = new Map()
  const occurrences = []
  for (const m of text.matchAll(/[^.!?\n]+(?:[.!?]+|\n|$)/g)) {
    // Une phrase encore en cours d'écriture (sans fin) ne compte pas.
    if (m.index + m[0].length === text.length && !/[.!?\n]$/.test(m[0])) continue
    const key = normalize(m[0])
    if (key.length < MIN_SENTENCE) continue
    const n = (seen.get(key) || 0) + 1
    seen.set(key, n)
    occurrences.push(n)
  }
  if (occurrences.length < WINDOW) return false
  return occurrences.slice(-WINDOW).filter((n) => n >= REPEATS).length >= CYCLE_HITS
}

/** Répétition mécanique : la fin du texte recopiée REPEATS fois. */
function tailRepetition(text) {
  if (text.length < TAIL * REPEATS) return false
  const span = text.slice(-TAIL_SPAN)
  const tail = span.slice(-TAIL)
  if (new Set(tail.replace(/\s/g, '')).size < 3) return false // filet de tirets, de points…
  let copies = 0
  for (let i = span.indexOf(tail); i >= 0; i = span.indexOf(tail, i + TAIL)) copies++
  return copies >= REPEATS
}

/**
 * Suite dégénérée en fin de texte : longueur de la plus longue répétition d'un motif de 1 à
 * RUN_PERIOD caractères qui termine `text`, et ce motif. → { length, unit }
 */
function degenerateRun(text) {
  const n = text.length
  let best = { length: 0, unit: '' }
  for (let p = 1; p <= RUN_PERIOD && p < n; p++) {
    let k = 0
    while (k + p < n && text.charCodeAt(n - 1 - k) === text.charCodeAt(n - 1 - k - p)) k++
    const length = k + p
    // Motif de période p seulement s'il se répète au moins deux fois entières.
    if (k >= p && length > best.length) best = { length, unit: text.slice(n - p) }
  }
  return best
}

/** Texte visible en cours : après la dernière balise </think> (tout le texte sans balise). */
function visibleTail(text) {
  let end = -1
  for (const m of text.matchAll(CLOSE_RE)) end = m.index + m[0].length
  return end < 0 ? text : text.slice(end)
}

/** Raisonnement en cours : texte du dernier bloc <think> resté ouvert, sinon null. */
function openReasoning(text) {
  let open = -1
  for (const m of text.matchAll(OPEN_RE)) open = m.index + m[0].length
  if (open < 0) return null
  CLOSE_RE.lastIndex = open
  if (CLOSE_RE.exec(text)) return null
  return text.slice(open)
}

/**
 * Détecteur pour UNE génération : push(jeton) renvoie un objet { kind: 'cycle'|'repetition',
 * chars } dès qu'une boucle est repérée (puis toujours le même), sinon null.
 */
class ReasoningLoopDetector {
  constructor() {
    this.text = ''
    this.lastCheck = 0
    this.lastRun = 0
    this.found = null
  }

  push(token) {
    if (this.found) return this.found
    if (typeof token !== 'string' || !token) return null
    this.text += token
    if (this.text.length - this.lastRun >= RUN_CHECK_EVERY) {
      this.lastRun = this.text.length
      const open = openReasoning(this.text)
      const where = open != null ? 'reasoning' : 'text'
      const run = degenerateRun(open != null ? open : visibleTail(this.text))
      if (run.length >= (where === 'reasoning' ? RUN_REASONING : RUN_TEXT)) {
        this.found = { kind: 'degenerate', chars: run.length, unit: run.unit, where }
        return this.found
      }
    }
    if (this.text.length - this.lastCheck < CHECK_EVERY) return null
    this.lastCheck = this.text.length
    const reasoning = openReasoning(this.text)
    if (!reasoning || reasoning.length < MIN_REASONING) return null
    const kind = tailRepetition(reasoning) ? 'repetition' : sentenceCycle(reasoning) ? 'cycle' : null
    if (kind) this.found = { kind, chars: reasoning.length }
    return this.found
  }
}

/** Rappel joint à la relance : factuel, sans marche à suivre. */
const LOOP_REMINDER = '<system-reminder>Your previous response was stopped by Hector Code: its reasoning kept repeating the same passages, and nothing from it was kept. Continue from where the conversation stands, without going through the same reasoning again.</system-reminder>'
const DEGENERATE_REMINDER = '<system-reminder>Your previous response was stopped by Hector Code: it had turned into the same few characters repeated over and over, and nothing from it was kept. Continue from where the conversation stands.</system-reminder>'

/** Rappel de relance selon le signe repéré. */
function reminderFor(found) {
  return found?.kind === 'degenerate' ? DEGENERATE_REMINDER : LOOP_REMINDER
}

/** Motif répété, lisible dans une notice (« //// », « ⏎ » pour un saut de ligne). */
function unitLabel(unit) {
  const shown = String(unit || '').replace(/\n/g, '⏎').replace(/\t/g, '⇥').replace(/ /g, '·')
  return `« ${shown.repeat(Math.max(1, Math.ceil(4 / Math.max(1, shown.length))))} »`
}

/** Notices pour l'utilisateur (français) : première détection (relance), puis échec. */
function loopNotice(found, again = false) {
  if (found?.kind === 'degenerate') {
    const what = `${unitLabel(found.unit)} répété sur ${found.chars} caractères${found.where === 'reasoning' ? ' dans sa réflexion' : ''}`
    return again
      ? `Le modèle produit de nouveau une sortie répétitive après la relance (${what}) : arrêté. Cela vient en général du serveur du modèle (mémoire du GPU pleine, cache) plutôt que de la conversation.`
      : `Le modèle produit une sortie répétitive (${what}) : Hector l’a interrompue, sans la garder, et relance le modèle une fois.`
  }
  return again
    ? 'Le modèle est de nouveau parti en boucle dans sa réflexion après la relance : arrêté.'
    : 'Boucle de raisonnement détectée : le modèle répétait les mêmes passages dans sa réflexion. Hector l’a interrompue et relance le modèle une fois.'
}

/** Erreur d'une génération coupée pour boucle de raisonnement (kind 'reasoning_loop'). */
function loopError(found) {
  const err = new Error('Boucle de raisonnement : le modèle répétait les mêmes passages dans sa réflexion.')
  err.kind = 'reasoning_loop'
  err.loop = found
  return err
}

module.exports = { ReasoningLoopDetector, LOOP_REMINDER, DEGENERATE_REMINDER, reminderFor, loopNotice, loopError, sentenceCycle, tailRepetition, degenerateRun, openReasoning, normalize, REPEATS, RUN_REASONING, RUN_TEXT }
