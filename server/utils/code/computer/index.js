'use strict'

// Contrôle de l'ordinateur d'Hector Code (docs/contrat-ordinateur.md) : le serveur décide
// (accès, vérifications, coordonnées, pastille), le client agit (host.js). Ce module garde, par
// session, la géométrie de la dernière capture (pour convertir les coordonnées du modèle en pixels
// physiques) et pilote la pastille : la fenêtre d'Hector se réduit pendant que le modèle agit et
// revient à la fin du tour ; « Arrêter » ou Échap (physique) interrompt le tour.

const host = require('./host')
const access = require('./access')

const MAX_SIDE = 1568
const PILL_WAIT_MS = 1500
const SETTLE_MS = 300

// sessionId → { display, origin: {x, y}, scale, width, height, at }
const shots = new Map()
// Session dont la pastille est affichée (une seule fenêtre d'Hector, donc une seule pastille).
let pillSession = null
let pillLabel = null
let wired = false

// Demandes à l'utilisateur affichées dans la fenêtre (engine.request).
const REQUEST_EVENTS = new Set(['permission_request', 'question_request', 'plan_request'])

function runtime() {
  return require('../runtime')
}

/**
 * Branche l'arrêt (host/stop), la fin des tours (runtime.onIdle) et les demandes à
 * l'utilisateur, une seule fois. Une demande (permission, question, plan) de la session qui
 * pilote retire la pastille : sa carte est dans la fenêtre, qu'il faut rendre ; l'action
 * suivante remet la pastille.
 */
function wire() {
  if (wired) return
  wired = true
  host.on('stop', (sessionId) => {
    const target = sessionId || pillSession
    if (target) {
      try { runtime().interrupt(target) } catch { /* session déjà au repos */ }
    }
    pillOff(target)
  })
  host.on('disconnect', () => { pillSession = null; pillLabel = null })
  try {
    runtime().onIdle((sessionId) => { if (sessionId === pillSession) pillOff(sessionId) })
    runtime().onEvent((sessionId, event) => {
      if (sessionId === pillSession && REQUEST_EVENTS.has(event?.type)) pillOff(sessionId)
    })
  } catch { /* runtime indisponible (tests isolés) */ }
}

function available() {
  return host.connected && host.state.available === true
}

function unavailableReason() {
  if (!host.connected) return 'Computer use is unavailable: the Hector window is not connected (it runs only in the Hector desktop app, on Windows).'
  if (host.state.error) return `Computer use is unavailable: ${host.state.error}`
  return 'Computer use is unavailable in the Hector window.'
}

function status() {
  return {
    connected: host.connected,
    available: available(),
    error: host.state.error,
    displays: host.state.displays,
    pill: host.state.pill,
    pillSession,
  }
}

// --- Pastille ----------------------------------------------------------------------------------

/** Passe en mode pastille pour cette session (ou met à jour son libellé) ; attend sa place. */
async function pillOn(sessionId, label, { signal } = {}) {
  wire()
  if (!host.connected) return false
  const first = pillSession !== sessionId || !host.state.pill
  pillSession = sessionId
  pillLabel = label || null
  host.send({ type: 'pill', sessionId, active: true, label: pillLabel })
  // Première entrée : attendre que la fenêtre soit réduite, pour qu'elle ne masque rien.
  // (Fenêtre agrandie par l'utilisateur pour cette session : pas de pastille à attendre.)
  if (first && host.state.expanded !== sessionId) await host.waitFor((s) => !!s.pill, { timeoutMs: PILL_WAIT_MS, signal })
  return true
}

function pillOff(sessionId) {
  if (!pillSession || (sessionId && sessionId !== pillSession)) return
  const s = pillSession
  pillSession = null
  pillLabel = null
  host.send({ type: 'pill', sessionId: s, active: false, label: null })
}

const inside = (r, x, y) => !!r && x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height

/**
 * Le point tombe sur la pastille : elle se déplace dans un autre coin avant le clic (sauf si la
 * souris la traverse, `passthrough` : le clic atteint l'appli en dessous).
 */
async function avoidPill(sessionId, x, y, { signal } = {}) {
  if (host.state.passthrough || !inside(host.state.pill, x, y)) return
  host.send({ type: 'pill', sessionId, active: true, label: pillLabel, avoid: { x, y } })
  await host.waitFor((s) => !inside(s.pill, x, y), { timeoutMs: PILL_WAIT_MS, signal })
}

// --- Captures et coordonnées -----------------------------------------------------------------

function displayOf(id) {
  const list = host.state.displays || []
  if (id === undefined || id === null) return list.find((d) => d.primary) || list[0] || null
  return list.find((d) => d.id === Number(id)) || null
}

