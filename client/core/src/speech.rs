//! Saisie vocale (contrat `../docs/contrat-voix.md`) : le micro de cette machine, l'API
//! `/api/speech` du serveur (modèles, installation, transcription) et ce que les deux saisies
//! et les réglages en partagent. Le bouton et la barre de dictée sont dans [`Dictation`].
//!
//! Le micro n'est ouvert que pendant l'écoute, sur un fil à lui. Trois choses le referment,
//! sans rien demander à l'interface : le [`Recorder`] abandonné (annulation, fermeture,
//! panique), la durée maximale, et une interface qui ne se dessine plus depuis [`UNSEEN`]
//! (fenêtre réduite, écran remplacé) : on n'écoute jamais sans le montrer.

mod dictation;
mod draft;
mod live;

use std::collections::VecDeque;
use std::io;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::api::{Api, ApiError, ApiResult, JsonExt};
use crate::http::{self, Cancel, Request};
use crate::prefs::Prefs;
use crate::task::{self, Task};

pub use dictation::{BAR_MIN, Dictation, MIC_SIZE, Written, layout, level_bars, model_title, progress};

/// Échantillons par seconde attendus par la reconnaissance vocale (mono, 16 bits).
pub const SAMPLE_RATE: usize = 16_000;
/// Durée maximale d'une dictée, en secondes : au-delà, elle s'arrête et se transcrit.
pub const MAX_SECS: usize = 600;
/// En dessous, il n'y a pas de parole à transcrire (clic malheureux).
const MIN_SAMPLES: usize = SAMPLE_RATE * 3 / 10;
/// Un niveau toutes les 50 ms.
const LEVEL_STEP: usize = SAMPLE_RATE / 20;
/// Délai sans être dessinée après lequel l'écoute s'arrête. Une machine occupée par un modèle
/// peut sauter des images pendant une seconde ou deux sans que la fenêtre soit cachée.
pub const UNSEEN: Duration = Duration::from_secs(5);
/// Amplitude (sur 32768) sous laquelle un enregistrement est vide : un vrai micro a toujours
/// plus de souffle que cela ; un micro coupé ne transmet que des zéros.
const SILENCE_PEAK: i16 = 8;

/// Préférence locale : micro choisi (absente : celui de Windows par défaut).
pub const DEVICE_PREF: &str = "voice.device";

// ---------------------------------------------------------------------------
// Micro

/// Un micro branché.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Celui que Windows utilise par défaut.
    pub default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MicError {
    /// Aucun micro branché ou activé.
    Missing,
    /// Windows interdit le micro aux applications de bureau.
    Denied,
    /// Pris par une autre application en mode exclusif.
    Busy,
    /// Débranché pendant l'écoute.
    Lost,
    Failed(String),
}

impl MicError {
    /// Ce qui s'est passé et quoi faire, en une ou deux phrases.
    pub fn message(&self) -> String {
        match self {
            MicError::Missing => "Aucun micro trouvé. Branchez-en un, puis réessayez.".into(),
            MicError::Denied => "Windows refuse l’accès au micro. Autorisez-le dans Paramètres › Confidentialité › Microphone, puis réessayez.".into(),
            MicError::Busy => "Une autre application garde le micro pour elle. Fermez-la, ou choisissez un autre micro dans les réglages.".into(),
            MicError::Lost => "Le micro a été débranché.".into(),
            MicError::Failed(detail) => format!("Le micro n’a pas démarré : {detail}"),
        }
    }
}

/// Le micro de la machine ; l'implémentation (WASAPI, donc `unsafe`) vit dans la coquille.
pub trait Microphone: Send + Sync {
    /// Micros branchés (bloquant : sur un fil de travail).
    fn devices(&self) -> Result<Vec<Device>, MicError>;

    /// Ouvre le micro (`None` : celui par défaut), appelle [`Capture::opened`], donne ce qu'il
    /// entend à [`Capture::push`] tant que [`Capture::running`] est vrai, puis le referme avant
    /// de rendre la main. Appelé sur un fil dédié.
    fn record(&self, device: Option<&str>, capture: &Capture) -> Result<(), MicError>;
}

