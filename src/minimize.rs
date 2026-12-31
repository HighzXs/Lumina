//! Animação de minimizar janelas até o ícone do dock (efeitos Gênio e Escala).
//!
//! Quando o evento de minimizar chega a janela já sumiu (a captura sai preta), então a foto é
//! tirada antes, sem injetar DLL: no clique do botão "_" (gancho de mouse de baixo nível), no
//! Win+↓ (gancho de teclado) e no clique do dock que minimiza o app em foco. Só anima se o
//! minimizar daquela janela vier em até 2 s. Nesse intervalo a animação nativa fica desligada
//! (sem gravar no perfil); o valor original fica em disco para o vigia restaurar se o dock morrer.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_BUTTON_BOUNDS, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC, HGDIOBJ, RDW_ALLCHILDREN, RDW_FRAME,
    RDW_INVALIDATE, RedrawWindow, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_DOWN, VK_LWIN, VK_RWIN};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

const WM_CAPTURE: u32 = WM_APP + 1;
/// Quadro da animação de interface (painéis e menus do próprio dock), postado por uma thread no
/// ritmo da tela: anda até dentro do laço modal de um menu.
/// Para a janela do dock: a animação de interface `wParam` acabou (mostrar o painel de verdade).
const WM_UI_DONE: u32 = WM_APP + 2;
/// Para a thread da animação: animação de interface nova (`wParam` = número dela).
const WM_UI_JOB: u32 = WM_APP + 5;
/// Para a thread da animação: animação nova (`lParam` = `Box<SendJob>`).
const WM_ANIM_JOB: u32 = WM_APP + 3;
/// Para a janela do dock: uma animação acabou.
const WM_ANIM_DONE: u32 = WM_APP + 4;
/// Para a janela do dock: o botão "_" foi solto (`wParam` = janela); a foto já pode cobrir a janela.
const WM_COVER: u32 = WM_APP + 6;
/// Janela e thread da animação de janelas (minimizar/abrir): desenha longe das mensagens do
/// dock, que no abrir de um app chegam aos montes (antes custavam 10–40 ms por quadro).
static ANIM_LAYER: AtomicIsize = AtomicIsize::new(0);
static ANIM_THREAD: AtomicU32 = AtomicU32::new(0);
/// Animações entregues à thread e ainda não terminadas.
static JOBS: AtomicU32 = AtomicU32::new(0);
/// Clique recente (ms) faz a janela nova nascer do ponto do clique.
const CLICK_MS: u64 = 6000;
const TIMER_PENDING: usize = 1;
/// Prazo para o minimizar acontecer depois da foto (ms).
const PENDING_MS: u32 = 2000;
/// Prazo da foto por cima da janela depois de soltar o botão (ms): passou, a janela não minimizou.
const COVER_MS: u32 = 350;
const TIMER_COVER: usize = 3;
/// Janela cujo botão "_" (certeza, não palpite) está apertado.
static PRESSED: AtomicIsize = AtomicIsize::new(0);
/// Duração da animação (segundos).
const DURATION: f32 = 0.5;
/// Momento do primeiro quadro da animação (um quadro de 60 Hz, em segundos).
const FIRST: f32 = 0.0167;

/// Janela da animação (HWND como número).
static OVERLAY: AtomicIsize = AtomicIsize::new(0);
/// Thread dos ganchos de baixo nível: 0 = desligados, u32::MAX = subindo.
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
/// Janela da animação de interface e a thread que posta os quadros dela.
static UI_LAYER: AtomicIsize = AtomicIsize::new(0);
/// Número da animação de interface atual (a que vale quando o "acabou" chega).
static UI_GEN: AtomicU32 = AtomicU32::new(0);
/// Último clique do botão esquerdo: ponto, quando (GetTickCount64) e se foi no dock.
static CLICK_X: AtomicI32 = AtomicI32::new(0);
static CLICK_Y: AtomicI32 = AtomicI32::new(0);
static CLICK_AT: AtomicU64 = AtomicU64::new(0);
static CLICK_DOCK: AtomicBool = AtomicBool::new(false);

/// Foto da janela (BGRA em u32, alfa pré-multiplicado) no retângulo visível dela.
struct Shot {
    hwnd: HWND,
    w: usize,
    h: usize,
    px: Vec<u32>,
    rect: RECT,
}

/// Esperando o minimizar: a foto, ou já a animação pronta (quadro 0 enviado, janela escondida).
enum Pending {
    Shot(Shot),
    Ready(Job),
}

impl Pending {
    fn hwnd(&self) -> HWND {
        match self {
            Pending::Shot(s) => s.hwnd,
            Pending::Ready(j) => j.hwnd(),
        }
    }

    /// Mostra a foto onde a janela está (primeiro quadro do minimizar, já na tela).
    unsafe fn flash(&self) {
        let (rect, w, h, px) = match self {
            Pending::Shot(s) => (s.rect, s.w, s.h, &s.px),
            Pending::Ready(Job::Classic(a)) => (a.shot.rect, a.shot.w, a.shot.h, &a.shot.px),
            Pending::Ready(Job::Morph(m)) => {
                let Some(img) = &m.shot else { return };
                let [l, t, r, b] = m.win.map(|v| v.round() as i32);
                (RECT { left: l, top: t, right: r, bottom: b }, img.w, img.h, &img.px)
            }
        };
        unsafe { flash(rect, w, h, px) };
    }
}

struct Anim {
    shot: Shot,
    /// Quadrado do ícone no dock, em coordenadas da tela.
    target: RECT,
    genie: bool,
    start: Instant,
    /// Já desenhou o primeiro quadro (o relógio começa nele).
    running: bool,
    /// Canto da janela da animação e o quadro (DIB) do tamanho dela.
    origin: POINT,
    w: usize,
    h: usize,
    dc: HDC,
    dib: HBITMAP,
    bits: *mut u32,
}

impl Drop for Anim {
    fn drop(&mut self) {
        unsafe { free_dib(self.dc, self.dib) };
    }
}

thread_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
    static STARTING: Cell<bool> = const { Cell::new(false) };
    /// Animação de interface (painéis, menus) e o que fazer quando ela acabar.
    static UI_DONE: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    /// Menu do dock aberto: foto e lugar dele, para voltar ao ponto de onde saiu ao fechar.
    static MENU: RefCell<Option<MenuShot>> = const { RefCell::new(None) };
    /// Menus abertos (submenus contam): só o primeiro anima.
    static MENU_DEPTH: Cell<u32> = const { Cell::new(0) };
    /// Janela minimizada já deixada transparente pelo dock antes de restaurar (sem piscar):
    /// a janela e o estilo original.
    static PREHIDDEN: Cell<Option<(isize, isize)>> = const { Cell::new(None) };
    /// Fotos das últimas janelas minimizadas: ao voltar, o bloco já sai com a foto.
    static SHOTS: RefCell<Vec<(isize, Arc<Mutex<Kept>>)>> = const { RefCell::new(Vec::new()) };
}

/// Fotos guardadas de janelas minimizadas (cada uma ~8 MB em 1080p, antes de compactar).
const MAX_SHOTS: usize = 2;
/// Prazo para a janela restaurada pelo dock aparecer (ms); passou, volta ao normal.
const PREHIDE_MS: u32 = 1500;
const TIMER_PREHIDE: usize = 2;

struct MenuShot {
    rect: RECT,
    icon: RECT,
    img: Img,
    radius: f32,
}

/// Janela da animação (a barra do topo ignora os eventos dela).
pub fn overlay() -> HWND {
    HWND(OVERLAY.load(Ordering::Relaxed) as *mut c_void)
}

/// Cria a janela da animação e liga os ganchos (chamado uma vez, na thread do dock).
pub fn init() {
    restore_native();
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let class = w!("LuminaMinimize");
        let wc = WNDCLASSW { lpfnWndProc: Some(overlay_proc), hInstance: module.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let Ok(h) = CreateWindowExW(ex, class, class, WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None) else {
            return;
        };
        OVERLAY.store(h.0 as isize, Ordering::Relaxed);
        let (ready, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || anim_thread(ready));
        let _ = wait.recv_timeout(std::time::Duration::from_secs(2));
        // Menus do próprio dock: saem do ponto do clique e voltam para ele (efeito Bloco).
        // No próprio processo dá para receber na hora (sem DLL): o menu some antes de a tela
        // mostrar o primeiro quadro dele. Sem isso, o aviso chega um instante depois.
        let pid = windows::Win32::System::Threading::GetCurrentProcessId();
        let (a, b) = (EVENT_SYSTEM_MENUPOPUPSTART, EVENT_SYSTEM_MENUPOPUPEND);
        if SetWinEventHook(a, b, Some(module.into()), Some(on_menu), pid, 0, WINEVENT_INCONTEXT).is_invalid() {
            let _ = SetWinEventHook(a, b, None, Some(on_menu), pid, 0, WINEVENT_OUTOFCONTEXT);
        }
    }
    config_changed();
}

/// Animação ligada nas Configurações e não cortada pelo modo jogo.
fn on() -> bool {
    crate::animcfg::enabled() && !crate::gamemode::cuts().anim
}

thread_local! {
    static WINDOW_HOOKS: std::cell::RefCell<Vec<HWINEVENTHOOK>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Ganchos de minimizar, abrir e foco (o de foco fotografa janelas: sai no jogo).
fn window_hooks(on: bool) {
    WINDOW_HOOKS.with_borrow_mut(|hooks| unsafe {
        if !on {
            for h in hooks.drain(..) {
                let _ = windows::Win32::UI::Accessibility::UnhookWinEvent(h);
            }
            return;
        }
        if !hooks.is_empty() {
            return;
        }
        hooks.push(SetWinEventHook(
            EVENT_SYSTEM_MINIMIZESTART,
            EVENT_SYSTEM_MINIMIZESTART,
            None,
            Some(on_minimize),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        ));
        // Janela nova aparecendo ou voltando do minimizado: animação de abrir (efeito Bloco).
        for ev in [EVENT_OBJECT_SHOW, EVENT_SYSTEM_MINIMIZEEND] {
            hooks.push(SetWinEventHook(ev, ev, None, Some(on_show), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS));
        }
        // Janela em foco: foto de reserva para minimizar sem ter visto o clique no "_".
        hooks.push(SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        ));
    });
}

/// Saída do dock: desliga os ganchos e devolve a animação nativa.
pub fn shutdown() {
    stop_hooks();
    // A thread da animação devolve a janela que estiver escondida antes de sair.
    let tid = ANIM_THREAD.load(Ordering::Acquire);
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        let t0 = Instant::now();
        while ANIM_THREAD.load(Ordering::Acquire) != 0 && t0.elapsed().as_millis() < 500 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    restore_native();
}

/// Chamado pela tela de Configurações quando `animcfg` muda (liga/desliga ganchos etc.).
pub fn config_changed() {
    // Bloco: a animação nativa de minimizar/restaurar fica desligada enquanto o dock roda
    // (senão as duas aparecem juntas); volta na saída ou se o vigia vir o dock morrer.
    if native_off() {
        disable_native();
    } else {
        restore_if_idle();
    }
    window_hooks(!crate::gamemode::cuts().anim);
    if !on() || !block_on() {
        release_parked();
    }
    if !on() {
        stop_hooks();
    } else if HOOK_THREAD.compare_exchange(0, u32::MAX, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        std::thread::spawn(hook_thread);
    }
}

fn stop_hooks() {
    let tid = HOOK_THREAD.swap(0, Ordering::AcqRel);
    if tid != 0 && tid != u32::MAX {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

/// Animação em andamento: o dock fica visível e o laço principal desenha um quadro por vez.
pub fn busy() -> bool {
    STARTING.get() || JOBS.load(Ordering::Acquire) > 0
}

/// Ganchos numa thread só deles: respondem na hora mesmo com o dock ocupado desenhando.
fn hook_thread() {
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE); // cria a fila antes de publicar o id
        if HOOK_THREAD.compare_exchange(u32::MAX, GetCurrentThreadId(), Ordering::AcqRel, Ordering::Acquire).is_err() {
            return; // desligado enquanto subia
        }
        let module = GetModuleHandleW(None).ok().map(Into::into);
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
        let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_proc), module, 0);
        let back = SetWinEventHook(EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZEEND, None, Some(on_back), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
        let _ = windows::Win32::UI::Accessibility::UnhookWinEvent(back);
        for h in [mouse, keys].into_iter().flatten() {
            let _ = UnhookWindowsHookEx(h);
        }
    }
}

