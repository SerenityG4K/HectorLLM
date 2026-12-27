# Contrat : panneau Git d'Hector Code

Référence commune du serveur et du client. Demande de l'utilisateur (27 déc. 2026) :
« rajoute une intégration native avec git pour la partie code ».

## 0. Principes

- Le **serveur exécute git** (`server/utils/code/git.js`), le client affiche. Le client ne
  lance jamais git et ne lit jamais `.git` : le serveur peut tourner sur une autre machine.
- C'est le **git installé** sur la machine, avec la configuration, les hooks, les clés et le
  gestionnaire d'identifiants de l'utilisateur. HectorLLM ne stocke aucun identifiant et n'en
  demande aucun (`GIT_TERMINAL_PROMPT=0`).
- Le panneau agit pour **l'utilisateur**, pas pour le modèle. Le modèle garde ses propres
  commandes git (outil Bash) et ses règles de permission, inchangées.
- Le dépôt est celui du **dossier de travail de la session** : son worktree si elle en a un.
- Rien d'irréversible sans confirmation : abandonner des modifications, abandonner une
  opération, commiter un fichier qui ressemble à un secret.

## 1. Routes

Sous `/api/code/git` (`server/endpoints/codeGit.js`). Même protection que le terminal : hôte
local seulement, et toute requête qui porte un en-tête `Origin` est refusée (403). Une page web
ne peut donc ni commiter ni pousser.

### 1.1 Lectures

| Route | Réponse |
|---|---|
| `GET /:id/status?stats=0` | état du dépôt (§2) ; `stats=0` : version courte, sans la liste des fichiers, pour la pastille de l'en-tête |
| `GET /:id/diff?path=&commit=` | `{ hunks, added, removed, truncated, binary? }`, même forme que les diffs de la transcription ; par rapport au dernier commit, ou dans `commit` |
| `GET /:id/log?skip=&limit=` | `{ commits, more }`, 50 par défaut, 200 au plus |
| `GET /:id/commits/:hash` | message entier, auteur, fichiers, adresse web |
| `GET /:id/branches` | `{ branches }` : locales, puis distantes sans équivalent local |

### 1.2 Écritures

`POST`, corps JSON, réponse `{ result, status }` : l'état du dépôt **après** l'opération, pour
que le panneau n'ait rien à redemander.

| Route | Corps | Refusée pendant un tour |
|---|---|---|
| `/:id/init` | | |
| `/:id/stage`, `/:id/unstage` | `{ paths }` ou `{ all: true }` | |
| `/:id/commit` | `{ message, all? }` (`all` : tous les fichiers) | |
| `/:id/identity` | `{ name, email }`, écrits dans ce dépôt seulement | |
| `/:id/remote` | `{ url }` → `origin` | |
| `/:id/fetch`, `/:id/push` | | |
| `/:id/pull` | `{ how? }` : `merge` ou `rebase` ; sans `how`, avance rapide seulement, ou le réglage `pull.*` de l'utilisateur | oui |
| `/:id/switch` | `{ branch, create? }` | oui |
| `/:id/discard` | `{ paths }` ou `{ all: true }` | oui |
| `/:id/abort`, `/:id/continue` | | oui |

« Refusée pendant un tour » (409, `busy`) : l'opération changerait les fichiers pendant que le
modèle les modifie.

### 1.3 `POST /:id/message` : message de commit rédigé par le modèle

Flux SSE : `{ type: 'start' }`, `{ type: 'token', text }` (raisonnement compris), puis
`{ type: 'done', message }` ou `{ type: 'error', message }`. Battement toutes les 15 s ; fermer
le flux arrête la rédaction.

