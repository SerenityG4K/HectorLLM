'use strict'

// Catalogue des serveurs de langage de Hector Code et détection de leurs exécutables.
// - Serveurs intégrés (TypeScript, Python, Rust, Go, C/C++, shell, Lua…) et serveurs de
//   l'utilisateur (réglage code.lspServers), prioritaires pour leurs extensions.
// - Détection : <racine>/node_modules/.bin (et ceux des dossiers parents jusqu'à la racine
//   de travail), environnements Python du projet (.venv, venv), dossiers d'installation
//   habituels hors PATH (~/.cargo/bin, ~/go/bin, LLVM…), puis le PATH. Les contenus de
//   dossiers sont mis en cache (30 s) : la détection sert à chaque construction des outils.
// - Lancement sous Windows : un .exe directement ; un .cmd de npm/pnpm est lu pour lancer
//   node sur le script visé (pas de cmd.exe : arguments intacts, arbre de processus simple) ;
//   tout autre .cmd/.bat passe par cmd.exe avec la citation de cross-spawn (MIT).

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const isWin = process.platform === 'win32'
const CACHE_TTL_MS = 30000

const TS_EXT = ['.ts', '.tsx', '.js', '.jsx', '.mjs', '.cjs', '.mts', '.cts']
const PY_EXT = ['.py', '.pyi', '.pyw']
const C_EXT = ['.c', '.h', '.cc', '.cpp', '.cxx', '.c++', '.hh', '.hpp', '.hxx', '.h++', '.ipp', '.inl', '.m', '.mm']

const home = () => os.homedir()

/** Dossiers Scripts/bin des environnements Python du projet. */
function venvDirs(root) {
  if (!root) return []
  const sub = isWin ? 'Scripts' : 'bin'
  return ['.venv', 'venv', 'env'].map((d) => path.join(root, d, sub))
}

/** Dossiers Scripts de Python installés pour l'utilisateur (pip install --user), hors PATH. */
function pythonUserDirs() {
  const out = []
  if (isWin) {
    const appData = process.env.APPDATA
    if (appData) {
      const base = path.join(appData, 'Python')
      try {
        for (const d of fs.readdirSync(base)) out.push(path.join(base, d, 'Scripts'))
      } catch { /* aucun */ }
    }
    const local = process.env.LOCALAPPDATA
    if (local) {
      const base = path.join(local, 'Programs', 'Python')
      try {
        for (const d of fs.readdirSync(base)) out.push(path.join(base, d, 'Scripts'))
      } catch { /* aucun */ }
    }
  } else out.push(path.join(home(), '.local', 'bin'))
  return out
}

/**
 * Serveurs intégrés. `install` : commande à proposer (dans le projet de préférence) ;
 * `rootMarkers`/`rootMode` : racine du serveur (marqueur le plus proche du fichier ou le
 * plus haut sous la racine de travail : un espace de travail Cargo, un go.work).
 */
