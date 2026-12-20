/**
 * Sessions « sans dossier » d'Hector Code : l'utilisateur n'a pas choisi de projet. Chaque
 * session travaille alors dans un espace vide qui n'appartient qu'à elle,
 * `<données>/code-scratch/<session>`, créé avec elle et effacé avec elle. Le serveur les
 * reconnaît à ce chemin (aucune colonne en base) ; la liste des sessions le dit au client
 * (`scratch`), et le prompt système au modèle.
 */
const fs = require('fs')
const path = require('path')
const { dataDir } = require('../database')
const { isInside, samePath } = require('./paths')

/** Dossier qui contient les espaces des sessions sans dossier. */
function scratchBase() {
  return path.join(dataDir(), 'code-scratch')
}

/** Espace d'une session sans dossier. */
function scratchRoot(sessionId) {
  return path.join(scratchBase(), sessionId)
}

/** Ce dossier est-il l'espace d'une session sans dossier (ou un de ses sous-dossiers) ? */
function isScratchRoot(root) {
  if (typeof root !== 'string' || !root) return false
  const base = scratchBase()
  return isInside(root, base) && !samePath(root, base)
}

/** Crée l'espace d'une nouvelle session sans dossier ; renvoie son chemin. */
function createScratch(sessionId) {
  const dir = scratchRoot(sessionId)
  fs.mkdirSync(dir, { recursive: true })
  return dir
}

module.exports = { scratchBase, scratchRoot, isScratchRoot, createScratch }
