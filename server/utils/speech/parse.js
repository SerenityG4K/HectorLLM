'use strict'

/**
 * Lecture de ce qu'écrivent les programmes de whisper.cpp (version b5907). Tout ce qui dépend de
 * leur présentation est ici : c'est le seul fichier à reprendre si une version la change.
 *
 *   parseParakeet({ stdout, stderr })   → { text, segments, language: null }
 *   parseWhisper({ json, stdout })      → { text, segments, language }
 *   engineError(stderr)                 → première erreur annoncée par le programme, ou null
 *   progress(texte)                     → dernier avancement annoncé (0..1), ou null
 *
 * Segments : { start, end, text }, en secondes depuis le début du morceau. Les sorties sont des
 * Buffer (ou des chaînes, dans les tests).
 *
 * parakeet-cli écrit le texte sur la sortie standard, au fil de l'eau, et avec --print-segments
 * les segments et leurs jetons sur la sortie d'erreur :
 *   Segments (1):
 *   Segment 0: [0 -> 1101] "And so, my fellow Americans, …"
 *   Tokens [38]:
 *     [ 0] id= 1976 frame=  3 dur_idx= 4 dur_val= 4 p=0.9996 plog=-15.6206 t0=  24 t1=  56 word_start=true "▁And"
 * Les temps sont en centièmes de seconde. Il n'y a qu'un segment par fichier : les phrases sont
 * retrouvées à partir des jetons.
 */

// Les sorties sont lues octet par octet (latin1), puis chaque texte est décodé en UTF-8 une fois
// recollé : un caractère peut être coupé entre deux jetons comme entre deux lectures.
const bytes = (v) => (Buffer.isBuffer(v) ? v : Buffer.from(String(v ?? ''), 'utf8')).toString('latin1')
const utf8 = (s) => Buffer.from(s, 'latin1').toString('utf8')

const clean = (s) => String(s || '').replace(/\s+/g, ' ').trim()
/** Pour comparer deux textes sans tenir compte des espaces. */
const squash = (s) => String(s || '').replace(/[\s▁]+/g, '')

const SEGMENT_RE = /^\s*Segment\s+\d+:\s*\[\s*(-?\d+)\s*->\s*(-?\d+)\s*\]\s*"(.*)"\s*$/
const TOKEN_RE = /^\s*\[\s*\d+\]\s*id=.*?\bt0=\s*(-?\d+)\s+t1=\s*(-?\d+)(?:\s+word_start=(true|false|0|1))?\s+"(.*)"\s*$/

/** Jetons qui ne sont pas du texte : un signe inconnu du modèle (« ° ») sort en « <unk> », absent du texte annoncé. */
const SPECIAL = /^▁?<(?:unk|pad|blank|s|\/s|\|[^|>]*\|)>$/

