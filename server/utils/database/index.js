'use strict'

// Connexion SQLite (better-sqlite3) + schéma.
//
// better-sqlite3 est synchrone : pas de callbacks/promesses, code des modèles
// très simple. C'est un module natif — voir project.md > Build pour la
// reconstruction de l'ABI (electron-rebuild lors du packaging).
//
// Emplacement de la base :
//   - HECTOR_DATA_DIR (variable d'env injectée par Electron en prod = userData)
//   - sinon ~/.hectorllm  (dev / serveur lancé seul)

const path = require('path')
const fs = require('fs')
const os = require('os')
const Database = require('better-sqlite3')

let db = null

function dataDir() {
  return process.env.HECTOR_DATA_DIR || path.join(os.homedir(), '.hectorllm')
}

/** Ajoute une colonne si elle n'existe pas déjà (migration douce idempotente). */
function ensureColumn(database, table, column, ddl) {
  const exists = database
    .prepare(`PRAGMA table_info(${table})`)
    .all()
    .some((c) => c.name === column)
  if (!exists) database.exec(`ALTER TABLE ${table} ADD COLUMN ${ddl}`)
}

function tableExists(database, name) {
  return !!database
    .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?")
    .get(name)
}

function columnExists(database, table, column) {
  return database
    .prepare(`PRAGMA table_info(${table})`)
    .all()
    .some((c) => c.name === column)
}

/**
 * Crée/maintient le schéma. Idempotent (rejouable à chaque démarrage).
 *
 * Modèle de données :
 *   - `projects`      : dossiers de discussions avec un `context` partagé
 *                       (injecté comme message système dans leurs discussions).
 *   - `conversations` : discussions ; `project_id` NULL = discussion libre.
 *   - `code_*`        : sessions, messages et instantanés de Hector Code.
 *
 * Inclut le renommage hérité de l'ancien concept « workspaces ».
 */
