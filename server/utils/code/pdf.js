'use strict'

// Lecture des PDF pour l'outil Read, comme un lecteur de PDF : le texte de chaque page et
// son image (pdf.js de Mozilla, rendu dans Node par @napi-rs/canvas, précompilé). Le modèle
// voit la page telle que l'utilisateur la voit : une page blanche, un scan sans texte ou un
// schéma se remarquent, ce que l'examen des octets du fichier ne montre pas.

const fs = require('fs')
const path = require('path')
const { pathToFileURL } = require('url')

// Pages par appel (comme le Read de Claude Code) ; sans plage, seulement les petits PDF.
const MAX_PAGES_PER_CALL = 20
const MAX_PAGES_WITHOUT_RANGE = 10
const MAX_PDF_BYTES = 100 * 1024 * 1024
// Image d'une page : grand côté en pixels, qualité JPEG.
const IMAGE_MAX_SIDE = 1280
const JPEG_QUALITY = 75
// Page « blanche » : moins de 0,1 % de pixels encrés.
const BLANK_INK_RATIO = 0.001
// Coût d'une image de page pour un modèle de vision (≈ 32 px par jeton à 1280 px de côté).
const PAGE_IMAGE_TOKENS = 1300
// Part du contexte que les images d'un seul appel peuvent occuper.
const IMAGE_CONTEXT_SHARE = 0.3

let modulePromise = null

/** pdf.js (module ESM), chargé à la première lecture. */
function pdfjs() {
  if (!modulePromise) {
    modulePromise = import(pathToFileURL(require.resolve('pdfjs-dist/legacy/build/pdf.mjs')).href).catch((err) => {
      modulePromise = null
      throw new Error(`PDF reading is unavailable (pdfjs-dist could not be loaded: ${err.message}).`)
    })
  }
  return modulePromise
}

/** Dossier de ressources de pdf.js en URL avec barre finale (polices standard, cmaps, wasm). */
function assetDir(name) {
  const root = path.dirname(require.resolve('pdfjs-dist/package.json'))
  return path.join(root, name).replace(/\\/g, '/') + '/'
}

/**
 * Pages demandées (« 1-5 », « 3 », « 1,3,8-10 », « 12- ») → numéros, dans l'ordre, sans
 * doublon. Lève une erreur lisible par le modèle.
 */
function parsePages(spec, total) {
  const text = String(spec ?? '').trim()
  if (!text) throw new Error('pages is empty: give a page or a range, e.g. pages: "1-5".')
  const out = []
  for (const part of text.split(',').map((p) => p.trim()).filter(Boolean)) {
    const m = /^(\d+)\s*(?:[-–]\s*(\d*))?$/.exec(part)
    if (!m) throw new Error(`Invalid pages "${text}": use a page or ranges such as "1-5", "3" or "1,4-6".`)
    const from = Number(m[1])
    const to = m[2] === undefined ? from : m[2] === '' ? total : Number(m[2])
    if (from < 1 || to < from) throw new Error(`Invalid page range "${part}": pages start at 1 and a range goes up (e.g. "2-4").`)
    if (from > total) throw new Error(`This PDF has ${total} page${total > 1 ? 's' : ''}: page ${from} does not exist.`)
    for (let n = from; n <= Math.min(to, total); n++) if (!out.includes(n)) out.push(n)
  }
  if (out.length > MAX_PAGES_PER_CALL) {
    throw new Error(`Too many pages at once (${out.length}): read at most ${MAX_PAGES_PER_CALL} pages per call, e.g. pages: "${out[0]}-${out[0] + MAX_PAGES_PER_CALL - 1}".`)
  }
  return out
}

/** Texte d'une page, lignes conservées, blancs répétés réduits. */
function pageText(content) {
  const raw = (content.items || []).map((i) => (typeof i.str === 'string' ? i.str : '') + (i.hasEOL ? '\n' : '')).join('')
  return raw.replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim()
}

/** Part de pixels « encrés » (pas presque blancs) d'une image RGBA, sur un échantillon. */
function inkRatio(data) {
  let ink = 0
  let seen = 0
  for (let i = 0; i < data.length; i += 4 * 7) {
    seen++
    if (data[i + 3] > 16 && (data[i] < 235 || data[i + 1] < 235 || data[i + 2] < 235)) ink++
  }
  return seen ? ink / seen : 0
}