/** Lignes de journal qui peuvent se mêler au texte de la sortie standard. */
const LOG_RE = new RegExp([
  /^(?:parakeet|whisper|ggml|gguf|llama|sentencepiece)\w*\s*:/,
  /^(?:main|system_info|load_backend|read_audio_data|register_\w+|output_\w+)\s*:/,
  /^Processing audio(?: \(\d|: total_frames)/,
  /^Processing file: /,
  /^(?:Loading Parakeet model from|Output written to): /,
  /^Successfully loaded Parakeet model/,
  /^error: /,
  /^Segments \(\d+\):/,
  /^Segment \d+: \[/,
  /^Tokens \[\d+\]:/,
  /^\s*\[\s*\d+\] id=/,
].map((r) => `(?:${r.source})`).join('|'))

/** Coupe après une fin de phrase, sauf après une initiale ou une abréviation (« M. Martin »). */
const SENTENCE_END = /[.?!…]["'»”’)\]]*$/
const ABBREVIATION = /(?:^|[\s'’(])(?:\p{Lu}|Dr|Mr|Mrs|Ms|St|cf|ex|vs)\.$/u
/** Un silence de plus de 1,5 s sépare deux segments ; au-delà de 15 s on coupe à la virgule. */
const LONG_GAP = 1.5
const SOFT_LIMIT = 15
const HARD_LIMIT = 30

/** Jetons [{ start, end, word, text }] → phrases [{ start, end, text }]. */
function sentences(tokens) {
  const out = []
  let cur = null
  const flush = () => {
    const text = cur ? clean(cur.text) : ''
    if (text) out.push({ start: cur.start, end: cur.end, text })
    cur = null
  }
  for (const t of tokens) {
    if (cur && t.word) {
      const text = cur.text.trimEnd()
      const length = cur.end - cur.start
      if ((SENTENCE_END.test(text) && !ABBREVIATION.test(text)) || t.start - cur.end > LONG_GAP
        || (length > SOFT_LIMIT && /[,;:]$/.test(text)) || length > HARD_LIMIT) flush()
    }
    if (!cur) cur = { start: t.start, end: t.end, text: '' }
    cur.text += t.text
    cur.end = Math.max(cur.end, t.end)
  }
  flush()
  return out
}

function parseParakeet({ stdout, stderr } = {}) {
  const segments = []
  for (const line of `${bytes(stderr)}\n${bytes(stdout)}`.split(/\r?\n/)) {
    const s = SEGMENT_RE.exec(line)
    if (s) {
      segments.push({ start: s[1] / 100, end: s[2] / 100, text: clean(utf8(s[3])), tokens: [] })
      continue
    }
    const t = segments.length ? TOKEN_RE.exec(line) : null
    if (t) segments.at(-1).tokens.push({ start: t[1] / 100, end: t[2] / 100, wordStart: t[3] === 'true' || t[3] === '1', raw: t[4] })
  }
  const out = []
  for (const s of segments) {
    if (!s.text) continue
    // Un caractère peut être coupé entre deux jetons : le morceau incomplet rejoint le suivant.
    const tokens = []
    let pending = null
    for (const t of s.tokens) {
      const raw = pending ? pending.raw + t.raw : t.raw
      const first = pending || t
      const text = utf8(raw)
      if (text.endsWith('\ufffd') && t !== s.tokens.at(-1)) { pending = { ...first, raw }; continue }
      pending = null
      if (SPECIAL.test(text)) continue
      const piece = text.replace(/▁/g, ' ')
      const word = first.wordStart || /^\s/.test(piece)
      tokens.push({ start: first.start, end: Math.max(first.end, t.end), word, text: word && !/^\s/.test(piece) ? ` ${piece}` : piece })
    }
    const rebuilt = sentences(tokens)
    // Des jetons qui ne redonnent pas le texte annoncé (format changé) : le segment tel quel.
    if (rebuilt.length && squash(rebuilt.map((r) => r.text).join('')) === squash(s.text)) out.push(...rebuilt)
    else out.push({ start: s.start, end: s.end, text: s.text })
  }
  const text = segments.length
    ? clean(out.map((s) => s.text).join(' '))
    : clean(utf8(bytes(stdout)).split(/\r?\n/).filter((l) => !LOG_RE.test(l)).join(' '))
  return { text, segments: out, language: null }
}

/** Repères de whisper pour ce qui n'est pas de la parole : « [Musique] », « (rires) », « ♪ ». */
const NOT_SPEECH = /^(?:\[[^\]]*\]|\([^)]*\)|\*[^*]*\*|[♪♫\s.…-]+)$/
/** Signatures de sous-titreurs que whisper invente sur les silences. */
const INVENTED = /^(?:sous-titr\w+ (?:réalisé\w* )?par (?:la communauté d['’]amara\.org|.{0,40}amara\.org)|sous-titrage (?:ST['’] ?\d+|Société Radio-Canada)|subtitles by the amara\.org community)[\s.!]*$/i

const STDOUT_LINE = /^\s*\[(\d+):(\d+):(\d+)[.,](\d+)\s*-->\s*(\d+):(\d+):(\d+)[.,](\d+)\]\s?(.*)$/

function parseWhisper({ json, stdout } = {}) {
  let rows = null
  let language = null
  try {
    const doc = JSON.parse(utf8(bytes(json)))
    language = /^[a-z]{2,3}$/.test(doc?.result?.language || '') ? doc.result.language : null
    rows = doc.transcription.map((s) => ({ start: Number(s.offsets?.from) / 1000 || 0, end: Number(s.offsets?.to) / 1000 || 0, text: String(s.text || '') }))
  } catch { /* fichier absent ou illisible : la sortie standard porte les mêmes segments */ }
  if (!rows) {
    rows = []
    const s = (h, m, sec, ms) => h * 3600 + m * 60 + Number(sec) + Number(`0.${ms}`)
    for (const line of utf8(bytes(stdout)).split(/\r?\n/)) {
      const m = STDOUT_LINE.exec(line)
      if (m) rows.push({ start: s(m[1], m[2], m[3], m[4]), end: s(m[5], m[6], m[7], m[8]), text: m[9] })
    }
  }
  rows = rows.filter((r) => clean(r.text) && !NOT_SPEECH.test(clean(r.text)) && !INVENTED.test(clean(r.text)))
  // Recollés tels quels : whisper met lui-même les espaces (le chinois et le japonais n'en ont pas).
  return { text: clean(rows.map((r) => r.text).join('')), segments: rows.map((r) => ({ ...r, text: clean(r.text) })), language }
}

/** Erreur annoncée (« error: failed to … ») : ces programmes sortent parfois avec le code 0. */
function engineError(stderr) {
  const line = utf8(bytes(stderr)).split(/\r?\n/).find((l) => /^\s*error: /i.test(l))
  return line ? clean(line).replace(/^error: /i, '').slice(0, 200) : null
}

function progress(text) {
  const all = [...String(text).matchAll(/progress\s*=\s*(\d{1,3})\s*%/g)]
  return all.length ? Math.min(1, Number(all.at(-1)[1]) / 100) : null
}

module.exports = { parseParakeet, parseWhisper, engineError, progress, sentences }
