//! Fundo de vidro, recortado num retângulo de cantos arredondados (raio 0 na topbar). Quatro
//! jeitos de preencher, escolhidos por [`mode`]: o desfoque do DWM, o plano de fundo desfocado
//! uma vez (still.rs), a foto da tela ao vivo (opção) e uma cor sólida (modo jogo ou opção).

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows_numerics::Vector2;
use windows::System::{DispatcherQueue, DispatcherQueueController};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionGraphicsDevice, CompositionRoundedRectangleGeometry,
    CompositionStretch, CompositionSurfaceBrush, Compositor, SpriteVisual,
};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows::core::{BOOL, Interface, Result};

use crate::lens::Backdrop;

const DWMWA_USE_HOSTBACKDROPBRUSH: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(17);

thread_local! {
    /// Fila do WinRT da thread (a Composition precisa dela). Fica aqui, e não no vidro que a
    /// criou, porque vive até o fim: antes de o processo sair, `shutdown` a encerra.
    static QUEUE: std::cell::RefCell<Option<DispatcherQueueController>> = const { std::cell::RefCell::new(None) };
}

/// Encerra a fila da thread (ShutdownQueueAsync) e processa as mensagens até ela terminar.
/// Sem isso, a janela interna da fila só cai na limpeza das `thread_local` do ExitProcess,
/// e destruir janelas ali derruba o processo (0xC000000D no ntdll) em toda saída do dock.
pub fn shutdown() {
    use windows_future::AsyncStatus;
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage};
    let Some(controller) = QUEUE.with_borrow_mut(Option::take) else { return };
    let Ok(action) = controller.ShutdownQueueAsync() else { return };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut msg = MSG::default();
    while action.Status().is_ok_and(|s| s == AsyncStatus::Started) && std::time::Instant::now() < deadline {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            MsgWaitForMultipleObjects(None, false, 50, QS_ALLINPUT);
        }
    }
}

/// Com o que o vidro está preenchido.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Desfoque do Windows, ao vivo (precisa dos efeitos de transparência).
    Dwm,
    /// Plano de fundo desfocado uma vez (still.rs).
    Still,
    /// Foto da tela por cima das janelas (opção "Desfoque próprio").
    Live,
    /// Cor lisa, sem desfoque nenhum (modo jogo ou escolha do usuário).
    Solid,
}

/// Qual modo vale agora. O padrão é o desfoque próprio (não depende da transparência do Windows);
/// desligado, vale o do Windows ou, sem a transparência (ou no modo leve), o vidro parado.
pub fn mode() -> Mode {
    // Sem escolha do usuário: ligado, menos no modo leve (que é o vidro parado).
    let light = crate::config::light_anim();
    let live = crate::config::own_blur().unwrap_or(!light);
    // O desfoque do Windows não dá para distorcer: com o Liquid Glass o vidro lê a tela, senão a
    // lente some do dock e do lançador e sobra só o brilho.
    let live = live || (crate::config::liquid_glass() && !light && windows_transparency());
    // A leitura da tela falhou há pouco: vidro parado até a próxima tentativa.
    let broken = live && crate::magnify::broken();
    choose(crate::gamemode::cuts().solid || crate::config::solid_glass(), live && !broken, broken || !windows_transparency() || light)
}

/// A cor lisa que vale agora (`None` = há vidro): a escolhida nas Configurações ou a do tema do Windows.
pub fn solid() -> Option<[u8; 3]> {
    (crate::gamemode::cuts().solid || crate::config::solid_glass())
        .then(|| crate::config::glass_tint().unwrap_or(if crate::light_theme() { [243; 3] } else { [32; 3] }))
}

/// O vidro é claro? Com a cor lisa vale a cor escolhida (branco com o Windows escuro pede texto preto);
/// no resto, o tema do Windows.
pub fn light() -> bool {
    match crate::config::glass_tint().filter(|_| crate::config::solid_glass()) {
        Some(c) => bright(c),
        None => crate::light_theme(),
    }
}

fn bright([r, g, b]: [u8; 3]) -> bool {
    0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 150.0
}

fn choose(game: bool, live: bool, still: bool) -> Mode {
    if game {
        Mode::Solid
    } else if live {
        Mode::Live
    } else if still {
        Mode::Still
    } else {
        Mode::Dwm
    }
}

/// Imagem enviada pelo app (foto ao vivo ou plano de fundo parado).
#[derive(Default)]
struct Image {
    surface: Option<CompositionDrawingSurface>,
    dims: (i32, i32),
    brush: Option<CompositionSurfaceBrush>,
}

#[derive(Default)]
struct Own {
    graphics: Option<CompositionGraphicsDevice>,
    live: Image,
    still: Image,
    /// Número da foto parada já enviada (still.rs).
    still_made: u64,
    /// Cor do fundo liso posto no visual.
    solid: [u8; 3],
    /// Modo do pincel posto no visual.
    shown: Option<Mode>,
    last: Option<Instant>,
    /// Retângulo da tela da última foto (a próxima só sai se a janela mudou de lugar ou tamanho).
    rect: Option<(i32, i32, i32, i32)>,
    /// Canto da foto ao vivo na tela (para acompanhar a janela até a próxima ficar pronta).
    live_at: Option<(i32, i32)>,
}

/// Vidro de uma janela. Os dados ficam num `Rc` para a foto ao vivo, tirada numa thread à parte,
/// achar o vidro de volta quando fica pronta ([`flush`]).
pub struct Glass(std::rc::Rc<Inner>);

impl std::ops::Deref for Glass {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

thread_local! {
    /// Vidros desta thread (as fotos ao vivo prontas são aplicadas na thread de cada um).
    static GLASSES: RefCell<Vec<std::rc::Weak<Inner>>> = const { RefCell::new(Vec::new()) };
}

/// Foto ao vivo em andamento numa thread à parte: `None` = ainda fazendo, `Some(None)` = falhou.
type Job = std::sync::Arc<std::sync::Mutex<Option<Option<Shot>>>>;

/// Imagem nova para a lente do Liquid Glass (postada para a janela do dock ou do painel; wParam = o vidro).
pub const WM_LENS: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 98;
/// Acompanhando o fundo: espera entre fotos com algo se movendo, e com tudo parado.
const PACE: Duration = Duration::from_millis(16);
/// Nos painéis o miolo é fosco e o desenho é maior: metade dos quadros basta.
const PACE_PANEL: Duration = Duration::from_millis(33);
const PACE_CALM: Duration = Duration::from_millis(200);
/// O mais devagar com o fundo mudando de leve.
const PACE_GENTLE: Duration = Duration::from_millis(100);
/// Aliviando (`load.rs`) ou com a animação de uma janela na tela: o vidro cede a vez.
const PACE_TIGHT: Duration = Duration::from_millis(100);
/// Fotos iguais seguidas para passar ao ritmo parado.
const CALM_AFTER: u32 = 6;

/// Diferença (0..255) que ninguém vê: a foto que está na tela continua valendo.
const UNSEEN: u8 = 2;
/// Acima desta diferença o ponto mudou de verdade.
const STRONG: u8 = 14;

/// O que mudou de uma foto para outra.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Change {
    Nothing,
    /// Pouco, e em quase todo lugar: papel de parede animado.
    Gentle,
    Strong,
}

