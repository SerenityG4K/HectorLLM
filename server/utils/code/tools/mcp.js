'use strict'

// Outils MCP de Hector Code (outils dynamiques, construits à chaque tour) :
//   - un outil par outil d'un serveur connecté : mcp__<serveur>__<outil> (kind 'mcp',
//     lecture seule si le serveur l'annonce par readOnlyHint, chargé à la demande) ;
//   - ListMcpResourcesTool / ReadMcpResourceTool (noms de Claude Code) quand un serveur
//     connecté annonce des ressources.
// Les connexions sont gérées par ../mcp.js ; les permissions par permissions.js (règles
// « mcp__serveur » et « mcp__serveur__outil », demande par défaut, mode plan).

const crypto = require('node:crypto')

const MAX_NAME = 64 // limite des noms de fonctions des API compatibles OpenAI
const MAX_DESCRIPTION = 2000
const MAX_SCHEMA = 50 * 1024
const MAX_IMAGES = 8
const MAX_IMAGE_B64 = 10 * 1024 * 1024
const DISPLAY_TEXT_MAX = 20000
const LIST_MAX = 200
const IMAGE_MIME = /^image\/(png|jpe?g|gif|webp)$/i

function manager() {
  return require('../mcp')
}

const isPlainObject = (v) => !!v && typeof v === 'object' && !Array.isArray(v)

