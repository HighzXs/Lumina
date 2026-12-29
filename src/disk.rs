//! Gravações em disco fora da thread do dock. Com o disco ocupado ou o antivírus olhando o arquivo,
//! gravar uma linha de registro já segurou a barra por segundos. Aqui uma thread fixa grava, na ordem
//! em que foi pedido; quem pede não espera.
//!
//! Sem [`start`] (vigia, testes), grava na hora.

use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send>;

static WRITER: OnceLock<Sender<Job>> = OnceLock::new();

pub fn start() {
    WRITER.get_or_init(spawn);
}

fn spawn() -> Sender<Job> {
    let (tx, rx) = channel::<Job>();
    std::thread::spawn(move || rx.into_iter().for_each(|job| job()));
    tx
}

/// Grava com `job`, na ordem dos pedidos.
pub fn run(job: impl FnOnce() + Send + 'static) {
    match WRITER.get() {
        // Thread perdida: grava aqui mesmo.
        Some(tx) => {
            if let Err(e) = tx.send(Box::new(job)) {
                (e.0)();
            }
        }
        None => job(),
    }
}

/// Espera o que já foi pedido chegar ao disco (antes de sair), no máximo `limit`.
pub fn flush(limit: Duration) {
    if let Some(tx) = WRITER.get() {
        wait(tx, limit);
    }
}

fn wait(tx: &Sender<Job>, limit: Duration) -> bool {
    let (done, end) = channel();
    let _ = tx.send(Box::new(move || {
        let _ = done.send(());
    }));
    end.recv_timeout(limit).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    #[test]
    fn disco_lento_nao_segura_quem_pede_e_a_ordem_fica() {
        let tx = spawn();
        let out = Arc::new(Mutex::new(Vec::new()));
        let at = Instant::now();
        for i in 0..3 {
            let out = out.clone();
            let _ = tx.send(Box::new(move || {
                std::thread::sleep(Duration::from_millis(60));
                out.lock().unwrap().push(i);
            }));
        }
        assert!(at.elapsed() < Duration::from_millis(50));
        assert!(!wait(&tx, Duration::from_millis(5)), "desiste no prazo");
        assert!(wait(&tx, Duration::from_secs(5)));
        assert_eq!(*out.lock().unwrap(), [0, 1, 2]);
    }
}
