'use strict'

// Entrées simulées par CDP (contrat §2.1) : souris (clic, double et triple clic, survol,
// glisser), clavier (table des touches, combinaisons « ctrl+shift+t », suites « ctrl+a
// Backspace »), saisie de texte et molette. Coordonnées en pixels CSS de la fenêtre.

// Bits des modificateurs CDP.
const MOD = { alt: 1, ctrl: 2, meta: 4, shift: 8 }

const MOD_KEYS = {
  alt: { key: 'Alt', code: 'AltLeft', keyCode: 18 },
  ctrl: { key: 'Control', code: 'ControlLeft', keyCode: 17 },
  meta: { key: 'Meta', code: 'MetaLeft', keyCode: 91 },
  shift: { key: 'Shift', code: 'ShiftLeft', keyCode: 16 },
}

// Noms de modificateurs tolérés → modificateur CDP. « cmd » = Ctrl hors macOS (les raccourcis
// de Claude « cmd+a » visent la touche de commande de la plateforme).
function modifierName(raw) {
  const s = String(raw || '').trim().toLowerCase()
  if (['ctrl', 'control', 'ctl', 'strg'].includes(s)) return 'ctrl'
  if (['shift', 'maj'].includes(s)) return 'shift'
  if (['alt', 'option', 'opt', 'altgr'].includes(s)) return 'alt'
  if (['cmd', 'command', 'commandorcontrol', 'cmdorctrl', 'mod', 'primary'].includes(s)) return process.platform === 'darwin' ? 'meta' : 'ctrl'
  if (['meta', 'win', 'windows', 'super', 'os'].includes(s)) return 'meta'
  return null
}

// Touches nommées : key, code, keyCode (Windows), texte éventuel.
const NAMED = {
  enter: { key: 'Enter', code: 'Enter', keyCode: 13, text: '\r' },
  tab: { key: 'Tab', code: 'Tab', keyCode: 9 },
  backspace: { key: 'Backspace', code: 'Backspace', keyCode: 8 },
  delete: { key: 'Delete', code: 'Delete', keyCode: 46 },
  escape: { key: 'Escape', code: 'Escape', keyCode: 27 },
  space: { key: ' ', code: 'Space', keyCode: 32, text: ' ' },
  arrowleft: { key: 'ArrowLeft', code: 'ArrowLeft', keyCode: 37 },
  arrowup: { key: 'ArrowUp', code: 'ArrowUp', keyCode: 38 },
  arrowright: { key: 'ArrowRight', code: 'ArrowRight', keyCode: 39 },
  arrowdown: { key: 'ArrowDown', code: 'ArrowDown', keyCode: 40 },
  home: { key: 'Home', code: 'Home', keyCode: 36 },
  end: { key: 'End', code: 'End', keyCode: 35 },
  pageup: { key: 'PageUp', code: 'PageUp', keyCode: 33 },
  pagedown: { key: 'PageDown', code: 'PageDown', keyCode: 34 },
  insert: { key: 'Insert', code: 'Insert', keyCode: 45 },
  capslock: { key: 'CapsLock', code: 'CapsLock', keyCode: 20 },
  contextmenu: { key: 'ContextMenu', code: 'ContextMenu', keyCode: 93 },
  control: MOD_KEYS.ctrl, shift: MOD_KEYS.shift, alt: MOD_KEYS.alt, meta: MOD_KEYS.meta,
}
for (let i = 1; i <= 12; i++) NAMED[`f${i}`] = { key: `F${i}`, code: `F${i}`, keyCode: 111 + i }

const KEY_ALIASES = {
  return: 'enter', kp_enter: 'enter', esc: 'escape', del: 'delete', bksp: 'backspace', back_space: 'backspace',
  spacebar: 'space', ' ': 'space', up: 'arrowup', down: 'arrowdown', left: 'arrowleft', right: 'arrowright',
  pgup: 'pageup', page_up: 'pageup', pgdn: 'pagedown', pgdown: 'pagedown', page_down: 'pagedown', ins: 'insert',
  menu: 'contextmenu', apps: 'contextmenu', ctrl: 'control', cmd: 'meta', win: 'meta', super: 'meta', option: 'alt',
}

// Ponctuation (clavier US) : code physique et keyCode Windows.
const PUNCT = {
  '-': ['Minus', 189], '=': ['Equal', 187], '[': ['BracketLeft', 219], ']': ['BracketRight', 221], '\\': ['Backslash', 220],
  ';': ['Semicolon', 186], "'": ['Quote', 222], ',': ['Comma', 188], '.': ['Period', 190], '/': ['Slash', 191], '`': ['Backquote', 192],
}