fn change(old: &[u8], new: &[u8]) -> Change {
    if old.len() != new.len() {
        return Change::Strong;
    }
    let (mut most, mut strong) = (0u8, 0usize);
    for (a, b) in old.chunks_exact(4).zip(new.chunks_exact(4)) {
        let d = a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1])).max(a[2].abs_diff(b[2]));
        most = most.max(d);
        strong += (d > STRONG) as usize;
    }
    if most <= UNSEEN {
        Change::Nothing
    } else if strong * 100 <= new.len() / 4 {
        Change::Gentle
    } else {
        Change::Strong
    }
}

/// Todas as fotos saem de uma thread fixa: são muitas por segundo, e criar uma thread às vezes demora
/// segundos (ver `bg.rs`), com o vidro parado na imagem velha até lá.
fn on_photo_thread(job: Box<dyn FnOnce() + Send>) {
    use std::sync::mpsc::{Sender, channel};
    static TX: std::sync::OnceLock<Sender<Box<dyn FnOnce() + Send>>> = std::sync::OnceLock::new();
    let _ = TX
        .get_or_init(|| {
            let (tx, rx) = channel::<Box<dyn FnOnce() + Send>>();
            crate::bg::spawn(move || rx.into_iter().for_each(|job| job()));
            tx
        })
        .send(job);
}

/// Espera até a próxima foto. `calm` = nada se move atrás; `half` = metade dos quadros basta (painel,
/// ou vidro sem lente, que é todo borrado); `yielding` = ceder a vez.
/// `gentle` = quantas fotos seguidas só mudaram de leve (papel de parede animado): o intervalo cresce
/// até [`PACE_GENTLE`], e volta ao normal na primeira mudança forte.
fn pace(calm: bool, half: bool, yielding: bool, gentle: u32) -> Duration {
    let quick = if half { PACE_PANEL } else { PACE };
    let usual = if calm { PACE_CALM } else { (quick * (gentle + 1)).min(PACE_GENTLE) };
    if yielding { usual.max(PACE_TIGHT) } else { usual }
}

/// Timer no vidro enquanto a foto ao vivo está sendo feita (vê se ficou pronta).
const LIVE_TIMER: usize = 0x4C56;

pub struct Inner {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    visual: SpriteVisual,
    shape: CompositionRoundedRectangleGeometry,
    own: RefCell<Own>,
    /// Vidro sem desfoque visível (a topbar): nunca fotografa nem envia imagem.
    idle: Cell<bool>,
    /// Foto ao vivo sendo feita, e se pediram outra enquanto isso.
    job: Job,
    busy: Cell<bool>,
    again: Cell<bool>,
    /// Fundo do dock: com o Liquid Glass, acompanha o que se move atrás (ver [`Inner::watch`]).
    watch: Cell<bool>,
    /// Janela avisada (`WM_LENS`) quando a imagem da lente muda; vazia = a do dock.
    to: Cell<HWND>,
    /// Painel: a lente precisa também do fundo bem desfocado (o miolo, ver `lens::Glaze::frost`).
    frosted: Cell<bool>,
    lens: RefCell<Option<std::sync::Arc<Backdrop>>>,
    frost: RefCell<Option<std::sync::Arc<Backdrop>>>,
    /// A última foto usada, e quantas seguidas vieram iguais ou com mudança leve.
    seen: RefCell<Option<Seen>>,
    calm: Cell<u32>,
    gentle: Cell<u32>,
    /// Quando sai a próxima foto do acompanhamento.
    due: Cell<Option<Instant>>,
}

/// Aplica as fotos ao vivo que ficaram prontas nos vidros desta thread.
fn flush() {
    let all: Vec<_> = GLASSES.with_borrow(|g| g.iter().filter_map(std::rc::Weak::upgrade).collect());
    for g in all {
        g.apply_live();
    }
}

unsafe extern "system" fn live_tick(hwnd: HWND, _: u32, id: usize, _: u32) {
    use windows::Win32::UI::WindowsAndMessaging::KillTimer;
    flush();
    let mine = GLASSES.with_borrow(|g| g.iter().filter_map(std::rc::Weak::upgrade).find(|g| g.hwnd == hwnd));
    if mine.as_ref().is_some_and(|g| g.busy.get()) {
        return;
    }
    if !mine.is_some_and(|g| g.follow()) {
        let _ = unsafe { KillTimer(Some(hwnd), id) };
    }
}

impl Glass {
    /// `hwnd` precisa ter sido criada com WS_EX_NOREDIRECTIONBITMAP.
    pub fn new(hwnd: HWND, radius: f32) -> Result<Self> {
        unsafe {
            let enable = BOOL(1);
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                &enable as *const _ as *const c_void,
                size_of::<BOOL>() as u32,
            )?;

            // Uma fila por thread: o segundo vidro (topbar) reaproveita a do primeiro.
            if DispatcherQueue::GetForCurrentThread().is_err() {
                let controller = CreateDispatcherQueueController(DispatcherQueueOptions {
                    dwSize: size_of::<DispatcherQueueOptions>() as u32,
                    threadType: DQTYPE_THREAD_CURRENT,
                    apartmentType: DQTAT_COM_STA,
                })?;
                QUEUE.with_borrow_mut(|q| *q = Some(controller));
            }
            let compositor = Compositor::new()?;
            let target = compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?;

            let visual = compositor.CreateSpriteVisual()?;
            visual.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
            visual.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;

            let shape = compositor.CreateRoundedRectangleGeometry()?;
            shape.SetCornerRadius(Vector2 { X: radius, Y: radius })?;
            visual.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;
            target.SetRoot(&visual)?;

            let inner = std::rc::Rc::new(Inner {
                hwnd,
                _target: target,
                compositor,
                visual,
                shape,
                own: RefCell::new(Own::default()),
                idle: Cell::new(false),
                job: Default::default(),
                busy: Cell::new(false),
                again: Cell::new(false),
                watch: Cell::new(false),
                to: Cell::new(HWND::default()),
                frosted: Cell::new(false),
                lens: RefCell::new(None),
                frost: RefCell::new(None),
                seen: RefCell::new(None),
                calm: Cell::new(0),
                gentle: Cell::new(0),
                due: Cell::new(None),
            });
            GLASSES.with_borrow_mut(|g| {
                g.retain(|w| w.strong_count() > 0);
                g.push(std::rc::Rc::downgrade(&inner));
            });
            Ok(Glass(inner))
        }
    }
}

impl Inner {
    /// Arredondamento dos cantos (o modo barra de tarefas usa 0).
    pub fn set_radius(&self, radius: f32) {
        let _ = self.shape.SetCornerRadius(Vector2 { X: radius, Y: radius });
    }

    pub fn resize(&self, w: f32, h: f32) {
        let _ = self.shape.SetSize(Vector2 { X: w, Y: h });
    }

    /// Recorte dentro da janela (o dock na animação: a janela é maior que a caixa).
    pub fn clip(&self, x: f32, y: f32, w: f32, h: f32) {
        let _ = self.shape.SetOffset(Vector2 { X: x, Y: y });
        let _ = self.shape.SetSize(Vector2 { X: w, Y: h });
    }

    /// Vidro do dock: com o Liquid Glass o fundo fica quase nítido, e uma foto velha apareceria
    /// (página rolando, vídeo). Enquanto o vidro está na tela, tira fotos seguidas.
    pub fn watch(&self) {
        self.watch.set(true);
    }

    /// Vidro de um painel: como [`Self::watch`], mas avisa a janela `to` e traz também o fundo
    /// desfocado do miolo ([`Self::panes`]).
    pub fn watch_panel(&self, to: HWND) {
        self.to.set(to);
        self.frosted.set(true);
        self.watch.set(true);
    }

