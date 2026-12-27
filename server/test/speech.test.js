'use strict'

// Reconnaissance vocale (utils/speech, /api/speech) : lecture des sorties de parakeet-cli et de
// whisper-cli, WAV, silences et découpe, installation contre un faux serveur de fichiers,
// transcription avec un faux moteur, arrêt, file d'attente, routes. Rien n'est téléchargé
// d'Internet et aucun vrai modèle n'est utilisé.

const { test, after, beforeEach } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const crypto = require('node:crypto')
const { execFileSync, spawn } = require('node:child_process')

// Dossier avec une espace et des accents : les programmes de whisper.cpp les supportent mal.
const base = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-speech-test-'))
const dataDir = path.join(base, 'Données d’Élodie œ')
fs.mkdirSync(dataDir)
process.env.HECTOR_DATA_DIR = dataDir
const FAKE = path.join(__dirname, 'fixtures', 'fake-speech.js')
const LOG = path.join(base, 'appels.jsonl')

const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const speech = require('../utils/speech')
const installer = require('../utils/speech/install')
const engine = require('../utils/speech/engine')
const wavs = require('../utils/speech/wav')
const parse = require('../utils/speech/parse')
const { normalizeSpeech, normalizeLanguage } = require('../utils/speech/settings')
const { createApp } = require('../app')

const server = http.createServer(createApp())
let origin = ''
const listening = new Promise((r) => server.listen(0, '127.0.0.1', () => { origin = `http://127.0.0.1:${server.address().port}`; r() }))

after(() => {
  server.close()
  server.closeAllConnections()
  getDb().close()
  assert.equal(path.dirname(path.resolve(base)), path.resolve(os.tmpdir()))
  fs.rmSync(base, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 })
})

beforeEach(async () => {
  await listening
  for (const k of Object.keys(process.env)) if (k.startsWith('FAKE_SPEECH_') || k.startsWith('HECTOR_SPEECH_')) delete process.env[k]
  fs.rmSync(LOG, { force: true })
  settings.saveSettings({ speech: { model: null, language: 'auto' } })
})

const calls = () => (fs.existsSync(LOG) ? fs.readFileSync(LOG, 'utf8').trim().split('\n').map((l) => JSON.parse(l)) : [])
const leftovers = () => { try { return fs.readdirSync(path.join(dataDir, 'speech', 'tmp')) } catch { return [] } }

/** PCM : liste de [secondes, amplitude] ; un son est une sinusoïde à 220 Hz. */
function pcm(...parts) {
  return Buffer.concat(parts.map(([s, amp]) => {
    const n = Math.round(s * 16000)
    const b = Buffer.alloc(n * 2)
    if (amp) for (let i = 0; i < n; i++) b.writeInt16LE(Math.round(amp * Math.sin((2 * Math.PI * 220 * i) / 16000)), i * 2)
    return b
  }))
}
const wav = (...parts) => wavs.encodeWav(pcm(...parts))

/** Le modèle par défaut est whisper-small ; `parakeet` choisit l'autre moteur. */
const parakeet = () => settings.saveSettings({ speech: { model: 'parakeet-v3-q4k' } })

function useFake(env = {}) {
  process.env.HECTOR_SPEECH_FAKE = FAKE
  process.env.FAKE_SPEECH_LOG = LOG
  Object.assign(process.env, env)
}

// --- Lecture des sorties -------------------------------------------------------------------------

// Sortie de parakeet-cli sur l'exemple de whisper.cpp (jfk.wav), jetons du milieu abrégés.
const JFK_ERR = `Loading Parakeet model from: models/ggml-parakeet-tdt-0.6b-v3.bin
Successfully loaded Parakeet model
system_info: n_threads = 4 / 16 | WHISPER : COREML = 0 | OPENVINO = 0 | CPU : SSE3 = 1 | AVX2 = 1 |

Processing file: samples/jfk.wav

Segments (1):
Segment 0: [0 -> 1101] "And so, my fellow Americans, ask not."
Tokens [9]:
  [ 0] id= 1976 frame=  3 dur_idx= 4 dur_val= 4 p=0.9996 plog=-15.6206 t0=  24 t1=  56 word_start=true "▁And"
  [ 1] id=  547 frame=  7 dur_idx= 4 dur_val= 4 p=0.9990 plog=-15.6206 t0=  56 t1=  88 word_start=true "▁so"
  [ 2] id= 7877 frame= 11 dur_idx= 0 dur_val= 0 p=0.9190 plog=-11.1000 t0=  88 t1=  88 word_start=false ","
  [ 3] id= 1201 frame= 13 dur_idx= 4 dur_val= 4 p=0.9990 plog=-15.6206 t0= 104 t1= 136 word_start=true "▁my"
  [ 4] id= 1202 frame= 17 dur_idx= 4 dur_val= 4 p=0.9990 plog=-15.6206 t0= 136 t1= 168 word_start=true "▁fellow"
  [ 5] id= 1203 frame= 21 dur_idx= 4 dur_val= 4 p=0.9990 plog=-15.6206 t0= 168 t1= 230 word_start=true "▁Americans"
  [ 6] id= 7877 frame= 29 dur_idx= 0 dur_val= 0 p=0.9190 plog=-11.1000 t0= 230 t1= 230 word_start=false ","
  [ 7] id= 1205 frame= 41 dur_idx= 4 dur_val= 4 p=0.9990 plog=-15.6206 t0= 330 t1= 370 word_start=true "▁ask"
  [ 8] id= 1206 frame=130 dur_idx= 4 dur_val= 4 p=0.9567 plog=-11.5227 t0=1040 t1=1056 word_start=true "▁not."
`

test('parakeet : texte, segments et jetons de l’exemple officiel', () => {
  const r = parse.parseParakeet({ stdout: 'And so, my fellow Americans, ask not.\r\n', stderr: JFK_ERR.replace(/\n/g, '\r\n') })
  assert.equal(r.text, 'And so, my fellow Americans, ask not.')
  assert.equal(r.language, null)
  // Le long silence avant « not. » sépare deux segments ; les temps sont en secondes.
  assert.deepEqual(r.segments, [
    { start: 0.24, end: 3.7, text: 'And so, my fellow Americans, ask' },
    { start: 10.4, end: 10.56, text: 'not.' },
  ])
})

