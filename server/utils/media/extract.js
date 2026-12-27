'use strict'

/**
 * Son et images d'un fichier audio ou vidéo (docs/contrat-voix.md, §3), par un programme à part :
 *   1. l'application elle-même (`HectorLLM.exe --media-extract`, HECTOR_CLIENT_EXE) : Windows décode ;
 *   2. sinon, ou pour ce que Windows ne sait pas lire, `ffmpeg` du PATH.
 *
 *   extract({ file, dir, start, end, frames, audio, signal })
 *     → { durationMs|null, hasAudio, hasVideo, width, height, audio: chemin du WAV|null,
 *         frames: [{ path, timeMs }], audioError?, videoError? }
 *
 * Un fichier vient de n'importe où : le programme est seul à le décoder, à basse priorité, arrêté
 * avec le tour ou s'il traîne, et ffmpeg ne peut ouvrir ni le réseau ni une liste de lecture.
 */

const fs = require('node:fs')
const fsp = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')
const { spawn } = require('node:child_process')

const isWin = process.platform === 'win32'
const TIMEOUT_MS = 10 * 60 * 1000
const MAX_OUTPUT = 1024 * 1024
/** Mêmes valeurs que client/app/src/media_extract.rs. */
const SAMPLE_RATE = 16000
const FRAME_SIDE = 1024
const MIN_FRAME_GAP = 0.5

/** Formats que ffmpeg peut ouvrir : de vrais enregistrements, jamais une liste (m3u8, concat…). */
const FFMPEG_FORMATS = 'aac,ac3,aiff,amr,asf,avi,caf,flac,flv,m4v,matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,mp3,mpeg,mpegts,mpegvideo,ogg,w64,wav'

function aborted() {
  return Object.assign(new Error('The operation was aborted.'), { name: 'AbortError' })
}

// --- Processus -----------------------------------------------------------------------------------

const live = new Set()
let exitHook = false

/** Lance un programme (jamais de shell) et attend sa fin : { code, stdout, stderr }. */
function run(command, args, { signal, cwd, timeoutMs = TIMEOUT_MS } = {}) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(aborted())
    const child = spawn(command, args, { cwd, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] })
    live.add(child)
    if (!exitHook) {
      exitHook = true
      process.on('exit', () => { for (const c of live) { try { c.kill('SIGKILL') } catch { /* déjà terminé */ } } })
    }
    try { if (child.pid) os.setPriority(child.pid, os.constants.priority.PRIORITY_BELOW_NORMAL) } catch { /* déjà terminé */ }
    let stopped = null
    const stop = (err) => {
      stopped = stopped || err
      try { child.kill('SIGKILL') } catch { /* déjà terminé */ }
    }
    const onAbort = () => stop(aborted())
    signal?.addEventListener('abort', onAbort, { once: true })
    const timer = setTimeout(() => stop(new Error('decoding took too long and was stopped: read a shorter part with time')), timeoutMs)
    const out = { stdout: [], stderr: [] }
    const size = { stdout: 0, stderr: 0 }
    for (const name of ['stdout', 'stderr']) {
      child[name].on('data', (chunk) => {
        size[name] += chunk.length
        if (size[name] <= MAX_OUTPUT) out[name].push(chunk)
      })
    }
    const finish = (err, code) => {
      clearTimeout(timer)
      signal?.removeEventListener('abort', onAbort)
      live.delete(child)
      if (stopped || err) reject(stopped || err)
      else resolve({ code, stdout: Buffer.concat(out.stdout).toString('utf8'), stderr: Buffer.concat(out.stderr).toString('utf8') })
    }
    child.on('error', (err) => finish(err))
    child.on('close', (code) => finish(null, code))
  })
}

const isFile = (p) => { try { return fs.statSync(p).isFile() } catch { return false } }
const sizeOf = (p) => { try { return fs.statSync(p).size } catch { return 0 } }

// --- Application (Media Foundation) ----------------------------------------------------------------

/** L'application, quand c'est elle qui a lancé ce serveur. */
function clientExe() {
  const exe = process.env.HECTOR_CLIENT_EXE
  return isWin && exe && path.isAbsolute(exe) && isFile(exe) ? exe : null
}

async function byClient(exe, { file, dir, start, end, frames, audio, signal }) {
  const args = ['--media-extract', file, dir, '--start', String(start), '--frames', String(frames)]
  if (end !== null) args.push('--end', String(end))
  if (!audio) args.push('--no-audio')
  const r = await run(exe, args, { signal, cwd: dir })
  let report
  try { report = JSON.parse(r.stdout) } catch { throw new Error(`the decoder stopped unexpectedly (code ${r.code})`) }
  if (r.code !== 0 || report.error) throw new Error(report.error || `the decoder failed (code ${r.code})`)
  return {
    ...report,
    audio: report.audioMs > 0 ? path.join(dir, 'audio.wav') : null,
    frames: (report.frames || []).map((f) => ({ path: path.join(dir, path.basename(f.file)), timeMs: f.timeMs })),
  }
}

