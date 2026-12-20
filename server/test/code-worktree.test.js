'use strict'

// Worktrees git de Hector Code : opérations (utils/code/worktree.js), outils EnterWorktree /
// ExitWorktree (utils/code/tools/worktree.js), décisions de permission, isolation des
// sous-agents (createAgentWorktree / finishAgentWorktree) et un tour complet du moteur.
// Dépôts git temporaires ; tests sautés si git est absent. Aucune configuration git de
// l'utilisateur n'est lue ni modifiée : configuration globale vide, système ignorée, hooks
// désactivés et identité de test, par variables d'environnement de ce processus.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { execFileSync } = require('node:child_process')

const base = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-worktree-')))
const dataDir = path.join(base, 'data')
fs.mkdirSync(dataDir)
process.env.HECTOR_DATA_DIR = dataDir
const emptyGlobal = path.join(base, 'gitconfig-empty')
fs.writeFileSync(emptyGlobal, '')
const hooksDir = path.join(base, 'no-hooks')
fs.mkdirSync(hooksDir)
Object.assign(process.env, {
  GIT_CONFIG_GLOBAL: emptyGlobal,
  GIT_CONFIG_NOSYSTEM: '1',
  GIT_CONFIG_COUNT: '5',
  GIT_CONFIG_KEY_0: 'core.hooksPath',
  GIT_CONFIG_VALUE_0: hooksDir,
  GIT_CONFIG_KEY_1: 'core.autocrlf',
  GIT_CONFIG_VALUE_1: 'false',
  GIT_CONFIG_KEY_2: 'commit.gpgsign',
  GIT_CONFIG_VALUE_2: 'false',
  // Pas de maintenance automatique détachée (fichiers ouverts pendant le nettoyage final).
  GIT_CONFIG_KEY_3: 'gc.auto',
  GIT_CONFIG_VALUE_3: '0',
  GIT_CONFIG_KEY_4: 'maintenance.auto',
  GIT_CONFIG_VALUE_4: 'false',
  GIT_AUTHOR_NAME: 'Hector Test',
  GIT_AUTHOR_EMAIL: 'test@example.invalid',
  GIT_COMMITTER_NAME: 'Hector Test',
  GIT_COMMITTER_EMAIL: 'test@example.invalid',
})

const wt = require('../utils/code/worktree')
const tools = require('../utils/code/tools/worktree')
const registry = require('../utils/code/tools')
const permissions = require('../utils/code/permissions')
const { getDb } = require('../utils/database')
const { defaults } = require('../models/setting')
const sessions = require('../models/codeSession')
const engine = require('../utils/code/engine')

const { EnterWorktree, ExitWorktree } = tools
const gitExe = wt.findGit()
const hasGit = (() => {
  if (!gitExe) return false
  try { execFileSync(gitExe, ['--version'], { stdio: 'ignore', windowsHide: true }); return true } catch { return false }
})()
const noGit = !hasGit && 'git absent'

after(() => {
  try { getDb().close() } catch { /* noop */ }
  const resolved = path.resolve(base)
  assert.equal(path.dirname(resolved).toLowerCase(), fs.realpathSync.native(os.tmpdir()).toLowerCase())
  fs.rmSync(resolved, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 })
})

// --- Outillage ---------------------------------------------------------------------------

function git(cwd, ...args) {
  return execFileSync(gitExe, args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true }).trim()
}

function write(file, content) {
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, content)
}

let repoSeq = 0
function makeRepo(files = { 'README.md': '# Démo\n', 'src/app.js': 'console.log(1)\n' }) {
  const dir = path.join(base, `repo-${++repoSeq}`)
  fs.mkdirSync(dir)
  git(dir, 'init', '-q', '-b', 'main')
  for (const [name, content] of Object.entries(files)) write(path.join(dir, name), content)
  git(dir, 'add', '-A')
  git(dir, 'commit', '-q', '-m', 'init')
  return dir
}

function branchExists(repo, branch) {
  try { git(repo, 'rev-parse', '--verify', '--quiet', `refs/heads/${branch}`); return true } catch { return false }
}

/** Faux ctx du moteur : état de session en mémoire, setWorktree comme engine.js. */
function fakeCtx(root, extra = {}) {
  const state = { worktree: null }
  const calls = []
  const ctx = {
    sessionId: 'test',
    projectRoot: root,
    root,
    cwd: root,
    dirs: [root],
    mode: 'default',
    dataDir,
    isSubagent: false,
    signal: undefined,
    get worktree() { return state.worktree },
    sessionState: () => ({ ...state }),
    setWorktree(info, opts = {}) {
      calls.push({ info, opts })
      state.worktree = info ? { ...info } : null
      if (info) {
        ctx.root = info.path
        ctx.dirs = [info.path]
        ctx.cwd = opts.cwd || info.path
      } else {
        ctx.root = root
        ctx.dirs = [root]
        ctx.cwd = opts.cwd && fs.existsSync(opts.cwd) ? opts.cwd : root
      }
    },
    ...extra,
  }
  return { ctx, state, calls }
}

/** Même enchaînement que le moteur : normalisation, validation, target, prepare, execute. */
async function call(tool, raw, ctx) {
  const args = registry.normalizeArgs(tool, raw)
  registry.validateInput(tool, args)
  const target = (tool.target ? tool.target(args, ctx) : null) || {}
  const prepared = (tool.prepare ? await tool.prepare(args, ctx) : null) || {}
  const result = await tool.execute(args, ctx, prepared)
  return { args, target, prepared, result }
}

