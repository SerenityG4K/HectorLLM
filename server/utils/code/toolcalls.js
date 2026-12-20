'use strict'

// Repli pour les modèles (ou templates) qui écrivent leurs appels d'outils dans le
// texte au lieu d'utiliser le protocole natif. Formats reconnus :
//   - Hermes / Qwen2.5 :  <tool_call>{"name": "...", "arguments": {...}}</tool_call>
//   - Qwen3-Coder :       <tool_call><function=Name><parameter=x>v</parameter></function></tool_call>
//                         (aussi sans l'enveloppe <tool_call>)
//   - GLM-4.5 :           <tool_call>Name<arg_key>x</arg_key><arg_value>v</arg_value></tool_call>
//   - Mistral / Devstral : [TOOL_CALLS][{...}]  ·  [TOOL_CALLS]Name[ARGS]{...} (répétable)
//   - Llama 3 :           <|python_tag|>{...}
//   - LM Studio (modèles sans outils natifs) : [TOOL_REQUEST]{...}[END_TOOL_REQUEST]
//   - JSON {"name","arguments"} (éventuellement en bloc ```json) quand c'est TOUTE la réponse.
// Le texte restant (cleanedContent) est ce que l'utilisateur doit voir.

const NAME_RE = /^[A-Za-z_][\w.-]{0,63}$/

// --- JSON tolérant ---------------------------------------------------------------

/**
 * Répare les défauts courants du JSON produit par les petits modèles : virgules
 * finales, chaînes entre apostrophes, clés non citées, littéraux Python, retours à
 * la ligne bruts et antislashs invalides dans les chaînes (chemins Windows).
 */
function repairJson(src) {
  let out = ''
  let i = 0
  const n = src.length
  while (i < n) {
    const ch = src[i]
    if (ch === '"' || ch === "'") {
      const quote = ch
      let str = ''
      i++
      while (i < n) {
        const c = src[i]
        if (c === '\\') {
          const next = src[i + 1]
          if (next === undefined) { i++; break }
          if (quote === "'" && next === "'") { str += "'"; i += 2; continue }
          if (next === 'u' && !/^[0-9a-fA-F]{4}$/.test(src.slice(i + 2, i + 6))) { str += '\\\\'; i++; continue }
          if ('"\\/bfnrtu'.includes(next)) { str += c + next; i += 2; continue }
          str += '\\\\'
          i++
          continue
        }
        if (c === quote) { i++; break }
        if (c === '"') str += '\\"'
        else if (c === '\n') str += '\\n'
        else if (c === '\r') str += '\\r'
        else if (c === '\t') str += '\\t'
        else if (c < ' ') str += '\\u' + c.charCodeAt(0).toString(16).padStart(4, '0')
        else str += c
        i++
      }
      out += '"' + str + '"'
      continue
    }
    if (/[A-Za-z_$]/.test(ch)) {
      let j = i
      while (j < n && /[\w$-]/.test(src[j])) j++
      const word = src.slice(i, j)
      if (/^\s*:/.test(src.slice(j, j + 20))) out += JSON.stringify(word)
      else out += { True: 'true', False: 'false', None: 'null', undefined: 'null', NaN: 'null' }[word] ?? word
      i = j
      continue
    }
    if (ch === ',' && /^\s*[}\]]/.test(src.slice(i + 1, i + 200))) { i++; continue }
    out += ch
    i++
  }
  return out
}

function stripFences(text) {
  const m = /^\s*```[\w-]*[ \t]*\r?\n?([\s\S]*?)\r?\n?```\s*$/.exec(text)
  return m ? m[1] : text
}

/**
 * JSON.parse tolérant. Lève une Error (message anglais) si rien n'est récupérable.
 * @param {string} text
 */