test('parakeet : sans segments, le texte de la sortie standard débarrassé du journal', () => {
  const stdout = 'Processing audio (176000 samples, 11.00 seconds)\nProcessing audio: total_frames=1101, chunk_size=1101\nparakeet_decode: starting decode with n_frames=138\nAnd so, my fellow Americans.\n\nparakeet_print_timings:     load time =   120.00 ms\n'
  assert.deepEqual(parse.parseParakeet({ stdout, stderr: '' }), { text: 'And so, my fellow Americans.', segments: [], language: null })
  // Une phrase dictée qui commence comme une ligne de journal reste.
  assert.equal(parse.parseParakeet({ stdout: 'Processing audio files is slow: yes.\n' }).text, 'Processing audio files is slow: yes.')
  assert.equal(parse.parseParakeet({ stdout: '\n', stderr: '\nSegments (0):\n' }).text, '')
})

const token = (i, t0, t1, start, text) => `  [${i}] id=1 frame=1 dur_idx=1 dur_val=1 p=1.0 plog=-1.0 t0=${t0} t1=${t1} word_start=${start} "${text}"`

test('parakeet : phrases, guillemets, abréviations, nombres', () => {
  const words = [['▁M', 0, 10, true], ['.', 10, 10, false], ['▁Martin', 10, 40, true], ['▁dit', 40, 60, true], ['▁"', 60, 60, true], ['oui', 60, 80, false], ['".', 80, 80, false], ['▁Il', 90, 100, true], ['▁pèse', 100, 130, true], ['▁3', 130, 150, true], ['.', 150, 150, false], ['5', 150, 170, false], ['▁kilos', 170, 200, true], ['.', 200, 200, false]]
  const stderr = `Segments (1):\nSegment 0: [0 -> 250] "M. Martin dit "oui". Il pèse 3.5 kilos."\nTokens [14]:\n${words.map(([t, a, b, s], i) => token(i, a, b, s, t)).join('\n')}\n`
  assert.deepEqual(parse.parseParakeet({ stderr }).segments, [
    { start: 0, end: 0.8, text: 'M. Martin dit "oui".' },
    { start: 0.9, end: 2, text: 'Il pèse 3.5 kilos.' },
  ])
})

test('parakeet : signe inconnu du modèle (« <unk> »), absent du texte annoncé', () => {
  const words = [['▁180', 0, 50, true], ['<unk>', 50, 55, false], ['C', 55, 70, false], ['.', 70, 70, false], ['▁Merci', 100, 130, true], ['▁<unk>', 130, 130, true], ['.', 130, 130, false]]
  const stderr = `Segments (1):\nSegment 0: [0 -> 200] "180C. Merci."\nTokens [7]:\n${words.map(([t, a, b, s], i) => token(i, a, b, s, t)).join('\n')}\n`
  assert.deepEqual(parse.parseParakeet({ stderr }).segments, [{ start: 0, end: 0.7, text: '180C.' }, { start: 1, end: 1.3, text: 'Merci.' }])
})

test('parakeet : caractère coupé entre deux jetons, jetons incohérents', () => {
  const e = Buffer.from('é')
  const line = (i, start, raw) => Buffer.concat([Buffer.from(`  [${i}] id=1 frame=1 dur_idx=1 dur_val=1 p=1.0 plog=-1.0 t0=${i * 10} t1=${i * 10 + 10} word_start=${start} "`), raw, Buffer.from('"\n')])
  const stderr = Buffer.concat([
    Buffer.from('Segments (1):\nSegment 0: [0 -> 100] "L’été à Paris."\nTokens [5]:\n'),
    line(0, true, Buffer.concat([Buffer.from('▁L’'), e.subarray(0, 1)])), line(1, false, e.subarray(1)), line(2, false, Buffer.from('té')), line(3, true, Buffer.from('▁à')), line(4, true, Buffer.from('▁Paris.')),
  ])
  assert.deepEqual(parse.parseParakeet({ stderr }).segments, [{ start: 0, end: 0.5, text: 'L’été à Paris.' }])
  // Jetons qui ne redonnent pas le texte : le segment annoncé, entier.
  const odd = `Segments (1):\nSegment 0: [0 -> 300] "Un. Deux."\nTokens [1]:\n${token(0, 0, 10, true, '▁Autre')}\n`
  assert.deepEqual(parse.parseParakeet({ stderr: odd }).segments, [{ start: 0, end: 3, text: 'Un. Deux.' }])
})

test('parakeet : une phrase sans fin est coupée à la virgule puis d’office', () => {
  const tokens = Array.from({ length: 100 }, (_, i) => ({ start: i, end: i + 1, word: true, text: i === 17 ? ' mot,' : ' mot' }))
  const out = parse.sentences(tokens)
  assert.deepEqual(out.map((s) => [s.start, s.end]), [[0, 18], [18, 49], [49, 80], [80, 100]])
})

test('whisper : fichier JSON, langue, repères de bruit retirés, sortie standard en secours', () => {
  const json = JSON.stringify({ result: { language: 'fr' }, transcription: [
    { offsets: { from: 0, to: 1200 }, text: ' [Musique]' },
    { offsets: { from: 1200, to: 4560 }, text: ' Bonjour à tous.' },
    { offsets: { from: 4560, to: 6000 }, text: ' (rires)' },
    { offsets: { from: 6000, to: 7000 }, text: ' On commence ?' },
    { offsets: { from: 7000, to: 9000 }, text: ' Sous-titres réalisés par la communauté d’Amara.org' },
  ] })
  assert.deepEqual(parse.parseWhisper({ json: Buffer.from(json) }), {
    text: 'Bonjour à tous. On commence ?', language: 'fr',
    segments: [{ start: 1.2, end: 4.56, text: 'Bonjour à tous.' }, { start: 6, end: 7, text: 'On commence ?' }],
  })
  const stdout = '\n[00:00:00.000 --> 00:00:11.000]   And so my fellow Americans.\n[01:00:11.500 --> 01:00:12.000]  Ask not.\n'
  assert.deepEqual(parse.parseWhisper({ json: null, stdout: Buffer.from(stdout) }).segments, [
    { start: 0, end: 11, text: 'And so my fellow Americans.' }, { start: 3611.5, end: 3612, text: 'Ask not.' },
  ])
  // Le japonais n'a pas d'espaces : rien n'est ajouté entre deux segments.
  assert.equal(parse.parseWhisper({ json: JSON.stringify({ transcription: [{ offsets: {}, text: '今日は' }, { offsets: {}, text: '晴れです。' }] }) }).text, '今日は晴れです。')
  assert.equal(parse.progress('whisper_print_progress_callback: progress =  35%\nwhisper_print_progress_callback: progress =  40%\n'), 0.4)
  assert.equal(parse.progress('rien'), null)
})

