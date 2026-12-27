'use strict'

/**
 * Fichier d'un lecteur, chargé par le serveur et non par le navigateur : celui-ci suit une
 * redirection sans que l'on puisse l'arrêter, et une page piégée atteindrait ainsi un service de
 * cette machine ou du réseau local en se donnant pour l'adresse de sa vidéo.
 *
 * Même garde que web_fetch (utils/tools/web.js) à chaque étape : toutes les adresses du nom sont
 * vérifiées, puis imposées à la connexion. Seule une page de cette machine (l'application que
 * l'utilisateur développe) peut faire lire un fichier de cette machine, jamais ceux d'HectorLLM.
 * Sans les cookies de la page : un fichier réservé aux membres se lit par la capture du son.
 */

const fs = require('node:fs')
const http = require('node:http')
const https = require('node:https')
const dns = require('node:dns/promises')
const { pipeline } = require('node:stream/promises')
const web = require('../../tools/web')
const policy = require('./url-policy')

const REDIRECTS = [301, 302, 303, 307, 308]
/** Les adresses de podcast passent souvent par plusieurs compteurs d'écoute. */
const MAX_REDIRECTS = 10
/** Sans un octet pendant ce temps, le chargement est abandonné. */
const IDLE_MS = 30000

/** Remplaçables par les tests. */
const deps = { lookup: (host) => dns.lookup(host, { all: true }), isPublic: web.isPublicAddress }

const refused = () => Object.assign(new Error('this address cannot be read.'), { code: 'refused' })

async function resolve(url, page) {
  if (policy.isHectorOrigin(url)) throw refused()
  const addresses = await deps.lookup(url.hostname.replace(/^\[|\]$/g, ''))
  if (!addresses.length) throw new Error('its site was not found.')
  const ownMachine = policy.isLocalPageUrl(page) && policy.isLocalPageUrl(url.href)
  if (!ownMachine && addresses.some(({ address }) => !deps.isPublic(address))) throw refused()
  return addresses
}

function get(url, addresses, { referer, signal }) {
  return new Promise((done, fail) => {
    const req = (url.protocol === 'https:' ? https : http).request(url, {
      signal, agent: false,
      lookup: (_host, options, cb) => (options.all ? cb(null, addresses) : cb(null, addresses[0].address, addresses[0].family)),
      headers: { 'User-Agent': 'HectorLLM/0.1 (web tools)', Accept: 'video/*, audio/*, */*;q=0.5', 'Accept-Encoding': 'identity', ...referer },
    }, done)
    req.setTimeout(IDLE_MS, () => req.destroy(new Error('its site stopped answering.')))
    req.on('error', fail)
    req.end()
  })
}

/**
 * Charge `src`, demandé par la page `page`. `name(type, url)` rend le chemin du fichier à écrire, ou
 * lève une erreur si le type ne convient pas. → le chemin écrit.
 */
async function download(src, { page, name, maxBytes, signal, onProgress }) {
  let url = web.parseUrl(src)
  // Comme un navigateur : l'adresse de la page n'est pas donnée à un autre site, seulement son origine.
  const referer = /^https?:/i.test(page) ? { Referer: `${new URL(page).origin}/` } : {}
  for (let hop = 0; hop <= MAX_REDIRECTS; hop++) {
    signal?.throwIfAborted()
    const res = await get(url, await resolve(url, page), { referer, signal })
    if (REDIRECTS.includes(res.statusCode)) {
      res.destroy()
      if (!res.headers.location) throw new Error('its redirect leads nowhere.')
      url = web.parseUrl(new URL(res.headers.location, url).href)
      continue
    }
    try {
      if (res.statusCode !== 200) throw new Error(`it could not be loaded (HTTP ${res.statusCode}).`)
      const total = Number(res.headers['content-length']) || null
      if (total > maxBytes) throw new Error('it is too large.')
      const file = name(String(res.headers['content-type'] || '').split(';')[0].trim().toLowerCase(), url)
      let size = 0
      await pipeline(res, async function* (parts) {
        for await (const part of parts) {
          size += part.length
          if (size > maxBytes) throw new Error('it is too large.')
          onProgress?.(total ? Math.min(1, size / total) : null)
          yield part
        }
      }, fs.createWriteStream(file), { signal })
      return file
    } finally {
      res.destroy()
    }
  }
  throw new Error('it redirects too many times.')
}

module.exports = { download, deps }
