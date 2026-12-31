'use strict'

// Gestionnaire du terminal intégré d'Hector Code (docs/contrat-terminal.md §0–§2). Le serveur
// fait foi : un shell par onglet (node-pty, ConPTY sous Windows) vit dans le processus du
// serveur ; chaque onglet a un émulateur sans fenêtre (@xterm/headless) qui reçoit tout ce que
// le shell écrit. Il sert :
//   - au modèle (TerminalRead, TerminalRun : texte de l'écran et de l'historique, marqueurs) ;
//   - d'instantané à un client qui se (re)connecte (@xterm/addon-serialize, comme le « pty
//     host » de VS Code) ;
//   - à répondre aux requêtes du terminal (DA, DSR…) : le client ne répond jamais.
// Les clients suivent un flux SSE (plusieurs abonnés possibles) : hello, snapshot de chaque
// onglet, puis output (regroupés ~8 ms), created, updated, exited, closed, clear, show, activity,
// et un nouveau snapshot de l'onglet après un redimensionnement (l'écran du serveur fait foi).
//
// Fermeture d'un onglet : arbre de processus tué (taskkill /T /F sous Windows, un « npm run
// dev » lancé dans l'onglet meurt aussi), puis fermeture du pseudo-terminal. Sous Windows le
// ConPTY fourni par node-pty (useConptyDll) est utilisé : sa fermeture ne lance pas l'agent
// conpty_console_list_agent de node-pty (« AttachConsole failed » dans le journal) ; les
// ressources que node-pty laisse ouvertes après la sortie du shell (fil de lecture, sockets)
// sont libérées ici.

const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { EventEmitter } = require('node:events')
const { execFile, spawnSync } = require('node:child_process')
const shells = require('./shells')
const keys = require('./keys')

const isWin = process.platform === 'win32'
const MAX_TABS = 20
const PING_MS = 15000
const FLUSH_MS = 8
const FLUSH_CHARS = 64 * 1024
// Délai entre le dernier redimensionnement d'un onglet et son nouvel instantané.
const REFRESH_MS = 150
// Données en attente sur un flux SSE au-delà desquelles le flux est fermé (client trop lent :
// il se reconnecte et repart d'un instantané).
const MAX_BACKLOG = 16 * 1024 * 1024
const COLS = [10, 500]
const ROWS = [4, 200]
const DEFAULT_COLS = 120
const DEFAULT_ROWS = 30
const SCROLLBACK = [500, 50000]
const DEFAULT_SCROLLBACK = 5000
const MAX_TITLE = 100
const MAX_INPUT = 1024 * 1024

const sleep = (ms) => new Promise((r) => { const t = setTimeout(r, ms); t.unref?.() })

class TerminalError extends Error {
  constructor(message, status = 400) {
    super(message)
    this.status = status
  }
}

// --- Dépendances (facultatives) ---------------------------------------------------------------

let deps = null

/** node-pty, @xterm/headless et @xterm/addon-serialize ; { error } si l'un manque ou est cassé. */
function loadDeps() {
  if (deps) return deps
  try {
    const pty = require('node-pty')
    // Module natif chargé tout de suite : un binaire absent ou incompatible se voit ici.
    require('node-pty/lib/utils').loadNativeModule(isWin ? 'conpty' : 'pty')
    const { Terminal } = require('@xterm/headless')
    const { SerializeAddon } = require('@xterm/addon-serialize')
    deps = { pty, Terminal, SerializeAddon, error: null }
  } catch (err) {
    const detail = String(err.message).split('\n')[0].slice(0, 300)
    deps = {
      error: /xterm/.test(detail)
        ? `Les modules @xterm/headless et @xterm/addon-serialize n’ont pas pu être chargés (${detail}). Réinstallez les dépendances du serveur (npm install).`
        : `Le module node-pty n’a pas pu être chargé (${detail}). Réinstallez les dépendances du serveur (npm install) ; sur cette plateforme, node-pty peut demander les outils de compilation.`,
    }
  }
  return deps
}

function settingsCode(settings) {
  if (settings && typeof settings === 'object' && settings.code) return settings.code
  try { return require('../../../models/setting').loadSettings().code || {} } catch { return {} }
}

function clampInt(v, [min, max], dflt) {
  const n = Number(v)
  if (!Number.isFinite(n)) return dflt
  return Math.min(max, Math.max(min, Math.round(n)))
}

function isDir(p) {
  try { return fs.statSync(p).isDirectory() } catch { return false }
}

/** Dossier de départ : `cwd` s'il existe, sinon le dossier personnel. */
function startDir(cwd) {
  if (typeof cwd === 'string' && cwd.trim() && !/[\0\r\n]/.test(cwd)) {
    const p = path.resolve(cwd.trim())
    if (isDir(p)) return p
  }
  return os.homedir()
}

/** Ligne d'OSC 633;E : \xHH décodés (format de VS Code), nonce éventuel retiré. */
function unescapeLine(value) {
  const raw = String(value).split(';')[0]
  return raw.replace(/\\x([0-9a-fA-F]{2})/g, (_, h) => String.fromCharCode(parseInt(h, 16))).replace(/\\\\/g, '\\')
}

/** Chemin d'un OSC 7 (file://hôte/chemin, ou chemin brut de cmd) ; null si illisible. */
function cwdFromOsc(data) {
  let p = String(data || '').trim()
  if (!p) return null
  if (/^file:\/\//i.test(p)) {
    const m = /^file:\/\/[^/]*(\/.*)$/i.exec(p)
    if (!m) return null
    p = m[1]
    try { p = decodeURIComponent(p) } catch { /* chemin brut */ }
    if (isWin) {
      if (/^\/[A-Za-z]:/.test(p)) p = p.slice(1)
      else if (/^\/[A-Za-z](\/|$)/.test(p)) p = `${p[1].toUpperCase()}:${p.slice(2) || '/'}` // /c/x (msys)
      else return null
    }
  }
  if (isWin && !/^[A-Za-z]:/.test(p) && !/^\\\\/.test(p)) return null
  return path.normalize(p)
}

// --- Texte de l'émulateur -------------------------------------------------------------------

/**
 * Lignes de texte des rangées [start, end) d'un tampon xterm (rangées repliées jointes,
 * espaces de fin retirés), plus le début de la rangée `end` jusqu'à la colonne `endX`.
 */
