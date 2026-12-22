'use strict'
const Ajv = require('ajv')
const ajv = new Ajv({ allErrors: true, strict: false, useDefaults: true })
const text = (description, maxLength = 2000, extra = {}) => ({ type: 'string', description, maxLength, ...extra })
const number = (description, minimum, maximum) => ({ type: 'number', description, minimum, maximum })
const integer = (description, minimum, maximum, extra = {}) => ({ type: 'integer', description, minimum, maximum, ...extra })
const list = (items, maxItems = 20, extra = {}) => ({ type: 'array', items, maxItems, ...extra })
const object = (properties, required = Object.keys(properties)) => ({ type: 'object', properties, required, additionalProperties: false })
function schema(tool) { return tool.inputSchema || object(tool.properties, tool.required || Object.keys(tool.properties)) }
function validate(tool, raw) {
  let args
  try { args = typeof raw === 'string' ? JSON.parse(raw) : structuredClone(raw) } catch { throw new Error('Arguments JSON invalides.') }
  if (!args || typeof args !== 'object' || Array.isArray(args)) throw new Error('Un objet JSON est requis.')
  // Outil qui accepte des alias (navigateur repris d'Hector Code : link → url…) : arguments remis
  // en forme avant la validation.
  if (typeof tool.prepareArgs === 'function') {
    try { args = tool.prepareArgs(args) } catch (err) { throw new Error('Arguments invalides : ' + err.message) }
  }
  let check
  try { check = ajv.compile(schema(tool)) } catch (err) {
    // Schéma d'un serveur tiers que ajv ne sait pas compiler : le serveur validera lui-même.
    if (tool.looseSchema) return args
    throw err
  }
  if (!check(args)) throw new Error('Arguments invalides : ' + ajv.errorsText(check.errors).slice(0, 600))
  return args
}
module.exports = { text, number, integer, list, object, schema, validate }
