'use strict'

// API de Hector Code (/api/code) : sessions, tours détachés diffusés en SSE,
// demandes interactives, rewind, recherche de fichiers, modifications, mémoire.
//
// Le tour d'une session tourne indépendamment de toute connexion HTTP (voir
// utils/code/runtime.js) : POST /turn répond 202 tout de suite, l'interface suit le
// travail par GET /events (rejouable avec ?since=) et seul POST /interrupt l'arrête.
//
// Les modules du moteur sont chargés à la demande : une erreur dans l'un d'eux ne
// doit pas empêcher le reste de l'application (le chat) de démarrer.

const { Router } = require('express')
const crypto = require('node:crypto')
const fs = require('node:fs')
const fsp = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { spawn } = require('node:child_process')

const settings = require('../models/setting')
const { dataDir } = require('../utils/database')
const { getLLMProvider } = require('../utils/AiProviders')
const reasoningLib = require('../utils/reasoning')
const runtimeState = require('../utils/runtimeState')
const runtime = require('../utils/code/runtime')
const modeBus = require('../utils/code/modeBus')
const { inferenceOptions } = require('../utils/inference')
const { deriveTitle, titleBefore, titleAfter } = require('../utils/autoTitle')
const { MODES, codeDefaults } = require('../utils/code/settings')
const { isWin, normalizeInputPath, isInside, isInsideAny, displayPath, samePath } = require('../utils/code/paths')
const scratch = require('../utils/code/scratch')

const mods = {
  sessions: () => require('../models/codeSession'),
  engine: () => require('../utils/code/engine'),
  commands: () => require('../utils/code/commands'),
  prompt: () => require('../utils/code/prompt'),
  agents: () => require('../utils/code/agents'),
  context: () => require('../utils/code/context'),
  tools: () => require('../utils/code/tools'),
  shell: () => require('../utils/code/tools/shell'),
  fileState: () => require('../utils/code/fileState'),
  diff: () => require('../utils/code/diff'),
  output: () => require('../utils/code/output'),
  claudeCode: () => require('../utils/code/claudeCode/engine'),
  background: () => require('../utils/code/background'),
  wake: () => require('../utils/code/wake'),
  claudeStatus: () => require('../utils/code/claudeCode/status'),
  btw: () => require('../utils/code/btw'),
}

// Moteurs d'une session : 'hector' (modèle choisi dans les fournisseurs, outils d'Hector
// Code) ou 'claude-code' (binaire Claude Code officiel, abonnement de l'utilisateur).
const ENGINES = ['hector', 'claude-code']
// Modèles proposés pour une session Claude Code (alias de Claude Code ; null = celui du compte).
const CLAUDE_CODE_MODELS = [
  { id: null, label: 'Modèle du compte' },
  { id: 'fable', label: 'Fable' },
  { id: 'opus', label: 'Opus' },
  { id: 'sonnet', label: 'Sonnet' },
  { id: 'haiku', label: 'Haiku' },
]

const DEFAULT_TITLE = 'Nouvelle session'
const DEFAULT_CONTEXT = 32768
const ID_RE = /^[A-Za-z0-9_-]{1,128}$/
const MAX_TEXT = 1_000_000
const MAX_IMAGES = 10
const MAX_MEMORY_FILE = 1_000_000
const MAX_OUTPUT = 30000
// Sortie en direct d'une commande « ! » (au-delà, seule la sortie finale compte).
const LIVE_OUTPUT_MAX = 200000
const MAX_LISTED_FILES = 50000
const LIST_TIMEOUT_MS = 10000
// Liste des fichiers d'un projet (mentions @) : fraîche 15 s, puis relistée en arrière-plan
// (l'ancienne sert en attendant) ; oubliée après 5 min sans demande.
const FILE_LIST_FRESH_MS = 15000
const FILE_LIST_KEEP_MS = 5 * 60 * 1000
const FILE_LIST_MAX_ROOTS = 8
const MAX_QUERY = 200
const DRIVE_PROBE_MS = 1500
const DRIVES_TTL_MS = 10000

const router = Router()

// Ménage au démarrage : sorties d'outils sauvegardées depuis plus de 7 jours.
setTimeout(() => {
  try { mods.output().cleanupOldOutputs() } catch { /* facultatif */ }
}, 5000).unref?.()

// ---------------------------------------------------------------------------
// Utilitaires

class HttpError extends Error {
  constructor(status, message, extra) {
    super(message)
    this.status = status
    this.extra = extra
  }
}

/** Handler async : erreurs HTTP rendues telles quelles, le reste au gestionnaire central. */
const ah = (fn) => (req, res, next) => {
  Promise.resolve()
    .then(() => fn(req, res, next))
    .catch((err) => {
      if (res.headersSent) return next(err)
      if (err instanceof HttpError) return res.status(err.status).json({ error: err.message, ...(err.extra || {}) })
      // Erreurs métier des modules (ex. DAO : { status: 404 }).
      if (Number.isInteger(err?.status) && err.status >= 400 && err.status < 500) return res.status(err.status).json({ error: err.message })
      next(err)
    })
}

function errorMessage(err) {
  return (err && (err.message || String(err))) || 'Erreur inconnue'
}

function isAbort(err, signal) {
  return !!(signal?.aborted || err?.name === 'AbortError')
}

function withTimeout(promise, ms, fallback = null) {
  let timer
  return Promise.race([
    Promise.resolve(promise).catch(() => fallback),
    new Promise((resolve) => { timer = setTimeout(() => resolve(fallback), ms); timer.unref?.() }),
  ]).finally(() => clearTimeout(timer))
}

function stripThink(text) {
  return String(text || '').replace(/<think>[\s\S]*?(<\/think>|$)/gi, '').trim()
}

/** Borne une sortie de commande comme l'outil Bash (début + fin conservés). */
function truncateOutput(text) {
  if (text.length <= MAX_OUTPUT) return text
  const cut = text.length - 30000
  return `${text.slice(0, 20000)}\n\n[... ${cut} characters truncated ...]\n\n${text.slice(-10000)}`
}

function requireSession(id) {
  const session = mods.sessions().getSession(id)
  if (!session) throw new HttpError(404, 'Session introuvable.')
  return session
}

/** Session avec son état vivant : un tour en cours (`busy`), et le genre de la demande
 * qui attend l'utilisateur (`waiting` : 'permission', 'question', 'plan' ou null) —
 * pastilles de la barre latérale du client, sessions en arrière-plan comprises. `scratch` :
 * session sans dossier (elle travaille dans un espace à elle, utils/code/scratch.js). */
function withBusy(session) {
  const pending = runtime.pendingRequest(session.id)
  return { ...session, busy: runtime.isBusy(session.id), waiting: pending ? pending.kind : null, scratch: scratch.isScratchRoot(session.root) }
}

/** Fournisseur + modèle d'une session (ceux de la session, sinon les actifs). */
function targetOf(session, appSettings) {
  const providerId = session?.providerId || appSettings.activeProviderId
  const cfg = appSettings.providers.find((p) => p.id === providerId) || null
  const model = session?.model || appSettings.activeModel || null
  return { providerId, cfg, model }
}

// Toute la configuration de l'instance (clé d'API, options des fournisseurs cloud…).
function providerOf(target) {
  return getLLMProvider({ ...target.cfg, model: target.model })
}

function requireProvider(target) {
  if (!target.cfg) throw new HttpError(400, `Fournisseur introuvable : ${target.providerId}`)
  if (!target.model) throw new HttpError(400, 'Aucun modèle sélectionné : choisissez un modèle dans les réglages.')
  try {
    return providerOf(target)
  } catch (err) {
    throw new HttpError(400, errorMessage(err))
  }
}

// Taille de contexte par fournisseur/modèle (mise en cache : l'appel réseau ne doit
// pas ralentir chaque requête ; une valeur inconnue est redemandée plus souvent).
const contextCache = new Map()
async function contextLengthOf(target) {
  if (!target.cfg || !target.model) return DEFAULT_CONTEXT
  const key = `${target.cfg.id}|${target.cfg.type}|${target.cfg.baseUrl}|${target.model}`
  const hit = contextCache.get(key)
  if (hit && Date.now() - hit.at < (hit.value ? 300000 : 30000)) return hit.value || DEFAULT_CONTEXT
  let value = null
  try {
    value = await withTimeout(providerOf(target).getContextLength(target.model), 3000)
  } catch { /* inconnue */ }
  value = Number.isInteger(value) && value > 0 ? value : null
  contextCache.set(key, { at: Date.now(), value })
  return value || DEFAULT_CONTEXT
}

function shellList(sessionId) {
  try { return mods.shell().getShellManager(sessionId).list() } catch { return [] }
}

/** Tâches planifiées de la session (forme CronList : fréquence en clair, prochaine exécution). */
function cronList(sessionId) {
  try { return require('../utils/code/scheduler').listJobs(sessionId) || [] } catch { return [] }
}

/** Tâches en arrière-plan de la session (commandes, sous-agents, moniteurs, workflows). */
function taskList(sessionId) {
  try { return mods.background().peek(sessionId)?.list() || [] } catch { return [] }
}

function ripgrepPath() {
  try {
    const p = require('@vscode/ripgrep').rgPath
    return p && fs.existsSync(p) ? p : null
  } catch {
    return null
  }
}

function detectShells() {
  try { return mods.shell().detectShells() } catch { return { bash: null, powershell: null } }
}

/** Catalogue des outils pour l'interface : { name, label, kind }. */
function toolCatalog(appSettings) {
  try {
    const { tools } = mods.tools().buildToolset({ settings: appSettings, platform: process.platform, shellInfo: detectShells() })
    return tools.map((t) => ({ name: t.name, label: t.label || t.name, kind: t.kind || 'meta' }))
  } catch {
    return []
  }
}

function agentCatalog(root) {
  try {
    return mods.agents().listAgents(root || null).map((a) => ({ name: a.name, description: a.description || '', tools: a.tools ?? null, source: a.source || 'builtin' }))
  } catch {
    return []
  }
}

function infoPayload(appSettings) {
  return {
    platform: process.platform,
    homedir: os.homedir(),
    shells: detectShells(),
    ripgrep: !!ripgrepPath(),
    tools: toolCatalog(appSettings),
    agents: agentCatalog(null),
    modes: MODES,
    engines: ENGINES,
    claudeCodeModels: CLAUDE_CODE_MODELS,
  }
}

const isClaudeCode = (session) => session?.engine === 'claude-code'

/** Modèle d'une session Claude Code : alias valide, ou null (modèle du compte). */
function claudeCodeModel(model) {
  if (model == null || model === '' || String(model).toLowerCase() === 'default') return null
  if (typeof model !== 'string' || !mods.claudeCode().isValidModel(model.trim())) {
    throw new HttpError(400, 'Modèle Claude Code invalide : laissez vide (modèle du compte) ou choisissez fable, opus, sonnet, haiku (ou un identifiant claude-…).')
  }
  return model.trim()
}

/** Taille de contexte d'une session (fournisseur, ou dernière valeur publiée par Claude Code). */
async function sessionContextLength(session, appSettings) {
  if (isClaudeCode(session)) return runtime.lastUsage(session.id)?.contextLength || mods.claudeCode().contextFor(session.model)
  return contextLengthOf(targetOf(session, appSettings))
}

/** Dossier des images collées d'une session, enregistrées pour que le modèle ait leur chemin. */
function attachmentsRoot() {
  return path.join(dataDir(), 'code-attachments')
}

/** Fichier existant, absolu, au chemin raisonnable (chemin d'une image jointe). */
function existingFile(p) {
  if (typeof p !== 'string' || !p || p.length > 4096 || !path.isAbsolute(p)) return null
  try { return fs.statSync(p).isFile() ? path.normalize(p) : null } catch { return null }
}

/**
 * Normalise les images d'un tour : [{ name, type, dataUrl, path?, saved? }] (data URL
 * d'image base64). `path` : fichier d'où vient l'image (choisie ou déposée dans la saisie),
 * gardé seulement s'il existe sur cette machine ; `saved` : fichier que le serveur a
 * enregistré lui-même (image collée), reconnu à son dossier.
 */
