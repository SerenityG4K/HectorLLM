'use strict'

// Documents de test écrits à la main (aucune dépendance, aucun logiciel de bureautique) : archives
// ZIP (Office récent, OpenDocument, EPUB) et fichiers OLE (Word, Excel, PowerPoint 97-2003)
// réduits à ce que les lecteurs de utils/documents lisent.

const zlib = require('node:zlib')

// --- ZIP -------------------------------------------------------------------------------------

/** Archive ZIP : `{ nom: texte | Buffer }`, entrées compressées (deflate) sauf `store`. */
function makeZip(files, { store = false } = {}) {
  const locals = []
  const centrals = []
  let offset = 0
  for (const [name, content] of Object.entries(files)) {
    const data = Buffer.isBuffer(content) ? content : Buffer.from(content, 'utf8')
    const packed = store ? data : zlib.deflateRawSync(data)
    const crc = typeof zlib.crc32 === 'function' ? zlib.crc32(data) : 0
    const nameBuf = Buffer.from(name, 'utf8')
    const local = Buffer.alloc(30)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(20, 4)
    local.writeUInt16LE(0x800, 6)
    local.writeUInt16LE(store ? 0 : 8, 8)
    local.writeUInt32LE(crc >>> 0, 14)
    local.writeUInt32LE(packed.length, 18)
    local.writeUInt32LE(data.length, 22)
    local.writeUInt16LE(nameBuf.length, 26)
    const central = Buffer.alloc(46)
    central.writeUInt32LE(0x02014b50, 0)
    central.writeUInt16LE(20, 4)
    central.writeUInt16LE(20, 6)
    central.writeUInt16LE(0x800, 8)
    central.writeUInt16LE(store ? 0 : 8, 10)
    central.writeUInt32LE(crc >>> 0, 16)
    central.writeUInt32LE(packed.length, 20)
    central.writeUInt32LE(data.length, 24)
    central.writeUInt16LE(nameBuf.length, 28)
    central.writeUInt32LE(offset, 42)
    locals.push(local, nameBuf, packed)
    centrals.push(central, nameBuf)
    offset += 30 + nameBuf.length + packed.length
  }
  const dir = Buffer.concat(centrals)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50, 0)
  end.writeUInt16LE(Object.keys(files).length, 8)
  end.writeUInt16LE(Object.keys(files).length, 10)
  end.writeUInt32LE(dir.length, 12)
  end.writeUInt32LE(offset, 16)
  return Buffer.concat([...locals, dir, end])
}

// --- OLE (Compound File Binary) ---------------------------------------------------------------

/**
 * Fichier OLE minimal (secteurs de 512 octets, version 3) : `{ nom: Buffer }`. Les flux sont
 * complétés à 4096 octets pour rester hors du mini-flux.
 */
