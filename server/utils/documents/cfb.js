'use strict'

// Lecture d'un fichier composé OLE (Compound File Binary, [MS-CFB]) : l'enveloppe des anciens
// formats Office (Word 97-2003 .doc, Excel .xls, PowerPoint .ppt) et des messages Outlook .msg.
// Secteurs de 512 ou 4096 octets, table d'allocation (FAT), mini-flux pour les petits flux.

const SIGNATURE = Buffer.from([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1])
const END = 0xfffffffe
const FREE = 0xffffffff
const MAX_CHAIN = 1 << 22

function isCfb(buf) {
  return buf.length >= 512 && buf.subarray(0, 8).equals(SIGNATURE)
}

/**
 * Ouvre le fichier : `{ streams: Map<chemin, () => Buffer>, entries }`. Les chemins sont
 * relatifs à la racine, avec « / » (« WordDocument », « __attach_version1.0_#00000000/… »).
 */
function readCfb(buf) {
  if (!isCfb(buf)) throw new Error('Fichier OLE invalide.')
  const shift = buf.readUInt16LE(0x1e)
  const sectorSize = 1 << shift
  const miniSize = 1 << buf.readUInt16LE(0x20)
  if (sectorSize !== 512 && sectorSize !== 4096) throw new Error('Fichier OLE invalide (taille de secteur).')
  const sector = (n) => {
    const at = (n + 1) * sectorSize
    if (at + sectorSize > buf.length + sectorSize) throw new Error('Fichier OLE tronqué.')
    return buf.subarray(at, Math.min(buf.length, at + sectorSize))
  }
  const perSector = sectorSize / 4

  // Secteurs de la FAT : 109 dans l'en-tête, la suite dans la chaîne DIFAT.
  const fatSectors = []
  for (let i = 0; i < 109; i++) {
    const s = buf.readUInt32LE(0x4c + i * 4)
    if (s !== FREE && s !== END) fatSectors.push(s)
  }
  let difat = buf.readUInt32LE(0x44)
  for (let guard = 0; difat !== END && difat !== FREE && guard < MAX_CHAIN; guard++) {
    const d = sector(difat)
    for (let i = 0; i < perSector - 1; i++) {
      const s = d.readUInt32LE(i * 4)
      if (s !== FREE && s !== END) fatSectors.push(s)
    }
    difat = d.readUInt32LE((perSector - 1) * 4)
  }
  const fat = new Uint32Array(fatSectors.length * perSector)
  fatSectors.forEach((s, k) => {
    const d = sector(s)
    for (let i = 0; i < perSector && i * 4 + 4 <= d.length; i++) fat[k * perSector + i] = d.readUInt32LE(i * 4)
  })

  const chain = (start, table) => {
    const out = []
    const seen = new Set()
    for (let s = start; s !== END && s !== FREE && s < table.length; s = table[s]) {
      if (seen.has(s) || out.length > MAX_CHAIN) throw new Error('Fichier OLE corrompu (chaîne de secteurs en boucle).')
      seen.add(s)
      out.push(s)
    }
    return out
  }
  const readChain = (start, size) => {
    const parts = chain(start, fat).map(sector)
    const all = Buffer.concat(parts)
    return size == null ? all : all.subarray(0, size)
  }

  // Répertoire : entrées de 128 octets.
  const dir = readChain(buf.readUInt32LE(0x30))
  const entries = []
  for (let at = 0; at + 128 <= dir.length; at += 128) {
    const nameLen = dir.readUInt16LE(at + 0x40)
    const type = dir[at + 0x42]
    const name = dir.subarray(at, at + Math.max(0, Math.min(64, nameLen) - 2)).toString('utf16le')
    const size = sectorSize === 512 ? dir.readUInt32LE(at + 0x78) : Number(dir.readBigUInt64LE(at + 0x78))
    entries.push({ name, type, left: dir.readUInt32LE(at + 0x44), right: dir.readUInt32LE(at + 0x48), child: dir.readUInt32LE(at + 0x4c), start: dir.readUInt32LE(at + 0x74), size })
  }
  const root = entries[0]
  if (!root || root.type !== 5) throw new Error('Fichier OLE invalide (racine absente).')

  // Mini-flux (flux de moins de 4096 octets) : rangés dans le flux de la racine.
  const cutoff = buf.readUInt32LE(0x38) || 4096
  let miniStream = null
  let miniFat = null
  const mini = () => {
    if (!miniStream) {
      miniStream = readChain(root.start, root.size)
      const raw = readChain(buf.readUInt32LE(0x3c))
      miniFat = new Uint32Array(Math.floor(raw.length / 4))
      for (let i = 0; i < miniFat.length; i++) miniFat[i] = raw.readUInt32LE(i * 4)
    }
    return { miniStream, miniFat }
  }

  const streams = new Map()
  const visit = (idx, prefix, depth) => {
    if (idx === FREE || idx >= entries.length || depth > 64) return
    const e = entries[idx]
    visit(e.left, prefix, depth + 1)
    visit(e.right, prefix, depth + 1)
    const full = prefix ? `${prefix}/${e.name}` : e.name
    if (e.type === 2) {
      streams.set(full, () => {
        if (e.size < cutoff) {
          const m = mini()
          return Buffer.concat(chain(e.start, m.miniFat).map((s) => m.miniStream.subarray(s * miniSize, (s + 1) * miniSize))).subarray(0, e.size)
        }
        return readChain(e.start, e.size)
      })
    } else if (e.type === 1) visit(e.child, full, depth + 1)
  }
  visit(root.child, '', 0)
  return { streams }
}

/** Contenu d'un flux (nom insensible à la casse), ou null. */
function stream(cfb, name) {
  const lower = name.toLowerCase()
  for (const [k, read] of cfb.streams) if (k.toLowerCase() === lower) return read()
  return null
}

module.exports = { isCfb, readCfb, stream }
