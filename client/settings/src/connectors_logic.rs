//! Connecteurs sans dessin : lecture des réponses de `/api/connectors`, catalogue,
//! formulaire d'ajout ou de modification (validation et corps envoyé au serveur),
//! politiques des outils. Testé comme des fonctions pures.

use hector_core::JsonExt;
use serde_json::{Map, Value, json};

use crate::agent_logic::{KvDraft, SECRET_MASK, kv_list, kv_object, split_args};

/// Politiques d'un outil : (valeur, libellé court, libellé complet).
pub const POLICIES: [(&str, &str, &str); 3] =
    [("allow", "Toujours", "Toujours autoriser"), ("ask", "Demander", "Demander à chaque fois"), ("deny", "Jamais", "Ne jamais autoriser")];

#[cfg(test)]
pub fn policy_label(p: &str) -> &'static str {
    POLICIES.iter().find(|(v, ..)| *v == p).map(|(_, _, l)| *l).unwrap_or("Demander à chaque fois")
}

/// Connecteur tel que renvoyé par le serveur (configuration masquée et état).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Connector {
    pub id: String,
    pub name: String,
    /// `remote` (adresse) ou `local` (commande).
    pub kind: String,
    pub url: String,
    pub command: String,
    pub args: Vec<String>,
    pub enabled: bool,
    pub chat: bool,
    pub code: bool,
    pub read_policy: String,
    pub write_policy: String,
    /// `connected`, `connecting`, `needs_auth`, `error`, `disabled`, `disconnected`.
    pub status: String,
    pub error: Option<String>,
    /// `oauth`, `headers` ou `none`.
    pub auth_mode: String,
    pub has_tokens: bool,
    pub pending: bool,
    pub tools: Option<u64>,
    pub server: Option<String>,
    pub description: Option<String>,
    pub catalog_id: Option<String>,
    /// Réponse complète (formulaire de modification).
    pub raw: Value,
}

impl Connector {
    pub fn from_json(v: &Value) -> Option<Connector> {
        let id = v.opt_str("id")?.to_owned();
        let on = |k: &str| v.get(k) != Some(&Value::Bool(false));
        let auth = v.get("auth").cloned().unwrap_or(Value::Null);
        Some(Connector {
            name: v.opt_str("name").unwrap_or(&id).to_owned(),
            id,
            kind: v.opt_str("kind").unwrap_or("remote").to_owned(),
            url: v.str_of("url").to_owned(),
            command: v.str_of("command").to_owned(),
            args: v.arr_of("args").iter().filter_map(|a| a.as_str().map(str::to_owned)).collect(),
            enabled: on("enabled"),
            chat: on("chat"),
            code: on("code"),
            read_policy: v.opt_str("readPolicy").unwrap_or("allow").to_owned(),
            write_policy: v.opt_str("writePolicy").unwrap_or("ask").to_owned(),
            status: v.opt_str("status").unwrap_or("disconnected").to_owned(),
            error: v.opt_str("error").map(str::to_owned),
            auth_mode: auth.opt_str("mode").unwrap_or("none").to_owned(),
            has_tokens: auth.bool_of("tokens"),
            pending: auth.bool_of("pending"),
            tools: v.get("tools").and_then(Value::as_u64),
            server: v.get("server").and_then(|s| s.opt_str("name")).map(str::to_owned),
            description: v.opt_str("description").map(str::to_owned),
            catalog_id: v.opt_str("catalogId").map(str::to_owned),
            raw: v.clone(),
        })
    }

    /// `{ connectors: [...] }` ou directement un tableau.
    pub fn list(v: &Value) -> Vec<Connector> {
        let arr = v.get("connectors").and_then(Value::as_array).or_else(|| v.as_array());
        arr.map(|a| a.iter().filter_map(Connector::from_json).collect()).unwrap_or_default()
    }

    pub fn is_remote(&self) -> bool {
        self.kind != "local"
    }

