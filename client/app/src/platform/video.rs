//! Vidéos de la visionneuse (`hector_core::media::Backend`) : lecture par Media Foundation
//! et aperçus du Shell de Windows. Aucune bibliothèque de plus : Windows décode (avec la
//! carte graphique si elle sait le faire), joue le son et tient la synchronisation.
//!
//! Chaque vidéo ouverte a son fil. Il possède l'`IMFMediaEngine` (mode « serveur d'images »,
//! sans fenêtre), exécute les demandes, et recopie chaque nouvelle image, déjà réduite à sa
//! taille à l'écran par Direct3D, en pixels que l'interface dessine comme une texture : la
//! vidéo se laisse donc recouvrir et animer comme le reste, ce qu'une fenêtre native ne
//! permet pas. Le fil d'interface n'attend jamais : il lit le dernier état et la dernière
//! image.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use egui::{Color32, ColorImage};
use hector_core::media::{Backend, Command, Player, PlayerStatus, Poster, fit};
use parking_lot::Mutex;
use windows::Win32::Foundation::{HMODULE, PROPERTYKEY, RECT, S_OK, SIZE};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Gdi::{BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEngine, IMFMediaEngineClassFactory, IMFMediaEngineEx, IMFMediaEngineNotify, IMFMediaEngineNotify_Impl,
    MF_ACCESSMODE_READ, MF_FILEFLAGS_NONE, MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_ERR_DECODE, MF_MEDIA_ENGINE_ERR_SRC_NOT_SUPPORTED, MF_MEDIA_ENGINE_EVENT_ERROR,
    MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA, MF_MEDIA_ENGINE_EVENT_SEEKED, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_VERSION, MFCreateAttributes, MFCreateDXGIDeviceManager,
    MFCreateFile, MFSTARTUP_FULL, MFShutdown, MFStartup,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Shell::{IShellItem2, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY};
use windows::core::{BSTR, GUID, HSTRING, Interface, implement};

/// Lecture des vidéos et aperçus, par Windows.
pub struct WinMedia;

impl Backend for WinMedia {
    fn open(&self, path: &Path, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Box<dyn Player>, String> {
        WinPlayer::open(path, wake).map(|p| Box::new(p) as Box<dyn Player>)
    }

    fn poster(&self, path: &Path, max: u32) -> Result<Poster, String> {
        let p = path.to_path_buf();
        let shell = super::apps::on_sta(move || shell_poster(&p, max)).unwrap_or_else(|| Err("Aperçu indisponible.".into()));
        // Le Shell n'a pas d'aperçu pour tous les conteneurs que Windows sait lire (MKV, WebM
        // selon les machines) : l'image est alors prise dans la vidéo.
        shell.or_else(|e| if hector_core::media::kind_of(&path.to_string_lossy()) == Some(hector_core::media::Kind::Video) { frame_poster(path, max) } else { Err(e) })
    }
}

// ---------------------------------------------------------------------------
// Lecteur

enum Msg {
    Command(Command),
    /// Événement du moteur : code et premier paramètre (nature d'une erreur).
    Event(i32, usize),
    Quit,
}

#[derive(Default)]
struct Shared {
    status: Mutex<PlayerStatus>,
    frame: Mutex<Option<ColorImage>>,
}

struct WinPlayer {
    tx: Sender<Msg>,
    shared: Arc<Shared>,
}

impl WinPlayer {
    fn open(path: &Path, wake: Arc<dyn Fn() + Send + Sync>) -> Result<WinPlayer, String> {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let (events, out, path) = (tx.clone(), shared.clone(), path.to_path_buf());
        std::thread::Builder::new()
            .name("hector-video".into())
            .spawn(move || {
                if let Err(e) = play(&path, &rx, events, &out, &*wake) {
                    let mut st = out.status.lock();
                    st.playing = false;
                    st.error = Some(e);
                }
                wake();
            })
            .map_err(|e| format!("Lecture impossible : {e}"))?;
        Ok(WinPlayer { tx, shared })
    }
}

impl Player for WinPlayer {
    fn command(&self, c: Command) {
        let _ = self.tx.send(Msg::Command(c));
    }

    fn status(&self) -> PlayerStatus {
        self.shared.status.lock().clone()
    }

    fn take_frame(&self) -> Option<ColorImage> {
        self.shared.frame.lock().take()
    }
}

impl Drop for WinPlayer {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Quit);
    }
}

/// COM et Media Foundation, pour la durée d'un fil.
struct Runtime;

