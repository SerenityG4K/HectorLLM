'use strict'

// Registre des outils de Hector Code : assemble les modules d'outils, produit les
// définitions (format « function » OpenAI, ordre stable pour le cache KV), et
// normalise/valide les arguments envoyés par le modèle AVANT toute exécution.
// « Le modèle propose, le code garantit » : alias, JSON approximatif et types
// approximatifs sont réparés de façon déterministe ; ce qui reste invalide produit
// une erreur qui liste les paramètres attendus.

const Ajv = require('ajv')
const { parseLooseJson } = require('../toolcalls')

// Modules d'outils (écrits séparément) : chargés à la demande, un module absent ou
// cassé retire seulement ses outils.
const MODULES = ['./files', './shell', './search', './web', './meta', './tracking', './skill', './schedule', './monitor', './worktree', './lsp', './mcp', './mcpConfig', './notify', './workflow', './repl', './browser', './preview', './terminal', './computer', './sessions']
const warned = new Set()

function toolsOf(mod) {
  if (Array.isArray(mod)) return mod
  if (mod && Array.isArray(mod.tools)) return mod.tools
  return Object.values(mod || {}).filter((v) => v && typeof v === 'object' && typeof v.name === 'string' && typeof v.execute === 'function')
}

function requireModule(rel) {
  try {
    return require(rel)
  } catch (err) {
    if (!warned.has(rel)) {
      warned.add(rel)
      const missing = err.code === 'MODULE_NOT_FOUND' && String(err.message).includes(rel.slice(2))
      if (!missing) console.warn(`[hector-code] outils ${rel} indisponibles : ${err.message}`)
    }
    return null
  }
}

function loadModule(rel) {
  return toolsOf(requireModule(rel))
}

// Ordre des définitions (stable d'un appel à l'autre, proche de Claude Code). Les outils
// absents de la liste (MCP…) suivent, par ordre alphabétique.
const ORDER = [
  'Agent', 'SendMessage', 'ListAgents', 'Bash', 'PowerShell', 'Monitor', 'TaskOutput', 'TaskStop',
  'Grep', 'Read', 'Edit', 'Write', 'NotebookEdit', 'LSP', 'WebFetch', 'WebSearch',
  'BrowserNavigate', 'PreviewStart', 'PreviewList', 'BrowserReadPage', 'BrowserFind', 'BrowserAction', 'BrowserFormInput', 'BrowserPageText', 'BrowserListen',
  'BrowserJavascript', 'BrowserConsole', 'BrowserNetwork', 'BrowserResize', 'BrowserTabs', 'BrowserBatch', 'PreviewLogs', 'PreviewStop',
  'TerminalRead', 'TerminalRun', 'TerminalTabs',
  'ComputerAccess', 'ComputerApps', 'ComputerReadScreen', 'ComputerAction',
  'TodoWrite', 'TaskCreate', 'TaskGet', 'TaskList', 'TaskUpdate', 'AskUserQuestion', 'EnterPlanMode', 'ExitPlanMode',
  'Skill', 'SessionSearch', 'EnterWorktree', 'ExitWorktree', 'CronCreate', 'CronDelete', 'CronList', 'ScheduleWakeup',
  'PushNotification', 'SendUserFile', 'ReportFindings', 'Workflow', 'REPL', 'McpConfig', 'ListMcpResourcesTool', 'ReadMcpResourceTool', 'ToolSearch',
]

// Anciens noms (Claude Code et Hector Code d'avant) → nom actuel. Sert aux listes `tools`
// des sous-agents, aux règles de permission et aux appels du modèle.
const RENAMED = { Task: 'Agent', BashOutput: 'TaskOutput', KillShell: 'TaskStop', KillBash: 'TaskStop', MultiEdit: 'Edit' }

/** Nom actuel d'un outil (anciens noms traduits, casse d'origine sinon). */
function canonicalName(name) {
  const s = String(name || '').trim()
  return RENAMED[s] || Object.entries(RENAMED).find(([k]) => k.toLowerCase() === s.toLowerCase())?.[1] || s
}

function rank(name) {
  const i = ORDER.indexOf(name)
  return i === -1 ? ORDER.length : i
}

/**
 * Description d'un outil pour la version des prompts (utils/modelSize) : descriptionLarge pour
 * un gros modèle quand l'outil en a une (sans les consignes écrites pour les petits modèles),
 * sinon sa description habituelle.
 */
function describe(tool, profile) {
  return profile === 'large' && typeof tool.descriptionLarge === 'string' && tool.descriptionLarge ? tool.descriptionLarge : tool.description
}

/**
 * Variante « gros modèle » d'une description : les mêmes informations, sans les lignes écrites
 * pour guider les petits modèles. `drop` : lignes retirées telles quelles ; `replace` : passages
 * substitués ([avant, après]). Un passage absent laisse le texte inchangé (les tests le vérifient).
 */
function largeDescription(text, { drop = [], replace = [] } = {}) {
  let out = String(text)
  if (drop.length) out = out.split('\n').filter((line) => !drop.includes(line)).join('\n')
  for (const [from, to] of replace) out = out.split(from).join(to)
  return out
}

function definition(tool, profile = null) {
  return {
    type: 'function',
    function: { name: tool.name, description: describe(tool, profile), parameters: tool.inputSchema || { type: 'object', properties: {}, additionalProperties: false } },
  }
}

function estimateTokens(value) {
  const text = typeof value === 'string' ? value : JSON.stringify(value)
  return Math.ceil(text.length / 3)
}

/** Première phrase d'une description (liste des outils différés). */
function firstSentence(text, max = 140) {
  const s = String(text || '').replace(/\s+/g, ' ').trim()
  const m = /^(.+?[.!?])(\s|$)/.exec(s)
  const out = m ? m[1] : s
  return out.length > max ? `${out.slice(0, max - 1)}…` : out
}

