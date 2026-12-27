'use strict'

// Faux parakeet-cli / whisper-cli (HECTOR_SPEECH_FAKE) : même ligne de commande et même
// présentation que ceux de whisper.cpp b5907, sans modèle.
//   node fake-speech.js <parakeet-cli|whisper-cli> <arguments du programme…>
//
// Variables :
//   FAKE_SPEECH_TEXT      texte « reconnu » ({s} : durée du WAV reçu, en secondes entières)
//   FAKE_SPEECH_LANGUAGE  langue annoncée par whisper-cli avec -l auto (défaut : fr)
//   FAKE_SPEECH_DELAY_MS  attente avant de répondre
//   FAKE_SPEECH_MODE      load-fail (code 1), read-fail (erreur, mais code 0), plain (texte sans segments)
//   FAKE_SPEECH_LOG       fichier où noter chaque appel (une ligne JSON)

const fs = require('node:fs')

const [program, ...args] = process.argv.slice(2)
const value = (...names) => { const i = args.findIndex((a) => names.includes(a)); return i < 0 ? null : args[i + 1] }

const wav = fs.readFileSync(value('-f'))
const seconds = (wav.length - 44) / 32000
const text = (process.env.FAKE_SPEECH_TEXT ?? 'Bonjour, ceci est un essai. L’été, il fait très chaud !').replaceAll('{s}', String(Math.round(seconds)))
const mode = process.env.FAKE_SPEECH_MODE || ''

if (process.env.FAKE_SPEECH_LOG) {
  fs.appendFileSync(process.env.FAKE_SPEECH_LOG, `${JSON.stringify({ program, args, cwd: process.cwd(), seconds, pid: process.pid, header: wav.toString('latin1', 0, 4) })}\n`)
}

/** Écrit octet par octet autour des accents : une lecture peut couper un caractère. */
function write(stream, s) {
  const b = Buffer.from(s, 'utf8')
  for (let i = 0; i < b.length; i += 5) stream.write(b.subarray(i, i + 5))
}

function parakeet() {
  write(process.stderr, `Loading Parakeet model from: ${value('-m')}\n`)
  if (mode === 'load-fail') {
    write(process.stderr, `error: failed to load Parakeet model from '${value('-m')}'\n`)
    return 1
  }
  write(process.stderr, 'Successfully loaded Parakeet model\nsystem_info: n_threads = 4 / 16 | CPU : AVX2 = 1 |\n')
  if (mode === 'read-fail') {
    write(process.stderr, `error: failed to read audio file '${value('-f')}'\n`)
    return 0
  }
  write(process.stdout, `${text}\n`)
  if (mode === 'plain' || !args.includes('--print-segments')) return 0
  const total = Math.round(seconds * 100)
  // Jetons à la manière de SentencePiece : « ▁mot », puis la ponctuation à part.
  const pieces = text.split(' ').filter(Boolean).flatMap((w) => {
    const m = /^(.+?)([.,!?…]*)$/u.exec(w)
    return m[2] ? [`▁${m[1]}`, m[2]] : [`▁${m[1]}`]
  })
  const step = pieces.length ? total / pieces.length : 0
  const lines = pieces.map((p, i) => {
    const t0 = Math.round(i * step)
    return `  [${String(i).padStart(2)}] id=${String(1000 + i).padStart(5)} frame=${String(Math.floor(t0 / 8)).padStart(3)} dur_idx= 4 dur_val= 4 p=0.9996 plog=-15.6206 t0=${String(t0).padStart(4)} t1=${String(Math.round((i + 1) * step)).padStart(4)} word_start=${p.startsWith('▁')} "${p}"`
  })
  write(process.stderr, `\nSegments (${text ? 1 : 0}):\n`)
  if (text) write(process.stderr, `Segment 0: [0 -> ${total}] "${text}"\nTokens [${pieces.length}]:\n${lines.join('\n')}\n`)
  return 0
}

function whisper() {
  if (mode === 'load-fail') {
    write(process.stderr, 'error: failed to initialize whisper context\n')
    return 3
  }
  if (args.includes('-pp')) write(process.stderr, 'whisper_print_progress_callback: progress =  50%\n')
  const asked = value('-l')
  const ms = Math.round(seconds * 1000)
  fs.writeFileSync(`${value('-of')}.json`, JSON.stringify({
    systeminfo: 'fake', result: { language: asked === 'auto' ? process.env.FAKE_SPEECH_LANGUAGE || 'fr' : asked },
    transcription: text ? [
      { timestamps: { from: '00:00:00,000', to: '00:00:00,500' }, offsets: { from: 0, to: 500 }, text: ' [Musique]' },
      { timestamps: { from: '00:00:00,500', to: '' }, offsets: { from: 500, to: ms }, text: ` ${text}` },
    ] : [],
  }, null, '\t'))
  write(process.stdout, `\n[00:00:00.000 --> 00:00:00.500]   [Musique]\n[00:00:00.500 --> 00:00:01.000]   ${text}\n`)
  return 0
}

setTimeout(() => { process.exitCode = program === 'whisper-cli' ? whisper() : parakeet() }, Number(process.env.FAKE_SPEECH_DELAY_MS) || 0)
