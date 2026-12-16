//! Fundo de vidro: o conteúdo atrás do dock desfocado pelo DWM (HostBackdropBrush),
//! recortado num retângulo de cantos arredondados (raio 0 na topbar).

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows_numerics::Vector2;
use windows::System::{DispatcherQueue, DispatcherQueueController};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionGraphicsDevice, CompositionRoundedRectangleGeometry,
    CompositionStretch, CompositionSurfaceBrush, Compositor, SpriteVisual,
};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows::core::{BOOL, Interface, Result};

const DWMWA_USE_HOSTBACKDROPBRUSH: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(17);

thread_local! {
    /// Fila do WinRT da thread (a Composition precisa dela). Fica aqui, e não no vidro que a
    /// criou, porque vive até o fim: antes de o processo sair, `shutdown` a encerra.
    static QUEUE: std::cell::RefCell<Option<DispatcherQueueController>> = const { std::cell::RefCell::new(None) };
}

/// Encerra a fila da thread (ShutdownQueueAsync) e processa as mensagens até ela terminar.
/// Sem isso, a janela interna da fila só cai na limpeza das `thread_local` do ExitProcess,
/// e destruir janelas ali derruba o processo (0xC000000D no ntdll) em toda saída do dock.
pub fn shutdown() {
    use windows_future::AsyncStatus;
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage};
    let Some(controller) = QUEUE.with_borrow_mut(Option::take) else { return };
    let Ok(action) = controller.ShutdownQueueAsync() else { return };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut msg = MSG::default();
    while action.Status().is_ok_and(|s| s == AsyncStatus::Started) && std::time::Instant::now() < deadline {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            MsgWaitForMultipleObjects(None, false, 50, QS_ALLINPUT);
        }
    }
}

/// Vidro de reserva (desfoque próprio), usado quando o Windows está com "Efeitos de
/// transparência" desligado (aí o pincel do DWM vira um fundo sólido) ou quando o usuário liga
/// "Desfoque próprio" nas Configurações.
#[derive(Default)]
struct Own {
    graphics: Option<CompositionGraphicsDevice>,
    surface: Option<CompositionDrawingSurface>,
    dims: (i32, i32),
    brush: Option<CompositionSurfaceBrush>,
    /// O pincel do visual é o próprio (e não o do DWM).
    active: bool,
    last: Option<Instant>,
    /// Retângulo da tela da última foto (a próxima só sai se a janela mudou de lugar ou tamanho).
    rect: Option<(i32, i32, i32, i32)>,
}

pub struct Glass {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    visual: SpriteVisual,
    shape: CompositionRoundedRectangleGeometry,
    own: RefCell<Own>,
}