/** Décision de permission pour un appel (target et prepare d'abord, comme le moteur). */
async function decideFor(tool, raw, ctx, { mode = 'default', rules = { allow: [], deny: [] } } = {}) {
  const args = registry.normalizeArgs(tool, raw)
  registry.validateInput(tool, args)
  const target = tool.target(args, ctx) || {}
  try { await tool.prepare(args, ctx) } catch { /* erreur d'outil : la décision reste calculable */ }
  return permissions.decide({ tool, input: args, target, ctx: { root: ctx.root, dirs: ctx.dirs, cwd: ctx.cwd, projectRoot: ctx.projectRoot, dataDir, mode }, rules })
}

const managed = (repo, name) => path.join(repo, '.hector', 'worktrees', name)
const fakeState = (ctx) => ctx.sessionState()
const fwd = (p) => p.replace(/\\/g, '/')

// --- Utilitaires purs ----------------------------------------------------------------------

test('sanitizeName, generateName, projectRootFromPath, excludePattern', () => {
  assert.equal(wt.sanitizeName('Ma Fonction !'), 'ma-fonction')
  assert.equal(wt.sanitizeName('Été 2026'), 'ete-2026')
  assert.equal(wt.sanitizeName('feature/login'), 'feature-login')
  assert.equal(wt.sanitizeName('..a..b..'), 'a.b')
  assert.equal(wt.sanitizeName('x.lock'), 'x')
  assert.equal(wt.sanitizeName('CON'), 'con-wt')
  assert.equal(wt.sanitizeName('   '), '')
  assert.equal(wt.sanitizeName('a'.repeat(100)).length, 48)
  for (const s of ['Ma Fonction !', 'x.lock', 'CON', 'a'.repeat(100)]) assert.equal(wt.sanitizeName(wt.sanitizeName(s)), wt.sanitizeName(s), 'idempotent')
  assert.match(wt.generateName(), /^[a-z]+-[a-z]+-[0-9a-f]{4}$/)
  const root = path.join(base, 'proj')
  assert.equal(wt.projectRootFromPath(path.join(root, '.hector', 'worktrees', 'x', 'src')), root)
  assert.equal(wt.projectRootFromPath(root), root)
  assert.equal(wt.isManagedPath(path.join(root, '.hector', 'worktrees', 'x'), root), true)
  assert.equal(wt.isManagedPath(path.join(root, '.hector', 'worktrees'), root), false)
  assert.equal(wt.isManagedPath(path.join(root, 'src'), root), false)
  assert.equal(wt.excludePattern(root, root), '/.hector/worktrees/')
  assert.equal(wt.excludePattern(root, path.join(root, 'server', 'a b')), '/server/a b/.hector/worktrees/')
  assert.equal(wt.excludePattern(root, path.join(root, '#x[1]')), '/\\#x\\[1\\]/.hector/worktrees/')
})

test('registre : outils différés du seul agent principal, kind worktree, non lecture seule', () => {
  const main = registry.buildToolset({})
  assert.ok(main.byName.EnterWorktree && main.byName.ExitWorktree)
  const sub = registry.buildToolset({ isSubagent: true })
  assert.equal(sub.byName.EnterWorktree, undefined)
  assert.equal(sub.byName.ExitWorktree, undefined)
  for (const t of [EnterWorktree, ExitWorktree]) {
    assert.equal(t.kind, 'worktree')
    assert.equal(t.readOnly, false)
    assert.equal(t.mainOnly, true)
    assert.equal(t.deferred, true)
    assert.ok(t.searchHint)
    assert.match(registry.searchTools(main.tools, 'worktree', 5).map((x) => x.name).join(','), new RegExp(t.name))
  }
  // Arguments approximatifs.
  assert.deepEqual(registry.normalizeArgs(ExitWorktree, { action: 'delete' }), { action: 'remove' })
  assert.deepEqual(registry.normalizeArgs(ExitWorktree, {}), { action: 'keep' })
  assert.deepEqual(registry.normalizeArgs(ExitWorktree, { remove: true }), { action: 'remove' })
  assert.deepEqual(registry.normalizeArgs(ExitWorktree, { discard: 'true' }), { action: 'remove', discard_changes: true })
  assert.deepEqual(registry.normalizeArgs(EnterWorktree, { worktree: 'feat' }), { name: 'feat' })
  assert.deepEqual(registry.normalizeArgs(EnterWorktree, { worktree: 'C:/x/y' }), { path: 'C:/x/y' })
  assert.deepEqual(registry.normalizeArgs(EnterWorktree, { branch: 'feature/login' }), { name: 'feature/login' })
  assert.deepEqual(registry.normalizeArgs(EnterWorktree, { directory: '../x' }), { path: '../x' })
  assert.deepEqual(registry.normalizeArgs(EnterWorktree, { name: '  ' }), {})
})

test('git absent : erreurs actionnables, nettoyage d’agent sans exception', async () => {
  wt.setGitExecutable(null)
  try {
    const { ctx } = fakeCtx(base)
    await assert.rejects(call(EnterWorktree, {}, ctx), /git is not installed or not on the PATH/)
    await assert.rejects(wt.createAgentWorktree({ root: base, id: 'agent_1' }), /git is not installed[\s\S]*without isolation/)
    const fin = await wt.finishAgentWorktree({ root: base, path: path.join(base, 'x'), branch: 'hector/agent-1', base: null })
    assert.equal(fin.kept, true)
    assert.match(fin.error, /git is not installed/)
    assert.equal(await wt.isGitRepo(base), false)
  } finally {
    wt.setGitExecutable(undefined)
  }
})

