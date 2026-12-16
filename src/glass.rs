//! Fundo de vidro, recortado num retângulo de cantos arredondados (raio 0 na topbar). Quatro
//! jeitos de preencher, escolhidos por [`mode`]: o desfoque do DWM, o plano de fundo desfocado
//! uma vez (still.rs), a foto da tela ao vivo (opção) e uma cor sólida (modo jogo).

use std::cell::{Cell, RefCell};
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
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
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

/// Com o que o vidro está preenchido.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Desfoque do Windows, ao vivo (precisa dos efeitos de transparência).
    Dwm,
    /// Plano de fundo desfocado uma vez (still.rs).
    Still,
    /// Foto da tela por cima das janelas (opção "Desfoque próprio").
    Live,
    /// Cor lisa, sem desfoque nenhum (modo jogo).
    Solid,
}

/// Qual modo vale agora. Sem a transparência do Windows (ou no modo leve) o vidro é o parado:
/// a foto ao vivo pesa e tira o dock das transmissões, então só com o usuário pedindo.
pub fn mode() -> Mode {
    choose(
        crate::gamemode::cuts().solid,
        crate::config::own_blur() == Some(true),
        !windows_transparency() || crate::config::light_anim(),
    )
}

fn choose(game: bool, live: bool, still: bool) -> Mode {
    if game {
        Mode::Solid
    } else if live {
        Mode::Live
    } else if still {
        Mode::Still
    } else {
        Mode::Dwm
    }
}

/// Imagem enviada pelo app (foto ao vivo ou plano de fundo parado).
#[derive(Default)]
struct Image {
    surface: Option<CompositionDrawingSurface>,
    dims: (i32, i32),
    brush: Option<CompositionSurfaceBrush>,
}

#[derive(Default)]
struct Own {
    graphics: Option<CompositionGraphicsDevice>,
    live: Image,
    still: Image,
    /// Número da foto parada já enviada (still.rs).
    still_made: u64,
    /// Modo do pincel posto no visual.
    shown: Option<Mode>,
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
    /// Vidro sem desfoque visível (a topbar): nunca fotografa nem envia imagem.
    idle: Cell<bool>,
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

