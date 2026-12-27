'use strict'

// Tâches d'arrière-plan d'une session Hector Code — commandes (Bash/PowerShell avec
// run_in_background), sous-agents (Agent avec run_in_background), moniteurs (Monitor) et
// workflows — et file des notifications destinées au modèle, comme dans Claude Code :
//
//   - chaque tâche a un identifiant court (shell_3, agent_2, monitor_1…, compteur persistant
//     par session), un statut et un fichier de sortie (lisible avec Read : dossier
//     code-output, toujours autorisé en lecture) ;
//   - une tâche qui se termine (ou un moniteur qui émet des événements) dépose une
//     notification `<task-notification>` ; le moteur la joint au prochain résultat d'outil
//     pendant un tour, et wake.js réveille la session quand elle est inactive ;
//   - la liste est diffusée à l'interface (événement `tasks`) à chaque changement.
//
// Les tâches vivent dans le processus du serveur : un redémarrage les arrête (le compteur
// d'identifiants, lui, est gardé dans l'état de la session pour ne jamais réutiliser un id).

const fs = require('node:fs')
const path = require('node:path')

const KINDS = ['shell', 'agent', 'monitor', 'workflow']
const STATUSES = ['running', 'completed', 'failed', 'killed']
// Tâches terminées gardées en mémoire par session (les plus anciennes sont oubliées).
const MAX_FINISHED = 40
// Notifications en attente par session : au-delà, les plus anciennes sont fusionnées.
const MAX_PENDING_NOTES = 100
// Taille maximale d'un fichier de sortie de tâche (au-delà, le début est conservé et la
// suite comptée : un serveur de dev bavard ne remplit pas le disque).
const MAX_OUTPUT_FILE = 20 * 1024 * 1024
// Événements d'une notification (moniteur) montrés au modèle : les plus récents, bornés.
const MAX_NOTE_EVENTS = 200
const MAX_NOTE_EVENT_CHARS = 12000
// Diffusion de la liste à l'interface : regroupée (une commande bavarde change souvent).
const BROADCAST_DELAY_MS = 250

let deps = null
function lazy() {
  if (!deps) {
    deps = {
      runtime: require('./runtime'),
      output: require('./output'),
      sessions: require('../../models/codeSession'),
    }
  }
  return deps
}

/** Remplace les dépendances (tests) : { runtime?, output?, sessions? }. */
function setDeps(overrides) {
  deps = { ...lazy(), ...(overrides || {}) }
}

function safeName(value) {
  return String(value || '').replace(/[^a-zA-Z0-9_-]/g, '_').slice(0, 80) || 'session'
}

function oneLine(text, max = 200) {
  const s = String(text ?? '').replace(/\s+/g, ' ').trim()
  return s.length > max ? `${s.slice(0, max - 1)}…` : s
}

