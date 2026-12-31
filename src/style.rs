//! Ícones criados pelo usuário (Configurações > Ícones): fundo, cores, degradê, forma e símbolo.
//!
//! Uma receita vale para todos os apps (tema `custom`) ou para um só. Ficam em
//! `%APPDATA%\Lumina\styles.txt`, uma por linha: `*=...` (todos) ou `nome.exe=...`. Nada é gravado
//! nos ícones do Windows: o desenho é feito ao carregar o ícone, como nos temas de `skin.rs`.

use std::sync::atomic::{AtomicU32, Ordering};

use tiny_skia::Pixmap;

use crate::skin::{self, Art};

/// Nome da receita que vale para todos.
pub const ALL: &str = "*";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fill {
    None,
    Flat,
    Down,
    Diagonal,
    Radial,
}

impl Fill {
    pub const ALL: [Fill; 5] = [Fill::None, Fill::Flat, Fill::Down, Fill::Diagonal, Fill::Radial];

    pub fn label(self) -> &'static str {
        match self {
            Fill::None => "Sem fundo",
            Fill::Flat => "Liso",
            Fill::Down => "Vertical",
            Fill::Diagonal => "Diagonal",
            Fill::Radial => "Redondo",
        }
    }
}

/// Valores de 0 a 1; `corner` em fração do lado (0,5 = círculo).
#[derive(Clone, PartialEq, Debug)]
pub struct Recipe {
    pub fill: Fill,
    pub a: [u8; 3],
    pub b: [u8; 3],
    /// Cor do desenho; `None` = as cores do próprio ícone.
    pub ink: Option<[u8; 3]>,
    pub corner: f32,
    pub size: f32,
    pub opacity: f32,
    pub shine: f32,
    pub shadow: f32,
    /// Símbolo da fonte de ícones do Windows no lugar do desenho do app.
    pub glyph: Option<u16>,
}

const fn preset(fill: Fill, a: [u8; 3], b: [u8; 3], ink: Option<[u8; 3]>, shine: f32) -> Recipe {
    Recipe { fill, a, b, ink, corner: 0.235, size: 0.62, opacity: 1.0, shine, shadow: 0.25, glyph: None }
}

/// Pontos de partida.
pub const PRESETS: [(&str, Recipe); 6] = [
    ("Noite", preset(Fill::Down, [58, 60, 92], [16, 17, 30], Some([236, 238, 255]), 0.35)),
    ("Pôr do sol", preset(Fill::Diagonal, [255, 148, 84], [214, 51, 108], Some([255, 255, 255]), 0.3)),
    ("Oceano", preset(Fill::Diagonal, [54, 190, 222], [28, 78, 190], Some([255, 255, 255]), 0.3)),
    ("Menta", preset(Fill::Down, [206, 246, 226], [122, 214, 178], Some([14, 74, 58]), 0.2)),
    ("Papel", preset(Fill::Flat, [246, 243, 236], [246, 243, 236], None, 0.0)),
    ("Neon", preset(Fill::Radial, [44, 20, 78], [8, 6, 16], Some([92, 255, 214]), 0.6)),
];

/// Símbolos oferecidos (Segoe Fluent Icons / MDL2 Assets).
pub const GLYPHS: [u16; 23] = [
    0xE7FC, 0xE8D6, 0xE714, 0xE722, 0xE8BD, 0xE715, 0xE774, 0xE8B7, 0xEB52, 0xE735, 0xE945, 0xE80F, 0xE713, 0xE721, 0xE719,
    0xE716, 0xE717, 0xE753, 0xE943, 0xE756, 0xE82D, 0xE790, 0xE72E,
];

impl Default for Recipe {
    fn default() -> Self {
        PRESETS[0].1.clone()
    }
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}

impl Recipe {
    fn write(&self) -> String {
        let fill = Fill::ALL.iter().position(|f| *f == self.fill).unwrap_or(0);
        let mut s = format!(
            "fill:{fill};a:{};b:{};corner:{:.3};size:{:.3};opacity:{:.3};shine:{:.3};shadow:{:.3}",
            hex(self.a),
            hex(self.b),
            self.corner,
            self.size,
            self.opacity,
            self.shine,
            self.shadow
        );
        if let Some(c) = self.ink {
            s += &format!(";ink:{}", hex(c));
        }
        if let Some(g) = self.glyph {
            s += &format!(";glyph:{g:04X}");
        }
        s
    }