function bufferLines(buf, start, end, endX = 0) {
  const out = []
  const push = (line, text) => {
    if (line.isWrapped && out.length) out[out.length - 1] += text
    else out.push(text)
  }
  const s = Math.max(0, start)
  const e = Math.min(end, buf.length)
  for (let y = s; y < e; y++) {
    const line = buf.getLine(y)
    if (!line) continue
    const next = buf.getLine(y + 1)
    // Rangée suivie d'une rangée repliée : ses espaces de fin font partie de la ligne.
    push(line, line.translateToString(!(next && next.isWrapped && y + 1 < e)))
  }
  if (endX > 0 && end < buf.length && end >= s) {
    const line = buf.getLine(end)
    if (line) push(line, line.translateToString(true, 0, endX))
  }
  return out.map((l) => l.replace(/\s+$/, ''))
}

function trimBlank(lines) {
  let a = 0
  let b = lines.length
  while (a < b && !lines[a].trim()) a++
  while (b > a && !lines[b - 1].trim()) b--
  return lines.slice(a, b)
}

// --- Onglet ---------------------------------------------------------------------------------

class Tab {
  constructor(mgr, { id, shell, cwd, sessionId, by, cols, rows, title, scrollback, launchOptions }) {
    const D = loadDeps()
    this.mgr = mgr
    this.launchOptions = launchOptions || {}
    this.id = id
    this.shell = shell
    this.startCwd = cwd
    this.cwd = cwd
    this.sessionId = sessionId || null
    this.by = by === 'model' ? 'model' : 'user'
    this.cols = cols
    this.rows = rows
    this.customTitle = !!title
    this.title = title || ''
    this.createdAt = Date.now()
    this.lastUsedAt = this.createdAt
    this.scrollback = scrollback
    this.events = new EventEmitter()
    this.events.setMaxListeners(0)
    this.modelActive = 0
    this.resetShellState()

    // Flux de sortie : décalage (caractères) de tout ce qui a été écrit dans l'émulateur.
    this.written = 0
    this.batch = ''
    this.batchStart = 0
    this.flushTimer = null

    const winBuild = isWin ? Number((/(\d+)\.(\d+)\.(\d+)/.exec(os.release()) || [])[3]) || 0 : 0
    this.term = new D.Terminal({
      cols, rows, scrollback, allowProposedApi: true,
      ...(isWin ? { windowsPty: { backend: 'conpty', buildNumber: winBuild } } : {}),
    })
    this.serializer = new D.SerializeAddon()
    this.term.loadAddon(this.serializer)
    this.term.parser.registerOscHandler(133, (data) => { this.onMark(data); return true })
    this.term.parser.registerOscHandler(633, (data) => { this.onVsc(data); return true })
    this.term.parser.registerOscHandler(7, (data) => { this.onCwd(data); return true })
    // Réponses du terminal (DA, DSR, modes…) renvoyées au shell. Rien d'autre : l'émulateur sans
    // fenêtre n'a ni clavier ni focus (les rapports de focus viennent du client).
    this.term.onData((data) => {
      if (this.status !== 'running' || !this.pty) return
      if (!/^\x1b[[\]P_^]/.test(data) || /^\x1b\[[IO]$/.test(data)) return
      try { this.pty.write(data) } catch { /* shell arrêté */ }
    })
  }

  resetShellState() {
    this.pty = null
    this.pid = null
    this.status = 'running'
    this.exitCode = null
    this.busy = false
    this.command = null
    this.lastExitCode = null
    this.integration = false
    this.expectIntegration = false
    this.pendingLine = null
    this.inCommand = false
    this.awaitingRun = false
    this.promptText = null
    this.bSeq = 0
    this.cSeq = 0
    this.dSeq = 0
    this.cMarker = null
    this.dInfo = null
    this.outputSeq = 0
    this.lastOutputAt = 0
    this.killed = false
    this.useDll = false
  }

  toJSON() {
    return {
      id: this.id,
      title: this.title,
      shell: this.shell.id,
      cwd: this.cwd,
      startCwd: this.startCwd,
      sessionId: this.sessionId,
      by: this.by,
      pid: this.pid,
      cols: this.cols,
      rows: this.rows,
      status: this.status,
      exitCode: this.exitCode,
      busy: this.busy,
      command: this.command,
      lastExitCode: this.lastExitCode,
      integration: this.integration,
      createdAt: this.createdAt,
    }
  }

  get running() {
    return this.status === 'running' && !!this.pty
  }

  // --- Shell ---

  start() {
    const D = loadDeps()
    const L = shells.launch(this.shell, this.launchOptions)
    const opts = { name: 'xterm-256color', cols: this.cols, rows: this.rows, cwd: this.startCwd, env: L.env }
    if (isWin) opts.useConptyDll = true
    let p
    try {
      p = D.pty.spawn(L.file, L.args, opts)
    } catch (err) {
      if (!opts.useConptyDll) throw err
      // ConPTY fourni par node-pty indisponible : celui du système.
      opts.useConptyDll = false
      p = D.pty.spawn(L.file, L.args, opts)
    }
    this.pty = p
    this.useDll = !!opts.useConptyDll
    this.pid = p.pid
    this.status = 'running'
    this.expectIntegration = L.integration
    p.onData((data) => this.onPtyData(data, p))
    p.onExit((e) => this.onPtyExit(e?.exitCode, p))
    this.mgr.installExitHook()
  }

  onPtyData(data, p) {
    if (p !== this.pty) return
    this.term.write(data)
    this.queueOutput(data)
    this.outputSeq++
    this.lastOutputAt = Date.now()
    this.events.emit('output')
  }

  onPtyExit(code, p) {
    if (p !== this.pty) return
    this.flush()
    const wasKilled = this.killed
    this.status = 'exited'
    this.exitCode = Number.isInteger(code) ? code : null
    this.busy = false
    this.inCommand = false
    this.awaitingRun = false
    this.releasePty(p, { closeConsole: !wasKilled })
    this.events.emit('exit')
    if (this.mgr.tabs.get(this.id) === this) {
      this.mgr.broadcast({ type: 'exited', id: this.id, exitCode: this.exitCode })
      this.mgr.updated(this)
    }
  }

  /**
   * Libère ce que node-pty garde après la sortie du shell sous Windows : pseudo-console (si le
   * shell est sorti de lui-même), fil de lecture et sockets — sans quoi le processus du serveur
   * garde des ressources par onglet fermé.
   */
  releasePty(p, { closeConsole = false } = {}) {
    if (!isWin || !p) return
    if (closeConsole && this.useDll) closePseudoConsole(p)
    const agent = p._agent
    try { agent?._conoutSocketWorker?.dispose() } catch { /* déjà libéré */ }
    try { agent?._inSocket?.destroy() } catch { /* déjà libéré */ }
    try { agent?._outSocket?.destroy() } catch { /* déjà libéré */ }
  }

  /** Tue l'arbre de processus du shell et attend sa sortie (≤ 5 s). */
  async kill() {
    const p = this.pty
    if (!p || this.status !== 'running') return
    this.killed = true
    const exited = new Promise((resolve) => {
      if (this.status !== 'running') return resolve()
      this.events.once('exit', resolve)
    })
    if (isWin) {
      await inTurn(async () => {
        if (this.status !== 'running') return
        await new Promise((resolve) => {
          execFile(taskkillPath(), ['/PID', String(p.pid), '/T', '/F'], { windowsHide: true, timeout: 10000 }, () => resolve())
        })
        // Code de sortie connu : le fil de node-pty n'a plus rien à écrire dans sa liste.
        for (let i = 0; i < 200 && p._agent && p._agent.exitCode === undefined; i++) await sleep(10)
        // Pseudo-console fermée (ConPTY de node-pty seulement : celui du système lance un agent
        // qui échoue bruyamment sur un shell déjà tué, et se ferme seul avec ses processus).
        if (this.useDll) closePseudoConsole(p)
      })
    } else {
      try { p.kill('SIGHUP') } catch { /* déjà terminé */ }
      setTimeout(() => {
        if (this.pty !== p || this.status !== 'running') return
        try { process.kill(-p.pid, 'SIGKILL') } catch { /* groupe absent */ }
        try { p.kill('SIGKILL') } catch { /* déjà terminé */ }
      }, 1000).unref?.()
    }
    await Promise.race([exited, sleep(5000)])
    if (this.status === 'running' && this.pty === p) {
      // Aucune sortie signalée : l'onglet est considéré comme arrêté.
      this.onPtyExit(null, p)
    }
  }

  /** Arrêt brutal et synchrone (sortie du processus du serveur). */
  killSync() {
    const p = this.pty
    if (!p || this.status !== 'running') return
    if (isWin) {
      try { spawnSync(taskkillPath(), ['/PID', String(p.pid), '/T', '/F'], { windowsHide: true, timeout: 5000, stdio: 'ignore' }) } catch { /* ignoré */ }
    } else {
      try { process.kill(-p.pid, 'SIGKILL') } catch { /* groupe absent */ }
      try { p.kill('SIGKILL') } catch { /* déjà terminé */ }
    }
  }

  write(data) {
    if (!this.running) throw new TerminalError('Le shell de cet onglet s’est arrêté : relancez-le ou fermez l’onglet.', 409)
    this.pty.write(data)
  }

  resize(cols, rows) {
    this.cols = cols
    this.rows = rows
    if (this.running) { try { this.pty.resize(cols, rows) } catch { /* shell en train de sortir */ } }
    this.term.resize(cols, rows)
  }

  /** L'émulateur a analysé tout ce qui lui a été écrit. */
  sync() {
    if (this.disposed) return Promise.resolve()
    return new Promise((resolve) => {
      try { this.term.write('', resolve) } catch { resolve() }
    })
  }

  // --- Flux de sortie ---

  queueOutput(data) {
    this.batch += data
    this.written += data.length
    if (this.batch.length >= FLUSH_CHARS) this.flush()
    else if (!this.flushTimer) {
      this.flushTimer = setTimeout(() => this.flush(), FLUSH_MS)
    }
  }

  flush() {
    if (this.flushTimer) clearTimeout(this.flushTimer)
    this.flushTimer = null
    if (!this.batch) return
    const data = this.batch
    const start = this.batchStart
    const end = this.written
    this.batch = ''
    this.batchStart = end
    this.mgr.deliverOutput(this, data, start, end)
  }

  // --- Intégration shell ---

  markChanged() {
    if (this.updateTimer) return
    this.updateTimer = setImmediate(() => {
      this.updateTimer = null
      if (this.mgr.tabs.get(this.id) === this) this.mgr.updated(this)
    })
  }

  cursorLine() {
    const buf = this.term.buffer.active
    return buf.baseY + buf.cursorY
  }

  onMark(data) {
    const [kind, arg] = String(data).split(';')
    if (!this.integration) {
      this.integration = true
      this.markChanged()
    }
    const buf = this.term.buffer.active
    switch (kind) {
      case 'A':
        break
      case 'B':
        this.promptText = this.textBeforeCursor()
        this.bSeq++
        this.events.emit('prompt')
        break
      case 'C': {
        this.inCommand = true
        this.cSeq++
        try { this.cMarker?.dispose() } catch { /* déjà libéré */ }
        this.cMarker = this.term.registerMarker(0) || null
        this.promptText = null
        const line = this.pendingLine
        this.pendingLine = null
        if (line && line.trim()) this.command = line.trim()
        this.busy = true
        this.markChanged()
        this.events.emit('start')
        break
      }
      case 'D': {
        const code = arg !== undefined && arg !== '' && Number.isFinite(Number(arg)) ? Number(arg) : null
        // Code retenu pour une commande lancée (133;C) ou envoyée par TerminalRun ; une ligne
        // vide (bash renvoie alors l'ancien $?) ne change rien.
        if (this.inCommand || this.awaitingRun) this.lastExitCode = code
        this.inCommand = false
        this.awaitingRun = false
        this.busy = false
        try { this.dInfo?.marker?.dispose() } catch { /* déjà libéré */ }
        this.dInfo = { marker: this.term.registerMarker(0) || null, x: buf.cursorX, code }
        this.dSeq++
        this.markChanged()
        this.events.emit('end')
        break
      }
      default:
        break
    }
  }

  onVsc(data) {
    const s = String(data)
    if (s.startsWith('E;')) this.pendingLine = unescapeLine(s.slice(2))
  }

  onCwd(data) {
    const p = cwdFromOsc(data)
    if (p && p !== this.cwd) {
      this.cwd = p
      this.markChanged()
    }
  }

  // --- Lecture et attente (outils du modèle) ---

  /** Texte de l'écran et de l'historique : { lines, total, truncated } (dernières `max` lignes). */
  readText(max = 200) {
    if (this.disposed) return { lines: [], total: 0, truncated: false }
    const buf = this.term.buffer.active
    const all = trimBlank(bufferLines(buf, 0, buf.length))
    const n = Math.max(1, max)
    return { lines: all.slice(-n), total: all.length, truncated: all.length > n }
  }

  /**
   * Écran visible (pour les programmes plein écran et les invites interactives) :
   * rangées de l'écran (espaces de fin retirés, rangées vides du bas retirées sous le curseur),
   * curseur (1-based, caché ou non), écran alternatif ou non, et passages surlignés (vidéo
   * inverse ou fond coloré qui diffère du fond dominant de l'écran : choix d'un menu, ligne
   * sélectionnée, barre d'état…).
   * `fromLine` (ligne absolue du tampon) : passages surlignés relevés à partir de cette
   * ligne seulement (sortie de la commande en cours, pas l'écran d'une exécution précédente).
   * @returns {{ rows: string[], cols: number, height: number, alternate: boolean,
   *   cursor: { row: number, col: number, hidden: boolean, text: string },
   *   highlights: Array<{ row: number, text: string }>, moreHighlights: number }}
   */
  screen({ maxHighlights = 12, fromLine = 0 } = {}) {
    const buf = this.term.buffer.active
    const top = buf.baseY
    const height = this.term.rows
    const cols = this.term.cols
    const rows = []
    const keys = []
    const counts = new Map()
    const cell = buf.getNullCell()
    for (let y = 0; y < height; y++) {
      const line = buf.getLine(top + y)
      rows.push(line ? line.translateToString(true) : '')
      const rowKeys = []
      for (let x = 0; x < cols; x++) {
        const c = line?.getCell(x, cell)
        if (!c) { rowKeys.push({ key: 'default', ch: ' ' }); continue }
        if (c.getWidth() === 0) continue
        let key
        if (c.isInverse()) key = c.isFgDefault() ? 'inverse' : `c${c.getFgColorMode()}:${c.getFgColor()}`
        else key = c.isBgDefault() ? 'default' : `c${c.getBgColorMode()}:${c.getBgColor()}`
        rowKeys.push({ key, ch: c.getChars() || ' ' })
        counts.set(key, (counts.get(key) || 0) + 1)
      }
      keys.push(rowKeys)
    }
    // Fond dominant : le plus fréquent (un programme peut peindre tout l'écran d'une couleur).
    let dominant = 'default'
    let best = -1
    for (const [k, n] of counts) if (n > best) { best = n; dominant = k }
    const highlights = []
    let more = 0
    keys.forEach((rowKeys, y) => {
      if (top + y < fromLine) return
      let run = null
      const close = () => {
        if (!run) return
        const text = run.text.replace(/\s+/g, ' ').trim()
        if (highlights.length < maxHighlights) highlights.push({ row: y + 1, text })
        else more++
        run = null
      }
      for (const { key, ch } of rowKeys) {
        if (key === dominant) { close(); continue }
        if (run && run.key !== key) close()
        if (!run) run = { key, text: '' }
        run.text += ch
      }
      close()
    })
    const cy = buf.cursorY
    const cx = buf.cursorX
    const hidden = this.cursorHidden()
    // Rangées vides du bas retirées (jamais celle du curseur ni au-dessus).
    let last = rows.length
    while (last > cy + 1 && !rows[last - 1].trim()) last--
    return {
      rows: rows.slice(0, last),
      cols,
      height,
      alternate: buf.type === 'alternate',
      cursor: { row: cy + 1, col: cx + 1, hidden, text: rows[cy] || '' },
      highlights,
      moreHighlights: more,
    }
  }

  /** Curseur caché par le programme (DECTCEM) : menus, programmes plein écran. */
  cursorHidden() {
    // Pas d'accès public dans @xterm/headless : service interne, lu prudemment.
    try { return !!this.term._core?.coreService?.isCursorHidden } catch { return false }
  }

  /**
   * Programme qui semble attendre l'utilisateur : commande en cours, et plus rien d'écrit
   * depuis `quietMs` sur un écran alternatif ou avec le curseur caché (TUI, menu), ou depuis
   * `promptQuietMs` après une invite laissée sans retour à la ligne (« Quel est ton prénom ? »,
   * essais Qwen4, n° 39).
   */
  waitingForInput(quietMs = 1200, promptQuietMs = 1000) {
    if (!this.running || !(this.busy || this.awaitingRun)) return false
    const quiet = Date.now() - this.lastOutputAt
    if (this.term.buffer.active.type === 'alternate' || this.cursorHidden()) return quiet >= quietMs
    // Une sortie qui finit par un retour à la ligne laisse le curseur sur une ligne vide : seul
    // un texte laissé sans retour à la ligne (une invite) est retenu.
    return quiet >= promptQuietMs && this.promptAtCursor()
  }

  /**
   * Le curseur attend après une invite : texte sur sa ligne, qui finit comme une question
   * ou une invite (« ? », « : », « > », « ] », « ) », « $ », « # »…), sans retour à la ligne.
   */
  promptAtCursor() {
    const buf = this.term.buffer.active
    const line = buf.getLine(buf.baseY + buf.cursorY)
    const before = line ? line.translateToString(true, 0, buf.cursorX) : ''
    return /\S/.test(before) && /[?:>»\])$#%]\s*$/.test(before)
  }

