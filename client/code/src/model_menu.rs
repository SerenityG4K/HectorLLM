//! Menu des modèles d'une session (`hector_core::model_menu`, le même que dans le Chat) :
//! modèles de tous les fournisseurs, ou alias de Claude Code pour une session Claude Code, et
//! raisonnement de la session, sur lequel `/effort` ouvre le menu. Recherche de
//! `/model <texte>` (`findModels`).

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};

use egui::Rect;
use hector_code_model::{ClaudeModel, ModelsEntry, ModelsStatus, ProviderInfo};
use hector_core::model_menu::{self as menu, Current, Model, Source, Status};
use hector_core::reasoning::Pick;

pub use hector_core::model_menu::ReasoningView;

/// Modèle trouvé par `/model <texte>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub provider_id: String,
    pub id: String,
}

/// Modèle réellement utilisé par la session.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EffectiveModel {
    pub provider_id: Option<String>,
    pub model: Option<String>,
    /// Modèle actif par défaut (la session n'en fixe pas).
    pub is_default: bool,
    pub claude: bool,
}

/// Fournisseurs activés et leurs modèles, tels que le menu les montre.
fn sources<'a>(providers: &'a [ProviderInfo], models: &'a HashMap<String, ModelsEntry>) -> Vec<Source<'a>> {
    let status = |e: Option<&ModelsEntry>| match e.map(|e| e.status) {
        Some(ModelsStatus::Ready) => Status::Ready,
        Some(ModelsStatus::Error) => Status::Error,
        Some(ModelsStatus::Loading) | None => Status::Loading,
    };
    providers
        .iter()
        .filter(|p| p.enabled)
        .map(|p| {
            let entry = models.get(&p.id);
            Source {
                id: &p.id,
                label: if p.label.is_empty() { &p.id } else { &p.label },
                kind: &p.kind,
                remote: p.is_remote(),
                status: status(entry),
                error: entry.and_then(|e| e.error.as_deref()),
                models: entry.map(|e| e.items.iter().map(|m| Model { id: &m.id, label: &m.label, context: m.context_length }).collect()).unwrap_or_default(),
            }
        })
        .collect()
}

/// Alias de Claude Code ; « Modèle du compte » n'a pas d'identifiant.
fn claude_source(models: &[ClaudeModel]) -> Source<'_> {
    let models = models.iter().map(|m| Model { id: m.id.as_deref().unwrap_or_default(), label: &m.label, context: None }).collect();
    Source { id: "", label: "Claude Code · abonnement", kind: "", remote: false, status: Status::Ready, error: None, models }
}

/// `/model <texte>` : modèles correspondants parmi les listes prêtes ; un seul du
/// fournisseur préféré l'emporte quand plusieurs fournisseurs proposent le même.
pub fn find_models(query: &str, providers: &[ProviderInfo], models: &HashMap<String, ModelsEntry>, preferred: Option<&str>) -> Vec<Found> {
    let sources = sources(providers, models);
    let all = || sources.iter().filter(|s| s.status == Status::Ready).flat_map(|s| s.models.iter().map(move |m| (s, m)));
    let found = |keep: &dyn Fn(&Source<'_>, &Model<'_>) -> bool| -> Vec<Found> { all().filter(|(s, m)| keep(s, m)).map(|(s, m)| Found { provider_id: s.id.to_owned(), id: m.id.to_owned() }).collect() };
    let q = query.trim().to_lowercase();
    let mut list = found(&|s, m| m.id.to_lowercase() == q || format!("{}/{}", s.id, m.id).to_lowercase() == q);
    if list.is_empty() {
        let words = menu::words(query);
        list = found(&|s, m| menu::matches(&words, &[s.label, s.id, m.id, m.label]));
    }
    let own: Vec<Found> = list.iter().filter(|f| Some(f.provider_id.as_str()) == preferred).cloned().collect();
    if own.len() == 1 { own } else { list }
}

/// Fournisseurs injoignables (liste en erreur).
pub fn failed_providers(providers: &[ProviderInfo], models: &HashMap<String, ModelsEntry>) -> usize {
    sources(providers, models).iter().filter(|s| s.status == Status::Error).count()
}

/// Ce que l'utilisateur a demandé dans le menu.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuOut {
    Close,
    Select { provider_id: String, model: String },
    SelectClaude(Option<String>),
    Refresh,
    Retry(String),
    OpenSettings,
    /// Niveau ou conservation du raisonnement (le menu reste ouvert).
    Reasoning(Pick),
}

/// Ce que le menu doit savoir.
pub struct MenuView<'a> {
    pub providers: &'a [ProviderInfo],
    pub providers_loaded: bool,
    pub providers_error: Option<&'a str>,
    pub models: &'a HashMap<String, ModelsEntry>,
    pub current: &'a EffectiveModel,
    pub claude_models: &'a [ClaudeModel],
    pub running: bool,
    /// Absent pour une session Claude Code.
    pub reasoning: Option<ReasoningView<'a>>,
}

/// État du menu ouvert.
pub struct ModelMenu(menu::ModelMenu);

impl Deref for ModelMenu {
    type Target = menu::ModelMenu;
    fn deref(&self) -> &menu::ModelMenu {
        &self.0
    }
}

impl DerefMut for ModelMenu {
    fn deref_mut(&mut self) -> &mut menu::ModelMenu {
        &mut self.0
    }
}

impl ModelMenu {
    pub fn new(query: &str) -> Self {
        ModelMenu(menu::ModelMenu::new(query))
    }

    /// Menu ouvert sur la section du raisonnement (`/effort` sans argument).
    pub fn reasoning() -> Self {
        ModelMenu(menu::ModelMenu::reasoning())
    }