impl Glass {
    /// `hwnd` precisa ter sido criada com WS_EX_NOREDIRECTIONBITMAP.
    pub fn new(hwnd: HWND, radius: f32) -> Result<Self> {
        unsafe {
            let enable = BOOL(1);
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                &enable as *const _ as *const c_void,
                size_of::<BOOL>() as u32,
            )?;

            // Uma fila por thread: o segundo vidro (topbar) reaproveita a do primeiro.
            if DispatcherQueue::GetForCurrentThread().is_err() {
                let controller = CreateDispatcherQueueController(DispatcherQueueOptions {
                    dwSize: size_of::<DispatcherQueueOptions>() as u32,
                    threadType: DQTYPE_THREAD_CURRENT,
                    apartmentType: DQTAT_COM_STA,
                })?;
                QUEUE.with_borrow_mut(|q| *q = Some(controller));
            }
            let compositor = Compositor::new()?;
            let target = compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?;

            let visual = compositor.CreateSpriteVisual()?;
            visual.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
            visual.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;

            let shape = compositor.CreateRoundedRectangleGeometry()?;
            shape.SetCornerRadius(Vector2 { X: radius, Y: radius })?;
            visual.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;
            target.SetRoot(&visual)?;

            Ok(Self { hwnd, _target: target, compositor, visual, shape, own: RefCell::new(Own::default()) })
        }
    }

    /// Arredondamento dos cantos (o modo barra de tarefas usa 0).
    pub fn set_radius(&self, radius: f32) {
        let _ = self.shape.SetCornerRadius(Vector2 { X: radius, Y: radius });
    }

    pub fn resize(&self, w: f32, h: f32) {
        let _ = self.shape.SetSize(Vector2 { X: w, Y: h });
    }

    /// O DWM guarda o que está atrás e só re-amostra quando a janela muda; quando um app
    /// fecha ou minimiza por trás, o vidro fica com a cor antiga. Um pincel novo força a releitura.
    pub fn refresh(&self) {
        if own_active() {
            self.refresh_own(false);
            return;
        }
        let was_own = std::mem::replace(&mut self.own.borrow_mut().active, false);
        if was_own {
            release_windows();
        }
        if let Ok(brush) = self.compositor.CreateHostBackdropBrush() {
            let _ = self.visual.SetBrush(&brush);
        }
    }

    /// A janela de vidro acabou de ser posta/redimensionada: no desfoque próprio, refaz a foto.
    pub fn placed(&self) {
        if own_active() {
            let mut r = RECT::default();
            if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &mut r) }.is_err() {
                return;
            }
            // Mesmo lugar e tamanho: a foto continua valendo. Mudou (animação do dock): no ritmo
            // do limite de frequência, senão cada quadro pagaria uma foto.
            if self.own.borrow().rect != Some((r.left, r.top, r.right, r.bottom)) {
                self.refresh_own(false);
            }
        } else if self.own.borrow().active {
            // Desfoque próprio desligado: volta ao pincel do Windows.
            self.refresh();
        }
    }

    /// A animação do dock parou: uma foto final, no lugar onde ele ficou.
    pub fn settled(&self) {
        if own_active() {
            self.refresh_own(true);
        }
    }

    /// Tira uma foto do que está atrás da janela (sem as janelas do dock), desfoca e usa de fundo.
    /// Chamar depois de a janela de vidro já estar no lugar. `force`: sem o limite de frequência.
    pub fn refresh_own(&self, force: bool) {
        let mut st = self.own.borrow_mut();
        if !force && st.last.is_some_and(|t| t.elapsed() < Duration::from_millis(80)) {
            return;
        }
        st.last = Some(Instant::now());
        let mut r = RECT::default();
        if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd, &mut r) }.is_err() {
            return;
        }
        st.rect = Some((r.left, r.top, r.right, r.bottom));
        exclude_own_windows();
        let Some((px, w, h)) = capture_blur(r) else { return };
        if self.upload(&mut st, &px, w, h).is_none() {
            return;
        }
        if !st.active {
            if let Some(b) = &st.brush {
                let _ = self.visual.SetBrush(b);
                st.active = true;
            }
        }
    }

    fn upload(&self, st: &mut Own, px: &[u8], w: i32, h: i32) -> Option<()> {
        use windows::Foundation::Size;
        use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
        use windows::Win32::Graphics::Direct3D11::{D3D11_BOX, ID3D11Texture2D};
        let (device, context) = d3d()?;
        unsafe {
            if st.graphics.is_none() {
                st.graphics = Some(self.compositor.cast::<ICompositorInterop>().ok()?.CreateGraphicsDevice(&device).ok()?);
            }
            if st.surface.is_none() || st.dims != (w, h) {
                let surface = st
                    .graphics
                    .as_ref()?
                    .CreateDrawingSurface(
                        Size { Width: w as f32, Height: h as f32 },
                        DirectXPixelFormat::B8G8R8A8UIntNormalized,
                        DirectXAlphaMode::Premultiplied,
                    )
                    .ok()?;
                let brush = self.compositor.CreateSurfaceBrushWithSurface(&surface).ok()?;
                let _ = brush.SetStretch(CompositionStretch::Fill);
                if st.active {
                    let _ = self.visual.SetBrush(&brush);
                }
                st.surface = Some(surface);
                st.brush = Some(brush);
                st.dims = (w, h);
            }
            let interop = st.surface.as_ref()?.cast::<ICompositionDrawingSurfaceInterop>().ok()?;
            let mut at = POINT::default();
            let tex: ID3D11Texture2D = interop.BeginDraw(None, &mut at).ok()?;
            let region = D3D11_BOX {
                left: at.x as u32,
                top: at.y as u32,
                front: 0,
                right: (at.x + w) as u32,
                bottom: (at.y + h) as u32,
                back: 1,
            };
            context.UpdateSubresource(&tex, 0, Some(&region), px.as_ptr() as *const c_void, (w * 4) as u32, 0);
            interop.EndDraw().ok()?;
        }
        Some(())
    }

    /// Opacidade do vidro (0..1), usada na animação de abrir dos painéis.
    pub fn set_opacity(&self, opacity: f32) {
        let _ = self.visual.SetOpacity(opacity);
    }
}

