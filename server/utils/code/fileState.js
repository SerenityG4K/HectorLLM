'use strict'

// État des fichiers d'une session Hector Code : « le modèle propose, le code garantit ».
// - Lecture obligatoire avant toute écriture d'un fichier existant, et refus si le
//   fichier a changé depuis (utilisateur, linter, autre outil) : le modèle doit relire
//   plutôt qu'écraser une version qu'il n'a jamais vue.
// - Points de restauration (rewind) : l'état d'un fichier AVANT sa première
//   modification dans un tour est confié au store (table code_snapshots).

const fs = require('node:fs')
const path = require('node:path')
const crypto = require('node:crypto')
const { isWin } = require('./paths')

// Au-delà, pas de point de restauration (la base n'est pas un dépôt de gros binaires).
const SNAPSHOT_MAX_BYTES = 5 * 1024 * 1024
// Au-delà, pas d'empreinte (lecture synchrone de tout le fichier) : seuls mtime et taille
// valident alors l'écriture, et tout changement de l'un d'eux la refuse.
const HASH_MAX_BYTES = 64 * 1024 * 1024

// Textes exacts de Claude Code : les modèles entraînés sur ses traces savent y réagir.
const NOT_READ_ERROR = 'File has not been read yet. Read it first before writing to it.'
const MODIFIED_ERROR = 'File has been modified since read, either by the user or by a linter. Read it again before attempting to write it.'

/** Clé comparable d'un chemin (insensible à la casse sous Windows). */
function keyOf(abs) {
  const n = path.normalize(abs)
  return isWin ? n.toLowerCase() : n
}

function sha1(buffer) {
  return crypto.createHash('sha1').update(buffer).digest('hex')
}

/** Empreinte d'un fichier lu par blocs (mémoire bornée, même pour un très gros journal). */
function sha1File(abs) {
  const hash = crypto.createHash('sha1')
  const fd = fs.openSync(abs, 'r')
  try {
    const chunk = Buffer.allocUnsafe(1 << 20)
    let n
    while ((n = fs.readSync(fd, chunk, 0, chunk.length, null)) > 0) hash.update(chunk.subarray(0, n))
  } finally {
    fs.closeSync(fd)
  }
  return hash.digest('hex')
}

class FileState {
  /**
   * @param {{ sessionId: string, store?: { addSnapshot(row): boolean } | null }} opts
   *   store = DAO des snapshots (codeSession.addSnapshot) ; absent = pas de points de restauration.
   */
  constructor({ sessionId, store = null } = {}) {
    this.sessionId = sessionId
    this.store = store
    this.reads = new Map() // clé → { path, mtimeMs, size, sha1, partial, at }
    this.snapshotted = new Set() // `${messageId}\0${clé}`
    this.paths = new Map() // clé → chemin retenu pour les snapshots
    // Fichiers et dossiers créés par la session (outil Write, chemins nommés par une commande,
    // absents avant elle et présents après) : leur suppression, dans un tour d'orchestrateur,
    // n'est pas destructrice (n° 66). Gardés malgré clear() : ils parlent du disque.
    this.created = new Set()
  }

  /** Retient un fichier (ou dossier) créé par la session. */
  recordCreated(abs) {
    if (this.created.size >= 5000) this.created.clear()
    this.created.add(keyOf(abs))
  }

  /** Le fichier (ou dossier) a-t-il été créé par la session ? */
  wasCreated(abs) {
    return this.created.has(keyOf(abs))
  }

  // Un même fichier doit garder la même orthographe d'un tour à l'autre (le rewind restaure
  // le premier snapshot PAR chemin) : casse réelle du disque si elle ne diffère que par la
  // casse (jamais de résolution de lien), sinon le premier chemin vu.
  _snapshotPath(abs, key) {
    let p = this.paths.get(key)
    if (!p) {
      p = abs
      try {
        const real = fs.realpathSync.native(abs)
        if (keyOf(real) === key) p = real
      } catch { /* fichier encore absent */ }
      this.paths.set(key, p)
    }
    return p
  }

  /**
   * Empreinte de la version connue du modèle. `stat` doit être pris AVANT la lecture de
   * `buffer` : une écriture intercalée laisse alors un mtime plus ancien que le contenu,
   * et assertWritable retombe sur le sha1 (jamais l'inverse, qui masquerait la modification).
   * Si la taille ne correspond pas au contenu, le mtime est inutilisable : NaN force le sha1.
   * Sans `buffer`, un fichier de plus de HASH_MAX_BYTES n'a pas d'empreinte (sha1 null).
   */
  _fingerprint(abs, buffer, stat) {
    const st = stat || fs.statSync(abs)
    const fp = { mtimeMs: st.mtimeMs, size: st.size, sha1: buffer ? sha1(buffer) : st.size <= HASH_MAX_BYTES ? sha1File(abs) : null }
    if (buffer && st.size !== buffer.length) {
      fp.mtimeMs = NaN
      fp.size = buffer.length
    }
    return fp
  }

