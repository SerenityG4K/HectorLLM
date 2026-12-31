'use strict'

// Fenêtre de contexte que demande une session Hector Code.
//
// Ses instructions et ses outils partent à chaque appel du modèle : environ 28 000 jetons avant le
// premier mot. Un modèle local chargé à 4k, 8k ou 16k (réglages par défaut courants) ne peut donc
// rien faire, même répondre à « Bonjour ». L'interface le dit avant l'envoi (GET /sessions/:id et
// /sessions/:id/context, champ `contextNeed`), le moteur le dit quand le modèle refuse, et il ne
// résume pas une conversation dont le résumé ne tiendrait pas non plus.
//
// Avant le premier tour, le prompt système et les outils sont estimés tels qu'ils seraient
// construits (sans interroger git ni les serveurs MCP) ; ensuite, ce sont ceux de la session.

const { createHash } = require('node:crypto')
const context = require('./context')
const prompt = require('./prompt')
const registry = require('./tools')
const modelSize = require('../modelSize')

/** Les tailles annoncées sont des multiples de 4k. */
const STEP = 4096
/** Une courte demande, les rappels qui l'accompagnent et une courte réponse. */
const FIRST_EXCHANGE = 2000
/** De quoi lire quelques fichiers avant le premier résumé automatique. */
const WORK_ROOM = 12000
/** Taille conseillée au moins. */
const ADVISED = 65536
/** Au-delà de l'estimation à 3 caractères par jeton, le compte du modèle n'est plus crédible. */
const RATE_MAX = 1.1
const MEMO_MAX = 16

// Des nombres seulement : aucun prompt n'est gardé en mémoire.
const estimates = new Map() // empreinte de ce qui compose le prompt et les outils → { system, tools }
const sessionTools = new Map() // session → { key, tokens } : outils de son dernier tour, serveurs MCP compris
const rates = new Map() // modèle → jetons comptés par le modèle / jetons estimés

const digest = (value) => createHash('sha1').update(JSON.stringify(value)).digest('base64')

/** Ce qui, dans les réglages, change le prompt ou les outils (ni les fournisseurs, ni les dossiers récents). */
function toolsKey(settings, profile) {
  const { providers, activeProviderId, activeModel, generation, code, ...rest } = settings || {}
  const { recentDirs, projectRules, ...codeRest } = code || {}
  return digest([profile, rest, codeRest])
}

const rateKey = (provider, model) => `${provider?.constructor?.type || ''}|${provider?.baseUrl || ''}|${model || ''}`

/** Jetons réels probables d'une estimation : le compte du modèle s'il en a donné un, sinon USAGE_FLOOR. */
function realTokens(provider, model, estimated) {
  return Math.round(estimated * (rates.get(rateKey(provider, model)) ?? context.USAGE_FLOOR))
}

/** Compte rendu par le modèle pour un envoi estimé à `estimated` jetons. */
function learn(provider, model, estimated, counted) {
  if (!(estimated > 0) || !(counted > 0)) return
  // Plancher : un serveur peut ne pas compter ce que son cache lui a évité de relire (Ollama).
  rates.set(rateKey(provider, model), Math.min(RATE_MAX, Math.max(context.USAGE_FLOOR, counted / estimated)))
}

/** Outils envoyés par le tour d'une session, serveurs MCP compris. */
function noteTools(sessionId, { settings, profile, tokens }) {
  sessionTools.set(sessionId, { key: toolsKey(settings, profile), tokens })
}

function forget(sessionId) {
  sessionTools.delete(sessionId)
}

/** Prompt et outils d'une session sans tour, estimés comme le moteur les construira. */
async function estimateParts(session, { settings, info, profile, memoryFiles }) {
  const { root } = session
  let shellInfo = null
  let agents = null
  try { shellInfo = require('./tools/shell').detectShells() } catch { /* aucun shell */ }
  try { agents = require('./agents').listAgents(root) } catch { /* agents intégrés seulement */ }
  const toolset = registry.buildToolset({ settings, shellInfo, agents, root, profile })
  const system = await prompt.buildSystemPrompt({
    root, dirs: [root, ...(session.dirs || [])], cwd: session.cwd || root, shellInfo, model: session.model, provider: info,
    settings, date: new Date(), tools: toolset.tools, profile, memoryFiles,
    git: { isRepo: prompt.hasDotGit(root), status: '', recentCommits: '' },
  })
  return { system: context.estimateTokens(system), tools: context.estimateTokens(JSON.stringify(toolset.definitions)) }
}