// --- WAV -------------------------------------------------------------------------------------------

test('WAV : format vérifié, blocs annexes, taille inconnue, sous-format étendu', async () => {
  const data = pcm([0.5, 5000])
  const plain = wavs.encodeWav(data)
  assert.equal((await wavs.openWav(plain)).frames, 8000)
  // Bloc LIST avant les données (ffmpeg), taille impaire complétée, longueur inconnue.
  const list = Buffer.concat([Buffer.from('LIST'), Buffer.from([5, 0, 0, 0]), Buffer.from('abcde\0')])
  const streamed = Buffer.concat([plain.subarray(0, 36), list, Buffer.from('data'), Buffer.from([0xff, 0xff, 0xff, 0xff]), data])
  const w = await wavs.openWav(streamed)
  assert.equal(w.frames, 8000)
  assert.deepEqual(await w.read(0, 8000), data)
  // WAVE_FORMAT_EXTENSIBLE (Media Foundation, WASAPI).
  const ext = Buffer.concat([plain.subarray(0, 12), Buffer.from('fmt '), Buffer.from([40, 0, 0, 0]), Buffer.from([0xfe, 0xff]), plain.subarray(22, 36), Buffer.from([22, 0, 16, 0, 4, 0, 0, 0, 1, 0]), Buffer.alloc(14), plain.subarray(36)])
  assert.equal((await wavs.openWav(ext)).frames, 8000)
  const stereo = Buffer.from(plain); stereo.writeUInt16LE(2, 22)
  const fast = Buffer.from(plain); fast.writeUInt32LE(44100, 24)
  const float = Buffer.from(plain); float.writeUInt16LE(3, 20)
  for (const bad of [stereo, fast, float]) await assert.rejects(wavs.openWav(bad), { code: 'bad_audio', status: 400, message: /16 bits, mono, 16 kHz/ })
  await assert.rejects(wavs.openWav(Buffer.from('ID3 pas un wav du tout')), { code: 'bad_audio' })
  await assert.rejects(wavs.openWav(path.join(base, 'absent.wav')), { code: 'bad_audio' })
})

test('silence : zéros, décalage continu et clic isolé ; une voix faible est gardée', async () => {
  const silent = async (...parts) => {
    const w = await wavs.openWav(wav(...parts))
    return wavs.isSilent(await wavs.measure(w), 0, w.frames)
  }
  assert.equal(await silent([3, 0]), true)
  assert.equal(await silent([1, 0], [0.05, 20000], [1, 0]), true)
  assert.equal(await silent([1, 0], [0.4, 80], [1, 0]), false)
  const offset = Buffer.alloc(64000)
  for (let i = 0; i < 32000; i++) offset.writeInt16LE(900, i * 2)
  const w = await wavs.openWav(wavs.encodeWav(offset))
  assert.equal(wavs.isSilent(await wavs.measure(w), 0, w.frames), true)
})

test('découpe : aux silences, sans rien perdre, reste court rattaché', async () => {
  // 25 s de son, avec un silence de 1 s à 7 s et à 16 s ; morceaux de 10 s.
  const w = await wavs.openWav(wav([7, 5000], [1, 0], [8, 5000], [1, 0], [8, 5000]))
  const levels = await wavs.measure(w)
  const chunks = wavs.planChunks(levels, w.frames, 10)
  assert.equal(chunks[0].start, 0)
  assert.equal(chunks.at(-1).end, w.frames)
  for (let i = 1; i < chunks.length; i++) assert.equal(chunks[i].start, chunks[i - 1].end)
  const cuts = chunks.slice(1).map((c) => c.start / 16000)
  assert.ok(cuts[0] > 7 && cuts[0] < 8, String(cuts))
  assert.ok(cuts[1] > 16 && cuts[1] < 17, String(cuts))
  assert.equal(chunks.length, 3)
  assert.equal(wavs.planChunks(new Float32Array(108).fill(1), 10.8 * 16000, 10).length, 1)
  assert.deepEqual(wavs.planChunks(new Float32Array(0), 0, 10), [])
})

// --- Réglage -----------------------------------------------------------------------------------------

test('réglage : défauts, valeurs invalides ignorées, langue ramenée à son code', () => {
  assert.deepEqual(settings.defaults().speech, { model: null, language: 'auto' })
  assert.deepEqual(normalizeSpeech({ model: 'inconnu', language: 'fr-FR' }, { model: 'whisper-small-q5' }), { model: 'whisper-small-q5', language: 'fr' })
  assert.deepEqual(normalizeSpeech('n’importe quoi'), { model: null, language: 'auto' })
  assert.equal(normalizeLanguage('EN'), 'en')
  assert.equal(normalizeLanguage('klingon'), null)
  assert.equal(normalizeLanguage(['fr']), null)
  assert.deepEqual(settings.saveSettings({ speech: { language: 'de' } }).speech, { model: null, language: 'de' })
  assert.deepEqual(settings.loadSettings().speech, { model: null, language: 'de' })
})

// --- Transcription avec le faux moteur ----------------------------------------------------------------

