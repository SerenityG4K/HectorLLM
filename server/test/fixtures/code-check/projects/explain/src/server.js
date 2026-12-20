'use strict'

// Petit serveur HTTP de l'API d'inscription (sans framework).
const http = require('node:http')
const signup = require('./routes/signup')
const health = require('./routes/health')

const routes = {
  'POST /api/signup': signup,
  'GET /api/health': health,
}

function readJson(req) {
  return new Promise((resolve, reject) => {
    let body = ''
    req.on('data', (chunk) => {
      body += chunk
      if (body.length > 1e6) reject(Object.assign(new Error('Corps de requête trop volumineux.'), { status: 413 }))
    })
    req.on('end', () => {
      if (!body) return resolve({})
      try {
        resolve(JSON.parse(body))
      } catch {
        reject(Object.assign(new Error('JSON invalide.'), { status: 400 }))
      }
    })
    req.on('error', reject)
  })
}

function send(res, status, payload) {
  res.writeHead(status, { 'Content-Type': 'application/json; charset=utf-8' })
  res.end(JSON.stringify(payload))
}

function createServer() {
  return http.createServer(async (req, res) => {
    const handler = routes[`${req.method} ${req.url.split('?')[0]}`]
    if (!handler) return send(res, 404, { error: 'not_found' })
    try {
      const body = req.method === 'POST' ? await readJson(req) : {}
      const { status, payload } = await handler(body)
      send(res, status, payload)
    } catch (err) {
      send(res, err.status || 500, { error: err.status ? 'bad_request' : 'internal_error', message: err.message })
    }
  })
}

if (require.main === module) {
  const port = Number(process.env.PORT) || 3000
  createServer().listen(port, () => console.log(`API sur http://localhost:${port}`))
}

module.exports = { createServer, send }
