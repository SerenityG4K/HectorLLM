'use strict'

// Lecture des fichiers audio et vidéo par Read : reconnaissance vocale et extraction simulées,
// puis les vrais décodeurs quand ils sont là (exécutable de développement, ffmpeg).

const { test, after, beforeEach } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { spawnSync } = require('node:child_process')

// Dossier jetable : aucun accès aux données réelles de l'utilisateur.
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-media-'))
process.env.HECTOR_DATA_DIR = path.join(tmp, 'data')
process.env.HECTOR_CLIENT_PREFS = path.join(tmp, 'prefs.json')
delete process.env.HECTOR_CLIENT_EXE

const { tools } = require('../utils/code/tools/files')
const { normalizeArgs } = require('../utils/code/tools')
const media = require('../utils/media')
const extractor = require('../utils/media/extract')
const { parseTime, clock, clocks } = require('../utils/media/time')

const Read = tools.find((t) => t.name === 'Read')
const PATH = process.env.PATH
const devExe = path.join(__dirname, '..', '..', 'client', 'target', 'debug', 'HectorLLM.exe')
const ffmpeg = extractor.findFfmpeg()

after(() => {
  assert.equal(path.dirname(path.resolve(tmp)), path.resolve(os.tmpdir()))
  fs.rmSync(tmp, { recursive: true, force: true })
})

// --- Matériel --------------------------------------------------------------------------------------

/** WAV 16 bits à 44,1 kHz stéréo : une sinusoïde de 440 Hz. */
function wav(seconds) {
  const rate = 44100
  const n = Math.round(rate * seconds)
  const data = Buffer.alloc(n * 4)
  for (let i = 0; i < n; i++) {
    const v = Math.round(Math.sin((i * 440 * 2 * Math.PI) / rate) * 12000)
    data.writeInt16LE(v, i * 4)
    data.writeInt16LE(v, i * 4 + 2)
  }
  const head = Buffer.alloc(44)
  head.write('RIFF', 0, 'latin1')
  head.writeUInt32LE(36 + data.length, 4)
  head.write('WAVEfmt ', 8, 'latin1')
  head.writeUInt32LE(16, 16)
  head.writeUInt16LE(1, 20)
  head.writeUInt16LE(2, 22)
  head.writeUInt32LE(rate, 24)
  head.writeUInt32LE(rate * 4, 28)
  head.writeUInt16LE(4, 32)
  head.writeUInt16LE(16, 34)
  head.write('data', 36, 'latin1')
  head.writeUInt32LE(data.length, 40)
  return Buffer.concat([head, data])
}

let state
/** Dossiers de travail laissés par ce test. */
const leftovers = () => fs.readdirSync(os.tmpdir()).filter((n) => n.startsWith('hector-media-') && !state.before.has(n))

beforeEach(() => {
  state = {
    ready: true, supported: true, language: 'fr', calls: [], extractions: [], fail: null, before: new Set(),
    // Enregistrement simulé.
    recording: { durationMs: 192_000, hasAudio: true, hasVideo: true, width: 1920, height: 1080 },
    segments: [{ start: 0, end: 4.2, text: ' Bonjour à tous. ' }, { start: 4.2, end: 65, text: 'On commence.' }, { start: 65, end: 70, text: 'Fin.' }],
  }
  state.before = new Set(fs.readdirSync(os.tmpdir()).filter((n) => n.startsWith('hector-media-')))
  process.env.PATH = PATH
  delete process.env.HECTOR_CLIENT_EXE
  media._deps.speech = () => ({
    status: () => ({ supported: state.supported, model: 'petit', language: state.language }),
    ready: () => state.ready,
    async transcribeFile(file, options) {
      state.calls.push({ file, language: options.language, bytes: fs.statSync(file).size })
      options.onProgress?.(0.5)
      if (state.fail) throw state.fail
      return { text: '', language: 'fr', durationMs: 0, segments: state.segments }
    },
  })
  media._deps.extract = async (request) => {
    state.extractions.push(request)
    const { hasAudio, hasVideo, durationMs } = state.recording
    const audio = request.audio && hasAudio ? path.join(request.dir, 'audio.wav') : null
    if (audio) fs.writeFileSync(audio, 'RIFF')
    const n = hasVideo ? Math.min(request.frames, 3) : 0
    const frames = Array.from({ length: n }, (_, i) => ({ path: path.join(request.dir, `frame-${i}.jpg`), timeMs: (request.start + i * 30) * 1000 }))
    for (const f of frames) fs.writeFileSync(f.path, `image ${f.timeMs}`)
    return { ...state.recording, durationMs, audio, frames }
  }
})