  /** Modes du terminal qui changent l'encodage des touches (DECCKM). */
  inputModes() {
    return { applicationCursor: !!this.term.modes?.applicationCursorKeysMode }
  }

  /**
   * Tape une suite d'étapes (keys.parseSequence) une à une, comme au clavier : chaque touche
   * part seule (un Échap suivi d'un caractère dans la même écriture serait lu Alt+caractère),
   * encodée selon les modes du moment (un programme lancé par la suite peut passer en mode
   * curseur application).
   */
  async sendSteps(steps, signal) {
    for (const st of steps) {
      if (signal?.aborted) return false
      if (!this.running) throw new TerminalError('Le shell de cet onglet s’est arrêté : relancez-le ou fermez l’onglet.', 409)
      if (st.type === 'text') {
        this.write(st.data)
        await sleep(20)
        continue
      }
      for (let i = 0; i < (st.repeat || 1); i++) {
        if (signal?.aborted || !this.running) return false
        await this.sync()
        const data = keys.encodeKey(st.k, this.inputModes())
        this.write(data)
        // Échap seul : le temps que le programme le lise seul (pas comme Alt+…).
        await sleep(data === '\x1b' ? 80 : 25)
      }
    }
    this.lastUsedAt = Date.now()
    return true
  }

  /** Attend la première invite du shell (intégration), ou une sortie stable sans intégration. */
  async waitReady({ timeoutMs = 20000, signal } = {}) {
    const deadline = Date.now() + timeoutMs
    if (this.expectIntegration) {
      while (this.running && this.bSeq === 0 && Date.now() < deadline && !signal?.aborted) {
        await this.waitEvent(['prompt', 'exit'], Math.min(500, deadline - Date.now()), signal)
      }
      return this.bSeq > 0
    }
    const quietBy = Math.min(deadline, Date.now() + 5000)
    while (this.running && Date.now() < quietBy && !signal?.aborted) {
      if (this.outputSeq > 0 && Date.now() - this.lastOutputAt > 400) break
      await sleep(100)
    }
    return false
  }

