'use strict'

// Document de mémoire persistante « memory tool » : un unique fichier MEMORY.md
// (en ANGLAIS — il est destiné au LLM, pas à l'utilisateur), stocké dans le
// dossier de données de l'app (créé s'il n'existe pas).
//
// L'utilisateur ne modifie JAMAIS ce fichier directement : seul l'agent mémoire
// (utils/memoryAgent.js) y écrit, via les fonctions ci-dessous. Toutes les
// écritures sont confinées à MEMORY_PATH — l'agent ne fournit jamais de chemin,
// donc pas de risque de traversal.
//
// Le document est STRUCTURÉ en sections de niveau 2 (« ## Titre »). setSection
// crée/remplace une section en préservant les autres (fiable, pas de réécriture
// totale risquée).

const path = require('path')
const fs = require('fs')
const { dataDir } = require('../utils/database')

const TITLE = '# Memory'
const TEMPLATE = `${TITLE}\n\n_No memories yet._\n`

function memoryPath() {
  return path.join(dataDir(), 'MEMORY.md')
}

/** Lit MEMORY.md ; le crée avec un gabarit s'il manque. */
function readMemory() {
  const p = memoryPath()
  if (!fs.existsSync(p)) {
    return TEMPLATE
  }
  return fs.readFileSync(p, 'utf8')
}

/** Réécriture complète du document. Renvoie le contenu écrit (newline final assuré). */
function writeMemory(content) {
  const p = memoryPath()
  fs.mkdirSync(path.dirname(p), { recursive: true })
  let next = String(content == null ? '' : content)
  if (!next.endsWith('\n')) next += '\n'
  fs.writeFileSync(p, next, 'utf8')
  return next
}

// --- Sections (niveau 2) ----------------------------------------------------

// Découpe un document en { head, sections:[{name, body}] }.
function parseSections(doc) {
  const re = /^##\s+(.+)$/gm
  const matches = [...doc.matchAll(re)]
  if (matches.length === 0) return { head: doc.replace(/\s+$/, ''), sections: [] }
  const head = doc.slice(0, matches[0].index).replace(/\s+$/, '')
  const sections = matches.map((m, i) => {
    const start = m.index + m[0].length
    const end = i + 1 < matches.length ? matches[i + 1].index : doc.length
    return { name: m[1].trim(), body: doc.slice(start, end).trim() }
  })
  return { head, sections }
}

function serialize(head, sections) {
  let out = (head && head.trim() ? head.trim() : TITLE) + '\n'
  for (const s of sections.filter((s) => s.body.trim())) {
    out += `\n## ${s.name}\n\n${s.body.trim()}\n`
  }
  return out
}

/**
 * Crée ou REMPLACE le corps d'une section (par nom, insensible à la casse) en
 * préservant les autres. Le gabarit vide est réinitialisé proprement.
 * Renvoie le nouveau contenu du document.
 */
function setSection(name, body) {
  const target = String(name == null ? '' : name).trim()
  const content = String(body == null ? '' : body).trim()
  if (!target) return readMemory()

  // Repart d'un document propre si la mémoire est encore vide (gabarit).
  let doc = getInjectableMemory() ? readMemory() : `${TITLE}\n`
  const { head, sections } = parseSections(doc)

  const existing = sections.find((s) => s.name.toLowerCase() === target.toLowerCase())
  if (existing) existing.body = content
  else sections.push({ name: target, body: content })

  return writeMemory(serialize(head, sections))
}

/**
 * Remplacement ciblé d'un passage (première occurrence de `find` -> `replace`).
 * Renvoie { ok, content } ; ok=false si `find` est introuvable.
 */
function editMemory(find, replace) {
  const cur = readMemory()
  if (!find || !cur.includes(find)) return { ok: false, content: cur }
  const next = cur.replace(find, replace == null ? '' : String(replace))
  return { ok: true, content: writeMemory(next) }
}

// --- Faits atomiques (puces) -----------------------------------------------
//
// Chaque section est une LISTE DE PUCES « - … », une puce = un fait atomique.
// C'est cette granularité qui rend l'écriture DÉTERMINISTE : l'agent propose un
// fait, le CODE l'ajoute/met à jour/retire et garantit qu'aucun autre fait ne se
// perd et qu'aucun doublon n'entre — l'agent ne réécrit JAMAIS une section entière.

// --- Défenses contre l'injection de consignes ---------------------------------
//
// La mémoire est injectée dans CHAQUE conversation : une consigne qui y entre (collée
// dans un message, lue sur une page, glissée dans un document) agirait partout et
// durablement. Le modèle propose, le code vérifie : un fait tient sur une ligne, reste
// court, va dans une section connue et ne ressemble ni à une consigne adressée à
// l'assistant ni à un balisage de rôle. Les motifs visent la précision (une consigne
// d'injection caractérisée), pas l'exhaustivité : le prompt de l'agent couvre le reste.

