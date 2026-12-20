'use strict'

// Outil Skill de Hector Code (repris de Claude Code) : charge dans la conversation les
// instructions d'un skill (SKILL.md, voir ../skills.js), ou les fait exécuter par un
// sous-agent quand l'en-tête demande « context: fork ». L'outil est construit à chaque
// tour par loadDynamicTools, car sa description liste les skills invocables par le
// modèle ; il n'existe pas quand il n'y en a aucun.

const skills = require('../skills')
const { toPosix } = require('../paths')

const DEFAULT_AGENT = 'general-purpose'
// Clés tolérées pour les arguments du skill.
const ARGS_ALIASES = ['arguments', 'argument', 'arg', 'argv', 'input', 'parameters', 'params']
// Une ligne de la liste des skills (description + when_to_use) ; au-delà, tronquée.
const MAX_LINE = 250

// --- Description ----------------------------------------------------------------------------

function skillLine(s) {
  const head = `- ${s.name}: `
  const tail = s.argumentHint ? ` (arguments: ${s.argumentHint})` : ''
  const desc = skills.oneLine(s.description)
  const when = s.whenToUse ? skills.oneLine(s.whenToUse) : ''
  const text = `${desc}${when ? ` (${when})` : ''}`
  return `${head}${skills.clip(text, Math.max(60, MAX_LINE - head.length - tail.length))}${tail}`
}

/**
 * Liste des skills sous un budget proportionnel au contexte (≈ 3 % des jetons : un modèle
 * local de 32k ne doit pas perdre sa fenêtre en descriptions) ; au-delà, noms seuls.
 */
function skillListing(list, contextLength) {
  const window = Number(contextLength) > 0 ? Number(contextLength) : 32768
  const budget = Math.max(2000, Math.min(16000, Math.round(window * 0.1)))
  const lines = []
  let used = 0
  let i = 0
  for (; i < list.length; i++) {
    const line = skillLine(list[i])
    if (used + line.length + 1 > budget) break
    lines.push(line)
    used += line.length + 1
  }
  if (i < list.length) {
    const names = []
    let size = 0
    let j = i
    for (; j < list.length && size < 2000; j++) {
      names.push(list[j].name)
      size += list[j].name.length + 2
    }
    const more = list.length - j
    lines.push(`- Also available (descriptions omitted for space; invoke them by exact name): ${names.join(', ')}${more > 0 ? `, and ${more} more` : ''}`)
  }
  return lines.join('\n')
}

function skillDescription(list, contextLength) {
  return `Execute a skill within the main conversation. Skills are packaged instructions written for this project or for this user (with optional supporting files: scripts, templates, references): they give you specialized procedures and domain knowledge for specific tasks.

When the user asks you to perform a task, check whether one of the available skills below matches it. When a skill matches the user's request, this is a BLOCKING REQUIREMENT: invoke it with this tool BEFORE generating any other response about the task, then follow the instructions it returns.

Available skills:
${skillListing(list, contextLength)}

How to invoke:
- skill: the skill name exactly as listed, without the slash (e.g. skill: "deploy").
- args: optional arguments, as the user would type them after /<name> (e.g. skill: "review-pr", args: "123").
- When the user refers to a "slash command" or to "/<something>" (e.g. "/deploy", "run /review-pr 42"), they mean a skill or a custom command: invoke it with this tool.

Important:
- NEVER mention or announce a skill without actually calling this tool.
- Do not invoke a skill that is already loaded in this conversation: when a previous Skill result ("Launching skill: <name>") or a /<name> message from the user (<command-name> tag) already contains its instructions, follow them directly.
- Do not use this tool for built-in commands (/help, /clear, /compact, /model, /config…): only the user can run them, by typing them.
- The result contains the skill's instructions (or, for a skill that runs in a subagent, the subagent's report): act on it right away.`
}

// --- Exécution --------------------------------------------------------------------------------

function inlineOutput(skill, rendered, args, forkNote) {
  return [
    [`Launching skill: ${skill.name}`, ...skills.baseLines(rendered)].join('\n'),
    rendered.content,
    ...rendered.notes,
    forkNote || '',
    `The skill "${skill.name}" is now loaded${args ? ` (arguments: ${args})` : ''}. Follow its instructions above now to complete the request. Do not call Skill again for "${skill.name}" in this conversation.`,
  ].filter(Boolean).join('\n\n')
}

