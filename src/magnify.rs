//! Lê um pedaço da tela sem as janelas da própria Lumina, pela Lupa do Windows.
//!
//! A foto do fundo não pode ter o dock (o vidro desfocaria a si mesmo). O outro jeito é marcar as
//! janelas como fora das capturas (`WDA_EXCLUDEFROMCAPTURE`), e aí elas somem também dos prints,
//! gravações e transmissões do usuário. A Lupa aceita uma lista de janelas a ignorar só nesta leitura.
//!
//! A Lupa quer a janela, os pedidos e as mensagens na mesma thread: fica tudo numa thread só dela.
//!
//! **A janela da Lupa nunca muda de tamanho.** O Windows guarda a imagem no tamanho com que ela nasceu:
//! depois de redimensionar, o aviso traz o tamanho novo com a memória do antigo, e ler aquilo derruba o
//! programa. Por isso há uma janela por tamanho ([`Lens`]), em poucos tamanhos arredondados.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::HRGN;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Magnification::{
    MAGIMAGEHEADER, MW_FILTERMODE_EXCLUDE, MagInitialize, MagSetImageScalingCallback, MagSetWindowFilterList, MagSetWindowSource,
    WC_MAGNIFIER,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, EnumThreadWindows, EnumWindows, GetMessageW, GetWindowThreadProcessId, IsWindowVisible, MSG,
    PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP,
    WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, w};

/// Quanto uma foto espera. Passou disso (PC engasgado), o vidro segue com a anterior, e nada novo é
/// pedido até esta terminar: demora não é defeito.
const LIMIT: Duration = Duration::from_millis(500);
/// Presa por mais que isto, o vidro mostra o plano de fundo até ela responder.
const STUCK: u64 = 8_000;
/// Sem imagem: tenta de novo depois disto (ms).
const RETRY: u64 = 2_000;
/// A Lupa não existe neste PC: demora mais para tentar de novo (ms).
const RETRY_NONE: u64 = 30_000;

/// Hora (ms desde que o PC ligou) em que saiu o pedido ainda sem resposta (0 = nenhum).
static ASKED: AtomicU64 = AtomicU64::new(0);
/// Não tentar antes desta hora.
static NOT_BEFORE: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }.max(1)
}

enum Ask {
    Shot(RECT, Sender<Option<Vec<u8>>>),
    /// Solta as janelas da Lupa (e as imagens delas).
    Rest,
}

struct Desk {
    /// Thread da Lupa (0 = ainda nascendo: ela olha os pedidos assim que ficar pronta).
    thread: Arc<AtomicU32>,
    tx: Sender<Ask>,
}

impl Desk {
    fn send(&self, ask: Ask) -> bool {
        if self.tx.send(ask).is_err() {
            return false;
        }
        let id = self.thread.load(Ordering::SeqCst);
        id == 0 || unsafe { PostThreadMessageW(id, WM_APP, WPARAM(0), LPARAM(0)) }.is_ok()
    }
}

static DESK: Mutex<Option<Desk>> = Mutex::new(None);

/// Pixels BGRA de `area` (coordenadas da tela, dentro de um monitor), sem as janelas deste processo. O
/// quarto byte não vale nada. `None` = não deu agora.
pub fn read(area: RECT) -> Option<Vec<u8>> {
    if area.right <= area.left || area.bottom <= area.top || now() < NOT_BEFORE.load(Ordering::SeqCst) {
        return None;
    }
    let (reply, answer) = channel();
    {
        let mut desk = DESK.lock().ok()?;
        // A anterior ainda não terminou.
        if ASKED.load(Ordering::SeqCst) != 0 {
            return None;
        }
        ASKED.store(now(), Ordering::SeqCst);
        if !desk.get_or_insert_with(open).send(Ask::Shot(area, reply)) {
            *desk = None;
        }
    }
    match answer.recv_timeout(LIMIT) {
        Ok(Some(px)) => Some(px),
        Ok(None) => fail("sem imagem", RETRY),
        Err(RecvTimeoutError::Timeout) => {
            crate::log::line("vidro: a leitura da tela demorou; segue a imagem anterior");
            None
        }
        // A thread acabou sem responder: não há Lupa.
        Err(RecvTimeoutError::Disconnected) => {
            if let Ok(mut d) = DESK.lock() {
                *d = None;
            }
            ASKED.store(0, Ordering::SeqCst);
            fail("não abriu", RETRY_NONE)
        }
    }
}

