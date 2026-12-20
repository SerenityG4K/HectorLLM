'use strict'

const { test, beforeEach } = require('node:test')
const assert = require('node:assert/strict')

const { ENGINES, searchWeb, canonical, unwrap, engineStatus, reset } = require('../utils/tools/engines')

beforeEach(() => reset())

// Un moteur simulé : la couche réseau est injectée, aucun test ne sort de la machine.
// Par défaut ses résultats répondent à la question posée — le filtre de pertinence
// n'est pas ce que la plupart de ces cas mesurent. `raw` rend les fixtures telles
// quelles, pour les cas qui portent justement sur le hors-sujet.
function fake(id, family, results, { fallback = false, fail, raw = false } = {}) {
  return {
    id, label: id, family, weight: 1, fallback,
    build: (query) => ({ url: `https://${id}.test/?q=${encodeURIComponent(query)}` }),
    extract: (_text, _url, query) => {
      if (fail) throw new Error(fail)
      return raw ? results : results.map((r) => ({ ...r, snippet: `${query} · ${r.snippet}` }))
    },
  }
}

// Sans `host`, chaque résultat vient d'un site différent — comme une vraie page de
// résultats. Le passer force au contraire le plafond par domaine à s'appliquer.
const page = (id, count, host) => Array.from({ length: count }, (_, i) => ({
  title: `${id} ${i}`, url: `https://${host || `${id}-${i}.fr`}/${id}-${i}`, snippet: `extrait ${i}`,
}))

const noNetwork = () => Promise.resolve({ text: '', url: 'https://moteur.test/' })

test('les liens de mesure sont ramenés à leur destination sans être suivis', () => {
  assert.equal(
    unwrap('//duckduckgo.com/l/?uddg=https%3A%2F%2Fexemple.fr%2Fa&rut=9', 'https://html.duckduckgo.com/html/'),
    'https://exemple.fr/a',
  )
  const encoded = Buffer.from('https://exemple.fr/b').toString('base64url')
  assert.equal(unwrap(`https://www.bing.com/ck/a?!&&u=a1${encoded}&p=1`, 'https://www.bing.com/'), 'https://exemple.fr/b')
  assert.equal(
    unwrap('https://r.search.yahoo.com/_ylt=A/RV=2/RU=https%3a%2f%2fexemple.fr%2fc/RK=2', 'https://search.yahoo.com/'),
    'https://exemple.fr/c',
  )
  assert.throws(() => unwrap('https://duckduckgo.com/y.js?ad=1', 'https://html.duckduckgo.com/'), /Annonce/)
  assert.throws(() => unwrap('javascript:alert(1)', 'https://exemple.fr/'), /Lien non web/)
})

test('deux écritures de la même page se rejoignent sur une seule clé', () => {
  const forms = [
    'https://www.exemple.fr/page/',
    'https://exemple.fr/page?utm_source=news',
    'http://m.exemple.fr/page#section',
  ]
  assert.equal(new Set(forms.map(canonical)).size, 1)
  assert.notEqual(canonical('https://exemple.fr/page'), canonical('https://exemple.fr/autre'))
})

test('un lien cité par deux index passe devant, sans doublon', async () => {
  const partagé = { title: 'Référence', url: 'https://www.commun.fr/article/', snippet: 'court' }
  const engines = [
    fake('a', 'fa', [...page('a', 3), { ...partagé, snippet: 'court' }]),
    fake('b', 'fb', [{ ...partagé, url: 'https://commun.fr/article?utm_source=x', snippet: 'un extrait nettement plus complet' }, ...page('b', 3)]),
  ]
  const { results } = await searchWeb({ query: 'essai', fetchText: noNetwork, engines })

  const commun = results.filter((r) => r.url.includes('commun.fr'))
  assert.equal(commun.length, 1, 'la page commune ne doit apparaître qu’une fois')
  assert.deepEqual(commun[0].engines.sort(), ['a', 'b'])
  assert.match(commun[0].snippet, /un extrait nettement plus complet/, 'le meilleur extrait est conservé')
  assert.equal(results[0].url, commun[0].url, 'l’accord entre deux index prime sur le rang d’un seul')
})

