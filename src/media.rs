//! Mídia tocando agora (Windows.Media.Control): título, artista, capa e os botões
//! anterior/tocar/próximo. As chamadas WinRT rodam numa thread à parte, que guarda o estado
//! aqui e avisa a topbar com `control::WM_UPDATE`. Também: posição na faixa (pular para um
//! ponto), volume só do app que está tocando (sessões de áudio do Core Audio) e as duas cores
//! principais da capa (degradê do bloco da barra e do mini player).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapBounds, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform,
    ColorManagementMode, ExifOrientationMode,
};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Media::Audio::{
    IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
    eMultimedia, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::Interface;

/// Lado (px) da capa guardada (grande o bastante para o mini player).
pub const COVER: u32 = 200;

#[derive(Clone, Copy)]
pub enum Action {
    Previous,
    PlayPause,
    Next,
}

#[derive(Clone)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub album: String,
    /// Capa COVER×COVER em BGRA pré-multiplicado.
    pub cover: Option<Vec<u8>>,
    /// Duas cores principais da capa (RGB, já escurecidas para texto branco por cima).
    pub colors: Option<[[u8; 3]; 2]>,
    /// Posição e duração (s) no momento `at`; `None` quando o app não informa.
    pub position: Option<(f64, f64)>,
    pub at: std::time::Instant,
    /// App que está tocando (AppUserModelId da sessão de mídia).
    pub app: String,
}

impl Media {
    /// Posição agora (s), contando o tempo desde a leitura se está tocando.
    pub fn position_now(&self) -> Option<(f64, f64)> {
        let (pos, end) = self.position?;
        let run = if self.playing { self.at.elapsed().as_secs_f64() } else { 0.0 };
        Some(((pos + run).min(end), end))
    }
}

static NOW: Mutex<Option<Media>> = Mutex::new(None);
static READING: AtomicBool = AtomicBool::new(false);
/// Ponto pedido (fração 0..1) ainda não enviado ao app, e se a thread que envia está rodando.
static SEEK: Mutex<Option<f64>> = Mutex::new(None);
static SEEKING: AtomicBool = AtomicBool::new(false);

/// O que está tocando (última leitura).
pub fn current() -> Option<Media> {
    NOW.lock().ok()?.clone()
}

