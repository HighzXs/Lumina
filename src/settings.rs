//! Janela de Configurações do Lumina: janela normal do Windows (barra de título, Alt+Tab,
//! ícone no dock) com fundo Mica, barra lateral de seções e cartões à direita. O desenho usa
//! o mesmo kit dos painéis (`panel.rs`): paleta, texto, interruptor e controle deslizante.
//! As opções ficam em `config.rs` (a animação em `animcfg.rs`) e valem na hora.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Instant;

use tiny_skia::{PathBuilder, Pixmap, PixmapMut, Rect, Stroke, Transform};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, w};

use crate::animcfg::{self, Effect, Who};
use crate::style;
use crate::animprof::{self, Profile};
use crate::glassprof;
use crate::config::{self, Module, Slot, Zone as BarZone};
use crate::i18n::tr;
use crate::panel::{self, Buffer, Font, Palette, Text, TextOp, WHITE, paint, rgba};
use crate::topbar::rounded_rect;

const URL: &str = "https://github.com/HighzXs/Lumina";
const WM_MOUSELEAVE: u32 = 0x02A3;
/// Área interna da janela e largura da barra lateral (px antes da escala).
const WIDTH: f32 = 820.0;
const HEIGHT: f32 = 680.0;
const SIDEBAR: f32 = 230.0;
const ROW: f32 = 60.0;
/// Linhas mais baixas na página da barra do topo (cabe tudo sem rolagem).
const ROW_COMPACT: f32 = 48.0;
const LOOK_PAGE: usize = 1;
const ICON_PAGE: usize = 2;
const BAR_PAGE: usize = 4;
const ANIM_PAGE: usize = 3;
/// Editor da animação Bloco: abas + gráfico da curva e prévia ao vivo.
const EDITOR_H: f32 = 216.0;
/// Altura do cartão dos temas de ícones e lado de cada amostra.
const SKINS_H: f32 = 104.0;
const SKIN_SIDE: f32 = 46.0;
/// Alturas dos cartões da aba Ícones: apps com a prévia, e símbolos.
const STUDIO_H: f32 = 148.0;
const GLYPHS_H: f32 = 104.0;
/// Timer da prévia ao vivo (~60 quadros/s).
const PREVIEW_TIMER: usize = 7;
const CARD_RADIUS: f32 = 10.0;

/// Seções da barra lateral: nome e glifo (Segoe Fluent Icons).
const PAGES: [(&str, u16); 6] =
    [("Dock", 0xE71D), ("Aparência", 0xE790), ("Ícones", 0xE771), ("Animações", 0xE768), ("Barra do topo", 0xE7F4), ("Geral", 0xE713)];

#[derive(Clone, Copy, PartialEq)]
enum Opt {
    IconSize,
    Radius,
    Opacity,
    Padding,
    Gap,
    Margin,
    Magnify,
    MagnifySize,
    AutoHide,
    Downloads,
    Trash,
    TaskbarMode,
    LiquidGlass,
    /// Cor em edição (ver [`slot`]).
    Hue,
    Sat,
    Lum,
    /// Estilo próprio dos ícones.
    StyleOn,
    StCorner,
    StSize,
    StOpacity,
    StShine,
    StShadow,
    GlassBlur,
    GlassSat,
    GlassBright,
    TopbarEnabled,
    DockAllMonitors,
    Previews,
        /// Editor da animação Bloco (vale para a aba escolhida: abrir ou minimizar).
    AnimDur,
    AnimRound,
    AnimSquare,
    AnimBlur,
    AnimFade,
    AnimSpring,
    AnimLight,
    GameMode,
    Relief,
    DockFirst,
    Rest,
    Clock24,
    ClockSeconds,
    ClockDate,
    AllMonitors,
    Autostart,
    WinKey,
    AutoUpdate,
}

/// O que uma área clicável faz.
#[derive(Clone, Copy, PartialEq)]
enum Act {
    Page(usize),
    Toggle(Opt),
    /// Trilho do controle deslizante: x inicial e final.
    Slider(Opt, f32, f32),
    Effect(Effect),
    Back(config::Back),
    Who(Who),
    /// Cor que os controles de matiz, saturação e luz mudam.
    Ink(Tone),
    /// Degradê do fundo do dock: 0 sem, 1 com.
    Fade(usize),
    /// Aba Ícones: app da lista (0 = todos), fundo, cor do desenho, ponto de partida e símbolo.
    StTarget(usize),
    StFill(usize),
    StInk(usize),
    StPreset(usize),
    StGlyph(usize),
    Link,
    /// Procurar / instalar atualização, ou abrir a página do release se falhou.
    Update,
    /// Traz de novo os fixados da barra de tarefas do Windows.
    ImportPins,
    /// Módulo da barra do topo: liga/desliga, zona, sobe (-1) ou desce (+1).
    ModOn(Module),
    ModZone(Module, BarZone),
    ModMove(Module, i32),
    /// Editor da animação: aba (true = minimizar), restaurar o padrão e ponto da curva
    /// (índice, topo e base do gráfico, para o arrasto vertical).
    AnimTab(bool),
    AnimReset,
    /// Predefinições da animação: usar, apagar e salvar o ajuste atual (pede o nome).
    PresetApply(usize),
    PresetDelete(usize),
    PresetSave,
    /// Tema dos ícones do dock.
    Skin(crate::skin::Skin),
    /// Cor da tinta do vidro: índice em `glassprof::TINTS` (o último é a cor de destaque do Windows).
    Tint(usize),
    /// Predefinições do vidro: usar, apagar e salvar o ajuste atual.
    GlassApply(usize),
    GlassDelete(usize),
    GlassSave,
    AnimPoint(usize, f32, f32),
}