    /// As duas imagens da lente de um painel: quase nítida e bem desfocada.
    pub fn panes(&self) -> Option<(std::sync::Arc<Backdrop>, std::sync::Arc<Backdrop>)> {
        let clear = self.lens()?;
        let frost = match mode() {
            Mode::Still => crate::still::get().and_then(|s| s.frost.clone()),
            _ => self.frost.borrow().clone(),
        };
        Some((clear, frost?))
    }

    /// O que a lente mostra agora; `None` = sem lente (desligada, ou modo em que não dá para ler o
    /// que está atrás: vidro do Windows e modo jogo).
    pub fn lens(&self) -> Option<std::sync::Arc<Backdrop>> {
        if !crate::config::liquid_glass() {
            return None;
        }
        match mode() {
            Mode::Live => self.lens.borrow().clone(),
            Mode::Still => crate::still::get().and_then(|s| s.clear.clone()),
            Mode::Dwm | Mode::Solid => None,
        }
    }

    /// Um passo do acompanhamento do fundo. `false` = nada a acompanhar (o timer pode parar).
    fn follow(&self) -> bool {
        if !self.watch.get() {
            return false;
        }
        if mode() != Mode::Live {
            // Leitura da tela presa: fica de olho, para o vidro voltar assim que ela responder.
            let wait = mode() == Mode::Still && crate::magnify::broken() && unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd) }.as_bool();
            if wait {
                unsafe { windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(self.hwnd), LIVE_TIMER, 500, Some(live_tick)) };
            }
            return wait;
        }
        let lens = crate::config::liquid_glass();
        if !lens {
            // Acabou de ser desligado: uma foto já, para o vidro comum.
            self.frost.take();
            if self.lens.take().is_some() {
                self.refresh_live(true);
                return true;
            }
        }
        if !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd) }.as_bool() {
            return false;
        }
        match self.due.get() {
            Some(at) if Instant::now() >= at => self.refresh_live(true),
            Some(_) => {}
            None => {
                let pace = pace(self.calm.get() >= CALM_AFTER, self.frosted.get() || !lens, crate::load::tight() || crate::minimize::busy(), self.gentle.get());
                self.due.set(Some(Instant::now() + pace));
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(self.hwnd), LIVE_TIMER, pace.as_millis() as u32, Some(live_tick));
                }
            }
        }
        true
    }

    /// Este vidro nunca aparece desfocado (fica com opacidade 0): não gasta foto nem imagem.
    pub fn set_idle(&self) {
        self.idle.set(true);
    }

    /// O DWM guarda o que está atrás e só re-amostra quando a janela muda; quando um app
    /// fecha ou minimiza por trás, o vidro fica com a cor antiga. Um pincel novo força a releitura.
    pub fn refresh(&self) {
        self.sync(true);
    }

    /// A janela de vidro acabou de ser posta/redimensionada.
    pub fn placed(&self) {
        self.sync(false);
    }

    /// A animação do dock parou: no desfoque ao vivo, uma foto final no lugar onde ele ficou.
    pub fn settled(&self) {
        if mode() == Mode::Live && !self.idle.get() {
            self.refresh_live(true);
        } else {
            self.sync(false);
        }
    }

    /// Põe no visual o pincel do modo atual e, se for imagem, na posição certa. `resample`: o que
    /// está atrás mudou.
    fn sync(&self, resample: bool) {
        if self.idle.get() {
            return;
        }
        match mode() {
            Mode::Live => {
                let mut r = RECT::default();
                if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
                    return;
                }
                // Mesmo lugar e tamanho (e nada mudou atrás): a foto continua valendo. Mudou
                // (animação do dock): no ritmo do limite de frequência, senão cada quadro pagaria uma foto.
                let st = self.own.borrow();
                let same = st.shown == Some(Mode::Live) && st.rect == Some((r.left, r.top, r.right, r.bottom));
                drop(st);
                if !same {
                    self.place_live(&r);
                }
                if resample || !same {
                    self.refresh_live(false);
                }
            }
            Mode::Still => {
                if !self.show_still() {
                    // A foto ainda não saiu (chega por WM_STILL): até lá, o vidro do Windows.
                    self.show_dwm(resample);
                }
            }
            Mode::Dwm => self.show_dwm(resample),
            Mode::Solid => self.show_solid(),
        }
    }

    fn leave_live(&self, st: &mut Own, next: Mode) {
        if st.shown == Some(Mode::Live) && next != Mode::Live {
            crate::magnify::release();
        }
        st.shown = Some(next);
    }

    fn show_dwm(&self, resample: bool) {
        let mut st = self.own.borrow_mut();
        if !resample && st.shown == Some(Mode::Dwm) {
            return;
        }
        if let Ok(brush) = self.compositor.CreateHostBackdropBrush() {
            let _ = self.visual.SetBrush(&brush);
            self.leave_live(&mut st, Mode::Dwm);
        }
    }

    fn show_solid(&self) {
        let mut st = self.own.borrow_mut();
        let Some(color) = solid() else { return };
        if st.shown == Some(Mode::Solid) && st.solid == color {
            return;
        }
        let [r, g, b] = color;
        if let Ok(brush) = self.compositor.CreateColorBrushWithColor(windows::UI::Color { A: 255, R: r, G: g, B: b }) {
            let _ = self.visual.SetBrush(&brush);
            st.solid = color;
            self.leave_live(&mut st, Mode::Solid);
        }
    }

    /// `false` = não há foto parada ainda.
    fn show_still(&self) -> bool {
        let Some(shot) = crate::still::get() else { return false };
        let mut r = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
            return false;
        }
        let mut st = self.own.borrow_mut();
        let st = &mut *st;
        let fresh = st.still_made != shot.made;
        if fresh {
            let Some(graphics) = self.graphics(&mut st.graphics) else { return false };
            if self.upload(&graphics, &mut st.still, &shot.px, shot.w, shot.h).is_none() {
                return false;
            }
            st.still_made = shot.made;
        }
        let Some(brush) = &st.still.brush else { return false };
        // A imagem fica presa à tela: mover ou redimensionar a janela só desloca o pincel.
        let _ = brush.SetStretch(CompositionStretch::None);
        let _ = brush.SetHorizontalAlignmentRatio(0.0);
        let _ = brush.SetVerticalAlignmentRatio(0.0);
        let down = crate::still::DOWN as f32;
        let _ = brush.SetScale(Vector2 { X: down, Y: down });
        let _ = brush.SetOffset(Vector2 { X: (shot.x - r.left) as f32, Y: (shot.y - r.top) as f32 });
        if fresh || st.shown != Some(Mode::Still) {
            let _ = self.visual.SetBrush(brush);
            self.leave_live(st, Mode::Still);
        }
        true
    }

    /// Tira uma foto do que está atrás da janela (sem as janelas do dock), desfoca e usa de fundo.
    /// Chamar depois de a janela de vidro já estar no lugar. `force`: sem o limite de frequência.
    ///
    /// A foto (ler a tela espera o compositor: até 17 ms) e o desfoque rodam numa thread à parte; na
    /// thread do dock isso travava um quadro inteiro a cada movimento do vidro.
    fn refresh_live(&self, force: bool) {
        let mut st = self.own.borrow_mut();
        let gap = if crate::load::tight() { PACE_TIGHT } else { Duration::from_millis(80) };
        if !force && st.last.is_some_and(|t| t.elapsed() < gap) {
            return;
        }
        if self.busy.get() {
            self.again.set(true);
            return;
        }
        let mut r = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
            return;
        }
        st.last = Some(Instant::now());
        st.rect = Some((r.left, r.top, r.right, r.bottom));
        drop(st);
        self.busy.set(true);
        self.due.set(None);
        let job = self.job.clone();
        let lens = self.watch.get() && crate::config::liquid_glass();
        let want = Want {
            lens,
            // Com a lente por cima, o vidro da Composition fica coberto: basta a primeira foto.
            glass: !lens || self.own.borrow().shown != Some(Mode::Live),
            first: self.own.borrow().shown != Some(Mode::Live),
            frost: lens && self.frosted.get(),
            tight: crate::load::tight(),
            seen: self.seen.borrow().clone(),
        };
        on_photo_thread(Box::new(move || {
            let shot = capture_blur(r, want);
            if let Ok(mut j) = job.lock() {
                *j = Some(shot);
            }
        }));
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(self.hwnd), LIVE_TIMER, 4, Some(live_tick));
        }
    }

    /// A foto ao vivo ficou pronta: manda para a Composition e põe no lugar.
    fn apply_live(&self) {
        let Some(shot) = self.job.lock().ok().and_then(|mut j| j.take()) else { return };
        self.busy.set(false);
        match shot {
            Some(Shot::New(shot)) if mode() == Mode::Live && !self.idle.get() => {
                self.calm.set(0);
                self.gentle.set(if shot.change == Change::Gentle { (self.gentle.get() + 1).min(10) } else { 0 });
                self.seen.replace(Some(shot.seen.clone()));
                if !shot.px.is_empty() {
                    self.show_live(&shot);
                }
                let lens = shot.clear.is_some();
                self.lens.replace(shot.clear);
                self.frost.replace(shot.frost);
                if lens {
                    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
                    unsafe {
                        let to = match self.to.get() {
                            to if to.is_invalid() => FindWindowW(windows::core::w!("Lumina"), None).ok(),
                            to => Some(to),
                        };
                        if let Some(to) = to {
                            let _ = PostMessageW(Some(to), WM_LENS, windows::Win32::Foundation::WPARAM(self.hwnd.0 as usize), LPARAM(0));
                        }
                    }
                }
            }
            Some(Shot::Same) => self.calm.set(self.calm.get().saturating_add(1)),
            // Não saiu foto: a anterior continua. Sem nenhuma (painel abrindo), ou com a leitura presa,
            // o plano de fundo desfocado até a próxima.
            None if crate::magnify::broken() || self.own.borrow().shown != Some(Mode::Live) => {
                self.show_still();
            }
            _ => {}
        }
        if self.again.replace(false) {
            self.refresh_live(true);
        }
    }

    /// A janela andou: a foto ao vivo atual vai junto (fica presa à tela) até sair a próxima.
    fn place_live(&self, r: &RECT) {
        let st = self.own.borrow();
        if let (Some((x, y)), Some(b), Some(Mode::Live)) = (st.live_at, &st.live.brush, st.shown) {
            let _ = b.SetOffset(Vector2 { X: (x - r.left) as f32, Y: (y - r.top) as f32 });
        }
    }

    fn show_live(&self, shot: &Capture) {
        let mut r = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut r) }.is_err() {
            return;
        }
        let mut st = self.own.borrow_mut();
        let st = &mut *st;
        let Some(graphics) = self.graphics(&mut st.graphics) else { return };
        let dims = st.live.dims;
        if self.upload(&graphics, &mut st.live, &shot.px, shot.w, shot.h).is_none() {
            return;
        }
        if let Some(b) = &st.live.brush {
            // Presa à grade da tela (como o vidro parado): o que não se mexe atrás do dock sai
            // igual em toda foto, e a animação não faz o fundo tremer. A posição é a da janela
            // agora (ela pode ter andado enquanto a foto era feita).
            let _ = b.SetStretch(CompositionStretch::None);
            let _ = b.SetHorizontalAlignmentRatio(0.0);
            let _ = b.SetVerticalAlignmentRatio(0.0);
            let _ = b.SetScale(Vector2 { X: DOWN as f32, Y: DOWN as f32 });
            let _ = b.SetOffset(Vector2 { X: (shot.x - r.left) as f32, Y: (shot.y - r.top) as f32 });
            st.live_at = Some((shot.x, shot.y));
            if st.shown != Some(Mode::Live) || dims != (shot.w, shot.h) {
                let _ = self.visual.SetBrush(b);
                st.shown = Some(Mode::Live);
            }
        }
    }

    fn graphics(&self, slot: &mut Option<CompositionGraphicsDevice>) -> Option<CompositionGraphicsDevice> {
        if slot.is_none() {
            let (device, _) = d3d()?;
            *slot = Some(unsafe { self.compositor.cast::<ICompositorInterop>().ok()?.CreateGraphicsDevice(&device).ok()? });
        }
        slot.clone()
    }

    fn upload(&self, graphics: &CompositionGraphicsDevice, image: &mut Image, px: &[u8], w: i32, h: i32) -> Option<()> {
        use windows::Foundation::Size;
        use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
        use windows::Win32::Graphics::Direct3D11::{D3D11_BOX, ID3D11Texture2D};
        let (_, context) = d3d()?;
        unsafe {
            if image.surface.is_none() || image.dims != (w, h) {
                let surface = graphics
                    .CreateDrawingSurface(
                        Size { Width: w as f32, Height: h as f32 },
                        DirectXPixelFormat::B8G8R8A8UIntNormalized,
                        DirectXAlphaMode::Premultiplied,
                    )
                    .ok()?;
                image.brush = Some(self.compositor.CreateSurfaceBrushWithSurface(&surface).ok()?);
                image.surface = Some(surface);
                image.dims = (w, h);
            }
            let interop = image.surface.as_ref()?.cast::<ICompositionDrawingSurfaceInterop>().ok()?;
            let mut at = POINT::default();
            let tex: ID3D11Texture2D = interop.BeginDraw(None, &mut at).ok()?;
            let region = D3D11_BOX {
                left: at.x as u32,
                top: at.y as u32,
                front: 0,
                right: (at.x + w) as u32,
                bottom: (at.y + h) as u32,
                back: 1,
            };
            context.UpdateSubresource(&tex, 0, Some(&region), px.as_ptr() as *const c_void, (w * 4) as u32, 0);
            interop.EndDraw().ok()?;
        }
        Some(())
    }

    /// Opacidade do vidro (0..1), usada na animação de abrir dos painéis.
    pub fn set_opacity(&self, opacity: f32) {
        let _ = self.visual.SetOpacity(opacity);
    }
}

