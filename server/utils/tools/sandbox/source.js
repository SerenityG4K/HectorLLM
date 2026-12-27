'use strict'

// Préparation du code reçu par run_code, avant toute exécution : clôture Markdown retirée,
// valeur de la dernière expression rendue, code Python reconnu.

const vm = require('node:vm')

const FILE = 'code.js'

/** Corps d'une fonction async : await et return permis partout ; ligne 1 = ligne 1 du code. */
const wrap = (code) => `(async () => {\n${code}\n})()`

function compile(code) {
  return new vm.Script(wrap(code), { filename: FILE, lineOffset: -1 })
}

const compiles = (code) => { try { compile(code); return true } catch { return false } }

// Après un de ces mots, « / » ouvre une expression régulière.
const BEFORE_VALUE = /^(?:return|typeof|case|in|of|delete|void|throw|new|else|do|await|yield|instanceof)$/
// Débuts qui font d'une dernière ligne une instruction, pas une valeur.
const STATEMENT = /^(?:function|class|async\s+function|let|const|var|if|for|while|do|switch|try|throw|return|break|continue|import(?!\s*\()|export|with|debugger)\b/
// Une ligne qui commence ainsi continue la précédente.
const CONTINUES = /^(?:[([`*/,.?:=<>&|^%!;)\]}]|\+(?!\+)|-(?!-)|instanceof\b|in\b)/

/**
 * Débuts possibles de la dernière instruction, du plus lointain au plus proche :
 * `[{ at, sure }]` (`sure` : après « ; » ou au tout début), et le dernier « ; » du code.
 */
function boundaries(code) {
  const found = [{ at: 0, sure: true }]
  const stack = [] // { open, head } ; « ${ » d'un gabarit compris
  let last = '' // dernier élément lu : mot, ou caractère
  let beforeLast = ''
  let trailing = -1
  const token = (t) => { beforeLast = last; last = t; trailing = -1 }
  const mark = (at, sure = false) => { if (!stack.length) found.push({ at, sure }) }
  let i = 0
  const template = () => { // après l'accent grave, ou après la « } » d'un ${ }
    while (i < code.length) {
      const c = code[i++]
      if (c === '\\') i++
      else if (c === '`') return token('`')
      else if (c === '$' && code[i] === '{') { i++; stack.push({ open: '${' }); return token('{') }
    }
  }
  while (i < code.length) {
    const c = code[i]
    if (c === '\n') { i++; if (last && !BEFORE_VALUE.test(last)) mark(i); continue }
    if (/\s/.test(c)) { i++; continue }
    if (c === '/' && code[i + 1] === '/') { while (i < code.length && code[i] !== '\n') i++; continue }
    if (c === '/' && code[i + 1] === '*') { const end = code.indexOf('*/', i + 2); i = end < 0 ? code.length : end + 2; continue }
    if (c === '"' || c === "'") {
      i++
      while (i < code.length && code[i] !== c && code[i] !== '\n') i += code[i] === '\\' ? 2 : 1
      i++
      token(c)
      continue
    }
    if (c === '`') { i++; template(); continue }
    if (c === '/' && (!last || BEFORE_VALUE.test(last) || /^[(,=:[!&|?{};+\-*%~^<>]$/.test(last))) {
      let inClass = false
      for (i++; i < code.length && code[i] !== '\n'; i++) {
        if (code[i] === '\\') i++
        else if (code[i] === '[') inClass = true
        else if (code[i] === ']') inClass = false
        else if (code[i] === '/' && !inClass) break
      }
      i++
      token('/re/')
      continue
    }
    const word = /^[\p{L}\p{N}_$]+/u.exec(code.slice(i, i + 200))
    if (word) { i += word[0].length; token(word[0]); continue }
    i++
    if (c === '(' || c === '[' || c === '{') {
      stack.push({ open: c, head: c === '(' && (/^(?:for|while|with|if)$/.test(last) || (last === 'await' && beforeLast === 'for')) })
      token(c)
    } else if (c === ')' || c === ']' || c === '}') {
      const top = stack.pop()
      if (c === '}' && top?.open === '${') { template(); continue }
      // Corps écrit sans accolades : le rendre arrêterait la boucle au premier tour, même quand un
      // « if » les sépare (« for (…)⏎ if (…)⏎ console.log(x) »).
      token(top?.head ? 'do' : c)
      if (c === '}') mark(i)
    } else if (c === ';') {
      token(c)
      if (!stack.length) trailing = i - 1
      mark(i, true)
    } else token(c)
  }
  return { found, trailing }
}

/**
 * Code qui rend la valeur de sa dernière expression (« total » en dernière ligne vaut
 * « return total »). Le découpage est approché mais jamais cru sur parole : la réécriture n'est
 * gardée que si V8 la compile, sinon le code part tel quel, sans valeur.
 */
function returnLast(code) {
  const { found, trailing } = boundaries(code)
  const body = trailing >= 0 ? `${code.slice(0, trailing)} ${code.slice(trailing + 1)}` : code
  for (let n = found.length - 1, tries = 0; n >= 0 && tries < 60; n--) {
    const { at, sure } = found[n]
    const tail = body.slice(at)
    const start = tail.replace(/^(?:\s+|\/\/[^\n]*(?:\n|$)|\/\*[\s\S]*?\*\/)+/, '')
    if (!start) continue // rien après : espaces, commentaires
    if (STATEMENT.test(start)) return code
    if (sure || !CONTINUES.test(start)) {
      tries++
      const skipped = tail.length - start.length
      const next = `${body.slice(0, at + skipped)}return (${start}\n)`
      if (compiles(next)) return next
    }
    if (sure) return code
  }
  return code
}

const ERROR_LINE = new RegExp(`${FILE.replace('.', '\\.')}:(\\d+)`)

/**
 * Code prêt pour le processus enfant : `{ source, code }`, ou `{ error: { name, message, line } }`
 * s'il ne se compile pas. `code` est le texte retenu (lignes du modèle).
 */
function prepare(raw) {
  let code = String(raw).replace(/\r\n?/g, '\n')
  const fenced = /^\s*```[\w+-]*[ \t]*\n([\s\S]*?)\n?```\s*$/.exec(code)
  if (fenced) code = fenced[1]
  if (!code.includes('\n') && /\\n/.test(code) && !compiles(code)) {
    // Code échappé deux fois par le modèle : « \n » écrits en toutes lettres.
    const unescaped = code.replace(/\\n/g, '\n').replace(/\\t/g, '\t').replace(/\\"/g, '"')
    if (compiles(unescaped)) code = unescaped
  }
  const ready = returnLast(code)
  try { compile(ready) } catch (err) {
    const at = ERROR_LINE.exec(String(err.stack))
    return { code, error: { name: err.name, message: err.message, line: at ? Math.min(Number(at[1]), code.split('\n').length) : 0 } }
  }
  return { code, source: wrap(ready) }
}

// --- Python -----------------------------------------------------------------------------------

const PYTHON = [
  /^[ \t]*(?:def|class) \w+.*:[ \t]*(?:#.*)?$/m,
  /^[ \t]*(?:if|elif|for|while|with|try|except|else|finally)\b[^{}]*:[ \t]*(?:#.*)?$/m,
  /^[ \t]*(?:import [\w.]+(?: as \w+)?|from [\w.]+ import .+)[ \t]*$/m,
  /(?:^|[^\w"'`])f(?:"[^"\n]*\{|'[^'\n]*\{)/,
  /^[ \t]*#(?!!)/m,
  /\b(?:len|range|str|int|float|sorted|enumerate|zip|open)\(/,
  /\b(?:None|True|False|elif|lambda)\b/,
  /\[[^\]\n]+ for \w+ in [^\]\n]+\]/,
]

// Fonctions et mots de Python inconnus ici : « sorted is not defined » suffit à trancher.
const PYTHON_NAMES = /^(?:len|range|str|int|float|list|dict|set|tuple|sorted|enumerate|zip|open|abs|min|max|None|True|False|pd|np|math|csv|json|statistics|datetime) is not defined$/

// Ce qui n'existe pas en Python : « max is not defined » vient alors d'un oubli de Math.
const JAVASCRIPT = /^[ \t]*(?:const|let|var)\s|=>|\bfunction\b|\bnew [A-Z]|;[ \t]*$/m

/** Le code ressemble-t-il à du Python ? (consulté seulement après un échec, avec son message) */
function looksLikePython(code, message = '') {
  if (PYTHON_NAMES.test(message)) return !JAVASCRIPT.test(code)
  const hits = PYTHON.filter((re) => re.test(code)).length
  return hits >= 2 || PYTHON[0].test(code) || PYTHON[2].test(code) && !/\bfrom\s+['"]/.test(code) || PYTHON[7].test(code)
}

const EQUIVALENTS = [
  [/\b(?:pandas|csv)\b|\bread_csv\(|\bopen\(/, 'pd.read_csv("x.csv") / open("x.csv")', 'const rows = parseCSV(files["x.csv"])'],
  [/\bprint\(/, 'print(x)', 'console.log(x)'],
  [/^[ \t]*def /m, 'def f(a):', 'function f(a) { return a }'],
  [/\bfor \w+ in range\(/, 'for i in range(n):', 'for (let i = 0; i < n; i++) { }'],
  [/^[ \t]*for .+ in (?!range)/m, 'for x in xs:', 'for (const x of xs) { }'],
  [/\[[^\]\n]+ for \w+ in /, '[f(x) for x in xs if c(x)]', 'xs.filter((x) => c(x)).map((x) => f(x))'],
  [/(?:^|[^\w"'`])f["']/, 'f"{a} {b}"', '`${a} ${b}`'],
  [/\blen\(/, 'len(xs)', 'xs.length'],
  [/\bsorted\(|\.sort\(/, 'sorted(xs)', '[...xs].sort((a, b) => a - b)'],
  [/\bsum\(/, 'sum(xs)', 'sum(xs)'],
  [/\b(?:math|numpy|np)\b/, 'math.sqrt(x), x ** 2', 'Math.sqrt(x), x ** 2'],
  [/^[ \t]*(?:if|elif) /m, 'if a: ... elif b: ... else: ...', 'if (a) { } else if (b) { } else { }'],
  [/\b(?:None|True|False)\b/, 'None, True, False', 'null, true, false'],
]

/** Ce que le modèle doit écrire à la place : seulement ce que son code utilise. */
function pythonHelp(code) {
  const used = EQUIVALENTS.filter(([re]) => re.test(code)).slice(0, 7)
  const lines = (used.length ? used : EQUIVALENTS.slice(1, 4)).map(([, py, js]) => `  ${py}  ->  ${js}`)
  return `This is Python. run_code runs JavaScript only. In JavaScript:\n${lines.join('\n')}`
}

module.exports = { prepare, returnLast, looksLikePython, pythonHelp, FILE }