function isDeferredTool(tool, env) {
  try { return typeof tool.deferred === 'function' ? !!tool.deferred(env) : tool.deferred === true } catch { return false }
}

/**
 * Outils fournis à la demande par les modules (outils MCP…) : chaque module peut exporter
 * `loadDynamicTools(env) → Promise<tool[]>`. Borné dans le temps ; une erreur retire
 * seulement les outils du module (`errors` la décrit).
 * @returns {Promise<{ tools: object[], errors: Array<{ module: string, error: string }> }>}
 */
async function loadDynamicTools(env = {}, { timeoutMs = 15000, modules = null } = {}) {
  const mods = modules || MODULES.map(requireModule).filter((m) => m && typeof m.loadDynamicTools === 'function')
  const tools = []
  const errors = []
  await Promise.all(mods.map(async (mod, i) => {
    let timer
    try {
      const list = await Promise.race([
        Promise.resolve().then(() => mod.loadDynamicTools(env)),
        new Promise((_, reject) => { timer = setTimeout(() => reject(new Error('délai dépassé')), timeoutMs); timer.unref?.() }),
      ])
      for (const t of Array.isArray(list) ? list : []) if (t && typeof t.name === 'string' && typeof t.execute === 'function') tools.push(t)
    } catch (err) {
      errors.push({ module: mod.name || String(i), error: err?.message || String(err) })
    } finally {
      clearTimeout(timer)
    }
  }))
  return { tools, errors }
}

// Seuil maximal (jetons) des définitions d'outils différables au-delà duquel le mode « auto »
// les diffère derrière ToolSearch.
const AUTO_DEFER_MAX_TOKENS = 4000

/**
 * Outils disponibles pour une session (ou un sous-agent).
 * @param {{ settings?, platform?, shellInfo?, isSubagent?, allowedTools?: string[]|null, disallowedTools?: string[]|null,
 *           agents?: Array, modules?: Array, extraTools?: Array, root?: string, contextLength?: number,
 *           loaded?: string[], toolSearch?: 'auto'|'always'|'never', background?: boolean }} opts
 *   agents        : définitions de sous-agents (agents.listAgents) → enum/description de Agent
 *   modules       : listes d'outils remplaçant les modules chargés (tests)
 *   extraTools    : outils dynamiques (loadDynamicTools : MCP…)
 *   loaded        : outils différés déjà chargés par ToolSearch (état de la session)
 *   toolSearch    : remplace le réglage code.toolSearch
 * @returns {{ tools: object[], definitions: object[], byName: Record<string, object>, deferred: string[], toolSearch: boolean }}
 *   tools/byName : TOUS les outils activés (y compris différés : le moteur les exécute) ;
 *   definitions  : ceux envoyés au modèle (non différés + différés chargés) ;
 *   deferred     : noms des outils différés pas encore chargés.
 */
function buildToolset({ settings = {}, platform = process.platform, shellInfo = null, isSubagent = false, allowedTools = null, disallowedTools = null, agents = null, modules = null, extraTools = null, root = null, contextLength = null, loaded = null, toolSearch = null, background = false, profile = null } = {}) {
  const code = { ...(settings.code || {}) }
  const env = { platform, shellInfo: shellInfo || { bash: null, powershell: null }, settings, code, isSubagent, root, background }
  const loadedTools = (modules || MODULES.map(loadModule)).flat()
  if (Array.isArray(extraTools)) loadedTools.push(...extraTools)
  const seen = new Set()
  let tools = []
  for (const tool of loadedTools) {
    if (!tool || typeof tool.name !== 'string' || typeof tool.execute !== 'function' || seen.has(tool.name)) continue
    let enabled = true
    try { enabled = typeof tool.enabled === 'function' ? !!tool.enabled(env) : tool.enabled !== false } catch { enabled = false }
    if (!enabled) continue
    seen.add(tool.name)
    tools.push(tool)
  }
  if (isSubagent) tools = tools.filter((t) => !t.mainOnly && t.name !== 'Agent')
  const nameSet = (list) => new Set(list.map((n) => canonicalName(n).toLowerCase()))
  if (Array.isArray(allowedTools)) {
    const allowed = nameSet(allowedTools)
    // « mcp__serveur » autorise tous les outils du serveur (comme une règle de permission).
    tools = tools.filter((t) => allowed.has(t.name.toLowerCase()) || [...allowed].some((a) => a.startsWith('mcp__') && t.name.toLowerCase().startsWith(`${a}__`)))
  }
  if (Array.isArray(disallowedTools) && disallowedTools.length) {
    const denied = nameSet(disallowedTools)
    tools = tools.filter((t) => !denied.has(t.name.toLowerCase()) && ![...denied].some((d) => d.startsWith('mcp__') && t.name.toLowerCase().startsWith(`${d}__`)))
  }
  if (Array.isArray(agents) && agents.length) {
    const { taskTool } = require('./meta')
    tools = tools.map((t) => (t.name === 'Agent' ? { ...taskTool(agents), enabled: t.enabled } : t))
  }
  tools.sort((a, b) => rank(a.name) - rank(b.name) || (rank(a.name) === ORDER.length ? a.name.localeCompare(b.name) : 0))

  // Outils différés : décrits par leur nom seul (outil ToolSearch) tant que le modèle ne les a
  // pas chargés ; ils restent exécutables (un appel direct fonctionne aussi).
  const mode = toolSearch || code.toolSearch || 'auto'
  const candidates = tools.filter((t) => isDeferredTool(t, env))
  let deferOn = false
  if (candidates.length && mode !== 'never') {
    if (mode === 'always') deferOn = true
    else {
      const window = Number.isFinite(contextLength) && contextLength > 0 ? contextLength : 32768
      // 10 % de la fenêtre, plafonné : une grande fenêtre (131k, 262k) ne rend pas une longue
      // liste d'outils plus facile à suivre pour un petit modèle (mesure du 6 déc. 2026 :
      // 31 outils ≈ 18k jetons envoyés d'emblée avec une fenêtre de 131k).
      deferOn = estimateTokens(candidates.map((t) => definition(t, profile))) > Math.min(window * 0.1, AUTO_DEFER_MAX_TOKENS)
    }
  }
  const loadedSet = new Set((Array.isArray(loaded) ? loaded : []).map((n) => String(n)))
  const deferred = deferOn ? candidates.filter((t) => !loadedSet.has(t.name)).map((t) => t.name) : []
  if (deferred.length) {
    const deferredSet = new Set(deferred)
    tools.push(toolSearchTool(candidates.filter((t) => deferredSet.has(t.name))))
  }
  const byName = Object.create(null)
  for (const t of tools) byName[t.name] = t
  const hidden = new Set(deferred)
  const sent = tools.filter((t) => !hidden.has(t.name))
  return { tools, definitions: sent.map((t) => definition(t, profile)), byName, deferred, toolSearch: deferred.length > 0 }
}