function rememberShot(sessionId, shot) {
  shots.set(sessionId, { ...shot, at: Date.now() })
}

function lastShot(sessionId) {
  return shots.get(sessionId) || null
}

/** [x, y] de la dernière capture → pixels physiques du bureau virtuel. */
function toPhysical(sessionId, coordinate) {
  const shot = lastShot(sessionId)
  if (!shot) throw new Error('No screenshot yet in this session: take one with ComputerAction {"action": "screenshot"} first (coordinates are in the pixels of the latest screenshot), or use a ref from ComputerReadScreen.')
  const [x, y] = coordinate
  if (x < 0 || y < 0 || x > shot.width || y > shot.height) {
    throw new Error(`Coordinate [${x}, ${y}] is outside the latest screenshot (${shot.width}×${shot.height}).`)
  }
  return { x: Math.round(shot.origin.x + x * shot.scale), y: Math.round(shot.origin.y + y * shot.scale) }
}

/** Pixels physiques → coordonnées de la dernière capture (null hors de l'écran capturé). */
function toImage(sessionId, point) {
  const shot = lastShot(sessionId)
  if (!shot || !point) return null
  const x = Math.round((point.x - shot.origin.x) / shot.scale)
  const y = Math.round((point.y - shot.origin.y) / shot.scale)
  return x >= 0 && y >= 0 && x <= shot.width && y <= shot.height ? [x, y] : null
}

// --- Touches ---------------------------------------------------------------------------------

const KEY_ALIASES = {
  control: 'ctrl', ctl: 'ctrl', lctrl: 'ctrl', rctrl: 'ctrl', cmd: 'win', command: 'win', meta: 'win', super: 'win',
  windows: 'win', option: 'alt', opt: 'alt', lalt: 'alt', ralt: 'altgr', return: 'enter', kp_enter: 'enter',
  escape: 'esc', del: 'delete', ins: 'insert', pgup: 'pageup', page_up: 'pageup', prior: 'pageup', pgdn: 'pagedown',
  page_down: 'pagedown', next: 'pagedown', arrowup: 'up', up_arrow: 'up', arrowdown: 'down', down_arrow: 'down',
  arrowleft: 'left', left_arrow: 'left', arrowright: 'right', right_arrow: 'right', spacebar: 'space', bksp: 'backspace',
  back_space: 'backspace', bs: 'backspace', caps_lock: 'capslock', num_lock: 'numlock', scroll_lock: 'scrolllock',
  print: 'printscreen', print_screen: 'printscreen', prtsc: 'printscreen', apps: 'menu', context_menu: 'menu',
  lshift: 'shift', rshift: 'shift', lwin: 'win', rwin: 'win',
}
const NAMED_KEYS = new Set([
  'ctrl', 'alt', 'altgr', 'shift', 'win', 'enter', 'esc', 'tab', 'backspace', 'delete', 'insert', 'home', 'end',
  'pageup', 'pagedown', 'up', 'down', 'left', 'right', 'space', 'capslock', 'numlock', 'scrolllock', 'printscreen',
  'pause', 'menu', 'volumeup', 'volumedown', 'volumemute', 'medianext', 'mediaprev', 'mediaplaypause', 'mediastop',
  ...Array.from({ length: 24 }, (_, i) => `f${i + 1}`),
])
const MODIFIERS = new Set(['ctrl', 'alt', 'altgr', 'shift', 'win'])

/** « ctrl+shift+T » → ['ctrl', 'shift', 't'] ; lève une erreur pour une touche inconnue. */
function parseChord(chord) {
  const parts = String(chord).split('+').map((p) => p.trim()).filter(Boolean)
  if (!parts.length) throw new Error('Empty key combination.')
  return parts.map((p) => {
    if (p.length === 1) return p.toLowerCase() === p.toUpperCase() ? p : p.toLowerCase()
    const k = p.toLowerCase().replace(/[\s-]+/g, '_')
    const name = KEY_ALIASES[k] || k.replace(/_/g, '')
    if (NAMED_KEYS.has(name)) return name
    throw new Error(`Unknown key "${p}". Use names like ctrl, alt, shift, win, enter, esc, tab, backspace, delete, up, down, left, right, home, end, pageup, pagedown, space, f1-f24, or a single character (e.g. "ctrl+s", "alt+f4", "shift+tab").`)
  })
}

/** « ctrl+a Backspace » → [['ctrl', 'a'], ['backspace']] (accords séparés par des espaces). */
function parseKeys(text) {
  const chords = String(text || '').trim().split(/\s+/).filter(Boolean)
  if (!chords.length) throw new Error('No key given: pass text such as "ctrl+s" or "enter" (several presses separated by spaces).')
  return chords.map(parseChord)
}