    /// Adresse ou ligne de commande (résumé de la carte).
    pub fn target(&self) -> String {
        if self.is_remote() {
            self.url.clone()
        } else {
            std::iter::once(self.command.clone())
                .chain(self.args.iter().map(|a| if a.contains(char::is_whitespace) { format!("\"{a}\"") } else { a.clone() }))
                .collect::<Vec<_>>()
                .join(" ")
        }
    }

    /// Libellé de l'état.
    pub fn status_label(&self) -> &'static str {
        match self.status.as_str() {
            "connected" => "Connecté",
            "connecting" => "Connexion…",
            "needs_auth" if self.pending => "En attente du navigateur",
            "needs_auth" => "Connexion requise",
            "error" => "Erreur",
            "disabled" => "Désactivé",
            _ => "Non connecté",
        }
    }

    /// Ton de la pastille (`ok`, `error`, `wait`, `neutral`).
    pub fn status_tone(&self) -> &'static str {
        match self.status.as_str() {
            "connected" => "ok",
            "error" => "error",
            "needs_auth" | "connecting" => "wait",
            _ => "neutral",
        }
    }

    /// Le bouton principal propose-t-il « Connecter » (compte à relier) ?
    pub fn wants_sign_in(&self) -> bool {
        self.enabled && self.is_remote() && self.auth_mode == "oauth" && self.status != "connected" && !self.has_tokens
    }

    /// Compte relié (jetons OAuth) : « Déconnecter » a un sens.
    pub fn can_sign_out(&self) -> bool {
        self.is_remote() && self.auth_mode == "oauth" && self.has_tokens
    }

    /// Où le connecteur sert (« Chat et Hector Code », « Chat », « Hector Code », « Nulle part »).
    pub fn scopes_label(&self) -> &'static str {
        match (self.chat, self.code) {
            (true, true) => "Chat et Hector Code",
            (true, false) => "Chat",
            (false, true) => "Hector Code",
            (false, false) => "Ni le chat ni Hector Code",
        }
    }
}

/// Entrée du catalogue (`catalog` de `GET /api/connectors`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub url: String,
    /// `oauth`, `oauth-client`, `token` ou `none`.
    pub auth: String,
    pub category: String,
    pub description: String,
    pub docs: String,
    /// Authentification par clé : en-tête, préfixe et libellé du champ.
    pub header: String,
    pub prefix: String,
    pub token_label: String,
    /// Application OAuth partagée (« google ») et portée demandée.
    pub oauth_app: Option<String>,
    pub oauth_scope: Option<String>,
}

impl CatalogEntry {
    pub fn list(v: &Value) -> Vec<CatalogEntry> {
        v.arr_of("catalog")
            .iter()
            .filter_map(|e| {
                Some(CatalogEntry {
                    id: e.opt_str("id")?.to_owned(),
                    name: e.opt_str("name")?.to_owned(),
                    url: e.opt_str("url")?.to_owned(),
                    auth: e.opt_str("auth").unwrap_or("oauth").to_owned(),
                    category: e.opt_str("category").unwrap_or("Autres").to_owned(),
                    description: e.str_of("description").to_owned(),
                    docs: e.str_of("docs").to_owned(),
                    header: e.opt_str("header").unwrap_or("Authorization").to_owned(),
                    prefix: e.get("prefix").and_then(Value::as_str).unwrap_or("Bearer ").to_owned(),
                    token_label: e.opt_str("tokenLabel").unwrap_or("Clé d’API").to_owned(),
                    oauth_app: e.get("oauth").and_then(|o| o.opt_str("app")).map(str::to_owned),
                    oauth_scope: e.get("oauth").and_then(|o| o.opt_str("scope")).map(str::to_owned),
                })
            })
            .collect()
    }