impl Runtime {
    fn start() -> Result<Runtime, String> {
        // SAFETY : fil créé pour cette vidéo, jamais initialisé ailleurs ; chaque appel réussi a
        // son pendant dans `Drop` (ou juste en dessous si Media Foundation manque).
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| format!("COM indisponible : {}", e.message()))?;
            if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
                CoUninitialize();
                return Err("Les fonctions multimédias de Windows ne sont pas installées (édition N de Windows : ajoutez le « Media Feature Pack »).".into());
            }
        }
        Ok(Runtime)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY : pendant des appels réussis de `start`, sur le même fil.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

/// Événements du moteur, envoyés au fil de la vidéo (le moteur appelle depuis ses propres fils).
#[implement(IMFMediaEngineNotify)]
struct Notify {
    tx: Sender<Msg>,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, param1: usize, _: u32) -> windows::core::Result<()> {
        let _ = self.tx.send(Msg::Event(event as i32, param1));
        Ok(())
    }
}

/// Carte graphique et gestionnaire partagé avec Media Foundation.
struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
}

impl Gpu {
    /// La carte graphique, sinon le rendu logiciel de Windows (bureau à distance, machine
    /// virtuelle).
    fn new() -> Result<Gpu, String> {
        Self::with(D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
            .or_else(|_| Self::with(D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT))
            .map_err(|e| format!("Direct3D indisponible : {}", e.message()))
    }

    fn with(driver: D3D_DRIVER_TYPE, flags: D3D11_CREATE_DEVICE_FLAG) -> windows::core::Result<Gpu> {
        let (mut device, mut context, mut manager, mut token) = (None, None, None, 0u32);
        // SAFETY : chaque pointeur de sortie vise une variable locale vivante pendant l'appel ; les
        // interfaces rendues sont comptées par référence. Le périphérique est protégé pour
        // plusieurs fils : Media Foundation s'en sert depuis les siens.
        unsafe {
            D3D11CreateDevice(None, driver, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
            let device: ID3D11Device = device.ok_or_else(windows::core::Error::empty)?;
            let context: ID3D11DeviceContext = context.ok_or_else(windows::core::Error::empty)?;
            let _ = context.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager: IMFDXGIDeviceManager = manager.ok_or_else(windows::core::Error::empty)?;
            manager.ResetDevice(&device, token)?;
            Ok(Gpu { device, context, manager })
        }
    }
}

/// Textures d'une taille : celle où le moteur dessine, celle que le processeur relit.
struct Target {
    width: u32,
    height: u32,
    render: ID3D11Texture2D,
    staging: ID3D11Texture2D,
}

impl Target {
    fn new(gpu: &Gpu, width: u32, height: u32) -> windows::core::Result<Target> {
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let (mut render, mut staging) = (None, None);
        // SAFETY : descriptions locales complètes, pointeurs de sortie vers des variables locales.
        unsafe {
            gpu.device.CreateTexture2D(&desc, None, Some(&mut render))?;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            gpu.device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        }
        Ok(Target { width, height, render: render.ok_or_else(windows::core::Error::empty)?, staging: staging.ok_or_else(windows::core::Error::empty)? })
    }

    /// Image courante du moteur, réduite à cette taille.
    fn grab(&self, gpu: &Gpu, engine: &IMFMediaEngine) -> windows::core::Result<ColorImage> {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut pixels = Vec::with_capacity(w * h);
        let dst = RECT { left: 0, top: 0, right: self.width as i32, bottom: self.height as i32 };
        // SAFETY : les deux textures ont la même description et le même périphérique ; la zone
        // relue reste valide entre Map et Unmap, et chaque ligne lue (`w * 4` octets) tient dans
        // `RowPitch`, que Direct3D garantit au moins aussi large.
        unsafe {
            engine.TransferVideoFrame(&self.render, None, &dst, None)?;
            gpu.context.CopyResource(&self.staging, &self.render);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            for y in 0..h {
                let row = std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), w * 4);
                pixels.extend(row.chunks_exact(4).map(|p| Color32::from_rgb(p[2], p[1], p[0])));
            }
            gpu.context.Unmap(&self.staging, 0);
        }
        Ok(ColorImage::new([w, h], pixels))
    }
}

/// Moteur arrêté dès qu'on le lâche : son coupé, fichier libéré.
struct Engine(IMFMediaEngine);

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY : interface valide ; dernier appel avant sa libération.
        unsafe {
            let _ = self.0.Shutdown();
        }
    }
}

