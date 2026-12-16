//! Aviso "precisa de você" da barra. Os ganchos do Claude Code e do Codex (`hooks/attention.js`)
//! criam um arquivo por sessão em `~/.claude/lumina_attention` (ou `~/.codex/lumina_attention`)
//! quando a sessão espera o usuário, e apagam quando ele responde. Um arquivo por sessão para uma
//! sessão não apagar o aviso da outra. Fora do %APPDATA% porque os apps do Claude e do Codex são
//! pacotes MSIX: o que os ganchos gravam lá vai para uma cópia privada que o dock não enxerga.

use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::usage::Provider;

const DIR: &str = "lumina_attention";
/// Aviso mais velho que isto é de uma sessão que fechou sem avisar.
const MAX_AGE: Duration = Duration::from_secs(12 * 3600);

/// Há alguma sessão esperando o usuário?
pub fn waiting(p: Provider) -> bool {
    scan(&p.dir().join(DIR), SystemTime::now())
}

/// O usuário clicou no aviso: apaga os pedidos.
pub fn dismiss(p: Provider) {
    let Ok(rd) = std::fs::read_dir(p.dir().join(DIR)) else { return };
    for e in rd.flatten() {
        let _ = std::fs::remove_file(e.path());
    }
}

fn scan(dir: &Path, now: SystemTime) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    let mut any = false;
    for e in rd.flatten() {
        let Ok(written) = e.metadata().and_then(|m| m.modified()) else { continue };
        if now.duration_since(written).is_ok_and(|age| age > MAX_AGE) {
            let _ = std::fs::remove_file(e.path());
        } else {
            any = true;
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn um_aviso_por_sessao_e_velho_nao_conta() {
        let dir = std::env::temp_dir().join(format!("lumina-aviso-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = SystemTime::now();
        assert!(!scan(&dir, now));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), "").unwrap();
        std::fs::write(dir.join("b"), "").unwrap();
        std::fs::remove_file(dir.join("a")).unwrap();
        assert!(scan(&dir, now), "a sessão b ainda espera");
        assert!(!scan(&dir, now + MAX_AGE + Duration::from_secs(60)));
        assert!(!dir.join("b").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
