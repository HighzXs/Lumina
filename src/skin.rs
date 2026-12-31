//! Temas dos ícones do dock: redesenha o ícone de cada app num estilo só (preto e branco, grafite,
//! minimalista, claro ou Liquid Glass). A conversão acontece uma vez, ao carregar o ícone; depois o dock
//! desenha a imagem pronta, como qualquer outra.
//!
//! O ícone vem grande do Windows ([`SOURCE`]) e vira um símbolo ([`Art`]): se ele já é uma placa
//! colorida com um desenho em cima (Discord, Spotify), a placa sai e fica o desenho; senão (Chrome,
//! pasta) fica a silhueta inteira. O símbolo vai para o meio de um quadrado de cantos redondos.

use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use tiny_skia::Pixmap;

/// Tamanho em que o ícone é pedido ao Windows para ser convertido.
pub const SOURCE: i32 = 256;
/// Raio dos cantos do quadrado, em fração do lado.
const CORNER: f32 = 0.235;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Skin {
    /// O ícone como ele é.
    Normal,
    /// O mesmo ícone, sem cor.
    Mono,
    /// Quadrado cinza-escuro, desenho em tons de branco.
    Graphite,
    /// Preto puro e branco puro, sem meio-tom: só o contorno e as divisas do desenho.
    Minimal,
    /// Quadrado branco, desenho escuro.
    Light,
    /// Quadrado de vidro transparente, desenho branco.
    Glass,
    /// O mesmo com desenho escuro, para o Windows no tema claro. Não aparece na lista.
    GlassInk,
    /// Feito pelo usuário na aba Ícones (`style.rs`).
    Custom,
}

impl Skin {
    /// Os que aparecem nas Configurações, na ordem.
    pub const ALL: [Skin; 6] = [Skin::Normal, Skin::Mono, Skin::Graphite, Skin::Minimal, Skin::Light, Skin::Glass];

    /// Valor de `icon_theme` em `settings.txt`.
    pub fn key(self) -> &'static str {
        match self {
            Skin::Normal => "normal",
            Skin::Mono => "mono",
            Skin::Graphite => "graphite",
            Skin::Minimal => "minimal",
            Skin::Light => "light",
            Skin::Glass | Skin::GlassInk => "glass",
            Skin::Custom => "custom",
        }
    }

    pub fn from_key(key: &str) -> Skin {
        Skin::ALL.into_iter().chain([Skin::Custom]).find(|s| s.key() == key).unwrap_or(Skin::Normal)
    }

    pub fn label(self) -> &'static str {
        match self {
            Skin::Normal => "Normal",
            Skin::Mono => "Preto e branco",
            Skin::Graphite => "Grafite",
            Skin::Minimal => "Minimalista",
            Skin::Light => "Claro",
            Skin::Glass | Skin::GlassInk => "Liquid Glass",
            Skin::Custom => "Meu estilo",
        }
    }

    /// Como o tema fica com o Windows claro (`light`) ou escuro.
    pub fn on(self, light: impl FnOnce() -> bool) -> Skin {
        if self == Skin::Glass && light() { Skin::GlassInk } else { self }
    }
}

/// Tema em uso.
pub fn current() -> Skin {
    crate::config::icon_theme().on(crate::light_theme)
}

/// Tema com que os ícones do dock foram pedidos pela última vez.
static SHOWN: AtomicU8 = AtomicU8::new(u8::MAX);
static SHOWN_REV: AtomicU32 = AtomicU32::new(0);

/// O tema mudou desde a última pergunta? (A primeira só anota.)
pub fn changed() -> bool {
    let now = current() as u8;
    let old = SHOWN.swap(now, Ordering::AcqRel);
    let rev = crate::style::rev();
    let styled = SHOWN_REV.swap(rev, Ordering::AcqRel) != rev;
    (old != now || styled) && old != u8::MAX
}

/// Ícone de `source` já no tema `skin`, para o dock.
pub fn icon(source: &str, size: i32, skin: Skin) -> Option<Pixmap> {
    if let Some(icon) = crate::style::icon(source, size, skin == Skin::Custom) {
        return Some(icon);
    }
    if matches!(skin, Skin::Normal | Skin::Custom) {
        return crate::apps::load_icon(source, size);
    }
    if skin == Skin::Minimal
        && !crate::apps::has_override(source)
        && let Some(art) = symbol(source)
    {
        return Some(tile(&art, size, skin));
    }
    dress(&crate::apps::load_icon(source, SOURCE)?, size, skin)
}

/// Converte um ícone (RGBA pré-multiplicado) para o tema, num quadrado de `size` pixels.
pub fn dress(icon: &Pixmap, size: i32, skin: Skin) -> Option<Pixmap> {
    match skin {
        Skin::Normal | Skin::Custom => Some(icon.clone()),
        Skin::Mono => mono(icon, size),
        Skin::Minimal => Some(tile(&Art::of(icon, true)?, size, skin)),
        _ => Some(tile(&Art::of(icon, false)?, size, skin)),
    }
}

