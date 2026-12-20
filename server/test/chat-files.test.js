'use strict'

// Fichiers joints au chat : extraction du texte de chaque format (utils/documents), mise en
// attente et rattachement à une discussion (utils/chatUploads), bloc transmis au modèle, outil
// view sur le texte extrait, route d'envoi des octets et tour de chat complet.

const { test, after } = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hector-chat-files-test-'))
process.env.HECTOR_DATA_DIR = dir
const { getDb } = require('../utils/database')
const settings = require('../models/setting')
const conversations = require('../models/conversation')
const { extract } = require('../utils/documents')
const { readZip } = require('../utils/documents/zip')
const { decodeText } = require('../utils/documents/text')
const uploads = require('../utils/chatUploads')
const { registry, validateArguments } = require('../utils/tools')
const { workspace, safePath } = require('../utils/tools/storage')
const { createApp } = require('../app')
const docs = require('./fixtures/documents')
const { makePdf } = require('./fixtures/pdf')

after(() => {
  getDb().close()
  assert.equal(path.dirname(path.resolve(dir)), path.resolve(os.tmpdir()))
  fs.rmSync(dir, { recursive: true, force: true })
})

const view = (args, conversationId) => {
  const tool = registry.find((t) => t.name === 'view')
  return tool.execute(validateArguments(tool, args), { conversationId, state: {} })
}

// --- Extraction --------------------------------------------------------------------------------

test('texte : jeux de caractères, BOM, UTF-16 sans BOM, binaire', () => {
  assert.deepEqual(decodeText(Buffer.from('﻿é\r\nb', 'utf8')), { text: 'é\nb', encoding: 'utf-8' })
  assert.equal(decodeText(Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from('Été', 'utf16le')])).text, 'Été')
  assert.equal(decodeText(Buffer.from('Bonjour le monde', 'utf16le')).encoding, 'utf-16le')
  assert.deepEqual(decodeText(Buffer.from([0x43, 0x61, 0x66, 0xe9, 0x20, 0x80])), { text: 'Café €', encoding: 'windows-1252' })
  assert.equal(decodeText(Buffer.from([1, 2, 0, 3, 4, 0, 0, 9, 7, 0, 5])), null)
})

test('code et texte : langage, libellé, contenu intact', async () => {
  const r = await extract(Buffer.from('fn main() {\n    println!("é");\n}\n'), 'main.rs')
  assert.equal(r.kind, 'text')
  assert.equal(r.format, 'code')
  assert.equal(r.label, 'Rust')
  assert.equal(r.language, 'rust')
  assert.match(r.text, /println!\("é"\)/)
  const csv = await extract(Buffer.from('a;b\n1;2\n'), 'data.csv')
  assert.equal(csv.label, 'CSV')
  const unknown = await extract(Buffer.from('juste du texte'), 'LISEZMOI')
  assert.equal(unknown.kind, 'text')
})

