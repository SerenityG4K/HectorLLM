'use strict'
// Complément « media » du serveur de test (scénario demo+media) : images et vidéos rendues
// par l'IA, pour la visionneuse (tests/ui_viewer.rs).
//   - discussion « c-media » : une vidéo, une image et un rapport remis (present_files), puis
//     un SVG seul ;
//   - session Hector Code « s-media » : quatre médias remis d'un coup (SendUserFile), une
//     vidéo seule, et des liens vers une image dans la réponse.
// La vidéo est celle de tests/fixtures/media : rouge, puis bleue à 1,5 s.

const fs = require('node:fs')
const path = require('node:path')
const zlib = require('node:zlib')

const VIDEO = path.join(__dirname, '..', 'media', 'deux-couleurs.mp4')

function crc(buf) {
  let c = ~0
  for (const b of buf) {
    c ^= b
    for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1))
  }
  return ~c >>> 0
}

/** PNG RGBA dont chaque pixel vient de `at(x, y)`. */
function png(width, height, at) {
  const raw = Buffer.alloc((width * 4 + 1) * height)
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) raw.set(at(x, y), y * (width * 4 + 1) + 1 + x * 4)
  }
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data])
    const out = Buffer.alloc(body.length + 8)
    out.writeUInt32BE(data.length, 0)
    body.copy(out, 4)
    out.writeUInt32BE(crc(body), body.length + 4)
    return out
  }
  const head = Buffer.alloc(13)
  head.writeUInt32BE(width, 0)
  head.writeUInt32BE(height, 4)
  head.set([8, 6, 0, 0, 0], 8)
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', head), chunk('IDAT', zlib.deflateSync(raw)), chunk('IEND', Buffer.alloc(0))])
}

const SVG = `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200" viewBox="0 0 320 200">
  <rect x="20" y="20" width="280" height="160" rx="18" fill="#e2b0a0"/>
  <circle cx="90" cy="100" r="42" fill="#7a3b2e"/>
  <text x="150" y="108" font-family="Segoe UI" font-size="26" fill="#3b2a25">Schéma</text>
</svg>
`

module.exports = (ctx) => {
  const { conversations, dataDir } = ctx
  const { saveArtifact } = ctx.requireServer('utils/tools/storage')
  const sessions = ctx.requireServer('models/codeSession')

  const landscape = png(1600, 900, (x, y) => [40 + (x * 180) / 1600, 90 + (y * 120) / 900, 200 - (y * 150) / 900, 255])
  const portrait = png(600, 1000, (x, y) => [230, 120 + (y * 100) / 1000, 60 + (x * 120) / 600, 255])
  // Disque sur fond transparent.
  const cutout = png(400, 400, (x, y) => (Math.hypot(x - 200, y - 200) < 150 ? [60, 140, 90, 255] : [0, 0, 0, 0]))

  conversations.createConversation({ id: 'c-media', title: 'Images et vidéos rendues', providerId: 'lmstudio', model: 'modele-test' })
  conversations.addMessage({ id: 'c-media_m1', conversationId: 'c-media', role: 'user', content: 'Montre-moi le rendu, en image et en vidéo.', attachments: [{ name: 'croquis.png', type: 'image/png', dataUrl: 'data:image/png;base64,' + cutout.toString('base64') }] })
  conversations.addMessage({ id: 'c-media_m2', conversationId: 'c-media', role: 'assistant', content: 'Voici le rendu et son schéma.' })
  const files = [
    saveArtifact('c-media', 'rendu.png', landscape),
    saveArtifact('c-media', 'animation.mp4', fs.readFileSync(VIDEO)),
    saveArtifact('c-media', 'rapport.md', '# Rapport\n'),
  ]
  const schema = saveArtifact('c-media', 'schema.svg', SVG)
  conversations.updateMessageTools('c-media', 'c-media_m2', [
    { id: 'm-files', name: 'present_files', label: 'Fichiers disponibles', status: 'success', result: { files } },
    { id: 'm-svg', name: 'present_files', label: 'Fichiers disponibles', status: 'success', result: { files: [schema] } },
  ], [])

  const root = path.join(dataDir, 'projet-media')
  fs.mkdirSync(path.join(root, 'rendus'), { recursive: true })
  const write = (name, data) => {
    const file = path.join(root, 'rendus', name)
    fs.writeFileSync(file, data)
    return { path: file, name, size: fs.statSync(file).size, isDir: false, exists: true }
  }
  const shared = [write('paysage.png', landscape), write('portrait.png', portrait), write('detourage.png', cutout), write('film.mp4', fs.readFileSync(VIDEO))]
  const alone = write('bande-annonce.mp4', fs.readFileSync(VIDEO))
  const broken = write('abimee.png', 'ceci n’est pas une image')
  sessions.createSession({ id: 's-media', root, title: 'Rendus de la scène', providerId: 'lmstudio', model: 'modele-test' })
  sessions.addMessage({ sessionId: 's-media', role: 'user', kind: 'prompt', content: 'Rends la scène en image et en vidéo.' })
  const sent = (id, list, caption) => ({ type: 'tool', id, name: 'SendUserFile', input: { files: list.map((f) => f.path), caption }, status: 'success', output: 'Presented.', startedAt: 1, finishedAt: 2, display: { files: list, caption } })
  sessions.addMessage({
    sessionId: 's-media',
    role: 'assistant',
    kind: 'turn',
    blocks: [
      sent('sf1', shared, 'Les quatre rendus.'),
      sent('sf2', [alone], 'La bande-annonce.'),
      sent('sf3', [broken], 'Un fichier abîmé.'),
      { type: 'text', text: '`rendus/paysage.png` est le rendu principal.' },
    ],
  })
}
