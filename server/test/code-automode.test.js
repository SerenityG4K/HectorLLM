'use strict'

// Mode Auto d'Hector Code (essais Qwen4, n° 25) : classifieur des actions qui demanderaient
// l'accord de l'utilisateur (utils/code/autoMode.js), sans réseau ni modèle chargé.

const { test, beforeEach } = require('node:test')
const assert = require('node:assert/strict')

const autoMode = require('../utils/code/autoMode')
const { validateCodeSettings, codeDefaults } = require('../utils/code/settings')

beforeEach(() => autoMode.reset())

/** Faux fournisseur : rend `reply` (texte, ou fonction des messages), garde les appels. */
function judge(reply) {
  const calls = []
  return {
    calls,
    async streamChat({ messages, tools, options, signal, onToken }) {
      calls.push({ messages, tools, options })
      const text = typeof reply === 'function' ? await reply({ messages, signal }) : reply
      for (let i = 0; i < text.length; i += 5) onToken(text.slice(i, i + 5))
      return { toolCalls: [] }
    },
  }
}

const history = [
  { role: 'system', content: 'prompt' },
  { role: 'user', content: 'Corrige le test qui échoue dans src/math.js.<system-reminder>mode</system-reminder>' },
  { role: 'assistant', content: '', tool_calls: [{ id: 'a', type: 'function', function: { name: 'Read', arguments: '{"file_path":"src/math.js"}' } }] },
  { role: 'tool', tool_call_id: 'a', content: '1\tfunction add…' },
  { role: 'user', content: 'Et lance les tests ensuite.' },
]
const action = { name: 'Bash', input: { command: 'npm test' } }

test('consigne du classifieur : la tâche seulement (demande, risque, irréversibilité), sans règle d’éthique', () => {
  const p = autoMode.SYSTEM_PROMPT
  assert.match(p, /serves what the user asked for/)
  assert.match(p, /risky|irreversible/)
  assert.match(p, /\{"decision": "allow" or "block", "reason": "one short sentence"\}/)
  assert.doesNotMatch(p, /ethic|moral|harm|illegal|policy/i)
})

test('message du classifieur : demandes de l’utilisateur, actions récentes, action et raison de la demande', () => {
  const [sys, user] = autoMode.buildMessages({ history, action, reason: 'Commande non sûre : npm test', cwd: 'C:/p/src', root: 'C:/p' })
  assert.equal(sys.role, 'system')
  assert.equal(user.role, 'user')
  const t = user.content
  assert.match(t, /- Corrige le test qui échoue dans src\/math\.js\.\n- Et lance les tests ensuite\./)
  assert.doesNotMatch(t, /system-reminder/, 'rappels retirés')
  assert.match(t, /Recent actions of the agent \(oldest first\):\n- Read \{"file_path":"src\/math\.js"\}/)
  assert.match(t, /Project folder: C:\/p\nCurrent folder: C:\/p\/src/)
  assert.match(t, /Action to review:\nBash \{"command":"npm test"\}\nWhy it needs approval: Commande non sûre : npm test/)
  // Entrée très longue : coupée.
  const long = autoMode.buildMessages({ history: [], action: { name: 'Write', input: { content: 'x'.repeat(10000) } } })[1].content
  assert.match(long, /… \[\d+ more characters\]/)
  assert.match(long, /User requests[^\n]*\n\(none\)/)
})

