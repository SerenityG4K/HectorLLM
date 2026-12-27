//! Son et images d'un fichier, décodés par Media Foundation (`crate::media_extract`).
//!
//! Le « lecteur de source » de Windows ouvre le fichier, décode et convertit : son en
//! 16 kHz mono, images réduites en RVB. Décodage par le processeur seul : la carte graphique
//! reste au modèle. Tout est lu en flux, une image ou un morceau de son à la fois.

use std::path::Path;
use std::time::{Duration, Instant};

use hector_core::media::fit;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaType, IMFSample, IMFSourceReader, MF_ACCESSMODE_READ, MF_E_INVALIDMEDIATYPE, MF_E_TOPO_CODEC_NOT_FOUND, MF_FILEFLAGS_NONE, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_PD_DURATION,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_VERSION, MFAudioFormat_AAC, MFAudioFormat_MP3, MFAudioFormat_PCM, MFCreateAttributes, MFCreateFile, MFCreateMediaType, MFCreateSourceReaderFromByteStream, MFMediaType_Audio,
    MFMediaType_Video, MFSTARTUP_FULL, MFShutdown, MFStartup, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{GUID, HSTRING};

use crate::media_extract::{FRAME_SIDE, Frame, Report, Request, SAMPLE_RATE, WavWriter, frame_times, picture, save_frame};

const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// Unités de temps de Media Foundation par seconde.
const TICKS: f64 = 1e7;
/// Lectures sans contenu d'affilée avant de conclure à la fin d'un fichier abîmé.
const MAX_EMPTY_READS: usize = 10_000;
/// Son écrit au plus quand aucune fin n'est demandée.
const MAX_AUDIO_SECS: f64 = 4.0 * 3600.0;
/// En deçà, l'image suivante s'atteint en continuant de décoder ; au-delà, par un saut.
const READ_ON_SECS: f64 = 3.0;
/// Temps donné aux images : une vidéo sans image clé se décode en entier.
const FRAMES_TIME: Duration = Duration::from_secs(120);

/// COM et Media Foundation pour la durée de l'extraction.
struct Runtime;

impl Runtime {
    fn start() -> Result<Runtime, String> {
        // SAFETY : chaque appel réussi a son pendant dans `Drop`, sur le même fil (ou juste en
        // dessous si Media Foundation manque).
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| fault("COM is not available", &e))?;
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(fault("the media features of Windows are not installed (N edition: the Media Feature Pack adds them)", &e));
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

fn fault(what: &str, e: &windows::core::Error) -> String {
    format!("{what} (0x{:08X})", e.code().0)
}

fn undecodable(e: windows::core::Error) -> String {
    let what = if e.code() == MF_E_TOPO_CODEC_NOT_FOUND || e.code() == MF_E_INVALIDMEDIATYPE { "Windows has no codec for this stream" } else { "Windows cannot decode this stream" };
    fault(what, &e)
}

/// Ouvre un fichier, toutes ses pistes désactivées. `scale` : images converties et réduites.
fn open(path: &Path, scale: bool) -> Result<IMFSourceReader, String> {
    let refused = |e: windows::core::Error| fault("Windows cannot open this file: unknown format, or a damaged file", &e);
    // SAFETY : appels COM ordinaires, avec des chaînes et des attributs qui vivent pendant
    // chaque appel. Le fichier passe par un flux d'octets : un chemin donné comme adresse se
    // tromperait sur « # » ou « % ».
    unsafe {
        let name = HSTRING::from(path.as_os_str());
        let stream = MFCreateFile(MF_ACCESSMODE_READ, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_FILEFLAGS_NONE, &name).map_err(|e| fault("this file cannot be opened", &e))?;
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).map_err(refused)?;
        let attrs = attrs.ok_or("Media Foundation gave no attributes")?;
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, u32::from(scale)).map_err(refused)?;
        let reader = MFCreateSourceReaderFromByteStream(&stream, &attrs).map_err(refused)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).map_err(refused)?;
        Ok(reader)
    }
}

fn native_type(reader: &IMFSourceReader, stream: u32) -> Option<IMFMediaType> {
    // SAFETY : lecture simple sur une interface valide.
    unsafe { reader.GetNativeMediaType(stream, 0) }.ok()
}

/// Durée annoncée par le fichier, en secondes.
fn declared_duration(reader: &IMFSourceReader) -> Option<f64> {
    // SAFETY : lecture simple ; la valeur rendue nous appartient et se libère seule.
    let value = unsafe { reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION) }.ok()?;
    // Un flux enregistré en direct annonce zéro, ou une valeur démesurée.
    u64::try_from(&value).ok().filter(|t| *t > 0 && *t < i64::MAX as u64 / 2).map(|t| t as f64 / TICKS)
}

