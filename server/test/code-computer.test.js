'use strict'

// Contrôle de l'ordinateur (docs/contrat-ordinateur.md) contre un faux client : un bureau simulé
// (écran, fenêtres, arbre d'accessibilité) répond aux requêtes de l'hôte comme le ferait la
// fenêtre d'Hector. Vérifie l'accès par appli et ses niveaux, la conversion des coordonnées, les
// refus, la pastille, l'arrêt, le mode plan et le protocole lui-même.

const { test, after, beforeEach } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { EventEmitter } = require('node:events')

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-code-computer-'))
process.env.HECTOR_DATA_DIR = path.join(tmp, 'data')

const computer = require('../utils/code/computer')
const { host, access } = computer
const { Host, normalizeState } = require('../utils/code/computer/host')
const tools = require('../utils/code/tools/computer')
const { ComputerAccess, ComputerApps, ComputerReadScreen, ComputerAction } = tools

after(() => {
  host.close()
  fs.rmSync(tmp, { recursive: true, force: true })
})

// --- Faux client ---------------------------------------------------------------------------------

const WINDOWS = [
  { id: 11, title: 'Sans titre - Bloc-notes', exe: 'notepad.exe', path: 'C:\\Windows\\notepad.exe', pid: 1, rect: { x: 0, y: 0, width: 1000, height: 1000 }, minimized: false },
  { id: 12, title: 'Google - Chrome', exe: 'chrome.exe', path: 'C:\\Chrome\\chrome.exe', pid: 2, rect: { x: 1000, y: 0, width: 500, height: 1000 }, minimized: false },
  { id: 13, title: 'projet - Visual Studio Code', exe: 'code.exe', path: 'C:\\VSCode\\Code.exe', pid: 3, rect: { x: 1500, y: 0, width: 500, height: 1000 }, minimized: false },
  { id: 14, title: 'Hector', exe: 'hectorllm.exe', path: 'C:\\Hector\\HectorLLM.exe', pid: 4, rect: { x: 0, y: 900, width: 200, height: 100 }, minimized: false },
]
const APPS = [{ name: 'Bloc-notes', exe: 'notepad.exe' }, { name: 'Paint', exe: 'mspaint.exe' }, { name: 'Calculatrice', exe: '' }]
const DISPLAY = { id: 0, primary: true, x: 0, y: 0, width: 2000, height: 1000, scale: 1 }
const PILL = { x: 1700, y: 20, width: 240, height: 56 }

class FakeClient {
  constructor() {
    this.res = new EventEmitter()
    this.res.writeHead = () => {}
    this.res.flushHeaders = () => {}
    this.res.end = () => { this.res.emit('close') }
    this.res.write = (chunk) => { this.onFrame(String(chunk)); return true }
    this.events = []
    this.requests = []
    this.steps = []
    this.foreground = WINDOWS[0]
    this.pill = null
    this.clipboard = ''
  }

  connect() {
    host.attach({}, this.res)
    this.publish()
  }

  publish() {
    host.updateState({ available: true, displays: [DISPLAY], pill: this.pill, passthrough: this.passthrough, expanded: this.expanded || null })
  }

  onFrame(text) {
    const m = /^data: (.*)\n\n$/s.exec(text)
    if (!m) return
    const ev = JSON.parse(m[1])
    this.events.push(ev)
    if (ev.type === 'pill' && !this.expanded) {
      if (ev.active) this.pill = ev.avoid ? { x: 20, y: 20, width: 240, height: 56 } : (this.pill || PILL)
      else this.pill = null
      setImmediate(() => this.publish())
    }
    if (ev.type === 'request') {
      this.requests.push(ev)
      setImmediate(() => {
        try {
          host.resolveResult({ id: ev.id, ok: true, result: this.answer(ev.op, ev.args) })
        } catch (err) {
          host.resolveResult({ id: ev.id, ok: false, error: err.message })
        }
      })
    }
  }