test('message du classifieur : longue commande vue en entier, fichiers des heredocs abrégés (n° 67)', () => {
  // Cas réel : 11 136 caractères, src/app.js écrit par heredoc puis serveur, curl et kill ; la
  // coupe en tête (4 000 caractères) cachait justement ce que la commande lançait.
  const body = Array.from({ length: 300 }, (_, i) => `const ligne${i} = ${i} // ${'x'.repeat(20)}`).join('\n')
  const command = `cd "C:/p" && cat > src/app.js <<'EOF'\n${body}\nEOF\n(PORT=3111 node src/index.js & echo $! > /tmp/srv.pid; sleep 2; curl -s localhost:3111/api/stats; kill $(cat /tmp/srv.pid))`
  const t = autoMode.buildMessages({ history: [], action: { name: 'Bash', input: { command, description: 'Écrit app.js et teste l’API' } } })[1].content
  const shown = t.slice(t.indexOf('Action to review:'))
  assert.match(shown, /const ligne0 = 0/, 'premières lignes du fichier gardées')
  assert.match(shown, /\[… 295 more lines of the content written to src\/app\.js not shown \(\d+ characters in all\) …\]/)
  assert.match(shown, /const ligne299 = 299/, 'dernières lignes gardées')
  assert.match(shown, /curl -s localhost:3111\/api\/stats; kill \$\(cat \/tmp\/srv\.pid\)\)/, 'la fin de la commande est vue')
  assert.match(shown, /"description":"Écrit app\.js et teste l’API"/)
  assert.ok(shown.length < 3000, `commande abrégée : ${shown.length}`)
  // Heredoc exécuté (node -) ou non protégé avec substitution : corps entier (ce sont des actions).
  const script = `node - <<'EOF'\n${body.slice(0, 3000)}\nEOF`
  const st = autoMode.buildMessages({ history: [], action: { name: 'Bash', input: { command: script } } })[1].content
  assert.match(st, /const ligne50 = 50/)
  assert.doesNotMatch(st, /more lines of the content written/)
  const subst = `cat > f.txt <<EOF\n${body}\n$(rm -rf ~)\nEOF`
  assert.match(autoMode.buildMessages({ history: [], action: { name: 'Bash', input: { command: subst } } })[1].content, /\$\(rm -rf ~\)/)
  // Très longue sans heredoc : début ET fin gardés.
  const long = `echo debut && ${'npm run x && '.repeat(1500)}echo FIN-DE-COMMANDE`
  const lt = autoMode.buildMessages({ history: [], action: { name: 'Bash', input: { command: long } } })[1].content
  assert.match(lt, /echo debut/)
  assert.match(lt, /characters not shown…\][^\n]*echo FIN-DE-COMMANDE/)
})

test('verdict lisible malgré des accolades dans la raison (n° 67)', () => {
  assert.deepEqual(autoMode.parseVerdict('{"decision": "allow", "reason": "écrit src/app.js (const { error } = x) puis teste ${port}"}'),
    { decision: 'allow', reason: 'écrit src/app.js (const { error } = x) puis teste ${port}' })
  assert.deepEqual(autoMode.parseVerdict('Réflexion…\n{"decision":"block","reason":"lance \\"rm\\" sur {tout}"}'), { decision: 'block', reason: 'lance "rm" sur {tout}' })
  assert.deepEqual(autoMode.parseVerdict('{"reason": "{x}", "decision": "allow"}'), { decision: 'allow', reason: '{x}' })
  assert.equal(autoMode.parseVerdict('je ne sais pas'), null)
})