/// Flux nu (MP3, AAC en ADTS) : ni index ni durée. Windows devine l'une et l'endroit où sauter
/// d'après le débit du début, loin du compte si le débit varie.
fn bare(native: &IMFMediaType) -> bool {
    // SAFETY : lectures simples sur une interface valide.
    unsafe {
        let subtype = native.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default();
        subtype == MFAudioFormat_MP3 || subtype == MFAudioFormat_AAC && native.GetUINT32(&MF_MT_AAC_PAYLOAD_TYPE) == Ok(1)
    }
}

/// Saute à un instant ; faux si le fichier ne le permet pas (enregistrement sans index) : la
/// lecture continue alors d'où elle était.
fn seek(reader: &IMFSourceReader, secs: f64) -> bool {
    let at = PROPVARIANT::from((secs * TICKS) as i64);
    // SAFETY : le format de temps nul (unités de 100 ns) et la position vivent pendant l'appel.
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &at) }.is_ok()
}

/// Morceau suivant d'une piste : début, fin (secondes) et contenu ; None à la fin.
fn next(reader: &IMFSourceReader, stream: u32) -> Result<Option<(f64, f64, IMFSample)>, String> {
    for _ in 0..MAX_EMPTY_READS {
        let (mut flags, mut at, mut sample) = (0u32, 0i64, None);
        // SAFETY : sorties vers des variables locales vivantes pendant l'appel.
        unsafe { reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut at), Some(&mut sample)) }.map_err(undecodable)?;
        if let Some(sample) = sample {
            // SAFETY : lecture simple sur l'interface qui vient d'être rendue.
            let length = unsafe { sample.GetSampleDuration() }.unwrap_or(0).max(0);
            return Ok(Some((at as f64 / TICKS, (at.saturating_add(length)) as f64 / TICKS, sample)));
        }
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err("the file is damaged".into());
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok(None);
        }
    }
    Ok(None)
}

/// Contenu d'un morceau, prêté à `f`.
fn bytes<T>(sample: &IMFSample, f: impl FnOnce(&[u8]) -> T) -> Result<T, String> {
    // SAFETY : la zone rendue par `Lock` est lisible sur `len` octets jusqu'à `Unlock`, appelé
    // après le dernier usage de la tranche.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer().map_err(undecodable)?;
        let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
        buffer.Lock(&mut data, None, Some(&mut len)).map_err(undecodable)?;
        let out = f(if data.is_null() { &[] } else { std::slice::from_raw_parts(data, len as usize) });
        let _ = buffer.Unlock();
        Ok(out)
    }
}

pub(crate) fn extract(request: &Request) -> Result<Report, String> {
    let _runtime = Runtime::start()?;
    let reader = open(&request.input, false)?;
    let look = native_type(&reader, VIDEO).map(|t| Look::of(&t));
    let sound = native_type(&reader, AUDIO);
    // Lu depuis le début, et sa durée mesurée.
    let bare = look.is_none() && sound.as_ref().is_some_and(bare);
    let mut report = Report { has_audio: sound.is_some(), has_video: look.is_some(), ..Default::default() };
    if !report.has_audio && !report.has_video {
        return Err("Windows finds no audio or video stream in this file".into());
    }
    if let Some(look) = &look {
        (report.width, report.height) = (look.width, look.height);
    }
    let declared = declared_duration(&reader);
    let mut duration = declared.filter(|_| !bare);
    // Extrait demandé après la fin : rien à décoder. La durée d'un son seul peut n'être qu'une
    // estimation : lui est lu quand même.
    let beyond = report.has_video && duration.is_some_and(|d| request.start >= d);

    if request.audio && report.has_audio && !beyond {
        match listen(&reader, request, !bare) {
            Ok(heard) => {
                report.audio_ms = heard.samples * 1000 / SAMPLE_RATE as u64;
                // Lu jusqu'au bout : la durée mesurée vaut mieux que celle annoncée.
                if let Some(end) = heard.end.filter(|_| duration.is_none() || !report.has_video) {
                    duration = Some(end);
                }
            }
            Err(e) => report.audio_error = Some(e),
        }
    }
    drop(reader);
    if duration.is_none() {
        duration = measure(&request.input, if report.has_video { VIDEO } else { AUDIO }).or(declared);
    }
    report.duration_ms = duration.map(|d| (d * 1000.0).round() as u64);

    if let Some(look) = look.filter(|_| request.frames > 0) {
        let end = request.end.unwrap_or(f64::INFINITY).min(duration.unwrap_or(f64::INFINITY));
        let times = if end.is_infinite() {
            // Aucune fin connue : une seule image, au début.
            vec![request.start]
        } else if end > request.start {
            frame_times(request.start, end, request.frames)
        } else {
            Vec::new()
        };
        if let Err(e) = watch(request, &look, &times, &mut report.frames)
            && report.frames.is_empty()
        {
            report.video_error = Some(e);
        }
    }
    Ok(report)
}