test('pas un dépôt git, dépôt sans commit', { skip: noGit }, async () => {
  const plain = path.join(base, 'plain')
  fs.mkdirSync(plain)
  assert.equal(await wt.isGitRepo(plain), false)
  await assert.rejects(call(EnterWorktree, {}, fakeCtx(plain).ctx), /is not inside a git repository/)
  const empty = path.join(base, 'empty-repo')
  fs.mkdirSync(empty)
  git(empty, 'init', '-q', '-b', 'main')
  assert.equal(await wt.isGitRepo(empty), true)
  await assert.rejects(call(EnterWorktree, { name: 'x' }, fakeCtx(empty).ctx), /has no commit yet[\s\S]*first commit/)
  assert.equal(fs.existsSync(managed(empty, 'x')), false)
})

test('EnterWorktree crée le worktree sur hector/<nom> depuis HEAD et exclut .hector/worktrees', { skip: noGit }, async () => {
  const repo = makeRepo()
  write(path.join(repo, 'dirty.txt'), 'non validé\n')
  const head = git(repo, 'rev-parse', 'HEAD')
  const { ctx, calls, state } = fakeCtx(repo)
  const { result } = await call(EnterWorktree, { name: 'Ma Fonction' }, ctx)
  const dir = managed(repo, 'ma-fonction')
  assert.deepEqual(result.display, { path: dir, branch: 'hector/ma-fonction', created: true, base: 'main' })
  assert.ok(fs.existsSync(path.join(dir, 'README.md')))
  assert.ok(fs.existsSync(path.join(dir, 'src', 'app.js')))
  assert.equal(fs.existsSync(path.join(dir, 'dirty.txt')), false, 'les modifications non validées ne sont pas copiées')
  assert.equal(git(dir, 'rev-parse', '--abbrev-ref', 'HEAD'), 'hector/ma-fonction')
  assert.equal(git(dir, 'rev-parse', 'HEAD'), head)
  // setWorktree : racine et cwd de la session.
  assert.equal(calls.length, 1)
  const info = calls[0].info
  assert.equal(info.path, dir)
  assert.equal(info.worktreePath, dir)
  assert.equal(info.branch, 'hector/ma-fonction')
  assert.equal(info.base, head)
  assert.equal(info.originalCwd, repo)
  assert.equal(info.created, true)
  assert.equal(typeof info.createdAt, 'number')
  assert.equal(ctx.cwd, dir)
  assert.equal(state.worktree.path, dir)
  // Sortie : chemin, branche, base, comment en sortir.
  assert.match(result.output, new RegExp(`Created a new git worktree at ${fwd(dir).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} on branch hector/ma-fonction, starting from commit ${head.slice(0, 7)} \\(HEAD of main\\)`))
  assert.match(result.output, /The name "Ma Fonction" was changed to "ma-fonction"/)
  assert.match(result.output, /absolute paths inside it/)
  assert.match(result.output, /ExitWorktree[\s\S]*"keep"[\s\S]*"remove"/)
  // Exclusion : le worktree n'apparaît pas comme fichier non suivi.
  const exclude = fs.readFileSync(path.join(repo, '.git', 'info', 'exclude'), 'utf8')
  assert.equal(exclude.split(/\r?\n/).filter((l) => l === '/.hector/worktrees/').length, 1)
  assert.deepEqual(git(repo, 'status', '--porcelain').split(/\r?\n/), ['?? dirty.txt'])
  const list = await wt.listWorktrees(repo)
  assert.equal(list.length, 2)
  assert.equal(list[0].main, true)
  assert.equal(list[0].branch, 'main')
  assert.ok(wt.sameDir(list[1].path, dir))
  assert.equal(list[1].branch, 'hector/ma-fonction')
})

test('nom pris, déjà dans un worktree, nom généré, exclusion idempotente', { skip: noGit }, async () => {
  const repo = makeRepo()
  const first = fakeCtx(repo)
  await call(EnterWorktree, { name: 'feat' }, first.ctx)
  // Même nom depuis une autre session : refus qui indique comment y entrer.
  await assert.rejects(call(EnterWorktree, { name: 'feat' }, fakeCtx(repo).ctx), (err) => {
    assert.match(err.message, /A worktree named "feat" already exists at/)
    assert.match(err.message, new RegExp(`path: "${fwd(managed(repo, 'feat')).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}"`))
    return true
  })
  // Session déjà dans un worktree : pas de création, pas de chemin hors de .hector/worktrees.
  await assert.rejects(call(EnterWorktree, {}, first.ctx), /already working in the worktree[\s\S]*ExitWorktree/)
  await assert.rejects(call(EnterWorktree, { path: repo }, first.ctx), /only switch to a worktree under/)
  // Branche restante d'un ancien worktree.
  git(repo, 'branch', 'hector/old')
  await assert.rejects(call(EnterWorktree, { name: 'old' }, fakeCtx(repo).ctx), /branch hector\/old already exists/)
  // Nom généré, lisible ; le motif d'exclusion n'est pas dupliqué.
  const gen = fakeCtx(repo)
  const { result } = await call(EnterWorktree, {}, gen.ctx)
  const name = path.basename(result.display.path)
  assert.match(name, /^[a-z]+-[a-z]+-[0-9a-f]{4}$/)
  assert.equal(result.display.branch, `hector/${name}`)
  const exclude = fs.readFileSync(path.join(repo, '.git', 'info', 'exclude'), 'utf8')
  assert.equal(exclude.split(/\r?\n/).filter((l) => l === '/.hector/worktrees/').length, 1)
  assert.equal(git(repo, 'status', '--porcelain'), '')
})

