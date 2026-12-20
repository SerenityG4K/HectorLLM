'use strict'

// Serveur HTTP local d'un tour « Claude Code · abonnement » : il reçoit les hooks HTTP
// (type "http" des réglages de Claude Code) que HectorLLM déclare pour ce tour, en
// pratique le PreToolUse des outils d'édition qui sauvegarde chaque fichier juste avant
// sa modification (retour arrière « Restaurer le code »).
// 127.0.0.1, port éphémère, jeton aléatoire par tour dans l'en-tête X-Hector-Token.
// Aucune donnée d'identification Claude ne transite ici.

const http = require('node:http')
const crypto = require('node:crypto')

const MAX_BODY = 8 * 1024 * 1024

function sameToken(given, expected) {
  const a = Buffer.from(String(given || ''))
  const b = Buffer.from(expected)
  return a.length === b.length && crypto.timingSafeEqual(a, b)
}

/**
 * Ouvre le serveur. `handler(payload)` reçoit l'entrée JSON du hook et renvoie (ou promet)
 * la sortie du hook ({} = aucune décision : l'outil s'exécute normalement).
 * @returns {Promise<{ url: string, token: string, close: () => void }>}
 */
function createHookServer(handler) {
  const token = crypto.randomBytes(24).toString('hex')
  const server = http.createServer((req, res) => {
    const reply = (status, body) => {
      res.writeHead(status, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify(body ?? {}))
    }
    if (req.method !== 'POST' || req.url !== '/hook') return reply(404, {})
    if (!sameToken(req.headers['x-hector-token'], token)) return reply(403, {})
    let raw = ''
    req.setEncoding('utf8')
    req.on('data', (chunk) => {
      raw += chunk
      if (raw.length > MAX_BODY) req.destroy()
    })
    req.on('end', () => {
      let payload
      try { payload = JSON.parse(raw || '{}') } catch { return reply(400, {}) }
      // Un échec de la sauvegarde ne doit jamais bloquer l'outil : toujours {}.
      Promise.resolve()
        .then(() => handler(payload))
        .then((out) => reply(200, out && typeof out === 'object' ? out : {}), () => reply(200, {}))
    })
    req.on('error', () => {})
  })
  server.keepAliveTimeout = 1000
  return new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(0, '127.0.0.1', () => {
      resolve({
        url: `http://127.0.0.1:${server.address().port}/hook`,
        token,
        close() {
          server.close()
          server.closeAllConnections?.()
        },
      })
    })
  })
}

module.exports = { createHookServer }
