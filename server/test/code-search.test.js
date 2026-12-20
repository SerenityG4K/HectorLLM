'use strict'

// Grep de Hector Code : chaque recherche passe par ripgrep ET par le repli JavaScript
// (HECTOR_CODE_NO_RG=1), et les deux sorties doivent être identiques. Glob et LS ont été
// retirés le 17 déc. 2026 (le modèle liste et cherche les fichiers avec le shell).

const { test, before, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-search-'))
process.env.HECTOR_DATA_DIR = path.join(tmp, 'data')
const search = require('../utils/code/tools/search')
const { Grep, getRgPath } = search

const initialNoRg = process.env.HECTOR_CODE_NO_RG
delete process.env.HECTOR_CODE_NO_RG
const RG = getRgPath()
const isWin = process.platform === 'win32'

const repo = path.join(tmp, 'repo')      // dépôt git
const plain = path.join(tmp, 'plain')    // dossier sans git, avec .gitignore
const P = (...parts) => path.join(repo, ...parts)

let clock = Date.UTC(2026, 0, 1) / 1000
function write(file, content) {
  fs.mkdirSync(path.dirname(file), { recursive: true })
  fs.writeFileSync(file, content)
  // Dates distinctes et croissantes : l'ordre par date est déterministe.
  clock += 60
  fs.utimesSync(file, clock, clock)
}

before(() => {
  write(P('.git', 'HEAD'), 'ref: refs/heads/main\n')
  write(P('.git', 'config'), '[core]\nfoo = 1\n')
  write(P('.gitignore'), 'dist/\n*.log\n!keep.log\n*.gen.js\n')
  write(P('src', 'a.js'), 'const foo = 1\nfunction bar() {\n  return foo\n}\n')
  write(P('src', 'b.ts'), 'export const Foo = 2\r\nlet x = foo(3)\r\nconst end = true\r\n')
  write(P('src', 'sub', 'c.py'), 'def foo():\n    pass\n\n\nclass Foo:\n    x = "foo"\n')
  write(P('src', 'x.gen.js'), 'foo generated\n')
  write(P('src', 'app.min.js'), 'var foo=1;\n')
  write(P('src', 'long.js'), `${'a'.repeat(1500)} needle foo ${'b'.repeat(1500)}\n`)
  write(P('src', 'multi.txt'), 'alpha\nstart one\nmiddle\nend one\ngap\ngap\nstart two\nend two\nomega\n')
  write(P('dist', 'out.js'), 'foo foo foo\n')
  write(P('app.log'), 'foo in log\n')
  write(P('keep.log'), 'foo kept\n')
  write(P('node_modules', 'lib', 'index.js'), 'module.exports = foo\n')
  write(P('.hidden', 'h.js'), 'hidden foo\n')
  write(P('nested', '.gitignore'), '*.tmp\n')
  write(P('nested', 'x.tmp'), 'foo tmp\n')
  write(P('nested', 'y.txt'), 'foo y\n')
  write(P('bin.dat'), Buffer.from([0x66, 0x00, 0x6f, 0x6f, 0x20, 0x66, 0x6f, 0x6f, 0x0a]))
  write(P('bom.txt'), Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from('foo with bom\n')]))
  write(P('utf16.txt'), Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from('utf16 foo here\r\n', 'utf16le')]))
  write(P('docs', 'README.md'), '# Foo docs\nSee foo.\n')

  write(path.join(plain, '.gitignore'), 'build/\n')
  write(path.join(plain, 'main.c'), 'int foo(void);\n')
  write(path.join(plain, 'build', 'main.o.txt'), 'foo object\n')
  for (let i = 0; i < 105; i++) write(path.join(plain, 'many', `f${String(i).padStart(3, '0')}.txt`), `file ${i}\n`)
})

after(() => {
  if (initialNoRg === undefined) delete process.env.HECTOR_CODE_NO_RG
  else process.env.HECTOR_CODE_NO_RG = initialNoRg
  const resolved = path.resolve(tmp)
  assert.equal(path.dirname(resolved), path.resolve(os.tmpdir()))
  fs.rmSync(resolved, { recursive: true, force: true })
})