/** Jetons estimés de la partie fixe (prompt système et outils) du prochain envoi d'une session. */
async function fixedEstimate(session, { settings, provider, info, model }) {
  const setting = modelSize.profileSetting(settings)
  const stored = session.state?.promptProfile
  // Même règle que le moteur (Turn.prepare) : le prompt figé sert tant que sa version convient.
  const frozen = !!session.systemPrompt && (setting === 'auto' || stored === setting)
  const profile = frozen && stored ? stored : (await modelSize.chooseProfile({ settings, provider, model, isLocal: info?.isLocal })).profile
  const key = toolsKey(settings, profile)
  const used = sessionTools.get(session.id)
  const tools = used?.key === key ? used.tokens : null
  const system = frozen ? context.estimateTokens(session.systemPrompt) : null
  if (system !== null && tools !== null) return system + tools

  const memoryFiles = prompt.loadMemoryFiles(session.root)
  const id = digest([key, session.root, session.dirs, session.cwd, model, info, memoryFiles])
  let parts = estimates.get(id)
  if (!parts) {
    parts = await estimateParts({ ...session, model }, { settings, info, profile, memoryFiles })
    estimates.set(id, parts)
    if (estimates.size > MEMO_MAX) estimates.delete(estimates.keys().next().value)
  }
  return (system ?? parts.system) + (tools ?? parts.tools)
}

const roundUp = (n) => Math.ceil(n / STEP) * STEP

/** « 8k » : tailles données en milliers de 1 024 jetons, comme dans LM Studio et Ollama. */
function short(n) {
  return `${Math.round(n % 1000 === 0 ? n / 1000 : n / 1024)}k`
}

/** Comment obtenir une fenêtre de `n` jetons, dans le serveur du modèle. */
function advice(info, n) {
  const size = `${short(n)} ou plus`
  switch (info?.type) {
    case 'lmstudio': return `rechargez-le dans LM Studio avec ${size}`
    case 'ollama': return `donnez-lui ${size} dans les réglages d’Ollama (« Context length », ou OLLAMA_CONTEXT_LENGTH=${n})`
    case 'llamacpp': return `relancez llama-server avec ${size} (-c ${n})`
    default: return info?.isLocal === false ? `choisissez un modèle qui en offre ${size}` : `relancez son serveur avec ${size}`
  }
}

/**
 * Ce que demande une partie fixe de `fixed` jetons :
 *  - `minimum` : en dessous, même un premier message ne tient pas ;
 *  - `comfortable` : en dessous, la conversation est résumée presque aussitôt ;
 *  - `advice` : quoi faire dans le serveur du modèle (suite d'une phrase).
 */
function needOf(fixed, info) {
  // Fenêtre dont la part utile (context.usableContext) laisse WORK_ROOM à la conversation.
  const work = fixed + WORK_ROOM
  const comfortable = roundUp(Math.min(work / 0.75, work + 20000))
  let advised = ADVISED
  while (advised < comfortable) advised *= 2
  return { fixed, minimum: roundUp(fixed + FIRST_EXCHANGE), comfortable, advice: advice(info, advised) }
}

/** Besoin d'une session Hector ; `model` : le sien ou le modèle actif, `info` : { type, label, isLocal }. */
async function forSession(session, { settings, provider, info, model }) {
  return needOf(realTokens(provider, model, await fixedEstimate(session, { settings, provider, info, model })), info)
}

/**
 * Phrase (sans point final) pour une fenêtre que la partie fixe remplit déjà. `window` : fenêtre
 * chargée, null si le serveur ne la dit pas.
 */
function tooSmall(need, { window = null, info }) {
  const what = window && window < need.minimum
    ? `Ce modèle ${info?.isLocal === false ? 'n’a que' : 'est chargé avec'} ${short(window)} de contexte. Hector Code en demande au moins ${short(need.minimum)}`
    : `Le contexte de ce modèle${window ? ` (${short(window)})` : ''} est trop petit pour Hector Code`
  return `${what} : ${need.advice}`
}

/** Erreur d'un tour que le modèle a refusé pour cette raison ; `detail` : ce qu'a dit son serveur. */
function refusal(need, { window, info, detail }) {
  const raw = String(detail || '').replace(/\s+/g, ' ').trim().slice(0, 240)
  return `${tooSmall(need, { window, info })}, puis renvoyez votre message.${raw ? ` Détail : ${raw}` : ''}`
}

module.exports = { forSession, needOf, realTokens, learn, noteTools, forget, tooSmall, refusal }
