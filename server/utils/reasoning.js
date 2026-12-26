'use strict'

// Contrôle du raisonnement, par session Hector Code et par conversation :
//   - niveau (effort) : default | none | low | medium | high | xhigh | max | on (« on » de
//     LM Studio : réflexion activée, pour les modèles qui n'ont que off/on) ;
//   - conservation (preserve thinking) : turn | session | off.
//
// « default » n'envoie RIEN (principe de l'appli : aucune intervention sur l'inférence sans
// choix de l'utilisateur) ; les options de l'instance du fournisseur (Réglages) s'appliquent
// alors comme avant. Chaque fournisseur traduit le niveau dans SON paramètre : ce module dit
// ce qu'un modèle peut respecter (pour l'interface) et ce qui part réellement.
//
// LM Studio (déc. 2026) : effort et Preserve Thinking sont des réglages du modèle côté serveur.
// Les niveaux proposés sont ceux que LM Studio annonce pour le modèle (/api/v1/models), envoyés
// dans `reasoning_effort` qu'il traduit (none coupe la réflexion ; off/on y sont refusés) ;
// Preserve Thinking ne se règle pas par requête : Hector lit sa valeur et l'applique
// (AiProviders/lmstudio/thinking.js). Serveurs compatibles (llama.cpp, vLLM) : « Toute la
// session » passe aussi `chat_template_kwargs.preserve_thinking: true` au gabarit.
// llama.cpp : niveaux annoncés par llama-server pour le gabarit chargé (/props), voir plus bas.

const LEVELS = ['default', 'none', 'low', 'medium', 'high', 'xhigh', 'max', 'on']
const PRESERVE = ['turn', 'session', 'off']

const LEVEL_LABELS = {
  default: 'Par défaut',
  none: 'Sans',
  low: 'Faible',
  medium: 'Moyen',
  high: 'Élevé',
  xhigh: 'Très élevé',
  max: 'Max',
  on: 'Activé',
}

const PRESERVE_LABELS = { turn: 'Tour en cours', session: 'Toute la session', off: 'Jamais' }

const DEFAULT_NOTE = 'Le modèle décide : rien n’est envoyé (ou le réglage du fournisseur).'

function normalizeLevel(value) {
  return LEVELS.includes(value) ? value : 'default'
}

function normalizePreserve(value) {
  return PRESERVE.includes(value) ? value : 'turn'
}

/** Lève une erreur en français si la valeur n'est pas un niveau connu. */
function validateLevel(value) {
  if (!LEVELS.includes(value)) throw new Error(`Niveau de raisonnement inconnu (${LEVELS.join(', ')}).`)
  return value
}

/** Lève une erreur en français si la valeur n'est pas une règle de conservation connue. */
function validatePreserve(value) {
  if (!PRESERVE.includes(value)) throw new Error(`Conservation du raisonnement inconnue (${PRESERVE.join(', ')}).`)
  return value
}

// --- Familles de modèles --------------------------------------------------------------------

const GPT_OSS = /gpt-oss/i
const OPENAI_REASONING = /^(o\d|gpt-5)/i
const OPENAI_NONE = /^gpt-5\.(?:[1-9])/i
const OPENAI_XHIGH = /^gpt-5\.(?:[2-9])|codex-max/i
const GEMINI_3 = /gemini-3/i
const GEMINI_PRO = /pro/i

/** `reasoning_effort` des serveurs compatibles OpenAI (max n'existe pas → xhigh ; « on » est propre à LM Studio). */
function compatEffort(level) {
  if (level === 'default' || level === 'on') return null
  return level === 'max' ? 'xhigh' : level
}

/**
 * `reasoning_effort` pour LM Studio, qui le traduit vers les options du modèle : none → off ;
 * « on » (modèles off/on) → high, qu'il traduit en on (vérifié : toute valeur autre que none
 * active la réflexion d'un modèle off/on) ; max → xhigh.
 */