static MICROPHONE: OnceLock<Box<dyn Microphone>> = OnceLock::new();

/// Installe l'implémentation (une fois, au démarrage de l'application).
pub fn install(microphone: Box<dyn Microphone>) {
    let _ = MICROPHONE.set(microphone);
}

pub fn microphone() -> Option<&'static dyn Microphone> {
    MICROPHONE.get().map(Box::as_ref)
}

/// Sans micro installé (tests, autres systèmes), le bouton n'est pas montré.
pub fn available() -> bool {
    MICROPHONE.get().is_some()
}

/// Pourquoi l'écoute s'est arrêtée.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// À la demande.
    Stopped,
    /// Durée maximale atteinte.
    Full,
    /// L'interface ne se dessine plus.
    Unseen,
    Failed(MicError),
}

#[derive(Default)]
struct Track {
    samples: Vec<i16>,
    levels: Vec<f32>,
}

/// Ce que le fil du micro et l'interface partagent pendant une écoute.
pub struct Capture {
    track: Mutex<Track>,
    live: AtomicBool,
    stop: AtomicBool,
    discarded: AtomicBool,
    seen: Mutex<Instant>,
    end: Mutex<Option<End>>,
}

impl Default for Capture {
    fn default() -> Self {
        Capture { track: Mutex::default(), live: AtomicBool::new(false), stop: AtomicBool::new(false), discarded: AtomicBool::new(false), seen: Mutex::new(Instant::now()), end: Mutex::new(None) }
    }
}

impl Capture {
    /// Le micro est ouvert : l'écoute commence.
    pub fn opened(&self) {
        self.live.store(true, Ordering::SeqCst);
    }

    /// Faut-il continuer d'écouter ?
    pub fn running(&self) -> bool {
        self.reason().is_none()
    }

    fn reason(&self) -> Option<End> {
        if self.stop.load(Ordering::SeqCst) {
            Some(End::Stopped)
        } else if self.track.lock().samples.len() >= SAMPLE_RATE * MAX_SECS {
            Some(End::Full)
        } else if self.seen.lock().elapsed() >= UNSEEN {
            Some(End::Unseen)
        } else {
            None
        }
    }

    /// Ajoute ce que le micro vient d'entendre (mono, 16 bits, [`SAMPLE_RATE`]).
    pub fn push(&self, samples: &[i16]) {
        let mut t = self.track.lock();
        let room = (SAMPLE_RATE * MAX_SECS).saturating_sub(t.samples.len());
        t.samples.extend_from_slice(&samples[..samples.len().min(room)]);
        while (t.levels.len() + 1) * LEVEL_STEP <= t.samples.len() {
            let from = t.levels.len() * LEVEL_STEP;
            let level = rms(&t.samples[from..from + LEVEL_STEP]);
            t.levels.push(level);
        }
    }

    fn stop(&self, discard: bool) {
        if discard {
            self.discarded.store(true, Ordering::SeqCst);
        }
        self.stop.store(true, Ordering::SeqCst);
    }

    fn finish(&self, result: Result<(), MicError>) {
        *self.end.lock() = Some(match result {
            Ok(()) => self.reason().unwrap_or(End::Stopped),
            Err(e) => End::Failed(e),
        });
    }
}

/// Une écoute en cours. L'abandonner referme le micro.
pub struct Recorder {
    capture: Arc<Capture>,
}

