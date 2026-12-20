'use strict'

// Réglages de Hector Code (clé `code` des réglages applicatifs).
// Un seul endroit décrit leur forme, leurs valeurs par défaut et leur validation :
// models/setting.js les fusionne, endpoints/settings.js les valide.

const MODES = ['default', 'acceptEdits', 'plan', 'bypassPermissions']

function codeDefaults() {
  return {
    // Mode de permission d'une nouvelle session.
    defaultMode: 'default',
    // null = reprendre settings.generation.temperature.
    temperature: null,
    // Garde-fou par tour utilisateur (un agent de code enchaîne beaucoup d'appels).
    maxTurnToolCalls: 150,
    // Compaction automatique du contexte au-delà de ce ratio de la fenêtre du modèle.
    autoCompact: true,
    compactThreshold: 0.8,
    // Outils web propres à Hector Code (le fournisseur de recherche reste celui
    // configuré dans Réglages · Outils du chat).
    webSearch: true,
    webFetch: true,
    // Délai par défaut d'une commande shell (ms) ; le modèle peut demander jusqu'à 10 min.
    bashTimeoutMs: 120000,
    // Règles globales, syntaxe Claude Code : « Bash(npm test:*) », « Edit », « WebFetch(domain:x) ».
    permissions: { allow: [], deny: [] },
    // Règles « toujours autoriser dans ce projet », rangées ICI et non dans le dépôt :
    // un dépôt cloné ne peut donc pas s'auto-accorder des droits. { [racineAbsolue]: { allow: [] } }
    projectRules: {},
    // Derniers dossiers ouverts (10 max, plus récent d'abord).
    recentDirs: [],
    // Hooks façon Claude Code (réglages utilisateur uniquement, jamais ceux d'un dépôt) :
    // { PreToolUse: [{ matcher: 'Bash', hooks: [{ type: 'command', command: '...', timeout: 60 }] }], ... }
    hooks: {},
    // Chemin du binaire Claude Code officiel (moteur « Claude Code · abonnement ») ;
    // vide = détection automatique (PATH, ~/.local/bin, npm global).
    claudeCodePath: '',
    // Suivi des tâches du modèle : 'todo' (TodoWrite, une liste réécrite à chaque appel) ou
    // 'tasks' (TaskCreate / TaskGet / TaskList / TaskUpdate, avec dépendances).
    taskTools: 'todo',
    // Outils chargés à la demande (ToolSearch) : 'auto' = quand les outils rarement utiles
    // pèseraient plus de 10 % de la fenêtre du modèle ; 'always' ; 'never' (tout est envoyé).
    toolSearch: 'auto',
    // Réveil automatique d'une session inactive quand une tâche en arrière-plan se termine.
    autoWake: true,
    // Tâches planifiées (CronCreate…, /loop) ; les tâches existantes restent listables.
    cron: true,
    // Notifications de bureau (outil PushNotification).
    pushNotifications: true,
    // Intelligence de code (outil LSP, diagnostics après une modification).
    lsp: true,
    // Serveurs de langage ajoutés par l'utilisateur :
    // [{ name, command, args: [], extensions: ['.vue'], languageId?: 'vue' }]
    lspServers: [],
    // Serveurs MCP de Hector Code (réglages utilisateur) :
    // [{ name, type: 'stdio', command, args: [], env: {}, enabled }] ou
    // [{ name, type: 'http' | 'sse', url, headers: {}, enabled }] — en-têtes et variables
    // secrets renvoyés masqués à l'interface (models/setting.js, maskSettings).
    mcpServers: [],
    // Serveurs MCP déclarés par un projet (.mcp.json) : décision de l'utilisateur par projet.
    // { [racineAbsolue]: { [nomDuServeur]: 'approved' | 'denied' } }
    mcpProjectServers: {},
    // Outil Workflow (orchestration de sous-agents par un script) et nombre de sous-agents
    // simultanés (null = automatique : 1 avec un modèle local, 4 avec un fournisseur cloud).
    workflow: true,
    workflowConcurrency: null,
    // « Code Mode » de Claude Code : outil REPL, où le modèle écrit du JavaScript qui appelle
    // les outils (await Read({ … })) au lieu d'appels un par un. Désactivé par défaut.
    codeMode: false,
    // Mode Auto (identifiant historique « acceptEdits ») : modèle qui juge les actions qui
    // demanderaient l'accord de l'utilisateur. null = le modèle de la session ;
    // sinon { providerId, model } (essais Qwen4, n° 25, choix de l'utilisateur du 16 déc. 2026).
    autoModeModel: null,
    // Vérification des verdicts du mode Auto (demande de l'utilisateur du 18 déc. 2026) : un second
    // modèle, de préférence spécialisé dans les décisions, relit chaque verdict du classifieur.
    // D'accord : le verdict s'applique ; en désaccord : la question repasse à l'utilisateur.
    // null = pas de vérification (le verdict du classifieur s'applique seul) ; sinon { providerId, model }.
    autoModeVerifierModel: null,
    // Mode orchestrateur : un agent extérieur pilote les sessions par MCP
    // (/api/code/orchestrator/mcp). Désactivé par défaut.
    orchestrator: false,
    // Navigateur intégré (docs/contrat-navigateur.md) : outils Browser* et Preview*.
    browser: true,
    // 'auto' = panneau de la fenêtre d'Hector quand elle est connectée, sinon Edge sans
    // fenêtre ; 'pane' = panneau seulement ; 'headless' = Edge sans fenêtre seulement.
    browserBackend: 'auto',
    // Exécutable Chromium du mode sans fenêtre ('' = Edge puis Chrome détectés).
    browserPath: '',
    // Terminal intégré (docs/contrat-terminal.md) : panneau de shells et outils Terminal*.
    terminal: true,
    // Contrôle de l'ordinateur (docs/contrat-ordinateur.md) : outils Computer*, Windows seulement.
    computerUse: true,
    // Shell d'un nouvel onglet : 'auto' (pwsh sinon powershell sous Windows, $SHELL sinon bash
    // ailleurs), un identifiant (pwsh, powershell, cmd, bash, zsh, sh) ou le chemin d'un exécutable.
    terminalShell: 'auto',
    // Lignes d'historique de chaque onglet (émulateur du serveur).
    terminalScrollback: 5000,
  }
}

