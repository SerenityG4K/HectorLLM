'use strict'

// Mises à jour par GitHub Releases (utils/update.js) contre une fausse API GitHub locale :
// dernière version lue, comparaison des versions, archive téléchargée, empreinte vérifiée,
// décompressée et prête ; empreinte fausse refusée ; aucune version publiée.

const test = require('node:test')
const assert = require('node:assert')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const crypto = require('node:crypto')
const { execFileSync } = require('node:child_process')

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-update-'))
process.env.HECTOR_DATA_DIR = dataDir
process.env.HECTOR_UPDATE_REPO = 'exemple/HectorLLM'

const tar = (() => {
  const sys = path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe')
  return fs.existsSync(sys) ? sys : 'tar'
})()

/** Archive d'une version : dossier HectorLLM\ avec l'exécutable, Node et le serveur. */
function makeZip(dir, version) {
  const app = path.join(dir, 'src', 'HectorLLM')
  fs.mkdirSync(path.join(app, 'server'), { recursive: true })
  fs.writeFileSync(path.join(app, 'HectorLLM.exe'), `exe ${version}`)
  fs.writeFileSync(path.join(app, 'node.exe'), 'node')
  fs.writeFileSync(path.join(app, 'server', 'index.js'), '// serveur')
  const zip = path.join(dir, `HectorLLM-${version}-windows-x64.zip`)
  execFileSync(tar, ['-a', '-cf', zip, '-C', path.join(dir, 'src'), 'HectorLLM'])
  return zip
}

async function fakeGithub(t, { version, badSum = false, none = false }) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-update-gh-'))
  const zip = makeZip(dir, version)
  const bytes = fs.readFileSync(zip)
  const sum = badSum ? 'a'.repeat(64) : crypto.createHash('sha256').update(bytes).digest('hex')
  const name = path.basename(zip)
  const server = http.createServer((req, res) => {
    const base = `http://127.0.0.1:${server.address().port}`
    if (req.url === '/repos/exemple/HectorLLM/releases/latest') {
      if (none) return res.writeHead(404).end('{}')
      res.setHeader('content-type', 'application/json')
      return res.end(JSON.stringify({
        tag_name: `v${version}`, name: `HectorLLM ${version}`, body: '## Nouveautés\n- Une chose', html_url: `https://github.com/exemple/HectorLLM/releases/tag/v${version}`, published_at: '2026-12-20T10:00:00Z',
        assets: [
          { name, size: bytes.length, browser_download_url: `${base}/dl/${name}` },
          { name: `${name}.sha256`, size: 80, browser_download_url: `${base}/dl/${name}.sha256` },
        ],
      }))
    }
    if (req.url === `/dl/${name}`) return res.writeHead(200, { 'content-length': bytes.length }).end(bytes)
    if (req.url === `/dl/${name}.sha256`) return res.end(`${sum}  ${name}\n`)
    res.writeHead(404).end()
  })
  await new Promise((r) => server.listen(0, '127.0.0.1', r))
  process.env.HECTOR_UPDATE_API = `http://127.0.0.1:${server.address().port}`
  t.after(() => { server.close(); fs.rmSync(dir, { recursive: true, force: true }) })
}

function fresh() {
  delete require.cache[require.resolve('../utils/update')]
  return require('../utils/update')
}

async function until(update, states) {
  for (let i = 0; i < 200; i++) {
    const s = update.snapshot()
    if (states.includes(s.download.state)) return s
    await new Promise((r) => setTimeout(r, 25))
  }
  throw new Error('délai dépassé')
}

test.after(() => fs.rmSync(dataDir, { recursive: true, force: true }))

test('versions : comparaison, préfixe v, pré-versions ramenées à leur base', () => {
  const { compareVersions, parseVersion } = fresh()
  assert.equal(compareVersions('v0.2.0', '0.1.9'), 1)
  assert.equal(compareVersions('0.1.0', 'v0.1.0'), 0)
  assert.equal(compareVersions('0.10.0', '0.9.3'), 1)
  assert.equal(compareVersions('1.0.0', '1.0.1'), -1)
  assert.deepEqual(parseVersion('2.3.4-beta.1'), [2, 3, 4])
  assert.equal(parseVersion('n’importe quoi'), null)
})

