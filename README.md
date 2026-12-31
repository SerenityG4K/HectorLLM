<img src="client/app/assets/icon.png" width="96" alt="Hector Buddy, the HectorLLM mascot">

# HectorLLM

HectorLLM is a Windows application for talking to the language models that run on your own
computer, through **LM Studio**, **Ollama** or **llama.cpp**. It also includes
**Hector Code**, a programming agent in the style of Claude Code that reads and edits the
files of a folder you choose.

![The chat, dark theme: a reply with a block of Python code and a table](docs/images/chat.png)

[Installation](#installation) · [Using the chat](#using-the-chat) ·
[Hector Code](#hector-code) · [Model providers](#model-providers) ·
[Architecture](#architecture) · [Development](#development) · [License](#license)

The interface is in French. This README gives each label as it appears in the application,
with its meaning in English.

## What it does

- **Chat** with your local models: replies appear as they are written, with formatted text,
  tables, highlighted code and charts. Several conversations can answer at the same time.
- **Attached files**: PDF, Word, spreadsheets, presentations, e-mails, code and images.
- **Hector Code**: an agent that reads and edits code, runs commands, uses a browser and a
  terminal, and asks before acting, depending on the permission mode you choose.
- **Tools for the model**: web search without an API key, page reading, memory, calculations
  in a sandbox, scheduled tasks, and connectors to services such as Notion, Linear or GitHub
  (MCP).
- **Dictation**: speech is recognised on your computer.
- **Your model server stays in charge**: by default HectorLLM sends no temperature, no reply
  length and no context size.

Conversations, memory and settings stay on your computer. Requests leave it when you use a
web tool, a connector or a cloud provider, when you download a dictation model, and when
HectorLLM asks GitHub whether a new version exists (this check can be turned off). The cloud providers (**Claude**, **GPT** and
**Gemini**, with your own API key) are optional, and Hector Code can also use your
**Claude subscription** through the official Claude Code.

![Hector Code: a request, the change made to a file and the result of the tests](docs/images/hector-code.png)

## Installation

You need Windows (64-bit, x64) and a model server: [LM Studio](https://lmstudio.ai/),
[Ollama](https://ollama.com/) or
[llama.cpp](https://github.com/ggml-org/llama.cpp). No version is published for macOS or
Linux.

1. Open the [latest release](https://github.com/SerenityG4K/HectorLLM/releases/latest) and
   download `HectorLLM-<version>-windows-x64.zip` (about 110 MB).
2. Extract it into a folder of your own, outside `Program Files`: updates replace the files
   in place, without administrator rights.
3. Run `HectorLLM\HectorLLM.exe`. Node.js is in the archive: you do not need to install it.
4. On first launch, an assistant asks for a model server, a default model and your first
   name. « Configurer plus tard » (Set up later) skips the model. Everything can be changed
   afterwards in **Réglages** (Settings), from the user area at the bottom of the sidebar.

`HectorLLM.exe` is not code-signed. Each release comes with the SHA-256 fingerprint of its
archive (`.sha256` file); to compare it with your download, in PowerShell:

```powershell
Get-FileHash HectorLLM-<version>-windows-x64.zip
```

For Hector Code, [Git for Windows](https://git-scm.com/download/win) is recommended: it
provides the `Bash` tool and what the Git panel needs. Without it, Hector Code uses
PowerShell. The integrated browser panel needs the Microsoft Edge WebView2 Runtime.

### Connect a model server

| Server | Start it | Address used by default |
| --- | --- | --- |
| LM Studio | load a model, then start the local server | `http://127.0.0.1:1234/v1` |
| Ollama | `ollama serve` if Ollama is not already running, then `ollama pull llama3.2` | `http://127.0.0.1:11434` |
| llama.cpp | `llama-server -m model.gguf` | `http://127.0.0.1:8080/v1` |

« Tester la connexion » (Test the connection) checks the address. Tools and Hector Code need a
model that supports function calling.

### Context window for Hector Code

Hector Code's instructions and tools take about 28,000 tokens before your first message.
Load the model with a context window of **64k tokens or more**; with 32k, the conversation is
summarized almost at once. The size is chosen in the model server, not in HectorLLM:

- **LM Studio**: the context length, when you load the model;
- **Ollama**: the context length in its settings, or `OLLAMA_CONTEXT_LENGTH=65536` in the
  environment of `ollama serve`;
- **llama.cpp**: `llama-server -c 65536` (divided between the slots if you use `--parallel`
  without `--kv-unified`).

A larger window uses more memory. The chat alone works with less.

### Updates

When a new version is out, a card appears at the bottom of the sidebar. Click
« Installer » (Install) and HectorLLM does the rest: it downloads the version, checks its
SHA-256 fingerprint, then closes and reopens in the new version.

- Nothing is cut short: the restart waits for running sessions, replies and commands, for
  the preview servers Hector Code started (the card names them), and for a message you have
  started to write. « Installer maintenant » (Install now) skips
  the wait, « Plus tard » (Later) cancels.
- The same button is in **Réglages › Mises à jour** (Settings › Updates), with the release
  notes.
- HectorLLM asks GitHub for its latest version when it opens, then at most once every
  12 hours. Only that question is sent; the check can be turned off in the same tab.
- The previous version stays in `HectorLLM\.previous\`. If the replacement fails, it
  is put back in place and started again.
- Your data (`~/.hectorllm`) is never touched.

To uninstall, delete the `HectorLLM` folder. Your data is in `%USERPROFILE%\.hectorllm` and the
interface preferences in `%APPDATA%\HectorLLM`: delete them too if you no longer want them.

## Using the chat

Replies are streamed token by token; the **Stop** button interrupts them at once.
Conversations are saved in SQLite on the server. When the model runs a tool, the call
appears in the chat with its result or its error.

- **Parallel conversations**: each conversation answers on its own, and the sidebar
  shows which ones are working. While a reply is being written, a new message joins its
  conversation's **queue** and is sent at the end of the turn — or right away with
  « Envoyer maintenant » (Send now), which **cuts** the current reply, like Stop, and sends
  the message at once. The model sees what it had already written. Hector Code sessions work
  the same way, commands (`/`, `!`, `#`) included.
- **Model**: the button under the input box shows the model that will answer and opens the list
  of all your providers' models. The choice applies from the next message, in this conversation
  and the following ones.
- **Search** (`Ctrl+F`): finds words in the titles and messages of all your conversations,
  ignoring accents and case, and opens the conversation at the message found.
- **Long conversations**: when a conversation approaches the model's context limit, its
  beginning is summarized for the model. Your messages stay on screen, and a separator shows
  where the summary stops; click it to read the summary.
- **Reply to part of a message** (chat and Hector Code): select a passage, then
  right-click it and choose « Joindre comme contexte » (Attach as context). The same
  button also appears in the message's actions, and the menu also offers « Copier »
  (Copy). The excerpt is attached as context, as a card above the input box (the cross
  removes it; several excerpts can be attached). It is sent with your question, which
  the model reads as a reply to that passage, and the bubble shows it again as a card.
  In Hector Code, a « / », « ! » or « # » command is sent on its own: the excerpt waits
  for the next request.
- **Image and video viewer** (chat and Hector Code): images and videos the AI hands
  over appear as thumbnails, and a click opens them over the application. The same viewer
  opens screenshots, images you attached, and image or video paths quoted in a Hector Code
  reply.
  - Images: PNG, JPEG, GIF and animated WebP, BMP, SVG, plus what Windows can preview
    (HEIC, AVIF, TIFF…). Zoom with the wheel or `+` `−` `0`, drag to move, double-click for
    actual size.
  - Videos: played inside the window by Windows itself (MP4, MOV, MKV, WebM, AVI…,
    depending on the codecs installed), with sound, speed, loop and full screen. A video
    Windows cannot read can be opened in another application.
  - Keyboard: `←` `→` or `Page Up`/`Page Down` for the previous and next file (`←` `→` move
    by 5 seconds in a video), `Space`, `M` (sound), `F` (full screen), `Esc`.
- **Dictation** (chat and Hector Code): the microphone button of the input box or
  `Ctrl+Shift+D`; `Esc` cancels. The text is written at the cursor while you speak and is never
  sent on its own. The first time, a panel offers three models to download (whisper.cpp and
  Parakeet); recognition then runs on the processor of the server's machine, without any
  online service. Model, language and microphone are in Réglages › Voix (Settings › Voice).
- **Scheduled tasks** (clock icon in the sidebar, or ask the model): a message sent once,
  every hour, every day, on weekdays, every week, every month or according to a cron
  expression, in a new conversation or always the same one. Deadlines missed while the
  application was closed are caught up at startup.
- **Tools menu** below the input box: web search, page reading, memory, scheduled tasks
  and connectors, each toggled in one click.
- **Custom instructions** (Réglages › Instructions): several instructions, each one
  switchable and reserved for the chat, for Hector Code or for both.
- **Dark theme** (Réglages › Apparence — Appearance): light, dark or the Windows theme.
- **Animations** (Réglages › Apparence): transitions between screens, messages that make
  an entrance (a cascade when a conversation opens, a bubble that blooms when sent), a
  reply written at a smoothed pace, highlights that glide to the chosen item, menus and
  windows that bloom, a soft ripple from the point where you press any clickable item,
  disclosure chevrons that turn, and unfolded content that slides in with a fade.
  « Système » follows Windows' animation setting; « Réduites » (Reduced) puts
  everything straight in place.
- **Hector Buddy**: the mascot, a small creature that follows you around the app: on the
  message box, on the windows you open, on its own little island on the welcome screens.
  It looks up while the model thinks, taps while it works, hops when Hector waits for your
  answer and celebrates a finished reply. When nothing happens, it reads a book or plays on its
  handheld console, then falls asleep. It dresses for
  **winter** (woolly hat, snowflakes, hot chocolate) and for **summer** (straw hat,
  sunglasses, surfing). Click to pet it, click twice for a somersault, rub it and it purrs,
  pick it up, throw it along the edge, right-click to hide it; it catches the files you drop
  and sends your message off as a paper plane. Outfit in Réglages › Apparence. It never speaks
  and never calls the model.
- **Snow**, from December to February: a short snowfall now and then, behind the messages. It
  settles on the message box, where Hector Buddy digs, sleds, throws snowballs and builds a
  snowman. The snow has its own little physics: run the pointer along the box to roll a ball,
  grab it and throw it at him (he throws back). A really big one buries him, and he climbs out
  of the heap. Stack two balls and he comes to finish your snowman. Off switch in Réglages › Apparence.
- **A loaded screen stays smooth**: long conversations and long Hector Code sessions
  only draw what is near the visible area (when no screen reader is running), and at
  rest the interface no longer asks for any frame.

## Hector Code

Switch to **Code** (at the top of the sidebar), then **Nouvelle session** (New session):
choose a folder and an **engine**. For a question, an experiment or a throwaway script,
**Sans dossier** (No folder — in the same dialog, or « Session sans dossier » on the home
screen) creates a session that works in an empty space of its own, kept in HectorLLM's
data and deleted with it; these sessions are grouped under « Sans dossier ».
The sidebar groups sessions by folder. On hover, a session's trash icon deletes it; a
folder's trash icon (or the Delete key on its header) removes the folder from the list
with all its sessions, after an in-place confirmation. The folder's files are never
touched. A dot gives the state of each session: grey while it works, orange while it
waits for your answer (permission, question, plan), blue when it finished while you
were elsewhere (it clears when you open the session); a collapsed folder shows the most
urgent state of its sessions.

- **Hector**: the model chosen among your providers (local or cloud), with Hector Code's
  tools, recreated from Claude Code:
  - files and code: `Read`, `Write`, `Edit` (one edit, or several in the same file with
    `edits`), `NotebookEdit`, `Grep`, `LSP` (if a language server is installed). To list
    a folder or find files by name, the model writes its own shell command (`ls`,
    `find`, `Get-ChildItem`): `LS` and `Glob` were removed, and `MultiEdit` became an
    alias of `Edit`. `Read` also reads images, and reads PDFs the way a reader does: the
    text and the image of each page (`pages: "1-5"`, at most 20 pages per call; required
    beyond 10 pages), with blank pages flagged. Page images are limited to about 30 % of
    the model's context;
  - integrated browser (the globe button in the header, or headless Edge when the window
    is closed): `BrowserNavigate`, `BrowserReadPage`, `BrowserFind`, `BrowserAction`
    (clicks, typing, screenshots), `BrowserFormInput`, `BrowserPageText`,
    `BrowserListen` (what is said in the page's video or audio, with times: YouTube,
    podcasts, live streams; needs the voice model of Réglages › Voix),
    `BrowserJavascript`, `BrowserConsole`, `BrowserNetwork`, `BrowserResize`,
    `BrowserTabs`, `BrowserBatch`, and `PreviewStart`/`PreviewStop`/`PreviewList`/
    `PreviewLogs` for the project's development server. Hector uses it to check an
    interface visually and for pages built with JavaScript (WebFetch and `curl` send it
    there when a page comes back empty or as a waiting page);
  - commands: `Bash`, `PowerShell` (Windows), `Monitor`, and for background tasks
    `TaskOutput` / `TaskStop`: when a background task ends, Hector is notified, and an
    idle session wakes up on its own;
  - integrated terminal, mostly for TUIs and interactive programs (see "Integrated
    terminal" below): `TerminalRun` (starts a program you can see: menu, prompt, vim,
    htop, REPL, dev server), `TerminalTabs` (drives it from the keyboard: arrows, Enter,
    Tab, Esc, Ctrl+C…; lists, opens, interrupts and closes tabs) and `TerminalRead`
    (reads the screen of a program, or of what you started);
  - computer control, on Windows (see "Computer control" below): `ComputerAccess` (asks
    for access to apps), `ComputerApps` (windows, apps, opening, foreground, screens),
    `ComputerReadScreen` (accessibility tree of a window, with references) and
    `ComputerAction` (screenshots, clicks, typing, keys, scrolling, clipboard);
  - organisation: `TodoWrite` or `TaskCreate`/`TaskGet`/`TaskList`/`TaskUpdate`,
    `AskUserQuestion`, `EnterPlanMode`, `ExitPlanMode`, `CronCreate`/`CronList`/
    `CronDelete` and `/loop` (scheduled tasks), `EnterWorktree`/`ExitWorktree`;
  - agents: `Agent` (Explore, Plan and general-purpose sub-agents, and your own in
    `.hector/agents/`, in the foreground or in the background), `SendMessage`,
    `ListAgents`, `Workflow`;
  - and also `WebSearch`, `WebFetch`, `Skill` (skills in `.hector/skills/<name>/SKILL.md`,
    compatible with `.claude/skills`), `ToolSearch`, `PushNotification`, `SendUserFile`,
    `ReportFindings`, `REPL` (off by default) and the tools of MCP servers
    (`Réglages › Hector Code`, the project's `.mcp.json` once you agree, and your
    connectors: see "Connectors"). Hector can also add, change, remove, enable or test an
    MCP server or a connector itself (`McpConfig`): each change is put to you, and the
    server's tools can be used in the same turn.
- **Claude Code · abonnement** (subscription): your **official Claude Code** (installed
  on the machine), with your Claude Pro/Max subscription. HectorLLM runs it in the
  background in the session's folder and shows its work in the same interface
  (transcript, permission requests, questions, plan, tasks, rewind). HectorLLM never
  reads, stores or sends your credentials: you sign in within Claude Code itself (the
  **Se connecter** button — Sign in — opens `claude auth login` in a terminal).
  Requirement: [Claude Code installed](https://code.claude.com/docs/en/setup).

In both cases:

- **Permission modes** (selector in the header, `Shift+Tab`, `/mode`):
  *Normal* (asks before edits and unsafe commands), *Auto*,
  *Plan* (read-only, then a plan to approve), *Sans permissions* (No permissions:
  everything except your deny rules). A change during a turn applies at once,
  including to a request already on screen.
- **Auto mode** (like Claude Code's auto mode): edits to the project go through
  directly; any other action that would be put to you is judged by a classifier
  (Réglages › Hector Code › *Modèle du mode Auto* — Auto mode model — by default the
  session's model), which allows it or blocks it with a reason. A blocked action is not
  cut off: it is put to you as in Normal mode, with the reason for the block. Only a
  background agent and a turn sent by an orchestrator, where nobody can answer, see the
  action refused; the model then receives the reason. *Vérification des verdicts*
  (Verdict check): a second model, preferably one specialised in decisions, reviews
  each verdict and gives its own; the action runs without you only if both allow it,
  otherwise it is put to you with their reasons. *Aucune vérification* (No check — the
  default): the classifier's verdict applies on its own. While it judges, the call shows
  *Le mode Auto vérifie cette action…* (Auto mode is checking this action); switching mode
  meanwhile applies at once.
- **Requests that wait for you**: when a session asks for permission, asks a question or
  submits a plan while you are elsewhere (another session, Chat, another window), a message
  names the session, and the taskbar button flashes if HectorLLM is not in front.
- **"Always allow" rules** per session or per project, global deny rules
  (Réglages › Hector Code).
- **Project memory**: `HECTOR.md` (or `CLAUDE.md` for the Claude Code engine);
  `#note` adds to it, `/init` creates it.
- **Commands**: `/help`, `/init`, `/review`, `/compact`, `/model`, `/mode`,
  `/rewind`, `/add-dir`, `/export`… and your commands from `.hector/commands/`.
- **Side questions**: `/btw <question>` (or the header button) asks a question about the
  session, even during a turn, without interrupting it or adding it to the conversation;
  the model sees the whole session but has no tools. Answers appear in a panel on the
  right, where questions can follow one another (the last 20 are kept).
  With the Claude Code engine, commands Hector does not know (yours and Claude Code's)
  are passed to it as they are.
- `!command` runs directly in the project's shell; `@` mentions a file, a folder, a
  session, a conversation, an application or a window (see "@ mentions" below).
- **Rewind** (`Esc Esc` or `/rewind`): code and/or conversation.
- Claude Code–style **hooks** (Réglages › Hector Code).

### Git panel

![Hector Code with the Git panel open, light theme](docs/images/git-light.png)

The branch in a session's header (or the **Git** button, `/git`, `Ctrl+Shift+G`) opens a
panel on the right of the conversation. It works with the git installed on your computer,
your configuration and your credentials; HectorLLM stores none of them.

- **Changes**: every modified file with its diff. Tick the files to commit, or commit
  everything. The ✦ button has the session's model write the message.
- **Push and pull**, with a choice between merge and rebase when both sides have new
  commits. HectorLLM never force-pushes.
- **Branches**: search, switch, create. **History**: every commit with its files and diffs.
- **Conflicts**: the files to fix are listed first, and the model can be asked to fix them.
- Discarding changes, and committing a file that looks like a secret, ask for confirmation.

### Integrated terminal

The **Terminal** button in a session's header (or `Ctrl+²` on an AZERTY keyboard,
`` Ctrl+` `` on QWERTY: the key below Esc; `Ctrl+Shift+²` opens a tab): a panel at the
bottom of the work area, with shell tabs opened in the session's folder.

- **Shells**: PowerShell 7 if it is installed, otherwise Windows PowerShell (the default,
  with your profile), Command Prompt, Git Bash (the ▾ menu next to « + »). The default
  shell is chosen in Réglages › Hector Code, which can also turn the terminal off.
- **In the view**: every key goes to the shell (Tab, arrows, Esc); `Ctrl+C` copies if
  there is a selection, otherwise interrupts; `Ctrl+V` pastes; `Shift+PageUp/PageDown`
  and the mouse wheel scroll through the history; right-click to copy, paste, select
  all or clear. Colours, full-screen programs and program mouse support (vim, htop…)
  are handled.
- **The shells run in the server**, on the same machine as Hector's `Bash`/`PowerShell`
  tools: they survive a reconnection of the window and stop with the server. Closing a
  tab also stops what it started.
- **With Hector**, the terminal is mostly for **TUIs and interactive programs**: in a
  tab of its own, it starts a menu or a prompt (`npm create vite`, `git add -p`), a
  full-screen program (vim, htop, lazygit) or a REPL, then drives it from the keyboard:
  arrows, Enter, Tab, Shift+Tab, Esc, Backspace, Delete, Page Up/Down, F1–F12,
  Ctrl+letter, Alt+letter, and text. It reads the screen after each series of keys:
  cursor and highlighted item (the chosen menu entry, the selected line). The panel
  opens on the tab, and the transcript shows the keys sent (« ↓ ×2 · Entrée ») and the
  resulting screen. For a command where only the result matters, it keeps to
  `Bash`/`PowerShell`.
- It also reads what you started ("look at the error in my terminal"). It writes in
  one of your tabs only if you point it to it. Its commands go through the same
  permissions as `Bash`/`PowerShell`; its keys go through without asking in a program
  it started itself, except a line confirmed with Enter in a shell or an interpreter
  (python, node, ssh…), and with a request in one of your tabs. A « Voir dans le
  terminal » (Show in terminal) block in the transcript brings you back to the tab.
- Requirement: the `node-pty` module (installed with the server's dependencies,
  prebuilt binaries for Windows and macOS). Without it, the panel explains that the
  terminal is unavailable.

### Computer control

On Windows, in the desktop application, Hector Code can see the screen and drive
desktop apps (Paint, Calculator, File Explorer, line-of-business software…) with the
mouse and keyboard. The web goes through the integrated browser, commands and files
through their own tools.

- **Access per app, for the session**: before acting, Hector asks for the apps it
  needs; a card lists them with their level. **Browsers** are **read-only** (visible,
  no clicking or typing); **terminals and editors** (Windows Terminal, VS Code,
  JetBrains…) are **click-only** (left click and scrolling); other apps get **full
  control**. The desktop, the taskbar and the Start menu belong to File Explorer.
  HectorLLM itself can never be driven. Each action checks the app in the foreground
  or under the pointer; a refusal tells the model what to do instead.
- **Reading the screen**: Hector first reads a window through Windows accessibility (UI
  Automation: buttons, fields, menus, with their references), then acts on a reference
  (click, value of a field) or takes a screenshot and clicks at coordinates.
  Screenshots appear as thumbnails in the transcript.
- **Pill**: while it drives, Hector's window shrinks into a pill that stays on top,
  invisible to screenshots, which shows the current action and moves out of the way of
  a click aimed at it. **Arrêter** (Stop — or the **Esc** key of the physical keyboard)
  interrupts the turn; **Agrandir** (Expand) restores the window, and the turn goes on.
- Réglages › Hector Code › « Contrôle de l'ordinateur » (Computer control) turns it
  off. In plan mode, only screenshots and reading are allowed. Outside Windows, or
  without Hector's window, the Computer* tools answer that they are unavailable.

## @ mentions

In the chat as in Hector Code, `@` opens a menu to point to:

- a **file** or a **folder**, in the project or anywhere (`@C:\…`, `@~/…`; `@"` allows
  names with spaces, `Tab` enters a folder, `Enter` picks it);
- a **Hector Code session** or a **conversation**: their latest exchanges are attached
  to the message;
- an **application** from the Start menu: the model receives what it needs to launch it;
- an **open window**: it is captured when the message is sent and attached as an image
  (the thumbnail appears in the message; a minimised window cannot be captured).

The message on screen keeps the text you typed; the content of the mentioned items is
added for the model only. In Hector Code, a project file is not copied: the model reads
it itself. In the chat, files and folders are looked up on the application's machine: a
mentioned file is sent with the message as an attachment (see below), and a folder is
listed by the application.

## Files attached to the chat

The paperclip, a drag and drop onto the window or `Ctrl+V` (images) attach files to the
message. What the chat can read:

| Family | Formats |
| --- | --- |
| Text and code | any text file (UTF-8, UTF-16, Windows-1252…): code, Markdown, CSV, JSON, YAML, XML, logs… |
| PDF | text page by page; a scanned PDF (no text) is sent as images of its first 8 pages |
| Word | `.docx` (headings, lists, tables, links, notes, comments), `.doc` 97-2003, `.rtf` |
| Spreadsheets | `.xlsx`, `.xls` 97-2003, `.ods`: each sheet as CSV (dates and formulas computed, hidden sheets flagged) |
| Presentations | `.pptx`, `.ppt` 97-2003, `.odp`: slides in order, tables, speaker notes |
| OpenDocument | `.odt`, `.ods`, `.odp`, `.odg` and their flat versions (`.fodt`…) |
| Other | `.eml` / `.msg` e-mails, `.epub` books, `.ipynb` Jupyter notebooks, HTML pages, the listing of a `.zip` archive |
| Images | PNG, JPEG, GIF, WebP, BMP (TIFF, AVIF… converted): for a vision model |

Audio, video and unknown formats are attached without content: the model only knows
their name and size. Each file goes to the server as soon as it is attached; its chip
says what was extracted from it (« PDF · 12 pages ») or why it could not be. Sending
waits until every file is ready. At most 100 MB per file, 20 attachments per message.

The model receives the extracted text with the message (40,000 characters per file,
100,000 per message). Beyond that, it reads the rest with the `view` tool when the chat
tools are enabled (Réglages › Outils, « Fichiers » — Settings › Tools, Files), otherwise
it says it only saw the beginning. Files are stored in the conversation (`uploads/`):
the message bubble offers them for download, a fork takes them along, deleting the
conversation deletes them.

The chat never reads a machine's disk: the application sends the file's bytes, and the
server never receives a path. The application can therefore run on a different computer
from the server.

## Files attached in Hector Code

Hector Code is an agent that works on this machine: an attached file (the « Joindre un
fichier » paperclip — Attach a file — or drag and drop) **points to where it is**;
nothing is copied.

- **An image** appears as a thumbnail above the input box, and its path shows on hover.
  The model sees a reduced copy (1568 px at most) and receives the path of the original
  file, to copy, move or read it again.
- **Another file** (PDF, archive, document…) becomes a mention
  `@"C:\…\report.pdf"` at the end of the input. The model only receives the path and
  reads the file with `Read` if it needs to. A dropped folder is mentioned with its
  listing.
- **A pasted image** (`Ctrl+V`) or the capture of a mentioned window has no file. The
  server saves it in `~/.hectorllm/code-attachments/<session>/` and gives its path to
  the model. That folder is deleted with the session.

## Connectors

Like Claude's connectors: link Hector to your services (Notion, Linear, GitHub,
Atlassian, Sentry, Stripe…) or to MCP servers on this machine, once, in
**Réglages › Connecteurs** (Settings › Connectors). Their tools work in the chat
**and** in Hector Code, with a single connection.

- **Add in one click**: a catalogue of about thirty official services (addresses checked
  against the vendors' documentation). One click on a service adds it, opens its sign-in
  page in your browser and, when you come back, the entry switches to « Connecté »
  (Connected) and HectorLLM comes back to the foreground (the browser tab tries to close
  on its own). Or a **custom connector**: the address of a remote MCP server (Streamable
  HTTP, with automatic SSE fallback), or the command of a local MCP server (stdio,
  environment variables).
- **Gmail, Google Drive, Google Calendar**: Google only accepts declared applications
  (neither automatic registration nor a client given by address). The first time,
  HectorLLM offers **Google access**: the « Ouvrir la configuration Google » (Open Google
  setup) button leads to Google's quick setup (one page: you sign in, name the access,
  type "Desktop app"), then you paste the client ID and secret it shows. That access then
  serves every Google service, in one click. It only works for your account; Google may
  show "unverified app", which is normal for personal access. A service that lists its
  tools without an account but requires a token to call them (Gmail) stays
  « Connexion requise » (Sign-in required) until the account is connected.
- **Connecting an account**: OAuth 2.1 following the MCP specification (discovery of the
  authorization server, dynamic registration of HectorLLM as a desktop application,
  PKCE). « Connecter » (Connect) opens the service's page in your browser; when you come
  back, the entry switches to « Connecté » on its own. Tokens stay on this machine (never
  sent back to the interface) and are refreshed without you. A service that only accepts
  declared applications (Asana, HubSpot, Box…) asks for a client ID: declare the redirect
  address shown in Modifier › Avancé (Edit › Advanced) with that service
  (`http://localhost:3001/api/connectors/oauth/callback`). A service with an API key
  (GitHub, Google Maps…) takes it in a header.
- **Permissions**: each tool is « Toujours autoriser » (Always allow), « Demander à
  chaque fois » (Ask every time) or « Ne jamais autoriser » (Never allow). By default,
  read-only tools (declared as such by the server) run on their own and the others ask
  for your approval. In the chat, the reply pauses on a card — **Autoriser une fois /
  Toujours autoriser / Refuser** (Allow once / Always allow / Deny) — with the call's
  parameters; a scheduled task cannot ask, so it refuses these tools. In Hector Code,
  "Always" runs without asking and "Ask" goes through the usual permissions (plan mode
  included).
- **Availability**: each connector serves the chat, Hector Code or both; the chat's
  **Outils** (Tools) menu turns them on and off in one click.
- The model discovers their tools on demand (`tool_search` in the chat, `ToolSearch` in
  Hector Code): they are named `mcp__<connector>__<tool>`.
- **Added by Hector**: ask "add the Linear connector" or "connect this MCP server:
  https://…", and Hector adds it itself (chat tools `connector_list`, `connector_add`,
  `connector_update`, `connector_remove`, `connector_connect`; `McpConfig` with the
  `connector` scope in Hector Code). Every addition, change or removal is put to you on a
  card first (« Ajouter / Refuser »: Add / Deny), showing the address or command, the
  names of the headers or variables (never their values) and where it will be available.
  If the service needs your account, its sign-in page then opens in your browser and
  Hector waits for you: its tools work in the same reply. The chat only adds remote
  connectors (an address); a local one (a command on this computer) goes through Hector
  Code or the settings. A scheduled task cannot add any (nobody to approve).
- **Long calls**: a tool call (video generation, rendering, compilation…) can last as
  long as it needs, even without news from the server. Only « Arrêter » (Stop)
  interrupts it, or a limit you set with the `MCP_TOOL_TIMEOUT` environment variable (in
  milliseconds, as in Claude Code; by default ≈ 28 h). The same holds for Hector Code's
  MCP servers.

The former MCP servers of the « Outils du chat » (Chat tools) tab are converted into
connectors on first startup (reserved for the chat, writes refused if they were).

## Orchestrator mode (MCP)

An external agent (Claude Code, Codex…) can drive Hector Code: create sessions, send
messages to the model, read the transcript and the project's files. Turn it on in
Réglages › Hector Code › **Mode orchestrateur** (Orchestrator mode): the client then
opens a local MCP gateway (`http://127.0.0.1:3002/mcp` by default) that relays to the
server. The **Copier le prompt d'installation** (Copy the installation prompt) button
gives a text to paste into your agent: it adds the "hector" MCP server itself and checks
the connection. For an agent without HTTP: `HectorLLM.exe --mcp-stdio`. The
orchestrator's messages appear in a separate bubble, under its name.

**An orchestrator does not have your powers.** It drives the model; it does not command
your machine:

- **no integrated terminal** in the turns it sends, and no `!` input (it would go
  through without any check): the server refuses them, whatever the permission mode;
- **commands are judged, destructive ones flagged**: the model runs its commands
  (`Bash`, `PowerShell`) to build, test and check its work, according to the permission
  mode; in Auto mode, the classifier judges those that would require approval, and your
  command allow rules do not exempt it from this. A destructive command (deleting what
  the session did not create, `git reset --hard`, a force push…) is flagged and refused
  at once: neither a rule, nor a hook, nor the classifier lets it through, and the turn
  goes on without it (the model leaves it to you in its report, instead of waiting for
  an answer nobody would give in your absence). Files the session created itself
  (throwaway scripts, test databases) can still be deleted. If the classifier gives no
  verdict, the call is refused the same way;
- **nothing scheduled**: it cannot create a scheduled task or a wake-up (the turn
  triggered later would no longer be its own and would get back all the rights);
- **mode capped at Auto**: it creates its sessions in "Auto", cannot switch them to
  "Sans permissions", and if *you* put the session in "Sans permissions", its turns
  still come down to "Auto";
- **it approves nothing on its own**: allowing a call, answering a question and approving
  a plan remain yours, in the window. It can refuse (with a comment for the model) and
  interrupt, nothing more;
- **the model knows where the request comes from**: each orchestrator message carries a
  reminder saying so, and the system prompt asks it to take no destructive or
  hard-to-undo action coming from an orchestrator: it leaves the action to you and says
  so in its report; a refusal from the orchestrator is presented to it as such, never as
  yours.

Each MCP call waits at most 55 s, then returns the state of the turn: Claude Code cuts
an MCP tool call after 60 s ("The operation timed out", setting `MCP_TOOL_TIMEOUT`). The
orchestrator then calls `wait_for_turn` again.

The MCP server only listens on the local machine and refuses requests whose `Host` header
is not local (protection against DNS rebinding).

## Model providers

Réglages › **Fournisseurs & modèle** (Providers & model): LM Studio, **llama.cpp**,
Ollama, any OpenAI-compatible server, and the **Anthropic**, **OpenAI** and **Gemini**
cloud APIs (an API key from each vendor's console, billed per use). Keys stay in the
local database; the interface only sees their last 4 characters. With a cloud provider,
messages and the content sent to tools leave the machine.

**llama.cpp** (`llama-server`, default URL `http://127.0.0.1:8080/v1`): HectorLLM reads
the server's native routes. Single model (`-m`): its file name without `.gguf` (or
`--alias`). Router mode (`--models-dir`, `--models-preset`): all models with their state,
loaded on demand. The context window is that of one slot (`/props`, so `-c` divided by
`--parallel` without `--kv-unified`), otherwise `-c` from the arguments of a router model
not loaded yet; no route is ever called in a way that would load a model. Reasoning: the
levels the template announces (`chat_template_caps.reasoning_effort_levels`), « Sans »
(None) turns thinking off, « Par défaut » (Default) lets the server's
`--reasoning-effort` and `--reasoning-budget` apply. Past reasoning goes back to its
place in the history (`<think>…</think>`).

With **Ollama**, the context window shown is the one the model is loaded with (4k by default
under 24 GB of VRAM), known after the first message; raise it in Ollama's settings or with
`OLLAMA_CONTEXT_LENGTH`.

The Claude subscription (Pro/Max) does not give an API key: it is used with Hector
Code's **Claude Code · abonnement** engine (see above).

## Inference parameters

By default, HectorLLM **sends no inference parameter** (temperature, top-p, maximum
length…): the model's server (LM Studio, llama.cpp, Ollama) or the API applies its own
settings, with no hidden temperature change and no arbitrary length limit. To set them
from the application, untick **Laisser le serveur du modèle gérer les paramètres** (Let
the model's server manage the parameters) in the Settings.

**Reasoning** (the "brain" button below the input box, in Chat and Hector Code, or
`/effort <level>`): « Par défaut » (Default) sends nothing. The other levels are those
the model accepts, translated into each provider's parameter. With LM Studio, they are
exactly the options it announces for the model (`GET /api/v1/models`: off/on for Gemma 4
or ternary-bonsai, off/low/high/xhigh for Qwen4), sent in `reasoning_effort`. **Keep the
reasoning** (thinking from previous steps and turns sent back to the model): with LM
Studio, the model's **Preserve Thinking** setting in LM Studio decides. LM Studio does
not take it per request, so HectorLLM reads it (the user's setting, then the value in
model.yaml, then the model's template) and applies it. Elsewhere, the choice is made in
the menu: the current turn, the whole session (with `preserve_thinking: true` passed to
the template of llama.cpp and of compatible servers such as vLLM) or never.

**Timeout**: a request to the model is abandoned only if the server sends nothing for
**1000 s** (headers or tokens), instead of Node's default 300 s. A long prompt processed
on a GPU that is already busy can take several minutes before its first token. The error
message says so (« n’a rien envoyé pendant 1000 s » — sent nothing for 1000 s). The Stop
button always interrupts at once.

## Chat tools

Turn on **Outils → Autoriser les appels d’outils** (Tools → Allow tool calls), then the
categories you need. Tools are off by default. HectorLLM uses the native function calling
of Ollama and LM Studio; the model must support it. Loading definitions on demand also
targets 8B+ models, without guaranteeing the reliability of every model of a given size.

The catalogue has **39 chat tools**, grouped as follows:

| Domain | Tools |
| --- | --- |
| Web | `web_search`, `web_fetch`, `image_search` |
| History | `conversation_search`, `recent_chats`, `read_conversation` |
| Files | `create_file`, `str_replace`, `view`, `present_files` |
| Memory | `memory_read`, `memory_write`, `memory_append`, `memory_str_replace`, `memory_delete`, `memory_list` |
| External data | `weather_fetch`, `places_search`, `fetch_sports_data` |
| Charts and learning | `chart_display_v0`, `quiz_display_v0`, `recipe_display_v0`, `translation_display_v0`, `step_card_display_v0` |
| Choices and recommendations | `options_card_display_v0`, `comparison_card_display_v0`, `featured_card_display_v0`, `product_carousel_display_v0`, `link_preview_display_v0` |
| Places and travel | `places_map_display_v0`, `places_list_display_v0`, `itinerary_display_v0` |
| Interaction | `message_compose_v1`, `ask_user_input_v0`, `read_me`, `visualize:show_widget` |
| Meta | `tool_search`, `suggest_research`, `end_conversation` |

Besides these: the scheduled-task tools (`schedule_create`, `schedule_list`,
`schedule_delete`), the connector tools (`connector_list`, `connector_add`,
`connector_update`, `connector_remove`, `connector_connect`, see "Connectors"), `run_code`
(JavaScript in a sandbox, without network or disk access) and the browser tools below.

**Built-in browser** (**Outils → Navigateur**, on by default). Hector opens pages in a real
browser, reads them (accessibility tree with refs, or text), takes screenshots, clicks,
types and fills forms: `browser_navigate`, `browser_read_page`, `browser_find`,
`browser_action`, `browser_form_input`, `browser_page_text`, `browser_listen`,
`browser_javascript`, `browser_tabs` (the tools of Hector Code's browser, renamed for the chat). Each
conversation has its own browser: its own tabs, cookies and sign-ins, shown in a column on
the right (globe button next to **Outils**); deleting the conversation closes its tabs and
erases its profile. The first time a site is opened in a conversation, and the first time
Hector acts on a page of a site, a card asks you (**Autoriser** / **Refuser**); local
addresses ask too. The chat never opens local files (`file://`).

The name passed to the protocol for `visualize:show_widget` is `visualize_show_widget`
(colons are not accepted by every backend). The old memory/search names remain compatible
with existing histories. No shell-command or container tool is built in.

### Service configuration

- **Web search**: the engine is chosen in Réglages · Outils du chat (Settings · Chat
  tools). By default — and with nothing to configure — the **built-in meta-engine**
  answers: no API key, no account, no service to host.

  | Choice | What you need to provide |
  | --- | --- |
  | Built-in engines *(default)* | nothing |
  | SearXNG instance | the address of your instance, with `json` allowed in `search.formats` |
  | Brave Search API | a key (`api-dashboard.search.brave.com`) |
  | Tavily | a key (`tavily.com`) |
  | Serper — Google results | a key (`serper.dev`) |
  | Google Programmable Search | a key and the engine ID (`cx`) |

  An engine that is chosen but incomplete is not offered to the model: better that it
  says it cannot search than that it fails at every call. Keys stay in the local
  database and only go to the provider concerned.

  The built-in meta-engine queries the public results pages of DuckDuckGo, Bing, Yahoo,
  Seznam and Brave as a browser would, then merges their rankings by reciprocal rank: a
  page cited by two indexes comes before a page that only one of them puts forward, and
  each result shows the engines that returned it. Up to 10 results, at most 2 per
  domain.

  No engine is indispensable. A search only calls on two at a time, taken from
  different indexes and by how long ago they were last called; the next ones are added
  only if the harvest is too thin. An engine that refuses (429, 403, anti-bot page) is
  quarantined — 2, 5, 15, then 60 minutes — while the others answer in its place; a
  network outage, on the other hand, blames no one. Identical searches are cached for
  5 minutes. As a last resort, Wikipedia search serves as a safety net, restricted to
  articles whose title contains a word of the query: better a clear failure than an
  off-topic source.

  A misdirected engine does not return an error: it returns ten well-formed results
  about something else. Bing, queried without a language hint, thus answered "new
  Kilian perfumes" with definitions of the word "new". The query's language is
  therefore passed to it, and a relevance check then applies to every engine: a result
  must share at least one meaningful word with the query — empty words ("new", "best",
  "price", "date"…) do not count, since a misreading would share them too. An engine
  whose results are all discarded is treated as silent, and the next wave takes over.

  These engines remain third-party services: they see the keywords and the IP address,
  and may throttle an address that insists too much. If you search from a shared
  address, a VPN, or at a sustained pace, an API key gives a regularity that the public
  pages do not guarantee.

  `node server/test/search-preview.js` starts the interface on throwaway data with a
  simulated model that triggers a real search: a way to check the whole path without
  depending on a local LLM.
- **Research loop**: a local model left to itself makes one search, reads ten snippets
  and answers — without opening a single page. Hector steers it elsewhere with three
  converging levers. The small-model system prompt (`<web_research>`, sent by default
  to every model since 18 December 2026; with the `promptProfile` setting at `auto`, a
  cloud or local model of 70B and above receives a version that leaves the research
  effort to its judgement) describes an explicit loop: search, read the two or three
  best pages with `web_fetch`, search again with other words if they are not enough,
  answer citing the pages read. The tool definitions say the same thing at the place
  where the model chooses: `web_search` returns *leads*, `web_fetch` is the check,
  `view` (preloaded) the rest of a truncated page. Finally, each result carries its next
  step in a `next` field — "read before answering", the exact path to pass to `view`,
  and the ready-to-paste Markdown citation for the page read — because that is what the
  model has in front of it when it decides. A call repeated identically in the same turn
  comes back from the cache with a `repeated` field saying so. And because a local model
  sometimes forgets the link even when it has it in front of it, the loop itself adds
  « Sources consultées : … » (Sources consulted) to any reply built on pages read that
  links none of them — the model proposes, the code guarantees. The whole thing fits in
  ~6,000 tokens. `node server/test/research-check.js <loaded-identifier> ["question"]`
  replays the loop on a real LM Studio model with the chat's exact prefix and judges:
  at least one search, one page read, one link to a page read in the reply.
- **Image search**: [Openverse](https://openverse.org/) then
  [Wikimedia Commons](https://commons.wikimedia.org/), with no key. Up to 5 images per
  call, with the link to the source page and the licence when it is known.
- **Web reading**: public HTML and text pages, with no key. The URL must have been given
  in the conversation or returned by a tool. The full extracted text is saved in the
  chat's files; the extract and the links are passed to the model, which can go on with
  `view`. At most 2 MB per page; no PDF, no JavaScript rendering and no signing in to an
  account. Private addresses are refused.
- **Weather**: [Open-Meteo](https://open-meteo.com/en/docs), explicit coordinates,
  current conditions and up to 7 days. The public key-free API has terms and usage
  limits, notably for commercial use; it is not an unlimited free offer for every
  deployment.
- **Places**: [Nominatim / OpenStreetMap](https://operations.osmfoundation.org/policies/nominatim/)
  with no key, with caching and spacing between requests. Text search for places and
  addresses; business coverage varies, no photos provided by default. The
  [Google Places](https://developers.google.com/maps/documentation/places/web-service/text-search)
  connector accepts a key in the settings and returns the available photos with their
  attributions. Quotas and billing depend on the Google account.
- **Sport**: no free provider with restricted coverage is imposed. Use a **multi-sport
  HTTP connector** or MCP tools. The HTTP connector receives a POST with a JSON
  `{ sport, operation, query, league?, season?, match_id? }`, where `operation` is
  `scores`, `standings` or `statistics`, and returns JSON. A Bearer token is optional.
  The API-Football adapter remains available for football only, with a key. Coverage
  always depends on the provider.
- **MCP**: see "Connectors" (Réglages › Connecteurs) — remote servers with account
  sign-in, or local ones. `tool_search` loads their definitions before the call; tools
  that make changes ask for your approval by default.

### Files, memory and interaction

Files are isolated per conversation. `create_file` refuses to overwrite an existing
path; `str_replace` requires a single occurrence. `view` reads lines, folders and
images; files can be downloaded with `present_files`. A fork copies the files in their
current state and rewrites the download links; it does not rebuild their past versions.

The six memory tools work on several Markdown/text files. Only `MEMORY.md` is injected
automatically; the model discovers the others with `memory_list`. Reading respects the
privacy setting. Writing also requires its own switch. Changes are logged and can be
undone, with conflict detection if a file has changed since.
The memory manager gives access to the list of files and to the log.
« Importer une mémoire… » (Import a memory…) retrieves what ChatGPT, Claude, Gemini or
another assistant knows about you: a prompt to paste over there, its reply to paste
here, or an agent's memory files (Claude Code, Codex…). The memory agent files each
memory without duplicates and without deleting anything; the import goes into the log,
and can be undone.

The native widgets offer charts, quizzes/flashcards, adjustable servings, timers,
copyable translations, steps, comparisons, carousels, maps, tabs and draft variants.
Drafts are never sent. Map routes join the coordinates provided; no road routing is
involved. The native client loads neither map tiles nor remote images: the map is drawn
locally (with a link to OpenStreetMap) and images from other sites are replaced by
links. Interactive HTML/SVG first requires `read_me`; it opens in the browser as a local
file, under the same no-network policy as the former sandboxed iframe.

`ask_user_input_v0` suspends the turn; a button or a free-form answer restarts the chat
with the actual choice. `suggest_research` proposes a research task that the user starts
from its card. It runs in the background, can be cancelled and adds a downloadable
report to the chat. Indicative duration 5–10 minutes, 10-minute ceiling, 24 calls;
publishing requires consulting at least two distinct sites. The quality of the summary
and of the citations depends on the model.

`end_conversation` closes the conversation to new messages for good and keeps the whole
history. A fork lets you continue in another conversation. The **Stop** button cancels
the requests in progress; actions already carried out are kept. Regeneration offers the
read-only tools.

## Architecture

A **native Rust client (egui)** on top of a **local Node/Express server**, an architecture
inspired by AnythingLLM and by the local-first spirit of Claude Desktop. All model traffic goes
through the local server.

![stack](https://img.shields.io/badge/Rust-egui_0.37-B7410E) ![stack](https://img.shields.io/badge/Express-4-000000) ![stack](https://img.shields.io/badge/SQLite-better--sqlite3-003B57)

```
client/ (Rust + egui, HectorLLM.exe)  ──REST + SSE──▶  server/ (Express + SQLite)  ──▶  local LLM
        └── starts "node server/index.js" (Windows job) or attaches to :3001
```

- **`client/`** — the native application (Cargo workspace, egui 0.37): one crate per
  domain (`core`, `chat`, `settings`, `code-model`, `code-transcript`, `code`, `gateway`,
  `browser`, `terminal`, `computer`, `app`).
  It starts the server without a console window and stops it when it exits, or attaches
  to a server that is already running (development). Conventions and tests:
  **[client/AGENTS.md](client/AGENTS.md)** (in French).
- **`server/`** — Express: providers as **classes**, **SQLite** persistence,
  REST/SSE endpoints. It can run on its own (`node server/index.js`).

## Development

### Run from source

Requirements: **Node.js 22+** and **Rust 1.95+** (MSVC toolchain on Windows).

```bash
# 1. Install the server dependencies (npm workspaces monorepo)
npm install

# 2. Start a local LLM server, for example:
#    Ollama    -> ollama serve   (then: ollama pull llama3.2)
#    LM Studio -> "Local Server" tab > Start   (http://127.0.0.1:1234)

# 3. Development: server in --watch mode + native client
npm run dev
#    or only the client (it starts the server itself):
npm start
```

**A copy built from source** is never overwritten: the published version is installed next
to it, in the repository's `release\HectorLLM`, and that copy opens.

### Build and test

```bash
npm run build     # client in release mode (client/target/release/HectorLLM.exe)
npm run package   # release\HectorLLM\: HectorLLM.exe + node.exe + server\ (production dependencies)
npm test          # server tests, then client tests (unit + off-screen interface)
```

Data stays in `~/.hectorllm` (or `HECTOR_DATA_DIR`). Interface preferences (Chat/Code
mode, window size…) are in `%APPDATA%\HectorLLM\client.json`. Useful variables:
`HECTOR_PORT` (server port, 3001 by default), `HECTOR_NODE` and `HECTOR_SERVER_DIR`
(forced locations of Node and of the server).

`package` also puts a short `LISEZMOI.txt` in the folder; `client/scripts/package.ps1 -Zip`
adds the archive and its fingerprint.

`npm test` runs the isolated tests (SQLite, memory, files, local and simulated cloud LLM
providers, MCP, search, Hector Code and its Claude Code engine against a fake binary
speaking the same protocol). `npm run test:client` runs the native client's tests.
After building, `node server/test/preview.js` opens a demo server on port 3187, with
temporary data; Ctrl+C closes it and cleans up. The optional check
`node server/test/local-model-check.js <loaded-identifier>` verifies the discovery,
creation and presentation of a file through LM Studio without loading or unloading a
model; `node server/test/research-check.js <loaded-identifier>` does the same for the
web research loop (search, reading, citation). The identifier must be that of a model
that is already loaded: `GET http://127.0.0.1:1234/api/v0/models` gives the state of
each. Simulated tests do not prove the reliability of a real model.

The images of this README come from an ignored test, on made-up data (from `client/`):

```bash
cargo test -p hectorllm --test ui_screenshots -- --ignored
```

### Publish a version

1. Put the same version in `client/Cargo.toml`, `package.json` and
   `server/package.json`.
2. Commit your changes.
3. Run:

   ```powershell
   powershell -ExecutionPolicy Bypass -File client\scripts\release.ps1
   ```

The script:
- builds the package (in `client\target\package`, without touching the running
  application);
- creates the `v<version>` tag;
- publishes the GitHub release with the archive and its fingerprint (`.sha256`),
  through `gh`.

## Documentation

Full architecture, REST/SSE API, and a guide to **adding a provider** or **workspaces**:
**[project.md](project.md)**.

## License

[MIT](LICENSE)
