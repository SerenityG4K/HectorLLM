'use strict'

// Outils des serveurs de développement (contrat §2.7) : PreviewStart (lance la configuration
// de .hector/launch.json ou .claude/launch.json, attend son port, l'ouvre dans le navigateur
// intégré ; ou ouvre seulement une adresse), PreviewStop, PreviewList, PreviewLogs.
// PreviewStart et PreviewList ne sont pas différés ; PreviewStart charge PreviewLogs et
// PreviewStop (et les outils de lecture du navigateur) à sa première exécution.
//
// Permissions : PreviewStart lance une commande (kind 'exec', règles Bash / PowerShell comme
// Monitor ; refusé en mode plan) ; en mode « url » il suit les règles de navigation du
// navigateur (famille de règles Browser).

const preview = require('../preview')
const policy = require('../browser/url-policy')
const { decideNavigation, loadFirstTools, FIRST_LOAD } = require('./browser')

const browser = () => require('../browser')
const enabled = (env) => env?.code?.browser !== false

function rootOf(ctx) {
  return ctx?.root || ctx?.projectRoot || ctx?.cwd || process.cwd()
}

function clip(text, max) {
  const s = String(text ?? '')
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

/** Ouvre `url` dans un nouvel onglet au premier plan ; rend { tabId, title, status }. */
async function openInBrowser(url, ctx) {
  const B = browser()
  await B.ensure({ signal: ctx?.signal, settings: ctx?.settings })
  const tabId = await B.openTab('', { foreground: true, sessionId: ctx?.sessionId, signal: ctx?.signal, settings: ctx?.settings })
  B.requestShow(ctx?.sessionId)
  const page = await B.page(tabId, { signal: ctx?.signal, settings: ctx?.settings, sessionId: ctx?.sessionId })
  B.activity(tabId, 'Ouverture de l’application')
  try {
    const r = await page.navigate(url, { signal: ctx?.signal })
    return { tabId, title: r.title, status: r.status, finalUrl: r.finalUrl, loading: r.loading, backend: B.status().backend }
  } finally {
    B.activity(tabId, null)
  }
}

const PreviewStart = {
  name: 'PreviewStart',
  label: 'Serveur de dev',
  kind: 'exec',
  readOnly: false,
  // Lancé pour la session principale : le serveur survit au tour (comme une tâche de fond).
  searchHint: 'start the project dev server from launch.json and open it in the built-in browser',
  enabled,
  description: `Starts the project's dev server and opens it in the built-in browser, to see and test the web app you are working on. The server is described in .hector/launch.json (or .claude/launch.json) at the project root, same format as Claude Code:
{"version": "0.0.1", "configurations": [{"name": "web", "runtimeExecutable": "npm", "runtimeArgs": ["run", "dev"], "port": 5173}]}
(optional per configuration: "url", "cwd", "env"). If the file is missing, create it from the project's package.json scripts first.
- name: the configuration to start (optional when there is only one). A server already running is reused.
- url: instead of starting a server, just open this address in the browser (e.g. a server the user started).
Waits until the port answers (up to 60 s) or the process exits, then opens the page. Read its output with PreviewLogs, stop it with PreviewStop. Don't start dev servers with Bash for this: PreviewStart keeps them tracked and stops them with Hector.`,
  inputSchema: {
    type: 'object',
    properties: {
      name: { type: 'string', description: 'Name of the configuration in launch.json (optional when there is only one).' },
      url: { type: 'string', description: 'Only open this address in the browser (no server started).' },
    },
    additionalProperties: false,
  },
  aliases: { config: 'name', configuration: 'name', server: 'name', target: 'name', link: 'url', address: 'url' },
  target(input, ctx) {
    if (input?.url && !input?.name) {
      const parsed = policy.checkNavigationUrl(input.url)
      return parsed.ok ? { url: parsed.url, domain: parsed.domain || undefined } : { url: String(input.url) }
    }
    try {
      const root = rootOf(ctx)
      const cfg = preview.pickConfig(preview.readLaunch(root), input?.name)
      if (preview.findRunning(root, cfg.name)) return { reused: true }
      return { command: preview.commandLine(cfg), shell: 'bash' }
    } catch {
      return {}
    }
  },
  permission(sub) {
    const t = sub.target || {}
    if (t.url && !t.command) return decideNavigation(sub, t.url)
    if (typeof t.command === 'string' && t.command) return null
    // Serveur déjà lancé, ou configuration invalide (l'exécution l'explique) : rien n'est lancé.
    return { behavior: 'allow', reason: 'Aucune commande lancée (serveur déjà démarré ou configuration à corriger).' }
  },
  async prepare(input, ctx) {
    if (input.url && !input.name) return { preview: { type: 'browser', url: input.url } }
    try {
      const root = rootOf(ctx)
      const cfg = preview.pickConfig(preview.readLaunch(root), input.name)
      return { preview: { type: 'command', shell: 'bash', command: preview.commandLine(cfg), description: `Serveur de dev « ${cfg.name} » (port ${cfg.port || '?'})` } }
    } catch {
      return {}
    }
  },
  async execute(input, ctx) {
    const loaded = [...loadFirstTools(ctx, ['PreviewLogs', 'PreviewStop']), ...loadFirstTools(ctx, FIRST_LOAD)]
    const loadedLine = loaded.length ? `Tools now loaded: ${loaded.join(', ')}.` : null
    if (input.url && !input.name) {
      const parsed = policy.parseNavigationUrl(input.url)
      const r = await openInBrowser(parsed.url, ctx)
      if (parsed.domain) browser().approveDomain(ctx?.sessionId, parsed.domain)
      const lines = [`Opened ${clip(r.finalUrl, 200)}${r.title ? ` — "${clip(r.title, 100)}"` : ''}${r.status ? ` (HTTP ${r.status})` : ''} in tab ${r.tabId}.`]
      if (loadedLine) lines.push(loadedLine)
      lines.push('Next: read the page with BrowserReadPage or check the layout with BrowserAction {"action":"screenshot"}.')
      return {
        output: lines.join('\n'),
        display: { serverId: null, name: null, command: null, url: parsed.url, port: null, pid: null, tabId: r.tabId, reused: false, status: 'running' },
      }
    }
    const root = rootOf(ctx)
    const { server: s, reused } = await preview.start({ root, name: input.name, signal: ctx?.signal })
    const base = { serverId: s.id, name: s.name, command: s.command, url: s.url, port: s.port, pid: s.pid, reused }
    if (s.status !== 'running') {
      const tail = preview.tail(s, 20)
      const why = s.timedOut
        ? `did not answer on port ${s.port} within 60 s, so it was stopped`
        : `stopped before port ${s.port} answered${s.exitCode !== null && s.exitCode !== undefined ? ` (exit code ${s.exitCode})` : ''}`
      const lines = [`The dev server "${s.name}" (${s.command}) ${why}. Last lines of its output:`, ...tail.map((l) => `  ${clip(l, 500)}`)]
      lines.push(s.timedOut
        ? `Next: check that "port" in launch.json is the port the server prints (PreviewLogs {"serverId":"${s.id}"} shows the whole output), then call PreviewStart again.`
        : 'Next: fix the error shown above (missing dependencies: install them; wrong command: fix launch.json), then call PreviewStart again.')
      return {
        output: lines.join('\n'),
        display: { ...base, tabId: null, status: 'failed', logTail: tail },
        isError: true,
      }
    }
    let opened = null
    let openError = null
    try {
      opened = await openInBrowser(s.url, ctx)
    } catch (err) {
      openError = err.message
    }
    const lines = [reused
      ? `The dev server "${s.name}" is already running (${s.id}, pid ${s.pid}) at ${s.url}.`
      : `Started the dev server "${s.name}" (${s.command}, ${s.id}, pid ${s.pid}): ${s.url} is up.`]
    if (opened) {
      lines.push(`Opened it in tab ${opened.tabId}${opened.title ? ` — "${clip(opened.title, 100)}"` : ''}${opened.status ? ` (HTTP ${opened.status})` : ''}.`)
      if (opened.status >= 400) lines.push(`The server answered HTTP ${opened.status} on ${s.url}: check the route or the "url" of the configuration.`)
    } else lines.push(`The page could not be opened in the browser: ${openError}`)
    if (loadedLine) lines.push(loadedLine)
    lines.push(`Next: read the page with BrowserReadPage or check the layout with a screenshot; read the server output with PreviewLogs {"serverId":"${s.id}"}; stop it with PreviewStop when done.`)
    return {
      output: lines.join('\n'),
      display: { ...base, tabId: opened?.tabId || null, status: 'running' },
    }
  },
}

const PreviewStop = {
  name: 'PreviewStop',
  label: 'Arrêt du serveur de dev',
  kind: 'meta',
  readOnly: true,
  deferred: true,
  searchHint: 'stop a dev server started with PreviewStart',
  enabled,
  description: 'Stops a dev server started with PreviewStart (the whole process tree). serverId: as given by PreviewStart or PreviewList (e.g. "preview_1").',
  inputSchema: {
    type: 'object',
    properties: { serverId: { type: 'string', description: 'Server id, e.g. "preview_1".' } },
    required: ['serverId'],
    additionalProperties: false,
  },
  aliases: { server_id: 'serverId', id: 'serverId', server: 'serverId' },
  normalize(args) {
    const a = { ...(args || {}) }
    if (typeof a.serverId === 'number') a.serverId = `preview_${a.serverId}`
    if (typeof a.serverId === 'string' && /^\d+$/.test(a.serverId.trim())) a.serverId = `preview_${a.serverId.trim()}`
    return a
  },
  async execute(input) {
    const s = preview.get(input.serverId)
    if (!s) {
      const known = preview.list().map((x) => `${x.serverId} (${x.name}, ${x.status})`).join(', ')
      throw new Error(`No dev server "${input.serverId}".${known ? ` Servers: ${known}.` : ' No server was started.'}`)
    }
    const r = await preview.stop(s.id)
    // L'état laissé à l'utilisateur (n° 69 : un rapport disait l'appli « tourne en local » après
    // cet arrêt) : le constat, et pour un petit modèle l'étape suivante.
    const where = s.url ? `: ${s.url} no longer answers` : ''
    return {
      output: r.stopped
        ? `Stopped the dev server "${s.name}" (${s.id})${where}.\nNext: if your reply tells the user how to open the app, say that it is not running and how to start it (the launch configuration "${s.name}" or its command).`
        : `The dev server "${s.name}" (${s.id}) was not running (status: ${s.status}).`,
      display: { serverId: s.id, name: s.name, stopped: !!r.stopped },
    }
  },
}

const PreviewList = {
  name: 'PreviewList',
  label: 'Serveurs de dev',
  kind: 'meta',
  readOnly: true,
  searchHint: 'list dev servers and launch configurations',
  enabled,
  description: 'Lists the dev servers started with PreviewStart (id, status, url, pid) and the configurations available in the project\'s launch.json.',
  inputSchema: { type: 'object', properties: {}, additionalProperties: false },
  async execute(_input, ctx) {
    const servers = preview.list()
    let configurations = []
    let configError = null
    let file = null
    try {
      const launch = preview.readLaunch(rootOf(ctx))
      file = launch.file
      configurations = launch.configurations.map((c) => c.name)
    } catch (err) {
      configError = err.message.split('\n')[0]
    }
    const lines = []
    if (servers.length) {
      lines.push('Dev servers:')
      for (const s of servers) lines.push(`- ${s.serverId} "${s.name}" ${s.status} ${s.url}${s.pid ? ` pid ${s.pid}` : ''} (${s.root})`)
    } else lines.push('No dev server started.')
    if (configError) lines.push(configError)
    else if (file) lines.push(`Configurations in ${file}: ${configurations.join(', ') || '(none)'}.`)
    else lines.push('No launch.json in this project (.hector/launch.json or .claude/launch.json).')
    lines.push(servers.some((s) => s.status === 'running')
      ? 'Next: read a server\'s output with PreviewLogs {"serverId":"…"}, or open it with PreviewStart.'
      : 'Next: start a configuration with PreviewStart.')
    return { output: lines.join('\n'), display: { servers, configurations } }
  },
}

const PreviewLogs = {
  name: 'PreviewLogs',
  label: 'Journal du serveur de dev',
  kind: 'meta',
  readOnly: true,
  deferred: true,
  searchHint: 'read the output (logs, build errors) of a dev server started with PreviewStart',
  enabled,
  description: 'Reads the latest output lines of a dev server started with PreviewStart (build errors, request logs). serverId: e.g. "preview_1". level: "all" (default) or "error" (lines that look like errors). lines: how many (default 50). search: keep lines containing this text.',
  inputSchema: {
    type: 'object',
    properties: {
      serverId: { type: 'string', description: 'Server id, e.g. "preview_1".' },
      level: { type: 'string', enum: ['all', 'error'], description: '"all" (default) or "error".' },
      lines: { type: 'integer', minimum: 1, maximum: 2000, description: 'Number of lines (default 50).' },
      search: { type: 'string', description: 'Keep lines containing this text (case-insensitive).' },
    },
    required: ['serverId'],
    additionalProperties: false,
  },
  aliases: { server_id: 'serverId', id: 'serverId', server: 'serverId', filter: 'search', pattern: 'search', query: 'search', limit: 'lines', count: 'lines' },
  normalize(args) {
    const a = { ...(args || {}) }
    if (typeof a.serverId === 'number') a.serverId = `preview_${a.serverId}`
    if (typeof a.serverId === 'string' && /^\d+$/.test(a.serverId.trim())) a.serverId = `preview_${a.serverId.trim()}`
    if (typeof a.level === 'string' && /^(errors?|err)$/i.test(a.level.trim())) a.level = 'error'
    return a
  },
  async execute(input) {
    const r = preview.logs(input.serverId, { level: input.level || 'all', lines: input.lines || 50, search: input.search })
    if (!r) {
      const known = preview.list().map((x) => x.serverId).join(', ')
      throw new Error(`No dev server "${input.serverId}".${known ? ` Servers: ${known}.` : ' No server was started: use PreviewStart.'}`)
    }
    const s = r.server
    const head = `Output of "${s.name}" (${s.id}, ${s.status}${s.exitCode !== null && s.exitCode !== undefined ? `, exit code ${s.exitCode}` : ''}): ${r.lines.length} of ${r.total} line${r.total > 1 ? 's' : ''}${r.filtered ? ' matching the filter' : ''}${s.logFile ? `; full log: ${s.logFile}` : ''}.`
    const lines = [head, ...r.lines]
    if (!r.lines.length) lines.push(r.filtered ? '(no matching line)' : '(no output yet)')
    lines.push(s.status === 'running'
      ? 'Next: fix what the output shows, then reload the page with BrowserNavigate {"url":"reload"}.'
      : 'Next: fix the error shown, then start the server again with PreviewStart.')
    return { output: lines.join('\n'), display: { serverId: s.id, name: s.name, lines: r.lines, total: r.total, filtered: r.filtered } }
  },
}

const tools = [PreviewStart, PreviewStop, PreviewList, PreviewLogs]

module.exports = { tools, PreviewStart, PreviewStop, PreviewList, PreviewLogs }
