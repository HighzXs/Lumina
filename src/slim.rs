//! Solta da RAM as partes do Windows (DLLs) que o dock não está usando.
//!
//! O dock carrega umas 160 DLLs e usa um pedaço pequeno de cada uma. Mas elas aparecem inteiras na
//! RAM dele: 210 MB, medido em 29/12/2026. O mesmo acontece com outros programas pouco conhecidos e
//! não com o Chrome ou o Explorer, o que combina com um antivírus lendo a memória do processo de
//! ponta a ponta: cada página lida entra na conta do dock e fica lá.
//!
//! Duas etapas, para nada engasgar:
//! - parado há [`CALM`]: saem só as páginas de leitura que vieram de arquivo. Nada é gravado em
//!   disco, e a que fizer falta volta sozinha;
//! - parado há [`DEEP_CALM`]: sai também a memória própria (imagens, textos), uma vez por parada. O
//!   Windows a guarda na RAM livre e só a leva para o disco se outro programa precisar do espaço.

use std::time::{Duration, Instant};

use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEM_MAPPED, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_READONLY, VirtualQuery,
    VirtualUnlock,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindowVisible};
use windows::core::w;

/// Só solta com o dock acima disto (MB).
const LIMIT: f64 = 80.0;
/// O dock precisa estar parado há este tempo.
const CALM: Duration = Duration::from_secs(5);
/// Segunda etapa: parado há este tempo, e acima disto (MB).
const DEEP_CALM: Duration = Duration::from_secs(90);
const DEEP_LIMIT: f64 = 50.0;
/// Espera entre uma vez e outra, e quando a última quase não adiantou.
const GAP: Duration = Duration::from_secs(60);
const LONG_GAP: Duration = Duration::from_secs(600);
/// Menos que isto (MB) é não ter adiantado.
const WORTH: f64 = 10.0;

#[derive(Debug, PartialEq)]
enum Cut {
    Files,
    All,
}

#[derive(Default)]
pub struct Slim {
    calm: Option<Instant>,
    /// Quando pode de novo.
    next: Option<Instant>,
    /// A segunda etapa já foi feita nesta parada.
    deep: bool,
    /// Vezes que soltou desde o último [`Slim::count`].
    n: u32,
}

impl Slim {
    /// Chamado de tempos em tempos, fora da thread do dock.
    pub fn tick(&mut self) {
        let before = crate::load::own_ram();
        if let Some(cut) = self.due(Instant::now(), before, quiet()) {
            match cut {
                Cut::Files => release(),
                Cut::All => crate::gamemode::trim(),
            }
            self.done(Instant::now(), before - crate::load::own_ram());
        }
    }

    /// Quantas vezes soltou desde a última pergunta.
    pub fn count(&mut self) -> u32 {
        std::mem::take(&mut self.n)
    }

    fn due(&mut self, now: Instant, ram: f64, quiet: bool) -> Option<Cut> {
        if !quiet {
            self.calm = None;
            self.deep = false;
            return None;
        }
        let calm = now - *self.calm.get_or_insert(now);
        if calm >= DEEP_CALM && ram > DEEP_LIMIT && !self.deep {
            self.deep = true;
            return Some(Cut::All);
        }
        (calm >= CALM && ram > LIMIT && self.next.is_none_or(|t| now >= t)).then_some(Cut::Files)
    }

    fn done(&mut self, now: Instant, freed: f64) {
        self.n += 1;
        self.next = Some(now + if freed < WORTH { LONG_GAP } else { GAP });
    }
}

/// Nada do dock se mexendo nem aberto na tela.
fn quiet() -> bool {
    let shown = |class| unsafe { FindWindowW(class, None).is_ok_and(|h| IsWindowVisible(h).as_bool()) };
    crate::stall::since_frame() >= CALM
        && ![w!("LuminaPanel"), w!("LuminaSettings"), w!("LuminaPreview"), w!("LuminaAnim")].into_iter().any(shown)
}