function lmstudioEffort(level) {
  if (level === 'default') return null
  if (level === 'on') return 'high'
  return level === 'max' ? 'xhigh' : level
}

/** `reasoning_effort` de l'API OpenAI pour un modèle de raisonnement (null : rien à envoyer). */
function openaiEffort(level, model) {
  if (level === 'default' || level === 'on' || !OPENAI_REASONING.test(model || '')) return null
  if (level === 'none') return OPENAI_NONE.test(model) ? 'none' : 'minimal'
  if (level === 'xhigh' || level === 'max') return OPENAI_XHIGH.test(model) ? 'xhigh' : 'high'
  return level
}

/** Champ `think` d'Ollama : booléen, ou niveau pour gpt-oss (qui ne se désactive pas). */
function ollamaThink(level, model) {
  if (level === 'default') return undefined
  if (level === 'on') return GPT_OSS.test(model || '') ? undefined : true
  if (GPT_OSS.test(model || '')) {
    if (level === 'none') return 'low'
    return level === 'xhigh' || level === 'max' ? 'high' : level
  }
  return level !== 'none'
}

const GEMINI_BUDGETS = { low: 1024, medium: 8192, high: 16384, xhigh: 24576, max: 32768 }

/** thinkingConfig de Gemini (sans includeThoughts) : niveau pour Gemini 3, budget sinon. */
function geminiThinking(level, model) {
  if (level === 'default' || level === 'on') return null
  const m = model || ''
  if (GEMINI_3.test(m)) {
    if (level === 'none') return { thinkingLevel: GEMINI_PRO.test(m) ? 'low' : 'minimal' }
    if (level === 'low') return { thinkingLevel: 'low' }
    if (level === 'medium') return { thinkingLevel: GEMINI_PRO.test(m) ? 'high' : 'medium' }
    return { thinkingLevel: 'high' }
  }
  if (level === 'none') return { thinkingBudget: GEMINI_PRO.test(m) ? 128 : 0 }
  // Flash plafonne à 24 576 jetons de réflexion.
  const budget = GEMINI_BUDGETS[level]
  return { thinkingBudget: GEMINI_PRO.test(m) ? budget : Math.min(budget, 24576) }
}

// Budgets de réflexion « enabled » d'Anthropic (modèles sans réflexion adaptative).
const ANTHROPIC_BUDGETS = { low: 2048, medium: 8192, high: 16000, xhigh: 32000, max: 64000 }

// --- Ce que l'interface propose ---------------------------------------------------------------

function level(id, note) {
  const out = { id, label: LEVEL_LABELS[id] }
  if (note) out.note = note
  return out
}

/**
 * Niveaux qu'un modèle peut respecter et notes sur ce qui sera envoyé, puis règles de
 * conservation. `type` : type du fournisseur (lmstudio, ollama, openai-compatible, openai,
 * anthropic, gemini…) ; `scope` : 'code' (session) ou 'chat' (conversation), pour les libellés.
 */