test('EnterWorktree par path, refus hors .hector/worktrees, décisions de permission', { skip: noGit }, async () => {
  const repo = makeRepo()
  const ext = path.join(base, `ext-${repoSeq}`)
  git(repo, 'worktree', 'add', '-q', '-b', 'ext', ext)
  const kept = managed(repo, 'kept')
  git(repo, 'worktree', 'add', '-q', '-b', 'hector/kept', kept)
  const { ctx } = fakeCtx(repo)

  // Permissions (après les règles de refus, le mode plan et le mode sans permissions).
  let d = await decideFor(EnterWorktree, {}, ctx)
  assert.equal(d.behavior, 'allow')
  d = await decideFor(EnterWorktree, { path: kept }, ctx)
  assert.equal(d.behavior, 'allow')
  d = await decideFor(EnterWorktree, { path: '.hector/worktrees/kept' }, ctx)
  assert.equal(d.behavior, 'allow', 'chemin relatif au cwd')
  d = await decideFor(EnterWorktree, { path: ext }, ctx)
  assert.equal(d.behavior, 'ask')
  assert.match(d.reason, /hors de \.hector\/worktrees/)
  d = await decideFor(EnterWorktree, {}, ctx, { mode: 'plan' })
  assert.equal(d.behavior, 'deny')
  d = await decideFor(EnterWorktree, { path: ext }, ctx, { mode: 'bypassPermissions' })
  assert.equal(d.behavior, 'allow')
  d = await decideFor(EnterWorktree, { path: ext }, ctx, { rules: { allow: ['EnterWorktree'], deny: [] } })
  assert.equal(d.behavior, 'allow')
  assert.match(d.reason, /EnterWorktree/)
  d = await decideFor(EnterWorktree, {}, ctx, { rules: { allow: [], deny: ['EnterWorktree'] } })
  assert.equal(d.behavior, 'deny')
  // Sans mémo de target (decide appelé seul) : la racine est déduite de ctx.root.
  const args = registry.normalizeArgs(EnterWorktree, { path: kept })
  d = permissions.decide({ tool: EnterWorktree, input: args, target: { paths: [kept] }, ctx: { root: repo, cwd: repo, dataDir }, rules: { allow: [], deny: [] } })
  assert.equal(d.behavior, 'allow')

  // Chemins qui ne sont pas des worktrees.
  await assert.rejects(call(EnterWorktree, { path: path.join(base, 'nowhere') }, ctx), (err) => {
    assert.match(err.message, /is not a worktree of this repository/)
    assert.match(err.message, /Worktrees of this repository:[\s\S]*branch ext/)
    return true
  })
  await assert.rejects(call(EnterWorktree, { path: managed(repo, 'ghost') }, ctx), /name: "ghost" and no path/)
  // Le working tree de la session elle-même : rien à faire.
  const same = await call(EnterWorktree, { path: repo }, ctx)
  assert.match(same.result.output, /already working there/)
  assert.equal(ctx.root, repo)

  // Entrée dans un worktree extérieur (created: false, base = point de divergence).
  const { result } = await call(EnterWorktree, { path: ext }, ctx)
  assert.deepEqual(result.display, { path: ext, branch: 'ext', created: false, base: git(repo, 'rev-parse', 'HEAD').slice(0, 7) })
  assert.equal(fakeState(ctx).worktree.base, git(repo, 'rev-parse', 'HEAD'), 'état : SHA complet du point de divergence')
  assert.match(result.output, /Entered the existing worktree/)
  assert.equal(ctx.cwd, ext)
  // Un worktree que Hector n'a pas créé n'est jamais supprimé ; keep revient au dossier d'origine.
  await assert.rejects(call(ExitWorktree, { action: 'remove' }, ctx), /was not created by Hector[\s\S]*action "keep"/)
  const out = await call(ExitWorktree, { action: 'keep' }, ctx)
  assert.deepEqual(out.result.display, { path: ext, branch: 'ext', action: 'keep', removed: false, returnedTo: repo })
  assert.ok(fs.existsSync(ext))
  assert.equal(ctx.cwd, repo)

  // Entrée par chemin relatif dans un worktree géré, puis bascule interdite vers l'extérieur.
  const r2 = await call(EnterWorktree, { path: '.hector/worktrees/kept' }, ctx)
  assert.equal(r2.result.display.path, kept)
  assert.equal(r2.result.display.created, false)
  await assert.rejects(call(EnterWorktree, { path: ext }, ctx), /only switch to a worktree under/)
  await call(ExitWorktree, { action: 'keep' }, ctx)
})