const ctxFor = (cwd = repo) => ({ cwd, root: cwd, dirs: [cwd], sessionId: 'search-test' })

async function runTool(tool, input, { rg, ctx = ctxFor() }) {
  if (rg) delete process.env.HECTOR_CODE_NO_RG
  else process.env.HECTOR_CODE_NO_RG = '1'
  try {
    const prepared = tool.prepare ? await tool.prepare(input, ctx) : undefined
    return await tool.execute(input, ctx, prepared)
  } finally {
    delete process.env.HECTOR_CODE_NO_RG
  }
}

/** Même requête sur les deux moteurs : sorties identiques exigées ; renvoie celle du repli JS. */
async function both(tool, input, options = {}) {
  const js = await runTool(tool, input, { ...options, rg: false })
  if (RG) {
    const viaRg = await runTool(tool, input, { ...options, rg: true })
    assert.equal(viaRg.output, js.output, `ripgrep et repli JS divergent pour ${tool.name} ${JSON.stringify(input)}`)
    const { engine: _a, ...displayRg } = viaRg.display || {}
    const { engine: _b, ...displayJs } = js.display || {}
    assert.deepEqual(displayRg, displayJs)
  }
  return js
}

/** Même erreur (au moins le même début) sur les deux moteurs. */
async function bothReject(tool, input, pattern) {
  await assert.rejects(runTool(tool, input, { rg: false }), pattern)
  if (RG) await assert.rejects(runTool(tool, input, { rg: true }), pattern)
}

const rel = (output) => output.split(repo + path.sep).join('').split(repo).join('<repo>')

test('ripgrep est détecté (sinon seul le repli JS est vérifié)', () => {
  if (!RG) return
  assert.ok(fs.existsSync(RG))
  process.env.HECTOR_CODE_NO_RG = '1'
  assert.equal(getRgPath(), null)
  delete process.env.HECTOR_CODE_NO_RG
  assert.equal(getRgPath(), RG)
})

test('Grep files_with_matches : .gitignore, node_modules, .git, binaires ; tri par date', async () => {
  const res = await both(Grep, { pattern: 'foo' })
  const lines = rel(res.output).split('\n')
  assert.equal(lines[0], `Found ${lines.length - 1} files`)
  const files = lines.slice(1).map((l) => l.replace(/\\/g, '/'))
  // Plus récent d'abord (ordre d'écriture inverse).
  assert.deepEqual(files, ['docs/README.md', 'utf16.txt', 'bom.txt', 'nested/y.txt', '.hidden/h.js', 'keep.log', 'src/long.js', 'src/app.min.js', 'src/sub/c.py', 'src/b.ts', 'src/a.js'].filter((f) => files.includes(f)))
  for (const expected of ['src/a.js', 'src/long.js', 'src/b.ts', 'src/sub/c.py', 'keep.log', '.hidden/h.js', 'nested/y.txt', 'bom.txt', 'utf16.txt', 'docs/README.md']) assert.ok(files.includes(expected), expected)
  for (const excluded of ['dist/out.js', 'app.log', 'src/x.gen.js', 'node_modules/lib/index.js', 'nested/x.tmp', 'bin.dat', '.git/config']) assert.ok(!files.includes(excluded), excluded)
  assert.ok(path.isAbsolute(res.display.files[0]))
  assert.equal(res.display.numFiles, files.length)
})

