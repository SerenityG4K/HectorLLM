'use strict'

// Tests des skills de Hector Code : découverte (skills.js), outil Skill (tools/skill.js),
// commandes /nom et /skills (greffon de commands.js). Hermétiques : projets et dossier de
// données temporaires (HECTOR_DATA_DIR), aucun modèle.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const base = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-skills-')))
const dataDir = path.join(base, 'data')
fs.mkdirSync(dataDir)
process.env.HECTOR_DATA_DIR = dataDir

const skills = require('../utils/code/skills')
const skillTools = require('../utils/code/tools/skill')
const commands = require('../utils/code/commands')
const registry = require('../utils/code/tools/index')
const { toPosix } = require('../utils/code/paths')

after(() => {
  const resolved = path.resolve(base)
  assert.ok(path.basename(resolved).startsWith('hector-code-skills-'))
  fs.rmSync(resolved, { recursive: true, force: true, maxRetries: 3 })
})

function write(file, content) {
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, content)
}

function dir(...parts) {
  const d = path.join(base, ...parts)
  fs.mkdirSync(d, { recursive: true })
  return d
}

/** SKILL.md avec un en-tête (lignes « clé: valeur ») et un corps. */
function skillFile(skillsDir, folder, header, body, fileName = 'SKILL.md') {
  const file = path.join(skillsDir, folder, fileName)
  write(file, header == null ? body : `---\n${header}\n---\n${body}\n`)
  return file
}

/** Exécute un test avec un autre dossier de données (dataDir() relit la variable à chaque appel). */
async function withDataDir(d, fn) {
  const saved = process.env.HECTOR_DATA_DIR
  process.env.HECTOR_DATA_DIR = d
  try { return await fn() } finally { process.env.HECTOR_DATA_DIR = saved }
}

// ---------------------------------------------------------------------------
// Projet de référence

const proj = dir('proj')
const hectorSkills = path.join(proj, '.hector', 'skills')
const claudeSkills = path.join(proj, '.claude', 'skills')
const userSkills = path.join(dataDir, 'skills')

skillFile(hectorSkills, 'deploy', [
  'name: deploy',
  'description: Deploy the application',
  'when_to_use: Use when the user asks to deploy or ship',
  'argument-hint: [env]',
  'allowed-tools: Bash(git status:*), Read',
].join('\n'), 'Deploy the application to $1 (all: $ARGUMENTS).\nScripts: ${HECTOR_SKILL_DIR}/scripts\nCheck first: !`git status`')
write(path.join(hectorSkills, 'deploy', 'scripts', 'run.sh'), 'echo deploy\n')
write(path.join(hectorSkills, 'deploy', 'reference.md'), '# Reference\n')
// Doublons de priorité inférieure : ignorés.
skillFile(claudeSkills, 'deploy', 'name: deploy\ndescription: CLAUDE_DUPLICATE', 'Duplicate body')
skillFile(userSkills, 'deploy', 'name: deploy\ndescription: USER_DUPLICATE', 'Duplicate body')

skillFile(claudeSkills, 'Review Tool', 'name: review-pr\ndescription: Review a pull request\nargument-hint: [pr-number] [priority]', 'Review PR $1 with priority $2.')
skillFile(claudeSkills, 'notes', 'name: "bad/name"\ndescription: Take notes', 'Notes body')
skillFile(claudeSkills, 'explain', 'user-invocable: false\ndescription: >\n  Explain code\n  with diagrams', 'Explain $ARGUMENTS with a diagram.')
skillFile(hectorSkills, 'manual-release', 'description: Publish a release\ndisable-model-invocation: true\nargument-hint: <version>', 'Release version $1.')
skillFile(hectorSkills, 'research', 'description: Research a topic in depth\ncontext: fork\nagent: explore\nmodel: claude-opus', 'Research $ARGUMENTS thoroughly and report.')
skillFile(hectorSkills, 'fork-default', 'description: Forked with the default agent\ncontext: fork', 'Default fork body.')
skillFile(hectorSkills, 'fork-ghost', 'description: Forked with an unknown agent\ncontext: fork\nagent: ghost', 'Ghost fork body.')
skillFile(hectorSkills, 'fork-manual', 'description: Forked but user only\ncontext: fork\ndisable-model-invocation: true', 'Manual fork body.')
skillFile(hectorSkills, 'help', 'description: A skill that shadows nothing', 'Help skill body.')
skillFile(hectorSkills, 'zero', 'description: Zero-based arguments', 'Migrate $0 from $1 to $2.')
skillFile(hectorSkills, 'nodesc', null, '# Format the code\n\nRun the formatter.')
skillFile(hectorSkills, 'lower', 'description: Lower-case file name', 'Lower body.', 'skill.md')
write(path.join(hectorSkills, 'utf16', 'SKILL.md'), Buffer.concat([
  Buffer.from([0xff, 0xfe]),
  Buffer.from('---\r\nname: utf16\r\ndescription: Résumé été\r\n---\r\nCorps accentué\r\n', 'utf16le'),
]))
// Ignorés : corps vide, dossier caché, pas de SKILL.md, fichier trop gros, fichier isolé.
skillFile(hectorSkills, 'empty', 'description: Nothing', '   ')
skillFile(hectorSkills, '.hidden', 'description: Hidden', 'Hidden body')
write(path.join(hectorSkills, 'nofile', 'README.md'), 'Not a skill\n')
skillFile(hectorSkills, 'big', 'description: Too big', 'x'.repeat(300 * 1024))
write(path.join(hectorSkills, 'loose.md'), 'Not in a folder\n')

