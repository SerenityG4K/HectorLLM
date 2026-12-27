'use strict'

// Permissions de Hector Code (§6 de la spécification) :
//   - syntaxe des règles façon Claude Code : « Bash(npm test:*) », « Edit(src/**) »,
//     « WebFetch(domain:example.com) », nom d'outil seul = tout usage ;
//   - classification des commandes shell (lecture seule ? dangereuse ?) par une
//     vraie analyse lexicale (guillemets, substitutions, redirections, heredocs) ;
//   - décision allow / ask / deny pour chaque appel d'outil.
//
// « Le modèle propose, le code garantit » : l'analyse est volontairement prudente.
// Dans le doute, une commande n'est PAS en lecture seule et l'utilisateur est
// sollicité. Les raisons (`reason`) sont en français (affichées dans l'UI) ; un
// refus porte aussi `message`, en anglais, destiné au modèle.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const picomatch = require('picomatch')
const { MODES } = require('./settings')
const { isWin, toPosix, normalizeInputPath, isInside, isInsideAny, samePath } = require('./paths')

// ─── Outils connus ───────────────────────────────────────────────────────────
// kind/readOnly de repli quand decide() reçoit un simple nom ; `spec` = forme du
// spécificateur accepté dans une règle (absent = règle sur le nom seul).
const TOOL_INFO = {
  Bash: { kind: 'exec', readOnly: false, spec: 'command', shell: 'bash' },
  PowerShell: { kind: 'exec', readOnly: false, spec: 'command', shell: 'powershell' },
  // Monitor : mêmes règles que la commande qu'il lance (Bash ou PowerShell, cf. ruleAppliesTo).
  Monitor: { kind: 'exec', readOnly: false, spec: 'command', shell: 'bash' },
  TaskOutput: { kind: 'meta', readOnly: true },
  TaskStop: { kind: 'meta', readOnly: true },
  Read: { kind: 'read', readOnly: true, spec: 'path' },
  LSP: { kind: 'read', readOnly: true, spec: 'path' },
  LS: { kind: 'read', readOnly: true, spec: 'path' },
  Glob: { kind: 'read', readOnly: true, spec: 'path' },
  Grep: { kind: 'read', readOnly: true, spec: 'path' },
  Write: { kind: 'edit', readOnly: false, spec: 'path' },
  Edit: { kind: 'edit', readOnly: false, spec: 'path' },
  MultiEdit: { kind: 'edit', readOnly: false, spec: 'path' },
  NotebookEdit: { kind: 'edit', readOnly: false, spec: 'path' },
  WebSearch: { kind: 'web', readOnly: true },
  WebFetch: { kind: 'web', readOnly: true, spec: 'domain' },
  TodoWrite: { kind: 'meta', readOnly: false },
  TaskCreate: { kind: 'meta', readOnly: true },
  TaskGet: { kind: 'meta', readOnly: true },
  TaskList: { kind: 'meta', readOnly: true },
  TaskUpdate: { kind: 'meta', readOnly: true },
  Agent: { kind: 'meta', readOnly: false, spec: 'agent' },
  SendMessage: { kind: 'meta', readOnly: true },
  ListAgents: { kind: 'meta', readOnly: true },
  AskUserQuestion: { kind: 'meta', readOnly: true },
  EnterPlanMode: { kind: 'meta', readOnly: true },
  ExitPlanMode: { kind: 'meta', readOnly: true },
  Skill: { kind: 'meta', readOnly: true },
  ToolSearch: { kind: 'meta', readOnly: true },
  CronCreate: { kind: 'meta', readOnly: true },
  CronDelete: { kind: 'meta', readOnly: true },
  CronList: { kind: 'meta', readOnly: true },
  ScheduleWakeup: { kind: 'meta', readOnly: true },
  PushNotification: { kind: 'meta', readOnly: true },
  SendUserFile: { kind: 'meta', readOnly: true },
  ReportFindings: { kind: 'meta', readOnly: true },
  ListMcpResourcesTool: { kind: 'meta', readOnly: true },
  ReadMcpResourceTool: { kind: 'meta', readOnly: true },
  // Création / sortie d'un worktree git : décision propre à l'outil (tool.permission).
  EnterWorktree: { kind: 'worktree', readOnly: false },
  ExitWorktree: { kind: 'worktree', readOnly: false },
  // Orchestration de sous-agents : confirmation par défaut, comme dans Claude Code.
  Workflow: { kind: 'workflow', readOnly: false },
  // Code Mode : chaque appel d'outil fait par le code passe par sa propre décision.
  REPL: { kind: 'meta', readOnly: true },
  // Navigateur intégré : décision propre à chaque outil (tool.permission : lecture, navigation,
  // action) ; « Browser » est la famille de règles qui les couvre tous (comme Edit / Read).
  Browser: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserNavigate: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserReadPage: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserFind: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserAction: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserFormInput: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserPageText: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserListen: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserJavascript: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserConsole: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserNetwork: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserResize: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserTabs: { kind: 'browser', readOnly: true, spec: 'domain' },
  BrowserBatch: { kind: 'browser', readOnly: true, spec: 'domain' },
  // Serveurs de dev : PreviewStart lance une commande (règles Bash / PowerShell, comme Monitor).
  PreviewStart: { kind: 'exec', readOnly: false, spec: 'command' },
  PreviewStop: { kind: 'meta', readOnly: true },
  PreviewList: { kind: 'meta', readOnly: true },
  PreviewLogs: { kind: 'meta', readOnly: true },
  // Terminal intégré (docs/contrat-terminal.md §4) : décision propre à chaque outil
  // (tool.permission) ; TerminalRun et l'envoi de texte de TerminalTabs suivent les règles
  // Bash / PowerShell selon le shell de l'onglet (cf. ruleAppliesToSubject).
  TerminalRead: { kind: 'read', readOnly: true },
  TerminalRun: { kind: 'exec', readOnly: false, spec: 'command' },
  TerminalTabs: { kind: 'terminal', readOnly: true, spec: 'command' },
  // Contrôle de l'ordinateur (docs/contrat-ordinateur.md §2) : accès par appli, accordé par
  // l'utilisateur (ComputerAccess) et vérifié par l'outil à chaque action ; « Computer » couvre la famille.
  Computer: { kind: 'computer', readOnly: true },
  ComputerAccess: { kind: 'computer', readOnly: true },
  ComputerApps: { kind: 'computer', readOnly: true },
  ComputerReadScreen: { kind: 'computer', readOnly: true },
  ComputerAction: { kind: 'computer', readOnly: true },
}
const TOOL_BY_LOWER = new Map(Object.keys(TOOL_INFO).map((n) => [n.toLowerCase(), n]))
// Anciens noms (Claude Code et Hector Code d'avant) : les règles enregistrées restent valides.
TOOL_BY_LOWER.set('task', 'Agent')
TOOL_BY_LOWER.set('bashoutput', 'TaskOutput')
TOOL_BY_LOWER.set('killshell', 'TaskStop')
TOOL_BY_LOWER.set('killbash', 'TaskStop')
// « Edit » couvre tous les outils d'édition ; « Read » tous les outils de lecture de fichiers.
const EDIT_FAMILY = new Set(['Edit', 'MultiEdit', 'Write', 'NotebookEdit'])
const READ_FAMILY = new Set(['Read', 'LS', 'Glob', 'Grep', 'LSP'])
// Règles de commande (Bash, PowerShell) appliquées aussi à Monitor, qui lance une commande.
const SHELL_RULE_TOOLS = new Set(['Bash', 'PowerShell'])
// Outils qui tapent une commande dans un onglet du terminal intégré : règles Bash ou
// PowerShell selon le shell de l'onglet (aucune pour cmd et les autres shells).
const TERMINAL_COMMAND_TOOLS = new Set(['TerminalRun', 'TerminalTabs'])

const MAX_COMMAND_LENGTH = 100000
const MAX_DEPTH = 3 // scripts imbriqués (bash -c, eval, backquotes)
const MAX_NESTING = 64 // substitutions $( ) imbriquées

// ─── Listes de commandes ─────────────────────────────────────────────────────

// Commandes sans effet de bord, quels que soient leurs arguments.
const SAFE_SIMPLE = new Set([
  'ls', 'dir', 'vdir', 'pwd', 'cat', 'head', 'tail', 'wc', 'which', 'where', 'type', 'stat', 'du', 'df',
  'echo', 'printf', 'grep', 'egrep', 'fgrep', 'basename', 'dirname', 'realpath', 'readlink', 'whoami',
  'uname', 'printenv', 'true', 'false', 'test', '[', '[[', 'cut', 'diff', 'cmp', 'cd', 'pushd', 'popd',
  'dirs', 'read', 'sleep', 'exit', 'return', 'nl', 'tac', 'rev', 'tr', 'column', 'paste', 'comm', 'join',
  'fold', 'expand', 'unexpand', 'seq', 'sha1sum', 'sha224sum', 'sha256sum', 'sha384sum', 'sha512sum',
  'md5sum', 'cksum', 'b2sum', 'strings', 'od', 'hexdump', 'ps', 'uptime', 'id', 'groups', 'nproc', 'arch',
  'jq', 'findstr', 'help', 'locale', 'tty', ':',
])
// Outils dont seule la version est une lecture (« node --version »).
const VERSION_TOOLS = new Set([
  'node', 'npx', 'python', 'python3', 'py', 'pip', 'pip3', 'yarn', 'pnpm', 'bun', 'deno', 'tsc', 'cargo',
  'rustc', 'dotnet', 'gcc', 'g++', 'clang', 'make', 'cmake', 'java', 'javac', 'go', 'ruby', 'perl', 'php',
  'bash', 'sh', 'zsh', 'pwsh',
])
const VERSION_ARGS = new Set(['--version', '-v', '-V', '-version'])
const FIND_UNSAFE = /^-(exec|execdir|ok|okdir|delete|fprint|fprint0|fprintf|fls)$/
const XARGS_SAFE = new Set([
  'grep', 'egrep', 'fgrep', 'cat', 'head', 'tail', 'wc', 'ls', 'stat', 'file', 'du', 'basename', 'dirname',
  'realpath', 'readlink', 'sha1sum', 'sha256sum', 'sha512sum', 'md5sum', 'echo',
])
const GIT_SAFE_GLOBAL = new Set([
  '--no-pager', '-P', '--paginate', '-p', '--no-replace-objects', '--literal-pathspecs', '--glob-pathspecs',
  '--noglob-pathspecs', '--icase-pathspecs', '--no-optional-locks', '--bare',
])
const GIT_READ_SUBCOMMANDS = new Set([
  'status', 'rev-parse', 'ls-files', 'blame', 'annotate', 'describe', 'ls-tree', 'cat-file', 'rev-list',
  'merge-base', 'show-ref', 'check-ignore', 'name-rev', 'count-objects', 'version', 'cherry',
])
const NPM_SAFE = new Set(['ls', 'list', 'll', 'la', 'view', 'info', 'show', 'v', 'outdated', 'explain', 'why', 'root', 'prefix'])

// Mots-clés bash à ignorer en tête d'instruction (« if cmd », « then cmd »…).
const BASH_LEAD_KEYWORDS = new Set(['if', 'then', 'else', 'elif', 'do', 'while', 'until', '!', 'time'])
const BASH_END_KEYWORDS = new Set(['fi', 'done', 'esac', '}'])
const BASH_UNSAFE_KEYWORDS = new Set(['case', 'function', 'coproc', 'eval', 'source', '.', 'alias', 'trap', 'exec'])
// Variables dont l'affectation change ce qu'exécute une commande (PATH, LD_PRELOAD…).
// Variables qui détournent une commande « sûre » vers l'exécution de code :
//   PATH/LD_* (bibliothèque ou binaire substitué), NODE_OPTIONS (require injecté),
//   RIPGREP_CONFIG_PATH (rg lit --pre depuis un fichier → exécute un programme),
//   GCONV_PATH / HOSTALIASES / TERMINFO* (glibc/ncurses chargent des modules),
//   FPATH / ZDOTDIR (autoload zsh), etc.
const DANGEROUS_ENV = /^(PATH|PATHEXT|LD_\w+|DYLD_\w+|NODE_OPTIONS|NODE_PATH|BASH_ENV|ENV|BASH_FUNC_\S+|SHELLOPTS|BASHOPTS|PS4|PROMPT_COMMAND|IFS|CDPATH|GLOBIGNORE|HOME|XDG_CONFIG_HOME|PYTHON\w*|PERL\w*|RUBY\w*|GEM_\w+|JAVA_TOOL_OPTIONS|_JAVA_OPTIONS|GIT_\w+|PAGER|MANPAGER|EDITOR|VISUAL|LESS|LESSOPEN|LESSCLOSE|NPM_CONFIG_\w+|COMSPEC|PSMODULEPATH|RIPGREP_CONFIG_PATH|GCONV_PATH|HOSTALIASES|TERMINFO|TERMINFO_DIRS|FPATH|ZDOTDIR)$/i
const ASSIGN_RE = /^[A-Za-z_][A-Za-z0-9_]*(\[[^\]]*\])?\+?=/

// PowerShell : alias usuels (insensibles à la casse) → cmdlet canonique.
const PS_ALIASES = {
  gci: 'get-childitem', ls: 'get-childitem', dir: 'get-childitem',
  gc: 'get-content', cat: 'get-content', type: 'get-content',
  gl: 'get-location', pwd: 'get-location', gi: 'get-item', gp: 'get-itemproperty', gpv: 'get-itempropertyvalue',
  sls: 'select-string', gcm: 'get-command', measure: 'measure-object',
  ft: 'format-table', fl: 'format-list', fw: 'format-wide', fc: 'format-custom', fhx: 'format-hex',
  select: 'select-object', where: 'where-object', '?': 'where-object', sort: 'sort-object', group: 'group-object',
  '%': 'foreach-object', foreach: 'foreach-object', echo: 'write-output', write: 'write-output', oh: 'out-host',
  gps: 'get-process', ps: 'get-process', gsv: 'get-service', gm: 'get-member', gal: 'get-alias',
  gv: 'get-variable', gdr: 'get-psdrive', gu: 'get-unique', compare: 'compare-object', diff: 'compare-object',
  sl: 'set-location', cd: 'set-location', chdir: 'set-location', pushd: 'push-location', popd: 'pop-location',
  sleep: 'start-sleep', rvpa: 'resolve-path', cvpa: 'convert-path', h: 'get-history', history: 'get-history',
  ghy: 'get-history', gcim: 'get-ciminstance', gwmi: 'get-wmiobject', date: 'get-date', help: 'get-help', man: 'get-help',
  // alias à effets de bord (reconnus pour les règles et les dangers)
  rm: 'remove-item', del: 'remove-item', erase: 'remove-item', rd: 'remove-item', rmdir: 'remove-item', ri: 'remove-item',
  iex: 'invoke-expression', iwr: 'invoke-webrequest', curl: 'invoke-webrequest', wget: 'invoke-webrequest',
  irm: 'invoke-restmethod', saps: 'start-process', start: 'start-process', kill: 'stop-process', spps: 'stop-process',
  cp: 'copy-item', copy: 'copy-item', cpi: 'copy-item', mv: 'move-item', move: 'move-item', mi: 'move-item',
  ni: 'new-item', sc: 'set-content', ac: 'add-content', tee: 'tee-object', sal: 'set-alias', r: 'invoke-history',
  icm: 'invoke-command', ii: 'invoke-item',
}
const PS_SAFE_CMDLETS = new Set([
  'get-childitem', 'get-content', 'get-location', 'get-item', 'get-itemproperty', 'get-itempropertyvalue',
  'select-string', 'test-path', 'resolve-path', 'convert-path', 'get-command', 'measure-object', 'select-object',
  'where-object', 'sort-object', 'group-object', 'out-null', 'out-string', 'out-host', 'write-output',
  'write-host', 'get-date', 'get-process', 'get-service', 'get-member', 'get-alias', 'get-variable',
  'get-psdrive', 'get-psprovider', 'get-filehash', 'get-acl', 'get-uptime', 'get-culture', 'get-host',
  'get-computerinfo', 'get-executionpolicy', 'get-timezone', 'split-path', 'join-path', 'convertto-json',
  'convertfrom-json', 'convertto-csv', 'convertfrom-csv', 'convertto-xml', 'convertto-html', 'compare-object',
  'get-unique', 'select-xml', 'set-location', 'push-location', 'pop-location', 'start-sleep', 'get-history',
  'get-ciminstance', 'get-wmiobject', 'get-random', 'get-module',
])
const PS_NOOP_KEYWORDS = new Set([
  'if', 'elseif', 'else', 'foreach', 'for', 'while', 'do', 'until', 'try', 'catch', 'finally', 'switch',
  'return', 'break', 'continue', 'exit', 'throw', 'param', 'begin', 'process', 'end', 'default',
])
const PS_UNSAFE_KEYWORDS = new Set(['function', 'filter', 'class', 'enum', 'trap', 'using', 'configuration', 'workflow', 'data'])
// Méthodes .NET sans effet de bord ; toute autre méthode appelée (Delete, WriteAllText,
// Kill, Invoke, Replace — FileInfo.Replace remplace un fichier !) rend la commande non sûre.
const PS_SAFE_METHODS = new Set([
  'tostring', 'tolower', 'toupper', 'tolowerinvariant', 'toupperinvariant', 'trim', 'trimstart', 'trimend',
  'substring', 'split', 'contains', 'startswith', 'endswith', 'indexof', 'lastindexof', 'indexofany', 'padleft',
  'padright', 'equals', 'compareto', 'gettype', 'gethashcode', 'normalize', 'tochararray', 'toarray', 'where',
  'getfilename', 'getextension', 'getdirectoryname', 'getfilenamewithoutextension', 'getfullpath',
  'getrelativepath', 'getpathroot', 'combine', 'join', 'format', 'exists', 'readalltext', 'readalllines',
  'readallbytes', 'getfiles', 'getdirectories', 'getfilesystementries', 'enumeratefiles', 'enumeratedirectories',
  'round', 'floor', 'ceiling', 'max', 'min', 'abs', 'pow', 'sqrt', 'isnullorempty', 'isnullorwhitespace',
  'getenvironmentvariable', 'getenvironmentvariables', 'parse', 'tryparse', 'matches', 'match', 'ismatch',
  'escape', 'unescape', 'getbytes', 'getstring', 'frombase64string', 'tobase64string', 'containskey',
  'containsvalue', 'adddays', 'addhours', 'addminutes', 'addseconds', 'addmonths', 'addyears',
  'touniversaltime', 'tolocaltime', 'getcurrentdirectory', 'gettemppath',
])
const SHELL_NAMES = new Set(['sh', 'bash', 'zsh', 'dash', 'ksh'])
const INTERPRETERS = new Set([
  'sh', 'bash', 'zsh', 'dash', 'ksh', 'fish', 'python', 'python3', 'py', 'node', 'perl', 'ruby', 'php',
  'pwsh', 'powershell', 'invoke-expression', 'iex', 'cmd', 'source', '.', 'eval',
])
const DOWNLOADERS = new Set(['curl', 'wget', 'invoke-webrequest', 'invoke-restmethod', 'iwr', 'irm', 'aria2c'])
// Premiers mots trop larges pour une règle « préfixe » proposée à l'utilisateur.
const TOO_BROAD = new Set([
  'sh', 'bash', 'zsh', 'dash', 'ksh', 'fish', 'env', 'xargs', 'command', 'builtin', 'time', 'nice', 'timeout',
  'nohup', 'cmd', 'powershell', 'pwsh', 'node', 'python', 'python3', 'py', 'perl', 'ruby', 'php', 'deno', 'bun',
  'rm', 'del', 'erase', 'rd', 'rmdir', 'remove-item', 'start-process', 'git', 'npm', 'npx', 'yarn', 'pnpm',
  'cargo', 'go', 'dotnet', 'docker', 'kubectl',
  // « sed:* » ou « awk:* » couvriraient « sed -i », « sed 'e cmd' », « awk 'BEGIN{system(…)}' »
  'sed', 'awk', 'gawk', 'mawk', 'nawk',
])
const NEVER_SUGGEST = new Set(['sudo', 'doas', 'su', 'eval', 'exec', 'source', '.', '&', 'invoke-expression', 'invoke-command'])
// Suppression, déplacement, copie : une règle « rm a.py:* » couvrirait « rm a.py -rf … » ou tout
// fichier ajouté derrière ; une règle exacte ne resservirait presque jamais. Aucune règle proposée.
// Téléchargeurs (essais Qwen4, n° 27) : « curl:* » couvrirait -o (écriture de fichiers),
// -d/-T/-F (envoi de données), -K (fichier de configuration) et file:// ; de même pour wget
// (-O, --post-data), Invoke-WebRequest (-OutFile, -Method Post, -InFile) et aria2c. Chaque
// appel est donc demandé, sans règle « toujours » proposée.
const NO_PREFIX_RULE = new Set([
  'rm', 'del', 'erase', 'rd', 'rmdir', 'remove-item', 'ri', 'unlink', 'shred', 'mv', 'move', 'move-item', 'mi',
  'cp', 'copy', 'copy-item', 'cpi', 'xcopy', 'robocopy', 'rsync', 'dd', 'truncate', 'ren', 'rename', 'rename-item', 'rni',
  ...DOWNLOADERS,
])
const SYSTEM_BIN_DIRS = new Set([
  '/bin', '/usr/bin', '/usr/local/bin', '/sbin', '/usr/sbin', '/usr/local/sbin', '/mingw64/bin', '/opt/homebrew/bin',
  'c:/windows/system32', 'c:/windows', 'c:/program files/git/usr/bin', 'c:/program files/git/bin',
  'c:/program files/git/cmd', 'c:/program files/git/mingw64/bin', '/c/windows/system32',
])
const PS_SQ = new Set(["'", '\u2018', '\u2019', '\u201A', '\u201B'])
const PS_DQ = new Set(['"', '\u201C', '\u201D', '\u201E'])
const FORK_BOMB = /(^|[^\w])([\w:.]{1,64})\s*\(\s*\)\s*\{[^}]{0,200}?\2\s*\|\s*\2\s*&/
const DOWNLOAD_EXEC = 'Exécution d’un script téléchargé (curl/wget … | sh)'

