'use strict'

// Outils de restitution (tools/notify.js) : PushNotification, SendUserFile, ReportFindings ;
// prompts de /review et /security-review (fin par ReportFindings, outil préchargé). Appels
// passés par le registre comme le fait le moteur, puis tours complets du moteur avec un faux
// fournisseur scénarisé (aucun réseau).

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-notify-'))
process.env.HECTOR_DATA_DIR = testDir
const { getDb } = require('../utils/database')
const { defaults } = require('../models/setting')
const sessions = require('../models/codeSession')
const engine = require('../utils/code/engine')
const registry = require('../utils/code/tools')
const commands = require('../utils/code/commands')
const notify = require('../utils/code/tools/notify')

const projects = []

after(() => {
  try { getDb().close() } catch { /* noop */ }
  for (const dir of [testDir, ...projects]) {
    const resolved = path.resolve(dir)
    assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
    fs.rmSync(resolved, { recursive: true, force: true })
  }
})

// --- Outillage ---------------------------------------------------------------------------

const NO_SHELL = { bash: null, powershell: null }
const toolset = registry.buildToolset({ settings: { code: {} }, shellInfo: NO_SHELL })

function project(files = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-notify-proj-'))
  projects.push(dir)
  for (const [name, content] of Object.entries(files)) {
    const p = path.join(dir, name)
    if (name.endsWith('/')) fs.mkdirSync(p, { recursive: true })
    else {
      fs.mkdirSync(path.dirname(p), { recursive: true })
      fs.writeFileSync(p, content)
    }
  }
  return dir
}

const norm = (name, args) => {
  const tool = toolset.byName[name]
  return registry.validateInput(tool, registry.normalizeArgs(tool, args))
}

async function call(name, args, ctx = {}) {
  const tool = registry.resolveTool(toolset, name)
  assert.ok(tool, `outil ${name} introuvable`)
  return tool.execute(norm(tool.name, args), ctx)
}

// --- Registre ----------------------------------------------------------------------------

test('registre : outils différés, PushNotification réservé au tour principal et désactivable', () => {
  const names = ['PushNotification', 'SendUserFile', 'ReportFindings']
  const always = registry.buildToolset({ settings: { code: {} }, shellInfo: NO_SHELL, toolSearch: 'always' })
  for (const n of names) {
    assert.ok(always.byName[n], `${n} présent`)
    assert.ok(always.deferred.includes(n), `${n} différé`)
    assert.ok(!always.definitions.some((d) => d.function.name === n), `${n} absent des définitions tant qu’il n’est pas chargé`)
    assert.equal(always.byName[n].kind, 'meta')
    assert.equal(always.byName[n].readOnly, true)
  }
  assert.match(always.byName.ToolSearch.description, /- PushNotification: desktop notification/)
  assert.deepEqual(registry.searchTools(always.tools, 'review findings').map((t) => t.name)[0], 'ReportFindings')
  const loaded = registry.buildToolset({ settings: { code: {} }, shellInfo: NO_SHELL, toolSearch: 'always', loaded: ['ReportFindings'] })
  assert.ok(loaded.definitions.some((d) => d.function.name === 'ReportFindings'), 'chargé : envoyé au modèle')

  const off = registry.buildToolset({ settings: { code: { pushNotifications: false } }, shellInfo: NO_SHELL })
  assert.ok(!off.byName.PushNotification, 'réglage pushNotifications: false')
  assert.ok(off.byName.SendUserFile && off.byName.ReportFindings)
  const sub = registry.buildToolset({ settings: { code: {} }, shellInfo: NO_SHELL, isSubagent: true })
  assert.ok(!sub.byName.PushNotification, 'jamais donné aux sous-agents')
  assert.ok(sub.byName.SendUserFile && sub.byName.ReportFindings)

  for (const [alias, name] of [['notify', 'PushNotification'], ['send_file', 'SendUserFile'], ['report_findings', 'ReportFindings']]) {
    assert.equal(registry.resolveTool(toolset, alias).name, name)
  }
})

// --- PushNotification --------------------------------------------------------------------

