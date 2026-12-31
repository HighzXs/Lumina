//! Layout com zoom estilo macOS e desenho do dock.

use std::f32::consts::PI;

use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point,
    Rect, SpreadMode, Stroke, Transform,
};

use crate::apps::App;

pub struct Metrics {
    pub base: f32,   // tamanho normal do ícone
    pub max: f32,    // tamanho máximo com zoom
    pub gap: f32,    // espaço entre ícones
    pub sep: f32,    // espaço extra do separador (fixados | abertos)
    pub pad: f32,    // espaço interno do fundo (em cima e embaixo)
    pub pad_x: f32,  // espaço interno nas pontas
    pub margin: f32, // distância até a borda de baixo
    pub range: f32,  // raio de alcance do zoom
    pub radius: f32, // arredondamento do fundo
    pub dot: f32,    // raio do indicador de app aberto
}

impl Metrics {
    /// Tamanho dos ícones e ampliação vêm das Configurações (config.rs).
    pub fn new(scale: f32) -> Self {
        use crate::config;
        let (base, gap) = (config::icon_size() * scale, config::icon_gap() * scale);
        let pad = config::dock_padding() * scale;
        let zoom = if config::magnify() { config::magnify_scale() } else { 1.0 };
        Self {
            base,
            max: base * zoom,
            gap,
            // Espaço extra em volta do divisor: o grupo fica bem separado, como no macOS.
            sep: gap + 1.0 * scale,
            pad,
            pad_x: pad,
            margin: config::dock_margin() * scale,
            range: 2.0 * (base + gap), // 2 slots de cada lado
            // No máximo meia altura: o máximo vira uma pílula.
            radius: (config::dock_radius() * scale).min(base / 2.0 + pad),
            dot: 1.7 * scale,
        }
    }

    pub fn window_height(&self) -> i32 {
        (self.margin + self.base + 2.0 * self.pad + (self.max - self.base) + self.pad).ceil() as i32
    }
}

pub struct Theme {
    tint: [u8; 4],
    border: [u8; 4],
    dot: [u8; 4],
    divider: [u8; 4],
    /// Brilho do vidro nas bordas de cima e de baixo (degradê por dentro).
    sheen: [u8; 4],
    /// Pontinhos do app em foco: cor de destaque do Windows.
    accent: [u8; 4],
    pub light: bool,
    /// Liquid Glass: tinta mais clara, brilho especular na borda e reflexo por dentro.
    liquid: bool,
    /// Degradê do fundo, da esquerda para a direita: a segunda cor.
    tint2: Option<[u8; 3]>,
}

impl Theme {
    pub fn new(light: bool, accent: Option<[u8; 4]>) -> Self {
        // Opacidade da tinta: a das Configurações (padrão 50%).
        let alpha = (crate::config::dock_opacity() / 100.0 * 255.0).round() as u8;
        let (tint, border, dot, divider, sheen) = if light {
            ([250, 250, 252, alpha], [255, 255, 255, 178], [0, 0, 0, 170], [0, 0, 0, 45], [0, 0, 0, 0])
        } else {
            // Vidro escuro clássico (o brilho "sheen" fica zerado por padrão).
            ([40, 40, 44, alpha], [255, 255, 255, 58], [255, 255, 255, 210], [255, 255, 255, 60], [0, 0, 0, 0])
        };
        let liquid = crate::config::liquid_glass();
        // Liquid Glass: o vidro fica mais transparente (o fundo desfocado aparece mais) e com
        // um véu branco no lugar do cinza; quem dá o "volume" é o brilho desenhado em `glass_sheen`.
        let mut tint = match (liquid, light) {
            (false, _) => tint,
            (true, true) => [255, 255, 255, (alpha as f32 * 0.6) as u8],
            (true, false) => [30, 30, 34, (alpha as f32 * 0.55) as u8],
        };
        // Cor da tinta escolhida nas Configurações (só o matiz; a opacidade segue a mesma).
        if let Some([r, g, b]) = crate::config::glass_tint() {
            tint = [r, g, b, tint[3]];
        }
        let tint2 = crate::config::glass_tint2();
        // Cor lisa: não há o que mostrar atrás, então o degradê vai inteiro.
        if tint2.is_some() && crate::config::solid_glass() {
            tint[3] = 255;
        }
        Self { tint, border, dot, divider, sheen, accent: accent.unwrap_or(dot), light, liquid, tint2 }
    }
}

