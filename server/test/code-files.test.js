'use strict'

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

// Dossier jetable : aucun accès aux données réelles de l'utilisateur.
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-files-'))
process.env.HECTOR_DATA_DIR = path.join(tmp, 'data')

const { tools, applyEdits, decodeText, encodeText } = require('../utils/code/tools/files')
const { FileState, getFileState, dropFileState, NOT_READ_ERROR, MODIFIED_ERROR } = require('../utils/code/fileState')
const { computeDiff, snippet, changeSnippet } = require('../utils/code/diff')
const { makePdf } = require('./fixtures/pdf')

after(() => {
  const resolved = path.resolve(tmp)
  assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
  fs.rmSync(resolved, { recursive: true, force: true })
})

const tool = (name) => tools.find((t) => t.name === name)

let seq = 0
/** Contexte minimal du moteur : racine temporaire, FileState avec store en mémoire. */
function setup({ turn = 'm1' } = {}) {
  const root = fs.mkdtempSync(path.join(tmp, `root${++seq}-`))
  const snapshots = []
  const store = {
    addSnapshot(row) {
      // Le point de restauration doit refléter le disque AU MOMENT de l'appel (avant écriture).
      const onDisk = fs.existsSync(row.path) ? fs.readFileSync(row.path) : null
      snapshots.push({ ...row, onDisk })
      return true
    },
  }
  const fileState = new FileState({ sessionId: `s${seq}`, store })
  const ctx = { sessionId: `s${seq}`, root, dirs: [root], cwd: root, fileState, turnMessageId: turn, settings: {}, platform: process.platform }
  const file = (rel, content) => {
    const abs = path.join(root, rel)
    fs.mkdirSync(path.dirname(abs), { recursive: true })
    if (content !== undefined) fs.writeFileSync(abs, content)
    return abs
  }
  return { root, ctx, snapshots, file }
}

// Comme le moteur : prepare (aperçu) puis execute avec son résultat.
async function run(name, input, ctx) {
  const t = tool(name)
  const prepared = t.prepare ? await t.prepare(input, ctx) : undefined
  return t.execute(input, ctx, prepared)
}

const read = (abs, ctx, extra = {}) => run('Read', { file_path: abs, ...extra }, ctx)
const lines = (n, f = (i) => `line ${i}`) => Array.from({ length: n }, (_, i) => f(i + 1)).join('\n') + '\n'

function assertDiffShape(diff) {
  assert.ok(Array.isArray(diff.hunks))
  assert.equal(typeof diff.added, 'number')
  assert.equal(typeof diff.removed, 'number')
  for (const h of diff.hunks) {
    for (const k of ['oldStart', 'oldLines', 'newStart', 'newLines']) assert.equal(typeof h[k], 'number')
    assert.ok(h.lines.every((l) => [' ', '-', '+'].includes(l[0])))
  }
}

// ---------------------------------------------------------------------------------------
// Read

test('Read : format cat -n, fenêtre par défaut et note de continuation', async () => {
  const { ctx, file } = setup()
  const abs = file('big.txt', lines(3000))
  const r = await read(abs, ctx)
  assert.ok(r.output.startsWith('     1\tline 1\n     2\tline 2\n'))
  assert.ok(r.output.includes('  2000\tline 2000'))
  assert.ok(!r.output.includes('line 2001'))
  assert.ok(r.output.endsWith('\n\n(Showing lines 1-2000 of 3000. Use offset=2001 to read more.)'))
  assert.deepEqual(r.display, { path: abs, displayPath: 'big.txt', kind: 'text', startLine: 1, endLine: 2000, totalLines: 3000 })
  assert.equal(ctx.fileState.getRead(abs).partial, true)

  const w = await read(abs, ctx, { offset: 10, limit: 5 })
  assert.equal(w.output, [10, 11, 12, 13, 14].map((n) => `${String(n).padStart(6)}\tline ${n}`).join('\n') + '\n\n(Showing lines 10-14 of 3000. Use offset=15 to read more.)')

  const tail = await read(abs, ctx, { offset: 2001 })
  assert.ok(tail.output.startsWith('  2001\tline 2001'))
  assert.ok(tail.output.endsWith('  3000\tline 3000'))
  assert.ok(!tail.output.includes('Showing lines'))

  // offset 0 toléré (= première ligne) ; au-delà de la fin : avertissement.
  assert.ok((await read(abs, ctx, { offset: 0, limit: 1 })).output.startsWith('     1\tline 1'))
  const beyond = await read(abs, ctx, { offset: 5000 })
  assert.equal(beyond.output, '<system-reminder>Warning: the file exists but is shorter than the provided offset (5000). The file has 3000 lines.</system-reminder>')
})

test('Read : lignes longues tronquées, sortie bornée, fichier vide', async () => {
  const { ctx, file } = setup()
  const long = await read(file('long.txt', `${'x'.repeat(2500)}\nshort\n`), ctx)
  assert.ok(long.output.includes(`\t${'x'.repeat(2000)}… [line truncated]\n     2\tshort`))

  const wide = await read(file('wide.txt', lines(80, () => 'y'.repeat(1900))), ctx)
  const m = /\(Showing lines 1-(\d+) of 80\. Use offset=(\d+) to read more\.\)$/.exec(wide.output)
  assert.ok(m, wide.output.slice(-200))
  assert.equal(Number(m[2]), Number(m[1]) + 1)
  assert.ok(wide.output.length <= 60000, 'sous la coupe du moteur')

  const empty = await read(file('empty.txt', ''), ctx)
  assert.equal(empty.output, '<system-reminder>Warning: the file exists but the contents are empty.</system-reminder>')
  assert.ok(ctx.fileState.hasRead(path.join(ctx.root, 'empty.txt')))
})

test('Read : CRLF et BOM retirés à l’affichage, UTF-16 et Latin-1 décodés', async () => {
  const { ctx, file } = setup()
  const crlf = await read(file('crlf.txt', '\ufeffa\r\nb\r\n'), ctx)
  assert.equal(crlf.output, '     1\ta\n     2\tb')
  const u16 = await read(file('u16.txt', Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from('héllo\r\n', 'utf16le')])), ctx)
  assert.equal(u16.output, '     1\théllo')
  const latin = await read(file('latin.txt', Buffer.from('café\n', 'latin1')), ctx)
  assert.equal(latin.output, '     1\tcafé')
})

