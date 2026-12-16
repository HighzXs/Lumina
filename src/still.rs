//! Vidro parado: o plano de fundo da área de trabalho desfocado uma vez e reaproveitado por
//! todas as janelas de vidro (como o Mica do Windows). Não depende dos efeitos de transparência,
//! não lê a tela (o dock continua saindo em prints e transmissões) e não custa nada por quadro:
//! cada vidro só desloca o mesmo desenho.
//!
//! A imagem vem do arquivo do plano de fundo de cada monitor. Sem imagem no Windows (cor sólida),
//! pode haver um programa desenhando o fundo (Wallpaper Engine, Lively): aí vale uma foto da área
//! de trabalho do Explorer, refeita de tempos em tempos.
//!
//! É refeita numa thread quando o plano de fundo, os monitores ou os ajustes do vidro mudam
//! ([`refresh`]); quando fica pronta, o dock recebe [`WM_STILL`].

use std::ffi::c_void;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{GENERIC_READ, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    GetDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::UI::Shell::{
    DESKTOP_WALLPAPER_POSITION, DWPOS_CENTER, DWPOS_FIT, DWPOS_SPAN, DWPOS_STRETCH, DWPOS_TILE, DesktopWallpaper,
    IDesktopWallpaper,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect, PostMessageW, WM_APP};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

/// Imagem nova pronta (postada para a janela do dock).
pub const WM_STILL: u32 = WM_APP + 95;
/// A imagem é guardada em 1/4 do tamanho (o desfoque esconde a diferença).
pub const DOWN: i32 = 4;
/// Depois de uma falha, só tenta de novo passado este tempo (ou se algo mudar).
const RETRY: Duration = Duration::from_secs(30);
/// Sem imagem no Windows, a foto da área de trabalho é refeita neste ritmo.
const LIVE_EVERY: u64 = 60;
/// `PW_RENDERFULLCONTENT`: inclui o que o DWM compõe.
const RENDER_FULL: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);

/// Plano de fundo desfocado de toda a área de trabalho: BGRA opaco, `w` x `h` em 1/[`DOWN`].
pub struct Shot {
    pub px: Vec<u8>,
    pub w: i32,
    pub h: i32,
    /// Canto de cima à esquerda da área coberta, em coordenadas da tela.
    pub x: i32,
    pub y: i32,
    /// Número da imagem (cada vidro reenvia só quando muda).
    pub made: u64,
}

static SHOT: Mutex<Option<Arc<Shot>>> = Mutex::new(None);
/// [`key`] da imagem guardada (0 = refazer).
static KEY: AtomicU64 = AtomicU64::new(0);
static MADE: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);
/// A última imagem não veio de um arquivo do Windows (ver [`LIVE_EVERY`]).
static LIVE: AtomicBool = AtomicBool::new(false);
/// Última falha: o que se tentou e quando. Sem isso cada quadro tentaria de novo.
static FAILED: Mutex<Option<(u64, Instant)>> = Mutex::new(None);

/// A imagem atual; sem nenhuma ainda, pede uma e devolve `None`.
pub fn get() -> Option<Arc<Shot>> {
    let shot = SHOT.lock().ok().and_then(|s| s.clone());
    if shot.is_none() {
        refresh();
    }
    shot
}

/// Refaz a imagem se algo do que entra nela mudou. Barato quando nada mudou.
pub fn refresh() {
    let want = key();
    let failed = FAILED.lock().ok().and_then(|f| *f).is_some_and(|(k, at)| k == want && at.elapsed() < RETRY);
    if want == KEY.load(Ordering::Acquire) || failed || BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        match render() {
            Some(shot) => {
                if let Ok(mut s) = SHOT.lock() {
                    *s = Some(Arc::new(shot));
                }
                KEY.store(want, Ordering::Release);
                unsafe {
                    if let Ok(dock) = FindWindowW(w!("Lumina"), None) {
                        let _ = PostMessageW(Some(dock), WM_STILL, WPARAM(0), LPARAM(0));
                    }
                }
            }
            None => {
                crate::log::line("vidro parado: plano de fundo não pôde ser lido");
                if let Ok(mut f) = FAILED.lock() {
                    *f = Some((want, Instant::now()));
                }
            }
        }
        BUSY.store(false, Ordering::Release);
    });
}

/// O plano de fundo mudou sem mudar o que [`key`] enxerga (cor sólida, um por monitor).
pub fn invalidate() {
    KEY.store(0, Ordering::Release);
    if let Ok(mut f) = FAILED.lock() {
        *f = None;
    }
    refresh();
}

