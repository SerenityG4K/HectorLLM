'use strict'

// Fichiers joints au chat. Le modèle du chat ne lit jamais le disque d'une machine : le client
// (qui peut tourner sur un autre ordinateur que le serveur) envoie les octets du fichier.
//
//  1. stage(octets, nom)  POST /api/chat/uploads : le fichier attend dans `chat-uploads/<id>/`
//     (24 h au plus) avec son texte extrait (utils/documents) ; le client affiche ce qu'on en
//     a tiré (format, pages, feuilles…) avant l'envoi.
//  2. claim(id, discussion) à l'envoi du message : le fichier rejoint l'espace de fichiers de la
//     discussion (`uploads/<nom>`, texte extrait dans `.extracted/uploads/<nom>.md`, lu par
//     l'outil view) ; la pièce jointe enregistrée avec le message ne garde que ses métadonnées.
//  3. context(fichiers) : bloc ajouté au message pour le modèle (texte, coupé au-delà d'un
//     budget ; le reste se lit avec view).

const fs = require('node:fs')
const path = require('node:path')
const crypto = require('node:crypto')
const { dataDir } = require('./database')
const { extract } = require('./documents')
const { workspace, safePath } = require('./tools/storage')

const MAX_UPLOAD_BYTES = 100 * 1024 * 1024
const MAX_FILES_PER_MESSAGE = 20
const STAGING_TTL_MS = 24 * 60 * 60 * 1000
// Texte recopié dans le message, par fichier et pour l'ensemble du message (le reste : view).
const INLINE_FILE_CHARS = 40000
const INLINE_TOTAL_CHARS = 100000
const EXTRACTED_DIR = '.extracted'
const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/

function stagingRoot() {
  const dir = path.join(dataDir(), 'chat-uploads')
  fs.mkdirSync(dir, { recursive: true })
  return dir
}

function stagingDir(id) {
  if (typeof id !== 'string' || !ID.test(id)) throw new Error('Identifiant de fichier joint invalide.')
  return path.join(stagingRoot(), id)
}

