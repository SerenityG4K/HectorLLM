'use strict'

// Worktrees git de Hector Code : opérations sur le dépôt pour EnterWorktree / ExitWorktree
// (tools/worktree.js) et pour l'isolation des sous-agents (engine.js : createAgentWorktree,
// finishAgentWorktree).
//
// Disposition (reprise de Claude Code, `.hector/` au lieu de `.claude/`) : un worktree vit
// dans `<racine du projet>/.hector/worktrees/<nom>`, sur une branche `hector/<nom>` partie
// du commit HEAD. `/.hector/worktrees/` est ajouté à `<git-common-dir>/info/exclude` pour que
// le worktree n'apparaisse pas comme fichier non suivi du dépôt principal (ni dans les
// recherches de Grep, qui lit ce fichier).
//
// Sûreté : rien n'est supprimé tant qu'il reste du travail en jeu (modifications non
// validées, ou commits absents à la fois de la base et du HEAD du dépôt principal), sauf
// demande explicite (`discard`). Seules les branches `hector/…` sont supprimées, et le repli
// de suppression par le système de fichiers ne vise que `.hector/worktrees/`. Aucune
// configuration git n'est modifiée : les réglages ponctuels passent par `git -c`.

const fs = require('node:fs')
const path = require('node:path')
const crypto = require('node:crypto')
const { execFile } = require('node:child_process')
const { normalizeInputPath, isInside, samePath, toPosix, isWin } = require('./paths')

const WORKTREES_DIR = path.join('.hector', 'worktrees')
const BRANCH_PREFIX = 'hector/'
const NAME_MAX = 48
const QUERY_TIMEOUT_MS = 30 * 1000
// Création et suppression : un gros dépôt peut demander plusieurs minutes d'extraction.
const CHANGE_TIMEOUT_MS = 10 * 60 * 1000
const STATUS_SHOWN = 20

// ---------------------------------------------------------------------------------------
// Exécutable git

let gitOverride // undefined = détection ; null = git absent (tests) ; chaîne = exécutable imposé
let gitCache

function isFile(p) {
  try { return fs.statSync(p).isFile() } catch { return false }
}

function isDirectory(p) {
  try { return !!p && fs.statSync(p).isDirectory() } catch { return false }
}

const hasPath = (p) => typeof p === 'string' && p.trim() !== ''

/**
 * Chemin absolu de git, ou null s'il est introuvable. Sous Windows, un nom nu serait
 * d'abord cherché dans le cwd du processus lancé (un dépôt piégé contenant son propre
 * git.exe) : on résout donc l'exécutable via les entrées absolues du PATH, puis les
 * emplacements d'installation de Git for Windows (PATH réduit d'une application lancée
 * depuis le bureau).
 */
function findGit({ refresh = false } = {}) {
  if (gitOverride !== undefined) return gitOverride
  if (gitCache !== undefined && !refresh) return gitCache
  const exe = isWin ? 'git.exe' : 'git'
  const dirs = String(process.env.PATH || '').split(path.delimiter).map((d) => d.trim().replace(/^"(.*)"$/, '$1'))
  if (isWin) {
    for (const base of [process.env.ProgramFiles, process.env.ProgramW6432, process.env['ProgramFiles(x86)']]) {
      if (base) dirs.push(path.join(base, 'Git', 'cmd'))
    }
    if (process.env.LOCALAPPDATA) dirs.push(path.join(process.env.LOCALAPPDATA, 'Programs', 'Git', 'cmd'))
  }
  for (const dir of dirs) {
    if (!dir || !path.isAbsolute(dir)) continue
    const candidate = path.join(dir, exe)
    if (!isFile(candidate)) continue
    if (!isWin) {
      try { fs.accessSync(candidate, fs.constants.X_OK) } catch { continue }
    }
    return (gitCache = candidate)
  }
  return (gitCache = null)
}

/** Tests : impose un exécutable git (null = git absent ; undefined = détection normale). */
function setGitExecutable(value) {
  gitOverride = value
  gitCache = undefined
}

// Réglages ponctuels de chaque appel (jamais écrits dans une configuration) : pas de
// moniteur de système de fichiers lancé par la config d'un dépôt téléchargé, sorties
// lisibles, et chemins longs sous Windows (un worktree ajoute ~40 caractères aux chemins).
function baseConfig() {
  const out = ['-c', 'core.quotepath=false', '-c', 'color.ui=false', '-c', 'core.fsmonitor=false']
  if (isWin) out.push('-c', 'core.longpaths=true')
  return out
}

/**
 * Exécute git sans jamais lever : { ok, stdout, stderr, code }.
 * code : 0, code de sortie, 'ENOENT' (git absent), 'ENOCWD' (dossier absent),
 * 'ETIMEDOUT', 'ABORT_ERR', 'EMAXBUFFER'.
 */
