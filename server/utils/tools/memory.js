'use strict'
const files = require('../../models/memoryFiles')
const { text, list } = require('./schema')
const enabled = (s) => s.privacy?.searchConversations !== false
const writable = (s) => enabled(s) && s.privacy?.generateMemory !== false
const filePath = text('Relative memory path (.md or .txt). MEMORY.md is the primary memory.', 300, { minLength: 1 })
const tools = [
  { name: 'memory_read', label: 'Lecture de la mémoire', group: 'memory', core: true, cache: false,
    description: 'Read one or more local memory files. Default: MEMORY.md. Use memory_list to discover paths.',
    properties: { paths: list(filePath, 5, { minItems: 1, default: ['MEMORY.md'] }) }, required: [], enabled,
    execute: ({ paths }) => ({ files: paths.map((p) => ({ path: p, content: files.read(p) })) }) },
  { name: 'memory_list', label: 'Fichiers mémoire', group: 'memory', cache: false,
    description: 'List memory files, paths, sizes and modification dates.', properties: {}, enabled, execute: () => ({ entries: files.listFiles() }) },
  ...[
    ['memory_write', 'Écriture de la mémoire', 'write', { content: text('Complete new file contents, UTF-8.', 200000) }, 'Create or fully overwrite one memory file. Read existing content first to preserve facts.'],
    ['memory_append', 'Ajout à la mémoire', 'append', { line: text('Single line to append.', 10000) }, 'Append one line to an existing memory file.'],
    ['memory_str_replace', 'Correction de la mémoire', 'replace', { old_str: text('Exact unique text.', 100000, { minLength: 1 }), new_str: text('Replacement.', 100000) }, 'Replace exactly one occurrence in a memory file; returns only status.'],
    ['memory_delete', 'Suppression d’un fichier mémoire', 'delete', {}, 'Delete one entire memory file at the user’s request. The change is logged and can be undone.'],
  ].map(([name, label, operation, properties, description]) => ({ name, label, description, group: 'memory', mutates: true, cache: false, properties: { path: filePath, ...properties }, enabled: writable, execute: (args, ctx) => files.change(operation, args, ctx) })),
]
module.exports = { tools }
