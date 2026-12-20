'use strict'

// Secrets OAuth des connecteurs (jetons d'accès et de rafraîchissement, enregistrement du
// client, vérificateur PKCE, découverte du serveur d'autorisation). Rangés à part des
// réglages (clé `connector_auth` de la table settings) : ni GET /api/settings ni aucune
// autre route ne les renvoie. Une entrée est liée à l'adresse du connecteur : si l'adresse
// change, l'entrée est ignorée (puis remplacée à la connexion suivante).
//
// Forme : { [idDuConnecteur]: { url, redirectUrl?, client?, tokens?, verifier?, discovery? } }

const { getDb } = require('../utils/database')

const KEY = 'connector_auth'

function readAll() {
  const row = getDb().prepare('SELECT value FROM settings WHERE key = ?').get(KEY)
  if (!row) return {}
  try {
    const data = JSON.parse(row.value)
    return data && typeof data === 'object' && !Array.isArray(data) ? data : {}
  } catch {
    return {}
  }
}

function writeAll(data) {
  getDb()
    .prepare('INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value')
    .run(KEY, JSON.stringify(data))
}

/** Entrée d'un connecteur pour cette adresse (vide si absente ou liée à une autre adresse). */
function get(id, url) {
  const entry = readAll()[id]
  if (!entry || typeof entry !== 'object' || entry.url !== url) return {}
  return entry
}

/** Fusionne `patch` dans l'entrée (une valeur `undefined` efface le champ). */
function update(id, url, patch) {
  const all = readAll()
  const current = all[id] && all[id].url === url ? all[id] : {}
  const next = { ...current, ...patch, url }
  for (const [k, v] of Object.entries(next)) if (v === undefined) delete next[k]
  all[id] = next
  writeAll(all)
  return next
}

function remove(id) {
  const all = readAll()
  if (!(id in all)) return
  delete all[id]
  writeAll(all)
}

/** Renomme l'entrée d'un connecteur (changement d'identifiant). */
function rename(from, to) {
  const all = readAll()
  if (!(from in all)) return
  all[to] = all[from]
  delete all[from]
  writeAll(all)
}

module.exports = { get, update, remove, rename, _readAll: readAll }
