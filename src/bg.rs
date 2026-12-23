//! Threads de segundo plano sem parar quem pede. Criar uma thread costuma levar microssegundos, mas
//! o Windows já segurou essa chamada por 1,5 a 3 s na thread do dock (só ela, nas etapas que o
//! `stall.rs` apontou), e aí barra, dock e painéis congelam juntos. Aqui quem cria é uma thread fixa:
//! se a criação demorar, só o trabalho pedido atrasa.

use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};
use std::time::Instant;

type Job = Box<dyn FnOnce() + Send>;

static STARTER: OnceLock<Sender<Job>> = OnceLock::new();
/// Criação de thread acima disto vai para o registro.
const SLOW_MS: u128 = 100;

/// Cria a thread fixa. Chamado cedo no `main`, para o primeiro pedido já a encontrar pronta.
pub fn start() {
    starter();
}

fn starter() -> &'static Sender<Job> {
    STARTER.get_or_init(|| {
        let (tx, rx) = channel::<Job>();
        std::thread::spawn(move || {
            for job in rx {
                let at = Instant::now();
                let made = std::thread::Builder::new().spawn(job);
                let took = at.elapsed().as_millis();
                if took > SLOW_MS || made.is_err() {
                    crate::log::line(&format!("thread nova levou {took} ms para nascer (fora do dock){}", if made.is_err() { ": falhou" } else { "" }));
                }
            }
        });
        tx
    })
}

/// Roda `job` numa thread própria, como `std::thread::spawn`, sem esperar ela nascer.
pub fn spawn(job: impl FnOnce() + Send + 'static) {
    let _ = starter().send(Box::new(job));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn um_trabalho_demorado_nao_segura_os_outros() {
        let (tx, rx) = channel();
        let slow = tx.clone();
        spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = slow.send("lento");
        });
        spawn(move || {
            let _ = tx.send("rápido");
        });
        assert_eq!(rx.recv().unwrap(), "rápido");
        assert_eq!(rx.recv().unwrap(), "lento");
    }
}