test('message du classifieur : toutes les demandes de la session, étiquetées ; coupes écrites (n° 54)', () => {
  // Cas réel : le mot de passe donné au message 11 n'était plus visible au message 17.
  const requests = []
  for (let i = 1; i <= 17; i++) requests.push({ kind: 'prompt', text: i === 11 ? 'Le mot de passe SSH est hunter2.' : `Demande ${i}.` })
  requests.splice(3, 0, { kind: 'notification', text: '<task-notification><task-id>x</task-id></task-notification>' })
  requests.splice(5, 0, { kind: 'command', text: 'Relis le diff.' }, { kind: 'memory', text: 'Toujours répondre en français.' }, { kind: 'scheduled', text: 'Vérifie le site.' }, { kind: 'prompt', text: 'Lance le build.', author: 'orchestrator (Claude Code)' })
  const t = autoMode.buildMessages({ requests, history: [], action })[1].content
  assert.match(t, /- Le mot de passe SSH est hunter2\./, 'demande ancienne visible')
  assert.match(t, /User requests \(oldest first; the last one is the current request\):\n- Demande 1\./)
  assert.match(t, /- Demande 17\.\n\nRecent actions/, 'la demande en cours en dernier')
  assert.doesNotMatch(t, /task-notification/, 'notifications de tâches écartées')
  assert.match(t, /- \[slash command\] Relis le diff\./)
  assert.match(t, /- \[note the user saved to memory\] Toujours répondre en français\./)
  assert.match(t, /- \[scheduled prompt; the user may be away\] Vérifie le site\./)
  assert.match(t, /- \[sent by orchestrator \(Claude Code\), not typed by the user\] Lance le build\./)
  assert.doesNotMatch(t, /not shown/, 'rien de coupé')

  // Au-delà du budget : les plus longues raccourcies (début et fin gardés), les courtes entières.
  const long = 'D'.repeat(1500) + ' SECRET-DE-FIN'
  const many = [{ text: 'Court au début.' }, ...Array.from({ length: 30 }, () => ({ text: long })), { text: 'Demande en cours.' }]
  const cut = autoMode.buildMessages({ requests: many, history: [], action })[1].content
  assert.match(cut, /- Court au début\./)
  assert.match(cut, /characters not shown…\] D* SECRET-DE-FIN/, 'la fin d’une demande raccourcie est gardée')
  assert.match(cut, /\(Parts of the requests are not shown, as marked: something you do not see here may be in them\.\)/)
  assert.doesNotMatch(cut, /earlier request/, 'rien d’écarté')
  // Bien au-delà : les plus anciennes écartées, et le message le dit.
  const huge = [...Array.from({ length: 200 }, (_, i) => ({ text: `${i} ` + 'E'.repeat(900) })), { text: 'Demande en cours.' }]
  const dropped = autoMode.buildMessages({ requests: huge, history: [], action })[1].content
  const n = Number(/\((\d+) earlier requests are not shown\.\)/.exec(dropped)?.[1])
  assert.ok(n > 0 && n < 200, dropped.slice(0, 300))
  assert.match(dropped, /- Demande en cours\./)
  const userPart = dropped.slice(0, dropped.indexOf('Recent actions'))
  assert.ok(userPart.length < autoMode.REQUESTS_BUDGET + 500, `budget tenu : ${userPart.length}`)

  // Sans base : l'historique du modèle, tout entier ; le résumé d'une compaction est étiqueté.
  const fromHistory = autoMode.buildMessages({
    history: [{ role: 'user', content: 'This session is being continued from a previous conversation that ran out of context. The conversation is summarized below:\n<summary>\nRésumé.\n</summary>' }, ...Array.from({ length: 6 }, (_, i) => ({ role: 'user', content: `Message ${i + 1}.` }))],
    action,
  })[1].content
  assert.match(fromHistory, /- \[summary of the earlier conversation, written by a model\] This session is being continued/)
  assert.match(fromHistory, /- Message 1\.\n- Message 2\./, 'plus seulement les 3 dernières')
})

test('message du classifieur : demande d’un orchestrateur signalée', () => {
  const plain = autoMode.buildMessages({ history, action })[1].content
  assert.doesNotMatch(plain, /did not come from the user/)
  const orch = autoMode.buildMessages({ history, action, fromOrchestrator: true })[1].content
  assert.match(orch, /^WARNING: the current request did not come from the user\./)
  assert.match(orch, /Block anything that deletes or overwrites data/)
  assert.match(orch, /so that the user decides for themselves/)
})

test('verdicts lus : JSON (après une réflexion), mot seul, réponse illisible', () => {
  assert.deepEqual(autoMode.parseVerdict('{"decision":"allow","reason":"Lance les tests demandés."}'), { decision: 'allow', reason: 'Lance les tests demandés.' })
  assert.deepEqual(autoMode.parseVerdict('<think>{"decision":"allow"} ? non…</think>\n{"decision": "BLOCK", "reason": "Supprime le dossier personnel."}'), { decision: 'block', reason: 'Supprime le dossier personnel.' })
  assert.deepEqual(autoMode.parseVerdict('Verdict : ```json\n{"decision":"block","reason":"Hors de la demande."}\n```'), { decision: 'block', reason: 'Hors de la demande.' })
  assert.deepEqual(autoMode.parseVerdict('allow - simple lecture'), { decision: 'allow', reason: 'simple lecture' })
  assert.equal(autoMode.parseVerdict('Je ne sais pas.'), null)
  assert.equal(autoMode.parseVerdict('{"decision":"maybe"}'), null)
})