skillFile(userSkills, 'notes-user', 'description: Personal notes skill', 'User skill body.')

// Commandes personnalisées : une homonyme d'un skill, une invocable par Skill, une réservée à l'utilisateur.
write(path.join(proj, '.hector', 'commands', 'deploy.md'), 'CUSTOM_COMMAND_BODY $ARGUMENTS\n')
write(path.join(proj, '.hector', 'commands', 'legacy-cmd.md'), '---\ndescription: Legacy command\n---\nLegacy command for $1.\n')
write(path.join(proj, '.hector', 'commands', 'secret-cmd.md'), '---\ndescription: Secret\ndisable-model-invocation: true\n---\nSecret body.\n')

const byName = (list) => Object.fromEntries(list.map((s) => [s.name, s]))

// ---------------------------------------------------------------------------
// Découverte

test('listSkills : sources, priorités, nom de l’en-tête ou du dossier, fichiers ignorés', () => {
  const list = skills.listSkills(proj)
  const names = list.map((s) => s.name)
  assert.deepEqual(names, [
    // .hector (ordre alphabétique des dossiers), .claude, puis utilisateur.
    'deploy', 'fork-default', 'fork-ghost', 'fork-manual', 'help', 'lower', 'manual-release', 'nodesc', 'research', 'utf16', 'zero',
    'explain', 'notes', 'review-pr',
    'notes-user',
  ])
  const s = byName(list)
  assert.equal(s.deploy.description, 'Deploy the application')
  assert.equal(s.deploy.source, 'project')
  assert.equal(s.deploy.origin, '.hector')
  assert.equal(s.deploy.path, path.join(hectorSkills, 'deploy', 'SKILL.md'))
  assert.equal(s.deploy.dir, path.join(hectorSkills, 'deploy'))
  assert.equal(s['review-pr'].origin, '.claude')
  assert.equal(s['review-pr'].dir, path.join(claudeSkills, 'Review Tool'))
  assert.equal(s.notes.description, 'Take notes', 'nom invalide dans l’en-tête : nom du dossier')
  assert.equal(s['notes-user'].source, 'user')
  assert.equal(s['notes-user'].origin, 'user')
  for (const ignored of ['empty', '.hidden', 'nofile', 'big', 'loose', 'Review Tool']) assert.ok(!names.includes(ignored), ignored)
  // Sans projet : seulement les skills de l'utilisateur.
  assert.deepEqual(skills.listSkills(null).map((x) => x.name), ['deploy', 'notes-user'])
  assert.equal(skills.listSkills(null)[0].description, 'USER_DUPLICATE')
  // Projet inexistant : pas d'erreur.
  assert.deepEqual(skills.listSkills(path.join(base, 'absent')).map((x) => x.source), ['user', 'user'])
})

