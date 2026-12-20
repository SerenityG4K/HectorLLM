//! UI Automation (contrat §1.3, `tree` et `element`) : arbre d'accessibilité d'une fenêtre et
//! actions sur ses éléments. Tout passe par un fil MTA dédié et durable, qui possède COM,
//! l'objet `IUIAutomation` et la table des références (`ref_N` → élément) ; les appels lui
//! arrivent par un canal. Un appel qui ne revient pas (appli bloquée) abandonne ce fil : le
//! suivant en démarre un autre (les anciennes références sont alors perdues).
//!
//! Lecture : parcours en profondeur de la vue de contrôle depuis la fenêtre, chaque pas
//! rapportant d'un coup les propriétés utiles (`…BuildCache`) : un aller-retour par élément.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::time::{Duration, Instant};

use hector_core::computer::{Element, ElementAction, Node, Rect};
use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_BSTR, VT_I4, VariantClear};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
    IUIAutomationRangeValuePattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationTreeWalker,
    IUIAutomationValuePattern, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId, UIA_E_ELEMENTNOTAVAILABLE,
    UIA_E_ELEMENTNOTENABLED, UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_ExpandCollapsePatternId,
    UIA_HasKeyboardFocusPropertyId, UIA_InvokePatternId, UIA_IsEnabledPropertyId, UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsOffscreenPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID, UIA_RangeValuePatternId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId,
    UIA_ValuePatternId, UIA_ValueValuePropertyId,
};
use windows::core::{BSTR, Interface};
use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint, MonitorFromRect};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use super::computer::{DpiScope, hwnd_of, is_window, window_info};

/// Budget de temps d'une lecture : au-delà, l'arbre est rendu tronqué.
const TREE_BUDGET: Duration = Duration::from_secs(6);
/// Attente maximale d'une réponse du fil (le serveur attend 45 s un arbre, 30 s le reste).
const TREE_WAIT: Duration = Duration::from_secs(30);
const ELEMENT_WAIT: Duration = Duration::from_secs(20);
/// Garde-fous du parcours.
const MAX_DEPTH: u32 = 64;
const MAX_VISITED: usize = 20_000;
/// Délais d'UI Automation vers une appli lente (par défaut : 2 s et 20 s).
const CONNECTION_TIMEOUT_MS: u32 = 2_000;
const TRANSACTION_TIMEOUT_MS: u32 = 5_000;
const MAX_NAME: usize = 200;
const MAX_VALUE: usize = 500;

const WINDOW_GONE: &str = "Window not found: it may have been closed. List the windows again.";
const STOPPED: &str = "UI Automation stopped unexpectedly: try again.";
const SLOW: &str = "UI Automation did not answer in time: the app may be busy or not responding. Take a screenshot instead.";

/// Rôles proposés par le filtre « interactive ».
const INTERACTIVE: [&str; 16] = [
    "button", "checkbox", "combobox", "dataitem", "document", "edit", "headeritem", "hyperlink", "listitem", "menuitem", "radiobutton",
    "slider", "spinner", "splitbutton", "tabitem", "treeitem",
];

/// Type de contrôle UI Automation → rôle en anglais minuscule.
pub(super) fn role_name(control_type: i32) -> &'static str {
    const ROLES: [&str; 41] = [
        "button", "calendar", "checkbox", "combobox", "edit", "hyperlink", "image", "listitem", "list", "menu", "menubar", "menuitem",
        "progressbar", "radiobutton", "scrollbar", "slider", "spinner", "statusbar", "tab", "tabitem", "text", "toolbar", "tooltip", "tree",
        "treeitem", "custom", "group", "thumb", "datagrid", "dataitem", "document", "splitbutton", "window", "pane", "header", "headeritem",
        "table", "titlebar", "separator", "semanticzoom", "appbar",
    ];
    usize::try_from(control_type - 50_000).ok().and_then(|i| ROLES.get(i)).copied().unwrap_or("unknown")
}