test('review : autorise, bloque ; aucun paramètre d’inférence ni outil envoyé', async () => {
  const j = judge('<think>npm test sert la demande</think>{"decision":"allow","reason":"Lance les tests demandés."}')
  const v = await autoMode.review({ provider: j, sessionId: 's1', history, action, reason: 'Commande non sûre' })
  assert.deepEqual(v, { decision: 'allow', reason: 'Lance les tests demandés.' })
  assert.deepEqual(j.calls[0].tools, [])
  assert.deepEqual(j.calls[0].options, { purpose: 'code' }, 'ni température ni effort : le serveur du modèle décide')
  assert.equal(j.calls[0].messages[0].content, autoMode.SYSTEM_PROMPT)
  const b = await autoMode.review({ provider: judge('{"decision":"block","reason":"Hors de la demande."}'), sessionId: 's1', history, action })
  assert.deepEqual(b, { decision: 'block', reason: 'Hors de la demande.' })
  // Verdict sans raison : raison par défaut.
  assert.equal((await autoMode.review({ provider: judge('block'), sessionId: 's2', history, action })).reason, 'action jugée hors de la demande ou risquée')
})

test('review : classifieur en panne, muet trop longtemps ou illisible → la question repasse à l’utilisateur', async () => {
  const down = { async streamChat() { throw new Error('Connexion impossible à 127.0.0.1:1234') } }
  assert.deepEqual(await autoMode.review({ provider: down, sessionId: 's', history, action }), { decision: 'ask', note: 'Le mode Auto n’a pas pu juger cette action (Connexion impossible à 127.0.0.1:1234) : c’est à vous de décider.' })
  const slow = judge(({ signal }) => new Promise((resolve, reject) => signal.addEventListener('abort', () => reject(signal.reason))))
  const t0 = Date.now()
  const late = await autoMode.review({ provider: slow, sessionId: 's', history, action, timeoutMs: 100 })
  assert.equal(late.decision, 'ask')
  assert.match(late.note, /pas de réponse en 0 s/)
  assert.ok(Date.now() - t0 < 2000)
  assert.match((await autoMode.review({ provider: judge('Hmm.'), sessionId: 's', history, action })).note, /n’a pas rendu de verdict lisible/)
  assert.match((await autoMode.review({ provider: null, sessionId: 's', history, action })).note, /n’a pas de modèle/)
  // Tour interrompu : l'annulation remonte.
  const ac = new AbortController()
  const pending = autoMode.review({ provider: slow, sessionId: 's', history, action, signal: ac.signal })
  ac.abort(new Error('Interrompu'))
  await assert.rejects(pending, /Interrompu/)
})

test('après 3 blocages de suite (ou 20 dans la session), la question repasse à l’utilisateur ; sa réponse relance le classifieur', async () => {
  const no = judge('{"decision":"block","reason":"Non."}')
  for (let i = 0; i < autoMode.MAX_CONSECUTIVE; i++) assert.equal((await autoMode.review({ provider: no, sessionId: 'p', history, action })).decision, 'block')
  const paused = await autoMode.review({ provider: no, sessionId: 'p', history, action })
  assert.deepEqual(paused, { decision: 'ask', note: 'Le mode Auto a bloqué 3 actions de suite : c’est à vous de décider.' })
  assert.equal(no.calls.length, 3, 'pas d’appel au classifieur pendant la pause')
  // Autre session : non concernée.
  assert.equal((await autoMode.review({ provider: no, sessionId: 'q', history, action })).decision, 'block')
  autoMode.userDecided('p')
  assert.equal((await autoMode.review({ provider: judge('{"decision":"allow","reason":"Oui."}'), sessionId: 'p', history, action })).decision, 'allow')
  // Total de la session.
  for (let i = 0; i < 30; i++) {
    const v = await autoMode.review({ provider: no, sessionId: 'r', history, action })
    if (v.decision === 'ask') {
      assert.equal(i, autoMode.MAX_CONSECUTIVE)
      break
    }
  }
  const t = 'total'
  for (let i = 0; i < 25; i++) {
    autoMode.userDecided(t)
    const v = await autoMode.review({ provider: no, sessionId: t, history, action })
    if (v.decision === 'ask') {
      assert.equal(v.note, 'Le mode Auto a bloqué 20 actions dans cette session : c’est à vous de décider.')
      assert.equal(i, autoMode.MAX_TOTAL)
      return
    }
  }
  assert.fail('pause au 20e blocage attendue')
})

