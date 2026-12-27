'use strict'
/**
 * Adresses que web_fetch accepte d'ouvrir dans le Chat (`knownUrls`) : celles que l'utilisateur a
 * données ou qu'une source extérieure a montrées, jamais une adresse que le modèle a pu écrire ou
 * assembler. Sinon une page piégée pourrait lui faire glisser des données de la discussion dans
 * une adresse, la faire repasser par un outil, un fichier ou la mémoire, puis l'ouvrir.
 *
 * Tout ce qui n'est pas reconnu comme une source n'apprend donc rien. Sources :
 * - les messages de l'utilisateur, dans cette discussion ou une autre (`userGave`) ;
 * - les résultats du web et des services, sauf la demande répétée ;
 * - ceux d'un connecteur ou du navigateur, tant que le modèle n'a rien écrit là où ils lisent, et
 *   sauf ce qu'ils répètent de ses demandes (`state.sent`) ;
 * - les fichiers venus du dehors (EXTERNAL_FOLDERS), sauf ceux que le modèle a modifiés ;
 * - une ancienne discussion, pour les adresses qui y étaient elles-mêmes ouvrables.
 *
 * Chaque résultat d'outil garde l'origine de ses adresses dans le journal du tour :
 * `provenance: { urls, sent?, wrote? }`, lue au tour suivant (`openTurn`), jamais envoyée au modèle.
 */
const fs = require('node:fs')
const path = require('node:path')
const { isIP } = require('node:net')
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

/** Texte vraiment écrit par l'utilisateur dans un de ses messages. */
function userText(content) {
  const whole = typeof content === 'string' ? content : (Array.isArray(content) ? content : []).map((p) => p?.text || '').join('\n')
  // Discussion ou session mentionnée (utils/mentions.js) : le modèle y a écrit aussi. Ôtée en
  // premier, de la première ouverture à la dernière fermeture : son texte peut imiter la suite.
  const text = whole.replace(/<mentioned_(?:conversation|session)[\s\S]*<\/mentioned_(?:conversation|session)>/, '')
  // Réponse à une question du modèle (POST /api/tools/answer). L'option choisie est un texte du
  // modèle, comme la question ; seule une réponse libre vient de l'utilisateur.
  if (text.includes('\nMon choix : ')) return ''
  const answer = text.lastIndexOf('\nMa réponse : ')
  return answer < 0 ? text : text.slice(answer)
}

/** L'utilisateur a-t-il écrit cette adresse, dans n'importe quelle discussion ? (mémoire, tâches) */
function userGave(url) {
  return conversations.userMessagesWith(new URL(url).hostname).some((text) => collectUrls(userText(text)).has(url))
}

const canOpen = (url, ctx) => !!ctx.knownUrls?.has(url) || userGave(url)

// --- Ce que le modèle envoie au dehors ----------------------------------------------------------

const NAME = Symbol('nom de champ')
/** Ce qu'un appel envoie, dans l'ordre : [champ, valeur], et [NAME, nom] pour chaque nom de champ. */
function parts(value, key = '') {
  if (Array.isArray(value)) return value.flatMap((v) => parts(v, key))
  if (value && typeof value === 'object') return Object.entries(value).flatMap(([k, v]) => [[NAME, k], ...parts(v, k)])
  return value === undefined ? [] : [[key, value]]
}

/** Texte sans ses codes « %2F » ; une séquence illisible n'empêche pas de lire les autres. */
const decode = (text) => text.replace(/(?:%[0-9a-f]{2})+/gi, (codes) => { try { return decodeURIComponent(codes) } catch { return codes } })

/** Même écriture pour deux textes que `new URL` lirait pareil : codes, casse, pleine chasse, invisibles. */
function plain(text) {
  let s = text
  for (let i = 0; i < 10; i++) { const next = decode(s); if (next === s) break; s = next }
  return s.normalize('NFKC').toUpperCase().toLowerCase().replace(/\p{Default_Ignorable_Code_Point}/gu, '').replaceAll('。', '.')
}

/** Source où le modèle peut déposer un texte puis le relire : le navigateur ou un connecteur. */
const sourceOf = (tool) => (tool.connector ? `connector:${tool.connector.id}` : tool.group === 'browser' ? 'browser' : null)

const TYPING = new Set(['type', 'key', 'left_click_drag'])
/** L'appel peut-il laisser un texte du modèle dans cette source ? */
const writes = (tool, args) => (tool.connector ? !tool.connector.readOnly
  : tool.name === 'browser_javascript' || tool.name === 'browser_form_input' || (tool.name === 'browser_action' && TYPING.has(args?.action)))

/** L'appel ne donne-t-il que des adresses déjà ouvrables, telles quelles ? Il n'ajoute alors rien. */
function onlyOpenable(tool, args, ctx) {
  const known = tool.inputSchema?.properties || {}
  return parts(args).every(([key, value]) => {
    if (key === NAME) return Object.hasOwn(known, value)
    if (typeof value !== 'string') return typeof value !== 'number'
    const [url, ...others] = collectUrls(value)
    if (!url || others.length || /\s/.test(value.trim())) return false
    try { return new URL(value).href === url && canOpen(url, ctx) } catch { return false }
  })
}