/// Botão esquerdo apertado sobre o "_" de uma janela: pede a foto (o minimizar só vem ao soltar).
unsafe extern "system" fn mouse_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32 && wp.0 as u32 == WM_LBUTTONUP {
            // O gancho roda antes de o app receber o clique: a foto cobre a janela antes de ela sumir.
            let win = PRESSED.swap(0, Ordering::Relaxed);
            if win != 0 {
                let pt = (*(lp.0 as *const MSLLHOOKSTRUCT)).pt;
                let root = HWND(win as *mut c_void);
                if on_min_button(root, pt) == Some(true) {
                    let _ = PostMessageW(Some(overlay()), WM_COVER, WPARAM(win as usize), LPARAM(0));
                }
            }
        }
        if code == HC_ACTION as i32 && wp.0 as u32 == WM_LBUTTONDOWN {
            PRESSED.store(0, Ordering::Relaxed);
            // Só o último clique ensina onde fica o botão.
            if let Ok(mut c) = LAST_SPOT.lock() {
                *c = None;
            }
            let pt = (*(lp.0 as *const MSLLHOOKSTRUCT)).pt;
            let root = GetAncestor(WindowFromPoint(pt), GA_ROOT);
            // Onde foi o clique: a janela que abrir logo depois nasce dali.
            let mut class = [0u16; 16];
            let n = GetClassNameW(root, &mut class) as usize;
            CLICK_DOCK.store(String::from_utf16_lossy(&class[..n]) == "Lumina", Ordering::Relaxed);
            CLICK_X.store(pt.x, Ordering::Relaxed);
            CLICK_Y.store(pt.y, Ordering::Relaxed);
            CLICK_AT.store(windows::Win32::System::SystemInformation::GetTickCount64(), Ordering::Relaxed);
            if !root.is_invalid()
                && let Some(sure) = on_min_button(root, pt)
            {
                if sure {
                    PRESSED.store(root.0 as isize, Ordering::Relaxed);
                }
                let _ = PostMessageW(Some(overlay()), WM_CAPTURE, WPARAM(root.0 as usize), LPARAM(0));
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

/// O ponto está no botão "_"? `Some(true)`: com certeza. `Some(false)`: talvez, porque a janela desenha
/// os próprios botões (Discord, Spotify) e não diz qual é qual: vale fotografar, não cobrir.
unsafe fn on_min_button(root: HWND, pt: POINT) -> Option<bool> {
    unsafe {
        let lparam = LPARAM((pt.x as u16 as isize) | ((pt.y as u16 as isize) << 16));
        let mut hit = 0usize;
        if SendMessageTimeoutW(root, WM_NCHITTEST, WPARAM(0), lparam, SMTO_ABORTIFHUNG, 30, Some(&mut hit)).0 == 0 {
            return None;
        }
        // Explorador do Windows 11 (barra com abas numa janela-filha) responde HTCLIENT em cima do
        // "_": a posição dos botões do DWM decide.
        let inside = hit == HTCAPTION as usize || hit == HTCLIENT as usize;
        if hit == HTMINBUTTON as usize || (inside && on_dwm_min_button(root, pt)) {
            return Some(true);
        }
        let mut r = RECT::default();
        let boxed = GetWindowLongW(root, GWL_STYLE) as u32 & WS_MINIMIZEBOX.0 != 0;
        let scale = GetDpiForWindow(root) as f32 / 96.0;
        // Só HTCLIENT: na área de arrastar (HTCAPTION) não há botão do app.
        if hit != HTCLIENT as usize || !boxed || GetWindowRect(root, &mut r).is_err() || !own_buttons(r, pt, scale) {
            return None;
        }
        let spot = (((r.right - pt.x) as f32 / scale) as i32, ((pt.y - r.top) as f32 / scale) as i32);
        let mut pid = 0;
        GetWindowThreadProcessId(root, Some(&mut pid));
        let app = crate::apps::process_path(pid).to_lowercase();
        let known = learned(|l| l.get(&app).is_some_and(|k| same_button(*k, spot)));
        if let Ok(mut c) = LAST_SPOT.lock() {
            *c = Some((root.0 as isize, app, spot));
        }
        Some(known)
    }
}

/// Último clique na área dos botões de um app que desenha os próprios: janela, app e lugar (distância
/// da direita e do topo da janela, em pixels a 100%).
static LAST_SPOT: Mutex<Option<(isize, String, (i32, i32))>> = Mutex::new(None);
/// Onde fica o "_" de cada app desses, aprendido quando um clique ali minimizou a janela.
static LEARNED: Mutex<Option<std::collections::HashMap<String, (i32, i32)>>> = Mutex::new(None);

fn learned_file() -> std::path::PathBuf {
    crate::apps::config_path().with_file_name("min_buttons.txt")
}

fn learned<R>(f: impl FnOnce(&mut std::collections::HashMap<String, (i32, i32)>) -> R) -> R {
    let mut l = LEARNED.lock().unwrap_or_else(|e| e.into_inner());
    f(l.get_or_insert_with(|| read_learned(&std::fs::read_to_string(learned_file()).unwrap_or_default())))
}

/// Uma linha por app: `caminho.exe=direita,topo`.
fn read_learned(text: &str) -> std::collections::HashMap<String, (i32, i32)> {
    text.lines()
        .filter_map(|l| {
            let (app, at) = l.rsplit_once('=')?;
            let (x, y) = at.split_once(',')?;
            Some((app.to_string(), (x.trim().parse().ok()?, y.trim().parse().ok()?)))
        })
        .collect()
}

/// O mesmo botão? Eles têm de 28 a 46 pixels de largura.
fn same_button(a: (i32, i32), b: (i32, i32)) -> bool {
    a.0.abs_diff(b.0) <= 14 && a.1.abs_diff(b.1) <= 20
}

/// O último clique em botão próprio minimizou `hwnd` (`yes`) ou a foto cobriu à toa: guarda ou esquece.
fn learn(hwnd: HWND, yes: bool) {
    let Some((_, app, spot)) = LAST_SPOT.lock().ok().and_then(|mut c| c.take()).filter(|c| c.0 == hwnd.0 as isize && !c.1.is_empty()) else { return };
    let text = learned(|l| {
        if yes {
            if l.get(&app).is_some_and(|k| same_button(*k, spot)) {
                return None;
            }
            l.insert(app, spot);
        } else {
            l.remove(&app)?;
        }
        Some(l.iter().map(|(a, (x, y))| format!("{a}={x},{y}\n")).collect::<String>())
    });
    if let Some(t) = text {
        let _ = std::fs::write(learned_file(), t);
    }
}

/// Canto de cima à direita, onde ficam os botões desenhados pelo próprio app.
fn own_buttons(r: RECT, pt: POINT, scale: f32) -> bool {
    let (dx, dy) = ((r.right - pt.x) as f32 / scale, (pt.y - r.top) as f32 / scale);
    // Fora o "X", que é o mais à direita.
    (32.0..150.0).contains(&dx) && (0.0..42.0).contains(&dy)
}

/// Moldura padrão desenhada pelo DWM: o WM_NCHITTEST mandado de fora às vezes responde
/// HTCAPTION (ou HTCLIENT, no Explorador) em cima do "_". Confere pelo primeiro terço da área
/// dos botões (_ □ X). Um falso positivo só tira uma foto à toa: sem minimizar em 2 s, nada anima.
unsafe fn on_dwm_min_button(hwnd: HWND, pt: POINT) -> bool {
    unsafe {
        if GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_MINIMIZEBOX.0 == 0 {
            return false;
        }
        let (mut wr, mut b) = (RECT::default(), RECT::default());
        let size = size_of::<RECT>() as u32;
        if GetWindowRect(hwnd, &mut wr).is_err()
            || DwmGetWindowAttribute(hwnd, DWMWA_CAPTION_BUTTON_BOUNDS, &mut b as *mut _ as *mut c_void, size).is_err()
        {
            return false;
        }
        let (x, y) = (pt.x - wr.left, pt.y - wr.top);
        b.right > b.left && x >= b.left && x < b.left + (b.right - b.left) / 3 && y >= b.top && y < b.bottom
    }
}

/// Win+↓ na janela em foco (maximizada, o Win+↓ só restaura: nada a fazer).
unsafe extern "system" fn key_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if code == HC_ACTION as i32 && down && (*(lp.0 as *const KBDLLHOOKSTRUCT)).vkCode == VK_DOWN.0 as u32 {
            let win = |k: u16| GetAsyncKeyState(k as i32) as u16 & 0x8000 != 0;
            let fg = GetForegroundWindow();
            if (win(VK_LWIN.0) || win(VK_RWIN.0)) && !fg.is_invalid() && !IsZoomed(fg).as_bool() {
                let _ = PostMessageW(Some(overlay()), WM_CAPTURE, WPARAM(fg.0 as usize), LPARAM(0));
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CAPTURE => capture(HWND(wp.0 as *mut c_void)),
            WM_ANIM_DONE => {
                park_minimized();
                restore_if_idle();
            }
            WM_COVER => cover(HWND(wp.0 as *mut c_void)),
            WM_TIMER if wp.0 == TIMER_COVER => {
                // Não minimizou (o app cancelou ou demora): a janela de verdade volta a aparecer.
                let _ = KillTimer(Some(hwnd), TIMER_COVER);
                let _ = ShowWindow(hwnd, SW_HIDE);
                if let Some(h) = PENDING.with(|p| p.borrow().as_ref().map(|p| p.hwnd())) {
                    learn(h, false);
                }
            }
            WM_TIMER if wp.0 == TIMER_PREHIDE => {
                let _ = KillTimer(Some(hwnd), TIMER_PREHIDE);
                if let Some((h, ex)) = PREHIDDEN.take() {
                    unhide(HWND(h as *mut c_void), ex);
                }
            }
            WM_UI_DONE => {
                // O painel de verdade aparece antes de a foto sumir (sem quadro vazio no meio).
                if wp.0 as u32 == UI_GEN.load(Ordering::Acquire) {
                    ui_finish();
                    let _ = ShowWindowAsync(ui_layer(), SW_HIDE);
                }
            }
            WM_TIMER if wp.0 == TIMER_PENDING => {
                // O minimizar não veio (soltou fora do botão, Win+↓ só restaurou...).
                let _ = KillTimer(Some(hwnd), TIMER_PENDING);
                PENDING.with(|p| p.borrow_mut().take());
                restore_if_idle();
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}

/// Fotografa `hwnd` antes de minimizar e desliga a animação nativa até o minimizar vir.
pub fn capture(hwnd: HWND) {
    if !on() || overlay().is_invalid() {
        return;
    }
    unsafe {
        if IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        let Some(shot) = snapshot(hwnd) else { return };
        disable_native();
        // Pré-aquece já no aperto: quadro e janela da animação prontos, o primeiro quadro sai na hora.
        // (Sem forçar o dock a aparecer: isso só quando o minimizar vier de fato.)
        // Com outra animação na tela a janela está ocupada: aí monta só no início.
        let target = if busy() { None } else { crate::minimize_target(hwnd) };
        let pending = match target {
            Some(target) => build(shot, target).map(Pending::Ready),
            None => Some(Pending::Shot(shot)),
        };
        PENDING.with(|p| *p.borrow_mut() = pending);
        SetTimer(Some(overlay()), TIMER_PENDING, PENDING_MS, None);
    }
}

/// [`cover`] e espera a foto chegar à tela: para quem vai minimizar a janela logo em seguida. Sem a
/// espera, a janela some no mesmo quadro e a foto só entra no próximo.
pub fn cover_now(hwnd: HWND) {
    cover(hwnd);
    if unsafe { IsWindowVisible(overlay()) }.as_bool() {
        let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
    }
}

/// Põe a foto pronta por cima da janela, que ainda está lá: quando ela sumir, nada muda na tela.
fn cover(hwnd: HWND) {
    if !on() || !block_on() || busy() || unsafe { IsIconic(hwnd) }.as_bool() {
        return;
    }
    PENDING.with(|p| {
        if let Some(p) = p.borrow().as_ref().filter(|p| p.hwnd() == hwnd) {
            unsafe {
                p.flash();
                SetTimer(Some(overlay()), TIMER_COVER, COVER_MS, None);
            }
        }
    });
}

/// PrintWindow com PW_RENDERFULLCONTENT (funciona com Chrome/GPU), recortado sem a borda invisível.
unsafe fn snapshot(hwnd: HWND) -> Option<Shot> {
    unsafe { snapshot_with(hwnd, 2) }
}

/// [`snapshot`] com as opções do PrintWindow (0 = só GDI: menus que acabaram de aparecer).
unsafe fn snapshot_with(hwnd: HWND, flags: u32) -> Option<Shot> {
    unsafe {
        let mut wr = RECT::default();
        GetWindowRect(hwnd, &mut wr).ok()?;
        let mut fr = wr;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut _ as *mut c_void, size_of::<RECT>() as u32);
        // Visível = interseção dos dois (o retângulo do DWM nunca passa do da janela, mas por via das dúvidas).
        let r = RECT { left: fr.left.max(wr.left), top: fr.top.max(wr.top), right: fr.right.min(wr.right), bottom: fr.bottom.min(wr.bottom) };
        let (ww, wh) = ((wr.right - wr.left) as usize, (wr.bottom - wr.top) as usize);
        let (w, h) = ((r.right - r.left).max(0) as usize, (r.bottom - r.top).max(0) as usize);
        if w == 0 || h == 0 {
            return None;
        }
        let (dc, dib, bits) = new_dib(ww, wh)?;
        let ok = PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(flags)).as_bool();
        let src = std::slice::from_raw_parts(bits, ww * wh);
        let (ox, oy) = ((r.left - wr.left) as usize, (r.top - wr.top) as usize);
        let mut px = Vec::with_capacity(w * h);
        for y in oy..oy + h {
            // O PrintWindow não preenche o alfa: opaco (os cantos arredondados vêm depois).
            px.extend(src[y * ww + ox..][..w].iter().map(|&c| c | 0xFF00_0000));
        }
        free_dib(dc, dib);
        if !ok {
            return None;
        }
        if !IsZoomed(hwnd).as_bool() {
            round_corners(&mut px, w, h, 8.0 * GetDpiForWindow(hwnd) as f32 / 96.0);
        }
        Some(Shot { hwnd, w, h, px, rect: r })
    }
}

fn round_corners(px: &mut [u32], w: usize, h: usize, r: f32) {
    let n = (r.ceil() as usize).min(w / 2).min(h / 2);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (r - x as f32 - 0.5, r - y as f32 - 0.5);
            let cov = (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            if cov >= 1.0 {
                continue;
            }
            for (cx, cy) in [(x, y), (w - 1 - x, y), (x, h - 1 - y), (w - 1 - x, h - 1 - y)] {
                let c = &mut px[cy * w + cx];
                *c = mul(*c, (cov * 256.0) as u32);
            }
        }
    }
}

unsafe fn new_dib(w: usize, h: usize) -> Option<(HDC, HBITMAP, *mut u32)> {
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let dc = CreateCompatibleDC(None);
        SelectObject(dc, HGDIOBJ(dib.0));
        Some((dc, dib, bits as *mut u32))
    }
}

unsafe fn free_dib(dc: HDC, dib: HBITMAP) {
    unsafe {
        let _ = DeleteDC(dc);
        let _ = DeleteObject(HGDIOBJ(dib.0));
    }
}

/// O minimizar começou: se for a janela fotografada, anima.
unsafe extern "system" fn on_minimize(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, at: u32) {
    let pending = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        if p.as_ref().is_some_and(|s| s.hwnd() == hwnd) { p.take() } else { None }
    });
    let pending = match pending {
        Some(p) => {
            unsafe {
                let _ = KillTimer(Some(overlay()), TIMER_PENDING);
            }
            learn(hwnd, true);
            p
        }
        // Sem foto do clique (botão "_" de app com barra própria, atalho...): usa a foto de
        // quando a janela ganhou o foco.
        None if block_on() => {
            let cached = CACHE.lock().ok().and_then(|mut c| if c.as_ref().is_some_and(|c| c.hwnd == hwnd.0 as isize) { c.take() } else { None });
            let Some((rect, img)) = cached.and_then(|c| Some((c.rect, c.img.open()?))) else {
                // Sem foto não há animação de sair, mas a volta ainda pode ser animada.
                TO_PARK.set(hwnd.0 as isize);
                park_minimized();
                return;
            };
            Pending::Shot(Shot { hwnd, w: img.w, h: img.h, px: img.px, rect })
        }
        None => return,
    };
    // Quanto o aviso demorou a chegar: nesse tempo a janela já sumiu e, sem a foto por cima, nada aparece.
    let late = unsafe { windows::Win32::System::SystemInformation::GetTickCount() }.wrapping_sub(at);
    let covered = unsafe { IsWindowVisible(overlay()) }.as_bool();
    let t0 = Instant::now();
    start(pending, covered);
    TO_PARK.set(hwnd.0 as isize);
    park_minimized();
    crate::log::line(&format!("minimizar: aviso em {late} ms, preparo em {:.0} ms{}", t0.elapsed().as_secs_f32() * 1000.0, if covered { ", foto já cobria a janela" } else { "" }));
}

fn start(pending: Pending, covered: bool) {
    unsafe {
        let _ = KillTimer(Some(overlay()), TIMER_COVER);
        // A janela já sumiu: a foto vai para a tela antes de calcular o destino (o dock escondido
        // reaparece nessa hora, e isso leva tempo), para não haver um vão em que nada aparece.
        if !covered && !busy() && block_on() {
            pending.flash();
        }
    }
    // Com `busy()` já verdadeiro o dock aparece (se estiver escondido) ao calcular o destino.
    STARTING.set(true);
    let target = crate::minimize_target(pending.hwnd());
    STARTING.set(false);
    let anim = match pending {
        Pending::Ready(a) => Some(a),
        Pending::Shot(s) => build(s, target.unwrap_or_else(fallback_target)),
    };
    let Some(anim) = anim else {
        unsafe {
            let _ = ShowWindow(overlay(), SW_HIDE);
        }
        restore_if_idle();
        return;
    };
    send_job(anim);
}