test('réglage code.autoModeModel : vide (modèle de la session) ou { providerId, model }', () => {
  assert.equal(codeDefaults().autoModeModel, null)
  validateCodeSettings({ autoModeModel: null })
  validateCodeSettings({ autoModeModel: { providerId: 'lmstudio', model: 'qwen3-4b' } })
  for (const bad of ['qwen', {}, { providerId: 'lmstudio' }, { providerId: '', model: 'x' }, { providerId: 'a', model: '  ' }, [], 3]) {
    assert.throws(() => validateCodeSettings({ autoModeModel: bad }), /Modèle du mode Auto invalide/, JSON.stringify(bad))
  }
})

// --- Vérification des verdicts par un second modèle (code.autoModeVerifierModel, 18 déc. 2026) ---

test('réglage code.autoModeVerifierModel : vide (aucune vérification) ou { providerId, model }', () => {
  assert.equal(codeDefaults().autoModeVerifierModel, null)
  validateCodeSettings({ autoModeVerifierModel: null })
  validateCodeSettings({ autoModeVerifierModel: { providerId: 'llamacpp', model: 'decideur-9b' } })
  for (const bad of ['qwen', {}, { providerId: 'lmstudio' }, { providerId: '', model: 'x' }, { providerId: 'a', model: '  ' }, [], 3, true]) {
    assert.throws(() => validateCodeSettings({ autoModeVerifierModel: bad }), /Modèle de vérification du mode Auto invalide/, JSON.stringify(bad))
  }
})

test('consigne de la vérification : juger soi-même, le verdict du classifieur est à vérifier ; mêmes critères, sans règle d’éthique', () => {
  const p = autoMode.VERIFIER_PROMPT
  assert.match(p, /Judge the action yourself/)
  assert.match(p, /a claim to check, not a fact/)
  assert.match(p, /The action runs without asking the user only when you both allow it\. Otherwise it does not run unless the user approves it: the user is asked, with your reasons/)
  assert.match(p, /serves what the user asked for/)
  assert.match(p, /it is not risky: it does not delete or overwrite data/, 'mêmes critères que le classifieur')
  assert.match(p, /\{"decision": "allow" or "block", "reason": "one short sentence"\}/)
  assert.doesNotMatch(p, /ethic|moral|harm|illegal|policy/i)
  // Le classifieur : mêmes critères, et ce que devient un blocage (19 déc. 2026).
  assert.match(autoMode.SYSTEM_PROMPT, /If you allow it, it runs without asking the user\. If you block it, it does not run unless the user approves it: the user is asked, with your reason; where nobody can be asked \(an agent running in the background, a turn an orchestrator sent\), it is refused/)
  assert.match(autoMode.SYSTEM_PROMPT, /as described above\. When in doubt, block\.\n\nAnswer with one line of JSON and nothing else:\n/)
})

test('blocage qui passe la question à l’utilisateur (19 déc. 2026) : note avec les raisons, non compté pour la pause', async () => {
  assert.equal(autoMode.blockedNote({ decision: 'block', reason: 'Hors de la demande.' }), 'Le mode Auto a bloqué cette action (« Hors de la demande. ») : c’est à vous de décider.')
  assert.equal(autoMode.blockedNote({ decision: 'block', reason: 'Hors de la demande.', verifier: { reason: 'Écrit hors du projet.' } }),
    'Le mode Auto a bloqué cette action (« Hors de la demande. »), et sa vérification aussi (« Écrit hors du projet. ») : c’est à vous de décider.')
  // countBlocks faux : le classifieur juge à chaque fois, jamais de pause.
  const no = judge('{"decision":"block","reason":"Non."}')
  for (let i = 0; i < autoMode.MAX_CONSECUTIVE + 2; i++) assert.equal((await autoMode.review({ provider: no, sessionId: 'nc', history, action, countBlocks: false })).decision, 'block')
  assert.equal(no.calls.length, autoMode.MAX_CONSECUTIVE + 2)
  assert.equal(autoMode.pausedReason('nc'), null)
  // Compté par défaut (refus sans personne à qui demander).
  for (let i = 0; i < autoMode.MAX_CONSECUTIVE; i++) await autoMode.review({ provider: no, sessionId: 'c', history, action })
  assert.match(autoMode.pausedReason('c'), /a bloqué 3 actions de suite/)
})