function forkPrompt(skill, rendered, args) {
  return [
    `Run the skill "${skill.name}"${args ? ` with the arguments: ${args}` : ''}. Its instructions follow: carry them out with your tools, then write your report (what you did, what you found, and anything left undone).`,
    skills.baseLines(rendered).join('\n'),
    rendered.content,
    ...rendered.notes,
  ].filter(Boolean).join('\n\n')
}

/** Type de sous-agent d'un skill « context: fork » (nom canonique) et note éventuelle. */
function forkAgent(skill, root) {
  const wanted = skill.agent || DEFAULT_AGENT
  let getAgent = null
  try { ({ getAgent } = require('../agents')) } catch { return { name: wanted, note: '' } }
  const def = getAgent(wanted, root)
  if (def) return { name: def.name, note: '' }
  return { name: DEFAULT_AGENT, note: `The agent type "${wanted}" requested by this skill does not exist, so it ran in a ${DEFAULT_AGENT} subagent.` }
}

async function runForked(skill, rendered, args, ctx, root) {
  const agent = forkAgent(skill, root)
  const run = await ctx.runSubagent({
    description: `Skill ${skill.name}`,
    prompt: forkPrompt(skill, rendered, args),
    subagentType: agent.name,
    toolCallId: ctx.toolCallId,
  })
  const report = String(run?.text || '').trim()
  const parts = [`Skill "${skill.name}" ran in a ${agent.name} subagent (${run?.toolCalls || 0} tool calls).`]
  if (agent.note) parts.push(agent.note)
  parts.push(report
    ? `Its report:\n\n${report}`
    : `The subagent finished without writing a report. Check the result yourself, or Read ${toPosix(skill.path)} and follow the skill's instructions directly.`)
  if (run?.agentId) parts.push(`agentId: ${run.agentId} (use SendMessage with to: '${run.agentId}' to continue this agent)`)
  parts.push('Continue the request from this report. The user does not see it: give them the conclusions that matter yourself.')
  return parts.join('\n\n')
}

/** Commande personnalisée (.hector/commands…) invoquée par son nom : même traitement qu'un skill. */
function findCommand(name, root) {
  let list = []
  try { list = require('../commands').loadCustomCommands(root) } catch { return null }
  return skills.findByName(list, name)
}

function commandDisabled(cmd) {
  try {
    const { parseFrontmatter } = require('../commands')
    const fs = require('node:fs')
    const { data } = parseFrontmatter(fs.readFileSync(cmd.path, 'utf8'))
    return skills.isTrue(skills.pick(data, 'disable-model-invocation'))
  } catch {
    return false
  }
}

function unknownSkillError(requested, list) {
  const builtin = skills.builtinCommand(requested)
  if (builtin) {
    return new Error(`/${builtin.name} is a built-in command of Hector Code, not a skill: only the user can run it, by typing /${builtin.name}. Continue the task with your other tools.`)
  }
  const names = list.filter((s) => !s.disableModelInvocation).map((s) => s.name)
  return new Error(names.length
    ? `Unknown skill: "${requested}". Available skills: ${names.join(', ')}. Call Skill again with one of these exact names, or continue without a skill.`
    : `Unknown skill: "${requested}". No skill can be invoked in this project: continue with your other tools.`)
}

function disabledError(name, argumentHint) {
  return new Error(`The skill "${name}" can only be invoked by the user (its file sets disable-model-invocation: true). Do not call it with this tool: if it fits the request, tell the user they can run it by typing /${name}${argumentHint ? ` ${argumentHint}` : ''}; otherwise continue with your other tools.`)
}

// --- Outil ------------------------------------------------------------------------------------

/** Arguments en texte : liste → « a "b c" », objet → ses valeurs. */
function argsText(value) {
  const quote = (v) => {
    const t = typeof v === 'string' ? v : JSON.stringify(v)
    return /\s/.test(t) || t === '' ? JSON.stringify(t) : t
  }
  if (Array.isArray(value)) return value.map(quote).join(' ')
  if (value && typeof value === 'object') return Object.values(value).map(quote).join(' ')
  if (typeof value === 'number' || typeof value === 'boolean') return String(value)
  return value
}

/**
 * Outil Skill pour une liste de skills invocables par le modèle.
 * @param {object[]} list  skills (listSkills) sans disable-model-invocation
 * @param {{ root?: string, contextLength?: number }} opts
 */
