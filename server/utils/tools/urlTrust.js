'use strict'
/**
 * Adresses que web_fetch accepte d'ouvrir dans le Chat (`knownUrls`) : celles que l'utilisateur a
 * données ou qu'une source extérieure a montrées, jamais une adresse que le modèle a pu écrire ou
 * assembler. Sinon une page piégée pourrait lui faire glisser des données de la discussion dans
 * une adresse, la faire repasser par un outil, un fichier ou la mémoire, puis l'ouvrir.
 *
 * Tout ce qui n'est pas reconnu comme une source n'apprend donc rien. Sources :
 * - les messages de l'utilisateur, dans cette discussion ou une autre (`userGave`) ;
 * - les résultats du web, des services, des connecteurs et du navigateur, sauf ce que ces derniers
 *   répètent de ce que le modèle leur a envoyé (`state.sent`) ;
 * - les fichiers venus du dehors (EXTERNAL_FOLDERS), sauf ceux que le modèle a modifiés ;
 * - une ancienne discussion, pour les adresses qui y étaient elles-mêmes ouvrables.
 *
 * Chaque résultat d'outil garde l'origine de ses adresses dans le journal du tour :
 * `provenance: { urls, wrote? }`, lue au tour suivant (`openTurn`), jamais envoyée au modèle.
 */
const fs = require('node:fs')
const path = require('node:path')
const { domainToUnicode } = require('node:url')
const { workspace, safePath } = require('./storage')
const { collectUrls } = require('./web')
const conversations = require('../../models/conversation')

/** Dossiers remplis par l'application : pièces jointes, pages lues, longs résultats extérieurs. */
const EXTERNAL_FOLDERS = new Set(['uploads', 'web', 'tool-results'])
/** Fichiers de ces dossiers que le modèle a créés ou modifiés (`.extracted/` lui est fermé). */
const LEDGER = '.extracted/.written.json'

// --- Fichiers de la discussion ------------------------------------------------------------------

/** Vrai nom du fichier : sous Windows, la casse et les noms courts (« OUTPUT~1 ») donnent des alias. */
const realPath = (file) => fs.realpathSync.native(file).toLowerCase()

/** Chemin réel dans l'espace de la discussion, que le fichier existe déjà ou non. */
function fileKey(conversationId, relative) {
  const root = workspace(conversationId)
  const file = safePath(root, relative)
  const real = fs.existsSync(file) ? realPath(file) : path.join(realPath(path.dirname(file)), path.basename(file).toLowerCase())
  return path.relative(realPath(root), real).split(path.sep).join('/')
}

const isExternal = (key) => EXTERNAL_FOLDERS.has(key.split('/')[0])

function ledger(conversationId) {
  const file = safePath(workspace(conversationId), LEDGER)
  return new Set(fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : [])
}

/** À appeler avant d'écrire un fichier au nom du modèle : la marque reste aux tours suivants. */
function markWritten(ctx, relative) {
  const key = fileKey(ctx.conversationId, relative)
  if (!isExternal(key)) return
  const written = ledger(ctx.conversationId)
  if (written.has(key)) return
  const file = safePath(workspace(ctx.conversationId), LEDGER, { mkdir: true })
  fs.writeFileSync(`${file}.tmp`, JSON.stringify([...written, key]))
  fs.renameSync(`${file}.tmp`, file)
}

/** Le modèle a-t-il pu écrire ce fichier ? Oui dans le doute. */
function isWritten(ctx, relative) {
  try {
    const key = fileKey(ctx.conversationId, relative)
    return !isExternal(key) || ledger(ctx.conversationId).has(key)
  } catch { return true }
}

// --- Messages de l'utilisateur ------------------------------------------------------------------

/** Texte vraiment écrit ou choisi par l'utilisateur dans un de ses messages. */
function userText(content) {
  const whole = typeof content === 'string' ? content : (Array.isArray(content) ? content : []).map((p) => p?.text || '').join('\n')
  // Discussion ou session mentionnée (utils/mentions.js) : le modèle y a écrit aussi. Ôtée en
  // premier, de la première ouverture à la dernière fermeture : son texte peut imiter la suite.
  const text = whole.replace(/<mentioned_(?:conversation|session)[\s\S]*<\/mentioned_(?:conversation|session)>/, '')
  // Réponse à une question du modèle (POST /api/tools/answer) : sans la question.
  const answer = text.lastIndexOf('\nMon choix : ')
  return answer < 0 ? text : text.slice(answer)
}

/** L'utilisateur a-t-il écrit cette adresse, dans n'importe quelle discussion ? (mémoire, tâches) */
function userGave(url) {
  return conversations.userMessagesWith(new URL(url).hostname).some((text) => collectUrls(userText(text)).has(url))
}

const canOpen = (url, ctx) => !!ctx.knownUrls?.has(url) || userGave(url)

// --- Ce que le modèle envoie au dehors ----------------------------------------------------------

/** Textes d'un appel, avec le nom du paramètre qui les porte. */
const strings = (value, key = '') => (typeof value === 'string' ? [[key, value]]
  : value && typeof value === 'object' ? Object.entries(value).flatMap(([k, v]) => strings(v, Array.isArray(value) ? key : k)) : [])

/** Texte sans ses codes « %2F » ; une séquence illisible n'empêche pas de lire les autres. */
const decode = (text) => text.replace(/(?:%[0-9a-f]{2})+/gi, (codes) => { try { return decodeURIComponent(codes) } catch { return codes } })

/** Outil où le modèle peut déposer un texte, puis le relire : navigateur, écriture d'un connecteur. */
const canEcho = (tool) => tool.group === 'browser' || (!!tool.connector && !tool.connector.readOnly)

