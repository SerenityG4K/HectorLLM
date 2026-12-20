'use strict'

// Mentions « @ » des zones de saisie (chat et Hector Code) : l'utilisateur désigne un fichier,
// un dossier, un chemin, une session Hector Code, une conversation, une application ou une
// fenêtre ; le texte envoyé au modèle est complété par le contenu correspondant.
//
//   search({ q, kinds, root })            → candidats pour le menu « @ »
//   expand(mentions, { mode, root })      → { text, images } à joindre au message
//
// Les fenêtres sont listées et capturées par le client (API Windows) : le serveur ne fait que
// rédiger leur bloc de contexte (la capture arrive en image jointe). Les fichiers du projet
// d'une session Hector Code passent par la recherche de fichiers existante
// (GET /api/code/sessions/:id/files) et restent des « @chemin » que le modèle lit lui-même.

const fs = require('node:fs')
const fsp = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { execFile } = require('node:child_process')

const KINDS = ['path', 'session', 'conversation', 'app', 'window']
const MAX_ITEMS = 40
const MAX_FILE_CHARS = 40000
const MAX_FILE_BYTES = 2 * 1024 * 1024
const MAX_IMAGE_BYTES = 8 * 1024 * 1024
const MAX_FOLDER_ENTRIES = 300
const MAX_EXCERPT_CHARS = 8000
const MAX_MENTIONS = 10
const MAX_LISTING_CHARS = 20000
const IMAGE_TYPES = { png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', bmp: 'image/bmp' }
const isWin = process.platform === 'win32'

const sessionsDao = () => require('../models/codeSession')
const convoDao = () => require('../models/conversation')

const norm = (s) => String(s ?? '').toLowerCase().normalize('NFD').replace(/[̀-ͯ]/g, '')
const escapeAttr = (s) => String(s ?? '').replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;')

/** Texte coupé au milieu au-delà de `max` caractères. */
function clip(text, max) {
  const s = String(text ?? '')
  if (s.length <= max) return s
  const head = Math.floor(max * 0.75)
  return `${s.slice(0, head)}\n[… ${s.length - max} characters omitted …]\n${s.slice(s.length - (max - head))}`
}

/** La requête ressemble-t-elle à un chemin (absolu, ~, ou avec des séparateurs) ? */
function isPathLike(q) {
  return /^([a-zA-Z]:[\\/]?|~|[\\/]|\.\.?[\\/])/.test(q) || /[\\/]/.test(q)
}

/** Chemin absolu d'une saisie (~ = dossier personnel, relatif = depuis `root`). */
function resolveInput(q, root) {
  let p = String(q).trim().replace(/^["']|["']$/g, '')
  if (p === '~' || p.startsWith('~/') || p.startsWith('~\\')) p = path.join(os.homedir(), p.slice(1))
  if (isWin && /^[a-zA-Z]:$/.test(p)) p += '\\'
  return path.isAbsolute(p) ? p : path.resolve(root || os.homedir(), p)
}

// --- Recherche ---------------------------------------------------------------------------------

/** Complétion de chemin : entrées du dossier tapé commençant par le dernier segment. */
async function searchPaths(q, root) {
  const raw = String(q || '')
  const endsWithSep = /[\\/]$/.test(raw)
  const abs = resolveInput(raw || '~', root)
  const dir = endsWithSep || !raw ? abs : path.dirname(abs)
  const prefix = endsWithSep || !raw ? '' : norm(path.basename(abs))
  let entries
  try {
    entries = await fsp.readdir(dir, { withFileTypes: true })
  } catch {
    return []
  }
  const out = []
  for (const e of entries) {
    if (prefix && !norm(e.name).startsWith(prefix)) continue
    if (!prefix && e.name.startsWith('.')) continue
    const full = path.join(dir, e.name)
    const isDir = e.isDirectory() || (e.isSymbolicLink() && (() => { try { return fs.statSync(full).isDirectory() } catch { return false } })())
    out.push({ kind: isDir ? 'folder' : 'file', label: e.name, detail: dir, value: full })
  }
  out.sort((a, b) => (a.kind === b.kind ? a.label.localeCompare(b.label, 'fr', { sensitivity: 'base' }) : a.kind === 'folder' ? -1 : 1))
  return out.slice(0, MAX_ITEMS)
}

/** Raccourcis de départ quand rien n'est tapé (dossier personnel et ses dossiers usuels). */
function startingPoints(root) {
  const home = os.homedir()
  const list = []
  if (root) list.push({ kind: 'folder', label: path.basename(root) || root, detail: 'Dossier du projet', value: root })
  for (const [name, label] of [['Desktop', 'Bureau'], ['Documents', 'Documents'], ['Downloads', 'Téléchargements']]) {
    const p = path.join(home, name)
    if (fs.existsSync(p)) list.push({ kind: 'folder', label, detail: p, value: p })
  }
  list.push({ kind: 'folder', label: 'Dossier personnel', detail: home, value: home })
  return list
}

function matches(text, q) {
  if (!q) return true
  const t = norm(text)
  return norm(q).split(/\s+/).filter(Boolean).every((w) => t.includes(w))
}

function searchSessions(q) {
  return sessionsDao().listSessions()
    .filter((s) => matches(`${s.title} ${path.basename(s.root || '')}`, q))
    .slice(0, 12)
    .map((s) => ({ kind: 'session', label: s.title, detail: s.root, value: s.id, updatedAt: s.updatedAt }))
}

function searchConversations(q) {
  return convoDao().listConversations()
    .filter((c) => matches(c.title, q))
    .slice(0, 12)
    .map((c) => ({ kind: 'conversation', label: c.title, detail: 'Conversation', value: c.id, updatedAt: c.updated_at ?? c.updatedAt }))
}

// Applications du menu Démarrer : raccourcis (.lnk avec leur cible) et applications du Store
// (Get-StartApps). Liste calculée une fois toutes les 10 minutes (PowerShell, ~1 s).
const APPS_TTL_MS = 10 * 60 * 1000
let appsCache = { at: 0, list: null, pending: null }

const APPS_SCRIPT = `
$ErrorActionPreference = 'SilentlyContinue'
$sh = New-Object -ComObject WScript.Shell
$roots = @("$env:ProgramData\\Microsoft\\Windows\\Start Menu\\Programs", "$env:APPDATA\\Microsoft\\Windows\\Start Menu\\Programs")
$out = @()
foreach ($f in (Get-ChildItem -Path $roots -Recurse -Filter *.lnk)) {
  $t = $sh.CreateShortcut($f.FullName).TargetPath
  $out += [pscustomobject]@{ name = $f.BaseName; shortcut = $f.FullName; target = $t; appId = $null }
}
foreach ($a in (Get-StartApps)) { $out += [pscustomobject]@{ name = $a.Name; shortcut = $null; target = $null; appId = $a.AppID } }
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$out | ConvertTo-Json -Compress -Depth 2
`

const NOT_APP = /uninstall|d[ée]sinstall|readme|lisez-moi|help|aide|documentation|license|licence|release notes|website|site web/i

function cleanApps(raw) {
  const byName = new Map()
  for (const a of Array.isArray(raw) ? raw : raw ? [raw] : []) {
    const name = String(a?.name || '').trim()
    if (!name || NOT_APP.test(name)) continue
    const target = String(a.target || '').trim()
    if (a.shortcut && target && !/\.(exe|bat|cmd|msc|lnk)$/i.test(target)) continue
    const key = norm(name)
    const prev = byName.get(key)
    // Raccourci avec cible exécutable > application du Store sans chemin.
    if (prev && (prev.target || !target)) continue
    byName.set(key, { name, shortcut: a.shortcut || null, target: target || null, appId: a.appId || null })
  }
  return [...byName.values()].sort((a, b) => a.name.localeCompare(b.name, 'fr', { sensitivity: 'base' }))
}

function loadApps() {
  if (!isWin) return Promise.resolve([])
  if (appsCache.list && Date.now() - appsCache.at < APPS_TTL_MS) return Promise.resolve(appsCache.list)
  if (appsCache.pending) return appsCache.pending
  appsCache.pending = new Promise((resolve) => {
    execFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', APPS_SCRIPT], { windowsHide: true, maxBuffer: 16 * 1024 * 1024, timeout: 20000 }, (err, stdout) => {
      let list = []
      if (!err) {
        try { list = cleanApps(JSON.parse(String(stdout).replace(/^﻿/, '') || '[]')) } catch { list = [] }
      }
      appsCache = { at: Date.now(), list, pending: null }
      resolve(list)
    })
  })
  return appsCache.pending
}

/** Comment lancer une application : exécutable, adresse (steam://…) ou identifiant du Store. */
function launchOf(a) {
  if (a.target) return a.target
  if (a.appId && /^[a-z][a-z0-9+.-]*:\/\//i.test(a.appId)) return a.appId
  if (a.appId) return `shell:AppsFolder\\${a.appId}`
  return a.shortcut
}

/** Prépare la liste des applications en arrière-plan (premier menu « @ » plus rapide). */
function warmApps() {
  loadApps().catch(() => {})
}

async function searchApps(q) {
  // La première liste peut prendre une ou deux secondes : on ne bloque pas le menu au-delà.
  const list = await Promise.race([loadApps(), new Promise((r) => setTimeout(() => r(appsCache.list || []), 6000))])
  return list
    .filter((a) => matches(a.name, q))
    .slice(0, 12)
    .map((a) => ({ kind: 'app', label: a.name, detail: a.target || (a.appId ? 'Application Windows' : a.shortcut), value: launchOf(a), shortcut: a.shortcut, appId: a.appId }))
}

/**
 * Candidats du menu « @ ». `kinds` : sous-ensemble de path, session, conversation, app.
 * Une requête qui ressemble à un chemin ne cherche que des chemins.
 */
async function search({ q = '', kinds = KINDS, root = null } = {}) {
  const query = String(q || '').slice(0, 500)
  const want = new Set((Array.isArray(kinds) ? kinds : String(kinds).split(',')).map((k) => k.trim()).filter((k) => KINDS.includes(k)))
  if (want.has('path') && isPathLike(query)) return { items: await searchPaths(query, root) }
  const items = []
  if (want.has('path') && !query) items.push(...startingPoints(root))
  if (want.has('session')) items.push(...searchSessions(query))
  if (want.has('conversation')) items.push(...searchConversations(query))
  if (want.has('app') && query.length >= 1) items.push(...(await searchApps(query)))
  return { items: items.slice(0, MAX_ITEMS) }
}

// --- Contexte joint au message -----------------------------------------------------------------

function inside(child, parent) {
  if (!child || !parent) return false
  const c = path.resolve(child).toLowerCase()
  const p = path.resolve(parent).toLowerCase()
  return c === p || c.startsWith(p.endsWith(path.sep) ? p : p + path.sep)
}

async function fileBlock(p, images) {
  let st
  try { st = await fsp.stat(p) } catch { return `<mentioned_file path="${escapeAttr(p)}">\n[File not found.]\n</mentioned_file>` }
  if (st.isDirectory()) return folderBlock(p)
  const ext = path.extname(p).slice(1).toLowerCase()
  if (IMAGE_TYPES[ext]) {
    if (st.size > MAX_IMAGE_BYTES) return `<mentioned_file path="${escapeAttr(p)}">\n[Image too large to attach: ${st.size} bytes.]\n</mentioned_file>`
    const data = await fsp.readFile(p)
    images.push({ name: path.basename(p), type: IMAGE_TYPES[ext], dataUrl: `data:${IMAGE_TYPES[ext]};base64,${data.toString('base64')}`, path: p })
    return `<mentioned_file path="${escapeAttr(p)}">\n[Image attached to this message.]\n</mentioned_file>`
  }
  if (st.size > MAX_FILE_BYTES) return `<mentioned_file path="${escapeAttr(p)}">\n[File too large to include: ${st.size} bytes.]\n</mentioned_file>`
  const buf = await fsp.readFile(p)
  if (buf.subarray(0, 8000).includes(0)) return `<mentioned_file path="${escapeAttr(p)}">\n[Binary file, ${st.size} bytes: content not included.]\n</mentioned_file>`
  const text = buf.toString('utf8').replace(/^﻿/, '')
  return `<mentioned_file path="${escapeAttr(p)}" lines="${text.split('\n').length}">\n${clip(text, MAX_FILE_CHARS)}\n</mentioned_file>`
}

/**
 * Fichier joint dans la saisie d'Hector Code (trombone ou glisser-déposer) : un agent n'a pas
 * besoin d'une copie, seulement de l'endroit où est le fichier. Rien n'est lu ni recopié ; le
 * modèle le lit avec Read s'il en a besoin.
 */
async function attachedFileBlock(p) {
  let st
  try { st = await fsp.stat(p) } catch { return `<attached_file path="${escapeAttr(p)}">\n[File not found.]\n</attached_file>` }
  if (st.isDirectory()) return folderBlock(p)
  return `<attached_file path="${escapeAttr(p)}" bytes="${st.size}">\nThe user attached this file. It stays where it is, at this path: read it with the Read tool if you need its content, or use the path in a command.\n</attached_file>`
}

async function folderBlock(p) {
  let entries
  try { entries = await fsp.readdir(p, { withFileTypes: true }) } catch { return `<mentioned_folder path="${escapeAttr(p)}">\n[Folder not found.]\n</mentioned_folder>` }
  entries.sort((a, b) => (a.isDirectory() === b.isDirectory() ? a.name.localeCompare(b.name) : a.isDirectory() ? -1 : 1))
  const shown = entries.slice(0, MAX_FOLDER_ENTRIES).map((e) => `${e.name}${e.isDirectory() ? '/' : ''}`)
  const more = entries.length > shown.length ? `\n[… ${entries.length - shown.length} more entries]` : ''
  return `<mentioned_folder path="${escapeAttr(p)}" entries="${entries.length}">\n${shown.join('\n') || '(empty folder)'}${more}\n</mentioned_folder>`
}

function sessionBlock(id) {
  const s = sessionsDao().getSession(id)
  if (!s) return `<mentioned_session id="${escapeAttr(id)}">\n[Session not found.]\n</mentioned_session>`
  let body = ''
  try { body = require('./code/orchestrator').transcript(id, { last: 14, detail: 'brief' }) } catch (err) { body = `[Transcript unavailable: ${err.message}]` }
  return `<mentioned_session title="${escapeAttr(s.title)}" project="${escapeAttr(s.root)}" model="${escapeAttr(s.model || '')}">\nLast messages of this Hector Code session:\n${clip(body, MAX_EXCERPT_CHARS)}\n</mentioned_session>`
}

function conversationBlock(id) {
  const c = convoDao().getConversation(id)
  if (!c) return `<mentioned_conversation id="${escapeAttr(id)}">\n[Conversation not found.]\n</mentioned_conversation>`
  const lines = (c.messages || []).slice(-14).map((m) => {
    const text = String(m.content || '').replace(/<think>[\s\S]*?<\/think>/gi, '').trim()
    return `[${m.role}] ${clip(text, 1500)}`
  })
  return `<mentioned_conversation title="${escapeAttr(c.title)}">\nLast messages of this chat conversation:\n${clip(lines.join('\n'), MAX_EXCERPT_CHARS)}\n</mentioned_conversation>`
}

function appBlock(m) {
  const attrs = [`name="${escapeAttr(m.label)}"`]
  if (m.value) attrs.push(`launch="${escapeAttr(m.value)}"`)
  if (m.shortcut) attrs.push(`shortcut="${escapeAttr(m.shortcut)}"`)
  return `<mentioned_app ${attrs.join(' ')} />`
}

function windowBlock(m) {
  const attrs = [`title="${escapeAttr(m.label)}"`]
  if (m.app) attrs.push(`app="${escapeAttr(m.app)}"`)
  const note = m.captured === false ? 'The window could not be captured (it may be minimized).' : 'A screenshot of this window is attached to this message.'
  return `<mentioned_window ${attrs.join(' ')}>\n${note}\n</mentioned_window>`
}

/** Liste propre des mentions reçues (kind connu, valeur, libellé), au plus MAX_MENTIONS. */
function normalize(list) {
  if (!Array.isArray(list)) return []
  const out = []
  const seen = new Set()
  for (const m of list) {
    if (!m || typeof m !== 'object') continue
    const kind = m.kind === 'folder' || m.kind === 'file' ? m.kind : KINDS.includes(m.kind) ? m.kind : null
    if (!kind) continue
    const value = typeof m.value === 'string' ? m.value.slice(0, 4000) : ''
    const label = typeof m.label === 'string' ? m.label.slice(0, 300) : value
    if (!value && kind !== 'window') continue
    const key = `${kind}:${value || label}`
    if (seen.has(key)) continue
    seen.add(key)
    out.push({
      kind, value, label,
      ...(typeof m.app === 'string' ? { app: m.app.slice(0, 300) } : {}),
      ...(typeof m.shortcut === 'string' ? { shortcut: m.shortcut.slice(0, 2000) } : {}),
      ...(m.captured === false ? { captured: false } : {}),
      // Chat : fichier envoyé par le client en pièce jointe, liste d'un dossier faite par le
      // client. Hector Code : fichier joint dans la saisie (son chemin seulement).
      ...(m.attached === true ? { attached: true } : {}),
      ...(typeof m.listing === 'string' ? { listing: m.listing.slice(0, MAX_LISTING_CHARS) } : {}),
    })
    if (out.length >= MAX_MENTIONS) break
  }
  return out
}

/**
 * Mention d'un fichier ou d'un dossier dans le chat. Le chat ne lit jamais le disque : le client,
 * qui peut tourner sur une autre machine que le serveur, a joint le fichier au message ou listé
 * le dossier lui-même.
 */
function chatPathBlock(m) {
  if (m.kind === 'folder') {
    if (m.listing == null) return `<mentioned_folder path="${escapeAttr(m.value)}">\n[The app did not send this folder's listing.]\n</mentioned_folder>`
    const entries = m.listing ? m.listing.split('\n').filter(Boolean).length : 0
    return `<mentioned_folder path="${escapeAttr(m.value)}" entries="${entries}">\n${m.listing || '(empty folder)'}\n</mentioned_folder>`
  }
  if (m.attached) return `<mentioned_file name="${escapeAttr(m.label || path.basename(m.value))}">\n[Attached to this message: its content is in the attachments.]\n</mentioned_file>`
  return `<mentioned_file name="${escapeAttr(m.label || path.basename(m.value))}">\n[The app could not send this file.]\n</mentioned_file>`
}

/**
 * Contexte des mentions pour le modèle : { text, images, mentions }.
 * mode 'chat' : fichiers et dossiers viennent du client (chatPathBlock), jamais du disque.
 * mode 'code' : un fichier du projet (`root`) n'est pas recopié (le modèle le lit avec Read) ;
 * un fichier joint dans la saisie (`attached`) non plus, où qu'il soit : seul son chemin est donné.
 */
async function expand(list, { mode = 'chat', root = null } = {}) {
  const mentions = normalize(list)
  const images = []
  const blocks = []
  for (const m of mentions) {
    try {
      if (mode === 'chat' && (m.kind === 'file' || m.kind === 'path' || m.kind === 'folder')) blocks.push(chatPathBlock(m))
      else if (m.kind === 'file' || m.kind === 'path') {
        if (mode === 'code' && m.attached) blocks.push(await attachedFileBlock(m.value))
        else if (mode === 'code' && root && inside(m.value, root)) {
          blocks.push(`<mentioned_file path="${escapeAttr(m.value)}">\nProject file: read it with the Read tool if you need its content.\n</mentioned_file>`)
        } else blocks.push(await fileBlock(m.value, images))
      } else if (m.kind === 'folder') blocks.push(await folderBlock(m.value))
      else if (m.kind === 'session') blocks.push(sessionBlock(m.value))
      else if (m.kind === 'conversation') blocks.push(conversationBlock(m.value))
      else if (m.kind === 'app') blocks.push(appBlock(m))
      else if (m.kind === 'window') blocks.push(windowBlock(m))
    } catch (err) {
      blocks.push(`<mention kind="${m.kind}" value="${escapeAttr(m.value)}">\n[Could not be read: ${err.message}]\n</mention>`)
    }
  }
  if (!blocks.length) return { text: '', images, mentions }
  const text = `<mentions>\nThe user referenced these items with @ in the message above. Their content is provided here as context.\n${blocks.join('\n')}\n</mentions>`
  return { text, images, mentions }
}

module.exports = { KINDS, search, expand, normalize, isPathLike, cleanApps, warmApps, launchOf, _internal: { searchPaths, startingPoints, clip } }