// --- ToolSearch ----------------------------------------------------------------------------

/** Outils correspondant à une requête « select:A,B » ou à des mots-clés, du plus pertinent au moins pertinent. */
function searchTools(all, query, max = 5) {
  const q = String(query || '').trim()
  const select = /^select:(.*)$/i.exec(q)
  if (select) {
    const wanted = select[1].split(',').map((s) => s.trim()).filter(Boolean)
    const out = []
    for (const w of wanted) {
      const key = loose(canonicalName(w))
      const hit = all.find((t) => loose(t.name) === key) || all.find((t) => NAME_ALIASES[key] && t.name === NAME_ALIASES[key])
      if (hit && !out.includes(hit)) out.push(hit)
    }
    return out
  }
  let required = []
  const words = []
  for (const part of q.toLowerCase().split(/\s+/).filter(Boolean)) {
    if (part.startsWith('+') && part.length > 1) required.push(part.slice(1))
    else words.push(part)
  }
  const scored = []
  for (const t of all) {
    const name = t.name.toLowerCase()
    const text = `${name} ${String(t.searchHint || '').toLowerCase()} ${String(t.description || '').toLowerCase()}`
    if (required.some((r) => !name.includes(r))) continue
    let score = required.length ? 5 : 0
    for (const w of words) {
      if (name === w) score += 20
      else if (name.includes(w)) score += 8
      else if (String(t.searchHint || '').toLowerCase().includes(w)) score += 4
      else if (text.includes(w)) score += 1
    }
    if (score > 0) scored.push({ t, score })
  }
  scored.sort((a, b) => b.score - a.score || rank(a.t.name) - rank(b.t.name) || a.t.name.localeCompare(b.t.name))
  return scored.slice(0, Math.max(1, max)).map((s) => s.t)
}

function toolSearchTool(deferredTools) {
  const list = deferredTools.map((t) => `- ${t.name}: ${firstSentence(t.searchHint || t.description)}`).join('\n')
  return {
    name: 'ToolSearch',
    label: 'Recherche d’outils',
    kind: 'meta',
    readOnly: true,
    description: `Fetches the full definitions of deferred tools so that you can call them. Deferred tools are listed below by name only: until their definition is loaded you do not know their parameters, so load a tool before its first use.

Deferred tools available:
${list}

Query forms:
- "select:CronCreate,CronList" — load these exact tools by name (best when you know which tools you need; load several in one call)
- "schedule recurring prompt" — keyword search, returns up to max_results best matches
- "+mcp__github issue" — require "mcp__github" in the name, rank by the remaining words

The result contains each matched tool's definition (name, description, JSON schema of the parameters) inside a <functions> block. Once loaded, a tool is callable exactly like any other tool, for the rest of the session.`,
    inputSchema: {
      type: 'object',
      properties: {
        query: { type: 'string', minLength: 1, description: 'Query to find deferred tools: "select:<tool_name>[,<tool_name>...]" for exact names, or keywords.' },
        max_results: { type: 'integer', minimum: 1, maximum: 20, default: 5, description: 'Maximum number of results for a keyword search (default: 5).' },
      },
      required: ['query'],
      additionalProperties: false,
    },
    aliases: { q: 'query', search: 'query', keywords: 'query', names: 'query', tools: 'query', limit: 'max_results' },
    normalize(args) {
      if (Array.isArray(args.query)) args.query = `select:${args.query.join(',')}`
      return args
    },
    async execute(input, ctx) {
      const all = Array.isArray(ctx.toolset?.tools) ? ctx.toolset.tools.filter((t) => t.name !== 'ToolSearch') : []
      const found = searchTools(all, input.query, input.max_results || 5)
      if (!found.length) {
        const names = (ctx.toolset?.deferred || []).join(', ')
        return { output: `No tool matches "${input.query}".${names ? ` Deferred tools: ${names}. Load them with "select:<name>".` : ''}`, display: { query: input.query, tools: [] } }
      }
      try { ctx.loadTools?.(found.map((t) => t.name)) } catch { /* chargement facultatif : appel direct possible */ }
      const body = found.map((t) => `<function>${JSON.stringify({ description: describe(t, ctx.promptProfile), name: t.name, parameters: t.inputSchema || { type: 'object', properties: {} } })}</function>`).join('\n')
      return {
        output: `<functions>\n${body}\n</functions>\n\nLoaded: ${found.map((t) => t.name).join(', ')}. Call them directly with these parameters.`,
        display: { query: input.query, tools: found.map((t) => t.name) },
      }
    },
  }
}

// --- Résolution du nom d'outil ------------------------------------------------------------
// Réparation du nom d'appel, d'après opencode (MIT) : comparaison insensible à la casse
// et aux séparateurs (read_file, readFile, READ → Read), puis table des noms employés
// par d'autres harnais (Cline, OpenHands, Aider, Gemini CLI, anciennes versions…).

