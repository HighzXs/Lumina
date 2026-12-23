//! Aviso da barra para o Claude e o Codex. Os ganchos (`hooks/attention.js`) criam um arquivo por
//! sessão em `~/.claude/lumina_attention` (ou `~/.codex/lumina_attention`) e apagam quando o
//! usuário responde. O conteúdo diz o motivo: `done` (a sessão terminou e espera uma nova ordem) ou
//! `need` (pergunta ou pedido de permissão: sem o usuário ela não anda). Um arquivo por sessão para
//! uma sessão não apagar o aviso da outra. Fora do %APPDATA% porque os apps do Claude e do Codex
//! são pacotes MSIX: o que os ganchos gravam lá vai para uma cópia privada que o dock não enxerga.
//!
//! A pasta é lida numa thread própria: a barra pergunta a cada 0,4 s, e o disco pode parar por
//! segundos (cópia de sombra do Windows, antivírus). Na thread do dock isso congelava tudo.

use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use crate::usage::Provider;

const DIR: &str = "lumina_attention";
/// Aviso mais velho que isto é de uma sessão que fechou sem avisar.
const MAX_AGE: Duration = Duration::from_secs(12 * 3600);

/// Por que a sessão espera o usuário.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wait {
    /// Terminou o trabalho.
    Done,
    /// Precisa de uma resposta ou de uma permissão.
    Need,
}

type Seen = [Option<Wait>; 2];
const PROVIDERS: [Provider; 2] = [Provider::Claude, Provider::Codex];

enum Job {
    /// Lê os pedidos dos provedores ligados; o número é o de [`State::dismissed`] na hora do pedido.
    Read([bool; 2], u32),
    Dismiss(Provider),
}

#[derive(Default)]
struct State {
    seen: Seen,
    /// Uma leitura já está na fila ou rodando.
    reading: bool,
    /// Quantas vezes o usuário dispensou avisos: uma leitura começada antes não vale mais.
    dismissed: u32,
}

/// Quem lê e apaga os avisos, fora da thread de quem pergunta.
struct Watcher {
    state: Arc<Mutex<State>>,
    jobs: Mutex<Sender<Job>>,
}

impl Watcher {
    fn new(read: fn(Provider) -> Option<Wait>, clear: fn(Provider)) -> Self {
        let (jobs, inbox) = channel();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            for job in inbox {
                match job {
                    Job::Dismiss(p) => clear(p),
                    Job::Read(on, dismissed) => {
                        let seen = PROVIDERS.map(|p| if on[p.idx()] { read(p) } else { None });
                        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                        s.reading = false;
                        if s.dismissed == dismissed {
                            s.seen = seen;
                        }
                    }
                }
            }
        });
        Self { state, jobs: Mutex::new(jobs) }
    }

    fn send(&self, job: Job) {
        let _ = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).send(job);
    }

    fn poll(&self, on: [bool; 2]) -> Seen {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !std::mem::replace(&mut s.reading, true) {
            self.send(Job::Read(on, s.dismissed));
        }
        PROVIDERS.map(|p| s.seen[p.idx()].filter(|_| on[p.idx()]))
    }

    fn dismiss(&self, p: Provider) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.dismissed = s.dismissed.wrapping_add(1);
        s.seen[p.idx()] = None;
        self.send(Job::Dismiss(p));
    }
}

static WATCHER: LazyLock<Watcher> = LazyLock::new(|| Watcher::new(|p| scan(&p.dir().join(DIR), SystemTime::now()), clear));

/// Alguma sessão espera o usuário? (por `Provider::idx`; `Need` vale mais que `Done`.) Responde
/// na hora com a última leitura e pede outra, que vale na próxima pergunta. `on`: quem ler.
pub fn poll(on: [bool; 2]) -> [Option<Wait>; 2] {
    WATCHER.poll(on)
}

/// O usuário clicou no aviso: apaga os pedidos.
pub fn dismiss(p: Provider) {
    WATCHER.dismiss(p);
}

fn clear(p: Provider) {
    let Ok(rd) = std::fs::read_dir(p.dir().join(DIR)) else { return };
    for e in rd.flatten() {
        let _ = std::fs::remove_file(e.path());
    }
}

fn scan(dir: &Path, now: SystemTime) -> Option<Wait> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut any = None;
    for e in rd.flatten() {
        let Ok(written) = e.metadata().and_then(|m| m.modified()) else { continue };
        if now.duration_since(written).is_ok_and(|age| age > MAX_AGE) {
            let _ = std::fs::remove_file(e.path());
        } else if std::fs::read_to_string(e.path()).is_ok_and(|t| t.trim() == "done") {
            any = any.or(Some(Wait::Done));
        } else {
            any = Some(Wait::Need);
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Espera `f` por até 2 s.
    fn until(f: impl Fn() -> bool) -> bool {
        (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            f()
        })
    }

    #[test]
    fn disco_parado_nao_segura_quem_pergunta() {
        let slow = |p| {
            std::thread::sleep(Duration::from_millis(400));
            (p == Provider::Claude).then_some(Wait::Need)
        };
        let w = Watcher::new(slow, |_| std::thread::sleep(Duration::from_millis(400)));
        let t = std::time::Instant::now();
        for _ in 0..20 {
            assert_eq!(w.poll([true, false]), [None, None]);
        }
        w.dismiss(Provider::Codex);
        assert!(t.elapsed() < Duration::from_millis(200), "{:?}", t.elapsed());
        assert!(until(|| w.poll([true, false])[0] == Some(Wait::Need)));
        assert_eq!(w.poll([false, false]), [None, None], "módulo desligado não mostra leitura antiga");
    }

    #[test]
    fn leitura_de_antes_de_dispensar_nao_traz_o_aviso_de_volta() {
        let slow = |_| {
            std::thread::sleep(Duration::from_millis(150));
            Some(Wait::Need)
        };
        let w = Watcher::new(slow, |_| {});
        w.poll([true, false]);
        std::thread::sleep(Duration::from_millis(50));
        w.dismiss(Provider::Claude);
        assert!(until(|| !w.state.lock().unwrap().reading));
        assert_eq!(w.state.lock().unwrap().seen, [None, None]);
    }

    #[test]
    fn um_aviso_por_sessao_e_velho_nao_conta() {
        let dir = std::env::temp_dir().join(format!("lumina-aviso-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = SystemTime::now();
        assert_eq!(scan(&dir, now), None);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), "need").unwrap();
        std::fs::write(dir.join("b"), "done").unwrap();
        assert_eq!(scan(&dir, now), Some(Wait::Need), "pergunta vale mais que terminei");
        std::fs::remove_file(dir.join("a")).unwrap();
        assert_eq!(scan(&dir, now), Some(Wait::Done), "a sessão b ainda espera");
        assert_eq!(scan(&dir, now + MAX_AGE + Duration::from_secs(60)), None);
        assert!(!dir.join("b").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