test('PushNotification : événement push, titre par défaut, texte borné, doublon récent non renvoyé', async () => {
  const events = []
  const ctx = { sessionId: 'push-1', emit: (e) => events.push(e) }
  const r = await call('PushNotification', { message: 'Build corrigé : les 42 tests passent' }, ctx)
  assert.deepEqual(events, [{ type: 'push', title: 'Hector Code', message: 'Build corrigé : les 42 tests passent' }])
  assert.deepEqual(r.display, { title: 'Hector Code', message: 'Build corrigé : les 42 tests passent', delivered: true })
  assert.equal(r.output, 'Desktop notification sent to the user: "Build corrigé : les 42 tests passent". Do not send another one for the same event; if your work is done, end your turn with your final report.')

  // Même notification juste après : pas envoyée une seconde fois.
  const again = await call('PushNotification', { message: 'Build corrigé : les 42 tests passent' }, ctx)
  assert.equal(events.length, 1)
  assert.equal(again.display.delivered, false)
  assert.match(again.output, /^This exact notification was already sent less than 2 minutes ago: it was not sent again\./)
  // Autre session : envoyée.
  await call('PushNotification', { message: 'Build corrigé : les 42 tests passent' }, { sessionId: 'push-2', emit: (e) => events.push(e) })
  assert.equal(events.length, 2)

  // Tolérances : alias, espaces fusionnés, longueur bornée (200 / 80).
  assert.deepEqual(norm('PushNotification', { text: '  Fini\n\n  sans  erreur ', heading: '  Hector ' }), { message: 'Fini sans erreur', title: 'Hector' })
  const long = norm('PushNotification', { message: 'x'.repeat(500), title: 't'.repeat(200) })
  assert.equal(long.message.length, 200)
  assert.ok(long.message.endsWith('…'))
  assert.equal(long.title.length, 80)
  assert.deepEqual(norm('PushNotification', { message: 'ok', title: '   ' }), { message: 'ok' })
  assert.throws(() => norm('PushNotification', { title: 'x' }), /InputValidationError: PushNotification[\s\S]*required parameter `message` is missing/)
  const custom = await call('PushNotification', { message: 'Tâche planifiée terminée', title: 'Nuit' }, ctx)
  assert.deepEqual(events.at(-1), { type: 'push', title: 'Nuit', message: 'Tâche planifiée terminée' })
  assert.equal(custom.display.delivered, true)

  const nowhere = await call('PushNotification', { message: 'hors session' }, { sessionId: 'push-3' })
  assert.deepEqual(nowhere.display, { title: 'Hector Code', message: 'hors session', delivered: false })
  assert.match(nowhere.output, /could not be delivered in this session\. Tell the user in your reply instead\./)
})

// --- SendUserFile --------------------------------------------------------------------------