impl Recorder {
    /// Ouvre le micro sur un fil à lui ; l'interface n'attend rien.
    pub fn start(ctx: &egui::Context, device: Option<String>) -> Self {
        let capture = Arc::new(Capture::default());
        let (c, ctx) = (capture.clone(), ctx.clone());
        let spawned = std::thread::Builder::new().name("hector-micro".into()).spawn(move || {
            let run = || microphone().map_or(Err(MicError::Missing), |m| m.record(device.as_deref(), &c));
            c.finish(catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| Err(MicError::Failed("erreur interne.".into()))));
            ctx.request_repaint();
        });
        if let Err(e) = spawned {
            capture.finish(Err(MicError::Failed(e.to_string())));
        }
        Recorder { capture }
    }

    /// L'écoute est à l'écran (à chaque image).
    pub fn keep_alive(&self) {
        *self.capture.seen.lock() = Instant::now();
    }

    /// Le micro s'ouvre encore (un casque Bluetooth prend une ou deux secondes).
    pub fn opening(&self) -> bool {
        !self.capture.live.load(Ordering::SeqCst)
    }

    /// Secondes enregistrées.
    pub fn secs(&self) -> f32 {
        self.capture.track.lock().samples.len() as f32 / SAMPLE_RATE as f32
    }

    /// Les `n` derniers niveaux (0 → 1, un toutes les 50 ms) et l'avancement (0 → 1) du suivant.
    pub fn levels(&self, n: usize) -> (Vec<f32>, f32) {
        let t = self.capture.track.lock();
        let partial = (t.samples.len() - t.levels.len() * LEVEL_STEP) as f32 / LEVEL_STEP as f32;
        (t.levels[t.levels.len().saturating_sub(n)..].to_vec(), partial.clamp(0.0, 1.0))
    }

    pub fn end(&self) -> Option<End> {
        self.capture.end.lock().clone()
    }

    /// Une copie de ces échantillons.
    fn copy(&self, range: Range<usize>) -> Vec<i16> {
        self.capture.track.lock().samples.get(range).unwrap_or_default().to_vec()
    }

    /// Tous les niveaux et le nombre d'échantillons.
    fn with_levels<R>(&self, f: impl FnOnce(&[f32], usize) -> R) -> R {
        let t = self.capture.track.lock();
        f(&t.levels, t.samples.len())
    }

    fn discarded(&self) -> bool {
        self.capture.discarded.load(Ordering::SeqCst)
    }

    /// Arrête l'écoute et garde ce qu'elle a enregistré.
    pub fn finish(self) -> Take {
        self.capture.stop(false);
        Take { capture: self.capture.clone(), from: 0 }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.capture.stop(false);
    }
}

/// Enregistrement d'une écoute terminée.
#[derive(Clone)]
pub struct Take {
    capture: Arc<Capture>,
    /// Ce qui précède a déjà été transcrit.
    from: usize,
}

impl Take {
    /// La suite seulement, à partir de cet échantillon.
    fn after(self, from: usize) -> Self {
        Take { from, ..self }
    }

    /// Une copie des échantillons, une fois le micro refermé (bloquant : sur un fil de travail).
    /// Un pilote qui ne répond plus ne retient pas ce qui est déjà enregistré.
    pub fn samples(&self) -> Vec<i16> {
        let limit = Instant::now() + Duration::from_secs(1);
        while self.capture.end.lock().is_none() && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.capture.track.lock().samples.get(self.from..).unwrap_or_default().to_vec()
    }
}

/// Volume moyen (0 → 1).
pub fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s).powi(2)).sum();
    ((sum / samples.len() as f64).sqrt() / 32768.0) as f32
}

/// Hauteur à dessiner pour un volume (0 → 1) : l'oreille entend en décibels, une voix posée se
/// tient entre −45 et −12.
pub fn loudness(rms: f32) -> f32 {
    if rms <= 0.0 {
        return 0.0;
    }
    ((20.0 * rms.log10() + 52.0) / 40.0).clamp(0.0, 1.0)
}

/// Le micro n'a transmis aucun son (coupé sur l'appareil, ou par Windows).
fn is_silent(samples: &[i16]) -> bool {
    samples.iter().all(|s| s.unsigned_abs() < SILENCE_PEAK.unsigned_abs())
}

