# Contrat — contrôle de l'ordinateur d'Hector Code

Référence commune du serveur et du client. Tout écart se discute avant d'être codé. Langue :
textes d'interface en français (caractères exacts « » ’ é…), descriptions d'outils et sorties
destinées au modèle en anglais (style Claude Code), commentaires du code en français.

## 0. Décisions et architecture

Décisions de l'utilisateur (18 déc. 2026) :
- **Accès par appli, avec niveaux**, comme le computer use de Claude : le modèle demande les
  applis dont il a besoin, l'utilisateur valide une carte. Niveaux : navigateurs en lecture
  seule (le web passe par le navigateur intégré), terminaux et éditeurs de code en clic seul,
  le reste complet. Chaque action vérifie que l'appli visée est autorisée.
- **Capture d'écran + arbre d'accessibilité** : en plus des captures, un outil lit les
  boutons, champs et menus d'une fenêtre par UI Automation (Windows), avec des références
  cliquables, comme `BrowserReadPage`. Plus fiable et plus léger pour les modèles locaux, et
  utilisable par un modèle sans vision.
- **Pastille flottante** : pendant que le modèle pilote, la fenêtre d'Hector se réduit en
  une pastille toujours au premier plan (ce que fait le modèle + « Arrêter »), invisible dans
  les captures du modèle.
- **Hector Code d'abord** ; le Chat pourra suivre.
- **Petite vue de la discussion** (27 déc. 2026) : la pastille montre le fil de la session qui
  pilote, pour l'utilisateur seul. Le modèle ne la voit pas (absente de ses captures) et elle
  ne le gêne pas (sa souris la traverse). Repliable en une ligne.

```
 Client Rust (HectorLLM.exe)                          Serveur Node (server/)
 ┌───────────────────────────────┐  SSE host/events  ┌────────────────────────────────┐
 │ crate hector-computer         │ ◀──────────────── │ utils/code/computer/ (gestion) │
 │  - lien hôte, pastille,       │  POST host/result │  - file des requêtes à l'hôte  │
 │    carte d'accès              │ ────────────────▶ │  - accès par session (niveaux) │
 │ app/src/platform/ (unsafe)    │  POST host/state  │  - correspondance des coords   │
 │  - capture des écrans (GDI)   │ ────────────────▶ │ tools/computer.js (4 outils)   │
 │  - SendInput, premier plan    │  POST host/stop   │ endpoints/codeComputer.js      │
 │  - UI Automation (crate       │ ────────────────▶ │                                │
 │    windows 0.62, déjà là)     │                   │                                │
 └───────────────────────────────┘                   └────────────────────────────────┘
```

- **Le client agit** : l'écran, la souris et le clavier sont ceux de la machine du client (le
  serveur peut être ailleurs, voir le Chat). Sans fenêtre d'Hector connectée, les outils
  répondent que le contrôle de l'ordinateur est indisponible.
- **Le serveur décide** : accès, niveaux, vérifications, file des actions, mise en forme pour
  le modèle. Le client exécute une requête à la fois et renvoie des faits (pixels, arbre,
  fenêtre au premier plan), sans logique de permission.
- Windows seulement pour cette version (`platform === 'win32'` côté client).

## 1. Protocole hôte (client ↔ serveur)

Routes sous `/api/code/computer` (`server/endpoints/codeComputer.js`, monté de façon facultative
comme `codeBrowser`).

### 1.1 `GET /api/code/computer/host/events` — flux SSE
Format SSE du dépôt (`data: <json>\n\n`), `: ping` toutes les 15 s. Une nouvelle connexion
remplace l'ancienne ; flux fermé = hôte absent (les requêtes en cours échouent : « The Hector
window disconnected »).
- `{ "type": "hello" }` à l'ouverture.
- `{ "type": "request", "id": "r12", "op": "<op>", "args": { … } }` : une action à exécuter
  (§1.3). Le client répond par `POST host/result` avec le même `id`.
- `{ "type": "pill", "sessionId": "…", "active": true, "label": "Clic sur « Enregistrer »" | null, "avoid"?: { "x", "y" } }` :
  entrer en mode pastille (ou mettre à jour son libellé) ; `avoid` : le point (pixels physiques)
  d'un clic à venir tombe sur la pastille, elle passe dans un autre coin puis publie sa place
  (`host/state`) ; `active: false` : en sortir.