            Ok(Self {
                hwnd,
                _target: target,
                compositor,
                visual,
                shape,
                own: RefCell::new(Own::default()),
                idle: Cell::new(false),
            })
        }
    }

    /// Arredondamento dos cantos (o modo barra de tarefas usa 0).
    pub fn set_radius(&self, radius: f32) {
        let _ = self.shape.SetCornerRadius(Vector2 { X: radius, Y: radius });
    }

    pub fn resize(&self, w: f32, h: f32) {
        let _ = self.shape.SetSize(Vector2 { X: w, Y: h });
    }

    /// Este vidro nunca aparece desfocado (fica com opacidade 0): não gasta foto nem imagem.
    pub fn set_idle(&self) {
        self.idle.set(true);
    }

    /// O DWM guarda o que está atrás e só re-amostra quando a janela muda; quando um app
    /// fecha ou minimiza por trás, o vidro fica com a cor antiga. Um pincel novo força a releitura.
    pub fn refresh(&self) {
        self.sync(true);
    }

    /// A janela de vidro acabou de ser posta/redimensionada.
    pub fn placed(&self) {
        self.sync(false);
    }

    /// A animação do dock parou: no desfoque ao vivo, uma foto final no lugar onde ele ficou.
    pub fn settled(&self) {
        if mode() == Mode::Live && !self.idle.get() {
            self.refresh_live(true);
        } else {
            self.sync(false);
        }
    }

    /// Põe no visual o pincel do modo atual e, se for imagem, na posição certa. `resample`: o que
    /// está atrás mudou.
    fn sync(&self, resample: bool) {
        if self.idle.get() {
            return;
        }
        match mode() {
            Mode::Live => {
                let mut r = RECT::default();
                if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
                    return;
                }
                // Mesmo lugar e tamanho (e nada mudou atrás): a foto continua valendo. Mudou
                // (animação do dock): no ritmo do limite de frequência, senão cada quadro pagaria uma foto.
                let st = self.own.borrow();
                let same = st.shown == Some(Mode::Live) && st.rect == Some((r.left, r.top, r.right, r.bottom));
                drop(st);
                if resample || !same {
                    self.refresh_live(false);
                }
            }
            Mode::Still => {
                if !self.show_still() {
                    // A foto ainda não saiu (chega por WM_STILL): até lá, o vidro do Windows.
                    self.show_dwm(resample);
                }
            }
            Mode::Dwm => self.show_dwm(resample),
            Mode::Solid => self.show_solid(),
        }
    }

    fn leave_live(&self, st: &mut Own, next: Mode) {
        if st.shown == Some(Mode::Live) && next != Mode::Live {
            release_windows();
        }
        st.shown = Some(next);
    }

    fn show_dwm(&self, resample: bool) {
        let mut st = self.own.borrow_mut();
        if !resample && st.shown == Some(Mode::Dwm) {
            return;
        }
        if let Ok(brush) = self.compositor.CreateHostBackdropBrush() {
            let _ = self.visual.SetBrush(&brush);
            self.leave_live(&mut st, Mode::Dwm);
        }
    }

    fn show_solid(&self) {
        let mut st = self.own.borrow_mut();
        if st.shown == Some(Mode::Solid) {
            return;
        }
        let v = if crate::light_theme() { 243 } else { 32 };
        if let Ok(brush) = self.compositor.CreateColorBrushWithColor(windows::UI::Color { A: 255, R: v, G: v, B: v }) {
            let _ = self.visual.SetBrush(&brush);
            self.leave_live(&mut st, Mode::Solid);
        }
    }

    /// `false` = não há foto parada ainda.
    fn show_still(&self) -> bool {
        let Some(shot) = crate::still::get() else { return false };
        let mut r = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
            return false;
        }
        let mut st = self.own.borrow_mut();
        let st = &mut *st;
        let fresh = st.still_made != shot.made;
        if fresh {
            let Some(graphics) = self.graphics(&mut st.graphics) else { return false };
            if self.upload(&graphics, &mut st.still, &shot.px, shot.w, shot.h).is_none() {
                return false;
            }
            st.still_made = shot.made;
        }
        let Some(brush) = &st.still.brush else { return false };
        // A imagem fica presa à tela: mover ou redimensionar a janela só desloca o pincel.
        let _ = brush.SetStretch(CompositionStretch::None);
        let _ = brush.SetHorizontalAlignmentRatio(0.0);
        let _ = brush.SetVerticalAlignmentRatio(0.0);
        let down = crate::still::DOWN as f32;
        let _ = brush.SetScale(Vector2 { X: down, Y: down });
        let _ = brush.SetOffset(Vector2 { X: (shot.x - r.left) as f32, Y: (shot.y - r.top) as f32 });
        if fresh || st.shown != Some(Mode::Still) {
            let _ = self.visual.SetBrush(brush);
            self.leave_live(st, Mode::Still);
        }
        true
    }

    /// Tira uma foto do que está atrás da janela (sem as janelas do dock), desfoca e usa de fundo.
    /// Chamar depois de a janela de vidro já estar no lugar. `force`: sem o limite de frequência.
    fn refresh_live(&self, force: bool) {
        let mut st = self.own.borrow_mut();
        let st = &mut *st;
        if !force && st.last.is_some_and(|t| t.elapsed() < Duration::from_millis(80)) {
            return;
        }
        st.last = Some(Instant::now());
        let mut r = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
            return;
        }
        st.rect = Some((r.left, r.top, r.right, r.bottom));
        exclude_own_windows();
        let Some((px, w, h)) = capture_blur(r) else { return };
        let Some(graphics) = self.graphics(&mut st.graphics) else { return };
        let dims = st.live.dims;
        if self.upload(&graphics, &mut st.live, &px, w, h).is_none() {
            return;
        }
        if let Some(b) = &st.live.brush {
            let _ = b.SetStretch(CompositionStretch::Fill);
            if st.shown != Some(Mode::Live) || dims != (w, h) {
                let _ = self.visual.SetBrush(b);
                st.shown = Some(Mode::Live);
            }
        }
    }

    fn graphics(&self, slot: &mut Option<CompositionGraphicsDevice>) -> Option<CompositionGraphicsDevice> {
        if slot.is_none() {
            let (device, _) = d3d()?;
            *slot = Some(unsafe { self.compositor.cast::<ICompositorInterop>().ok()?.CreateGraphicsDevice(&device).ok()? });
        }
        slot.clone()
    }

    fn upload(&self, graphics: &CompositionGraphicsDevice, image: &mut Image, px: &[u8], w: i32, h: i32) -> Option<()> {
        use windows::Foundation::Size;
        use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
        use windows::Win32::Graphics::Direct3D11::{D3D11_BOX, ID3D11Texture2D};
        let (_, context) = d3d()?;
        unsafe {
            if image.surface.is_none() || image.dims != (w, h) {
                let surface = graphics
                    .CreateDrawingSurface(
                        Size { Width: w as f32, Height: h as f32 },
                        DirectXPixelFormat::B8G8R8A8UIntNormalized,
                        DirectXAlphaMode::Premultiplied,
                    )
                    .ok()?;
                image.brush = Some(self.compositor.CreateSurfaceBrushWithSurface(&surface).ok()?);
                image.surface = Some(surface);
                image.dims = (w, h);
            }
            let interop = image.surface.as_ref()?.cast::<ICompositionDrawingSurfaceInterop>().ok()?;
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
/// Por software (WARP): só copia a imagem pronta, e o dispositivo de vídeo carregaria o driver e
/// o compilador de shaders no processo (cerca de 35 MB a mais, medido numa Intel UHD).
fn d3d() -> Option<(windows::Win32::Graphics::Direct3D11::ID3D11Device, windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext)> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
    use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice};
    if let Some(d) = D3D.with_borrow(Clone::clone) {
        return Some(d);
    }
    for kind in [D3D_DRIVER_TYPE_WARP, D3D_DRIVER_TYPE_HARDWARE] {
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
    finish(&mut small, bw as usize, bh as usize);
    // Recorta a janela (sem a folga): amostra a foto reduzida, repetindo a borda se faltar.
    let (ow, oh) = ((w + DOWN - 1) / DOWN, (h + DOWN - 1) / DOWN);
    let mut out = vec![255u8; (ow * oh * 4) as usize];
    for y in 0..oh {
        let sy = (((r.top + y * DOWN + DOWN / 2) - sy0) / DOWN).clamp(0, bh - 1);
        for x in 0..ow {
            let sx = (((r.left + x * DOWN + DOWN / 2) - sx0) / DOWN).clamp(0, bw - 1);
            let from = ((sy * bw + sx) * 4) as usize;
            let to = ((y * ow + x) * 4) as usize;
            out[to..to + 3].copy_from_slice(&small[from..from + 3]);
        }
    }
    Some((out, ow, oh))
}

/// Desfoque, saturação e brilho escolhidos nas Configurações, numa imagem BGRA já reduzida.
pub fn finish(px: &mut [u8], w: usize, h: usize) {
    // Intensidade (0..100%): 1 a 7 pixels da foto reduzida por passada; 50% = 4 (padrão).
    let radius = 1 + (crate::config::glass_blur() * 0.06).round() as usize;
    for _ in 0..3 {
        box_blur(px, w, h, radius);
    }
    let sat = crate::config::glass_sat() / 100.0;
    let bright = crate::config::glass_bright() * 2.55;
    if sat == 1.0 && bright == 0.0 {
        return;
    }
    for p in px.chunks_exact_mut(4) {
        let (b, g, r) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let gray = 0.114 * b + 0.587 * g + 0.299 * r;
        let adjust = |c: f32| (gray + (c - gray) * sat + bright).clamp(0.0, 255.0) as u8;
        (p[0], p[1], p[2]) = (adjust(b), adjust(g), adjust(r));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jogo_vence_e_foto_ao_vivo_so_pedida() {
        assert_eq!(choose(true, true, true), Mode::Solid);
        assert_eq!(choose(false, true, true), Mode::Live);
        assert_eq!(choose(false, false, true), Mode::Still);
        assert_eq!(choose(false, false, false), Mode::Dwm);
    }
}