  answer(op, a) {
    switch (op) {
      case 'windows': return { windows: WINDOWS }
      case 'apps': return { apps: APPS }
      case 'foreground': return { window: this.foreground }
      // Ordre Z : Hector (petite fenêtre en bas à gauche) est au-dessus du Bloc-notes.
      case 'window_at': return { window: [WINDOWS[3], ...WINDOWS.slice(0, 3)].find((w) => a.x >= w.rect.x && a.y >= w.rect.y && a.x < w.rect.x + w.rect.width && a.y < w.rect.y + w.rect.height) || null }
      case 'screenshot': return { jpeg: Buffer.from('jpeg').toString('base64'), thumb: Buffer.from('t').toString('base64'), width: 1000, height: 500, display: 0, origin: { x: 0, y: 0 }, scale: 2 }
      case 'zoom': return { jpeg: Buffer.from('zoom').toString('base64'), width: 400, height: 200 }
      case 'input': this.steps.push(...a.steps); return { cursor: { x: 400, y: 300 } }
      case 'tree': return { nodes: [
        { ref: 'ref_1', role: 'window', name: 'Sans titre - Bloc-notes', depth: 0 },
        { ref: 'ref_2', role: 'edit', name: 'Éditeur de texte', value: 'Bonjour', states: ['focused'], depth: 1 },
        { ref: 'ref_3', role: 'button', name: 'Enregistrer', states: ['disabled'], depth: 1 },
      ] }
      case 'element':
        if (a.ref === 'ref_9') return { point: { x: 1200, y: 400 }, window: WINDOWS[1], name: 'Lien' }
        if (a.do === 'set_value') { this.setValue = a.value; return { point: { x: 100, y: 100 }, window: WINDOWS[0] } }
        return { point: { x: 300, y: 200 }, window: WINDOWS[0], name: 'Enregistrer' }
      case 'focus': this.foreground = WINDOWS.find((w) => w.id === a.window); return { window: this.foreground }
      case 'open_app': return { window: WINDOWS[0], launched: a.name }
      case 'clipboard': if (typeof a.write === 'string') { this.clipboard = a.write; return {} } return { text: this.clipboard }
      default: throw new Error(`op inconnue ${op}`)
    }
  }
}

let client
let n = 0
beforeEach(() => {
  client = new FakeClient()
  client.connect()
})

function ctxFor(extra = {}) {
  const asked = []
  return {
    sessionId: `s${++n}`,
    signal: new AbortController().signal,
    mode: 'default',
    asked,
    interact: { permission: async (req) => { asked.push(req); return { decision: 'allow' } } },
    ...extra,
  }
}

async function grantAll(ctx, apps = ['Bloc-notes', 'chrome', 'code.exe', 'Explorer']) {
  return ComputerAccess.execute(ComputerAccess.normalize({ apps, reason: 'Essai' }), ctx)
}

// --- Tests ---------------------------------------------------------------------------------------

test('hôte : état validé, délai, déconnexion qui fait échouer les requêtes en cours', async () => {
  assert.throws(() => normalizeState([]), /objet JSON attendu/)
  assert.throws(() => normalizeState({ displays: [{ x: 0 }] }), /Écran invalide/)
  assert.deepEqual(normalizeState({ available: true, displays: [{ x: 0, y: 0, width: 10, height: 10, scale: 1.5, primary: true }] }).displays[0], { id: 0, primary: true, x: 0, y: 0, width: 10, height: 10, scale: 1.5 })
  const h = new Host()
  await assert.rejects(h.request('windows'), /not connected/)
  const res = new EventEmitter()
  Object.assign(res, { writeHead() {}, flushHeaders() {}, write() { return true }, end() { res.emit('close') } })
  h.attach({}, res)
  await assert.rejects(h.request('windows', {}, { timeoutMs: 50 }), /did not answer within 0 s \(windows\)/)
  const pending = h.request('windows', {}, { timeoutMs: 5000 })
  setImmediate(() => res.end())
  await assert.rejects(pending, /disconnected/)
})