- `{ "type": "forget", "sessionId": "…" }` : session supprimée (oublier ses références).
- `{ "type": "cancel", "id": "r12" }` : le serveur a abandonné cette requête (tour interrompu,
  délai dépassé) et ignorera sa réponse. Le client coupe une saisie en cours (`input`) avant
  l'événement suivant, ou n'exécute pas une requête pas encore commencée.

### 1.2 `POST host/state` (204) et `POST host/stop` (204)
`state`, à la connexion et à chaque changement :
```json
{ "available": true, "error": null,
  "displays": [ { "id": 0, "primary": true, "x": 0, "y": 0, "width": 2560, "height": 1440, "scale": 1.5 } ],
  "pill": { "x": 2300, "y": 24, "width": 360, "height": 440 } | null,
  "passthrough": true,
  "expanded": "<sessionId>" | null }
```
`x/y/width/height` en pixels physiques du bureau virtuel ; `scale` = facteur DPI de l'écran.
`passthrough` : la souris du modèle traverse la pastille (§4), le serveur n'a rien à écarter
avant un clic ; absent ou `false` : il demande l'évitement (`pill.avoid`).
`expanded` : session dont l'utilisateur a agrandi la fenêtre (« Agrandir », §4) : le serveur
n'attend plus la pastille pour elle.
`stop` : l'utilisateur a demandé l'arrêt (bouton « Arrêter » de la pastille, ou touche Échap
PHYSIQUE, voir §4) → `{ "sessionId": "…" }` ; le serveur interrompt le tour de cette session.

### 1.3 Requêtes (`op`) et résultats
Le client exécute dans l'ordre d'arrivée ; délai côté serveur 30 s par requête (60 s pour
`open_app` ; pour `input`, 60 s plus 25 ms par unité de texte à taper). Résultat : `{ "id", "ok": true, "result": {…} }` ou `{ "id", "ok": false, "error": "…" }`.

| op | args | result |
|---|---|---|
| `screenshot` | `display`, `maxSide` (1568), `quality` (80), `thumb` (480) | `{ jpeg (base64), thumb (base64, côté long ≤ thumb), width, height, display, origin:{x,y}, scale }` : l'image est l'écran entier mis à l'échelle (côté long ≤ maxSide) ; `scale` = pixels physiques par pixel d'image. La pastille n'y apparaît pas |
| `zoom` | `display`, `rect` (pixels physiques), `maxSide`, `thumb` | `{ jpeg, thumb, width, height }` |
| `foreground` | — | `{ window }` (voir `Window` ci-dessous) |
| `window_at` | `x`, `y` (physiques) | `{ window }` : fenêtre racine sous le point (la pastille exclue) |
| `windows` | — | `{ windows: [Window] }` : fenêtres visibles de haut en bas (ordre Z) |
| `input` | `steps: [Step]`, `expect` (id de fenêtre, facultatif) | `{ cursor:{x,y} }` ; voir `Step`. `expect` : la fenêtre que le serveur a vérifiée doit être au premier plan (attendue 600 ms au plus), sinon rien n'est envoyé et l'erreur dit quelle fenêtre est devant |
| `focus` | `window` (id) | `{ window }` : restaurée si réduite, mise au premier plan |
| `open_app` | `name` | `{ window | null, launched: "…" }` : résolu par le client (raccourcis du menu Démarrer, applis du Store), lancé, puis attente de sa fenêtre (≤ 10 s) |
| `apps` | `query` (facultatif) | `{ apps: [ { name, exe } ] }` : applis installées (menu Démarrer + Store) |
| `tree` | `window`, `filter` ("all" \| "interactive"), `maxNodes` (800) | `{ nodes: [Node], truncated }` ; les `ref` restent valides jusqu'au `tree` suivant de cette fenêtre |
| `element` | `ref`, `do` ("point" \| "invoke" \| "focus" \| "set_value" \| "toggle" \| "expand" \| "select"), `value` | `{ point:{x,y}, window }` : `point` = centre visible de l'élément ; les autres agissent par les motifs UI Automation |
| `clipboard` | `write` (texte, facultatif) | `{ text }` (lecture) ou `{}` : écrit avec les fins de ligne de Windows (`\r\n`), relu avec `\n` |

- `Window` : `{ id, title, exe, path, pid, rect:{x,y,width,height}, minimized }` (`exe` =
  nom de fichier en minuscules, `path` = chemin complet).