function makeCfb(streams) {
  const SS = 512
  const list = Object.entries(streams).map(([name, data]) => ({ name, data: data.length < 4096 ? Buffer.concat([data, Buffer.alloc(4096 - data.length)]) : data }))
  const dirSectors = Math.ceil(((1 + list.length) * 128) / SS)
  const streamSectors = list.map((s) => Math.ceil(s.data.length / SS))
  const dataSectors = dirSectors + streamSectors.reduce((a, b) => a + b, 0)
  let fatSectors = 1
  while (fatSectors * (SS / 4) < fatSectors + dataSectors) fatSectors++
  const fat = new Array(fatSectors * (SS / 4)).fill(0xffffffff)
  for (let i = 0; i < fatSectors; i++) fat[i] = 0xfffffffd
  let next = fatSectors
  const chain = (count) => {
    const start = next
    for (let i = 0; i < count; i++) fat[next + i] = i === count - 1 ? 0xfffffffe : next + i + 1
    next += count
    return start
  }
  const dirStart = chain(dirSectors)
  const starts = streamSectors.map((n) => chain(n))

  const header = Buffer.alloc(SS)
  Buffer.from([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]).copy(header, 0)
  header.writeUInt16LE(0x3e, 0x18)
  header.writeUInt16LE(3, 0x1a)
  header.writeUInt16LE(0xfffe, 0x1c)
  header.writeUInt16LE(9, 0x1e)
  header.writeUInt16LE(6, 0x20)
  header.writeUInt32LE(fatSectors, 0x2c)
  header.writeUInt32LE(dirStart, 0x30)
  header.writeUInt32LE(4096, 0x38)
  header.writeUInt32LE(0xfffffffe, 0x3c)
  header.writeUInt32LE(0xfffffffe, 0x44)
  for (let i = 0; i < 109; i++) header.writeUInt32LE(i < fatSectors ? i : 0xffffffff, 0x4c + i * 4)

  const fatBuf = Buffer.alloc(fatSectors * SS)
  fat.forEach((v, i) => fatBuf.writeUInt32LE(v >>> 0, i * 4))

  const dir = Buffer.alloc(dirSectors * SS)
  const entry = (i, name, type, { child = 0xffffffff, right = 0xffffffff, start = 0xfffffffe, size = 0 } = {}) => {
    const at = i * 128
    const n = Buffer.from(`${name}\0`, 'utf16le')
    n.copy(dir, at)
    dir.writeUInt16LE(n.length, at + 0x40)
    dir[at + 0x42] = type
    dir[at + 0x43] = 1
    dir.writeUInt32LE(0xffffffff, at + 0x44)
    dir.writeUInt32LE(right, at + 0x48)
    dir.writeUInt32LE(child, at + 0x4c)
    dir.writeUInt32LE(start, at + 0x74)
    dir.writeUInt32LE(size, at + 0x78)
  }
  entry(0, 'Root Entry', 5, { child: list.length ? 1 : 0xffffffff })
  list.forEach((s, i) => entry(i + 1, s.name, 2, { right: i + 2 <= list.length ? i + 2 : 0xffffffff, start: starts[i], size: s.data.length }))

  const body = list.map((s, i) => Buffer.concat([s.data, Buffer.alloc(streamSectors[i] * SS - s.data.length)]))
  return Buffer.concat([header, fatBuf, dir, ...body])
}

// --- Word 97-2003 -----------------------------------------------------------------------------

/**
 * .doc : deux morceaux de texte, l'un en UTF-16, l'autre « compressé » (cp1252), avec un
 * champ (instruction masquée, résultat gardé) et un tableau d'une ligne.
 */
function makeDoc() {
  const pieceA = 'Bonjour été\r\x13 DATE \\@ "dd/MM" \x1413/12\x15\rNom\x07Valeur\x07\x07'
  const pieceB = 'Café crème\r'
  const word = Buffer.alloc(0x1000)
  word.writeUInt16LE(0xa5ec, 0)
  word.writeUInt16LE(0x00c1, 2)
  word.writeUInt16LE(0x0200, 0x0a)
  let p = 32
  word.writeUInt16LE(14, p); p += 2 + 28
  word.writeUInt16LE(22, p); const rgLw = p + 2; p += 2 + 88
  word.writeUInt16LE(93, p); const rgFcLcb = p + 2
  word.writeInt32LE(pieceA.length + pieceB.length, rgLw + 12)
  word.write(pieceA, 0x800, 'utf16le')
  Buffer.from(pieceB, 'latin1').copy(word, 0xc00)
  const table = Buffer.alloc(64)
  table[0] = 0x02
  table.writeUInt32LE(3 * 4 + 2 * 8, 1)
  const plc = 5
  table.writeUInt32LE(0, plc)
  table.writeUInt32LE(pieceA.length, plc + 4)
  table.writeUInt32LE(pieceA.length + pieceB.length, plc + 8)
  table.writeUInt32LE(0x800, plc + 12 + 2)
  table.writeUInt32LE(((0xc00 * 2) | 0x40000000) >>> 0, plc + 12 + 8 + 2)
  word.writeUInt32LE(0, rgFcLcb + 33 * 8)
  word.writeUInt32LE(5 + 3 * 4 + 2 * 8, rgFcLcb + 33 * 8 + 4)
  return makeCfb({ WordDocument: word, '1Table': table })
}

// --- Excel 97-2003 ----------------------------------------------------------------------------