test('hôte : une requête abandonnée (délai, tour interrompu) est annulée chez le client ; délai d’une saisie selon le texte', async () => {
  const h = new Host()
  const frames = []
  const res = new EventEmitter()
  Object.assign(res, { writeHead() {}, flushHeaders() {}, write(chunk) { const m = /^data: (.*)\n\n$/s.exec(String(chunk)); if (m) frames.push(JSON.parse(m[1])); return true }, end() { res.emit('close') } })
  h.attach({}, res)
  await assert.rejects(h.request('input', { steps: [] }, { timeoutMs: 50 }), /did not answer/)
  const first = frames.find((f) => f.type === 'request')
  assert.deepEqual(frames.at(-1), { type: 'cancel', id: first.id })
  const ac = new AbortController()
  const pending = h.request('input', { steps: [{ text: 'long' }] }, { signal: ac.signal, timeoutMs: 5000 })
  await new Promise((r) => setImmediate(r))
  const second = frames.filter((f) => f.type === 'request').at(-1)
  ac.abort(new Error('Interrupted by the user.'))
  await assert.rejects(pending, /Interrupted by the user/)
  assert.deepEqual(frames.at(-1), { type: 'cancel', id: second.id })
  // Réponse tardive d'une requête annulée : ignorée.
  assert.equal(h.resolveResult({ id: second.id, ok: true, result: {} }), false)
  // Une réponse à temps n'envoie pas d'annulation.
  const ok = h.request('windows', {}, { timeoutMs: 5000 })
  await new Promise((r) => setImmediate(r))
  h.resolveResult({ id: frames.at(-1).id, ok: true, result: { windows: [] } })
  await ok
  assert.equal(frames.filter((f) => f.type === 'cancel').length, 2)
  res.end()

  // Le client tape ~65 caractères par seconde : le délai d'une saisie grandit avec le texte.
  const seen = []
  const real = host.request
  host.request = (op, args, opts) => { seen.push({ op, timeoutMs: opts.timeoutMs }); return Promise.resolve({ cursor: { x: 0, y: 0 } }) }
  try {
    await computer.input([{ text: 'x'.repeat(10000) }])
    await computer.input([{ keys: ['ctrl', 's'] }])
  } finally {
    host.request = real
  }
  assert.ok(seen[0].timeoutMs >= 10000 * 15 + 60000, String(seen[0].timeoutMs))
  assert.equal(seen[1].timeoutMs, 60000)
})

test('sans fenêtre d’Hector connectée : outils indisponibles, avec la raison', async () => {
  host.close()
  await assert.rejects(ComputerAction.execute({ action: 'screenshot' }, ctxFor()), /Computer use is unavailable: the Hector window is not connected/)
  client.connect()
})

test('ComputerAccess : résolution des noms, niveaux, Hector jamais accordé, demande toujours à l’utilisateur', async () => {
  const ctx = ctxFor()
  const r = await ComputerAccess.execute(ComputerAccess.normalize({ apps: 'Bloc-notes, chrome, code.exe, Explorer, HectorLLM, Introuvable', reason: 'Écrire un texte' }), ctx)
  assert.equal(ctx.asked.length, 1)
  assert.equal(ctx.asked[0].preview.type, 'computer_access')
  assert.deepEqual(ctx.asked[0].preview.apps.map((a) => [a.exe, a.tier]), [['notepad.exe', 'full'], ['chrome.exe', 'read'], ['code.exe', 'click'], ['explorer.exe', 'full']])
  assert.match(ctx.asked[0].preview.apps[1].label, /Lecture seule — navigateur/)
  assert.match(r.output, /^Access granted for this session:\n- Bloc-notes \(notepad\.exe\) — full: clicks, typing and keys/)
  assert.match(r.output, /Not found .*: Introuvable/)
  assert.match(r.output, /Refused: HectorLLM \(hectorllm\.exe\): the Hector window itself cannot be controlled/)
  assert.deepEqual(access.list(ctx.sessionId).map((g) => g.tier), ['full', 'read', 'click', 'full'])
  // Déjà accordé : pas de nouvelle demande.
  const again = await ComputerAccess.execute({ apps: ['notepad'] }, ctx)
  assert.match(again.output, /^Already granted/)
  assert.equal(ctx.asked.length, 1)
  assert.match((await ComputerAccess.execute({ list: true }, ctx)).output, /^Apps granted in this session:/)
})