/** Définition d'une touche à partir de son nom (« Enter », « a », « F5 », « ArrowLeft »…). */
function keyDefinition(raw) {
  const s = String(raw ?? '')
  if (s.length === 1) {
    const c = s
    if (/[a-z]/i.test(c)) {
      const up = c.toUpperCase()
      return { key: c, code: `Key${up}`, keyCode: up.charCodeAt(0), text: c }
    }
    if (/[0-9]/.test(c)) return { key: c, code: `Digit${c}`, keyCode: c.charCodeAt(0), text: c }
    if (c === ' ') return NAMED.space
    const p = PUNCT[c]
    return { key: c, code: p ? p[0] : '', keyCode: p ? p[1] : 0, text: c }
  }
  const norm = s.trim().toLowerCase().replace(/[\s-]+/g, '_')
  const alias = KEY_ALIASES[norm] || norm.replace(/_/g, '')
  const def = NAMED[alias] || NAMED[KEY_ALIASES[alias] || ''] || null
  if (def) return def
  return null
}

/**
 * « ctrl+shift+t » → { modifiers: ['ctrl','shift'], key: def } ; « + » seul ou « ctrl++ » gérés.
 * Lève une Error (anglais) si la touche est inconnue.
 */
function parseCombo(combo) {
  const raw = String(combo || '').trim()
  if (!raw) throw new Error('Empty key name.')
  let parts = raw.split('+')
  // « ctrl++ » : la touche est « + ».
  if (raw.endsWith('++')) parts = [...raw.slice(0, -2).split('+'), '+']
  else if (raw === '+') parts = ['+']
  const keyName = parts.pop()
  const modifiers = []
  for (const p of parts) {
    const m = modifierName(p)
    if (!m) throw new Error(`Unknown modifier "${p}" in "${raw}". Use ctrl, shift, alt or meta (e.g. "ctrl+shift+t").`)
    if (!modifiers.includes(m)) modifiers.push(m)
  }
  // Modificateur seul (« shift ») : touche de modificateur.
  const asMod = modifierName(keyName)
  if (asMod && !parts.length) return { modifiers: [], key: MOD_KEYS[asMod], label: raw }
  const def = keyDefinition(keyName)
  if (!def) throw new Error(`Unknown key "${keyName}". Use names like Enter, Tab, Escape, Backspace, Delete, ArrowDown, PageDown, Home, F5, a single character, or a combination like "ctrl+a".`)
  return { modifiers, key: def, label: raw }
}

/** « ctrl+a Backspace » → liste de combinaisons (séparées par des espaces). */
function parseKeySequence(text) {
  const s = String(text ?? '')
  if (s === ' ') return [parseCombo('space')]
  return s.trim().split(/\s+/).filter(Boolean).map(parseCombo)
}

function bits(modifiers) {
  return modifiers.reduce((acc, m) => acc | (MOD[m] || 0), 0)
}

async function pressCombo(session, combo, opts = {}) {
  const { modifiers, key } = combo
  let mask = 0
  for (const m of modifiers) {
    mask |= MOD[m]
    const mk = MOD_KEYS[m]
    await session.send('Input.dispatchKeyEvent', { type: 'rawKeyDown', modifiers: mask, key: mk.key, code: mk.code, windowsVirtualKeyCode: mk.keyCode, nativeVirtualKeyCode: mk.keyCode }, opts)
  }
  // Texte produit seulement sans Ctrl/Alt/Meta (sinon raccourci) ; Maj met en majuscule.
  const shortcut = modifiers.some((m) => m !== 'shift')
  let text = key.text && !shortcut ? key.text : undefined
  if (text && modifiers.includes('shift') && /^[a-z]$/.test(text)) text = text.toUpperCase()
  const base = {
    modifiers: mask, key: text && text.length === 1 && key.key.length === 1 ? text : key.key, code: key.code,
    windowsVirtualKeyCode: key.keyCode, nativeVirtualKeyCode: key.keyCode,
  }
  await session.send('Input.dispatchKeyEvent', text ? { type: 'keyDown', text, unmodifiedText: key.text, ...base } : { type: 'rawKeyDown', ...base }, opts)
  await session.send('Input.dispatchKeyEvent', { type: 'keyUp', ...base }, opts)
  for (const m of [...modifiers].reverse()) {
    mask &= ~MOD[m]
    const mk = MOD_KEYS[m]
    await session.send('Input.dispatchKeyEvent', { type: 'keyUp', modifiers: mask, key: mk.key, code: mk.code, windowsVirtualKeyCode: mk.keyCode, nativeVirtualKeyCode: mk.keyCode }, opts)
  }
}

