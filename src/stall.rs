//! Vigia de travamentos da thread do dock. Cada mensagem (e cada quadro da animação) marca a
//! hora em que começou; uma thread à parte olha de tempos em tempos. Fica no registro:
//! - o que segurou a thread por mais de [`SLOW_MS`] (lento, mas respondeu);
//! - quando a thread está há mais de [`STUCK_MS`] sem voltar (dock congelado), e quando voltou.
//!
//! Menu aberto, arrastar e caixas de diálogo têm laço de mensagens próprio: a mensagem que os
//! abriu fica "rodando" até fecharem. Para não contar isso como lento, a vigia cutuca a janela do
//! dock (WM_NULL com prazo): respondeu, a thread está viva atendendo noutro laço.
//!
//! Quem faz várias coisas numa mensagem só (os timers) marca cada etapa com [`step`], e o registro
//! diz em qual delas o tempo foi embora.
//!
//! Custa duas leituras de relógio por mensagem; nada roda enquanto o dock está parado.

use std::sync::Mutex;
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
/// Etapas da mensagem atual.
static STEPS: Mutex<Steps> = Mutex::new(Steps::NONE);
static ORIGIN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// A etapa atual e a mais demorada até agora.
struct Steps {
    now: &'static str,
    since: u64,
    worst: (&'static str, u64),
}

impl Steps {
    const NONE: Self = Self { now: "", since: 0, worst: ("", 0) };

    /// Começa a etapa `name` em `at`, fechando a anterior.
    fn next(&mut self, name: &'static str, at: u64) {
        let took = at.saturating_sub(self.since);
        if !self.now.is_empty() && took >= self.worst.1 {
            self.worst = (self.now, took);
        }
        self.now = name;
        self.since = at;
    }
}

/// Começa uma etapa da mensagem atual (só na thread do dock).
pub fn step(name: &'static str) {
    if let Ok(mut s) = STEPS.lock() {
        s.next(name, now_ms());
    }
}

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
                let step = STEPS.lock().map(|s| s.now).unwrap_or("");
                crate::log::line(&format!(
                    "TRAVOU: o dock está há {held} ms sem responder (mensagem {:#x}, etapa: {}) | {}",
                    MSG.load(Ordering::Acquire),
                    if step.is_empty() { "?" } else { step },
                    crate::load::snapshot()
                ));
            }
        }
    });
}

/// O serviço mais longo da thread do dock entre um quadro e outro.
#[derive(Clone, Copy, Default)]
struct Work {
    ms: f32,
    msg: u32,
    wparam: usize,
    step: &'static str,
    /// Janela que recebeu a mensagem (0 = nenhuma).
    hwnd: isize,
}

/// Animação do dock em andamento (zoom do mouse, subir e descer).
struct Run {
    last: Option<Instant>,
    /// Espera entre um quadro e outro (ms).
    gaps: Vec<f32>,
    /// O que mais demorou em cada espera.
    works: Vec<Work>,
    work: Work,
    /// Páginas de memória que o processo já teve de buscar quando a animação começou.
    faults: u32,
    /// Animações lisas desde a última linha no registro.
    smooth: u32,
}

static RUN: Mutex<Run> =
    Mutex::new(Run { last: None, gaps: Vec::new(), works: Vec::new(), work: Work { ms: 0.0, msg: 0, wparam: 0, step: "", hwnd: 0 }, faults: 0, smooth: 0 });

/// Quando a mensagem atual começou (a marca de [`begin`] só tem milissegundos).
static WORK_AT: Mutex<Option<Instant>> = Mutex::new(None);

fn page_faults() -> u32 {
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut c = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let _ = unsafe { K32GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), &mut c, size) };
    c.PageFaultCount
}

/// Hora do último quadro do dock ([`now_ms`]).
static LAST_FRAME: AtomicU64 = AtomicU64::new(0);

/// Há quanto tempo o dock não anima.
pub fn since_frame() -> Duration {
    Duration::from_millis(now_ms().saturating_sub(LAST_FRAME.load(Ordering::Relaxed)))
}

/// Um quadro do dock vai ser desenhado agora.
pub fn dock_frame() {
    LAST_FRAME.store(now_ms(), Ordering::Relaxed);
    let Ok(mut r) = RUN.lock() else { return };
    let now = Instant::now();
    let work = std::mem::take(&mut r.work);
    match r.last.replace(now) {
        Some(last) if r.gaps.len() < 3600 => {
            r.gaps.push((now - last).as_secs_f32() * 1000.0);
            r.works.push(work);
        }
        Some(_) => {}
        None => r.faults = page_faults(),
    }
}