test('transcription : parakeet, phrases horodatées, chemins relatifs, rien laissé sur le disque', async () => {
  useFake()
  parakeet()
  assert.equal(speech.ready(), true)
  const file = path.join(base, 'Enregistrement n° 1 – été.wav')
  fs.writeFileSync(file, wav([4, 6000]))
  const seen = []
  const r = await speech.transcribeFile(file, { language: 'fr', onProgress: (p) => seen.push(p) })
  assert.equal(r.text, 'Bonjour, ceci est un essai. L’été, il fait très chaud !')
  assert.equal(r.language, null)
  assert.equal(r.durationMs, 4000)
  // Faux moteur : 14 jetons répartis sur 4 s, dont 7 pour la première phrase.
  assert.deepEqual(r.segments, [
    { start: 0, end: 2, text: 'Bonjour, ceci est un essai.' },
    { start: 2, end: 4, text: 'L’été, il fait très chaud !' },
  ])
  assert.deepEqual(seen, [1])
  const [call] = calls()
  assert.equal(call.program, 'parakeet-cli')
  assert.equal(call.header, 'RIFF')
  assert.ok(call.args.includes('--no-gpu') && call.args.includes('--print-segments'))
  assert.equal(call.args[call.args.indexOf('-m') + 1], 'models/ggml-parakeet-tdt-0.6b-v3-q4_k.bin')
  // eslint-disable-next-line no-control-regex
  assert.ok(call.args.every((a) => /^[\x21-\x7e]+$/.test(a)), 'arguments relatifs et en ASCII')
  assert.equal(path.resolve(call.cwd), path.join(dataDir, 'speech'))
  assert.deepEqual(leftovers(), [])
  assert.ok(fs.existsSync(file), 'le fichier d’origine reste')
})

test('transcription : whisper, langue du réglage, langue détectée, avancement', async () => {
  useFake({ FAKE_SPEECH_TEXT: 'Guten Tag.', FAKE_SPEECH_LANGUAGE: 'de' })
  assert.equal(speech.configure({ language: 'fr' }).model, 'whisper-small-q5')
  const seen = []
  assert.equal((await speech.transcribeFile(wav([2, 6000]), { onProgress: (p) => seen.push(p) })).language, 'fr')
  assert.deepEqual(seen, [0.5, 1])
  const r = await speech.transcribeFile(wav([2, 6000]), { language: 'auto' })
  assert.deepEqual(r, { text: 'Guten Tag.', segments: [{ start: 0.5, end: 2, text: 'Guten Tag.' }], language: 'de', durationMs: 2000 })
  const [a, b] = calls()
  assert.equal(a.program, 'whisper-cli')
  assert.equal(a.args[a.args.indexOf('-l') + 1], 'fr')
  assert.equal(b.args[b.args.indexOf('-l') + 1], 'auto')
  assert.ok(a.args.includes('-ng'))
  assert.deepEqual(leftovers(), [])
})

test('transcription : silence et audio vide sans appeler le moteur, extrait très court complété', async () => {
  useFake()
  parakeet()
  assert.deepEqual(await speech.transcribeFile(wav([3, 0])), { text: '', segments: [], language: null, durationMs: 3000 })
  assert.deepEqual(await speech.transcribeFile(Buffer.alloc(0)), { text: '', segments: [], language: null, durationMs: 0 })
  assert.equal(calls().length, 0)
  const r = await speech.transcribeFile(wav([0.4, 6000]))
  assert.equal(calls()[0].seconds, 1.2)
  assert.ok(r.segments.every((s) => s.end <= 0.4), JSON.stringify(r.segments))
})

test('transcription : long audio en morceaux, horodatages recollés, morceaux muets sautés', async (t) => {
  useFake({ FAKE_SPEECH_TEXT: 'Morceau de {s} secondes.', FAKE_SPEECH_MODE: 'plain' })
  parakeet()
  const before = engine.PROGRAMS.parakeet.chunkSeconds
  engine.PROGRAMS.parakeet.chunkSeconds = 10
  t.after(() => { engine.PROGRAMS.parakeet.chunkSeconds = before })
  const seen = []
  // 0-9 s : son ; 9-29 s : silence ; 29-37 s : son.
  const r = await speech.transcribeFile(wav([9, 5000], [20, 0], [8, 5000]), { onProgress: (p) => seen.push(Math.round(p * 100) / 100) })
  assert.equal(r.durationMs, 37000)
  assert.ok(calls().length >= 2 && calls().length <= 3, `${calls().length} appels`)
  assert.equal(r.segments.length, calls().length)
  assert.equal(r.segments[0].start, 0)
  assert.equal(r.segments.at(-1).end, 37)
  for (let i = 1; i < r.segments.length; i++) assert.ok(r.segments[i].start >= r.segments[i - 1].end)
  assert.equal(r.text, r.segments.map((s) => s.text).join(' '))
  assert.equal(seen.at(-1), 1)
})

