'use strict'

// Touches nommées → octets envoyés au shell (TerminalTabs « keys », contrat
// docs/contrat-terminal.md §4). Une suite est une liste d'éléments : un nom de touche
// (« Down », « Enter », « Ctrl+C », « Shift+Tab », « F5 », « C-c » à la tmux…), éventuellement
// répété (« Down*3 »), ou du texte tapé tel quel (tout élément qui n'est pas un nom de touche).
// Séquences de xterm : flèches, Origine et Fin en mode « curseur application » (DECCKM, vim,
// less, htop…) quand le programme l'a demandé ; modificateurs au format CSI 1;m X.

const CSI = '\x1b['
const SS3 = '\x1bO'
const MAX_REPEAT = 100

// Touches spéciales : nom canonique → { code xterm, forme }. forme 'cursor' : CSI X ou SS3 X
// (DECCKM), CSI 1;m X modifiée ; 'tilde' : CSI n~ (CSI n;m~ modifiée) ; 'ss3' : SS3 X
// (F1–F4 ; CSI 1;m X modifiée).
const SPECIAL = {
  Up: { form: 'cursor', code: 'A' },
  Down: { form: 'cursor', code: 'B' },
  Right: { form: 'cursor', code: 'C' },
  Left: { form: 'cursor', code: 'D' },
  Home: { form: 'cursor', code: 'H' },
  End: { form: 'cursor', code: 'F' },
  Insert: { form: 'tilde', code: '2' },
  Delete: { form: 'tilde', code: '3' },
  PageUp: { form: 'tilde', code: '5' },
  PageDown: { form: 'tilde', code: '6' },
  F1: { form: 'ss3', code: 'P' },
  F2: { form: 'ss3', code: 'Q' },
  F3: { form: 'ss3', code: 'R' },
  F4: { form: 'ss3', code: 'S' },
  F5: { form: 'tilde', code: '15' },
  F6: { form: 'tilde', code: '17' },
  F7: { form: 'tilde', code: '18' },
  F8: { form: 'tilde', code: '19' },
  F9: { form: 'tilde', code: '20' },
  F10: { form: 'tilde', code: '21' },
  F11: { form: 'tilde', code: '23' },
  F12: { form: 'tilde', code: '24' },
}

// Touches simples (un caractère de contrôle).
const SIMPLE = { Enter: '\r', Tab: '\t', Escape: '\x1b', Backspace: '\x7f', Space: ' ' }

// Noms acceptés (minuscules, sans espaces, tirets ni soulignés) → nom canonique.
const ALIASES = {
  enter: 'Enter', return: 'Enter', ret: 'Enter', cr: 'Enter', newline: 'Enter', kpenter: 'Enter', '⏎': 'Enter', '↵': 'Enter',
  tab: 'Tab', btab: 'BackTab', backtab: 'BackTab',
  escape: 'Escape', esc: 'Escape',
  backspace: 'Backspace', bs: 'Backspace', bspace: 'Backspace', '⌫': 'Backspace',
  space: 'Space', spc: 'Space', spacebar: 'Space',
  up: 'Up', arrowup: 'Up', uparrow: 'Up', '↑': 'Up',
  down: 'Down', arrowdown: 'Down', downarrow: 'Down', '↓': 'Down',
  left: 'Left', arrowleft: 'Left', leftarrow: 'Left', '←': 'Left',
  right: 'Right', arrowright: 'Right', rightarrow: 'Right', '→': 'Right',
  home: 'Home', end: 'End',
  insert: 'Insert', ins: 'Insert', ic: 'Insert',
  delete: 'Delete', del: 'Delete', dc: 'Delete',
  pageup: 'PageUp', pgup: 'PageUp', ppage: 'PageUp', prior: 'PageUp',
  pagedown: 'PageDown', pgdn: 'PageDown', pgdown: 'PageDown', npage: 'PageDown', next: 'PageDown',
}
for (let i = 1; i <= 12; i++) ALIASES[`f${i}`] = `F${i}`

// Modificateurs : forme longue (« Ctrl+ », « Ctrl- ») et forme tmux à une lettre (« C- »).
const MODS = { ctrl: 'ctrl', control: 'ctrl', ctl: 'ctrl', strg: 'ctrl', alt: 'alt', meta: 'alt', option: 'alt', opt: 'alt', shift: 'shift' }
const TMUX_MODS = { c: 'ctrl', m: 'alt', s: 'shift' }

