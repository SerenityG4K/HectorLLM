'use strict'

// Décodage d'un fichier texte de jeu de caractères inconnu : BOM (UTF-8, UTF-16), UTF-16 sans
// BOM (repéré aux octets nuls alternés), UTF-8 valide, sinon Windows-1252 (fichiers Windows
// anciens). Un fichier binaire (octets nuls ou caractères de contrôle nombreux) renvoie null.

const SAMPLE = 64 * 1024

function swap16(buf) {
  const out = Buffer.alloc(buf.length - (buf.length % 2))
  for (let i = 0; i + 1 < buf.length; i += 2) { out[i] = buf[i + 1]; out[i + 1] = buf[i] }
  return out
}

/** Part des octets nuls aux positions paires et impaires d'un échantillon. */
function nulPattern(buf) {
  const n = Math.min(buf.length, SAMPLE)
  let even = 0
  let odd = 0
  for (let i = 0; i < n; i++) if (buf[i] === 0) { if (i % 2) odd++; else even++ }
  const half = Math.max(1, n / 2)
  return { even: even / half, odd: odd / half, any: even + odd }
}

/** Trop de caractères de contrôle (hors tabulation, sauts de ligne, saut de page, Échap) ? */
function looksBinary(text) {
  const n = Math.min(text.length, SAMPLE)
  if (!n) return false
  let bad = 0
  for (let i = 0; i < n; i++) {
    const c = text.charCodeAt(i)
    if ((c < 32 && c !== 9 && c !== 10 && c !== 13 && c !== 12 && c !== 27) || c === 0xfffd) bad++
  }
  return bad / n > 0.02
}

/**
 * Texte d'un fichier : `{ text, encoding }`, ou null s'il est binaire. Les fins de ligne
 * Windows sont normalisées en « \n ».
 */
function decodeText(buf) {
  if (!buf.length) return { text: '', encoding: 'utf-8' }
  let text
  let encoding
  if (buf[0] === 0xef && buf[1] === 0xbb && buf[2] === 0xbf) {
    text = buf.subarray(3).toString('utf8'); encoding = 'utf-8'
  } else if (buf[0] === 0xff && buf[1] === 0xfe) {
    text = buf.subarray(2).toString('utf16le'); encoding = 'utf-16le'
  } else if (buf[0] === 0xfe && buf[1] === 0xff) {
    text = swap16(buf.subarray(2)).toString('utf16le'); encoding = 'utf-16be'
  } else {
    const nul = nulPattern(buf)
    if (nul.any) {
      if (nul.odd > 0.3 && nul.even < 0.05) { text = buf.toString('utf16le'); encoding = 'utf-16le' }
      else if (nul.even > 0.3 && nul.odd < 0.05) { text = swap16(buf).toString('utf16le'); encoding = 'utf-16be' }
      else return null
    } else {
      try {
        text = new TextDecoder('utf-8', { fatal: true }).decode(buf); encoding = 'utf-8'
      } catch {
        text = new TextDecoder('windows-1252').decode(buf); encoding = 'windows-1252'
      }
    }
  }
  if (looksBinary(text)) return null
  return { text: text.replace(/\r\n?/g, '\n'), encoding }
}

module.exports = { decodeText }