const NAME_ALIASES = {
  read: 'Read', readfile: 'Read', view: 'Read', viewfile: 'Read', cat: 'Read', openfile: 'Read', readtextfile: 'Read', getfilecontents: 'Read',
  write: 'Write', writefile: 'Write', createfile: 'Write', writetofile: 'Write', create: 'Write', newfile: 'Write',
  edit: 'Edit', editfile: 'Edit', strreplace: 'Edit', strreplaceeditor: 'Edit', replace: 'Edit', replaceinfile: 'Edit', strreplacebasededittool: 'Edit', applyedit: 'Edit', searchreplace: 'Edit', searchandreplace: 'Edit', updatefile: 'Edit',
  multiedit: 'Edit', multieditfile: 'Edit', multireplace: 'Edit',
  notebookedit: 'NotebookEdit', editnotebook: 'NotebookEdit',
  bash: 'Bash', shell: 'Bash', runcommand: 'Bash', executecommand: 'Bash', execute: 'Bash', terminal: 'Bash', run: 'Bash', exec: 'Bash', runterminalcmd: 'Bash', runshellcommand: 'Bash', runinterminal: 'Bash', command: 'Bash',
  powershell: 'PowerShell', pwsh: 'PowerShell', runpowershell: 'PowerShell',
  bashoutput: 'TaskOutput', shelloutput: 'TaskOutput', readoutput: 'TaskOutput', taskoutput: 'TaskOutput', getoutput: 'TaskOutput', backgroundoutput: 'TaskOutput',
  killshell: 'TaskStop', killbash: 'TaskStop', kill: 'TaskStop', stopshell: 'TaskStop', taskstop: 'TaskStop', stoptask: 'TaskStop', killtask: 'TaskStop', stop: 'TaskStop',
  monitor: 'Monitor', watch: 'Monitor', monitorcommand: 'Monitor',
  grep: 'Grep', search: 'Grep', searchfiles: 'Grep', grepsearch: 'Grep', codesearch: 'Grep', ripgrep: 'Grep', rg: 'Grep', searchfilecontent: 'Grep', searchcode: 'Grep',
  websearch: 'WebSearch', searchweb: 'WebSearch', googlesearch: 'WebSearch',
  webfetch: 'WebFetch', fetch: 'WebFetch', fetchurl: 'WebFetch', urlfetch: 'WebFetch', browse: 'WebFetch', readurl: 'WebFetch',
  todowrite: 'TodoWrite', todo: 'TodoWrite', todos: 'TodoWrite', updatetodos: 'TodoWrite', todolist: 'TodoWrite', writetodos: 'TodoWrite',
  task: 'Agent', agent: 'Agent', subagent: 'Agent', dispatchagent: 'Agent', delegate: 'Agent', spawnagent: 'Agent', runagent: 'Agent',
  sendmessage: 'SendMessage', messageagent: 'SendMessage', sendtoagent: 'SendMessage', continueagent: 'SendMessage', resumeagent: 'SendMessage',
  listagents: 'ListAgents', agents: 'ListAgents',
  taskcreate: 'TaskCreate', createtask: 'TaskCreate', addtask: 'TaskCreate', newtask: 'TaskCreate',
  taskget: 'TaskGet', gettask: 'TaskGet', readtask: 'TaskGet',
  tasklist: 'TaskList', listtasks: 'TaskList', tasks: 'TaskList',
  taskupdate: 'TaskUpdate', updatetask: 'TaskUpdate', edittask: 'TaskUpdate', completetask: 'TaskUpdate',
  askuserquestion: 'AskUserQuestion', ask: 'AskUserQuestion', question: 'AskUserQuestion', askuser: 'AskUserQuestion', askquestion: 'AskUserQuestion', askfollowupquestion: 'AskUserQuestion',
  exitplanmode: 'ExitPlanMode', exitplan: 'ExitPlanMode', planexit: 'ExitPlanMode', submitplan: 'ExitPlanMode',
  enterplanmode: 'EnterPlanMode', enterplan: 'EnterPlanMode', planmode: 'EnterPlanMode', startplanning: 'EnterPlanMode',
  skill: 'Skill', useskill: 'Skill', runskill: 'Skill', invokeskill: 'Skill', loadskill: 'Skill',
  sessionsearch: 'SessionSearch', searchsessions: 'SessionSearch', findsession: 'SessionSearch', readsession: 'SessionSearch', sessionread: 'SessionSearch', listsessions: 'SessionSearch', recentsessions: 'SessionSearch', pastsessions: 'SessionSearch', sessionhistory: 'SessionSearch',
  conversationsearch: 'SessionSearch', searchconversations: 'SessionSearch', readconversation: 'SessionSearch', recentconversations: 'SessionSearch', recentchats: 'SessionSearch',
  toolsearch: 'ToolSearch', searchtools: 'ToolSearch', findtools: 'ToolSearch', findtool: 'ToolSearch', loadtools: 'ToolSearch', loadtool: 'ToolSearch',
  croncreate: 'CronCreate', createcron: 'CronCreate', schedule: 'CronCreate', scheduletask: 'CronCreate', addcron: 'CronCreate',
  crondelete: 'CronDelete', deletecron: 'CronDelete', removecron: 'CronDelete', cancelcron: 'CronDelete',
  cronlist: 'CronList', listcrons: 'CronList', listcron: 'CronList', listschedules: 'CronList',
  schedulewakeup: 'ScheduleWakeup', wakeup: 'ScheduleWakeup',
  enterworktree: 'EnterWorktree', worktree: 'EnterWorktree', createworktree: 'EnterWorktree',
  exitworktree: 'ExitWorktree', leaveworktree: 'ExitWorktree',
  lsp: 'LSP', languageserver: 'LSP', codeintelligence: 'LSP', gotodefinition: 'LSP', findreferences: 'LSP',
  pushnotification: 'PushNotification', notify: 'PushNotification', notification: 'PushNotification', sendnotification: 'PushNotification',
  senduserfile: 'SendUserFile', sendfile: 'SendUserFile', sharefile: 'SendUserFile', sendfiles: 'SendUserFile',
  reportfindings: 'ReportFindings', findings: 'ReportFindings',
  workflow: 'Workflow', runworkflow: 'Workflow',
  repl: 'REPL', codemode: 'REPL', runcode: 'REPL', javascript: 'REPL', js: 'REPL',
  // Navigateur intégré (noms des outils de navigateur de Claude compris).
  browsernavigate: 'BrowserNavigate', navigate: 'BrowserNavigate', navigateto: 'BrowserNavigate', openurl: 'BrowserNavigate', openpage: 'BrowserNavigate', gotourl: 'BrowserNavigate',
  readpage: 'BrowserReadPage', browserreadpage: 'BrowserReadPage', pagesnapshot: 'BrowserReadPage', accessibilitytree: 'BrowserReadPage',
  findelement: 'BrowserFind', findelements: 'BrowserFind', browserfind: 'BrowserFind',
  computer: 'BrowserAction', browseraction: 'BrowserAction', click: 'BrowserAction', screenshot: 'BrowserAction', takescreenshot: 'BrowserAction',
  forminput: 'BrowserFormInput', fillform: 'BrowserFormInput', fillfield: 'BrowserFormInput',
  getpagetext: 'BrowserPageText', pagetext: 'BrowserPageText',
  browserlisten: 'BrowserListen', listen: 'BrowserListen', listentovideo: 'BrowserListen', watchvideo: 'BrowserListen', transcribevideo: 'BrowserListen', transcribe: 'BrowserListen', videotranscript: 'BrowserListen',
  javascripttool: 'BrowserJavascript', javascriptexec: 'BrowserJavascript', evaluatejavascript: 'BrowserJavascript', runjavascript: 'BrowserJavascript',
  readconsolemessages: 'BrowserConsole', consolemessages: 'BrowserConsole', browserconsole: 'BrowserConsole',
  readnetworkrequests: 'BrowserNetwork', networkrequests: 'BrowserNetwork',
  resizewindow: 'BrowserResize', resizeviewport: 'BrowserResize',
  tabscontext: 'BrowserTabs', tabscontextmcp: 'BrowserTabs', listtabs: 'BrowserTabs', browsertabs: 'BrowserTabs',
  browserbatch: 'BrowserBatch',
  previewstart: 'PreviewStart', startdevserver: 'PreviewStart', startpreview: 'PreviewStart', previewstop: 'PreviewStop', stopdevserver: 'PreviewStop',
  previewlist: 'PreviewList', previewlogs: 'PreviewLogs', devserverlogs: 'PreviewLogs',
  // Terminal intégré (noms des outils de terminal de Claude compris).
  readterminal: 'TerminalRead', terminaloutput: 'TerminalRead', getterminaloutput: 'TerminalRead',
  listterminaltabs: 'TerminalTabs', terminaltabs: 'TerminalTabs',
  // Contrôle de l'ordinateur (noms des outils de computer use de Claude compris).
  computeraccess: 'ComputerAccess', requestaccess: 'ComputerAccess', listgrantedapplications: 'ComputerAccess',
  computerapps: 'ComputerApps', openapplication: 'ComputerApps', listwindows: 'ComputerApps',
  computerreadscreen: 'ComputerReadScreen', readscreen: 'ComputerReadScreen', uiautomation: 'ComputerReadScreen',
  computeraction: 'ComputerAction', computeruse: 'ComputerAction', desktopaction: 'ComputerAction',
  listmcpresources: 'ListMcpResourcesTool', listmcpresourcestool: 'ListMcpResourcesTool', listresources: 'ListMcpResourcesTool',
  readmcpresource: 'ReadMcpResourceTool', readmcpresourcetool: 'ReadMcpResourceTool', readresource: 'ReadMcpResourceTool',
}