function keyName(s) {
  const k = String(s).toLowerCase().replace(/[\s_-]+/g, '')
  return ALIASES[k] || null
}

/** Caractère Ctrl+c (a–z, @, [, \, ], ^, _, ?, espace) ; null s'il n'en a pas. */
function ctrlChar(c) {
  if (c === ' ' || c === '@' || c === '2') return '\x00'
  if (c === '?') return '\x7f'
  const u = c.toUpperCase()
  const code = u.charCodeAt(0)
  if (u.length === 1 && code >= 0x40 && code <= 0x5f) return String.fromCharCode(code & 0x1f)
  return null
}

/**
 * Analyse un nom de touche (« Ctrl+Shift+Up », « C-c », « ^C », « Alt+x », « Down*3 »).
 * @returns {{ key: string, mods: { ctrl, alt, shift }, char?: string, repeat: number, label: string }|null}
 *   key : nom canonique (« Up », « Enter », « Char » pour une lettre modifiée)
 */
function parseKey(item) {
  if (typeof item !== 'string') return null
  let s = item.trim()
  if (!s || s.length > 40) return null
  let repeat = 1
  const rep = /^(.+?)\s*[*×]\s*(\d{1,3})$/.exec(s)
  if (rep && rep[1].length > 1) {
    const inner = parseKey(rep[1])
    if (inner) {
      inner.repeat = Math.max(1, Math.min(MAX_REPEAT, Number(rep[2])))
      inner.base = inner.label
      inner.label = `${inner.label}×${inner.repeat}`
      return inner
    }
  }
  const mods = { ctrl: false, alt: false, shift: false }
  // « ^C » : Ctrl+C.
  if (/^\^[A-Za-z@[\\\]^_?]$/.test(s)) {
    mods.ctrl = true
    s = s.slice(1)
    return finish(s, mods, repeat)
  }
  // Modificateurs « Ctrl+ », « Ctrl- », « C- » (tmux).
  for (;;) {
    const m = /^([A-Za-z]+)\s*[+-]\s*(?=.)/.exec(s)
    if (!m) break
    const word = m[1].toLowerCase()
    const mod = MODS[word] || (m[0].trim().endsWith('-') && m[1].length === 1 ? TMUX_MODS[word] : null)
    if (!mod || mods[mod]) break
    mods[mod] = true
    s = s.slice(m[0].length)
  }
  return finish(s, mods, repeat)
}

function finish(rest, mods, repeat) {
  const anyMod = mods.ctrl || mods.alt || mods.shift
  const name = keyName(rest)
  if (name) {
    if (name === 'BackTab') return { key: 'Tab', mods: { ...mods, shift: true }, repeat, label: labelOf('Tab', { ...mods, shift: true }) }
    return { key: name, mods, repeat, label: labelOf(name, mods) }
  }
  // Lettre ou signe modifié (« Ctrl+C », « Alt+x », « Shift+a ») : un seul caractère.
  if (anyMod && [...rest].length === 1) {
    if (mods.ctrl && !ctrlChar(rest)) return null
    // Libellé : lettre en capitale avec Ctrl (Ctrl+C), telle quelle sinon (Alt+x ≠ Alt+X).
    return { key: 'Char', char: rest, mods, repeat, label: labelOf(mods.ctrl || mods.shift ? rest.toUpperCase() : rest, mods) }
  }
  return null
}

function labelOf(name, mods) {
  return `${mods.ctrl ? 'Ctrl+' : ''}${mods.alt ? 'Alt+' : ''}${mods.shift ? 'Shift+' : ''}${name}`
}

/**
 * Octets d'une touche analysée.
 * @param {{ applicationCursor?: boolean }} modes modes du terminal (DECCKM)
 */