// --- ffmpeg ----------------------------------------------------------------------------------------

/** ffmpeg du PATH : chemin complet, car Windows chercherait d'abord dans le dossier courant. */
function findFfmpeg() {
  const name = isWin ? 'ffmpeg.exe' : 'ffmpeg'
  for (const dir of String(process.env.PATH || process.env.Path || '').split(path.delimiter)) {
    const clean = dir.trim().replace(/^"|"$/g, '')
    if (path.isAbsolute(clean) && isFile(path.join(clean, name))) return path.join(clean, name)
  }
  return null
}

/** Options d'entrée. « file: » : un nom de fichier n'est jamais pris pour une adresse. */
const input = (file) => ['-protocol_whitelist', 'file,pipe', '-format_whitelist', FFMPEG_FORMATS, '-i', `file:${file}`]
const QUIET = ['-nostdin', '-hide_banner', '-v', 'error', '-y']

/** Dernière ligne utile de ffmpeg, sans l'adresse mémoire de ses modules. */
function ffmpegError(stderr) {
  const lines = String(stderr).split(/\r?\n/).map((l) => l.replace(/\[[^\]]* @ [0-9a-fx]+\]\s*/gi, '').trim()).filter(Boolean)
  return (lines.find((l) => /invalid|not found|unknown|error|whitelist/i.test(l)) || lines.at(-1) || 'unknown error').slice(0, 200)
}