function clip(text, max) {
  const s = String(text ?? '')
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

function firstSentence(text, max = 140) {
  const s = String(text || '').replace(/\s+/g, ' ').trim()
  const m = /^(.+?[.!?])(\s|$)/.exec(s)
  return clip(m ? m[1] : s, max)
}

function hash6(s) {
  return crypto.createHash('sha256').update(String(s)).digest('hex').slice(0, 6)
}

/**
 * Nom d'outil MCP : mcp__<serveur>__<outil>, caractères [A-Za-z0-9_-], 64 au plus (suffixe
 * de hachage court quand il faut tronquer ou départager deux noms). `used` : noms déjà pris.
 */
function mcpToolName(server, tool, used = new Set()) {
  const clean = (s) => String(s ?? '').replace(/[^A-Za-z0-9_-]/g, '_')
  let name = `mcp__${clean(server)}__${clean(tool)}`
  if (name.length > MAX_NAME || used.has(name.toLowerCase())) name = `${name.slice(0, MAX_NAME - 7)}_${hash6(`${server}\u0000${tool}`)}`
  let candidate = name
  for (let i = 2; used.has(candidate.toLowerCase()); i++) candidate = `${name.slice(0, MAX_NAME - 1 - String(i).length)}_${i}`
  used.add(candidate.toLowerCase())
  return candidate
}

/** Schéma d'entrée utilisable par le moteur : { schema } ou { error } (outil ignoré). */
function sanitizeSchema(input) {
  let s
  try { s = JSON.parse(JSON.stringify(input ?? {})) } catch { return { error: 'input schema is not valid JSON' } }
  if (!isPlainObject(s)) s = {}
  delete s.$schema
  delete s.$id
  s.type = 'object'
  if (!isPlainObject(s.properties)) s.properties = {}
  if (s.required !== undefined && !(Array.isArray(s.required) && s.required.every((r) => typeof r === 'string'))) delete s.required
  const size = Buffer.byteLength(JSON.stringify(s))
  if (size > MAX_SCHEMA) return { error: `schéma d’entrée trop volumineux (${Math.round(size / 1024)} Ko > ${MAX_SCHEMA / 1024} Ko)` }
  return { schema: s }
}

function kb(base64) {
  const bytes = Math.floor(String(base64).length * 3 / 4)
  return bytes >= 1024 ? `${Math.round(bytes / 1024)} KB` : `${bytes} bytes`
}

/**
 * Résultat MCP → { output, images, display, isError }.
 * texte → sortie ; image → `images` (data URL, jointe par le moteur) ; ressource → texte si
 * présent, sinon son URI ; structuredContent → JSON (s'il n'est pas déjà dans le texte).
 */
function convertResult(result, { server, tool }) {
  const blocks = Array.isArray(result?.content) ? result.content : []
  const parts = []
  const images = []
  const display = []
  let displayBudget = DISPLAY_TEXT_MAX * 3
  const showText = (text) => {
    const t = clip(text, Math.max(0, Math.min(DISPLAY_TEXT_MAX, displayBudget)))
    displayBudget -= t.length
    display.push({ type: 'text', text: t })
  }
  const addImage = (data, mimeType) => {
    const mime = String(mimeType || '').toLowerCase()
    if (!IMAGE_MIME.test(mime)) return `[Image (${mime || 'unknown type'}) omitted: unsupported image type.]`
    if (typeof data !== 'string' || !data) return '[Image omitted: no data.]'
    if (data.length > MAX_IMAGE_B64) return `[Image (${mime}, ${kb(data)}) omitted: too large.]`
    if (images.length >= MAX_IMAGES) return `[Image (${mime}) omitted: at most ${MAX_IMAGES} images per result.]`
    images.push(`data:${mime};base64,${data.replace(/\s+/g, '')}`)
    return `[Image ${images.length} (${mime}, ${kb(data)}) attached after the tool results.]`
  }
  for (const b of blocks) {
    if (!b || typeof b !== 'object') continue
    switch (b.type) {
      case 'text': {
        const text = String(b.text ?? '')
        parts.push(text)
        showText(text)
        break
      }
      case 'image':
        parts.push(addImage(b.data, b.mimeType))
        display.push({ type: 'image', mimeType: String(b.mimeType || '') })
        break
      case 'audio':
        parts.push(`[Audio (${b.mimeType || 'unknown type'}) omitted: audio content is not supported.]`)
        showText(`[audio ${b.mimeType || ''}]`.replace(' ]', ']'))
        break
      case 'resource': {
        const r = isPlainObject(b.resource) ? b.resource : {}
        const uri = String(r.uri || '')
        if (typeof r.text === 'string') parts.push(r.text)
        else if (typeof r.blob === 'string' && IMAGE_MIME.test(String(r.mimeType || ''))) parts.push(addImage(r.blob, r.mimeType))
        else parts.push(`[Resource: ${uri}${r.mimeType ? ` (${r.mimeType})` : ''}]`)
        display.push({ type: 'resource', uri, mimeType: String(r.mimeType || '') })
        break
      }
      case 'resource_link': {
        const uri = String(b.uri || '')
        parts.push(`[Resource link: ${uri}${b.name ? ` (${b.name})` : ''}${b.description ? ` — ${b.description}` : ''}. Read it with ReadMcpResourceTool {"server": "${server}", "uri": "${uri}"}.]`)
        display.push({ type: 'resource', uri, mimeType: String(b.mimeType || '') })
        break
      }
      default:
        parts.push(`[Unsupported MCP content type: ${String(b.type)}]`)
    }
  }
  const structured = result?.structuredContent ?? (result?.toolResult !== undefined ? result.toolResult : undefined)
  if (structured !== undefined && structured !== null) {
    const json = JSON.stringify(structured, null, 2)
    const compact = JSON.stringify(structured)
    const already = blocks.some((b) => {
      if (b?.type !== 'text') return false
      try { return JSON.stringify(JSON.parse(b.text)) === compact } catch { return String(b.text).trim() === json || String(b.text).trim() === compact }
    })
    if (!already) {
      parts.push(json)
      showText(json)
    }
  }
  const isError = result?.isError === true
  let output = parts.join('\n').trim()
  if (!output) output = isError ? `The MCP tool ${tool} (server ${server}) reported an error without details.` : `The MCP tool ${tool} returned no content.`
  if (isError) output = `<error>${output}</error>`
  return { output, images, isError, display: { server, tool, content: display, isError } }
}

/** Message d'une erreur MCP sans le préfixe « MCP error -32602: » (doublé quand l'erreur vient du serveur). */
function mcpMessage(err) {
  const msg = String(err?.message || err || 'unknown error').replace(/^(?:MCP error -?\d+:\s*)+/, '')
  // « fetch failed » seul ne dit rien : la cause (délai, connexion refusée…) suit.
  const cause = err?.cause?.message || err?.cause?.code
  return cause && /fetch failed/i.test(msg) && !msg.includes(cause) ? `${msg} (${cause})` : msg
}

/** 90000 → « 1 min 30 s », 100000000 → « 27 h 46 min ». */
function durationEn(ms) {
  const s = Math.round(ms / 1000)
  if (s < 60) return `${Math.max(1, s)} s`
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), r = s % 60
  if (h) return m ? `${h} h ${m} min` : `${h} h`
  return r ? `${m} min ${r} s` : `${m} min`
}

