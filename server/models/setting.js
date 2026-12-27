'use strict'

// DAO réglages. Stockage clé/valeur dans la table `settings` (à la AnythingLLM
// system_settings), mais on regroupe ici l'objet de config applicative sous une
// seule clé JSON pour simplifier la lecture/écriture.

const { getDb } = require('../utils/database')
const { codeDefaults } = require('../utils/code/settings')
const { generationDefaults } = require('../utils/inference')
const { speechDefaults, normalizeSpeech } = require('../utils/speech/settings')

const KEY = 'app_settings'

/** Réglages par défaut (fusionnés au chargement pour absorber les nouvelles clés). */
function defaults() {
  return {
    // LM Studio par défaut : c'est le backend le plus simple à démarrer (serveur local intégré).
    activeProviderId: 'lmstudio',
    // Modèle actif global (rangé dans les Réglages). null = à choisir au 1er lancement.
    activeModel: null,
    // Onboarding au 1er démarrage.
    userName: '',
    onboarded: false,
    providers: [
      {
        id: 'ollama',
        type: 'ollama',
        label: 'Ollama',
        baseUrl: 'http://127.0.0.1:11434',
        enabled: true,
      },
      {
        id: 'lmstudio',
        type: 'lmstudio',
        label: 'LM Studio',
        baseUrl: 'http://127.0.0.1:1234/v1',
        enabled: true,
      },
    ],
    // Paramètres d'inférence : laissés au serveur du modèle par défaut (rien n'est
    // envoyé). Voir utils/inference.js.
    generation: generationDefaults(),
    // Version des prompts du Chat et d'Hector Code (utils/modelSize.js, profileSetting) :
    // 'small' = la version détaillée pour tous les modèles (défaut depuis le 18 déc. 2026),
    // 'auto' = d'après la taille du modèle, 'large' = la version courte pour tous.
    promptProfile: 'small',
    tools: {
      enabled: false,
      webFetch: false,
      webSearch: false,
      // Vide tant que l'utilisateur n'a pas choisi : une installation qui avait déjà
      // renseigné searxngUrl garde ainsi son moteur, sans bascule silencieuse.
      searchProvider: '',
      searxngUrl: '',
      searchApiKey: '',
      searchEngineId: '',
      files: true,
      widgets: true,
      weather: false,
      places: false,
      placesProvider: 'osm',
      googlePlacesKey: '',
      sports: false,
      sportsProvider: 'connector',
      sportsUrl: '',
      sportsApiKey: '',
      research: false,
      // Tâches planifiées créées par Hector à la demande (utils/tools/schedules.js).
      schedules: true,
      // Navigateur intégré : un navigateur par discussion (utils/tools/browser.js).
      browser: true,
      // Exécution de code JavaScript dans un bac à sable (utils/tools/code.js).
      codeExecution: true,
      mcpServers: [],
    },
    // Confidentialité / mémoire (préférences ; moteur de mémoire à venir).
    privacy: {
      searchConversations: true,
      generateMemory: true,
    },
    // Instructions personnalisées : [{ id, title, text, enabled, scope }] (utils/customInstructions.js).
    customInstructions: [],
    // Hector Code (agent de programmation) : voir utils/code/settings.js.
    code: codeDefaults(),
    // Reconnaissance vocale (modèle choisi, langue) : voir utils/speech/settings.js.
    speech: speechDefaults(),
    // Connecteurs (serveurs MCP du chat et d'Hector Code) : voir utils/connectors.
    // Modifiés par /api/connectors seulement (jamais par POST /api/settings).
    connectors: [],
    // Applications OAuth partagées des connecteurs ({ google: { clientId, clientSecret } }).
    connectorApps: {},
  }
}

// Fusion d'une instance de fournisseur. Clé API : absente ou '' = CONSERVER la clé
// enregistrée (le renderer ne la connaît jamais) ; null = l'effacer.
function mergeProvider(current = {}, patch = {}) {
  const next = { ...current, ...patch }
  if (patch.apiKey === undefined || patch.apiKey === '') {
    if (current.apiKey) next.apiKey = current.apiKey
    else delete next.apiKey
  } else if (patch.apiKey === null) delete next.apiKey
  // Champs d'affichage calculés : jamais stockés.
  delete next.hasApiKey
  delete next.apiKeyHint
  if (patch.options !== undefined) next.options = patch.options && typeof patch.options === 'object' ? { ...patch.options } : undefined
  if (!next.options || !Object.keys(next.options).length) delete next.options
  return next
}