enum Row {
    Toggle(Opt, &'static str, bool),
    /// Interruptor com uma linha de explicação embaixo do texto.
    ToggleSub(Opt, &'static str, &'static str, bool),
    /// Opção, texto, valor (0..1), rótulo do valor, habilitado.
    Slider(Opt, &'static str, f32, String, bool),
    /// Gênio/Escala; habilitado.
    Effect(bool),
    /// O que aparece no fundo do dock e dos painéis.
    Back,
    /// Quem anima as janelas: Lumina, Windows ou ninguém.
    Who,
    /// Escolha entre nomes: texto, nomes, o atual e o que cada um faz.
    Pick(&'static str, Vec<&'static str>, usize, fn(usize) -> Act),
    /// Cores que dá para editar, cada uma com o nome.
    Inks(Vec<(Tone, &'static str)>),
    Info(&'static str, String),
    Link(&'static str, &'static str),
    /// Botão numa linha: texto, texto do botão e o que faz.
    Button(&'static str, &'static str, Act),
    /// Atualizações: texto, valor (já traduzidos) e se dá para clicar.
    Update(String, String, bool),
    /// Módulo da barra; pode subir / descer dentro da zona.
    Module(Slot, bool, bool),
    /// Predefinição da animação: nome, posição na lista e se é a que está em uso.
    Preset(String, usize, bool),
    /// Predefinição do vidro: nome, posição na lista e se é a que está em uso.
    GlassPreset(String, usize, bool),
    /// Escolha da cor do vidro (texto da linha).
    Swatches(&'static str),
}

enum Block {
    Label(&'static str),
    Card(Vec<Row>),
    /// Temas dos ícones, cada um com uma amostra.
    Skins,
    /// Aba Ícones: apps do dock e a prévia; pontos de partida; símbolos.
    Studio,
    StylePresets,
    Glyphs,
    /// Esquema da barra do topo: as três zonas com os módulos visíveis.
    Preview,
    /// Editor da animação Bloco: curva de velocidade e prévia ao vivo.
    AnimEditor,
}

struct Zone {
    r: [f32; 4],
    radius: f32,
    act: Act,
}

struct Win {
    hwnd: HWND,
    scale: f32,
    text: Text,
    buf: Option<Buffer>,
    page: usize,
    zones: Vec<Zone>,
    hot: Option<usize>,
    pressed: Option<usize>,
    /// Arrastando um controle deslizante: opção e trilho.
    drag: Option<(Opt, f32, f32)>,
    /// Área com o foco do teclado (só aparece depois do Tab).
    focus: Option<usize>,
    tracking: bool,
    /// Arrastando um ponto da curva da animação: índice, topo e base do gráfico.
    curve: Option<(usize, f32, f32)>,
    /// Relógio da prévia ao vivo e se o timer dela está ligado.
    born: Instant,
    timer: bool,
    /// Rolagem do conteúdo (px) e o máximo dela (conteúdo mais alto que a janela).
    scroll: f32,
    max_scroll: f32,
}

thread_local! {
    static WIN: RefCell<Option<Win>> = const { RefCell::new(None) };
}

/// Janela aberta (HWND como número; 0 = fechada), para o dock listá-la como app.
static HWND_OPEN: AtomicIsize = AtomicIsize::new(0);
/// Aba do editor de animação: false = abrir, true = minimizar.
static EDIT_MIN: AtomicBool = AtomicBool::new(false);

fn edit_min() -> bool {
    EDIT_MIN.load(Ordering::Relaxed)
}

/// Curva de velocidade da aba atual.
fn curve_of(p: &Profile) -> [f32; animprof::POINTS] {
    if edit_min() { p.min_speed } else { p.open_speed }
}

/// Muda um ponto da curva da aba atual; `save`: grava no disco.
fn set_point(i: usize, v: f32, save: bool) {
    let mut p = animprof::get();
    let c = if edit_min() { &mut p.min_speed } else { &mut p.open_speed };
    if let Some(x) = c.get_mut(i) {
        *x = (v * 50.0).round().clamp(1.0, 50.0) / 50.0;
    }
    animprof::set(p, save);
}

/// Duração (ms) da aba atual.
fn anim_ms(p: &Profile) -> f32 {
    if edit_min() { p.min_ms } else { p.open_ms }
}

pub fn hwnd() -> HWND {
    HWND(HWND_OPEN.load(Ordering::Relaxed) as *mut c_void)
}

fn with_win<R>(f: impl FnOnce(&mut Win) -> R) -> Option<R> {
    // try_borrow_mut: chamadas do Windows podem reentrar no wndproc.
    WIN.with(|w| w.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

/// Controles deslizantes em px (ou %) inteiros: mínimo, máximo, leitura e gravação.
/// Cor que os controles de matiz, saturação e luz estão mudando.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tone {
    BackA,
    BackB,
    StyleA,
    StyleB,
    StyleInk,
}

/// Estado da edição de cores e da aba Ícones.
struct Edit {
    icons: bool,
    back: Tone,
    style: Tone,
    /// Cor e o matiz/saturação/luz de onde ela veio: um cinza não tem matiz para ler de volta.
    hsl: ([u8; 3], [f32; 3]),
    /// App em edição (`style::ALL` = todos) e o rascunho, gravado ao soltar o controle.
    target: String,
    draft: Option<style::Recipe>,
}

static EDIT: std::sync::Mutex<Edit> =
    std::sync::Mutex::new(Edit { icons: false, back: Tone::BackA, style: Tone::StyleA, hsl: ([0; 3], [0.0; 3]), target: String::new(), draft: None });

fn edit() -> std::sync::MutexGuard<'static, Edit> {
    EDIT.lock().unwrap_or_else(|e| e.into_inner())
}

fn slot() -> Tone {
    let e = edit();
    if e.icons { e.style } else { e.back }
}

/// App em edição na aba Ícones.
fn target() -> String {
    let t = edit().target.clone();
    if t.is_empty() { style::ALL.to_string() } else { t }
}

fn recipe() -> style::Recipe {
    if let Some(r) = edit().draft.clone() {
        return r;
    }
    let r = style::get(&target()).or_else(|| style::get(style::ALL)).unwrap_or_default();
    edit().draft = Some(r.clone());
    r
}

/// Muda a receita em edição. `save`: grava, liga e refaz os ícones do dock.
fn change(save: bool, f: impl FnOnce(&mut style::Recipe)) {
    let mut r = recipe();
    f(&mut r);
    if save {
        let key = target();
        style::set(&key, Some(&r));
        if key == style::ALL {
            config::set_icon_theme(crate::skin::Skin::Custom);
        }
        crate::apply_settings(false);
    }
    edit().draft = Some(r);
}

fn style_on() -> bool {
    let key = target();
    if key == style::ALL { config::icon_theme() == crate::skin::Skin::Custom } else { style::get(&key).is_some() }
}

fn ink_of(s: Tone) -> [u8; 3] {
    let auto = if crate::light_theme() { [250, 250, 252] } else { [40, 40, 44] };
    match s {
        Tone::BackA => config::glass_tint().unwrap_or(auto),
        Tone::BackB => config::glass_tint2().unwrap_or(auto),
        Tone::StyleA => recipe().a,
        Tone::StyleB => recipe().b,
        Tone::StyleInk => recipe().ink.unwrap_or([255; 3]),
    }
}

fn hsl() -> [f32; 3] {
    let c = ink_of(slot());
    let e = edit();
    if e.hsl.0 == c { e.hsl.1 } else { style::to_hsl(c) }
}

fn set_hsl(v: [f32; 3], save: bool) {
    let c = style::from_hsl(v);
    let s = slot();
    let same = ink_of(s) == c;
    edit().hsl = (c, v);
    match s {
        Tone::BackA | Tone::BackB => {
            if !same {
                if s == Tone::BackA { config::set_glass_tint(Some(c)) } else { config::set_glass_tint2(Some(c)) }
                glass_changed();
            }
        }
        _ => change(save, |r| match s {
            Tone::StyleA => r.a = c,
            Tone::StyleB => r.b = c,
            _ => r.ink = Some(c),
        }),
    }
}

fn px_slider(o: Opt) -> Option<(f32, f32, fn() -> f32, fn(f32))> {
    Some(match o {
        Opt::IconSize => (32.0, 72.0, config::icon_size as fn() -> f32, config::set_icon_size as fn(f32)),
        Opt::Radius => (0.0, 40.0, config::dock_radius, config::set_dock_radius),
        Opt::Opacity => (0.0, 100.0, config::dock_opacity, config::set_dock_opacity),
        Opt::Padding => (2.0, 24.0, config::dock_padding, config::set_dock_padding),
        Opt::Gap => (0.0, 24.0, config::icon_gap, config::set_icon_gap),
        Opt::Margin => (0.0, 32.0, config::dock_margin, config::set_dock_margin),
        Opt::GlassBlur => (0.0, 100.0, config::glass_blur, config::set_glass_blur),
        Opt::GlassSat => (0.0, 200.0, config::glass_sat, config::set_glass_sat),
        Opt::GlassBright => (-50.0, 50.0, config::glass_bright, config::set_glass_bright),
        _ => return None,
    })
}

/// Valor (0..1) de um controle deslizante.
fn value(o: Opt) -> f32 {
    if let Some((min, max, get, _)) = px_slider(o) {
        return (get() - min) / (max - min);
    }
    let p = animprof::get();
    match o {
        Opt::MagnifySize => (config::magnify_scale() - 1.1) / 0.9,
        Opt::Hue => hsl()[0],
        Opt::Sat => hsl()[1],
        Opt::Lum => hsl()[2],
        Opt::StCorner => recipe().corner / 0.5,
        Opt::StSize => (recipe().size - 0.3) / 0.7,
        Opt::StOpacity => recipe().opacity,
        Opt::StShine => recipe().shine,
        Opt::StShadow => recipe().shadow,
        Opt::AnimDur => (anim_ms(&p) - 100.0) / 900.0,
        Opt::AnimRound => p.round / 0.5,
        Opt::AnimSquare => p.square,
        Opt::AnimBlur => p.blur / 3.0,
        Opt::AnimFade => (p.fade - 0.3) / 0.68,
        Opt::AnimSpring => p.spring,
        _ => 0.0,
    }
}

/// Passo do teclado em cada controle deslizante (1 px ou 1%; 0,05×).
fn step(o: Opt) -> f32 {
    match (o, px_slider(o)) {
        (_, Some((min, max, ..))) => 1.0 / (max - min),
        (Opt::AnimDur, _) => 10.0 / 900.0,
        (Opt::AnimRound | Opt::AnimSquare | Opt::AnimBlur | Opt::AnimFade | Opt::AnimSpring, _) => 0.05,
        _ => 0.05 / 0.9,
    }
}

/// Texto do valor ao lado do controle deslizante.
fn slider_label(o: Opt) -> String {
    let p = animprof::get();
    let pct = |v: f32| format!("{}%", (v * 100.0).round());
    match o {
        Opt::Opacity => format!("{}%", config::dock_opacity()),
        Opt::GlassBlur => format!("{}%", config::glass_blur()),
        Opt::GlassSat => format!("{}%", config::glass_sat()),
        Opt::GlassBright => format!("{:+}", config::glass_bright()),
        Opt::Hue => format!("{}°", (hsl()[0] * 360.0).round()),
        Opt::Sat | Opt::Lum | Opt::StCorner | Opt::StOpacity | Opt::StShine | Opt::StShadow => pct(value(o)),
        Opt::StSize => pct(recipe().size),
        Opt::AnimDur => format!("{} ms", anim_ms(&p).round()),
        Opt::AnimRound => pct(p.round / 0.5),
        Opt::AnimSquare => pct(p.square),
        Opt::AnimBlur if p.blur < 0.01 => tr("Sem"),
        Opt::AnimBlur => format!("{}×", decimal(p.blur)),
        Opt::AnimFade => pct(p.fade),
        Opt::AnimSpring if p.spring < 0.01 => tr("Desligada"),
        Opt::AnimSpring => pct(p.spring),
        _ => px_slider(o).map(|(_, _, get, _)| format!("{} px", get())).unwrap_or_default(),
    }
}

/// Muda um controle deslizante e aplica no dock; `reload`: recarrega os ícones (fim do arrasto).
fn slide(o: Opt, v: f32, reload: bool) {
    let v = v.clamp(0.0, 1.0);
    match o {
        Opt::Hue | Opt::Sat | Opt::Lum => {
            let mut c = hsl();
            match o {
                Opt::Hue => c[0] = v.min(0.999),
                Opt::Sat => c[1] = v,
                _ => c[2] = v,
            }
            return set_hsl(c, reload);
        }
        Opt::StCorner | Opt::StSize | Opt::StOpacity | Opt::StShine | Opt::StShadow => {
            let v = (v * 100.0).round() / 100.0;
            return change(reload, |r| match o {
                Opt::StCorner => r.corner = v * 0.5,
                Opt::StSize => r.size = 0.3 + v * 0.7,
                Opt::StOpacity => r.opacity = v,
                Opt::StShine => r.shine = v,
                _ => r.shadow = v,
            });
        }
        _ => {}
    }
    // Editor da animação: só o perfil muda (vale na próxima animação); grava no fim do arrasto.
    let mut p = animprof::get();
    let anim = match o {
        Opt::AnimDur => {
            let ms = (100.0 + v * 900.0) / 10.0;
            let ms = ms.round() * 10.0;
            if edit_min() { p.min_ms = ms } else { p.open_ms = ms }
            true
        }
        Opt::AnimRound => {
            p.round = (v * 20.0).round() / 20.0 * 0.5;
            true
        }
        Opt::AnimSquare => {
            p.square = (v * 20.0).round() / 20.0;
            true
        }
        Opt::AnimBlur => {
            p.blur = (v * 30.0).round() / 10.0;
            true
        }
        Opt::AnimFade => {
            p.fade = 0.3 + (v * 68.0).round() / 100.0;
            true
        }
        Opt::AnimSpring => {
            p.spring = (v * 20.0).round() / 20.0;
            true
        }
        _ => false,
    };
    if anim {
        animprof::set(p, reload);
        return;
    }
    let changed = match o {
        o if px_slider(o).is_some() => {
            let (min, max, get, set) = px_slider(o).unwrap();
            let px = (min + v * (max - min)).round();
            let changed = px != get();
            if changed {
                set(px);
            }
            changed
        }
        Opt::MagnifySize => {
            let x = ((1.1 + v * 0.9) * 20.0).round() / 20.0;
            let changed = (x - config::magnify_scale()).abs() > 0.001;
            if changed {
                config::set_magnify_scale(x);
            }
            changed
        }
        _ => false,
    };
    if changed || reload {
        crate::apply_settings(reload);
        if matches!(o, Opt::GlassBlur | Opt::GlassSat | Opt::GlassBright | Opt::Opacity) {
            crate::topbar::settings_changed();
        }
    }
}

/// Dock, painéis e barra releem os ajustes do vidro.
fn glass_changed() {
    crate::apply_settings(false);
    crate::topbar::settings_changed();
}

/// Cor `i` da lista de tintas (o último é a cor de destaque do Windows).
fn tint_color(i: usize) -> Option<[u8; 3]> {
    match glassprof::TINTS.get(i) {
        Some((_, c)) => *c,
        None => crate::accent_color().map(|a| [a[0], a[1], a[2]]),
    }
}

fn toggle(o: Opt) {
    match o {
        Opt::Magnify => {
            config::set_magnify(!config::magnify());
            crate::apply_settings(true);
        }
        Opt::AutoHide => {
            config::set_autohide(!config::autohide());
            crate::apply_settings(false);
        }
        Opt::AnimLight => {
            config::set_light_anim(!config::light_anim());
            // O modo leve também troca o vidro pelo parado.
            crate::apply_settings(false);
            crate::topbar::settings_changed();
        }
        Opt::StyleOn => {
            let key = target();
            if !style_on() {
                change(true, |_| {});
            } else {
                if key == style::ALL {
                    config::set_icon_theme(crate::skin::Skin::Normal);
                } else {
                    style::set(&key, None);
                    edit().draft = None;
                }
                crate::apply_settings(false);
            }
        }
        Opt::GameMode => config::set_game_mode(!config::game_mode()),
        Opt::Relief => config::set_relief(!config::relief()),
        Opt::DockFirst => {
            config::set_dock_first(!config::dock_first());
            crate::gamemode::dock_priority();
        }
        Opt::Rest => config::set_wallpaper_rest(!config::wallpaper_rest()),
        Opt::Downloads => {
            config::set_show_downloads(!config::show_downloads());
            crate::apply_settings(false);
        }
        Opt::Trash => {
            config::set_show_trash(!config::show_trash());
            crate::apply_settings(false);
        }
        Opt::TaskbarMode => crate::set_taskbar_mode(!config::taskbar_mode()),
        Opt::LiquidGlass => {
            config::set_liquid_glass(!config::liquid_glass());
            crate::apply_settings(false);
            crate::topbar::settings_changed();
        }
        Opt::TopbarEnabled => crate::set_topbar_enabled(!config::topbar_enabled()),
        Opt::DockAllMonitors => {
            config::set_dock_all_monitors(!config::dock_all_monitors());
            crate::rebuild_docks();
        }
        Opt::Previews => {
            config::set_window_previews(!config::window_previews());
            crate::preview::dismiss();
        }
        Opt::Clock24 => {
            config::set_clock_24h(!config::clock_24h());
            crate::topbar::settings_changed();
        }
        Opt::ClockSeconds => {
            config::set_clock_seconds(!config::clock_seconds());
            crate::topbar::settings_changed();
        }
        Opt::ClockDate => {
            config::set_clock_date(!config::clock_date());
            crate::topbar::settings_changed();
        }
        Opt::AllMonitors => {
            config::set_bar_all_monitors(!config::bar_all_monitors());
            crate::topbar::monitors_changed();
        }
        Opt::Autostart => {
            config::set_autostart(!config::autostart());
            crate::autostart();
        }
        Opt::WinKey => {
            config::set_win_key_launcher(!config::win_key_launcher());
            crate::winkey::config_changed();
        }
        Opt::AutoUpdate => {
            config::set_auto_update(!config::auto_update());
            if config::auto_update() {
                crate::update::check_now();
            }
        }
        Opt::IconSize
        | Opt::MagnifySize
        | Opt::Radius
        | Opt::Opacity
        | Opt::Padding
        | Opt::Gap
        | Opt::Margin
        | Opt::Hue
        | Opt::Sat
        | Opt::Lum
        | Opt::StCorner
        | Opt::StSize
        | Opt::StOpacity
        | Opt::StShine
        | Opt::StShadow
        | Opt::GlassBlur
        | Opt::GlassSat
        | Opt::GlassBright
        | Opt::AnimDur
        | Opt::AnimRound
        | Opt::AnimSquare
        | Opt::AnimBlur
        | Opt::AnimFade
        | Opt::AnimSpring => {}
    }
}

/// Executa uma ação fora do empréstimo da janela (as ações mexem no dock e na barra).
fn run(act: Act) {
    match act {
        Act::Page(i) => {
            with_win(|w| {
                if w.page != i {
                    w.scroll = 0.0;
                }
                w.page = i;
            });
        }
        Act::Toggle(o) => toggle(o),
        Act::Back(b) => {
            config::set_back(b);
            crate::apply_settings(false);
            crate::topbar::settings_changed();
        }
        Act::Ink(s) => {
            let mut e = edit();
            if e.icons { e.style = s } else { e.back = s }
        }
        Act::Fade(i) => {
            // Começa numa cor vizinha, para o degradê já aparecer.
            let near = || {
                let [h, s, l] = style::to_hsl(ink_of(Tone::BackA));
                style::from_hsl([(h + 0.12) % 1.0, s.max(0.45), (l + 0.12).clamp(0.25, 0.8)])
            };
            config::set_glass_tint2((i == 1).then(near));
            edit().back = if i == 1 { Tone::BackB } else { Tone::BackA };
            glass_changed();
        }
        Act::StTarget(i) => {
            let key = if i == 0 { style::ALL.to_string() } else { crate::dock_apps().get(i - 1).map_or(style::ALL.to_string(), |(s, _)| crate::apps::icon_key(s)) };
            let mut e = edit();
            e.target = key;
            e.draft = None;
        }
        Act::StFill(i) => change(true, |r| r.fill = style::Fill::ALL[i]),
        Act::StInk(i) => {
            change(true, |r| r.ink = (i == 1).then(|| r.ink.unwrap_or([255; 3])));
            edit().style = if i == 1 { Tone::StyleInk } else { Tone::StyleA };
        }
        // O símbolo escolhido fica.
        Act::StPreset(i) => change(true, |r| *r = style::Recipe { glyph: r.glyph, ..style::PRESETS[i].1.clone() }),
        Act::StGlyph(i) => change(true, |r| r.glyph = i.checked_sub(1).map(|i| style::GLYPHS[i])),
        Act::Who(w) => {
            animcfg::set_who(w);
            crate::minimize::config_changed();
        }
        Act::Effect(e) => {
            animcfg::set_effect(e);
            crate::minimize::config_changed();
        }
        Act::Link => {
            crate::elevate::open(URL, "");
        },
        Act::Update => match crate::update::status() {
            crate::update::Status::Available(_) => crate::update::install(),
            crate::update::Status::Failed => crate::update::open_release_page(),
            _ => crate::update::check_now(),
        },
        Act::ModOn(m) => {
            config::set_module_on(m, !config::module_on(m));
            crate::topbar::settings_changed();
        }
        Act::ModZone(m, z) => {
            config::set_module_zone(m, z);
            crate::topbar::settings_changed();
        }
        Act::ModMove(m, dir) => {
            config::move_module(m, dir);
            crate::topbar::settings_changed();
        }
        Act::ImportPins => {
            crate::apps::import_taskbar_pins();
            crate::reload_pins();
        }
        Act::AnimTab(min) => EDIT_MIN.store(min, Ordering::Relaxed),
        Act::AnimReset => animprof::set(animprof::DEFAULT, true),
        Act::PresetApply(i) => {
            if let Some((_, p)) = animprof::presets().into_iter().nth(i) {
                animprof::set(p, true);
            }
        }
        Act::PresetDelete(i) => animprof::delete_preset(i),
        Act::PresetSave => preset_name_panel(false),
        Act::Skin(s) => {
            config::set_icon_theme(s);
            crate::apply_settings(false);
        }
        Act::Tint(i) => {
            config::set_glass_tint(tint_color(i));
            glass_changed();
        }
        Act::GlassApply(i) => {
            if let Some((_, p)) = glassprof::presets().into_iter().nth(i) {
                glassprof::apply(&p);
                glass_changed();
            }
        }
        Act::GlassDelete(i) => glassprof::delete_preset(i),
        Act::GlassSave => preset_name_panel(true),
        Act::Slider(..) | Act::AnimPoint(..) => {}
    }
}

/// Número com vírgula em pt-BR.
fn decimal(v: f32) -> String {
    let s = format!("{v:.2}");
    if crate::i18n::is_traditional_chinese() || crate::i18n::is_english() { s } else { s.replace('.', ",") }
}

/// Linha de atualizações do "Sobre", conforme o estado da busca.
fn update_row() -> Row {
    use crate::update::Status;
    let (label, value, active) = match crate::update::status() {
        Status::Idle => ("Atualizações", tr("Procurar agora"), true),
        Status::Checking => ("Atualizações", tr("Procurando…"), false),
        Status::UpToDate => ("Você tem a versão mais recente", tr("Procurar agora"), true),
        Status::Available(v) => ("Nova versão disponível", format!("{} v{v}", tr("Instalar")), true),
        Status::Downloading => ("Atualizando…", String::new(), false),
        Status::Failed => ("Não foi possível atualizar", tr("Baixar manualmente"), true),
    };
    Row::Update(tr(label), value, active)
}

/// Estado da atualização mudou: redesenha, se a janela estiver aberta.
pub fn refresh() {
    with_win(|w| w.redraw());
}

/// Conteúdo da seção `page`.
fn blocks(page: usize) -> Vec<Block> {
    edit().icons = page == ICON_PAGE;
    match page {
        0 => {
            let zoom = config::magnify();
            vec![Block::Card(vec![
                Row::Slider(Opt::IconSize, "Tamanho dos ícones", value(Opt::IconSize), slider_label(Opt::IconSize), true),
                Row::Toggle(Opt::Magnify, "Ampliação ao passar o mouse", zoom),
                Row::Slider(
                    Opt::MagnifySize,
                    "Tamanho da ampliação",
                    value(Opt::MagnifySize),
                    format!("{}×", decimal(config::magnify_scale())),
                    zoom,
                ),
                Row::Toggle(Opt::AutoHide, "Ocultar automaticamente", config::autohide()),
                Row::ToggleSub(Opt::Rest, "Só o wallpaper", "Mouse parado 5 s no wallpaper: Dock, barra e ícones da área de trabalho somem", config::wallpaper_rest()),
                Row::Toggle(Opt::Downloads, "Mostrar Downloads", config::show_downloads()),
                Row::Toggle(Opt::Trash, "Mostrar Lixeira", config::show_trash()),
                Row::Toggle(Opt::Previews, "Prévia das janelas ao passar o mouse", config::window_previews()),
                Row::Toggle(Opt::DockAllMonitors, "Mostrar Dock em todos os monitores", config::dock_all_monitors()),
            ])]
        }
        LOOK_PAGE => {
            let slider = |o: Opt, t: &'static str| Row::Slider(o, t, value(o), slider_label(o), true);
            // Só valem no desfoque ao vivo.
            let live = config::back() == config::Back::Live;
            let blur = |o: Opt, t: &'static str| Row::Slider(o, t, value(o), slider_label(o), live);
            vec![
                Block::Label("Tema dos ícones"),
                Block::Skins,
                Block::Card(vec![
                    slider(Opt::Radius, "Arredondamento dos cantos"),
                    slider(Opt::Opacity, "Opacidade do fundo"),
                    slider(Opt::Padding, "Espaço entre os ícones e a borda"),
                    slider(Opt::Gap, "Espaço entre os ícones"),
                    slider(Opt::Margin, "Distância da borda da tela"),
                ]),
                Block::Card(vec![Row::ToggleSub(
                    Opt::LiquidGlass,
                    "Liquid Glass (beta)",
                    "Vidro mais claro, com brilho nas bordas e reflexo, como no macOS Tahoe",
                    config::liquid_glass(),
                )]),
                Block::Label("Fundo"),
                Block::Card(vec![
                    Row::Back,
                    blur(Opt::GlassBlur, "Intensidade do desfoque"),
                    blur(Opt::GlassSat, "Saturação do fundo"),
                    blur(Opt::GlassBright, "Brilho do fundo"),
                ]),
                Block::Label("Cor do fundo"),
                Block::Card({
                    let two = config::glass_tint2().is_some();
                    let mut inks = vec![(Tone::BackA, "Cor 1")];
                    if two {
                        inks.push((Tone::BackB, "Cor 2"));
                    } else {
                        edit().back = Tone::BackA;
                    }
                    vec![
                        Row::Swatches("Cores prontas"),
                        Row::Pick("Degradê", vec!["Sem", "Com"], two as usize, Act::Fade),
                        Row::Inks(inks),
                        slider(Opt::Hue, "Matiz"),
                        slider(Opt::Sat, "Saturação"),
                        slider(Opt::Lum, "Luz"),
                    ]
                }),
                Block::Label("Predefinições de vidro"),
                Block::Card({
                    let cur = glassprof::get();
                    let mut rows: Vec<Row> = glassprof::presets()
                        .into_iter()
                        .enumerate()
                        .map(|(i, (name, p))| Row::GlassPreset(name, i, p == cur))
                        .collect();
                    rows.push(Row::Button("Salvar o vidro atual", "Salvar como…", Act::GlassSave));
                    rows
                }),
                Block::Card(vec![Row::ToggleSub(
                    Opt::TaskbarMode,
                    "Modo barra de tarefas",
                    "Dock sempre à vista; janelas maximizadas param acima dele",
                    config::taskbar_mode(),
                )]),
            ]
        }
        ICON_PAGE => {
            let slider = |o: Opt, t: &'static str, on: bool| Row::Slider(o, t, value(o), slider_label(o), on);
            let r = recipe();
            let all = target() == style::ALL;
            let filled = r.fill != style::Fill::None;
            let mut inks = Vec::new();
            if filled {
                inks.push((Tone::StyleA, "Cor 1"));
            }
            if filled && r.fill != style::Fill::Flat {
                inks.push((Tone::StyleB, "Cor 2"));
            }
            if r.ink.is_some() {
                inks.push((Tone::StyleInk, "Desenho"));
            }
            let now = edit().style;
            if !inks.iter().any(|(s, _)| *s == now) {
                edit().style = inks.first().map_or(Tone::StyleA, |i| i.0);
            }
            let fill = style::Fill::ALL.iter().position(|f| *f == r.fill).unwrap_or(0);
            let mut out = vec![
                Block::Studio,
                Block::Card(vec![Row::ToggleSub(
                    Opt::StyleOn,
                    if all { "Usar em todos os ícones" } else { "Estilo próprio neste app" },
                    "Muda só o desenho no Lumina; os ícones do Windows ficam como estão",
                    style_on(),
                )]),
                Block::Label("Comece por um pronto"),
                Block::StylePresets,
            ];
            if !all {
                out.push(Block::Label("Símbolo"));
                out.push(Block::Glyphs);
            }
            let mut rows = vec![
                Row::Pick("Fundo", style::Fill::ALL.map(|f| f.label()).to_vec(), fill, Act::StFill),
                Row::Pick("Desenho", vec!["Original", "Uma cor"], r.ink.is_some() as usize, Act::StInk),
            ];
            let color = !inks.is_empty();
            if color {
                rows.push(Row::Inks(inks));
                rows.extend([slider(Opt::Hue, "Matiz", true), slider(Opt::Sat, "Saturação", true), slider(Opt::Lum, "Luz", true)]);
            }
            out.push(Block::Label("Cores"));
            out.push(Block::Card(rows));
            out.push(Block::Label("Forma e efeitos"));
            out.push(Block::Card(vec![
                slider(Opt::StCorner, "Arredondamento", filled),
                slider(Opt::StSize, "Tamanho do desenho", true),
                slider(Opt::StOpacity, "Opacidade do fundo", filled),
                slider(Opt::StShine, "Brilho na borda", filled),
                slider(Opt::StShadow, "Sombra do desenho", true),
            ]));
            out
        }
        ANIM_PAGE => {
            let on = animcfg::enabled();
            let mut out = vec![Block::Card(vec![
                Row::Who,
                Row::Effect(on),
                Row::ToggleSub(Opt::AnimLight, "Modo leve", "Vidro parado, sem desfoque de movimento e até 60 quadros por segundo: gasta bem menos", config::light_anim()),
            ])];
            // Editor só para o Bloco (os outros efeitos têm forma fixa).
            if on && animcfg::effect() == Effect::Block {
                let slider = |o: Opt, t: &'static str| Row::Slider(o, t, value(o), slider_label(o), true);
                out.push(Block::AnimEditor);
                out.push(Block::Card(vec![
                    slider(Opt::AnimSpring, "Mola (estilo Apple)"),
                    slider(Opt::AnimDur, if edit_min() { "Duração do minimizar" } else { "Duração do abrir" }),
                    slider(Opt::AnimRound, "Arredondamento do bloco"),
                    slider(Opt::AnimSquare, "Bloco quadrado"),
                    slider(Opt::AnimBlur, "Desfoque de movimento"),
                    slider(Opt::AnimFade, "Começa a sumir em"),
                ]));
                // Predefinições: as salvas (clique usa) e salvar o ajuste atual com um nome.
                let cur = animprof::get();
                let mut rows: Vec<Row> = animprof::presets()
                    .into_iter()
                    .enumerate()
                    .map(|(i, (name, p))| Row::Preset(name, i, animprof::same(&p, &cur)))
                    .collect();
                rows.push(Row::Button("Salvar o ajuste atual", "Salvar como…", Act::PresetSave));
                out.push(Block::Label("Predefinições"));
                out.push(Block::Card(rows));
            }
            out
        }
        BAR_PAGE => {
            // Desligada, a barra não existe: só o interruptor (e o aviso sobre a bandeja).
            if !config::topbar_enabled() {
                return vec![Block::Card(vec![Row::ToggleSub(
                    Opt::TopbarEnabled,
                    "Mostrar barra superior",
                    "Sem ela, os ícones da bandeja do sistema ficam ocultos",
                    false,
                )])];
            }
            // Ordem da lista = ordem na barra, da esquerda para a direita.
            let list = config::modules();
            let rows = list
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let up = i > 0 && list[i - 1].zone == s.zone;
                    let down = list.get(i + 1).is_some_and(|n| n.zone == s.zone);
                    Row::Module(*s, up, down)
                })
                .collect();
            vec![
                Block::Card(vec![
                    Row::ToggleSub(Opt::TopbarEnabled, "Mostrar barra superior", "Desligar economiza memória e CPU", true),
                    Row::Toggle(Opt::AllMonitors, "Mostrar em todos os monitores", config::bar_all_monitors()),
                ]),
                Block::Preview,
                Block::Card(rows),
                Block::Card(vec![
                    Row::Toggle(Opt::Clock24, "Relógio em 24 horas", config::clock_24h()),
                    Row::Toggle(Opt::ClockSeconds, "Mostrar segundos", config::clock_seconds()),
                    Row::Toggle(Opt::ClockDate, "Mostrar a data", config::clock_date()),
                ]),
            ]
        }
        _ => vec![
            Block::Card(vec![
                Row::Toggle(Opt::Autostart, "Iniciar com o Windows", config::autostart()),
                Row::Toggle(Opt::WinKey, "Tecla Windows abre o lançador", config::win_key_launcher()),
                Row::Toggle(Opt::AutoUpdate, "Procurar atualizações automaticamente", config::auto_update()),
                Row::Button("Fixados da barra de tarefas do Windows", "Importar", Act::ImportPins),
            ]),
            Block::Card(vec![
                Row::ToggleSub(
                    Opt::GameMode,
                    "Modo jogo",
                    "Com um jogo na tela, o dock solta ganchos, leituras de tela e desfoque e devolve memória",
                    config::game_mode(),
                ),
                Row::ToggleSub(
                    Opt::Relief,
                    "Aliviar com programa pesado",
                    "Baixa a resolução do vidro enquanto um programa puxa a placa de vídeo ou o processador",
                    config::relief(),
                ),
                Row::ToggleSub(
                    Opt::DockFirst,
                    "Prioridade para a dock",
                    "Com o PC cheio, a animação da dock passa na frente e a barra do topo espera ela acabar",
                    config::dock_first(),
                ),
            ]),
            Block::Label("Sobre"),
            Block::Card(vec![
                Row::Info("Lumina", format!("{} {}", tr("Versão"), env!("CARGO_PKG_VERSION"))),
                update_row(),
                Row::Link("Repositório", "github.com/HighzXs/Lumina"),
                Row::Info("Baseado no ArcDockWin", "claudsondouglas (MIT)".to_string()),
            ]),
        ],
    }
}

impl Win {
    fn redraw(&mut self) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let (bw, bh) = (rc.right, rc.bottom);
        if bw <= 0 || bh <= 0 {
            return;
        }
        if self.buf.as_ref().is_none_or(|b| b.w != bw || b.h != bh) {
            self.buf = None;
            self.buf = Buffer::new(bw, bh);
        }
        let Some(buf) = &self.buf else { return };
        let (memdc, bits) = (buf.memdc, buf.bits);
        let s = self.scale;
        let pal = Palette::new();
        // Fundo transparente: o Mica aparece por trás (moldura estendida sobre a janela toda).
        let bytes = unsafe { std::slice::from_raw_parts_mut(bits, (bw * bh * 4) as usize) };
        bytes.fill(0);
        let Some(mut pm) = PixmapMut::from_bytes(bytes, bw as u32, bh as u32) else { return };
        let tf = Transform::identity();
        let fill = |pm: &mut PixmapMut, [x, y, w, h]: [f32; 4], r: f32, c: [u8; 4]| {
            if let Some(p) = rounded_rect(x, y, w, h, r) {
                pm.fill_path(&p, &paint(c), tiny_skia::FillRule::Winding, tf, None);
            }
        };
        let stroke = |pm: &mut PixmapMut, [x, y, w, h]: [f32; 4], r: f32, c: [u8; 4], width: f32| {
            if let Some(p) = rounded_rect(x, y, w, h, r) {
                pm.stroke_path(&p, &paint(c), &Stroke { width, ..Default::default() }, tf, None);
            }
        };
        let mut texts: Vec<TextOp> = Vec::new();
        let mut text = |t: &str, font: Font, rect: [f32; 4], align: DWRITE_TEXT_ALIGNMENT, color: [f32; 4]| {
            texts.push(TextOp { text: t.encode_utf16().collect(), font, rect, align, color, wrap: false, clip: None, trim: true });
        };
        let glyph = |g: u16| String::from_utf16_lossy(&[g]);
        let (lead, trail, center) = (DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_ALIGNMENT_CENTER);
        let mut zones = Vec::new();
        let hot_act = self.hot.and_then(|i| self.zones.get(i)).map(|z| z.act);
        let mut animating = false;

        // Barra lateral: seção atual com fundo realçado e um traço na cor de destaque.
        let side = SIDEBAR * s;
        for (i, &(name, g)) in PAGES.iter().enumerate() {
            let r = [12.0 * s, (12.0 + i as f32 * 40.0) * s, side - 24.0 * s, 36.0 * s];
            if i == self.page {
                fill(&mut pm, r, 6.0 * s, pal.hover);
                fill(&mut pm, [r[0], r[1] + 10.0 * s, 3.0 * s, r[3] - 20.0 * s], 1.5 * s, pal.accent);
            }
            zones.push(Zone { r, radius: 6.0 * s, act: Act::Page(i) });
            text(&glyph(g), Font::Icon, [r[0] + 12.0 * s, r[1], 20.0 * s, r[3]], center, pal.ink);
            text(&tr(name), Font::Body, [r[0] + 44.0 * s, r[1], r[2] - 52.0 * s, r[3]], lead, pal.ink);
        }

        // Conteúdo: título da seção e cartões.
        let (cx, cr) = (side + 8.0 * s, bw as f32 - 28.0 * s);
        let cw = cr - cx;
        text(&tr(PAGES[self.page].0), Font::Header, [cx + 4.0 * s, 10.0 * s, cw, 48.0 * s], lead, pal.ink);
        // Conteúdo rola por baixo do título: o que passa para cima de `head` é cortado.
        let head = 60.0 * s;
        // Textos já postos: glifo e nome de cada seção e o título.
        let first_text = 2 * PAGES.len() + 1;
        let first_zone = zones.len();
        let mut y = 72.0 * s - self.scroll;
        for block in blocks(self.page) {
            let rows = match block {
                Block::Label(t) => {
                    text(&tr(t), Font::Bold, [cx + 4.0 * s, y + 8.0 * s, cw, 24.0 * s], lead, pal.ink);
                    y += 36.0 * s;
                    continue;
                }
                Block::Skins => {
                    skins(&mut pm, &mut text, &pal, [cx, y, cw, SKINS_H * s], s, &mut zones);
                    y += SKINS_H * s + 16.0 * s;
                    continue;
                }
                Block::Studio => {
                    studio(&mut pm, &mut text, &pal, [cx, y, cw, STUDIO_H * s], s, &mut zones);
                    y += STUDIO_H * s + 16.0 * s;
                    continue;
                }
                Block::StylePresets => {
                    style_presets(&mut pm, &mut text, &pal, [cx, y, cw, SKINS_H * s], s, &mut zones);
                    y += SKINS_H * s + 16.0 * s;
                    continue;
                }
                Block::Glyphs => {
                    glyphs(&mut pm, &mut text, &pal, [cx, y, cw, GLYPHS_H * s], s, &mut zones);
                    y += GLYPHS_H * s + 16.0 * s;
                    continue;
                }
                Block::Preview => {
                    preview(&mut pm, &mut text, &pal, [cx, y, cw, 44.0 * s], s);
                    y += 44.0 * s + 16.0 * s;
                    continue;
                }
                Block::AnimEditor => {
                    let clock = self.born.elapsed().as_secs_f32();
                    let drag = self.curve.map(|c| c.0);
                    editor(&mut pm, &mut text, &pal, [cx, y, cw, EDITOR_H * s], s, &mut zones, hot_act, drag, clock);
                    animating = true;
                    y += EDITOR_H * s + 16.0 * s;
                    continue;
                }
                Block::Card(rows) => rows,
            };
            let rh = if matches!(self.page, BAR_PAGE | ANIM_PAGE | ICON_PAGE) { ROW_COMPACT } else { ROW } * s;
            let card = [cx, y, cw, rows.len() as f32 * rh];
            fill(&mut pm, card, CARD_RADIUS * s, pal.card);
            stroke(&mut pm, [cx + 0.5, y + 0.5, cw - 1.0, card[3] - 1.0], CARD_RADIUS * s - 0.5, pal.card_line, 1.0);
            for (k, row) in rows.iter().enumerate() {
                let ry = y + k as f32 * rh;
                if k > 0
                    && let Some(line) = Rect::from_xywh(cx + 16.0 * s, ry, cw - 32.0 * s, 1.0)
                {
                    pm.fill_rect(line, &paint(pal.line), tf, None);
                }
                let (lx, rx, cy) = (cx + 18.0 * s, cr - 18.0 * s, ry + rh / 2.0);
                let label = [lx, ry, rx - lx, rh];
                let whole = [cx + 4.0 * s, ry + 4.0 * s, cw - 8.0 * s, rh - 8.0 * s];
                match row {
                    Row::Toggle(o, t, on) => {
                        let sx = panel::switch(&mut pm, tf, &pal, rx, cy, s, *on);
                        zones.push(Zone { r: whole, radius: 8.0 * s, act: Act::Toggle(*o) });
                        text(&tr(t), Font::Body, [lx, ry, sx - lx - 8.0 * s, rh], lead, pal.ink);
                    }
                    Row::ToggleSub(o, t, sub, on) => {
                        let sx = panel::switch(&mut pm, tf, &pal, rx, cy, s, *on);
                        zones.push(Zone { r: whole, radius: 8.0 * s, act: Act::Toggle(*o) });
                        let w = sx - lx - 8.0 * s;
                        text(&tr(t), Font::Body, [lx, cy - 19.0 * s, w, 20.0 * s], lead, pal.ink);
                        text(&tr(sub), Font::Small, [lx, cy + 1.0 * s, w, 18.0 * s], lead, pal.dim);
                    }
                    Row::Slider(o, t, v, value, on) => {
                        let vw = 64.0 * s;
                        let (tl, tr_) = (rx - vw - 16.0 * s - 220.0 * s, rx - vw - 16.0 * s);
                        let color = if *on { pal.accent } else { pal.strong };
                        panel::slider(&mut pm, tf, &pal, tl, tr_, cy, s, v.clamp(0.0, 1.0), color);
                        if *on {
                            let r = [tl - 10.0 * s, ry, tr_ - tl + 20.0 * s, rh];
                            zones.push(Zone { r, radius: 0.0, act: Act::Slider(*o, tl, tr_) });
                        }
                        let ink = if *on { pal.ink } else { pal.dim };
                        text(&tr(t), Font::Body, [lx, ry, tl - lx - 16.0 * s, rh], lead, ink);
                        text(value, Font::Body, [rx - vw, ry, vw, rh], trail, ink);
                    }
                    Row::Effect(on) => {
                        let (sw, sh) = (84.0 * s, 30.0 * s);
                        let n = Effect::ALL.len() as f32;
                        let x0 = rx - n * sw;
                        fill(&mut pm, [x0, cy - sh / 2.0, n * sw, sh], 8.0 * s, pal.control);
                        for (i, e) in Effect::ALL.into_iter().enumerate() {
                            let r = [x0 + i as f32 * sw, cy - sh / 2.0, sw, sh];
                            let selected = e == animcfg::effect();
                            if selected {
                                let c = if *on { pal.accent } else { pal.strong };
                                fill(&mut pm, [r[0] + 3.0 * s, r[1] + 3.0 * s, sw - 6.0 * s, sh - 6.0 * s], 6.0 * s, c);
                            } else if *on {
                                zones.push(Zone { r, radius: 8.0 * s, act: Act::Effect(e) });
                            }
                            let ink = match (*on, selected) {
                                (true, true) => WHITE,
                                (true, false) => pal.ink,
                                _ => pal.dim,
                            };
                            text(&tr(e.label()), Font::Body, r, center, ink);
                        }
                        text(&tr("Efeito"), Font::Body, [lx, ry, x0 - lx - 8.0 * s, rh], lead, if *on { pal.ink } else { pal.dim });
                    }
                    Row::Who => {
                        let (sw, sh) = (92.0 * s, 30.0 * s);
                        let x0 = rx - Who::ALL.len() as f32 * sw;
                        fill(&mut pm, [x0, cy - sh / 2.0, rx - x0, sh], 8.0 * s, pal.control);
                        for (i, w) in Who::ALL.into_iter().enumerate() {
                            let r = [x0 + i as f32 * sw, cy - sh / 2.0, sw, sh];
                            let selected = w == animcfg::who();
                            if selected {
                                fill(&mut pm, [r[0] + 3.0 * s, r[1] + 3.0 * s, sw - 6.0 * s, sh - 6.0 * s], 6.0 * s, pal.accent);
                            } else {
                                zones.push(Zone { r, radius: 8.0 * s, act: Act::Who(w) });
                            }
                            text(&tr(w.label()), Font::Body, r, center, if selected { WHITE } else { pal.ink });
                        }
                        text(&tr("Animação de minimizar e abrir janelas"), Font::Body, [lx, ry, x0 - lx - 8.0 * s, rh], lead, pal.ink);
                    }
                    Row::Pick(t, names, now, act) => {
                        let sw = if names.len() > 4 { 76.0 } else { 92.0 } * s;
                        let sh = 30.0 * s;
                        let x0 = rx - names.len() as f32 * sw;
                        fill(&mut pm, [x0, cy - sh / 2.0, rx - x0, sh], 8.0 * s, pal.control);
                        for (i, name) in names.iter().enumerate() {
                            let r = [x0 + i as f32 * sw, cy - sh / 2.0, sw, sh];
                            let selected = i == *now;
                            if selected {
                                fill(&mut pm, [r[0] + 3.0 * s, r[1] + 3.0 * s, sw - 6.0 * s, sh - 6.0 * s], 6.0 * s, pal.accent);
                            } else {
                                zones.push(Zone { r, radius: 8.0 * s, act: act(i) });
                            }
                            text(&tr(name), if names.len() > 4 { Font::Small } else { Font::Body }, r, center, if selected { WHITE } else { pal.ink });
                        }
                        text(&tr(t), Font::Body, [lx, ry, x0 - lx - 8.0 * s, rh], lead, pal.ink);
                    }
                    Row::Inks(slots) => {
                        let now = slot();
                        let [r, g, b] = ink_of(now);
                        text(&format!("{} · #{r:02X}{g:02X}{b:02X}", tr("Cor")), Font::Body, [lx, ry, 150.0 * s, rh], lead, pal.ink);
                        let (d, cell) = (22.0 * s, 118.0 * s);
                        let mut x = rx - slots.len() as f32 * cell;
                        for (sl, name) in slots {
                            let [r, g, b] = ink_of(*sl);
                            let chip = [x + 8.0 * s, cy - d / 2.0, d, d];
                            fill(&mut pm, chip, d / 2.0, [r, g, b, 255]);
                            let on = *sl == now;
                            stroke(&mut pm, [chip[0] - 3.0 * s, chip[1] - 3.0 * s, d + 6.0 * s, d + 6.0 * s], (d + 6.0 * s) / 2.0, if on { pal.accent } else { pal.card_line }, if on { 2.0 } else { 1.0 });
                            text(&tr(name), Font::Body, [chip[0] + d + 9.0 * s, ry, cell - d - 20.0 * s, rh], lead, if on { pal.ink } else { pal.dim });
                            zones.push(Zone { r: [x, cy - 17.0 * s, cell - 4.0 * s, 34.0 * s], radius: 8.0 * s, act: Act::Ink(*sl) });
                            x += cell;
                        }
                    }
                    Row::Back => {
                        let (sw, sh) = (118.0 * s, 30.0 * s);
                        let x0 = rx - config::Back::ALL.len() as f32 * sw;
                        fill(&mut pm, [x0, cy - sh / 2.0, rx - x0, sh], 8.0 * s, pal.control);
                        for (i, b) in config::Back::ALL.into_iter().enumerate() {
                            let r = [x0 + i as f32 * sw, cy - sh / 2.0, sw, sh];
                            let selected = b == config::back();
                            if selected {
                                fill(&mut pm, [r[0] + 3.0 * s, r[1] + 3.0 * s, sw - 6.0 * s, sh - 6.0 * s], 6.0 * s, pal.accent);
                            } else {
                                zones.push(Zone { r, radius: 8.0 * s, act: Act::Back(b) });
                            }
                            let name = match b {
                                config::Back::Live => "Ao vivo",
                                config::Back::Calm if crate::glass::windows_transparency() => "Do Windows",
                                config::Back::Calm => "Papel de parede",
                                config::Back::Solid => "Cor lisa",
                            };
                            text(&tr(name), Font::Body, r, center, if selected { WHITE } else { pal.ink });
                        }
                        text(&tr("Atrás do vidro"), Font::Body, [lx, ry, x0 - lx - 8.0 * s, rh], lead, pal.ink);
                    }
                    Row::Module(slot, up, down) => {
                        let m = slot.module;
                        let sx = panel::switch(&mut pm, tf, &pal, rx, cy, s, slot.on);
                        zones.push(Zone { r: [sx - 4.0 * s, cy - 14.0 * s, rx - sx + 8.0 * s, 28.0 * s], radius: 14.0 * s, act: Act::ModOn(m) });
                        // Setas ▲ ▼: trocam com o vizinho da mesma zona.
                        let bw = 28.0 * s;
                        let mut bx = sx - 14.0 * s - 2.0 * bw - 4.0 * s;
                        for (dir, g, enabled) in [(-1, 0xE70E, *up), (1, 0xE70D, *down)] {
                            let r = [bx, cy - bw / 2.0, bw, bw];
                            fill(&mut pm, r, 6.0 * s, pal.control);
                            if enabled {
                                zones.push(Zone { r, radius: 6.0 * s, act: Act::ModMove(m, dir) });
                            }
                            let ink = if enabled { pal.ink } else { [pal.dim[0], pal.dim[1], pal.dim[2], pal.dim[3] * 0.5] };
                            text(&glyph(g), Font::Icon, r, center, ink);
                            bx += bw + 4.0 * s;
                        }
                        // Zona: Esquerda | Centro | Direita.
                        let (sw, sh) = (78.0 * s, 28.0 * s);
                        let x0 = sx - 14.0 * s - 2.0 * bw - 4.0 * s - 12.0 * s - 3.0 * sw;
                        fill(&mut pm, [x0, cy - sh / 2.0, 3.0 * sw, sh], 8.0 * s, pal.control);
                        for (i, z) in BarZone::ALL.into_iter().enumerate() {
                            let r = [x0 + i as f32 * sw, cy - sh / 2.0, sw, sh];
                            let selected = z == slot.zone;
                            if selected {
                                let c = if slot.on { pal.accent } else { pal.strong };
                                fill(&mut pm, [r[0] + 3.0 * s, r[1] + 3.0 * s, sw - 6.0 * s, sh - 6.0 * s], 6.0 * s, c);
                            } else {
                                zones.push(Zone { r, radius: 8.0 * s, act: Act::ModZone(m, z) });
                            }
                            text(&tr(z.label()), Font::Body, r, center, if selected { WHITE } else { pal.ink });
                        }
                        let ink = if slot.on { pal.ink } else { pal.dim };
                        text(&tr(m.label()), Font::Body, [lx, ry, x0 - lx - 8.0 * s, rh], lead, ink);
                    }
                    Row::Button(t, b, act) => {
                        zones.push(Zone { r: whole, radius: 8.0 * s, act: *act });
                        text(&tr(t), Font::Body, label, lead, pal.ink);
                        text(&tr(b), Font::Body, [lx, ry, rx - lx, rh], trail, rgba(pal.accent));
                    }
                    Row::Preset(name, i, active) => {
                        // Lixeira à direita; o resto da linha usa a predefinição.
                        let bw = 30.0 * s;
                        let del = [rx - bw, cy - bw / 2.0, bw, bw];
                        zones.push(Zone { r: del, radius: 6.0 * s, act: Act::PresetDelete(*i) });
                        text(&glyph(0xE74D), Font::Icon, del, center, pal.dim);
                        let use_r = [whole[0], whole[1], del[0] - 6.0 * s - whole[0], whole[3]];
                        zones.push(Zone { r: use_r, radius: 8.0 * s, act: Act::PresetApply(*i) });
                        text(name, Font::Body, [lx, ry, del[0] - lx - 110.0 * s, rh], lead, pal.ink);
                        let (hint, ink) = if *active { (tr("Em uso ✓"), rgba(pal.accent)) } else { (tr("Usar"), pal.dim) };
                        text(&hint, Font::Body, [del[0] - 110.0 * s, ry, 100.0 * s, rh], trail, ink);
                    }
                    Row::GlassPreset(name, i, active) => {
                        let bw = 30.0 * s;
                        let del = [rx - bw, cy - bw / 2.0, bw, bw];
                        zones.push(Zone { r: del, radius: 6.0 * s, act: Act::GlassDelete(*i) });
                        text(&glyph(0xE74D), Font::Icon, del, center, pal.dim);
                        let use_r = [whole[0], whole[1], del[0] - 6.0 * s - whole[0], whole[3]];
                        zones.push(Zone { r: use_r, radius: 8.0 * s, act: Act::GlassApply(*i) });
                        text(name, Font::Body, [lx, ry, del[0] - lx - 110.0 * s, rh], lead, pal.ink);
                        let (hint, ink) = if *active { (tr("Em uso ✓"), rgba(pal.accent)) } else { (tr("Usar"), pal.dim) };
                        text(&hint, Font::Body, [del[0] - 110.0 * s, ry, 100.0 * s, rh], trail, ink);
                    }
                    Row::Swatches(t) => {
                        let n = glassprof::TINTS.len() + 1;
                        let (d, gap) = (22.0 * s, 9.0 * s);
                        let x0 = rx - n as f32 * (d + gap) + gap;
                        let current = config::glass_tint();
                        for i in 0..n {
                            let r = [x0 + i as f32 * (d + gap), cy - d / 2.0, d, d];
                            let color = tint_color(i);
                            match color {
                                Some([cr, cg, cb]) => fill(&mut pm, r, d / 2.0, [cr, cg, cb, 255]),
                                None => {
                                    fill(&mut pm, r, d / 2.0, pal.control);
                                    text("A", Font::Bold, r, center, pal.ink);
                                }
                            }
                            // Anel de contorno; o selecionado ganha o anel de destaque.
                            let selected = color == current;
                            let ring = if selected { pal.accent } else { pal.card_line };
                            let grow = if selected { 3.0 * s } else { 0.0 };
                            stroke(
                                &mut pm,
                                [r[0] - grow + 0.5, r[1] - grow + 0.5, d + 2.0 * grow - 1.0, d + 2.0 * grow - 1.0],
                                (d + 2.0 * grow) / 2.0,
                                ring,
                                if selected { 2.0 } else { 1.0 },
                            );
                            zones.push(Zone { r: [r[0] - 3.0 * s, r[1] - 3.0 * s, d + 6.0 * s, d + 6.0 * s], radius: d / 2.0, act: Act::Tint(i) });
                        }
                        text(&tr(t), Font::Body, [lx, ry, x0 - lx - 8.0 * s, rh], lead, pal.ink);
                    }
                    Row::Info(t, v) => {
                        text(t, Font::Bold, label, lead, pal.ink);
                        text(v, Font::Body, label, trail, pal.dim);
                    }
                    Row::Update(t, v, active) => {
                        let ink = if *active { rgba(pal.accent) } else { pal.dim };
                        if *active {
                            zones.push(Zone { r: whole, radius: 8.0 * s, act: Act::Update });
                        }
                        text(t, Font::Body, label, lead, pal.ink);
                        text(v, Font::Body, [lx, ry, rx - lx, rh], trail, ink);
                    }
                    Row::Link(t, v) => {
                        zones.push(Zone { r: whole, radius: 8.0 * s, act: Act::Link });
                        text(&tr(t), Font::Body, label, lead, pal.ink);
                        text(&glyph(0xE8A7), Font::Icon, [rx - 18.0 * s, ry, 18.0 * s, rh], center, rgba(pal.accent));
                        text(v, Font::Body, [lx, ry, rx - lx - 26.0 * s, rh], trail, rgba(pal.accent));
                    }
                }
            }
            y += card[3] + 16.0 * s;
        }
        let max_scroll = (y + self.scroll - bh as f32).max(0.0);
        // Corta no título o que rolou para cima: zonas e textos do conteúdo.
        let mut kept = zones.split_off(first_zone);
        kept.retain_mut(|z| {
            let b = z.r[1] + z.r[3];
            if b <= head {
                return false;
            }
            if z.r[1] < head {
                z.r[3] = b - head;
                z.r[1] = head;
            }
            true
        });
        zones.extend(kept);

        // Realce do mouse (menos na seção atual e nos controles deslizantes) e anel do foco.
        if let Some(z) = self.hot.and_then(|i| zones.get(i))
            && !matches!(z.act, Act::Slider(..) | Act::AnimPoint(..))
            && z.act != Act::Page(self.page)
        {
            fill(&mut pm, z.r, z.radius, pal.hover);
        }
        if let Some(z) = self.focus.and_then(|i| zones.get(i)) {
            let [x, y, w, h] = z.r;
            let ink = pal.ink.map(|v| (v * 255.0) as u8);
            stroke(&mut pm, [x - 1.0 * s, y - 1.0 * s, w + 2.0 * s, h + 2.0 * s], z.radius + 1.0 * s, ink, 2.0 * s);
        }
        // Barra de rolagem fininha à direita.
        if max_scroll > 0.0 {
            let track = bh as f32 - head - 12.0 * s;
            let thumb = (track * bh as f32 / (bh as f32 + max_scroll)).max(30.0 * s);
            let ty = head + (track - thumb) * (self.scroll / max_scroll).min(1.0);
            fill(&mut pm, [bw as f32 - 10.0 * s, ty, 4.0 * s, thumb], 2.0 * s, pal.strong);
        }
        // Apaga o conteúdo que subiu para a faixa do título.
        {
            let (x0, rows) = ((side as usize).min(bw as usize), (head as usize).min(bh as usize));
            let data = pm.data_mut();
            for row in 0..rows {
                let o = row * bw as usize * 4;
                data[o + x0 * 4..o + bw as usize * 4].fill(0);
            }
        }
        for op in texts.iter_mut().skip(first_text) {
            let [_, ty, _, th] = op.rect;
            if ty < head {
                op.clip = Some([side, head, bw as f32, bh as f32]);
                if ty + th <= head {
                    op.text.clear();
                }
            }
        }
        self.zones = zones;
        drop(pm);
        self.text.draw(memdc, bw, bh, &texts);
        self.max_scroll = max_scroll;
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
            self.redraw();
            return;
        }
        // Prévia ao vivo: redesenha ~60 vezes por segundo só enquanto o editor está à vista.
        if animating != self.timer {
            self.timer = animating;
            unsafe {
                if animating {
                    SetTimer(Some(self.hwnd), PREVIEW_TIMER, 16, None);
                } else {
                    let _ = KillTimer(Some(self.hwnd), PREVIEW_TIMER);
                }
            }
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn hit(&self, lp: LPARAM) -> (f32, Option<usize>) {
        let (x, y) = ((lp.0 & 0xffff) as i16 as f32, ((lp.0 >> 16) & 0xffff) as i16 as f32);
        let i = self.zones.iter().position(|z| x >= z.r[0] && x < z.r[0] + z.r[2] && y >= z.r[1] && y < z.r[1] + z.r[3]);
        (x, i)
    }

    /// Valor (0..1) do controle deslizante arrastado com o mouse em `x`.
    fn drag_value(&self, x: f32) -> Option<(Opt, f32)> {
        let (o, l, r) = self.drag?;
        Some((o, (x - l) / (r - l).max(1.0)))
    }

    /// Teclado: Tab/Shift+Tab move o foco, Espaço/Enter aciona, setas mudam valor ou seção.
    fn key(&mut self, vk: u16) -> Option<(Act, f32)> {
        let n = self.zones.len();
        if n == 0 {
            return None;
        }
        if vk == VK_TAB.0 {
            let back = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
            self.focus = Some(match self.focus {
                None if back => n - 1,
                None => 0,
                Some(i) if back => (i + n - 1) % n,
                Some(i) => (i + 1) % n,
            });
            self.redraw();
            return None;
        }
        let i = self.focus.filter(|&i| i < n)?;
        let act = self.zones[i].act;
        let dir = match vk {
            v if v == VK_LEFT.0 || v == VK_UP.0 => -1.0,
            v if v == VK_RIGHT.0 || v == VK_DOWN.0 => 1.0,
            v if v == VK_SPACE.0 || v == VK_RETURN.0 => return Some((act, 0.0)),
            _ => return None,
        };
        match act {
            Act::Slider(o, ..) => Some((act, value(o) + dir * step(o))),
            Act::AnimPoint(i, ..) => Some((act, curve_of(&animprof::get())[i] - dir * 0.05)),
            Act::Page(p) => {
                let p = (p as i32 + dir as i32).clamp(0, PAGES.len() as i32 - 1) as usize;
                self.focus = Some(p);
                Some((Act::Page(p), 0.0))
            }
            _ => None,
        }
    }
}

/// As amostras ficaram prontas ([`skin_samples`]).
const WM_SAMPLES: u32 = WM_APP + 1;

/// Tamanho das amostras e se o Windows está no tema claro.
type SampleKey = (i32, bool);
type Samples = Vec<(crate::skin::Skin, Option<Pixmap>)>;

/// Amostras dos temas: o ícone do Explorador, que todo PC tem, em cada um. O shell leva até 250 ms
/// na primeira vez, então elas saem noutra thread; até lá, só os nomes.
fn skin_samples(side: i32, light: bool) -> Samples {
    use crate::skin::{self, Skin};
    static DONE: std::sync::Mutex<Option<(SampleKey, Samples)>> = std::sync::Mutex::new(None);
    const APP: &str = r"C:\Windows\explorer.exe";
    let key = (side, light);
    let empty = || Skin::ALL.into_iter().map(|s| (s, None)).collect();
    let Ok(mut done) = DONE.lock() else { return empty() };
    if let Some((_, list)) = done.as_ref().filter(|(k, _)| *k == key) {
        return list.clone();
    }
    // Anota já o pedido, para os próximos quadros não pedirem de novo.
    *done = Some((key, empty()));
    crate::bg::spawn(move || {
        let mut list: Samples = Vec::new();
        unsafe {
            use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            for s in Skin::ALL {
                let mut icon = skin::icon(APP, side, s.on(|| light));
                // A janela é BGRA; o ícone, RGBA.
                if let Some(i) = icon.as_mut() {
                    i.data_mut().chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
                }
                list.push((s, icon));
            }
            if com.is_ok() {
                CoUninitialize();
            }
        }
        if let Ok(mut done) = DONE.lock()
            && done.as_ref().is_some_and(|(k, _)| *k == key)
        {
            *done = Some((key, list));
        }
        unsafe {
            let _ = PostMessageW(Some(hwnd()), WM_SAMPLES, WPARAM(0), LPARAM(0));
        }
    });
    empty()
}

/// Um app do dock pronto para a prévia: o ícone original e o símbolo dele.
struct Loaded {
    raw: Pixmap,
    thumb: Pixmap,
    art: Option<crate::skin::Art>,
}

type Studio = (Vec<String>, Vec<Option<Loaded>>);
/// Ícones dos apps do dock para a aba Ícones; soltos quando a janela fecha.
static STUDIO: std::sync::Mutex<Option<Studio>> = std::sync::Mutex::new(None);

/// Pede os ícones que faltam (uma vez por lista) e roda `f` com o que já chegou.
fn with_studio<R>(sources: Vec<String>, f: impl FnOnce(&[Option<Loaded>]) -> R) -> R {
    let mut st = STUDIO.lock().unwrap_or_else(|e| e.into_inner());
    if st.as_ref().is_none_or(|(s, _)| *s != sources) {
        *st = Some((sources.clone(), sources.iter().map(|_| None).collect()));
        crate::bg::spawn(move || unsafe {
            use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            for (i, source) in sources.iter().enumerate() {
                let one = crate::apps::load_icon(source, crate::skin::SOURCE).map(|raw| {
                    let plain = style::Recipe { fill: style::Fill::None, ink: None, size: 1.0, shadow: 0.0, ..Default::default() };
                    Loaded { thumb: bgra(style::draw(&raw, None, 48, &plain)), art: crate::skin::Art::of(&raw, false), raw }
                });
                let mut st = STUDIO.lock().unwrap_or_else(|e| e.into_inner());
                match st.as_mut().filter(|(s, _)| *s == sources) {
                    Some((_, list)) => list[i] = one,
                    None => break,
                }
                drop(st);
                let _ = PostMessageW(Some(hwnd()), WM_SAMPLES, WPARAM(0), LPARAM(0));
            }
            if com.is_ok() {
                CoUninitialize();
            }
        });
    }
    f(st.as_ref().map_or(&[], |(_, l)| l.as_slice()))
}

/// A janela é BGRA; os ícones, RGBA.
fn bgra(mut p: Pixmap) -> Pixmap {
    p.data_mut().chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
    p
}

fn studio_apps() -> Vec<(String, String)> {
    let mut list = crate::dock_apps();
    if cfg!(test) && list.is_empty() {
        list = ["explorer.exe", "regedit.exe", r"System32\notepad.exe", r"System32\mspaint.exe", r"System32\cmd.exe"].map(|n| (format!(r"C:\Windows\{n}"), n.to_string())).to_vec();
    }
    list.truncate(17);
    list
}

fn plate(pm: &mut PixmapMut, pal: &Palette, [x, y, w, h]: [f32; 4], s: f32) {
    if let Some(p) = rounded_rect(x, y, w, h, CARD_RADIUS * s) {
        pm.fill_path(&p, &paint(pal.card), tiny_skia::FillRule::Winding, Transform::identity(), None);
    }
    if let Some(p) = rounded_rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, CARD_RADIUS * s - 0.5) {
        pm.stroke_path(&p, &paint(pal.card_line), &Stroke { width: 1.0, ..Default::default() }, Transform::identity(), None);
    }
}

fn ring(pm: &mut PixmapMut, pal: &Palette, [x, y, w, h]: [f32; 4], r: f32, s: f32) {
    if let Some(p) = rounded_rect(x, y, w, h, r) {
        pm.stroke_path(&p, &paint(pal.accent), &Stroke { width: 2.0 * s, ..Default::default() }, Transform::identity(), None);
    }
}

fn put(pm: &mut PixmapMut, icon: &Pixmap, x: f32, y: f32, side: f32) {
    let k = side / icon.width().max(icon.height()) as f32;
    let q = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
    pm.draw_pixmap(0, 0, icon.as_ref(), &q, Transform::from_row(k, 0.0, 0.0, k, x.round(), y.round()), None);
}

/// Índice, na lista carregada, do app que serve de modelo: o escolhido ou, em todos, o primeiro.
fn model(apps: &[(String, String)]) -> usize {
    let t = target();
    apps.iter().position(|(s, _)| crate::apps::icon_key(s) == t).unwrap_or(1.min(apps.len().saturating_sub(1)))
}

/// Prévia grande à esquerda e os apps do dock à direita (o primeiro é "todos").
fn studio(
    pm: &mut PixmapMut,
    text: &mut impl FnMut(&str, Font, [f32; 4], DWRITE_TEXT_ALIGNMENT, [f32; 4]),
    pal: &Palette,
    [x, y, w, h]: [f32; 4],
    s: f32,
    zones: &mut Vec<Zone>,
) {
    plate(pm, pal, [x, y, w, h], s);
    let apps = studio_apps();
    let (now, all) = (model(&apps), target() == style::ALL);
    let (side, left) = ((84.0 * s).round(), 150.0 * s);
    let r = recipe();
    let name = if all { tr("Todos os ícones") } else { apps.get(now).map(|a| a.1.clone()).unwrap_or_default() };
    text(&name, Font::Small, [x + 6.0 * s, y + h - 34.0 * s, left - 6.0 * s, 20.0 * s], DWRITE_TEXT_ALIGNMENT_CENTER, pal.ink);
    let (cell, n) = (42.0 * s, ((w - left - 16.0 * s) / (42.0 * s)).floor().max(1.0) as usize);
    let at = |i: usize| (x + left + 6.0 * s + (i % n) as f32 * cell, y + 12.0 * s + (i / n) as f32 * cell);
    with_studio(apps.iter().map(|a| a.0.clone()).collect(), |list| {
        if let Some(Some(l)) = list.get(now) {
            put(pm, &bgra(style::draw(&l.raw, l.art.as_ref(), side as i32, &r)), x + (left - side) / 2.0 + 3.0 * s, y + 20.0 * s, side);
        }
        for i in 0..=apps.len() {
            let (cx, cy) = at(i);
            if cy + cell > y + h {
                break;
            }
            zones.push(Zone { r: [cx, cy, cell - 2.0 * s, cell - 2.0 * s], radius: 8.0 * s, act: Act::StTarget(i) });
            if i == 0 {
                text(&String::from_utf16_lossy(&[0xE8A9]), Font::Icon, [cx, cy, cell - 2.0 * s, cell - 2.0 * s], DWRITE_TEXT_ALIGNMENT_CENTER, pal.ink);
            } else if let Some(Some(l)) = list.get(i - 1) {
                put(pm, &l.thumb, cx + 6.0 * s, cy + 6.0 * s, 28.0 * s);
            }
            if (i == 0) == all && (all || i == now + 1) {
                ring(pm, pal, [cx + s, cy + s, cell - 4.0 * s, cell - 4.0 * s], 8.0 * s, s);
            }
        }
    });
}

fn style_presets(
    pm: &mut PixmapMut,
    text: &mut impl FnMut(&str, Font, [f32; 4], DWRITE_TEXT_ALIGNMENT, [f32; 4]),
    pal: &Palette,
    [x, y, w, h]: [f32; 4],
    s: f32,
    zones: &mut Vec<Zone>,
) {
    plate(pm, pal, [x, y, w, h], s);
    let apps = studio_apps();
    let now = model(&apps);
    let cur = recipe();
    let (side, pad) = ((SKIN_SIDE * s).round(), 8.0 * s);
    let cell = (w - 2.0 * pad) / style::PRESETS.len() as f32;
    with_studio(apps.into_iter().map(|a| a.0).collect(), |list| {
        for (i, (name, p)) in style::PRESETS.iter().enumerate() {
            let r = [x + pad + i as f32 * cell, y + pad, cell, h - 2.0 * pad];
            let (ix, iy) = ((r[0] + (cell - side) / 2.0).round(), (r[1] + 8.0 * s).round());
            let p = style::Recipe { glyph: cur.glyph, ..p.clone() };
            if let Some(Some(l)) = list.get(now) {
                put(pm, &bgra(style::draw(&l.raw, l.art.as_ref(), side as i32, &p)), ix, iy, side);
            }
            if p == cur {
                ring(pm, pal, [ix - 5.0 * s, iy - 5.0 * s, side + 10.0 * s, side + 10.0 * s], 15.0 * s, s);
            }
            zones.push(Zone { r, radius: 8.0 * s, act: Act::StPreset(i) });
            text(&tr(name), Font::Small, [r[0], iy + side + 7.0 * s, cell, 18.0 * s], DWRITE_TEXT_ALIGNMENT_CENTER, if p == cur { pal.ink } else { pal.dim });
        }
    });
}

/// Símbolos para o lugar do desenho do app; o primeiro volta ao do app.
fn glyphs(
    pm: &mut PixmapMut,
    text: &mut impl FnMut(&str, Font, [f32; 4], DWRITE_TEXT_ALIGNMENT, [f32; 4]),
    pal: &Palette,
    [x, y, w, h]: [f32; 4],
    s: f32,
    zones: &mut Vec<Zone>,
) {
    plate(pm, pal, [x, y, w, h], s);
    let now = recipe().glyph;
    let cell = (w - 16.0 * s) / 12.0;
    for i in 0..=style::GLYPHS.len() {
        let r = [x + 8.0 * s + (i % 12) as f32 * cell, y + 10.0 * s + (i / 12) as f32 * 42.0 * s, cell, 40.0 * s];
        let g = i.checked_sub(1).map(|i| style::GLYPHS[i]);
        match g {
            Some(g) => text(&String::from_utf16_lossy(&[g]), Font::Icon, r, DWRITE_TEXT_ALIGNMENT_CENTER, pal.ink),
            None => text("App", Font::Small, r, DWRITE_TEXT_ALIGNMENT_CENTER, pal.ink),
        }
        if g == now {
            ring(pm, pal, [r[0] + 2.0 * s, r[1] + s, r[2] - 4.0 * s, r[3] - 2.0 * s], 8.0 * s, s);
        }
        zones.push(Zone { r, radius: 8.0 * s, act: Act::StGlyph(i) });
    }
}

/// Cartão com os temas de ícones em `r`: amostra, nome e um anel no que está em uso.
fn skins(
    pm: &mut PixmapMut,
    text: &mut impl FnMut(&str, Font, [f32; 4], DWRITE_TEXT_ALIGNMENT, [f32; 4]),
    pal: &Palette,
    [x, y, w, h]: [f32; 4],
    s: f32,
    zones: &mut Vec<Zone>,
) {
    let tf = Transform::identity();
    if let Some(p) = rounded_rect(x, y, w, h, CARD_RADIUS * s) {
        pm.fill_path(&p, &paint(pal.card), tiny_skia::FillRule::Winding, tf, None);
    }
    if let Some(p) = rounded_rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, CARD_RADIUS * s - 0.5) {
        pm.stroke_path(&p, &paint(pal.card_line), &Stroke { width: 1.0, ..Default::default() }, tf, None);
    }
    let side = (SKIN_SIDE * s).round();
    let list = skin_samples(side as i32, crate::light_theme());
    let pad = 8.0 * s;
    let cell = (w - 2.0 * pad) / list.len() as f32;
    let current = config::icon_theme();
    for (i, (skin, icon)) in list.into_iter().enumerate() {
        let r = [x + pad + i as f32 * cell, y + pad, cell, h - 2.0 * pad];
        let (ix, iy) = ((r[0] + (cell - side) / 2.0).round(), (r[1] + 8.0 * s).round());
        if let Some(icon) = icon {
            let (iw, ih) = (icon.width() as f32, icon.height() as f32);
            let k = side / iw.max(ih);
            let to = Transform::from_row(k, 0.0, 0.0, k, ix + (side - iw * k) / 2.0, iy + (side - ih * k) / 2.0);
            let quality = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
            pm.draw_pixmap(0, 0, icon.as_ref(), &quality, to, None);
        }
        let selected = skin == current;
        if selected && let Some(p) = rounded_rect(ix - 5.0 * s, iy - 5.0 * s, side + 10.0 * s, side + 10.0 * s, 15.0 * s) {
            pm.stroke_path(&p, &paint(pal.accent), &Stroke { width: 2.0 * s, ..Default::default() }, tf, None);
        }
        zones.push(Zone { r, radius: 8.0 * s, act: Act::Skin(skin) });
        let ink = if selected { pal.ink } else { pal.dim };
        text(&tr(skin.label()), Font::Small, [r[0], iy + side + 7.0 * s, cell, 18.0 * s], DWRITE_TEXT_ALIGNMENT_CENTER, ink);
    }
}

/// Esquema da barra do topo em `r`: três zonas com os módulos visíveis, na ordem.
fn preview(
    pm: &mut PixmapMut,
    text: &mut impl FnMut(&str, Font, [f32; 4], DWRITE_TEXT_ALIGNMENT, [f32; 4]),
    pal: &Palette,
    [x, y, w, h]: [f32; 4],
    s: f32,
) {
    let tf = Transform::identity();
    let fill = |pm: &mut PixmapMut, [x, y, w, h]: [f32; 4], r: f32, c: [u8; 4]| {
        if let Some(p) = rounded_rect(x, y, w, h, r) {
            pm.fill_path(&p, &paint(c), tiny_skia::FillRule::Winding, tf, None);
        }
    };
    fill(pm, [x, y, w, h], CARD_RADIUS * s, pal.card);
    let zw = w / 3.0;
    let list = config::modules();
    for (zi, zone) in BarZone::ALL.into_iter().enumerate() {
        let zx = x + zi as f32 * zw;
        if zi > 0
            && let Some(line) = Rect::from_xywh(zx, y + 10.0 * s, 1.0, h - 20.0 * s)
        {
            pm.fill_rect(line, &paint(pal.line), tf, None);
        }
        let mods: Vec<&Slot> = list.iter().filter(|m| m.zone == zone && m.on).collect();
        if mods.is_empty() {
            text(&tr(zone.label()), Font::Small, [zx, y, zw, h], DWRITE_TEXT_ALIGNMENT_CENTER, pal.dim);
            continue;
        }
        // Fichas do mesmo tamanho, encostadas no lado da zona (centro: centralizadas).
        let (pad, gap) = (8.0 * s, 4.0 * s);
        let n = mods.len() as f32;
        let cw = ((zw - 2.0 * pad - gap * (n - 1.0)) / n).min(84.0 * s);
        let total = cw * n + gap * (n - 1.0);
        let mut cx = match zone {
            BarZone::Left => zx + pad,
            BarZone::Center => zx + (zw - total) / 2.0,
            BarZone::Right => zx + zw - pad - total,
        };
        for m in mods {
            let r = [cx, y + 9.0 * s, cw, h - 18.0 * s];
            fill(pm, r, 6.0 * s, pal.control);
            text(&tr(m.module.short()), Font::Small, r, DWRITE_TEXT_ALIGNMENT_CENTER, pal.ink);
            cx += cw + gap;
        }
    }
}

/// Altura (y) do mouse em `lp`.
fn mouse_y(lp: LPARAM) -> f32 {
    ((lp.0 >> 16) & 0xffff) as i16 as f32
}

/// Mistura duas cores RGBA.
fn mix_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    std::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round() as u8)
}

/// Momento da prévia ao vivo no relógio `clock` (s): progresso da forma (0 = janela, 1 = no
/// ícone) e, se está animando, (abrindo?, t 0..1). Ciclo: janela, minimiza, espera, abre.
fn preview_state(p: &Profile, clock: f32) -> (f32, Option<(bool, f32)>) {
    const HOLD_OPEN: f32 = 0.7;
    const HOLD_MIN: f32 = 0.5;
    let (dm, dopen) = (p.min_ms / 1000.0, p.open_ms / 1000.0);
    let mut e = clock % (HOLD_OPEN + dm + HOLD_MIN + dopen);
    if e < HOLD_OPEN {
        return (0.0, None);
    }
    e -= HOLD_OPEN;
    if e < dm {
        let t = e / dm;
        return (animprof::progress(p, false, t), Some((false, t)));
    }
    e -= dm;
    if e < HOLD_MIN {
        return (1.0, None);
    }
    let t = ((e - HOLD_MIN) / dopen).min(1.0);
    (animprof::progress(p, true, t), Some((true, t)))
}

/// Editor da animação Bloco em `r`: abas Abrir/Minimizar, restaurar, gráfico da curva de
/// velocidade (pontos arrastáveis) e a prévia ao vivo.
#[allow(clippy::too_many_arguments)]
fn editor(
    pm: &mut PixmapMut,
    text: &mut impl FnMut(&str, Font, [f32; 4], DWRITE_TEXT_ALIGNMENT, [f32; 4]),
    pal: &Palette,
    [x, y, w, h]: [f32; 4],
    s: f32,
    zones: &mut Vec<Zone>,
    hot: Option<Act>,
    drag: Option<usize>,
    clock: f32,
) {
    let tf = Transform::identity();
    let fill = |pm: &mut PixmapMut, [x, y, w, h]: [f32; 4], r: f32, c: [u8; 4]| {
        if let Some(p) = rounded_rect(x, y, w, h, r) {
            pm.fill_path(&p, &paint(c), tiny_skia::FillRule::Winding, tf, None);
        }
    };
    let (lead, trail, center) = (DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_ALIGNMENT_CENTER);
    let prof = animprof::get();
    let min = edit_min();

    // Abas: Abrir | Minimizar; à direita, restaurar o padrão.
    let (sw, sh) = (104.0 * s, 30.0 * s);
    fill(pm, [x, y, 2.0 * sw, sh], 8.0 * s, pal.control);
    for (i, (label, tab)) in [("Abrir", false), ("Minimizar", true)].into_iter().enumerate() {
        let r = [x + i as f32 * sw, y, sw, sh];
        let selected = tab == min;
        if selected {
            fill(pm, [r[0] + 3.0 * s, r[1] + 3.0 * s, sw - 6.0 * s, sh - 6.0 * s], 6.0 * s, pal.accent);
        } else {
            zones.push(Zone { r, radius: 8.0 * s, act: Act::AnimTab(tab) });
        }
        text(&tr(label), Font::Body, r, center, if selected { WHITE } else { pal.ink });
    }
    let reset = [x + w - 150.0 * s, y, 150.0 * s, sh];
    zones.push(Zone { r: reset, radius: 8.0 * s, act: Act::AnimReset });
    text(&tr("Restaurar padrão"), Font::Body, [reset[0], y, reset[2] - 10.0 * s, sh], trail, rgba(pal.accent));

    let gy = y + 40.0 * s;
    let gh = h - 40.0 * s;
    let gw = (w * 0.56).round();
    let (k, moving) = preview_state(&prof, clock);

    // Gráfico: velocidade (vertical) ao longo do tempo (horizontal).
    fill(pm, [x, gy, gw, gh], CARD_RADIUS * s, pal.card);
    let (l, r) = (x + 18.0 * s, x + gw - 18.0 * s);
    let (top, bot) = (gy + 28.0 * s, gy + gh - 24.0 * s);
    for lv in [0.0, 0.5, 1.0] {
        let ly = bot - lv * (bot - top);
        if let Some(line) = Rect::from_xywh(l, ly.round(), r - l, 1.0) {
            pm.fill_rect(line, &paint(pal.line), tf, None);
        }
    }
    text(&tr("Velocidade"), Font::Small, [x + 14.0 * s, gy + 4.0 * s, gw - 28.0 * s, 20.0 * s], lead, pal.dim);
    text(&tr("Tempo →"), Font::Small, [x + 14.0 * s, bot + 3.0 * s, gw - 28.0 * s, 18.0 * s], trail, pal.dim);
    let pts = curve_of(&prof);
    // Mola ligada: o gráfico mostra a velocidade dela (os pontos não valem e somem).
    let spring = animprof::spring_on(&prof);
    let peak = if spring { (0..=64).map(|i| animprof::spring_speed(&prof, i as f32 / 64.0)).fold(0.01f32, f32::max) } else { 1.0 };
    let speed = |t: f32| if spring { (animprof::spring_speed(&prof, t) / peak).clamp(0.0, 1.0) } else { animprof::speed_at(&pts, t) };
    let at = |t: f32| (l + t * (r - l), bot - speed(t) * (bot - top));
    const N: usize = 72;
    let mut area = PathBuilder::new();
    let mut line = PathBuilder::new();
    area.move_to(l, bot);
    for i in 0..=N {
        let (px, py) = at(i as f32 / N as f32);
        area.line_to(px, py);
        if i == 0 { line.move_to(px, py) } else { line.line_to(px, py) }
    }
    area.line_to(r, bot);
    area.close();
    let accent = pal.accent;
    if let Some(p) = area.finish() {
        pm.fill_path(&p, &paint([accent[0], accent[1], accent[2], 46]), tiny_skia::FillRule::Winding, tf, None);
    }
    if let Some(p) = line.finish() {
        let st = Stroke { width: 2.5 * s, line_cap: tiny_skia::LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Default::default() };
        pm.stroke_path(&p, &paint(accent), &st, tf, None);
    }
    // Onde a prévia está agora (quando ela mostra a aba escolhida).
    if let Some((opening, t)) = moving
        && opening != min
    {
        let (mx, my) = at(t);
        if let Some(bar) = Rect::from_xywh(mx - 0.75 * s, top, 1.5 * s, bot - top) {
            pm.fill_rect(bar, &paint([accent[0], accent[1], accent[2], 90]), tf, None);
        }
        if let Some(c) = PathBuilder::from_circle(mx, my, 3.5 * s) {
            pm.fill_path(&c, &paint(accent), tiny_skia::FillRule::Winding, tf, None);
        }
    }
    // Pontos: cada um é arrastável na sua faixa do gráfico (para cima = mais rápido).
    let col = (r - l) / (animprof::POINTS - 1) as f32;
    for (i, &v) in pts.iter().enumerate() {
        if spring {
            break;
        }
        let (px, py) = (l + i as f32 * col, bot - v * (bot - top));
        let act = Act::AnimPoint(i, top, bot);
        let zl = (px - col / 2.0).max(x);
        let zr = (px + col / 2.0).min(x + gw);
        zones.push(Zone { r: [zl, gy, zr - zl, gh], radius: 0.0, act });
        let big = drag == Some(i) || (drag.is_none() && hot == Some(act));
        let rad = if big { 8.0 } else { 6.0 } * s;
        if let Some(c) = PathBuilder::from_circle(px, py, rad) {
            pm.fill_path(&c, &paint(accent), tiny_skia::FillRule::Winding, tf, None);
        }
        if let Some(c) = PathBuilder::from_circle(px, py, rad - 2.5 * s) {
            pm.fill_path(&c, &paint([255, 255, 255, 255]), tiny_skia::FillRule::Winding, tf, None);
        }
    }

    // Prévia ao vivo: janela de mentira que vira bloco no ícone do dock e volta.
    let (vx, vw) = (x + gw + 12.0 * s, w - gw - 12.0 * s);
    fill(pm, [vx, gy, vw, gh], CARD_RADIUS * s, pal.card);
    let light = crate::light_theme();
    let dock = [vx + vw * 0.22, gy + gh - 34.0 * s, vw * 0.56, 26.0 * s];
    fill(pm, dock, 9.0 * s, pal.control);
    let isz = 18.0 * s;
    let iy = dock[1] + (dock[3] - isz) / 2.0;
    let icon_x = dock[0] + dock[2] / 2.0 - isz / 2.0;
    for (dx, c) in [(-26.0, pal.strong), (0.0, accent), (26.0, pal.strong)] {
        fill(pm, [icon_x + dx * s, iy, isz, isz], 5.0 * s, c);
    }
    let win = [vx + vw * 0.1, gy + 12.0 * s, vx + vw * 0.9, gy + gh * 0.66];
    let icon = [icon_x, iy, icon_x + isz, iy + isz];
    let radius = 8.0 * s;
    // Desfoque de movimento: muitas amostras fraquinhas um pouco antes no tempo (rastro liso).
    let samples: Vec<f32> = match moving {
        Some((opening, t)) if prof.blur > 0.01 => {
            let dur = if opening { prof.open_ms } else { prof.min_ms } / 1000.0;
            let shutter = 1.8 * prof.blur / 60.0 / dur;
            let shape_px = |kk: f32| animprof::shape(&prof, win, icon, radius, kk).0;
            let (a, b) = (shape_px(k), shape_px(animprof::progress(&prof, opening, t - shutter)));
            let moved = (0..4).fold(0.0f32, |m, i| m.max((a[i] - b[i]).abs()));
            let n = (moved.ceil() as usize).clamp(1, 32);
            (0..n).map(|i| animprof::progress(&prof, opening, t - shutter * i as f32 / n.max(2) as f32)).collect()
        }
        _ => vec![k],
    };
    let n = samples.len() as f32;
    let (body, bar) = if light { ([252, 252, 253, 255], [228, 228, 234, 255]) } else { ([70, 70, 78, 255], [52, 52, 58, 255]) };
    for kk in samples {
        let ([l, t, r, b], rad, kb, alpha) = animprof::shape(&prof, win, icon, radius, kk);
        // Cada amostra com opacidade tal que as `n` juntas somem a opacidade da forma.
        let a = 1.0 - (1.0 - alpha.clamp(0.0, 1.0)).powf(1.0 / n);
        let with_a = |c: [u8; 4]| [c[0], c[1], c[2], (c[3] as f32 * a).round() as u8];
        let (ww, hh) = (r - l, b - t);
        fill(pm, [l, t, ww, hh], rad, with_a(mix_rgba(body, accent, kb)));
        // Barra de título com os três botões, sumindo conforme vira bloco.
        let fade = 1.0 - kb;
        if fade > 0.02 && hh > 8.0 * s {
            let th = (hh * 0.16).min(16.0 * s);
            let bar_c = mix_rgba(body, bar, fade);
            if let Some(p) = rounded_rect(l, t, ww, th + rad, rad) {
                pm.fill_path(&p, &paint(with_a(mix_rgba(mix_rgba(body, accent, kb), bar_c, fade))), tiny_skia::FillRule::Winding, tf, None);
            }
            fill(pm, [l, t + th, ww, rad.min(hh - th)], 0.0, with_a(mix_rgba(body, accent, kb)));
            let dot = (th * 0.38).min(4.0 * s);
            for (j, c) in [[255u8, 95, 87, 255], [255, 189, 46, 255], [40, 201, 64, 255]].into_iter().enumerate() {
                let cxp = l + th * 0.6 + j as f32 * dot * 2.8;
                if cxp + dot < r
                    && let Some(cp) = PathBuilder::from_circle(cxp, t + th / 2.0, dot)
                {
                    let c = [c[0], c[1], c[2], (255.0 * a * fade).round() as u8];
                    pm.fill_path(&cp, &paint(c), tiny_skia::FillRule::Winding, tf, None);
                }
            }
        }
    }
}

/// Tema escuro na barra de título e fundo Mica (Windows 11), conforme o tema do sistema.
fn apply_theme(hwnd: HWND) {
    unsafe {
        let dark = BOOL::from(!crate::light_theme());
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const c_void, 4);
        let mica = DWMSBT_MAINWINDOW;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &mica as *const _ as *const c_void, 4);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const c_void, 4);
        let all = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &all);
    }
}