/// Solta a imagem da memória (modo jogo); volta na próxima vez que o vidro precisar.
pub fn release() {
    if let Ok(mut s) = SHOT.lock() {
        *s = None;
    }
    KEY.store(0, Ordering::Release);
}

/// Resumo do que decide a imagem: telas, ajustes do vidro e o plano de fundo do Windows.
fn key() -> u64 {
    let mut h = DefaultHasher::new();
    if LIVE.load(Ordering::Acquire) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        (now.as_secs() / LIVE_EVERY).hash(&mut h);
    }
    for (_, r) in crate::wallpaper::monitors() {
        (r.left, r.top, r.right, r.bottom).hash(&mut h);
    }
    (crate::config::glass_blur() as i32, crate::config::glass_sat() as i32, crate::config::glass_bright() as i32).hash(&mut h);
    crate::config::wallpaper().hash(&mut h);
    crate::light_theme().hash(&mut h);
    let wallpaper = std::env::var_os("APPDATA")
        .map(|a| std::path::PathBuf::from(a).join(r"Microsoft\Windows\Themes\TranscodedWallpaper"));
    wallpaper.and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok()).hash(&mut h);
    h.finish().max(1)
}

/// Área que cobre todos os monitores.
fn bounds(list: &[RECT]) -> Option<RECT> {
    list.iter().copied().reduce(|a, b| RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    })
}

/// A imagem em construção, em 1/[`DOWN`].
struct Canvas {
    px: Vec<u8>,
    w: i32,
    h: i32,
    area: RECT,
}

impl Canvas {
    fn new(area: RECT) -> Self {
        let (w, h) = ((area.right - area.left + DOWN - 1) / DOWN, (area.bottom - area.top + DOWN - 1) / DOWN);
        let px = [0, 0, 0, 255].repeat((w * h).max(0) as usize);
        Canvas { px, w, h, area }
    }

    /// Um monitor (ou a área toda) na escala da imagem: x, y, largura, altura.
    fn rect(&self, m: RECT) -> (i32, i32, i32, i32) {
        let x = (m.left - self.area.left) / DOWN;
        let y = (m.top - self.area.top) / DOWN;
        let w = (m.right - self.area.left + DOWN - 1) / DOWN - x;
        let h = (m.bottom - self.area.top + DOWN - 1) / DOWN - y;
        (x, y, w.min(self.w - x), h.min(self.h - y))
    }

    fn fill(&mut self, at: (i32, i32, i32, i32), bgr: [u8; 3]) {
        let (x, y, w, h) = at;
        for yy in y..y + h {
            for xx in x..x + w {
                let o = (yy * self.w + xx) as usize * 4;
                self.px[o..o + 3].copy_from_slice(&bgr);
            }
        }
    }

    /// Copia `img` (`iw` x `ih`, BGRA) com o canto em (`x`, `y`), sem sair de `clip`.
    fn blit(&mut self, img: &[u8], iw: i32, ih: i32, x: i32, y: i32, clip: (i32, i32, i32, i32)) {
        let (cx, cy, cw, ch) = clip;
        let (from_x, to_x) = (x.max(cx), (x + iw).min(cx + cw));
        if from_x >= to_x {
            return;
        }
        for yy in y.max(cy)..(y + ih).min(cy + ch) {
            let src = ((yy - y) * iw + (from_x - x)) as usize * 4;
            let dst = (yy * self.w + from_x) as usize * 4;
            let n = (to_x - from_x) as usize * 4;
            self.px[dst..dst + n].copy_from_slice(&img[src..src + n]);
        }
    }
}

/// Tamanho da imagem `iw` x `ih` (em pixels da tela) dentro de uma área `aw` x `ah` (já na escala
/// da imagem guardada), conforme a posição escolhida no Windows.
fn scaled(pos: DESKTOP_WALLPAPER_POSITION, iw: u32, ih: u32, aw: i32, ah: i32) -> (i32, i32) {
    let (iw, ih) = (iw.max(1) as f32, ih.max(1) as f32);
    let (sx, sy) = (aw as f32 / iw, ah as f32 / ih);
    let (w, h) = if pos == DWPOS_STRETCH {
        (aw as f32, ah as f32)
    } else if pos == DWPOS_CENTER || pos == DWPOS_TILE {
        (iw / DOWN as f32, ih / DOWN as f32)
    } else if pos == DWPOS_FIT {
        let s = sx.min(sy);
        (iw * s, ih * s)
    } else {
        // Preencher (padrão) e Estender.
        let s = sx.max(sy);
        (iw * s, ih * s)
    };
    ((w.round() as i32).max(1), (h.round() as i32).max(1))
}

