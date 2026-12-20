'use strict'

// DAO (modèle) projets. Un projet est un dossier de discussions partageant un
// `context` (instructions injectées comme message système dans ses discussions).
// Synchrone (better-sqlite3), opère sur la base unique exposée par utils/database.

const { getDb } = require('../utils/database')

function rowToProject(r) {
  return {
    id: r.id,
    name: r.name,
    context: r.context || '',
    createdAt: r.created_at,
    updatedAt: r.updated_at,
  }
}

function listProjects() {
  return getDb()
    .prepare('SELECT * FROM projects ORDER BY created_at ASC')
    .all()
    .map(rowToProject)
}

function getProject(id) {
  if (!id) return null
  const r = getDb().prepare('SELECT * FROM projects WHERE id = ?').get(id)
  return r ? rowToProject(r) : null
}

function createProject({ id, name = 'Nouveau projet', context = '' }) {
  const now = Date.now()
  const db = getDb()
  db.prepare(
    'INSERT INTO projects (id, name, context, created_at, updated_at) VALUES (?, ?, ?, ?, ?)'
  ).run(id, name, context, now, now)
  return rowToProject(db.prepare('SELECT * FROM projects WHERE id = ?').get(id))
}

/** Met à jour le nom et/ou le contexte partagé. */
function updateProject(id, { name, context }) {
  const db = getDb()
  const cur = db.prepare('SELECT * FROM projects WHERE id = ?').get(id)
  if (!cur) return null
  const nextName = typeof name === 'string' && name.trim() ? name.trim() : cur.name
  const nextContext = typeof context === 'string' ? context : cur.context
  db.prepare('UPDATE projects SET name = ?, context = ?, updated_at = ? WHERE id = ?').run(
    nextName,
    nextContext,
    Date.now(),
    id
  )
  return rowToProject(db.prepare('SELECT * FROM projects WHERE id = ?').get(id))
}

function deleteProject(id) {
  const db = getDb()
  // Cascade applicative : supprime les discussions du projet (et leurs messages
  // via ON DELETE CASCADE), puis le projet (métaphore « dossier »).
  const ids = db.prepare('SELECT id FROM conversations WHERE project_id = ?').all(id).map((r) => r.id)
  db.prepare('DELETE FROM conversations WHERE project_id = ?').run(id)
  db.prepare('DELETE FROM projects WHERE id = ?').run(id)
  const { removeWorkspace } = require('../utils/tools/storage')
  for (const conv of ids) {
    try { removeWorkspace(conv) } catch { /* déjà absent ou inaccessible */ }
  }
}

module.exports = {
  listProjects,
  getProject,
  createProject,
  updateProject,
  deleteProject,
}