  /**
   * Mémorise la version lue (mtime, taille, sha1). `buffer` = contenu déjà en mémoire
   * (évite une seconde lecture), `stat` = son stat pris avant la lecture ;
   * `partial` = seule une fenêtre du fichier a été montrée.
   */
  recordRead(abs, { partial = false, buffer, stat } = {}) {
    const fp = this._fingerprint(abs, buffer, stat)
    const prev = this.reads.get(keyOf(abs))
    // Une lecture complète de la même version reste complète malgré une fenêtre relue ensuite.
    const complete = prev && !prev.partial && prev.sha1 !== null && prev.sha1 === fp.sha1
    this.reads.set(keyOf(abs), { path: abs, ...fp, partial: Boolean(partial) && !complete, at: Date.now() })
  }

  /** Après une écriture de Hector (`buffer` = octets écrits) : le fichier est « lu et à jour ». */
  recordWrite(abs, buffer) {
    this.reads.set(keyOf(abs), { path: abs, ...this._fingerprint(abs, buffer), partial: false, at: Date.now() })
  }

  hasRead(abs) {
    return this.reads.has(keyOf(abs))
  }

  /** Dernière lecture enregistrée (ou null). */
  getRead(abs) {
    return this.reads.get(keyOf(abs)) || null
  }

  /**
   * Lève les erreurs exactes de Claude Code si le fichier n'a pas été lu dans la session
   * ou s'il a changé depuis. mtime/taille identiques → OK sans relire ; sinon le sha1
   * tranche (un simple `touch` ou une sauvegarde à l'identique ne bloque pas le modèle).
   */
  assertWritable(abs) {
    const rec = this.reads.get(keyOf(abs))
    if (!rec) throw new Error(NOT_READ_ERROR)
    let st
    try {
      st = fs.statSync(abs)
    } catch {
      throw new Error(MODIFIED_ERROR)
    }
    if (st.mtimeMs === rec.mtimeMs && st.size === rec.size) return
    if (rec.sha1 && st.size === rec.size && sha1File(abs) === rec.sha1) {
      rec.mtimeMs = st.mtimeMs
      rec.size = st.size
      return
    }
    throw new Error(MODIFIED_ERROR)
  }

  /**
   * Point de restauration : la PREMIÈRE fois par (messageId, fichier), confie au store
   * l'état actuel (contenu ou « n'existait pas »). À appeler juste AVANT d'écrire.
   * @returns {{ saved: boolean, note?: string } | Promise<...>}  note = message UI (français)
   */
  snapshot(abs, messageId) {
    if (!messageId || !this.store || typeof this.store.addSnapshot !== 'function') return { saved: false }
    const fileKey = keyOf(abs)
    const key = `${messageId}\0${fileKey}`
    if (this.snapshotted.has(key)) return { saved: false }
    let existed = false
    let content = null
    try {
      const st = fs.statSync(abs)
      if (st.isFile()) {
        existed = true
        if (st.size > SNAPSHOT_MAX_BYTES) {
          this.snapshotted.add(key)
          return { saved: false, note: 'Fichier de plus de 5 Mo : aucun point de restauration enregistré, le retour en arrière ne pourra pas le restaurer.' }
        }
        content = fs.readFileSync(abs)
      }
    } catch (err) {
      if (err.code !== 'ENOENT' && err.code !== 'ENOTDIR') throw err
    }
    const row = { sessionId: this.sessionId, messageId, path: this._snapshotPath(abs, fileKey), existed, content }
    const result = this.store.addSnapshot(row)
    // La clé n'est retenue qu'une fois le store servi : un échec sera retenté au prochain appel.
    if (result && typeof result.then === 'function') {
      return result.then(() => {
        this.snapshotted.add(key)
        return { saved: true }
      })
    }
    this.snapshotted.add(key)
    return { saved: true }
  }

  forget(abs) {
    this.reads.delete(keyOf(abs))
  }

  /**
   * Oublie toutes les lectures (compaction, retour en arrière) : le modèle devra relire.
   * Les points de restauration déjà pris restent comptés : un second snapshot du même
   * (tour, fichier) capturerait l'état APRÈS les premières modifications du tour.
   */
  clear() {
    this.reads.clear()
  }
}

// Registre en mémoire : une instance par session, partagée entre les tours.
const registry = new Map()

function getFileState(sessionId, store) {
  let state = registry.get(sessionId)
  if (!state) {
    state = new FileState({ sessionId, store })
    registry.set(sessionId, state)
  } else if (store && state.store !== store) {
    state.store = store
  }
  return state
}

function dropFileState(sessionId) {
  registry.delete(sessionId)
}

module.exports = {
  FileState,
  getFileState,
  dropFileState,
  keyOf,
  sha1,
  sha1File,
  SNAPSHOT_MAX_BYTES,
  HASH_MAX_BYTES,
  NOT_READ_ERROR,
  MODIFIED_ERROR,
}
