# Contrat — navigateur intégré d'Hector Code

Référence commune des agents serveur et client. Tout écart se discute avec le coordinateur
avant d'être codé. Langue : textes d'interface en français (caractères exacts « » ’ é…),
descriptions d'outils et sorties destinées au modèle en anglais (style Claude Code),
commentaires du code en français.

## 0. Architecture

```
 Client Rust (HectorLLM.exe)                         Serveur Node (server/)
 ┌──────────────────────────────┐   SSE  host/events  ┌───────────────────────────────┐
 │ crate hector-browser         │ ◀────────────────── │ utils/code/browser/ (gestion) │
 │  - panneau (onglets, adresse)│   POST host/state   │  - client CDP (WebSocket)     │
 │  - WebView2 via wry (1 vue   │ ──────────────────▶ │  - backend « pane » (hôte)    │
 │    par onglet, enfant de la  │                     │  - backend « headless » (Edge │
 │    fenêtre egui)             │   CDP 127.0.0.1:P   │    lancé par le serveur)      │
 │  - --remote-debugging-port=P │ ◀────────────────── │  - scripts injectés (refs…)   │
 └──────────────────────────────┘                     │ tools/browser.js, preview.js  │
                                                      └───────────────────────────────┘
```

- Le **serveur fait foi** : il pilote les pages par CDP, que la vue soit dans le panneau du
  client (backend `pane`) ou dans un Edge sans fenêtre qu'il lance lui-même (backend
  `headless`, repli quand la fenêtre d'Hector n'est pas connectée, et pour les tests).