- Modèle, fournisseur, raisonnement et paramètres : **ceux de la session**, rien d'ajouté.
- Le prompt (`utils/code/gitMessage.js`) contient la branche, les derniers messages de commit
  (langue et style à suivre), les quatre dernières demandes de l'utilisateur, la liste des
  fichiers et leurs diffs (cochés, ou tous si rien n'est coché), dans un budget tiré du contexte
  du modèle. Les fichiers à secrets (ancien nom compris) et les fichiers générés sont nommés **sans
  leur contenu** ; un morceau de diff dont le fichier n'est pas reconnu est laissé de côté.
- Pas pour les sessions Claude Code (400, `no_model`) : le bouton n'y est pas affiché.

### 1.4 Erreurs

`{ error, code, detail? }`, en 400, 404, 409, 503 ou 504. `error` est une phrase française prête
à afficher ; `detail` est la réponse de git, bornée, identifiants d'adresse masqués.

Codes : `missing`, `refused`, `locked`, `identity`, `auth`, `remote`, `network`, `protected`,
`behind`, `diverged`, `dirty`, `elsewhere`, `exists`, `conflict`, `nothing`, `timeout`,
`aborted`, `too_large`, `failed`, `not_a_repo`, `bad_path`, `stale`, `submodule`, `no_message`,
`bad_branch`, `not_found`, `no_remote`, `no_upstream`, `detached`, `bad_url`, `bad_commit`,
`busy`, `no_model`, `partial`. Un code inconnu du client s'affiche comme une erreur ordinaire.

## 2. État du dépôt

```
{ available, isRepo, error?,
  root, branch, detached, head: { hash, short, subject?, author?, at? } | null,
  upstream, ahead, behind,
  operation: { kind: 'merge' | 'rebase' | 'cherry-pick' | 'revert', … } | null,
  total, conflicts, stagedCount,
  files: [{ path, oldPath?, status, staged: 'none' | 'partial' | 'all',
            added, removed, binary, secret, folder?, submodule? }],
  remotes, identity: { name, email } | null, mainBranch, web, pullRequest }
```

- `available: false` : git introuvable. `isRepo: false` : dossier sans dépôt (le panneau propose
  d'en créer un).
- `ahead` sans branche distante suivie : commits qu'aucun dépôt distant n'a.
- `pullRequest` : page de création d'une demande de fusion (GitHub, GitLab, Bitbucket), pour une
  branche déjà envoyée qui n'est pas la principale. Le navigateur de l'utilisateur l'ouvre ; rien
  n'est créé par HectorLLM.
- Bornes : 2 000 fichiers listés, 5 000 lignes par diff, 2 Mo par fichier nouveau lu.

## 3. Garanties du serveur

- `execFile` sans shell, chemins littéraux (`--literal-pathspecs`) et passés par l'entrée
  standard ; chemin hors du dépôt refusé.
- **Lire un dépôt n'exécute rien de sa configuration** : le dossier peut venir d'ailleurs, et son
  état est lu dès l'ouverture de la session. `fsmonitor`, diff externe et `textconv` sont coupés,
  ainsi que les filtres (`filter.*`) que le dépôt définit lui-même (`filterGuards`). Ceux de
  l'utilisateur restent (Git LFS), sauf si le dépôt leur ajoute des commandes (`lfs.extension.*`).
  Un filtre au nom impossible à couper (`=`, octets hors UTF-8) fait refuser la lecture (`refused`).
  L'intérieur des sous-modules n'est pas lu : seul le commit qu'ils désignent est comparé. Aucun
  accès au réseau (`READ_ENV`) : dans un clone partiel, une version absente donne l'erreur
  `partial`. `gitSnapshot` (`utils/code/prompt.js`, premier message) a la même protection.
- Les **écritures** demandées par l'utilisateur (cocher, commiter, récupérer, pousser…) lancent les
  filtres et les hooks du dépôt, comme dans un terminal.
- Une écriture à la fois par dépôt (worktrees compris). Les lectures ne prennent pas le verrou de
  l'index (`GIT_OPTIONAL_LOCKS=0`) : elles ne gênent pas un git lancé par le modèle.
- Délais : 30 s pour une lecture, 10 min pour une écriture.
- Jamais d'envoi forcé, de `reset --hard`, ni de suppression de branche.
- Adresses de dépôt : `https`, `ssh`, `git`, `file` ou `utilisateur@hôte:chemin` ; `ext::` et
  semblables, qui font exécuter une commande, sont refusés.
- Un fichier abandonné revient au dernier commit ; un fichier nouveau est supprimé
  (`git clean`, qui épargne les fichiers ignorés et les dépôts imbriqués).

## 4. Ce que le modèle en sait

Après une opération qui change le dépôt, une note en anglais est rangée dans l'état de la session
(`state.gitNotes`, 20 au plus). Le moteur les joint une seule fois, en `<system-reminder>`, au
prochain message de l'utilisateur : le modèle sait qu'il doit relire les fichiers, ou ne pas
refaire ce qui a été abandonné. Les noms venus du dépôt (fichiers, branches, sujets) y sont
entre guillemets, sans `<`, `>` ni retour à la ligne, et la sortie de git n'y entre jamais. Cocher
un fichier ne produit pas de note. Pas de note pour une session
Claude Code, qui regarde l'état de git elle-même.

## 5. Client

- `hector_code_model::git` (`GitStore`) : un dépôt par session, opérations en file, diffs et
  historique gardés tant que l'état n'a pas changé.
- `client/code/src/git.rs` (`GitPanel`) : colonne à droite, à la place des questions à côté.
  Ouverture : pastille de branche ou bouton de l'en-tête, `/git`, `Ctrl+Maj+G`.
- **Relecture** : à l'ouverture, quand un outil du modèle se termine, à la fin d'un tour, quand la
  fenêtre ou le terminal rend le focus. Pas de minuterie : au repos, aucune image ni requête.
- Rien de coché : « Commiter tout ». Des fichiers cochés : eux seuls.
- « Rebaser » n'est proposé actif que si aucun fichier suivi n'est modifié (git le refuserait).

## 6. Tests

- `server/test/code-git.test.js` : vrais dépôts dans un dossier temporaire, dépôt distant local.
- `client/app/tests/ui_git.rs` : vrai serveur, scénario `demo+code+git`
  (`tests/fixtures/seeds/git.js`). Configuration git isolée (`GIT_CONFIG_GLOBAL`,
  `GIT_CEILING_DIRECTORIES`) : jamais celle de l'utilisateur.