fn fail(why: &str, wait: u64) -> Option<Vec<u8>> {
    NOT_BEFORE.store(now() + wait, Ordering::SeqCst);
    crate::log::line(&format!("vidro: a Lupa do Windows falhou ({why}); tenta de novo em {} s", wait / 1000));
    None
}

/// Não há como ler a tela agora: o vidro usa o plano de fundo até voltar.
pub fn broken() -> bool {
    let asked = ASKED.load(Ordering::SeqCst);
    now() < NOT_BEFORE.load(Ordering::SeqCst) || (asked != 0 && now().saturating_sub(asked) > STUCK)
}

/// Solta a memória da Lupa (saiu do desfoque ao vivo). A thread fica, dormindo: depois de encerrada, a
/// Lupa não volta a funcionar em outra.
pub fn release() {
    if let Ok(d) = DESK.lock()
        && let Some(d) = &*d
    {
        d.send(Ask::Rest);
    }
}

fn open() -> Desk {
    let (tx, rx) = channel::<Ask>();
    let thread = Arc::new(AtomicU32::new(0));
    let id = thread.clone();
    crate::bg::spawn(move || run(rx, id));
    Desk { thread, tx }
}

fn run(rx: Receiver<Ask>, id: Arc<AtomicU32>) {
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE); // cria a fila antes de publicar o id
        if !MagInitialize().as_bool() {
            return;
        }
        let Ok(host) = host() else { return };
        let mut lenses: Vec<Lens> = Vec::new();
        let mut serve = || {
            for ask in rx.try_iter() {
                match ask {
                    Ask::Shot(area, reply) => {
                        #[cfg(test)]
                        std::thread::sleep(Duration::from_millis(tests::SLOW.swap(0, Ordering::SeqCst)));
                        let px = shoot(host, &mut lenses, area);
                        ASKED.store(0, Ordering::SeqCst);
                        let _ = reply.send(px);
                    }
                    Ask::Rest => lenses.clear(),
                }
            }
        };
        id.store(GetCurrentThreadId(), Ordering::SeqCst);
        serve(); // o que chegou enquanto a thread nascia
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd.is_invalid() && msg.message == WM_APP {
                serve();
            } else {
                DispatchMessageW(&msg);
            }
        }
    }
}

/// Janela que nunca aparece, dona das da Lupa.
unsafe fn host() -> windows::core::Result<HWND> {
    let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
    unsafe { CreateWindowExW(ex, w!("Static"), None, WS_POPUP, 0, 0, 0, 0, None, None, None, None) }
}

/// Uma janela da Lupa, para fotos de um tamanho só.
struct Lens {
    hwnd: HWND,
    size: (i32, i32),
    /// Janelas que ela já ignora.
    skip: Vec<isize>,
}

/// Tamanhos guardados ao mesmo tempo (dock parado, dock com zoom, painel, dica).
const LENSES: usize = 5;
/// Tamanhos arredondados para cima nestes passos, para poucas janelas servirem a todos.
const STEP: (i32, i32) = (128, 32);

impl Lens {
    unsafe fn new(host: HWND, size: (i32, i32)) -> Option<Lens> {
        unsafe {
            let hwnd = CreateWindowExW(Default::default(), WC_MAGNIFIER, None, WS_CHILD, 0, 0, size.0, size.1, Some(host), None, None, None).ok()?;
            let lens = Lens { hwnd, size, skip: Vec::new() };
            MagSetImageScalingCallback(hwnd, Some(on_image)).as_bool().then_some(lens)
        }
    }
}