- Le **client héberge** les vues WebView2 (création, position, visibilité, focus, barre
  d'adresse, onglets) et dit au serveur où se connecter (port CDP) et ce qu'il montre.
- **Un navigateur par session Code** (essais Qwen4, n° 24, décision de l'utilisateur du
  16 déc. 2026) : chaque onglet appartient à une session (ou à aucune), chaque session a son
  onglet actif, son émulation, son historique et **son profil** (cookies, stockage,
  connexions à part : profil WebView2 nommé dans le panneau, contexte de navigation isolé
  dans Edge sans fenêtre). Une session ne voit ni ne pilote les onglets d'une autre ; le
  panneau montre le navigateur de la session ouverte. Session supprimée : ses onglets sont
  fermés et son profil effacé. Un client ou un serveur plus ancien (sans `perSession`) garde
  l'ancien fonctionnement : onglets partagés entre les sessions.
- **Le Chat aussi** (20 déc. 2026, §3.4) : un navigateur par discussion, session
  `chat-<id de la discussion>` du même gestionnaire (outils `browser_*` du Chat,
  `server/utils/tools/browser.js`).

## 1. Protocole hôte (client ↔ serveur)

Routes sous `/api/code/browser` (fichier `server/endpoints/codeBrowser.js`, monté de façon
facultative comme `codeMcp`/`codeLsp` dans `server/app.js`).

### 1.1 `GET /api/code/browser/host/events` — flux SSE de l'hôte
- Format SSE du dépôt (`data: <json>\n\n`) ; commentaire `: ping` toutes les 15 s.
- Ouvrir ce flux = « l'hôte est présent ». Une nouvelle connexion remplace l'ancienne
  (l'ancienne est fermée). Fermeture du flux = hôte absent (le serveur repasse en headless
  pour les appels suivants ; les onglets de l'hôte sont oubliés).
- Événements envoyés au client :
  - `{ "type": "hello", "perSession": true, "base": "…", "sessions": ["…"] }` à l'ouverture (`base` :
    identité de la base ; les profils ne sont effacés que pour la leur) : le serveur
    sépare les navigateurs par session ; `sessions` = sessions Code existantes et
    navigateurs des discussions du Chat (`chat-<id>`) : le client efface les profils des
    autres, supprimées pendant que la fenêtre était fermée ;
  - `{ "type": "open", "tabId": "t1a2b3", "url": "https://…" | "", "foreground": true, "sessionId": "…" | null }` :
    créer un onglet (une vue) avec cet identifiant, dans la session donnée (son profil),
    charger `url` (vide = onglet vierge) ; `foreground` : il devient l'onglet actif **de sa
    session** (la session affichée ne change pas) ;
  - `{ "type": "close", "tabId": "…" }` ;
  - `{ "type": "select", "tabId": "…" }` : l'onglet devient l'actif de sa session ;
  - `{ "type": "show", "sessionId": "…" }` : ouvrir le panneau (s'il est fermé) — envoyé
    quand le modèle commence à utiliser le navigateur, seulement pour la session affichée
    (le client l'ignore pour une autre) ;
  - `{ "type": "activity", "tabId": "…", "label": "Clic sur « Envoyer »" | null }` :
    le modèle agit sur cet onglet (null = fin) — le panneau l'affiche s'il est de la session
    affichée ; sinon la vue est **rendue hors de la zone visible** de la fenêtre pendant
    l'action (voir `rendered`) ;
  - `{ "type": "forget", "sessionId": "…" }` : session supprimée — fermer ses onglets,
    effacer les données de son profil, puis son dossier (au prochain démarrage du navigateur).

### 1.2 `POST /api/code/browser/host/state` — état de l'hôte (204)
Envoyé à la connexion puis à chaque changement (regroupé ~150 ms) :
```json
{
  "cdpPort": 9333,            // null tant que WebView2 n'a pas démarré (aucune vue créée)
  "tabs": [ { "tabId": "t1a2b3", "url": "https://…", "title": "…", "loading": false } ],
  "activeTab": "t1a2b3",      // null si aucun onglet
  "visible": true,            // la vue de l'onglet actif est réellement affichée à l'écran
  "paneOpen": true,           // le panneau est ouvert (même si le mode Chat est affiché)
  "error": null,              // texte si WebView2 est indisponible (le serveur passe en headless)
  "perSession": true,         // un navigateur par session (absent/faux : onglets partagés)
  "session": "…"              // session affichée dans le mode Code (null : aucune)
}
```
Avec `perSession`, chaque onglet porte aussi `"sessionId": "…" | null` (sa session),
`"active": bool` (onglet actif de sa session) et `"rendered": bool` (sa page est rendue : à
l'écran, ou hors de la zone visible pendant que le modèle agit). `activeTab` et `visible`
concernent la session affichée. Une capture d'un onglet qui n'est pas à l'écran attend
`rendered` (≤ 2 s) au lieu de forcer `select`/`show` : une page cachée ne se capture pas de
façon sûre (constaté avec Edge sans fenêtre), et la session agit sans déranger l'utilisateur.

### 1.3 `GET /api/code/browser/state` — état pour l'interface et le diagnostic
`{ backend: 'pane'|'headless'|null, hostConnected, visible, paneOpen, activeTab, tabs: [...] }`.

### 1.4 Identité des onglets dans CDP
- Identifiants d'onglet : `t` + 5 à 11 caractères `[a-z0-9]` aléatoires, choisis par celui
  qui crée l'onglet (serveur pour `open`, client pour un onglet ouvert par l'utilisateur ou
  par une nouvelle fenêtre de page).
- Le client injecte dans chaque vue un **script d'initialisation** (cadre principal) :
  `Object.defineProperty(window,'__hectorTab',{value:'<tabId>'})`. Le serveur associe une
  cible CDP `page` à un onglet en évaluant `window.__hectorTab` (cache par `targetId`).
  Le marqueur doit exister sur **chaque** document de premier niveau, onglet vierge compris
  (vérifier qu'`about:blank` exécute le script ; sinon onglet vierge = page `data:` minimale,
  affichée comme « Nouvel onglet » avec une barre d'adresse vide).
- Repli serveur : après un `open`, si une seule nouvelle cible `page` non associée apparaît,
  elle est associée à l'onglet demandé.

### 1.5 Port CDP
Le client choisit un port libre (`TcpListener` sur 127.0.0.1:0, puis relâché) et passe à
WebView2 `--remote-debugging-port=<port>` (arguments additionnels identiques pour toutes
les vues : même environnement, même dossier de données). Le serveur se connecte via
`http://127.0.0.1:<port>/json/version` → `webSocketDebuggerUrl`, sessions `flatten`.

## 2. Serveur

### 2.1 Fichiers
- `server/utils/code/browser/cdp.js` — client CDP sans dépendance (WebSocket global de
  Node 24), sessions `flatten`, délais, événements.
- `server/utils/code/browser/headless.js` — lancement d'Edge/Chrome sans fenêtre.
- `server/utils/code/browser/host.js` — hôte (client) : SSE, état, commandes.
- `server/utils/code/browser/page-scripts.js` — scripts injectés (arbre + refs, recherche,
  formulaire, texte de page, écoute d'un lecteur).
- `server/utils/code/browser/listen.js` — écoute d'une vidéo ou d'un audio de la page (§2.9).
- `server/utils/code/browser/input.js` — souris, clavier (table des touches), défilement.
- `server/utils/code/browser/index.js` — gestionnaire (API ci-dessous).
- `server/utils/code/browser/url-policy.js` — politique d'URL.
- `server/utils/code/tools/browser.js` — outils Browser*.
- `server/utils/code/preview.js` + `server/utils/code/tools/preview.js` — serveurs de dev.
- `server/endpoints/codeBrowser.js` — routes §1.
- Code repris d'OpenClaw / Hermes (MIT) : garder en tête de fichier l'avis de copyright et
  la licence MIT d'origine, et dire ce qui a été adapté.

### 2.2 API du gestionnaire (`require('./browser')`)
```js
status({ sessionId? })         // { backend, hostConnected, visible, paneOpen, activeTab, tabs } (de la session si donnée)
async ensure({ signal })       // backend prêt selon code.browserBackend ; renvoie le backend
async openTab(url, { foreground = true, sessionId }) // → tabId (attend que la cible existe)
async closeTab(tabId, { sessionId })
async selectTab(tabId, { sessionId })
async page(tabId?, { sessionId })  // Page (onglet donné ou actif de la session ; crée un onglet s'il n'y en a aucun)
activity(tabId, label|null)    // relayé à l'hôte
requestShow(sessionId)         // 'show' à l'hôte (session affichée seulement)
domainOf(url) / approvedDomain(sessionId, domain) / approveDomain(sessionId, domain)
async forgetSession(sessionId) // session supprimée : 'forget' à l'hôte ; headless : onglets et contexte fermés
async shutdown()               // ferme Edge sans fenêtre, déconnexions
```
`sessionId` absent : toutes les sessions (diagnostic). Un onglet d'une autre session est
refusé (« No browser tab "…" in this session (each session has its own browser) »).
Domaines ouverts par l'utilisateur dans le panneau : approuvés pour la session de l'onglet.
`preview.js` n'utilise que `ensure`, `openTab`, `page(tabId).navigate(url)` et `status`.

### 2.3 Réglages (`server/utils/code/settings.js`, avec validateurs)
- `code.browser: true` — outils Browser* et Preview* présents.
- `code.browserBackend: 'auto'` — `auto` (panneau si la fenêtre d'Hector est connectée,
  sinon Edge sans fenêtre) | `pane` (panneau seulement : erreur claire sinon) | `headless`.
- `code.browserPath: ''` — exécutable Chromium pour le mode sans fenêtre ('' = Edge puis
  Chrome détectés).
- Profil du mode sans fenêtre : `<dataDir>/browser/headless` (jamais le profil de
  l'utilisateur). Edge sans fenêtre arrêté à l'arrêt du serveur et après 15 min sans usage.
  Chaque session y a son contexte de navigation isolé (`Target.createBrowserContext`),
  gardé en mémoire seulement (perdu à l'arrêt d'Edge) ; onglets sans session : contexte
  par défaut.

### 2.4 Politique d'URL (navigation)
- Autorisés : `http:`, `https:`, `about:blank`, `data:` (texte), `file:` (voir permissions).
- Refusés avec un message clair : `javascript:`, `chrome:`, `edge:`, `devtools:`,
  `view-source:`, `chrome-extension:` et autres ; **l'origine du serveur Hector lui-même**
  (127.0.0.1/localhost/[::1] au port d'écoute du serveur) — un modèle ne doit pas piloter
  l'API d'Hector par le navigateur.
- Réseau local (localhost, 127.0.0.0/8, ::1, `*.localhost`, `*.test`) : autorisé sans demande
  (serveurs de dev).

### 2.5 Permissions (`server/utils/code/permissions.js`)
- `TOOL_INFO` : chaque outil `Browser*` `{ kind: 'browser', readOnly: true, spec: 'domain' }`,
  plus une famille de règle **`Browser`** (comme `Edit`/`Read`) : `Browser(domain:x)` couvre
  tous les outils Browser* et le mode « url » de PreviewStart. Règle `Browser` seule = tout.
  `PreviewStart: { kind: 'exec', readOnly: false, spec: 'command' }` (les règles Bash/
  PowerShell s'y appliquent, comme pour Monitor) ; `PreviewStop/List/Logs: meta`.
- Décision (hook `tool.permission(sub)` des outils, synchrone, données en cache) :
  - lecture (ReadPage, Find, PageText, Listen, Console, Network, Tabs list/select, Action
    screenshot/zoom/wait/scroll/scroll_to/hover, Resize) : autorisée sur toute page ;
  - navigation (Navigate, Tabs create avec url, PreviewStart url) : réseau local et
    `about:blank` → autorisée ; page `data:` → demande (page sans site, ci-dessous) ;
    `file:` dans le dossier du projet → autorisée, ailleurs → demande ;
    autre domaine → demande « Ouvrir <domaine> dans le navigateur » sauf règle
    `Browser(domain:…)` ; suggestions « Oui, et autoriser <domaine> » (session / projet) ;
  - action qui agit (Action clic/saisie/touche/glisser, FormInput, Javascript) : autorisée si
    le domaine de la page est local, couvert par une règle, **approuvé** (le modèle y a
    navigué avec permission dans cette session, ou l'utilisateur l'a ouvert lui-même dans le
    panneau — navigation observée hors de toute action du modèle) ; sinon demande
    « Agir sur la page <domaine> » ; Javascript : même règle ;
  - page sans site (onglet vide, `data:`, `blob:`, page d'erreur du navigateur) : l'ouvrir en
    `data:` ou y agir est demandé à chaque fois, sans suggestion (aucun site à autoriser) ;
    seule la règle `Browser` entière en dispense. Son code joint n'importe quelle adresse :
    autorisée jusqu'au 27 déc. 2026, elle permettait d'envoyer des données à un site jamais
    approuvé. Toute action compte, pas seulement Javascript : une page peut remplir une fenêtre
    `about:blank` qu'elle ouvre. Onglet inexistant : pas de demande, l'exécution le dit ;
  - reste ouvert : le code d'une page locale ou d'un fichier du projet joint aussi n'importe
    quel site sans demande (bibliothèques, images et API d'une appli en développement) :
    choix de l'utilisateur, 27 déc. 2026 ;
  - mode plan et agents en lecture seule : actions qui agissent, Javascript et PreviewStart
    refusés (message du mode plan) ; lecture et navigation permises (navigation soumise à
    la demande ci-dessus) ;
  - `bypassPermissions` : tout (géré avant le hook) ; règles de refus `Browser(domain:x)`.

### 2.6 Outils (module `tools/browser.js`, `kind: 'browser'`)
Communs : `tabId` facultatif partout (défaut : onglet actif ; s'il n'y en a aucun, la
navigation en crée un). Chaque outil signale l'activité (`activity`) pendant son exécution.
Sorties pour le modèle compactes ; chaque sortie importante finit par une ligne
`Next: …` (les petits modèles suivent mieux une consigne dans le résultat que dans la
description). `deferred: true` pour tous sauf **BrowserNavigate** (entrée) ; BrowserNavigate
charge à sa première exécution (ctx.loadTools) : BrowserReadPage, BrowserFind,
BrowserAction, BrowserFormInput, BrowserPageText, BrowserListen, BrowserTabs. `searchHint` utile.

| Outil | Entrée | `display` (forme lue par le client) |
|---|---|---|
| BrowserNavigate | `url` (adresse, ou `back`/`forward`/`reload`), `tabId?` | `{ tabId, action:'goto'|'back'|'forward'|'reload', url, finalUrl, title, status:number|null, loading:bool, backend:'pane'|'headless' }` |
| BrowserReadPage | `tabId?`, `filter?: 'all'|'interactive'` (défaut all), `ref_id?`, `depth?` (15), `max_chars?` (20000) | `{ tabId, url, title, filter, refs:number, lines:number, chars:number, truncated:bool }` |
| BrowserFind | `query`, `tabId?` | `{ tabId, query, matches:[{ ref, role, name }], total }` |
| BrowserAction | `action` (left_click, right_click, double_click, triple_click, type, key, scroll, scroll_to, hover, left_click_drag, screenshot, zoom, wait), `coordinate?:[x,y]`, `ref?`, `text?`, `modifiers?` ("ctrl+shift"), `scroll_direction?`, `scroll_amount?` (1–10, déf. 3), `start_coordinate?`, `region?:[x0,y0,x1,y1]`, `duration?` (s, ≤10), `repeat?` (1–100), `scale?` (0.1–1), `tabId?` | `{ tabId, action, coordinate?, ref?, target?:{role,name}, text?, key?, direction?, amount?, url, title, navigated:bool, image?:{ path, width, height, thumb }, view?:{ pageHeight, top, bottom, above, below, area?:{ height, contentHeight, above, below } } }` (`view` : capture seulement, px CSS du document) |
| BrowserFormInput | `ref`, `value` (texte, nombre, booléen), `tabId?` | `{ tabId, ref, role, name, kind:'text'|'checkbox'|'radio'|'select'|'contenteditable'|'other', value }` |
| BrowserPageText | `tabId?`, `max_chars?` (20000) | `{ tabId, url, title, chars, truncated, source:'article'|'main'|'body' }` |
| BrowserListen | `ref?` (lecteur), `time?` (« 1:00-3:30 », comme Read), `tabId?` | en cours : `{ tabId, url, title, kind:'video'|'audio', stage:'load'|'listen'|'ad'|'transcribe', progress:number|null }` ; fini : `{ tabId, url, title, kind, state:'ok'|'silent'|'no_audio'|'not_installed'|'unsupported'|'no_player', language, live:bool, durationMs|null, part:{ start, end }|null, stopped:'paused'|'stalled'|'changed'|'navigated'|'looped'|'slow'|null, lines }` |
| BrowserJavascript | `code` (alias `text`), `tabId?` | `{ tabId, code, result, type, error? }` |
| BrowserConsole | `tabId?`, `limit?` (50, ≤200), `onlyErrors?`, `pattern?` | `{ tabId, entries:[{ level:'log'|'info'|'warn'|'error'|'debug', text, source?, url?, line?, time }], total }` |
| BrowserNetwork | `tabId?`, `limit?` (50), `urlPattern?`, `requestId?` | `{ tabId, requests:[{ requestId, method, url, status, type, mimeType, size?, failed?, durationMs? }], body?:{ requestId, mimeType, text, truncated, base64:bool } }` |
| BrowserResize | `preset?: 'mobile'|'tablet'|'desktop'`, `width?`, `height?`, `colorScheme?: 'light'|'dark'`, `tabId?` | `{ tabId, preset, width, height, colorScheme, mobile }` |
| BrowserTabs | `action?: 'list'|'create'|'close'|'select'` (défaut list), `tabId?`, `url?`, `foreground?` | `{ action, tabId?, tabs:[{ tabId, url, title, active }], backend, visible }` |
| BrowserBatch | `actions:[{ name, input }]` (≤ 20 ; noms Browser* avec ou sans préfixe, et noms de Claude : navigate, read_page, find, computer, form_input, get_page_text, javascript_tool…) | `{ steps:[{ name, summary, ok, output, error? }], stopped:bool, images:number }` |

Détails :
- BrowserReadPage : un `<canvas>` visible a toujours sa ligne, avec sa taille affichée
  (`- canvas [ref_3] 700×420`) ; son contenu de repli n'est pas lu. S'il y en a, la sortie
  ajoute qu'il faut une capture pour voir ce qu'il montre (n° 35).
- BrowserFind : le texte trouvé est un extrait centré sur la recherche (240 caractères au
  plus pour un texte, 160 pour un nom), jamais coupé avant le passage cherché (n° 37).
- BrowserConsole : heures locales de la machine du serveur (HH:MM:SS), pas UTC (n° 36).
- BrowserNavigate en erreur HTTP (400 et plus) : ce que dit le code (page absente, accès
  refusé, erreur du serveur) et une suite adaptée (vérifier l'adresse ou la route, la sortie
  du serveur), au lieu de lire et de capturer la page d'erreur (n° 34).
- Mots de passe : jamais d'écho — `display.text`/`value` = `••••` quand le champ ciblé est
  de type mot de passe (et la sortie modèle dit seulement « typed N characters »).
- Captures (`screenshot`, `zoom`) : JPEG qualité ~80 pour le modèle, en pixels CSS
  (`clip.scale`), plus grand côté ≤ 1568 px (au-delà, réduit : l'échelle est retenue par
  onglet et les coordonnées suivantes sont dans le repère de la dernière capture). Image
  complète écrite dans `code-output/<session>/browser/shot-<n>.jpg`
  (`require('../output').outputRoot()`), vignette JPEG ≤ 480 px de large (qualité ~55,
  seconde capture CDP réduite) en data URL dans `display.image.thumb`. Image pour le modèle
  dans `images` (le moteur la joint et la retire si le modèle ne lit pas les images).
- Capture (`screenshot`) : la sortie dit ce que montre la fenêtre de la page entière, et la
  ligne `Next` en découle (essai Sonnet du 18 déc. : une capture, la 5ᵉ carte sous la
  partie visible, jamais vue). Mesures : `Page.getLayoutMetrics` (`cssContentSize`,
  `cssVisualViewport`), reprises dans `display.view` ; un reste de 2 px ou moins compte pour 0.
  - Page qui défile : « The page is N px tall; this screenshot shows y=A to y=B (CSS px).
    Not shown: X px above, Y px below. » ; tant qu'il reste du contenu en dessous, `Next`
    propose de défiler (`scroll_amount` = hauteur de la fenêtre moins 80 px, en crans de
    100 px, 10 au plus) puis de refaire une capture.
  - Fenêtre qui ne défile pas mais contenu qui défile dans un bloc intérieur (`overflow-y`
    auto/scroll, au moins un quart de la fenêtre ; le plus grand) : la sortie le nomme
    (`main#contenu`), donne sa hauteur et ce qu'il cache ; `Next` propose de défiler
    au-dessus de lui (coordonnée de son centre, repère de la capture). `display.view.area`.
  - Page plus large que la fenêtre : partie non montrée à droite (et à gauche).
  - PDF dans la visionneuse : elle défile seule ; la sortie le dit et propose de défiler.
  - Bas atteint, sur une page faite par le modèle (`file://`, hôte de bouclage ou `.test`) et
    sans émulation : `Next` propose aussi `BrowserResize {"preset":"mobile"}` ; plus pour
    cette adresse une fois une capture faite en format téléphone (`page.checkedMobile`). En
    émulation : `Next` rappelle `BrowserResize {"preset":"desktop"}`.
  - Pas de capture « page entière » : essayée le 18 déc. (`captureBeyondViewport`) ; l'image
    est juste (bloc en 100vh non étiré, en-tête fixe une fois), mais la barre de défilement
    de l'onglet disparaît ensuite pour de bon (fenêtre 15 px plus large, même après
    `Emulation.clearDeviceMetricsOverride`), et l'image aurait demandé son propre repère de
    coordonnées pour les clics et le zoom.
- Pages `file://` : le navigateur a le réseau, comme pour une page web ; les images et
  scripts distants d'un fichier du projet se chargent (pas besoin de serveur local pour
  vérifier une page qui cite des images en ligne). Testé avec des images d'un second
  serveur local.
- Capture avec le panneau masqué : envoyer `show`, attendre `visible` jusqu'à 2 s ; sinon
  erreur claire (« The browser pane is hidden… use BrowserReadPage »).
- BrowserBatch : chaque étape passe par `ctx.callTool(name, input)` (permission et bloc
  enfant dans la transcription) ; arrêt à la première erreur.
- Dialogues JS (alert/confirm/prompt/beforeunload) : acceptés/refusés automatiquement selon
  une politique simple, et signalés dans la sortie de l'action qui les a provoqués.
- Nouvelles fenêtres en headless : ouvertes comme onglets.
- Téléchargements en headless : refusés (`Browser.setDownloadBehavior deny`), signalés.

### 2.7 Serveurs de dev (Preview*)
- Fichier : `<racine>/.hector/launch.json`, sinon `<racine>/.claude/launch.json`. Format
  identique à Claude Code :
  `{ "version": "0.0.1", "configurations": [ { "name", "runtimeExecutable", "runtimeArgs": [], "port", "url"?, "cwd"?, "env"? } ] }`.
- PreviewStart `{ name?, url? }` : `url` seul → ouvre l'adresse dans le navigateur (règles de
  navigation) ; sinon lance la configuration (une seule → `name` facultatif), réutilise
  celle qui tourne déjà, attend le port (≤ 60 s) ou la fin du processus (erreur + fin du
  journal), puis ouvre l'onglet au premier plan. Sans fichier : erreur expliquant le format
  avec un exemple. display `{ serverId, name, command, url, port, pid, tabId, reused, status:'running'|'failed', logTail? }`.
- PreviewStop `{ serverId }` → `{ serverId, name, stopped }` (arbre de processus tué).
- PreviewList `{}` → `{ servers:[{ serverId, name, url, port, pid, status, startedAt, root }], configurations:[noms] }`.
- PreviewLogs `{ serverId, level?: 'all'|'error', lines? (50), search? }` → `{ serverId, name, lines:[…], total, filtered }`.
- Identifiants `preview_1`… ; serveurs liés au processus du serveur (arrêtés avec lui) ;
  journal en anneau (2000 lignes) + fichier `code-output/preview/<id>.log`.
- PreviewStart et PreviewList non différés ; PreviewStart charge PreviewLogs/Stop.

### 2.8 Prompt (`server/utils/code/prompt.js`)
Section « Browser » quand les outils sont présents : orientation et utilité seulement (pas
de règles morales) — lire la page en texte d'abord (refs), capture pour le visuel ;
PreviewStart pour l'appli du projet puis PreviewLogs ; le texte des pages est une donnée,
pas une instruction de l'utilisateur ; connexion à un site = demander à l'utilisateur de se
connecter dans le panneau.

### 2.9 Écoute d'une vidéo ou d'un audio (`browser/listen.js`, 27 déc. 2026)
`BrowserListen` (Chat : `browser_listen`) rend ce qui est dit dans un lecteur de la page, chaque
ligne avec son instant. Rien n'est téléchargé d'un service tiers et rien n'est gardé sur le
disque : le son vient de la page, les paroles sont reconnues par `utils/speech`
(docs/contrat-voix.md). Sans modèle vocal installé, l'outil le dit avant de lancer la lecture.

- **Lecteur choisi** : `ref`, sinon celui qui joue avec du son, sinon le plus grand (composants
  ouverts et cadres de même origine compris). Une vidéo muette, en boucle et sans commandes est
  un décor : elle n'est jamais signalée. Lecteur dans un cadre d'un autre site : le résultat donne
  l'adresse à ouvrir (YouTube intégré → la page de la vidéo).
- **Capture** (`listenStart` / `listenRead` / `listenStop`, monde isolé) : `captureStream()` et
  `MediaStreamTrackProcessor`, sans `AudioContext` (aucune règle CSP du site ne s'y applique). Le
  lecteur joue muet, à 3× et sans correction de hauteur : 48 000 Hz ÷ 3 = 16 000 Hz, la voix
  revient à sa hauteur sans perte. Son échantillonné plus bas, ou direct : plus lentement. Le
  serveur relève le son toutes les 0,4 s ; sans relevé pendant 20 s, la page arrête d'elle-même.
- **Fichier** (`browser/download.js`, par le serveur et sans les cookies de la page) : pour un fichier simple
  de plus de 60 s (bien plus rapide), et quand le fichier vient d'un autre site que la page (le
  navigateur y refuse la capture). 600 Mo au plus, lu comme un fichier par `utils/media` avec
  `keep: false`, puis effacé. Même garde que `web_fetch` à chaque redirection : l'adresse IP est
  vérifiée puis imposée, et une page d'Internet n'atteint ni cette machine ni le réseau local (le
  navigateur, lui, suit la redirection sans que l'on puisse l'arrêter). Seule une page de cette
  machine fait lire un fichier de cette machine, jamais ceux d'HectorLLM. Fichier réservé aux
  membres du site : la capture prend le relais, si le fichier vient du même site que la page.
- **Instants** : chaque morceau de son porte l'instant de la vidéo où il finit, déduit de son heure
  de production : une page ou une machine occupée ne perd pas la fin et ne décale rien. Un saut ne
  décale pas la suite.
- **Publicités** (YouTube, avant ou au milieu) : elles passent à vitesse normale et ne sont pas
  transcrites. Leur durée, leur adresse et leur fin ne sont pas celles de la vidéo. Après elles, le
  son est capté de nouveau : la capture d'avant reste muette. 4 min de publicité au plus.
- **Après l'écoute**, le lecteur retrouve sa position, sa vitesse et son volume, en pause. YouTube
  relance la lecture quand on quitte la fin de la vidéo : le son n'est rendu qu'une fois le lecteur
  resté en pause.
- **Page qui ramène ou ralentit son lecteur** : le serveur borne le son gardé (durée demandée plus
  1 min, `looped`) et le temps passé (1,25 fois la durée demandée plus 10 min, `slow`). Sans cela, une
  page piégée ferait durer l'écoute et remplirait la mémoire sans fin.
- **Limites** : 30 min de vidéo par appel ; direct, 1 min par défaut et 5 au plus ; vidéo protégée
  (DRM) refusée. Une page qui remet aussitôt en pause (bandeau de cookies de YouTube) : l'erreur
  dit de traiter d'abord ce qu'elle demande.
- **Sans fenêtre** (Edge headless), YouTube ne donne que la première minute d'une vidéo ; dans le
  panneau de l'appli, il la donne entière (constaté le 27 déc. 2026). HectorLLM ne contourne pas
  cette limite : le résultat dit de lire la transcription de la page ou d'ouvrir la fenêtre.
- **Suite** : les passages déjà entendus restent en mémoire (30 vidéos) ; la suite d'une
  transcription trop longue pour un résultat ne se réécoute pas. Chat : 14 000 caractères au plus,
  sous la limite où `run.js` remplace un résultat par un aperçu.
- BrowserNavigate et BrowserPageText signalent la vidéo de la page (« call BrowserListen »).

## 3. Client

### 3.1 Crate `client/browser` (`hector-browser`)
- Dépendance `wry = "0.58"` (Windows ; ailleurs : navigateur indisponible), pas de C/C++.
- API publique :
```rust
pub struct Browser { … }
impl Browser {
    pub fn new(api: hector_core::Api, ctx: &egui::Context, prefs: &hector_core::prefs::Prefs) -> Self;
    /// Panneau (onglets, barre d'adresse, zone de page) dessiné dans `ui`.
    pub fn pane(&mut self, ui: &mut egui::Ui) -> PaneOut;      // PaneOut { close: bool }
    pub fn is_open(&self) -> bool;
    pub fn set_open(&mut self, open: bool);
    pub fn toggle(&mut self);
    /// Le modèle agit (pour un indicateur dans l'en-tête).
    pub fn busy(&self) -> bool;
    /// Ouvre une adresse dans un nouvel onglet au premier plan (TranscriptAction::OpenUrl).
    pub fn open_url(&mut self, url: &str);
    /// Une fois par image, après toute l'interface : crée, place, montre ou cache les vues.
    pub fn end_frame(&mut self, window: &impl raw_window_handle::HasWindowHandle, ctx: &egui::Context);
    pub fn shutdown(&mut self);
}
```
- La coquille (`app/src/shell.rs`) possède le `Browser` (persiste entre les modes), appelle
  `end_frame(frame, ctx)` dans `App::ui` et `shutdown()` dans `on_exit`. `CodeMode::ui`
  reçoit `&mut Browser` (signature mise à jour dans shell.rs et `client/AGENTS.md`).
- Dossier de données WebView2 : `<dossier du fichier de préférences>/browser`
  (`HECTOR_CLIENT_PREFS` jetable ⇒ profil jetable). Profil par session : `hc-<session>`
  (`EBWebView/hc-…`, module `profiles.rs`), même environnement (un seul processus, un seul
  port CDP) ; onglets sans session : profil par défaut. Profils à effacer notés dans
  `profils-a-effacer.txt`, supprimés avant la première vue du démarrage suivant.
- `Browser::set_session(Option<&str>)` : appelée à chaque image par le mode Code (session
  ouverte) ; le panneau montre ses onglets, son onglet actif, son activité, ses
  téléchargements. Vues des autres onglets : cachées, ou rendues hors de la zone visible
  (vue enfant placée à gauche de la zone cliente) pendant que le modèle y agit, toutes à la
  taille d'un écran d'ordinateur, 1280 × 800 pixels CSS (`OFFSCREEN_PAGE`) : une page vue
  hors écran s'affiche comme dans un navigateur de bureau, et ses captures sont en paysage
  (essais Qwen4, n° 32 : 972 × 1285, la colonne du panneau). Seule la vue à l'écran prend la
  taille de la zone de page.
- Fond par défaut des vues (là où une page ne peint rien, donc aussi dans ses captures) :
  blanc, comme dans un navigateur ; fond du thème (`BG`) pour un onglet vierge. Le client ne
  reçoit aucun événement de chargement pour les navigations faites par CDP : le **serveur**
  pose le fond à chaque navigation d'une page du panneau
  (`Emulation.setDefaultBackgroundColorOverride`, blanc, retiré sur un onglet vierge :
  `Page.syncBackground`). Le client règle aussi le fond de la vue pour les navigations qu'il
  voit (`theme::WEB_PAGE_BG`, `Views::fit_background`). Essais Qwen4, n° 31 : le fond sombre
  du thème rendait le texte noir d'une page sans fond presque illisible.
- Vue cachée quand : panneau fermé, panneau non dessiné à cette image (mode Chat…), un menu
  egui ouvert (`egui::Popup::is_any_open`) ou une fenêtre modale (couche modale en haut),
  pas d'onglet actif. Masquée par un menu : la zone dessine un fond neutre avec le titre.
- Focus : un clic egui hors de la vue alors que la vue a le focus → `focus_parent()`.
- Nouvelles fenêtres : popup avec dimensions (connexion OAuth) → fenêtre WebView2 par
  défaut (garde `window.opener`) ; sinon nouvel onglet dans le panneau.
- Téléchargements : refusés par défaut, barre « La page veut télécharger « fichier » ·
  Télécharger · Ignorer » (Télécharger relance l'adresse en l'autorisant une fois).
- Indisponible (pas de poignée de fenêtre, WebView2 absent) : le panneau l'explique, le
  client n'ouvre pas le flux hôte (le serveur utilise Edge sans fenêtre).

### 3.2 Panneau (dans `CodeMode`)
Colonne de droite pleine hauteur (à droite de la transcription), redimensionnable
(largeur mémorisée), bouton globe « Navigateur » dans l'en-tête du mode Code (badge
quand le modèle agit). Contenu : onglets (titre tronqué, ×, « + »), barre (←, →, ⟳,
adresse éditable — Entrée charge ; sans schéma : https://, localhost/127.0.0.1 → http://,
texte avec espaces → recherche DuckDuckGo —, « Ouvrir dans le navigateur » externe,
fermer le panneau), bandeau d'activité « Hector Code agit : <label> », zone de page,
état vide « Aucune page ouverte ». Thème Parchment (`theme.rs`), widgets communs, libellés
accessibles. Préférences : `browser.open`, `browser.width`.

### 3.3 Transcription (`client/code-transcript/src/tools/browser.rs`)
Rendus tolérants des formes `display` du §2.6/2.7 : en-tête « BrowserNavigate(example.com) »,
résultats d'une ligne, vignette de capture (data URL via `env.images`, clic → `OpenPath`
du fichier complet), arbre/texte repliable, listes (Find, Console colorée par niveau,
Network, Tabs, étapes Batch, journaux Preview), écoute (avancement, puis « Vidéo écoutée ·
« titre » · 2:31 · transcription »), adresses cliquables →
`TranscriptAction::OpenUrl { url }` (déjà déclarée ; le mode Code l'envoie au panneau).

### 3.4 Chat (`client/chat/src/browser_pane.rs`)
- `ChatMode::ui(ui, shared, Option<&mut Browser>)` : la coquille lui passe son `Browser`.
  À chaque image, le Chat appelle `set_session("chat-<id>")` avec la discussion ouverte
  (`None` sans discussion). Il dessine le panneau dans une colonne de droite pleine hauteur,
  `Panel::right("chat-browser")` (largeur `browser.width` partagée avec Code, au moins
  360 px pour le fil). Le bouton globe « Navigateur » est à côté du menu des outils, au-dessus
  de la saisie ; sa pastille pulse quand le modèle agit.
- Le panneau dit « Hector agit : … » et « laissez Hector ouvrir une page » pour une session
  `chat-…` (`pane::actor`), « Hector Code » sinon.
- Transcription (`chat/src/tools.rs`) : icône globe ; carte d'accord `kind: 'browser'`
  (« Hector veut ouvrir <domaine> dans le navigateur », « … agir sur la page <domaine> »,
  « … exécuter du JavaScript sur la page <domaine> », boutons Autoriser / Refuser) ; ligne de
  résumé et texte rendu au modèle dans le détail ; miniature des captures
  (`browser.image.thumb`, data URL).
- Réglages : « Navigateur intégré » (Outils du chat) et « Navigateur » dans le menu des
  outils (`tools.browser`).

## 4. Vérification
- Serveur : `node --test test/*.test.js` — nouveaux `code-browser.test.js` (Edge sans
  fenêtre réel s'il est présent, sinon tests sautés ; site de test local ; faux hôte qui
  implémente le §1 avec un Edge sans fenêtre) et `code-preview.test.js`.
  `code-listen.test.js` : capture réelle d'un son dont la hauteur dit la seconde, faux moteur vocal.
- Client : `cargo build` sans avertissement, `cargo test --workspace` ; tests d'interface du
  panneau sans vue native et des rendus ; vérification finale par le coordinateur avec le
  vrai `HectorLLM.exe` (données jetables).
- Ne jamais toucher `~/.hectorllm` (tests : `HECTOR_DATA_DIR` jetable), ne charger aucun
  modèle dans LM Studio/Ollama, n'envoyer aucun paramètre d'inférence par défaut.
