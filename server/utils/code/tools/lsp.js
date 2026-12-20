'use strict'

// Outil LSP de Hector Code (transposé de Claude Code) : intelligence de code par les
// serveurs de langage (définition, références, survol, symboles, implémentations,
// hiérarchie d'appels). Le gestionnaire (../lsp) démarre les serveurs à la demande ; ici,
// les arguments approximatifs des petits modèles sont réparés et les résultats rendus
// lisibles : `chemin:ligne:colonne: code`, regroupés par fichier, plafonnés (avec le total),
// positions 1-based ; chaque résultat dit quoi faire ensuite.

const fs = require('node:fs')
const path = require('node:path')
const lsp = require('../lsp')
const { pathKey } = require('../lsp/protocol')
const { normalizeInputPath, displayPath } = require('../paths')

const OPERATIONS = lsp.OPERATIONS
const MAX_LOCATIONS = 50
const MAX_DOCUMENT_SYMBOLS = 150
const MAX_WORKSPACE_SYMBOLS = 50
const MAX_CALLS = 50
const MAX_ITEMS = 10

// Noms d'opérations approximatifs (comparés sans casse ni séparateurs).
const OPERATION_SYNONYMS = {
  definition: 'goToDefinition', gotodefinition: 'goToDefinition', godefinition: 'goToDefinition', finddefinition: 'goToDefinition', textdocumentdefinition: 'goToDefinition', declaration: 'goToDefinition', gotodeclaration: 'goToDefinition', def: 'goToDefinition',
  references: 'findReferences', reference: 'findReferences', findreferences: 'findReferences', refs: 'findReferences', findusages: 'findReferences', usages: 'findReferences', textdocumentreferences: 'findReferences',
  hover: 'hover', type: 'hover', typeinfo: 'hover', typeinformation: 'hover', signature: 'hover', info: 'hover', docs: 'hover', documentation: 'hover', textdocumenthover: 'hover',
  documentsymbol: 'documentSymbol', documentsymbols: 'documentSymbol', symbols: 'documentSymbol', outline: 'documentSymbol', filesymbols: 'documentSymbol', textdocumentdocumentsymbol: 'documentSymbol',
  workspacesymbol: 'workspaceSymbol', workspacesymbols: 'workspaceSymbol', searchsymbol: 'workspaceSymbol', searchsymbols: 'workspaceSymbol', findsymbol: 'workspaceSymbol', symbolsearch: 'workspaceSymbol',
  implementation: 'goToImplementation', implementations: 'goToImplementation', gotoimplementation: 'goToImplementation', findimplementations: 'goToImplementation', textdocumentimplementation: 'goToImplementation',
  preparecallhierarchy: 'prepareCallHierarchy', callhierarchy: 'prepareCallHierarchy',
  incomingcalls: 'incomingCalls', incoming: 'incomingCalls', callers: 'incomingCalls', whocalls: 'incomingCalls', callhierarchyincomingcalls: 'incomingCalls',
  outgoingcalls: 'outgoingCalls', outgoing: 'outgoingCalls', callees: 'outgoingCalls', calls: 'outgoingCalls', callhierarchyoutgoingcalls: 'outgoingCalls',
}

const loose = (s) => String(s || '').toLowerCase().replace(/[^a-z0-9]/g, '')

function matchOperation(value) {
  if (typeof value !== 'string') return value
  const v = value.trim()
  if (OPERATIONS.includes(v)) return v
  const key = loose(v)
  return OPERATIONS.find((o) => o.toLowerCase() === key) || OPERATION_SYNONYMS[key] || v
}

