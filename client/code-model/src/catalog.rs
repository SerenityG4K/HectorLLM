//! Catalogue des modèles (sélecteur de modèle de session), portage de
//! `useModelCatalog` et des utilitaires de `useCode.js` : fournisseurs configurés et
//! modèles de chacun, chargés à la demande avec un cache court. L'échec d'un
//! fournisseur (serveur local éteint, clé refusée…) reste limité à son groupe.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use hector_core::api::{Api, ApiResult};
use hector_core::task::Inbox;

use crate::api::{ClaudeModel, CodeApi, ModelEntry, ProviderInfo};
use crate::store::{Ticket, next_ticket};

/// Durée de validité d'une liste de modèles.
pub const MODELS_TTL: Duration = Duration::from_secs(60);

/// Modèles d'une session Claude Code : alias (None = modèle du compte). Liste de
/// secours si `/info` ne la donne pas.
pub fn claude_code_models() -> Vec<ClaudeModel> {
    [(None, "Modèle du compte"), (Some("fable"), "Fable"), (Some("opus"), "Opus"), (Some("sonnet"), "Sonnet"), (Some("haiku"), "Haiku")]
        .into_iter()
        .map(|(id, label)| ClaudeModel { id: id.map(str::to_owned), label: label.to_owned() })
        .collect()
}

/// Libellé d'un modèle de session Claude Code (alias connu, sinon l'identifiant).
pub fn claude_model_label(model: Option<&str>, list: &[ClaudeModel]) -> String {
    let model = model.filter(|m| !m.is_empty());
    list.iter().find(|m| m.id.as_deref().filter(|i| !i.is_empty()) == model).map(|m| m.label.clone()).unwrap_or_else(|| model.unwrap_or("null").to_owned())
}

/// Vrai si les messages envoyés à ce fournisseur quittent la machine : API cloud
/// (Claude, GPT, Gemini) ou serveur compatible dont l'adresse n'est ni locale ni privée.
pub fn is_remote_provider(provider: Option<&ProviderInfo>) -> bool {
    let Some(p) = provider else { return false };
    if matches!(p.kind.as_str(), "anthropic" | "openai" | "gemini") {
        return true;
    }
    let url = p.base_url.trim();
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if scheme.is_empty() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host_port.starts_with('[') {
        host_port.split(']').next().unwrap_or_default().trim_start_matches('[').to_owned()
    } else {
        host_port.split(':').next().unwrap_or_default().to_owned()
    }
    .to_lowercase();
    if host.is_empty() || host == "localhost" || host == "::1" || [".localhost", ".local", ".lan", ".internal"].iter().any(|s| host.ends_with(s)) {
        return false;
    }
    if ["127.", "10.", "192.168.", "169.254."].iter().any(|p| host.starts_with(p)) {
        return false;
    }
    if let Some(rest) = host.strip_prefix("172.") {
        if rest.split('.').next().and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (16..=31).contains(&n)) {
            return false;
        }
    }
    let b = host.as_bytes();
    let ula = b.len() >= 5 && matches!(&host[..2], "fc" | "fd") && b[2].is_ascii_hexdigit() && b[3].is_ascii_hexdigit() && b[4] == b':';
    if ula || !host.contains('.') {
        return false;
    }
    true
}

/// État de la liste des modèles d'un fournisseur.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelsStatus {
    Loading,
    Ready,
    Error,
}

/// Modèles d'un fournisseur.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelsEntry {
    pub status: ModelsStatus,
    /// Liste (la précédente reste visible pendant un rechargement).
    pub items: Vec<ModelEntry>,
    pub error: Option<String>,
    /// Chargement réussi ou échoué (None : à relire).
    pub at: Option<Instant>,
}

enum CatalogMsg {
    Providers(ApiResult<Vec<ProviderInfo>>),
    Models(String, ApiResult<Vec<ModelEntry>>),
}

struct Waiter {
    ticket: Ticket,
    force: bool,
    /// Fournisseurs attendus (None : liste des fournisseurs pas encore relue).
    awaiting: Option<Vec<String>>,
}

/// Fournisseurs et modèles (`useModelCatalog`). Appeler [`ModelCatalog::poll`] à
/// chaque image (le [`crate::CodeStore`] le fait pour le sien).
pub struct ModelCatalog {
    api: CodeApi,
    inbox: Inbox<CatalogMsg>,
    providers: Option<Vec<ProviderInfo>>,
    providers_error: Option<String>,
    providers_loading: bool,
    models: HashMap<String, ModelsEntry>,
    inflight: HashSet<String>,
    waiters: Vec<Waiter>,
    completed: Vec<Ticket>,
}

impl ModelCatalog {
    pub fn new(api: Api, ctx: &egui::Context) -> Self {
        ModelCatalog {
            api: CodeApi::new(api),
            inbox: Inbox::new(ctx),
            providers: None,
            providers_error: None,
            providers_loading: false,
            models: HashMap::new(),
            inflight: HashSet::new(),
            waiters: Vec::new(),
            completed: Vec::new(),
        }
    }

    /// Fournisseurs configurés (vide tant qu'ils ne sont pas chargés).
    pub fn providers(&self) -> &[ProviderInfo] {
        self.providers.as_deref().unwrap_or(&[])
    }

    pub fn providers_loaded(&self) -> bool {
        self.providers.is_some()
    }

    pub fn providers_error(&self) -> Option<&str> {
        self.providers_error.as_deref()
    }

    pub fn provider(&self, id: &str) -> Option<&ProviderInfo> {
        self.providers().iter().find(|p| p.id == id)
    }

