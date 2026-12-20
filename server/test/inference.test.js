'use strict'

const { test } = require('node:test')
const assert = require('node:assert/strict')
const { inferenceOptions, validateGeneration, isServerManaged, generationDefaults } = require('../utils/inference')

test('par défaut, HectorLLM n’envoie AUCUN paramètre d’inférence', () => {
  assert.equal(generationDefaults().managedBy, 'server')
  assert.deepEqual(inferenceOptions({}), {})
  assert.deepEqual(inferenceOptions({ generation: generationDefaults() }), {})
  // Ancienne installation : la température 0,7 enregistrée n'est plus envoyée d'office.
  assert.deepEqual(inferenceOptions({ generation: { temperature: 0.7 } }), {})
  assert.equal(isServerManaged({ generation: { temperature: 0.7 } }), true)
})

test('régime app : seules les valeurs renseignées par l’utilisateur partent', () => {
  assert.deepEqual(inferenceOptions({ generation: { managedBy: 'app' } }), {})
  assert.deepEqual(inferenceOptions({ generation: { managedBy: 'app', temperature: 0.4, topP: 0.9, topK: null, maxTokens: 2048 } }),
    { temperature: 0.4, topP: 0.9, maxTokens: 2048 })
})

test('surcharge explicite (température d’Hector Code) seulement en régime app', () => {
  assert.deepEqual(inferenceOptions({ generation: { managedBy: 'app', temperature: 0.7 } }, { temperature: 0.2 }), { temperature: 0.2 })
  assert.deepEqual(inferenceOptions({ generation: { managedBy: 'app', temperature: 0.7 } }, { temperature: null }), { temperature: 0.7 })
  assert.deepEqual(inferenceOptions({ generation: { managedBy: 'server', temperature: 0.7 } }, { temperature: 0.2 }), {})
})

test('validation des réglages', () => {
  validateGeneration({ managedBy: 'server' })
  validateGeneration({ temperature: 1.2, topK: 40, minP: null })
  assert.throws(() => validateGeneration({ managedBy: 'lmstudio' }), /Gestion/)
  assert.throws(() => validateGeneration({ temperature: 3 }), /temperature/)
  assert.throws(() => validateGeneration({ topK: 1.5 }), /entier/)
  assert.throws(() => validateGeneration({ seed: 1 }), /inconnu/)
})