test('ComputerAccess : refus de l’utilisateur, et agent sans canal interactif', async () => {
  const denied = ctxFor({ interact: { permission: async () => ({ decision: 'deny', feedback: 'Pas Paint.' }) } })
  const r = await ComputerAccess.execute({ apps: ['Paint'] }, denied)
  assert.match(r.output, /^The user denied access to Paint\. The user said: Pas Paint\./)
  assert.equal(access.list(denied.sessionId).length, 0)
  await assert.rejects(ComputerAccess.execute({ apps: ['Paint'] }, ctxFor({ interact: {} })), /Nobody can approve this request here/)
})

test('capture : accès requis, image, coordonnées converties ; pastille avant la capture', async () => {
  const ctx = ctxFor()
  await assert.rejects(ComputerAction.execute({ action: 'screenshot' }, ctx), /No app has been granted in this session/)
  await grantAll(ctx)
  const r = await ComputerAction.execute({ action: 'screenshot' }, ctx)
  assert.equal(r.images.length, 1)
  assert.match(r.images[0], /^data:image\/jpeg;base64,/)
  assert.match(r.output, /^Screenshot of display 0 \(2000×1000 physical px, image 1000×500\)\. Saved to .*shot-1\.jpg\. Foreground window: "Sans titre - Bloc-notes" \(notepad\.exe, granted: full\)\./)
  assert.ok(fs.existsSync(r.display.image.path))
  assert.equal(r.display.image.thumb, `data:image/jpeg;base64,${Buffer.from('t').toString('base64')}`)
  const pills = client.events.filter((e) => e.type === 'pill')
  assert.deepEqual(pills[0], { type: 'pill', sessionId: ctx.sessionId, active: true, label: 'Capture de l’écran' })
  assert.ok(client.requests.findIndex((q) => q.op === 'screenshot') > 0)
  // Coordonnée de l'image (scale 2) → pixels physiques.
  assert.deepEqual(computer.toPhysical(ctx.sessionId, [100, 50]), { x: 200, y: 100 })
  assert.deepEqual(computer.toImage(ctx.sessionId, { x: 400, y: 300 }), [200, 150])
  assert.throws(() => computer.toPhysical(ctx.sessionId, [1200, 10]), /outside the latest screenshot \(1000×500\)/)
})

test('clics : fenêtre sous le point vérifiée (complet, lecture seule, clic seul, non accordé) ; étapes envoyées', async () => {
  const ctx = ctxFor()
  await assert.rejects(ComputerAction.execute({ action: 'left_click', coordinate: [10, 10] }, ctx), /No screenshot yet/)
  await grantAll(ctx, ['Bloc-notes', 'chrome', 'code'])
  await ComputerAction.execute({ action: 'screenshot' }, ctx)
  client.steps = []
  const r = await ComputerAction.execute(ComputerAction.normalize({ action: 'click', coordinate: '[100, 50]' }), ctx)
  assert.match(r.output, /^left click at \[100, 50\] in "Sans titre - Bloc-notes" \(notepad\.exe, granted: full\)\.\nForeground window:/)
  assert.deepEqual(client.steps, [{ move: [200, 100] }, { sleep: 40 }, { down: 'left' }, { up: 'left' }])
  // Chrome (x 1000-1500 physiques = 500-750 dans l'image) : lecture seule.
  await assert.rejects(ComputerAction.execute({ action: 'left_click', coordinate: [600, 100] }, ctx), /granted read-only \(browser\): left_click is not allowed\. Use the built-in browser/)
  // VS Code : clic gauche permis, double clic refusé.
  await ComputerAction.execute({ action: 'left_click', coordinate: [800, 100] }, ctx)
  await assert.rejects(ComputerAction.execute({ action: 'double_click', coordinate: [800, 100] }, ctx), /granted click-only \(terminal or code editor\): double_click is not allowed/)
  // Hector lui-même (en bas à gauche).
  await assert.rejects(ComputerAction.execute({ action: 'left_click', coordinate: [10, 480] }, ctx), /is the Hector window itself/)
  // Double clic avec modificateur.
  client.steps = []
  await ComputerAction.execute({ action: 'double_click', coordinate: [100, 50], modifiers: 'ctrl' }, ctx)
  assert.deepEqual(client.steps, [{ move: [200, 100] }, { sleep: 40 }, { keydown: 'ctrl' }, { down: 'left' }, { up: 'left' }, { sleep: 60 }, { down: 'left' }, { up: 'left' }, { keyup: 'ctrl' }])
})