    /// Modèles d'un fournisseur (None : jamais demandés).
    pub fn models(&self, provider_id: &str) -> Option<&ModelsEntry> {
        self.models.get(provider_id)
    }

    pub fn all_models(&self) -> &HashMap<String, ModelsEntry> {
        &self.models
    }

    /// Relit la liste des fournisseurs.
    pub fn load_providers(&mut self) {
        if self.providers_loading {
            return;
        }
        self.providers_loading = true;
        let api = self.api.clone();
        self.inbox.sender().spawn(move |out| {
            out.send(CatalogMsg::Providers(api.providers()));
        });
    }

    /// Charge les modèles d'un fournisseur (sauf liste fraîche, ou chargement en cours).
    pub fn load_models(&mut self, provider_id: &str, force: bool) {
        if let Some(cur) = self.models.get(provider_id) {
            if !force && cur.status == ModelsStatus::Ready && cur.at.is_some_and(|at| at.elapsed() < MODELS_TTL) {
                return;
            }
        }
        if !self.inflight.insert(provider_id.to_owned()) {
            return;
        }
        let entry = self.models.entry(provider_id.to_owned()).or_insert(ModelsEntry { status: ModelsStatus::Loading, items: Vec::new(), error: None, at: None });
        entry.status = ModelsStatus::Loading;
        let (api, id) = (self.api.clone(), provider_id.to_owned());
        self.inbox.sender().spawn(move |out| {
            let r = api.provider_models(&id);
            out.send(CatalogMsg::Models(id, r));
        });
    }

    /// Fournisseurs puis modèles de tous les fournisseurs activés. Le ticket revient
    /// par [`ModelCatalog::take_completed`] (ou `Outcome::CatalogReady` du magasin)
    /// quand tout est arrivé.
    pub fn load_all(&mut self, force: bool) -> Ticket {
        let ticket = next_ticket();
        self.waiters.push(Waiter { ticket, force, awaiting: None });
        if self.providers_loading {
            return ticket;
        }
        self.load_providers();
        ticket
    }

    /// Réglages modifiés (clé, adresse…) : les listes en cache seront relues.
    pub fn invalidate(&mut self) {
        for e in self.models.values_mut() {
            e.at = None;
        }
        self.load_providers();
    }

    /// Chargements complets (`load_all`) terminés depuis le dernier appel.
    pub fn take_completed(&mut self) -> Vec<Ticket> {
        std::mem::take(&mut self.completed)
    }

    /// Intègre les réponses arrivées. Vrai si quelque chose a changé.
    pub fn poll(&mut self) -> bool {
        let msgs = self.inbox.drain();
        let changed = !msgs.is_empty();
        for m in msgs {
            match m {
                CatalogMsg::Providers(r) => {
                    self.providers_loading = false;
                    match r {
                        Ok(list) => {
                            self.providers = Some(list);
                            self.providers_error = None;
                        }
                        Err(e) => self.providers_error = Some(e.message),
                    }
                    let enabled: Vec<(String, bool)> = self.providers().iter().filter(|p| p.enabled).map(|p| (p.id.clone(), false)).collect();
                    let mut to_load: Vec<(String, bool)> = Vec::new();
                    for w in self.waiters.iter_mut().filter(|w| w.awaiting.is_none()) {
                        w.awaiting = Some(enabled.iter().map(|(id, _)| id.clone()).collect());
                        to_load.extend(enabled.iter().map(|(id, _)| (id.clone(), w.force)));
                    }
                    for (id, force) in to_load {
                        self.load_models(&id, force);
                    }
                }
                CatalogMsg::Models(id, r) => {
                    self.inflight.remove(&id);
                    let entry = match r {
                        Ok(items) => ModelsEntry { status: ModelsStatus::Ready, items, error: None, at: Some(Instant::now()) },
                        Err(e) => ModelsEntry { status: ModelsStatus::Error, items: Vec::new(), error: Some(e.message), at: Some(Instant::now()) },
                    };
                    self.models.insert(id, entry);
                }
            }
        }
        let models = &self.models;
        let mut done = Vec::new();
        self.waiters.retain(|w| match &w.awaiting {
            Some(ids) if ids.iter().all(|id| models.get(id).is_some_and(|e| e.status != ModelsStatus::Loading)) => {
                done.push(w.ticket);
                false
            }
            _ => true,
        });
        self.completed.extend(done);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(kind: &str, url: &str) -> ProviderInfo {
        ProviderInfo { id: "p".into(), kind: kind.into(), base_url: url.into(), enabled: true, ..Default::default() }
    }

    #[test]
    fn remote_providers() {
        assert!(is_remote_provider(Some(&provider("anthropic", ""))));
        assert!(is_remote_provider(Some(&provider("openai-compatible", "https://api.example.com/v1"))));
        for local in ["http://127.0.0.1:1234/v1", "http://localhost:11434", "http://192.168.1.5:8080", "http://172.20.0.2/v1", "http://[::1]:8080", "http://nas.local", "http://monserveur:8080", "http://[fd12:3456::1]/v1", "pas une url"] {
            assert!(!is_remote_provider(Some(&provider("lmstudio", local))), "{local}");
        }
        assert!(is_remote_provider(Some(&provider("lmstudio", "http://172.40.0.2/v1"))));
        assert!(!is_remote_provider(None));
    }

    #[test]
    fn claude_labels() {
        let list = claude_code_models();
        assert_eq!(claude_model_label(None, &list), "Modèle du compte");
        assert_eq!(claude_model_label(Some("opus"), &list), "Opus");
        assert_eq!(claude_model_label(Some("claude-x"), &list), "claude-x");
    }
}
