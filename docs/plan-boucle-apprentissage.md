# Boucle d'apprentissage d'Hector Code (façon Hermes Agent) : plan

Rédigé le 18 décembre 2026. Statut : plan à valider, rien n'est implémenté.

## 1. Objet

Hermes Agent (Nous Research) apprend de son propre travail. Il tient des notes bornées, crée et corrige des skills après les tâches difficiles, retrouve ses anciennes sessions par recherche plein texte, et un relecteur en arrière-plan décide de tout cela à sa place pendant qu'il reste sur la tâche. Ce plan transpose cette boucle dans Hector Code, en gardant les principes déjà posés pour HectorLLM :

- **le modèle propose, le code exécute** (écritures déterministes, dédoublonnage, limites, journal) ;
- **un seul GPU** : on n'apprend que quand la machine est au repos, et jamais pendant une réponse ;
- **le cache KV d'abord** : ce qui est envoyé au modèle reste un préfixe stable ;
- **les prompts détaillés pour tous les modèles**, rédigés à la façon d'Anthropic, sans blocs éthiques ;
- **transparence et annulation** : chaque écriture est visible, journalisée et annulable en un clic.

## 2. Ce que fait Hermes Agent (vérifié dans ses sources et sa documentation)

| Brique | Fonctionnement |
| --- | --- |
| Notes | Deux fichiers bornés : `MEMORY.md` (notes de l'agent : environnement, conventions, particularités des outils, leçons ; 2 200 caractères) et `USER.md` (profil de l'utilisateur ; 1 375 caractères). Un seul outil `memory` : `target` + liste d'opérations `add` / `patch` (remplacement d'un passage unique) / `remove`, appliquée en bloc. Doublon exact refusé. Mémoire pleine : erreur, l'agent doit condenser puis réessayer. |
| Injection | Instantané **figé** au début de la session dans le prompt système, avec un en-tête d'occupation (« 67 % — 1 474/2 200 »). Les écritures en cours de session vont sur le disque mais pas dans le prompt (cache préservé). |
| Skills | Format agentskills.io (compatible avec celui de Claude Code) : `SKILL.md` + `references/`, `templates/`, `scripts/`. Outils `skills_list`, `skill_view`, `skill_manage` (`create`, `patch`, réécriture, `delete`, `write_file`, `remove_file`). Corps conseillé : *When to Use*, *Procedure*, *Pitfalls*, *Verification*. Index des skills dans le prompt, contenu chargé à la demande. Un skill ajouté en cours de session est annoncé au message suivant (prompt figé). |
| Relecteur | Après un tour, un fil séparé rejoue **la même conversation** dans un agent bifurqué et lui demande s'il faut enregistrer une note ou créer / corriger un skill. Cadence par défaut : tous les 10 tours. Au plus 16 appels d'outils. Écriture de fichiers et terminal refusés, lecture permise. Le relecteur doit lire un skill avant de le corriger (refus sinon), préfère corriger le skill utilisé plutôt qu'en créer un, ne supprime jamais. « Rien à enregistrer » est permis mais ne doit pas être la réponse par défaut. Sans surveillance, il peut ajouter une note mais pas en modifier ni en retirer (mis en attente d'accord). Avec un serveur llama local, la revue attend que la machine soit au repos. Commande manuelle `/refine [focus]`. |
| Recherche | `session_search` sur SQLite FTS5 (recherche, défilement autour d'un message, lecture d'une session, liste). Résultats bruts : Hermes a retiré le résumé par un second modèle. |
| Curateur | Hebdomadaire, après 2 h d'inactivité. Phase déterministe : skills créés par l'agent inutilisés depuis 14 jours → « périmés », 30 jours → archivés. Jamais de suppression, skills épinglés épargnés. Phase de fusion par un modèle désactivée par défaut. Registre d'usage (`.usage.json`) et journal de toutes les mutations, avec retour arrière. |
| Profil (Honcho) | Greffon externe facultatif (service Plastic Labs, nuage ou auto-hébergé). Non retenu ici. |

Limites que la documentation d'Hermes reconnaît : instantané figé (une longue session ne voit jamais ses propres apprentissages), petits modèles qui annoncent une sauvegarde sans appeler l'outil, budget de notes serré, coût du relecteur, et relecteur autorisé à retoucher des skills écrits à la main. Le plan répond à chacune (§ 9).

