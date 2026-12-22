'use strict'

// Outils du chat pour les connecteurs (Réglages › Connecteurs) : Hector liste, ajoute,
// modifie, retire et connecte des connecteurs quand l'utilisateur le demande (« ajoute le
// serveur MCP de Linear », « connecte-toi à mon wiki https://… »).
//
// Le chat n'ajoute que des connecteurs distants (une adresse) : il ne lance rien sur la
// machine (un connecteur local, une commande, passe par Hector Code ou par les réglages).
// Ajouter, modifier ou retirer demande l'accord de l'utilisateur sur une carte (`approval`,
// utils/tools/run.js) ; une tâche planifiée ne peut donc pas le faire. Quand le service
// demande un compte, la page de connexion s'ouvre dans le navigateur (statut `signin`) et
// l'outil attend le retour : les outils du connecteur servent dans la même réponse.

const agent = () => require('../connectors/agent')
const store = () => require('../connectors/store')

const enabled = () => true
const MASK = '••••'

const str = (description, maxLength = 2000) => ({ type: 'string', description, maxLength })
const bool = (description) => ({ type: 'boolean', description })
const map = (description) => ({ type: 'object', description, additionalProperties: { type: 'string', maxLength: 4000 }, maxProperties: 30 })
const reason = str('One short sentence shown to the user with the request, in their language: why this connector.', 500)

/** Arguments affichés (carte, historique de l'interface) : secrets masqués. */
function redact(args) {
  const out = { ...args }
  for (const k of ['api_key', 'oauth_client_secret']) if (out[k]) out[k] = MASK
  for (const k of ['headers', 'env']) {
    if (out[k] && typeof out[k] === 'object') out[k] = Object.fromEntries(Object.keys(out[k]).map((h) => [h, MASK]))
  }
  return out
}

function signinUpdate(ctx, open) {
  return (s) => ctx.update?.({ status: 'signin', signin: { id: s.id, name: s.name, url: s.url, open } })
}

function running(ctx) {
  ctx.update?.({ status: 'running', signin: undefined })
}

const ADD_DESCRIPTION = `Add a connector: a remote MCP server whose tools Hector can then use (in this chat and in Hector Code). Use it only when the user asks to connect a service or an MCP server.
Two ways:
- catalog: the id of a known service from connector_list (verified address). Services marked auth "token" need the user's key in api_key.
- url: the address of any remote MCP server (https://…, from the service's documentation; never guess it). headers carry an API key when the service uses one (e.g. {"Authorization": "Bearer …"}), with the value the user gave you. Services that sign in with an account need no header: HectorLLM handles the sign-in.
The user sees the connector and approves or refuses it. Then HectorLLM connects: if the service needs the user's account, its sign-in page opens in their browser and this call waits until they are signed in (up to 10 minutes). The result lists the connector's tools: load them with tool_search before calling them. If the user refuses, do not try again unless they ask.`