const loose = (s) => String(s || '').toLowerCase().replace(/[^a-z0-9]/g, '')

// Préfixes d'espace de noms ajoutés par certains gabarits (« functions.Read », « default_api:Read »).
const NAMESPACE_RE = /^(?:functions?|tools?|default_api|api)[.:]/i

/**
 * Retrouve l'outil visé par un nom approximatif (casse, séparateurs, espace de noms,
 * alias connus) ; null si aucun outil disponible ne correspond.
 */
function resolveTool(toolset, name) {
  const byName = toolset?.byName || {}
  const tools = Array.isArray(toolset?.tools) ? toolset.tools : []
  if (typeof name !== 'string' || !name.trim()) return null
  const raw = name.trim()
  if (byName[raw]) return byName[raw]
  const candidates = [raw.replace(NAMESPACE_RE, '')]
  // « ReadTool », « read_tool » : suffixe superflu.
  if (/.tool$/i.test(candidates[0])) candidates.push(candidates[0].replace(/[_\-. ]?tool$/i, ''))
  for (const candidate of candidates) {
    const key = loose(candidate)
    if (!key) continue
    const direct = tools.find((t) => loose(t.name) === key)
    if (direct) return direct
    const alias = NAME_ALIASES[key]
    if (alias && byName[alias]) return byName[alias]
    // « Bash » demandé sans Git Bash : PowerShell prend le relais sous Windows.
    if (alias === 'Bash' && byName.PowerShell) return byName.PowerShell
  }
  return null
}

// Outils retirés le 17 déc. 2026 (décision de l'utilisateur) : le modèle liste et cherche les
// fichiers avec le shell, en formulant ses propres commandes. Un appel par l'ancien nom (habitude
// d'entraînement) reçoit la commande équivalente plutôt qu'une erreur sèche.
const REMOVED_TOOLS = {
  list: ['ls', 'list', 'listdir', 'listdirectory', 'listfiles', 'dir'],
  find: ['glob', 'findfiles', 'filesearch', 'globsearch', 'findfile'],
}

