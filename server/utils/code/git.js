'use strict'

// Git dans Hector Code (panneau « Git », contrat docs/contrat-git.md) : état du dépôt, diffs,
// indexation, commits, branches, échanges avec le dépôt distant. Le client ne lance jamais
// git : il demande, ce module exécute l'exécutable git de l'utilisateur (sa configuration,
// ses hooks, ses identifiants) et rend des données prêtes à afficher.
//
// Sûreté :
//   - les chemins reçus sont comparés à l'état du dépôt : rien n'est indexé, ni surtout
//     abandonné, qui n'y figure pas ; ils sont passés tels quels (`--literal-pathspecs`) ;
//   - lire l'état d'un dossier téléchargé n'exécute rien de sa configuration (fsmonitor,
//     diff externe, textconv, signature) ; les hooks ne tournent que sur un commit, une
//     fusion ou un envoi demandés par l'utilisateur ;
//   - jamais d'envoi forcé, jamais de question posée dans un terminal invisible ;
//   - une seule opération qui modifie le dépôt à la fois.

const fs = require('node:fs')
const fsp = require('node:fs/promises')
const path = require('node:path')
const { execFile } = require('node:child_process')
const { findGit, setGitExecutable } = require('./worktree')
const { MAX_LINE_CHARS, computeDiff } = require('./diff')
const { isWin, normalizeInputPath, isInside } = require('./paths')

const QUERY_MS = 30 * 1000
// Un hook de commit peut lancer toute une suite de tests, un envoi peut être long.
const CHANGE_MS = 10 * 60 * 1000
const MAX_BUFFER = 32 * 1024 * 1024
const MAX_FILES = 2000
const MAX_DIFF_LINES = 5000
const MAX_TEXT_FILE = 2 * 1024 * 1024
// Fichiers nouveaux dont on compte les lignes (lus un par un).
const MAX_COUNTED = 300
const MAX_LOG = 200
const MAX_MESSAGE = 100000
const REV_RE = /^[0-9a-f]{7,64}$/i

/** Erreur montrée à l'utilisateur : message en français, code stable, sortie de git. */
class GitError extends Error {
  constructor(code, message, { status = 409, detail = '' } = {}) {
    super(message)
    this.code = code
    this.status = status
    this.detail = detail
  }
}

// ---------------------------------------------------------------------------------------
// Exécution

const SAFE = ['-c', 'core.quotepath=false', '-c', 'color.ui=false', '-c', 'core.fsmonitor=false', '-c', 'log.showSignature=false', '-c', 'advice.detachedHead=false', ...(isWin ? ['-c', 'core.longpaths=true'] : [])]

// Le dépôt ouvert vient peut-être d'ailleurs (dossier téléchargé, `.git/config` compris) et son
// état est lu dès l'ouverture de la session. Une lecture ne doit donc rien lancer de ce qu'il
// configure. Pas de réseau non plus : un clone partiel irait chercher ce qui lui manque avec
// ses propres commandes (`core.sshCommand`, `uploadpack`).
const READ_ENV = { GIT_OPTIONAL_LOCKS: '0', GIT_NO_LAZY_FETCH: '1', GIT_ALLOW_PROTOCOL: 'none' }

// Sous-module : ses modifications internes ne se commitent pas d'ici, et les lire lancerait git
// avec sa configuration à lui. Seul le commit qu'il désigne est comparé.
const TREE = ['--ignore-submodules=dirty']

// Commandes de Git LFS telles que `git lfs install --local` les écrit : connues, donc permises.
const LFS_RE = /^git-lfs (?:clean -- %f|smudge (?:--skip )?-- %f|filter-process(?: --skip)?)$/

/**
 * Options à placer avant `status` ou un `diff` des fichiers du dossier : coupent les filtres
 * (`filter.*.clean`, `process`…) que le dépôt définit lui-même, que git lancerait pour comparer
 * un fichier modifié. Ceux de l'utilisateur (Git LFS…) restent, sauf si le dépôt leur ajoute des
 * commandes (`lfs.extension.*`). Réglages illisibles : la lecture est refusée.
 */
async function filterGuards(cwd) {
  // Toute la liste, triée ici : une expression donnée à git ne verrait pas un nom aux octets invalides.
  const r = await run(cwd, ['config', '--show-scope', '-z', '--list'])
  // La sortie peut contenir un jeton (`http.extraheader`, adresse d'un dépôt) : jamais dans l'erreur.
  if (!r.ok) throw failure({ ...r, stdout: '' }, 'Git ne peut pas lire la configuration de ce dépôt.')
  const all = new Set()
  const cut = new Set()
  let extended = false
  const records = r.stdout.split('\0')
  for (let i = 0; i + 1 < records.length; i += 2) {
    const own = !['system', 'global', 'command'].includes(records[i])
    const nl = records[i + 1].indexOf('\n')
    const key = nl < 0 ? records[i + 1] : records[i + 1].slice(0, nl)
    const value = nl < 0 ? '' : records[i + 1].slice(nl + 1)
    if (own && /^lfs\.extension\./i.test(key)) extended = true
    const m = /^filter\.([\s\S]*)\.(clean|smudge|process|required)$/.exec(key)
    if (!m) continue
    all.add(m[1])
    if (own && m[2] !== 'required' && !LFS_RE.test(value)) cut.add(m[1])
  }
  const names = [...(extended ? all : cut)]
  // Un tel nom échapperait à la protection : `-c` coupe au premier « = », et des octets hors UTF-8
  // (lus U+FFFD) ne peuvent pas être rendus à git tels quels.
  if (names.some((n) => /[=\uFFFD]/.test(n))) throw new GitError('refused', 'Ce dépôt définit un filtre au nom inhabituel : par prudence, HectorLLM ne le lit pas.')
  return names.flatMap((n) => ['clean=', 'smudge=', 'process=', 'required=false'].flatMap((v) => ['-c', `filter.${n}.${v}`]))
}

