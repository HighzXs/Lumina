//! Topbar: barra fina no topo de cada monitor, estilo barra de menus do macOS.
//! Mesmo padrão do dock: janela de vidro atrás + janela em camadas por cima. A tinta, a
//! linha de baixo, o realce e os ícones da bandeja saem do tiny-skia; texto e glifos de
//! status são desenhados com DirectWrite (Direct2D ligado ao memdc da DIB).

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::time::{Duration, Instant};

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Transform};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory,
    ID2D1DCRenderTarget, ID2D1Factory,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteFontCollection, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::Shell::{
    ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABN_FULLSCREENAPP, ABN_POSCHANGED,
    APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, w};
use windows_numerics::Vector2;

use crate::config::{self, Module};
use crate::glass;
use crate::panel::{self, PanelContent};
use crate::stall;
use crate::status::{self, Audio};
use crate::usage::Provider;

/// Botão usado num clique de ícone da bandeja.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayButton {
    Left,
    Right,
    Double,
}

/// Ícone da bandeja (já em tons de cinza e no tamanho certo, ~16 px × escala).
#[derive(Clone)]
pub struct TrayEntry {
    pub icon: Pixmap,
    pub tip: String,
    /// Chave no banco (`exe#uid`).
    pub key: String,
    /// Preferência do usuário: na barra (`true`) ou dentro da bandeja.
    pub shown: bool,
    /// Na barra de fato: `shown` menos os recolhidos por falta de espaço (refeito em `relayout`).
    pub visible: bool,
}

/// Callback de clique na bandeja: índice do ícone, botão e ponto (tela) onde menus devem abrir.
pub type TrayClick = fn(index: usize, button: TrayButton, anchor: POINT);

const WM_APPBAR: u32 = WM_APP + 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_CLOCK: usize = 1;
/// Releitura da cor do app maximizado: logo depois de um evento de janela e, enquanto
/// pintada, de tempos em tempos (o app pode mudar de cor sem mexer na janela).
const TIMER_TINT: usize = 3;
/// Relê CPU/RAM (esquerda) e avisa a Central de Controle aberta.
const TIMER_STATS: usize = 4;
/// Releitura depois de eventos de janela: no máximo uma a cada TINT_THROTTLE_MS
/// (não é reiniciada a cada evento, senão uma rajada adiaria a cor até acabar).
const TIMER_TINT_EVENT: usize = 5;
const TINT_THROTTLE_MS: u32 = 50;
/// Monitores mudaram (conectar, resolução, escala): recria as barras depois de um respiro.
const TIMER_REBUILD: usize = 6;
const REBUILD_MS: u32 = 300;
const STATS_MS: u32 = 2000;
/// Relê o uso do Claude e do Codex (só com o módulo ligado).
const TIMER_USAGE: usize = 7;
/// Relê o layout de teclado do app em foco: o Win+Espaço e o Alt+Shift não avisam ninguém.
const TIMER_KEYBOARD: usize = 8;
const KEYBOARD_MS: u32 = 400;
/// Confere a tela cheia e a reserva do topo (ver `follow_fullscreen` e `keep_reserved`). Continua no
/// modo jogo, mais devagar: é lá que a barra não pode aparecer.
const TIMER_SCREEN: usize = 11;
const SCREEN_MS: u32 = 400;
const SCREEN_PAUSED_MS: u32 = 1000;
/// Aviso do Claude: animação do bloco crescendo/encolhendo (um quadro por tique).
const TIMER_ATTN: usize = 9;
const ATTN_MS: f32 = 320.0;
/// Texto do aviso e cor do Claude (laranja da marca).
const ATTN_TEXT: &str = "Preciso da sua atenção";
/// Texto quando a sessão só terminou o trabalho (sem som).
const ATTN_DONE_TEXT: &str = "Terminei";
const CLAUDE_ORANGE: [u8; 3] = [217, 119, 87];
const CODEX_GREEN: [u8; 3] = [16, 143, 112];
const ASKERS: [(Module, Provider); 2] = [(Module::Claude, Provider::Claude), (Module::Codex, Provider::Codex)];
/// Mini player da música: vigia do hover (abrir depois de MUSIC_HOVER_MS em cima do bloco,
/// fechar MUSIC_AWAY_MS depois de sair do bloco e do player) e do progresso.
const TIMER_MUSIC: usize = 10;
const MUSIC_TICK_MS: u32 = 50;
const MUSIC_HOVER_MS: u128 = 150;
const MUSIC_AWAY_MS: u128 = 280;
/// Largura (px) de cada fatia do brilho do wallpaper.
const LUMA_BUCKET: usize = 16;
pub(crate) const GLYPH_CPU: u16 = 0xE950;
const GLYPH_RAM: u16 = 0xE964;
const TINT_DEBOUNCE_MS: u32 = 120;
const TINT_REFRESH_MS: u32 = 1500;
/// Segunda leitura antes de gravar a cor de um app novo no banco.
const TINT_CONFIRM_MS: u32 = 400;
/// Wallpaper sob a barra: relido a cada evento durante WALL_SETTLE depois de a área ficar
/// livre; depois, no máximo a cada WALL_REFRESH.
const WALL_SETTLE: Duration = Duration::from_millis(1000);
const WALL_REFRESH: Duration = Duration::from_secs(5);

/// Altura da barra, espaço interno de cada item e largura de um glifo (px antes da escala).
const HEIGHT: f32 = 24.0;
const PAD: f32 = 6.0;
const GLYPH_W: f32 = 16.0;
const TRAY_PAD: f32 = 4.0;

thread_local! {
    /// Uma barra por monitor; a primeira é a do monitor principal.
    static BARS: RefCell<Vec<Bar>> = const { RefCell::new(Vec::new()) };
    /// Janela da barra principal: nunca muda (destino de mensagens de outros módulos).
    static MAIN: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    /// Som e CPU/RAM são um só para todas as barras.
    static AUDIO: RefCell<Option<Audio>> = const { RefCell::new(None) };
    static USAGE: RefCell<Option<status::Usage>> = const { RefCell::new(None) };
    static TRAY_CLICK: Cell<Option<TrayClick>> = const { Cell::new(None) };
    /// Barra cuja seta abriu a bandeja: cada barra recolhe ícones conforme a própria largura.
    static TRAY_BAR: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    /// Ganchos de eventos de janela da barra (tirados em `destroy`).
    static HOOKS: RefCell<Vec<HWINEVENTHOOK>> = const { RefCell::new(Vec::new()) };
    /// Parada pelo modo jogo.
    static PAUSED: Cell<bool> = const { Cell::new(false) };
    /// Sigla do layout de teclado atual ("PT", "EN"; vazia com um layout só), igual em
    /// todas as barras, e o (layout, nº de layouts) de que ela saiu.
    static KEYBOARD: RefCell<String> = const { RefCell::new(String::new()) };
    static KEYBOARD_SEEN: Cell<(isize, usize)> = const { Cell::new((0, 0)) };
    /// Bateria mostrada no módulo de energia (None: sem bateria), igual em todas as barras.
    static BATTERY: Cell<Option<status::Battery>> = const { Cell::new(None) };
    static MUSIC: RefCell<Option<MusicView>> = const { RefCell::new(None) };
    /// Aviso do Claude e do Codex (índice do provedor): pedido (alguma sessão espera) e progresso
    /// da animação 0..1 (com o instante do último tique).
    static ATTN_ON: Cell<[bool; 2]> = const { Cell::new([false; 2]) };
    static ATTN_T: Cell<[f32; 2]> = const { Cell::new([0.0; 2]) };
    /// O pedido é de precisar do usuário (pergunta ou permissão), não só "terminei".
    static ATTN_NEED: Cell<[bool; 2]> = const { Cell::new([false; 2]) };
    static ATTN_LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Mini player: desde quando o mouse está no bloco, se já abriu por este hover (só abre de
    /// novo depois de o mouse sair), desde quando o mouse está fora dos dois, e tiques.
    static MUSIC_HOVER: Cell<Option<Instant>> = const { Cell::new(None) };
    static MUSIC_SHOWN: Cell<bool> = const { Cell::new(false) };
    static MUSIC_AWAY: Cell<Option<Instant>> = const { Cell::new(None) };
    static MUSIC_TICKS: Cell<u32> = const { Cell::new(0) };
    /// Texto da música já cortado com "…" para caber: (texto inteiro, largura máx.) -> cortado.
    static MUSIC_FIT: RefCell<Option<(String, u32, String)>> = const { RefCell::new(None) };
}

/// A barra existe (foi criada e não foi desligada nas Configurações).
fn active() -> bool {
    !MAIN.get().is_invalid()
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Tray(usize),
    /// Seta que abre a bandeja (ícones ocultos e a escolha de quem fica na barra).
    Overflow,
    Clock,
    /// Central de Controle (último à direita): rede, Bluetooth, som, energia, mídia.
    Control,
    /// CPU e RAM à esquerda; o clique abre o Gerenciador de Tarefas.
    Stats,
    /// Uso do Claude ou do Codex (% da sessão de 5 h); o clique abre o painel de uso.
    Usage(crate::usage::Provider),
    /// Mostrar a área de trabalho (como o canto da barra de tarefas do Windows): o clique
    /// faz o Win+D, e o segundo clique traz as janelas de volta.
    Desktop,
    /// Idioma de entrada (layout de teclado): o clique abre a lista para trocar e a roda passa
    /// para o próximo.
    Keyboard,
    /// Bateria (glifo e %) ou só o botão de energia; o clique abre o menu de energia.
    Power,
    /// Música tocando: capa + "título · artista"; o clique pausa/toca, a roda troca de faixa.
    Music,
}

/// Glifo de nota musical, no lugar da capa quando o app não manda uma.
const GLYPH_MUSIC: u16 = 0xEC4F;
/// Largura máxima do texto da música (px antes da escala) e lado da capa.
const MUSIC_TEXT_W: f32 = 190.0;
const MUSIC_COVER: f32 = 16.0;

/// O que o módulo de música mostra (igual em todas as barras).
struct MusicView {
    title: String,
    artist: String,
    playing: bool,
    /// Capa em RGBA (o pixmap da barra é RGBA; a de `media` vem em BGRA), já reduzida.
    cover: Option<Pixmap>,
    /// Cores do degradê de fundo (RGB), tiradas da capa.
    colors: Option<[[u8; 3]; 2]>,
}

/// Glifo do botão de energia (PowerButton), no lugar da bateria quando não há uma.
const GLYPH_POWER: u16 = 0xE7E8;

/// Glifo do botão da área de trabalho (TVMonitor; existe na Fluent Icons e na MDL2 Assets).
const GLYPH_DESKTOP: u16 = 0xE7F4;

/// Item desenhado: faixa horizontal [l, r) e textos (layout, x, opacidade).
struct Item {
    kind: Kind,
    l: f32,
    r: f32,
    text: Vec<(IDWriteTextLayout, f32, f32)>,
}

/// Direct2D em software desenha direto na DIB, por cima do que já está nela, sem dispositivo
/// de GPU (96 dpi: 1 DIP = 1 px; a escala vai nos tamanhos). Um render target e uma fábrica
/// DirectWrite para todas as barras (mesma thread; BindDC troca a DIB a cada desenho): cada
/// render target em software custa ~2 MB.
pub(crate) fn shared_d2d() -> windows::core::Result<(ID2D1DCRenderTarget, IDWriteFactory)> {
    D2D.with_borrow_mut(|slot| {
        if let Some(pair) = slot {
            return Ok(pair.clone());
        }
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let target = factory.CreateDCRenderTarget(&props)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(slot.insert((target, dwrite)).clone())
        }
    })
}

thread_local! {
    static D2D: RefCell<Option<(ID2D1DCRenderTarget, IDWriteFactory)>> = const { RefCell::new(None) };
}

/// Descarta o render target compartilhado; o próximo `shared_d2d` cria outro. Um alvo que
/// falhou no BindDC ou no EndDraw (ex.: D2DERR_RECREATE_TARGET) não volta sozinho: sem
/// isso, o texto de todas as barras (relógio, CPU/RAM, glifos) sumia até reabrir o dock.
/// Também solta o par na saída do dock (`teardown`), antes da limpeza das `thread_local`.
pub(crate) fn reset_shared_d2d() {
    D2D.with_borrow_mut(|slot| *slot = None);
}

