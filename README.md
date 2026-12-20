# HectorLLM

Interface de chat **desktop** pour vos **LLM locaux** : un **client natif Rust
(egui)** au-dessus d'un **serveur local Node/Express** (architecture inspirée
d'AnythingLLM et de l'esprit local-first de **Claude Desktop**), avec **Hector
Code**, un agent de programmation à la Claude Code qui travaille dans vos dossiers.
Fonctionne avec **Ollama**, **LM Studio** et **llama.cpp** (et tout serveur compatible OpenAI) ;
les API cloud (**Claude**, **GPT**, **Gemini**) sont optionnelles, et votre
**abonnement Claude** s'utilise dans Hector Code via le Claude Code officiel.
Conversations et mémoire restent locales. Les outils web et les fournisseurs cloud
sont optionnels : lorsqu'ils sont utilisés, leurs requêtes quittent la machine.

![stack](https://img.shields.io/badge/Rust-egui_0.37-B7410E) ![stack](https://img.shields.io/badge/Express-4-000000) ![stack](https://img.shields.io/badge/SQLite-better--sqlite3-003B57)

## Architecture

```
client/ (Rust + egui, HectorLLM.exe)  ──REST + SSE──▶  server/ (Express + SQLite)  ──▶  LLM local
        └── lance « node server/index.js » (job Windows) ou se branche sur :3001
```

- **`client/`** — application native (workspace Cargo, egui 0.37) : un crate par
  domaine (`core`, `chat`, `settings`, `code-model`, `code-transcript`, `code`, `gateway`, `app`).
  Elle démarre le serveur sans console et l'arrête avec elle, ou se branche sur un
  serveur déjà lancé (développement). Conventions et tests : **[client/AGENTS.md](client/AGENTS.md)**.
- **`server/`** — Express : providers en **classes**, persistance **SQLite**,
  endpoints REST/SSE. Lançable seul (`node server/index.js`).

## Démarrage rapide

Prérequis : **Node.js 22+** et **Rust** (toolchain MSVC sous Windows).

```bash
# 1. Installer les dépendances du serveur (monorepo npm workspaces)
npm install

# 2. Lancer un serveur LLM local, par exemple :
#    Ollama    -> ollama serve   (puis: ollama pull llama3.2)
#    LM Studio -> onglet "Local Server" > Start   (http://127.0.0.1:1234)

# 3. Développement : serveur en mode --watch + client natif
npm run dev
#    ou seulement le client (il démarre lui-même le serveur) :
npm start
```

Au premier lancement, un assistant configure le premier **fournisseur** et le
**modèle**. Tout se règle ensuite dans ⚙ **Réglages** (zone utilisateur, en bas
de la barre latérale).

## Build / distribution

```bash
npm run build     # client en mode release (client/target/release/HectorLLM.exe)
npm run package   # release\HectorLLM\ : HectorLLM.exe + node.exe + server\ (dépendances de production)
npm test          # tests du serveur puis du client (unitaires + interface hors écran)
```

Les données restent dans `~/.hectorllm` (ou `HECTOR_DATA_DIR`). Les préférences
de l'interface (mode Chat/Code, taille de la fenêtre…) sont dans
`%APPDATA%\HectorLLM\client.json`. Variables utiles : `HECTOR_PORT` (port du
serveur, 3001 par défaut), `HECTOR_NODE` et `HECTOR_SERVER_DIR` (emplacements
imposés de Node et du serveur).

### Installer et mettre à jour

Les versions sont publiées sur GitHub, dans
[Releases](https://github.com/SerenityG4K/HectorLLM/releases).

- **Installer :** décompressez `HectorLLM-<version>-windows-x64.zip` où vous voulez, puis
  lancez `HectorLLM\HectorLLM.exe`. Node.js est fourni avec l'archive.
- **Mettre à jour :** passez par **Réglages › Mises à jour**. HectorLLM demande à GitHub sa
  dernière version, au démarrage et au plus une fois toutes les 12 heures. Seule cette
  question part ; la recherche se désactive dans le même onglet.
  - Une mise à jour se télécharge, puis son empreinte SHA-256 est vérifiée.
  - « Redémarrer et mettre à jour » ferme l'application, remplace ses fichiers et la
    relance.
  - L'ancienne version reste dans `HectorLLM\.previous\`. Si le remplacement échoue, elle
    est remise en place et relancée.
  - Vos données (`~/.hectorllm`) ne sont jamais touchées.
- **Copie compilée depuis les sources :** elle est seulement prévenue d'une nouvelle
  version. Elle se met à jour par le dépôt.

### Publier une version

1. Mettez la même version dans `client/Cargo.toml`, `package.json` et
   `server/package.json`.
2. Validez vos changements.
3. Lancez :

   ```powershell
   powershell -ExecutionPolicy Bypass -File client\scripts\release.ps1
   ```

Le script :
- construit le paquet (dans `client\target\package`, sans toucher à l'application en cours) ;
- crée l'étiquette `v<version>` ;
- publie la version GitHub avec l'archive et son empreinte (`.sha256`), en passant par `gh`.

## Fonctionnalités

- 💬 Chat en **streaming SSE** token par token, avec bouton **Stop**.
- 🔌 **Multi-providers locaux** (Ollama, LM Studio, llama.cpp) — providers en classes, extensible.
- 🗂️ Conversations multiples, persistées en **SQLite** côté serveur.
- 🎨 Rendu **Markdown** + coloration syntaxique.
- ⚡ **Discussions en parallèle** : chaque discussion répond pour son compte, et la
  barre latérale signale celles qui travaillent. Pendant une réponse, un nouveau
  message prend la **file d'attente** de sa discussion et part à la fin du tour —
  ou tout de suite avec « Envoyer maintenant ». Dans une session Hector Code, le
  même bouton glisse le message **dans** le tour en cours : Hector le reçoit à son
  prochain appel, sans attendre la fin de sa réponse.
- ↩️ **Répondre à une partie d'un message** (chat et Hector Code) : sélectionnez un
  passage, puis faites un clic droit dessus et choisissez « Joindre comme contexte »
  (le même bouton apparaît aussi dans les actions du message ; le menu propose aussi
  « Copier »). L'extrait se joint comme contexte, en carte au-dessus de la zone de
  saisie (la croix le retire, plusieurs extraits peuvent se joindre). Il part avec votre question, que le
  modèle lit comme une réponse à ce passage, et la bulle le remontre en carte. Dans
  Hector Code, une commande « / », « ! » ou « # » part seule : l'extrait attend la
  demande suivante.
- 🔒 Renderer sandboxé ; tout le trafic LLM passe par le serveur local.
- 🛠️ Outils exécutables par le modèle : recherche web, lecture de pages,
  lecture/recherche mémoire, ajout, correction et suppression de souvenirs.
  Chaque appel apparaît dans le chat, avec son résultat ou son erreur.
- 🧑‍💻 **Hector Code** : agent de programmation dans vos dossiers (lecture,
  modification, shell, recherche, web, tâches, sous-agents), modes de permission,
  retour en arrière, avec le modèle de votre choix ou votre abonnement Claude.
- ☁️ **Fournisseurs cloud** optionnels : API Anthropic (Claude), OpenAI (GPT),
  Google Gemini, avec clés stockées localement et jamais renvoyées à l'interface.
- 🎛️ **Aucune intervention sur l'inférence** par défaut : HectorLLM n'impose ni
  température ni longueur de réponse ; le serveur du modèle décide.

## Hector Code

Basculez sur **Code** (en haut de la barre latérale), puis **Nouvelle session** :
choisissez un dossier et un **moteur**. Pour une question, un essai ou un script jetable,
**Sans dossier** (dans la même boîte, ou « Session sans dossier » sur l'accueil) crée une
session qui travaille dans un espace vide à elle seule, rangé dans les données
d'HectorLLM et effacé avec elle ; ces sessions se regroupent sous « Sans dossier ».
La barre latérale range les sessions par
dossier ; au survol, la corbeille d'une session la supprime, celle d'un dossier (ou la
touche Suppr sur son en-tête) supprime le dossier de la liste avec toutes ses sessions,
après confirmation sur place. Les fichiers du dossier ne sont jamais touchés. Une
pastille donne l'état de chaque session : grise quand elle travaille, orange quand elle
attend votre réponse (autorisation, question, plan), bleue quand elle a fini pendant que
vous étiez ailleurs (elle s'efface quand vous l'ouvrez) ; un dossier replié montre l'état
le plus pressant de ses sessions.

- **Hector** : le modèle choisi dans vos fournisseurs (local ou cloud) avec les
  outils d'Hector Code, recréés d'après Claude Code :
  - fichiers et code : `Read`, `Write`, `Edit` (une modification, ou plusieurs du même
    fichier avec `edits`), `NotebookEdit`, `Grep`, `LSP` (si un serveur de langage est
    installé). Pour lister un dossier ou trouver des fichiers par leur nom, le modèle
    écrit lui-même sa commande dans le shell (`ls`, `find`, `Get-ChildItem`) : `LS` et
    `Glob` ont été retirés, et `MultiEdit` est devenu un alias d'`Edit`. `Read` lit aussi
    les images et les PDF comme un lecteur : le texte et l'image de chaque page
    (`pages: "1-5"`, 20 pages au plus par appel ; obligatoire au-delà de 10 pages),
    avec les pages blanches signalées. Les images de pages sont limitées à environ
    30 % du contexte du modèle ;
  - navigateur intégré (bouton globe de l'en-tête, ou Edge sans fenêtre quand la
    fenêtre est fermée) : `BrowserNavigate`, `BrowserReadPage`, `BrowserFind`,
    `BrowserAction` (clics, saisie, captures), `BrowserFormInput`, `BrowserPageText`,
    `BrowserJavascript`, `BrowserConsole`, `BrowserNetwork`, `BrowserResize`,
    `BrowserTabs`, `BrowserBatch`, et `PreviewStart`/`PreviewStop`/`PreviewList`/
    `PreviewLogs` pour le serveur de développement du projet. Hector s'en sert pour
    vérifier visuellement une interface et pour les pages construites en JavaScript
    (WebFetch et `curl` l'y renvoient quand une page arrive vide ou en page
    d'attente) ;
  - commandes : `Bash`, `PowerShell` (Windows), `Monitor`, et pour les tâches en
    arrière-plan `TaskOutput` / `TaskStop` : quand une tâche de fond se termine,
    Hector est prévenu, et une session inactive se réveille d'elle-même ;
  - terminal intégré, surtout pour les TUI et programmes interactifs (voir
    « Terminal intégré » plus bas) : `TerminalRun` (lance un programme que vous voyez :
    menu, invite, vim, htop, REPL, serveur de dev), `TerminalTabs` (le pilote au clavier :
    flèches, Entrée, Tab, Échap, Ctrl+C… ; liste, ouvre, interrompt, ferme les onglets)
    et `TerminalRead` (lit l'écran d'un programme ou ce que vous avez lancé) ;
  - contrôle de l'ordinateur, Windows (voir « Contrôle de l'ordinateur » plus bas) :
    `ComputerAccess` (demande l'accès à des applis), `ComputerApps` (fenêtres, applis,
    ouverture, premier plan, écrans), `ComputerReadScreen` (arbre d'accessibilité d'une
    fenêtre, avec des références) et `ComputerAction` (captures, clics, saisie, touches,
    défilement, presse-papiers) ;
  - organisation : `TodoWrite` ou `TaskCreate`/`TaskGet`/`TaskList`/`TaskUpdate`,
    `AskUserQuestion`, `EnterPlanMode`, `ExitPlanMode`, `CronCreate`/`CronList`/
    `CronDelete` et `/loop` (tâches planifiées), `EnterWorktree`/`ExitWorktree` ;
  - agents : `Agent` (sous-agents Explore, Plan, généraliste et les vôtres dans
    `.hector/agents/`, au premier plan ou en arrière-plan), `SendMessage`,
    `ListAgents`, `Workflow` ;
  - et aussi `WebSearch`, `WebFetch`, `Skill` (skills `.hector/skills/<nom>/SKILL.md`,
    compatibles `.claude/skills`), `ToolSearch`, `PushNotification`, `SendUserFile`,
    `ReportFindings`, `REPL` (désactivé par défaut) et les outils des serveurs MCP
    (`Réglages › Hector Code`, `.mcp.json` du projet après votre accord, et vos
    connecteurs : voir « Connecteurs »). Hector peut aussi ajouter, modifier, retirer,
    activer ou tester lui-même un serveur MCP (`McpConfig`) : chaque changement vous
    est demandé, et les outils du serveur servent dans le même tour.
- **Claude Code · abonnement** : votre **Claude Code officiel** (installé sur la
  machine), avec votre abonnement Claude Pro/Max. HectorLLM le lance en arrière-plan
  dans le dossier de la session et affiche son travail dans la même interface
  (transcription, demandes de permission, questions, plan, tâches, retour arrière).
  HectorLLM ne lit, ne stocke ni ne transmet vos identifiants : la connexion se fait
  dans Claude Code lui-même (bouton **Se connecter**, qui ouvre `claude auth login`
  dans un terminal). Prérequis : [Claude Code installé](https://code.claude.com/docs/en/setup).

Dans les deux cas :

- **Modes de permission** (sélecteur de l'en-tête, `Maj+Tab`, `/mode`) :
  *Normal* (demande avant modifications et commandes non sûres), *Auto*,
  *Plan* (lecture seule, puis plan à approuver), *Sans permissions*
  (tout sauf vos règles de refus). Un changement pendant un tour s'applique
  aussitôt, y compris à une demande affichée.
- **Mode Auto** (comme le mode auto de Claude Code) : les modifications du projet
  passent d'office ; toute autre action qui vous serait demandée est jugée par un
  classifieur (Réglages › Hector Code › *Modèle du mode Auto*, par défaut le modèle
  de la session), qui l'autorise ou la bloque avec une raison. Une action bloquée
  n'est pas coupée : elle vous est demandée comme en mode Normal, avec la raison du
  blocage. Seuls un agent en arrière-plan et un tour envoyé par un orchestrateur,
  où personne ne peut répondre, voient l'action refusée ; le modèle reçoit alors la
  raison. *Vérification des verdicts* : un second modèle, de préférence spécialisé
  dans les décisions, relit chaque verdict et rend le sien ; l'action ne s'exécute
  sans vous que si les deux l'autorisent, sinon elle vous est demandée avec leurs
  raisons. *Aucune vérification* (par défaut) : le verdict du classifieur s'applique
  seul.
- **Règles** « toujours autoriser » par session ou par projet, règles de refus
  globales (Réglages › Hector Code).
- **Mémoire du projet** : `HECTOR.md` (ou `CLAUDE.md` pour le moteur Claude Code) ;
  `#note` l'enrichit, `/init` la crée.
- **Commandes** : `/help`, `/init`, `/review`, `/compact`, `/model`, `/mode`,
  `/rewind`, `/add-dir`, `/export`… et vos commandes de `.hector/commands/`.
- **Questions à côté** : `/btw <question>` (ou le bouton de l'en-tête) pose une question
  sur la session, même pendant un tour, sans l'interrompre ni l'ajouter à la conversation ;
  le modèle voit toute la session mais n'a aucun outil. Les réponses s'affichent dans un
  panneau à droite, où l'on peut enchaîner les questions (les 20 dernières sont gardées).
  Avec le moteur Claude Code, les commandes inconnues d'Hector (les vôtres et
  celles de Claude Code) lui sont transmises telles quelles.
- `!commande` s'exécute directement dans le shell du projet ; `@` mentionne un
  fichier, un dossier, une session, une conversation, une application ou une fenêtre
  (voir « Mentions « @ » » plus bas).
- **Retour en arrière** (`Échap Échap` ou `/rewind`) : code et/ou conversation.
- **Hooks** façon Claude Code (Réglages › Hector Code).

### Terminal intégré

Bouton **Terminal** de l'en-tête d'une session (ou `Ctrl+²` sur un clavier AZERTY,
`` Ctrl+` `` en QWERTY : la touche sous Échap ; `Ctrl+Maj+²` ouvre un onglet) : un
panneau en bas de la zone de travail, avec des onglets de shell ouverts dans le
dossier de la session.

- **Shells** : PowerShell 7 s'il est installé, sinon Windows PowerShell (par défaut,
  avec votre profil), Invite de commandes, Git Bash (menu ▾ à côté de « + »).
  Le shell par défaut se choisit dans Réglages › Hector Code, qui peut aussi
  désactiver le terminal.
- **Dans la vue** : toutes les touches vont au shell (Tab, flèches, Échap) ;
  `Ctrl+C` copie s'il y a une sélection, sinon interrompt ; `Ctrl+V` colle ;
  `Maj+PageHaut/PageBas` et la molette parcourent l'historique ; clic droit pour
  copier, coller, tout sélectionner ou effacer. Couleurs, programmes plein écran et
  souris des programmes (vim, htop…) sont pris en charge.
- **Les shells tournent dans le serveur**, sur la même machine que les outils
  `Bash`/`PowerShell` d'Hector : ils survivent à une reconnexion de la fenêtre et
  s'arrêtent avec le serveur. Fermer un onglet arrête aussi ce qu'il a lancé.
- **Avec Hector**, le terminal sert surtout aux **TUI et programmes interactifs** :
  il lance dans un onglet à lui un menu ou une invite (`npm create vite`,
  `git add -p`), un programme plein écran (vim, htop, lazygit) ou un REPL, puis le
  pilote au clavier : flèches, Entrée, Tab, Maj+Tab, Échap, Retour arrière, Suppr,
  Page préc./suiv., F1–F12, Ctrl+lettre, Alt+lettre, et du texte. Il lit l'écran
  après chaque série de touches : curseur et élément surligné (le choix d'un menu,
  la ligne sélectionnée). Le panneau s'ouvre sur l'onglet, et la transcription montre
  les touches envoyées (« ↓ ×2 · Entrée ») et l'écran obtenu. Pour une commande dont
  seul le résultat compte, il garde `Bash`/`PowerShell`.
- Il lit aussi ce que vous avez lancé (« regarde l'erreur dans mon terminal »). Il
  n'écrit dans un de vos onglets que si vous le lui désignez. Ses commandes passent
  par les mêmes autorisations que `Bash`/`PowerShell` ; ses touches passent sans
  demande dans un programme qu'il a lancé lui-même, sauf une ligne validée par
  Entrée dans un shell ou un interpréteur (python, node, ssh…), et avec demande
  dans un de vos onglets. Un bloc « Voir dans le terminal » de la transcription
  ramène à l'onglet.
- Prérequis : le module `node-pty` (installé avec les dépendances du serveur, binaires
  précompilés pour Windows et macOS). Sans lui, le panneau explique que le terminal
  est indisponible.

### Contrôle de l'ordinateur

Sous Windows, dans l'application de bureau, Hector Code peut voir l'écran et piloter
les applis de bureau (Paint, la Calculatrice, l'Explorateur, un logiciel métier…) à la
souris et au clavier. Le web passe par le navigateur intégré, les commandes et les
fichiers par leurs propres outils.

- **Accès par appli, pour la session** : avant d'agir, Hector demande les applis dont
  il a besoin ; une carte les liste avec leur niveau. Les **navigateurs** sont en
  **lecture seule** (visibles, pas de clic ni de saisie) ; les **terminaux et
  éditeurs** (Windows Terminal, VS Code, JetBrains…) en **clic seulement** (clic
  gauche et défilement) ; les autres applis en **contrôle complet**. Le bureau, la
  barre des tâches et le menu Démarrer relèvent de l'Explorateur. HectorLLM lui-même
  n'est jamais pilotable. Chaque action vérifie l'appli au premier plan ou sous le
  pointeur ; un refus explique au modèle quoi faire à la place.
- **Lecture de l'écran** : Hector lit d'abord une fenêtre par l'accessibilité de
  Windows (UI Automation : boutons, champs, menus, avec leurs références), puis agit
  sur une référence (clic, valeur d'un champ) ou prend une capture et clique à des
  coordonnées. Les captures apparaissent en vignette dans la transcription.
- **Pastille** : pendant qu'il pilote, la fenêtre d'Hector se réduit en une pastille
  toujours au premier plan, invisible aux captures, qui affiche l'action en cours et
  s'écarte d'un clic qui la viserait. **Arrêter** (ou la touche **Échap** du clavier
  physique) interrompt le tour ; **Agrandir** rend la fenêtre, le tour continue.
- Réglages › Hector Code › « Contrôle de l'ordinateur » le désactive. En mode plan,
  seules les captures et la lecture sont permises. Ailleurs que sous Windows, ou
  sans la fenêtre d'Hector, les outils Computer* répondent qu'ils sont indisponibles.

## Mentions « @ »

Dans le chat comme dans Hector Code, `@` ouvre un menu pour désigner :

- un **fichier** ou un **dossier**, du projet ou n'importe où (`@C:\…`, `@~/…` ;
  `@"` permet les noms avec des espaces, `Tab` entre dans un dossier, `Entrée` le
  choisit) ;
- une **session Hector Code** ou une **conversation** : leurs derniers échanges sont
  joints au message ;
- une **application** du menu Démarrer : le modèle reçoit de quoi la lancer ;
- une **fenêtre ouverte** : elle est capturée au moment de l'envoi et jointe en image
  (la miniature apparaît dans le message ; une fenêtre réduite ne peut pas l'être).

Le message affiché garde le texte tapé ; le contenu des éléments mentionnés est
ajouté pour le modèle seulement. Dans Hector Code, un fichier du projet n'est pas
recopié : le modèle le lit lui-même. Dans le chat, les fichiers et dossiers sont
cherchés sur la machine de l'application : un fichier mentionné part avec le message
comme une pièce jointe (voir ci-dessous), un dossier est listé par l'application.

## Fichiers joints au chat

Le trombone, un glisser-déposer sur la fenêtre ou `Ctrl+V` (images) joignent des
fichiers au message. Ce que le chat sait lire :

| Famille | Formats |
| --- | --- |
| Texte et code | tout fichier texte (UTF-8, UTF-16, Windows-1252…) : code, Markdown, CSV, JSON, YAML, XML, journaux… |
| PDF | texte page par page ; un PDF scanné (sans texte) part en images de ses 8 premières pages |
| Word | `.docx` (titres, listes, tableaux, liens, notes, commentaires), `.doc` 97-2003, `.rtf` |
| Tableurs | `.xlsx`, `.xls` 97-2003, `.ods` : chaque feuille en CSV (dates et formules calculées, feuilles masquées signalées) |
| Présentations | `.pptx`, `.ppt` 97-2003, `.odp` : diapositives dans l'ordre, tableaux, notes de l'orateur |
| OpenDocument | `.odt`, `.ods`, `.odp`, `.odg` et leurs versions à plat (`.fodt`…) |
| Autres | e-mails `.eml` / `.msg`, livres `.epub`, carnets Jupyter `.ipynb`, pages HTML, liste d'une archive `.zip` |
| Images | PNG, JPEG, GIF, WebP, BMP (TIFF, AVIF… convertis) : pour un modèle de vision |

Audio, vidéo et formats inconnus sont joints sans contenu : le modèle sait seulement
leur nom et leur taille. Chaque fichier part au serveur dès qu'il est joint ; sa puce
dit ce qui en a été tiré (« PDF · 12 pages ») ou pourquoi il n'a pas pu l'être.
L'envoi attend que chaque fichier soit prêt. 100 Mo au plus par fichier, 20 pièces
jointes par message.

Le modèle reçoit le texte extrait avec le message (40 000 caractères par fichier,
100 000 par message). Au-delà, il lit la suite avec l'outil `view` quand les outils du
chat sont activés (Réglages › Outils, « Fichiers »), sinon il dit n'avoir vu que le
début. Les fichiers sont rangés dans la discussion (`uploads/`) : la bulle du message
les propose au téléchargement, un fork les emporte, supprimer la discussion les efface.

Le chat ne lit jamais le disque d'une machine : c'est l'application qui envoie les
octets du fichier, et le serveur ne reçoit jamais de chemin. Elle peut donc tourner sur
un autre ordinateur que le serveur.

## Fichiers joints dans Hector Code

Hector Code est un agent qui travaille sur cette machine : un fichier joint (trombone
« Joindre un fichier » ou glisser-déposer) **pointe sur son emplacement**, rien n'est
recopié.

- **Une image** s'affiche en miniature au-dessus de la saisie, et son chemin s'affiche
  au survol. Le modèle la voit en réduction (1568 px au plus) et reçoit le chemin du
  fichier d'origine, pour le copier, le déplacer ou le relire.
- **Un autre fichier** (PDF, archive, document…) devient une mention
  `@"C:\…\rapport.pdf"` au bout de la saisie. Le modèle ne reçoit que le chemin et lit
  le fichier avec `Read` s'il en a besoin. Un dossier déposé est mentionné avec sa liste.
- **Une image collée** (`Ctrl+V`) ou la capture d'une fenêtre mentionnée n'a pas de
  fichier. Le serveur l'enregistre dans `~/.hectorllm/code-attachments/<session>/` et
  en donne le chemin au modèle. Ce dossier est effacé avec la session.

## Connecteurs

Comme les connecteurs de Claude : reliez Hector à vos services (Notion, Linear,
GitHub, Atlassian, Sentry, Stripe…) ou à des serveurs MCP de cette machine, une fois,
dans **Réglages › Connecteurs**. Leurs outils servent dans le chat **et** dans
Hector Code, avec une seule connexion.

- **Ajouter en un clic** : un catalogue d'une trentaine de services officiels
  (adresses vérifiées sur la documentation des éditeurs). Un clic sur un service
  l'ajoute, ouvre sa page de connexion dans votre navigateur et, à votre retour, la
  fiche passe à « Connecté » et HectorLLM revient au premier plan (l'onglet du
  navigateur tente de se fermer seul). Ou un **connecteur personnalisé** : adresse d'un
  serveur MCP distant (Streamable HTTP, repli SSE automatique), ou commande d'un serveur
  MCP local (stdio, variables d'environnement).
- **Gmail, Google Drive, Google Agenda** : Google n'accepte que les applications
  déclarées (ni enregistrement automatique, ni client par adresse). La première fois,
  HectorLLM propose l'**accès Google** : le bouton « Ouvrir la configuration Google »
  mène à la configuration rapide de Google (une page : vous vous connectez, nommez
  l'accès, type « Application de bureau »), puis vous collez l'identifiant et le secret
  affichés. Cet accès sert ensuite à tous les services Google, en un clic. Il ne vaut que
  pour votre compte ; Google peut afficher « application non validée », normal pour un
  accès personnel. Un service qui liste ses outils sans compte mais exige un jeton pour
  les appeler (Gmail) reste « Connexion requise » tant que le compte n'est pas connecté.
- **Connecter un compte** : OAuth 2.1 selon la spécification MCP (découverte du
  serveur d'autorisation, enregistrement dynamique de HectorLLM comme application de
  bureau, PKCE). « Connecter » ouvre la page du service dans votre navigateur ; à votre
  retour, la fiche passe à « Connecté » d'elle-même. Les jetons restent sur cette
  machine (jamais renvoyés à l'interface) et sont rafraîchis sans vous. Un service qui
  n'accepte que les applications déclarées (Asana, HubSpot, Box…) demande un
  identifiant client : déclarez-y l'adresse de retour indiquée dans Modifier › Avancé
  (`http://localhost:3001/api/connectors/oauth/callback`). Un service à clé d'API
  (GitHub, Google Maps…) la prend dans un en-tête.
- **Autorisations** : chaque outil est « Toujours autoriser », « Demander à chaque
  fois » ou « Ne jamais autoriser ». Par défaut, les outils en lecture seule (déclarés
  comme tels par le serveur) s'exécutent seuls et les autres vous demandent votre
  accord. Dans le chat, la réponse se met en pause sur une carte **Autoriser une fois /
  Toujours autoriser / Refuser** avec les paramètres de l'appel ; une tâche planifiée
  ne peut pas demander, elle refuse donc ces outils. Dans Hector Code, « Toujours »
  s'exécute sans demande et « Demander » passe par les permissions habituelles (mode
  plan compris).
- **Disponibilité** : chaque connecteur sert au chat, à Hector Code ou aux deux ; le
  menu **Outils** du chat les allume et les éteint en un clic.
- Le modèle découvre leurs outils à la demande (`tool_search` dans le chat,
  `ToolSearch` dans Hector Code) : ils s'appellent `mcp__<connecteur>__<outil>`.
- **Appels longs** : un appel d'outil (génération de vidéo, rendu, compilation…) peut
  durer aussi longtemps qu'il le faut, même sans nouvelles du serveur. Seul « Arrêter »
  l'interrompt, ou une limite que vous fixez avec la variable d'environnement
  `MCP_TOOL_TIMEOUT` (en millisecondes, comme dans Claude Code ; par défaut ≈ 28 h).
  C'est aussi vrai pour les serveurs MCP d'Hector Code.

Les anciens serveurs MCP de l'onglet « Outils du chat » sont convertis en connecteurs
au premier démarrage (réservés au chat, écritures refusées si elles l'étaient).

## Mode orchestrateur (MCP)

Un agent extérieur (Claude Code, Codex…) peut piloter Hector Code : créer des
sessions, envoyer des messages au modèle, lire la transcription et les fichiers du
projet. Activez-le dans Réglages › Hector Code › **Mode orchestrateur** :
le client ouvre alors une passerelle MCP locale (`http://127.0.0.1:3002/mcp` par
défaut) qui relaie au serveur. Le bouton **Copier le prompt d'installation** donne
un texte à coller dans votre agent : il ajoute lui-même le serveur MCP « hector » et
vérifie la connexion. Pour un agent sans HTTP : `HectorLLM.exe --mcp-stdio`. Les
messages de l'orchestrateur s'affichent dans une bulle à part, à son nom.

**Un orchestrateur n'a pas vos pouvoirs.** Il pilote le modèle, il ne commande pas
votre machine :

- **pas de terminal intégré** dans les tours qu'il envoie, ni de saisie `!` (elle
  passerait sans aucun contrôle) : le serveur les refuse, quel que soit le mode de
  permission ;
- **des commandes jugées, les destructrices signalées** : le modèle lance ses
  commandes (`Bash`, `PowerShell`) pour construire, tester et vérifier son travail,
  selon le mode de permission ; en mode Auto, le classifieur juge celles qui
  demanderaient un accord, et vos règles d'autorisation de commandes ne l'en
  dispensent pas. Une commande destructrice (suppression de ce que la session n'a
  pas créé, `git reset --hard`, push forcé…) est signalée et refusée tout de suite :
  ni une règle, ni un hook, ni le classifieur ne la laissent passer, et le tour
  continue sans elle (le modèle vous la laisse dans son compte rendu, au lieu
  d'attendre une réponse que personne ne donnerait en votre absence). Les fichiers
  que la session a créés elle-même (scripts jetables, bases d'essai) restent
  supprimables. Si le classifieur ne rend pas de verdict, l'appel est refusé de la
  même façon ;
- **rien de programmé** : il ne peut pas créer de tâche planifiée ni de réveil (le
  tour déclenché plus tard ne serait plus le sien et retrouverait tous les droits) ;
- **mode plafonné au mode Auto** : il crée ses sessions en « Auto », ne peut pas
  les passer en « Sans permissions », et si *vous* avez mis la session en « Sans
  permissions », ses tours redescendent quand même à « Auto » ;
- **lui seul ne valide rien** : autoriser un appel, répondre à une question et
  approuver un plan restent à vous, dans la fenêtre. Il peut refuser (avec un
  commentaire pour le modèle) et interrompre, rien de plus ;
- **le modèle sait d'où vient la demande** : chaque message d'orchestrateur porte
  un rappel qui le dit, et le prompt système lui demande de ne faire aucune action
  destructrice ou difficile à défaire venue d'un orchestrateur : il vous la laisse
  et le dit dans son compte rendu ; un refus de l'orchestrateur lui est présenté
  comme tel, jamais comme le vôtre.

Chaque appel MCP attend au plus 55 s puis rend l'état du tour : Claude Code coupe
un appel d'outil MCP au bout de 60 s (« The operation timed out », réglage
`MCP_TOOL_TIMEOUT`). L'orchestrateur rappelle alors `wait_for_turn`.

Le serveur MCP n'écoute que sur la machine locale et refuse les requêtes dont
l'en-tête `Host` n'est pas local (anti « DNS rebinding »).

## Chat : tâches planifiées, outils, instructions

- **Tâches planifiées** (icône horloge de la barre latérale, ou demande au modèle) :
  un message envoyé une fois, toutes les heures, chaque jour, en semaine, chaque
  semaine, chaque mois ou selon une expression cron, dans une nouvelle conversation
  ou toujours la même. Les échéances manquées pendant que l'application était
  fermée sont rattrapées au démarrage.
- **Menu des outils** sous la zone de saisie : recherche web, lecture de pages,
  mémoire, tâches planifiées et connecteurs, activables en un clic.
- **Instructions personnalisées** (Réglages › Instructions) : plusieurs consignes,
  chacune activable et réservée au chat, à Hector Code ou aux deux.
- **Thème sombre** (Réglages › Apparence) : clair, sombre ou celui de Windows.
- **Animations** (Réglages › Apparence) : transitions entre les écrans, messages qui entrent en scène (cascade à l'ouverture d'une discussion, bulle qui éclot à l'envoi), réponse écrite à un rythme lissé, pastilles qui glissent vers l'élément choisi, menus et fenêtres qui éclosent, dépliages adoucis. « Système » suit le réglage d'animations de Windows ; « Réduites » pose tout directement à sa place.

## Fournisseurs de modèles

Réglages › **Fournisseurs & modèle** : LM Studio, **llama.cpp**, Ollama, tout serveur
compatible OpenAI, et les API cloud **Anthropic**, **OpenAI** et **Gemini** (clé API de la
console de chaque éditeur, facturée à l'usage). Les clés restent dans la base
locale ; l'interface n'en voit que les 4 derniers caractères. Avec un fournisseur
cloud, les messages et contenus envoyés aux outils quittent la machine.

**llama.cpp** (`llama-server`, URL par défaut `http://127.0.0.1:8080/v1`) : HectorLLM lit
les routes natives du serveur. Modèle unique (`-m`) : son nom de fichier sans `.gguf`
(ou `--alias`). Mode routeur (`--models-dir`, `--models-preset`) : tous les modèles avec
leur état, chargés à la demande. La fenêtre de contexte est celle d'un emplacement
(`/props`, donc `-c` divisé par `--parallel` sans `--kv-unified`), sinon `-c` des arguments
d'un modèle du routeur pas encore chargé ; aucune route n'est appelée d'une façon qui
chargerait un modèle. Raisonnement : niveaux que le gabarit annonce
(`chat_template_caps.reasoning_effort_levels`), « Sans » coupe la réflexion, « Par
défaut » laisse `--reasoning-effort` et `--reasoning-budget` du serveur s'appliquer.
Le raisonnement passé revient à sa place dans l'historique (`<think>…</think>`).

L'abonnement Claude (Pro/Max) ne donne pas de clé API : il s'utilise avec le moteur
**Claude Code · abonnement** d'Hector Code (voir ci-dessus).

## Paramètres d'inférence

Par défaut, HectorLLM **n'envoie aucun paramètre d'inférence** (température,
top-p, longueur maximale…) : le serveur du modèle (LM Studio, llama.cpp, Ollama) ou l'API
applique ses propres réglages, sans changement caché de température ni limite
arbitraire de longueur. Pour les régler depuis l'application, décochez
**Laisser le serveur du modèle gérer les paramètres** dans les Réglages.

**Raisonnement** (bouton « cerveau » sous la zone de saisie, Chat et Hector Code,
ou `/effort <niveau>`) : « Par défaut » n'envoie rien. Les autres niveaux sont ceux que
le modèle accepte, traduits dans le paramètre de chaque fournisseur. Avec LM Studio,
ce sont exactement les options qu'il annonce pour le modèle (`GET /api/v1/models` :
off/on pour Gemma 4 ou ternary-bonsai, off/low/high/xhigh pour Qwen4), envoyées dans
`reasoning_effort`. **Garder le raisonnement** (réflexion des étapes et des tours
précédents renvoyée au modèle) : avec LM Studio, c'est le réglage **Preserve Thinking**
du modèle dans LM Studio qui décide. LM Studio ne le prend pas par requête, alors
HectorLLM le lit (réglage de l'utilisateur, puis valeur du model.yaml, puis gabarit du
modèle) et l'applique. Ailleurs, le choix se fait dans le menu : tour en cours, toute
la session (avec `preserve_thinking: true` passé au gabarit de llama.cpp et des serveurs
compatibles comme vLLM) ou jamais.

**Délai d'attente** : une requête au modèle est abandonnée seulement si le serveur
n'envoie rien pendant **1000 s** (en-têtes ou jetons), au lieu des 300 s par défaut de
Node. Un long prompt traité sur un GPU déjà occupé peut prendre plusieurs minutes
avant son premier jeton. Le message d'erreur le dit (« n’a rien envoyé pendant
1000 s »). Le bouton Arrêter interrompt toujours tout de suite.

## Outils du chat

Activez **Outils → Autoriser les appels d’outils**, puis les catégories utiles.
Les outils sont désactivés par défaut. HectorLLM utilise les appels de fonctions
natifs d’Ollama et LM Studio ; le modèle doit les prendre en charge. Le chargement
à la demande des définitions vise aussi les modèles 8B+, sans garantir la fiabilité
de tous les modèles d’une même taille.

Le catalogue comporte **39 outils de chat**, regroupés ainsi :

| Domaine | Outils |
| --- | --- |
| Web | `web_search`, `web_fetch`, `image_search` |
| Historique | `conversation_search`, `recent_chats`, `read_conversation` |
| Fichiers | `create_file`, `str_replace`, `view`, `present_files` |
| Mémoire | `memory_read`, `memory_write`, `memory_append`, `memory_str_replace`, `memory_delete`, `memory_list` |
| Données externes | `weather_fetch`, `places_search`, `fetch_sports_data` |
| Graphiques et apprentissage | `chart_display_v0`, `quiz_display_v0`, `recipe_display_v0`, `translation_display_v0`, `step_card_display_v0` |
| Choix et recommandations | `options_card_display_v0`, `comparison_card_display_v0`, `featured_card_display_v0`, `product_carousel_display_v0`, `link_preview_display_v0` |
| Lieux et voyage | `places_map_display_v0`, `places_list_display_v0`, `itinerary_display_v0` |
| Interaction | `message_compose_v1`, `ask_user_input_v0`, `read_me`, `visualize:show_widget` |
| Méta | `tool_search`, `suggest_research`, `end_conversation` |

Le nom transmis au protocole pour `visualize:show_widget` est
`visualize_show_widget` (les deux-points ne sont pas acceptés par tous les backends).
Les anciens noms mémoire/recherche restent compatibles avec les historiques.
Aucun outil de commande shell ni conteneur n’est intégré.

### Configuration des services

- **Recherche web** : le moteur se choisit dans Réglages · Outils du chat. Par
  défaut — et sans rien configurer — le **méta-moteur intégré** répond : ni clé
  d’API, ni compte, ni service à héberger.

  | Choix | Ce qu’il faut fournir |
  | --- | --- |
  | Moteurs intégrés *(défaut)* | rien |
  | Instance SearXNG | l’adresse de votre instance, `json` autorisé dans `search.formats` |
  | Brave Search API | une clé (`api-dashboard.search.brave.com`) |
  | Tavily | une clé (`tavily.com`) |
  | Serper — résultats Google | une clé (`serper.dev`) |
  | Google Programmable Search | une clé et l’identifiant du moteur (`cx`) |

  Un moteur choisi mais incomplet n’est pas proposé au modèle : mieux vaut qu’il
  annonce ne pas pouvoir chercher plutôt qu’échouer à chaque appel. Les clés restent
  dans la base locale et ne partent qu’au fournisseur concerné.

  Le méta-moteur intégré interroge les pages de résultats publiques de DuckDuckGo,
  Bing, Yahoo, Seznam et Brave comme le ferait un navigateur, puis fusionne leurs
  classements par rang réciproque : une page citée par deux index passe devant une
  page que seul l’un d’eux met en avant, et chaque résultat indique les moteurs qui
  l’ont renvoyée. Jusqu’à 10 résultats, 2 par domaine au maximum.

  Aucun moteur n’y est indispensable. Une recherche n’en sollicite que deux à la
  fois, pris dans des index différents et par ordre d’ancienneté d’appel ; les
  suivants ne sont ajoutés que si la moisson est trop maigre. Un moteur qui refuse
  (429, 403, page anti-robot) est mis en quarantaine — 2, 5, 15 puis 60 minutes —
  pendant que les autres répondent à sa place ; une coupure réseau, elle,
  n’incrimine personne. Les recherches identiques sont mises en cache 5 minutes.
  En dernier recours, la recherche Wikipédia sert de filet, restreinte aux articles
  dont le titre reprend un mot de la requête : mieux vaut un échec franc qu’une
  source hors sujet.

  Un moteur mal aiguillé ne renvoie pas une erreur : il renvoie dix résultats bien
  formés qui parlent d’autre chose. Bing, interrogé sans indication de langue,
  répondait ainsi « nouveaux parfums Kilian » par des définitions du mot « nouveau ».
  La langue de la requête lui est donc transmise, et un contrôle de pertinence
  s’applique ensuite à tous les moteurs : un résultat doit partager au moins un mot
  porteur avec la requête — les mots creux (« nouveau », « meilleur », « prix »,
  « date »…) ne comptent pas, puisqu’un contresens les partagerait aussi. Un moteur
  dont tous les résultats sont écartés est traité comme muet, et la vague suivante
  prend le relais.

  Ces moteurs restent des services tiers : ils voient les mots-clés et l’adresse IP,
  et peuvent limiter le débit d’une adresse trop insistante. Si vous cherchez depuis
  une adresse partagée, un VPN, ou à un rythme soutenu, une clé d’API donne une
  régularité que les pages publiques ne garantissent pas.

  `node server/test/search-preview.js` lance l’interface sur des données jetables
  avec un modèle simulé qui déclenche une vraie recherche : de quoi vérifier le
  parcours complet sans dépendre d’un LLM local.
- **Boucle de recherche** : un modèle local livré à lui-même fait une recherche,
  lit dix extraits et répond — sans ouvrir une seule page. Hector le conduit
  ailleurs par trois leviers convergents. Le prompt système des petits modèles
  (`<web_research>`, envoyé par défaut à tous les modèles depuis le 18 déc. 2026 ; avec le
  réglage `promptProfile` à `auto`, un modèle cloud ou local de 70B et plus reçoit une version
  qui laisse l’effort de recherche à son jugement) décrit une boucle explicite : chercher, lire les deux ou trois meilleures pages
  avec `web_fetch`, rechercher avec d’autres mots si elles ne suffisent pas, répondre
  en citant les pages lues. Les définitions d’outils disent la même chose à l’endroit
  où le modèle choisit : `web_search` rend des *pistes*, `web_fetch` est la
  vérification, `view` (préchargé) la suite d’une page tronquée. Enfin, chaque
  résultat porte son étape suivante dans un champ `next` — « lisez avant de
  répondre », le chemin exact à passer à `view`, et la citation Markdown prête à
  coller pour la page lue — parce que c’est ce que le modèle a sous les yeux au
  moment de décider. Un appel répété à l’identique dans le même tour ressort du
  cache avec un champ `repeated` qui le dit. Et parce qu’un modèle local oublie
  parfois le lien même quand il l’a sous les yeux, la boucle ajoute elle-même
  « Sources consultées : … » à toute réponse bâtie sur des pages lues qui n’en lie
  aucune — le modèle propose, le code garantit. Le tout tient en ~6 000 tokens.
  `node server/test/research-check.js <identifiant-chargé> ["question"]` rejoue la
  boucle sur un modèle LM Studio réel avec le préfixe exact du chat et juge : au
  moins une recherche, une page lue, un lien vers une page lue dans la réponse.
- **Recherche d’images** : [Openverse](https://openverse.org/) puis
  [Wikimedia Commons](https://commons.wikimedia.org/), sans clé. Jusqu’à 5 images
  par appel, avec le lien vers la page source et la licence quand elle est connue.
- **Lecture web** : pages HTML et texte publiques, sans clé. L’URL doit avoir été
  fournie dans la conversation ou renvoyée par un outil. Le texte intégral extrait
  est sauvegardé dans les fichiers du chat ; l’extrait et les liens sont transmis au
  modèle, qui peut poursuivre avec `view`. Maximum 2 Mo par page ; pas de PDF,
  de rendu JavaScript ni de connexion à un compte. Les adresses privées sont refusées.
- **Météo** : [Open-Meteo](https://open-meteo.com/en/docs), coordonnées explicites,
  conditions actuelles et jusqu’à 7 jours. L’API publique sans clé a des conditions
  et limites d’usage, notamment pour les usages commerciaux ; ce n’est pas une
  offre gratuite illimitée pour tous les déploiements.
- **Lieux** : [Nominatim / OpenStreetMap](https://operations.osmfoundation.org/policies/nominatim/)
  sans clé, avec cache et espacement des requêtes. Recherche textuelle de lieux et
  adresses ; couverture des commerces variable, sans photos fournies par défaut.
  Le connecteur [Google Places](https://developers.google.com/maps/documentation/places/web-service/text-search)
  accepte une clé dans les réglages et restitue les photos disponibles avec leurs
  attributions. Quotas et facturation dépendent du compte Google.
- **Sport** : aucun fournisseur gratuit à couverture restreinte n’est imposé.
  Utilisez un **connecteur HTTP multisport** ou des outils MCP. Le connecteur HTTP
  reçoit en POST un JSON `{ sport, operation, query, league?, season?, match_id? }`
  avec `operation` égal à `scores`, `standings` ou `statistics`, et renvoie un JSON.
  Un jeton Bearer est facultatif. L’adaptateur API-Football reste disponible pour
  le football uniquement avec une clé. La couverture dépend toujours du fournisseur.
- **MCP** : voir « Connecteurs » (Réglages › Connecteurs) — serveurs distants avec
  connexion du compte, ou locaux. `tool_search` charge leurs définitions avant
  l’appel ; les outils qui modifient demandent votre accord par défaut.

### Fichiers, mémoire et interaction

Les fichiers sont isolés par conversation. `create_file` refuse d’écraser un
chemin existant ; `str_replace` exige une seule occurrence. `view` lit les lignes,
les dossiers et les images ; les fichiers peuvent être téléchargés avec
`present_files`. Un fork copie les fichiers dans leur état courant et réécrit
les liens de téléchargement ; il ne reconstitue pas leurs versions historiques.

Les six outils mémoire travaillent sur plusieurs fichiers Markdown/texte. Seul
`MEMORY.md` est injecté automatiquement ; le modèle découvre les autres avec
`memory_list`. La lecture respecte le réglage de confidentialité. L’écriture
nécessite également son interrupteur. Les modifications sont journalisées et
annulables, avec détection des conflits si un fichier a changé depuis.
Le gestionnaire de mémoire donne accès à la liste des fichiers et au journal.
« Importer une mémoire… » y récupère ce que ChatGPT, Claude, Gemini ou un autre
assistant sait de vous : un prompt à coller chez lui, sa réponse à coller ici, ou les
fichiers mémoire d’un agent (Claude Code, Codex…). L’agent mémoire range chaque
souvenir sans doublon et sans rien supprimer ; l’import entre au journal, annulable.

Les widgets natifs proposent graphiques, QCM/flashcards, portions ajustables,
minuteurs, traductions copiables, étapes, comparatifs, carrousels, cartes, onglets
et variantes de brouillons. Les brouillons ne sont jamais envoyés. Les tracés de
carte relient les coordonnées fournies ; aucun calcul d’itinéraire routier n’est
impliqué. Le client natif ne charge ni tuiles de carte ni images distantes : la
carte est dessinée localement (avec un lien vers OpenStreetMap) et les images
d’autres sites sont remplacées par des liens. Le HTML/SVG interactif nécessite
d’abord `read_me` ; il s’ouvre dans le navigateur comme fichier local, sous la même
politique sans réseau que l’ancienne iframe sandboxée.

`ask_user_input_v0` suspend le tour ; un bouton ou une réponse libre relance le
chat avec le choix réel. `suggest_research` propose une recherche que l’utilisateur
lance depuis sa carte. Elle s’exécute en arrière-plan, peut être annulée et ajoute
un rapport téléchargeable au chat. Durée indicative 5–10 minutes, plafond 10 minutes,
24 appels ; la publication exige la consultation d’au moins deux sites distincts.
La qualité de la synthèse et des citations dépend du modèle.

`end_conversation` clôture définitivement la discussion aux nouveaux messages et
conserve tout l’historique. Un fork permet de poursuivre dans une autre discussion.
Le bouton **Stop** annule les requêtes en cours ; les actions déjà réalisées restent
conservées. La régénération propose les outils en lecture seule.

### Vérification

`npm test` exécute les tests isolés (SQLite, mémoire, fichiers, fournisseurs LLM
locaux et cloud simulés, MCP, recherche, Hector Code et son moteur Claude Code
contre un faux binaire au même protocole). `npm run test:client` lance les tests du client natif.
Après compilation, `node server/test/preview.js` ouvre un serveur de démonstration
sur le port 3187, avec des données temporaires ; Ctrl+C le ferme et les nettoie.
L’essai facultatif `node server/test/local-model-check.js <identifiant-chargé>`
vérifie la découverte, création et présentation d’un fichier via LM Studio sans
charger ni décharger de modèle ; `node server/test/research-check.js
<identifiant-chargé>` fait de même pour la boucle de recherche web (recherche,
lecture, citation). L’identifiant doit être celui d’un modèle déjà chargé :
`GET http://127.0.0.1:1234/api/v0/models` indique l’état de chacun. Les tests simulés ne prouvent pas la fiabilité
d’un modèle réel.

## Documentation

Architecture complète, API REST/SSE, et guide pour **ajouter un provider** ou
**des workspaces** : **[project.md](project.md)**.

## Licence

MIT