    /// Dessine le menu contre le bouton `anchor`.
    pub fn show(&mut self, ctx: &egui::Context, anchor: Rect, view: &MenuView<'_>) -> Option<MenuOut> {
        let claude = view.current.claude;
        let sources = if claude { vec![claude_source(view.claude_models)] } else { sources(view.providers, view.models) };
        let current = if claude {
            Current { provider_id: Some(""), model: Some(view.current.model.as_deref().unwrap_or_default()), is_default: false }
        } else {
            Current { provider_id: view.current.provider_id.as_deref(), model: view.current.model.as_deref(), is_default: view.current.is_default }
        };
        let foot = match (view.running, claude) {
            (true, true) => "Le nouveau modèle sera utilisé à partir du prochain message.",
            (true, false) => "Le nouveau modèle sera utilisé à partir du prochain message ; le raisonnement, dès le prochain appel du modèle.",
            (false, true) => "Selon votre abonnement Claude ; « Modèle du compte » laisse Claude Code choisir.",
            (false, false) => "Pour le code, préférez un modèle entraîné aux appels d’outils (Qwen3-Coder, GLM, Devstral, Claude, GPT…).",
        };
        let out = self.0.show(
            ctx,
            anchor,
            &menu::MenuView {
                title: if claude { "Choisir le modèle de Claude Code" } else { "Choisir le modèle de la session" },
                sources: &sources,
                loaded: claude || view.providers_loaded,
                error: view.providers_error.filter(|_| !claude),
                current,
                filter: !claude,
                reasoning: view.reasoning.as_ref().map(|r| ReasoningView { options: r.options, current: r.current }),
                cloud_tip: "Fournisseur distant : le contenu de la session quitte la machine.",
                foot,
            },
        )?;
        Some(match out {
            menu::MenuOut::Close => MenuOut::Close,
            menu::MenuOut::Select { model, .. } if claude => MenuOut::SelectClaude(Some(model).filter(|m| !m.is_empty())),
            menu::MenuOut::Select { provider_id, model } => MenuOut::Select { provider_id, model },
            menu::MenuOut::Refresh => MenuOut::Refresh,
            menu::MenuOut::Retry(id) => MenuOut::Retry(id),
            menu::MenuOut::OpenSettings => MenuOut::OpenSettings,
            menu::MenuOut::Reasoning(pick) => MenuOut::Reasoning(pick),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hector_code_model::ModelEntry;

    fn provider(id: &str, label: &str, kind: &str, url: &str) -> ProviderInfo {
        ProviderInfo { id: id.into(), label: label.into(), kind: kind.into(), base_url: url.into(), enabled: true, ..Default::default() }
    }

    fn ready(ids: &[(&str, &str)]) -> ModelsEntry {
        ModelsEntry { status: ModelsStatus::Ready, items: ids.iter().map(|(i, l)| ModelEntry { id: (*i).into(), label: (*l).into(), context_length: Some(32768) }).collect(), error: None, at: None }
    }

    fn catalog() -> (Vec<ProviderInfo>, HashMap<String, ModelsEntry>) {
        let providers = vec![
            provider("lm", "LM Studio", "lmstudio", "http://127.0.0.1:1234/v1"),
            provider("oa", "OpenAI", "openai", ""),
            ProviderInfo { enabled: false, ..provider("off", "Éteint", "ollama", "") },
            provider("ol", "Ollama", "ollama", "http://localhost:11434"),
        ];
        let mut models = HashMap::new();
        models.insert("lm".into(), ready(&[("qwen3-coder", "Qwen3 Coder"), ("gemma", "")]));
        models.insert("oa".into(), ready(&[("gpt-5", ""), ("qwen3-coder", "")]));
        models.insert("ol".into(), ModelsEntry { status: ModelsStatus::Error, items: vec![], error: Some("injoignable".into()), at: None });
        (providers, models)
    }

    #[test]
    fn the_menu_lists_enabled_providers() {
        let (p, mut m) = catalog();
        m.remove("oa");
        let s = sources(&p, &m);
        assert_eq!(s.iter().map(|s| (s.id, s.remote, s.status)).collect::<Vec<_>>(), [("lm", false, Status::Ready), ("oa", true, Status::Loading), ("ol", false, Status::Error)], "fournisseur désactivé exclu");
        assert_eq!(s[0].models[0], Model { id: "qwen3-coder", label: "Qwen3 Coder", context: Some(32768) });
        assert_eq!(s[2].error, Some("injoignable"));
    }

    #[test]
    fn model_command_search() {
        let (p, m) = catalog();
        let ids = |v: Vec<Found>| v.into_iter().map(|o| format!("{}/{}", o.provider_id, o.id)).collect::<Vec<_>>();
        assert_eq!(ids(find_models("gpt-5", &p, &m, None)), ["oa/gpt-5"]);
        assert_eq!(ids(find_models("qwen3-coder", &p, &m, None)), ["lm/qwen3-coder", "oa/qwen3-coder"], "ambigu");
        assert_eq!(ids(find_models("qwen3-coder", &p, &m, Some("oa"))), ["oa/qwen3-coder"], "fournisseur de la session préféré");
        assert_eq!(ids(find_models("LM/QWEN3-CODER", &p, &m, None)), ["lm/qwen3-coder"], "fournisseur/modèle");
        assert_eq!(ids(find_models("gem", &p, &m, None)), ["lm/gemma"], "recherche par mots");
        assert!(find_models("inconnu", &p, &m, None).is_empty());
        assert_eq!(failed_providers(&p, &m), 1);
    }
}