/// Botão esquerdo apertado num ícone da bandeja. Passando de poucos pixels vira arrasto (`active`);
/// soltar sobre a seta dos ocultos pede ao app do ícone que feche.
#[derive(Clone, Copy)]
struct Drag {
    idx: usize,
    start: f32,
    x: f32,
    active: bool,
}

struct Bar {
    hwnd: HWND,
    /// Janela atrás que só fornece o desfoque (vidro).
    glass: HWND,
    glass_fx: Option<glass::Glass>,
    scale: f32,
    /// Monitor desta barra e o retângulo inteiro dele.
    hmon: HMONITOR,
    monitor: RECT,
    /// Posição atual na tela (dada pelo sistema como AppBar).
    rect: RECT,
    pixmap: Pixmap,
    memdc: HDC,
    dib: HBITMAP,
    bits: *mut u8,
    dwrite: IDWriteFactory,
    text_fmt: IDWriteTextFormat,
    icon_fmt: IDWriteTextFormat,
    /// Ícones da bandeja (os ocultos ficam na lista, mas fora da barra).
    tray: Vec<TrayEntry>,
    items: Vec<Item>,
    hot: Option<Kind>,
    /// Ícone da bandeja sendo arrastado para a lixeira (a seta dos ocultos vira lixeira).
    drag: Option<Drag>,
    tracking: bool,
    /// App em tela cheia: a barra sai da frente.
    fullscreen: bool,
    /// O sistema avisou de um app em tela cheia neste monitor. Ele pode continuar aberto atrás de
    /// outra janela, e aí a barra volta (ver `follow_fullscreen`).
    fs_app: bool,
    /// A janela que cobre este monitor, vista por nós (o sistema nem sempre avisa).
    fs_win: HWND,
    /// Quando pedir de novo a reserva do topo, se o Explorer a perdeu.
    reserve: Retry,
    clock: String,
    /// Cor do app maximizado logo abaixo (RGB); None = vidro normal.
    app_color: Option<[u8; 3]>,
    /// Brilho do wallpaper sob a barra, por fatia de LUMA_BUCKET px (vazio = não lido).
    wall: Vec<f32>,
    /// Primeira leitura de um app ainda sem cor no banco: (app, cor), esperando confirmação.
    tint_pending: Option<(String, [u8; 3])>,
    /// Desde quando a área sob a barra está livre (None = coberta ou ainda não vista) e a
    /// última leitura do wallpaper.
    wall_since: Option<Instant>,
    wall_read: Option<Instant>,
    /// Cor do app que acabou de ser lida: (app, cor).
    tint_got: Option<(Option<String>, Option<[u8; 3]>)>,
    /// Releitura da cor já agendada (TIMER_TINT_EVENT).
    tint_queued: bool,
    cpu: Option<u8>,
    ram: Option<u8>,
}

impl Bar {
    /// `glass_fx`: o vidro de uma barra anterior da mesma janela (só um por janela).
    unsafe fn new(
        hwnd: HWND,
        glass_hwnd: HWND,
        hmon: HMONITOR,
        monitor: RECT,
        glass_fx: Option<glass::Glass>,
    ) -> windows::core::Result<Self> {
        unsafe {
            let scale = monitor_scale(hmon);
            let w = monitor.right - monitor.left;
            let h = (HEIGHT * scale).round() as i32;

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let memdc = CreateCompatibleDC(None);
            SelectObject(memdc, HGDIOBJ(dib.0));

            let (_, dwrite) = shared_d2d()?;
            let mut fonts: Option<IDWriteFontCollection> = None;
            dwrite.GetSystemFontCollection(&mut fonts, false)?;
            let has = |name: PCWSTR| {
                let (mut i, mut exists) = (0u32, BOOL(0));
                fonts.as_ref().is_some_and(|f| f.FindFamilyName(name, &mut i, &mut exists).is_ok() && exists.as_bool())
            };
            let family = if has(w!("Segoe UI Variable Text")) { w!("Segoe UI Variable Text") } else { w!("Segoe UI") };
            // Windows 10 não tem a Segoe Fluent Icons; a MDL2 Assets usa os mesmos códigos.
            let icons = if has(w!("Segoe Fluent Icons")) { w!("Segoe Fluent Icons") } else { w!("Segoe MDL2 Assets") };
            let locale = HSTRING::from(crate::i18n::text_locale());
            let locale_ptr = PCWSTR::from_raw(locale.as_ptr());
            let format = |family: PCWSTR, size: f32| -> windows::core::Result<IDWriteTextFormat> {
                let f = dwrite.CreateTextFormat(
                    family,
                    None::<&IDWriteFontCollection>,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size * scale,
                    locale_ptr,
                )?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(f)
            };
            let text_fmt = format(family, 12.0)?;
            let icon_fmt = format(icons, 14.0)?;
            icon_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;

            let glass_fx = glass_fx.or_else(|| glass::Glass::new(glass_hwnd, 0.0).ok());
            if let Some(fx) = &glass_fx {
                fx.resize(w as f32, h as f32);
                // Sem desfoque: a barra é transparente na área de trabalho e sólida
                // (cor do app) sobre um app maximizado.
                fx.set_opacity(0.0);
                fx.set_idle();
            }

            Ok(Self {
                hwnd,
                glass: glass_hwnd,
                glass_fx,
                scale,
                hmon,
                monitor,
                rect: RECT { left: monitor.left, top: monitor.top, right: monitor.right, bottom: monitor.top + h },
                pixmap: Pixmap::new(w as u32, h as u32).expect("pixmap"),
                memdc,
                dib,
                bits: bits as *mut u8,
                dwrite,
                text_fmt,
                icon_fmt,
                tray: Vec::new(),
                items: Vec::new(),
                hot: None,
                drag: None,
                tracking: false,
                fullscreen: false,
                fs_app: false,
                fs_win: HWND::default(),
                reserve: Retry::default(),
                app_color: None,
                wall: Vec::new(),
                wall_since: None,
                wall_read: None,
                tint_got: None,
                tint_pending: None,
                tint_queued: false,
                clock: String::new(),
                cpu: None,
                ram: None,
            })
        }
    }