const BUILTIN = [
  {
    name: 'typescript-language-server', command: 'typescript-language-server', args: ['--stdio'], extensions: TS_EXT,
    install: 'npm i -D typescript-language-server typescript', installNote: 'in the project (or globally: npm i -g typescript-language-server typescript)',
    rootMarkers: ['tsconfig.json', 'jsconfig.json', 'package.json'], rootMode: 'nearest',
  },
  {
    name: 'vtsls', command: 'vtsls', args: ['--stdio'], extensions: TS_EXT,
    install: 'npm i -D @vtsls/language-server', installNote: 'in the project (TypeScript is bundled)',
    rootMarkers: ['tsconfig.json', 'jsconfig.json', 'package.json'], rootMode: 'nearest',
  },
  {
    name: 'pyright', command: 'pyright-langserver', args: ['--stdio'], extensions: PY_EXT,
    install: 'npm i -D pyright', installNote: 'in the project, or with Python: pip install pyright',
    rootMarkers: ['pyrightconfig.json', 'pyproject.toml', 'setup.py', 'setup.cfg', 'requirements.txt'], rootMode: 'nearest',
    extraDirs: (root) => [...venvDirs(root), ...pythonUserDirs()],
  },
  {
    name: 'basedpyright', command: 'basedpyright-langserver', args: ['--stdio'], extensions: PY_EXT,
    install: 'pip install basedpyright', installNote: 'in the project virtual environment',
    rootMarkers: ['pyrightconfig.json', 'pyproject.toml', 'setup.py', 'setup.cfg', 'requirements.txt'], rootMode: 'nearest',
    extraDirs: (root) => [...venvDirs(root), ...pythonUserDirs()],
  },
  {
    name: 'pylsp', command: 'pylsp', args: [], extensions: PY_EXT,
    install: 'pip install python-lsp-server', installNote: 'in the project virtual environment',
    rootMarkers: ['pyproject.toml', 'setup.py', 'setup.cfg', 'requirements.txt'], rootMode: 'nearest',
    extraDirs: (root) => [...venvDirs(root), ...pythonUserDirs()],
  },
  {
    name: 'rust-analyzer', command: 'rust-analyzer', args: [], extensions: ['.rs'],
    install: 'rustup component add rust-analyzer', installNote: '',
    rootMarkers: ['Cargo.toml'], rootMode: 'outermost',
    extraDirs: () => [path.join(process.env.CARGO_HOME || path.join(home(), '.cargo'), 'bin')],
  },
  {
    name: 'gopls', command: 'gopls', args: [], extensions: ['.go'],
    install: 'go install golang.org/x/tools/gopls@latest', installNote: '',
    rootMarkers: ['go.work', 'go.mod'], rootMode: 'outermost',
    extraDirs: () => [process.env.GOBIN, process.env.GOPATH && path.join(process.env.GOPATH, 'bin'), path.join(home(), 'go', 'bin')].filter(Boolean),
  },
  {
    name: 'clangd', command: 'clangd', args: [], extensions: C_EXT,
    install: isWin ? 'winget install LLVM.LLVM' : process.platform === 'darwin' ? 'brew install llvm' : 'apt install clangd', installNote: 'clangd works best with a compile_commands.json at the project root',
    rootMarkers: ['compile_commands.json', 'compile_flags.txt', '.clangd'], rootMode: 'nearest',
    extraDirs: () => (isWin
      ? [process.env.ProgramFiles && path.join(process.env.ProgramFiles, 'LLVM', 'bin'), process.env['ProgramFiles(x86)'] && path.join(process.env['ProgramFiles(x86)'], 'LLVM', 'bin')].filter(Boolean)
      : ['/opt/homebrew/opt/llvm/bin', '/usr/local/opt/llvm/bin']),
  },
  {
    name: 'bash-language-server', command: 'bash-language-server', args: ['start'], extensions: ['.sh', '.bash'],
    install: 'npm i -D bash-language-server', installNote: 'in the project (or globally with npm i -g)',
  },
  {
    name: 'lua-language-server', command: 'lua-language-server', args: [], extensions: ['.lua'],
    install: isWin ? 'winget install LuaLS.lua-language-server' : 'brew install lua-language-server', installNote: '',
    rootMarkers: ['.luarc.json', '.luarc.jsonc'], rootMode: 'nearest',
  },
  {
    name: 'csharp-ls', command: 'csharp-ls', args: [], extensions: ['.cs'],
    install: 'dotnet tool install --global csharp-ls', installNote: '',
    rootMarkers: ['*.sln'], rootMode: 'outermost',
    extraDirs: () => [path.join(home(), '.dotnet', 'tools')],
  },
  {
    name: 'yaml-language-server', command: 'yaml-language-server', args: ['--stdio'], extensions: ['.yaml', '.yml'],
    install: 'npm i -D yaml-language-server', installNote: 'in the project',
  },
  {
    name: 'vscode-json-language-server', command: 'vscode-json-language-server', args: ['--stdio'], extensions: ['.json', '.jsonc'],
    install: 'npm i -D vscode-langservers-extracted', installNote: 'in the project',
  },
  {
    name: 'vscode-css-language-server', command: 'vscode-css-language-server', args: ['--stdio'], extensions: ['.css', '.scss', '.less'],
    install: 'npm i -D vscode-langservers-extracted', installNote: 'in the project',
  },
  {
    name: 'vscode-html-language-server', command: 'vscode-html-language-server', args: ['--stdio'], extensions: ['.html', '.htm'],
    install: 'npm i -D vscode-langservers-extracted', installNote: 'in the project',
  },
  {
    name: 'svelte-language-server', command: 'svelteserver', args: ['--stdio'], extensions: ['.svelte'],
    install: 'npm i -D svelte-language-server', installNote: 'in the project',
  },
  {
    name: 'intelephense', command: 'intelephense', args: ['--stdio'], extensions: ['.php'],
    install: 'npm i -D intelephense', installNote: 'in the project',
    rootMarkers: ['composer.json'], rootMode: 'nearest',
  },
  {
    name: 'ruby-lsp', command: 'ruby-lsp', args: [], extensions: ['.rb'],
    install: 'gem install ruby-lsp', installNote: '', rootMarkers: ['Gemfile'], rootMode: 'nearest',
  },
  {
    name: 'solargraph', command: 'solargraph', args: ['stdio'], extensions: ['.rb'],
    install: 'gem install solargraph', installNote: '', rootMarkers: ['Gemfile'], rootMode: 'nearest',
  },
  {
    name: 'zls', command: 'zls', args: [], extensions: ['.zig'],
    install: isWin ? 'winget install zigtools.zls' : 'brew install zls', installNote: '', rootMarkers: ['build.zig'], rootMode: 'nearest',
  },
  {
    name: 'sourcekit-lsp', command: 'sourcekit-lsp', args: [], extensions: ['.swift'],
    install: 'install the Swift toolchain (sourcekit-lsp is included)', installNote: '', rootMarkers: ['Package.swift'], rootMode: 'nearest',
  },
  {
    name: 'kotlin-language-server', command: 'kotlin-language-server', args: [], extensions: ['.kt', '.kts'],
    install: isWin ? 'download it from https://github.com/fwcd/kotlin-language-server/releases' : 'brew install kotlin-language-server', installNote: '',
    rootMarkers: ['settings.gradle', 'settings.gradle.kts', 'build.gradle', 'build.gradle.kts', 'pom.xml'], rootMode: 'outermost',
  },
  {
    name: 'dart', command: 'dart', args: ['language-server', '--protocol=lsp'], extensions: ['.dart'],
    install: 'install the Dart or Flutter SDK (the dart command includes the language server)', installNote: '', rootMarkers: ['pubspec.yaml'], rootMode: 'nearest',
  },
  {
    name: 'haskell-language-server', command: 'haskell-language-server-wrapper', args: ['--lsp'], extensions: ['.hs', '.lhs'],
    install: 'ghcup install hls', installNote: '', rootMarkers: ['stack.yaml', 'cabal.project', '*.cabal'], rootMode: 'nearest',
  },
  {
    name: 'ocamllsp', command: 'ocamllsp', args: [], extensions: ['.ml', '.mli'],
    install: 'opam install ocaml-lsp-server', installNote: '', rootMarkers: ['dune-project'], rootMode: 'outermost',
  },
  {
    name: 'terraform-ls', command: 'terraform-ls', args: ['serve'], extensions: ['.tf', '.tfvars'],
    install: isWin ? 'winget install Hashicorp.TerraformLanguageServer' : 'brew install hashicorp/tap/terraform-ls', installNote: '',
  },
]