pub struct Slot {
    pub x: f32,
    pub size: f32,
    /// Deslocamento só do desenho do ícone (arrastado), sem mexer no fundo nem no separador.
    pub dx: f32,
}

/// Posição e tamanho de cada ícone dado o mouse em `mx` e a intensidade do hover (0..1).
/// `seps`: índices dos itens com separador depois (último fixado; último app antes das pilhas).
pub fn layout(n: usize, seps: &[usize], width: f32, m: &Metrics, mx: f32, hover: f32) -> Vec<Slot> {
    if n == 0 {
        return Vec::new();
    }
    let extra = |i: usize| m.sep * seps.iter().filter(|&&s| i > s).count() as f32;
    let base_total = n as f32 * m.base + (n - 1) as f32 * m.gap + extra(n - 1);
    let left = |total: f32| (width - total) / 2.0;
    let base_left = left(base_total);

    let sizes: Vec<f32> = (0..n)
        .map(|i| {
            let center = base_left + i as f32 * (m.base + m.gap) + extra(i) + m.base / 2.0;
            let d = (mx - center).abs();
            let f = if d < m.range { 0.5 * (1.0 + (PI * d / m.range).cos()) } else { 0.0 };
            m.base + (m.max - m.base) * f * hover
        })
        .collect();

    let total = sizes.iter().sum::<f32>() + (n - 1) as f32 * m.gap + extra(n - 1);
    let mut x = left(total);
    sizes
        .into_iter()
        .enumerate()
        .map(|(i, size)| {
            let slot = Slot { x, size, dx: 0.0 };
            x += size + m.gap;
            if seps.contains(&i) {
                x += m.sep;
            }
            slot
        })
        .collect()
}

/// Retângulo do fundo (esquerda, topo, direita, base), em pixels inteiros.
pub fn box_rect(slots: &[Slot], m: &Metrics, height: f32) -> Option<(i32, i32, i32, i32)> {
    let (first, last) = (slots.first()?, slots.last()?);
    let bottom = height - m.margin;
    Some((
        (first.x - m.pad_x).round() as i32,
        (bottom - m.base - 2.0 * m.pad).round() as i32,
        (last.x + last.size + m.pad_x).round() as i32,
        bottom.round() as i32,
    ))
}

pub fn draw(
    pm: &mut Pixmap,
    slots: &[Slot],
    seps: &[usize],
    apps: &[&App],
    m: &Metrics,
    theme: &Theme,
    hover: f32,
    focus: Option<usize>,
) {
    draw_back(pm, slots, m, theme, hover, None);
    draw_front(pm, slots, seps, apps, m, theme, focus);
}

/// O que a lente do Liquid Glass mostra e onde a imagem do dock está na tela.
pub type Lens<'a> = (&'a crate::lens::Backdrop, (i32, i32));

/// Pintura do fundo: a tinta ou o degradê dela até a segunda cor, de `l` a `r`.
fn backdrop(theme: &Theme, alpha: u8, l: f32, r: f32) -> Paint<'static> {
    let [cr, cg, cb, _] = theme.tint;
    let color = |[r, g, b]: [u8; 3]| Color::from_rgba8(r, g, b, alpha);
    let shader = theme.tint2.and_then(|end| {
        let stops = vec![GradientStop::new(0.0, color([cr, cg, cb])), GradientStop::new(1.0, color(end))];
        LinearGradient::new(Point::from_xy(l, 0.0), Point::from_xy(r, 0.0), stops, SpreadMode::Pad, Transform::identity())
    });
    match shader {
        Some(shader) => Paint { shader, anti_alias: true, ..Default::default() },
        None => solid([cr, cg, cb, alpha]),
    }
}