/// Fichier WAV (PCM 16 bits, mono, [`SAMPLE_RATE`]).
pub fn wav(samples: &[i16]) -> Vec<u8> {
    let (rate, data) = (SAMPLE_RATE as u32, (samples.len() * 2) as u32);
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Ouvre la page « Microphone » des paramètres de Windows, sur un fil de travail.
pub fn open_privacy_settings(ctx: &egui::Context) {
    drop(Task::spawn(ctx, || opener::open("ms-settings:privacy-microphone").is_ok()));
}

// ---------------------------------------------------------------------------
// Serveur

/// Modèle de reconnaissance vocale du catalogue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub description: String,
    pub size: u64,
    pub installed: bool,
    /// Le plus léger, proposé par défaut.
    pub lightest: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DownloadState {
    #[default]
    Downloading,
    Verifying,
    Extracting,
    Error,
}

/// Installation en cours, ou échouée.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Download {
    pub model: String,
    pub state: DownloadState,
    pub received: u64,
    pub total: u64,
    pub error: Option<String>,
}

impl Download {
    pub fn busy(&self) -> bool {
        self.state != DownloadState::Error
    }

    pub fn progress(&self) -> Option<f32> {
        (self.state == DownloadState::Downloading && self.total > 0).then(|| (self.received as f32 / self.total as f32).clamp(0.0, 1.0))
    }
}

/// État de la reconnaissance vocale (`GET /api/speech/status`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub supported: bool,
    pub reason: Option<String>,
    pub ready: bool,
    pub engine_installed: bool,
    pub engine_size: u64,
    pub models: Vec<Model>,
    pub model: String,
    pub language: String,
    pub download: Option<Download>,
}

impl Status {
    pub fn from_json(v: &Value) -> Self {
        let size = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        let engine = v.get("engine").cloned().unwrap_or(Value::Null);
        let download = v.get("download").filter(|d| d.is_object()).map(|d| Download {
            model: d.str_of("model").to_owned(),
            state: match d.str_of("state") {
                "verifying" => DownloadState::Verifying,
                "extracting" => DownloadState::Extracting,
                "error" => DownloadState::Error,
                _ => DownloadState::Downloading,
            },
            received: size(d, "received"),
            total: size(d, "total"),
            error: d.opt_str("error").map(str::to_owned),
        });
        Status {
            supported: v.bool_of("supported"),
            reason: v.opt_str("reason").map(str::to_owned),
            ready: v.bool_of("ready"),
            engine_installed: engine.bool_of("installed"),
            engine_size: size(&engine, "size"),
            models: v
                .arr_of("models")
                .iter()
                .map(|m| Model {
                    id: m.str_of("id").to_owned(),
                    label: m.str_of("label").to_owned(),
                    description: m.str_of("description").to_owned(),
                    size: size(m, "size"),
                    installed: m.bool_of("installed"),
                    lightest: m.bool_of("recommended"),
                })
                .collect(),
            model: v.str_of("model").to_owned(),
            language: v.opt_str("language").unwrap_or("auto").to_owned(),
            download,
        }
    }

    pub fn find(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.id == id)
    }

    /// Octets à télécharger pour se servir de ce modèle : le moteur compris s'il manque.
    pub fn to_download(&self, id: &str) -> u64 {
        self.find(id).map_or(0, |m| if m.installed { 0 } else { m.size }) + if self.engine_installed { 0 } else { self.engine_size }
    }

    pub fn installing(&self) -> bool {
        self.download.as_ref().is_some_and(Download::busy)
    }
}

type Job = Box<dyn FnOnce(&Api) -> ApiResult<Status> + Send>;

struct Inner {
    api: Api,
    status: Option<Status>,
    error: Option<ApiError>,
    device: Option<String>,
    task: Option<Task<ApiResult<Status>>>,
    jobs: VecDeque<Job>,
    next_poll: f64,
}

/// Ce que l'application sait de la reconnaissance vocale : le même état pour les deux saisies
/// et les réglages. Peu coûteux à cloner. Les appels partent un à un sur un fil de travail.
#[derive(Clone)]
pub struct Store {
    inner: Arc<Mutex<Inner>>,
}

impl Store {
    pub fn new(api: Api, prefs: &Prefs) -> Self {
        let device = prefs.str(DEVICE_PREF).filter(|s| !s.is_empty()).map(str::to_owned);
        Store { inner: Arc::new(Mutex::new(Inner { api, status: None, error: None, device, task: None, jobs: VecDeque::new(), next_poll: 0.0 })) }
    }

    pub fn api(&self) -> Api {
        self.inner.lock().api.clone()
    }