/** Appuie sur une suite de touches (`repeat` fois). */
async function pressKeys(session, text, { repeat = 1, signal } = {}) {
  const combos = parseKeySequence(text)
  if (!combos.length) throw new Error('No key given. Put the key names in text, e.g. "Enter" or "ctrl+a Backspace".')
  const n = Math.max(1, Math.min(100, Number(repeat) || 1))
  for (let i = 0; i < n; i++) {
    for (const c of combos) {
      signal?.throwIfAborted?.()
      await pressCombo(session, c, { signal })
    }
  }
  return combos.map((c) => c.label)
}

/** Saisit du texte dans l'élément qui a le focus ; les retours à la ligne deviennent Entrée. */
async function typeText(session, text, { signal } = {}) {
  const parts = String(text ?? '').replace(/\r\n?/g, '\n').split('\n')
  for (let i = 0; i < parts.length; i++) {
    signal?.throwIfAborted?.()
    if (parts[i]) await session.send('Input.insertText', { text: parts[i] }, { signal })
    if (i < parts.length - 1) await pressCombo(session, { modifiers: [], key: NAMED.enter }, { signal })
  }
}

function buttonOf(action) {
  return action === 'right_click' ? 'right' : action === 'middle_click' ? 'middle' : 'left'
}

const BUTTON_BITS = { left: 1, right: 2, middle: 4 }

/** Clic (simple, double, triple ; gauche, droit) aux coordonnées CSS (x, y). */
async function click(session, x, y, { button = 'left', count = 1, modifiers = [], signal } = {}) {
  const m = bits(modifiers)
  const opts = { signal }
  await session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, modifiers: m, button: 'none' }, opts)
  for (let i = 1; i <= count; i++) {
    await session.send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, modifiers: m, button, buttons: BUTTON_BITS[button] || 1, clickCount: i }, opts)
    await session.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, modifiers: m, button, buttons: 0, clickCount: i }, opts)
  }
}

async function hover(session, x, y, { signal } = {}) {
  await session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, button: 'none' }, { signal })
}

/** Glisser de (x0, y0) à (x1, y1), en quelques étapes intermédiaires. */
async function drag(session, x0, y0, x1, y1, { modifiers = [], steps = 10, signal } = {}) {
  const m = bits(modifiers)
  const opts = { signal }
  await session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: x0, y: y0, modifiers: m, button: 'none' }, opts)
  await session.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: x0, y: y0, modifiers: m, button: 'left', buttons: 1, clickCount: 1 }, opts)
  for (let i = 1; i <= steps; i++) {
    const x = x0 + ((x1 - x0) * i) / steps
    const y = y0 + ((y1 - y0) * i) / steps
    await session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y, modifiers: m, button: 'left', buttons: 1 }, opts)
  }
  await session.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: x1, y: y1, modifiers: m, button: 'left', buttons: 0, clickCount: 1 }, opts)
}

const SCROLL_TICK = 100

/** Molette : `amount` crans (≈ 100 px chacun) dans une direction, au point (x, y). */
async function wheel(session, x, y, direction, amount = 3, { modifiers = [], signal } = {}) {
  const n = Math.max(1, Math.min(10, Number(amount) || 3))
  const d = String(direction || 'down').toLowerCase()
  const dx = d === 'left' ? -SCROLL_TICK * n : d === 'right' ? SCROLL_TICK * n : 0
  const dy = d === 'up' ? -SCROLL_TICK * n : d === 'down' ? SCROLL_TICK * n : 0
  await session.send('Input.dispatchMouseEvent', { type: 'mouseWheel', x, y, deltaX: dx, deltaY: dy, modifiers: bits(modifiers), button: 'none' }, { signal })
  return { dx, dy }
}

/** « ctrl+shift » → ['ctrl', 'shift'] ; lève une Error sur un nom inconnu. */
function parseModifiers(text) {
  if (text == null || text === '') return []
  const list = Array.isArray(text) ? text : String(text).split(/[+\s,]+/)
  const out = []
  for (const p of list.map((s) => String(s).trim()).filter(Boolean)) {
    const m = modifierName(p)
    if (!m) throw new Error(`Unknown modifier "${p}". Use ctrl, shift, alt or meta, joined with "+" (e.g. "ctrl+shift").`)
    if (!out.includes(m)) out.push(m)
  }
  return out
}

module.exports = {
  click, hover, drag, wheel, pressKeys, typeText, parseKeySequence, parseCombo, parseModifiers, keyDefinition, buttonOf, modifierName, MOD,
}
