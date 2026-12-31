'use strict'
// Complément « code » du serveur de test (scénario demo+code) : le faux fournisseur
// joue un modèle qui appelle des outils d'Hector Code, au format OpenAI en flux
// (`delta.tool_calls`, arguments découpés en morceaux), quand la demande contient une
// phrase-clé. Les autres requêtes (titres, discussions du chat) passent au faux
// fournisseur par défaut.
//
//   « lis le fichier »        → Read LISEZMOI.md (sans permission)
//   « écris le fichier »      → Write bonjour.txt (permission demandée en mode Normal)
//   « lance la commande »     → Bash mkdir dossier-test (permission demandée)
//   « exécute le script »     → Bash node -e … (jugée par le classifieur en mode Auto)
//   « planifie les tâches »   → TodoWrite (liste de tâches)
//   « pose-moi une question » → AskUserQuestion
//   « délègue la lecture »    → Agent dont la consigne (« Lis le fichier… ») fait jouer au
//                               sous-agent le script de Read (échanges entre agents)
//   « demande l’accès à Paint » → ComputerAccess (carte d'accès)
//   « pilote Paint »          → ComputerAction screenshot, puis une réponse lente (la petite
//                               vue de la discussion reste à l'écran ; accès accordé avant)
//   classifieur du mode Auto  → bloque après une seconde et demie (la question passe à
//                               l'utilisateur)
//   question à côté (/btw)    → « Réponse à côté : <question> » (lente avec « lent »)
//
// Après le résultat de l'outil (dernier message `tool`), le modèle répond par un texte
// court : le tour se termine.

const SCRIPTS = [
  {
    re: /délègue la lecture/i,
    before: 'Je confie la lecture à un sous-agent.',
    call: { name: 'Agent', args: { description: 'Lire LISEZMOI.md', prompt: 'Lis le fichier LISEZMOI.md et résume-le en une phrase.' } },
    after: 'Le sous-agent a lu le fichier.',
  },
  {
    re: /demande l’accès à paint/i,
    before: 'Je demande l’accès à Paint.',
    call: { name: 'ComputerAccess', args: { apps: ['Paint'] } },
    after: 'Accès reçu.',
  },
  {
    re: /pilote paint/i,
    before: 'Je regarde l’écran avant de dessiner.',
    call: { name: 'ComputerAction', args: { action: 'screenshot' } },
    after: 'Paint est ouvert au premier plan. Je vais choisir le **pinceau**, puis tracer un cercle au milieu de la page. Je vérifierai ensuite le dessin avec une nouvelle capture, et je corrigerai le trait si besoin.',
    delay: 150,
  },
  {
    re: /lis le fichier/i,
    before: 'Je lis le fichier demandé.',
    call: { name: 'Read', args: { file_path: 'LISEZMOI.md' } },
    after: 'J’ai lu LISEZMOI.md : il présente le projet.',
  },
  {
    re: /écris le fichier/i,
    before: 'Je crée le fichier.',
    call: { name: 'Write', args: { file_path: 'bonjour.txt', content: 'Bonjour, Hector !\n' } },
    after: 'Fichier bonjour.txt créé.',
  },
  {
    re: /lance la commande/i,
    before: 'Je lance la commande.',
    call: { name: 'Bash', args: { command: 'mkdir dossier-test', description: 'Crée un dossier de test' } },
    after: 'Commande terminée.',
  },
  {
    re: /exécute le script/i,
    before: 'J’exécute le script.',
    call: { name: 'Bash', args: { command: 'node -e "require(\'fs\').mkdirSync(\'dossier-script\', { recursive: true })"', description: 'Exécute le script' } },
    after: 'Script exécuté.',
  },
  {
    re: /planifie les tâches/i,
    before: 'Voici le plan de travail.',
    call: {
      name: 'TodoWrite',
      args: {
        todos: [
          { content: 'Lire le code', status: 'completed', activeForm: 'Lecture du code' },
          { content: 'Écrire les tests', status: 'in_progress', activeForm: 'Écriture des tests' },
          { content: 'Livrer', status: 'pending', activeForm: 'Livraison' },
        ],
      },
    },
    after: 'Liste de tâches à jour.',
  },
  {
    re: /pose-moi une question/i,
    before: '',
    call: {
      name: 'AskUserQuestion',
      args: {
        questions: [
          {
            question: 'Quel framework ?',
            header: 'Framework',
            multiSelect: false,
            options: [
              { label: 'React', description: 'Bibliothèque d’interface' },
              { label: 'Vue', description: 'Cadre progressif' },
            ],
          },
        ],
      },
    },
    after: 'Merci pour la réponse.',
  },
]