    /// Mention sous le nom (« Connexion du compte », « Clé d’API »…).
    pub fn auth_label(&self) -> &'static str {
        match self.auth.as_str() {
            "none" => "Sans compte",
            "token" => "Clé d’API",
            "oauth-client" => "Client OAuth à déclarer",
            "google" => "Compte Google",
            _ => "Connexion du compte",
        }
    }

    /// Ajout en un clic (création et connexion, sans formulaire) : services à compte ou
    /// publics. Les services à clé ou à client déclaré passent par le formulaire.
    pub fn one_click(&self) -> bool {
        matches!(self.auth.as_str(), "oauth" | "none" | "google")
    }
}

/// Accès partagé à un éditeur (`apps.google` de `GET /api/connectors`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SharedApp {
    pub configured: bool,
    pub client_id: String,
    /// Masque du secret enregistré (« ••••abcd »).
    pub secret_mask: Option<String>,
    /// Page de configuration en une étape chez l'éditeur.
    pub setup_url: String,
    pub docs: String,
}

impl SharedApp {
    pub fn google(v: &Value) -> SharedApp {
        let g = v.get("apps").and_then(|a| a.get("google")).cloned().unwrap_or(Value::Null);
        SharedApp {
            configured: g.bool_of("configured"),
            client_id: g.str_of("clientId").to_owned(),
            secret_mask: g.opt_str("clientSecret").map(str::to_owned),
            setup_url: g.str_of("setupUrl").to_owned(),
            docs: g.str_of("docs").to_owned(),
        }
    }
}

/// Corps de `PUT /api/connectors/apps/google` (identifiant et secret collés depuis Google).
/// Un secret laissé vide garde celui qui est enregistré (`saved`).
pub fn google_app_body(client_id: &str, secret: &str, saved: Option<&str>) -> Result<Value, String> {
    let id = client_id.trim();
    if !id.ends_with(".apps.googleusercontent.com") || id.contains(char::is_whitespace) || id.len() <= ".apps.googleusercontent.com".len() {
        return Err("Identifiant client invalide : collez celui que Google affiche, il se termine par « .apps.googleusercontent.com ».".into());
    }
    let secret = secret.trim();
    let secret = match (secret.is_empty(), saved) {
        (true, Some(mask)) => mask.to_owned(),
        (true, None) => return Err("Collez aussi le secret du client (Google l’affiche sous l’identifiant).".into()),
        (false, _) => secret.to_owned(),
    };
    Ok(json!({ "clientId": id, "clientSecret": secret }))
}

/// Catalogue groupé par catégorie (ordre d'apparition), filtré par la recherche.
pub fn catalog_groups<'a>(entries: &'a [CatalogEntry], query: &str) -> Vec<(String, Vec<&'a CatalogEntry>)> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<(String, Vec<&CatalogEntry>)> = Vec::new();
    for e in entries {
        if !q.is_empty() && !format!("{} {} {}", e.name, e.description, e.category).to_lowercase().contains(&q) {
            continue;
        }
        match out.iter_mut().find(|(c, _)| *c == e.category) {
            Some((_, v)) => v.push(e),
            None => out.push((e.category.clone(), vec![e])),
        }
    }
    out
}

/// Formulaire d'ajout ou de modification d'un connecteur.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ConnectorForm {
    /// Identifiant du connecteur modifié (None : ajout).
    pub editing: Option<String>,
    pub name: String,
    pub kind: String,
    pub url: String,
    pub transport: String,
    pub headers: Vec<KvDraft>,
    pub client_id: String,
    /// Secret du client OAuth : saisi, ou masque d'une valeur enregistrée.
    pub client_secret: KvDraft,
    pub scope: String,
    pub command: String,
    pub args: String,
    pub cwd: String,
    pub env: Vec<KvDraft>,
    pub chat: bool,
    pub code: bool,
    pub catalog_id: Option<String>,
    /// Application OAuth partagée (connecteur Google) : gardée telle quelle.
    pub oauth_app: Option<String>,
    pub description: String,
    /// Catalogue « clé d'API » : une seule valeur, placée dans l'en-tête prévu.
    pub token: String,
    pub token_header: String,
    pub token_prefix: String,
    pub token_label: String,
    /// Catalogue « client OAuth à déclarer ».
    pub needs_client: bool,
    pub docs: String,
    pub show_advanced: bool,
}