/** Lance git sans jamais lever : { ok, code, stdout, stderr }. `input` : entrée standard. */
function run(cwd, args, { input = null, timeoutMs = QUERY_MS, signal = null, env = {}, write = false } = {}) {
  return new Promise((resolve) => {
    const exe = findGit()
    if (!exe) return resolve({ ok: false, code: 'ENOENT', stdout: '', stderr: '' })
    let child
    try {
      child = execFile(exe, [...SAFE, '--literal-pathspecs', ...args], {
        cwd,
        timeout: timeoutMs,
        windowsHide: true,
        maxBuffer: MAX_BUFFER,
        encoding: 'utf8',
        ...(signal ? { signal } : {}),
        env: {
          ...process.env,
          GIT_TERMINAL_PROMPT: '0',
          GIT_PAGER: 'cat',
          // Aucun éditeur ne peut s'ouvrir ici : le message proposé par git est gardé.
          GIT_EDITOR: 'true',
          GIT_SEQUENCE_EDITOR: 'true',
          LC_ALL: 'C.UTF-8',
          LANGUAGE: 'en',
          // Une lecture ne prend pas non plus le verrou de l'index (le modèle travaille peut-être).
          ...(write ? {} : READ_ENV),
          ...env,
        },
      }, (err, stdout, stderr) => {
        const out = { stdout: String(stdout || ''), stderr: String(stderr || '') }
        if (!err) return resolve({ ok: true, code: 0, ...out })
        let code = err.code
        if (err.name === 'AbortError' || signal?.aborted) code = 'ABORT_ERR'
        else if (err.code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') code = 'EMAXBUFFER'
        else if (err.killed) code = 'ETIMEDOUT'
        resolve({ ok: false, code, ...out })
      })
    } catch (err) {
      return resolve({ ok: false, code: err?.code || 'EFAIL', stdout: '', stderr: String(err?.message || '') })
    }
    child.stdin?.on('error', () => { /* git a fini avant d'avoir tout lu */ })
    child.stdin?.end(input ?? '')
  })
}

/** Sortie d'erreur de git, bornée, sans les conseils (`hint:`). */
function rawError(res) {
  const lines = `${res.stderr || ''}\n${res.ok ? '' : res.stdout || ''}`.split(/\r?\n/).map((l) => l.trimEnd()).filter((l) => l.trim() && !/^hint:/.test(l))
  const text = hideCredentials(lines.slice(0, 40).join('\n'))
  return text.length > 4000 ? `${text.slice(0, 4000)}…` : text
}

// Échecs courants : [motif, code, message]. Le premier qui correspond gagne ; la sortie de
// git reste jointe (`detail`).
const FAILURES = [
  [/dubious ownership|safe\.directory/i, 'refused', 'Git refuse ce dossier, qui appartient à un autre utilisateur de l’ordinateur. Pour l’autoriser : git config --global --add safe.directory <dossier>.'],
  [/index\.lock|Another git process seems to be running/i, 'locked', 'Une autre commande git travaille dans ce dépôt. Réessayez dans un instant.'],
  [/Please tell me who you are|unable to auto-detect email|empty ident name|user\.useConfigOnly/i, 'identity', 'Git ne sait pas qui signe ce commit : indiquez votre nom et votre adresse e-mail.'],
  [/Permission denied \(publickey|Authentication failed|could not read (?:Username|Password)|Invalid username or (?:password|token)|HTTP Basic: Access denied|terminal prompts disabled/i, 'auth', 'Le dépôt distant a refusé la connexion. Vérifiez vos identifiants (gestionnaire d’identifiants de Git, clé SSH ou jeton d’accès).'],
  [/lazy fetching disabled|promisor remote/i, 'partial', 'Ce dépôt est un clone partiel : ces versions ne sont pas sur cet ordinateur. Affichez-les une fois depuis un terminal (git show) pour les télécharger.'],
  [/Repository not found|does not appear to be a git repository|repository '.*' not found/i, 'remote', 'Dépôt distant introuvable : vérifiez son adresse et vos droits.'],
  [/Could not resolve host|unable to access|Connection (?:refused|timed out|reset)|Network is unreachable|Could not read from remote repository/i, 'network', 'Le dépôt distant est injoignable. Vérifiez votre connexion et l’adresse du dépôt.'],
  [/Host key verification failed/i, 'auth', 'Le serveur SSH n’est pas encore connu de cet ordinateur : connectez-vous-y une fois depuis un terminal pour accepter sa clé.'],
  [/GH013|push declined due to repository rule|GH006|protected branch|pre-receive hook declined/i, 'protected', 'Le dépôt distant a refusé l’envoi à cause de ses propres règles (branche protégée, secret détecté…).'],
  [/non-fast-forward|fetch first|\[rejected\]/i, 'behind', 'Le dépôt distant contient des commits que vous n’avez pas : récupérez-les, puis poussez de nouveau.'],
  [/Not possible to fast-forward|Need to specify how to reconcile|divergent branches|have diverged/i, 'diverged', 'Votre branche et celle du dépôt distant ont chacune de nouveaux commits.'],
  [/would be overwritten by|commit your changes or stash them|cannot pull with rebase|You have unstaged changes|Your index contains uncommitted changes/i, 'dirty', 'Des modifications en cours seraient écrasées : commitez-les ou abandonnez-les d’abord.'],
  [/already (?:checked out|used by worktree) at/i, 'elsewhere', 'Cette branche est déjà ouverte dans un autre dossier de travail (worktree).'],
  [/a branch named .* already exists/i, 'exists', 'Une branche porte déjà ce nom.'],
  [/^CONFLICT|Automatic merge failed|could not apply|fix conflicts/im, 'conflict', 'Des fichiers sont en conflit : corrigez-les, puis terminez l’opération.'],
  [/nothing to commit|no changes added to commit|nothing added to commit/i, 'nothing', 'Il n’y a rien à commiter.'],
  [/unmerged files|needs merge|you need to resolve your current index|not possible because you have unmerged/i, 'conflict', 'Des fichiers sont encore en conflit : corrigez-les d’abord.'],
]

/** Traduit un échec de git en erreur lisible. `fallback` : message sinon. */
function failure(res, fallback) {
  const detail = rawError(res)
  if (res.code === 'ENOENT') return new GitError('missing', 'Git n’est pas installé, ou HectorLLM ne le trouve pas. Installez-le depuis git-scm.com, puis relancez HectorLLM.', { status: 503 })
  if (res.code === 'ETIMEDOUT') return new GitError('timeout', 'Git n’a pas répondu à temps.', { status: 504, detail })
  if (res.code === 'ABORT_ERR') return new GitError('aborted', 'Opération arrêtée.', { detail })
  if (res.code === 'EMAXBUFFER') return new GitError('too_large', 'La réponse de git est trop volumineuse.', { detail })
  const text = `${res.stderr}\n${res.stdout}`
  for (const [re, code, message] of FAILURES) if (re.test(text)) return new GitError(code, message, { detail })
  return new GitError('failed', fallback, { detail })
}

async function must(cwd, args, opts, fallback) {
  const res = await run(cwd, args, opts)
  if (!res.ok) throw failure(res, fallback)
  return res
}

// ---------------------------------------------------------------------------------------
// Une opération à la fois par dépôt

const queues = new Map()

/** Exécute `fn` après les opérations déjà demandées sur le même dépôt. */
function serial(key, fn) {
  const k = isWin ? key.toLowerCase() : key
  const next = (queues.get(k) || Promise.resolve()).catch(() => {}).then(fn)
  queues.set(k, next)
  const done = () => { if (queues.get(k) === next) queues.delete(k) }
  next.then(done, done)
  return next
}

// ---------------------------------------------------------------------------------------
// Dépôt

/** Dépôt qui contient `dir`, ou null. Lève si git est absent ou refuse le dossier. */
async function locate(dir) {
  const r = await run(dir, ['rev-parse', '--is-inside-work-tree', '--show-toplevel', '--absolute-git-dir', '--git-common-dir'])
  if (!r.ok) {
    if (/not a git repository/i.test(r.stderr)) return null
    throw failure(r, 'Git ne peut pas lire ce dossier.')
  }
  const lines = r.stdout.split(/\r?\n/)
  if (lines[0] !== 'true' || !lines[1]) return null
  return {
    root: normalizeInputPath(lines[1]),
    gitDir: normalizeInputPath(lines[2]),
    commonDir: normalizeInputPath(path.resolve(dir, lines[3] || '.git')),
  }
}

async function requireRepo(dir) {
  const repo = await locate(dir)
  if (!repo) throw new GitError('not_a_repo', 'Ce dossier n’est pas un dépôt git.')
  return repo
}

/** Retire un identifiant glissé dans une adresse (`https://nom:jeton@hôte/…`). */
function hideCredentials(text) {
  return String(text || '').replace(/([a-z][a-z0-9+.-]*:\/\/)[^\s/@]+@/gi, '$1')
}

/** Adresse web d'un dépôt distant, et son genre d'hébergeur ; null si elle n'en a pas. */
function webAddress(url) {
  const s = String(url || '').trim()
  const m = /^(?:https?:\/\/(?:[^/@]+@)?|ssh:\/\/(?:[^/@]+@)?|git:\/\/|(?:[\w.-]+@)(?=[^/]+:))([\w.-]+)(?::\d+)?[/:](.+?)(?:\.git)?\/?$/i.exec(s)
  if (!m || !m[1].includes('.')) return null
  const host = m[1].toLowerCase()
  const url_ = `https://${host}/${m[2].replace(/^\/+/, '')}`
  const kind = host === 'github.com' || host.startsWith('github.') ? 'github' : host.includes('gitlab') ? 'gitlab' : host === 'bitbucket.org' ? 'bitbucket' : null
  return { url: url_, kind }
}

/** Page de création d'une demande de fusion pour `branch`, si l'hébergeur est connu. */
function pullRequestUrl(web, branch) {
  if (!web || !branch) return null
  const b = encodeURIComponent(branch)
  if (web.kind === 'github') return `${web.url}/compare/${b.replace(/%2F/gi, '/')}?expand=1`
  if (web.kind === 'gitlab') return `${web.url}/-/merge_requests/new?merge_request%5Bsource_branch%5D=${b}`
  if (web.kind === 'bitbucket') return `${web.url}/pull-requests/new?source=${b}`
  return null
}

async function remotesOf(root) {
  const r = await run(root, ['remote', '-v'])
  const out = []
  for (const line of r.stdout.split(/\r?\n/)) {
    const m = /^(\S+)\t(.+) \(fetch\)(?: \[.*\])?$/.exec(line)
    if (m) out.push({ name: m[1], url: hideCredentials(m[2]), web: webAddress(m[2]) })
  }
  return out
}

const config = async (root, key) => (await run(root, ['config', '--get', key])).stdout.trim() || null

/** Dépôt distant visé par un premier envoi. */
async function defaultRemote(root, remotes) {
  const wanted = await config(root, 'remote.pushDefault')
  return (remotes.find((r) => r.name === wanted) || remotes.find((r) => r.name === 'origin') || remotes[0])?.name || null
}

/** Opération commencée et pas finie (fusion, rebasage…), avec le message que git propose. */
async function operationOf(repo) {
  const has = (p) => fs.existsSync(path.join(repo.gitDir, p))
  const kind = has('rebase-merge') || has('rebase-apply') ? 'rebase'
    : has('MERGE_HEAD') ? 'merge'
      : has('CHERRY_PICK_HEAD') ? 'cherry-pick'
        : has('REVERT_HEAD') ? 'revert' : null
  if (!kind) return null
  let message = ''
  try {
    message = (await fsp.readFile(path.join(repo.gitDir, 'MERGE_MSG'), 'utf8')).split(/\r?\n/).filter((l) => !l.startsWith('#')).join('\n').trim()
  } catch { /* pas de message proposé */ }
  return { kind, message }
}

// ---------------------------------------------------------------------------------------
// État

// Fichiers qui contiennent d'ordinaire des secrets : signalés avant un commit, et leur
// contenu n'est jamais donné au modèle qui rédige le message.
const SECRET_RE = /(?:^|\/)(?:\.env(?:\.(?!example$|sample$|template$|dist$)[^/]+)?|\.npmrc|\.pypirc|\.netrc|id_(?:rsa|dsa|ecdsa|ed25519)|credentials(?:\.json)?|service[-_]account[^/]*\.json|[^/]+\.(?:pem|pfx|p12|key|keystore|jks|kdbx))$/i

/** Le nom de ce fichier annonce-t-il des secrets ? */
const looksSecret = (p) => SECRET_RE.test(p)

/** Lit `git status --porcelain=v2 -z --branch`. */
function parseStatus(text) {
  const head = { oid: null, branch: null, detached: false, upstream: null, ahead: 0, behind: 0, gone: false }
  const files = new Map()
  const records = text.split('\0')
  let upstreamCounted = false
  const add = (f) => {
    const known = files.get(f.path)
    // Retiré de l'index mais toujours sur le disque : deux lignes pour un même chemin.
    if (known) files.set(f.path, { ...known, staged: 'partial' })
    else files.set(f.path, f)
  }
  for (let i = 0; i < records.length; i++) {
    const rec = records[i]
    if (!rec) continue
    const tag = rec[0]
    if (tag === '#') {
      const [, key, ...rest] = rec.split(' ')
      const value = rest.join(' ')
      if (key === 'branch.oid') head.oid = value === '(initial)' ? null : value
      else if (key === 'branch.head') {
        if (value === '(detached)') head.detached = true
        else head.branch = value
      } else if (key === 'branch.upstream') head.upstream = value
      else if (key === 'branch.ab') {
        const m = /^\+(\d+) -(\d+)$/.exec(value)
        if (m) { head.ahead = Number(m[1]); head.behind = Number(m[2]); upstreamCounted = true }
      }
      continue
    }
    if (tag === '?') {
      const p = rec.slice(2)
      add({ path: p.replace(/\/$/, ''), oldPath: null, status: 'untracked', staged: 'none', submodule: false, folder: p.endsWith('/') })
      continue
    }
    if (tag !== '1' && tag !== '2' && tag !== 'u') continue
    const fields = rec.split(' ')
    const [x, y] = fields[1]
    const submodule = fields[2][0] === 'S'
    if (tag === 'u') {
      add({ path: fields.slice(10).join(' '), oldPath: null, status: 'conflict', staged: 'none', submodule, folder: false })
      continue
    }
    const p = fields.slice(tag === '2' ? 9 : 8).join(' ')
    const oldPath = tag === '2' ? records[++i] : null
    const letter = x === '.' ? y : x
    let status = { A: 'added', D: 'deleted', R: 'renamed', C: 'copied', T: 'modified', M: 'modified' }[letter] || 'modified'
    if (y === 'D') status = 'deleted'
    add({ path: p, oldPath, status, staged: x === '.' ? 'none' : y === '.' ? 'all' : 'partial', submodule, folder: false })
  }
  if (head.upstream && !upstreamCounted && head.oid) head.gone = true
  return { head, files: [...files.values()] }
}

/** Lit `git diff --numstat -z` : chemin → { added, removed, binary }. */
function parseNumstat(text) {
  const out = new Map()
  const records = text.split('\0')
  for (let i = 0; i < records.length; i++) {
    const m = /^(\d+|-)\t(\d+|-)\t([\s\S]*)$/.exec(records[i])
    if (!m) continue
    let p = m[3]
    // Renommage : l'ancien puis le nouveau chemin suivent.
    if (!p) { p = records[i + 2]; i += 2 }
    const binary = m[1] === '-'
    out.set(p, { added: binary ? 0 : Number(m[1]), removed: binary ? 0 : Number(m[2]), binary })
  }
  return out
}

/** Objet « arbre vide » du dépôt (SHA-1 ou SHA-256). */
async function emptyTree(root) {
  return (await must(root, ['hash-object', '-t', 'tree', '--stdin'], { input: '' }, 'Git ne peut pas lire ce dépôt.')).stdout.trim()
}

const headOrEmpty = async (root, oid) => oid || emptyTree(root)

const isBinary = (buffer) => buffer.subarray(0, 8192).includes(0)

/** Contenu d'un fichier nouveau : { text } ou { binary: true } (binaire, trop gros, lien). */
async function readNew(root, rel) {
  const abs = path.join(root, rel)
  try {
    const st = await fsp.lstat(abs)
    if (st.isSymbolicLink()) return { text: await fsp.readlink(abs) }
    if (!st.isFile() || st.size > MAX_TEXT_FILE) return { binary: true }
    const buffer = await fsp.readFile(abs)
    return isBinary(buffer) ? { binary: true } : { text: buffer.toString('utf8') }
  } catch {
    return { binary: true }
  }
}

function lineCount(text) {
  if (!text) return 0
  const n = text.split('\n').length
  return text.endsWith('\n') ? n - 1 : n
}

async function rawStatus(root) {
  const guards = await filterGuards(root)
  const args = (untracked) => [...guards, 'status', '--porcelain=v2', '-z', '--branch', `--untracked-files=${untracked}`, '--find-renames', ...TREE]
  let r = await run(root, args('all'))
  // Dossier énorme oublié du .gitignore (node_modules…) : les dossiers nouveaux en un seul nom.
  if (!r.ok && ['EMAXBUFFER', 'ETIMEDOUT'].includes(r.code)) r = await run(root, args('normal'))
  if (!r.ok) throw failure(r, 'Git ne peut pas lire l’état de ce dépôt.')
  return { ...parseStatus(r.stdout), guards }
}

/**
 * État du dépôt qui contient `dir`.
 * `stats` : nombre de lignes par fichier, dépôts distants, identité (le panneau en a besoin,
 * la pastille de l'en-tête non).
 */
async function status(dir, { stats = true } = {}) {
  let repo
  try {
    repo = await locate(dir)
  } catch (err) {
    if (!(err instanceof GitError)) throw err
    return { available: err.code !== 'missing', isRepo: false, error: { code: err.code, message: err.message, detail: err.detail } }
  }
  if (!repo) return { available: true, isRepo: false }
  const { root } = repo
  const { head, files, guards } = await rawStatus(root)
  const rank = (f) => (f.status === 'conflict' ? 0 : 1)
  files.sort((a, b) => rank(a) - rank(b) || (a.path < b.path ? -1 : a.path > b.path ? 1 : 0))
  const operation = await operationOf(repo)
  const out = {
    available: true,
    isRepo: true,
    root,
    branch: head.branch,
    detached: head.detached,
    head: head.oid ? { hash: head.oid, short: head.oid.slice(0, 7) } : null,
    upstream: head.upstream && !head.gone ? head.upstream : null,
    ahead: head.ahead,
    behind: head.behind,
    operation,
    total: files.length,
    conflicts: files.filter((f) => f.status === 'conflict').length,
    stagedCount: files.filter((f) => f.staged !== 'none').length,
    files: files.slice(0, MAX_FILES),
  }
  if (!stats) return { ...out, files: undefined }
  const base = await headOrEmpty(root, head.oid)
  const [numstat, remotes, name, email, last] = await Promise.all([
    run(root, [...guards, 'diff', '--numstat', '-z', '--find-renames', '--no-ext-diff', '--no-textconv', ...TREE, base]),
    remotesOf(root),
    config(root, 'user.name'),
    config(root, 'user.email'),
    head.oid ? run(root, ['log', '-1', '--format=%s%x1f%an%x1f%at']) : null,
  ])
  const counts = parseNumstat(numstat.stdout)
  let counted = 0
  for (const f of out.files) {
    f.secret = looksSecret(f.path) && f.status !== 'deleted'
    const c = counts.get(f.path)
    if (c) Object.assign(f, c)
    else if (f.status === 'untracked' && !f.folder && counted < MAX_COUNTED) {
      counted++
      const content = await readNew(root, f.path)
      Object.assign(f, { added: lineCount(content.text), removed: 0, binary: !!content.binary })
    } else Object.assign(f, { added: 0, removed: 0, binary: false })
  }
  if (last?.ok) {
    const [subject, author, at] = last.stdout.trim().split('\x1f')
    Object.assign(out.head, { subject, author, at: Number(at) * 1000 })
  }
  // Sans branche distante suivie : commits qu'aucun dépôt distant n'a.
  if (!out.upstream && remotes.length && head.oid) {
    const n = await run(root, ['rev-list', '--count', 'HEAD', '--not', '--remotes'])
    out.ahead = Number(n.stdout.trim()) || 0
  }
  const target = remotes.find((r) => out.upstream?.startsWith(`${r.name}/`)) || remotes.find((r) => r.name === 'origin') || remotes[0] || null
  const main = await mainBranch(root, target?.name)
  return {
    ...out,
    remotes,
    identity: name && email ? { name, email } : null,
    mainBranch: main,
    web: target?.web?.url || null,
    pullRequest: out.upstream && head.branch && head.branch !== main ? pullRequestUrl(target?.web, out.upstream.slice(target.name.length + 1)) : null,
  }
}

/** Branche principale : celle du dépôt distant, sinon main ou master si elle existe. */
async function mainBranch(root, remote) {
  if (remote) {
    const r = await run(root, ['symbolic-ref', '--quiet', '--short', `refs/remotes/${remote}/HEAD`])
    if (r.ok && r.stdout.trim()) return r.stdout.trim().slice(remote.length + 1)
  }
  const r = await run(root, ['for-each-ref', '--format=%(refname:short)', 'refs/heads/main', 'refs/heads/master'])
  return r.stdout.split(/\r?\n/)[0] || null
}

// ---------------------------------------------------------------------------------------
// Diffs

/** Diff unifié d'un seul fichier → { hunks, added, removed, truncated, binary? } (utils/code/diff.js). */
function parseDiff(text) {
  const hunks = []
  let added = 0
  let removed = 0
  let kept = 0
  let truncated = false
  let current = null
  let left = null
  for (const raw of text.split('\n')) {
    if (left && (left.old > 0 || left.new > 0)) {
      const line = raw.endsWith('\r') ? raw.slice(0, -1) : raw
      const c = line[0]
      if (c === '\\') continue
      if (c === '+') { added++; left.new-- } else if (c === '-') { removed++; left.old-- } else { left.old--; left.new-- }
      if (kept >= MAX_DIFF_LINES) { truncated = true; continue }
      kept++
      current.lines.push(line.length > MAX_LINE_CHARS + 1 ? `${line.slice(0, MAX_LINE_CHARS + 1)}… [line truncated]` : line || ' ')
      continue
    }
    const m = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(raw)
    if (m) {
      const oldLines = m[2] === undefined ? 1 : Number(m[2])
      const newLines = m[4] === undefined ? 1 : Number(m[4])
      current = { oldStart: Number(m[1]), oldLines, newStart: Number(m[3]), newLines, lines: [] }
      left = { old: oldLines, new: newLines }
      hunks.push(current)
    } else if (/^Binary files .* differ$/.test(raw)) return { hunks: [], added: 0, removed: 0, truncated: false, binary: true }
  }
  return { hunks: hunks.filter((h) => h.lines.length), added, removed, truncated }
}

// `--submodule=short` : le réglage `diff.submodule` du dépôt lancerait un diff dans le sous-module.
const DIFF_ARGS = ['diff', '--no-ext-diff', '--no-textconv', '--submodule=short', ...TREE, '--find-renames', '--unified=3', '--no-relative', '--src-prefix=a/', '--dst-prefix=b/']

/** Chemin relatif au dépôt, tel que git le donne (sans sortir du dépôt). */
function relPath(root, p) {
  if (typeof p !== 'string' || !p || p.length > 4096 || p.includes('\0')) throw new GitError('bad_path', 'Chemin invalide.', { status: 400 })
  if (path.isAbsolute(p) || !isInside(path.resolve(root, p), root)) throw new GitError('bad_path', 'Ce chemin est en dehors du dépôt.', { status: 400 })
  return p
}

/** Diff d'un fichier : par rapport au dernier commit, ou dans le commit `commit`. */
async function fileDiff(dir, { path: p, commit = null }) {
  const { root } = await requireRepo(dir)
  const rel = relPath(root, p)
  if (commit) {
    const { base, files } = await commitFiles(root, commit)
    const f = files.find((x) => x.path === rel)
    if (!f) throw new GitError('not_found', 'Ce fichier ne fait pas partie de ce commit.', { status: 404 })
    const r = await must(root, [...DIFF_ARGS, base, commit, '--', ...(f.oldPath ? [f.oldPath] : []), rel], {}, 'Diff indisponible.')
    return parseDiff(r.stdout)
  }
  const { head, files, guards } = await rawStatus(root)
  const f = files.find((x) => x.path === rel)
  if (!f) return { hunks: [], added: 0, removed: 0, truncated: false }
  if (f.status === 'untracked') {
    const content = f.folder ? { binary: true } : await readNew(root, rel)
    return content.binary ? { hunks: [], added: 0, removed: 0, truncated: false, binary: true } : computeDiff('', content.text, { maxLines: MAX_DIFF_LINES })
  }
  const base = await headOrEmpty(root, head.oid)
  const r = await run(root, [...guards, ...DIFF_ARGS, base, '--', ...(f.oldPath ? [f.oldPath] : []), rel])
  if (!r.ok) {
    if (r.code === 'EMAXBUFFER') return { hunks: [], added: 0, removed: 0, truncated: true, binary: true }
    throw failure(r, 'Diff indisponible.')
  }
  return parseDiff(r.stdout)
}

// ---------------------------------------------------------------------------------------
// Historique

/** Derniers commits de la branche : { commits, more }. `pushed` : présent sur un dépôt distant. */
async function log(dir, { skip = 0, limit = 50 } = {}) {
  const { root } = await requireRepo(dir)
  const n = Math.min(MAX_LOG, Math.max(1, Number(limit) || 50))
  const from = Math.max(0, Math.floor(Number(skip) || 0))
  const r = await run(root, ['log', `--max-count=${n + 1}`, `--skip=${from}`, '--format=%H%x1f%h%x1f%an%x1f%at%x1f%P%x1f%D%x1f%s%x1e', '--decorate=short'])
  if (!r.ok) {
    if (/does not have any commits yet|unknown revision|bad default revision/i.test(r.stderr)) return { commits: [], more: false }
    throw failure(r, 'L’historique est illisible.')
  }
  const [remotes, local] = await Promise.all([remotesOf(root), run(root, ['rev-list', '--max-count=2000', 'HEAD', '--not', '--remotes'])])
  const unpushed = new Set(remotes.length ? local.stdout.split(/\r?\n/).filter(Boolean) : [])
  const commits = r.stdout.split('\x1e').map((x) => x.replace(/^\r?\n/, '')).filter(Boolean).map((x) => {
    const [hash, short, author, at, parents, refs, subject] = x.split('\x1f')
    return {
      hash,
      short,
      author,
      at: Number(at) * 1000,
      merge: parents.split(' ').filter(Boolean).length > 1,
      refs: refs.split(', ').map((s) => s.replace(/^HEAD -> /, '')).filter((s) => s && s !== 'HEAD' && !s.endsWith('/HEAD')),
      subject,
      pushed: !unpushed.has(hash),
    }
  })
  return { commits: commits.slice(0, n), more: commits.length > n }
}

/** Fichiers d'un commit, comparé à son premier parent. */
async function commitFiles(root, hash) {
  if (!REV_RE.test(String(hash))) throw new GitError('bad_commit', 'Commit invalide.', { status: 400 })
  const p = await run(root, ['rev-list', '--parents', '--max-count=1', hash])
  if (!p.ok) throw new GitError('not_found', 'Commit introuvable.', { status: 404 })
  const base = p.stdout.trim().split(' ')[1] || await emptyTree(root)
  const args = ['diff', '-z', '--find-renames', '--no-ext-diff', '--no-textconv', '--no-relative', ...TREE]
  const [names, numstat] = await Promise.all([
    must(root, [...args, '--name-status', base, hash], {}, 'Commit illisible.'),
    must(root, [...args, '--numstat', base, hash], {}, 'Commit illisible.'),
  ])
  const counts = parseNumstat(numstat.stdout)
  const files = []
  const rec = names.stdout.split('\0')
  for (let i = 0; i < rec.length - 1;) {
    const letter = rec[i][0]
    const renamed = letter === 'R' || letter === 'C'
    const oldPath = renamed ? rec[i + 1] : null
    const file = rec[i + (renamed ? 2 : 1)]
    i += renamed ? 3 : 2
    if (!file) continue
    files.push({ path: file, oldPath, status: { A: 'added', D: 'deleted', R: 'renamed', C: 'copied' }[letter] || 'modified', ...(counts.get(file) || { added: 0, removed: 0, binary: false }) })
  }
  return { base, files }
}

/** Un commit : message complet et fichiers. */
async function commitDetail(dir, hash) {
  const { root } = await requireRepo(dir)
  const { files } = await commitFiles(root, hash)
  const r = await must(root, ['log', '-1', '--format=%H%x1f%h%x1f%an%x1f%at%x1f%B', hash], {}, 'Commit illisible.')
  const [full, short, author, at, body] = r.stdout.split('\x1f')
  const remotes = await remotesOf(root)
  const web = (remotes.find((x) => x.name === 'origin') || remotes[0])?.web
  return { hash: full, short, author, at: Number(at) * 1000, message: body.trim(), total: files.length, files: files.slice(0, MAX_FILES), web: web?.kind ? `${web.url}/${web.kind === 'gitlab' ? '-/' : ''}${web.kind === 'bitbucket' ? 'commits' : 'commit'}/${full}` : null }
}

// ---------------------------------------------------------------------------------------
// Indexation

/** Fichiers de l'état du dépôt désignés par `paths` (tous si `all`). */
function pick(files, { paths, all }) {
  if (all) return files
  if (!Array.isArray(paths) || !paths.length) throw new GitError('bad_path', 'Aucun fichier indiqué.', { status: 400 })
  const wanted = new Set(paths)
  const found = files.filter((f) => wanted.has(f.path))
  if (!found.length) throw new GitError('stale', 'Ces fichiers n’ont plus de modification : l’affichage a été mis à jour.')
  return found
}

/** Coupe une liste de chemins en appels que Windows accepte (32 000 caractères par commande). */
function batches(paths, max = 20000) {
  const out = []
  let size = max
  for (const p of paths) {
    if (size + p.length + 3 > max) { out.push([]); size = 0 }
    out[out.length - 1].push(p)
    size += p.length + 3
  }
  return out
}

const both = (files) => files.flatMap((f) => (f.oldPath ? [f.oldPath, f.path] : [f.path]))
const nul = (paths) => paths.map((p) => `${p}\0`).join('')
const FROM_STDIN = ['--pathspec-from-file=-', '--pathspec-file-nul']

async function stage(dir, what = {}) {
  const repo = await requireRepo(dir)
  return serial(repo.commonDir, async () => {
    const { files } = await rawStatus(repo.root)
    const list = pick(files, what)
    // Cocher un fichier en conflit le déclare corrigé : pas tant qu'il porte les marques de git.
    for (const f of list.filter((x) => x.status === 'conflict')) {
      if (/^<{7} /m.test((await readNew(repo.root, f.path)).text || '')) throw new GitError('conflict', `${f.path} contient encore des marques de conflit (<<<<<<<, >>>>>>>) : corrigez-le d’abord.`)
    }
    if (list.length) await must(repo.root, ['add', '--all', ...FROM_STDIN], { input: nul(list.map((f) => f.path)), timeoutMs: CHANGE_MS, write: true }, 'Git n’a pas pu ajouter ces fichiers au commit.')
  })
}

async function unstage(dir, what = {}) {
  const repo = await requireRepo(dir)
  return serial(repo.commonDir, async () => {
    const { files } = await rawStatus(repo.root)
    const list = pick(files, what).filter((f) => f.staged !== 'none')
    if (list.length) await must(repo.root, ['reset', '--quiet', ...FROM_STDIN], { input: nul(both(list)), write: true }, 'Git n’a pas pu retirer ces fichiers du commit.')
  })
}

/**
 * Abandonne les modifications de fichiers : retour au dernier commit, et suppression des
 * fichiers qu'il ne contient pas. Définitif : le client demande confirmation.
 */
async function discard(dir, what = {}) {
  const repo = await requireRepo(dir)
  const { root } = repo
  return serial(repo.commonDir, async () => {
    const { head, files } = await rawStatus(root)
    const list = pick(files, what)
    if (list.some((f) => f.status === 'conflict')) throw new GitError('conflict', 'Un fichier en conflit ne s’abandonne pas seul : corrigez-le, ou abandonnez toute l’opération.')
    if (list.some((f) => f.submodule)) throw new GitError('submodule', 'Les modifications d’un sous-module s’abandonnent dans son propre dossier.')
    // Fichiers absents du dernier commit : à supprimer. Les autres (et l'ancien nom d'un
    // fichier renommé) y reviennent.
    const known = new Set()
    if (head.oid) {
      for (const paths of batches(both(list))) {
        const r = await must(root, ['ls-tree', '-z', '--name-only', '--full-tree', 'HEAD', '--', ...paths], {}, 'Git ne peut pas lire le dernier commit.')
        for (const p of r.stdout.split('\0')) if (p) known.add(p)
      }
    }
    const restore = both(list).filter((p) => known.has(p))
    const remove = list.filter((f) => !known.has(f.path)).map((f) => f.path)
    if (restore.length) await must(root, ['restore', '--source=HEAD', '--staged', '--worktree', ...FROM_STDIN], { input: nul(restore), timeoutMs: CHANGE_MS, write: true }, 'Git n’a pas pu rétablir ces fichiers.')
    const indexed = list.filter((f) => f.staged !== 'none' && !known.has(f.path)).map((f) => f.path)
    if (indexed.length) await must(root, ['reset', '--quiet', ...FROM_STDIN], { input: nul(indexed), write: true }, 'Git n’a pas pu retirer ces fichiers du commit.')
    // `git clean` respecte les fichiers ignorés et les dépôts imbriqués, qu'il ne supprime pas.
    for (const paths of batches(remove)) {
      await must(root, ['clean', '--force', '-d', '--quiet', '--', ...paths], { timeoutMs: CHANGE_MS, write: true }, 'Git n’a pas pu supprimer ces fichiers.')
    }
    return { restored: list.filter((f) => !remove.includes(f.path)).map((f) => f.path), removed: remove }
  })
}

// ---------------------------------------------------------------------------------------
// Commits

/** Commite les fichiers cochés (l'index), ou tout si `all`. */
async function commit(dir, { message, all = false } = {}) {
  const text = typeof message === 'string' ? message.replace(/\r\n/g, '\n').trim() : ''
  if (!text) throw new GitError('no_message', 'Écrivez un message de commit.', { status: 400 })
  if (text.length > MAX_MESSAGE) throw new GitError('no_message', 'Message de commit trop long.', { status: 400 })
  const repo = await requireRepo(dir)
  const { root } = repo
  return serial(repo.commonDir, async () => {
    const { files } = await rawStatus(root)
    const merging = await operationOf(repo)
    const conflicts = files.filter((f) => f.status === 'conflict')
    if (conflicts.length) throw new GitError('conflict', conflicts.length > 1 ? `${conflicts.length} fichiers sont encore en conflit : corrigez-les, puis cochez-les.` : `${conflicts[0].path} est encore en conflit : corrigez-le, puis cochez-le.`)
    if (!merging && !files.some((f) => all || f.staged !== 'none')) throw new GitError('nothing', files.length ? 'Cochez au moins un fichier à commiter.' : 'Il n’y a rien à commiter.')
    if (all) await must(root, ['add', '--all', ...FROM_STDIN], { input: nul(files.map((f) => f.path)), timeoutMs: CHANGE_MS, write: true }, 'Git n’a pas pu ajouter ces fichiers au commit.')
    const r = await run(root, ['commit', '--file=-', '--cleanup=whitespace'], { input: `${text}\n`, timeoutMs: CHANGE_MS, write: true })
    if (!r.ok) throw failure(r, 'Le commit a été refusé (un hook du dépôt, peut-être).')
    const last = await run(root, ['log', '-1', '--format=%H%x1f%h%x1f%s'])
    const [hash, short, subject] = last.stdout.trim().split('\x1f')
    return { hash, short, subject }
  })
}

/** Nom et adresse des commits, écrits dans la configuration de ce dépôt seulement. */
async function setIdentity(dir, { name, email } = {}) {
  const n = String(name || '').trim()
  const e = String(email || '').trim()
  if (!n || /[<>\n\r]/.test(n) || n.length > 200) throw new GitError('identity', 'Indiquez un nom.', { status: 400 })
  if (!/^[^\s<>@]+@[^\s<>@]+$/.test(e) || e.length > 200) throw new GitError('identity', 'Indiquez une adresse e-mail valide.', { status: 400 })
  const repo = await requireRepo(dir)
  return serial(repo.commonDir, async () => {
    await must(repo.root, ['config', '--local', 'user.name', n], { write: true }, 'Git n’a pas pu enregistrer ce nom.')
    await must(repo.root, ['config', '--local', 'user.email', e], { write: true }, 'Git n’a pas pu enregistrer cette adresse.')
  })
}

/** Crée un dépôt dans `dir` (branche main, sauf réglage de l'utilisateur). */
async function init(dir) {
  if (await locate(dir)) throw new GitError('exists', 'Ce dossier est déjà dans un dépôt git.')
  const wanted = await config(dir, 'init.defaultBranch')
  await must(dir, ['init', '--quiet', ...(wanted ? [] : ['--initial-branch=main'])], { write: true }, 'Git n’a pas pu créer de dépôt ici.')
}

// ---------------------------------------------------------------------------------------
// Branches

/** Branches locales, puis distantes sans équivalent local, les plus récentes d'abord. */
async function branches(dir) {
  const { root } = await requireRepo(dir)
  const format = ['%(refname)', '%(refname:short)', '%(committerdate:unix)', '%(upstream:short)', '%(HEAD)', '%(worktreepath)', '%(symref)', '%(contents:subject)'].join('%1f')
  const r = await must(root, ['for-each-ref', '--sort=-committerdate', `--format=${format}`, 'refs/heads', 'refs/remotes'], {}, 'Les branches sont illisibles.')
  const local = []
  const remote = []
  for (const line of r.stdout.split(/\r?\n/)) {
    if (!line) continue
    const [ref, name, at, upstream, head, worktree, symref, subject] = line.split('\x1f')
    if (symref) continue
    const current = head === '*'
    const b = { name, at: Number(at) * 1000, subject, current }
    if (ref.startsWith('refs/heads/')) local.push({ ...b, remote: false, upstream: upstream || null, elsewhere: worktree && !current ? normalizeInputPath(worktree) : null })
    else remote.push({ ...b, remote: true, upstream: null, elsewhere: null })
  }
  const tracked = new Set(local.map((b) => b.upstream).filter(Boolean))
  const names = new Set(local.map((b) => b.name))
  return { branches: [...local, ...remote.filter((b) => !tracked.has(b.name) && !names.has(b.name.replace(/^[^/]+\//, '')))] }
}

/** Passe à une branche ; `create` : la crée depuis l'état actuel. */
async function switchTo(dir, { branch, create = false } = {}) {
  const name = typeof branch === 'string' ? branch.trim() : ''
  if (!name || name.startsWith('-') || name.length > 250) throw new GitError('bad_branch', 'Nom de branche invalide.', { status: 400 })
  const repo = await requireRepo(dir)
  const { root } = repo
  const valid = await run(root, ['check-ref-format', '--branch', name])
  if (!valid.ok) throw new GitError('bad_branch', 'Ce nom de branche contient des caractères interdits (espace, « ~ », « : », « .. »…).', { status: 400 })
  return serial(repo.commonDir, async () => {
    const before = (await rawStatus(root)).head
    let args
    if (create) args = ['switch', '--create', name]
    else if ((await run(root, ['show-ref', '--verify', '--quiet', `refs/heads/${name}`])).ok) args = ['switch', name]
    else if ((await run(root, ['show-ref', '--verify', '--quiet', `refs/remotes/${name}`])).ok) args = ['switch', '--create', name.replace(/^[^/]+\//, ''), '--track', name]
    else throw new GitError('not_found', 'Cette branche n’existe plus.', { status: 404 })
    await must(root, [...args, '--quiet'], { timeoutMs: CHANGE_MS, write: true }, 'Git n’a pas pu changer de branche.')
    const after = (await rawStatus(root)).head
    return { from: before.branch || before.oid?.slice(0, 7) || null, branch: after.branch }
  })
}

// ---------------------------------------------------------------------------------------
// Dépôt distant

async function fetch(dir, { signal } = {}) {
  const repo = await requireRepo(dir)
  if (!(await remotesOf(repo.root)).length) throw new GitError('no_remote', 'Ce dépôt n’est relié à aucun dépôt distant.')
  return serial(repo.commonDir, async () => {
    await must(repo.root, ['fetch', '--quiet'], { timeoutMs: CHANGE_MS, write: true, signal }, 'Git n’a pas pu interroger le dépôt distant.')
  })
}

/**
 * Récupère les commits du dépôt distant. Sans `how`, avance rapide seulement, sauf réglage
 * de l'utilisateur (pull.rebase, pull.ff) ; `how` : 'merge' ou 'rebase' quand les branches ont divergé.
 */
async function pull(dir, { how = null, signal } = {}) {
  const repo = await requireRepo(dir)
  const { root } = repo
  return serial(repo.commonDir, async () => {
    const before = (await rawStatus(root)).head
    if (!before.upstream) throw new GitError('no_upstream', 'Cette branche n’est reliée à aucune branche distante.')
    const own = (await config(root, 'pull.rebase')) || (await config(root, 'pull.ff')) || (before.branch && await config(root, `branch.${before.branch}.rebase`))
    const mode = how === 'merge' ? ['--no-rebase', '--no-ff'] : how === 'rebase' ? ['--rebase'] : own ? [] : ['--ff-only']
    await must(root, ['pull', '--quiet', '--no-edit', ...mode], { timeoutMs: CHANGE_MS, write: true, signal }, 'Git n’a pas pu récupérer les commits.')
    const after = (await rawStatus(root)).head
    // Commits venus du dépôt distant, sans le commit de fusion que git vient de créer.
    const n = before.oid && after.oid ? await run(root, ['rev-list', '--count', `${before.oid}..@{upstream}`]) : null
    return { commits: Number(n?.stdout.trim()) || 0, changed: before.oid !== after.oid }
  })
}

/** Envoie la branche ; au premier envoi, la relie à la branche distante de même nom. */
async function push(dir, { signal } = {}) {
  const repo = await requireRepo(dir)
  const { root } = repo
  const remotes = await remotesOf(root)
  if (!remotes.length) throw new GitError('no_remote', 'Ce dépôt n’est relié à aucun dépôt distant.')
  return serial(repo.commonDir, async () => {
    const { head } = await rawStatus(root)
    if (!head.branch) throw new GitError('detached', 'Aucune branche n’est ouverte : créez-en une avant de pousser.')
    if (!head.oid) throw new GitError('nothing', 'Ce dépôt n’a pas encore de commit à pousser.')
    let args
    let to
    if (head.upstream && !head.gone) {
      // Dépôt d'envoi différent de celui qu'on suit (fourche) : la configuration décide.
      const triangular = (await config(root, 'remote.pushDefault')) || (await config(root, `branch.${head.branch}.pushRemote`))
      args = triangular ? ['push', '--quiet'] : ['-c', 'push.default=upstream', 'push', '--quiet']
      to = head.upstream
    } else {
      const remote = await defaultRemote(root, remotes)
      args = ['push', '--quiet', '--set-upstream', remote, `refs/heads/${head.branch}:refs/heads/${head.branch}`]
      to = `${remote}/${head.branch}`
    }
    await must(root, args, { timeoutMs: CHANGE_MS, write: true, signal }, 'Git n’a pas pu envoyer les commits.')
    return { branch: head.branch, to }
  })
}

/** Relie le dépôt à un dépôt distant (`origin`). */
async function addRemote(dir, { url } = {}) {
  const u = typeof url === 'string' ? url.trim() : ''
  // `ext::` et consorts font exécuter une commande à git.
  if (!u || u.startsWith('-') || /\s/.test(u) || u.length > 2000 || /^[a-z0-9+.-]+::/i.test(u) || !(/^(?:https?|ssh|git|file):\/\//i.test(u) || /^[\w.-]+@[\w.-]+:.+/.test(u))) {
    throw new GitError('bad_url', 'Adresse invalide : collez celle de votre dépôt, par exemple https://github.com/nom/projet.git.', { status: 400 })
  }
  const repo = await requireRepo(dir)
  return serial(repo.commonDir, async () => {
    if ((await remotesOf(repo.root)).some((r) => r.name === 'origin')) throw new GitError('exists', 'Ce dépôt est déjà relié à un dépôt distant.')
    await must(repo.root, ['remote', 'add', 'origin', u], { write: true }, 'Git n’a pas pu relier ce dépôt.')
  })
}

// ---------------------------------------------------------------------------------------
// Fusion ou rebasage en cours

/** Abandonne l'opération en cours : la branche revient où elle était. */
async function abortOperation(dir) {
  const repo = await requireRepo(dir)
  return serial(repo.commonDir, async () => {
    const op = await operationOf(repo)
    if (!op) throw new GitError('stale', 'Aucune opération n’est en cours.')
    await must(repo.root, [op.kind, '--abort'], { timeoutMs: CHANGE_MS, write: true }, 'Git n’a pas pu abandonner l’opération.')
    return { kind: op.kind }
  })
}

/** Reprend un rebasage (ou un report de commit) une fois les conflits corrigés et cochés. */
async function continueOperation(dir) {
  const repo = await requireRepo(dir)
  return serial(repo.commonDir, async () => {
    const op = await operationOf(repo)
    if (!op) throw new GitError('stale', 'Aucune opération n’est en cours.')
    const { files } = await rawStatus(repo.root)
    if (files.some((f) => f.status === 'conflict')) throw new GitError('conflict', 'Des fichiers sont encore en conflit : corrigez-les, puis cochez-les.')
    await must(repo.root, op.kind === 'merge' ? ['commit', '--no-edit'] : [op.kind, '--continue'], { timeoutMs: CHANGE_MS, write: true }, 'Git n’a pas pu terminer l’opération.')
    return { kind: op.kind }
  })
}

module.exports = {
  GitError,
  setGitExecutable,
  run,
  failure,
  locate,
  requireRepo,
  rawStatus,
  headOrEmpty,
  filterGuards,
  READ_ENV,
  DIFF_ARGS,
  TREE,
  readNew,
  looksSecret,
  hideCredentials,
  webAddress,
  pullRequestUrl,
  parseStatus,
  parseNumstat,
  parseDiff,
  status,
  fileDiff,
  log,
  commitDetail,
  stage,
  unstage,
  discard,
  commit,
  setIdentity,
  init,
  branches,
  switchTo,
  fetch,
  pull,
  push,
  addRemote,
  abortOperation,
  continueOperation,
}