    fn read(text: &str) -> Recipe {
        let mut r = Recipe { ink: None, ..Recipe::default() };
        for (k, v) in text.split(';').filter_map(|p| p.split_once(':')) {
            let num = |lo: f32, hi: f32, d: f32| v.trim().parse::<f32>().ok().filter(|x| x.is_finite()).map_or(d, |x| x.clamp(lo, hi));
            let color = |d| crate::config::parse_hex(v).unwrap_or(d);
            match k.trim() {
                "fill" => r.fill = v.trim().parse::<usize>().ok().and_then(|i| Fill::ALL.get(i).copied()).unwrap_or(r.fill),
                "a" => r.a = color(r.a),
                "b" => r.b = color(r.b),
                "ink" => r.ink = crate::config::parse_hex(v),
                "corner" => r.corner = num(0.0, 0.5, r.corner),
                "size" => r.size = num(0.3, 1.0, r.size),
                "opacity" => r.opacity = num(0.0, 1.0, r.opacity),
                "shine" => r.shine = num(0.0, 1.0, r.shine),
                "shadow" => r.shadow = num(0.0, 1.0, r.shadow),
                "glyph" => r.glyph = u16::from_str_radix(v.trim(), 16).ok(),
                _ => {}
            }
        }
        r
    }
}

fn path() -> std::path::PathBuf {
    crate::apps::config_path().with_file_name("styles.txt")
}

fn find(text: &str, key: &str) -> Option<Recipe> {
    text.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim().eq_ignore_ascii_case(key)).map(|(_, v)| Recipe::read(v))
}

/// Receita gravada de `key` ([`ALL`] ou o nome do app no `icons.txt`).
pub fn get(key: &str) -> Option<Recipe> {
    find(&std::fs::read_to_string(path()).ok()?, key)
}

/// Quantas vezes as receitas mudaram: o dock compara para saber se refaz os ícones.
static REV: AtomicU32 = AtomicU32::new(0);

pub fn rev() -> u32 {
    REV.load(Ordering::Acquire)
}

fn replace(text: &str, key: &str, r: Option<&Recipe>) -> String {
    let mut lines: Vec<String> =
        text.lines().filter(|l| !l.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))).map(String::from).collect();
    lines.extend(r.map(|r| format!("{key}={}", r.write())));
    lines.join("\n") + "\n"
}

/// Grava (ou apaga, com `None`) a receita de `key`.
pub fn set(key: &str, r: Option<&Recipe>) {
    let p = path();
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return crate::log::line(&format!("estilo do ícone: não li o styles.txt ({e})")),
    };
    let temp = p.with_extension("tmp");
    let done = p.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&temp, replace(&text, key, r))).and_then(|_| std::fs::rename(&temp, &p));
    match done {
        Ok(()) => {
            REV.fetch_add(1, Ordering::AcqRel);
        }
        Err(e) => crate::log::line(&format!("estilo do ícone: não gravou ({e})")),
    }
}

/// Ícone de `source` pela receita dele ou, no tema próprio (`all`), pela de todos.
pub fn icon(source: &str, size: i32, all: bool) -> Option<Pixmap> {
    let text = std::fs::read_to_string(path()).ok();
    let of = |key: &str| text.as_deref().and_then(|t| find(t, key));
    let r = match of(&crate::apps::icon_key(source)) {
        Some(r) => r,
        None if all => of(ALL).unwrap_or_default(),
        None => return None,
    };
    let raw = crate::apps::load_icon(source, skin::SOURCE)?;
    Some(draw(&raw, Art::of(&raw, false).as_ref(), size, &r))
}

