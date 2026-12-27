//! Lê um pedaço da tela pela placa de vídeo (Desktop Duplication), para a foto ao vivo do vidro.
//!
//! O `BitBlt` da tela obriga o compositor do Windows a parar e devolver a imagem: ~17 ms por foto, e
//! no ritmo do Liquid Glass a área de trabalho inteira perdia quadros (medido: de 60 para 40 a 59/s,
//! conforme o que se move). Aqui a placa entrega o último quadro pronto: ~1 a 5 ms, sem parar ninguém.
//!
//! A própria placa reduz a imagem (`down`): em 1/4 do tamanho o processador lê 16 vezes menos pixels,
//! e era isso que mais gastava CPU com um painel aberto.
//!
//! As janelas marcadas como fora das capturas também não aparecem nesta leitura.
//!
//! Um leitor por monitor, criado na primeira foto e solto depois de [`IDLE`] sem uso. Se não der
//! (placa sem suporte, monitor girado, outro programa ocupando), quem chama usa o `BitBlt`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HMODULE, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_GENERATE_MIPS,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter, IDXGIFactory1, IDXGIOutput1,
    IDXGIOutputDuplication,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::core::Interface;

/// Sem uso por este tempo, o leitor é solto.
const IDLE: Duration = Duration::from_secs(30);
/// Não deu para criar: só tenta de novo depois disto.
const RETRY: Duration = Duration::from_secs(30);

struct Reader {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    /// Monitor lido, na tela.
    area: RECT,
    /// Cópia do último quadro (o do Windows só vale até o próximo pedido).
    last: ID3D11Texture2D,
    filled: bool,
    /// Texturas do último pedido (largura, altura e redução).
    stage: Option<(Stage, u32, u32, u32)>,
    used: Instant,
}

struct Stage {
    /// Pedaço da tela com as versões menores que a placa calcula (`None` = sem redução).
    small: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    /// A que a CPU lê, já no tamanho reduzido.
    cpu: ID3D11Texture2D,
}

// Os objetos do D3D11/DXGI aceitam qualquer thread, uma de cada vez: tudo passa por `READERS`.
unsafe impl Send for Reader {}

static READERS: Mutex<Vec<Reader>> = Mutex::new(Vec::new());
static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
static SWEEPING: AtomicBool = AtomicBool::new(false);

/// Monitor onde está o centro de `r`, na tela.
pub fn monitor_of(r: RECT) -> RECT {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let center = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
        let _ = GetMonitorInfoW(MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST), &mut mi);
    }
    mi.rcMonitor
}

/// Pixels BGRA opacos de `r` (que precisa caber no monitor `area`), reduzidos pela média de cada bloco
/// `down`×`down` (1, 2 ou 4; os lados de `r` têm de ser múltiplos). `None` = use o `BitBlt`.
pub fn read(area: RECT, r: RECT, down: i32) -> Option<Vec<u8>> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if !matches!(down, 1 | 2 | 4) || w % down != 0 || h % down != 0 {
        return None;
    }
    if w <= 0 || h <= 0 || r.left < area.left || r.top < area.top || r.right > area.right || r.bottom > area.bottom {
        return None;
    }
    let mut readers = READERS.lock().ok()?;
    let at = match readers.iter().position(|x| x.area == area) {
        Some(at) => at,
        None => {
            if FAILED.lock().ok()?.is_some_and(|t| t.elapsed() < RETRY) {
                return None;
            }
            let Some(new) = Reader::new(area) else {
                *FAILED.lock().ok()? = Some(Instant::now());
                return None;
            };
            readers.push(new);
            sweep_later();
            readers.len() - 1
        }
    };
    let out = readers[at].read(r, down as u32);
    if out.is_err() {
        // Mudou a resolução, tela de bloqueio, pedido de administrador: começa outro na próxima.
        readers.remove(at);
    }
    out.ok().flatten()
}

/// Solta tudo já (saiu do desfoque ao vivo, ou começou um jogo).
pub fn release() {
    if let Ok(mut r) = READERS.lock() {
        r.clear();
    }
}

