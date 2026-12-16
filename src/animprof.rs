//! Perfil da animação "Bloco", editável nas Configurações (Animações → Editor). Arquivo
//! `%APPDATA%\ArcDockWin\anim_custom.txt` com linhas `chave=valor`. A forma e o tempo da
//! animação de verdade (`minimize.rs`) e da prévia (`settings.rs`) saem daqui.

use std::sync::Mutex;

/// Pontos da curva de velocidade (em t = 0, ¼, ½, ¾ e 1).
pub const POINTS: usize = 5;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Profile {
    /// Duração do abrir e do minimizar (ms).
    pub open_ms: f32,
    pub min_ms: f32,
    /// Velocidade (0..1) ao longo do tempo: a posição é a velocidade acumulada.
    pub open_speed: [f32; POINTS],
    pub min_speed: [f32; POINTS],
    /// Arredondamento do bloco: fração do lado menor (0 = quadrado reto, 0,5 = círculo).
    pub round: f32,
    /// 1 = vira um bloco quadrado; 0 = mantém a proporção da janela até o fim.
    pub square: f32,
    /// Força do desfoque de movimento (0 = sem, 1 = padrão, 3 = bem forte).
    pub blur: f32,
    /// Onde começa a sumir no caminho até o ícone (0..1 do progresso).
    pub fade: f32,
    /// Mola estilo Apple: 0 = usa a curva de velocidade; acima disso, quanto quica (passa um
    /// pouco do tamanho e volta).
    pub spring: f32,
}

pub const DEFAULT: Profile = Profile {
    open_ms: 290.0,
    min_ms: 260.0,
    open_speed: [0.35, 0.47, 0.91, 0.96, 1.0],
    min_speed: [0.08, 0.71, 1.0, 0.71, 0.08],
    round: 0.28,
    square: 1.0,
    blur: 1.0,
    fade: 0.72,
    spring: 0.5,
};

static CACHE: Mutex<Option<Profile>> = Mutex::new(None);

fn path() -> std::path::PathBuf {
    crate::apps::config_path().with_file_name("anim_custom.txt")
}

/// Perfil atual (lido do disco na primeira vez).
pub fn get() -> Profile {
    if let Ok(c) = CACHE.lock()
        && let Some(p) = *c
    {
        return p;
    }
    let p = load();
    if let Ok(mut c) = CACHE.lock() {
        *c = Some(p);
    }
    p
}

/// Troca o perfil; `save`: grava no disco também (no fim do arrasto).
pub fn set(p: Profile, save: bool) {
    if let Ok(mut c) = CACHE.lock() {
        *c = Some(p);
    }
    if !save {
        return;
    }
    let file = path();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, to_text(&p));
}

/// Perfil em linhas `chave=valor` (o arquivo do ajuste atual e cada predefinição).
fn to_text(p: &Profile) -> String {
    let list = |a: &[f32; POINTS]| a.iter().map(|v| format!("{v:.3}")).collect::<Vec<_>>().join(",");
    format!(
        "open_ms={:.0}\nmin_ms={:.0}\nopen_speed={}\nmin_speed={}\nround={:.3}\nsquare={:.3}\nblur={:.3}\nfade={:.3}\nspring={:.3}\n",
        p.open_ms,
        p.min_ms,
        list(&p.open_speed),
        list(&p.min_speed),
        p.round,
        p.square,
        p.blur,
        p.fade,
        p.spring
    )
}

fn load() -> Profile {
    std::fs::read_to_string(path()).map_or(DEFAULT, |t| parse(&t))
}

/// Lê linhas `chave=valor`; o que faltar fica com o padrão.
fn parse(text: &str) -> Profile {
    let mut p = DEFAULT;
    let num = |v: &str, min: f32, max: f32, d: f32| v.trim().parse::<f32>().map_or(d, |x| x.clamp(min, max));
    let list = |v: &str, d: [f32; POINTS]| {
        let vals: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse::<f32>().ok()).collect();
        if vals.len() == POINTS {
            let mut out = [0.0; POINTS];
            for (o, v) in out.iter_mut().zip(vals) {
                *o = v.clamp(0.0, 1.0);
            }
            out
        } else {
            d
        }
    };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "open_ms" => p.open_ms = num(v, 80.0, 2000.0, p.open_ms),
            "min_ms" => p.min_ms = num(v, 80.0, 2000.0, p.min_ms),
            "open_speed" => p.open_speed = list(v, p.open_speed),
            "min_speed" => p.min_speed = list(v, p.min_speed),
            "round" => p.round = num(v, 0.0, 0.5, p.round),
            "square" => p.square = num(v, 0.0, 1.0, p.square),
            "blur" => p.blur = num(v, 0.0, 3.0, p.blur),
            "fade" => p.fade = num(v, 0.3, 0.98, p.fade),
            "spring" => p.spring = num(v, 0.0, 1.0, p.spring),
            _ => {}
        }
    }
    p
}