test('SendUserFile : chemins relatifs et absolus, dossiers, forme d’affichage, aucun contenu lu', async () => {
  const root = project({ 'out/rapport final.pdf': 'x'.repeat(2048), 'notes.txt': 'abc', 'dist/': '' })
  const ctx = { cwd: root, root }
  const r = await call('SendUserFile', { files: ['out/rapport final.pdf', path.join(root, 'notes.txt'), './dist', 'notes.txt'], caption: '  Le rapport et ses notes ' }, ctx)
  assert.deepEqual(r.display, {
    files: [
      { path: path.join(root, 'out', 'rapport final.pdf'), name: 'rapport final.pdf', size: 2048, isDir: false, exists: true },
      { path: path.join(root, 'notes.txt'), name: 'notes.txt', size: 3, isDir: false, exists: true },
      { path: path.join(root, 'dist'), name: 'dist', size: 0, isDir: true, exists: true },
    ],
    caption: 'Le rapport et ses notes',
  })
  const posix = (p) => p.replace(/\\/g, '/')
  assert.equal(r.output, [
    'Presented 3 files and folders to the user (a card in the transcript lets them open each one or show it in the file explorer):',
    `- ${posix(path.join(root, 'out', 'rapport final.pdf'))} (2 KB)`,
    `- ${posix(path.join(root, 'notes.txt'))} (3 B)`,
    `- ${posix(path.join(root, 'dist'))} (folder)`,
    'Do not paste the contents in your reply; say in one line what each one is.',
  ].join('\n'))

  // Un seul chemin en texte (jamais découpé sur une virgule), alias de clés, légende absente.
  fs.writeFileSync(path.join(root, 'a,b.txt'), 'z')
  const one = await call('SendUserFile', { path: 'a,b.txt' }, ctx)
  assert.deepEqual(one.display, { files: [{ path: path.join(root, 'a,b.txt'), name: 'a,b.txt', size: 1, isDir: false, exists: true }], caption: '' })
  assert.match(one.output, /^Presented a file to the user .* open it or show it in the file explorer\):\n- .*a,b\.txt \(1 B\)\nDo not paste the contents in your reply; say in one line what it is\.$/)
  assert.deepEqual(norm('SendUserFile', { file_paths: '["notes.txt", "dist"]', message: 'ok' }), { files: ['notes.txt', 'dist'], caption: 'ok' })
  assert.deepEqual(norm('SendUserFile', { files: [{ path: 'notes.txt' }, ' dist ', 'dist'] }), { files: ['notes.txt', 'dist'] })
  if (process.platform === 'win32') {
    // Chemin Git Bash (/c/Users/...) accepté.
    const msys = `/${root[0].toLowerCase()}${posix(root.slice(2))}/notes.txt`
    assert.equal((await call('SendUserFile', { files: [msys] }, ctx)).display.files[0].path, path.join(root, 'notes.txt'))
  }
})

test('SendUserFile : chemins absents → erreur actionnable, rien d’envoyé ; limites du schéma', async () => {
  const root = project({ 'ok.txt': 'ok' })
  const ctx = { cwd: root }
  await assert.rejects(call('SendUserFile', { files: ['ok.txt', 'absent.txt', path.join(root, 'nope', 'x.pdf')] }, ctx), (err) => {
    const posix = (p) => p.replace(/\\/g, '/')
    assert.equal(err.message, `These paths do not exist: ${posix(path.join(root, 'absent.txt'))} (from "absent.txt"), ${posix(path.join(root, 'nope', 'x.pdf'))} (relative paths are resolved from ${posix(root)}). Nothing was sent: check the paths with the shell (ls or Get-ChildItem), then call SendUserFile again with existing files only.`)
    return true
  })
  await assert.rejects(call('SendUserFile', { files: ['manque.txt'] }, ctx), /^Error: This path does not exist: /)
  assert.throws(() => norm('SendUserFile', { files: [] }), /InputValidationError: SendUserFile[\s\S]*`files` must contain at least 1 item/)
  assert.throws(() => norm('SendUserFile', { files: Array.from({ length: 21 }, (_, i) => `f${i}.txt`) }), /`files` must contain at most 20 items/)
  assert.throws(() => norm('SendUserFile', { caption: 'x' }), /required parameter `files` is missing/)
})

// --- ReportFindings --------------------------------------------------------------------------