function encodeKey(k, modes = {}) {
  const { ctrl, alt, shift } = k.mods
  const m = 1 + (shift ? 1 : 0) + (alt ? 2 : 0) + (ctrl ? 4 : 0)
  const esc = alt ? '\x1b' : ''
  if (k.key === 'Char') {
    let c = k.char
    if (shift && /[a-z]/.test(c)) c = c.toUpperCase()
    if (ctrl) c = ctrlChar(c)
    return esc + c
  }
  if (SIMPLE[k.key] !== undefined) {
    if (k.key === 'Tab' && shift) return `${CSI}Z`
    if (k.key === 'Backspace' && ctrl) return `${esc}\x08`
    if (k.key === 'Space' && ctrl) return `${esc}\x00`
    if (k.key === 'Enter' && alt) return '\x1b\r'
    return esc + SIMPLE[k.key]
  }
  const sp = SPECIAL[k.key]
  if (!sp) return ''
  if (sp.form === 'tilde') return m > 1 ? `${CSI}${sp.code};${m}~` : `${CSI}${sp.code}~`
  if (m > 1) return `${CSI}1;${m}${sp.code}`
  if (sp.form === 'ss3') return `${SS3}${sp.code}`
  return modes.applicationCursor ? `${SS3}${sp.code}` : `${CSI}${sp.code}`
}

/**
 * Suite d'éléments (noms de touches ou texte) → étapes à écrire une à une.
 * Une chaîne seule est découpée aux espaces si tous ses mots sont des touches
 * (« Down Down Enter »), sinon prise comme un seul élément.
 * @returns {Array<{ type: 'key', key, label, data, repeat, enter: boolean } | { type: 'text', text, data, enter: boolean }>}
 *   enter : l'étape peut faire exécuter la ligne par un shell (Entrée, Ctrl+M, Ctrl+J, saut de
 *   ligne, et Ctrl+O : « operate-and-get-next » de bash)
 */
function parseSequence(items, modes = {}) {
  const list = []
  for (const item of Array.isArray(items) ? items : [items]) {
    if (item === null || item === undefined) continue
    const s = typeof item === 'string' ? item : String(item)
    // « Down Down Enter » en un seul élément : découpé si chaque mot est une touche.
    const words = s.trim().split(/\s+/).filter(Boolean)
    if (words.length > 1 && words.every((w) => parseKey(w))) list.push(...words)
    else list.push(s)
  }
  const steps = []
  for (const s of list) {
    if (!s) continue
    const k = parseKey(s)
    if (k) {
      const data = encodeKey(k, modes)
      if (!data) continue
      // k : touche analysée, réencodée à l'envoi selon les modes du moment (DECCKM).
      steps.push({ type: 'key', key: k.key, label: k.label, base: k.base || k.label, data, repeat: k.repeat, enter: /[\r\n\x0f]/.test(data), k })
    } else {
      const text = s.replace(/\r?\n/g, '\r')
      steps.push({ type: 'text', text: s, data: text, enter: /\r/.test(text) })
    }
  }
  return steps
}

/** Suite lisible (« Down×3 Enter "wq" ») pour les sorties et aperçus. */
function describeSequence(steps) {
  return steps.map((st) => (st.type === 'key' ? st.label : JSON.stringify(st.text))).join(' ')
}

// Libellés pour l'utilisateur (raisons des demandes d'autorisation), comme ceux du client
// (code-transcript/src/tools/terminal.rs, key_label).
const FR = {
  Up: '↑', Down: '↓', Left: '←', Right: '→', Enter: 'Entrée', Escape: 'Échap', Backspace: 'Retour arrière', Delete: 'Suppr',
  Insert: 'Inser', Space: 'Espace', Home: 'Origine', End: 'Fin', PageUp: 'Page préc.', PageDown: 'Page suiv.',
}

function labelFr(label) {
  const m = /^((?:(?:Ctrl|Alt|Shift)\+)*)(.+)$/.exec(label)
  const mods = (m?.[1] || '').replace(/Shift\+/g, 'Maj+')
  const name = m?.[2] || label
  return mods + (FR[name] || name)
}

/** Suite lisible en français (« ↓ ×2 · Entrée · « mon-projet » »). */
function describeSequenceFr(steps) {
  return steps.map((st) => {
    if (st.type !== 'key') return `« ${String(st.text).replace(/\s+/g, ' ').trim()} »`
    const base = labelFr(st.base || st.label)
    return st.repeat > 1 ? `${base} ×${st.repeat}` : base
  }).join(' · ')
}

/** Suite pour le client : [{ key: 'Down', repeat: 3 } | { text: ':wq' }]. */
function sequenceDisplay(steps) {
  return steps.map((st) => (st.type === 'key' ? { key: st.base, ...(st.repeat > 1 ? { repeat: st.repeat } : {}) } : { text: st.text }))
}

module.exports = { parseKey, encodeKey, parseSequence, describeSequence, describeSequenceFr, sequenceDisplay, MAX_REPEAT }