test('Grep content : numéros de ligne, contexte -A/-B/-C et séparateurs', async () => {
  const plainRes = await both(Grep, { pattern: 'foo', path: 'src/a.js', output_mode: 'content' })
  assert.equal(rel(plainRes.output), `src${path.sep}a.js:1:const foo = 1\nsrc${path.sep}a.js:3:  return foo`)
  const ctxRes = await both(Grep, { pattern: 'return', path: 'src', output_mode: 'content', '-C': 1 })
  assert.equal(rel(ctxRes.output), [`src${path.sep}a.js-2-function bar() {`, `src${path.sep}a.js:3:  return foo`, `src${path.sep}a.js-4-}`].join('\n'))
  const after = await both(Grep, { pattern: 'def foo', path: 'src', output_mode: 'content', '-A': 1, glob: '*.py' })
  assert.match(rel(after.output), /c\.py:1:def foo\(\):\n.*c\.py-2-    pass$/)
  const noNum = await both(Grep, { pattern: 'end =', path: 'src', output_mode: 'content', '-n': false })
  assert.equal(rel(noNum.output), `src${path.sep}b.ts:const end = true`)
  const multi = await both(Grep, { pattern: '^start', path: 'src/multi.txt', output_mode: 'content', '-B': 1 })
  assert.equal(rel(multi.output).split('\n').map((l) => l.replace(/^.*multi\.txt/, '')).join('\n'), '-1-alpha\n:2:start one\n--\n-6-gap\n:7:start two')
})

test('Grep : -i, fin de ligne CRLF et fichiers UTF-16 / BOM', async () => {
  const sensitive = await both(Grep, { pattern: 'Foo', output_mode: 'count' })
  const insensitive = await both(Grep, { pattern: 'Foo', output_mode: 'count', '-i': true })
  const total = (out) => Number(/Found (\d+) total/.exec(out)[1])
  assert.ok(total(insensitive.output) > total(sensitive.output))
  const crlf = await both(Grep, { pattern: 'true$', path: 'src/b.ts', output_mode: 'content' })
  assert.match(crlf.output, /b\.ts:3:const end = true$/)
  const utf16 = await both(Grep, { pattern: 'utf16 foo', output_mode: 'content' })
  assert.match(utf16.output, /utf16\.txt:1:utf16 foo here$/)
  const bom = await both(Grep, { pattern: '^foo with bom', output_mode: 'content' })
  assert.match(bom.output, /bom\.txt:1:foo with bom$/)
})

test('Grep count : lignes par fichier et total', async () => {
  const res = await both(Grep, { pattern: 'foo', path: 'src', output_mode: 'count', '-i': true })
  const out = rel(res.output)
  assert.match(out, /sub.c\.py:3\n/)
  assert.match(out, /a\.js:2\n/)
  assert.match(out, /\n\nFound \d+ total occurrences across \d+ files\.$/)
  assert.equal(res.display.count, Number(/Found (\d+)/.exec(out)[1]))
})

test('Grep : filtres glob (liste, accolades, ancrage, négation) et type', async () => {
  const names = async (input) => (await both(Grep, { pattern: 'foo', ...input })).display.files?.map((f) => path.relative(repo, f).replace(/\\/g, '/')).sort()
  assert.deepEqual(await names({ glob: '*.js' }), ['.hidden/h.js', 'src/a.js', 'src/app.min.js', 'src/long.js'])
  assert.deepEqual(await names({ glob: '*.{ts,py}' }), ['src/b.ts', 'src/sub/c.py'])
  assert.deepEqual(await names({ glob: '*.ts *.py' }), ['src/b.ts', 'src/sub/c.py'])
  assert.deepEqual(await names({ glob: 'src/*.js' }), ['src/a.js', 'src/app.min.js', 'src/long.js'])
  assert.deepEqual(await names({ glob: 'src/**/*.py' }), ['src/sub/c.py'])
  assert.deepEqual(await names({ glob: '*.js !*.min.js' }), ['.hidden/h.js', 'src/a.js', 'src/long.js'])
  assert.deepEqual(await names({ type: 'js' }), ['.hidden/h.js', 'src/a.js', 'src/app.min.js', 'src/long.js'])
  assert.deepEqual(await names({ type: 'python' }), ['src/sub/c.py'])
  assert.deepEqual(await names({ type: '.py' }), ['src/sub/c.py'])
  assert.deepEqual(await names({ type: 'js', glob: 'src/**' }), ['src/a.js', 'src/app.min.js', 'src/long.js'])
  // Un glob ne ré-inclut pas un fichier ignoré par .gitignore.
  assert.deepEqual(await names({ glob: '*.gen.js' }), undefined)
  await bothReject(Grep, { pattern: 'foo', type: 'no such!' }, /Unknown file type/)
})