const TASK_TOOLS = ['todo', 'tasks']
const BROWSER_BACKENDS = ['auto', 'pane', 'headless']
const TERMINAL_SHELLS = ['auto', 'pwsh', 'powershell', 'cmd', 'bash', 'zsh', 'sh', 'fish']
const TOOL_SEARCH = ['auto', 'always', 'never']
const MCP_NAME_RE = /^[A-Za-z0-9_-]{1,64}$/

function isPlainObject(v) {
  return !!v && typeof v === 'object' && !Array.isArray(v)
}

function isStringMap(v, max = 100) {
  return isPlainObject(v) && Object.keys(v).length <= max
    && Object.entries(v).every(([k, x]) => typeof k === 'string' && k.length <= 200 && typeof x === 'string' && x.length <= 8000 && !/[\0]/.test(x))
}

function validateLspServers(list) {
  if (!Array.isArray(list) || list.length > 50) throw new Error('Liste de serveurs de langage invalide.')
  for (const s of list) {
    if (!isPlainObject(s)) throw new Error('Serveur de langage invalide.')
    if (typeof s.name !== 'string' || !s.name.trim() || s.name.length > 64) throw new Error('Nom de serveur de langage invalide.')
    if (typeof s.command !== 'string' || !s.command.trim() || s.command.length > 4096 || /[\r\n\0]/.test(s.command)) throw new Error(`Commande du serveur de langage « ${s.name} » invalide.`)
    if (s.args !== undefined && !isStringList(s.args, 100, 4096)) throw new Error(`Arguments du serveur de langage « ${s.name} » invalides.`)
    if (!isStringList(s.extensions, 50, 32) || !s.extensions.length || !s.extensions.every((e) => /^\.[A-Za-z0-9_+-]+$/.test(e))) {
      throw new Error(`Extensions du serveur de langage « ${s.name} » invalides (ex. .vue).`)
    }
    if (s.languageId !== undefined && (typeof s.languageId !== 'string' || s.languageId.length > 64)) throw new Error(`Langage du serveur « ${s.name} » invalide.`)
  }
}