// ─── Utilitaires ─────────────────────────────────────────────────────────────

function normalizeCommandText(s) {
  return String(s ?? '').trim().replace(/\s+/g, ' ')
}

function escapeRegExp(s) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

function truncate(s, max) {
  const t = String(s)
  return t.length > max ? `${t.slice(0, max - 1)}…` : t
}

function defaultDataDir() {
  try {
    return require('../database').dataDir()
  } catch {
    return process.env.HECTOR_DATA_DIR || path.join(os.homedir(), '.hectorllm')
  }
}

/** realpath du plus long ancêtre existant (suit liens symboliques et jonctions). */
function realpathBest(p) {
  let cur = p
  const tail = []
  for (let i = 0; i < 64; i++) {
    try {
      const real = fs.realpathSync(cur)
      return tail.length ? path.join(real, ...tail.reverse()) : real
    } catch { /* ancêtre suivant */ }
    const parent = path.dirname(cur)
    if (parent === cur) return p
    tail.push(path.basename(cur))
    cur = parent
  }
  return p
}

// ─── Règles ──────────────────────────────────────────────────────────────────

function ruleError(raw, detail) {
  return new Error(`Règle de permission invalide : « ${raw} » — ${detail}.`)
}

/** Nom actuel d'un outil donné sous un ancien nom (Task, BashOutput, KillShell…) ; inchangé sinon. */
function currentToolName(given) {
  if (TOOL_INFO[given] || /^mcp__/i.test(String(given || ''))) return given
  return TOOL_BY_LOWER.get(String(given || '').toLowerCase()) || given
}

function canonicalTool(name) {
  if (/^mcp__/i.test(name)) return name
  return TOOL_BY_LOWER.get(name.toLowerCase()) || null
}

/**
 * « Outil » ou « Outil(spécificateur) » → { tool, specifier|null }.
 * Lève une Error en français si la règle est invalide (validée par settings.js).
 */
function parseRule(str) {
  if (typeof str !== 'string') throw new Error('Règle de permission invalide : une chaîne est attendue.')
  const raw = str.trim()
  if (!raw) throw new Error('Règle de permission invalide : règle vide.')
  const m = /^([A-Za-z_][\w-]*)\s*(?:\(([\s\S]*)\))?$/.exec(raw)
  if (!m) throw ruleError(raw, 'forme attendue : Outil ou Outil(spécificateur), par exemple Bash(npm test:*)')
  const tool = canonicalTool(m[1])
  if (!tool) throw ruleError(raw, `outil inconnu « ${m[1]} » (outils : ${Object.keys(TOOL_INFO).join(', ')})`)
  if (m[2] === undefined) return { tool, specifier: null }
  const specifier = m[2].trim()
  if (!specifier) throw ruleError(raw, 'spécificateur vide')
  if (specifier === '*') return { tool, specifier: null }
  compileSpecifier(tool, specifier, raw)
  return { tool, specifier }
}

function formatRule({ tool, specifier } = {}) {
  return specifier === null || specifier === undefined || specifier === '' ? String(tool) : `${tool}(${specifier})`
}

function compileSpecifier(tool, spec, raw) {
  const kind = TOOL_INFO[tool]?.spec
  if (!kind) throw ruleError(raw, `l’outil ${tool} n’accepte pas de spécificateur`)
  if (kind === 'command') return compileCommandSpec(spec, raw)
  if (kind === 'path') return compilePathSpec(spec, raw)
  if (kind === 'domain') {
    const m = /^domain:\s*(\S+)$/i.exec(spec)
    if (!m) throw ruleError(raw, `${tool} attend domain:<domaine>, par exemple ${tool}(domain:example.com)`)
    const d = m[1].toLowerCase().replace(/\.$/, '')
    if (!/^(\*\.)?[a-z0-9_-]+(\.[a-z0-9_-]+)*$/.test(d)) throw ruleError(raw, `domaine invalide « ${m[1]} »`)
    return { type: 'domain', domain: d.replace(/^\*\./, ''), subOnly: d.startsWith('*.') }
  }
  return { type: 'agent', agent: spec }
}

function compileCommandSpec(spec, raw) {
  const norm = normalizeCommandText(spec)
  if (norm.endsWith(':*')) {
    const prefix = norm.slice(0, -2).trim()
    if (!prefix) throw ruleError(raw, 'préfixe vide avant « :* »')
    return { type: 'prefix', prefix, lower: prefix.toLowerCase() }
  }
  if (norm.includes('*')) {
    // « ls * » couvre aussi « ls » seul, pas « lsof ».
    let body = norm
    let tail = ''
    if (body.endsWith(' *')) {
      body = body.slice(0, -2)
      tail = '(?: .*)?'
    }
    const src = `^${body.split('*').map(escapeRegExp).join('.*')}${tail}$`
    return { type: 'wildcard', re: new RegExp(src), reI: new RegExp(src, 'i') }
  }
  return { type: 'exact', text: norm, lower: norm.toLowerCase() }
}