function normalizeImages(images) {
  if (images == null) return []
  if (!Array.isArray(images) || images.length > MAX_IMAGES) throw new HttpError(400, `Images invalides (${MAX_IMAGES} au maximum).`)
  return images.map((img, i) => {
    const dataUrl = typeof img === 'string' ? img : img?.dataUrl
    const m = typeof dataUrl === 'string' ? /^data:(image\/(?:png|jpeg|jpg|gif|webp|bmp));base64,[A-Za-z0-9+/=\s]+$/i.exec(dataUrl) : null
    if (!m) throw new HttpError(400, 'Image invalide : une data URL base64 (png, jpeg, gif, webp, bmp) est attendue.')
    const file = typeof img === 'object' ? existingFile(img.path) : null
    const name = (typeof img === 'object' && typeof img.name === 'string' && img.name.trim().slice(0, 200)) || (file && path.basename(file)) || `image-${i + 1}`
    return { name, type: m[1].toLowerCase(), dataUrl, ...(file ? { path: file } : {}), ...(file && isInside(file, attachmentsRoot()) ? { saved: true } : {}) }
  })
}

const IMAGE_EXT = { 'image/png': 'png', 'image/jpeg': 'jpg', 'image/jpg': 'jpg', 'image/gif': 'gif', 'image/webp': 'webp', 'image/bmp': 'bmp' }

/**
 * Images sans fichier (collées, captures de fenêtres) : enregistrées dans
 * `<données>/code-attachments/<session>/`, effacé avec la session. Toute image jointe a
 * ainsi un chemin, que le modèle reçoit (codeSession.attachmentNote) : il peut la copier
 * dans le projet ou la relire. Une écriture impossible laisse l'image sans chemin.
 */
function saveImageFiles(sessionId, images) {
  const todo = images.filter((img) => !img.path)
  if (!todo.length || !ID_RE.test(sessionId)) return
  const dir = path.join(attachmentsRoot(), sessionId)
  try { fs.mkdirSync(dir, { recursive: true }) } catch { return }
  const stamp = new Date().toISOString().replace(/\.\d+Z$/, '').replace(/[-:]/g, '').replace('T', '-')
  for (const img of todo) {
    const ext = IMAGE_EXT[img.type] || 'png'
    const base = path.basename(String(img.name || ''), path.extname(String(img.name || ''))).replace(/[^\p{L}\p{N}._ -]+/gu, '-').replace(/^[-. ]+|[-. ]+$/g, '').slice(0, 60) || 'image'
    const data = Buffer.from(String(img.dataUrl).slice(String(img.dataUrl).indexOf(',') + 1), 'base64')
    for (let n = 1; n < 100; n++) {
      const file = path.join(dir, `${base}-${stamp}${n > 1 ? `-${n}` : ''}.${ext}`)
      try {
        fs.writeFileSync(file, data, { flag: 'wx' })
        Object.assign(img, { name: path.basename(file), path: file, saved: true })
        break
      } catch (err) {
        if (err?.code !== 'EEXIST') break
      }
    }
  }
}

function validDirectory(input, { cwd } = {}) {
  let abs
  try { abs = normalizeInputPath(String(input || ''), { cwd: cwd || os.homedir() }) } catch { return null }
  try { return fs.statSync(abs).isDirectory() ? abs : null } catch { return null }
}

// ---------------------------------------------------------------------------
// Protection anti « DNS rebinding » : seul un hôte local peut piloter l'agent.

const ALLOWED_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d{1,5})?$/i
router.use((req, res, next) => {
  if (ALLOWED_HOST.test(String(req.headers.host || ''))) return next()
  res.status(403).json({ error: 'Hôte non autorisé.' })
})

// ---------------------------------------------------------------------------
// Informations générales, navigateur de dossiers, commandes

router.get('/info', (_req, res) => {
  res.json(infoPayload(settings.loadSettings()))
})

// Lecteurs Windows sondés en parallèle et sans bloquer le serveur : un lecteur réseau
// déconnecté peut mettre des dizaines de secondes à répondre (il est alors listé,
// marqué `slow`). Une sonde encore en cours n'est pas relancée.
const driveProbes = new Map()
let drivesCache = null

function probeDrive(root) {
  let probe = driveProbes.get(root)
  if (!probe) {
    probe = fsp.stat(root).then((st) => st.isDirectory(), () => false).finally(() => driveProbes.delete(root))
    driveProbes.set(root, probe)
  }
  return probe
}

async function listDrives() {
  if (drivesCache && Date.now() - drivesCache.at < DRIVES_TTL_MS) return drivesCache.list
  const letters = []
  for (let c = 67; c <= 90; c++) letters.push(String.fromCharCode(c)) // C: à Z: (A: et B: = disquettes)
  const found = await Promise.all(letters.map(async (letter) => {
    const root = `${letter}:\\`
    const state = await withTimeout(probeDrive(root).then((ok) => (ok ? 'ok' : 'absent')), DRIVE_PROBE_MS, 'slow')
    if (state === 'absent') return null
    return state === 'slow' ? { name: `${letter}:`, path: root, slow: true } : { name: `${letter}:`, path: root }
  }))
  const list = found.filter(Boolean)
  drivesCache = { at: Date.now(), list }
  return list
}

// GET /fs?path= -> dossiers seulement (sélecteur de dossier sans Electron).
router.get('/fs', ah(async (req, res) => {
  const raw = typeof req.query.path === 'string' ? req.query.path.trim() : ''
  if (!raw) {
    const home = { name: 'Dossier personnel', path: os.homedir() }
    const entries = isWin ? [home, ...(await listDrives())] : [home, { name: '/', path: '/' }]
    return res.json({ path: null, parent: null, entries })
  }
  let abs
  try { abs = normalizeInputPath(raw, { cwd: os.homedir() }) } catch (err) { throw new HttpError(400, `Chemin invalide : ${err.message}`) }
  let dirents
  try {
    if (!(await fsp.stat(abs)).isDirectory()) throw new HttpError(400, 'Ce chemin n’est pas un dossier.')
    dirents = await fsp.readdir(abs, { withFileTypes: true })
  } catch (err) {
    if (err instanceof HttpError) throw err
    if (err.code === 'ENOENT' || err.code === 'ENOTDIR') throw new HttpError(404, 'Dossier introuvable.')
    if (err.code === 'EACCES' || err.code === 'EPERM') throw new HttpError(403, 'Accès refusé à ce dossier.')
    if (err.code === 'EBUSY' || err.code === 'ENODEV' || err.code === 'EIO') throw new HttpError(409, 'Ce lecteur n’est pas prêt.')
    throw err
  }
  const entries = []
  for (const d of dirents) {
    let isDir = d.isDirectory()
    if (!isDir && d.isSymbolicLink()) {
      try { isDir = (await fsp.stat(path.join(abs, d.name))).isDirectory() } catch { isDir = false }
    }
    if (!isDir) continue
    entries.push({ name: d.name, path: path.join(abs, d.name), hidden: d.name.startsWith('.') || d.name.startsWith('$') })
    if (entries.length >= 5000) break
  }
  entries.sort((a, b) => a.name.localeCompare(b.name, 'fr', { sensitivity: 'base' }))
  const parent = path.dirname(abs)
  res.json({ path: abs, parent: samePath(parent, abs) ? null : parent, entries })
}))

// GET /commands?sessionId= -> commandes slash (intégrées + personnalisées). Une session
// inconnue (identifiant périmé côté UI) donne les commandes intégrées et utilisateur.
router.get('/commands', ah(async (req, res) => {
  const sessionId = typeof req.query.sessionId === 'string' ? req.query.sessionId : ''
  const root = (sessionId && mods.sessions().getSession(sessionId)?.root) || null
  const list = await mods.commands().listCommands(root)
  res.json((list || []).map((c) => ({ name: c.name, description: c.description || '', argumentHint: c.argumentHint || '', source: c.source || 'builtin' })))
}))

// ---------------------------------------------------------------------------
// Sessions

router.get('/sessions', ah(async (_req, res) => {
  res.json(mods.sessions().listSessions().map(withBusy))
}))

/** Crée une session à partir d'un corps de requête (route POST /sessions et orchestrateur).
 * `scratch: true` : session sans dossier, qui travaille dans un espace vide à elle (créé
 * ici, effacé avec elle ; `root` est alors ignoré). */
function createSessionFrom(body) {
  body = body || {}
  const dao = mods.sessions()
  if (body.id != null && (typeof body.id !== 'string' || !ID_RE.test(body.id))) throw new HttpError(400, 'Identifiant de session invalide.')
  const id = body.id || crypto.randomUUID()
  if (dao.getSession(id)) throw new HttpError(409, 'Cette session existe déjà.')
  const noFolder = body.scratch === true
  let root = null
  if (!noFolder) {
    if (typeof body.root !== 'string' || !body.root.trim()) throw new HttpError(400, 'Le dossier du projet est requis.')
    root = validDirectory(body.root)
    if (!root) throw new HttpError(400, `Dossier introuvable : ${body.root}`)
  }
  const appSettings = settings.loadSettings()
  const engine = body.engine ?? 'hector'
  if (!ENGINES.includes(engine)) throw new HttpError(400, 'Moteur inconnu (hector ou claude-code).')
  if (body.mode != null && !MODES.includes(body.mode)) throw new HttpError(400, 'Mode de permission inconnu.')
  const claude = engine === 'claude-code'
  if (!claude && body.providerId != null && !appSettings.providers.some((p) => p.id === body.providerId)) throw new HttpError(400, `Fournisseur introuvable : ${body.providerId}`)
  if (!claude && body.model != null && typeof body.model !== 'string') throw new HttpError(400, 'Modèle invalide.')
  const title = typeof body.title === 'string' && body.title.trim() ? body.title.trim().slice(0, 200) : DEFAULT_TITLE
  const reasoningPatch = reasoningFrom(body)
  // Espace de la session sans dossier : créé une fois la demande validée (pas d'espace orphelin).
  if (noFolder) root = scratch.createScratch(id)
  const session = dao.createSession({
    id,
    root,
    cwd: root,
    title,
    // Session Claude Code : ni fournisseur ni modèle d'HectorLLM, seulement un alias de Claude Code.
    providerId: claude ? null : body.providerId || appSettings.activeProviderId || null,
    model: claude ? claudeCodeModel(body.model) : body.model || appSettings.activeModel || null,
    mode: body.mode || appSettings.code?.defaultMode || 'default',
    engine,
    ...reasoningPatch,
  })
  // Dossiers récents (10 max, plus récent d'abord) ; jamais l'espace d'une session sans dossier.
  if (!noFolder) {
    const recent = (appSettings.code?.recentDirs || []).filter((d) => typeof d === 'string' && !samePath(d, root))
    settings.saveSettings({ code: { recentDirs: [root, ...recent].slice(0, 10) } })
  }
  return withBusy(session)
}

router.post('/sessions', ah(async (req, res) => {
  res.status(201).json(createSessionFrom(req.body))
}))

router.get('/sessions/:id', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const appSettings = settings.loadSettings()
  res.json({
    session: withBusy(session),
    messages: mods.sessions().listMessages(session.id),
    busy: runtime.isBusy(session.id),
    pending: runtime.pendingRequest(session.id),
    // Dernier seq diffusé : s'abonner avec since = busy ? 0 : seq ne perd aucun événement.
    seq: runtime.currentSeq(session.id),
    shells: shellList(session.id),
    tasks: taskList(session.id),
    crons: cronList(session.id),
    contextLength: await sessionContextLength(session, appSettings),
  })
}))

/** Modifie une session (route PATCH /sessions/:id et orchestrateur). Lève une HttpError. */
/** `reasoning` / `preserveThinking` d'un corps de requête, validés (HttpError 400). */
function reasoningFrom(body) {
  const out = {}
  try {
    if (body.reasoning !== undefined) out.reasoning = reasoningLib.validateLevel(body.reasoning)
    if (body.preserveThinking !== undefined) out.preserveThinking = reasoningLib.validatePreserve(body.preserveThinking)
  } catch (err) {
    throw new HttpError(400, err.message)
  }
  return out
}

