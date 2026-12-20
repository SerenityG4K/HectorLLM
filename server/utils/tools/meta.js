'use strict'
const { text } = require('./schema')
const tools = [
  { name: 'tool_search', label: 'Découverte d’outils', group: 'meta', core: true, cache: false,
    description: 'Load deferred tool definitions before calling them. Search by exact name, task or category: web, conversations, files, memory, widgets, services, meta, mcp. Use the returned wire name.',
    properties: { query: text('Tool names or task keywords.', 300, { minLength: 1 }) }, enabled: () => true,
    execute: ({ query }, ctx) => ctx.discoverTools(query) },
  { name: 'suggest_research', label: 'Proposition de recherche approfondie', group: 'meta',
    description: 'Propose a background multi-source research task (typically 5–10 minutes). Nothing starts until the user clicks Start. Requires web search and fetch.',
    properties: { topic: text('Precise research question.', 3000, { minLength: 1 }), scope: text('Scope, desired evidence and output.', 3000, { minLength: 1 }) },
    enabled: (s) => s.tools?.research === true && s.tools.webFetch
      && s.tools.webSearch && !require('./searchProviders').missingConfiguration(s.tools),
    execute: (args) => ({ widget: { type: 'research', title: 'Recherche approfondie', ...args } }) },
  { name: 'end_conversation', label: 'Clôture de la conversation', group: 'meta', mutates: true, halts: true, cache: false,
    description: 'Close this chat only when the user explicitly wants to end it. Keep the entire history, permanently disable further messages; the user can fork a new chat.',
    properties: { message: text('Final user-facing closing message.', 1000, { minLength: 1 }) }, enabled: () => true,
    execute: ({ message }, ctx) => { require('../../models/conversation').closeConversation(ctx.conversationId); return { closed: true, message } } },
]
module.exports = { tools }