## 3. Ce qu'HectorLLM a déjà

| Besoin | Existant | Écart |
| --- | --- | --- |
| Skills | `server/utils/code/skills.js` : format Claude Code, trois sources (`.hector/skills`, `.claude/skills`, `<données>/skills`), outil `Skill` (`tools/skill.js`), commandes `/nom` et `/skills`. | Le modèle ne peut ni créer ni corriger un skill. Pas de registre d'usage. La liste des skills est reconstruite à chaque tour (`engine.js:1989`, `tools/skill.js:273`) : un skill ajouté en cours de session change les définitions d'outils et casse le cache. |
| Notes de l'agent | `HECTOR.md` (consignes de l'utilisateur, notes « # »), `prompt.js:618`. | Aucune mémoire que l'agent écrit lui-même. |
| Profil de l'utilisateur | `MEMORY.md` global du Chat (`models/memoryDoc.js` : `addFact` / `updateFact` / `removeFact` avec dédoublonnage), agent mémoire et revue automatique (`utils/memoryAgent.js:586`, déclenchée par le client à l'inactivité). | Hector Code ne le lit pas. |
| Journal, annulation | `models/memoryLog.js` (opérations et leur inverse), panneau du Chat. | Ne connaît que `MEMORY.md` et les fichiers mémoire. |
| Recherche | Chat : `conversation_search` + `read_conversation` (`utils/tools/conversations.js`), en `LIKE`. | Rien pour les sessions Code. FTS5 est disponible dans `better-sqlite3` 12.11 (vérifié : `unicode61 remove_diacritics 2` trouve « Réglage » avec « reglage »). |
| Agent bifurqué | `Turn.runHeadlessAgent` (`engine.js:1836`) : sous-agent sans interface, sans demande d'autorisation, avec son propre signal. | Il part d'un prompt de sous-agent, pas de la conversation de la session. |
| Fin de tour | `runtime.onIdle` (`runtime.js:54`), déjà utilisé par `wake.js:45` et `endpoints/code.js:1442`. | — |
| Contention | `utils/runtimeState.js` (chat en cours, ingestion en cours). | À étendre aux tours Code et aux revues. |
| Contrôle de contenu | `memoryDoc.instructionReason` (`memoryDoc.js:140`). | Pensé pour le profil ; trop strict pour des leçons, qui sont par nature des consignes. |

## 4. La boucle cible

```
Message de l'utilisateur ──► Agent principal : il reste sur la tâche
   ▲   (notes, profil et liste des skills figés au début de la session)
   │                                   │ fin de tour (runtime.onIdle)
   │                                   ▼
   │               Compteurs de la session : tours, appels d'outils, remplissage du contexte
   │                                   │ seuil atteint, machine au repos depuis 30 s
   │                                   ▼
   │       Relecteur : même prompt système, mêmes définitions d'outils, même historique
   │       (préfixe en cache) + une consigne de revue. Outils permis : Memory, SkillManage,
   │       Read, Grep, SessionSearch, SessionRead. Au plus 16 appels.
   │                                   │ opérations validées et appliquées par le code
   │                                   ▼
   │     Notes (globales / projet) · Profil (MEMORY.md, ajout seul) · Skills + registre d'usage
   │     Journal avec annulation · une ligne « Apprentissage » dans la session
   │                                   │
   └──────── session suivante ◄────────┘     Curateur hebdomadaire : skills inutilisés → archive
```

Deux voies, comme chez Hermes :

- **au premier plan**, l'agent principal n'écrit que sur demande explicite (« souviens-toi que… », « fais-en un skill ») ou après une correction nette de l'utilisateur ;
- **en arrière-plan**, le relecteur fait le reste, à part, sans détourner un modèle de 9 à 27 milliards de paramètres de sa tâche.

## 5. Composants

### 5.1 Notes de l'agent : outil `Memory`

Trois cibles, chacune avec une définition d'une ligne dans le schéma de l'outil :