function merge(base, patch) {
  const out = { ...base, ...patch }
  if (patch.providers) {
    const byId = new Map(base.providers.map((p) => [p.id, p]))
    for (const p of patch.providers) {
      if (!p || typeof p.id !== 'string') continue
      byId.set(p.id, mergeProvider(byId.get(p.id), p))
    }
    out.providers = Array.from(byId.values())
  }
  if (patch.generation) {
    out.generation = { ...base.generation, ...patch.generation }
  }
  if (patch.privacy) {
    out.privacy = { ...base.privacy, ...patch.privacy }
  }
  if (patch.tools) out.tools = { ...base.tools, ...patch.tools }
  if (patch.speech !== undefined) out.speech = normalizeSpeech(patch.speech, base.speech)
  // Fusion superficielle : les sous-objets (permissions, projectRules, hooks)
  // sont remplacés en entier par le client, qui envoie toujours leur forme complète.
  if (patch.code) {
    out.code = { ...base.code, ...patch.code }
    // Valeurs secrètes des serveurs MCP renvoyées masquées par GET : la valeur enregistrée est gardée.
    if (Array.isArray(patch.code.mcpServers)) out.code.mcpServers = unmaskMcpServers(patch.code.mcpServers, base.code?.mcpServers)
  }
  return out
}

// --- Secrets des serveurs MCP de Hector Code ---------------------------------------------
// En-têtes et variables d'environnement dont le nom évoque un secret : jamais renvoyés en
// clair à l'interface (« •••• » + 4 derniers caractères) ; renvoyer le masque tel quel les garde.

const SECRET_NAME_RE = /token|key|secret|passw|pwd|auth|bearer|cookie|credential|session/i
const MASK = '••••'

function maskValue(value) {
  const v = String(value ?? '')
  return v ? `${MASK}${v.length > 8 ? v.slice(-4) : ''}` : ''
}

function maskMap(map) {
  if (!map || typeof map !== 'object' || Array.isArray(map)) return map
  const out = {}
  for (const [k, v] of Object.entries(map)) out[k] = SECRET_NAME_RE.test(k) && typeof v === 'string' ? maskValue(v) : v
  return out
}

function unmaskMap(next, previous) {
  if (!next || typeof next !== 'object' || Array.isArray(next)) return next
  const out = {}
  for (const [k, v] of Object.entries(next)) {
    const old = previous && typeof previous === 'object' ? previous[k] : undefined
    out[k] = typeof v === 'string' && v.startsWith(MASK) && typeof old === 'string' && maskValue(old) === v ? old : v
  }
  return out
}

function unmaskMcpServers(list, previous) {
  const byName = new Map((Array.isArray(previous) ? previous : []).filter((s) => s && typeof s.name === 'string').map((s) => [s.name, s]))
  return list.map((s) => {
    if (!s || typeof s !== 'object') return s
    const old = byName.get(s.name)
    const out = { ...s }
    if (s.headers) out.headers = unmaskMap(s.headers, old?.headers)
    if (s.env) out.env = unmaskMap(s.env, old?.env)
    return out
  })
}

function maskMcpServers(list) {
  return (Array.isArray(list) ? list : []).map((s) => {
    if (!s || typeof s !== 'object') return s
    const out = { ...s }
    if (s.headers) out.headers = maskMap(s.headers)
    if (s.env) out.env = maskMap(s.env)
    return out
  })
}

function loadSettings() {
  const row = getDb().prepare('SELECT value FROM settings WHERE key = ?').get(KEY)
  let stored = {}
  if (row) {
    try {
      stored = JSON.parse(row.value)
    } catch {
      stored = {}
    }
  }
  const merged = merge(defaults(), stored)
  // Anciens serveurs MCP de l'onglet « Outils du chat » : devenus des connecteurs.
  if (Array.isArray(merged.tools?.mcpServers) && merged.tools.mcpServers.length) {
    const { connectors } = require('../utils/connectors').migrateLegacy(merged)
    merged.connectors = connectors
    merged.tools = { ...merged.tools, mcpServers: [] }
  }
  // Les fournisseurs par défaut (Ollama, LM Studio) sont refusionnés à chaque lecture :
  // ceux que l'utilisateur a supprimés sont mémorisés pour ne pas réapparaître.
  const removed = new Set(Array.isArray(merged.removedProviders) ? merged.removedProviders : [])
  if (removed.size) merged.providers = merged.providers.filter((p) => !removed.has(p.id))
  return merged
}

