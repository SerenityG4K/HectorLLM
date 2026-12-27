'use strict'
/**
 * Adresses que web_fetch accepte d'ouvrir pendant un tour du Chat (`knownUrls`) : celles que
 * l'utilisateur a données ou qu'une source extérieure a montrées, jamais une adresse que le
 * modèle vient d'écrire. Sinon une page piégée pourrait lui faire glisser des données de la
 * discussion dans une adresse, la faire passer par un outil qui la répète, puis l'ouvrir.
 *
 * `state` (un par tour) retient ce que le modèle a écrit :
 * - `authored` : adresses présentes dans les arguments de ses appels ;
 * - `written` : fichiers qu'il a créés ou modifiés (une adresse peut y être assemblée).
 */
const fs = require('node:fs')
const path = require('node:path')
const { workspace, safePath } = require('./storage')
const { collectUrls } = require('./web')

/** Outils dont le résultat vient de l'extérieur : une adresse déjà écrite par le modèle y est confirmée. */
const EXTERNAL_GROUPS = new Set(['web', 'browser', 'services', 'conversations'])

/** Vrai nom du fichier : sous Windows, la casse et les noms courts (« OUTPUT~1 ») donnent des alias. */
const realPath = (file) => fs.realpathSync.native(file).toLowerCase()

function fileKey(conversationId, relative) {
  try { return realPath(safePath(workspace(conversationId), relative)) } catch { return null }
}

function markWritten(ctx, relative) {
  if (!ctx?.state) return
  const key = fileKey(ctx.conversationId, relative)
  if (key) (ctx.state.written ??= new Set()).add(key)
}

function isWritten(ctx, relative) {
  return !!ctx?.state?.written?.has(fileKey(ctx.conversationId, relative))
}

/** À appeler avant l'exécution : les adresses de ces arguments sont celles du modèle. */
function noteArguments(state, args) {
  collectUrls(args, (state.authored ??= new Set()))
}

/**
 * Retient les adresses d'un résultat. Rend false si son contenu est l'œuvre du modèle : la copie
 * qu'on en range dans un fichier l'est alors aussi.
 */
function learnUrls(tool, args, output, ctx) {
  if (tool.group === 'code') return false // run_code retient lui-même celles des pièces jointes.
  if (tool.name === 'view' && isWritten(ctx, args.path)) return false
  const external = tool.name === 'view' || !!tool.connector || EXTERNAL_GROUPS.has(tool.group)
  // Une recherche répète la requête : ce n'est pas un résultat.
  const seen = collectUrls(external && output && typeof output === 'object' && 'query' in output ? { ...output, query: '' } : output)
  for (const url of seen) if (external || !ctx.state.authored?.has(url)) ctx.knownUrls.add(url)
  return true
}

module.exports = { markWritten, isWritten, noteArguments, learnUrls, realPath }