    fn appbar_data(&self) -> APPBARDATA {
        APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: self.hwnd,
            uCallbackMessage: WM_APPBAR,
            uEdge: ABE_TOP,
            ..Default::default()
        }
    }

    /// Pede a borda de cima ao sistema e põe as duas janelas lá.
    /// Acha o app maximizado embaixo e pega a cor dele: do banco (colordb) se já houver;
    /// senão lê da tela e grava quando duas leituras seguidas concordam.
    fn update_tint(&mut self) {
        if PAUSED.get() {
            return;
        }
        let mut next = 0;
        stall::step("cor da barra: janelas");
        let hidden = panel::any_open() || self.fullscreen;
        let below = if hidden { crate::tint::Below::Window } else { crate::tint::below(self.rect) };
        let color = if hidden {
            // Painel aberto cobre a faixa lida: mantém a cor e tenta de novo depois.
            next = TINT_REFRESH_MS;
            self.app_color
        } else if let crate::tint::Below::Maximized(win) = below {
            self.wall_since = None;
            stall::step("cor da barra: app e banco de cores");
            let key = crate::tint::app_key(win);
            if let Some(c) = key.as_deref().and_then(crate::colordb::get) {
                self.tint_pending = None;
                Some(c)
            } else if self.tint_got.as_ref().is_none_or(|(k, _)| *k != key) {
                // Lê fora daqui; a resposta volta por `WM_TINT` e até lá fica a cor atual.
                let bar = self.rect;
                crate::tint::ask(self.hwnd, move || crate::tint::Got::App(key, crate::tint::read(bar)));
                self.app_color
            } else {
                let c = self.tint_got.take().and_then(|(_, c)| c);
                stall::step("cor da barra: gravar a cor");
                match (key, c) {
                    (Some(k), Some(c)) => {
                        if self.tint_pending.as_ref().is_some_and(|(pk, pc)| *pk == k && *pc == c) {
                            crate::colordb::set(&k, c);
                            self.tint_pending = None;
                        } else {
                            self.tint_pending = Some((k, c));
                            next = TINT_CONFIRM_MS;
                        }
                    }
                    // Sem chave (UWP): sem banco, relê de tempos em tempos.
                    (None, Some(_)) => next = TINT_REFRESH_MS,
                    _ => self.tint_pending = None,
                }
                c
            }
        } else {
            self.tint_pending = None;
            // Área de trabalho livre embaixo: relê o brilho do wallpaper (com janela solta
            // encostada, mantém a última leitura). Ler a tela custa ~6 ms: a cada evento só
            // logo depois de a área ficar livre (pega o fim das animações); depois, no máximo
            // a cada WALL_REFRESH (arrastar uma janela gera eventos sem parar).
            if matches!(below, crate::tint::Below::Desktop) {
                let now = Instant::now();
                let settling = now - *self.wall_since.get_or_insert(now) < WALL_SETTLE;
                if settling || self.wall_read.is_none_or(|t| now - t >= WALL_REFRESH) {
                    self.wall_read = Some(now);
                    if settling {
                        next = TINT_CONFIRM_MS;
                    }
                    let bar = self.rect;
                    crate::tint::ask(self.hwnd, move || crate::tint::Got::Wall(crate::tint::wallpaper_luma(bar, LUMA_BUCKET)));
                }
            } else {
                self.wall_since = None;
            }
            None
        };
        unsafe {
            if next > 0 {
                SetTimer(Some(self.hwnd), TIMER_TINT, next, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_TINT);
            }
        }
        if color != self.app_color {
            stall::step("cor da barra: desenho");
            self.app_color = color;
            self.redraw();
        }
    }

    /// Chegou uma leitura da tela pedida em [`Self::update_tint`].
    fn tint_arrived(&mut self) {
        for got in crate::tint::take(self.hwnd) {
            match got {
                crate::tint::Got::App(key, color) => {
                    self.tint_got = Some((key, color));
                    self.update_tint();
                    // Trocou de app enquanto lia: esta cor não serve mais.
                    self.tint_got = None;
                }
                crate::tint::Got::Wall(Some(l)) if l != self.wall => {
                    self.wall = l;
                    if self.app_color.is_none() {
                        self.redraw();
                    }
                }
                crate::tint::Got::Wall(_) => {}
            }
        }
    }

    fn place(&mut self) {
        let (w, h) = (self.pixmap.width() as i32, self.pixmap.height() as i32);
        let mut abd = self.appbar_data();
        let m = self.monitor;
        abd.rc = RECT { left: m.left, top: m.top, right: m.left + w, bottom: m.top + h };
        crate::taskbar::direct(|| unsafe {
            SHAppBarMessage(ABM_QUERYPOS, &mut abd);
            abd.rc.bottom = abd.rc.top + h;
            SHAppBarMessage(ABM_SETPOS, &mut abd);
        });
        self.rect = RECT { left: abd.rc.left, top: abd.rc.top, right: abd.rc.left + w, bottom: abd.rc.top + h };
        if self.fullscreen {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                self.glass,
                None,
                self.rect.left,
                self.rect.top,
                w,
                h,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
            );
        }
        if let Some(fx) = &self.glass_fx {
            fx.placed();
        }
        self.redraw();
    }

    /// Esconde a barra enquanto um app em tela cheia ocupa este monitor.
    ///
    /// Com o aviso do sistema (`fs_app`), só enquanto a janela em foco aqui cobre o monitor: um jogo
    /// atrás de um app maximizado não deixa a barra sumida. Sem o aviso, vale o que nós vemos: o
    /// Explorer ignora janelas que não têm o tamanho exato do monitor (jogo de 1920x1081).
    fn follow_fullscreen(&mut self) {
        let on = self.sees_fullscreen();
        if crate::rest::on(self.hmon) {
            self.set_fullscreen(true);
            return;
        }
        if self.fs_app {
            unsafe {
                let fg = GetForegroundWindow();
                if fg.is_invalid() || MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) != self.hmon {
                    return;
                }
                let mut r = RECT::default();
                if GetWindowRect(fg, &mut r).is_err() {
                    return;
                }
                self.set_fullscreen(crate::covers_monitor(r, self.monitor, false));
            }
        } else {
            self.set_fullscreen(on);
        }
    }

    /// Uma janela em tela cheia ocupa este monitor? Com o foco em outro monitor vale a última vista
    /// aqui, enquanto ela continuar cobrindo a tela (jogo num monitor, outro app no segundo).
    fn sees_fullscreen(&mut self) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.is_invalid() && MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) == self.hmon {
                self.fs_win = fg;
            }
        }
        if !self.fs_win.is_invalid() && !fills(self.fs_win, self.monitor) {
            self.fs_win = HWND::default();
        }
        !self.fs_win.is_invalid()
    }

    /// O Explorer às vezes esquece a posição da barra (visto no segundo monitor): a área de trabalho
    /// volta a ocupar a tela toda e a barra cobre o topo dos apps maximizados. Pede a reserva de novo.
    fn keep_reserved(&mut self) {
        if self.fullscreen {
            return;
        }
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !unsafe { GetMonitorInfoW(self.hmon, &mut mi) }.as_bool() {
            return;
        }
        let lost = mi.rcWork.top < self.rect.bottom;
        if !lost && self.reserve.tries > 0 {
            crate::log::line(&format!("barra: reserva do topo de volta no monitor em x={}", self.monitor.left));
        }
        if self.reserve.due(lost, Instant::now()) {
            if self.reserve.tries == 1 {
                crate::log::line(&format!("barra: reserva do topo perdida no monitor em x={}; pedindo de novo", self.monitor.left));
            }
            // Sem efeito se o Explorer ainda conhece a barra e só perdeu a posição.
            let mut abd = self.appbar_data();
            unsafe { SHAppBarMessage(ABM_NEW, &mut abd) };
            self.place();
        }
    }

    fn set_fullscreen(&mut self, on: bool) {
        if on == self.fullscreen {
            return;
        }
        self.fullscreen = on;
        unsafe {
            if on {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let _ = ShowWindow(self.glass, SW_HIDE);
            } else {
                self.place();
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }

    fn set_clock(&mut self, text: &str) {
        if text != self.clock {
            self.clock = text.to_string();
            self.relayout();
            self.redraw();
        }
    }

    fn set_stats(&mut self, cpu: Option<u8>, ram: Option<u8>) {
        if (cpu, ram) != (self.cpu, self.ram) {
            self.cpu = cpu;
            self.ram = ram;
            self.relayout();
            self.redraw();
        }
    }

    fn text_layout(&self, text: &[u16], fmt: &IDWriteTextFormat, w: f32) -> Option<IDWriteTextLayout> {
        let h = self.pixmap.height() as f32 - 1.0;
        unsafe { self.dwrite.CreateTextLayout(text, fmt, w, h).ok() }
    }

    /// Item de glifos (sobrepostos) com a borda esquerda em `x`; devolve a nova borda direita.
    fn glyph_item(&self, items: &mut Vec<Item>, x: f32, kind: Kind, glyphs: &[(u16, f32)]) -> f32 {
        let (pad, w) = (PAD * self.scale, GLYPH_W * self.scale);
        let text = glyphs
            .iter()
            .filter_map(|&(g, alpha)| self.text_layout(&[g], &self.icon_fmt, w).map(|t| (t, x + pad, alpha)))
            .collect();
        let r = x + w + 2.0 * pad;
        items.push(Item { kind, l: x, r, text });
        r
    }

    /// Largura do texto de um layout.
    fn text_width(t: &IDWriteTextLayout) -> f32 {
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = unsafe { t.GetMetrics(&mut m) };
        m.width.ceil()
    }

    /// `text` cortado com "…" para caber em `max` px (guarda o último resultado).
    fn fit_text(&self, text: &str, max: f32) -> String {
        let key = max.round() as u32;
        if let Some(hit) = MUSIC_FIT.with_borrow(|c| c.as_ref().filter(|(t, k, _)| t == text && *k == key).map(|c| c.2.clone())) {
            return hit;
        }
        let width = |t: &str| {
            self.text_layout(&t.encode_utf16().collect::<Vec<_>>(), &self.text_fmt, 2000.0).map_or(0.0, |l| Self::text_width(&l))
        };
        let chars: Vec<char> = text.chars().collect();
        let out = if width(text) <= max {
            text.to_string()
        } else {
            // Busca binária do maior começo que cabe com as reticências.
            let (mut lo, mut hi) = (0usize, chars.len());
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                let t: String = chars[..mid].iter().collect::<String>().trim_end().to_string() + "…";
                if width(&t) <= max { lo = mid } else { hi = mid - 1 }
            }
            chars[..lo].iter().collect::<String>().trim_end().to_string() + "…"
        };
        MUSIC_FIT.with_borrow_mut(|c| *c = Some((text.to_string(), key, out.clone())));
        out
    }

    /// Itens de um módulo a partir de x = 0 (a posição vem depois, em `relayout`).
    /// Módulo novo: um braço aqui.
    fn module_items(&self, m: Module) -> Vec<Item> {
        let s = self.scale;
        let pad = PAD * s;
        let mut items = Vec::new();
        match m {
            // Glifo apagado + valor; o valor tem largura mínima ("00%") para o texto não pular
            // quando o número muda.
            Module::Stats => {
                let mut lx = pad;
                let mut text = Vec::new();
                let value_w = self
                    .text_layout(&"00%".encode_utf16().collect::<Vec<_>>(), &self.text_fmt, 200.0)
                    .map(|t| Self::text_width(&t))
                    .unwrap_or(30.0 * s);
                let gw = GLYPH_W * s;
                for (glyph, v) in [(GLYPH_CPU, self.cpu), (GLYPH_RAM, self.ram)] {
                    let value = v.map(|v| format!("{v}%")).unwrap_or_else(|| "–".into());
                    if let Some(t) = self.text_layout(&[glyph], &self.icon_fmt, gw) {
                        text.push((t, lx, 0.75));
                        lx += gw + 2.0 * s;
                    }
                    if let Some(t) = self.text_layout(&value.encode_utf16().collect::<Vec<_>>(), &self.text_fmt, 200.0) {
                        let w = Self::text_width(&t).max(value_w);
                        text.push((t, lx, 1.0));
                        lx += w + 8.0 * s;
                    }
                }
                items.push(Item { kind: Kind::Stats, l: 0.0, r: lx - 8.0 * s + pad, text });
            }
            Module::Clock => {
                let clock: Vec<u16> = self.clock.encode_utf16().collect();
                if let Some(t) = self.text_layout(&clock, &self.text_fmt, 1000.0) {
                    let cw = Self::text_width(&t) + 2.0 * pad;
                    items.push(Item { kind: Kind::Clock, l: 0.0, r: cw, text: vec![(t, pad, 1.0)] });
                }
            }
            // Seta dos ocultos (sempre: a engrenagem dela escolhe quem fica na barra) e depois
            // os ícones visíveis, índice 0 mais à esquerda.
            Module::Tray if !self.tray.is_empty() => {
                let mut x = self.glyph_item(&mut items, 0.0, Kind::Overflow, &[(panel::glyph::CHEVRON_DOWN, 0.8)]);
                for (i, e) in self.tray.iter().enumerate().filter(|(_, e)| e.visible) {
                    let r = x + e.icon.width() as f32 + 2.0 * TRAY_PAD * s;
                    items.push(Item { kind: Kind::Tray(i), l: x, r, text: Vec::new() });
                    x = r;
                }
            }
            Module::Tray => {}
            Module::Control => {
                self.glyph_item(&mut items, 0.0, Kind::Control, &[(crate::control::GLYPH, 1.0)]);
            }
            Module::Desktop => {
                self.glyph_item(&mut items, 0.0, Kind::Desktop, &[(GLYPH_DESKTOP, 1.0)]);
            }
            // Sigla do layout; sem item com um layout só (como a barra de tarefas do Windows).
            Module::Keyboard => {
                let label: Vec<u16> = KEYBOARD.with_borrow(|k| k.encode_utf16().collect());
                if !label.is_empty()
                    && let Some(t) = self.text_layout(&label, &self.text_fmt, 200.0)
                {
                    let w = Self::text_width(&t) + 2.0 * pad;
                    items.push(Item { kind: Kind::Keyboard, l: 0.0, r: w, text: vec![(t, pad, 1.0)] });
                }
            }
            // Glifo da bateria + "80%"; sem bateria (desktop), o botão de energia.
            Module::Power => match BATTERY.get() {
                Some(b) => {
                    let gw = GLYPH_W * s;
                    let mut text = Vec::new();
                    if let Some(t) = self.text_layout(&[status::battery_glyph(&b)], &self.icon_fmt, gw) {
                        text.push((t, pad, 1.0));
                    }
                    let mut r = pad + gw + pad;
                    let value: Vec<u16> = format!("{}%", b.percent).encode_utf16().collect();
                    if let Some(t) = self.text_layout(&value, &self.text_fmt, 200.0) {
                        let x = pad + gw + 3.0 * s;
                        r = x + Self::text_width(&t) + pad;
                        text.push((t, x, 1.0));
                    }
                    items.push(Item { kind: Kind::Power, l: 0.0, r, text });
                }
                None => {
                    self.glyph_item(&mut items, 0.0, Kind::Power, &[(GLYPH_POWER, 1.0)]);
                }
            },
            // Capa (desenhada em `redraw`) ou nota + texto cortado; nada sem música.
            Module::Music => MUSIC.with_borrow(|m| {
                let Some(m) = m else { return };
                let full = if m.artist.is_empty() { m.title.clone() } else { format!("{} · {}", m.title, m.artist) };
                let max = MUSIC_TEXT_W * s;
                let fit = self.fit_text(&full, max);
                let cw = MUSIC_COVER * s;
                let mut text = Vec::new();
                if m.cover.is_none()
                    && let Some(t) = self.text_layout(&[GLYPH_MUSIC], &self.icon_fmt, cw + 4.0 * s)
                {
                    text.push((t, pad - 2.0 * s, 0.8));
                }
                let tx = pad + cw + 6.0 * s;
                let mut r = tx + pad;
                if let Some(t) = self.text_layout(&fit.encode_utf16().collect::<Vec<_>>(), &self.text_fmt, 1000.0) {
                    r = tx + Self::text_width(&t) + pad + 2.0 * s;
                    text.push((t, tx, if m.playing { 1.0 } else { 0.55 }));
                }
                items.push(Item { kind: Kind::Music, l: 0.0, r, text });
            }),
            // Logo do provedor (desenhado em `redraw`) + % da sessão de 5 h.
            Module::Claude | Module::Codex => {
                let p = if m == Module::Claude { Provider::Claude } else { Provider::Codex };
                let gw = GLYPH_W * s;
                let mut lx = pad + gw + 2.0 * s;
                let mut text = Vec::new();
                let value = crate::usage::session_percent(p).map(|p| format!("{p}%")).unwrap_or_else(|| "–".into());
                if let Some(t) = self.text_layout(&value.encode_utf16().collect::<Vec<_>>(), &self.text_fmt, 200.0) {
                    lx += Self::text_width(&t);
                    text.push((t, gw + 2.0 * s + pad, 1.0));
                }
                // Aviso: o bloco cresce e escreve o pedido (o texto aparece no fim do crescimento).
                let k = attn_ease(p);
                let say = if ATTN_NEED.get()[p.idx()] { ATTN_TEXT } else { ATTN_DONE_TEXT };
                if k > 0.0
                    && let Some(t) = self.text_layout(&say.encode_utf16().collect::<Vec<_>>(), &self.text_fmt, 400.0)
                {
                    let tw = Self::text_width(&t) + 8.0 * s;
                    text.push((t, lx + 8.0 * s, (k * k).min(1.0)));
                    lx += tw * k;
                }
                items.push(Item { kind: Kind::Usage(p), l: 0.0, r: lx + pad, text });
            }
        }
        items
    }

    /// Monta a barra pelos módulos das Configurações: a zona esquerda empilha a partir da
    /// margem, a direita encosta na margem direita e o centro fica centralizado como grupo.
    ///
    /// Falta de espaço: como o centro desliza entre as laterais, tudo cabe enquanto
    /// margens + módulos + um `gap` entre módulos vizinhos (inclusive de zonas vizinhas)
    /// <= largura; o espaço da bandeja é o que sobra disso, esteja ela em qualquer zona.
    /// Se faltar, os ícones da bandeja vão para a seta um a um, do maior índice (ponta
    /// direita, longe da seta) para o menor; zerada a bandeja, sai o CPU/RAM se estiver na
    /// mesma zona dela; só então o centro perde módulos, como antes. As preferências
    /// (`shown`, módulos ligados) não mudam: com espaço de volta, tudo reaparece.
    fn relayout(&mut self) {
        let s = self.scale;
        let (margin, gap) = (6.0 * s, 4.0 * s);
        let width = self.pixmap.width() as f32;
        for e in &mut self.tray {
            e.visible = e.shown;
        }
        let slots: Vec<_> = config::modules().into_iter().filter(|s| s.on).collect();
        let tray_zone = slots.iter().find(|s| s.module == Module::Tray).map(|s| s.zone);
        let mut mods: Vec<(config::Zone, Module, Vec<Item>)> = slots
            .iter()
            .map(|s| (s.zone, s.module, self.module_items(s.module)))
            .filter(|m| !m.2.is_empty())
            .collect();
        let mod_w = |it: &[Item]| it.last().map_or(0.0, |i| i.r);
        let mut excess = 2.0 * margin + mods.iter().map(|m| mod_w(&m.2)).sum::<f32>()
            + gap * mods.len().saturating_sub(1) as f32
            - width;
        let mut collapsed = false;
        while excess > 0.0 {
            if let Some(e) = self.tray.iter_mut().rev().find(|e| e.visible).filter(|_| tray_zone.is_some()) {
                e.visible = false;
                excess -= e.icon.width() as f32 + 2.0 * TRAY_PAD * s;
                collapsed = true;
            } else if let Some(i) = mods.iter().position(|m| m.1 == Module::Stats && Some(m.0) == tray_zone) {
                excess -= mod_w(&mods.remove(i).2) + gap;
            } else {
                break;
            }
        }
        if collapsed && let Some(m) = mods.iter_mut().find(|m| m.1 == Module::Tray) {
            m.2 = self.module_items(Module::Tray);
        }
        // Itens de cada módulo, por zona, e a largura do grupo.
        let mut zones: [Vec<Vec<Item>>; 3] = Default::default();
        for (zone, _, items) in mods {
            zones[zone as usize].push(items);
        }
        let group_w = |mods: &[Vec<Item>]| -> f32 {
            let w: f32 = mods.iter().map(|it| it.last().map_or(0.0, |i| i.r)).sum();
            w + gap * mods.len().saturating_sub(1) as f32
        };
        let [left, mut center, right] = zones;
        let left_end = margin + group_w(&left);
        let right_start = width - margin - group_w(&right);
        // Centro: centralizado; se bate nas laterais, desliza para o lado livre e, se ainda
        // não couber, perde módulos do fim até caber.
        let mut cl = 0.0;
        while !center.is_empty() {
            let cw = group_w(&center);
            let (lo, hi) = (if left.is_empty() { margin } else { left_end + gap }, if right.is_empty() { width - margin } else { right_start - gap });
            cl = ((width - cw) / 2.0).round().max(lo).min(hi - cw);
            if cl >= lo {
                break;
            }
            center.pop();
        }
        let mut items = Vec::new();
        for (mods, start) in [(left, margin), (center, cl), (right, right_start)] {
            let mut x = start.round();
            for mut m in mods {
                let w = m.last().map_or(0.0, |i| i.r);
                for it in &mut m {
                    it.l += x;
                    it.r += x;
                    it.text.iter_mut().for_each(|t| t.1 += x);
                }
                items.extend(m);
                x += w + gap;
            }
        }
        self.items = items;
    }

    /// Se o wallpaper sob [l, r) é claro (texto escuro); None se ainda não foi lido.
    fn wall_light(&self, l: f32, r: f32) -> Option<bool> {
        let a = (l.max(0.0) as usize / LUMA_BUCKET).min(self.wall.len().checked_sub(1)?);
        let b = ((r.max(0.0) as usize).div_ceil(LUMA_BUCKET)).clamp(a + 1, self.wall.len());
        let avg = self.wall[a..b].iter().sum::<f32>() / (b - a) as f32;
        Some(avg > 150.0)
    }

    fn hit(&self, x: f32) -> Option<Kind> {
        self.items.iter().find(|i| x >= i.l && x < i.r).map(|i| i.kind)
    }

    fn redraw(&mut self) {
        if self.fullscreen {
            return;
        }
        // Com app maximizado embaixo: fundo sólido na cor dele, sem linha, tinta pelo contraste.
        // 10% mais escura que o app, para separar barra e app.
        let app = self.app_color.map(|c| c.map(|v| (v as f32 * 0.9).round() as u8));
        let light = match app {
            Some([r, g, b]) => 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 150.0,
            None => crate::light_theme(),
        };
        let ink = if light { [0.0, 0.0, 0.0, 0.88] } else { [1.0, 1.0, 1.0, 0.95] };
        // Sobre o app: fundo sólido na cor dele. Área de trabalho: transparente
        // (alfa 1 para continuar recebendo cliques).
        // Liquid Glass: sobre a área de trabalho, véu translúcido no lugar do vidro "cru"; sobre um
        // app, a barra continua na cor dele. Nos dois casos ganha o brilho de `liquid_sheen`.
        let liquid = config::liquid_glass();
        let custom = config::glass_tint();
        let tint = match app {
            Some([r, g, b]) => [r, g, b, 255],
            None if custom.is_some() => {
                let [r, g, b] = custom.unwrap_or_default();
                [r, g, b, ((config::dock_opacity() / 100.0 * 255.0) as u8).max(1)]
            }
            None if liquid && light => [255, 255, 255, 46],
            None if liquid => [22, 22, 26, 78],
            None => [0, 0, 0, 1],
        };
        let line = tint;
        // Tinta de cada item: pela cor do app ou pelo brilho do wallpaper sob o item.
        let item_light: Vec<bool> = self
            .items
            .iter()
            .map(|it| match app {
                Some(_) => light,
                None => self.wall_light(it.l, it.r).unwrap_or(light),
            })
            .collect();
        let s = self.scale;
        let (w, h) = (self.pixmap.width() as f32, self.pixmap.height() as f32);
        let id = Transform::identity();

        // Vidro: o desfoque vem da janela de fundo; aqui a tinta, a linha de baixo e o realce.
        let pm = &mut self.pixmap;
        pm.fill(Color::TRANSPARENT);
        if let Some(r) = Rect::from_xywh(0.0, 0.0, w, h - 1.0) {
            pm.fill_rect(r, &solid(tint), id, None);
        }
        if let Some(r) = Rect::from_xywh(0.0, h - 1.0, w, 1.0) {
            pm.fill_rect(r, &solid(line), id, None);
        }
        if liquid {
            liquid_sheen(pm, w, h, light);
        }
        // Item cujo painel está aberto nesta barra fica realçado como no hover.
        let bar = self.rect;
        let active =
            self.items.iter().map(|it| it.kind).find(|&k| panel_for(k).is_some_and(|(key, _)| panel::is_open_in(key, bar)));
        let highlighted = self.hot.or(active);
        if let Some((i, it)) = self.items.iter().enumerate().find(|(_, i)| Some(i.kind) == highlighted) {
            let hover = if item_light[i] { [0, 0, 0, 24] } else { [255, 255, 255, 36] };
            let m = 2.0 * s;
            if let Some(p) = rounded_rect(it.l, m, it.r - it.l, h - 1.0 - 2.0 * m, 5.0 * s) {
                pm.fill_path(&p, &solid(hover), FillRule::Winding, id, None);
            }
        }
        for it in &self.items {
            if let Kind::Tray(i) = it.kind
                && let Some(icon) = self.tray.get(i).map(|e| &e.icon)
            {
                let x = ((it.l + it.r - icon.width() as f32) / 2.0).round() as i32;
                let y = ((h - 1.0 - icon.height() as f32) / 2.0).round() as i32;
                pm.draw_pixmap(x, y, icon.as_ref(), &PixmapPaint::default(), id, None);
            }
        }
        // Arrastando um ícone da bandeja: a seta dos ocultos vira lixeira (acende sob o cursor)
        // e o ícone acompanha o mouse.
        if let Some(d) = self.drag.filter(|d| d.active)
            && let Some(over) = self.items.iter().find(|i| i.kind == Kind::Overflow)
        {
            let hot = d.x >= over.l && d.x < over.r;
            let m = 2.0 * s;
            if let Some(p) = rounded_rect(over.l, m, over.r - over.l, h - 1.0 - 2.0 * m, 5.0 * s) {
                pm.fill_path(&p, &solid([214, 52, 52, if hot { 245 } else { 170 }]), FillRule::Winding, id, None);
            }
            let (cx, cy) = ((over.l + over.r) / 2.0, (h - 1.0) / 2.0);
            let white = solid([255, 255, 255, 240]);
            for (x, y, w, hh, r) in [
                (cx - 5.0 * s, cy - 4.8 * s, 10.0 * s, 1.7 * s, 0.8 * s), // tampa
                (cx - 2.0 * s, cy - 6.6 * s, 4.0 * s, 1.8 * s, 0.8 * s), // alça
                (cx - 4.0 * s, cy - 2.6 * s, 8.0 * s, 8.6 * s, 1.6 * s), // corpo
            ] {
                if let Some(p) = rounded_rect(x, y, w, hh, r) {
                    pm.fill_path(&p, &white, FillRule::Winding, id, None);
                }
            }
            if let Some(icon) = self.tray.get(d.idx).map(|e| &e.icon) {
                let x = (d.x - icon.width() as f32 / 2.0).round() as i32;
                let y = ((h - 1.0 - icon.height() as f32) / 2.0).round() as i32;
                let paint = PixmapPaint { opacity: 0.9, ..PixmapPaint::default() };
                pm.draw_pixmap(x, y, icon.as_ref(), &paint, id, None);
            }
        }
        // Música: retângulo arredondado de fundo e a capa com cantos arredondados.
        for (i, it) in self.items.iter().enumerate() {
            if it.kind != Kind::Music {
                continue;
            }
            let l = if app.is_some() { light } else { item_light[i] };
            let m = 3.0 * s;
            let bg = if l { [0, 0, 0, 22] } else { [255, 255, 255, 30] };
            if let Some(p) = rounded_rect(it.l, m, it.r - it.l, h - 1.0 - 2.0 * m, 6.0 * s) {
                // Degradê com as cores da capa: forte junto dela, mais suave à direita.
                let grad = MUSIC.with_borrow(|mv| mv.as_ref().and_then(|v| v.colors)).and_then(|[a, b]| {
                    tiny_skia::LinearGradient::new(
                        tiny_skia::Point::from_xy(it.l, 0.0),
                        tiny_skia::Point::from_xy(it.r, 0.0),
                        vec![
                            tiny_skia::GradientStop::new(0.0, tiny_skia::Color::from_rgba8(a[0], a[1], a[2], 245)),
                            tiny_skia::GradientStop::new(0.35, tiny_skia::Color::from_rgba8(a[0], a[1], a[2], 230)),
                            tiny_skia::GradientStop::new(1.0, tiny_skia::Color::from_rgba8(b[0], b[1], b[2], 175)),
                        ],
                        tiny_skia::SpreadMode::Pad,
                        Transform::identity(),
                    )
                });
                match grad {
                    Some(shader) => pm.fill_path(&p, &Paint { shader, anti_alias: true, ..Default::default() }, FillRule::Winding, id, None),
                    None => pm.fill_path(&p, &solid(bg), FillRule::Winding, id, None),
                }
            }
            MUSIC.with_borrow(|mv| {
                let Some(cover) = mv.as_ref().and_then(|v| v.cover.as_ref()) else { return };
                let side = MUSIC_COVER * s;
                let (x, y) = ((it.l + PAD * s).round(), ((h - 1.0 - side) / 2.0).round());
                let k = side / cover.width() as f32;
                let pattern = tiny_skia::Pattern::new(
                    cover.as_ref(),
                    tiny_skia::SpreadMode::Pad,
                    tiny_skia::FilterQuality::Bicubic,
                    1.0,
                    Transform::from_scale(k, k).post_translate(x, y),
                );
                let paint = Paint { shader: pattern, anti_alias: true, ..Default::default() };
                if let Some(p) = rounded_rect(x, y, side, side, 3.5 * s) {
                    pm.fill_path(&p, &paint, FillRule::Winding, id, None);
                }
            });
        }
        // Aviso: fundo da cor da marca que acende junto com o crescimento.
        for it in &self.items {
            let Kind::Usage(p) = it.kind else { continue };
            let attn = attn_ease(p);
            if attn <= 0.0 {
                continue;
            }
            let m = 3.0 * s;
            let [r, g, b] = if p == Provider::Claude { CLAUDE_ORANGE } else { CODEX_GREEN };
            if let Some(path) = rounded_rect(it.l, m, it.r - it.l, h - 1.0 - 2.0 * m, 6.0 * s) {
                pm.fill_path(&path, &solid([r, g, b, (235.0 * attn) as u8]), FillRule::Winding, id, None);
            }
        }
        // Logos de uso na mesma tinta dos glifos do item (preto ou branco conforme o fundo).
        for (i, it) in self.items.iter().enumerate() {
            let Kind::Usage(p) = it.kind else { continue };
            let l = if attn_ease(p) > 0.5 { false } else if app.is_some() { light } else { item_light[i] };
            // Mesma opacidade dos glifos do CPU/RAM (0,75 da tinta).
            let color = if l { [0, 0, 0, 168] } else { [255, 255, 255, 182] };
            if let Some(logo) = crate::usage::logo(p, (14.0 * s).round() as u32, color) {
                let x = (it.l + PAD * s + (GLYPH_W * s - logo.width() as f32) / 2.0).round() as i32;
                let y = ((h - 1.0 - logo.height() as f32) / 2.0).round() as i32;
                pm.draw_pixmap(x, y, logo.as_ref(), &PixmapPaint::default(), id, None);
            }
        }

        // RGBA (tiny-skia) -> BGRA (GDI), ambos com alfa pré-multiplicado.
        let src = self.pixmap.data();
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, src.len()) };
        for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
        }

        // Texto e glifos por cima, direto na DIB.
        let (wi, hi) = (w as i32, h as i32);
        unsafe {
            let color = D2D1_COLOR_F { r: ink[0], g: ink[1], b: ink[2], a: ink[3] };
            let draw_text = |target: &ID2D1DCRenderTarget| -> bool {
                if target.BindDC(self.memdc, &RECT { left: 0, top: 0, right: wi, bottom: hi }).is_err() {
                    return false;
                }
                let Ok(brush) = target.CreateSolidColorBrush(&color, None) else { return false };
                target.BeginDraw();
                let dragging = self.drag.is_some_and(|d| d.active);
                for (it, &il) in self.items.iter().zip(&item_light) {
                    // A seta dos ocultos some enquanto é lixeira.
                    if dragging && it.kind == Kind::Overflow {
                        continue;
                    }
                    let tinted = it.kind == Kind::Music && MUSIC.with_borrow(|mv| mv.as_ref().is_some_and(|v| v.colors.is_some()));
                    let asking = matches!(it.kind, Kind::Usage(p) if attn_ease(p) > 0.5);
                    let c = if tinted || asking {
                        D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }
                    } else if app.is_some() || il == light {
                        color
                    } else if il {
                        D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.88 }
                    } else {
                        D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.95 }
                    };
                    brush.SetColor(&c);
                    for (t, x, alpha) in &it.text {
                        brush.SetOpacity(*alpha);
                        target.DrawTextLayout(Vector2 { X: *x, Y: 0.0 }, t, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
                target.EndDraw(None, None).is_ok()
            };
            // Se o alvo falhar, recria e tenta mais uma vez.
            for _ in 0..2 {
                match shared_d2d() {
                    Ok((target, _)) if draw_text(&target) => break,
                    _ => reset_shared_d2d(),
                }
            }

            let size = SIZE { cx: wi, cy: hi };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let pos = POINT { x: self.rect.left, y: self.rect.top };
            // Falha aqui deixa a barra presa no quadro antigo (ou preta): registra uma vez.
            static FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            let shown = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&pos),
                Some(&size),
                Some(self.memdc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            if let Err(e) = shown
                && !FAILED.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                crate::log::line(&format!("barra: não consegui desenhar ({e})"));
            }
        }
    }

    /// Retângulo do item na tela (altura inteira da barra).
    fn item_rect(&self, kind: Kind) -> Option<RECT> {
        let it = self.items.iter().find(|i| i.kind == kind)?;
        Some(RECT {
            left: self.rect.left + it.l.round() as i32,
            top: self.rect.top,
            right: self.rect.left + it.r.round() as i32,
            bottom: self.rect.bottom,
        })
    }

    /// Ponto (tela) abaixo do centro do item, onde menus devem abrir.
    fn anchor(&self, kind: Kind) -> POINT {
        let it = self.items.iter().find(|i| i.kind == kind);
        let cx = it.map_or(0.0, |i| (i.l + i.r) / 2.0);
        POINT { x: self.rect.left + cx.round() as i32, y: self.rect.bottom }
    }
}

