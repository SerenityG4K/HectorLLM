'use strict'

// Outils EnterWorktree / ExitWorktree de Hector Code (transposition de Claude Code) :
// la session entre dans un worktree git (`.hector/worktrees/<nom>`, branche `hector/<nom>`)
// qui devient sa racine de travail et son cwd (ctx.setWorktree, voir engine.js), puis en
// sort en le gardant ou en le supprimant. Les opérations git sont dans ../worktree.js.
//
// Permissions (tool.permission, appelé par permissions.decide après les règles de refus, le
// mode plan et le mode sans permissions) : créer un worktree ou entrer dans un worktree de
// `.hector/worktrees/` est autorisé d'office ; entrer ailleurs demande confirmation ; sortir
// en gardant est autorisé ; supprimer l'est aussi (l'outil refuse lui-même s'il reste du
// travail), sauf avec discard_changes quand du travail serait perdu (confirmation).
// `sub.env` (makeEnv) ne porte pas la racine du projet : target() et prepare() mémorisent ce
// qu'il faut (racine du projet, worktree actif, travail en jeu) par objet d'arguments —
// le moteur passe le même objet à target, prepare et decide.

const fs = require('node:fs')
const path = require('node:path')
const wt = require('../worktree')
const { normalizeInputPath, toPosix } = require('../paths')

const posix = (p) => (p ? toPosix(p) : p)
const hasText = (v) => typeof v === 'string' && v.trim() !== ''
const short = (sha) => (typeof sha === 'string' && sha ? sha.slice(0, 7) : 'unknown')
const clip = (s, max = 80) => (String(s).length > max ? `${String(s).slice(0, max - 1)}…` : String(s))

function isDirectory(p) {
  try { return !!p && fs.statSync(p).isDirectory() } catch { return false }
}

function safeResolve(p, cwd) {
  try { return normalizeInputPath(String(p), { cwd }) } catch { return null }
}

// --- Mémo par appel (target → prepare → permission) ---------------------------------------

const MEMO = new WeakMap()

function remember(input, data) {
  if (!input || typeof input !== 'object') return
  MEMO.set(input, { ...(MEMO.get(input) || {}), ...data })
}

function recall(input) {
  return input && typeof input === 'object' ? MEMO.get(input) || null : null
}

// --- Contexte ------------------------------------------------------------------------------

/** Worktree actif de la session (état relu en base si possible, sinon ctx.worktree). */
function activeWorktree(ctx) {
  let w = null
  if (typeof ctx?.sessionState === 'function') {
    try { w = ctx.sessionState()?.worktree ?? null } catch { w = ctx?.worktree ?? null }
  } else {
    w = ctx?.worktree ?? null
  }
  return w && typeof w === 'object' && hasText(w.path) ? w : null
}

/** Racine du projet de la session (jamais le worktree). */
function projectRootOf(ctx, active = activeWorktree(ctx)) {
  if (hasText(ctx?.projectRoot)) return safeResolve(ctx.projectRoot) || ctx.projectRoot
  if (active) return wt.projectRootFromPath(active.worktreePath || active.path)
  return safeResolve(ctx?.root || ctx?.cwd || process.cwd()) || process.cwd()
}

function worktreesDirOf(projectRoot) {
  try { return wt.worktreesDir(projectRoot) } catch { return path.join(String(projectRoot || ''), '.hector', 'worktrees') }
}

/** Commandes en arrière-plan qui tournent dans `dir` (elles verrouillent ses fichiers sous Windows). */
function runningShellsIn(ctx, dir) {
  const out = []
  const map = ctx?.shells?.shells
  if (!(map instanceof Map)) return out
  for (const rec of map.values()) {
    if (!rec || rec.status !== 'running' || !rec.cwd) continue
    if (wt.insideDir(rec.cwd, dir)) out.push({ id: rec.id, command: String(rec.command || '') })
  }
  return out
}

// --- Décisions -----------------------------------------------------------------------------

const allow = (reason) => ({ behavior: 'allow', reason })
const ask = (reason) => ({ behavior: 'ask', reason })

