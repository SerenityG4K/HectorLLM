//! Espace de travail d'une session au-delà de la transcription (contrat des outils) :
//! tâches en arrière-plan (commandes, agents, moniteurs, workflows), worktree isolé,
//! tâches planifiées, notifications de bureau, et serveurs MCP / de langage des réglages.
//!
//! Formes du serveur :
//!  - événement `tasks` et `GET /sessions/:id` (`tasks`) : vue publique du registre
//!    (`server/utils/code/background.js`, `publicView`) ;
//!  - `GET /sessions/:id/tasks/:taskId` : `{ task, output, result }` ;
//!  - événement `worktree` et `session.state.worktree` : `{ path, branch, base?, originalCwd? } | null` ;
//!  - événement `crons` et `session.state.crons` : `[{ id, cron, schedule, prompt, recurring, nextRun, createdAt }]` ;
//!  - événement `push` : `{ title, message }` ;
//!  - `GET /api/code/mcp/servers` et `GET /api/code/lsp/servers`.
//!
//! Lecture tolérante, comme le reste du crate : un champ absent prend sa valeur par
//! défaut, un élément illisible est ignoré.

use serde_json::Value;

use crate::json::*;

fn text(m: &JsonMap, key: &str) -> String {
    match m.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(v) => js_string(v),
    }
}

fn list_of<T>(v: Option<&Value>, f: impl Fn(&JsonMap) -> Option<T>) -> Option<Vec<T>> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).filter_map(f).collect())
}

// ---------------------------------------------------------------------------
// Tâches en arrière-plan

/// Genre d'une tâche en arrière-plan.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum TaskKind {
    /// Commande Bash / PowerShell lancée avec `run_in_background`.
    #[default]
    Shell,
    /// Sous-agent lancé en arrière-plan (outil Agent).
    Agent,
    /// Moniteur (outil Monitor) : surveille une commande ou une adresse.
    Monitor,
    /// Workflow (outil Workflow) : orchestration de sous-agents.
    Workflow,
    Other(String),
}

impl TaskKind {
    pub fn parse(s: &str) -> Self {
        match s {
            "shell" => Self::Shell,
            "agent" => Self::Agent,
            "monitor" => Self::Monitor,
            "workflow" => Self::Workflow,
            other => Self::Other(other.to_owned()),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Shell => "shell",
            Self::Agent => "agent",
            Self::Monitor => "monitor",
            Self::Workflow => "workflow",
            Self::Other(s) => s,
        }
    }

    /// Libellé français (« Commande », « Agent »…).
    pub fn label(&self) -> &'static str {
        match self {
            Self::Shell => "Commande",
            Self::Agent => "Agent",
            Self::Monitor => "Moniteur",
            Self::Workflow => "Workflow",
            Self::Other(_) => "Tâche",
        }
    }

    /// Nom d'icône Lucide (`hector_core::icons`).
    pub fn icon(&self) -> &'static str {
        match self {
            Self::Shell => "terminal",
            Self::Agent => "bot",
            Self::Monitor => "eye",
            Self::Workflow => "list-checks",
            Self::Other(_) => "circle-dot",
        }
    }
}

/// Statut d'une tâche en arrière-plan.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum TaskStatus {
    #[default]
    Running,
    Completed,
    Failed,
    /// Arrêtée (par l'utilisateur ou le modèle).
    Killed,
    Other(String),
}

impl TaskStatus {
    pub fn parse(s: &str) -> Self {
        match s {
            "running" => Self::Running,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "killed" => Self::Killed,
            other => Self::Other(other.to_owned()),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Killed => "killed",
            Self::Other(s) => s,
        }
    }

    /// Libellé français (accordé avec « tâche » : « Terminée », « Arrêtée »…).
    pub fn label(&self) -> &str {
        match self {
            Self::Running => "En cours",
            Self::Completed => "Terminée",
            Self::Failed => "En échec",
            Self::Killed => "Arrêtée",
            Self::Other(s) => s,
        }
    }

    pub fn is_running(&self) -> bool {
        *self == Self::Running
    }
}

