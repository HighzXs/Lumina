//! Vigia do PC, numa thread só dela: procura jogo na tela (`gamemode.rs`), mede o uso de CPU, GPU e
//! RAM e decide quando o dock deve aliviar.
//!
//! Aliviar ([`tight`]) é um meio-termo entre o normal e o modo jogo: um programa aberto está puxando
//! a placa ou o processador, então o vidro passa a ler a tela com menos resolução e menos vezes, e a
//! animação de janela perde o desfoque de movimento. Nada some da tela.
//!
//! Só vale para programa de verdade: precisa ter janela aberta, e o que está instalado na pasta de
//! programas ou já pesou em [`HABIT`] sessões entra logo ([`TRUSTED_WAIT`]). Um desconhecido precisa
//! insistir ([`STRANGER_WAIT`]).
//!
//! Fica fora da thread do dock porque com o PC no limite estas perguntas demoram: uma delas já
//! segurou o dock por 4,4 s.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, WM_APP,
};
use windows::core::{BOOL, w};

/// Para o dock: algo mudou (`wParam` 1 = modo jogo, 2 = aliviar).
pub const WM_STATE: u32 = WM_APP + 94;

const TICK: Duration = Duration::from_secs(1);
const SAMPLE: Duration = Duration::from_secs(3);
/// Resumo do consumo no `consumo.log`.
const REPORT: Duration = Duration::from_secs(300);

/// Uso de um programa (% da placa mais ocupada, ou % do processador inteiro) para contar como pesado,
/// e o piso para continuar contando depois de ligado.
const HEAVY: f64 = 35.0;
const STILL_HEAVY: f64 = 20.0;
const TRUSTED_WAIT: Duration = Duration::from_secs(4);
const STRANGER_WAIT: Duration = Duration::from_secs(30);
/// Folga antes de voltar ao normal (não ficar ligando e desligando).
const CALM_WAIT: Duration = Duration::from_secs(12);
/// Sessões em que um programa pesou para ser tratado como de uso frequente.
const HABIT: u32 = 3;
/// Programas lembrados.
const REMEMBER: usize = 60;

static TIGHT: AtomicBool = AtomicBool::new(false);
static WORKER: OnceLock<std::thread::Thread> = OnceLock::new();
/// Última medição, em texto, para acompanhar os avisos de travada no registro.
static LAST: Mutex<String> = Mutex::new(String::new());

/// O dock deve aliviar agora?
pub fn tight() -> bool {
    TIGHT.load(Ordering::Acquire)
}

/// Como estava o PC na última medição (vazio = ainda não mediu).
pub fn snapshot() -> String {
    LAST.try_lock().map(|s| s.clone()).unwrap_or_default()
}

/// Liga o vigia (uma vez, com o dock já criado).
pub fn start() {
    WORKER.get_or_init(|| std::thread::spawn(run).thread().clone());
}

/// Reavalia já (o WebDark avisou de um jogo, ou os ajustes mudaram).
pub fn nudge() {
    if let Some(t) = WORKER.get() {
        t.unpark();
    }
}

fn tell(what: usize) {
    unsafe {
        if let Ok(dock) = FindWindowW(w!("Lumina"), None) {
            let _ = PostMessageW(Some(dock), WM_STATE, WPARAM(what), LPARAM(0));
        }
    }
}