/// O dock parou de animar: registra se perdeu quadros. Perdas pequenas não passam de [`SLOW_MS`], mas
/// quem está com o mouse em cima sente.
pub fn dock_rest() {
    let Ok(mut r) = RUN.lock() else { return };
    if r.last.take().is_none() {
        return;
    }
    let (gaps, works) = (std::mem::take(&mut r.gaps), std::mem::take(&mut r.works));
    let Some(text) = lost_frames(&gaps, &works) else {
        r.smooth += (gaps.len() >= 15) as u32;
        return;
    };
    let (faults, smooth) = (page_faults().wrapping_sub(r.faults), std::mem::take(&mut r.smooth));
    drop(r);
    crate::log::line(&format!("mouse no dock: {text}; {faults} páginas buscadas; {smooth} lisas antes; fundo {:?} | {}", crate::glass::mode(), crate::load::snapshot()));
}

/// Resumo de uma animação que perdeu quadros, com o que segurou os primeiros; `None` = foi lisa. O
/// normal é a espera do meio, seja qual for a taxa da tela.
fn lost_frames(gaps: &[f32], works: &[Work]) -> Option<String> {
    if gaps.len() < 15 {
        return None;
    }
    let mut sorted = gaps.to_vec();
    sorted.sort_by(f32::total_cmp);
    let (usual, worst) = (sorted[sorted.len() / 2], sorted[sorted.len() - 1]);
    let total: f32 = gaps.iter().sum();
    let (mut at, mut late, mut why) = (0.0, 0, String::new());
    for (i, g) in gaps.iter().enumerate() {
        at += g;
        if *g <= usual * 1.5 {
            continue;
        }
        late += 1;
        if let Some(w) = works.get(i).filter(|_| late <= 6) {
            let what = if w.msg == 0 { "quadro".into() } else { format!("mensagem {:#x} ({}) em {}", w.msg, w.wparam, class(Some(HWND(w.hwnd as *mut _)))) };
            why += &format!(" [aos {at:.0}: {g:.0} ms, {what} {:.1} ms {}]", w.ms, w.step);
        }
    }
    // Uma espera do meio acima de 25 ms é a animação inteira devagar.
    (late > 0 || usual > 25.0).then(|| {
        let rate = gaps.len() as f32 * 1000.0 / total;
        format!("{} quadros em {total:.0} ms ({rate:.0}/s), {late} atrasados, pior {worst:.0} ms{why}", gaps.len())
    })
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
    if let Ok(mut s) = STEPS.lock() {
        *s = Steps::NONE;
    }
    if let Ok(mut t) = WORK_AT.lock() {
        *t = Some(Instant::now());
    }
    BUSY_SINCE.store(at, Ordering::Release);
    at
}

/// Fim da mensagem que começou em `at`; lenta, vai para o registro com a janela que a recebeu, o
/// `wparam` (nos timers, qual deles) e a etapa mais demorada.
pub fn end(at: u64, msg: u32, wparam: usize, hwnd: Option<HWND>) {
    if at == 0 {
        return;
    }
    BUSY_SINCE.store(0, Ordering::Release);
    let ms = WORK_AT.lock().ok().and_then(|t| *t).map_or(0.0, |t| t.elapsed().as_secs_f32() * 1000.0);
    if let Ok(mut r) = RUN.lock()
        && r.last.is_some()
        && ms > r.work.ms
    {
        let step = STEPS
            .lock()
            .map(|mut s| {
                s.next("", now_ms());
                s.worst.0
            })
            .unwrap_or("");
        r.work = Work { ms, msg, wparam, step, hwnd: hwnd.map_or(0, |h| h.0 as isize) };
    }
    let took = now_ms().saturating_sub(at);
    let stuck = REPORTED.swap(false, Ordering::AcqRel);
    if (took < SLOW_MS || ALIVE.load(Ordering::Acquire)) && !stuck {
        return;
    }
    let what = if msg == 0 { "quadro da animação".to_string() } else { format!("mensagem {msg:#x} ({wparam}) em {}", class(hwnd)) };
    let worst = STEPS
        .lock()
        .map(|mut s| {
            s.next("", now_ms());
            s.worst
        })
        .unwrap_or(("", 0));
    let worst = if worst.0.is_empty() { String::new() } else { format!("; mais demorado: {} ({} ms)", worst.0, worst.1) };
    if stuck {
        crate::log::line(&format!("TRAVOU e voltou: {what} levou {took} ms{worst} | {}", crate::load::snapshot()));
    } else {
        crate::log::line(&format!("lento: {what} levou {took} ms{worst} | {}", crate::load::snapshot()));
    }
}