test('Grep multiline : motifs sur plusieurs lignes, comptes et contexte', async () => {
  const res = await both(Grep, { pattern: 'function bar\\(\\) \\{\\n\\s+return', output_mode: 'content', multiline: true })
  assert.equal(rel(res.output), `src${path.sep}a.js:2:function bar() {\nsrc${path.sep}a.js:3:  return foo`)
  const spans = await both(Grep, { pattern: 'start.*?end', path: 'src/multi.txt', output_mode: 'content', multiline: true })
  assert.deepEqual(spans.output.split('\n').map((l) => l.replace(/^.*multi\.txt/, '')), [':2:start one', ':3:middle', ':4:end one', ':7:start two', ':8:end two'])
  const count = await both(Grep, { pattern: 'start.*?end', path: 'src/multi.txt', output_mode: 'count', multiline: true })
  assert.match(count.output, /multi\.txt:2\n/)
  // Un « \n » dans le motif active le mode multiligne de lui-même.
  const auto = await both(Grep, { pattern: 'gap\\ngap', output_mode: 'content' })
  assert.match(auto.output, /multi\.txt:5:gap\n.*multi\.txt:6:gap/)
})

test('Grep : pagination head_limit / offset et limite par défaut', async () => {
  const all = await both(Grep, { pattern: '.', path: 'src/multi.txt', output_mode: 'content' })
  assert.equal(all.output.split('\n').length, 9)
  const page = await both(Grep, { pattern: '.', path: 'src/multi.txt', output_mode: 'content', head_limit: 3, offset: 2 })
  const lines = page.output.split('\n')
  assert.match(lines[0], /multi\.txt:3:middle$/)
  assert.match(lines[2], /multi\.txt:5:gap$/)
  assert.equal(lines.at(-1), '(Results truncated: showing lines 3-5 of 9. Call Grep again with offset=5 to see more, or narrow the search with path, glob or type.)')
  const files = await both(Grep, { pattern: 'file', path: plain, head_limit: 10 })
  assert.match(files.output, /^Found 105 files\n/)
  assert.match(files.output, /showing files 1-10 of 105\. Call Grep again with offset=10/)
  const defaults = await both(Grep, { pattern: 'file', path: plain, output_mode: 'content' })
  assert.equal(defaults.output.split('\n\n')[0].split('\n').length, 105)
  const beyond = await both(Grep, { pattern: 'foo', path: 'src/a.js', output_mode: 'content', offset: 10 })
  assert.match(beyond.output, /^No more results: offset=10 but there are only 2 lines/)
})

test('Grep : dossier ignoré ciblé explicitement, node_modules, parent .gitignore', async () => {
  const dist = await both(Grep, { pattern: 'foo', path: 'dist' })
  assert.match(dist.output, /^Found 1 file\n.*out\.js$/)
  const modules = await both(Grep, { pattern: 'foo', path: 'node_modules' })
  assert.match(modules.output, /index\.js$/)
  // .gitignore du dépôt appliqué quand on cherche dans un sous-dossier.
  const sub = await both(Grep, { pattern: 'generated', path: 'src' })
  assert.match(sub.output, /^No matches found\n/)
  // Sans dépôt git, le .gitignore est respecté aussi.
  const noGit = await both(Grep, { pattern: 'foo', path: plain })
  assert.match(noGit.output, /main\.c$/)
  assert.doesNotMatch(noGit.output, /main\.o\.txt/)
})