impl Drop for Lens {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

/// Área maior que cobre `area`, em tamanho arredondado e sem sair do monitor `m`.
fn rounded(area: RECT, m: RECT) -> RECT {
    let side = |from: i32, to: i32, lo: i32, hi: i32, step: i32| {
        let len = ((to - from + step - 1) / step * step).min(hi - lo);
        let at = from.min(hi - len).max(lo);
        (at, at + len)
    };
    let (left, right) = side(area.left, area.right, m.left, m.right, STEP.0);
    let (top, bottom) = side(area.top, area.bottom, m.top, m.bottom, STEP.1);
    RECT { left, top, right, bottom }
}

/// O que [`on_image`] deve copiar da foto em andamento.
struct Cut {
    /// Tamanho da janela da Lupa: imagem de outro tamanho é recusada.
    size: (i32, i32),
    /// Pedaço pedido, dentro da foto: esquerda, topo, largura e altura.
    part: (usize, usize, usize, usize),
    px: Option<Vec<u8>>,
}

thread_local! {
    static CUT: std::cell::RefCell<Option<Cut>> = const { std::cell::RefCell::new(None) };
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn on_image(
    _: HWND, src: *mut c_void, head: MAGIMAGEHEADER, _: *mut c_void, _: MAGIMAGEHEADER, _: RECT, _: RECT, _: HRGN,
) -> BOOL {
    CUT.with_borrow_mut(|cut| {
        let Some(cut) = cut else { return BOOL(0) };
        let (x, y, w, h) = cut.part;
        let (stride, rows) = (head.stride as usize, head.height as usize);
        if src.is_null() || (head.width as i32, head.height as i32) != cut.size || stride < head.width as usize * 4 || head.offset as usize + stride * rows > head.cbSize {
            return BOOL(0);
        }
        let mut px = Vec::with_capacity(w * h * 4);
        for row in y..y + h {
            let at = head.offset as usize + row * stride + x * 4;
            px.extend_from_slice(unsafe { std::slice::from_raw_parts((src as *const u8).add(at), w * 4) });
        }
        cut.px = Some(px);
        BOOL(1)
    })
}

/// Uma foto. A resposta chega por [`on_image`] antes de `MagSetWindowSource` voltar.
unsafe fn shoot(host: HWND, lenses: &mut Vec<Lens>, area: RECT) -> Option<Vec<u8>> {
    let whole = rounded(area, crate::screen::monitor_of(area));
    if area.left < whole.left || area.top < whole.top || area.right > whole.right || area.bottom > whole.bottom {
        return None;
    }
    let size = (whole.right - whole.left, whole.bottom - whole.top);
    unsafe {
        // A usada por último fica no fim; sai a mais antiga.
        let mut lens = match lenses.iter().position(|l| l.size == size) {
            Some(i) => lenses.remove(i),
            None => {
                if lenses.len() >= LENSES {
                    lenses.remove(0);
                }
                Lens::new(host, size)?
            }
        };
        let own = own_windows();
        if own != lens.skip {
            let mut list: Vec<HWND> = own.iter().map(|h| HWND(*h as *mut c_void)).collect();
            if !MagSetWindowFilterList(lens.hwnd, MW_FILTERMODE_EXCLUDE, list.len() as i32, list.as_mut_ptr()).as_bool() {
                return None;
            }
            lens.skip = own;
        }
        let part = ((area.left - whole.left) as usize, (area.top - whole.top) as usize, (area.right - area.left) as usize, (area.bottom - area.top) as usize);
        CUT.set(Some(Cut { size, part, px: None }));
        let ok = MagSetWindowSource(lens.hwnd, whole).as_bool();
        lenses.push(lens);
        CUT.take().filter(|_| ok).and_then(|c| c.px)
    }
}

/// Intervalo da volta completa por todas as janelas do PC.
const SWEEP: Duration = Duration::from_millis(100);

/// Janelas visíveis deste processo. Perguntar a todas as janelas do PC a cada foto era um sexto do gasto:
/// aqui só se olha as threads da Lumina que têm janela, e a volta completa (thread nova) sai a cada [`SWEEP`].
pub fn own_windows() -> Vec<isize> {
    unsafe extern "system" fn threads(h: HWND, lp: LPARAM) -> BOOL {
        unsafe {
            let mut pid = 0;
            let tid = GetWindowThreadProcessId(h, Some(&mut pid));
            let list = &mut *(lp.0 as *mut Vec<u32>);
            if pid == std::process::id() && !list.contains(&tid) {
                list.push(tid);
            }
        }
        BOOL(1)
    }
    unsafe extern "system" fn visible(h: HWND, lp: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(h).as_bool() {
                (*(lp.0 as *mut Vec<isize>)).push(h.0 as isize);
            }
        }
        BOOL(1)
    }
    static KNOWN: Mutex<Option<(Instant, Vec<u32>)>> = Mutex::new(None);
    let mut out = Vec::new();
    let Ok(mut known) = KNOWN.lock() else { return out };
    if known.as_ref().is_none_or(|(at, _)| at.elapsed() > SWEEP) {
        let mut list: Vec<u32> = Vec::new();
        let _ = unsafe { EnumWindows(Some(threads), LPARAM(&mut list as *mut _ as isize)) };
        *known = Some((Instant::now(), list));
    }
    for tid in known.iter().flat_map(|(_, list)| list) {
        let _ = unsafe { EnumThreadWindows(*tid, Some(visible), LPARAM(&mut out as *mut _ as isize)) };
    }
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Atraso (ms) da próxima foto, para imitar o PC engasgado.
    pub static SLOW: AtomicU64 = AtomicU64::new(0);

    /// Espera a Lupa ligar (criar a thread e a primeira leitura passam do limite de uma foto).
    fn warm() {
        let at = Instant::now();
        while read(RECT { left: 100, top: 100, right: 200, bottom: 150 }).is_none() {
            assert!(at.elapsed() < Duration::from_secs(15), "a Lupa não ligou");
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("Lupa ligada em {} ms", at.elapsed().as_millis());
    }

    /// Uma leitura que demora não vira defeito, e a seguinte volta a funcionar sozinha.
    /// `cargo test --release lupa_ -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn lupa_demorada_nao_vira_defeito() {
        let r = RECT { left: 100, top: 100, right: 300, bottom: 200 };
        warm();
        SLOW.store(1500, Ordering::SeqCst);
        let at = Instant::now();
        assert!(read(r).is_none());
        assert!(at.elapsed() < Duration::from_millis(700));
        // Presa: responde na hora, sem empilhar pedidos nem desistir da Lupa.
        let at = Instant::now();
        assert!(read(r).is_none() && at.elapsed() < Duration::from_millis(50) && !broken());
        std::thread::sleep(Duration::from_millis(1300));
        assert!(read(r).is_some() && !broken());
        // Presa de vez: o vidro muda para o plano de fundo, e volta quando ela responde.
        SLOW.store(STUCK + 1500, Ordering::SeqCst);
        assert!(read(r).is_none());
        std::thread::sleep(Duration::from_millis(STUCK));
        assert!(broken());
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!broken() && read(r).is_some());
    }