// Serveurs ajoutés par les tests (registerServer), avant tous les autres.
const registered = []

function normalizeExtensions(list) {
  return [...new Set((Array.isArray(list) ? list : []).map((e) => String(e).trim().toLowerCase()).filter(Boolean).map((e) => (e.startsWith('.') ? e : `.${e}`)))]
}

/** Serveur de l'utilisateur (réglages) → définition interne. */
function fromUser(s) {
  if (!s || typeof s !== 'object' || typeof s.name !== 'string' || typeof s.command !== 'string' || !s.command.trim()) return null
  const extensions = normalizeExtensions(s.extensions)
  if (!extensions.length) return null
  return {
    name: s.name.trim(),
    command: s.command.trim(),
    args: Array.isArray(s.args) ? s.args.map(String) : [],
    extensions,
    languageId: typeof s.languageId === 'string' && s.languageId.trim() ? s.languageId.trim() : undefined,
    source: 'user',
    install: '',
    installNote: '',
    rootMarkers: [],
  }
}

/**
 * Tous les serveurs connus, dans l'ordre de préférence : serveurs enregistrés (tests),
 * serveurs de l'utilisateur, serveurs intégrés (un serveur utilisateur du même nom
 * remplace l'intégré).
 */
function catalog(settings) {
  const users = (Array.isArray(settings?.code?.lspServers) ? settings.code.lspServers : []).map(fromUser).filter(Boolean)
  const out = []
  const names = new Set()
  for (const s of [...registered, ...users, ...BUILTIN.map((b) => ({ ...b, source: 'builtin' }))]) {
    const key = s.name.toLowerCase()
    if (names.has(key)) continue
    names.add(key)
    out.push(s)
  }
  return out
}