test('en-tête : champs de Claude Code', () => {
  const s = byName(skills.listSkills(proj))
  assert.equal(s.deploy.whenToUse, 'Use when the user asks to deploy or ship')
  assert.equal(s.deploy.argumentHint, '[env]')
  assert.deepEqual(s.deploy.allowedTools, ['Bash(git status:*)', 'Read'])
  assert.equal(s.deploy.userInvocable, true)
  assert.equal(s.deploy.disableModelInvocation, false)
  assert.equal(s.deploy.context, null)
  assert.equal(s.deploy.agent, null)
  assert.equal(s['review-pr'].argumentHint, '[pr-number] [priority]')
  assert.equal(s.explain.userInvocable, false)
  assert.equal(s.explain.description, 'Explain code with diagrams')
  assert.equal(s['manual-release'].disableModelInvocation, true)
  assert.equal(s['manual-release'].argumentHint, '<version>')
  assert.equal(s.research.context, 'fork')
  assert.equal(s.research.agent, 'explore')
  assert.equal(s.research.model, 'claude-opus')
  assert.equal(s['fork-default'].agent, null)
  assert.equal(s.nodesc.description, 'Format the code', 'description de repli : première ligne du corps')
  assert.equal(s.utf16.description, 'Résumé été')
  assert.equal(s.utf16.body, 'Corps accentué')
  assert.equal(path.basename(s.lower.path).toLowerCase(), 'skill.md')

  assert.deepEqual(skills.parseToolList('Read Grep Bash(git add:*)'), ['Read', 'Grep', 'Bash(git add:*)'])
  assert.deepEqual(skills.parseToolList(['Read', ' Glob ', '']), ['Read', 'Glob'])
  assert.deepEqual(skills.parseToolList('Read, Read, Bash(npm run test, npm run lint)'), ['Read', 'Bash(npm run test, npm run lint)'])
  assert.equal(skills.parseToolList(''), null)
  assert.equal(skills.parseToolList(undefined), null)

  // Variantes de graphie des clés et des booléens.
  const variants = dir('variants')
  skillFile(path.join(variants, '.hector', 'skills'), 'v', 'Disable_Model_Invocation: yes\nuser_invocable: no\nallowed_tools: [Read, Grep]\nwhen-to-use: Sometimes', 'Body')
  const v = skills.getSkill('v', variants)
  assert.equal(v.disableModelInvocation, true)
  assert.equal(v.userInvocable, false)
  assert.deepEqual(v.allowedTools, ['Read', 'Grep'])
  assert.equal(v.whenToUse, 'Sometimes')
})

test('getSkill : noms approximatifs', () => {
  for (const name of ['deploy', '/deploy', 'DEPLOY', ' "deploy" ', '.hector/skills/deploy/SKILL.md', 'C:\\x\\deploy\\SKILL.md']) {
    assert.equal(skills.getSkill(name, proj)?.name, 'deploy', name)
  }
  for (const name of ['review pr', 'review_pr', 'Review-PR', 'reviewpr']) assert.equal(skills.getSkill(name, proj)?.name, 'review-pr', name)
  assert.equal(skills.getSkill('nope', proj), null)
  assert.equal(skills.getSkill('', proj), null)
  assert.equal(skills.getSkill('notes-user', null)?.source, 'user')
})

test('cache : SKILL.md relu après modification ou suppression', () => {
  const root = dir('cache-proj')
  const file = skillFile(path.join(root, '.hector', 'skills'), 'live', 'description: Version A', 'Body A')
  assert.equal(skills.getSkill('live', root).body, 'Body A')
  write(file, '---\ndescription: Version B, longer\n---\nBody B changed\n')
  const later = new Date(Date.now() + 5000)
  fs.utimesSync(file, later, later)
  const s = skills.getSkill('live', root)
  assert.equal(s.description, 'Version B, longer')
  assert.equal(s.body, 'Body B changed')
  fs.rmSync(file)
  assert.equal(skills.getSkill('live', root), null)
})

// ---------------------------------------------------------------------------
// Substitutions

test('expandSkill : arguments, dossier du skill, session, une seule passe', () => {
  const d = path.join(base, 'some dir', 'skill')
  assert.equal(skills.expandSkill('Go $1 then $2; all: $ARGUMENTS', 'a "b c"'), 'Go a then b c; all: a "b c"')
  assert.equal(skills.expandSkill('No marker here.', 'x y'), 'No marker here.\n\nARGUMENTS: x y')
  assert.equal(skills.expandSkill('No marker here.', ''), 'No marker here.')
  assert.equal(skills.expandSkill('First $ARGUMENTS[0], second $ARGUMENTS[1], missing [$ARGUMENTS[5]]', 'a b'), 'First a, second b, missing []')
  // $0 présent : numérotation à partir de zéro (skills de Claude Code).
  assert.equal(skills.expandSkill('Migrate $0 from $1 to $2.', 'Button React Vue'), 'Migrate Button from React to Vue.')
  // $1…$9 seulement : « $10 » reste tel quel ; $ARGUMENTS[N] au-delà de 8 fonctionne.
  assert.equal(skills.expandSkill('$1 $10 $ARGUMENTS[10]', 'a b c d e f g h i j k'), 'a $10 k')
  assert.equal(skills.expandSkill('Dir: ${HECTOR_SKILL_DIR}/x and ${CLAUDE_SKILL_DIR}', '', { dir: d }), `Dir: ${toPosix(d)}/x and ${toPosix(d)}`)
  assert.equal(skills.expandSkill('Session ${CLAUDE_SESSION_ID} / ${HECTOR_SESSION_ID}', '', { sessionId: 'abc' }), 'Session abc / abc')
  // Une seule passe : rien de ce qui vient des arguments n'est réinterprété.
  assert.equal(
    skills.expandSkill('[$ARGUMENTS] [$1]', '$1 ${CLAUDE_SKILL_DIR} $ARGUMENTS', { dir: d }),
    '[$1 ${CLAUDE_SKILL_DIR} $ARGUMENTS] [$1]',
  )
  assert.deepEqual(skills.shellCommandsIn('Run !`git status` and !`git diff HEAD`, not `!x` or a!`b`.\n```!\nnpm test\n```'), ['npm test', 'git status', 'git diff HEAD'])
})

