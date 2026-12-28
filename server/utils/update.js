'use strict'

/**
 * Mises à jour d'HectorLLM par les versions publiées sur GitHub (GitHub Releases).
 *
 * Le serveur fait le travail réseau (le client natif ne parle qu'au serveur local, sans
 * TLS) : il lit la dernière version publiée, la compare à celle de l'application, télécharge
 * son archive, vérifie son empreinte SHA-256 et la décompresse dans
 * `<données>/updates/<version>/`. Le remplacement des fichiers, lui, se fait quand
 * l'application est fermée (`HectorLLM.exe --apply-update`, côté client) : l'exécutable,
 * Node et ses modules natifs sont verrouillés tant qu'ils tournent.
 *
 * Une version publiée porte deux fichiers : `HectorLLM-<version>-windows-x64.zip` (dossier
 * `HectorLLM\` : HectorLLM.exe, node.exe, server\) et `<même nom>.sha256`.
 *
 * Variables (tests) : HECTOR_UPDATE_REPO (« propriétaire/dépôt »), HECTOR_UPDATE_API (adresse
 * de l'API, https://api.github.com par défaut).
 */

const fs = require('node:fs')
const fsp = require('node:fs/promises')
const path = require('node:path')
const crypto = require('node:crypto')
const { execFile } = require('node:child_process')
const { dataDir } = require('./database')

const DEFAULT_REPO = 'SerenityG4K/HectorLLM'
const ASSET_RE = /^HectorLLM-(.+)-windows-x64\.zip$/i
/** Taille maximale d'une archive acceptée (garde-fou). */
const MAX_ARCHIVE = 1024 * 1024 * 1024
const USER_AGENT = 'HectorLLM-updater'

function repo() {
  const r = String(process.env.HECTOR_UPDATE_REPO || DEFAULT_REPO).trim()
  return /^[\w.-]+\/[\w.-]+$/.test(r) ? r : DEFAULT_REPO
}

function apiBase() {
  return String(process.env.HECTOR_UPDATE_API || 'https://api.github.com').replace(/\/+$/, '')
}

function updatesRoot() {
  return path.join(dataDir(), 'updates')
}

/** « v1.2.3 », « 1.2.3-beta.1 » → [1, 2, 3] (pré-versions ignorées : comparées à leur base). */
function parseVersion(v) {
  const m = /^v?(\d+)\.(\d+)\.(\d+)/.exec(String(v || '').trim())
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null
}

/** a > b ? 1 : a < b ? -1 : 0 ; version illisible : la plus petite. */
function compareVersions(a, b) {
  const x = parseVersion(a)
  const y = parseVersion(b)
  if (!x || !y) return x ? 1 : y ? -1 : 0
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] > y[i] ? 1 : -1
  return 0
}

function serverVersion() {
  try { return require('../package.json').version } catch { return '0.0.0' }
}

const state = {
  current: serverVersion(),
  checking: false,
  checkedAt: null,
  error: null,
  latest: null,
  download: { state: 'idle', received: 0, total: 0, error: null, dir: null, version: null },
}

/** Un compteur qui échoue ne bloque jamais une mise à jour. */
function count(read) {
  try { return Number(read()) || 0 } catch { return 0 }
}

/**
 * Ce que la fermeture de l'application interromprait : tours d'Hector Code, réponses du
 * chat, commandes en cours (tâches de fond et terminaux), serveurs d'aperçu (PreviewStart),
 * par leur nom. Le client attend que tout soit fini avant de redémarrer. Modules lus ici :
 * aucun n'est nécessaire pour chercher une mise à jour.
 */
function activity() {
  return {
    sessions: count(() => require('./code/runtime').busyCount()),
    chats: count(() => require('./runtimeState').chatCount()),
    commands: count(() => require('./code/background').runningCount()) + count(() => require('./code/terminal').list().filter((t) => t.running && t.busy).length),
    servers: previewServers(),
  }
}