/** Serveurs qui gèrent l'extension de `file`, par ordre de préférence. */
function serversForFile(file, settings) {
  const ext = path.extname(String(file || '')).toLowerCase()
  if (!ext) return []
  return catalog(settings).filter((s) => s.extensions.includes(ext))
}

/** Pour les tests : serveur supplémentaire, prioritaire (même forme que code.lspServers, plus initializationOptions…). */
function registerServer(def) {
  const s = fromUser(def)
  if (!s) throw new Error('registerServer: name, command and extensions are required')
  Object.assign(s, {
    source: def.source === 'user' ? 'user' : 'builtin',
    install: def.install || '',
    installNote: def.installNote || '',
    rootMarkers: Array.isArray(def.rootMarkers) ? def.rootMarkers : [],
    rootMode: def.rootMode || 'nearest',
    initializationOptions: def.initializationOptions,
    settings: def.settings,
  })
  const i = registered.findIndex((r) => r.name.toLowerCase() === s.name.toLowerCase())
  if (i === -1) registered.unshift(s)
  else registered[i] = s
  return s
}

function unregisterServer(name) {
  const i = registered.findIndex((r) => r.name.toLowerCase() === String(name).toLowerCase())
  if (i !== -1) registered.splice(i, 1)
}

function resetRegisteredServers() {
  registered.length = 0
}

// ---------------------------------------------------------------------------------------
// Détection des exécutables

const dirCache = new Map() // dossier → { at, names: Map<nom minuscule, nom réel> | null }
let searchPathOverride = null // tests : liste de dossiers à la place du PATH

function listDir(dir) {
  const now = Date.now()
  const hit = dirCache.get(dir)
  if (hit && now - hit.at < CACHE_TTL_MS) return hit.names
  let names = null
  try {
    names = new Map()
    for (const n of fs.readdirSync(dir)) names.set(isWin ? n.toLowerCase() : n, n)
  } catch {
    names = null
  }
  dirCache.set(dir, { at: now, names })
  return names
}

function clearCache() {
  dirCache.clear()
}

/** Pour les tests : remplace le PATH (liste de dossiers) ; null rétablit le PATH réel. */
function setSearchPath(dirs) {
  searchPathOverride = Array.isArray(dirs) ? dirs.slice() : null
  clearCache()
}

function pathDirs() {
  if (searchPathOverride) return searchPathOverride
  const raw = process.env.PATH || process.env.Path || ''
  return raw.split(path.delimiter).map((d) => d.trim().replace(/^"(.*)"$/, '$1')).filter(Boolean)
}

