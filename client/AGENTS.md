# Client natif HectorLLM (Rust + egui)

Le client a remplacé la coquille Electron **et** l'interface React (~13 000 lignes JSX,
retirées en décembre 2026) par une application native **egui 0.37 / eframe**. Le **serveur Node (`../server`) ne change
pas** : le client le lance (`node server/index.js`, job Windows) ou s'y branche s'il tourne déjà
sur le port 3001, puis lui parle en HTTP (REST JSON + SSE) sur 127.0.0.1.

Les écrans ont été portés à l'identique de l'ancienne interface (comportement, textes en
français avec la casse des phrases, états, cas limites) ; les commentaires « portage de
`….jsx` » y renvoient. Pour un nouvel écran, suivez le style et les widgets existants
plutôt que d'en inventer.

## Crates

| Crate | Rôle |
|---|---|
| `core` (`hector-core`) | API (`api.rs`, client HTTP maison annulable `http.rs`, SSE `sse.rs`), tâches de fond (`task.rs`), état partagé (`shared.rs`), préférences locales (`prefs.rs`, remplace `localStorage`), thème Parchment clair et sombre (`theme.rs`), mouvement (`motion.rs`), Hector Buddy, la mascotte (`buddy.rs`, `buddy/`), polices (`fonts.rs`), icônes Lucide (`icons.rs`), widgets (`widgets.rs`), Markdown (`markdown.rs`), coloration (`highlight.rs`), fournisseurs (`providers.rs`), menu des modèles commun au Chat et à Hector Code (`model_menu.rs` : chaque mode lui donne ses `Source` et exécute les `MenuOut`), ponts système (`native.rs`), saisie vocale (`speech.rs`), mises à jour (`update.rs`, `update_card.rs`), formats français (`util.rs`) |
| `chat` | Mode Chat (barre latérale, fil, saisie, widgets, mémoire automatique). Chaque discussion répond pour son compte : le magasin tient un flux par discussion (`live`, plusieurs à la fois) et une file par discussion (`queue`). Fichiers joints : `files.rs` envoie les octets au serveur (`POST /api/chat/uploads`, jamais un chemin : le serveur peut être sur une autre machine), `chips.rs` dessine leurs puces (saisie, bulle) ; voir `../project.md` §19. Modèle : bouton de `bar.rs`, menu de `core` ; le choix devient le modèle actif, et un message en file part avec lui (`ChatStore::active_model`). Recherche : `search.rs` (Ctrl+F), puis `ListState::go_to` amène le message à l'écran. Résumé d'une longue discussion : événement `summary` (`stream.rs`), gardé par `ChatStore`, séparateur dans `messages.rs` ; son texte n'est lu qu'au dépliage |
| `settings` | Fenêtre des réglages (fournisseurs, confidentialité · mémoire, outils, connecteurs, voix, Code, apparence) et assistant de premier démarrage. Fenêtre Mémoire (`memory.rs`) : document, journal, agent mémoire ; « Importer une mémoire… » met à la place de l'agent l'import d'une autre mémoire (`memory_import.rs` : guide `GET /api/memory/import`, flux `POST /api/memory/import`, fichiers lus sur la machine du client, leur texte envoyé) |
| `code-model` | Hector Code sans dessin : API `/api/code`, abonnement SSE avec reprise, réducteur des événements, formats |
| `code-transcript` | Rendu de la transcription (messages, blocs d'outils, diffs) et des demandes (permission, question, plan). Un renderer par famille dans `tools/` ; chaque outil serveur (`server/utils/code/tools/*.js`) fixe la forme de son `display`, que le renderer lit de façon tolérante (anciens noms `Task`, `BashOutput`, `KillShell` compris). `transcript_mini` : le même fil dans la petite vue du contrôle de l'ordinateur (`Env::compact` : lecture seule ; un nouveau bouton d'action doit s'y cacher). Un nouveau fichier de `tools/` se déclare dans `tools/mod.rs` et se branche dans `renderer` (`tool.rs`), sinon l'outil garde le rendu générique |
| `code` | Espace de travail Hector Code (barre latérale, en-tête, saisie, nouvelle session, tâches…). `mini.rs` (`MiniSession`) : une session suivie en lecture seule, avec son propre abonnement, hors du mode Code. Fichiers joints dans la saisie (`composer.rs`, `../project.md` §14 « Fichiers joints ») : un fichier joint pointe sur son emplacement. Une image choisie ou déposée devient une miniature `hector_code_model::Attachment` avec son `path` ; un autre fichier devient une mention `@"chemin"` marquée `attached` (`Mention::attached`). Une image collée part sans chemin : le serveur l'enregistre. Questions à côté (« /btw ») : panneau `side.rs` (colonne à droite de la transcription, à gauche du navigateur ; bouton de l'en-tête ; saisie « Question à côté »), état par session `hector_code_model::SideQuestions` (`code-model/src/btw.rs`, flux `POST /api/code/sessions/:id/btw`), réponses dessinées par `hector_code_transcript::answer` ; `/btw` est une commande client (passe outre la file d'attente). Panneau Git : `git.rs` (colonne à droite, exclusive avec les questions à côté ; pastille de branche et bouton de l'en-tête, `/git`, Ctrl+Maj+G), état par session `hector_code_model::GitStore` (`code-model/src/git.rs`), contrat `../docs/contrat-git.md` : le client n'exécute jamais git et ne relit l'état que sur un événement (fin d'outil, fin de tour, focus), jamais sur une minuterie |
| `browser` (`hector-browser`) | Navigateur intégré d'Hector Code (contrat `../docs/contrat-navigateur.md`) : une vue WebView2 par onglet (`wry`, Windows seulement, fenêtres enfants de la fenêtre d'egui, `native.rs`), panneau (onglets, barre d'adresse, activité du modèle, téléchargements : `pane.rs`), adresses (`address.rs`), protocole hôte avec le serveur (`host.rs` : flux `GET /api/code/browser/host/events`, `POST …/host/state`). Le serveur pilote les pages par CDP (`--remote-debugging-port`) ; sans WebView2 ou sans fenêtre native, le navigateur est indisponible et le serveur utilise Edge sans fenêtre |
| `terminal` (`hector-terminal`) | Terminal intégré d'Hector Code (contrat `../docs/contrat-terminal.md`) : un émulateur `alacritty_terminal` par onglet (sans son module `tty` : les shells vivent dans le serveur, `emu.rs`), flux `GET /api/code/terminal/events` analysé sur un fil de travail (`link.rs`), protocole (`proto.rs`), touches → octets, collage, souris (`keys.rs`), panneau (onglets, activité, shell arrêté : `pane.rs`), vue (grille exacte, curseur, sélection, clavier, souris : `view.rs`), cadres et blocs dessinés par le client (`boxdraw.rs`) |
| `gateway` (`hector-gateway`) | Passerelle MCP du mode orchestrateur : écoute `127.0.0.1:<port>/mcp` (3002 par défaut, préférence `orchestrator.port`, variable `HECTOR_MCP_PORT`), vérifie `Host`/`Origin`, relaie au serveur (`/api/code/orchestrator/mcp`) en ajoutant le nom de l'agent, et pont stdio (`HectorLLM.exe --mcp-stdio`). Ce que l'orchestrateur a le droit de faire est décidé par le serveur, pas par la passerelle : pas de terminal intégré dans ses tours, commandes jugées, destructrices signalées et refusées, mode plafonné au mode Auto, aucune validation (project.md §14) |
| `computer` (`hector-computer`) | Contrôle de l'ordinateur d'Hector Code (contrat `../docs/contrat-ordinateur.md`) : le serveur décide (accès par appli, vérifications, coordonnées), la fenêtre agit. `ComputerHost` (possédé par la coquille) écoute `GET /api/code/computer/host/events`, exécute les requêtes une à une sur un fil à lui (`exec.rs`, sur le trait `hector_core::computer::Computer`), répond par `POST …/host/result`, publie l'état (écrans, place de la pastille, session agrandie) et signale l'arrêt (« Arrêter », Échap physique : `POST …/host/stop`). Mode pastille : état ici, dessin `pill_ui` (en-tête + corps donné par l'appelant), à qui est la souris (`overlay_for`), commandes de fenêtre dans `shell.rs` (`pill_frame` : sans décorations, toujours au premier plan, `PANEL_SIZE` avec la discussion ou `PILL_SIZE` repliée, préférences `computer.view` et `computer.anchor`, place et taille rétablies à la sortie). Le fil de travail ne tient jamais le verrou de la souris en appelant `set_overlay` (changer les styles attend le fil d'interface). Test de bout en bout `tests/host_e2e.rs` (vrai serveur `demo+computer`, ordinateur simulé, aucune entrée réelle) ; application entière : `app/tests/ui_computer.rs` |
| `app` (`hectorllm`, binaire `HectorLLM.exe`) | Coquille : lancement du serveur (`backend.rs`), `shell.rs` (dont le cycle de vie de la passerelle), `platform/` (seul endroit avec `unsafe` : `mod.rs` fenêtre, job, liste et capture des fenêtres du bureau ; contrôle de l'ordinateur `WinComputer`, trait `hector_core::computer::Computer` : `computer.rs` écrans, capture GDI, fenêtres, premier plan, affinité d'affichage, `input.rs` `SendInput`, `uia.rs` UI Automation sur un fil MTA dédié, `apps.rs` menu Démarrer et Store, `clipboard.rs`, `hook.rs` Échap physique ; test `tests/computer_windows.rs` ; micro `WinMicrophone` : `audio.rs` (WASAPI) ; `media_extract.rs` son et images d'un fichier par Media Foundation, pour `HectorLLM.exe --media-extract`) |

Modules transverses de `core` :
- `gateway.rs` : état partagé de la passerelle MCP, adresse, prompt d'installation pour
  Claude Code ou Codex.
- `desktop.rs` : fenêtres ouvertes (liste, capture en JPEG), derrière un trait que la
  coquille installe au démarrage (`platform::WinDesktop`) ; sans lui (tests), la liste est vide.
- `computer.rs` : trait `Computer` du contrôle de l'ordinateur (écrans, capture, fenêtres,
  entrées, UI Automation, presse-papiers, affinité d'affichage, fenêtre traversée par la
  souris `Overlay`, Échap), installé par la
  coquille (`platform::WinComputer`) ; sans lui, le contrôle de l'ordinateur est
  indisponible (l'état publié le dit au serveur). `encode` : JPEG réduit et miniature.
- `media.rs` et `viewer.rs` : images et vidéos rendues par l'IA (voir « Visionneuse »).
- `mentions.rs` : mentions « @ » (candidats du serveur `GET /api/mentions` et fenêtres,
  jetons insérés dans le texte, liste envoyée au serveur, captures). Dans le chat, les
  chemins sont cherchés sur la machine du client (`SearchOpts::local_paths`) et le chat
  joint lui-même les fichiers mentionnés et la liste des dossiers (`chat/src/files.rs`) ;
  Hector Code, qui travaille sur la machine du serveur, garde la recherche du serveur.
  `mention_picker.rs` : menu « @ » autonome (zone de saisie du chat). Hector Code a son
  propre menu (`code/src/composer.rs`), partagé avec les commandes « / ».
- `context_watch.rs` : fenêtre de contexte des deux compteurs de jetons. LM Studio et llama.cpp
  la fixent au chargement du modèle, que l'utilisateur recharge quand il veut : elle est relue
  au changement de modèle, au retour dans la fenêtre, au début et à la fin d'une réponse, et
  jamais en continu. Inconnue (modèle déchargé) : aucune limite n'est affichée, plutôt qu'une
  ancienne ou une supposée.
- `code/src/context_notice.rs` : bandeau au-dessus de la saisie d'Hector Code quand le modèle est
  chargé avec une fenêtre trop petite pour ses instructions. Ce que demande la session et le
  conseil viennent du serveur (`contextNeed`), la fenêtre de `context_watch.rs`. Il prévient sans
  empêcher l'envoi, et ne dit rien d'une fenêtre inconnue.
- `quote.rs` : « Répondre à une partie d'un message », dans les deux modes. Un greffon
  posé par `install` relève l'extrait qu'egui annonce une fois la sélection réglée
  (`OutputCommand::TextSelectionSettled`) et la position du pointeur ; `in_rect` dit si
  la sélection est dans ce message (sa zone à l'image précédente), ce qui donne le bouton
  « Joindre comme contexte » de sa barre d'actions, montré sans survol. Clic droit sur
  la sélection : `menu` (appelé pour chaque message, avec sa zone) ouvre au pointeur
  « Joindre comme contexte » · « Copier » ; egui effaçant la sélection à tout appui, le
  greffon retire de l'entrée (`Plugin::input_hook`) l'appui et le relâchement du clic droit
  tombé dans le message qui porte la sélection (zone retenue par `in_rect`) : la
  surbrillance reste pendant que le menu est ouvert. Le choix joint
  l'extrait à la saisie comme contexte (`Composer::quote`, chat et Hector Code) : carte
  `card` au-dessus de la zone de texte, croix « Retirer l’extrait », sans doublon ; `forget`
  oublie la sélection. À l'envoi, `compose` place les extraits en citations Markdown
  (« > … » puis une ligne vide) devant la question — le serveur ne voit qu'un message
  ordinaire — et `split` les retrouve pour les dessiner en cartes dans la bulle (chat) ou
  la demande (transcription d'Hector Code), et pour les rendre en cartes quand un message
  revient dans la saisie (file retirée, retour en arrière, envoi refusé). Dans Hector Code,
  une commande (« / », « ! », « # ») part sans les extraits.
- `reasoning.rs` : raisonnement du modèle (niveau d'effort, conservation) : niveaux
  proposés par modèle (`GET /api/reasoning`, liste de secours si la route échoue), dernier
  choix de l'utilisateur (préférences `hector.code.reasoning` / `hector.chat.reasoning`,
  reprises à la création), `/effort <niveau>`, sélecteur partagé (menu du modèle d'Hector
  Code, en-tête du chat). « Par défaut » n'envoie rien : le modèle décide. LM Studio fixe
  lui-même la conservation (Preserve Thinking du modèle) : le serveur répond alors
  `preserve: []` et `preserveFixed { label, note }`, affiché sans choix ; ses niveaux
  peuvent comprendre `on` (« Activé », modèles off/on).

Interfaces entre la coquille et les domaines (ne changez leur signature qu'en mettant à jour
`app/src/shell.rs`) : `ChatMode::{new, ui, is_streaming}` (`ui(ui, shared, Option<&mut Browser>)`), `CodeMode::{new, ui}` (`ui(ui,
shared, &mut Browser)`), `SettingsWindow::{new, open_tab, show}`, `Onboarding::{new, ui}`,
`Browser::{new, pane, is_open, set_open, toggle, busy, open_url, set_session, store_prefs,
end_frame, shutdown}`. Le terminal intégré n'en fait pas partie : son `TerminalPanel::{new, pane,
shortcuts, is_open, set_open, toggle, busy, available, has_focus, reveal, height,
set_height, store_prefs, shutdown}` (crate `hector-terminal`) est possédé par `CodeMode`
(`CodeMode::terminal()`, `HectorApp::code()` pour les tests). Les demandes transverses
(ouvrir les réglages sur un onglet, changer de mode, fournisseurs modifiés) passent par
`shared.request(Request::…)`.

Navigateur intégré (`hector-browser`) : la coquille possède le `Browser` (il persiste entre
les modes ; un navigateur par session Code à l'intérieur : onglets, onglet actif et profil
WebView2 `hc-<session>` par session, `profiles.rs` ; le mode Code appelle
`set_session(session ouverte)` à chaque image et le panneau montre ce navigateur-là ; une
vue sur laquelle le modèle agit hors écran est rendue hors de la zone visible ; les vues
qui ne sont pas à l'écran ont la taille d'un écran d'ordinateur, `OFFSCREEN_PAGE` 1280 × 800
pixels CSS, et le fond par défaut d'une page est blanc, `WEB_PAGE_BG`, celui d'un onglet
vierge suit le thème ; les navigations par CDP n'arrivent pas au client : pour elles, le
serveur pose le fond blanc lui-même), appelle
`store_prefs` après le mode affiché,
`end_frame(frame, ctx)` à la fin de chaque image (création, place et visibilité des vues ;
état publié au serveur) et `shutdown()` dans `on_exit`. Le mode Code dessine le panneau
dans une colonne de droite pleine hauteur (largeur mémorisée `browser.width`, ouverture
`browser.open`), bascule par le bouton globe « Navigateur » de l'en-tête, et y envoie
`TranscriptAction::OpenUrl` (liens des blocs Browser*/Preview*). La vue native est toujours
au-dessus d'egui : elle est cachée quand le panneau n'est pas dessiné à cette image, ou
qu'une couche d'egui (menu, fenêtre surgissante, fenêtre modale) recouvre la page — un
nouveau menu en `Order::Foreground` n'a rien d'autre à faire. L'activité du modèle ne
change jamais la taille de la page. Le Chat a aussi un navigateur par discussion
(`chat/src/browser_pane.rs`, contrat §3.4) : session `chat-<id>` annoncée à chaque image,
même colonne de droite (`chat-browser`), bouton globe à côté du menu des outils, bandeau
« Hector agit » (`pane::actor`). Profil WebView2 : `<dossier du fichier des
préférences>/browser` (jetable avec `HECTOR_CLIENT_PREFS`).

Terminal intégré (`hector-terminal`, contrat `../docs/contrat-terminal.md`) : le **serveur
fait foi** (shells node-pty dans le processus du serveur, émulateur sans fenêtre par onglet
qui sert le modèle et les instantanés, et répond aux requêtes du terminal : le client n'y
répond jamais). Le mode Code possède le `TerminalPanel` (créé avec lui, il vit tout le temps
de l'application) : flux SSE ouvert dès la création (le modèle peut ouvrir un onglet panneau
fermé), reconnexion automatique, émulateurs reconstruits depuis les `snapshot` de chaque
`hello`. Les octets sont analysés sur le fil d'écoute, émulateurs derrière un
`parking_lot::Mutex` (`link::Emus`) ; le fil d'interface dessine et envoie : saisie d'une image
regroupée, une requête à la fois par onglet (ordre garanti), redimensionnement regroupé
(~100 ms, émulateur local tout de suite), `POST /view` à chaque changement d'ouverture ou
d'onglet affiché. Dans `CodeMode::ui` : `shortcuts(ctx, cwd, session)` au début de l'image
(Ctrl+` bascule, Ctrl+Maj+` ouvre un onglet ; touche PHYSIQUE sous Échap, « ² » en AZERTY),
puis le panneau du bas, ajouté AVANT `code-dock` dans la zone principale (avec ou sans
session ; ouverture `terminal.open` ; hauteur `terminal.height` bornée à 70 % et à la place
que laissent l'en-tête, les bandeaux et le dock mesurés à l'image précédente
(`dock_reserve`) : une carte d'autorisation haute rétrécit le terminal le temps de la
réponse, jamais l'inverse. La préférence fait foi : taille exacte, libre seulement quand le
bord est survolé ou tiré (`terminal_edge`, lu sur le curseur de redimensionnement), sinon
egui garderait la taille réduite sans revenir à la préférence), le bouton
« Terminal » de l'en-tête à côté du globe, `TranscriptAction::OpenTerminal` (« Voir dans le
terminal » des blocs Terminal*) → `reveal`. Quand la vue a le focus (`has_focus`),
`global_keys` ne fait rien : toutes les touches vont au shell (Tab, flèches et Échap gardés
par `set_focus_lock_filter`), egui livrant Ctrl+C/X/V comme `Event::Copy`/`Cut`/`Paste`
(traduits : copie s'il y a une sélection, sinon `\x03`) ; un appui hors de la vue rend le
focus. Grille exacte : un passage de texte ne contient que des caractères à l'avance d'une
cellule, posé à la colonne de sa première cellule ; caractères larges et glyphes de repli
posés seuls ; cadres (U+2500–257F) et blocs (U+2580–259F) dessinés par `boxdraw.rs` ; dessin
gardé d'une image à l'autre tant que l'émulateur (`generation`), le focus, le thème et la
place n'ont pas changé ; pas de clignotement. L'écran local doit rester aligné sur le pty
(ConPTY place le curseur en absolu) : le client n'efface jamais l'écran lui-même
(« Effacer » vide l'historique, le serveur demande au shell de se redessiner) et un onglet
au shell arrêté garde la taille de son émulateur (agrandi à la relance, il reprendrait des
lignes de l'historique). Après un redimensionnement, ConPTY redessine l'écran à sa façon et
`alacritty_terminal`, qui réorganise ses lignes autrement, se trompe (lignes superposées,
vu dans le vrai `HectorLLM.exe`) : le serveur renvoie un `snapshot` de l'onglet 150 ms après
le dernier redimensionnement et le client remplace son écran. Le terminal sert surtout
aux TUI : les blocs TerminalTabs `keys` / `send` de la transcription montrent la suite de
touches en libellés français (`tools::terminal::key_label`, `sequence_text` : « ↓ ×2 ·
Entrée ») et l'écran après la saisie ; la carte d'autorisation a un aperçu `keys`
(« Touches dans le terminal »). Couleurs : jetons `TERM_*` de `theme.rs`,
palette 256 et vraies couleurs par `theme::term_indexed` / `term_rgb`, contraste minimal
par `theme::term_readable` (comme `minimumContrastRatio` de VS Code) ; aucune couleur
construite dans le crate. Réglages : onglet Code, « Terminal intégré » (`code.terminal`) et
« Shell par défaut » (`code.terminalShell`, shells de `GET /api/code/terminal/state`),
affichés et envoyés seulement si le serveur connaît ces clés.

Discussions en parallèle et file d'attente (`chat/src/store.rs`) : le serveur n'a aucun
verrou sur `/api/chat`, les discussions répondent donc en même temps. Un message envoyé à
une discussion qui écrit déjà prend sa file (`send` renvoie vrai dans les deux cas) et part
à la fin du tour (`flush_queue`, sur `done` seulement : un tour en échec garde la file,
sinon une panne de réseau la viderait en cascade d'erreurs). « Envoyer maintenant »
(`push_queued`) coupe la réponse en cours, comme « Stop », et envoie avec `interrupt` : le
serveur attend que la réponse partielle soit enregistrée, le modèle la voit donc. Une
discussion n'a jamais deux flux.
« Stop » coupe les flux de la discussion ouverte et rend sa file à la saisie
(`Composer::take_back`). `is_streaming(conv)` vise une discussion, `any_streaming()` toutes
(mémoire automatique), `active_streaming()` celle qui est ouverte (aspect de la saisie et
actions des messages), `streaming_ids()` la pastille de la barre latérale.

« Envoyer maintenant » dans une session Code (`code-model/src/store.rs`, `push_queued`) :
même effet, par `POST /sessions/:id/turn` avec `interrupt` : le serveur coupe le tour et ouvre
celui du message dans la même requête (demande, « / », « ! », « # », session Claude Code).
Tant que ce nouveau tour n'a pas commencé (`CodeStore::cutting`, identifiants des messages),
la fin du tour coupé ne rend pas la file à la saisie : le reste part à la fin du nouveau. Un
envoi refusé remet la saisie à sa place, ou dans la zone de saisie si plus rien ne tourne.

Mode Auto (`../project.md` §14, « Mode Auto ») : le serveur juge et vérifie, le client
règle et affiche. Réglages › Hector Code, sous « Mode par défaut » : « Modèle du mode Auto »
(`code.autoModeModel`, « Modèle de la session » = null) et « Vérification des verdicts »
(`code.autoModeVerifierModel`, « Aucune vérification » = null, choix par défaut), deux
sélecteurs qui partagent la liste des modèles des fournisseurs actifs, lue une fois sur un
fil de travail (`CodeTab::load_auto_models`) ; chacun n'est affiché et envoyé que si le
serveur connaît sa clé (`CodeDraft::auto_mode_model` / `auto_mode_verifier` à None sinon :
le serveur refuse les clés inconnues). Transcription : la marque « autorisé
automatiquement » d'un bloc (`format::auto_approval`) lit `autoApproved { by: "classifier",
reason, verifier?: { reason } }` ; son libellé et son infobulle donnent la raison du
classifieur et, s'il y a eu vérification, celle du second modèle (« … (vérification
d’accord : …) »). Un blocage et un désaccord n'ont pas de rendu propre : le serveur pose
alors une demande de permission ordinaire, comme en mode Normal, dont la raison commence
par la note du mode Auto (« Le mode Auto a bloqué cette action (« … ») : c’est à vous de
décider. », ou les deux verdicts). Seul un blocage sans personne à qui demander (arrière-plan,
tour d'un orchestrateur) finit en bloc refusé « Bloqué par le mode Auto : … ». Pendant le
jugement, le bloc est `running` avec `reviewing: true` (`format::is_reviewing`) et affiche « Le
mode Auto vérifie cette action… » : « En attente de votre autorisation… » (`waiting`) veut dire
qu'il y a une carte à laquelle répondre, jamais autre chose.

Demandes qui attendent l'utilisateur (autorisation, question, plan) : `CodeStore::take_waits` donne
une fois chaque demande nouvelle, de la session ouverte (son flux) comme des autres (la liste des
sessions, relue toutes les 2 à 5 s) ; `CodeMode::announce_waits` fait clignoter la barre des tâches
si la fenêtre n'a pas le focus, puis affiche un message nommant la session quand on y revient, sauf
si la carte est à l'écran ou a reçu sa réponse. Le mode Code continue d'être relevé quand il n'est
pas dessiné : la coquille appelle `CodeMode::background` en mode Chat et, fenêtre réduite, dans
`App::logic`.

## Règles

- **Le fil d'interface n'attend jamais le réseau.** Tout appel au serveur part sur un fil de
  travail : `Task::spawn(ctx, move || api.get(...))` puis `task.take()` à chaque image, ou une
  `Inbox`/`Outbox` pour les flux SSE. Les fils réveillent l'interface (`request_repaint`).
- **Le serveur fait foi.** Ne dupliquez pas sa logique (permissions, compaction…) : appelez son
  API, affichez ses réponses. Le serveur (`../server`) ne change pas pour les besoins du
  client.
- **Couleurs, tailles, rayons : uniquement les jetons de `theme.rs`. Jamais de couleur hors
  des jetons** : ni `Color32::from_rgb`/`from_gray`/`from_rgba_*`/`from_black_alpha`, ni
  `Color32::WHITE`/`BLACK`, ni `hex(…)` dans les crates de domaine (seuls `Color32::TRANSPARENT`
  et `Color32::PLACEHOLDER` sont permis). Une couleur qui manque devient un jeton, avec sa
  valeur claire **et** sa valeur sombre (voir « Thème clair et sombre »). Widgets communs dans
  `widgets.rs` (`Btn`, `IconBtn`, `Input`, `select`, `toggle_row`, `Dialog`, `confirm`, `jump_button`,
  `banner`, `menu_item`, `choice_card`, `copy_button`, `segmented`, `dashed_round_rect`…, voir
  « Relief et formes »). Un composant propre à un domaine reste dans son crate.
- **Accessibilité** : chaque widget cliquable a un `widget_info` (rôle + libellé) et un contour
  de focus (`widgets::focus_ring`). Les tests d'interface trouvent les éléments par ces libellés.
- **Texte d'interface en français**, avec les caractères exacts (« », ’, espaces fines insécables
  via `util::format_int`). Commentaires du code en français, comme le reste du dépôt.
- **Pas de `unsafe`** hors `app/src/platform/`. Pas de dépendance à compiler en C/C++ si une
  solution pure Rust existe.
- Les liens http(s) s'ouvrent dans le navigateur de l'utilisateur (`ctx.open_url`), sauf
  les adresses des blocs du navigateur intégré (`Seg::Browse` → `TranscriptAction::OpenUrl`,
  ouvertes dans le panneau) ; on ne charge jamais d'image distante d'une réponse de modèle
  (vie privée).

## Thème clair et sombre

- Chaque jeton (`TEXT`, `BORDER`, `BG_ELEV_2`, `ACCENT`…) est un `theme::Tok` : sa valeur
  claire (Parchment, inchangée) et sa valeur sombre (gris neutres de l'app Claude : fond
  #191919, barre latérale #1f1f1f, cartes #202020, relief #2a2a2a, saisie #303030,
  sélection #404040, texte #f0f0f0 ; accent Powder Blush). Il se lit comme un `Color32` selon le thème courant (`Deref`,
  `Into<Color32>`, lecture d'un `AtomicBool`, sûre entre fils) :
  `RichText::color(TEXT)`, `Stroke::new(1.0, BORDER)`, `painter.rect_filled(r, 4, BG_ELEV_2)`,
  `TEXT.gamma_multiply(0.5)` s'écrivent tels quels.
- Là où egui attend un `Color32` exact, déréférencez : `Frame::fill(*BG_ELEV)`,
  `TextFormat::simple(font, *TEXT)`, `painter.text(…, *TEXT_DIM)`, `painter.galley(…, *TEXT)`,
  `layout_no_wrap(…, *TEXT)`, `TextEdit::text_color(*TEXT)`, champ de structure, `if`/`match`
  mêlant jetons et `Color32::TRANSPARENT`, `a.lerp_to_gamma(*ACCENT, t)`, `a.blend(…)`.
  Vos propres aides de dessin prennent `color: impl Into<Color32>` (comme `icons::paint`,
  `paint::one_line`, `widgets::badge`) : on leur passe le jeton directement. Une constante
  dérivée reste un jeton (`pub const LINK: Tok = WAIT_TEXT;`).
- Choisissez le jeton par son **sens**, pas par sa valeur claire : texte sur accent plein
  `ON_ACCENT`, sur voile d'accent translucide (`ACCENT.gamma_multiply(0.14…0.4)`)
  `ON_ACCENT_SOFT` ; bulle de l'utilisateur `USER_BUBBLE` / `ON_USER_BUBBLE` ; champs, cartes
  et cases à cocher « blancs » `SURFACE`, pastille choisie `RAISED`, zone de saisie
  d'Hector Code `INPUT_BG`, champs (message du chat, réglages) `FIELD_BG`, élément choisi
  d'une liste (barre latérale) `SELECTED`, poignée d'interrupteur
  `KNOB`, coche `CHECK_FG` ; texte blanc sur fond saturé ou voile `ON_COLOR` (notification
  d'erreur `DANGER_FILL`, voile `SCRIM`). Ombres : `theme::Elevation` (voir « Relief et
  formes ») ; ailleurs `theme::shadow(alpha)`, `warm_shadow(alpha)`, `text_shadow(f)` —
  jamais `TEXT.gamma_multiply` comme ombre (il deviendrait une lueur claire en sombre).
- Le thème courant est global au processus : la coquille appelle `theme::sync(ctx)` au début
  de chaque image (préférence ou thème de Windows en mode « Système ») ; les réglages
  appellent `theme::set_appearance(ctx, Appearance::…)` et enregistrent la préférence locale
  `theme` (`"system"` par défaut, `"light"`, `"dark"` ; `Appearance::PREF_KEY`).
- Un cache qui fige des couleurs (mise en page colorée, `LayoutJob`…) met `theme::is_dark()`
  (ou `theme::generation()`) dans sa clé, comme `highlight.rs` (GitHub en clair, Base16 Mocha
  en sombre, jetons éclaircis jusqu'au contraste AA). Le cache de galeries d'egui, lui, suit
  les couleurs tout seul.
- Nouveau jeton : deux valeurs, contraste vérifié dans les tests de `theme.rs`
  (`text_stays_readable_on_every_surface`, `dark_theme_reaches_wcag_aa`), valeur claire
  identique à l'existant.

## Relief et formes

Une interface propre, un peu de relief, plutôt ferme : la profondeur dit ce qu'un élément
fait, jamais « joli ».

- **Quatre niveaux d'ombre**, `theme::Elevation` : `Resting` (segment ou onglet choisi,
  poignée d'interrupteur, saisie au repos), `Raised` (saisie où l'on écrit, par
  `Elevation::lifted(t)`, demande d'autorisation, notification), `Floating` (menus), `Modal`
  (fenêtres). `Frame::shadow(Elevation::Raised.shadow())` ou `widgets::raised_shape` ; pas
  d'ombre écrite à la main.
- **La touche** est la forme des boutons : une face sur une tranche nette (`KEY_EDGE`,
  `ACCENT_EDGE`), qui s'enfonce de `KEY_TRAVEL` sous le doigt et ne s'étire jamais.
  `widgets::Btn` et `IconBtn` la dessinent ; pour un bouton fait à la main, `widgets::Key`.
  Les raccourcis montrés dans un texte ont la même forme en petit (`widgets::kbd`).
- **Rayons** : `RADIUS_XS` (5 : pastilles, étiquettes, lignes de menu), `RADIUS_SM` (7 :
  boutons, champs, cartes), `RADIUS` (10 : saisie, menus), `RADIUS_LG` (14 : fenêtres). Le rond
  plein est réservé aux points d'état, avatars, jauges et interrupteurs.
- **Relief seulement pour agir.** Une rangée d'état (modèle, raisonnement, mode ordinaire sous
  la saisie) est plate au repos : `widgets::hover_wash` pose un fond au survol. Une case à
  contour passe de `repos` à `survol` avec `widgets::tile`. L'élément choisi d'une liste a
  `widgets::selection_shape` (fond et trait d'accent), partout pareil.
- **Saisie** : carte posée sur le fond, bords alignés sur la colonne de lecture,
  `send_button` et `stop_button` communs au Chat et à Hector Code. Sous la saisie, **une seule
  rangée** : mode de permission (Hector Code), modèle, raisonnement, mot d'aide, compteur.
  L'aide n'occupe que la place libre (entière ou absente, la suite dans l'infobulle) ; à
  l'étroit, le nom du fournisseur puis celui du mode s'effacent avant celui du modèle.
- **Titres de section** en minuscules avec une majuscule initiale, `strong` ; pas de capitales.
- **Code en ligne** : `widgets::inline_code` pour le style, `widgets::text_with_code` pour
  l'affichage (le `background` d'egui pend sous le texte quand la hauteur de ligne est fixée).
- Bords alignés : un `Frame` ajoute ses marges **et** son trait à la largeur du contenu
  (`set_width(largeur - marges - 2.0)` pour un trait de 1).

## Mouvement (`core/src/motion.rs`)

- **Court et ferme.** Trois durées, pas d'autres : `FAST` (0,1 s : survol, appui), `BASE`
  (0,2 s : bascule d'état), `ENTER` (0,32 s : entrée d'un élément). Un seul ressort,
  `motion::firm`, qui dépasse à peine. Déplacements courts (8 à 18 px), échelle jamais sous
  0,94. Les lignes d'une liste entrent avec `motion::row_in(ctx, id, rang)`.

- **Rien ne bouge la mise en page ni les zones cliquables.** Une entrée dessine à sa place
  puis transforme ses formes après coup : `motion::record(ui, opacité, |ui| …)` rend une
  plage (`Painted`) qu'on déplace ou met à l'échelle (`painted.transform`, appliqué après la
  tessellation, zones de découpe inchangées), ou `Entrance::rise/pop(…).show(ui, …)`. Les
  clics, les lecteurs d'écran et les tests voient l'élément à sa place dès la première
  image. Seul `motion::reveal` (dépliage) fait varier une hauteur : ne l'utilisez pas là où
  un test vérifie un repli deux images après le clic (blocs de la transcription d'Hector
  Code).
- Outils : courbes (`ease::*`, ressort `ease::spring`, `cubic_bezier`), `appear(ctx, id, …)`
  (apparition d'un élément, rejouée s'il revient), `toward`/`hover`/`press` (états adoucis),
  `Arrivals` (messages : cascade au premier affichage, entrée des nouveaux), `Glide`
  (pastille qui glisse vers l'élément choisi : barres latérales, segments, navigation des
  réglages ; place réservée sous les éléments), `cascade` (titre lettre à lettre),
  `shimmer` (reflet d'un libellé d'attente), `spinner`, `ripple_dot`.
- Menus, listes, infobulles et fenêtres modales éclosent tout seuls (greffon `Popups`,
  installé par `hector_core::install`) ; un calque qui anime lui-même ses éléments s'en
  exclut par `motion::no_pop` (notifications).
  - À la fermeture, `Popups` rejoue 0,09 s les dernières formes de la fenêtre, qui
    s'effacent : elle n'existe déjà plus, les clics vont à ce qu'elle cachait. Les textures
    de ces formes sont retenues (`KeptTextures`) : egui libère sinon à l'image suivante les
    icônes que plus rien ne dessine. `motion::leaving_count` sert aux tests.
- Chaque appui sur un élément cliquable a son onde (greffon `Ripples`, installé avec
  `Popups`) :
  - un voile translucide de la couleur du texte grandit depuis le point d'appui jusqu'à
    l'élément entier, puis s'efface au relâchement ;
  - un élément activé au clavier ou par l'accessibilité a son onde depuis le centre ;
  - rien à faire pour un élément dessiné à la main : il suffit qu'il réponde au clic sans
    glisser (`Sense::click`) ;
  - pas d'onde pour les zones de texte et les éléments qu'on fait glisser, ni pour les
    zones de plus de 160 points de haut ou de plus de 20 % de l'écran ;
  - `motion::ripple_count` sert aux tests.
- Dépliables : `icons::chevron(ui, resp.id, centre, taille, ouvert, vers_le_bas, couleur)`
  fait pivoter le chevron, et `motion::unfold(ui, id, ouvert, |ui| …)` fait descendre le
  contenu en fondu. La hauteur change d'un coup, au clic, comme avant.
- Survol d'un élément dessiné à la main : la couleur passe en douceur avec
  `motion::mix(repos, survol, motion::hover(ctx, resp.id, resp.hovered()))` plutôt que
  `if resp.hovered() { … } else { … }`.
- Temps d'egui (`input.time`), jamais l'horloge murale, sauf les notifications (`Instant`).
  Une animation finie demande l'image suivante (`request_repaint`, fait par `progress`,
  `toward`…) ; une animation continue (attente, curseur, reflet) seulement
  `motion::ambient` (≈ 30 images/s) : le GPU est partagé avec les modèles, et
  `Harness::run` doit pouvoir s'arrêter. Pas d'animation continue sur un écran au repos.
- Préférence locale `motion` (« system », « on », « off » ; Réglages › Apparence) ;
  `motion::enabled()` faux : tout arrive à sa place, rien ne s'enfonce. La coquille relit le
  réglage d'animations de Windows (`platform::reduced_motion`).
- Tests : `support::capture` joue `SETTLE_STEPS` images avant de capturer (une capture ne
  montre pas une entrée à mi-course) ; `capture_now` capture l'image telle quelle.
  `tests/ui_motion.rs` vérifie que les entrées se jouent puis se posent exactement (plus
  aucune forme transformée au repos) et que « Réduites » ne transforme rien ; avec
  `HECTOR_CAPTURE`, il enregistre des pellicules (`motion-*-NN.png`).

## Hector Buddy (`core/src/buddy.rs`, `core/src/buddy/`)

La mascotte : une petite créature muette, sans appel au modèle, dont les gestes montrent ce que
fait Hector. Son dessin de base est validé par l'utilisateur : on n'y touche pas, les tenues
s'ajoutent par-dessus.

**Où elle se tient.** Une seule à l'écran (`stage.rs`) : chaque endroit la demande à chaque
image, le plus en vue l'obtient à l'image suivante (`Level` : saisie, accueil, panneau de côté où
l'utilisateur agit, saisie où Hector attend une réponse, fenêtre, aperçu des réglages). En
arrivant quelque part, elle grimpe de derrière le bord. Un nouvel endroit n'a rien à arbitrer :

| Endroit | Appel, après avoir dessiné ce qui la porte |
|---|---|
| Saisie principale | `buddy::reserve(ui)` avant la carte, puis `buddy::show(ui, id, Seat::composer(carte), &Scene)` |
| Fenêtre modale | rien : `Dialog` s'en charge (`on_window`) |
| Accueil, écran vide | `buddy::hero(ui, id, HERO, &Scene)` : son îlot ; faux si elle est masquée, mettre autre chose |
| Saisie d'un panneau de côté | `reserve_panel` avant la carte, `on_panel` après |
| Témoin d'activité | `Seat::badge` : simple image, sans clic |

- `Scene` : la discussion ouverte (`key`), l'humeur (`Mood`) et la fin du dernier tour (`End`).
  Le Chat la calcule dans `buddy_scene`, Hector Code dans `buddy_mood` et `buddy_end`. Un tour
  fini se fête, un échec l'attriste ; changer de discussion ne déclenche rien. Sur une fenêtre,
  elle suit la scène de la saisie qu'elle recouvre. `buddy::celebrate` : une bonne nouvelle qui
  ne vient pas d'un tour (commit créé).
- Sur une saisie, elle est dessinée en dernier dans la page (`buddy::front`, appelé par la
  coquille) : la liste du dessus, dessinée après la saisie, passerait sinon sur son bonnet.
- Sa taille : `SIZE` (1,2) sur une saisie, une fenêtre, un panneau ; moins sur une fenêtre qui
  touche presque le haut de l'écran. Ses mesures (place, gestes) sont à cette taille ; la neige
  compte en points, et les fonctions de `snow.rs` qu'elle appelle font la conversion.
- Son menu la masque : la coquille lit `buddy::take_hidden` et enregistre `buddy::PREF_KEY`
  (`buddy`, vrai par défaut).

**Saisons** (`season.rs`). Hiver de décembre à février, été de juin à août, dessin nu le reste de
l'année ; préférence locale `buddy.season` (`auto`, `summer`, `winter`, `none`). Une tenue
(`draw.rs`), un sommeil, un îlot et des gestes à elle, environ un geste spontané sur quatre. Les
signes qui ont un sens (points de réflexion, « ! », « z », cœurs) ne changent pas. Un test qui
la capture choisit sa tenue (`buddy::set_wardrobe`), sinon il dépend du jour.

**Gestes** (`pose.rs`). Un nouveau : une variante d'`Act`, sa durée, son effet dans `gesture` (il
part du sol et y revient, un test le vérifie), et sa ligne dans `PLATES`. Une nouvelle humeur :
une variante de `Mood` et son attitude dans `posture`. Les gestes de jeu (neige, souris,
fichiers) sont dans `play.rs`.

**Avec l'utilisateur** (`Buddy::touched`, `watch`, `feel`). Un clic la caresse, deux de suite la
font tournoyer, cinq l'étourdissent ; le pointeur qui la frotte la fait ronronner. Un glissement
la porte ; ce qu'elle fait une fois lâchée se décide dans `Touch::release` (posée, tombée,
lancée, étourdie). Un fichier qui survole la fenêtre : elle le guette, puis l'attrape. Un message
part : elle le lance en avion de papier. Un très long texte collé l'étonne. Elle dit bonjour une
fois par lancement, et après une longue sieste.

**Neige** (`snow.rs`, `snow/ball.rs`). L'hiver du calendrier (ou la tenue « Hiver »), préférence locale `snow`
(vrai par défaut), avec ou sans la créature.

- Le ciel : `snow::fall(ui)` juste après le fond d'un écran, avant son contenu (Chat, Hector
  Code). Une averse de près de 2 minutes peu après l'ouverture, puis une accalmie de 2 à 3
  minutes (demande de l'utilisateur : plus souvent, et plus épais), seulement si l'utilisateur est
  là et la fenêtre au premier plan : le GPU est partagé avec les modèles.
  Entre deux averses, aucune image n'est demandée.
- Le dépôt : une hauteur tous les 3 points le long du bord haut de la saisie principale, commune
  au Chat et à Hector Code ; `buddy::show` s'en charge pour `Seat::composer`. Une première
  couche attend déjà à l'ouverture ; il monte jusqu'à `DEEP` (13 points, sous la place réservée à
  la créature, qui s'y fait un nid : `tread`) et fond en une heure et demie, sans rien demander.
  Distances comptées depuis le bout droit, comme la place de la créature.
- Ce qu'un geste y déclenche (gerbe, boule, trace, bonhomme) : `Buddy::cue`, au moment du geste
  fixé dans `pose.rs`. Il faut `PLENTY` de neige pour plonger, creuser ou faire un bonhomme.
- La souris (`hands`, `ball::hold`) : le pointeur qui passe dans la couche sans appuyer y roule
  une boule (`Snow::trail`), qui grossit et reste sous lui pour être saisie ; elle s'arrête
  contre la créature et les bonshommes, et deux petites n'en font qu'une. Un clic dans la neige
  lance une boule sur la créature, un glissement en prend une poignée, qui roule aussi et part
  avec l'élan du pointeur ; un clic sur un bonhomme le fait tomber. Ce qui est en main suit le
  pointeur brut (`Snow::hand`), pas la réponse d'un widget : la boule reprise n'en a plus.
- Une boule d'au moins `BURIES` l'ensevelit (`Act::Buried`), lancée ou lâchée : le tas est la
  bosse du dépôt (`Snow::bulge`, hauteur `play::heap`), pas une neige ajoutée. Quoi qui
  interrompe le geste, `Buddy::buried` éparpille le tas.
- Physique des boules (`Snow::step`, un pas par image, découpé pour ne rien traverser) : au-delà
  de `GENTLE` une boule éclate sur ce qu'elle touche (créature, bonhomme, boule, couche), en deçà
  elle se pose, roule, et se fait pousser par la créature. Deux boules posées l'une sur l'autre
  font un bonhomme (`STACKED`) à la taille de celle du bas, qu'elle vient finir (`Buddy::finish`). Touchée deux fois de suite
  (`PATIENCE`), elle réplique vers le pointeur. Une boule posée fond en huit minutes et ne demande
  aucune image.
- Animations réduites : une fine couche immobile, rien ne tombe.

- Au repos, des gestes courts séparés par des attentes ; au bout de 45 s, un livre ou une partie
  de console (`Buddy::pastime`, 14 s à `motion::ambient`, une fois par moment de calme et
  fenêtre au premier plan), puis le sommeil : plus aucune image demandée. Écrire les lui fait
  ranger. Jamais de `request_repaint` sans délai.
- Animations réduites : ses expressions, sans mouvement.
- Fenêtre de moins de 520 points de haut : elle s'efface de la saisie.
- C'est un décor : pas de focus clavier, donc pas d'arrêt de la touche Tab. Rôle `Image`,
  libellé `buddy::LABEL`.
- Tests : `ui_buddy` ; avec `HECTOR_CAPTURE`, des planches agrandies de chaque humeur, de chaque
  geste, de ses jeux dans la neige et de chaque îlot. `buddy::rehearse` lui fait jouer un geste,
  `snow::pile` et `snow::start` posent une couche et lancent une averse.

**Icône de l'application.** Le même dessin (`buddy::portrait`), sans tenue. `tests/icon.rs` écrit
`app/assets/icon.ico` (11 tailles ; sans la queue sous 48 points, pour que le visage reste
lisible) et `icon.png` : après un changement de son dessin ou de l'accent,
`cargo test -p hectorllm --test icon -- --ignored`. `build.rs` l'intègre à l'exécutable,
`platform::set_window_icon` la donne à la fenêtre.

## Visionneuse (`core/src/media.rs`, `core/src/viewer.rs`)

- **Montrer un média** : `media::Item::file(chemin, taille)` (Hector Code, fichier de cette
  machine), `Item::server(api, "/api/artifacts/…", nom, taille)` (chat, le serveur peut être
  ailleurs) ou `Item::image_bytes(nom, octets)`. Les deux premiers rendent `None` si ce n'est
  ni une image ni une vidéo.
  - `media::gallery(ui, sel, &items, nommé)` dessine les vignettes et ouvre la visionneuse.
  - `viewer::open(ctx, items, rang)` l'ouvre d'ailleurs, avec le seul contexte egui.
  - `viewer::open_file(ctx, chemin)` : fait pour un chemin cliqué (`CodeMode::path_job`).
- La coquille possède la `Viewer` : `begin` avant l'écran (elle prend le clavier, Échap
  n'interrompt donc pas un tour d'Hector), `show` après les réglages.
- **Vignettes** : place fixe dès la première image, deux fils de travail pour toutes, 160
  gardées au plus.
- **Vidéos** : traits `media::Backend` et `media::Player`, installés par la coquille
  (`platform::WinMedia`, `app/src/platform/video.rs`). Media Foundation décode sur un fil par
  vidéo ; chaque image, réduite à sa taille à l'écran, devient une texture. Sans eux (autres
  systèmes, tests qui ne les installent pas), la visionneuse propose une autre application.
- Une vidéo du serveur est copiée dans `%TEMP%\hectorllm-media-<pid>`, effacé en quittant.
- **Un média vient d'un fichier dont on ne sait rien** : tout ce qui s'y lit est borné.
  - Lecture : `Item::bytes_max`, pour toutes les sources (512 Mo par image, 32 Mo par SVG).
  - Décodage : la taille annoncée par l'en-tête est vérifiée avant toute réservation
    (`check_size`, 512 Mo décodés) ; une animation s'arrête à un nombre d'images, de pixels
    et de secondes (`ANIMATION_*`).
  - Windows ne reçoit que les formats que l'application ne lit pas (`DECODED_HERE`), jamais
    un fichier qu'elle a refusé.
  - Une image donnée aux chargeurs d'egui (`Image::from_bytes`) passe d'abord par
    `media::too_big` : eux réservent sans borne.
  - Un SVG compressé est refusé, et les images d'un même SVG partagent un budget.
- Un SVG ne lit que des images voisines de son fichier (`svg_href_allowed`) : ni adresse, ni
  chemin absolu, ni partage réseau.
- Piège : un sous-`Ui` posé après un élément qui apparaît et disparaît change
  d'identifiants, et un clic à cheval sur ce moment se perd. Les barres de la visionneuse ont
  donc un `UiBuilder::scope_id` fixe.
- Tests : `ui_viewer` (scénario `demo+media`, vrai lecteur, pixels vérifiés) et
  `video_windows` (lecteur seul). Leur son est toujours coupé (`viewer.muted`).
- Extraction pour l'outil Read (`app/src/media_extract.rs`, `app/src/platform/media_extract.rs`)
  : `HectorLLM.exe --media-extract <entrée> <dossier> [--start s] [--end s] [--frames n]
  [--no-audio]` écrit `audio.wav` (16 kHz, mono, 16 bits) et `frame-NN.jpg`, puis une ligne de
  JSON sur la sortie standard ; code non nul et `{error}` en cas d'échec. Traité au début de
  `main`, avant toute fenêtre. Décodage par le processeur seul (la carte graphique reste au
  modèle), en flux. Pièges : le convertisseur de Windows redresse lui-même une vidéo tournée
  (demander la taille de l'image droite, ne pas tourner ensuite) ; un fichier sans index refuse
  les sauts (continuer de lire) ; une durée peut manquer (la mesurer sans décoder).
- Tests : `media_extract` (vrai exécutable, fichiers écrits par le test, aucun son joué) et
  `ui_media_read` (rendu dans la transcription).

## Saisie vocale (`core/src/speech.rs`)

Contrat : `../docs/contrat-voix.md` §2. Un seul composant, `speech::Dictation`, pour le Chat et
Hector Code ; `Shared::speech` (`speech::Store`) garde l'état de `/api/speech`.

- Le micro est un `trait Microphone` installé par la coquille (`speech::install`, WASAPI dans
  `app/src/platform/audio.rs`). Sans micro installé (tests, autres systèmes), le bouton n'est
  pas montré.
- `Recorder` ouvre le micro sur son fil ; l'abandonner le referme. L'écoute s'arrête aussi au
  bout de 10 min (`MAX_SECS`) ou de 5 s sans être dessinée (`UNSEEN`) : appelez `keep_alive` à
  chaque image où elle est à l'écran.
- Dans une saisie :
  - `keys` à chaque image du mode, avant ce qui lit Échap ou Entrée, même si la saisie n'est
    pas dessinée : c'est ce qui annule l'écoute laissée par l'autre mode ;
  - `update` avant de dessiner la zone de texte : elle écrit elle-même dans la saisie ce qui
    vient d'être compris, et rend `Written::Partial` pendant l'écoute, `Written::Final` à la fin ;
  - `tentative` donne la fin qui peut encore changer, et `speech::layout` (metteur en page du
    `TextEdit`) la dessine plus pâle ;
  - `bar` remplace la rangée de boutons quand `active()`, sinon `button` ;
  - `leave` au changement de discussion ou de session.
- Texte au fil de la parole : `speech/live.rs` décide quoi redemander au serveur et quelles
  phrases se figent ; `speech/draft.rs` tient le texte provisoire dans la saisie (annulation en
  une étape, frappe de l'utilisateur autour ou dedans). Un aperçu qui échoue ne se dit pas : la fin
  de la dictée transcrit tout ce qui reste.
- Un enregistrement dont la transcription échoue est gardé (`kept`) : le bouton propose alors de
  le transcrire à nouveau ou de le jeter.
- L'interface n'attend jamais : micro, liste des appareils et serveur passent par des fils.
- L'onglet Voix s'applique aussitôt : il ne fait pas partie du brouillon des réglages. Le micro
  choisi est une préférence locale (`voice.device`).
- Tests : `ui_voice` (micro simulé, aucun appareil ouvert, aucun son). Chaque scénario vérifie
  que le micro est relâché.

## Tenue sur un écran chargé

- Les longues listes ne dessinent que ce qui est près de la zone visible : le fil d'une
  discussion (`chat/src/messages.rs`) et la transcription d'Hector Code
  (`code-transcript/src/transcript.rs`), tous deux par `core/src/heights.rs` (`Heights`).
  - Un message loin de l'écran (plus d'une hauteur de vue au-dessus ou au-dessous) garde
    sa place d'après sa dernière hauteur, et n'est pas dessiné.
  - Sa hauteur est gardée avec une empreinte de ce qui la fixe : contenu, état, largeur,
    thème.
  - Il reste enregistré dans `Arrivals` : revenu à l'écran, il n'entre pas comme un
    nouveau message.
  - **Ouverture d'un long fil** : seuls les derniers messages sont mesurés tout de suite ; les
    autres ont une hauteur estimée (`guess_text`), puis sont mesurés par tranches de 4 ms par
    image, sans que rien ne bouge à l'écran. Même chose quand la fenêtre change de largeur.
    Sans cela, 240 messages bloquaient l'écran près d'une demi-seconde.
  - Sans ce saut, une discussion de 240 messages coûtait 28 ms par image ; avec lui, moins
    de 1 ms.
- Les lignes des deux barres latérales loin de la vue gardent leur place sans être dessinées
  (`may_cull`), sauf celle qui a le focus ou qu'on renomme.
- **Mémoire** :
  - La coloration du code (`core/src/highlight.rs`) garde au plus 3 Mo de résultats. Ses
    grammaires se chargent sur un fil à part, au premier bloc d'un langage (le bloc paraît
    d'abord sans couleurs), et sont oubliées après 90 s sans coloration. Un bloc qui s'écrit
    reprend à sa dernière ligne complète.
  - Les polices de Windows sont lues par projection en mémoire (`fonts::install_reader`,
    `platform::map_file`) : elles ne comptent pas dans la mémoire de l'application.
  - Une fenêtre OpenGL vide coûte déjà plus de 100 Mo au pilote NVIDIA, et wgpu trois fois
    plus : gardez OpenGL (`eframe` + `glow`).
- Quand l'arbre d'accessibilité est construit (lecteur d'écran, client d'UI Automation,
  tests), rien n'est sauté (`widgets::may_cull`). On parcourt alors toute la liste sans
  faire défiler, et les tests trouvent un élément loin de l'écran par son libellé.
- `tests/ui_perf.rs` (scénario `demo+stress`) mesure le temps des images :
  - **écrans mesurés** : longue discussion, réponse qui s'écrit, longue session, barres
    latérales de 300 discussions et 80 sessions, réglages ;
  - **au repos** : il vérifie que plus aucune image n'est demandée ;
  - **sans lecteur d'écran** : il saute les éléments lointains comme l'application
    (`widgets::cull_despite_accessibility`) ;
  - **budget** : 20 ms au 95e centile, vérifié en release seulement :
    `cargo test --release --target-dir target/perf -p hectorllm --test ui_perf -- --nocapture`.

## Mises à jour (`core/src/update.rs`, `core/src/update_card.rs`, `app/src/update.rs`)

- Le serveur fait le travail réseau (`/api/update`, `server/utils/update.js`) : le client
  n'a pas de TLS.
  - Il lit la dernière version publiée sur GitHub.
  - Il télécharge `HectorLLM-<version>-windows-x64.zip`, vérifie son `.sha256` et le
    décompresse dans `<données>/updates/<version>/HectorLLM`.
  - Son état dit aussi ce qui travaille (`activity` : sessions, réponses, commandes, et
    `servers`, les noms des serveurs d'aperçu lancés par `PreviewStart`).
- `Shared::update` (`UpdateStore`) garde l'état et mène le parcours. **Un seul clic,
  « Installer »**, va du téléchargement au redémarrage. `stage()` donne l'étape à dessiner :
  - `Waiting` : rien n'est interrompu. On attend la fin de ce qui travaille, l'arrêt des
    serveurs d'aperçu (la carte les nomme) et l'envoi d'un message commencé (`set_unsent`,
    dit à chaque image par le mode affiché) ;
  - `Countdown` : 5 secondes, reprises à zéro par une frappe. Pas de compte à rebours si
    tout était déjà téléchargé au moment du clic ;
  - l'état du serveur doit dater de moins de 2 secondes pour redémarrer ;
  - `take_plan()` rend le `Plan` une seule fois, à la coquille (`Updates::run`).
- Deux affichages des mêmes étapes : la carte au bas des barres latérales
  (`update_card::show`, sa hauteur est réservée par `update_card::reserved`) et l'onglet
  « Mises à jour » des réglages (`settings/src/update_tab.rs`).
- Recherche automatique :
  - seulement quand l'application lance son serveur (`ServerSource::Launch`, donc jamais
    dans les tests) ;
  - à l'ouverture puis au plus une fois toutes les 12 heures ; une version trouvée et pas
    installée (préférence `update.pending`) est proposée de nouveau à chaque ouverture ;
  - désactivable : préférence locale `update.auto`.
- Où elle s'installe (`update::install()`) :
  - `Install::Packaged` : dossier de l'exécutable avec `node.exe` et `server\`, remplacé sur
    place ;
  - `Install::Source` : copie compilée depuis les sources, **jamais remplacée**. La version
    publiée va dans `release\HectorLLM` du dépôt, et c'est elle qui s'ouvre. Si elle y est
    déjà (`Stage::Open`), rien n'est téléchargé.
- Remplacement (`app/src/update.rs`) :
  - le plan est vérifié application ouverte (téléchargement complet, dossier où l'on peut
    écrire, et qui ne contient rien d'autre qu'HectorLLM) ;
  - la coquille copie son exécutable dans le dossier temporaire, le lance en mode
    `--apply-update <version décompressée> <installation> <pid> [exécutable à rouvrir en
    cas d'échec]`, puis se ferme ;
  - ce processus sans fenêtre attend la fin de l'application, range l'ancienne version dans
    `.previous\`, pose la nouvelle et ouvre HectorLLM. En cas d'échec, l'ancienne version
    revient ;
  - un téléchargement est déplacé (immédiat), une version préparée ailleurs est copiée ;
  - l'application rouverte dit le résultat (`--update-result ok` ou la raison) ;
  - journal : `%TEMP%\hectorllm-update.log`.
- Tests : par défaut, une application branchée sur un serveur de test n'a nulle part où
  installer, et son installation est coupée. `tests/ui_update.rs` donne un dossier jetable
  (`set_place`) et relève les plans (`HectorApp::set_installer`). **Ne branchez jamais le vrai
  `update::launch` dans un test** : il lancerait un remplacement.
- Le serveur de test ne parle jamais au vrai GitHub : il fixe `HECTOR_UPDATE_API` sur sa
  fausse API, et `seeds/update.js` (scénario `demo+update`) publie une version 9.9.0 avec une
  vraie petite archive.

## egui 0.37 : pièges connus

- `Id::new` et `ui.id()` sont dépréciés : `Id::unique(source)` (source `Hash + Debug`),
  `ui.make_persistent_id(salt)`, `ui.scope_id()`, `ui.next_auto_id()`.
- `eframe::App::ui(&mut self, ui: &mut Ui, frame)` (et non `update`) ;
  `on_exit(&mut self, gl: Option<&glow::Context>)`.
- Panneaux : `egui::Panel::left(id).exact_size(w).frame(f).show(ui, |ui| …)`,
  `egui::CentralPanel::no_frame().frame(f).show(ui, …)` ; dans un sous-`Ui`, `show_inside`.
- Mise en page de texte : `ui.fonts_mut(|f| f.layout_job(job))` ; `galley.cursor_from_pos(v).index.0`.
- `TextEdit::frame(Frame)` prend un cadre (pas un booléen), `.id(Id)` pour fixer l'identifiant.
- Menus : `egui::Popup::menu(&resp).show(|ui| …)` et `ui.close()` dans un élément.
  Fenêtres modales : `widgets::Dialog` (en-tête, corps défilant, pied, Échap).
- Écran : `ctx.content_rect()`. Animations : `ctx.animate_bool_with_time(id, v, t)`.
- Greffons : `Context::default` enregistre `CallbackPlugin` **avant** les greffons
  internes, donc un rappel `ctx.on_end_pass` tourne AVANT eux et ne voit pas ce qu'ils
  mettent dans la sortie (la sélection de texte, par exemple). Pour lire la sortie d'une
  image entière, passez par un greffon à vous et `Plugin::output_hook` (voir `quote.rs`).
- Un clic se joue sur deux images (appui, relâchement) : un bouton qui disparaît à
  l'appui n'est jamais cliqué. La sélection de texte, elle, s'efface dès l'appui.
- La sélection des libellés n'est annoncée (`TextSelectionSettled`) que si l'appui qui la
  commence change la sélection en place : après un simple clic dans un texte (sélection
  vide), egui n'annonçait plus aucun surlignage du même calque. `quote.rs` efface la
  sélection d'egui à chaque appui principal sans Maj, avant qu'egui ne le voie. Et
  l'application ne redessine qu'à l'événement suivant : un clic droit fait sans bouger
  la souris suit le relâchement sans image entre les deux (les tests qui cliquent
  « aussitôt » ne jouent pas d'image entre les deux, `support::select_then_right_click`).
- Une `Area` (donc une `Modal`) borne son contenu à **sa taille de l'image précédente** :
  un corps qui doit grandir passe par un sous-`Ui` à `max_rect` explicite (c'est ce que fait
  `DialogUi::body`), ou reçoit sa place avec `ui.set_max_height`. Les menus « @ » et « / » passent
  tous par `widgets::suggestions`, qui s'en charge et se place au-dessus de la saisie. Le thème
  impose 30 px aux widgets interactifs : un `TextEdit` encadré remet `interact_size.y` à 0 (fait
  dans `widgets::Input`), sinon son texte colle en haut.
- L'étiquette d'un champ et le champ portent le même libellé : dans un test, visez le champ
  par son rôle (`get_by_role_and_label(Role::TextInput, …)`, `PasswordInput` pour un secret).

## Windows : pièges connus

- `app/assets/hectorllm.manifest` (intégré par `app/build.rs`) déclare les **contrôles
  communs v6** : `rfd` appelle `TaskDialogIndirect`, absent de comctl32 v5 ; sans ce
  manifeste, Windows refuse de lancer l'exécutable (0xC0000139). Les tests ne le voient
  pas (leurs binaires n'utilisent pas cette fonction) : après tout changement du binaire,
  lancez le vrai `HectorLLM.exe` (avec `HECTOR_PORT`, `HECTOR_DATA_DIR` et
  `HECTOR_CLIENT_PREFS` jetables).
- Le serveur lancé par le client vit dans un job Windows `KILL_ON_JOB_CLOSE` : tuer le
  client (même de force) arrête le serveur et les commandes d'Hector Code.
- En cas de doute, lisez la source : `~/.cargo/registry/src/index.crates.io-*/egui-0.37.0/`.
- Un test qui a besoin d'une fenêtre du bureau en ouvre une à lui (formulaire WinForms
  placé hors de l'écran, voir `tests/desktop_windows.rs`), jamais une application de
  l'utilisateur : le Bloc-notes de Windows 11, par exemple, ouvre le fichier comme un
  onglet de plus dans la fenêtre de l'utilisateur. Un essai du vrai `HectorLLM.exe` place sa
  fenêtre hors de l'écran sans prendre le focus : `HECTOR_WINDOW_POS=-3200,60`.
- WebView2 (`wry`) : la création d'une vue fait tourner une boucle de messages imbriquée
  (les rappels des autres vues peuvent s'exécuter pendant ce temps : ils n'empilent que des
  événements, sans emprunt gardé). Une vue créée juste après une demande de nouvelle
  fenêtre refusée ne s'achève jamais : elle est créée 500 ms plus tard. Les dialogues
  JavaScript (alert, confirm) restent natifs dans la vue tant que le serveur ne les accepte
  pas (il ne le fait que pendant une action du modèle).

## Vérifier

- `cargo check -p <crate>` pour itérer ; `cargo test -p <crate>` pour la logique (réducteurs,
  analyse, formats : testez-les comme des fonctions pures).
- **Une suite d'interface à la fois, avec `--test`.** `cargo test -p hectorllm` (sans `--test`)
  et `cargo test --workspace` compilent aussi le binaire en profil test, ce que `webview2_com`
  (staticlib) ne permet pas : la compilation échoue (« found staticlib … instead of rlib »)
  et laisse des artefacts incomplets. Si une compilation suivante se plaint d'un « crate …
  required to be available in rlib format », `cargo clean -p hectorllm` (le binaire
  `target/release` de l'application en cours d'exécution empêche un `cargo clean` complet).
- Tests d'interface : `app/tests/ui_<domaine>.rs` avec `mod support;` (vrai serveur sur des
  données jetables + application rendue hors écran). Lancez-les avec
  `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_<domaine>` puis **regardez les
  PNG** : un défaut de mise en page ne fait échouer aucune assertion. Terminez chaque test par
  `assert_no_panic(&h)`.
- **Thème des tests** : `support::harness` dessine en clair, ou en sombre avec
  `HECTOR_TEST_THEME=dark` (toute la suite rejouée en sombre : regardez aussi ces PNG) ;
  `support::harness_in(&server, size, egui::Theme::Dark)` et, pour la transcription,
  `builder_in` / `scene_in` / `card_in` fixent un thème. egui_kittest applique son propre thème
  (sombre par défaut) après la création : passez toujours le thème voulu (`with_theme`),
  comme le fait `support`. Le thème étant global, un test qui dessine tient `gpu()`.
- Relevé de la sélection : `tests/ui_quote.rs` monte deux libellés sans serveur ni
  application (`Harness::build_ui`) et glisse le pointeur image par image ; c'est là que
  se teste `hector_core::quote`, le socle du bouton et du menu du clic droit « Joindre
  comme contexte » (polices de l'application installées : le menu les utilise).
- Images du README : `tests/ui_screenshots.rs` (scénario `fresh+screenshots`,
  `fixtures/seeds/screenshots.js` : données inventées, dossiers montrés sous `C:\Projets`)
  écrit `docs/images/*.png`. Il est ignoré par défaut : `cargo test -p hectorllm --test
  ui_screenshots -- --ignored` après un changement visible du Chat, d'Hector Code ou du
  panneau Git, puis regardez les images avant de les publier.
- Panneau Git : `tests/ui_git.rs` (scénario `demo+code+git`, `fixtures/seeds/git.js`) agit sur
  de vrais dépôts jetables et leur dépôt distant local, sans la configuration git de la machine.
- Saisie vocale : `tests/ui_voice.rs` (scénario `demo+speech`, `fixtures/seeds/speech.js` : faux
  `/api/speech` devant le vrai, piloté par `/fixture/speech`) avec un micro simulé.
- Exécution de code du chat : `tests/ui_run_code.rs` (scénario `demo+runcode`). Le faux modèle
  appelle `run_code`, que le vrai serveur exécute dans son bac à sable.
- Navigateur intégré : `tests/ui_browser.rs` dessine le panneau sans vue native
  (`Browser::simulated` : vues simulées, protocole hôte réel ; `Browser::new` avec
  `NoWindow` : état indisponible) contre le scénario `demo+browser`, dont le complément
  (`fixtures/seeds/browser.js`) sert un petit site sur un second port et des routes
  `/fixture/browser/*` qui pilotent le vrai gestionnaire du serveur (événements bruts vers
  l'hôte, ouverture d'onglet, évaluation CDP, exécution directe d'un outil Browser*).
- Terminal intégré : `tests/ui_terminal.rs` dessine le panneau SIMULÉ
  (`TerminalPanel::simulated` : événements injectés par `inject`, saisie et commandes
  relevées par `sent_to` / `commands` / `published_views`, sans serveur) pour la grille, le
  clavier, la souris, les états ; mesure le temps de dessin d'une grille 120×40 pleine de
  couleurs ; puis l'application complète contre le VRAI serveur de test (scénario `demo` :
  vrai shell node-pty, `echo` tapé dans la vue et relu dans la grille ; ignoré avec un
  message si le serveur n'a pas la route) ; et les blocs Terminal* de la transcription. Les
  émulateurs se lisent par `screen_text` / `all_text` / `grid_size`. Un test qui ouvre un
  vrai shell le ferme avant de finir.
- Le serveur de test (`app/tests/fixtures/server.js`) a deux scénarios (`fresh`, `demo`) et un
  faux fournisseur compatible OpenAI (`/fake/v1`, flux mot à mot ; « lent » dans le message
  ralentit le flux, « riche »/« markdown » renvoie du Markdown complet, « réfléchis » ajoute du
  raisonnement). Pour vos données ou réponses propres, créez `fixtures/seeds/<domaine>.js`
  (`module.exports = (ctx) => { … }`) et lancez le scénario `demo+<domaine>` : ses routes
  passent avant le faux fournisseur par défaut.
- Le serveur de test prend `CARGO_TARGET_TMPDIR/ui_<tag>_<pid>` comme dossier de données
  et le vide au démarrage : ne donnez pas ce nom aux dossiers de travail de vos tests.
- Les tests GPU sont sérialisés par `support::gpu()`. Ne touchez jamais `~/.hectorllm` (données
  réelles de l'utilisateur) : les tests utilisent `CARGO_TARGET_TMPDIR`.
- Le GPU est partagé avec l'utilisateur : **ne chargez aucun modèle** dans LM Studio ou Ollama.