/// Tâche en arrière-plan (vue publique du registre du serveur).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BackgroundTask {
    /// `shell_3`, `agent_2`, `monitor_1`…
    pub id: String,
    pub kind: TaskKind,
    /// Nom donné par le modèle (sous-agent nommé), None sinon.
    pub name: Option<String>,
    pub description: String,
    pub command: Option<String>,
    pub status: TaskStatus,
    pub exit_code: Option<i64>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    /// Fichier de sortie (lisible avec Read, ouvrable depuis l'interface).
    pub output_file: Option<String>,
    /// Activité courante (« Lecture de src/main.rs »), vide sinon.
    pub activity: String,
    /// Étapes d'un agent (appels d'outils).
    pub steps: i64,
    pub subagent_type: Option<String>,
    /// Shell d'une commande (`bash`, `powershell`).
    pub shell: Option<String>,
}

impl BackgroundTask {
    /// Tâche d'un objet JSON (None sans identifiant).
    pub fn from_json(m: &JsonMap) -> Option<BackgroundTask> {
        let id = str_nonempty(m, "id")?;
        Some(BackgroundTask {
            id,
            kind: TaskKind::parse(m.get("kind").and_then(Value::as_str).unwrap_or("shell")),
            name: str_nonempty(m, "name").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            description: text(m, "description"),
            command: str_nonempty(m, "command"),
            status: TaskStatus::parse(m.get("status").and_then(Value::as_str).unwrap_or("running")),
            exit_code: int_field(m, "exitCode"),
            started_at: int_field(m, "startedAt"),
            finished_at: int_field(m, "finishedAt"),
            output_file: str_nonempty(m, "outputFile"),
            activity: text(m, "activity"),
            steps: int_field(m, "steps").unwrap_or(0),
            subagent_type: str_nonempty(m, "subagentType"),
            shell: str_nonempty(m, "shell"),
        })
    }

    pub fn from_value(v: &Value) -> Option<BackgroundTask> {
        v.as_object().and_then(BackgroundTask::from_json)
    }

    /// Liste (None si ce n'est pas un tableau).
    pub fn list(v: Option<&Value>) -> Option<Vec<BackgroundTask>> {
        list_of(v, BackgroundTask::from_json)
    }

    pub fn is_running(&self) -> bool {
        self.status.is_running()
    }

    /// Ce qui désigne la tâche : son nom, sa description, sa commande, sinon son identifiant.
    pub fn title(&self) -> &str {
        self.name
            .as_deref()
            .or(Some(self.description.as_str()).filter(|d| !d.trim().is_empty()))
            .or(self.command.as_deref())
            .unwrap_or(&self.id)
    }

    /// Durée en millisecondes (jusqu'à `now` si la tâche tourne encore).
    pub fn duration_ms(&self, now: i64) -> Option<i64> {
        let start = self.started_at?;
        let end = self.finished_at.or(self.is_running().then_some(now))?;
        Some((end - start).max(0))
    }
}

/// Nombre de tâches en cours.
pub fn running_count(tasks: &[BackgroundTask]) -> usize {
    tasks.iter().filter(|t| t.is_running()).count()
}

/// Détail d'une tâche (`GET /sessions/:id/tasks/:taskId`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TaskDetail {
    pub task: Option<BackgroundTask>,
    /// Fin du fichier de sortie (64 Ko au plus ; « […] » en tête s'il est coupé).
    pub output: String,
    /// Résultat final (rapport d'un agent, en Markdown).
    pub result: Option<String>,
}

impl TaskDetail {
    pub fn from_value(v: &Value) -> Option<TaskDetail> {
        let m = v.as_object()?;
        Some(TaskDetail {
            task: m.get("task").and_then(BackgroundTask::from_value),
            output: text(m, "output"),
            result: str_nonempty(m, "result").filter(|r| !r.trim().is_empty()),
        })
    }
}

/// Shell connu de la transcription d'après une tâche de genre commande (le bouton
/// « Arrêter » des blocs Bash suit ainsi l'état vivant des tâches).
pub fn shell_of(task: &BackgroundTask) -> Option<crate::types::ShellInfo> {
    (task.kind == TaskKind::Shell).then(|| crate::types::ShellInfo {
        id: task.id.clone(),
        command: task.command.clone().unwrap_or_else(|| task.description.clone()),
        shell: task.shell.clone().unwrap_or_default(),
        cwd: String::new(),
        status: task.status.id().to_owned(),
        exit_code: task.exit_code,
        started_at: task.started_at,
        finished_at: task.finished_at,
    })
}