/// Fundo do dock: a lente (com imagem do que está atrás) ou a tinta sobre a janela de vidro.
pub fn draw_back(pm: &mut Pixmap, slots: &[Slot], m: &Metrics, theme: &Theme, hover: f32, lens: Option<Lens>) {
    pm.fill(Color::TRANSPARENT);
    let Some((l, t, r, b)) = box_rect(slots, m, pm.height() as f32) else {
        return;
    };
    let plate = crate::lens::Plate { l, t, r, b, radius: m.radius };
    let (l, t, r, b) = (l as f32, t as f32, r as f32, b as f32);
    let id = Transform::identity();

    // Área quase invisível acima do fundo: mantém o mouse "dentro" do dock enquanto há zoom
    // (pixels com alfa 0 deixam o clique passar para a janela de trás).
    if hover > 0.01 {
        if let Some(rect) = Rect::from_ltrb(l, 0.0, r, t) {
            pm.fill_rect(rect, &solid([0, 0, 0, 1]), id, None);
        }
    }

    if let Some((back, origin)) = lens {
        // A lente já se destaca pela borda: metade da tinta deixa o vidro limpo.
        let (r_, b_) = (r - l, b - t);
        let [r, g, b, a] = theme.tint;
        crate::lens::paint(&mut pm.as_mut(), &plate, origin, back, [r, g, b, if theme.tint2.is_some() { 0 } else { a / 2 }], theme.light);
        if theme.tint2.is_some()
            && let Some(bg) = rounded_rect(l, t, r_, b_, m.radius)
        {
            pm.fill_path(&bg, &backdrop(theme, a / 2, l, l + r_), FillRule::Winding, id, None);
        }
        return;
    }

    // Vidro: o desfoque vem da janela de fundo; aqui só a tinta e a borda. Cor lisa: vai aqui mesmo, no
    // mesmo quadro dos ícones (na janela de fundo ela sobrava fora do lugar enquanto o zoom crescia).
    if let Some(bg) = rounded_rect(l, t, r - l, b - t, m.radius) {
        if let Some([r, g, b]) = crate::glass::solid() {
            pm.fill_path(&bg, &solid([r, g, b, 255]), FillRule::Winding, id, None);
        }
        pm.fill_path(&bg, &backdrop(theme, theme.tint[3], l, r), FillRule::Winding, id, None);
        let [sr, sg, sb, sa] = theme.sheen;
        let c = |a: u8| Color::from_rgba8(sr, sg, sb, a);
        let stops = vec![
            GradientStop::new(0.0, c(sa)),
            GradientStop::new(0.4, c(0)),
            GradientStop::new(0.65, c(0)),
            GradientStop::new(1.0, c(sa)),
        ];
        if let Some(shader) =
            LinearGradient::new(Point::from_xy(0.0, t), Point::from_xy(0.0, b), stops, SpreadMode::Pad, id)
        {
            let paint = Paint { shader, anti_alias: true, ..Default::default() };
            pm.fill_path(&bg, &paint, FillRule::Winding, id, None);
        }
    }
    if theme.liquid {
        glass_sheen(&mut pm.as_mut(), l, t, r, b, m.radius, theme.light, m.pad);
    } else if let Some(border) = rounded_rect(l + 0.5, t + 0.5, r - l - 1.0, b - t - 1.0, (m.radius - 0.5).max(0.0)) {
        let stroke = Stroke { width: 1.0, ..Default::default() };
        pm.stroke_path(&border, &solid(theme.border), &stroke, id, None);
    }

}

