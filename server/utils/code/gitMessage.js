'use strict'

// Message de commit rédigé par le modèle de la session (panneau « Git », bouton « Rédiger ») :
// il lit les changements qui partiraient dans le commit, les derniers messages du dépôt (pour
// leur langue et leur style) et ce que l'utilisateur a demandé dans la session (pour le
// pourquoi). Il n'a aucun outil, et rien n'entre dans la conversation.

const git = require('./git')
const context = require('./context')

const MAX_CHARS = 120000
const MAX_FILE_CHARS = 16000
const MAX_LISTED = 200
// Fichiers générés : leur nom suffit, leur contenu noierait le reste.
const GENERATED_RE = /(?:^|\/)(?:package-lock\.json|npm-shrinkwrap\.json|yarn\.lock|pnpm-lock\.yaml|bun\.lockb?|Cargo\.lock|poetry\.lock|uv\.lock|composer\.lock|Gemfile\.lock|go\.sum)$|\.min\.(?:js|css)$|\.map$/i

const VERB = { added: 'added', untracked: 'added', deleted: 'deleted', renamed: 'renamed', copied: 'copied' }

/** Le contenu de ce fichier peut-il être donné au modèle ? (l'ancien nom compte aussi) */
const readable = (f) => [f.path, f.oldPath].every((p) => !p || (!git.looksSecret(p) && !GENERATED_RE.test(p)))

/**
 * Découpe un diff de plusieurs fichiers : [{ path, text }]. Seuls restent ceux de `files`
 * reconnus à leur en-tête et lisibles : un morceau dont on ne sait pas de quel fichier il vient
 * pourrait être un fichier à secrets, il est laissé de côté.
 */
function splitDiff(text, files) {
  const known = new Map(files.map((f) => [f.path, f]))
  return text.split(/^(?=diff --git )/m).filter((p) => p.startsWith('diff --git ')).flatMap((part) => {
    const head = part.split(/^@@ /m)[0]
    const name = /^\+\+\+ b\/(.+?)\t?\r?$/m.exec(head) || /^--- a\/(.+?)\t?\r?$/m.exec(head)
    const f = name && known.get(name[1])
    return f && readable(f) ? [{ path: f.path, text: part.trimEnd() }] : []
  })
}

/** Changements qui partiraient dans le commit : { files, parts } (cochés, sinon tous). */
async function pendingChanges(dir) {
  const { root } = await git.requireRepo(dir)
  const { head, files, guards } = await git.rawStatus(root)
  const staged = files.filter((f) => f.staged !== 'none')
  const list = staged.length ? staged : files
  if (!list.length) throw new git.GitError('nothing', 'Il n’y a aucun changement à décrire.')
  const base = await git.headOrEmpty(root, head.oid)
  const args = [...guards, ...git.DIFF_ARGS, ...(staged.length ? ['--cached'] : []), base]
  const r = await git.run(root, args)
  if (!r.ok && r.code !== 'EMAXBUFFER') throw git.failure(r, 'Les changements sont illisibles.')
  const parts = r.ok ? splitDiff(r.stdout, list) : []
  if (!staged.length) {
    for (const f of files.filter((x) => x.status === 'untracked' && !x.folder).slice(0, MAX_LISTED)) {
      if (!readable(f)) continue
      const content = await git.readNew(root, f.path)
      if (content.text) parts.push({ path: f.path, text: `new file ${f.path}\n${content.text.slice(0, MAX_FILE_CHARS * 2).split(/\r?\n/).map((l) => `+${l}`).join('\n')}` })
    }
  }
  const recent = await git.run(root, ['log', '-8', '--no-merges', '--format=%s'])
  return { files: list, parts, branch: head.branch, recent: recent.ok ? recent.stdout.trim() : '' }
}

function clip(text, max) {
  return text.length > max ? `${text.slice(0, max)}\n[... diff cut here: ${text.length - max} more characters]` : text
}

/**
 * Consigne complète. Les petits fichiers passent d'abord entiers ; ce qui ne tient pas dans
 * `budget` caractères est coupé, et chaque fichier reste au moins nommé.
 */
