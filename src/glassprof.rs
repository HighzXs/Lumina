//! Ajustes do vidro (desfoque, saturação, brilho e cor da tinta) e predefinições com nome em
//! `%APPDATA%\Lumina\glass_presets.txt`: cada uma começa com `[nome]` e segue com `chave=valor`.

use crate::config;

/// Cores da tinta oferecidas nas Configurações (`None` = automática, pelo tema do Windows).
pub const TINTS: [(&str, Option<[u8; 3]>); 9] = [
    ("Automática", None),
    ("Grafite", Some([40, 40, 44])),
    ("Preto", Some([0, 0, 0])),
    ("Branco", Some([245, 245, 247])),
    ("Azul", Some([31, 79, 216])),
    ("Roxo", Some([107, 63, 208])),
    ("Rosa", Some([214, 64, 127])),
    ("Verde", Some([31, 157, 107])),
    ("Vermelho", Some([200, 52, 46])),
];

#[derive(Clone, PartialEq, Debug)]
pub struct Profile {
    pub opacity: f32,
    pub liquid: bool,
    pub blur: f32,
    pub sat: f32,
    pub bright: f32,
    pub tint: Option<[u8; 3]>,
    pub tint2: Option<[u8; 3]>,
}

pub fn get() -> Profile {
    Profile {
        opacity: config::dock_opacity(),
        liquid: config::liquid_glass(),
        blur: config::glass_blur(),
        sat: config::glass_sat(),
        bright: config::glass_bright(),
        tint: config::glass_tint(),
        tint2: config::glass_tint2(),
    }
}

/// Grava o perfil nos ajustes (quem chama manda o dock e a barra redesenharem).
pub fn apply(p: &Profile) {
    config::set_dock_opacity(p.opacity);
    config::set_liquid_glass(p.liquid);
    config::set_glass_blur(p.blur);
    config::set_glass_sat(p.sat);
    config::set_glass_bright(p.bright);
    config::set_glass_tint(p.tint);
    config::set_glass_tint2(p.tint2);
}

fn hex(c: Option<[u8; 3]>) -> String {
    c.map_or("auto".into(), |[r, g, b]| format!("{r:02X}{g:02X}{b:02X}"))
}

fn to_text(p: &Profile) -> String {
    format!(
        "opacity={}\nliquid={}\nblur={}\nsat={}\nbright={}\ntint={}\ntint2={}\n",
        p.opacity,
        p.liquid as u8,
        p.blur,
        p.sat,
        p.bright,
        hex(p.tint),
        hex(p.tint2)
    )
}

fn parse(body: &str) -> Profile {
    let mut p = get();
    p.tint = None;
    p.tint2 = None;
    for line in body.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        let num = |lo: f32, hi: f32, d: f32| v.parse::<f32>().map_or(d, |x| x.clamp(lo, hi));
        match k {
            "opacity" => p.opacity = num(0.0, 100.0, p.opacity),
            "liquid" => p.liquid = v == "1",
            "blur" => p.blur = num(0.0, 100.0, p.blur),
            "sat" => p.sat = num(0.0, 200.0, p.sat),
            "bright" => p.bright = num(-50.0, 50.0, p.bright),
            "tint" => p.tint = config::parse_hex(v),
            "tint2" => p.tint2 = config::parse_hex(v),
            _ => {}
        }
    }
    p
}

fn presets_path() -> std::path::PathBuf {
    crate::apps::config_path().with_file_name("glass_presets.txt")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ida_e_volta() {
        let p = Profile { opacity: 35.0, liquid: true, blur: 70.0, sat: 130.0, bright: -10.0, tint: Some([31, 79, 216]), tint2: Some([200, 40, 90]) };
        assert_eq!(parse(&to_text(&p)), p);
        let q = Profile { tint: None, ..p };
        assert_eq!(parse(&to_text(&q)), q);
    }
}