// Parenthèses littérales (« Program Files (x86) ») échappées, sauf extglob explicite.
function escapeLiteralParens(p) {
  if (/(^|[^\\])[!@*+?]\(/.test(p)) return p
  let out = ''
  for (let i = 0; i < p.length; i++) {
    const c = p[i]
    if (c === '\\' && i + 1 < p.length) {
      out += c + p[++i]
      continue
    }
    out += c === '(' || c === ')' ? `\\${c}` : c
  }
  return out
}

function compilePathSpec(spec, raw) {
  let p = spec.trim()
  // Style Windows (« C:\x\** », « src\** ») : les antislashs sont des séparateurs.
  if (/^[A-Za-z]:\\/.test(p) || (isWin && !p.includes('/') && p.includes('\\'))) p = p.replace(/\\/g, '/')
  let absolute = false
  if (p.startsWith('//')) {
    // « //abs/** » : absolu depuis la racine du système (convention Claude Code).
    p = p.slice(2)
    if (/^[A-Za-z]:(\/|$)/.test(p)) { /* C:/… */ }
    else if (isWin && /^[A-Za-z](\/|$)/.test(p)) p = `${p[0].toUpperCase()}:${p.slice(1) || '/'}`
    else if (!p.startsWith('/')) p = `/${p}`
    absolute = true
  } else if (/^[A-Za-z]:(\/|$)/.test(p)) {
    absolute = true
  } else if (p === '~' || p.startsWith('~/')) {
    p = toPosix(os.homedir()) + p.slice(1)
    absolute = true
  } else if (p.startsWith('/')) {
    p = p.slice(1) // « /src/** » : relatif à la racine du projet
  } else if (p.startsWith('./')) {
    p = p.slice(2)
  }
  if (/^[A-Za-z]:$/.test(p)) p += '/'
  if (!p) throw ruleError(raw, 'motif de chemin vide')
  if (p.endsWith('/')) p += '**'
  p = escapeLiteralParens(p)
  let match
  try {
    match = picomatch(p, { dot: true, nocase: isWin, basename: !absolute && !p.includes('/') })
  } catch {
    throw ruleError(raw, 'motif de chemin invalide')
  }
  return { type: 'path', pattern: p, absolute, match }
}

const ruleCache = new Map()

/** Règle compilée (mise en cache) ; null si invalide. */
function compiledRule(input) {
  let raw = input
  if (input && typeof input === 'object') raw = formatRule(input)
  if (typeof raw !== 'string') return null
  const key = raw.trim()
  if (ruleCache.has(key)) return ruleCache.get(key)
  let rule = null
  try {
    const p = parseRule(key)
    rule = { raw: key, tool: p.tool, specifier: p.specifier, c: p.specifier === null ? { type: 'all' } : compileSpecifier(p.tool, p.specifier, key) }
  } catch {
    rule = null
  }
  if (ruleCache.size > 2000) ruleCache.clear()
  ruleCache.set(key, rule)
  return rule
}

function ruleAppliesTo(ruleTool, toolName) {
  if (/^mcp__/i.test(ruleTool)) {
    // « mcp__serveur » couvre tous les outils du serveur ; « mcp__serveur__outil » un seul.
    const r = ruleTool.toLowerCase()
    const t = String(toolName || '').toLowerCase()
    return t === r || t.startsWith(`${r}__`)
  }
  return ruleTool === toolName
    || (ruleTool === 'Edit' && EDIT_FAMILY.has(toolName))
    || (ruleTool === 'Read' && READ_FAMILY.has(toolName))
    || (ruleTool === 'Browser' && /^Browser[A-Z]/.test(String(toolName || '')))
    || (SHELL_RULE_TOOLS.has(ruleTool) && (toolName === 'Monitor' || toolName === 'PreviewStart' || TERMINAL_COMMAND_TOOLS.has(toolName)))
}

// La famille « Browser » couvre aussi PreviewStart quand il ouvre seulement une adresse
// (jamais quand il lance une commande : ce sont alors les règles Bash / PowerShell).
// Terminal intégré : règles Bash pour un onglet bash (ou zsh, sh), PowerShell pour un onglet
// PowerShell, aucune des deux pour cmd et les autres shells (syntaxe non analysée).
function ruleAppliesToSubject(ruleTool, sub) {
  if (ruleTool === 'Browser' && sub.name === 'PreviewStart') return !!sub.target.url && !sub.target.command
  if (SHELL_RULE_TOOLS.has(ruleTool) && TERMINAL_COMMAND_TOOLS.has(sub.name)) {
    return sub.targetShell === (ruleTool === 'Bash' ? 'bash' : 'powershell')
  }
  return ruleAppliesTo(ruleTool, sub.name)
}

function compileRules(rules) {
  const out = { allow: [], deny: [] }
  for (const k of ['allow', 'deny']) {
    for (const raw of Array.isArray(rules?.[k]) ? rules[k] : []) {
      const r = compiledRule(raw)
      if (r) out[k].push(r)
    }
  }
  return out
}

function pathRuleMatches(c, absPath, root, withAncestors) {
  if (!absPath) return false
  let subject
  if (c.absolute) {
    subject = toPosix(absPath)
  } else {
    if (!root || !isInside(absPath, root)) return false
    subject = toPosix(path.relative(root, absPath))
    if (!subject) return /^\*\*(\/\*)?$/.test(c.pattern)
  }
  if (c.match(subject)) return true
  if (withAncestors) {
    // Sémantique gitignore pour les refus : « secrets » refuse aussi secrets/x.
    let s = subject
    for (;;) {
      const i = s.lastIndexOf('/')
      if (i <= 0) break
      s = s.slice(0, i)
      if (c.match(s)) return true
    }
  }
  return false
}

function domainMatches(c, domain) {
  if (!domain) return false
  const d = String(domain).toLowerCase().replace(/\.$/, '')
  return c.subOnly ? d.endsWith(`.${c.domain}`) : d === c.domain || d.endsWith(`.${c.domain}`)
}

function agentMatches(c, input) {
  const t = String(input?.subagent_type ?? input?.agent ?? input?.agent_type ?? input?.type ?? 'general-purpose')
  return t.toLowerCase() === c.agent.toLowerCase()
}

// ─── Analyse lexicale des commandes ──────────────────────────────────────────
// Découpe une commande en instructions (sous-commandes) séparées par && || ; |
// & et retours ligne hors guillemets ; les groupes ( ) { } sont aplatis. Chaque
// instruction garde ses mots (valeurs sans guillemets), ses redirections et ses
// textes source. Les substitutions $( ) ` ` <( ) sont signalées et leur contenu
// analysé à part (res.nested) pour les refus et la détection de danger.

/**
 * Texte produit par « cat <<'DELIM' … DELIM » (délimiteur entre guillemets, rien d'autre dans la
 * substitution), sans les retours à la ligne finaux comme le fait $( ) ; null sinon.
 */
function literalHeredoc(inner) {
  const m = /^[ \t]*cat[ \t]+<<(-?)[ \t]*(['"])([A-Za-z_][\w.-]*)\2[ \t]*\r?\n/.exec(inner)
  if (!m) return null
  const strip = m[1] === '-'
  const delim = m[3]
  const lines = inner.slice(m[0].length).split('\n').map((l) => l.replace(/\r$/, ''))
  const at = lines.findIndex((l) => (strip ? l.replace(/^\t+/, '') : l) === delim)
  if (at < 0) return null
  // après le délimiteur : seulement des blancs jusqu'à la parenthèse fermante
  if (lines.slice(at + 1).some((l) => l.trim() !== '')) return null
  const body = lines.slice(0, at).map((l) => (strip ? l.replace(/^\t+/, '') : l))
  return body.join('\n').replace(/\n+$/, '')
}

class Scanner {
  constructor(src, shell, res, out) {
    this.src = src
    this.shell = shell
    this.ps = shell === 'powershell'
    this.res = res
    this.out = out
    this.stmt = null
    this.word = null
    this.redirect = null
    this.heredocs = []
    this.inCond = false // dans « [[ … ]] » : && || < > ( ) sont des opérateurs de condition
  }

  startStmt(pos) {
    if (!this.stmt) this.stmt = { start: pos, last: pos, info: [], redirects: [] }
    return this.stmt
  }

  startWord(pos) {
    this.startStmt(pos)
    if (!this.word) this.word = { value: '', quoted: false, dynamic: false, qpos: -1, start: pos, end: pos }
    return this.word
  }

  push(text, pos, quoted = false) {
    const w = this.startWord(pos)
    if (quoted) {
      w.quoted = true
      if (w.qpos < 0) w.qpos = w.value.length
    }
    w.value += text
  }

  endWord(pos) {
    const w = this.word
    if (!w) return
    this.word = null
    w.end = pos
    this.stmt.last = pos
    const r = this.redirect
    if (r) {
      this.redirect = null
      r.target = w.value
      r.dynamic = w.dynamic
      r.end = pos
      this.stmt.redirects.push(r)
    } else {
      if (!this.ps && !w.quoted) {
        if (this.inCond && w.value === ']]') this.inCond = false
        else if (w.value === '[[' && this.stmt.info.every((x) => !x.quoted && BASH_LEAD_KEYWORDS.has(x.value))) this.inCond = true
      }
      this.stmt.info.push(w)
    }
  }

  endStmt(pos, sep) {
    this.endWord(pos)
    if (this.redirect) {
      this.res.parseError = true
      this.redirect = null
    }
    if (this.inCond) {
      this.res.parseError = true // « [[ » jamais fermé
      this.inCond = false
    }
    if (sep && sep !== '\n') this.res.opCount++
    const st = this.stmt
    this.stmt = null
    if (!st || (!st.info.length && !st.redirects.length)) return
    this.out.push(finishStatement(st, this.src, this.shell, sep))
  }

  run(i, stop) {
    return this.ps ? this.runPs(i, stop) : this.runBash(i, stop)
  }

  readSubshell(i) {
    // Imbrication bornée : « $($($(… » pathologique → commande jugée illisible.
    if (this.res.nesting >= MAX_NESTING) {
      this.res.parseError = true
      return this.src.length
    }
    this.res.nesting++
    try {
      return new Scanner(this.src, this.shell, this.res, this.res.nested).run(i, true)
    } finally {
      this.res.nesting--
    }
  }

  // ── bash ──

  runBash(i, stop) {
    const s = this.src
    const n = s.length
    let depth = 0
    while (i < n) {
      const c = s[i]
      const d = s[i + 1]
      if (c === '\n') {
        this.endStmt(i, '\n')
        i = this.heredocs.length ? this.readHeredocs(i + 1) : i + 1
        continue
      }
      if (c === ' ' || c === '\t' || c === '\r') { this.endWord(i); i++; continue }
      if (c === '\\') {
        if (d === '\n') { i += 2; continue } // continuation de ligne
        if (d === '\r' && s[i + 2] === '\n') { i += 3; continue }
        if (d === undefined) { i++; continue }
        this.push(d, i, true)
        i += 2
        continue
      }
      if (c === "'") {
        const j = s.indexOf("'", i + 1)
        if (j < 0) {
          this.res.parseError = true
          this.push(s.slice(i + 1), i, true)
          i = n
          continue
        }
        this.push(s.slice(i + 1, j), i, true)
        i = j + 1
        continue
      }
      if (c === '"') { this.push('', i, true); i = this.readDouble(i + 1); continue }
      if (c === '`') { i = this.readBacktick(i); continue }
      if (c === '$') { i = this.readDollar(i); continue }
      if (c === '#' && !this.word) { while (i < n && s[i] !== '\n') i++; continue }
      if (this.inCond && '&|<>()'.includes(c)) { this.push(c, i); i++; continue }
      if (c === ';') { this.endStmt(i, ';'); i += d === ';' || d === '&' ? 2 : 1; continue }
      if (c === '&') {
        if (d === '&') { this.endStmt(i, '&&'); i += 2; continue }
        if (d === '>') { i = this.readRedirect(i); continue }
        this.endStmt(i, '&')
        i++
        continue
      }
      if (c === '|') {
        if (d === '|') { this.endStmt(i, '||'); i += 2; continue }
        this.endStmt(i, '|')
        i += d === '&' ? 2 : 1
        continue
      }
      if ((c === '<' || c === '>') && d === '(') {
        // substitution de processus <( ) >( )
        this.res.processSubstitution = true
        const w = this.startWord(i)
        w.dynamic = true
        const end = this.readSubshell(i + 2)
        w.value += s.slice(i, end)
        i = end
        continue
      }
      if (c === '<' || c === '>') { i = this.readRedirect(i); continue }
      if (c === '(') {
        let k = i + 1
        while (s[k] === ' ' || s[k] === '\t') k++
        if (s[k] === ')' && (this.word || this.stmt?.info.length)) this.res.functionDef = true // « f() { … } »
        this.endStmt(i, '(')
        depth++
        i++
        continue
      }
      if (c === ')') {
        this.endStmt(i, ')')
        if (stop && depth === 0) return i + 1
        if (depth > 0) depth--
        i++
        continue
      }
      if ((c === '{' || c === '}') && !this.word) {
        const reserved = c === '{' ? d === undefined || /\s/.test(d) : d === undefined || /[\s;&|)]/.test(d)
        if (reserved) { this.endStmt(i, c); i++; continue }
      }
      this.push(c, i)
      i++
    }
    this.endStmt(n, null)
    if (stop) this.res.parseError = true
    return n
  }

  readDouble(i) {
    const s = this.src
    const n = s.length
    while (i < n) {
      const c = s[i]
      if (c === '"') return i + 1
      if (c === '\\') {
        const d = s[i + 1]
        if (d === '\n') { i += 2; continue }
        if (d !== undefined && '$`"\\'.includes(d)) { this.push(d, i, true); i += 2; continue }
        this.push(c, i, true)
        i++
        continue
      }
      if (c === '`') { i = this.readBacktick(i); continue }
      if (c === '$') { i = this.readDollar(i, true); continue }
      this.push(c, i, true)
      i++
    }
    this.res.parseError = true
    return n
  }

  readDollar(i, inDouble = false) {
    const s = this.src
    const d = s[i + 1]
    const w = this.startWord(i)
    if (d === '(') {
      const arith = s[i + 2] === '('
      const end = arith ? this.skipBalanced(i + 1) : this.readSubshell(i + 2)
      // « $(cat <<'EOF' … EOF) » (délimiteur entre guillemets : aucune expansion) ne fait que
      // produire le texte du heredoc : c'est une chaîne, pas une commande à juger.
      const literal = !arith && !this.ps && s[end - 1] === ')' ? literalHeredoc(s.slice(i + 2, end - 1)) : null
      if (literal !== null) {
        if (w.qpos < 0) w.qpos = w.value.length
        w.quoted = true
        w.value += literal
        return end
      }
      this.res.substitution = true
      w.dynamic = true
      w.value += s.slice(i, end)
      return end
    }
    if (d === '{') {
      w.dynamic = true
      const end = this.readParam(i + 2)
      w.value += s.slice(i, end)
      return end
    }
    if (!inDouble && d === "'") {
      // $'…' (chaîne ANSI-C) : décodée pour que « $'\x72m' » soit bien reconnu comme rm
      w.quoted = true
      if (w.qpos < 0) w.qpos = w.value.length
      let j = i + 2
      while (j < s.length && s[j] !== "'") j += s[j] === '\\' ? 2 : 1
      if (j >= s.length) {
        this.res.parseError = true
        w.value += decodeAnsiC(s.slice(i + 2))
        return s.length
      }
      w.value += decodeAnsiC(s.slice(i + 2, j))
      return j + 1
    }
    if (!inDouble && d === '"') {
      w.quoted = true
      if (w.qpos < 0) w.qpos = w.value.length
      return this.readDouble(i + 2)
    }
    if (d !== undefined && /[A-Za-z0-9_@*#?$!-]/.test(d)) w.dynamic = true
    w.value += '$'
    return i + 1
  }

  readParam(i) {
    const s = this.src
    const n = s.length
    const from = i
    let depth = 1
    while (i < n) {
      const c = s[i]
      if (c === '\\') { i += 2; continue }
      if (c === "'") { const j = s.indexOf("'", i + 1); i = j < 0 ? n : j + 1; continue }
      if (c === '`') { i = this.readBacktick(i, true); continue }
      if (c === '$' && s[i + 1] === '(') {
        this.res.substitution = true
        i = s[i + 2] === '(' ? this.skipBalanced(i + 1) : this.readSubshell(i + 2)
        continue
      }
      if (c === '{') depth++
      else if (c === '}' && --depth === 0) {
        // indice de tableau évalué arithmétiquement : « ${a['$(cmd)']} » reste suspect
        if (/\$\(|`/.test(s.slice(from, i))) this.res.substitution = true
        return i + 1
      }
      i++
    }
    this.res.parseError = true
    return n
  }

  readBacktick(i, raw = false) {
    const s = this.src
    const n = s.length
    this.res.substitution = true
    let j = i + 1
    let inner = ''
    while (j < n && s[j] !== '`') {
      if (s[j] === '\\' && j + 1 < n) {
        const d = s[j + 1]
        inner += '`$\\'.includes(d) ? d : `\\${d}`
        j += 2
        continue
      }
      inner += s[j]
      j++
    }
    if (j >= n) this.res.parseError = true
    const end = Math.min(j + 1, n)
    if (inner.trim()) mergeNested(this.res, analyzeCommand(inner, 'bash', this.res.depth + 1))
    if (!raw) {
      const w = this.startWord(i)
      w.dynamic = true
      w.value += s.slice(i, end)
    }
    return end
  }

  skipBalanced(i) {
    const s = this.src
    let depth = 0
    for (; i < s.length; i++) {
      const c = s[i]
      if (c === '\\') { i++; continue }
      if (c === "'") {
        const j = s.indexOf("'", i + 1)
        if (j < 0) break
        i = j
        continue
      }
      if (c === '(') depth++
      else if (c === ')' && --depth === 0) return i + 1
    }
    this.res.parseError = true
    return s.length
  }

  readRedirect(i) {
    const s = this.src
    let fd = null
    let start = i
    const w = this.word
    if (w && !w.quoted && !w.dynamic && /^\d+$/.test(w.value)) {
      // descripteur collé : « 2> », « 10>> »
      fd = w.value
      start = w.start
      this.word = null
    } else {
      this.endWord(i)
    }
    this.startStmt(start)
    let op
    if (s[i] === '&') op = s[i + 2] === '>' ? '&>>' : '&>'
    else if (s[i] === '>') op = s[i + 1] === '>' ? '>>' : s[i + 1] === '|' ? '>|' : s[i + 1] === '&' ? '>&' : '>'
    else if (s.startsWith('<<<', i)) op = '<<<'
    else if (s.startsWith('<<-', i)) op = '<<-'
    else op = s[i + 1] === '<' ? '<<' : s[i + 1] === '>' ? '<>' : s[i + 1] === '&' ? '<&' : '<'
    i += op.length
    const r = { op, fd, start, end: i, target: '', dynamic: false, dup: false, heredoc: false, input: op[0] === '<' && op !== '<>' }
    if (op === '>&' || op === '<&') {
      const m = /^[ \t]*(\d+-?|-)(?=$|[\s;&|()<>])/.exec(s.slice(i, i + 24))
      if (m) {
        r.dup = true
        r.target = m[1]
        r.end = i + m[0].length
        this.stmt.redirects.push(r)
        this.stmt.last = r.end
        return r.end
      }
      r.input = false // « >&fichier » écrit dans un fichier
    }
    if (op === '<<' || op === '<<-') {
      const m = /^[ \t]*((?:'[^']*'|"[^"]*"|\\.|[^\s;&|<>()])+)/.exec(s.slice(i))
      if (!m) {
        this.res.parseError = true
        return i
      }
      r.heredoc = true
      r.target = m[1].replace(/\\(.)/g, '$1').replace(/['"]/g, '')
      r.end = i + m[0].length
      this.heredocs.push({ redirect: r, delim: r.target, strip: op === '<<-', quoted: /['"\\]/.test(m[1]) })
      this.stmt.redirects.push(r)
      this.stmt.last = r.end
      return r.end
    }
    this.redirect = r
    return i
  }

  readHeredocs(i) {
    const s = this.src
    const n = s.length
    for (const h of this.heredocs) {
      let body = ''
      // Place du corps dans la source (début, et début de la ligne du délimiteur) : la vue
      // abrégée d'une commande pour le mode Auto en remplace le contenu (reviewCommand).
      const bodyStart = i
      let bodyEnd = n
      while (i < n) {
        let j = s.indexOf('\n', i)
        if (j < 0) j = n
        let line = s.slice(i, j)
        const lineStart = i
        i = Math.min(j + 1, n)
        if (line.endsWith('\r')) line = line.slice(0, -1)
        if ((h.strip ? line.replace(/^\t+/, '') : line) === h.delim) { bodyEnd = lineStart; break }
        body += `${line}\n`
      }
      h.redirect.body = body
      h.redirect.bodyStart = bodyStart
      h.redirect.bodyEnd = bodyEnd
      h.redirect.quotedDelim = h.quoted
      // Heredoc non protégé : $( ) et ` ` y sont exécutés.
      if (!h.quoted && /\$\(|`/.test(body)) this.res.substitution = true
    }
    this.heredocs = []
    return i
  }

  // ── PowerShell ──

  runPs(i, stop) {
    const s = this.src
    const n = s.length
    let depth = 0
    while (i < n) {
      const c = s[i]
      const d = s[i + 1]
      if (c === '\n') { this.endStmt(i, '\n'); i++; continue }
      if (c === ' ' || c === '\t' || c === '\r') { this.endWord(i); i++; continue }
      if (c === '`') {
        if (d === '\n') { i += 2; continue }
        if (d === '\r' && s[i + 2] === '\n') { i += 3; continue }
        if (d !== undefined) this.push(d, i, true)
        i += 2
        continue
      }
      if (c === '#' && !this.word) { while (i < n && s[i] !== '\n') i++; continue }
      if (c === '<' && d === '#') { const j = s.indexOf('#>', i + 2); i = j < 0 ? n : j + 2; continue }
      if (c === '@' && (PS_DQ.has(d) || PS_SQ.has(d)) && /^[ \t]*\r?\n/.test(s.slice(i + 2, i + 64))) { i = this.readHereString(i); continue }
      if (PS_SQ.has(c)) { i = this.readPsSingle(i); continue }
      if (PS_DQ.has(c)) { this.push('', i, true); i = this.readPsDouble(i + 1); continue }
      if (c === '$' && d === '(') {
        this.res.substitution = true
        const w = this.startWord(i)
        w.dynamic = true
        const end = this.readSubshell(i + 2)
        w.value += s.slice(i, end)
        i = end
        continue
      }
      if (c === '$' && d === '{') {
        // ${env:PATH}, ${nom avec espaces}
        const j = s.indexOf('}', i + 2)
        const end = j < 0 ? n : j + 1
        const w = this.startWord(i)
        w.dynamic = true
        w.value += s.slice(i, end)
        i = end
        continue
      }
      if (c === '$') {
        const w = this.startWord(i)
        if (d !== undefined && /[\w?^$_:]/.test(d)) w.dynamic = true
        w.value += c
        i++
        continue
      }
      if (c === '@' && (d === '(' || d === '{')) { this.endStmt(i, d); depth++; i += 2; continue }
      if (c === '(') {
        // « $x.Delete( » ou « [IO.File]::Delete( » : appel de méthode .NET
        if (this.word) {
          const m = memberName(this.word.value)
          if (m !== null) this.res.methodCalls.push(m)
        }
        this.endStmt(i, '(')
        depth++
        i++
        continue
      }
      if (c === ')') {
        this.endStmt(i, ')')
        if (stop && depth === 0) return i + 1
        if (depth > 0) depth--
        i++
        continue
      }
      if (c === '{') { this.endStmt(i, '{'); depth++; i++; continue }
      if (c === '}') { this.endStmt(i, '}'); if (depth > 0) depth--; i++; continue }
      if (c === ';') { this.endStmt(i, ';'); i++; continue }
      if (c === '|') {
        if (d === '|') { this.endStmt(i, '||'); i += 2 } else { this.endStmt(i, '|'); i++ }
        continue
      }
      if (c === '&') {
        if (d === '&') { this.endStmt(i, '&&'); i += 2; continue }
        if (!this.word && !(this.stmt && (this.stmt.info.length || this.stmt.redirects.length))) {
          // opérateur d'appel « & cmd »
          this.push('&', i)
          this.endWord(i + 1)
          i++
          continue
        }
        this.endStmt(i, '&')
        i++
        continue
      }
      if (c === '>') { i = this.readPsRedirect(i); continue }
      if (c === '<') { this.res.parseError = true; this.endWord(i); i++; continue } // réservé en PowerShell
      if (c === '=' && d !== '=' && this.psAssignment()) { this.endStmt(i, '='); i++; continue }
      this.push(c, i)
      i++
    }
    this.endStmt(n, null)
    if (stop) this.res.parseError = true
    return n
  }

  readPsSingle(i) {
    const s = this.src
    const n = s.length
    this.push('', i, true)
    let j = i + 1
    while (j < n) {
      const c = s[j]
      if (PS_SQ.has(c)) {
        if (PS_SQ.has(s[j + 1])) { this.word.value += "'"; j += 2; continue }
        return j + 1
      }
      this.word.value += c
      j++
    }
    this.res.parseError = true
    return n
  }

  readPsDouble(i) {
    const s = this.src
    const n = s.length
    while (i < n) {
      const c = s[i]
      if (PS_DQ.has(c)) {
        if (PS_DQ.has(s[i + 1])) { this.word.value += '"'; i += 2; continue }
        return i + 1
      }
      if (c === '`') { this.word.value += s[i + 1] ?? ''; i += 2; continue }
      if (c === '$' && s[i + 1] === '(') {
        this.res.substitution = true
        this.word.dynamic = true
        const end = this.readSubshell(i + 2)
        this.word.value += s.slice(i, end)
        i = end
        continue
      }
      if (c === '$' && /[\w{]/.test(s[i + 1] ?? '')) this.word.dynamic = true
      this.word.value += c
      i++
    }
    this.res.parseError = true
    return n
  }

  readHereString(i) {
    const s = this.src
    const dq = PS_DQ.has(s[i + 1])
    const rest = s.slice(i + 2)
    const m = (dq ? /\r?\n[ \t]*["\u201C\u201D\u201E]@/ : /\r?\n[ \t]*['\u2018\u2019\u201A\u201B]@/).exec(rest)
    if (!m) this.res.parseError = true
    const body = m ? rest.slice(0, m.index) : rest
    this.push(body, i, true)
    if (dq && /\$\(/.test(body)) {
      this.res.substitution = true
      this.word.dynamic = true
    }
    return m ? i + 2 + m.index + m[0].length : s.length
  }

  readPsRedirect(i) {
    const s = this.src
    let fd = null
    let start = i
    const w = this.word
    if (w && !w.quoted && /^(\d|\*)$/.test(w.value)) {
      fd = w.value
      start = w.start
      this.word = null
    } else {
      this.endWord(i)
    }
    this.startStmt(start)
    const m = /^>&(\d)/.exec(s.slice(i, i + 3))
    if (m) {
      const r = { op: '>&', fd, start, end: i + 3, target: m[1], dynamic: false, dup: true, heredoc: false, input: false }
      this.stmt.redirects.push(r)
      this.stmt.last = r.end
      return r.end
    }
    const op = s[i + 1] === '>' ? '>>' : '>'
    this.redirect = { op, fd, start, end: i + op.length, target: '', dynamic: false, dup: false, heredoc: false, input: false }
    return i + op.length
  }

  // « $x = … » / « $x += … » / « (…).Prop = … » : la partie droite devient une
  // instruction à part, la partie gauche est vérifiée (sep '=').
  psAssignment() {
    const st = this.stmt
    const w = this.word
    if (!st) return false
    const isVar = (v) => /^(\[[^\]]*\])*\$/.test(v) || /^\.[A-Za-z_]/.test(v)
    if (!st.info.length && w && isVar(w.value)) {
      if (/[+\-*/%]$/.test(w.value)) w.value = w.value.slice(0, -1)
      return true
    }
    if (st.info.length === 1 && isVar(st.info[0].value) && (!w || /^[+\-*/%]$/.test(w.value))) {
      if (w) this.word = null
      return true
    }
    return false
  }
}

function memberName(value) {
  const m = /(?:\.|::)([^.:\s]*)$/.exec(value)
  return m ? m[1] : null
}

const ANSI_C = { n: '\n', t: '\t', r: '\r', a: '\x07', b: '\b', e: '\x1b', E: '\x1b', f: '\f', v: '\v', '\\': '\\', "'": "'", '"': '"', '?': '?' }

function decodeAnsiC(s) {
  return s.replace(/\\(x[0-9A-Fa-f]{1,2}|u[0-9A-Fa-f]{1,4}|U[0-9A-Fa-f]{1,8}|[0-7]{1,3}|c.|.)/g, (m, e) => {
    if (e[0] === 'x') return String.fromCharCode(parseInt(e.slice(1), 16))
    if (e[0] === 'u' || e[0] === 'U') {
      const cp = parseInt(e.slice(1), 16)
      return cp <= 0x10ffff ? String.fromCodePoint(cp) : m
    }
    if (/^[0-7]/.test(e)) return String.fromCharCode(parseInt(e, 8) & 255)
    if (e[0] === 'c' && e.length === 2) return String.fromCharCode(e.charCodeAt(1) & 31)
    return ANSI_C[e] ?? m
  })
}

function isAssignment(info) {
  if (!info || !ASSIGN_RE.test(info.value)) return false
  return info.qpos < 0 || info.qpos > info.value.indexOf('=')
}

function isDangerousAssignment(word) {
  const name = String(word).split('=')[0].replace(/\+$/, '').replace(/\[.*$/, '')
  return DANGEROUS_ENV.test(name)
}

// Index du premier mot « utile » : mots-clés et affectations inoffensives ignorés.
function coreWordIndex(info, shell) {
  let i = 0
  if (shell === 'powershell') return info[0]?.value === '&' ? 1 : 0
  while (i < info.length && !info[i].quoted && BASH_LEAD_KEYWORDS.has(info[i].value)) i++
  while (i < info.length && isAssignment(info[i]) && !isDangerousAssignment(info[i].value)) i++
  return i
}

function classifyRedirect(r, shell) {
  if (r.dup) { r.write = false; r.harmless = true; return }
  if (r.heredoc || r.input) { r.write = false; r.harmless = false; return }
  const t = r.target || ''
  r.harmless = shell === 'powershell'
    ? /^\$null$/i.test(t)
    : !r.dynamic && (['/dev/null', '/dev/stdout', '/dev/stderr', '/dev/tty'].includes(t) || /^nul$/i.test(t))
  r.write = !r.harmless
}

function finishStatement(st, src, shell, sep) {
  for (const r of st.redirects) classifyRedirect(r, shell)
  st.redirects.sort((a, b) => a.start - b.start)
  const text = src.slice(st.start, st.last).trim()
  // Texte affiché dans `subcommands` : sans les mots-clés de tête (« then cat x » → « cat x »).
  let bare = text
  if (shell !== 'powershell') {
    let k = 0
    while (k < st.info.length && !st.info[k].quoted && BASH_LEAD_KEYWORDS.has(st.info[k].value)) k++
    const rest = st.info.slice(k)
    if (rest.length === 1 && BASH_END_KEYWORDS.has(rest[0].value) && !st.redirects.length) bare = ''
    else if (k > 0) bare = rest.length ? src.slice(rest[0].start, st.last).trim() : ''
  }
  const ci = coreWordIndex(st.info, shell)
  let core = ''
  let coreClean = ''
  if (ci < st.info.length) {
    const from = st.info[ci].start
    core = src.slice(from, st.last).trim()
    // mêmes octets sans les redirections inoffensives (« 2>&1 », « >/dev/null »)
    let out = ''
    let at = from
    for (const r of st.redirects) {
      if (!r.harmless || r.start < at) continue
      out += src.slice(at, r.start)
      at = Math.max(at, r.end)
    }
    coreClean = (out + src.slice(at, Math.max(at, st.last))).trim()
  }
  return { shell, text, bare, words: st.info.map((w) => w.value), info: st.info, redirects: st.redirects, sep, core, coreClean }
}

function mergeNested(res, sub) {
  res.nested.push(...sub.statements, ...sub.nested)
  if (sub.functionDef) res.functionDef = true
  if (sub.processSubstitution) res.processSubstitution = true
  if (sub.parseError) res.parseError = true
  res.methodCalls.push(...sub.methodCalls)
}

const analysisCache = new Map()

/** Analyse lexicale complète (mise en cache) ; voir Scanner. */
function analyzeCommand(command, shell = 'bash', depth = 0) {
  const sh = shell === 'powershell' ? 'powershell' : 'bash'
  const src = String(command ?? '')
  const key = depth === 0 && src.length <= 20000 ? `${sh}\0${src}` : null
  if (key && analysisCache.has(key)) return analysisCache.get(key)
  const res = {
    shell: sh, source: src, depth, statements: [], nested: [], opCount: 0, nesting: 0,
    substitution: false, processSubstitution: false, functionDef: false, parseError: false, methodCalls: [],
  }
  if (src.length > MAX_COMMAND_LENGTH) {
    res.parseError = true
  } else if (depth <= MAX_DEPTH) {
    new Scanner(src, sh, res, res.statements).run(0, false)
    expandInline(res)
  } else {
    res.parseError = true
  }
  if (key) {
    if (analysisCache.size > 300) analysisCache.clear()
    analysisCache.set(key, res)
  }
  return res
}

// ─── Nom de commande et enveloppes ───────────────────────────────────────────

/** Nom de commande pour la classification ; null pour un chemin hors dossiers système. */
function commandName(word, shell) {
  if (!word) return null
  let n = String(word)
  if (/[\\/]/.test(n)) {
    const dir = path.posix.dirname(toPosix(n)).toLowerCase()
    const moduleQualified = shell === 'powershell' && /^microsoft\.powershell\.[a-z.]+$/i.test(dir)
    if (!moduleQualified && !SYSTEM_BIN_DIRS.has(dir)) return null // « ./ls » peut être n'importe quoi
    n = n.slice(Math.max(n.lastIndexOf('/'), n.lastIndexOf('\\')) + 1)
  }
  n = n.toLowerCase()
  if (isWin || shell === 'powershell') n = n.replace(/\.(exe|com|cmd|bat)$/, '')
  if (shell === 'powershell') n = PS_ALIASES[n] || n
  return n
}

/** Nom de base (sans chemin, extension ni casse) : pour les refus et les dangers. */
function baseCommand(word, shell) {
  let b = toPosix(String(word ?? ''))
  b = b.slice(b.lastIndexOf('/') + 1).toLowerCase().replace(/\.(exe|com|cmd|bat)$/, '')
  if (shell === 'powershell') return PS_ALIASES[b] || b
  return b
}

// Retire une enveloppe (sudo, env, timeout, xargs…) ; null si `name` n'en est pas une.
function stripWrapper(name, a) {
  let i = 0
  const skipOpts = (withValue) => {
    while (i < a.length && a[i].startsWith('-') && a[i] !== '-') {
      if (withValue.test(a[i])) i++
      i++
    }
  }
  switch (name) {
    case 'sudo': case 'doas': skipOpts(/^-[ugCDhpTrt]$/); return a.slice(i)
    case 'command': case 'builtin': case 'exec': case 'nohup': case 'time': case 'caffeinate':
      if (name === 'command' && a.some((x) => x === '-v' || x === '-V')) return null
      skipOpts(/^$/)
      return a.slice(i)
    case 'nice': skipOpts(/^-n$/); return a.slice(i)
    case 'timeout': skipOpts(/^-[sk]$/); return a.slice(i + 1)
    case 'stdbuf': skipOpts(/^-[ioe]$/); return a.slice(i)
    case 'xargs': skipOpts(/^-[IdEsnLPa]$/); return a.slice(i)
    case 'env':
      while (i < a.length) {
        const x = a[i]
        if (/^(-u|-C|--unset|--chdir)$/.test(x)) { i += 2; continue }
        if (x.startsWith('-') || ASSIGN_RE.test(x)) { i++; continue }
        break
      }
      return a.slice(i)
    default:
      return null
  }
}

function unwrapStatement(st) {
  let w = st.words.slice()
  if (st.shell === 'powershell') {
    if (w[0] === '&') w = w.slice(1)
  } else {
    while (w.length && BASH_LEAD_KEYWORDS.has(w[0])) w.shift()
    while (w.length && ASSIGN_RE.test(w[0])) w.shift()
    for (let guard = 0; guard < 8 && w.length; guard++) {
      const inner = stripWrapper(baseCommand(w[0], 'bash'), w.slice(1))
      if (!inner) break
      w = inner
    }
  }
  if (!w.length) return null
  return { name: baseCommand(w[0], st.shell), args: w.slice(1), words: w }
}

// Scripts passés en argument (bash -c, eval, cmd /c, powershell -Command…).
function inlineScript(st) {
  const u = unwrapStatement(st)
  if (!u) return null
  const { name, args } = u
  if (SHELL_NAMES.has(name)) {
    const k = args.findIndex((a) => /^-[a-zA-Z]*c[a-zA-Z]*$/.test(a))
    if (k >= 0 && args[k + 1] !== undefined) return { script: args[k + 1], shell: 'bash' }
    const h = st.redirects.find((r) => r.heredoc && r.body)
    return h ? { script: h.body, shell: 'bash' } : null
  }
  if (name === 'eval') return args.length ? { script: args.join(' '), shell: 'bash' } : null
  if (name === 'cmd') {
    const k = args.findIndex((a) => /^\/[ck]$/i.test(a))
    return k >= 0 ? { script: args.slice(k + 1).join(' '), shell: 'bash' } : null
  }
  if (name === 'powershell' || name === 'pwsh') {
    for (let k = 0; k < args.length; k++) {
      const o = /^-(\w+)$/.exec(args[k])?.[1]?.toLowerCase()
      if (!o) continue
      if ('command'.startsWith(o)) return { script: args.slice(k + 1).join(' '), shell: 'powershell' }
      if ((o === 'e' || o === 'ec' || (o.length >= 2 && 'encodedcommand'.startsWith(o))) && args[k + 1]) {
        return { script: Buffer.from(args[k + 1], 'base64').toString('utf16le'), shell: 'powershell' }
      }
    }
    return null
  }
  if (name === 'invoke-expression') return args.length ? { script: args.join(' '), shell: 'powershell' } : null
  return null
}

function expandInline(res) {
  if (res.depth >= MAX_DEPTH) return
  for (const st of [...res.statements, ...res.nested]) {
    const inner = inlineScript(st)
    if (!inner || !inner.script.trim()) continue
    const sub = analyzeCommand(inner.script, inner.shell, res.depth + 1)
    res.nested.push(...sub.statements, ...sub.nested)
  }
}

// ─── Classification (lecture seule ?) ────────────────────────────────────────

function isSafeStatement(st) {
  if (st.shell === 'powershell') return isSafePsStatement(st)
  let info = st.info
  if (!info.length) return true // redirections seules : vérifiées à part
  let i = 0
  while (i < info.length && !info[i].quoted && BASH_LEAD_KEYWORDS.has(info[i].value)) i++
  info = info.slice(i)
  if (!info.length) return true
  const first = info[0].value
  if (info.length === 1 && BASH_END_KEYWORDS.has(first)) return true
  if (!info[0].quoted && (first === 'for' || first === 'select')) return true // en-tête « for x in … »
  if (BASH_UNSAFE_KEYWORDS.has(first)) return false
  while (info.length && isAssignment(info[0])) {
    if (isDangerousAssignment(info[0].value)) return false
    info = info.slice(1)
  }
  if (!info.length) return true
  if (info[0].dynamic) return false
  return isSafeCommand(info.map((w) => w.value), 'bash')
}

function isSafePsStatement(st) {
  const w = st.words
  if (st.sep === '=') {
    // partie gauche d'une affectation : variable simple uniquement ($x, $env:X, $a[0]) ;
    // une propriété ($f.IsReadOnly = …) peut modifier un fichier.
    if (w.length !== 1 || !/^(\[[^\]]*\])*(\$[\w:]+(\[[^\]]*\])?|\$\{[^}]*\})$/.test(w[0])) return false
    const env = /^\$(?:\{)?env:([\w]+)/i.exec(w[0])
    return !(env && DANGEROUS_ENV.test(env[1]))
  }
  if (!w.length) return true
  if (w[0] === '&' && !st.info[0].quoted) {
    const rest = st.info.slice(1)
    // « & { … } » : le bloc est classé à part ; « & (expr) » appelle un nom calculé.
    if (!rest.length) return st.sep !== '('
    if (rest[0].dynamic || rest[0].value.startsWith('$')) return false
    return isSafeCommand(rest.map((x) => x.value), 'powershell')
  }
  const first = w[0]
  // Chaîne en tête = expression ; « Remove-Item'' » reste la commande Remove-Item.
  if (st.info[0].qpos === 0 || isPsExpressionStart(first)) return true
  const lower = first.toLowerCase()
  if (PS_NOOP_KEYWORDS.has(lower)) return lower === 'foreach' && w.length > 1 ? isSafeForEachArgs(w.slice(1)) : true
  if (PS_UNSAFE_KEYWORDS.has(lower)) return false
  return isSafeCommand(w, 'powershell')
}

function isPsExpressionStart(first) {
  return /^[$[0-9!,+-]/.test(first) || /^\.[A-Za-z_]/.test(first)
}

function isSafeForEachArgs(args) {
  // « ForEach-Object Delete » appelle la méthode Delete de chaque objet : seuls les blocs sont sûrs.
  return args.every((a) => /^-(process|begin|end|remainingscripts|parallel|throttlelimit)$/i.test(a) || /^\d+$/.test(a))
}

function isSafeCommand(w, shell) {
  const name = commandName(w[0], shell)
  if (!name) return false
  const args = w.slice(1)
  if (shell === 'powershell') {
    if (name === 'foreach-object') return isSafeForEachArgs(args)
    if (name === 'get-help') return !args.some((a) => /^-on/i.test(a))
    if (PS_SAFE_CMDLETS.has(name)) return true
    if (name.startsWith('format-') && name !== 'format-volume') return true
  }
  return isSafeNative(name, args, shell)
}

// ipconfig (Windows) : seules ses options d'affichage sont des lectures ; /release, /renew,
// /flushdns, /registerdns et /setclassid changent la configuration réseau. Une option s'écrit
// /all, -all ou //all (Git Bash, qui convertirait /all en chemin).
const IPCONFIG_READ_OPTIONS = new Set(['all', 'allcompartments', 'displaydns', 'showclassid', 'showclassid6', '?'])

function isSafeIpconfig(args) {
  return args.every((a) => {
    const m = /^(?:\/\/?|-)(.+)$/.exec(a)
    return m ? IPCONFIG_READ_OPTIONS.has(m[1].toLowerCase()) : true // sans préfixe : nom de carte
  })
}

function isSafeNative(name, args, shell) {
  const skip = (list, withValue) => {
    let i = 0
    while (i < list.length && list[i].startsWith('-') && list[i] !== '-') {
      if (withValue.test(list[i])) i++
      i++
    }
    return list.slice(i)
  }
  switch (name) {
    case 'git': return isSafeGit(args)
    case 'npm': return isSafeNpm(args)
    case 'find': return !args.some((a) => FIND_UNSAFE.test(a))
    case 'sort': return !args.some((a) => /^--(output|compress-program)(=|$)/.test(a) || /^-[A-Za-z]*o/.test(a))
    case 'printf': {
      // « printf -v PATH … » affecte une variable du shell
      const k = args.findIndex((a) => /^-v/.test(a))
      return k < 0 || !DANGEROUS_ENV.test(args[k] === '-v' ? args[k + 1] || '' : args[k].slice(2))
    }
    case 'read': {
      const names = []
      for (let i = 0; i < args.length; i++) {
        if (/^-[dinNptu]$/.test(args[i])) { i++; continue }
        if (args[i] === '-a') { names.push(args[++i] || ''); continue }
        if (!args[i].startsWith('-')) names.push(args[i])
      }
      return !names.some((n) => DANGEROUS_ENV.test(n))
    }
    case '[': case '[[': case 'test':
      // arithmétique de [[ … -eq … ]] : « a[$(cmd)] » y serait exécuté (anciens bash)
      return !args.some((a) => /\$\(|`/.test(a))
    case 'uniq': {
      // « uniq entrée sortie » écrit la sortie
      let positional = 0
      for (let i = 0; i < args.length; i++) {
        if (/^-[fsw]$/.test(args[i])) { i++; continue }
        if (args[i] === '-' || !args[i].startsWith('-')) positional++
      }
      return positional <= 1
    }
    case 'sed': return isSafeSed(args)
    case 'tree': return !args.some((a) => /^-o/.test(a) || /^--output/.test(a))
    case 'date': return !args.some((a) => /^--set(=|$)/.test(a) || /^-[A-Za-z]*s/.test(a))
    case 'hostname': return args.every((a) => a.startsWith('-') && !/^(-[bF]|--file|--boot)/.test(a))
    case 'ipconfig': return isSafeIpconfig(args)
    case 'file': return !args.some((a) => a === '--compile' || /^-[A-Za-z]*C/.test(a))
    case 'rg': return !args.some((a) => /^--(pre|pre-glob|hostname-bin)(=|$)/.test(a))
    case 'command':
      if (args[0] === '-v' || args[0] === '-V') return true
      return args.length > 0 && isSafeCommand(args[0] === '-p' ? args.slice(1) : args, shell)
    case 'builtin': return args.length > 0 && isSafeCommand(args, shell)
    case 'nice': { const rest = skip(args, /^-n$/); return rest.length === 0 || isSafeCommand(rest, shell) }
    case 'timeout': { const rest = skip(args, /^-[sk]$/).slice(1); return rest.length > 0 && isSafeCommand(rest, shell) }
    case 'stdbuf': { const rest = skip(args, /^-[ioe]$/); return rest.length > 0 && isSafeCommand(rest, shell) }
    case 'env': {
      let i = 0
      while (i < args.length) {
        const a = args[i]
        if (/^(-S|--split-string)/.test(a) || /^-[A-Za-z]*S/.test(a)) return false
        if (/^(-u|--unset|-C|--chdir)$/.test(a)) { i += 2; continue }
        if (a.startsWith('-')) { i++; continue }
        if (ASSIGN_RE.test(a)) {
          if (isDangerousAssignment(a)) return false
          i++
          continue
        }
        break
      }
      const rest = args.slice(i)
      return rest.length === 0 || isSafeCommand(rest, shell)
    }
    case 'xargs': {
      const rest = skip(args, /^-[IdEsnLPa]$/)
      if (!rest.length) return true // « xargs » seul = echo
      return XARGS_SAFE.has(commandName(rest[0], shell)) && isSafeCommand(rest, shell)
    }
    case 'export': case 'declare': case 'typeset': case 'local':
      return args.every((a) => (a.startsWith('-') ? /^-[pxgrailnt]*$/.test(a) : !isDangerousAssignment(a)))
    default:
      if (VERSION_TOOLS.has(name)) return args.length === 1 && (VERSION_ARGS.has(args[0]) || (name === 'go' && args[0] === 'version'))
      return SAFE_SIMPLE.has(name)
  }
}

// sed en lecture seule : ni -i/--in-place, ni script lu d'un fichier (-f), et un script dont
// chaque commande est connue et sans effet (pas de w/W/e, ni de drapeau w/e sur s///).
const SED_SAFE_LONG = /^--(quiet|silent|regexp-extended|separate|unbuffered|null-data|zero-terminated|posix|debug|sandbox|line-length=\d+)$/

function isSafeSed(args) {
  const scripts = []
  const files = []
  let scriptGiven = false
  for (let i = 0; i < args.length; i++) {
    const a = args[i]
    if (a === '--') { files.push(...args.slice(i + 1)); break }
    if (a.startsWith('--')) {
      if (a === '--expression') { scripts.push(args[++i] ?? ''); scriptGiven = true; continue }
      if (a.startsWith('--expression=')) { scripts.push(a.slice(13)); scriptGiven = true; continue }
      if (SED_SAFE_LONG.test(a)) continue
      return false // --in-place, --file, --follow-symlinks…
    }
    if (a.startsWith('-') && a !== '-') {
      for (let k = 1; k < a.length; k++) {
        const c = a[k]
        if (c === 'e' || c === 'l') {
          const value = a.slice(k + 1) || args[++i]
          if (value === undefined) return false
          if (c === 'e') { scripts.push(value); scriptGiven = true }
          break
        }
        if (!'nErsuz'.includes(c)) return false // i (sur place), f (script dans un fichier)…
      }
      continue
    }
    if (!scriptGiven && !scripts.length) { scripts.push(a); scriptGiven = true; continue }
    files.push(a)
  }
  return scripts.length > 0 && scripts.every(sedScriptSafe)
}

function sedScriptSafe(script) {
  const s = String(script)
  const n = s.length
  let i = 0
  const spaces = () => { while (i < n && (s[i] === ' ' || s[i] === '\t')) i++ }
  const delimited = (d) => {
    while (i < n) {
      const c = s[i]
      if (c === '\\') { i += 2; continue }
      if (c === d) { i++; return true }
      if (c === '\n') return false
      i++
    }
    return false
  }
  const address = () => {
    if (/\d/.test(s[i] || '')) { while (i < n && /[\d~]/.test(s[i])) i++; return true }
    if (s[i] === '$') { i++; return true }
    if (s[i] === '/' || s[i] === '\\') {
      const d = s[i] === '/' ? '/' : s[i + 1]
      i += s[i] === '/' ? 1 : 2
      if (!d || !delimited(d)) return false
      while (i < n && /[IM]/.test(s[i])) i++
    }
    return true
  }
  while (true) {
    while (i < n && /[\s;]/.test(s[i])) i++
    if (i >= n) return true
    if (!address()) return false
    spaces()
    if (s[i] === ',') {
      i++
      spaces()
      if (s[i] === '+' || s[i] === '~') { i++; while (i < n && /\d/.test(s[i])) i++ } else if (!address()) return false
      spaces()
    }
    if (s[i] === '!') { i++; spaces() }
    const c = s[i++]
    if (c === undefined) return false
    if ('pdDnNPhHgGxzF={}'.includes(c)) continue
    if ('qQlL'.includes(c)) { spaces(); while (i < n && /\d/.test(s[i])) i++; continue }
    if (c === 's' || c === 'y') {
      const d = s[i++]
      if (!d || d === '\n' || d === '\\') return false
      if (!delimited(d) || !delimited(d)) return false
      if (c === 's') while (i < n && /[gpiImM0-9]/.test(s[i])) i++ // drapeaux w et e refusés
      if (i < n && !/[\s;}]/.test(s[i])) return false
      continue
    }
    if ('aic'.includes(c)) { while (i < n && s[i] !== '\n') i += s[i] === '\\' ? 2 : 1; continue } // texte
    if (c === ':' || 'btT'.includes(c)) { while (i < n && s[i] !== '\n' && s[i] !== ';') i++; continue } // étiquette
    if (c === 'r' || c === 'R') { while (i < n && s[i] !== '\n') i++; continue } // lecture d'un fichier
    return false // w, W (écriture), e (exécution), v… ou commande inconnue
  }
}

function isSafeGit(args) {
  let i = 0
  while (i < args.length && args[i].startsWith('-')) {
    const o = args[i]
    if (o === '--version') return args.length === i + 1
    if (o === '--help' || o === '-h') return true
    if (o === '-C' || o === '--git-dir' || o === '--work-tree' || o === '--namespace') { i += 2; continue }
    if (/^--(git-dir|work-tree|namespace)=/.test(o) || GIT_SAFE_GLOBAL.has(o)) { i++; continue }
    return false // -c, --exec-path, --config-env… peuvent exécuter du code
  }
  const sub = args[i]
  const rest = args.slice(i + 1)
  if (!sub) return true
  if (GIT_READ_SUBCOMMANDS.has(sub)) return true
  switch (sub) {
    case 'diff': case 'log': case 'show': case 'shortlog': case 'whatchanged':
      return !rest.some((a) => /^--output(=|$)/.test(a) || a === '--ext-diff')
    case 'grep': return !rest.some((a) => /^(-O|--open-files-in-pager)/.test(a))
    case 'branch': return isSafeGitBranch(rest)
    case 'remote':
      return rest.length === 0 || rest.every((a) => a === '-v' || a === '--verbose') || rest[0] === 'get-url' || rest[0] === 'show'
    case 'tag':
      return rest.length === 0 || ((rest.includes('-l') || rest.includes('--list'))
        && !rest.some((a) => /^(-[dsafmFue]|--(delete|sign|annotate|force|message|file|edit))/.test(a)))
    case 'stash': return rest[0] === 'list' || rest[0] === 'show'
    case 'config':
      if (rest[0] === 'get' || rest[0] === 'list') return true
      return rest.some((a) => /^(--get(-all|-regexp|-urlmatch|-color|colorbool)?|--list|-l)$/.test(a))
        && !rest.some((a) => /^(--(add|unset|unset-all|replace-all|rename-section|remove-section|edit)|-e)$/.test(a))
    case 'reflog': return rest.length === 0 || rest[0] === 'show' || rest[0].startsWith('-')
    case 'worktree': return rest[0] === 'list'
    case 'submodule': return rest.length === 0 || rest[0] === 'status'
    default: return false
  }
}

function isSafeGitBranch(rest) {
  let list = false
  let positional = 0
  for (let i = 0; i < rest.length; i++) {
    const a = rest[i]
    if (a === '-l' || a === '--list') { list = true; continue }
    if (/^--(contains|no-contains|merged|no-merged|points-at|sort|format)$/.test(a)) {
      if (rest[i + 1] && !rest[i + 1].startsWith('-')) i++
      continue
    }
    if (/^--(contains|no-contains|merged|no-merged|points-at|sort|format|abbrev|color|column)=/.test(a)) continue
    if (/^--(all|remotes|verbose|show-current|no-color|no-column|no-abbrev|ignore-case|omit-empty|quiet)$/.test(a)) continue
    if (/^-[arvlqi]+$/.test(a)) { if (a.includes('l')) list = true; continue }
    if (a.startsWith('-')) return false // -d -D -m -M -c -C -f -u --delete --move…
    positional++
  }
  return positional === 0 || list // « git branch nom » crée une branche
}

function isSafeNpm(args) {
  if (args.length === 1 && (args[0] === '--version' || args[0] === '-v')) return true
  const sub = args[0]
  if (!sub) return true
  if (NPM_SAFE.has(sub)) return true
  if (sub === 'config' || sub === 'c') return ['get', 'list', 'ls'].includes(args[1])
  if (sub === 'run' || sub === 'run-script') return args.length === 1 // liste des scripts
  return false
}

function unsafeMethodCall(res) {
  return res.methodCalls.some((m) => !PS_SAFE_METHODS.has(String(m).toLowerCase()))
}

function isReadOnlyAnalysis(res) {
  if (!res.statements.length) return false
  if (res.parseError || res.substitution || res.processSubstitution || res.functionDef || unsafeMethodCall(res)) return false
  return res.statements.every((st) => !st.redirects.some((r) => r.write) && isSafeStatement(st))
}

// ─── Danger ──────────────────────────────────────────────────────────────────

function isCriticalTarget(t) {
  const p = String(t).replace(/\\/g, '/').replace(/\/+$/, '') || '/'
  const q = p.replace(/\/\*$/, '') || '/'
  if (['/', '~', '.', '..', '*', '.*', '$HOME', '${HOME}', '~root'].includes(q)) return true
  if (/^\.\.(\/\.\.)*$/.test(q)) return true
  if (/^[A-Za-z]:$/.test(q)) return true
  if (/^\/(mnt\/)?[A-Za-z]$/.test(q)) return true
  if (/^\/(bin|boot|dev|etc|home|lib|lib32|lib64|opt|proc|root|sbin|srv|sys|usr|var|Users|Applications|System|Library)$/i.test(q)) return true
  return /^([A-Za-z]:|\/[A-Za-z])\/(Windows|Users|Program Files( \(x86\))?|ProgramData)$/i.test(q)
}

function rmDanger(args) {
  let recursive = false
  let endOpts = false
  const targets = []
  for (const a of args) {
    if (!endOpts && a === '--') { endOpts = true; continue }
    if (!endOpts && a.length > 1 && a.startsWith('-')) {
      if (a === '--no-preserve-root') return 'Suppression récursive de la racine (--no-preserve-root)'
      if (a === '--recursive' || (/^-[A-Za-z]+$/.test(a) && /[rR]/.test(a))) recursive = true
      continue
    }
    targets.push(a)
  }
  const t = recursive ? targets.find(isCriticalTarget) : undefined
  return t === undefined ? null : `Suppression récursive de « ${t} »`
}

function psRemoveDanger(args) {
  for (const raw of args) {
    const a = raw.replace(/^[–—―]/, '-') // PowerShell accepte les tirets typographiques
    if (/^\/s$/i.test(a)) return 'Suppression récursive (rmdir /s)'
    const m = /^-([A-Za-z]+)(:.*)?$/.exec(a)
    if (m && ('recurse'.startsWith(m[1].toLowerCase()) || /^(rf|fr)$/i.test(m[1])) && !/:\$false$/i.test(a)) {
      return 'Suppression récursive (Remove-Item -Recurse)'
    }
  }
  return null
}

function gitDanger(args) {
  let i = 0
  while (i < args.length && args[i].startsWith('-')) i += ['-C', '-c', '--git-dir', '--work-tree', '--namespace'].includes(args[i]) ? 2 : 1
  const sub = args[i]
  const rest = args.slice(i + 1)
  const short = (re) => rest.some((a) => /^-[A-Za-z]+$/.test(a) && re.test(a.slice(1)))
  switch (sub) {
    case 'push':
      if (rest.some((a) => a === '--force' || a.startsWith('--force-with-lease') || a === '--force-if-includes' || a === '--mirror' || /^\+./.test(a)) || short(/f/)) {
        return 'Push forcé (réécrit l’historique distant)'
      }
      if (rest.includes('--delete') || short(/d/) || rest.some((a) => /^:[^:]/.test(a))) return 'Suppression d’une branche distante (git push --delete)'
      return null
    case 'reset': return rest.includes('--hard') ? 'Réinitialisation forcée (git reset --hard) : les modifications locales seront perdues' : null
    case 'clean': return rest.includes('--force') || short(/f/) ? 'Suppression des fichiers non suivis (git clean -f)' : null
    case 'checkout':
      return rest.includes('--force') || short(/f/) || rest.includes('.') || rest.includes(':/')
        ? 'Abandon des modifications locales (git checkout)' : null
    case 'restore':
      return (rest.includes('.') || rest.includes(':/'))
        && (!rest.some((a) => a === '--staged' || a === '-S') || rest.some((a) => a === '--worktree' || a === '-W'))
        ? 'Abandon des modifications locales (git restore .)' : null
    case 'branch':
      return short(/D/) || ((rest.includes('--delete') || short(/d/)) && (rest.includes('--force') || short(/f/)))
        ? 'Suppression forcée d’une branche (git branch -D)' : null
    case 'stash': return rest[0] === 'clear' ? 'Suppression de toutes les remises (git stash clear)' : null
    default: return null
  }
}

function statementDanger(st) {
  for (const r of st.redirects) {
    if (r.write && /^\/dev\/(sd|hd|nvme|xvd|vd|disk|mmcblk)/.test(r.target)) return 'Écriture directe sur un disque'
  }
  const u = unwrapStatement(st)
  if (!u) return null
  const { name, args } = u
  const halt = 'Arrêt ou redémarrage de la machine'
  switch (name) {
    case 'rm': return rmDanger(args)
    case 'remove-item': return psRemoveDanger(args)
    case 'del': case 'erase': case 'rd': case 'rmdir':
      return args.some((a) => /^\/s$/i.test(a)) ? `Suppression récursive (${name} /s)` : null
    case 'git': return gitDanger(args)
    case 'format': return 'Formatage d’un disque (format)'
    case 'format-volume': case 'clear-disk': case 'initialize-disk': case 'remove-partition':
      return 'Formatage ou effacement d’un disque'
    case 'diskpart': return 'Partitionnement de disque (diskpart)'
    case 'dd': return args.some((a) => /^(if|of)=/.test(a)) ? 'Écriture brute sur disque (dd)' : null
    case 'shutdown': case 'reboot': case 'halt': case 'poweroff': case 'stop-computer': case 'restart-computer': return halt
    case 'init': case 'telinit': return /^[06]$/.test(args[0] || '') ? halt : null
    case 'systemctl': return /^(poweroff|reboot|halt|kexec)$/.test(args.find((a) => !a.startsWith('-')) || '') ? halt : null
    case 'chmod':
      return args.some((a) => a === '--recursive' || /^-[A-Za-z]*R/.test(a)) && args.some((a) => /^0?777$/.test(a) || /^(a|ugo)[+=]rwx$/.test(a))
        ? 'Permissions 777 récursives (chmod -R 777)' : null
    default:
      return /^mkfs(\.|$)/.test(name) ? 'Formatage d’un système de fichiers (mkfs)' : null
  }
}

function statementName(st) {
  return unwrapStatement(st)?.name ?? null
}

function detectDanger(res) {
  if (FORK_BOMB.test(res.source)) return 'Fork bomb (sature la machine)'
  const all = [...res.statements, ...res.nested]
  for (const st of all) {
    const d = statementDanger(st)
    if (d) return d
  }
  const isDownloader = (st) => DOWNLOADERS.has(statementName(st))
  const isInterpreter = (st) => INTERPRETERS.has(statementName(st))
  // « curl … | sh », « irm … | iex »
  const list = res.statements
  for (let i = 0; i < list.length; i++) {
    if (!isDownloader(list[i])) continue
    for (let j = i; j < list.length - 1 && list[j].sep === '|'; j++) if (isInterpreter(list[j + 1])) return DOWNLOAD_EXEC
  }
  // « bash <(curl …) », « sh -c "$(curl …)" »
  if (all.some(isInterpreter) && res.nested.some(isDownloader)) return DOWNLOAD_EXEC
  // « iex (irm …) », « iex (New-Object Net.WebClient).DownloadString(…) »
  if (all.some((st) => statementName(st) === 'invoke-expression')
    && (all.some(isDownloader) || /DownloadString|DownloadFile|Net\.WebClient/i.test(res.source))) return DOWNLOAD_EXEC
  return null
}

// ─── Écritures reconnues ─────────────────────────────────────────────────────
// Agent en lecture seule (Explore, Plan) : ces commandes sont refusées d'office ; une commande
// inconnue (« npm test ») suit le circuit normal, comme dans Claude Code (essais Qwen4, n° 44).

const WRITE_COMMANDS = new Set([
  'rm', 'rmdir', 'unlink', 'mv', 'cp', 'mkdir', 'touch', 'tee', 'ln', 'chmod', 'chown', 'chgrp', 'truncate', 'shred', 'install', 'rename', 'patch',
  'del', 'erase', 'rd', 'md', 'move', 'copy', 'xcopy', 'robocopy', 'ren', 'mklink', 'attrib', 'icacls', 'takeown', 'reg', 'setx',
  'remove-item', 'ri', 'move-item', 'mi', 'copy-item', 'cpi', 'rename-item', 'rni', 'new-item', 'ni', 'set-content', 'sc', 'add-content', 'ac',
  'out-file', 'clear-content', 'clc', 'set-item', 'si', 'new-itemproperty', 'set-itemproperty', 'remove-itemproperty', 'export-csv', 'export-clixml',
  'expand-archive', 'compress-archive', 'set-acl', 'new-symlink',
])
const GIT_WRITES = new Set(['add', 'commit', 'push', 'pull', 'merge', 'rebase', 'reset', 'checkout', 'switch', 'restore', 'stash', 'rm', 'mv', 'clean', 'tag', 'cherry-pick', 'revert', 'apply', 'am', 'init', 'clone', 'fetch', 'worktree', 'submodule', 'gc', 'prune', 'notes', 'config'])
const PACKAGE_MANAGERS = new Set(['npm', 'pnpm', 'yarn', 'bun', 'pip', 'pip3', 'uv', 'poetry', 'cargo', 'go', 'dotnet', 'gem', 'composer', 'brew', 'apt', 'apt-get', 'winget', 'choco', 'scoop'])
const PACKAGE_WRITES = new Set(['install', 'i', 'ci', 'add', 'uninstall', 'remove', 'rm', 'un', 'update', 'up', 'upgrade', 'link', 'unlink', 'publish', 'init', 'create', 'version', 'prune', 'dedupe', 'audit', 'get', 'mod', 'new'])

function statementWrites(st) {
  if (st.redirects.some((r) => r.write)) return true
  const u = unwrapStatement(st)
  if (!u) return false
  const { name, args } = u
  if (WRITE_COMMANDS.has(name)) return true
  const sub = args.find((a) => !a.startsWith('-'))
  if (name === 'git') {
    // Sous-commande après les options globales (-C <dossier>, -c <clé=valeur>…).
    let i = 0
    while (i < args.length && args[i].startsWith('-')) i += ['-C', '-c', '--git-dir', '--work-tree', '--namespace'].includes(args[i]) ? 2 : 1
    const g = args[i]
    if (g === 'branch' || g === 'remote') return args.slice(i + 1).some((a) => !a.startsWith('-') || /^-(d|D|m|M|-delete|-move)$/.test(a))
    return GIT_WRITES.has(g)
  }
  if (PACKAGE_MANAGERS.has(name)) return PACKAGE_WRITES.has(sub)
  if ((name === 'sed' || name === 'perl') && args.some((a) => /^-[A-Za-z]*i/.test(a) || a.startsWith('--in-place'))) return true
  return false
}

/** La commande écrit-elle à coup sûr (fichiers, dépôt, paquets, système) ou est-elle dangereuse ? */
function writesSomething(res) {
  return [...res.statements, ...res.nested].some(statementWrites) || !!detectDanger(res)
}

/**
 * Classe une commande shell.
 * @returns {{ readOnly: boolean, danger: string|null, subcommands: string[] }}
 */
function classifyCommand(command, shell = 'bash') {
  const res = analyzeCommand(command, shell)
  return {
    readOnly: isReadOnlyAnalysis(res),
    danger: detectDanger(res),
    subcommands: res.statements.map((st) => st.bare).filter(Boolean),
  }
}

// ─── Chemins protégés ────────────────────────────────────────────────────────

/**
 * Chemin protégé en écriture (toujours soumis à confirmation, sauf bypass) :
 * tout ce qui est sous un dossier .git, les réglages de dépôt
 * (.hector/settings*.json, .claude/settings*.json) et le dossier de données de HectorLLM.
 */
function isProtectedPath(p, { dataDir } = {}) {
  if (!p) return false
  const dd = dataDir || defaultDataDir()
  const check = (x) => {
    const segs = toPosix(x).split('/')
    if (segs.some((s) => (isWin ? s.toLowerCase() : s) === '.git')) return true
    const n = segs.length
    if (n >= 2 && /^\.(hector|claude)$/i.test(segs[n - 2]) && /^settings.*\.json$/i.test(segs[n - 1])) return true
    return !!dd && isInside(x, dd)
  }
  return check(p) || check(realpathBest(p))
}

// ─── Décision ────────────────────────────────────────────────────────────────

function makeEnv(ctx = {}) {
  const resolve = (p) => {
    try { return normalizeInputPath(p) } catch { return null }
  }
  const root = (ctx.root && resolve(ctx.root)) || process.cwd()
  const dirs = (Array.isArray(ctx.dirs) ? ctx.dirs : []).map(resolve).filter(Boolean)
  if (!dirs.some((d) => samePath(d, root))) dirs.unshift(root)
  const dataDir = path.resolve(ctx.dataDir || defaultDataDir())
  // Tour envoyé par un orchestrateur (MCP) : il n'a pas l'autorité de l'utilisateur. Le mode
  // est plafonné au mode Auto (le classifieur juge ce qui demanderait un accord) même si la
  // session est « Sans permissions », et les exécutions sont refusées (voir decide).
  const fromOrchestrator = ctx.fromOrchestrator === true || ctx.turnKind === 'orchestrator'
  let mode = MODES.includes(ctx.mode) ? ctx.mode : 'default'
  if (fromOrchestrator && mode === 'bypassPermissions') mode = 'acceptEdits'
  return {
    root,
    // Racine du projet (différente de root quand la session travaille dans un worktree).
    projectRoot: (ctx.projectRoot && resolve(ctx.projectRoot)) || root,
    dirs,
    realDirs: dirs.map(realpathBest),
    cwd: (ctx.cwd && resolve(ctx.cwd)) || root,
    mode,
    fromOrchestrator,
    dataDir,
    webDir: path.join(dataDir, 'code-web'),
    // Sorties d'outils trop longues sauvegardées par output.js : le modèle est invité à
    // les relire (Read/Grep), donc lisibles d'office comme les pages web sauvegardées.
    outputDir: path.join(dataDir, 'code-output'),
    // Skills de l'utilisateur : l'outil Skill invite le modèle à lire leurs fichiers annexes.
    skillsDir: path.join(dataDir, 'skills'),
  }
}

/** Dossiers lisibles d'office hors des dossiers de travail (pages web, sorties, skills). */
function inReadableData(p, env) {
  return isInside(p, env.webDir) || isInside(p, env.outputDir) || isInside(p, env.skillsDir)
}

function resolveTarget(kind, input, target, env) {
  const t = target && typeof target === 'object' ? target : {}
  const out = { command: t.command, url: t.url, domain: t.domain, paths: [] }
  const add = (p) => {
    if (typeof p !== 'string' || !p.trim()) return
    try { out.paths.push(normalizeInputPath(p, { cwd: env.cwd })) } catch { /* chemin illisible : ignoré */ }
  }
  if (Array.isArray(t.paths) && t.paths.length) t.paths.forEach(add)
  else add(t.path)
  if (!out.paths.length && (kind === 'read' || kind === 'edit')) {
    add(input?.file_path ?? input?.notebook_path ?? input?.path)
    if (!out.paths.length && kind === 'read') out.paths.push(env.cwd)
  }
  if (typeof out.command !== 'string' && typeof input?.command === 'string') out.command = input.command
  if (!out.url && typeof input?.url === 'string') out.url = input.url
  if (!out.domain && out.url) {
    try {
      out.domain = new URL(/^[a-z][\w+.-]*:\/\//i.test(out.url) ? out.url : `https://${out.url}`).hostname
    } catch { /* URL invalide : pas de domaine */ }
  }
  if (out.domain) out.domain = String(out.domain).toLowerCase().replace(/^\[|\]$/g, '').replace(/\.$/, '')
  return out
}

function inWorkZone(p, env) {
  return isInsideAny(p, env.dirs) && isInsideAny(realpathBest(p), env.realDirs)
}

function displayFor(p, env) {
  if (isInside(p, env.root)) {
    const rel = toPosix(path.relative(env.root, p))
    return rel || '.'
  }
  return toPosix(p)
}

function makeSubject({ tool, input, target, ctx }) {
  const name = currentToolName(typeof tool === 'string' ? tool : tool?.name)
  const info = TOOL_INFO[name] || {}
  const obj = tool && typeof tool === 'object' ? tool : {}
  const kind = obj.kind || info.kind || 'unknown'
  const readOnly = typeof obj.readOnly === 'boolean' ? obj.readOnly : !!info.readOnly
  const env = makeEnv(ctx)
  const shell = (target && (target.shell === 'powershell' || target.shell === 'bash') ? target.shell : null) || info.shell || (name === 'PowerShell' ? 'powershell' : 'bash')
  const sub = {
    name, kind, readOnly, input: input || {}, env, shell, target: resolveTarget(kind, input, target, env), tool: obj,
    // Pour les décisions propres aux outils (navigateur : domaines approuvés dans la session).
    sessionId: ctx?.sessionId || null, readOnlyAgent: !!ctx?.readOnlyAgent,
    // Shell visé tel que l'outil le donne (terminal : 'bash', 'powershell', 'cmd', 'other').
    targetShell: target && typeof target.shell === 'string' ? target.shell : null,
    // Fichiers créés par la session (n° 66 : leur suppression n'est pas destructrice).
    fileState: ctx?.fileState || null,
  }
  if (name === 'Bash' || name === 'PowerShell' || (info.spec === 'command' && typeof sub.target.command === 'string' && sub.target.command)) {
    sub.analysis = analyzeCommand(sub.target.command || '', shell)
  }
  return sub
}

// Candidats de comparaison d'une instruction avec une règle de commande.
function statementCandidates(st, forDeny) {
  const list = [st.text, st.core, st.coreClean]
  if (forDeny) {
    list.push(st.words.join(' '))
    const u = unwrapStatement(st)
    if (u) {
      list.push([baseCommand(u.words[0], 'bash'), ...u.args].join(' '))
      list.push([u.name, ...u.args].join(' '))
    }
  }
  return [...new Set(list.map(normalizeCommandText).filter(Boolean))]
}

function commandTextMatches(c, text, ci) {
  const t = ci ? text.toLowerCase() : text
  if (c.type === 'exact') return t === (ci ? c.lower : c.text)
  if (c.type === 'prefix') {
    const p = ci ? c.lower : c.prefix
    return t === p || t.startsWith(`${p} `)
  }
  if (c.type === 'wildcard') return (ci ? c.reI : c.re).test(text)
  return false
}

function redirectInside(r, sub) {
  if (r.dynamic || /[$`]/.test(r.target) || !r.target) return false
  if (sub.analysis.statements.some(isCdLike)) return false
  let t = r.target
  if (t === '~' || t.startsWith('~/')) t = os.homedir() + t.slice(1)
  let abs
  try { abs = normalizeInputPath(t, { cwd: sub.env.cwd }) } catch { return false }
  return inWorkZone(abs, sub.env) && !isProtectedPath(abs, sub.env)
}

function isCdLike(st) {
  const n = statementName(st)
  return n === 'cd' || n === 'pushd' || n === 'popd' || n === 'set-location' || n === 'push-location' || n === 'pop-location'
}

function statementCovered(r, st, sub) {
  const ci = sub.shell === 'powershell'
  const cands = statementCandidates(st, false)
  if (r.c.type === 'exact') return cands.some((c) => commandTextMatches(r.c, c, ci))
  return cands.some((c) => commandTextMatches(r.c, c, ci)) && st.redirects.every((x) => !x.write || redirectInside(x, sub))
}

function analysisOpaque(a) {
  return a.parseError || a.substitution || a.processSubstitution || a.functionDef || unsafeMethodCall(a)
}

// Règle « préfixe » contenant des opérateurs (« cd server && npm test:* ») : comparée
// à la commande complète, le reste ne devant pas enchaîner d'autres commandes.
function operatorPrefixCovered(r, sub) {
  if (r.c.type !== 'prefix' || !/[;&|]/.test(r.c.prefix)) return false
  const ci = sub.shell === 'powershell'
  const cmd = normalizeCommandText(sub.target.command)
  if (!commandTextMatches(r.c, cmd, ci)) return false
  const rest = analyzeCommand(cmd.slice(r.c.prefix.length), sub.shell)
  return rest.opCount === 0 && !analysisOpaque(rest) && rest.statements.every((st) => !st.redirects.some((x) => x.write))
}

// Couverture d'une commande par UNE règle (sémantique de matchRule).
function commandCovered(r, sub) {
  const cmd = normalizeCommandText(sub.target.command)
  if (!cmd) return false
  const ci = sub.shell === 'powershell'
  if (r.c.type === 'exact' && commandTextMatches(r.c, cmd, ci)) return true
  const a = sub.analysis
  if (analysisOpaque(a) || !a.statements.length) return false
  if (operatorPrefixCovered(r, sub)) return true
  return a.statements.every((st) => statementCovered(r, st, sub))
}

// Refus : une règle touche la commande si elle vise la commande complète ou
// N'IMPORTE QUELLE sous-commande (y compris dans les substitutions et bash -c).
function commandHit(r, sub) {
  const cmd = normalizeCommandText(sub.target.command)
  if (!cmd) return false
  if (commandTextMatches(r.c, cmd, true)) return true
  const a = sub.analysis
  return [...a.statements, ...a.nested].some((st) => statementCandidates(st, true).some((c) => commandTextMatches(r.c, c, true)))
}

const WRAPPERS = new Set(['sudo', 'doas', 'env', 'command', 'builtin', 'exec', 'nohup', 'time', 'nice', 'timeout', 'stdbuf', 'xargs'])

// Nom de commande calculé (« $CMD x », « & (…) », « eval "$X" ») : impossible à
// comparer à une règle de refus.
function dynamicCommandWord(st) {
  const info = st.info
  if (st.shell === 'powershell') {
    const first = info[0]
    if (!first || first.quoted || (first.value !== '&' && first.value !== '.')) return false
    return info.length === 1 ? st.sep === '(' : info[1].dynamic || info[1].value.startsWith('$')
  }
  let i = 0
  while (i < info.length && !info[i].quoted && BASH_LEAD_KEYWORDS.has(info[i].value)) i++
  while (i < info.length && isAssignment(info[i])) i++
  while (i < info.length && !info[i].dynamic && WRAPPERS.has(baseCommand(info[i].value, 'bash'))) {
    i++
    while (i < info.length && (info[i].value.startsWith('-') || isAssignment(info[i]))) i++
  }
  return !!info[i]?.dynamic
}

function denyUncertain(a) {
  return a.parseError || [...a.statements, ...a.nested].some(dynamicCommandWord)
}

function ruleHits(r, sub) {
  if (!ruleAppliesToSubject(r.tool, sub)) return false
  const c = r.c
  switch (c.type) {
    case 'all': return true
    case 'exact': case 'prefix': case 'wildcard': return !!sub.analysis && commandHit(r, sub)
    case 'path':
      return sub.target.paths.some((p) => pathRuleMatches(c, p, sub.env.root, true) || pathRuleMatches(c, realpathBest(p), realpathBest(sub.env.root), true))
    case 'domain': return domainMatches(c, sub.target.domain)
    case 'agent': return agentMatches(c, sub.input)
    default: return false
  }
}

const allow = (reason) => ({ behavior: 'allow', reason, suggestions: [] })
const ask = (reason, suggestions = []) => ({ behavior: 'ask', reason, suggestions })
const deny = (reason, message) => ({ behavior: 'deny', reason, message, suggestions: [] })
const allowRule = (r) => allow(`Autorisé par la règle « ${r.raw} ».`)

const PLAN_REASON = 'Mode plan : seuls les outils en lecture seule sont autorisés. Terminez l’exploration, puis présentez votre plan avec ExitPlanMode pour le faire approuver.'
const PLAN_MESSAGE = 'Plan mode is active: only read-only tools are allowed (Read, Grep, WebSearch, WebFetch and read-only shell commands such as ls, find or git log). Do not modify files or run commands that change anything yet. When your plan is ready, call ExitPlanMode with the plan to ask the user for approval.'
const AGENT_REASON = 'Cet agent travaille en lecture seule : les outils et commandes qui modifient des fichiers ou le système lui sont refusés.'
const AGENT_MESSAGE = 'This agent is read-only: tools and commands that modify files or the system are not available to it. Use read-only tools only and report your findings.'
const ORCHESTRATOR_REASON = 'Message d’un orchestrateur : le terminal intégré lui est refusé.'
const ORCHESTRATOR_SCHEDULE_REASON = 'Message d’un orchestrateur : il ne peut pas programmer de travail pour plus tard (le tour planifié retrouverait toutes les permissions).'
const ORCHESTRATOR_SCHEDULE_MESSAGE = 'This request came from an orchestrator, not from the user: scheduling work for later is refused, because the turn it would start would no longer be an orchestrator\'s and would regain every permission. Do the work now with the tools you have, or ask the user to schedule it.'
const ORCHESTRATOR_MESSAGE = 'This request came from an orchestrator, not from the user: the integrated terminal (its tabs, and reading the user\'s screen) is refused for the whole turn, whatever the permission mode. Run commands with the shell tool instead.'

// Suppressions reconnues (tours d'orchestrateur, n° 61) : au-delà de detectDanger, qui ne vise que
// les cibles critiques et l'irréparable, toute suppression de fichiers ou de données git.
const DELETE_NAMES = new Set(['rm', 'rmdir', 'rd', 'del', 'erase', 'unlink', 'shred', 'truncate', 'remove-item', 'ri', 'clear-content', 'clc'])

// Suppressions de fichiers par leur nom (n° 66) : celles qui peuvent viser les propres fichiers
// de la session. « rmdir » de bash n'efface qu'un dossier vide : rien à perdre.
const PLAIN_DELETE = new Set(['rm', 'unlink', 'del', 'erase', 'rd', 'remove-item', 'ri'])
// Commandes qui peuvent amener des données existantes sous un autre nom (« mv a.txt tmp ; rm tmp »).
const MOVE_NAMES = new Set(['mv', 'move', 'ren', 'rename', 'move-item', 'mi', 'rename-item', 'rni', 'rsync', 'robocopy'])
// Options de Remove-Item sans effet sur ce qui est supprimé (valeur à sauter pour -ErrorAction).
const PS_DELETE_FLAGS = new Set(['recurse', 'force', 'verbose', 'confirm', 'whatif'])
const PS_DELETE_VALUED = new Set(['erroraction', 'ea', 'warningaction', 'wa'])
const PS_DELETE_PATH = new Set(['path', 'literalpath', 'lp', 'pspath'])

function movesData(st) {
  const u = unwrapStatement(st)
  if (!u) return false
  if (MOVE_NAMES.has(u.name)) return true
  if (u.name === 'git') {
    const sub = u.args.find((a) => !a.startsWith('-'))
    return sub === 'mv' || sub === 'stash'
  }
  return u.name === 'tar' && u.args.includes('--remove-files')
}

function literalWord(w) {
  return !!w && !w.dynamic && w.value !== '' && !/[*?[\]{}~,\n]/.test(w.value)
}

/** Cibles d'une suppression (valeurs littérales), ou null si l'une est incertaine. */
function deletionTargets(st, u) {
  const info = st.info.slice(st.info.length - u.words.length + 1)
  const out = []
  if (st.shell === 'powershell') {
    for (let i = 0; i < info.length; i++) {
      const w = info[i]
      if (!w.quoted && /^-[A-Za-z]/.test(w.value)) {
        const o = w.value.slice(1).replace(/:.*$/, '').toLowerCase()
        if (PS_DELETE_FLAGS.has(o)) continue
        if (PS_DELETE_VALUED.has(o)) { i++; continue }
        if (!PS_DELETE_PATH.has(o) || !literalWord(info[i + 1])) return null
        out.push(info[++i].value)
        continue
      }
      if (!literalWord(w)) return null
      out.push(w.value)
    }
  } else {
    let options = true
    for (const w of info) {
      if (options && !w.quoted && w.value === '--') { options = false; continue }
      if (options && !w.quoted && w.value.startsWith('-')) continue
      if (!literalWord(w)) return null
      out.push(w.value)
    }
  }
  return out.length ? out : null
}

/** Dossier visé par un « cd » littéral (null sinon). */
function cdTarget(st) {
  const u = unwrapStatement(st)
  if (!u) return null
  const info = st.info.slice(st.info.length - u.words.length + 1)
  if (st.shell === 'powershell' && info.length === 2 && /^-(path|literalpath|lp)$/i.test(info[0].value) && !info[0].quoted) info.shift()
  return info.length === 1 && literalWord(info[0]) && info[0].value !== '-' ? info[0].value : null
}

/**
 * Dossier de départ des chemins relatifs de chaque instruction de premier niveau (Map) : le
 * dossier du shell, déplacé par les « cd » littéraux de tête vers un dossier qui existe (le cd
 * réussira). Un « cd » ailleurs, non littéral, ou dans une commande groupée « ( ) » / « { } »
 * rend le dossier inconnu (null) pour la suite.
 */
function statementBases(analysis, env) {
  const grouped = analysis.statements.some((st) => ['(', ')', '{', '}'].includes(st.sep))
  const bases = new Map()
  let base = env.cwd
  let prefix = true
  for (const st of analysis.statements) {
    if (isCdLike(st)) {
      const t = prefix && !grouped && base ? cdTarget(st) : null
      let next = null
      if (t) {
        try {
          next = normalizeInputPath(t, { cwd: base })
          if (!fs.statSync(next).isDirectory()) next = null
        } catch { next = null }
      }
      base = next
      continue
    }
    prefix = false
    bases.set(st, base)
  }
  return bases
}

function pathExists(abs) {
  try {
    fs.lstatSync(abs)
    return true
  } catch {
    return false
  }
}

/**
 * Suppressions de la commande qui ne visent que des fichiers de la session (n° 66), pour un tour
 * d'orchestrateur : chaque cible, littérale et dans les dossiers de travail (hors chemins
 * protégés), soit n'existe pas encore (la commande la crée avant de l'effacer : « cp x
 * tmp.mjs && node tmp.mjs ; rm tmp.mjs »), soit a été créée par la session (fileState :
 * outil Write, ou chemin d'une commande absent avant elle et présent après). Jamais quand la
 * commande déplace ou renomme des fichiers, ni quand elle est illisible.
 * @returns {Set<object>} instructions exemptées
 */
function ownDeletions(analysis, sub) {
  const out = new Set()
  if (!sub || analysisOpaque(analysis) || analysis.nested.length) return out
  if (analysis.statements.some(movesData)) return out
  const bases = statementBases(analysis, sub.env)
  const created = typeof sub.fileState?.wasCreated === 'function' ? (abs) => sub.fileState.wasCreated(abs) : () => false
  for (const st of analysis.statements) {
    const u = unwrapStatement(st)
    if (!u) continue
    if (u.name === 'rmdir' && st.shell !== 'powershell') { out.add(st); continue }
    if (!PLAIN_DELETE.has(u.name)) continue
    const base = bases.get(st)
    const targets = base ? deletionTargets(st, u) : null
    if (!targets) continue
    const own = targets.every((t) => {
      let abs
      try { abs = normalizeInputPath(t, { cwd: base }) } catch { return false }
      if (!inWorkZone(abs, sub.env) || isProtectedPath(abs, sub.env) || samePath(abs, sub.env.root)) return false
      return !pathExists(abs) || created(abs)
    })
    if (own) out.add(st)
  }
  return out
}

/**
 * Suppression dans une commande (libellé), sinon null. Avec `sub` (sujet de la décision), les
 * suppressions des propres fichiers de la session ne comptent pas (ownDeletions).
 */
function deletionDanger(analysis, sub = null) {
  const own = sub ? ownDeletions(analysis, sub) : new Set()
  for (const st of [...(analysis?.statements || []), ...(analysis?.nested || [])]) {
    const u = unwrapStatement(st)
    if (!u) continue
    const { name, args } = u
    const shown = `« ${truncate(st.text, 80)} »`
    if (own.has(st)) continue
    if (DELETE_NAMES.has(name)) return `suppression (${shown})`
    if (name === 'find' && (args.includes('-delete') || args.some((a, i) => a === '-exec' && DELETE_NAMES.has(String(args[i + 1] || '').toLowerCase())))) return `suppression (${shown})`
    if (name === 'xargs' && args.some((a) => DELETE_NAMES.has(String(a).toLowerCase()))) return `suppression (${shown})`
    if (name === 'git') {
      const sub = args.find((a) => !a.startsWith('-'))
      const rest = args.slice(args.indexOf(sub) + 1)
      if (sub === 'rm' || sub === 'clean') return `suppression git (${shown})`
      if (sub === 'branch' && rest.some((a) => a === '--delete' || /^-[A-Za-z]*[dD]/.test(a))) return `suppression d’une branche (${shown})`
      if (sub === 'tag' && rest.some((a) => a === '--delete' || /^-[A-Za-z]*d/.test(a))) return `suppression d’une étiquette (${shown})`
      if (sub === 'stash' && ['drop', 'clear'].includes(rest[0])) return `suppression de remises (${shown})`
      if (sub === 'worktree' && rest[0] === 'remove') return `suppression d’un worktree (${shown})`
    }
  }
  return null
}

/**
 * Commande destructrice dans un tour d'un orchestrateur (décision de l'utilisateur du 18 déc.
 * 2026, n° 61 : « je veux pas que les commandes soit interdites, mais tout comportement auto
 * destructeur doit être flagué. seul le terminal est strictement interdit ») : ni une règle,
 * ni un hook, ni le classifieur du mode Auto ne la laissent passer. Elle est signalée (`flag` :
 * bloc, rapport de l'orchestrateur) et refusée tout de suite, sans demande (n° 66 : retenue pour
 * l'utilisateur, elle arrêtait le tour sans que personne le sache quand il n'était pas là) ; le
 * modèle continue sans elle et la laisse à l'utilisateur dans son compte rendu. Les
 * suppressions des propres fichiers de la session ne sont pas destructrices (ownDeletions).
 */
const orchestratorDestructive = (danger, deletion) => ({
  behavior: 'deny',
  reason: `Commande destructrice dans un tour d’un orchestrateur : ${danger}. Refusée : seul l’utilisateur peut la lancer.`,
  message: deletion
    ? `This turn came from an orchestrator, not from the user, and this command deletes files or data that this session did not create (${danger}): only the user can run it, so it was not run and nobody was asked. In an orchestrator's turn you may delete only the files this session created itself (temporary scripts, test databases). Continue the task without this command; if it is really needed, say in your final reply which command and why, so the user can run it.`
    : `This turn came from an orchestrator, not from the user, and this command is destructive or hard to undo (${danger}): only the user can run it, so it was not run and nobody was asked. Continue the task without it; if it is really needed, say in your final reply which command and why, so the user can run it.`,
  suggestions: [],
  flag: { kind: 'destructive', reason: danger },
})
// Travail programmé pour plus tard : le tour qu'il déclenchera ne sera plus celui d'un
// orchestrateur (genre 'scheduled') et retrouverait toutes ses permissions. Un orchestrateur
// ne programme donc rien ; l'utilisateur, lui, le peut.
const SCHEDULING_TOOLS = new Set(['CronCreate', 'ScheduleWakeup'])

/**
 * Décide si un appel d'outil est autorisé, soumis à l'utilisateur ou refusé.
 * Ordre : deny → plan (refus des non-readOnly) → bypass → allow → défauts par catégorie.
 * @param {{ tool: object|string, input?: object, target?: object, ctx: object, rules?: { allow: string[], deny: string[] } }} args
 *   ctx : { root, dirs, cwd, mode, dataDir, readOnlyAgent? } (readOnlyAgent : sous-agent Explore/Plan)
 * @returns {{ behavior: 'allow'|'ask'|'deny', reason: string, suggestions: object[], message?: string }}
 */
function decide({ tool, input = {}, target, ctx = {}, rules } = {}) {
  const sub = makeSubject({ tool, input, target, ctx })
  const compiled = compileRules(rules)

  const denied = compiled.deny.find((r) => ruleHits(r, sub))
  if (denied) return deny(`Refusé par la règle « ${denied.raw} ».`, `Denied by the permission rule "${denied.raw}".`)

  const readOnlyCall = sub.kind === 'meta' || sub.readOnly
    || (!!sub.analysis && isReadOnlyAnalysis(sub.analysis) && !detectDanger(sub.analysis))
  // Agent en lecture seule : outils qui modifient et commandes qui écrivent refusés d'office ;
  // une commande ni lecture ni écriture reconnue (« npm test ») suit le circuit normal (n° 44).
  if (ctx.readOnlyAgent && sub.kind !== 'meta' && !readOnlyCall && (!sub.analysis || writesSomething(sub.analysis))) return deny(AGENT_REASON, AGENT_MESSAGE)
  // Tour envoyé par un orchestrateur (MCP) : le terminal intégré lui reste interdit, quels que
  // soient le mode et les règles ; les commandes suivent le circuit du mode (decideExec), une
  // commande destructrice étant signalée et refusée (n° 61 et 66).
  if (sub.env.fromOrchestrator && sub.kind === 'terminal') return deny(ORCHESTRATOR_REASON, ORCHESTRATOR_MESSAGE)
  if (sub.env.fromOrchestrator && SCHEDULING_TOOLS.has(sub.name)) return deny(ORCHESTRATOR_SCHEDULE_REASON, ORCHESTRATOR_SCHEDULE_MESSAGE)
  if (sub.env.mode === 'plan' && !readOnlyCall) return deny(PLAN_REASON, PLAN_MESSAGE)
  // Une règle de refus de commande ne peut pas être contournée par un nom calculé :
  // dans le doute, on demande (même en bypass).
  if (sub.analysis && denyUncertain(sub.analysis)
    && compiled.deny.some((r) => ruleAppliesToSubject(r.tool, sub) && r.c.type !== 'all')) {
    return ask('Commande impossible à vérifier avec certitude contre les règles de refus (nom de commande calculé ou syntaxe ambiguë).')
  }
  if (sub.env.mode === 'bypassPermissions') return allow('Mode sans permissions : tout est autorisé sauf les règles de refus.')

  // Décision propre à l'outil (worktrees…) : null = règles générales ci-dessous. Une règle
  // d'autorisation l'emporte sur une demande de confirmation.
  if (typeof sub.tool?.permission === 'function') {
    let d = null
    try { d = sub.tool.permission(sub) } catch { d = null }
    if (d && ['allow', 'ask', 'deny'].includes(d.behavior)) {
      if (d.behavior === 'ask') {
        const r = compiled.allow.find((x) => ruleHits(x, sub))
        if (r) return allowRule(r)
      }
      return { reason: '', suggestions: [], ...d }
    }
  }

  switch (sub.kind) {
    case 'read': return decideRead(sub, compiled)
    case 'edit': return decideEdit(sub, compiled)
    case 'exec': return decideExec(sub, compiled)
    case 'web': return decideWeb(sub, compiled)
    case 'meta': return allow('Outil interne de Hector Code.')
    // Terminal : commande tapée dans un onglet bash ou PowerShell (le hook de l'outil a rendu
    // la main) → mêmes règles qu'une commande Bash / PowerShell.
    case 'terminal':
      if (sub.analysis) return decideExec(sub, compiled)
    // falls through
    default: {
      const r = compiled.allow.find((x) => ruleHits(x, sub))
      return r ? allowRule(r) : ask(`L’outil ${sub.name} demande une confirmation.`)
    }
  }
}

function decideRead(sub, rules) {
  const { env } = sub
  const allowRules = rules.allow.filter((r) => ruleAppliesTo(r.tool, sub.name))
  let used = null
  for (const p of sub.target.paths) {
    if (inWorkZone(p, env) || inReadableData(p, env)) continue
    const r = allowRules.find((x) => x.c.type === 'all' || (x.c.type === 'path' && pathRuleMatches(x.c, p, env.root, false)))
    if (!r) return ask(`Lecture hors des dossiers de travail : ${displayFor(p, env)}`, suggestionsFor(sub))
    used = used || r
  }
  return used ? allowRule(used) : allow('Lecture dans les dossiers de travail.')
}

function decideEdit(sub, rules) {
  const { env } = sub
  const paths = sub.target.paths
  if (!paths.length) return ask('Chemin du fichier inconnu : confirmation requise.')
  const prot = paths.find((p) => isProtectedPath(p, env))
  if (prot) return ask(`Fichier protégé : ${displayFor(prot, env)} (dépôt git, réglages ou données de HectorLLM).`)
  const allowRules = rules.allow.filter((r) => ruleAppliesTo(r.tool, sub.name))
  const covered = paths.map((p) => allowRules.find((x) => x.c.type === 'all' || (x.c.type === 'path' && pathRuleMatches(x.c, p, env.root, false))))
  if (covered.every(Boolean)) return allowRule(covered[0])
  const outside = paths.find((p, i) => !covered[i] && !inWorkZone(p, env))
  if (outside) return ask(`Modification hors des dossiers de travail : ${displayFor(outside, env)}`, suggestionsFor(sub))
  if (env.mode === 'acceptEdits') return allow('Modification acceptée automatiquement (mode Auto).')
  const first = paths[0]
  let exists = true
  try { fs.statSync(first) } catch { exists = false }
  return ask(`${exists ? 'Modification' : 'Création'} de ${displayFor(first, env)}`, suggestionsFor(sub))
}

function decideExec(sub, rules) {
  const { name, analysis } = sub
  // Tour d'un orchestrateur (n° 61) : les règles d'autorisation de l'utilisateur, écrites pour
  // ses propres tours, ne dispensent pas une commande du jugement du mode (classifieur en mode
  // Auto, l'utilisateur sinon) ; une commande destructrice est réservée à l'utilisateur.
  const orchestrator = !!sub.env.fromOrchestrator
  if (!analysis) {
    if (name === 'TaskOutput' || name === 'TaskStop') return allow('Gestion des tâches en arrière-plan.')
    const r = orchestrator ? null : rules.allow.find((x) => ruleHits(x, sub))
    return r ? allowRule(r) : ask(`L’outil ${name} demande une confirmation.`)
  }
  const danger = detectDanger(analysis)
  if (orchestrator) {
    if (danger) return orchestratorDestructive(danger, false)
    const deletion = deletionDanger(analysis, sub)
    if (deletion) return orchestratorDestructive(deletion, true)
  }
  const cmd = normalizeCommandText(sub.target.command)
  const ci = sub.shell === 'powershell'
  const own = orchestrator ? [] : rules.allow.filter((r) => ruleAppliesToSubject(r.tool, sub))
  // Règle exacte sur la commande complète : choix explicite, même pour une commande dangereuse.
  const exact = own.find((r) => r.c.type === 'exact' && commandTextMatches(r.c, cmd, ci))
  if (exact) return allowRule(exact)
  if (!danger) {
    const toolWide = own.find((r) => r.c.type === 'all')
    if (toolWide) return allowRule(toolWide)
    const via = allowedByRules(sub, own)
    if (via) return allowRule(via)
    if (isReadOnlyAnalysis(analysis)) return allow('Commande en lecture seule.')
    if (sub.env.mode === 'acceptEdits' && createsOnlyInside(sub)) {
      return allow('Création de dossiers ou de fichiers dans les dossiers de travail (mode Auto).')
    }
  }
  return ask(execReason(sub, danger), danger ? [] : suggestionsFor(sub))
}

// Chaque sous-commande non sûre doit être couverte par une règle de commande.
function allowedByRules(sub, own) {
  const cmdRules = own.filter((r) => r.c.type === 'prefix' || r.c.type === 'wildcard' || r.c.type === 'exact')
  if (!cmdRules.length) return null
  const a = sub.analysis
  if (analysisOpaque(a) || !a.statements.length) return null
  const byOperators = cmdRules.find((r) => operatorPrefixCovered(r, sub))
  if (byOperators) return byOperators
  let used = null
  for (const st of a.statements) {
    if (isSafeStatement(st) && !st.redirects.some((x) => x.write)) continue
    const r = cmdRules.find((x) => statementCovered(x, st, sub))
    if (!r) return null
    used = used || r
  }
  return used
}

// Mode acceptEdits : « mkdir » / « touch » dont toutes les cibles sont dans les dossiers de travail.
function createsOnlyInside(sub) {
  const a = sub.analysis
  if (analysisOpaque(a) || a.statements.some(isCdLike)) return false
  let creates = 0
  for (const st of a.statements) {
    if (st.redirects.some((r) => r.write)) return false
    if (isSafeStatement(st)) continue
    const targets = createTargets(st)
    if (!targets || !targets.length) return false
    for (const t of targets) {
      let abs
      try { abs = normalizeInputPath(t, { cwd: sub.env.cwd }) } catch { return false }
      if (!inWorkZone(abs, sub.env) || isProtectedPath(abs, sub.env)) return false
    }
    creates++
  }
  return creates > 0
}

function createTargets(st) {
  const info = st.info.slice(coreWordIndex(st.info, st.shell))
  if (!info.length || isAssignment(info[0])) return null
  const name = commandName(info[0].value, st.shell)
  const ps = st.shell === 'powershell'
  if (!(ps ? ['mkdir', 'md'] : ['mkdir', 'touch']).includes(name)) return null
  const targets = []
  for (let i = 1; i < info.length; i++) {
    const w = info[i]
    const v = w.value
    if (!w.quoted && v.startsWith('-')) {
      if (ps) {
        if (/^-force$/i.test(v)) continue
        if (/^-path$/i.test(v)) continue
        return null
      }
      if (/^(-m|-d|-t|-r)$/.test(v)) { i++; continue }
      if (/^(-[pvacmh]+|--parents|--verbose|--no-create|--no-dereference|--(mode|date|reference|time)=.*)$/.test(v)) continue
      return null
    }
    if (w.dynamic || /[*?[\]{}~$`]/.test(v)) return null
    targets.push(v)
  }
  return targets
}

function execReason(sub, danger) {
  if (danger) return `Commande dangereuse : ${danger}.`
  const a = sub.analysis
  if (!a.statements.length) return 'Commande vide.'
  if (a.parseError) return 'Commande impossible à analyser avec certitude (guillemets ou parenthèses non fermés ?).'
  if (a.substitution || a.processSubstitution) return 'La commande contient une substitution ($(…), `…` ou <(…)) dont le contenu sera exécuté.'
  if (a.functionDef) return 'La commande définit une fonction shell.'
  if (unsafeMethodCall(a)) return 'La commande appelle une méthode .NET susceptible de modifier le système.'
  for (const st of a.statements) {
    const w = st.redirects.find((r) => r.write)
    if (w) return `La commande écrit dans un fichier (redirection vers « ${truncate(w.target, 80)} »).`
    if (!isSafeStatement(st)) return `« ${truncate(st.text, 100)} » n’est pas une commande en lecture seule.`
  }
  return 'Cette commande demande une confirmation.'
}

function decideWeb(sub, rules) {
  const r = rules.allow.find((x) => ruleHits(x, sub))
  if (sub.name === 'WebSearch') return r ? allowRule(r) : allow('Recherche web.')
  if (r) return allowRule(r)
  const what = sub.target.domain || sub.target.url || 'une adresse inconnue'
  return ask(`Accès web à ${what}`, suggestionsFor(sub))
}

// ─── Suggestions ─────────────────────────────────────────────────────────────

function pairSuggestions(rule, label) {
  return [
    { label: `${label} pour cette session`, rule, scope: 'session' },
    { label: `${label} pour ce projet`, rule, scope: 'project' },
  ]
}

function escapeGlob(s) {
  return s.replace(/[\\*?[\]{}()!+@]/g, '\\$&')
}

/** Motif absolu « <dir>/** » au format des règles (C:/… sous Windows, //… ailleurs). */
function dirPattern(dir) {
  const posix = toPosix(dir).replace(/\/+$/, '')
  if (/^[A-Za-z]:/.test(posix)) return `${escapeGlob(posix)}/**`
  return `/${escapeGlob(posix)}/**`
}

// Préfixe proposé pour une instruction : 1 à 3 mots (« npm test », « npm run build »).
function statementPrefix(st) {
  const info = st.info.slice(coreWordIndex(st.info, st.shell))
  const plain = (w) => !!w && !w.quoted && !w.dynamic && !/[*?[\]{}~]/.test(w.value)
  if (!info.length || isAssignment(info[0]) || !plain(info[0])) return null
  const base = baseCommand(info[0].value, st.shell)
  if (NEVER_SUGGEST.has(base) || NEVER_SUGGEST.has(info[0].value)) return null
  if (NO_PREFIX_RULE.has(base) || NO_PREFIX_RULE.has(String(info[0].value).toLowerCase())) return null
  let n = 1
  if (base === 'node' && plain(info[1]) && info[1].value === '--test') {
    n = 2 // « node --test … » : lanceur de tests intégré, au même titre que « npm test »
  } else if (plain(info[1]) && !info[1].value.startsWith('-')) {
    n = 2
    if (/^(npm|yarn|pnpm|bun)$/.test(base) && /^(run|run-script|exec|x|dlx)$/.test(info[1].value) && plain(info[2]) && !info[2].value.startsWith('-')) n = 3
  } else if (/^(python3?|py)$/.test(base) && info[1]?.value === '-m' && plain(info[2])) {
    n = 3
  }
  if (n === 1 && TOO_BROAD.has(base)) return null
  return info.slice(0, n).map((w) => w.value).join(' ')
}

function commandSuggestions(sub) {
  const a = sub.analysis
  if (!a || !a.statements.length || analysisOpaque(a) || detectDanger(a)) return []
  const unsafe = a.statements.filter((st) => !isSafeStatement(st) || st.redirects.some((r) => r.write))
  const prefixes = new Set()
  for (const st of unsafe) {
    const p = statementPrefix(st)
    if (!p) return []
    prefixes.add(p)
  }
  if (prefixes.size !== 1) return []
  const prefix = [...prefixes][0]
  const rule = `${sub.name}(${prefix}:*)`
  const r = compiledRule(rule)
  // la règle proposée doit réellement couvrir la commande (sinon on redemanderait)
  if (!r || !unsafe.every((st) => statementCovered(r, st, sub))) return []
  return pairSuggestions(rule, `Oui, et autoriser « ${prefix} … »`)
}

function suggestionsFor(sub) {
  const { env } = sub
  switch (sub.kind) {
    case 'exec': case 'terminal': return sub.analysis ? commandSuggestions(sub) : []
    case 'web':
      return sub.name === 'WebFetch' && sub.target.domain
        ? pairSuggestions(`WebFetch(domain:${sub.target.domain})`, `Oui, et autoriser ${sub.target.domain}`) : []
    case 'browser':
      return sub.target.domain && sub.target.domain !== 'file'
        ? pairSuggestions(`Browser(domain:${sub.target.domain})`, `Oui, et autoriser ${sub.target.domain}`) : []
    case 'read': {
      const p = sub.target.paths.find((x) => !inWorkZone(x, env) && !inReadableData(x, env))
      if (!p) return []
      // Cible qui est un fichier (Read, mais aussi Grep ou Glob sur un fichier) : la règle vise
      // son dossier (« dossier/** » ; « fichier/** » ne couvrirait rien). Chemin introuvable :
      // un fichier pour Read et LSP, un dossier pour les outils de recherche.
      let dir = p
      try {
        if (!fs.statSync(p).isDirectory()) dir = path.dirname(p)
      } catch {
        if (sub.name === 'Read' || sub.name === 'LSP') dir = path.dirname(p)
      }
      return pairSuggestions(`Read(${dirPattern(dir)})`, `Oui, et autoriser la lecture de ${toPosix(dir)}`)
    }
    case 'edit': {
      if (!sub.target.paths.length || sub.target.paths.some((p) => isProtectedPath(p, env))) return []
      const outside = sub.target.paths.find((p) => !inWorkZone(p, env))
      if (outside) {
        const dir = path.dirname(outside)
        return pairSuggestions(`Edit(${dirPattern(dir)})`, `Oui, et autoriser les modifications dans ${toPosix(dir)}`)
      }
      return [{ label: 'Oui, et passer en mode Auto pour la session', mode: 'acceptEdits' }]
    }
    default: return []
  }
}

/**
 * Suggestions « Oui, et ne plus demander… » pour un appel soumis à l'utilisateur.
 * @returns {{ label: string, rule?: string, scope?: 'session'|'project', mode?: 'acceptEdits' }[]}
 */
function suggestRules({ tool, input = {}, target, ctx = {} } = {}) {
  return suggestionsFor(makeSubject({ tool, input, target, ctx }))
}

/**
 * Vrai si la règle couvre entièrement l'appel : pour une commande composée, CHAQUE
 * sous-commande doit correspondre (« Bash(npm test:*) » ne couvre pas « npm test && rm x »).
 */
function matchRule(rule, { tool, target, root, input = {}, cwd, dirs, dataDir } = {}) {
  const r = compiledRule(rule)
  if (!r) return false
  const name = currentToolName(typeof tool === 'string' ? tool : tool?.name)
  if (!ruleAppliesTo(r.tool, name)) return false
  if (r.c.type === 'all') return true
  const sub = makeSubject({ tool: name, input, target, ctx: { root, cwd, dirs, dataDir } })
  switch (r.c.type) {
    case 'exact': case 'prefix': case 'wildcard': return !!sub.analysis && commandCovered(r, sub)
    case 'path': return sub.target.paths.length > 0 && sub.target.paths.every((p) => pathRuleMatches(r.c, p, sub.env.root, false))
    case 'domain': return domainMatches(r.c, sub.target.domain)
    case 'agent': return agentMatches(r.c, input)
    default: return false
  }
}

// ─── Collecte des règles ─────────────────────────────────────────────────────

const REPO_SETTINGS_FILES = ['.hector/settings.json', '.hector/settings.local.json', '.claude/settings.json', '.claude/settings.local.json']

function readRepoDeny(file) {
  try {
    const st = fs.statSync(file)
    if (!st.isFile() || st.size > 1024 * 1024) return []
    const json = JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''))
    const list = json?.permissions?.deny
    return Array.isArray(list) ? list : []
  } catch {
    return []
  }
}

function projectEntry(map, root) {
  if (!map || typeof map !== 'object') return null
  let key
  try { key = normalizeInputPath(root) } catch { return null }
  if (map[key]) return map[key]
  const k = Object.keys(map).find((x) => {
    try { return samePath(normalizeInputPath(x), key) } catch { return false }
  })
  return k ? map[k] : null
}

/**
 * Règles effectives d'une session.
 * allow = réglages globaux + règles du projet (rangées dans les réglages) + règles de session ;
 * deny  = réglages globaux + deny du dépôt (.hector/settings*.json, compat .claude/settings*.json).
 * Les allow d'un dépôt sont IGNORÉS : un dépôt ne peut pas s'accorder de droits.
 */
function collectRules({ settings, root, sessionRules } = {}) {
  const code = settings?.code || {}
  const allowList = []
  const denyList = []
  const add = (list, rules) => {
    for (const r of Array.isArray(rules) ? rules : []) {
      if (typeof r !== 'string' || !compiledRule(r)) continue
      const s = r.trim()
      if (!list.includes(s)) list.push(s)
    }
  }
  add(allowList, code.permissions?.allow)
  add(denyList, code.permissions?.deny)
  if (root) {
    add(allowList, projectEntry(code.projectRules, root)?.allow)
    for (const f of REPO_SETTINGS_FILES) add(denyList, readRepoDeny(path.join(root, f)))
  }
  add(allowList, sessionRules)
  return { allow: allowList, deny: denyList }
}

// ─── Fichiers nommés par une commande ; commande vue par le mode Auto ────────

/**
 * Chemins nommés par une commande (n° 66) : mots littéraux (valeur d'une option « --db=x.db »
 * comprise, nom de la commande exclu) et cibles de redirection, résolus depuis le dossier de
 * l'instruction (« cd » littéraux suivis). Le moteur retient ceux qui n'existaient pas avant la
 * commande et existent après : des fichiers créés par la session, qu'elle peut supprimer dans un
 * tour d'orchestrateur. Le critère « absent avant, présent après » ne dépend pas de la justesse
 * de la résolution : un chemin mal résolu n'est simplement jamais retenu.
 */
function commandPaths(command, shell = 'bash', { cwd } = {}) {
  const a = analyzeCommand(command, shell === 'powershell' ? 'powershell' : 'bash')
  if (a.parseError || !cwd) return []
  const out = new Set()
  let base = cwd
  const add = (raw, from) => {
    const v = String(raw || '')
    if (!v || v.length > 500 || /[\n*?[\]{}$`]/.test(v) || /^[a-z][\w+.-]*:\/\//i.test(v)) return
    try { out.add(normalizeInputPath(v, { cwd: from })) } catch { /* chemin illisible */ }
  }
  const top = new Set(a.statements)
  for (const st of [...a.statements, ...a.nested]) {
    if (top.has(st) && isCdLike(st)) {
      const t = cdTarget(st)
      if (t) {
        try { base = normalizeInputPath(t, { cwd: base }) } catch { /* dossier inchangé */ }
      }
      continue
    }
    const u = unwrapStatement(st)
    const name = u ? st.info.length - u.words.length : 0
    st.info.forEach((w, i) => {
      if (i <= name || w.dynamic) return
      let v = w.value
      if (!w.quoted && v.startsWith('-')) {
        const eq = v.indexOf('=')
        if (eq < 0) return
        v = v.slice(eq + 1)
      }
      add(v, base)
    })
    for (const r of st.redirects) if (r.write && !r.dynamic) add(r.target, base)
    if (out.size >= 200) break
  }
  return [...out].slice(0, 200)
}

const PS_WRITE_CMDLETS = new Set(['set-content', 'add-content', 'out-file', 'tee-object'])

/**
 * Fichiers qu'une commande écrit par le shell (n° 67) : cibles de redirection, de tee, de
 * Set-Content / Add-Content / Out-File, résolues depuis le dossier de l'instruction. Sert au
 * constat « écrit par le shell au lieu de Write / Edit ».
 */
function shellWrittenFiles(command, shell = 'bash', { cwd } = {}) {
  const sh = shell === 'powershell' ? 'powershell' : 'bash'
  const a = analyzeCommand(command, sh)
  if (a.parseError || !cwd) return []
  const out = new Set()
  let base = cwd
  const add = (raw) => {
    const v = String(raw || '')
    if (!v || /[*?$`\n]/.test(v)) return
    try { out.add(normalizeInputPath(v, { cwd: base })) } catch { /* chemin illisible */ }
  }
  for (const st of a.statements) {
    if (isCdLike(st)) {
      const t = cdTarget(st)
      if (t) {
        try { base = normalizeInputPath(t, { cwd: base }) } catch { /* dossier inchangé */ }
      }
      continue
    }
    for (const r of st.redirects) if (r.write && !r.dynamic) add(r.target)
    const u = unwrapStatement(st)
    if (!u) continue
    if (u.name === 'tee' && sh === 'bash') u.args.filter((x) => !x.startsWith('-')).forEach(add)
    if (sh === 'powershell' && PS_WRITE_CMDLETS.has(u.name)) {
      const k = u.args.findIndex((x) => /^-(path|filepath|literalpath|lp)$/i.test(x))
      add(k >= 0 ? u.args[k + 1] : u.args.find((x) => !x.startsWith('-')))
    }
  }
  return [...out]
}

const REVIEW_BODY_LINES = 8

/**
 * Commande telle que le mode Auto la juge (n° 67) : le contenu d'un fichier écrit par un heredoc
 * (« cat > f <<'EOF' … EOF », « tee f <<EOF ») est abrégé à ses premières et dernières lignes —
 * des données, pas des actions ; le classifieur voit ainsi toutes les commandes, même celles qui
 * suivent un long fichier. Le corps d'un heredoc exécuté (« node - <<EOF ») et celui d'un
 * heredoc non protégé qui contient une substitution restent entiers.
 */
function reviewCommand(command, shell = 'bash') {
  const src = String(command ?? '')
  if (shell === 'powershell' || !src.includes('<<')) return src
  const a = analyzeCommand(src, 'bash')
  const cuts = []
  for (const st of a.statements) {
    const u = unwrapStatement(st)
    if (!u || (u.name !== 'cat' && u.name !== 'tee')) continue
    const target = u.name === 'tee' ? u.args.find((x) => !x.startsWith('-')) : st.redirects.find((x) => x.write)?.target
    if (!target) continue
    for (const r of st.redirects) {
      if (!r.heredoc || typeof r.bodyStart !== 'number' || !(r.bodyEnd > r.bodyStart)) continue
      if (!r.quotedDelim && /\$\(|`/.test(r.body || '')) continue
      const lines = String(r.body || '').split('\n')
      if (lines[lines.length - 1] === '') lines.pop()
      if (lines.length <= REVIEW_BODY_LINES) continue
      const hidden = lines.length - 5
      cuts.push({
        start: r.bodyStart,
        end: r.bodyEnd,
        text: `${lines.slice(0, 3).join('\n')}\n[… ${hidden} more lines of the content written to ${target} not shown (${r.body.length} characters in all) …]\n${lines.slice(-2).join('\n')}\n`,
      })
    }
  }
  if (!cuts.length) return src
  cuts.sort((x, y) => x.start - y.start)
  let out = ''
  let at = 0
  for (const c of cuts) {
    if (c.start < at) continue
    out += src.slice(at, c.start) + c.text
    at = c.end
  }
  return out + src.slice(at)
}

module.exports = {
  MODES,
  parseRule,
  formatRule,
  matchRule,
  classifyCommand,
  decide,
  suggestRules,
  collectRules,
  isProtectedPath,
  // outils internes exposés pour les tests et le moteur
  analyzeCommand,
  writesSomething,
  deletionDanger,
  commandPaths,
  shellWrittenFiles,
  reviewCommand,
}
