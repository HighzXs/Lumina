//! Configuração da animação de minimizar (tela de Configurações). Arquivo
//! `%APPDATA%\Lumina\animation.txt` com linhas `chave=valor`:
//! `enabled=1|0`, `effect=block|genie|scale` e `none=1` (com `enabled=0`: nem a do Windows). Padrão: ligada, Bloco.

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Block,
    Genie,
    Scale,
}

impl Effect {
    pub const ALL: [Effect; 3] = [Effect::Block, Effect::Genie, Effect::Scale];

    /// Rótulo em pt-BR (passa por `i18n::tr` na interface).
    pub fn label(self) -> &'static str {
        match self {
            Effect::Block => "Bloco",
            Effect::Genie => "Gênio",
            Effect::Scale => "Escala",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Effect::Block => "block",
            Effect::Genie => "genie",
            Effect::Scale => "scale",
        }
    }
}

/// Quem anima as janelas ao minimizar, abrir e restaurar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Lumina,
    Windows,
    Nobody,
}

impl Who {
    pub const ALL: [Who; 3] = [Who::Lumina, Who::Windows, Who::Nobody];

    pub fn label(self) -> &'static str {
        match self {
            Who::Lumina => "Lumina",
            Who::Windows => "Windows",
            Who::Nobody => "Nenhuma",
        }
    }
}

// Cache: bit 7 = carregado, bit 0 = ligado, bits 1-2 = efeito (0 bloco, 1 gênio, 2 escala), bit 3 = nenhuma.
static STATE: AtomicU8 = AtomicU8::new(0);

fn path() -> std::path::PathBuf {
    crate::apps::config_path().with_file_name("animation.txt")
}

/// O arquivo mudou por fora (WebDark): lê de novo na próxima consulta.
pub fn reload() {
    STATE.store(0, Ordering::Release);
}

fn load() -> u8 {
    let s = STATE.load(Ordering::Acquire);
    if s & 0x80 != 0 {
        return s;
    }
    let (mut enabled, mut effect, mut none) = (true, Effect::Block, false);
    if let Ok(text) = std::fs::read_to_string(path()) {
        for line in text.lines() {
            match line.trim().split_once('=') {
                Some(("enabled", v)) => enabled = v.trim() != "0",
                Some(("none", v)) => none = v.trim() == "1",
                Some(("effect", v)) => {
                    effect = Effect::ALL.into_iter().find(|e| e.name() == v.trim()).unwrap_or(Effect::Block)
                }
                _ => {}
            }
        }
    }
    let s = 0x80 | enabled as u8 | code(effect) << 1 | (none as u8) << 3;
    STATE.store(s, Ordering::Release);
    s
}

fn code(e: Effect) -> u8 {
    match e {
        Effect::Block => 0,
        Effect::Genie => 1,
        Effect::Scale => 2,
    }
}

fn save(enabled: bool, effect: Effect, none: bool) {
    STATE.store(0x80 | enabled as u8 | code(effect) << 1 | (none as u8) << 3, Ordering::Release);
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, format!("enabled={}\neffect={}\nnone={}\n", enabled as u8, effect.name(), none as u8));
}

pub fn enabled() -> bool {
    load() & 1 != 0
}

pub fn effect() -> Effect {
    match (load() >> 1) & 3 {
        1 => Effect::Genie,
        2 => Effect::Scale,
        _ => Effect::Block,
    }
}

/// Nenhuma animação de janelas, nem a do Windows.
pub fn none() -> bool {
    who() == Who::Nobody
}

pub fn who() -> Who {
    match (enabled(), load() & 8 != 0) {
        (true, _) => Who::Lumina,
        (_, true) => Who::Nobody,
        _ => Who::Windows,
    }
}

pub fn set_who(w: Who) {
    save(w == Who::Lumina, effect(), w == Who::Nobody);
}

pub fn set_effect(effect: Effect) {
    save(enabled(), effect, load() & 8 != 0);
}