/// Divisores, ícones e indicadores, por cima do fundo.
#[allow(clippy::too_many_arguments)]
pub fn draw_front(
    pm: &mut Pixmap,
    slots: &[Slot],
    seps: &[usize],
    apps: &[&App],
    m: &Metrics,
    theme: &Theme,
    focus: Option<usize>,
) {
    let Some((_, t, _, b)) = box_rect(slots, m, pm.height() as f32) else {
        return;
    };
    let (t, b) = (t as f32, b as f32);
    let icon_bottom = b - m.pad;
    let id = Transform::identity();

    // Divisores: 1 px, quase a altura do ícone, centralizados no fundo.
    let div_h = (m.base * 0.9).round();
    let div_top = ((t + b - div_h) / 2.0).round();
    for s in seps.iter().filter_map(|&s| slots.get(s)) {
        let x = (s.x + s.size + (m.gap + m.sep) / 2.0).round() + 0.5;
        if let Some(rect) = Rect::from_xywh(x - 0.5, div_top, 1.0, div_h) {
            pm.fill_rect(rect, &solid(theme.divider), id, None);
        }
    }

    for (i, (slot, app)) in slots.iter().zip(apps).enumerate() {
        // Ícone arrastado: desenhado fora do lugar (o espaço dele continua no layout).
        let sx = slot.x + slot.dx;
        // App pedindo atenção: pula no espaço livre acima (até meio ícone).
        let (lift, alert) = crate::attention::state(&app.windows);
        let y = icon_bottom - slot.size;
        let y = y - lift * y.min(slot.size * 0.5);
        match &app.icon {
            // O ícone como ele é, ocupando o espaço do app (sem caixa por trás).
            Some(icon) => {
                let (iw, ih) = (icon.width() as f32, icon.height() as f32);
                let s = slot.size / iw.max(ih);
                let ox = sx + (slot.size - iw * s) / 2.0;
                let oy = y + (slot.size - ih * s) / 2.0;
                draw_icon(pm, icon, ox, oy, s);
            }
            None => {
                if let Some(p) = rounded_rect(sx, y, slot.size, slot.size, slot.size * 0.22) {
                    pm.fill_path(&p, &solid([120, 120, 128, 220]), FillRule::Winding, id, None);
                }
            }
        }
        if alert {
            let r = m.dot * 2.5;
            if let Some(badge) = PathBuilder::from_circle(sx + slot.size - r, y + r, r) {
                pm.fill_path(&badge, &solid([255, 59, 48, 255]), FillRule::Winding, id, None);
            }
        }
        // macOS-style single running-app indicator; the focused app uses the system accent.
        if !app.windows.is_empty() {
            let color = if focus == Some(i) { theme.accent } else { theme.dot };
            let w = m.dot * 3.6;
            let h = m.dot * 1.5;
            let x = sx + slot.size / 2.0 - w / 2.0;
            let y = icon_bottom + m.pad / 2.0 + 0.5 - h / 2.0;
            if let Some(indicator) = rounded_rect(x, y, w, h, h / 2.0) {
                pm.fill_path(&indicator, &solid(color), FillRule::Winding, id, None);
            }
        }
    }
}

/// Para cada pixel de destino de um eixo: o primeiro da origem e o peso de cada um. O que cai fora do
/// ícone conta como transparente, o que suaviza a borda.
fn icon_weights(at: f32, s: f32, from: usize, to: usize) -> Vec<(usize, usize, Vec<f32>)> {
    let reach = (1.0 / s).max(1.0);
    let first = (at - 1.0).floor().max(0.0) as usize;
    let last = ((at + from as f32 * s + 1.0).ceil().max(0.0) as usize).min(to);
    (first..last)
        .filter_map(|p| {
            let c = (p as f32 + 0.5 - at) / s - 0.5;
            let (a, b) = ((c - reach).ceil() as i32, (c + reach).floor() as i32);
            let weight = |x: i32| (1.0 - (x as f32 - c).abs() / reach).max(0.0);
            let sum: f32 = (a..=b).map(weight).sum();
            let (a, b) = (a.max(0), b.min(from as i32 - 1));
            (a <= b && sum > 0.0).then(|| (p, a as usize, (a..=b).map(|x| weight(x) / sum).collect()))
        })
        .collect()
}