function skillTool(list, { root = null, contextLength = null } = {}) {
  return {
    name: 'Skill',
    label: 'Skill',
    kind: 'meta',
    readOnly: true,
    description: skillDescription(list, contextLength),
    inputSchema: {
      type: 'object',
      properties: {
        skill: { type: 'string', minLength: 1, description: 'The skill name, exactly as listed (e.g. "deploy"). No leading slash needed.' },
        args: { type: 'string', description: 'Optional arguments for the skill, as the user would type them after /<name>.' },
      },
      required: ['skill'],
      additionalProperties: false,
    },
    aliases: {
      name: 'skill', skill_name: 'skill', skillName: 'skill', command: 'skill', slash_command: 'skill', slashCommand: 'skill', command_name: 'skill',
      ...Object.fromEntries(ARGS_ALIASES.map((k) => [k, 'args'])),
    },
    normalize(args) {
      if (typeof args.skill === 'string') {
        let s = args.skill.trim().replace(/^["'`]+|["'`]+$/g, '').trim()
        // « /deploy prod » : nom et arguments dans le même champ.
        const m = /^\/+(\S+)(?:\s+([\s\S]*))?$/.exec(s)
        if (m) {
          s = m[1]
          const rest = (m[2] || '').trim()
          const given = ['args', ...ARGS_ALIASES].some((k) => args[k] != null && args[k] !== '')
          if (rest && !given) args.args = rest
        }
        args.skill = s
      }
      // Premier passage : clés brutes (« arguments », « argv »…) ; second : clés canoniques.
      for (const key of ['args', ...ARGS_ALIASES]) {
        if (!(key in args)) continue
        if (args[key] == null) delete args[key]
        else args[key] = typeof args[key] === 'string' ? args[key].trim() : argsText(args[key])
      }
      return args
    },
    async execute(input, ctx = {}) {
      const projectRoot = ctx.projectRoot || ctx.root || root
      const requested = String(input.skill || '').trim()
      let args = typeof input.args === 'string' ? input.args.trim() : ''
      const all = skills.listSkills(projectRoot)
      let skill = skills.findByName(all, requested)
      if (!skill && /\s/.test(requested)) {
        // « deploy prod » : le nom suivi des arguments.
        const [first, ...rest] = requested.split(/\s+/)
        skill = skills.findByName(all, first)
        if (skill) args = [rest.join(' '), args].filter(Boolean).join(' ')
      }

      if (!skill) {
        const cmd = findCommand(requested, projectRoot)
        if (!cmd) throw unknownSkillError(requested, all)
        if (commandDisabled(cmd)) throw disabledError(cmd.name, cmd.argumentHint)
        const { expandCommand } = require('../commands')
        return {
          output: [
            `Launching command: /${cmd.name}`,
            expandCommand(cmd.body, args),
            `The command "/${cmd.name}" is now loaded${args ? ` (arguments: ${args})` : ''}. Follow its instructions above now to complete the request. Do not call Skill again for "${cmd.name}" in this conversation.`,
          ].join('\n\n'),
          display: { skill: cmd.name, args, description: cmd.description, path: cmd.path, source: cmd.source },
        }
      }

      if (skill.disableModelInvocation) throw disabledError(skill.name, skill.argumentHint)
      const display = { skill: skill.name, args, description: skill.description, path: skill.path, source: skill.source }
      const rendered = skills.renderSkill(skill, args, { sessionId: ctx.sessionId || '', shellInfo: ctx.shellInfo || null })
      if (skill.context === 'fork') {
        // Un sous-agent ne lance pas d'autre sous-agent : il suit le skill lui-même.
        if (typeof ctx.runSubagent === 'function' && !ctx.isSubagent) {
          return { output: await runForked(skill, rendered, args, ctx, projectRoot), display }
        }
        const note = ctx.isSubagent
          ? 'This skill normally runs in a separate subagent; you are already a subagent, so carry out its instructions yourself.'
          : 'This skill normally runs in a separate subagent, which is not available here: carry out its instructions yourself.'
        return { output: inlineOutput(skill, rendered, args, note), display }
      }
      return { output: inlineOutput(skill, rendered, args, ''), display }
    },
  }
}

/**
 * Outils dynamiques (tools/index.js) : l'outil Skill s'il existe au moins un skill
 * invocable par le modèle, sinon rien.
 * @param {{ projectRoot?, root?, contextLength? }} env
 */
async function loadDynamicTools(env = {}) {
  const root = env.projectRoot || env.root || null
  const list = skills.listSkills(root).filter((s) => !s.disableModelInvocation)
  if (!list.length) return []
  return [skillTool(list, { root, contextLength: env.contextLength })]
}

// `tools` vide : l'outil n'est fourni que par loadDynamicTools (sa description dépend des skills).
module.exports = { tools: [], loadDynamicTools, skillTool, skillDescription, skillListing }