function updateSessionFrom(sessionId, body) {
  const session = requireSession(sessionId)
  body = body || {}
  const appSettings = settings.loadSettings()
  const patch = {}
  if (body.title !== undefined) {
    if (typeof body.title !== 'string' || !body.title.trim()) throw new HttpError(400, 'Titre invalide.')
    patch.title = body.title.trim().slice(0, 200)
  }
  if (body.mode !== undefined) {
    if (!MODES.includes(body.mode)) throw new HttpError(400, 'Mode de permission inconnu.')
    patch.mode = body.mode
  }
  if (body.providerId !== undefined) {
    if (isClaudeCode(session)) throw new HttpError(400, 'Cette session utilise Claude Code : son fournisseur ne peut pas changer (créez une session Hector pour utiliser un autre modèle).')
    if (!appSettings.providers.some((p) => p.id === body.providerId)) throw new HttpError(400, `Fournisseur introuvable : ${body.providerId}`)
    patch.providerId = body.providerId
  }
  if (body.model !== undefined) {
    if (isClaudeCode(session)) patch.model = claudeCodeModel(body.model)
    else {
      if (body.model !== null && (typeof body.model !== 'string' || !body.model.trim())) throw new HttpError(400, 'Modèle invalide.')
      patch.model = body.model
    }
  }
  if (body.pinned !== undefined) {
    if (typeof body.pinned !== 'boolean') throw new HttpError(400, 'pinned doit être un booléen.')
    patch.pinned = body.pinned
  }
  // Niveau et conservation du raisonnement : appliqués dès le prochain appel du modèle.
  Object.assign(patch, reasoningFrom(body))
  if (body.dirs !== undefined) {
    if (!Array.isArray(body.dirs) || body.dirs.length > 20) throw new HttpError(400, 'Liste de dossiers invalide (20 au maximum).')
    const dirs = []
    for (const d of body.dirs) {
      const abs = typeof d === 'string' ? validDirectory(d, { cwd: session.root }) : null
      if (!abs) throw new HttpError(400, `Dossier introuvable : ${d}`)
      if (!samePath(abs, session.root) && !dirs.some((x) => samePath(x, abs))) dirs.push(abs)
    }
    patch.dirs = dirs
  }
  // Le prompt système décrit le modèle et les dossiers de travail : il est reconstruit
  // au prochain tour s'ils changent (le cache de préfixe est de toute façon perdu).
  const changed = (k) => patch[k] !== undefined && JSON.stringify(patch[k]) !== JSON.stringify(session[k])
  if (changed('providerId') || changed('model') || changed('dirs')) patch.systemPrompt = null
  const updated = Object.keys(patch).length ? mods.sessions().updateSession(session.id, patch) : session
  if (changed('mode')) runtime.emit(session.id, { type: 'mode', mode: patch.mode })
  // Tour en cours (spec §25) : le moteur applique le nouveau mode dès maintenant, y
  // compris à une demande de permission déjà affichée (close d'elle-même si le mode
  // l'autorise désormais). Sans tour, personne n'écoute.
  if (patch.mode !== undefined) modeBus.emitModeChange(session.id, patch.mode, 'user')
  if (changed('title')) runtime.emit(session.id, { type: 'title', title: patch.title })
  return withBusy(updated || mods.sessions().getSession(session.id))
}

router.patch('/sessions/:id', ah(async (req, res) => {
  res.json(updateSessionFrom(req.params.id, req.body))
}))

/** Fichiers de la session hors base : pages WebFetch, sorties d'outils, images collées enregistrées. */
function removeSessionFiles(sessionId) {
  if (!ID_RE.test(sessionId)) return
  // Espace d'une session sans dossier : il n'appartenait qu'à elle.
  const dirs = [[path.join(dataDir(), 'code-web'), sessionId], [scratch.scratchBase(), sessionId], [attachmentsRoot(), sessionId]]
  // Nom du dossier de sorties = identifiant tronqué à 80 car. (utils/code/output.js) :
  // au-delà, il pourrait être partagé avec une autre session.
  try { if (sessionId.length <= 80) dirs.push([mods.output().outputRoot(), sessionId]) } catch { /* output.js indisponible */ }
  for (const [root, name] of dirs) {
    const dir = path.join(root, name)
    // Nouvel essai si un programme y travaille encore (git, un shell qui se ferme) : Windows
    // refuse alors l'effacement.
    if (isInside(dir, root) && !samePath(dir, root)) fs.rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }, () => {})
  }
}

router.delete('/sessions/:id', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const force = req.query.force === '1' || req.query.force === 'true'
  if (runtime.isBusy(session.id)) {
    if (!force) throw new HttpError(409, 'Un tour est en cours dans cette session : interrompez-le d’abord.')
    runtime.interrupt(session.id)
    await runtime.waitIdle(session.id, 5000)
  }
  stopBtw(session.id)
  // cleanup() clôt aussi un tour démarré pendant l'attente : rien ne survit à la suppression.
  runtime.cleanup(session.id)
  try { mods.background().dispose(session.id) } catch { /* aucune tâche */ }
  try { mods.wake().forget(session.id) } catch { /* aucun réveil */ }
  try { require('../utils/code/scheduler').forget?.(session.id) } catch { /* aucune tâche planifiée */ }
  try { mods.engine().forgetAgents(session.id) } catch { /* aucun sous-agent */ }
  try { require('../utils/code/agentThreads').forget(session.id) } catch { /* aucun fil d'agent */ }
  try { mods.shell().disposeShellManager(session.id) } catch { /* aucun shell */ }
  try { mods.fileState().dropFileState(session.id) } catch { /* aucun état */ }
  // Navigateur de la session : onglets fermés, profil effacé (n° 24 des essais Qwen4).
  try { require('../utils/code/browser').forgetSession(session.id).catch(() => {}) } catch { /* navigateur absent */ }
  // Contrôle de l'ordinateur : accès aux applis et références de la session oubliés.
  try { require('../utils/code/computer').forgetSession(session.id) } catch { /* module absent */ }
  mods.sessions().deleteSession(session.id)
  removeSessionFiles(session.id)
  res.status(204).end()
}))

// ---------------------------------------------------------------------------
// Flux d'événements, réponses, interruption

router.get('/sessions/:id/events', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const raw = req.query.since ?? req.headers['last-event-id']
  const since = Number(raw)
  runtime.subscribe(session.id, res, Number.isFinite(since) ? since : 0)
}))

function validateResponse(kind, response) {
  if (!response || typeof response !== 'object' || Array.isArray(response)) return 'Réponse invalide.'
  if (kind === 'permission' && !['allow', 'deny'].includes(response.decision)) return 'Décision de permission invalide (allow ou deny).'
  if (kind === 'question' && (!response.answers || typeof response.answers !== 'object' || Array.isArray(response.answers))) return 'Réponses aux questions invalides.'
  if (kind === 'plan' && typeof response.approved !== 'boolean') return 'Réponse au plan invalide.'
  return null
}

router.post('/sessions/:id/respond', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const { requestId, response } = req.body || {}
  if (typeof requestId !== 'string' || !requestId) throw new HttpError(400, 'requestId requis.')
  const kind = runtime.getRun(session.id)?.pendingKind(requestId)
  if (!kind) throw new HttpError(404, 'Demande introuvable ou déjà traitée.')
  const invalid = validateResponse(kind, response)
  if (invalid) throw new HttpError(400, invalid)
  // Réponse donnée dans l'appli : l'utilisateur (gardé sur le bloc, n° 46).
  if (!runtime.respond(session.id, requestId, { ...response, by: 'user' })) throw new HttpError(404, 'Demande introuvable ou déjà traitée.')
  res.json({ ok: true })
}))

router.post('/sessions/:id/interrupt', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  res.json({ ok: true, interrupted: runtime.interrupt(session.id) })
}))

router.post('/sessions/:id/shells/:shellId/kill', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  let killed = false
  // Shell enregistré comme tâche : arrêt par le registre (statut et notification cohérents).
  try { killed = !!mods.background().peek(session.id)?.stop(req.params.shellId, { source: 'user' }) } catch { killed = false }
  if (!killed) {
    try { killed = mods.shell().getShellManager(session.id).kill(req.params.shellId) } catch { killed = false }
  }
  if (!killed) throw new HttpError(404, 'Shell introuvable ou déjà terminé.')
  res.json({ ok: true })
}))

// GET /sessions/:id/tasks : tâches en arrière-plan (la plus récente d'abord).
router.get('/sessions/:id/tasks', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  res.json({ tasks: taskList(session.id) })
}))

// GET /sessions/:id/tasks/:taskId : détail d'une tâche et fin de son fichier de sortie.
// Échanges entre agents (n° 50) : fil de chaque sous-agent (consigne, texte, appels,
// messages, rapports), enregistré par le moteur (utils/code/agentThreads.js).
router.get('/sessions/:id/agents', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  res.json({ agents: require('../utils/code/agentThreads').list(session.id) })
}))

router.get('/sessions/:id/agents/:agentId', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const thread = require('../utils/code/agentThreads').get(session.id, req.params.agentId)
  if (!thread) throw new HttpError(404, 'Agent introuvable.')
  res.json(thread)
}))

router.get('/sessions/:id/tasks/:taskId', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const reg = mods.background().peek(session.id)
  const entry = reg?.find(req.params.taskId)
  if (!entry) throw new HttpError(404, 'Tâche introuvable.')
  const view = reg.list().find((t) => t.id === entry.id)
  let output = ''
  try {
    if (entry.outputFile) {
      const size = fs.statSync(entry.outputFile).size
      const len = Math.min(size, 64 * 1024)
      const fd = fs.openSync(entry.outputFile, 'r')
      try {
        const buf = Buffer.alloc(len)
        fs.readSync(fd, buf, 0, len, size - len)
        output = (size > len ? '[…]\n' : '') + buf.toString('utf8')
      } finally { fs.closeSync(fd) }
    }
  } catch { output = '' }
  res.json({ task: view, output, result: entry.result ?? null })
}))

// POST /sessions/:id/tasks/:taskId/stop : arrêt demandé par l'utilisateur.
router.post('/sessions/:id/tasks/:taskId/stop', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const reg = mods.background().peek(session.id)
  if (!reg || !reg.stop(req.params.taskId, { source: 'user' })) throw new HttpError(404, 'Tâche introuvable ou déjà terminée.')
  res.json({ ok: true })
}))

// ---------------------------------------------------------------------------
// Tours

/**
 * Lance `work(run)` détaché de la requête ; clôt le tour avec son résultat.
 * `after` (facultatif) s'exécute une fois le tour clos (ex. titre automatique).
 */
function detach(run, { usesModel = false, work, after }) {
  if (usesModel) runtimeState.beginChat()
  ;(async () => {
    let result
    try {
      result = (await work(run)) || { status: 'completed' }
      if (run.signal.aborted && result.status === 'completed') result = { status: 'interrupted' }
    } catch (err) {
      if (isAbort(err, run.signal)) result = { status: 'interrupted' }
      else {
        console.error('[code] tour en échec :', err)
        result = { status: 'error', error: errorMessage(err) }
      }
    }
    run.finish(result)
    try { await after?.(result) } catch { /* facultatif */ }
  })()
    .catch((err) => console.error('[code] erreur de tour :', err))
    .finally(() => { if (usesModel) runtimeState.endChat() })
}

function userMessageEvent(run, message, assistantMessageId = null) {
  run.emit({ type: 'turn_start', turnId: run.id, userMessage: { attachments: [], ...message, role: 'user' }, assistantMessageId })
}