fn run() {
    let mut meter = Meter::new();
    let mut judge = Judge::default();
    let mut habits = Habits::load();
    let mut sampled = Instant::now();
    let mut slim = crate::slim::Slim::default();
    loop {
        std::thread::park_timeout(TICK);
        if crate::gamemode::tick() {
            tell(1);
        }
        if sampled.elapsed() < SAMPLE {
            continue;
        }
        sampled = Instant::now();
        // Com um jogo na tela o dock já cortou tudo: nem a leitura da placa vale o custo.
        let game = crate::gamemode::active();
        let top = meter.sample(!game);
        let on = !game && crate::config::relief();
        let heavy = top.filter(|t| on && t.share >= if judge.on { STILL_HEAVY } else { HEAVY });
        let seen = heavy.as_ref().map(|t| (t.exe.as_str(), installed(&t.exe) || habits.frequent(&t.exe)));
        if judge.step(Instant::now(), seen) || (judge.on && !on && judge.stop()) {
            TIGHT.store(judge.on, Ordering::Release);
            if judge.on {
                habits.count(&judge.app);
                crate::log::line(&format!("aliviando: {} está pesado ({})", name(&judge.app), snapshot()));
            } else {
                crate::log::line("aliviando: voltou ao normal");
            }
            tell(2);
        }
        slim.tick();
        meter.report(judge.on, &mut slim);
    }
}

fn name(exe: &str) -> &str {
    exe.rsplit('\\').next().unwrap_or(exe)
}