/// Desenha o ícone na escala `s` com o canto em (`x`, `y`), pela média dos pixels que caem em cada ponto.
/// O tiny-skia só olha os vizinhos do ponto: reduzindo, linha fina sai serrilhada e treme com o zoom.
fn draw_icon(pm: &mut Pixmap, icon: &Pixmap, x: f32, y: f32, s: f32) {
    let (iw, ih) = (icon.width() as usize, icon.height() as usize);
    let (pw, ph) = (pm.width() as usize, pm.height() as usize);
    if !(s > 0.0 && s.is_finite()) {
        return;
    }
    let (wx, wy) = (icon_weights(x, s, iw, pw), icon_weights(y, s, ih, ph));
    let mut rows = vec![[0f32; 4]; wx.len() * ih];
    for (line, out) in icon.data().chunks_exact(iw * 4).zip(rows.chunks_exact_mut(wx.len().max(1))) {
        for ((_, a, w), o) in wx.iter().zip(out) {
            for (w, px) in w.iter().zip(line[a * 4..].chunks_exact(4)) {
                for (o, &v) in o.iter_mut().zip(px) {
                    *o += w * v as f32;
                }
            }
        }
    }
    let data = pm.data_mut();
    for (py, a, w) in &wy {
        for (i, (px, _, _)) in wx.iter().enumerate() {
            let mut c = [0f32; 4];
            for (k, w) in w.iter().enumerate() {
                for (c, v) in c.iter_mut().zip(rows[(a + k) * wx.len() + i]) {
                    *c += w * v;
                }
            }
            let keep = 1.0 - c[3] / 255.0;
            let at = (py * pw + px) * 4;
            for (d, c) in data[at..at + 4].iter_mut().zip(c) {
                *d = (c + *d as f32 * keep + 0.5) as u8;
            }
        }
    }
}

/// Acabamento "Liquid Glass" por cima da tinta, numa forma de cantos arredondados:
/// - luz entrando por cima (véu branco que some até o meio) e um reflexo fraco embaixo;
/// - borda especular: clara no canto de cima à esquerda e no de baixo à direita, quase some
///   nos outros (a luz "dobrando" na espessura do vidro);
/// - uma segunda borda, mais para dentro e mais suave, que dá a sensação de espessura.
/// `depth` é a espessura aparente (o dock usa o espaço interno).
#[allow(clippy::too_many_arguments)]
pub fn glass_sheen(pm: &mut tiny_skia::PixmapMut, l: f32, t: f32, r: f32, b: f32, radius: f32, light: bool, depth: f32) {
    let id = Transform::identity();
    let (w, h) = (r - l, b - t);
    if w < 4.0 || h < 4.0 {
        return;
    }
    let white = |a: u8| Color::from_rgba8(255, 255, 255, a);
    let gradient = |p0: Point, p1: Point, stops: Vec<GradientStop>| {
        LinearGradient::new(p0, p1, stops, SpreadMode::Pad, id)
            .map(|shader| Paint { shader, anti_alias: true, ..Default::default() })
    };
    let (top, bottom, rim_hi, rim_lo, inner) = if light { (70, 22, 255, 120, 110) } else { (30, 12, 200, 70, 60) };

    if let Some(body) = rounded_rect(l, t, w, h, radius) {
        let reach = (depth * 2.2).min(h * 0.55) / h;
        let stops = vec![
            GradientStop::new(0.0, white(top)),
            GradientStop::new(reach, white(0)),
            GradientStop::new(1.0 - reach * 0.6, white(0)),
            GradientStop::new(1.0, white(bottom)),
        ];
        if let Some(paint) = gradient(Point::from_xy(0.0, t), Point::from_xy(0.0, b), stops) {
            pm.fill_path(&body, &paint, FillRule::Winding, id, None);
        }
    }

    // Borda especular: o degradê corre na diagonal, do canto de cima à esquerda ao de baixo à direita.
    if let Some(edge) = rounded_rect(l + 0.6, t + 0.6, w - 1.2, h - 1.2, (radius - 0.6).max(0.0)) {
        let stops = vec![
            GradientStop::new(0.0, white(rim_hi)),
            GradientStop::new(0.3, white(rim_lo / 2)),
            GradientStop::new(0.55, white(rim_lo / 4)),
            GradientStop::new(1.0, white(rim_lo)),
        ];
        if let Some(paint) = gradient(Point::from_xy(l, t), Point::from_xy(r, b), stops) {
            pm.stroke_path(&edge, &paint, &Stroke { width: 1.2, ..Default::default() }, id, None);
        }
    }

    // Borda interna: luz que atravessa a espessura, forte em cima e fraca embaixo.
    let inset = 2.0;
    if let Some(edge) = rounded_rect(l + inset, t + inset, w - 2.0 * inset, h - 2.0 * inset, (radius - inset).max(0.0)) {
        let stops = vec![
            GradientStop::new(0.0, white(inner)),
            GradientStop::new(0.45, white(0)),
            GradientStop::new(0.8, white(0)),
            GradientStop::new(1.0, white(inner / 3)),
        ];
        if let Some(paint) = gradient(Point::from_xy(0.0, t), Point::from_xy(0.0, b), stops) {
            pm.stroke_path(&edge, &paint, &Stroke { width: 1.0, ..Default::default() }, id, None);
        }
    }
}

