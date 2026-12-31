'use strict'

// Erreurs d'un serveur lancé par l'utilisateur (Ollama, LM Studio, llama.cpp, serveur compatible
// OpenAI sur cette machine ou son réseau). Les causes ne sont pas celles d'un service distant :
// serveur éteint, modèle pas chargé, mémoire, fenêtre choisie au chargement. Le message dit quoi
// faire dans CE serveur ; errors.js l'assemble avec le détail d'origine.

/** Gestes propres à chaque serveur (COMPATIBLE : vLLM, LocalAI… servis par le type générique). */
const SERVERS = {
  ollama: {
    start: 'Démarrez Ollama (l’application, ou « ollama serve » dans un terminal), puis réessayez.',
    address: 'par défaut : http://127.0.0.1:11434',
    missing: (model) => `téléchargez-le${model ? ` (« ollama pull ${model} »)` : ''} ou choisissez un modèle de la liste`,
    // La fenêtre se règle pour tout le serveur, qui l'applique au chargement suivant.
    window: 'Agrandissez la fenêtre (« Context length » dans les réglages d’Ollama, ou OLLAMA_CONTEXT_LENGTH) puis rechargez le modèle',
    auth: (http) => `Ollama demande une connexion à votre compte pour ce modèle${http} : lancez « ollama signin » dans un terminal, puis réessayez.`,
  },
  lmstudio: {
    start: 'Ouvrez LM Studio et démarrez son serveur local (onglet Developer), puis réessayez.',
    address: 'par défaut : http://127.0.0.1:1234/v1',
    missing: () => 'téléchargez-le dans LM Studio ou choisissez un modèle de la liste',
    window: 'Rechargez le modèle dans LM Studio avec une fenêtre plus grande (« Context Length »)',
  },
  llamacpp: {
    start: 'Lancez llama-server, puis réessayez.',
    address: 'par défaut : http://127.0.0.1:8080/v1',
    missing: () => 'choisissez un modèle de la liste',
    window: 'Relancez llama-server avec une fenêtre plus grande (option -c)',
  },
}
const COMPATIBLE = {
  start: 'Démarrez-le, puis réessayez.',
  address: 'elle finit en général par /v1',
  missing: () => 'choisissez un modèle de la liste',
  window: 'Relancez le serveur avec une fenêtre plus grande',
}

const MEMORY_RE = /requires more (system )?memory|out of memory|OutOfDeviceMemory|insufficient (system |gpu )?(memory|resources)|not enough (gpu |system )?(memory|vram)|(unable|failed) to allocate|cudaMalloc/i
const CRASH_RE = /(error|failed|unable|failure)\b.{0,20}\bload(ing)?\b.{0,20}\bmodel|runner\b.{0,60}\b(terminated|stopped|no longer running)|waiting for .{0,20}runner|model has crashed|exit (code|status)/i
const UNLOADED_RE = /no models? (is |are )?(currently )?loaded|model (is |was |has been )?(unloaded|not loaded)/i
const MISSING_RE = /\bmodel\b.{0,200}?\b(not found|does not exist)|model_not_found|try pulling it|invalid model (identifier|name)/i
const TOOLS_RE = /not support (tools?|function)|tools? param requires/i
const IMAGES_RE = /not support (images?|vision)|(images?|vision)\b.{0,30}\bnot support|vision add-on|required for image input|mmproj/i
const THINKING_RE = /not support (thinking|reasoning)|think value/i
const LOADING_RE = /^loading model|model is (still |currently )?(being loaded|loading)/i

/** Vrai pour une adresse de cette machine (localhost, 127.x.x.x, ::1, 0.0.0.0). */
function isLocalHost(hostname) {
  const h = String(hostname || '').toLowerCase().replace(/^\[|\]$/g, '')
  return h === 'localhost' || h.endsWith('.localhost') || h === '::1' || h === '0.0.0.0' || /^127(\.\d{1,3}){3}$/.test(h) || h === '::ffff:127.0.0.1'
}

/** Vrai pour cette machine ou une autre du même réseau (adresse privée, nom sans domaine public). */
function isPrivateHost(hostname) {
  const h = String(hostname || '').toLowerCase().replace(/^\[|\]$/g, '')
  if (!h) return false
  return isLocalHost(h) || /^(10|192\.168|172\.(1[6-9]|2\d|3[01])|169\.254|100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7]))\./.test(h) ||
    /^(f[cd][0-9a-f]{2}|fe80):/.test(h) || /\.(local|lan|home|internal)$/.test(h) || !/[.:]/.test(h)
}

/** Serveur de l'utilisateur (ses gestes), ou null pour un service distant. */
function localServer({ type, baseUrl } = {}) {
  if (type !== 'openai-compatible') return SERVERS[type] || null
  try { return isPrivateHost(new URL(baseUrl).hostname) ? COMPATIBLE : null } catch { return null }
}

/**
 * Catégorie d'une erreur de serveur local, à partir de celle d'errors.classify (`generic`).
 * `memory` et `unsupported` s'ajoutent aux siennes : réessayer n'y changerait rien.
 */
function classifyLocal(generic, { status = null, detail = '', code = '' }) {
  const text = `${code} ${detail}`
  if (MEMORY_RE.test(text)) return 'memory'
  if (['context', 'auth', 'permission', 'quota'].includes(generic)) return generic
  if (CRASH_RE.test(detail)) return status && status < 500 ? 'request' : 'server'
  if (UNLOADED_RE.test(text) || MISSING_RE.test(text)) return 'model'
  if (TOOLS_RE.test(text) || IMAGES_RE.test(text) || THINKING_RE.test(text)) return 'unsupported'
  if (status === 503 || LOADING_RE.test(detail)) return 'overloaded'
  return generic
}