  /** Attend un des événements `names` (≤ ms) ; vrai si l'un est arrivé. */
  waitEvent(names, ms, signal) {
    return new Promise((resolve) => {
      let done = false
      const finish = (v) => {
        if (done) return
        done = true
        clearTimeout(timer)
        for (const n of names) this.events.off(n, on)
        signal?.removeEventListener?.('abort', onAbort)
        resolve(v)
      }
      const on = () => finish(true)
      const onAbort = () => finish(false)
      const timer = setTimeout(() => finish(false), Math.max(0, ms))
      for (const n of names) this.events.on(n, on)
      signal?.addEventListener?.('abort', onAbort, { once: true })
      if (signal?.aborted) finish(false)
    })
  }

  /**
   * Attend une nouvelle sortie (≤ ms) puis que la sortie se calme (300 ms) ; vrai si du texte
   * est arrivé.
   */
  async waitOutput(ms, signal) {
    const seq = this.outputSeq
    const deadline = Date.now() + ms
    if (!(await this.waitEvent(['output', 'exit'], ms, signal))) return this.outputSeq > seq
    while (Date.now() < deadline && !signal?.aborted && this.running) {
      const quiet = Date.now() - this.lastOutputAt
      if (quiet >= 300) break
      await this.waitEvent(['exit'], Math.min(300 - quiet, deadline - Date.now()), signal)
    }
    return this.outputSeq > seq
  }

