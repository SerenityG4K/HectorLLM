'use strict'
const fs = require('node:fs')
const path = require('node:path')
const crypto = require('node:crypto')
const { dataDir } = require('../database')

function workspaceDir(id) {
  if (typeof id !== 'string' || !id) throw new Error('Conversation requise pour accéder aux fichiers.')
  return path.join(dataDir(), 'chat-files', crypto.createHash('sha256').update(id).digest('hex').slice(0, 32))
}

function workspace(id) {
  const root = workspaceDir(id)
  fs.mkdirSync(root, { recursive: true })
  return root
}

/** Efface l'espace de fichiers d'une discussion supprimée (fichiers joints, fichiers créés). */
function removeWorkspace(id) {
  const root = workspaceDir(id)
  if (fs.existsSync(root) && !fs.lstatSync(root).isSymbolicLink()) fs.rmSync(root, { recursive: true, force: true })
}

function safePath(root, relative, { mkdir = false } = {}) {
  if (typeof relative !== 'string' || relative.includes('\0') || relative.includes(':') || relative.includes('\\') || path.isAbsolute(relative)) throw new Error('Utilisez un chemin relatif avec des slashs.')
  const parts = relative.split('/').filter((p) => p && p !== '.')
  if (parts.some((p) => p === '..' || /[. ]$/.test(p) || /^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(p))) throw new Error('Chemin interdit.')
  const base = path.resolve(root)
  let current = base
  if (fs.lstatSync(base).isSymbolicLink()) throw new Error('Racine symbolique interdite.')
  for (const [i, part] of parts.entries()) {
    if (part === '.') continue
    current = path.join(current, part)
    if (fs.existsSync(current)) {
      const stat = fs.lstatSync(current)
      if (stat.isSymbolicLink() || (stat.isFile() && stat.nlink > 1)) throw new Error('Liens symboliques et liens physiques interdits.')
      if (i < parts.length - 1 && !stat.isDirectory()) throw new Error('Le parent n’est pas un dossier.')
    } else if (mkdir && i < parts.length - 1) fs.mkdirSync(current)
  }
  if (current !== base && !current.startsWith(base + path.sep)) throw new Error('Chemin hors de l’espace autorisé.')
  return current
}

function readText(file, maxBytes = 2 * 1024 * 1024) {
  const stat = fs.statSync(file)
  if (!stat.isFile() || stat.size > maxBytes) throw new Error('Fichier absent, non textuel ou trop volumineux (2 Mo maximum).')
  const bytes = fs.readFileSync(file)
  if (bytes.includes(0)) throw new Error('Ce fichier est binaire.')
  return bytes.toString('utf8')
}

function replaceUnique(content, oldText, newText) {
  if (!oldText || content.indexOf(oldText) < 0 || content.indexOf(oldText, content.indexOf(oldText) + 1) >= 0) throw new Error('La chaîne à remplacer doit apparaître exactement une fois.')
  return content.replace(oldText, () => newText)
}

function artifact(id, relative) {
  const root = workspace(id)
  const file = safePath(root, relative)
  const stat = fs.statSync(file)
  if (!stat.isFile()) throw new Error('Un fichier est requis.')
  return { path: relative, name: path.basename(file), size: stat.size, url: `/api/artifacts/${encodeURIComponent(id)}?path=${encodeURIComponent(relative)}` }
}

function saveArtifact(id, relative, content) {
  const root = workspace(id)
  fs.writeFileSync(safePath(root, relative, { mkdir: true }), content, { flag: 'wx' })
  return artifact(id, relative)
}

function copyWorkspace(sourceId, targetId) {
  const source = workspace(sourceId), target = workspace(targetId)
  // Validate every entry before copying; never follow links in either workspace.
  const files = []
  const walk = (prefix = '') => {
    for (const e of fs.readdirSync(safePath(source, prefix), { withFileTypes: true })) {
      const p = prefix ? prefix + '/' + e.name : e.name
      const f = safePath(source, p)
      if (e.isDirectory()) walk(p)
      else if (e.isFile()) files.push({ path: p, source: f })
    }
  }
  walk()
  for (const file of files) fs.copyFileSync(file.source, safePath(target, file.path, { mkdir: true }), fs.constants.COPYFILE_EXCL)
}

module.exports = { workspace, removeWorkspace, safePath, readText, replaceUnique, artifact, saveArtifact, copyWorkspace }