// ---------------------------------------------------------------------------------------------
// Desfoque próprio
// ---------------------------------------------------------------------------------------------

/// Usa o desfoque próprio: ligado nas Configurações ou o Windows está sem efeitos de transparência.
pub fn own_active() -> bool {
    crate::config::own_blur().unwrap_or_else(|| !windows_transparency())
}

/// "Efeitos de transparência" do Windows (Configurações > Personalização > Cores); relido a cada 1 s.
fn windows_transparency() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;
    static AT: AtomicU64 = AtomicU64::new(0);
    static ON: AtomicBool = AtomicBool::new(true);
    let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    let at = AT.load(Ordering::Relaxed);
    if at == 0 || now.wrapping_sub(at) >= 1000 {
        let mut value = 1u32;
        let mut size = 4u32;
        let ok = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("EnableTransparency"),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut value as *mut u32 as *mut c_void),
                Some(&mut size),
            )
        }
        .is_ok();
        ON.store(!ok || value != 0, Ordering::Relaxed);
        AT.store(now.max(1), Ordering::Relaxed);
    }
    ON.load(Ordering::Relaxed)
}

thread_local! {
    static D3D: RefCell<Option<(windows::Win32::Graphics::Direct3D11::ID3D11Device, windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext)>> =
        const { RefCell::new(None) };
    /// Janelas do processo já marcadas como "fora das capturas de tela".
    static EXCLUDED: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
}

/// Dispositivo D3D11 da thread (só para mandar a imagem borrada à Composition).
fn d3d() -> Option<(windows::Win32::Graphics::Direct3D11::ID3D11Device, windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext)> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
    use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice};
    if let Some(d) = D3D.with_borrow(Clone::clone) {
        return Some(d);
    }
    for kind in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut device = None;
        let mut context = None;
        let made = unsafe {
            D3D11CreateDevice(
                None,
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        if made.is_ok()
            && let (Some(d), Some(c)) = (device, context)
        {
            D3D.with_borrow_mut(|x| *x = Some((d.clone(), c.clone())));
            return Some((d, c));
        }
    }
    None
}

/// Marca todas as janelas deste processo como fora das capturas de tela: assim a foto do fundo
/// não pega o próprio dock (o vidro desfocaria a si mesmo). Efeito colateral: prints e gravações
/// também não mostram o dock enquanto o desfoque próprio estiver em uso.
fn exclude_own_windows() {
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, SetWindowDisplayAffinity, WINDOW_DISPLAY_AFFINITY,
    };
    unsafe extern "system" fn each(hwnd: HWND, _: LPARAM) -> windows::core::BOOL {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == std::process::id() {
            let key = hwnd.0 as isize;
            let known = EXCLUDED.with_borrow(|v| v.contains(&key));
            if !known && unsafe { SetWindowDisplayAffinity(hwnd, WINDOW_DISPLAY_AFFINITY(0x11)) }.is_ok() {
                EXCLUDED.with_borrow_mut(|v| v.push(key));
            }
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(0));
    }
}

/// Volta a mostrar o dock nas capturas de tela (saiu do desfoque próprio).
fn release_windows() {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WINDOW_DISPLAY_AFFINITY};
    for key in EXCLUDED.with_borrow_mut(std::mem::take) {
        unsafe {
            let _ = SetWindowDisplayAffinity(HWND(key as *mut c_void), WINDOW_DISPLAY_AFFINITY(0));
        }
    }
}

/// Divisor da foto: o desfoque é feito em 1/4 do tamanho e a Composition estica (suave).
const DOWN: i32 = 4;
/// Folga ao redor da janela (pixels da tela) para o desfoque não ficar escuro/claro na borda.
const PAD: i32 = 32;