function runGit(args, { cwd, signal = null, timeoutMs = QUERY_TIMEOUT_MS } = {}) {
  return new Promise((resolve) => {
    const git = findGit()
    if (!git) return resolve({ ok: false, stdout: '', stderr: '', code: 'ENOENT' })
    if (cwd && !isDirectory(cwd)) return resolve({ ok: false, stdout: '', stderr: `The folder ${toPosix(cwd)} does not exist.`, code: 'ENOCWD' })
    if (signal?.aborted) return resolve({ ok: false, stdout: '', stderr: '', code: 'ABORT_ERR' })
    try {
      execFile(git, [...baseConfig(), ...args], {
        cwd: cwd || undefined,
        timeout: timeoutMs,
        windowsHide: true,
        maxBuffer: 16 * 1024 * 1024,
        encoding: 'utf8',
        ...(signal ? { signal } : {}),
        // Messages en anglais (lus par le modèle), jamais d'invite ni de pager.
        env: { ...process.env, GIT_TERMINAL_PROMPT: '0', GIT_PAGER: 'cat', GIT_OPTIONAL_LOCKS: '0', LANGUAGE: 'en' },
      }, (err, stdout, stderr) => {
        const out = { stdout: String(stdout || ''), stderr: String(stderr || '') }
        if (!err) return resolve({ ok: true, ...out, code: 0 })
        let code = err.code
        if (err.name === 'AbortError' || signal?.aborted) code = 'ABORT_ERR'
        else if (err.code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') code = 'EMAXBUFFER'
        else if (err.killed) code = 'ETIMEDOUT'
        resolve({ ok: false, ...out, code })
      })
    } catch (err) {
      resolve({ ok: false, stdout: '', stderr: String(err?.message || ''), code: err?.code || 'EFAIL' })
    }
  })
}

/** Première(s) ligne(s) utile(s) d'un échec git. */
function gitErrorText(res) {
  if (res.code === 'ENOENT') return 'git is not installed or not on the PATH'
  if (res.code === 'ETIMEDOUT') return 'git did not answer in time'
  if (res.code === 'EMAXBUFFER') return 'git output was too large'
  if (res.code === 'ABORT_ERR') return 'interrupted'
  const lines = String(res.stderr || '').split(/\r?\n/).map((l) => l.trim()).filter(Boolean).slice(0, 4)
  const text = lines.join(' ') || `git exited with code ${res.code}`
  return text.length > 600 ? `${text.slice(0, 600)}…` : text
}

function codedError(code, message) {
  return Object.assign(new Error(message), { code })
}

const GIT_MISSING = 'git is not installed or not on the PATH, so git worktrees are unavailable. Install Git (https://git-scm.com) and restart HectorLLM, or work without a worktree.'

function requireGit() {
  if (!findGit()) throw codedError('GIT_MISSING', GIT_MISSING)
}

function throwIfAborted(signal) {
  if (signal?.aborted) {
    signal.throwIfAborted?.()
    throw codedError('ABORT_ERR', 'The operation was interrupted.')
  }
}

// ---------------------------------------------------------------------------------------
// Chemins

const posix = (p) => toPosix(p)

function norm(p) {
  return normalizeInputPath(String(p))
}

function realpath(p) {
  try { return fs.realpathSync.native(p) } catch { return p }
}

/** Même dossier (casse ignorée sous Windows, liens et jonctions résolus). */
function sameDir(a, b) {
  if (!a || !b) return false
  return samePath(a, b) || samePath(realpath(a), realpath(b))
}

/** `child` est `parent` ou se trouve dessous (liens et jonctions résolus). */
function insideDir(child, parent) {
  if (!child || !parent) return false
  return isInside(child, parent) || isInside(realpath(child), realpath(parent))
}

/** `<racine du projet>/.hector/worktrees`. */
function worktreesDir(root) {
  return path.join(norm(root), WORKTREES_DIR)
}

/** Chemin sous `<racine du projet>/.hector/worktrees/` (le dossier lui-même exclu). */
function isManagedPath(p, root) {
  if (!p || !root) return false
  let abs
  try { abs = norm(p) } catch { return false }
  const dir = worktreesDir(root)
  return insideDir(abs, dir) && !sameDir(abs, dir)
}

/**
 * Racine du projet déduite d'un chemin de worktree géré (`…/X/.hector/worktrees/nom/…` → X),
 * ou le chemin lui-même.
 */
function projectRootFromPath(p) {
  if (!p) return p
  let abs
  try { abs = norm(p) } catch { return p }
  const segs = abs.split(/[\\/]+/)
  const eq = (a, b) => (isWin ? String(a).toLowerCase() === b : a === b)
  for (let i = segs.length - 2; i >= 1; i--) {
    if (eq(segs[i - 1], '.hector') && eq(segs[i], 'worktrees')) {
      const head = segs.slice(0, i - 1)
      const joined = head.join(path.sep) || path.sep
      try { return norm(/^[a-zA-Z]:$/.test(joined) ? `${joined}\\` : joined) } catch { return abs }
    }
  }
  return abs
}

// ---------------------------------------------------------------------------------------
// Dépôt

/**
 * Informations du dépôt contenant `dir` ; lève une Error actionnable (anglais) sinon.
 * @returns {Promise<{ toplevel: string, commonDir: string, gitDir: string }>}
 */
async function repoInfo(dir, { signal = null } = {}) {
  requireGit()
  if (!isDirectory(dir)) throw codedError('NOT_A_DIR', `The folder ${posix(dir)} does not exist.`)
  const r = await runGit(['rev-parse', '--is-inside-work-tree', '--show-toplevel', '--git-common-dir', '--absolute-git-dir'], { cwd: dir, signal })
  throwIfAborted(signal)
  if (!r.ok) {
    if (r.code === 'ENOENT') throw codedError('GIT_MISSING', GIT_MISSING)
    if (/dubious ownership|safe\.directory/i.test(r.stderr)) {
      throw codedError('GIT_REFUSED', `git refuses to work in ${posix(dir)} because the folder belongs to another user (safe.directory). The user can allow it with: git config --global --add safe.directory "${posix(dir)}". Until then, worktrees are unavailable here.`)
    }
    if (r.code === 'ETIMEDOUT') throw codedError('GIT_FAILED', `git did not answer in time in ${posix(dir)}. Try again.`)
    throw codedError('NOT_A_REPO', `${posix(dir)} is not inside a git repository, so a git worktree cannot be created there. Worktrees need a git repository with at least one commit (git init, then a first commit).`)
  }
  const lines = r.stdout.split(/\r?\n/).map((l) => l.trim())
  if (lines[0] !== 'true' || !lines[1]) {
    throw codedError('NOT_A_REPO', `${posix(dir)} is not inside the working tree of a git repository, so a git worktree cannot be created there.`)
  }
  return {
    toplevel: norm(lines[1]),
    commonDir: norm(path.resolve(dir, lines[2] || '.git')),
    gitDir: lines[3] ? norm(lines[3]) : null,
  }
}

/** Vrai si `dir` est dans le working tree d'un dépôt git (ne lève jamais). */
async function isGitRepo(dir, opts = {}) {
  try {
    await repoInfo(dir, opts)
    return true
  } catch {
    return false
  }
}

/** SHA complet du commit HEAD de `dir`, ou null (dépôt sans commit, erreur). */
async function headCommit(dir, { signal = null } = {}) {
  const r = await runGit(['rev-parse', '--verify', '--quiet', 'HEAD^{commit}'], { cwd: dir, signal })
  const sha = r.ok ? r.stdout.trim() : ''
  return /^[0-9a-f]{7,64}$/i.test(sha) ? sha : null
}

/** Branche courante de `dir` (nom court), ou null (HEAD détaché, erreur). */
async function currentBranch(dir, { signal = null } = {}) {
  const r = await runGit(['symbolic-ref', '--quiet', '--short', 'HEAD'], { cwd: dir, signal })
  return r.ok && r.stdout.trim() ? r.stdout.trim() : null
}

/** Ancêtre commun de deux révisions, ou null. */
async function mergeBase(dir, a, b, { signal = null } = {}) {
  if (!a || !b) return null
  const r = await runGit(['merge-base', a, b], { cwd: dir, signal })
  const sha = r.ok ? r.stdout.trim() : ''
  return /^[0-9a-f]{7,64}$/i.test(sha) ? sha : null
}

async function branchExists(dir, branch, { signal = null } = {}) {
  if (!branch) return false
  const r = await runGit(['rev-parse', '--verify', '--quiet', `refs/heads/${branch}`], { cwd: dir, signal })
  return r.ok && !!r.stdout.trim()
}

async function revExists(dir, rev, { signal = null } = {}) {
  if (!rev) return false
  const r = await runGit(['rev-parse', '--verify', '--quiet', `${rev}^{commit}`], { cwd: dir, signal })
  return r.ok && !!r.stdout.trim()
}

/**
 * Worktrees du dépôt (`git worktree list --porcelain`), le principal en premier.
 * @returns {Promise<Array<{ path, head, branch, detached, bare, locked, prunable, main }>>}
 */
async function listWorktrees(dir, { signal = null } = {}) {
  requireGit()
  const r = await runGit(['worktree', 'list', '--porcelain'], { cwd: dir, signal })
  throwIfAborted(signal)
  if (!r.ok) {
    if (r.code === 'ENOENT') throw codedError('GIT_MISSING', GIT_MISSING)
    if (r.code === 'ENOCWD') throw codedError('NOT_A_DIR', `The folder ${posix(dir)} does not exist.`)
    if (/not a git repository/i.test(r.stderr)) throw codedError('NOT_A_REPO', `${posix(dir)} is not inside a git repository, so it has no worktrees.`)
    throw codedError('GIT_FAILED', `git worktree list failed: ${gitErrorText(r)}`)
  }
  const out = []
  let cur = null
  for (const line of r.stdout.split(/\r?\n/)) {
    if (!line.trim()) {
      if (cur) out.push(cur)
      cur = null
      continue
    }
    const sp = line.indexOf(' ')
    const key = sp === -1 ? line : line.slice(0, sp)
    const val = sp === -1 ? '' : line.slice(sp + 1)
    if (key === 'worktree') {
      if (cur) out.push(cur)
      let p = val
      try { p = norm(val) } catch { /* chemin illisible : tel quel */ }
      cur = { path: p, head: null, branch: null, detached: false, bare: false, locked: false, prunable: false }
    } else if (!cur) {
      continue
    } else if (key === 'HEAD') cur.head = val || null
    else if (key === 'branch') cur.branch = val.replace(/^refs\/heads\//, '') || null
    else if (key === 'detached') cur.detached = true
    else if (key === 'bare') cur.bare = true
    else if (key === 'locked') cur.locked = val || true
    else if (key === 'prunable') cur.prunable = val || true
  }
  if (cur) out.push(cur)
  out.forEach((w, i) => { w.main = i === 0 })
  return out
}

function hasWorktreesSegment(rel) {
  const segs = toPosix(rel).split('/').filter(Boolean)
  const eq = (a, b) => (isWin ? String(a).toLowerCase() === b : a === b)
  for (let i = 0; i < segs.length - 1; i++) if (eq(segs[i], '.hector') && eq(segs[i + 1], 'worktrees')) return true
  return false
}

/**
 * Worktree de `list` désigné par `target` : le worktree lui-même, ou celui qui contient ce
 * dossier (le plus profond). Un chemin sous `.hector/worktrees/` d'un autre worktree ne
 * désigne pas ce dernier (dossier physiquement dedans, mais pas son contenu).
 */
function findWorktree(list, target) {
  if (!target || !Array.isArray(list)) return null
  const exact = list.find((w) => sameDir(w.path, target))
  if (exact) return exact
  let best = null
  for (const w of list) {
    if (w.bare || !insideDir(target, w.path)) continue
    const rel = path.relative(realpath(w.path), realpath(target))
    if (rel.startsWith('..') || hasWorktreesSegment(rel) || hasWorktreesSegment(path.relative(w.path, target))) continue
    if (!best || w.path.length > best.path.length) best = w
  }
  return best
}

// ---------------------------------------------------------------------------------------
// Noms

const ADJECTIVES = ['amber', 'brave', 'bright', 'calm', 'clever', 'cosmic', 'crisp', 'eager', 'fancy', 'gentle', 'golden', 'happy', 'jolly', 'keen', 'lively', 'lucky', 'mellow', 'nimble', 'noble', 'quiet', 'rapid', 'shiny', 'silver', 'snowy', 'sunny', 'swift', 'tidy', 'vivid', 'witty', 'zesty']
const NOUNS = ['badger', 'beacon', 'bison', 'brook', 'cedar', 'comet', 'falcon', 'fern', 'fox', 'harbor', 'heron', 'island', 'lark', 'lynx', 'maple', 'meadow', 'otter', 'owl', 'panda', 'pine', 'puffin', 'raven', 'river', 'robin', 'sparrow', 'summit', 'tiger', 'walrus', 'willow', 'wren']

const pick = (list) => list[crypto.randomInt(list.length)]

/** Nom lisible aléatoire : « swift-otter-3fa2 ». */
function generateName() {
  return `${pick(ADJECTIVES)}-${pick(NOUNS)}-${crypto.randomBytes(2).toString('hex')}`
}

/**
 * Nom de worktree sûr (dossier Windows et nom de branche git) : minuscules ASCII, chiffres,
 * « . », « _ », « - » ; accents retirés, le reste devient « - » ; '' si rien ne reste.
 */
function sanitizeName(raw) {
  let s = String(raw ?? '').normalize('NFKD').replace(/[̀-ͯ]/g, '').toLowerCase().trim()
  s = s.replace(/[^a-z0-9._-]+/g, '-')
  s = s.replace(/\.{2,}/g, '.').replace(/-{2,}/g, '-')
  s = s.replace(/^[._-]+|[._-]+$/g, '')
  if (s.length > NAME_MAX) s = s.slice(0, NAME_MAX).replace(/[._-]+$/, '')
  s = s.replace(/\.lock$/, '').replace(/[._-]+$/, '')
  // Noms réservés de Windows (CON, NUL, COM1…), même avec une extension.
  if (/^(con|prn|aux|nul|com[0-9]|lpt[0-9])(\..*)?$/.test(s)) s = `${s}-wt`
  return s
}

/**
 * État d'un nom : libre, ou pris (dossier, worktree enregistré ou branche existante).
 * @returns {Promise<{ taken: boolean, reason?: 'worktree'|'folder'|'branch', path, branch }>}
 */
async function nameStatus(root, name, { list = null, signal = null } = {}) {
  const dir = path.join(worktreesDir(root), name)
  const branch = BRANCH_PREFIX + name
  const registered = (list || []).find((w) => sameDir(w.path, dir))
  if (registered) return { taken: true, reason: 'worktree', path: dir, branch: registered.branch || branch, prunable: !!registered.prunable }
  if (fs.existsSync(dir)) return { taken: true, reason: 'folder', path: dir, branch }
  if (await branchExists(root, branch, { signal })) return { taken: true, reason: 'branch', path: dir, branch }
  return { taken: false, path: dir, branch }
}

function takenMessage(st, name) {
  if (st.reason === 'worktree') {
    return st.prunable
      ? `A worktree named "${name}" is still registered at ${posix(st.path)} but its folder is missing. Choose another name (or run git worktree prune to forget it).`
      : `A worktree named "${name}" already exists at ${posix(st.path)} (branch ${st.branch}). To continue working in it, call EnterWorktree with path: "${posix(st.path)}". To start fresh, call EnterWorktree with another name.`
  }
  if (st.reason === 'folder') return `The folder ${posix(st.path)} already exists and is not a git worktree. Choose another name.`
  return `The branch ${st.branch} already exists (probably kept from an earlier worktree). Choose another name, or merge or delete that branch first.`
}

/**
 * Choisit le nom d'un nouveau worktree.
 * onTaken : 'error' (nom demandé déjà pris → Error NAME_TAKEN) ou 'suffix' (suffixe aléatoire).
 * @returns {Promise<{ name, generated: boolean, sanitized: boolean, requested: string|null }>}
 */
async function chooseName({ root, name = null, onTaken = 'error', signal = null } = {}) {
  const requested = name === null || name === undefined || String(name).trim() === '' ? null : String(name)
  let list = []
  try { list = await listWorktrees(root, { signal }) } catch (err) { if (err.code === 'GIT_MISSING' || err.code === 'NOT_A_REPO') throw err }
  const wanted = requested !== null ? sanitizeName(requested) : ''
  if (wanted) {
    const st = await nameStatus(root, wanted, { list, signal })
    if (!st.taken) return { name: wanted, generated: false, sanitized: wanted !== requested, requested }
    if (onTaken !== 'suffix') throw codedError('NAME_TAKEN', takenMessage(st, wanted))
    for (let i = 0; i < 20; i++) {
      const alt = sanitizeName(`${wanted.slice(0, NAME_MAX - 5)}-${crypto.randomBytes(2).toString('hex')}`)
      if (!(await nameStatus(root, alt, { list, signal })).taken) return { name: alt, generated: false, sanitized: true, requested }
    }
    throw codedError('NAME_TAKEN', takenMessage(st, wanted))
  }
  for (let i = 0; i < 30; i++) {
    const gen = generateName()
    if (!(await nameStatus(root, gen, { list, signal })).taken) return { name: gen, generated: true, sanitized: requested !== null, requested }
  }
  throw codedError('NAME_TAKEN', 'Could not find a free worktree name. Pass an explicit name.')
}

// ---------------------------------------------------------------------------------------
// Fichier info/exclude

function escapeIgnore(rel) {
  return toPosix(rel).replace(/[\\*?[\]!#]/g, (c) => `\\${c}`).replace(/ $/, '\\ ')
}

/** Motif d'exclusion (relatif à la racine du dépôt) du dossier des worktrees du projet. */
function excludePattern(toplevel, root) {
  let rel = path.relative(realpath(toplevel), realpath(root))
  if (!rel || rel.startsWith('..') || path.isAbsolute(rel)) rel = path.relative(toplevel, root)
  if (rel.startsWith('..') || path.isAbsolute(rel)) rel = ''
  return `/${rel ? `${escapeIgnore(rel)}/` : ''}.hector/worktrees/`
}

/**
 * Ajoute le motif des worktrees à `<commonDir>/info/exclude` (idempotent).
 * @returns {{ file, pattern, added: boolean }}
 */
function ensureExcluded({ commonDir, toplevel, root }) {
  const pattern = excludePattern(toplevel, root)
  const file = path.join(commonDir, 'info', 'exclude')
  let text = ''
  try {
    text = fs.readFileSync(file, 'utf8')
  } catch (err) {
    if (err.code !== 'ENOENT') throw err
  }
  if (text.split(/\r?\n/).some((l) => l.trim() === pattern)) return { file, pattern, added: false }
  fs.mkdirSync(path.dirname(file), { recursive: true })
  const sep = text && !/\n$/.test(text) ? (/\r\n/.test(text) ? '\r\n' : '\n') : ''
  fs.appendFileSync(file, `${sep}# Hector Code worktrees (EnterWorktree, isolated agents)\n${pattern}\n`)
  return { file, pattern, added: true }
}

// ---------------------------------------------------------------------------------------
// Verrou par dépôt (créations et suppressions concurrentes : agents en arrière-plan)

const locks = new Map()

function withRepoLock(key, fn) {
  const k = isWin ? String(key).toLowerCase() : String(key)
  const prev = locks.get(k) || Promise.resolve()
  const run = prev.catch(() => {}).then(fn)
  const tail = run.then(() => {}, () => {})
  locks.set(k, tail)
  tail.then(() => { if (locks.get(k) === tail) locks.delete(k) })
  return run
}

// ---------------------------------------------------------------------------------------
// Création

/** Dossier de travail équivalent à la racine du projet dans un worktree (sous-dossier d'un dépôt). */
function workdirIn(worktreePath, toplevel, root) {
  let rel = path.relative(realpath(toplevel), realpath(root))
  if (!rel || rel.startsWith('..') || path.isAbsolute(rel)) rel = path.relative(toplevel, root)
  if (!rel || rel.startsWith('..') || path.isAbsolute(rel)) return worktreePath
  const sub = path.join(worktreePath, rel)
  return isDirectory(sub) ? sub : worktreePath
}

/**
 * Dossier dont le HEAD sert de point de départ : `from` s'il appartient au même dépôt
 * (worktree où travaille la session), sinon la racine du projet.
 */
async function baseDirFor(projectRoot, repo, from, signal) {
  if (!hasPath(from) || !isDirectory(from)) return projectRoot
  let dir
  try { dir = norm(from) } catch { return projectRoot }
  if (sameDir(dir, projectRoot)) return projectRoot
  try {
    const other = await repoInfo(dir, { signal })
    return sameDir(other.commonDir, repo.commonDir) ? dir : projectRoot
  } catch {
    return projectRoot
  }
}

/**
 * Crée `<root>/.hector/worktrees/<nom>` sur une nouvelle branche `hector/<nom>` partie de HEAD.
 * @param {{ root: string, name?: string|null, onTaken?: 'error'|'suffix', from?: string|null, signal?: AbortSignal }} opts
 *   from : dossier (du même dépôt) dont le HEAD sert de départ ; défaut : la racine du projet.
 * @returns {Promise<{ path, worktreePath, branch, base, baseBranch, name, requestedName, generated, sanitized, created: true, exclude }>}
 *   path : dossier de travail (= worktreePath, ou son sous-dossier équivalent à `root`).
 */
async function createWorktree({ root, name = null, onTaken = 'error', from = null, signal = null } = {}) {
  const projectRoot = norm(root)
  const repo = await repoInfo(projectRoot, { signal })
  const baseDir = await baseDirFor(projectRoot, repo, from, signal)
  const base = await headCommit(baseDir, { signal })
  throwIfAborted(signal)
  if (!base) {
    throw codedError('NO_COMMIT', `The repository at ${posix(repo.toplevel)} has no commit yet (HEAD does not point to a commit), and a worktree must start from a commit. Make a first commit, then try again.`)
  }
  const baseBranch = await currentBranch(baseDir, { signal })
  return withRepoLock(repo.commonDir, async () => {
    const chosen = await chooseName({ root: projectRoot, name, onTaken, signal })
    const dir = path.join(worktreesDir(projectRoot), chosen.name)
    const branch = BRANCH_PREFIX + chosen.name
    let exclude = null
    try {
      exclude = ensureExcluded({ commonDir: repo.commonDir, toplevel: repo.toplevel, root: projectRoot })
    } catch (err) {
      exclude = { error: err.message }
    }
    fs.mkdirSync(worktreesDir(projectRoot), { recursive: true })
    const r = await runGit(['worktree', 'add', '-b', branch, dir, base], { cwd: projectRoot, signal, timeoutMs: CHANGE_TIMEOUT_MS })
    if (!r.ok) {
      // Échec (ou interruption) : ne rien laisser de partiel.
      await runGit(['worktree', 'prune'], { cwd: projectRoot })
      try { if (isDirectory(dir) && !fs.existsSync(path.join(dir, '.git'))) fs.rmSync(dir, { recursive: true, force: true, maxRetries: 2 }) } catch { /* reste signalé par git */ }
      if (await branchExists(projectRoot, branch) && !(await listWorktrees(projectRoot).catch(() => [])).some((w) => w.branch === branch)) {
        await runGit(['branch', '-D', branch], { cwd: projectRoot })
      }
      throwIfAborted(signal)
      throw codedError('GIT_FAILED', `git could not create the worktree ${posix(dir)}: ${gitErrorText(r)}`)
    }
    return {
      path: workdirIn(dir, repo.toplevel, projectRoot),
      worktreePath: dir,
      branch,
      base,
      baseBranch,
      name: chosen.name,
      requestedName: chosen.requested,
      generated: chosen.generated,
      sanitized: chosen.sanitized,
      created: true,
      exclude,
    }
  })
}

// ---------------------------------------------------------------------------------------
// Travail en jeu

/** Commits de `tip` absents de `base` et du HEAD du dépôt principal (`root`) ; null si invérifiable. */
async function uniqueCommits({ root, cwd, tip, base, signal = null }) {
  const mainHead = await headCommit(root, { signal })
  const count = async (excl) => {
    const r = await runGit(['rev-list', '--count', tip, ...excl.map((x) => `^${x}`), '--'], { cwd, signal })
    if (!r.ok) return { count: null, error: `git rev-list failed: ${gitErrorText(r)}` }
    const n = Number.parseInt(r.stdout.trim(), 10)
    return Number.isFinite(n) ? { count: n, error: null } : { count: null, error: 'unexpected git rev-list output' }
  }
  const refs = [base, mainHead].filter(Boolean)
  if (!refs.length) return { count: null, error: 'no reference commit to compare with' }
  const first = await count(refs)
  // Base disparue (historique réécrit, gc) : comparaison au seul HEAD du dépôt principal.
  if (first.count === null && base && mainHead && !(await revExists(cwd, base, { signal }))) return count([mainHead])
  return first
}

/**
 * Travail qui serait perdu en supprimant le worktree : modifications non validées (fichiers
 * non suivis compris) et commits absents de la base comme du HEAD du dépôt principal (une
 * branche fusionnée n'a donc plus rien en jeu).
 * @param {{ root: string, path: string, base?: string|null, branch?: string|null, signal?: AbortSignal }} opts
 *   root : racine du projet (dépôt principal) ; path : racine du worktree.
 * @returns {Promise<{ uncommitted: string[], commits: number|null, missing: boolean, any: boolean, error: string|null }>}
 *   any : vrai aussi quand le travail n'a pas pu être vérifié (prudence).
 */
async function workAtRisk({ root, path: wtPath, base = null, branch = null, signal = null } = {}) {
  requireGit()
  const exists = isDirectory(wtPath)
  const projectRoot = root ? norm(root) : wtPath
  let uncommitted = []
  let error = null
  // Sans worktree ni dépôt principal lisible, rien n'est vérifiable : prudence.
  if (!exists && !isDirectory(projectRoot)) {
    return { uncommitted, commits: null, missing: true, any: true, error: `neither the worktree nor the project folder ${posix(projectRoot)} exists` }
  }
  if (exists) {
    const st = await runGit(['status', '--porcelain', '--untracked-files=normal'], { cwd: wtPath, signal })
    throwIfAborted(signal)
    if (st.ok) uncommitted = st.stdout.split(/\r?\n/).filter((l) => l.trim())
    else error = `git status failed: ${gitErrorText(st)}`
  }
  let commits = 0
  const tip = exists ? 'HEAD' : branch && await branchExists(projectRoot, branch, { signal }) ? `refs/heads/${branch}` : null
  if (tip) {
    const u = await uniqueCommits({ root: projectRoot, cwd: exists ? wtPath : projectRoot, tip, base, signal })
    throwIfAborted(signal)
    commits = u.count
    if (u.error) error = error ? `${error}; ${u.error}` : u.error
  }
  return { uncommitted, commits, missing: !exists, any: uncommitted.length > 0 || commits === null || commits > 0 || !!error, error }
}

/** Description anglaise du travail en jeu (refus de suppression, résultat d'un agent). */
function describeRisk(risk, branch) {
  const lines = []
  if (risk.uncommitted?.length) {
    const n = risk.uncommitted.length
    lines.push(`- ${n} uncommitted change${n > 1 ? 's' : ''} (git status --porcelain):`)
    for (const l of risk.uncommitted.slice(0, STATUS_SHOWN)) lines.push(`    ${l}`)
    if (n > STATUS_SHOWN) lines.push(`    … and ${n - STATUS_SHOWN} more`)
  }
  if (risk.commits) lines.push(`- ${risk.commits} commit${risk.commits > 1 ? 's' : ''} on ${branch || 'the worktree HEAD'} that ${risk.commits > 1 ? 'are' : 'is'} not on the original branch`)
  if (risk.error) lines.push(`- the work could not be fully checked (${risk.error}): assume there is work to lose`)
  return lines.join('\n')
}

// ---------------------------------------------------------------------------------------
// Suppression

/**
 * Supprime un worktree (et sa branche `hector/…`) s'il n'a pas de travail en jeu, ou si
 * `discard` est vrai.
 * @param {{ root: string, path: string, branch?: string|null, base?: string|null, discard?: boolean, signal?: AbortSignal }} opts
 *   root : racine du projet ; path : racine du worktree.
 * @returns {Promise<{ removed: boolean, refused: boolean, branchDeleted: boolean, branchKept: string|null, risk, error: string|null }>}
 */
async function removeWorktree({ root, path: wtPath, branch = null, base = null, discard = false, signal = null } = {}) {
  requireGit()
  const projectRoot = norm(root)
  const target = norm(wtPath)
  let lockKey = projectRoot
  try { lockKey = (await repoInfo(projectRoot, { signal })).commonDir } catch { /* dépôt illisible : verrou par racine */ }
  return withRepoLock(lockKey, async () => {
    const list = await listWorktrees(projectRoot, { signal }).catch(() => [])
    if (list.length && sameDir(list[0].path, target)) {
      return { removed: false, refused: false, branchDeleted: false, branchKept: null, risk: null, error: `${posix(target)} is the main working tree of the repository: it is never removed.` }
    }
    const risk = await workAtRisk({ root: projectRoot, path: target, base, branch, signal })
    if (risk.any && !discard) return { removed: false, refused: true, branchDeleted: false, branchKept: null, risk, error: null }
    let removed = false
    let error = null
    if (isDirectory(target)) {
      const r = await runGit(['worktree', 'remove', '--force', target], { cwd: projectRoot, signal, timeoutMs: CHANGE_TIMEOUT_MS })
      if (r.ok) removed = true
      else {
        error = gitErrorText(r)
        // Repli (fichier verrouillé à la fin d'une suppression partielle…) : seulement dans
        // .hector/worktrees, jamais ailleurs.
        if (r.code !== 'ABORT_ERR' && isManagedPath(target, projectRoot) && !/locked/i.test(r.stderr)) {
          try {
            fs.rmSync(target, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 })
          } catch (err) {
            error += `; deleting the folder failed too (${err.code || err.message})`
          }
          await runGit(['worktree', 'prune'], { cwd: projectRoot })
          removed = !fs.existsSync(target)
          if (removed) error = null
        }
      }
    } else {
      // Dossier déjà supprimé : on oublie l'entrée administrative.
      await runGit(['worktree', 'prune'], { cwd: projectRoot })
      removed = true
    }
    throwIfAborted(signal)
    let branchDeleted = false
    let branchKept = null
    if (removed && branch) {
      if (!branch.startsWith(BRANCH_PREFIX)) branchKept = 'not created by Hector'
      else if (await branchExists(projectRoot, branch, { signal })) {
        const u = await uniqueCommits({ root: projectRoot, cwd: projectRoot, tip: `refs/heads/${branch}`, base, signal })
        if (u.count === 0 || discard) {
          const d = await runGit(['branch', '-D', branch], { cwd: projectRoot, signal })
          branchDeleted = d.ok
          if (!d.ok) branchKept = gitErrorText(d)
        } else {
          branchKept = u.count === null ? `its commits could not be checked (${u.error})` : `it has ${u.count} commit${u.count > 1 ? 's' : ''} not on the original branch`
        }
      }
    }
    return { removed, refused: false, branchDeleted, branchKept, risk, error }
  })
}

// ---------------------------------------------------------------------------------------
// Isolation des sous-agents (engine.js)

/**
 * Worktree temporaire d'un sous-agent : `<root>/.hector/worktrees/agent-<id>` sur la branche
 * `hector/agent-<id>` (suffixe aléatoire si le nom est déjà pris, par exemple par le worktree
 * gardé d'une autre session). Lève une Error actionnable si c'est impossible.
 * `from` (facultatif) : worktree où travaille la session (EnterWorktree), dont le HEAD sert
 * alors de départ ; sans lui, l'agent part du HEAD de la racine du projet.
 * @returns {Promise<{ path, branch, base, worktreePath, name }>}
 */
async function createAgentWorktree({ root, id, from = null, signal = null } = {}) {
  const suffix = sanitizeName(String(id || '').replace(/^agent[_-]?/i, '')) || crypto.randomBytes(2).toString('hex')
  try {
    const info = await createWorktree({ root, name: `agent-${suffix}`, onTaken: 'suffix', from, signal })
    return { path: info.path, branch: info.branch, base: info.base, worktreePath: info.worktreePath, name: info.name }
  } catch (err) {
    if (signal?.aborted || err.code === 'ABORT_ERR') throw err
    throw codedError(err.code || 'GIT_FAILED', `Worktree isolation failed: ${err.message} Run the agent without isolation: "worktree" instead.`)
  }
}

/**
 * Fin d'un sous-agent isolé : sans changement (rien de non validé, aucun nouveau commit), le
 * worktree et sa branche sont supprimés ; sinon ils sont gardés. Ne lève jamais : un
 * nettoyage raté rend `kept: true` avec `error`.
 * @returns {Promise<{ path, branch, base, changed: boolean, kept: boolean, uncommitted?: number, commits?: number|null, worktreePath?, error? }>}
 */
async function finishAgentWorktree({ root, path: wdPath, branch = null, base = null, worktreePath = null } = {}) {
  const info = { path: wdPath, branch, base, ...(worktreePath && !sameDir(worktreePath, wdPath) ? { worktreePath } : {}) }
  if (!hasPath(wdPath) && !hasPath(worktreePath)) return { ...info, changed: true, kept: true, error: 'no worktree path was given' }
  try {
    const projectRoot = root ? norm(root) : projectRootFromPath(worktreePath || wdPath)
    const wt = norm(worktreePath || wdPath)
    const risk = await workAtRisk({ root: projectRoot, path: wt, base, branch })
    const counts = { uncommitted: risk.uncommitted.length, commits: risk.commits }
    if (risk.any) {
      return { ...info, ...counts, changed: true, kept: true, ...(risk.error ? { error: risk.error } : {}) }
    }
    const res = await removeWorktree({ root: projectRoot, path: wt, branch, base, discard: false })
    if (!res.removed) {
      return { ...info, ...counts, changed: !!res.refused, kept: true, error: res.error || 'the worktree could not be removed' }
    }
    return { ...info, ...counts, changed: false, kept: false, ...(res.branchKept && branch ? { error: `branch ${branch} kept: ${res.branchKept}` } : {}) }
  } catch (err) {
    return { ...info, changed: true, kept: true, error: err?.message || String(err) }
  }
}

module.exports = {
  // exécutable et appels git
  findGit,
  setGitExecutable,
  runGit,
  gitErrorText,
  GIT_MISSING,
  // dépôt
  repoInfo,
  isGitRepo,
  headCommit,
  currentBranch,
  mergeBase,
  branchExists,
  listWorktrees,
  findWorktree,
  // chemins
  worktreesDir,
  isManagedPath,
  projectRootFromPath,
  sameDir,
  insideDir,
  workdirIn,
  // noms
  sanitizeName,
  generateName,
  chooseName,
  // exclusion
  excludePattern,
  ensureExcluded,
  // opérations
  createWorktree,
  workAtRisk,
  describeRisk,
  removeWorktree,
  // sous-agents
  createAgentWorktree,
  finishAgentWorktree,
  BRANCH_PREFIX,
  WORKTREES_DIR,
}