/// Élément gardé par le filtre « interactive » : un rôle cliquable ou saisissable, ou tout
/// élément qui s'invoque.
pub(super) fn is_interactive(role: &str, invokable: bool) -> bool {
    invokable || INTERACTIVE.contains(&role)
}

/// Texte d'une ligne : blancs (retours à la ligne compris) réduits à une espace, coupé à `max`
/// caractères avec « … ».
pub(super) fn clip(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    let mut count = 0;
    for word in s.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()) {
        if count > 0 {
            if count >= max {
                out.push('…');
                return out;
            }
            out.push(' ');
            count += 1;
        }
        for c in word.chars() {
            if count >= max {
                out.push('…');
                return out;
            }
            out.push(c);
            count += 1;
        }
    }
    out
}

/// Propriétés d'un élément, lues dans le cache du pas qui l'a atteint.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Info {
    pub control_type: i32,
    pub name: String,
    pub value: Option<String>,
    pub rect: Option<Rect>,
    pub enabled: bool,
    pub focused: bool,
    pub offscreen: bool,
    pub toggle: Option<i32>,
    pub expand: Option<i32>,
    pub selected: Option<bool>,
    pub invokable: bool,
}

/// États du contrat, dans un ordre fixe.
pub(super) fn states(i: &Info) -> Vec<String> {
    let mut s = Vec::new();
    if i.focused {
        s.push("focused");
    }
    if !i.enabled {
        s.push("disabled");
    }
    if i.toggle == Some(1) {
        s.push("checked");
    }
    match i.expand {
        Some(0) => s.push("collapsed"),
        Some(1) | Some(2) => s.push("expanded"),
        _ => {}
    }
    if i.selected == Some(true) {
        s.push("selected");
    }
    if i.offscreen {
        s.push("offscreen");
    }
    s.into_iter().map(str::to_owned).collect()
}

/// Nœud du contrat : nom ≤ 200 caractères, valeur ≤ 500 (absente si vide ou égale au nom).
pub(super) fn node(i: &Info, depth: u32, reference: String) -> Node {
    let name = clip(&i.name, MAX_NAME);
    let value = i.value.as_deref().map(|v| clip(v, MAX_VALUE)).filter(|v| !v.is_empty() && *v != name);
    Node { reference, role: role_name(i.control_type).to_owned(), name, value, states: states(i), rect: i.rect, depth }
}

/// Point à cliquer d'un rectangle : le centre de sa partie dans `screen` (None si elle est vide).
pub(super) fn visible_center(r: Rect, screen: Rect) -> Option<(i32, i32)> {
    let (x0, y0) = (r.x.max(screen.x), r.y.max(screen.y));
    let (x1, y1) = ((r.x + r.width).min(screen.x + screen.width), (r.y + r.height).min(screen.y + screen.height));
    (x1 > x0 && y1 > y0).then(|| (x0 + (x1 - x0) / 2, y0 + (y1 - y0) / 2))
}

/// VARIANT rendu par UI Automation, libéré à la fin de sa portée.
struct Var(VARIANT);