/** Tolérances : position en objet ou « 12:5 », opération approximative, valeurs vides. */
function normalizeLspArgs(args) {
  if (!args || typeof args !== 'object') return args
  const out = { ...args }
  if (out.operation !== undefined) out.operation = matchOperation(out.operation)
  const pos = out.position && typeof out.position === 'object' ? out.position : null
  if (pos) {
    if (out.line === undefined && pos.line !== undefined) out.line = pos.line
    if (out.character === undefined && (pos.character ?? pos.column ?? pos.col) !== undefined) out.character = pos.character ?? pos.column ?? pos.col
    delete out.position
  } else if (typeof out.position === 'string' && /^\s*\d+\s*[:,]\s*\d+\s*$/.test(out.position)) {
    const [l, c] = out.position.split(/[:,]/).map((x) => Number(x.trim()))
    if (out.line === undefined) out.line = l
    if (out.character === undefined) out.character = c
    delete out.position
  }
  if (typeof out.line === 'string' && /^\s*\d+\s*:\s*\d+\s*$/.test(out.line)) {
    const [l, c] = out.line.split(':').map((x) => Number(x.trim()))
    out.line = l
    if (out.character === undefined) out.character = c
  }
  // « chemin:12:5 » dans filePath (copié d'un résultat de Grep ou de LSP).
  if (typeof out.filePath === 'string') {
    const m = /^(.*?\S):(\d+)(?::(\d+))?$/.exec(out.filePath.trim())
    if (m && !/^[a-zA-Z]$/.test(m[1]) && !/^file$/i.test(m[1])) {
      out.filePath = m[1]
      if (out.line === undefined) out.line = Number(m[2])
      if (out.character === undefined && m[3]) out.character = Number(m[3])
    }
  }
  for (const k of ['line', 'character']) {
    if (out[k] === null || (typeof out[k] === 'string' && !out[k].trim())) delete out[k]
    else if (typeof out[k] === 'number' && Number.isFinite(out[k])) out[k] = Math.max(1, Math.round(out[k]))
  }
  if (out.query === null || (typeof out.query === 'string' && !out.query.trim())) delete out.query
  else if (typeof out.query === 'string') out.query = out.query.trim().replace(/^[`'"]+|[`'"]+$/g, '').replace(/\(\)$/, '')
  return out
}

const workDir = (ctx) => ctx?.cwd || ctx?.root || process.cwd()

function resolveFile(input, ctx) {
  if (typeof input?.filePath !== 'string' || !input.filePath.trim()) throw new Error('filePath is required: the path of the source file to work on.')
  return normalizeInputPath(input.filePath, { cwd: workDir(ctx), bashTmp: true })
}

function checkFile(abs, ctx) {
  let st
  try {
    st = fs.statSync(abs)
  } catch {
    let dir = path.dirname(abs)
    while (dir !== path.dirname(dir) && !fs.existsSync(dir)) dir = path.dirname(dir)
    throw new Error(`File does not exist: ${abs}. The closest existing directory is ${dir}. The current working directory is ${workDir(ctx)}. Find it with the shell (ls, find or Get-ChildItem).`)
  }
  if (st.isDirectory()) throw new Error(`${abs} is a directory. LSP works on one source file: pass the path of a file (list them with the shell).`)
}

// ---------------------------------------------------------------------------------------
// Mise en forme

const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`

function rel(abs, ctx) {
  return displayPath(abs, workDir(ctx))
}

function where(r, ctx) {
  return `${rel(r.file, ctx)}:${r.line}:${r.character}`
}

/** Lignes `chemin:ligne:colonne: code`, une ligne vide entre deux fichiers. */
function locationLines(points, ctx) {
  const out = []
  let last = null
  for (const p of points) {
    const shown = rel(p.path, ctx)
    if (last !== null && shown !== last) out.push('')
    last = shown
    out.push(`${shown}:${p.line}:${p.character}:${p.preview ? ` ${p.preview}` : ''}`)
  }
  return out
}

function fileCount(points) {
  return new Set(points.map((p) => pathKey(p.path))).size
}

function adjustmentNote(r) {
  const a = r.adjusted
  if (!a) return ''
  if (a.reason === 'query-missing') return `\n(Note: "${a.name}" was not found near line ${r.line}; the position ${r.line}:${r.character} was used as given.)`
  const what = r.symbol ? `\`${r.symbol}\`` : 'the nearest symbol'
  if (a.reason === 'query') return `\n(Note: the position was moved from ${a.from.line}:${a.from.character} to ${what} at ${a.to.line}:${a.to.character}, as given by query.)`
  return `\n(Note: no symbol at ${a.from.line}:${a.from.character}; the position was moved to ${what} at ${a.to.line}:${a.to.character}.)`
}

function busyNote(r) {
  if (!r.busy) return ''
  return `\n(The language server ${r.server} is still loading the project${r.status ? ` (${r.status})` : ''}: results may be incomplete. Retry in a few seconds if something is missing.)`
}

function emptyHelp(r, ctx, what) {
  const sym = r.symbol ? `\`${r.symbol}\`` : 'the symbol'
  const lines = [`No ${what} found for ${sym} at ${where(r, ctx)} (${r.server}).`]
  if (r.symbol) lines.push(`- Check the position with Read: line and character are 1-based and must point at the symbol name; or pass query: "${r.symbol}" to aim at it.`)
  else lines.push(`- There is no symbol at this position: Read the line and point character at a name, or pass query with the symbol name.`)
  if (r.symbol) lines.push(`- Try workspaceSymbol with query "${r.symbol}", or Grep for "${r.symbol}".`)
  return lines.join('\n')
}

function noCallItem(r, ctx) {
  const sym = r.symbol ? `\`${r.symbol}\` at ` : ''
  return `No function or method found at ${sym}${where(r, ctx)} (${r.server}). Put the position on the name of a function or method (at its definition or at a call), or use findReferences instead.${adjustmentNote(r)}${busyNote(r)}`
}

function baseDisplay(r, ctx) {
  return { operation: r.operation, filePath: r.file, line: r.line || 1, character: r.character || 1, server: r.server, count: r.total || 0 }
}

function formatLocations(r, ctx) {
  const shown = r.locations.slice(0, MAX_LOCATIONS)
  const display = { ...baseDisplay(r, ctx), locations: shown.map((p) => ({ path: p.path, line: p.line, character: p.character, ...(p.preview ? { preview: p.preview } : {}) })) }
  const sym = r.symbol ? `\`${r.symbol}\`` : 'the symbol'
  const nouns = { goToDefinition: ['definition', 'definitions'], goToImplementation: ['implementation', 'implementations'], findReferences: ['reference', 'references'] }[r.operation]
  if (!r.total) return { output: emptyHelp(r, ctx, nouns[1].replace(/s$/, '')) + adjustmentNote(r) + busyNote(r), display }
  const files = fileCount(r.locations)
  let head
  if (r.operation === 'goToDefinition' && r.total === 1) head = `Definition of ${sym}:`
  else head = `Found ${plural(r.total, nouns[0], nouns[1])} ${r.operation === 'findReferences' ? 'to' : 'of'} ${sym}${files > 1 ? ` in ${files} files` : ''}:`
  const body = locationLines(shown, ctx)
  let tail = ''
  if (r.total > shown.length) tail += `\n(Showing the first ${shown.length} of ${r.total}. Narrow down with Grep in a directory, or look at one file at a time.)`
  if (r.operation !== 'findReferences') {
    const first = shown[0]
    tail += `\n(Read ${first.path} with offset ${Math.max(1, first.line - 5)} to see the code around it.)`
  }
  return { output: `${head}\n${body.join('\n')}${tail}${adjustmentNote(r)}${busyNote(r)}`, display }
}

function formatHover(r, ctx) {
  const display = { ...baseDisplay(r, ctx), hover: r.hover || '' }
  if (!r.hover) return { output: emptyHelp(r, ctx, 'hover information').replace(/^No hover information found/, 'No hover information') + adjustmentNote(r) + busyNote(r), display }
  const sym = r.symbol ? ` \`${r.symbol}\`` : ''
  return { output: `Hover for${sym} at ${where(r, ctx)}:\n\n${r.hover}${adjustmentNote(r)}${busyNote(r)}`, display }
}

function symbolLabel(s) {
  const detail = s.detail && s.detail.length <= 80 && !s.detail.includes('\n') ? ` — ${s.detail}` : ''
  return `${s.kind} ${s.name}${detail}`
}

function formatDocumentSymbols(r, ctx) {
  const shown = r.symbols.slice(0, MAX_DOCUMENT_SYMBOLS)
  const display = {
    ...baseDisplay(r, ctx),
    symbols: shown.map((s) => ({ name: s.name, kind: s.kind, path: s.path, line: s.line, ...(s.container ? { container: s.container } : {}) })),
  }
  const file = rel(r.file, ctx)
  if (!r.total) return { output: `No symbols found in ${file} (${r.server}).${r.busy ? '' : ' The file may be empty, or the language server does not index this kind of file: use Read or Grep instead.'}${busyNote(r)}`, display }
  const lines = shown.map((s) => {
    const at = s.line ? `${s.line}:${s.character} ` : ''
    const container = s.depth === 0 && s.container ? ` (in ${s.container})` : ''
    return `${'  '.repeat(Math.min(s.depth || 0, 6))}${at}${symbolLabel(s)}${container}`
  })
  let tail = ''
  if (r.total > shown.length) tail = `\n(Showing the first ${shown.length} of ${r.total} symbols.)`
  tail += '\n(Positions are line:character; pass them to goToDefinition, findReferences or hover.)'
  return { output: `Symbols in ${file} (${r.total}):\n${lines.join('\n')}${tail}${busyNote(r)}`, display }
}

function formatWorkspaceSymbols(r, ctx) {
  const shown = r.symbols.slice(0, MAX_WORKSPACE_SYMBOLS)
  const display = {
    ...baseDisplay(r, ctx),
    symbols: shown.map((s) => ({ name: s.name, kind: s.kind, path: s.path, line: s.line, ...(s.container ? { container: s.container } : {}) })),
  }
  if (!r.total) {
    return { output: `No symbol matching "${r.query}" found in the workspace (${r.server}). Check the spelling (try a shorter part of the name), or Grep for "${r.query}".${busyNote(r)}`, display }
  }
  const points = shown.map((s) => ({ path: s.path, line: s.line || 1, character: s.character || 1, label: `${s.kind} ${s.name}${s.container ? ` (in ${s.container})` : ''}` }))
  const lines = []
  let last = null
  for (const p of points) {
    const shownPath = rel(p.path, ctx)
    if (last !== null && shownPath !== last) lines.push('')
    last = shownPath
    lines.push(`${shownPath}:${p.line}:${p.character}: ${p.label}`)
  }
  let tail = ''
  if (r.total > shown.length) tail = `\n(Showing the first ${shown.length} of ${r.total}. Use a more specific query.)`
  return { output: `Found ${plural(r.total, 'symbol')} matching "${r.query}":\n${lines.join('\n')}${tail}${busyNote(r)}`, display }
}

function formatItems(r, ctx) {
  const shown = r.items.slice(0, MAX_ITEMS)
  const display = { ...baseDisplay(r, ctx), symbols: shown.map((s) => ({ name: s.name, kind: s.kind, path: s.path, line: s.line })) }
  if (!r.total) return { output: noCallItem(r, ctx), display }
  const lines = shown.map((s) => `${rel(s.path, ctx)}:${s.line}:${s.character}: ${symbolLabel(s)}`)
  return {
    output: `Call hierarchy item${r.total > 1 ? 's' : ''} at ${where(r, ctx)}:\n${lines.join('\n')}\n(Use incomingCalls to find its callers, or outgoingCalls to find the functions it calls, with the same position.)${adjustmentNote(r)}${busyNote(r)}`,
    display,
  }
}

function formatCalls(r, ctx) {
  const incoming = r.operation === 'incomingCalls'
  const shown = r.calls.slice(0, MAX_CALLS)
  const display = {
    ...baseDisplay(r, ctx),
    calls: shown.map((c) => {
      // Appel entrant : où l'appel a lieu ; appel sortant : où la fonction appelée est définie.
      const at = incoming && c.sites.length ? c.sites[0] : c
      return { name: c.name, kind: c.kind, path: at.path, line: at.line, direction: c.direction }
    }),
  }
  if (!r.target) return { output: noCallItem(r, ctx), display }
  const target = `${r.target.kind} ${r.target.name} (${rel(r.target.path, ctx)}:${r.target.line}:${r.target.character})`
  if (!r.total) {
    const none = incoming ? `No callers found for ${target}. It may be unused, called dynamically, or called only from files the language server has not indexed; try findReferences or Grep.` : `${target} calls no other function or method known to the language server.`
    return { output: `${none}${adjustmentNote(r)}${busyNote(r)}`, display }
  }
  const lines = []
  let last = null
  for (const c of shown) {
    if (incoming) {
      const site = c.sites[0] || c
      const shownPath = rel(site.path, ctx)
      if (last !== null && shownPath !== last) lines.push('')
      last = shownPath
      const more = c.sites.length > 1 ? ` (+${c.sites.length - 1} more call${c.sites.length > 2 ? 's' : ''} at line${c.sites.length > 2 ? 's' : ''} ${c.sites.slice(1, 6).map((s) => s.line).join(', ')})` : ''
      lines.push(`${shownPath}:${site.line}:${site.character}: in ${c.kind} ${c.name}:${site.preview ? ` ${site.preview}` : ''}${more}`)
    } else {
      const shownPath = rel(c.path, ctx)
      if (last !== null && shownPath !== last) lines.push('')
      last = shownPath
      const at = c.sites.length ? ` — called at line${c.sites.length > 1 ? 's' : ''} ${[...new Set(c.sites.map((s) => s.line))].slice(0, 6).join(', ')}` : ''
      lines.push(`${shownPath}:${c.line}:${c.character}: ${c.kind} ${c.name}${at}`)
    }
  }
  const head = incoming ? `Found ${plural(r.total, 'caller')} of ${target}:` : `Found ${plural(r.total, 'function')} called by ${target}:`
  let tail = ''
  if (r.total > shown.length) tail = `\n(Showing the first ${shown.length} of ${r.total}.)`
  return { output: `${head}\n${lines.join('\n')}${tail}${adjustmentNote(r)}${busyNote(r)}`, display }
}

function format(r, ctx) {
  switch (r.kind) {
    case 'locations': return formatLocations(r, ctx)
    case 'hover': return formatHover(r, ctx)
    case 'symbols': return r.operation === 'workspaceSymbol' ? formatWorkspaceSymbols(r, ctx) : formatDocumentSymbols(r, ctx)
    case 'items': return formatItems(r, ctx)
    default: return formatCalls(r, ctx)
  }
}

// ---------------------------------------------------------------------------------------
// Outil

const DESCRIPTION = `Code intelligence from language servers (LSP): jump to definitions, find references, read type information and list symbols, with the precision of a compiler instead of a text search.

Operations:
- goToDefinition: where the symbol at the position is defined
- findReferences: every reference to the symbol at the position, across the project
- hover: type signature and documentation of the symbol at the position
- documentSymbol: outline of the file (classes, functions, methods, variables) with their positions
- workspaceSymbol: search symbols by name across the project (set query to the name; filePath selects the language)
- goToImplementation: implementations of the interface, trait or abstract method at the position
- prepareCallHierarchy: the function or method at the position, as a call hierarchy item
- incomingCalls: the functions and methods that call the function at the position
- outgoingCalls: the functions and methods called by the function at the position

Parameters:
- filePath: the file to work on (absolute, or relative to the working directory)
- line: the line number, 1-based, as shown by Read
- character: the column, 1-based, as shown in editors; it must be on the symbol name. When unsure, also set query to the symbol name: the position is then moved to that name on the line.

Usage notes:
- Prefer LSP to Grep when you need the real definition, the real references or the type of a symbol: it understands imports, scopes, overloads and re-exports. Use Grep for text, comments and strings.
- documentSymbol gives the positions of all symbols of a file: use them for the other operations.
- The language server starts on the first call for a language (a few seconds, longer for a large project); later calls are fast.
- If no language server is installed for the file type, the error says which one to install.`

const LSP = {
  name: 'LSP',
  label: 'Intelligence de code',
  kind: 'read',
  readOnly: true,
  deferred: true,
  searchHint: 'code intelligence: go to definition, find references, hover type info, document and workspace symbols, implementations, call hierarchy (language servers)',
  enabled(env) {
    if (env?.code?.lsp === false || env?.settings?.code?.lsp === false) return false
    try {
      return lsp.isAvailable({ settings: env?.settings || {}, root: env?.root || null })
    } catch {
      return false
    }
  },
  description: DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      operation: { type: 'string', enum: OPERATIONS, description: 'The LSP operation to perform.' },
      filePath: { type: 'string', description: 'The absolute or relative path to the file.' },
      line: { type: 'integer', description: 'The line number (1-based, as shown by Read and in editors).' },
      character: { type: 'integer', description: 'The character offset on the line (1-based, as shown in editors). Put it on the symbol name.' },
      query: { type: 'string', description: 'workspaceSymbol: the symbol name to search for. Other operations: optional name of the symbol at the position, used to correct an imprecise line/character.' },
    },
    required: ['operation', 'filePath'],
    additionalProperties: false,
  },
  aliases: {
    op: 'operation', action: 'operation', method: 'operation', command: 'operation', request: 'operation', kind: 'operation',
    file_path: 'filePath', path: 'filePath', file: 'filePath', filename: 'filePath', uri: 'filePath', document: 'filePath', target_file: 'filePath',
    line_number: 'line', lineNumber: 'line', row: 'line', ln: 'line',
    column: 'character', col: 'character', char: 'character', ch: 'character', character_offset: 'character', offset: 'character', column_number: 'character',
    symbol: 'query', name: 'query', symbol_name: 'query', symbolName: 'query', search: 'query', text: 'query', identifier: 'query',
  },
  normalize: normalizeLspArgs,
  target(input, ctx) {
    try {
      return { paths: [resolveFile(input, ctx)] }
    } catch {
      return { paths: typeof input?.filePath === 'string' && input.filePath.trim() ? [input.filePath] : [] }
    }
  },
  async execute(input, ctx) {
    const args = normalizeLspArgs(input) || {}
    if (!OPERATIONS.includes(args.operation)) throw new Error(`Unknown operation "${args.operation}". Use one of: ${OPERATIONS.join(', ')}.`)
    const file = resolveFile(args, ctx)
    checkFile(file, ctx)
    const positional = !['documentSymbol', 'workspaceSymbol'].includes(args.operation)
    if (positional && !Number.isInteger(args.line)) {
      throw new Error(`${args.operation} needs line and character (1-based) pointing at the symbol name. Read the file to find them, or call documentSymbol on ${file} to list the symbols with their positions.`)
    }
    if (args.operation === 'workspaceSymbol' && !args.query && !Number.isInteger(args.line)) {
      throw new Error('workspaceSymbol needs query: the name (or part of the name) of the symbol to search for, e.g. query: "UserService".')
    }
    const roots = [ctx?.root, ...(Array.isArray(ctx?.dirs) ? ctx.dirs : [])].filter(Boolean)
    const result = await lsp.run({
      operation: args.operation,
      file,
      line: args.line,
      character: positional || args.operation === 'workspaceSymbol' ? args.character ?? 1 : undefined,
      query: args.query,
      roots,
      settings: ctx?.settings || {},
      signal: ctx?.signal,
      onProgress: (text) => {
        try { ctx?.progress?.({ output: text }) } catch { /* facultatif */ }
      },
    })
    return format(result, ctx)
  },
}

const tools = [LSP]

module.exports = { tools, LSP, normalizeLspArgs, matchOperation, format }