fn solid([r, g, b, a]: [u8; 4]) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(r, g, b, a);
    p.anti_alias = true;
    p
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Listras finas de 1 pixel, reduzidas como no dock parado e andando de pouquinho.
    #[test]
    fn icone_reduzido_nao_serrilha_nem_treme() {
        let mut icon = Pixmap::new(69, 69).unwrap();
        for (i, px) in icon.data_mut().chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(&if i % 69 % 3 == 0 { [255; 4] } else { [0, 0, 0, 255] });
        }
        let swing = |own: bool| {
            let mut worst = 0u8;
            for step in 0..10 {
                let x = 10.0 + step as f32 * 0.1;
                let mut pm = Pixmap::new(80, 80).unwrap();
                if own {
                    draw_icon(&mut pm, &icon, x, 10.0, 0.64);
                } else {
                    let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
                    pm.draw_pixmap(0, 0, icon.as_ref(), &paint, Transform::from_row(0.64, 0.0, 0.0, 0.64, x, 10.0), None);
                }
                let line: Vec<u8> = (20..45).map(|x| pm.pixel(x, 30).unwrap().red()).collect();
                worst = worst.max(line.iter().max().unwrap() - line.iter().min().unwrap());
            }
            worst
        };
        let (old, new) = (swing(false), swing(true));
        println!("contraste falso das listras: antes {old}, agora {new}");
        assert!(new * 2 < old, "antes {old}, agora {new}");
    }

    #[test]
    fn icone_no_tamanho_certo_sai_igual_e_cabe_na_borda() {
        let mut icon = Pixmap::new(4, 4).unwrap();
        icon.fill(Color::from_rgba8(200, 100, 50, 255));
        let mut pm = Pixmap::new(8, 8).unwrap();
        draw_icon(&mut pm, &icon, 2.0, 2.0, 1.0);
        let at = |x, y| pm.pixel(x, y).map(|p| (p.red(), p.alpha())).unwrap();
        assert_eq!((at(2, 2), at(5, 5), at(1, 2), at(6, 6)), ((200, 255), (200, 255), (0, 0), (0, 0)));
        draw_icon(&mut pm, &icon, -30.0, 6.5, 0.7);
        draw_icon(&mut pm, &icon, 6.2, -1.4, 1.3);
    }
}
