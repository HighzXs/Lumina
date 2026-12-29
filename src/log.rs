//! Diário curto de início e saída do dock em `%APPDATA%\Lumina\lumina.log`: quando o
//! dock some sozinho, diz quem pediu a saída (menu, WM_CLOSE de fora, fim de sessão...) ou se
//! ele travou. A hora é a do pedido; quem grava é a thread do [`crate::disk`]. Passando de 64 KB, o arquivo vira `lumina.old.log` e recomeça.

use std::io::Write;

const MAX_BYTES: u64 = 64 * 1024;

/// Uma linha com data, hora e o PID deste processo.
pub fn line(text: &str) {
    write("lumina", text);
}

/// Consumo do dock e do PC, de tempos em tempos: `consumo.log`, separado para não empurrar os
/// travamentos para fora do diário.
pub fn usage(text: &str) {
    write("consumo", text);
}

fn write(name: &str, text: &str) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let pid = std::process::id();
    let entry = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} [{pid}] {text}\r\n",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    );
    let name = name.to_string();
    crate::disk::run(move || append(&name, &entry));
}

fn append(name: &str, entry: &str) {
    let p = crate::apps::config_path().with_file_name(format!("{name}.log"));
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Passou do limite: o atual vira `.old.log` (o anterior a ele sai) e recomeça.
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::rename(&p, p.with_file_name(format!("{name}.old.log")));
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&p);
    if let Ok(mut f) = file {
        let _ = f.write_all(entry.as_bytes());
    }
}