/** Travail perdu, en français (raison d'une demande d'autorisation). */
function lossFr(risk) {
  if (!risk) return 'travail non vérifié'
  const parts = []
  const n = risk.uncommitted?.length || 0
  if (n) parts.push(n > 1 ? `${n} modifications non validées` : '1 modification non validée')
  if (risk.commits) parts.push(risk.commits > 1 ? `${risk.commits} commits absents de la branche d’origine` : '1 commit absent de la branche d’origine')
  if (risk.commits === null || risk.error) parts.push('travail impossible à vérifier entièrement')
  return parts.join(', ') || 'aucun travail détecté'
}

// --- EnterWorktree -------------------------------------------------------------------------

const ENTER_DESCRIPTION = `Use this tool ONLY when the user explicitly asks to work in a worktree. It creates an isolated git worktree (a separate checkout of the repository on its own branch) and switches the session into it.

When to use:
- The user explicitly mentions a worktree ("start a worktree", "work in a worktree", "create a worktree", "use a worktree").
- The user asks to go back to an existing worktree: pass its path.

When NOT to use:
- The user asks to create or switch a branch: use git commands instead.
- The user asks to fix a bug or build a feature without mentioning worktrees: use the normal workflow.
- Never use this tool unless the user mentions a worktree.

Requirements:
- The project must be a git repository with at least one commit, and git must be installed.
- To create a worktree, the session must not already be in one (call ExitWorktree first).

Behavior:
- Without path: creates .hector/worktrees/<name> in the project, on a new branch hector/<name> starting from the current HEAD commit, and makes it the session's working directory and project root. Uncommitted changes of the original working tree are NOT copied into it.
- With path: enters an existing worktree of this repository (as listed by git worktree list). Inside a worktree session, only worktrees under .hector/worktrees/ can be entered.
- From then on, work with absolute paths inside the worktree; the original working tree is left untouched.
- Use ExitWorktree to leave it (keep it or remove it).

Parameters:
- name (optional): name of the new worktree (letters, digits, dots, dashes, underscores). A readable random name is generated if omitted.
- path (optional): path of an existing worktree to enter instead of creating one.`

/** Analyse et vérifie la demande (sans rien modifier) : { kind: 'create'|'enter'|'noop', … }. */
async function planEnter(input, ctx) {
  if (!wt.findGit()) throw new Error(wt.GIT_MISSING)
  const active = activeWorktree(ctx)
  const projectRoot = projectRootOf(ctx, active)
  const dir = worktreesDirOf(projectRoot)
  const signal = ctx?.signal || null

  if (!hasText(input.path)) {
    if (active) {
      throw new Error(`You are already working in the worktree ${posix(active.worktreePath || active.path)} (branch ${active.branch || 'detached HEAD'}). To create another worktree, first call ExitWorktree (action "keep" or "remove"), then EnterWorktree again. To switch to another existing worktree under ${posix(dir)}, pass its path.`)
    }
    const repo = await wt.repoInfo(projectRoot, { signal })
    const head = await wt.headCommit(projectRoot, { signal })
    if (!head) {
      throw new Error(`The repository at ${posix(repo.toplevel)} has no commit yet, and a worktree must start from a commit. Make a first commit (git add, then git commit), then call EnterWorktree again.`)
    }
    const chosen = await wt.chooseName({ root: projectRoot, name: input.name ?? null, onTaken: 'error', signal })
    return { kind: 'create', ...chosen }
  }

  const target = safeResolve(input.path, ctx?.cwd || projectRoot)
  if (!target) throw new Error(`The path "${input.path}" is not valid. Pass the absolute path of an existing worktree, or omit path to create a new worktree.`)
  if (active && !wt.isManagedPath(target, projectRoot)) {
    throw new Error(`You are in a worktree session: from here you can only switch to a worktree under ${posix(dir)}, and ${posix(target)} is not there. Call ExitWorktree first to return to the original working tree, then call EnterWorktree with this path.`)
  }
  const list = await wt.listWorktrees(projectRoot, { signal })
  const entry = wt.findWorktree(list, target)
  if (!entry) {
    const known = list.filter((w) => !w.bare).slice(0, 10).map((w) => `- ${posix(w.path)} (${w.branch ? `branch ${w.branch}` : 'detached HEAD'})`)
    const hint = wt.isManagedPath(target, projectRoot) && !fs.existsSync(target)
      ? ` To create it, call EnterWorktree with name: "${path.basename(target)}" and no path.`
      : ' To create a new worktree, call EnterWorktree without path (optionally with a name).'
    throw new Error(`${posix(target)} is not a worktree of this repository: path must be an existing worktree.${hint}\nWorktrees of this repository:\n${known.join('\n') || '(none)'}`)
  }
  if (entry.bare) throw new Error(`${posix(entry.path)} is the bare repository itself, not a working tree. Pass the path of a worktree that has checked-out files.`)
  if (entry.prunable || !isDirectory(entry.path)) {
    throw new Error(`The worktree ${posix(entry.path)} is registered but its folder is missing (git worktree prune forgets it). Create a new worktree with EnterWorktree (no path) instead.`)
  }
  const display = { path: entry.path, branch: entry.branch || null, created: false, base: entry.head ? short(entry.head) : null }
  if (active && wt.sameDir(entry.path, active.worktreePath || active.path)) {
    return { kind: 'noop', output: `You are already working in the worktree ${posix(entry.path)} (branch ${entry.branch || 'detached HEAD'}). Nothing changed: keep working there.`, display }
  }
  if (!active && wt.insideDir(projectRoot, entry.path)) {
    return { kind: 'noop', output: `${posix(entry.path)} is the session's own working tree: you are already working there. Nothing changed. To work in isolation, call EnterWorktree without path to create a new worktree.`, display }
  }
  const repo = await wt.repoInfo(projectRoot, { signal })
  const workdir = !wt.sameDir(target, entry.path) && isDirectory(target) ? target : wt.workdirIn(entry.path, repo.toplevel, projectRoot)
  // Base : point de divergence avec le dépôt principal (commits propres au worktree = travail en jeu).
  const mainHead = await wt.headCommit(projectRoot, { signal })
  const base = (await wt.mergeBase(entry.path, 'HEAD', mainHead, { signal })) || entry.head || null
  return { kind: 'enter', entry, workdir, base, managed: wt.isManagedPath(entry.path, projectRoot) }
}