test('ExitWorktree : keep, remove sans et avec travail en jeu, discard_changes, branche fusionnée', { skip: noGit }, async () => {
  const repo = makeRepo()
  const { ctx, state } = fakeCtx(repo)

  // Aucun worktree actif : sans effet.
  const none = await call(ExitWorktree, { action: 'remove' }, ctx)
  assert.match(none.result.output, /No worktree session is active/)
  assert.deepEqual(none.result.display, { path: null, branch: null, action: 'remove', removed: false, returnedTo: null })
  assert.equal((await decideFor(ExitWorktree, { action: 'remove', discard_changes: true }, ctx)).behavior, 'allow')

  // keep : worktree et branche restent.
  await call(EnterWorktree, { name: 'a' }, ctx)
  const dirA = managed(repo, 'a')
  let d = await decideFor(ExitWorktree, { action: 'keep' }, ctx)
  assert.equal(d.behavior, 'allow')
  const kept = await call(ExitWorktree, { action: 'keep' }, ctx)
  assert.deepEqual(kept.result.display, { path: dirA, branch: 'hector/a', action: 'keep', removed: false, returnedTo: repo })
  assert.match(kept.result.output, /kept on disk[\s\S]*back in the original working tree/)
  assert.ok(fs.existsSync(dirA))
  assert.ok(branchExists(repo, 'hector/a'))
  assert.equal(state.worktree, null)
  assert.equal(ctx.cwd, repo)

  // remove propre (entrée par path dans .hector/worktrees) : dossier et branche supprimés.
  await call(EnterWorktree, { path: dirA }, ctx)
  assert.equal((await decideFor(ExitWorktree, { action: 'remove' }, ctx)).behavior, 'allow')
  const removed = await call(ExitWorktree, { action: 'remove' }, ctx)
  assert.deepEqual(removed.result.display, { path: dirA, branch: 'hector/a', action: 'remove', removed: true, returnedTo: repo })
  assert.match(removed.result.output, /Removed the worktree .* and deleted its branch hector\/a/)
  assert.equal(fs.existsSync(dirA), false)
  assert.equal(branchExists(repo, 'hector/a'), false)
  assert.equal((await wt.listWorktrees(repo)).length, 1)

  // Modifications non validées : refus détaillé, rien supprimé, la session reste dedans.
  await call(EnterWorktree, { name: 'b' }, ctx)
  const dirB = managed(repo, 'b')
  write(path.join(dirB, 'new.txt'), 'x\n')
  write(path.join(dirB, 'README.md'), '# Modifié\n')
  await assert.rejects(call(ExitWorktree, { action: 'remove' }, ctx), (err) => {
    assert.match(err.message, /was NOT removed/)
    assert.match(err.message, /2 uncommitted changes/)
    assert.match(err.message, /\?\? new\.txt/)
    assert.match(err.message, / M README\.md/)
    assert.match(err.message, /discard_changes: true/)
    assert.match(err.message, /merge hector\/b/)
    return true
  })
  assert.ok(fs.existsSync(dirB))
  assert.equal(state.worktree.path, dirB)
  d = await decideFor(ExitWorktree, { action: 'remove', discard_changes: true }, ctx)
  assert.equal(d.behavior, 'ask')
  assert.match(d.reason, /2 modifications non validées/)
  assert.match(d.reason, /hector\/b/)
  assert.equal((await decideFor(ExitWorktree, { action: 'remove', discard_changes: true }, ctx, { mode: 'plan' })).behavior, 'deny')
  assert.equal((await decideFor(ExitWorktree, { action: 'remove', discard_changes: true }, ctx, { rules: { allow: ['ExitWorktree'], deny: [] } })).behavior, 'allow')
  const discarded = await call(ExitWorktree, { action: 'remove', discard_changes: true }, ctx)
  assert.equal(discarded.result.display.removed, true)
  assert.match(discarded.result.output, /Discarded 2 uncommitted changes/)
  assert.equal(fs.existsSync(dirB), false)
  assert.equal(branchExists(repo, 'hector/b'), false)

  // Commit propre au worktree : refus ; une fois la branche fusionnée, suppression sans perte.
  await call(EnterWorktree, { name: 'c' }, ctx)
  const dirC = managed(repo, 'c')
  write(path.join(dirC, 'feature.js'), 'module.exports = 1\n')
  git(dirC, 'add', '-A')
  git(dirC, 'commit', '-q', '-m', 'feature')
  await assert.rejects(call(ExitWorktree, { action: 'remove' }, ctx), /1 commit on hector\/c that is not on the original branch/)
  d = await decideFor(ExitWorktree, { action: 'remove', discard_changes: true }, ctx)
  assert.equal(d.behavior, 'ask')
  assert.match(d.reason, /1 commit absent de la branche d’origine/)
  git(repo, 'merge', '-q', '--ff-only', 'hector/c')
  const merged = await call(ExitWorktree, { action: 'remove' }, ctx)
  assert.equal(merged.result.display.removed, true)
  assert.equal(branchExists(repo, 'hector/c'), false)
  assert.ok(fs.existsSync(path.join(repo, 'feature.js')), 'le travail fusionné est dans la branche d’origine')

  // Worktree propre : discard_changes n'a rien à perdre → autorisé d'office.
  await call(EnterWorktree, { name: 'd' }, ctx)
  d = await decideFor(ExitWorktree, { action: 'remove', discard_changes: true }, ctx)
  assert.equal(d.behavior, 'allow')
  await call(ExitWorktree, { action: 'remove', discard_changes: true }, ctx)

  // Commande en arrière-plan dans le worktree : arrêt demandé avant la suppression.
  await call(EnterWorktree, { name: 'e' }, ctx)
  const dirE = managed(repo, 'e')
  ctx.shells = { shells: new Map([['shell_1', { id: 'shell_1', status: 'running', cwd: path.join(dirE, 'src'), command: 'npm run dev' }]]) }
  await assert.rejects(call(ExitWorktree, { action: 'remove' }, ctx), /shell_1: npm run dev[\s\S]*TaskStop/)
  ctx.shells = null
  await call(ExitWorktree, { action: 'remove' }, ctx)
  assert.equal(fs.existsSync(dirE), false)
  // Le worktree principal n'est jamais supprimé.
  const main = await wt.removeWorktree({ root: repo, path: repo, discard: true })
  assert.equal(main.removed, false)
  assert.match(main.error, /main working tree/)
})