function callErrorMessage(err, { server, tool, name, conn }) {
  if (err?.mcpNotReady) return err.message
  const code = err?.code
  const msg = mcpMessage(err)
  if (code === -32001) return `${name} timed out: the MCP server "${server}" did not answer within ${durationEn(require('../mcp').callTimeout())}, so the call was cancelled. Retry with a smaller request or another approach, or tell the user the server is slow.`
  if (code === -32602) return `The MCP server "${server}" rejected the arguments of ${name}: ${msg}. Check the parameters against the tool's schema and call it again.`
  if (code === -32601) return `The MCP server "${server}" does not provide the tool "${tool}" any more (${msg}). Its tool list is refreshed at the start of the next turn.`
  if (code === -32000) return conn?.errorEn ? `${name} failed: ${conn.errorEn}` : `The MCP server "${server}" closed the connection while running ${name} (${msg}). It will be restarted at the start of the next turn.`
  return `${name} failed (MCP server "${server}"): ${msg}`
}

function onProgress(ctx) {
  if (typeof ctx?.progress !== 'function') return undefined
  return (p) => {
    const amount = Number.isFinite(p?.progress) ? (Number.isFinite(p?.total) && p.total > 0 ? `${p.progress}/${p.total}` : String(p.progress)) : ''
    const line = [p?.message, amount && `(${amount})`].filter(Boolean).join(' ')
    if (line) { try { ctx.progress({ output: `${line}\n` }) } catch { /* affichage seulement */ } }
  }
}

/** Outil Hector Code pour un outil MCP ; null s'il est inutilisable (avertissement noté). */
function serverTool(conn, remote, used, settings = null) {
  const server = conn.name
  const rawName = typeof remote?.name === 'string' ? remote.name.trim() : ''
  if (!rawName) return null
  // Connecteur (Réglages › Connecteurs) : politique de l'outil — « deny » le retire,
  // « allow » l'autorise sans demande (hors mode plan et règles de refus).
  let policy = null
  let display = server
  if (conn.source === 'connector') {
    const connectors = require('../../connectors')
    const c = settings ? connectors.find(settings, server) : null
    policy = c ? connectors.policyFor(c, rawName, remote.annotations?.readOnlyHint === true) : 'ask'
    if (policy === 'deny') return null
    // Compte pas encore connecté : ses appels échoueraient tous (401).
    if (c && conn.authAvailable && !require('../../connectors/oauth').authState(c).tokens) return null
    display = c?.name || conn.label || server
  }
  const sane = sanitizeSchema(remote.inputSchema)
  if (sane.error) {
    conn.warn(`outil « ${rawName} » ignoré : ${sane.error}`)
    return null
  }
  const name = mcpToolName(server, rawName, used)
  const title = String(remote.title || remote.annotations?.title || '').trim()
  const readOnly = remote.annotations?.readOnlyHint === true
  const summary = String(remote.description || title || rawName).trim()
  const serverRule = `mcp__${server}`
  const serverWide = name.startsWith(`${serverRule}__`)
  return {
    name,
    label: `${display} · ${rawName}`,
    kind: 'mcp',
    readOnly,
    deferred: true,
    searchHint: `${server} ${display !== server ? `${display} ` : ''}${rawName}${title && title !== rawName ? ` ${title}` : ''}: ${firstSentence(summary, 120)}`,
    description: clip(`[${conn.source === 'connector' ? `Connector ${display}` : `MCP server ${server}`}] ${summary}`, MAX_DESCRIPTION),
    inputSchema: sane.schema,
    mcp: { server, tool: rawName, source: conn.source },
    // Demande par défaut (règles d'autorisation et de refus appliquées par permissions.js),
    // avec des raccourcis « toujours autoriser » pour l'outil ou le serveur.
    permission() {
      if (policy === 'allow') return { behavior: 'allow', reason: `Outil « ${rawName} » du connecteur ${display} : toujours autorisé (Réglages › Connecteurs).`, suggestions: [] }
      const label = `${display} · ${rawName}`
      return {
        behavior: 'ask',
        reason: conn.source === 'connector' ? `Outil « ${rawName} » du connecteur ${display}${readOnly ? ' (lecture seule)' : ''}.` : `Outil MCP « ${rawName} » du serveur ${server}${readOnly ? ' (lecture seule)' : ''}.`,
        suggestions: [
          { label: `Oui, et autoriser ${label} pour cette session`, rule: name, scope: 'session' },
          { label: `Oui, et autoriser ${label} pour ce projet`, rule: name, scope: 'project' },
          ...(serverWide ? [{ label: `Oui, et autoriser tous les outils de ${server} pour ce projet`, rule: serverRule, scope: 'project' }] : []),
        ],
      }
    },
    async execute(input, ctx = {}) {
      let result
      try {
        result = await conn.callTool(rawName, input, { signal: ctx.signal, onProgress: onProgress(ctx) })
      } catch (err) {
        if (ctx.signal?.aborted) throw err
        throw new Error(callErrorMessage(err, { server, tool: rawName, name, conn }))
      }
      return convertResult(result, { server, tool: rawName })
    },
  }
}

