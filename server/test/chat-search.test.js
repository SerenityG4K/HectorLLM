'use strict'

// Recherche dans les discussions du Chat (utils/chatSearch.js, GET /api/conversations/search) :
// majuscules et accents ignorés, tous les mots, titre d'abord, extraits lisibles.

const { test, after, beforeEach } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-chat-search-test-'))
process.env.HECTOR_DATA_DIR = dir
const { getDb } = require('../utils/database')
const conversations = require('../models/conversation')
const { searchConversations, snippetOf, parseTerms } = require('../utils/chatSearch')
const { createApp } = require('../app')

after(() => {
  getDb().close()
  assert.equal(path.dirname(path.resolve(dir)), path.resolve(os.tmpdir()))
  fs.rmSync(dir, { recursive: true, force: true })
})

beforeEach(() => { for (const c of conversations.listConversations()) conversations.deleteConversation(c.id) })

/** Discussion avec ses messages [rôle, texte] ; `at` : date de dernière activité. */
function discussion(id, title, messages = [], { at = 1000, projectId = null } = {}) {
  conversations.createConversation({ id, title, projectId })
  messages.forEach(([role, content, extra = {}], i) => conversations.addMessage({ id: `${id}-m${i}`, conversationId: id, role, content, ...extra }))
  getDb().prepare('UPDATE conversations SET updated_at = ? WHERE id = ?').run(at, id)
}

const ids = async (q, opts) => (await searchConversations(q, opts)).map((r) => r.conversationId)
const snippets = async (q) => (await searchConversations(q)).flatMap((r) => r.matches.map((m) => m.snippet))

test('majuscules, accents et « œ » ignorés, dans les deux sens et quelle que soit l’écriture', async () => {
  discussion('a', 'Vacances', [['user', 'Où partir cet Été ?'], ['assistant', 'Cœur de l’Ardèche, ou ÉTRETAT.']])
  for (const q of ['ete', 'ÉTÉ', 'été', 'cet été', 'etretat', 'coeur', 'cœur', 'l\'ardeche', 'l’Ardèche']) assert.deepEqual(await ids(q), ['a'], q)
  // Accents décomposés (texte collé depuis un Mac), et autres alphabets.
  discussion('b', 'Notes', [['user', 'Un re\u0301sume\u0301 clair'], ['user', 'Ещё раз, ΆΛΦΑ, 東京タワー']])
  for (const q of ['résumé', 'resume clair', 'еще', 'αλφα', '東京']) assert.deepEqual(await ids(q), ['b'], q)
  assert.deepEqual(await snippets('resume clair'), ['Un résumé clair'])
  // Signes à prendre au mot.
  discussion('c', 'Code', [['user', 'const a = b[0].c++ // 100%']])
  for (const q of ['b[0]', 'c++', '100%', '//']) assert.deepEqual(await ids(q), ['c'], q)
  assert.deepEqual(await ids('.*'), [])
})

test('tous les mots, dans le titre ou dans un même message ; ponctuation autour des mots ignorée', async () => {
  discussion('a', 'Tarte aux pommes', [['user', 'La cuisson ?'], ['assistant', 'Four à 180 degrés.']])
  discussion('b', 'Divers', [['user', 'Une tarte'], ['assistant', 'Des pommes']])
  discussion('c', 'Autre', [['user', 'Pommes, puis « tarte » !']])
  assert.deepEqual(await ids('tarte pommes'), ['a', 'c'])
  assert.deepEqual(await ids('« pommes », tarte ?'), ['a', 'c'])
  assert.deepEqual(await ids('four degres'), ['a'])
  assert.deepEqual(await ids('cuisson degres'), [], 'dans deux messages différents')
  assert.deepEqual(await ids('?!'), [], 'des signes seuls sont cherchés tels quels')
})

test('titre trouvé d’abord, puis les plus récentes ; nombre et extraits les plus récents d’abord', async () => {
  discussion('vieux-titre', 'Mon jardin', [['user', 'Bonjour']], { at: 1 })
  discussion('titre', 'Le Jardin d’hiver', [['user', 'Un jardin'], ['assistant', 'Autre chose']], { at: 2 })
  discussion('messages', 'Divers', Array.from({ length: 5 }, (_, i) => [i % 2 ? 'assistant' : 'user', `jardin numéro ${i}`]), { at: 9, projectId: 'p1' })
  discussion('ancien', 'Rien', [['user', 'jardin']], { at: 3 })
  const found = await searchConversations('jardin')
  assert.deepEqual(found.map((r) => [r.conversationId, r.count]), [['titre', 1], ['vieux-titre', 0], ['messages', 5], ['ancien', 1]])
  const { matches, ...rest } = found[2]
  assert.deepEqual(rest, { conversationId: 'messages', title: 'Divers', projectId: 'p1', updatedAt: 9, count: 5 })
  assert.deepEqual(matches.map((m) => [m.messageId, m.role, m.snippet]), [['messages-m4', 'user', 'jardin numéro 4'], ['messages-m3', 'assistant', 'jardin numéro 3'], ['messages-m2', 'user', 'jardin numéro 2']])
  assert.ok(matches.every((m) => Number.isInteger(m.createdAt)))
  assert.deepEqual(found[1].matches, [])
  assert.equal(found[1].projectId, null)
  assert.deepEqual(await ids('jardin', { limit: 2 }), ['titre', 'vieux-titre'])
})