    pub fn status(&self) -> Option<Status> {
        self.inner.lock().status.clone()
    }

    /// Dernier appel refusé, ou serveur injoignable.
    pub fn error(&self) -> Option<ApiError> {
        self.inner.lock().error.clone()
    }

    pub fn ready(&self) -> bool {
        self.inner.lock().status.as_ref().is_some_and(|s| s.ready)
    }

    pub fn installing(&self) -> bool {
        self.inner.lock().status.as_ref().is_some_and(Status::installing)
    }

    /// Un appel est en cours ou attend son tour.
    pub fn busy(&self) -> bool {
        let i = self.inner.lock();
        i.task.is_some() || !i.jobs.is_empty()
    }

    fn language(&self) -> String {
        self.inner.lock().status.as_ref().map_or_else(|| "auto".to_owned(), |s| s.language.clone())
    }

    /// Micro choisi (`None` : celui de Windows par défaut).
    pub fn device(&self) -> Option<String> {
        self.inner.lock().device.clone()
    }

    pub fn set_device(&self, prefs: &mut Prefs, device: Option<String>) {
        match &device {
            Some(id) => prefs.set(DEVICE_PREF, id.as_str()),
            None => prefs.remove(DEVICE_PREF),
        }
        self.inner.lock().device = device;
    }

    fn run(&self, ctx: &egui::Context, job: impl FnOnce(&Api) -> ApiResult<Value> + Send + 'static) {
        self.inner.lock().jobs.push_back(Box::new(move |api| job(api).map(|v| Status::from_json(&v))));
        self.poll(ctx);
    }

    /// Relit l'état.
    pub fn refresh(&self, ctx: &egui::Context) {
        if !self.busy() {
            self.run(ctx, |api| api.get("/api/speech/status"));
        }
    }

    /// Télécharge le moteur (s'il manque) et ce modèle, qui devient le modèle choisi.
    pub fn install_model(&self, ctx: &egui::Context, id: &str) {
        let body = json!({ "model": id });
        self.run(ctx, move |api| api.post("/api/speech/install", &body));
    }

    pub fn cancel_install(&self, ctx: &egui::Context) {
        self.run(ctx, |api| api.post("/api/speech/cancel", &json!({})));
    }

    pub fn delete_model(&self, ctx: &egui::Context, id: &str) {
        let path = format!("/api/speech/models/{}", http::enc(id));
        self.run(ctx, move |api| api.delete(&path));
    }

    /// Choisit un modèle installé. L'affichage suit aussitôt ; la réponse du serveur fait foi.
    pub fn choose_model(&self, ctx: &egui::Context, id: &str) {
        if let Some(s) = self.inner.lock().status.as_mut() {
            s.model = id.to_owned();
        }
        let body = json!({ "model": id });
        self.run(ctx, move |api| api.patch("/api/speech", &body));
    }

    pub fn set_language(&self, ctx: &egui::Context, language: &str) {
        if let Some(s) = self.inner.lock().status.as_mut() {
            s.language = language.to_owned();
        }
        let body = json!({ "language": language });
        self.run(ctx, move |api| api.patch("/api/speech", &body));
    }

    /// À chaque image où la voix est à l'écran : réponse reçue, appel suivant, et relecture
    /// régulière pendant une installation.
    pub fn poll(&self, ctx: &egui::Context) {
        let mut i = self.inner.lock();
        if let Some(r) = task::poll(&mut i.task) {
            match r {
                Ok(s) => {
                    i.status = Some(s);
                    i.error = None;
                }
                Err(e) => i.error = Some(e),
            }
        }
        if i.task.is_some() {
            return;
        }
        if i.jobs.is_empty() && i.status.as_ref().is_some_and(Status::installing) {
            let now = ctx.input(|i| i.time);
            if now >= i.next_poll {
                i.next_poll = now + 0.4;
                i.jobs.push_back(Box::new(|api| api.get("/api/speech/status").map(|v| Status::from_json(&v))));
            } else {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
        }
        if let Some(job) = i.jobs.pop_front() {
            let api = i.api.clone();
            i.task = Some(Task::spawn(ctx, move || job(&api)));
        }
    }
}

/// Ce que la reconnaissance a donné.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard {
    Text(String),
    /// Du son, mais aucune parole.
    Nothing,
    /// Le micro n'a rien transmis.
    Silence,
}