/** Noms des serveurs d'aperçu qui tournent : ils s'arrêtent avec l'application. */
function previewServers() {
  try {
    return require('./code/preview').list().filter((s) => s.status === 'running' || s.status === 'starting').map((s) => s.name)
  } catch { return [] }
}

function snapshot() {
  const latest = state.latest
  return {
    repo: repo(),
    current: state.current,
    checking: state.checking,
    checkedAt: state.checkedAt,
    error: state.error,
    latest: latest ? { version: latest.version, tag: latest.tag, name: latest.name, notes: latest.notes, url: latest.url, publishedAt: latest.publishedAt, asset: latest.asset ? { name: latest.asset.name, size: latest.asset.size } : null } : null,
    available: !!latest && !!latest.asset && compareVersions(latest.version, state.current) > 0,
    download: { ...state.download },
    activity: activity(),
  }
}

async function github(url) {
  const res = await fetch(url, { headers: { 'User-Agent': USER_AGENT, Accept: 'application/vnd.github+json' }, signal: AbortSignal.timeout(15000) })
  return res
}

/**
 * Lit la dernière version publiée (`releases/latest` : ni brouillon ni pré-version).
 * `current` : version de l'application qui demande (celle du client).
 */
async function check({ current } = {}) {
  if (parseVersion(current)) state.current = String(current).replace(/^v/, '')
  if (state.checking) return snapshot()
  state.checking = true
  try {
    const res = await github(`${apiBase()}/repos/${repo()}/releases/latest`)
    if (res.status === 404) {
      state.latest = null
      state.error = null
    } else if (!res.ok) {
      const limited = res.status === 403 || res.status === 429
      throw new Error(limited ? 'GitHub limite les requêtes pour le moment : réessayez dans quelques minutes.' : `GitHub a répondu ${res.status}.`)
    } else {
      const r = await res.json()
      const assets = Array.isArray(r.assets) ? r.assets : []
      const zip = assets.find((a) => ASSET_RE.test(String(a?.name || '')))
      const sum = zip && assets.find((a) => String(a?.name || '') === `${zip.name}.sha256`)
      const version = String(r.tag_name || '').replace(/^v/, '')
      state.latest = {
        version,
        tag: String(r.tag_name || ''),
        name: String(r.name || r.tag_name || ''),
        notes: String(r.body || '').slice(0, 20000),
        url: String(r.html_url || `https://github.com/${repo()}/releases`),
        publishedAt: r.published_at || null,
        asset: zip ? { name: zip.name, size: Number(zip.size) || 0, url: zip.browser_download_url } : null,
        checksum: sum ? { name: sum.name, url: sum.browser_download_url } : null,
      }
      state.error = zip ? null : 'Cette version ne contient pas d’archive pour Windows.'
      adoptStaged()
    }
    state.checkedAt = Date.now()
  } catch (err) {
    state.error = err?.name === 'TimeoutError' ? 'GitHub ne répond pas (délai dépassé).' : String(err?.message || err)
    state.checkedAt = Date.now()
  } finally {
    state.checking = false
  }
  return snapshot()
}

/** Dossier décompressé valide d'une version (HectorLLM.exe, node.exe, server\index.js). */
function stagedApp(version) {
  const dir = path.join(updatesRoot(), version, 'HectorLLM')
  const ok = ['HectorLLM.exe', 'node.exe', path.join('server', 'index.js')].every((f) => fs.existsSync(path.join(dir, f)))
  return ok ? dir : null
}

/** Une version déjà téléchargée (session précédente) est prête tout de suite. */
function adoptStaged() {
  const v = state.latest?.version
  if (!v || state.download.state === 'downloading' || compareVersions(v, state.current) <= 0) return
  const dir = stagedApp(v)
  if (dir) state.download = { state: 'ready', received: 0, total: 0, error: null, dir, version: v }
}

function tarExe() {
  // Le tar de Windows (bsdtar) lit les .zip ; celui de Git (GNU) non : chemin explicite.
  const sys = path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe')
  return fs.existsSync(sys) ? sys : 'tar'
}