function enterOutput(info, { plan, previous, projectRoot }) {
  const P = posix(info.worktreePath)
  const W = posix(info.path)
  const B = info.branch || 'a detached HEAD'
  const lines = []
  if (info.created) {
    lines.push(`Created a new git worktree at ${P} on branch ${B}, starting from commit ${short(info.base)}${info.baseBranch ? ` (HEAD of ${info.baseBranch})` : ''}.`)
    if (plan?.sanitized && plan.requested !== null && plan.requested !== undefined) {
      lines.push(`(The name "${plan.requested}" was changed to "${info.name}" to be a valid folder and branch name.)`)
    }
    lines.push('Uncommitted changes of the original working tree were not copied: the worktree contains the committed files only. Ignored files (node_modules, build output, .env…) are not there either: install dependencies in the worktree before building or testing.')
  } else {
    lines.push(`Entered the existing worktree at ${P} (${info.branch ? `branch ${info.branch}` : 'detached HEAD'}, HEAD ${short(plan?.entry?.head)}).`)
  }
  if (info.path !== info.worktreePath) lines.push(`Your working directory is ${W}: the equivalent of your project folder inside the worktree.`)
  if (previous) lines.push(`The previous worktree ${posix(previous.worktreePath || previous.path)}${previous.branch ? ` (branch ${previous.branch})` : ''} was left on disk unchanged.`)
  lines.push('')
  lines.push(`The session now works in this worktree: ${W} is your working directory and project root. Use absolute paths inside it for every file operation (for example ${W}/<file>), and run commands there; do not modify the original working tree at ${posix(projectRoot)}.`)
  if (info.branch) lines.push(`Commit your work on branch ${info.branch} as usual.`)
  lines.push('When the user wants to leave the worktree, call ExitWorktree: action "keep" leaves the worktree and its branch on disk; action "remove" deletes them (refused while there are uncommitted changes or unmerged commits, unless discard_changes is true).')
  return lines.join('\n')
}