test('transcription : erreurs du moteur, même annoncées avec le code 0 ; délai dépassé', async (t) => {
  useFake({ FAKE_SPEECH_MODE: 'load-fail' })
  await assert.rejects(speech.transcribeFile(wav([2, 6000])), { code: 'engine_failed', message: /a échoué \(failed to initialize whisper context\)/ })
  parakeet()
  await assert.rejects(speech.transcribeFile(wav([2, 6000])), { code: 'engine_failed', status: 500, message: /a échoué \(failed to load Parakeet model/ })
  process.env.FAKE_SPEECH_MODE = 'read-fail'
  await assert.rejects(speech.transcribeFile(wav([2, 6000])), { code: 'engine_failed', message: /failed to read audio file/ })
  delete process.env.FAKE_SPEECH_MODE
  process.env.FAKE_SPEECH_DELAY_MS = '20000'
  const before = engine.limits.timeoutMs
  engine.limits.timeoutMs = () => 300
  t.after(() => { engine.limits.timeoutMs = before })
  await assert.rejects(speech.transcribeFile(wav([2, 6000])), { code: 'engine_failed', message: /trop de temps/ })
  assert.deepEqual(leftovers(), [])
})

const alive = (pid) => { try { process.kill(pid, 0); return true } catch { return false } }
async function until(check, what = 'délai dépassé') {
  for (let i = 0; i < 400; i++) {
    const v = await check()
    if (v) return v
    await new Promise((r) => setTimeout(r, 25))
  }
  throw new Error(what)
}

test('arrêt : le processus est tué, la suite de la file passe, un seul à la fois', async () => {
  useFake({ FAKE_SPEECH_DELAY_MS: '20000' })
  const stop = new AbortController()
  const first = speech.transcribeFile(wav([2, 6000]), { signal: stop.signal })
  const rejected = assert.rejects(first, { name: 'AbortError' })
  await until(() => calls().length === 1)
  // Une demande en attente, retirée de la file, puis une autre qui passera.
  const waiting = new AbortController()
  const second = assert.rejects(speech.transcribeFile(wav([2, 6000]), { signal: waiting.signal }), { name: 'AbortError' })
  process.env.FAKE_SPEECH_DELAY_MS = '0'
  const third = speech.transcribeFile(wav([2, 6000]))
  await new Promise((r) => setTimeout(r, 300))
  assert.equal(calls().length, 1, 'la file attend')
  waiting.abort()
  await second
  assert.equal(calls().length, 1)
  stop.abort()
  await rejected
  assert.equal(alive(calls()[0].pid), false)
  assert.match((await third).text, /Bonjour/)
  assert.equal(calls().length, 2)
  assert.deepEqual(leftovers(), [])
  await assert.rejects(speech.transcribeFile(wav([2, 6000]), { signal: AbortSignal.abort() }), { name: 'AbortError' })
})

test('audio laissé par un serveur tué net : effacé au lancement suivant, pas celui d’un serveur en marche', async () => {
  const tmp = path.join(dataDir, 'speech', 'tmp')
  fs.mkdirSync(tmp, { recursive: true })
  // Processus terminé : son numéro n'est plus utilisé.
  const dead = Number(execFileSync(process.execPath, ['-p', 'process.pid'], { encoding: 'utf8' }))
  for (const name of [`${dead}-a.wav`, `${process.pid}-b.wav`, 'inconnu.wav']) fs.writeFileSync(path.join(tmp, name), 'voix')
  await engine.sweep(path.join(dataDir, 'speech'))
  assert.deepEqual(leftovers(), [`${process.pid}-b.wav`])
  fs.rmSync(path.join(tmp, `${process.pid}-b.wav`))
})

test('audio laissé par un serveur tué net : effacé dès le lancement, sans attendre une dictée', async (t) => {
  const data = path.join(base, 'relance')
  const tmp = path.join(data, 'speech', 'tmp')
  fs.mkdirSync(tmp, { recursive: true })
  const dead = Number(execFileSync(process.execPath, ['-p', 'process.pid'], { encoding: 'utf8' }))
  fs.writeFileSync(path.join(tmp, `${dead}-a.wav`), 'voix')
  const child = spawn(process.execPath, ['index.js'], { cwd: path.join(__dirname, '..'), env: { ...process.env, PORT: '0', HECTOR_DATA_DIR: data }, stdio: 'ignore' })
  const gone = new Promise((r) => child.once('exit', r))
  t.after(async () => { child.kill(); await gone })
  await until(() => !fs.readdirSync(tmp).length, 'la voix de la dernière dictée est restée sur le disque')
})

// --- Installation contre un faux serveur de fichiers -----------------------------------------------------

const tar = path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe')
const isWin = process.platform === 'win32'

/** Archive du moteur : programmes factices dans « Release\ », comme celle de whisper.cpp. */
function engineZip(files = ['parakeet-cli.exe', 'whisper-cli.exe', 'ggml.dll']) {
  const dir = fs.mkdtempSync(path.join(base, 'zip-'))
  fs.mkdirSync(path.join(dir, 'Release'))
  for (const f of files) fs.writeFileSync(path.join(dir, 'Release', f), `faux ${f}`)
  execFileSync(fs.existsSync(tar) ? tar : 'tar', ['-a', '-cf', 'moteur.zip', 'Release'], { cwd: dir })
  return fs.readFileSync(path.join(dir, 'moteur.zip'))
}

/**
 * Serveur de fichiers et catalogue de test. `options` : { badSum, status, slow (octets par pas),
 * dropAt (coupe la première réponse après tant d'octets), noRange, extra }.
 */
async function fileServer(t, options = {}) {
  const zip = options.zip || engineZip()
  const model = crypto.randomBytes(300000)
  const requests = []
  let dropped = false
  const srv = http.createServer((req, res) => {
    requests.push({ url: req.url, range: req.headers.range || null })
    if (options.status) return res.writeHead(options.status).end('non')
    // Redirection, comme Hugging Face et GitHub.
    if (!req.url.startsWith('/cdn/')) return res.writeHead(302, { location: `/cdn${req.url}` }).end()
    const body = req.url.endsWith('.zip') ? zip : options.extra ? Buffer.concat([model, options.extra]) : model
    const m = options.noRange ? null : /^bytes=(\d+)-$/.exec(req.headers.range || '')
    const from = m ? Number(m[1]) : 0
    res.writeHead(m ? 206 : 200, { 'content-length': body.length - from, 'content-type': 'application/octet-stream' })
    if (options.dropAt && !dropped && req.url.endsWith('.bin')) {
      dropped = true
      return res.write(body.subarray(0, options.dropAt), () => setTimeout(() => res.destroy(), 50))
    }
    if (!options.slow || req.url.endsWith('.zip')) return res.end(body.subarray(from))
    let at = from
    const timer = setInterval(() => {
      res.write(body.subarray(at, at + options.slow))
      at += options.slow
      if (at >= body.length) { clearInterval(timer); res.end() }
    }, 20)
    res.on('close', () => clearInterval(timer))
  })
  await new Promise((r) => srv.listen(0, '127.0.0.1', r))
  const url = `http://127.0.0.1:${srv.address().port}`
  const sum = (b) => crypto.createHash('sha256').update(b).digest('hex')
  const catalogue = path.join(base, `catalogue-${crypto.randomUUID()}.json`)
  const entry = (name) => ({ url: `${url}/${name}`, size: model.length, sha256: options.badSum ? 'a'.repeat(64) : sum(model) })
  fs.writeFileSync(catalogue, JSON.stringify({
    engine: { url: `${url}/moteur.zip`, size: zip.length, sha256: sum(zip) },
    models: { 'parakeet-v3-q4k': entry('parakeet.bin'), 'whisper-small-q5': entry('whisper.bin') },
  }))
  process.env.HECTOR_SPEECH_CATALOGUE = catalogue
  const tuning = { ...installer.tuning }
  installer.tuning.retryDelayMs = () => 10
  fs.rmSync(path.join(dataDir, 'speech'), { recursive: true, force: true })
  t.after(async () => {
    await installer.cancel()
    Object.assign(installer.tuning, tuning)
    srv.close()
    srv.closeAllConnections()
    fs.rmSync(path.join(dataDir, 'speech'), { recursive: true, force: true })
  })
  return { requests, model, zip }
}

const settled = () => until(() => { const d = speech.status().download; return !d || d.state === 'error' ? speech.status() : null })

test('état d’origine : rien d’installé, catalogue complet', { skip: !isWin }, () => {
  const s = speech.status()
  assert.equal(s.supported, true)
  assert.equal(s.ready, false)
  assert.deepEqual(s.engine, { installed: false, version: 'b5907', size: 9168428 })
  assert.deepEqual(s.models.map((m) => [m.id, m.size, m.installed, m.recommended]), [
    ['whisper-small-q5', 190085487, false, true], ['parakeet-v3-q4k', 415611879, false, false], ['whisper-turbo-q5', 574041195, false, false],
  ])
  assert.deepEqual([s.model, s.language, s.download], ['whisper-small-q5', 'auto', null])
  assert.ok(!('url' in s.models[0]) && !('sha256' in s.models[0]))
})

test('installation : moteur et modèle vérifiés, décompressés, choisis ; puis suppression', { skip: !isWin }, async (t) => {
  const { model, zip, requests } = await fileServer(t)
  const started = await speech.install('parakeet-v3-q4k')
  assert.equal(started.download.model, 'parakeet-v3-q4k')
  assert.equal(started.download.total, model.length + zip.length)
  assert.equal(started.ready, false)
  await assert.rejects(speech.install('whisper-small-q5'), { status: 409, code: 'busy' })
  const s = await settled()
  assert.equal(s.download, null)
  assert.equal(s.ready, true)
  assert.equal(s.engine.installed, true)
  assert.equal(settings.loadSettings().speech.model, 'parakeet-v3-q4k')
  const dir = path.join(dataDir, 'speech')
  assert.deepEqual(fs.readdirSync(path.join(dir, 'engine', 'b5907')).sort(), ['ggml.dll', 'parakeet-cli.exe', 'whisper-cli.exe'])
  assert.deepEqual(fs.readFileSync(path.join(dir, 'models', 'ggml-parakeet-tdt-0.6b-v3-q4_k.bin')), model)
  assert.ok(!fs.existsSync(path.join(dir, 'download')))

  // Le moteur est déjà là : seul le second modèle est demandé, et il devient le modèle choisi.
  requests.length = 0
  const second = await speech.install('whisper-small-q5')
  assert.equal(second.download.total, model.length)
  assert.equal((await settled()).model, 'whisper-small-q5')
  assert.ok(requests.every((r) => r.url.endsWith('/whisper.bin')))

  // Déjà installé : simplement choisi.
  requests.length = 0
  const again = await speech.install('parakeet-v3-q4k')
  assert.deepEqual([again.model, again.download, requests.length], ['parakeet-v3-q4k', null, 0])

  // Transcription par le moteur « installé » (le faux script prend la place de l'exécutable).
  useFake()
  assert.match((await speech.transcribeFile(wav([2, 6000]))).text, /Bonjour/)

  const removed = await speech.removeModel('parakeet-v3-q4k')
  assert.equal(removed.model, 'whisper-small-q5', 'le premier modèle encore installé')
  assert.equal((await speech.removeModel('whisper-small-q5')).ready, false)
  await assert.rejects(speech.removeModel('inconnu'), { status: 404 })
  await assert.rejects(speech.transcribeFile(wav([2, 6000])), { code: 'not_installed', status: 409 })
})

test('installation : coupure reprise là où elle en était', { skip: !isWin }, async (t) => {
  const { requests, model } = await fileServer(t, { dropAt: 120000 })
  await speech.install('parakeet-v3-q4k')
  const s = await settled()
  assert.equal(s.ready, true, s.download?.error)
  const resumed = requests.filter((r) => r.url === '/cdn/parakeet.bin').at(-1)
  assert.match(resumed.range, /^bytes=\d+-$/)
  assert.ok(Number(/\d+/.exec(resumed.range)[0]) > 0 && Number(/\d+/.exec(resumed.range)[0]) < model.length)
})

test('installation : coupure sur un serveur sans reprise, tout est renvoyé', { skip: !isWin }, async (t) => {
  await fileServer(t, { dropAt: 120000, noRange: true })
  await speech.install('parakeet-v3-q4k')
  const s = await settled()
  assert.equal(s.ready, true, s.download?.error)
})

test('installation : empreinte fausse, fichier trop grand, refus du serveur, archive incomplète', { skip: !isWin }, async (t) => {
  for (const [options, message] of [
    [{ badSum: true }, /empreinte du fichier téléchargé ne correspond pas/],
    [{ extra: Buffer.from('en trop') }, /plus grand que prévu/],
    [{ status: 404 }, /a répondu 404/],
    [{ status: 503 }, /a répondu 503/],
    [{ zip: engineZip(['whisper-cli.exe']) }, /incomplète/],
  ]) {
    await t.test(String(message), async (t2) => {
      await fileServer(t2, options)
      await speech.install('parakeet-v3-q4k')
      const s = await settled()
      assert.equal(s.download.state, 'error')
      assert.match(s.download.error, message)
      assert.equal(s.ready, false)
      assert.ok(s.models.every((m) => !m.installed))
      assert.ok(!fs.existsSync(path.join(dataDir, 'speech', 'download')))
      // Une erreur affichée s'efface avec « Annuler ».
      assert.equal((await speech.cancel()).download, null)
    })
  }
})

test('installation : annulée, fichiers partiels effacés ; place insuffisante', { skip: !isWin }, async (t) => {
  await fileServer(t, { slow: 3000 })
  await speech.install('parakeet-v3-q4k')
  await until(() => (speech.status().download?.received || 0) > 20000)
  await assert.rejects(speech.removeModel('parakeet-v3-q4k'), { status: 409 })
  const s = await speech.cancel()
  assert.equal(s.download, null)
  assert.ok(s.models.every((m) => !m.installed))
  assert.ok(!fs.existsSync(path.join(dataDir, 'speech', 'download')))
  installer.tuning.freeBytes = async () => 50e6
  await assert.rejects(speech.install('parakeet-v3-q4k'), { status: 507, message: /pas assez de place.*il reste 0,1 Go/ })
  assert.equal(speech.status().download, null)
})

test('moteur : un vrai exécutable est lancé depuis un dossier accentué', { skip: !isWin }, async (t) => {
  await fileServer(t)
  await speech.install('parakeet-v3-q4k')
  assert.equal((await settled()).ready, true)
  const exe = path.join(dataDir, 'speech', 'engine', 'b5907', 'parakeet-cli.exe')
  // where.exe ne comprend pas ces arguments (code 1 ou 2) : il a donc bien démarré.
  fs.copyFileSync(path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'where.exe'), exe)
  await assert.rejects(speech.transcribeFile(wav([2, 6000])), { code: 'engine_failed', message: /a échoué \(code [12]\)/ })
  fs.writeFileSync(exe, 'pas un programme')
  await assert.rejects(speech.transcribeFile(wav([2, 6000])), { code: 'engine_failed', message: /n’a pas pu démarrer/ })
  assert.deepEqual(leftovers(), [])
})

