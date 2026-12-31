//! The agents running in the daemon, whoever launched them: each gets a tab as it appears.

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use eframe::egui;
use vett_session::{Attachment, Client};

/// How soon the daemon is asked again after it went away.
const AGAIN: Duration = Duration::from_secs(1);

/// The sessions as they appear, each once, attached to look on.
pub struct Agents {
    client: Client,
    appeared: Receiver<Attachment>,
}

impl Agents {
    /// Follows the daemon's sessions on a thread, waking the window for new ones.
    pub fn follow(client: Client, wake: egui::Context) -> std::io::Result<Self> {
        let (tx, appeared) = channel();
        let daemon = client.clone();
        let mut known = HashSet::new();
        let run = move || {
            loop {
                let mut open = true;
                // A daemon that is away has nothing to tell.
                let _ = daemon.watch(|list| {
                    for s in list.into_iter().filter(|s| !s.ended()) {
                        if !known.insert(s.id.clone()) {
                            continue;
                        }
                        if let Ok(a) = daemon.attach(&s.id, None, Vec::new()) {
                            open &= tx.send(a).is_ok();
                            wake.request_repaint();
                        }
                    }
                    open
                });
                if !open {
                    return;
                }
                std::thread::sleep(AGAIN);
            }
        };
        let thread = std::thread::Builder::new().name("vett-gui-agents".into());
        thread.spawn(run)?;
        Ok(Self { client, appeared })
    }

    pub fn next(&self) -> Option<Attachment> {
        self.appeared.try_recv().ok()
    }

    /// Stops an agent, which the window does not wait for.
    pub fn stop(&self, id: &str) {
        let (client, id) = (self.client.clone(), id.to_owned());
        std::thread::spawn(move || client.stop(&id));
    }
}