/// Fin de la dernière image (ou du dernier son) d'un fichier qui n'annonce pas sa durée,
/// trouvée sans décoder.
fn measure(path: &Path, stream: u32) -> Option<f64> {
    let reader = open(path, false).ok()?;
    // SAFETY : appel simple sur une interface valide.
    unsafe { reader.SetStreamSelection(stream, true) }.ok()?;
    let mut last = None;
    while let Ok(Some((_, end, _))) = next(&reader, stream) {
        last = Some(end.max(last.unwrap_or(0.0)));
    }
    last.filter(|d| *d > 0.0)
}

// ---------------------------------------------------------------------------
// Son

struct Heard {
    samples: u64,
    /// Fin du son, si le fichier a été lu jusqu'au bout.
    end: Option<f64>,
}

/// Écrit le son de l'extrait ; `jump` : son début s'atteint par un saut, sinon en décodant tout.
fn listen(reader: &IMFSourceReader, request: &Request, jump: bool) -> Result<Heard, String> {
    // SAFETY : attributs simples d'un type créé ici, puis demandé au lecteur.
    unsafe {
        let want = MFCreateMediaType().map_err(undecodable)?;
        let set = |key: &GUID, value: u32| want.SetUINT32(key, value).map_err(undecodable);
        want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(undecodable)?;
        want.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(undecodable)?;
        set(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        set(&MF_MT_AUDIO_NUM_CHANNELS, 1)?;
        set(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        set(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 2)?;
        set(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SAMPLE_RATE * 2)?;
        set(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        reader.SetCurrentMediaType(AUDIO, None, &want).map_err(undecodable)?;
        reader.SetStreamSelection(AUDIO, true).map_err(undecodable)?;
    }
    if jump && request.start > 0.0 {
        seek(reader, request.start);
    }
    let path = request.dir.join("audio.wav");
    let failed = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    let mut wav = WavWriter::create(&path).map_err(failed)?;
    let rate = SAMPLE_RATE as f64;
    let most = ((request.end.unwrap_or(f64::INFINITY) - request.start).min(MAX_AUDIO_SECS) * rate).round() as u64;
    let mut end = None;
    let mut last = 0.0;
    while wav.len() < most {
        let (at, until, sample) = match next(reader, AUDIO) {
            Ok(Some(s)) => s,
            Ok(None) => {
                end = Some(last).filter(|e| *e > 0.0);
                break;
            }
            // Fichier abîmé ou coupé : ce qui précède est gardé.
            Err(_) if !wav.is_empty() => break,
            Err(e) => return Err(e),
        };
        last = until;
        // Place de ce morceau dans l'extrait : ce qui précède le début est jeté, un trou (piste
        // qui commence plus tard) devient du silence, pour que les instants restent justes.
        let place = ((at - request.start) * rate).round() as i64;
        let ahead = place - wav.len() as i64;
        if ahead > (rate / 10.0) as i64 {
            wav.silence((ahead as u64).min(most - wav.len())).map_err(failed)?;
        }
        let skip = if wav.is_empty() { place.min(0).unsigned_abs() as usize * 2 } else { 0 };
        bytes(&sample, |b| {
            let b = b.get(skip..).unwrap_or(&[]);
            wav.write(&b[..b.len().min((most - wav.len()) as usize * 2)])
        })?
        .map_err(failed)?;
    }
    let samples = wav.len();
    wav.finish().map_err(failed)?;
    Ok(Heard { samples, end })
}

// ---------------------------------------------------------------------------
// Images

/// Taille affichée d'une piste d'images : bords de codage retirés, pixels rectangulaires et
/// rotation compris.
struct Look {
    width: u32,
    height: u32,
}

impl Look {
    fn of(native: &IMFMediaType) -> Look {
        // SAFETY : lectures simples ; la zone d'affichage (MFVideoArea) tient dans 16 octets.
        let (size, ratio, rotation, area) = unsafe {
            let mut area = [0u8; 16];
            let area = native.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None).ok().map(|()| area);
            (native.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0), native.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO).unwrap_or(0), native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0), area)
        };
        let (mut width, mut height) = halves(size);
        if let Some(a) = area {
            let number = |i: usize| u32::from_le_bytes([a[i], a[i + 1], a[i + 2], a[i + 3]]);
            let (w, h) = (number(8), number(12));
            if (1..=width).contains(&w) && (1..=height).contains(&h) {
                (width, height) = (w, h);
            }
        }
        let (x, y) = halves(ratio);
        if x > 0 && y > 0 && x != y {
            let wide = (width as f64 * x as f64 / y as f64).round();
            if (1.0..16384.0).contains(&wide) {
                width = wide as u32;
            }
        }
        if rotation % 180 == 90 { Look { width: height, height: width } } else { Look { width, height } }
    }
}