/** Consigne (anglais) pour un appel à LS ou Glob ; null pour un autre nom. */
function removedToolHint(toolset, name) {
  const raw = String(name || '').trim()
  const key = loose(raw.replace(NAMESPACE_RE, '').replace(/[_\-. ]?tool$/i, ''))
  const kind = Object.keys(REMOVED_TOOLS).find((k) => REMOVED_TOOLS[k].includes(key))
  if (!kind) return null
  const byName = toolset?.byName || {}
  const shells = []
  if (kind === 'list') {
    if (byName.Bash) shells.push('Bash: ls -la <dir>')
    if (byName.PowerShell) shells.push('PowerShell: Get-ChildItem <dir>')
  } else {
    if (byName.Bash) shells.push('Bash: find <dir> -name "*.ts" -not -path "*/node_modules/*" -not -path "*/.git/*"')
    if (byName.PowerShell) shells.push('PowerShell: Get-ChildItem <dir> -Recurse -Filter *.ts | Where-Object FullName -notmatch "node_modules"')
  }
  const what = kind === 'list' ? 'List a directory' : 'Find files by name'
  const how = shells.length ? ` with the shell (${shells.join('; ')})` : ' with Read on the directory'
  const grep = kind === 'find' && byName.Grep ? ' To search file contents, use Grep.' : ''
  return `There is no ${raw} tool. ${what}${how}.${grep}`
}

/** Message d'erreur (anglais, actionnable) pour un outil introuvable. */
function unknownToolMessage(toolset, name) {
  const hint = removedToolHint(toolset, name)
  if (hint) return hint
  const names = (Array.isArray(toolset?.tools) ? toolset.tools : []).map((t) => t.name)
  return `No such tool available: ${String(name || '(empty name)')}. Available tools: ${names.join(', ') || '(none)'}. Call one of them by its exact name.`
}

// --- Normalisation des arguments ---------------------------------------------------------

// Filet commun : alias fréquents, appliqués seulement si la cible existe dans le schéma
// et que la clé n'y figure pas elle-même.
const COMMON_ALIASES = {
  path: ['file_path', 'notebook_path'], filepath: ['file_path', 'notebook_path'], filename: ['file_path'], file: ['file_path'], file_name: ['file_path'], target_file: ['file_path'], absolute_path: ['file_path'],
  old_str: ['old_string'], oldstr: ['old_string'], old_text: ['old_string'], oldText: ['old_string'], old: ['old_string'], search: ['old_string', 'pattern'], find: ['old_string', 'pattern'], original: ['old_string'],
  new_str: ['new_string'], newstr: ['new_string'], new_text: ['new_string'], newText: ['new_string'], new: ['new_string'], replace: ['new_string'], replacement: ['new_string'], updated: ['new_string'],
  cmd: ['command'], script: ['command'], shell_command: ['command'], commandline: ['command'], command_line: ['command'],
  text: ['content', 'plan'], contents: ['content'], file_text: ['content'], data: ['content'], body: ['content'], code: ['content'],
  task: ['prompt', 'content'], title: ['content', 'description'], state: ['status'],
  query: ['pattern', 'prompt'], regex: ['pattern'], glob: ['pattern'], search_pattern: ['pattern'], expression: ['pattern'],
  dir: ['path'], directory: ['path'], folder: ['path'], dir_path: ['path'], directory_path: ['path'], cwd: ['path'], root: ['path'],
  link: ['url'], uri: ['url'], href: ['url'],
  id: ['task_id', 'taskId', 'bash_id', 'shell_id', 'cell_id'], shell_id: ['task_id', 'bash_id'], bash_id: ['task_id', 'shell_id'], process_id: ['task_id', 'bash_id', 'shell_id'],
  task_id: ['taskId'], taskId: ['task_id'], agent_id: ['to', 'task_id'], agentId: ['to', 'task_id'],
  source: ['new_source'], cell: ['cell_id'], cell_index: ['cell_id'],
  timeout_ms: ['timeout'], time_limit: ['timeout'], background: ['run_in_background'], async: ['run_in_background'], detach: ['run_in_background'],
  case_insensitive: ['-i'], ignore_case: ['-i'], ignorecase: ['-i'], insensitive: ['-i'],
  context: ['-C'], context_lines: ['-C'], before: ['-B'], before_context: ['-B'], after: ['-A'], after_context: ['-A'], line_numbers: ['-n'], show_line_numbers: ['-n'],
  mode: ['output_mode'], output: ['output_mode'],
  max_results: ['head_limit', 'limit'], max: ['head_limit', 'limit'], limit: ['head_limit'],
  start_line: ['offset'], line: ['offset'], from_line: ['offset'], start: ['offset'], line_offset: ['offset'],
  lines: ['limit'], max_lines: ['limit'], num_lines: ['limit'], line_count: ['limit'],
  replaceAll: ['replace_all'], all: ['replace_all'], global: ['replace_all'],
  file_type: ['type'], filetype: ['type'], lang: ['type'], language: ['type'],
  domains: ['allowed_domains'], exclude_domains: ['blocked_domains'],
}

// Synonymes de valeurs d'énumération (statuts de tâches surtout).
const ENUM_SYNONYMS = {
  done: 'completed', complete: 'completed', finished: 'completed', success: 'completed', resolved: 'completed',
  todo: 'pending', open: 'pending', notstarted: 'pending', planned: 'pending', waiting: 'pending',
  doing: 'in_progress', active: 'in_progress', started: 'in_progress', working: 'in_progress', current: 'in_progress', ongoing: 'in_progress', wip: 'in_progress',
  files: 'files_with_matches', filenames: 'files_with_matches', list: 'files_with_matches', paths: 'files_with_matches', lines: 'content', matches: 'content', text: 'content', counts: 'count',
}

const hasOwn = (o, k) => Object.prototype.hasOwnProperty.call(o, k)
const isPlainObject = (v) => !!v && typeof v === 'object' && !Array.isArray(v)
const dropped = new WeakMap()