test('ReportFindings : tri par gravité, doublons retirés, résumé compté et consigne', async () => {
  const findings = [
    { file: 'src/ui.js', line: 7, summary: 'Nom de variable trompeur.', failure_scenario: '', severity: 'nit', category: 'naming' },
    { file: 'src/api.js', line: 42, summary: 'Division par zéro quand la liste est vide.', failure_scenario: 'GET /stats sans données → 500.', severity: 'important', category: 'logic-error', short_summary: 'Division par zéro', verdict: 'CONFIRMED' },
    { file: 'src/db.js', line: 3, summary: 'Requête construite par concaténation.', failure_scenario: 'id = "1 OR 1=1".', severity: 'pre_existing', category: 'sql-injection', verdict: 'PLAUSIBLE' },
    { file: 'src/api.js', line: 50, summary: 'Erreur avalée.', failure_scenario: 'Échec réseau ignoré.' },
    { file: 'src/api.js', line: 42, summary: 'Division par zéro quand la liste est vide.', failure_scenario: 'doublon' },
  ]
  const r = await call('ReportFindings', { findings, level: 'High' })
  assert.deepEqual(r.display.findings.map((f) => `${f.file}:${f.line}`), ['src/api.js:42', 'src/api.js:50', 'src/db.js:3', 'src/ui.js:7'])
  assert.deepEqual(r.display.findings[0], findings[1], 'forme du contrat conservée')
  assert.deepEqual(r.display.findings[1], { file: 'src/api.js', line: 50, summary: 'Erreur avalée.', failure_scenario: 'Échec réseau ignoré.' }, 'champs facultatifs absents si non fournis')
  assert.equal(r.display.level, 'high')
  assert.equal(r.output, 'Findings reported: 4 (2 important, 1 pre-existing, 1 nit). The user sees them as a list. Now give the user a short summary in their language: your overall verdict and the most important findings, without repeating every detail.')

  const none = await call('ReportFindings', { findings: [] })
  assert.deepEqual(none.display, { findings: [] })
  assert.match(none.output, /^No findings reported: the user sees that the review found no issue\. Now give the user a short summary in their language/)
  assert.deepEqual((await call('ReportFindings', { issues: 'none' })).display, { findings: [] })
})

test('ReportFindings : tolérances (alias, fichier:ligne, gravité et verdict synonymes, catégorie kebab-case, correctif)', () => {
  const out = norm('ReportFindings', {
    issues: {
      path: '`src/a.js:42:7`', description: 'Null non vérifié', impact: 'Plante si user est absent', priority: 'High',
      type: 'Null Pointer', headline: 'x'.repeat(80), confidence: 'likely', recommendation: 'Tester user avant usage',
    },
  })
  assert.deepEqual(out, {
    findings: [{
      file: 'src/a.js', line: 42, summary: 'Null non vérifié. Fix: Tester user avant usage', failure_scenario: 'Plante si user est absent',
      severity: 'important', category: 'null-pointer', short_summary: `${'x'.repeat(59)}…`, verdict: 'PLAUSIBLE',
    }],
  })
  const many = norm('ReportFindings', {
    findings: [
      'src/b.js:10 — Boucle infinie si n < 0',
      { file: 'C:\\proj\\c.js', line: 'L12-14', summary: 'a', failure_scenario: 'b', severity: 'pre-existing', verdict: true, category: 'missingTest' },
      { file: 'd.js', summary: 'sans ligne', severity: 'minor', verdict: 0.95 },
      { file: 'e.js', lineNumber: 'n/a', message: 'ligne inconnue', status: 'verified', level: 'low' },
    ],
  })
  assert.deepEqual(many.findings, [
    { file: 'src/b.js', line: 10, summary: 'Boucle infinie si n < 0', failure_scenario: '' },
    { file: 'C:\\proj\\c.js', line: 12, summary: 'a', failure_scenario: 'b', severity: 'pre_existing', category: 'missing-test', verdict: 'CONFIRMED' },
    { file: 'd.js', line: 0, summary: 'sans ligne', failure_scenario: '', severity: 'nit', verdict: 'CONFIRMED' },
    { file: 'e.js', line: 0, summary: 'ligne inconnue', failure_scenario: '', severity: 'nit', verdict: 'CONFIRMED' },
  ])
  // Un seul constat envoyé à plat (sans tableau) : emballé ; « level » reste le niveau de la revue.
  assert.deepEqual(norm('ReportFindings', { file: 'f.js', line: 5, summary: 'à plat', severity: 'nit', level: 'Medium' }),
    { findings: [{ file: 'f.js', line: 5, summary: 'à plat', failure_scenario: '', severity: 'nit' }], level: 'medium' })
  // Idempotence de la normalisation d'un constat.
  const once = notify.normalizeFinding({ file: 'a.js:3', summary: 'x', fix: 'y' })
  assert.deepEqual(notify.normalizeFinding({ ...once }), once)
  // Erreurs actionnables.
  assert.throws(() => norm('ReportFindings', { findings: ['texte libre sans emplacement'] }), /InputValidationError: ReportFindings[\s\S]*required parameter `findings\[0\]\.file` is missing/)
  assert.throws(() => norm('ReportFindings', { findings: [{ file: 'a.js', line: 1, summary: 'x', severity: 'catastrophique' }] }), /`findings\[0\]\.severity` must be one of: "important", "pre_existing", "nit"/)
  assert.throws(() => norm('ReportFindings', { findings: Array.from({ length: 33 }, (_, i) => ({ file: 'a.js', line: i + 1, summary: `s${i}` })) }), /`findings` must contain at most 32 items/)
  assert.throws(() => norm('ReportFindings', {}), /required parameter `findings` is missing/)
  assert.equal(notify.formatSize(5 * 1024 * 1024), '5 MB')
  assert.equal(notify.formatSize(1536), '1.5 KB')
})