// --- Predefinições com nome ----------------------------------------------------------------
// `%APPDATA%\ArcDockWin\anim_presets.txt`: cada uma começa com `[nome]` e segue com as linhas
// do perfil.

fn presets_path() -> std::path::PathBuf {
    crate::apps::config_path().with_file_name("anim_presets.txt")
}

/// Predefinições salvas, na ordem em que foram criadas.
pub fn presets() -> Vec<(String, Profile)> {
    let Ok(text) = std::fs::read_to_string(presets_path()) else { return Vec::new() };
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if let Some(name) = l.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            out.push((name.to_string(), String::new()));
        } else if let Some((_, body)) = out.last_mut() {
            body.push_str(l);
            body.push('\n');
        }
    }
    out.into_iter().map(|(n, b)| (n, parse(&b))).collect()
}

fn write_presets(list: &[(String, Profile)]) {
    let text: String = list.iter().map(|(n, p)| format!("[{n}]\n{}\n", to_text(p))).collect();
    let file = presets_path();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, text);
}

/// Guarda `p` com o nome `name` (troca a que já tiver esse nome).
pub fn save_preset(name: &str, p: Profile) {
    let name: String = name.trim().replace(['[', ']', '\n', '\r'], "");
    if name.is_empty() {
        return;
    }
    let mut list = presets();
    match list.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
        Some(e) => e.1 = p,
        None => list.push((name, p)),
    }
    write_presets(&list);
}

pub fn delete_preset(i: usize) {
    let mut list = presets();
    if i < list.len() {
        list.remove(i);
        write_presets(&list);
    }
}