const NEEDED = [/request \(?(\d+) tokens/i, /n_keep\D{0,4}(\d+)/i, /keep the first (\d+) tokens/i, /requested (\d+) tokens/i, /request has (\d+) input tokens/i]
const LIMIT = [/context size \((\d+)/i, /n_ctx\D{0,4}(\d+)/i, /context length (?:of (?:only )?|is )(\d+)/i]
const firstNumber = (list, text) => list.map((re) => Number(re.exec(text)?.[1])).find((n) => n > 0) ?? null

/** Jetons demandés et fenêtre chargée d'après l'erreur (champs du serveur, sinon son texte). */
function contextSizes({ detail = '', promptTokens = null, contextTokens = null }) {
  return { needed: promptTokens ?? firstNumber(NEEDED, detail), limit: contextTokens ?? firstNumber(LIMIT, detail) }
}

/** Nom lisible d'un modèle : llama-server l'identifie souvent par le chemin de son fichier. */
function modelName(model) {
  const id = String(model || '')
  return /[\\/]/.test(id) && /\.gguf$/i.test(id) ? id.split(/[\\/]/).pop().replace(/\.gguf$/i, '') : id
}

const count = (n) => Number(n).toLocaleString('fr-FR')

/** Message pour un serveur local, ou null (celui d'errors.describe convient). */
function describeLocal(kind, { server, label, model, status, code = '', detail = '', promptTokens, contextTokens }) {
  const http = status ? ` (HTTP ${status})` : ''
  const name = model ? `« ${modelName(model)} »` : null
  const text = `${code} ${detail}`
  switch (kind) {
    case 'context': {
      const { needed, limit } = contextSizes({ detail, promptTokens, contextTokens })
      const what = needed && limit && needed >= limit
        ? `la conversation demande au moins ${count(needed)} jetons, mais le modèle est chargé avec ${count(limit)}`
        : `la conversation dépasse la fenêtre du modèle${limit ? `, chargé avec ${count(limit)} jetons` : ' chargé'}`
      // « context window » : repère du moteur d'Hector Code, qui résume alors l'historique.
      return `Contexte trop long pour ${name || 'ce modèle'} : ${what} (context window). ${server.window}, ou raccourcissez la conversation.`
    }
    case 'memory': return `Pas assez de mémoire pour ${name || 'ce modèle'} : fermez d’autres programmes ou déchargez d’autres modèles, sinon choisissez un modèle plus petit ou une fenêtre plus courte.`
    case 'model':
      if (UNLOADED_RE.test(text)) return `${name ? `Le modèle ${name} n’est pas` : 'Aucun modèle n’est'} chargé dans ${label} : chargez-${name ? 'le' : 'en un'}, puis réessayez.`
      // 404 sans rapport avec un modèle : mauvaise adresse, ou un autre programme sur ce port.
      if (status === 404 && !MISSING_RE.test(text)) return `${label} ne répond pas à cette adresse${http} : vérifiez-la dans Réglages › Fournisseurs (${server.address}).`
      return `Le modèle ${name || 'demandé'} est introuvable dans ${label} : ${server.missing(model)}.`
    case 'unsupported':
      if (/param requires/i.test(text)) return `${label} n’accepte pas les outils sans l’option --jinja : relancez-le avec elle.`
      if (TOOLS_RE.test(text)) return `${name || 'Ce modèle'} ne sait pas utiliser les outils : choisissez un modèle qui les prend en charge.`
      if (THINKING_RE.test(text)) return `${name || 'Ce modèle'} n’accepte pas ce niveau de raisonnement : remettez-le sur « Par défaut ».`
      return `${name || 'Ce modèle'} ne lit pas les images : retirez-les ou choisissez un modèle qui les lit.`
    case 'overloaded':
      return LOADING_RE.test(detail)
        ? `${label} charge encore le modèle : réessayez dans un instant.`
        : `${label} est occupé${http} : réessayez quand il aura fini les demandes en cours.`
    case 'auth':
    case 'permission':
      if (server.auth) return kind === 'auth' ? server.auth(http) : `${label} refuse l’accès${http}.`
      return `${label} exige un jeton d’API valide${http} : renseignez-le dans Réglages › Fournisseurs.`
    case 'server':
    case 'request':
      if (CRASH_RE.test(detail)) return `${label} n’a pas pu faire tourner ${name || 'le modèle'}${http} : rechargez-le. Si l’erreur revient, la mémoire est trop juste ou le fichier du modèle est abîmé.`
      return kind === 'server' ? `${label} a rencontré une erreur${http} : réessayez, puis redémarrez le serveur si elle revient.` : `${label} a refusé la requête${http}.`
    default: return null
  }
}

/** Que faire quand un serveur local ne répond pas. */
function describeUnreachable({ server, hostname, timedOut }) {
  if (timedOut) return 'le serveur n’a pas répondu à temps. Il charge peut-être un modèle ou traite une autre demande : réessayez dans un instant.'
  return isLocalHost(hostname)
    ? `le serveur ne répond pas sur ce port. ${server.start}`
    : 'le serveur ne répond pas à cette adresse. Vérifiez qu’il est démarré sur l’autre machine et qu’il accepte les connexions du réseau.'
}

/** Détail d'origine court ; du JSON ou une page HTML n'apprennent rien à l'utilisateur. */
function shortDetail(detail) {
  const s = String(detail || '').trim()
  if (/^[[{<]/.test(s)) return ''
  return s.length > 240 ? s.slice(0, 240).replace(/\s+\S*$/, '') + '…' : s
}

module.exports = { localServer, classifyLocal, describeLocal, describeUnreachable, shortDetail, isLocalHost }