test('un domaine ne monopolise pas une liste bien fournie, mais peut la remplir seul', async () => {
  // Assez de sources pour remplir la liste : le plafond s'applique pleinement.
  const abondant = [fake('a', 'fa', [...page('mono', 4, 'monopole.fr'), ...page('a', 8)])]
  const { results } = await searchWeb({ query: 'essai', fetchText: noNetwork, engines: abondant })
  assert.equal(results.length, 10)
  assert.equal(results.filter((r) => r.url.includes('monopole.fr')).length, 2, 'le plafond par domaine doit tenir')

  // Sujet qui ne vit que sur un site : mieux vaut cinq pages de ce site que deux.
  reset()
  const rare = [fake('b', 'fb', page('seul', 5, 'seul-site.fr'))]
  const maigre = await searchWeb({ query: 'essai', fetchText: noNetwork, engines: rare })
  assert.equal(maigre.results.length, 5, 'le plafond ne doit pas vider une liste déjà courte')
  assert.equal(maigre.results[0].url, 'https://seul-site.fr/seul-0', 'les mieux classés restent en tête')
})

test('une vague ne mêle jamais deux moteurs du même index et s’arrête dès qu’elle suffit', async () => {
  const called = []
  const spy = (id, family, count) => {
    const engine = fake(id, family, page(id, count))
    const build = engine.build
    engine.build = (query) => { called.push(id); return build(query) }
    return engine
  }
  const engines = [spy('ddg', 'duckduckgo', 10), spy('ddg-lite', 'duckduckgo', 10), spy('bing', 'bing', 10), spy('brave', 'brave', 10)]
  await searchWeb({ query: 'essai', fetchText: noNetwork, engines })

  assert.equal(called.length, 2, 'une seule vague suffit quand la moisson est complète')
  assert.notDeepEqual(called, ['ddg', 'ddg-lite'], 'deux moteurs du même index ne partent jamais ensemble')
  assert.ok(called.includes('bing') || called.includes('brave'))
})

test('une moisson trop maigre déclenche la vague suivante', async () => {
  const called = []
  const engines = ['a', 'b', 'c', 'd'].map((id) => {
    const engine = fake(id, `f${id}`, page(id, 1))
    const build = engine.build
    engine.build = (query) => { called.push(id); return build(query) }
    return engine
  })
  const { results } = await searchWeb({ query: 'essai', fetchText: noNetwork, engines })
  assert.equal(called.length, 4, 'les vagues s’enchaînent tant que le seuil n’est pas atteint')
  assert.equal(results.length, 4)
})

test('un moteur qui refuse est écarté des recherches suivantes, une panne réseau n’accuse personne', async () => {
  const bloqué = fake('bloqué', 'fa', [], { fail: 'Le site a répondu HTTP 429.' })
  const bon = fake('bon', 'fb', page('bon', 10))
  await searchWeb({ query: 'essai', fetchText: noNetwork, engines: [bloqué, bon], now: 1_000_000 })
  assert.equal(engineStatus(1_000_000).find((e) => e.id === 'bloqué'), undefined, 'seuls les moteurs déclarés sont listés')

  const appels = []
  const espion = { ...bloqué, build: (q) => { appels.push('bloqué'); return { url: 'https://bloqué.test/?q=' + q } } }
  await searchWeb({ query: 'autre', fetchText: noNetwork, engines: [espion, bon], now: 1_000_000 + 30_000 })
  assert.equal(appels.length, 0, 'la quarantaine doit tenir 2 minutes')

  await searchWeb({ query: 'encore', fetchText: noNetwork, engines: [espion, bon], now: 1_000_000 + 200_000 })
  assert.equal(appels.length, 1, 'passé le délai, le moteur est réessayé')

  // Un moteur qui laisse expirer le délai est écarté comme un moteur muet : le
  // réinterroger ajouterait son attente à chaque recherche suivante.
  reset()
  const lent = fake('lent', 'fc', [], { fail: 'The operation was aborted due to timeout' })
  const rapide = fake('rapide', 'fd', page('r', 10))
  await searchWeb({ query: 'essai', fetchText: noNetwork, engines: [lent, rapide], now: 3_000_000 })
  const relances = []
  const surveillé = { ...lent, build: (q) => { relances.push('lent'); return { url: 'https://lent.test/?q=' + q } } }
  await searchWeb({ query: 'autre', fetchText: noNetwork, engines: [surveillé, rapide], now: 3_030_000 })
  assert.equal(relances.length, 0, 'un moteur qui expire doit être mis de côté')

  // Tous les moteurs muets en même temps : c'est le réseau, pas les moteurs.
  reset()
  const coupure = () => Promise.reject(new Error('getaddrinfo ENOTFOUND'))
  const deux = [fake('x', 'fx', []), fake('y', 'fy', [])]
  await assert.rejects(searchWeb({ query: 'essai', fetchText: coupure, engines: deux, now: 2_000_000 }), /Aucun moteur/)
  const relance = []
  const surveillés = deux.map((engine) => ({ ...engine, build: (q) => { relance.push(engine.id); return { url: `https://${engine.id}.test/?q=${q}` } } }))
  await assert.rejects(searchWeb({ query: 'bis', fetchText: coupure, engines: surveillés, now: 2_000_001 }), /Aucun moteur/)
  assert.deepEqual(relance.sort(), ['x', 'y'], 'une coupure réseau ne met aucun moteur en quarantaine')
})

