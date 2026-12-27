'use strict'

// Outils du contrôle de l'ordinateur (docs/contrat-ordinateur.md §3) : ComputerAccess (demande
// d'accès aux applis, toujours posée à l'utilisateur), ComputerApps (fenêtres, applis, ouvrir,
// premier plan, écrans), ComputerReadScreen (arbre d'accessibilité UI Automation avec refs) et
// ComputerAction (captures, clics, frappes, touches, défilement… même vocabulaire que
// BrowserAction). Tous différés, Windows seulement, actifs si `code.computerUse` n'est pas faux.
//
// Permissions : l'accès par appli (computer/access.js) remplace la demande au fil des actions,
// comme dans le computer use de Claude ; ComputerAccess est la seule demande, et elle va toujours
// à l'utilisateur, quel que soit le mode (ctx.interact.permission, hors du classifieur du mode
// Auto et du mode sans permissions). En mode plan : captures, lecture et listes seulement.

const fs = require('node:fs')
const path = require('node:path')

const computer = () => require('../computer')

const MAX_TREE_CHARS = 20000
const MAX_CLIPBOARD = 20000
const THUMB_SIDE = 480

function enabled(env) {
  if (env?.code?.computerUse === false) return false
  return (env?.platform || process.platform) === 'win32'
}

const allow = (reason) => ({ behavior: 'allow', reason })

