//! Lente do Liquid Glass: o fundo do dock como uma placa de vidro grossa de borda arredondada.
//! Cada ponto perto da borda mostra a imagem de outro lugar, desviada pela curva do vidro (lei de
//! Snell), com um pouco de dispersão (o vermelho desvia menos que o azul) e brilho conforme o lado
//! para onde a borda está virada. No meio o vidro é plano: sem desvio.
//!
//! É desenhada na mesma imagem dos ícones, e não na janela de vidro, para acompanhar o zoom do
//! mouse no mesmo quadro. A imagem de trás ([`Backdrop`]) vem pronta de outra thread.

use tiny_skia::PixmapMut;

/// O que está atrás do dock, pouco desfocado: BGRA opaco em 1/`down`, com o canto em (`x`, `y`)
/// da tela.
pub struct Backdrop {
    pub px: Vec<u8>,
    pub w: i32,
    pub h: i32,
    pub x: i32,
    pub y: i32,
    pub down: i32,
}

/// Índice de refração do vidro.
const IOR: f32 = 1.5;
/// Largura da borda curva, em fração da altura da placa.
const BEZEL: f32 = 0.42;
/// Quanto o fundo fica atrás da placa, em larguras de borda (mais longe = desvio maior).
const GAP: f32 = 1.0;
/// Desvio relativo do azul, do verde e do vermelho (dispersão: o azul dobra mais).
const SPREAD: [f32; 3] = [1.07, 1.0, 0.93];
/// Entradas da tabela de desvio por pixel de distância da borda.
const FINE: f32 = 4.0;
/// De onde vem a luz (cima, um pouco à esquerda).
const LIGHT: (f32, f32) = (-0.5, -0.866);

/// Desvio lateral (em pixels, para dentro) de um raio que entra a `d` pixels da borda, numa placa
/// de borda curva com `bezel` pixels de largura. Altura do vidro: superelipse de grau 4, que chega
/// ao topo plano sem quina.
fn shift(d: f32, bezel: f32) -> f32 {
    if d >= bezel {
        return 0.0;
    }
    let x = (d / bezel).max(0.0005);
    let k = 1.0 - (1.0 - x).powi(4);
    let height = k.powf(0.25);
    let slope = (1.0 - x).powi(3) * k.powf(-0.75);
    let enter = slope.atan();
    let inside = (enter.sin() / IOR).asin();
    (enter - inside).tan() * (height + GAP) * bezel
}

