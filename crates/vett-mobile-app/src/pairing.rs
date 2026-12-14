//! The pairing screen: the computer's address and the one-time code from
//! `vett device pair`, typed on an in-app keypad (a `NativeActivity` app gets
//! no dependable text from Android's keyboard), then the pairing exchange in
//! the background.

use std::sync::mpsc;

use eframe::egui::{self, RichText};
use vett_api::{CODE_DIGITS, DEFAULT_PORT, group_code, normalize_code};

use crate::paired::Paired;
use crate::{icons, theme, widgets};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Address,
    Code,
}

/// What the person chose on the pairing screen.
pub enum Outcome {
    Paired(Paired),
    Demo,
}

pub struct PairScreen {
    address: String,
    code: String,
    field: Field,
    error: Option<String>,
    pending: Option<mpsc::Receiver<Result<Paired, String>>>,
    rt: Option<tokio::runtime::Runtime>,
}

impl Default for PairScreen {
    fn default() -> Self {
        Self {
            address: String::new(),
            code: String::new(),
            field: Field::Address,
            error: None,
            pending: None,
            rt: None,
        }
    }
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
    /// Starts over, keeping the address (it rarely changes), with `why` shown.
    pub fn again(address: &str, why: Option<String>) -> Self {
        Self {
            address: address
                .rsplit_once(':')
                .map_or(address, |(h, _)| h)
                .to_string(),
            field: Field::Code,
            error: why,
            ..Self::default()
        }
    }

    fn press(&mut self, key: char) {
        let text = match self.field {
            Field::Address => &mut self.address,
            Field::Code => &mut self.code,
        };
        match key {
            '<' => {
                text.pop();
            }
            '.' if self.field == Field::Address => text.push('.'),
            d if d.is_ascii_digit() => {
                if self.field == Field::Code && text.len() >= CODE_DIGITS {
                    return;
                }
                if self.field == Field::Address && text.len() >= 21 {
                    return;
                }
                text.push(d);
                if self.field == Field::Code {
                    self.error = None;
                }
            }
            _ => {}
        }
    }

    fn ready(&self) -> bool {
        normalize_code(&self.code).len() == CODE_DIGITS
            && self.address.split('.').filter(|p| !p.is_empty()).count() >= 2
    }

    fn start(&mut self, ctx: &egui::Context) {
        let rt = match self.rt.take() {
            Some(rt) => rt,
            None => match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    self.error = Some(e.to_string());
                    return;
                }
            },
        };
        let (tx, rx) = mpsc::channel();
        let (addr, code, wake) = (with_port(&self.address), self.code.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = rt
                .block_on(vett_client::pair(&addr, &code, "Android phone"))
                .map(|(endpoint, scope)| Paired { endpoint, scope })
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
            wake.request_repaint();
        });
        self.pending = Some(rx);
        self.error = None;
    }

    /// Draws the screen; `Some` once the person paired or chose demo data.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<Outcome> {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(paired)) => return Some(Outcome::Paired(paired)),
                Ok(Err(why)) => {
                    self.pending = None;
                    self.code.clear();
                    self.error = Some(why);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
            }
        }
        let busy = self.pending.is_some();
        let mut outcome = None;
        ui.vertical_centered(|ui| {
            ui.add_space(8.0);
            widgets::icon_badge(ui, icons::ph::DEVICE_MOBILE, theme::ACCENT, 64.0);
            ui.add_space(10.0);
            ui.label(RichText::new("Pair with your computer").size(24.0));
            ui.add_space(4.0);
            ui.label(RichText::new("On the computer, run").color(theme::WEAK));
            ui.label(
                RichText::new("vett device pair --launch")
                    .monospace()
                    .color(theme::TEXT2),
            );
        });
        ui.add_space(16.0);
        let addr_text = if self.address.is_empty() {
            "e.g. 192.168.1.20".to_string()
        } else {
            self.address.clone()
        };
        if field(
            ui,
            "Address",
            &addr_text,
            self.address.is_empty(),
            self.field == Field::Address,
        ) {
            self.field = Field::Address;
        }
        ui.add_space(8.0);
        let code_text = if self.code.is_empty() {
            "16 digits".to_string()
        } else {
            group_code(&self.code)
        };
        if field(
            ui,
            "Code",
            &code_text,
            self.code.is_empty(),
            self.field == Field::Code,
        ) {
            self.field = Field::Code;
        }
        if let Some(why) = &self.error {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::WARN).color(theme::BAD));
                ui.add(egui::Label::new(RichText::new(why).color(theme::BAD)).wrap());
            });
        }
        ui.add_space(12.0);
        if !busy && let Some(key) = keypad(ui, self.field == Field::Address) {
            self.press(key);
        }
        ui.add_space(12.0);
        ui.add_enabled_ui(self.ready() && !busy, |ui| {
            let label = if busy { "Pairing…" } else { "Pair" };
            if widgets::button_row(ui, &[(icons::ph::LINK, label, widgets::Kind::Primary)])
                .is_some()
            {
                self.start(ui.ctx());
            }
        });
        ui.add_space(4.0);
        if !busy
            && widgets::button_row(
                ui,
                &[(
                    icons::ph::FLASK,
                    "Look around with demo data",
                    widgets::Kind::Plain,
                )],
            )
            .is_some()
        {
            outcome = Some(Outcome::Demo);
        }
        outcome
    }
}

