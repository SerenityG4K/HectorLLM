'use strict'
// Complément « git » (scénario demo+code+git) : de vrais dépôts git jetables pour le panneau
// Git d'Hector Code.
//
//   « Panneau de commande » (s-git)      dépôt avec historique, branches et dépôt distant (nu,
//                                        local) : modifié, nouveau, supprimé, renommé, binaire ;
//                                        un commit pas encore poussé, un autre à récupérer
//   « Fusion en conflit » (s-conflit)    fusion arrêtée sur un fichier
//   « Dossier sans dépôt » (s-nu)        dossier ordinaire, sans signature git configurée
//
// Aucune configuration git de l'utilisateur n'est lue (GIT_CONFIG_GLOBAL jetable). Le faux
// modèle rédige un message de commit fixe, après une courte réflexion.

const fs = require('node:fs')
const path = require('node:path')
const { execFileSync } = require('node:child_process')

const DAY = 86_400_000

module.exports = (ctx) => {
  const { app, dataDir, requireServer, lastUserText } = ctx
  const sessions = requireServer('models/codeSession')
  const { findGit } = requireServer('utils/code/worktree')
  const exe = findGit()
  if (!exe) throw new Error('git est nécessaire à ce scénario')

  const config = path.join(dataDir, 'gitconfig')
  fs.writeFileSync(config, '[core]\n\tautocrlf = false\n[init]\n\tdefaultBranch = main\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n[protocol "file"]\n\tallow = always\n')
  // Les données de test sont dans client/target : sans plafond, git y trouverait le dépôt
  // d'HectorLLM lui-même.
  Object.assign(process.env, { GIT_CONFIG_GLOBAL: config, GIT_CONFIG_NOSYSTEM: '1', GIT_CEILING_DIRECTORIES: path.resolve(dataDir) })
  for (const k of ['GIT_AUTHOR_NAME', 'GIT_AUTHOR_EMAIL', 'GIT_COMMITTER_NAME', 'GIT_COMMITTER_EMAIL', 'GIT_DIR', 'GIT_WORK_TREE']) delete process.env[k]

  const base = path.join(dataDir, 'depots')
  const now = Date.now()
  const git = (cwd, args, env = {}) => execFileSync(exe, args, { cwd, encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, ...env } })
  const put = (dir, rel, content) => {
    const p = path.join(dir, rel)
    fs.mkdirSync(path.dirname(p), { recursive: true })
    fs.writeFileSync(p, content)
  }
  const sign = (dir) => {
    git(dir, ['config', 'user.name', 'Alex Martin'])
    git(dir, ['config', 'user.email', 'alex@example.invalid'])
  }
  const commit = (dir, message, daysAgo) => {
    const at = new Date(now - daysAgo * DAY).toISOString()
    git(dir, ['add', '-A'])
    git(dir, ['commit', '-q', '-m', message], { GIT_AUTHOR_DATE: at, GIT_COMMITTER_DATE: at })
  }

  // --- Dépôt complet ---------------------------------------------------------------------
  const root = path.join(base, 'panier')
  const remote = path.join(base, 'distant.git')
  fs.mkdirSync(root, { recursive: true })
  fs.mkdirSync(remote)
  git(remote, ['init', '-q', '--bare'])
  git(root, ['init', '-q'])
  sign(root)
  put(root, 'LISEZMOI.md', '# Panier\n\nCalcul du total d’une commande.\n')
  put(root, 'src/panier.js', 'export function total(articles) {\n  let somme = 0\n  for (const a of articles) {\n    somme += a.prix\n  }\n  return somme\n}\n')
  put(root, 'src/remise.js', 'export const remise = (total) => total * 0.9\n')
  put(root, 'src/ancien/format.js', 'export const euros = (n) => `${n.toFixed(2)} €`\n// Format des prix affichés dans le panier et sur la facture.\n// Deux décimales, symbole après le nombre.\n')
  put(root, 'src/obsolete.js', 'export const rien = null\n')
  commit(root, 'Premier jet du calcul du panier', 9)
  put(root, 'test/panier.test.js', 'import { total } from "../src/panier.js"\n')
  commit(root, 'Ajoute les tests du total', 6)
  git(root, ['tag', 'v0.1.0'])
  git(root, ['remote', 'add', 'origin', remote])
  git(root, ['push', '-q', '-u', 'origin', 'main'])
  git(root, ['branch', 'essai/livraison'])
  // Un collègue pousse un commit, que cette copie connaît sans l'avoir récupéré.
  const other = path.join(base, 'collegue')
  git(base, ['clone', '-q', remote, other])
  git(other, ['config', 'user.name', 'Camille Roy'])
  git(other, ['config', 'user.email', 'camille@example.invalid'])
  put(other, 'docs/livraison.md', 'Frais de port offerts dès 50 €.\n')
  commit(other, 'Documente les frais de port', 2)
  git(other, ['push', '-q'])
  git(root, ['fetch', '-q'])
  put(root, 'src/remise.js', 'export const remise = (total, taux = 0.1) => total * (1 - taux)\n')
  commit(root, 'Rend le taux de remise réglable\n\nLe taux était écrit en dur : les soldes demandaient de modifier le code.', 1)
  // Modifications en cours.
  put(root, 'src/panier.js', 'export function total(articles) {\n  let somme = 0\n  for (const a of articles) {\n    // Une ligne sans quantité compte pour un article.\n    somme += a.prix * (a.quantite ?? 1)\n  }\n  return Math.round(somme * 100) / 100\n}\n')
  put(root, 'src/tva.js', 'export const TAUX = 0.2\n\nexport function avecTva(total) {\n  return total * (1 + TAUX)\n}\n')
  put(root, 'images/logo.bin', Buffer.from([0, 1, 2, 3, 0, 255, 254, 0]))
  fs.rmSync(path.join(root, 'src/obsolete.js'))
  git(root, ['mv', 'src/ancien/format.js', 'src/format.js'])

  // --- Fusion arrêtée ----------------------------------------------------------------------
  const conflict = path.join(base, 'conflit')
  fs.mkdirSync(conflict)
  git(conflict, ['init', '-q'])
  sign(conflict)
  put(conflict, 'prix.txt', 'prix : 10 €\n')
  commit(conflict, 'Prix de départ', 4)
  git(conflict, ['switch', '-q', '-c', 'hausse'])
  put(conflict, 'prix.txt', 'prix : 12 €\n')
  commit(conflict, 'Augmente le prix', 3)
  git(conflict, ['switch', '-q', 'main'])
  put(conflict, 'prix.txt', 'prix : 9 €\n')
  commit(conflict, 'Baisse le prix', 2)
  try { git(conflict, ['merge', 'hausse']) } catch { /* conflit attendu */ }

  // --- Dossier ordinaire ----------------------------------------------------------------------
  const plain = path.join(base, 'notes')
  put(plain, 'idees.md', '# Idées\n')
  put(plain, '.env', 'CLE=exemple\n')

  const session = (id, dir, title) => sessions.createSession({ id, root: dir, title, providerId: 'lmstudio', model: 'modele-test', mode: 'acceptEdits' })
  session('s-nu', plain, 'Dossier sans dépôt')
  session('s-conflit', conflict, 'Fusion en conflit')
  session('s-git', root, 'Panneau de commande')

  // Message de commit : une réflexion, puis le texte, en flux.
  app.post('/fake/v1/chat/completions', (req, res, next) => {
    if (!/^Write the git commit message/.test(lastUserText(req.body?.messages || []))) return next()
    const words = '<think>Quantités et arrondi.</think>Compte les quantités dans le total\n\nArrondit aussi le montant au centime.'.split(/(?<= )/)
    res.setHeader('Content-Type', 'text/event-stream')
    let i = 0
    const tick = () => {
      if (res.destroyed) return
      if (i < words.length) {
        res.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: { content: words[i++] } }] })}\n\n`)
        return setTimeout(tick, 25)
      }
      res.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`)
      res.end('data: [DONE]\n\n')
    }
    tick()
  })
}