/// Abre a janela de Configurações; se já está aberta, traz para a frente.
pub fn open() {
    unsafe {
        let open = hwnd();
        if !open.is_invalid() {
            if IsIconic(open).as_bool() {
                let _ = ShowWindow(open, SW_RESTORE);
            }
            let _ = SetForegroundWindow(open);
            return;
        }
        let Ok(module) = GetModuleHandleW(None) else { return };
        let hinst: HINSTANCE = module.into();
        let class = w!("LuminaSettings");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            // Ícone do app (recurso 1, embutido pelo build.rs).
            hIcon: LoadIconW(Some(hinst), windows::core::PCWSTR(1 as *const u16)).unwrap_or_default(),
            ..Default::default()
        };
        // Falha a partir da segunda vez (classe já existe): tudo bem.
        RegisterClassW(&wc);

        // No monitor do mouse (onde está o dock), centrada na área de trabalho.
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut mi);
        let (mut dpi, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dy);
        let s = dpi as f32 / 96.0;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: (WIDTH * s).round() as i32, bottom: (HEIGHT * s).round() as i32 };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let work = mi.rcWork;
        let (x, y) = ((work.left + work.right - ww) / 2, (work.top + work.bottom - wh) / 2);
        let title = HSTRING::from(tr("Configurações do Lumina"));
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), class, &title, style, x, y, ww, wh, None, None, Some(hinst), None)
        else {
            return;
        };
        let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
        let Ok(text) = Text::new(scale) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        apply_theme(hwnd);
        let mut win = Win {
            hwnd,
            scale,
            text,
            buf: None,
            page: 0,
            zones: Vec::new(),
            hot: None,
            pressed: None,
            drag: None,
            focus: None,
            tracking: false,
            curve: None,
            born: Instant::now(),
            timer: false,
            scroll: 0.0,
            max_scroll: 0.0,
        };
        win.redraw();
        WIN.with(|w| *w.borrow_mut() = Some(win));
        HWND_OPEN.store(hwnd.0 as isize, Ordering::Relaxed);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                with_win(|w| {
                    if let Some(b) = &w.buf {
                        let _ = BitBlt(hdc, 0, 0, b.w, b.h, Some(b.memdc), 0, 0, SRCCOPY);
                    }
                });
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEWHEEL => {
                let steps = ((wp.0 >> 16) as u16 as i16) as f32 / WHEEL_DELTA as f32;
                with_win(|w| {
                    let next = (w.scroll - steps * 60.0 * w.scale).clamp(0.0, w.max_scroll);
                    if next != w.scroll {
                        w.scroll = next;
                        w.redraw();
                    }
                });
                LRESULT(0)
            }
            WM_TIMER if wp.0 == PREVIEW_TIMER => {
                with_win(|w| w.redraw());
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if let Some((i, top, bot)) = with_win(|w| w.curve).flatten() {
                    set_point(i, (bot - mouse_y(lp)) / (bot - top).max(1.0), false);
                    with_win(|w| w.redraw());
                    return LRESULT(0);
                }
                let (x, slide_to) = (lp, with_win(|w| w.drag_value(w.hit(lp).0)).flatten());
                if let Some((o, v)) = slide_to {
                    slide(o, v, false);
                }
                with_win(|w| {
                    if !w.tracking {
                        w.tracking = true;
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    let hot = w.hit(x).1;
                    if hot != w.hot || slide_to.is_some() {
                        w.hot = hot;
                        w.redraw();
                    }
                });
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with_win(|w| {
                    w.tracking = false;
                    if w.hot.take().is_some() {
                        w.redraw();
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let slide_to = with_win(|w| {
                    w.focus = None;
                    let (x, i) = w.hit(lp);
                    SetCapture(hwnd);
                    match i.map(|i| (i, w.zones[i].act)) {
                        Some((_, Act::Slider(o, l, r))) => {
                            w.drag = Some((o, l, r));
                            w.drag_value(x)
                        }
                        Some((_, Act::AnimPoint(i, top, bot))) => {
                            w.curve = Some((i, top, bot));
                            set_point(i, (bot - mouse_y(lp)) / (bot - top).max(1.0), false);
                            None
                        }
                        Some((i, _)) => {
                            w.pressed = Some(i);
                            None
                        }
                        None => None,
                    }
                })
                .flatten();
                if let Some((o, v)) = slide_to {
                    slide(o, v, false);
                }
                with_win(|w| w.redraw());
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                let done = with_win(|w| {
                    if w.curve.take().is_some() {
                        animprof::set(animprof::get(), true);
                        return None;
                    }
                    if let Some((o, _, _)) = w.drag.take() {
                        return Some((Act::Slider(o, 0.0, 0.0), true));
                    }
                    let i = w.pressed.take()?;
                    (w.hit(lp).1 == Some(i)).then(|| (w.zones[i].act, false))
                })
                .flatten();
                match done {
                    // Fim do arrasto: recarrega os ícones no tamanho novo.
                    Some((Act::Slider(o, ..), true)) => slide(o, value(o), true),
                    Some((act, _)) => run(act),
                    None => {}
                }
                with_win(|w| w.redraw());
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let act = match with_win(|w| w.key(wp.0 as u16)).flatten() {
                    Some((Act::Slider(o, ..), v)) => {
                        slide(o, v, true);
                        None
                    }
                    Some((Act::AnimPoint(i, ..), v)) => {
                        set_point(i, v, true);
                        None
                    }
                    Some((act, _)) => {
                        run(act);
                        Some(act)
                    }
                    None => return LRESULT(0),
                };
                with_win(|w| {
                    w.redraw();
                    // A lista pode ter mudado (módulo subiu/desceu): o foco segue a mesma ação.
                    if let Some(i) = act.and_then(|a| w.zones.iter().position(|z| z.act == a))
                        && w.focus != Some(i)
                    {
                        w.focus = Some(i);
                        w.redraw();
                    }
                });
                LRESULT(0)
            }
            WM_SAMPLES => {
                refresh();
                LRESULT(0)
            }
            WM_DPICHANGED => {
                // Outro monitor (ou escala mudou): fontes na escala nova e o tamanho sugerido.
                let scale = (wp.0 & 0xffff) as f32 / 96.0;
                if let Ok(text) = Text::new(scale) {
                    with_win(|w| {
                        w.scale = scale;
                        w.text = text;
                    });
                }
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                with_win(|w| w.redraw());
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                // Pode ser a troca de tema claro/escuro.
                apply_theme(hwnd);
                with_win(|w| w.redraw());
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_DESTROY => {
                let _ = KillTimer(Some(hwnd), PREVIEW_TIMER);
                HWND_OPEN.store(0, Ordering::Relaxed);
                STUDIO.lock().unwrap_or_else(|e| e.into_inner()).take();
                edit().draft = None;
                let old = WIN.with(|w| w.try_borrow_mut().ok().and_then(|mut g| g.take()));
                drop(old);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Painel pequeno, no cursor, para dar nome ao ajuste atual e guardar como predefinição.
fn preset_name_panel(glass: bool) {
    use crate::panel::{Event, PanelContent, Widget};
    const FIELD: u32 = 1;
    const SAVE: u32 = 2;
    struct Name(String, bool);
    impl Name {
        fn save(&self) {
            if self.0.trim().is_empty() {
                return;
            }
            if self.1 {
                glassprof::save_preset(&self.0, glassprof::get());
            } else {
                animprof::save_preset(&self.0, animprof::get());
            }
            crate::panel::close();
            refresh();
        }
    }
    impl PanelContent for Name {
        fn width(&self) -> f32 {
            280.0
        }
        fn build(&mut self) -> Vec<Widget> {
            vec![
                Widget::Heading { text: "Nome da predefinição".into(), buttons: Vec::new() },
                Widget::Field { id: FIELD, placeholder: "Ex.: Mola suave".into(), password: false },
                Widget::Button { id: SAVE, text: "Salvar".into(), primary: true },
            ]
        }
        fn event(&mut self, ev: Event) -> bool {
            match ev {
                Event::Text(FIELD, t) => self.0 = t.to_string(),
                Event::Submit(FIELD, t) => {
                    self.0 = t.to_string();
                    self.save();
                }
                Event::Click(SAVE) => self.save(),
                _ => {}
            }
            false
        }
    }
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let item = RECT { left: pt.x - 10, top: pt.y - 10, right: pt.x + 10, bottom: pt.y + 10 };
    crate::panel::toggle("preset_name", item, || Box::new(Name(String::new(), glass)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Abre a janela de verdade na página Aparência, confere os seis temas e guarda a imagem
    /// dela em `target/config_LxA.bgra`.
    #[test]
    #[ignore]
    fn pagina_dos_temas() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        open();
        assert!(!hwnd().is_invalid());
        let t = Instant::now();
        run(Act::Page(LOOK_PAGE));
        with_win(|w| w.redraw());
        println!("abrir a página: {:.0} ms", t.elapsed().as_secs_f32() * 1000.0);
        // As amostras avisam por mensagem quando ficam prontas.
        let mut msg = MSG::default();
        while t.elapsed().as_secs() < 10 && skin_samples(SKIN_SIDE as i32, crate::light_theme()).iter().any(|(_, i)| i.is_none()) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        println!("amostras prontas em {:.0} ms", t.elapsed().as_secs_f32() * 1000.0);
        std::thread::sleep(std::time::Duration::from_millis(30));
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        with_win(|w| {
            let skins: Vec<_> = w.zones.iter().filter_map(|z| if let Act::Skin(s) = z.act { Some(s) } else { None }).collect();
            assert_eq!(skins, crate::skin::Skin::ALL);
            let b = w.buf.as_ref().unwrap();
            let px = unsafe { std::slice::from_raw_parts(b.bits, (b.w * b.h * 4) as usize) };
            std::fs::write(format!("target/config_{}x{}.bgra", b.w, b.h), px).unwrap();
            // O fim da página: a escolha do fundo.
            w.scroll = 620.0;
            w.redraw();
            let b = w.buf.as_ref().unwrap();
            let px = unsafe { std::slice::from_raw_parts(b.bits, (b.w * b.h * 4) as usize) };
            std::fs::write("target/config_fundo.bgra", px).unwrap();
            let backs = w.zones.iter().filter(|z| matches!(z.act, Act::Back(_))).count();
            assert_eq!(backs, config::Back::ALL.len() - 1);
        });
        // Aba Ícones (todos e um app só) e Animações.
        for (name, page, app) in [("icones", ICON_PAGE, None), ("icones_app", ICON_PAGE, Some("notepad.exe")), ("animacoes", ANIM_PAGE, None), ("geral", BAR_PAGE + 1, None)] {
            run(Act::Page(page));
            edit().target = app.unwrap_or(style::ALL).to_string();
            edit().draft = app.map(|_| style::Recipe { glyph: Some(0xE82D), ..style::PRESETS[1].1.clone() });
            with_win(|w| w.redraw());
            let t = Instant::now();
            while t.elapsed().as_secs() < 5 && page == ICON_PAGE && !STUDIO.lock().unwrap().as_ref().is_some_and(|(_, l)| l.iter().all(|i| i.is_some())) {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            for (part, scroll) in [("", 0.0), ("_fim", 9999.0)] {
                with_win(|w| {
                    w.scroll = scroll;
                    let t = Instant::now();
                    w.redraw();
                    println!("{name}{part}: {:.1} ms", t.elapsed().as_secs_f32() * 1000.0);
                    w.scroll = w.scroll.min(w.max_scroll);
                    w.redraw();
                    let b = w.buf.as_ref().unwrap();
                    let px = unsafe { std::slice::from_raw_parts(b.bits, (b.w * b.h * 4) as usize) };
                    std::fs::write(format!("target/config_{name}{part}.bgra"), px).unwrap();
                });
            }
        }
        // A prioridade liga e desliga pela janela.
        assert!(with_win(|w| w.zones.iter().any(|z| z.act == Act::Toggle(Opt::DockFirst))).unwrap());
        let level = || unsafe { windows::Win32::System::Threading::GetThreadPriority(windows::Win32::System::Threading::GetCurrentThread()) };
        for _ in 0..2 {
            run(Act::Toggle(Opt::DockFirst));
            assert_eq!(level(), if config::dock_first() { 2 } else { 1 });
        }
        unsafe {
            let _ = DestroyWindow(hwnd());
        }
    }
}