/// Desenha um ícone pela receita. `raw`: o ícone original, grande; `art`: o símbolo tirado dele.
pub fn draw(raw: &Pixmap, art: Option<&Art>, size: i32, r: &Recipe) -> Pixmap {
    let n = size.max(8) as usize;
    let s = n as f32;
    let mut out = Pixmap::new(n as u32, n as u32).expect("tamanho do ícone");
    let glyph = r.glyph.and_then(skin::glyph_art);
    // Cor e cobertura do desenho, já no tamanho e no lugar.
    let ink = r.ink.map(|c| c.map(|v| v as f32 / 255.0));
    let mark = match (glyph.as_ref().or(art), ink) {
        (Some(a), Some(c)) => Mark::flat(a, s * r.size, c),
        (Some(a), None) if glyph.is_some() => Mark::flat(a, s * r.size, [1.0; 3]),
        _ => Mark::photo(raw, s * r.size),
    };
    let (ox, oy) = ((n - mark.w.min(n)) / 2, (n - mark.h.min(n)) / 2);
    // Sombra: a cobertura borrada, um pouco para baixo.
    let mut shade = vec![0.0f32; n * n];
    if r.shadow > 0.0 {
        let drop = (s * 0.03).round() as usize;
        for y in 0..mark.h.min(n) {
            for x in 0..mark.w.min(n) {
                if let Some(v) = shade.get_mut((y + oy + drop) * n + x + ox) {
                    *v = mark.px[y * mark.w + x][3];
                }
            }
        }
        shade = skin::blur(&skin::blur(&shade, n, n, (s * 0.02).ceil() as usize), n, n, (s * 0.02).ceil() as usize);
    }
    let (a, b) = (r.a.map(|v| v as f32 / 255.0), r.b.map(|v| v as f32 / 255.0));
    let rim = (s / 60.0).max(1.0);
    for (i, px) in out.data_mut().chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % n, i / n);
        let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
        let body = if r.fill == Fill::None { 0.0 } else { skin::rounded(cx, cy, s, 0.0, r.corner) };
        // Cor pré-multiplicada e alfa.
        let mut c = [0.0f32; 4];
        let mut over = |v: [f32; 3], k: f32| {
            for j in 0..3 {
                c[j] = v[j] * k + c[j] * (1.0 - k);
            }
            c[3] = k + c[3] * (1.0 - k);
        };
        if body > 0.0 {
            let t = match r.fill {
                Fill::None | Fill::Flat => 0.0,
                Fill::Down => cy / s,
                Fill::Diagonal => (cx + cy) / (2.0 * s),
                Fill::Radial => ((cx / s - 0.5).hypot(cy / s - 0.4) / 0.72).min(1.0),
            };
            over([0, 1, 2].map(|j| a[j] + (b[j] - a[j]) * t), body * r.opacity);
            let edge = (body - skin::rounded(cx, cy, s, rim, r.corner)).max(0.0);
            over([1.0; 3], edge * r.shine * (0.25 + 0.75 * ((cx + cy) / s - 1.0).abs().powf(1.2)));
        }
        // A sombra não vaza para fora do fundo.
        let room = if r.fill == Fill::None { 1.0 } else { body };
        over([0.0; 3], shade[i] * r.shadow * 0.8 * room);
        if (ox..ox + mark.w).contains(&x) && (oy..oy + mark.h).contains(&y) {
            let [mr, mg, mb, ma] = mark.px[(y - oy) * mark.w + x - ox];
            over([mr, mg, mb], ma * room);
        }
        let a8 = (c[3] * 255.0 + 0.5) as u8;
        px.copy_from_slice(&[0, 1, 2, 3].map(|j| ((c[j] * 255.0 + 0.5) as u8).min(a8)));
    }
    out
}

/// O desenho do meio: cor (sem pré-multiplicar) e cobertura de cada ponto.
struct Mark {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

impl Mark {
    /// Uma cor só; os tons do desenho viram mais claro e mais escuro dela.
    fn flat(art: &Art, side: f32, c: [f32; 3]) -> Mark {
        let k = side / art.w.max(art.h) as f32;
        let (w, h) = (((art.w as f32 * k).round() as usize).max(1), ((art.h as f32 * k).round() as usize).max(1));
        let lit: Vec<f32> = art.shade.iter().zip(&art.cover).map(|(v, c)| v * c).collect();
        let (lit, cover) = (skin::scale(&lit, art.w, art.h, w, h), skin::scale(&art.cover, art.w, art.h, w, h));
        let px = lit.iter().zip(&cover).map(|(l, a)| {
            let v = if *a > 0.0 { 0.45 + 0.55 * (l / a).min(1.0) } else { 0.0 };
            [c[0] * v, c[1] * v, c[2] * v, a.min(1.0)]
        });
        Mark { w, h, px: px.collect() }
    }