// --- Routes ----------------------------------------------------------------------------------------------

const api = (method, url, { body, headers = {}, type } = {}) => fetch(`${origin}/api/speech${url}`, {
  method, headers: { ...(type ? { 'content-type': type } : {}), ...headers }, body,
})
const json = (body) => ({ type: 'application/json', body: JSON.stringify(body) })

test('routes : état, réglages, erreurs', async () => {
  useFake()
  const s = await (await api('GET', '/status')).json()
  assert.deepEqual(Object.keys(s), ['supported', 'reason', 'ready', 'engine', 'models', 'model', 'language', 'download'])
  const patched = await api('PATCH', '/', json({ model: 'whisper-turbo-q5', language: 'fr' }))
  assert.equal(patched.status, 200)
  const p = await patched.json()
  assert.deepEqual([p.model, p.language], ['whisper-turbo-q5', 'fr'])
  for (const [method, url, options, status, message] of [
    ['PATCH', '/', json({ model: 'x' }), 400, /Modèle .* inconnu/],
    ['PATCH', '/', json({ language: 'klingon' }), 400, /Langue inconnue/],
    ['POST', '/install', json({}), 400, /Modèle .* inconnu/],
    ['DELETE', '/models/x', {}, 404, /inconnu/],
    ['POST', '/transcribe', json({}), 415, /audio\/wav/],
    ['POST', '/transcribe?language=klingon', { type: 'audio/wav', body: wav([1, 0]) }, 400, /Langue inconnue/],
    ['POST', '/transcribe', { type: 'audio/wav', body: Buffer.from('pas un wav, vraiment') }, 400, /WAV/],
    ['GET', '/status', { headers: { origin: 'https://exemple.com' } }, 403, /Origine/],
    ['GET', '/status', { headers: { origin: 'null' } }, 403, /Origine/],
  ]) {
    const r = await api(method, url, options)
    assert.equal(r.status, status, `${method} ${url}`)
    assert.match((await r.json()).error, message)
  }
  assert.equal((await (await api('POST', '/cancel')).json()).download, null)
  // Déjà installé (faux moteur) : 202 et l'état, sans téléchargement ; puis retour au choix d'avant.
  const installed = await api('POST', '/install', json({ model: 'parakeet-v3-q4k' }))
  const i = await installed.json()
  assert.deepEqual([installed.status, i.model, i.download, i.ready], [202, 'parakeet-v3-q4k', null, true])
  await api('PATCH', '/', json({ model: 'whisper-turbo-q5' }))
  // Le réglage ne change pas après un refus.
  assert.equal(speech.status().model, 'whisper-turbo-q5')
})