function startPromptTurn({ session, resolved, images, ids, appSettings, target }) {
  const provider = requireProvider(target)
  // Tour accepté : les images sans fichier sont enregistrées (pas de fichier orphelin
  // pour un tour refusé).
  saveImageFiles(session.id, images)
  const dao = mods.sessions()
  const text = typeof resolved.text === 'string' ? resolved.text : ''
  // Message d'un orchestrateur (MCP) : bulle distincte dans l'interface, auteur affiché.
  const kind = resolved.kind === 'command' ? 'command' : resolved.origin === 'orchestrator' ? 'orchestrator' : 'prompt'
  const author = kind === 'orchestrator' ? resolved.author || null : null
  const display = typeof resolved.display === 'string' ? resolved.display : text
  const isFirst = session.title === DEFAULT_TITLE &&
    !dao.listMessages(session.id).some((m) => m.role === 'user' && (m.kind === 'prompt' || m.kind === 'command' || m.kind === 'orchestrator'))
  // `takesMessages` : ce tour a une boucle de moteur, il peut recevoir un message poussé
  // par l'utilisateur en cours de route (POST /push).
  const run = runtime.startRun(session.id, { kind, takesMessages: true })
  if (!run) return null
  const { userMessageId, assistantMessageId } = ids
  const provisional = isFirst ? deriveTitle(display || text) || (images.length ? 'Image' : '') : ''
  // Le point d'entrée pilote le cycle du tour (turn_start / turn_end) : ceux que
  // le moteur émettrait seraient des doublons.
  const emit = (event) => {
    if (!event || event.type === 'turn_start' || event.type === 'turn_end') return
    run.emit(event)
  }
  // Titre donné par le modèle au premier message ; un titre choisi entre-temps par
  // l'utilisateur est gardé.
  const titleInput = { provider, text, settings: appSettings }
  let titled = !provisional
  // Le moteur a laissé partir le message : un hook UserPromptSubmit qui le bloque termine le
  // tour avant, et son texte ne doit alors pas partir au modèle pour être titré.
  let sent = false
  const applyTitle = (title) => {
    if (!title) return
    titled = true
    if (dao.getSession(session.id)?.title !== provisional) return
    dao.updateSession(session.id, { title })
    runtime.emit(session.id, { type: 'title', title })
  }
  // `opts.signal` (spec §25) : le moteur clôt lui-même une demande devenue sans objet
  // (ex. mode passé à « Sans permissions » pendant l'attente).
  const interact = {
    permission: (req, opts) => run.request('permission', req, opts),
    question: (req, opts) => run.request('question', req, opts),
    plan: (req, opts) => run.request('plan', req, opts),
  }
  detach(run, {
    usesModel: true,
    work: async () => {
      userMessageEvent(run, { id: userMessageId, kind, content: text, display, attachments: images, ...(author ? { author } : {}), createdAt: Date.now() }, assistantMessageId)
      if (provisional) {
        dao.updateSession(session.id, { title: provisional })
        run.emit({ type: 'title', title: provisional })
      }
      const r = await mods.engine().runTurn({
        sessionId: session.id,
        turnId: run.id,
        provider,
        settings: appSettings,
        input: { userMessageId, assistantMessageId, text, display, kind, images, ...(author ? { author } : {}), ...(resolved.origin ? { origin: resolved.origin } : {}), ...(Array.isArray(resolved.loadTools) ? { loadTools: resolved.loadTools } : {}) },
        signal: run.signal,
        emit,
        interact,
        takeMessages: () => run.takeMessages(),
        // Le titre d'abord, le premier message ensuite (utils/autoTitle.js).
        beforeModel: async () => {
          sent = true
          if (!titled) applyTitle(await titleBefore({ ...titleInput, signal: run.signal }))
        },
      })
      return { status: r?.status || 'completed', ...(r?.error ? { error: r.error } : {}) }
    },
    after: async (result) => {
      // Secours : pas de titre avant la réponse (image seule, modèle trop lent…), on le
      // redemande avec l'échange complet. Sans succès, le titre provisoire reste.
      if (titled || !sent || result.status !== 'completed') return
      const reply = dao.getMessage(session.id, assistantMessageId)
      const answer = stripThink(
        (Array.isArray(reply?.blocks) ? reply.blocks.filter((b) => b?.type === 'text').map((b) => b.text).join('\n') : '') || reply?.content || '',
      )
      applyTitle(await titleAfter({ ...titleInput, answer }))
    },
  })
  return run
}

/**
 * Tour autonome (wake.js) : notification de tâches en arrière-plan ou tâche planifiée, sans
 * message de l'utilisateur. { ok: true } s'il a démarré ; { busy } si la session est occupée ;
 * { skip } si la session ne s'y prête pas ; { error } sinon.
 */
function startAutonomousTurn(sessionId, input) {
  const dao = mods.sessions()
  const session = dao.getSession(sessionId)
  if (!session || isClaudeCode(session)) return { ok: false, skip: true }
  if (runtime.isBusy(sessionId)) return { ok: false, busy: true }
  const appSettings = settings.loadSettings()
  const target = targetOf(session, appSettings)
  let provider
  try {
    provider = requireProvider(target)
  } catch (err) {
    return { ok: false, error: errorMessage(err) }
  }
  const kind = input?.kind === 'scheduled' ? 'scheduled' : 'notification'
  const text = String(input?.text || '')
  if (!text.trim()) return { ok: false, skip: true }
  const display = String(input?.display || '')
  const run = runtime.startRun(sessionId, { kind, takesMessages: true })
  if (!run) return { ok: false, busy: true }
  const userMessageId = crypto.randomUUID()
  const assistantMessageId = crypto.randomUUID()
  const emit = (event) => {
    if (!event || event.type === 'turn_start' || event.type === 'turn_end') return
    run.emit(event)
  }
  const interact = {
    permission: (req, opts) => run.request('permission', req, opts),
    question: (req, opts) => run.request('question', req, opts),
    plan: (req, opts) => run.request('plan', req, opts),
  }
  detach(run, {
    usesModel: true,
    work: async () => {
      userMessageEvent(run, { id: userMessageId, kind, content: text, display, attachments: [], createdAt: Date.now() }, assistantMessageId)
      const r = await mods.engine().runTurn({
        sessionId, turnId: run.id, provider, settings: appSettings,
        input: { userMessageId, assistantMessageId, text, display, kind, images: [], ...(Array.isArray(input?.loadTools) ? { loadTools: input.loadTools } : {}) },
        signal: run.signal, emit, interact, takeMessages: () => run.takeMessages(),
      })
      return { status: r?.status || 'completed', ...(r?.error ? { error: r.error } : {}) }
    },
  })
  return { ok: true, turnId: run.id }
}

// Tâches planifiées (CronCreate, /loop) : rechargées depuis l'état des sessions au démarrage.
try {
  const scheduler = require('../utils/code/scheduler')
  if (typeof scheduler.init === 'function') scheduler.init()
} catch (err) {
  if (err.code !== 'MODULE_NOT_FOUND' || !String(err.message).includes('scheduler')) console.warn('[code] tâches planifiées indisponibles :', err.message)
}

// Réveil automatique : notifications (réglage code.autoWake) et tâches planifiées (code.cron).
try {
  mods.wake().setStarter(startAutonomousTurn, {
    canWake: (sessionId, kind) => {
      const session = mods.sessions().getSession(sessionId)
      if (!session || isClaudeCode(session)) return false
      const code = settings.loadSettings().code || {}
      return kind === 'scheduled' ? code.cron !== false : code.autoWake !== false
    },
  })
} catch (err) {
  console.warn('[code] réveil automatique indisponible :', err.message)
}

/**
 * Tour d'une session Claude Code : le binaire officiel fait le travail (utils/code/claudeCode).
 * Titre tiré du premier message, sans appel de modèle (rien n'est envoyé ailleurs).
 */
function startClaudeCodeTurn({ session, resolved, images, ids, appSettings }) {
  saveImageFiles(session.id, images)
  const dao = mods.sessions()
  const text = typeof resolved.text === 'string' ? resolved.text : ''
  const kind = resolved.kind === 'command' ? 'command' : 'prompt'
  const display = typeof resolved.display === 'string' ? resolved.display : text
  const isFirst = session.title === DEFAULT_TITLE &&
    !dao.listMessages(session.id).some((m) => m.role === 'user' && (m.kind === 'prompt' || m.kind === 'command'))
  const run = runtime.startRun(session.id, { kind })
  if (!run) return null
  const { userMessageId, assistantMessageId } = ids
  const title = isFirst ? deriveTitle(display || text) || (images.length ? 'Image' : '') : ''
  const emit = (event) => {
    if (!event || event.type === 'turn_start' || event.type === 'turn_end') return
    run.emit(event)
  }
  const interact = {
    permission: (req, opts) => run.request('permission', req, opts),
    question: (req, opts) => run.request('question', req, opts),
    plan: (req, opts) => run.request('plan', req, opts),
  }
  detach(run, {
    work: async () => {
      userMessageEvent(run, { id: userMessageId, kind, content: text, display, attachments: images, createdAt: Date.now() }, assistantMessageId)
      if (title) {
        dao.updateSession(session.id, { title })
        run.emit({ type: 'title', title })
      }
      const r = await mods.claudeCode().runClaudeCodeTurn({
        sessionId: session.id,
        turnId: run.id,
        settings: appSettings,
        input: { userMessageId, assistantMessageId, text, display, kind, images },
        signal: run.signal,
        emit,
        interact,
      })
      return { status: r?.status || 'completed', ...(r?.error ? { error: r.error } : {}) }
    },
  })
  return run
}

// Commandes d'Hector remplacées par celles de Claude Code dans une session Claude Code.
const CLAUDE_CODE_OWN = new Set(['init', 'review', 'security-review', 'compact'])

/**
 * Saisie d'une session Claude Code : /compact, /init, /review… et toute commande inconnue
 * d'Hector (commandes et skills de Claude Code, .claude/commands) partent telles quelles.
 */
function forClaudeCode(text, resolved, root = null) {
  const raw = String(text || '').trim()
  const name = /^\/(\S+)/.exec(raw)?.[1]?.toLowerCase()
  const forward = { type: 'prompt', text: raw, display: raw, kind: 'command' }
  if (resolved.type === 'compact') return forward
  if (resolved.type === 'error' && raw.startsWith('/')) return forward
  if (resolved.type === 'prompt' && resolved.kind === 'command' && name && CLAUDE_CODE_OWN.has(name)) return forward
  // Skill de Claude Code (.claude/skills) : Claude Code le charge lui-même (avec ses
  // commandes « !` » et ses réglages) ; les skills .hector et de l'utilisateur restent développés ici.
  if (resolved.type === 'prompt' && resolved.kind === 'command' && name && root) {
    try {
      const skill = require('../utils/code/skills').getSkill(name, root)
      if (skill && skill.origin === '.claude') return forward
    } catch { /* skills indisponibles */ }
  }
  return resolved
}

/**
 * Sortie en direct d'une commande « ! » : 4 émissions par seconde au plus, volume
 * borné (une commande bavarde ne doit remplir ni la mémoire ni le tampon de rejeu).
 * `tail()` garde la fin de la sortie, repli si la commande échoue.
 */
function liveOutput(send) {
  let pending = ''
  let tail = ''
  let sent = 0
  let capped = false
  let last = 0
  let timer = null
  const flush = () => {
    clearTimeout(timer)
    timer = null
    if (!pending) return
    const chunk = pending
    pending = ''
    last = Date.now()
    send(chunk)
  }
  return {
    push(chunk) {
      const piece = String(chunk ?? '')
      if (!piece) return
      tail = (tail + piece).slice(-MAX_OUTPUT)
      if (capped) return
      let text = piece
      if (sent + text.length > LIVE_OUTPUT_MAX) {
        text = `${text.slice(0, LIVE_OUTPUT_MAX - sent)}\n[... live output truncated ...]\n`
        capped = true
      }
      sent += text.length
      pending += text
      const wait = 250 - (Date.now() - last)
      if (wait <= 0) flush()
      else if (!timer) timer = setTimeout(flush, wait)
    },
    flush,
    tail: () => tail,
  }
}

