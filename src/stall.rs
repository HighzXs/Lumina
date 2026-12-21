//! Vigia de travamentos da thread do dock. Cada mensagem (e cada quadro da animação) marca a
//! hora em que começou; uma thread à parte olha de tempos em tempos. Fica no registro:
//! - o que segurou a thread por mais de [`SLOW_MS`] (lento, mas respondeu);
//! - quando a thread está há mais de [`STUCK_MS`] sem voltar (dock congelado), e quando voltou.
//!
//! Menu aberto, arrastar e caixas de diálogo têm laço de mensagens próprio: a mensagem que os
//! abriu fica "rodando" até fecharem. Para não contar isso como lento, a vigia cutuca a janela do
//! dock (WM_NULL com prazo): respondeu, a thread está viva atendendo noutro laço.
//!
//! Custa duas leituras de relógio por mensagem; nada roda enquanto o dock está parado.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;

/// Acima disto a mensagem entra no registro como lenta.
const SLOW_MS: u64 = 100;
/// Acima disto, com a mensagem ainda rodando, o dock está congelado.
const STUCK_MS: u64 = 1000;

/// Milissegundos desde [`start`] em que a mensagem atual começou (0 = nenhuma rodando).
static BUSY_SINCE: AtomicU64 = AtomicU64::new(0);
static MSG: AtomicU32 = AtomicU32::new(0);
static REPORTED: AtomicBool = AtomicBool::new(false);
/// A thread respondeu à cutucada durante a mensagem atual (laço próprio, não travada).
static ALIVE: AtomicBool = AtomicBool::new(false);
static ORIGIN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn now_ms() -> u64 {
    ORIGIN.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Liga a thread vigia (uma vez, na thread do dock antes do laço de mensagens).
pub fn start() {
    now_ms();
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let since = BUSY_SINCE.load(Ordering::Acquire);
            if since == 0 || ALIVE.load(Ordering::Acquire) {
                continue;
            }
            let held = now_ms().saturating_sub(since);
            if held < SLOW_MS {
                continue;
            }
            if answers() {
                // Só vale se ainda é a mesma mensagem.
                if BUSY_SINCE.load(Ordering::Acquire) == since {
                    ALIVE.store(true, Ordering::Release);
                }
                continue;
            }
            let held = now_ms().saturating_sub(since);
            if held >= STUCK_MS && BUSY_SINCE.load(Ordering::Acquire) == since && !REPORTED.swap(true, Ordering::AcqRel) {
                crate::log::line(&format!(
                    "TRAVOU: o dock está há {held} ms sem responder (mensagem {:#x})",
                    MSG.load(Ordering::Acquire)
                ));
            }
        }
    });
}

/// A thread do dock atende mensagens agora? (WM_NULL com 100 ms de prazo.)
fn answers() -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SMTO_NORMAL, SendMessageTimeoutW, WM_NULL};
    unsafe {
        let Ok(dock) = FindWindowW(windows::core::w!("Lumina"), None) else { return false };
        SendMessageTimeoutW(dock, WM_NULL, WPARAM(0), LPARAM(0), SMTO_NORMAL, 100, None).0 != 0
    }
}

/// Marca o começo de uma mensagem (`msg`, 0 = quadro da animação). Devolve a marca para [`end`].
pub fn begin(msg: u32) -> u64 {
    let at = now_ms();
    // Mensagem dentro de outra (laço próprio): a de fora continua marcada.
    if BUSY_SINCE.load(Ordering::Acquire) != 0 {
        return 0;
    }
    MSG.store(msg, Ordering::Release);
    ALIVE.store(false, Ordering::Release);
    BUSY_SINCE.store(at, Ordering::Release);
    at
}

/// Fim da mensagem que começou em `at`; lenta, vai para o registro com a janela que a recebeu.
pub fn end(at: u64, msg: u32, hwnd: Option<HWND>) {
    if at == 0 {
        return;
    }
    BUSY_SINCE.store(0, Ordering::Release);
    let took = now_ms().saturating_sub(at);
    let stuck = REPORTED.swap(false, Ordering::AcqRel);
    if (took < SLOW_MS || ALIVE.load(Ordering::Acquire)) && !stuck {
        return;
    }
    let what = if msg == 0 { "quadro da animação".to_string() } else { format!("mensagem {msg:#x} em {}", class(hwnd)) };
    if stuck {
        crate::log::line(&format!("TRAVOU e voltou: {what} levou {took} ms"));
    } else {
        crate::log::line(&format!("lento: {what} levou {took} ms"));
    }
}

fn class(hwnd: Option<HWND>) -> String {
    let Some(hwnd) = hwnd.filter(|h| !h.is_invalid()) else { return "(thread)".into() };
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}