/// Le micro a-t-il transmis du son ? (Essai sans modèle installé ; bloquant.)
pub fn listen_only(take: Take) -> Heard {
    if is_silent(&take.samples()) { Heard::Silence } else { Heard::Nothing }
}

/// Transcrit un enregistrement (bloquant ; `cancel` coupe la connexion, ce qui arrête le
/// moteur du serveur).
pub fn transcribe(store: &Store, take: Take, cancel: &Cancel) -> ApiResult<Heard> {
    let samples = take.samples();
    drop(take);
    if samples.len() < MIN_SAMPLES {
        return Ok(Heard::Nothing);
    }
    if is_silent(&samples) {
        return Ok(Heard::Silence);
    }
    let text = recognize(store, &samples, cancel, "final")?.text;
    Ok(if text.is_empty() { Heard::Nothing } else { Heard::Text(text) })
}

/// Une phrase reconnue ; secondes depuis le début de l'audio envoyé.
struct Segment {
    start: f32,
    end: f32,
    text: String,
}

struct Reply {
    text: String,
    segments: Vec<Segment>,
}

/// Envoie de l'audio au serveur (bloquant). `live` : `partial` pour un aperçu pendant l'écoute,
/// `final` pour la fin d'une dictée ; le serveur garde le modèle chargé de l'un à l'autre.
fn recognize(store: &Store, samples: &[i16], cancel: &Cancel, live: &str) -> ApiResult<Reply> {
    let body = wav(samples);
    let path = format!("/api/speech/transcribe?live={live}&language={}", http::enc(&store.language()));
    // Pas de délai : dix minutes de parole sur un petit processeur en demandent plusieurs.
    let req = Request { method: "POST", path: &path, body: Some(&body), accept: "application/json", idle_timeout: None, cancel: Some(cancel) };
    let failed = |e: io::Error| if cancel.is_cancelled() { ApiError::cancelled() } else { ApiError::network(e) };
    let resp = http::send_typed(store.api().addr(), &req, "audio/wav").map_err(failed)?;
    let status = resp.status;
    let data = crate::api::parse_json(&resp.read_all().map_err(failed)?).unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let message = data.opt_str("error").unwrap_or("La transcription a échoué.").to_owned();
        return Err(ApiError { status, message, data: Some(data) });
    }
    let secs = |s: &Value, k: &str| s.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32;
    let segments = data.arr_of("segments").iter().map(|s| Segment { start: secs(s, "start"), end: secs(s, "end"), text: s.str_of("text").to_owned() }).collect();
    Ok(Reply { text: data.str_of("text").trim().to_owned(), segments })
}