const hasModifier = (chord) => chord.some((k) => MODIFIERS.has(k))

// --- Étapes d'entrée (contrat §1.3) ----------------------------------------------------------

const BUTTONS = { left_click: 'left', right_click: 'right', middle_click: 'middle', double_click: 'left', triple_click: 'left' }
const CLICKS = { left_click: 1, right_click: 1, middle_click: 1, double_click: 2, triple_click: 3 }

function clickSteps(action, p, modifiers = []) {
  const button = BUTTONS[action]
  const steps = [{ move: [p.x, p.y] }, { sleep: 40 }]
  for (const m of modifiers) steps.push({ keydown: m })
  for (let i = 0; i < CLICKS[action]; i++) {
    if (i) steps.push({ sleep: 60 })
    steps.push({ down: button }, { up: button })
  }
  for (const m of [...modifiers].reverse()) steps.push({ keyup: m })
  return steps
}

function dragSteps(from, to) {
  const steps = [{ move: [from.x, from.y] }, { sleep: 60 }, { down: 'left' }, { sleep: 80 }]
  const n = 12
  for (let i = 1; i <= n; i++) {
    steps.push({ move: [Math.round(from.x + ((to.x - from.x) * i) / n), Math.round(from.y + ((to.y - from.y) * i) / n)] }, { sleep: 15 })
  }
  steps.push({ sleep: 80 }, { up: 'left' })
  return steps
}

/** Défilement : dy > 0 vers le bas, dx > 0 vers la droite, en crans de molette. */
function scrollSteps(p, direction, amount) {
  const n = Math.max(1, Math.min(30, Math.round(amount || 3)))
  const wheel = { up: { dx: 0, dy: -n }, down: { dx: 0, dy: n }, left: { dx: -n, dy: 0 }, right: { dx: n, dy: 0 } }[direction]
  if (!wheel) throw new Error('scroll_direction must be "up", "down", "left" or "right".')
  return [{ move: [p.x, p.y] }, { sleep: 30 }, { wheel }]
}

function keySteps(chords, repeat = 1) {
  const steps = []
  for (let r = 0; r < repeat; r++) {
    for (const chord of chords) {
      if (steps.length) steps.push({ sleep: 30 })
      steps.push({ keys: chord })
    }
  }
  return steps
}

function holdSteps(chord, seconds) {
  const ms = Math.max(50, Math.min(10000, Math.round((seconds || 1) * 1000)))
  return [...chord.map((k) => ({ keydown: k })), { sleep: ms }, ...[...chord].reverse().map((k) => ({ keyup: k }))]
}

/** Le client tape une unité UTF-16 toutes les 15 ms (voir `app/src/platform/input.rs`). */
const TYPE_MS_PER_UNIT = 25

/**
 * Exécute des étapes d'entrée dans la fenêtre d'Hector ; rend la position du curseur. Le délai
 * grandit avec le texte à taper. `expect` : fenêtre vérifiée, que le client garde au premier
 * plan ou refuse de taper (elle a pu changer entre la vérification et la frappe).
 */
function input(steps, { signal, expect } = {}) {
  const units = steps.reduce((n, s) => n + (typeof s?.text === 'string' ? s.text.length : 0), 0)
  return host.request('input', { steps, ...(expect ? { expect } : {}) }, { signal, timeoutMs: 60000 + units * TYPE_MS_PER_UNIT })
}

const settle = (ms = SETTLE_MS) => new Promise((r) => setTimeout(r, ms))

/** Attente demandée par le modèle : le libellé le dit, l'arrêt du tour la coupe. */
function pause(sessionId, seconds, { signal } = {}) {
  if (pillSession === sessionId) host.send({ type: 'pill', sessionId, active: true, label: pillLabel = `Attente de ${String(seconds).replace('.', ',')} s` })
  return new Promise((resolve, reject) => {
    const stop = () => { clearTimeout(timer); reject(new Error('Interrupted.')) }
    const timer = setTimeout(() => { signal?.removeEventListener('abort', stop); resolve() }, seconds * 1000)
    if (signal?.aborted) stop()
    else signal?.addEventListener('abort', stop, { once: true })
  })
}

function forgetSession(sessionId) {
  access.forget(sessionId)
  shots.delete(sessionId)
  if (pillSession === sessionId) pillOff(sessionId)
  host.send({ type: 'forget', sessionId })
}

module.exports = {
  host, access, wire, available, unavailableReason, status,
  pillOn, pillOff, avoidPill, displayOf, rememberShot, lastShot, toPhysical, toImage,
  parseKeys, parseChord, hasModifier, clickSteps, dragSteps, scrollSteps, keySteps, holdSteps, input, settle, pause,
  forgetSession, MAX_SIDE,
}
