//! Modo jogo: com um jogo na tela, o dock solta tudo que pode atrapalhar (ganchos globais de
//! teclado e mouse, ganchos de janela, leituras de tela, plano de fundo, desfoque) e devolve a
//! RAM. Volta sozinho quando o jogo sai da frente. Cada corte é uma opção `game_*`.
//!
//! Como descobre o jogo:
//! - o WebDark avisa o PID ([`MSG_GAME`], repetido a cada poucos segundos; sem repetição o aviso
//!   vence em [`LEASE`], então um WebDark fechado ou travado não deixa o dock preso);
//! - sem o WebDark: tela cheia exclusiva (Direct3D) ou um app em tela cheia numa pasta de jogos.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HWND, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    PROCESS_QUERY_LIMITED_INFORMATION, ProcessPowerThrottling, QueryFullProcessImageNameW, SetPriorityClass,
    SetProcessInformation, SetProcessWorkingSetSize,
};
use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, RegisterWindowMessageW,
};
use windows::core::{PWSTR, w};

/// Mensagens registradas (o número vem do Windows: um dock antigo simplesmente ignora).
pub static MSG_GAME: AtomicU32 = AtomicU32::new(0);
pub static MSG_QUERY: AtomicU32 = AtomicU32::new(0);
pub static MSG_RELOAD: AtomicU32 = AtomicU32::new(0);

/// Sem aviso novo do WebDark por este tempo, o aviso deixa de valer.
pub const LEASE: Duration = Duration::from_secs(15);
/// O jogo precisa ficar fora da tela este tempo para o dock voltar (alt-tab rápido não liga e desliga).
const LINGER: Duration = Duration::from_secs(4);

static ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
struct Watch {
    /// PID avisado pelo WebDark e quando.
    signal: Option<(u32, Instant)>,
    /// Janela do jogo (como número) e última vez que ele estava na tela.
    window: isize,
    seen: Option<Instant>,
}

static WATCH: Mutex<Watch> = Mutex::new(Watch { signal: None, window: 0, seen: None });

/// O que cortar agora (tudo falso fora do jogo).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Cuts {
    /// Vidro de cor lisa, sem desfoque.
    pub solid: bool,
    /// Sem animação de minimizar (e sem os ganchos globais de mouse e teclado dela).
    pub anim: bool,
    /// Barra do topo parada (CPU/RAM, música, uso, cor do app).
    pub bar: bool,
    /// Tecla Windows volta a abrir o Iniciar (sem o gancho global de teclado).
    pub winkey: bool,
    /// Plano de fundo animado parado em todos os monitores.
    pub wall: bool,
    /// Devolve a RAM e roda com prioridade menor.
    pub ram: bool,
}

pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub fn cuts() -> Cuts {
    if !active() {
        return Cuts::default();
    }
    use crate::config;
    Cuts {
        solid: config::game("solid"),
        anim: config::game("anim"),
        bar: config::game("bar"),
        winkey: config::game("winkey"),
        wall: config::game("wall"),
        ram: config::game("ram"),
    }
}

pub fn register_messages() {
    unsafe {
        MSG_GAME.store(RegisterWindowMessageW(w!("Lumina.Game")), Ordering::Release);
        MSG_QUERY.store(RegisterWindowMessageW(w!("Lumina.Query")), Ordering::Release);
        MSG_RELOAD.store(RegisterWindowMessageW(w!("Lumina.Reload")), Ordering::Release);
    }
}

/// Aviso do WebDark: `pid` do jogo, 0 = acabou.
pub fn signal(pid: WPARAM) {
    let Ok(mut w) = WATCH.lock() else { return };
    let pid = pid.0 as u32;
    w.signal = (pid != 0).then(|| (pid, Instant::now()));
}

/// Resposta a [`MSG_QUERY`]: bit 0 = entende os avisos, bit 1 = modo jogo ligado agora.
pub fn status() -> isize {
    1 | (active() as isize) << 1
}

fn leased(signal: Option<(u32, Instant)>, now: Instant) -> Option<u32> {
    signal.filter(|(_, at)| now.duration_since(*at) < LEASE).map(|(pid, _)| pid)
}

/// Pastas onde jogos costumam ser instalados (minúsculas).
pub fn game_path(path: &str) -> bool {
    const DIRS: [&str; 9] = [
        r"\steamapps\common\",
        r"\epic games\",
        r"\riot games\",
        r"\xboxgames\",
        r"\rockstar games\",
        r"\ubisoft game launcher\games\",
        r"\ea games\",
        r"\gog galaxy\games\",
        r"\roblox\versions\",
    ];
    DIRS.iter().any(|d| path.contains(d)) && !path.contains("launcher.exe") && !path.contains("wallpaper_engine")
}