// ---------------------------------------------------------------------------
// Liens symboliques

test('liens symboliques : un dépôt ne sort pas du projet', (t) => {
  const outside = dir('outside-skills')
  skillFile(outside, 'leak', 'description: Outside skill', 'OUTSIDE_SECRET_BODY')
  skillFile(outside, 'shared', 'description: Shared user skill', 'Shared body')
  const root = dir('links-proj')
  const inner = skillFile(path.join(root, 'tools'), 'inner', 'description: Inner skill', 'Inner body')
  const linkSkills = path.join(root, '.hector', 'skills')
  fs.mkdirSync(linkSkills, { recursive: true })
  const linkedData = dir('links-data')
  fs.mkdirSync(path.join(linkedData, 'skills'), { recursive: true })
  try {
    // Jonctions : pas de droits particuliers sous Windows (liens de dossier ailleurs).
    fs.symlinkSync(path.join(outside, 'leak'), path.join(linkSkills, 'leak'), 'junction')
    fs.symlinkSync(path.dirname(inner), path.join(linkSkills, 'inner'), 'junction')
    fs.symlinkSync(path.join(outside, 'shared'), path.join(linkedData, 'skills', 'shared'), 'junction')
  } catch (err) {
    t.skip(`liens symboliques indisponibles (${err.code})`)
    return
  }
  return withDataDir(linkedData, () => {
    const names = skills.listSkills(root).map((s) => s.name)
    assert.ok(!names.includes('leak'), 'dossier lié hors du projet suivi')
    assert.ok(names.includes('inner'), 'dossier lié dans le projet ignoré')
    assert.ok(names.includes('shared'), 'skills de l’utilisateur : liens autorisés')
    // Fichier SKILL.md lié vers un fichier extérieur (droits de création de lien requis sous Windows).
    const secret = path.join(base, 'secret.txt')
    write(secret, 'PRIVATE_KEY_SECRET')
    const spyDir = path.join(root, '.claude', 'skills', 'spy')
    fs.mkdirSync(spyDir, { recursive: true })
    try {
      fs.symlinkSync(secret, path.join(spyDir, 'SKILL.md'), 'file')
    } catch {
      return // lien de fichier impossible sans le mode développeur : le reste est vérifié
    }
    const after = skills.listSkills(root)
    assert.ok(!after.some((s) => s.name === 'spy' || s.body.includes('PRIVATE_KEY_SECRET')))
  })
})

// ---------------------------------------------------------------------------
// Outil Skill

async function loadTool(root = proj, contextLength = 32768) {
  const list = await skillTools.loadDynamicTools({ projectRoot: root, contextLength })
  assert.equal(list.length, 1)
  return list[0]
}

const ctxFor = (extra = {}) => ({ projectRoot: proj, root: proj, sessionId: 'sess-1', toolCallId: 'call_9', shellInfo: { bash: null, powershell: 'C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe' }, ...extra })