// ---------------------------------------------------------------------------
// Worktree

/// Worktree git isolé dans lequel la session travaille (EnterWorktree, Agent avec
/// `isolation: "worktree"`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct WorktreeInfo {
    /// Dossier de travail de la session (dans le worktree).
    pub path: String,
    /// Racine du worktree (None si le serveur ne la donne pas).
    pub worktree_path: Option<String>,
    pub branch: Option<String>,
    /// Commit de départ (SHA complet).
    pub base: Option<String>,
    /// Branche de départ (`main`…), si connue.
    pub base_branch: Option<String>,
    /// Nom donné au worktree.
    pub label: Option<String>,
    /// Dossier courant avant l'entrée dans le worktree.
    pub original_cwd: Option<String>,
    pub created_at: Option<i64>,
}

impl WorktreeInfo {
    /// None pour `null` ou un objet sans chemin.
    pub fn from_value(v: Option<&Value>) -> Option<WorktreeInfo> {
        let m = v?.as_object()?;
        let worktree_path = str_nonempty(m, "worktreePath");
        Some(WorktreeInfo {
            path: str_nonempty(m, "path").or_else(|| worktree_path.clone())?,
            worktree_path,
            branch: str_nonempty(m, "branch"),
            base: str_nonempty(m, "base"),
            base_branch: str_nonempty(m, "baseBranch"),
            label: str_nonempty(m, "name"),
            original_cwd: str_nonempty(m, "originalCwd"),
            created_at: int_field(m, "createdAt"),
        })
    }

    /// Nom affiché : la branche, sinon le nom du worktree, sinon le dernier élément de sa racine.
    pub fn name(&self) -> &str {
        if let Some(n) = self.branch.as_deref().or(self.label.as_deref()) {
            return n;
        }
        let root = self.root();
        root.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|s| !s.is_empty()).unwrap_or(root)
    }

    /// Racine du worktree (à défaut, le dossier de travail).
    pub fn root(&self) -> &str {
        self.worktree_path.as_deref().unwrap_or(&self.path)
    }

    /// Point de départ lisible : la branche, sinon le commit abrégé à 7 caractères.
    pub fn base_label(&self) -> Option<String> {
        self.base_branch.clone().or_else(|| self.base.as_deref().map(|b| b.chars().take(7).collect()))
    }
}

// ---------------------------------------------------------------------------
// Tâches planifiées

/// Tâche planifiée (CronCreate, /loop, ScheduleWakeup).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct CronJob {
    pub id: String,
    /// Expression cron (« */5 * * * * »).
    pub cron: String,
    /// Fréquence en clair, rédigée par le serveur (« toutes les 5 minutes »).
    pub schedule: String,
    pub prompt: String,
    pub recurring: bool,
    /// Prochaine exécution (ms).
    pub next_run: Option<i64>,
    pub created_at: Option<i64>,
    /// Expiration d'une tâche récurrente (ms).
    pub expires_at: Option<i64>,
    /// Dernière exécution (ms).
    pub last_fired_at: Option<i64>,
    /// Créée par /loop.
    pub loop_: bool,
}

impl CronJob {
    pub fn from_json(m: &JsonMap) -> Option<CronJob> {
        Some(CronJob {
            id: str_nonempty(m, "id").or_else(|| m.get("id").filter(|v| v.is_number()).map(js_string))?,
            cron: text(m, "cron"),
            schedule: text(m, "schedule"),
            prompt: text(m, "prompt"),
            recurring: m.get("recurring").is_none_or(|r| truthy(Some(r))),
            next_run: int_field(m, "nextRun"),
            created_at: int_field(m, "createdAt"),
            expires_at: int_field(m, "expiresAt"),
            last_fired_at: int_field(m, "lastFiredAt"),
            loop_: bool_field(m, "loop"),
        })
    }

    pub fn list(v: Option<&Value>) -> Option<Vec<CronJob>> {
        list_of(v, CronJob::from_json)
    }
}