/// O mesmo ícone em tons de cinza, com um pouco mais de contraste, na proporção original.
fn mono(icon: &Pixmap, size: i32) -> Option<Pixmap> {
    let src = Plane::read(icon);
    let (w, h) = (icon.width() as f32, icon.height() as f32);
    let k = size as f32 / w.max(h);
    let (tw, th) = ((w * k).round().max(1.0) as usize, (h * k).round().max(1.0) as usize);
    let lum: Vec<f32> = src.rgb.iter().zip(&src.alpha).map(|(c, a)| ((luma(*c) - 0.5) * 1.15 + 0.5).clamp(0.0, 1.0) * a).collect();
    let (lum, alpha) = (scale(&lum, src.w, src.h, tw, th), scale(&src.alpha, src.w, src.h, tw, th));
    let mut out = Pixmap::new(tw as u32, th as u32)?;
    for ((px, l), a) in out.data_mut().chunks_exact_mut(4).zip(lum).zip(alpha) {
        let v = (l.min(a) * 255.0 + 0.5) as u8;
        px.copy_from_slice(&[v, v, v, (a * 255.0 + 0.5) as u8]);
    }
    Some(out)
}

fn luma([r, g, b]: [f32; 3]) -> f32 {
    0.299 * r + 0.587 * g + 0.114 * b
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Um ícone em ponto flutuante (0..1), com a cor sem o alfa.
struct Plane {
    w: usize,
    h: usize,
    rgb: Vec<[f32; 3]>,
    alpha: Vec<f32>,
}

impl Plane {
    fn read(pm: &Pixmap) -> Self {
        let (mut rgb, mut alpha) = (Vec::new(), Vec::new());
        for p in pm.data().chunks_exact(4) {
            let a = p[3] as f32;
            rgb.push(if p[3] == 0 { [0.0; 3] } else { [0, 1, 2].map(|i| (p[i] as f32 / a).min(1.0)) });
            alpha.push(a / 255.0);
        }
        Self { w: pm.width() as usize, h: pm.height() as usize, rgb, alpha }
    }
}

/// O símbolo tirado de um ícone: brilho e cobertura (0..1) de cada ponto, sem margens.
pub struct Art {
    pub w: usize,
    pub h: usize,
    pub shade: Vec<f32>,
    pub cover: Vec<f32>,
    /// Tamanho no quadrado, em fração do lado.
    fill: f32,
}

impl Art {
    /// `flat`: só duas cores, sem meio-tom.
    pub fn of(icon: &Pixmap, flat: bool) -> Option<Art> {
        let p = Plane::read(icon);
        if p.w < 4 || p.h < 4 {
            return None;
        }
        let n = p.w.min(p.h) as f32;
        if let Some(cover) = p.on_plate(flat) {
            return Art { w: p.w, h: p.h, shade: vec![1.0; cover.len()], cover, fill: if flat { 0.66 } else { 0.60 } }.trim();
        }
        if flat {
            return Art { w: p.w, h: p.h, shade: vec![1.0; p.alpha.len()], cover: p.outline(n), fill: 0.70 }.trim();
        }
        // Silhueta inteira, com o brilho esticado para usar a faixa toda.
        let lum: Vec<f32> = p.rgb.iter().map(|c| luma(*c)).collect();
        let inside = || lum.iter().zip(&p.alpha).filter(|(_, a)| **a > 0.5).map(|(l, _)| *l);
        let (lo, hi) = (percentile(inside(), 0.04), percentile(inside(), 0.96));
        let shade = lum.iter().map(|l| ((l - lo) / (hi - lo).max(0.16)).clamp(0.0, 1.0)).collect();
        Art { w: p.w, h: p.h, shade, cover: p.alpha, fill: 0.66 }.trim()
    }

    /// Corta o que está vazio em volta. `None` = nada desenhado.
    fn trim(self) -> Option<Art> {
        let (mut l, mut t, mut r, mut b) = (self.w, self.h, 0, 0);
        for (i, c) in self.cover.iter().enumerate() {
            if *c > 0.15 {
                let (x, y) = (i % self.w, i / self.w);
                (l, t, r, b) = (l.min(x), t.min(y), r.max(x + 1), b.max(y + 1));
            }
        }
        if l >= r {
            return None;
        }
        let cut = |v: &[f32]| (t..b).flat_map(|y| v[y * self.w + l..y * self.w + r].to_vec()).collect();
        Some(Art { w: r - l, h: b - t, shade: cut(&self.shade), cover: cut(&self.cover), fill: self.fill })
    }
}

/// Valor abaixo do qual está a fração `q` dos números (0..1).
fn percentile(values: impl Iterator<Item = f32>, q: f32) -> f32 {
    const BINS: usize = 1024;
    let mut hist = [0u32; BINS];
    let mut n = 0;
    for v in values {
        hist[((v * BINS as f32) as usize).min(BINS - 1)] += 1;
        n += 1;
    }
    let mut left = (n as f32 * q) as u32;
    for (i, c) in hist.iter().enumerate() {
        if *c > left {
            return i as f32 / BINS as f32;
        }
        left -= c;
    }
    1.0
}

impl Plane {
    /// O desenho por cima da placa, se o ícone for uma placa de cor lisa (ou em degradê) com algo
    /// em cima. A cor da placa é a da faixa perto da borda, como um plano `a + b·x + c·y`.
    fn on_plate(&self, flat: bool) -> Option<Vec<f32>> {
        let (w, h) = (self.w, self.h);
        let solid = self.alpha.iter().sum::<f32>() / self.alpha.len() as f32;
        if solid < 0.74 {
            return None;
        }
        let n = w.min(h) as f32;
        let body = erode(&self.alpha, w, h, (n * 0.015) as usize + 1);
        let deep = erode(&self.alpha, w, h, (n * 0.05) as usize + 1);
        let ring: Vec<usize> = (0..w * h).filter(|&i| body[i] > 0.9 && deep[i] < 0.9).collect();
        let at = |i: usize| [1.0, (i % w) as f32 / w as f32, (i / w) as f32 / h as f32];
        let middle = [0, 1, 2].map(|c| percentile(ring.iter().map(|&i| self.rgb[i][c]), 0.5));
        let mut fits: Vec<usize> = ring.iter().copied().filter(|&i| (0..3).all(|c| (self.rgb[i][c] - middle[c]).abs() < 0.27)).collect();
        let mut plane = [[0.0f32; 3]; 3];
        for _ in 0..3 {
            if fits.len() < 20 {
                return None;
            }
            plane = fit(fits.iter().map(|&i| (at(i), self.rgb[i])))?;
            fits = ring.iter().copied().filter(|&i| dist(tone(&plane, at(i)), self.rgb[i]) < 0.18).collect();
        }
        // Só é placa se quase toda a borda tem a mesma cor (a sacola da Store e a pasta não têm).
        if (fits.len() as f32) < ring.len() as f32 * 0.86 {
            return None;
        }
        let away: Vec<f32> = (0..w * h).map(|i| if body[i] > 0.5 { dist(tone(&plane, at(i)), self.rgb[i]) } else { 0.0 }).collect();
        let inside = || (0..w * h).filter(|&i| body[i] > 0.5);
        let top = percentile(inside().map(|i| away[i] / 1.7321), 0.99) * 1.7321;
        let (from, over) = if flat { (0.48, 0.14) } else { (0.18, 0.5) };
        let cover: Vec<f32> = away.iter().map(|d| ((d / top.max(0.01) - from) / over).clamp(0.0, 1.0)).collect();
        let share = inside().map(|i| cover[i]).sum::<f32>() / inside().count().max(1) as f32;
        if top <= 0.35 || !(0.03..0.62).contains(&share) {
            return None;
        }
        Some(if flat { self.main_mark(cover) } else { cover })
    }

    /// Desenho branco com enfeite colorido (a seta do WebDark e o rastro dela): em duas cores os dois
    /// virariam uma mancha só, então fica o branco.
    fn main_mark(&self, cover: Vec<f32>) -> Vec<f32> {
        let white: Vec<f32> = self.rgb.iter().map(|c| ((c[0].min(c[1]).min(c[2]) - 0.72) / 0.16).clamp(0.0, 1.0)).collect();
        let all: f32 = cover.iter().sum();
        let kept: f32 = cover.iter().zip(&white).map(|(c, w)| c * w).sum();
        if (0.25..0.75).contains(&(kept / all.max(1.0))) {
            cover.iter().zip(&white).map(|(c, w)| c * w).collect()
        } else {
            cover
        }
    }

    /// Silhueta cheia com as divisas entre as cores abertas em linhas. `n`: menor lado.
    fn outline(&self, n: f32) -> Vec<f32> {
        let (w, h) = (self.w, self.h);
        // Fora da silhueta, a cor do meio: a borda dela não conta como divisa.
        let middle = [0, 1, 2].map(|c| percentile((0..w * h).filter(|&i| self.alpha[i] > 0.5).map(|i| self.rgb[i][c]), 0.5));
        let soft = (n * 0.012).round().max(1.0) as usize;
        let color = [0, 1, 2].map(|c| {
            let v: Vec<f32> = (0..w * h).map(|i| self.rgb[i][c] * self.alpha[i] + middle[c] * (1.0 - self.alpha[i])).collect();
            blur(&blur(&v, w, h, soft), w, h, soft)
        });
        let far = (n * 0.012).round().max(1.0) as usize;
        let steep: Vec<f32> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let (l, r) = (y * w + x.saturating_sub(far), y * w + (x + far).min(w - 1));
                let (t, b) = (y.saturating_sub(far) * w + x, (y + far).min(h - 1) * w + x);
                let jump = |p: usize, q: usize| color.iter().map(|c| (c[p] - c[q]).powi(2)).sum::<f32>();
                jump(l, r).max(jump(t, b)).sqrt()
            })
            .collect();
        let inner = erode(&self.alpha, w, h, (n * 0.028) as usize + 1);
        let hard: Vec<f32> = self.alpha.iter().map(|a| ((a - 0.4) / 0.2).clamp(0.0, 1.0)).collect();
        let whole = hard.iter().sum::<f32>();
        // Ícone cheio de detalhe: sobe o corte até sobrar silhueta.
        let mut cut = 0.12;
        loop {
            let line: Vec<f32> = steep.iter().zip(&inner).map(|(g, e)| if *g > cut && *e > 0.5 { 1.0 } else { 0.0 }).collect();
            let line = blur(&line, w, h, soft);
            let out: Vec<f32> = hard.iter().zip(&line).map(|(a, l)| a * (1.0 - ((l - 0.25) / 0.3).clamp(0.0, 1.0))).collect();
            if cut > 0.5 || out.iter().sum::<f32>() > whole * 0.62 {
                return out;
            }
            cut *= 1.5;
        }
    }
}

