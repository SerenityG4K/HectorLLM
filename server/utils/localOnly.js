'use strict'

// Barrière du serveur local, devant toutes ses routes : lire les discussions et lancer des
// commandes n'est permis qu'au client d'Hector et aux programmes de cette machine, jamais à une
// page web. Écouter sur 127.0.0.1 n'y suffit pas : le navigateur de l'utilisateur y accède aussi.
//
// - `Host` : le nom d'un site qui résout vers 127.0.0.1 reste dans cet en-tête (rebond DNS).
// - `Origin` : une page l'envoie dès qu'elle veut lire la réponse ou modifier quelque chose ; le
//   client natif, jamais. « null » n'est pas une exception : c'est ce qu'envoient un fichier HTML
//   ouvert depuis le disque et un cadre isolé d'un site.
// - `Sec-Fetch-Site` : images, scripts et cadres d'une page partent sans `Origin`.

const ALLOWED_HOST = /^(?:127\.0\.0\.1|localhost|\[::1\])(?::\d{1,5})?$/i
// Seule page où un site a le droit de renvoyer le navigateur : le retour d'une connexion OAuth.
const RETURN_PATH = '/api/connectors/oauth/callback'

function fromAnotherPage(req) {
  const site = req.headers['sec-fetch-site']
  if (site === undefined || site === 'none' || site === 'same-origin') return false
  return !(req.method === 'GET' && req.path === RETURN_PATH && req.headers['sec-fetch-mode'] === 'navigate')
}

function localOnly(req, res, next) {
  if (!ALLOWED_HOST.test(String(req.headers.host || ''))) return res.status(403).json({ error: 'Hôte non autorisé.' })
  if (req.headers.origin !== undefined || fromAnotherPage(req)) {
    return res.status(403).json({ error: 'Origine non autorisée : ce serveur ne répond qu’au client d’Hector, jamais à une page web.' })
  }
  next()
}

module.exports = { localOnly }