function run(file, args) {
  return new Promise((resolve, reject) => {
    execFile(file, args, { windowsHide: true, timeout: 300000 }, (err, _out, stderr) => (err ? reject(new Error(String(stderr || err.message).trim())) : resolve()))
  })
}

async function sha256(file) {
  const h = crypto.createHash('sha256')
  for await (const chunk of fs.createReadStream(file)) h.update(chunk)
  return h.digest('hex')
}

/** Télécharge, vérifie et décompresse la dernière version (tâche de fond, état suivi). */
async function download() {
  const latest = state.latest
  if (!latest?.asset || compareVersions(latest.version, state.current) <= 0) throw Object.assign(new Error('Aucune mise à jour à télécharger.'), { status: 409 })
  if (['downloading', 'verifying', 'extracting'].includes(state.download.state)) return snapshot()
  if (!latest.checksum) throw Object.assign(new Error('Cette version n’a pas d’empreinte SHA-256 : téléchargement refusé.'), { status: 409 })
  const version = latest.version
  if (!/^[\w.-]+$/.test(version)) throw Object.assign(new Error('Numéro de version invalide.'), { status: 409 })
  const root = path.join(updatesRoot(), version)
  state.download = { state: 'downloading', received: 0, total: latest.asset.size || 0, error: null, dir: null, version }
  ;(async () => {
    try {
      await fsp.rm(root, { recursive: true, force: true })
      await fsp.mkdir(root, { recursive: true })
      // Empreinte attendue : premier mot du fichier .sha256 (format de sha256sum).
      const sumRes = await fetch(latest.checksum.url, { headers: { 'User-Agent': USER_AGENT }, signal: AbortSignal.timeout(30000) })
      if (!sumRes.ok) throw new Error(`Empreinte introuvable (GitHub a répondu ${sumRes.status}).`)
      const expected = String(await sumRes.text()).trim().split(/\s+/)[0].toLowerCase()
      if (!/^[0-9a-f]{64}$/.test(expected)) throw new Error('Empreinte SHA-256 illisible.')
      const res = await fetch(latest.asset.url, { headers: { 'User-Agent': USER_AGENT } })
      if (!res.ok || !res.body) throw new Error(`Téléchargement refusé (GitHub a répondu ${res.status}).`)
      const total = Number(res.headers.get('content-length')) || latest.asset.size || 0
      if (total > MAX_ARCHIVE) throw new Error('Archive trop grande.')
      state.download.total = total
      const zip = path.join(root, latest.asset.name)
      const out = fs.createWriteStream(zip)
      try {
        for await (const chunk of res.body) {
          state.download.received += chunk.length
          if (state.download.received > MAX_ARCHIVE) throw new Error('Archive trop grande.')
          if (!out.write(chunk)) await new Promise((r) => out.once('drain', r))
        }
      } finally {
        await new Promise((r) => out.end(r))
      }
      state.download.state = 'verifying'
      const actual = await sha256(zip)
      if (actual !== expected) throw new Error('L’empreinte de l’archive ne correspond pas : fichier corrompu ou modifié. Rien n’a été installé.')
      state.download.state = 'extracting'
      await run(tarExe(), ['-xf', zip, '-C', root])
      const dir = stagedApp(version)
      if (!dir) throw new Error('Archive incomplète : HectorLLM.exe, node.exe ou le serveur manque.')
      await fsp.rm(zip, { force: true })
      // Versions plus anciennes déjà téléchargées : effacées.
      for (const name of await fsp.readdir(updatesRoot()).catch(() => [])) {
        if (name !== version) await fsp.rm(path.join(updatesRoot(), name), { recursive: true, force: true }).catch(() => {})
      }
      state.download = { state: 'ready', received: state.download.received, total, error: null, dir, version }
    } catch (err) {
      state.download = { ...state.download, state: 'error', error: String(err?.message || err) }
      await fsp.rm(root, { recursive: true, force: true }).catch(() => {})
    }
  })()
  return snapshot()
}

module.exports = { check, download, snapshot, activity, compareVersions, parseVersion, _state: state }