- `Step` : `{ "move": [x,y] }`, `{ "down": "left"|"right"|"middle" }`, `{ "up": … }`,
  `{ "wheel": { "dx": 0, "dy": 3 } }` (crans ; `dy > 0` vers le bas, `dx > 0` vers la droite),
  `{ "keys": ["ctrl","s"] }` (combinaison,
  appuyées puis relâchées dans l'ordre inverse), `{ "keydown": "shift" }`, `{ "keyup": … }`,
  `{ "text": "…" }` (Unicode, `KEYEVENTF_UNICODE`), `{ "sleep": ms }`. Coordonnées en
  pixels physiques du bureau virtuel. Le serveur compose les clics (`move`, `down`, `up`,
  avec un court délai) ; le client ne fait qu'injecter.
- `text` part une unité UTF-16 à la fois, **15 ms** entre deux (≈ 65 caractères par seconde).
  Un événement Unicode ne porte pas son caractère : l'appli le relit en traitant le message et
  obtient celui du dernier événement injecté. Le Bloc-notes de Windows 11 prend du retard dès
  le premier accent, et en rafale il répète le dernier caractère (« abc é def » →
  « abc fffff », vu en vrai). Mesuré : 8 ms ne suffit pas, 12 ms oui. Si la fenêtre au
  premier plan change pendant la frappe, la suite n'est pas envoyée (erreur : combien de
  caractères sont partis). « Arrêter », Échap physique et `cancel` coupent la frappe et les
  `sleep` avant l'événement suivant.
- `Node` : `{ ref, role, name, value?, states?: ["focused","disabled","checked","expanded",
  "selected","offscreen"], rect, depth }` (`role` = type de contrôle UI Automation en anglais :
  button, edit, menuitem, tabitem, list, listitem, tree, treeitem, checkbox, combobox, text,
  hyperlink, document, pane, window…).

## 2. Accès par appli (serveur, `utils/code/computer/access.js`)