// ---------------------------------------------------------------------------------------------
// Desfoque próprio
// ---------------------------------------------------------------------------------------------

/// "Efeitos de transparência" do Windows (Configurações > Personalização > Cores); relido a cada 1 s.
pub fn windows_transparency() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;
    static AT: AtomicU64 = AtomicU64::new(0);
    static ON: AtomicBool = AtomicBool::new(true);
    let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    let at = AT.load(Ordering::Relaxed);
    if at == 0 || now.wrapping_sub(at) >= 1000 {
        let mut value = 1u32;
        let mut size = 4u32;
        let ok = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("EnableTransparency"),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut value as *mut u32 as *mut c_void),
                Some(&mut size),
            )
        }
        .is_ok();
        ON.store(!ok || value != 0, Ordering::Relaxed);
        AT.store(now.max(1), Ordering::Relaxed);
    }
    ON.load(Ordering::Relaxed)
}

thread_local! {
    static D3D: RefCell<Option<(windows::Win32::Graphics::Direct3D11::ID3D11Device, windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext)>> =
        const { RefCell::new(None) };
}

/// Dispositivo D3D11 da thread (só para mandar a imagem borrada à Composition).
/// Por software (WARP): só copia a imagem pronta, e o dispositivo de vídeo carregaria o driver e
/// o compilador de shaders no processo (cerca de 35 MB a mais, medido numa Intel UHD).
fn d3d() -> Option<(windows::Win32::Graphics::Direct3D11::ID3D11Device, windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext)> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
    use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice};
    if let Some(d) = D3D.with_borrow(Clone::clone) {
        return Some(d);
    }
    for kind in [D3D_DRIVER_TYPE_WARP, D3D_DRIVER_TYPE_HARDWARE] {
        let mut device = None;
        let mut context = None;
        let made = unsafe {
            D3D11CreateDevice(
                None,
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        if made.is_ok()
            && let (Some(d), Some(c)) = (device, context)
        {
            D3D.with_borrow_mut(|x| *x = Some((d.clone(), c.clone())));
            return Some((d, c));
        }
    }
    None
}

/// Divisor da foto: o desfoque é feito em 1/4 do tamanho e a Composition amplia (suave).
const DOWN: i32 = 4;
/// Folga ao redor da janela (pixels da tela) para o desfoque não ficar escuro/claro na borda.
const PAD: i32 = 32;

/// Foto desfocada do que está atrás de uma janela: BGRA opaco em 1/[`DOWN`], com o canto de cima
/// à esquerda em (`x`, `y`) da tela.
struct Capture {
    /// O que foi lido, para comparar com a próxima (ver [`Shot::Same`]).
    seen: Seen,
    change: Change,
    /// A mesma área quase nítida, para a lente do Liquid Glass.
    clear: Option<std::sync::Arc<Backdrop>>,
    /// O desfoque comum, para o miolo da lente de um painel.
    frost: Option<std::sync::Arc<Backdrop>>,
    /// Vazia quando só a lente foi pedida.
    px: Vec<u8>,
    w: i32,
    h: i32,
    x: i32,
    y: i32,
}

/// Uma foto como veio da tela (já reduzida, antes do desfoque) e o resumo de onde e com que ajustes.
#[derive(Clone)]
struct Seen {
    key: u64,
    px: std::sync::Arc<Vec<u8>>,
}

/// O que uma foto tem de trazer.
struct Want {
    /// A imagem da lente.
    lens: bool,
    /// O desfoque comum, para a Composition.
    glass: bool,
    /// Nenhuma foto na tela ainda: não vale responder [`Shot::Same`].
    first: bool,
    /// O desfoque comum, para o miolo da lente de um painel.
    frost: bool,
    /// Aliviando: imagem da lente em 1/4 do tamanho, e não em metade.
    tight: bool,
    /// A foto anterior.
    seen: Option<Seen>,
}

enum Shot {
    New(Capture),
    /// Nada mudou atrás desde a foto anterior: nem desfoca de novo.
    Same,
}

/// Folga da foto com a lente: o dock cresce no zoom e desliza ao aparecer sem sair da imagem.
const LENS_PAD: (i32, i32) = (160, 112);
/// Nos painéis a lente só puxa imagem de dentro da placa: basta a folga do desfoque e do deslize ao abrir.
const PANEL_PAD: (i32, i32) = (PAD, 64);
/// A imagem da lente é guardada em metade do tamanho.
const LENS_DOWN: i32 = 2;

/// Imagem da lente a partir da tela lida (BGRA `w` x `h`, canto em `x`, `y`). `strength`: 0..100.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub fn lens_image(full: &[u8], w: i32, h: i32, x: i32, y: i32, strength: f32, sat: f32, bright: f32) -> Backdrop {
    let (px, w, h) = shrink_by::<{ LENS_DOWN as usize }>(full, w, h);
    let mut back = Backdrop { px, w, h, x, y, down: LENS_DOWN };
    soften(&mut back, strength, sat, bright);
    back
}