fn open_engine(path: &Path, gpu: &Gpu, tx: Sender<Msg>) -> Result<Engine, String> {
    let fail = |e: windows::core::Error| format!("Lecture impossible : {}", e.message());
    // SAFETY : appels COM ordinaires sur des interfaces comptées par référence, avec des chaînes
    // et des attributs qui vivent pendant chaque appel.
    unsafe {
        let factory: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER).map_err(fail)?;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 3).map_err(fail)?;
        let attrs: IMFAttributes = attrs.ok_or("Lecture impossible.")?;
        let notify: IMFMediaEngineNotify = Notify { tx }.into();
        attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify).map_err(fail)?;
        attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &gpu.manager).map_err(fail)?;
        attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32).map_err(fail)?;
        let engine = Engine(factory.CreateInstance(0, &attrs).map_err(fail)?);
        // Par un flux d'octets : un chemin passé comme adresse se tromperait sur « # » ou « % ».
        let file = HSTRING::from(path.as_os_str());
        let stream = MFCreateFile(MF_ACCESSMODE_READ, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_FILEFLAGS_NONE, &file).map_err(|_| "Ce fichier n’est pas lisible.".to_owned())?;
        let ex: IMFMediaEngineEx = engine.0.cast().map_err(fail)?;
        ex.SetSourceFromByteStream(&stream, &BSTR::from(path.as_os_str().to_string_lossy().as_ref())).map_err(fail)?;
        Ok(engine)
    }
}

/// Raison lisible d'une erreur du moteur.
fn engine_error(code: usize) -> String {
    match code as i32 {
        c if c == MF_MEDIA_ENGINE_ERR_SRC_NOT_SUPPORTED.0 => "Windows ne sait pas lire cette vidéo : format inconnu ou codec manquant.".into(),
        c if c == MF_MEDIA_ENGINE_ERR_DECODE.0 => "La vidéo est abîmée, ou son codec manque.".into(),
        _ => "La vidéo ne peut pas être lue.".into(),
    }
}

/// Côté maximal des images recopiées tant que l'interface n'a pas dit sa taille.
const FIRST_SIDE: u32 = 1280;

/// Boucle d'une vidéo, jusqu'à sa fermeture.
fn play(path: &Path, rx: &Receiver<Msg>, tx: Sender<Msg>, out: &Shared, wake: &dyn Fn()) -> Result<(), String> {
    let _runtime = Runtime::start()?;
    let gpu = Gpu::new()?;
    let engine = open_engine(path, &gpu, tx)?;
    let e = &engine.0;
    let mut target: Option<Target> = None;
    let mut size = (0u32, 0u32);
    let mut want: Option<(u32, u32)> = None;
    let mut ready = false;
    // Une image à reprendre sans que le moteur en annonce une nouvelle (taille changée).
    let mut redraw = false;
    // Avant la première image décodée, le moteur rend du noir : rien n'est repris.
    let mut started = false;
    loop {
        let busy = {
            let st = out.status.lock();
            st.playing || st.seeking || !st.ready || redraw || !started
        };
        let mut msg = match rx.recv_timeout(if busy { Duration::from_millis(4) } else { Duration::from_millis(80) }) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        while let Some(m) = msg {
            match m {
                Msg::Quit => return Ok(()),
                Msg::Command(c) => {
                    if let Command::Fit(w, h) = c {
                        want = Some((w, h));
                    } else {
                        command(e, c);
                    }
                }
                Msg::Event(ev, a) if ev == MF_MEDIA_ENGINE_EVENT_ERROR.0 => return Err(engine_error(a)),
                Msg::Event(ev, ..) if ev == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 => {
                    size = video_size(e).ok_or("Windows ne sait pas décoder l’image de cette vidéo : il manque sans doute son codec.")?;
                    ready = true;
                }
                Msg::Event(ev, ..) if ev == MF_MEDIA_ENGINE_EVENT_SEEKED.0 => redraw = true,
                Msg::Event(..) => {}
            }
            msg = rx.try_recv().ok();
        }
        if !ready {
            continue;
        }

        // Taille à l'écran, jamais plus grande que la vidéo.
        let (w, h) = match want {
            Some((w, h)) if w < size.0 && h < size.1 => (w, h),
            Some(_) => size,
            None => fit(size.0, size.1, FIRST_SIDE),
        };
        if target.as_ref().is_none_or(|t| (t.width, t.height) != (w, h)) {
            target = Some(Target::new(&gpu, w, h).map_err(|e| format!("Mémoire graphique insuffisante : {}", e.message()))?);
            redraw = true;
        }
        let mut pts = 0i64;
        // SAFETY : interface valide, sortie vers une variable locale. Appel par la table : le code
        // « pas de nouvelle image » (S_FALSE) est un succès que l'enveloppe confond avec S_OK.
        let fresh = unsafe { (Interface::vtable(e).OnVideoStreamTick)(Interface::as_raw(e), &mut pts) } == S_OK;
        let mut changed = false;
        started |= fresh;
        if started && (fresh || redraw) {
            // Une image pas encore prête se redemande au tour suivant.
            if let Some(Ok(img)) = target.as_ref().map(|t| t.grab(&gpu, e)) {
                *out.frame.lock() = Some(img);
                redraw = false;
                changed = true;
            }
        }
        let next = read_status(e, size);
        {
            let mut st = out.status.lock();
            // La position avance avec les images ; le reste réveille l'interface tout de suite.
            changed |= PlayerStatus { position: 0.0, ..st.clone() } != PlayerStatus { position: 0.0, ..next.clone() };
            changed |= !next.playing && (st.position - next.position).abs() > 1e-3;
            *st = next;
        }
        if changed {
            wake();
        }
    }
}

