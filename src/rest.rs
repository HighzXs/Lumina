//! Descanso do wallpaper: com o mouse parado alguns segundos em cima da área de trabalho, o dock, a
//! barra do topo e os ícones da área de trabalho daquele monitor saem da frente. Qualquer movimento ou
//! tecla traz tudo de volta. Janelas abertas não são tocadas.
//!
//! Os ícones são do Explorer: enquanto estão escondidos fica um arquivo em disco, para o vigia
//! (`guard.rs`) mostrá-los de novo se o dock morrer.

use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// Tempo parado antes de esconder (ms).
const AFTER: u32 = 5000;

/// Monitor em descanso (HMONITOR como número); 0 = nenhum.
static WHERE: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    /// Lista de ícones da área de trabalho que nós escondemos.
    static ICONS: Cell<Option<isize>> = const { Cell::new(None) };
}

/// O monitor está só com o wallpaper?
pub fn on(monitor: HMONITOR) -> bool {
    let at = WHERE.load(Ordering::Relaxed);
    at != 0 && at == monitor.0 as isize
}

/// Deve descansar? `idle`: tempo sem mouse nem teclado; `wall`: o cursor está sobre a área de
/// trabalho; `busy`: painel, menu ou animação do dock na tela, ou jogo.
fn due(enabled: bool, idle: u32, wall: bool, busy: bool) -> bool {
    enabled && wall && !busy && idle >= AFTER
}

/// Confere a cada tique da borda da tela. Barato: sai na primeira conta enquanto o PC está em uso.
pub fn tick(busy: impl FnOnce() -> bool) {
    let mut li = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    let idle = if unsafe { GetLastInputInfo(&mut li) }.as_bool() { unsafe { GetTickCount() }.wrapping_sub(li.dwTime) } else { 0 };
    let resting = WHERE.load(Ordering::Relaxed) != 0;
    if idle < AFTER && !resting {
        return;
    }
    let mut pt = POINT::default();
    let wall = unsafe { GetCursorPos(&mut pt) }.is_ok() && on_wallpaper(pt);
    let rest = due(crate::config::wallpaper_rest(), idle, wall, busy());
    if rest == resting {
        return;
    }
    let at = if rest { unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) }.0 as isize } else { 0 };
    WHERE.store(at, Ordering::Relaxed);
    if rest { hide_icons() } else { show_icons() }
    crate::topbar::rest_changed();
}

fn on_wallpaper(pt: POINT) -> bool {
    unsafe {
        let root = GetAncestor(WindowFromPoint(pt), GA_ROOT);
        let mut class = [0u16; 16];
        let n = GetClassNameW(root, &mut class).max(0) as usize;
        matches!(String::from_utf16_lossy(&class[..n]).as_str(), "Progman" | "WorkerW")
    }
}

/// Lista de ícones da área de trabalho (filha do Progman ou, em alguns Windows, de uma WorkerW).
fn icon_list() -> Option<HWND> {
    unsafe {
        let list = |top: HWND| {
            let view = FindWindowExW(Some(top), None, w!("SHELLDLL_DefView"), None).ok()?;
            FindWindowExW(Some(view), None, w!("SysListView32"), None).ok()
        };
        if let Some(l) = FindWindowW(w!("Progman"), None).ok().and_then(list) {
            return Some(l);
        }
        let mut after = None;
        while let Ok(h) = FindWindowExW(None, after, w!("WorkerW"), None) {
            if let Some(l) = list(h) {
                return Some(l);
            }
            after = Some(h);
        }
        None
    }
}

fn file() -> std::path::PathBuf {
    crate::apps::config_path().with_file_name("desktop_icons_hidden")
}

fn hide_icons() {
    // Já escondidos pelo usuário (botão direito > Exibir): não são nossos para mostrar depois.
    let Some(l) = icon_list().filter(|l| unsafe { IsWindowVisible(*l) }.as_bool()) else { return };
    if std::fs::write(file(), "").is_ok() {
        ICONS.set(Some(l.0 as isize));
        unsafe {
            let _ = ShowWindowAsync(l, SW_HIDE);
        }
    }
}

fn show_icons() {
    if ICONS.take().is_some() {
        restore();
    }
}

/// Mostra os ícones da área de trabalho se foi o dock que escondeu. Também na abertura, na saída e no vigia.
pub fn restore() {
    let f = file();
    if f.exists() {
        if let Some(l) = icon_list() {
            unsafe {
                let _ = ShowWindowAsync(l, SW_SHOWNA);
            }
        }
        let _ = std::fs::remove_file(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_descansa_parado_no_wallpaper() {
        assert!(due(true, AFTER, true, false));
        assert!(!due(true, AFTER - 1, true, false), "ainda mexendo");
        assert!(!due(true, 60_000, false, false), "mouse em cima de um app");
        assert!(!due(true, 60_000, true, true), "painel ou menu aberto");
        assert!(!due(false, 60_000, true, false), "opção desligada");
    }
}