function migrate(database) {
  // 1) Renommage hérité : workspaces -> projects, workspace_id -> project_id.
  if (tableExists(database, 'workspaces') && !tableExists(database, 'projects')) {
    database.exec('ALTER TABLE workspaces RENAME TO projects')
  }
  if (
    tableExists(database, 'conversations') &&
    columnExists(database, 'conversations', 'workspace_id') &&
    !columnExists(database, 'conversations', 'project_id')
  ) {
    database.exec('ALTER TABLE conversations RENAME COLUMN workspace_id TO project_id')
  }

  // 2) Schéma de référence (installations neuves).
  database.exec(`
    CREATE TABLE IF NOT EXISTS projects (
      id         TEXT PRIMARY KEY,
      name       TEXT NOT NULL DEFAULT 'Projet',
      context    TEXT NOT NULL DEFAULT '',
      created_at INTEGER NOT NULL,
      updated_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS conversations (
      id          TEXT PRIMARY KEY,
      project_id  TEXT,
      title       TEXT NOT NULL DEFAULT 'Nouvelle conversation',
      provider_id TEXT,
      model       TEXT,
      token_count INTEGER NOT NULL DEFAULT 0,
      pinned      INTEGER NOT NULL DEFAULT 0,
      created_at  INTEGER NOT NULL,
      updated_at  INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS messages (
      id              TEXT PRIMARY KEY,
      conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
      role            TEXT NOT NULL,
      content         TEXT NOT NULL DEFAULT '',
      error           TEXT,
      created_at      INTEGER NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_messages_conv
      ON messages(conversation_id, created_at);

    CREATE TABLE IF NOT EXISTS settings (
      key   TEXT PRIMARY KEY,
      value TEXT NOT NULL
    );
  `)

  // La mémoire est désormais un document `MEMORY.md` (voir models/memoryDoc.js),
  // plus une table. On nettoie l'ancienne table si elle traîne d'une version
  // antérieure (elle ne contenait que des données de mémoire auto-extraites).
  database.exec('DROP TABLE IF EXISTS memories')

  // 3) Colonnes (migrations douces ; doit précéder tout index les référençant).
  ensureColumn(database, 'projects', 'context', "context TEXT NOT NULL DEFAULT ''")
  ensureColumn(database, 'conversations', 'token_count', 'token_count INTEGER NOT NULL DEFAULT 0')
  ensureColumn(database, 'conversations', 'closed_at', 'closed_at INTEGER')
  ensureColumn(database, 'conversations', 'project_id', 'project_id TEXT')
  ensureColumn(database, 'conversations', 'pinned', 'pinned INTEGER NOT NULL DEFAULT 0')
  // Instant de dernière ingestion mémoire automatique (passe auto en fin de conv).
  ensureColumn(database, 'conversations', 'memory_synced_at', 'memory_synced_at INTEGER NOT NULL DEFAULT 0')
  // Pièces jointes d'un message : JSON [{name, type, dataUrl}] (images en data URL
  // base64, redimensionnées côté client) ou NULL.
  ensureColumn(database, 'messages', 'attachments', 'attachments TEXT')
  ensureColumn(database, 'messages', 'tool_events', 'tool_events TEXT')
  ensureColumn(database, 'messages', 'tool_history', 'tool_history TEXT')
  // Mentions « @ » d'un message (affichées en pastilles) et contexte qu'elles apportent au
  // modèle (contenu de fichiers, extrait de session…), invisible dans la bulle.
  ensureColumn(database, 'messages', 'mentions', 'mentions TEXT')
  ensureColumn(database, 'messages', 'context', 'context TEXT')
  // Contrôle du raisonnement (utils/reasoning.js) : niveau et conservation, par conversation.
  ensureColumn(database, 'conversations', 'reasoning', "reasoning TEXT NOT NULL DEFAULT 'default'")
  ensureColumn(database, 'conversations', 'preserve_thinking', "preserve_thinking TEXT NOT NULL DEFAULT 'turn'")

  // Dernier message compté dans `token_count` ; NULL quand ce compte ne correspond plus à la
  // discussion (message compté modifié ou supprimé, résumé fait depuis).
  ensureColumn(database, 'conversations', 'token_count_through', 'token_count_through TEXT')
  // Résumés du début d'une longue discussion (utils/chatSummary.js), du plus court au plus
  // avancé : le modèle reçoit le dernier à la place des messages jusqu'à `through_message_id`
  // compris. Modifier un message résumé retire les résumés qui le couvrent, pas ceux d'avant.
  database.exec(`
    CREATE TABLE IF NOT EXISTS conversation_summaries (
      through_message_id TEXT PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
      conversation_id    TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
      text               TEXT NOT NULL,
      messages           INTEGER NOT NULL,
      created_at         INTEGER NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_conversation_summaries ON conversation_summaries(conversation_id);
  `)

  // 4) Index sur project_id (remplace l'ancien index workspace).
  database.exec('DROP INDEX IF EXISTS idx_conversations_ws')
  database.exec(
    'CREATE INDEX IF NOT EXISTS idx_conversations_project ON conversations(project_id, pinned, updated_at)'
  )

  // 5) Hector Code (agent de programmation) : sessions liées à un dossier, messages
  //    ordonnés par `seq` (par session) et instantanés de fichiers pour le rewind.
  //    Colonnes JSON : dirs, todos, allow_rules, blocks, history, attachments.
  //    Voir models/codeSession.js.
  database.exec(`
    CREATE TABLE IF NOT EXISTS code_sessions (
      id            TEXT PRIMARY KEY,
      title         TEXT NOT NULL DEFAULT 'Nouvelle session',
      root          TEXT NOT NULL,
      cwd           TEXT NOT NULL,
      dirs          TEXT NOT NULL DEFAULT '[]',
      provider_id   TEXT,
      model         TEXT,
      mode          TEXT NOT NULL DEFAULT 'default',
      todos         TEXT NOT NULL DEFAULT '[]',
      allow_rules   TEXT NOT NULL DEFAULT '[]',
      system_prompt TEXT,
      token_count   INTEGER NOT NULL DEFAULT 0,
      pinned        INTEGER NOT NULL DEFAULT 0,
      created_at    INTEGER NOT NULL,
      updated_at    INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS code_messages (
      id          TEXT PRIMARY KEY,
      session_id  TEXT NOT NULL REFERENCES code_sessions(id) ON DELETE CASCADE,
      seq         INTEGER NOT NULL,
      role        TEXT NOT NULL,
      kind        TEXT NOT NULL DEFAULT 'prompt',
      content     TEXT NOT NULL DEFAULT '',
      display     TEXT,
      blocks      TEXT,
      history     TEXT,
      attachments TEXT,
      error       TEXT,
      created_at  INTEGER NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_code_messages_session ON code_messages(session_id, seq);

    CREATE TABLE IF NOT EXISTS code_snapshots (
      id         INTEGER PRIMARY KEY AUTOINCREMENT,
      session_id TEXT NOT NULL REFERENCES code_sessions(id) ON DELETE CASCADE,
      message_id TEXT NOT NULL,
      path       TEXT NOT NULL,
      existed    INTEGER NOT NULL,
      content    BLOB,
      created_at INTEGER NOT NULL,
      UNIQUE(message_id, path)
    );

    CREATE INDEX IF NOT EXISTS idx_code_snapshots_session ON code_snapshots(session_id, id);
  `)
  // Moteur d'une session Hector Code : 'hector' (modèle choisi, nos outils) ou
  // 'claude-code' (binaire Claude Code officiel, abonnement de l'utilisateur) ; pour ce
  // dernier, identifiant de la session Claude Code reprise d'un tour à l'autre.
  ensureColumn(database, 'code_sessions', 'engine', "engine TEXT NOT NULL DEFAULT 'hector'")
  ensureColumn(database, 'code_sessions', 'external_session_id', 'external_session_id TEXT')
  // Retour arrière d'une session Claude Code : message (uuid Claude Code) où reprendre
  // au prochain tour, et dernier message Claude Code de chaque tour.
  ensureColumn(database, 'code_sessions', 'external_resume_at', 'external_resume_at TEXT')
  ensureColumn(database, 'code_messages', 'external_id', 'external_id TEXT')
  // État du moteur propre à une session (objet JSON) : outils différés chargés, tâches
  // planifiées, worktree courant, compteurs… (voir models/codeSession.js, updateSessionState).
  ensureColumn(database, 'code_sessions', 'state', "state TEXT NOT NULL DEFAULT '{}'")
  // Auteur d'un message envoyé par un orchestrateur (MCP) : nom affiché dans sa bulle.
  ensureColumn(database, 'code_messages', 'author', 'author TEXT')
  // Contrôle du raisonnement (utils/reasoning.js) : niveau et conservation, par session.
  ensureColumn(database, 'code_sessions', 'reasoning', "reasoning TEXT NOT NULL DEFAULT 'default'")
  ensureColumn(database, 'code_sessions', 'preserve_thinking', "preserve_thinking TEXT NOT NULL DEFAULT 'turn'")
  // Questions à côté d'une session (« /btw », utils/code/btw.js) : hors de sa conversation,
  // les 20 dernières gardées.
  database.exec(`
    CREATE TABLE IF NOT EXISTS code_btw (
      id         TEXT PRIMARY KEY,
      session_id TEXT NOT NULL REFERENCES code_sessions(id) ON DELETE CASCADE,
      question   TEXT NOT NULL,
      answer     TEXT NOT NULL,
      created_at INTEGER NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_code_btw_session ON code_btw(session_id, created_at);
  `)
  // Tâches planifiées du chat (utils/schedules.js) : une consigne exécutée à heure fixe
  // ou selon une expression cron, dans une nouvelle conversation ou toujours la même.
  database.exec(`
    CREATE TABLE IF NOT EXISTS chat_schedules (
      id                   TEXT PRIMARY KEY,
      title                TEXT NOT NULL,
      prompt               TEXT NOT NULL,
      cron                 TEXT,
      run_at               INTEGER,
      enabled              INTEGER NOT NULL DEFAULT 1,
      target               TEXT NOT NULL DEFAULT 'new',
      conversation_id      TEXT,
      project_id           TEXT,
      provider_id          TEXT,
      model                TEXT,
      next_run             INTEGER,
      last_run             INTEGER,
      last_status          TEXT,
      last_error           TEXT,
      last_conversation_id TEXT,
      run_count            INTEGER NOT NULL DEFAULT 0,
      created_at           INTEGER NOT NULL,
      updated_at           INTEGER NOT NULL
    );
  `)
}