/** Nom de fichier sûr sous Windows et dans l'espace de la discussion (extension gardée). */
function cleanName(name) {
  let base = path.basename(String(name || '').replace(/\\/g, '/')).normalize('NFC')
  base = base.replace(/[<>:"/\\|?*\x00-\x1f]/g, '_').replace(/[. ]+$/g, '').replace(/^\s+/, '')
  if (/^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(base)) base = `_${base}`
  if (!base || base === '.' || base === '..') base = 'fichier'
  if (base.length > 120) {
    const ext = path.extname(base).slice(0, 16)
    base = base.slice(0, 120 - ext.length).replace(/[. ]+$/g, '') + ext
  }
  return base
}

/** Efface les fichiers en attente depuis plus de 24 h (jamais envoyés). */
function purge(now = Date.now()) {
  let names
  try { names = fs.readdirSync(stagingRoot()) } catch { return }
  for (const name of names) {
    if (!ID.test(name)) continue
    const dir = path.join(stagingRoot(), name)
    try {
      if (now - fs.statSync(dir).mtimeMs > STAGING_TTL_MS) fs.rmSync(dir, { recursive: true, force: true })
    } catch { /* déjà parti */ }
  }
}

/** Ce que le client voit d'un fichier en attente. */
function publicInfo(meta) {
  const out = { id: meta.id, name: meta.name, size: meta.size, type: meta.mime, format: meta.format, label: meta.label, kind: meta.kind }
  for (const k of ['pages', 'sheets', 'slides', 'chapters', 'cells', 'files', 'chars', 'note', 'truncated', 'error']) if (meta[k] != null && meta[k] !== '') out[k] = meta[k]
  if (meta.images) out.images = meta.images
  return out
}

/**
 * Met un fichier en attente et en extrait le texte. Renvoie ce que le client affiche.
 */
async function stage(buffer, rawName) {
  if (!Buffer.isBuffer(buffer)) throw new Error('Contenu du fichier manquant.')
  if (buffer.length > MAX_UPLOAD_BYTES) throw new Error(`Fichier trop volumineux (${(buffer.length / 1048576).toFixed(1)} Mo, ${MAX_UPLOAD_BYTES / 1048576} Mo au plus).`)
  purge()
  const id = crypto.randomUUID()
  const dir = stagingDir(id)
  fs.mkdirSync(dir)
  try {
    const name = cleanName(rawName)
    fs.writeFileSync(path.join(dir, 'file'), buffer)
    const info = await extract(buffer, name)
    const text = info.text || ''
    fs.writeFileSync(path.join(dir, 'text.md'), text)
    if (info.images?.length) fs.writeFileSync(path.join(dir, 'images.json'), JSON.stringify(info.images))
    const meta = {
      id, name, size: buffer.length, mime: info.mime, format: info.format, label: info.label, kind: info.kind,
      pages: info.pages, sheets: info.sheets, slides: info.slides, chapters: info.chapters, cells: info.cells, files: info.files,
      language: info.language, encoding: info.encoding, note: info.note, truncated: info.truncated, error: info.error,
      chars: text.length, images: info.images?.length || undefined, createdAt: Date.now(),
    }
    fs.writeFileSync(path.join(dir, 'meta.json'), JSON.stringify(meta))
    return publicInfo(meta)
  } catch (err) {
    fs.rmSync(dir, { recursive: true, force: true })
    throw err
  }
}

function readMeta(id) {
  try { return JSON.parse(fs.readFileSync(path.join(stagingDir(id), 'meta.json'), 'utf8')) } catch { return null }
}

/** Le fichier en attente existe-t-il encore ? */
function exists(id) {
  return !!readMeta(id)
}

/** Retire un fichier en attente (l'utilisateur l'a enlevé de la saisie). */
function remove(id) {
  fs.rmSync(stagingDir(id), { recursive: true, force: true })
}

/** Chemin libre `uploads/<nom>` dans l'espace de la discussion (« nom (2).ext » sinon). */
function freePath(root, name) {
  const ext = path.extname(name)
  const stem = name.slice(0, name.length - ext.length)
  for (let n = 1; n < 1000; n++) {
    const rel = `uploads/${n === 1 ? name : `${stem} (${n})${ext}`}`
    if (!fs.existsSync(safePath(root, rel))) return rel
  }
  return `uploads/${stem}-${crypto.randomUUID().slice(0, 8)}${ext}`
}

/** Fichier du texte extrait d'un fichier de l'espace (`.extracted/<chemin>.md`). */
function extractedPath(root, relative) {
  return safePath(root, `${EXTRACTED_DIR}/${relative}.md`)
}

/**
 * Rattache un fichier en attente à une discussion : `{ attachment, text, images, meta }`.
 * `attachment` est enregistré avec le message ; `images` (pages d'un PDF scanné, image
 * convertie) rejoignent les images du message.
 */
function claim(id, conversationId) {
  const meta = readMeta(id)
  if (!meta) throw new Error('Ce fichier joint a expiré : joignez-le de nouveau.')
  const dir = stagingDir(id)
  const root = workspace(conversationId)
  const rel = freePath(root, meta.name)
  fs.copyFileSync(path.join(dir, 'file'), safePath(root, rel, { mkdir: true }), fs.constants.COPYFILE_EXCL)
  const text = fs.readFileSync(path.join(dir, 'text.md'), 'utf8')
  // Texte extrait, lu par view à la place du fichier : documents, et fichiers texte que view ne
  // sait pas lire tels quels (autre jeu de caractères qu'UTF-8, plus de 2 Mo).
  if (text && (meta.kind !== 'text' || meta.encoding !== 'utf-8' || meta.size > 2 * 1024 * 1024)) {
    fs.writeFileSync(safePath(root, `${EXTRACTED_DIR}/${rel}.md`, { mkdir: true }), text)
  }
  let images = []
  try { images = JSON.parse(fs.readFileSync(path.join(dir, 'images.json'), 'utf8')) } catch { images = [] }
  fs.rmSync(dir, { recursive: true, force: true })
  const attachment = { name: meta.name, type: meta.mime, kind: 'file', path: rel, size: meta.size, format: meta.format, label: meta.label }
  for (const k of ['pages', 'sheets', 'slides', 'chars']) if (meta[k] != null) attachment[k] = meta[k]
  if (meta.kind === 'binary') attachment.unreadable = true
  return { attachment, text, images, meta: { ...meta, path: rel } }
}

const escapeAttr = (s) => String(s ?? '').replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;')

function humanSize(n) {
  if (n < 1024) return `${n} B`
  if (n < 1048576) return `${(n / 1024).toFixed(1)} KB`
  return `${(n / 1048576).toFixed(1)} MB`
}

/** Début d'un texte d'au plus `max` caractères, coupé à une fin de ligne si possible. */
function head(text, max) {
  if (text.length <= max) return { shown: text, lines: text.split('\n').length, complete: true }
  let cut = text.lastIndexOf('\n', max)
  if (cut < max * 0.8) cut = max
  const shown = text.slice(0, cut)
  return { shown, lines: shown.split('\n').length, complete: false }
}

/**
 * Bloc des fichiers joints pour le modèle (enregistré dans le contexte du message). `view` :
 * l'outil view est disponible (le reste d'un long fichier peut être lu).
 */
function context(files, { view = false } = {}) {
  if (!files.length) return ''
  let budget = INLINE_TOTAL_CHARS
  const blocks = files.map(({ meta, text, images }) => {
    const attrs = [`name="${escapeAttr(meta.name)}"`, `path="${escapeAttr(meta.path)}"`, `format="${escapeAttr(meta.format === 'code' || meta.format === 'text' ? meta.label : meta.format)}"`, `size="${humanSize(meta.size)}"`]
    for (const k of ['pages', 'sheets', 'slides']) if (meta[k]) attrs.push(`${k}="${meta[k]}"`)
    const notes = []
    if (meta.note) notes.push(meta.note)
    let body = ''
    if (meta.kind === 'binary') body = ''
    else if (meta.kind === 'image') notes.push('The image is attached to this message.')
    else if (!text.trim()) notes.push('No text could be extracted from this file.')
    else {
      const allowed = Math.max(0, Math.min(INLINE_FILE_CHARS, budget))
      const total = text.split('\n').length
      if (allowed < 2000) {
        notes.push(view
          ? `Its text (${total} lines) is not included here: read it with the view tool (path "${meta.path}").`
          : `Its text (${total} lines) could not be included: the message already carries too much attached text.`)
      } else {
        const h = head(text, allowed)
        budget -= h.shown.length
        const fence = meta.kind === 'text' && meta.language ? (h.shown.includes('```') ? '~~~~' : '```') : ''
        body = fence ? `${fence}${meta.language}\n${h.shown}\n${fence}` : h.shown
        if (!h.complete) {
          notes.push(view
            ? `Only lines 1-${h.lines} of ${total} are shown above. Read the rest with the view tool: path "${meta.path}", start_line ${h.lines + 1}.`
            : `Only lines 1-${h.lines} of ${total} are shown above: the rest of the file is too long for this conversation.`)
        }
      }
    }
    if (images?.length && meta.kind !== 'image') notes.push(`${images.length} page image${images.length > 1 ? 's are' : ' is'} attached to this message.`)
    const parts = [body, ...notes.map((n) => `[${n}]`)].filter(Boolean)
    return `<attached_file ${attrs.join(' ')}>\n${parts.join('\n')}\n</attached_file>`
  })
  return `<attachments>\nThe user attached these files to the message above. Their content, converted to text, follows.\n${blocks.join('\n')}\n</attachments>`
}

module.exports = { stage, claim, exists, remove, purge, context, cleanName, extractedPath, EXTRACTED_DIR, MAX_UPLOAD_BYTES, MAX_FILES_PER_MESSAGE, INLINE_FILE_CHARS, INLINE_TOTAL_CHARS }