function saveSettings(patch) {
  const next = merge(loadSettings(), patch || {})
  getDb()
    .prepare(
      `INSERT INTO settings (key, value) VALUES (?, ?)
       ON CONFLICT(key) DO UPDATE SET value = excluded.value`
    )
    .run(KEY, JSON.stringify(next))
  return next
}

function getProvider(id) {
  return loadSettings().providers.find((p) => p.id === id)
}

// --- Fournisseurs : vue publique et CRUD ------------------------------------------------

/** Instance telle que vue par le renderer : jamais la clé, seulement son existence et ses 4 derniers caractères. */
function publicProvider(p) {
  const { apiKey, ...rest } = p || {}
  const key = typeof apiKey === 'string' ? apiKey.trim() : ''
  return { ...rest, enabled: rest.enabled !== false, hasApiKey: !!key, apiKeyHint: key ? `…${key.slice(-4)}` : '' }
}

/** Réglages sans aucune clé API de fournisseur LLM (réponse de GET/POST /api/settings). */
function maskSettings(s) {
  const out = { ...s, providers: (s.providers || []).map(publicProvider) }
  if (s.code && Array.isArray(s.code.mcpServers)) out.code = { ...s.code, mcpServers: maskMcpServers(s.code.mcpServers) }
  if (Array.isArray(s.connectors)) out.connectors = s.connectors.map((c) => require('../utils/connectors').masked(c))
  if (s.connectorApps) out.connectorApps = require('../utils/connectors').publicApps(s)
  return out
}

/** Identifiant libre dérivé du type : « anthropic », puis « anthropic-2 »… */
function nextProviderId(type, providers) {
  const base = String(type || 'provider').toLowerCase().replace(/[^a-z0-9-]/g, '-').replace(/-+/g, '-').replace(/^-|-$/g, '') || 'provider'
  const taken = new Set(providers.map((p) => p.id))
  if (!taken.has(base)) return base
  for (let i = 2; ; i++) if (!taken.has(`${base}-${i}`)) return `${base}-${i}`
}

/** Crée une instance ({ type, label, baseUrl, apiKey?, options?, enabled? }) ; renvoie la config complète. */
function createProvider(config) {
  const current = loadSettings()
  const id = nextProviderId(config.type, current.providers)
  const provider = mergeProvider({}, { enabled: true, ...config, id })
  // Un fournisseur par défaut supprimé puis recréé reprend sa place.
  const removedProviders = (current.removedProviders || []).filter((r) => r !== id)
  saveSettings({ providers: [provider], removedProviders })
  return getProvider(id)
}

/** Met à jour une instance existante (sémantique de clé de mergeProvider) ; null si introuvable. */
function updateProvider(id, patch) {
  if (!getProvider(id)) return null
  const { id: _ignored, type: _type, ...rest } = patch || {}
  saveSettings({ providers: [{ ...rest, id }] })
  return getProvider(id)
}

/**
 * Supprime une instance. Si c'était le fournisseur actif, l'actif passe au premier
 * fournisseur restant activé (modèle à rechoisir). Renvoie les réglages ou null.
 */
function deleteProvider(id) {
  const s = loadSettings()
  if (!s.providers.some((p) => p.id === id)) return null
  const providers = s.providers.filter((p) => p.id !== id)
  const isDefault = defaults().providers.some((p) => p.id === id)
  const next = { ...s, providers, removedProviders: [...new Set([...(s.removedProviders || []), ...(isDefault ? [id] : [])])] }
  if (s.activeProviderId === id) {
    next.activeProviderId = (providers.find((p) => p.enabled !== false) || providers[0])?.id || null
    next.activeModel = null
  }
  getDb()
    .prepare(
      `INSERT INTO settings (key, value) VALUES (?, ?)
       ON CONFLICT(key) DO UPDATE SET value = excluded.value`
    )
    .run(KEY, JSON.stringify(next))
  return next
}

module.exports = {
  defaults, loadSettings, saveSettings, getProvider,
  publicProvider, maskSettings, createProvider, updateProvider, deleteProvider,
}