impl Drop for Bar {
    /// Barras são refeitas quando os monitores mudam: solta a DIB e o DC.
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.memdc);
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
        }
    }
}

/// Glifo de volume da fonte Segoe Fluent Icons.
pub(crate) fn volume_glyph((level, muted): (f32, bool)) -> u16 {
    match level {
        _ if muted => 0xE74F,
        l if l <= 0.0 => 0xE992,
        l if l < 0.34 => 0xE993,
        l if l < 0.67 => 0xE994,
        _ => 0xE995,
    }
}

/// Brilho "Liquid Glass" da barra (a faixa reta não tem cantos, então não usa o
/// `render::glass_sheen` do dock): luz entrando por cima e um filete na borda de baixo que
/// brilha em dois pontos e some nas pontas, como a luz correndo pela aresta do vidro.
fn liquid_sheen(pm: &mut Pixmap, w: f32, h: f32, light: bool) {
    use tiny_skia::{GradientStop, LinearGradient, Point, SpreadMode};
    let id = Transform::identity();
    let white = |a: u8| Color::from_rgba8(255, 255, 255, a);
    let (top, edge, inner) = if light { (60, 230, 90) } else { (26, 150, 40) };
    let paint = |p0: Point, p1: Point, stops: Vec<GradientStop>| {
        LinearGradient::new(p0, p1, stops, SpreadMode::Pad, id).map(|shader| Paint { shader, anti_alias: true, ..Default::default() })
    };
    if let (Some(r), Some(p)) = (
        Rect::from_xywh(0.0, 0.0, w, h - 1.0),
        paint(Point::from_xy(0.0, 0.0), Point::from_xy(0.0, h * 0.7), vec![GradientStop::new(0.0, white(top)), GradientStop::new(1.0, white(0))]),
    ) {
        pm.fill_rect(r, &p, id, None);
    }
    let along = |peak: u8| {
        vec![
            GradientStop::new(0.0, white(0)),
            GradientStop::new(0.22, white(peak)),
            GradientStop::new(0.5, white(peak / 3)),
            GradientStop::new(0.78, white(peak)),
            GradientStop::new(1.0, white(0)),
        ]
    };
    for (y, peak) in [(h - 1.0, edge), (h - 2.0, inner)] {
        if let (Some(r), Some(p)) = (Rect::from_xywh(0.0, y, w, 1.0), paint(Point::from_xy(0.0, y), Point::from_xy(w, y), along(peak))) {
            pm.fill_rect(r, &p, id, None);
        }
    }
}