test('dossier d’origine disparu, worktree supprimé à la main', { skip: noGit }, async () => {
  const repo = makeRepo()
  const sub = path.join(repo, 'src')
  const { ctx } = fakeCtx(repo, { cwd: sub })
  await call(EnterWorktree, { name: 'gone' }, ctx)
  const dir = managed(repo, 'gone')
  // Le worktree disparaît (suppression hors de Hector) : keep sort proprement.
  fs.rmSync(dir, { recursive: true, force: true })
  const out = await call(ExitWorktree, { action: 'keep' }, ctx)
  assert.match(out.result.output, /no longer exists/)
  assert.equal(out.result.display.returnedTo, sub, 'retour au cwd d’origine')
  // remove d'un worktree disparu (aucun travail) : entrée oubliée et branche supprimée.
  await call(EnterWorktree, { name: 'gone2' }, ctx)
  fs.rmSync(managed(repo, 'gone2'), { recursive: true, force: true })
  fs.rmSync(sub, { recursive: true, force: true })
  const rm = await call(ExitWorktree, { action: 'remove' }, ctx)
  assert.equal(rm.result.display.removed, true)
  assert.equal(rm.result.display.returnedTo, repo, 'cwd d’origine supprimé : racine du projet')
  assert.equal(branchExists(repo, 'hector/gone2'), false)
  assert.ok(!(await wt.listWorktrees(repo)).some((w) => /gone2/.test(w.path)))
})

test('racine du projet dans un sous-dossier du dépôt', { skip: noGit }, async () => {
  const repo = makeRepo({ 'README.md': 'x\n', 'server/index.js': 'start()\n' })
  const project = path.join(repo, 'server')
  const { ctx, calls } = fakeCtx(project)
  const { result } = await call(EnterWorktree, { name: 'sub' }, ctx)
  const dir = path.join(project, '.hector', 'worktrees', 'sub')
  assert.equal(result.display.path, dir)
  assert.equal(calls[0].info.worktreePath, dir)
  assert.equal(calls[0].info.path, path.join(dir, 'server'), 'dossier de travail équivalent au projet')
  assert.ok(fs.existsSync(path.join(dir, 'server', 'index.js')))
  assert.match(result.output, /equivalent of your project folder/)
  const exclude = fs.readFileSync(path.join(repo, '.git', 'info', 'exclude'), 'utf8')
  assert.ok(exclude.split(/\r?\n/).includes('/server/.hector/worktrees/'))
  assert.equal(git(repo, 'status', '--porcelain'), '')
  const out = await call(ExitWorktree, { action: 'remove' }, ctx)
  assert.equal(out.result.display.removed, true)
  assert.equal(fs.existsSync(dir), false)
  assert.equal(ctx.cwd, project)
})

test('createAgentWorktree / finishAgentWorktree : supprimé sans changement, gardé sinon, jamais d’exception', { skip: noGit }, async () => {
  const repo = makeRepo()
  const head = git(repo, 'rev-parse', 'HEAD')
  const a = await wt.createAgentWorktree({ root: repo, id: 'agent_3' })
  assert.equal(a.path, managed(repo, 'agent-3'))
  assert.equal(a.branch, 'hector/agent-3')
  assert.equal(a.base, head)
  assert.equal(git(a.path, 'rev-parse', '--abbrev-ref', 'HEAD'), 'hector/agent-3')
  const fa = await wt.finishAgentWorktree({ root: repo, ...a })
  assert.equal(fa.changed, false)
  assert.equal(fa.kept, false)
  assert.equal(fa.path, a.path)
  assert.equal(fa.branch, a.branch)
  assert.equal(fs.existsSync(a.path), false)
  assert.equal(branchExists(repo, 'hector/agent-3'), false)

  // Même identifiant (autre session) : nom libre réutilisé, puis suffixe tant qu'il est pris.
  const b = await wt.createAgentWorktree({ root: repo, id: 'agent_3' })
  assert.equal(b.path, managed(repo, 'agent-3'))
  const c = await wt.createAgentWorktree({ root: repo, id: 'agent_3' })
  assert.match(path.basename(c.path), /^agent-3-[0-9a-f]{4}$/)
  assert.equal(c.branch, `hector/${path.basename(c.path)}`)

  // Fichier non validé → gardé ; commit → gardé.
  write(path.join(b.path, 'notes.md'), 'idée\n')
  const fb = await wt.finishAgentWorktree({ root: repo, ...b })
  assert.equal(fb.changed, true)
  assert.equal(fb.kept, true)
  assert.equal(fb.uncommitted, 1)
  assert.ok(fs.existsSync(b.path))
  write(path.join(c.path, 'lib.js'), 'x\n')
  git(c.path, 'add', '-A')
  git(c.path, 'commit', '-q', '-m', 'lib')
  const fc = await wt.finishAgentWorktree({ root: repo, ...c })
  assert.equal(fc.changed, true)
  assert.equal(fc.kept, true)
  assert.equal(fc.commits, 1)
  assert.ok(branchExists(repo, c.branch))

  // Créations concurrentes (agents en arrière-plan) : sérialisées, exclusion écrite une fois.
  const [x, y] = await Promise.all([wt.createAgentWorktree({ root: repo, id: 'agent_7' }), wt.createAgentWorktree({ root: repo, id: 'agent_8' })])
  assert.ok(fs.existsSync(x.path) && fs.existsSync(y.path))
  const exclude = fs.readFileSync(path.join(repo, '.git', 'info', 'exclude'), 'utf8')
  assert.equal(exclude.split(/\r?\n/).filter((l) => l === '/.hector/worktrees/').length, 1)
  const [fx, fy] = await Promise.all([wt.finishAgentWorktree({ root: repo, ...x }), wt.finishAgentWorktree({ root: repo, ...y })])
  assert.equal(fx.kept || fy.kept, false)

  // Session dans un worktree (EnterWorktree) : avec `from`, l'agent part de son HEAD.
  const session = await wt.createWorktree({ root: repo, name: 'session' })
  write(path.join(session.worktreePath, 'wip.js'), '1\n')
  git(session.worktreePath, 'add', '-A')
  git(session.worktreePath, 'commit', '-q', '-m', 'wip')
  const f1 = await wt.createAgentWorktree({ root: repo, id: 'agent_12', from: session.worktreePath })
  assert.equal(f1.base, git(session.worktreePath, 'rev-parse', 'HEAD'))
  assert.ok(fs.existsSync(path.join(f1.path, 'wip.js')))
  assert.equal((await wt.finishAgentWorktree({ root: repo, ...f1 })).kept, false, 'aucun changement par rapport à son départ')
  const f2 = await wt.createAgentWorktree({ root: repo, id: 'agent_13', from: makeRepo() })
  assert.equal(f2.base, head, '`from` d’un autre dépôt : ignoré')
  await wt.finishAgentWorktree({ root: repo, ...f2 })

  // Nettoyage raté ou entrées invalides : jamais d'exception.
  const bad = await wt.finishAgentWorktree({ root: path.join(base, 'missing-root'), path: path.join(base, 'missing-root', 'wt'), branch: 'hector/agent-9', base: head })
  assert.equal(bad.kept, true)
  assert.equal(typeof bad.error, 'string')
  const none = await wt.finishAgentWorktree({})
  assert.equal(none.kept, true)
  // Pas de dépôt : erreur actionnable pour l'outil Agent.
  const plain = path.join(base, 'plain-agent')
  fs.mkdirSync(plain)
  await assert.rejects(wt.createAgentWorktree({ root: plain, id: 'agent_1' }), /not inside a git repository[\s\S]*without isolation/)
})