function escapeXml(text) {
  return String(text ?? '').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

class SessionTasks {
  /** `persistIds: false` : compteur d'identifiants en mémoire seulement (tests, sessions éphémères). */
  constructor(sessionId, { persistIds = true } = {}) {
    this.sessionId = sessionId
    this.persistIds = persistIds
    this.tasks = new Map()
    this.notes = []
    this.listeners = new Set()
    this.broadcastTimer = null
  }

  // --- Identifiants -------------------------------------------------------------------

  /** Prochain identifiant « <kind>_<n> » (compteur persistant dans l'état de la session). */
  nextId(kind) {
    const prefix = kind === 'shell' ? 'shell' : kind
    let n = 0
    if (this.persistIds && this.sessionId) try {
      const state = lazy().sessions.updateSessionState(this.sessionId, (s) => {
        const seq = s.taskSeq && typeof s.taskSeq === 'object' ? { ...s.taskSeq } : {}
        seq[kind] = (Number(seq[kind]) || 0) + 1
        n = seq[kind]
        return { taskSeq: seq }
      })
      if (!state) n = 0
    } catch { n = 0 }
    if (!n) {
      // Session absente (tests) : compteur en mémoire.
      this.memSeq = this.memSeq || {}
      this.memSeq[kind] = (this.memSeq[kind] || 0) + 1
      n = this.memSeq[kind]
    }
    let id = `${prefix}_${n}`
    while (this.tasks.has(id)) id = `${prefix}_${++n}`
    return id
  }

  // --- Cycle de vie -------------------------------------------------------------------

  /**
   * Enregistre une tâche en cours.
   * @param {{ kind: string, id?: string, description?: string, command?: string, name?: string,
   *           stop?: () => any, read?: (opts) => any, meta?: object, notifyOnFinish?: boolean }} spec
   *   stop  : arrêt demandé (TaskStop, interface) ; vrai si l'arrêt a été engagé.
   *   read  : lecture incrémentale propre à la tâche (TaskOutput) ; sinon la fin du fichier.
   * @returns {object} l'entrée (objet vivant, à ne pas exposer tel quel)
   */
  create(spec = {}) {
    const kind = KINDS.includes(spec.kind) ? spec.kind : 'shell'
    const id = typeof spec.id === 'string' && spec.id && !this.tasks.has(spec.id) ? spec.id : this.nextId(kind)
    let outputFile = null
    try {
      const dir = path.join(lazy().output.outputRoot(), safeName(this.sessionId))
      fs.mkdirSync(dir, { recursive: true })
      outputFile = path.join(dir, `task-${safeName(id)}.log`)
      fs.writeFileSync(outputFile, '')
    } catch { outputFile = null }
    const entry = {
      id,
      kind,
      name: typeof spec.name === 'string' && spec.name.trim() ? spec.name.trim() : null,
      description: oneLine(spec.description || spec.command || id, 300),
      command: typeof spec.command === 'string' ? spec.command : null,
      status: 'running',
      exitCode: null,
      startedAt: Date.now(),
      finishedAt: null,
      outputFile,
      outputBytes: 0,
      outputDropped: 0,
      activity: '',
      steps: 0,
      result: null,
      stop: typeof spec.stop === 'function' ? spec.stop : null,
      read: typeof spec.read === 'function' ? spec.read : null,
      meta: spec.meta && typeof spec.meta === 'object' ? spec.meta : {},
      notifyOnFinish: spec.notifyOnFinish !== false,
      stopRequested: false,
    }
    this.tasks.set(id, entry)
    this.prune()
    this.changed()
    return entry
  }

  get(id) {
    if (typeof id !== 'string' || !id) return null
    return this.tasks.get(id.trim()) || null
  }

  /** Tâche par identifiant ou par nom (sous-agents nommés), insensible à la casse. */
  find(ref) {
    const key = String(ref ?? '').trim()
    if (!key) return null
    if (this.tasks.has(key)) return this.tasks.get(key)
    const lower = key.toLowerCase()
    const all = [...this.tasks.values()].reverse()
    return all.find((t) => t.id.toLowerCase() === lower)
      || all.find((t) => t.name && t.name.toLowerCase() === lower)
      || null
  }

  /** Ajoute du texte au fichier de sortie de la tâche (borné). */
  append(id, text) {
    const entry = this.get(id)
    if (!entry || !text) return
    const s = String(text)
    if (!entry.outputFile) return
    const bytes = Buffer.byteLength(s, 'utf8')
    if (entry.outputBytes + bytes > MAX_OUTPUT_FILE) {
      entry.outputDropped += bytes
      return
    }
    try {
      fs.appendFileSync(entry.outputFile, s, 'utf8')
      entry.outputBytes += bytes
    } catch { /* disque plein : la sortie reste lisible en mémoire selon la tâche */ }
  }

  /** Met à jour des champs publics (activité, nombre d'étapes…) et diffuse la liste. */
  update(id, patch = {}) {
    const entry = this.get(id)
    if (!entry) return null
    for (const key of ['description', 'activity', 'steps', 'name']) {
      if (patch[key] !== undefined) entry[key] = key === 'steps' ? Number(patch[key]) || 0 : patch[key] == null ? null : oneLine(patch[key], 300)
    }
    if (patch.meta && typeof patch.meta === 'object') entry.meta = { ...entry.meta, ...patch.meta }
    this.changed()
    return entry
  }

  /**
   * Termine une tâche : statut final, résultat (rapport d'agent…) et notification au
   * modèle (sauf `notify: false` ou tâche arrêtée par le modèle lui-même via TaskStop).
   * @param {string} id
   * @param {{ status?: 'completed'|'failed'|'killed', exitCode?: number|null, result?: string,
   *           summary?: string, notify?: boolean }} opts
   */
  finish(id, { status = 'completed', exitCode = null, result = null, summary = '', notify = true } = {}) {
    const entry = this.get(id)
    if (!entry || entry.status !== 'running') return entry
    entry.status = STATUSES.includes(status) ? status : 'completed'
    if (entry.stopRequested && entry.status !== 'completed') entry.status = 'killed'
    entry.exitCode = Number.isInteger(exitCode) ? exitCode : null
    entry.finishedAt = Date.now()
    entry.activity = ''
    if (typeof result === 'string') entry.result = result
    if (entry.outputDropped && entry.outputFile) {
      try { fs.appendFileSync(entry.outputFile, `\n[... ${entry.outputDropped} more bytes were not saved: output file limit reached ...]\n`) } catch { /* noop */ }
    }
    this.changed()
    // Arrêt voulu par le modèle (TaskStop) : il le sait déjà, pas de notification.
    if (notify && entry.notifyOnFinish && !(entry.stopRequested && entry.stopSource === 'model')) {
      this.notify({ taskId: entry.id, kind: entry.kind, status: entry.status, summary: summary || finishSummary(entry), outputFile: entry.outputFile, result: entry.result })
    }
    return entry
  }

  /** Remet en cours une tâche terminée (sous-agent repris par SendMessage) ; null si inconnue. */
  reopen(id) {
    const entry = this.get(id)
    if (!entry) return null
    entry.status = 'running'
    entry.exitCode = null
    entry.finishedAt = null
    entry.result = null
    entry.stopRequested = false
    entry.stopSource = null
    entry.activity = ''
    this.changed()
    return entry
  }

  /**
   * Arrête une tâche en cours. `source` : 'model' (TaskStop) ou 'user' (interface).
   * @returns {boolean} vrai si l'arrêt a été engagé
   */
  stop(id, { source = 'user' } = {}) {
    const entry = this.find(id)
    if (!entry || entry.status !== 'running') return false
    entry.stopRequested = true
    entry.stopSource = source
    let ok = true
    try { ok = entry.stop ? entry.stop() !== false : false } catch { ok = false }
    if (!entry.stop) {
      // Tâche sans arrêt propre : close d'office.
      this.finish(entry.id, { status: 'killed' })
      return true
    }
    this.changed()
    return ok
  }

  /** Arrête toutes les tâches en cours (suppression de la session, arrêt du serveur). */
  stopAll() {
    for (const entry of this.tasks.values()) {
      if (entry.status === 'running') this.stop(entry.id, { source: 'user' })
    }
  }

  // --- Notifications --------------------------------------------------------------------

  /**
   * Dépose une notification pour le modèle (fin de tâche, événements d'un moniteur…).
   * @param {{ taskId: string, kind?: string, status?: string, summary: string, outputFile?: string,
   *           result?: string, events?: string[] }} note
   */
  notify(note) {
    if (!note || typeof note !== 'object') return
    const n = { ...note, at: Date.now() }
    // Événements successifs du même moniteur pas encore livrés : regroupés.
    const last = this.notes[this.notes.length - 1]
    if (last && Array.isArray(n.events) && Array.isArray(last.events) && last.taskId === n.taskId && last.status === n.status) {
      last.events.push(...n.events)
      last.summary = n.summary
      last.at = n.at
    } else {
      this.notes.push(n)
    }
    if (this.notes.length > MAX_PENDING_NOTES) this.notes.splice(0, this.notes.length - MAX_PENDING_NOTES)
    for (const fn of [...this.listeners, ...globalListeners]) {
      try { fn(n, this.sessionId) } catch { /* abonné défaillant */ }
    }
  }

  /** Remet en tête des notifications retirées mais non livrées (réveil impossible). */
  restore(notes) {
    if (Array.isArray(notes) && notes.length) this.notes.unshift(...notes)
  }

  hasNotes() {
    return this.notes.length > 0
  }

  /** Retire et renvoie les notifications en attente (ordre d'arrivée). */
  drain() {
    return this.notes.splice(0, this.notes.length)
  }

  onNotify(fn) {
    this.listeners.add(fn)
    return () => this.listeners.delete(fn)
  }

  // --- Vues -------------------------------------------------------------------------------

  /** Vue publique (interface, /tasks, TaskList…) : la plus récente d'abord. */
  list() {
    return [...this.tasks.values()].reverse().map(publicView)
  }

  running() {
    return [...this.tasks.values()].filter((t) => t.status === 'running')
  }

  changed() {
    if (this.broadcastTimer) return
    this.broadcastTimer = setTimeout(() => {
      this.broadcastTimer = null
      try { lazy().runtime.emit(this.sessionId, { type: 'tasks', tasks: this.list() }) } catch { /* diffusion facultative */ }
    }, BROADCAST_DELAY_MS)
    this.broadcastTimer.unref?.()
  }

  prune() {
    const finished = [...this.tasks.values()].filter((t) => t.status !== 'running')
    for (const t of finished.slice(0, Math.max(0, finished.length - MAX_FINISHED))) this.tasks.delete(t.id)
  }
}

function publicView(t) {
  return {
    id: t.id,
    kind: t.kind,
    name: t.name,
    description: t.description,
    command: t.command,
    status: t.status,
    exitCode: t.exitCode,
    startedAt: t.startedAt,
    finishedAt: t.finishedAt,
    outputFile: t.outputFile,
    activity: t.activity || '',
    steps: t.steps || 0,
    ...(t.meta?.subagentType ? { subagentType: t.meta.subagentType } : {}),
    ...(t.meta?.shell ? { shell: t.meta.shell } : {}),
  }
}

const KIND_LABELS = { shell: 'Background command', agent: 'Agent', monitor: 'Monitor', workflow: 'Workflow' }

function finishSummary(entry) {
  const what = `${KIND_LABELS[entry.kind] || 'Task'} "${oneLine(entry.name || entry.description, 120)}"`
  switch (entry.status) {
    case 'completed':
      return entry.kind === 'shell' && entry.exitCode !== null ? `${what} completed (exit code ${entry.exitCode})` : `${what} completed`
    case 'failed':
      return entry.exitCode !== null ? `${what} failed with exit code ${entry.exitCode}` : `${what} failed`
    case 'killed':
      return `${what} was stopped`
    default:
      return `${what} is ${entry.status}`
  }
}

/** Texte d'une notification, au format de Claude Code (lu tel quel par le modèle). */
function formatNote(note) {
  const lines = ['<task-notification>', `<task-id>${escapeXml(note.taskId)}</task-id>`]
  if (note.kind) lines.push(`<task-type>${escapeXml(note.kind)}</task-type>`)
  if (note.status) lines.push(`<status>${escapeXml(note.status)}</status>`)
  lines.push(`<summary>${escapeXml(note.summary || '')}</summary>`)
  if (Array.isArray(note.events) && note.events.length) {
    // Les plus récents d'abord retenus, sous deux bornes : nombre d'événements et caractères
    // (des lots fusionnés pendant un long tour ne doivent pas noyer un contexte de 32k).
    const events = []
    let chars = 0
    for (let i = note.events.length - 1; i >= 0 && events.length < MAX_NOTE_EVENTS; i--) {
      const e = String(note.events[i])
      if (chars + e.length > MAX_NOTE_EVENT_CHARS && events.length) break
      events.unshift(e.length > MAX_NOTE_EVENT_CHARS ? `${e.slice(0, MAX_NOTE_EVENT_CHARS)}…` : e)
      chars += e.length + 1
    }
    const skipped = note.events.length - events.length
    lines.push('<events>')
    if (skipped > 0) lines.push(`[... ${skipped} earlier events omitted ...]`)
    lines.push(...events.map((e) => escapeXml(String(e))))
    lines.push('</events>')
  }
  if (typeof note.result === 'string' && note.result.trim()) lines.push(`<result>\n${note.result.trim()}\n</result>`)
  if (note.outputFile) lines.push(`<output-file>${escapeXml(String(note.outputFile).replace(/\\/g, '/'))}</output-file>`)
  lines.push('</task-notification>')
  return lines.join('\n')
}

/** Notifications formatées et regroupées, avec la consigne qui les accompagne. */
function formatNotes(notes) {
  const list = (Array.isArray(notes) ? notes : []).filter(Boolean)
  if (!list.length) return ''
  return list.map(formatNote).join('\n')
}

/** Résumé français d'une liste de notifications (message affiché dans la transcription). */
function displayNotes(notes) {
  const list = (Array.isArray(notes) ? notes : []).filter(Boolean)
  // Genre du nom pour l'accord du participe (« Commande … terminée », « Sous-agent … terminé »),
  // mêmes mots que le client natif (code-transcript/src/autonomous.rs).
  const KIND_FR = { shell: ['Commande', 'f'], agent: ['Sous-agent', 'm'], monitor: ['Moniteur', 'm'], workflow: ['Workflow', 'm'] }
  const STATUS_FR = {
    completed: { m: 'terminé', f: 'terminée' },
    failed: { m: 'en échec', f: 'en échec' },
    killed: { m: 'arrêté', f: 'arrêtée' },
    stopped: { m: 'arrêté', f: 'arrêtée' },
    running: { m: 'en cours', f: 'en cours' },
  }
  return list.map((n) => {
    const [noun, gender] = KIND_FR[n.kind] || ['Tâche', 'f']
    if (Array.isArray(n.events) && n.events.length) {
      return `${noun} ${n.taskId} : ${n.events.length} événement${n.events.length > 1 ? 's' : ''}`
    }
    const status = STATUS_FR[n.status]?.[gender] || n.status || ''
    return `${noun} ${n.taskId} ${status}`.trim()
  }).join(' · ')
}

// --- Registre par session ---------------------------------------------------------------

const registries = new Map()
// Abonnés à toutes les notifications, toutes sessions confondues : fn(note, sessionId).
const globalListeners = new Set()

function onAnyNotify(fn) {
  globalListeners.add(fn)
  return () => globalListeners.delete(fn)
}

/** Tâches d'une session (créées à la demande). */
function forSession(sessionId) {
  const key = String(sessionId || 'default')
  let reg = registries.get(key)
  if (!reg) {
    reg = new SessionTasks(sessionId || null)
    registries.set(key, reg)
  }
  return reg
}

/** Registre existant (sans le créer) ou null. */
function peek(sessionId) {
  return registries.get(String(sessionId || 'default')) || null
}

/** Tâches en cours, toutes sessions confondues (une mise à jour attend leur fin). */
function runningCount() {
  let n = 0
  for (const reg of registries.values()) n += reg.running().length
  return n
}

/** Arrête les tâches de la session et oublie son registre. */
function dispose(sessionId) {
  const key = String(sessionId || 'default')
  const reg = registries.get(key)
  if (!reg) return
  reg.stopAll()
  clearTimeout(reg.broadcastTimer)
  registries.delete(key)
}

/** Arrête toutes les tâches de toutes les sessions (fermeture du serveur). */
function disposeAll() {
  for (const key of [...registries.keys()]) dispose(key === 'default' ? null : key)
}

module.exports = { KINDS, STATUSES, SessionTasks, forSession, peek, runningCount, dispose, disposeAll, onAnyNotify, formatNote, formatNotes, displayNotes, setDeps, oneLine }