function capabilities(type, model, { scope = 'code' } = {}) {
  const m = String(model || '')
  const levels = [level('default', DEFAULT_NOTE)]
  let preserveNote = null
  switch (type) {
    case 'anthropic':
      levels.push(level('none', 'Réflexion désactivée si le modèle le permet.'))
      for (const id of ['low', 'medium', 'high', 'xhigh', 'max']) levels.push(level(id, 'Effort de Claude, ramené au plus proche que ce modèle accepte.'))
      preserveNote = 'Claude gère lui-même la conservation de sa réflexion : ce réglage est sans effet.'
      break
    case 'gemini':
      if (GEMINI_3.test(m)) {
        levels.push(level('none', GEMINI_PRO.test(m) ? 'Réflexion minimale (ce modèle ne la désactive pas).' : 'Réflexion minimale.'))
        levels.push(level('low'), level('medium', GEMINI_PRO.test(m) ? 'Envoyé comme « high » (Gemini 3 Pro : low ou high).' : null))
        levels.push(level('high'), level('xhigh', 'Envoyé comme « high », le maximum de Gemini 3.'), level('max', 'Envoyé comme « high », le maximum de Gemini 3.'))
      } else {
        levels.push(level('none', GEMINI_PRO.test(m) ? 'Budget minimal (128 jetons) : ce modèle ne désactive pas sa réflexion.' : 'Réflexion désactivée (budget 0).'))
        for (const id of ['low', 'medium', 'high', 'xhigh', 'max']) {
          const budget = GEMINI_PRO.test(m) ? GEMINI_BUDGETS[id] : Math.min(GEMINI_BUDGETS[id], 24576)
          levels.push(level(id, `Budget de réflexion : ${budget.toLocaleString('fr-FR')} jetons.`))
        }
      }
      preserveNote = 'Gemini gère lui-même la conservation de sa réflexion : ce réglage est sans effet.'
      break
    case 'openai':
      if (!OPENAI_REASONING.test(m)) {
        preserveNote = 'Ce modèle ne raisonne pas : réglage sans effet.'
        break
      }
      levels.push(level('none', OPENAI_NONE.test(m) ? null : 'Envoyé comme « minimal », le plus bas de ce modèle.'))
      levels.push(level('low'), level('medium'), level('high'))
      levels.push(level('xhigh', OPENAI_XHIGH.test(m) ? null : 'Envoyé comme « high », le maximum de ce modèle.'))
      levels.push(level('max', OPENAI_XHIGH.test(m) ? 'Envoyé comme « xhigh », le maximum d’OpenAI.' : 'Envoyé comme « high », le maximum de ce modèle.'))
      preserveNote = 'OpenAI ne renvoie pas le raisonnement : réglage sans effet.'
      break
    case 'ollama':
      if (GPT_OSS.test(m)) {
        levels.push(level('none', 'gpt-oss ne désactive pas son raisonnement : envoyé comme « low ».'))
        levels.push(level('low'), level('medium'), level('high'))
        levels.push(level('xhigh', 'Envoyé comme « high », le maximum de gpt-oss.'), level('max', 'Envoyé comme « high », le maximum de gpt-oss.'))
      } else {
        levels.push(level('none', 'Raisonnement désactivé (think: false).'))
        for (const id of ['low', 'medium', 'high', 'xhigh', 'max']) levels.push(level(id, 'Ollama ne règle que l’activation : raisonnement activé.'))
      }
      break
    default:
      // LM Studio et serveurs compatibles OpenAI : `reasoning_effort`, traduit par le serveur
      // pour les modèles qui raisonnent (ignoré par les autres).
      levels.push(level('none', 'Raisonnement désactivé si le modèle le permet.'))
      levels.push(level('low'), level('medium'), level('high'), level('xhigh'))
      levels.push(level('max', type === 'lmstudio' ? 'Envoyé comme « xhigh », le maximum de LM Studio.' : 'Envoyé comme « xhigh ».'))
      break
  }
  const preserve = [
    { id: 'turn', label: PRESERVE_LABELS.turn, note: 'Le raisonnement de chaque étape repart avec la suivante, jusqu’à la fin du tour.' },
    { id: 'session', label: scope === 'chat' ? 'Toute la conversation' : PRESERVE_LABELS.session, note: type === 'openai-compatible' || type === 'llamacpp' ?'Le raisonnement des tours précédents est aussi renvoyé, avec preserve_thinking: true pour le gabarit (llama.cpp, vLLM) : meilleure continuité, contexte plus rempli.' : 'Le raisonnement des tours précédents est aussi renvoyé : meilleure continuité, contexte plus rempli.' },
    { id: 'off', label: PRESERVE_LABELS.off, note: 'Jamais renvoyé : le modèle repart de zéro à chaque étape.' },
  ]
  if (preserveNote) for (const p of preserve) p.note = preserveNote
  return { levels, preserve }
}

// --- LM Studio : ce que le serveur annonce et règle ---------------------------------------

