'use strict'

// Instructions personnalisées de l'utilisateur (Réglages › Instructions personnalisées) :
// plusieurs consignes nommées, activables une à une, pour le chat, pour Hector Code ou pour
// les deux. Elles sont ajoutées au prompt système, dans l'ordre choisi par l'utilisateur.
//
// Réglage `customInstructions` : [{ id, title, text, enabled, scope: 'all' | 'chat' | 'code' }].

const crypto = require('node:crypto')

const SCOPES = ['all', 'chat', 'code']
const MAX_ITEMS = 30
const MAX_TITLE = 80
const MAX_TEXT = 10000
const ID_RE = /^[A-Za-z0-9_-]{1,64}$/

/** Valide une liste reçue de l'interface ; lève une Error en français. */
function validate(list) {
  if (!Array.isArray(list)) throw new Error('Instructions personnalisées : une liste est attendue.')
  if (list.length > MAX_ITEMS) throw new Error(`Instructions personnalisées : ${MAX_ITEMS} au maximum.`)
  const ids = new Set()
  list.forEach((item, i) => {
    const n = i + 1
    if (!item || typeof item !== 'object' || Array.isArray(item)) throw new Error(`Instruction ${n} : objet attendu.`)
    if (item.id != null) {
      if (typeof item.id !== 'string' || !ID_RE.test(item.id)) throw new Error(`Instruction ${n} : identifiant invalide.`)
      if (ids.has(item.id)) throw new Error(`Instruction ${n} : identifiant en double.`)
      ids.add(item.id)
    }
    if (item.title != null && (typeof item.title !== 'string' || item.title.length > MAX_TITLE)) throw new Error(`Instruction ${n} : titre invalide (${MAX_TITLE} caractères au plus).`)
    if (typeof item.text !== 'string') throw new Error(`Instruction ${n} : texte manquant.`)
    if (item.text.length > MAX_TEXT) throw new Error(`Instruction ${n} : texte trop long (${MAX_TEXT} caractères au plus).`)
    if (item.enabled != null && typeof item.enabled !== 'boolean') throw new Error(`Instruction ${n} : « enabled » doit être un booléen.`)
    if (item.scope != null && !SCOPES.includes(item.scope)) throw new Error(`Instruction ${n} : portée inconnue (all, chat ou code).`)
  })
}

/** Liste propre (identifiants complétés, valeurs par défaut) ; ignore ce qui est invalide. */
function normalize(list) {
  if (!Array.isArray(list)) return []
  const seen = new Set()
  const out = []
  for (const item of list.slice(0, MAX_ITEMS)) {
    if (!item || typeof item !== 'object' || typeof item.text !== 'string') continue
    let id = typeof item.id === 'string' && ID_RE.test(item.id) && !seen.has(item.id) ? item.id : crypto.randomUUID().slice(0, 8)
    while (seen.has(id)) id = crypto.randomUUID().slice(0, 8)
    seen.add(id)
    out.push({
      id,
      title: typeof item.title === 'string' ? item.title.trim().slice(0, MAX_TITLE) : '',
      text: item.text.slice(0, MAX_TEXT),
      enabled: item.enabled !== false,
      scope: SCOPES.includes(item.scope) ? item.scope : 'all',
    })
  }
  return out
}

/** Instructions actives pour un usage ('chat' ou 'code'), texte non vide. */
function activeFor(settings, use) {
  return normalize(settings?.customInstructions).filter((i) => i.enabled && i.text.trim() && (i.scope === 'all' || i.scope === use))
}

/** Section de prompt système (anglais, comme le reste du prompt), ou '' sans instruction active. */
function promptSection(settings, use) {
  const items = activeFor(settings, use)
  if (!items.length) return ''
  const body = items.map((i, n) => `## ${i.title || `Instruction ${n + 1}`}\n${i.text.trim()}`).join('\n\n')
  return `# Custom instructions\nThe user set these standing instructions in HectorLLM's settings. Follow them in every reply, unless the current request explicitly asks for something else.\n\n${body}`
}

/** Empreinte des instructions qui touchent un usage (détecte un changement). */
function fingerprint(settings, use) {
  return JSON.stringify(activeFor(settings, use).map((i) => [i.title, i.text]))
}

module.exports = { SCOPES, MAX_ITEMS, MAX_TEXT, validate, normalize, activeFor, promptSection, fingerprint }