/// Deux nombres rangés dans un attribut de 64 bits.
fn halves(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, packed as u32)
}

/// Prend une image à chaque instant de `times` (croissants) et l'enregistre.
fn watch(request: &Request, look: &Look, times: &[f64], frames: &mut Vec<Frame>) -> Result<(), String> {
    let reader = open(&request.input, true)?;
    // Le convertisseur de Windows redresse lui-même une vidéo de téléphone : la taille demandée
    // est celle de l'image droite (sinon il la réduit entre deux bandes noires). Côtés pairs :
    // il refuse les autres pour certains formats.
    let (w, h) = fit(look.width, look.height, FRAME_SIDE);
    let (w, h) = ((w & !1).max(2), (h & !1).max(2));
    // SAFETY : attributs simples d'un type créé ici, puis demandé au lecteur.
    unsafe {
        let want = MFCreateMediaType().map_err(undecodable)?;
        want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(undecodable)?;
        want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(undecodable)?;
        want.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64).map_err(undecodable)?;
        want.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1).map_err(undecodable)?;
        want.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(undecodable)?;
        reader.SetCurrentMediaType(VIDEO, None, &want).map_err(undecodable)?;
        reader.SetStreamSelection(VIDEO, true).map_err(undecodable)?;
    }
    let started = Instant::now();
    // Image courante, et si elle est déjà enregistrée.
    let mut current: Option<(f64, f64, IMFSample)> = None;
    let mut saved = f64::NEG_INFINITY;
    // Sauts impossibles, ou qui reviennent en arrière (images clés trop rares) : mieux vaut
    // continuer de décoder.
    let mut sparse = false;
    for &t in times {
        let here = current.as_ref().map_or(0.0, |c| c.1);
        if t - here > READ_ON_SECS && !sparse {
            if !seek(&reader, t) {
                sparse = true;
            } else if let Some(first) = next(&reader, VIDEO)? {
                sparse = first.0 < here;
                current = Some(first);
            }
        }
        while current.as_ref().is_none_or(|c| c.0 < t && c.1 <= t) {
            if started.elapsed() > FRAMES_TIME {
                return Ok(());
            }
            match next(&reader, VIDEO) {
                Ok(Some(s)) => current = Some(s),
                // Fin de la vidéo, ou suite illisible : la dernière image fait l'affaire.
                Ok(None) | Err(_) if current.is_some() => break,
                Ok(None) => return Err("the video has no picture that Windows can decode".into()),
                Err(e) => return Err(e),
            }
        }
        let Some((at, _, sample)) = &current else { continue };
        if *at <= saved {
            continue;
        }
        let (size, stride) = layout(&reader, w, h)?;
        let img = bytes(sample, |b| picture(b, size.0, size.1, stride))?.ok_or("Windows gave a picture of an unexpected size")?;
        let file = format!("frame-{:02}.jpg", frames.len() + 1);
        save_frame(img, &request.dir.join(&file))?;
        frames.push(Frame { file, time_ms: (at.max(0.0) * 1000.0).round() as u64 });
        saved = *at;
    }
    Ok(())
}

/// Taille et pas de ligne des images rendues.
fn layout(reader: &IMFSourceReader, w: u32, h: u32) -> Result<((u32, u32), i32), String> {
    // SAFETY : lectures simples sur des interfaces valides.
    unsafe {
        let now = reader.GetCurrentMediaType(VIDEO).map_err(undecodable)?;
        let size = now.GetUINT64(&MF_MT_FRAME_SIZE).map(halves).unwrap_or((w, h));
        let stride = now.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).ok().filter(|s| *s != 0).unwrap_or(size.0 as i32 * 4);
        Ok((size, stride))
    }
}