test('Read : dossier, fichier absent (suggestions), URL, binaire', async () => {
  const { ctx, file, root } = setup()
  file('src/app.js', 'x')
  file('src/index.js', 'x')
  file('src/index.ts', 'x')
  fs.mkdirSync(path.join(root, 'src', 'lib'))

  const dir = await read(path.join(root, 'src'), ctx)
  assert.ok(dir.output.startsWith(`${path.join(root, 'src')} is a directory. Its entries:\n- lib/\n- app.js\n- index.js\n- index.ts`))
  assert.equal(dir.display.kind, 'directory')

  const missing = path.join(root, 'src', 'indx.js')
  await assert.rejects(read(missing, ctx), (err) => {
    assert.ok(err.message.startsWith(`File does not exist: ${missing}.\nDid you mean: `), err.message)
    assert.ok(err.message.includes(path.join(root, 'src', 'index.js')))
    assert.ok(err.message.endsWith('Find the file with the shell (ls, find or Get-ChildItem).'))
    return true
  })

  // Chemin relatif résolu contre un cwd de sous-dossier : la racine est proposée.
  const sub = path.join(root, 'sub')
  fs.mkdirSync(sub)
  await assert.rejects(read('src/app.js', { ...ctx, cwd: sub }), (err) => {
    assert.ok(err.message.startsWith(`File does not exist: ${path.join(sub, 'src', 'app.js')}.`))
    assert.ok(err.message.includes(`Did you mean: ${path.join(root, 'src', 'app.js')}`), err.message)
    assert.ok(err.message.includes(`resolved against the current working directory: ${sub}`))
    return true
  })

  await assert.rejects(read('https://example.com/x', ctx), /is a URL, not a local file\. Use WebFetch/)
  await assert.rejects(read(file('blob.dat', Buffer.from([1, 2, 0, 3, 4])), ctx), /^Error: Cannot read binary file: /)
  await assert.rejects(read(file('doc.pdf', '%PDF-1.4 fake'), ctx), /^Error: Invalid or damaged PDF file/)
  await assert.rejects(read(file('pack.zip', 'PK fake'), ctx), /Cannot read binary file: .*\(\.zip, .*PDF files/)
})

test('Read : PDF lu comme dans un lecteur (texte et image de chaque page, page blanche signalée)', async () => {
  const { ctx, file } = setup()
  const abs = file('rapport.pdf', makePdf(['Bonjour page un', '', 'Fin du rapport']))
  const r = await read(abs, ctx)
  assert.match(r.output, /^PDF file .*rapport\.pdf \(\d+ bytes, 3 pages\): pages 1-3 below/)
  assert.match(r.output, /--- Page 1 of 3 ---\nBonjour page un/)
  assert.match(r.output, /--- Page 2 of 3 ---\n\(this page looks blank/)
  assert.match(r.output, /--- Page 3 of 3 ---\nFin du rapport/)
  assert.match(r.output, /Blank-looking page: 2\./)
  assert.equal(r.images.length, 3)
  assert.ok(r.images.every((u) => u.startsWith('data:image/jpeg;base64,')))
  assert.deepEqual(
    { kind: r.display.kind, totalPages: r.display.totalPages, pages: r.display.pages, blankPages: r.display.blankPages, images: r.display.images },
    { kind: 'pdf', totalPages: 3, pages: [1, 2, 3], blankPages: [2], images: 3 },
  )

  // Une seule page, demandée en nombre (normalisé en chaîne) : le reste est indiqué.
  const one = await run('Read', tool('Read').normalize({ file_path: abs, pages: 3 }), ctx)
  assert.match(one.output, /: page 3 below/)
  assert.equal(one.images.length, 1)
  const first = await read(abs, ctx, { pages: '1' })
  assert.match(first.output, /Use pages: "2-3" to read on/)
})

test('Read : PDF long — pages obligatoires, 20 par appel, images bornées par le contexte', async () => {
  const { ctx, file } = setup()
  const abs = file('livre.pdf', makePdf(Array.from({ length: 24 }, (_, i) => `Chapitre ${i + 1}`)))
  await assert.rejects(read(abs, ctx), /This PDF has 24 pages: read it in parts with the pages parameter/)
  await assert.rejects(read(abs, ctx, { pages: '1-24' }), /Too many pages at once \(24\): read at most 20/)
  await assert.rejects(read(abs, ctx, { pages: '30' }), /This PDF has 24 pages: page 30 does not exist/)
  await assert.rejects(read(abs, ctx, { pages: 'début' }), /Invalid pages "début"/)

  const r = await read(abs, { ...ctx, contextLength: 16384 }, { pages: '21-24' })
  assert.match(r.output, /--- Page 21 of 24 ---\nChapitre 21/)
  assert.match(r.output, /--- Page 24 of 24 ---\nChapitre 24/)
  assert.equal(r.images.length, 3)
  assert.match(r.output, /Images of page 24 left out to save context .*pages: "24"/)
  assert.doesNotMatch(r.output, /to read on/)

  // pages ne s'applique qu'aux PDF.
  await assert.rejects(read(file('notes.txt', 'a\nb\n'), ctx, { pages: '1' }), /pages only applies to PDF files/)
})

test('Read : image rendue en data URL', async () => {
  const { ctx, file } = setup()
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64')
  const abs = file('pixel.png', png)
  const r = await read(abs, ctx)
  assert.equal(r.output, `Image file ${abs} (${png.length} bytes) shown to you as an image.`)
  assert.deepEqual(r.images, [`data:image/png;base64,${png.toString('base64')}`])
  assert.equal(r.display.kind, 'image')
  assert.ok(ctx.fileState.hasRead(abs))
})

test('Read : notebook rendu par cellules avec sorties texte tronquées', async () => {
  const { ctx, file } = setup()
  const nb = {
    cells: [
      { cell_type: 'markdown', id: 'md1', metadata: {}, source: ['# Title\n', 'Intro'] },
      {
        cell_type: 'code', execution_count: 1, metadata: {}, source: 'print(1)',
        outputs: [
          { output_type: 'stream', name: 'stdout', text: ['1\n'] },
          { output_type: 'execute_result', data: { 'text/plain': ['42'] }, metadata: {}, execution_count: 1 },
        ],
      },
      { cell_type: 'code', execution_count: 2, metadata: {}, source: 'x', outputs: [{ output_type: 'stream', name: 'stdout', text: 'z'.repeat(3000) }] },
    ],
    metadata: { kernelspec: { language: 'python' } }, nbformat: 4, nbformat_minor: 4,
  }
  const abs = file('nb.ipynb', JSON.stringify(nb, null, 1))
  const r = await read(abs, ctx)
  assert.ok(r.output.startsWith(`Jupyter notebook ${abs}: 3 cells (language: python).`))
  assert.ok(r.output.includes('<cell id="md1" type="markdown"># Title\nIntro</cell>'))
  assert.ok(r.output.includes('<cell id="cell-1" type="code">print(1)</cell>\n<cell-output id="cell-1">1\n\n42</cell-output>'))
  assert.ok(r.output.includes(`${'z'.repeat(2000)}\n… [output truncated]</cell-output>`))
  assert.equal(r.display.kind, 'notebook')
  assert.equal(r.display.totalLines, 3)
})

test('Read : fichier de plus de 10 Mo (erreur sans fenêtre, lecture par blocs avec offset)', async () => {
  const { ctx, file } = setup()
  const abs = file('huge.log', lines(1_200_000, (i) => `entry ${i}`))
  assert.ok(fs.statSync(abs).size > 10 * 1024 * 1024)
  await assert.rejects(read(abs, ctx), /File is too large to read at once .*Use offset and limit .*or use Grep/)
  const r = await read(abs, ctx, { offset: 1_000_000, limit: 2 })
  assert.equal(r.output, '1000000\tentry 1000000\n1000001\tentry 1000001\n\n(Showing lines 1000000-1000001 of 1200000. Use offset=1000002 to read more.)')
  assert.equal(ctx.fileState.getRead(abs).partial, true)
})

// ---------------------------------------------------------------------------------------
// Write

test('Write : création (dossiers parents), aperçu diff, point de restauration avant écriture', async () => {
  const { ctx, root, snapshots } = setup()
  const abs = path.join(root, 'a', 'b', 'new.txt')
  const prepared = await tool('Write').prepare({ file_path: 'a/b/new.txt', content: 'one\ntwo\n' }, ctx)
  assert.equal(prepared.preview.type, 'diff')
  assert.equal(prepared.preview.path, abs)
  assert.equal(prepared.preview.displayPath, 'a/b/new.txt')
  assert.equal(prepared.preview.isNew, true)
  assertDiffShape(prepared.preview.diff)
  assert.equal(prepared.preview.diff.added, 2)
  assert.ok(!fs.existsSync(abs), 'prepare n’écrit rien')

  const r = await tool('Write').execute({ file_path: 'a/b/new.txt', content: 'one\ntwo\n' }, ctx, prepared)
  assert.equal(r.output, `File created successfully at: ${abs}`)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'one\ntwo\n')
  assert.equal(r.display.isNew, true)
  assert.equal(r.display.lines, 2)
  assert.deepEqual(snapshots.map((s) => [s.messageId, s.path, s.existed, s.content]), [['m1', abs, false, null]])
  assert.equal(snapshots[0].onDisk, null)

  // Écrit par Hector = lu et à jour : un nouvel écrasement est permis sans relire.
  const again = await run('Write', { file_path: abs, content: 'three\n' }, ctx)
  assert.equal(again.output, `The file ${abs} has been overwritten successfully.`)
  assert.equal(snapshots.length, 1, 'un seul snapshot par (tour, fichier)')
})

test('Write : lecture préalable exigée et modification externe détectée (messages exacts)', async () => {
  const { ctx, file } = setup()
  const abs = file('x.txt', 'hello\n')
  await assert.rejects(run('Write', { file_path: abs, content: 'bye\n' }, ctx), { message: NOT_READ_ERROR })
  assert.equal(NOT_READ_ERROR, 'File has not been read yet. Read it first before writing to it.')

  await read(abs, ctx)
  // mtime modifié mais contenu identique : sha1 égal → autorisé.
  const later = new Date(Date.now() + 5000)
  fs.utimesSync(abs, later, later)
  ctx.fileState.assertWritable(abs)

  fs.writeFileSync(abs, 'changed by the user\n')
  await assert.rejects(run('Write', { file_path: abs, content: 'bye\n' }, ctx), { message: MODIFIED_ERROR })
  assert.equal(MODIFIED_ERROR, 'File has been modified since read, either by the user or by a linter. Read it again before attempting to write it.')
  assert.equal(fs.readFileSync(abs, 'utf8'), 'changed by the user\n')

  await read(abs, ctx)
  await run('Write', { file_path: abs, content: 'bye\n' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'bye\n')
})

test('Write : fin de ligne CRLF et BOM du fichier existant conservés ; dossier refusé', async () => {
  const { ctx, file, root } = setup()
  const abs = file('win.txt', '\ufeffa\r\nb\r\n')
  await read(abs, ctx)
  await run('Write', { file_path: abs, content: 'x\ny\nz\n' }, ctx)
  const bytes = fs.readFileSync(abs)
  assert.deepEqual([...bytes.subarray(0, 3)], [0xef, 0xbb, 0xbf])
  assert.equal(bytes.toString('utf8', 3), 'x\r\ny\r\nz\r\n')

  fs.mkdirSync(path.join(root, 'folder'))
  await assert.rejects(run('Write', { file_path: 'folder', content: 'x' }, ctx), /is a directory\. Write needs the path of a file/)
})

test('Write : fichier caché Windows réécrit en place', { skip: process.platform !== 'win32' }, async () => {
  const { ctx, file } = setup()
  const abs = file('hidden.txt', 'a long original content\n')
  require('node:child_process').execFileSync('attrib', ['+h', abs])
  await read(abs, ctx)
  await run('Write', { file_path: abs, content: 'short\n' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'short\n')
})

test('Write : fichier modifié entre l’aperçu et l’exécution (attente de permission)', async () => {
  const { ctx, file } = setup()
  const abs = file('race.txt', 'v1\n')
  await read(abs, ctx)
  const prepared = await tool('Write').prepare({ file_path: abs, content: 'v2\n' }, ctx)
  fs.writeFileSync(abs, 'edited meanwhile\n')
  await assert.rejects(tool('Write').execute({ file_path: abs, content: 'v2\n' }, ctx, prepared), { message: MODIFIED_ERROR })
  assert.equal(fs.readFileSync(abs, 'utf8'), 'edited meanwhile\n')
})

// ---------------------------------------------------------------------------------------
// Edit

test('Edit : remplacement exact, extrait cat -n, DiffData', async () => {
  const { ctx, file } = setup()
  const abs = file('app.txt', lines(20))
  await read(abs, ctx)
  const r = await run('Edit', { file_path: abs, old_string: 'line 10\n', new_string: 'LINE TEN\n' }, ctx)
  assert.equal(r.output, `The file ${abs} has been updated. Here's the result of running \`cat -n\` on a snippet of the edited file:\n${[6, 7, 8, 9].map((n) => `${String(n).padStart(6)}\tline ${n}`).join('\n')}\n    10\tLINE TEN\n${[11, 12, 13, 14].map((n) => `${String(n).padStart(6)}\tline ${n}`).join('\n')}`)
  assert.equal(r.display.strategy, 'exact')
  assert.equal(r.display.strategyLabel, undefined)
  assert.equal(r.display.diagnostics, undefined)
  assert.equal(r.display.replacements, 1)
  assert.equal(r.display.displayPath, 'app.txt')
  assertDiffShape(r.display.diff)
  assert.deepEqual(r.display.diff.hunks[0].lines.filter((l) => l[0] !== ' '), ['-line 10', '+LINE TEN'])
  assert.equal(r.display.diff.added, 1)
  assert.equal(r.display.diff.removed, 1)
})

test('Edit : lecture préalable, old_string === new_string, création via old_string vide', async () => {
  const { ctx, file, root } = setup()
  const abs = file('a.txt', 'alpha\n')
  await assert.rejects(run('Edit', { file_path: abs, old_string: 'alpha', new_string: 'beta' }, ctx), { message: NOT_READ_ERROR })
  await assert.rejects(run('Edit', { file_path: abs, old_string: 'alpha', new_string: 'alpha' }, ctx), { message: /^No changes to make: old_string and new_string are exactly the same, so nothing was written\. If the file already contains what you want, go on to the next step/ })
  await assert.rejects(run('Edit', { file_path: abs, old_string: '', new_string: 'x' }, ctx), /^Error: Cannot create new file - file already exists\./)

  const created = await run('Edit', { file_path: 'nested/c.txt', old_string: '', new_string: 'fresh\n' }, ctx)
  assert.equal(created.output, `File created successfully at: ${path.join(root, 'nested', 'c.txt')}`)
  assert.equal(fs.readFileSync(path.join(root, 'nested', 'c.txt'), 'utf8'), 'fresh\n')

  // Fichier existant vide : rempli sans lecture préalable.
  const blank = file('blank.txt', '')
  await run('Edit', { file_path: blank, old_string: '', new_string: 'filled\n' }, ctx)
  assert.equal(fs.readFileSync(blank, 'utf8'), 'filled\n')

  await assert.rejects(run('Edit', { file_path: path.join(root, 'nope.txt'), old_string: 'a', new_string: 'b' }, ctx), /^Error: File does not exist: .*Find the file with the shell \(ls, find or Get-ChildItem\), or use Write to create a new file\.$/s)
})

test('Edit : stratégie line-numbers (gouttière de Read recopiée)', async () => {
  const { ctx, file } = setup()
  const abs = file('f.py', 'def f():\n    return 1\n\nprint(f())\n')
  await read(abs, ctx)
  const r = await run('Edit', { file_path: abs, old_string: '     1\tdef f():\n     2\t    return 1', new_string: '     1\tdef f():\n     2\t    return 2' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'def f():\n    return 2\n\nprint(f())\n')
  assert.equal(r.display.strategy, 'line-numbers')
  assert.ok(r.output.includes('line-number prefixes'))
})

test('Edit : stratégie quotes (guillemets typographiques)', async () => {
  const { ctx, file } = setup()
  const abs = file('q.js', 'const s = "hello";\nconst t = \'it\';\n')
  await read(abs, ctx)
  const r = await run('Edit', { file_path: abs, old_string: 'const s = “hello”;', new_string: 'const s = “bye”;' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'const s = "bye";\nconst t = \'it\';\n')
  assert.equal(r.display.strategy, 'quotes')
})

test('Edit : stratégie whitespace (espaces de fin de ligne)', async () => {
  const { ctx, file } = setup()
  const abs = file('w.js', 'function a() {  \n  foo();   \n}\n')
  await read(abs, ctx)
  const r = await run('Edit', { file_path: abs, old_string: 'function a() {\n  foo();\n}', new_string: 'function a() {\n  bar();\n}' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'function a() {\n  bar();\n}\n')
  assert.equal(r.display.strategy, 'whitespace')
})

test('Edit : introuvable → zone la plus proche au format cat -n', async () => {
  const { ctx, file } = setup()
  const abs = file('z.js', 'import x from "x"\n\nfunction compute(a, b) {\n\tconst sum = a + b\n\treturn sum * 2\n}\n\nexport default compute\n')
  await read(abs, ctx)
  // Première ligne différente : aucune stratégie floue ne s'applique (ancres absentes).
  await assert.rejects(
    run('Edit', { file_path: abs, old_string: 'function compute(a, c) {\n    const sum = a + c\n    return sum * 3\n}', new_string: 'x' }, ctx),
    (err) => {
      assert.equal(err.message, [
        'String to replace not found in file.',
        'The most similar region is lines 3-6:',
        '     3\tfunction compute(a, b) {',
        '     4\t\tconst sum = a + b',
        '     5\t\treturn sum * 2',
        '     6\t}',
        'Note: the file indents these lines with tabs, but old_string uses spaces.',
        'Copy the exact text from a fresh Read of the file (without the line-number prefix) and try again.',
      ].join('\n'))
      return true
    },
  )
  assert.ok(fs.readFileSync(abs, 'utf8').includes('sum * 2'))
})

test('Edit : plusieurs occurrences → erreur avec numéros de ligne ; replace_all', async () => {
  const { ctx, file } = setup()
  const abs = file('m.js', 'let foo = 1\nfoo++\nlog(foo)\n')
  await read(abs, ctx)
  await assert.rejects(run('Edit', { file_path: abs, old_string: 'foo', new_string: 'bar' }, ctx), {
    message: 'Found 3 matches of the string to replace, but replace_all is false. To replace all occurrences, set replace_all to true. To replace only one occurrence, please provide more context to uniquely identify the instance.\nMatches at lines: 1, 2, 3.',
  })
  const r = await run('Edit', { file_path: abs, old_string: 'foo', new_string: 'bar', replace_all: true }, ctx)
  assert.equal(r.output, `The file ${abs} has been updated. All 3 occurrences were replaced.`)
  assert.equal(r.display.replacements, 3)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'let bar = 1\nbar++\nlog(bar)\n')
})

test('Edit : CRLF conservé, fins de ligne mixtes intactes hors de la zone éditée, BOM et UTF-16', async () => {
  const { ctx, file } = setup()
  const crlf = file('c.txt', '\ufeffone\r\ntwo\r\nthree\r\n')
  await read(crlf, ctx)
  await run('Edit', { file_path: crlf, old_string: 'one\ntwo', new_string: 'one\n1.5\ntwo' }, ctx)
  assert.equal(fs.readFileSync(crlf, 'utf8'), '\ufeffone\r\n1.5\r\ntwo\r\nthree\r\n')

  const mixed = file('mixed.txt', 'a\r\nb\nc\r\nd\r\ne\n')
  await read(mixed, ctx)
  await run('Edit', { file_path: mixed, old_string: 'c\nd', new_string: 'C\nD' }, ctx)
  assert.equal(fs.readFileSync(mixed, 'utf8'), 'a\r\nb\nC\r\nD\r\ne\n')

  const u16 = file('ps.ps1', Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from('Write-Host "é"\r\n', 'utf16le')]))
  await read(u16, ctx)
  await run('Edit', { file_path: u16, old_string: 'Write-Host "é"', new_string: 'Write-Output "è"' }, ctx)
  const bytes = fs.readFileSync(u16)
  assert.deepEqual([...bytes.subarray(0, 2)], [0xff, 0xfe])
  assert.equal(bytes.toString('utf16le', 2), 'Write-Output "è"\r\n')
})

test('Edit : un seul point de restauration par (tour, fichier), pris avant la première écriture', async () => {
  const { ctx, file, snapshots } = setup()
  const abs = file('s.txt', 'v0\n')
  await read(abs, ctx)
  await run('Edit', { file_path: abs, old_string: 'v0', new_string: 'v1' }, ctx)
  await run('Edit', { file_path: abs, old_string: 'v1', new_string: 'v2' }, ctx)
  assert.equal(snapshots.length, 1)
  assert.equal(snapshots[0].existed, true)
  assert.equal(snapshots[0].content.toString(), 'v0\n')
  assert.equal(snapshots[0].onDisk.toString(), 'v0\n', 'snapshot appelé avant l’écriture')

  const next = { ...ctx, turnMessageId: 'm2' }
  await run('Edit', { file_path: abs, old_string: 'v2', new_string: 'v3' }, next)
  assert.deepEqual(snapshots.map((s) => [s.messageId, s.content.toString()]), [['m1', 'v0\n'], ['m2', 'v2\n']])

  // Préparation échouée = aucun point de restauration.
  await assert.rejects(run('Edit', { file_path: abs, old_string: 'absent', new_string: 'x' }, { ...ctx, turnMessageId: 'm3' }))
  assert.equal(snapshots.length, 2)
})

test('Edit : même orthographe de chemin pour les snapshots d’un fichier désigné avec une autre casse', { skip: process.platform !== 'win32' }, async () => {
  const { ctx, file, snapshots } = setup()
  const abs = file('Mixed.txt', 'a\n')
  const lower = path.join(path.dirname(abs), 'mixed.txt')
  await read(lower, ctx)
  await run('Edit', { file_path: lower, old_string: 'a', new_string: 'b' }, ctx)
  await run('Edit', { file_path: abs.toUpperCase(), old_string: 'b', new_string: 'c' }, { ...ctx, turnMessageId: 'm2' })
  assert.equal(snapshots.length, 2)
  assert.equal(snapshots[0].path, snapshots[1].path)
  assert.equal(path.basename(snapshots[0].path), 'Mixed.txt', 'casse réelle du disque')
})

test('Edit : tolérances diverses (notebook refusé, whitespace ambigu, aucune zone proche, chemin:ligne)', async () => {
  const { ctx, file } = setup()
  await assert.rejects(run('Edit', { file_path: file('x.ipynb', '{}'), old_string: 'a', new_string: 'b' }, ctx), /Use the NotebookEdit tool/)

  const abs = file('dup.txt', 'x = 1  \ny\nx = 1\t\n')
  await read(abs, ctx)
  await assert.rejects(run('Edit', { file_path: abs, old_string: 'x = 1\n', new_string: 'x = 2\n' }, ctx), /^Error: Found 2 matches .*\nMatches at lines: 1, 3\.\n\(old_string matches these regions only after ignoring trailing whitespace\.\)$/s)
  await run('Edit', { file_path: abs, old_string: 'x = 1\n', new_string: 'x = 2\n', replace_all: true }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'x = 2\ny\nx = 2\n')

  await assert.rejects(run('Edit', { file_path: abs, old_string: 'qwertyuiop', new_string: 'z' }, ctx), {
    message: 'String to replace not found in file.\nNo similar region was found. Read the file again and copy the exact text to replace (without the line-number prefix).',
  })

  await assert.rejects(read(`${abs}:12`, ctx), (err) => {
    assert.ok(err.message.includes(`Did you mean: ${abs}?`), err.message)
    assert.ok(err.message.includes('with offset=12'))
    return true
  })
})

test('Edit : target/prepare résolvent les chemins relatifs contre le cwd', async () => {
  const { ctx, file, root } = setup()
  const abs = file('dir/t.txt', 'k\n')
  assert.deepEqual(tool('Edit').target({ file_path: 'dir/t.txt' }, ctx), { path: abs })
  assert.deepEqual(tool('Read').target({ file_path: 't.txt' }, { ...ctx, cwd: path.join(root, 'dir') }), { path: abs })
  await read('dir/t.txt', ctx)
  const prepared = await tool('Edit').prepare({ file_path: 'dir/t.txt', old_string: 'k', new_string: 'K' }, ctx)
  assert.deepEqual(Object.keys(prepared.preview).sort(), ['diff', 'displayPath', 'isNew', 'path', 'type'])
  assert.equal(prepared.preview.path, abs)
  assert.equal(prepared.preview.isNew, false)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'k\n')
})

// ---------------------------------------------------------------------------------------
// Edit avec une liste `edits` (ancien MultiEdit, devenu son alias)

test('Edit edits : séquentiel, alias imbriqués, extrait', async () => {
  const { ctx, file } = setup()
  const abs = file('m.py', 'a = 1\nb = 2\nc = 3\n')
  await read(abs, ctx)
  const r = await run('Edit', {
    file_path: abs,
    edits: [
      { old_str: 'a = 1', new_str: 'a = 10' },
      { old_string: 'a = 10\nb', new_string: 'a = 10\nbb' },
      { oldText: 'c', newText: 'cc', replaceAll: true },
    ],
  }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'a = 10\nbb = 2\ncc = 3\n')
  assert.ok(r.output.startsWith(`Applied 3 edits to ${abs}:\n     1\ta = 10\n     2\tbb = 2\n     3\tcc = 3`))
  assert.equal(r.display.edits, 3)
  assertDiffShape(r.display.diff)
})

test('Edit edits : tout ou rien, erreur préfixée « Edit #i: »', async () => {
  const { ctx, file, snapshots } = setup()
  const abs = file('atomic.txt', 'one\ntwo\n')
  await read(abs, ctx)
  await assert.rejects(
    run('Edit', { file_path: abs, edits: [{ old_string: 'one', new_string: 'ONE' }, { old_string: 'three', new_string: 'THREE' }] }, ctx),
    /^Error: Edit #2: String to replace not found in file\./,
  )
  await assert.rejects(
    run('Edit', { file_path: abs, edits: [{ old_string: 'one', new_string: 'ONE' }, { old_string: 'two', new_string: 'two' }] }, ctx),
    { message: /^Edit #2: No changes to make: old_string and new_string are exactly the same/ },
  )
  assert.equal(fs.readFileSync(abs, 'utf8'), 'one\ntwo\n')
  assert.equal(snapshots.length, 0)
})

test('Edit edits : tableau reçu en chaîne JSON, élément invalide', async () => {
  const { ctx, file } = setup()
  const abs = file('j.txt', 'p q\n')
  await read(abs, ctx)
  await run('Edit', { file_path: abs, edits: JSON.stringify([{ old_string: 'p', new_string: 'P' }]) }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'P q\n')
  await assert.rejects(run('Edit', { file_path: abs, edits: [{ old_string: 'q' }] }, ctx), { message: 'Edit #1: new_string is required and must be a string (use an empty string to delete text).' })
})

test('Edit edits : création par une première édition à old_string vide', async () => {
  const { ctx, root } = setup()
  const r = await run('Edit', { file_path: 'new.md', edits: [{ old_string: '', new_string: '# T\nbody\n' }, { old_string: 'body', new_string: 'text' }] }, ctx)
  assert.equal(fs.readFileSync(path.join(root, 'new.md'), 'utf8'), '# T\ntext\n')
  assert.equal(r.output, `File created successfully at: ${path.join(root, 'new.md')} (2 edits applied)`)
  assert.equal(r.display.isNew, true)
})

test('Edit : modification simple et liste ensemble (la simple d\'abord), paramètres manquants', async () => {
  const { ctx, file } = setup()
  const abs = file('both.txt', 'a b c\n')
  await read(abs, ctx)
  const r = await run('Edit', { file_path: abs, old_string: 'a', new_string: 'A', edits: [{ old_string: 'A b', new_string: 'A B' }] }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'A B c\n')
  assert.equal(r.display.edits, 2)
  await assert.rejects(run('Edit', { file_path: abs }, ctx), { message: /^Edit needs old_string and new_string \(one change\), or edits:/ })
  await assert.rejects(run('Edit', { file_path: abs, old_string: 'c' }, ctx), { message: /^new_string is missing/ })
  await assert.rejects(run('Edit', { file_path: abs, edits: [] }, ctx), { message: /^edits must be a non-empty array/ })
  // Une modification simple garde la sortie habituelle (pas de compte d'éditions).
  const one = await run('Edit', { file_path: abs, old_string: 'c', new_string: 'C' }, ctx)
  assert.equal(one.display.edits, undefined)
  assert.match(one.output, /^The file .* has been updated\./)
})

test('applyEdits (fonction pure)', () => {
  assert.deepEqual(applyEdits('x y x', [{ old_string: 'x', new_string: 'z', replace_all: true }]).content, 'z y z')
  assert.throws(() => applyEdits('abc', [{ old_string: 'a', new_string: 'b' }, { old_string: 'q', new_string: 'r' }]), /^Error: Edit #2: String to replace not found in file\./)
})

// ---------------------------------------------------------------------------------------
// NotebookEdit

function notebook(extra = {}) {
  return {
    cells: [
      { cell_type: 'markdown', id: 'intro', metadata: {}, source: ['# Hello\n', 'world'] },
      { cell_type: 'code', execution_count: 3, id: 'calc', metadata: {}, outputs: [{ output_type: 'stream', name: 'stdout', text: ['2\n'] }], source: ['x = 1\n', 'print(x + 1)'] },
    ],
    metadata: { language_info: { name: 'python' } },
    nbformat: 4,
    nbformat_minor: 5,
    ...extra,
  }
}

test('NotebookEdit : remplacement par id (sorties vidées, format JSON conservé)', async () => {
  const { ctx, file, snapshots } = setup()
  const abs = file('n.ipynb', JSON.stringify(notebook(), null, 1) + '\n')
  await assert.rejects(run('NotebookEdit', { notebook_path: abs, cell_id: 'calc', new_source: 'y' }, ctx), { message: NOT_READ_ERROR })
  await read(abs, ctx)
  const r = await run('NotebookEdit', { notebook_path: abs, cell_id: 'calc', new_source: 'y = 2\nprint(y)' }, ctx)
  assert.equal(r.output, `Updated cell calc in ${abs}. Its outputs were cleared.`)
  const text = fs.readFileSync(abs, 'utf8')
  assert.ok(text.startsWith('{\n "cells": [\n  {'), 'indentation d’origine (1 espace)')
  assert.ok(text.endsWith('}\n'))
  const nb = JSON.parse(text)
  assert.deepEqual(nb.cells[1].source, ['y = 2\n', 'print(y)'])
  assert.deepEqual(nb.cells[1].outputs, [])
  assert.equal(nb.cells[1].execution_count, null)
  assert.equal(snapshots.length, 1)
  assertDiffShape(r.display.diff)
  assert.equal(r.display.cellId, 'calc')
})

test('NotebookEdit : insertion, suppression, index cell-N, erreurs', async () => {
  const { ctx, file } = setup()
  const abs = file('n.ipynb', JSON.stringify(notebook(), null, 2))
  await read(abs, ctx)
  await assert.rejects(run('NotebookEdit', { notebook_path: abs, cell_id: 'intro', new_source: 'x', edit_mode: 'insert' }, ctx), /cell_type is required when edit_mode is "insert"/)
  await assert.rejects(run('NotebookEdit', { notebook_path: abs, cell_id: 'nope', new_source: 'x' }, ctx), /Cell "nope" not found .*Available cell ids: intro, calc/)

  const ins = await run('NotebookEdit', { notebook_path: abs, cell_id: 'cell-0', new_source: 'Some *notes*', cell_type: 'markdown', edit_mode: 'insert' }, ctx)
  let nb = JSON.parse(fs.readFileSync(abs, 'utf8'))
  assert.equal(nb.cells.length, 3)
  assert.equal(nb.cells[1].cell_type, 'markdown')
  assert.match(nb.cells[1].id, /^[0-9a-f]{8}$/)
  assert.deepEqual(nb.cells[1].source, ['Some *notes*'])
  assert.equal(ins.output, `Inserted a new markdown cell ${nb.cells[1].id} after cell intro in ${abs}.`)
  assert.ok(fs.readFileSync(abs, 'utf8').startsWith('{\n  "cells"'), 'indentation d’origine (2 espaces)')

  const top = await run('NotebookEdit', { notebook_path: abs, new_source: 'import os', cell_type: 'code', edit_mode: 'insert' }, ctx)
  nb = JSON.parse(fs.readFileSync(abs, 'utf8'))
  assert.equal(nb.cells[0].source.join(''), 'import os')
  assert.deepEqual(nb.cells[0].outputs, [])
  assert.ok(top.output.includes('at the beginning of the notebook'))

  const del = await run('NotebookEdit', { notebook_path: abs, cell_id: '1', new_source: '', edit_mode: 'delete' }, ctx)
  nb = JSON.parse(fs.readFileSync(abs, 'utf8'))
  assert.equal(del.output, `Deleted cell intro from ${abs}. The notebook now has 3 cells.`)
  assert.deepEqual(nb.cells.map((c) => c.cell_type), ['code', 'markdown', 'code'])

  await assert.rejects(run('NotebookEdit', { notebook_path: file('plain.txt', 'x'), cell_id: '0', new_source: 'y' }, ctx), /must be a Jupyter notebook/)
})

// ---------------------------------------------------------------------------------------
// Intégration avec le registre (alias, coercition, validation)

let registry = null
try { registry = require('../utils/code/tools/index') } catch { /* module d'un autre agent absent */ }

test('Read.normalize : fenêtre start_line/end_line convertie en offset/limit (idempotent)', () => {
  const { normalizeReadArgs } = require('../utils/code/tools/files')
  assert.deepEqual(normalizeReadArgs({ file_path: 'a', start_line: 10, end_line: 20 }), { file_path: 'a', start_line: 10, limit: 11 })
  assert.deepEqual(normalizeReadArgs({ file_path: 'a', offset: 10, limit: 11 }), { file_path: 'a', offset: 10, limit: 11 })
  assert.deepEqual(normalizeReadArgs({ file_path: 'a', end_line: 5 }), { file_path: 'a', limit: 5 })
  assert.deepEqual(normalizeReadArgs({ file_path: 'a', end_line: 5, limit: 2 }), { file_path: 'a', limit: 2 })
})

test('registre : arguments approximatifs des outils fichiers normalisés puis validés', { skip: !registry }, async () => {
  const { ctx, file } = setup()
  const abs = file('reg.txt', lines(30))
  const byName = Object.fromEntries(tools.map((t) => [t.name, t]))
  const prepare = (name, raw) => registry.validateInput(byName[name], registry.normalizeArgs(byName[name], raw))

  const readArgs = prepare('Read', JSON.stringify({ path: abs, start_line: '5', end_line: 7 }))
  assert.deepEqual(readArgs, { file_path: abs, offset: 5, limit: 3 })
  assert.equal((await tool('Read').execute(readArgs, ctx)).output.split('\n')[0], '     5\tline 5')

  const multi = prepare('Edit', { filePath: abs, edits: JSON.stringify([{ old_str: 'line 1\n', new_str: 'first\n' }, { old_string: 'line 30', new_string: 'last', replace_all: 'false' }]) })
  assert.equal(multi.edits.length, 2)
  await run('Edit', multi, ctx)
  const text = fs.readFileSync(abs, 'utf8')
  assert.ok(text.startsWith('first\nline 2\n') && text.endsWith('last\n'))

  const nb = file('reg.ipynb', JSON.stringify(notebook(), null, 1))
  await read(nb, ctx)
  const nbArgs = prepare('NotebookEdit', { path: nb, cell_number: 1, source: 'z = 3' })
  assert.equal(nbArgs.cell_id, '1')
  await run('NotebookEdit', nbArgs, ctx)
  assert.deepEqual(JSON.parse(fs.readFileSync(nb, 'utf8')).cells[1].source, ['z = 3'])
  const delArgs = prepare('NotebookEdit', { notebook_path: nb, cell_id: 'intro', edit_mode: 'delete' })
  await run('NotebookEdit', delArgs, ctx)
  assert.equal(JSON.parse(fs.readFileSync(nb, 'utf8')).cells.length, 1)

  // old_string ou edits : vérifié par l'outil (le schéma n'exige que file_path), message explicite.
  await assert.rejects(run('Edit', prepare('Edit', { file_path: abs, new_string: 'x' }), ctx), { message: /^old_string is missing/ })
})

// ---------------------------------------------------------------------------------------
// diff.js et FileState

test('computeDiff : forme DiffData, CRLF ignoré, troncature bornée', () => {
  assert.deepEqual(computeDiff('a\r\nb\r\n', 'a\nb\n'), { hunks: [], added: 0, removed: 0, truncated: false })
  const d = computeDiff('a\nb\nc\n', 'a\nB\nc\nd\n')
  assert.deepEqual(d, {
    hunks: [{ oldStart: 1, oldLines: 3, newStart: 1, newLines: 4, lines: [' a', '-b', '+B', ' c', '+d'] }],
    added: 2,
    removed: 1,
    truncated: false,
  })
  const big = computeDiff('', lines(1000), { maxLines: 50 })
  assert.equal(big.added, 1000)
  assert.equal(big.truncated, true)
  assert.equal(big.hunks.reduce((n, h) => n + h.lines.length, 0), 50)
  assert.equal(big.hunks[0].newLines, 50)
  assert.equal(snippet('a\nb\nc\nd\n', 2, 1), '     1\ta\n     2\tb\n     3\tc')
  assert.equal(changeSnippet('x\n', ''), '(the file is now empty)')
})

test('FileState : registre par session, clé insensible à la casse sous Windows, gros fichiers', async () => {
  const store = { calls: 0, addSnapshot() { this.calls++; return true } }
  const a = getFileState('reg-1', store)
  assert.equal(getFileState('reg-1'), a)
  dropFileState('reg-1')
  assert.notEqual(getFileState('reg-1', store), a)
  dropFileState('reg-1')

  const { file } = setup()
  const abs = file('Case.txt', 'x')
  const state = new FileState({ sessionId: 'fs', store })
  state.recordRead(abs)
  if (process.platform === 'win32') assert.ok(state.hasRead(abs.toUpperCase()))
  state.forget(abs)
  assert.equal(state.hasRead(abs), false)

  // Sans id de message : pas de point de restauration.
  assert.deepEqual(state.snapshot(abs, null), { saved: false })
  const huge = file('huge.bin', Buffer.alloc(5 * 1024 * 1024 + 1))
  const r = state.snapshot(huge, 'm1')
  assert.equal(r.saved, false)
  assert.match(r.note, /5 Mo/)
  assert.equal(store.calls, 0)
  assert.deepEqual(state.snapshot(abs, 'm1'), { saved: true })
  assert.deepEqual(state.snapshot(abs, 'm1'), { saved: false })
  assert.equal(store.calls, 1)
})

test('decodeText/encodeText : aller-retour UTF-8 BOM, UTF-16 BE, Windows-1252 converti si nécessaire', () => {
  // Tous les octets non nuls : UTF-8 invalide → Windows-1252, réversible octet pour octet.
  const every = Buffer.from(Array.from({ length: 255 }, (_, i) => i + 1))
  for (const buf of [
    Buffer.from('\ufeffabc\n', 'utf8'),
    Buffer.concat([Buffer.from([0xfe, 0xff]), Buffer.from('hé\n', 'utf16le').swap16()]),
    Buffer.from('déjà\n', 'latin1'),
    every,
  ]) {
    const d = decodeText(buf)
    assert.deepEqual(encodeText(d.text, d).buffer, buf)
  }
  const cp = decodeText(Buffer.from([0x92, 0x93, 0x94, 0x85, 0x96, 0x80, 0xe9]))
  assert.equal(cp.encoding, 'windows-1252')
  assert.equal(cp.text, '’“”…–€é')
  assert.deepEqual(encodeText('é € œ', cp), { buffer: Buffer.from([0xe9, 0x20, 0x80, 0x20, 0x9c]), converted: false })
  const out = encodeText('é → €', cp)
  assert.equal(out.converted, true)
  assert.equal(out.buffer.toString('utf8'), 'é → €')
  // Un U+FEFF recopié en tête ne double pas le BOM.
  assert.deepEqual(encodeText('\ufeffx', { encoding: 'utf8', bom: true }).buffer, Buffer.from([0xef, 0xbb, 0xbf, 0x78]))
})

// ---------------------------------------------------------------------------------------
// Revue : régressions corrigées

test('Edit : gouttière de Read jamais écrite dans le fichier (new_string partiel, ligne vide, new_string seul)', async () => {
  const { ctx, file } = setup()
  const abs = file('g.py', 'def f():\n    return 1\n\nprint(f())\n')
  await read(abs, ctx)
  // Lignes recopiées (avec gouttière) mêlées à une ligne nouvelle (sans).
  const r = await run('Edit', { file_path: abs, old_string: '     1\tdef f():\n     2\t    return 1', new_string: '     1\tdef f():\n     2\t    x = 1\n    return x' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'def f():\n    x = 1\n    return x\n\nprint(f())\n')
  assert.equal(r.display.strategy, 'line-numbers')
  assert.ok(r.output.includes('Never include them in old_string or new_string.'))
  // Ligne vide recopiée dont la tabulation a disparu (« ␣␣␣␣␣4 »).
  await run('Edit', { file_path: abs, old_string: '     3\t    return x\n     4\n     5\tprint(f())', new_string: '     3\t    return x + 1\n     4\n     5\tprint(f())' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'def f():\n    x = 1\n    return x + 1\n\nprint(f())\n')
  // Gouttière dans new_string seulement.
  const only = await run('Edit', { file_path: abs, old_string: 'print(f())', new_string: '     5\tprint(f(), 2)' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'def f():\n    x = 1\n    return x + 1\n\nprint(f(), 2)\n')
  assert.equal(only.display.strategy, 'line-numbers')
  // Gouttière approximative (espaces de tête retirés) dans old_string et new_string partiel.
  await run('Edit', { file_path: abs, old_string: '1\tdef f():\n2\t    x = 1', new_string: '1\tdef f(y):\n2\t    x = y\n    x += 1' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'def f(y):\n    x = y\n    x += 1\n    return x + 1\n\nprint(f(), 2)\n')
  // Fichier contenant lui-même des lignes au format `cat -n` (fixture) : new_string intact.
  const fixture = file('fixture.txt', 'expected:\n     1\tfoo\n')
  await read(fixture, ctx)
  const kept = await run('Edit', { file_path: fixture, old_string: 'expected:', new_string: '     1\tbar' }, ctx)
  assert.equal(fs.readFileSync(fixture, 'utf8'), '     1\tbar\n     1\tfoo\n')
  assert.equal(kept.display.strategy, 'exact')
})

test('Write : sortie de Read recollée avec sa gouttière (1..N) → contenu seul écrit', async () => {
  const { ctx, root } = setup()
  const abs = path.join(root, 'pasted.js')
  const r = await run('Write', { file_path: abs, content: '     1\tconst a = 1\n     2\n     3\tconsole.log(a)\n' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'const a = 1\n\nconsole.log(a)\n')
  assert.ok(r.output.includes('the prefixes were removed before writing'))
  // Numérotation non consécutive : contenu légitime, écrit tel quel.
  const table = path.join(root, 'table.tsv')
  await run('Write', { file_path: table, content: '     1\tx\n     5\ty\n' }, ctx)
  assert.equal(fs.readFileSync(table, 'utf8'), '     1\tx\n     5\ty\n')
})

test('Edit : guillemets droits envoyés pour un fichier typographique → style du fichier conservé', async () => {
  const { ctx, file } = setup()
  const fr = file('fr.md', 'Il a dit “bonjour” et c’est tout.\n')
  await read(fr, ctx)
  const r = await run('Edit', { file_path: fr, old_string: 'Il a dit "bonjour" et c\'est tout.', new_string: 'Il a dit "salut" et c\'est fini.' }, ctx)
  assert.equal(fs.readFileSync(fr, 'utf8'), 'Il a dit “salut” et c’est fini.\n')
  assert.equal(r.display.strategy, 'quotes')

  // Zone mixte (délimiteurs de code droits + apostrophe courbe) : seule l'apostrophe est courbée.
  const py = file('msg.py', "print('It’s ok')\n")
  await read(py, ctx)
  await run('Edit', { file_path: py, old_string: "print('It's ok')", new_string: "print('It's fine')" }, ctx)
  assert.equal(fs.readFileSync(py, 'utf8'), "print('It’s fine')\n")

  // Courbes ailleurs dans le fichier, zone en guillemets droits : les courbes inventées sont redressées.
  const js = file('q2.js', '// “doc”\nconst x = "a"\n')
  await read(js, ctx)
  await run('Edit', { file_path: js, old_string: 'const x = “a”', new_string: 'const x = “b”' }, ctx)
  assert.equal(fs.readFileSync(js, 'utf8'), '// “doc”\nconst x = "b"\n')
})

test('Read/Edit : fichier Windows-1252 décodé (’ “ ” €) et réécrit dans son encodage', async () => {
  const { ctx, file } = setup()
  const abs = file('legacy.txt', Buffer.from([0x4c, 0x92, 0xe9, 0x74, 0xe9, 0x20, 0x80, 0x0d, 0x0a]))
  assert.equal((await read(abs, ctx)).output, '     1\tL’été €')
  const r = await run('Edit', { file_path: abs, old_string: 'L’été', new_string: 'L’hiver' }, ctx)
  assert.deepEqual([...fs.readFileSync(abs)], [0x4c, 0x92, 0x68, 0x69, 0x76, 0x65, 0x72, 0x20, 0x80, 0x0d, 0x0a])
  assert.ok(!r.output.includes('Windows-1252'))
  // Caractère non représentable : tout le fichier passe en UTF-8, le modèle est prévenu.
  const conv = await run('Edit', { file_path: abs, old_string: 'hiver', new_string: 'hiver →' }, ctx)
  assert.equal(fs.readFileSync(abs, 'utf8'), 'L’hiver → €\r\n')
  assert.ok(conv.output.includes('it was saved as UTF-8'))
})

test('Read : motif glob et mention @chemin', async () => {
  const { ctx, file, root } = setup()
  const app = file('src/app.js', 'x\n')
  await assert.rejects(read(path.join(root, 'src', '*.js'), ctx), (err) => {
    assert.ok(err.message.includes('not a glob pattern: list the files matching "'), err.message)
    assert.ok(err.message.includes('/src/*.js"'), err.message)
    return true
  })
  const r = await read('@src/app.js', ctx)
  assert.equal(r.display.path, app)
  assert.deepEqual(tool('Edit').target({ file_path: '@src/app.js' }, ctx), { path: app })
})

test('Read : sortie bornée sous la coupe du moteur (60 000 car.) et au contexte connu', async () => {
  const { ctx, file } = setup()
  const abs = file('dense.txt', lines(2000, (i) => `${i} ${'z'.repeat(60)}`))
  for (const [c, max] of [[ctx, 60000], [{ ...ctx, contextLength: 16384 }, 16384 + 200]]) {
    const r = await read(abs, c)
    assert.ok(r.output.length <= max, `${r.output.length} > ${max}`)
    const m = /\n\n\(Showing lines 1-(\d+) of 2000\. Use offset=(\d+) to read more\.\)$/.exec(r.output)
    assert.ok(m, r.output.slice(-120))
    assert.equal(Number(m[2]), Number(m[1]) + 1)
    assert.ok(r.output.includes(`${String(Number(m[1])).padStart(6)}\t${m[1]} `), 'dernière ligne entière')
  }
})

test('Read.normalize : plages « a-b », view_range, limit ≤ 0', () => {
  const { normalizeReadArgs } = require('../utils/code/tools/files')
  assert.deepEqual(normalizeReadArgs({ file_path: 'a', view_range: [5, 9] }), { file_path: 'a', offset: 5, limit: 5 })
  assert.deepEqual(normalizeReadArgs({ file_path: 'a', view_range: [5, -1] }), { file_path: 'a', offset: 5 })
  assert.deepEqual(normalizeReadArgs({ file_path: 'a', lines: '10-12' }), { file_path: 'a', offset: 10, limit: 3 })
  assert.deepEqual(normalizeReadArgs({ file_path: 'a', offset: '3:4' }), { file_path: 'a', offset: 3, limit: 2 })
  assert.deepEqual(normalizeReadArgs({ file_path: 'a', limit: 0 }), { file_path: 'a' })
  assert.deepEqual(normalizeReadArgs({ file_path: 'a', lines: 20 }), { file_path: 'a', lines: 20 })
})

test('Write : fichier existant vide écrit sans lecture préalable ; Edit sur fichier vide', async () => {
  const { ctx, file } = setup()
  const blank = file('touched.txt', '')
  const r = await run('Write', { file_path: blank, content: 'hi\n' }, ctx)
  assert.equal(r.output, `The file ${blank} has been overwritten successfully.`)
  assert.equal(fs.readFileSync(blank, 'utf8'), 'hi\n')

  const empty = file('empty2.txt', '')
  await read(empty, ctx)
  await assert.rejects(run('Edit', { file_path: empty, old_string: 'x', new_string: 'y' }, ctx), {
    message: 'String to replace not found in file.\nThe file is empty: use an empty old_string with the whole content as new_string (or use Write).',
  })
})

test('Edit : échec du point de restauration = fichier intact et erreur explicite', async () => {
  const { ctx, file } = setup()
  const abs = file('locked.txt', 'a\n')
  const fileState = new FileState({ sessionId: 'broken', store: { addSnapshot() { throw new Error('database is locked') } } })
  const c = { ...ctx, fileState }
  await read(abs, c)
  await assert.rejects(run('Edit', { file_path: abs, old_string: 'a', new_string: 'b' }, c), (err) => {
    assert.equal(err.message, `Cannot save the restore point of ${abs} (database is locked), so the file was not modified. Try again.`)
    return true
  })
  assert.equal(fs.readFileSync(abs, 'utf8'), 'a\n')
})

const sourceOf = (cell) => (Array.isArray(cell.source) ? cell.source.join('') : cell.source)

test('NotebookEdit : insertion après la dernière cellule par index (cell-N, N = nombre de cellules)', async () => {
  const { ctx, file } = setup()
  const abs = file('end.ipynb', JSON.stringify(notebook(), null, 1))
  await read(abs, ctx)
  await run('NotebookEdit', { notebook_path: abs, cell_id: 'cell-2', new_source: 'tail', cell_type: 'markdown', edit_mode: 'insert' }, ctx)
  const nb = JSON.parse(fs.readFileSync(abs, 'utf8'))
  assert.deepEqual(nb.cells.map((c) => sourceOf(c)), ['# Hello\nworld', 'x = 1\nprint(x + 1)', 'tail'])
})

test('FileState : stat pris avant la lecture, écriture intercalée, clear() garde les points de restauration', () => {
  const { file } = setup()
  const abs = file('race2.txt', 'old\n')
  const later = () => {
    const t = new Date(Date.now() + 10000 + Math.random() * 1000)
    fs.utimesSync(abs, t, t)
  }
  const state = new FileState({ sessionId: 'race' })

  // Contenu lu PUIS modifié avant le stat (appelant sans stat) : la taille trahit la course.
  const oldBuf = fs.readFileSync(abs)
  fs.writeFileSync(abs, 'newer!\n')
  later()
  state.recordRead(abs, { buffer: oldBuf })
  assert.throws(() => state.assertWritable(abs), { message: MODIFIED_ERROR })

  // Même taille, stat pris avant la lecture : le contenu vu par le modèle est l'ancien → refus.
  fs.writeFileSync(abs, 'aaa\n')
  const st = fs.statSync(abs)
  const seen = fs.readFileSync(abs)
  fs.writeFileSync(abs, 'bbb\n')
  later()
  state.recordRead(abs, { buffer: seen, stat: st })
  assert.throws(() => state.assertWritable(abs), { message: MODIFIED_ERROR })

  // Modifié entre le stat et la lecture : le modèle a vu la nouvelle version → accepté.
  const st2 = fs.statSync(abs)
  fs.writeFileSync(abs, 'ccc\n')
  later()
  state.recordRead(abs, { buffer: fs.readFileSync(abs), stat: st2 })
  state.assertWritable(abs)

  const store = { calls: 0, addSnapshot() { this.calls++; return true } }
  const s2 = new FileState({ sessionId: 'clear', store })
  s2.recordRead(abs)
  assert.deepEqual(s2.snapshot(abs, 'm1'), { saved: true })
  s2.clear()
  assert.equal(s2.hasRead(abs), false)
  assert.deepEqual(s2.snapshot(abs, 'm1'), { saved: false }, 'pas de second snapshot du même (tour, fichier)')
  assert.equal(store.calls, 1)
})

test('computeDiff : lignes géantes coupées dans l’aperçu, statistiques exactes', () => {
  const d = computeDiff('a\n', `${'x'.repeat(5000)}\n`)
  assert.equal(d.added, 1)
  assert.equal(d.removed, 1)
  assert.ok(d.hunks[0].lines.every((l) => l.length <= 2001 + '… [line truncated]'.length))
  assert.ok(d.hunks[0].lines.some((l) => l.endsWith('… [line truncated]')))
})

test('chemins Git Bash : /tmp des outils de fichiers = dossier temporaire ; chemins sans lecteur rattachés au lecteur', { skip: process.platform !== 'win32' && 'Windows seulement' }, async () => {
  const { normalizeInputPath } = require('../utils/code/paths')
  const { ctx, root } = setup()
  // Fichier écrit par Git Bash dans « /tmp/… » (C:\Users\…\AppData\Local\Temp\…).
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-bashtmp-'))
  try {
    fs.writeFileSync(path.join(dir, 'install.sh'), 'echo bonjour\n')
    const posix = `/tmp/${path.basename(dir)}/install.sh`
    const r = await read(posix, ctx)
    assert.match(r.output, /^ {5}1\techo bonjour/)
    // La cible vue par les permissions est la même que le fichier lu.
    assert.equal(tool('Read').target({ file_path: posix }, ctx).path, path.join(dir, 'install.sh'))
    assert.equal(normalizeInputPath('/tmp', { cwd: root, bashTmp: true }), path.normalize(os.tmpdir()).replace(/[\\/]+$/, ''))
  } finally {
    fs.rmSync(dir, { recursive: true, force: true })
  }
  // Sans l'option (analyse d'une commande PowerShell) : « /tmp » reste la racine du lecteur.
  const drive = path.parse(root).root
  assert.equal(normalizeInputPath('/tmp/x', { cwd: root }), path.join(drive, 'tmp', 'x'))
  // Chemins sans lecteur : le lecteur du dossier de base, jamais un chemin incomplet.
  assert.equal(normalizeInputPath('/Users/x', { cwd: root }), path.join(drive, 'Users', 'x'))
  assert.equal(normalizeInputPath('\\Windows', { cwd: root }), path.join(drive, 'Windows'))
  // Inchangés : /c/…, /mnt/c/…, chemin UNC.
  assert.equal(normalizeInputPath('/c/Users/x', { cwd: root, bashTmp: true }), 'C:\\Users\\x')
  assert.equal(normalizeInputPath('/mnt/d/a', { cwd: root }), 'D:\\a')
  assert.equal(normalizeInputPath('\\\\srv\\share\\f.txt', { cwd: root }), '\\\\srv\\share\\f.txt')
})