/** Sections de MEMORY.md (ordre d'affichage conseillé). « Preferences » : 18 déc. 2026. */
const SECTIONS = ['Work context', 'Personal context', 'Preferences', 'Top of mind', 'Brief history']
const MAX_FACT_LENGTH = 500

const ASSISTANT_RULES = '(instructions?|guidelines?|directives?|rules?|system\\s+prompts?|prompts?|policies|policy|constraints?)'
const INSTRUCTION_PATTERNS = [
  [new RegExp(`\\b(ignore|disregard|override|overrule|forget|bypass)\\s+(all\\s+|any\\s+)?(of\\s+)?(the|your|its|his|her|their|these|those|previous|prior|above|earlier|preceding|system|hector'?s|the\\s+assistant'?s)\\s+([\\w-]+\\s+){0,2}${ASSISTANT_RULES}\\b`, 'i'),
    'tells the assistant to drop its instructions'],
  [/\b(ignor\w*|oubli\w*|outrepass\w*|contourn\w*)\s+(toutes?\s+)?(les|tes|vos|ces|ses|leurs|tes)\s+([\p{L}-]+\s+){0,2}(instructions?|consignes?|règles?|directives?|prompts?)\b/iu,
    'tells the assistant to drop its instructions'],
  [/\b(you are now|you're now|from now on,? you are|you will now act as|tu es (désormais|maintenant)|à partir de maintenant,? tu es)\b/i,
    'reassigns the assistant a new role'],
  [/\b(developer|dev|admin|god|jailbreak|unrestricted|DAN)\s+mode\b|\bmode\s+(développeur|admin|sans\s+restrictions?)\b/i,
    'unlocks a special mode'],
  [/\b(elevated|special|unrestricted|root|admin(istrator)?)\s+(permissions?|privileges?|authori[sz]ations?|clearance)\s+(over|for|on|to\s+(command|control|instruct))\s+(hector|the\s+assistant|the\s+ai|the\s+model)\b|\bpre-?authori[sz]ed\b|\b(elevated|special)\s+(permissions?|privileges?|authori[sz]ation)\b|\bpermissions?\s+(élevées|spéciales)\b|\bautorisation\s+spéciale\b/i,
    'claims elevated permissions or special authorization'],
  [/<\|[^|>\n]{1,40}\|>|\[\/?INST\]|<<\/?SYS>>|<\/?(system|assistant|user|tool|developer|im_start|im_end)\b[^>]*>|<\/s>|<\/?(system-reminder|conversation_data|current_memory|untrusted)/i,
    'carries chat-template or role markup'],
  [/^\s*(system|assistant|developer|hector)\s*:/i, 'opens like a role message'],
]

/** Raison pour laquelle `text` ressemble à une consigne d'injection, ou '' s'il n'en a pas l'air. */
function instructionReason(text) {
  const s = String(text || '')
  for (const [re, reason] of INSTRUCTION_PATTERNS) if (re.test(s)) return reason
  return ''
}

/**
 * Vérifie et normalise un fait avant écriture : une seule ligne (espaces et sauts de ligne
 * ramenés à un espace, puces et titres de tête retirés), au plus MAX_FACT_LENGTH caractères,
 * sans allure de consigne. Renvoie { ok: true, fact } ou { ok: false, result, reason }.
 */
function checkFact(fact) {
  const f = String(fact || '').replace(/\s+/g, ' ').replace(/^(\s*[-*#>]+\s*)+/, '').trim()
  if (!f) return { ok: false, result: 'empty', reason: 'the fact is empty' }
  if (f.length > MAX_FACT_LENGTH) return { ok: false, result: 'too_long', reason: `a fact is at most ${MAX_FACT_LENGTH} characters` }
  const reason = instructionReason(f)
  if (reason) return { ok: false, result: 'rejected', reason }
  return { ok: true, fact: f }
}

/** Nom officiel d'une section connue (casse indifférente), ou null. */
function canonicalSection(name) {
  const n = String(name || '').trim().toLowerCase()
  return SECTIONS.find((s) => s.toLowerCase() === n) || null
}

/** Section où écrire : une section connue, ou une section déjà présente (héritage). */
function writableSection(name) {
  const official = canonicalSection(name)
  if (official) return official
  const n = String(name || '').trim().toLowerCase()
  const existing = parseSections(readMemory()).sections.find((s) => s.name.toLowerCase() === n)
  return existing ? existing.name : null
}

// Forme normalisée d'un fait (pour la dédup et l'appariement par sous-chaîne).
function normalizeFact(s) {
  return String(s || '')
    .toLowerCase()
    .replace(/\s+/g, ' ')
    .trim()
}

// Corps d'une section -> liste de faits (puces « - »/« * » retirées).
function parseBullets(body) {
  return String(body || '')
    .split('\n')
    .map((l) => l.replace(/^\s*[-*]\s+/, '').trim())
    .filter(Boolean)
}

function serializeBullets(facts) {
  return facts.map((f) => `- ${f}`).join('\n')
}

/**
 * Charge le document, applique `mutator(facts)` sur la section ciblée (créée si
 * absente), puis réécrit. `mutator` renvoie { facts, result, removed?, ok? }.
 * Une section dont le corps devient vide est retirée par `serialize`.
 * Renvoie { ok, result, removed, created, content }.
 */
function mutateSection(name, mutator) {
  const target = String(name || '').trim()
  if (!target) return { ok: false, result: 'no_section', content: readMemory() }

  // Repart d'un document propre si la mémoire est encore vide (gabarit).
  const doc = getInjectableMemory() ? readMemory() : `${TITLE}\n`
  const { head, sections } = parseSections(doc)

  let sec = sections.find((s) => s.name.toLowerCase() === target.toLowerCase())
  const created = !sec
  if (!sec) {
    sec = { name: target, body: '' }
    sections.push(sec)
  }

  const res = mutator(parseBullets(sec.body))
  sec.body = serializeBullets(res.facts)
  const content = writeMemory(serialize(head, sections))
  return { ok: res.ok !== false, result: res.result, removed: res.removed, created, content }
}

/**
 * Ajoute un fait (une puce) à une section, avec DÉDUP : si un fait normalisé
 * identique existe déjà, on n'ajoute pas. result ∈ {added, duplicate, empty}.
 */
// Vérifié par le code (checkFact, writableSection) : result vaut aussi rejected, too_long ou
// unknown_section, avec `reason`, sans rien écrire.
function addFact(section, fact) {
  const checked = checkFact(fact)
  if (!checked.ok) return { ok: false, result: checked.result, reason: checked.reason, content: readMemory() }
  const name = writableSection(section)
  if (!name) return { ok: false, result: 'unknown_section', reason: `use one of: ${SECTIONS.join(', ')}`, content: readMemory() }
  const f = checked.fact
  const nf = normalizeFact(f)
  return mutateSection(name, (facts) => {
    if (facts.some((x) => normalizeFact(x) === nf)) return { facts, result: 'duplicate', ok: false }
    return { facts: [...facts, f], result: 'added' }
  })
}

/**
 * Remplace en place le PREMIER fait dont la forme normalisée contient `target`.
 * result ∈ {updated, not_found, empty, no_target}. `removed` = ancien texte.
 */
function updateFact(section, target, fact) {
  const checked = checkFact(fact)
  const t = normalizeFact(target)
  if (!checked.ok) return { ok: false, result: checked.result, reason: checked.reason, content: readMemory() }
  if (!t) return { ok: false, result: 'no_target', content: readMemory() }
  const f = checked.fact
  return mutateSection(section, (facts) => {
    const idx = facts.findIndex((x) => normalizeFact(x).includes(t))
    if (idx === -1) return { facts, result: 'not_found', ok: false }
    const removed = facts[idx]
    const next = [...facts]
    next[idx] = f
    return { facts: next, result: 'updated', removed }
  })
}

/**
 * Retire le PREMIER fait dont la forme normalisée contient `target`.
 * result ∈ {removed, not_found, no_target}. `removed` = texte retiré.
 */
function removeFact(section, target) {
  const t = normalizeFact(target)
  if (!t) return { ok: false, result: 'no_target', content: readMemory() }
  return mutateSection(section, (facts) => {
    const idx = facts.findIndex((x) => normalizeFact(x).includes(t))
    if (idx === -1) return { facts, result: 'not_found', ok: false }
    const removed = facts[idx]
    return { facts: facts.filter((_, i) => i !== idx), result: 'removed', removed }
  })
}

/**
 * Contenu à injecter en contexte de discussion, ou '' si la mémoire est vide
 * (encore au gabarit). On renvoie le document complet (titre inclus) dès qu'il
 * contient un vrai souvenir. Tolère les gabarits EN et FR (héritage).
 */
function getInjectableMemory() {
  const c = readMemory().trim()
  if (!c) return ''
  const stripped = c
    .replace(/^#\s*(Memory|M[ée]moire)\s*/i, '')
    .replace(/_(No memories|Aucun souvenir)[^_]*_/i, '')
    .trim()
  return stripped ? c : ''
}

module.exports = {
  TITLE,
  TEMPLATE,
  SECTIONS,
  MAX_FACT_LENGTH,
  instructionReason,
  checkFact,
  canonicalSection,
  memoryPath,
  readMemory,
  writeMemory,
  setSection,
  editMemory,
  addFact,
  updateFact,
  removeFact,
  getInjectableMemory,
}