impl Drop for Var {
    fn drop(&mut self) {
        // SAFETY : VARIANT reçu de GetCachedPropertyValue, libéré une seule fois.
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

impl Var {
    fn string(&self) -> Option<String> {
        // SAFETY : le champ lu est celui qu'annonce `vt`.
        unsafe {
            let v = &self.0.Anonymous.Anonymous;
            (v.vt == VT_BSTR).then(|| v.Anonymous.bstrVal.to_string())
        }
    }
    fn int(&self) -> Option<i32> {
        // SAFETY : le champ lu est celui qu'annonce `vt`.
        unsafe {
            let v = &self.0.Anonymous.Anonymous;
            (v.vt == VT_I4).then_some(v.Anonymous.lVal)
        }
    }
    fn boolean(&self) -> Option<bool> {
        // SAFETY : le champ lu est celui qu'annonce `vt`.
        unsafe {
            let v = &self.0.Anonymous.Anonymous;
            (v.vt == VT_BOOL).then(|| v.Anonymous.boolVal.0 != 0)
        }
    }
}

fn cached(e: &IUIAutomationElement, p: UIA_PROPERTY_ID) -> Option<Var> {
    // SAFETY : propriété demandée dans la requête de cache de l'élément.
    unsafe { e.GetCachedPropertyValue(p) }.ok().map(Var)
}

fn describe(e: &IUIAutomationElement) -> Info {
    // SAFETY : lectures du cache rempli par le pas qui a atteint l'élément.
    unsafe {
        let rect = e.CachedBoundingRectangle().ok().filter(|r| r.right > r.left && r.bottom > r.top).map(|r| Rect {
            x: r.left,
            y: r.top,
            width: r.right - r.left,
            height: r.bottom - r.top,
        });
        Info {
            control_type: e.CachedControlType().map(|c| c.0).unwrap_or(0),
            name: e.CachedName().map(|b| b.to_string()).unwrap_or_default(),
            value: cached(e, UIA_ValueValuePropertyId).and_then(|v| v.string()),
            rect,
            enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true),
            focused: e.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false),
            offscreen: e.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false),
            toggle: cached(e, UIA_ToggleToggleStatePropertyId).and_then(|v| v.int()),
            expand: cached(e, UIA_ExpandCollapseExpandCollapseStatePropertyId).and_then(|v| v.int()),
            selected: cached(e, UIA_SelectionItemIsSelectedPropertyId).and_then(|v| v.boolean()),
            invokable: cached(e, UIA_IsInvokePatternAvailablePropertyId).and_then(|v| v.boolean()).unwrap_or(false),
        }
    }
}

fn com_err(e: windows::core::Error) -> String {
    match e.code().0 as u32 {
        UIA_E_ELEMENTNOTAVAILABLE => "The element is no longer available (the window changed): read the screen again with ComputerReadScreen.".into(),
        UIA_E_ELEMENTNOTENABLED => "The element is disabled.".into(),
        // UIA_E_TIMEOUT
        0x8013_1505 => SLOW.into(),
        _ => format!("UI Automation error: {} ({:#010x}).", e.message().trim(), e.code().0),
    }
}

fn virtual_screen() -> Rect {
    // SAFETY : simples lectures de métriques système.
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

fn on_a_display(x: i32, y: i32) -> bool {
    // SAFETY : aucun pointeur.
    !unsafe { MonitorFromPoint(windows_sys::Win32::Foundation::POINT { x, y }, MONITOR_DEFAULTTONULL) }.is_null()
}

/// Le rectangle touche-t-il un écran ? (UI Automation ne dit « offscreen » que pour un élément
/// défilé hors de vue, pas pour une fenêtre posée hors de tous les écrans.)
fn touches_a_display(r: Rect) -> bool {
    let r = windows_sys::Win32::Foundation::RECT { left: r.x, top: r.y, right: r.x + r.width, bottom: r.y + r.height };
    // SAFETY : lit un RECT local.
    !unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONULL) }.is_null()
}

struct Entry {
    window: u64,
    element: IUIAutomationElement,
}

/// État du fil UI Automation.
struct State {
    automation: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    cache: IUIAutomationCacheRequest,
    refs: HashMap<String, Entry>,
    next: u64,
}