const rec = (type, data) => { const h = Buffer.alloc(4); h.writeUInt16LE(type, 0); h.writeUInt16LE(data.length, 2); return Buffer.concat([h, data]) }
const u16 = (v) => { const b = Buffer.alloc(2); b.writeUInt16LE(v); return b }
const u32 = (v) => { const b = Buffer.alloc(4); b.writeUInt32LE(v >>> 0); return b }
const f64 = (v) => { const b = Buffer.alloc(8); b.writeDoubleLE(v); return b }
const xlString = (s, wide = /[^\x00-\xff]/.test(s)) => Buffer.concat([u16(s.length), Buffer.from([wide ? 1 : 0]), Buffer.from(s, wide ? 'utf16le' : 'latin1')])
const cellHead = (r, c, xf) => Buffer.concat([u16(r), u16(c), u16(xf)])

/** .xls : SST coupée par un CONTINUE, nombre, RK, date, formule texte, booléen, feuille masquée. */
function makeXls() {
  const bof = (dt) => rec(0x0809, Buffer.concat([u16(0x0600), u16(dt), Buffer.alloc(12)]))
  const eof = rec(0x000a, Buffer.alloc(0))
  const long = 'Chaîne coupée en deux'
  const sstHead = Buffer.concat([u32(4), u32(3), xlString('Nom'), xlString('Été ✓'), u16(long.length), Buffer.from([0]), Buffer.from(long.slice(0, 7), 'latin1')])
  const sstCont = Buffer.concat([Buffer.from([1]), Buffer.from(long.slice(7), 'utf16le')])
  const sheetRec = (name, hidden) => Buffer.concat([u32(0), Buffer.from([hidden ? 1 : 0, 0, name.length, 0]), Buffer.from(name, 'latin1')])
  const globalsWithout = (offsets) => Buffer.concat([
    bof(0x0005),
    rec(0x041e, Buffer.concat([u16(164), xlString('yyyy-mm-dd')])),
    rec(0x00e0, Buffer.concat([u16(0), u16(0), Buffer.alloc(16)])),
    rec(0x00e0, Buffer.concat([u16(0), u16(164), Buffer.alloc(16)])),
    rec(0x0085, (() => { const b = sheetRec('Données', false); b.writeUInt32LE(offsets[0], 0); return b })()),
    rec(0x0085, (() => { const b = sheetRec('Cachée', true); b.writeUInt32LE(offsets[1], 0); return b })()),
    rec(0x00fc, sstHead),
    rec(0x003c, sstCont),
    eof,
  ])
  const sheet1 = Buffer.concat([
    bof(0x0010),
    rec(0x00fd, Buffer.concat([cellHead(0, 0, 0), u32(0)])),
    rec(0x00fd, Buffer.concat([cellHead(0, 1, 0), u32(1)])),
    rec(0x0203, Buffer.concat([cellHead(1, 0, 0), f64(3.5)])),
    rec(0x027e, Buffer.concat([cellHead(1, 1, 0), u32((42 << 2) | 2)])),
    rec(0x0203, Buffer.concat([cellHead(1, 2, 1), f64(46369)])),
    rec(0x0006, Buffer.concat([cellHead(2, 0, 0), Buffer.from([0, 0, 0, 0, 0, 0, 0xff, 0xff]), Buffer.alloc(6)])),
    rec(0x0207, xlString('calculé')),
    rec(0x0205, Buffer.concat([cellHead(2, 1, 0), Buffer.from([1, 0])])),
    rec(0x00fd, Buffer.concat([cellHead(3, 0, 0), u32(2)])),
    eof,
  ])
  const sheet2 = Buffer.concat([bof(0x0010), rec(0x0204, Buffer.concat([cellHead(0, 0, 0), xlString('secret')])), eof])
  const size = globalsWithout([0, 0]).length
  const wb = Buffer.concat([globalsWithout([size, size + sheet1.length]), sheet1, sheet2])
  return makeCfb({ Workbook: wb })
}

// --- PowerPoint 97-2003 -----------------------------------------------------------------------

const pptRec = (verInst, type, data) => { const h = Buffer.alloc(8); h.writeUInt16LE(verInst, 0); h.writeUInt16LE(type, 2); h.writeUInt32LE(data.length, 4); return Buffer.concat([h, data]) }
const chars = (s) => pptRec(0, 0x0fa0, Buffer.from(s, 'utf16le'))
const bytes = (s) => pptRec(0, 0x0fa8, Buffer.from(s, 'latin1'))