/// Relê em segundo plano (com `action`, executa antes); avisa a topbar ao terminar.
pub fn refresh(action: Option<Action>) {
    if action.is_none() && READING.swap(true, Ordering::AcqRel) {
        return;
    }
    let hwnd = crate::topbar::hwnd().0 as isize;
    crate::bg::spawn(move || {
        unsafe {
            let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            if let Some(a) = action {
                let _ = run(a);
                // O app leva um instante para trocar de faixa/estado.
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            let media = read().ok().flatten();
            if let Ok(mut now) = NOW.lock() {
                *now = media;
            }
            if init {
                CoUninitialize();
            }
            if action.is_none() {
                READING.store(false, Ordering::Release);
            }
            let _ = PostMessageW(Some(HWND(hwnd as _)), crate::control::WM_UPDATE, WPARAM(0), LPARAM(0));
        }
    });
}

/// Uma conexão só com o serviço de mídia do Windows, para a vida toda do dock. Pedir outra a cada
/// leitura (de 2 em 2 s) deixava sobras: em 9 h eram 130 threads, 340 MB e quase um núcleo aqui, mais
/// dois no serviço (`NPSMSvc`).
static MANAGER: Mutex<Option<Manager>> = Mutex::new(None);

fn manager() -> windows::core::Result<Manager> {
    let Ok(mut kept) = MANAGER.lock() else { return Err(windows::core::Error::empty()) };
    if let Some(m) = kept.as_ref() {
        return Ok(m.clone());
    }
    // A conexão guardada só vale enquanto o ambiente COM existir, e as threads daqui são curtas.
    static ALIVE: std::sync::Once = std::sync::Once::new();
    ALIVE.call_once(|| unsafe {
        let _ = windows::Win32::System::Com::CoIncrementMTAUsage();
    });
    let m = Manager::RequestAsync()?.join()?;
    *kept = Some(m.clone());
    Ok(m)
}

/// Sessão que está tocando; `None` = nenhuma. Com erro de verdade (o serviço reiniciou), a próxima
/// leitura conecta de novo.
fn session() -> windows::core::Result<Option<Session>> {
    match manager()?.GetCurrentSession() {
        Ok(s) => Ok(Some(s)),
        // Sem sessão, o Windows responde "deu certo" com nada dentro.
        Err(e) if e.code().is_ok() => Ok(None),
        Err(e) => {
            if let Ok(mut kept) = MANAGER.lock() {
                *kept = None;
            }
            Err(e)
        }
    }
}

fn run(action: Action) -> windows::core::Result<bool> {
    let Some(s) = session()? else { return Ok(false) };
    match action {
        Action::Previous => s.TrySkipPreviousAsync()?.join(),
        Action::PlayPause => s.TryTogglePlayPauseAsync()?.join(),
        Action::Next => s.TrySkipNextAsync()?.join(),
    }
}

fn read() -> windows::core::Result<Option<Media>> {
    let Some(s) = session()? else { return Ok(None) };
    let props = s.TryGetMediaPropertiesAsync()?.join()?;
    let (title, artist) = (props.Title()?.to_string(), props.Artist()?.to_string());
    if title.is_empty() {
        return Ok(None);
    }
    let album = props.AlbumTitle().map(|a| a.to_string()).unwrap_or_default();
    let playing = s.GetPlaybackInfo()?.PlaybackStatus()? == Status::Playing;
    let app = s.SourceAppUserModelId().map(|a| a.to_string()).unwrap_or_default();
    // Mesma faixa: aproveita a capa já decodificada.
    let old = current().filter(|m| m.title == title && m.artist == artist && m.cover.is_some());
    let (cover, colors) = match old {
        Some(m) => (m.cover, m.colors),
        None => {
            let c = props.Thumbnail().ok().and_then(|t| cover(&t).ok());
            let colors = c.as_deref().map(palette);
            (c, colors)
        }
    };
    let position = timeline(&s, playing);
    Ok(Some(Media { title, artist, album, playing, cover, colors, position, at: std::time::Instant::now(), app }))
}

/// Posição e duração (s) agora; o app informa a posição de quando ela foi atualizada.
fn timeline(s: &Session, playing: bool) -> Option<(f64, f64)> {
    let t = s.GetTimelineProperties().ok()?;
    let (start, end) = (t.StartTime().ok()?.Duration, t.EndTime().ok()?.Duration);
    let pos = t.Position().ok()?.Duration;
    if end <= start {
        return None;
    }
    let mut p = (pos - start) as f64 / 1e7;
    if playing && let Ok(upd) = t.LastUpdatedTime() {
        let now = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
        let now = ((now.dwHighDateTime as i64) << 32) | now.dwLowDateTime as i64;
        let ago = (now - upd.UniversalTime) as f64 / 1e7;
        if (0.0..6.0 * 3600.0).contains(&ago) {
            p += ago;
        }
    }
    let len = (end - start) as f64 / 1e7;
    Some((p.clamp(0.0, len), len))
}

/// Pula para `frac` (0..1) da faixa. Pedidos seguidos (arrastando a barra) se juntam: vai só
/// o último.
pub fn seek(frac: f64) {
    if let Ok(mut s) = SEEK.lock() {
        *s = Some(frac.clamp(0.0, 1.0));
    }
    // Já mostra a posição nova, sem esperar o app.
    if let Ok(mut now) = NOW.lock()
        && let Some(m) = now.as_mut()
        && let Some((_, end)) = m.position
    {
        m.position = Some((frac.clamp(0.0, 1.0) * end, end));
        m.at = std::time::Instant::now();
    }
    if SEEKING.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::bg::spawn(|| unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        loop {
            let Some(f) = SEEK.lock().ok().and_then(|mut s| s.take()) else { break };
            let _ = (|| -> windows::core::Result<bool> {
                let Some(s) = session()? else { return Ok(false) };
                let t = s.GetTimelineProperties()?;
                let (start, end) = (t.StartTime()?.Duration, t.EndTime()?.Duration);
                let to = start + ((end - start) as f64 * f) as i64;
                s.TryChangePlaybackPositionAsync(to)?.join()
            })();
        }
        SEEKING.store(false, Ordering::Release);
        if init {
            CoUninitialize();
        }
    });
}