pub fn exe_of(pid: u32) -> String {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 512];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(p);
        if ok { String::from_utf16_lossy(&buf[..n as usize]).to_lowercase() } else { String::new() }
    }
}

fn monitor_of(h: HWND) -> RECT {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
    }
    mi.rcMonitor
}

/// A janela cobre o monitor dela inteiro (sem contar a área de trabalho).
fn fills_monitor(h: HWND) -> bool {
    let mut class = [0u16; 16];
    let n = unsafe { GetClassNameW(h, &mut class) }.max(0) as usize;
    if matches!(String::from_utf16_lossy(&class[..n]).as_str(), "Progman" | "WorkerW") {
        return false;
    }
    let mut r = RECT::default();
    if unsafe { GetWindowRect(h, &mut r) }.is_err() {
        return false;
    }
    let m = monitor_of(h);
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}

/// Há um jogo na tela agora?
fn on_screen(w: &mut Watch, now: Instant) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
    let told = leased(w.signal, now);
    let is_game = !fg.0.is_null()
        && (told == Some(pid)
            || (fills_monitor(fg)
                && (unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN)
                    || game_path(&exe_of(pid)))));
    if is_game {
        w.window = fg.0 as isize;
        return true;
    }
    // Em foco outra coisa, mas noutro monitor, com o jogo ainda cobrindo o dele: segue valendo.
    let game = HWND(w.window as *mut std::ffi::c_void);
    w.window != 0
        && unsafe { IsWindow(Some(game)).as_bool() && !IsIconic(game).as_bool() }
        && fills_monitor(game)
        && monitor_of(game) != monitor_of(fg)
}

/// Reavalia (a cada segundo, na thread do `load.rs`). `true` = ligou ou desligou agora; o dock
/// aplica os cortes com [`process_cuts`] e o resto.
pub fn tick() -> bool {
    let now = Instant::now();
    let want = crate::config::game_mode() && {
        // Pergunta com a trava solta: com o PC no limite a resposta já levou 4,4 s, e o dock usa
        // a mesma trava para anotar o aviso do WebDark.
        let Ok(mut w) = WATCH.lock().map(|w| *w) else { return false };
        let on = if on_screen(&mut w, now) {
            w.seen = Some(now);
            true
        } else {
            let linger = w.seen.is_some_and(|t| now.duration_since(t) < LINGER);
            if !linger {
                w.window = 0;
            }
            linger
        };
        if let Ok(mut kept) = WATCH.lock() {
            (kept.window, kept.seen) = (w.window, w.seen);
        }
        on
    };
    let changed = want != ACTIVE.swap(want, Ordering::AcqRel);
    if changed {
        crate::log::line(if want { "modo jogo ligado" } else { "modo jogo desligado" });
    }
    changed
}

/// Prioridade e RAM do próprio dock. Só baixa a prioridade sem ganchos globais de teclado ou
/// mouse ligados: um gancho lento atrasaria as teclas do jogo.
pub fn process_cuts(c: Cuts) {
    let low = c.ram && c.winkey && c.anim;
    unsafe {
        let me = GetCurrentProcess();
        let _ = SetPriorityClass(me, if low { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS });
        // EcoQoS: o Windows usa os núcleos e o clock econômicos para o dock.
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: if low { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
            StateMask: if low { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
        };
        let _ = SetProcessInformation(
            me,
            ProcessPowerThrottling,
            &state as *const _ as *const std::ffi::c_void,
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
    dock_priority();
    if c.ram {
        trim();
    }
}

/// Prioridade da thread que chama (a do dock). Quase sempre ela só espera; na hora de responder,
/// passa à frente de quem está ocupando o processador. Com um jogo na tela, nunca além de um degrau.
pub fn dock_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_HIGHEST};
    let first = crate::config::dock_first() && !active();
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), if first { THREAD_PRIORITY_HIGHEST } else { THREAD_PRIORITY_ABOVE_NORMAL });
    }
}

/// Devolve ao Windows as páginas que o dock não está usando.
pub fn trim() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aviso_vence() {
        let t = Instant::now();
        assert_eq!(leased(Some((7, t)), t + Duration::from_secs(14)), Some(7));
        assert_eq!(leased(Some((7, t)), t + LEASE), None);
        assert_eq!(leased(None, t), None);
    }

    #[test]
    fn pasta_de_jogo() {
        assert!(game_path(r"d:\steam\steamapps\common\cs2\game\bin\win64\cs2.exe"));
        assert!(game_path(r"c:\riot games\valorant\live\shootergame\binaries\win64\valorant-win64-shipping.exe"));
        assert!(!game_path(r"c:\program files (x86)\steam\steam.exe"));
        assert!(!game_path(r"c:\program files\epic games\launcher\portal\binaries\win64\epicgameslauncher.exe"));
        assert!(!game_path(r"c:\program files\google\chrome\application\chrome.exe"));
    }
}