/** Commande « !cmd » : exécutée directement dans le cwd de la session, sans le modèle. */
function startBashTurn({ session, command, ids, appSettings }) {
  const shellMod = mods.shell()
  const shellInfo = shellMod.detectShells()
  const shell = shellInfo.bash ? 'bash' : (isWin && shellInfo.powershell ? 'powershell' : null)
  if (!shell) throw new HttpError(400, 'Aucun shell disponible (Git Bash ou PowerShell).')
  const run = runtime.startRun(session.id, { kind: 'bash' })
  if (!run) return null
  const dao = mods.sessions()
  const dirs = [session.root, ...(session.dirs || [])]
  const cwd = validDirectory(session.cwd) && isInsideAny(session.cwd, dirs) ? session.cwd : session.root
  const timeoutMs = Math.min(appSettings.code?.bashTimeoutMs || 120000, 600000)
  const { userMessageId } = ids
  const toolId = `bash_${crypto.randomUUID()}`
  const block = {
    type: 'tool',
    id: toolId,
    name: shell === 'bash' ? 'Bash' : 'PowerShell',
    label: 'Commande',
    input: { command },
    status: 'running',
    preview: { type: 'command', shell, command, description: null, danger: null },
    startedAt: Date.now(),
  }
  const input = `<bash-input>${command}</bash-input>`

  detach(run, {
    work: async () => {
      const message = dao.addMessage({ id: userMessageId, sessionId: session.id, role: 'user', kind: 'bash', content: input, display: `!${command}`, blocks: [block] })
      userMessageEvent(run, { id: userMessageId, kind: 'bash', content: input, display: `!${command}`, blocks: [block], createdAt: message?.createdAt || Date.now() })
      run.emit({ type: 'tool_start', messageId: userMessageId, block })
      const live = liveOutput((chunk) => run.emit({ type: 'tool_progress', id: toolId, output: chunk }))
      let result
      let failure = null
      try {
        result = await shellMod.runCommand({ command, shell, cwd, timeoutMs, signal: run.signal, onOutput: live.push })
      } catch (err) {
        if (isAbort(err, run.signal)) result = { output: live.tail(), exitCode: null, timedOut: false, interrupted: true, newCwd: null }
        else failure = err
      }
      live.flush()
      const interrupted = !failure && (!!result.interrupted || run.signal.aborted)
      let output = failure ? '' : String(result.output ?? live.tail()).replace(/\s+$/, '')
      // cwd : suit le shell tant qu'il reste dans les dossiers de travail.
      let nextCwd = cwd
      if (result?.newCwd) {
        let resolvedCwd = null
        try { resolvedCwd = normalizeInputPath(result.newCwd, { cwd }) } catch { /* ignoré */ }
        if (resolvedCwd && isInsideAny(resolvedCwd, dirs)) nextCwd = resolvedCwd
        else if (resolvedCwd) {
          nextCwd = session.root
          output += `${output ? '\n' : ''}Shell cwd was reset to ${session.root}`
        }
      }
      if (!samePath(nextCwd, session.cwd)) {
        dao.updateSession(session.id, { cwd: nextCwd })
        run.emit({ type: 'cwd', cwd: nextCwd })
      }
      let modelOutput
      if (failure) modelOutput = `Failed to run the command: ${errorMessage(failure)}`
      else {
        // Sortie longue : texte complet sauvegardé, début + fin gardés pour le modèle.
        try { modelOutput = mods.output().truncateForModel(output, { sessionId: session.id, id: toolId, direction: 'both' }).text } catch { modelOutput = truncateOutput(output) }
        if (!modelOutput) modelOutput = '(no output)'
        if (result.timedOut) modelOutput += `\n\nCommand timed out after ${Math.round(timeoutMs / 1000)}s and was killed.`
        else if (interrupted) modelOutput += '\n\n[Command interrupted by user]'
        else if (result.exitCode != null && result.exitCode !== 0) modelOutput += `\n\nExit code: ${result.exitCode}`
      }
      const status = interrupted ? 'cancelled' : (!failure && result.exitCode === 0 ? 'success' : 'error')
      const finishedAt = Date.now()
      const display = {
        command, description: null, output: modelOutput, exitCode: failure ? null : result.exitCode ?? null,
        timedOut: !failure && !!result.timedOut, interrupted, background: null, cwd: nextCwd,
      }
      const extra = failure ? { error: errorMessage(failure) } : {}
      const finalBlock = { ...block, status, output: modelOutput.slice(0, 20000), display, finishedAt, ...extra }
      dao.updateMessage(session.id, userMessageId, { content: `${input}\n<bash-stdout>${modelOutput}</bash-stdout>`, blocks: [finalBlock] })
      run.emit({ type: 'tool_end', messageId: userMessageId, id: toolId, status, output: modelOutput.slice(0, 20000), display, finishedAt, ...extra })
      return { status: interrupted ? 'interrupted' : 'completed' }
    },
  })
  return run
}

function isFile(p) {
  try { return fs.statSync(p).isFile() } catch { return false }
}

// ---------------------------------------------------------------------------
// Fichiers mémoire (HECTOR.md)

/**
 * Texte d'un fichier mémoire et son encodage : UTF-8 (BOM facultatif) ou UTF-16 avec
 * BOM — ce qu'écrivent `>` et Out-File de Windows PowerShell 5.1.
 */
function decodeMemory(buf) {
  const even = (start) => start + ((buf.length - start) & ~1)
  if (buf[0] === 0xff && buf[1] === 0xfe) return { text: buf.subarray(2, even(2)).toString('utf16le'), encoding: 'utf16le' }
  if (buf[0] === 0xfe && buf[1] === 0xff) return { text: Buffer.from(buf.subarray(2, even(2))).swap16().toString('utf16le'), encoding: 'utf16le' }
  if (buf[0] === 0xef && buf[1] === 0xbb && buf[2] === 0xbf) return { text: buf.subarray(3).toString('utf8'), encoding: 'utf8bom' }
  return { text: buf.toString('utf8'), encoding: 'utf8' }
}

function encodeMemory(text, encoding) {
  if (encoding === 'utf16le') return Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(text, 'utf16le')])
  return Buffer.from((encoding === 'utf8bom' ? '﻿' : '') + text, 'utf8')
}

function realPathOf(p) {
  try { return fs.realpathSync.native(p) } catch { return null }
}

/**
 * Le fichier mémoire (ou, s'il n'existe pas encore, son dossier) reste-t-il dans `jail`
 * une fois les liens résolus ? Même règle que prompt.loadMemoryFiles : un lien qui sort
 * du dossier n'est suivi que vers un fichier Markdown. Un lien cassé est refusé (écrire
 * à travers créerait sa cible, n'importe où).
 */
function memoryConfined(file, jail) {
  let link = false
  try { link = fs.lstatSync(file).isSymbolicLink() } catch { /* absent */ }
  let real = realPathOf(file)
  if (!real) {
    if (link) return false
    const dir = realPathOf(path.dirname(file))
    if (!dir) return true // dossier à créer sous le chemin littéral, déjà validé
    real = path.join(dir, path.basename(file))
  }
  return isInside(real, realPathOf(jail) || jail) || /\.md$/i.test(real)
}

// Mémoires d'autres agents, chargées seulement en l'absence de HECTOR.md au même niveau.
const COMPAT_MEMORY = ['CLAUDE.md', '.claude/CLAUDE.md', 'AGENTS.md']

/** HECTOR.md du projet qui reçoit les notes « # » (existant, sinon <root>/HECTOR.md). */
function memoryNoteFile(root) {
  try {
    const p = mods.prompt().memoryPaths(root)?.project
    if (p) return p
  } catch { /* prompt.js indisponible */ }
  const candidates = [path.join(root, 'HECTOR.md'), path.join(root, '.hector', 'HECTOR.md')]
  return candidates.find(isFile) || candidates[0]
}

/** CLAUDE.md du projet (existant, sinon <root>/CLAUDE.md) : mémoire lue par Claude Code. */
function claudeMemoryFile(root) {
  const candidates = [path.join(root, 'CLAUDE.md'), path.join(root, '.claude', 'CLAUDE.md')]
  return candidates.find(isFile) || candidates[0]
}

/**
 * Ajoute « - note » sous « ## Notes » du fichier mémoire du projet (créé au besoin) :
 * HECTOR.md, ou CLAUDE.md pour une session Claude Code (`claude`).
 */