/// Duas cores da capa (BGRA): a mais forte (muita saturação e área) e outra de matiz diferente,
/// escurecidas para o texto branco ter contraste.
fn palette(px: &[u8]) -> [[u8; 3]; 2] {
    const BINS: usize = 12;
    // Por faixa de matiz: soma de RGB ponderada e o peso; mais uma faixa para cinzas.
    let mut acc = [[0f64; 4]; BINS + 1];
    for p in px.chunks_exact(4).step_by(3) {
        let (b, g, r, a) = (p[0] as f64, p[1] as f64, p[2] as f64, p[3] as f64);
        if a < 128.0 {
            continue;
        }
        let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
        let sat = if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
        let val = mx / 255.0;
        let bin = if sat < 0.18 || val < 0.12 {
            BINS
        } else {
            let d = mx - mn;
            let h = if mx == r { ((g - b) / d).rem_euclid(6.0) } else if mx == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
            ((h / 6.0 * BINS as f64) as usize).min(BINS - 1)
        };
        // Cores vivas valem mais que cinzas do mesmo tamanho.
        let w = if bin == BINS { 0.35 } else { 0.4 + sat * val };
        let e = &mut acc[bin];
        e[0] += r * w;
        e[1] += g * w;
        e[2] += b * w;
        e[3] += w;
    }
    let avg = |e: &[f64; 4]| [(e[0] / e[3]) as f32, (e[1] / e[3]) as f32, (e[2] / e[3]) as f32];
    let mut order: Vec<usize> = (0..=BINS).filter(|&i| acc[i][3] > 0.0).collect();
    order.sort_by(|&a, &b| acc[b][3].total_cmp(&acc[a][3]));
    let first = order.first().map_or([60.0, 60.0, 70.0], |&i| avg(&acc[i]));
    // Segunda: a maior com matiz a pelo menos 2 faixas de distância (ou cinza).
    let far = |i: usize| {
        let j = order[0];
        i == BINS || j == BINS || { let d = i.abs_diff(j); d.min(BINS - d) >= 2 }
    };
    let second = order.iter().skip(1).find(|&&i| far(i) && acc[i][3] > acc[order[0]][3] * 0.08).map_or_else(
        || first.map(|c| c * 0.45),
        |&i| avg(&acc[i]),
    );
    let dark = |c: [f32; 3], max_l: f32| {
        let l = (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]) / 255.0;
        let k = if l > max_l { max_l / l } else { 1.0 };
        c.map(|v| (v * k).round().clamp(0.0, 255.0) as u8)
    };
    [dark(first, 0.42), dark(second, 0.30)]
}

