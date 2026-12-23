//! Lente do Liquid Glass: o fundo do dock como uma placa de vidro grossa de borda arredondada.
//! Cada ponto perto da borda mostra a imagem de outro lugar, desviada pela curva do vidro (lei de
//! Snell), com um pouco de dispersão (o vermelho desvia menos que o azul) e brilho conforme o lado
//! para onde a borda está virada. No meio o vidro quase não curva: só amplia um pouco ([`ZOOM`]).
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
const GAP: f32 = 1.8;
/// Forma da borda curva: 2 = arco de círculo (curva até o fim da borda), 4 = quase toda a curva
/// espremida na ponta.
const CURVE: f32 = 2.5;
/// Desvio relativo do azul, do verde e do vermelho (dispersão: o azul dobra mais).
const SPREAD: [f32; 3] = [1.06, 1.0, 0.94];
/// O meio do vidro amplia o que está atrás: cada ponto mostra o que está a esta fração da distância
/// até o centro da placa.
const ZOOM: f32 = 0.94;
/// Saturação do que se vê pelo vidro (sem isso o desfoque e a tinta deixam tudo cinza).
const VIVID: f32 = 1.3;
/// Quanto o miolo fosco puxa um fundo da cor do texto para o lado contrário (claro escurece no tema
/// escuro, escuro clareia no claro).
const CALM: f32 = 0.28;
/// Onde o miolo fosco começa e onde toma conta, em larguras de borda.
const FROST: (f32, f32) = (0.45, 1.35);
/// Reflexo suave na metade de cima da placa.
const SHEEN: f32 = 0.05;
/// Entradas da tabela de desvio por pixel de distância da borda.
const FINE: f32 = 4.0;
/// De onde vem a luz (cima, um pouco à esquerda).
const LIGHT: (f32, f32) = (-0.6, -0.8);