/// Cor do plano no ponto `p`.
fn tone(plane: &[[f32; 3]; 3], p: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|c| plane[c][0] * p[0] + plane[c][1] * p[1] + plane[c][2] * p[2])
}

/// Plano de cor que melhor passa pelos pontos (mínimos quadrados), um por canal.
fn fit(points: impl Iterator<Item = ([f32; 3], [f32; 3])>) -> Option<[[f32; 3]; 3]> {
    let (mut m, mut v) = ([[0.0f64; 3]; 3], [[0.0f64; 3]; 3]);
    for (p, c) in points {
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += (p[i] * p[j]) as f64;
                v[j][i] += (p[i] * c[j]) as f64;
            }
        }
    }
    let det = |m: &[[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(&m);
    if d.abs() < 1e-9 {
        return None;
    }
    Some(v.map(|v| {
        [0, 1, 2].map(|k| {
            let mut a = m;
            for i in 0..3 {
                a[i][k] = v[i];
            }
            (det(&a) / d) as f32
        })
    }))
}

/// Passa `f` em cada linha e depois em cada coluna.
fn both_ways(v: &[f32], w: usize, h: usize, f: impl Fn(&[f32], &mut [f32])) -> Vec<f32> {
    let mut out = vec![0.0; v.len()];
    for (a, b) in v.chunks_exact(w).zip(out.chunks_exact_mut(w)) {
        f(a, b);
    }
    let (mut col, mut res) = (vec![0.0; h], vec![0.0; h]);
    for x in 0..w {
        for y in 0..h {
            col[y] = out[y * w + x];
        }
        f(&col, &mut res);
        for y in 0..h {
            out[y * w + x] = res[y];
        }
    }
    out
}

/// Menor valor em volta (`r` pixels para cada lado); fora da imagem conta como vazio.
fn erode(v: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    both_ways(v, w, h, |a, b| {
        for i in 0..a.len() {
            b[i] = if i < r || i + r >= a.len() { 0.0 } else { a[i - r..=i + r].iter().copied().fold(1.0, f32::min) };
        }
    })
}

/// Média em volta (`r` pixels para cada lado).
pub fn blur(v: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    both_ways(v, w, h, |a, b| {
        for i in 0..a.len() {
            let part = &a[i.saturating_sub(r)..(i + r + 1).min(a.len())];
            b[i] = part.iter().sum::<f32>() / part.len() as f32;
        }
    })
}

/// Muda o tamanho pela média de quem cai em cada pixel (ampliando, mistura os vizinhos).
pub fn scale(v: &[f32], w: usize, h: usize, tw: usize, th: usize) -> Vec<f32> {
    // Para cada pixel de saída: o primeiro de entrada e o peso de cada um.
    let weights = |from: usize, to: usize| -> Vec<(usize, Vec<f32>)> {
        let k = from as f32 / to as f32;
        let reach = k.max(1.0);
        (0..to)
            .map(|i| {
                let c = (i as f32 + 0.5) * k - 0.5;
                let (a, b) = ((c - reach).ceil().max(0.0) as usize, ((c + reach).floor() as usize).min(from - 1));
                let mut w: Vec<f32> = (a..=b).map(|x| (1.0 - (x as f32 - c).abs() / reach).max(0.0)).collect();
                let sum: f32 = w.iter().sum::<f32>().max(1e-6);
                w.iter_mut().for_each(|w| *w /= sum);
                (a, w)
            })
            .collect()
    };
    let (wx, wy) = (weights(w, tw), weights(h, th));
    let rows: Vec<f32> = v
        .chunks_exact(w)
        .flat_map(|line| wx.iter().map(|(a, w)| w.iter().zip(&line[*a..]).map(|(w, v)| w * v).sum::<f32>()))
        .collect();
    wy.iter()
        .flat_map(|(a, w)| {
            let rows = &rows;
            (0..tw).map(move |x| w.iter().enumerate().map(|(i, w)| w * rows[(a + i) * tw + x]).sum::<f32>())
        })
        .collect()
}

/// Cobertura de um quadrado de cantos redondos (lado `s`, recuado `inset`) no ponto dado.
pub fn rounded(x: f32, y: f32, s: f32, inset: f32, corner: f32) -> f32 {
    let (half, r) = (s / 2.0 - inset, (s * corner - inset).max(0.0));
    let (qx, qy) = ((x - s / 2.0).abs() - half + r, (y - s / 2.0).abs() - half + r);
    let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
    (0.5 - d).clamp(0.0, 1.0)
}

/// O símbolo no meio do quadrado do tema.
fn tile(art: &Art, size: i32, skin: Skin) -> Pixmap {
    let n = size.max(8) as usize;
    let s = n as f32;
    let mut out = Pixmap::new(n as u32, n as u32).expect("tamanho do ícone");
    let k = s * art.fill / art.w.max(art.h) as f32;
    let (gw, gh) = (((art.w as f32 * k).round() as usize).clamp(1, n), ((art.h as f32 * k).round() as usize).clamp(1, n));
    // O brilho vai junto da cobertura: na borda ele não mistura com o que está fora do desenho.
    let lit: Vec<f32> = art.shade.iter().zip(&art.cover).map(|(v, c)| v * c).collect();
    let (lit, cover) = (scale(&lit, art.w, art.h, gw, gh), scale(&art.cover, art.w, art.h, gw, gh));
    let (ox, oy) = ((n - gw) / 2, (n - gh) / 2);
    let rim = (s / 60.0).max(1.0);
    for (i, px) in out.data_mut().chunks_exact_mut(4).enumerate() {
        let (x, y) = (i % n, i / n);
        let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
        let body = rounded(cx, cy, s, 0.0, CORNER);
        if body <= 0.0 {
            continue;
        }
        let t = cy / s;
        let edge = (body - rounded(cx, cy, s, rim, CORNER)).max(0.0);
        // A luz da borda é mais forte em cima à esquerda e embaixo à direita, como no dock.
        let shine = edge * (0.25 + 0.75 * ((cx + cy) / s - 1.0).abs().powf(1.2));
        // Cinza e alfa do quadrado, e quanto de branco a borda soma.
        let (gray, alpha, shine) = match skin {
            Skin::Minimal => (0.0, body, 0.0),
            Skin::Light => (1.0 - 0.086 * t, body, 0.0),
            Skin::Glass | Skin::GlassInk => (1.0, body * (0.30 - 0.16 * t), shine * 0.85),
            _ => (0.227 - 0.133 * t, body, shine * 0.22),
        };
        let (mut c, mut a) = (gray * alpha, alpha);
        let mut over = |v: f32, k: f32| {
            c = v * k + c * (1.0 - k);
            a = k + a * (1.0 - k);
        };
        over(1.0, shine);
        if (ox..ox + gw).contains(&x) && (oy..oy + gh).contains(&y) {
            let j = (y - oy) * gw + x - ox;
            let v = if cover[j] > 0.0 { (lit[j] / cover[j]).min(1.0) } else { 0.0 };
            let ink = match skin {
                Skin::Minimal => 1.0,
                // Desenho de placa (brilho 1 em tudo) vira tinta escura; silhueta mantém os tons.
                Skin::Light | Skin::GlassInk if art.shade.iter().all(|v| *v >= 1.0) => 0.11,
                Skin::Light | Skin::GlassInk => 0.10 + 0.62 * v,
                Skin::Glass => 0.55 + 0.45 * v,
                _ => (0.42 + 0.58 * v) * 0.98,
            };
            over(ink, cover[j].min(1.0) * body);
        }
        let a8 = (a * 255.0 + 0.5) as u8;
        let v = ((c * 255.0 + 0.5) as u8).min(a8);
        px.copy_from_slice(&[v, v, v, a8]);
    }
    out
}

/// Itens do próprio Windows, que no tema Minimalista usam o símbolo da fonte de ícones dele: o desenho
/// original é cheio de volume e não vira um traço limpo.
fn symbol(source: &str) -> Option<Art> {
    let s = source.to_lowercase();
    let (glyph, full) = if s == crate::stacks::DOWNLOADS {
        (0xE896, false)
    } else if s == crate::stacks::TRASH {
        (0xE74D, false)
    } else if s == crate::stacks::TRASH_FULL_ICON {
        (0xE74D, true)
    } else {
        let name = s.rsplit('\\').next().unwrap_or(&s);
        let glyph = match name {
            "explorer.exe" => 0xE8D5,
            "notepad.exe" => 0xE70B,
            "calc.exe" => 0xE8EF,
            "cmd.exe" | "powershell.exe" | "pwsh.exe" | "wt.exe" => 0xE756,
            "taskmgr.exe" => 0xE9D9,
            "mspaint.exe" => 0xE790,
            _ if name.starts_with("microsoft.windowsstore_") => 0xE719,
            _ if name.starts_with("microsoft.windowsnotepad_") => 0xE70B,
            _ if name.starts_with("microsoft.windowscalculator_") => 0xE8EF,
            _ if name.starts_with("microsoft.windowsterminal_") => 0xE756,
            _ if name.starts_with("microsoft.windowscamera_") => 0xE722,
            _ if name.starts_with("microsoft.windowsalarms_") => 0xE823,
            _ if name.starts_with("microsoft.windows.photos_") => 0xE91B,
            _ if name.starts_with("microsoft.paint_") => 0xE790,
            _ if name.starts_with("windows.immersivecontrolpanel_") => 0xE713,
            _ => return None,
        };
        (glyph, false)
    };
    let (w, h, mut cover) = glyph_mask(glyph)?;
    if full {
        fill_bottom(&mut cover, w, h);
    }
    Art { w, h, shade: vec![1.0; cover.len()], cover, fill: 0.62 }.trim()
}

/// Lixeira cheia: pinta a parte de baixo do que está fechado pelo contorno.
fn fill_bottom(cover: &mut [f32], w: usize, h: usize) {
    let mut out = vec![false; w * h];
    let mut todo: Vec<usize> = (0..w * h).filter(|i| i % w == 0 || i % w == w - 1 || i / w == 0 || i / w == h - 1).collect();
    while let Some(i) = todo.pop() {
        if out[i] || cover[i] > 0.5 {
            continue;
        }
        out[i] = true;
        let (x, y) = (i % w, i / w);
        for (ok, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
            if ok {
                todo.push(j);
            }
        }
    }
    let inked = |y: &usize| cover[y * w..(y + 1) * w].iter().any(|c| *c > 0.5);
    let (Some(top), Some(bottom)) = ((0..h).find(inked), (0..h).rev().find(inked)) else { return };
    for i in (top + (bottom - top) * 45 / 100) * w..w * h {
        if !out[i] {
            cover[i] = 1.0;
        }
    }
}

/// Um símbolo da fonte de ícones do Windows, pronto para desenhar.
pub fn glyph_art(code: u16) -> Option<Art> {
    let (w, h, cover) = glyph_mask(code)?;
    Art { w, h, shade: vec![1.0; cover.len()], cover, fill: 0.62 }.trim()
}

/// Um símbolo da fonte de ícones do Windows, grande: largura, altura e cobertura.
fn glyph_mask(code: u16) -> Option<(usize, usize, Vec<f32>)> {
    use windows::Win32::Graphics::Gdi::*;
    use windows::core::{HSTRING, PCWSTR};
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let mut got = None;
        // Windows 10 não tem a Segoe Fluent Icons; a MDL2 Assets usa os mesmos códigos.
        for face in ["Segoe Fluent Icons", "Segoe MDL2 Assets"] {
            let name = HSTRING::from(face);
            let font = CreateFontW(
                -200,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                PCWSTR(name.as_ptr()),
            );
            let old = SelectObject(dc, font.into());
            // Fonte que não existe vira outra: confere o nome da que entrou.
            let mut real = [0u16; 64];
            let len = GetTextFaceW(dc, Some(&mut real)).max(1) as usize - 1;
            if String::from_utf16_lossy(&real[..len.min(63)]) == face {
                got = outline_bitmap(dc, code);
            }
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            if got.is_some() {
                break;
            }
        }
        let _ = DeleteDC(dc);
        got
    }
}