test('Grep sans chemin depuis un sous-dossier : le résultat dit qu’il ne couvre pas tout le projet (n° 51)', async () => {
  const sub = P('src', 'sub')
  const ctx = { cwd: sub, root: repo, dirs: [repo], sessionId: 'search-test' }
  const res = await both(Grep, { pattern: 'foo' }, { ctx })
  assert.ok(res.output.endsWith(`\n\n(Searched in the current directory ${sub}, not the whole project: the project root is ${repo}. Pass path to search elsewhere.)`), res.output)
  const none = await both(Grep, { pattern: 'zzz_nothing' }, { ctx })
  assert.match(none.output, /^No matches found[\s\S]*not the whole project: the project root is /)
  // Chemin donné, ou recherche depuis la racine : rien à signaler.
  assert.doesNotMatch((await both(Grep, { pattern: 'foo', path: sub }, { ctx })).output, /not the whole project/)
  assert.doesNotMatch((await both(Grep, { pattern: 'foo' })).output, /not the whole project/)
})

test('Grep : aucun résultat, regex invalide, look-around, chemin absent', async () => {
  const none = await both(Grep, { pattern: 'zzz_nothing_(here)' })
  assert.match(none.output, /^No matches found\n\(Searched under .*escape special characters/s)
  await bothReject(Grep, { pattern: 'foo(' }, (err) => {
    assert.match(err.message, /^Invalid regular expression "foo\(": .+\. Grep patterns are regular expressions/)
    assert.match(err.message, /"foo\\\(" to find "foo\("/)
    return true
  })
  const look = await both(Grep, { pattern: '(?<=const )foo', output_mode: 'content' })
  assert.match(look.output, /a\.js:1:const foo = 1$/)
  await bothReject(Grep, { pattern: 'foo', path: 'srcc' }, (err) => {
    assert.match(err.message, /^Path does not exist: .*srcc\. Did you mean: .*src\?/)
    return true
  })
  await bothReject(Grep, { pattern: '' }, /pattern is empty/)
})

test('Grep : lignes très longues coupées autour de la correspondance', async () => {
  const res = await both(Grep, { pattern: 'needle', output_mode: 'content' })
  assert.match(res.output, /long\.js:1:\[…\] a+ needle foo b+ \[…\d+ more characters\]$/)
  assert.ok(res.output.length < 800)
})

test('Grep : tolérance des arguments (texte, synonymes, "null")', async () => {
  const input = Grep.normalize({ pattern: 'foo', output_mode: 'files', '-A': '2', '-i': 'true', path: 'null', glob: ['*.ts', '*.py'] })
  assert.equal(input.output_mode, 'files_with_matches')
  assert.equal(input['-A'], 2)
  assert.equal(input['-i'], true)
  assert.equal(input.path, undefined)
  assert.equal(input.glob, '*.ts *.py')
  const res = await both(Grep, input)
  assert.match(res.output, /^Found 2 files/)
  for (const alias of ['query', 'regex', 'include', 'case_insensitive', 'context']) assert.ok(Grep.aliases[alias], alias)
  assert.deepEqual(Grep.target({ pattern: 'x', path: 'src' }, ctxFor()), { path: P('src') })
})

test('annulation : un signal déjà levé interrompt la recherche', async () => {
  const controller = new AbortController()
  controller.abort()
  const ctx = { ...ctxFor(), signal: controller.signal }
  for (const rg of RG ? [true, false] : [false]) {
    await assert.rejects(runTool(Grep, { pattern: 'foo' }, { rg, ctx }), { name: 'AbortError' })
  }
})

test('contrat des outils : noms, schémas, lecture seule', () => {
  assert.deepEqual(search.tools.map((t) => t.name), ['Grep'])
  for (const tool of search.tools) {
    assert.equal(tool.kind, 'read')
    assert.equal(tool.readOnly, true)
    assert.equal(tool.inputSchema.type, 'object')
    assert.equal(tool.inputSchema.additionalProperties, false)
    assert.ok(tool.description.length > 100)
    assert.ok(tool.label && typeof tool.execute === 'function')
  }
  assert.deepEqual(Grep.inputSchema.required, ['pattern'])
  for (const key of ['pattern', 'path', 'glob', 'type', 'output_mode', '-A', '-B', '-C', '-n', '-i', 'multiline', 'head_limit', 'offset']) assert.ok(Grep.inputSchema.properties[key], key)
})