/**
 * .ppt : liste des diapositives (titre et corps), conteneur de la diapositive (zone libre),
 * notes reliées par l'identifiant de diapositive, masque ignoré, répertoire des objets.
 */
function makePpt() {
  const persist = Buffer.concat([u32(1), u32(0), u32(2), u32(256), u32(0)])
  const slwt = pptRec(0x000f, 0x0ff0, Buffer.concat([pptRec(0, 0x03f3, persist), chars('Titre de la diapo'), bytes('Corps du texte'), chars('*')]))
  const docContainer = pptRec(0x000f, 0x03e8, slwt)
  const master = pptRec(0x000f, 0x03f8, chars('Cliquez pour modifier le style du titre'))
  const slideOffset = docContainer.length + master.length
  const slide = pptRec(0x000f, 0x03ee, chars('Zone libre'))
  const notes = pptRec(0x000f, 0x03f0, Buffer.concat([pptRec(0, 0x03f1, Buffer.concat([u32(256), u32(0)])), chars('Mes notes'), chars('1')]))
  const dirAtom = pptRec(0, 0x1772, Buffer.concat([u32((1 << 20) | 1), u32(slideOffset)]))
  return makeCfb({ 'PowerPoint Document': Buffer.concat([docContainer, master, slide, notes, dirAtom]) })
}

// --- Office récent ----------------------------------------------------------------------------

const W = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"'

function makeDocx() {
  return makeZip({
    'word/document.xml': `<?xml version="1.0" encoding="UTF-8"?><w:document ${W}><w:body>
      <w:p><w:pPr><w:pStyle w:val="Titre1"/></w:pPr><w:r><w:t>Rapport annuel</w:t></w:r></w:p>
      <w:p><w:r><w:t xml:space="preserve">Voir </w:t></w:r><w:hyperlink r:id="rId9"><w:r><w:t>le site</w:t></w:r></w:hyperlink><w:r><w:t xml:space="preserve"> et la note</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p>
      <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Point un</w:t></w:r></w:p>
      <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr></w:pPr><w:r><w:t>Étape A</w:t></w:r></w:p>
      <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr></w:pPr><w:r><w:t>Étape B</w:t></w:r></w:p>
      <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Nom</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Valeur</w:t></w:r></w:p></w:tc></w:tr>
      <w:tr><w:tc><w:p><w:r><w:t>Alpha</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>4|2</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
      <w:p><w:r><w:t>Texte</w:t></w:r><w:del><w:r><w:delText>supprimé</w:delText></w:r></w:del><w:r><w:tab/><w:t>fin</w:t></w:r></w:p>
      <w:sectPr/></w:body></w:document>`,
    'word/styles.xml': `<w:styles ${W}><w:style w:type="paragraph" w:styleId="Titre1"><w:name w:val="heading 1"/></w:style></w:styles>`,
    'word/numbering.xml': `<w:numbering ${W}><w:abstractNum w:abstractNumId="10"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/></w:lvl></w:abstractNum><w:abstractNum w:abstractNumId="11"><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="11"/></w:num></w:numbering>`,
    'word/footnotes.xml': `<w:footnotes ${W}><w:footnote w:type="separator" w:id="0"><w:p/></w:footnote><w:footnote w:id="2"><w:p><w:r><w:t>Note de bas de page.</w:t></w:r></w:p></w:footnote></w:footnotes>`,
    'word/comments.xml': `<w:comments ${W}><w:comment w:id="0" w:author="Relecteur"><w:p><w:r><w:t>À revoir</w:t></w:r></w:p></w:comment></w:comments>`,
    'word/_rels/document.xml.rels': '<Relationships><Relationship Id="rId9" Type="hyperlink" Target="https://example.org/" TargetMode="External"/></Relationships>',
    'docProps/app.xml': '<Properties><Pages>2</Pages></Properties>',
  })
}