/// Desfoque leve da lente (mais que isso e a distorção some); 0 = vidro limpo.
pub fn soften(back: &mut Backdrop, strength: f32, sat: f32, bright: f32) {
    let radius = (strength * 0.025 * LENS_DOWN as f32 / back.down as f32).round() as usize;
    if radius > 0 || sat != 1.0 || bright != 0.0 {
        blur(&mut back.px, back.w as usize, back.h as usize, radius, sat, bright);
    }
}

/// `from` puxado para trás até a grade de [`DOWN`] pixels que começa em `origin`. Com a área
/// sempre na mesma grade, um pixel da tela cai sempre no mesmo bloco da foto reduzida.
fn snap(from: i32, origin: i32) -> i32 {
    origin + (from - origin).div_euclid(DOWN) * DOWN
}

/// Foto desfocada do que está atrás de `r` (coordenadas da tela), com folga em volta.
fn capture_blur(r: RECT, want: Want) -> Option<Shot> {
    let lens = want.lens;
    if r.right - r.left < DOWN || r.bottom - r.top < DOWN {
        return None;
    }
    let monitor = crate::screen::monitor_of(r);
    // Área lida da tela (com folga), cortada ao monitor e presa à grade.
    let (pad_x, pad_y) = match (lens, want.frost) {
        (true, true) => PANEL_PAD,
        (true, false) => LENS_PAD,
        _ => (PAD, PAD),
    };
    let within = |b: RECT| RECT {
        left: snap((r.left - pad_x).max(b.left), b.left),
        top: snap((r.top - pad_y).max(b.top), b.top),
        // Lados múltiplos da grade: só blocos inteiros.
        right: (snap(r.right + pad_x + DOWN - 1, b.left)).min(b.right),
        bottom: (snap(r.bottom + pad_y + DOWN - 1, b.top)).min(b.bottom),
    };
    let sized = |a: RECT| a.right - a.left >= DOWN && a.bottom - a.top >= DOWN;
    // Reduzida pela média de cada bloco: o StretchBlt antigo pegava um pixel de cada 16, e texto ou
    // bordas atrás do dock piscavam. A lente usa 1/2 do tamanho; o resto (e a lente aliviando), 1/4.
    let down = if lens && !want.tight { LENS_DOWN } else { DOWN };
    let (strength, sat, bright) = (crate::config::glass_blur(), crate::config::glass_sat() / 100.0, crate::config::glass_bright() * 2.55);
    let read = |part: Vec<u8>, a: RECT| {
        let (sx0, sy0, sw, sh) = (a.left, a.top, a.right - a.left, a.bottom - a.top);
        let (w, h) = ((sw + down - 1) / down, (sh + down - 1) / down);
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        (sx0, sy0, sw, sh, lens, want.tight, strength as i32, (sat * 100.0) as i32, bright as i32).hash(&mut hash);
        let key = hash.finish();
        let change = match want.seen.as_ref().filter(|s| s.key == key) {
            Some(s) => change(&s.px, &part),
            None => Change::Strong,
        };
        // Compara sempre com a que está na tela: mudanças invisíveis somadas acabam aparecendo.
        if !want.first && change == Change::Nothing {
            return Err(Shot::Same);
        }
        let now = (Seen { key, px: std::sync::Arc::new(part.clone()) }, change);
        let small = match (want.glass || want.frost, down == DOWN) {
            (false, _) => Default::default(),
            (true, true) => (if lens { part.clone() } else { Vec::new() }, w, h),
            (true, false) => shrink_by::<{ (DOWN / LENS_DOWN) as usize }>(&part, w, h),
        };
        if !lens {
            return Ok((now, None, (part, w, h)));
        }
        let mut back = Backdrop { px: part, w, h, x: sx0, y: sy0, down };
        soften(&mut back, strength, sat, bright);
        Ok((now, Some(std::sync::Arc::new(back)), small))
    };
    let area = within(monitor);
    if !sized(area) {
        return None;
    }
    let (sx0, sy0, sw, sh) = (area.left, area.top, area.right - area.left, area.bottom - area.top);
    let full = crate::magnify::read(area)?;
    let part = if down == DOWN { shrink(&full, sw, sh).0 } else { shrink_by::<{ LENS_DOWN as usize }>(&full, sw, sh).0 };
    let got = read(part, area);
    let ((seen, change), clear, (mut small, bw, bh)) = match got {
        Ok(new) => new,
        Err(same) => return Some(same),
    };
    let sharp = want.frost.then(|| small.clone());
    if want.glass || want.frost {
        finish(&mut small, bw as usize, bh as usize);
    }
    let soft = |px: Vec<u8>| std::sync::Arc::new(Backdrop { px, w: bw, h: bh, x: sx0, y: sy0, down: DOWN });
    let frost = sharp.map(|mut px| {
        frost_over(&mut px, &small);
        soft(px)
    });
    let px = if want.glass { small } else { Vec::new() };
    Some(Shot::New(Capture { seen, change, clear, frost, px, w: bw, h: bh, x: sx0, y: sy0 }))
}

