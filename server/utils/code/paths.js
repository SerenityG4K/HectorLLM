'use strict'

// Chemins de Hector Code : un seul endroit décide comment une chaîne fournie par
// le modèle devient un chemin absolu. Les petits modèles envoient tour à tour des
// chemins relatifs, des « ~/ », des chemins Git Bash (/c/Users/...) ou des
// guillemets en trop : on les accepte tous plutôt que d'échouer, et le résultat
// d'outil rend toujours le chemin absolu effectivement utilisé.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const isWin = process.platform === 'win32'

/** Remplace les antislashs par des slashs (affichage, motifs glob, règles). */
function toPosix(p) {
  return String(p).replace(/\\/g, '/')
}

/**
 * /tmp de Git Bash sous Windows : le dossier temporaire de l'utilisateur (montage « usertemp »
 * de Git for Windows). Le modèle le recopie depuis la sortie de Bash (« mkdir -p /tmp/x »). Si
 * seul « C:\tmp\… » existe, c'est lui qui est visé.
 */
function bashTmpPath(p, base) {
  const mapped = path.join(os.tmpdir(), p.slice(4))
  const root = path.resolve(base, p)
  return !fs.existsSync(mapped) && fs.existsSync(root) ? root : mapped
}

/**
 * Convertit une entrée libre en chemin absolu normalisé du système.
 * @param {string} input  chemin fourni (relatif, absolu, ~, /c/..., entre guillemets)
 * @param {{ cwd: string, bashTmp?: boolean }} opts  dossier de référence pour les chemins
 *   relatifs ; bashTmp : « /tmp/… » vise le /tmp de Git Bash (outils de fichiers, dont les
 *   chemins sont des arguments, que Git Bash convertit de la même façon pour un programme
 *   Windows). Pas pour l'analyse d'une commande PowerShell, où /tmp est la racine du lecteur.
 */
function normalizeInputPath(input, { cwd, bashTmp = false } = {}) {
  if (typeof input !== 'string') throw new Error('A path string is required.')
  let p = input.trim()
  // Guillemets englobants (« "C:\\x" » ou « 'src/a.js' »).
  if (p.length >= 2 && /^(["'`]).*\1$/.test(p)) p = p.slice(1, -1).trim()
  if (!p) throw new Error('The path is empty.')
  if (p.includes('\0')) throw new Error('The path contains a NUL character.')
  if (/^file:\/\//i.test(p)) {
    try { p = require('node:url').fileURLToPath(p) } catch { /* laissé tel quel */ }
  }
  if (p === '~' || p.startsWith('~/') || p.startsWith('~\\')) p = path.join(os.homedir(), p.slice(1))
  const base = cwd || process.cwd()
  if (isWin) {
    if (bashTmp && /^\/tmp(?:\/|$)/.test(p)) p = bashTmpPath(p, base)
    // Git Bash / MSYS : /c/Users/x -> C:\Users\x ; WSL : /mnt/c/Users/x -> C:\Users\x.
    const msys = /^\/(?:mnt\/)?([a-zA-Z])(?:\/(.*))?$/.exec(p)
    if (msys) p = `${msys[1].toUpperCase()}:\\${(msys[2] || '').replace(/\//g, '\\')}`
    // « C: » seul désignerait le cwd du lecteur : on vise la racine.
    if (/^[a-zA-Z]:$/.test(p)) p += '\\'
  }
  // « /Users/x » ou « \Users\x » sous Windows : la racine du lecteur du dossier de base (comme
  // PowerShell), plutôt qu'un chemin sans lecteur que les comparaisons de chemins ne reconnaissent pas.
  const driveRelative = isWin && /^[\\/](?![\\/])/.test(p)
  let abs = path.isAbsolute(p) && !driveRelative ? p : path.resolve(base, p)
  abs = path.normalize(abs)
  if (isWin && /^[a-z]:/.test(abs)) abs = abs[0].toUpperCase() + abs.slice(1)
  // Retire le séparateur final, sauf pour une racine (« C:\ » ou « / »).
  if (abs.length > path.parse(abs).root.length) abs = abs.replace(/[\\/]+$/, '')
  return abs
}

function comparable(p) {
  const n = path.normalize(p)
  return isWin ? n.toLowerCase() : n
}

/** Vrai si `child` est `parent` ou se trouve dessous (insensible à la casse sous Windows). */
function isInside(child, parent) {
  if (!child || !parent) return false
  const c = comparable(child)
  const r = comparable(parent)
  if (c === r) return true
  const withSep = r.endsWith(path.sep) ? r : r + path.sep
  return c.startsWith(withSep)
}

function isInsideAny(p, roots = []) {
  return roots.some((r) => isInside(p, r))
}

/** Chemin lisible : relatif (slashs) si sous `root`, absolu sinon. */
function displayPath(abs, root) {
  if (root && isInside(abs, root)) {
    const rel = path.relative(root, abs)
    return rel ? toPosix(rel) : '.'
  }
  return abs
}

/** Même chemin ? (insensible à la casse sous Windows). */
function samePath(a, b) {
  return comparable(a) === comparable(b)
}

module.exports = { isWin, toPosix, normalizeInputPath, isInside, isInsideAny, displayPath, samePath }