/// Une dictée commence : le serveur charge le modèle pendant les premiers mots.
fn warm_up(ctx: &egui::Context, store: &Store) {
    let api = store.api();
    drop(Task::spawn(ctx, move || api.post("/api/speech/warm", &json!({})).is_ok()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_says_what_it_holds() {
        let w = wav(&[0, 1, -1, i16::MAX]);
        assert_eq!(w.len(), 44 + 8);
        assert_eq!((&w[0..4], &w[8..16], &w[36..40]), (&b"RIFF"[..], &b"WAVEfmt "[..], &b"data"[..]));
        let u32_at = |i: usize| u32::from_le_bytes(w[i..i + 4].try_into().unwrap());
        let u16_at = |i: usize| u16::from_le_bytes(w[i..i + 2].try_into().unwrap());
        assert_eq!((u32_at(4), u32_at(40)), (36 + 8, 8));
        assert_eq!((u16_at(20), u16_at(22), u32_at(24), u32_at(28), u16_at(32), u16_at(34)), (1, 1, 16_000, 32_000, 2, 16));
        assert_eq!(&w[44..], [0, 0, 1, 0, 255, 255, 255, 127]);
    }

    #[test]
    fn levels_follow_the_voice() {
        assert_eq!(rms(&[]), 0.0);
        assert!((rms(&[16384, -16384]) - 0.5).abs() < 1e-4);
        assert_eq!(loudness(0.0), 0.0);
        let (breath, voice, shout) = (loudness(0.001), loudness(0.05), loudness(0.9));
        assert!(breath < 0.05 && voice > 0.5 && voice < 0.9 && shout == 1.0, "{breath} {voice} {shout}");
        assert!(is_silent(&[0, 3, -7]) && !is_silent(&[0, 9]) && !is_silent(&[i16::MIN]));
    }

    #[test]
    fn a_capture_stops_when_asked_when_full_and_when_unseen() {
        let c = Capture::default();
        assert!(c.running());
        c.push(&vec![1000; LEVEL_STEP * 2 + 10]);
        {
            let t = c.track.lock();
            assert_eq!((t.levels.len(), t.samples.len()), (2, LEVEL_STEP * 2 + 10));
        }
        *c.seen.lock() = Instant::now() - UNSEEN;
        assert_eq!(c.reason(), Some(End::Unseen), "plus à l'écran : le micro se ferme");
        *c.seen.lock() = Instant::now();
        assert!(c.running());
        c.push(&vec![0; SAMPLE_RATE * MAX_SECS + 5]);
        assert_eq!(c.track.lock().samples.len(), SAMPLE_RATE * MAX_SECS, "jamais plus que la durée maximale");
        assert_eq!(c.reason(), Some(End::Full));
        c.stop(false);
        assert_eq!(c.reason(), Some(End::Stopped));
    }

    #[test]
    fn dropping_a_recorder_releases_the_microphone() {
        let capture = Arc::new(Capture::default());
        let r = Recorder { capture: capture.clone() };
        assert!(capture.running());
        drop(r);
        assert!(!capture.running());
    }

    #[test]
    fn a_device_lost_on_the_way_keeps_what_it_recorded() {
        let capture = Arc::new(Capture::default());
        capture.push(&[5; 100]);
        capture.finish(Err(MicError::Lost));
        let r = Recorder { capture };
        assert_eq!(r.end(), Some(End::Failed(MicError::Lost)));
        assert_eq!(r.finish().samples(), vec![5; 100]);
    }

    #[test]
    fn reads_the_status_of_the_contract() {
        let v = json!({
            "supported": true, "reason": null, "ready": false,
            "engine": { "installed": false, "version": "b5907", "size": 9_168_428 },
            "models": [
                { "id": "whisper-small-q5", "label": "Whisper Small", "description": "Léger.", "size": 190_085_487, "installed": false, "recommended": true },
                { "id": "parakeet-v3-q4k", "label": "Parakeet v3", "description": "Rapide.", "size": 415_611_879, "installed": true, "recommended": false },
            ],
            "model": "whisper-small-q5", "language": "auto",
            "download": { "model": "whisper-small-q5", "state": "downloading", "received": 50, "total": 200, "error": null },
        });
        let mut s = Status::from_json(&v);
        assert!(s.supported && !s.ready && s.installing());
        assert_eq!(s.to_download("whisper-small-q5"), 190_085_487 + 9_168_428, "moteur et modèle ensemble");
        assert_eq!(s.download.as_ref().and_then(Download::progress), Some(0.25));
        assert_eq!(s.models.iter().filter(|m| m.lightest).map(|m| m.id.as_str()).collect::<Vec<_>>(), ["whisper-small-q5"]);
        assert_eq!(s.to_download("parakeet-v3-q4k"), 9_168_428, "modèle déjà là, moteur effacé");
        s.engine_installed = true;
        assert_eq!((s.to_download("whisper-small-q5"), s.to_download("parakeet-v3-q4k")), (190_085_487, 0));
        let failed = Status::from_json(&json!({ "supported": true, "download": { "model": "x", "state": "error", "error": "Disque plein." } }));
        assert!(!failed.installing());
        assert_eq!(failed.download.and_then(|d| d.error).as_deref(), Some("Disque plein."));
        assert_eq!(Status::from_json(&Value::Null).language, "auto");
    }
}