/// Os dois perfis dão a mesma animação (o arquivo guarda com 3 casas).
pub fn same(a: &Profile, b: &Profile) -> bool {
    let near = |x: f32, y: f32, tol: f32| (x - y).abs() <= tol;
    near(a.open_ms, b.open_ms, 0.6)
        && near(a.min_ms, b.min_ms, 0.6)
        && a.open_speed.iter().zip(&b.open_speed).all(|(x, y)| near(*x, *y, 0.002))
        && a.min_speed.iter().zip(&b.min_speed).all(|(x, y)| near(*x, *y, 0.002))
        && near(a.round, b.round, 0.002)
        && near(a.square, b.square, 0.002)
        && near(a.blur, b.blur, 0.002)
        && near(a.fade, b.fade, 0.002)
        && near(a.spring, b.spring, 0.002)
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Velocidade em `t` pela curva de pontos (Catmull-Rom entre eles, sem passar de 0..1).
pub fn speed_at(points: &[f32; POINTS], t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let seg = POINTS - 1;
    let x = t * seg as f32;
    let i = (x.floor() as usize).min(seg - 1);
    let u = x - i as f32;
    let p = |k: isize| points[k.clamp(0, seg as isize) as usize];
    let (p0, p1, p2, p3) = (p(i as isize - 1), p(i as isize), p(i as isize + 1), p(i as isize + 2));
    let v = 0.5 * ((2.0 * p1) + (-p0 + p2) * u + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * u * u + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * u * u * u);
    // Velocidade mínima: sem ela a animação pararia (e a soma poderia dar zero).
    v.clamp(0.02, 1.0)
}

/// Quanto do movimento já foi feito em `t`: a velocidade acumulada, normalizada a 0..1.
pub fn travel(points: &[f32; POINTS], t: f32) -> f32 {
    const STEPS: usize = 96;
    let area = |to: f32| {
        let n = ((STEPS as f32 * to).ceil() as usize).max(1);
        let dt = to / n as f32;
        (0..n).map(|i| speed_at(points, (i as f32 + 0.5) * dt) * dt).sum::<f32>()
    };
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 { 0.0 } else { (area(t) / area(1.0)).min(1.0) }
}

/// Mola ligada (o perfil usa a mola em vez da curva de pontos).
pub fn spring_on(p: &Profile) -> bool {
    p.spring > 0.01
}

/// Amortecimento e frequência da mola: mais "quique", menos amortecida; a frequência faz ela
/// assentar dentro da duração.
fn spring_params(p: &Profile) -> (f32, f32) {
    let zeta = 1.0 - 0.45 * p.spring.clamp(0.0, 1.0);
    // 4,5: o movimento ocupa ~3/4 da duração (com 7 ele acabava nos primeiros ~5 quadros e
    // parecia pular de tamanho).
    (zeta, 4.5 / zeta)
}

/// Posição da mola saindo do repouso em 0 rumo a 1, no tempo `t` (0..1 da duração).
fn spring_raw(zeta: f32, w: f32, t: f32) -> f32 {
    let t = t.max(0.0);
    if zeta >= 0.999 {
        return 1.0 - (1.0 + w * t) * (-w * t).exp();
    }
    let wd = w * (1.0 - zeta * zeta).sqrt();
    1.0 - (-zeta * w * t).exp() * ((wd * t).cos() + zeta * w / wd * (wd * t).sin())
}

/// Mola normalizada: 0 em t = 0 e exatamente 1 em t = 1 (pode passar de 1 no meio).
pub fn spring_at(p: &Profile, t: f32) -> f32 {
    let (zeta, w) = spring_params(p);
    if t >= 1.0 {
        return 1.0;
    }
    spring_raw(zeta, w, t) / spring_raw(zeta, w, 1.0)
}

/// Velocidade da mola em `t` (para o gráfico do editor), em posição por duração.
pub fn spring_speed(p: &Profile, t: f32) -> f32 {
    let h = 0.002;
    (spring_at(p, t + h) - spring_at(p, (t - h).max(0.0))) / (t + h - (t - h).max(0.0))
}

/// Progresso da forma no tempo `t` (0..1): 0 = janela, 1 = bloco no ícone. Com a mola, ao
/// abrir passa um pouco do tamanho da janela (abaixo de 0) e volta.
pub fn progress(p: &Profile, opening: bool, t: f32) -> f32 {
    if spring_on(p) {
        let x = spring_at(p, t.max(0.0));
        return if opening { 1.0 - x } else { x.min(1.0) };
    }
    if opening { 1.0 - travel(&p.open_speed, t) } else { travel(&p.min_speed, t) }
}

/// Quanto a forma pode passar da janela (progresso abaixo de 0) com a mola.
pub const OVERSHOOT: f32 = 0.06;

/// Forma no progresso `k`: retângulo (l, t, r, b) na tela, raio, quanto da cor do bloco
/// (0..1) e opacidade. `win` e `icon`: (l, t, r, b); `radius`: raio da janela.
pub fn shape(p: &Profile, win: [f32; 4], icon: [f32; 4], radius: f32, k: f32) -> ([f32; 4], f32, f32, f32) {
    let k = k.clamp(-OVERSHOOT, 1.0);
    let [wl, wt, wr, wb] = win;
    let [il, it, ir, ib] = icon;
    let (ww, wh) = ((wr - wl).max(1.0), (wb - wt).max(1.0));
    let (iw, ih) = ((ir - il).max(1.0), (ib - it).max(1.0));
    // Tamanho final: o quadrado do ícone, ou a proporção da janela com a mesma área.
    let area = iw * ih;
    let (aw, ah) = ((area * ww / wh).sqrt(), (area * wh / ww).sqrt());
    let (ew, eh) = (lerp(aw, iw, p.square), lerp(ah, ih, p.square));
    // Escala geométrica: muda por igual do começo ao fim.
    let cw = ww * (ew / ww).powf(k);
    let ch = wh * (eh / wh).powf(k);
    // A posição acompanha o tamanho (cresce/encolhe "a partir do ícone").
    let fw = if (ww - ew).abs() > 1.0 { (ww - cw) / (ww - ew) } else { k };
    let fh = if (wh - eh).abs() > 1.0 { (wh - ch) / (wh - eh) } else { k };
    let f = ((fw + fh) / 2.0).clamp(-0.2, 1.0);
    let cx = lerp((wl + wr) / 2.0, (il + ir) / 2.0, f);
    let cy = lerp((wt + wb) / 2.0, (it + ib) / 2.0, f);
    let rad = lerp(radius, cw.min(ch) * p.round, k.max(0.0)).min(cw.min(ch) / 2.0);
    let kb = smooth((k - 0.05) / 0.55);
    let alpha = 1.0 - smooth((k - p.fade) / (1.0 - p.fade).max(0.02));
    ([cx - cw / 2.0, cy - ch / 2.0, cx + cw / 2.0, cy + ch / 2.0], rad, kb, alpha)
}
