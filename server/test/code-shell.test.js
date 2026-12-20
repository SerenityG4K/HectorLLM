'use strict'

const { describe, test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

// Dossier de données jetable AVANT tout require du serveur (prepare charge permissions.js).
const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-shell-data-'))
process.env.HECTOR_DATA_DIR = dataDir

const shellModule = require('../utils/code/tools/shell')
const { tools, detectShells, runCommand, killTree, ShellManager, getShellManager, disposeShellManager, stripAnsi, truncateOutput } = shellModule
const { toPosix } = require('../utils/code/paths')

const isWin = process.platform === 'win32'
const shellInfo = detectShells()
const tool = (name) => tools.find((t) => t.name === name)
const Bash = tool('Bash')
const PowerShell = tool('PowerShell')
const TaskOutput = tool('TaskOutput')
const TaskStop = tool('TaskStop')

const tempDirs = [dataDir]
function makeRoot(prefix) {
  const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), `hector-code-shell-${prefix}-`)))
  tempDirs.push(dir)
  return dir
}

const managers = []
function makeCtx(root, extra = {}) {
  const shells = new ShellManager(`test-${managers.length}`)
  managers.push(shells)
  const ctx = {
    sessionId: `test-${managers.length}`,
    root,
    dirs: [root],
    cwd: root,
    cwdEvents: [],
    setCwd(dir) { ctx.cwd = dir; ctx.cwdEvents.push(dir) },
    mode: 'default',
    platform: process.platform,
    shellInfo,
    settings: { code: { bashTimeoutMs: 120000 } },
    signal: new AbortController().signal,
    shells,
    background: new (require('../utils/code/background').SessionTasks)(`test-${managers.length}`, { persistIds: false }),
    toolCallId: 'call_test',
    progressCalls: [],
    progress(data) { ctx.progressCalls.push({ at: Date.now(), ...data }) },
    ...extra,
  }
  return ctx
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

function isAlive(pid) {
  try { process.kill(pid, 0); return true } catch (err) { return err.code === 'EPERM' }
}

async function waitFor(predicate, ms = 8000, step = 50) {
  const deadline = Date.now() + ms
  while (Date.now() < deadline) {
    if (await predicate()) return true
    await sleep(step)
  }
  return false
}

// Processus node qui écrit son PID puis attend indéfiniment (petit-enfant du shell).
function nodeSleeper(pidFile) {
  return `node -e "require('fs').writeFileSync(process.argv[1], String(process.pid)); setInterval(() => {}, 1000)" "${toPosix(pidFile)}"`
}

after(async () => {
  for (const m of managers) m.killAll()
  await sleep(300)
  for (const dir of tempDirs) {
    assert.ok(path.basename(dir).startsWith('hector-code-shell-'))
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
})

describe('utilitaires de sortie', () => {
  test('stripAnsi retire couleurs, titres OSC et jeux de caractères', () => {
    assert.equal(stripAnsi('\u001b[1;31mred\u001b[0m \u001b]0;title\u0007ok \u001b(Bplain \u001b]8;;http://x\u001b\\link\u001b]8;;\u001b\\'), 'red ok plain link')
    assert.equal(stripAnsi('sans séquence'), 'sans séquence')
  })

  test('truncateOutput garde 20 000 caractères de début et 10 000 de fin', () => {
    const text = 'a'.repeat(20000) + 'b'.repeat(15000) + 'c'.repeat(10000)
    const out = truncateOutput(text)
    assert.equal(out, `${'a'.repeat(20000)}\n\n[... 15000 characters truncated ...]\n\n${'c'.repeat(10000)}`)
    assert.equal(truncateOutput('court'), 'court')
    assert.equal(truncateOutput('x'.repeat(30000)).length, 30000)
  })
})

describe('détection des shells et définitions des outils', () => {
  test('detectShells ne renvoie jamais le lanceur WSL et privilégie Git Bash', () => {
    const info = detectShells()
    assert.deepEqual(Object.keys(info).sort(), ['bash', 'powershell'])
    assert.deepEqual(detectShells(), info, 'résultat mis en cache')
    if (info.bash && isWin) {
      assert.doesNotMatch(info.bash, /\\windows\\system32\\/i)
      assert.match(info.bash, /bash\.exe$/i)
    }
    if (isWin) assert.match(info.powershell || '', /(pwsh|powershell)\.exe$/i)
  })

  test('les quatre outils respectent le contrat CodeTool', async () => {
    assert.deepEqual(tools.map((t) => t.name), ['Bash', 'PowerShell', 'TaskOutput', 'TaskStop'])
    for (const t of tools) {
      assert.equal(t.kind, ['Bash', 'PowerShell'].includes(t.name) ? 'exec' : 'meta')
      assert.equal(typeof t.description, 'string')
      assert.equal(t.inputSchema.type, 'object')
      assert.equal(t.inputSchema.additionalProperties, false)
      assert.equal(typeof t.execute, 'function')
      assert.equal(typeof t.label, 'string')
    }
    assert.deepEqual(Bash.inputSchema.required, ['command'])
    assert.deepEqual(Object.keys(Bash.inputSchema.properties).sort(), ['command', 'description', 'run_in_background', 'timeout'])
    assert.deepEqual(Bash.aliases, { cmd: 'command', script: 'command' })
    // Anciens noms de paramètres (BashOutput / KillShell) acceptés.
    assert.equal(TaskOutput.aliases.bash_id, 'task_id')
    assert.equal(TaskOutput.aliases.shell_id, 'task_id')
    assert.equal(TaskStop.aliases.shell_id, 'task_id')
    assert.equal(TaskStop.aliases.bash_id, 'task_id')
    assert.equal(TaskOutput.readOnly, true)
    assert.equal(Bash.readOnly, false)
    assert.equal(TaskStop.readOnly, true)
    // LS et Glob retirés (17 déc. 2026) : lister et trouver des fichiers passe par le shell.
    assert.match(Bash.description, /List directories and find files by name with your own command \(ls -la <dir>, find <dir>/)
    assert.doesNotMatch(Bash.description, /\bGlob\b|\bLS\b/)
    assert.match(PowerShell.description, /List directories and find files by name here, with your own command \(Get-ChildItem <dir>/)
    assert.doesNotMatch(PowerShell.description, /\bGlob\b|\bLS\b/)
    assert.match(Bash.description, /NEVER skip hooks/)
    assert.match(PowerShell.description, /-Confirm:\$false/)
    assert.match(PowerShell.description, /&& and \|\|/)

    assert.equal(Bash.enabled({ platform: 'win32', shellInfo: { bash: 'C:/Git/bin/bash.exe', powershell: null } }), true)
    assert.equal(Bash.enabled({ platform: 'win32', shellInfo: { bash: null, powershell: 'x' } }), false)
    assert.equal(PowerShell.enabled({ platform: 'win32', shellInfo: { bash: null, powershell: 'x' } }), true)
    assert.equal(PowerShell.enabled({ platform: 'linux', shellInfo: { bash: '/bin/bash', powershell: '/usr/bin/pwsh' } }), false)
    // Toujours présents : une tâche en arrière-plan peut aussi être un agent ou un moniteur.
    assert.equal(TaskOutput.enabled, undefined)
    assert.equal(TaskStop.enabled, undefined)

    assert.deepEqual(Bash.target({ command: 'npm test' }), { command: 'npm test' })
    const { preview } = await Bash.prepare({ command: 'git status', description: ' Show status ' })
    assert.equal(preview.type, 'command')
    assert.equal(preview.shell, 'bash')
    assert.equal(preview.command, 'git status')
    assert.equal(preview.description, 'Show status')
    assert.ok(preview.danger === null || typeof preview.danger === 'string')
    const ps = await PowerShell.prepare({ command: 'Get-ChildItem' })
    assert.equal(ps.preview.shell, 'powershell')
    await assert.rejects(Bash.prepare({ command: '   ' }), /The command is empty/)
  })
})

describe('exécution des shells', { concurrency: true }, () => {
  describe('Bash', { concurrency: false, skip: !shellInfo.bash && 'bash introuvable' }, () => {
    const root = shellInfo.bash ? makeRoot('bash') : null
    const ctx = shellInfo.bash ? makeCtx(root) : null
    const run = (command, extra = {}) => Bash.execute({ command, ...extra }, ctx)

    test('sortie, absence de sortie et codes de sortie', async () => {
      const ok = await run('echo hello')
      assert.equal(ok.output, 'hello')
      assert.equal(ok.display.exitCode, 0)
      assert.equal(ok.display.background, null)
      assert.equal(ok.display.cwd, root)
      assert.equal((await run('true')).output, '(no output)')
      const fail = await run('echo oops >&2; exit 3')
      assert.equal(fail.output, 'oops\n\nExit code: 3')
      assert.equal(fail.display.exitCode, 3)
      assert.equal((await run('false')).output, '(no output)\n\nExit code: 1')
      const missing = await run('definitely-not-a-command-hector')
      assert.match(missing.output, /Exit code: 127/)
    })

    test('stdout et stderr fusionnés dans l’ordre d’arrivée', async () => {
      const res = await run('echo one; sleep 0.3; echo two >&2; sleep 0.3; echo three')
      assert.equal(res.output, 'one\ntwo\nthree')
    })

    test('accents, antislashs et codes ANSI', async () => {
      assert.equal((await run('echo "héllo wörld 日本 ça"')).output, 'héllo wörld 日本 ça')
      assert.equal((await run("printf '%s\\n' 'C:\\new\\table' 'a\\\\b'")).output, 'C:\\new\\table\na\\\\b')
      assert.equal((await run("printf '\\033[1;32mgreen\\033[0m and \\033]0;title\\007done\\n'")).output, 'green and done')
      assert.equal((await run("printf '10%%\\r50%%\\r100%%\\n'")).output, '100%')
      assert.equal((await run('```bash\necho fenced\n```')).output, 'fenced')
    })

    test('suivi du dossier courant, y compris avec des accents, et retour à la racine hors des dossiers', async () => {
      const sub = path.join(root, 'dossier é')
      fs.mkdirSync(sub)
      const res = await run('cd "dossier é"')
      assert.equal(ctx.cwd.toLowerCase(), sub.toLowerCase())
      // n° 51 : le modèle apprend que le shell reste dans le sous-dossier, puis où tourne chaque commande.
      assert.equal(res.output, `(no output)\n\nThe shell's current directory is now ${ctx.cwd} (project root: ${root}): the next commands, and Grep without a path, start there.`)
      assert.equal(res.display.output, '', 'l’interface ne montre que la sortie')
      const pwd = await run('pwd -W 2>/dev/null || pwd')
      const [shown, note] = pwd.output.split('\n\n')
      assert.equal(path.normalize(shown).toLowerCase(), sub.toLowerCase())
      assert.equal(note, `Ran in ${pwd.display.cwd} (project root: ${root}).`)
      assert.equal(pwd.display.cwd.toLowerCase(), sub.toLowerCase())
      // Retour à la racine : plus de note.
      assert.equal((await run('cd .. && echo back')).output, 'back')
      await run('cd "dossier é"')
      const out = await run('cd ../.. && echo left')
      assert.equal(out.output, `left\n\nShell cwd was reset to ${root}`)
      assert.equal(ctx.cwd, root)
      // Dossier courant supprimé entre deux appels.
      const gone = path.join(root, 'gone')
      fs.mkdirSync(gone)
      await run('cd gone')
      assert.equal(ctx.cwd.toLowerCase(), gone.toLowerCase())
      fs.rmdirSync(gone)
      const later = await run('echo still-here')
      assert.equal(later.output, `still-here\n\nShell cwd was reset to ${root}`)
      assert.equal(ctx.cwd, root)
    })

    test('échec masqué par un tube : signalé au modèle, code de l’étape montré à l’interface', async () => {
      // `cargo build | tail` qui échoue : le tube sort avec le code de `tail` (0).
      const hidden = await run('(echo "error[E0308]: mismatched types"; exit 101) 2>&1 | tail -5')
      assert.equal(hidden.output, 'error[E0308]: mismatched types\n\nExit code: 0 from the last command of the pipe, but command 1 of 2 in the pipe exited with code 101.')
      assert.equal(hidden.display.exitCode, 101, 'l’interface montre l’échec')
      assert.deepEqual(hidden.display.pipeStatus, [101, 0])
      // SIGPIPE (`head` qui ferme le tube) : normal, rien à signaler.
      const sigpipe = await run('yes | head -2')
      assert.equal(sigpipe.output, 'y\ny')
      assert.equal(sigpipe.display.exitCode, 0)
      assert.equal(sigpipe.display.pipeStatus, undefined)
      // Tube sans échec, commande simple en échec, here-doc : comportement inchangé.
      assert.equal((await run('echo ok | grep ok')).display.exitCode, 0)
      const fail = await run('echo a | false')
      assert.equal(fail.output, '(no output)\n\nExit code: 1')
      assert.equal(fail.display.pipeStatus, undefined)
      assert.equal((await run("cat <<'X'\nbonjour\nX")).output, 'bonjour')
      // Script long (fichier temporaire) : relevé aussi.
      const long = await run(`# ${'x'.repeat(31000)}\n(exit 7) | cat`)
      assert.equal(long.display.exitCode, 7)
      assert.equal(ctx.cwd, root, 'dossier courant toujours suivi')
    })

    test('erreur de syntaxe : code 2 et dossier conservé', async () => {
      const res = await run('echo before; if then fi')
      assert.match(res.output, /syntax error/)
      assert.match(res.output, /Exit code: 2$/)
      assert.equal(ctx.cwd, root)
    })

    test('sortie longue : rien n’est perdu (fichier complet), le modèle voit début + fin, l’UI reste bornée', async () => {
      // 50 000 caractères tiennent dans la limite du modèle : transmis en entier.
      const res = await run("head -c 50000 /dev/zero | tr '\\0' x")
      assert.equal(res.output, 'x'.repeat(50000))
      assert.equal(res.display.output, `${'x'.repeat(20000)}\n\n[... 20000 characters truncated ...]\n\n${'x'.repeat(10000)}`)
      // 40 000 lignes : début et fin (avec le code de sortie) + chemin du fichier complet.
      const big = await run('seq 1 40000; exit 3')
      assert.match(big.output, /^1\n2\n3\n/)
      assert.match(big.output, /40000\n\nExit code: 3/)
      assert.match(big.output, /lines omitted/)
      const file = /The full output is saved at (.+?) — /.exec(big.output)?.[1]
      assert.ok(file && fs.existsSync(file), 'sortie complète sauvegardée')
      const saved = fs.readFileSync(file, 'utf8')
      assert.ok(saved.startsWith('1\n2\n') && saved.includes('\n20000\n') && saved.includes('Exit code: 3'))
      assert.ok(file.startsWith(dataDir), 'dans le dossier de données (jetable pendant les tests)')
    })

    test('script long transmis par fichier temporaire', async () => {
      const res = await run(`# ${'x'.repeat(31000)}\necho "long-ok é"`)
      assert.equal(res.output, 'long-ok é')
    })

    test('délai dépassé : tout l’arbre de processus est tué', async () => {
      const nodePid = path.join(root, 'timeout-node.pid')
      const sleepPid = path.join(root, 'timeout-sleep.pid')
      const started = Date.now()
      const res = await run(`sleep 60 & echo $! > "${toPosix(sleepPid)}"; ${nodeSleeper(nodePid)}`, { timeout: 2500 })
      assert.ok(Date.now() - started < 9000)
      assert.match(res.output, /Command timed out after 2\.5s and was killed\.$/)
      assert.equal(res.display.timedOut, true)
      assert.equal(res.display.exitCode, null)
      const pid = Number(fs.readFileSync(nodePid, 'utf8'))
      assert.ok(await waitFor(() => !isAlive(pid)), 'le processus node petit-enfant doit être tué')
      // La tâche de fond `sleep` (processus MSYS orphelin sous Windows) aussi.
      const bgPid = fs.readFileSync(sleepPid, 'utf8').trim()
      const check = await run(`kill -0 ${bgPid} 2>/dev/null && echo alive || echo dead`)
      assert.equal(check.output, 'dead')
    })

    test('annulation par le signal du tour', async () => {
      const controller = new AbortController()
      const pidFile = path.join(root, 'abort-node.pid')
      const promise = Bash.execute({ command: nodeSleeper(pidFile) }, { ...ctx, signal: controller.signal })
      assert.ok(await waitFor(() => fs.existsSync(pidFile) && fs.readFileSync(pidFile, 'utf8').length > 0))
      const pid = Number(fs.readFileSync(pidFile, 'utf8'))
      controller.abort()
      await assert.rejects(promise, (err) => err.name === 'AbortError')
      assert.ok(await waitFor(() => !isAlive(pid)), 'le processus doit être tué à l’annulation')
    })

    test('sortie en direct limitée à 4 émissions par seconde', async () => {
      const live = makeCtx(root)
      const started = Date.now()
      const res = await Bash.execute({ command: 'for i in 1 2 3 4 5 6 7 8 9 10 11 12; do echo line$i; sleep 0.1; done' }, live)
      const elapsed = Date.now() - started
      assert.equal(res.output.split('\n').length, 12)
      const calls = live.progressCalls
      assert.ok(calls.length >= 1)
      assert.ok(calls.length <= Math.ceil(elapsed / 250) + 2, `${calls.length} émissions en ${elapsed} ms`)
      // La dernière émission (vidage final) peut suivre de près la précédente.
      for (let i = 1; i < calls.length - 1; i++) assert.ok(calls[i].at - calls[i - 1].at >= 200, 'émissions espacées')
      const streamed = calls.map((c) => c.output).join('')
      for (let i = 1; i <= 12; i++) assert.match(streamed, new RegExp(`line${i}\\n`))
      assert.doesNotMatch(streamed, /HECTOR_/)
    })

    test('runCommand : stdin, flux séparés et délai en secondes probables', async () => {
      const res = await runCommand({ command: 'cat; sleep 0.2; echo err >&2', cwd: root, input: 'payload é\n', trackCwd: false })
      assert.equal(res.output, 'payload é\nerr')
      assert.equal(res.stdout, 'payload é')
      assert.equal(res.stderr, 'err')
      assert.equal(res.exitCode, 0)
      assert.equal(res.newCwd, null)
      const env = await runCommand({ command: 'echo "$HECTOR_CODE $GIT_PAGER $TERM ${HECTOR_DATA_DIR:-none} ${__HECTOR_SCRIPT:-none}"', cwd: root })
      assert.equal(env.output, '1 cat dumb none none')
      assert.equal(env.newCwd.toLowerCase(), root.toLowerCase())
      // timeout: 2 est compris comme 2 s (et non 2 ms).
      const quick = await run('sleep 0.3; echo on-time', { timeout: 2 })
      assert.equal(quick.output, 'on-time')
    })

    test('arrière-plan : démarrage, lecture incrémentale, filtre, arrêt et liste', async () => {
      const pidFile = path.join(root, 'bg-node.pid')
      const start = await run(`echo started; echo "noise"; ${nodeSleeper(pidFile)}`, { run_in_background: true })
      assert.match(start.output, /^Command running in background with ID: shell_1\. You will be notified automatically when it finishes \(don't poll it\)\. Use TaskOutput with task_id "shell_1" to read its new output meanwhile, and TaskStop to stop it\. Its complete output is saved to .+task-shell_1\.log\.$/)
      assert.equal(start.display.background, 'shell_1')
      assert.ok(await waitFor(() => fs.existsSync(pidFile) && fs.readFileSync(pidFile, 'utf8').length > 0))
      const pid = Number(fs.readFileSync(pidFile, 'utf8'))

      const first = await TaskOutput.execute({ bash_id: 'shell_1', filter: 'start' }, ctx)
      assert.match(first.output, /^<task_id>shell_1<\/task_id>\n<status>running<\/status>\n<output>\nstarted\n<\/output>/)
      assert.doesNotMatch(first.output, /noise|exit_code/)
      assert.equal(first.display.status, 'running')

      assert.deepEqual(ctx.shells.list().map((s) => [s.id, s.status]), [['shell_1', 'running']])
      const killed = await TaskStop.execute({ shell_id: '1' }, ctx)
      assert.match(killed.output, /^Successfully stopped task: shell_1 \(/)
      assert.ok(await waitFor(() => !isAlive(pid)), 'le processus d’arrière-plan doit être tué')
      const afterKill = await TaskOutput.execute({ task_id: 'shell_1' }, ctx)
      assert.match(afterKill.output, /^<task_id>shell_1<\/task_id>\n<status>killed<\/status>\n<output>\(no new output\)<\/output>$/)
      assert.equal(ctx.shells.list()[0].status, 'killed')
      const again = await TaskStop.execute({ task_id: 'shell_1' }, ctx)
      assert.match(again.output, /not running \(status: killed\)/)
      // Arrêt demandé par le modèle : pas de notification de fin.
      assert.ok(!ctx.background.drain().some((n) => n.taskId === 'shell_1'))

      await run('echo bg-done; echo "é日本"; exit 4', { run_in_background: true })
      await ctx.shells.waitForExit('shell_2')
      const done = await TaskOutput.execute({ id: 'shell_2' }, ctx)
      assert.equal(done.output, '<task_id>shell_2</task_id>\n<status>failed</status>\n<exit_code>4</exit_code>\n<output>\nbg-done\né日本\n</output>')
      assert.equal((await TaskOutput.execute({ task_id: 'shell_2' }, ctx)).output, '<task_id>shell_2</task_id>\n<status>failed</status>\n<exit_code>4</exit_code>\n<output>(no new output)</output>')
      // Fin d'une commande en arrière-plan : notification pour le modèle, sortie complète dans le fichier.
      assert.ok(await waitFor(() => ctx.background.hasNotes()))
      const [note] = ctx.background.drain()
      assert.equal(note.taskId, 'shell_2')
      assert.equal(note.status, 'failed')
      assert.match(note.summary, /failed with exit code 4/)
      assert.equal(fs.readFileSync(note.outputFile, 'utf8').trim(), 'bg-done\né日本')

      await assert.rejects(TaskOutput.execute({ bash_id: 'shell_9' }, ctx), /No background task found with ID "shell_9"\. Known tasks: shell_2 \[failed\]: .+; shell_1 \[killed\]/)
      await assert.rejects(TaskStop.execute({ task_id: 'nope' }, ctx), /No background task found/)
      await assert.rejects(TaskOutput.execute({ task_id: 'shell_2', filter: '(' }, ctx), /Invalid filter regular expression/)
    })

    test('lecture filtrée : une ligne encore incomplète est gardée pour la lecture suivante', async () => {
      const manager = new ShellManager('filter')
      managers.push(manager)
      const id = manager.start({ command: "printf 'keep-1\\nkeep-2'; sleep 0.6; printf -- '-end\\ndrop\\n'; sleep 30", cwd: root })
      assert.ok(await waitFor(() => manager.shells.get(id).unread.includes('keep-2')))
      assert.deepEqual(manager.read(id, { filter: /keep/g }), { status: 'running', exitCode: null, output: 'keep-1' })
      assert.ok(await waitFor(() => manager.shells.get(id).unread.includes('drop')))
      assert.equal(manager.read(id, { filter: 'keep' }).output, 'keep-2-end')
      assert.equal(manager.read(id).output, '')
      assert.equal(manager.kill(id), true)
      assert.equal(manager.kill(id), false)
      await manager.waitForExit(id)
      assert.equal(manager.read('shell_404'), null)
    })

    test('getShellManager / disposeShellManager tuent les shells de la session', async () => {
      const manager = getShellManager('dispose-test')
      assert.equal(getShellManager('dispose-test'), manager)
      const pidFile = path.join(root, 'dispose-node.pid')
      const id = manager.start({ command: nodeSleeper(pidFile), shell: 'bash', cwd: root })
      assert.equal(id, 'shell_1')
      assert.ok(await waitFor(() => fs.existsSync(pidFile) && fs.readFileSync(pidFile, 'utf8').length > 0))
      const pid = Number(fs.readFileSync(pidFile, 'utf8'))
      disposeShellManager('dispose-test')
      assert.equal(manager.list()[0].status, 'killed')
      assert.notEqual(getShellManager('dispose-test'), manager)
      disposeShellManager('dispose-test')
      assert.ok(await waitFor(() => !isAlive(pid)))
    })

    test('killTree sur un processus déjà terminé ne fait rien', async () => {
      const manager = new ShellManager('x')
      managers.push(manager)
      const id = manager.start({ command: 'exit 0', cwd: root })
      await manager.waitForExit(id)
      const child = manager.shells.get(id).child
      assert.equal(await killTree(child), false)
    })
  })

  describe('PowerShell', { concurrency: false, skip: !(isWin && shellInfo.powershell) && 'PowerShell Windows introuvable' }, () => {
    const root = isWin && shellInfo.powershell ? makeRoot('ps') : null
    const ctx = root ? makeCtx(root) : null
    const run = (command, extra = {}) => PowerShell.execute({ command, ...extra }, ctx)

    test('UTF-8, $LASTEXITCODE et script long passé par fichier', async () => {
      const res = await run(`# ${'x'.repeat(31000)}\nWrite-Output "héllo 日本 ça"; cmd /c exit 5; Write-Output "code=$LASTEXITCODE"`)
      assert.equal(res.output, 'héllo 日本 ça\ncode=5')
      assert.equal(res.display.exitCode, 0)
      assert.equal(res.display.shell, 'powershell')
    })

    test('code de sortie natif en dernière instruction', async () => {
      const res = await run('cmd /c "echo from cmd & exit 3"')
      assert.equal(res.output, 'from cmd\n\nExit code: 3')
    })

    test('suivi du dossier, sortie formatée vidée avant la sentinelle, retour à la racine', async () => {
      fs.mkdirSync(path.join(root, 'sous-dossier é'))
      const res = await run("Set-Location 'sous-dossier é'; [pscustomobject]@{ Nom = 'élément'; Valeur = 42 }; 'après'")
      assert.equal(ctx.cwd.toLowerCase(), path.join(root, 'sous-dossier é').toLowerCase())
      assert.match(res.output, /Nom\s+Valeur/)
      assert.match(res.output, /élément\s+42/)
      // n° 51 : le modèle apprend que le shell reste dans le sous-dossier.
      assert.match(res.output, /après\n\nThe shell's current directory is now .*sous-dossier é \(project root: .*\): the next commands, and Grep without a path, start there\.$/)
      assert.doesNotMatch(res.output, / \n/, 'espaces de fin de ligne retirés')
      assert.doesNotMatch(res.output, /HECTOR_/)
      const out = await run('Set-Location ..\\..; Get-Location | Out-Null')
      assert.equal(out.output, `(no output)\n\nShell cwd was reset to ${root}`)
      assert.equal(ctx.cwd, root)
    })

    test('échec d’une cmdlet et erreur de syntaxe', async () => {
      const missing = await run("Get-Item -LiteralPath 'C:\\nope\\missing-hector'")
      assert.match(missing.output, /missing-hector/)
      assert.match(missing.output, /Exit code: 1$/)
      const parse = await run('if ( {')
      assert.match(parse.output, /ParseException|MissingEndCurlyBrace/)
      assert.match(parse.output, /Exit code: 1$/)
      assert.equal(ctx.cwd, root)
    })

    test('PowerShell en arrière-plan', async () => {
      const start = await run("Write-Output 'ps-bg é'; Start-Sleep -Seconds 60", { run_in_background: true })
      const id = start.display.background
      assert.match(id, /^shell_\d+$/)
      let seen = ''
      assert.ok(await waitFor(async () => {
        seen += (await TaskOutput.execute({ task_id: id }, ctx)).output
        return seen.includes('ps-bg é')
      }, 15000, 0))
      assert.match(seen, /<status>running<\/status>/)
      assert.match((await TaskStop.execute({ task_id: id }, ctx)).output, new RegExp(`^Successfully stopped task: ${id} \\(`))
      assert.equal(ctx.shells.list().find((s) => s.id === id).status, 'killed')
    })
  })
})

test('indices des commandes : source HTML lue pour « voir » une page → navigateur et capture (n° 26)', () => {
  const { toolHints } = require('../utils/code/tools/shell')
  const ctx = { sessionId: 'hints-render', toolset: { byName: { BrowserNavigate: {} } } }
  const page = '<!doctype html>\n<html lang="fr"><head><title>Ticket</title></head><body><canvas id="c"></canvas><script>/* … */</script></body></html>'
  const hint = toolHints('curl -s http://127.0.0.1:4180/ticket.html', page, ctx)
  assert.match(hint, /^\n\nThis is the page's HTML source as the server sends it: it does not show what the user sees \(.*canvas\)\. Next: to see the page as the user sees it, open it in the built-in browser with BrowserNavigate \{"url": "http:\/\/127\.0\.0\.1:4180\/ticket\.html"\}, then take a screenshot with BrowserAction \{"action": "screenshot"\}\.$/)
  assert.equal(toolHints('curl -s http://127.0.0.1:4180/ticket.html', page, ctx), '', 'une fois par adresse et par session')
  assert.match(toolHints('wget -qO- http://localhost:5173/', '<html><body>x</body></html>', ctx), /HTML source/)
  assert.match(toolHints('Invoke-WebRequest http://localhost:8080/ | Select-Object -Expand Content', '<HTML><BODY>x</BODY></HTML>', ctx), /HTML source/)
  // Pas de page HTML (JSON, en-têtes) ou pas de navigateur : rien.
  assert.equal(toolHints('curl -s http://localhost:3000/api', '{"ok":true}', ctx), '')
  assert.equal(toolHints('curl -s http://localhost:4000/', '<html><body>x</body></html>', { sessionId: 'hints-render-2', toolset: { byName: {} } }), '')
})

test('descriptions : /tmp de Git Bash dans le code (n° 48), appels Agent lancés ensemble (n° 45)', () => {
  const shell = require('../utils/code/tools/shell')
  const bash = shell.tools.find((t) => t.name === 'Bash')
  const text = typeof bash.description === 'function' ? bash.description({}) : bash.description
  assert.match(text, /converts \/tmp\/\.\.\. and \/c\/\.\.\. paths for Windows programs such as node and python only in their arguments and environment variables, not inside a script, a heredoc or inline code \(node -e "\.\.\.", python -c "\.\.\."\): there \/tmp\/x means C:\\tmp\\x/)
  const meta = require('../utils/code/tools/meta')
  const agent = (meta.tools || []).find?.((t) => t.name === 'Agent') || meta.taskTool?.([])
  const desc = agent ? (typeof agent.description === 'function' ? agent.description({}) : agent.description) : ''
  assert.match(desc, /Several Agent calls in the same message run at the same time, in the foreground/)
  assert.match(desc, /in Auto mode, the reviewer may allow an action that is safe and within the user's request/)
})

test('indices des commandes : page déjà ouverte dans un onglet de la session → capture de cet onglet (n° 33)', () => {
  const { toolHints } = require('../utils/code/tools/shell')
  const B = require('../utils/code/browser')
  const real = B.status
  const asked = []
  B.status = (opts) => {
    asked.push(opts)
    return { tabs: [
      { tabId: 'tautre', url: 'http://localhost:8080/autre.html', title: 'Autre', active: true },
      { tabId: 'tjeu1', url: 'http://127.0.0.1:8080/jeu.html#debut', title: 'Le "jeu"', active: false },
    ] }
  }
  try {
    const ctx = { sessionId: 'hints-open', toolset: { byName: { BrowserNavigate: {} } } }
    const hint = toolHints('curl -s http://localhost:8080/jeu.html', '<!doctype html><html><body><canvas></canvas></body></html>', ctx)
    assert.deepEqual(asked, [{ sessionId: 'hints-open' }], 'onglets de cette session seulement')
    assert.match(hint, /it does not show what the user sees \(.*\)\. This page is already open in the built-in browser, tab tjeu1 \("Le 'jeu'"\)\. Next: to see it as the user sees it, take a screenshot of that tab with BrowserAction \{"action": "screenshot", "tabId": "tjeu1"\}; to read what its scripts put in the page, use BrowserReadPage or BrowserJavascript on that tab\.$/)
    assert.doesNotMatch(hint, /BrowserNavigate/)
    // Page qui n'est ouverte dans aucun onglet : la note d'origine.
    assert.match(toolHints('curl -s http://localhost:8080/ailleurs.html', '<html><body>x</body></html>', ctx), /open it in the built-in browser with BrowserNavigate \{"url": "http:\/\/localhost:8080\/ailleurs\.html"\}/)
  } finally {
    B.status = real
  }
})

test('indices des commandes : page JavaScript → navigateur intégré, PDF examiné à l’octet → Read (une fois par session)', () => {
  const { toolHints } = require('../utils/code/tools/shell')
  const ctx = { sessionId: 'hints-1', toolset: { byName: { Read: {}, BrowserNavigate: {} } } }
  const challenge = '<!doctype html><html><head><title>Client Challenge</title></head><body>…</body></html>'
  const cmd = 'curl -s "https://fr.scribd.com/document/1/x" -A "Mozilla/5.0" | head -c 500'
  const hint = toolHints(cmd, challenge, ctx)
  assert.match(hint, /^\n\nThis page needs a real browser .*Next: open it in the built-in browser with BrowserNavigate \{"url": "https:\/\/fr\.scribd\.com\/document\/1\/x"\}/)
  assert.match(hint, /ask the user to complete it in the browser pane\.$/)
  assert.equal(toolHints(cmd, challenge, ctx), '', 'même adresse : indice déjà donné')
  // Source HTML ordinaire (n° 26) : elle ne montre pas ce que l'utilisateur voit → capture.
  assert.equal(toolHints('curl -s https://example.com', '<html><body>Hello</body></html>', ctx), '\n\n' + require('../utils/code/tools/shell').renderNote('https://example.com'))
  assert.equal(toolHints(cmd.replace('/1/', '/2/'), challenge, { sessionId: 'hints-2', toolset: { byName: {} } }), '', 'sans navigateur : pas d’indice')

  const pdfCmd = 'python -c "data = open(\'downloads/livre.pdf\',\'rb\').read(); print(data[:8])"'
  assert.match(toolHints(pdfCmd, "b'%PDF-1.4'", ctx), /To see what a PDF contains, read it with Read \(file_path, pages: "1-5"\)/)
  assert.equal(toolHints(pdfCmd, "b'%PDF-1.4'", ctx), '', 'une fois par session')
  assert.equal(toolHints('ls downloads/*.pdf', 'a.pdf', { sessionId: 'hints-3', toolset: { byName: { Read: {} } } }), '')
})

test('sortie en UTF-16LE (wsl.exe, wmic…) : décodée morceau par morceau, WSL_UTF8 dans l’environnement', () => {
  const { OutputDecoder, shellEnv } = require('../utils/code/tools/shell')
  const wide = (t) => Buffer.from(t, 'utf16le')
  // Avant : lue en UTF-8, chaque « \r\0\n\0 » passait pour un retour en début de ligne.
  const d = new OutputDecoder()
  assert.equal(d.push(wide('  NAME      STATE\r\n* Ubuntu    Stopped\r\n')) + d.end(), '  NAME      STATE\r\n* Ubuntu    Stopped\r\n')
  // Avec BOM, puis une suite en UTF-8 (« wsl -l; echo fini ») et un caractère accentué.
  const m = new OutputDecoder()
  const bom = Buffer.concat([Buffer.from([0xff, 0xfe]), wide('Ubuntu\r\n')])
  assert.equal(m.push(bom) + m.push(Buffer.from('fini é\n')) + m.end(), 'Ubuntu\r\nfini é\n')
  // Morceau UTF-16 de longueur impaire : le dernier octet attend le suivant.
  const all = wide('abcdef\r\n')
  const o = new OutputDecoder()
  assert.equal(o.push(all.subarray(0, 5)) + o.push(all.subarray(5)) + o.end(), 'abcdef\r\n')
  // UTF-8 ordinaire coupé au milieu d'un caractère : inchangé.
  const u = new OutputDecoder()
  const bytes = Buffer.from('été ✓')
  assert.equal(u.push(bytes.subarray(0, 1)) + u.push(bytes.subarray(1, 4)) + u.push(bytes.subarray(4)) + u.end(), 'été ✓')
  assert.equal(new OutputDecoder().push('déjà du texte'), 'déjà du texte')
  assert.equal(shellEnv().WSL_UTF8, '1')
  assert.equal(require('../utils/code/terminal/shells').shellEnv?.().WSL_UTF8 ?? '1', '1')
})