// Option de LM Studio → niveau d'Hector.
const LMSTUDIO_LEVEL = { off: 'none', low: 'low', medium: 'medium', high: 'high', xhigh: 'xhigh', on: 'on' }
const LMSTUDIO_NAME = { off: 'Sans', low: 'Faible', medium: 'Moyen', high: 'Élevé', xhigh: 'Très élevé', on: 'Activé' }

/** Note de la conservation réglée par LM Studio (Preserve Thinking lu dans ses réglages). */
function lmstudioPreserveNote(p) {
  const on = p.value === true
  const effect = on ? 'Le raisonnement des tours précédents est renvoyé au modèle.' : 'Seul le raisonnement du tour en cours est renvoyé au modèle.'
  const state = on ? 'activé' : 'désactivé'
  if (p.source === 'user') return `Réglé dans LM Studio : Preserve Thinking ${state} dans les réglages de ce modèle. ${effect}`
  if (p.source === 'model') return `Réglé dans LM Studio : Preserve Thinking ${state} par défaut pour ce modèle (modifiable dans ses réglages). ${effect}`
  if (p.source === 'template') return `Valeur du gabarit du modèle (Preserve Thinking ${state})${p.configurable ? '' : ' ; LM Studio ne propose pas ce réglage pour ce modèle'}. ${effect}`
  if (p.remote) return `LM Studio tourne sur une autre machine : son réglage Preserve Thinking n’est pas lisible. ${effect}`
  return `LM Studio ne donne pas de réglage Preserve Thinking pour ce modèle. ${effect}`
}

/**
 * Choix d'un modèle LM Studio. `info` : `{ supported, options, default }` lu sur
 * /api/v1/models (null : inconnu → liste générique) ; `preserve` : `{ value, source,
 * configurable, remote? }` lu dans les réglages de LM Studio. La conservation n'est pas un
 * choix d'Hector (`preserve: []`) : `preserveFixed` dit ce que LM Studio a réglé.
 */
function lmstudioCapabilities(info, preserve, { scope = 'code' } = {}) {
  const p = preserve || {}
  const session = scope === 'chat' ? 'Toute la conversation' : PRESERVE_LABELS.session
  let levels
  if (!info) {
    levels = capabilities('lmstudio', '', { scope }).levels
  } else if (!info.supported) {
    levels = [level('default', 'D’après LM Studio, ce modèle ne raisonne pas : rien n’est envoyé.')]
  } else {
    const def = LMSTUDIO_NAME[info.default] || info.default
    levels = [level('default', `Rien n’est envoyé : LM Studio applique le réglage du modèle${def ? ` (${def})` : ''}.`)]
    // « on » d'un modèle à niveaux = son niveau par défaut : « Par défaut » le couvre.
    const graded = info.options.some((o) => o !== 'off' && o !== 'on')
    for (const o of info.options) {
      const id = LMSTUDIO_LEVEL[o]
      if (!id || (o === 'on' && graded) || levels.some((l) => l.id === id)) continue
      const note = o === 'off' ? 'Réflexion coupée (« off » de LM Studio).' : o === 'on' ? 'Réflexion activée (« on » de LM Studio).' : null
      levels.push(level(id, note))
    }
  }
  const label = p.value === true ? session : PRESERVE_LABELS.turn
  return { levels, preserve: [], preserveFixed: { label, note: lmstudioPreserveNote(p) } }
}

/** Règle de conservation qu'Hector applique pour LM Studio (session ou tour en cours). */
function lmstudioPreserve(preserve) {
  return preserve?.value === true ? 'session' : 'turn'
}

// --- llama.cpp : ce que llama-server annonce pour le gabarit chargé -------------------------
//
// /props → chat_template_caps : `reasoning_effort_levels` (niveaux que le gabarit rend
// distinctement, du plus bas au plus haut), `reasoning_effort_rejected` (refusés : 400),
// `supports_preserve_reasoning`. `reasoning_effort: none` coupe la réflexion quel que soit le
// gabarit (vérifié sur b13171 : Qwen4 rend alors « off » et ferme <think> d'emblée).

