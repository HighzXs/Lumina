//! Aviso da barra para o Claude e o Codex. Os ganchos (`hooks/attention.js`) criam um arquivo por
//! sessão em `~/.claude/lumina_attention` (ou `~/.codex/lumina_attention`) e apagam quando o
//! usuário responde. O conteúdo diz o motivo: `done` (a sessão terminou e espera uma nova ordem) ou
//! `need` (pergunta ou pedido de permissão: sem o usuário ela não anda). Um arquivo por sessão para
//! uma sessão não apagar o aviso da outra. Fora do %APPDATA% porque os apps do Claude e do Codex
//! são pacotes MSIX: o que os ganchos gravam lá vai para uma cópia privada que o dock não enxerga.

use std::path::Path;
use std::time::{Duration, SystemTime};

use crate::usage::Provider;

const DIR: &str = "lumina_attention";
/// Aviso mais velho que isto é de uma sessão que fechou sem avisar.
const MAX_AGE: Duration = Duration::from_secs(12 * 3600);

/// Por que a sessão espera o usuário.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wait {
    /// Terminou o trabalho.
    Done,
    /// Precisa de uma resposta ou de uma permissão.
    Need,
}

/// Alguma sessão espera o usuário? `Need` vale mais que `Done`.
pub fn waiting(p: Provider) -> Option<Wait> {
    scan(&p.dir().join(DIR), SystemTime::now())
}

/// O usuário clicou no aviso: apaga os pedidos.
pub fn dismiss(p: Provider) {
    let Ok(rd) = std::fs::read_dir(p.dir().join(DIR)) else { return };
    for e in rd.flatten() {
        let _ = std::fs::remove_file(e.path());
    }
}

fn scan(dir: &Path, now: SystemTime) -> Option<Wait> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut any = None;
    for e in rd.flatten() {
        let Ok(written) = e.metadata().and_then(|m| m.modified()) else { continue };
        if now.duration_since(written).is_ok_and(|age| age > MAX_AGE) {
            let _ = std::fs::remove_file(e.path());
        } else if std::fs::read_to_string(e.path()).is_ok_and(|t| t.trim() == "done") {
            any = any.or(Some(Wait::Done));
        } else {
            any = Some(Wait::Need);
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
        assert_eq!(scan(&dir, now), None);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), "need").unwrap();
        std::fs::write(dir.join("b"), "done").unwrap();
        assert_eq!(scan(&dir, now), Some(Wait::Need), "pergunta vale mais que terminei");
        std::fs::remove_file(dir.join("a")).unwrap();
        assert_eq!(scan(&dir, now), Some(Wait::Done), "a sessão b ainda espera");
        assert_eq!(scan(&dir, now + MAX_AGE + Duration::from_secs(60)), None);
        assert!(!dir.join("b").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