/// Média de cada bloco [`DOWN`] x [`DOWN`] de uma imagem BGRA `w` x `h` (saída opaca).
pub fn shrink(full: &[u8], w: i32, h: i32) -> (Vec<u8>, i32, i32) {
    shrink_by::<{ DOWN as usize }>(full, w, h)
}

/// O fator é constante de compilação: assim o laço de dentro é desenrolado (roda a cada foto da lente).
fn shrink_by<const D: usize>(full: &[u8], w: i32, h: i32) -> (Vec<u8>, i32, i32) {
    let (w, h) = (w as usize, h as usize);
    let (sw, sh) = (w.div_ceil(D), h.div_ceil(D));
    let mut out = vec![255u8; sw * sh * 4];
    let mut sums = vec![[0u32; 3]; sw];
    for (y, line) in out.chunks_exact_mut(sw * 4).enumerate() {
        sums.fill([0; 3]);
        let rows = y * D..(y * D + D).min(h);
        let tall = rows.len();
        for yy in rows {
            for (sum, block) in sums.iter_mut().zip(full[yy * w * 4..][..w * 4].chunks(D * 4)) {
                for p in block.chunks_exact(4) {
                    for c in 0..3 {
                        sum[c] += p[c] as u32;
                    }
                }
            }
        }
        for (x, (out, sum)) in line.chunks_exact_mut(4).zip(&sums).enumerate() {
            let n = (tall * D.min(w - x * D)) as u32;
            for c in 0..3 {
                out[c] = ((sum[c] + n / 2) / n) as u8;
            }
        }
    }
    (out, sw as i32, sh as i32)
}

/// O miolo do vidro de um painel: `px` (nítida) coberta pela mesma imagem desfocada. Sobra um pouco
/// da nítida, e é o que faz o miolo parecer vidro e não só um borrão.
pub fn frost_over(px: &mut [u8], blurred: &[u8]) {
    for (p, b) in px.iter_mut().zip(blurred) {
        *p = ((*p as u32 * 56 + *b as u32 * 200 + 128) >> 8) as u8;
    }
}

/// Desfoque, saturação e brilho escolhidos nas Configurações, numa imagem BGRA já reduzida.
pub fn finish(px: &mut [u8], w: usize, h: usize) {
    // Intensidade (0..100%): 1 a 7 pixels da foto reduzida por passada; 50% = 4 (padrão).
    let radius = 1 + (crate::config::glass_blur() * 0.06).round() as usize;
    blur(px, w, h, radius, crate::config::glass_sat() / 100.0, crate::config::glass_bright() * 2.55);
}

/// Bits a mais de precisão durante o desfoque: só arredonda para 8 bits no fim.
const FRAC: f32 = 64.0;
/// Pontilhado ordenado 4x4 para o arredondamento final.
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Três passadas de caixa (quase um gaussiano) em 16 bits e um único arredondamento final,
/// pontilhado. Antes cada uma das 6 passadas cortava para baixo em 8 bits: o vidro saía mais
/// escuro e com faixas nos degradês escuros. O canal alfa fica como está.
fn blur(px: &mut [u8], w: usize, h: usize, radius: usize, sat: f32, bright: f32) {
    if w == 0 || h == 0 {
        return;
    }
    let mut a: Vec<u16> = px.chunks_exact(4).flat_map(|p| [0, 1, 2].map(|c| (p[c] as f32 * FRAC) as u16)).collect();
    let mut b = vec![0u16; a.len()];
    // Raio 0 (lente com pouco desfoque) só acerta as cores.
    for _ in 0..if radius > 0 { 3 } else { 0 } {
        blur_rows(&a, &mut b, w, h, radius);
        blur_cols(&b, &mut a, w, h, radius);
    }
    let adjust = sat != 1.0 || bright != 0.0;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 3;
            let (mut cb, mut cg, mut cr) = (a[i] as f32 / FRAC, a[i + 1] as f32 / FRAC, a[i + 2] as f32 / FRAC);
            if adjust {
                let gray = 0.114 * cb + 0.587 * cg + 0.299 * cr;
                let f = |c: f32| gray + (c - gray) * sat + bright;
                (cb, cg, cr) = (f(cb), f(cg), f(cr));
            }
            // floor(v + d), d espalhado em (0, 1): na média dá v, sem degraus. O `as u8` já corta a
            // fração e prende em 0..255 (`floor` aqui vira chamada de função e pesa).
            let d = (BAYER[y & 3][x & 3] as f32 + 0.5) / 16.0;
            let q = |c: f32| (c + d) as u8;
            let o = (y * w + x) * 4;
            (px[o], px[o + 1], px[o + 2]) = (q(cb), q(cg), q(cr));
        }
    }
}

/// Caixa horizontal de raio `r` (3 canais seguidos por pixel), borda repetida.
fn blur_rows(src: &[u16], dst: &mut [u16], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let last = w as isize - 1;
    for (row, out) in src.chunks_exact(w * 3).zip(dst.chunks_exact_mut(w * 3)).take(h) {
        let at = |i: isize| {
            let i = i.clamp(0, last) as usize * 3;
            [row[i] as i32, row[i + 1] as i32, row[i + 2] as i32]
        };
        let mut sum = [0i32; 3];
        for k in -(r as isize)..=r as isize {
            let p = at(k);
            (0..3).for_each(|c| sum[c] += p[c]);
        }
        for (x, o) in out.chunks_exact_mut(3).enumerate() {
            let (add, sub) = (at((x + r + 1) as isize), at(x as isize - r as isize));
            for c in 0..3 {
                o[c] = (sum[c] as f32 * inv + 0.5) as i32 as u16;
                sum[c] += add[c] - sub[c];
            }
        }
    }
}

