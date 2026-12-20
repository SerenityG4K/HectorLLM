'use strict'

// Boucles de raisonnement : détecteur (utils/reasoningLoop) et relance dans le Chat (tools/run.js).
// La relance d'Hector Code est testée dans code-engine.test.js.

const { test } = require('node:test')
const assert = require('node:assert/strict')

const { ReasoningLoopDetector, LOOP_REMINDER, DEGENERATE_REMINDER, loopNotice, degenerateRun, openReasoning, normalize } = require('../utils/reasoningLoop')

/** Envoie le texte par morceaux de 5 caractères ; renvoie ce que le détecteur a trouvé. */
function feed(text) {
  const d = new ReasoningLoopDetector()
  for (let i = 0; i < text.length; i += 5) {
    const found = d.push(text.slice(i, i + 5))
    if (found) return found
  }
  return null
}

const INTRO = '<think>The user wants me to fix the failing test in src/date.js. Let me look at the code first and understand what formatDate does with the locale option.\n'
const PARAGRAPH = (i) => `Wait, the test expects 27/09/2026 but the function returns 2026-09-27 at line ${40 + i}. Let me re-read the formatDate function to see how the locale option is handled. Actually, maybe the locale is ignored because the options object is not passed through. Hmm, but I already checked that the options object is passed to the helper. So the problem must be somewhere else in the helper function. Let me look at the helper again.\n`
const looping = (n) => INTRO + Array.from({ length: n }, (_, i) => PARAGRAPH(i)).join('')

test('boucle repérée : paragraphe ressassé, phrases mélangées, mots répétés', () => {
  // Détection tolérante : rien jusqu'à six passages, signalé au septième.
  assert.equal(feed(looping(6)), null, 'six passages : pas encore une boucle')
  assert.equal(feed(looping(7))?.kind, 'repetition', 'septième passage')
  assert.equal(feed(looping(8))?.kind, 'repetition')
  assert.equal(feed(INTRO + 'Wait, '.repeat(600))?.kind, 'repetition')
  // Mot de 3 lettres répété : motif de 4 caractères, donc sortie dégénérée (n° 52).
  assert.equal(feed(INTRO + 'the '.repeat(800))?.kind, 'degenerate')
  // Mêmes phrases dans un autre ordre, nombres différents : cycle de phrases.
  const S = [
    'I need to check whether the cache at line N is invalidated after the write',
    'Maybe the router is calling the handler twice for request N',
    'Let me verify the configuration value for timeout N in the settings file',
    'The test at line N still fails with the same assertion message',
    'Perhaps the error comes from the parser reading token N incorrectly',
  ]
  let text = '<think>Starting.\n'
  let k = 0
  for (let c = 0; c < 8; c++) {
    const order = c % 2 ? [...S].reverse() : [...S.slice(2), ...S.slice(0, 2)]
    for (const s of order) text += `${s.replace('N', String(10 + k++))}. `
  }
  assert.equal(feed(text)?.kind, 'cycle')
})

test('pas de faux positif : raisonnement varié, réponse hors raisonnement, filet de tirets', () => {
  const varied = INTRO + Array.from({ length: 60 }, (_, i) => `Step ${i}: I consider option ${String.fromCharCode(65 + (i % 26))}${i} which changes ${['the parser', 'the cache', 'the router', 'the tests', 'the config'][i % 5]} in file f${i}.js, and I evaluate whether it is worth it given constraint number ${(i * 7) % 13}.\n`).join('')
  assert.equal(feed(varied), null)
  // La même boucle écrite dans la réponse visible (hors <think>) n'est pas un raisonnement.
  assert.equal(feed('<think>Court.</think>' + looping(8).replace('<think>', '')), null)
  // Filet de tirets de taille ordinaire (au-delà, sortie dégénérée : n° 52).
  assert.equal(feed(INTRO + '-'.repeat(150) + '\nSuite du raisonnement.'), null)
  // Raisonnement trop court pour juger.
  assert.equal(feed('<think>' + 'abc def ghi. '.repeat(50)), null)
})