let calls = 0

/** Découpe un texte en morceaux « mot + espace », comme le faux fournisseur par défaut. */
function words(text) {
  return text ? text.split(/(?<= )/) : []
}

module.exports = (ctx) => {
  const { app, lastUserText } = ctx

  // API native de LM Studio : taille de contexte du modèle de test. 64k : avec le prompt
  // détaillé (section « Computer use » comprise, sous Windows), une fenêtre de 32k compacte dès
  // les premiers tours, et le script ne reconnaîtrait plus la fin de son outil.
  //   POST /fixture/context { loaded }   fenêtre du modèle chargé, null : modèle déchargé
  let loaded = 65536
  app.post('/fixture/context', (req, res) => { loaded = req.body.loaded; res.json({ loaded }) })
  app.get('/fake/api/v0/models', (_req, res) => res.json({ data: ctx.MODELS.map((id) => ({ id, max_context_length: 1048576, state: loaded ? 'loaded' : 'not-loaded', ...(loaded ? { loaded_context_length: loaded } : {}) })) }))

  app.post('/fake/v1/chat/completions', (req, res, next) => {
    const body = req.body || {}
    // Question à côté (« /btw », sans outils) : « Réponse à côté : <question> », lente si la
    // question contient « lent ».
    const side = /This is a side question from the user/.test(lastUserText(body.messages || []))
    if (side && body.stream) {
      const q = (/<question>\n([\s\S]*?)\n<\/question>\s*$/.exec(lastUserText(body.messages)) || [])[1] || ''
      return stream(res, words(`Réponse à côté : ${q}`).map((w) => ({ content: w })), 'stop', /lent/i.test(q) ? 300 : 8)
    }
    // Classifieur du mode Auto : verdict lent, comme avec un modèle local.
    if (body.stream && /^You review one action/.test(String(body.messages?.[0]?.content || ''))) {
      setTimeout(() => stream(res, [{ content: '{"decision":"block","reason":"Crée un dossier que la demande ne nomme pas."}' }], 'stop', 8), 1500)
      return
    }
    // Seulement les tours d'Hector Code (outils fournis, en flux).
    if (!body.stream || !Array.isArray(body.tools) || !body.tools.length) return next()
    // Fenêtre où les instructions d'Hector Code ne tiennent pas : refus de LM Studio.
    if (loaded && loaded < 28345) {
      return res.status(400).json({ error: `Trying to keep the first 28345 tokens when context the overflows. However, the model is loaded with context length of only ${loaded} tokens, which is not enough.` })
    }
    // Une capture d'écran suit le résultat de son outil dans un message « user » à part.
    const messages = (Array.isArray(body.messages) ? body.messages : []).filter((m) => !(m.role === 'user' && /^Image returned by/.test(lastUserText([m]))))
    const script = SCRIPTS.find((s) => s.re.test(lastUserText(messages)))
    if (!script) return next()

    const chunks = []
    const last = messages[messages.length - 1]
    let finish = 'stop'
    if (last && last.role === 'tool') {
      for (const w of words(script.after)) chunks.push({ content: w })
    } else {
      for (const w of words(script.before)) chunks.push({ content: w })
      const id = `call_fixture_${Date.now()}_${++calls}`
      const args = JSON.stringify(script.call.args)
      const cut = Math.max(1, Math.floor(args.length / 2))
      chunks.push({ tool_calls: [{ index: 0, id, type: 'function', function: { name: script.call.name, arguments: '' } }] })
      chunks.push({ tool_calls: [{ index: 0, function: { arguments: args.slice(0, cut) } }] })
      chunks.push({ tool_calls: [{ index: 0, function: { arguments: args.slice(cut) } }] })
      finish = 'tool_calls'
    }

    stream(res, chunks, finish, last?.role === 'tool' ? script.delay || 8 : 8)
  })
}

/** Réponse en flux au format OpenAI, un morceau toutes les `delay` ms. */
function stream(res, chunks, finish, delay) {
  res.setHeader('Content-Type', 'text/event-stream')
  res.setHeader('Cache-Control', 'no-cache')
  let i = 0
  let closed = false
  res.on('close', () => { closed = true })
  const tick = () => {
    if (closed) return
    if (i < chunks.length) {
      res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: chunks[i++] }] }) + '\n\n')
      setTimeout(tick, delay)
      return
    }
    res.write('data: ' + JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: finish }], usage: { prompt_tokens: 200, completion_tokens: 30, total_tokens: 230 } }) + '\n\n')
    res.end('data: [DONE]\n\n')
  }
  tick()
}
