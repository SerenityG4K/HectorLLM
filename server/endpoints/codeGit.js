'use strict'

// Panneau « Git » d'Hector Code (/api/code/git, contrat docs/contrat-git.md). Chaque route vise
// une session : le dépôt est celui de son dossier de travail (son worktree si elle en a un).
//   GET    /:id/status?stats=0      état du dépôt
//   GET    /:id/diff?path=&commit=  diff d'un fichier
//   GET    /:id/log?skip=&limit=    historique
//   GET    /:id/commits/:hash       un commit et ses fichiers
//   GET    /:id/branches            branches
//   POST   /:id/init | stage | unstage | discard | commit | identity | switch | fetch | pull |
//          push | remote | abort | continue
//   POST   /:id/message             flux SSE : message de commit rédigé par le modèle
// Les écritures répondent { result, status } : l'état du dépôt après l'opération.
// Erreurs : { error, code, detail? } en 400/404/409/503/504.

const fs = require('node:fs')
const { Router } = require('express')

const git = require('../utils/code/git')
const settings = require('../models/setting')
const runtime = require('../utils/code/runtime')
const { inferenceOptions } = require('../utils/inference')
const { codeDefaults } = require('../utils/code/settings')

const codeApi = () => require('./code').orchestration
const sessions = () => require('../models/codeSession')

const router = Router()

// Même protection que le terminal : un commit exécute des hooks, un envoi publie. Seul le
// client natif (sans en-tête Origin) y a droit, jamais une page web, même locale.
const ALLOWED_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d{1,5})?$/i
router.use((req, res, next) => {
  if (!ALLOWED_HOST.test(String(req.headers.host || ''))) return res.status(403).json({ error: 'Hôte non autorisé.' })
  if (req.headers.origin !== undefined) return res.status(403).json({ error: 'Origine non autorisée : git n’accepte que le client d’Hector.' })
  next()
})

function fail(res, err) {
  const status = Number.isInteger(err?.status) && err.status >= 400 && err.status < 600 ? err.status : 500
  if (status >= 500 && !(err instanceof git.GitError)) console.error('[git]', err)
  res.status(status).json({ error: err?.message || 'Erreur de git.', ...(err?.code ? { code: err.code } : {}), ...(err?.detail ? { detail: err.detail } : {}) })
}

const isDir = (p) => { try { return !!p && fs.statSync(p).isDirectory() } catch { return false } }

/** Session et dossier où git travaille. */
function target(req) {
  const session = codeApi().requireSession(req.params.id)
  const dir = [session.state?.worktree?.path, session.root].find(isDir)
  if (!dir) throw new git.GitError('not_found', 'Le dossier de cette session n’existe plus.', { status: 404 })
  return { session, dir }
}

const reading = (fn) => async (req, res) => {
  try {
    res.json(await fn(target(req), req))
  } catch (err) {
    fail(res, err)
  }
}

/**
 * Opération qui change le dépôt. `quiet` : refusée pendant un tour (elle changerait les
 * fichiers sous les pieds du modèle). `note` : ce que le modèle doit en savoir, joint au
 * prochain message de l'utilisateur.
 */
function writing(fn, { quiet = false, note = null } = {}) {
  return async (req, res) => {
    try {
      const t = target(req)
      if (quiet && runtime.isBusy(t.session.id)) throw new git.GitError('busy', 'Le modèle travaille dans ce dossier : attendez la fin de son tour, ou arrêtez-le.')
      let result
      try {
        result = (await fn(t, req.body || {})) ?? null
      } catch (err) {
        // Un conflit laisse l'opération en cours : le modèle doit le savoir aussi.
        if (err?.code === 'conflict' && quiet) {
          const n = (await git.status(t.dir, { stats: false }).catch(() => null))?.conflicts
          if (n) remember(t.session, `The user started a git operation from the Git panel and it stopped on conflicts in ${n} file(s). Run git status to see them.`)
        }
        throw err
      }
      const text = note?.(result, req.body || {})
      if (text) remember(t.session, text)
      res.json({ result, status: await git.status(t.dir) })
    } catch (err) {
      fail(res, err)
    }
  }
}

// Noms venus du dépôt (fichiers, branches, sujets) : entre guillemets, courts, sans rien qui
// puisse fermer le <system-reminder> où la note est placée ni passer pour une consigne à part.
const quoted = (s) => JSON.stringify(String(s || '').replace(/[<>\p{C}\p{Z}]+/gu, ' ').trim().slice(0, 200))
const listed = (paths) => `${paths.slice(0, 12).map(quoted).join(', ')}${paths.length > 12 ? ` and ${paths.length - 12} more` : ''}`

/** Note pour le modèle, livrée au début du prochain tour (utils/code/engine.js). Claude Code,
 * lui, regarde l'état de git tout seul. */
function remember(session, text) {
  if (session.engine === 'claude-code') return
  try {
    sessions().updateSessionState(session.id, (state) => ({ gitNotes: [...(Array.isArray(state.gitNotes) ? state.gitNotes : []), text].slice(-20) }))
  } catch { /* la note est un confort */ }
}

router.get('/:id/status', reading(({ dir }, req) => git.status(dir, { stats: req.query.stats !== '0' })))
router.get('/:id/diff', reading(({ dir }, req) => git.fileDiff(dir, { path: req.query.path, commit: req.query.commit || null })))
router.get('/:id/log', reading(({ dir }, req) => git.log(dir, { skip: req.query.skip, limit: req.query.limit })))
router.get('/:id/commits/:hash', reading(({ dir }, req) => git.commitDetail(dir, req.params.hash)))
router.get('/:id/branches', reading(({ dir }) => git.branches(dir)))