    #[test]
    fn area_arredondada_cobre_e_nao_sai_do_monitor() {
        let m = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        for (l, t, w, h) in [(1920, 0, 40, 20), (3700, 1000, 140, 80), (2500, 900, 864, 136), (1920, 0, 1920, 1080), (1924, 500, 1910, 4)] {
            let a = RECT { left: l, top: t, right: l + w, bottom: t + h };
            let r = rounded(a, m);
            assert!(r.left <= a.left && r.top <= a.top && r.right >= a.right && r.bottom >= a.bottom, "{a:?} {r:?}");
            assert!(r.left >= m.left && r.top >= m.top && r.right <= m.right && r.bottom <= m.bottom, "{a:?} {r:?}");
        }
    }

    /// Muitos tamanhos e lugares, trocando sem parar: é o que derrubava o programa.
    /// `cargo test --release lupa_ -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn lupa_aguenta_mudar_de_tamanho() {
        use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let mons: Vec<RECT> = crate::wallpaper::monitors().into_iter().map(|(_, r)| r).collect();
        warm();
        let (start, mut n, mut seed, mut late) = (Instant::now(), 0u32, 7u32, 0u32);
        let mut next = |to: i32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as i32 % to.max(1)
        };
        while start.elapsed() < Duration::from_secs(20) {
            let m = mons[next(mons.len() as i32) as usize];
            let (w, h) = (40 + next(1000), 20 + next(680));
            let (l, t) = (m.left + next(m.right - m.left - w), m.top + next(m.bottom - m.top - h));
            // Várias seguidas do mesmo tamanho, andando, como o dock no zoom.
            for i in 0..1 + next(6) {
                let a = RECT { left: l, top: t + i, right: l + w, bottom: (t + i + h).min(m.bottom) };
                // PC ocupado: pode demorar, mas tem de voltar.
                let asked = Instant::now();
                let px = loop {
                    if let Some(px) = read(a) {
                        break px;
                    }
                    late += 1;
                    assert!(asked.elapsed() < Duration::from_secs(10) && now() >= NOT_BEFORE.load(Ordering::SeqCst), "sem foto");
                    std::thread::sleep(Duration::from_millis(20));
                };
                assert_eq!(px.len() as i32, w * (a.bottom - a.top) * 4);
                n += 1;
            }
            if n % 7 == 0 {
                release();
            }
        }
        release();
        println!("{n} fotos, nenhuma errada, {late} esperas");
        assert!(n > 100);
    }

    /// Precisa de uma tela de verdade: a nossa janela aparece na leitura comum e não na da Lupa, em cada
    /// monitor; e quantos quadros a área de trabalho perde com cada tipo de leitura.
    /// `cargo test --release lupa_ -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn lupa_ignora_a_nossa_janela_e_nao_trava_a_tela() {
        use windows::Win32::Foundation::COLORREF;
        use windows::Win32::Graphics::{Dwm::DwmFlush, Gdi::*};
        use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
        use windows::Win32::UI::WindowsAndMessaging::*;
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let red = |px: &[u8]| px.chunks_exact(4).filter(|p| p[2] > 200 && p[1] < 40 && p[0] < 40).count();
        let grab = |r: RECT| unsafe {
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(mem, dib.into());
            BitBlt(mem, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY).unwrap();
            let px = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec();
            SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            px
        };
        let mons: Vec<RECT> = crate::wallpaper::monitors().into_iter().map(|(_, r)| r).collect();
        warm();
        for area in &mons {
            let spot = RECT { left: area.left + 300, top: area.bottom - 60, right: area.left + 340, bottom: area.bottom - 40 };
            unsafe {
                let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
                let h = CreateWindowExW(ex, w!("Static"), None, WS_POPUP, spot.left, spot.top, 40, 20, None, None, None, None).unwrap();
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                let dc = GetDC(Some(h));
                let b = CreateSolidBrush(COLORREF(0x0000FF));
                FillRect(dc, &RECT { left: 0, top: 0, right: 40, bottom: 20 }, b);
                let _ = DeleteObject(b.into());
                ReleaseDC(Some(h), dc);
                (0..4).for_each(|_| DwmFlush().unwrap());
                std::thread::sleep(SWEEP);
                let (common, ours) = (red(&grab(spot)), red(&read(spot).expect("a Lupa não leu")));
                // Fora da janela as duas leituras têm de mostrar a mesma tela.
                let wide = RECT { left: spot.left - 200, right: spot.left - 40, top: spot.top - 40, bottom: spot.bottom };
                let (a, b) = (grab(wide), read(wide).unwrap());
                let equal = a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(a, b)| a[..3].iter().zip(&b[..3]).all(|(x, y)| x.abs_diff(*y) < 12)).count();
                let _ = DestroyWindow(h);
                println!("monitor {area:?}: vermelhos no print {common}, na Lupa {ours}; resto igual em {}%", equal * 100 / (a.len() / 4));
                assert!(common > 700 && ours == 0);
            }
        }
        // Área do dock com folga; 4 s de cada, com a contagem de quadros da tela numa thread à parte.
        let m = mons[0];
        let dock = RECT { left: m.left + 560, top: m.bottom - 112, right: m.left + 1360, bottom: m.bottom };
        type Kind = (&'static str, u64, Option<fn(RECT)>);
        let kinds: [Kind; 5] = [
            ("nada", 16, None),
            ("Lupa 5/s", 200, Some(|r| drop(read(r)))),
            ("Lupa 30/s", 33, Some(|r| drop(read(r)))),
            ("Lupa 60/s", 16, Some(|r| drop(read(r)))),
            ("nada de novo", 16, None),
        ];
        for (name, every, shot) in kinds {
            use std::sync::atomic::AtomicBool;
            static ON: AtomicBool = AtomicBool::new(false);
            ON.store(true, Ordering::Release);
            let beat = std::thread::spawn(|| {
                let (mut gaps, mut at) = (Vec::new(), Instant::now());
                while ON.load(Ordering::Acquire) {
                    let _ = unsafe { DwmFlush() };
                    gaps.push(at.elapsed().as_secs_f32() * 1000.0);
                    at = Instant::now();
                }
                gaps
            });
            let (start, mut took) = (Instant::now(), Vec::new());
            while start.elapsed() < Duration::from_secs(4) {
                let one = Instant::now();
                if let Some(f) = shot {
                    f(dock);
                    took.push(one.elapsed().as_secs_f32() * 1000.0);
                }
                std::thread::sleep(Duration::from_millis(every).saturating_sub(one.elapsed()));
            }
            ON.store(false, Ordering::Release);
            let gaps = beat.join().unwrap();
            took.sort_by(f32::total_cmp);
            let at = |q: usize| took.get(took.len() * q / 100).copied().unwrap_or(0.0);
            println!(
                "{name}: {:.0} quadros/s, {} atrasados (>25 ms), pior {:.0} ms | foto {:.1} ms, 95% até {:.1}, n {}",
                gaps.len() as f32 / 4.0, gaps.iter().filter(|g| **g > 25.0).count(), gaps.iter().copied().fold(0.0, f32::max), at(50), at(95), took.len()
            );
        }
        release();
    }
}