// --- /review et /security-review ----------------------------------------------------------

test('commandes : /review et /security-review préchargent ReportFindings et finissent par lui', async () => {
  const root = project()
  const review = await commands.resolveInput('/review 12', { root })
  assert.deepEqual(review.loadTools, ['ReportFindings'])
  assert.equal(review.kind, 'command')
  const sec = await commands.resolveInput('/security-review', { root })
  assert.deepEqual(sec.loadTools, ['ReportFindings'])
  assert.equal(sec.text, commands.SECURITY_REVIEW_PROMPT)
  const init = await commands.resolveInput('/init', { root })
  assert.equal('loadTools' in init, false, 'seulement les commandes qui en ont besoin')
  review.loadTools.push('X')
  assert.deepEqual((await commands.resolveInput('/review', { root })).loadTools, ['ReportFindings'], 'copie : la table des commandes reste intacte')

  for (const [name, text, deliverable] of [
    ['review', commands.REVIEW_PROMPT, '5. Write the review as your final answer'],
    ['security-review', commands.SECURITY_REVIEW_PROMPT, '5. Write the report as your final answer'],
  ]) {
    const step5 = text.slice(text.indexOf(deliverable))
    assert.match(step5, /call ReportFindings once with/, `${name} : appel de ReportFindings`)
    assert.match(step5, /most severe first/, `${name} : ordre de gravité`)
    assert.match(step5, /an empty list if there is none/, `${name} : liste vide`)
    assert.match(text, /short summary/, `${name} : résumé court`)
    assert.ok(text.includes("Write your final answer in the user's language"), `${name} : langue`)
    assert.ok(text.includes('Do not modify any files'), `${name} : lecture seule`)
    for (const field of ['failure_scenario', 'severity', 'category', 'verdict']) assert.ok(text.includes(field), `${name} : champ ${field}`)
    assert.ok(!text.slice(text.indexOf('Steps:\n')).includes('\n6. '), `${name} : cinq étapes au plus`)
  }
  assert.match(commands.SECURITY_REVIEW_PROMPT, /Never "nit"/)
  assert.match(commands.SECURITY_REVIEW_PROMPT, /If there are no findings, call ReportFindings with an empty list, write "No high-confidence vulnerabilities found in these changes\."/)
})

// --- Tours complets du moteur ------------------------------------------------------------------

function fakeProvider(script) {
  const calls = []
  let i = 0
  return {
    model: 'fake-model',
    baseUrl: 'http://fake.test/notify',
    calls,
    async getContextLength() { return 65536 }, // 64k : le prompt de Code et les outils d'un petit modèle (≈ 30k jetons estimés depuis le 18 déc. 2026, textes repris de Claude Code) dépassent le seuil de compaction d'une fenêtre de 32k.
    async generateTitle() { return 'Titre' },
    async streamChat({ messages, tools = [], onToken, onUsage }) {
      calls.push({ messages: JSON.parse(JSON.stringify(messages)), tools: tools.map((t) => t.function.name) })
      const step = script[i++]
      if (!step) throw new Error('Scénario épuisé')
      if (step.content) onToken(step.content)
      onUsage?.({ promptTokens: 100, completionTokens: 10, totalTokens: 110 })
      return { toolCalls: (step.calls || []).map((c) => ({ id: '', name: c.name, arguments: JSON.stringify(c.args) })) }
    },
  }
}