const EnterWorktree = {
  name: 'EnterWorktree',
  label: 'Entrée dans un worktree',
  kind: 'worktree',
  readOnly: false,
  mainOnly: true,
  deferred: true,
  searchHint: 'create or enter an isolated git worktree (separate checkout on its own branch)',
  enabled: (env) => !env?.isSubagent,
  description: ENTER_DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      name: { type: 'string', description: 'Optional name for the new worktree (letters, digits, dots, dashes, underscores). A readable random name is generated if omitted.' },
      path: { type: 'string', description: 'Optional path of an EXISTING worktree of this repository to enter instead of creating a new one.' },
    },
    additionalProperties: false,
  },
  aliases: {
    worktree_name: 'name', worktreeName: 'name', branch: 'name', branch_name: 'name', branchName: 'name', title: 'name', label: 'name', slug: 'name',
    worktree_path: 'path', worktreePath: 'path', existing: 'path', existing_path: 'path', location: 'path',
  },
  normalize(args) {
    // « worktree » : un chemin s'il en a l'air, sinon un nom.
    if (args.worktree !== undefined && args.name === undefined && args.path === undefined) {
      const v = args.worktree
      if (typeof v === 'string' && (/[\\/]/.test(v) || /^[a-zA-Z]:/.test(v) || v.startsWith('~'))) args.path = v
      else args.name = v
      delete args.worktree
    }
    // Un « nom » qui est un chemin absolu désigne un worktree existant.
    if (typeof args.name === 'string' && args.path === undefined && (/^[a-zA-Z]:[\\/]/.test(args.name.trim()) || /^[\\/~]/.test(args.name.trim()))) {
      args.path = args.name
      delete args.name
    }
    for (const k of ['name', 'path']) {
      if (args[k] === null || args[k] === false || args[k] === undefined) delete args[k]
      else if (typeof args[k] === 'number') args[k] = String(args[k])
      if (typeof args[k] === 'string') {
        args[k] = args[k].trim()
        if (!args[k]) delete args[k]
      }
    }
    return args
  },
  target(input, ctx) {
    const active = activeWorktree(ctx)
    const projectRoot = projectRootOf(ctx, active)
    remember(input, { projectRoot, active, checked: true })
    if (hasText(input?.path)) {
      const p = safeResolve(input.path, ctx?.cwd || projectRoot)
      return { paths: p ? [p] : [] }
    }
    return { paths: [worktreesDirOf(projectRoot)] }
  },
  async prepare(input, ctx) {
    const plan = await planEnter(input, ctx)
    return { preview: null, state: plan }
  },
  permission(sub) {
    const input = sub?.input || {}
    if (!hasText(input.path)) return allow('Création d’un worktree git dans .hector/worktrees du projet.')
    const memo = recall(input) || {}
    const projectRoot = memo.projectRoot || wt.projectRootFromPath(sub?.env?.root)
    const target = sub?.target?.paths?.[0] || safeResolve(input.path, sub?.env?.cwd)
    if (target && projectRoot && wt.isManagedPath(target, projectRoot)) return allow('Entrée dans un worktree de .hector/worktrees du projet.')
    return ask(`Entrer dans le worktree ${posix(target || input.path)}, hors de .hector/worktrees : la session y travaillera et pourra y modifier des fichiers.`)
  },
  async execute(input, ctx, prepared) {
    if (ctx?.isSubagent) throw new Error('EnterWorktree is only available to the main agent. A subagent gets its own worktree through the Agent tool (isolation: "worktree").')
    if (typeof ctx?.setWorktree !== 'function') throw new Error('Worktrees are not available in this session.')
    // Plan de prepare() (vérifications faites avant la demande d'autorisation) ; refait s'il manque.
    const plan = prepared?.state?.kind ? prepared.state : await planEnter(input, ctx)
    if (plan.kind === 'noop') return { output: plan.output, display: plan.display }
    const active = activeWorktree(ctx)
    const projectRoot = projectRootOf(ctx, active)
    const signal = ctx.signal || null
    const originalCwd = active ? (active.originalCwd || projectRoot) : (ctx.cwd || projectRoot)
    let info
    if (plan.kind === 'create') {
      if (active) throw new Error(`You are already working in the worktree ${posix(active.worktreePath || active.path)}. Call ExitWorktree first.`)
      const made = await wt.createWorktree({ root: projectRoot, name: plan.name, onTaken: plan.generated ? 'suffix' : 'error', signal })
      info = {
        path: made.path, worktreePath: made.worktreePath, branch: made.branch, base: made.base, baseBranch: made.baseBranch || null,
        originalCwd, createdAt: Date.now(), created: true, name: made.name,
      }
    } else {
      // Le worktree a pu disparaître pendant la demande d'autorisation.
      const list = await wt.listWorktrees(projectRoot, { signal })
      const entry = wt.findWorktree(list, plan.entry.path)
      if (!entry || !wt.sameDir(entry.path, plan.entry.path) || !isDirectory(entry.path)) {
        throw new Error(`The worktree ${posix(plan.entry.path)} no longer exists. Create a new worktree with EnterWorktree (no path).`)
      }
      if (plan.managed) {
        try {
          const repo = await wt.repoInfo(projectRoot, { signal })
          wt.ensureExcluded({ commonDir: repo.commonDir, toplevel: repo.toplevel, root: projectRoot })
        } catch { /* exclusion facultative : le worktree fonctionne sans */ }
      }
      info = {
        path: isDirectory(plan.workdir) ? plan.workdir : entry.path, worktreePath: entry.path, branch: entry.branch || null, base: plan.base,
        originalCwd, createdAt: Date.now(), created: false, name: path.basename(entry.path),
      }
    }
    ctx.setWorktree(info)
    return {
      output: enterOutput(info, { plan, previous: active, projectRoot }),
      // base affichée (« depuis main ») : la branche de départ, sinon le commit abrégé ; l'état
      // de session garde le SHA complet (contrôle du travail en jeu).
      display: { path: info.worktreePath, branch: info.branch, created: info.created, base: info.baseBranch || (info.base ? short(info.base) : null) },
    }
  },
}

