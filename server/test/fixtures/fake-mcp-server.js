'use strict'

// Faux serveur MCP pour les tests d'Hector Code (SDK serveur, API bas niveau : schémas JSON
// bruts, annotations, noms longs). Lancé en stdio (`node fake-mcp-server.js [args]`) ou créé
// en mémoire (createFakeServer) pour le transport HTTP.
//
// Variables d'environnement (mode stdio) :
//   FAKE_MCP_NO_RESOURCES=1  aucune ressource (capacité absente)
//   FAKE_MCP_CRASH=1         écrit sur stderr puis quitte (code 3) avant l'initialisation
//   FAKE_MCP_HANG=1          ne répond jamais (délai de connexion)
//   FAKE_MCP_STUBBORN=1      reste en vie après la fin de stdin (il faut tuer l'arbre)

const { Server } = require('@modelcontextprotocol/sdk/server/index.js')
const { StdioServerTransport } = require('@modelcontextprotocol/sdk/server/stdio.js')
const {
  ListToolsRequestSchema, CallToolRequestSchema, ListResourcesRequestSchema, ReadResourceRequestSchema, McpError, ErrorCode,
} = require('@modelcontextprotocol/sdk/types.js')

// PNG 1×1.
const PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='
const LONG_NAME = 'retrieve_the_complete_history_of_every_single_commit_in_this_repository_with_details'

function hugeSchema() {
  const properties = {}
  for (let i = 0; i < 600; i++) properties[`field_${i}`] = { type: 'string', description: `Field number ${i}: ${'x'.repeat(90)}` }
  return { type: 'object', properties }
}

