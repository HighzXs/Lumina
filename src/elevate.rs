//! Lumina aberta como administrador (para alcançar ícones de apps que rodam como admin).
//!
//! Elevada, o Windows (UIPI) passa a barrar as mensagens dos programas comuns para as janelas
//! dela, e tudo que ela abre herdaria o admin. Aqui ficam as duas correções: liberar as mensagens
//! que precisam chegar ([`allow_messages`]) e abrir programas pelo Explorer, sem admin ([`open`]).
//! Sem elevação, nada muda: [`open`] é um `ShellExecuteW` comum.

use std::sync::OnceLock;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, CoInitializeEx, COINIT_APARTMENTTHREADED, IDispatch, IServiceProvider};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP,
    SWFO_NEEDDISPATCH, ShellExecuteW, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilter, MSGFLT_ADD, RegisterWindowMessageW, SW_SHOWNORMAL, WM_APP, WM_CLOSE, WM_COPYDATA,
};
use windows::core::{BSTR, HSTRING, Interface, PCWSTR, w};

/// `true` se este processo está elevado.
pub fn is_elevated() -> bool {
    static ELEVATED: OnceLock<bool> = OnceLock::new();
    *ELEVATED.get_or_init(|| unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut info = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut info as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && info.TokenIsElevated != 0
    })
}

/// O processo `pid` roda como administrador e este não? (Aí o Windows esconde de nós o teclado dele.)
pub fn above_us(pid: u32) -> bool {
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if is_elevated() {
        return false;
    }
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return true };
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok();
        let _ = CloseHandle(process);
        // Um programa comum nem consegue abrir o token de um administrador.
        if !opened {
            return true;
        }
        let mut info = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(token, TokenElevation, Some(&mut info as *mut _ as *mut _), size_of::<TOKEN_ELEVATION>() as u32, &mut len).is_ok();
        let _ = CloseHandle(token);
        ok && info.TokenIsElevated != 0
    }
}

/// Deixa chegar, vindas de programas comuns: os ícones da bandeja (`WM_COPYDATA`), os avisos da
/// barra reservada do Explorer (`WM_APP + 1` e `appbar`), o pedido de fechar e as mensagens
/// registradas que a Lumina entende. Vale para o processo inteiro; sem elevação não faz nada.
pub fn allow_messages(appbar: &[u32]) {
    if !is_elevated() {
        return;
    }
    unsafe {
        let registered = [w!("TaskbarCreated"), w!("SHELLHOOK"), w!("Lumina.Game"), w!("Lumina.Query"), w!("Lumina.Reload")]
            .map(|n| RegisterWindowMessageW(n));
        for msg in [WM_COPYDATA, WM_CLOSE, WM_APP + 1].into_iter().chain(registered).chain(appbar.iter().copied()) {
            if ChangeWindowMessageFilter(msg, MSGFLT_ADD).is_err() {
                crate::log::line(&format!("admin: não liberei a mensagem {msg:#x}"));
            }
        }
    }
}

/// Abre um programa, arquivo, pasta ou endereço com os direitos do usuário, mesmo com a Lumina
/// elevada. `args` vazio = sem parâmetros.
pub fn open(target: &str, args: &str) {
    if is_elevated() {
        // Se o Explorer não atender, não abre nada: melhor que abrir como administrador sem avisar.
        if let Err(e) = via_explorer(target, args) {
            crate::log::line(&format!("admin: não abri {target} pelo Explorer ({e})"));
        }
        return;
    }
    let args = HSTRING::from(args);
    let params = if args.is_empty() { PCWSTR::null() } else { PCWSTR(args.as_ptr()) };
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(target), params, None, SW_SHOWNORMAL);
    }
}

/// Pede ao Explorer (que roda sem admin) para abrir: pega a janela da área de trabalho dele e usa
/// o `Shell.Application` de lá.
fn via_explorer(target: &str, args: &str) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let empty = VARIANT::default();
        let mut hwnd = 0i32;
        let desktop: IDispatch = windows.FindWindowSW(&empty, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
        let browser: IShellBrowser = desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
        let view = browser.QueryActiveShellView()?;
        let folder: IDispatch = view.GetItemObject(SVGIO_BACKGROUND)?;
        let shell: IShellDispatch2 = folder.cast::<IShellFolderViewDual>()?.Application()?.cast()?;
        shell.ShellExecute(
            &BSTR::from(target),
            &VARIANT::from(BSTR::from(args)),
            &empty,
            &VARIANT::from("open"),
            &VARIANT::from(SW_SHOWNORMAL.0),
        )
    }
}

#[cfg(test)]
mod tests {
    /// Abre um console que fecha sozinho pelo Explorer. Manual: `cargo test -- --ignored via_explorer`.
    #[test]
    #[ignore]
    fn via_explorer_abre() {
        let marker = std::env::temp_dir().join("lumina-via-explorer.txt");
        let _ = std::fs::remove_file(&marker);
        super::via_explorer("cmd.exe", &format!("/c echo ok> \"{}\"", marker.display())).expect("Explorer");
        std::thread::sleep(std::time::Duration::from_secs(3));
        assert!(marker.exists());
    }
}