const tools = [
  {
    name: 'connector_list', label: 'Liste des connecteurs', group: 'connectors', cache: false,
    description: 'List the user\'s connectors (MCP servers linked to HectorLLM, shared by the chat and Hector Code): id, name, address, where each is available, status (connected, needs_auth, error…), tool count. Also returns the catalog of known services (id, name, URL, sign-in type) that connector_add can add by id.',
    properties: {}, enabled,
    execute: () => ({
      ...agent().listView(),
      note: 'Secrets (headers, keys) are never shown. Change a connector with connector_update, remove it with connector_remove, reconnect it or sign in again with connector_connect.',
    }),
  },
  {
    name: 'connector_add', label: 'Ajout d’un connecteur', group: 'connectors', mutates: true, cache: false,
    description: ADD_DESCRIPTION,
    inputSchema: {
      type: 'object',
      properties: {
        name: str('Name shown to the user (e.g. "Linear", "Team wiki"). Optional with catalog.', 60),
        catalog: str('Id of a catalog service (from connector_list), instead of url.', 60),
        url: str('Remote MCP server address (https://…; http:// only for a server on this computer).', 2048),
        transport: { type: 'string', enum: ['auto', 'http', 'sse'], description: 'auto (default): Streamable HTTP, then SSE for older servers.' },
        headers: map('Request headers, e.g. {"Authorization": "Bearer <key the user gave>"}. Only when the service uses an API key.'),
        api_key: str('catalog services with auth "token": the key or token the user gave.', 4000),
        oauth_client_id: str('Only for services that require a declared OAuth application: its client id (from the user).', 500),
        oauth_client_secret: str('Its client secret, if any.', 2000),
        oauth_scope: str('OAuth scopes to request, if the service documents specific ones.', 1000),
        description: str('One line: what the connector gives access to.', 300),
        chat: bool('Available in the chat (default true).'),
        code: bool('Available in Hector Code (default true).'),
        reason,
      },
      additionalProperties: false,
    },
    enabled, redact,
    deniedMessage: 'The user refused to add this connector. Do not add it again unless they ask.',
    approval: (args) => {
      const c = agent().validateNew(agent().buildNew(args, { allowLocal: false }))
      return { kind: 'connector', action: 'add', connector: agent().describe(c), reason: String(args.reason || '').slice(0, 500) }
    },
    execute: async (args, ctx) => {
      const c = store().create(agent().buildNew(args, { allowLocal: false }))
      const r = await agent().connectNow(c, { signal: ctx.signal, waitForSignin: !ctx.scheduled, onSignin: signinUpdate(ctx, true) })
      running(ctx)
      return { added: agent().describe(c), available: agent().scopeText(c), status: r.status, tools: r.tools, result: agent().connectionText(c, r, { chat: true }) }
    },
  },
  {
    name: 'connector_update', label: 'Modification d’un connecteur', group: 'connectors', mutates: true, cache: false,
    description: 'Change a connector: its address, headers (API key), name, where it is available (chat, code) or whether it is enabled. Give id (from connector_list) and only the fields to change; headers replace the whole set. The user approves the change; then the connector reconnects (opening the sign-in page if its account must be connected again).',
    inputSchema: {
      type: 'object',
      properties: {
        id: str('Connector id (or exact name) from connector_list.', 60),
        new_name: str('New name shown to the user.', 60),
        url: str('New remote address.', 2048),
        transport: { type: 'string', enum: ['auto', 'http', 'sse'], description: 'Transport.' },
        headers: map('New request headers (the whole set).'),
        oauth_client_id: str('OAuth client id (services that require a declared application).', 500),
        oauth_client_secret: str('OAuth client secret.', 2000),
        oauth_scope: str('OAuth scopes.', 1000),
        description: str('One line: what the connector gives access to.', 300),
        chat: bool('Available in the chat.'),
        code: bool('Available in Hector Code.'),
        enabled: bool('false: keep it saved but off.'),
        reason,
      },
      required: ['id'],
      additionalProperties: false,
    },
    enabled, redact,
    deniedMessage: 'The user refused this change. Do not make it again unless they ask.',
    approval: (args) => {
      const c = agent().requireConnector(args.id, 'connector_list')
      const next = agent().validatePatch(c, agent().buildPatch(c, args, { allowLocal: false }))
      return { kind: 'connector', action: 'update', connector: agent().describe(next), previous: agent().describe(c), reason: String(args.reason || '').slice(0, 500) }
    },
    execute: async (args, ctx) => {
      const c = agent().requireConnector(args.id, 'connector_list')
      const next = await store().update(c.id, agent().buildPatch(c, args, { allowLocal: false }))
      const r = await agent().connectNow(next, { signal: ctx.signal, waitForSignin: !ctx.scheduled, onSignin: signinUpdate(ctx, true) })
      running(ctx)
      return { updated: agent().describe(next), available: agent().scopeText(next), status: r.status, tools: r.tools, result: agent().connectionText(next, r, { chat: true }) }
    },
  },
  {
    name: 'connector_remove', label: 'Retrait d’un connecteur', group: 'connectors', mutates: true, cache: false,
    description: 'Remove a connector the user wants removed (id from connector_list). Its account sign-in is forgotten; its tools disappear from the chat and Hector Code. The user approves first.',
    properties: { id: str('Connector id (or exact name) from connector_list.', 60), reason },
    required: ['id'],
    enabled,
    deniedMessage: 'The user refused to remove this connector.',
    approval: (args) => {
      const c = agent().requireConnector(args.id, 'connector_list')
      return { kind: 'connector', action: 'remove', connector: agent().describe(c), reason: String(args.reason || '').slice(0, 500) }
    },
    execute: async (args) => {
      const c = agent().requireConnector(args.id, 'connector_list')
      await store().remove(c.id)
      return { removed: { id: c.id, name: c.name } }
    },
  },
  {
    name: 'connector_connect', label: 'Connexion d’un connecteur', group: 'connectors', cache: false,
    description: 'Reconnect a connector (id from connector_list) and report its tools, or its error. If its account must be signed in (status needs_auth), a sign-in button appears for the user and this call waits until they have signed in (up to 10 minutes).',
    properties: { id: str('Connector id (or exact name) from connector_list.', 60) },
    required: ['id'],
    enabled,
    execute: async ({ id }, ctx) => {
      const c = agent().requireConnector(id, 'connector_list')
      const r = await agent().connectNow(c, { signal: ctx.signal, waitForSignin: !ctx.scheduled, onSignin: signinUpdate(ctx, false) })
      running(ctx)
      return { connector: agent().describe(c), available: agent().scopeText(c), status: r.status, tools: r.tools, result: agent().connectionText(c, r, { chat: true }) }
    },
  },
]

module.exports = { tools, redact }