/// Instalado onde só um instalador com permissão grava, ou numa pasta de jogos.
fn installed(exe: &str) -> bool {
    exe.contains(r":\program files\") || exe.contains(r":\program files (x86)\") || crate::gamemode::game_path(exe)
}

/// Do próprio sistema, ou que roda o tempo todo por trás: não é "o que o usuário está usando".
fn background(exe: &str) -> bool {
    exe.is_empty()
        || exe.contains("wallpaper_engine")
        || matches!(name(exe), "lumina.exe" | "dwm.exe" | "explorer.exe" | "webdark.exe" | "csrss.exe" | "taskmgr.exe")
}

/// Decide quando ligar e desligar o alívio.
#[derive(Default)]
struct Judge {
    on: bool,
    app: String,
    since: Option<Instant>,
    calm: Option<Instant>,
}

impl Judge {
    /// `heavy` = programa pesado agora e se é de confiança. `true` = mudou.
    fn step(&mut self, now: Instant, heavy: Option<(&str, bool)>) -> bool {
        let Some((exe, trusted)) = heavy else {
            let calm = now - *self.calm.get_or_insert(now);
            if self.on && calm >= CALM_WAIT {
                return self.stop();
            }
            // Uma medição baixa no meio não zera a espera; duas seguidas, sim.
            if !self.on && calm >= SAMPLE {
                self.since = None;
            }
            return false;
        };
        self.calm = None;
        if self.app != exe && !self.on {
            self.app = exe.to_string();
            self.since = None;
        }
        let held = now - *self.since.get_or_insert(now);
        if self.on || held < if trusted { TRUSTED_WAIT } else { STRANGER_WAIT } {
            return false;
        }
        self.on = true;
        true
    }

    fn stop(&mut self) -> bool {
        let was = self.on;
        *self = Self::default();
        was
    }
}

/// Em quantas sessões cada programa já pesou (`pesados.txt`: `vezes<TAB>caminho`).
struct Habits {
    list: Vec<(u32, String)>,
    /// Já contados desde que o dock abriu.
    now: Vec<String>,
}

impl Habits {
    fn path() -> std::path::PathBuf {
        crate::apps::config_path().with_file_name("pesados.txt")
    }

    fn load() -> Self {
        Self { list: Self::parse(&std::fs::read_to_string(Self::path()).unwrap_or_default()), now: Vec::new() }
    }

    fn parse(text: &str) -> Vec<(u32, String)> {
        text.lines().filter_map(|l| l.split_once('\t').and_then(|(n, p)| Some((n.trim().parse().ok()?, p.trim().to_string())))).collect()
    }

    fn frequent(&self, exe: &str) -> bool {
        self.list.iter().any(|(n, p)| p == exe && *n >= HABIT)
    }

    fn add(&mut self, exe: &str) -> bool {
        if self.now.iter().any(|p| p == exe) {
            return false;
        }
        self.now.push(exe.to_string());
        match self.list.iter_mut().find(|(_, p)| p == exe) {
            Some(e) => e.0 = e.0.saturating_add(1),
            None => self.list.push((1, exe.to_string())),
        }
        // Os mais usados primeiro; os esquecidos saem no fim.
        self.list.sort_by(|a, b| b.0.cmp(&a.0));
        if self.list.len() > REMEMBER {
            self.list.truncate(REMEMBER);
        }
        true
    }

    fn count(&mut self, exe: &str) {
        if self.add(exe) {
            let text: String = self.list.iter().map(|(n, p)| format!("{n}\t{p}\n")).collect();
            let _ = std::fs::write(Self::path(), text);
        }
    }
}

/// O programa que mais pesa agora.
struct Top {
    exe: String,
    share: f64,
}

struct Meter {
    usage: crate::status::Usage,
    gpu: Option<crate::perf::Pdh>,
    /// Tempo de CPU de cada processo na medição anterior (só com o processador cheio).
    times: Option<(Instant, HashMap<u32, u64>)>,
    cores: f64,
    own: (Instant, u64),
    since: Instant,
    n: u32,
    cpu_sum: f64,
    cpu_max: f64,
    gpu_max: (f64, String),
    tight: u32,
}

impl Meter {
    fn new() -> Self {
        Self {
            usage: crate::status::Usage::new(),
            gpu: None,
            times: None,
            cores: std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64),
            own: (Instant::now(), own_time()),
            since: Instant::now(),
            n: 0,
            cpu_sum: 0.0,
            cpu_max: 0.0,
            gpu_max: (0.0, String::new()),
            tight: 0,
        }
    }

    fn sample(&mut self, gpu: bool) -> Option<Top> {
        let cpu = f64::from(self.usage.cpu().unwrap_or(0));
        self.n += 1;
        self.cpu_sum += cpu;
        self.cpu_max = self.cpu_max.max(cpu);
        if !gpu {
            self.gpu = None;
            self.times = None;
            self.note(cpu, None);
            return None;
        }
        let mut exes = Exes::default();
        let by_gpu = {
            let pdh = match self.gpu.take() {
                Some(p) => Some(p),
                None => crate::perf::Pdh::engines(),
            };
            let list = pdh.as_ref().map(|p| p.by_process()).unwrap_or_default();
            self.gpu = pdh;
            exes.top(list)
        };
        if let Some(t) = &by_gpu
            && t.share > self.gpu_max.0
        {
            self.gpu_max = (t.share, name(&t.exe).to_string());
        }
        self.note(cpu, by_gpu.as_ref());
        // Quem está no processador só é procurado com ele cheio: abre todos os processos.
        let by_cpu = if cpu >= HEAVY { self.busiest(&mut exes) } else { self.times.take().and(None) };
        [by_gpu, by_cpu].into_iter().flatten().max_by(|a, b| a.share.total_cmp(&b.share))
    }

    fn note(&self, cpu: f64, gpu: Option<&Top>) {
        let free = free_ram();
        let gpu = gpu.map(|t| format!(", placa {:.0}% ({})", t.share, name(&t.exe))).unwrap_or_default();
        if let Ok(mut s) = LAST.lock() {
            *s = format!("PC: CPU {cpu:.0}%{gpu}, RAM livre {free:.1} GB");
        }
    }

    fn busiest(&mut self, exes: &mut Exes) -> Option<Top> {
        let now: HashMap<u32, u64> = crate::apps::process_ids().into_iter().filter_map(|p| Some((p, time_of(p)?))).collect();
        let at = Instant::now();
        let before = self.times.replace((at, now));
        let (then, before) = before?;
        let now = &self.times.as_ref()?.1;
        let span = (at - then).as_secs_f64() * 1e7 * self.cores;
        exes.top(now.iter().filter_map(|(p, t)| Some((*p, t.saturating_sub(*before.get(p)?) as f64 * 100.0 / span))).collect())
    }

    /// De tempos em tempos, uma linha com o que o dock e o PC gastaram.
    fn report(&mut self, tight: bool, slim: &mut crate::slim::Slim) {
        self.tight += tight as u32;
        if self.since.elapsed() < REPORT || self.n == 0 {
            return;
        }
        let own = own_time();
        let used = (own - self.own.1) as f64 / 1e5 / self.own.0.elapsed().as_secs_f64();
        crate::log::usage(&format!(
            "dock: CPU {used:.1}% de um núcleo, RAM {:.0} MB (soltou {} vezes) | PC: CPU média {:.0}%, pico {:.0}%; placa pico {:.0}%{}; RAM livre {:.1} GB{}",
            own_ram(),
            slim.count(),
            self.cpu_sum / f64::from(self.n),
            self.cpu_max,
            self.gpu_max.0,
            if self.gpu_max.1.is_empty() { String::new() } else { format!(" ({})", self.gpu_max.1) },
            free_ram(),
            if self.tight > 0 { format!(" | aliviando {} s", self.tight * SAMPLE.as_secs() as u32) } else { String::new() },
        ));
        self.own = (Instant::now(), own);
        self.since = Instant::now();
        (self.n, self.cpu_sum, self.cpu_max, self.gpu_max, self.tight) = (0, 0.0, 0.0, (0.0, String::new()), 0);
    }
}