/// A tappable text box; true when tapped.
fn field(ui: &mut egui::Ui, label: &str, text: &str, placeholder: bool, focused: bool) -> bool {
    ui.label(
        RichText::new(label.to_uppercase())
            .small()
            .color(theme::WEAK),
    );
    let stroke = if focused {
        egui::Stroke::new(1.5, theme::ACCENT)
    } else {
        egui::Stroke::new(1.0, theme::STROKE_HI)
    };
    let color = if placeholder {
        theme::WEAK
    } else {
        theme::TEXT
    };
    egui::Frame::new()
        .fill(theme::SURFACE_HI)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(text).monospace().size(20.0).color(color));
        })
        .response
        .interact(egui::Sense::click())
        .clicked()
}

/// Digits, a dot (address only) and backspace; the key pressed, if any.
fn keypad(ui: &mut egui::Ui, dot: bool) -> Option<char> {
    const ROWS: [[char; 3]; 4] = [
        ['1', '2', '3'],
        ['4', '5', '6'],
        ['7', '8', '9'],
        ['.', '0', '<'],
    ];
    let mut pressed = None;
    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
    for row in ROWS {
        ui.columns(3, |cols| {
            for (col, key) in cols.iter_mut().zip(row) {
                let label = match key {
                    '<' => icons::ph::BACKSPACE.to_string(),
                    '.' if !dot => String::new(),
                    k => k.to_string(),
                };
                if label.is_empty() {
                    continue;
                }
                let tapped = col
                    .vertical_centered_justified(|ui| {
                        ui.add(
                            egui::Button::new(RichText::new(label).size(24.0))
                                .fill(theme::SURFACE)
                                .stroke(egui::Stroke::new(1.0, theme::STROKE))
                                .corner_radius(egui::CornerRadius::same(14))
                                .min_size(egui::vec2(0.0, 54.0)),
                        )
                    })
                    .inner
                    .clicked();
                if tapped {
                    pressed = Some(key);
                }
            }
        });
    }
    pressed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_port_is_added_when_none_is_given() {
        assert_eq!(with_port("192.168.1.2"), "192.168.1.2:7643");
        assert_eq!(with_port("192.168.1.2:9000"), "192.168.1.2:9000");
    }

    #[test]
    fn the_keypad_edits_the_focused_field_within_limits() {
        let mut s = PairScreen::default();
        for k in "192.168.1.2".chars() {
            s.press(k);
        }
        assert_eq!(s.address, "192.168.1.2");
        s.field = Field::Code;
        s.press('.');
        for _ in 0..20 {
            s.press('7');
        }
        assert_eq!(s.code.len(), CODE_DIGITS);
        assert!(s.ready());
        s.press('<');
        assert!(!s.ready());
    }
}