test('nouvelle version : lue, téléchargée, empreinte vérifiée, décompressée et prête', async (t) => {
  await fakeGithub(t, { version: '0.2.0' })
  const update = fresh()
  const s = await update.check({ current: '0.1.0' })
  assert.equal(s.error, null)
  assert.equal(s.available, true)
  assert.equal(s.latest.version, '0.2.0')
  assert.match(s.latest.notes, /Nouveautés/)
  assert.equal(s.latest.asset.name, 'HectorLLM-0.2.0-windows-x64.zip')
  await update.download()
  const done = await until(update, ['ready', 'error'])
  assert.equal(done.download.state, 'ready', done.download.error)
  assert.equal(fs.readFileSync(path.join(done.download.dir, 'HectorLLM.exe'), 'utf8'), 'exe 0.2.0')
  assert.ok(fs.existsSync(path.join(done.download.dir, 'server', 'index.js')))
  assert.ok(!fs.existsSync(path.join(dataDir, 'updates', '0.2.0', 'HectorLLM-0.2.0-windows-x64.zip')), 'archive effacée une fois décompressée')
  // Relu par un serveur qui redémarre : la version téléchargée est prête tout de suite.
  const again = fresh()
  const s2 = await again.check({ current: '0.1.0' })
  assert.equal(s2.download.state, 'ready')
  // L'application à jour : plus rien à proposer.
  const s3 = await again.check({ current: '0.2.0' })
  assert.equal(s3.available, false)
  await assert.rejects(() => again.download(), /Aucune mise à jour/)
})

test('empreinte fausse : refusée, rien de décompressé', async (t) => {
  await fakeGithub(t, { version: '0.3.0', badSum: true })
  const update = fresh()
  assert.equal((await update.check({ current: '0.1.0' })).available, true)
  await update.download()
  const done = await until(update, ['ready', 'error'])
  assert.equal(done.download.state, 'error')
  assert.match(done.download.error, /empreinte de l’archive ne correspond pas/)
  assert.ok(!fs.existsSync(path.join(dataDir, 'updates', '0.3.0')))
})

test('aucune version publiée : rien à proposer, pas d’erreur', async (t) => {
  await fakeGithub(t, { version: '0.2.0', none: true })
  const update = fresh()
  const s = await update.check({ current: '0.1.0' })
  assert.equal(s.latest, null)
  assert.equal(s.available, false)
  assert.equal(s.error, null)
  assert.ok(s.checkedAt)
})

test('activité : sessions, réponses et commandes en cours, dites avec l’état', async () => {
  const update = fresh()
  const runtime = require('../utils/code/runtime')
  const runtimeState = require('../utils/runtimeState')
  const background = require('../utils/code/background')
  assert.deepEqual(update.snapshot().activity, { sessions: 0, chats: 0, commands: 0, servers: [] })
  const run = runtime.startRun('s-maj')
  runtimeState.beginChat()
  const tasks = background.forSession('s-maj')
  tasks.tasks.set('t1', { id: 't1', status: 'running' })
  tasks.tasks.set('t2', { id: 't2', status: 'completed' })
  assert.deepEqual(update.snapshot().activity, { sessions: 1, chats: 1, commands: 1, servers: [] })
  tasks.tasks.clear()
  runtimeState.endChat()
  run.finish()
  assert.deepEqual(update.snapshot().activity, { sessions: 0, chats: 0, commands: 0, servers: [] })
})

test('activité : un serveur d’aperçu lancé par Hector Code compte jusqu’à son arrêt', async (t) => {
  const update = fresh()
  const preview = require('../utils/code/preview')
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-update-preview-'))
  t.after(async () => {
    await preview.stopAll()
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 })
  })
  const port = await new Promise((resolve) => {
    const s = http.createServer().listen(0, '127.0.0.1', () => {
      const free = s.address().port
      s.close(() => resolve(free))
    })
  })
  fs.writeFileSync(path.join(root, 'web.js'), `require('node:http').createServer((q, r) => r.end('ok')).listen(${port}, '127.0.0.1')`)
  fs.mkdirSync(path.join(root, '.hector'))
  fs.writeFileSync(path.join(root, '.hector', 'launch.json'), JSON.stringify({ configurations: [{ name: 'web', runtimeExecutable: 'node', runtimeArgs: ['web.js'], port }] }))
  const { server } = await preview.start({ root })
  assert.equal(server.status, 'running')
  assert.deepEqual(update.snapshot().activity, { sessions: 0, chats: 0, commands: 0, servers: ['web'] })
  await preview.stop(server.id)
  assert.deepEqual(update.snapshot().activity.servers, [])
})