impl State {
    fn new() -> Result<State, String> {
        // SAFETY : fil initialisé en MTA (voir `worker`) ; objets COM gardés par ce fil seul.
        unsafe {
            let automation: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
                .map_err(|e| format!("UI Automation is unavailable: {}", e.message()))?;
            if let Ok(a2) = automation.cast::<IUIAutomation2>() {
                let _ = a2.SetConnectionTimeout(CONNECTION_TIMEOUT_MS);
                let _ = a2.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS);
            }
            let walker = automation.ControlViewWalker().map_err(com_err)?;
            let cache = automation.CreateCacheRequest().map_err(com_err)?;
            for p in [
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_HasKeyboardFocusPropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_ValueValuePropertyId,
                UIA_ToggleToggleStatePropertyId,
                UIA_ExpandCollapseExpandCollapseStatePropertyId,
                UIA_SelectionItemIsSelectedPropertyId,
                UIA_IsInvokePatternAvailablePropertyId,
            ] {
                cache.AddProperty(p).map_err(com_err)?;
            }
            // Mode « Full » (par défaut) : les éléments restent vivants pour les actions.
            Ok(State { automation, walker, cache, refs: HashMap::new(), next: 0 })
        }
    }

    fn first_child(&self, e: &IUIAutomationElement) -> Option<IUIAutomationElement> {
        // SAFETY : objets de ce fil ; pas d'enfant = erreur vide, rendue None.
        unsafe { self.walker.GetFirstChildElementBuildCache(e, &self.cache) }.ok()
    }

    fn next_sibling(&self, e: &IUIAutomationElement) -> Option<IUIAutomationElement> {
        // SAFETY : comme `first_child`.
        unsafe { self.walker.GetNextSiblingElementBuildCache(e, &self.cache) }.ok()
    }

    fn tree(&mut self, window: u64, interactive: bool, max: usize) -> Result<(Vec<Node>, bool), String> {
        let hwnd = hwnd_of(window);
        if !is_window(hwnd) {
            return Err(WINDOW_GONE.into());
        }
        // Les refs de cette fenêtre sont remplacées ; celles des fenêtres fermées oubliées.
        self.refs.retain(|_, e| e.window != window && is_window(hwnd_of(e.window)));
        // SAFETY : objets de ce fil ; handle vérifié ci-dessus.
        let root = unsafe { self.automation.ElementFromHandleBuildCache(HWND(hwnd), &self.cache) }.map_err(com_err)?;
        let deadline = Instant::now() + TREE_BUDGET;
        let (mut nodes, mut truncated, mut visited) = (Vec::new(), false, 0usize);
        // Parcours en profondeur, ordre du document : le frère suivant est empilé avant le
        // premier enfant, qui sort donc d'abord.
        let mut stack: Vec<(IUIAutomationElement, u32)> = vec![(root, 0)];
        while let Some((e, depth)) = stack.pop() {
            if visited >= MAX_VISITED || Instant::now() > deadline {
                truncated = true;
                break;
            }
            visited += 1;
            let mut info = describe(&e);
            info.offscreen |= info.rect.is_some_and(|r| !touches_a_display(r));
            if !interactive || is_interactive(role_name(info.control_type), info.invokable) {
                if nodes.len() >= max {
                    truncated = true;
                    break;
                }
                self.next += 1;
                let reference = format!("ref_{}", self.next);
                nodes.push(node(&info, depth, reference.clone()));
                self.refs.insert(reference, Entry { window, element: e.clone() });
            }
            if depth > 0
                && let Some(s) = self.next_sibling(&e)
            {
                stack.push((s, depth));
            }
            if depth < MAX_DEPTH
                && let Some(c) = self.first_child(&e)
            {
                stack.push((c, depth + 1));
            }
        }
        Ok((nodes, truncated))
    }

    /// Fenêtre de premier niveau qui contient l'élément : celle du premier ancêtre qui a un
    /// handle (l'élément lui-même pour un contrôle Win32).
    fn top_window(&self, e: &IUIAutomationElement) -> Option<u64> {
        let mut current = e.clone();
        for _ in 0..40 {
            // SAFETY : objets de ce fil.
            if let Ok(h) = unsafe { current.CurrentNativeWindowHandle() }
                && !h.0.is_null()
            {
                // SAFETY : aucun pointeur ; un handle périmé rend nul.
                let root = unsafe { GetAncestor(h.0, GA_ROOT) };
                return (!root.is_null()).then_some(root as usize as u64);
            }
            // SAFETY : objets de ce fil.
            current = unsafe { self.walker.GetParentElement(&current) }.ok()?;
        }
        None
    }

    /// Point cliquable visible de l'élément (pixels physiques), None s'il est hors écran.
    fn point(e: &IUIAutomationElement) -> Option<(i32, i32)> {
        // SAFETY : objets de ce fil ; `p` est une structure locale.
        unsafe {
            if e.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false) {
                return None;
            }
            let mut p = POINT::default();
            if e.GetClickablePoint(&mut p).map(|b| b.as_bool()).unwrap_or(false) && on_a_display(p.x, p.y) {
                return Some((p.x, p.y));
            }
            let r = e.CurrentBoundingRectangle().ok()?;
            let (x, y) = visible_center(Rect { x: r.left, y: r.top, width: r.right - r.left, height: r.bottom - r.top }, virtual_screen())?;
            on_a_display(x, y).then_some((x, y))
        }
    }

    fn element(&mut self, reference: &str, action: ElementAction, value: Option<&str>) -> Result<Element, String> {
        let entry = self.refs.get(reference).ok_or_else(|| format!("Unknown ref {reference}: read the screen again with ComputerReadScreen."))?;
        let (e, read_from) = (entry.element.clone(), entry.window);
        // Lire le nom vérifie aussi que l'élément existe encore.
        // SAFETY : objets de ce fil.
        let name = clip(&unsafe { e.CurrentName() }.map_err(com_err)?.to_string(), MAX_NAME);
        let top = self.top_window(&e).filter(|&w| is_window(hwnd_of(w))).unwrap_or(read_from);
        let window = window_info(hwnd_of(top));
        let point = if action == ElementAction::Point { Self::point(&e) } else { None };
        match action {
            ElementAction::Point => {}
            ElementAction::Invoke => invoke(&e)?,
            // SAFETY : objets de ce fil.
            ElementAction::Focus => unsafe { e.SetFocus() }.map_err(com_err)?,
            ElementAction::SetValue => set_value(&e, value.unwrap_or_default())?,
            ElementAction::Toggle => {
                let p = pattern::<IUIAutomationTogglePattern>(&e, UIA_TogglePatternId).ok_or("This element cannot be toggled: click it instead.")?;
                // SAFETY : motif obtenu de l'élément, sur ce fil.
                unsafe { p.Toggle() }.map_err(com_err)?
            }
            ElementAction::Expand => {
                let p = pattern::<IUIAutomationExpandCollapsePattern>(&e, UIA_ExpandCollapsePatternId).ok_or("This element cannot be expanded: click it instead.")?;
                // SAFETY : motif obtenu de l'élément, sur ce fil.
                unsafe { p.Expand() }.map_err(com_err)?
            }
            ElementAction::Select => {
                let p = pattern::<IUIAutomationSelectionItemPattern>(&e, UIA_SelectionItemPatternId).ok_or("This element cannot be selected: click it instead.")?;
                // SAFETY : motif obtenu de l'élément, sur ce fil.
                unsafe { p.Select() }.map_err(com_err)?
            }
        }
        Ok(Element { point, window, name })
    }
}