function buildPrompt({ files, parts, branch, recent, requests = [], budget = MAX_CHARS }) {
  const names = files.slice(0, MAX_LISTED).map((f) => `- ${VERB[f.status] || 'modified'}: ${f.oldPath ? `${f.oldPath} -> ` : ''}${f.path}`)
  if (files.length > MAX_LISTED) names.push(`- ... and ${files.length - MAX_LISTED} more files`)
  const usable = parts.filter((p) => !git.looksSecret(p.path) && !GENERATED_RE.test(p.path)).sort((a, b) => a.text.length - b.text.length)
  const diffs = []
  let left = Math.max(0, budget)
  usable.forEach((p, i) => {
    if (left < 200) return
    const text = clip(p.text, Math.min(MAX_FILE_CHARS, Math.max(200, Math.floor(left / (usable.length - i)))))
    diffs.push(text)
    left -= text.length
  })
  const sections = [
    `Write the git commit message for the changes below.

- Say what the changes accomplish and why, not a list of the files: "add" means a wholly new feature, "update" an enhancement to an existing one, "fix" a bug fix.
- First line: a summary of at most 72 characters, without a final period. If the change needs more explanation, leave a blank line and then write a few short lines or bullet points. A small change needs only the first line.
- ${recent ? 'Use the language and the style of the recent commit messages of this repository.' : 'This repository has no commit yet: write the message in French, unless the user\'s requests below are in another language.'}
- Describe only what the diff shows. Do not invent anything, and do not mention that you wrote the message.
- Reply with the commit message only: no introduction, no quotes, no code block.`,
    branch ? `<branch>${branch}</branch>` : '',
    recent ? `<recent_commits>\n${recent}\n</recent_commits>` : '',
    requests.length ? `<user_requests>\nWhat the user asked for in this session, most recent last (for the why; ignore what has nothing to do with the diff):\n${requests.map((r) => `- ${r}`).join('\n')}\n</user_requests>` : '',
    `<files>\n${names.join('\n')}\n</files>`,
    diffs.length ? `<diff>\n${diffs.join('\n\n')}\n</diff>` : '',
    'Commit message:',
  ]
  return sections.filter(Boolean).join('\n\n')
}

/** Dernières demandes de l'utilisateur, courtes et sur une ligne. */
function requestsOf(messages) {
  return messages
    .filter((m) => m.role === 'user' && ['prompt', 'orchestrator'].includes(m.kind || 'prompt'))
    .map((m) => context.stripThink(String(m.display ?? m.content ?? '')).replace(/<system-reminder>[\s\S]*?(?:<\/system-reminder>|$)/g, '').replace(/\s+/g, ' ').trim())
    .filter(Boolean)
    .slice(-4)
    .map((t) => (t.length > 400 ? `${t.slice(0, 400)}…` : t))
}

/** Réponse du modèle → message seul (sans raisonnement, bloc de code, guillemets ni annonce). */
function cleanMessage(raw) {
  let t = context.stripThink(String(raw || '')).replace(/\r\n/g, '\n').trim()
  const fence = /```[\w-]*\n([\s\S]*?)\n?```/.exec(t)
  if (fence) t = fence[1].trim()
  t = t.replace(/^(?:\*\*)?(?:commit message|message de commit)(?:\*\*)?\s*:\s*(?:\*\*)?\s*/i, '')
  const lines = t.split('\n').map((l) => l.trimEnd())
  const first = lines[0]?.match(/^(["'`«])\s*(.+?)\s*(["'`»])$/)
  if (first && lines.length === 1) lines[0] = first[2]
  return lines.join('\n').replace(/\n{3,}/g, '\n\n').trim()
}

/** Caractères de diff qu'un contexte permet (la moitié du contexte, ~3 caractères par jeton). */
function budgetFor(contextLength) {
  return Math.min(MAX_CHARS, Math.max(3000, Math.floor((Number(contextLength) || 32768) * 1.5)))
}

module.exports = { pendingChanges, buildPrompt, requestsOf, cleanMessage, budgetFor, splitDiff }