/// Solta os leitores parados há mais de [`IDLE`].
fn sweep_later() {
    if SWEEPING.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::bg::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_secs(5));
            let Ok(mut readers) = READERS.lock() else { return };
            readers.retain(|r| r.used.elapsed() < IDLE);
            if readers.is_empty() {
                SWEEPING.store(false, Ordering::Release);
                return;
            }
        }
    });
}

impl Reader {
    fn new(area: RECT) -> Option<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let mut a = 0;
            while let Ok(adapter) = factory.EnumAdapters1(a) {
                a += 1;
                let mut o = 0;
                while let Ok(output) = adapter.EnumOutputs(o) {
                    o += 1;
                    let Ok(desc) = output.GetDesc() else { continue };
                    if desc.DesktopCoordinates != area {
                        continue;
                    }
                    // Girado, o quadro vem deitado: fica com o BitBlt.
                    if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
                        return None;
                    }
                    let (mut device, mut context) = (None, None);
                    // O monitor só pode ser lido pela placa em que está ligado.
                    D3D11CreateDevice(
                        &adapter.cast::<IDXGIAdapter>().ok()?,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )
                    .ok()?;
                    let (device, context) = (device?, context?);
                    let dup = output.cast::<IDXGIOutput1>().ok()?.DuplicateOutput(&device).ok()?;
                    let mode = dup.GetDesc().ModeDesc;
                    let size = ((area.right - area.left) as u32, (area.bottom - area.top) as u32);
                    if mode.Format != DXGI_FORMAT_B8G8R8A8_UNORM || (mode.Width, mode.Height) != size {
                        return None;
                    }
                    let last = texture(&device, size.0, size.1, Kind::Copy)?;
                    return Some(Self { device, context, dup, area, last, filled: false, stage: None, used: Instant::now() });
                }
            }
            None
        }
    }

    /// `Err` = o leitor não serve mais; `Ok(None)` = ainda sem imagem.
    fn read(&mut self, r: RECT, down: u32) -> Result<Option<Vec<u8>>, ()> {
        self.used = Instant::now();
        // O primeiro quadro pode vir só com o cursor: insiste um pouco até chegar a tela.
        for _ in 0..if self.filled { 1 } else { 4 } {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut frame = None;
            match unsafe { self.dup.AcquireNextFrame(if self.filled { 0 } else { 50 }, &mut info, &mut frame) } {
                Ok(()) => unsafe {
                    if info.LastPresentTime != 0
                        && let Some(tex) = frame.and_then(|f| f.cast::<ID3D11Texture2D>().ok())
                    {
                        self.context.CopyResource(&self.last, &tex);
                        self.filled = true;
                    }
                    let _ = self.dup.ReleaseFrame();
                },
                // Nada mudou desde o último pedido: a cópia continua valendo.
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                Err(_) => return Err(()),
            }
            if self.filled {
                break;
            }
        }
        if !self.filled {
            return Ok(None);
        }
        let (w, h) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
        if self.stage.as_ref().is_none_or(|s| (s.1, s.2, s.3) != (w, h, down)) {
            self.stage = Some((Stage::new(&self.device, w, h, down).ok_or(())?, w, h, down));
        }
        let stage = &self.stage.as_ref().ok_or(())?.0;
        let (x, y) = ((r.left - self.area.left) as u32, (r.top - self.area.top) as u32);
        let part = D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
        unsafe {
            if let Some((small, view)) = &stage.small {
                self.context.CopySubresourceRegion(small, 0, 0, 0, 0, &self.last, 0, Some(&part));
                self.context.GenerateMips(view);
                self.context.CopySubresourceRegion(&stage.cpu, 0, 0, 0, 0, small, down.ilog2(), None);
            } else {
                self.context.CopySubresourceRegion(&stage.cpu, 0, 0, 0, 0, &self.last, 0, Some(&part));
            }
            let (w, h) = (w / down, h / down);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&stage.cpu, 0, D3D11_MAP_READ, 0, Some(&mut map)).map_err(|_| ())?;
            let line = w as usize * 4;
            let mut px = Vec::with_capacity(line * h as usize);
            for row in 0..h as usize {
                px.extend_from_slice(std::slice::from_raw_parts((map.pData as *const u8).add(row * map.RowPitch as usize), line));
            }
            self.context.Unmap(&stage.cpu, 0);
            px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            Ok(Some(px))
        }
    }
}