// Échelle de llama.cpp (--reasoning-effort), du plus bas au plus haut.
const LLAMACPP_ORDER = ['minimal', 'low', 'medium', 'high', 'xhigh', 'max']

/** Niveaux acceptés par le gabarit, dans l'ordre de llama.cpp ([] : inconnus). */
function llamacppLevels(caps) {
  const list = Array.isArray(caps?.reasoning_effort_levels) ? caps.reasoning_effort_levels : []
  return LLAMACPP_ORDER.filter((l) => list.includes(l))
}

/**
 * `reasoning_effort` envoyé à llama-server pour un niveau d'Hector (null : rien, le réglage
 * du serveur s'applique). `levels` : niveaux acceptés par le gabarit ; un niveau absent est
 * remplacé par le plus proche (le plus haut à égalité), pour ne pas être refusé.
 */
function llamacppEffort(level, levels = []) {
  if (level === 'default' || level === 'on' || !LEVELS.includes(level)) return null
  if (level === 'none') return 'none'
  if (!levels.length) return compatEffort(level)
  if (levels.includes(level)) return level
  const rank = LLAMACPP_ORDER.indexOf(level)
  let best = null
  for (const l of levels) {
    const d = Math.abs(LLAMACPP_ORDER.indexOf(l) - rank)
    if (best === null || d <= best.d) best = { l, d }
  }
  return best.l
}

const LLAMACPP_DEFAULT_NOTE = 'Rien n’est envoyé : llama-server applique son réglage (--reasoning-effort, sinon le défaut du gabarit du modèle) et son budget de réflexion (--reasoning-budget).'

/**
 * Choix d'un modèle servi par llama-server. `caps` : chat_template_caps de /props (null :
 * inconnu, modèle pas encore chargé en mode routeur → liste générique).
 */
function llamacppCapabilities(caps, { scope = 'code' } = {}) {
  const generic = capabilities('llamacpp', '', { scope })
  generic.levels[0] = level('default', LLAMACPP_DEFAULT_NOTE)
  if (!caps || typeof caps !== 'object') return generic
  const accepted = llamacppLevels(caps)
  // Gabarit qui lit le niveau sans annoncer de liste : niveaux génériques.
  let levels = generic.levels
  if (accepted.length || caps.supports_reasoning_effort !== true) {
    levels = [generic.levels[0], level('none', 'Réflexion coupée (reasoning_effort: none) si le modèle raisonne.')]
    for (const l of accepted) {
      // Pas de « minimal » chez Hector : il tient lieu de « Faible » si le gabarit n'a pas low.
      if (l === 'minimal') {
        if (!accepted.includes('low')) levels.push(level('low', 'Envoyé comme « minimal », le plus bas de ce modèle.'))
      } else {
        levels.push(level(l))
      }
    }
  }
  const preserve = generic.preserve
  const session = preserve.find((p) => p.id === 'session')
  if (caps.supports_preserve_reasoning === true) session.note = 'Le raisonnement des tours précédents est aussi renvoyé, avec preserve_thinking: true : le gabarit le replace dans l’historique. Meilleure continuité, contexte plus rempli.'
  else if (caps.supports_preserve_reasoning === false) session.note = 'D’après llama-server, le gabarit de ce modèle ne rend pas le raisonnement des tours précédents : même effet que « Tour en cours ».'
  return { levels, preserve }
}

module.exports = {
  LEVELS,
  PRESERVE,
  LEVEL_LABELS,
  PRESERVE_LABELS,
  ANTHROPIC_BUDGETS,
  normalizeLevel,
  normalizePreserve,
  validateLevel,
  validatePreserve,
  compatEffort,
  lmstudioEffort,
  lmstudioCapabilities,
  lmstudioPreserve,
  llamacppLevels,
  llamacppEffort,
  llamacppCapabilities,
  openaiEffort,
  ollamaThink,
  geminiThinking,
  capabilities,
}