fn solid([r, g, b, a]: [u8; 4]) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(r, g, b, a);
    p.anti_alias = true;
    p
}

pub(crate) fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    // Constante de Bézier para quartos de círculo.
    let k = r * 0.5523;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Painel de cada item de status: chave (para o segundo clique fechar) e o conteúdo.
/// É aqui que se pluga um painel novo.
fn panel_for(kind: Kind) -> Option<(&'static str, fn() -> Box<dyn PanelContent>)> {
    Some(match kind {
        Kind::Clock => ("clock", || Box::new(crate::calendar::Calendar::new())),
        Kind::Control => ("control", || Box::new(crate::control::ControlCenter::new())),
        Kind::Overflow => ("tray", || Box::new(crate::overflow::Overflow::new())),
        Kind::Stats => ("stats", || Box::new(crate::perf::PerfPanel::new())),
        Kind::Usage(Provider::Claude) => ("claude", || Box::new(crate::usage::UsagePanel::new(Provider::Claude))),
        Kind::Usage(Provider::Codex) => ("codex", || Box::new(crate::usage::UsagePanel::new(Provider::Codex))),
        Kind::Power => ("power", || Box::new(crate::power::PowerPanel { battery: true })),
        Kind::Tray(_) | Kind::Desktop | Kind::Keyboard | Kind::Music => return None,
    })
}

/// Janela da barra principal (destino das mensagens de trabalho feito em outra thread).
pub fn hwnd() -> HWND {
    MAIN.get()
}

/// Um painel abriu ou fechou: refaz o realce do item dono dele nas barras.
pub fn panel_visibility_changed() {
    for_bars(|b| b.redraw());
}

/// Espera entre os pedidos da reserva: o primeiro só depois de [`Retry::FIRST`] (o Explorer demora a
/// aplicar uma reserva nova) e cada um com o dobro da espera do anterior, até [`Retry::MAX`].
#[derive(Default)]
struct Retry {
    next: Option<Instant>,
    tries: u32,
}

impl Retry {
    const FIRST: Duration = Duration::from_secs(2);
    const MAX: Duration = Duration::from_secs(60);

    /// É hora de pedir? `lost`: a reserva não está lá agora.
    fn due(&mut self, lost: bool, now: Instant) -> bool {
        if !lost {
            *self = Self::default();
            return false;
        }
        let next = *self.next.get_or_insert(now + Self::FIRST);
        if now < next {
            return false;
        }
        self.tries += 1;
        self.next = Some(now + (Self::FIRST * 2u32.pow(self.tries.min(6))).min(Self::MAX));
        true
    }
}

/// A janela é um app em tela cheia no monitor `m`? Ficam de fora as nossas, a área de trabalho e as
/// do próprio Windows que também cobrem a tela (Iniciar, pesquisa, troca de janelas).
fn fills(hwnd: HWND, m: RECT) -> bool {
    unsafe {
        let mut r = RECT::default();
        if !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
            || GetWindowRect(hwnd, &mut r).is_err()
            || !crate::covers_monitor(r, m, IsZoomed(hwnd).as_bool())
        {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return false;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut buf).max(0) as usize;
        !shell_class(&String::from_utf16_lossy(&buf[..n]))
    }
}

/// Classe de janela do Windows que cobre o monitor sem ser um app em tela cheia.
fn shell_class(class: &str) -> bool {
    matches!(
        class,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "XamlExplorerHostIslandWindow"
            | "MultitaskingViewFrame"
            | "ForegroundStaging"
    )
}

/// Barra da janela `hwnd`.
fn with_bar<R>(hwnd: HWND, f: impl FnOnce(&mut Bar) -> R) -> Option<R> {
    // try_borrow_mut: chamadas do Windows podem reentrar no wndproc.
    BARS.with(|b| b.try_borrow_mut().ok().and_then(|mut g| g.iter_mut().find(|b| b.hwnd == hwnd).map(f)))
}

/// Todas as barras.
fn for_bars(mut f: impl FnMut(&mut Bar)) {
    BARS.with(|b| {
        if let Ok(mut g) = b.try_borrow_mut() {
            g.iter_mut().for_each(&mut f);
        }
    });
}

/// Relógio agora em todas as barras e timer até a próxima virada (minuto ou segundo).
fn update_clock() {
    let (text, ms) = status::clock();
    unsafe { SetTimer(Some(MAIN.get()), TIMER_CLOCK, ms, None) };
    for_bars(|b| b.set_clock(&text));
}

/// Repaint date labels and any open panel after a Windows UI-language change.
pub fn language_changed() {
    if !active() {
        panel::language_changed();
        return;
    }
    update_clock();
    panel::language_changed();
}