- **Par session Code** : `exe` → niveau, en mémoire (perdu au redémarrage d'Hector ou à la
  suppression de la session). Accordé seulement par l'utilisateur, quel que soit le mode de
  permission (le classifieur du mode Auto et « Sans permissions » n'accordent jamais un accès ;
  un agent d'arrière-plan reçoit un refus).
- **Niveaux** (calculés par le serveur d'après l'exe, affichés sur la carte) :
  - `read` — navigateurs (chrome, msedge, firefox, brave, opera, vivaldi, arc…) : visibles
    dans les captures, ni clic ni frappe. Le web passe par le navigateur intégré (Browser*).
  - `click` — terminaux et éditeurs de code (WindowsTerminal, cmd/conhost, powershell, pwsh,
    mintty, wezterm, alacritty, Code, Cursor, devenv, idea64…) : clic gauche et défilement
    seulement ; ni frappe, ni touche, ni clic droit, ni glisser. Les commandes passent par
    Bash/PowerShell/Terminal*.
  - `full` — le reste.
  - Jamais accordable : HectorLLM lui-même.
- **Vérifications avant chaque action** (le serveur demande les faits au client) :
  - clic, glisser, défilement : la fenêtre sous le point (`window_at`) doit être d'une appli
    autorisée à un niveau qui le permet ;
  - frappe, touches : la fenêtre au premier plan (`foreground`) doit être `full` ;
  - capture, zoom, arbre : au moins une appli autorisée dans la session ; l'arbre seulement
    pour une fenêtre d'une appli autorisée.
  Un refus dit quoi faire (demander l'accès, utiliser le navigateur intégré, Bash…).
- **Explorateur Windows** (`explorer.exe` : bureau, barre des tâches, fenêtres de dossiers)
  est une appli comme une autre : cliquer sur la barre des tâches demande son accès.
- **Mode plan** : seuls capture, zoom, arbre et liste des applis/fenêtres.

## 3. Outils du modèle (`server/utils/code/tools/computer.js`, `kind: 'computer'`)

Tous différés (ToolSearch), activés par `code.computerUse` (défaut vrai) sous Windows ; sans
hôte connecté, chaque appel répond « Computer use is unavailable: the Hector window is not
connected ». Sorties compactes en texte brut, finies par « Next: … » (retirées pour un gros
modèle comme ailleurs).

1. **`ComputerAccess`** — `{ apps: ["Notepad", "Explorer"], reason }` : demande l'accès
   (carte `computer_access`, §5) ; `{ list: true }` : accès accordés dans la session. Le
   nom est résolu sur les applis installées et les fenêtres ouvertes ; la sortie donne pour
   chacune son niveau et ce qu'il permet.
2. **`ComputerApps`** — `{ action: "windows" | "apps" | "open" | "focus" | "displays",
   name?, window?, query? }` : fenêtres ouvertes (id, titre, appli, accès), applis
   installées, ouvrir une appli (accès requis), mettre une fenêtre au premier plan, écrans.
3. **`ComputerReadScreen`** — `{ window?, app?, filter: "interactive" (défaut) | "all",
   max_chars }` : arbre d'accessibilité de la fenêtre au premier plan (ou donnée), une ligne
   par élément `ref_N role "name" [états]`, indenté. Refs utilisables par `ComputerAction`
   jusqu'à la lecture suivante de cette fenêtre.
4. **`ComputerAction`** — `{ action, coordinate?: [x, y], ref?, text?, keys?, scroll_direction?,
   scroll_amount?, start_coordinate?, region?, duration?, scale?, display? }`. Actions :
   `screenshot`, `zoom`, `left_click`, `right_click`, `middle_click`, `double_click`,
   `triple_click`, `mouse_move`, `left_click_drag`, `scroll`, `type`, `key`, `hold_key`,
   `wait`, `cursor_position`, `set_value` (ref + text, motif Value), `read_clipboard`,
   `write_clipboard`. Même vocabulaire que `BrowserAction`.
   - **Coordonnées** : en pixels de la DERNIÈRE capture de l'écran courant (le serveur les
     convertit avec son `origin`/`scale`) ; avant toute capture, une coordonnée est refusée
     (« take a screenshot first »), une `ref` non.
   - Une action avec `ref` clique au centre visible de l'élément (`element` → `point`).
   - `screenshot` renvoie l'image (JPEG) + une ligne : écran, taille, fenêtre au premier
     plan ; `scale` (0,1–1) réduit l'image envoyée.
   - Après un clic ou une frappe : courte pause (300 ms) puis la fenêtre au premier plan dans
     la sortie (pas de capture automatique : le modèle la demande s'il en a besoin).

Permissions (`tool.permission`) : la logique d'accès du §2 ; aucune demande au fil des
actions une fois l'accès accordé (comme Claude). `ComputerAccess` est la seule demande.

## 4. Pastille et petite vue (client)

- Entrée (événement `pill active`) : la fenêtre principale mémorise sa place et sa taille, se
  met sans décorations, toujours au premier plan, 360 × 440 px logiques (320 × 56 repliée)
  dans le coin haut droit de l'écran principal, et devient **invisible aux captures**
  (`SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`, Windows 10 2004 et plus). Les vues du
  navigateur intégré sont masquées. Contenu : icône animée sobre, libellé de l'action en
  cours (« Clic sur « Enregistrer » », « Saisie de texte »…), bouton « Arrêter », bouton
  « Agrandir » (retour à la fenêtre normale, le tour continue), et dessous la discussion.
- **Discussion** : le fil de la session qui pilote, en direct et en lecture seule
  (`transcript_mini` : même rendu que la transcription, marges serrées, captures réduites,
  aucun bouton d'action), avec son propre abonnement (`hector_code::MiniSession`) : la session
  qui pilote n'est pas forcément celle qui est ouverte. « Replier la discussion » ne garde que
  l'en-tête ; le choix (`computer.view`) et la place où l'utilisateur l'a tirée par l'en-tête
  (`computer.anchor`, coin haut droit) sont gardés dans les préférences du client. Si Windows
  ne sait pas cacher la fenêtre aux captures (avant Windows 10 2004), la discussion ne
  s'affiche pas : seulement la ligne.
- **À qui est la souris** (`overlay_for`) : la fenêtre est « en couches » et transparente aux
  clics (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`). Elle ne prend la souris que si
  c'est l'utilisateur qui l'a amenée dessus. Tant que le pointeur laissé par le modèle est
  dessous, elle s'estompe. Un clic du modèle ne l'atteint donc jamais : il va à l'appli en dessous.
  Elle ne prend jamais le premier plan, et le rend si elle l'a en se réduisant.
- Fenêtre d'Hector réduite dans la barre des tâches : les requêtes sont quand même traitées
  (`App::logic`), et la petite vue réapparaît dès que le modèle pilote.
- **Évitement** (sans `passthrough`) : avant un clic dont le point tombe sur la pastille, le serveur demande au
  client de la déplacer dans un autre coin (`host/state.pill` donne sa place) ; le clic n'est
  jamais envoyé à la pastille.
- **Arrêt** : « Arrêter » ou la touche **Échap physique** (crochet clavier bas niveau sur un
  fil dédié ; les touches injectées par `SendInput` portent `LLKHF_INJECTED` et sont
  ignorées) → `POST host/stop`. Le serveur interrompt le tour, comme le bouton Arrêter de la
  saisie. Le client coupe aussitôt une frappe en cours, sans attendre le serveur.
- Sortie (événement `pill inactive`, envoyé à la fin du tour, et dès que la session qui
  pilote demande quelque chose à l'utilisateur : permission, question ou plan, dont la carte
  est dans la fenêtre ; l'action suivante remet la pastille) : décorations, place et taille
  d'avant, affinité normale. « Agrandir » ignore les événements `pill` de la session jusqu'à
  la fin de son tour.

## 5. Carte d'accès (transcription)

Demande de permission ordinaire (`interact.permission`) avec `preview: { type: "computer_access",
apps: [ { name, exe, tier, window? } ], reason }`. Carte : « Hector demande à contrôler ces
applis », une ligne par appli avec son niveau en clair (« Contrôle complet », « Clic
seulement — terminal ou éditeur », « Lecture seule — navigateur ») ; boutons « Autoriser »,
« Refuser ». Autoriser = toutes les applis listées, pour la session.

## 6. Client

- Crate **`client/computer`** (`hector-computer`) : lien SSE (fil d'écoute, reconnexion),
  exécution des requêtes sur un fil de travail (jamais le fil d'interface), pastille
  (état et dessin, `pill_ui`), envoi de `state`/`result`/`stop`. Possédé par la coquille
  (`app/src/shell.rs`, créé avec le navigateur), qui applique les commandes de fenêtre et
  dessine la pastille à la place de l'interface, publie sa place (`set_pill_rect`) et suit la
  discussion (`MiniSession`).
- **Natif** dans `app/src/platform/` (le seul endroit avec `unsafe`, voir `client/AGENTS.md`),
  derrière un trait `hector_core::computer::Computer` installé au démarrage (comme
  `desktop::Desktop`) : écrans (`EnumDisplayMonitors`, DPI par écran), capture (GDI
  `BitBlt` de l'écran, JPEG), `SendInput`, `WindowFromPoint`/`GetForegroundWindow`/
  `SetForegroundWindow` (avec `AllowSetForegroundWindow`), UI Automation (`windows` 0.62,
  features `Win32_UI_Accessibility` + `Win32_System_Com`, fil MTA dédié), presse-papiers,
  crochet Échap, affinité d'affichage. Sans implémentation (tests), le trait répond
  « indisponible ».
- Le processus est conscient du DPI par écran (eframe le déclare) : coordonnées physiques
  partout.

## 7. Transcription (`client/code-transcript/src/tools/computer.rs`)

Blocs `Computer*` : libellé de l'action en français (« Capture de l'écran », « Clic sur
« Enregistrer » », « Saisie : … », « Touches : Ctrl+S »…), miniature de la capture (comme
les captures du navigateur), arbre replié, refus en clair.

## 8. Réglages

`code.computerUse` (booléen, défaut vrai) dans l'onglet Code, « Contrôle de l'ordinateur »,
affiché seulement si le serveur connaît la clé (les outils n'existent que sous Windows).

## 9. Prompt

Section « Computer use » du prompt de Code, petite et grosse version du même workflow (seul le
niveau de détail change), écrite par la session « System prompt » : lire l'écran par
l'arbre d'abord, capture quand l'apparence compte, demander l'accès aux seules applis
nécessaires, le web par le navigateur intégré, les commandes par le shell.

## 10. Vérification

- Serveur : hôte factice (tests `code-computer.test.js`) : accès et niveaux, refus, conversion
  des coordonnées, refs, file et délais, arrêt, mode plan.
- Client : réducteurs et protocole en fonctions pures ; **bout en bout**
  (`client/computer/tests/host_e2e.rs`, et pour l'application entière avec la petite vue
  `client/app/tests/ui_computer.rs`) : vrai serveur de test (`demo+computer`, outils réels
  par `/fixture/computer/tool`) ↔ vrai `ComputerHost` sur un ordinateur simulé ; natif sur une fenêtre de test ouverte hors écran (comme
  `tests/desktop_windows.rs`) pour l'arbre et la capture.
- **Essai réel** (souris et clavier de l'utilisateur) : seulement avec son accord, sur une
  appli de test (Bloc-notes dans un dossier jetable), modèle déjà chargé.