    /// O ícone como ele é.
    fn photo(raw: &Pixmap, side: f32) -> Mark {
        let (rw, rh) = (raw.width() as usize, raw.height() as usize);
        let k = side / rw.max(rh) as f32;
        let (w, h) = (((rw as f32 * k).round() as usize).max(1), ((rh as f32 * k).round() as usize).max(1));
        let ch = [0, 1, 2, 3].map(|j| {
            let v: Vec<f32> = raw.data().chunks_exact(4).map(|p| p[j] as f32 / 255.0).collect();
            skin::scale(&v, rw, rh, w, h)
        });
        let px = (0..w * h).map(|i| {
            let a = ch[3][i].min(1.0);
            let un = |v: f32| if a > 0.0 { (v / a).min(1.0) } else { 0.0 };
            [un(ch[0][i]), un(ch[1][i]), un(ch[2][i]), a]
        });
        Mark { w, h, px: px.collect() }
    }
}

/// Matiz (0..1), saturação e luz de uma cor.
pub fn to_hsl(c: [u8; 3]) -> [f32; 3] {
    let [r, g, b] = c.map(|v| v as f32 / 255.0);
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((hi + lo) / 2.0, hi - lo);
    if d < 1e-4 {
        return [0.0, 0.0, l];
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-4);
    let h = if hi == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if hi == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    [h / 6.0, s.min(1.0), l]
}

pub fn from_hsl([h, s, l]: [f32; 3]) -> [u8; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let f = |n: f32| {
        let k = (h * 6.0 + n).rem_euclid(6.0);
        let v = l - c / 2.0 + c * (2.0 - (k - 3.0).abs()).clamp(0.0, 1.0).min(1.0);
        // `k` = 3 é o topo do canal.
        (v.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    [f(3.0), f(1.0), f(5.0)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cor_vai_e_volta() {
        for c in [[255, 0, 0], [0, 255, 0], [0, 0, 255], [31, 79, 216], [200, 52, 46], [12, 200, 180], [128, 128, 128], [0, 0, 0], [255, 255, 255]] {
            let back = from_hsl(to_hsl(c));
            assert!(c.iter().zip(&back).all(|(a, b)| a.abs_diff(*b) <= 1), "{c:?} -> {back:?}");
        }
    }

    #[test]
    fn receita_grava_le_e_nao_mexe_nas_outras() {
        let r = Recipe { glyph: Some(0xE713), corner: 0.5, ..PRESETS[1].1.clone() };
        let text = replace("outro.exe=fill:1;a:FF0000\n", "App.exe", Some(&r));
        assert_eq!(find(&text, "app.EXE").unwrap(), r);
        assert_eq!(find(&text, "outro.exe").unwrap().a, [255, 0, 0]);
        assert_eq!(replace(&text, "app.exe", None), "outro.exe=fill:1;a:FF0000\n");
        // Arquivo estragado não derruba nada.
        let odd = Recipe::read("fill:99;corner:NaN;size:900;a:zz;glyph:xyz");
        assert_eq!((odd.size, odd.glyph, odd.corner), (1.0, None, Recipe::default().corner));
    }

    #[test]
    fn desenha_fundo_degrade_e_original() {
        let mut raw = Pixmap::new(256, 256).unwrap();
        raw.fill(tiny_skia::Color::from_rgba8(0, 200, 0, 255));
        let mut r = Recipe { fill: Fill::Down, a: [255, 0, 0], b: [0, 0, 255], ink: None, size: 0.4, shine: 0.0, shadow: 0.0, ..Recipe::default() };
        let p = draw(&raw, None, 64, &r);
        let at = |p: &Pixmap, x, y| p.pixel(x, y).map(|c| (c.red(), c.green(), c.blue(), c.alpha())).unwrap();
        assert_eq!(at(&p, 0, 0).3, 0, "canto redondo");
        assert!(at(&p, 32, 2).0 > 230 && at(&p, 32, 61).2 > 230, "degradê de cima para baixo");
        assert_eq!(at(&p, 32, 32), (0, 200, 0, 255), "cores do próprio ícone");
        r.fill = Fill::None;
        assert_eq!(at(&draw(&raw, None, 64, &r), 32, 4).3, 0, "sem fundo");
    }
}