test('ref : clic au centre de l’élément ; set_value par l’accessibilité ; ref d’une appli en lecture seule refusée', async () => {
  const ctx = ctxFor()
  await grantAll(ctx, ['Bloc-notes', 'chrome'])
  client.steps = []
  const r = await ComputerAction.execute(ComputerAction.normalize({ action: 'left_click', ref: 3 }), ctx)
  assert.match(r.output, /^left click at ref_3 \("Enregistrer"\)/)
  assert.deepEqual(client.steps[0], { move: [300, 200] })
  assert.ok(client.events.some((e) => e.type === 'pill' && e.label === 'Clic sur « Enregistrer »'))
  const v = await ComputerAction.execute({ action: 'set_value', ref: 'ref_2', text: 'Salut' }, ctx)
  assert.equal(client.setValue, 'Salut')
  assert.match(v.output, /^Set the value of ref_2/)
  await assert.rejects(ComputerAction.execute({ action: 'left_click', ref: 'ref_9' }, ctx), /granted read-only/)
})

test('frappe et touches : appli au premier plan en contrôle complet ; noms de touches ; touche Windows = Explorateur', async () => {
  const ctx = ctxFor()
  await grantAll(ctx, ['Bloc-notes', 'code'])
  client.steps = []
  const t = await ComputerAction.execute({ action: 'type', text: 'Bonjour\nmonde' }, ctx)
  assert.match(t.output, /^Typed 13 characters in "Sans titre - Bloc-notes"/)
  assert.deepEqual(client.steps, [{ text: 'Bonjour\nmonde' }])
  client.steps = []
  await ComputerAction.execute({ action: 'key', text: 'Control+S Return', repeat: 2 }, ctx)
  assert.deepEqual(client.steps, [{ keys: ['ctrl', 's'] }, { sleep: 30 }, { keys: ['enter'] }, { sleep: 30 }, { keys: ['ctrl', 's'] }, { sleep: 30 }, { keys: ['enter'] }])
  assert.ok(client.events.some((e) => e.type === 'pill' && e.label === 'Touches : Ctrl+S Entrée'))
  await assert.rejects(ComputerAction.execute({ action: 'key', text: 'ctrl+frobnicate' }, ctx), /Unknown key "frobnicate"/)
  await assert.rejects(ComputerAction.execute({ action: 'key', text: 'win+r' }, ctx), /The Windows key acts on the Windows shell: .*has not been granted/)
  client.steps = []
  await ComputerAction.execute({ action: 'hold_key', text: 'shift', duration: 0.2 }, ctx)
  assert.deepEqual(client.steps, [{ keydown: 'shift' }, { sleep: 200 }, { keyup: 'shift' }])
  // Éditeur au premier plan : frappe refusée.
  client.foreground = WINDOWS[2]
  await assert.rejects(ComputerAction.execute({ action: 'type', text: 'x' }, ctx), /granted click-only .*: type is not allowed/)
})