  /**
   * Texte de la ligne logique du curseur (rangées repliées jointes), jusqu'au curseur. Comparé
   * au texte de l'invite plutôt que des positions : un redimensionnement replie les lignes.
   */
  textBeforeCursor() {
    const buf = this.term.buffer.active
    let y = buf.baseY + buf.cursorY
    let text = buf.getLine(y)?.translateToString(false, 0, buf.cursorX) ?? ''
    while (y > 0 && buf.getLine(y)?.isWrapped) {
      y--
      text = (buf.getLine(y)?.translateToString(false) ?? '') + text
    }
    return text
  }

  /** Texte saisi à l'invite (après la fin de l'invite) ; '' si rien ou inconnu. */
  typedAtPrompt() {
    if (this.promptText === null || this.busy) return ''
    if (this.term.buffer.active.type !== 'normal') return ''
    const now = this.textBeforeCursor()
    const prompt = this.promptText.replace(/\s+$/, '')
    if (now.replace(/\s+$/, '') === prompt) return ''
    // Curseur ailleurs que sur la ligne de l'invite (sortie d'une tâche de fond…) : inconnu.
    if (!now.startsWith(prompt)) return ''
    return now.slice(prompt.length).trim()
  }

  /**
   * Tape `command` puis Entrée et attend la fin de la commande (133;D) ou `timeoutMs`. Un
   * programme interactif qui attend l'utilisateur (écran alternatif ou curseur caché, sortie
   * calme : TUI, menu) rend la main tout de suite, toujours en cours.
   * @returns {{ status: 'done'|'running'|'error', exitCode, lines: string[], durationMs, waiting: boolean }}
   */
  async run(command, { timeoutMs = 10000, signal } = {}) {
    await this.sync()
    if (!this.running) throw new Error('The shell of this tab has stopped.')
    const buf = this.term.buffer.active
    const startC = this.cSeq
    const startD = this.dSeq
    const startSeq = this.outputSeq
    const sendMarker = this.term.registerMarker(0) || null
    const sendX = buf.cursorX
    const t0 = Date.now()
    this.awaitingRun = true
    this.lastUsedAt = t0
    this.command = command
    this.markChanged()
    this.write(`${command}\r`)
    const deadline = t0 + timeoutMs
    // Shell sans intégration : aucune fin de commande signalée, la sortie calmée en tient lieu.
    const noMarks = !this.expectIntegration && !this.integration
    let quiet = false
    let waiting = false
    while (this.dSeq === startD && this.running && Date.now() < deadline && !signal?.aborted) {
      if (noMarks && Date.now() - t0 > 500 && Date.now() - Math.max(t0, this.lastOutputAt) > 1000) { quiet = true; break }
      if (Date.now() - t0 > 800 && this.outputSeq > startSeq && this.waitingForInput()) { waiting = true; break }
      await this.waitEvent(['end', 'exit'], Math.min(250, deadline - Date.now()), signal)
    }
    await this.sync()
    if (this.disposed) {
      // Onglet fermé pendant la commande.
      return { status: 'error', exitCode: this.exitCode, lines: [], durationMs: Date.now() - t0, lost: false }
    }
    const ended = this.dSeq > startD
    const done = ended || (quiet && this.running)
    if (quiet && !ended) this.awaitingRun = false
    const status = done ? 'done' : this.running ? 'running' : 'error'
    const b = this.term.buffer.normal
    const alive = (m) => !!m && !m.isDisposed && m.line >= 0
    let start = 0
    // Début de la sortie sorti de l'historique (sortie plus longue que lui).
    let lost = false
    if (this.cSeq > startC) {
      if (alive(this.cMarker)) start = this.cMarker.line
      else lost = true
    } else if (alive(sendMarker)) {
      // Sans 133;C : sortie après l'invite et la commande tapée (repliée sur plusieurs rangées).
      start = sendMarker.line + Math.max(1, Math.ceil((sendX + command.length + 1) / Math.max(1, this.cols)))
    } else lost = true
    let lines
    if (ended && alive(this.dInfo?.marker) && this.dInfo.marker.line >= start) {
      lines = bufferLines(b, start, this.dInfo.marker.line, this.dInfo.x)
    } else {
      lines = bufferLines(b, start, b.baseY + b.cursorY + 1)
    }
    try { sendMarker?.dispose() } catch { /* déjà libéré */ }
    return {
      status,
      exitCode: ended ? this.dInfo?.code ?? null : status === 'error' ? this.exitCode : null,
      lines: trimBlank(lines),
      durationMs: Date.now() - t0,
      lost,
      waiting: waiting && status === 'running',
      // Première ligne (absolue) de la sortie de cette commande : les passages surlignés
      // d'avant (exécution précédente dans le même onglet) n'en font pas partie.
      startLine: start,
    }
  }
}

