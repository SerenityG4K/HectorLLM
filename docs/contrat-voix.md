# Contrat — saisie vocale et lecture audio / vidéo

Référence commune du serveur et du client. Textes d'interface en français (caractères exacts),
descriptions d'outils et sorties pour le modèle en anglais, commentaires du code en français.

## 0. Décisions

- Demande de l'utilisateur (27 déc. 2026) : saisie vocale dans le Chat et Hector Code, puis
  lecture des fichiers audio et vidéo par `Read`.
- **Tout est local.** La voix ne quitte jamais la machine du serveur d'Hector. La dictée de
  Windows (service en ligne de Microsoft) n'est pas utilisée.
- **Sur le processeur** : la carte graphique reste au modèle de langage (`--no-gpu`).
- Moteur : binaires officiels de whisper.cpp (`whisper-bin-x64.zip`, version b5907, 9 168 428
  octets, sha256 `ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b`), qui
  contiennent `whisper-cli` et `parakeet-cli`. Un seul processus à la fois, file d'attente. Rien
  ne reste en mémoire 30 s après une dictée.
- **La dictée s'écrit pendant qu'on parle** (demande de l'utilisateur, 27 déc. 2026) : le client
  redonne l'enregistrement environ une fois par seconde (§2.1), et le modèle Parakeet reste chargé
  d'un extrait à l'autre (§1.6).
- **Rien n'est téléchargé sans un clic de l'utilisateur** sur un bouton qui donne la taille.
- **L'utilisateur choisit son modèle dans l'appli, le plus léger est proposé par défaut**
  (sa décision, 27 déc. 2026) : `whisper-small-q5`, 190 Mo. Le choix est offert dès la première
  utilisation (panneau « pas installé »), pas seulement dans les réglages.
- Le texte dicté est **inséré dans la saisie, jamais envoyé** tout seul.

```
 Client Rust                                   Serveur Node
 ┌──────────────────────────────┐             ┌───────────────────────────────────┐
 │ core/src/speech.rs           │  WAV 16 kHz │ utils/speech/ (catalogue, install.,│
 │  état de la dictée, bouton,  │ ──────────▶ │  moteur) · endpoints/speech.js    │
 │  trait Microphone            │ ◀────────── │                                   │
 │ app/src/platform/audio.rs    │    texte    │ utils/media/ : extraction, puis   │
 │  WASAPI (seul unsafe)        │             │  transcription ; outil Read       │
 │ HectorLLM.exe --media-extract│ ◀────────── │  (processus enfant)               │
 └──────────────────────────────┘             └───────────────────────────────────┘
```

## 1. Serveur : `/api/speech` (`server/endpoints/speech.js`, `server/utils/speech/`)

### 1.1 `GET /api/speech/status`
```json
{ "supported": true, "reason": null, "ready": false,
  "engine": { "installed": false, "version": "b5907", "size": 9168428 },
  "models": [ { "id": "whisper-small-q5", "label": "Whisper Small", "description": "…", "size": 190085487,
                "installed": false, "recommended": true } ],
  "model": "whisper-small-q5", "language": "auto",
  "download": null }
```
- `supported` : Windows x64 ; sinon `reason` en français.
- `models` : du plus léger au plus lourd. `recommended` : vrai pour un seul, le plus léger du
  catalogue (calculé d'après la taille). Il veut dire « proposé par défaut » : l'interface écrit
  « Le plus léger », pas « Recommandé ».
- `model` : modèle choisi (réglage), à défaut le premier installé, à défaut le plus léger.
  `ready` : moteur et modèle choisi installés.
- `download` : `{ "model": "<id>", "state": "downloading"|"verifying"|"extracting"|"error", "received", "total", "error" }`
  pendant une installation (`received`/`total` : moteur et modèle ensemble), `null` au repos.

### 1.2 Installation
- `POST /api/speech/install` `{ "model": "<id>" }` → 202 + le même objet que `status`. Télécharge
  le moteur s'il manque, puis le modèle (`.part`, empreinte sha256 et taille vérifiées avant de
  prendre son nom), dans `<données>/speech/{engine,models}/`. Espace disque vérifié avant. Une
  installation à la fois (409 sinon). Le modèle installé devient le modèle choisi.
- `POST /api/speech/cancel` → `status` (fichiers partiels effacés).
- `DELETE /api/speech/models/:id` → `status`.
- `PATCH /api/speech` `{ "model"?, "language"? }` → `status` (réglage `speech` de `models/setting.js`).

### 1.3 `POST /api/speech/transcribe?language=auto|fr|en|…[&live=partial|final]`
Corps `audio/wav` (PCM 16 bits, mono, 16 kHz ; 64 Mo au plus) →
`{ "text": "…", "segments": [{ "start": 0, "end": 5.04, "text": "…" }], "language": "fr"|null, "durationMs": 8200, "elapsedMs": 900 }`
(`start`, `end` : secondes). `live` : extrait d'une dictée, aperçu pendant l'écoute ou fin ; le
modèle reste chargé pour le suivant, et le moteur passe avant les autres programmes.
409 `{ "error": "…", "code": "not_installed" }` si le moteur ou le modèle manque. Audio vide ou
silencieux : `text` vide, pas d'erreur. Client parti : le processus est arrêté. Le WAV temporaire
est effacé dans tous les cas (s'il reste après un arrêt brutal du serveur, il l'est au lancement
suivant) ; ni l'audio ni le texte ne vont dans un journal.

`POST /api/speech/warm` → 204 : une dictée commence, le modèle se charge pendant les premiers mots.
Sans effet si rien n'est installé ou si le modèle choisi ne reste pas chargé.

### 1.4 Module (`server/utils/speech/index.js`)
`status()`, `ready()`, `transcribeFile(wavPath, { language, signal, onProgress }) → { text, segments: [{ start, end, text }], language, durationMs }`
(secondes ; un modèle sans horodatage rend un seul segment par morceau d'audio). `HECTOR_SPEECH_FAKE=<script.js>`
remplace le moteur dans les tests.

### 1.5 Catalogue (identifiant, fichier, octets, sha256)
| id | url | octets | sha256 |
|---|---|---|---|
| `whisper-small-q5` (par défaut) | `https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin` | 190085487 | `ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb` |
| `parakeet-v3-q4k` | `https://huggingface.co/ggml-org/parakeet-GGUF/resolve/main/ggml-parakeet-tdt-0.6b-v3-q4_k.bin` | 415611879 | `8b205b8b39c6535e153de6fb11c51db46125d45c4f16ba496fe41a0fe71b885e` |
| `whisper-turbo-q5` | `https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin` | 574041195 | `394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2` |

Moteur : `https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip`.

### 1.6 Modèle gardé chargé (`server/utils/speech/warm.js`)
`parakeet-cli` charge son modèle une fois, puis lit ses fichiers l'un après l'autre. Il reçoit
200 paires de noms : une barrière (tube nommé de Windows), puis un WAV qui n'existe pas encore. Il
attend à la barrière, modèle chargé ; un extrait arrive, le WAV est écrit, la barrière s'ouvre.
- Un extrait de 5 s : environ 0,3 s, contre 1 à 2,5 s avec un processus neuf.
- Le programme s'arrête 30 s après le dernier extrait, et au changement ou à la suppression du
  modèle. Entre deux extraits il ne calcule pas : une autre transcription (vidéo) peut passer.
- Demande abandonnée : l'extrait en cours a 3 s pour finir, sinon le programme est arrêté.
- Il s'est arrêté tout seul : l'extrait est repris par un processus ordinaire.
- `whisper-cli` écarte au lancement les fichiers qui n'existent pas : avec un modèle Whisper,
  chaque aperçu est un processus, et le texte avance plus lentement.
- Priorité au-dessus de la normale : un modèle de langage qui occupe tous les cœurs rendait la
  dictée cent fois plus lente (5 s de parole : plus de 25 s, contre 0,25 s).

## 2. Client : dictée

- Bouton micro à droite de la saisie, avant « Envoyer », dans le Chat et Hector Code (même
  widget, `hector_core::speech`). Raccourci **Ctrl+Maj+D** : commence, puis termine et transcrit.
- États : repos ; **pas installé** (petit panneau : ce que c'est, « tout reste sur votre
  ordinateur », la liste des modèles avec leur taille et une phrase chacun, le plus léger déjà
  choisi, « Installer » / « Annuler », progression) ; **écoute** (niveau du micro
  animé, durée, « Terminer », « Annuler » ; Échap annule) ; **transcription** ; **erreur** en une
  phrase, avec quoi faire (aucun micro, accès refusé par Windows, moteur absent).
- Le texte s'écrit à la place du curseur (espace ajoutée si besoin) pendant l'écoute, et sa fin,
  qui peut encore changer, est plus pâle. Toute la dictée est une seule étape d'annulation ;
  l'annuler (Échap) rend la saisie d'avant.
- Durée maximale d'une dictée : 10 min (arrêt et transcription d'office). Changer de discussion
  ou de mode pendant l'écoute l'annule ; pendant la transcription, le texte va à la saisie d'où il
  vient, ou est abandonné si elle n'existe plus.
- Micro : `trait Microphone` (core) installé par la coquille, comme `computer::Computer` ; WASAPI
  en mode partagé, converti en 16 kHz mono. Le micro n'est ouvert que pendant l'écoute.
- Réglages › **Voix** : modèle (installer, choisir, supprimer), langue (automatique, français,
  anglais…), micro (défaut de Windows ou un appareil, préférence locale), essai du micro.

### 2.1 Au fil de la parole (`core/src/speech/live.rs`, `draft.rs`)

- Un aperçu à la fois : au moins 0,8 s d'audio, 0,5 s de nouveau où quelqu'un parle, puis un répit
  de la moitié de la durée du précédent (0,2 s au moins). Deux échecs de suite : plus d'aperçu, la
  dictée se transcrit à la fin.
- À partir de 8 s, les phrases finies depuis 1,5 s se figent, et la suite repart après elles. À
  20 s sans fin de phrase, coupe d'office à l'endroit le plus calme entre 10 et 20 s.
- À la fin, seul ce qui n'est pas figé est transcrit (`live=final`), et remplace l'aperçu. En cas
  d'échec, les phrases figées restent et « Transcrire à nouveau » donne la suite.
- L'utilisateur écrit autour du texte dicté : sa frappe et son curseur restent en place. Il corrige
  le texte dicté lui-même : ce texte est à lui, et la suite vient après.

## 3. Lecture audio et vidéo (`Read`)

- Extensions : `mp3 wav m4a aac ogg opus flac wma` et `mp4 m4v mov mkv webm avi wmv`.
- Extraction par `HectorLLM.exe --media-extract <entrée> <dossier> [--start s] [--end s] [--frames n]`
  (Media Foundation, aucun téléchargement) : écrit `audio.wav` (16 kHz mono) et `frame-NN.jpg`
  (côté long 1024 px au plus), et sur la sortie standard un JSON
  `{ "durationMs", "hasAudio", "hasVideo", "width", "height", "frames": [{ "file", "timeMs" }] }`.
  Code de sortie non nul + `{ "error": "…" }` en cas d'échec. Le client donne son chemin au serveur
  par `HECTOR_CLIENT_EXE`. À défaut, ou si Windows ne sait pas lire le format : `ffmpeg` du PATH.
- Résultat pour le modèle : durée, dimensions, transcription horodatée `[mm:ss]`, et pour une
  vidéo des images réparties (budget d'images de `pdf.imageBudget`). Paramètre `time` (« 1:00-3:30 »)
  pour un extrait ; au-delà de 30 min sans `time`, seulement le début, et le dire.
- Reconnaissance vocale pas installée : durée et images quand même, et une phrase qui dit au modèle
  que l'utilisateur peut l'installer dans Réglages › Voix.
- Transcription gardée en cache (chemin, taille, date, modèle, langue, extrait) dans `<données>/speech/cache/`.

MP3 à débit variable sans index et AAC nu : durée mesurée et lecture depuis le début, jamais
d'après le débit annoncé. Si le son finit plus de 5 s avant la fin de la partie lue, le résultat
le dit (« The sound stops at … »).