/// Caminhos já descobertos nesta medição e os programas com janela na tela.
#[derive(Default)]
struct Exes {
    paths: HashMap<u32, String>,
    windows: Option<Vec<String>>,
}

impl Exes {
    fn path(&mut self, pid: u32) -> String {
        self.paths.entry(pid).or_insert_with(|| crate::gamemode::exe_of(pid)).clone()
    }

    /// Soma por programa (um navegador são vários processos) e devolve o maior que tem janela.
    fn top(&mut self, list: Vec<(u32, f64)>) -> Option<Top> {
        let mut sum: HashMap<String, f64> = HashMap::new();
        for (pid, v) in list.into_iter().filter(|e| e.1 >= 1.0) {
            let exe = self.path(pid);
            if !background(&exe) {
                *sum.entry(exe).or_default() += v;
            }
        }
        let mut sum: Vec<_> = sum.into_iter().collect();
        sum.sort_by(|a, b| b.1.total_cmp(&a.1));
        sum.into_iter().find(|(exe, _)| self.has_window(exe)).map(|(exe, share)| Top { exe, share: share.min(100.0) })
    }

    fn has_window(&mut self, exe: &str) -> bool {
        if self.windows.is_none() {
            let mut pids: Vec<u32> = Vec::new();
            unsafe {
                let _ = EnumWindows(Some(collect), LPARAM(&mut pids as *mut _ as isize));
            }
            pids.sort_unstable();
            pids.dedup();
            let list = pids.into_iter().map(|p| self.path(p)).collect();
            self.windows = Some(list);
        }
        self.windows.as_ref().is_some_and(|w| w.iter().any(|p| p == exe))
    }
}

unsafe extern "system" fn collect(h: HWND, to: LPARAM) -> BOOL {
    unsafe {
        if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            (*(to.0 as *mut Vec<u32>)).push(pid);
        }
    }
    BOOL(1)
}

fn ticks(f: FILETIME) -> u64 {
    (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)
}

fn times(p: windows::Win32::Foundation::HANDLE) -> Option<u64> {
    let (mut a, mut b, mut kernel, mut user) = Default::default();
    unsafe { GetProcessTimes(p, &mut a, &mut b, &mut kernel, &mut user) }.ok()?;
    Some(ticks(kernel) + ticks(user))
}

fn time_of(pid: u32) -> Option<u64> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let t = times(p);
        let _ = windows::Win32::Foundation::CloseHandle(p);
        t
    }
}

fn own_time() -> u64 {
    times(unsafe { GetCurrentProcess() }).unwrap_or(0)
}

