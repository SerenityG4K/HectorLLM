'use strict'
const fs = require('node:fs')
const path = require('node:path')
const { randomUUID } = require('node:crypto')
const { dataDir } = require('./database')
const conversations = require('../models/conversation')
const settings = require('../models/setting')
const { providerFromConfig } = require('./AiProviders')
const { getTools, TOOL_PROMPT } = require('./tools')
const { runChat } = require('./tools/run')
const { saveArtifact } = require('./tools/storage')
const active = new Map()
const runtime = require('./runtimeState')
function location() { fs.mkdirSync(dataDir(), { recursive: true }); return path.join(dataDir(), 'research-jobs.json') }
function readJobs() { try { return JSON.parse(fs.readFileSync(location(), 'utf8')) } catch { return [] } }
function writeJobs(jobs) { const p = location(); fs.writeFileSync(p + '.tmp', JSON.stringify(jobs)); fs.renameSync(p + '.tmp', p) }
function update(id, patch) { const jobs = readJobs(); const job = jobs.find((j) => j.id === id); if (job) { Object.assign(job, patch); writeJobs(jobs) } return job }
function list(conversationId) {
  const jobs = readJobs()
  let changed = false
  for (const job of jobs) if (job.status === 'running' && !active.has(job.id)) { job.status = 'interrupted'; job.error = 'Recherche interrompue par la fermeture de l’application.'; changed = true }
  if (changed) writeJobs(jobs)
  return jobs.filter((j) => j.conversationId === conversationId)
}
function start({ conversationId, messageId, toolCallId }) {
  const conv = conversations.getConversation(conversationId)
  if (!conv || conv.closedAt) throw new Error('Conversation introuvable ou clôturée.')
  const event = conv.messages.find((m) => m.id === messageId)?.toolEvents.find((e) => e.id === toolCallId)
  if (event?.result?.widget?.type !== 'research') throw new Error('Proposition de recherche introuvable.')
  const cfg = settings.loadSettings()
  if (!getTools(cfg).some((t) => t.name === 'suggest_research')) throw new Error('Activez la recherche approfondie, la recherche web et la lecture web.')
  const jobs = list(conversationId)
  const existing = jobs.find((j) => j.toolCallId === toolCallId && ['running', 'complete'].includes(j.status))
  if (existing) return existing
  if (active.size) throw new Error('Une recherche est déjà en cours. Attendez sa fin ou annulez-la.')
  const providerConfig = settings.getProvider(cfg.activeProviderId)
  if (!providerConfig || !cfg.activeModel) throw new Error('Modèle actif requis.')
  const job = { id: randomUUID(), conversationId, toolCallId, status: 'running', topic: event.result.widget.topic, scope: event.result.widget.scope, startedAt: Date.now(), steps: 0 }
  const controller = new AbortController()
  active.set(job.id, controller)
  writeJobs([...readJobs(), job])
  runtime.beginChat()
  execute(job, cfg, providerConfig, controller).catch((error) => update(job.id, { status: controller.signal.aborted ? 'cancelled' : 'error', error: controller.signal.aborted ? 'Recherche annulée.' : error.message, finishedAt: Date.now() })).finally(() => { active.delete(job.id); runtime.endChat() })
  return job
}
async function execute(job, cfg, providerConfig, controller) {
  let content = ''
  const events = []
  const journal = []
  await runChat({
    provider: providerFromConfig(providerConfig, cfg.activeModel),
    messages: [{ role: 'system', content: TOOL_PROMPT + '\nResearch the topic using several independent web sources. Read the sources, compare findings, cite exact URLs, identify uncertainty. Write a sourced report in the user language. Do not invent sources. Finish as soon as evidence is sufficient; no artificial waiting.' }, { role: 'user', content: job.topic + '\n' + job.scope }],
    // Sujet et périmètre sont écrits par le modèle : seules comptent les adresses de la discussion.
    sources: conversations.getHistory(job.conversationId),
    tools: getTools(cfg).filter((t) => ['web_search', 'web_fetch'].includes(t.name)),
    context: { conversationId: job.conversationId, settings: cfg, getSettings: settings.loadSettings, userContent: job.topic },
    signal: AbortSignal.any([controller.signal, AbortSignal.timeout(10 * 60 * 1000)]), maxCalls: 24, maxRounds: 16, journal,
    onToken: (token) => { content += token }, onTool: (e) => { const index = events.findIndex((v) => v.id === e.id); if (index < 0) events.push(e); else events[index] = e; update(job.id, { steps: events.filter((v) => v.status !== 'running').length }) },
  })
  const sources = new Set(events.filter((e) => e.name === 'web_fetch' && e.status === 'success' && e.result?.content).map((e) => new URL(e.result.url).hostname))
  if (sources.size < 2) throw new Error('La recherche n’a pas consulté au moins deux sites distincts. Aucun rapport présenté comme multisource ; vous pouvez relancer.')
  const report = content.replace(/<think>[\s\S]*?<\/think>/gi, '').trim()
  if (!report) throw new Error('Le modèle n’a pas rédigé de rapport.')
  if (!conversations.getConversation(job.conversationId)) throw new Error('La conversation a été supprimée.')
  const file = saveArtifact(job.conversationId, `research/${job.id}.md`, report)
  const id = 'research_' + job.id
  conversations.addMessage({ id, conversationId: job.conversationId, role: 'assistant', content: report })
  events.push({ id: randomUUID(), name: 'present_files', label: 'Rapport de recherche', status: 'success', result: { files: [file] } })
  conversations.updateMessageTools(job.conversationId, id, events, journal)
  conversations.touchConversation(job.conversationId)
  update(job.id, { status: 'complete', finishedAt: Date.now(), file, messageId: id })
}
function cancel(id) { const controller = active.get(id); if (controller) controller.abort(); return !!controller }
module.exports = { start, list, cancel }