/// Motif UI Automation de l'élément, s'il le prend en charge.
fn pattern<T: Interface>(e: &IUIAutomationElement, id: UIA_PATTERN_ID) -> Option<T> {
    // SAFETY : objets de ce fil ; un motif absent rend une erreur vide, donc None.
    unsafe { e.GetCurrentPatternAs::<T>(id) }.ok()
}

fn invoke(e: &IUIAutomationElement) -> Result<(), String> {
    if let Some(p) = pattern::<IUIAutomationInvokePattern>(e, UIA_InvokePatternId) {
        // SAFETY : motif obtenu de l'élément, sur ce fil.
        return unsafe { p.Invoke() }.map_err(com_err);
    }
    // Contrôles anciens (MSAA) : leur action par défaut.
    if let Some(p) = pattern::<IUIAutomationLegacyIAccessiblePattern>(e, UIA_LegacyIAccessiblePatternId) {
        // SAFETY : comme ci-dessus.
        return unsafe { p.DoDefaultAction() }.map_err(com_err);
    }
    Err("This element cannot be invoked: click it instead.".into())
}

fn set_value(e: &IUIAutomationElement, value: &str) -> Result<(), String> {
    if let Some(p) = pattern::<IUIAutomationValuePattern>(e, UIA_ValuePatternId) {
        // SAFETY : motif obtenu de l'élément, sur ce fil.
        unsafe {
            if p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(false) {
                return Err("This element is read-only.".into());
            }
            return p.SetValue(&BSTR::from(value)).map_err(com_err);
        }
    }
    // Curseur, compteur : une valeur numérique.
    if let Some(p) = pattern::<IUIAutomationRangeValuePattern>(e, UIA_RangeValuePatternId)
        && let Ok(n) = value.trim().parse::<f64>()
    {
        // SAFETY : comme ci-dessus.
        return unsafe { p.SetValue(n) }.map_err(com_err);
    }
    Err("This element does not accept a value: click it and type instead.".into())
}