function makeXlsx({ prefix = '' } = {}) {
  const x = prefix ? `${prefix}:` : ''
  const ns = prefix ? `xmlns:${prefix}="http://schemas.openxmlformats.org/spreadsheetml/2006/main"` : 'xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"'
  return makeZip({
    'xl/workbook.xml': `<${x}workbook ${ns} xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><${x}workbookPr/><${x}sheets><${x}sheet name="Ventes" sheetId="1" r:id="rId1"/><${x}sheet name="Cachée" sheetId="2" state="hidden" r:id="rId2"/></${x}sheets></${x}workbook>`,
    'xl/_rels/workbook.xml.rels': '<Relationships><Relationship Id="rId1" Type="worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="worksheet" Target="/xl/worksheets/sheet2.xml"/></Relationships>',
    'xl/sharedStrings.xml': `<${x}sst ${ns}><${x}si><${x}t>Produit</${x}t></${x}si><${x}si><${x}r><${x}t>Pommes, </${x}t></${x}r><${x}r><${x}t>rouges</${x}t></${x}r></${x}si></${x}sst>`,
    'xl/styles.xml': `<${x}styleSheet ${ns}><${x}numFmts><${x}numFmt numFmtId="164" formatCode="dd/mm/yyyy"/></${x}numFmts><${x}cellXfs><${x}xf numFmtId="0"/><${x}xf numFmtId="164"/><${x}xf numFmtId="14"/></${x}cellXfs></${x}styleSheet>`,
    'xl/worksheets/sheet1.xml': `<${x}worksheet ${ns}><${x}sheetData>
      <${x}row r="1"><${x}c r="A1" t="s"><${x}v>0</${x}v></${x}c><${x}c r="B1" t="inlineStr"><${x}is><${x}t>Quantité</${x}t></${x}is></${x}c><${x}c r="C1" t="inlineStr"><${x}is><${x}t>Date</${x}t></${x}is></${x}c></${x}row>
      <${x}row r="2"><${x}c r="A2" t="s"><${x}v>1</${x}v></${x}c><${x}c r="B2"><${x}v>12.5</${x}v></${x}c><${x}c r="C2" s="1"><${x}v>46369</${x}v></${x}c><${x}c r="E2" t="b"><${x}v>1</${x}v></${x}c></${x}row>
      <${x}row r="4"><${x}c r="A4" t="str"><${x}f>A1&amp;"!"</${x}f><${x}v>Produit!</${x}v></${x}c><${x}c r="C4" s="2"><${x}v>46369.5</${x}v></${x}c></${x}row>
    </${x}sheetData></${x}worksheet>`,
    'xl/worksheets/sheet2.xml': `<${x}worksheet ${ns}><${x}sheetData><${x}row r="1"><${x}c r="A1" t="inlineStr"><${x}is><${x}t>secret</${x}t></${x}is></${x}c></${x}row></${x}sheetData></${x}worksheet>`,
  })
}

function makePptx() {
  const P = 'xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"'
  const sp = (ph, paras) => `<p:sp><p:nvSpPr><p:cNvPr id="1" name="x"/><p:cNvSpPr/><p:nvPr>${ph ? `<p:ph type="${ph}"/>` : ''}</p:nvPr></p:nvSpPr><p:txBody>${paras.map((t) => `<a:p><a:r><a:t>${t}</a:t></a:r></a:p>`).join('')}</p:txBody></p:sp>`
  return makeZip({
    'ppt/presentation.xml': `<p:presentation ${P}><p:sldIdLst><p:sldId id="257" r:id="rId3"/><p:sldId id="256" r:id="rId2"/></p:sldIdLst></p:presentation>`,
    'ppt/_rels/presentation.xml.rels': '<Relationships><Relationship Id="rId2" Type="slide" Target="slides/slide1.xml"/><Relationship Id="rId3" Type="slide" Target="slides/slide2.xml"/></Relationships>',
    'ppt/slides/slide1.xml': `<p:sld ${P}><p:cSld><p:spTree>${sp('title', ['Deuxième'])}${sp('sldNum', ['7'])}</p:spTree></p:cSld></p:sld>`,
    'ppt/slides/slide2.xml': `<p:sld ${P}><p:cSld><p:spTree>${sp('ctrTitle', ['Première'])}${sp(null, ['Ligne A', 'Ligne B'])}<p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>A1</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>B1</a:t></a:r></a:p></a:txBody></a:tc></a:tr><a:tr><a:tc><a:txBody><a:p><a:r><a:t>A2</a:t></a:r></a:p></a:txBody></a:tc><a:tc><a:txBody><a:p><a:r><a:t>B2</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld></p:sld>`,
    'ppt/slides/_rels/slide2.xml.rels': '<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/></Relationships>',
    'ppt/notesSlides/notesSlide1.xml': `<p:notes ${P}><p:cSld><p:spTree>${sp('sldImg', [])}${sp('body', ['Penser à sourire'])}${sp('sldNum', ['1'])}</p:spTree></p:cSld></p:notes>`,
  })
}