test('le détecteur suit le dernier bloc <think> ouvert et garde sa trouvaille', () => {
  assert.equal(openReasoning('avant <think>a</think> après'), null)
  assert.equal(openReasoning('<think>a</think> <thinking>b c'), 'b c')
  assert.equal(normalize('  Ligne 42 :  Le TEST échoue.  '), 'ligne # : le test échoue')
  const d = new ReasoningLoopDetector()
  const text = looping(8)
  let found = null
  for (let i = 0; i < text.length && !found; i += 5) found = d.push(text.slice(i, i + 5))
  assert.ok(found)
  assert.equal(d.push('suite'), found, 'reste signalé')
  assert.equal(d.push(''), found)
})

test('sortie dégénérée (n° 52) : un motif de 1 à 4 caractères sans fin, dans la réflexion ou le texte', () => {
  // Cas réel : une réflexion faite uniquement de « //// » (240 caractères en 110 s, sans fin).
  const slashes = feed('<think>' + '////'.repeat(60))
  assert.deepEqual(slashes, { kind: 'degenerate', chars: slashes.chars, unit: '/', where: 'reasoning' })
  assert.ok(slashes.chars >= 200 && slashes.chars < 240, `coupé dès 200 caractères : ${slashes.chars}`)
  assert.equal(feed('<think>Je vérifie.' + '/'.repeat(190)), null, 'pas avant 200')
  // Texte visible : seuil plus haut (filets, tableaux), sauts de ligne sans fin compris.
  assert.equal(feed('<think>Ok.</think>Titre\n' + '='.repeat(500) + '\nSuite.'), null)
  assert.equal(feed('Liste : [' + '0, '.repeat(150) + '0]'), null)
  const text = feed('<think>Ok.</think>Voici :' + '='.repeat(700))
  assert.equal(text?.kind, 'degenerate')
  assert.equal(text.where, 'text')
  assert.equal(feed('Réponse.' + '\n'.repeat(700))?.unit, '\n')
  assert.equal(feed('<think>Ok.</think>' + 'ab'.repeat(400))?.unit, 'ab')
  // Mesure brute de la fin du texte.
  assert.deepEqual(degenerateRun('xyz' + '-='.repeat(10)), { length: 20, unit: '-=' })
  assert.equal(degenerateRun('abcdef').length, 0)
  // Avis pour l'utilisateur.
  assert.match(loopNotice(slashes), /^Le modèle produit une sortie répétitive \(« \/\/\/\/ » répété sur \d+ caractères dans sa réflexion\) : Hector l’a interrompue, sans la garder, et relance le modèle une fois\.$/)
  assert.match(loopNotice(slashes, true), /de nouveau une sortie répétitive après la relance[^)]*\) : arrêté\. Cela vient en général du serveur du modèle/)
  assert.match(loopNotice({ kind: 'degenerate', unit: '\n', chars: 700, where: 'text' }), /« ⏎⏎⏎⏎ » répété sur 700 caractères\)/)
  assert.match(loopNotice({ kind: 'repetition' }), /^Boucle de raisonnement détectée/)
})

// --- Chat : relance unique, puis arrêt ------------------------------------------------------

const { runChat } = require('../utils/tools/run')

/** Fournisseur simulé : chaque appel diffuse le texte suivant du scénario, interruptible. */
function scriptedProvider(script) {
  const calls = []
  return {
    calls,
    model: 'm',
    async streamChat({ messages, signal, onToken }) {
      calls.push(JSON.parse(JSON.stringify(messages)))
      const text = script[calls.length - 1]
      if (text === undefined) throw new Error('Scénario épuisé')
      for (let i = 0; i < text.length; i += 7) {
        signal?.throwIfAborted()
        onToken(text.slice(i, i + 7))
      }
      return { toolCalls: [] }
    },
  }
}

