'use strict'

// Scripts injectés dans les pages (contrat §2.1) : arbre d'accessibilité simplifié avec
// références stables (ref_N), recherche d'éléments, remplissage de formulaires, texte de la
// page, cible d'un clic. Ils s'exécutent dans un MONDE ISOLÉ (Page.createIsolatedWorld) :
// la page partage le DOM mais ne voit ni ne modifie ces objets (une page hostile ne peut pas
// fausser l'arbre lu par le modèle). Les références vivent dans ce monde, jusqu'au prochain
// document.
//
// `install` est une vraie fonction (sa syntaxe est vérifiée au chargement par Node) ; elle
// est sérialisée telle quelle : elle ne doit utiliser AUCUNE variable extérieure.

/* eslint-disable no-var */
function install() {
  if (window.__hectorAgent && window.__hectorAgent.version === 4) return window.__hectorAgent

  var MAX_NODES = 40000
  var INTERACTIVE_ROLES = {
    button: 1, link: 1, checkbox: 1, radio: 1, switch: 1, tab: 1, menuitem: 1, menuitemcheckbox: 1, menuitemradio: 1,
    option: 1, textbox: 1, searchbox: 1, combobox: 1, listbox: 1, slider: 1, spinbutton: 1, treeitem: 1,
  }
  // Rôles affichés même sans nom (structure utile au modèle).
  var STRUCT_ROLES = {
    heading: 1, img: 1, navigation: 1, main: 1, banner: 1, contentinfo: 1, complementary: 1, form: 1, region: 1, search: 1,
    dialog: 1, alertdialog: 1, list: 1, listitem: 1, table: 1, row: 1, cell: 1, columnheader: 1, rowheader: 1, article: 1,
    tablist: 1, tabpanel: 1, menu: 1, menubar: 1, toolbar: 1, tree: 1, grid: 1, gridcell: 1, figure: 1, alert: 1, status: 1,
    progressbar: 1, meter: 1, separator: 1, iframe: 1, group: 1, video: 1, audio: 1, code: 1, blockquote: 1, label: 1,
    canvas: 1,
  }
  // Rôles dont le nom vient du contenu (accname).
  var NAME_FROM_CONTENT = {
    button: 1, link: 1, heading: 1, tab: 1, menuitem: 1, menuitemcheckbox: 1, menuitemradio: 1, option: 1, cell: 1,
    columnheader: 1, rowheader: 1, treeitem: 1, switch: 1, checkbox: 1, radio: 1, label: 1, gridcell: 1, tooltip: 1, status: 1, alert: 1,
  }
  var SKIP_TAGS = { SCRIPT: 1, STYLE: 1, NOSCRIPT: 1, TEMPLATE: 1, HEAD: 1, META: 1, LINK: 1, TITLE: 1, BASE: 1, PARAM: 1, SOURCE: 1, TRACK: 1 }
  var BLOCK_DISPLAY = /^(block|flex|grid|table|list-item|table-row|table-cell|flow-root)/

  var refs = new Map()
  var ids = new WeakMap()
  var seq = 0

  function refOf(el) {
    var r = ids.get(el)
    if (r && refs.has(r)) return r
    r = 'ref_' + (++seq)
    ids.set(el, r)
    refs.set(r, new WeakRef(el))
    return r
  }

  function resolve(ref) {
    var key = String(ref || '').trim()
    if (/^\d+$/.test(key)) key = 'ref_' + key
    if (/^ref\d+$/i.test(key)) key = 'ref_' + key.slice(3)
    var w = refs.get(key)
    var el = w && w.deref()
    if (!w && !/^ref_\d+$/.test(key)) {
      // Identifiant HTML donné à la place d'une ref (« #nouvelle-equipe » ou « nouvelle-equipe ») : accepté.
      var id = key.charAt(0) === '#' ? key.slice(1) : key
      var byId = id ? document.getElementById(id) : null
      if (byId) return byId
    }
    if (!el || !el.isConnected) {
      var e = new Error((w ? key + ' is no longer on the page (the page changed).' : key + ' is not a known ref on this page.') +
        ' Call BrowserReadPage or BrowserFind again to get fresh refs.')
      e.code = 'stale_ref'
      throw e
    }
    return el
  }

  function clean(s, max) {
    var t = String(s == null ? '' : s).replace(/[\s ​]+/g, ' ').trim()
    if (max && t.length > max) t = t.slice(0, max - 1) + '…'
    return t
  }

  function quote(s) {
    return '"' + String(s).replace(/\\/g, '\\\\').replace(/"/g, '\\"') + '"'
  }

  function styleOf(el) {
    try { return el.ownerDocument.defaultView.getComputedStyle(el) } catch (e) { return null }
  }

  function inputType(el) {
    return String(el.getAttribute('type') || 'text').toLowerCase()
  }

  function isPassword(el) {
    return !!el && el.tagName === 'INPUT' && inputType(el) === 'password'
  }

  function roleOf(el) {
    var explicit = clean(el.getAttribute('role')).split(' ')[0].toLowerCase()
    if (explicit && explicit !== 'none' && explicit !== 'presentation' && explicit !== 'generic') return explicit
    if (explicit === 'none' || explicit === 'presentation') return ''
    var tag = el.tagName
    switch (tag) {
      case 'A': case 'AREA': return el.hasAttribute('href') ? 'link' : ''
      case 'BUTTON': return 'button'
      case 'SUMMARY': return 'button'
      case 'INPUT': {
        var t = inputType(el)
        if (t === 'hidden') return ''
        if (t === 'button' || t === 'submit' || t === 'reset' || t === 'image') return 'button'
        if (t === 'checkbox') return 'checkbox'
        if (t === 'radio') return 'radio'
        if (t === 'range') return 'slider'
        if (t === 'number') return 'spinbutton'
        if (t === 'search') return 'searchbox'
        if (t === 'file') return 'button'
        if (t === 'color' || t === 'date' || t === 'datetime-local' || t === 'month' || t === 'time' || t === 'week') return 'textbox'
        return el.hasAttribute('list') ? 'combobox' : 'textbox'
      }
      case 'SELECT': return el.multiple || el.size > 1 ? 'listbox' : 'combobox'
      case 'TEXTAREA': return 'textbox'
      case 'OPTION': return 'option'
      case 'IMG': return el.getAttribute('alt') === '' ? '' : 'img'
      case 'SVG': case 'svg': return el.getAttribute('aria-label') || el.querySelector('title') ? 'img' : ''
      // Zone de dessin : toujours une ligne (avec sa taille), pour que le modèle sache qu'il
      // faut regarder la page (essais Qwen4, n° 35).
      case 'CANVAS': return el.getAttribute('aria-label') ? 'img' : 'canvas'
      case 'H1': case 'H2': case 'H3': case 'H4': case 'H5': case 'H6': return 'heading'
      case 'NAV': return 'navigation'
      case 'MAIN': return 'main'
      case 'HEADER': return el.closest('article,aside,main,nav,section') ? '' : 'banner'
      case 'FOOTER': return el.closest('article,aside,main,nav,section') ? '' : 'contentinfo'
      case 'ASIDE': return 'complementary'
      case 'FORM': return nameOf(el, 'form') ? 'form' : ''
      case 'SECTION': return nameOf(el, 'region') ? 'region' : ''
      case 'SEARCH': return 'search'
      case 'ARTICLE': return 'article'
      case 'UL': case 'OL': case 'MENU': return 'list'
      case 'LI': return 'listitem'
      case 'TABLE': return 'table'
      case 'TR': return 'row'
      case 'TH': return 'columnheader'
      case 'TD': return 'cell'
      case 'DIALOG': return 'dialog'
      case 'DETAILS': return 'group'
      case 'FIELDSET': return 'group'
      case 'FIGURE': return 'figure'
      case 'PROGRESS': return 'progressbar'
      case 'METER': return 'meter'
      case 'HR': return 'separator'
      case 'IFRAME': case 'FRAME': return 'iframe'
      case 'VIDEO': return 'video'
      case 'AUDIO': return 'audio'
      case 'PRE': return 'code'
      case 'BLOCKQUOTE': return 'blockquote'
      case 'LABEL': return 'label'
      default:
        if (el.isContentEditable && (el.getAttribute('contenteditable') !== null)) return 'textbox'
        return ''
    }
  }

  function textOf(el, max) {
    // Texte visible approximatif (textContent, sans scripts ni styles), alt des images en repli.
    var t = ''
    try { t = el.textContent || '' } catch (e) { t = '' }
    t = clean(t, max || 150)
    if (!t) {
      var img = el.querySelector && el.querySelector('img[alt],svg[aria-label],[aria-label]')
      if (img) t = clean(img.getAttribute('alt') || img.getAttribute('aria-label'), max || 150)
    }
    return t
  }

  function byIds(el, attr) {
    var v = el.getAttribute(attr)
    if (!v) return ''
    var doc = el.ownerDocument
    return clean(v.split(/\s+/).map(function (id) { var n = doc.getElementById(id); return n ? n.textContent : '' }).join(' '), 150)
  }

  function nameOf(el, role) {
    var by = byIds(el, 'aria-labelledby')
    if (by) return by
    var al = clean(el.getAttribute('aria-label'), 150)
    if (al) return al
    var tag = el.tagName
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') {
      var t = tag === 'INPUT' ? inputType(el) : ''
      if (t === 'button' || t === 'submit' || t === 'reset') return clean(el.value || (t === 'submit' ? 'Submit' : t === 'reset' ? 'Reset' : ''), 150)
      if (t === 'image') return clean(el.getAttribute('alt') || el.value || 'Submit', 150)
      var labels = el.labels ? Array.prototype.map.call(el.labels, function (l) { return l.textContent }).join(' ') : ''
      labels = clean(labels, 150)
      if (labels) return labels
      var ph = clean(el.getAttribute('placeholder') || el.getAttribute('aria-placeholder'), 150)
      if (ph) return ph
      return clean(el.getAttribute('title') || el.getAttribute('name'), 150)
    }
    if (tag === 'IMG' || tag === 'AREA') return clean(el.getAttribute('alt') || el.getAttribute('title'), 150)
    if (tag === 'svg' || tag === 'SVG') {
      var st = el.querySelector('title')
      return clean(st ? st.textContent : el.getAttribute('title'), 150)
    }
    if (tag === 'FIELDSET') { var lg = el.querySelector('legend'); if (lg) return clean(lg.textContent, 150) }
    if (tag === 'TABLE') { var cap = el.querySelector('caption'); if (cap) return clean(cap.textContent, 150) }
    if (tag === 'FIGURE') { var fc = el.querySelector('figcaption'); if (fc) return clean(fc.textContent, 150) }
    if (tag === 'IFRAME' || tag === 'FRAME') return clean(el.getAttribute('title') || el.getAttribute('name'), 150)
    if (role && NAME_FROM_CONTENT[role]) {
      var c = textOf(el, 150)
      if (c) return c
    }
    return clean(el.getAttribute('title'), 150)
  }

  function isInteractive(el, role) {
    if (role && INTERACTIVE_ROLES[role]) return true
    var tag = el.tagName
    if (tag === 'A' && el.hasAttribute('href')) return true
    if (tag === 'BUTTON' || tag === 'SELECT' || tag === 'TEXTAREA' || tag === 'SUMMARY') return true
    if (tag === 'INPUT' && inputType(el) !== 'hidden') return true
    if (el.isContentEditable && el.getAttribute('contenteditable') !== null) return true
    var ti = el.getAttribute('tabindex')
    if (ti !== null && Number(ti) >= 0 && tag !== 'DIV' && tag !== 'SPAN') return true
    if (el.hasAttribute('onclick')) return true
    return false
  }

  function visibleSelf(el) {
    if (typeof el.checkVisibility === 'function') {
      try { return el.checkVisibility({ checkOpacity: false, checkVisibilityCSS: true }) } catch (e) { /* ancien navigateur */ }
    }
    var cs = styleOf(el)
    return !cs || (cs.display !== 'none' && cs.visibility !== 'hidden' && cs.visibility !== 'collapse')
  }

  function stateOf(el, role) {
    var parts = []
    var tag = el.tagName
    if (role === 'heading') {
      var lvl = el.getAttribute('aria-level') || (/^H(\d)$/.exec(tag) || [])[1]
      if (lvl) parts.push('level=' + lvl)
    }
    if (role === 'link' && el.getAttribute('href')) {
      var href = el.href || el.getAttribute('href')
      if (!/^javascript:/i.test(href)) parts.push('href=' + quote(clean(href, 120)))
    }
    if (tag === 'INPUT' || tag === 'TEXTAREA') {
      var t = tag === 'INPUT' ? inputType(el) : 'textarea'
      if (t === 'checkbox' || t === 'radio') parts.push(el.checked ? 'checked' : 'unchecked')
      else if (t !== 'button' && t !== 'submit' && t !== 'reset' && t !== 'image' && t !== 'file') {
        if (t !== 'text' && t !== 'textarea') parts.push('type=' + t)
        var v = String(el.value || '')
        if (v) parts.push('value=' + quote(t === 'password' ? '••••' : clean(v, 80)))
        var ph = el.getAttribute('placeholder')
        if (ph && clean(ph) !== nameOf(el, role)) parts.push('placeholder=' + quote(clean(ph, 60)))
      } else if (t === 'file') parts.push('type=file')
      if (el.required) parts.push('required')
      if (el.readOnly) parts.push('readonly')
    } else if (tag === 'SELECT') {
      var sel = Array.prototype.filter.call(el.options, function (o) { return o.selected }).map(function (o) { return clean(o.textContent, 60) })
      if (sel.length) parts.push('value=' + quote(sel.join(', ')))
      var opts = Array.prototype.slice.call(el.options, 0, 8).map(function (o) { return clean(o.textContent, 30) })
      if (opts.length) parts.push('options=[' + opts.map(quote).join(', ') + (el.options.length > 8 ? ', … ' + (el.options.length - 8) + ' more' : '') + ']')
    } else if (el.isContentEditable && role === 'textbox') {
      var ct = clean(el.textContent, 80)
      if (ct) parts.push('value=' + quote(ct))
    }
    var ac = el.getAttribute('aria-checked')
    if (ac && tag !== 'INPUT') parts.push(ac === 'true' ? 'checked' : ac === 'mixed' ? 'mixed' : 'unchecked')
    if (el.getAttribute('aria-selected') === 'true' || (tag === 'OPTION' && el.selected)) parts.push('selected')
    var ex = el.getAttribute('aria-expanded')
    if (ex) parts.push('expanded=' + ex)
    if (el.getAttribute('aria-pressed') === 'true') parts.push('pressed')
    if (el.disabled || el.getAttribute('aria-disabled') === 'true') parts.push('disabled')
    if (el.getAttribute('aria-current') && el.getAttribute('aria-current') !== 'false') parts.push('current')
    return parts.join(' ')
  }

  function frameOffset(el) {
    // Décalage d'un élément d'une iframe de même origine dans la fenêtre principale.
    var x = 0
    var y = 0
    var win = el.ownerDocument.defaultView
    try {
      while (win && win.frameElement) {
        var fe = win.frameElement
        var r = fe.getBoundingClientRect()
        x += r.left + fe.clientLeft
        y += r.top + fe.clientTop
        win = fe.ownerDocument.defaultView
      }
    } catch (e) { /* iframe d'une autre origine */ }
    return { x: x, y: y }
  }

  function rectOf(el) {
    var r = el.getBoundingClientRect()
    var o = frameOffset(el)
    return { left: r.left + o.x, top: r.top + o.y, width: r.width, height: r.height }
  }

  function inViewport(rect) {
    var w = window.innerWidth
    var h = window.innerHeight
    return rect.width > 0 && rect.height > 0 && rect.left < w && rect.top < h && rect.left + rect.width > 0 && rect.top + rect.height > 0
  }

  // Parcours commun : appelle visit(record) pour chaque ligne (élément ou texte) dans l'ordre.
  function walk(start, opts, visit) {
    var count = 0
    var stopped = false
    var inline = []
    var inlineDepth = 0
    var inlineParent = null
    // > 0 : texte ignoré (contenu déjà repris dans le nom d'un élément : lien, bouton, libellé).
    var muted = 0

    function flush() {
      if (!inline.length) return
      var t = clean(inline.join(' '))
      inline = []
      if (t) visit({ kind: 'text', depth: inlineDepth, text: t, parent: inlineParent })
    }

    // Contenu dont le texte est déjà le nom de l'élément : seuls les éléments interactifs
    // imbriqués restent visibles.
    function descendMuted(el, depth) {
      if (!el.querySelector('a[href],button,input,select,textarea,[role=button],[role=link],[role=checkbox],[contenteditable]')) return
      muted++
      try { descend(el, depth) } finally { muted-- }
    }

    function child(node, depth) {
      if (stopped) return
      if (++count > MAX_NODES) { stopped = true; return }
      if (node.nodeType === 3) {
        if (muted) return
        var tx = node.nodeValue
        if (tx && /\S/.test(tx)) {
          if (!inline.length) { inlineDepth = depth; inlineParent = node.parentElement }
          inline.push(tx)
        }
        return
      }
      if (node.nodeType !== 1) return
      var el = node
      if (SKIP_TAGS[el.tagName]) return
      if (el.getAttribute('aria-hidden') === 'true') return
      if (el.tagName === 'INPUT' && inputType(el) === 'hidden') return
      var cs = styleOf(el)
      if (cs && cs.display === 'none') return
      var shown = visibleSelf(el)
      // Libellé d'un champ : son texte est déjà le nom du champ (pas de ligne en double).
      if (el.tagName === 'LABEL' && el.control && shown) {
        flush()
        descendMuted(el, depth)
        return
      }
      var role = shown ? roleOf(el) : ''
      var interactive = shown && isInteractive(el, role)
      var name = role || interactive ? nameOf(el, role) : ''
      var emit = shown && (interactive || (role && (STRUCT_ROLES[role] || name)))
      if (role === 'label' && !name) emit = false
      if (el.tagName === 'CANVAS' && emit && !canvasSize(el)) emit = false
      if (cs && !BLOCK_DISPLAY.test(cs.display) && !emit && el.tagName !== 'BR') {
        // Élément en ligne transparent : son texte rejoint la ligne courante.
      } else flush()
      if (el.tagName === 'BR') return
      var nextDepth = depth
      if (emit) {
        flush()
        if (depth <= opts.maxDepth) {
          visit({ kind: 'element', el: el, depth: depth, role: role || (interactive ? 'generic' : ''), name: name, interactive: interactive })
        }
        nextDepth = depth + 1
        // Le nom d'un lien, bouton… vient de son contenu : on ne le répète pas, mais un
        // élément interactif imbriqué reste visible.
        if (NAME_FROM_CONTENT[role] && role !== 'cell' && role !== 'gridcell' && role !== 'columnheader' && role !== 'rowheader') {
          descendMuted(el, nextDepth)
          return
        }
        if (el.tagName === 'SELECT' || el.tagName === 'TEXTAREA' || (el.tagName === 'INPUT')) return
      }
      // Le contenu d'un <canvas> n'est pas affiché (contenu de repli).
      if (el.tagName === 'CANVAS') return
      descend(el, nextDepth)
      if (cs && BLOCK_DISPLAY.test(cs.display)) flush()
    }

    function descend(el, depth) {
      if (stopped) return
      var tag = el.tagName
      if (tag === 'IFRAME' || tag === 'FRAME') {
        var doc = null
        try { doc = el.contentDocument } catch (e) { doc = null }
        if (doc && doc.body) child(doc.body, depth)
        return
      }
      // Composant web : on parcourt son arbre fantôme ; un <slot> y rend les enfants placés.
      var kids = el.shadowRoot ? el.shadowRoot.childNodes : el.childNodes
      if (tag === 'SLOT' && typeof el.assignedNodes === 'function') {
        var assigned = el.assignedNodes({ flatten: true })
        if (assigned.length) kids = assigned
      }
      for (var i = 0; i < kids.length; i++) {
        child(kids[i], depth)
        if (stopped) return
      }
    }

    if (start.nodeType === 9) start = start.body || start.documentElement
    child(start, 0)
    flush()
    return { stopped: stopped, count: count }
  }

  // Taille affichée d'un <canvas> (« 700×420 », pixels CSS), '' s'il n'occupe aucune place.
  function canvasSize(el) {
    var r = el.getBoundingClientRect()
    var w = Math.round(r.width)
    var h = Math.round(r.height)
    return w > 0 && h > 0 ? w + '×' + h : ''
  }

  function line(rec, flat) {
    var pad = flat ? '' : new Array(rec.depth + 1).join('  ')
    if (rec.kind === 'text') return pad + '- text: ' + clean(rec.text, 400)
    var el = rec.el
    var s = pad + '- ' + rec.role
    if (rec.name) s += ' ' + quote(rec.name)
    s += ' [' + refOf(el) + ']'
    if (el.tagName === 'CANVAS') s += ' ' + canvasSize(el)
    var st = stateOf(el, rec.role)
    if (st) s += ' ' + st
    return s
  }

  function snapshot(opts) {
    opts = opts || {}
    var filter = opts.filter === 'interactive' ? 'interactive' : 'all'
    var maxChars = Math.max(500, Number(opts.maxChars) || 20000)
    var maxDepth = Math.max(1, Number(opts.depth) || 15)
    var start = document
    if (opts.refId) start = resolve(opts.refId)
    var out = []
    var chars = 0
    var truncated = false
    var refsCount = 0
    var canvases = 0
    var w = walk(start, { maxDepth: maxDepth }, function (rec) {
      if (rec.kind === 'element' && rec.el.tagName === 'CANVAS') canvases++
      if (truncated) return
      if (filter === 'interactive' && !(rec.kind === 'element' && rec.interactive)) return
      var l = line(rec, filter === 'interactive')
      if (chars + l.length + 1 > maxChars) { truncated = true; return }
      out.push(l)
      chars += l.length + 1
      if (rec.kind === 'element') refsCount++
    })
    return {
      text: out.join('\n'), lines: out.length, chars: chars, refs: refsCount, truncated: truncated || w.stopped, canvases: canvases,
      url: location.href, title: document.title || '',
      scrollY: Math.round(window.scrollY), scrollHeight: Math.round(document.documentElement.scrollHeight), viewportHeight: window.innerHeight,
    }
  }

  // Extrait de `text` d'au plus `max` caractères centré sur `q` (déjà en minuscules) : le
  // passage cherché n'est jamais coupé, même au milieu d'un long paragraphe (n° 37).
  function excerpt(text, q, max) {
    var t = clean(text)
    if (t.length <= max) return t
    var low = t.toLowerCase()
    var i = q ? low.indexOf(q) : -1
    // Recherche de plusieurs mots trouvés séparément : centré sur le premier présent.
    if (i === -1 && q) q.split(' ').some(function (wd) { i = wd ? low.indexOf(wd) : -1; if (i !== -1) q = wd; return i !== -1 })
    if (i === -1) return clean(t, max)
    var room = Math.max(0, max - q.length - 2)
    var start = Math.max(0, i - Math.floor(room / 2))
    var end = Math.min(t.length, start + max - 2)
    start = Math.max(0, Math.min(start, end - (max - 2)))
    return (start > 0 ? '…' : '') + t.slice(start, end).trim() + (end < t.length ? '…' : '')
  }

  function find(opts) {
    opts = opts || {}
    var q = clean(opts.query).toLowerCase()
    var limit = Math.max(1, Math.min(50, Number(opts.limit) || 20))
    if (!q) return { matches: [], total: 0 }
    var words = q.split(' ').filter(Boolean)
    var exact = []
    var loose = []
    walk(document, { maxDepth: 1000 }, function (rec) {
      var el = rec.kind === 'element' ? rec.el : rec.parent
      if (!el) return
      var hay
      var role
      var name
      if (rec.kind === 'element') {
        role = rec.role
        name = rec.name
        var extra = [el.getAttribute('placeholder'), el.getAttribute('title'), el.getAttribute('aria-label'), el.getAttribute('alt'), el.id, el.getAttribute('name'), el.tagName === 'A' ? el.getAttribute('href') : '', el.value && el.type !== 'password' ? el.value : '']
        hay = (role + ' ' + name + ' ' + extra.filter(Boolean).join(' ')).toLowerCase()
        if (name) name = excerpt(name, q, 160)
      } else {
        role = 'text'
        name = excerpt(rec.text, q, 240)
        hay = ('text ' + rec.text).toLowerCase()
      }
      var item = { el: el, role: role, name: name, interactive: !!rec.interactive }
      if (hay.indexOf(q) !== -1) exact.push(item)
      else if (words.length > 1 && words.every(function (wd) { return hay.indexOf(wd) !== -1 })) loose.push(item)
    })
    var all = exact.length ? exact : loose
    var seen = new Set()
    var uniq = []
    for (var i = 0; i < all.length; i++) {
      if (seen.has(all[i].el)) continue
      seen.add(all[i].el)
      uniq.push(all[i])
    }
    // Éléments interactifs et visibles d'abord, puis ordre du document.
    var scored = uniq.map(function (m, idx) {
      var r = rectOf(m.el)
      return { m: m, idx: idx, score: (m.interactive ? 2 : 0) + (inViewport(r) ? 1 : 0) }
    })
    scored.sort(function (a, b) { return b.score - a.score || a.idx - b.idx })
    return {
      total: uniq.length,
      matches: scored.slice(0, limit).map(function (s) {
        var m = s.m
        var st = m.role !== 'text' ? stateOf(m.el, m.role) : ''
        return { ref: refOf(m.el), role: m.role, name: m.name, state: st }
      }),
    }
  }

  function describe(el) {
    var role = roleOf(el) || (isInteractive(el, '') ? 'generic' : el.tagName.toLowerCase())
    return { role: role, name: nameOf(el, role) || textOf(el, 80), ref: refOf(el), isPassword: isPassword(el) }
  }

  // Cible d'un clic par ref : élément amené au centre de la vue, centre en pixels CSS de la
  // fenêtre principale ; une case à cocher invisible est remplacée par son libellé.
  function target(ref, opts) {
    var el = resolve(ref)
    var aim = el
    var r0 = el.getBoundingClientRect()
    if ((r0.width < 2 || r0.height < 2) && el.labels && el.labels.length) aim = el.labels[0]
    if (!opts || opts.scroll !== false) {
      try { aim.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' }) } catch (e) { aim.scrollIntoView() }
    }
    var r = rectOf(aim)
    if (r.width === 0 && r.height === 0) {
      var rs = aim.getClientRects()
      if (rs.length) { var o = frameOffset(aim); r = { left: rs[0].left + o.x, top: rs[0].top + o.y, width: rs[0].width, height: rs[0].height } }
    }
    var x = r.left + r.width / 2
    var y = r.top + r.height / 2
    var d = describe(el)
    var covered = null
    if (inViewport(r)) {
      var top = document.elementFromPoint(x, y)
      if (top && top !== aim && !aim.contains(top) && !(top.tagName === 'IFRAME' && aim.ownerDocument !== document) && !(top.contains && top.contains(aim) && top.tagName === 'LABEL')) {
        var td = describe(top)
        covered = td.role + (td.name ? ' "' + clean(td.name, 60) + '"' : '')
      }
    }
    return {
      x: Math.round(x * 10) / 10, y: Math.round(y * 10) / 10, width: Math.round(r.width), height: Math.round(r.height),
      role: d.role, name: d.name, ref: d.ref, isPassword: d.isPassword, visible: r.width > 0 && r.height > 0, inViewport: inViewport(r), covered: covered,
    }
  }

  function at(x, y) {
    var el = document.elementFromPoint(x, y)
    if (!el) return null
    // Remonte vers l'élément interactif le plus proche (clic sur l'icône d'un bouton).
    var cur = el
    for (var i = 0; cur && i < 6; i++) {
      if (isInteractive(cur, roleOf(cur))) { el = cur; break }
      cur = cur.parentElement
    }
    return describe(el)
  }

  function focused() {
    var el = document.activeElement
    while (el && el.shadowRoot && el.shadowRoot.activeElement) el = el.shadowRoot.activeElement
    try {
      while (el && (el.tagName === 'IFRAME' || el.tagName === 'FRAME') && el.contentDocument && el.contentDocument.activeElement) el = el.contentDocument.activeElement
    } catch (e) { /* autre origine */ }
    if (!el || el === document.body || el === document.documentElement) return null
    var d = describe(el)
    d.editable = el.tagName === 'TEXTAREA' || el.isContentEditable || (el.tagName === 'INPUT' && ['button', 'submit', 'reset', 'checkbox', 'radio', 'image', 'file', 'range', 'color'].indexOf(inputType(el)) === -1)
    return d
  }

  function setNative(el, value) {
    var proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : el.tagName === 'SELECT' ? HTMLSelectElement.prototype : HTMLInputElement.prototype
    var desc = Object.getOwnPropertyDescriptor(proto, 'value')
    if (desc && desc.set) desc.set.call(el, value)
    else el.value = value
  }

  function fire(el, type) {
    el.dispatchEvent(new Event(type, { bubbles: true }))
  }

  function truthy(v) {
    if (typeof v === 'boolean') return v
    var s = String(v).trim().toLowerCase()
    return !(s === '' || s === 'false' || s === '0' || s === 'no' || s === 'off' || s === 'unchecked' || s === 'n')
  }

  function formInput(ref, value) {
    var el = resolve(ref)
    var role = roleOf(el)
    var name = nameOf(el, role)
    var tag = el.tagName
    var masked = isPassword(el)
    if (el.disabled) throw new Error(ref + ' (' + role + (name ? ' "' + name + '"' : '') + ') is disabled: it cannot be filled.')
    if (tag === 'INPUT') {
      var t = inputType(el)
      if (t === 'file') throw new Error(ref + ' is a file input: uploading files is not supported. Ask the user to choose the file in the browser pane.')
      if (t === 'checkbox' || t === 'radio') {
        var want = truthy(value)
        if (t === 'radio' && !want) throw new Error(ref + ' is a radio button: it cannot be unchecked directly. Check another option of the same group instead.')
        if (el.checked !== want) el.click()
        if (el.checked !== want) { el.checked = want; fire(el, 'input'); fire(el, 'change') }
        return { kind: t, role: role, name: name, value: el.checked }
      }
      if (t === 'button' || t === 'submit' || t === 'reset' || t === 'image') throw new Error(ref + ' is a button: click it with BrowserAction instead of filling it.')
      el.focus()
      setNative(el, String(value))
      fire(el, 'input')
      fire(el, 'change')
      return { kind: 'text', role: role, name: name, value: masked ? '••••' : el.value, masked: masked }
    }
    if (tag === 'TEXTAREA') {
      el.focus()
      setNative(el, String(value))
      fire(el, 'input')
      fire(el, 'change')
      return { kind: 'text', role: role, name: name, value: el.value }
    }
    if (tag === 'SELECT') {
      var wanted = Array.isArray(value) ? value.map(String) : el.multiple ? String(value).split(',').map(function (s) { return s.trim() }) : [String(value)]
      var opts = Array.prototype.slice.call(el.options)
      var pick = function (w) {
        var lw = w.trim().toLowerCase()
        return opts.find(function (o) { return o.value === w }) ||
          opts.find(function (o) { return clean(o.textContent).toLowerCase() === lw }) ||
          opts.find(function (o) { return o.value.toLowerCase() === lw }) ||
          opts.find(function (o) { return clean(o.textContent).toLowerCase().indexOf(lw) !== -1 })
      }
      var chosen = wanted.map(pick)
      var missing = wanted.filter(function (w, i) { return !chosen[i] })
      if (missing.length) {
        throw new Error('No option ' + quote(missing[0]) + ' in ' + ref + '. Options: ' + opts.slice(0, 30).map(function (o) { return quote(clean(o.textContent, 40)) }).join(', ') + (opts.length > 30 ? ', …' : '') + '.')
      }
      el.focus()
      if (el.multiple) opts.forEach(function (o) { o.selected = chosen.indexOf(o) !== -1 })
      else setNative(el, chosen[0].value)
      fire(el, 'input')
      fire(el, 'change')
      return { kind: 'select', role: role, name: name, value: chosen.map(function (o) { return clean(o.textContent, 80) }).join(', ') }
    }
    if (el.isContentEditable) {
      el.focus()
      var sel = el.ownerDocument.getSelection()
      var range = el.ownerDocument.createRange()
      range.selectNodeContents(el)
      sel.removeAllRanges()
      sel.addRange(range)
      var ok = false
      try { ok = el.ownerDocument.execCommand('insertText', false, String(value)) } catch (e) { ok = false }
      if (!ok) { el.textContent = String(value); fire(el, 'input') }
      return { kind: 'contenteditable', role: role || 'textbox', name: name, value: clean(el.textContent, 200) }
    }
    var ar = role
    if (ar === 'checkbox' || ar === 'switch' || ar === 'radio') {
      var want2 = truthy(value)
      var cur = el.getAttribute('aria-checked') === 'true'
      if (cur !== want2) el.click()
      return { kind: ar === 'radio' ? 'radio' : 'checkbox', role: ar, name: name, value: el.getAttribute('aria-checked') === 'true' }
    }
    throw new Error(ref + ' (' + (role || el.tagName.toLowerCase()) + (name ? ' "' + name + '"' : '') + ') is not a form field. Click it with BrowserAction, or for a custom dropdown click it and then click the option.')
  }

  function pageText(opts) {
    opts = opts || {}
    var maxChars = Math.max(200, Number(opts.maxChars) || 20000)
    var source = 'body'
    var root = document.body || document.documentElement
    var articles = document.querySelectorAll('article')
    var bodyLen = (root && root.innerText ? root.innerText.length : 0) || 1
    if (articles.length === 1 && (articles[0].innerText || '').length > Math.min(500, bodyLen * 0.3)) {
      root = articles[0]
      source = 'article'
    } else {
      var main = document.querySelector('main, [role=main]')
      if (main && (main.innerText || '').length > Math.min(200, bodyLen * 0.2)) {
        root = main
        source = 'main'
      }
    }
    var text = String((root && root.innerText) || '').replace(/[ \t ]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim()
    var total = text.length
    var truncated = total > maxChars
    if (truncated) text = text.slice(0, maxChars)
    return { text: text, source: source, chars: total, truncated: truncated, url: location.href, title: document.title || '' }
  }

  function scrollTo(ref) {
    var el = resolve(ref)
    try { el.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' }) } catch (e) { el.scrollIntoView() }
    var d = describe(el)
    return { role: d.role, name: d.name, ref: d.ref, scrollY: Math.round(window.scrollY) }
  }

  function info() {
    return { url: location.href, title: document.title || '', readyState: document.readyState, scrollY: Math.round(window.scrollY), dpr: window.devicePixelRatio || 1, width: window.innerWidth, height: window.innerHeight }
  }

  var agent = {
    version: 4,
    snapshot: snapshot, find: find, target: target, at: at, focused: focused, formInput: formInput, pageText: pageText, scrollTo: scrollTo, info: info,
  }
  Object.defineProperty(window, '__hectorAgent', { value: agent, configurable: true })
  return agent
}
/* eslint-enable no-var */

const INSTALL_SOURCE = `(${install.toString()})`

/** Expression qui installe l'agent (si besoin) puis appelle `method(...args)`. */
function agentCall(method, ...args) {
  return `${INSTALL_SOURCE}().${method}(${args.map((a) => JSON.stringify(a === undefined ? null : a)).join(', ')})`
}

module.exports = { agentCall, INSTALL_SOURCE }