/**
 * Fermetures Windows l'une après l'autre. node-pty (1.1) garde ses consoles dans une liste sans
 * verrou, que le fil de chaque shell modifie en se terminant : deux shells tués ensemble, ou une
 * console fermée au même instant, corrompaient cette liste et arrêtaient Node (0xC0000005).
 */
let lastClosing = Promise.resolve()
function inTurn(close) {
  const turn = lastClosing.then(close)
  lastClosing = turn.catch(() => {})
  return turn
}

function taskkillPath() {
  return path.join(process.env.SystemRoot || process.env.windir || 'C:\\Windows', 'System32', 'taskkill.exe')
}

/**
 * Ferme la pseudo-console d'un pty Windows. `kill()` de node-pty attend la première sortie du
 * shell (file d'attente « ready ») : avant elle, l'agent est fermé directement.
 */
function closePseudoConsole(p) {
  try {
    if (p._isReady === false && p._agent) p._agent.kill()
    else p.kill()
  } catch { /* déjà fermée */ }
}

// --- Abonné SSE -------------------------------------------------------------------------------

class Subscriber {
  constructor(mgr, res) {
    this.mgr = mgr
    this.res = res
    this.closed = false
    // id d'onglet → { sent: décalage déjà remis, pending: instantané pas encore envoyé, queue }
    this.tabs = new Map()
  }

  send(event) {
    if (this.closed) return false
    const res = this.res
    if (res.writableEnded || res.destroyed) {
      this.mgr.detach(this)
      return false
    }
    try {
      res.write(`data: ${JSON.stringify(event)}\n\n`)
    } catch {
      this.mgr.detach(this)
      return false
    }
    if (res.writableLength > MAX_BACKLOG) {
      // Client trop lent : il se reconnectera et repartira d'un instantané.
      try { res.end() } catch { /* déjà fermé */ }
      this.mgr.detach(this)
      return false
    }
    return true
  }

  /** Événement d'un onglet qui suit l'ordre des sorties (mis de côté avant l'instantané). */
  tabEvent(id, event) {
    const st = this.tabs.get(id)
    if (st?.pending) st.queue.push(event)
    else this.send(event)
  }

  deliver(tab, data, start, end) {
    const st = this.tabs.get(tab.id)
    if (!st) return
    const from = Math.max(start, st.sent)
    if (from >= end) return
    st.sent = end
    const event = { type: 'output', id: tab.id, data: from === start ? data : data.slice(from - start) }
    if (st.pending) st.queue.push(event)
    else this.send(event)
  }
}

// --- Gestionnaire -----------------------------------------------------------------------------

class TerminalManager extends EventEmitter {
  constructor() {
    super()
    this.setMaxListeners(0)
    this.tabs = new Map()
    /** Onglets retirés de la liste dont le shell n'est pas encore tué (voir inTurn). */
    this.closing = new Set()
    this.seq = 0
    this.view = { open: false, activeId: null }
    this.subscribers = new Set()
    this.exitHook = false
  }

  /** { available, error } : modules présents et terminal activé dans les réglages. */
  availability(settings) {
    const D = loadDeps()
    if (D.error) return { available: false, error: D.error }
    if (settingsCode(settings).terminal === false) return { available: false, error: 'Le terminal intégré est désactivé (Réglages › Hector Code).' }
    return { available: true, error: null }
  }

  /** Modules présents (indépendamment du réglage). */
  modulesAvailable() {
    return !loadDeps().error
  }

  ensureAvailable(settings) {
    const a = this.availability(settings)
    if (!a.available) throw new TerminalError(a.error, 503)
  }

  /** GET /state */
  status(settings) {
    const a = this.availability(settings)
    let list = []
    try { list = shells.detect() } catch { list = [] }
    return {
      available: a.available,
      error: a.error,
      shells: list.map((s) => ({ id: s.id, label: s.label, path: s.path })),
      defaultShell: shells.defaultId(settingsCode(settings).terminalShell || 'auto'),
      terminals: [...this.tabs.values()].map((t) => t.toJSON()),
      view: { ...this.view },
    }
  }

  list() {
    return [...this.tabs.values()]
  }

  get(id) {
    return this.tabs.get(String(id || '')) || null
  }

  /** Onglet existant ; TerminalError 404 sinon. */
  tab(id) {
    const t = this.get(id)
    if (!t) throw new TerminalError(`Onglet de terminal inconnu : « ${String(id || '').slice(0, 60)} ».`, 404)
    return t
  }

  uniqueTitle(base, except = null) {
    const taken = new Set([...this.tabs.values()].filter((t) => t !== except).map((t) => t.title))
    if (!taken.has(base)) return base
    for (let n = 2; ; n++) if (!taken.has(`${base} (${n})`)) return `${base} (${n})`
  }