function matchEnum(value, values) {
  if (values.includes(value)) return value
  const key = loose(value)
  const found = values.find((v) => typeof v === 'string' && loose(v) === key)
  if (found !== undefined) return found
  const syn = ENUM_SYNONYMS[key]
  return syn && values.includes(syn) ? syn : value
}

function schemaType(s) {
  if (!s || typeof s !== 'object') return null
  if (Array.isArray(s.type)) return s.type.find((t) => t !== 'null') || null
  return s.type || (s.properties ? 'object' : s.items ? 'array' : null)
}

function tryJson(text) {
  try { return parseLooseJson(text) } catch { return undefined }
}

/** Convertit une valeur vers le type attendu quand c'est sans ambiguïté. undefined = retirer. */
function coerce(value, s, aliases, drops) {
  if (!s || typeof s !== 'object') return value
  if (value === null) return schemaType(s) === 'null' || (Array.isArray(s.type) && s.type.includes('null')) ? null : undefined
  const type = schemaType(s)
  let v = value
  switch (type) {
    case 'integer':
    case 'number': {
      if (typeof v === 'string' && v.trim() !== '' && Number.isFinite(Number(v.trim()))) v = Number(v.trim())
      if (type === 'integer' && typeof v === 'number' && Number.isFinite(v) && Math.abs(v - Math.round(v)) < 1e-9) v = Math.round(v)
      return v
    }
    case 'boolean': {
      if (typeof v === 'string') {
        const l = v.trim().toLowerCase()
        if (['true', 'yes', 'y', '1', 'on'].includes(l)) return true
        if (['false', 'no', 'n', '0', 'off', ''].includes(l)) return false
      }
      if (v === 1) return true
      if (v === 0) return false
      return v
    }
    case 'string': {
      if (typeof v === 'number' || typeof v === 'boolean') v = String(v)
      // Contenu envoyé ligne par ligne → texte ; objet (ex. contenu d'un .json) → JSON indenté.
      else if (Array.isArray(v) && !s.enum && v.every((x) => typeof x === 'string')) v = v.join('\n')
      else if (v && typeof v === 'object' && !s.enum) v = JSON.stringify(v, null, 2)
      if (typeof v === 'string' && Array.isArray(s.enum)) v = matchEnum(v, s.enum)
      return v
    }
    case 'array': {
      if (typeof v === 'string') {
        const t = v.trim()
        const parsed = /^\[/.test(t) ? tryJson(t) : undefined
        if (Array.isArray(parsed)) v = parsed
        else if (/^\{/.test(t) && isPlainObject(tryJson(t))) v = [tryJson(t)]
        else if (schemaType(s.items) === 'string' || !s.items) v = t.includes(',') && !/\s/.test(t.replace(/,\s*/g, ',')) ? t.split(',').map((x) => x.trim()).filter(Boolean) : [v]
      } else if (isPlainObject(v) && schemaType(s.items) === 'object') v = [v]
      if (Array.isArray(v) && s.items) v = v.map((item) => (coerce(item, s.items, aliases, drops) ?? item))
      return v
    }
    case 'object': {
      if (typeof v === 'string' && /^\s*\{/.test(v)) {
        const parsed = tryJson(v.trim())
        if (isPlainObject(parsed)) v = parsed
      }
      if (isPlainObject(v) && s.properties) v = normalizeObject(v, s, aliases, drops, false)
      return v
    }
    default:
      return v
  }
}

/**
 * Applique alias / correspondance souple / suppression des clés inconnues / coercition.
 * Clés inconnues retirées au premier niveau (sauf additionalProperties explicite) ; dans
 * un objet imbriqué, seulement si son schéma l'interdit (l'outil peut les traiter lui-même).
 */
function normalizeObject(obj, schema, aliases, drops, top = true) {
  const props = schema.properties || {}
  const keys = Object.keys(props)
  if (!keys.length && schema.additionalProperties !== false) return obj
  const keepUnknown = top
    ? schema.additionalProperties === true || isPlainObject(schema.additionalProperties)
    : schema.additionalProperties !== false
  const out = {}
  for (const [k, v] of Object.entries(obj)) if (hasOwn(props, k)) out[k] = v
  for (const [k, v] of Object.entries(obj)) {
    if (hasOwn(props, k)) continue
    let target = aliases && hasOwn(aliases, k) && hasOwn(props, aliases[k]) ? aliases[k] : null
    if (!target) target = keys.find((p) => loose(p) === loose(k)) || null
    if (!target && hasOwn(COMMON_ALIASES, k)) target = COMMON_ALIASES[k].find((c) => hasOwn(props, c)) || null
    if (target && !hasOwn(out, target)) out[target] = v
    else if (keepUnknown) out[k] = v
    else drops?.push(k)
  }
  for (const k of Object.keys(out)) {
    if (!hasOwn(props, k)) continue
    const v = coerce(out[k], props[k], aliases, drops)
    if (v === undefined) delete out[k]
    else out[k] = v
  }
  return out
}

/**
 * Parse et normalise les arguments bruts d'un appel (chaîne JSON ou objet).
 * Lève une Error (anglais, actionnable) si le JSON est irrécupérable.
 */
function normalizeArgs(tool, raw) {
  let args = raw
  if (typeof args === 'string') {
    const text = args.trim()
    if (!text) args = {}
    else {
      try {
        args = parseLooseJson(text)
      } catch (err) {
        throw new Error(`The tool arguments are not valid JSON (${err.message}). Send a single JSON object with the parameters of ${tool.name}; escape backslashes, double quotes and newlines inside strings.`)
      }
    }
  }
  if (typeof args === 'string') {
    const again = tryJson(args)
    args = again === undefined ? args : again
  }
  if (args == null) args = {}
  if (!isPlainObject(args)) throw new Error(`The arguments of ${tool.name} must be a JSON object, not ${Array.isArray(args) ? 'an array' : typeof args}.`)
  const schema = tool.inputSchema || { type: 'object', properties: {} }
  const props = schema.properties || {}
  // Enveloppes : { "arguments": {...} }, { "name": "Read", "parameters": {...} }…
  for (const key of ['arguments', 'parameters', 'args', 'input', 'params']) {
    if (hasOwn(props, key) || !hasOwn(args, key)) continue
    const inner = typeof args[key] === 'string' ? tryJson(args[key]) : args[key]
    const others = Object.keys(args).filter((k) => k !== key && !['name', 'tool', 'function', 'type', 'id'].includes(k))
    if (isPlainObject(inner) && others.length === 0) { args = inner; break }
  }
  // tool.normalize (tolérances propres à l'outil) voit d'abord les clés brutes, puis
  // les clés canoniques : il doit être idempotent et défensif.
  const custom = typeof tool.normalize === 'function'
  const drops = []
  let out = normalizeObject(custom ? tool.normalize({ ...args }) || args : { ...args }, schema, tool.aliases, drops)
  if (custom) out = normalizeObject(tool.normalize(out) || out, schema, tool.aliases, [])
  dropped.set(out, drops)
  return out
}

// --- Validation ------------------------------------------------------------------------------

const ajv = new Ajv({ allErrors: true, strict: false, useDefaults: true, validateFormats: false, logger: false })
const compiled = new WeakMap()

function validatorFor(tool) {
  const schema = tool.inputSchema || { type: 'object', properties: {} }
  let fn = compiled.get(schema)
  if (!fn) {
    try {
      fn = ajv.compile(schema)
    } catch (err) {
      // Schéma non compilable : on n'empêche pas l'outil de fonctionner (il valide lui-même).
      console.warn(`[hector-code] schéma de ${tool.name} invalide : ${err.message}`)
      fn = () => true
    }
    compiled.set(schema, fn)
  }
  return fn
}

function typeLabel(s) {
  if (!s || typeof s !== 'object') return 'any'
  const type = schemaType(s) || 'any'
  if (Array.isArray(s.enum)) return s.enum.map((v) => JSON.stringify(v)).join('|')
  if (type === 'array' && s.items) {
    const item = s.items
    if (schemaType(item) === 'object' && item.properties) {
      const req = new Set(item.required || [])
      return `array of {${Object.keys(item.properties).map((k) => k + (req.has(k) ? '' : '?')).join(', ')}}`
    }
    return `array of ${typeLabel(item)}`
  }
  return type
}

/** « file_path (string, required), offset (integer), … » */
function describeParameters(tool) {
  const schema = tool.inputSchema || {}
  const props = schema.properties || {}
  const req = new Set(schema.required || [])
  const list = Object.entries(props).map(([k, s]) => `${k} (${typeLabel(s)}${req.has(k) ? ', required' : ''})`)
  return list.length ? list.join(', ') : 'none'
}

function pathLabel(instancePath, extra) {
  const parts = String(instancePath || '').split('/').filter(Boolean)
  if (extra) parts.push(extra)
  if (!parts.length) return 'the input'
  return '`' + parts.map((p, i) => (/^\d+$/.test(p) ? `[${p}]` : (i ? '.' : '') + p)).join('') + '`'
}

function formatIssue(e) {
  switch (e.keyword) {
    case 'required':
      return `The required parameter ${pathLabel(e.instancePath, e.params.missingProperty)} is missing`
    case 'type':
      return `The parameter ${pathLabel(e.instancePath)} must be of type ${e.params.type}`
    case 'enum':
      return `The parameter ${pathLabel(e.instancePath)} must be one of: ${e.params.allowedValues.map((v) => JSON.stringify(v)).join(', ')}`
    case 'additionalProperties':
      return `An unexpected parameter ${pathLabel(e.instancePath, e.params.additionalProperty)} was provided`
    case 'minLength':
      return e.params.limit === 1 ? `The parameter ${pathLabel(e.instancePath)} must not be empty` : `The parameter ${pathLabel(e.instancePath)} must be at least ${e.params.limit} characters long`
    case 'maxLength':
      return `The parameter ${pathLabel(e.instancePath)} must be at most ${e.params.limit} characters long`
    case 'minItems':
      return `The parameter ${pathLabel(e.instancePath)} must contain at least ${e.params.limit} item${e.params.limit > 1 ? 's' : ''}`
    case 'maxItems':
      return `The parameter ${pathLabel(e.instancePath)} must contain at most ${e.params.limit} items`
    default:
      return `The parameter ${pathLabel(e.instancePath)} ${e.message}`
  }
}

/**
 * Valide (et complète avec les valeurs par défaut) des arguments normalisés.
 * Lève `InputValidationError: …` en listant les paramètres attendus.
 */
function validateInput(tool, args) {
  const check = validatorFor(tool)
  if (check(args)) return args
  // Une erreur « type » sur une branche est redondante avec les autres : on déduplique.
  const issues = [...new Set((check.errors || []).map(formatIssue))].slice(0, 8)
  const ignored = dropped.get(args) || []
  const lines = [
    `InputValidationError: ${tool.name} failed due to the following issue${issues.length > 1 ? 's' : ''}:`,
    ...issues.map((i) => `- ${i}`),
  ]
  if (ignored.length) lines.push(`Ignored unknown parameters: ${ignored.join(', ')}`)
  // Indice propre à l'outil (ex. BrowserAction « reload » → BrowserNavigate).
  let hint = null
  try { hint = typeof tool.validationHint === 'function' ? tool.validationHint(args) : null } catch { hint = null }
  if (hint) lines.push(hint)
  lines.push(`Expected parameters: ${describeParameters(tool)}`)
  throw new Error(lines.join('\n'))
}

module.exports = { buildToolset, loadDynamicTools, normalizeArgs, validateInput, resolveTool, unknownToolMessage, definition, describe, largeDescription, describeParameters, searchTools, canonicalName, estimateTokens, ORDER, NAME_ALIASES, RENAMED, MODULES }