fn command(e: &IMFMediaEngine, c: Command) {
    // SAFETY : appels COM ordinaires sur une interface valide. Un refus (vidéo pas encore
    // chargée, position hors limites) est sans conséquence : l'état relu dit ce qu'il en est.
    unsafe {
        let _ = match c {
            Command::Play => e.Play(),
            Command::Pause => e.Pause(),
            Command::Seek(t) => e.SetCurrentTime(t.max(0.0)),
            Command::Volume(v) => e.SetVolume(v.clamp(0.0, 1.0) as f64),
            Command::Muted(m) => e.SetMuted(m),
            // Vitesse par défaut comprise : le moteur y revient après une relecture.
            Command::Rate(r) => e.SetDefaultPlaybackRate(r).and_then(|()| e.SetPlaybackRate(r)),
            Command::Loop(l) => e.SetLoop(l),
            Command::Fit(..) => Ok(()),
        };
    }
}

/// Taille d'affichage de la vidéo (pixels non carrés compris) ; None sans piste d'images.
fn video_size(e: &IMFMediaEngine) -> Option<(u32, u32)> {
    let (mut w, mut h, mut ax, mut ay) = (0u32, 0u32, 0u32, 0u32);
    // SAFETY : interface valide, sorties vers des variables locales.
    unsafe {
        if !e.HasVideo().as_bool() || e.GetNativeVideoSize(Some(&mut w), Some(&mut h)).is_err() || w == 0 || h == 0 {
            return None;
        }
        let _ = e.GetVideoAspectRatio(Some(&mut ax), Some(&mut ay));
    }
    if ax > 0 && ay > 0 {
        let wide = (h as f64 * ax as f64 / ay as f64).round() as u32;
        // Un écart d'un ou deux pixels vient de l'arrondi, pas de pixels rectangulaires.
        if wide.abs_diff(w) > 2 && wide > 0 && wide < 16384 {
            w = wide;
        }
    }
    Some((w, h))
}