  /**
   * Nouvel onglet (POST /tabs, outils) : shell lancé avec son intégration.
   * @param {{ cwd?, sessionId?, shell?, cols?, rows?, title?, by?: 'user'|'model', settings?, launchOptions? }} opts
   *   launchOptions : options de shells.launch (tests : prelude PowerShell)
   */
  create({ cwd, sessionId, shell, cols, rows, title, by = 'user', settings, launchOptions } = {}) {
    this.ensureAvailable(settings)
    if (this.tabs.size >= MAX_TABS) throw new TerminalError(`Trop d’onglets de terminal ouverts (${MAX_TABS} au plus) : fermez-en un.`, 409)
    if (shell !== undefined && shell !== null && typeof shell !== 'string') throw new TerminalError('Shell invalide : texte attendu.')
    if (title !== undefined && title !== null && typeof title !== 'string') throw new TerminalError('Titre invalide : texte attendu.')
    if (sessionId !== undefined && sessionId !== null && typeof sessionId !== 'string') throw new TerminalError('Session invalide : texte attendu.')
    const code = settingsCode(settings)
    const sh = shells.resolve(shell, code.terminalShell || 'auto')
    const id = `term-${++this.seq}`
    const t = new Tab(this, {
      id,
      shell: sh,
      cwd: startDir(cwd),
      sessionId: sessionId ? sessionId.slice(0, 200) : null,
      by,
      cols: clampInt(cols, COLS, DEFAULT_COLS),
      rows: clampInt(rows, ROWS, DEFAULT_ROWS),
      title: null,
      scrollback: clampInt(code.terminalScrollback, SCROLLBACK, DEFAULT_SCROLLBACK),
      launchOptions,
    })
    const wanted = typeof title === 'string' ? title.replace(/[\r\n\t]+/g, ' ').trim().slice(0, MAX_TITLE) : ''
    t.customTitle = !!wanted
    t.title = this.uniqueTitle(wanted || shells.defaultTitle(sh))
    this.tabs.set(id, t)
    try {
      t.start()
    } catch (err) {
      this.tabs.delete(id)
      try { t.term.dispose() } catch { /* ignoré */ }
      throw new TerminalError(`Le shell ${sh.label} n’a pas pu démarrer : ${err.message}`, 500)
    }
    for (const sub of this.subscribers) {
      sub.tabs.set(id, { sent: 0, pending: false, queue: [] })
      sub.send({ type: 'created', terminal: t.toJSON() })
    }
    return t
  }

  rename(id, title) {
    const t = this.tab(id)
    if (typeof title !== 'string') throw new TerminalError('Titre invalide : texte attendu.')
    const wanted = title.replace(/[\r\n\t]+/g, ' ').trim().slice(0, MAX_TITLE)
    t.customTitle = !!wanted
    t.title = this.uniqueTitle(wanted || shells.defaultTitle(t.shell), t)
    this.updated(t)
    return t
  }

  async close(id) {
    const t = this.tab(id)
    this.tabs.delete(t.id)
    if (t.refreshTimer) clearTimeout(t.refreshTimer)
    t.refreshTimer = null
    t.flush()
    for (const sub of this.subscribers) {
      sub.tabs.delete(t.id)
      sub.send({ type: 'closed', id: t.id })
    }
    if (this.view.activeId === t.id) this.view.activeId = null
    this.closing.add(t)
    try { await t.kill() } finally { this.closing.delete(t) }
    t.disposed = true
    try { t.cMarker?.dispose() } catch { /* ignoré */ }
    try { t.term.dispose() } catch { /* ignoré */ }
  }

  input(id, data) {
    const t = this.tab(id)
    if (typeof data !== 'string') throw new TerminalError('Saisie invalide : { data: texte } attendu.')
    if (data.length > MAX_INPUT) throw new TerminalError('Saisie trop longue (1 Mo au plus par requête).', 413)
    t.write(data)
    t.lastUsedAt = Date.now()
  }

  resize(id, cols, rows) {
    const t = this.tab(id)
    if (!Number.isFinite(Number(cols)) || !Number.isFinite(Number(rows))) throw new TerminalError('Taille invalide : { cols, rows } entiers attendus.')
    const c = clampInt(cols, COLS, DEFAULT_COLS)
    const r = clampInt(rows, ROWS, DEFAULT_ROWS)
    if (c === t.cols && r === t.rows) return t
    t.flush()
    t.resize(c, r)
    this.updated(t)
    this.refreshSoon(t)
    return t
  }

  /**
   * Nouvel instantané de l'onglet pour chaque abonné, 150 ms après le dernier redimensionnement.
   * ConPTY redessine l'écran à sa façon après un changement de taille : l'émulateur du serveur
   * le suit (option windowsPty de xterm), celui d'un client qui a réorganisé ses lignes de son
   * côté non (lignes superposées). L'écran du serveur fait foi : le client le reprend.
   */
  refreshSoon(t) {
    if (t.refreshTimer) clearTimeout(t.refreshTimer)
    t.refreshTimer = setTimeout(() => {
      t.refreshTimer = null
      if (this.tabs.get(t.id) !== t || t.disposed) return
      t.flush()
      for (const sub of this.subscribers) {
        const st = sub.tabs.get(t.id)
        // Instantané déjà en route : pris après ce redimensionnement, il suffit.
        if (st && !st.pending) this.attachTab(sub, t)
      }
    }, REFRESH_MS)
    t.refreshTimer.unref?.()
  }

  /**
   * Efface l'historique (l'écran reste), le diffuse, puis Ctrl+L au shell s'il est au repos (son
   * invite se redessine en haut). cmd n'a pas de Ctrl+L : seul l'historique est effacé.
   */
  clear(id) {
    const t = this.tab(id)
    t.flush()
    t.term.write('\x1b[3J')
    for (const sub of this.subscribers) sub.tabEvent(t.id, { type: 'clear', id: t.id })
    const alt = t.term.buffer.active.type === 'alternate'
    if (t.running && !t.busy && !t.awaitingRun && !alt && t.shell.family !== 'cmd') {
      try { t.pty.write('\x0c') } catch { /* shell en train de sortir */ }
    }
  }

  restart(id, settings) {
    const t = this.tab(id)
    this.ensureAvailable(settings)
    if (t.status === 'running') throw new TerminalError('Le shell de cet onglet tourne encore.', 409)
    t.resetShellState()
    t.cwd = t.startCwd
    try {
      t.start()
    } catch (err) {
      t.status = 'exited'
      throw new TerminalError(`Le shell ${t.shell.label} n’a pas pu redémarrer : ${err.message}`, 500)
    }
    this.updated(t)
    return t
  }