/// Tira da RAM do dock as páginas de leitura vindas de arquivo.
fn release() {
    let mut at = 0usize;
    let mut m = MEMORY_BASIC_INFORMATION::default();
    while unsafe { VirtualQuery(Some(at as *const _), &mut m, size_of::<MEMORY_BASIC_INFORMATION>()) } != 0 {
        let file = m.Type == MEM_IMAGE || m.Type == MEM_MAPPED;
        if m.State == MEM_COMMIT && file && matches!(m.Protect, PAGE_READONLY | PAGE_EXECUTE | PAGE_EXECUTE_READ) {
            // Destrancar o que não está trancado devolve erro, e é assim que o Windows documenta
            // tirar um trecho da RAM do processo.
            let _ = unsafe { VirtualUnlock(m.BaseAddress, m.RegionSize) };
        }
        let next = m.BaseAddress as usize + m.RegionSize;
        if next <= at {
            break;
        }
        at = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_solta_parado_e_pesado() {
        let (mut s, t) = (Slim::default(), Instant::now());
        let sec = |n| t + Duration::from_secs(n);
        assert_eq!(s.due(sec(0), 300.0, true), None, "acabou de parar");
        assert_eq!(s.due(sec(6), 300.0, true), Some(Cut::Files));
        assert_eq!(s.due(sec(6), LIMIT - 1.0, true), None, "já está leve");
        assert_eq!(s.due(sec(7), 300.0, false), None, "em uso");
        assert_eq!(s.due(sec(9), 300.0, true), None, "a espera recomeça");
        assert_eq!(s.due(sec(15), 300.0, true), Some(Cut::Files));
    }

    #[test]
    fn a_memoria_propria_sai_uma_vez_por_parada() {
        let (mut s, t) = (Slim::default(), Instant::now());
        let sec = |n| t + Duration::from_secs(n);
        s.due(sec(0), 60.0, true);
        assert_eq!(s.due(sec(80), 60.0, true), None);
        assert_eq!(s.due(sec(91), 60.0, true), Some(Cut::All));
        assert_eq!(s.due(sec(200), 60.0, true), None, "já saiu nesta parada");
        s.due(sec(201), 60.0, false);
        s.due(sec(202), 60.0, true);
        assert_eq!(s.due(sec(293), 60.0, true), Some(Cut::All));
    }

    #[test]
    fn espera_mais_quando_nao_adianta() {
        let (mut s, t) = (Slim::default(), Instant::now());
        let sec = |n| t + Duration::from_secs(n);
        s.due(sec(0), 300.0, true);
        s.deep = true;
        s.done(sec(10), 200.0);
        assert_eq!(s.due(sec(60), 300.0, true), None);
        assert_eq!(s.due(sec(71), 300.0, true), Some(Cut::Files));
        s.done(sec(71), 1.0);
        assert_eq!(s.due(sec(200), 300.0, true), None);
        assert_eq!(s.due(sec(700), 300.0, true), Some(Cut::Files));
        assert_eq!((s.count(), s.count()), (2, 0));
    }

    /// Lê as DLLs inteiras (como o antivírus faz) e solta. `cargo test --release solta_as_dlls -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn solta_as_dlls() {
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
        let _ = crate::apps::load_icon(r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", 44);
        let start = crate::load::own_ram();
        let (mut at, mut sum) = (0usize, 0u64);
        let mut m = MEMORY_BASIC_INFORMATION::default();
        while unsafe { VirtualQuery(Some(at as *const _), &mut m, size_of::<MEMORY_BASIC_INFORMATION>()) } != 0 {
            if m.State == MEM_COMMIT && m.Type == MEM_IMAGE && matches!(m.Protect, PAGE_READONLY | PAGE_EXECUTE_READ) {
                for p in (0..m.RegionSize).step_by(4096) {
                    sum += u64::from(unsafe { std::ptr::read_volatile((m.BaseAddress as *const u8).add(p)) });
                }
            }
            at = m.BaseAddress as usize + m.RegionSize;
        }
        let full = crate::load::own_ram();
        let t = Instant::now();
        release();
        let took = t.elapsed();
        let after = crate::load::own_ram();
        let t = Instant::now();
        let icon = crate::apps::load_icon(r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", 32);
        println!("usado {start:.0} MB, lido inteiro {full:.0} MB, solto {after:.0} MB em {took:?}; ícone depois em {:?} ({sum})", t.elapsed());
        assert!(icon.is_some());
        assert!(after < full - 40.0);
    }

    /// Quanto custam os primeiros quadros do dock depois de cada etapa. `target/prova/ap` como APPDATA.
    #[test]
    #[ignore]
    fn primeiros_quadros_depois_de_soltar() {
        use crate::render::{Metrics, Theme, draw, layout};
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
        let mut frame = |i: usize| {
            let slots = layout(refs.len(), &[8], 1000.0, &m, 250.0 + i as f32 * 4.0, 1.0);
            let t = Instant::now();
            draw(&mut pm, &slots, &[8], &refs, &m, &theme, 1.0, None);
            t.elapsed().as_secs_f32() * 1000.0
        };
        for i in 0..100 {
            frame(i);
        }
        for (name, cut) in [("sem soltar", None), ("arquivos", Some(Cut::Files)), ("tudo", Some(Cut::All))] {
            for _ in 0..4 {
                std::thread::sleep(Duration::from_millis(300));
                match cut {
                    Some(Cut::Files) => release(),
                    Some(Cut::All) => crate::gamemode::trim(),
                    None => {}
                }
                std::thread::sleep(Duration::from_millis(300));
                let ms: Vec<String> = (0..5).map(|i| format!("{:.1}", frame(i))).collect();
                println!("{name}: primeiros quadros {} ms", ms.join(" "));
            }
        }
    }
}