/// Foto desfocada do que está atrás de `r` (coordenadas da tela): BGRA opaco, `(pixels, largura, altura)`
/// em 1/4 do tamanho.
fn capture_blur(r: RECT) -> Option<(Vec<u8>, i32, i32)> {
    use windows::Win32::Graphics::Gdi::{
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, GetDC, COLORONCOLOR, ReleaseDC, SRCCOPY, SelectObject, SetStretchBltMode, StretchBlt,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w < DOWN || h < DOWN {
        return None;
    }
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    // Área lida da tela (com folga), cortada ao desktop.
    let sx0 = (r.left - PAD).max(vx);
    let sy0 = (r.top - PAD).max(vy);
    let sx1 = (r.right + PAD).min(vx + vw);
    let sy1 = (r.bottom + PAD).min(vy + vh);
    let (sw, sh) = (sx1 - sx0, sy1 - sy0);
    if sw < DOWN || sh < DOWN {
        return None;
    }
    let (bw, bh) = ((sw + DOWN - 1) / DOWN, (sh + DOWN - 1) / DOWN);
    let mut small = vec![0u8; (bw * bh * 4) as usize];
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: bw,
                biHeight: -bh,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let ok = match CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(dib) if !bits.is_null() => {
                let old = SelectObject(mem, dib.into());
                SetStretchBltMode(mem, COLORONCOLOR);
                let done = StretchBlt(mem, 0, 0, bw, bh, Some(screen), sx0, sy0, sw, sh, SRCCOPY | CAPTUREBLT).as_bool();
                if done {
                    std::ptr::copy_nonoverlapping(bits as *const u8, small.as_mut_ptr(), small.len());
                }
                SelectObject(mem, old);
                let _ = DeleteObject(dib.into());
                done
            }
            _ => false,
        };
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if !ok {
            return None;
        }
    }
    // Intensidade (0..100%): 1 a 7 pixels da foto reduzida por passada; 50% = 4 (padrão).
    let radius = 1 + (crate::config::glass_blur() * 0.06).round() as usize;
    for _ in 0..3 {
        box_blur(&mut small, bw as usize, bh as usize, radius);
    }
    let sat = crate::config::glass_sat() / 100.0;
    let bright = crate::config::glass_bright() * 2.55;
    // Recorta a janela (sem a folga): amostra a foto reduzida, repetindo a borda se faltar.
    let (ow, oh) = ((w + DOWN - 1) / DOWN, (h + DOWN - 1) / DOWN);
    let mut out = vec![255u8; (ow * oh * 4) as usize];
    for y in 0..oh {
        let sy = (((r.top + y * DOWN + DOWN / 2) - sy0) / DOWN).clamp(0, bh - 1);
        for x in 0..ow {
            let sx = (((r.left + x * DOWN + DOWN / 2) - sx0) / DOWN).clamp(0, bw - 1);
            let from = ((sy * bw + sx) * 4) as usize;
            let to = ((y * ow + x) * 4) as usize;
            let (b, g, r) = (small[from] as f32, small[from + 1] as f32, small[from + 2] as f32);
            let gray = 0.114 * b + 0.587 * g + 0.299 * r;
            let adjust = |c: f32| (gray + (c - gray) * sat + bright).clamp(0.0, 255.0) as u8;
            out[to] = adjust(b);
            out[to + 1] = adjust(g);
            out[to + 2] = adjust(r);
        }
    }
    Some((out, ow, oh))
}

/// Desfoque de caixa (horizontal e vertical) com borda repetida; o canal alfa fica como está.
fn box_blur(px: &mut [u8], w: usize, h: usize, r: usize) {
    let n = (2 * r + 1) as u32;
    let mut line = vec![0u8; w.max(h) * 3];
    // Horizontal.
    for y in 0..h {
        let row = &mut px[y * w * 4..(y + 1) * w * 4];
        for c in 0..3 {
            let at = |i: isize| row[(i.clamp(0, w as isize - 1) as usize) * 4 + c] as u32;
            let mut sum: u32 = (-(r as isize)..=r as isize).map(at).sum();
            for x in 0..w {
                line[x * 3 + c] = (sum / n) as u8;
                sum = sum + at((x + r + 1) as isize) - at(x as isize - r as isize);
            }
        }
        for x in 0..w {
            row[x * 4..x * 4 + 3].copy_from_slice(&line[x * 3..x * 3 + 3]);
        }
    }
    // Vertical.
    for x in 0..w {
        for c in 0..3 {
            let at = |i: isize| px[((i.clamp(0, h as isize - 1) as usize) * w + x) * 4 + c] as u32;
            let mut sum: u32 = (-(r as isize)..=r as isize).map(at).sum();
            for y in 0..h {
                line[y * 3 + c] = (sum / n) as u8;
                sum = sum + at((y + r + 1) as isize) - at(y as isize - r as isize);
            }
        }
        for y in 0..h {
            px[(y * w + x) * 4..(y * w + x) * 4 + 3].copy_from_slice(&line[y * 3..y * 3 + 3]);
        }
    }
}