// ---------------------------------------------------------------------------
// Notifications de bureau

/// Notification de bureau (outil PushNotification).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PushNote {
    /// `push-<seq>` (ou un identifiant local).
    pub id: String,
    pub title: String,
    pub message: String,
    pub at: Option<i64>,
}

impl PushNote {
    /// Texte d'une notification affichée dans l'application (« Titre — message »).
    pub fn text(&self) -> String {
        match (self.title.trim(), self.message.trim()) {
            ("", m) => m.to_owned(),
            (t, "") => t.to_owned(),
            (t, m) => format!("{t} — {m}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Serveurs MCP et serveurs de langage (réglages)

/// Taille d'une liste ou nombre (`tools: 3` ou `tools: [...]`).
fn count_of(v: Option<&Value>) -> usize {
    match v {
        Some(Value::Array(a)) => a.len(),
        Some(v) => int(v).unwrap_or(0).max(0) as usize,
        None => 0,
    }
}

fn names_of(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| match x {
                    Value::String(s) => Some(s.clone()),
                    Value::Object(o) => str_nonempty(o, "name"),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Serveur MCP vu par le serveur (`GET /api/code/mcp/servers`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct McpServerStatus {
    pub name: String,
    /// Nom affiché d'un connecteur (`source` « connector »).
    pub label: Option<String>,
    /// `user` (réglages), `project` (`.mcp.json` d'un projet) ou `connector` (Réglages › Connecteurs).
    pub source: String,
    /// Connecteur masqué par un serveur des réglages du même nom.
    pub shadowed: bool,
    /// `stdio`, `http` ou `sse`.
    pub transport: String,
    pub command: Option<String>,
    pub url: Option<String>,
    pub enabled: bool,
    /// Serveur de projet : `approved`, `denied` ou `pending`.
    pub approval: Option<String>,
    /// `connected`, `disconnected`, `error`, `pending`, `disabled` (et pour un connecteur
    /// `connecting`, `needs_auth`).
    pub status: String,
    pub error: Option<String>,
    /// Nombre d'outils et de ressources (non nuls seulement quand le serveur est connecté).
    pub tools: usize,
    pub resources: usize,
    /// Noms des outils quand le serveur les donne.
    pub tool_names: Vec<String>,
    /// Avertissements (outils ignorés, schéma corrigé…), en français.
    pub warnings: Vec<String>,
}

impl McpServerStatus {
    pub fn from_json(m: &JsonMap) -> Option<McpServerStatus> {
        Some(McpServerStatus {
            name: str_nonempty(m, "name")?,
            label: str_nonempty(m, "label"),
            source: str_nonempty(m, "source").unwrap_or_else(|| "user".into()),
            shadowed: m.get("shadowed") == Some(&Value::Bool(true)),
            transport: str_nonempty(m, "type").unwrap_or_else(|| "stdio".into()),
            command: str_nonempty(m, "command"),
            url: str_nonempty(m, "url"),
            enabled: m.get("enabled") != Some(&Value::Bool(false)),
            approval: str_nonempty(m, "approval"),
            status: str_nonempty(m, "status").unwrap_or_else(|| "disconnected".into()),
            error: str_nonempty(m, "error"),
            tools: count_of(m.get("tools")),
            resources: count_of(m.get("resources")),
            tool_names: match names_of(m.get("toolNames")) {
                names if names.is_empty() => names_of(m.get("tools")),
                names => names,
            },
            warnings: str_list(m.get("warnings")),
        })
    }

    /// `{ servers: [...] }` ou directement un tableau.
    pub fn list(v: &Value) -> Vec<McpServerStatus> {
        McpServerList::from_value(v).servers
    }

    pub fn is_project(&self) -> bool {
        self.source == "project"
    }
}

/// Réponse de `GET /api/code/mcp/servers`.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct McpServerList {
    pub servers: Vec<McpServerStatus>,
    /// Lecture du `.mcp.json` du projet impossible (JSON invalide…), en français.
    pub project_error: Option<String>,
}

impl McpServerList {
    pub fn from_value(v: &Value) -> McpServerList {
        let list = if v.is_array() { Some(v) } else { v.get("servers") };
        McpServerList {
            servers: list_of(list, McpServerStatus::from_json).unwrap_or_default(),
            project_error: v.as_object().and_then(|m| str_nonempty(m, "projectError")),
        }
    }
}

/// Serveur de langage (`GET /api/code/lsp/servers`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LspServerInfo {
    pub name: String,
    pub extensions: Vec<String>,
    pub command: String,
    /// Binaire trouvé sur cette machine.
    pub available: bool,
    pub path: Option<String>,
    /// `builtin` ou `user`.
    pub source: String,
    /// Lancé en ce moment.
    pub running: bool,
}

impl LspServerInfo {
    pub fn from_json(m: &JsonMap) -> Option<LspServerInfo> {
        Some(LspServerInfo {
            name: str_nonempty(m, "name")?,
            extensions: str_list(m.get("extensions")),
            command: text(m, "command"),
            available: bool_field(m, "available"),
            path: str_nonempty(m, "path"),
            source: str_nonempty(m, "source").unwrap_or_else(|| "builtin".into()),
            running: bool_field(m, "running"),
        })
    }

    pub fn list(v: &Value) -> Vec<LspServerInfo> {
        let list = if v.is_array() { Some(v) } else { v.get("servers") };
        list_of(list, LspServerInfo::from_json).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tasks_are_read_tolerantly() {
        let list = BackgroundTask::list(Some(&json!([
            {"id":"shell_3","kind":"shell","name":null,"description":"npm run dev","command":"npm run dev","status":"running","exitCode":null,"startedAt":1000,"finishedAt":null,"outputFile":"C:\\d\\task-shell_3.log","activity":"","steps":0,"shell":"bash"},
            {"id":"agent_1","kind":"agent","name":"explorateur","description":"Explorer le code","status":"completed","startedAt":1000,"finishedAt":46000,"steps":12,"subagentType":"Explore"},
            {"kind":"monitor"},
            "illisible"
        ])))
        .unwrap();
        assert_eq!(list.len(), 2, "sans identifiant ou illisible : ignorée");
        let (sh, ag) = (&list[0], &list[1]);
        assert_eq!((sh.kind.clone(), sh.title(), sh.shell.as_deref()), (TaskKind::Shell, "npm run dev", Some("bash")));
        assert!(sh.is_running() && sh.exit_code.is_none());
        assert_eq!(sh.duration_ms(4000), Some(3000), "en cours : jusqu'à maintenant");
        assert_eq!(ag.title(), "explorateur", "le nom passe avant la description");
        assert_eq!(ag.duration_ms(999_999), Some(45000));
        assert_eq!((ag.status.label(), ag.kind.label(), ag.kind.icon()), ("Terminée", "Agent", "bot"));
        assert_eq!(running_count(&list), 1);
        assert_eq!(BackgroundTask::list(Some(&json!({}))), None);
        let bare = BackgroundTask::from_value(&json!({"id":"x"})).unwrap();
        assert_eq!(bare.title(), "x");
        assert_eq!(TaskStatus::parse("killed").label(), "Arrêtée");
        assert_eq!(TaskKind::parse("bizarre").label(), "Tâche");
    }

    #[test]
    fn task_detail_and_shell_view() {
        let d = TaskDetail::from_value(&json!({"task":{"id":"agent_1","kind":"agent","status":"completed"},"output":"ligne\n","result":"## Rapport"})).unwrap();
        assert_eq!(d.task.as_ref().map(|t| t.id.as_str()), Some("agent_1"));
        assert_eq!((d.output.as_str(), d.result.as_deref()), ("ligne\n", Some("## Rapport")));
        let empty = TaskDetail::from_value(&json!({"task":null,"output":null,"result":"  "})).unwrap();
        assert_eq!(empty, TaskDetail::default());
        let t = BackgroundTask { id: "shell_2".into(), command: Some("ls".into()), status: TaskStatus::Killed, ..Default::default() };
        let s = shell_of(&t).unwrap();
        assert_eq!((s.id.as_str(), s.command.as_str(), s.status.as_str(), s.is_running()), ("shell_2", "ls", "killed", false));
        assert!(shell_of(&BackgroundTask { kind: TaskKind::Agent, ..t }).is_none());
    }

    #[test]
    fn worktree_crons_and_pushes() {
        assert_eq!(WorktreeInfo::from_value(Some(&Value::Null)), None);
        assert_eq!(WorktreeInfo::from_value(Some(&json!({"branch":"x"}))), None, "sans chemin");
        let w = WorktreeInfo::from_value(Some(&json!({"path":"C:\\p\\.hector\\worktrees\\essai\\src","worktreePath":"C:\\p\\.hector\\worktrees\\essai\\","base":"0123456789abcdef0123456789abcdef01234567"}))).unwrap();
        assert_eq!(w.name(), "essai", "sans branche ni nom : dernier élément de la racine");
        assert_eq!((w.root(), w.base_label().as_deref()), ("C:\\p\\.hector\\worktrees\\essai\\", Some("0123456")), "commit abrégé");
        let w = WorktreeInfo { label: Some("essai-2".into()), base_branch: Some("main".into()), ..w };
        assert_eq!((w.name(), w.base_label().as_deref()), ("essai-2", Some("main")), "branche de départ préférée");
        let w = WorktreeInfo { branch: Some("hector/essai".into()), ..w };
        assert_eq!(w.name(), "hector/essai");
        let only_root = WorktreeInfo::from_value(Some(&json!({"worktreePath":"C:/w","createdAt":5,"created":true,"name":"x"}))).unwrap();
        assert_eq!((only_root.path.as_str(), only_root.created_at, only_root.name()), ("C:/w", Some(5), "x"));
        let jobs = CronJob::list(Some(&json!([{"id":"c1","cron":"*/5 * * * *","schedule":"toutes les 5 minutes","prompt":"Vérifie","recurring":true,"nextRun":5000,"expiresAt":9000,"lastFiredAt":null,"loop":true},{"id":7,"recurring":false},{"cron":"x"}]))).unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!((jobs[0].schedule.as_str(), jobs[0].next_run, jobs[0].recurring), ("toutes les 5 minutes", Some(5000), true));
        assert_eq!((jobs[0].expires_at, jobs[0].last_fired_at, jobs[0].loop_), (Some(9000), None, true));
        assert_eq!((jobs[1].id.as_str(), jobs[1].recurring), ("7", false));
        let p = PushNote { id: "push-1".into(), title: "Build".into(), message: "Terminé".into(), at: None };
        assert_eq!(p.text(), "Build — Terminé");
        assert_eq!(PushNote { title: " ".into(), ..p.clone() }.text(), "Terminé");
    }

    #[test]
    fn mcp_and_lsp_servers() {
        let s = McpServerStatus::list(&json!({"servers":[
            {"name":"github","source":"user","type":"http","url":"https://x","enabled":true,"status":"connected","tools":["a",{"name":"b"}],"resources":2},
            {"name":"fs","source":"project","type":"stdio","command":"npx","enabled":true,"approval":"pending","status":"pending","tools":0},
            {"source":"user"}
        ]}));
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].tools, s[0].resources, s[0].tool_names.clone()), (2, 2, vec!["a".to_owned(), "b".to_owned()]));
        assert!(s[1].is_project() && s[1].approval.as_deref() == Some("pending"));
        let l = McpServerList::from_value(&json!({"servers":[{"name":"gh","type":"sse","status":"connected","tools":2,"resources":0,"toolNames":["a","b"],"warnings":["Outil « x » ignoré."]}],"projectError":"Fichier .mcp.json illisible."}));
        assert_eq!(l.project_error.as_deref(), Some("Fichier .mcp.json illisible."));
        let gh = &l.servers[0];
        assert_eq!((gh.transport.as_str(), gh.tools, gh.tool_names.len(), gh.warnings.len()), ("sse", 2, 2, 1));
        let l = LspServerInfo::list(&json!([{"name":"rust-analyzer","extensions":[".rs"],"command":"rust-analyzer","available":true,"path":"C:\\b\\ra.exe","source":"builtin","running":false}]));
        assert_eq!((l[0].name.as_str(), l[0].extensions.clone(), l[0].available), ("rust-analyzer", vec![".rs".to_owned()], true));
        assert!(LspServerInfo::list(&json!({"oups": 1})).is_empty());
    }
}