test('routes : hôte étranger refusé (DNS rebinding)', async () => {
  const status = await new Promise((resolve, reject) => {
    http.get({ host: '127.0.0.1', port: server.address().port, path: '/api/speech/status', headers: { host: 'pirate.exemple:80' } }, (res) => { res.resume(); resolve(res.statusCode) }).on('error', reject)
  })
  assert.equal(status, 403)
})

test('route transcribe : texte, langue, durées ; vide ; pas installé ; trop grand', async () => {
  const missing = await api('POST', '/transcribe', { type: 'audio/wav', body: wav([2, 6000]) })
  assert.equal(missing.status, 409)
  assert.equal((await missing.json()).code, 'not_installed')
  useFake({ FAKE_SPEECH_TEXT: 'Ça marche.' })
  parakeet()
  const r = await api('POST', '/transcribe?language=fr', { type: 'audio/wav', body: wav([2, 6000]) })
  assert.equal(r.status, 200)
  const body = await r.json()
  assert.deepEqual(Object.keys(body), ['text', 'segments', 'language', 'durationMs', 'elapsedMs'])
  assert.deepEqual([body.text, body.language, body.durationMs], ['Ça marche.', null, 2000])
  assert.ok(Number.isInteger(body.elapsedMs))
  const silent = await api('POST', '/transcribe', { type: 'audio/x-wav', body: wav([2, 0]) })
  assert.deepEqual([silent.status, (await silent.json()).text], [200, ''])
  const empty = await api('POST', '/transcribe', { type: 'audio/wav', body: Buffer.alloc(0) })
  assert.deepEqual([empty.status, (await empty.json()).text], [200, ''])
  const huge = await api('POST', '/transcribe', { type: 'audio/wav', body: Buffer.alloc(64 * 1024 * 1024 + 1) })
  assert.equal(huge.status, 413)
  assert.match((await huge.json()).error, /64 Mo au plus/)
})