function appendMemoryNote(root, note, { claude = false } = {}) {
  const file = claude ? claudeMemoryFile(root) : memoryNoteFile(root)
  if (!memoryConfined(file, root)) throw new Error(`${displayPath(file, root)} est un lien vers un fichier hors du projet : note non enregistrée.`)
  let text = ''
  let encoding = 'utf8'
  try {
    ;({ text, encoding } = decodeMemory(fs.readFileSync(file)))
  } catch (err) {
    if (err.code !== 'ENOENT') throw err
    // Créer HECTOR.md masquerait CLAUDE.md / AGENTS.md : on les importe pour les garder en contexte.
    const imports = claude ? [] : COMPAT_MEMORY.filter((rel) => isFile(path.join(root, rel))).map((rel) => `@${rel}`)
    if (imports.length) text = `${imports.join('\n')}\n`
    fs.mkdirSync(path.dirname(file), { recursive: true })
  }
  const eol = /\r\n/.test(text) ? '\r\n' : '\n'
  const lines = text ? text.split(/\r?\n/) : []
  const item = `- ${note}`
  const heading = lines.findIndex((l) => /^##\s+notes\s*$/i.test(l.trim()))
  if (heading === -1) {
    while (lines.length && !lines[lines.length - 1].trim()) lines.pop()
    if (lines.length) lines.push('')
    lines.push('## Notes', '', item)
  } else {
    let end = lines.length
    for (let i = heading + 1; i < lines.length; i++) {
      if (/^#{1,2}\s/.test(lines[i])) { end = i; break }
    }
    let at = end
    while (at > heading + 1 && !lines[at - 1].trim()) at--
    lines.splice(at, 0, ...(at === heading + 1 ? ['', item] : [item]))
    // Une ligne vide avant le titre suivant, s'il y en a un.
    const next = at + (at === heading + 1 ? 2 : 1)
    if (next < lines.length && lines[next].trim()) lines.splice(next, 0, '')
  }
  if (lines[lines.length - 1] !== '') lines.push('')
  fs.writeFileSync(file, encodeMemory(lines.join(eol), encoding))
  return file
}

function startMemoryTurn({ session, note, ids }) {
  const clean = String(note || '').replace(/\s*[\r\n]+\s*/g, ' ').trim()
  if (!clean) throw new HttpError(400, 'Note vide : écrivez « # » suivi de la note à retenir.')
  const run = runtime.startRun(session.id, { kind: 'memory' })
  if (!run) return null
  const dao = mods.sessions()
  const { userMessageId } = ids
  detach(run, {
    work: async () => {
      const message = dao.addMessage({ id: userMessageId, sessionId: session.id, role: 'user', kind: 'memory', content: clean, display: `#${clean}` })
      userMessageEvent(run, { id: userMessageId, kind: 'memory', content: clean, display: `#${clean}`, createdAt: message?.createdAt || Date.now() })
      const file = appendMemoryNote(session.root, clean, { claude: isClaudeCode(session) })
      run.emit({ type: 'notice', level: 'info', text: `Note ajoutée à ${displayPath(file, session.root)} (section « Notes ») : elle sera chargée au démarrage des prochaines sessions.` })
      return { status: 'completed' }
    },
  })
  return run
}

/** /compact : résumé du contexte par le modèle, puis message system/compact. */
function startCompactTurn({ session, resolved, ids, target, contextLength }) {
  const provider = requireProvider(target)
  const dao = mods.sessions()
  const history = dao.buildModelHistory(session.id)
  if (!history.length) throw new HttpError(400, 'Rien à compacter : la session ne contient encore aucun échange.')
  const run = runtime.startRun(session.id, { kind: 'compact' })
  if (!run) return null
  const instructions = typeof resolved.instructions === 'string' ? resolved.instructions.trim() : ''
  const display = instructions ? `/compact ${instructions}` : '/compact'
  const { userMessageId } = ids
  detach(run, {
    usesModel: true,
    work: async () => {
      // Message de commande conservé pour la transcription (et le rewind) ; il précède
      // le résumé, donc n'entre plus dans le contexte du modèle.
      const message = dao.addMessage({ id: userMessageId, sessionId: session.id, role: 'user', kind: 'command', content: display, display })
      userMessageEvent(run, { id: userMessageId, kind: 'command', content: display, display, createdAt: message?.createdAt || Date.now() })
      try {
        const context = mods.context()
        let check = null
        const summary = String(await context.compact({
          provider, history, instructions, signal: run.signal, contextLength, options: inferenceOptions(settings.loadSettings()),
          // Avancement (rapport de l'orchestrateur, n° 53) et trace du contrôle des valeurs.
          onProgress: (p) => run.emit({ type: 'compact_progress', ...p }),
          onCheck: (c) => { check = c },
        }) || '').trim()
        run.signal.throwIfAborted()
        if (!summary) throw new Error('Le modèle a renvoyé un résumé vide.')
        const compactMessage = dao.addMessage({ id: crypto.randomUUID(), sessionId: session.id, role: 'system', kind: 'compact', content: summary })
        run.emit({ type: 'compact', message: { id: compactMessage.id, role: 'system', kind: 'compact', content: summary, createdAt: compactMessage.createdAt }, auto: false })
        const checked = context.checkNotice(check)
        if (checked) {
          try { dao.addMessage({ id: crypto.randomUUID(), sessionId: session.id, role: 'system', kind: 'notice', content: checked }) } catch { /* facultatif */ }
          run.emit({ type: 'notice', level: 'info', text: checked })
        }
        let estimate = null
        try {
          estimate = context.estimateTokens([
            ...(session.systemPrompt ? [{ role: 'system', content: session.systemPrompt }] : []),
            { role: 'user', content: context.compactWrapper(summary) },
          ])
        } catch { /* estimation facultative */ }
        if (Number.isFinite(estimate)) {
          dao.updateSession(session.id, { tokenCount: Math.round(estimate) })
          run.emit({ type: 'usage', promptTokens: Math.round(estimate), completionTokens: 0, totalTokens: Math.round(estimate), contextLength })
        }
        return { status: 'completed' }
      } catch (err) {
        // Échec ou interruption : la commande ne doit pas rester dans le contexte.
        try { dao.deleteMessagesFrom(session.id, userMessageId, { inclusive: true }) } catch { /* noop */ }
        throw err
      }
    },
  })
  return run
}

function messageIds(body) {
  const ids = {}
  for (const key of ['userMessageId', 'assistantMessageId']) {
    const v = body[key]
    if (v != null && (typeof v !== 'string' || !ID_RE.test(v))) throw new HttpError(400, `${key} invalide.`)
    ids[key] = v || crypto.randomUUID()
  }
  if (ids.userMessageId === ids.assistantMessageId) throw new HttpError(400, 'Les identifiants de messages doivent être distincts.')
  return ids
}

const busyError = () => new HttpError(409, 'Un tour est déjà en cours dans cette session.')

const ORIGINS = ['user', 'orchestrator']

/**
 * /clear : vide l'historique et le contexte de la session, qui reste ouverte (même dossier,
 * même modèle, mêmes règles de permission). Messages et points de retour arrière supprimés,
 * liste de tâches, prompt système (fichiers mémoire relus au message suivant), outils
 * différés chargés, notifications en attente et conversation Claude Code reprise oubliés.
 * Les commandes et sous-agents en arrière-plan continuent.
 */
async function clearSession(session) {
  if (runtime.isBusy(session.id)) throw busyError()
  const dao = mods.sessions()
  dao.clearMessages(session.id)
  dao.updateSession(session.id, { title: DEFAULT_TITLE, todos: [], systemPrompt: null, tokenCount: 0, externalSessionId: null, externalResumeAt: null })
  try { dao.updateSessionState(session.id, { loadedTools: null }) } catch { /* état facultatif */ }
  try { mods.fileState().dropFileState(session.id) } catch { /* aucun état */ }
  try { mods.wake().cancelPrompts(session.id) } catch { /* aucun réveil */ }
  try { mods.background().peek(session.id)?.drain() } catch { /* aucune tâche */ }
  // Questions à côté : elles portaient sur la conversation effacée.
  try { stopBtw(session.id); mods.btw().clear(session.id) } catch { /* aucune */ }
  runtime.clearBuffer(session.id)
  let contextLength = null
  try { contextLength = await sessionContextLength(dao.getSession(session.id), settings.loadSettings()) } catch { /* inconnue */ }
  runtime.emit(session.id, { type: 'cleared' })
  runtime.emit(session.id, { type: 'title', title: DEFAULT_TITLE })
  runtime.emit(session.id, { type: 'usage', promptTokens: 0, completionTokens: 0, totalTokens: 0, contextLength })
  return { type: 'cleared' }
}

/**
 * Démarre un tour à partir d'un corps de requête (route POST /sessions/:id/turn et
 * orchestrateur). Renvoie { type: 'info', markdown } pour une commande d'information,
 * sinon { type, turnId, userMessageId, assistantMessageId }. Lève une HttpError.
 */
async function startTurnFrom(sessionId, body) {
  const session = requireSession(sessionId)
  body = body || {}
  const origin = body.origin ?? 'user'
  if (!ORIGINS.includes(origin)) throw new HttpError(400, 'Origine du message inconnue (user ou orchestrator).')
  if (body.author != null && (typeof body.author !== 'string' || body.author.length > 60)) throw new HttpError(400, 'Auteur invalide (60 caractères au plus).')
  const author = origin === 'orchestrator' ? (typeof body.author === 'string' && body.author.trim() ? body.author.trim() : 'Orchestrateur') : null
  const text = typeof body.text === 'string' ? body.text : ''
  if (body.text != null && typeof body.text !== 'string') throw new HttpError(400, 'text doit être une chaîne.')
  if (text.length > MAX_TEXT) throw new HttpError(400, 'Message trop long.')
  const images = normalizeImages(body.images)
  if (!text.trim() && !images.length) throw new HttpError(400, 'Message vide.')
  const ids = messageIds(body)
  const dao = mods.sessions()
  for (const id of [ids.userMessageId, ids.assistantMessageId]) {
    if (dao.getMessage(session.id, id)) throw new HttpError(409, 'Identifiant de message déjà utilisé.')
  }
  // Commandes d'information (/help, /status…) permises pendant un tour ; le reste non.
  if (runtime.isBusy(session.id) && !text.trimStart().startsWith('/')) throw busyError()

  const appSettings = settings.loadSettings()
  const claude = isClaudeCode(session)
  const target = claude ? { providerId: null, cfg: null, model: session.model } : targetOf(session, appSettings)
  const contextLength = await sessionContextLength(session, appSettings)
  let resolved
  if (!text.trim()) resolved = { type: 'prompt', text: '', display: '', kind: 'prompt' }
  else {
    resolved = await mods.commands().resolveInput(text, {
      root: session.root,
      session,
      settings: appSettings,
      contextLength,
      shells: shellList(session.id),
      info: {
        ...infoPayload(appSettings),
        shellInfo: detectShells(),
        providerId: target.providerId,
        providerLabel: claude ? 'Claude Code (abonnement)' : target.cfg?.label || target.providerId,
        model: claude ? target.model || 'modèle du compte' : target.model,
        contextLength,
        usage: runtime.lastUsage(session.id) || { promptTokens: session.tokenCount || 0 },
        messageCount: dao.listMessages(session.id).length,
        busy: runtime.isBusy(session.id),
      },
    })
  }
  if (!resolved || typeof resolved !== 'object') throw new HttpError(400, 'Saisie non reconnue.')
  if (claude) resolved = forClaudeCode(text, resolved, session.root)
  if (origin === 'orchestrator') {
    // Un orchestrateur n'exécute rien lui-même : « ! » (commande passée telle quelle au shell,
    // sans modèle ni permission) lui est refusé.
    // « ! » passe sans aucun contrôle (ni mode, ni classifieur) : refusé à un orchestrateur. Ses
    // commandes passent par le modèle, jugées comme toute commande (n° 61).
    if (resolved.type === 'bash') throw new HttpError(403, 'Un orchestrateur ne peut pas lancer de commande « ! » (elle passerait sans aucun contrôle) : envoyez-la comme une demande, le modèle la lancera avec son shell, jugée comme toute commande.')
    // `origin` marque le tour pour les permissions (exécutions refusées, mode plafonné au
    // mode Auto) ; `author` n'est affiché que sur une demande ordinaire.
    resolved = { ...resolved, origin, ...(resolved.type === 'prompt' && resolved.kind !== 'command' ? { author } : {}) }
  }

  if (resolved.type === 'info') {
    const markdown = String(resolved.markdown || '')
    runtime.emit(session.id, { type: 'notice', level: 'info', text: markdown, markdown: true })
    return { type: 'info', markdown }
  }
  if (resolved.type === 'client') {
    throw new HttpError(400, 'Cette commande est gérée par l’interface.', { action: resolved.action, args: resolved.args ?? null })
  }
  if (resolved.type === 'error') throw new HttpError(400, String(resolved.message || 'Commande invalide.'))
  if (runtime.isBusy(session.id)) throw busyError()
  if (resolved.type === 'clear') return clearSession(session)
  // Mentions « @ » (sessions, conversations, dossiers, fichiers hors projet, applications,
  // fenêtres) : contexte ajouté au texte envoyé au modèle ; la transcription montre le texte tapé.
  if (resolved.type === 'prompt' && Array.isArray(body.mentions) && body.mentions.length) {
    const m = await require('../utils/mentions').expand(body.mentions, { mode: 'code', root: session.root })
    if (m.text) {
      const shown = typeof resolved.display === 'string' && resolved.display ? resolved.display : resolved.text
      resolved = { ...resolved, text: `${resolved.text}\n\n${m.text}`, display: shown }
    }
    for (const img of m.images) {
      if (images.length < MAX_IMAGES) images.push({ name: img.name, type: img.type, dataUrl: img.dataUrl, ...(img.path ? { path: img.path } : {}) })
    }
  }

  let run
  switch (resolved.type) {
    case 'prompt':
      run = claude
        ? startClaudeCodeTurn({ session, resolved, images, ids, appSettings })
        : startPromptTurn({ session, resolved, images, ids, appSettings, target })
      break
    case 'bash':
      if (typeof resolved.command !== 'string' || !resolved.command.trim()) throw new HttpError(400, 'Commande vide : écrivez « ! » suivi de la commande à exécuter.')
      run = startBashTurn({ session, command: resolved.command.trim(), ids, appSettings })
      break
    case 'memory':
      run = startMemoryTurn({ session, note: resolved.note, ids })
      break
    case 'compact':
      run = startCompactTurn({ session, resolved, ids, target, contextLength })
      break
    default:
      throw new HttpError(400, `Type de saisie inconnu : ${resolved.type}`)
  }
  if (!run) throw busyError()
  return {
    type: resolved.type,
    turnId: run.id,
    userMessageId: ids.userMessageId,
    assistantMessageId: resolved.type === 'prompt' ? ids.assistantMessageId : null,
  }
}

// POST /sessions/:id/turn { text, images?, userMessageId?, assistantMessageId?, origin?, author? }
router.post('/sessions/:id/turn', ah(async (req, res) => {
  const result = await startTurnFrom(req.params.id, req.body)
  if (result.type === 'info' || result.type === 'cleared') return res.json(result)
  res.status(202).json(result)
}))

// --- Questions à côté (« /btw », utils/code/btw.js) ------------------------------------------
// Une question sur la session, posée même pendant un tour, sans l'interrompre et sans rien
// ajouter à sa conversation : le modèle de la session voit l'historique (et les échanges à
// côté précédents) mais n'a aucun outil. Une question à la fois par session.

/** Questions en cours : session → AbortController. */
const btwRuns = new Map()

function stopBtw(sessionId) {
  const run = btwRuns.get(sessionId)
  if (run) run.abort(new Error('Question à côté arrêtée.'))
}

// GET /sessions/:id/btw → { exchanges: [{ id, question, answer, createdAt }], running }
router.get('/sessions/:id/btw', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  res.json({ exchanges: mods.btw().list(session.id), running: btwRuns.has(session.id) })
}))

// DELETE /sessions/:id/btw → { cleared } (la question en cours est arrêtée)
router.delete('/sessions/:id/btw', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  stopBtw(session.id)
  res.json({ cleared: mods.btw().clear(session.id) })
}))