/// Memória do dock na RAM (MB).
pub fn own_ram() -> f64 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut m = PROCESS_MEMORY_COUNTERS::default();
    let _ = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut m, size_of::<PROCESS_MEMORY_COUNTERS>() as u32) };
    m.WorkingSetSize as f64 / 1048576.0
}

/// RAM livre no PC (GB).
fn free_ram() -> f64 {
    crate::perf::memory().map_or(0.0, |(used, total)| (total - used) as f64 / 1073741824.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DJ: &str = r"c:\program files\virtualdj\virtualdj.exe";
    const ODD: &str = r"c:\users\x\downloads\coisa.exe";

    /// Passa `secs` segundos no mesmo estado; devolve quando mudou.
    fn hold(j: &mut Judge, t: &mut Instant, secs: u64, heavy: Option<(&str, bool)>) -> Option<u64> {
        for s in 0..secs / 3 {
            *t += SAMPLE;
            if j.step(*t, heavy) {
                return Some((s + 1) * 3);
            }
        }
        None
    }

    #[test]
    fn conhecido_entra_logo_e_estranho_espera() {
        let (mut j, mut t) = (Judge::default(), Instant::now());
        assert!(hold(&mut j, &mut t, 12, Some((DJ, true))).is_some_and(|s| s <= 9));
        let mut j = Judge::default();
        assert_eq!(hold(&mut j, &mut t, 27, Some((ODD, false))), None);
        assert!(hold(&mut j, &mut t, 12, Some((ODD, false))).is_some());
    }

    #[test]
    fn so_volta_depois_da_folga() {
        let (mut j, mut t) = (Judge::default(), Instant::now());
        hold(&mut j, &mut t, 12, Some((DJ, true)));
        assert!(j.on);
        // Uma pausa curta (troca de música) não desliga.
        assert_eq!(hold(&mut j, &mut t, 9, None), None);
        assert_eq!(hold(&mut j, &mut t, 9, Some((DJ, true))), None);
        assert!(j.on);
        assert!(hold(&mut j, &mut t, 30, None).is_some());
        assert!(!j.on);
    }

    #[test]
    fn pico_isolado_nao_liga() {
        let (mut j, mut t) = (Judge::default(), Instant::now());
        for _ in 0..10 {
            assert_eq!(hold(&mut j, &mut t, 3, Some((DJ, true))), None);
            assert_eq!(hold(&mut j, &mut t, 9, None), None);
        }
    }

    #[test]
    fn habito_conta_uma_vez_por_sessao() {
        let mut h = Habits { list: Habits::parse("2\tc:\\a.exe\nlixo\n"), now: Vec::new() };
        assert!(!h.frequent(r"c:\a.exe"));
        assert!(h.add(r"c:\a.exe"));
        assert!(!h.add(r"c:\a.exe"));
        assert!(h.frequent(r"c:\a.exe"));
        assert_eq!(h.list, vec![(3, r"c:\a.exe".to_string())]);
    }

    #[test]
    fn sistema_e_papel_de_parede_nao_contam() {
        assert!(background(r"c:\windows\system32\dwm.exe") && background(""));
        assert!(background(r"d:\steam\steamapps\common\wallpaper_engine\wallpaper64.exe"));
        assert!(!background(DJ) && installed(DJ) && !installed(ODD));
    }

    /// Custo de uma medição neste PC. `cargo test --release custo_da_medicao -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn custo_da_medicao() {
        let mut m = Meter::new();
        m.sample(true);
        for _ in 0..6 {
            std::thread::sleep(Duration::from_secs(1));
            let (c, t) = (own_time(), Instant::now());
            let top = m.sample(true);
            println!(
                "{:.1} ms ({:.1} ms de CPU), dock {:.0} MB | {} | maior: {}",
                t.elapsed().as_secs_f64() * 1000.0,
                (own_time() - c) as f64 / 1e4,
                own_ram(),
                snapshot(),
                top.map(|t| format!("{} {:.0}%", name(&t.exe), t.share)).unwrap_or_default()
            );
        }
    }
}
