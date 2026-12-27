'use strict'

// Ce que voit le code du modèle (outil run_code). Cette fonction n'est jamais appelée par le
// serveur : son TEXTE est réévalué dans un contexte vm neuf, dans le processus enfant
// (child.js). Elle ne ferme donc sur rien de ce module, et tout ce qu'elle crée (console, aides,
// erreurs, promesses) appartient au royaume du contexte : aucun objet de Node n'y entre. Les
// échanges avec le processus sont des chaînes.

/**
 * Prépare le contexte et renvoie `api(op, valeur)`, seule prise du processus enfant :
 *   files (JSON)   fichiers de la discussion
 *   keep (valeur)  promesse du code, gardée sans y toucher
 *   settle         attend cette promesse
 *   tick           lance la prochaine minuterie (vrai s'il y en avait une)
 *   collect        bilan en JSON (sans le contenu des fichiers)
 *   file (rang)    contenu d'un fichier créé : « t » et son texte, ou « b » et son base64
 */
function contextRuntime(limitsJson) {
  'use strict'
  const G = globalThis
  const { parse, stringify } = JSON
  const { defineProperty, getPrototypeOf, keys } = Object
  const { apply } = Reflect
  const promiseThen = Promise.prototype.then
  const limits = parse(limitsJson)

  // --- Mémoire hors du tas -------------------------------------------------------------------

  // Les octets des tableaux typés et les objets Intl vivent hors du tas : --max-old-space-size ne
  // les borne pas, et une boucle en remplit des gigaoctets par seconde. Tout ce qui en réserve
  // est donc compté ici. Le total ne redescend jamais : rien ne dit ce qui a été libéré.
  let reserved = 0
  const charge = (bytes, advice) => {
    if (!(bytes > 0)) return
    if (reserved + bytes > limits.buffers) throw new RangeError(`Too much memory: ${limits.buffers / 1048576} MB at most in all for ${advice}`)
    reserved += bytes
  }
  const TYPED = 'typed arrays, freed ones included. Reuse one array instead of creating new ones.'
  const boundMemory = () => {
    const { construct, get } = Reflect
    const { isView } = ArrayBuffer
    const listOf = Array.from
    const getter = (proto, key) => Object.getOwnPropertyDescriptor(proto, key).get
    const TypedArray = getPrototypeOf(Uint8Array)
    const viewBytes = getter(TypedArray.prototype, 'byteLength')
    const viewLength = getter(TypedArray.prototype, 'length')
    const bufferBytes = getter(ArrayBuffer.prototype, 'byteLength')
    const isBuffer = (v) => { try { apply(bufferBytes, v, []); return true } catch { return false } }
    const replace = (home, name, Native, traps) => {
      const Bounded = new Proxy(Native, traps)
      defineProperty(home, name, { value: Bounded, writable: true, configurable: true, enumerable: false })
      // Sans cela, new Uint8Array(1).constructor rendrait l'original.
      defineProperty(Native.prototype, 'constructor', { value: Bounded, writable: true, configurable: true, enumerable: false })
      return Bounded
    }
    // Un résultat pas plus grand que sa source : compté après coup, s'il ne l'a pas déjà été.
    const countResult = (proto, names, size) => {
      for (const name of names) {
        const native = proto[name]
        if (typeof native !== 'function') continue
        defineProperty(proto, name, { value: { [name](...args) {
          const before = reserved
          const made = apply(native, this, args)
          if (reserved === before) charge(apply(size, made, []), TYPED)
          return made
        } }[name], writable: true, configurable: true, enumerable: false })
      }
    }

    for (const name of Object.getOwnPropertyNames(G)) {
      const Native = G[name]
      if (typeof Native !== 'function' || getPrototypeOf(Native) !== TypedArray) continue
      const width = Native.BYTES_PER_ELEMENT
      const Bounded = replace(G, name, Native, {
        construct(target, args, by) {
          const from = args[0]
          const before = reserved
          let given = args
          if (from === null || typeof from !== 'object' && typeof from !== 'function') {
            const n = from === undefined ? 0 : +from
            charge(n * width, TYPED)
            given = [n]
          } else if (!isBuffer(from)) {
            // Une liste ordinaire, relue une seule fois et tenue par la limite du tas.
            const list = isView(from) && !(from instanceof DataView) ? from : listOf(from)
            charge((list === from ? apply(viewLength, from, []) : list.length) * width, TYPED)
            given = [list]
          }
          const made = construct(target, given, by === Bounded ? target : by)
          if (given !== args) charge(apply(viewBytes, made, []) - (reserved - before), TYPED)
          return made
        },
      })
      countResult(Native, ['fromBase64', 'fromHex'], viewBytes)
    }
    countResult(TypedArray.prototype, ['slice', 'map', 'filter', 'toReversed', 'toSorted', 'with'], viewBytes)

    const Buffers = ArrayBuffer
    const Bounded = replace(G, 'ArrayBuffer', Buffers, {
      construct(target, args, by) {
        const n = +(args[0] ?? 0)
        const max = args[1] === null || typeof args[1] !== 'object' ? undefined : get(args[1], 'maxByteLength')
        charge(Math.max(n, max === undefined ? 0 : +max), TYPED)
        return construct(target, max === undefined ? [n] : [n, { maxByteLength: +max }], by === Bounded ? target : by)
      },
    })
    countResult(Buffers.prototype, ['slice'], bufferBytes)
    for (const name of ['transfer', 'transferToFixedLength']) {
      const native = Buffers.prototype[name]
      if (typeof native !== 'function') continue
      defineProperty(Buffers.prototype, name, { value: { [name](size) {
        const n = size === undefined ? apply(bufferBytes, this, []) : +size
        charge(n, TYPED)
        return apply(native, this, [n])
      } }[name], writable: true, configurable: true, enumerable: false })
    }

    // Tailles mesurées (Node 24), arrondies au-dessus.
    const weights = { DateTimeFormat: 32768, DisplayNames: 45056, Segmenter: 8192, RelativeTimeFormat: 10240, DurationFormat: 10240 }
    const { resolvedOptions } = Intl.DateTimeFormat.prototype
    // Calendrier chinois, hébreu, japonais… : dix fois plus lourd que le grégorien.
    const weighMade = (made) => { if (apply(resolvedOptions, made, []).calendar !== 'gregory') charge(327680, 'Intl objects. Create the Intl.DateTimeFormat once, before the loop.'); return made }
    // segment() et chaque parcours de son résultat gardent une copie du texte.
    const { segment } = Intl.Segmenter.prototype
    const Segments = getPrototypeOf(apply(segment, new Intl.Segmenter(), ['']))
    const { containing, [Symbol.iterator]: iterate } = Segments
    const weighText = (s) => charge(4096 + 2 * s.length, 'Intl.Segmenter. Give it shorter texts, once each.')
    defineProperty(Intl.Segmenter.prototype, 'segment', { value: { segment(input) { const s = `${input}`; weighText(s); return apply(segment, this, [s]) } }.segment, writable: true, configurable: true, enumerable: false })
    defineProperty(Segments, Symbol.iterator, { value: { [Symbol.iterator]() { weighText(apply(containing, this, [0])?.input ?? ''); return apply(iterate, this, []) } }[Symbol.iterator], writable: true, configurable: true, enumerable: false })
    for (const name of Object.getOwnPropertyNames(Intl)) {
      const Native = Intl[name]
      if (typeof Native !== 'function' || !Native.prototype) continue
      const weigh = () => charge(weights[name] || 2048, `Intl objects. Create the Intl.${name} once, before the loop.`)
      const checked = name === 'DateTimeFormat' ? weighMade : (made) => made
      const Bounded = replace(Intl, name, Native, {
        construct(target, args, by) { weigh(); return checked(construct(target, args, by === Bounded ? target : by)) },
        apply(target, self, args) { weigh(); return checked(apply(target, self, args)) },
      })
    }
  }
  boundMemory()

  // --- Texte et octets ---------------------------------------------------------------------

  const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'
  const B64_VALUE = new Uint8Array(128).fill(255)
  for (let i = 0; i < 64; i++) B64_VALUE[B64.charCodeAt(i)] = i

  const toBase64 = (bytes) => {
    const parts = []
    let s = ''
    for (let i = 0; i < bytes.length; i += 3) {
      const [a, b, c] = [bytes[i], bytes[i + 1], bytes[i + 2]]
      s += B64[a >> 2] + B64[((a & 3) << 4) | ((b || 0) >> 4)] + (b === undefined ? '=' : B64[((b & 15) << 2) | ((c || 0) >> 6)]) + (c === undefined ? '=' : B64[c & 63])
      if (s.length > 8192) { parts.push(s); s = '' }
    }
    parts.push(s)
    return parts.join('')
  }
  const fromBase64 = (text) => {
    const s = String(text).replace(/[\s=]+/g, '').replace(/-/g, '+').replace(/_/g, '/')
    const out = new Uint8Array(Math.floor(s.length * 3 / 4))
    let bits = 0, held = 0, n = 0
    for (let i = 0; i < s.length; i++) {
      const v = s.charCodeAt(i) < 128 ? B64_VALUE[s.charCodeAt(i)] : 255
      if (v === 255) throw new Error('This text is not base64.')
      bits = ((bits << 6) | v) & 0xffffff
      held += 6
      if (held >= 8) { held -= 8; out[n++] = (bits >> held) & 255 }
    }
    return out
  }
  const utf8Encode = (text) => {
    const s = String(text)
    let out = new Uint8Array(s.length + 16), n = 0
    for (let i = 0; i < s.length; i++) {
      let c = s.charCodeAt(i)
      if (c >= 0xd800 && c < 0xe000) {
        const next = s.charCodeAt(i + 1)
        if (c < 0xdc00 && next >= 0xdc00 && next < 0xe000) { c = 0x10000 + ((c - 0xd800) << 10) + (next - 0xdc00); i++ } else c = 0xfffd
      }
      if (n + 4 > out.length) { const bigger = new Uint8Array(out.length * 2); bigger.set(out); out = bigger }
      if (c < 0x80) out[n++] = c
      else if (c < 0x800) { out[n++] = 0xc0 | (c >> 6); out[n++] = 0x80 | (c & 63) }
      else if (c < 0x10000) { out[n++] = 0xe0 | (c >> 12); out[n++] = 0x80 | ((c >> 6) & 63); out[n++] = 0x80 | (c & 63) }
      else { out[n++] = 0xf0 | (c >> 18); out[n++] = 0x80 | ((c >> 12) & 63); out[n++] = 0x80 | ((c >> 6) & 63); out[n++] = 0x80 | (c & 63) }
    }
    return out.slice(0, n)
  }
  const utf8Decode = (bytes) => {
    const parts = []
    let codes = []
    for (let i = 0; i < bytes.length;) {
      const a = bytes[i++]
      const more = a < 0x80 ? 0 : a >= 0xc2 && a < 0xe0 ? 1 : a >= 0xe0 && a < 0xf0 ? 2 : a >= 0xf0 && a < 0xf5 ? 3 : -1
      let c = more === 0 ? a : more === 1 ? a & 31 : more === 2 ? a & 15 : a & 7
      let ok = more >= 0
      for (let k = 0; ok && k < more; k++) {
        if ((bytes[i] & 0xc0) !== 0x80) ok = false
        else c = (c << 6) | (bytes[i++] & 63)
      }
      if (!ok || c > 0x10ffff || (c >= 0xd800 && c < 0xe000)) c = 0xfffd
      codes.push(c)
      if (codes.length > 4096) { parts.push(apply(String.fromCodePoint, null, codes)); codes = [] }
    }
    parts.push(apply(String.fromCodePoint, null, codes))
    return parts.join('')
  }
  const asBytes = (v) => v instanceof ArrayBuffer ? new Uint8Array(v)
    : ArrayBuffer.isView(v) ? new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : null

  // --- Affichage ---------------------------------------------------------------------------

  let room = 0
  const plainName = (k) => (/^[\p{L}_$][\p{L}\p{N}_$]*$/u.test(k) ? k : stringify(k))
  // Un élément par ligne dès que la ligne deviendrait longue.
  const block = (open, items, close, pad) => {
    if (!items.length) return open + close
    const line = `${open} ${items.join(', ')} ${close}`
    if (line.length <= 110 && !line.includes('\n')) return open === '[' ? `[${items.join(', ')}]` : line
    return `${open}\n${items.map((x) => `${pad}  ${x}`).join(',\n')}\n${pad}${close}`
  }
  /** Valeur en texte lisible ; `room` borne le travail sur une structure énorme. */
  const show = (v, pad = '', seen = []) => {
    if (typeof v === 'string') { room -= v.length; return seen.length ? stringify(v) : v }
    room -= 8
    if (v === null || typeof v !== 'object') {
      if (typeof v === 'function') return `[${/^class\b/.test(Function.prototype.toString.call(v)) ? 'class' : 'function'} ${v.name || 'anonymous'}]`
      return typeof v === 'bigint' ? `${v}n` : Object.is(v, -0) ? '0' : String(v)
    }
    if (seen.includes(v)) return '[circular]'
    if (v instanceof FileText) return `[file ${v.name}, ${v.size} bytes]`
    if (v instanceof String || v instanceof Number || v instanceof Boolean) return show(v.valueOf(), pad, seen)
    if (v instanceof Date) return Number.isNaN(v.getTime()) ? 'Invalid Date' : v.toISOString()
    if (v instanceof RegExp) return String(v)
    if (v instanceof Error) return `${v.name}: ${v.message}`
    if (v instanceof Promise) return '[a promise: put await in front of it]'
    const inside = [...seen, v]
    const next = `${pad}  `
    const list = (iterable, size, item) => {
      const out = []
      for (const x of iterable) {
        if (out.length >= 200 || room < 0) { out.push(`... ${size - out.length} more`); break }
        out.push(item(x))
      }
      return out
    }
    const bytes = asBytes(v)
    if (Array.isArray(v)) return block('[', list(v, v.length, (x) => show(x, next, inside)), ']', pad)
    if (bytes) return `${v.constructor?.name || 'bytes'}(${v.length ?? v.byteLength}) ${block('[', list(v.length === undefined ? bytes : v, v.length ?? bytes.length, String), ']', pad)}`
    if (v instanceof Map) return `Map ${block('{', list(v, v.size, ([k, x]) => `${show(k, next, inside)} => ${show(x, next, inside)}`), '}', pad)}`
    if (v instanceof Set) return `Set ${block('{', list(v, v.size, (x) => show(x, next, inside)), '}', pad)}`
    const names = keys(v)
    const type = getPrototypeOf(v)?.constructor?.name
    const title = type && type !== 'Object' ? `${type} ` : ''
    return title + block('{', list(names, names.length, (k) => `${plainName(k)}: ${show(v[k], next, inside)}`), '}', pad)
  }
  const display = (v) => {
    room = limits.output * 2
    try { return show(v) } catch (e) { return `[a value that cannot be shown: ${describe(e).message}]` }
  }

  let out = ''
  let dropped = 0
  const write = (text) => {
    const line = `${text}\n`
    const left = limits.output - out.length
    if (line.length <= left) out += line
    else { if (left > 0) out += line.slice(0, left); dropped += line.length - Math.max(0, left) }
  }
  const log = (...values) => write(values.map(display).join(' '))
  /** Tableau de lignes en tableau Markdown, prêt à recopier dans la réponse. */
  const table = (rows) => {
    const list = Array.isArray(rows) ? rows : rows && typeof rows === 'object' ? keys(rows).map((k) => ({ '': k, ...(rows[k] && typeof rows[k] === 'object' ? rows[k] : { value: rows[k] }) })) : null
    if (!list?.length) return log(rows)
    const names = columns(list)
    const cell = (v) => (v === undefined || v === null ? '' : display(v).replace(/\s*\n\s*/g, ' ').replace(/\|/g, '\\|'))
    const row = (cells) => `| ${cells.join(' | ')} |`
    write([row(names), row(names.map(() => '---')), ...list.slice(0, 200).map((r) => row(names.map((n) => cell(r && typeof r === 'object' ? r[n] : r))))].join('\n'))
    if (list.length > 200) write(`... ${list.length - 200} more rows`)
  }

  // --- Aides ---------------------------------------------------------------------------------

  const columns = (rows) => {
    const names = new Set()
    for (const r of rows) for (const k of r && typeof r === 'object' ? keys(r) : ['value']) names.add(k)
    return [...names]
  }
  const PLAIN = /^[+-]?(?:\d+|\d*\.\d+|\d+\.)(?:[eE][+-]?\d+)?$/
  const COMMA = /^[+-]?(?:\d+|\d{1,3}(?:[ \u00a0\u202f.]\d{3})+),\d+$/
  const SPACED = /^[+-]?\d{1,3}(?:[ \u00a0\u202f]\d{3})+(?:\.\d+)?$/
  const THOUSANDS = /^[+-]?\d{1,3}(?:,\d{3})+(?:\.\d+)?$/
  // Code postal, téléphone, numéro de compte : du texte, pas un nombre.
  const isCode = (s) => /^[+-]?0\d/.test(s) || /^\+\d/.test(s) || /^-?\d{16,}$/.test(s)
  const DOTS = /^[+-]?\d{1,3}(?:\.\d{3})+$/
  const readPlain = (s) => (PLAIN.test(s) && !isCode(s) ? Number(s) : SPACED.test(s) ? Number(s.replace(/[ \u00a0\u202f]/g, '')) : undefined)
  const readComma = (s) => (COMMA.test(s) && !isCode(s) ? Number(s.replace(/[ \u00a0\u202f.]/g, '').replace(',', '.')) : undefined)

  /** Un nombre, ou une erreur qui dit quoi corriger : jamais un NaN silencieux. */
  const number = (v, what) => {
    if (typeof v === 'number' && !Number.isNaN(v)) return v
    if (typeof v === 'bigint') return Number(v)
    if (typeof v === 'string' || v instanceof String) {
      const s = String(v).trim()
      const n = readPlain(s) ?? (THOUSANDS.test(s) ? undefined : readComma(s))
      if (n !== undefined) return n
    }
    throw new TypeError(`${what}: ${typeof v === 'string' ? stringify(v) : String(v)} is not a number. Clean or filter the values first.`)
  }
  /** Valeurs d'une liste, ou d'une colonne (`sum(rows, "prix")`, `sum(rows, (r) => r.prix)`) ; vides ignorés. */
  const values = (name, args) => {
    let [list, key] = args
    if (typeof list === 'number' || args.length > 2) { list = args; key = undefined }
    if (list && typeof list === 'object' && typeof list[Symbol.iterator] !== 'function') list = Object.values(list)
    if (!list || typeof list !== 'object') throw new TypeError(`${name}: a list of numbers is expected.`)
    const items = [...list]
    if (typeof key === 'string' && items.length && !items.some((r) => r && typeof r === 'object' && key in r)) throw new Error(`${name}: no column ${stringify(key)}. Columns: ${columns(items.slice(0, 50)).join(', ')}.`)
    const read = typeof key === 'function' ? key : key === undefined ? (v) => v : (r) => r?.[key]
    if (key === undefined && items[0] && typeof items[0] === 'object' && !(items[0] instanceof String)) throw new TypeError(`${name}: these are objects. Name the column: ${name}(rows, ${stringify(keys(items[0])[0] || 'column')}).`)
    return items.map(read).filter((v) => v !== null && v !== undefined && v !== '').map((v, i) => number(v, `${name}, item ${i + 1}`))
  }
  const total = (list) => {
    // Somme compensée (Neumaier) : 0,1 additionné dix fois donne 1.
    let s = 0, lost = 0
    for (const x of list) { const t = s + x; lost += Math.abs(s) >= Math.abs(x) ? (s - t) + x : (x - t) + s; s = t }
    return Number.isFinite(s) ? s + lost : s
  }
  const needed = (name, list, n = 1) => {
    if (list.length < n) throw new Error(`${name}: ${n === 1 ? 'the list is empty' : `at least ${n} values are needed`}.`)
    return list
  }
  const sum = (...args) => total(values('sum', args))
  const mean = (...args) => { const v = needed('mean', values('mean', args)); return total(v) / v.length }
  const median = (...args) => {
    const v = needed('median', values('median', args)).sort((a, b) => a - b)
    const mid = v.length >> 1
    return v.length % 2 ? v[mid] : (v[mid - 1] + v[mid]) / 2
  }
  const stdev = (...args) => {
    const v = needed('stdev', values('stdev', args), 2)
    const m = total(v) / v.length
    return Math.sqrt(total(v.map((x) => (x - m) ** 2)) / (v.length - 1))
  }
  const round = (x, digits = 0) => {
    const n = number(x, 'round')
    // Décalage par l'exposant : 1.005 arrondi à 2 décimales donne 1.01.
    const shifted = Number(`${n}e${digits}`)
    return Number.isNaN(shifted) ? Number(n.toFixed(Math.max(0, digits))) : Math.sign(n) * Number(`${Math.round(Math.abs(shifted))}e${-digits}`)
  }

  /** Lignes d'un texte CSV (guillemets, retours à la ligne dans une cellule). */
  const csvCells = (text, sep) => {
    const rows = []
    let row = [], cell = '', quoted = false, wasQuoted = false
    const endCell = () => { row.push(wasQuoted ? cell : cell.trim()); cell = ''; wasQuoted = false }
    const endRow = () => { endCell(); if (row.length > 1 || row[0] !== '') rows.push(row); row = [] }
    for (let i = 0; i < text.length; i++) {
      const c = text[i]
      if (quoted) {
        if (c !== '"') cell += c
        else if (text[i + 1] === '"') { cell += '"'; i++ } else quoted = false
      } else if (c === '"' && !cell.trim()) { quoted = true; wasQuoted = true; cell = '' }
      else if (c === sep) endCell()
      else if (c === '\n') endRow()
      else if (c !== '\r') cell += c
    }
    if (cell || row.length) endRow()
    return rows
  }
  const separatorOf = (text) => {
    const line = text.slice(0, 20000).replace(/"(?:[^"]|"")*"/g, '').split('\n').find((l) => l.trim()) || ''
    return [',', ';', '\t', '|'].map((s) => [line.split(s).length, s]).sort((a, b) => b[0] - a[0])[0][1]
  }
  /** Feuille d'un classeur joint : son texte extrait est « ## Sheet: nom » suivi d'un bloc csv. */
  const sheetText = (text, wanted) => {
    const sheets = [...text.matchAll(/^## Sheet: (.+)\n\n(?:```csv\n([\s\S]*?)\n```|\(empty\))/gm)]
    if (!sheets.length) return text
    const name = (m) => m[1].replace(/ \(hidden\)$/, '')
    const found = wanted === undefined ? sheets[0] : sheets.find((m) => name(m).toLowerCase() === String(wanted).toLowerCase())
    if (!found) throw new Error(`parseCSV: no sheet ${stringify(wanted)}. Sheets: ${sheets.map(name).join(', ')}.`)
    return found[2] || ''
  }
  const parseCSV = (input, options) => {
    const o = typeof options === 'string' ? { separator: options } : options || {}
    const given = asBytes(input) ? utf8Decode(asBytes(input)) : input
    if (typeof given !== 'string' && !(given instanceof String)) throw new TypeError('parseCSV: text is expected, for example parseCSV(files["data.csv"].text).')
    const text = sheetText(String(given).replace(/^\ufeff/, '').replace(/\r\n?/g, '\n'), o.sheet)
    const sep = o.separator || o.delimiter || separatorOf(text)
    const rows = csvCells(text, sep)
    if (!rows.length) return []
    const header = o.header === false ? null : rows.shift().map((h, i) => h.trim() || `column_${i + 1}`)
    if (header) {
      const used = new Set()
      header.forEach((h, i) => { let n = h; for (let k = 2; used.has(n); k++) n = `${h}_${k}`; used.add(n); header[i] = n })
    }
    const width = Math.max(header?.length || 0, rows.reduce((m, r) => Math.max(m, r.length), 0))
    // Une colonne ne devient numérique que si toutes ses cellules remplies sont des nombres.
    const readers = Array.from({ length: width }, (_, i) => {
      // « 1.234 » à côté de « 2.500,50 » vaut 1234 : la virgule y est décimale, le point sépare les milliers.
      const dots = sep !== ',' && rows.some((r) => COMMA.test((r[i] ?? '').trim()))
      const read = sep === ',' ? (s) => readPlain(s) ?? (THOUSANDS.test(s) ? Number(s.replace(/,/g, '')) : undefined)
        : (s) => (dots && DOTS.test(s) ? Number(s.replace(/\./g, '')) : readPlain(s) ?? readComma(s))
      let filled = false
      for (const r of rows) {
        const s = (r[i] ?? '').trim()
        if (!s) continue
        if (read(s) === undefined) return null
        filled = true
      }
      return filled ? read : null
    })
    const cell = (r, i) => (readers[i] ? ((r[i] ?? '').trim() ? readers[i](r[i].trim()) : null) : r[i] ?? '')
    if (!header) return rows.map((r) => r.map((_, i) => cell(r, i)))
    return rows.map((r) => {
      const obj = {}
      for (let i = 0; i < Math.max(header.length, r.length); i++) obj[header[i] ?? `column_${i + 1}`] = cell(r, i)
      return obj
    })
  }
  const toCSV = (rows, options) => {
    const o = typeof options === 'string' ? { separator: options } : options || {}
    const sep = o.separator || o.delimiter || ','
    if (!Array.isArray(rows)) throw new TypeError('toCSV: a list of rows is expected.')
    const text = (v) => (v === null || v === undefined ? '' : v instanceof Date ? v.toISOString() : typeof v === 'object' && !(v instanceof String) ? stringify(v) : String(v))
    const cell = (v) => { const s = text(v); return s.includes(sep) || /["\n\r]|^\s|\s$/.test(s) ? `"${s.replace(/"/g, '""')}"` : s }
    if (rows.every(Array.isArray)) return rows.map((r) => r.map(cell).join(sep)).join('\n')
    const names = columns(rows)
    return [names.map(cell).join(sep), ...rows.map((r) => names.map((n) => cell(r && typeof r === 'object' ? r[n] : r)).join(sep))].join('\n')
  }

  // --- Fichiers -----------------------------------------------------------------------------

  // Le texte du fichier, avec .name, .size, .text et .bytes : `files["a.csv"]` se donne à
  // parseCSV, se coupe avec split ou se lit par .text, quelle que soit l'écriture du modèle.
  class FileText extends String {
    constructor(f) {
      super(f.text ?? '')
      let bytes = null
      const get = (key, read) => defineProperty(this, key, { get: read, enumerable: false })
      get('name', () => f.name)
      get('path', () => f.path)
      get('size', () => f.size)
      get('text', () => {
        if (f.missing) throw new Error(f.missing)
        if (f.text === undefined) throw new Error(`${stringify(f.name)} has no text (binary file): use .bytes.`)
        return f.text
      })
      get('bytes', () => {
        if (f.missing) throw new Error(f.missing)
        return (bytes ??= f.base64 !== undefined ? fromBase64(f.base64) : utf8Encode(f.text ?? ''))
      })
    }

    toJSON() { return { name: this.name, size: this.size } }
  }
  const makeFiles = (list) => {
    const made = new Map()
    // Un fichier trop gros reste dans la liste (nom, taille) ; c'est le lire qui échoue.
    const listed = (f) => {
      if (!made.has(f)) made.set(f, new FileText(f))
      return made.get(f)
    }
    const open = (f) => {
      if (f.missing) throw new Error(f.missing)
      return listed(f)
    }
    const names = list.map((f) => f.name)
    const find = (key) => {
      if (/^\d+$/.test(key) && !names.includes(key)) return list[Number(key)]
      const wanted = key.replace(/^\.?\//, '')
      const low = wanted.toLowerCase()
      return list.find((f) => f.name === wanted || f.path === wanted) || list.find((f) => f.name.toLowerCase() === low || f.path.toLowerCase() === low)
        || list.find((f) => f.path.split('/').at(-1).toLowerCase() === low.split('/').at(-1))
    }
    const target = { __proto__: null }
    for (const f of list) defineProperty(target, f.name, { get: () => open(f), enumerable: true, configurable: true })
    // Tableau et objet à la fois : files["a.csv"], files[0], files.map(…), Object.keys(files).
    return new Proxy(target, {
      get(_, key) {
        if (key === Symbol.iterator) return function* () { for (const f of list) yield listed(f) }
        if (typeof key === 'symbol' || key === 'then' || key === 'toJSON') return undefined
        const f = find(key)
        if (f) return open(f)
        if (key === 'length') return list.length
        if (key === 'get') return (name) => open(find(String(name)) || unknown(String(name)))
        if (typeof Array.prototype[key] === 'function') return (...args) => { const all = list.map(listed); return all[key](...args) }
        if (/^\d+$/.test(key)) return undefined
        return unknown(key)
      },
      has: (_, key) => typeof key === 'string' && !!find(key),
    })
    function unknown(key) {
      throw new Error(`There is no file ${stringify(key)}. ${names.length ? `Files of this conversation: ${names.slice(0, 20).map((n) => stringify(n)).join(', ')}.` : 'This conversation has no file: the user has to attach one, or put the data in the code.'}`)
    }
  }
  const saved = new Map()
  let savedSize = 0
  // En octets, comme sur le disque : un « é » en prend deux.
  const utf8Size = (s) => {
    let n = s.length
    for (let i = 0; i < s.length && n <= limits.saved; i++) { const c = s.charCodeAt(i); if (c > 0x7f) n += c > 0x7ff && (c < 0xd800 || c > 0xdfff) ? 2 : 1 }
    return n
  }
  const save = (name, content) => {
    if (limits.saveOff) throw new Error(limits.saveOff)
    if (typeof name !== 'string' || (name.includes('\n') && typeof content === 'string' && !content.includes('\n'))) [name, content] = [content, name]
    if (typeof name !== 'string' || !name.trim()) throw new TypeError('save: give a file name, then its content: save("result.csv", text).')
    if (content === undefined) throw new TypeError(`save: the content of ${stringify(name)} is missing.`)
    const bytes = asBytes(content)
    const file = bytes ? { base64: toBase64(bytes) }
      : { text: typeof content === 'string' || content instanceof String ? String(content) : Array.isArray(content) && /\.(csv|tsv)$/i.test(name) ? toCSV(content, /\.tsv$/i.test(name) ? '\t' : ',') : stringify(content, null, 2) ?? String(content) }
    file.size = bytes ? bytes.length : utf8Size(file.text)
    // Réécrire un fichier remplace sa taille.
    if (savedSize + file.size - (saved.get(name)?.size ?? 0) > limits.saved) throw new Error(`save: too much data (${Math.round(limits.saved / 1048576)} MB at most).`)
    if (!saved.has(name) && saved.size >= limits.savedFiles) throw new Error(`save: ${limits.savedFiles} files at most.`)
    savedSize += file.size - (saved.get(name)?.size ?? 0)
    saved.set(name, file)
  }

  // --- Minuteries ---------------------------------------------------------------------------

  // Horloge fictive : une attente ne prend pas de temps réel, les rappels passent dans l'ordre.
  let clock = 0, timerId = 0
  const timers = new Map()
  const later = (fn, delay, every, args) => {
    if (typeof fn !== 'function') throw new TypeError('A function is expected.')
    timers.set(++timerId, { at: clock + Math.max(1, Number(delay) || 0), every: every ? Math.max(1, Number(delay) || 0) : 0, fn, args })
    return timerId
  }
  const cancel = (id) => { timers.delete(id) }
  const tick = () => {
    let first = null
    for (const [id, t] of timers) if (!first || t.at < first[1].at) first = [id, t]
    if (!first) return false
    const [id, t] = first
    clock = t.at
    if (t.every) t.at += t.every
    else timers.delete(id)
    apply(t.fn, undefined, t.args)
    return true
  }

  // --- Contexte global ----------------------------------------------------------------------

  // Modifiables et effaçables : le code peut nommer ses variables sum, files ou save.
  const offer = (name, value) => defineProperty(G, name, { value, writable: true, enumerable: false, configurable: true })
  const nothing = () => {}
  offer('console', { log, info: log, debug: log, dir: (v) => log(v), warn: log, error: log, trace: log, table, group: (...a) => { if (a.length) log(...a) }, groupCollapsed: (...a) => { if (a.length) log(...a) }, groupEnd: nothing, time: nothing, timeEnd: nothing, timeLog: nothing, clear: nothing, count: nothing, assert: (ok, ...a) => { if (!ok) log('Assertion failed', ...a) } })
  const helpers = { parseCSV, toCSV, sum, mean, median, stdev, round, save, print: log }
  for (const name of keys(helpers)) offer(name, helpers[name])
  offer('btoa', (s) => toBase64(Uint8Array.from(String(s), (c) => { const n = c.charCodeAt(0); if (n > 255) throw new Error('btoa: use new TextEncoder().encode(text) first for characters beyond Latin-1.'); return n })))
  offer('atob', (s) => { const parts = []; for (const b of fromBase64(s)) parts.push(String.fromCharCode(b)); return parts.join('') })
  offer('TextEncoder', class TextEncoder { get encoding() { return 'utf-8' } encode(s = '') { return utf8Encode(s) } })
  offer('TextDecoder', class TextDecoder { get encoding() { return 'utf-8' } decode(b) { return b === undefined ? '' : utf8Decode(asBytes(b)).replace(/^\ufeff/, '') } })
  offer('structuredClone', function clone(v) {
    if (v === null || typeof v !== 'object') return v
    if (Array.isArray(v)) return v.map(clone)
    if (v instanceof Date) return new Date(v)
    if (v instanceof Map) return new Map([...v].map(clone))
    if (v instanceof Set) return new Set([...v].map(clone))
    if (asBytes(v)) return v.slice()
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, clone(x)]))
  })
  offer('setTimeout', (fn, delay, ...args) => later(fn, delay, false, args))
  offer('setInterval', (fn, delay, ...args) => later(fn, delay, true, args))
  offer('setImmediate', (fn, ...args) => later(fn, 0, false, args))
  offer('clearTimeout', cancel)
  offer('clearInterval', cancel)
  offer('queueMicrotask', (fn) => { apply(promiseThen, Promise.resolve(), [fn]) })
  offer('require', (name) => { throw new Error(`require(${stringify(name)}) is not available: there are no modules here. Use files["name.csv"] to read an attached file, save("name.csv", text) to create one, parseCSV and toCSV for tables.`) })
  offer('fetch', () => { throw new Error('fetch is not available: this code has no network access. Get web pages with the web tools, then put the data in the code.') })
  for (const name of ['WebAssembly', 'SharedArrayBuffer', 'Atomics']) delete G[name]
  // Pas de mise en forme de pile programmable : la fonction recevrait les cadres d'appel de Node.
  // Un code qui remplace globalThis.Error les obtient quand même : en mode strict, ils ne donnent
  // ni leur fonction ni leur this (vérifié par test).
  defineProperty(Error, 'prepareStackTrace', { value: undefined, writable: false, configurable: false })

  // --- Bilan --------------------------------------------------------------------------------

  function describe(e) {
    const text = (read) => { try { return String(read() ?? '') } catch { return '' } }
    const isError = e !== null && typeof e === 'object' && typeof e.message === 'string'
    const at = isError ? /\bcode\.js:(\d+)/.exec(text(() => e.stack)) : null
    return { name: ((isError && text(() => e.name)) || 'Error').slice(0, 100), message: (isError ? text(() => e.message) : display(e)).slice(0, 2000), line: at ? Number(at[1]) : 0 }
  }
  let kept
  let state = 'pending'
  let value = ''
  let error = null
  const report = () => ({
    __proto__: null, state, value: value.slice(0, limits.value), valueDropped: Math.max(0, value.length - limits.value), error, out, dropped,
    files: state === 'done' ? [...saved.keys()].map((name) => name.slice(0, 300)) : [],
  })
  const content = (rank) => {
    const file = state === 'done' ? [...saved.values()][rank] : undefined
    return file && (file.base64 !== undefined ? `b${file.base64}` : `t${file.text}`)
  }
  return (op, arg) => {
    if (op === 'files') offer('files', makeFiles(parse(arg)))
    else if (op === 'keep') kept = arg
    else if (op === 'settle') {
      apply(promiseThen, kept, [
        (v) => { value = v === undefined ? '' : display(v); state = 'done' },
        (e) => { error = describe(e); state = 'failed' },
      ])
    } else if (op === 'tick') {
      try { return tick() } catch (e) { error = describe(e); state = 'failed' }
      return false
    } else if (op === 'collect') return stringify(report())
    else if (op === 'file') return content(arg)
    return undefined
  }
}

module.exports = { contextRuntime }