const WIN_EXTS = ['.exe', '.cmd', '.bat', '.com']

function isExecutableFile(p) {
  try {
    const st = fs.statSync(p)
    if (!st.isFile()) return false
    if (isWin) return true
    fs.accessSync(p, fs.constants.X_OK)
    return true
  } catch {
    return false
  }
}

/** Noms de fichiers candidats pour une commande (extensions exécutables sous Windows). */
function candidateNames(command) {
  if (!isWin) return [command]
  const ext = path.extname(command).toLowerCase()
  if (WIN_EXTS.includes(ext)) return [command]
  return WIN_EXTS.map((e) => command + e)
}

/** Dossiers `node_modules/.bin` de `from` et de ses parents, jusqu'à `until` (inclus). */
function nodeBinDirs(from, until) {
  const out = []
  if (!from) return out
  let d = path.resolve(from)
  for (let i = 0; i < 40; i++) {
    out.push(path.join(d, 'node_modules', '.bin'))
    if (until && path.relative(until, d) === '') break
    const parent = path.dirname(d)
    if (parent === d) break
    if (until) {
      const rel = path.relative(until, parent)
      if (rel.startsWith('..') || path.isAbsolute(rel)) break
    }
    d = parent
  }
  return out
}

/**
 * Chemin absolu de l'exécutable d'une commande, ou null.
 * @param {string} command  nom (cherché dans les dossiers) ou chemin (absolu, ou relatif à `root`)
 * @param {{ dirs?: string[], root?: string }} opts  dossiers prioritaires (projet), puis le PATH
 */
function findExecutable(command, { dirs = [], root = null } = {}) {
  if (typeof command !== 'string' || !command.trim()) return null
  const cmd = command.trim()
  if (/[\\/]/.test(cmd) || path.isAbsolute(cmd)) {
    const abs = path.isAbsolute(cmd) ? cmd : path.resolve(root || process.cwd(), cmd)
    for (const c of candidateNames(abs)) if (isExecutableFile(c)) return c
    return null
  }
  const names = candidateNames(cmd)
  const seen = new Set()
  for (const dir of [...dirs, ...pathDirs()]) {
    if (!dir) continue
    const key = isWin ? dir.toLowerCase() : dir
    if (seen.has(key)) continue
    seen.add(key)
    const listing = listDir(dir)
    if (!listing) continue
    for (const n of names) {
      const real = listing.get(isWin ? n.toLowerCase() : n)
      if (real === undefined) continue
      const full = path.join(dir, real)
      // Sous Windows, le script sh sans extension de node_modules/.bin n'est pas lançable : seuls .exe/.cmd/.bat/.com.
      if (isExecutableFile(full)) return full
    }
  }
  return null
}

/** Dossiers où chercher un serveur pour une racine (projet d'abord, puis dossiers habituels). */
function searchDirs(server, { root = null, sessionRoot = null } = {}) {
  const dirs = [...nodeBinDirs(root, sessionRoot || root)]
  if (sessionRoot && root && path.relative(sessionRoot, root) !== '') dirs.push(...nodeBinDirs(sessionRoot, sessionRoot))
  // PATH imposé (tests) : ni dossiers d'installation habituels ni environnements Python.
  if (searchPathOverride) return dirs
  if (typeof server.extraDirs === 'function') {
    try {
      for (const d of [...server.extraDirs(root), ...(sessionRoot && sessionRoot !== root ? server.extraDirs(sessionRoot) : [])]) if (d) dirs.push(d)
    } catch { /* dossiers facultatifs */ }
  }
  if (isWin && process.env.APPDATA) dirs.push(path.join(process.env.APPDATA, 'npm'))
  return dirs
}

/** { path } de l'exécutable d'un serveur pour une racine, ou null s'il est introuvable. */
function resolveServer(server, opts = {}) {
  const found = findExecutable(server.command, { dirs: searchDirs(server, opts), root: opts.root || opts.sessionRoot })
  return found ? { path: found } : null
}