/**
 * Ouvre un PDF et lit les pages demandées : `{ total, pages: [{ n, text, blank, image,
 * width, height }] }`. `pages` : spécification de l'utilisateur (null : tout le document,
 * s'il est court, ou quelle que soit sa longueur avec `allPages`). `images` : rendre les
 * pages (sinon texte seul) ; `maxImages` : nombre
 * d'images de page gardées (les suivantes : texte seul, `image: null`, `imageSkipped`).
 */
async function readPdf(buffer, { pages = null, images = true, maxImages = Infinity, allPages = false, signal } = {}) {
  const lib = await pdfjs()
  const task = lib.getDocument({
    data: new Uint8Array(buffer.buffer, buffer.byteOffset, buffer.byteLength).slice(),
    standardFontDataUrl: assetDir('standard_fonts'),
    cMapUrl: assetDir('cmaps'),
    cMapPacked: true,
    wasmUrl: assetDir('wasm'),
    isEvalSupported: false,
    useSystemFonts: false,
    verbosity: 0,
  })
  let doc
  try {
    doc = await task.promise
  } catch (err) {
    await task.destroy().catch(() => {})
    if (err?.name === 'PasswordException') throw new Error('This PDF is password-protected: it cannot be read without its password.')
    throw new Error(`Invalid or damaged PDF file (${err?.message || err}).`)
  }
  try {
    const total = doc.numPages
    let wanted
    if (pages != null && String(pages).trim() !== '') wanted = parsePages(pages, total)
    else if (allPages || total <= MAX_PAGES_WITHOUT_RANGE) wanted = Array.from({ length: total }, (_, i) => i + 1)
    else {
      const err = new Error(`This PDF has ${total} pages: read it in parts with the pages parameter, at most ${MAX_PAGES_PER_CALL} pages per call (e.g. pages: "1-10").`)
      err.pdfPages = total
      throw err
    }
    const out = []
    for (const n of wanted) {
      signal?.throwIfAborted?.()
      const page = await doc.getPage(n)
      try {
        const text = pageText(await page.getTextContent())
        const entry = { n, text, blank: false, image: null, imageSkipped: false, width: 0, height: 0 }
        if (images) {
          const base = page.getViewport({ scale: 1 })
          const scale = Math.min(2, IMAGE_MAX_SIDE / Math.max(base.width, base.height))
          const viewport = page.getViewport({ scale })
          const width = Math.max(1, Math.ceil(viewport.width))
          const height = Math.max(1, Math.ceil(viewport.height))
          const { canvas, context } = doc.canvasFactory.create(width, height)
          context.fillStyle = '#ffffff'
          context.fillRect(0, 0, width, height)
          await page.render({ canvasContext: context, canvas, viewport }).promise
          entry.blank = inkRatio(context.getImageData(0, 0, width, height).data) < BLANK_INK_RATIO
          entry.width = width
          entry.height = height
          if (out.filter((p) => p.image).length < maxImages) entry.image = (await canvas.encode('jpeg', JPEG_QUALITY)).toString('base64')
          else entry.imageSkipped = true
          doc.canvasFactory.destroy?.({ canvas, context })
        } else {
          entry.blank = !text
        }
        out.push(entry)
      } finally {
        page.cleanup()
      }
    }
    return { total, pages: out }
  } finally {
    await task.destroy().catch(() => {})
  }
}

/** Images de page qu'un appel peut renvoyer pour une fenêtre de `contextLength` jetons. */
function imageBudget(contextLength) {
  const n = Number(contextLength)
  if (!Number.isFinite(n) || n <= 0) return MAX_PAGES_PER_CALL
  return Math.max(1, Math.min(MAX_PAGES_PER_CALL, Math.floor((n * IMAGE_CONTEXT_SHARE) / PAGE_IMAGE_TOKENS)))
}

/** Taille d'un PDF acceptable pour Read (lève sinon). */
function checkPdfSize(size, abs) {
  if (size > MAX_PDF_BYTES) throw new Error(`PDF file is too large to read (${(size / 1048576).toFixed(1)} MB, maximum ${MAX_PDF_BYTES / 1048576} MB): ${abs}.`)
}

module.exports = { readPdf, parsePages, checkPdfSize, imageBudget, MAX_PAGES_PER_CALL, MAX_PAGES_WITHOUT_RANGE }