unsafe fn flash(rect: RECT, w: usize, h: usize, px: &[u32]) {
    if px.len() != w * h {
        return;
    }
    unsafe {
        let Some((dc, dib, bits)) = new_dib(w, h) else { return };
        std::slice::from_raw_parts_mut(bits, w * h).copy_from_slice(px);
        let size = SIZE { cx: w as i32, cy: h as i32 };
        let pos = POINT { x: rect.left, y: rect.top };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let _ = UpdateLayeredWindow(overlay(), None, Some(&pos), Some(&size), Some(dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
        let _ = SetWindowPos(overlay(), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        free_dib(dc, dib);
    }
}

/// Sem dock acessível: um ícone de 48 px no meio, embaixo.
fn fallback_target() -> RECT {
    let (sw, sh) = crate::taskbar::screen_size();
    RECT { left: sw / 2 - 24, top: sh - 60, right: sw / 2 + 24, bottom: sh - 12 }
}

/// Monta a animação e já manda o quadro 0 para a janela (ainda escondida).
fn build(shot: Shot, target: RECT) -> Option<Job> {
    if crate::animcfg::effect() == crate::animcfg::Effect::Block {
        let radius = if unsafe { IsZoomed(shot.hwnd) }.as_bool() { 0.0 } else { 8.0 * unsafe { GetDpiForWindow(shot.hwnd) } as f32 / 96.0 };
        let (hwnd, rect) = (shot.hwnd, shot.rect);
        remember(hwnd, Img { w: shot.w, h: shot.h, px: shot.px.clone() });
        let img = Img { w: shot.w, h: shot.h, px: shot.px };
        let mut m = Morph::new(hwnd, false, rect, target, Some(img), radius)?;
        // Foto em 1/2 e 1/4 já aqui (antes, no 1º quadro: ele levava 20–50 ms).
        m.make_mips();
        m.draw(0.0, 1.0);
        return Some(Job::Morph(m));
    }
    let r = shot.rect;
    let origin = POINT { x: r.left.min(target.left), y: r.top.min(target.top) };
    let w = (r.right.max(target.right) - origin.x) as usize;
    let h = (r.bottom.max(target.bottom) - origin.y) as usize;
    let (dc, dib, bits) = unsafe { new_dib(w, h) }?;
    let genie = crate::animcfg::effect() == crate::animcfg::Effect::Genie;
    let anim = Anim { shot, target, genie, start: Instant::now(), running: false, origin, w, h, dc, dib, bits };
    anim.render(0.0);
    Some(Job::Classic(anim))
}

/// Ease-in-out quíntica (smootherstep): começa e termina sem tranco.
fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Pixel pré-multiplicado vezes `f` (0..=256), dois canais por vez.
fn mul(c: u32, f: u32) -> u32 {
    (((c & 0x00FF_00FF) * f >> 8) & 0x00FF_00FF) | (((c >> 8) & 0x00FF_00FF) * f & 0xFF00_FF00)
}

/// Mistura de dois pixels, `f` (0..=256) de `b`.
fn mix(a: u32, b: u32, f: u32) -> u32 {
    mul(a, 256 - f).wrapping_add(mul(b, f))
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

impl Anim {
    /// Retângulos da janela e do ícone no quadro, para o desenho (que roda em várias threads).
    fn geo(&self) -> Geo {
        let f = |v: i32, o: i32| (v - o) as f32;
        let (r, g, o) = (&self.shot.rect, &self.target, self.origin);
        Geo {
            win: [f(r.left, o.x), f(r.top, o.y), f(r.right, o.x), f(r.bottom, o.y)],
            icon: [f(g.left, o.x), f(g.top, o.y), f(g.right, o.x), f(g.bottom, o.y)],
            genie: self.genie,
        }
    }

    /// Desenha o quadro `t` (0..1) no buffer. Janela grande: as linhas se dividem entre threads
    /// (intercaladas, porque as de baixo dão mais trabalho no começo do gênio).
    fn render(&self, t: f32) {
        let (w, h) = (self.w, self.h);
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, w * h) };
        let (geo, px, sw, sh) = (self.geo(), &self.shot.px[..], self.shot.w, self.shot.h);
        par_rows(dst, w, 0, h, w * h >= 300_000, &|y, out| geo.draw_row(t, y, out, px, sw, sh));
    }
}

#[derive(Clone, Copy)]
struct Geo {
    win: [f32; 4],
    icon: [f32; 4],
    genie: bool,
}

impl Geo {
    /// Linha `y` do quadro (centro do pixel): (linha da foto 0..1, borda esquerda, borda direita,
    /// opacidade da linha 0..1, já com a cobertura vertical nas pontas).
    fn row(&self, t: f32, y: f32) -> Option<(f32, f32, f32, f32)> {
        let [wl, wt, wr, wb] = self.win;
        let [il, it, ir, ib] = self.icon;
        // Cobertura da linha entre `top` e `bot` (sem degrau no topo e na base).
        let cover = |top: f32, bot: f32| ((y + 0.5).min(bot) - (y - 0.5).max(top)).clamp(0.0, 1.0);
        if !self.genie {
            // Escala: encolhe (ease-out cúbica) até um pouco menor que o ícone, como se entrasse
            // nele, e some na segunda metade.
            let s = 0.7 * ((ir - il) / (wr - wl)).min((ib - it) / (wb - wt));
            let (cx, cy) = ((il + ir) / 2.0, (it + ib) / 2.0);
            let (hw, hh) = ((wr - wl) * s / 2.0, (wb - wt) * s / 2.0);
            let e = 1.0 - (1.0 - t).powi(3);
            let (top, bot) = (lerp(wt, cy - hh, e), lerp(wb, cy + hh, e));
            let c = cover(top, bot);
            if c <= 0.0 {
                return None;
            }
            let alpha = 1.0 - smooth((t - 0.4) / 0.6);
            return Some(((y - top) / (bot - top), lerp(wl, cx - hw, e), lerp(wr, cx + hw, e), alpha * c));
        }
        // Gênio: a imagem desce por um funil fixo na tela (curva suave da janela até o ícone)
        // e se espreme dentro do ícone.
        let b = smooth((t - 0.2) / 0.8);
        let (top, bot) = (lerp(wt, it, b), lerp(wb, ib, b));
        let c = cover(top, bot);
        if c <= 0.0 {
            return None;
        }
        let u = if it - wt > 1.0 { ((y - wt) / (it - wt)).clamp(0.0, 1.0) } else { 1.0 };
        let s = smooth(u);
        let (fl, fr) = (lerp(wl, il, s), lerp(wr, ir, s));
        // As bordas entortam até o funil, as linhas de baixo primeiro.
        let a = smooth((t - 0.3 * (1.0 - u)) / 0.4);
        // Some ao chegar: pela metade final, e as linhas mais perto do ícone antes.
        let q = if ib - wt > 1.0 { (y - wt) / (ib - wt) } else { 1.0 };
        let alpha = 1.0 - smooth((t - 0.5) / 0.42 + 0.5 * (q - 1.0));
        Some(((y - top) / (bot - top), lerp(wl, fl, a), lerp(wr, fr, a), alpha * c))
    }

    /// Desenha a linha `y` do quadro em `out` a partir da foto `px` (sw x sh).
    fn draw_row(&self, t: f32, y: usize, out: &mut [u32], px: &[u32], sw: usize, sh: usize) {
        out.fill(0);
        let w = out.len();
        {
            let Some((v, l, r, alpha)) = self.row(t, y as f32 + 0.5) else { return };
            if r - l < 0.01 || alpha <= 0.002 {
                return;
            }
            // Amostragem bilinear (pelo centro dos pixels: no quadro 0 sai idêntica à foto),
            // em ponto fixo 16.16 para caber no quadro.
            let sy = (v * sh as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
            let y0 = sy as usize;
            let fy = ((sy - y0 as f32) * 256.0) as u32;
            let (r0, r1) = (&px[y0 * sw..][..sw], &px[(y0 + 1).min(sh - 1) * sw..][..sw]);
            let k = sw as f32 / (r - l);
            let (x0, x1) = (l.floor().max(0.0) as usize, (r.ceil() as usize).min(w));
            let step = (k * 65536.0) as i64;
            let sx = (((x0 as f32 + 0.5 - l) * k - 0.5) * 65536.0) as i64;
            let max = ((sw - 1) as i64) << 16;
            let a = (alpha * 256.0) as u32;
            let sample = |sx: i64| {
                let s = sx.clamp(0, max);
                let (i, fx) = ((s >> 16) as usize, ((s >> 8) & 0xFF) as u32);
                let j = (i + 1).min(sw - 1);
                let c = if fx == 0 { r0[i] } else { mix(r0[i], r0[j], fx) };
                if fy == 0 { c } else { mix(c, if fx == 0 { r1[i] } else { mix(r1[i], r1[j], fx) }, fy) }
            };
            // Miolo (pixels inteiros dentro da linha): só inteiros.
            let (ia, ib) = ((l.ceil().max(0.0) as usize).min(x1), (r.floor().max(0.0) as usize).clamp(x0, x1));
            for (n, o) in out[ia.min(ib)..ib].iter_mut().enumerate() {
                let c = sample(sx + step * (ia - x0 + n) as i64);
                *o = if a < 256 { mul(c, a) } else { c };
            }
            // Pontas com cobertura subpixel (sem serrilhado nem tremor).
            for x in (x0..ia.min(x1)).chain(ib.max(ia)..x1) {
                let xc = x as f32 + 0.5;
                let cov = ((xc + 0.5).min(r) - (xc - 0.5).max(l)).clamp(0.0, 1.0);
                out[x] = mul(sample(sx + step * (x - x0) as i64), (cov * a as f32) as u32);
            }
        }
    }
}

impl Anim {
    /// Manda o buffer para a janela da animação.
    fn present(&self) {
        let size = SIZE { cx: self.w as i32, cy: self.h as i32 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        // Posição e tamanho em todo quadro: só com o conteúdo o DWM não mostra a atualização.
        unsafe {
            let _ = UpdateLayeredWindow(
                anim_layer(),
                None,
                Some(&self.origin),
                Some(&size),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

// --- Thread da animação de janelas ---------------------------------------------------------

/// Animação indo para a thread dela.
struct SendJob(Job);
// SAFETY: a animação passa inteira para a thread da animação; o dock não guarda nada dela.
unsafe impl Send for SendJob {}

/// Janela em camadas onde a animação de janelas aparece (da thread da animação).
pub fn anim_layer() -> HWND {
    HWND(ANIM_LAYER.load(Ordering::Acquire) as *mut c_void)
}

/// Entrega a animação (quadro 0 já desenhado) à thread dela; a que estiver rodando acaba na hora.
fn send_job(job: Job) {
    let tid = ANIM_THREAD.load(Ordering::Acquire);
    if tid == 0 {
        return;
    }
    JOBS.fetch_add(1, Ordering::AcqRel);
    let raw = Box::into_raw(Box::new(SendJob(job)));
    if unsafe { PostThreadMessageW(tid, WM_ANIM_JOB, WPARAM(0), LPARAM(raw as isize)) }.is_err() {
        drop(unsafe { Box::from_raw(raw) });
        JOBS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "system" fn anim_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Parada: espera mensagens. Com animação: um quadro por atualização da tela, com prioridade
/// alta (o app que está abrindo disputa a CPU).
fn anim_thread(ready: std::sync::mpsc::Sender<()>) {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let Ok(module) = GetModuleHandleW(None) else {
            let _ = ready.send(());
            return;
        };
        let class = w!("LuminaAnim");
        let wc = WNDCLASSW { lpfnWndProc: Some(anim_proc), hInstance: module.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let Ok(layer) = CreateWindowExW(ex, class, class, WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None) else {
            let _ = ready.send(());
            return;
        };
        ANIM_LAYER.store(layer.0 as isize, Ordering::Release);
        // Janela dos painéis e menus do dock (efeito Bloco): também desta thread, para o envio
        // de cada quadro não esperar o dock.
        if let Ok(ui) = CreateWindowExW(ex, class, class, WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None) {
            UI_LAYER.store(ui.0 as isize, Ordering::Release);
        }
        // Cria a fila de mensagens antes de avisar (o PostThreadMessage já chega).
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        ANIM_THREAD.store(GetCurrentThreadId(), Ordering::Release);
        let _ = ready.send(());
        let mut cur: Option<Job> = None;
        let mut ui: Option<(Job, u32)> = None;
        'run: loop {
            if cur.is_none() && ui.is_none() {
                if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    break;
                }
                if anim_msg(&msg, &mut cur, &mut ui, layer) {
                    // Quadro 0 acabou de ir para a tela: o primeiro passo sai no próximo vblank.
                    wait_frame();
                }
                continue;
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'run;
                }
                anim_msg(&msg, &mut cur, &mut ui, layer);
            }
            if let Some(a) = cur.as_mut()
                && step_job(a)
            {
                finish(cur.take(), layer, true);
            }
            if let Some((a, _)) = ui.as_mut()
                && step_job(a)
            {
                // Libera agora (menu: devolve a janela dele); a foto fica na tela até o dock
                // mostrar o painel de verdade e esconder esta janela.
                let (job, id) = ui.take().unwrap();
                drop(job);
                let _ = PostMessageW(Some(overlay()), WM_UI_DONE, WPARAM(id as usize), LPARAM(0));
            }
            if cur.is_some() || ui.is_some() {
                wait_frame();
            }
        }
        if cur.is_some() {
            finish(cur.take(), layer, true);
        }
        drop(ui.take());
        let _ = DestroyWindow(ui_layer());
        UI_LAYER.store(0, Ordering::Release);
        ANIM_LAYER.store(0, Ordering::Release);
        let _ = DestroyWindow(layer);
        ANIM_THREAD.store(0, Ordering::Release);
    }
}

/// Mensagem da thread da animação: animação nova (a anterior acaba na hora) ou da janela.
/// Um quadro de `a`; `true` = acabou.
fn step_job(a: &mut Job) -> bool {
    a.tick();
    let t = a.t();
    if t < 1.0 && !a.skip_frame() {
        a.render(t);
        a.present();
    }
    t >= 1.0
}

/// `true` = animação nova (quadro 0 já na tela).
unsafe fn anim_msg(msg: &MSG, cur: &mut Option<Job>, ui: &mut Option<(Job, u32)>, layer: HWND) -> bool {
    unsafe {
        if msg.hwnd.is_invalid() && msg.message == WM_UI_JOB {
            let mut job = Box::from_raw(msg.lParam.0 as *mut SendJob).0;
            // A anterior já teve o `done` rodado pelo dock: só sai.
            drop(ui.take());
            job.present();
            let _ = SetWindowPos(ui_layer(), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            job.begin();
            *ui = Some((job, msg.wParam.0 as u32));
            return true;
        }
        if msg.hwnd.is_invalid() && msg.message == WM_ANIM_JOB {
            let mut job = Box::from_raw(msg.lParam.0 as *mut SendJob).0;
            if cur.is_some() {
                finish(cur.take(), layer, false);
            }
            // Quadro 0 na tela, acima do dock (por baixo, o vidro desfocaria a janela).
            job.present();
            let _ = SetWindowPos(layer, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            // A foto que o dock pôs na tela sai só depois de o quadro 0 estar visível, e por aqui: o
            // esconder da janela dele é assíncrono e chegaria um quadro antes ou depois.
            let ov = overlay();
            if IsWindowVisible(ov).as_bool() {
                wait_frame();
                let clear = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 0, AlphaFormat: AC_SRC_ALPHA as u8 };
                let _ = UpdateLayeredWindow(ov, None, None, None, None, None, COLORREF(0), Some(&clear), ULW_ALPHA);
                let _ = ShowWindowAsync(ov, SW_HIDE);
            }
            job.begin();
            *cur = Some(job);
            true
        } else {
            let _ = TranslateMessage(msg);
            DispatchMessageW(msg);
            false
        }
    }
}

/// Animação acabou (ou deu lugar a outra): libera (abrir: devolve a janela), esconde e avisa o dock.
fn finish(job: Option<Job>, layer: HWND, hide: bool) {
    drop(job);
    unsafe {
        if hide {
            let _ = ShowWindow(layer, SW_HIDE);
        }
        JOBS.fetch_sub(1, Ordering::AcqRel);
        let _ = PostMessageW(Some(overlay()), WM_ANIM_DONE, WPARAM(0), LPARAM(0));
    }
}

// --- Animação nativa de minimizar -------------------------------------------------------

fn state_file() -> std::path::PathBuf {
    crate::apps::config_path().with_file_name("minanimate_state")
}

fn set_min_animate(on: i32) {
    let mut ai = ANIMATIONINFO { cbSize: size_of::<ANIMATIONINFO>() as u32, iMinAnimate: on };
    unsafe {
        // Sem SPIF_UPDATEINIFILE: não persiste no perfil.
        let _ = SystemParametersInfoW(SPI_SETANIMATION, ai.cbSize, Some(&mut ai as *mut _ as *mut c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
}

/// Desliga a animação nativa e guarda o valor original em disco (se já não estiver guardado).
fn disable_native() {
    let file = state_file();
    if file.exists() {
        return;
    }
    let mut ai = ANIMATIONINFO { cbSize: size_of::<ANIMATIONINFO>() as u32, iMinAnimate: 0 };
    let got = unsafe { SystemParametersInfoW(SPI_GETANIMATION, ai.cbSize, Some(&mut ai as *mut _ as *mut c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    if got.is_err() || ai.iMinAnimate == 0 {
        return;
    }
    if std::fs::write(&file, ai.iMinAnimate.to_string()).is_ok() {
        set_min_animate(0);
    }
}

/// Devolve a animação nativa ao valor guardado e apaga o arquivo. Usado também pelo vigia.
pub fn restore_native() {
    restore_hidden();
    crate::rest::restore();
    let file = state_file();
    if let Some(v) = std::fs::read_to_string(&file).ok().and_then(|s| s.trim().parse::<i32>().ok()) {
        set_min_animate(v);
    }
    let _ = std::fs::remove_file(file);
}

fn block_on() -> bool {
    crate::animcfg::enabled() && crate::animcfg::effect() == crate::animcfg::Effect::Block
}

/// A animação do Windows fica desligada: com a do dock no lugar, ou por escolha ("Nenhuma").
fn native_off() -> bool {
    block_on() || crate::animcfg::none()
}

fn restore_if_idle() {
    if native_off() {
        return;
    }
    if PENDING.with(|p| p.borrow().is_none()) && JOBS.load(Ordering::Acquire) == 0 {
        restore_native();
    }
}

// --- Efeito "Bloco" (minimizar e abrir) ---------------------------------------------------
//
// A janela vira um bloco de cantos bem arredondados (o lado maior encolhe primeiro, então ela
// "vira bloco" antes de chegar ao ícone) e a foto se mistura na cor média dela. Ao abrir, o
// caminho é o inverso: o bloco sai do ícone do dock e vai tomando o formato da janela. Cada
// quadro soma várias amostras no tempo (desfoque de movimento): quanto mais rápido, mais amostras.

/// Tempo de "obturador" do desfoque de movimento, em quadros de 60 Hz.
const SHUTTER_FRAMES: f32 = 1.8;
/// Mais amostras que isso não melhora o desfoque e pesa no quadro.
const MAX_SAMPLES: usize = 8;
/// Amostras só do contorno (baratas): uma a cada ~1 px de movimento, para o rastro sair liso
/// em vez de várias cópias.
const MAX_EDGE_SAMPLES: usize = 96;
/// Foto que chega no meio do abrir entra aos poucos (segundos).
const IMG_FADE: f32 = 0.15;
/// Ao abrir: a partir daqui o bloco dá lugar à janela de verdade (que volta da transparência).
const HANDOFF: f32 = 0.85;

/// Animação em andamento: a clássica (gênio/escala) ou a do Bloco.
enum Job {
    Classic(Anim),
    Morph(Morph),
}

impl Job {
    fn hwnd(&self) -> HWND {
        match self {
            Job::Classic(a) => a.shot.hwnd,
            Job::Morph(m) => m.hwnd,
        }
    }
    fn begin(&mut self) {
        let start = Instant::now() - std::time::Duration::from_secs_f32(FIRST);
        match self {
            Job::Classic(a) => {
                a.running = true;
                a.start = start;
            }
            Job::Morph(m) => {
                m.running = true;
                m.start = start;
                m.clock = FIRST;
                m.last = Instant::now();
            }
        }
    }
    /// Progresso 0..1 (pode passar de 1).
    fn t(&self) -> f32 {
        match self {
            Job::Classic(a) => a.start.elapsed().as_secs_f32() / DURATION,
            Job::Morph(m) => m.clock / m.duration,
        }
    }
    /// Avança o relógio da animação um quadro. Bloco: passo fixo de um quadro do monitor (sem
    /// saltos quando um quadro atrasa; recupera aos poucos se ficar muito para trás).
    fn tick(&mut self) {
        if let Job::Morph(m) = self {
            let real = m.last.elapsed().as_secs_f32();
            m.last = Instant::now();
            if m.gaps.len() < 40 {
                m.gaps.push((real * 1000.0).round() as u16);
            }
            m.behind += real - m.period;
            let extra = if m.behind > 3.0 * m.period { (m.behind * 0.25).min(m.period) } else { 0.0 };
            m.behind = (m.behind - extra).max(0.0);
            m.clock += m.period + extra;
        }
    }
    fn render(&mut self, t: f32) {
        match self {
            Job::Classic(a) => a.render(t),
            Job::Morph(m) => m.step(t),
        }
    }
    /// Modo leve em tela rápida (> 75 Hz): desenha um quadro sim, um não (o relógio anda igual).
    fn skip_frame(&mut self) -> bool {
        match self {
            Job::Morph(m) if m.light && m.period < 1.0 / 75.0 => {
                m.skip = !m.skip;
                m.skip
            }
            _ => false,
        }
    }
    fn present(&self) {
        match self {
            Job::Classic(a) => a.present(),
            Job::Morph(m) => m.present(),
        }
    }
}

/// Foto sem a janela (para mandar entre threads).
struct Img {
    w: usize,
    h: usize,
    px: Vec<u32>,
}

/// Foto à espera de uma animação, compactada quando dá.
struct Kept {
    w: usize,
    h: usize,
    px: Vec<u32>,
    packed: Option<crate::pack::Packed>,
}

impl Kept {
    fn new(img: Img) -> Self {
        Self { w: img.w, h: img.h, px: img.px, packed: None }
    }

    /// Leva até uns 40 ms numa tela cheia de fotos: só em thread de fundo.
    fn shrink(&mut self) {
        if self.packed.is_none()
            && let Some(p) = crate::pack::pack(&self.px)
        {
            self.packed = Some(p);
            self.px = Vec::new();
        }
    }

    fn take(&mut self) -> Option<Img> {
        let px = match self.packed.take() {
            Some(p) => p.unpack()?,
            None => std::mem::take(&mut self.px),
        };
        (px.len() == self.w * self.h).then_some(Img { w: self.w, h: self.h, px })
    }

    fn open(mut self) -> Option<Img> {
        self.take()
    }
}

/// Forma do bloco num instante, em coordenadas do quadro.
#[derive(Clone, Copy)]
struct Shape {
    l: f32,
    t: f32,
    r: f32,
    b: f32,
    rad: f32,
    /// Quanto da cor do bloco (0..1) em cima da foto.
    kb: f32,
    alpha: f32,
}

struct Morph {
    hwnd: HWND,
    opening: bool,
    /// Janela e destino (bloco no ícone), na tela.
    win: [f32; 4],
    icon: [f32; 4],
    shot: Option<Img>,
    /// A foto em 1/2 e 1/4 do tamanho (feitas no 1º quadro): bloco pequeno ou rápido lê dela,
    /// mais barato e sem serrilhado.
    mips: Vec<Img>,
    /// Foto pedida a uma thread (abrir: a janela ainda está se desenhando).
    incoming: Option<Arc<Mutex<Option<(Img, Vec<Img>)>>>>,
    /// Cor do bloco (BGRA pré-multiplicado, opaco).
    block: u32,
    radius: f32,
    /// Perfil do editor (curvas, duração, formato, desfoque) no momento em que começou.
    prof: crate::animprof::Profile,
    duration: f32,
    start: Instant,
    running: bool,
    origin: POINT,
    w: usize,
    h: usize,
    dc: HDC,
    dib: HBITMAP,
    bits: *mut u32,
    /// Abrir: estilo original da janela, deixada transparente durante a animação.
    hidden_ex: Option<isize>,
    /// Última opacidade aplicada na janela de verdade (para não repetir a chamada).
    win_alpha: u8,
    /// Relógio da animação (s), avançado em passos de um quadro do monitor.
    clock: f32,
    last: Instant,
    period: f32,
    /// Atraso acumulado em relação ao relógio de verdade (s).
    behind: f32,
    /// Quando a foto chegou (no relógio da animação), para ela entrar aos poucos.
    img_at: f32,
    /// Área desenhada no último quadro (no quadro): só ela vai para a tela.
    dirty: std::cell::Cell<[i32; 4]>,
    /// Janela em camadas onde a animação aparece.
    layer: HWND,
    /// Painel do próprio dock: sem janela de verdade para seguir nem para revelar no fim.
    own: bool,
    /// Modo leve: sem desfoque de movimento e, em telas acima de 75 Hz, um quadro sim, um não.
    light: bool,
    /// Modo leve: o próximo quadro é pulado.
    skip: bool,
    /// Medição (vai para o lumina.log no fim): quadros desenhados, tempo de desenho somado
    /// e o pior, e quando o primeiro quadro saiu.
    frames: u32,
    draw_ms: f32,
    worst_ms: f32,
    shown_at: Option<Instant>,
    /// Amostras de cor do desfoque permitidas agora: cai pela metade quando um quadro passa do
    /// orçamento (janela grande) e volta a subir quando sobra tempo.
    max_k: usize,
    /// Medição: envio para a tela e chamadas na janela de verdade (somados) e o intervalo
    /// entre quadros (ms).
    present_ms: std::cell::Cell<f32>,
    win_ms: f32,
    gaps: Vec<u16>,
}


impl Drop for Morph {
    fn drop(&mut self) {
        // Quantos quadros saíram de verdade no tempo da animação (para ver se chega a 60/s).
        if let Some(at) = self.shown_at
            && self.frames > 0
        {
            let real = at.elapsed().as_secs_f32();
            let kind = if self.own { "painel/menu" } else if self.opening { "abrir" } else { "minimizar" };
            crate::log::line(&format!(
                "anim {kind}{}: {} quadros em {:.0} ms ({:.0}/s; tela {:.0} Hz), desenho médio {:.1} ms, pior {:.1} ms, foto {}; médias: envio {:.1} ms, janela {:.1} ms; intervalos {:?}",
                if self.light { " (leve)" } else { "" },
                self.frames,
                real * 1000.0,
                self.frames as f32 / real.max(0.001),
                1.0 / self.period,
                self.draw_ms / self.frames as f32,
                self.worst_ms,
                if self.img_at == -2.0 { "tarde (ignorada)".to_string() } else if self.img_at < 0.0 { "desde o início".to_string() } else if self.img_at < f32::MAX { format!("aos {:.0} ms", self.img_at * 1000.0) } else { "não chegou".to_string() },
                self.present_ms.get() / self.frames as f32,
                self.win_ms / self.frames as f32,
                self.gaps,
            ));
        }
        unsafe { free_dib(self.dc, self.dib) };
        if let Some(ex) = self.hidden_ex.take() {
            unsafe { unhide(self.hwnd, ex) };
            cache_later(self.hwnd);
        }
    }
}

/// Devolve a janela escondida para abrir: opaca e com o estilo de antes.
unsafe fn unhide(hwnd: HWND, ex: isize) {
    unsafe {
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
            let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
        }
    }
    let _ = std::fs::remove_file(hidden_file());
}

/// Janela escondida para a animação de abrir (o vigia devolve se o dock morrer no meio).
fn hidden_file() -> std::path::PathBuf {
    crate::apps::config_path().with_file_name("open_hidden")
}


/// Cor média da foto (amostrada), como pixel opaco.
fn average(px: &[u32]) -> u32 {
    let step = (px.len() / 4096).max(1);
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for &c in px.iter().step_by(step) {
        if c >> 24 == 0 {
            continue;
        }
        r += ((c >> 16) & 0xFF) as u64;
        g += ((c >> 8) & 0xFF) as u64;
        b += (c & 0xFF) as u64;
        n += 1;
    }
    if n == 0 {
        return default_block();
    }
    0xFF00_0000 | ((r / n) as u32) << 16 | ((g / n) as u32) << 8 | (b / n) as u32
}

/// Foto quase toda de uma cor só (janela que ainda não desenhou o conteúdo).
fn blank(px: &[u32]) -> bool {
    let Some(&first) = px.get(px.len() / 2) else { return true };
    let step = (px.len() / 2048).max(1);
    let (mut same, mut n) = (0usize, 0usize);
    for &c in px.iter().step_by(step) {
        n += 1;
        let d = |s: u32| (((c >> s) & 0xFF) as i32 - ((first >> s) & 0xFF) as i32).abs();
        if d(0) + d(8) + d(16) < 12 {
            same += 1;
        }
    }
    same * 100 >= n * 97
}

/// Bloco antes de haver foto: cinza do tema.
fn default_block() -> u32 {
    if crate::light_theme() { 0xFFEB_EBF0 } else { 0xFF26_262C }
}


/// Foto com metade da largura e da altura (média de 2×2, por canal).
/// `parallel`: nas threads de desenho (só de quem desenha; de outra thread, furaria a fila
/// do quadro).
fn half_size(img: &Img, parallel: bool) -> Img {
    let (w, h) = ((img.w / 2).max(1), (img.h / 2).max(1));
    let mut px = vec![0u32; w * h];
    let (sw, sh) = (img.w, img.h);
    // Nas threads de desenho: numa foto grande, sozinho levava ~20 ms (um quadro e meio).
    par_rows(&mut px, w, 0, h, parallel && w * h >= 60_000, &|y, out| {
        let r0 = &img.px[(2 * y).min(sh - 1) * sw..][..sw];
        let r1 = &img.px[(2 * y + 1).min(sh - 1) * sw..][..sw];
        for (x, o) in out.iter_mut().enumerate() {
            let (x0, x1) = ((2 * x).min(sw - 1), (2 * x + 1).min(sw - 1));
            let q = [r0[x0], r0[x1], r1[x0], r1[x1]];
            let rb = q.iter().map(|c| c & 0x00FF_00FF).sum::<u32>() + 0x0002_0002;
            let ag = q.iter().map(|c| (c >> 8) & 0x00FF_00FF).sum::<u32>() + 0x0002_0002;
            *o = (rb >> 2) & 0x00FF_00FF | ((ag >> 2) & 0x00FF_00FF) << 8;
        }
    });
    Img { w, h, px }
}

impl Morph {
    /// Manda só a área desenhada para a janela da animação.
    fn present(&self) {
        let t0 = Instant::now();
        self.present_now();
        self.present_ms.set(self.present_ms.get() + t0.elapsed().as_secs_f32() * 1000.0);
    }

    fn present_now(&self) {
        let [l, t, r, b] = self.dirty.get();
        let size = SIZE { cx: (r - l).max(1), cy: (b - t).max(1) };
        let dst = POINT { x: self.origin.x + l, y: self.origin.y + t };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        unsafe {
            let _ = UpdateLayeredWindow(self.layer, None, Some(&dst), Some(&size), Some(self.dc), Some(&POINT { x: l, y: t }), COLORREF(0), Some(&blend), ULW_ALPHA);
        }
    }

    fn new(hwnd: HWND, opening: bool, win: RECT, icon: RECT, shot: Option<Img>, radius: f32) -> Option<Self> {
        let prof = crate::animprof::get();
        // Mola ao abrir: a forma passa um pouco do tamanho da janela; o quadro tem folga.
        let (mx, my) = if opening && crate::animprof::spring_on(&prof) {
            (((win.right - win.left) as f32 * 0.14).ceil() as i32, ((win.bottom - win.top) as f32 * 0.14).ceil() as i32)
        } else {
            (0, 0)
        };
        let origin = POINT { x: (win.left - mx).min(icon.left), y: (win.top - my).min(icon.top) };
        let w = ((win.right + mx).max(icon.right) - origin.x) as usize;
        let h = ((win.bottom + my).max(icon.bottom) - origin.y) as usize;
        if w == 0 || h == 0 {
            return None;
        }
        let (dc, dib, bits) = unsafe { new_dib(w, h) }?;
        let f = |r: RECT| [r.left as f32, r.top as f32, r.right as f32, r.bottom as f32];
        let block = shot.as_ref().map_or_else(default_block, |s| average(&s.px));
        Some(Morph {
            hwnd,
            opening,
            win: f(win),
            icon: f(icon),
            shot,
            mips: Vec::new(),
            incoming: None,
            block,
            radius,
            prof,
            duration: (if opening { prof.open_ms } else { prof.min_ms }) / 1000.0,
            start: Instant::now(),
            running: false,
            origin,
            w,
            h,
            dc,
            dib,
            bits,
            hidden_ex: None,
            win_alpha: 0,
            clock: 0.0,
            last: Instant::now(),
            period: refresh_period(),
            behind: 0.0,
            img_at: if opening { f32::MAX } else { -1.0 },
            dirty: std::cell::Cell::new([0, 0, 1, 1]),
            layer: anim_layer(),
            own: false,
            light: crate::config::light_anim() || crate::load::tight(),
            skip: false,
            frames: 0,
            draw_ms: 0.0,
            worst_ms: 0.0,
            shown_at: None,
            max_k: if w * h > 1_000_000 { MAX_SAMPLES / 2 } else { MAX_SAMPLES },
            present_ms: std::cell::Cell::new(0.0),
            win_ms: 0.0,
            gaps: Vec::new(),
        })
    }

    /// 0 = janela, 1 = bloco no ícone. Uma curva só para tudo (forma, posição, cor), para
    /// não aparecerem etapas; vem do editor de animação.
    fn progress(&self, t: f32) -> f32 {
        crate::animprof::progress(&self.prof, self.opening, t)
    }

    fn shape(&self, p: f32) -> Shape {
        let ([l, t, r, b], rad, kb, alpha) = crate::animprof::shape(&self.prof, self.win, self.icon, self.radius, p);
        let (ox, oy) = (self.origin.x as f32, self.origin.y as f32);
        Shape { l: l - ox, t: t - oy, r: r - ox, b: b - oy, rad, kb, alpha }
    }

    /// Faz a foto em 1/2 e 1/4 (uma vez por foto).
    fn make_mips(&mut self) {
        if self.mips.is_empty()
            && let Some(img) = &self.shot
        {
            let half = half_size(img, true);
            let quarter = half_size(&half, true);
            self.mips = vec![half, quarter];
        }
    }

    /// Um quadro: pega a foto se chegou, passa a vez para a janela no fim do abrir e desenha.
    fn step(&mut self, t: f32) {
        let arrived = self.incoming.as_ref().and_then(|slot| slot.try_lock().ok().and_then(|mut g| g.take()));
        if let Some((img, mips)) = arrived {
            self.incoming = None;
            // Chegou tarde (a janela de verdade entra logo): fica o bloco, sem pagar a foto.
            if self.clock / self.duration > 0.6 {
                self.img_at = -2.0;
            } else {
                self.shot = Some(img);
                self.mips = mips;
                self.img_at = self.clock;
            }
        }
        self.make_mips();
        let mut gm = 1.0;
        let tw = Instant::now();
        if self.opening && !self.own {
            // A janela pode ter se mexido depois de aparecer: segue a posição dela.
            let mut fr = RECT::default();
            if unsafe { DwmGetWindowAttribute(self.hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut _ as *mut c_void, size_of::<RECT>() as u32) }.is_ok()
                && fr.right > fr.left
            {
                self.win = [fr.left as f32, fr.top as f32, fr.right as f32, fr.bottom as f32];
            }
            let f = smooth((t - HANDOFF) / (1.0 - HANDOFF));
            gm = 1.0 - f;
            let a = (f * 255.0).round() as u8;
            if a != self.win_alpha && self.hidden_ex.is_some() {
                self.win_alpha = a;
                unsafe {
                    let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), a, LWA_ALPHA);
                }
            }
        }
        self.win_ms += tw.elapsed().as_secs_f32() * 1000.0;
        let t0 = Instant::now();
        self.draw(t, gm);
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.frames += 1;
        self.draw_ms += ms;
        self.worst_ms = self.worst_ms.max(ms);
        self.shown_at.get_or_insert_with(Instant::now);
        // Orçamento: ~45% do quadro para o desenho (o resto: envio, o próprio dock e o app que
        // está abrindo disputando a CPU).
        let budget = self.period * 1000.0 * 0.45;
        if ms > budget {
            self.max_k = (self.max_k / 2).max(2);
        } else if ms < budget * 0.4 {
            self.max_k = (self.max_k * 2).min(MAX_SAMPLES);
        }
    }

    /// Desenha o quadro `t` com desfoque de movimento; `gm` = opacidade geral.
    fn draw(&self, t: f32, gm: f32) {
        let (w, h) = (self.w, self.h);
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, w * h) };
        // Nada a desenhar: um pixel transparente vai para a tela.
        dst[0] = 0;
        self.dirty.set([0, 0, 1, 1]);
        if gm <= 0.002 {
            return;
        }
        // Quadro 0 do minimizar: é a própria foto no lugar da janela (cópia direta, sem cálculo).
        if t <= 0.0 && !self.opening && gm >= 1.0
            && let Some(img) = &self.shot
        {
            let (x0, y0) = (self.win[0] as i32 - self.origin.x, self.win[1] as i32 - self.origin.y);
            if x0 >= 0 && y0 >= 0 && x0 as usize + img.w <= w && y0 as usize + img.h <= h {
                for (row, src) in img.px.chunks_exact(img.w).enumerate() {
                    let o = (y0 as usize + row) * w + x0 as usize;
                    dst[o..o + img.w].copy_from_slice(src);
                }
                self.dirty.set([x0, y0, x0 + img.w as i32, y0 + img.h as i32]);
                return;
            }
        }
        let blur = if self.light { 0.0 } else { self.prof.blur };
        let shutter = SHUTTER_FRAMES * blur / 60.0 / self.duration;
        let now = self.shape(self.progress(t));
        let prev = self.shape(self.progress(t - shutter));
        let moved = [now.l - prev.l, now.t - prev.t, now.r - prev.r, now.b - prev.b].iter().fold(0.0f32, |m, d| m.max(d.abs()));
        // Contorno: muitas amostras (rastro liso). Cor da foto: poucas, de onde sai a média.
        let kf = (moved.ceil() as usize).clamp(1, MAX_EDGE_SAMPLES);
        // Menos de 8 px de rastro: cor de uma amostra só (o contorno continua borrado).
        // Teto pela área: cada amostra de cor custa ~1 leitura por pixel (bloco de 2 Mpx com 8
        // amostras levava 30 ms). Até ~3 M leituras por quadro.
        let area = ((now.r - now.l) * (now.b - now.t)).max(1.0) as usize;
        let cap = (3_000_000 / area).clamp(1, self.max_k);
        let k = if moved < 8.0 { 1 } else { ((moved / 4.0).ceil() as usize).clamp(1, cap) };
        let at = |n: usize| -> Vec<Shape> {
            if n == 1 { vec![now] } else { (0..n).map(|i| self.shape(self.progress(t - shutter * i as f32 / (n - 1) as f32))).collect() }
        };
        let shapes = at(kf);
        let colors = if k == kf { shapes.clone() } else { at(k) };
        let top = shapes.iter().fold(f32::MAX, |m, s| m.min(s.t)).floor().max(0.0) as usize;
        let bot = (shapes.iter().fold(f32::MIN, |m, s| m.max(s.b)).ceil().max(0.0) as usize).min(h);
        let left = shapes.iter().fold(f32::MAX, |m, s| m.min(s.l)).floor().max(0.0) as usize;
        let right = (shapes.iter().fold(f32::MIN, |m, s| m.max(s.r)).ceil().max(0.0) as usize).min(w);
        if top >= bot || left >= right {
            return;
        }
        self.dirty.set([left as i32, top as i32, right as i32, bot as i32]);
        // Foto recém-chegada entra aos poucos (sem "estalo" no meio do abrir).
        let img_w = if self.img_at < 0.0 { 1.0 } else { smooth((self.clock - self.img_at) / IMG_FADE) };
        // Nível da foto: cada vez que o bloco tem metade da largura dela, um nível abaixo; e um a
        // mais com movimento rápido (o borrão já esconde o detalhe).
        let img = self.shot.as_ref().map(|s| {
            let shrink = s.w as f32 / (now.r - now.l).max(1.0);
            let mut level: usize = if shrink >= 4.0 { 2 } else if shrink >= 2.0 { 1 } else { 0 };
            if k >= 4 {
                level += 1;
            }
            match self.mips.get(level.min(2).wrapping_sub(1)) {
                Some(m) => (&m.px[..], m.w, m.h),
                None => (&s.px[..], s.w, s.h),
            }
        });
        let block = self.block;
        let weight = gm / kf as f32;
        let heavy = (right - left) * (bot - top) >= 60_000;
        par_rows(dst, w, top, bot, heavy, &|y, out| {
            SCRATCH.with(|s| {
                let mut s = s.borrow_mut();
                if s.0.len() < w + 2 {
                    s.0.resize(w + 2, 0.0);
                    s.1.resize(w + 2, 0.0);
                }
                out[left..right].fill(0);
                morph_row(&shapes, &colors, y, out, img, block, weight, img_w, &mut s);
            })
        });
    }
}

// --- Threads de desenho -------------------------------------------------------------------
// Criar threads a cada quadro custava ~3 ms (8 threads): até um bloco pequeno passava do tempo
// de um quadro. Estas ficam vivas, esperando trabalho.

thread_local! {
    /// Rascunho do `morph_row` (cobertura por diferenças), um por thread, sempre zerado.
    static SCRATCH: RefCell<(Vec<f32>, Vec<f32>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

mod pool {
    use std::sync::mpsc::{Sender, channel};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    type Left = Arc<(Mutex<usize>, Condvar)>;

    struct Task {
        f: *const (dyn Fn(usize) + Sync),
        part: usize,
        left: Left,
    }
    // SAFETY: `f` é `Sync` e `run` só volta depois de todas as partes acabarem.
    unsafe impl Send for Task {}

    /// Uma parte a menos para esperar (também se a parte entrar em pânico).
    struct Done(Left);
    impl Drop for Done {
        fn drop(&mut self) {
            let (m, c) = &*self.0;
            *m.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
            c.notify_all();
        }
    }

    static WORKERS: OnceLock<Vec<Mutex<Sender<Task>>>> = OnceLock::new();

    /// Partes em que o desenho pesado se divide (esta thread + as que ficam esperando).
    pub fn size() -> usize {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
    }

    /// Roda `f(0)`, ..., `f(n - 1)` ao mesmo tempo (`f(0)` nesta thread) e volta quando todas acabam.
    pub fn run(n: usize, f: &(dyn Fn(usize) + Sync)) {
        if n <= 1 {
            f(0);
            return;
        }
        let workers = WORKERS.get_or_init(|| {
            (1..size())
                .map(|_| {
                    let (tx, rx) = channel::<Task>();
                    std::thread::spawn(move || {
                        // Como a thread da animação, que espera por estas: com o PC cheio, em prioridade
                        // comum elas atrasavam os primeiros quadros em até 50 ms.
                        unsafe {
                            use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
                            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
                        }
                        for t in rx {
                            let _done = Done(t.left.clone());
                            unsafe { (*t.f)(t.part) };
                        }
                    });
                    Mutex::new(tx)
                })
                .collect()
        });
        let n = n.min(workers.len() + 1);
        let left: Left = Arc::new((Mutex::new(n - 1), Condvar::new()));
        // SAFETY: a espera no fim garante que `f` vive até a última parte acabar.
        let fp: *const (dyn Fn(usize) + Sync) = unsafe { std::mem::transmute(f) };
        for (i, w) in workers.iter().take(n - 1).enumerate() {
            let task = Task { f: fp, part: i + 1, left: left.clone() };
            let sent = w.lock().map(|tx| tx.send(task).is_ok()).unwrap_or(false);
            if !sent {
                let _done = Done(left.clone());
                f(i + 1);
            }
        }
        f(0);
        let (m, c) = &*left;
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        while *g > 0 {
            g = c.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Linhas `top..bot` de `dst` (largura `w`) por `row`; `heavy` divide entre as threads de
/// desenho (linhas alternadas: cada parte fica com o mesmo tanto de bloco).
fn par_rows(dst: &mut [u32], w: usize, top: usize, bot: usize, heavy: bool, row: &(dyn Fn(usize, &mut [u32]) + Sync)) {
    let bot = bot.min(dst.len() / w.max(1));
    let n = if heavy { pool::size() } else { 1 };
    let base = dst.as_mut_ptr() as usize;
    pool::run(n, &|part| {
        let mut y = top + part;
        while y < bot {
            // SAFETY: cada parte pega linhas diferentes (y ≡ parte, módulo n) dentro de `dst`.
            let out = unsafe { std::slice::from_raw_parts_mut((base as *mut u32).add(y * w), w) };
            row(y, out);
            y += n;
        }
    });
}

/// Linha `y` com desfoque de movimento: a cobertura soma todas as amostras do contorno (`shapes`,
/// cada uma pesa `weight`) e a cor é a média das amostras de `colors` naquele pixel (a foto
/// "esticada" ao longo do movimento, como um borrão de verdade).
#[allow(clippy::too_many_arguments)]
fn morph_row(
    shapes: &[Shape],
    colors: &[Shape],
    y: usize,
    out: &mut [u32],
    img: Option<(&[u32], usize, usize)>,
    block: u32,
    weight: f32,
    img_w: f32,
    (direct, diff): &mut (Vec<f32>, Vec<f32>),
) {
    let w = out.len();
    let yc = y as f32 + 0.5;
    // Recuo dos cantos arredondados na linha.
    let span = |s: &Shape| -> Option<(f32, f32, f32)> {
        let vcov = ((yc + 0.5).min(s.b) - (yc - 0.5).max(s.t)).clamp(0.0, 1.0);
        if vcov <= 0.0 || s.alpha <= 0.002 || s.r - s.l < 0.5 {
            return None;
        }
        let dy = if yc < s.t + s.rad {
            s.t + s.rad - yc
        } else if yc > s.b - s.rad {
            yc - (s.b - s.rad)
        } else {
            0.0
        };
        let inset = if dy > 0.0 { s.rad - (s.rad * s.rad - dy * dy).max(0.0).sqrt() } else { 0.0 };
        let (l, r) = ((s.l + inset).max(0.0), (s.r - inset).min(w as f32));
        (r > l).then_some((l, r, vcov * s.alpha))
    };
    // Cobertura: soma de faixas com pontas fracionárias, por diferenças (barato por amostra).
    let (mut lo, mut hi) = (w, 0usize);
    for s in shapes {
        let Some((l, r, a)) = span(s) else { continue };
        let a = a * weight;
        let (xl, xr) = (l.floor() as usize, (r.floor() as usize).min(w));
        lo = lo.min(xl);
        hi = hi.max((r.ceil() as usize).min(w));
        if xl == xr || xl + 1 > w {
            direct[xl.min(w - 1)] += a * (r - l);
            continue;
        }
        direct[xl] += a * (1.0 - (l - xl as f32));
        diff[xl + 1] += a;
        diff[xr] -= a;
        if xr < w {
            direct[xr] += a * (r - xr as f32);
        }
    }
    if lo >= hi {
        return;
    }
    // Cor: média das amostras de cor (fora da forma da amostra, a borda da foto se estica).
    // Por amostra, o que não muda na linha sai daqui: início, escala e linha da foto.
    #[derive(Clone, Copy, Default)]
    struct Col {
        sl: f32,
        kx: f32,
        row: usize,
    }
    let mut cols = [Col::default(); MAX_SAMPLES];
    let (mut nc, mut kb_sum, mut v0) = (0usize, 0u32, 0.0f32);
    let mut solid = true;
    for s in colors.iter().filter(|s| s.r - s.l >= 0.5 && s.b - s.t >= 0.5).take(MAX_SAMPLES) {
        let kb = (((1.0 - (1.0 - s.kb.clamp(0.0, 1.0)) * img_w) * 256.0) as u32).min(256);
        let v = ((yc - s.t) / (s.b - s.t)).clamp(0.0, 1.0);
        let (iw, ih) = img.map_or((1, 1), |(_, iw, ih)| (iw, ih));
        cols[nc] = Col { sl: s.l, kx: iw as f32 / (s.r - s.l), row: ((v * ih as f32) as usize).min(ih - 1) * iw };
        solid &= kb >= 256;
        kb_sum += kb;
        v0 = v;
        nc += 1;
    }
    let solid = img.is_none() || nc == 0 || solid;
    let kb = if nc > 0 { kb_sum / nc as u32 } else { 256 };
    // Uma amostra só (modo leve, ou quase parado): bilinear com as duas linhas da foto fixas.
    let (r0, r1, fy) = match img {
        Some((px, iw, ih)) if nc == 1 => {
            let sy = (v0 * ih as f32 - 0.5).clamp(0.0, (ih - 1) as f32);
            let y0 = sy as usize;
            let y1 = (y0 + 1).min(ih - 1);
            (&px[y0 * iw..y0 * iw + iw], &px[y1 * iw..y1 * iw + iw], ((sy - y0 as f32) * 256.0) as u32)
        }
        _ => (&[][..], &[][..], 0),
    };
    let inv = 65536 / nc.max(1) as u32;
    let mut run = 0.0f32;
    // Uma amostra (modo leve e fim do abrir, os quadros maiores): posição na foto em ponto
    // fixo 16.16, andando um passo por pixel, sem conversões de float no laço.
    if let (Some((_, iw, _)), false, 1) = (img, solid, nc) {
        let col = cols[0];
        let last = ((iw - 1) as i64) << 16;
        let step = (col.kx * 65536.0) as i64;
        let mut fp = (((lo as f32 + 0.5 - col.sl) * col.kx - 0.5) * 65536.0) as i64;
        let blk = mul(block, kb);
        for x in lo..hi {
            run += diff[x];
            diff[x] = 0.0;
            let cov = run + direct[x];
            direct[x] = 0.0;
            let sx = fp.clamp(0, last);
            fp += step;
            let f = (cov.clamp(0.0, 1.0) * 256.0) as u32;
            if f == 0 {
                continue;
            }
            let x0 = (sx >> 16) as usize;
            let x1 = (x0 + 1).min(iw - 1);
            let fx = ((sx >> 8) & 0xFF) as u32;
            // SAFETY: `sx` fica em 0..=(iw - 1) << 16, então x0 e x1 < iw = tamanho de r0/r1.
            let (a0, a1, b0, b1) = unsafe { (*r0.get_unchecked(x0), *r0.get_unchecked(x1), *r1.get_unchecked(x0), *r1.get_unchecked(x1)) };
            let top = mix(a0, a1, fx);
            let pic = if fy == 0 { top } else { mix(top, mix(b0, b1, fx), fy) };
            let c = if kb == 0 { pic } else { mul(pic, 256 - kb).wrapping_add(blk) };
            out[x] = out[x].wrapping_add(if f >= 256 { c } else { mul(c, f) });
        }
        for x in hi..(w + 2).min(diff.len()) {
            diff[x] = 0.0;
            direct[x] = 0.0;
        }
        return;
    }
    for x in lo..hi {
        run += diff[x];
        diff[x] = 0.0;
        let cov = (run + direct[x]).clamp(0.0, 1.0);
        direct[x] = 0.0;
        let f = (cov * 256.0) as u32;
        if f == 0 {
            continue;
        }
        let c = match img {
            Some((px, iw, _)) if !solid => {
                let xc = x as f32 + 0.5;
                let pic = if nc == 1 {
                    let col = cols[0];
                    let sx = ((xc - col.sl) * col.kx - 0.5).clamp(0.0, (iw - 1) as f32);
                    let x0 = sx as usize;
                    let x1 = (x0 + 1).min(iw - 1);
                    let fx = ((sx - x0 as f32) * 256.0) as u32;
                    mix(mix(r0[x0], r0[x1], fx), mix(r1[x0], r1[x1], fx), fy)
                } else {
                    // Soma por canal em pares (16 bits por canal: até 8 × 255 cabe).
                    let (mut rb, mut ag) = (0u32, 0u32);
                    for col in &cols[..nc] {
                        let sx = (((xc - col.sl) * col.kx) as usize).min(iw - 1);
                        let p = px[col.row + sx];
                        rb += p & 0x00FF_00FF;
                        ag += (p >> 8) & 0x00FF_00FF;
                    }
                    let d = |v: u32| (v * inv + 32768) >> 16;
                    d(ag >> 16) << 24 | d(rb >> 16) << 16 | d(ag & 0xFFFF) << 8 | d(rb & 0xFFFF)
                };
                if kb == 0 { pic } else { mix(pic, block, kb) }
            }
            _ => block,
        };
        out[x] = out[x].wrapping_add(mul(c, f.min(256)));
    }
    // Sobras fora de [lo, hi) (pontas que caíram em `hi`).
    for x in hi..(w + 2).min(diff.len()) {
        diff[x] = 0.0;
        direct[x] = 0.0;
    }
}

// --- Abrir ---------------------------------------------------------------------------------

/// Janela de app que acabou de aparecer: anima se for uma janela "de verdade".
unsafe extern "system" fn on_show(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    if id_object != 0 || id_child != 0 {
        return;
    }
    // Restaurada pelo dock: já está transparente (escondida antes de restaurar, sem piscar).
    let pre = match PREHIDDEN.get() {
        Some((h, ex)) if h == hwnd.0 as isize => {
            PREHIDDEN.set(None);
            unsafe {
                let _ = KillTimer(Some(overlay()), TIMER_PREHIDE);
            }
            Some(ex)
        }
        // Minimizada com a nossa animação: ficou transparente, venha a volta de onde vier (Alt+Tab, dock).
        _ if !unsafe { IsIconic(hwnd) }.as_bool() => unpark(hwnd),
        _ => None,
    };
    // Voltou do minimizado sem estar transparente: o aviso chega com a janela já na tela. Esconder agora para animar é a piscada: ela aparece, some por 0,2 s e volta.
    if event == EVENT_SYSTEM_MINIMIZEEND && pre.is_none() {
        SHOTS.with(|s| s.borrow_mut().retain(|(h, _)| *h != hwnd.0 as isize));
        cache_later(hwnd);
        return;
    }
    if !on() || overlay().is_invalid() || busy() || PENDING.with(|p| p.borrow().is_some()) {
        if let Some(ex) = pre {
            unsafe { unhide(hwnd, ex) };
        }
        return;
    }
    unsafe {
        let (rect, ex) = match pre {
            Some(ex) => match frame_rect(hwnd) {
                Some(r) => (r, ex),
                None => {
                    unhide(hwnd, ex);
                    return;
                }
            },
            None => {
                let Some((rect, ex)) = opens(hwnd) else { return };
                // Some antes de qualquer outra coisa: quanto antes, menos a janela "pisca" na tela.
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
                if SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA).is_err() {
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
                    return;
                }
                (rect, ex)
            }
        };
        let _ = std::fs::write(hidden_file(), format!("{} {ex}", hwnd.0 as isize));
        // Janela nova logo depois de um clique fora do dock: nasce do ponto do clique.
        let ago = windows::Win32::System::SystemInformation::GetTickCount64().saturating_sub(CLICK_AT.load(Ordering::Relaxed));
        let from_click = (event == EVENT_OBJECT_SHOW && CLICK_AT.load(Ordering::Relaxed) != 0 && ago <= CLICK_MS && !CLICK_DOCK.load(Ordering::Relaxed))
            .then(|| click_square(GetDpiForWindow(hwnd) as f32 / 96.0));
        let target = from_click.or_else(|| crate::minimize_target(hwnd)).unwrap_or_else(|| {
            let s = 96.0 * GetDpiForWindow(hwnd) as f32 / 96.0;
            let (cx, cy) = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
            let half = (s / 2.0) as i32;
            RECT { left: cx - half, top: cy - half, right: cx + half, bottom: cy + half }
        });
        let radius = if IsZoomed(hwnd).as_bool() { 0.0 } else { 8.0 * GetDpiForWindow(hwnd) as f32 / 96.0 };
        // Voltando do minimizado com a foto de quando minimizou (mesmo tamanho): o bloco já
        // sai com ela, sem esperar a janela se desenhar.
        let (rw, rh) = ((rect.right - rect.left) as usize, (rect.bottom - rect.top) as usize);
        let saved = SHOTS.with(|s| {
            let mut s = s.borrow_mut();
            let i = s.iter().position(|(h, _)| *h == hwnd.0 as isize)?;
            Some(s.remove(i).1)
        });
        let saved = saved.and_then(|kept| {
            let mut kept = kept.lock().ok()?;
            (kept.w.abs_diff(rw) <= 2 && kept.h.abs_diff(rh) <= 2).then(|| kept.take())?
        });
        let has_photo = saved.is_some();
        let Some(mut m) = Morph::new(hwnd, true, rect, target, saved, radius) else {
            unhide(hwnd, ex);
            return;
        };
        m.hidden_ex = Some(ex);
        if has_photo {
            m.img_at = -1.0;
        } else {
            // A foto sai numa thread: a janela acabou de nascer e pode demorar a se desenhar.
            let slot = Arc::new(Mutex::new(None));
            m.incoming = Some(slot.clone());
            let raw = hwnd.0 as isize;
            // Cedo (a animação inteira dura ~0,2 s); se sair vazia (só fundo, a janela ainda
            // se desenhando), tenta de novo até ~150 ms.
            crate::bg::spawn(move || {
                let t0 = Instant::now();
                std::thread::sleep(std::time::Duration::from_millis(35));
                let img = loop {
                    let img = snapshot(HWND(raw as *mut c_void)).map(|s| Img { w: s.w, h: s.h, px: s.px });
                    if t0.elapsed().as_millis() >= 150 || img.as_ref().is_some_and(|i| !blank(&i.px)) {
                        break img;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                };
                let img = img.map(|i| {
                    let half = half_size(&i, false);
                    let quarter = half_size(&half, false);
                    (i, vec![half, quarter])
                });
                if let Ok(mut g) = slot.lock() {
                    *g = img;
                }
            });
        }
        m.make_mips();
        m.draw(0.0, 1.0);
        send_job(Job::Morph(m));
    }
}

/// Janela de app comum (com moldura, sem dono, de outro processo, grande o bastante):
/// o retângulo visível e o estilo estendido dela.
unsafe fn opens(hwnd: HWND) -> Option<(RECT, isize)> {
    unsafe {
        if GetAncestor(hwnd, GA_ROOT) != hwnd || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if style & WS_CHILD.0 != 0 || (style & WS_THICKFRAME.0 == 0 && style & WS_CAPTION.0 != WS_CAPTION.0) {
            return None;
        }
        let skip_ex = WS_EX_TOOLWINDOW.0 | WS_EX_LAYERED.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0;
        if ex as u32 & skip_ex != 0 {
            return None;
        }
        // Sempre no topo só com barra de título (diálogos); sem ela são avisos, sobreposições...
        if ex as u32 & WS_EX_TOPMOST.0 != 0 && style & WS_CAPTION.0 != WS_CAPTION.0 {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == windows::Win32::System::Threading::GetCurrentProcessId() {
            return None;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        const SKIP: [&str; 11] = [
            "Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "#32768",
            "Windows.UI.Core.CoreWindow", "ApplicationFrameWindow", "XamlExplorerHostIslandWindow",
            "ForegroundStaging", "MultitaskingViewFrame", "TaskListThumbnailWnd",
        ];
        if SKIP.contains(&class.as_str()) {
            return None;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut c_void, 4);
        if cloaked != 0 {
            return None;
        }
        let mut r = RECT::default();
        DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut c_void, size_of::<RECT>() as u32).ok()?;
        let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
        if ((r.right - r.left) as f32) < 120.0 * scale || ((r.bottom - r.top) as f32) < 60.0 * scale {
            return None;
        }
        Some((r, ex))
    }
}

// --- Janelas minimizadas transparentes -----------------------------------------------------
//
// Quando uma janela volta por fora do dock (Alt+Tab), o aviso chega com ela já na tela, tarde para
// esconder e animar. Então ela fica transparente enquanto está minimizada: volta invisível, a animação
// roda e só no fim ela aparece. A miniatura do Alt+Tab não muda.

/// Janelas minimizadas que deixamos transparentes e o estilo original de cada uma.
static PARKED: Mutex<Vec<(isize, isize)>> = Mutex::new(Vec::new());
/// Prazo para o dock pegar a janela que voltou (ms); travado, a thread dos ganchos a mostra.
const BACK_MS: u32 = 400;

thread_local! {
    /// Janela minimizando agora, para ficar transparente assim que estiver minimizada.
    static TO_PARK: Cell<isize> = const { Cell::new(0) };
}

/// Cópia em disco de [`PARKED`], para o vigia devolver as janelas se o dock morrer.
fn parked_file() -> std::path::PathBuf {
    crate::apps::config_path().with_file_name("parked_windows")
}

fn save_parked(list: &[(isize, isize)]) -> bool {
    if list.is_empty() {
        let _ = std::fs::remove_file(parked_file());
        return true;
    }
    std::fs::write(parked_file(), list.iter().map(|(h, ex)| format!("{h} {ex}\n")).collect::<String>()).is_ok()
}

fn read_parked(text: &str) -> Vec<(isize, isize)> {
    text.lines().filter_map(|l| l.split_once(' ')).filter_map(|(h, ex)| Some((h.parse().ok()?, ex.trim().parse().ok()?))).collect()
}

/// Dá para esconder e devolver só pela opacidade? Alguns apps (Claude) já usam WS_EX_LAYERED: serve se
/// estiverem opacos e sem cor transparente, que é como `unhide` os devolve.
fn can_fade(hwnd: HWND, ex: isize) -> bool {
    if ex as u32 & WS_EX_LAYERED.0 == 0 {
        return true;
    }
    let (mut alpha, mut flags) = (0u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS::default());
    unsafe { GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)) }.is_ok() && flags == LWA_ALPHA && alpha == 255
}

/// Navegador (e app Electron): em tela cheia perde a moldura, mas não é jogo, que não se deve tocar.
fn is_browser(hwnd: HWND) -> bool {
    let mut class = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    ["Chrome_WidgetWin_1", "MozillaWindowClass"].contains(&String::from_utf16_lossy(&class[..n]).as_str())
}

fn park_minimized() {
    let hwnd = HWND(TO_PARK.get() as *mut c_void);
    if hwnd.is_invalid() || !on() || !block_on() || !unsafe { IsIconic(hwnd) }.as_bool() {
        return;
    }
    TO_PARK.set(0);
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let framed = style & WS_THICKFRAME.0 != 0 || style & WS_CAPTION.0 == WS_CAPTION.0;
        if !(framed || is_browser(hwnd)) || ex as u32 & WS_EX_TOOLWINDOW.0 != 0 || !can_fade(hwnd, ex) {
            return;
        }
        let mut list = PARKED.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|(h, _)| *h != hwnd.0 as isize && IsWindow(Some(HWND(*h as *mut c_void))).as_bool());
        list.push((hwnd.0 as isize, ex));
        // Sem a cópia em disco não esconde: ninguém a devolveria se o dock morresse.
        let saved = save_parked(&list);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
        if !saved || SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA).is_err() {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
            list.pop();
            save_parked(&list);
        }
    }
}

/// Tira `hwnd` da lista (ainda transparente): quem chama anima e mostra, ou só mostra.
fn unpark(hwnd: HWND) -> Option<isize> {
    let mut list = PARKED.lock().unwrap_or_else(|e| e.into_inner());
    let i = list.iter().position(|(h, _)| *h == hwnd.0 as isize)?;
    let (_, ex) = list.remove(i);
    save_parked(&list);
    // Sem o nosso estilo é outra janela que reaproveitou o número, ou o app já desfez.
    (unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_LAYERED.0 != 0).then_some(ex)
}

/// Mostra todas as que estão transparentes (animação desligada, saída, vigia).
fn release_parked() {
    let mut list = std::mem::take(&mut *PARKED.lock().unwrap_or_else(|e| e.into_inner()));
    list.extend(read_parked(&std::fs::read_to_string(parked_file()).unwrap_or_default()));
    for (h, ex) in list {
        let hwnd = HWND(h as *mut c_void);
        if unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_LAYERED.0 != 0 {
            unsafe { unhide(hwnd, ex) };
        }
    }
    let _ = std::fs::remove_file(parked_file());
}

/// Na thread dos ganchos, que não trava com o dock: uma janela transparente voltou. Se o dock não a
/// pegar logo, aparece sem animação.
unsafe extern "system" fn on_back(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    if PARKED.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(h, _)| *h == hwnd.0 as isize) {
        unsafe {
            SetTimer(None, 0, BACK_MS, Some(back_late));
        }
    }
}

unsafe extern "system" fn back_late(_: HWND, _: u32, id: usize, _: u32) {
    unsafe {
        let _ = KillTimer(None, id);
        let list = PARKED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for (h, _) in list {
            let hwnd = HWND(h as *mut c_void);
            if !IsIconic(hwnd).as_bool()
                && let Some(ex) = unpark(hwnd)
            {
                unhide(hwnd, ex);
                crate::log::line("voltar: o dock demorou; janela mostrada sem animação");
            }
        }
    }
}

/// Devolve uma janela que ficou escondida (o dock caiu no meio da animação de abrir).
fn restore_hidden() {
    release_parked();
    let file = hidden_file();
    if let Some((h, ex)) = std::fs::read_to_string(&file).ok().and_then(|s| {
        let mut it = s.split_whitespace();
        Some((it.next()?.parse::<isize>().ok()?, it.next()?.parse::<isize>().ok()?))
    }) {
        unsafe { unhide(HWND(h as *mut c_void), ex) };
    }
    let _ = std::fs::remove_file(file);
}

// --- Foto de reserva ----------------------------------------------------------------------

/// Última foto da janela em foco (para minimizar sem ter visto o clique).
struct Cached {
    hwnd: isize,
    rect: RECT,
    img: Kept,
}

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    cache_later(hwnd);
}

/// Foto de `hwnd`, que está em foco, copiada da tela: o PrintWindow manda o app se desenhar de novo, e
/// isso a cada troca de janela pode fazer ele piscar.
unsafe fn screen_shot(hwnd: HWND) -> Option<Shot> {
    use windows::Win32::Graphics::Gdi::{BitBlt, GetDC, ReleaseDC, SRCCOPY};
    unsafe {
        let r = frame_rect(hwnd)?;
        let (sx, sy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (sw, sh) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
        // Com um pedaço fora da tela, a cópia sairia preta ali.
        if r.left < sx || r.top < sy || r.right > sx + sw || r.bottom > sy + sh {
            return snapshot(hwnd);
        }
        let (w, h) = ((r.right - r.left) as usize, (r.bottom - r.top) as usize);
        if w == 0 || h == 0 {
            return None;
        }
        let (dc, dib, bits) = new_dib(w, h)?;
        let screen = GetDC(None);
        let ok = BitBlt(dc, 0, 0, w as i32, h as i32, Some(screen), r.left, r.top, SRCCOPY).is_ok();
        ReleaseDC(None, screen);
        let mut px: Vec<u32> = std::slice::from_raw_parts(bits, w * h).iter().map(|c| c | 0xFF00_0000).collect();
        free_dib(dc, dib);
        if !ok {
            return None;
        }
        if !IsZoomed(hwnd).as_bool() {
            round_corners(&mut px, w, h, 8.0 * GetDpiForWindow(hwnd) as f32 / 96.0);
        }
        Some(Shot { hwnd, w, h, px, rect: r })
    }
}

/// Fotografa `hwnd` daqui a pouco (já desenhada), numa thread, se ainda for a janela em foco.
fn cache_later(hwnd: HWND) {
    if !block_on() || unsafe { opens(hwnd) }.is_none() {
        return;
    }
    let raw = hwnd.0 as isize;
    crate::bg::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let h = HWND(raw as *mut c_void);
        unsafe {
            if GetForegroundWindow() != h || IsIconic(h).as_bool() {
                return;
            }
            let Some(s) = screen_shot(h) else { return };
            let mut img = Kept::new(Img { w: s.w, h: s.h, px: s.px });
            img.shrink();
            if let Ok(mut c) = CACHE.lock() {
                *c = Some(Cached { hwnd: raw, rect: s.rect, img });
            }
        }
    });
}

thread_local! {
    /// Saída de vídeo do monitor principal (para esperar o próximo vblank); `None` dentro = não há.
    static VBLANK: RefCell<Option<Option<windows::Win32::Graphics::Dxgi::IDXGIOutput>>> = const { RefCell::new(None) };
}

/// Espera a próxima atualização da tela. O `DwmFlush` espera um quadro inteiro *depois* do
/// trabalho (quadro = trabalho + 16,7 ms: com 9 ms de desenho, 35/s em vez de 60); o vblank
/// vem na hora certa, e o trabalho cabe dentro do quadro.
pub fn wait_frame() {
    let out = VBLANK.with(|v| v.borrow_mut().get_or_insert_with(primary_output).clone());
    if let Some(o) = out
        && unsafe { o.WaitForVBlank() }.is_ok()
    {
        return;
    }
    // Sem saída (ou mudou o monitor): tenta achar de novo na próxima e espera pelo DWM.
    VBLANK.with(|v| *v.borrow_mut() = None);
    unsafe {
        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
    }
}

fn primary_output() -> Option<windows::Win32::Graphics::Dxgi::IDXGIOutput> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
    unsafe {
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let f: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut first = None;
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                if o.GetDesc().is_ok_and(|d| d.Monitor == primary) {
                    return Some(o);
                }
                first.get_or_insert(o);
                j += 1;
            }
            i += 1;
        }
        first
    }
}

/// Duração de um quadro do monitor principal (s), pelo DWM; 60 Hz se não souber.
fn refresh_period() -> f32 {
    use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
    let mut info = DWM_TIMING_INFO { cbSize: size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
    if unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.is_ok() && info.rateRefresh.uiNumerator > 0 {
        let hz = info.rateRefresh.uiNumerator as f32 / info.rateRefresh.uiDenominator.max(1) as f32;
        if (24.0..=500.0).contains(&hz) {
            return 1.0 / hz;
        }
    }
    1.0 / 60.0
}



// --- Animação de interface (painéis e menus do próprio dock) ------------------------------

/// Quadrado de 40 px no ponto do último clique (de onde a janela ou o menu nasce).
fn click_square(scale: f32) -> RECT {
    let half = (20.0 * scale).round() as i32;
    let (x, y) = (CLICK_X.load(Ordering::Relaxed), CLICK_Y.load(Ordering::Relaxed));
    RECT { left: x - half, top: y - half, right: x + half, bottom: y + half }
}

fn ui_layer() -> HWND {
    HWND(UI_LAYER.load(Ordering::Relaxed) as *mut c_void)
}

/// Opção a mais para os menus do dock: sem a animação do Windows quando o Bloco anima eles.
pub fn menu_flags() -> TRACK_POPUP_MENU_FLAGS {
    if block_ui() { TPM_NOANIMATION } else { TRACK_POPUP_MENU_FLAGS(0) }
}

/// Efeito Bloco ligado: painéis e menus do dock também saem do ícone e voltam para ele.
pub fn block_ui() -> bool {
    block_on() && !ui_layer().is_invalid()
}

/// Painel do dock abrindo (`opening`: de `icon` até `win`) ou fechando (de `win` de volta a
/// `icon`), com a foto `px` (BGRA pré-multiplicado, `w`×`h`) no lugar dele. `done` roda no fim
/// (abrir: mostrar o painel de verdade). `false` = não animou (aí `done` não é chamado).
#[allow(clippy::too_many_arguments)]
pub fn ui_morph(opening: bool, win: RECT, icon: RECT, w: usize, h: usize, px: Vec<u32>, radius: f32, done: Option<Box<dyn FnOnce()>>) -> bool {
    if !block_ui() || w == 0 || h == 0 || px.len() != w * h {
        return false;
    }
    let Some(mut m) = Morph::new(HWND::default(), opening, win, icon, Some(Img { w, h, px }), radius) else { return false };
    m.own = true;
    m.img_at = -1.0;
    ui_start(m, done);
    true
}

/// Põe `m` na janela de interface (a que estava lá termina na hora) e entrega à thread da
/// animação: os quadros saem no ritmo da tela, longe das mensagens do dock (antes, pelo dock,
/// vinham fora de compasso: 2 ms, 31 ms, 6 ms...).
fn ui_start(mut m: Morph, done: Option<Box<dyn FnOnce()>>) {
    ui_finish();
    let tid = ANIM_THREAD.load(Ordering::Acquire);
    if tid == 0 {
        if let Some(f) = done {
            f();
        }
        return;
    }
    m.layer = ui_layer();
    m.make_mips();
    m.draw(0.0, 1.0);
    let id = UI_GEN.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    UI_DONE.with(|d| *d.borrow_mut() = done);
    let raw = Box::into_raw(Box::new(SendJob(Job::Morph(m))));
    if unsafe { PostThreadMessageW(tid, WM_UI_JOB, WPARAM(id as usize), LPARAM(raw as isize)) }.is_err() {
        drop(unsafe { Box::from_raw(raw) });
        ui_finish();
    }
}

/// Roda o `done` da animação de interface (mostra o painel de verdade).
fn ui_finish() {
    let done = UI_DONE.with(|d| d.borrow_mut().take());
    if let Some(f) = done {
        f();
    }
}

/// Menu do próprio dock abrindo ou fechando: sai do ponto do clique e volta para ele.
unsafe extern "system" fn on_menu(_: HWINEVENTHOOK, event: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    if event == EVENT_SYSTEM_MENUPOPUPSTART {
        let depth = MENU_DEPTH.get() + 1;
        MENU_DEPTH.set(depth);
        if depth == 1 && block_ui() {
            unsafe { menu_open(hwnd) };
        }
    } else if event == EVENT_SYSTEM_MENUPOPUPEND {
        let depth = MENU_DEPTH.get().saturating_sub(1);
        MENU_DEPTH.set(depth);
        if depth > 0 {
            return;
        }
        let Some(ms) = MENU.with(|m| m.borrow_mut().take()) else { return };
        if !block_ui() {
            return;
        }
        if let Some(mut m) = Morph::new(HWND::default(), false, ms.rect, ms.icon, Some(ms.img), ms.radius) {
            m.own = true;
            ui_start(m, None);
        }
    }
}

unsafe fn menu_open(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        // Já em camadas (o Windows animando ele): deixa como está.
        if ex as u32 & WS_EX_LAYERED.0 != 0 {
            return;
        }
        let Some(shot) = snapshot_with(hwnd, 0) else { return };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
        if SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA).is_err() {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
            return;
        }
        let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let half = (16.0 * scale).round() as i32;
        let icon = RECT { left: pt.x - half, top: pt.y - half, right: pt.x + half, bottom: pt.y + half };
        let radius = 8.0 * scale;
        let copy = Img { w: shot.w, h: shot.h, px: shot.px.clone() };
        let Some(mut m) = Morph::new(hwnd, true, shot.rect, icon, Some(Img { w: shot.w, h: shot.h, px: shot.px }), radius) else {
            unhide(hwnd, ex);
            return;
        };
        m.hidden_ex = Some(ex);
        m.img_at = -1.0;
        MENU.with(|mm| *mm.borrow_mut() = Some(MenuShot { rect: shot.rect, icon, img: copy, radius }));
        ui_start(m, None);
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    /// Maximizada, minimizada sem foto (sem foco) e de app que já usa WS_EX_LAYERED: volta animada e
    /// termina opaca, com o estilo de antes. `target/prova/ap` como APPDATA.
    #[test]
    #[ignore]
    fn maximizada_volta_animada() {
        crate::animcfg::set_who(crate::animcfg::Who::Lumina);
        init();
        let pump = |ms: u64| unsafe {
            let t = Instant::now();
            let mut msg = MSG::default();
            while t.elapsed().as_millis() < ms as u128 {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        let mut seen = Vec::new();
        for kind in ["comum", "camada", "cheia"] {
            let mut child = std::process::Command::new("python").args(["target/prova/maxi.py", kind]).spawn().unwrap();
            let mut win = HWND::default();
            for _ in 0..40 {
                pump(100);
                if let Ok(h) = unsafe { FindWindowW(None, w!("maximizada do Lumina")) } {
                    win = h;
                    break;
                }
            }
            pump(700);
            let ex = unsafe { GetWindowLongPtrW(win, GWL_EXSTYLE) };
            for photo in [true, false] {
                pump(700);
                if !photo {
                    *CACHE.lock().unwrap() = None;
                    SHOTS.with(|s| s.borrow_mut().clear());
                }
                let _ = unsafe { ShowWindow(win, SW_MINIMIZE) };
                pump(600);
                let parked = PARKED.lock().unwrap().iter().any(|(h, _)| *h == win.0 as isize);
                let _ = unsafe { ShowWindow(win, SW_RESTORE) };
                pump(80);
                let moving = busy();
                pump(600);
                let same = unsafe { GetWindowLongPtrW(win, GWL_EXSTYLE) } == ex && can_fade(win, ex);
                seen.push((kind, photo, parked, moving, same, unsafe { IsZoomed(win) }.as_bool()));
            }
            let _ = child.kill();
            let _ = child.wait();
            pump(200);
        }
        shutdown();
        println!("(tipo, com foto, preparada, animou, devolvida igual, maximizada): {seen:?}");
        assert!(seen.iter().all(|s| s.2 && s.3 && s.4 && s.5));
    }

    /// O clique no ícone do dock com a janela de outro programa (`target/prova/janela.py`): a foto tem de
    /// cobrir a janela antes de ela sumir. `target/prova/ap` como APPDATA.
    #[test]
    #[ignore]
    fn clique_no_dock_cobre_a_janela() {
        crate::animcfg::set_who(crate::animcfg::Who::Lumina);
        init();
        let pump = |ms: u64| unsafe {
            let t = Instant::now();
            let mut msg = MSG::default();
            while t.elapsed().as_millis() < ms as u128 {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        let mut child = std::process::Command::new("python").arg("target/prova/janela.py").spawn().unwrap();
        let mut win = HWND::default();
        for _ in 0..40 {
            pump(100);
            if let Ok(h) = unsafe { FindWindowW(None, w!("teste do Lumina")) } {
                win = h;
                break;
            }
        }
        assert!(!win.is_invalid());
        pump(700);
        let mut bad = 0;
        for _ in 0..3 {
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::SwitchToThisWindow(win, true);
            }
            pump(700);
            println!("em foco {}, ocupado {}, ligado {}", unsafe { GetForegroundWindow() } == win, busy(), on());
            let t = Instant::now();
            capture(win);
            println!("foto {:.0} ms, pronta {}", t.elapsed().as_secs_f32() * 1000.0, PENDING.with(|p| p.borrow().is_some()));
            cover_now(win);
            let seen = unsafe { IsWindowVisible(overlay()) }.as_bool();
            let _ = unsafe { ShowWindow(win, SW_MINIMIZE) };
            let after = unsafe { IsWindowVisible(overlay()) }.as_bool();
            let pending = PENDING.with(|p| p.borrow().is_some());
            println!("cobriu {seen}, ainda depois de minimizar {after}, foto ainda à espera {pending}");
            bad += (!seen) as u32;
            pump(600);
        }
        // Botão desenhado pelo app: logo abaixo da barra de título já é HTCLIENT.
        let _ = std::fs::remove_file(learned_file());
        let mut covered = Vec::new();
        for _ in 0..3 {
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::SwitchToThisWindow(win, true);
            }
            pump(700);
            let r = unsafe { frame_rect(win) }.unwrap();
            let ev = MSLLHOOKSTRUCT { pt: POINT { x: r.right - 100, y: r.top + 38 }, ..Default::default() };
            let lp = LPARAM(&ev as *const _ as isize);
            unsafe {
                let root = GetAncestor(WindowFromPoint(ev.pt), GA_ROOT);
                let mut hit = 0usize;
                let ok = SendMessageTimeoutW(root, WM_NCHITTEST, WPARAM(0), LPARAM((ev.pt.x as u16 as isize) | ((ev.pt.y as u16 as isize) << 16)), SMTO_ABORTIFHUNG, 30, Some(&mut hit)).0;
                let mut c = [0u16; 32];
                let n = GetClassNameW(root, &mut c) as usize;
                println!("alvo certo {}, classe {}, resposta {ok}, lugar {hit}", root == win, String::from_utf16_lossy(&c[..n]));
                println!("ligado {}, ocupado {}", on(), busy());
            }
            unsafe { mouse_proc(HC_ACTION as i32, WPARAM(WM_LBUTTONDOWN as usize), lp) };
            pump(80);
            unsafe { mouse_proc(HC_ACTION as i32, WPARAM(WM_LBUTTONUP as usize), lp) };
            pump(15);
            covered.push(unsafe { IsWindowVisible(overlay()) }.as_bool());
            let _ = unsafe { ShowWindow(win, SW_MINIMIZE) };
            pump(600);
        }
        // A volta: por fora do dock (Alt+Tab), pelo dock e com o dock travado.
        let layered = || unsafe { GetWindowLongPtrW(win, GWL_EXSTYLE) } as u32 & WS_EX_LAYERED.0 != 0;
        let mut back = Vec::new();
        for way in 0..3 {
            pump(300);
            let hidden = layered();
            let ours = PARKED.lock().unwrap().iter().any(|(h, _)| *h == win.0 as isize);
            println!("volta {way}: escondida {hidden}, por este processo {ours}");
            if way == 1 {
                crate::apps::focus_window(win);
            } else {
                unsafe { windows::Win32::UI::WindowsAndMessaging::SwitchToThisWindow(win, true) };
            }
            if way == 2 {
                std::thread::sleep(std::time::Duration::from_millis(900));
                back.push((hidden, layered()));
                break;
            }
            pump(60);
            let moving = busy();
            pump(500);
            // Escondida pelo dock instalado, que roda junto: a animação é dele, não deste processo.
            back.push((hidden && (moving || !ours), layered()));
            capture(win);
            cover_now(win);
            let _ = unsafe { ShowWindow(win, SW_MINIMIZE) };
            pump(300);
        }
        println!("volta (escondida e animou, continuou transparente): {back:?}");
        assert_eq!(back, [(true, false); 3]);
        println!("botão do app, cobriu: {covered:?}; {}", std::fs::read_to_string(learned_file()).unwrap_or_default());
        let _ = child.kill();
        shutdown();
        assert_eq!(bad, 0);
        assert_eq!(covered, [false, true, true], "aprende na primeira");
    }

    /// Filma uma janela nossa minimizando: nada pode sumir e voltar. `target/prova/ap` como APPDATA.
    #[test]
    #[ignore]
    fn minimizar_nao_pisca() {
        use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, CreateSolidBrush, GetDC, GetPixel, ReleaseDC};
        let _ = COLOR_WINDOW;
        crate::animcfg::set_who(crate::animcfg::Who::Windows);
        init();
        crate::animcfg::set_who(crate::animcfg::Who::Lumina);
        let pump = |ms: u64| unsafe {
            let t = Instant::now();
            let mut msg = MSG::default();
            while t.elapsed().as_millis() < ms as u128 {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        let rect = RECT { left: 60, top: 80, right: 360, bottom: 300 };
        let win = unsafe {
            let module = GetModuleHandleW(None).unwrap();
            let wc = WNDCLASSW { lpfnWndProc: Some(anim_proc), hInstance: module.into(), lpszClassName: w!("LuminaPisca"), hbrBackground: CreateSolidBrush(COLORREF(0x00FF00FF)), ..Default::default() };
            RegisterClassW(&wc);
            CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("LuminaPisca"), w!(""), WS_POPUP, rect.left, rect.top, 300, 220, None, None, Some(module.into()), None).unwrap()
        };
        // Quantas vezes o meio da janela deixou de ser rosa e voltou (o bloco encolhe para longe dele).
        let film = |hide: &dyn Fn()| {
            unsafe {
                let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
            }
            pump(250);
            let stop = Arc::new(AtomicBool::new(false));
            let s = stop.clone();
            let cam = std::thread::spawn(move || {
                let mut seen: Vec<(bool, f32)> = Vec::new();
                let t = Instant::now();
                unsafe {
                    let dc = GetDC(None);
                    while !s.load(Ordering::Relaxed) {
                        let c = GetPixel(dc, 80, 100).0;
                        let pink = c & 0xFF > 180 && (c >> 16) & 0xFF > 180 && (c >> 8) & 0xFF < 80;
                        if seen.last().is_none_or(|l| l.0 != pink) {
                            seen.push((pink, t.elapsed().as_secs_f32() * 1000.0));
                        }
                    }
                    ReleaseDC(None, dc);
                }
                seen
            });
            pump(40);
            hide();
            pump(500);
            stop.store(true, Ordering::Relaxed);
            cam.join().unwrap()
        };
        let take = || PENDING.with(|p| p.borrow_mut().take());
        let shot = || {
            let px = vec![0xFFFF_00FFu32; 300 * 220];
            PENDING.with(|p| *p.borrow_mut() = build(Shot { hwnd: win, w: 300, h: 220, px, rect }, fallback_target()).map(Pending::Ready));
        };
        let blinks = |seen: &[(bool, f32)]| seen.iter().skip(1).filter(|s| s.0).count();
        let (mut old, mut new) = (0, 0);
        for _ in 0..4 {
            old += blinks(&film(&|| {
                shot();
                let _ = unsafe { ShowWindow(win, SW_HIDE) };
                // O aviso do Windows chega 15 a 31 ms depois.
                std::thread::sleep(std::time::Duration::from_millis(25));
                if let Some(p) = take() {
                    start(p, false);
                }
            }));
            let seen = film(&|| {
                shot();
                cover_now(win);
                assert!(unsafe { IsWindowVisible(overlay()) }.as_bool(), "a foto cobre antes");
                let _ = unsafe { ShowWindow(win, SW_HIDE) };
                std::thread::sleep(std::time::Duration::from_millis(25));
                if let Some(p) = take() {
                    start(p, true);
                }
            });
            assert!(seen.first().is_some_and(|s| s.0) && seen.last().is_some_and(|s| !s.0), "filmou a janela e ela saiu: {seen:?}");
            new += blinks(&seen);
        }
        shutdown();
        unsafe {
            let _ = DestroyWindow(win);
        }
        println!("piscou: antes {old} de 4, agora {new} de 4");
        assert_eq!(new, 0);
    }


    #[test]
    fn lista_de_transparentes_vai_e_volta() {
        assert_eq!(read_parked("123 256\nlixo\n77 x\n-5 0\n"), [(123, 256), (-5, 0)]);
    }

    #[test]
    fn botao_aprendido_vale_so_para_ele() {
        let l = read_learned("c:\\a=b\\discord.exe=70,12\nlixo\nx.exe=a,b\n");
        assert_eq!(l.len(), 1);
        let min = l["c:\\a=b\\discord.exe"];
        assert!(same_button(min, (62, 20)), "outro ponto do mesmo botão");
        assert!(!same_button(min, (42, 12)), "maximizar, ao lado");
    }

    #[test]
    fn botoes_do_proprio_app_ficam_no_canto() {
        let r = RECT { left: 100, top: 50, right: 1100, bottom: 700 };
        let at = |x, y| own_buttons(r, POINT { x, y }, 1.0);
        assert!(at(1100 - 115, 60), "minimizar largo");
        assert!(at(1100 - 70, 60), "minimizar estreito (Discord)");
        assert!(!at(1100 - 15, 60), "fechar");
        assert!(!at(600, 60) && !at(1100 - 70, 300), "resto da janela");
    }


    #[test]
    fn foto_guardada_volta_igual() {
        let img = || super::Img { w: 640, h: 400, px: (0..640 * 400u32).map(|i| 0xFF00_0000 | (i / 50)).collect() };
        let mut raw = super::Kept::new(img());
        assert!(raw.take().unwrap().px == img().px);
        assert!(raw.take().is_none(), "já entregue");
        let mut small = super::Kept::new(img());
        small.shrink();
        assert!(small.packed.is_some() && small.px.is_empty());
        assert!(small.open().unwrap().px == img().px);
    }

    /// Custo de desenhar a animação de abrir uma janela 1000×700 (60 quadros), normal e leve.
    /// `cargo test --release bench_morph -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_morph() {
        let (w, h) = (1000usize, 700usize);
        let px: Vec<u32> = (0..w * h).map(|i| 0xFF00_0000 | (i as u32 * 2654435761) >> 8).collect();
        let win = RECT { left: 400, top: 150, right: 1400, bottom: 850 };
        let icon = RECT { left: 880, top: 1000, right: 928, bottom: 1048 };
        for light in [false, true] {
            let mut m = Morph::new(HWND::default(), true, win, icon, Some(Img { w, h, px: px.clone() }), 8.0).unwrap();
            m.img_at = -1.0;
            m.light = light;
            m.make_mips();
            let t0 = Instant::now();
            for i in 0..60 {
                m.draw(i as f32 / 60.0, 1.0);
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            println!("{}: {:.1} ms para 60 quadros ({:.2} ms/quadro)", if light { "leve" } else { "normal" }, ms, ms / 60.0);
        }
    }

    #[test]
    #[ignore]
    fn bench_parts() {
        let (w, h) = (1600usize, 900usize);
        let px: Vec<u32> = (0..w * h).map(|i| 0xFF00_0000 | (i as u32 * 2654435761) >> 8).collect();
        let win = RECT { left: 100, top: 100, right: 100 + w as i32, bottom: 100 + h as i32 };
        let icon = RECT { left: 880, top: 1100, right: 928, bottom: 1148 };
        let mut m = Morph::new(HWND::default(), true, win, icon, Some(Img { w, h, px }), 8.0).unwrap();
        m.img_at = -1.0;
        m.make_mips();
        println!("perfil: {:?} mola={}", m.prof.open_ms, m.prof.spring);
        for (t, light) in [(6.0f32 / 40.0, false), (0.5, false), (0.8, false), (0.95, false), (0.5, true), (0.8, true)] {
            m.light = light;
            let shutter = SHUTTER_FRAMES * if light { 0.0 } else { m.prof.blur } / 60.0 / m.duration;
            let (a, b) = (m.shape(m.progress(t)), m.shape(m.progress(t - shutter)));
            let moved = [a.l - b.l, a.t - b.t, a.r - b.r, a.b - b.b].iter().fold(0.0f32, |x, d| x.max(d.abs()));
            print!("leve={light} movido={moved:.1}px ");
            let t0 = Instant::now();
            let mut acc = 0.0;
            for i in 0..96 {
                acc += m.shape(m.progress(t - 0.001 * i as f32)).l;
            }
            let shp = t0.elapsed().as_secs_f64() * 1000.0;
            let t1 = Instant::now();
            for _ in 0..10 {
                m.draw(t, 1.0);
            }
            let dr = t1.elapsed().as_secs_f64() * 100.0;
            let [l, tt, r, b] = m.dirty.get();
            println!("t={t:.2}: 96 formas {shp:.3} ms ({acc:.0}), desenho {dr:.2} ms, área {}×{}", r - l, b - tt);
        }
    }

    unsafe extern "system" fn bench_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    /// Quadro completo numa janela em camadas de verdade (fora da tela): desenho, envio (ULW) e
    /// espera do compositor, janela 1600×900.
    /// `cargo test --release bench_present -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_present() {
        let (w, h) = (1600usize, 900usize);
        let px: Vec<u32> = (0..w * h).map(|i| 0xFF00_0000 | (i as u32 * 2654435761) >> 8).collect();
        let (x0, y0) = (-4000, 100);
        let win = RECT { left: x0, top: y0, right: x0 + w as i32, bottom: y0 + h as i32 };
        let icon = RECT { left: x0 + 780, top: y0 + 1000, right: x0 + 828, bottom: y0 + 1048 };
        let layer = unsafe {
            let module = GetModuleHandleW(None).unwrap();
            let class = w!("ArcDockBench");
            let wc = WNDCLASSW { lpfnWndProc: Some(bench_proc), hInstance: module.into(), lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            CreateWindowExW(ex, class, class, WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None).unwrap()
        };
        for light in [false, true] {
            let mut m = Morph::new(HWND::default(), true, win, icon, Some(Img { w, h, px: px.clone() }), 8.0).unwrap();
            m.img_at = -1.0;
            m.light = light;
            m.layer = layer;
            m.own = true;
            m.make_mips();
            m.draw(0.0, 1.0);
            m.present();
            unsafe {
                let _ = ShowWindow(layer, SW_SHOWNOACTIVATE);
            }
            let (mut d, mut p, mut f) = (0.0f64, 0.0f64, 0.0f64);
            let all = Instant::now();
            let n = 40;
            for i in 1..=n {
                let t0 = Instant::now();
                m.step(i as f32 / n as f32);
                let t1 = Instant::now();
                m.present();
                let t2 = Instant::now();
                wait_frame();
                let t3 = Instant::now();
                d += (t1 - t0).as_secs_f64();
                p += (t2 - t1).as_secs_f64();
                f += (t3 - t2).as_secs_f64();
            }
            let total = all.elapsed().as_secs_f64();
            let k = 1000.0 / n as f64;
            println!(
                "{}: {:.1} quadros/s | desenho {:.2} ms, envio {:.2} ms, espera {:.2} ms por quadro",
                if light { "leve" } else { "normal" },
                n as f64 / total,
                d * k,
                p * k,
                f * k
            );
            unsafe {
                let _ = ShowWindow(layer, SW_HIDE);
            }
        }
    }
}

// --- Restaurar pelo dock sem piscar --------------------------------------------------------

/// Retângulo visível da janela (sem a borda invisível).
unsafe fn frame_rect(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut c_void, size_of::<RECT>() as u32) }.ok()?;
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// Guarda a foto da janela que está minimizando (para o bloco voltar já com ela).
fn remember(hwnd: HWND, img: Img) {
    let kept = Arc::new(Mutex::new(Kept::new(img)));
    let later = Arc::downgrade(&kept);
    // Compacta depois da animação, que precisa do processador agora.
    crate::bg::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(800));
        if let Some(kept) = later.upgrade()
            && let Ok(mut kept) = kept.lock()
        {
            kept.shrink();
        }
    });
    SHOTS.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|(h, _)| *h != hwnd.0 as isize);
        if s.len() >= MAX_SHOTS {
            s.remove(0);
        }
        s.push((hwnd.0 as isize, kept));
    });
}

/// O dock vai restaurar `hwnd` (minimizada): deixa transparente antes, para ela não aparecer
/// inteira por um instante antes de o bloco começar. Se não aparecer logo, volta ao normal.
pub fn prepare_restore(hwnd: HWND) {
    if !block_on() || overlay().is_invalid() || busy() {
        return;
    }
    unsafe {
        if !IsIconic(hwnd).as_bool() {
            return;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if !can_fade(hwnd, ex) {
            return;
        }
        if let Some((h, old)) = PREHIDDEN.take() {
            unhide(HWND(h as *mut c_void), old);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
        if SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA).is_err() {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
            return;
        }
        let _ = std::fs::write(hidden_file(), format!("{} {ex}", hwnd.0 as isize));
        PREHIDDEN.set(Some((hwnd.0 as isize, ex)));
        SetTimer(Some(overlay()), TIMER_PREHIDE, PREHIDE_MS, None);
    }
}