// ---------------------------------------------------------------------------------------
// Lancement sous Windows (.cmd / .bat)

const META_CHARS = /([()\][%!^"`<>&|;, *?])/g

/** Argument cité pour cmd.exe (algorithme de cross-spawn, MIT, d'après qntm.org/cmd). */
function escapeCmdArgument(arg, doubleEscape) {
  let a = `${arg}`
  a = a.replace(/(?=(\\+?)?)\1"/g, '$1$1\\"')
  a = a.replace(/(?=(\\+?)?)\1$/, '$1$1')
  a = `"${a}"`
  a = a.replace(META_CHARS, '^$1')
  if (doubleEscape) a = a.replace(META_CHARS, '^$1')
  return a
}

function escapeCmdCommand(cmd) {
  return cmd.replace(META_CHARS, '^$1')
}

/**
 * Script node visé par un .cmd de npm ou pnpm (`"%dp0%\..\pkg\bin\cli.js" %*`), ou null.
 * @returns {{ script: string, node: string|null }|null}  node = node.exe voisin du .cmd s'il existe
 */
function parseNodeShim(file) {
  let text
  try {
    const fd = fs.openSync(file, 'r')
    try {
      const buf = Buffer.alloc(16 * 1024)
      const n = fs.readSync(fd, buf, 0, buf.length, 0)
      text = buf.toString('utf8', 0, n)
    } finally {
      fs.closeSync(fd)
    }
  } catch {
    return null
  }
  if (!/\bnode(?:\.exe)?\b/i.test(text)) return null
  const m = /"%(?:~dp0|dp0%)\\?([^"\r\n%]+)"\s+%\*/i.exec(text)
  if (!m) return null
  const script = path.resolve(path.dirname(file), m[1])
  if (!fs.existsSync(script)) return null
  const ext = path.extname(script).toLowerCase()
  if (ext && !['.js', '.mjs', '.cjs'].includes(ext)) return null
  const local = path.join(path.dirname(file), 'node.exe')
  return { script, node: isExecutableFile(local) ? local : null }
}

/**
 * Commande réellement lancée pour un exécutable et ses arguments.
 * @returns {{ command: string, args: string[], options: object, via: 'direct'|'node-shim'|'cmd' }}
 */
function spawnPlan(exe, args = [], { win = isWin } = {}) {
  const list = args.map(String)
  if (!win) return { command: exe, args: list, options: {}, via: 'direct' }
  const ext = path.extname(exe).toLowerCase()
  if (ext !== '.cmd' && ext !== '.bat') return { command: exe, args: list, options: {}, via: 'direct' }
  const shim = parseNodeShim(exe)
  if (shim) {
    const node = shim.node || findExecutable('node') || process.execPath
    return { command: node, args: [shim.script, ...list], options: {}, via: 'node-shim' }
  }
  // Un .cmd transmet ses arguments (%*) à une autre commande, qui les relit : double échappement.
  const line = [escapeCmdCommand(path.normalize(exe)), ...list.map((a) => escapeCmdArgument(a, true))].join(' ')
  return {
    command: process.env.comspec || process.env.ComSpec || 'cmd.exe',
    args: ['/d', '/s', '/c', `"${line}"`],
    options: { windowsVerbatimArguments: true },
    via: 'cmd',
  }
}

/** Instruction d'installation (anglais, pour le modèle) d'un serveur. */
function installHint(server) {
  if (!server.install) return `${server.name}: install it and make sure \`${server.command}\` is on the PATH`
  return `${server.name}: \`${server.install}\`${server.installNote ? ` (${server.installNote})` : ''}`
}

module.exports = {
  BUILTIN,
  catalog,
  serversForFile,
  registerServer,
  unregisterServer,
  resetRegisteredServers,
  findExecutable,
  resolveServer,
  searchDirs,
  nodeBinDirs,
  clearCache,
  setSearchPath,
  spawnPlan,
  parseNodeShim,
  escapeCmdArgument,
  installHint,
  normalizeExtensions,
}