test('le filet de secours n’est sollicité que si les moteurs généralistes se taisent', async () => {
  const secours = []
  const filet = { ...fake('filet', 'ff', page('filet', 3), { fallback: true }) }
  filet.build = (query) => { secours.push(query); return { url: 'https://filet.test/?q=' + query } }

  await searchWeb({ query: 'ok', fetchText: noNetwork, engines: [fake('bon', 'fb', page('bon', 10)), filet] })
  assert.equal(secours.length, 0, 'un moteur généraliste qui répond suffit')

  reset()
  const { results } = await searchWeb({ query: 'muet', fetchText: noNetwork, engines: [fake('vide', 'fv', []), filet] })
  assert.deepEqual(secours, ['muet'])
  assert.equal(results.length, 3)
})

test('la même requête n’est pas repayée en appels réseau dans la foulée', async () => {
  const appels = []
  const engine = fake('a', 'fa', page('a', 10))
  const build = engine.build
  engine.build = (query) => { appels.push(query); return build(query) }
  const premier = await searchWeb({ query: 'Versailles', fetchText: noNetwork, engines: [engine] })
  const second = await searchWeb({ query: '  versailles  ', fetchText: noNetwork, engines: [engine] })
  assert.equal(appels.length, 1)
  assert.ok(second.cached)
  assert.deepEqual(second.results, premier.results)
})

