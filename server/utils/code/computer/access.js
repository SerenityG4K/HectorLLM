'use strict'

// Accès par appli du contrôle de l'ordinateur (docs/contrat-ordinateur.md §2) : décision de
// l'utilisateur (18 déc. 2026), comme le computer use de Claude. Le modèle demande les applis dont
// il a besoin, l'utilisateur valide une carte ; chaque action vérifie que l'appli visée est
// autorisée à un niveau qui la permet.
//   - read  : navigateurs (visibles dans les captures ; le web passe par le navigateur intégré) ;
//   - click : terminaux et éditeurs de code (clic gauche et défilement ; les commandes passent
//             par Bash, PowerShell ou le terminal intégré) ;
//   - full  : le reste.
// Accès par session, en mémoire : perdus au redémarrage d'Hector ou à la suppression de la session.

const BROWSERS = new Set([
  'chrome.exe', 'msedge.exe', 'firefox.exe', 'brave.exe', 'opera.exe', 'opera_gx.exe', 'vivaldi.exe',
  'arc.exe', 'iexplore.exe', 'chromium.exe', 'librewolf.exe', 'waterfox.exe', 'thorium.exe', 'zen.exe',
  'floorp.exe', 'yandex.exe', 'browser.exe', 'msedgewebview2.exe',
])

const CLICK_ONLY = new Set([
  // Terminaux
  'windowsterminal.exe', 'wt.exe', 'openconsole.exe', 'conhost.exe', 'cmd.exe', 'powershell.exe', 'pwsh.exe',
  'powershell_ise.exe', 'mintty.exe', 'bash.exe', 'wsl.exe', 'wslhost.exe', 'wezterm-gui.exe', 'alacritty.exe',
  'hyper.exe', 'tabby.exe', 'warp.exe', 'kitty.exe', 'putty.exe', 'kitty_portable.exe', 'mobaxterm.exe', 'cmder.exe',
  'conemu64.exe', 'conemu.exe', 'fluent terminal.exe',
  // Éditeurs de code et environnements de développement
  'code.exe', 'code - insiders.exe', 'cursor.exe', 'windsurf.exe', 'zed.exe', 'devenv.exe', 'idea64.exe',
  'idea.exe', 'pycharm64.exe', 'webstorm64.exe', 'clion64.exe', 'rider64.exe', 'goland64.exe', 'phpstorm64.exe',
  'rubymine64.exe', 'datagrip64.exe', 'rustrover64.exe', 'studio64.exe', 'fleet.exe', 'sublime_text.exe',
  'notepad++.exe', 'atom.exe', 'eclipse.exe', 'nvim-qt.exe', 'gvim.exe', 'emacs.exe', 'positron.exe',
])

// Jamais accordable : Hector lui-même.
const NEVER = new Set(['hectorllm.exe'])

const TIERS = {
  read: { label: 'Lecture seule — navigateur', model: 'read: visible in screenshots and readable with ComputerReadScreen; no clicks or typing (use the built-in browser, Browser*, for the web)' },
  click: { label: 'Clic seulement — terminal ou éditeur', model: 'click: left click and scroll only; no typing, keys, right click or drag (run commands with Bash, PowerShell or the integrated terminal)' },
  full: { label: 'Contrôle complet', model: 'full: clicks, typing and keys' },
}

/** Nom de fichier d'exécutable en minuscules (« C:\\…\\Code.exe » → « code.exe »). */
function exeOf(value) {
  const s = String(value || '').trim().toLowerCase()
  if (!s) return ''
  const base = s.split(/[\\/]/).pop()
  return base.endsWith('.exe') ? base : `${base}.exe`
}

/** Niveau d'une appli d'après son exécutable ; null = jamais accordable. */
function tierOf(exe) {
  const e = exeOf(exe)
  if (!e || NEVER.has(e)) return null
  if (BROWSERS.has(e)) return 'read'
  if (CLICK_ONLY.has(e)) return 'click'
  return 'full'
}

// Ce que chaque action exige : 'any' = une appli autorisée, à n'importe quel niveau.
const NEEDS = {
  screenshot: 'session', zoom: 'session', cursor_position: 'session', wait: 'none', read_clipboard: 'session',
  write_clipboard: 'session', read_tree: 'any',
  // Survoler ne modifie rien : permis sur toute appli autorisée, même en lecture seule.
  mouse_move: 'any',
  left_click: 'click', scroll: 'click',
  right_click: 'full', middle_click: 'full', double_click: 'full', triple_click: 'full', left_click_drag: 'full',
  type: 'full', key: 'full', hold_key: 'full', set_value: 'full', open: 'any', focus: 'any',
}
const RANK = { read: 1, click: 2, full: 3 }
const NEED_RANK = { any: 1, click: 2, full: 3 }

// sessionId → Map(exe → { exe, name, tier })
const grants = new Map()

function grantsOf(sessionId) {
  let m = grants.get(sessionId)
  if (!m) { m = new Map(); grants.set(sessionId, m) }
  return m
}

function list(sessionId) {
  return [...(grants.get(sessionId)?.values() || [])]
}

function hasAny(sessionId) {
  return (grants.get(sessionId)?.size || 0) > 0
}

function grant(sessionId, apps) {
  const m = grantsOf(sessionId)
  for (const a of apps) {
    const exe = exeOf(a.exe)
    const tier = tierOf(exe)
    if (!tier) continue
    m.set(exe, { exe, name: a.name || exe, tier })
  }
  return list(sessionId)
}

function forget(sessionId) {
  grants.delete(sessionId)
}

/** Accès accordé pour cet exe dans la session (null sinon). */
function lookup(sessionId, exe) {
  return grants.get(sessionId)?.get(exeOf(exe)) || null
}

/**
 * Vérifie qu'une action peut viser `window` (fenêtre sous le point ou au premier plan).
 * Rend null si permis, sinon un message (anglais, actionnable) pour le modèle.
 */
function check(sessionId, action, window) {
  const need = NEEDS[action] || 'full'
  if (need === 'none') return null
  if (need === 'session') return hasAny(sessionId) ? null : 'No app has been granted in this session. Request access first with ComputerAccess {"apps": ["<app name>"]}.'
  const exe = exeOf(window?.exe || window?.path)
  const name = window?.title ? `"${String(window.title).slice(0, 80)}" (${exe || 'unknown app'})` : (exe || 'this window')
  if (!exe) return `Cannot tell which app owns ${name}: ${action} is refused. Take a screenshot to see what is there.`
  if (NEVER.has(exe)) return `${name} is the Hector window itself: it cannot be controlled.`
  const g = lookup(sessionId, exe)
  if (!g) return `${name} has not been granted. Request access with ComputerAccess {"apps": ["${exe.replace(/\.exe$/, '')}"]}, or act on a granted app.`
  if (RANK[g.tier] >= NEED_RANK[need]) return null
  if (g.tier === 'read') return `${g.name} is granted read-only (browser): ${action} is not allowed. Use the built-in browser (BrowserNavigate, BrowserAction) to act on web pages.`
  return `${g.name} is granted click-only (terminal or code editor): ${action} is not allowed, only left click and scroll. Run commands with Bash, PowerShell or the integrated terminal, and edit files with Edit/Write.`
}

module.exports = { exeOf, tierOf, check, grant, list, hasAny, lookup, forget, TIERS, NEEDS }