/// Caixa vertical: soma por coluna, percorrendo as linhas em ordem (lê a memória na sequência).
fn blur_cols(src: &[u16], dst: &mut [u16], w: usize, h: usize, r: usize) {
    // Multiplicar pelo inverso (e não dividir) deixa o compilador fazer 4 colunas por vez.
    let inv = 1.0 / (2 * r + 1) as f32;
    let stride = w * 3;
    let line = |y: isize| &src[y.clamp(0, h as isize - 1) as usize * stride..][..stride];
    let mut sum = vec![0i32; stride];
    for k in -(r as isize)..=r as isize {
        for (s, v) in sum.iter_mut().zip(line(k)) {
            *s += *v as i32;
        }
    }
    for (y, out) in dst.chunks_exact_mut(stride).take(h).enumerate() {
        let (add, sub) = (line((y + r + 1) as isize), line(y as isize - r as isize));
        for (((o, s), a), b) in out.iter_mut().zip(&mut sum).zip(add).zip(sub) {
            // SAFETY: a média fica entre 0 e 255 * FRAC, e cabe. Sem a checagem, o laço vira SIMD.
            *o = unsafe { (*s as f32 * inv + 0.5).to_int_unchecked::<i32>() } as u16;
            *s += *a as i32 - *b as i32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jogo_vence_e_foto_ao_vivo_so_pedida() {
        assert_eq!(choose(true, true, true), Mode::Solid);
        assert_eq!(choose(false, true, true), Mode::Live);
        assert_eq!(choose(false, false, true), Mode::Still);
        assert_eq!(choose(false, false, false), Mode::Dwm);
    }

    #[test]
    fn texto_acompanha_a_cor_lisa() {
        assert!(bright([245, 245, 247]));
        // As outras cores oferecidas ficam com texto branco.
        let dark = crate::glassprof::TINTS.iter().filter_map(|(_, c)| *c).filter(|c| !bright(*c)).count();
        assert_eq!(dark, crate::glassprof::TINTS.len() - 2);
    }

    #[test]
    fn vidro_cede_a_vez_no_aperto() {
        assert_eq!(pace(false, false, false, 0), PACE);
        assert_eq!(pace(false, true, false, 0), PACE_PANEL);
        assert_eq!(pace(false, false, true, 0), PACE_TIGHT);
        assert_eq!(pace(true, false, true, 0), PACE_CALM);
        // Fundo mudando de leve: vai espaçando até o limite.
        assert_eq!(pace(false, true, false, 1), PACE_PANEL * 2);
        assert_eq!(pace(false, true, false, 10), PACE_GENTLE);
        assert_eq!(pace(false, false, false, 10), PACE_GENTLE);
    }

    #[test]
    fn tamanho_da_mudanca_atras_do_vidro() {
        let old = vec![100u8; 400 * 4];
        let with = |n: usize, by: u8| {
            let mut v = old.clone();
            v[..n * 4].fill(100 + by);
            v
        };
        assert_eq!(change(&old, &with(400, 2)), Change::Nothing);
        assert_eq!(change(&old, &with(400, 9)), Change::Gentle);
        assert_eq!(change(&old, &with(3, 90)), Change::Gentle);
        assert_eq!(change(&old, &with(40, 90)), Change::Strong);
        assert_eq!(change(&old, &old[4..]), Change::Strong);
    }

    /// A conta antiga (com divisão), para conferir a nova.
    fn antigo(px: &mut [u8], w: usize, h: usize, radius: usize, sat: f32, bright: f32) {
        if w == 0 || h == 0 {
            return;
        }
        let mut a: Vec<u16> = px.chunks_exact(4).flat_map(|p| [0, 1, 2].map(|c| (p[c] as f32 * FRAC) as u16)).collect();
        let mut b = vec![0u16; a.len()];
        for _ in 0..3 {
            antigo_rows(&a, &mut b, w, h, radius);
            antigo_cols(&b, &mut a, w, h, radius);
        }
        let adjust = sat != 1.0 || bright != 0.0;
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 3;
                let (mut cb, mut cg, mut cr) = (a[i] as f32 / FRAC, a[i + 1] as f32 / FRAC, a[i + 2] as f32 / FRAC);
                if adjust {
                    let gray = 0.114 * cb + 0.587 * cg + 0.299 * cr;
                    let f = |c: f32| gray + (c - gray) * sat + bright;
                    (cb, cg, cr) = (f(cb), f(cg), f(cr));
                }
                // floor(v + d), d espalhado em (0, 1): na média dá v, sem degraus.
                let d = (BAYER[y & 3][x & 3] as f32 + 0.5) / 16.0;
                let q = |c: f32| (c + d).floor().clamp(0.0, 255.0) as u8;
                let o = (y * w + x) * 4;
                (px[o], px[o + 1], px[o + 2]) = (q(cb), q(cg), q(cr));
            }
        }
    }

    fn antigo_rows(src: &[u16], dst: &mut [u16], w: usize, h: usize, r: usize) {
        let n = (2 * r + 1) as u32;
        let last = w as isize - 1;
        for y in 0..h {
            let row = &src[y * w * 3..(y + 1) * w * 3];
            let out = &mut dst[y * w * 3..(y + 1) * w * 3];
            for c in 0..3 {
                let at = |i: isize| row[i.clamp(0, last) as usize * 3 + c] as u32;
                let mut sum: u32 = (-(r as isize)..=r as isize).map(at).sum();
                for x in 0..w {
                    out[x * 3 + c] = ((sum + n / 2) / n) as u16;
                    sum = sum + at((x + r + 1) as isize) - at(x as isize - r as isize);
                }
            }
        }
    }

    fn antigo_cols(src: &[u16], dst: &mut [u16], w: usize, h: usize, r: usize) {
        let n = (2 * r + 1) as u32;
        let stride = w * 3;
        let line = |y: isize| y.clamp(0, h as isize - 1) as usize * stride;
        let mut sum = vec![0u32; stride];
        for k in -(r as isize)..=r as isize {
            let o = line(k);
            for (s, v) in sum.iter_mut().zip(&src[o..o + stride]) {
                *s += *v as u32;
            }
        }
        for y in 0..h {
            let (add, sub, o) = (line((y + r + 1) as isize), line(y as isize - r as isize), y * stride);
            for i in 0..stride {
                dst[o + i] = ((sum[i] + n / 2) / n) as u16;
                sum[i] = sum[i] + src[add + i] as u32 - src[sub + i] as u32;
            }
        }
    }

    #[test]
    fn desfoque_novo_igual_ao_antigo() {
        let mut seed = 7u32;
        for (w, h) in [(1, 1), (3, 40), (113, 61), (200, 150)] {
            let px: Vec<u8> = (0..w * h * 4)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 24) as u8
                })
                .collect();
            for (r, sat, bright) in [(0, 1.3, 0.0), (1, 1.0, 0.0), (4, 1.4, 12.0), (7, 0.5, -40.0)] {
                let (mut a, mut b) = (px.clone(), px.clone());
                antigo(&mut a, w, h, r, sat, bright);
                blur(&mut b, w, h, r, sat, bright);
                assert!(a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 1), "{w}x{h}, raio {r}");
            }
        }
    }

    /// Quanto processador gasta cada foto de um painel e do dock (processo inteiro, com o driver).
    /// `cargo test --release custo_da_foto -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn custo_da_foto() {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let cpu = || {
            let (mut a, mut b, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u) };
            let ms = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0;
            ms(k) + ms(u)
        };
        let m = crate::screen::monitor_of(RECT { left: 10, top: 10, right: 20, bottom: 20 });
        let panel = RECT { left: m.right - 420, top: m.top + 40, right: m.right - 20, bottom: m.top + 600 };
        let dock = RECT { left: 560, top: m.bottom - 80, right: 1360, bottom: m.bottom - 8 };
        for (name, r) in [("painel 400x560", panel), ("dock 800x72", dock)] {
            for (kind, lens, first) in [("fundo mexendo", false, true), ("fundo parado", false, false), ("com lente, mexendo", true, true)] {
                let mut seen: Option<Seen> = None;
                let mut shot = |first| {
                    let want = Want { lens, glass: !lens, first, frost: false, tight: false, seen: seen.clone() };
                    if let Some(Shot::New(c)) = capture_blur(r, want) {
                        seen = Some(c.seen);
                    }
                };
                shot(true);
                const N: u32 = 120;
                let (c, at) = (cpu(), Instant::now());
                let mut busy = Duration::ZERO;
                for _ in 0..N {
                    let one = Instant::now();
                    shot(first);
                    busy += one.elapsed();
                    std::thread::sleep(Duration::from_millis(33).saturating_sub(one.elapsed()));
                }
                let (used, all) = (cpu() - c, at.elapsed().as_secs_f64() * 1000.0);
                println!("{name}, {kind}: {:.2} ms de CPU por foto, {:.2} ms de espera; {:.1}% de um núcleo no ritmo de {:.0} fotos/s", used / N as f64, busy.as_secs_f64() * 1000.0 / N as f64, used / all * 100.0, N as f64 * 1000.0 / all);
            }
        }
        crate::magnify::release();
    }

    /// Onde vai a CPU de uma foto do dock, etapa por etapa (processo inteiro).
    /// `cargo test --release etapas_da_foto -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn etapas_da_foto() {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let cpu = || {
            let (mut a, mut b, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u) };
            [k, u].map(|f| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0)
        };
        let m = crate::screen::monitor_of(RECT { left: 10, top: 10, right: 20, bottom: 20 });
        let area = |w: i32, h: i32| RECT { left: m.left + 528, top: m.bottom - h, right: m.left + 528 + w, bottom: m.bottom };
        let dock = RECT { left: m.left + 560, top: m.bottom - 80, right: m.left + 1360, bottom: m.bottom - 8 };
        let steps: [(&str, Box<dyn Fn()>); 6] = [
            ("lista de janelas", Box::new(|| drop(crate::magnify::own_windows()))),
            ("Lupa 896x192", Box::new(move || drop(crate::magnify::read(area(896, 192))))),
            ("Lupa 896x128", Box::new(move || drop(crate::magnify::read(area(896, 128))))),
            ("Lupa 896x64", Box::new(move || drop(crate::magnify::read(area(896, 64))))),
            ("Lupa 128x64", Box::new(move || drop(crate::magnify::read(area(128, 64))))),
            ("foto inteira do dock", Box::new(move || drop(capture_blur(dock, Want { lens: false, glass: true, first: true, frost: false, tight: false, seen: None })))),
        ];
        for (name, step) in steps {
            step();
            let c = cpu();
            for _ in 0..150 {
                let one = Instant::now();
                step();
                std::thread::sleep(Duration::from_millis(33).saturating_sub(one.elapsed()));
            }
            let d = cpu();
            println!("{name}: {:.2} ms (sistema {:.2}, nosso {:.2})", (d[0] + d[1] - c[0] - c[1]) / 150.0, (d[0] - c[0]) / 150.0, (d[1] - c[1]) / 150.0);
        }
        crate::magnify::release();
    }

    #[test]
    fn grade_da_foto_ao_vivo() {
        assert_eq!(snap(10, 0), 8);
        assert_eq!(snap(8, 0), 8);
        assert_eq!(snap(-3, -1920), -4);
        // Janela andando 1 px: a área lida só pula de 4 em 4.
        assert_eq!((snap(101, 0), snap(102, 0), snap(103, 0), snap(104, 0)), (100, 100, 100, 104));
    }

    #[test]
    fn reduz_pela_media_do_bloco() {
        // 8x4: metade esquerda 0, metade direita 200.
        let full: Vec<u8> = (0..32).flat_map(|i| [if i % 8 < 4 { 0 } else { 200 }; 4]).collect();
        assert_eq!(shrink(&full, 8, 4), (vec![0, 0, 0, 255, 200, 200, 200, 255], 2, 1));
        // Linha com 1 pixel claro em 16: a média vê, o "um a cada 16" de antes não via.
        let mut dot = vec![0u8; 4 * 4 * 4];
        dot[5 * 4..5 * 4 + 3].copy_from_slice(&[160, 160, 160]);
        assert_eq!(shrink(&dot, 4, 4).0[..3], [10, 10, 10]);
    }

    fn mean(px: &[u8]) -> f64 {
        px.chunks_exact(4).map(|p| p[0] as f64).sum::<f64>() / (px.len() / 4) as f64
    }

    #[test]
    fn desfoque_nao_escurece() {
        // Xadrez 10/11 (fundo escuro): a média tem de continuar 10,5.
        let (w, h) = (64, 32);
        let mut px: Vec<u8> = (0..w * h).flat_map(|i| { let v = 10 + ((i % w + i / w) % 2) as u8; [v, v, v, 255] }).collect();
        blur(&mut px, w, h, 4, 1.0, 0.0);
        assert!((mean(&px) - 10.5).abs() < 0.1, "média {}", mean(&px));
        assert!(px.chunks_exact(4).all(|p| p[3] == 255));
    }

    #[test]
    fn degrade_escuro_sem_faixas() {
        // Degradê escuro que sobe 1 nível a cada 8 px: arredondado sem pontilhado, o desfoque
        // devolve faixas lisas de 8 px (que a ampliação de 4x vira degraus de 32 px na tela).
        let (w, h) = (256, 16);
        let mut px: Vec<u8> = (0..w * h).flat_map(|i| { let v = 20 + ((i % w) / 8) as u8; [v, v, v, 255] }).collect();
        blur(&mut px, w, h, 7, 1.0, 0.0);
        let row = &px[8 * w * 4 + 32 * 4..9 * w * 4 - 32 * 4];
        let longest = row.chunks_exact(4).collect::<Vec<_>>().chunk_by(|a, b| a[0] == b[0]).map(<[_]>::len).max().unwrap();
        assert!(longest <= 4, "faixa de {longest} px");
    }

    #[test]
    fn imagem_lisa_continua_igual() {
        let mut px = [37u8, 90, 200, 255].repeat(40 * 20);
        blur(&mut px, 40, 20, 5, 1.0, 0.0);
        assert!(px.chunks_exact(4).all(|p| p == [37, 90, 200, 255]));
    }

    #[test]
    fn tempo_da_tela_inteira() {
        // Dois monitores (4480x1440) em 1/4: 1120x360, raio padrão.
        let (w, h) = (1120, 360);
        let mut px: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, (i % 97) as u8, (i % 13) as u8, 255]).collect();
        let t = std::time::Instant::now();
        blur(&mut px, w, h, 4, 1.1, 5.0);
        eprintln!("desfoque 1120x360: {:?}", t.elapsed());
    }
}