type Job = Box<dyn FnOnce(&mut State) + Send>;

fn worker(jobs: Receiver<Job>, ready: SyncSender<Result<(), String>>) {
    let _dpi = DpiScope::physical();
    // SAFETY : initialisation COM de ce fil, défaite à la fin s'il a réussi.
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if initialized.is_err() {
        let _ = ready.send(Err(format!("UI Automation is unavailable (COM: {:#010x}).", initialized.0)));
        return;
    }
    match State::new() {
        Ok(mut state) => {
            let _ = ready.send(Ok(()));
            for job in jobs {
                job(&mut state);
            }
        }
        Err(e) => {
            let _ = ready.send(Err(e));
        }
    }
    // SAFETY : les objets COM du fil sont détruits (fin de portée de `state`) avant.
    unsafe { CoUninitialize() };
}

/// Le fil UI Automation, démarré au premier appel.
pub(super) struct Uia {
    jobs: Mutex<Option<Sender<Job>>>,
}

impl Uia {
    pub(super) const fn new() -> Uia {
        Uia { jobs: Mutex::new(None) }
    }

    fn sender(&self) -> Result<Sender<Job>, String> {
        let mut jobs = self.jobs.lock();
        if let Some(tx) = jobs.as_ref() {
            return Ok(tx.clone());
        }
        let (tx, rx) = mpsc::channel::<Job>();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("hector-uia".into())
            .spawn(move || worker(rx, ready_tx))
            .map_err(|e| format!("UI Automation thread: {e}"))?;
        match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => {
                *jobs = Some(tx.clone());
                Ok(tx)
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err("UI Automation did not start.".into()),
        }
    }

