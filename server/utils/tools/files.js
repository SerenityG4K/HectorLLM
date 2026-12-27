'use strict'
const fs = require('node:fs')
const path = require('node:path')
const { workspace, safePath, readText, replaceUnique, artifact } = require('./storage')
const { text, integer, list } = require('./schema')
const { markWritten, realPath } = require('./urlTrust')
const enabled = (s) => s.tools?.files === true
const filePath = text('Path relative to this conversation workspace, e.g. outputs/report.md.', 300, { minLength: 1 })

const EXTRACTED_DIR = '.extracted'
// Texte extrait d'un fichier joint (documents) : lu à la place du fichier, sauf si celui-ci a
// été modifié depuis (str_replace sur un fichier texte).
const MAX_EXTRACTED_BYTES = 64 * 1024 * 1024

function extractedText(root, relative, file) {
  if (typeof relative !== 'string') return null
  const clean = relative.split('/').filter((x) => x && x !== '.').join('/')
  if (!clean || clean.startsWith(`${EXTRACTED_DIR}/`)) return null
  let side
  try { side = safePath(root, `${EXTRACTED_DIR}/${clean}.md`) } catch { return null }
  if (!fs.existsSync(side)) return null
  const st = fs.statSync(side)
  if (!st.isFile() || st.size > MAX_EXTRACTED_BYTES || st.mtimeMs + 1000 < fs.statSync(file).mtimeMs) return null
  return fs.readFileSync(side, 'utf8')
}

/** Écrit un fichier de l'espace, sauf le texte extrait d'une pièce jointe, que `view` rend à la place du fichier. */
function write(c, p, content, { create = false } = {}) {
  const root = workspace(c.conversationId)
  const file = safePath(root, p, { mkdir: create })
  const [folder] = path.relative(realPath(root), realPath(path.dirname(file))).split(path.sep)
  if (folder === EXTRACTED_DIR) throw new Error('Ce dossier est réservé au texte extrait des fichiers joints : écrivez dans outputs/.')
  const text = typeof content === 'function' ? content(file) : content
  if (!create || !fs.existsSync(file)) markWritten(c, p)
  fs.writeFileSync(file, text, create ? { flag: 'wx' } : undefined)
}

const tools = [
  { name: 'create_file', label: 'Création d’un fichier', group: 'files', mutates: true, cache: false,
    description: 'Create a new UTF-8 file in this chat workspace. Fails if the path exists.', properties: { path: filePath, content: text('Exact contents, including newlines.', 200000) }, enabled,
    execute: ({ path: p, content }, c) => { write(c, p, content, { create: true }); return { created: p } } },
  { name: 'str_replace', label: 'Modification d’un fichier', group: 'files', mutates: true, cache: false,
    description: 'Replace exactly one literal occurrence in an existing text file. Fails if absent or ambiguous.', properties: { path: filePath, old_str: text('Exact unique text.', 100000, { minLength: 1 }), new_str: text('Replacement.', 100000) }, enabled,
    execute: ({ path: p, old_str, new_str }, c) => { write(c, p, (f) => replaceUnique(readText(f), old_str, new_str)); return { updated: p } } },
  // Chargé d'emblée : c'est la suite naturelle d'une page web tronquée par web_fetch,
  // et un modèle qui doit d'abord découvrir l'outil renonce plutôt que de continuer.
  { name: 'view', label: 'Lecture d’un fichier', group: 'files', core: true, cache: false,
    description: 'Read numbered lines, display an image, or list a directory in this conversation workspace. Files the user attached are in uploads/: documents (PDF, Word, spreadsheets, presentations…) are read as their extracted text, so keep reading a long attachment from the line given in the message. Also the way to keep reading a page fetched with web_fetch: pass the file path it returned and the line to start from. Images are also supplied to vision-capable models.',
    properties: { path: { ...filePath, default: '.' }, start_line: integer('First line (one based).', 1, 1000000, { default: 1 }), end_line: integer('Last line, maximum 300 per call.', 1, 1000000), start_column: integer('First column in start_line, for continuing very long lines. Use returned nextColumn.', 1, 2097152, { default: 1 }) }, required: [], enabled,
    execute: ({ path: p, start_line, end_line, start_column }, c) => {
      const root = workspace(c.conversationId)
      const f = safePath(root, p)
      if (fs.statSync(f).isDirectory()) return { path: p, entries: fs.readdirSync(f, { withFileTypes: true }).filter((e) => !(f === root && e.name === EXTRACTED_DIR)).slice(0, 200).map((e) => ({ name: e.name, type: e.isSymbolicLink() ? 'blocked_link' : e.isDirectory() ? 'directory' : 'file' })) }
      if (/\.(png|jpe?g|webp|gif)$/i.test(f)) {
        if (fs.statSync(f).size > 5 * 1024 * 1024) throw new Error('Image trop volumineuse (5 Mo).')
        return { image: artifact(c.conversationId, p), imageData: `data:image/${path.extname(f).slice(1).replace('jpg', 'jpeg')};base64,${fs.readFileSync(f).toString('base64')}` }
      }
      const extracted = extractedText(root, p, f)
      const lines = (extracted ?? readText(f)).split('\n')
      const end = Math.min(end_line || start_line + 199, start_line + 299, lines.length)
      if (end_line && end_line < start_line) throw new Error('Intervalle de lignes invalide.')
      let content = '', nextLine = start_line, nextColumn = start_column
      while (nextLine <= end && content.length < 11000) {
        const line = lines[nextLine - 1].slice(nextColumn - 1)
        const available = Math.max(1, 12000 - content.length - 20)
        content += `${nextLine}: ${line.slice(0, available)}\n`
        if (line.length > available) { nextColumn += available; break }
        nextLine++; nextColumn = 1
      }
      return { path: p, ...(extracted != null ? { source: 'extracted text of the attached file' } : {}), totalLines: lines.length, startLine: start_line, endLine: Math.min(nextLine - (nextColumn === 1 ? 1 : 0), lines.length), content: content.replace(/\n$/, ''), hasMore: nextLine <= lines.length, nextLine: nextLine <= lines.length ? nextLine : undefined, nextColumn: nextLine <= lines.length ? nextColumn : undefined }
    } },
  { name: 'present_files', label: 'Fichiers disponibles', group: 'files',
    description: 'Show existing workspace files as visible download cards. Does not create files.', properties: { paths: list(filePath, 10, { minItems: 1 }) }, enabled,
    execute: ({ paths }, c) => ({ files: paths.map((p) => artifact(c.conversationId, p)) }) },
]
module.exports = { tools }