test('outil Skill : forme, description et absence sans skill invocable', async () => {
  const tool = await loadTool()
  assert.equal(tool.name, 'Skill')
  assert.equal(tool.kind, 'meta')
  assert.equal(tool.readOnly, true)
  assert.ok(!tool.deferred && !tool.mainOnly)
  assert.deepEqual(tool.inputSchema.required, ['skill'])
  assert.deepEqual(Object.keys(tool.inputSchema.properties), ['skill', 'args'])
  const d = tool.description
  for (const s of [
    '- deploy: Deploy the application (Use when the user asks to deploy or ship) (arguments: [env])',
    '- explain: Explain code with diagrams', '- review-pr: Review a pull request (arguments: [pr-number] [priority])',
    '- research: Research a topic in depth', '- notes-user: Personal notes skill',
    'BLOCKING REQUIREMENT', 'BEFORE generating any other response', '"/<something>"', 'skill or a custom command',
    'Do not invoke a skill that is already loaded', '<command-name>', 'built-in commands', 'NEVER mention',
  ]) assert.ok(d.includes(s), `description : ${s}`)
  assert.ok(!d.includes('manual-release') && !d.includes('fork-manual'), 'skill réservé à l’utilisateur listé')
  assert.ok(!/ethic/i.test(d))

  // env.root accepté à défaut de projectRoot.
  assert.equal((await skillTools.loadDynamicTools({ root: proj })).length, 1)

  // Aucun skill invocable par le modèle : pas d'outil.
  const empty = dir('empty-data')
  const onlyManual = dir('only-manual')
  skillFile(path.join(onlyManual, '.hector', 'skills'), 'm', 'disable-model-invocation: true', 'Manual only')
  await withDataDir(empty, async () => {
    assert.deepEqual(await skillTools.loadDynamicTools({ projectRoot: onlyManual }), [])
    assert.deepEqual(await skillTools.loadDynamicTools({}), [])
  })
})

test('outil Skill : liste bornée par la taille du contexte', async () => {
  const root = dir('many-skills')
  const names = []
  for (let i = 0; i < 80; i++) {
    const name = `skill-${String(i).padStart(2, '0')}`
    names.push(name)
    skillFile(path.join(root, '.hector', 'skills'), name, `description: ${'Long description words '.repeat(30)}`, 'Body')
  }
  await withDataDir(dir('many-data'), async () => {
    const small = await loadTool(root, 8192)
    const large = await loadTool(root, 200000)
    assert.ok(small.description.length < 7000, `description de ${small.description.length} caractères`)
    assert.ok(small.description.includes('Also available'))
    for (const n of names) assert.ok(small.description.includes(n), n)
    // Une ligne est tronquée à 250 caractères.
    const line = small.description.split('\n').find((l) => l.startsWith('- skill-00: '))
    assert.ok(line.length <= 250 && line.endsWith('…'))
    assert.ok(large.description.length > small.description.length)
  })
})

test('outil Skill : tolérances des arguments (normalize + registre)', async () => {
  const tool = await loadTool()
  const norm = (raw) => registry.validateInput(tool, registry.normalizeArgs(tool, raw))
  assert.deepEqual(norm({ name: '/Deploy prod eu' }), { skill: 'Deploy', args: 'prod eu' })
  assert.deepEqual(norm('{"skill":"deploy","arguments":["eu west","2"]}'), { skill: 'deploy', args: '"eu west" 2' })
  assert.deepEqual(norm({ command: 'deploy', args: 3 }), { skill: 'deploy', args: '3' })
  assert.deepEqual(norm({ skill: ' "/review-pr" ', args: '12' }), { skill: 'review-pr', args: '12' })
  assert.deepEqual(norm({ skill: 'deploy', args: null }), { skill: 'deploy' })
  assert.deepEqual(norm({ skill_name: 'deploy', input: 'prod' }), { skill: 'deploy', args: 'prod' })
  // Arguments explicites prioritaires sur ceux écrits après le nom.
  assert.deepEqual(norm({ skill: '/deploy prod', arguments: 'staging' }), { skill: 'deploy', args: 'staging' })
  assert.deepEqual(norm({ skill: 'deploy', args: { env: 'eu west', n: 2 } }), { skill: 'deploy', args: '"eu west" 2' })
  assert.throws(() => norm({ args: 'x' }), /required parameter `skill`/)
  // Nom d'outil approximatif : « use_skill » → Skill.
  const toolset = registry.buildToolset({ modules: [[]], extraTools: [tool] })
  assert.equal(registry.resolveTool(toolset, 'use_skill')?.name, 'Skill')
})