fn class(hwnd: Option<HWND>) -> String {
    let Some(hwnd) = hwnd.filter(|h| !h.is_invalid()) else { return "(thread)".into() };
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_registra_animacao_que_perdeu_quadros() {
        let lost = |g: &[f32]| lost_frames(g, &vec![Work::default(); g.len()]);
        let smooth = [16.7f32; 60];
        assert!(lost(&smooth).is_none());
        assert!(lost(&[8.3; 60]).is_none(), "tela de 120 Hz");
        assert!(lost(&[33.0; 5]).is_none(), "curta demais");
        assert!(lost(&[33.0; 60]).is_some(), "a 30 quadros/s o tempo todo");
        // Um só já conta, com o que o segurou.
        let mut one = smooth;
        one[10] = 33.0;
        let mut works = vec![Work::default(); 60];
        works[10] = Work { ms: 21.0, msg: 0x113, wparam: 2, step: "Lixeira", hwnd: 0 };
        let text = lost_frames(&one, &works).unwrap();
        assert!(text.contains("1 atrasados") && text.contains("mensagem 0x113 (2) em (thread) 21.0 ms Lixeira"), "{text}");
    }

    /// Conta, por `SEGUNDOS` (60), os quadros do dock instalado que chegam mesmo à tela principal.
    /// Só escuta: passe o mouse no dock enquanto roda.
    #[test]
    #[ignore]
    fn quadros_na_tela() {
        use windows::Win32::Foundation::{FILETIME, HMODULE, RECT};
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
        use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION, D3D11CreateDevice};
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_OUTDUPL_FRAME_INFO, IDXGIFactory1, IDXGIOutput1};
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect};
        use windows::core::Interface;
        let secs = std::env::var("SEGUNDOS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
        let cpu = || unsafe {
            let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
            let _ = windows::Win32::System::Threading::GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u));
            let n = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64;
            (n(i), n(k) + n(u))
        };
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let f: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
            let mut found = None;
            for a in (0..8).map_while(|i| f.EnumAdapters1(i).ok()) {
                for o in (0..8).map_while(|i| a.EnumOutputs(i).ok()) {
                    let r = o.GetDesc().unwrap().DesktopCoordinates;
                    if (r.left, r.top) == (0, 0) {
                        found = Some((a.clone(), o));
                    }
                }
            }
            let (adapter, output) = found.expect("tela principal");
            let mut device = None;
            D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), None, D3D11_SDK_VERSION, Some(&mut device), None, None).unwrap();
            let dup = output.cast::<IDXGIOutput1>().unwrap().DuplicateOutput(&device.unwrap()).unwrap();
            let mut hz = 0i64;
            windows::Win32::System::Performance::QueryPerformanceFrequency(&mut hz).unwrap();
            let dock = FindWindowW(windows::core::w!("Lumina"), None).unwrap();
            let (t0, mut run, mut load) = (Instant::now(), Vec::<i64>::new(), cpu());
            let mut rects = vec![RECT::default(); 256];
            let close = |run: &mut Vec<i64>, load: &mut (f64, f64)| {
                if run.len() >= 15 {
                    let gaps: Vec<f64> = run.windows(2).map(|w| (w[1] - w[0]) as f64 * 1000.0 / hz as f64).collect();
                    let total: f64 = gaps.iter().sum();
                    let now = cpu();
                    let busy = 100.0 * (1.0 - (now.0 - load.0) / (now.1 - load.1).max(1.0));
                    let t = windows::Win32::System::SystemInformation::GetLocalTime();
                    println!(
                        "{:02}:{:02}:{:02} {} quadros em {total:.0} ms ({:.0}/s), {} perdidos, pior {:.0} ms, PC {busy:.0}%",
                        t.wHour, t.wMinute, t.wSecond, run.len(), gaps.len() as f64 * 1000.0 / total,
                        gaps.iter().map(|g| ((g / 16.67).round() as i64 - 1).max(0)).sum::<i64>(),
                        gaps.iter().copied().fold(0.0, f64::max)
                    );
                }
                run.clear();
                *load = cpu();
            };
            while t0.elapsed().as_secs() < secs {
                let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
                if dup.AcquireNextFrame(150, &mut info, &mut res).is_err() {
                    close(&mut run, &mut load);
                    continue;
                }
                let mut need = 0u32;
                let bytes = (rects.len() * size_of::<RECT>()) as u32;
                let mut d = RECT::default();
                let _ = GetWindowRect(dock, &mut d);
                if info.LastPresentTime != 0 && dup.GetFrameDirtyRects(bytes, rects.as_mut_ptr(), &mut need).is_ok() {
                    let half = (d.bottom - d.top) / 2;
                    let hit = rects[..need as usize / size_of::<RECT>()].iter().any(|r| {
                        r.bottom.min(d.bottom) - r.top.max(d.top) >= half && r.right.min(d.right) - r.left.max(d.left) >= 300
                    });
                    if run.last().is_some_and(|l| (info.LastPresentTime - l) as f64 / hz as f64 > 0.15) {
                        close(&mut run, &mut load);
                    }
                    if hit {
                        run.push(info.LastPresentTime);
                    }
                }
                let _ = dup.ReleaseFrame();
            }
            close(&mut run, &mut load);
        }
    }

    /// Quadros atrasados com o processador cheio, por prioridade da thread do dock. Enche o PC por
    /// uns 45 s: `CARGA=ps` abre PowerShells sem parar, o padrão são contas em todos os núcleos.
    #[test]
    #[ignore]
    fn quadros_com_o_pc_cheio() {
        use crate::render::{Metrics, Theme, draw, layout};
        use std::sync::Arc;
        use windows::Win32::System::Threading::*;
        let m = Metrics::new(1.0);
        let theme = Theme::new(false, None);
        let apps: Vec<crate::apps::App> = (0..11)
            .map(|i| {
                let mut icon = tiny_skia::Pixmap::new(69, 69).unwrap();
                icon.fill(tiny_skia::Color::from_rgba8(i * 20, 90, 160, 200));
                crate::apps::App { source: String::new(), key: String::new(), pinned: true, icon: Some(icon), windows: Vec::new(), sep_after: false }
            })
            .collect();
        let refs: Vec<_> = apps.iter().collect();
        let mut pm = tiny_skia::Pixmap::new(1000, m.window_height() as u32).unwrap();
        let mut measure = |name: &str| {
            let (mut gaps, mut works) = (Vec::new(), Vec::new());
            crate::minimize::wait_frame();
            let (t0, mut last) = (Instant::now(), Instant::now());
            while t0.elapsed().as_secs_f32() < 4.0 {
                let t = Instant::now();
                let slots = layout(refs.len(), &[8], 1000.0, &m, 250.0 + (gaps.len() % 100) as f32 * 4.0, 1.0);
                draw(&mut pm, &slots, &[8], &refs, &m, &theme, 1.0, None);
                works.push(t.elapsed().as_secs_f32() * 1000.0);
                crate::minimize::wait_frame();
                gaps.push(last.elapsed().as_secs_f32() * 1000.0);
                last = Instant::now();
            }
            let late = gaps.iter().filter(|g| **g > 25.0).count();
            works.sort_by(f32::total_cmp);
            println!(
                "{name}: {} quadros, {late} atrasados, pior {:.0} ms; desenho médio {:.1}, pior {:.1} ms",
                gaps.len(), gaps.iter().copied().fold(0.0, f32::max), works[works.len() / 2], works[works.len() - 1]
            );
        };
        measure("PC livre");
        let stop = Arc::new(AtomicBool::new(false));
        let ps = std::env::var("CARGA").is_ok_and(|v| v == "ps");
        let burn: Vec<_> = (0..std::thread::available_parallelism().unwrap().get())
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        if ps {
                            let _ = std::process::Command::new("powershell").args(["-NoProfile", "-Command", "1..20000 | % { $_ * 2 } | Out-Null"]).status();
                        } else {
                            std::hint::black_box((0..200_000u64).fold(0, |a, b| a ^ b.wrapping_mul(a | 1)));
                        }
                    }
                })
            })
            .collect();
        std::thread::sleep(std::time::Duration::from_secs(1));
        unsafe {
            let me = GetCurrentThread();
            for _ in 0..2 {
                for (name, p) in [("normal", THREAD_PRIORITY_NORMAL), ("acima (hoje)", THREAD_PRIORITY_ABOVE_NORMAL), ("alta", THREAD_PRIORITY_HIGHEST), ("crítica", THREAD_PRIORITY_TIME_CRITICAL)] {
                    SetThreadPriority(me, p).unwrap();
                    measure(name);
                }
                SetThreadPriority(me, THREAD_PRIORITY_ABOVE_NORMAL).unwrap();
                let mut task = 0;
                let h = AvSetMmThreadCharacteristicsW(windows::core::w!("Games"), &mut task).unwrap();
                measure("multimídia");
                AvRevertMmThreadCharacteristics(h).unwrap();
            }
        }
        stop.store(true, Ordering::Relaxed);
        burn.into_iter().for_each(|b| b.join().unwrap());
    }

    /// Onde some o tempo entre dois quadros enquanto `CARGA_N` (4) PowerShells abrem e fecham: esperar
    /// a tela, receber os avisos de janela ou o que o dock faz com eles.
    #[test]
    #[ignore]
    fn avisos_de_janela_com_o_pc_cheio() {
        use std::cell::RefCell;
        use std::sync::Arc;
        use windows::Win32::System::Threading::*;
        use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
        use windows::Win32::UI::WindowsAndMessaging::*;
        thread_local! { static SEEN: RefCell<(u32, u32)> = const { RefCell::new((0, 0)) }; }
        unsafe extern "system" fn seen(_: HWINEVENTHOOK, ev: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
            SEEN.with_borrow_mut(|s| {
                s.0 += 1;
                s.1 += (ev == EVENT_SYSTEM_FOREGROUND) as u32;
            });
        }
        let stop = Arc::new(AtomicBool::new(false));
        let n = std::env::var("CARGA_N").ok().and_then(|v| v.parse().ok()).unwrap_or(4);
        let burn: Vec<_> = (0..n)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let _ = std::process::Command::new("powershell").args(["-NoProfile", "-Command", "1..20000 | % { $_ * 2 } | Out-Null"]).status();
                    }
                })
            })
            .collect();
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL).unwrap();
            let mut msg = MSG::default();
            for hooks in [false, true] {
                if hooks {
                    for (a, b) in [(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE), (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE), (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED), (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND), (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE)] {
                        let _ = SetWinEventHook(a, b, None, Some(seen), 0, 0, WINEVENT_OUTOFCONTEXT);
                    }
                }
                let mut parts = [("receber avisos", Vec::new()), ("procurar janelas", Vec::new()), ("janela sob a barra", Vec::new()), ("teclado", Vec::new()), ("esperar a tela", Vec::new())];
                let (t0, mut i) = (Instant::now(), 0);
                while t0.elapsed().as_secs_f32() < 8.0 {
                    let mut time = |k: usize, f: &mut dyn FnMut()| {
                        let t = Instant::now();
                        f();
                        parts[k].1.push(t.elapsed().as_secs_f32() * 1000.0);
                    };
                    time(0, &mut || while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&msg); });
                    i += 1;
                    if i % 20 == 0 {
                        time(1, &mut || { crate::apps::refresh(&mut Vec::new(), 48); });
                        time(2, &mut || drop(crate::tint::below(windows::Win32::Foundation::RECT { left: 0, top: 0, right: 1920, bottom: 30 })));
                        time(3, &mut || { crate::keyboard::current(); });
                    }
                    time(4, &mut crate::minimize::wait_frame);
                }
                println!("ganchos {hooks}: avisos {:?}", SEEN.with_borrow(|s| *s));
                for (name, mut v) in parts {
                    v.sort_by(f32::total_cmp);
                    println!("  {name}: meio {:.1}, 99% {:.1}, pior {:.1} ms; acima de 17 ms: {}", v[v.len() / 2], v[v.len() * 99 / 100], v[v.len() - 1], v.iter().filter(|x| **x > 17.5).count());
                }
            }
        }
        stop.store(true, Ordering::Relaxed);
        burn.into_iter().for_each(|b| b.join().unwrap());
    }

    #[test]
    fn diz_a_etapa_mais_demorada() {
        let mut s = Steps::NONE;
        s.next("rápida", 100);
        s.next("travada", 105);
        s.next("outra", 3105);
        s.next("", 3110);
        assert_eq!(s.worst, ("travada", 3000));
    }
}