    fn call<R: Send + 'static>(&self, wait: Duration, f: impl FnOnce(&mut State) -> Result<R, String> + Send + 'static) -> Result<R, String> {
        let tx = self.sender()?;
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        if tx.send(Box::new(move |s: &mut State| drop(done_tx.send(f(s))))).is_err() {
            *self.jobs.lock() = None;
            return Err(STOPPED.into());
        }
        match done_rx.recv_timeout(wait) {
            Ok(r) => r,
            Err(RecvTimeoutError::Timeout) => {
                // Fil bloqué dans une appli qui ne répond pas : abandonné, le suivant repart à neuf.
                *self.jobs.lock() = None;
                Err(SLOW.into())
            }
            Err(RecvTimeoutError::Disconnected) => {
                *self.jobs.lock() = None;
                Err(STOPPED.into())
            }
        }
    }

    pub(super) fn tree(&self, window: u64, interactive: bool, max: usize) -> Result<(Vec<Node>, bool), String> {
        self.call(TREE_WAIT, move |s| s.tree(window, interactive, max.max(1)))
    }

    pub(super) fn element(&self, reference: &str, action: ElementAction, value: Option<&str>) -> Result<Element, String> {
        let (reference, value) = (reference.trim().to_owned(), value.map(str::to_owned));
        self.call(ELEMENT_WAIT, move |s| s.element(&reference, action, value.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_types_have_english_roles() {
        assert_eq!(role_name(50000), "button");
        assert_eq!(role_name(50004), "edit");
        assert_eq!(role_name(50011), "menuitem");
        assert_eq!(role_name(50032), "window");
        assert_eq!(role_name(50040), "appbar");
        assert_eq!(role_name(50041), "unknown");
        assert_eq!(role_name(0), "unknown");
    }

    #[test]
    fn the_interactive_filter_keeps_controls_and_invokable_elements() {
        assert!(is_interactive("button", false));
        assert!(is_interactive("edit", false));
        assert!(is_interactive("treeitem", false));
        assert!(!is_interactive("pane", false));
        assert!(!is_interactive("text", false));
        assert!(is_interactive("text", true));
    }

    #[test]
    fn names_are_clipped_on_one_line() {
        assert_eq!(clip("  Enregistrer\r\nsous…\t ", 200), "Enregistrer sous…");
        assert_eq!(clip("abcdef", 3), "abc…");
        assert_eq!(clip("ab cd", 2), "ab…");
        assert_eq!(clip("ab cd", 5), "ab cd");
        assert_eq!(clip("", 5), "");
        assert_eq!(clip("ééé", 2), "éé…");
    }

    #[test]
    fn states_and_values_follow_the_contract() {
        let mut i = Info { control_type: 50002, name: "Option".into(), enabled: true, toggle: Some(1), ..Info::default() };
        assert_eq!(states(&i), vec!["checked"]);
        i.enabled = false;
        i.focused = true;
        i.offscreen = true;
        i.expand = Some(0);
        i.selected = Some(true);
        assert_eq!(states(&i), vec!["focused", "disabled", "checked", "collapsed", "selected", "offscreen"]);
        i.expand = Some(3);
        assert!(!states(&i).contains(&"expanded".to_owned()));
        let n = node(&Info { control_type: 50004, name: "Nom".into(), value: Some("Hector\n".into()), enabled: true, ..Info::default() }, 2, "ref_7".into());
        assert_eq!((n.reference.as_str(), n.role.as_str(), n.value.as_deref(), n.depth), ("ref_7", "edit", Some("Hector"), 2));
        // Valeur vide ou égale au nom : absente.
        assert_eq!(node(&Info { name: "A".into(), value: Some("A".into()), enabled: true, ..Info::default() }, 0, "r".into()).value, None);
        assert_eq!(node(&Info { value: Some(String::new()), enabled: true, ..Info::default() }, 0, "r".into()).value, None);
        assert_eq!(node(&Info { value: Some("x".repeat(600)), enabled: true, ..Info::default() }, 0, "r".into()).value.unwrap().chars().count(), MAX_VALUE + 1);
    }

    #[test]
    fn the_click_point_is_the_center_of_the_visible_part() {
        let screen = Rect { x: 0, y: 0, width: 1000, height: 800 };
        assert_eq!(visible_center(Rect { x: 100, y: 100, width: 50, height: 20 }, screen), Some((125, 110)));
        // À moitié sorti par la gauche : centre de ce qui reste.
        assert_eq!(visible_center(Rect { x: -100, y: 0, width: 200, height: 10 }, screen), Some((50, 5)));
        assert_eq!(visible_center(Rect { x: -20000, y: -20000, width: 100, height: 100 }, screen), None);
    }
}
