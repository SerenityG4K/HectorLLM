'use strict'

// Recherche de Hector Code : Grep (contenu par expression régulière). Glob et LS ont été
// retirés le 17 déc. 2026 (décision de l'utilisateur) : le modèle liste et cherche les fichiers
// avec le shell (ls, find, Get-ChildItem) ; un appel par l'ancien nom reçoit la commande
// équivalente (tools/index.js, removedToolHint).
//
// ripgrep sert quand il est disponible (rg du PATH, sinon @vscode/ripgrep) ; un
// repli entièrement JavaScript le remplace sans rien changer au résultat. Pour
// garantir cette parité, les deux moteurs ne font que COLLECTER (chemins, lignes,
// comptes) ; les filtres par motif et par type, le tri, la pagination et la mise
// en forme sont communs et n'existent qu'ici.
//
// Sémantique retenue (celle de rg, reproduite par le repli) :
//   - .gitignore, .ignore et .rgignore respectés, y compris ceux des dossiers
//     parents (jusqu'à la racine git ; sans dépôt, tous les parents) ;
//   - fichiers cachés inclus, .git toujours exclu, node_modules exclu sauf si la
//     recherche le vise ; liens symboliques et jonctions jamais suivis (pas de boucle) ;
//   - un motif sans « / » vise le nom à toute profondeur (« *.ts »), un motif avec
//     « / » est ancré au dossier de recherche (« src/*.ts ») ;
//   - un fichier cible explicite est toujours lu, sans filtre ;
//   - fichier binaire (octet NUL dans les 64 premiers Ko) ignoré ; un NUL plus loin
//     arrête la lecture, et le fichier sort du mode count (comportement de rg).
//
// Le repli JS est le chemin de production tant que rg reste dans l'archive asar :
// parcours concurrent des dossiers, lecture en flux des gros fichiers. Les sorties
// trop longues passent par output.js (texte complet sauvegardé, aperçu, fichier à lire).

const fs = require('node:fs')
const path = require('node:path')
const { spawn, execFileSync } = require('node:child_process')
const { StringDecoder } = require('node:string_decoder')
const picomatch = require('picomatch')
const { isWin, toPosix, normalizeInputPath, isInside, samePath } = require('../paths')

const GREP_HEAD_LIMIT = 250
const MAX_OUTPUT = 30000
const MAX_LINE = 500
const MAX_CONTEXT = 100
const SCAN_TIMEOUT_MS = 60000
const MAX_VISITED = 200000      // fichiers examinés (repli JS)
const MAX_PATHS = 100000        // chemins retenus (files_with_matches, count)
const MAX_LINES = 50000         // lignes retenues (content)
const MAX_FILE_BYTES = 50 * 1024 * 1024   // multiligne : au-delà, fichier non lu (signalé)
const STREAM_BYTES = 4 * 1024 * 1024      // au-delà : lecture en flux, ligne à ligne
const BINARY_PROBE = 64 * 1024
const WALK_WIDTH = 16           // readdir simultanés (5 à 10 fois plus rapide sous Windows)
const SEARCH_WIDTH = 16         // fichiers lus simultanément

// --- ripgrep ------------------------------------------------------------------------------

let rgCache // undefined = pas encore cherché, null = introuvable

/** Chemin d'un ripgrep utilisable (≥ 11), ou null. HECTOR_CODE_NO_RG=1 force le repli JS. */
function getRgPath() {
  if (process.env.HECTOR_CODE_NO_RG === '1') return null
  if (rgCache === undefined) rgCache = locateRg()
  return rgCache
}

function* rgCandidates() {
  const exe = isWin ? 'rg.exe' : 'rg'
  for (const dir of String(process.env.PATH || '').split(path.delimiter)) {
    const d = dir.trim().replace(/^"(.*)"$/, '$1')
    if (d) yield path.join(d, exe)
  }
  // @vscode/ripgrep ≥ 1.17 est un module ESM (non chargeable par require sous Node 20) :
  // on résout directement le binaire de son paquet de plateforme.
  for (const id of [`@vscode/ripgrep-${process.platform}-${process.arch}/bin/${exe}`, `@vscode/ripgrep/bin/${exe}`]) {
    try { yield require.resolve(id) } catch { /* paquet absent */ }
  }
  try {
    const p = require('@vscode/ripgrep').rgPath
    if (typeof p === 'string') yield p
  } catch { /* absent, ou ESM sous Node 20 */ }
}

function locateRg() {
  for (let candidate of rgCandidates()) {
    // Electron empaqueté : un exécutable ne se lance pas depuis l'archive asar.
    candidate = candidate.replace(/app\.asar([\\/])/, 'app.asar.unpacked$1')
    try {
      if (!fs.statSync(candidate).isFile()) continue
      const out = execFileSync(candidate, ['--version'], { timeout: 5000, windowsHide: true, stdio: ['ignore', 'pipe', 'ignore'] }).toString()
      const version = /ripgrep (\d+)\./.exec(out)
      if (version && Number(version[1]) >= 11) return candidate
    } catch { /* candidat suivant */ }
  }
  return null
}

/**
 * Lance rg (tableau d'arguments, jamais de chaîne shell) et découpe sa sortie en
 * enregistrements au fil de l'eau. onRecord(rec) renvoie false pour arrêter rg.
 * Résout { code, stderr, stopped, timedOut } ; rejette sur annulation ou si rg ne
 * peut pas démarrer (err.rgUnavailable).
 */
function runRg(args, { cwd, signal, separator = '\n', onRecord, timeoutMs = SCAN_TIMEOUT_MS }) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(signal.reason)
    let child
    try {
      child = spawn(getRgPath(), args, { cwd, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] })
    } catch (err) {
      return reject(Object.assign(err, { rgUnavailable: true }))
    }
    const decoder = new StringDecoder('utf8')
    let buffer = ''
    let stderr = ''
    let stopped = false
    let timedOut = false
    let settled = false
    const stop = () => {
      if (stopped) return
      stopped = true
      child.kill()
    }
    const feed = (text, final) => {
      if (stopped) return
      buffer += text
      let idx
      while ((idx = buffer.indexOf(separator)) !== -1) {
        const record = buffer.slice(0, idx)
        buffer = buffer.slice(idx + separator.length)
        if (record && onRecord(record) === false) return stop()
      }
      if (final && buffer) {
        const record = buffer
        buffer = ''
        if (onRecord(record) === false) stop()
      }
    }
    const timer = setTimeout(() => { timedOut = true; stop() }, timeoutMs)
    const onAbort = () => {
      stop()
      finish(() => reject(signal.reason))
    }
    const finish = (fn) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      signal?.removeEventListener('abort', onAbort)
      fn()
    }
    signal?.addEventListener('abort', onAbort, { once: true })
    child.stdout.on('data', (chunk) => feed(decoder.write(chunk), false))
    child.stderr.on('data', (chunk) => { if (stderr.length < 8000) stderr += chunk.toString() })
    child.on('error', (err) => {
      // Binaire devenu inutilisable (supprimé, droits) : on ne le retente plus.
      if (err.code === 'ENOENT' || err.code === 'EACCES' || err.code === 'EPERM') rgCache = null
      finish(() => reject(Object.assign(err, { rgUnavailable: true })))
    })
    child.on('close', (code) => {
      feed(decoder.end(), true)
      finish(() => resolve({ code, stderr, stopped, timedOut }))
    })
  })
}

// --- motifs -------------------------------------------------------------------------------

const GLOB_OPTIONS = { dot: true, windows: false, nonegate: true, noextglob: true }
const hasGlobChars = (s) => /[*?[\]{}]/.test(s) || (!isWin && s.includes('\\'))

/**
 * Compile un motif selon la sémantique .gitignore (celle de rg --glob) : sans « / »
 * (hors final) il vise le nom à toute profondeur, sinon il est ancré au dossier de
 * référence ; « / » final = dossiers seulement ; « ! » initial = exclusion.
 */