/// Sessões de áudio do app `app` (AppUserModelId da mídia): pelo nome do executável; sem
/// nenhuma, a única sessão tocando que não seja a dos sons do sistema.
fn app_volumes(app: &str) -> Vec<ISimpleAudioVolume> {
    let key = app.to_lowercase();
    let tail = key.rsplit('!').next().unwrap_or(&key).trim_end_matches(".exe").to_string();
    let mut named = Vec::new();
    let mut active = Vec::new();
    unsafe {
        let Ok(devices) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return named };
        let Ok(dev) = devices.GetDefaultAudioEndpoint(eRender, eMultimedia) else { return named };
        let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return named };
        let Ok(list) = mgr.GetSessionEnumerator() else { return named };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(ctl) = list.GetSession(i) else { continue };
            let Ok(c2) = ctl.cast::<IAudioSessionControl2>() else { continue };
            if c2.IsSystemSoundsSession().0 == 0 {
                continue;
            }
            let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
            let pid = c2.GetProcessId().unwrap_or(0);
            let path = crate::apps::process_path(pid).to_lowercase();
            let stem = path.rsplit('\\').next().unwrap_or("").trim_end_matches(".exe").to_string();
            let hit = !stem.is_empty()
                && (stem == tail || (stem.len() >= 4 && (tail.contains(&stem) || key.contains(&stem))) || (tail.len() >= 4 && stem.contains(&tail)));
            if hit {
                named.push(vol);
            } else if ctl.GetState().is_ok_and(|s| s.0 == 1) {
                active.push(vol);
            }
        }
    }
    if named.is_empty() && active.len() == 1 { active } else { named }
}

/// Volume (0..1) do app que está tocando; `None` se não achou a sessão de áudio dele.
pub fn app_volume(app: &str) -> Option<f32> {
    app_volumes(app).first().and_then(|v| unsafe { v.GetMasterVolume() }.ok())
}

/// Muda o volume só do app que está tocando (todas as sessões de áudio dele).
pub fn set_app_volume(app: &str, v: f32) {
    for s in app_volumes(app) {
        unsafe {
            let _ = s.SetMasterVolume(v.clamp(0.0, 1.0), std::ptr::null());
        }
    }
}

/// Capa recortada no quadrado do centro e reduzida para COVER×COVER.
fn cover(r: &windows::Storage::Streams::IRandomAccessStreamReference) -> windows::core::Result<Vec<u8>> {
    let stream = r.OpenReadAsync()?.join()?;
    let dec = BitmapDecoder::CreateAsync(&stream)?.join()?;
    let (w, h) = (dec.PixelWidth()?.max(1), dec.PixelHeight()?.max(1));
    let k = COVER as f32 / w.min(h) as f32;
    let (sw, sh) = (((w as f32 * k).round() as u32).max(COVER), ((h as f32 * k).round() as u32).max(COVER));
    let t = BitmapTransform::new()?;
    t.SetScaledWidth(sw)?;
    t.SetScaledHeight(sh)?;
    t.SetInterpolationMode(BitmapInterpolationMode::Fant)?;
    t.SetBounds(BitmapBounds { X: (sw - COVER) / 2, Y: (sh - COVER) / 2, Width: COVER, Height: COVER })?;
    let px = dec
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &t,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )?
        .join()?
        .DetachPixelData()?;
    Ok(px.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cargo test ler_a_musica_nao_deixa_sobras -- --ignored --nocapture`: lê 600 vezes, como o dock faz
    /// em 20 min, e confere que não sobram threads nem handles.
    #[test]
    #[ignore]
    fn ler_a_musica_nao_deixa_sobras() {
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
        let handles = || unsafe {
            let mut n = 0;
            let _ = GetProcessHandleCount(GetCurrentProcess(), &mut n);
            n
        };
        let read_many = |n: usize| {
            for _ in 0..n {
                std::thread::spawn(|| unsafe {
                    let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
                    let r = read();
                    if init {
                        CoUninitialize();
                    }
                    r.is_ok()
                })
                .join()
                .unwrap();
            }
        };
        read_many(20);
        let before = handles();
        let at = std::time::Instant::now();
        read_many(600);
        println!("handles {before} -> {}, {:.2} ms por leitura", handles(), at.elapsed().as_secs_f64() * 1000.0 / 600.0);
        assert!(handles() < before + 40);
    }
}