function validateMcpServers(list) {
  if (!Array.isArray(list) || list.length > 50) throw new Error('Liste de serveurs MCP invalide.')
  const names = new Set()
  for (const s of list) {
    if (!isPlainObject(s)) throw new Error('Serveur MCP invalide.')
    if (typeof s.name !== 'string' || !MCP_NAME_RE.test(s.name)) throw new Error('Nom de serveur MCP invalide (lettres, chiffres, « _ » ou « - », 64 caractères au plus).')
    if (names.has(s.name.toLowerCase())) throw new Error(`Serveur MCP en double : ${s.name}`)
    names.add(s.name.toLowerCase())
    if (s.enabled !== undefined && typeof s.enabled !== 'boolean') throw new Error(`Serveur MCP « ${s.name} » : enabled doit être un booléen.`)
    if (s.type === 'stdio') {
      if (typeof s.command !== 'string' || !s.command.trim() || s.command.length > 4096 || /[\r\n\0]/.test(s.command)) throw new Error(`Commande du serveur MCP « ${s.name} » invalide.`)
      if (s.args !== undefined && !isStringList(s.args, 100, 4096)) throw new Error(`Arguments du serveur MCP « ${s.name} » invalides.`)
      if (s.env !== undefined && !isStringMap(s.env)) throw new Error(`Variables d’environnement du serveur MCP « ${s.name} » invalides.`)
      if (s.cwd !== undefined && (typeof s.cwd !== 'string' || s.cwd.length > 4096)) throw new Error(`Dossier du serveur MCP « ${s.name} » invalide.`)
    } else if (s.type === 'http' || s.type === 'sse') {
      let url
      try { url = new URL(String(s.url || '')) } catch { url = null }
      if (!url || !['http:', 'https:'].includes(url.protocol)) throw new Error(`Adresse du serveur MCP « ${s.name} » invalide (http ou https).`)
      if (s.headers !== undefined && !isStringMap(s.headers)) throw new Error(`En-têtes du serveur MCP « ${s.name} » invalides.`)
    } else {
      throw new Error(`Type du serveur MCP « ${s.name} » inconnu (stdio, http ou sse).`)
    }
  }
}

const HOOK_EVENTS = ['PreToolUse', 'PostToolUse', 'UserPromptSubmit', 'Stop', 'SessionStart']

/** Choix d'un modèle : null, ou { providerId, model } non vides. */
function isModelChoice(v) {
  if (v === null) return true
  return isPlainObject(v) && typeof v.providerId === 'string' && !!v.providerId.trim() && v.providerId.length <= 200
    && typeof v.model === 'string' && !!v.model.trim() && v.model.length <= 500
}

function isStringList(value, max = 500, maxLen = 1000) {
  return Array.isArray(value) && value.length <= max && value.every((v) => typeof v === 'string' && v.length <= maxLen && !/[\r\n\0]/.test(v))
}

