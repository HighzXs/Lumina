//! Tecla Windows sozinha abre o lançador em vez do menu Iniciar. Win com outra tecla (Win+E,
//! Win+D...) segue normal, e o Ctrl+Esc continua abrindo o Iniciar do Windows.
//!
//! Com uma janela de administrador em foco o Windows não entrega as teclas ao gancho, e o Iniciar
//! abre. Aí quem age é [`foreground`]: o Iniciar tomou o foco de um programa desses, então o lançador
//! abre por cima (e o Iniciar, sem foco, se fecha).

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_LWIN,
    VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, FindWindowW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, PeekMessageW,
    PostMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
    WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};
use windows::core::w;

/// Tecla sem uso: apertada junto com a Win, o Windows não abre o Iniciar ao soltar.
const MASK: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

/// Thread do gancho (0 = desligado; u32::MAX = subindo).
static THREAD: AtomicU32 = AtomicU32::new(0);
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
/// Outra tecla foi apertada com a Win segurada.
static COMBO: AtomicBool = AtomicBool::new(false);

/// Liga ou desliga o gancho conforme a opção (no início e quando ela muda).
pub fn config_changed() {
    if !crate::config::win_key_launcher() || crate::gamemode::cuts().winkey {
        let tid = THREAD.swap(0, Ordering::AcqRel);
        if tid != 0 && tid != u32::MAX {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    } else if THREAD.compare_exchange(0, u32::MAX, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        std::thread::spawn(hook_thread);
    }
}

/// Gancho numa thread só dele: responde na hora mesmo com o dock ocupado desenhando.
fn hook_thread() {
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE); // cria a fila antes de publicar o id
        if THREAD.compare_exchange(u32::MAX, GetCurrentThreadId(), Ordering::AcqRel, Ordering::Acquire).is_err() {
            return; // desligado enquanto subia
        }
        let module = GetModuleHandleW(None).ok().map(Into::into);
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_proc), module, 0);
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
        if let Ok(h) = hook {
            let _ = UnhookWindowsHookEx(h);
        }
    }
}

unsafe extern "system" fn key_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32 {
            let vk = (*(lp.0 as *const KBDLLHOOKSTRUCT)).vkCode as u16;
            let win = vk == VK_LWIN.0 || vk == VK_RWIN.0;
            match wp.0 as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN if win => {
                    // A Win repete enquanto segurada: só o primeiro aperto conta.
                    if !WIN_DOWN.swap(true, Ordering::Relaxed) {
                        COMBO.store(false, Ordering::Relaxed);
                    }
                }
                WM_KEYUP | WM_SYSKEYUP if win => {
                    if WIN_DOWN.swap(false, Ordering::Relaxed) && !COMBO.load(Ordering::Relaxed) {
                        // Segura o soltar e reenvia depois da máscara: injetada aqui a máscara
                        // chegaria depois do soltar, e o Iniciar já teria aberto.
                        release_masked(VIRTUAL_KEY(vk));
                        open_launcher();
                        return LRESULT(1);
                    }
                }
                WM_KEYDOWN | WM_SYSKEYDOWN if vk != MASK.0 && WIN_DOWN.load(Ordering::Relaxed) => {
                    COMBO.store(true, Ordering::Relaxed);
                }
                _ => {}
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

/// Aperta e solta a tecla sem uso e só então solta a Win: para o Windows ela não estava "sozinha".
fn release_masked(win: VIRTUAL_KEY) {
    let key = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } },
    };
    let seq = [key(MASK, KEYBD_EVENT_FLAGS(0)), key(MASK, KEYEVENTF_KEYUP), key(win, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY)];
    unsafe {
        SendInput(&seq, size_of::<INPUT>() as i32);
    }
}

/// Janela de administrador que estava em foco (0 = a última em foco não era de administrador).
static ADMIN: AtomicIsize = AtomicIsize::new(0);
/// A do Iniciar que o lançador cobriu, e a de administrador de antes dela.
static COVERED: AtomicIsize = AtomicIsize::new(0);
static BEFORE: AtomicIsize = AtomicIsize::new(0);

/// Programa do menu Iniciar (no Windows 11 o foco vai para a busca, que é outro processo).
fn is_start(exe: &str) -> bool {
    let name = exe.rsplit('\\').next().unwrap_or(exe);
    ["StartMenuExperienceHost.exe", "SearchHost.exe"].iter().any(|n| name.eq_ignore_ascii_case(n))
}

/// A janela em foco mudou (gancho do dock).
pub fn foreground(hwnd: HWND) {
    let on = THREAD.load(Ordering::Acquire);
    if on == 0 || on == u32::MAX || hwnd.is_invalid() || crate::elevate::is_elevated() {
        return;
    }
    let mut pid = 0;
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 || pid == std::process::id() {
        return;
    }
    let admin = ADMIN.load(Ordering::Relaxed);
    if admin == 0 || !is_start(&crate::apps::process_path(pid)) {
        ADMIN.store(if crate::elevate::above_us(pid) { hwnd.0 as isize } else { 0 }, Ordering::Relaxed);
        return;
    }
    ADMIN.store(0, Ordering::Relaxed);
    COVERED.store(hwnd.0 as isize, Ordering::Relaxed);
    BEFORE.store(admin, Ordering::Relaxed);
    // Uma tecla nossa agora conta como a última entrada: o Windows deixa o lançador pegar o foco.
    let tap = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: MASK, dwFlags: flags, ..Default::default() } },
    };
    unsafe { SendInput(&[tap(KEYBD_EVENT_FLAGS(0)), tap(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32) };
    if !crate::panel::is_open("launcher") {
        open_launcher();
    }
}

/// Para onde o foco volta ao fechar um painel: nunca para o Iniciar que o lançador cobriu.
pub fn back_to(prev: HWND) -> HWND {
    // Vale uma vez: o Iniciar usa sempre a mesma janela, e da próxima ele pode ter sido aberto de propósito.
    if !prev.is_invalid() && COVERED.compare_exchange(prev.0 as isize, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        HWND(BEFORE.load(Ordering::Relaxed) as *mut std::ffi::c_void)
    } else {
        prev
    }
}

fn open_launcher() {
    unsafe {
        // Os docks são recriados (monitores, configurações): procura a janela na hora.
        if let Ok(dock) = FindWindowW(w!("Lumina"), None) {
            let _ = PostMessageW(Some(dock), crate::WM_LAUNCHER, WPARAM(0), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconhece_o_iniciar() {
        assert!(is_start(r"C:\Windows\SystemApps\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\StartMenuExperienceHost.exe"));
        assert!(is_start(r"C:\Windows\SystemApps\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\searchhost.exe"));
        assert!(!is_start(r"C:\Windows\explorer.exe") && !is_start(""));
    }

    #[test]
    fn foco_volta_para_o_programa_e_nao_para_o_iniciar() {
        let w = |n: isize| HWND(n as *mut std::ffi::c_void);
        COVERED.store(7, Ordering::Relaxed);
        BEFORE.store(9, Ordering::Relaxed);
        assert_eq!(back_to(w(7)), w(9));
        assert_eq!(back_to(w(5)), w(5));
        assert_eq!(back_to(w(0)), w(0));
    }

    #[test]
    fn sabe_quem_roda_acima_da_gente() {
        assert!(!crate::elevate::above_us(std::process::id()));
        // O processo System nunca abre o token para um programa comum.
        assert!(crate::elevate::is_elevated() || crate::elevate::above_us(4));
    }
}