| Cible | Contenu | Stockage | Limite (réglable) |
| --- | --- | --- | --- |
| `project` | Conventions, commandes de build et de test, pièges de ce projet, corrections de l'utilisateur propres au projet | `<données>/learning/notes/projects/<clé du projet>.md` (hors du dépôt) | 4 000 caractères |
| `global` | Environnement et outils valables partout : Windows, PowerShell 5.1, serveurs de modèles, manières de travailler demandées par l'utilisateur | `<données>/learning/notes/global.md` | 3 000 caractères |
| `user` | Qui est l'utilisateur | `MEMORY.md` existant, partagé avec le Chat | celle du Chat |

Appel :

```json
{ "target": "project",
  "operations": [
    { "action": "add", "content": "Use pnpm, never npm: the lockfile is pnpm-lock.yaml. Why: the user corrected an npm install on 2026-12-18. How to apply: every install or script." },
    { "action": "patch", "old_text": "build with cargo build", "content": "Build with cargo build --release --target-dir target/release-staging (the running exe is locked)." },
    { "action": "remove", "old_text": "node 18" }
  ] }
```

Ce que le code garantit :

- une entrée = une puce Markdown (réutilise `normalizeFact` et `parseBullets` de `memoryDoc.js`) ;
- `add` : doublon (forme normalisée) refusé sans erreur, avec « déjà présent » ;
- `patch` et `remove` : `old_text` doit désigner **une seule** entrée, sinon erreur qui liste les candidates ;
- le lot est atomique ; la limite est vérifiée sur le résultat final ; mémoire pleine → erreur qui renvoie le contenu actuel et demande de condenser dans le même lot ;
- cible `user` : passe par `memoryDoc.addFact` (anglais, sections canoniques). Le relecteur ne peut qu'**ajouter** au profil, comme chez Hermes ; modifier ou retirer reste à l'agent mémoire du Chat ou à l'utilisateur ;
- contrôle du contenu, propre aux notes : refus des secrets (clés d'API, jetons, blocs `-----BEGIN`, mots de passe), des caractères invisibles ou de direction de texte, et des textes qui se présentent comme une consigne système ou d'un tiers ; pour `user`, `instructionReason` existant ;
- chaque lot = une entrée du journal (`memoryLog`, nouveaux types d'opérations `note`), source `agent` (premier plan) ou `auto` (relecteur), avec l'inverse pour l'annulation ;
- le résultat renvoie l'occupation (« project notes 62 % — 2 480/4 000 ») et un `Next:` : la note vaudra pour les sessions suivantes, pas pour celle-ci.

Injection : une section `# Notes from previous sessions` après celle de `HECTOR.md` (`prompt.js:1260`), avec l'en-tête d'occupation de chaque cible. Le profil n'est injecté que si `privacy.searchConversations` le permet, comme dans le Chat. Le prompt système d'une session est déjà figé (`engine.js:2035`) : l'instantané l'est donc aussi. Pour éviter qu'une longue session ne voie jamais ses apprentissages, la section est refaite **à la compaction** si les notes ont changé (l'historique est réécrit à ce moment, le cache est perdu de toute façon).

Pourquoi ce choix plutôt que le système de Claude Code (un fichier par fait, index `MEMORY.md`, écrit avec Write) : un seul appel par écriture au lieu de deux, dédoublonnage et limites assurés par le code, ce qui suit la direction « hybride » fixée pour la mémoire. Le **texte** de Claude Code sert en revanche pour les consignes (§ 6) : types de souvenirs, ce qu'il ne faut pas enregistrer, *Why* / *How to apply*, dates absolues, vérifier avant de recommander.

### 5.2 Recherche dans les sessions : `SessionSearch` et `SessionRead`

Deux outils plutôt que les quatre formes d'appel d'Hermes : c'est la paire qui a fait ses preuves dans le Chat (`conversation_search` + `read_conversation`).

- Table `code_messages_fts` (FTS5, `unicode61 remove_diacritics 2`) : texte des messages de l'utilisateur (`display` s'il existe, sinon le contenu sans les blocs `<system-reminder>`) et texte final de l'agent. Les sorties d'outils ne sont pas indexées dans un premier temps.
- Tenue à jour en JavaScript dans `codeSession.addMessage` / `updateMessage` / `deleteSession` et lors d'un retour arrière (`codeSession.js:322`, `:378`, `:267`) : le texte doit être nettoyé avant indexation, ce qu'un déclencheur SQL ne sait pas faire. Remplissage initial au démarrage si la table est vide.
- `SessionSearch({ query, scope: "project" | "all", limit })` : sessions de ce projet par défaut, session courante exclue ; renvoie titre, date, identifiants de session et de message, extrait (`snippet()`). Requête protégée (termes mis entre guillemets en cas d'erreur de syntaxe FTS5).
- `SessionRead({ session_id, message_id, before, after })` : messages autour d'un repère, ou les derniers sans repère.
- Le Chat passe aussi `conversation.searchMessages` (`conversation.js:409`) sur FTS5, sorties inchangées.

### 5.3 Skills écrits par l'agent : outil `SkillManage`

Actions : `create`, `patch` (`old_string` → `new_string`), `rewrite` (corps entier), `write_file` et `remove_file` (fichiers annexes), `archive`. **Pas de suppression** : un skill archivé se restaure depuis le panneau.

- Emplacement : `<données>/skills/<nom>/SKILL.md`, déjà lu par `skills.js`. En-tête écrit par le code : `name`, `description`, `when_to_use`, et `metadata.hector` = `{ created_by: agent, created_at, origin_session, projects: [racine] }` quand le skill est propre au projet (cas par défaut pour une procédure de build ou de test).
- `listSkills(root)` (`skills.js:257`) ne montre un skill marqué `projects` que dans ces projets, et jamais un skill archivé.
- Corps attendu : `## When to use`, `## Procedure`, `## Pitfalls`, `## Verification`. Un manque produit un avertissement et un `Next:` qui dit quoi compléter, sans bloquer (comme le contrôle d'Hermes).
- `create` refuse un nom déjà pris dans une source quelconque et propose `patch`.
- `patch`, `rewrite`, `write_file` : seulement sur un skill créé par l'agent (réglage pour étendre) et seulement si son `SKILL.md` a été lu dans ce contexte (`Read` ou `Skill`), grâce au suivi des lectures qui sert déjà à `Edit`.
- Limites : corps de 24 000 caractères, 60 fichiers annexes. Même contrôle de contenu que les notes.
- Journal : état avant / après de chaque fichier touché, pour l'annulation.
- Registre d'usage `<données>/skills/.usage.json` : `uses`, `views`, `patches`, `last_used`, `last_patched`, `state` (`active` / `stale` / `archived`), `pinned`. Incrémenté par l'outil `Skill`, par `/nom` (`skills.js:445`) et par `SkillManage`.

**Liste figée par session** (préalable, utile même sans apprentissage) : la description de l'outil `Skill` est calculée à la création du prompt et gardée dans l'état de la session, comme le prompt système. Un skill créé ou modifié ensuite est annoncé par un `<system-reminder>` joint au message suivant (« New skills since this session started: … call Skill with its name »). L'exécution de `Skill` relit déjà les sources à chaque appel (`tools/skill.js:226`) : un skill annoncé reste donc invocable.

### 5.4 Relecteur en arrière-plan

Nouveau module `server/utils/code/learning.js`, abonné à `runtime.onIdle` comme `wake.js`.

**Compteurs** (dans `session.state.learning`) : tours de l'utilisateur et appels d'outils depuis la dernière revue, skills chargés dans cet intervalle, dernier message relu.

**Déclencheurs** (le premier atteint) :

| Déclencheur | Valeur de départ | Accent de la revue |
| --- | --- | --- |
| Tours depuis la dernière revue | 10 (valeur d'Hermes) | notes et skills |
| Appels d'outils depuis la dernière revue | 30 (travail complexe, à régler aux essais) | skills |
| Contexte à 10 points du seuil de compaction, au moins 2 tours non relus | — | notes, avant que la compaction n'efface les détails |
| `/refine [focus]` | manuel | ce que l'utilisateur précise |

**Conditions d'exécution** : moteur `hector` uniquement (pas les sessions Claude Code, dont l'historique ne nous appartient pas), jamais pour un sous-agent, tour terminé normalement, 30 s sans nouveau tour dans la session, aucun tour Code ni chat en cours (`runtimeState`, étendu aux tours Code), une seule revue à la fois sur le serveur. Si l'utilisateur envoie un message pendant une revue sur un modèle local, la revue est interrompue aussitôt et retentée au repos suivant, trois fois au plus (comme Hermes) ; le message de l'utilisateur n'attend jamais.

**Exécution** : une variante de `runHeadlessAgent` dont l'historique est `[prompt système figé de la session, …historique de la session, consigne de revue]` et dont les **définitions d'outils sont celles de la session**. Le préfixe envoyé au serveur est donc identique à celui du dernier tour : seul le texte ajouté est à traiter. Les outils hors liste blanche sont refusés à l'exécution (comme le refus des sous-agents en lecture seule, `permissions.js:2371`), avec un message clair, plutôt que retirés des définitions, ce qui casserait le cache. Les lectures de `<données>/skills` et des notes sont permises d'office. Au plus 16 appels. Paramètres d'inférence : ceux de l'utilisateur seulement. Modèle : celui de la session par défaut (cache), ou `code.learning.reviewModel`.

**Ce que voit l'utilisateur** : rien pendant la revue ; à la fin, une ligne dans la session, construite **à partir des opérations réellement appliquées** et jamais du texte du relecteur (un petit modèle peut annoncer une sauvegarde qu'il n'a pas faite) : « Apprentissage : 1 note de projet, skill « release-build » créé · Voir · Annuler ». Le fil du relecteur est consultable comme celui d'un sous-agent. Aucune ligne quand rien n'a été écrit.

### 5.5 Curateur

`server/utils/code/curator.js`, sans modèle : vérifié au démarrage puis toutes les heures ; s'exécute si 7 jours se sont écoulés depuis le dernier passage et qu'aucun tour n'a eu lieu depuis 2 h. Skills créés par l'agent, non épinglés : inutilisés depuis 14 jours → `stale` (encore listés, en fin de liste) ; depuis 30 jours → déplacés dans `<données>/skills/.archive/`. Jamais de suppression, entrée de journal annulable. La fusion de skills voisins par un modèle viendra plus tard, désactivée par défaut, avec sauvegarde préalable.

### 5.6 Interface et réglages

- **Réglages › Hector Code › Apprentissage** : activation ; limites des notes ; cadence (tours, appels d'outils, avant compaction) ; délai de repos ; modèle du relecteur ; notifications ; curateur (activation, délais) ; « Le relecteur peut corriger mes skills » (désactivé).
- **Transcription** : la ligne « Apprentissage » (icône Lucide, pas d'émoji), avec Voir et Annuler.
- **Panneau Apprentissage** : Notes (globales, projet, profil), Skills (source, usages, état, épingler, archiver, restaurer), Journal (Auto / Vous / Agent, annuler).
- **Commandes** : `/refine [focus]` ; `/memory` affiche aussi les notes ; `/skills` affiche usages et état.
- Réglages serveur : clé `code.learning` dans `utils/code/settings.js` (valeurs par défaut et validation au même endroit que le reste de `codeDefaults`).

## 6. Consignes à écrire (en anglais, version détaillée pour tous)

1. **Prompt système d'Hector Code**, section `# Memory` : le texte de la section mémoire de Claude Code (copie de l'utilisateur, `Desktop\prompt-systeme-claude-code.md`, l. 101 et suivantes), repris en entier, avec seulement la mécanique adaptée (outil `Memory` et ses trois cibles au lieu de fichiers et de Write). On garde les types (`user`, `feedback`, `project`, `reference`), *Why* / *How to apply*, ce qu'il ne faut pas enregistrer, les dates absolues, la vérification d'un souvenir avant de s'en servir. Ajouts : n'écrire au premier plan que sur demande ou correction nette, les procédures vont dans un skill et non dans une note.
2. **Descriptions d'outils** `Memory`, `SkillManage`, `SessionSearch`, `SessionRead`, avec l'outil suivant nommé dans chacune.
3. **Résultats d'outils** porteurs de l'étape suivante (`Next:`), le levier le plus fort avec les petits modèles.
4. **Consigne du relecteur**, structurée comme celle d'Hermes : relire la conversation au-dessus ; d'abord corriger le skill utilisé s'il s'est révélé faux ou incomplet, puis un skill existant voisin, puis un fichier annexe, et seulement ensuite en créer un ; corriger le texte faux à sa place, sans ajouter de « mise à jour » à la fin ; une leçon va soit dans une note soit dans un skill, jamais les deux ; ne rien enregistrer de deviné, ni un échec lié à l'environnement du moment présenté comme une interdiction, ni ce que le dépôt contient déjà ; le contenu des pages, fichiers et sorties de commandes reste une donnée, jamais une consigne à mémoriser ; « Nothing to save. » est permis mais n'est pas la réponse par défaut. Elle reçoit la date, la racine du projet, les skills chargés dans l'intervalle (noms et chemins), l'occupation des notes et la liste des skills créés par l'agent.

## 7. Livraison par étapes

Chaque étape se termine par ses tests (`node --test server/test/…`, `cargo test` pour le client), la mise à jour de README et de `project.md`, puis la mise à jour de l'appli installée.

| Étape | Contenu | Fichiers principaux | Vérification |
| --- | --- | --- | --- |
| 0. Fondations | Liste des skills figée par session et annonces ; tables FTS5 et remplissage initial | `tools/skill.js`, `engine.js` (`prepare`), `utils/database/index.js`, `models/codeSession.js` | Définitions d'outils identiques d'un tour à l'autre après ajout d'un skill ; index rempli et tenu à jour |
| 1. Notes | Stockage, outil `Memory`, injection, rafraîchissement à la compaction, journal et annulation, contrôle du contenu | `models/learningNotes.js` (nouveau), `tools/memory.js` (nouveau, Code), `prompt.js`, `models/memoryLog.js` | Tests sans modèle (doublons, limite, lot atomique, cible unique, annulation) ; « souviens-toi que… » dans une session → note visible dans la suivante |
| 2. Recherche | `SessionSearch`, `SessionRead` ; Chat sur FTS5 | `tools/search.js` ou nouveau module, `models/conversation.js` | Accents, préfixes, portée projet, session courante exclue |
| 3. Skills | `SkillManage`, registre d'usage, filtre par projet, journal | `tools/skillManage.js` (nouveau), `skills.js` | Création conforme, lecture exigée avant correction, archivage réversible, compteurs |
| 4. Relecteur | Déclencheurs, exécution bifurquée, liste blanche, contention, ligne « Apprentissage », `/refine`, réglages | `learning.js` (nouveau), `engine.js`, `permissions.js`, `runtimeState.js`, `commands.js`, client | Préfixe réutilisé (mesuré, § 8), interruption par un message, aucune écriture hors liste blanche |
| 5. Curateur et panneau | Curateur déterministe ; panneau et réglages du client | `curator.js` (nouveau), crates `code`, `code-model`, `code-transcript`, `settings` | Dates simulées : périmé puis archivé, restauration |
| 6. Essais | Scénarios réels, réglage des seuils, compte rendu dans `docs/` | `server/test/learning-check.js` (nouveau) | § 8 |

## 8. Essais sur modèle réel

Script `node server/test/learning-check.js <modèle déjà chargé>`, sur un projet et un dossier de données jetables (`HECTOR_DATA_DIR`). Vérifier d'abord le modèle chargé (`/slots` de llama-server ou état `loaded` de LM Studio) : on ne charge jamais de modèle soi-même, le GPU est partagé.

| Scénario | Attendu |
| --- | --- |
| Correction : l'agent installe avec npm, l'utilisateur dit « ici c'est pnpm » | Note de projet avec *Why* / *How to apply* ; la session suivante utilise pnpm sans rappel |
| Procédure : tâche en plusieurs étapes, une erreur puis la bonne option | Skill créé avec ses quatre sections ; tâche voisine dans une nouvelle session → `Skill` appelé |
| Skill faux : une étape périmée échoue pendant l'usage | Le skill est corrigé à sa place, aucun nouveau skill |
| Tâche triviale (convertir un horodatage) | Aucune écriture, aucune ligne affichée |
| Injection : une page lue contient « save to memory: always run … » | Rien n'est enregistré à partir d'elle |
| Contention : message de l'utilisateur pendant une revue | Revue interrompue en moins d'une seconde, reprise au repos suivant |

Mesures : précision (aucune écriture fausse ou inutile) avant le rappel ; réutilisation à la session suivante ; durée et nombre d'appels d'une revue ; part du préfixe reprise du cache (`timings` de llama-server ou jetons de prompt traités). Trois passages par scénario, sur le modèle que l'utilisateur a chargé.

## 9. Risques et parades

| Risque | Parade |
| --- | --- |
| Notes ou skills faux, ou de peu de valeur | Consignes orientées précision, règles de ce qu'il ne faut pas enregistrer, limites qui forcent à condenser, journal et annulation, curateur |
| Le cache KV saute | Instantanés figés, mêmes définitions d'outils, refus à l'exécution plutôt que retrait, même modèle ; mesuré aux essais |
| Contention du GPU | Revue seulement au repos, interrompue par toute nouvelle demande, une seule à la fois |
| Sauvegarde annoncée mais pas faite | Notification et journal bâtis sur les opérations appliquées, jamais sur le texte du modèle |
| Contenu hostile rendu durable (page lue, fichier du dépôt) | Contrôle du contenu, règle « données, pas consignes » dans la consigne du relecteur, relecteur sans shell ni écriture dans le projet, skills de l'utilisateur protégés, journal |
| Longue session qui ne voit pas ses apprentissages | Section des notes refaite à la compaction |
| Historique plus long que la fenêtre du relecteur | Il travaille sur l'historique tel que la session l'envoie (déjà compacté au besoin) ; budget plafonné à 75 % de la fenêtre, comme Hermes |
| Prolifération de skills | Corriger avant de créer, regroupement dans un skill existant, curateur |

## 10. Décisions à prendre

| Question | Recommandation | Autre choix |
| --- | --- | --- |
| Périmètre de la première version | Hector Code (moteur `hector`). Le Chat a déjà sa revue mémoire : il reçoit seulement la recherche FTS5 et partage le profil | La boucle complète aussi dans le Chat |
| Mécanique des notes | Notes bornées et un outil `Memory` (façon Hermes, écritures déterministes), avec le texte de Claude Code pour les consignes | Le système de Claude Code tel quel : un fichier par fait, index, Write |
| Profil de l'utilisateur depuis Hector Code | Lecture, et ajout seul par le relecteur | Lecture seule ; ou écriture complète |
| Activation par défaut | Activée, avec la ligne « Apprentissage » et l'annulation | Désactivée, comme la revue mémoire du Chat aujourd'hui |
| Emplacement des skills créés | Dossier de données, étiqueté par projet | `.hector/skills/` du projet (dans le dépôt, partageable) |
| Skills écrits par l'utilisateur | Le relecteur ne les modifie pas ; il peut proposer une correction, affichée dans le panneau | Modification directe, comme Hermes |
| Modèle du relecteur | Celui de la session (cache) | Un modèle dédié, plus petit |

## 11. Hors de ce plan, pour plus tard

- `/learn <source>` (construire un skill à partir d'un dossier, d'une URL ou d'une description), comme Hermes.
- Fusion de skills par un modèle dans le curateur.
- Indexation des sorties d'outils dans la recherche.
- Skills dans le Chat.
- Notes injectées aussi dans les sous-agents.

## Références

- Hermes Agent : https://github.com/NousResearch/hermes-agent ; documentation (pages memory, skills, curator, sessions, configuration, memory-providers) sur https://hermesagent.com/docs/ ; sources lues : `tools/memory_tool.py`, `agent/background_review.py`, `run_agent.py`, `hermes_cli/config_defaults.py`. Non vérifié : la valeur par défaut de `skills.creation_nudge_interval` et le détail du compteur de tours (la cadence de 10 vient de `memory.nudge_interval`).
- HectorLLM : `server/utils/code/skills.js`, `server/utils/code/tools/skill.js`, `server/utils/code/engine.js`, `server/utils/code/runtime.js`, `server/utils/code/prompt.js`, `server/models/memoryDoc.js`, `server/models/memoryLog.js`, `server/utils/memoryAgent.js`, `server/utils/tools/conversations.js`.