// --- OpenDocument -----------------------------------------------------------------------------

const ODF = 'xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0"'

function makeOdt() {
  return makeZip({
    mimetype: 'application/vnd.oasis.opendocument.text',
    'content.xml': `<office:document-content ${ODF}><office:body><office:text>
      <text:h text:outline-level="1">Titre ODT</text:h>
      <text:p>Un<text:s text:c="3"/>texte<text:tab/>avec <text:a xlink:href="https://example.org/">un lien</text:a> et une note<text:note><text:note-citation>1</text:note-citation><text:note-body><text:p>La note.</text:p></text:note-body></text:note>.</text:p>
      <text:list><text:list-item><text:p>Élément un</text:p><text:list><text:list-item><text:p>Sous-élément</text:p></text:list-item></text:list></text:list-item></text:list>
      <table:table><table:table-row><table:table-cell><text:p>A</text:p></table:table-cell><table:table-cell table:number-columns-repeated="2"><text:p>B</text:p></table:table-cell></table:table-row></table:table>
    </office:text></office:body></office:document-content>`,
    'meta.xml': `<office:document-meta ${ODF}><office:meta><meta:document-statistic meta:page-count="3"/></office:meta></office:document-meta>`,
  }, { store: true })
}

function makeOds() {
  return makeZip({
    mimetype: 'application/vnd.oasis.opendocument.spreadsheet',
    'content.xml': `<office:document-content ${ODF}><office:automatic-styles><style:style style:name="ta2" style:family="table"><style:table-properties table:display="false"/></style:style></office:automatic-styles><office:body><office:spreadsheet>
      <table:table table:name="Feuille 1">
        <table:table-row><table:table-cell office:value-type="string"><text:p>Nom</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="0.5"><text:p>0,50</text:p></table:table-cell><table:table-cell office:value-type="date" office:date-value="2026-12-13T00:00:00"><text:p>13/12/26</text:p></table:table-cell><table:table-cell office:value-type="boolean" office:boolean-value="true"><text:p>VRAI</text:p></table:table-cell></table:table-row>
        <table:table-row table:number-rows-repeated="1048570"><table:table-cell table:number-columns-repeated="1024"/></table:table-row>
      </table:table>
      <table:table table:name="Masquée" table:style-name="ta2"><table:table-row><table:table-cell office:value-type="string"><text:p>caché</text:p></table:table-cell></table:table-row></table:table>
    </office:spreadsheet></office:body></office:document-content>`,
  })
}

function makeOdp() {
  return makeZip({
    mimetype: 'application/vnd.oasis.opendocument.presentation',
    'content.xml': `<office:document-content ${ODF}><office:body><office:presentation>
      <draw:page draw:name="page1"><draw:frame presentation:class="title"><draw:text-box><text:p>Titre ODP</text:p></draw:text-box></draw:frame><draw:frame><draw:text-box><text:p>Corps</text:p></draw:text-box></draw:frame>
      <presentation:notes><draw:frame presentation:class="notes"><draw:text-box><text:p>Notes ODP</text:p></draw:text-box></draw:frame></presentation:notes></draw:page>
    </office:presentation></office:body></office:document-content>`,
  })
}

function makeEpub() {
  return makeZip({
    mimetype: 'application/epub+zip',
    'META-INF/container.xml': '<container><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
    'OEBPS/content.opf': '<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Mon livre</dc:title><dc:creator>Auteur</dc:creator></metadata><manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="ch%202.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c2"/><itemref idref="c1"/></spine></package>',
    'OEBPS/ch1.xhtml': '<html><body><h1>Chapitre B</h1><p>Fin.</p></body></html>',
    'OEBPS/ch 2.xhtml': '<html><body><h1>Chapitre A</h1><p>Début.</p></body></html>',
  }, { store: true })
}

module.exports = { makeZip, makeCfb, makeDoc, makeXls, makePpt, makeDocx, makeXlsx, makePptx, makeOdt, makeOds, makeOdp, makeEpub }
