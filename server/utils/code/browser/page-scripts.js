'use strict'

// Scripts injectés dans les pages (contrat §2.1) : arbre d'accessibilité simplifié avec
// références stables (ref_N), recherche d'éléments, remplissage de formulaires, texte de la
// page, cible d'un clic, écoute d'un lecteur audio ou vidéo. Ils s'exécutent dans un MONDE ISOLÉ
// (Page.createIsolatedWorld) : la page partage le DOM mais ne voit ni ne modifie ces objets
// (une page hostile ne peut pas fausser l'arbre lu par le modèle). Les références vivent dans
// ce monde, jusqu'au prochain document.
//
// `install` est une vraie fonction (sa syntaxe est vérifiée au chargement par Node) ; elle
// est sérialisée telle quelle : elle ne doit utiliser AUCUNE variable extérieure.

/* eslint-disable no-var */
function install() {
  if (window.__hectorAgent && window.__hectorAgent.version === 5) return window.__hectorAgent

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

  // --- Lecteurs audio et vidéo (BrowserListen, utils/code/browser/listen.js) -------------------

  var SPEECH_RATE = 16000
  var MAX_SPEED = 3
  var listening = null

  function shown(el) {
    var r = el.getBoundingClientRect()
    if (r.width < 2 || r.height < 2) return 0
    var st = getComputedStyle(el)
    return st.visibility === 'hidden' || st.display === 'none' ? 0 : r.width * r.height
  }

  /** Lecteurs du document, de ses cadres de même origine et des composants ouverts. */
  function mediaElements(root, out, depth) {
    var all = root.querySelectorAll('*')
    for (var i = 0; i < all.length && i < 60000; i++) {
      var el = all[i]
      if (el.tagName === 'VIDEO' || el.tagName === 'AUDIO') out.push(el)
      if (depth > 5) continue
      if (el.shadowRoot) mediaElements(el.shadowRoot, out, depth + 1)
      if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') {
        var doc = null
        try { doc = el.contentDocument } catch (e) { doc = null }
        if (doc) mediaElements(doc, out, depth + 1)
      }
    }
    return out
  }

  /** Vidéo d'ambiance : muette, en boucle et sans commandes, personne n'y parle. */
  function isBackdrop(el) {
    return el.tagName === 'VIDEO' && el.muted && el.loop && !el.controls
  }

  function player(el) {
    var video = el.tagName === 'VIDEO'
    // Pendant une publicité, la durée et l'adresse sont les siennes, pas celles de la vidéo.
    var ad = inAd(el)
    var d = ad ? NaN : el.duration
    var src = String(el.currentSrc || el.src || '')
    return {
      ref: refOf(el), kind: video ? 'video' : 'audio', name: clean(el.getAttribute('aria-label') || el.getAttribute('title') || '', 80),
      duration: isFinite(d) && d > 0 ? d : null, live: d === Infinity, time: el.currentTime || 0,
      playing: !el.paused && !el.ended, backdrop: isBackdrop(el), loaded: Boolean(src || el.srcObject || el.querySelector('source')),
      src: !ad && /^https?:/i.test(src) ? src : '', width: el.videoWidth || 0, height: el.videoHeight || 0,
    }
  }

  function rank(el) {
    var p = player(el)
    return (p.loaded ? 1e9 : 0) - (p.backdrop ? 5e8 : 0) + (p.playing ? 2e8 : 0) + (p.playing && !el.muted ? 1e8 : 0) + Math.min(9e7, shown(el) + (el.controls ? 1000 : 0))
  }

  /**
   * Lecteurs de la page, le plus probable d'abord (celui qui joue, sinon le plus grand), et les
   * cadres d'un autre site assez grands pour en contenir un. `ref` : ce lecteur-là seulement.
   */
  function media(ref) {
    var list
    if (ref) {
      var el = resolve(ref)
      if (el.tagName !== 'VIDEO' && el.tagName !== 'AUDIO') el = mediaElements(el, [], 0)[0] || null
      list = el ? [el] : []
    } else {
      list = mediaElements(document, [], 0).map(function (e) { return { el: e, rank: rank(e) } })
        .sort(function (a, b) { return b.rank - a.rank }).map(function (e) { return e.el })
    }
    var frames = []
    var all = document.querySelectorAll('iframe[src]')
    for (var i = 0; i < all.length && frames.length < 5; i++) {
      var r = all[i].getBoundingClientRect()
      var doc = null
      try { doc = all[i].contentDocument } catch (e) { doc = null }
      if (!doc && r.width >= 200 && r.height >= 60 && /^https?:/i.test(all[i].src)) frames.push({ url: all[i].src, title: clean(all[i].title, 80), width: Math.round(r.width), height: Math.round(r.height) })
    }
    return { players: list.slice(0, 8).map(player), total: list.length, frames: frames, url: location.href, title: document.title || '' }
  }

  /** Publicité en cours dans le lecteur (YouTube) : elle passe normalement, sans être transcrite. */
  function inAd(el) {
    return Boolean(el.closest && el.closest('.ad-showing, .ad-interrupting'))
  }

  function pause(ms) {
    return new Promise(function (r) { setTimeout(r, ms) })
  }

  function stopWith(code, message) {
    var e = new Error(message || code)
    e.code = code
    return e
  }

  /** Attend `test()`, au plus `ms` ; faux au-delà. */
  async function until(s, test, ms) {
    var limit = performance.now() + ms
    while (!test()) {
      if (s.stop || performance.now() > limit) return false
      await pause(60)
    }
    return true
  }

  /**
   * Écoute d'un lecteur : son capté dans la page (captureStream), lecteur muet. Un lecteur joue
   * jusqu'à 3 fois plus vite sans corriger la hauteur du son : relus à la fréquence d'origine,
   * les échantillons redonnent la voix telle qu'elle est, sans perte pour la reconnaissance
   * (48 000 Hz ÷ 3 = 16 000 Hz). Le direct s'écoute à vitesse normale.
   * o : { ref, start, end, span } en secondes ; `span` : durée d'écoute d'un direct.
   */
  function listenStart(o) {
    if (listening && !listening.done) throw new Error('This tab is already being listened to: wait for that call to finish.')
    var el = resolve(o.ref)
    var s = {
      el: el, start: o.start || 0, end: o.end == null ? Infinity : o.end, span: o.span || 60, state: 'starting', code: null, error: null, reason: null,
      out: [], stop: null, done: false, live: false, duration: null, origin: null, heard: false, last: 0, fresh: false, resume: 0, ended: false, readAt: performance.now(), before: null,
    }
    listening = s
    s.stopped = new Promise(function (r) { s.halt = function (why) { if (!s.stop) { s.stop = why; r() } } })
    listenRun(s).catch(function (e) { s.code = e.code || 'failed'; s.error = String((e && e.message) || e) })
      .then(function () { return listenRestore(s) })
      .then(function () { s.done = true; s.state = s.code ? 'error' : 'done'; s.reason = s.stop })
    return player(el)
  }

  async function listenRun(s) {
    var el = s.el
    if (typeof el.captureStream !== 'function' || typeof MediaStreamTrackProcessor !== 'function') throw stopWith('unsupported')
    if (el.mediaKeys) throw stopWith('protected')
    s.before = { muted: el.muted, rate: el.playbackRate, pitch: el.preservesPitch, time: el.currentTime, loop: el.loop, ad: inAd(el) }
    el.muted = true
    // En boucle (vidéos courtes), un lecteur n'annonce jamais sa fin.
    el.loop = false
    // `play` charge aussi un lecteur qui attendait un clic (preload="none").
    var refused = null
    el.play().catch(function (e) { if (e.name !== 'AbortError') refused = e })
    if (!await until(s, function () { return refused || el.error || el.readyState >= 1 }, 20000) && !s.stop) throw stopWith('not_loaded')
    if (s.stop) return
    if (el.error) throw stopWith('not_loaded', el.error.message)
    if (refused && el.readyState < 1) throw stopWith('not_loaded', refused.message)
    if (inAd(el)) {
      s.state = 'ad'
      if (!await until(s, function () { return !inAd(el) && el.readyState >= 1 }, 180000)) { if (s.stop) return; throw stopWith('ad') }
    }
    s.live = el.duration === Infinity
    s.duration = isFinite(el.duration) ? el.duration : null
    if (!s.live && s.duration !== null && s.start >= s.duration) throw stopWith('past_end')
    // Déplacé avant d'avoir vraiment démarré (après une publicité surtout), le lecteur de YouTube
    // reste bloqué : la lecture avance d'abord un peu.
    var from = el.currentTime
    await until(s, function () { return el.readyState >= 3 && Math.abs(el.currentTime - from) > 0.25 }, 4000)
    if (s.stop) return
    var stream = null
    var release = function () { if (stream) stream.getTracks().forEach(function (t) { try { t.stop() } catch (e) { /* déjà arrêtée */ } }) }
    var take = function () {
      release()
      s.fresh = false
      try { stream = el.captureStream() } catch (e) { throw stopWith(e.name === 'SecurityError' ? 'other_site' : e.name === 'NotSupportedError' ? 'protected' : 'failed', e.message) }
    }
    take()
    s.speed = s.live ? 1 : MAX_SPEED
    s.origin = s.live ? el.currentTime : s.start
    listenSpeed(s)
    if (el.paused) await el.play().catch(function (e) { if (e.name !== 'AbortError') throw stopWith('not_loaded', e.message) })
    s.state = 'listening'
    // Fin de la vidéo, pas d'une publicité : la page change parfois de source avant nous.
    var ended = function () { if (over(s) || (s.duration !== null && s.last >= s.duration - 3)) s.ended = true }
    el.addEventListener('ended', ended)
    try {
      while (!s.stop) {
        var track = null
        var has = function () { if (onBreak(s)) return true; track = stream.getAudioTracks().filter(function (t) { return t.readyState === 'live' })[0] || null; return track || s.ended || over(s) || el.paused }
        if (!await until(s, has, 10000)) { if (s.stop) break; if (s.heard) { s.halt('stalled'); break } throw stopWith(el.readyState < 3 ? 'not_loaded' : 'no_audio') }
        if (s.fresh) { take(); continue }
        if (!track) {
          if (onBreak(s) && !el.paused) { await pause(200); continue }
          if (s.ended || over(s)) { if (!s.heard) throw stopWith('no_audio'); s.halt('ended'); break }
          await pausedByOthers(s)
          continue
        }
        if (await listenTrack(s, track) === 'again') take()
      }
    } finally {
      el.removeEventListener('ended', ended)
      release()
    }
  }

  /**
   * Publicité en cours ? Elle passe à vitesse normale. Après elle, la capture d'avant peut rester
   * muette : `fresh` en demande une neuve, et `resume` fait attendre le retour à la vidéo.
   */
  function onBreak(s) {
    var ad = inAd(s.el)
    if (ad && s.state !== 'ad') { s.state = 'ad'; s.el.playbackRate = 1 }
    if (!ad && s.state === 'ad') {
      s.state = 'listening'
      s.fresh = true
      s.resume = s.heard ? performance.now() : 0
      listenSpeed(s)
    }
    return ad
  }

  /** Le lecteur est à la fin de la vidéo écoutée, pas à celle d'une publicité. */
  function over(s) {
    return s.el.ended && !inAd(s.el) && (s.duration === null || Math.abs(s.el.duration - s.duration) <= 2)
  }

  function listenSpeed(s) {
    try { s.el.preservesPitch = false; s.el.playbackRate = s.speed } catch (e) { s.speed = 1; s.el.playbackRate = 1 }
  }

  /**
   * Lecteur mis en pause par la page ou par l'utilisateur : au-delà de 2 s, l'écoute s'arrête là.
   * Avant tout son entendu, c'est la page qui réagit au retour au début : relancé une fois.
   */
  async function pausedByOthers(s) {
    if (!s.heard && !s.again) {
      s.again = true
      await s.el.play().catch(function () {})
      return
    }
    // Entre une publicité et la vidéo, le lecteur s'arrête le temps de charger la suite.
    if (!await until(s, function () { return !s.el.paused || over(s) }, inAd(s.el) || s.state === 'ad' ? 10000 : 2000)) {
      var emptied = s.el.readyState < 1
      if (!s.heard) throw stopWith(emptied ? 'silent_player' : 'held')
      s.halt(emptied ? 'stalled' : 'paused')
    }
  }

  async function listenTrack(s, track) {
    var el = s.el
    var reader = new MediaStreamTrackProcessor({ track: track, maxBufferSize: 500 }).readable.getReader()
    var next = null
    // Retour au point demandé, le lecteur jouant déjà : mis en pause, YouTube s'arrête pour de bon.
    // Ce qui arrive avant la fin du déplacement n'est pas retenu.
    var skip = !s.live && !s.heard
    var quiet = 0
    // Page occupée : les morceaux attendent avant d'être lus, et le lecteur est déjà plus loin.
    // Leur horodatage dit de combien ; sans cela, la fin serait perdue et les instants décalés.
    var ahead = Infinity
    var late = function (d) {
      var gap = performance.now() - d.timestamp / 1000
      ahead = Math.min(ahead, gap)
      return gap - ahead < 6000 ? gap - ahead : 0
    }
    var movedAt = 0
    var moved = function () { movedAt = performance.now() }
    el.addEventListener('seeked', moved)
    if (skip) el.currentTime = s.origin
    try {
      while (!s.stop) {
        // Une lecture en attente est gardée : en relancer une autre perdrait son morceau.
        next = next || reader.read()
        var r = await Promise.race([next, s.stopped, pause(1200)])
        if (s.stop) return
        if (performance.now() - s.readAt > 20000) { s.halt('abandoned'); return }
        if (!r) {
          if (s.ended || over(s)) { s.halt('ended'); return }
          if (onBreak(s)) { quiet = 0; continue }
          if (s.fresh) return 'again'
          if (el.paused) { await pausedByOthers(s); continue }
          if (!s.live && s.heard && el.currentTime >= s.end) { s.halt('end'); return }
          if (!el.seeking && el.readyState >= 3 && ++quiet >= 2) return 'again'
          continue
        }
        next = null
        quiet = 0
        if (r.done) return
        var d = r.value
        var lag = late(d)
        if (onBreak(s)) { d.close(); continue }
        if (s.fresh) { d.close(); return 'again' }
        if (skip) { d.close(); if (!el.seeking && performance.now() - lag >= movedAt) skip = false; continue }
        // La vidéo reprend après une publicité : on attend qu'elle revienne où elle en était.
        if (s.resume) {
          var behind = el.currentTime < s.last - 1
          if (el.seeking || behind) {
            d.close()
            if (!el.seeking && performance.now() - s.resume > 3000) { s.resume = performance.now(); el.currentTime = s.last }
            continue
          }
          s.resume = 0
        }
        // Son échantillonné trop bas pour tripler la vitesse sans perte : on ralentit, et on reprend.
        var best = s.live ? 1 : Math.max(1, Math.min(MAX_SPEED, Math.floor(d.sampleRate / SPEECH_RATE * 4) / 4))
        if (d.sampleRate < 40000 && !s.heard && best < s.speed) {
          d.close()
          s.speed = best
          listenSpeed(s)
          el.currentTime = s.origin
          skip = true
          continue
        }
        // Lecteur qui remet sa propre vitesse : la nôtre est reposée, puis la sienne acceptée.
        if (el.playbackRate !== s.speed) {
          s.fights = (s.fights || 0) + 1
          if (s.fights < 20) listenSpeed(s)
          else s.speed = el.playbackRate
        }
        // Autre vidéo chargée dans le même lecteur : ce qui suit n'est plus ce qui était demandé.
        // Lecteur vidé par son site après une erreur : sa durée et sa position ne valent plus rien.
        s.foreign = s.duration !== null && !(Math.abs(el.duration - s.duration) <= 2) ? (s.foreign || 0) + 1 : 0
        if (s.foreign) {
          d.close()
          if (s.foreign > 100) { s.halt('changed'); return }
          continue
        }
        var rate = el.playbackRate || 1
        hear(s, d, rate, Math.max(s.last, el.currentTime - lag / 1000 * rate))
        if (s.live ? s.last - s.origin >= s.span : s.last >= s.end) { s.halt('end'); return }
      }
    } finally {
      el.removeEventListener('seeked', moved)
      reader.cancel().catch(function () {})
    }
  }

  /** Échantillons mélangés en mono, 16 bits, rangés avec l'instant de la vidéo où ils finissent. */
  function hear(s, d, rate, time) {
    var n = d.numberOfFrames
    var mix = new Float32Array(n)
    var plane = new Float32Array(n)
    for (var c = 0; c < d.numberOfChannels; c++) {
      d.copyTo(plane, { planeIndex: c, format: 'f32-planar' })
      for (var i = 0; i < n; i++) mix[i] += plane[i]
    }
    var pcm = new Int16Array(n)
    var gain = 32767 / Math.max(1, d.numberOfChannels)
    for (var j = 0; j < n; j++) pcm[j] = Math.max(-32768, Math.min(32767, mix[j] * gain))
    var last = s.out[s.out.length - 1]
    if (!last || last.sampleRate !== d.sampleRate || last.rate !== rate) {
      last = { sampleRate: d.sampleRate, rate: rate, parts: [], time: 0 }
      s.out.push(last)
    }
    last.parts.push(pcm)
    last.time = s.last = time
    s.heard = true
    d.close()
  }

  /** Ce qui a été entendu depuis le dernier appel, et où en est l'écoute. */
  function listenRead() {
    var s = listening
    if (!s) return { state: 'none' }
    s.readAt = performance.now()
    var out = s.out
    s.out = []
    return {
      state: s.state, code: s.code, error: s.error, reason: s.reason, live: s.live, duration: s.duration,
      time: s.el.currentTime, origin: s.origin,
      chunks: out.map(function (b) {
        var text = ''
        b.parts.forEach(function (p) {
          var u = new Uint8Array(p.buffer)
          for (var i = 0; i < u.length; i += 24576) text += btoa(String.fromCharCode.apply(null, u.subarray(i, i + 24576))) + ' '
        })
        return { sampleRate: b.sampleRate, rate: b.rate, time: b.time, pcm: text }
      }),
    }
  }

  function listenStop() {
    if (listening) listening.halt('stopped')
    return true
  }

  /**
   * Lecteur rendu comme il était, mais en pause. YouTube relance la lecture quand on quitte la fin
   * de la vidéo : le son n'est rendu qu'une fois le lecteur resté en pause.
   */
  async function listenRestore(s) {
    var el = s.el
    var b = s.before
    if (!b) return
    try {
      el.pause()
      el.playbackRate = b.rate
      el.preservesPitch = b.pitch
      if (!s.live && s.stop !== 'changed') el.currentTime = b.ad ? s.start : b.time
      var quiet = 0
      for (var i = 0; i < 40 && quiet < 8; i++) {
        await pause(60)
        if (el.paused) quiet++
        else { quiet = 0; el.pause() }
      }
      el.muted = b.muted
      el.loop = b.loop
    } catch (e) { /* lecteur retiré de la page */ }
  }

  var agent = {
    version: 5,
    snapshot: snapshot, find: find, target: target, at: at, focused: focused, formInput: formInput, pageText: pageText, scrollTo: scrollTo, info: info,
    media: media, listenStart: listenStart, listenRead: listenRead, listenStop: listenStop,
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