test('Word (docx) : titres, liens, listes, tableau, note, commentaire, suppressions ignorées', async () => {
  const r = await extract(docs.makeDocx(), 'rapport.docx')
  assert.equal(r.format, 'docx')
  assert.equal(r.label, 'Word')
  assert.equal(r.pages, 2)
  assert.match(r.text, /^# Rapport annuel\n\nVoir \[le site\]\(https:\/\/example\.org\/\) et la note\[\^2\]\n\n- Point un\n1\. Étape A\n2\. Étape B\n\n\| Nom \| Valeur \|\n\| --- \| --- \|\n\| Alpha \| 4\\\|2 \|\n\nTexte\tfin/)
  assert.doesNotMatch(r.text, /supprimé/)
  assert.match(r.text, /\[\^2\]: Note de bas de page\./)
  assert.match(r.text, /## Comments\n- Relecteur : À revoir/)
})

test('Excel (xlsx) : chaînes partagées, dates, booléens, formules, feuille masquée, préfixe x:', async () => {
  for (const prefix of ['', 'x']) {
    const r = await extract(docs.makeXlsx({ prefix }), 'ventes.xlsx')
    assert.equal(r.format, 'xlsx')
    assert.equal(r.sheets, 2)
    assert.match(r.text, /## Sheet: Ventes\n\n```csv\nProduit,Quantité,Date\n"Pommes, rouges",12\.5,2026-12-13,,TRUE\n\nProduit!,,2026-12-13 12:00:00\n```/, `préfixe « ${prefix} »`)
    assert.match(r.text, /## Sheet: Cachée \(hidden\)\n\n```csv\nsecret\n```/)
  }
})

test('PowerPoint (pptx) : ordre des diapositives, titres, tableau, notes, numéros ignorés', async () => {
  const r = await extract(docs.makePptx(), 'deck.pptx')
  assert.equal(r.slides, 2)
  assert.match(r.text, /^## Slide 1\n\n### Première\n\nLigne A\nLigne B\n\n\| A1 \| B1 \|\n\| --- \| --- \|\n\| A2 \| B2 \|\n\nSpeaker notes:\nPenser à sourire\n\n## Slide 2\n\n### Deuxième$/)
})

test('OpenDocument : texte, classeur (valeurs typées, lignes répétées, feuille masquée), présentation', async () => {
  const odt = await extract(docs.makeOdt(), 'lettre.odt')
  assert.equal(odt.format, 'odt')
  assert.equal(odt.pages, 3)
  assert.match(odt.text, /^# Titre ODT\n\nUn {3}texte\tavec \[un lien\]\(https:\/\/example\.org\/\) et une note\[\^1\]\.\n\n- Élément un\n {2}- Sous-élément\n\n\| A \| B \| B \|/)
  assert.match(odt.text, /\[\^1\]: La note\.$/)
  const ods = await extract(docs.makeOds(), 'calc.ods')
  assert.equal(ods.text, '## Sheet: Feuille 1\n\n```csv\nNom,0.5,2026-12-13,TRUE\n```\n\n## Sheet: Masquée (hidden)\n\n```csv\ncaché\n```')
  const odp = await extract(docs.makeOdp(), 'show.odp')
  assert.equal(odp.text, '## Slide 1\n\n### Titre ODP\n\nCorps\n\nSpeaker notes:\nNotes ODP')
})

test('Office 97-2003 : Word (morceaux UTF-16 et cp1252, champ, tableau), Excel (BIFF8), PowerPoint', async () => {
  const doc = await extract(docs.makeDoc(), 'ancien.doc')
  assert.equal(doc.format, 'doc')
  assert.equal(doc.text, 'Bonjour été\n13/12\nNom\tValeur\nCafé crème')
  const xls = await extract(docs.makeXls(), 'ancien.xls')
  assert.equal(xls.format, 'xls')
  assert.equal(xls.sheets, 2)
  assert.equal(xls.text, '## Sheet: Données\n\n```csv\nNom,Été ✓\n3.5,42,2026-12-13\ncalculé,TRUE\nChaîne coupée en deux\n```\n\n## Sheet: Cachée (hidden)\n\n```csv\nsecret\n```')
  const ppt = await extract(docs.makePpt(), 'ancien.ppt')
  assert.equal(ppt.format, 'ppt')
  assert.equal(ppt.text, '## Slide 1\n\nTitre de la diapo\n\nCorps du texte\n\nZone libre\n\nSpeaker notes:\nMes notes')
})

test('PDF : texte par page ; PDF sans texte signalé comme scanné', async () => {
  const r = await extract(makePdf(['Page un', 'Page deux']), 'doc.pdf')
  assert.equal(r.format, 'pdf')
  assert.equal(r.pages, 2)
  assert.equal(r.text, '## Page 1\n\nPage un\n\n## Page 2\n\nPage deux')
  const scan = await extract(makePdf(['', '']), 'scan.pdf')
  assert.match(scan.note, /no text layer/)
  assert.match(scan.text, /\(no text on this page\)/)
})

test('RTF, e-mail, EPUB, carnet Jupyter, HTML, archive ZIP', async () => {
  const rtf = await extract(Buffer.from('{\\rtf1\\ansi\\ansicpg1252{\\fonttbl{\\f0 Arial;}}{\\*\\generator X;}Caf\\\'e9 \\u8364? cr\\u232\\\'e8me\\par Note{\\footnote \\chftn Bas de page}.\\par}', 'latin1'), 'a.rtf')
  assert.equal(rtf.text, 'Café € crème\nNote [Footnote: Bas de page].')

  const mail = [
    'From: =?UTF-8?B?w4lsb2RpZQ==?= <e@example.org>',
    'To: moi@example.org',
    'Subject: =?ISO-8859-1?Q?R=E9union?=',
    'Content-Type: multipart/mixed; boundary="XX"',
    '',
    '--XX',
    'Content-Type: text/plain; charset=utf-8',
    'Content-Transfer-Encoding: quoted-printable',
    '',
    'Bonjour, voici l=27=C3=A9t=C3=A9.',
    '--XX',
    'Content-Type: application/pdf; name="devis.pdf"',
    'Content-Disposition: attachment; filename="devis.pdf"',
    'Content-Transfer-Encoding: base64',
    '',
    'JVBERi0=',
    '--XX--',
  ].join('\r\n')
  const eml = await extract(Buffer.from(mail, 'latin1'), 'm.eml')
  assert.equal(eml.text, 'From: Élodie <e@example.org>\nTo: moi@example.org\nSubject: Réunion\n\nBonjour, voici l\'été.\n\nAttachments (not included): devis.pdf')

  const epub = await extract(docs.makeEpub(), 'livre.epub')
  assert.match(epub.text, /^# Mon livre\n\nBy Auteur\n\n---\n\n# Chapitre A\n\nDébut\.\n\n---\n\n# Chapitre B\n\nFin\.$/)

  const nb = await extract(Buffer.from(JSON.stringify({ metadata: { kernelspec: { language: 'python' } }, cells: [{ cell_type: 'markdown', source: ['# Analyse'] }, { cell_type: 'code', source: 'print(1+1)', outputs: [{ output_type: 'stream', text: ['2\n'] }] }] })), 'n.ipynb')
  assert.equal(nb.text, '# Analyse\n\n```python\nprint(1+1)\n```\n\nOutput:\n```\n2\n```')

  const html = await extract(Buffer.from('<html><head><title>Page</title><script>x()</script></head><body><h2>Partie</h2><p>Texte <b>gras</b></p></body></html>'), 'p.html')
  assert.match(html.text, /^# Page\n\n## Partie\n\nTexte \*\*gras\*\*$/)

  const zip = await extract(docs.makeZip({ 'a.txt': 'x', 'dossier/b.bin': Buffer.alloc(10) }), 'archive.zip')
  assert.equal(zip.text, 'ZIP archive, 2 files (contents not extracted):\na.txt  (1 bytes)\ndossier/b.bin  (10 bytes)')
})

test('formats illisibles : média, binaire inconnu, document abîmé (aucune exception)', async () => {
  const mp3 = await extract(Buffer.from([0xff, 0xfb, 0x90, 0x00, 0, 0, 1, 2]), 'chanson.mp3')
  assert.equal(mp3.kind, 'binary')
  assert.match(mp3.note, /audio file/)
  const bin = await extract(Buffer.from([0, 1, 2, 3, 0, 0, 0xff, 0, 9]), 'data.bin')
  assert.equal(bin.kind, 'binary')
  const broken = await extract(Buffer.concat([Buffer.from('PK\x03\x04'), Buffer.alloc(40)]), 'abime.docx')
  assert.equal(broken.kind, 'binary')
  assert.match(broken.note, /could not be read/)
})

test('ZIP : bombe de décompression refusée, entrée chiffrée refusée', () => {
  const zip = docs.makeZip({ 'a.txt': 'x'.repeat(1000) })
  // Taille annoncée minuscule : la décompression s'arrête au lieu de grossir sans limite.
  const at = zip.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]))
  zip.writeUInt32LE(10, at + 24)
  assert.throws(() => readZip(zip).get('a.txt').read(), /Cannot create a Buffer|buffer|output|length/i)
  const locked = docs.makeZip({ 'a.txt': 'x' })
  const c = locked.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]))
  locked.writeUInt16LE(locked.readUInt16LE(c + 8) | 1, c + 8)
  assert.throws(() => readZip(locked).get('a.txt').read(), /mot de passe/)
})

// --- Attente, rattachement, contexte -----------------------------------------------------------

test('attente : nom nettoyé, rattachement dans uploads/, doublons renommés, texte extrait pour view', async () => {
  conversations.createConversation({ id: 'conv-files' })
  const staged = await uploads.stage(docs.makeDocx(), '..\\CON:rap<port>.docx')
  assert.equal(staged.name, 'CON_rap_port_.docx')
  assert.equal(staged.label, 'Word')
  assert.equal(staged.pages, 2)
  assert.ok(uploads.exists(staged.id))
  const a = uploads.claim(staged.id, 'conv-files')
  assert.equal(uploads.exists(staged.id), false, 'plus en attente une fois rattaché')
  assert.deepEqual(a.attachment, { name: 'CON_rap_port_.docx', type: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document', kind: 'file', path: 'uploads/CON_rap_port_.docx', size: a.attachment.size, format: 'docx', label: 'Word', pages: 2, chars: a.text.length })
  const again = uploads.claim((await uploads.stage(docs.makeDocx(), 'CON_rap_port_.docx')).id, 'conv-files')
  assert.equal(again.attachment.path, 'uploads/CON_rap_port_ (2).docx')
  assert.throws(() => uploads.claim(staged.id, 'conv-files'), /expiré/)

  // view lit le texte extrait d'un document ; le dossier .extracted reste caché.
  const read = view({ path: 'uploads/CON_rap_port_.docx' }, 'conv-files')
  assert.equal(read.source, 'extracted text of the attached file')
  assert.match(read.content, /^1: # Rapport annuel/)
  assert.deepEqual(view({ path: '.' }, 'conv-files').entries.map((e) => e.name), ['uploads'])
  // Un fichier texte UTF-8 est lu tel quel (et reste modifiable).
  const t = uploads.claim((await uploads.stage(Buffer.from('ligne 1\nligne 2'), 'notes.txt')).id, 'conv-files')
  assert.equal(view({ path: t.attachment.path }, 'conv-files').source, undefined)
  assert.equal(fs.existsSync(safePath(workspace('conv-files'), `.extracted/${t.attachment.path}.md`)), false)
})

test('attente : fichiers abandonnés effacés après 24 h, identifiants invalides refusés', async () => {
  const s = await uploads.stage(Buffer.from('x'), 'vieux.txt')
  const stagingDir = path.join(dir, 'chat-uploads', s.id)
  const old = new Date(Date.now() - 25 * 3600 * 1000)
  fs.utimesSync(stagingDir, old, old)
  uploads.purge()
  assert.equal(fs.existsSync(stagingDir), false)
  assert.throws(() => uploads.remove('../../etc'), /invalide/)
  assert.equal(uploads.exists('../x'), false)
})

test('contexte : texte complet, bloc de code, coupure avec suite par view, binaire, budget du message', () => {
  const meta = (o) => ({ name: 'a.txt', path: 'uploads/a.txt', format: 'text', label: 'Texte', kind: 'text', size: 10, ...o })
  const short = uploads.context([{ meta: meta({ name: 'main.rs', path: 'uploads/main.rs', format: 'code', label: 'Rust', language: 'rust' }), text: 'fn main() {}', images: [] }])
  assert.match(short, /^<attachments>\nThe user attached these files[^\n]*\n<attached_file name="main\.rs" path="uploads\/main\.rs" format="Rust" size="10 B">\n```rust\nfn main\(\) \{\}\n```\n<\/attached_file>\n<\/attachments>$/)

  const long = Array.from({ length: 20000 }, (_, i) => `ligne ${i + 1}`).join('\n')
  const withView = uploads.context([{ meta: meta({ format: 'pdf', kind: 'document', pages: 40, size: 2e6 }), text: long, images: [] }], { view: true })
  const shown = /\[Only lines 1-(\d+) of 20000 are shown above\. Read the rest with the view tool: path "uploads\/a\.txt", start_line (\d+)\.\]/.exec(withView)
  assert.ok(shown, withView.slice(-300))
  assert.equal(Number(shown[2]), Number(shown[1]) + 1)
  assert.ok(withView.length < uploads.INLINE_FILE_CHARS + 1000)
  assert.match(withView, /format="pdf" size="1\.9 MB" pages="40"/)
  const noView = uploads.context([{ meta: meta({ kind: 'document' }), text: long, images: [] }])
  assert.match(noView, /the rest of the file is too long for this conversation/)

  const bin = uploads.context([{ meta: meta({ kind: 'binary', note: 'This is an audio file: its content cannot be read here.' }), text: '', images: [] }])
  assert.match(bin, /<attached_file[^>]*>\n\[This is an audio file: its content cannot be read here\.\]\n<\/attached_file>/)

  // Quatre gros fichiers : le troisième est coupé au reste du budget, le quatrième n'y tient plus.
  const four = uploads.context([1, 2, 3, 4].map((n) => ({ meta: meta({ name: `f${n}.txt`, path: `uploads/f${n}.txt`, kind: 'document' }), text: long, images: [] })), { view: true })
  assert.ok(four.length < uploads.INLINE_TOTAL_CHARS + 4000)
  assert.match(four, /f3\.txt[^>]*>\nligne 1\n/)
  assert.match(four, /f4\.txt[^>]*>\n\[Its text \(20000 lines\) is not included here: read it with the view tool \(path "uploads\/f4\.txt"\)\.\]/)
})

test('suppression : une discussion supprimée emporte ses fichiers joints', async () => {
  conversations.createConversation({ id: 'conv-del' })
  uploads.claim((await uploads.stage(Buffer.from('x'), 'x.txt')).id, 'conv-del')
  const root = workspace('conv-del')
  assert.ok(fs.existsSync(path.join(root, 'uploads', 'x.txt')))
  conversations.deleteConversation('conv-del')
  assert.equal(fs.existsSync(root), false)
})

// --- Route d'envoi et tour de chat -------------------------------------------------------------

async function listen(t, handler) {
  const server = http.createServer(handler)
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  t.after(async () => {
    server.closeAllConnections()
    await new Promise((resolve) => server.close(resolve))
  })
  return `http://127.0.0.1:${server.address().port}`
}

test('route et chat : octets envoyés, fichier rattaché, texte transmis au modèle et gardé dans l’historique', async (t) => {
  const requests = []
  const titles = []
  const llm = await listen(t, async (req, res) => {
    if (req.method === 'GET') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      return res.end(JSON.stringify({ data: [{ id: 'test', state: 'loaded', loaded_context_length: 32768 }] }))
    }
    const chunks = []
    for await (const c of req) chunks.push(c)
    const body = JSON.parse(Buffer.concat(chunks).toString())
    const isTitle = body.messages?.[0]?.content?.startsWith?.('Donne un titre')
    ;(isTitle ? titles : requests).push(body)
    res.writeHead(200, { 'Content-Type': 'text/event-stream' })
    res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: isTitle ? 'Tableau des ventes' : 'Vu.' }, finish_reason: 'stop' }] })}\n\n`)
    res.end('data: [DONE]\n\n')
  })
  settings.saveSettings({ activeProviderId: 'lmstudio', activeModel: 'test', providers: [{ id: 'lmstudio', type: 'lmstudio', baseUrl: `${llm}/v1`, enabled: true }] })
  const base = await listen(t, createApp())

  const post = (name, bytes) => fetch(`${base}/api/chat/uploads?name=${encodeURIComponent(name)}`, { method: 'POST', headers: { 'Content-Type': 'application/octet-stream' }, body: bytes })
  const res = await post('Ventes été.xlsx', docs.makeXlsx())
  assert.equal(res.status, 201)
  const up = await res.json()
  assert.equal(up.name, 'Ventes été.xlsx')
  assert.equal(up.label, 'Excel')
  assert.equal(up.sheets, 2)
  assert.equal((await fetch(`${base}/api/chat/uploads?name=`, { method: 'POST', body: 'x' })).status, 400)
  const gone = await (await post('retire.txt', Buffer.from('x'))).json()
  assert.equal((await fetch(`${base}/api/chat/uploads/${gone.id}`, { method: 'DELETE' })).status, 204)

  conversations.createConversation({ id: 'chat-f' })
  const send = (extra) => fetch(`${base}/api/chat`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ conversationId: 'chat-f', providerId: 'lmstudio', model: 'test', ...extra }) })
  const expired = await send({ userMessageId: 'u0', assistantMessageId: 'a0', userContent: 'x', attachments: [{ upload: gone.id, name: 'retire.txt' }] })
  assert.equal(expired.status, 410)
  assert.equal(conversations.getConversation('chat-f').messages.length, 0, 'rien n’est enregistré')

  const stream = await (await send({ userMessageId: 'u1', assistantMessageId: 'a1', userContent: '', attachments: [{ upload: up.id, name: up.name }] })).text()
  assert.match(stream, /event: attachments\ndata: .*"path":"uploads\/Ventes été\.xlsx"/)
  const sent = requests.at(-1).messages.at(-1)
  assert.match(sent.content, /<attached_file name="Ventes été\.xlsx" path="uploads\/Ventes été\.xlsx" format="xlsx" size="[^"]+" sheets="2">\n## Sheet: Ventes[\s\S]*Pommes, rouges/)
  const conv = conversations.getConversation('chat-f')
  assert.equal(conv.title, 'Tableau des ventes')
  assert.match(titles.at(-1).messages[0].content, /Utilisateur : \(Fichiers joints : Ventes été\.xlsx\)/, 'le titre voit le nom du fichier')
  assert.deepEqual(conv.messages[0].attachments.map((a) => [a.kind, a.label, a.sheets]), [['file', 'Excel', 2]])
  assert.equal(conv.messages[0].content, '', 'la bulle n’affiche pas le texte extrait')

  // Le fichier se télécharge depuis la discussion ; le texte reste dans l'historique du modèle.
  const dl = await fetch(`${base}/api/artifacts/chat-f?path=${encodeURIComponent('uploads/Ventes été.xlsx')}`)
  assert.equal(dl.status, 200)
  assert.deepEqual(Buffer.from(await dl.arrayBuffer()), docs.makeXlsx())
  await (await send({ userMessageId: 'u2', assistantMessageId: 'a2', userContent: 'Et le total ?' })).text()
  assert.match(JSON.stringify(requests.at(-1).messages), /Pommes, rouges/)

  // Fork : le fichier suit la nouvelle discussion.
  const fork = await (await fetch(`${base}/api/conversations/chat-f/fork`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ newId: 'chat-f2', throughMessageId: 'u1' }) })).json()
  assert.equal(fork.id, 'chat-f2')
  assert.equal(view({ path: 'uploads/Ventes été.xlsx' }, 'chat-f2').source, 'extracted text of the attached file')
})