// POST /sessions/:id/btw { question } → flux SSE :
//   { type: 'start', id, question, createdAt, busy } puis { type: 'token', text }…, puis
//   { type: 'done', exchange } (échange enregistré) ou { type: 'error', message }.
// Fermer le flux arrête la question (rien n'est enregistré).
router.post('/sessions/:id/btw', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const btw = mods.btw()
  const question = typeof req.body?.question === 'string' ? req.body.question.trim() : ''
  if (!question) throw new HttpError(400, 'Question vide : écrivez « /btw » suivi de votre question.')
  if (question.length > btw.MAX_QUESTION) throw new HttpError(400, 'Question trop longue.')
  if (isClaudeCode(session)) throw new HttpError(400, 'Les questions à côté ne sont pas encore disponibles pour les sessions Claude Code.')
  if (btwRuns.has(session.id)) throw new HttpError(409, 'Une question à côté est déjà en cours dans cette session : attendez sa réponse ou arrêtez-la.')
  const appSettings = settings.loadSettings()
  const target = targetOf(session, appSettings)
  const provider = requireProvider(target)
  const contextLength = await sessionContextLength(session, appSettings)
  const dao = mods.sessions()
  const busy = runtime.isBusy(session.id)
  const { messages, trimmed } = btw.buildMessages({
    systemPrompt: session.systemPrompt || `You are Hector Code, the coding agent of HectorLLM, running on a local model (${target.model || 'unknown'}). You help the user with software engineering tasks in their project.`,
    history: dao.buildModelHistory(session.id),
    exchanges: btw.list(session.id),
    question,
    busy,
    contextLength,
  })
  // Paramètres d'inférence et raisonnement : ceux de la session (rien d'imposé par défaut).
  const code = { ...codeDefaults(), ...(appSettings.code || {}) }
  const options = inferenceOptions(appSettings, { temperature: code.temperature })
  if (session.reasoning && session.reasoning !== 'default') options.reasoning = session.reasoning
  if (session.preserveThinking && session.preserveThinking !== 'turn') options.preserveThinking = session.preserveThinking

  const abort = new AbortController()
  btwRuns.set(session.id, abort)
  res.writeHead(200, { 'Content-Type': 'text/event-stream; charset=utf-8', 'Cache-Control': 'no-cache', Connection: 'keep-alive', 'X-Accel-Buffering': 'no' })
  res.flushHeaders?.()
  res.socket?.setNoDelay?.(true)
  const send = (event) => {
    if (res.writableEnded || res.destroyed) return
    try { res.write(`data: ${JSON.stringify(event)}\n\n`) } catch { /* client parti */ }
  }
  // Client parti (panneau fermé, « Arrêter ») : la question s'arrête.
  res.on('close', () => { if (!res.writableEnded) abort.abort(new Error('Question à côté arrêtée.')) })
  // Battement : le modèle peut rester muet longtemps (il lit la session, ou son serveur
  // répond d'abord au tour en cours).
  const ping = setInterval(() => {
    if (res.writableEnded || res.destroyed) return
    try { res.write(': ping\n\n') } catch { /* client parti */ }
  }, 15000)
  ping.unref?.()
  const id = crypto.randomUUID()
  const createdAt = Date.now()
  send({ type: 'start', id, question, createdAt, busy, ...(trimmed ? { trimmed } : {}) })
  // Jetons regroupés (~30 envois par seconde au plus).
  let pending = ''
  let timer = null
  const flush = () => {
    timer = null
    if (pending) send({ type: 'token', text: pending })
    pending = ''
  }
  try {
    const answer = await btw.ask({
      provider, messages, options, signal: abort.signal,
      onToken: (t) => {
        pending += t
        if (!timer) timer = setTimeout(flush, 33)
      },
    })
    clearTimeout(timer)
    flush()
    let exchange = { id, question, answer, createdAt }
    // Session supprimée pendant la réponse : rien à enregistrer.
    try { exchange = btw.add({ sessionId: session.id, question, answer, id, createdAt }) } catch { /* session disparue */ }
    send({ type: 'done', exchange })
  } catch (err) {
    clearTimeout(timer)
    flush()
    send({ type: 'error', message: abort.signal.aborted ? 'Question arrêtée.' : errorMessage(err) })
  } finally {
    clearInterval(ping)
    if (btwRuns.get(session.id) === abort) btwRuns.delete(session.id)
    res.end()
  }
}))

/**
 * Message poussé dans le tour en cours (« Envoyer maintenant » : le message en file ne
 * laisse pas le tour finir). Le serveur ne tient qu'un tour par session : le message est
 * remis au modèle avant son prochain appel, prend sa place dans la transcription, et la
 * suite du tour s'écrit dans un nouveau message assistant. Un tour qui s'achève avant de
 * l'avoir livré le renvoie comme une demande ordinaire (voir l'abonné de fin de tour).
 * 409 avec `data.idle` : aucun tour n'accepte de message, l'appelant envoie normalement.
 */
async function pushMessageInto(sessionId, body) {
  const session = requireSession(sessionId)
  body = body || {}
  const text = typeof body.text === 'string' ? body.text : ''
  if (body.text != null && typeof body.text !== 'string') throw new HttpError(400, 'text doit être une chaîne.')
  if (text.length > MAX_TEXT) throw new HttpError(400, 'Message trop long.')
  const images = normalizeImages(body.images)
  if (!text.trim() && !images.length) throw new HttpError(400, 'Message vide.')
  // Commandes, « ! » et « # » ouvrent leur propre tour : elles attendent la fin de celui-ci.
  if (/^[/!#]/.test(text.trimStart())) throw new HttpError(400, 'Une commande ne peut pas être poussée dans un tour en cours : elle part à la fin du tour.')
  const run = runtime.getRun(session.id)
  if (!run) throw new HttpError(409, 'Aucun tour en cours : envoyez le message normalement.', { idle: true })
  if (!run.takesMessages) throw new HttpError(409, 'Ce tour n’accepte pas de message : il part à la fin du tour.', { idle: false })
  // Mentions « @ » : même traitement que pour un tour (contexte ajouté au texte du modèle,
  // la transcription montre le texte tapé).
  let content = text
  if (Array.isArray(body.mentions) && body.mentions.length) {
    const m = await require('../utils/mentions').expand(body.mentions, { mode: 'code', root: session.root })
    if (m.text) content = `${text}\n\n${m.text}`
    for (const img of m.images) {
      if (images.length < MAX_IMAGES) images.push({ name: img.name, type: img.type, dataUrl: img.dataUrl, ...(img.path ? { path: img.path } : {}) })
    }
  }
  // L'appelant peut choisir l'identifiant du message : son interface montre la demande
  // tout de suite et la bulle diffusée prend sa place (même identifiant).
  let id = body.userMessageId
  if (id != null && (typeof id !== 'string' || !ID_RE.test(id))) throw new HttpError(400, 'userMessageId invalide.')
  id = id || crypto.randomUUID()
  if (run.hasMessage(id) || mods.sessions().getMessage(session.id, id)) throw new HttpError(409, 'Identifiant de message déjà utilisé.')
  saveImageFiles(session.id, images)
  const accepted = run.acceptMessage({ id, text: content, display: content === text ? null : text, attachments: images, mentions: Array.isArray(body.mentions) ? body.mentions : [] })
  if (!accepted) throw new HttpError(409, 'Le tour s’est terminé : envoyez le message normalement.', { idle: true })
  return { ok: true, userMessageId: id, turnId: run.id }
}

// POST /sessions/:id/push { text, images?, mentions?, userMessageId? }
router.post('/sessions/:id/push', ah(async (req, res) => {
  res.status(202).json(await pushMessageInto(req.params.id, req.body))
}))

/**
 * Message poussé qu'un tour n'a pas eu le temps de livrer (il s'achevait) : envoyé comme
 * une demande ordinaire dès que la session est libre. Tour interrompu : rien n'est relancé
 * (l'utilisateur a coupé le tour), le message est rappelé en notice pour ne pas le perdre.
 */
runtime.onIdle((sessionId, status, pushed) => {
  if (!Array.isArray(pushed) || !pushed.length) return
  const shown = (m) => String(m?.display || m?.text || '')
  if (status === 'interrupted') {
    for (const m of pushed) {
      const text = shown(m).trim()
      if (text) runtime.emit(sessionId, { type: 'notice', level: 'warn', text: `Message non envoyé (tour interrompu) : ${text}` })
    }
    return
  }
  const body = {
    text: pushed.map(shown).filter((t) => t.trim()).join('\n\n'),
    images: pushed.flatMap((m) => (Array.isArray(m?.attachments) ? m.attachments : [])).slice(0, MAX_IMAGES),
    mentions: pushed.flatMap((m) => (Array.isArray(m?.mentions) ? m.mentions : [])),
  }
  if (!body.text.trim() && !body.images.length) return
  Promise.resolve()
    .then(() => startTurnFrom(sessionId, body))
    .catch((err) => runtime.emit(sessionId, { type: 'notice', level: 'warn', text: `Message poussé non envoyé : ${errorMessage(err)}` }))
})

// ---------------------------------------------------------------------------
// Claude Code (moteur « abonnement ») : état et connexion. HectorLLM ne lit aucun
// identifiant : l'état vient de `claude auth status`, la connexion se fait dans un
// terminal où l'utilisateur suit lui-même le parcours d'Anthropic.

router.get('/claude-code/status', ah(async (req, res) => {
  const refresh = req.query.refresh === '1' || req.query.refresh === 'true'
  res.json(await mods.claudeStatus().claudeCodeStatus({ settings: settings.loadSettings(), refresh }))
}))

router.post('/claude-code/login', ah(async (_req, res) => {
  try {
    res.json(mods.claudeStatus().openLogin({ settings: settings.loadSettings() }))
  } catch (err) {
    throw new HttpError(400, errorMessage(err))
  }
}))

// ---------------------------------------------------------------------------
// Rewind, modifications, fichiers, mémoire

router.post('/sessions/:id/rewind', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const { messageId } = req.body || {}
  const code = req.body?.code !== false
  const conversation = req.body?.conversation !== false
  if (!code && !conversation) throw new HttpError(400, 'Rien à restaurer : choisissez le code et/ou la conversation.')
  if (runtime.isBusy(session.id)) throw new HttpError(409, 'Un tour est en cours : interrompez-le avant de revenir en arrière.')
  const dao = mods.sessions()
  const message = typeof messageId === 'string' ? dao.getMessage(session.id, messageId) : null
  if (!message) throw new HttpError(404, 'Message introuvable.')
  if (message.role !== 'user') throw new HttpError(400, 'On ne peut revenir qu’à un message de l’utilisateur.')
  // Session Claude Code : son contexte vit chez Claude Code, qui reprendra au dernier
  // message conservé (point noté avant que les messages ne soient supprimés).
  const claudePoint = conversation && isClaudeCode(session)
    ? mods.claudeCode().resumePointBefore(dao.listMessages(session.id), messageId)
    : null
  const result = dao.rewind(session.id, messageId, { code, conversation })
  if (claudePoint) dao.updateSession(session.id, claudePoint)
  try {
    const fileState = mods.fileState()
    // Conversation raccourcie : le modèle ne « se souvient » plus de ses lectures.
    if (conversation) fileState.dropFileState(session.id)
    else {
      const state = fileState.getFileState(session.id)
      for (const p of [...(result.restored || []), ...(result.deleted || [])]) state.forget(p)
    }
  } catch { /* état absent */ }
  if (conversation) {
    runtime.clearBuffer(session.id)
    if (!isClaudeCode(session)) try {
      const context = mods.context()
      const current = dao.getSession(session.id)
      const estimate = context.estimateTokens([
        ...(current?.systemPrompt ? [{ role: 'system', content: current.systemPrompt }] : []),
        ...dao.buildModelHistory(session.id),
      ])
      if (Number.isFinite(estimate)) dao.updateSession(session.id, { tokenCount: Math.round(estimate) })
    } catch { /* estimation facultative */ }
  }
  res.json(result)
}))

function isBinary(buffer) {
  return !!buffer && buffer.subarray(0, 8192).includes(0)
}

router.get('/sessions/:id/changes', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const { computeDiff } = mods.diff()
  const out = []
  for (const f of mods.sessions().changedFiles(session.id) || []) {
    let exists = false
    let after = null
    let tooLarge = false
    try {
      const st = await fsp.stat(f.path)
      if (st.isFile()) {
        exists = true
        if (st.size <= 5 * 1024 * 1024) after = await fsp.readFile(f.path)
        else tooLarge = true
      }
    } catch { /* supprimé */ }
    if (!f.existedBefore && !exists) continue
    const before = f.before ? Buffer.from(f.before) : null
    const status = !f.existedBefore ? 'added' : (exists ? 'modified' : 'deleted')
    if (status === 'modified' && before && after && before.equals(after)) continue
    let diff
    if (tooLarge || isBinary(before) || isBinary(after)) diff = { hunks: [], added: 0, removed: 0, binary: true }
    else diff = computeDiff(before ? before.toString('utf8') : '', after ? after.toString('utf8') : '')
    out.push({ path: f.path, displayPath: displayPath(f.path, session.root), status, diff })
  }
  res.json(out)
}))