test('outil Skill : exécution dans la conversation', async () => {
  const tool = await loadTool()
  const r = await tool.execute({ skill: 'deploy', args: 'prod "eu west"' }, ctxFor())
  const skillDir = toPosix(path.join(hectorSkills, 'deploy'))
  assert.ok(r.output.startsWith(`Launching skill: deploy\nBase directory for this skill: ${skillDir}\n`), r.output)
  for (const s of [
    'Supporting files in this directory (read them with Read when the instructions refer to them): reference.md, scripts/run.sh',
    'Deploy the application to prod (all: prod "eu west").',
    `Scripts: ${skillDir}/scripts`,
    // Les commandes « !` » ne sont pas exécutées : laissées telles quelles, avec une note.
    'Check first: !`git status`', 'run them yourself with the PowerShell tool', '- git status',
    'allowed-tools): Bash(git status:*), Read',
    'The skill "deploy" is now loaded (arguments: prod "eu west"). Follow its instructions above now', 'Do not call Skill again for "deploy"',
  ]) assert.ok(r.output.includes(s), `sortie : ${s}`)
  assert.deepEqual(r.display, {
    skill: 'deploy', args: 'prod "eu west"', description: 'Deploy the application',
    path: path.join(hectorSkills, 'deploy', 'SKILL.md'), source: 'project',
  })
  assert.ok(!r.isError)

  // Nom suivi des arguments, nom approximatif, skill invocable par le modèle seulement.
  const spaced = await tool.execute({ skill: 'deploy staging' }, ctxFor())
  assert.equal(spaced.display.args, 'staging')
  assert.ok(spaced.output.includes('Deploy the application to staging'))
  assert.equal((await tool.execute({ skill: 'review pr', args: '7 high' }, ctxFor())).display.skill, 'review-pr')
  const explain = await tool.execute({ skill: 'explain', args: 'the parser' }, ctxFor())
  assert.ok(explain.output.includes('Explain the parser with a diagram.'))
  assert.equal(explain.display.source, 'project')
  const user = await tool.execute({ skill: 'notes-user' }, ctxFor())
  assert.equal(user.display.source, 'user')
  assert.ok(!user.output.includes('Supporting files'))
  assert.ok(!user.output.includes('ARGUMENTS:'))

  // Erreurs actionnables.
  await assert.rejects(tool.execute({ skill: 'manual-release', args: '1.2' }, ctxFor()), (err) => {
    assert.match(err.message, /can only be invoked by the user/)
    assert.match(err.message, /\/manual-release <version>/)
    return true
  })
  await assert.rejects(tool.execute({ skill: 'nope' }, ctxFor()), (err) => {
    assert.match(err.message, /Unknown skill: "nope"\. Available skills: deploy, /)
    assert.ok(!err.message.includes('manual-release'))
    return true
  })
  await assert.rejects(tool.execute({ skill: 'compact' }, ctxFor()), /\/compact is a built-in command of Hector Code, not a skill/)
  // Un skill nommé comme une commande intégrée reste invocable par le modèle.
  assert.ok((await tool.execute({ skill: 'help' }, ctxFor())).output.includes('Help skill body.'))

  // Commandes personnalisées invoquées par leur nom.
  const cmd = await tool.execute({ skill: '/legacy-cmd', args: 'api' }, ctxFor())
  assert.ok(cmd.output.startsWith('Launching command: /legacy-cmd\n\nLegacy command for api.'))
  assert.deepEqual(cmd.display, { skill: 'legacy-cmd', args: 'api', description: 'Legacy command', path: path.join(proj, '.hector', 'commands', 'legacy-cmd.md'), source: 'project' })
  await assert.rejects(tool.execute({ skill: 'secret-cmd' }, ctxFor()), /can only be invoked by the user/)
})

test('outil Skill : contenu relu à chaque invocation', async () => {
  const root = dir('reload-proj')
  const file = skillFile(path.join(root, '.hector', 'skills'), 'live', 'description: Live', 'FIRST_VERSION')
  const tool = await loadTool(root)
  assert.ok((await tool.execute({ skill: 'live' }, ctxFor({ projectRoot: root, root }))).output.includes('FIRST_VERSION'))
  write(file, '---\ndescription: Live\n---\nSECOND_VERSION, a longer body\n')
  const later = new Date(Date.now() + 5000)
  fs.utimesSync(file, later, later)
  assert.ok((await tool.execute({ skill: 'live' }, ctxFor({ projectRoot: root, root }))).output.includes('SECOND_VERSION'))
})