function createFakeServer({ name = 'fake', resources = true } = {}) {
  const server = new Server(
    { name, version: '1.2.3' },
    { capabilities: { tools: { listChanged: true }, ...(resources ? { resources: { listChanged: true } } : {}) }, instructions: 'Fake MCP server used by the Hector Code tests.' },
  )
  const notes = new Map()
  let dynamic = false

  const tools = () => [
    {
      name: 'echo',
      title: 'Echo',
      description: 'Echoes the given text back. Use it to test the connection.',
      inputSchema: { $schema: 'http://json-schema.org/draft-07/schema#', type: 'object', properties: { text: { type: 'string', description: 'Text to echo' } }, required: ['text'], additionalProperties: false },
      annotations: { readOnlyHint: true },
    },
    {
      name: 'write_note',
      description: 'Saves a note in the server memory.',
      inputSchema: { type: 'object', properties: { name: { type: 'string' }, content: { type: 'string' } }, required: ['name', 'content'] },
    },
    {
      name: 'screenshot',
      description: 'Returns a tiny PNG image.',
      inputSchema: { type: 'object', properties: {} },
      annotations: { readOnlyHint: true, title: 'Screenshot' },
    },
    { name: 'fail', description: 'Always reports an error.', inputSchema: { type: 'object', properties: {} } },
    {
      name: 'structured',
      description: 'Returns structured content only.',
      inputSchema: { type: 'object', properties: {} },
      outputSchema: { type: 'object', properties: { count: { type: 'number' }, items: { type: 'array', items: { type: 'string' } } }, required: ['count'] },
    },
    { name: 'info', description: 'Returns the process id, working directory, arguments and selected environment variables.', inputSchema: { type: 'object', properties: {} }, annotations: { readOnlyHint: true } },
    { name: 'embedded', description: 'Returns an embedded resource and a resource link.', inputSchema: { type: 'object', properties: {} } },
    { name: 'add_tool', description: 'Adds the tool dynamic_tool (tools/list_changed).', inputSchema: { type: 'object', properties: {} } },
    { name: 'slow', description: 'Waits before answering.', inputSchema: { type: 'object', properties: { ms: { type: 'number' } } } },
    { name: LONG_NAME, description: 'A tool with a very long name.', inputSchema: { type: 'object', properties: {} }, annotations: { readOnlyHint: true } },
    { name: 'huge', description: 'A tool whose input schema is too large.', inputSchema: hugeSchema() },
    ...(dynamic ? [{ name: 'dynamic_tool', description: 'Added at runtime.', inputSchema: { type: 'object', properties: {} } }] : []),
  ]

  server.setRequestHandler(ListToolsRequestSchema, async () => ({ tools: tools() }))

  server.setRequestHandler(CallToolRequestSchema, async (req, extra) => {
    const args = req.params.arguments || {}
    switch (req.params.name) {
      case 'echo':
        return { content: [{ type: 'text', text: `echo: ${args.text}` }] }
      case 'write_note':
        notes.set(String(args.name), String(args.content))
        return { content: [{ type: 'text', text: `Saved note ${args.name} (${notes.size} note${notes.size > 1 ? 's' : ''}).` }] }
      case 'screenshot':
        return { content: [{ type: 'text', text: 'Screenshot taken.' }, { type: 'image', data: PNG, mimeType: 'image/png' }] }
      case 'fail':
        return { isError: true, content: [{ type: 'text', text: 'Something went wrong: disk full' }] }
      case 'structured':
        return { content: [], structuredContent: { count: 2, items: ['a', 'b'] } }
      case 'info':
        return {
          content: [{
            type: 'text',
            text: JSON.stringify({ pid: process.pid, ppid: process.ppid, cwd: process.cwd(), argv: process.argv.slice(2), env: { FAKE_TOKEN: process.env.FAKE_TOKEN ?? null, FAKE_MODE: process.env.FAKE_MODE ?? null, HECTOR_DATA_DIR: process.env.HECTOR_DATA_DIR ?? null } }),
          }],
        }
      case 'embedded':
        return {
          content: [
            { type: 'resource', resource: { uri: 'fake://readme', mimeType: 'text/plain', text: 'Embedded readme text' } },
            { type: 'resource', resource: { uri: 'fake://bin', mimeType: 'application/octet-stream', blob: 'AAEC' } },
            { type: 'resource_link', uri: 'fake://logo', name: 'logo', mimeType: 'image/png' },
          ],
        }
      case 'add_tool':
        dynamic = true
        await server.sendToolListChanged()
        return { content: [{ type: 'text', text: 'dynamic_tool added' }] }
      case 'slow': {
        const ms = Number(args.ms) || 1000
        await new Promise((resolve, reject) => {
          const timer = setTimeout(resolve, ms)
          extra?.signal?.addEventListener('abort', () => { clearTimeout(timer); reject(new Error('cancelled')) }, { once: true })
        })
        return { content: [{ type: 'text', text: 'done' }] }
      }
      case LONG_NAME:
        return { content: [{ type: 'text', text: 'long history' }] }
      case 'dynamic_tool':
        if (dynamic) return { content: [{ type: 'text', text: 'dynamic ok' }] }
        break
      default:
        break
    }
    throw new McpError(ErrorCode.MethodNotFound, `Unknown tool: ${req.params.name}`)
  })

  if (resources) {
    server.setRequestHandler(ListResourcesRequestSchema, async () => ({
      resources: [
        { uri: 'fake://readme', name: 'README', mimeType: 'text/plain', description: 'The fake project readme.' },
        { uri: 'fake://logo', name: 'logo', mimeType: 'image/png' },
      ],
    }))
    server.setRequestHandler(ReadResourceRequestSchema, async (req) => {
      const uri = req.params.uri
      if (uri === 'fake://readme') return { contents: [{ uri, mimeType: 'text/plain', text: 'Hello from the fake README' }] }
      if (uri === 'fake://logo') return { contents: [{ uri, mimeType: 'image/png', blob: PNG }] }
      throw new McpError(ErrorCode.InvalidParams, `Resource not found: ${uri}`)
    })
  }
  return server
}

module.exports = { createFakeServer, PNG, LONG_NAME }

if (require.main === module) {
  if (process.env.FAKE_MCP_CRASH) {
    process.stderr.write('fatal: missing configuration FAKE_API_URL\n')
    process.exit(3)
  }
  process.stderr.write(`fake mcp server started (pid ${process.pid})\n`)
  if (process.env.FAKE_MCP_HANG) {
    setInterval(() => {}, 1 << 30)
  } else {
    const server = createFakeServer({ resources: !process.env.FAKE_MCP_NO_RESOURCES })
    server.connect(new StdioServerTransport()).catch((err) => {
      process.stderr.write(`connect failed: ${err.message}\n`)
      process.exit(1)
    })
    if (process.env.FAKE_MCP_STUBBORN) setInterval(() => {}, 1 << 30) // ignore la fin de stdin
    else process.stdin.on('end', () => process.exit(0))
  }
}