/// Módulos ou relógio mudaram nas Configurações: relógio (e o timer dele) e todas as barras.
pub fn settings_changed() {
    if !active() {
        return;
    }
    update_clock();
    update_stats();
    update_usage();
    update_keyboard();
    update_battery();
    poll_music();
    for_bars(|b| {
        b.relayout();
        b.redraw();
    });
}

/// Progresso do aviso com aceleração/freio (0..1).
fn attn_ease(p: Provider) -> f32 {
    let t = ATTN_T.get()[p.idx()].clamp(0.0, 1.0);
    // Sai rápido e assenta devagar (como uma mola sem quique).
    1.0 - (1.0 - t).powi(3)
}

/// Alguma sessão do Claude ou do Codex espera o usuário? (Veja `waiting`.) Se mudou, anima.
fn update_attention() {
    let (mut on, mut need) = ([false; 2], ATTN_NEED.get());
    let mut chime = false;
    let mut watch = [false; 2];
    for (m, p) in ASKERS {
        watch[p.idx()] = config::module_on(m);
    }
    stall::step("avisos: última leitura");
    let waits = crate::waiting::poll(watch);
    stall::step("avisos: sino e animação");
    for (_, p) in ASKERS {
        let wait = waits[p.idx()];
        on[p.idx()] = wait.is_some();
        // O texto só muda enquanto há pedido (na saída ele fica como estava).
        if let Some(w) = wait {
            let n = w == crate::waiting::Wait::Need;
            // Sino quando passa a precisar do usuário (não ao terminar, nem de novo a cada leitura).
            chime |= n && !(need[p.idx()] && ATTN_ON.get()[p.idx()]);
            need[p.idx()] = n;
        }
    }
    ATTN_NEED.set(need);
    if chime {
        chime_bell();
    }
    if on != ATTN_ON.get() {
        ATTN_ON.set(on);
        ATTN_LAST.set(Some(Instant::now()));
        unsafe { SetTimer(Some(MAIN.get()), TIMER_ATTN, 16, None) };
    }
}

/// Sino curto do Windows (o som de notificação escolhido pelo usuário), sem travar a barra.
fn chime_bell() {
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT};
    unsafe {
        let _ = PlaySoundW(w!("Notification.Default"), None, SND_ALIAS | SND_ASYNC | SND_NODEFAULT);
    }
}

/// Um quadro da animação do aviso.
fn attention_tick() {
    let now = Instant::now();
    let dt = ATTN_LAST.get().map_or(0.016, |t| (now - t).as_secs_f32()).min(0.05);
    ATTN_LAST.set(Some(now));
    let (on, mut t, mut done) = (ATTN_ON.get(), ATTN_T.get(), true);
    for (t, on) in t.iter_mut().zip(on) {
        let dir = if on { 1.0 } else { -1.0 };
        *t = (*t + dir * dt * 1000.0 / ATTN_MS).clamp(0.0, 1.0);
        done &= *t == if on { 1.0 } else { 0.0 };
    }
    ATTN_T.set(t);
    if done {
        unsafe {
            let _ = KillTimer(Some(MAIN.get()), TIMER_ATTN);
        }
    }
    for_bars(|b| {
        b.relayout();
        b.redraw();
    });
}

/// Traz a janela do app do Claude ou do Codex para a frente.
fn focus_app(p: Provider) {
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) || GetWindowTextLengthW(hwnd) == 0 {
                return BOOL(1);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let path = crate::apps::process_path(pid).to_lowercase();
            let (want, found) = &mut *(lp.0 as *mut (Provider, HWND));
            let ours = match want {
                Provider::Claude => path.ends_with(r"\claude.exe"),
                Provider::Codex => path.ends_with(r"\codex.exe") || path.contains(r"\openai.codex_"),
            };
            if ours {
                *found = hwnd;
                return BOOL(0);
            }
            BOOL(1)
        }
    }
    let mut target = (p, HWND::default());
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut target as *mut (Provider, HWND) as isize));
        let found = target.1;
        if !found.is_invalid() {
            if IsIconic(found).as_bool() {
                let _ = ShowWindow(found, SW_RESTORE);
            }
            let _ = SetForegroundWindow(found);
        }
    }
}

/// Pega a música que `media` leu por último e, se mudou o que aparece, refaz as barras.
fn update_music() {
    if panel::is_open("music") {
        panel::refresh();
    }
    let now = if config::module_on(Module::Music) { crate::media::current() } else { None };
    let changed = MUSIC.with_borrow(|old| match (old, &now) {
        (None, None) => false,
        (Some(o), Some(n)) => {
            o.title != n.title || o.artist != n.artist || o.playing != n.playing || o.cover.is_some() != n.cover.is_some() || o.colors != n.colors
        }
        _ => true,
    });
    if !changed {
        return;
    }
    let view = now.map(|m| MusicView {
        cover: m.cover.and_then(|px| {
            // Reduz 4× (média de cada 4×4) e troca BGRA -> RGBA (os dois pré-multiplicados): a
            // capa vem grande para o mini player e encolher direto dela serrilharia.
            const F: usize = 4;
            let n = crate::media::COVER as usize;
            let m = n / F;
            let mut out = vec![0u8; m * m * 4];
            for y in 0..m {
                for x in 0..m {
                    let mut acc = [0u32; 4];
                    for dy in 0..F {
                        for dx in 0..F {
                            let i = ((y * F + dy) * n + x * F + dx) * 4;
                            for (c, a) in acc.iter_mut().enumerate() {
                                *a += px[i + c] as u32;
                            }
                        }
                    }
                    let o = (y * m + x) * 4;
                    let k = (F * F) as u32;
                    out[o..o + 4].copy_from_slice(&[(acc[2] / k) as u8, (acc[1] / k) as u8, (acc[0] / k) as u8, (acc[3] / k) as u8]);
                }
            }
            Pixmap::from_vec(out, tiny_skia::IntSize::from_wh(m as u32, m as u32)?)
        }),
        colors: m.colors,
        title: m.title,
        artist: m.artist,
        playing: m.playing,
    });
    MUSIC.with_borrow_mut(|m| *m = view);
    for_bars(|b| {
        b.relayout();
        b.redraw();
    });
}

/// Vigia do mini player (timer da barra `hwnd`, enquanto o mouse está no bloco da música ou o
/// player está aberto): abre depois de um instante em cima do bloco, fecha quando o mouse sai
/// dos dois e atualiza a barra de progresso.
fn music_tick(hwnd: HWND) {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return;
    }
    let inside = |r: RECT| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom;
    let pill = with_bar(hwnd, |b| b.item_rect(Kind::Music)).flatten();
    let on_pill = pill.is_some_and(inside);
    if panel::is_open("music") {
        let held = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x01) } as u16 & 0x8000 != 0;
        if on_pill || panel::window_rect("music").is_some_and(inside) || held {
            MUSIC_AWAY.set(None);
        } else {
            let since = MUSIC_AWAY.get().unwrap_or_else(Instant::now);
            MUSIC_AWAY.set(Some(since));
            if since.elapsed().as_millis() >= MUSIC_AWAY_MS {
                MUSIC_AWAY.set(None);
                panel::close();
                return;
            }
        }
        // Progresso andando: redesenha 4× por segundo.
        let n = MUSIC_TICKS.get().wrapping_add(1);
        MUSIC_TICKS.set(n);
        if n % 5 == 0 {
            panel::refresh();
        }
        return;
    }
    MUSIC_AWAY.set(None);
    match pill {
        Some(rect) if on_pill => {
            if MUSIC_SHOWN.get() {
                return;
            }
            let since = MUSIC_HOVER.get().unwrap_or_else(Instant::now);
            MUSIC_HOVER.set(Some(since));
            // Outro painel aberto (ex.: calendário): o hover não troca por cima dele.
            if since.elapsed().as_millis() >= MUSIC_HOVER_MS && !panel::any_open() && crate::media::current().is_some() {
                MUSIC_SHOWN.set(true);
                MUSIC_HOVER.set(None);
                panel::toggle("music", rect, || Box::new(crate::music::MusicPanel::new()));
            }
        }
        _ => {
            MUSIC_HOVER.set(None);
            MUSIC_SHOWN.set(false);
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_MUSIC);
            }
        }
    }
}

/// Pede uma releitura da música (em outra thread; a resposta chega como `control::WM_UPDATE`).
fn poll_music() {
    if config::module_on(Module::Music) {
        crate::media::refresh(None);
    } else {
        update_music();
    }
}

/// Relê a bateria e, se o nível ou a tomada mudou, refaz as barras.
fn update_battery() {
    let now = if config::module_on(Module::Power) { status::battery() } else { None };
    if now == BATTERY.get() {
        return;
    }
    BATTERY.set(now);
    for_bars(|b| {
        b.relayout();
        b.redraw();
    });
}

fn update_stats() {
    if !config::module_on(Module::Stats) {
        return;
    }
    let Some((cpu, ram)) = USAGE.with(|u| u.borrow_mut().as_mut().map(|u| (u.cpu(), u.ram()))) else { return };
    for_bars(|b| b.set_stats(cpu, ram));
}

/// Relê o layout de teclado do app em foco e, se a sigla mudou, refaz as barras. Barato
/// quando nada mudou (só compara o layout e o nº de layouts).
fn update_keyboard() {
    let on = config::module_on(Module::Keyboard);
    let seen = if on {
        // Janela do dock em foco (o próprio menu de layouts): fica a sigla de antes.
        let Some(hkl) = crate::keyboard::current() else { return };
        (hkl.0 as isize, crate::keyboard::layouts().len())
    } else {
        (0, 0)
    };
    if seen == KEYBOARD_SEEN.get() {
        return;
    }
    KEYBOARD_SEEN.set(seen);
    let label = if on && seen.1 >= 2 {
        crate::keyboard::short_name(windows::Win32::UI::Input::KeyboardAndMouse::HKL(seen.0 as _))
    } else {
        String::new()
    };
    if KEYBOARD.with_borrow(|k| *k == label) {
        return;
    }
    KEYBOARD.with_borrow_mut(|k| *k = label);
    for_bars(|b| {
        b.relayout();
        b.redraw();
    });
}

/// Pede uma releitura do uso do Claude e do Codex; a resposta chega como `usage::WM_USAGE`.
fn update_usage() {
    for (m, p) in ASKERS {
        if config::module_on(m) {
            crate::usage::refresh(p, false);
        }
    }
}

/// Registra quem trata os cliques nos ícones da bandeja.
pub fn on_tray_click(f: TrayClick) {
    TRAY_CLICK.with(|c| c.set(Some(f)));
}

/// Troca os ícones da bandeja e redesenha.
pub fn set_tray(icons: Vec<TrayEntry>) {
    for_bars(|b| {
        b.tray = icons.clone();
        if matches!(b.hot, Some(Kind::Tray(i)) if i >= b.tray.len()) {
            b.hot = None;
        }
        b.relayout();
        b.redraw();
    });
    // Fora do borrow da barra: o painel lê a lista de novo.
    if panel::is_open("tray") {
        panel::refresh();
    }
}

/// Ícones da bandeja, na ordem dos índices de clique; `visible` é o da barra que abriu a
/// seta (ou da principal).
pub fn tray_list() -> Vec<TrayEntry> {
    with_bar(TRAY_BAR.get(), |b| b.tray.clone()).or_else(|| with_bar(MAIN.get(), |b| b.tray.clone())).unwrap_or_default()
}

/// O descanso do wallpaper começou ou acabou: a barra some ou volta na hora.
pub fn rest_changed() {
    for_bars(|b| b.follow_fullscreen());
}

/// Põe o ícone `i` na barra (`true`) ou dentro da bandeja, e guarda a escolha.
pub fn set_tray_shown(i: usize, shown: bool) {
    let mut key = None;
    for_bars(|b| {
        let Some(e) = b.tray.get_mut(i) else { return };
        e.shown = shown;
        key = Some(e.key.clone());
        b.relayout();
        b.redraw();
    });
    if let Some(k) = key {
        crate::colordb::set_tray_shown(&k, shown);
    }
}