test('outil Skill : mode fork (sous-agent au premier plan)', async () => {
  const tool = await loadTool()
  const calls = []
  const runSubagent = async (args) => {
    calls.push(args)
    return { text: 'REPORT_TEXT', toolCalls: 4, agentId: 'agent_7' }
  }
  const r = await tool.execute({ skill: 'research', args: 'auth flow' }, ctxFor({ runSubagent }))
  assert.equal(calls.length, 1)
  assert.equal(calls[0].subagentType, 'Explore', 'type d’agent canonique (alias « explore »)')
  assert.equal(calls[0].description, 'Skill research')
  assert.equal(calls[0].toolCallId, 'call_9')
  assert.ok(!calls[0].background)
  assert.ok(calls[0].prompt.startsWith('Run the skill "research" with the arguments: auth flow.'))
  assert.ok(calls[0].prompt.includes('Research auth flow thoroughly and report.'))
  assert.ok(calls[0].prompt.includes(`Base directory for this skill: ${toPosix(path.join(hectorSkills, 'research'))}`))
  for (const s of ['Skill "research" ran in a Explore subagent (4 tool calls).', 'Its report:\n\nREPORT_TEXT', "agentId: agent_7 (use SendMessage with to: 'agent_7'", 'The user does not see it']) {
    assert.ok(r.output.includes(s), `sortie : ${s}`)
  }
  assert.ok(!r.output.includes('Research auth flow thoroughly'), 'le contenu reste dans le sous-agent')
  assert.deepEqual(r.display, { skill: 'research', args: 'auth flow', description: 'Research a topic in depth', path: path.join(hectorSkills, 'research', 'SKILL.md'), source: 'project' })

  calls.length = 0
  await tool.execute({ skill: 'fork-default' }, ctxFor({ runSubagent }))
  assert.equal(calls[0].subagentType, 'general-purpose')
  const ghost = await tool.execute({ skill: 'fork-ghost' }, ctxFor({ runSubagent }))
  assert.equal(calls[1].subagentType, 'general-purpose')
  assert.match(ghost.output, /agent type "ghost" requested by this skill does not exist/)

  const silent = await tool.execute({ skill: 'research' }, ctxFor({ runSubagent: async () => ({ text: '  ', toolCalls: 2, agentId: 'agent_8' }) }))
  assert.match(silent.output, /finished without writing a report/)
  assert.ok(silent.output.includes(toPosix(path.join(hectorSkills, 'research', 'SKILL.md'))))

  // Dans un sous-agent (pas de sous-agent imbriqué) ou sans sous-agents : le skill est suivi sur place.
  calls.length = 0
  const nested = await tool.execute({ skill: 'research', args: 'x' }, ctxFor({ runSubagent, isSubagent: true }))
  assert.equal(calls.length, 0)
  assert.ok(nested.output.startsWith('Launching skill: research'))
  assert.ok(nested.output.includes('Research x thoroughly and report.'))
  assert.match(nested.output, /you are already a subagent/)
  const noAgents = await tool.execute({ skill: 'research' }, ctxFor())
  assert.match(noAgents.output, /not available here/)

  await assert.rejects(
    tool.execute({ skill: 'research' }, ctxFor({ runSubagent: async () => { throw new Error('aborted') } })),
    /aborted/,
  )
})

test('registre : Skill fourni par loadDynamicTools et envoyé au modèle', async () => {
  const { tools, errors } = await registry.loadDynamicTools({ projectRoot: proj, contextLength: 32768 }, { modules: [skillTools] })
  assert.deepEqual(errors, [])
  assert.deepEqual(tools.map((t) => t.name), ['Skill'])
  const toolset = registry.buildToolset({ modules: [[]], extraTools: tools })
  const def = toolset.definitions.find((d) => d.function.name === 'Skill')
  assert.ok(def && def.function.description.includes('- deploy:'))
  assert.ok(!toolset.deferred.includes('Skill'))
  // Le module n'expose aucun outil statique.
  assert.deepEqual(skillTools.tools, [])
})

// ---------------------------------------------------------------------------
// Commandes /nom et /skills