  setView(body) {
    if (!body || typeof body !== 'object' || Array.isArray(body)) throw new TerminalError('Vue invalide : objet JSON attendu.')
    if (body.open !== undefined && typeof body.open !== 'boolean') throw new TerminalError('Vue invalide : open doit être un booléen.')
    if (body.activeId !== undefined && body.activeId !== null && typeof body.activeId !== 'string') throw new TerminalError('Vue invalide : activeId doit être un texte ou null.')
    if (body.open !== undefined) this.view.open = body.open
    if (body.activeId !== undefined) this.view.activeId = body.activeId && this.tabs.has(body.activeId) ? body.activeId : null
    const active = this.get(this.view.activeId)
    if (active) active.lastUsedAt = Date.now()
  }

  // --- Diffusion ---

  broadcast(event) {
    for (const sub of this.subscribers) sub.send(event)
  }

  updated(t) {
    t.flush()
    const terminal = t.toJSON()
    for (const sub of this.subscribers) sub.tabEvent(t.id, { type: 'updated', terminal })
  }

  deliverOutput(t, data, start, end) {
    for (const sub of this.subscribers) sub.deliver(t, data, start, end)
  }

  /** Le modèle commence à utiliser cet onglet : le client ouvre le panneau dessus. */
  show(id) {
    if (!this.tabs.has(id)) return
    this.broadcast({ type: 'show', id })
  }

  /** Le modèle agit sur cet onglet (label) ou a fini (null). */
  activity(id, label) {
    const t = this.get(id)
    if (!t) return
    t.modelActive = Math.max(0, t.modelActive + (label ? 1 : -1))
    this.broadcast({ type: 'activity', id, label: label || null })
  }

  // --- Flux SSE ---

  /** GET /events : hello, instantané de chaque onglet, puis le flux. */
  attach(_req, res) {
    res.writeHead(200, {
      'Content-Type': 'text/event-stream; charset=utf-8',
      'Cache-Control': 'no-cache, no-transform',
      Connection: 'keep-alive',
      'X-Accel-Buffering': 'no',
    })
    res.flushHeaders?.()
    res.socket?.setNoDelay?.(true)
    const sub = new Subscriber(this, res)
    this.subscribers.add(sub)
    const a = this.availability()
    sub.send({ type: 'hello', available: a.available, error: a.error, terminals: [...this.tabs.values()].map((t) => t.toJSON()) })
    for (const t of this.tabs.values()) this.attachTab(sub, t)
    sub.pingTimer = setInterval(() => {
      if (sub.closed) return
      try { res.write(': ping\n\n') } catch { this.detach(sub) }
    }, PING_MS)
    sub.pingTimer.unref?.()
    res.on('close', () => this.detach(sub))
    if (res.destroyed || res.writableEnded) this.detach(sub)
    return sub
  }

  /**
   * Instantané cohérent (contrat §2.3) : les sorties arrivées après `write('')` sont mises de
   * côté pour cet abonné ; dans le rappel (tout ce qui précède est analysé), l'écran est
   * sérialisé et envoyé, puis les sorties mises de côté, puis le flux normal.
   */
  attachTab(sub, t) {
    const st = { sent: t.written, pending: true, queue: [] }
    sub.tabs.set(t.id, st)
    t.term.write('', () => {
      if (sub.closed || sub.tabs.get(t.id) !== st) return
      let data = ''
      try { data = t.serializer.serialize({ scrollback: t.scrollback }) } catch { data = '' }
      sub.send({ type: 'snapshot', id: t.id, cols: t.term.cols, rows: t.term.rows, data })
      st.pending = false
      const queue = st.queue
      st.queue = []
      for (const ev of queue) sub.send(ev)
    })
  }

  detach(sub) {
    if (sub.closed) return
    sub.closed = true
    if (sub.pingTimer) clearInterval(sub.pingTimer)
    this.subscribers.delete(sub)
  }

  /** Ferme les flux SSE (arrêt du serveur, tests). */
  closeStreams() {
    for (const sub of [...this.subscribers]) {
      try { sub.res.end() } catch { /* déjà fermé */ }
      this.detach(sub)
    }
  }

  // --- Onglets par défaut des outils ---

  /** Lecture : l'onglet au premier plan du panneau ouvert, sinon le dernier utilisé. */
  defaultReadTab() {
    if (this.view.open && this.view.activeId) {
      const t = this.get(this.view.activeId)
      if (t) return t
    }
    let best = null
    for (const t of this.tabs.values()) if (!best || t.lastUsedAt >= best.lastUsedAt) best = t
    return best
  }

  /** Exécution : le dernier onglet ouvert par cette session pour le modèle, s'il est au repos. */
  sessionIdleTab(sessionId) {
    let best = null
    for (const t of this.tabs.values()) {
      if (t.by !== 'model' || (t.sessionId || null) !== (sessionId || null) || !t.running || t.busy || t.awaitingRun) continue
      if (!best || t.lastUsedAt >= best.lastUsedAt) best = t
    }
    return best
  }

  // --- Arrêt ---

  installExitHook() {
    if (this.exitHook) return
    this.exitHook = true
    process.on('exit', () => this.killAllSync())
  }

  killAllSync() {
    for (const t of [...this.tabs.values(), ...this.closing]) t.killSync()
  }

  /** Ferme tous les onglets (tests, arrêt). */
  async shutdown() {
    this.closeStreams()
    await Promise.all([...this.tabs.keys()].map((id) => this.close(id).catch(() => {})))
  }
}

const manager = new TerminalManager()

module.exports = {
  manager,
  TerminalError,
  Tab,
  status: (settings) => manager.status(settings),
  availability: (settings) => manager.availability(settings),
  modulesAvailable: () => manager.modulesAvailable(),
  create: (opts) => manager.create(opts),
  close: (id) => manager.close(id),
  get: (id) => manager.get(id),
  list: () => manager.list(),
  show: (id) => manager.show(id),
  activity: (id, label) => manager.activity(id, label),
  shutdown: () => manager.shutdown(),
  inTurn,
  closeStreams: () => manager.closeStreams(),
  loadDeps,
  bufferLines,
  trimBlank,
  cwdFromOsc,
  unescapeLine,
  shells,
  keys,
  LIMITS: { MAX_TABS, COLS, ROWS, SCROLLBACK, DEFAULT_SCROLLBACK },
}