let seq = 0
function setup(name, content = 'x') {
  const root = fs.mkdtempSync(path.join(tmp, `root${++seq}-`))
  const file = path.join(root, name)
  fs.writeFileSync(file, content)
  const progress = []
  const ctx = { sessionId: `m${seq}`, root, dirs: [root], cwd: root, settings: {}, contextLength: 131072, progress: (p) => progress.push(p.display) }
  const read = (extra = {}, more = {}) => {
    const input = normalizeArgs(Read, { file_path: file, ...extra })
    return Read.execute(input, { ...ctx, ...more })
  }
  return { root, file, read, progress }
}

// --- Instants ---------------------------------------------------------------------------------------

test('time : écritures acceptées et erreurs utiles', () => {
  for (const [text, start, end] of [
    ['1:00-3:30', 60, 210], ['12:30-', 750, null], ['-2:00', 0, 120], ['0:45', 45, 55], ['90', 90, 100], ['90s', 90, 100],
    ['1h02m03s - 1h05m', 3723, 3900], ['1:00 to 3:30', 60, 210], ['1:02:03.5–1:02:09', 3723.5, 3729],
    ['00:01:00,500 --> 00:02:00', 60.5, 120], ['3 minutes to end', 180, null],
  ]) assert.deepEqual(parseTime(text), { start, end }, text)
  for (const bad of ['', '-', 'abc', '1-2-3', '3:00-1:00', '5 m 3']) assert.throws(() => parseTime(bad), /^Error: Invalid time ".*e\.g\. time: "1:00-3:30"/)
  assert.deepEqual([clock(75.4), clock(3725), clock(5, { pad: true })], ['1:15', '1:02:05', '00:05'])
  assert.deepEqual(clocks([2, 65]), ['00:02', '01:05'])
  assert.deepEqual(clocks([0.3, 0.96, 1.5]), ['00:00.3', '00:01.0', '00:01.5'])
})

test('time : autres façons de le donner, sans toucher aux lignes d’un texte', () => {
  const time = (args) => normalizeArgs(Read, { file_path: 'a.mp4', ...args }).time
  assert.equal(time({ start_time: '1:00', end_time: '3:30' }), '1:00-3:30')
  assert.equal(time({ start: 60 }), '60-')
  assert.equal(time({ end_time: 30 }), '0-30')
  assert.equal(time({ time: [60, 210] }), '60-210')
  assert.equal(time({ time: { start: 60, end: 90 } }), '60-90')
  assert.equal(time({ timestamp: '0:45' }), '0:45')
  assert.equal(time({ range: '1:00-3:30' }), '1:00-3:30')
  assert.deepEqual(normalizeArgs(Read, { file_path: 'a.js', start: 5, end: 9 }), { file_path: 'a.js', offset: 5, limit: 5 })
  assert.deepEqual(normalizeArgs(Read, { file_path: 'a.js', range: '10:20' }), { file_path: 'a.js', offset: 10, limit: 11 })
})

// --- Résultat ---------------------------------------------------------------------------------------

test('vidéo : durée, images datées, transcription horodatée ; rien ne reste', async () => {
  const { file, read, progress } = setup('réunion.mp4')
  const r = await read()
  assert.equal(r.output, [
    `Video file ${file} (1 bytes): 3:12 long, 1920x1080.`,
    '3 pictures of the video, taken at 00:00, 00:30, 01:00, in this order (shown to you as images if the model supports vision).',
    '',
    'Transcript (language: fr), each line with its time in the file:',
    '[00:00] Bonjour à tous.',
    '[00:04] On commence.',
    '[01:05] Fin.',
  ].join('\n'))
  assert.deepEqual(r.images, ['image 0', 'image 30000', 'image 60000'].map((t) => `data:image/jpeg;base64,${Buffer.from(t).toString('base64')}`))
  assert.deepEqual(r.display, {
    path: file, displayPath: 'réunion.mp4', kind: 'video', startLine: null, endLine: null, totalLines: null, size: 1,
    durationMs: 192_000, part: null, width: 1920, height: 1080, images: 3, transcript: 'ok', language: 'fr',
  })
  assert.deepEqual(progress.map((d) => [d.kind, d.stage, d.progress]), [['video', 'extract', null], ['video', 'transcribe', 0], ['video', 'transcribe', 0.5]])
  // Budget d'images des PDF, 30 minutes au plus, langue du réglage.
  const [x] = state.extractions
  assert.deepEqual([x.start, x.end, x.frames, x.audio], [0, 1800, 20, true])
  assert.equal(state.calls[0].language, 'fr')
  assert.deepEqual(leftovers(), [])
})

test('audio : pas d’image demandée ; extrait décalé', async () => {
  state.recording = { durationMs: 192_000, hasAudio: true, hasVideo: false, width: 0, height: 0 }
  const { file, read } = setup('voix.MP3')
  const r = await read({ time: '1:00-2:30' })
  assert.equal(r.output, `Audio file ${file} (1 bytes): 3:12 long. Part read: 1:00-2:30.\n\nTranscript (language: fr), each line with its time in the file:\n[01:00] Bonjour à tous.\n[01:04] On commence.\n[02:05] Fin.`)
  assert.equal(r.images, undefined)
  assert.deepEqual([r.display.kind, r.display.part, r.display.width], ['audio', { start: 60, end: 150 }, null])
  assert.deepEqual([state.extractions[0].start, state.extractions[0].end, state.extractions[0].frames], [60, 150, 0])
})

test('long enregistrement : le début, puis la suite', async () => {
  state.recording.durationMs = 45 * 60_000
  const { read } = setup('long.mkv')
  const r = await read()
  assert.match(r.output, /45:00 long, 1920x1080\. Part read: 0:00-30:00\./)
  assert.ok(r.output.endsWith('(Read up to 30:00 of 45:00: one call reads at most 30 minutes. Use time: "30:00-" to read on.)'))
  const next = await read({ time: '30:00-' })
  assert.match(next.output, /Part read: 30:00-45:00\./)
  assert.ok(!next.output.includes('read on'))
  assert.match(next.output, /\[31:05\] Fin\./)
  // Un extrait plus long que la limite est coupé aussi ; demandé en entier, il ne dit rien.
  assert.match((await read({ time: '5:00-44:00' })).output, /Part read: 5:00-35:00\.[^]*Use time: "35:00-"/)
  assert.ok(!(await read({ time: '5:00-10:00' })).output.includes('read on'))
})

test('transcription trop longue : coupée à une phrase, avec la suite', async () => {
  state.recording = { durationMs: 20 * 60_000, hasAudio: true, hasVideo: false, width: 0, height: 0 }
  state.segments = Array.from({ length: 240 }, (_, i) => ({ start: i * 5, end: i * 5 + 5, text: `phrase ${i} ${'mot '.repeat(20)}` }))
  const { read } = setup('cours.wav')
  const r = await read({}, { contextLength: 8192 })
  const cut = /\(The transcript stops at (\d+:\d\d): one result cannot hold more\. Use time: "(\d+:\d\d)-" to read on\.\)$/.exec(r.output)
  assert.ok(cut, r.output.slice(-200))
  assert.ok(r.output.length < 20_000)
  // La suite vient du cache, sans nouveau calcul.
  const next = await read({ time: `${cut[2]}-` }, { contextLength: 8192 })
  assert.match(next.output, new RegExp(`file:\n\\[0?${cut[2]}\\] phrase`))
  assert.equal(state.calls.length, 1)
})

test('son coupé avant la fin (fichier abîmé, piste plus courte) : le résultat le dit, cache compris', async () => {
  state.segments = [{ start: 0, end: 4, text: 'Bonjour.' }]
  // Son extrait de 21 s, pour un enregistrement de 3 min 12.
  const extract = media._deps.extract
  media._deps.extract = async (request) => {
    const r = await extract(request)
    if (r.audio) fs.writeFileSync(r.audio, Buffer.alloc(44 + 21 * 32000))
    return r
  }
  const { read } = setup('coupé.mkv')
  const note = /\n\(The sound stops at 0:21: the file may be damaged or cut, or silent after that\.\)$/
  assert.match((await read()).output, note)
  assert.match((await read()).output, note)
  assert.equal(state.calls.length, 1)
  assert.ok(!(await read({ time: '0:00-0:20' })).output.includes('sound stops'))
  // Rien d'entendu du tout dans la partie demandée : même avis.
  state.segments = []
  assert.match((await setup('coupé 2.mkv').read({ time: '1:00-3:00' })).output, /No speech was recognized[^]*The sound stops at 1:21/)
})

test('sans reconnaissance vocale : durée et images quand même, et la marche à suivre', async () => {
  state.ready = false
  const { read } = setup('a.mp4')
  const r = await read()
  assert.match(r.output, /3:12 long[^]*3 pictures[^]*No transcript: speech recognition is not installed[^]*\nNext: .*Réglages › Voix/)
  assert.deepEqual([r.display.transcript, r.images.length, state.extractions[0].audio, state.calls.length], ['not_installed', 3, false, 0])
  // Module absent ou système sans moteur : pareil, sans proposer une installation impossible.
  state.supported = false
  assert.match((await read()).output, /has no speech recognition for this system/)
  media._deps.speech = () => { throw new Error('absent') }
  assert.equal((await read()).display.transcript, 'not_installed')
})

test('vidéo sans son, silence, échec de la transcription', async () => {
  const { read } = setup('b.webm')
  state.fail = new Error('Le moteur s’est arrêté.')
  const failed = await read()
  assert.match(failed.output, /3 pictures[^]*No transcript, what is said is unknown: Le moteur s’est arrêté\./)
  state.fail = null
  state.segments = []
  assert.match((await read()).output, /No speech was recognized in it \(silence, music or noise\)\./)
  state.recording.hasAudio = false
  const mute = await read({ time: '0:10-0:20' })
  assert.match(mute.output, /1920x1080, no sound\. Part read: 0:10-0:20\./)
  assert.ok(!/ranscript/.test(mute.output))
})

test('cache : même passage ou partie sans nouveau calcul ; refait si le fichier ou le modèle change', async () => {
  const { file, read } = setup('c.mp4')
  await read()
  const again = await read()
  assert.match(again.output, /\[01:05\] Fin\./)
  assert.deepEqual([state.calls.length, state.extractions[1].audio, again.images.length], [1, false, 3])
  // Le segment de 61 s n'est pas horodaté : on ne découpe pas dedans.
  await read({ time: '1:00-1:30' })
  assert.equal(state.calls.length, 2)
  state.language = 'en'
  await read()
  assert.equal(state.calls.length, 3)
  state.language = 'fr'
  fs.writeFileSync(file, 'autre contenu')
  await read()
  assert.equal(state.calls.length, 4)
  // Le texte seul est gardé, dans les données de l'application.
  const dir = path.join(process.env.HECTOR_DATA_DIR, 'speech', 'cache')
  assert.ok(fs.readdirSync(dir).every((n) => /^[0-9a-f]{40}\.json$/.test(n)))
})

test('cache : un son relu ne lance plus aucun programme', async () => {
  state.recording = { durationMs: 70_000, hasAudio: true, hasVideo: false, width: 0, height: 0 }
  state.segments = [{ start: 0, end: 10, text: 'un' }, { start: 10, end: 20, text: 'deux' }, { start: 60, end: 70, text: 'trois' }]
  const { read } = setup('d.ogg')
  await read()
  const part = await read({ time: '0:12-0:40' })
  assert.match(part.output, /Part read: 0:12-0:40\.[^]*file:\n\[00:10\] deux$/)
  assert.deepEqual([state.calls.length, state.extractions.length], [1, 1])
})

test('erreurs : après la fin, fichier vide, time ou pages mal placés', async () => {
  const { root, read } = setup('e.mp4')
  media._deps.extract = async () => ({ ...state.recording, audio: null, frames: [] })
  await assert.rejects(read({ time: '5:00-6:00' }), /^Error: time starts at 5:00, but this recording is 3:12 long: choose a time before that\.$/)
  await assert.rejects(read({ time: 'le début' }), /^Error: Invalid time "le début": use minutes:seconds/)
  await assert.rejects(read({ pages: '1' }), /pages only applies to PDF files/)
  await assert.rejects(setup('vide.mp3', '').read(), /is an empty file \(0 bytes\)/)
  const text = path.join(root, 'a.txt')
  fs.writeFileSync(text, 'bonjour')
  await assert.rejects(read({ file_path: text, time: '1:00' }), /time only applies to audio and video files/)
  fs.writeFileSync(path.join(root, 'a.zip'), 'PK')
  await assert.rejects(read({ file_path: path.join(root, 'a.zip') }), /\(\.zip, .*audio, video and Jupyter notebooks/)
})

test('échec de l’extraction : fichier nommé, dossier de travail effacé, suivant lu', async () => {
  const { file, read } = setup('f.mp4')
  const works = media._deps.extract
  media._deps.extract = async () => { throw new Error('moov atom not found') }
  await assert.rejects(read(), (err) => err.message === `Cannot read video file ${file}: moov atom not found.`)
  assert.deepEqual(leftovers(), [])
  media._deps.extract = works
  assert.equal((await read()).display.kind, 'video')
})

test('arrêt du tour : pendant la transcription et avant de commencer', async () => {
  const { read } = setup('g.mp4')
  const stop = new AbortController()
  const plain = media._deps.speech()
  media._deps.speech = () => ({ ...plain, transcribeFile: (_, { signal }) => new Promise((_ok, no) => { signal.addEventListener('abort', () => no(Object.assign(new Error('x'), { name: 'AbortError' }))); stop.abort() }) })
  await assert.rejects(read({}, { signal: stop.signal }), { name: 'AbortError' })
  await assert.rejects(read({}, { signal: stop.signal }), { name: 'AbortError' })
  assert.deepEqual([leftovers(), state.extractions.length], [[], 1])
})

// --- Programmes ---------------------------------------------------------------------------------------

const alive = (pid) => { try { process.kill(pid, 0); return true } catch { return false } }

test('un programme est arrêté avec le tour, ou s’il traîne', async () => {
  const pidFile = path.join(tmp, 'pid')
  const script = `require('fs').writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setInterval(() => {}, 1000)`
  const started = () => fs.existsSync(pidFile) && fs.readFileSync(pidFile, 'utf8')
  const attempt = async (mode, timeoutMs) => {
    fs.rmSync(pidFile, { force: true })
    const stop = new AbortController()
    let over = false
    const outcome = assert.rejects(extractor.run(process.execPath, ['-e', script], { signal: stop.signal, timeoutMs }), mode === 'abort' ? { name: 'AbortError' } : /took too long/).finally(() => { over = true })
    while (!over && !started()) await new Promise((r) => setTimeout(r, 20))
    if (mode === 'abort') stop.abort()
    await outcome
    return Number(started())
  }
  assert.equal(alive(await attempt('abort', 60_000)), false)
  // Machine chargée : arrêté avant d'avoir démarré, le programme n'apprend rien ; plus de temps.
  let pid = 0
  for (let ms = 1500; !pid && ms < 100_000; ms *= 4) pid = await attempt('timeout', ms)
  assert.ok(pid && !alive(pid))
  await assert.rejects(extractor.run(path.join(tmp, 'absent.exe'), []), { code: 'ENOENT' })
})

test('ce que ffmpeg dit d’un fichier : durée, pistes, pochette ignorée, taille affichée', () => {
  const probe = (...lines) => extractor.parseProbe(lines.join('\n'))
  assert.deepEqual(probe(
    '  Duration: 00:01:02.50, start: 0.000000, bitrate: 1205 kb/s',
    '  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(progressive), 1920x1080 [SAR 1:1 DAR 16:9], 1000 kb/s, 30 fps',
    '      Side data:', '        displaymatrix: rotation of -90.00 degrees',
    '  Stream #0:1[0x2](eng): Audio: aac (LC) (mp4a / 0x6134706D), 48000 Hz, stereo, fltp, 128 kb/s',
  ), { durationMs: 62_500, hasAudio: true, hasVideo: true, width: 1080, height: 1920 })
  assert.deepEqual(probe(
    '  Duration: N/A, bitrate: N/A',
    '  Stream #0:0: Audio: mp3, 44100 Hz, stereo, fltp, 320 kb/s',
    '  Stream #0:1: Video: mjpeg (Baseline), yuvj420p(pc), 600x600 [SAR 1:1 DAR 1:1], 90k tbr (attached pic)',
  ), { durationMs: null, hasAudio: true, hasVideo: false, width: 0, height: 0 })
  assert.equal(probe('  Stream #0:0: Video: mpeg2video, yuv420p(tv), 720x576 [SAR 64:45 DAR 16:9], 25 fps').width, 1024)
})

test('une liste de lecture déguisée n’atteint aucun décodeur ; sans décodeur, l’erreur le dit', async () => {
  media._deps.extract = extractor.extract
  await assert.rejects(setup('piège.mp4', '#EXTM3U\n#EXTINF:3,\nC:/secret.wav\n').read(), /Cannot read video file .*: it holds text, not a recording/)
  process.env.PATH = tmp
  await assert.rejects(setup('a.wav', wav(0.2)).read(), /nothing on this computer can decode it.*ffmpeg must be installed/)
})

/** Lecture par les vrais décodeurs, dans un dossier au nom difficile. */
async function realAudio() {
  media._deps.extract = extractor.extract
  const { file, read } = setup('été #1 100%.wav', wav(4))
  const r = await read({ time: '0:01-0:03' })
  assert.match(r.output, /\(\d{6} bytes\): 0:04 long\. Part read: 0:01-0:03\./)
  assert.deepEqual([r.display.kind, r.display.durationMs], ['audio', 4000])
  // 2 s à 16 kHz, mono, 16 bits.
  assert.ok(Math.abs(state.calls[0].bytes - 44 - 64_000) < 2_000, String(state.calls[0].bytes))
  assert.deepEqual(leftovers(), [])
  fs.writeFileSync(file, Buffer.from(Array.from({ length: 5000 }, (_, i) => (i * 7919) >> 3 & 255)))
  await assert.rejects(read(), /Cannot read audio file/)
}

test('vrai son par l’application', { skip: !(process.platform === 'win32' && fs.existsSync(devExe)) && 'exécutable de développement absent' }, async () => {
  process.env.HECTOR_CLIENT_EXE = devExe
  process.env.PATH = tmp
  await realAudio()
})

test('vrai son par ffmpeg', { skip: !ffmpeg && 'ffmpeg absent' }, realAudio)

/** MP3 muet de 104,5 s : 400 trames à 320 kbit/s, puis 3600 à 32, sans en-tête qui le dise. */
function variableMp3() {
  const frame = (rate, size) => { const b = Buffer.alloc(size); b.set([0xff, 0xfb, rate << 4, 0xc4]); return b }
  return Buffer.concat([...Array(400).fill(frame(14, 1044)), ...Array(3600).fill(frame(1, 104))])
}

/** Sa durée estimée d'après le débit (20 s) est fausse, et un saut tomberait à côté. */
async function bareStream() {
  media._deps.extract = extractor.extract
  const { read } = setup('note.mp3', variableMp3())
  const seconds = () => (state.calls.at(-1).bytes - 44) / 32000
  const whole = await read()
  assert.match(whole.output, /: 1:44 long\.\n/)
  assert.ok(Math.abs(seconds() - 104.5) < 0.5, String(seconds()))
  // Autre fichier : rien ne vient du cache.
  const part = await setup('note 2.mp3', variableMp3()).read({ time: '1:00-1:30' })
  assert.match(part.output, /: 1:44 long\. Part read: 1:00-1:30\./)
  assert.ok(Math.abs(seconds() - 30) < 0.1, String(seconds()))
  await assert.rejects(setup('note 3.mp3', variableMp3()).read({ time: '3:00-' }), /time starts at 3:00, but this recording is 1:44 long/)
}

test('MP3 à débit variable sans index, par l’application', { skip: !(process.platform === 'win32' && fs.existsSync(devExe)) && 'exécutable de développement absent' }, async () => {
  process.env.HECTOR_CLIENT_EXE = devExe
  process.env.PATH = tmp
  await bareStream()
})

test('MP3 à débit variable sans index, par ffmpeg', { skip: !ffmpeg && 'ffmpeg absent' }, bareStream)

test('vraie vidéo tournée, par chaque décodeur', { skip: !ffmpeg && 'ffmpeg absent' }, async (t) => {
  const { root, file, read } = setup('tel.mp4')
  const flat = path.join(root, 'flat.mp4')
  const make = (...args) => {
    const r = spawnSync(ffmpeg, ['-nostdin', '-v', 'error', '-y', ...args], { windowsHide: true, encoding: 'utf8' })
    return r.status === 0 ? null : r.stderr
  }
  const failed = make('-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=10:duration=3', '-f', 'lavfi', '-i', 'sine=duration=3', '-pix_fmt', 'yuv420p', '-c:v', 'libx264', '-c:a', 'aac', flat)
    || make('-display_rotation', '90', '-i', flat, '-c', 'copy', file)
  if (failed) return t.skip(`ffmpeg sans l’encodeur voulu : ${failed.slice(0, 80)}`)
  media._deps.extract = extractor.extract
  state.ready = false
  const jpeg = (url) => Buffer.from(url.split(',')[1], 'base64')
  const size = (b) => { for (let i = 2; i < b.length;) { if (b[i + 1] >= 0xc0 && b[i + 1] <= 0xc2) return [b.readUInt16BE(i + 7), b.readUInt16BE(i + 5)]; i += 2 + b.readUInt16BE(i + 2) } }
  for (const exe of [null, process.platform === 'win32' && fs.existsSync(devExe) ? devExe : null]) {
    if (exe) process.env.HECTOR_CLIENT_EXE = exe
    const r = await read({ time: '0:01-0:02' })
    assert.match(r.output, /0:03 long, 180x320\. Part read: 0:01-0:02\.\n2 pictures of the video, taken at 00:01\.0, 00:01\.5/)
    assert.deepEqual(r.images.map((u) => size(jpeg(u))), [[180, 320], [180, 320]])
  }
  assert.deepEqual(leftovers(), [])
})