test('ni le raisonnement, ni les outils, ni le contenu des fichiers joints', async () => {
  discussion('a', 'Question', [
    ['user', 'Regarde ce fichier', { context: 'contenu avec girafe' }],
    ['assistant', '<think>la girafe est un piège</think>Un zèbre.'],
  ])
  conversations.updateMessageTools('a', 'a-m1', [{ id: 't', result: { text: 'girafe' } }], [{ role: 'tool', content: 'girafe' }])
  assert.deepEqual(await ids('girafe'), [])
  assert.deepEqual(await snippets('zebre'), ['Un zèbre.'])
  // Une balise écrite par l'utilisateur fait partie de son message.
  discussion('b', 'Balise', [['user', 'À quoi sert <think>autruche</think> ?']])
  assert.deepEqual(await ids('autruche'), ['b'])
})

test('extrait : une ligne centrée sur le mot, sans mise en forme', () => {
  const extract = (text, q) => snippetOf(text, parseTerms(q))
  assert.equal(extract('# Titre\n\n- **Un mot** en `code`, un [lien](https://exemple.fr/page)\n- [ ] tâche', 'mot'), 'Titre Un mot en code, un lien tâche')
  assert.equal(extract('| Ville | Pop. |\n|---|:---:|\n| Lyon | 500 000 |', 'lyon'), 'Ville Pop. Lyon 500 000')
  assert.equal(extract('```js\nconst x = a_b * 2\n```\n> cité', 'const'), 'const x = a_b * 2 cité')
  assert.equal(extract('Voir [la page](https://exemple.fr/secret)', 'secret').includes('exemple.fr/secret'), true, 'mot trouvé dans une adresse : elle est montrée')
  const long = extract(`${'avant '.repeat(300)}AIGUILLE ${'après '.repeat(300)}`, 'aiguille')
  assert.match(long, /^…(avant )+AIGUILLE (après )*après…$/)
  assert.ok(long.length <= 165, String(long.length))
  const at = long.indexOf('AIGUILLE')
  assert.ok(at > 50 && at < 100, `centré (${at})`)
  // Plusieurs mots : le passage où ils sont ensemble.
  assert.match(extract(`rouge ${'x '.repeat(500)}le vélo rouge ${'y '.repeat(500)}`, 'rouge velo'), /le vélo rouge/)
  // Jamais une moitié d'émoji, que le client ne saurait pas lire.
  for (let i = 0; i < 12; i++) assert.equal(/\p{Surrogate}/u.test(extract(`${'a'.repeat(i)}${'🦒'.repeat(900)} mot ${'🦒'.repeat(900)}`, 'mot')), false)
})

test('longue discussion lue par pages ; demande abandonnée : la recherche s’arrête', async () => {
  discussion('longue', 'Longue', Array.from({ length: 250 }, (_, i) => ['user', i % 50 ? 'bla' : `repère ${i}`]))
  const [found] = await searchConversations('repere')
  assert.equal(found.count, 5)
  assert.deepEqual(found.matches.map((m) => m.snippet), ['repère 200', 'repère 150', 'repère 100'])
  const left = new AbortController()
  left.abort()
  await assert.rejects(searchConversations('introuvable', { signal: left.signal }), { name: 'AbortError' })
})

test('route : avant /:id, recherche vide ou d’un caractère → []', async (t) => {
  const server = http.createServer(createApp())
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(() => { server.closeAllConnections(); return new Promise((resolve) => server.close(resolve)) })
  const get = async (query) => {
    const res = await fetch(`http://127.0.0.1:${server.address().port}/api/conversations/search${query}`)
    assert.equal(res.status, 200)
    return res.json()
  }
  discussion('a', 'Été à Rome', [['user', 'Le Colisée']])
  discussion('b', 'Été à Naples')
  for (const query of ['', '?q=', '?q=%20e%20', '?q=a&q=b']) assert.deepEqual(await get(query), [], query)
  assert.deepEqual((await get('?q=colis%C3%A9e')).map((r) => [r.conversationId, r.count, r.matches[0].snippet]), [['a', 1, 'Le Colisée']])
  assert.equal((await get('?q=ete')).length, 2)
  assert.equal((await get('?q=ete&limit=1')).length, 1)
  assert.equal((await get('?q=ete&limit=nul')).length, 2)
})