/// Põe a imagem na área, conforme a posição.
fn paint(canvas: &mut Canvas, at: (i32, i32, i32, i32), pos: DESKTOP_WALLPAPER_POSITION, path: &str, wic: &IWICImagingFactory) -> Option<()> {
    let (ax, ay, aw, ah) = at;
    unsafe {
        let decoder = wic
            .CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut iw, mut ih) = (0u32, 0u32);
        frame.GetSize(&mut iw, &mut ih).ok()?;
        let (w, h) = scaled(pos, iw, ih, aw, ah);
        // Imagem estreita demais para "Preencher" daria um desenho gigante.
        if w > 8192 || h > 8192 {
            return None;
        }
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler.Initialize(&frame, w as u32, h as u32, WICBitmapInterpolationModeFant).ok()?;
        let converter = wic.CreateFormatConverter().ok()?;
        converter
            .Initialize(&scaler, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
            .ok()?;
        let mut img = vec![0u8; (w * h) as usize * 4];
        converter.CopyPixels(std::ptr::null(), w as u32 * 4, &mut img).ok()?;
        if pos == DWPOS_TILE {
            for y in (ay..ay + ah).step_by(h as usize) {
                for x in (ax..ax + aw).step_by(w as usize) {
                    canvas.blit(&img, w, h, x, y, at);
                }
            }
        } else {
            canvas.blit(&img, w, h, ax + (aw - w) / 2, ay + (ah - h) / 2, at);
        }
    }
    Some(())
}

/// Texto devolvido pelo shell (liberado aqui).
fn take(p: PWSTR) -> String {
    let s = unsafe { p.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(p.0 as *const std::ffi::c_void)) };
    s
}

/// O plano de fundo do Windows, monitor por monitor.
fn desktop() -> Option<Canvas> {
    unsafe {
        let shell: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL).ok()?;
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let pos = shell.GetPosition().ok()?;
        let c = shell.GetBackgroundColor().map(|c| c.0).unwrap_or(0);
        let background = [(c >> 16) as u8, (c >> 8) as u8, c as u8];
        let mons: Vec<RECT> = crate::wallpaper::monitors().into_iter().map(|(_, r)| r).collect();
        let area = bounds(&mons)?;
        let mut canvas = Canvas::new(area);
        canvas.fill(canvas.rect(area), background);
        let mut painted = false;
        for i in 0..shell.GetMonitorDevicePathCount().ok()? {
            let Ok(id) = shell.GetMonitorDevicePathAt(i) else { continue };
            // Monitor desconectado continua na lista, mas sem retângulo.
            let rect = shell.GetMonitorRECT(PCWSTR(id.0));
            let path = shell.GetWallpaper(PCWSTR(id.0)).map(take).unwrap_or_default();
            take(id);
            let (Ok(rect), false) = (rect, path.is_empty()) else { continue };
            let at = if pos == DWPOS_SPAN { canvas.rect(area) } else { canvas.rect(rect) };
            // Arquivo que sumiu: fica a cor de fundo naquele monitor.
            painted |= paint(&mut canvas, at, pos, &path, &wic).is_some();
            if pos == DWPOS_SPAN {
                break;
            }
        }
        LIVE.store(!painted, Ordering::Release);
        if !painted {
            snapshot(&mut canvas);
        }
        Some(canvas)
    }
}

/// Média dos blocos `DOWN` x `DOWN` de uma imagem BGRA `w` x `h` (saída opaca).
fn shrink(full: &[u8], w: i32, h: i32) -> (Vec<u8>, i32, i32) {
    let (sw, sh) = ((w + DOWN - 1) / DOWN, (h + DOWN - 1) / DOWN);
    let mut out = vec![255u8; (sw * sh) as usize * 4];
    for y in 0..sh {
        for x in 0..sw {
            let (mut sum, mut n) = ([0u32; 3], 0u32);
            for yy in (y * DOWN..(y * DOWN + DOWN).min(h)).step_by(2) {
                for xx in (x * DOWN..(x * DOWN + DOWN).min(w)).step_by(2) {
                    let p = &full[(yy * w + xx) as usize * 4..];
                    for c in 0..3 {
                        sum[c] += p[c] as u32;
                    }
                    n += 1;
                }
            }
            let o = (y * sw + x) as usize * 4;
            for c in 0..3 {
                out[o + c] = (sum[c] / n.max(1)) as u8;
            }
        }
    }
    (out, sw, sh)
}

