//! Micro de la saisie vocale (`hector_core::speech::Microphone`) par WASAPI, en mode partagé :
//! les autres applications gardent le leur. Windows convertit lui-même dans le format attendu
//! par la reconnaissance vocale (16 kHz, mono, 16 bits).
//!
//! `record` tourne sur le fil que lui donne `hector_core::speech` et y fait tout, de
//! l'ouverture à la fermeture : quand il rend la main, le micro est libre.

use std::time::Duration;

use hector_core::speech::{Capture, Device, MicError, Microphone, SAMPLE_RATE};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{E_ACCESSDENIED, ERROR_NOT_FOUND};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture,
    eConsole,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ};
use windows::core::{Error, HRESULT, HSTRING};

/// Tampon demandé à Windows, en centaines de nanosecondes (une demi-seconde) : le fil peut
/// prendre du retard sur une machine chargée sans rien perdre.
const BUFFER: i64 = 5_000_000;
/// Délai entre deux lectures du tampon.
const PERIOD: Duration = Duration::from_millis(15);

/// Micros de cette machine.
pub struct WinMicrophone;

impl Microphone for WinMicrophone {
    fn devices(&self) -> Result<Vec<Device>, MicError> {
        let _com = Com::start()?;
        list().map_err(explain)
    }

    fn record(&self, device: Option<&str>, capture: &Capture) -> Result<(), MicError> {
        let _com = Com::start()?;
        listen(device, capture).map_err(explain)
    }
}

/// COM pour la durée d'un appel, sur son fil.
struct Com;

impl Com {
    fn start() -> Result<Com, MicError> {
        // SAFETY : fil de travail sans fenêtre ; l'appel réussi a son pendant dans `Drop`, sur le
        // même fil.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }.map_err(explain)?;
        Ok(Com)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY : pendant de l'appel réussi de `start`.
        unsafe { CoUninitialize() };
    }
}

fn explain(e: Error) -> MicError {
    let code = e.code();
    if code == E_ACCESSDENIED {
        MicError::Denied
    } else if code == HRESULT::from_win32(ERROR_NOT_FOUND.0) {
        MicError::Missing
    } else if code == AUDCLNT_E_DEVICE_IN_USE {
        MicError::Busy
    } else if code == AUDCLNT_E_DEVICE_INVALIDATED || code == AUDCLNT_E_RESOURCES_INVALIDATED {
        MicError::Lost
    } else {
        let text = e.message();
        MicError::Failed(if text.trim().is_empty() { format!("code {:#010X}.", code.0) } else { text.trim().to_owned() })
    }
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    // SAFETY : COM est initialisé sur ce fil (`Com`) ; l'objet est libéré par son compteur.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn id_of(d: &IMMDevice) -> windows::core::Result<String> {
    // SAFETY : `GetId` rend une chaîne terminée par un zéro, allouée par COM, qu'il nous revient
    // de libérer ; elle est copiée avant.
    unsafe {
        let p = d.GetId()?;
        let id = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        Ok(id)
    }
}

fn name_of(d: &IMMDevice) -> windows::core::Result<String> {
    // SAFETY : lecture d'une propriété ; la valeur rendue se libère elle-même.
    unsafe { Ok(d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string()) }
}

fn list() -> windows::core::Result<Vec<Device>> {
    let e = enumerator()?;
    // SAFETY : appels de lecture sur des interfaces valides, indices bornés par `GetCount`.
    unsafe {
        let default = e.GetDefaultAudioEndpoint(eCapture, eConsole).and_then(|d| id_of(&d)).ok();
        let all = e.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let mut out = Vec::new();
        for i in 0..all.GetCount()? {
            let d = all.Item(i)?;
            let id = id_of(&d)?;
            let name = name_of(&d).ok().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("Micro {}", i + 1));
            out.push(Device { default: default.as_deref() == Some(id.as_str()), id, name });
        }
        Ok(out)
    }
}

/// Le micro choisi s'il est branché, sinon celui par défaut.
fn endpoint(device: Option<&str>) -> windows::core::Result<IMMDevice> {
    let e = enumerator()?;
    // SAFETY : la chaîne vit le temps de l'appel ; interfaces valides.
    unsafe {
        if let Some(id) = device {
            if let Ok(d) = e.GetDevice(&HSTRING::from(id)) {
                if d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE) {
                    return Ok(d);
                }
            }
        }
        e.GetDefaultAudioEndpoint(eCapture, eConsole)
    }
}

/// Le flux ouvert ; l'abandonner l'arrête (retour anticipé, panique).
struct Stream(IAudioClient);

impl Stream {
    fn stop(&self) {
        // SAFETY : interface valide ; arrêter un flux déjà arrêté ne fait rien.
        let _ = unsafe { self.0.Stop() };
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn listen(device: Option<&str>, capture: &Capture) -> windows::core::Result<()> {
    let rate = SAMPLE_RATE as u32;
    let format = WAVEFORMATEX { wFormatTag: WAVE_FORMAT_PCM as u16, nChannels: 1, nSamplesPerSec: rate, nAvgBytesPerSec: rate * 2, nBlockAlign: 2, wBitsPerSample: 16, cbSize: 0 };
    let endpoint = endpoint(device)?;
    // SAFETY : interfaces valides sur ce fil ; `format` vit pendant `Initialize`, qui le copie.
    let (stream, reader) = unsafe {
        let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None)?;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, BUFFER, 0, &format, None)?;
        let reader: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        (Stream(client), reader)
    };
    capture.opened();
    while capture.running() {
        std::thread::sleep(PERIOD);
        drain(&reader, capture)?;
    }
    // Les derniers mots sont encore dans le tampon.
    stream.stop();
    drain(&reader, capture)
}

/// Donne à `capture` tout ce que Windows a déjà enregistré.
fn drain(reader: &IAudioCaptureClient, capture: &Capture) -> windows::core::Result<()> {
    // SAFETY : entre `GetBuffer` et `ReleaseBuffer`, `data` désigne `frames` échantillons de
    // 16 bits (format demandé à l'ouverture, une voie) ; ils sont copiés avant d'être rendus, et
    // rien n'est lu quand Windows annonce un silence (le contenu est alors quelconque).
    unsafe {
        while reader.GetNextPacketSize()? > 0 {
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
            reader.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            let n = frames as usize;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                capture.push(&vec![0; n]);
            } else {
                capture.push(std::slice::from_raw_parts(data.cast::<i16>(), n));
            }
            reader.ReleaseBuffer(frames)?;
        }
    }
    Ok(())
}