test('défilement, glisser, survol, zoom, position du pointeur, presse-papiers, attente', async () => {
  const ctx = ctxFor()
  await grantAll(ctx, ['Bloc-notes'])
  await ComputerAction.execute({ action: 'screenshot' }, ctx)
  client.steps = []
  await ComputerAction.execute({ action: 'scroll', coordinate: [100, 100], scroll_direction: 'up', scroll_amount: 5 }, ctx)
  assert.deepEqual(client.steps.at(-1), { wheel: { dx: 0, dy: -5 } })
  client.steps = []
  await ComputerAction.execute({ action: 'left_click_drag', start_coordinate: [10, 10], coordinate: [110, 60] }, ctx)
  assert.deepEqual(client.steps.slice(0, 3), [{ move: [20, 20] }, { sleep: 60 }, { down: 'left' }])
  assert.deepEqual(client.steps.at(-1), { up: 'left' })
  assert.ok(client.steps.some((s) => s.move && s.move[0] === 220 && s.move[1] === 120))
  await ComputerAction.execute({ action: 'mouse_move', coordinate: [50, 50] }, ctx)
  const z = await ComputerAction.execute({ action: 'zoom', region: [0, 0, 100, 50] }, ctx)
  assert.deepEqual(client.requests.at(-1).args.rect, { x: 0, y: 0, width: 200, height: 100 })
  assert.equal(z.images.length, 1)
  assert.match((await ComputerAction.execute({ action: 'cursor_position' }, ctx)).output, /\[200, 150\]/)
  await ComputerAction.execute({ action: 'write_clipboard', text: 'collé' }, ctx)
  assert.match((await ComputerAction.execute({ action: 'read_clipboard' }, ctx)).output, /^Clipboard \(5 characters\):\ncollé$/)
  assert.match((await ComputerAction.execute({ action: 'wait', duration: 0.05 }, ctx)).output, /^Waited 0\.05 s\.$/)
})

test('pastille : évitement d’un clic qui tombe dessus ; arrêt (Arrêter / Échap) → fin du mode pastille', async () => {
  const ctx = ctxFor()
  await grantAll(ctx, ['code'])
  await ComputerAction.execute({ action: 'screenshot' }, ctx)
  assert.deepEqual(host.state.pill, PILL)
  // Point (1800, 40) physique = (900, 20) dans l'image : sur la pastille, dans VS Code.
  client.steps = []
  await ComputerAction.execute({ action: 'left_click', coordinate: [900, 20] }, ctx)
  const avoid = client.events.find((e) => e.type === 'pill' && e.avoid)
  assert.deepEqual(avoid.avoid, { x: 1800, y: 40 })
  assert.deepEqual(host.state.pill, { x: 20, y: 20, width: 240, height: 56 })
  assert.deepEqual(client.steps[0], { move: [1800, 40] })
  host.stop({ sessionId: ctx.sessionId })
  assert.deepEqual(client.events.at(-1), { type: 'pill', sessionId: ctx.sessionId, active: false, label: null })
})

test('petite vue : traversée par la souris, elle ne bouge pas pour un clic ; la fenêtre vérifiée est gardée pour la frappe', async () => {
  client.passthrough = true
  client.publish()
  const ctx = ctxFor()
  await ComputerAccess.execute({ apps: ['Bloc-notes', 'Visual Studio Code'] }, ctx)
  await ComputerAction.execute({ action: 'screenshot' }, ctx)
  // [860, 20] → 1720, 40 : sous la pastille.
  await ComputerAction.execute({ action: 'left_click', coordinate: [860, 20] }, ctx)
  assert.ok(client.steps.some((s) => s.move?.[0] === 1720 && s.move?.[1] === 40), 'le clic part au même endroit')
  assert.ok(!client.events.some((e) => e.avoid), 'la vue n’est pas écartée')
  await ComputerAction.execute({ action: 'type', text: 'abc' }, ctx)
  assert.equal(client.requests.filter((r) => r.op === 'input').at(-1).args.expect, 11)
})