/// Desvio lateral (em pixels, para dentro) de um raio que entra a `d` pixels da borda, numa placa
/// de borda curva com `bezel` pixels de largura. Altura do vidro: superelipse de grau [`CURVE`], que
/// chega ao topo plano sem quina. Com [`GAP`] grande a ponta mostra o fundo espelhado.
fn shift(d: f32, bezel: f32) -> f32 {
    if d >= bezel {
        return 0.0;
    }
    let x = (d / bezel).max(0.0005);
    let k = 1.0 - (1.0 - x).powf(CURVE);
    let height = k.powf(1.0 / CURVE);
    let slope = (1.0 - x).powf(CURVE - 1.0) * k.powf(1.0 / CURVE - 1.0);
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
    /// altura dela em `sy`. Devolve a coluna da imagem em que `line` começa.
    fn row(&self, xs: (f32, f32), sy: [f32; 3], line: &mut Vec<[f32; 3]>) -> usize {
        let u = |x: f32| self.at(x, self.x, self.w) as usize;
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

    /// Mistura em `line` (linha de [`Self::row`] que começa em `first`) a linha `haze` de `soft`, que
    /// tem outra escala e começa em `begin`.
    fn blend(&self, first: usize, line: &mut [[f32; 3]], soft: &Self, begin: usize, haze: &[[f32; 3]], fog: f32) {
        for (i, p) in (first..).zip(line) {
            let x = (i as f32 + 0.5) * self.down as f32 - 0.5 + self.x as f32;
            let at = (soft.at(x, soft.x, soft.w) - begin as f32).clamp(0.0, (haze.len() - 2) as f32);
            let (k, f) = (at as usize, at.fract());
            let (a, b) = (haze[k], haze[k + 1]);
            *p = [0, 1, 2].map(|c| p[c] + (a[c] + (b[c] - a[c]) * f - p[c]) * fog);
        }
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
    lit: Lit,
}

/// Luz num ponto da placa: quanto brilha (soma) e quanto do fundo passa (a linha escura que dá
/// espessura à borda).
#[derive(Clone, Copy)]
struct Lit {
    shine: f32,
    pass: f32,
}

impl Side {
    /// Os dois pixels em volta da coluna `sx` da tela (em bytes) e o peso do segundo.
    fn pair(back: &Backdrop, sx: f32) -> (usize, usize, f32) {
        let u = back.at(sx, back.x, back.w);
        let i = u as usize;
        (i * 4, (i + 1).min(back.w as usize - 1) * 4, u.fract())
    }

    #[inline]
    fn mix(line: &[u8], (p, q, fx): (usize, usize, f32), c: usize) -> f32 {
        line[p + c] as f32 + (line[q + c] as f32 - line[p + c] as f32) * fx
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
    let x = ((d / bezel - FROST.0) / (FROST.1 - FROST.0)).clamp(0.0, 1.0);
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
    let glow = if light { 0.36 } else { 0.30 };
    // Borda virada para a luz brilha; a do lado oposto recebe a luz que atravessou. Bem na ponta o
    // vidro reflete em qualquer direção (visto quase de lado).
    let lit = |inside: f32, d: f32, nx: f32, ny: f32| {
        if d >= bezel {
            return Lit { shine: 0.0, pass: 1.0 };
        }
        let facing = nx * LIGHT.0 + ny * LIGHT.1;
        let lit = 0.16 + if facing > 0.0 { 0.84 } else { 0.62 } * facing * facing;
        let q = 1.0 - d / bezel;
        // Dali para dentro as duas linhas já sumiram: não vale a conta.
        let (thin, line) = if inside < 10.0 {
            ((-(inside.max(0.0))).exp() * 0.95, (-((inside - 3.2) / 1.8).powi(2)).exp() * 0.20)
        } else {
            (0.0, 0.0)
        };
        Lit { shine: lit * (thin + q * q * glow) + q.powi(6) * 0.10, pass: 1.0 - line * (1.0 - 0.5 * lit) }
    };
    let sheen = |py: f32| {
        let x = (1.0 - (py / h as f32 + 0.5) / 0.55).max(0.0);
        x * x.sqrt() * SHEEN
    };
    // Cor do fundo como o vidro a deixa: mais viva e, no miolo fosco, afastada da cor do texto.
    let grade = |c: [f32; 3], fog: f32| {
        let gray = 0.114 * c[0] + 0.587 * c[1] + 0.299 * c[2];
        let calm = if frost.is_some() { CALM * (0.6 + 0.4 * fog) } else { 0.0 };
        let (keep, add) = if light { (1.0 - calm * (1.0 - gray / 255.0), calm * (255.0 - gray)) } else { (1.0 - calm * gray / 255.0, 0.0) };
        c.map(|v| (gray + (v - gray) * VIVID).clamp(0.0, 255.0) * keep + add)
    };
    // O fundo já com a tinta e a luz.
    let paint = |c: [f32; 3], fog: f32, Lit { shine, pass }: Lit| {
        // Num painel a ponta tem menos tinta que o miolo: é onde a distorção aparece.
        let ta = if frost.is_some() { ta * (0.65 + 0.35 * fog) } else { ta };
        let (c, shine) = (grade(c, fog), shine.min(1.0));
        [0, 1, 2].map(|i| {
            let v = (c[i] * (1.0 - ta) + tone[i] * ta) * pass;
            v + (255.0 - v) * shine
        })
    };
    let finish = |c: [f32; 3], fog: f32, lit: Lit, cover: f32, out: &mut [u8]| {
        let c = paint(c, fog, lit);
        let one = |i: usize| (c[i] * cover + 0.5) as u8;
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
    // O miolo fosco só está completo em `deep`, um pouco depois da borda curva.
    let deep = if frost.is_some() { bezel * FROST.1 } else { bezel };
    let reach = relief.max(deep);
    let cap = reach.ceil() as i32 + 1;
    // Ponto da tela que se vê através do meio do vidro.
    let (cx, cy) = ((origin.0 + plate.l) as f32 + hw - 0.5, (origin.1 + plate.t) as f32 + hh - 0.5);
    let (zx, zy) = (|x: i32| cx + (x as f32 - cx) * ZOOM, |y: i32| cy + (y as f32 - cy) * ZOOM);
    let m0 = (plate.l + cap).clamp(x0, x1.max(x0));
    let m1 = (plate.r - cap).clamp(m0, x1.max(m0));
    let (mut line, mut haze, mut packed): (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u64>) = Default::default();
    // Placa alta: longe das pontas os lados também são retos, e tudo só depende da coluna.
    let sides: Vec<Side> = if reach < hh {
        (x0..m0).chain(m1..x1).map(|x| {
            let px = (x - plate.l) as f32 + 0.5 - hw;
            let (d, nx) = (hw - px.abs(), px.signum());
            let (s, sx) = (bend(d), zx(origin.0 + x));
            Side {
                x: x as usize,
                clear: SPREAD.map(|k| Side::pair(back, sx - nx * s * k)),
                soft: frost.map(|f| Side::pair(f, sx - nx * s)),
                fog: if frost.is_some() { frosted(d, bezel) } else { 0.0 },
                lit: lit(d, d, nx, 0.0),
            }
        }).collect()
    } else {
        Vec::new()
    };
    // As cores dos lados na linha `i` da imagem de trás.
    let flank = |i: usize| -> Vec<u64> {
        let sy = (i as f32 + 0.5) * back.down as f32 - 0.5 + back.y as f32;
        let gleam = sheen((sy - cy) / ZOOM);
        let (top, _, _) = back.rows(sy);
        let soft = frost.map(|s| s.rows(sy));
        sides.iter().map(|side| {
            let mut c = [0.0; 3];
            if side.fog < 1.0 {
                c = [0, 1, 2].map(|c| Side::mix(top, side.clear[c], c));
            }
            if let (Some((a, b, f)), Some(at)) = (soft, side.soft) && side.fog > 0.0 {
                c = [0, 1, 2].map(|i| {
                    let (a, b) = (Side::mix(a, at, i), Side::mix(b, at, i));
                    c[i] + (a + (b - a) * f - c[i]) * side.fog
                });
            }
            pack(paint(c, side.fog, Lit { shine: side.lit.shine + gleam, ..side.lit }), bgra)
        }).collect()
    };
    // As duas últimas linhas de `flank`: várias linhas da tela caem entre as mesmas duas.
    let mut flanks: [(usize, Vec<u64>); 2] = [(usize::MAX, Vec::new()), (usize::MAX, Vec::new())];
    // O miolo na linha `i` da imagem desfocada, e as duas últimas linhas dele, como em `flanks`.
    let core = |soft: &Backdrop, i: usize| -> Vec<u64> {
        let sy = (i as f32 + 0.5) * soft.down as f32 - 0.5 + soft.y as f32;
        let gleam = sheen((sy - cy) / ZOOM);
        let (first, last) = (soft.at(zx(origin.0 + m0), soft.x, soft.w) as usize, soft.at(zx(origin.0 + m1 - 1), soft.x, soft.w) as usize + 1);
        let line = &soft.px[i * soft.w as usize * 4..][..soft.w as usize * 4];
        // Uma a mais no fim, para sempre haver a vizinha da direita.
        (first..=last + 1).map(|x| {
            let p = &line[x.min(soft.w as usize - 1) * 4..][..3];
            pack(paint([p[0] as f32, p[1] as f32, p[2] as f32], 1.0, Lit { shine: gleam, pass: 1.0 }), bgra)
        }).collect()
    };
    let mut cores: [(usize, Vec<u64>); 2] = [(usize::MAX, Vec::new()), (usize::MAX, Vec::new())];
    let data = pm.data_mut();
    for y in plate.t.max(0)..plate.b.min(ph) {
        let py = (y - plate.t) as f32 + 0.5 - hh;
        let (sy, gleam) = (zy(origin.1 + y), sheen(py));
        let over = |l: Lit| Lit { shine: l.shine + gleam, ..l };
        let row = &mut data[(y * pw) as usize * 4..((y + 1) * pw) as usize * 4];
        let straight = !sides.is_empty() && py.abs() <= hh - reach;
        if straight {
            let v = back.at(sy, back.y, back.h);
            around(&mut flanks, v as usize, back.h as usize - 1, flank);
            let f = (v.fract() * 256.0) as u64;
            for (side, (&p, &q)) in sides.iter().zip(flanks[0].1.iter().zip(&flanks[1].1)) {
                row[side.x * 4..][..4].copy_from_slice(&between(p, q, f));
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
            let sx = zx(origin.0 + x);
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
            finish(c, fog, over(lit(inside, d, nx, ny)), cover, &mut row[x as usize * 4..][..4]);
        }
        if m0 < m1 {
            let d = hh - py.abs();
            let (s, ny) = (bend(d), py.signum());
            let glint = over(lit(d, d, 0.0, ny));
            // Uma linha da imagem de trás já misturada na vertical (cada cor no seu desvio), e aí só
            // a mistura na horizontal.
            // As cores saem prontas na resolução da foto; por pixel sobra só misturar duas vizinhas.
            let xs = (zx(origin.0 + m0), zx(origin.0 + m1 - 1));
            let fog = if frost.is_some() { frosted(d, bezel) } else { 0.0 };
            let sy = SPREAD.map(|k| sy - ny * s * k);
            let (img, first) = match frost {
                Some(soft) if d >= deep => {
                    let v = soft.at(sy[1], soft.y, soft.h);
                    around(&mut cores, v as usize, soft.h as usize - 1, |i| core(soft, i));
                    let f = (v.fract() * 256.0) as u64;
                    packed.clear();
                    packed.extend(cores[0].1.iter().zip(&cores[1].1).map(|(&p, &q)| level(p, q, f)));
                    line.clear();
                    (soft, soft.at(xs.0, soft.x, soft.w) as usize)
                }
                Some(soft) if fog > 0.0 => {
                    let begin = soft.row(xs, sy, &mut haze);
                    let first = back.row(xs, sy, &mut line);
                    back.blend(first, &mut line, soft, begin, &haze, fog);
                    (back, first)
                }
                _ => (back, back.row(xs, sy, &mut line)),
            };
            if !line.is_empty() {
                packed.clear();
                packed.extend(line.iter().map(|&c| pack(paint(c, fog, glint), bgra)));
            }
            let start = ((xs.0 - img.x as f32 + 0.5) / img.down as f32 - 0.5 - first as f32) * 65536.0;
            let (start, step) = (start.round() as i32, (ZOOM / img.down as f32 * 65536.0).round() as i32);
            let end = (packed.len() as i32 - 2) << 16;
            for (i, out) in (0..).zip(row[m0 as usize * 4..m1 as usize * 4].chunks_exact_mut(4)) {
                let at = (start + i * step).clamp(0, end) as usize;
                out.copy_from_slice(&between(packed[at >> 16], packed[(at >> 16) + 1], (at >> 8 & 255) as u64));
            }
        }
    }
}

/// Deixa em `kept` as linhas `i` e `i + 1` (no máximo `last`), fazendo com `make` só as que faltam.
fn around(kept: &mut [(usize, Vec<u64>); 2], i: usize, last: usize, make: impl Fn(usize) -> Vec<u64>) {
    if kept[0].0 == i {
        return;
    }
    kept.swap(0, 1);
    if kept[0].0 != i {
        kept[0] = (i, make(i));
    }
    let next = (i + 1).min(last);
    kept[1] = (next, make(next));
}

/// Uma cor em um número só: três faixas de 21 bits, cada uma com o canal em 8.5 (sobra lugar para
/// multiplicar por um peso de 0 a 256). Já na ordem de saída.
fn pack(c: [f32; 3], bgra: bool) -> u64 {
    let [b, g, r] = c.map(|v| (v.clamp(0.0, 255.0) * 32.0) as u64);
    if bgra { b | g << 21 | r << 42 } else { r | g << 21 | b << 42 }
}

/// Mistura duas cores de [`pack`] sem perder a precisão a mais.
#[inline]
fn level(p: u64, q: u64, f: u64) -> u64 {
    const LANE: u64 = (1 << 13) - 1;
    ((p * (256 - f) + q * f) >> 8) & (LANE | LANE << 21 | LANE << 42)
}

/// Mistura duas cores de [`pack`] e devolve o pixel pronto; `f`: peso da segunda, 0..256.
#[inline]
fn between(p: u64, q: u64, f: u64) -> [u8; 4] {
    const HALF: u64 = 4096 | 4096 << 21 | 4096 << 42;
    let v = p * (256 - f) + q * f + HALF;
    [(v >> 13) as u8, (v >> 34) as u8, (v >> 55) as u8, 255]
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
        assert!(shift(23.0, w) < 0.4, "chega ao plano sem degrau");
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
        assert!(at(150, 3) >= 150, "a borda mostra o que está bem mais para dentro");
        assert_eq!(pm.data()[3], 0, "canto arredondado transparente");
    }

    #[test]
    fn fora_da_imagem_nao_quebra() {
        let b = back(10, 10, |_, _| 90);
        let mut pm = Pixmap::new(200, 60).unwrap();
        let plate = Plate { l: -5, t: -5, r: 220, b: 80, radius: 20.0 };
        paint(&mut pm.as_mut(), &plate, (-500, 4000), &b, [30, 30, 34, 70], true);
    }

    #[test]
    fn cor_empacotada_vai_e_volta() {
        let (a, b) = (pack([255.0, 0.0, 128.0], true), pack([255.0, 255.0, 0.0], true));
        assert_eq!(between(a, b, 0), [255, 0, 128, 255]);
        assert_eq!(between(a, b, 256), [255, 255, 0, 255]);
        assert_eq!(between(a, b, 128), [255, 128, 64, 255], "uma faixa não vaza na outra");
        assert_eq!(between(pack([1.0, 2.0, 3.0], false), 0, 0), [3, 2, 1, 255]);
        assert_eq!((level(a, b, 0), level(a, b, 256)), (a, b));
        assert_eq!(between(level(a, b, 128), 0, 0), [255, 128, 64, 255]);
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
            let core = at(150, 200);
            assert!((70..80).contains(&core), "miolo fosco, um pouco mais escuro que o fundo: {core}");
            assert_eq!((at(150, 300), at(42, 300)), (core, core), "miolo todo igual");
            assert!(at(150, 12) >= 150 && at(12, 200) >= 150, "ponta nítida");
            assert_eq!(pm.data()[(5 * 300 + 150) * 4 + 3], 40, "sombra fora da placa intacta");
            // Nenhum pulo de brilho onde as pontas encontram o meio (`FROST` ou raio, + 1).
            let cap = 10 + radius.max(20.0 * FROST.1) as usize + 1;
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
