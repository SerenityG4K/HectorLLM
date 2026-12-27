//! Travail en arrière-plan. Le fil d'interface ne bloque jamais : chaque appel au
//! serveur part sur un fil de travail, qui réveille l'interface quand il a fini.

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

/// Résultat à venir d'un travail lancé en arrière-plan (interrogé à chaque image).
pub struct Task<T> {
    rx: Receiver<T>,
    value: Option<T>,
    closed: bool,
}

impl<T: Send + 'static> Task<T> {
    /// Lance `f` sur un fil de travail ; l'interface est redessinée à la fin.
    pub fn spawn(ctx: &egui::Context, f: impl FnOnce() -> T + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("hector-task".into())
            .spawn(move || {
                let v = f();
                let _ = tx.send(v);
                ctx.request_repaint();
            })
            .expect("création d'un fil de travail");
        Task { rx, value: None, closed: false }
    }

    /// Tâche déjà résolue (utile pour les tests et les valeurs connues).
    pub fn ready(value: T) -> Self {
        let (_tx, rx) = mpsc::channel();
        Task { rx, value: Some(value), closed: true }
    }

    fn pump(&mut self) {
        if self.value.is_none() && !self.closed {
            match self.rx.try_recv() {
                Ok(v) => {
                    self.value = Some(v);
                    self.closed = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.closed = true,
            }
        }
    }

    /// Valeur si le travail est fini (sans la consommer).
    pub fn peek(&mut self) -> Option<&T> {
        self.pump();
        self.value.as_ref()
    }

    /// Valeur si le travail est fini (consommée).
    pub fn take(&mut self) -> Option<T> {
        self.pump();
        self.value.take()
    }

    /// Un résultat peut encore venir, ou attend d'être pris : après un `take` vide, il a pu
    /// arriver entre-temps, et abandonner la tâche le perdrait.
    pub fn is_pending(&mut self) -> bool {
        self.pump();
        !self.closed || self.value.is_some()
    }
}

/// Consomme le résultat d'une tâche optionnelle quand il arrive.
pub fn poll<T: Send + 'static>(slot: &mut Option<Task<T>>) -> Option<T> {
    let task = slot.as_mut()?;
    let v = task.take();
    if v.is_some() || !task.is_pending() {
        *slot = None;
    }
    v
}

/// Boîte de réception de messages venant de fils de travail (flux SSE…).
pub struct Inbox<M> {
    tx: Sender<M>,
    rx: Receiver<M>,
    ctx: egui::Context,
}

impl<M: Send + 'static> Inbox<M> {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        Inbox { tx, rx, ctx: ctx.clone() }
    }

    /// Expéditeur à donner à un fil de travail.
    pub fn sender(&self) -> Outbox<M> {
        Outbox { tx: self.tx.clone(), ctx: self.ctx.clone() }
    }

    /// Messages arrivés depuis la dernière image.
    pub fn drain(&self) -> Vec<M> {
        self.rx.try_iter().collect()
    }
}

/// Expéditeur : chaque envoi réveille l'interface.
pub struct Outbox<M> {
    tx: Sender<M>,
    ctx: egui::Context,
}

impl<M> Clone for Outbox<M> {
    fn clone(&self) -> Self {
        Outbox { tx: self.tx.clone(), ctx: self.ctx.clone() }
    }
}

impl<M: Send + 'static> Outbox<M> {
    /// Envoie ; renvoie faux si l'interface a fermé la boîte.
    pub fn send(&self, m: M) -> bool {
        let ok = self.tx.send(m).is_ok();
        self.ctx.request_repaint();
        ok
    }

    /// Lance un fil de travail qui reçoit cet expéditeur.
    pub fn spawn(&self, f: impl FnOnce(Outbox<M>) + Send + 'static) {
        let out = self.clone();
        std::thread::Builder::new()
            .name("hector-stream".into())
            .spawn(move || f(out))
            .expect("création d'un fil de travail");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un résultat qui arrive entre « est-il là ? » et « le travail tourne-t-il encore ? » était
    /// jeté avec la tâche : l'écran qui l'attendait restait en chargement.
    #[test]
    fn a_result_arriving_while_polled_is_never_lost() {
        let (jobs, work) = mpsc::channel::<Sender<u32>>();
        let worker = std::thread::spawn(move || {
            for (n, tx) in work.iter().enumerate() {
                // Instant d'arrivée qui balaie toute la durée d'une interrogation.
                for _ in 0..n % 200 {
                    std::hint::spin_loop();
                }
                let _ = tx.send(n as u32);
            }
        });
        for n in 0..20_000 {
            let (tx, rx) = mpsc::channel();
            let mut slot = Some(Task { rx, value: None, closed: false });
            jobs.send(tx).unwrap();
            let got = loop {
                let v = poll(&mut slot);
                if v.is_some() || slot.is_none() {
                    break v;
                }
            };
            assert_eq!(got, Some(n), "résultat perdu");
        }
        drop(jobs);
        worker.join().unwrap();
    }

    #[test]
    fn a_task_whose_thread_died_ends_without_a_result() {
        let (tx, rx) = mpsc::channel::<u32>();
        let mut slot = Some(Task { rx, value: None, closed: false });
        assert_eq!(poll(&mut slot), None);
        assert!(slot.is_some(), "le travail tourne encore");
        drop(tx);
        assert_eq!(poll(&mut slot), None);
        assert!(slot.is_none());
    }
}