test('la pastille est en place avant de lire la fenêtre au premier plan (frappe, arbre)', async () => {
  for (const [tool, input, label] of [[ComputerAction, { action: 'key', text: 'ctrl+s' }, 'Touches : Ctrl+S'], [ComputerReadScreen, {}, 'Lecture de l’écran']]) {
    client = new FakeClient()
    client.connect()
    // Hector est devant tant que sa fenêtre n'est pas réduite.
    const base = client.answer.bind(client)
    client.answer = (op, a) => (op === 'foreground' && !client.pill ? { window: WINDOWS[3] } : base(op, a))
    const ctx = ctxFor()
    await ComputerAccess.execute({ apps: ['Bloc-notes'] }, ctx)
    const r = await tool.execute(input, ctx)
    assert.match(r.output, /Bloc-notes/)
    assert.equal(client.events.find((e) => e.type === 'pill').label, label)
  }
})

test('sans accès accordé, une frappe refusée ne réduit pas la fenêtre', async () => {
  await assert.rejects(ComputerAction.execute({ action: 'type', text: 'x' }, ctxFor()))
  assert.ok(!client.events.some((e) => e.type === 'pill'))
})

test('attente : annoncée dans la pastille, coupée par l’arrêt du tour', async () => {
  const stop = new AbortController()
  const ctx = ctxFor({ signal: stop.signal })
  await ComputerAccess.execute({ apps: ['Bloc-notes'] }, ctx)
  await ComputerAction.execute({ action: 'screenshot' }, ctx)
  const started = Date.now()
  const waiting = ComputerAction.execute({ action: 'wait', duration: 20 }, ctx)
  setTimeout(() => stop.abort(), 50)
  await assert.rejects(waiting, /Interrupted/)
  assert.ok(Date.now() - started < 2000)
  assert.equal(client.events.filter((e) => e.type === 'pill').at(-1).label, 'Attente de 20 s')
})

test('pastille : une demande à l’utilisateur de la session qui pilote rend la fenêtre (la carte y est)', async () => {
  const ctx = ctxFor()
  await grantAll(ctx, ['notepad'])
  await ComputerAction.execute({ action: 'screenshot' }, ctx)
  assert.deepEqual(host.state.pill, PILL)
  const runtime = require('../utils/code/runtime')
  const pillOffs = () => client.events.filter((e) => e.type === 'pill' && !e.active).length
  const before = pillOffs()
  // Demande d'une autre session, ou simple événement de la session : la pastille reste.
  runtime.broadcast('autre-session', { type: 'permission_request', requestId: 'r0', tool: 'Bash' })
  runtime.broadcast(ctx.sessionId, { type: 'tool_progress', output: 'x' })
  assert.equal(pillOffs(), before)
  assert.deepEqual(host.state.pill, PILL)
  runtime.broadcast(ctx.sessionId, { type: 'permission_request', requestId: 'r1', tool: 'Bash' })
  assert.deepEqual(client.events.at(-1), { type: 'pill', sessionId: ctx.sessionId, active: false, label: null })
  assert.equal(await host.waitFor((st) => !st.pill, { timeoutMs: 1000 }), true)
  // L'action suivante remet la pastille.
  await ComputerAction.execute({ action: 'screenshot' }, ctx)
  assert.deepEqual(host.state.pill, PILL)
  runtime.broadcast(ctx.sessionId, { type: 'question_request', requestId: 'r2', questions: [] })
  assert.equal(await host.waitFor((st) => !st.pill, { timeoutMs: 1000 }), true)
  // « Agrandir » : la fenêtre publie la session agrandie, le serveur n'attend plus de pastille.
  client.expanded = ctx.sessionId
  client.publish()
  const t0 = Date.now()
  await ComputerAction.execute({ action: 'screenshot' }, ctx)
  assert.ok(Date.now() - t0 < 1000, 'pas d’attente de la pastille')
  client.expanded = null
  client.publish()
  assert.equal(normalizeState({ expanded: 'x'.repeat(300) }).expanded, null)
})