impl ConnectorForm {
    /// Connecteur personnalisé (adresse distante).
    pub fn custom() -> Self {
        ConnectorForm { kind: "remote".into(), transport: "auto".into(), chat: true, code: true, ..Default::default() }
    }

    /// À partir d'une entrée du catalogue.
    pub fn from_catalog(e: &CatalogEntry) -> Self {
        let mut f = ConnectorForm {
            name: e.name.clone(),
            url: e.url.clone(),
            catalog_id: Some(e.id.clone()),
            oauth_app: e.oauth_app.clone(),
            scope: e.oauth_scope.clone().unwrap_or_default(),
            description: e.description.clone(),
            docs: e.docs.clone(),
            ..ConnectorForm::custom()
        };
        match e.auth.as_str() {
            "token" => {
                f.token_header = e.header.clone();
                f.token_prefix = e.prefix.clone();
                f.token_label = e.token_label.clone();
            }
            "oauth-client" => {
                f.needs_client = true;
                f.show_advanced = true;
            }
            _ => {}
        }
        f
    }

    /// Modification d'un connecteur existant (secrets masqués : gardés si laissés vides).
    pub fn from_connector(c: &Connector) -> Self {
        let r = &c.raw;
        let oauth = r.get("oauth").cloned().unwrap_or(Value::Null);
        let secret = oauth.str_of("clientSecret");
        let headers = kv_list(r.get("headers"));
        let client_id = oauth.str_of("clientId").to_owned();
        ConnectorForm {
            editing: Some(c.id.clone()),
            name: c.name.clone(),
            kind: c.kind.clone(),
            url: c.url.clone(),
            transport: r.opt_str("transport").unwrap_or("auto").to_owned(),
            show_advanced: !headers.is_empty() || !client_id.is_empty() || r.opt_str("transport").is_some_and(|t| t != "auto"),
            headers,
            client_id,
            client_secret: if secret.starts_with(SECRET_MASK) {
                KvDraft { key: "clientSecret".into(), value: String::new(), saved: Some(secret.to_owned()) }
            } else {
                KvDraft { key: "clientSecret".into(), value: secret.to_owned(), saved: None }
            },
            scope: oauth.str_of("scope").to_owned(),
            oauth_app: oauth.opt_str("app").map(str::to_owned),
            command: c.command.clone(),
            args: c.args.iter().map(|a| if a.contains(char::is_whitespace) || a.is_empty() { format!("\"{a}\"") } else { a.clone() }).collect::<Vec<_>>().join(" "),
            cwd: r.str_of("cwd").to_owned(),
            env: kv_list(r.get("env")),
            chat: c.chat,
            code: c.code,
            catalog_id: c.catalog_id.clone(),
            description: c.description.clone().unwrap_or_default(),
            ..Default::default()
        }
    }

    pub fn is_remote(&self) -> bool {
        self.kind != "local"
    }