test('workAtRisk et listWorktrees', { skip: noGit }, async () => {
  const repo = makeRepo()
  const info = await wt.createWorktree({ root: repo, name: 'risk' })
  let risk = await wt.workAtRisk({ root: repo, path: info.worktreePath, base: info.base, branch: info.branch })
  assert.deepEqual({ uncommitted: risk.uncommitted, commits: risk.commits, any: risk.any, missing: risk.missing }, { uncommitted: [], commits: 0, any: false, missing: false })
  write(path.join(info.worktreePath, 'a.txt'), 'a\n')
  risk = await wt.workAtRisk({ root: repo, path: info.worktreePath, base: info.base, branch: info.branch })
  assert.deepEqual(risk.uncommitted, ['?? a.txt'])
  assert.equal(risk.any, true)
  git(info.worktreePath, 'add', '-A')
  git(info.worktreePath, 'commit', '-q', '-m', 'a')
  risk = await wt.workAtRisk({ root: repo, path: info.worktreePath, base: info.base, branch: info.branch })
  assert.equal(risk.commits, 1)
  assert.match(wt.describeRisk(risk, info.branch), /1 commit on hector\/risk/)
  git(repo, 'worktree', 'lock', info.worktreePath)
  const list = await wt.listWorktrees(repo)
  assert.equal(list[1].locked, true)
  assert.equal(list[1].head, git(info.worktreePath, 'rev-parse', 'HEAD'))
  assert.ok(wt.sameDir(wt.findWorktree(list, path.join(info.worktreePath, 'src')).path, info.worktreePath), 'sous-dossier d’un worktree')
  assert.equal(wt.findWorktree(list, managed(repo, 'ghost')), null, '.hector/worktrees n’est pas le contenu du worktree principal')
  git(repo, 'worktree', 'unlock', info.worktreePath)
})

// --- Tour complet du moteur ----------------------------------------------------------------

function fakeProvider(script) {
  const calls = []
  let i = 0
  return {
    model: 'fake-model',
    baseUrl: 'http://fake.test/worktree',
    calls,
    async getContextLength() { return 65536 }, // 64k : le prompt de Code et les outils d'un petit modèle (≈ 30k jetons estimés depuis le 18 déc. 2026, textes repris de Claude Code) dépassent le seuil de compaction d'une fenêtre de 32k.
    async generateTitle() { return 'Titre' },
    async streamChat({ messages, tools = [], options, signal, onToken, onUsage }) {
      calls.push({ messages: JSON.parse(JSON.stringify(messages)), tools: tools.map((t) => t.function.name), options: { ...options } })
      const step = script[i++]
      if (!step) throw new Error('Scénario épuisé')
      const r = typeof step === 'function' ? await step({ messages, index: i - 1 }) : step
      const content = r.content || ''
      for (let k = 0; k < content.length; k += 7) {
        signal?.throwIfAborted()
        onToken(content.slice(k, k + 7))
      }
      if (onUsage) onUsage({ promptTokens: 100, completionTokens: 10, totalTokens: 110 })
      return { toolCalls: (r.calls || []).map((c) => ({ id: '', name: c.name, arguments: JSON.stringify(c.args ?? {}) })) }
    },
  }
}

let turnSeq = 0
async function turn({ sessionId, script, interact }) {
  const provider = fakeProvider(script)
  const events = []
  const n = ++turnSeq
  const result = await engine.runTurn({
    sessionId,
    provider,
    settings: defaults(),
    input: { userMessageId: `wu${n}`, assistantMessageId: `wa${n}`, text: 'Travaille dans un worktree.', display: 'Travaille dans un worktree.', kind: 'prompt', images: [] },
    emit: (e) => events.push(e),
    interact,
  })
  return { result, events, provider }
}