function parseLooseJson(text) {
  const raw = String(text ?? '')
  try { return JSON.parse(raw) } catch (err) {
    let s = stripFences(raw.trim())
    const start = s.search(/[{[]/)
    if (start > 0) s = s.slice(start)
    const last = Math.max(s.lastIndexOf('}'), s.lastIndexOf(']'))
    if (last !== -1 && last < s.length - 1) s = s.slice(0, last + 1)
    try { return JSON.parse(s) } catch { /* réparation ci-dessous */ }
    try { return JSON.parse(repairJson(s)) } catch {
      throw new Error(err.message)
    }
  }
}

// --- Normalisation d'un appel ------------------------------------------------------

function argsToString(args) {
  if (args == null) return '{}'
  if (typeof args === 'string') return args.trim() || '{}'
  return JSON.stringify(args)
}

/** { name, arguments } à partir d'un objet JSON d'appel (formes OpenAI, Hermes, Llama…). */
function callFromObject(obj) {
  if (!obj || typeof obj !== 'object' || Array.isArray(obj)) return null
  if (obj.function && typeof obj.function === 'object') return callFromObject({ ...obj.function })
  const name = [obj.name, obj.tool, obj.tool_name, obj.function].find((v) => typeof v === 'string')
  if (!name || !NAME_RE.test(name.trim())) return null
  const args = obj.arguments ?? obj.parameters ?? obj.args ?? obj.input ?? obj.params ?? {}
  return { name: name.trim(), arguments: argsToString(args) }
}

function callsFromJson(text) {
  let value
  try { value = parseLooseJson(text) } catch { return null }
  const list = Array.isArray(value) ? value : [value]
  const calls = list.map(callFromObject)
  return calls.length && calls.every(Boolean) ? calls : null
}

// Valeur d'un <parameter=…> : une ligne vide d'encadrement retirée ; tableaux et
// objets JSON décodés (les scalaires restent des chaînes, typées ensuite d'après le schéma).
function parameterValue(raw) {
  let v = raw.replace(/^\r?\n/, '').replace(/\r?\n$/, '')
  const t = v.trim()
  if (/^[[{]/.test(t)) {
    try { return parseLooseJson(t) } catch { /* texte brut */ }
  }
  return v
}

function parseQwenFunction(body) {
  const fn = /<function=([^>\s]+)\s*>([\s\S]*?)(?:<\/function>|$)/.exec(body)
  if (!fn || !NAME_RE.test(fn[1])) return null
  const args = {}
  const re = /<parameter=([^>\s]+)\s*>([\s\S]*?)(?:<\/parameter>|(?=<parameter=)|(?=<\/function>)|$)/g
  let m
  while ((m = re.exec(fn[2]))) args[m[1]] = parameterValue(m[2])
  return { name: fn[1], arguments: JSON.stringify(args) }
}

function parseGlm(body) {
  const nameMatch = /^\s*([A-Za-z_][\w.-]{0,63})\s*(?=<arg_key>|$)/.exec(body)
  if (!nameMatch) return null
  const args = {}
  const re = /<arg_key>([\s\S]*?)<\/arg_key>\s*<arg_value>([\s\S]*?)(?:<\/arg_value>|$)/g
  let m
  while ((m = re.exec(body))) args[m[1].trim()] = parameterValue(m[2])
  return { name: nameMatch[1], arguments: JSON.stringify(args) }
}

function parseBody(body) {
  if (/<function=/.test(body)) {
    const call = parseQwenFunction(body)
    return call ? [call] : null
  }
  const trimmed = stripFences(body.trim())
  if (/^[{[]/.test(trimmed)) return callsFromJson(trimmed)
  const glm = parseGlm(trimmed)
  return glm ? [glm] : null
}

/** Segments <open>…</close> ; une balise non fermée court jusqu'à la suivante ou la fin. */
function segments(text, open, close) {
  const out = []
  let from = 0
  for (;;) {
    const start = text.indexOf(open, from)
    if (start === -1) break
    const bodyStart = start + open.length
    const end = text.indexOf(close, bodyStart)
    const nextOpen = text.indexOf(open, bodyStart)
    let bodyEnd
    let stop
    if (end !== -1 && (nextOpen === -1 || end < nextOpen)) { bodyEnd = end; stop = end + close.length }
    else if (nextOpen !== -1) { bodyEnd = nextOpen; stop = nextOpen }
    else { bodyEnd = text.length; stop = text.length }
    out.push({ start, stop, body: text.slice(bodyStart, bodyEnd) })
    from = stop
  }
  return out
}

function removeSegments(text, segs) {
  let out = ''
  let pos = 0
  for (const s of segs) {
    out += text.slice(pos, s.start)
    pos = s.stop
  }
  return (out + text.slice(pos)).replace(/\n{3,}/g, '\n\n').trim()
}

// Fin de message éventuellement recopiée par le modèle.
const END_TOKENS_RE = /(?:<\/s>|<\|(?:eom_id|eot_id|im_end|end)\|>)\s*$/

/** Mistral / Devstral : « [TOOL_CALLS][{…}] » ou « [TOOL_CALLS]Nom[ARGS]{…} » (répété), après un texte éventuel. */
function parseMistral(text) {
  const at = text.indexOf('[TOOL_CALLS]')
  if (at === -1) return null
  const before = text.slice(0, at).trim()
  const body = text.slice(at).replace(END_TOKENS_RE, '')
  if (/\[ARGS\]/.test(body)) {
    const heads = [...body.matchAll(/\[TOOL_CALLS\]\s*([A-Za-z_][\w.-]{0,63})\s*(?:\[CALL_ID\]\s*[\w-]*\s*)?\[ARGS\]/g)]
    if (!heads.length) return null
    const calls = []
    for (let k = 0; k < heads.length; k++) {
      const start = heads[k].index + heads[k][0].length
      const end = k + 1 < heads.length ? heads[k + 1].index : body.length
      let args
      try { args = parseLooseJson(body.slice(start, end).trim() || '{}') } catch { return null }
      if (!args || typeof args !== 'object' || Array.isArray(args)) return null
      calls.push({ name: heads[k][1], arguments: argsToString(args) })
    }
    return { calls, cleanedContent: before }
  }
  const calls = callsFromJson(body.slice('[TOOL_CALLS]'.length).trim())
  return calls ? { calls, cleanedContent: before } : null
}

/**
 * Extrait les appels d'outils écrits en texte.
 * @param {string} content  réponse du modèle (raisonnement <think> déjà retiré de préférence)
 * @returns {{ calls: Array<{ name: string, arguments: string }>, cleanedContent: string }}
 */
function parseTextToolCalls(content) {
  const text = String(content ?? '')
  const none = { calls: [], cleanedContent: text.trim() }
  if (!text.trim()) return none

  // 1) <tool_call>…</tool_call>, puis [TOOL_REQUEST]…[END_TOOL_REQUEST] (repli de LM Studio)
  for (const [open, close] of [['<tool_call>', '</tool_call>'], ['[TOOL_REQUEST]', '[END_TOOL_REQUEST]']]) {
    const tagged = segments(text, open, close)
    if (!tagged.length) continue
    const calls = []
    const used = []
    for (const seg of tagged) {
      const parsed = parseBody(seg.body)
      if (parsed) { calls.push(...parsed); used.push(seg) }
    }
    if (calls.length) return { calls, cleanedContent: removeSegments(text, used) }
  }

  // 2) <function=Name>…</function> sans enveloppe
  if (/<function=[^>\s]+\s*>/.test(text)) {
    const segs = segments(text, '<function=', '</function>')
    const calls = []
    const used = []
    for (const seg of segs) {
      const call = parseQwenFunction('<function=' + seg.body + '</function>')
      if (call) { calls.push(call); used.push(seg) }
    }
    if (calls.length) return { calls, cleanedContent: removeSegments(text, used) }
  }

  // 3) Mistral / Devstral ([TOOL_CALLS]…) et Llama (<|python_tag|>{…}), après un texte éventuel
  const mistral = parseMistral(text)
  if (mistral) return mistral
  const tag = text.indexOf('<|python_tag|>')
  if (tag !== -1) {
    const calls = callsFromJson(text.slice(tag + '<|python_tag|>'.length).replace(END_TOKENS_RE, '').trim())
    if (calls) return { calls, cleanedContent: text.slice(0, tag).trim() }
  }

  // 4) Réponse entièrement JSON (bloc ```json ou objet nu) de la forme {"name","arguments"}
  const whole = stripFences(text.trim()).trim()
  if (/^[{[][\s\S]*[}\]]$/.test(whole) && /"(?:name|function)"\s*:/.test(whole)) {
    const calls = callsFromJson(whole)
    if (calls && calls.every((c) => c.arguments !== undefined)) {
      // Exige un champ d'arguments explicite pour ne pas prendre un JSON de réponse pour un appel.
      const value = (() => { try { return parseLooseJson(whole) } catch { return null } })()
      const list = Array.isArray(value) ? value : [value]
      const explicit = list.every((o) => o && (o.function?.arguments !== undefined || ['arguments', 'parameters', 'args', 'input', 'params'].some((k) => o[k] !== undefined)))
      if (explicit) return { calls, cleanedContent: '' }
    }
  }
  return none
}

// --- Filtre de diffusion --------------------------------------------------------------

// Marqueur d'ouverture → balise de fermeture (null = l'appel court jusqu'à la fin du flux).
const HIDE = {
  '<tool_call>': '</tool_call>',
  '<function=': '</function>',
  '[TOOL_REQUEST]': '[END_TOOL_REQUEST]',
  '[TOOL_CALLS]': null,
  '<|python_tag|>': null,
}
const MARKERS = Object.keys(HIDE)
const TO_END = Symbol('to-end')

/**
 * Filtre les jetons diffusés à l'UI : masque les appels écrits en texte
 * (<tool_call>…, <function=…, [TOOL_CALLS]…) hors raisonnement <think>, en retenant
 * la fin d'un morceau qui pourrait être le début d'une balise. N'affecte pas le
 * contenu accumulé.
 */
class ToolCallStreamFilter {
  constructor(emit) {
    this.emit = emit
    this.pending = ''
    this.inThink = false
    this.hidden = null // balise de fermeture attendue quand un appel est masqué (TO_END : jusqu'à la fin)
  }

  push(token) {
    this.pending += token
    this.drain(false)
  }

  flush() {
    this.drain(true)
    if (this.pending && !this.hidden) this.emit(this.pending)
    this.pending = ''
  }

  drain(final) {
    for (;;) {
      if (!this.pending) return
      if (this.hidden === TO_END) {
        this.pending = ''
        return
      }
      if (this.hidden) {
        const end = this.pending.indexOf(this.hidden)
        if (end === -1) {
          // On garde de quoi reconnaître la balise de fermeture à cheval sur deux jetons.
          this.pending = this.pending.slice(-this.hidden.length)
          return
        }
        this.pending = this.pending.slice(end + this.hidden.length)
        this.hidden = null
        continue
      }
      if (this.inThink) {
        const end = this.pending.indexOf('</think>')
        if (end === -1) {
          const keep = final ? 0 : partialSuffix(this.pending, ['</think>'])
          const out = this.pending.slice(0, this.pending.length - keep)
          if (out) this.emit(out)
          this.pending = this.pending.slice(this.pending.length - keep)
          return
        }
        this.emit(this.pending.slice(0, end + 8))
        this.pending = this.pending.slice(end + 8)
        this.inThink = false
        continue
      }
      const candidates = [...MARKERS, '<think>'].map((m) => ({ m, i: this.pending.indexOf(m) })).filter((c) => c.i !== -1)
      if (!candidates.length) {
        const keep = final ? 0 : partialSuffix(this.pending, [...MARKERS, '<think>'])
        const out = this.pending.slice(0, this.pending.length - keep)
        if (out) this.emit(out)
        this.pending = this.pending.slice(this.pending.length - keep)
        return
      }
      const first = candidates.sort((a, b) => a.i - b.i)[0]
      if (first.i > 0) this.emit(this.pending.slice(0, first.i))
      if (first.m === '<think>') {
        this.emit('<think>')
        this.pending = this.pending.slice(first.i + 7)
        this.inThink = true
      } else {
        this.hidden = HIDE[first.m] || TO_END
        this.pending = this.pending.slice(first.i + first.m.length)
      }
    }
  }
}

/** Longueur du plus long suffixe de `text` qui est un préfixe strict d'un des marqueurs. */
function partialSuffix(text, markers) {
  let best = 0
  for (const m of markers) {
    for (let len = Math.min(m.length - 1, text.length); len > best; len--) {
      if (text.endsWith(m.slice(0, len))) { best = len; break }
    }
  }
  return best
}

/** Vrai si le texte contient un marqueur d'appel d'outil écrit en texte. */
function hasTextToolCall(text) {
  const s = String(text ?? '')
  return MARKERS.some((m) => s.includes(m))
}

module.exports = { parseTextToolCalls, parseLooseJson, repairJson, hasTextToolCall, ToolCallStreamFilter }