/// Distância até a borda (positiva por dentro) e a direção para fora, num retângulo de meia
/// largura `hw`, meia altura `hh` e cantos de raio `r`; (`px`, `py`) contado do centro.
fn edge(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> (f32, f32, f32) {
    let (qx, qy) = (px.abs() - (hw - r), py.abs() - (hh - r));
    let (sx, sy) = (px.signum(), py.signum());
    if qx > 0.0 && qy > 0.0 {
        let len = (qx * qx + qy * qy).sqrt();
        (r - len, sx * qx / len, sy * qy / len)
    } else if qx > qy {
        (r - qx, sx, 0.0)
    } else {
        (r - qy, 0.0, sy)
    }
}

/// Relevo do vidro no ponto (`px`, `py`): profundidade a partir da borda e direção para fora. É o de
/// uma pílula de raio `relief`, esticado para encostar na borda de verdade (cantos de raio `radius`):
/// as pontas curvam como uma gota, sem o vinco na diagonal que um canto de raio pequeno teria.
fn dome(px: f32, py: f32, hw: f32, hh: f32, relief: f32, radius: f32) -> (f32, f32, f32) {
    let (qx, qy) = (px.abs() - (hw - relief), py.abs() - (hh - relief));
    if qx <= 0.0 || qy <= 0.0 {
        return edge(px, py, hw, hh, relief);
    }
    let len = (qx * qx + qy * qy).sqrt();
    let (cx, cy) = (qx / len, qy / len);
    // Quanto se anda do centro da ponta até a borda, nesta direção.
    let e = relief - radius;
    let reach = if relief * cy <= e * cx {
        relief / cx
    } else if relief * cx <= e * cy {
        relief / cy
    } else {
        let m = e * (cx + cy);
        m + (m * m - 2.0 * e * e + radius * radius).max(0.0).sqrt()
    };
    (relief * (1.0 - len / reach), px.signum() * cx, py.signum() * cy)
}

impl Backdrop {
    /// Coordenada da tela -> posição (fracionária) na imagem; fora dela repete a borda.
    #[inline]
    fn at(&self, s: f32, start: i32, len: i32) -> f32 {
        ((s - start as f32 + 0.5) / self.down as f32 - 0.5).clamp(0.0, (len - 1) as f32)
    }

    /// Os quatro pixels em volta do ponto (`sx`, `sy`) da tela e o peso de cada lado.
    #[inline]
    fn cell(&self, sx: f32, sy: f32) -> (usize, usize, usize, usize, f32, f32) {
        let (u, v) = (self.at(sx, self.x, self.w), self.at(sy, self.y, self.h));
        let (x0, y0) = (u as usize, v as usize);
        let x1 = (x0 + 1).min(self.w as usize - 1);
        let y1 = (y0 + 1).min(self.h as usize - 1);
        let w = self.w as usize;
        ((y0 * w + x0) * 4, (y0 * w + x1) * 4, (y1 * w + x0) * 4, (y1 * w + x1) * 4, u - x0 as f32, v - y0 as f32)
    }

    #[inline]
    fn channel(&self, sx: f32, sy: f32, c: usize) -> f32 {
        let (a, b, e, f, fx, fy) = self.cell(sx, sy);
        mix(&self.px, a, b, e, f, fx, fy, c)
    }

    #[inline]
    fn color(&self, sx: f32, sy: f32) -> [f32; 3] {
        let (a, b, e, f, fx, fy) = self.cell(sx, sy);
        [0, 1, 2].map(|c| mix(&self.px, a, b, e, f, fx, fy, c))
    }

    /// As duas linhas da imagem em volta da altura `sy` da tela e o peso da segunda.
    fn rows(&self, sy: f32) -> (&[u8], &[u8], f32) {
        let (v, stride) = (self.at(sy, self.y, self.h), self.w as usize * 4);
        let i = v as usize;
        let line = |i: usize| &self.px[i * stride..][..stride];
        (line(i), line((i + 1).min(self.h as usize - 1)), v.fract())
    }

    /// Os pixels entre as colunas `xs` da tela (inclusive), já misturados na vertical, cada cor na
    /// altura dela em `sy`. Devolve a coluna da imagem em que `line` começa (ver [`Self::along`]).
    fn row(&self, xs: (i32, i32), sy: [f32; 3], line: &mut Vec<[f32; 3]>) -> usize {
        let u = |x: i32| self.at(x as f32, self.x, self.w) as usize;
        let (first, last) = (u(xs.0), (u(xs.1) + 1).min(self.w as usize - 1));
        line.clear();
        line.resize(last - first + 2, [0.0; 3]);
        for (c, sy) in sy.into_iter().enumerate() {
            let v = self.at(sy, self.y, self.h);
            let (v0, f) = (v as usize, v.fract());
            let v1 = (v0 + 1).min(self.h as usize - 1);
            let stride = self.w as usize * 4;
            let part = |v: usize| self.px[v * stride + first * 4..][..(last - first + 1) * 4].chunks_exact(4);
            for ((l, t), b) in line.iter_mut().zip(part(v0)).zip(part(v1)) {
                l[c] = t[c] as f32 * (1.0 - f) + b[c] as f32 * f;
            }
        }
        let end = line.len() - 1;
        line[end] = line[end - 1];
        first
    }

    /// Cor da coluna `x` da tela numa linha de [`Self::row`].
    #[inline]
    fn along(&self, first: usize, line: &[[f32; 3]], x: i32) -> [f32; 3] {
        let at = self.at(x as f32, self.x, self.w) - first as f32;
        let (i, f) = (at as usize, at.fract());
        let (p, q) = (line[i], line[i + 1]);
        [0, 1, 2].map(|c| p[c] + (q[c] - p[c]) * f)
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn mix(px: &[u8], a: usize, b: usize, e: usize, f: usize, fx: f32, fy: f32, c: usize) -> f32 {
    let top = px[a + c] as f32 * (1.0 - fx) + px[b + c] as f32 * fx;
    let low = px[e + c] as f32 * (1.0 - fx) + px[f + c] as f32 * fx;
    top * (1.0 - fy) + low * fy
}

/// Uma coluna dos lados retos de uma placa alta: onde ler as imagens, já com o desvio.
struct Side {
    x: usize,
    clear: [(usize, usize, f32); 3],
    soft: Option<(usize, usize, f32)>,
    fog: f32,
    shine: f32,
}

impl Side {
    /// Os dois pixels em volta da coluna `sx` da tela (em bytes) e o peso do segundo.
    fn pair(back: &Backdrop, sx: f32) -> (usize, usize, f32) {
        let u = back.at(sx, back.x, back.w);
        let i = u as usize;
        (i * 4, (i + 1).min(back.w as usize - 1) * 4, u.fract())
    }

    #[inline]
    fn mix(top: &[u8], low: &[u8], fy: f32, (p, q, fx): (usize, usize, f32), c: usize) -> f32 {
        let line = |l: &[u8]| l[p + c] as f32 + (l[q + c] as f32 - l[p + c] as f32) * fx;
        let (a, b) = (line(top), line(low));
        a + (b - a) * fy
    }
}

/// Onde a placa fica na imagem do dock (pixels inteiros) e o arredondamento dela.
pub struct Plate {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
    pub radius: f32,
}

/// Como é o vidro de uma placa ([`pane`]).
pub struct Glaze<'a> {
    pub back: &'a Backdrop,
    /// O mesmo fundo bem desfocado: toma o lugar de `back` da borda curva para dentro, para o texto
    /// de um painel não brigar com o que está atrás. `None` = vidro limpo inteiro.
    pub frost: Option<&'a Backdrop>,
    /// Cor do vidro (RGBA).
    pub tint: [u8; 4],
    pub light: bool,
    /// Largura da borda curva em pixels; `None` = proporcional à altura ([`BEZEL`]), a do dock.
    pub bezel: Option<f32>,
    /// `pm` é uma DIB (BGRA) e não uma imagem do tiny-skia (RGBA).
    pub bgra: bool,
}

/// Quanto do fundo desfocado aparece a `d` pixels da borda (0 na ponta, 1 no miolo).
fn frosted(d: f32, bezel: f32) -> f32 {
    let x = ((d / bezel - 0.35) / 0.55).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Desenha a placa do dock em `pm`. `origin`: canto de `pm` na tela. `tint`: cor do vidro (RGBA).
pub fn paint(pm: &mut PixmapMut, plate: &Plate, origin: (i32, i32), back: &Backdrop, tint: [u8; 4], light: bool) {
    pane(pm, plate, origin, &Glaze { back, frost: None, tint, light, bezel: None, bgra: false });
}

/// Desenha uma placa de vidro em `pm`, por cima do que já houver na borda dela.
pub fn pane(pm: &mut PixmapMut, plate: &Plate, origin: (i32, i32), glaze: &Glaze) {
    let Glaze { back, tint, light, bgra, .. } = *glaze;
    let frost = glaze.frost.filter(|f| f.w >= 2 && f.h >= 2);
    let (w, h) = (plate.r - plate.l, plate.b - plate.t);
    if w < 8 || h < 8 || back.w < 2 || back.h < 2 {
        return;
    }
    let (hw, hh) = (w as f32 / 2.0, h as f32 / 2.0);
    let radius = plate.radius.min(hw).min(hh);
    // Placa alta (painel): a curva fica só junto da borda, e as pontas arredondam com ela.
    let (bezel, relief) = match glaze.bezel {
        Some(b) => {
            let b = b.min(hw).min(hh).max(4.0);
            (b, b.max(radius))
        }
        None => ((h.min(w) as f32 * BEZEL).max(4.0), hh.min(hw)),
    };
    let table: Vec<f32> = (0..=(bezel * FINE) as usize + 1).map(|i| shift(i as f32 / FINE, bezel)).collect();
    let bend = |d: f32| {
        if d >= bezel {
            return 0.0;
        }
        let at = d * FINE;
        let i = at as usize;
        table[i] + (table[i + 1] - table[i]) * (at - i as f32)
    };
    // tiny-skia guarda RGBA; a imagem de trás é BGRA.
    let (ta, tone) = (tint[3] as f32 / 255.0, [tint[2], tint[1], tint[0]].map(|c| c as f32));
    let (rim, glow) = if light { (0.95, 0.30) } else { (0.80, 0.16) };
    // Borda virada para a luz brilha; a do lado oposto recebe a luz que atravessou.
    let shine = |inside: f32, d: f32, nx: f32, ny: f32| {
        if d >= bezel {
            return 0.0;
        }
        let facing = nx * LIGHT.0 + ny * LIGHT.1;
        let lit = 0.10 + if facing > 0.0 { 0.90 } else { 0.50 } * facing * facing;
        let thin = (-(inside.max(0.0)) / 1.1).exp() * rim;
        let wide = (1.0 - d / bezel).powi(2) * glow;
        (lit * (thin + wide)).min(1.0)
    };
    let finish = |c: [f32; 3], fog: f32, shine: f32, cover: f32, out: &mut [u8]| {
        // Num painel a ponta tem menos tinta que o miolo: é onde a distorção aparece.
        let ta = if frost.is_some() { ta * (0.65 + 0.35 * fog) } else { ta };
        let one = |i: usize| {
            let v = c[i] * (1.0 - ta) + tone[i] * ta;
            ((v + (255.0 - v) * shine) * cover + 0.5) as u8
        };
        let (first, last) = if bgra { (0, 2) } else { (2, 0) };
        let new = [one(first), one(1), one(last), (255.0 * cover + 0.5) as u8];
        if cover >= 1.0 {
            out.copy_from_slice(&new);
        } else {
            for (o, n) in out.iter_mut().zip(new) {
                *o = (n as f32 + *o as f32 * (1.0 - cover) + 0.5).min(255.0) as u8;
            }
        }
    };

    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let (x0, x1) = (plate.l.max(0), plate.r.min(pw));
    // Entre as pontas a borda é reta: na linha inteira o desvio e o brilho são os mesmos.
    let cap = relief.ceil() as i32 + 1;
    let m0 = (plate.l + cap).clamp(x0, x1.max(x0));
    let m1 = (plate.r - cap).clamp(m0, x1.max(m0));
    let (mut line, mut haze): (Vec<[f32; 3]>, Vec<[f32; 3]>) = Default::default();
    // Placa alta: longe das pontas os lados também são retos, e tudo só depende da coluna.
    let sides: Vec<Side> = if relief < hh {
        (x0..m0).chain(m1..x1).map(|x| {
            let px = (x - plate.l) as f32 + 0.5 - hw;
            let (d, nx) = (hw - px.abs(), px.signum());
            let (s, sx) = (bend(d), (origin.0 + x) as f32);
            Side {
                x: x as usize,
                clear: SPREAD.map(|k| Side::pair(back, sx - nx * s * k)),
                soft: frost.map(|f| Side::pair(f, sx - nx * s)),
                fog: if frost.is_some() { frosted(d, bezel) } else { 0.0 },
                shine: shine(d, d, nx, 0.0),
            }
        }).collect()
    } else {
        Vec::new()
    };
    let data = pm.data_mut();
    for y in plate.t.max(0)..plate.b.min(ph) {
        let py = (y - plate.t) as f32 + 0.5 - hh;
        let sy = (origin.1 + y) as f32;
        let row = &mut data[(y * pw) as usize * 4..((y + 1) * pw) as usize * 4];
        let straight = !sides.is_empty() && py.abs() <= hh - relief;
        if straight {
            let (a, b, f) = back.rows(sy);
            let soft = frost.map(|s| s.rows(sy));
            for side in &sides {
                let mut c = [0.0; 3];
                if side.fog < 1.0 {
                    c = [0, 1, 2].map(|c| Side::mix(a, b, f, side.clear[c], c));
                }
                if let (Some((a, b, f)), Some(at)) = (soft, side.soft) && side.fog > 0.0 {
                    c = [0, 1, 2].map(|i| c[i] + (Side::mix(a, b, f, at, i) - c[i]) * side.fog);
                }
                finish(c, side.fog, side.shine, 1.0, &mut row[side.x * 4..][..4]);
            }
        }
        let ends = if straight { (0..0).chain(0..0) } else { (x0..m0).chain(m1..x1) };
        for x in ends {
            let px = (x - plate.l) as f32 + 0.5 - hw;
            let (inside, _, _) = edge(px, py, hw, hh, radius);
            let cover = (inside + 0.5).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            let sx = (origin.0 + x) as f32;
            let (d, nx, ny) = dome(px, py, hw, hh, relief, radius);
            let d = d.max(0.0);
            let s = bend(d);
            let fog = if frost.is_some() { frosted(d, bezel) } else { 0.0 };
            let mut c = [0.0; 3];
            if fog < 1.0 {
                c = if s > 0.0 {
                    let go = |k: f32, c: usize| back.channel(sx - nx * s * k, sy - ny * s * k, c);
                    [go(SPREAD[0], 0), go(SPREAD[1], 1), go(SPREAD[2], 2)]
                } else {
                    back.color(sx, sy)
                };
            }
            if let (Some(f), true) = (frost, fog > 0.0) {
                let soft = f.color(sx - nx * s, sy - ny * s);
                c = [0, 1, 2].map(|i| c[i] + (soft[i] - c[i]) * fog);
            }
            finish(c, fog, shine(inside, d, nx, ny), cover, &mut row[x as usize * 4..][..4]);
        }
        if m0 < m1 {
            let d = hh - py.abs();
            let (s, ny) = (bend(d), py.signum());
            let glint = shine(d, d, 0.0, ny);
            // Uma linha da imagem de trás já misturada na vertical (cada cor no seu desvio), e aí só
            // a mistura na horizontal.
            let xs = (origin.0 + m0, origin.0 + m1 - 1);
            let fog = if frost.is_some() { frosted(d, bezel) } else { 0.0 };
            let outs = row[m0 as usize * 4..m1 as usize * 4].chunks_exact_mut(4);
            match frost {
                Some(soft) if fog > 0.0 => {
                    let b = soft.row(xs, SPREAD.map(|k| sy - ny * s * k), &mut haze);
                    if d >= bezel {
                        // Miolo: sem desvio nem brilho, só o desfocado com a tinta. É quase o painel
                        // inteiro, então a conta é em inteiros (cor em 8.8, peso em 0..256).
                        let flat: Vec<[u32; 3]> = haze.iter().map(|p| [0, 1, 2].map(|i| ((p[i] * (1.0 - ta) + tone[i] * ta).clamp(0.0, 255.0) * 256.0) as u32)).collect();
                        let (r, g) = if bgra { (0, 2) } else { (2, 0) };
                        let start = ((xs.0 as f32 - soft.x as f32 + 0.5) / soft.down as f32 - 0.5 - b as f32) * 256.0;
                        let (start, step, end) = (start.round() as i32, 256 / soft.down, (flat.len() as i32 - 2) * 256);
                        for (i, out) in (0..).zip(outs) {
                            let at = (start + i * step).clamp(0, end) as usize;
                            let (p, q, f) = (&flat[at >> 8], &flat[(at >> 8) + 1], (at & 255) as u32);
                            let one = |i: usize| ((p[i] * (256 - f) + q[i] * f + 32768) >> 16).min(255) as u8;
                            out.copy_from_slice(&[one(r), one(1), one(g), 255]);
                        }
                    } else if fog < 1.0 {
                        let a = back.row(xs, SPREAD.map(|k| sy - ny * s * k), &mut line);
                        for (x, out) in (xs.0..).zip(outs) {
                            let (p, q) = (back.along(a, &line, x), soft.along(b, &haze, x));
                            finish([0, 1, 2].map(|c| p[c] + (q[c] - p[c]) * fog), fog, glint, 1.0, out);
                        }
                    } else {
                        for (x, out) in (xs.0..).zip(outs) {
                            finish(soft.along(b, &haze, x), fog, glint, 1.0, out);
                        }
                    }
                }
                _ => {
                    let a = back.row(xs, SPREAD.map(|k| sy - ny * s * k), &mut line);
                    for (x, out) in (xs.0..).zip(outs) {
                        finish(back.along(a, &line, x), fog, glint, 1.0, out);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Pixmap;

    #[test]
    fn desvio_forte_na_borda_e_zero_no_meio() {
        let w = 24.0;
        assert!(shift(0.0, w) > 0.9 * w);
        assert!(shift(3.0, w) > shift(8.0, w) && shift(8.0, w) > shift(16.0, w));
        assert!(shift(23.0, w) < 0.2, "chega ao plano sem degrau");
        assert_eq!(shift(24.0, w), 0.0);
    }

    #[test]
    fn direcao_da_borda() {
        assert_eq!(edge(0.0, -34.0, 300.0, 35.0, 20.0), (1.0, 0.0, -1.0));
        assert_eq!(edge(299.0, 0.0, 300.0, 35.0, 20.0), (1.0, 1.0, 0.0));
        let (_, nx, ny) = edge(295.0, 30.0, 300.0, 35.0, 20.0);
        assert!((nx - ny).abs() < 1e-5 && (nx * nx + ny * ny - 1.0).abs() < 1e-5);
    }

    /// Em toda a volta da placa a profundidade começa em zero (senão aparece um risco no canto).
    #[test]
    fn relevo_encosta_na_borda_de_verdade() {
        for radius in [0.0, 8.0, 22.0, 33.0] {
            for i in 1..90 {
                let (s, c) = (i as f32).to_radians().sin_cos();
                // Anda da ponta para fora até sair da placa.
                let mut t = 0.0;
                while edge(267.0 + c * t, s * t, 300.0, 33.0, radius).0 > 0.0 {
                    t += 0.05;
                }
                let d = dome(267.0 + c * t, s * t, 300.0, 33.0, 33.0, radius).0;
                assert!(d.abs() < 0.1, "raio {radius}, {i} graus: {d}");
            }
        }
    }

    /// Fundo com `f(x, y)` cinza, em tamanho cheio.
    fn back(w: i32, h: i32, f: impl Fn(i32, i32) -> u8) -> Backdrop {
        let px = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| [f(x, y), f(x, y), f(x, y), 255]).collect();
        Backdrop { px, w, h, x: 0, y: 0, down: 1 }
    }

    #[test]
    fn meio_fica_no_lugar_e_borda_puxa_de_dentro() {
        // Claro só da linha 20 para baixo; placa de 100 px de altura (borda de 36).
        let b = back(300, 100, |_, y| if y >= 20 { 200 } else { 0 });
        let mut pm = Pixmap::new(300, 100).unwrap();
        let plate = Plate { l: 0, t: 0, r: 300, b: 100, radius: 30.0 };
        paint(&mut pm.as_mut(), &plate, (0, 0), &b, [0, 0, 0, 0], false);
        let at = |x: usize, y: usize| pm.data()[(y * 300 + x) * 4];
        assert_eq!(at(150, 50), 200, "meio sem desvio nem brilho");
        assert!(at(150, 3) >= 200, "a borda mostra o que está bem mais para dentro");
        assert_eq!(pm.data()[3], 0, "canto arredondado transparente");
    }

    #[test]
    fn fora_da_imagem_nao_quebra() {
        let b = back(10, 10, |_, _| 90);
        let mut pm = Pixmap::new(200, 60).unwrap();
        let plate = Plate { l: -5, t: -5, r: 220, b: 80, radius: 20.0 };
        paint(&mut pm.as_mut(), &plate, (-500, 4000), &b, [30, 30, 34, 70], true);
    }

    /// Pontas (ponto a ponto) e meio (linha a linha) têm de dar a mesma imagem na emenda.
    #[test]
    fn emenda_das_pontas_nao_aparece() {
        let b = back(400, 100, |x, y| ((x + y * 2) % 256) as u8 / 2 + 60);
        let mut pm = Pixmap::new(400, 70).unwrap();
        let plate = Plate { l: 10, t: 0, r: 390, b: 70, radius: 20.0 };
        paint(&mut pm.as_mut(), &plate, (0, 0), &b, [0, 0, 0, 0], false);
        for y in 0..70 {
            let v = |x: usize| pm.data()[(y * 400 + x) * 4] as i32;
            // cap = 36: a emenda fica entre 45 e 46.
            assert!((v(46) - v(45)).abs() <= 3, "linha {y}: {} e {}", v(45), v(46));
        }
    }

    /// Painel: a ponta mostra o fundo nítido e o miolo só o desfocado; a borda soma com a sombra.
    #[test]
    fn painel_nitido_na_borda_e_fosco_no_miolo() {
        let (clear, soft) = (back(300, 400, |_, _| 200), back(300, 400, |_, _| 80));
        for radius in [12.0, 32.0] {
            let mut pm = Pixmap::new(300, 400).unwrap();
            for p in pm.data_mut().chunks_exact_mut(4) {
                p[3] = 40;
            }
            let plate = Plate { l: 10, t: 10, r: 290, b: 390, radius };
            let glaze = Glaze { back: &clear, frost: Some(&soft), tint: [0; 4], light: false, bezel: Some(20.0), bgra: true };
            pane(&mut pm.as_mut(), &plate, (0, 0), &glaze);
            let at = |x: usize, y: usize| pm.data()[(y * 300 + x) * 4];
            assert_eq!((at(150, 200), at(150, 32), at(32, 200)), (80, 80, 80), "miolo fosco");
            assert!(at(150, 12) >= 200 && at(12, 200) >= 200, "ponta nítida");
            assert_eq!(pm.data()[(5 * 300 + 150) * 4 + 3], 40, "sombra fora da placa intacta");
            // Nenhum pulo de brilho onde as pontas encontram o meio (relevo = max(borda, raio) + 1).
            let cap = 10 + radius.max(20.0) as usize + 1;
            for y in 10..390 {
                assert!((at(cap - 1, y) as i32 - at(cap, y) as i32).abs() <= 3, "raio {radius}, linha {y}");
            }
        }
    }

    /// Desenha a lente sobre um print (`LUMINA_AMOSTRA`/tela.raw, BGRA 1920x1080) para olhar e medir.
    #[test]
    #[ignore]
    fn amostra_da_lente() {
        let dir = std::env::var("LUMINA_AMOSTRA").unwrap();
        let tela = std::fs::read(format!("{dir}/tela.raw")).unwrap();
        for (nome, blur) in [("claro", 0.0), ("padrao", 50.0), ("forte", 100.0)] {
            let b = crate::glass::lens_image(&tela, 1920, 1080, 0, 0, blur, 1.0, 0.0);
            let mut pm = Pixmap::new(1920, 95).unwrap();
            let plate = Plate { l: 560, t: 23, r: 1360, b: 89, radius: 22.0 };
            let t = std::time::Instant::now();
            for _ in 0..50 {
                paint(&mut pm.as_mut(), &plate, (0, 985), &b, [30, 30, 34, 35], false);
            }
            eprintln!("lente {nome}: {:?} por quadro", t.elapsed() / 50);
            std::fs::write(format!("{dir}/lente_{nome}.raw"), pm.data()).unwrap();
        }
    }
}