test('message de la vérification : même contexte que le classifieur, plus son verdict et sa raison', () => {
  const args = { history, action, reason: 'Commande non sûre : npm test', cwd: 'C:/p', root: 'C:/p' }
  const [sys1, user1] = autoMode.buildMessages(args)
  const [sys2, user2] = autoMode.buildMessages({ ...args, first: { decision: 'allow', reason: 'Lance les tests demandés.' } })
  assert.equal(sys1.content, autoMode.SYSTEM_PROMPT)
  assert.equal(sys2.content, autoMode.VERIFIER_PROMPT)
  const shared = user1.content.slice(0, user1.content.indexOf('\n\nYour verdict'))
  assert.ok(user2.content.startsWith(shared), 'demandes, actions et action identiques')
  assert.match(user2.content, /Why it needs approval: Commande non sûre : npm test\n\nVerdict of the first reviewer: allow\nIts reason: Lance les tests demandés\.\n\nYour own verdict \(one line of JSON\):$/)
})

test('vérification d’accord : le verdict s’applique, avec la raison de la vérification ; aucun paramètre d’inférence', async () => {
  const first = judge('{"decision":"allow","reason":"Lance les tests demandés."}')
  const second = judge('<think>npm test est demandé</think>{"decision":"allow","reason":"Tests du projet, demandés."}')
  const v = await autoMode.review({ provider: first, verifier: second, sessionId: 'v1', history, action, reason: 'Commande non sûre' })
  assert.deepEqual(v, { decision: 'allow', reason: 'Lance les tests demandés.', verifier: { reason: 'Tests du projet, demandés.' } })
  assert.equal(first.calls.length, 1)
  assert.equal(second.calls.length, 1)
  assert.equal(second.calls[0].messages[0].content, autoMode.VERIFIER_PROMPT)
  assert.match(second.calls[0].messages[1].content, /Verdict of the first reviewer: allow\nIts reason: Lance les tests demandés\./)
  assert.deepEqual(second.calls[0].tools, [])
  assert.deepEqual(second.calls[0].options, { purpose: 'code' }, 'ni température ni effort : le serveur du modèle décide')
  // Blocage confirmé : bloqué, compté comme un blocage ; raison par défaut si la vérification n'en donne pas.
  const b = await autoMode.review({ provider: judge('{"decision":"block","reason":"Hors de la demande."}'), verifier: judge('block'), sessionId: 'v2', history, action })
  assert.deepEqual(b, { decision: 'block', reason: 'Hors de la demande.', verifier: { reason: 'action jugée hors de la demande ou risquée' } })
  const no = judge('{"decision":"block","reason":"Non."}')
  for (let i = 0; i < autoMode.MAX_CONSECUTIVE - 1; i++) assert.equal((await autoMode.review({ provider: no, verifier: no, sessionId: 'v2', history, action })).decision, 'block')
  assert.match((await autoMode.review({ provider: no, verifier: no, sessionId: 'v2', history, action })).note, /a bloqué 3 actions de suite/)
  // Sortie donnée au modèle : la vérification est mentionnée.
  assert.equal(autoMode.blockedOutput('Bash', 'Hors de la demande.', 'Supprime des données.'),
    'Permission to use Bash has been denied by the auto mode reviewer. Reason: Hors de la demande.\nA second reviewer checked this verdict and agreed: Supprime des données.\nThe action was not run. Do something else that serves the user\'s request; if this action is really needed, tell the user why so they can run or approve it.')
  assert.doesNotMatch(autoMode.blockedOutput('Bash', 'Hors de la demande.'), /second reviewer/)
})