// --- Ressources ----------------------------------------------------------------------------

function cleanServerName(value) {
  return String(value ?? '').trim().replace(/^mcp__/i, '').replace(/__.*$/, '')
}

function findConn(conns, server) {
  const want = cleanServerName(server)
  return conns.find((c) => c.name === want) || conns.find((c) => c.name.toLowerCase() === want.toLowerCase()) || null
}

function resourceLine(r) {
  const meta = [r.name && r.name !== r.uri ? r.name : '', r.mimeType ? `(${r.mimeType})` : ''].filter(Boolean).join(' ')
  return `- ${r.uri}${meta ? ` — ${meta}` : ''}${r.description ? `: ${firstSentence(r.description, 200)}` : ''}`
}

function listResourcesTool(conns) {
  const names = conns.filter((c) => c.hasResources()).map((c) => c.name)
  return {
    name: 'ListMcpResourcesTool',
    label: 'Ressources MCP',
    kind: 'meta',
    readOnly: true,
    deferred: true,
    searchHint: 'list MCP server resources (files, documents, data) available to read',
    description: `Lists the resources exposed by the connected MCP servers (files, documents, schemas, records…). Each resource has a server name and a URI: read one with ReadMcpResourceTool.

Usage:
- Call it without parameters to list the resources of every server, or pass "server" to list only that server's resources.
- MCP servers with resources: ${names.join(', ') || '(none)'}.`,
    inputSchema: {
      type: 'object',
      properties: { server: { type: 'string', description: 'Optional server name to filter resources by' } },
      additionalProperties: false,
    },
    aliases: { server_name: 'server', serverName: 'server', name: 'server' },
    async execute(input, ctx = {}) {
      const targets = input.server ? [findConn(conns, input.server)] : conns.filter((c) => c.hasResources())
      if (input.server && !targets[0]) throw new Error(`Unknown MCP server "${input.server}". MCP servers with resources: ${names.join(', ') || '(none)'}.`)
      const all = []
      const notes = []
      for (const conn of targets) {
        if (ctx.signal?.aborted) break
        if (!conn.hasResources()) { notes.push(`MCP server "${conn.name}" does not expose resources.`); continue }
        let r
        try { r = await conn.refreshResources() } catch (err) { notes.push(err.message); continue }
        if (r.stale) notes.push(`Could not refresh the resources of "${conn.name}" (${r.error}); showing the last known list.`)
        for (const res of r.resources) {
          if (!res || typeof res.uri !== 'string') continue
          all.push({ server: conn.name, uri: res.uri, name: String(res.name || ''), mimeType: String(res.mimeType || ''), description: String(res.description || '') })
        }
      }
      const display = { resources: all.slice(0, 1000) }
      if (!all.length) {
        return { output: [`No resources found${input.server ? ` on MCP server "${cleanServerName(input.server)}"` : ''}.`, ...notes].join('\n'), display }
      }
      const lines = []
      for (const server of [...new Set(all.map((r) => r.server))]) {
        const mine = all.filter((r) => r.server === server)
        lines.push(`Resources of MCP server "${server}" (${mine.length}):`)
        for (const r of mine.slice(0, LIST_MAX)) lines.push(resourceLine(r))
        if (mine.length > LIST_MAX) lines.push(`… and ${mine.length - LIST_MAX} more.`)
        lines.push('')
      }
      if (notes.length) lines.push(...notes, '')
      const first = all[0]
      lines.push(`Read a resource with ReadMcpResourceTool, e.g. {"server": "${first.server}", "uri": "${first.uri}"}.`)
      return { output: lines.join('\n').trim(), display }
    },
  }
}