impl Stage {
    fn new(device: &ID3D11Device, w: u32, h: u32, down: u32) -> Option<Self> {
        let small = if down > 1 {
            let tex = texture(device, w, h, Kind::Mips(down.ilog2() + 1))?;
            let mut view = None;
            unsafe { device.CreateShaderResourceView(&tex, None, Some(&mut view)) }.ok()?;
            Some((tex, view?))
        } else {
            None
        };
        Some(Self { small, cpu: texture(device, w / down, h / down, Kind::Cpu)? })
    }
}

enum Kind {
    /// Cópia que fica na placa.
    Copy,
    /// Na placa, com este número de tamanhos (cada um é a metade do anterior).
    Mips(u32),
    /// A CPU lê.
    Cpu,
}

fn texture(device: &ID3D11Device, w: u32, h: u32, kind: Kind) -> Option<ID3D11Texture2D> {
    let cpu = matches!(kind, Kind::Cpu);
    let mut desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Usage: if cpu { D3D11_USAGE_STAGING } else { D3D11_USAGE_DEFAULT },
        CPUAccessFlags: if cpu { D3D11_CPU_ACCESS_READ.0 as u32 } else { 0 },
        ..Default::default()
    };
    desc.SampleDesc.Count = 1;
    if let Kind::Mips(levels) = kind {
        desc.MipLevels = levels;
        desc.BindFlags = (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32;
        desc.MiscFlags = D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32;
    }
    let mut out = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut out)) }.ok()?;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fora_do_monitor_nao_le() {
        let area = RECT { left: 0, top: 0, right: 100, bottom: 100 };
        assert!(read(area, RECT { left: -1, top: 0, right: 50, bottom: 50 }, 1).is_none());
        assert!(read(area, RECT { left: 0, top: 50, right: 50, bottom: 101 }, 1).is_none());
        assert!(read(area, RECT { left: 10, top: 10, right: 10, bottom: 50 }, 1).is_none());
        assert!(read(area, RECT { left: 0, top: 0, right: 50, bottom: 48 }, 4).is_none());
    }

    /// Precisa de uma tela de verdade: a mesma imagem do `BitBlt`, e sem a janela marcada como fora
    /// das capturas. `cargo test --release le_a_tela -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn le_a_tela_sem_a_janela_marcada() {
        use windows::Win32::Foundation::{COLORREF, HWND};
        use windows::Win32::Graphics::Dwm::DwmFlush;
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::w;
        let area = monitor_of(RECT { left: 10, top: 10, right: 20, bottom: 20 });
        let spot = RECT { left: area.left + 300, top: area.bottom - 60, right: area.left + 340, bottom: area.bottom - 40 };
        let red = |px: &[u8]| px.chunks_exact(4).filter(|p| p[2] > 200 && p[1] < 40 && p[0] < 40).count();
        unsafe {
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
            let h = CreateWindowExW(ex, w!("Static"), None, WS_POPUP, spot.left, spot.top, 40, 20, None, None, None, None).unwrap();
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            let paint = |h: HWND| {
                use windows::Win32::Graphics::Gdi::*;
                let dc = GetDC(Some(h));
                let b = CreateSolidBrush(COLORREF(0x0000FF));
                FillRect(dc, &RECT { left: 0, top: 0, right: 40, bottom: 20 }, b);
                let _ = DeleteObject(b.into());
                ReleaseDC(Some(h), dc);
            };
            let settle = || (0..4).for_each(|_| DwmFlush().unwrap());
            paint(h);
            settle();
            let with = red(&read(area, spot, 1).expect("sem leitura pela placa"));
            SetWindowDisplayAffinity(h, WINDOW_DISPLAY_AFFINITY(0x11)).unwrap();
            settle();
            let without = red(&read(area, spot, 1).expect("sem leitura pela placa"));
            let _ = DestroyWindow(h);
            println!("vermelhos: visível {with}, marcada {without}");
            assert!(with > 700, "a janela visível tem de aparecer");
            assert_eq!(without, 0, "a janela marcada não pode aparecer");
        }
        release();
    }
}