    /// Corps envoyé au serveur (POST pour un ajout, PATCH pour une modification).
    pub fn to_json(&self) -> Result<Value, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Indiquez un nom.".into());
        }
        if name.chars().count() > 60 {
            return Err("Nom trop long (60 caractères au plus).".into());
        }
        let label = |e: String| e.replace("Serveur MCP « ", "Connecteur « ");
        let mut m = Map::new();
        m.insert("name".into(), name.into());
        m.insert("kind".into(), (if self.is_remote() { "remote" } else { "local" }).into());
        m.insert("chat".into(), self.chat.into());
        m.insert("code".into(), self.code.into());
        if let Some(id) = &self.catalog_id {
            m.insert("catalogId".into(), id.clone().into());
        }
        if !self.description.trim().is_empty() {
            m.insert("description".into(), self.description.trim().chars().take(300).collect::<String>().into());
        }
        if self.is_remote() {
            let url = self.url.trim();
            let lower = url.to_ascii_lowercase();
            let host = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")).unwrap_or("");
            if host.is_empty() || url.contains(char::is_whitespace) {
                return Err("Adresse invalide : une URL complète en https:// est attendue.".into());
            }
            m.insert("url".into(), url.into());
            m.insert("transport".into(), (if ["auto", "http", "sse"].contains(&self.transport.as_str()) { self.transport.as_str() } else { "auto" }).into());
            let mut headers = kv_object(name, &self.headers, true, false).map_err(label)?;
            if !self.token_header.is_empty() {
                let token = self.token.trim();
                if token.is_empty() && self.editing.is_none() {
                    return Err(format!("Indiquez la valeur : {}.", self.token_label.to_lowercase()));
                }
                if !token.is_empty() {
                    if token.contains(['\r', '\n', '\0']) {
                        return Err("Clé invalide (une seule ligne).".into());
                    }
                    let value = if token.starts_with(self.token_prefix.trim()) && !self.token_prefix.trim().is_empty() { token.to_owned() } else { format!("{}{token}", self.token_prefix) };
                    headers.insert(self.token_header.clone(), value.into());
                }
            }
            m.insert("headers".into(), Value::Object(headers));
            let client_id = self.client_id.trim();
            let secret = match (&self.client_secret.saved, self.client_secret.value.is_empty()) {
                (Some(mask), true) => mask.clone(),
                _ => self.client_secret.value.trim().to_owned(),
            };
            if self.needs_client && client_id.is_empty() && self.editing.is_none() {
                return Err("Ce service n’accepte que les applications déclarées : indiquez l’identifiant client OAuth créé chez lui.".into());
            }
            if !secret.is_empty() && client_id.is_empty() {
                return Err("Un secret OAuth demande aussi l’identifiant du client.".into());
            }
            let mut oauth = json!({ "clientId": client_id, "clientSecret": secret, "scope": self.scope.trim() });
            if let Some(app) = &self.oauth_app {
                oauth["app"] = app.clone().into();
            }
            m.insert("oauth".into(), oauth);
        } else {
            let command = self.command.trim();
            if command.is_empty() || command.contains(['\r', '\n', '\0']) {
                return Err("Indiquez la commande à lancer.".into());
            }
            let args = split_args(&self.args).map_err(|e| format!("Arguments invalides ({e})."))?;
            m.insert("command".into(), command.into());
            m.insert("args".into(), json!(args));
            m.insert("env".into(), Value::Object(kv_object(name, &self.env, false, false).map_err(label)?));
            m.insert("cwd".into(), self.cwd.trim().into());
        }
        Ok(Value::Object(m))
    }
}

/// Outil d'un connecteur (`GET /api/connectors/:id/tools`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ToolInfo {
    pub name: String,
    pub title: String,
    pub description: String,
    pub read_only: bool,
    pub destructive: bool,
    pub policy: String,
    /// Politique propre à l'outil (sinon celle de sa catégorie).
    pub custom: bool,
}

impl ToolInfo {
    pub fn list(v: &Value) -> Vec<ToolInfo> {
        v.arr_of("tools")
            .iter()
            .filter_map(|t| {
                Some(ToolInfo {
                    name: t.opt_str("name")?.to_owned(),
                    title: t.str_of("title").to_owned(),
                    description: t.str_of("description").to_owned(),
                    read_only: t.bool_of("readOnly"),
                    destructive: t.bool_of("destructive"),
                    policy: t.opt_str("policy").unwrap_or("ask").to_owned(),
                    custom: t.bool_of("custom"),
                })
            })
            .collect()
    }

    /// Nom affiché (titre s'il y en a un).
    pub fn display(&self) -> &str {
        if self.title.is_empty() { &self.name } else { &self.title }
    }
}