router.post('/:id/init', writing(({ dir }) => git.init(dir), { note: () => 'The user created a git repository in the project folder.' }))
router.post('/:id/stage', writing(({ dir }, b) => git.stage(dir, { paths: b.paths, all: b.all === true })))
router.post('/:id/unstage', writing(({ dir }, b) => git.unstage(dir, { paths: b.paths, all: b.all === true })))
router.post('/:id/identity', writing(({ dir }, b) => git.setIdentity(dir, b)))
router.post('/:id/remote', writing(({ dir }, b) => git.addRemote(dir, b)))
router.post('/:id/fetch', writing(({ dir }) => git.fetch(dir)))
router.post('/:id/commit', writing(({ dir }, b) => git.commit(dir, { message: b.message, all: b.all === true }), {
  note: (r) => `The user committed changes: ${r.short} ${quoted(r.subject)}.`,
}))
router.post('/:id/push', writing(({ dir }) => git.push(dir), { note: (r) => `The user pushed the branch ${quoted(r.branch)} to ${quoted(r.to)}.` }))
router.post('/:id/pull', writing(({ dir }, b) => git.pull(dir, { how: b.how }), {
  quiet: true,
  note: (r) => (r.changed ? `The user pulled ${r.commits} commit(s) from the remote repository: files on disk may have changed, read them again before you edit them.` : null),
}))
router.post('/:id/switch', writing(({ dir }, b) => git.switchTo(dir, { branch: b.branch, create: b.create === true }), {
  quiet: true,
  note: (r, b) => (b.create
    ? `The user created the branch ${quoted(r.branch)} from ${r.from ? quoted(r.from) : 'the current state'} and switched to it.`
    : `The user switched from ${r.from ? quoted(r.from) : 'the previous state'} to the branch ${quoted(r.branch)}: files on disk may have changed, read them again before you edit them.`),
}))
router.post('/:id/discard', writing(({ dir }, b) => git.discard(dir, { paths: b.paths, all: b.all === true }), {
  quiet: true,
  note: (r) => [
    r.restored.length ? `The user discarded the uncommitted changes of ${listed(r.restored)} (back to the last commit).` : '',
    r.removed.length ? `The user deleted the uncommitted new files ${listed(r.removed)}.` : '',
    'Do not redo these changes unless asked.',
  ].filter(Boolean).join(' '),
}))
router.post('/:id/abort', writing(({ dir }) => git.abortOperation(dir), { quiet: true, note: (r) => `The user aborted the ${r.kind} in progress.` }))
router.post('/:id/continue', writing(({ dir }) => git.continueOperation(dir), { quiet: true, note: (r) => `The user completed the ${r.kind} in progress.` }))

// POST /:id/message → flux SSE : { type: 'start' }, { type: 'token', text }… (raisonnement
// compris), puis { type: 'done', message } ou { type: 'error', message }. Fermer le flux arrête
// la rédaction.
router.post('/:id/message', async (req, res) => {
  let start
  try {
    const { session, dir } = target(req)
    if (session.engine === 'claude-code') throw new git.GitError('no_model', 'La rédaction du message n’est pas disponible pour les sessions Claude Code.', { status: 400 })
    const writer = require('../utils/code/gitMessage')
    const appSettings = settings.loadSettings()
    const provider = codeApi().requireProvider(codeApi().targetOf(session, appSettings))
    const [changes, contextLength] = await Promise.all([writer.pendingChanges(dir), codeApi().sessionContextLength(session, appSettings)])
    const prompt = writer.buildPrompt({ ...changes, requests: writer.requestsOf(sessions().listMessages(session.id)), budget: writer.budgetFor(contextLength) })
    // Paramètres d'inférence et raisonnement : ceux de la session (rien d'imposé par défaut).
    const code = { ...codeDefaults(), ...(appSettings.code || {}) }
    const options = inferenceOptions(appSettings, { temperature: code.temperature })
    if (session.reasoning && session.reasoning !== 'default') options.reasoning = session.reasoning
    start = { writer, provider, options, messages: [{ role: 'user', content: prompt }] }
  } catch (err) {
    return fail(res, err)
  }
  const abort = new AbortController()
  res.writeHead(200, { 'Content-Type': 'text/event-stream; charset=utf-8', 'Cache-Control': 'no-cache', Connection: 'keep-alive', 'X-Accel-Buffering': 'no' })
  res.flushHeaders?.()
  res.socket?.setNoDelay?.(true)
  const write = (chunk) => {
    if (res.writableEnded || res.destroyed) return
    try { res.write(chunk) } catch { /* client parti */ }
  }
  const send = (event) => write(`data: ${JSON.stringify(event)}\n\n`)
  res.on('close', () => { if (!res.writableEnded) abort.abort(new Error('Rédaction arrêtée.')) })
  const ping = setInterval(() => write(': ping\n\n'), 15000)
  ping.unref?.()
  send({ type: 'start' })
  let pending = ''
  let timer = null
  const flush = () => {
    clearTimeout(timer)
    timer = null
    if (pending) send({ type: 'token', text: pending })
    pending = ''
  }
  try {
    const raw = await require('../utils/code/btw').ask({
      provider: start.provider,
      messages: start.messages,
      options: start.options,
      signal: abort.signal,
      onToken: (t) => {
        pending += t
        if (!timer) timer = setTimeout(flush, 33)
      },
    })
    flush()
    const message = start.writer.cleanMessage(raw)
    if (message) send({ type: 'done', message })
    else send({ type: 'error', message: 'Le modèle n’a pas proposé de message.' })
  } catch (err) {
    flush()
    send({ type: 'error', message: abort.signal.aborted ? 'Rédaction arrêtée.' : err?.message || 'La rédaction a échoué.' })
  } finally {
    clearInterval(ping)
    res.end()
  }
})

module.exports = router