test('mode plan : capture et lecture permises, actions refusées', async () => {
  const ctx = ctxFor()
  await grantAll(ctx, ['Bloc-notes'])
  ctx.mode = 'plan'
  await ComputerAction.execute({ action: 'screenshot' }, ctx)
  await ComputerReadScreen.execute({}, ctx)
  await assert.rejects(ComputerAction.execute({ action: 'left_click', coordinate: [1, 1] }, ctx), /Plan mode is active/)
  await assert.rejects(ComputerApps.execute({ action: 'open', name: 'Bloc-notes' }, ctx), /Plan mode is active/)
  assert.match((await ComputerApps.execute({ action: 'windows' }, ctx)).output, /^Open windows \(front first\):\n- 11 "Sans titre - Bloc-notes" \(notepad\.exe, granted: full\)/)
})

test('ComputerReadScreen : arbre avec refs, valeurs et états ; appli non accordée refusée', async () => {
  const ctx = ctxFor()
  await assert.rejects(ComputerReadScreen.execute({}, ctx), /has not been granted/)
  await grantAll(ctx, ['Bloc-notes'])
  const r = await ComputerReadScreen.execute({}, ctx)
  assert.equal(r.output.split('\n').slice(0, 4).join('\n'), [
    'Window 11 "Sans titre - Bloc-notes" (notepad.exe, granted: full):',
    'ref_1 window "Sans titre - Bloc-notes"',
    '  ref_2 edit "Éditeur de texte" value="Bonjour" [focused]',
    '  ref_3 button "Enregistrer" [disabled]',
  ].join('\n'))
  assert.equal(client.requests.at(-1).args.filter, 'interactive')
})

test('ComputerApps : applis installées, ouverture (accès requis), premier plan, écrans', async () => {
  const ctx = ctxFor()
  assert.match((await ComputerApps.execute({ action: 'apps', query: 'paint' }, ctx)).output, /^Installed apps matching "paint":\n- Paint \(mspaint\.exe\)$/)
  await assert.rejects(ComputerApps.execute({ action: 'open', name: 'Paint' }, ctx), /has not been granted\. Request access with ComputerAccess \{"apps": \["mspaint"\]\}/)
  await grantAll(ctx, ['Bloc-notes'])
  assert.match((await ComputerApps.execute({ action: 'open', name: 'bloc' }, ctx)).output, /^Opened Bloc-notes: window 11/)
  await ComputerApps.execute({ action: 'focus', window: 11 }, ctx)
  assert.match((await ComputerApps.execute({ action: 'displays' }, ctx)).output, /^- display 0 \(primary\): 2000×1000 at \(0, 0\), scale 1$/)
})

test('registre : quatre outils différés sous Windows, désactivables, alias des noms de Claude', () => {
  const registry = require('../utils/code/tools')
  const set = registry.buildToolset({ settings: { code: {} }, platform: 'win32', toolSearch: 'always', shellInfo: { bash: null, powershell: null } })
  for (const name of ['ComputerAccess', 'ComputerApps', 'ComputerReadScreen', 'ComputerAction']) {
    assert.ok(set.byName[name], name)
    assert.ok(set.deferred.includes(name), `${name} différé`)
  }
  const off = registry.buildToolset({ settings: { code: { computerUse: false } }, platform: 'win32', shellInfo: { bash: null, powershell: null } })
  assert.ok(!Object.keys(off.byName).some((name) => /^Computer/.test(name)))
  const linux = registry.buildToolset({ settings: { code: {} }, platform: 'linux', shellInfo: { bash: null, powershell: null } })
  assert.ok(!Object.keys(linux.byName).some((name) => /^Computer/.test(name)))
  assert.equal(registry.resolveTool(set, 'request_access')?.name, 'ComputerAccess')
  for (const t of tools.tools) {
    assert.equal(t.kind, 'computer')
    assert.ok(/^[\x00-\x7F’…—×]*$/u.test(t.description), `${t.name} : description en anglais`)
  }
  assert.equal(require('../utils/code/permissions').decide({ tool: ComputerAction, input: { action: 'left_click' }, ctx: { mode: 'default', root: tmp, cwd: tmp } }).behavior, 'allow')
})