test('dictée en cours : le modèle reste chargé d’un extrait à l’autre, puis rend sa mémoire', { skip: !isWin }, async (t) => {
  t.after(() => engine.cool())
  useFake({ FAKE_SPEECH_TEXT: 'Extrait de {s} secondes, voilà.', FAKE_SPEECH_DELAY_MS: '150' })
  parakeet()
  const live = async (seconds, query = 'live=partial') => (await (await api('POST', `/transcribe?${query}`, { type: 'audio/wav', body: wav([seconds, 6000]) })).json())
  assert.equal((await api('POST', '/warm')).status, 204)
  for (const s of [2, 3, 5]) assert.equal((await live(s)).text, `Extrait de ${s} secondes, voilà.`)
  const { segments } = await live(4)
  assert.deepEqual(segments, [{ start: 0, end: 4, text: 'Extrait de 4 secondes, voilà.' }])
  assert.equal((await live(2, 'language=fr')).text, 'Extrait de 2 secondes, voilà.')
  assert.equal((await live(6)).text, 'Extrait de 6 secondes, voilà.')
  const pids = calls().map((c) => c.pid)
  assert.deepEqual(pids.map((p) => p === pids[0]), [true, true, true, true, false, true], 'un seul processus pour la dictée, un autre pour le reste')
  assert.equal(leftovers().length, 0, 'rien de la voix sur le disque')
  assert.equal(os.getPriority(pids[0]), os.constants.priority.PRIORITY_ABOVE_NORMAL, 'avant un modèle de langage qui occupe le processeur')
  // Un silence n'appelle pas le moteur ; une demande abandonnée ne fait pas recharger le modèle.
  assert.equal((await (await api('POST', '/transcribe?live=partial', { type: 'audio/wav', body: wav([2, 0]) })).json()).text, '')
  const gone = new AbortController()
  const left = fetch(`${origin}/api/speech/transcribe?live=partial`, { method: 'POST', headers: { 'content-type': 'audio/wav' }, body: wav([7, 6000]), signal: gone.signal }).catch((e) => e)
  await until(() => calls().length === 7)
  gone.abort()
  assert.equal((await left).name, 'AbortError')
  assert.equal((await live(8)).text, 'Extrait de 8 secondes, voilà.')
  assert.equal(calls().at(-1).pid, pids[0])
  // Plus rien à transcrire, ou modèle changé : le processus s'arrête.
  t.mock.property(engine.limits, 'warmIdleMs', 150)
  await live(2)
  await until(() => !alive(pids[0]), 'processus encore là')
  await live(2)
  await api('PATCH', '/', json({ model: 'whisper-small-q5' }))
  await until(() => !alive(calls().at(-1).pid), 'ancien modèle encore chargé')
})

test('dictée en cours : programme arrêté en route, extrait trop long, moteur sans attente', { skip: !isWin }, async (t) => {
  t.after(() => engine.cool())
  useFake({ FAKE_SPEECH_TEXT: 'Toujours là.', FAKE_SPEECH_CRASH: '2' })
  parakeet()
  const live = (signal) => speech.transcribeFile(wav([2, 6000]), { live: true, signal })
  for (let i = 0; i < 4; i++) assert.equal((await live()).text, 'Toujours là.', `extrait ${i + 1} : repris par un autre processus`)
  await engine.cool()
  // Abandonné pendant un extrait qui dure : le programme n'occupe pas la file.
  t.mock.property(engine.limits, 'graceMs', 100)
  Object.assign(process.env, { FAKE_SPEECH_CRASH: '', FAKE_SPEECH_DELAY_MS: '20000' })
  const before = calls().length
  const gone = new AbortController()
  const left = live(gone.signal).catch((e) => e)
  await until(() => calls().length === before + 1)
  gone.abort()
  assert.equal((await left).name, 'AbortError')
  await until(() => !alive(calls().at(-1).pid), 'processus encore là')
  await until(() => leftovers().length === 0, 'audio encore là')
  process.env.FAKE_SPEECH_DELAY_MS = '0'
  assert.equal((await live()).text, 'Toujours là.')
  // Whisper n'a pas ce mode : un processus par extrait. Une panne du modèle se dit toujours.
  settings.saveSettings({ speech: { model: 'whisper-small-q5' } })
  assert.equal((await live()).text, 'Toujours là.')
  assert.equal(calls().at(-1).program, 'whisper-cli')
  parakeet()
  await engine.cool()
  process.env.FAKE_SPEECH_MODE = 'load-fail'
  await assert.rejects(live(), /failed to load Parakeet model/)
})

test('route transcribe : client parti, le processus est arrêté ; rien de la voix dans les journaux', async (t) => {
  const printed = []
  for (const k of ['log', 'info', 'warn', 'error']) t.mock.method(console, k, (...a) => printed.push(a.map(String).join(' ')))
  useFake({ FAKE_SPEECH_DELAY_MS: '20000', FAKE_SPEECH_TEXT: 'Secret de famille.' })
  const gone = new AbortController()
  const req = fetch(`${origin}/api/speech/transcribe`, { method: 'POST', headers: { 'content-type': 'audio/wav' }, body: wav([2, 6000]), signal: gone.signal }).catch((e) => e)
  await until(() => calls().length === 1)
  gone.abort()
  assert.equal((await req).name, 'AbortError')
  await until(() => !alive(calls()[0].pid), 'processus encore là')
  await until(() => leftovers().length === 0, 'audio encore là')
  Object.assign(process.env, { FAKE_SPEECH_DELAY_MS: '0', FAKE_SPEECH_MODE: 'read-fail' })
  parakeet()
  const failed = await api('POST', '/transcribe', { type: 'audio/wav', body: wav([2, 6000]) })
  assert.equal(failed.status, 500)
  assert.equal((await failed.json()).code, 'engine_failed')
  delete process.env.FAKE_SPEECH_MODE
  assert.equal((await (await api('POST', '/transcribe', { type: 'audio/wav', body: wav([2, 6000]) })).json()).text, 'Secret de famille.')
  assert.deepEqual(printed, [])
})
