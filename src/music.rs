//! Mini player da música, aberto pelo hover no bloco da música da barra de cima: capa grande
//! com o degradê das cores dela, título/artista/álbum, barra de progresso (clicar ou arrastar
//! pula), anterior/tocar/próxima e o volume só do app que está tocando.

use tiny_skia::{IntSize, Pixmap};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};

use crate::media::{self, Action};
use crate::panel::{Event, PanelContent, Widget};

const PREV: u32 = 1;
const PLAY: u32 = 2;
const NEXT: u32 = 3;
const SEEK: u32 = 4;
const VOLUME: u32 = 5;
const MUTE: u32 = 6;

const GLYPH_VOLUME: u16 = 0xE995;
const GLYPH_MUTED: u16 = 0xE74F;

pub struct MusicPanel {
    /// Ponto pedido na barra de progresso, enviado quando o botão do mouse solta.
    pending: Option<f32>,
    /// App lido por último e o volume dele (`None` = sessão de áudio não achada).
    app: String,
    volume: Option<f32>,
    /// Volume de antes do mudo (clique no ícone).
    before_mute: f32,
}

impl MusicPanel {
    pub fn new() -> Self {
        Self { pending: None, app: String::new(), volume: None, before_mute: 0.5 }
    }
}

fn clock(t: f64) -> String {
    let t = t.max(0.0) as u64;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

impl PanelContent for MusicPanel {
    fn width(&self) -> f32 {
        340.0
    }

    fn centered(&self) -> bool {
        true
    }

    fn activate(&self) -> bool {
        false
    }

    fn build(&mut self) -> Vec<Widget> {
        // Soltou a barra de progresso: pula para o ponto (o arrasto só mostra).
        if let Some(v) = self.pending
            && unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000 == 0
        {
            self.pending = None;
            media::seek(v as f64);
        }
        let Some(m) = media::current() else {
            return vec![Widget::Text("Nada tocando agora.".into())];
        };
        if m.app != self.app {
            self.app = m.app.clone();
            self.volume = media::app_volume(&m.app);
        }
        let pos = m.position_now();
        let n = media::COVER;
        let cover = m.cover.and_then(|px| Pixmap::from_vec(px, IntSize::from_wh(n, n)?));
        let mut out = vec![Widget::Player {
            cover,
            title: m.title,
            artist: m.artist,
            album: m.album,
            colors: m.colors.unwrap_or([[72, 72, 84], [38, 38, 46]]),
            progress: pos.map(|(p, e)| (p / e) as f32),
            times: pos.map_or_else(Default::default, |(p, e)| (clock(p), clock(e))),
            playing: m.playing,
            seek: SEEK,
            buttons: [PREV, PLAY, NEXT],
        }];
        if let Some(v) = self.volume {
            let glyph = if v <= 0.001 { GLYPH_MUTED } else { GLYPH_VOLUME };
            out.push(Widget::Slider { id: VOLUME, button: Some((glyph, MUTE)), value: v, label: format!("{}%", (v * 100.0).round()) });
        }
        out
    }

    fn event(&mut self, ev: Event) -> bool {
        match ev {
            Event::Click(PREV) => media::refresh(Some(Action::Previous)),
            Event::Click(PLAY) => media::refresh(Some(Action::PlayPause)),
            Event::Click(NEXT) => media::refresh(Some(Action::Next)),
            Event::Slide(SEEK, v) => self.pending = Some(v),
            Event::Slide(VOLUME, v) => {
                media::set_app_volume(&self.app, v);
                self.volume = Some(v);
                return true;
            }
            Event::Click(MUTE) => {
                let v = self.volume.unwrap_or(0.0);
                let to = if v > 0.001 {
                    self.before_mute = v;
                    0.0
                } else {
                    self.before_mute.max(0.05)
                };
                media::set_app_volume(&self.app, to);
                self.volume = Some(to);
                return true;
            }
            _ => {}
        }
        false
    }
}