/// Retângulo da barra principal na tela (None sem barra ou durante reentrada).
pub fn main_rect() -> Option<RECT> {
    with_bar(MAIN.get(), |b| b.rect)
}

/// Retângulo na tela do ícone `i` da bandeja, para Shell_NotifyIconGetRect (apps abrem o menu
/// ali). Ícone dentro do painel Bandeja: um quadrado do tamanho da barra em volta do cursor,
/// que acabou de clicar nele no painel. None se a barra está ocupada (reentrada) ou o módulo da
/// bandeja está desligado.
pub fn tray_icon_rect(i: usize) -> Option<RECT> {
    with_bar(MAIN.get(), |b| {
        if let Some(r) = b.item_rect(Kind::Tray(i)) {
            return Some(r);
        }
        b.item_rect(Kind::Overflow)?;
        let mut pt = POINT::default();
        unsafe { GetCursorPos(&mut pt).ok()? };
        let half = (b.rect.bottom - b.rect.top) / 2;
        Some(RECT { left: pt.x - half, top: pt.y - half, right: pt.x + half, bottom: pt.y + half })
    })
    .flatten()
}

/// Clique no ícone `i` vindo de fora da barra (a bandeja); o menu abre no cursor.
pub fn tray_click_index(i: usize, button: TrayButton) {
    let mut anchor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut anchor);
    }
    if let Some(f) = TRAY_CLICK.with(|c| c.get()) {
        f(i, button, anchor);
    }
}

/// Item da bandeja sob `x` e o ponto de menu dele.
fn tray_hit(hwnd: HWND, lp: LPARAM) -> Option<(usize, POINT)> {
    with_bar(hwnd, |b| match b.hit(mouse_x(lp)) {
        Some(k @ Kind::Tray(i)) => Some((i, b.anchor(k))),
        _ => None,
    })
    .flatten()
}

fn tray_click(hwnd: HWND, lp: LPARAM, button: TrayButton) {
    // Fora do borrow: o callback pode chamar set_tray.
    if let Some((i, anchor)) = tray_hit(hwnd, lp)
        && let Some(f) = TRAY_CLICK.with(|c| c.get())
    {
        panel::close();
        f(i, button, anchor);
    }
}