// Le gabarit d'un moteur change sans préavis : ces cas figent ce que chaque
// extracteur sait lire aujourd'hui, pour que la casse se voie ici et pas en usage.
test('chaque extracteur lit le gabarit de son moteur', () => {
  const bing64 = Buffer.from('https://exemple.fr/bing').toString('base64url')
  const fixtures = {
    duckduckgo: `<div class="result results_links"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexemple.fr%2Fddg&rut=1">Titre DDG</a>
      <a class="result__snippet">Extrait DDG</a></div>
      <div class="result result--ad"><a class="result__a" href="https://duckduckgo.com/y.js?ad=1">Publicité</a></div>`,
    'duckduckgo-lite': `<table><tr><td><a class="result-link" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexemple.fr%2Flite">Titre Lite</a></td></tr>
      <tr><td class="result-snippet">Extrait Lite</td></tr></table>`,
    bing: `<ol id="b_results"><li class="b_algo"><h2><a href="https://www.bing.com/ck/a?!&amp;&amp;u=a1${bing64}&amp;p=1">Titre Bing</a></h2>
      <div class="b_caption"><p>Extrait Bing</p></div></li></ol>`,
    yahoo: `<div id="web"><div class="algo"><h3><a href="https://r.search.yahoo.com/_ylt=A/RV=2/RU=https%3a%2f%2fexemple.fr%2fyahoo/RK=2">Titre Yahoo</a></h3>
      <div class="compText"><p>Extrait Yahoo</p></div></div></div>`,
    brave: `<div id="results"><div class="snippet" data-type="web"><a href="https://exemple.fr/brave"><div class="title">Titre Brave</div></a>
      <div class="snippet-description">Extrait Brave</div></div></div>`,
    // Classes hachées volontairement : Seznam les change, seul h3 > a doit compter.
    seznam: `<div class="cfb4f6"><h3 class="ddec9a39f8c"><a href="https://exemple.fr/seznam">Titre Seznam</a></h3>
      <div class="f6c118"><div class="a0f677">https://exemple.fr/seznam</div></div>
      <div class="b91c02">Extrait Seznam, le plus long bloc de texte de la carte</div></div>`,
    wikipedia: JSON.stringify({ query: { search: [{ title: 'Traité de Versailles', snippet: 'Extrait <span class="searchmatch">Versailles</span>' }] } }),
  }

  for (const engine of ENGINES) {
    assert.ok(fixtures[engine.id], `${engine.id} : ajoutez un gabarit de référence pour ce moteur`)
    const source = engine.id === 'wikipedia' ? 'https://fr.wikipedia.org/w/api.php' : `https://${engine.id}.test/`
    const results = engine.extract(fixtures[engine.id], source, 'traité de Versailles')
    assert.equal(results.length, 1, `${engine.id} : un seul résultat attendu (ni doublon ni publicité)`)
    assert.match(results[0].title, /Titre|Traité/, `${engine.id} : titre illisible`)
    assert.match(results[0].snippet, /Extrait/, `${engine.id} : extrait illisible`)
    assert.match(results[0].url, /^https:\/\//, `${engine.id} : URL non résolue`)
    assert.doesNotMatch(results[0].url, /duckduckgo\.com\/l\/|bing\.com\/ck|r\.search\.yahoo/, `${engine.id} : lien de mesure non déballé`)
  }
})

// Régression : Bing, interrogé sans indication de langue, répondait « nouveaux
// parfums Kilian Paris 2026 » par des définitions du mot « nouveau ». Dix résultats
// bien formés, tous à côté du sujet — aucune erreur pour le signaler.
test('un moteur qui répond à côté de la requête est écarté, pas rapporté', async () => {
  const query = 'nouveaux parfums Kilian Paris 2026 sorties'
  const dictionnaire = [
    { title: 'Définitions : nouveau, nouvel - Larousse', url: 'https://larousse.fr/nouveau', snippet: 'Qui est tel depuis peu de temps.' },
    { title: 'nouveau — Wiktionnaire', url: 'https://fr.wiktionary.org/wiki/nouveau', snippet: 'Adjectif. Qui vient après.' },
    { title: '« Nouvel » ou « nouveau » ?', url: 'https://lalanguefrancaise.com/nouveau', snippet: 'orthographe et accord' },
  ]
  const vrais = [
    { title: 'Kilian Paris Forbidden Games (2026) ~ New Fragrances', url: 'https://fragrantica.com/news/kilian-paris', snippet: 'Kilian Paris dévoile ses sorties 2026.' },
    { title: 'Nouveautés parfums Kilian', url: 'https://kilianparis.com/nouveautes', snippet: 'Les dernières sorties de la maison.' },
  ]

  const dévoyé = fake('bing', 'bing', dictionnaire, { raw: true })
  const juste = fake('yahoo', 'yahoo', vrais, { raw: true })
  const { results, engines } = await searchWeb({ query, fetchText: noNetwork, engines: [dévoyé, juste] })

  assert.deepEqual(engines, ['yahoo'], 'le moteur hors sujet ne doit pas compter parmi ceux qui ont répondu')
  assert.equal(results.length, 2)
  assert.ok(results.every((r) => /kilian/i.test(r.title + r.snippet + r.url)), 'une définition de dictionnaire a été rapportée')

  // Répondre à côté n'est pas un blocage : le moteur reste disponible ensuite.
  assert.ok(engineStatus().every((e) => e.available))
})

test('le filtre de pertinence reste indulgent envers une vraie réponse', async () => {
  // Chacune de ces pages ne partage qu'UN mot avec la requête : toutes légitimes.
  const partiels = [
    { title: 'Breaking Changes', url: 'https://electronjs.org/docs/breaking-changes', snippet: 'Liste des ruptures par version.' },
    { title: 'Electron 33.0.0', url: 'https://electronjs.org/blog/electron-33-0', snippet: 'Notes de publication.' },
    { title: 'Migrer une application', url: 'https://exemple.fr/guide', snippet: 'Ce qui change dans Electron.' },
  ]
  const { results } = await searchWeb({
    query: 'Electron 33 breaking changes', fetchText: noNetwork, engines: [fake('a', 'fa', partiels, { raw: true })],
  })
  assert.equal(results.length, 3, 'des résultats légitimes ont été écartés à tort')
})

test('une requête vide est refusée avant tout appel réseau', async () => {
  let appelé = false
  const engines = [fake('a', 'fa', page('a', 10))]
  const espion = () => { appelé = true; return noNetwork() }
  for (const vide of ['', '   ', undefined]) {
    await assert.rejects(searchWeb({ query: vide, fetchText: espion, engines }), /vide/)
  }
  assert.equal(appelé, false, 'un moteur interrogé à vide rend sa page d’accueil, pas une erreur')
})

test('une page d’anti-robot est signalée comme un refus, pas comme une absence de résultat', () => {
  const ddg = ENGINES.find((e) => e.id === 'duckduckgo')
  assert.throws(() => ddg.extract('<div class="anomaly-modal__mask">…</div>', 'https://html.duckduckgo.com/html/', 'x'), /bloqué/)
})

test('Wikipédia ne sert pas un article qui ne parle pas du sujet', () => {
  const wikipedia = ENGINES.find((e) => e.id === 'wikipedia')
  const body = JSON.stringify({ query: { search: [{ title: 'Audrey Hepburn', snippet: 'actrice' }, { title: 'Pain', snippet: 'aliment' }] } })
  const results = wikipedia.extract(body, 'https://fr.wikipedia.org/w/api.php', 'meilleure façon de conserver le pain maison')
  assert.deepEqual(results.map((r) => r.title), ['Pain'])
})