function getDb() {
  if (db) return db
  const dir = dataDir()
  fs.mkdirSync(dir, { recursive: true })
  db = new Database(path.join(dir, 'hector.sqlite3'))
  db.pragma('journal_mode = WAL')
  db.pragma('foreign_keys = ON')
  // Pages gardées par SQLite : 4 Mo au lieu des 16 de better-sqlite3 (Windows garde déjà le fichier).
  db.pragma('cache_size = -4000')
  migrate(db)
  return db
}

// Taille du fichier projetée en mémoire pendant une lecture de toute la base.
const MAPPED_BYTES = 1024 * 1024 * 1024
let mappedReads = 0

/**
 * Exécute une lecture de toute la base (recherche) avec le fichier projeté en mémoire, un quart
 * plus rapide sous Windows ; la projection est rendue aussitôt après.
 */
async function withMappedFile(work) {
  const database = getDb()
  if (++mappedReads === 1) database.pragma(`mmap_size = ${MAPPED_BYTES}`)
  try {
    return await work()
  } finally {
    if (--mappedReads === 0 && database.open) database.pragma('mmap_size = 0')
  }
}

/** Injecte une base (ex. ':memory:') pour les tests. */
function _setDbForTest(database) {
  db = database
  if (db) migrate(db)
  return db
}

module.exports = { getDb, withMappedFile, migrate, _setDbForTest, dataDir }
