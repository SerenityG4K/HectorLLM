'use strict'

// Lecture d'une archive ZIP en mémoire, sans dépendance (zlib de Node) : c'est l'enveloppe des
// documents Office récents (docx, xlsx, pptx), d'OpenDocument (odt, ods, odp) et d'EPUB.
// Entrées « stockées » et « deflate » ; ZIP64 pris en charge pour les tailles et positions.
// Garde-fous contre les bombes de décompression : taille par entrée et taille totale bornées.

const zlib = require('node:zlib')

const MAX_ENTRY_BYTES = 256 * 1024 * 1024
const MAX_TOTAL_BYTES = 768 * 1024 * 1024
const EOCD = 0x06054b50
const EOCD64_LOCATOR = 0x07064b50
const EOCD64 = 0x06064b50
const CENTRAL = 0x02014b50
const LOCAL = 0x04034b50

/** Vrai si les octets commencent comme une archive ZIP (« PK\3\4 »). */
function isZip(buf) {
  return buf.length >= 4 && buf.readUInt32LE(0) === LOCAL
}

function findEocd(buf) {
  // Fin du répertoire central : dans les 64 Kio + 22 octets de la fin (commentaire compris).
  const stop = Math.max(0, buf.length - 0xffff - 22)
  for (let i = buf.length - 22; i >= stop; i--) {
    if (buf.readUInt32LE(i) === EOCD) return i
  }
  throw new Error('Archive ZIP invalide (fin du répertoire central introuvable).')
}

/** Champs ZIP64 d'un en-tête central (valeurs à 0xFFFFFFFF remplacées dans l'ordre). */
function zip64Extra(extra, entry) {
  let i = 0
  while (i + 4 <= extra.length) {
    const id = extra.readUInt16LE(i)
    const size = extra.readUInt16LE(i + 2)
    if (id === 0x0001) {
      let p = i + 4
      const read = () => { const v = Number(extra.readBigUInt64LE(p)); p += 8; return v }
      if (entry.size === 0xffffffff) entry.size = read()
      if (entry.compressedSize === 0xffffffff) entry.compressedSize = read()
      if (entry.offset === 0xffffffff) entry.offset = read()
      return
    }
    i += 4 + size
  }
}

/**
 * Ouvre l'archive : `Map<nom, { name, size, compressedSize, read(): Buffer }>`. Les noms
 * gardent leurs barres obliques ; les dossiers (nom finissant par « / ») sont omis.
 */
function readZip(buf) {
  if (!Buffer.isBuffer(buf)) buf = Buffer.from(buf)
  const eocd = findEocd(buf)
  let count = buf.readUInt16LE(eocd + 10)
  let dirSize = buf.readUInt32LE(eocd + 12)
  let dirOffset = buf.readUInt32LE(eocd + 16)
  if (eocd >= 20 && buf.readUInt32LE(eocd - 20) === EOCD64_LOCATOR) {
    const at = Number(buf.readBigUInt64LE(eocd - 20 + 8))
    if (at + 56 <= buf.length && buf.readUInt32LE(at) === EOCD64) {
      count = Number(buf.readBigUInt64LE(at + 32))
      dirSize = Number(buf.readBigUInt64LE(at + 40))
      dirOffset = Number(buf.readBigUInt64LE(at + 48))
    }
  }
  if (dirOffset + dirSize > buf.length) throw new Error('Archive ZIP tronquée ou invalide.')
  const entries = new Map()
  let total = 0
  let p = dirOffset
  for (let n = 0; n < count; n++) {
    if (p + 46 > buf.length || buf.readUInt32LE(p) !== CENTRAL) throw new Error('Répertoire central ZIP invalide.')
    const flags = buf.readUInt16LE(p + 8)
    const method = buf.readUInt16LE(p + 10)
    const entry = {
      compressedSize: buf.readUInt32LE(p + 20),
      size: buf.readUInt32LE(p + 24),
      offset: buf.readUInt32LE(p + 42),
    }
    const nameLen = buf.readUInt16LE(p + 28)
    const extraLen = buf.readUInt16LE(p + 30)
    const commentLen = buf.readUInt16LE(p + 32)
    const rawName = buf.subarray(p + 46, p + 46 + nameLen)
    // Bit 11 : nom en UTF-8 ; sinon CP437, lu en latin1 (assez pour les noms ASCII des documents).
    const name = (flags & 0x800 ? rawName.toString('utf8') : rawName.toString('latin1')).replace(/\\/g, '/')
    zip64Extra(buf.subarray(p + 46 + nameLen, p + 46 + nameLen + extraLen), entry)
    p += 46 + nameLen + extraLen + commentLen
    if (name.endsWith('/')) continue
    const encrypted = (flags & 0x1) !== 0
    entries.set(name, {
      name,
      size: entry.size,
      compressedSize: entry.compressedSize,
      read() {
        if (encrypted) throw new Error('Ce document est protégé par un mot de passe.')
        if (entry.size > MAX_ENTRY_BYTES) throw new Error(`Élément trop volumineux dans l'archive (${name}).`)
        total += entry.size
        if (total > MAX_TOTAL_BYTES) throw new Error('Archive trop volumineuse une fois décompressée.')
        const at = entry.offset
        if (at + 30 > buf.length || buf.readUInt32LE(at) !== LOCAL) throw new Error(`Entrée ZIP invalide (${name}).`)
        const start = at + 30 + buf.readUInt16LE(at + 26) + buf.readUInt16LE(at + 28)
        const data = buf.subarray(start, start + entry.compressedSize)
        if (method === 0) return Buffer.from(data)
        if (method === 8) return zlib.inflateRawSync(data, { maxOutputLength: Math.max(1, Math.min(MAX_ENTRY_BYTES, entry.size || MAX_ENTRY_BYTES)) })
        throw new Error(`Méthode de compression ZIP non prise en charge (${method}).`)
      },
    })
  }
  return entries
}

/** Texte UTF-8 d'une entrée, ou null si elle manque. */
function readText(entries, name) {
  const e = entries.get(name)
  return e ? e.read().toString('utf8').replace(/^﻿/, '') : null
}

module.exports = { isZip, readZip, readText }
