'use strict'
const conversations = require('../../models/conversation')
const { text, integer } = require('./schema')
const enabled = (s) => s.privacy?.searchConversations !== false
const tools = [
  { name: 'conversation_search', label: 'Recherche dans les conversations', group: 'conversations', core: true,
    description: 'Search old conversations by keywords; return snippets with conversationId and messageId for read_conversation.',
    properties: { query: text('Keywords in the original language.', 200, { minLength: 1 }) }, enabled,
    execute: ({ query }) => ({ results: conversations.searchMessages(query, { limit: 10 }) }) },
  { name: 'recent_chats', label: 'Conversations récentes', group: 'conversations', cache: false,
    description: 'List conversations updated in a time window. Defaults to the last seven days. Dates use ISO 8601.',
    properties: { since: text('Inclusive ISO date.', 40), until: text('Inclusive ISO date.', 40), limit: integer('Maximum chats.', 1, 50, { default: 20 }) }, required: [], enabled,
    execute: ({ since, until, limit }) => {
      const from = since ? Date.parse(since) : Date.now() - 7 * 86400000
      const to = until ? Date.parse(until) : Date.now()
      if (!Number.isFinite(from) || !Number.isFinite(to) || from > to) throw new Error('Fenêtre de dates invalide.')
      return { conversations: conversations.listConversations().filter((c) => c.updatedAt >= from && c.updatedAt <= to).slice(0, limit) }
    } },
  { name: 'read_conversation', label: 'Lecture d’une conversation', group: 'conversations', cache: false,
    description: 'Read a previous conversation around the exact messageId found by conversation_search. With no anchor, reads recent messages.',
    properties: { conversation_id: text('Conversation ID.', 200, { minLength: 1 }), message_id: text('Anchor message ID.', 200), before: integer('Messages before anchor.', 0, 10, { default: 3 }), after: integer('Messages after anchor.', 0, 10, { default: 3 }) }, required: ['conversation_id'], enabled,
    execute: ({ conversation_id, message_id, before, after }) => {
      const c = conversations.getConversation(conversation_id)
      if (!c) throw new Error('Conversation introuvable.')
      const index = message_id ? c.messages.findIndex((m) => m.id === message_id) : Math.max(0, c.messages.length - 1)
      if (index < 0) throw new Error('Message repère introuvable.')
      const start = Math.max(0, index - before)
      const end = Math.min(c.messages.length, index + after + 1)
      return { conversationId: c.id, title: c.title, totalMessages: c.messages.length,
        messages: c.messages.slice(start, end).map((m) => ({ id: m.id, role: m.role, createdAt: m.createdAt, content: m.content.slice(0, 5000) })),
        previousMessageId: c.messages[start - 1]?.id, nextMessageId: c.messages[end]?.id }
    } },
]
module.exports = { tools }