// --- ExitWorktree --------------------------------------------------------------------------

const EXIT_DESCRIPTION = `Exit the worktree session started with EnterWorktree and return the session to the directory it was in before.

Scope:
- It only acts on the worktree this session entered with EnterWorktree. If no worktree session is active, it does nothing and says so.
- It never deletes a worktree that Hector did not create (one entered by path outside .hector/worktrees/).

When to use:
- The user asks to leave or exit the worktree, to go back to the main working tree, or to finish or clean up the worktree.
- Do not call it on your own initiative: only when the user asks.

Parameters:
- action (required): "keep" or "remove".
  - "keep": leave the worktree directory and its branch on disk. Use it when there is work to preserve or the user wants to come back to it later.
  - "remove": delete the worktree directory and its branch. Use it for a clean exit when the work is merged or abandoned.
- discard_changes (optional, default false): only with "remove". If the worktree has uncommitted changes or commits that are not on the original branch, removal is REFUSED unless discard_changes is true. When the tool refuses and lists that work, ask the user before calling it again with discard_changes: true.

Afterwards the session works in the original working tree again (use paths there), and EnterWorktree can create a new worktree.`

const ACTION_SYNONYMS = {
  keep: 'keep', save: 'keep', preserve: 'keep', retain: 'keep', leave: 'keep', exit: 'keep', stay: 'keep', close: 'keep',
  remove: 'remove', delete: 'remove', rm: 'remove', destroy: 'remove', discard: 'remove', clean: 'remove', cleanup: 'remove', drop: 'remove', erase: 'remove', prune: 'remove',
}

const truthy = (v) => v === true || v === 'true' || v === 1

/** Dossier où revenir : le dossier d'origine s'il existe encore (et n'est pas dans le worktree). */
function returnDir(active, projectRoot, wtPath) {
  const o = active?.originalCwd
  if (hasText(o) && isDirectory(o) && !wt.insideDir(o, wtPath)) return safeResolve(o) || projectRoot
  return projectRoot
}

function refusalMessage({ wtPath, branch, risk, projectRoot }) {
  const merge = branch
    ? `merge branch ${branch} into the original branch (for example: git -C "${posix(projectRoot)}" merge ${branch})`
    : 'merge its commits into the original branch'
  return [
    `The worktree at ${posix(wtPath)} was NOT removed: it contains work that would be lost.`,
    wt.describeRisk(risk, branch),
    'Options:',
    `- Keep the work: commit it in the worktree, then ${merge}, and call ExitWorktree with action "remove" again. Or call ExitWorktree with action "keep" to leave the worktree and its branch on disk.`,
    '- Discard the work: ask the user first; only if they agree, call ExitWorktree with action "remove" and discard_changes: true.',
    'You are still working in the worktree.',
  ].join('\n')
}

function riskSummary(risk) {
  if (!risk) return ''
  const parts = []
  const n = risk.uncommitted?.length || 0
  if (n) parts.push(`${n} uncommitted change${n > 1 ? 's' : ''}`)
  if (risk.commits) parts.push(`${risk.commits} commit${risk.commits > 1 ? 's' : ''} not on the original branch`)
  return parts.join(' and ')
}