fn mouse_x(lp: LPARAM) -> f32 {
    (lp.0 & 0xffff) as i16 as f32
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let main = hwnd == MAIN.get();
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_LBUTTONDOWN => {
                with_bar(hwnd, |b| {
                    let x = mouse_x(lp);
                    if let Some(Kind::Tray(idx)) = b.hit(x) {
                        b.drag = Some(Drag { idx, start: x, x, active: false });
                        SetCapture(hwnd);
                    }
                });
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                // Perdeu o mouse no meio do arrasto (Alt+Tab, outra janela): cancela.
                with_bar(hwnd, |b| {
                    if b.drag.take().is_some_and(|d| d.active) {
                        b.redraw();
                    }
                });
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let dragging = with_bar(hwnd, |b| {
                    let scale = b.scale;
                    let Some(d) = b.drag.as_mut() else { return false };
                    d.x = mouse_x(lp);
                    if !d.active && (d.x - d.start).abs() > 6.0 * scale {
                        d.active = true;
                    }
                    if d.active {
                        b.hot = None;
                        b.redraw();
                    }
                    true
                })
                .unwrap_or(false);
                if dragging {
                    return LRESULT(0);
                }
                with_bar(hwnd, |b| {
                    if !b.tracking {
                        b.tracking = true;
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    let hot = b.hit(mouse_x(lp));
                    if hot != b.hot {
                        b.hot = hot;
                        b.redraw();
                        if hot == Some(Kind::Music) {
                            SetTimer(Some(hwnd), TIMER_MUSIC, MUSIC_TICK_MS, None);
                        }
                    }
                });
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with_bar(hwnd, |b| {
                    b.tracking = false;
                    if b.hot.take().is_some() {
                        b.redraw();
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                // Fim de arrasto: soltou sobre a lixeira, pede ao app para fechar; soltou fora, cancela.
                // Botão apertado e solto no mesmo lugar não é arrasto: segue como clique.
                let dropped = with_bar(hwnd, |b| b.drag.take().map(|d| (d, d.active.then(|| b.hit(mouse_x(lp))).flatten()))).flatten();
                if let Some((d, over)) = dropped {
                    let _ = ReleaseCapture();
                    if d.active {
                        with_bar(hwnd, |b| b.redraw());
                        if over == Some(Kind::Overflow) {
                            crate::tray::close_app(d.idx);
                        }
                        return LRESULT(0);
                    }
                }
                let hit = with_bar(hwnd, |b| b.hit(mouse_x(lp)).map(|k| (k, b.item_rect(k)))).flatten();
                // Atraso entre o clique e a barra tratar a mensagem (fila ocupada = clique lento).
                let lag = windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(GetMessageTime() as u32);
                if lag > 80 {
                    crate::log::line(&format!("barra: clique tratado {lag} ms depois de feito"));
                }
                match hit {
                    Some((Kind::Tray(_), _)) => tray_click(hwnd, lp, TrayButton::Left),
                    Some((Kind::Desktop, _)) => crate::apps::show_desktop(),
                    // Com o aviso aceso, o clique leva ao app em vez de abrir o painel de uso.
                    Some((Kind::Usage(p), _)) if ATTN_ON.get()[p.idx()] => {
                        focus_app(p);
                        crate::waiting::dismiss(p);
                        update_attention();
                    }
                    Some((Kind::Music, _)) => crate::media::refresh(Some(crate::media::Action::PlayPause)),
                    Some((Kind::Keyboard, _)) => {
                        // Fora do borrow da barra: o menu roda um laço de mensagens.
                        if let Some(anchor) = with_bar(hwnd, |b| b.anchor(Kind::Keyboard)) {
                            crate::keyboard::menu(hwnd, anchor);
                        }
                        update_keyboard();
                    }
                    // Fora do borrow da barra: abrir o painel ativa outra janela.
                    // O painel abre no monitor do item (rect em coordenadas de tela).
                    Some((kind, Some(rect))) => {
                        if let Some((key, make)) = panel_for(kind) {
                            if kind == Kind::Overflow {
                                TRAY_BAR.set(hwnd);
                            }
                            panel::toggle(key, rect, make);
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                tray_click(hwnd, lp, TrayButton::Right);
                LRESULT(0)
            }
            WM_LBUTTONDBLCLK => {
                tray_click(hwnd, lp, TrayButton::Double);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                // Coordenadas de tela; ±2% de volume por passo da roda sobre a central.
                let x = (lp.0 & 0xffff) as i16 as i32;
                let steps = ((wp.0 >> 16) as u16 as i16) as f32 / WHEEL_DELTA as f32;
                let hit = with_bar(hwnd, |b| b.hit((x - b.rect.left) as f32)).flatten();
                if hit == Some(Kind::Music) {
                    // Roda para baixo: próxima faixa; para cima: a anterior.
                    let a = if steps < 0.0 { crate::media::Action::Next } else { crate::media::Action::Previous };
                    crate::media::refresh(Some(a));
                }
                if hit == Some(Kind::Keyboard) {
                    // Roda para baixo: próximo layout; para cima: o anterior.
                    crate::keyboard::cycle(steps < 0.0);
                    update_keyboard();
                }
                if hit == Some(Kind::Control) {
                    AUDIO.with(|a| {
                        if let Ok(a) = a.try_borrow()
                            && let Some(a) = a.as_ref()
                            && let Some((level, _)) = a.state()
                        {
                            a.set_level(level + 0.02 * steps);
                        }
                    });
                }
                LRESULT(0)
            }
            WM_TIMER => {
                match wp.0 {
                    TIMER_CLOCK => update_clock(),
                    // Animação de janela ou do dock na tela: o que é periódico espera o próximo tique (cada
                    // um custa milissegundos que faltariam ao quadro).
                    TIMER_STATS | TIMER_USAGE | TIMER_KEYBOARD | TIMER_MUSIC | TIMER_SCREEN if crate::minimize::busy() || crate::dock_first() => {}
                    TIMER_STATS => {
                        stall::step("CPU e memória");
                        update_stats();
                        stall::step("bateria");
                        update_battery();
                        stall::step("música");
                        poll_music();
                        stall::step("painel aberto");
                        panel::notify(crate::control::TICK, 0);
                    }
                    TIMER_USAGE => update_usage(),
                    TIMER_KEYBOARD => {
                        stall::step("teclado");
                        update_keyboard();
                        stall::step("avisos: opções");
                        update_attention();
                    }
                    TIMER_SCREEN => {
                        stall::step("tela cheia");
                        for_bars(|b| b.follow_fullscreen());
                        stall::step("reserva do topo");
                        for_bars(|b| b.keep_reserved());
                    }
                    TIMER_ATTN => attention_tick(),
                    TIMER_MUSIC => music_tick(hwnd),
                    TIMER_REBUILD => {
                        let _ = KillTimer(Some(hwnd), TIMER_REBUILD);
                        rebuild();
                    }
                    // Com uma animação na tela, espera ela acabar (ler a cor custa quadros).
                    TIMER_TINT | TIMER_TINT_EVENT if crate::minimize::busy() || crate::dock_first() => {}
                    TIMER_TINT => {
                        with_bar(hwnd, |b| b.update_tint());
                    }
                    TIMER_TINT_EVENT => {
                        let _ = KillTimer(Some(hwnd), TIMER_TINT_EVENT);
                        with_bar(hwnd, |b| {
                            b.tint_queued = false;
                            b.update_tint();
                        });
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            status::WM_AUDIO => {
                if wp.0 == 1 {
                    AUDIO.with(|a| {
                        if let Ok(mut a) = a.try_borrow_mut()
                            && let Some(a) = a.as_mut()
                        {
                            a.bind();
                        }
                    });
                }
                panel::notify(msg, wp.0);
                LRESULT(0)
            }
            crate::tint::WM_TINT => {
                with_bar(hwnd, |b| b.tint_arrived());
                LRESULT(0)
            }
            crate::usage::WM_USAGE => {
                for_bars(|b| {
                    b.relayout();
                    b.redraw();
                });
                panel::notify(msg, wp.0);
                LRESULT(0)
            }
            crate::bluetooth::WM_BT_RADIO
            | crate::bluetooth::WM_BT_PANEL
            | crate::wifi::WM_WIFI => {
                panel::notify(msg, wp.0);
                LRESULT(0)
            }
            crate::control::WM_UPDATE => {
                update_music();
                panel::notify(msg, wp.0);
                LRESULT(0)
            }
            WM_APPBAR => {
                with_bar(hwnd, |b| match wp.0 as u32 {
                    ABN_POSCHANGED => b.place(),
                    // O aviso pode vir para todas as AppBars: só esconde a do monitor em tela cheia.
                    ABN_FULLSCREENAPP if lp.0 != 0 => {
                        if MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST) == b.hmon {
                            b.fs_app = true;
                            b.set_fullscreen(true);
                        }
                    }
                    ABN_FULLSCREENAPP => {
                        // O aviso também vem quando o foco vai para o outro monitor com o jogo aberto.
                        b.fs_app = false;
                        b.follow_fullscreen();
                    }
                    _ => {}
                });
                LRESULT(0)
            }
            WM_DISPLAYCHANGE => {
                SetTimer(Some(MAIN.get()), TIMER_REBUILD, REBUILD_MS, None);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                // A posição vem do monitor (rebuild), não do retângulo sugerido.
                let dpi = (wp.0 & 0xffff) as f32;
                if with_bar(hwnd, |b| b.scale != dpi / 96.0) != Some(false) {
                    SetTimer(Some(MAIN.get()), TIMER_REBUILD, REBUILD_MS, None);
                }
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                // Pode ser a troca de tema claro/escuro ou de wallpaper.
                with_bar(hwnd, |b| {
                    b.wall_since = None;
                    b.redraw();
                    SetTimer(Some(hwnd), TIMER_TINT, 300, None);
                });
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            // Chegam a todas as barras: só a principal trata.
            WM_TIMECHANGE if main => {
                update_clock();
                LRESULT(0)
            }
            WM_POWERBROADCAST if main => {
                // Volta da suspensão ou mudança na energia: relógio e bateria na hora.
                update_clock();
                update_battery();
                panel::notify(crate::control::TICK, 0);
                LRESULT(1)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Escala (DPI efetivo / 96) do monitor.
fn monitor_scale(hmon: HMONITOR) -> f32 {
    let (mut dx, mut dy) = (96u32, 96u32);
    let _ = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
    dx as f32 / 96.0
}

/// Monitores ativos (handle e retângulo inteiro), o principal primeiro.
fn monitors() -> Vec<(HMONITOR, RECT)> {
    unsafe extern "system" fn add(hmon: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let list = unsafe { &mut *(lp.0 as *mut Vec<(HMONITOR, RECT)>) };
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
            let entry = (hmon, mi.rcMonitor);
            if mi.dwFlags & MONITORINFOF_PRIMARY != 0 {
                list.insert(0, entry);
            } else {
                list.push(entry);
            }
        }
        BOOL(1)
    }
    let mut list = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// Par de janelas de uma barra (vidro atrás, conteúdo em camadas à frente), já como AppBar.
unsafe fn new_windows() -> Option<(HWND, HWND)> {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        // Vidro: sem superfície GDI, o conteúdo vem só da composição (glass.rs).
        let glass = CreateWindowExW(
            ex | WS_EX_NOREDIRECTIONBITMAP,
            w!("LuminaGlass"),
            w!("LuminaTopbarGlass"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        )
        .ok()?;
        // Conteúdo: janela em camadas, "dona" pelo vidro para ficar sempre à frente dele.
        let class = w!("LuminaTopbar");
        let Ok(hwnd) =
            CreateWindowExW(ex | WS_EX_LAYERED, class, class, WS_POPUP, 0, 0, 0, 0, Some(glass), None, Some(hinst), None)
        else {
            let _ = DestroyWindow(glass);
            return None;
        };
        // AppBar na borda de cima: janelas maximizadas ficam abaixo da barra.
        let mut abd = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            uCallbackMessage: WM_APPBAR,
            uEdge: ABE_TOP,
            ..Default::default()
        };
        SHAppBarMessage(ABM_NEW, &mut abd);
        Some((hwnd, glass))
    }
}

/// O Explorer reiniciou e esqueceu as AppBars: sem isto a área de trabalho volta a ocupar a
/// tela toda e janelas maximizadas ficam por baixo da barra (botões de fechar escondidos).
/// Registra cada barra de novo e repõe a reserva da borda de cima.
pub fn explorer_restarted() {
    for_bars(|b| {
        let mut abd = b.appbar_data();
        unsafe {
            SHAppBarMessage(ABM_NEW, &mut abd);
        }
        b.place();
    });
}

/// Tira a AppBar do sistema e destrói as janelas.
fn remove(mut bar: Bar) {
    let mut abd = bar.appbar_data();
    bar.glass_fx = None;
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut abd);
        let _ = DestroyWindow(bar.hwnd);
        let _ = DestroyWindow(bar.glass);
    }
}

/// Uma barra por monitor. A do principal é sempre a primeira e mantém a janela (MAIN);
/// barras de monitores que mudaram de área ou escala são refeitas nas mesmas janelas.
fn rebuild() {
    let mut mons = monitors();
    if !config::bar_all_monitors() {
        mons.truncate(1);
    }
    if mons.is_empty() {
        return;
    }
    // Fora de BARS durante a troca: mensagens reentrantes só são ignoradas.
    let Some(mut old) = BARS.with(|b| b.try_borrow_mut().ok().map(|mut g| std::mem::take(&mut *g))) else {
        return;
    };
    let shared = old.first().map(|b| (b.tray.clone(), b.clock.clone(), b.cpu, b.ram));
    if old.len() > mons.len() {
        old.drain(mons.len()..).for_each(remove);
    }
    let mut old = old.into_iter();
    let mut bars = Vec::with_capacity(mons.len());
    for &(hmon, rc) in &mons {
        let mut prev = old.next();
        if prev.as_ref().is_some_and(|b| b.monitor == rc && b.scale == monitor_scale(hmon))
            && let Some(mut b) = prev.take()
        {
            b.hmon = hmon;
            b.place();
            bars.push(b);
            continue;
        }
        // Mesmas janelas (e vidro) da barra anterior nesta posição, ou janelas novas.
        let (hwnd, glass, fx) = match prev {
            Some(mut b) => (b.hwnd, b.glass, b.glass_fx.take()),
            None => match unsafe { new_windows() } {
                Some((h, g)) => (h, g, None),
                None => continue,
            },
        };
        let Ok(mut b) = (unsafe { Bar::new(hwnd, glass, hmon, rc, fx) }) else {
            continue;
        };
        if let Some((tray, clock, cpu, ram)) = &shared {
            (b.tray, b.clock, b.cpu, b.ram) = (tray.clone(), clock.clone(), *cpu, *ram);
        }
        b.relayout();
        b.place();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetTimer(Some(hwnd), TIMER_TINT, TINT_DEBOUNCE_MS, None);
        }
        bars.push(b);
    }
    if let Some(b) = bars.first() {
        MAIN.set(b.hwnd);
    }
    BARS.with(|b| *b.borrow_mut() = bars);
}

/// Opção "todos os monitores" mudou: cria ou tira as barras dos outros monitores.
pub fn monitors_changed() {
    if active() {
        rebuild();
    }
}

/// Cria as topbars (depois do dock: reaproveita a classe da janela de vidro dele).
pub fn create() {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: module.into(),
            lpszClassName: w!("LuminaTopbar"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        rebuild();
        let hwnd = MAIN.get();
        if hwnd.is_invalid() {
            return;
        }
        // Avisa mudanças de som (WM_AUDIO); a roda do mouse no botão da central muda o volume.
        AUDIO.with(|a| *a.borrow_mut() = Audio::new(hwnd));
        USAGE.with(|u| *u.borrow_mut() = Some(status::Usage::new()));
        update_clock();
        SetTimer(Some(hwnd), TIMER_STATS, STATS_MS, None);
        SetTimer(Some(hwnd), TIMER_USAGE, crate::usage::REFRESH_MS, None);
        update_usage();
        SetTimer(Some(hwnd), TIMER_KEYBOARD, KEYBOARD_MS, None);
        SetTimer(Some(hwnd), TIMER_SCREEN, SCREEN_MS, None);
        update_keyboard();
        poll_music();
        update_battery();
        crate::bluetooth::watch(hwnd);
        PAUSED.set(false);
        hook_windows();
    }
}

/// Eventos de janela (foco, minimizar, mover, maximizar) relêem a cor do app.
fn hook_windows() {
    unhook_windows();
    let hooks = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
    ]
    .into_iter()
    .map(|(from, to)| unsafe { SetWinEventHook(from, to, None, Some(on_window_event), 0, 0, WINEVENT_OUTOFCONTEXT) })
    .filter(|h| !h.is_invalid())
    .collect();
    HOOKS.with(|h| *h.borrow_mut() = hooks);
}

fn unhook_windows() {
    HOOKS.with(|h| {
        for hook in h.take() {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    });
}

/// Modo jogo: a barra para de ler CPU/RAM, música, uso, teclado e cor do app e tira os ganchos de
/// janela. O relógio continua, e ela segue saindo da frente da tela cheia
/// (`TIMER_SCREEN`).
pub fn set_paused(on: bool) {
    if !active() || PAUSED.replace(on) == on {
        return;
    }
    let hwnd = MAIN.get();
    if on {
        unhook_windows();
        unsafe {
            for timer in [TIMER_STATS, TIMER_USAGE, TIMER_KEYBOARD, TIMER_MUSIC] {
                let _ = KillTimer(Some(hwnd), timer);
            }
            SetTimer(Some(hwnd), TIMER_SCREEN, SCREEN_PAUSED_MS, None);
        }
        for_bars(|b| unsafe {
            b.tint_queued = false;
            let _ = KillTimer(Some(b.hwnd), TIMER_TINT);
            let _ = KillTimer(Some(b.hwnd), TIMER_TINT_EVENT);
        });
    } else {
        hook_windows();
        unsafe {
            SetTimer(Some(hwnd), TIMER_STATS, STATS_MS, None);
            SetTimer(Some(hwnd), TIMER_USAGE, crate::usage::REFRESH_MS, None);
            SetTimer(Some(hwnd), TIMER_KEYBOARD, KEYBOARD_MS, None);
            SetTimer(Some(hwnd), TIMER_SCREEN, SCREEN_MS, None);
        }
        update_usage();
        update_keyboard();
        poll_music();
        for_bars(|b| b.update_tint());
    }
}

/// Desliga a barra de vez (opção das Configurações): devolve a reserva do topo, destrói
/// janelas e vidros (os timers vão junto), tira os ganchos e solta som e CPU/RAM.
/// `create` a monta de novo.
pub fn destroy() {
    if !active() {
        return;
    }
    panel::close();
    unhook_windows();
    PAUSED.set(false);
    let bars = BARS.with(|b| b.try_borrow_mut().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default());
    bars.into_iter().for_each(remove);
    AUDIO.with(|a| *a.borrow_mut() = None);
    USAGE.with(|u| *u.borrow_mut() = None);
    KEYBOARD_SEEN.set((0, 0));
    KEYBOARD.with_borrow_mut(String::clear);
    MAIN.set(HWND(std::ptr::null_mut()));
    TRAY_BAR.set(HWND(std::ptr::null_mut()));
}

/// Algo mudou numa janela de topo: troca de app pinta na hora; o resto agenda uma releitura
/// em cada barra.
unsafe extern "system" fn on_window_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    obj: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if hwnd.is_invalid() || obj != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    let ours = BARS.with(|b| b.try_borrow().ok().map(|g| g.iter().any(|b| hwnd == b.hwnd || hwnd == b.glass)));
    // A animação de minimizar (minimize.rs) gera um evento por quadro.
    if ours != Some(false) || hwnd == crate::minimize::overlay() || hwnd == crate::minimize::anim_layer() {
        return;
    }
    // Só janelas de topo: as internas dos apps (vídeo, progresso...) geram eventos sem parar.
    if unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
        return;
    }
    for_bars(|b| {
        if event == EVENT_SYSTEM_FOREGROUND && !crate::dock_first() {
            // Troca de app: pinta já (com a cor do banco não precisa ler a tela).
            b.update_tint();
        }
        // Releitura logo depois, para pegar o fim de animações (restaurar, maximizar).
        if !b.tint_queued {
            b.tint_queued = true;
            unsafe { SetTimer(Some(b.hwnd), TIMER_TINT_EVENT, TINT_THROTTLE_MS, None) };
        }
    });
    // Cada app tem o próprio layout: a sigla acompanha a troca de app na hora.
    if event == EVENT_SYSTEM_FOREGROUND {
        update_keyboard();
    }
}

#[cfg(test)]
mod screen_tests {
    use super::*;

    #[test]
    fn janelas_do_windows_nao_contam_como_tela_cheia() {
        assert!(shell_class("Progman"));
        assert!(shell_class("Windows.UI.Core.CoreWindow"), "Iniciar e pesquisa cobrem o monitor");
        assert!(!shell_class("pygame"));
        assert!(!shell_class("ApplicationFrameWindow"), "jogo da Store");
    }

    #[test]
    fn jogo_um_pixel_maior_que_o_monitor_conta() {
        let m = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        assert!(crate::covers_monitor(RECT { bottom: 1081, ..m }, m, false));
    }

    #[test]
    fn reserva_perdida_e_pedida_de_novo_cada_vez_mais_devagar() {
        let (mut r, t) = (Retry::default(), Instant::now());
        let at = |s: u64| t + Duration::from_secs(s);
        assert!(!r.due(false, t));
        assert!(!r.due(true, t), "o Explorer ainda pode estar aplicando");
        assert!(r.due(true, at(2)));
        assert!(!r.due(true, at(5)));
        assert!(r.due(true, at(6)));
        let asked = (7..607).filter(|&s| r.due(true, at(s))).count();
        assert!((9..=13).contains(&asked), "{asked} pedidos em 10 min");
        assert!(!r.due(false, at(700)));
        assert_eq!(r.tries, 0, "voltou: a próxima perda começa do zero");
    }
}