function readResourceTool(conns) {
  const names = conns.filter((c) => c.hasResources()).map((c) => c.name)
  return {
    name: 'ReadMcpResourceTool',
    label: 'Lecture d’une ressource MCP',
    kind: 'meta',
    readOnly: true,
    deferred: true,
    searchHint: 'read an MCP server resource by server name and URI',
    description: `Reads a resource from an MCP server, identified by the server name and the resource URI (as listed by ListMcpResourcesTool, or linked in an MCP tool result).

MCP servers with resources: ${names.join(', ') || '(none)'}.`,
    inputSchema: {
      type: 'object',
      properties: {
        server: { type: 'string', description: 'The MCP server name' },
        uri: { type: 'string', description: 'The resource URI to read' },
      },
      required: ['server', 'uri'],
      additionalProperties: false,
    },
    aliases: { server_name: 'server', serverName: 'server', url: 'uri', resource: 'uri', resource_uri: 'uri', resourceUri: 'uri' },
    async execute(input, ctx = {}) {
      const conn = findConn(conns, input.server)
      if (!conn) throw new Error(`Unknown MCP server "${input.server}". Connected MCP servers: ${conns.map((c) => c.name).join(', ') || '(none)'}.`)
      const server = conn.name
      let result
      try {
        result = await conn.readResource(input.uri, { signal: ctx.signal })
      } catch (err) {
        if (ctx.signal?.aborted || err?.mcpNotReady) throw err
        const msg = mcpMessage(err)
        throw new Error(`MCP server "${server}" could not read ${input.uri}: ${msg}. List the available resources with ListMcpResourcesTool {"server": "${server}"}.`)
      }
      const contents = Array.isArray(result?.contents) ? result.contents : []
      const images = []
      const parts = []
      const shown = []
      for (const c of contents) {
        if (!c || typeof c !== 'object') continue
        const uri = String(c.uri || input.uri)
        const mimeType = String(c.mimeType || '')
        if (typeof c.text === 'string') {
          parts.push(contents.length > 1 ? `--- ${uri}${mimeType ? ` (${mimeType})` : ''} ---\n${c.text}` : c.text)
          shown.push({ uri, mimeType, text: clip(c.text, DISPLAY_TEXT_MAX) })
        } else if (typeof c.blob === 'string') {
          if (IMAGE_MIME.test(mimeType) && c.blob.length <= MAX_IMAGE_B64 && images.length < MAX_IMAGES) {
            images.push(`data:${mimeType.toLowerCase()};base64,${c.blob.replace(/\s+/g, '')}`)
            parts.push(`[Image ${uri} (${mimeType}, ${kb(c.blob)}) attached after the tool results.]`)
          } else {
            parts.push(`[Binary content of ${uri} (${mimeType || 'unknown type'}, ${kb(c.blob)}) not shown.]`)
          }
          shown.push({ uri, mimeType })
        }
      }
      const output = parts.join('\n\n').trim() || `The resource ${input.uri} of MCP server "${server}" is empty.`
      return { output, images, display: { server, uri: String(input.uri), contents: shown } }
    },
  }
}

// --- Chargement ------------------------------------------------------------------------------

/** Outils d'une liste de connexions prêtes (tests : sans passer par loadDynamicTools). */
function buildMcpTools(conns, settings = null) {
  const used = new Set()
  const tools = []
  for (const conn of conns) {
    for (const remote of conn.tools || []) {
      try {
        const t = serverTool(conn, remote, used, settings)
        if (t) tools.push(t)
      } catch (err) {
        conn.warn(`outil « ${remote?.name} » ignoré : ${err.message}`)
      }
    }
  }
  if (conns.some((c) => c.hasResources())) tools.push(listResourcesTool(conns), readResourceTool(conns))
  return tools
}

/**
 * Outils MCP d'une session : connecte (paresseusement) les serveurs actifs du projet
 * puis construit leurs outils. Rien n'est chargé si aucun serveur n'est configuré.
 * env : { settings, projectRoot, root, sessionId, signal, notice? }
 */
async function loadDynamicTools(env = {}) {
  const settings = env.settings || {}
  const root = env.projectRoot || env.root || null
  const mgr = manager()
  if (!mgr.hasAnyServer({ settings, root })) return []
  const { conns } = await mgr.connectServers({ settings, root, sessionId: env.sessionId || null, signal: env.signal || null, notice: typeof env.notice === 'function' ? env.notice : null })
  return buildMcpTools(conns, settings)
}

module.exports = { name: 'mcp', loadDynamicTools, buildMcpTools, mcpToolName, sanitizeSchema, convertResult }