/// O símbolo `code` da fonte escolhida em `dc`, em 65 tons.
unsafe fn outline_bitmap(dc: windows::Win32::Graphics::Gdi::HDC, code: u16) -> Option<(usize, usize, Vec<f32>)> {
    use windows::Win32::Graphics::Gdi::*;
    let one = FIXED { fract: 0, value: 1 };
    let zero = FIXED::default();
    let turn = MAT2 { eM11: one, eM12: zero, eM21: zero, eM22: one };
    let mut gm = GLYPHMETRICS::default();
    unsafe {
        let len = GetGlyphOutlineW(dc, code as u32, GGO_GRAY8_BITMAP, &mut gm, 0, None, &turn);
        if len == u32::MAX || len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        let got = GetGlyphOutlineW(dc, code as u32, GGO_GRAY8_BITMAP, &mut gm, len, Some(buf.as_mut_ptr() as *mut _), &turn);
        if got == u32::MAX {
            return None;
        }
        let (w, h) = (gm.gmBlackBoxX as usize, gm.gmBlackBoxY as usize);
        let stride = w.div_ceil(4) * 4;
        if buf.len() < stride * h {
            return None;
        }
        // Uma margem de um pixel, para o "lado de fora" dar a volta no desenho.
        let (mw, mh) = (w + 2, h + 2);
        let mut cover = vec![0.0; mw * mh];
        for y in 0..h {
            for x in 0..w {
                cover[(y + 1) * mw + x + 1] = buf[y * stride + x].min(64) as f32 / 64.0;
            }
        }
        Some((mw, mh, cover))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(pm: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        pm.data()[((y * pm.width() + x) * 4) as usize..][..4].try_into().unwrap()
    }

    /// Placa azul com um quadrado branco no meio (como o Discord).
    fn plate() -> Pixmap {
        let mut pm = Pixmap::new(200, 200).unwrap();
        for (i, p) in pm.data_mut().chunks_exact_mut(4).enumerate() {
            let (x, y) = (i % 200, i / 200);
            let mark = (70..130).contains(&x) && (70..130).contains(&y);
            p.copy_from_slice(if mark { &[255, 255, 255, 255] } else { &[88, 101, 242, 255] });
        }
        pm
    }

    /// Círculo metade vermelho, metade verde, sem fundo (como o Chrome).
    fn shape() -> Pixmap {
        let mut pm = Pixmap::new(200, 200).unwrap();
        for (i, p) in pm.data_mut().chunks_exact_mut(4).enumerate() {
            let (x, y) = ((i % 200) as f32 - 99.5, (i / 200) as f32 - 99.5);
            if x.hypot(y) < 99.0 {
                p.copy_from_slice(if x < 0.0 { &[220, 40, 40, 255] } else { &[40, 180, 60, 255] });
            }
        }
        pm
    }

    #[test]
    fn chaves_vao_e_voltam() {
        for s in Skin::ALL {
            assert_eq!(Skin::from_key(s.key()), s);
        }
        assert_eq!(Skin::from_key("qualquer"), Skin::Normal);
        assert_eq!(Skin::Glass.on(|| true), Skin::GlassInk);
        assert_eq!(Skin::Minimal.on(|| true), Skin::Minimal);
    }

    #[test]
    fn placa_sai_e_fica_o_desenho() {
        let pm = dress(&plate(), 68, Skin::Minimal).unwrap();
        assert_eq!((pm.width(), pm.height()), (68, 68));
        assert_eq!(at(&pm, 34, 34), [255, 255, 255, 255]);
        assert_eq!(at(&pm, 34, 4), [0, 0, 0, 255]);
        assert_eq!(at(&pm, 0, 0)[3], 0, "canto redondo");
        let light = dress(&plate(), 68, Skin::Light).unwrap();
        assert!(at(&light, 34, 34)[0] < 40 && at(&light, 34, 4)[0] > 230);
    }

    #[test]
    fn dark_tira_o_enfeite_colorido_do_desenho_branco() {
        let mut pm = plate();
        // Rastro preto à direita do quadrado branco.
        for y in 80..120 {
            for x in 130..185 {
                pm.data_mut()[(y * 200 + x) * 4..][..4].copy_from_slice(&[0, 0, 0, 255]);
            }
        }
        let mark = Art::of(&pm, true).unwrap();
        assert!(mark.w <= 62 && mark.h <= 62, "{}x{}", mark.w, mark.h);
    }

    #[test]
    fn dark_abre_a_divisa_das_cores() {
        let pm = dress(&shape(), 68, Skin::Minimal).unwrap();
        // Branco dos dois lados e uma linha preta onde o vermelho encontra o verde.
        assert!(at(&pm, 24, 34)[0] > 250 && at(&pm, 44, 34)[0] > 250);
        assert!((32..36).any(|x| at(&pm, x, 34)[0] < 60));
        // Só preto e branco: meio-tom apenas na borda das formas.
        let mid = pm.data().chunks_exact(4).filter(|p| p[3] == 255 && (50..205).contains(&p[0])).count();
        assert!(mid < 68 * 68 / 12, "{mid}");
    }

    #[test]
    fn nenhum_tema_deixa_cor_nem_estoura_o_alfa() {
        for icon in [plate(), shape()] {
            for s in [Skin::Mono, Skin::Graphite, Skin::Minimal, Skin::Light, Skin::Glass, Skin::GlassInk] {
                let pm = dress(&icon, 57, s).unwrap();
                for p in pm.data().chunks_exact(4) {
                    assert!(p[0] == p[1] && p[1] == p[2] && p[0] <= p[3], "{s:?} {p:?}");
                }
            }
        }
    }

    #[test]
    fn vidro_e_transparente() {
        let pm = dress(&plate(), 68, Skin::Glass).unwrap();
        let a = at(&pm, 34, 6)[3];
        assert!((20..120).contains(&a), "{a}");
        assert!(at(&pm, 34, 34)[3] > 240);
    }

    #[test]
    fn icone_estranho_nao_quebra() {
        // Vazio, minúsculo e de uma cor só.
        assert!(dress(&Pixmap::new(50, 50).unwrap(), 48, Skin::Minimal).is_none());
        assert!(dress(&Pixmap::new(2, 2).unwrap(), 48, Skin::Light).is_none());
        let mut flat = Pixmap::new(64, 20).unwrap();
        flat.fill(tiny_skia::Color::from_rgba8(200, 200, 200, 255));
        for s in Skin::ALL {
            assert!(dress(&flat, 48, s).is_some(), "{s:?}");
        }
    }

    /// O dock inteiro em cada tema com o mouse passando: tempo de cada quadro e a imagem
    /// (`target/dock_LxA.rgba`). O tema não pode pesar mais que os ícones normais.
    #[test]
    #[ignore]
    fn quadro_do_dock_em_cada_tema() {
        use crate::render::{Metrics, Theme, draw, layout};
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let list = [
            crate::apps::START,
            r"C:\Windows\explorer.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Windows\System32\notepad.exe",
            r"shell:AppsFolder\Microsoft.WindowsStore_8wekyb3d8bbwe!App",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude",
            r"shell:AppsFolder\com.squirrel.Discord.Discord",
            r"C:\Program Files\WebDark\WebDark.exe",
            crate::stacks::DOWNLOADS,
            crate::stacks::TRASH,
        ];
        let m = Metrics::new(1.0);
        let theme = Theme::new(false, None);
        let (w, h) = (1000u32, m.window_height() as u32);
        let mut sheet = Pixmap::new(w, h * (Skin::ALL.len() as u32 + 1)).unwrap();
        for (r, look) in Skin::ALL.into_iter().chain([Skin::Custom]).enumerate() {
            let apps: Vec<crate::apps::App> = list
                .iter()
                .map(|s| crate::apps::App {
                    source: s.to_string(),
                    key: s.to_string(),
                    pinned: true,
                    icon: crate::stacks::source_icon(s, m.max.ceil() as i32, look),
                    windows: Vec::new(),
                    sep_after: false,
                })
                .collect();
            assert!(apps.iter().all(|a| a.icon.is_some()));
            let refs: Vec<_> = apps.iter().collect();
            let mut pm = Pixmap::new(w, h).unwrap();
            let mut ms: Vec<f32> = (0..400)
                .map(|i| {
                    let slots = layout(refs.len(), &[8], w as f32, &m, 250.0 + i as f32 * 1.25, 1.0);
                    let t = std::time::Instant::now();
                    draw(&mut pm, &slots, &[8], &refs, &m, &theme, 1.0, None, true);
                    t.elapsed().as_secs_f32() * 1000.0
                })
                .collect();
            ms.sort_by(f32::total_cmp);
            println!("{look:?}: {:.2} ms por quadro, 99% abaixo de {:.2}", ms[200], ms[396]);
            let slots = layout(refs.len(), &[8], w as f32, &m, 420.0, 1.0);
            draw(&mut pm, &slots, &[8], &refs, &m, &theme, 1.0, None, false);
            sheet.draw_pixmap(0, (r as u32 * h) as i32, pm.as_ref(), &Default::default(), tiny_skia::Transform::identity(), None);
        }
        std::fs::write(format!("target/dock_{}x{}.rgba", sheet.width(), sheet.height()), sheet.data()).unwrap();
    }

    /// Folha com ícones reais em todos os temas (`target/temas_LxA.rgba`) e o tempo de cada conversão.
    #[test]
    #[ignore]
    fn folha_dos_temas() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let home = std::env::var("APPDATA").unwrap();
        let app = |id: &str| format!("{}{id}", crate::apps::APPS_FOLDER);
        let list = [
            crate::apps::START.to_string(),
            r"C:\Windows\explorer.exe".into(),
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".into(),
            r"C:\Windows\System32\notepad.exe".into(),
            app("Microsoft.WindowsStore_8wekyb3d8bbwe!App"),
            r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
            app("Claude_pzs8sxrjxfjjc!Claude"),
            app("com.squirrel.Discord.Discord"),
            format!(r"{home}\Spotify\Spotify.exe"),
            r"C:\Program Files (x86)\Steam\Steam.exe".into(),
            app("Microsoft.VisualStudioCode"),
            app("5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"),
            app("md.obsidian"),
            r"C:\Program Files\VirtualDJ\virtualdj.exe".into(),
            r"C:\Program Files\WebDark\WebDark.exe".into(),
            app("com.Roblox.Player"),
            app("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            app("windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"),
            crate::stacks::DOWNLOADS.into(),
            crate::stacks::TRASH.into(),
            crate::stacks::TRASH_FULL_ICON.into(),
        ];
        const S: i32 = 68;
        let step = S as u32 + 12;
        let mut sheet = Pixmap::new(list.len() as u32 * step + 12, 7 * step + 12).unwrap();
        sheet.fill(tiny_skia::Color::from_rgba8(70, 62, 110, 255));
        let skins = [Skin::Normal, Skin::Mono, Skin::Graphite, Skin::Minimal, Skin::Light, Skin::Glass, Skin::GlassInk];
        for (r, skin) in skins.into_iter().enumerate() {
            let (mut worst, mut sum) = (0.0f32, 0.0f32);
            for (c, source) in list.iter().enumerate() {
                let t = std::time::Instant::now();
                let icon = crate::stacks::source_icon(source, S, skin);
                let ms = t.elapsed().as_secs_f32() * 1000.0;
                (worst, sum) = (worst.max(ms), sum + ms);
                let Some(icon) = icon else {
                    println!("sem ícone: {source}");
                    continue;
                };
                let k = S as f32 / icon.width().max(icon.height()) as f32;
                let (x, y) = (12 + c as u32 * step, 12 + r as u32 * step);
                let tr = tiny_skia::Transform::from_row(k, 0.0, 0.0, k, x as f32, y as f32);
                let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
                sheet.draw_pixmap(0, 0, icon.as_ref(), &paint, tr, None);
            }
            println!("{skin:?}: {:.1} ms em média, pior {worst:.1} ms", sum / list.len() as f32);
        }
        std::fs::write(format!("target/temas_{}x{}.rgba", sheet.width(), sheet.height()), sheet.data()).unwrap();
    }
}