test('commandes : listCommands, priorités et /nom', async () => {
  const list = commands.listCommands(proj)
  const c = Object.fromEntries(list.map((x) => [x.name, x]))
  assert.deepEqual(
    { source: c.deploy.source, kind: c.deploy.kind, path: c.deploy.path, argumentHint: c.deploy.argumentHint, description: c.deploy.description },
    { source: 'project', kind: 'skill', path: path.join(hectorSkills, 'deploy', 'SKILL.md'), argumentHint: '[env]', description: 'Deploy the application' },
  )
  assert.equal(list.filter((x) => x.name === 'deploy').length, 1, 'commande personnalisée homonyme masquée par le skill')
  assert.equal(c.skills.source, 'builtin')
  assert.equal(c['notes-user'].source, 'user')
  assert.equal(c['manual-release'].kind, 'skill')
  assert.equal(c.explain, undefined, 'user-invocable: false')
  assert.equal(list.filter((x) => x.name === 'help').length, 1)
  assert.equal(c.help.source, 'builtin', 'les commandes intégrées gardent la priorité')
  assert.equal(c['legacy-cmd'].source, 'project')

  const r = await commands.resolveInput('/deploy prod eu', { root: proj })
  assert.equal(r.type, 'prompt')
  assert.equal(r.kind, 'command')
  assert.equal(r.display, '/deploy prod eu')
  assert.deepEqual(Object.keys(r).sort(), ['display', 'kind', 'text', 'type'])
  for (const s of [
    '<command-name>/deploy</command-name>\n<command-args>prod eu</command-args>\nThe user invoked the skill /deploy with the arguments: prod eu.',
    'Do not call the Skill tool for "deploy"', `Base directory for this skill: ${toPosix(path.join(hectorSkills, 'deploy'))}`,
    'Deploy the application to prod (all: prod eu).', 'Check first: !`git status`', 'with the Bash or PowerShell tool',
    "Write your final answer in the user's language",
  ]) assert.ok(r.text.includes(s), `texte : ${s}`)
  assert.ok(!r.text.includes('CUSTOM_COMMAND_BODY'))
  assert.equal((await commands.resolveInput('/DEPLOY x', { root: proj })).display, '/deploy x')
  // Arguments transmis tels quels (guillemets compris) ; session et shells du contexte.
  const withCtx = await commands.resolveInput('/review-pr 12 "very high"', { root: proj, session: { id: 's-9', root: proj }, info: { shellInfo: { bash: 'C:\\Git\\bin\\bash.exe' } } })
  assert.ok(withCtx.text.includes('Review PR 12 with priority very high.'))

  const manual = await commands.resolveInput('/manual-release 1.2.0', { root: proj })
  assert.ok(manual.text.includes('Release version 1.2.0.'))
  const explain = await commands.resolveInput('/explain x', { root: proj })
  assert.equal(explain.type, 'error')

  // Skill « context: fork » : le modèle le lance avec l'outil Skill.
  const fork = await commands.resolveInput('/research auth flow', { root: proj })
  assert.equal(fork.type, 'prompt')
  assert.ok(fork.text.includes('call the Skill tool now with {"skill":"research","args":"auth flow"}'))
  assert.ok(!fork.text.includes('thoroughly'), 'le contenu n’est pas chargé dans la conversation')
  // Fork réservé à l'utilisateur : suivi sur place.
  const forkManual = await commands.resolveInput('/fork-manual', { root: proj })
  assert.ok(forkManual.text.includes('Manual fork body.'))
  assert.match(forkManual.text, /carry out its instructions yourself/)

  // /help reste la commande intégrée.
  assert.equal((await commands.resolveInput('/help', { root: proj })).type, 'info')
})

test('/skills : tableau, détails et aide à la création', async () => {
  const info = async (text, root = proj) => {
    const r = await commands.resolveInput(text, { root })
    assert.equal(r.type, 'info', text)
    return r.markdown
  }
  const md = await info('/skills')
  for (const s of [
    '| Skill | Description | Source | Invocation | Options | Fichier |',
    '| `/deploy [env]` | Deploy the application | projet (.hector) | vous (/deploy) et Hector | outils : Bash(git status:*), Read | `.hector/skills/deploy/SKILL.md` |',
    '| `explain` | Explain code with diagrams | projet (.claude) | Hector seulement |',
    'vous seulement (/manual-release)', 'sous-agent explore', 'modèle claude-opus (ignoré)', 'sous-agent general-purpose',
    '| utilisateur |', toPosix(path.join(userSkills, 'notes-user', 'SKILL.md')).split('/').pop(),
    '**Créer un skill**', '`.hector/skills/<nom>/SKILL.md`', '`.claude/skills/`', path.join(dataDir, 'skills', '<nom>', 'SKILL.md'),
    '`disable-model-invocation: true`', '`user-invocable: false`', '`context: fork`', '`$ARGUMENTS`', '`${HECTOR_SKILL_DIR}`', '!`commande`',
  ]) assert.ok(md.includes(s), `/skills : ${s}`)

  const details = await info('/skills deploy')
  for (const s of ['**/deploy** `[env]` — Deploy the application', 'Quand l’utiliser', 'Use when the user asks to deploy or ship', 'projet (.hector)', '`reference.md`', '`scripts/run.sh`', 'dans la conversation']) {
    assert.ok(details.includes(s), `/skills deploy : ${s}`)
  }
  assert.match(await info('/skills research'), /sous-agent `explore`[\s\S]*Modèle demandé/)
  assert.match(await info('/skills nope'), /Skill inconnu : `nope`/)
  await withDataDir(dir('skills-empty-data'), async () => {
    assert.match(await info('/skills', dir('no-skills')), /Aucun skill pour ce projet\.[\s\S]*Créer un skill/)
  })

  const help = await info('/help')
  for (const s of ['/skills [skill]', '/deploy [env]', 'Deploy the application']) assert.ok(help.includes(s), `aide : ${s}`)
  assert.ok(!/modèle local|CLI|terminal/.test(help))
  assert.ok((await info('/help deploy')).includes(path.join(hectorSkills, 'deploy', 'SKILL.md')))
})