let turnSeq = 0
async function runTurn({ sessionId, root, provider, code = {}, input = {} }) {
  if (!sessions.getSession(sessionId)) sessions.createSession({ id: sessionId, root, mode: 'default', providerId: 'fake', model: 'fake-model' })
  const settings = defaults()
  settings.code = { ...settings.code, ...code }
  const events = []
  const n = ++turnSeq
  const result = await engine.runTurn({
    sessionId, provider, settings,
    input: { userMessageId: `u-notify-${n}`, assistantMessageId: `a-notify-${n}`, text: 'Fais le travail', display: 'Fais le travail', kind: 'prompt', images: [], ...input },
    emit: (e) => events.push(e),
    interact: {},
  })
  return { result, events }
}

test('moteur : /review précharge ReportFindings (différé), constats affichés ; PushNotification et SendUserFile en direct', async () => {
  const root = project({ 'rapport.md': '# Rapport\n' })
  const review = await commands.resolveInput('/review', { root })
  const provider = fakeProvider([
    { calls: [{ name: 'ReportFindings', args: { findings: [{ file: 'src/a.js', line: 3, summary: 'Bug', failure_scenario: 'Plante', severity: 'important' }] } }] },
    { content: 'Un problème important : `src/a.js:3`.' },
  ])
  const { result, events } = await runTurn({
    sessionId: 'notify-review', root, provider, code: { toolSearch: 'always' },
    input: { text: review.text, display: review.display, kind: review.kind, loadTools: review.loadTools },
  })
  assert.equal(result.status, 'completed', result.error)
  assert.ok(provider.calls[0].tools.includes('ReportFindings'), 'préchargé dès le premier appel')
  assert.ok(!provider.calls[0].tools.includes('PushNotification'), 'les autres outils différés restent différés')
  assert.deepEqual(sessions.getSession('notify-review').state.loadedTools, ['ReportFindings'])
  const end = events.find((e) => e.type === 'tool_end')
  assert.equal(end.status, 'success')
  assert.deepEqual(end.display, { findings: [{ file: 'src/a.js', line: 3, summary: 'Bug', failure_scenario: 'Plante', severity: 'important' }] })
  assert.match(provider.calls[1].messages.filter((m) => m.role === 'tool').at(-1).content, /^Findings reported: 1 \(1 important\)\./)

  // Outils différés appelés directement (sans ToolSearch) : exécutés quand même.
  const provider2 = fakeProvider([
    { calls: [
      { name: 'SendUserFile', args: { files: ['rapport.md'], caption: 'Le rapport' } },
      { name: 'PushNotification', args: { message: 'Rapport prêt' } },
    ] },
    { content: 'Voici le rapport.' },
  ])
  const second = await runTurn({ sessionId: 'notify-direct', root, provider: provider2, code: { toolSearch: 'always' } })
  assert.equal(second.result.status, 'completed', second.result.error)
  assert.deepEqual(second.events.filter((e) => e.type === 'push'), [{ type: 'push', title: 'Hector Code', message: 'Rapport prêt' }])
  const ends = second.events.filter((e) => e.type === 'tool_end')
  assert.deepEqual(ends.map((e) => e.status), ['success', 'success'])
  assert.deepEqual(ends[0].display, { files: [{ path: path.join(root, 'rapport.md'), name: 'rapport.md', size: 10, isDir: false, exists: true }], caption: 'Le rapport' })
  assert.deepEqual(ends[1].display, { title: 'Hector Code', message: 'Rapport prêt', delivered: true })

  // Notifications désactivées : l'outil n'existe pas, l'appel échoue proprement.
  const provider3 = fakeProvider([{ calls: [{ name: 'PushNotification', args: { message: 'x' } }] }, { content: 'ok' }])
  const third = await runTurn({ sessionId: 'notify-off', root, provider: provider3, code: { pushNotifications: false } })
  assert.equal(third.result.status, 'completed', third.result.error)
  assert.ok(!third.events.some((e) => e.type === 'push'))
  assert.match(provider3.calls[1].messages.filter((m) => m.role === 'tool').at(-1).content, /No such tool available: PushNotification/)
})