function compileGlob(raw, { nocase = false } = {}) {
  let g = String(raw)
  let negate = false
  if (g.startsWith('!')) { negate = true; g = g.slice(1) }
  let dirOnly = false
  if (/[^\\]\/+$/.test(g)) { dirOnly = true; g = g.replace(/\/+$/, '') }
  const anchored = g.includes('/')
  g = g.replace(/^\/+/, '')
  if (!g) return null
  // « [!…] » est la négation de classe des globs ; picomatch n'attend que « [^…] ».
  g = g.replace(/(^|[^\\])\[!/g, '$1[^')
  const isMatch = picomatch(anchored ? g : `**/${g}`, { ...GLOB_OPTIONS, nocase })
  return { negate, dirOnly, isMatch }
}

/** Motif fourni par le modèle → forme rg : séparateurs « / », « ./ » retiré, absolu → relatif à la base. */
function normalizeUserGlob(raw, base) {
  let g = String(raw).trim().replace(/^(["'`])(.*)\1$/, '$2')
  let negate = ''
  if (g.startsWith('!')) { negate = '!'; g = g.slice(1) }
  if (isWin) g = g.replace(/\\/g, '/')
  g = g.replace(/^(\.\/)+/, '')
  if (base && /^([a-zA-Z]:\/|\/[a-zA-Z]\/|~\/)/.test(g)) {
    // Motif absolu sous la base : ancré à la base.
    const { prefix, rest } = splitStatic(g)
    try {
      const abs = normalizeInputPath(prefix || '/', { cwd: base })
      if (isInside(abs, base)) {
        const relPrefix = toPosix(path.relative(base, abs))
        g = '/' + [relPrefix, rest].filter(Boolean).join('/')
      }
    } catch { /* laissé tel quel */ }
  }
  return g ? negate + g : ''
}

/** Découpe « a/b/*.ts » en partie fixe « a/b » et reste « *.ts » (au moins le dernier segment reste). */
function splitStatic(pattern) {
  const segments = pattern.split('/')
  let i = segments.findIndex((s) => hasGlobChars(s))
  if (i === -1) i = segments.length - 1
  return { prefix: segments.slice(0, i).join('/'), rest: segments.slice(i).join('/') }
}

/** Liste de globs donnée en une chaîne : séparés par des espaces, ou des virgules hors accolades. */
function splitGlobList(value) {
  const list = Array.isArray(value) ? value : [value]
  const out = []
  for (const item of list) {
    if (typeof item !== 'string') continue
    for (const part of item.trim().split(/\s+/)) {
      if (!part) continue
      if (part.includes('{')) out.push(part)
      else out.push(...part.split(',').filter(Boolean))
    }
  }
  return out
}

// Rend un glob de nom insensible à la casse (« *.ts » → « *.[tT][sS] ») : les types de rg
// le sont toujours, alors que les motifs le sont sous Windows.
function caseFoldGlob(glob) {
  let out = ''
  let inClass = false
  for (let i = 0; i < glob.length; i++) {
    const c = glob[i]
    if (c === '\\') { out += c + (glob[i + 1] ?? ''); i++; continue }
    if (c === '[') inClass = true
    else if (c === ']') inClass = false
    out += !inClass && /[a-zA-Z]/.test(c) ? `[${c.toLowerCase()}${c.toUpperCase()}]` : c
  }
  return out
}

/**
 * Motif multiligne : chaque saut de ligne (« \n » échappé ou littéral) hors classe de
 * caractères accepte aussi « \r\n ». Sous Windows la plupart des fichiers sont en CRLF
 * (git autocrlf) : sans cela, aucun motif sur plusieurs lignes n'y trouverait rien.
 * Un « \n » précédé de « \r » est laissé tel quel.
 */
function crlfNewlines(pattern) {
  const NL = '(?:\\r?\\n)'
  let out = ''
  let inClass = false
  let afterCR = false
  for (let i = 0; i < pattern.length; i++) {
    const c = pattern[i]
    if (c === '\\' && i + 1 < pattern.length) {
      const e = pattern[++i]
      if (!inClass && e === 'n' && !afterCR) out += NL
      else out += c + e
      afterCR = !inClass && e === 'r'
      continue
    }
    if (inClass) {
      if (c === ']') inClass = false
      out += c
      continue
    }
    if (c === '[') {
      // « []…] » et « [^]…] » : le « ] » initial est littéral (syntaxe de rg).
      let j = i + 1
      if (pattern[j] === '^') j++
      if (pattern[j] === ']') j++
      out += pattern.slice(i, j)
      i = j - 1
      inClass = true
      afterCR = false
      continue
    }
    if (c === '\n' && !afterCR) out += NL
    else out += c
    afterCR = c === '\r'
  }
  return out
}

// --- types de fichiers (sous-ensemble des définitions de rg --type-list) ---------------------

const TYPES = {
  asm: ['*.S', '*.asm', '*.s'],
  bat: ['*.bat', '*.cmd'],
  c: ['*.[chH]', '*.[chH].in', '*.cats'],
  clojure: ['*.clj', '*.cljc', '*.cljs', '*.cljx'],
  cmake: ['*.cmake', 'CMakeLists.txt'],
  config: ['*.cfg', '*.conf', '*.config', '*.ini'],
  cpp: ['*.[ChH]', '*.[ChH].in', '*.[ch]pp', '*.[ch]pp.in', '*.[ch]xx', '*.[ch]xx.in', '*.cc', '*.cc.in', '*.hh', '*.hh.in', '*.inl'],
  cs: ['*.cs'],
  css: ['*.css', '*.scss'],
  csv: ['*.csv'],
  cuda: ['*.cu', '*.cuh'],
  dart: ['*.dart'],
  diff: ['*.diff', '*.patch'],
  docker: ['*Dockerfile*'],
  elixir: ['*.eex', '*.ex', '*.exs', '*.heex', '*.leex', '*.livemd'],
  elm: ['*.elm'],
  erlang: ['*.erl', '*.hrl'],
  fsharp: ['*.fs', '*.fsi', '*.fsx'],
  go: ['*.go'],
  gradle: ['*.gradle', '*.gradle.kts', 'gradle-wrapper.*', 'gradle.properties', 'gradlew', 'gradlew.bat'],
  graphql: ['*.graphql', '*.graphqls'],
  groovy: ['*.gradle', '*.groovy'],
  h: ['*.h', '*.hh', '*.hpp'],
  haskell: ['*.c2hs', '*.cpphs', '*.hs', '*.hsc', '*.lhs'],
  html: ['*.ejs', '*.htm', '*.html'],
  java: ['*.java', '*.jsp', '*.jspx', '*.properties'],
  jinja: ['*.j2', '*.jinja', '*.jinja2'],
  js: ['*.cjs', '*.js', '*.jsx', '*.mjs', '*.vue'],
  json: ['*.json', '*.sarif', 'composer.lock'],
  jsonl: ['*.jsonl'],
  julia: ['*.jl'],
  jupyter: ['*.ipynb', '*.jpynb'],
  kotlin: ['*.kt', '*.kts'],
  less: ['*.less'],
  lock: ['*.lock', 'package-lock.json'],
  log: ['*.log'],
  lua: ['*.lua'],
  make: ['*.mak', '*.mk', 'Makefile.*', '[Gg][Nn][Uu]makefile', '[Mm]akefile', '[Mm]akefile.am', '[Mm]akefile.in'],
  md: ['*.markdown', '*.md', '*.mdown', '*.mdwn', '*.mdx', '*.mkd', '*.mkdn'],
  nim: ['*.nim', '*.nimble', '*.nimf', '*.nims'],
  nix: ['*.nix'],
  objc: ['*.h', '*.m'],
  ocaml: ['*.ml', '*.mli', '*.mll', '*.mly'],
  perl: ['*.PL', '*.perl', '*.pl', '*.plh', '*.plx', '*.pm', '*.t'],
  php: ['*.php', '*.php3', '*.php4', '*.php5', '*.php7', '*.php8', '*.pht', '*.phtml'],
  protobuf: ['*.proto'],
  ps: ['*.cdxml', '*.ps1', '*.ps1xml', '*.psd1', '*.psm1'],
  py: ['*.py', '*.pyi'],
  r: ['*.R', '*.Rmd', '*.Rnw', '*.r', '*.rmd', '*.rnw'],
  rst: ['*.rst'],
  ruby: ['*.gemspec', '*.rake', '*.rb', '*.rbw', 'Gemfile', 'Rakefile', 'config.ru'],
  rust: ['*.rs'],
  sass: ['*.sass', '*.scss'],
  scala: ['*.sbt', '*.scala'],
  sh: ['*.bash', '*.bashrc', '*.csh', '*.ksh', '*.sh', '*.tcsh', '*.zsh', '.bash_profile', '.bashrc', '.profile', '.zshrc'],
  sql: ['*.psql', '*.sql'],
  svelte: ['*.svelte', '*.svelte.ts'],
  swift: ['*.swift'],
  tex: ['*.bib', '*.cls', '*.dtx', '*.ins', '*.ltx', '*.sty', '*.tex'],
  tf: ['*.tf', '*.tf.json', '*.tfvars', '*.tfvars.json'],
  toml: ['*.toml', 'Cargo.lock'],
  ts: ['*.cts', '*.mts', '*.ts', '*.tsx'],
  txt: ['*.txt'],
  vb: ['*.vb'],
  vue: ['*.vue'],
  xml: ['*.dtd', '*.rng', '*.sch', '*.xhtml', '*.xjb', '*.xml', '*.xml.dist', '*.xsd', '*.xsl', '*.xslt'],
  yaml: ['*.yaml', '*.yml'],
  zig: ['*.zig'],
}

const TYPE_ALIASES = {
  javascript: 'js', node: 'js', typescript: 'ts', python: 'py', golang: 'go', rs: 'rust', rb: 'ruby',
  'c++': 'cpp', cxx: 'cpp', csharp: 'cs', 'c#': 'cs', markdown: 'md', yml: 'yaml', shell: 'sh',
  bash: 'sh', zsh: 'sh', powershell: 'ps', pwsh: 'ps', ps1: 'ps', kt: 'kotlin', htm: 'html',
  text: 'txt', dockerfile: 'docker', makefile: 'make', jl: 'julia', ex: 'elixir', hs: 'haskell',
  pl: 'perl', proto: 'protobuf', objectivec: 'objc', 'objective-c': 'objc', batch: 'bat', cmd: 'bat',
  ipynb: 'jupyter', notebook: 'jupyter', terraform: 'tf', golang_: 'go',
}

/** type Grep → globs de nom. Accepte les noms rg, des synonymes, « .py », « *.py » ou une liste. */
function resolveType(value) {
  if (value === undefined || value === null || value === '') return null
  const globs = []
  for (let name of String(value).split(/[\s,;|]+/).filter(Boolean)) {
    name = name.trim()
    if (hasGlobChars(name)) { globs.push(name); continue }
    const key = name.toLowerCase().replace(/^\.+/, '')
    const known = TYPES[key] || TYPES[TYPE_ALIASES[key]]
    if (known) globs.push(...known)
    else if (/^[\w+#-]+$/.test(key)) globs.push(`*.${key}`)
    else throw new Error(`Unknown file type "${name}". Use a ripgrep type name (js, ts, py, rust, go, java, c, cpp, cs, css, html, json, md, yaml, sh, ps…) or the glob parameter instead (e.g. glob: "*.vue").`)
  }
  return globs.length ? [...new Set(globs)] : null
}

// --- fichiers d'exclusion ------------------------------------------------------------------

const IGNORE_FILES = [['rg', '.rgignore'], ['ignore', '.ignore'], ['git', '.gitignore']]
const IGNORE_KINDS = ['rg', 'ignore', 'git', 'exclude']

function parseIgnore(content) {
  const rules = []
  for (let line of content.replace(/^\uFEFF/, '').split(/\r?\n/)) {
    if (!line || line.startsWith('#')) continue
    line = line.replace(/(^|[^\\])\s+$/, '$1')
    if (!line.trim()) continue
    const rule = compileGlob(line)
    if (rule) rules.push(rule)
  }
  return rules.length ? rules : null
}

function readIgnoreRules(file) {
  try { return parseIgnore(fs.readFileSync(file, 'utf8')) } catch { return null }
}

/**
 * Règles d'un dossier. `rel(r)` convertit un chemin relatif à la base de recherche en
 * chemin relatif à ce dossier. null si le dossier n'a aucune règle.
 */
function makeLevel(dir, { names = null, git = true, exclude = false, rel }) {
  const level = { rel }
  let any = false
  for (const [kind, name] of IGNORE_FILES) {
    if ((kind === 'git' && !git) || (names && !names.has(name))) continue
    const rules = readIgnoreRules(path.join(dir, name))
    if (rules) { level[kind] = rules; any = true }
  }
  if (exclude) {
    const file = gitExcludeFile(dir)
    const rules = file ? readIgnoreRules(file) : null
    if (rules) { level.exclude = rules; any = true }
  }
  return any ? level : null
}

/**
 * Fichier info/exclude d'un dépôt : `.git/info/exclude`, ou, dans un worktree lié (où `.git`
 * est un fichier « gitdir: … »), celui du dossier git commun (`commondir`).
 */
function gitExcludeFile(dir) {
  const dotGit = path.join(dir, '.git')
  let st
  try { st = fs.statSync(dotGit) } catch { return null }
  if (st.isDirectory()) return path.join(dotGit, 'info', 'exclude')
  try {
    const m = /^gitdir:\s*(.+?)\s*$/m.exec(fs.readFileSync(dotGit, 'utf8'))
    if (!m) return null
    const gitDir = path.resolve(dir, m[1])
    let common = gitDir
    try { common = path.resolve(gitDir, fs.readFileSync(path.join(gitDir, 'commondir'), 'utf8').trim()) } catch { /* pas de commondir : dossier git propre */ }
    return path.join(common, 'info', 'exclude')
  } catch {
    return null
  }
}

// Précédence de rg : .rgignore, puis .ignore, puis .gitignore, puis .git/info/exclude ;
// pour chaque sorte, le dossier le plus profond qui se prononce l'emporte, et dans un
// fichier la dernière règle qui correspond.
function ignoredByLevels(levels, rel, isDir) {
  for (const kind of IGNORE_KINDS) {
    for (let i = levels.length - 1; i >= 0; i--) {
      const rules = levels[i][kind]
      if (!rules) continue
      const r = levels[i].rel(rel)
      for (let j = rules.length - 1; j >= 0; j--) {
        const rule = rules[j]
        if (rule.dirOnly && !isDir) continue
        if (rule.isMatch(r)) return !rule.negate
      }
    }
  }
  return false
}

function findGitRoot(start) {
  for (let dir = start, prev = null; dir !== prev; prev = dir, dir = path.dirname(dir)) {
    if (fs.existsSync(path.join(dir, '.git'))) return dir
  }
  return null
}

/** Règles des dossiers parents de `base` (comme rg : .gitignore seulement jusqu'à la racine git). */
function ancestorLevels(base, gitRoot) {
  const dirs = []
  for (let dir = path.dirname(base), prev = base; dir !== prev; prev = dir, dir = path.dirname(dir)) dirs.unshift(dir)
  const levels = []
  for (const dir of dirs) {
    const prefix = toPosix(path.relative(dir, base))
    const level = makeLevel(dir, {
      git: !gitRoot || isInside(dir, gitRoot),
      exclude: !!gitRoot && samePath(dir, gitRoot),
      rel: (r) => `${prefix}/${r}`,
    })
    if (level) levels.push(level)
  }
  return levels
}

// --- parcours (repli JS) -------------------------------------------------------------------

/** Budget partagé d'une recherche : délai, nombre de fichiers, annulation. */
function makeBudget(signal) {
  return {
    deadline: Date.now() + SCAN_TIMEOUT_MS,
    visited: 0,
    incomplete: null,
    signal,
    exhausted() {
      signal?.throwIfAborted()
      if (this.incomplete) return true
      if (this.visited > MAX_VISITED) this.incomplete = `more than ${MAX_VISITED} files were examined`
      else if (Date.now() > this.deadline) this.incomplete = `the search timed out after ${SCAN_TIMEOUT_MS / 1000}s`
      return !!this.incomplete
    },
    // Délai et annulation seulement : les fichiers déjà retenus sont lus même quand le
    // parcours s'est arrêté au plafond de fichiers examinés.
    expired() {
      signal?.throwIfAborted()
      if (Date.now() <= this.deadline) return false
      this.incomplete ||= `the search timed out after ${SCAN_TIMEOUT_MS / 1000}s`
      return true
    },
  }
}

/** Règles d'un dossier parcouru (ses fichiers d'exclusion), ajoutées à celles héritées. */
function levelsFor(dir, rel, entries, inherited, gitRoot) {
  if (!entries.some((e) => e.name === '.gitignore' || e.name === '.ignore' || e.name === '.rgignore' || (!rel && e.name === '.git'))) return inherited
  const level = makeLevel(dir, {
    names: new Set(entries.map((e) => e.name)),
    exclude: !rel && !!gitRoot && samePath(dir, gitRoot),
    rel: rel ? (r) => r.slice(rel.length + 1) : (r) => r,
  })
  return level ? [...inherited, level] : inherited
}

/**
 * Parcourt les fichiers sous `base` avec les règles de rg, plusieurs dossiers à la fois.
 * `excluded(rel, isDir)` écarte (et élague) une entrée, `accept(rel, name)` filtre les
 * fichiers ; `visit(abs, rel)` (synchrone) renvoie false pour arrêter. Liens symboliques
 * et jonctions ne sont pas suivis (comme rg sans --follow) : aucune boucle possible.
 * L'ordre de visite n'est pas déterministe : les appelants trient.
 */
function walkFiles(base, { excluded = () => false, accept = () => true, useIgnore = true, budget }, visit) {
  return new Promise((resolve, reject) => {
    const gitRoot = useIgnore ? findGitRoot(base) : null
    const queue = [{ dir: base, rel: '', levels: useIgnore ? ancestorLevels(base, gitRoot) : [] }]
    let active = 0
    let stopped = false
    let settled = false
    const settle = (err) => {
      if (settled) return
      settled = true
      if (err) reject(err)
      else resolve()
    }
    const expand = ({ dir, rel, levels: inherited }, entries) => {
      const levels = useIgnore ? levelsFor(dir, rel, entries, inherited, gitRoot) : inherited
      for (const entry of entries) {
        if (stopped) return
        const isDir = entry.isDirectory()
        if (!isDir && !entry.isFile()) continue
        const childRel = rel ? `${rel}/${entry.name}` : entry.name
        if (excluded(childRel, isDir)) continue
        if (levels.length && ignoredByLevels(levels, childRel, isDir)) continue
        if (isDir) {
          queue.push({ dir: path.join(dir, entry.name), rel: childRel, levels })
          continue
        }
        budget.visited++
        if (accept(childRel, entry.name) && visit(path.join(dir, entry.name), childRel) === false) stopped = true
      }
    }
    const pump = () => {
      if (settled) return
      try {
        while (!stopped && active < WALK_WIDTH && queue.length) {
          // Délai, plafond ou annulation (lève l'erreur d'abandon).
          if (budget.exhausted()) { stopped = true; break }
          const item = queue.pop()
          active++
          fs.promises.readdir(item.dir, { withFileTypes: true })
            .then((entries) => { if (!stopped && !settled) expand(item, entries) }, () => { /* dossier illisible : ignoré, comme rg */ })
            .then(() => { active--; pump() }, (err) => { active--; stopped = true; settle(err) })
        }
      } catch (err) {
        stopped = true
        settle(err)
        return
      }
      if (!active && (stopped || !queue.length)) settle()
    }
    pump()
  })
}

/** Exclusions (globs négatifs + .git + node_modules) : élaguent fichiers et dossiers. */
function makeExcluder(globs, nocase) {
  const rules = globs.map((g) => compileGlob(g, { nocase })).filter(Boolean)
  return (rel, isDir) => {
    for (let i = rules.length - 1; i >= 0; i--) {
      const rule = rules[i]
      if (rule.dirOnly && !isDir) continue
      if (rule.isMatch(rel)) return rule.negate
    }
    return false
  }
}

async function mapPool(items, size, fn) {
  let next = 0
  const worker = async () => {
    while (next < items.length) {
      const i = next++
      await fn(items[i], i)
    }
  }
  await Promise.all(Array.from({ length: Math.min(size, items.length) }, worker))
}

// --- chemins d'entrée ----------------------------------------------------------------------

const workDir = (ctx) => ctx?.cwd || ctx?.root || process.cwd()

/** Valeur optionnelle : les petits modèles écrivent parfois "undefined", "null" ou "". */
function optionalString(value) {
  if (value === undefined || value === null) return undefined
  const s = String(value).trim()
  if (!s || /^(undefined|null|none)$/i.test(s)) return undefined
  return s
}

function levenshtein(a, b) {
  if (Math.abs(a.length - b.length) > 3) return 99
  const row = Array.from({ length: b.length + 1 }, (_, i) => i)
  for (let i = 1; i <= a.length; i++) {
    let prev = row[0]
    row[0] = i
    for (let j = 1; j <= b.length; j++) {
      const tmp = row[j]
      row[j] = Math.min(row[j] + 1, row[j - 1] + 1, prev + (a[i - 1] === b[j - 1] ? 0 : 1))
      prev = tmp
    }
  }
  return row[b.length]
}

/** Message « n'existe pas » qui dit quoi faire : noms proches, sinon parent existant le plus proche. */
function missingPathError(abs, kind, ctx) {
  let message = `${kind} does not exist: ${abs}.`
  let dir = path.dirname(abs)
  const name = path.basename(abs).toLowerCase()
  let names = null
  try { names = fs.readdirSync(dir) } catch { /* parent absent */ }
  if (names) {
    const close = names
      .map((n) => ({ n, d: n.toLowerCase() === name ? 0 : n.toLowerCase().includes(name) || name.includes(n.toLowerCase()) ? 1 : levenshtein(n.toLowerCase(), name) }))
      .filter((x) => x.d <= Math.max(2, Math.floor(name.length / 3)))
      .sort((a, b) => a.d - b.d)
      .slice(0, 5)
      .map((x) => path.join(dir, x.n))
    if (close.length) message += ` Did you mean: ${close.join(', ')}?`
  } else {
    while (dir !== path.dirname(dir) && !fs.existsSync(dir)) dir = path.dirname(dir)
    message += ` The closest existing parent directory is ${dir}.`
  }
  return new Error(`${message} The current working directory is ${workDir(ctx)}. List the directory with the shell (ls or Get-ChildItem) to find the right path.`)
}

function statOrNull(p) {
  try { return fs.statSync(p) } catch { return null }
}

/**
 * Sortie trop longue pour le modèle : output.js enregistre le texte COMPLET et rend un
 * aperçu de tête suivi de l'indication du fichier (Grep / Read offset). L'indication est
 * séparée de l'aperçu pour rester en dernier après les notes propres à chaque outil.
 * @returns {{ truncated: boolean, preview: string, hint: string, file?: string }}
 */
function spill(text, ctx, tool, limits = {}) {
  const { truncateForModel } = require('../output')
  const t = truncateForModel(text, { sessionId: ctx?.sessionId, id: ctx?.toolCallId || tool, direction: 'head', ...limits })
  if (!t.truncated) return { truncated: false, preview: t.text, hint: '' }
  const cut = t.text.lastIndexOf('\n\n')
  return { truncated: true, preview: t.text.slice(0, cut), hint: t.text.slice(cut + 2), file: t.file }
}

// --- utilitaires de Grep ------------------------------------------------------------------

// Dernier segment d'un motif, utilisable comme filtre de nom pour réduire le travail de rg.
function nameFilterOf(glob) {
  const g = glob.replace(/^\//, '')
  const last = g.split('/').pop()
  if (!last || last === '**' || /^\*+$/.test(last)) return null
  // Accolade ou classe coupée par un « / » (« src/{a,b/c}.ts ») : pas de pré-filtre sûr.
  const count = (re) => (last.match(re) || []).length
  if (count(/\{/g) !== count(/\}/g) || count(/\[/g) !== count(/\]/g) || /\{[^}]*$/.test(g.slice(0, g.length - last.length))) return null
  return last
}

async function withMtimes(files) {
  const out = []
  await mapPool(files, 32, async (abs) => {
    try { out.push({ path: abs, mtimeMs: (await fs.promises.stat(abs)).mtimeMs }) } catch { /* disparu entre-temps */ }
  })
  return out.sort(byMtime)
}

const byPath = (a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0)
const byMtime = (a, b) => b.mtimeMs - a.mtimeMs || byPath(a, b)

// --- Grep ----------------------------------------------------------------------------------

const MODES = ['content', 'files_with_matches', 'count']
const MODE_SYNONYMS = {
  files: 'files_with_matches', file: 'files_with_matches', files_with_match: 'files_with_matches', filenames: 'files_with_matches',
  file_names: 'files_with_matches', paths: 'files_with_matches', list: 'files_with_matches', l: 'files_with_matches',
  lines: 'content', matches: 'content', text: 'content', match: 'content', contents: 'content',
  counts: 'count', c: 'count', count_matches: 'count',
}

function toInt(value, fallback) {
  if (value === undefined || value === null || value === '') return fallback
  const n = typeof value === 'number' ? value : Number(String(value).trim())
  return Number.isFinite(n) ? Math.trunc(n) : fallback
}

function toBool(value, fallback) {
  if (value === undefined || value === null || value === '') return fallback
  if (typeof value === 'boolean') return value
  if (typeof value === 'number') return value !== 0
  return /^(true|1|yes|on)$/i.test(String(value).trim())
}

/** Tolérance avant validation : nombres et booléens écrits en texte, mode synonyme, "null". */
function normalizeGrepArgs(args) {
  if (!args || typeof args !== 'object') return args
  const out = { ...args }
  for (const key of ['path', 'glob', 'type']) {
    if (key in out && typeof out[key] === 'string' && optionalString(out[key]) === undefined) delete out[key]
  }
  if (Array.isArray(out.glob)) out.glob = out.glob.filter((g) => typeof g === 'string').join(' ')
  if (typeof out.output_mode === 'string') {
    const mode = out.output_mode.trim().toLowerCase().replace(/[\s-]+/g, '_')
    out.output_mode = MODES.includes(mode) ? mode : MODE_SYNONYMS[mode] || out.output_mode
  }
  for (const key of ['-A', '-B', '-C', 'head_limit', 'offset']) {
    if (typeof out[key] === 'string' && /^\s*-?\d+\s*$/.test(out[key])) out[key] = Number(out[key])
    if (out[key] === null) delete out[key]
  }
  for (const key of ['-i', '-n', 'multiline']) {
    if (typeof out[key] === 'string' || typeof out[key] === 'number') out[key] = toBool(out[key], false)
    if (out[key] === null) delete out[key]
  }
  return out
}

// Syntaxe ripgrep (Rust) → RegExp JavaScript, pour les constructions courantes.
const POSIX_CLASSES = {
  alpha: 'a-zA-Z', digit: '0-9', alnum: 'a-zA-Z0-9', upper: 'A-Z', lower: 'a-z', space: '\\s',
  xdigit: '0-9A-Fa-f', word: '\\w', blank: ' \\t', cntrl: '\\x00-\\x1f\\x7f', print: '\\x20-\\x7e',
  graph: '\\x21-\\x7e', punct: '!-\\/:-@\\[-`{-~',
}

function compileJsRegex(pattern, { ignoreCase, multiline }) {
  let source = pattern
  const flags = new Set(multiline ? ['m', 's'] : [])
  if (ignoreCase) flags.add('i')
  const inline = /^\(\?([imsxuU]+)\)/.exec(source)
  if (inline) {
    source = source.slice(inline[0].length)
    if (inline[1].includes('i')) flags.add('i')
    if (inline[1].includes('s')) flags.add('s')
  }
  source = source
    .replace(/\(\?P</g, '(?<')
    .replace(/\\A/g, multiline ? '(?<![\\s\\S])' : '^')
    .replace(/\\z/g, multiline ? '(?![\\s\\S])' : '$')
    .replace(/\[:(alpha|digit|alnum|upper|lower|space|xdigit|word|blank|cntrl|print|graph|punct):\]/g, (_m, name) => POSIX_CLASSES[name])
    .replace(/\\([pP])([A-Z])(?![{a-zA-Z])/g, '\\$1{$2}')
  const base = [...flags].join('')
  if (/\\[pP]\{/.test(source)) {
    try { return new RegExp(source, base + 'u') } catch { /* sans u */ }
  }
  return new RegExp(source, base)
}

function invalidRegexError(pattern, detail) {
  return new Error(`Invalid regular expression "${pattern}": ${detail}. Grep patterns are regular expressions (ripgrep syntax): escape special characters with a backslash to search for them literally, e.g. "interface\\{\\}" to find "interface{}", "foo\\(" to find "foo(", "a\\.b" to find "a.b".`)
}

function rgMessage(stderr) {
  const lines = stderr.split(/\r?\n/).map((l) => l.replace(/^rg:\s*/, '').trim()).filter(Boolean)
  const error = lines.find((l) => /^error:/i.test(l))
  return (error ? error.replace(/^error:\s*/i, '') : lines.join(' ')).replace(/\.$/, '')
}

function jsRegexMessage(err) {
  const m = String(err?.message || err)
  return (m.split(': ').pop() || m).replace(/\.$/, '')
}

/** Requête Grep normalisée (chemins absolus, globs, type, options). */
function planGrep(rawInput, ctx) {
  const input = normalizeGrepArgs(rawInput)
  const pattern = typeof input.pattern === 'string' ? input.pattern : input.pattern == null ? '' : String(input.pattern)
  if (!pattern) throw new Error('The pattern is empty. Give a regular expression to search for, e.g. "TODO" or "function\\s+\\w+".')
  const cwd = workDir(ctx)
  const mode = MODES.includes(input.output_mode) ? input.output_mode : 'files_with_matches'
  let globs = splitGlobList(input.glob ?? [])
  let base = cwd
  const given = optionalString(input.path)
  if (given) {
    base = normalizeInputPath(given, { cwd, bashTmp: true })
    // Un motif glissé dans path (« src/**\/*.ts ») : partie fixe = chemin, reste = glob.
    if (!statOrNull(base) && hasGlobChars(isWin ? given.replace(/\\/g, '/') : given)) {
      const { prefix, rest } = splitStatic(toPosix(given))
      base = normalizeInputPath(prefix || '.', { cwd, bashTmp: true })
      globs = [...globs, `/${rest}`]
    }
  }
  const context = Math.min(MAX_CONTEXT, Math.max(0, toInt(input['-C'], 0)))
  // Un saut de ligne dans le motif (« \n » échappé ou littéral) ne peut correspondre
  // qu'en mode multiligne : on l'active plutôt que de répondre « aucun résultat »
  // (rg refuserait même le motif).
  const needsMultiline = /(^|[^\\])(\\\\)*\\[nr]/.test(pattern) || /[\r\n]/.test(pattern)
  const multiline = toBool(input.multiline, false) || needsMultiline
  const q = {
    pattern, mode, base,
    // Motif réellement exécuté (les deux moteurs) : sauts de ligne tolérants au CRLF.
    regex: multiline ? crlfNewlines(pattern) : pattern,
    ignoreCase: toBool(input['-i'], false),
    multiline,
    after: Math.min(MAX_CONTEXT, Math.max(0, toInt(input['-A'], context))),
    before: Math.min(MAX_CONTEXT, Math.max(0, toInt(input['-B'], context))),
    lineNumbers: toBool(input['-n'], true),
    headLimit: Math.max(0, toInt(input.head_limit, GREP_HEAD_LIMIT)),
    offset: Math.max(0, toInt(input.offset, 0)),
    type: input.type,
    typeGlobs: resolveType(input.type),
    rawGlobs: globs,
  }
  q.globs = globs.map((g) => normalizeUserGlob(g, base)).filter(Boolean)
  q.positive = q.globs.filter((g) => !g.startsWith('!'))
  q.negative = q.globs.filter((g) => g.startsWith('!'))
  const mentionsModules = toPosix(base).split('/').includes('node_modules') || q.globs.some((g) => /node_modules/.test(g))
  q.exclusions = [...q.negative, '!.git', ...(mentionsModules ? [] : ['!node_modules'])]
  return q
}

// Filtres fins communs aux deux moteurs : type (nom, sensible à la casse comme rg) ET
// globs positifs (chemin relatif à la base, insensibles à la casse sous Windows).
function makeFileFilter(q) {
  const types = q.typeGlobs ? q.typeGlobs.map((g) => picomatch(g.replace(/(^|[^\\])\[!/g, '$1[^'), GLOB_OPTIONS)) : null
  const globs = q.positive.map((g) => compileGlob(g, { nocase: isWin })).filter(Boolean)
  return (rel, name) => (!types || types.some((m) => m(name))) && (!globs.length || globs.some((m) => m.isMatch(rel)))
}

/** Accumulateur de résultats, commun aux deux moteurs. */
function makeCollector(mode) {
  const files = new Map()
  let lines = 0
  const c = {
    incomplete: null,
    files,
    skipped: [],        // gros fichiers non lus (multiligne, repli JS)
    reset() { files.clear(); lines = 0; c.incomplete = null; c.skipped = [] },
    addFile(p) {
      if (!files.has(p)) files.set(p, { path: p })
      if (files.size >= MAX_PATHS) { c.incomplete = `more than ${MAX_PATHS} files matched`; return false }
      return true
    },
    addCount(p, count) {
      if (count > 0) files.set(p, { path: p, count })
      if (files.size >= MAX_PATHS) { c.incomplete = `more than ${MAX_PATHS} files matched`; return false }
      return true
    },
    addLine(p, n, text, match) {
      let entry = files.get(p)
      if (!entry) files.set(p, (entry = { path: p, lines: new Map() }))
      const prev = entry.lines.get(n)
      if (!prev) lines++
      if (!prev || (match && !prev.match)) entry.lines.set(n, { text, match })
      if (lines >= MAX_LINES) { c.incomplete = `more than ${MAX_LINES} lines matched`; return false }
      return true
    },
  }
  return c
}

function rgGrepArgs(q, { pcre = false } = {}) {
  const args = ['--no-config', '--hidden', '--no-messages', '--crlf']
  if (!findGitRoot(q.searchDir)) args.push('--no-require-git')
  if (isWin) args.push('--glob-case-insensitive')
  args.push(q.ignoreCase ? '--ignore-case' : '--case-sensitive')
  if (q.multiline) args.push('--multiline', '--multiline-dotall')
  if (pcre) args.push('--pcre2')
  for (const g of q.exclusions) args.push('--glob', g)
  // Pré-filtre de noms pour rg ; le filtre exact (type ET globs) est réappliqué ensuite.
  const names = q.typeGlobs || (q.positive.length && q.positive.every((g) => nameFilterOf(g))
    ? q.positive.map((g) => (isWin ? caseFoldGlob(nameFilterOf(g)) : nameFilterOf(g)))
    : null)
  if (names && !q.isFile) {
    for (const g of names) args.push('--type-add', `hector:${g}`)
    args.push('--type', 'hector')
  }
  if (q.mode === 'files_with_matches') args.push('--files-with-matches', '--null')
  else if (q.mode === 'count') args.push('--count', '--null', '--with-filename')
  else args.push('--json', '--after-context', String(q.after), '--before-context', String(q.before))
  args.push('--regexp', q.regex ?? q.pattern, '--', q.base)
  return args
}

function jsonText(value) {
  if (!value) return ''
  if (typeof value.text === 'string') return value.text
  if (typeof value.bytes === 'string') return Buffer.from(value.bytes, 'base64').toString('utf8')
  return ''
}

async function grepWithRg(q, signal) {
  const collector = makeCollector(q.mode)
  const onRecord = (rec) => {
    if (q.mode === 'files_with_matches') return collector.addFile(path.normalize(rec))
    if (q.mode === 'count') {
      const sep = rec.lastIndexOf('\0')
      if (sep === -1) return true
      return collector.addCount(path.normalize(rec.slice(0, sep)), Number(rec.slice(sep + 1)) || 0)
    }
    let msg
    try { msg = JSON.parse(rec) } catch { return true }
    if (msg.type !== 'match' && msg.type !== 'context') return true
    const file = path.normalize(jsonText(msg.data.path))
    const rows = jsonText(msg.data.lines).split('\n')
    if (rows.length > 1 && rows[rows.length - 1] === '') rows.pop()
    for (let i = 0; i < rows.length; i++) {
      if (!collector.addLine(file, msg.data.line_number + i, rows[i].replace(/\r$/, ''), msg.type === 'match')) return false
    }
    return true
  }
  const run = (pcre) => {
    collector.reset()
    return runRg(rgGrepArgs(q, { pcre }), { cwd: q.searchDir, signal, separator: q.mode === 'files_with_matches' ? '\0' : '\n', onRecord })
  }
  let res = await run(false)
  if (res.code === 2 && res.stderr.trim() && /look-?around|backreference/i.test(res.stderr)) {
    const retry = await run(true)
    if (retry.code !== 2 || !retry.stderr.trim()) res = retry
    else res = { ...retry, stderr: res.stderr }
  }
  if (res.code === 2 && res.stderr.trim()) {
    const message = rgMessage(res.stderr)
    if (/glob/i.test(res.stderr) && !/regex/i.test(res.stderr)) throw new Error(`Invalid glob: ${message}. Check the glob parameter (e.g. "*.js", "**/*.{ts,tsx}", "!*.min.js").`)
    // Syntaxe refusée par rg mais valable en JavaScript : le repli JS s'en charge.
    if (q.jsRegex) return null
    if (/regex|pattern|escape|look-?around|backreference|repetition|unclosed|unopened|group|class/i.test(res.stderr)) throw invalidRegexError(q.pattern, message)
    return null
  }
  if (res.timedOut) collector.incomplete = `the search timed out after ${SCAN_TIMEOUT_MS / 1000}s`
  return collector
}

/**
 * Décode un fichier comme rg (BOM UTF-8/UTF-16). Binaire : null si un octet NUL figure
 * dans les 64 premiers Ko ; plus loin, seules les lignes entières d'avant sont gardées
 * et `binary` est vrai (rg s'arrête là, et écarte alors le fichier du mode count). Un
 * fichier désigné explicitement est lu en entier, octets NUL compris (lignes inchangées).
 * @returns {{ text: string, binary: boolean } | null}
 */
function decodeFile(buffer, explicit) {
  if (buffer[0] === 0xef && buffer[1] === 0xbb && buffer[2] === 0xbf) buffer = buffer.subarray(3)
  else if (buffer[0] === 0xff && buffer[1] === 0xfe) return { text: buffer.subarray(2).toString('utf16le'), binary: false }
  else if (buffer[0] === 0xfe && buffer[1] === 0xff) {
    const body = buffer.subarray(2, 2 + ((buffer.length - 2) & ~1))
    return { text: Buffer.from(body).swap16().toString('utf16le'), binary: false }
  }
  const nul = explicit ? -1 : buffer.indexOf(0)
  if (nul === -1) return { text: buffer.toString('utf8'), binary: false }
  if (nul < BINARY_PROBE) return null
  return { text: buffer.subarray(0, buffer.lastIndexOf(0x0a, nul) + 1).toString('utf8'), binary: true }
}

/**
 * Recherche ligne à ligne (tout sauf le multiligne), commune aux fichiers lus d'un bloc
 * et à ceux lus en flux : contexte -B/-A géré au fil de l'eau. push(ligne) renvoie
 * false pour arrêter (première correspondance en files_with_matches, limite atteinte).
 */
function lineSearcher(file, q, collector) {
  const before = []
  let n = 0
  let after = 0
  const s = {
    count: 0,
    push(raw) {
      n++
      const text = raw.charCodeAt(raw.length - 1) === 13 ? raw.slice(0, -1) : raw
      if (q.jsRegex.test(text)) {
        s.count++
        if (q.mode === 'files_with_matches') return false
        if (q.mode !== 'content') return true
        for (const b of before.splice(0)) if (!collector.addLine(file, b.n, b.text, false)) return false
        after = q.after
        return collector.addLine(file, n, text, true)
      }
      if (q.mode !== 'content') return true
      if (after > 0) {
        after--
        return collector.addLine(file, n, text, false)
      }
      if (q.before > 0) {
        before.push({ n, text })
        if (before.length > q.before) before.shift()
      }
      return true
    },
  }
  return s
}

/** Fin d'un fichier : fichier ou compte enregistré (le contenu l'est au fil de la lecture). */
function finishFile(file, q, collector, count, binary) {
  if (!count) return
  if (q.mode === 'files_with_matches') collector.addFile(file)
  else if (q.mode === 'count' && !binary) collector.addCount(file, count)
}

/**
 * Gros fichier lu en flux (hors multiligne), sans limite de taille comme rg : blocs
 * d'1 Mo, lignes découpées au fil de l'eau, délai et annulation vérifiés à chaque bloc.
 */
async function streamSearch(file, explicit, q, collector, budget) {
  const searcher = lineSearcher(file, q, collector)
  const stream = fs.createReadStream(file, { highWaterMark: 1 << 20 })
  let decoder = null
  let swap = false
  let carry = null
  let pending = ''
  let binary = false
  let stopped = false
  try {
    for await (let chunk of stream) {
      if (budget.expired()) { stopped = true; break }
      if (!decoder) {
        if (chunk[0] === 0xef && chunk[1] === 0xbb && chunk[2] === 0xbf) chunk = chunk.subarray(3)
        else if (chunk[0] === 0xff && chunk[1] === 0xfe) { decoder = new StringDecoder('utf16le'); chunk = chunk.subarray(2) }
        else if (chunk[0] === 0xfe && chunk[1] === 0xff) { decoder = new StringDecoder('utf16le'); swap = true; chunk = chunk.subarray(2) }
        if (!decoder) {
          decoder = new StringDecoder('utf8')
          const nul = explicit ? -1 : chunk.indexOf(0)
          if (nul !== -1 && nul < BINARY_PROBE) return
        }
      }
      if (swap) {
        if (carry) chunk = Buffer.concat([carry, chunk])
        carry = chunk.length % 2 ? chunk.subarray(chunk.length - 1) : null
        chunk = Buffer.from(chunk.subarray(0, chunk.length - (carry ? 1 : 0))).swap16()
      } else if (!explicit && decoder.encoding === 'utf8') {
        const nul = chunk.indexOf(0)
        if (nul !== -1) {
          // Données binaires plus loin : on s'arrête avant la ligne qui les contient.
          binary = true
          chunk = chunk.subarray(0, nul)
        }
      }
      const lines = (pending + decoder.write(chunk)).split('\n')
      pending = lines.pop()
      for (const line of lines) {
        if (!searcher.push(line)) { stopped = true; break }
      }
      if (stopped || binary) break
    }
    if (!stopped && !binary) {
      const rest = pending + decoder.end()
      if (rest) searcher.push(rest)
    }
  } finally {
    stream.destroy()
  }
  finishFile(file, q, collector, searcher.count, binary)
}

function lineStartsOf(text) {
  const starts = [0]
  for (let i = text.indexOf('\n'); i !== -1; i = text.indexOf('\n', i + 1)) starts.push(i + 1)
  return starts
}

function lineAt(starts, offset) {
  let lo = 0
  let hi = starts.length - 1
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1
    if (starts[mid] <= offset) lo = mid
    else hi = mid - 1
  }
  return lo
}

/** Cherche dans un texte entier (fichier lu d'un bloc) ; alimente le collecteur. */
function searchText(file, text, q, collector, binary = false) {
  const rows = text.split('\n')
  if (text.endsWith('\n')) rows.pop()
  if (!q.multiline) {
    const searcher = lineSearcher(file, q, collector)
    for (const row of rows) if (!searcher.push(row)) break
    return finishFile(file, q, collector, searcher.count, binary)
  }
  const row = (i) => (rows[i].endsWith('\r') ? rows[i].slice(0, -1) : rows[i])
  const matched = []
  let count = 0
  const starts = lineStartsOf(text)
  const seen = new Set()
  for (const m of text.matchAll(q.jsRegexGlobal)) {
    count++
    if (q.mode === 'files_with_matches') break
    if (q.mode === 'count') continue
    const first = lineAt(starts, m.index)
    const last = lineAt(starts, Math.max(m.index, m.index + m[0].length - 1))
    for (let i = first; i <= last && i < rows.length; i++) if (!seen.has(i)) { seen.add(i); matched.push(i) }
  }
  if (q.mode !== 'content') return finishFile(file, q, collector, count, binary)
  matched.sort((a, b) => a - b)
  const shown = new Map()
  for (const i of matched) {
    for (let j = Math.max(0, i - q.before); j <= Math.min(rows.length - 1, i + q.after); j++) if (!shown.has(j)) shown.set(j, false)
    shown.set(i, true)
  }
  for (const [i, match] of [...shown].sort((a, b) => a[0] - b[0])) {
    if (!collector.addLine(file, i + 1, row(i), match)) return
  }
}

async function grepWithJs(q, signal) {
  if (!q.jsRegex) throw invalidRegexError(q.pattern, q.jsRegexError)
  const collector = makeCollector(q.mode)
  const budget = makeBudget(signal)
  const searchFile = async (abs, explicit) => {
    if (collector.incomplete || budget.expired()) return
    let stat
    try { stat = await fs.promises.stat(abs) } catch { return }
    if (q.multiline && stat.size > MAX_FILE_BYTES) {
      // Le multiligne exige le fichier entier en mémoire : au-delà, signalé plutôt que tu.
      collector.skipped.push(abs)
      return
    }
    try {
      if (!q.multiline && stat.size > STREAM_BYTES) return await streamSearch(abs, explicit, q, collector, budget)
      const decoded = decodeFile(await fs.promises.readFile(abs), explicit)
      if (decoded) searchText(abs, decoded.text, q, collector, decoded.binary)
    } catch (err) {
      if (signal?.aborted) throw err
      // Fichier disparu ou illisible entre-temps : ignoré, comme rg --no-messages.
    }
  }
  if (q.isFile) await searchFile(q.base, true)
  else {
    const files = []
    await walkFiles(q.base, { excluded: makeExcluder(q.exclusions, isWin), accept: makeFileFilter(q), budget }, (abs) => { files.push(abs) })
    await mapPool(files, SEARCH_WIDTH, (abs) => searchFile(abs, false))
  }
  collector.incomplete = collector.incomplete || budget.incomplete
  return collector
}

/** Exécute une recherche Grep ; renvoie le collecteur (après filtres communs) et le moteur utilisé. */
async function runGrep(q, signal) {
  try {
    q.jsRegex = compileJsRegex(q.regex ?? q.pattern, q)
    if (q.multiline) q.jsRegexGlobal = new RegExp(q.jsRegex.source, q.jsRegex.flags + 'g')
  } catch (err) {
    q.jsRegex = null
    q.jsRegexError = jsRegexMessage(err)
  }
  const stat = statOrNull(q.base)
  q.isFile = !!stat && !stat.isDirectory()
  q.searchDir = q.isFile ? path.dirname(q.base) : q.base
  let collector = null
  let engine = 'javascript'
  if (getRgPath()) {
    try {
      collector = await grepWithRg(q, signal)
      if (collector) engine = 'ripgrep'
    } catch (err) {
      if (!err.rgUnavailable) throw err
    }
  }
  if (!collector) collector = await grepWithJs(q, signal)
  // Filtre exact commun (rg n'a reçu qu'un pré-filtre de noms).
  if (!q.isFile && engine === 'ripgrep') {
    const accept = makeFileFilter(q)
    for (const p of [...collector.files.keys()]) {
      if (!accept(toPosix(path.relative(q.base, p)), path.basename(p))) collector.files.delete(p)
    }
  }
  return { collector, engine }
}

// Ligne trop longue (fichier minifié) : fenêtre autour de la première correspondance.
// Les octets NUL (fichier binaire désigné explicitement) sont rendus visibles.
function clipLine(text, regex) {
  let out = text
  if (text.length > MAX_LINE) {
    let start = 0
    if (regex && !regex.flags.includes('m')) {
      const m = regex.exec(text)
      if (m) start = Math.max(0, m.index - 100)
    }
    const end = Math.min(text.length, start + MAX_LINE)
    out = `${start > 0 ? '[…] ' : ''}${text.slice(start, end)}${end < text.length ? ` […${text.length - end} more characters]` : ''}`
  }
  return out.includes('\0') ? out.replace(/\0/g, '␀') : out
}

/**
 * Page de résultats (offset puis head_limit, comme « | tail -n +N | head -N ») ; une
 * page trop longue pour le modèle est sauvegardée en entier (output.js), pas coupée.
 * Ordre : en-tête + aperçu, note de pagination, notes, indication du fichier sauvegardé.
 */
function renderPage(entries, q, unit, ctx, { header = '', notes = [] } = {}) {
  const total = entries.length
  if (q.offset >= total) {
    return { output: `No more results: offset=${q.offset} but there are only ${total} ${unit}. Use a smaller offset.`, truncated: false }
  }
  const end = q.headLimit ? Math.min(total, q.offset + q.headLimit) : total
  const s = spill(entries.slice(q.offset, end).join('\n'), ctx, 'Grep', { maxBytes: MAX_OUTPUT })
  const parts = [header ? `${header}\n${s.preview}` : s.preview]
  if (end < total) parts.push(`(Results truncated: showing ${unit} ${q.offset + 1}-${end} of ${total}. Call Grep again with offset=${end} to see more, or narrow the search with path, glob or type.)`)
  parts.push(...notes)
  if (s.hint) parts.push(s.hint)
  return { output: parts.join('\n\n'), truncated: end < total || s.truncated }
}

async function formatGrep(q, collector, ctx) {
  const files = [...collector.files.values()]
  const notes = []
  if (collector.skipped.length) {
    const n = collector.skipped.length
    const names = collector.skipped.slice(0, 5).join(', ') + (n > 5 ? ', …' : '')
    notes.push(`(Multiline mode skipped ${n} file${n === 1 ? '' : 's'} larger than ${MAX_FILE_BYTES / 1024 / 1024} MB: ${names}. Search ${n === 1 ? 'it' : 'them'} without multiline, or Read the relevant part with offset/limit.)`)
  }
  if (collector.incomplete) notes.push(`(The search stopped early: ${collector.incomplete}. Results may be incomplete: narrow the path, glob or pattern.)`)
  if (!files.length) {
    const where = [
      `under ${q.base}`,
      q.positive.length ? `in files matching ${q.positive.map((g) => `"${g}"`).join(', ')}` : '',
      q.type ? `of type "${q.type}"` : '',
    ].filter(Boolean).join(' ')
    const escapeHint = /[()[\]{}.*+?|^$\\]/.test(q.pattern)
      ? ' The pattern is a regular expression: escape special characters such as ( ) [ ] { } . * + ? | with a backslash to match them literally.'
      : ''
    const none = `No matches found\n(Searched ${where}${q.ignoreCase ? '' : ', case-sensitive'}. Files ignored by .gitignore and node_modules are skipped unless you pass their directory as path.${escapeHint})`
    return { output: [none, ...notes].join('\n\n'), numFiles: 0, count: 0, truncated: false }
  }
  if (q.mode === 'files_with_matches') {
    // Plus récents d'abord : ce qu'on vient de toucher est le plus souvent ce qu'on cherche.
    const sorted = await withMtimes(files.map((f) => f.path))
    const header = `Found ${sorted.length} file${sorted.length === 1 ? '' : 's'}`
    const page = renderPage(sorted.map((f) => f.path), q, 'files', ctx, { header, notes })
    return { ...page, numFiles: sorted.length, count: sorted.length, files: sorted.map((f) => f.path) }
  }
  files.sort(byPath)
  if (q.mode === 'count') {
    const total = files.reduce((sum, f) => sum + f.count, 0)
    const summary = `Found ${total} total occurrence${total === 1 ? '' : 's'} across ${files.length} file${files.length === 1 ? '' : 's'}.`
    const page = renderPage(files.map((f) => `${f.path}:${f.count}`), q, 'entries', ctx, { notes: [summary, ...notes] })
    return { ...page, numFiles: files.length, count: total }
  }
  const out = []
  const withContext = q.before > 0 || q.after > 0
  let matchedLines = 0
  let prev = null
  for (const file of files) {
    const numbers = [...file.lines.keys()].sort((a, b) => a - b)
    for (const n of numbers) {
      const { text, match } = file.lines.get(n)
      if (match) matchedLines++
      if (withContext && prev && (prev.path !== file.path || prev.n !== n - 1)) out.push('--')
      const sep = match ? ':' : '-'
      const line = clipLine(text, q.jsRegex)
      out.push(q.lineNumbers ? `${file.path}${sep}${n}${sep}${line}` : `${file.path}${sep}${line}`)
      prev = { path: file.path, n }
    }
  }
  return { ...renderPage(out, q, 'lines', ctx, { notes }), numFiles: files.length, count: matchedLines }
}

// --- définitions des outils ------------------------------------------------------------------

const GREP_DESCRIPTION = `A powerful search tool built on ripgrep.

Usage:
- ALWAYS use Grep for search tasks. NEVER run \`grep\`, \`rg\`, \`findstr\` or \`Select-String\` through Bash or PowerShell: this tool is faster and returns absolute paths.
- Supports full regex syntax (e.g. "log.*Error", "function\\s+\\w+").
- Filter files with the glob parameter (e.g. "*.js", "**/*.tsx", "src/**/*.{ts,tsx}", "!*.min.js") or the type parameter (e.g. "js", "py", "rust"). Both can be combined.
- Output modes: "files_with_matches" (default) lists matching file paths, most recently modified first; "content" shows matching lines as path:line:text (supports -A/-B/-C context and -n line numbers); "count" shows the number of matching lines per file.
- Results are paginated: head_limit (default ${GREP_HEAD_LIMIT}, 0 = no limit) and offset apply to output lines or entries. Start with files_with_matches, then read the relevant files or use content with a narrower path.
- Use the Agent tool for open-ended searches requiring multiple rounds.
- Pattern syntax: ripgrep regular expressions (not grep): literal braces, parentheses and dots need escaping (use \`interface\\{\\}\` to find \`interface{}\`, \`foo\\(\` to find \`foo(\`).
- Multiline matching: by default patterns match within single lines only. For cross-line patterns like \`struct \\{[\\s\\S]*?field\`, set multiline: true.
- Files ignored by .gitignore, the .git directory and node_modules are skipped unless the path points inside them.`

const pathTarget = (resolve) => (input, ctx) => {
  try { return { path: resolve(input, ctx) } } catch { return { path: workDir(ctx) } }
}

/**
 * Recherche sans chemin lancée depuis un sous-dossier (le shell y est resté après un `cd`) :
 * le résultat le dit, pour que le modèle ne conclue pas qu'un fichier manque au projet
 * (essais, n° 51).
 */
function subdirNote(input, q, ctx) {
  const root = ctx?.root
  if (!root || optionalString(normalizeGrepArgs(input).path)) return ''
  if (path.resolve(q.base).toLowerCase() === path.resolve(root).toLowerCase()) return ''
  return `\n\n(Searched in the current directory ${q.base}, not the whole project: the project root is ${root}. Pass path to search elsewhere.)`
}

const Grep = {
  name: 'Grep',
  label: 'Recherche',
  kind: 'read',
  readOnly: true,
  description: GREP_DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      pattern: { type: 'string', description: 'The regular expression pattern to search for in file contents.' },
      path: { type: 'string', description: 'File or directory to search in (rg PATH). Defaults to the current working directory.' },
      glob: { type: 'string', description: 'Glob pattern to filter files (e.g. "*.js", "*.{ts,tsx}", "src/**/*.py", "!*.min.js") - maps to rg --glob. Several patterns can be separated by spaces.' },
      type: { type: 'string', description: 'File type to search (rg --type). Common types: js, ts, py, rust, go, java, c, cpp, cs, css, html, json, md, yaml, sh, ps. More efficient than glob for standard file types.' },
      output_mode: { type: 'string', enum: MODES, description: 'Output mode: "content" shows matching lines (supports -A/-B/-C context, -n line numbers, head_limit), "files_with_matches" shows file paths (supports head_limit), "count" shows match counts (supports head_limit). Defaults to "files_with_matches".' },
      '-B': { type: 'number', description: 'Number of lines to show before each match (rg -B). Requires output_mode: "content", ignored otherwise.' },
      '-A': { type: 'number', description: 'Number of lines to show after each match (rg -A). Requires output_mode: "content", ignored otherwise.' },
      '-C': { type: 'number', description: 'Number of lines to show before and after each match (rg -C). Requires output_mode: "content", ignored otherwise.' },
      '-n': { type: 'boolean', description: 'Show line numbers in output (rg -n). Requires output_mode: "content", ignored otherwise. Defaults to true.' },
      '-i': { type: 'boolean', description: 'Case insensitive search (rg -i).' },
      multiline: { type: 'boolean', description: 'Enable multiline mode where . matches newlines and patterns can span lines (rg -U --multiline-dotall). Default: false.' },
      head_limit: { type: 'number', description: `Limit output to the first N lines/entries, like "| head -N". Works across all output modes. Defaults to ${GREP_HEAD_LIMIT}; pass 0 for no limit (use sparingly: large results waste context).` },
      offset: { type: 'number', description: 'Skip the first N lines/entries before applying head_limit, like "| tail -n +N | head -N". Works across all output modes. Defaults to 0.' },
    },
    required: ['pattern'],
    additionalProperties: false,
  },
  aliases: {
    query: 'pattern', regex: 'pattern', search: 'pattern', pattern_regex: 'pattern', text: 'pattern',
    include: 'glob', glob_pattern: 'glob', file_pattern: 'glob', files: 'glob', includes: 'glob',
    file_type: 'type', filetype: 'type', lang: 'type', language: 'type',
    case_insensitive: '-i', ignore_case: '-i', ignoreCase: '-i', caseInsensitive: '-i', i: '-i',
    context: '-C', C: '-C', A: '-A', B: '-B', after: '-A', before: '-B', after_context: '-A', before_context: '-B',
    n: '-n', line_numbers: '-n', line_number: '-n', lineNumbers: '-n',
    mode: 'output_mode', outputMode: 'output_mode', output: 'output_mode',
    limit: 'head_limit', max_results: 'head_limit', maxResults: 'head_limit', headLimit: 'head_limit', skip: 'offset',
    dir: 'path', directory: 'path', file: 'path', file_path: 'path', filePath: 'path', folder: 'path', cwd: 'path',
    multi_line: 'multiline', multiLine: 'multiline', U: 'multiline',
  },
  normalize: normalizeGrepArgs,
  target: pathTarget((input, ctx) => planGrep(input, ctx).base),
  async prepare(input, ctx) {
    const q = planGrep(input, ctx)
    if (!statOrNull(q.base)) throw missingPathError(q.base, 'Path', ctx)
    return { state: q }
  },
  async execute(input, ctx, prepared) {
    const q = prepared?.state?.pattern !== undefined && prepared?.state?.mode ? { ...prepared.state } : planGrep(input, ctx)
    if (!statOrNull(q.base)) throw missingPathError(q.base, 'Path', ctx)
    const { collector, engine } = await runGrep(q, ctx?.signal)
    const result = await formatGrep(q, collector)
    return {
      output: result.output + subdirNote(input, q, ctx),
      display: {
        pattern: q.pattern, path: q.base, mode: q.mode, engine,
        numFiles: result.numFiles, count: result.count,
        files: result.files ? result.files.slice(0, 100) : undefined,
        truncated: !!collector.incomplete || /\n\n\((Results truncated|Output limited)/.test(result.output),
      },
    }
  },
}

// Version « gros modèle » (utils/modelSize) : le texte de la description de Claude Code, tel
// qu'Anthropic l'écrit (décision de l'utilisateur du 18 déc. 2026), avec ce qui est propre à Hector.
Grep.descriptionLarge = `Content search built on ripgrep. Prefer this over \`grep\`/\`rg\`/\`Select-String\` through the shell — results come with absolute paths, and files ignored by .gitignore, .git and node_modules are skipped unless the path points inside them.

- Rust regex syntax (e.g. "log.*Error", "function\\s+\\w+"). Ripgrep, not grep — escape literal braces (\`interface\\{\\}\`).
- Filter with \`glob\` (e.g. "**/*.tsx") or \`type\` (e.g. "js", "py", "rust").
- \`output_mode\`: "content" (matching lines), "files_with_matches" (paths only, default), or "count".
- \`multiline: true\` for patterns that span lines.
- Results are paginated with \`head_limit\` (default ${GREP_HEAD_LIMIT}, 0 = no limit) and \`offset\`.
- Use the Agent tool (Explore) for open-ended searches requiring multiple rounds.`

const tools = [Grep]

module.exports = {
  tools, Grep, getRgPath,
  // Exposés pour les tests.
  compileGlob, compileJsRegex, resolveType, planGrep, walkFiles, makeBudget,
}