/// A área de trabalho como o Explorer a desenha (com o programa de fundo vivo, se houver), por
/// cima da cor sólida. Vem preta quando esse programa está parado: aí fica a cor.
fn snapshot(canvas: &mut Canvas) {
    unsafe {
        let Ok(progman) = FindWindowW(w!("Progman"), None) else { return };
        let mut r = RECT::default();
        if GetWindowRect(progman, &mut r).is_err() {
            return;
        }
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            return;
        }
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(mem, HGDIOBJ(dib.0));
            if !bits.is_null() && PrintWindow(progman, mem, RENDER_FULL).as_bool() {
                let full = std::slice::from_raw_parts(bits as *const u8, (w * h) as usize * 4);
                let (small, sw, sh) = shrink(full, w, h);
                if small.chunks_exact(4).any(|p| p[..3] != [0, 0, 0]) {
                    let at = ((r.left - canvas.area.left) / DOWN, (r.top - canvas.area.top) / DOWN);
                    let all = (0, 0, canvas.w, canvas.h);
                    canvas.blit(&small, sw, sh, at.0, at.1, all);
                }
            }
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(dib.0));
        }
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
}

/// O quadro atual do plano de fundo animado em cada monitor.
fn animated() -> Option<Canvas> {
    let mons: Vec<RECT> = crate::wallpaper::monitors().into_iter().map(|(_, r)| r).collect();
    let mut canvas = Canvas::new(bounds(&mons)?);
    for m in mons {
        let at = canvas.rect(m);
        let small = crate::wallpaper::snapshot(at.2.max(1) as u32, at.3.max(1) as u32)?;
        // tiny-skia guarda RGBA; a imagem é BGRA.
        let bgra: Vec<u8> = small.data().chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        canvas.blit(&bgra, small.width() as i32, small.height() as i32, at.0, at.1, at);
    }
    Some(canvas)
}

fn render() -> Option<Shot> {
    let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let canvas = if crate::config::wallpaper().is_some() { animated() } else { desktop() };
    if init.is_ok() {
        unsafe { CoUninitialize() };
    }
    let mut c = canvas?;
    crate::glass::finish(&mut c.px, c.w as usize, c.h as usize);
    let made = MADE.fetch_add(1, Ordering::AcqRel) + 1;
    Some(Shot { px: c.px, w: c.w, h: c.h, x: c.area.left, y: c.area.top, made })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::DWPOS_FILL;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn area_com_monitor_a_esquerda() {
        let u = bounds(&[rect(-1920, 0, 0, 1080), rect(0, 0, 2560, 1440)]).unwrap();
        assert_eq!((u.left, u.top, u.right, u.bottom), (-1920, 0, 2560, 1440));
        let c = Canvas::new(u);
        assert_eq!((c.w, c.h), (1120, 360));
        assert_eq!(c.rect(rect(0, 0, 2560, 1440)), (480, 0, 640, 360));
    }

    #[test]
    fn posicoes_do_plano_de_fundo() {
        // Tela 1920x1080 guardada em 480x270, imagem 4:3 de 4000x3000.
        assert_eq!(scaled(DWPOS_FILL, 4000, 3000, 480, 270), (480, 360));
        assert_eq!(scaled(DWPOS_FIT, 4000, 3000, 480, 270), (360, 270));
        assert_eq!(scaled(DWPOS_STRETCH, 4000, 3000, 480, 270), (480, 270));
        assert_eq!(scaled(DWPOS_CENTER, 800, 600, 480, 270), (200, 150));
    }

    #[test]
    fn reduz_por_media() {
        // 8x4: metade esquerda 0, metade direita 200.
        let full: Vec<u8> = (0..32).flat_map(|i| [if i % 8 < 4 { 0 } else { 200 }; 4]).collect();
        assert_eq!(shrink(&full, 8, 4), (vec![0, 0, 0, 255, 200, 200, 200, 255], 2, 1));
    }

    #[test]
    fn copia_recortada_no_monitor() {
        let mut c = Canvas::new(rect(0, 0, 16, 8)); // 4x2
        let img = vec![9u8; 4 * 4 * 4]; // 4x4, maior que a área
        c.blit(&img, 4, 4, -1, -1, (0, 0, 2, 2));
        let lit: Vec<bool> = c.px.chunks(4).map(|p| p[0] == 9).collect();
        assert_eq!(lit, [true, true, false, false, true, true, false, false]);
    }
}