test('Chat : boucle coupée, signalée dans la réponse, une relance avec le rappel', async () => {
  const provider = scriptedProvider([looping(10), '<think>Ok.</think>Voici la réponse.'])
  let shown = ''
  const journal = []
  await runChat({ provider, messages: [{ role: 'system', content: 's' }, { role: 'user', content: 'Q' }], tools: [], journal, onToken: (t) => { shown += t } })
  assert.equal(provider.calls.length, 2)
  // La relance reçoit le rappel, et pas le raisonnement en boucle.
  const retry = provider.calls[1]
  assert.deepEqual(retry.at(-1), { role: 'user', content: LOOP_REMINDER })
  assert.ok(!retry.some((m) => m.role === 'assistant'))
  // Affiché : le raisonnement coupé (bloc refermé), la note, puis la nouvelle réponse.
  assert.match(shown, /<\/think>\n\n> Boucle de raisonnement détectée : [^\n]+\n\n<think>Ok\.<\/think>Voici la réponse\.$/)
  assert.ok(shown.length < looping(10).length, 'génération coupée avant la fin')
  assert.deepEqual(journal, [{ role: 'assistant', content: '<think>Ok.</think>Voici la réponse.' }])
})

test('Chat : nouvelle boucle après la relance → réponse arrêtée avec une erreur claire', async () => {
  const provider = scriptedProvider([looping(10), looping(10)])
  let shown = ''
  await assert.rejects(
    runChat({ provider, messages: [{ role: 'user', content: 'Q' }], tools: [], onToken: (t) => { shown += t } }),
    /Boucle de raisonnement : le modèle a de nouveau répété les mêmes passages après la relance/,
  )
  assert.equal(provider.calls.length, 2)
  assert.match(shown, /<\/think>$/, 'bloc refermé avant l’erreur')
})

test('Chat : sortie dégénérée coupée, signalée, relancée avec son rappel ; dans le texte, aucun </think> ajouté', async () => {
  const provider = scriptedProvider(['<think>' + '/'.repeat(1000), '<think>Ok.</think>Voici la réponse.'])
  let shown = ''
  const journal = []
  await runChat({ provider, messages: [{ role: 'user', content: 'Q' }], tools: [], journal, onToken: (t) => { shown += t } })
  assert.deepEqual(provider.calls[1].at(-1), { role: 'user', content: DEGENERATE_REMINDER })
  assert.match(shown, /^<think>\/+<\/think>\n\n> Le modèle produit une sortie répétitive \(« \/\/\/\/ »[^\n]+\n\n<think>Ok\.<\/think>Voici la réponse\.$/)
  assert.deepEqual(journal, [{ role: 'assistant', content: '<think>Ok.</think>Voici la réponse.' }], 'sortie dégénérée hors du journal')
  const inText = scriptedProvider(['Bonjour' + '\n'.repeat(2000), 'Réponse.'])
  let shown2 = ''
  await runChat({ provider: inText, messages: [{ role: 'user', content: 'Q' }], tools: [], onToken: (t) => { shown2 += t } })
  assert.doesNotMatch(shown2, /<\/think>/)
  assert.match(shown2, /> Le modèle produit une sortie répétitive \(« ⏎⏎⏎⏎ » répété sur \d+ caractères\)/)
})

test('Chat : un arrêt demandé par l’utilisateur reste un arrêt, pas une boucle', async () => {
  const controller = new AbortController()
  const provider = {
    calls: 0,
    async streamChat({ signal, onToken }) {
      this.calls++
      onToken('<think>Je réfléchis.')
      controller.abort()
      signal.throwIfAborted()
      return { toolCalls: [] }
    },
  }
  await assert.rejects(runChat({ provider, messages: [{ role: 'user', content: 'Q' }], tools: [], signal: controller.signal, onToken: () => {} }), /abort/i)
  assert.equal(provider.calls, 1)
})