/** Durée, pistes et taille affichée, lues dans ce que ffmpeg dit d'un fichier. */
function parseProbe(stderr) {
  const d = /^\s*Duration: (\d+):(\d\d):(\d\d(?:\.\d+)?)/m.exec(stderr)
  const streams = [...stderr.matchAll(/^\s*Stream #0:\d+[^:\n]*: (Audio|Video): (.*)$/gm)]
  // La pochette d'un morceau de musique est une « vidéo » d'une image : elle ne compte pas.
  const video = streams.find((s) => s[1] === 'Video' && !s[2].includes('(attached pic)'))
  let [width, height] = (/, (\d{2,5})x(\d{2,5})\b/.exec(video?.[2] || '') || [0, 0, 0]).slice(1).map(Number)
  const sar = /\bSAR (\d+):(\d+)/.exec(video?.[2] || '')
  if (sar && Number(sar[1]) && Number(sar[2])) width = Math.round((width * Number(sar[1])) / Number(sar[2]))
  const turn = /rotation of (-?\d+(?:\.\d+)?) degrees/.exec(stderr)
  if (turn && Math.round(Math.abs(Number(turn[1]))) % 180 === 90) [width, height] = [height, width]
  return {
    durationMs: d ? Math.round((Number(d[1]) * 3600 + Number(d[2]) * 60 + Number(d[3])) * 1000) || null : null,
    hasAudio: streams.some((s) => s[1] === 'Audio'),
    hasVideo: Boolean(video), width, height,
  }
}

/** Instants des images, comme `frame_times` de client/app/src/media_extract.rs. */
function frameTimes(start, end, wanted) {
  if (!wanted) return []
  const span = Math.max(0, end - start)
  const n = Math.min(wanted, Math.max(1, Math.ceil(span / MIN_FRAME_GAP)))
  const lead = start > 0 ? 0 : span / n / 2
  return Array.from({ length: n }, (_, i) => start + lead + (span / n) * i)
}

/**
 * Extraction par ffmpeg. `known` : ce que l'application a déjà rendu ; null si ffmpeg n'a rien
 * de plus à en tirer.
 */
async function byFfmpeg(ffmpeg, { file, dir, start, end, frames, audio, signal }, known) {
  const opts = { signal, cwd: dir }
  const probe = await run(ffmpeg, ['-nostdin', '-hide_banner', ...input(file)], opts)
  const report = { ...parseProbe(probe.stderr), audio: null, frames: [] }
  if (!report.hasAudio && !report.hasVideo) throw new Error(ffmpegError(probe.stderr))
  if (known) {
    const sound = audio && report.hasAudio && !known.audio
    const pictures = frames > 0 && report.hasVideo && !known.frames.length
    if (!sound && !pictures) return null
  }
  // Flux nu (MP3 sans en-tête de débit variable, AAC) : ffmpeg devine la durée et l'endroit où
  // sauter d'après le débit du début. Durée mesurée, et son lu depuis le début.
  const guessed = /Estimating duration from bitrate/.test(probe.stderr)
  if (report.durationMs === null || guessed) {
    // Durée absente (enregistrement en direct) ou devinée : fichier parcouru sans le décoder.
    const r = await run(ffmpeg, [...QUIET, '-progress', 'pipe:1', ...input(file), '-map', '0:V:0?', '-map', '0:a:0?', '-c', 'copy', '-f', 'null', '-'], opts)
    const last = [...r.stdout.matchAll(/^out_time_us=(\d+)/gm)].at(-1)
    report.durationMs = (last && Math.round(Number(last[1]) / 1000)) || report.durationMs
  }
  const stop = Math.min(end ?? Infinity, report.durationMs === null ? Infinity : report.durationMs / 1000)
  if (stop <= start) return report
  const seek = start > 0 ? ['-ss', String(start)] : []
  if (audio && report.hasAudio && !known?.audio) {
    const wav = path.join(dir, 'audio.wav')
    const length = Number.isFinite(stop) ? ['-t', String(stop - start)] : []
    // first_pts : une piste qui commence plus tard garde sa place, précédée de silence.
    const r = await run(ffmpeg, [...QUIET, ...(guessed ? [] : seek), ...input(file), ...(guessed ? seek : []), ...length, '-map', '0:a:0', '-af', 'aresample=async=1:first_pts=0', '-ac', '1', '-ar', String(SAMPLE_RATE), '-c:a', 'pcm_s16le', '-f', 'wav', wav], opts)
    if (sizeOf(wav) > 100) report.audio = wav
    else if (r.code !== 0) report.audioError = ffmpegError(r.stderr)
  }
  if (report.hasVideo && !known?.frames.length) {
    for (const t of frameTimes(start, Number.isFinite(stop) ? stop : start, frames)) {
      const out = path.join(dir, `frame-${String(report.frames.length + 1).padStart(2, '0')}.jpg`)
      const scale = `scale=w='min(${FRAME_SIDE},iw*sar)':h='min(${FRAME_SIDE},ih)':force_original_aspect_ratio=decrease,setsar=1`
      const r = await run(ffmpeg, [...QUIET, '-ss', t.toFixed(3), ...input(file), '-map', '0:V:0', '-frames:v', '1', '-vf', scale, '-q:v', '4', '-f', 'image2', '-update', '1', out], opts)
      if (sizeOf(out)) report.frames.push({ path: out, timeMs: Math.round(t * 1000) })
      else if (r.code !== 0) {
        if (!report.frames.length) report.videoError = ffmpegError(r.stderr)
        break
      }
    }
  }
  return report
}

// --- Choix -----------------------------------------------------------------------------------------

/** Premiers octets lisibles comme du texte : liste de lecture, pointeur Git LFS, fichier renommé. */
async function isText(file) {
  const fh = await fsp.open(file, 'r')
  try {
    const { bytesRead, buffer } = await fh.read(Buffer.alloc(32), 0, 32, 0)
    const head = buffer.subarray(0, bytesRead)
    return bytesRead > 0 && head.toString('latin1', 0, 4) !== 'RIFF' && head.every((b) => (b >= 32 && b < 127) || b === 9 || b === 10 || b === 13)
  } finally {
    await fh.close()
  }
}

async function extract(request) {
  if (await isText(request.file)) throw new Error('it holds text, not a recording (a playlist, a Git LFS pointer or a renamed file): look at it with the shell')
  const problems = []
  const attempt = async (name, work) => {
    // Un dossier par essai : pas de reste du précédent.
    const dir = path.join(request.dir, name)
    await fsp.mkdir(dir, { recursive: true })
    try {
      return await work({ ...request, dir })
    } catch (err) {
      if (err.name === 'AbortError') throw err
      problems.push(err.message)
      return null
    }
  }
  const exe = clientExe()
  const report = exe && await attempt('client', (r) => byClient(exe, r))
  const complete = report && !report.audioError && !report.videoError && (report.hasAudio || !request.audio) && (report.hasVideo || !request.frames)
  if (complete) return report
  const ffmpeg = findFfmpeg()
  const other = ffmpeg && await attempt('ffmpeg', (r) => byFfmpeg(ffmpeg, r, report))
  // Ce que chacun a su lire : souvent le son par Windows et les images par ffmpeg.
  if (other && report) return { ...other, audio: report.audio || other.audio, frames: report.frames.length ? report.frames : other.frames }
  if (other || report) return other || report
  if (!exe && !ffmpeg) throw new Error('nothing on this computer can decode it: HectorLLM decodes such files when its own window started the server (Windows), otherwise ffmpeg must be installed and in the PATH')
  throw new Error(`${problems.join('; ')}${ffmpeg ? '' : '. Installing ffmpeg (in the PATH) would let HectorLLM read more formats'}`)
}

module.exports = { extract, run, findFfmpeg, clientExe, parseProbe }