/** Retient ce que le modèle envoie. Les textes sont mis bout à bout : il peut les couper. */
function remember(args, state, wrote) {
  const sent = (state.sent ??= { texts: new Map(), wrote: new Set(), plain: null })
  if (wrote) sent.wrote.add(wrote)
  const add = (key, list) => sent.texts.set(key, (sent.texts.get(key) || '') + list.map(([, text]) => text).join(''))
  const all = parts(args)
  for (const part of all) add(part[0], [part])
  add('', all.filter(([key]) => key !== NAME))
  add(Symbol.for('tout'), all)
  sent.plain = null
}

/** Page ouverte dans le navigateur : son site reste une source, seule la fin de l'adresse compte. */
const withoutSite = (tool, args) => (tool.group === 'browser' && typeof args?.url === 'string' ? { ...args, url: args.url.replace(/^\s*[a-z]+:\/\/[^/?#]*/i, '') } : args)

/**
 * À appeler juste avant d'exécuter un outil. Une fois que le modèle a écrit dans une source, elle
 * n'apprend plus rien : il peut y composer une adresse dans le désordre, par remplacement ou dans
 * un texte déjà là, ce qu'aucune comparaison ne retrouve. Rend ce que le journal doit garder.
 */
function noteSent(tool, args, ctx) {
  const source = sourceOf(tool)
  if (!source) return {}
  const wrote = writes(tool, args) ? source : undefined
  if (!wrote && onlyOpenable(tool, args, ctx)) return {}
  remember(withoutSite(tool, args), ctx.state, wrote)
  return { sent: true, ...(wrote ? { wrote } : {}) }
}

/** Cette adresse, montrée par cette source, peut-elle venir du modèle ? */
function maybeOwn(url, source, state) {
  const { sent } = state
  if (!sent) return false
  // Le navigateur peut ouvrir ce qu'un connecteur a écrit, et un connecteur relire une page saisie.
  if (sent.wrote.has(source) || sent.wrote.has('browser') || (source === 'browser' && sent.wrote.size)) return true
  const host = new URL(url).hostname
  // « 3405803777 » et « 203.0.113.1 » sont la même adresse : rien à comparer.
  if (isIP(host.replace(/^\[|\]$/g, ''))) return true
  sent.plain ??= [...sent.texts.values()].map(plain)
  const bare = host.replace(/^www\./, '')
  const names = [bare, domainToUnicode(bare)].filter(Boolean).map(plain)
  return sent.plain.some((text) => names.some((name) => text.includes(name)))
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
  else if (tool.group === 'services') { const asked = collectUrls(args); trusted = (url) => !asked.has(url) }
  else if (sourceOf(tool)) trusted = (url) => !maybeOwn(url, sourceOf(tool), ctx.state)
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

/**
 * Origine des adresses d'un résultat, pour le journal : celles qu'il montre et qu'on peut ouvrir,
 * et ce que l'appel a envoyé (`noteSent`).
 */
function provenance(content, ctx, sent = {}) {
  return { urls: [...collectUrls(content)].filter((url) => ctx.knownUrls.has(url)), ...sent }
}

// --- Début d'un tour ----------------------------------------------------------------------------

function parse(json) {
  try { return JSON.parse(json) } catch { return json }
}

/** Outil d'un ancien journal, d'après son nom. */
function toolNamed(name) {
  return require('./index').registry.find((t) => t.name === name) || { name, connector: /^mcp__/.test(name) ? { id: name.split('__')[1] } : undefined }
}

/** Résultat d'avant `provenance`. Rien ne dit si un connecteur a lu ou écrit : c'est une écriture. */
function learnOld(tool, args, output, ctx) {
  if (tool.connector) return remember(args, ctx.state, sourceOf(tool))
  noteSent(tool, args, ctx)
  learnUrls(tool, args, output, ctx)
}

/** Remplit `ctx.knownUrls` et `ctx.state` d'après les messages précédents. */
function openTurn(messages, ctx) {
  const calls = new Map()
  for (const m of messages) {
    if (m.role === 'user') collectUrls(userText(m.content), ctx.knownUrls)
    for (const c of m.tool_calls || []) calls.set(c.id, parse(c.function?.arguments))
    if (m.role !== 'tool') continue
    const args = calls.get(m.tool_call_id) || {}
    const tool = toolNamed(String(m.name))
    if (!m.provenance) { learnOld(tool, args, parse(m.content), ctx); continue }
    const { sent, wrote } = m.provenance
    if (sent || wrote) remember(withoutSite(tool, args), ctx.state, wrote === true ? sourceOf(tool) : wrote)
    for (const url of m.provenance.urls || []) ctx.knownUrls.add(url)
  }
}

/** Message tel que le modèle le reçoit. */
function withoutProvenance(message) {
  if (!message || !Object.hasOwn(message, 'provenance')) return message
  const { provenance: _internal, ...rest } = message
  return rest
}

module.exports = { markWritten, isWritten, realPath, canOpen, noteSent, learnUrls, resultFolder, provenance, openTurn, withoutProvenance }