/**
 * Retient ce que le modèle écrit dans un tel outil. Les morceaux sont mis bout à bout, dans un
 * même appel et d'un appel à l'autre pour un même paramètre : une adresse peut être saisie en
 * plusieurs fois.
 */
function noteSent(name, args, state) {
  const sent = (state.sent ??= { texts: new Map(), scripted: false })
  if (name === 'browser_javascript') sent.scripted = true
  // Page ouverte : ses liens vers son propre site restent une source, seule la suite de l'adresse
  // peut être un texte qu'elle répète.
  const written = name.startsWith('browser_') && typeof args?.url === 'string' ? { ...args, url: args.url.replace(/^\s*[a-z]+:\/\/[^/?#]*/i, '') } : args
  const add = (key, text) => sent.texts.set(key, (sent.texts.get(key) || '') + decode(text).toLowerCase())
  const parts = strings(written)
  for (const [key, text] of parts) add(key, text)
  add('', parts.map(([, text]) => text).join(''))
}

/** Le site de cette adresse figure-t-il dans ce que le modèle a envoyé ? */
function wasSent(url, state) {
  if (!state.sent) return false
  const host = new URL(url).hostname.replace(/^www\./, '')
  const names = [host, domainToUnicode(host)].filter(Boolean)
  return [...state.sent.texts.values()].some((text) => names.some((name) => text.includes(name)))
}

// --- Résultats des outils -----------------------------------------------------------------------

/** Adresses ouvrables des discussions citées par conversation_search ou read_conversation. */
function openableIn(output, ctx) {
  const urls = new Set()
  // Une discussion d'avant `provenance` peut en citer une autre : un seul niveau.
  if (ctx.nested) return urls
  for (const id of new Set([output?.conversationId, ...(output?.results || []).map((r) => r?.conversationId)].filter(Boolean))) {
    openTurn(conversations.getHistory(id), { state: {}, knownUrls: urls, conversationId: id, nested: true })
  }
  return urls
}

/** Retient les adresses d'un résultat qui viennent d'une source. */
function learnUrls(tool, args, output, ctx) {
  // Une recherche répète la requête : ce n'est pas un résultat.
  const seen = collectUrls(output && typeof output === 'object' && 'query' in output ? { ...output, query: '' } : output)
  if (!seen.size) return
  let trusted = () => false
  if (tool.name === 'view') { if (!isWritten(ctx, args.path)) trusted = () => true }
  else if (tool.group === 'web') trusted = () => true
  else if (tool.group === 'services' || tool.connector) {
    const asked = collectUrls(args)
    trusted = (url) => !asked.has(url) && !(tool.connector && wasSent(url, ctx.state))
  } else if (tool.group === 'browser') trusted = (url) => !ctx.state.sent?.scripted && !wasSent(url, ctx.state)
  else if (tool.group === 'conversations') { const urls = openableIn(output, ctx); trusted = (url) => urls.has(url) }
  // Le reste (mémoire, code, widgets, tâches…) n'apprend rien ; run_code retient lui-même les
  // adresses des pièces jointes.
  for (const url of seen) if (trusted(url)) ctx.knownUrls.add(url)
}

/**
 * Où ranger un long résultat : `tool-results/` s'il vient entièrement du dehors (le relire apprend
 * ses adresses), sinon un dossier dont la lecture n'apprend rien.
 */
function resultFolder(tool, text, ctx) {
  const outside = !!tool && (tool.group === 'web' || tool.group === 'services' || tool.group === 'browser' || !!tool.connector)
  return outside && [...collectUrls(text)].every((url) => ctx.knownUrls.has(url)) ? 'tool-results' : 'own-results'
}

/** Origine des adresses d'un résultat, pour le journal : celles qu'il montre et qu'on peut ouvrir. */
function provenance(tool, content, ctx) {
  return { urls: [...collectUrls(content)].filter((url) => ctx.knownUrls.has(url)), ...(tool && canEcho(tool) ? { wrote: true } : {}) }
}

// --- Début d'un tour ----------------------------------------------------------------------------

function parse(json) {
  try { return JSON.parse(json) } catch { return json }
}

/** Outil d'un ancien journal, d'après son nom. */
function toolNamed(name) {
  return require('./index').registry.find((t) => t.name === name) || { name, connector: /^mcp__/.test(name) ? { readOnly: true } : undefined }
}

/** Remplit `ctx.knownUrls` et `ctx.state` d'après les messages précédents. */
function openTurn(messages, ctx) {
  const calls = new Map()
  for (const m of messages) {
    if (m.role === 'user') collectUrls(userText(m.content), ctx.knownUrls)
    for (const c of m.tool_calls || []) calls.set(c.id, parse(c.function?.arguments))
    if (m.role !== 'tool') continue
    const args = calls.get(m.tool_call_id) || {}
    if (!m.provenance) { learnUrls(toolNamed(String(m.name)), args, parse(m.content), ctx); continue }
    if (m.provenance.wrote) noteSent(String(m.name), args, ctx.state)
    for (const url of m.provenance.urls || []) ctx.knownUrls.add(url)
  }
}

/** Message tel que le modèle le reçoit. */
function withoutProvenance(message) {
  if (!message || !Object.hasOwn(message, 'provenance')) return message
  const { provenance: _internal, ...rest } = message
  return rest
}

module.exports = { markWritten, isWritten, realPath, canOpen, canEcho, noteSent, learnUrls, resultFolder, provenance, openTurn, withoutProvenance }