fn read_status(e: &IMFMediaEngine, size: (u32, u32)) -> PlayerStatus {
    // SAFETY : lectures simples sur une interface valide.
    unsafe {
        let duration = e.GetDuration();
        let ended = e.IsEnded().as_bool();
        PlayerStatus {
            ready: true,
            playing: !e.IsPaused().as_bool() && !ended,
            ended,
            seeking: e.IsSeeking().as_bool(),
            position: e.GetCurrentTime().max(0.0),
            duration: if duration.is_finite() { duration.max(0.0) } else { 0.0 },
            size: Some(size),
            has_audio: e.HasAudio().as_bool(),
            error: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Aperçus

/// System.Media.Duration (centaines de nanosecondes), System.Video.FrameWidth et
/// FrameHeight, System.Image.HorizontalSize et VerticalSize (pixels).
const MEDIA: GUID = GUID::from_u128(0x64440490_4c8b_11d1_8b70_080036b11a03);
const VIDEO: GUID = GUID::from_u128(0x64440491_4c8b_11d1_8b70_080036b11a03);
const IMAGE: GUID = GUID::from_u128(0x6444048f_4c8b_11d1_8b70_080036b11a03);

/// Aperçu fait par le Shell (celui de l'explorateur), avec durée et taille du média.
fn shell_poster(path: &Path, max: u32) -> Result<Poster, String> {
    let name = HSTRING::from(path.as_os_str());
    // SAFETY : fil STA avec COM initialisé (`on_sta`) ; interfaces comptées par référence ; le
    // bitmap rendu nous appartient et `bitmap_image` le libère.
    unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(&name, None).map_err(|_| "Ce fichier n’existe plus.".to_owned())?;
        let factory: IShellItemImageFactory = item.cast().map_err(|e| e.message())?;
        let side = max as i32;
        let bmp = factory.GetImage(SIZE { cx: side, cy: side }, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).map_err(|_| "Windows n’a pas d’aperçu de ce fichier.".to_owned())?;
        let image = bitmap_image(bmp).ok_or("Aperçu illisible.")?;
        let number = |fmtid: GUID, pid: u32| item.GetUInt32(&PROPERTYKEY { fmtid, pid }).ok().filter(|n| *n > 0);
        let duration = item.GetUInt64(&PROPERTYKEY { fmtid: MEDIA, pid: 3 }).ok().map(|t| t as f64 / 1e7).filter(|d| *d > 0.0);
        let size = number(VIDEO, 3).zip(number(VIDEO, 4)).or_else(|| number(IMAGE, 3).zip(number(IMAGE, 4)));
        Ok(Poster { image: shrink(image, max), duration, size })
    }
}

/// Bitmap GDI 32 bits → pixels ; libère le bitmap.
fn bitmap_image(bmp: HBITMAP) -> Option<ColorImage> {
    let mut info = BITMAP::default();
    // SAFETY : `bmp` est un bitmap valide qui nous appartient, libéré ici une seule fois ; le
    // tampon a la taille demandée à GetDIBits (32 bits par pixel, lignes sans remplissage).
    unsafe {
        let ok = GetObjectW(HGDIOBJ(bmp.0), size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as *mut _)) != 0;
        let (w, h) = (info.bmWidth.max(0), info.bmHeight.abs());
        if !ok || w == 0 || h == 0 {
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            return None;
        }
        let mut bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(dc, bmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        if lines == 0 {
            return None;
        }
        // Un aperçu sans transparence arrive souvent avec un canal alpha nul partout.
        let opaque = buf.chunks_exact(4).all(|p| p[3] == 0);
        let pixels = buf.chunks_exact(4).map(|p| if opaque { Color32::from_rgb(p[2], p[1], p[0]) } else { Color32::from_rgba_premultiplied(p[2], p[1], p[0], p[3]) }).collect();
        Some(ColorImage::new([w as usize, h as usize], pixels))
    }
}

/// Le Shell peut rendre plus grand que demandé.
fn shrink(img: ColorImage, max: u32) -> ColorImage {
    let (w, h) = (img.size[0] as u32, img.size[1] as u32);
    let (tw, th) = fit(w, h, max);
    if (tw, th) == (w, h) {
        return img;
    }
    let raw: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
    let Some(src) = image::RgbaImage::from_raw(w, h, raw) else { return img };
    let out = image::imageops::resize(&src, tw, th, image::imageops::FilterType::Triangle);
    let pixels = out.pixels().map(|p| Color32::from_rgba_premultiplied(p[0], p[1], p[2], p[3])).collect();
    ColorImage::new([tw as usize, th as usize], pixels)
}

/// Aperçu pris dans la vidéo elle-même : une image un peu après le début (la première est
/// souvent noire), en silence. Borné à cinq secondes.
fn frame_poster(path: &Path, max: u32) -> Result<Poster, String> {
    let path: PathBuf = path.to_path_buf();
    let player = WinPlayer::open(&path, Arc::new(|| {}))?;
    player.command(Command::Muted(true));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut sought = false;
    let mut kept = None;
    while Instant::now() < deadline {
        let st = player.status();
        if let Some(e) = st.error {
            return Err(e);
        }
        if st.ready && !sought {
            sought = true;
            if let Some((w, h)) = st.size {
                let (w, h) = fit(w, h, max);
                player.command(Command::Fit(w, h));
            }
            player.command(Command::Seek((st.duration * 0.1).min(1.0)));
            let _ = player.take_frame();
        } else if sought {
            kept = player.take_frame().or(kept);
            if kept.is_some() && !st.seeking && st.position > 0.0 {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let st = player.status();
    let image = kept.ok_or("Aperçu impossible.")?;
    Ok(Poster { image, duration: Some(st.duration).filter(|d| *d > 0.0), size: st.size })
}