// Liste des fichiers d'un projet (mentions @) : rg --files, sinon parcours respectant
// les .gitignore. Appelée à chaque frappe : une seule liste en cours par dossier.
const fileLists = new Map()

function listWithRipgrep(rg, root) {
  return new Promise((resolve, reject) => {
    const args = ['--files', '--hidden', '--no-require-git', '--no-messages', '--glob', '!.git', '--glob', '!node_modules']
    if (isWin) args.push('--path-separator', '/')
    const child = spawn(rg, args, { cwd: root, windowsHide: true, stdio: ['ignore', 'pipe', 'ignore'] })
    const files = []
    let rest = ''
    const timer = setTimeout(() => child.kill(), LIST_TIMEOUT_MS)
    child.stdout.setEncoding('utf8')
    child.stdout.on('data', (chunk) => {
      const lines = (rest + chunk).split(/\r?\n/)
      rest = lines.pop()
      for (const l of lines) if (l && files.length < MAX_LISTED_FILES) files.push(l.replace(/^\.\//, ''))
      if (files.length >= MAX_LISTED_FILES) child.kill()
    })
    child.on('error', (err) => { clearTimeout(timer); reject(err) })
    child.on('close', () => {
      clearTimeout(timer)
      if (rest && files.length < MAX_LISTED_FILES) files.push(rest.replace(/^\.\//, ''))
      resolve(files)
    })
  })
}

async function listWithWalk(root, { deadline = Date.now() + LIST_TIMEOUT_MS } = {}) {
  const ignore = require('ignore')
  const files = []
  const stack = [{ dir: root, rel: '', rules: [] }]
  const ignored = (rules, rel, isDir) => rules.some(({ base, ig }) => {
    const sub = base ? rel.slice(base.length + 1) : rel
    try { return ig.ignores(isDir ? `${sub}/` : sub) } catch { return false }
  })
  while (stack.length && files.length < MAX_LISTED_FILES && Date.now() < deadline) {
    const { dir, rel, rules } = stack.pop()
    let entries
    try { entries = await fsp.readdir(dir, { withFileTypes: true }) } catch { continue }
    let local = rules
    if (entries.some((e) => e.name === '.gitignore' && e.isFile())) {
      try { local = [...rules, { base: rel, ig: ignore().add(await fsp.readFile(path.join(dir, '.gitignore'), 'utf8')) }] } catch { /* illisible */ }
    }
    for (const e of entries) {
      if (e.name === '.git' || e.name === 'node_modules') continue
      const childRel = rel ? `${rel}/${e.name}` : e.name
      const isDir = e.isDirectory()
      if (ignored(local, childRel, isDir)) continue
      if (isDir) stack.push({ dir: path.join(dir, e.name), rel: childRel, rules: local })
      else if ((e.isFile() || e.isSymbolicLink()) && files.length < MAX_LISTED_FILES) files.push(childRel)
    }
  }
  return files
}

/** Liste indexée pour la recherche : chemins, minuscules, 50 premiers pour une requête vide. */
function indexFiles(files) {
  const lower = files.map((f) => f.toLowerCase())
  const shallow = files
    .map((f, i) => ({ f, l: lower[i], depth: f.split('/').length }))
    .sort((a, b) => a.depth - b.depth || (a.l < b.l ? -1 : a.l > b.l ? 1 : 0))
    .slice(0, 50)
    .map((x) => x.f)
  return { files, lower, shallow }
}

async function listProjectFiles(root) {
  const rg = ripgrepPath()
  let files
  try { files = rg ? await listWithRipgrep(rg, root) : await listWithWalk(root) } catch { files = await listWithWalk(root) }
  return indexFiles(files)
}

// Fraîche : servie telle quelle ; périmée : servie pendant qu'une nouvelle liste se
// prépare ; absente : attendue. Jamais deux listes en cours pour le même dossier.
function projectFiles(root) {
  const key = isWin ? root.toLowerCase() : root
  let entry = fileLists.get(key)
  if (entry) fileLists.delete(key) // réinséré en fin : ordre d'usage (LRU)
  else entry = { at: 0, index: null, pending: null, timer: null }
  fileLists.set(key, entry)
  while (fileLists.size > FILE_LIST_MAX_ROOTS) {
    const [oldKey, old] = fileLists.entries().next().value
    clearTimeout(old.timer)
    fileLists.delete(oldKey)
  }
  clearTimeout(entry.timer)
  entry.timer = setTimeout(() => { if (fileLists.get(key) === entry) fileLists.delete(key) }, FILE_LIST_KEEP_MS)
  entry.timer.unref?.()
  if (!entry.pending && Date.now() - entry.at >= FILE_LIST_FRESH_MS) {
    entry.pending = listProjectFiles(root)
      .then((index) => { entry.index = index }, () => { entry.index = entry.index || indexFiles([]) })
      .finally(() => { entry.at = Date.now(); entry.pending = null })
  }
  return entry.index ? Promise.resolve(entry.index) : entry.pending.then(() => entry.index)
}

/** Score flou (sous-séquence) : bonus aux caractères consécutifs, débuts de mots et nom de fichier. */
function fuzzyScore(query, file, lower = file.toLowerCase()) {
  const t = lower
  const base = t.lastIndexOf('/') + 1
  let score = 0
  let from = 0
  let prev = -2
  for (const ch of query) {
    const idx = t.indexOf(ch, from)
    if (idx === -1) return null
    score += 1
    if (idx === prev + 1) score += 5
    if (idx === 0 || '/._- '.includes(t[idx - 1])) score += 3
    if (idx >= base) score += 2
    prev = idx
    from = idx + 1
  }
  const sub = t.indexOf(query)
  if (sub !== -1) {
    score += 10 + query.length * 2
    if (sub >= base) score += 15
    if (sub === base) score += 10
  }
  return score - file.length * 0.05
}

// Meilleur d'abord ; à score égal, le plus court puis l'ordre alphabétique.
function better(a, b) {
  return a.score - b.score || b.file.length - a.file.length || (a.file < b.file ? 1 : a.file > b.file ? -1 : 0)
}

/** Les `limit` meilleurs résultats sans trier toute la liste (sélection bornée). */
function bestMatches(q, index, limit = 50) {
  const top = []
  for (let i = 0; i < index.files.length; i++) {
    const score = fuzzyScore(q, index.files[i], index.lower[i])
    if (score === null) continue
    const cand = { score, file: index.files[i] }
    if (top.length === limit && better(cand, top[top.length - 1]) <= 0) continue
    let lo = 0
    let hi = top.length
    while (lo < hi) {
      const mid = (lo + hi) >> 1
      if (better(cand, top[mid]) > 0) hi = mid
      else lo = mid + 1
    }
    top.splice(lo, 0, cand)
    if (top.length > limit) top.pop()
  }
  return top.map((x) => x.file)
}

router.get('/sessions/:id/files', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const q = (typeof req.query.q === 'string' ? req.query.q : '')
    .slice(0, MAX_QUERY).replace(/\\/g, '/').replace(/\s+/g, '').replace(/^@/, '').replace(/^\.\//, '').toLowerCase()
  const index = await projectFiles(session.root)
  res.json({ files: q ? bestMatches(q, index) : index.shallow })
}))

/** HECTOR.md modifiables : utilisateur (<dataDir>) et projet. */
function memoryTargets(root) {
  return [
    { path: path.join(dataDir(), 'HECTOR.md'), scope: 'user', always: true },
    { path: path.join(root, 'HECTOR.md'), scope: 'project', always: true },
    { path: path.join(root, '.hector', 'HECTOR.md'), scope: 'project' },
    { path: path.join(root, 'HECTOR.local.md'), scope: 'project' },
  ]
}

function memoryJail(target, root) {
  return target.scope === 'user' ? dataDir() : root
}

async function readMemoryTarget(target, root) {
  const base = { path: target.path, scope: target.scope }
  let st
  try {
    st = await fsp.stat(target.path)
  } catch (err) {
    if (err.code !== 'ENOENT' && err.code !== 'ENOTDIR') throw err
    return target.always ? { ...base, content: '', exists: false, editable: true } : null
  }
  if (!st.isFile()) return null // un dossier porte ce nom
  // Lien vers un fichier hors du projet (dépôt piégé) : ni affiché ni modifiable ici.
  if (!memoryConfined(target.path, memoryJail(target, root))) return { ...base, content: '', exists: true, editable: false, outside: true }
  if (st.size > MAX_MEMORY_FILE * 4) return { ...base, content: '', exists: true, editable: false, tooLarge: true }
  const { text } = decodeMemory(await fsp.readFile(target.path))
  if (text.length > MAX_MEMORY_FILE) return { ...base, content: '', exists: true, editable: false, tooLarge: true }
  return { ...base, content: text, exists: true, editable: true }
}

router.get('/sessions/:id/memory', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const targets = memoryTargets(session.root)
  const files = (await Promise.all(targets.map((t) => readMemoryTarget(t, session.root)))).filter(Boolean)
  // Mémoires chargées en lecture seule (dossiers parents, CLAUDE.md/AGENTS.md…).
  let loaded = []
  try { loaded = (await mods.prompt().loadMemoryFiles(session.root)) || [] } catch { /* facultatif */ }
  for (const f of loaded) {
    if (!f?.path || targets.some((t) => samePath(t.path, f.path))) continue
    files.push({ path: f.path, scope: f.scope || 'parent', content: f.content || '', exists: true, editable: false })
  }
  res.json({ files })
}))

router.put('/sessions/:id/memory', ah(async (req, res) => {
  const session = requireSession(req.params.id)
  const { path: file, content } = req.body || {}
  if (typeof file !== 'string' || typeof content !== 'string') throw new HttpError(400, 'path et content requis.')
  if (content.length > MAX_MEMORY_FILE) throw new HttpError(400, 'Fichier mémoire trop volumineux (1 Mo au maximum).')
  let abs
  try { abs = normalizeInputPath(file, { cwd: session.root }) } catch { throw new HttpError(400, 'Chemin invalide.') }
  const target = memoryTargets(session.root).find((t) => samePath(t.path, abs))
  if (!target) throw new HttpError(403, 'Seuls les fichiers HECTOR.md du projet et de l’utilisateur sont modifiables ici.')
  if (!memoryConfined(target.path, memoryJail(target, session.root))) {
    throw new HttpError(403, 'Ce fichier mémoire est un lien vers un fichier situé ailleurs : modifiez-le directement.')
  }
  // Encodage et fins de ligne du fichier existant conservés (UTF-16 de PowerShell, CRLF…).
  let encoding = 'utf8'
  let eol = '\n'
  try {
    if ((await fsp.stat(target.path)).size <= MAX_MEMORY_FILE * 4) {
      const current = decodeMemory(await fsp.readFile(target.path))
      encoding = current.encoding
      if (/\r\n/.test(current.text)) eol = '\r\n'
    }
  } catch { /* nouveau fichier */ }
  const text = eol === '\r\n' ? content.replace(/\r?\n/g, '\r\n') : content
  await fsp.mkdir(path.dirname(target.path), { recursive: true })
  try {
    await fsp.writeFile(target.path, encodeMemory(text, encoding))
  } catch (err) {
    if (err.code === 'EISDIR') throw new HttpError(409, 'Un dossier porte le nom de ce fichier mémoire.')
    throw err
  }
  res.json({ path: target.path, scope: target.scope, content, exists: true, editable: true })
}))

module.exports = router
// Fonctions partagées avec l'orchestrateur (endpoints/codeOrchestrator.js).
module.exports.orchestration = { createSessionFrom, startTurnFrom, updateSessionFrom, requireSession, withBusy, targetOf, requireProvider, sessionContextLength, validateResponse, taskList }
module.exports._internal = {
  appendMemoryNote, fuzzyScore, bestMatches, indexFiles, deriveTitle, truncateOutput, listWithWalk, listWithRipgrep, ripgrepPath,
  memoryConfined, decodeMemory, encodeMemory, liveOutput,
}
