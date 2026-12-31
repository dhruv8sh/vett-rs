//! The pairing screen: the link `vett device pair` shows, pasted or opened, or its address
//! and code typed. A link never pairs by itself: any app can open one, so the person sees
//! the computer it names and taps Pair.

use std::sync::mpsc;

use eframe::egui::{self, RichText};
use vett_api::{CODE_DIGITS, DEFAULT_PORT, PairLink, normalize_code};
use vett_gui::components as c;
use vett_gui::icons::Icon;
use vett_gui::theme;

use crate::paired::Paired;
use crate::system::System;

/// What the person did on the pairing screen.
pub enum Outcome {
    Paired(Paired),
    /// Back to the computer paired before.
    Closed,
}

#[derive(Default)]
pub struct PairScreen {
    address: String,
    code: String,
    /// The certificate the link named.
    pin: Option<[u8; 32]>,
    /// There is a pairing to go back to.
    pub closable: bool,
    error: Option<String>,
    pending: Option<mpsc::Receiver<Result<Paired, String>>>,
}

/// `host` or `host:port`, with the default port added when none is given.
fn with_port(address: &str) -> String {
    let address = address.trim();
    if address.contains(':') {
        address.to_string()
    } else {
        format!("{address}:{DEFAULT_PORT}")
    }
}

impl PairScreen {
    /// Starts over with the address filled in (it rarely changes) and `why` shown.
    pub fn again(address: &str, why: Option<String>) -> Self {
        Self {
            address: address.to_owned(),
            error: why,
            ..Self::default()
        }
    }

    /// Fills in the link in `text`.
    pub fn link(&mut self, text: &str) {
        if self.pending.is_some() {
            return;
        }
        match PairLink::parse(text) {
            Some(link) => {
                self.pin = vett_client::parse_fingerprint(&link.fingerprint);
                self.address = link.address;
                self.code = link.code;
                self.error = None;
            }
            None => self.error = Some("There is no pairing link in that text.".to_owned()),
        }
    }

    fn ready(&self) -> bool {
        normalize_code(&self.code).len() == CODE_DIGITS && !self.address.trim().is_empty()
    }

    fn start(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let (addr, code) = (with_port(&self.address), normalize_code(&self.code));
        let (pin, wake) = (self.pin, ctx.clone());
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let result = rt.map_err(|e| e.to_string()).and_then(|rt| {
                rt.block_on(vett_client::pair_with(&addr, &code, pin, "Android phone"))
                    .map(|(endpoint, scope)| Paired { endpoint, scope })
                    .map_err(|e| e.to_string())
            });
            let _ = tx.send(result);
            wake.request_repaint();
        });
        self.pending = Some(rx);
        self.error = None;
    }

    fn answered(&mut self) -> Option<Paired> {
        match self.pending.as_ref()?.try_recv() {
            Ok(Ok(paired)) => return Some(paired),
            Ok(Err(why)) => {
                self.pending = None;
                self.code.clear();
                self.error = Some(why);
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
        }
        None
    }

    /// Draws the screen; `Some` once the person paired or went back.
    pub fn show(&mut self, ui: &mut egui::Ui, system: &dyn System) -> Option<Outcome> {
        if let Some(paired) = self.answered() {
            return Some(Outcome::Paired(paired));
        }
        let busy = self.pending.is_some();
        let mut outcome = None;
        ui.add_space(12.0);
        if self.closable && ui.add(c::Button::ghost("Back")).clicked() {
            outcome = Some(Outcome::Closed);
        }
        ui.add_space(16.0);
        let title = RichText::new("Pair with your computer").size(24.0);
        ui.label(title.color(theme::text()));
        ui.add_space(6.0);
        ui.label(
            RichText::new("Run this there, then open or paste its link:").color(theme::text2()),
        );
        let command = RichText::new("vett device enable\nvett device pair").monospace();
        ui.label(command.color(theme::text()));
        ui.add_space(16.0);
        if busy {
            ui.disable();
        }
        let paste = c::Button::new("Paste link").icon(Icon::Folder).full_width();
        let paste = ui.add(paste).clicked();
        ui.add_space(16.0);
        let was = self.address.clone();
        let width = ui.available_width();
        let address = c::field(ui, "Address", false, |ui| {
            c::text_field(ui, &mut self.address, "192.168.1.20", false, width)
        });
        if self.address != was {
            // Typed over: the link's certificate was another computer's.
            self.pin = None;
        }
        ui.add_space(8.0);
        c::field(ui, "Code (16 digits)", false, |ui| {
            c::text_field(ui, &mut self.code, "1234-5678-9012-3456", false, width)
        });
        if paste && !system.paste() {
            address.request_focus();
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        // Pasted into either field, a whole link is still a link.
        for text in [self.address.clone(), self.code.clone()] {
            if PairLink::parse(&text).is_some() {
                self.link(&text);
            }
        }
        if let Some(why) = &self.error {
            ui.add_space(12.0);
            c::alert(ui, c::Tone::Danger, why);
        }
        ui.add_space(16.0);
        let label = if busy { "Pairing…" } else { "Pair" };
        let pair = c::Button::primary(label).full_width();
        if ui.add_enabled(self.ready() && !busy, pair).clicked() {
            self.start(ui.ctx());
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_port_is_added_when_none_is_given() {
        assert_eq!(with_port(" 192.168.1.2 "), "192.168.1.2:7643");
        assert_eq!(with_port("192.168.1.2:9000"), "192.168.1.2:9000");
    }

    #[test]
    fn a_link_fills_the_screen_in_and_waits() {
        let mut s = PairScreen::default();
        assert!(!s.ready());
        s.link("no link here");
        assert!(s.error.is_some());
        let fp = "ab".repeat(32);
        s.link(&format!(
            "vett://pair?host=10.0.0.2&port=7643&fp={fp}&code=1234567890123456"
        ));
        assert_eq!((s.address.as_str(), &s.error), ("10.0.0.2:7643", &None));
        assert_eq!(s.pin, Some([0xab; 32]));
        assert!(s.ready() && s.pending.is_none(), "only a tap pairs");
    }
}