const ExitWorktree = {
  name: 'ExitWorktree',
  label: 'Sortie du worktree',
  kind: 'worktree',
  readOnly: false,
  mainOnly: true,
  deferred: true,
  searchHint: 'leave the git worktree session (keep or remove it) and return to the original directory',
  enabled: (env) => !env?.isSubagent,
  description: EXIT_DESCRIPTION,
  inputSchema: {
    type: 'object',
    properties: {
      action: { type: 'string', enum: ['keep', 'remove'], description: '"keep" leaves the worktree and its branch on disk; "remove" deletes them.' },
      discard_changes: { type: 'boolean', description: 'Only with action "remove": delete the worktree even if it has uncommitted changes or commits that are not on the original branch. Set it only after the user agreed to lose that work.' },
    },
    required: ['action'],
    additionalProperties: false,
  },
  aliases: {
    mode: 'action', operation: 'action', op: 'action', choice: 'action', what: 'action',
    discard: 'discard_changes', discardChanges: 'discard_changes', force: 'discard_changes', drop_changes: 'discard_changes', lose_changes: 'discard_changes', discard_work: 'discard_changes',
  },
  normalize(args) {
    // { remove: true } / { delete: true } / { keep: true } → action.
    if (args.action === undefined || args.action === null || args.action === '') {
      if (truthy(args.remove) || truthy(args.delete)) args.action = 'remove'
      else if (truthy(args.keep)) args.action = 'keep'
    }
    for (const k of ['remove', 'delete', 'keep']) if (typeof args[k] === 'boolean' || args[k] === 'true' || args[k] === 'false') delete args[k]
    if (typeof args.action === 'string') {
      const key = args.action.trim().toLowerCase().replace(/[^a-z]/g, '')
      if (ACTION_SYNONYMS[key]) args.action = ACTION_SYNONYMS[key]
    }
    // Sans action : on garde (aucune perte possible), sauf demande explicite d'abandon du travail.
    if (args.action === undefined || args.action === null || args.action === '') {
      args.action = truthy(args.discard_changes) || truthy(args.discard) || truthy(args.force) ? 'remove' : 'keep'
    }
    return args
  },
  target(input, ctx) {
    const active = activeWorktree(ctx)
    const projectRoot = projectRootOf(ctx, active)
    remember(input, { projectRoot, active, checked: true })
    return { paths: active ? [active.worktreePath || active.path] : [] }
  },
  async prepare(input, ctx) {
    const memo = recall(input)
    const active = memo?.checked ? memo.active : activeWorktree(ctx)
    let risk = null
    // Travail en jeu, pour décider de la confirmation d'une suppression avec abandon.
    if (active && input?.action === 'remove' && input.discard_changes === true) {
      try {
        risk = await wt.workAtRisk({ root: projectRootOf(ctx, active), path: active.worktreePath || active.path, base: active.base || null, branch: active.branch || null, signal: ctx?.signal || null })
      } catch (err) {
        if (ctx?.signal?.aborted) throw err
        risk = { uncommitted: [], commits: null, any: true, error: err.message }
      }
      remember(input, { risk })
    }
    return { preview: null, state: { risk } }
  },
  permission(sub) {
    const input = sub?.input || {}
    if (input.action !== 'remove') return allow('Sortie du worktree : il reste sur le disque avec sa branche.')
    if (input.discard_changes !== true) return allow('Suppression du worktree : l’outil la refuse s’il reste du travail non validé ou non fusionné.')
    const memo = recall(input)
    if (memo?.checked && !memo.active) return allow('Aucun worktree actif : rien ne sera supprimé.')
    const risk = memo?.risk || null
    if (risk && !risk.any) return allow('Suppression d’un worktree sans travail en jeu.')
    const a = memo?.active
    const where = a ? ` ${posix(a.worktreePath || a.path)}` : ''
    const branch = a?.branch ? ` et la branche ${a.branch}` : ''
    return ask(`Supprimer le worktree${where}${branch} en abandonnant son travail (${lossFr(risk)}).`)
  },
  async execute(input, ctx) {
    if (ctx?.isSubagent) throw new Error('ExitWorktree is only available to the main agent.')
    const action = input.action === 'remove' ? 'remove' : 'keep'
    const active = activeWorktree(ctx)
    if (!active) {
      return {
        output: `No worktree session is active, so nothing was changed. You are working in ${posix(ctx?.cwd || ctx?.root || '')}. (ExitWorktree only leaves a worktree entered with EnterWorktree in this session.)`,
        display: { path: null, branch: null, action, removed: false, returnedTo: null },
      }
    }
    if (typeof ctx.setWorktree !== 'function') throw new Error('Worktrees are not available in this session.')
    const projectRoot = projectRootOf(ctx, active)
    const wtPath = active.worktreePath || active.path
    const branch = active.branch || null
    const signal = ctx.signal || null
    const back = returnDir(active, projectRoot, wtPath)
    const backLine = `The session is back in the original working tree: your working directory is ${posix(back)}. Use paths there from now on; files in the worktree are no longer your working copy.`

    if (action === 'keep') {
      let risk = null
      try { risk = await wt.workAtRisk({ root: projectRoot, path: wtPath, base: active.base || null, branch, signal }) } catch (err) { if (signal?.aborted) throw err }
      ctx.setWorktree(null, { cwd: back })
      const lines = []
      if (risk?.missing) lines.push(`Exited the worktree. Its folder ${posix(wtPath)} no longer exists${branch ? `; branch ${branch} was left as it is` : ''}.`)
      else lines.push(`Exited the worktree. It was kept on disk at ${posix(wtPath)}${branch ? ` with its branch ${branch}` : ''}.`)
      const summary = riskSummary(risk)
      if (summary && !risk.missing) lines.push(`It still has ${summary}: that work exists only there.`)
      lines.push(backLine)
      if (!risk?.missing) {
        lines.push(branch
          ? `To use this work later: commit it in the worktree and merge branch ${branch} into the original branch, or enter the worktree again with EnterWorktree path: "${posix(wtPath)}".`
          : `To use this work later, enter the worktree again with EnterWorktree path: "${posix(wtPath)}".`)
      }
      return { output: lines.join('\n'), display: { path: wtPath, branch, action, removed: false, returnedTo: back } }
    }

    // --- remove
    const discard = input.discard_changes === true
    if (!active.created && !wt.isManagedPath(wtPath, projectRoot)) {
      throw new Error(`The worktree ${posix(wtPath)} was not created by Hector (it was entered by path, outside ${posix(worktreesDirOf(projectRoot))}), so ExitWorktree will not delete it. Call ExitWorktree with action "keep" to leave it; the user can delete it with git worktree remove.`)
    }
    const busy = runningShellsIn(ctx, wtPath)
    if (busy.length) {
      throw new Error(`Background commands are still running inside the worktree (${busy.map((b) => `${b.id}: ${clip(b.command)}`).join('; ')}); they keep its files in use. Stop them with TaskStop first, then call ExitWorktree again (or use action "keep"). You are still working in the worktree.`)
    }
    const res = await wt.removeWorktree({ root: projectRoot, path: wtPath, branch, base: active.base || null, discard, signal })
    if (res.refused) throw new Error(refusalMessage({ wtPath, branch, risk: res.risk, projectRoot }))
    if (!res.removed) {
      throw new Error(`Could not remove the worktree ${posix(wtPath)}: ${res.error || 'unknown error'}. You are still working in it. Close the programs that use its files (editor, terminal, running command), then call ExitWorktree again; or call ExitWorktree with action "keep".`)
    }
    ctx.setWorktree(null, { cwd: back })
    const lines = []
    lines.push(`Removed the worktree ${posix(wtPath)}${res.branchDeleted ? ` and deleted its branch ${branch}` : ''}.`)
    const lost = discard ? riskSummary(res.risk) : ''
    if (lost) lines.push(`Discarded ${lost}.`)
    if (branch && !res.branchDeleted) lines.push(`The branch ${branch} was kept${res.branchKept ? ` (${res.branchKept})` : ''}.`)
    lines.push(backLine)
    lines.push('Call EnterWorktree again if the user wants a new worktree.')
    return { output: lines.join('\n'), display: { path: wtPath, branch, action, removed: true, returnedTo: back } }
  },
}

module.exports = { tools: [EnterWorktree, ExitWorktree], EnterWorktree, ExitWorktree, activeWorktree, planEnter }