function clip(text, max) {
  const s = String(text ?? '')
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

const q = (s) => `"${String(s).replace(/"/g, '\\"')}"`

function requireHost() {
  const c = computer()
  if (!c.available()) throw new Error(c.unavailableReason())
  return c
}

function windowLine(w, sessionId) {
  if (!w) return 'no window'
  const g = computer().access.lookup(sessionId, w.exe || w.path)
  const tier = g ? `granted: ${g.tier}` : 'not granted'
  return `${q(clip(w.title || '(untitled)', 80))} (${w.exe || 'unknown app'}, ${tier})`
}

// --- Captures ----------------------------------------------------------------------------------

const shotCounters = new Map()

function safeName(value) {
  return String(value || 'session').replace(/[^a-zA-Z0-9_-]/g, '_').slice(0, 80) || 'session'
}

/** Écrit une capture JPEG dans code-output/<session>/computer/shot-<n>.jpg. */
function saveShot(ctx, base64) {
  try {
    const { outputRoot } = require('../output')
    const dir = path.join(outputRoot(), safeName(ctx?.sessionId), 'computer')
    fs.mkdirSync(dir, { recursive: true })
    let n = shotCounters.get(dir)
    if (n === undefined) {
      n = 0
      try {
        for (const f of fs.readdirSync(dir)) {
          const m = /^shot-(\d+)\.jpg$/.exec(f)
          if (m) n = Math.max(n, Number(m[1]))
        }
      } catch { /* dossier neuf */ }
    }
    n++
    shotCounters.set(dir, n)
    const file = path.join(dir, `shot-${n}.jpg`)
    fs.writeFileSync(file, Buffer.from(base64, 'base64'))
    return file
  } catch {
    return null
  }
}

// --- Résolution des applis ---------------------------------------------------------------------

const EXPLORER_NAMES = new Set(['explorer', 'file explorer', 'windows explorer', 'explorateur', 'explorateur de fichiers', 'desktop', 'bureau', 'taskbar', 'barre des tâches', 'start menu', 'menu démarrer'])

const norm = (s) => String(s || '').toLowerCase().replace(/\.exe$/, '').trim()

/**
 * Nom demandé par le modèle → { name, exe } d'après les fenêtres ouvertes et les applis
 * installées (menu Démarrer, Store) ; null si introuvable.
 */
function resolveApp(name, { windows = [], apps = [] }) {
  const want = norm(name)
  if (!want) return null
  if (EXPLORER_NAMES.has(want)) return { name: 'Explorer', exe: 'explorer.exe' }
  const access = computer().access
  const byExe = (list) => list.find((x) => norm(access.exeOf(x.exe || x.path)) === want)
  const w = byExe(windows)
  if (w) return { name: w.title ? clip(w.title, 60) : w.exe, exe: access.exeOf(w.exe || w.path) }
  const a = byExe(apps)
  if (a) return { name: a.name, exe: access.exeOf(a.exe) }
  const pick = (list, key) => list.find((x) => norm(x[key]) === want)
    || list.find((x) => norm(x[key]).startsWith(want))
    || list.find((x) => norm(x[key]).includes(want))
  const app = pick(apps.filter((x) => x.exe), 'name')
  if (app) return { name: app.name, exe: access.exeOf(app.exe) }
  const win = pick(windows.filter((x) => x.exe), 'title')
  if (win) return { name: clip(win.title, 60), exe: access.exeOf(win.exe) }
  return null
}

async function inventory(c, ctx) {
  const [w, a] = await Promise.all([
    c.host.request('windows', {}, { signal: ctx?.signal }).catch(() => ({ windows: [] })),
    c.host.request('apps', {}, { signal: ctx?.signal, timeoutMs: 20000 }).catch(() => ({ apps: [] })),
  ])
  return { windows: Array.isArray(w.windows) ? w.windows : [], apps: Array.isArray(a.apps) ? a.apps : [] }
}

// --- ComputerAccess ----------------------------------------------------------------------------

const ComputerAccess = {
  name: 'ComputerAccess',
  label: 'Accès à l’ordinateur',
  kind: 'computer',
  readOnly: true,
  deferred: true,
  enabled,
  searchHint: 'computer use: request access to desktop apps (Notepad, Excel, Paint, Explorer…) before controlling them with screenshots, clicks and typing; list granted apps',
  description: `Requests the user's permission to control desktop apps with the Computer* tools (computer use: screenshots, clicks and typing in the apps on the user's screen). Call it before acting on an app, with only the apps the task needs, and say why. The user approves or denies the request in the Hector window; access lasts for this session.
Each granted app gets a tier, set by Hector:
- full: clicks, typing and keys;
- click (terminals and code editors): left click and scroll only. Run commands with Bash, PowerShell or the integrated terminal, and edit files with Edit/Write;
- read (web browsers): visible in screenshots and readable with ComputerReadScreen, no clicks or typing. Use the built-in browser (Browser* tools) for the web.
Hector itself can never be granted. The Windows desktop, taskbar, Start menu and folder windows belong to "Explorer".
- apps: app names as the user knows them ("Notepad", "Excel", "Paint", "Explorer") or executable names ("notepad.exe").
- reason: one sentence, shown to the user.
- list: true to see the apps already granted instead.`,
  inputSchema: {
    type: 'object',
    properties: {
      apps: { type: 'array', items: { type: 'string', minLength: 1, maxLength: 200 }, minItems: 1, maxItems: 10, description: 'Apps to control, by name ("Notepad", "Explorer") or executable ("notepad.exe").' },
      reason: { type: 'string', maxLength: 500, description: 'Why you need them, in one sentence (shown to the user).' },
      list: { type: 'boolean', description: 'true: list the apps already granted in this session.' },
    },
    additionalProperties: false,
  },
  aliases: { applications: 'apps', app: 'apps', names: 'apps', why: 'reason', justification: 'reason' },
  normalize(args) {
    const a = { ...(args || {}) }
    if (typeof a.apps === 'string') a.apps = a.apps.split(/[,;\n]/).map((s) => s.trim()).filter(Boolean)
    return a
  },
  permission: () => allow('Contrôle de l’ordinateur : la demande d’accès va toujours à l’utilisateur.'),
  async execute(input, ctx) {
    const c = computer()
    const sessionId = ctx.sessionId
    const granted = () => c.access.list(sessionId)
    const describe = (g) => `- ${g.name} (${g.exe}) — ${c.access.TIERS[g.tier].model}`
    if (input.list || !Array.isArray(input.apps) || !input.apps.length) {
      const list = granted()
      return {
        output: list.length ? `Apps granted in this session:\n${list.map(describe).join('\n')}` : 'No app has been granted in this session. Request access with ComputerAccess {"apps": ["<app name>"], "reason": "…"}.',
        display: { list: true, granted: list },
      }
    }
    requireHost()
    const inv = await inventory(c, ctx)
    const found = []
    const missing = []
    const refused = []
    for (const name of input.apps) {
      const app = resolveApp(name, inv)
      if (!app) { missing.push(name); continue }
      const tier = c.access.tierOf(app.exe)
      if (!tier) { refused.push(`${name} (${app.exe}): the Hector window itself cannot be controlled`); continue }
      if (found.some((f) => f.exe === app.exe)) continue
      found.push({ name: app.name, exe: app.exe, tier })
    }
    const notes = []
    if (missing.length) notes.push(`Not found (not open and not among the installed apps): ${missing.join(', ')}. Check the name with ComputerApps {"action": "apps", "query": "…"}, or open the app first.`)
    if (refused.length) notes.push(`Refused: ${refused.join('; ')}.`)
    const toAsk = found.filter((f) => c.access.lookup(sessionId, f.exe)?.tier !== f.tier)
    if (!found.length) throw new Error(notes.join('\n') || 'No app to grant.')
    if (!toAsk.length) {
      return { output: [`Already granted:\n${found.map(describe).join('\n')}`, ...notes].join('\n'), display: { apps: found, decision: 'allow', already: true } }
    }
    if (typeof ctx.interact?.permission !== 'function') {
      throw new Error('Nobody can approve this request here (background agent): computer access must be granted by the user in an interactive turn.')
    }
    const reason = clip(String(input.reason || '').trim(), 500)
    const response = await ctx.interact.permission({
      tool: 'ComputerAccess',
      label: 'Contrôle de l’ordinateur',
      input: { apps: toAsk.map((a) => a.name), reason },
      preview: { type: 'computer_access', apps: toAsk.map((a) => ({ ...a, label: c.access.TIERS[a.tier].label })), reason },
      reason: reason || `Hector demande à contrôler ${toAsk.map((a) => a.name).join(', ')}.`,
      suggestions: [],
    })
    if (!response || response.decision !== 'allow') {
      const feedback = response?.feedback ? ` The user said: ${clip(response.feedback, 1000)}` : ''
      return {
        output: [`The user denied access to ${toAsk.map((a) => a.name).join(', ')}.${feedback} Do not act on these apps; continue without them or ask the user how to proceed.`, ...notes].join('\n'),
        display: { apps: toAsk, decision: 'deny', feedback: response?.feedback || null },
      }
    }
    c.access.grant(sessionId, toAsk)
    return {
      output: [`Access granted for this session:\n${toAsk.map(describe).join('\n')}`, ...notes, 'Next: look at the screen with ComputerReadScreen (buttons, fields and menus of the front window, with refs) or ComputerAction {"action": "screenshot"}; open an app with ComputerApps {"action": "open", "name": "…"}.'].join('\n'),
      display: { apps: toAsk, decision: 'allow' },
    }
  },
}

// --- ComputerApps ------------------------------------------------------------------------------

const ComputerApps = {
  name: 'ComputerApps',
  label: 'Applis et fenêtres',
  kind: 'computer',
  readOnly: true,
  deferred: true,
  enabled,
  searchHint: 'computer use: list open windows and installed apps, open an app, bring a window to the front, list displays',
  description: `Windows and apps of the user's desktop, for computer use.
- action "windows": open windows, front first (id, title, app, access tier).
- action "apps": installed apps (Start menu and Store), filtered by query.
- action "open": open an app by name and wait for its window (the app must be granted with ComputerAccess first).
- action "focus": bring a window to the front (window: its id from "windows", or app: a granted app name); restores it if minimized.
- action "displays": the screens (id, size, primary); screenshots take one display at a time.`,
  inputSchema: {
    type: 'object',
    properties: {
      action: { type: 'string', enum: ['windows', 'apps', 'open', 'focus', 'displays'], description: 'What to do.' },
      name: { type: 'string', maxLength: 200, description: 'open: the app to open.' },
      query: { type: 'string', maxLength: 200, description: 'apps: filter by name.' },
      window: { type: 'string', maxLength: 40, description: 'focus: window id from "windows".' },
      app: { type: 'string', maxLength: 200, description: 'focus: app name (its front window).' },
    },
    required: ['action'],
    additionalProperties: false,
  },
  aliases: { application: 'name', app_name: 'name', filter: 'query', search: 'query', window_id: 'window', id: 'window' },
  normalize(args) {
    const a = { ...(args || {}) }
    if (typeof a.window === 'number') a.window = String(a.window)
    if (!a.action && a.name) a.action = 'open'
    return a
  },
  permission: () => allow('Contrôle de l’ordinateur : accès vérifié par appli.'),
  async execute(input, ctx) {
    const c = requireHost()
    const sessionId = ctx.sessionId
    const signal = ctx.signal
    if (input.action === 'displays') {
      const list = c.host.state.displays || []
      return {
        output: list.length ? list.map((d) => `- display ${d.id}${d.primary ? ' (primary)' : ''}: ${d.width}×${d.height} at (${d.x}, ${d.y}), scale ${d.scale}`).join('\n') : 'No display reported by the Hector window.',
        display: { action: 'displays', displays: list },
      }
    }
    if (input.action === 'windows') {
      const { windows = [] } = await c.host.request('windows', {}, { signal })
      const lines = windows.slice(0, 60).map((w) => `- ${w.id} ${windowLine(w, sessionId)}${w.minimized ? ' [minimized]' : ''}`)
      return { output: lines.length ? `Open windows (front first):\n${lines.join('\n')}` : 'No open window.', display: { action: 'windows', count: windows.length } }
    }
    if (input.action === 'apps') {
      const { apps = [] } = await c.host.request('apps', { query: input.query || '' }, { signal, timeoutMs: 20000 })
      const want = norm(input.query)
      const list = (want ? apps.filter((a) => norm(a.name).includes(want) || norm(a.exe).includes(want)) : apps).slice(0, 80)
      return {
        output: list.length ? `Installed apps${want ? ` matching ${q(input.query)}` : ''}:\n${list.map((a) => `- ${a.name}${a.exe ? ` (${a.exe})` : ''}`).join('\n')}` : `No installed app${want ? ` matches ${q(input.query)}` : ''}.`,
        display: { action: 'apps', count: list.length },
      }
    }
    if (ctx.mode === 'plan') throw new Error('Plan mode is active: only screenshots, reading the screen and listing windows or apps are allowed.')
    if (input.action === 'open') {
      if (!input.name) throw new Error('name is required to open an app.')
      const app = resolveApp(input.name, await inventory(c, ctx))
      const denied = c.access.check(sessionId, 'open', app ? { exe: app.exe, title: app.name } : { exe: '', title: input.name })
      if (denied) throw new Error(app ? denied : `App ${q(input.name)} not found among the installed apps. List them with ComputerApps {"action": "apps", "query": "…"}.`)
      await c.pillOn(sessionId, `Ouverture de ${clip(app.name, 40)}`, { signal })
      const r = await c.host.request('open_app', { name: app.name, exe: app.exe }, { signal, timeoutMs: 60000 })
      const w = r.window || null
      return {
        output: `${w ? `Opened ${app.name}: window ${w.id} ${windowLine(w, sessionId)} is in front.` : `Launched ${app.name}, but no window appeared within 10 s.`}\nNext: read it with ComputerReadScreen, or take a screenshot.`,
        display: { action: 'open', name: app.name, window: w && { title: w.title, exe: w.exe } },
      }
    }
    if (input.action === 'focus') {
      const { windows = [] } = await c.host.request('windows', {}, { signal })
      let w = null
      if (input.window) w = windows.find((x) => String(x.id) === String(input.window))
      else if (input.app) {
        const app = resolveApp(input.app, { windows, apps: [] })
        w = app && windows.find((x) => c.access.exeOf(x.exe) === app.exe)
      }
      if (!w) throw new Error('Window not found: give window (an id from ComputerApps {"action": "windows"}) or app (the name of an app with an open window).')
      const denied = c.access.check(sessionId, 'focus', w)
      if (denied) throw new Error(denied)
      await c.pillOn(sessionId, `Premier plan : ${clip(w.title || w.exe, 40)}`, { signal })
      const r = await c.host.request('focus', { window: w.id }, { signal })
      return { output: `Window ${windowLine(r.window || w, sessionId)} is in front.`, display: { action: 'focus', window: { title: w.title, exe: w.exe } } }
    }
    throw new Error('action must be "windows", "apps", "open", "focus" or "displays".')
  },
}

// --- ComputerReadScreen ------------------------------------------------------------------------

const STATE_ORDER = ['focused', 'disabled', 'checked', 'expanded', 'collapsed', 'selected', 'offscreen']

function formatTree(nodes, maxChars) {
  const lines = []
  let size = 0
  let shown = 0
  for (const n of nodes) {
    const states = Array.isArray(n.states) ? STATE_ORDER.filter((s) => n.states.includes(s)) : []
    const value = n.value !== undefined && n.value !== null && String(n.value) !== '' ? ` value=${q(clip(n.value, 120))}` : ''
    const line = `${'  '.repeat(Math.max(0, Math.min(20, n.depth || 0)))}${n.ref ? `${n.ref} ` : ''}${n.role || 'element'}${n.name ? ` ${q(clip(n.name, 120))}` : ''}${value}${states.length ? ` [${states.join(', ')}]` : ''}`
    if (size + line.length + 1 > maxChars) break
    lines.push(line)
    size += line.length + 1
    shown++
  }
  return { text: lines.join('\n'), shown }
}

const ComputerReadScreen = {
  name: 'ComputerReadScreen',
  label: 'Lecture de l’écran',
  kind: 'computer',
  readOnly: true,
  deferred: true,
  enabled,
  searchHint: 'computer use: read the buttons, fields, menus and text of a desktop window as an accessibility tree with refs to click or fill (Windows UI Automation)',
  description: `Reads a desktop window as an accessibility tree (Windows UI Automation): one line per element, indented, as \`ref_N role "name" value="…" [states]\`. Use the refs with ComputerAction (left_click, set_value…) instead of guessing coordinates: it is faster and more reliable than a screenshot, and works without vision. Take a screenshot when the look matters (layout, images, colors) or when an app exposes little to accessibility (games, canvas, some custom UIs).
- Default: the window in front. window: an id from ComputerApps {"action": "windows"}; app: a granted app name (its front window).
- filter: "interactive" (default: buttons, fields, menus, links, list items…) or "all" (also static text and containers).
- Refs stay valid until the next ComputerReadScreen of the same window. The app must be granted (any tier).`,
  inputSchema: {
    type: 'object',
    properties: {
      window: { type: 'string', maxLength: 40, description: 'Window id (default: the window in front).' },
      app: { type: 'string', maxLength: 200, description: 'App name: its front window.' },
      filter: { type: 'string', enum: ['interactive', 'all'], description: 'interactive (default) or all.' },
      max_chars: { type: 'integer', minimum: 1000, maximum: 100000, description: 'Maximum characters of output (default 20000).' },
    },
    additionalProperties: false,
  },
  aliases: { window_id: 'window', id: 'window', application: 'app', mode: 'filter', maxChars: 'max_chars', limit: 'max_chars' },
  normalize(args) {
    const a = { ...(args || {}) }
    if (typeof a.window === 'number') a.window = String(a.window)
    return a
  },
  permission: () => allow('Contrôle de l’ordinateur : lecture d’une appli autorisée.'),
  async execute(input, ctx) {
    const c = requireHost()
    const sessionId = ctx.sessionId
    const signal = ctx.signal
    let w = null
    // La pastille d'abord : sinon la fenêtre au premier plan serait celle d'Hector.
    if (c.access.hasAny(sessionId)) await c.pillOn(sessionId, 'Lecture de l’écran', { signal })
    if (input.window || input.app) {
      const { windows = [] } = await c.host.request('windows', {}, { signal })
      if (input.window) w = windows.find((x) => String(x.id) === String(input.window))
      else {
        const app = resolveApp(input.app, { windows, apps: [] })
        w = app && windows.find((x) => c.access.exeOf(x.exe) === app.exe)
      }
      if (!w) throw new Error('Window not found: list them with ComputerApps {"action": "windows"}.')
    } else {
      w = (await c.host.request('foreground', {}, { signal })).window
      if (!w) throw new Error('No window is in front. Open or focus one with ComputerApps.')
    }
    const denied = c.access.check(sessionId, 'read_tree', w)
    if (denied) throw new Error(denied)
    const filter = input.filter === 'all' ? 'all' : 'interactive'
    const r = await c.host.request('tree', { window: w.id, filter, maxNodes: filter === 'all' ? 1500 : 800 }, { signal, timeoutMs: 45000 })
    const nodes = Array.isArray(r.nodes) ? r.nodes : []
    const { text, shown } = formatTree(nodes, input.max_chars || MAX_TREE_CHARS)
    const notes = []
    if (shown < nodes.length || r.truncated) notes.push(`(Output limited: ${shown} of ${r.truncated ? 'more than ' : ''}${nodes.length} elements shown. Read a smaller window, or use filter "interactive".)`)
    if (!nodes.length) notes.push('This window exposes nothing to accessibility: take a screenshot with ComputerAction {"action": "screenshot"} and act with coordinates.')
    const head = `Window ${w.id} ${windowLine(w, sessionId)}${w.minimized ? ' [minimized: focus it first]' : ''}:`
    return {
      output: [head, text, ...notes, nodes.length ? 'Next: act on a ref with ComputerAction (e.g. {"action": "left_click", "ref": "ref_3"} or {"action": "set_value", "ref": "ref_5", "text": "…"}).' : ''].filter(Boolean).join('\n'),
      display: { window: { title: w.title, exe: w.exe }, count: nodes.length, shown, filter },
    }
  },
}

// --- ComputerAction ----------------------------------------------------------------------------

const ACTIONS = [
  'screenshot', 'zoom', 'left_click', 'right_click', 'middle_click', 'double_click', 'triple_click', 'mouse_move',
  'left_click_drag', 'scroll', 'type', 'key', 'hold_key', 'wait', 'cursor_position', 'set_value', 'read_clipboard',
  'write_clipboard',
]
const PLAN_OK = new Set(['screenshot', 'zoom', 'cursor_position', 'wait', 'read_clipboard'])
const CLICKS = new Set(['left_click', 'right_click', 'middle_click', 'double_click', 'triple_click'])

const CLICK_LABELS = { left_click: 'Clic', right_click: 'Clic droit', middle_click: 'Clic du milieu', double_click: 'Double clic', triple_click: 'Triple clic' }

function keyLabel(chords) {
  const nice = { ctrl: 'Ctrl', alt: 'Alt', altgr: 'AltGr', shift: 'Maj', win: 'Win', enter: 'Entrée', esc: 'Échap', tab: 'Tab', backspace: 'Retour arrière', delete: 'Suppr', space: 'Espace', up: '↑', down: '↓', left: '←', right: '→', pageup: 'Page préc.', pagedown: 'Page suiv.', home: 'Début', end: 'Fin' }
  return chords.map((ch) => ch.map((k) => nice[k] || (k.length === 1 ? k.toUpperCase() : k.toUpperCase())).join('+')).join(' ')
}

function coordinateOf(v) {
  if (Array.isArray(v) && v.length === 2 && v.every((n) => Number.isFinite(Number(n)))) return [Math.round(Number(v[0])), Math.round(Number(v[1]))]
  if (v && typeof v === 'object' && Number.isFinite(Number(v.x)) && Number.isFinite(Number(v.y))) return [Math.round(Number(v.x)), Math.round(Number(v.y))]
  if (typeof v === 'string') {
    const m = /^\s*\[?\s*(-?\d+(?:\.\d+)?)\s*[, ]\s*(-?\d+(?:\.\d+)?)\s*\]?\s*$/.exec(v)
    if (m) return [Math.round(Number(m[1])), Math.round(Number(m[2]))]
  }
  return null
}

/** Point physique visé : une ref (centre visible de l'élément) ou une coordonnée de la capture. */
async function targetPoint(c, input, ctx) {
  const sessionId = ctx.sessionId
  if (input.ref) {
    const r = await c.host.request('element', { ref: String(input.ref), do: 'point' }, { signal: ctx.signal })
    if (!r.point) throw new Error(`${input.ref} has no visible point on screen (offscreen or hidden): scroll it into view or read the screen again.`)
    return { point: r.point, window: r.window || null, name: r.name || null, coordinate: c.toImage(sessionId, r.point) }
  }
  const coord = coordinateOf(input.coordinate)
  if (!coord) throw new Error('coordinate [x, y] (pixels of the latest screenshot) or ref (from ComputerReadScreen) is required.')
  const point = c.toPhysical(sessionId, coord)
  const r = await c.host.request('window_at', { x: point.x, y: point.y }, { signal: ctx.signal })
  return { point, window: r.window || null, name: null, coordinate: coord }
}

async function afterInput(c, ctx, lines, display) {
  await c.settle()
  let fg = null
  try { fg = (await c.host.request('foreground', {}, { signal: ctx.signal })).window } catch { fg = null }
  lines.push(`Foreground window: ${windowLine(fg, ctx.sessionId)}.`)
  return { output: lines.join('\n'), display: { ...display, foreground: fg && { title: fg.title, exe: fg.exe } } }
}

async function screenshot(c, input, ctx) {
  const sessionId = ctx.sessionId
  const denied = c.access.check(sessionId, 'screenshot', null)
  if (denied) throw new Error(denied)
  const d = c.displayOf(input.display)
  if (!d) throw new Error(input.display !== undefined ? `Unknown display ${input.display}: list them with ComputerApps {"action": "displays"}.` : 'No display reported by the Hector window.')
  await c.pillOn(sessionId, 'Capture de l’écran', { signal: ctx.signal })
  const scale = Number.isFinite(Number(input.scale)) ? Math.max(0.1, Math.min(1, Number(input.scale))) : 1
  const maxSide = Math.max(200, Math.round(c.MAX_SIDE * scale))
  const r = await c.host.request('screenshot', { display: d.id, maxSide, quality: 80, thumb: THUMB_SIDE }, { signal: ctx.signal })
  if (!r.jpeg) throw new Error('The Hector window returned no image.')
  c.rememberShot(sessionId, { display: d.id, origin: r.origin || { x: d.x, y: d.y }, scale: r.scale || 1, width: r.width, height: r.height })
  const file = saveShot(ctx, r.jpeg)
  let fg = null
  try { fg = (await c.host.request('foreground', {}, { signal: ctx.signal })).window } catch { fg = null }
  const others = (c.host.state.displays || []).length > 1 ? ` Other displays: switch with display (ComputerApps {"action": "displays"}).` : ''
  return {
    output: `Screenshot of display ${d.id} (${d.width}×${d.height} physical px, image ${r.width}×${r.height}).${file ? ` Saved to ${file}.` : ''} Foreground window: ${windowLine(fg, sessionId)}. Coordinates for the next actions are in this image's pixels.${others}`,
    images: [`data:image/jpeg;base64,${r.jpeg}`],
    display: {
      action: 'screenshot', display: d.id, foreground: fg && { title: fg.title, exe: fg.exe },
      image: { path: file, width: r.width, height: r.height, thumb: r.thumb ? `data:image/jpeg;base64,${r.thumb}` : null },
    },
  }
}

async function zoom(c, input, ctx) {
  const sessionId = ctx.sessionId
  const denied = c.access.check(sessionId, 'zoom', null)
  if (denied) throw new Error(denied)
  const shot = c.lastShot(sessionId)
  if (!shot) throw new Error('Take a screenshot first: region is in the pixels of the latest screenshot.')
  const r0 = Array.isArray(input.region) && input.region.length === 4 ? input.region.map(Number) : null
  if (!r0 || r0.some((n) => !Number.isFinite(n)) || r0[2] <= r0[0] || r0[3] <= r0[1]) throw new Error('region must be [x0, y0, x1, y1] in the pixels of the latest screenshot, with x1 > x0 and y1 > y0.')
  const a = c.toPhysical(sessionId, [Math.max(0, r0[0]), Math.max(0, r0[1])])
  const b = c.toPhysical(sessionId, [Math.min(shot.width, r0[2]), Math.min(shot.height, r0[3])])
  const r = await c.host.request('zoom', { display: shot.display, rect: { x: a.x, y: a.y, width: b.x - a.x, height: b.y - a.y }, maxSide: 1024, thumb: THUMB_SIDE }, { signal: ctx.signal })
  if (!r.jpeg) throw new Error('The Hector window returned no image.')
  const file = saveShot(ctx, r.jpeg)
  return {
    output: `Zoom on [${r0.join(', ')}] of the latest screenshot (image ${r.width}×${r.height}). Coordinates for actions stay those of the full screenshot.`,
    images: [`data:image/jpeg;base64,${r.jpeg}`],
    display: { action: 'zoom', region: r0, image: { path: file, width: r.width, height: r.height, thumb: r.thumb ? `data:image/jpeg;base64,${r.thumb}` : null } },
  }
}

const ComputerAction = {
  name: 'ComputerAction',
  label: 'Action sur l’ordinateur',
  kind: 'computer',
  readOnly: true,
  deferred: true,
  enabled,
  searchHint: 'computer use: screenshot of the screen, click, double click, type text, press keys (ctrl+s), scroll, drag in desktop apps',
  description: `Controls the mouse and keyboard of the user's desktop and takes screenshots (computer use). Act only on apps granted with ComputerAccess; each action checks the app under the pointer (clicks, scroll, drag) or in front (typing, keys).
Actions:
- screenshot: image of one display (display: its id, default the primary). scale 0.1-1 shrinks the image. Coordinates of the next actions are in the pixels of the latest screenshot.
- zoom: region [x0, y0, x1, y1] of the latest screenshot, magnified, to read small text.
- left_click, right_click, middle_click, double_click, triple_click: at coordinate [x, y], or on ref (from ComputerReadScreen: clicks the center of the element). modifiers: e.g. "ctrl" or "shift" held during the click.
- mouse_move: move the pointer (hover) to coordinate or ref.
- left_click_drag: from start_coordinate to coordinate.
- scroll: at coordinate or ref, scroll_direction up/down/left/right, scroll_amount notches (default 3).
- type: text, typed into the focused field of the app in front ("\\n" presses Enter).
- key: text with key names, e.g. "ctrl+s", "enter", "alt+f4", "ctrl+a backspace" (presses separated by spaces); repeat: 1-100.
- hold_key: text keys held for duration seconds.
- set_value: ref + text: sets the value of a field through accessibility (more reliable than typing for edit boxes).
- wait: duration seconds (max 30). cursor_position: where the pointer is.
- read_clipboard / write_clipboard (text): the clipboard; writing then "ctrl+v" pastes long text reliably.
After an action you get the window in front, not a screenshot: take one (or read the screen) to check the result.`,
  inputSchema: {
    type: 'object',
    properties: {
      action: { type: 'string', enum: ACTIONS, description: 'The action to perform.' },
      coordinate: { type: 'array', items: { type: 'number' }, minItems: 2, maxItems: 2, description: '[x, y] in the pixels of the latest screenshot.' },
      ref: { type: 'string', maxLength: 40, description: 'Element ref from ComputerReadScreen (e.g. "ref_12"), instead of coordinate.' },
      start_coordinate: { type: 'array', items: { type: 'number' }, minItems: 2, maxItems: 2, description: 'left_click_drag: start point.' },
      text: { type: 'string', maxLength: 100000, description: 'type: the text; key / hold_key: key names ("ctrl+s"); set_value / write_clipboard: the value.' },
      modifiers: { type: 'string', maxLength: 60, description: 'Clicks: keys held during the click, e.g. "ctrl", "shift", "ctrl+shift".' },
      repeat: { type: 'integer', minimum: 1, maximum: 100, description: 'key: number of times (default 1).' },
      scroll_direction: { type: 'string', enum: ['up', 'down', 'left', 'right'], description: 'scroll: direction.' },
      scroll_amount: { type: 'integer', minimum: 1, maximum: 30, description: 'scroll: notches (default 3).' },
      region: { type: 'array', items: { type: 'number' }, minItems: 4, maxItems: 4, description: 'zoom: [x0, y0, x1, y1] of the latest screenshot.' },
      duration: { type: 'number', minimum: 0, maximum: 30, description: 'wait / hold_key: seconds.' },
      scale: { type: 'number', minimum: 0.1, maximum: 1, description: 'screenshot: shrink the image (coordinates then follow the smaller image).' },
      display: { type: 'integer', minimum: 0, maximum: 15, description: 'screenshot: display id (default: primary).' },
    },
    required: ['action'],
    additionalProperties: false,
  },
  aliases: {
    type: 'action', act: 'action', position: 'coordinate', coords: 'coordinate', point: 'coordinate', xy: 'coordinate',
    start: 'start_coordinate', from: 'start_coordinate', element: 'ref', element_ref: 'ref', keys: 'text', key: 'text',
    value: 'text', content: 'text', direction: 'scroll_direction', amount: 'scroll_amount', clicks: 'scroll_amount',
    seconds: 'duration', modifier: 'modifiers', times: 'repeat', screen: 'display', monitor: 'display',
  },
  normalize(args) {
    const a = { ...(args || {}) }
    for (const k of ['coordinate', 'start_coordinate']) {
      if (a[k] !== undefined && !Array.isArray(a[k])) {
        const c = coordinateOf(a[k])
        if (c) a[k] = c
      }
    }
    if (a.x !== undefined && a.y !== undefined && a.coordinate === undefined) {
      a.coordinate = [Number(a.x), Number(a.y)]
      delete a.x
      delete a.y
    }
    if (typeof a.ref === 'number') a.ref = `ref_${a.ref}`
    if (typeof a.ref === 'string' && /^\d+$/.test(a.ref.trim())) a.ref = `ref_${a.ref.trim()}`
    if (Array.isArray(a.text)) a.text = a.text.join(' ')
    if (a.action === 'click') a.action = 'left_click'
    if (a.action === 'hover') a.action = 'mouse_move'
    if (a.action === 'drag') a.action = 'left_click_drag'
    if (a.action === 'keypress' || a.action === 'press') a.action = 'key'
    return a
  },
  permission: () => allow('Contrôle de l’ordinateur : accès vérifié par appli.'),
  async execute(input, ctx) {
    const c = requireHost()
    const sessionId = ctx.sessionId
    const signal = ctx.signal
    const action = input.action
    if (!ACTIONS.includes(action)) throw new Error(`Unknown action "${action}". Actions: ${ACTIONS.join(', ')}.`)
    if (ctx.mode === 'plan' && !PLAN_OK.has(action)) throw new Error('Plan mode is active: only screenshot, zoom, cursor_position, wait and read_clipboard are allowed.')

    if (action === 'screenshot') return screenshot(c, input, ctx)
    if (action === 'zoom') return zoom(c, input, ctx)
    if (action === 'wait') {
      const s = Math.max(0, Math.min(30, Number(input.duration) || 1))
      await c.pause(sessionId, s, { signal })
      return { output: `Waited ${s} s.`, display: { action, duration: s } }
    }
    if (action === 'cursor_position') {
      const denied = c.access.check(sessionId, action, null)
      if (denied) throw new Error(denied)
      const r = await c.input([], { signal })
      const at = c.toImage(sessionId, r.cursor)
      return { output: at ? `The pointer is at [${at[0]}, ${at[1]}] of the latest screenshot.` : 'The pointer is outside the latest screenshot (or no screenshot was taken).', display: { action, coordinate: at } }
    }
    if (action === 'read_clipboard' || action === 'write_clipboard') {
      const denied = c.access.check(sessionId, action, null)
      if (denied) throw new Error(denied)
      if (action === 'read_clipboard') {
        const r = await c.host.request('clipboard', {}, { signal })
        const text = String(r.text ?? '')
        return { output: text ? `Clipboard (${text.length} characters):\n${clip(text, MAX_CLIPBOARD)}` : 'The clipboard holds no text.', display: { action, length: text.length } }
      }
      if (typeof input.text !== 'string') throw new Error('text is required for write_clipboard.')
      await c.host.request('clipboard', { write: input.text }, { signal })
      return { output: `Clipboard set (${input.text.length} characters). Paste it with ComputerAction {"action": "key", "text": "ctrl+v"} in the target field.`, display: { action, length: input.text.length } }
    }

    if (action === 'type' || action === 'key' || action === 'hold_key') {
      if (typeof input.text !== 'string' || !input.text) throw new Error(`text is required for ${action}.`)
      const chords = action === 'type' ? null : c.parseKeys(input.text)
      if (action === 'hold_key' && chords.length !== 1) throw new Error('hold_key takes one combination (e.g. "shift" or "ctrl+alt").')
      const label = action === 'type' ? 'Saisie de texte' : `${action === 'key' ? 'Touches' : 'Touches maintenues'} : ${keyLabel(chords)}`
      // La pastille d'abord : tant que la fenêtre d'Hector est devant, c'est elle qui serait lue.
      if (c.access.hasAny(sessionId)) await c.pillOn(sessionId, label, { signal })
      const fg = (await c.host.request('foreground', {}, { signal })).window
      const denied = c.access.check(sessionId, action, fg)
      if (denied) throw new Error(denied)
      // La touche Windows agit sur le bureau (menu Démarrer, raccourcis système) : l'Explorateur doit être autorisé.
      if (chords && chords.some((ch) => ch.includes('win'))) {
        const shell = c.access.check(sessionId, action, { exe: 'explorer.exe', title: 'Windows shell (Explorer)' })
        if (shell) throw new Error(`The Windows key acts on the Windows shell: ${shell}`)
      }
      let steps
      if (action === 'type') steps = [{ text: input.text }]
      else if (action === 'key') steps = c.keySteps(chords, Math.max(1, Math.min(100, Number(input.repeat) || 1)))
      else steps = c.holdSteps(chords[0], Number(input.duration) || 1)
      await c.input(steps, { signal, expect: fg?.id })
      const what = action === 'type' ? `Typed ${input.text.length} characters` : action === 'key' ? `Pressed ${input.text}${Number(input.repeat) > 1 ? ` ×${input.repeat}` : ''}` : `Held ${input.text} for ${Number(input.duration) || 1} s`
      return afterInput(c, ctx, [`${what} in ${windowLine(fg, sessionId)}.`], { action, keys: action === 'type' ? null : keyLabel(chords), text: action === 'type' ? clip(input.text, 200) : null })
    }

    if (action === 'set_value') {
      if (!input.ref) throw new Error('set_value needs ref (an editable element from ComputerReadScreen) and text.')
      if (typeof input.text !== 'string') throw new Error('text is required for set_value.')
      const t = await targetPoint(c, input, ctx)
      const denied = c.access.check(sessionId, action, t.window)
      if (denied) throw new Error(denied)
      await c.pillOn(sessionId, `Saisie dans « ${clip(t.name || input.ref, 40)} »`, { signal })
      await c.host.request('element', { ref: String(input.ref), do: 'set_value', value: input.text }, { signal })
      return afterInput(c, ctx, [`Set the value of ${input.ref}${t.name ? ` (${q(clip(t.name, 60))})` : ''} to ${q(clip(input.text, 80))}.`], { action, ref: input.ref, name: t.name, text: clip(input.text, 200) })
    }

    if (action === 'left_click_drag') {
      const from = coordinateOf(input.start_coordinate)
      if (!from) throw new Error('start_coordinate [x, y] is required for left_click_drag.')
      const start = c.toPhysical(sessionId, from)
      const end = await targetPoint(c, input, ctx)
      const w = (await c.host.request('window_at', { x: start.x, y: start.y }, { signal })).window
      const denied = c.access.check(sessionId, action, w)
      if (denied) throw new Error(denied)
      await c.pillOn(sessionId, 'Glisser', { signal })
      await c.avoidPill(sessionId, start.x, start.y, { signal })
      await c.avoidPill(sessionId, end.point.x, end.point.y, { signal })
      await c.input(c.dragSteps(start, end.point), { signal })
      return afterInput(c, ctx, [`Dragged from [${from.join(', ')}] to ${end.coordinate ? `[${end.coordinate.join(', ')}]` : input.ref} in ${windowLine(w, sessionId)}.`], { action, from, to: end.coordinate })
    }

    // Clics, survol, défilement : un point (coordonnée ou ref).
    const t = await targetPoint(c, input, ctx)
    const denied = c.access.check(sessionId, action, t.window)
    if (denied) throw new Error(denied)
    const where = `${t.coordinate ? `[${t.coordinate.join(', ')}]` : `${input.ref}`}${t.name ? ` (${q(clip(t.name, 60))})` : ''}`
    if (CLICKS.has(action)) {
      const modifiers = input.modifiers ? c.parseChord(input.modifiers) : []
      await c.pillOn(sessionId, `${CLICK_LABELS[action]}${t.name ? ` sur « ${clip(t.name, 40)} »` : ''}`, { signal })
      await c.avoidPill(sessionId, t.point.x, t.point.y, { signal })
      await c.input(c.clickSteps(action, t.point, modifiers), { signal })
      return afterInput(c, ctx, [`${action.replace('_', ' ')} at ${where}${modifiers.length ? ` with ${modifiers.join('+')}` : ''} in ${windowLine(t.window, sessionId)}.`], { action, coordinate: t.coordinate, ref: input.ref || null, name: t.name, window: t.window && { title: t.window.title, exe: t.window.exe } })
    }
    if (action === 'mouse_move') {
      await c.pillOn(sessionId, 'Survol', { signal })
      await c.avoidPill(sessionId, t.point.x, t.point.y, { signal })
      await c.input([{ move: [t.point.x, t.point.y] }], { signal })
      return afterInput(c, ctx, [`Moved the pointer to ${where}.`], { action, coordinate: t.coordinate, ref: input.ref || null })
    }
    if (action === 'scroll') {
      const direction = input.scroll_direction || 'down'
      const amount = Number(input.scroll_amount) || 3
      await c.pillOn(sessionId, 'Défilement', { signal })
      await c.avoidPill(sessionId, t.point.x, t.point.y, { signal })
      await c.input(c.scrollSteps(t.point, direction, amount), { signal })
      return afterInput(c, ctx, [`Scrolled ${direction} ${amount} notches at ${where} in ${windowLine(t.window, sessionId)}.`], { action, direction, amount, coordinate: t.coordinate })
    }
    throw new Error(`Unhandled action "${action}".`)
  },
}

const tools = [ComputerAccess, ComputerApps, ComputerReadScreen, ComputerAction]

module.exports = { tools, ComputerAccess, ComputerApps, ComputerReadScreen, ComputerAction, resolveApp, formatTree, coordinateOf, enabled }