/// Corps de `PUT /:id/policies` pour un outil : revenir à la politique de sa catégorie
/// quand on choisit celle-ci.
pub fn tool_policy_body(tool: &ToolInfo, policy: &str, read_policy: &str, write_policy: &str) -> Value {
    let category = if tool.read_only { read_policy } else { write_policy };
    let value = if policy == category { Value::Null } else { Value::String(policy.to_owned()) };
    json!({ "tools": { tool.name.clone(): value } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({
            "id": "notion", "name": "Notion", "kind": "remote", "url": "https://mcp.notion.com/mcp", "transport": "auto",
            "headers": {}, "enabled": true, "chat": true, "code": false, "readPolicy": "allow", "writePolicy": "ask",
            "status": "needs_auth", "error": "Connexion au compte requise", "auth": { "mode": "oauth", "tokens": false, "pending": false },
            "tools": null, "catalogId": "notion"
        })
    }

    #[test]
    fn reads_connectors_and_states() {
        let c = Connector::from_json(&sample()).unwrap();
        assert_eq!((c.id.as_str(), c.name.as_str(), c.is_remote(), c.chat, c.code), ("notion", "Notion", true, true, false));
        assert_eq!((c.status_label(), c.status_tone()), ("Connexion requise", "wait"));
        assert!(c.wants_sign_in() && !c.can_sign_out());
        assert_eq!(c.scopes_label(), "Chat");
        let mut connected = sample();
        connected["status"] = json!("connected");
        connected["auth"]["tokens"] = json!(true);
        connected["tools"] = json!(12);
        connected["server"] = json!({ "name": "Notion MCP" });
        let c = Connector::from_json(&connected).unwrap();
        assert_eq!((c.status_label(), c.tools, c.server.as_deref()), ("Connecté", Some(12), Some("Notion MCP")));
        assert!(!c.wants_sign_in() && c.can_sign_out());
        let mut pending = sample();
        pending["auth"]["pending"] = json!(true);
        assert_eq!(Connector::from_json(&pending).unwrap().status_label(), "En attente du navigateur");
        let local = Connector::from_json(&json!({ "id": "fs", "name": "Fichiers", "kind": "local", "command": "npx", "args": ["-y", "server files", "C:\\x"] })).unwrap();
        assert_eq!(local.target(), "npx -y \"server files\" C:\\x");
        assert!(!local.wants_sign_in());
        assert_eq!(Connector::list(&json!({ "connectors": [sample(), { "name": "sans id" }] })).len(), 1);
    }

    #[test]
    fn catalog_is_grouped_and_filtered() {
        let v = json!({ "catalog": [
            { "id": "notion", "name": "Notion", "url": "https://mcp.notion.com/mcp", "auth": "oauth", "category": "Productivité", "description": "Pages" },
            { "id": "linear", "name": "Linear", "url": "https://mcp.linear.app/mcp", "auth": "oauth", "category": "Développement", "description": "Tickets" },
            { "id": "github", "name": "GitHub", "url": "https://api.githubcopilot.com/mcp/", "auth": "token", "header": "Authorization", "prefix": "Bearer ", "tokenLabel": "Jeton GitHub", "category": "Développement" },
            { "id": "asana", "name": "Asana", "url": "https://mcp.asana.com/v2/mcp", "auth": "oauth-client", "category": "Productivité" }
        ] });
        let entries = CatalogEntry::list(&v);
        assert_eq!(entries.len(), 4);
        let groups = catalog_groups(&entries, "");
        assert_eq!(groups.iter().map(|(c, v)| (c.as_str(), v.len())).collect::<Vec<_>>(), vec![("Productivité", 2), ("Développement", 2)]);
        assert_eq!(catalog_groups(&entries, "ticket").iter().map(|(_, v)| v[0].id.as_str()).collect::<Vec<_>>(), vec!["linear"]);
        assert_eq!(entries[2].auth_label(), "Clé d’API");
        assert_eq!(entries[3].auth_label(), "Client OAuth à déclarer");
    }

    #[test]
    fn form_builds_bodies_and_validates() {
        let mut f = ConnectorForm::custom();
        assert_eq!(f.to_json().unwrap_err(), "Indiquez un nom.");
        f.name = "Mon service".into();
        assert!(f.to_json().unwrap_err().contains("Adresse invalide"));
        f.url = "https://exemple.org/mcp".into();
        let body = f.to_json().unwrap();
        assert_eq!(body["kind"], "remote");
        assert_eq!(body["transport"], "auto");
        assert_eq!(body["headers"], json!({}));
        assert_eq!(body["oauth"], json!({ "clientId": "", "clientSecret": "", "scope": "" }));
        f.client_secret.value = "s".into();
        assert!(f.to_json().unwrap_err().contains("identifiant du client"));
        // Catalogue « clé d'API » : la clé va dans l'en-tête prévu, préfixe ajouté une fois.
        let gh = CatalogEntry { id: "github".into(), name: "GitHub".into(), url: "https://api.githubcopilot.com/mcp/".into(), auth: "token".into(), header: "Authorization".into(), prefix: "Bearer ".into(), token_label: "Jeton GitHub".into(), ..Default::default() };
        let mut f = ConnectorForm::from_catalog(&gh);
        assert!(f.to_json().unwrap_err().contains("jeton github"));
        f.token = "ghp_123".into();
        assert_eq!(f.to_json().unwrap()["headers"], json!({ "Authorization": "Bearer ghp_123" }));
        f.token = "Bearer ghp_123".into();
        assert_eq!(f.to_json().unwrap()["headers"], json!({ "Authorization": "Bearer ghp_123" }));
        assert_eq!(f.to_json().unwrap()["catalogId"], "github");
        // Client OAuth exigé.
        let asana = CatalogEntry { id: "asana".into(), name: "Asana".into(), url: "https://mcp.asana.com/v2/mcp".into(), auth: "oauth-client".into(), ..Default::default() };
        let mut f = ConnectorForm::from_catalog(&asana);
        assert!(f.show_advanced);
        assert!(f.to_json().unwrap_err().contains("identifiant client OAuth"));
        f.client_id = "cid".into();
        assert_eq!(f.to_json().unwrap()["oauth"]["clientId"], "cid");
        // Local.
        let mut f = ConnectorForm { kind: "local".into(), name: "Fichiers".into(), ..ConnectorForm::custom() };
        assert!(f.to_json().unwrap_err().contains("commande"));
        f.command = "npx".into();
        f.args = "-y \"@scope/serveur fichiers\" C:\\Docs".into();
        f.env = vec![KvDraft { key: "API_KEY".into(), value: "abc".into(), saved: None }];
        let body = f.to_json().unwrap();
        assert_eq!(body["args"], json!(["-y", "@scope/serveur fichiers", "C:\\Docs"]));
        assert_eq!(body["env"], json!({ "API_KEY": "abc" }));
        assert!(body.get("url").is_none());
        f.env.push(KvDraft { key: "API_KEY".into(), value: "x".into(), saved: None });
        assert!(f.to_json().unwrap_err().starts_with("Connecteur « Fichiers »"));
    }

    #[test]
    fn editing_keeps_masked_secrets() {
        let mut v = sample();
        v["headers"] = json!({ "Authorization": "••••1234", "X-Trace": "1" });
        v["oauth"] = json!({ "clientId": "cid", "clientSecret": "••••cret" });
        let f = ConnectorForm::from_connector(&Connector::from_json(&v).unwrap());
        assert!(f.show_advanced);
        assert_eq!(f.editing.as_deref(), Some("notion"));
        assert_eq!(f.client_secret.saved.as_deref(), Some("••••cret"));
        let body = f.to_json().unwrap();
        assert_eq!(body["headers"]["Authorization"], "••••1234", "laissé vide : masque renvoyé, valeur gardée par le serveur");
        assert_eq!(body["oauth"]["clientSecret"], "••••cret");
        let local = Connector::from_json(&json!({ "id": "fs", "name": "Fs", "kind": "local", "command": "node", "args": ["server.js", "a b", ""] })).unwrap();
        assert_eq!(ConnectorForm::from_connector(&local).args, "server.js \"a b\" \"\"");
        assert_eq!(split_args(&ConnectorForm::from_connector(&local).args).unwrap(), vec!["server.js", "a b", ""]);
    }

    #[test]
    fn google_access_and_one_click() {
        let v = json!({ "catalog": [
            { "id": "gmail", "name": "Gmail", "url": "https://gmailmcp.googleapis.com/mcp/v1", "auth": "google", "category": "Google", "oauth": { "app": "google", "scope": "s1 s2" } },
            { "id": "github", "name": "GitHub", "url": "https://api.githubcopilot.com/mcp/", "auth": "token" }
        ], "apps": { "google": { "configured": true, "clientId": "1-a.apps.googleusercontent.com", "clientSecret": "••••cret", "setupUrl": "https://console.cloud.google.com/auth/overview/personal?clientType=desktop" } } });
        let entries = CatalogEntry::list(&v);
        assert!(entries[0].one_click() && !entries[1].one_click());
        assert_eq!(entries[0].auth_label(), "Compte Google");
        assert_eq!((entries[0].oauth_app.as_deref(), entries[0].oauth_scope.as_deref()), (Some("google"), Some("s1 s2")));
        let app = SharedApp::google(&v);
        assert!(app.configured);
        assert_eq!((app.client_id.as_str(), app.secret_mask.as_deref()), ("1-a.apps.googleusercontent.com", Some("••••cret")));
        assert!(app.setup_url.contains("clientType=desktop"));
        assert!(!SharedApp::google(&json!({})).configured);
        // Formulaire d'un service Google : l'application partagée et la portée suivent.
        let mut f = ConnectorForm::from_catalog(&entries[0]);
        let body = f.to_json().unwrap();
        assert_eq!(body["oauth"]["app"], "google");
        assert_eq!(body["oauth"]["scope"], "s1 s2");
        f.oauth_app = None;
        assert!(f.to_json().unwrap()["oauth"].get("app").is_none());
        // Accès Google collé.
        assert!(google_app_body("abc", "s", None).unwrap_err().contains(".apps.googleusercontent.com"));
        assert!(google_app_body(".apps.googleusercontent.com", "s", None).is_err());
        assert!(google_app_body("1-a.apps.googleusercontent.com", " ", None).unwrap_err().contains("secret"));
        assert_eq!(google_app_body(" 1-a.apps.googleusercontent.com ", " GOCSPX-x ", None).unwrap(), json!({ "clientId": "1-a.apps.googleusercontent.com", "clientSecret": "GOCSPX-x" }));
        assert_eq!(google_app_body("1-a.apps.googleusercontent.com", "", Some("••••cret")).unwrap()["clientSecret"], "••••cret", "secret enregistré gardé");
    }

    #[test]
    fn tool_policies() {
        let tools = ToolInfo::list(&json!({ "tools": [
            { "name": "search", "title": "Recherche", "readOnly": true, "policy": "allow" },
            { "name": "delete", "readOnly": false, "destructive": true, "policy": "deny", "custom": true }
        ] }));
        assert_eq!((tools[0].display(), tools[1].display()), ("Recherche", "delete"));
        assert_eq!(tool_policy_body(&tools[0], "allow", "allow", "ask"), json!({ "tools": { "search": null } }), "politique de la catégorie : rien de propre");
        assert_eq!(tool_policy_body(&tools[1], "deny", "allow", "ask"), json!({ "tools": { "delete": "deny" } }));
        assert_eq!(policy_label("deny"), "Ne jamais autoriser");
    }
}