/** Lève une erreur (message en français, affiché dans l'UI) si le patch `code` est invalide. */
function validateCodeSettings(value) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Réglages Hector Code invalides.')
  for (const [key, v] of Object.entries(value)) {
    switch (key) {
      case 'defaultMode':
        if (!MODES.includes(v)) throw new Error('Mode de permission inconnu.')
        break
      case 'temperature':
        if (v !== null && (typeof v !== 'number' || !(v >= 0 && v <= 2))) throw new Error('La température doit être comprise entre 0 et 2 (ou vide).')
        break
      case 'maxTurnToolCalls':
        if (!Number.isInteger(v) || v < 1 || v > 2000) throw new Error('Le nombre maximal d’appels par tour doit être compris entre 1 et 2000.')
        break
      case 'compactThreshold':
        if (typeof v !== 'number' || !(v >= 0.3 && v <= 0.98)) throw new Error('Le seuil de compaction doit être compris entre 0,3 et 0,98.')
        break
      case 'bashTimeoutMs':
        if (!Number.isInteger(v) || v < 1000 || v > 600000) throw new Error('Le délai des commandes doit être compris entre 1 s et 10 min.')
        break
      case 'autoCompact': case 'webSearch': case 'webFetch': case 'autoWake': case 'cron': case 'pushNotifications': case 'lsp': case 'workflow': case 'codeMode': case 'orchestrator': case 'browser': case 'terminal': case 'computerUse':
        if (typeof v !== 'boolean') throw new Error(`${key} doit être un booléen.`)
        break
      case 'terminalShell':
        if (typeof v !== 'string' || !v.trim() || v.length > 4096 || /[\r\n\0]/.test(v)) throw new Error('Shell du terminal invalide (auto, un identifiant comme powershell ou bash, ou le chemin d’un exécutable).')
        if (!TERMINAL_SHELLS.includes(v) && !/[\\/]/.test(v)) throw new Error(`Shell du terminal inconnu : ${v.slice(0, 60)} (auto, ${TERMINAL_SHELLS.slice(1).join(', ')}, ou le chemin d’un exécutable).`)
        break
      case 'terminalScrollback':
        if (!Number.isInteger(v) || v < 500 || v > 50000) throw new Error('L’historique du terminal doit être compris entre 500 et 50 000 lignes.')
        break
      case 'browserBackend':
        if (!BROWSER_BACKENDS.includes(v)) throw new Error('Navigateur inconnu (auto, pane ou headless).')
        break
      case 'browserPath':
        if (typeof v !== 'string' || v.length > 4096 || /[\r\n\0]/.test(v)) throw new Error('Chemin du navigateur invalide.')
        break
      case 'taskTools':
        if (!TASK_TOOLS.includes(v)) throw new Error('Suivi des tâches inconnu (todo ou tasks).')
        break
      case 'toolSearch':
        if (!TOOL_SEARCH.includes(v)) throw new Error('Mode de chargement des outils inconnu (auto, always ou never).')
        break
      case 'autoModeModel':
        if (!isModelChoice(v)) throw new Error('Modèle du mode Auto invalide : { providerId, model }, ou vide pour le modèle de la session.')
        break
      case 'autoModeVerifierModel':
        if (!isModelChoice(v)) throw new Error('Modèle de vérification du mode Auto invalide : { providerId, model }, ou vide pour aucune vérification.')
        break
      case 'workflowConcurrency':
        if (v !== null && (!Number.isInteger(v) || v < 1 || v > 16)) throw new Error('Le nombre de sous-agents simultanés doit être compris entre 1 et 16 (ou vide).')
        break
      case 'lspServers':
        validateLspServers(v)
        break
      case 'mcpServers':
        validateMcpServers(v)
        break
      case 'mcpProjectServers':
        if (!isPlainObject(v) || Object.keys(v).length > 500) throw new Error('Décisions sur les serveurs MCP des projets invalides.')
        for (const entry of Object.values(v)) {
          if (!isPlainObject(entry) || !Object.entries(entry).every(([name, d]) => MCP_NAME_RE.test(name) && (d === 'approved' || d === 'denied'))) {
            throw new Error('Décisions sur les serveurs MCP des projets invalides.')
          }
        }
        break
      case 'permissions':
        if (!v || typeof v !== 'object' || Array.isArray(v) || !isStringList(v.allow ?? []) || !isStringList(v.deny ?? [])) throw new Error('Règles de permission invalides.')
        for (const rule of [...(v.allow || []), ...(v.deny || [])]) require('./permissions').parseRule(rule)
        break
      case 'projectRules':
        if (!v || typeof v !== 'object' || Array.isArray(v)) throw new Error('Règles de projet invalides.')
        for (const entry of Object.values(v)) {
          if (!entry || typeof entry !== 'object' || !isStringList(entry.allow ?? [])) throw new Error('Règles de projet invalides.')
        }
        break
      case 'claudeCodePath':
        if (typeof v !== 'string' || v.length > 4096 || /[\r\n\0]/.test(v)) throw new Error('Chemin de Claude Code invalide.')
        break
      case 'recentDirs':
        if (!isStringList(v, 10, 4096)) throw new Error('Liste de dossiers récents invalide.')
        break
      case 'hooks':
        if (!v || typeof v !== 'object' || Array.isArray(v)) throw new Error('Configuration des hooks invalide.')
        for (const [event, matchers] of Object.entries(v)) {
          if (!HOOK_EVENTS.includes(event)) throw new Error(`Événement de hook inconnu : ${event}`)
          if (!Array.isArray(matchers) || matchers.length > 50) throw new Error(`Hooks ${event} invalides.`)
          for (const m of matchers) {
            if (!m || typeof m !== 'object' || (m.matcher !== undefined && typeof m.matcher !== 'string') || !Array.isArray(m.hooks)) throw new Error(`Hooks ${event} invalides.`)
            for (const h of m.hooks) {
              if (!h || h.type !== 'command' || typeof h.command !== 'string' || !h.command.trim() || h.command.length > 4000) throw new Error(`Commande de hook ${event} invalide.`)
              if (h.timeout !== undefined && (!Number.isInteger(h.timeout) || h.timeout < 1 || h.timeout > 600)) throw new Error('Délai de hook invalide (1 à 600 s).')
            }
          }
        }
        break
      default:
        throw new Error(`Réglage Hector Code inconnu : ${key}`)
    }
  }
}

module.exports = { MODES, HOOK_EVENTS, TASK_TOOLS, TOOL_SEARCH, BROWSER_BACKENDS, TERMINAL_SHELLS, codeDefaults, validateCodeSettings }