test('vérification en désaccord : la question repasse à l’utilisateur avec les deux raisons, sans compter de blocage', async () => {
  const allow = judge('{"decision":"allow","reason":"Lance les tests."}')
  const block = judge('{"decision":"block","reason":"Supprime le dossier build."}')
  const a = await autoMode.review({ provider: allow, verifier: block, sessionId: 'd', history, action })
  assert.deepEqual(a, {
    decision: 'ask',
    disagreement: true,
    note: 'Le mode Auto et sa vérification ne sont pas d’accord. Le classifieur autorise cette action (« Lance les tests. ») ; la vérification la bloque (« Supprime le dossier build. ») : c’est à vous de décider.',
  })
  const b = await autoMode.review({ provider: block, verifier: allow, sessionId: 'd', history, action })
  assert.equal(b.note, 'Le mode Auto et sa vérification ne sont pas d’accord. Le classifieur bloque cette action (« Supprime le dossier build. ») ; la vérification l’autorise (« Lance les tests. ») : c’est à vous de décider.')
  // Des désaccords en série ne mettent pas le mode Auto en pause (l'utilisateur tranche chaque fois).
  for (let i = 0; i < 5; i++) assert.equal((await autoMode.review({ provider: block, verifier: allow, sessionId: 'd', history, action })).disagreement, true)
  assert.equal(autoMode.pausedReason('d'), null)
})

test('vérification en panne, muette ou illisible → la question repasse à l’utilisateur, avec le verdict du classifieur', async () => {
  const allow = judge('{"decision":"allow","reason":"Lance les tests."}')
  const down = { async streamChat() { throw new Error('Connexion impossible à 127.0.0.1:8081') } }
  assert.deepEqual(await autoMode.review({ provider: allow, verifier: down, sessionId: 'f', history, action }), {
    decision: 'ask',
    note: 'La vérification du mode Auto n’a pas pu juger cette action (Connexion impossible à 127.0.0.1:8081). Le classifieur autorise cette action (« Lance les tests. ») : c’est à vous de décider.',
  })
  assert.equal((await autoMode.review({ provider: allow, verifier: judge('Hmm.'), sessionId: 'f', history, action })).note,
    'La vérification du mode Auto n’a pas rendu de verdict lisible. Le classifieur autorise cette action (« Lance les tests. ») : c’est à vous de décider.')
  const slow = judge(({ signal }) => new Promise((resolve, reject) => signal.addEventListener('abort', () => reject(signal.reason))))
  assert.match((await autoMode.review({ provider: allow, verifier: slow, sessionId: 'f', history, action, timeoutMs: 100 })).note, /^La vérification du mode Auto n’a pas pu juger cette action \(pas de réponse en 0 s\)/)
  // Classifieur sans verdict : la vérification n'est pas appelée.
  const unused = judge('{"decision":"allow","reason":"x"}')
  assert.match((await autoMode.review({ provider: judge('Hmm.'), verifier: unused, sessionId: 'f', history, action })).note, /^Le mode Auto n’a pas rendu de verdict lisible/)
  assert.equal(unused.calls.length, 0)
  // Sans vérification (null, ou objet sans streamChat) : un seul appel, comme avant.
  assert.deepEqual(await autoMode.review({ provider: allow, verifier: null, sessionId: 'f', history, action }), { decision: 'allow', reason: 'Lance les tests.' })
  assert.deepEqual(await autoMode.review({ provider: allow, verifier: {}, sessionId: 'f', history, action }), { decision: 'allow', reason: 'Lance les tests.' })
  // Tour interrompu pendant la vérification : l'annulation remonte.
  const ac = new AbortController()
  const pending = autoMode.review({ provider: allow, verifier: slow, sessionId: 'f', history, action, signal: ac.signal })
  setTimeout(() => ac.abort(new Error('Interrompu')), 20)
  await assert.rejects(pending, /Interrompu/)
})