const toolResults = (call) => call.messages.filter((m) => m.role === 'tool').map((m) => (Array.isArray(m.content) ? m.content.map((p) => p.text || '').join('\n') : String(m.content)))

test('tour complet : EnterWorktree puis Write dans le worktree, isolation, ExitWorktree remove', { skip: noGit }, async () => {
  const repo = makeRepo()
  const sessionId = 'worktree-turn'
  sessions.createSession({ id: sessionId, root: repo, mode: 'acceptEdits', providerId: 'fake', model: 'fake-model' })
  const wtDir = managed(repo, 'feature-x')

  // Tour 1 : création (autorisée d'office) puis écriture relative au nouveau cwd.
  const asked1 = []
  const t1 = await turn({
    sessionId,
    interact: { permission: async (req) => { asked1.push(req); return { decision: 'allow' } } },
    script: [
      { calls: [{ name: 'EnterWorktree', args: { name: 'feature-x' } }] },
      { calls: [{ name: 'Write', args: { file_path: 'hello.txt', content: 'bonjour\n' } }] },
      { content: 'Worktree prêt.' },
    ],
  })
  assert.deepEqual(t1.result, { status: 'completed' })
  assert.deepEqual(asked1.map((r) => r.tool), [], 'création et écriture dans le worktree sans demande (acceptEdits)')
  assert.match(toolResults(t1.provider.calls[1]).at(-1), /Created a new git worktree at .*feature-x on branch hector\/feature-x/)
  assert.ok(fs.existsSync(path.join(wtDir, 'hello.txt')), 'fichier écrit dans le worktree')
  assert.equal(fs.existsSync(path.join(repo, 'hello.txt')), false, 'rien dans le working tree principal')
  let session = sessions.getSession(sessionId)
  assert.equal(session.state.worktree.path, wtDir)
  assert.equal(session.state.worktree.branch, 'hector/feature-x')
  assert.equal(session.cwd, wtDir)
  const wtEvent = t1.events.find((e) => e.type === 'worktree')
  assert.equal(wtEvent?.worktree?.path, wtDir)
  const end1 = t1.events.find((e) => e.type === 'tool_end' && e.display?.created === true)
  assert.deepEqual(end1.display, { path: wtDir, branch: 'hector/feature-x', created: true, base: 'main' })
  assert.equal(session.state.worktree.base, git(repo, 'rev-parse', 'HEAD'))
  assert.equal(session.state.worktree.originalCwd, repo)

  // Tour 2 : le worktree reste la racine ; écrire dans le projet d'origine demanderait une
  // autorisation : en mode Auto (n° 25), le classifieur la bloque et la question passe à
  // l'utilisateur (19 déc. 2026), qui refuse ; remove refusé (travail en jeu), puis remove avec
  // discard_changes, jugé par le classifieur, qui l'autorise sans demander.
  const asked2 = []
  const t2 = await turn({
    sessionId,
    interact: {
      permission: async (req) => {
        asked2.push(req)
        return req.tool === 'Write' ? { decision: 'deny', feedback: 'Reste dans le worktree.' } : { decision: 'allow' }
      },
    },
    script: [
      { calls: [{ name: 'Write', args: { file_path: 'second.txt', content: 'deux\n' } }] },
      { calls: [{ name: 'Write', args: { file_path: path.join(repo, 'outside.txt'), content: 'non\n' } }] },
      { content: '{"decision":"block","reason":"Reste dans le worktree."}' },
      { calls: [{ name: 'ExitWorktree', args: { action: 'remove' } }] },
      { calls: [{ name: 'ExitWorktree', args: { action: 'remove', discard_changes: true } }] },
      { content: '{"decision":"allow","reason":"Suppression demandée."}' },
      { content: 'Fini.' },
    ],
  })
  assert.deepEqual(t2.result, { status: 'completed' })
  assert.ok(fs.existsSync(path.join(wtDir, 'second.txt')) || !fs.existsSync(wtDir))
  assert.deepEqual(asked2.map((r) => r.tool), ['Write'], 'mode Auto : seul ce que le classifieur bloque arrive à l’utilisateur')
  assert.match(asked2[0].reason, /^Le mode Auto a bloqué cette action \(« Reste dans le worktree\. »\)/)
  assert.match(t2.provider.calls[2].messages[1].content, /Action to review:\nWrite [\s\S]*outside\.txt[\s\S]*Why it needs approval: Modification hors des dossiers de travail/)
  assert.match(t2.provider.calls[5].messages[1].content, /Why it needs approval: [^\n]*2 modifications non validées/)
  assert.equal(fs.existsSync(path.join(repo, 'outside.txt')), false)
  assert.match(toolResults(t2.provider.calls[3]).at(-1), /The user provided the following feedback: Reste dans le worktree\./)
  assert.match(toolResults(t2.provider.calls[4]).at(-1), /was NOT removed[\s\S]*2 uncommitted changes/)
  assert.match(toolResults(t2.provider.calls[6]).at(-1), /Removed the worktree[\s\S]*back in the original working tree/)
  assert.equal(fs.existsSync(wtDir), false)
  assert.equal(branchExists(repo, 'hector/feature-x'), false)
  session = sessions.getSession(sessionId)
  assert.equal(session.state.worktree ?? null, null)
  assert.equal(session.cwd, repo)
  assert.equal(t2.events.filter((e) => e.type === 'worktree').at(-1).worktree, null)
})
