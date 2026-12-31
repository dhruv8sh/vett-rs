//! The app: the pairing screen, or the paired computer's pages; and what passes between
//! egui and the phone's system.

use std::path::PathBuf;

use eframe::egui;
use vett_client::Client;
use vett_gui::theme;

use crate::Source;
use crate::chrome::{Asks, Phone};
use crate::kept::Kept;
use crate::paired::{self, Paired};
use crate::pairing::{Outcome, PairScreen};
use crate::sheet::TOUCH;
use crate::system::{self, FromSystem, Insets, System};

/// More than this at the bottom, in points, is the keyboard.
const KEYBOARD: f32 = 140.0;

pub struct MobileApp {
    system: Box<dyn System>,
    /// Where the pairing is kept; `None` in the preview over the local sockets.
    dir: Option<PathBuf>,
    phone: Option<Phone>,
    pairing: Option<PairScreen>,
    /// The on-screen keyboard was asked for.
    keyboard: bool,
}

impl MobileApp {
    pub fn new(source: Source, system: Box<dyn System>, ctx: &egui::Context) -> Self {
        style(ctx);
        let mut app = Self {
            system,
            dir: None,
            phone: None,
            pairing: None,
            keyboard: false,
        };
        match source {
            Source::Socket(paths) => {
                let link = crate::link::local(&paths, ctx.clone());
                app.phone = Some(Phone::new(link, None, None));
            }
            Source::Paired(dir) => {
                match paired::load(&dir) {
                    Some(p) => app.phone = Some(open(&dir, p, ctx)),
                    None => app.pairing = Some(PairScreen::default()),
                }
                app.dir = Some(dir);
            }
        }
        app
    }

    fn paired(&mut self, p: Paired, ctx: &egui::Context) {
        let Some(dir) = &self.dir else { return };
        // The pages of the computer before are not this one's.
        crate::kept::forget(dir);
        if let Err(e) = paired::save(dir, &p) {
            eprintln!("vett: the pairing could not be kept: {e}");
        }
        self.phone = Some(open(dir, p, ctx));
        self.pairing = None;
    }

    /// The pairing screen for another computer, or the same again.
    fn pair_again(&mut self, why: Option<String>) -> &mut PairScreen {
        let phone = self.phone.as_ref();
        let address = phone.and_then(Phone::address).unwrap_or_default();
        self.pairing.get_or_insert_with(|| {
            let mut screen = PairScreen::again(address, why);
            screen.closable = phone.is_some();
            screen
        })
    }

    /// Unpairs, on this phone's side.
    fn forget(&mut self) {
        if let Some(dir) = &self.dir {
            paired::forget(dir);
            crate::kept::forget(dir);
            self.phone = None;
            self.pairing = Some(PairScreen::default());
        }
    }

    fn back(&mut self, ctx: &egui::Context) {
        let went = match (&self.pairing, &mut self.phone) {
            (Some(p), Some(_)) if p.closable => {
                self.pairing = None;
                true
            }
            (None, Some(phone)) => phone.back(),
            _ => false,
        };
        if !went {
            self.system.leave(ctx);
        }
    }

    /// One frame; separate from [`eframe::App`] for tests.
    pub fn window(&mut self, ui: &mut egui::Ui) {
        // The window goes on under the system's bars and the keyboard.
        let free = egui::UiBuilder::new().max_rect(ui.ctx().content_rect());
        ui.scope_builder(free, |ui| self.inside(ui));
    }

    fn inside(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Android's back button; Escape in the preview.
        let back = |i: &mut egui::InputState| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::BrowserBack)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
        };
        if ctx.input_mut(back) {
            self.back(&ctx);
        }
        if let Some(screen) = &mut self.pairing {
            let mut done = None;
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(theme::bg1()).inner_margin(20.0))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .show(ui, |ui| done = screen.show(ui, &*self.system));
                });
            match done {
                Some(Outcome::Paired(p)) => self.paired(p, &ctx),
                Some(Outcome::Closed) => self.pairing = None,
                None => {}
            }
        } else if let Some(phone) = &mut self.phone {
            match phone.show(ui) {
                Some(Asks::Pair(why)) if self.dir.is_some() => {
                    self.pair_again(why);
                }
                Some(Asks::Forget) => self.forget(),
                Some(Asks::Leave) => self.system.leave(&ctx),
                _ => {}
            }
        }
        self.output(&ctx);
    }

    /// Passes on what egui wants of the system: the keyboard, the clipboard, links.
    fn output(&mut self, ctx: &egui::Context) {
        let wanted = ctx.output(|o| o.ime.is_some());
        // The person may have put the keyboard away: a tap on the field brings it back.
        let tapped = wanted && ctx.input(|i| i.pointer.any_click());
        if wanted != self.keyboard || tapped {
            self.system.keyboard(wanted);
            self.keyboard = wanted;
        }
        let commands = ctx.output_mut(|o| std::mem::take(&mut o.commands));
        let left = self.system.output(commands);
        ctx.output_mut(|o| o.commands = left);
    }

    /// What the system said, as egui's input.
    pub fn input(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        for event in self.system.events() {
            match event {
                FromSystem::Text { back, text } => raw.events.extend(system::typed(back, &text)),
                FromSystem::Enter => raw.events.extend(system::enter()),
                FromSystem::Link(text) if self.dir.is_some() => self.pair_again(None).link(&text),
                FromSystem::Link(_) => {}
                FromSystem::Resumed => {
                    if let Some(phone) = &self.phone {
                        phone.resumed();
                    }
                }
            }
        }
        if let Some(Insets {
            top,
            bottom,
            left,
            right,
        }) = self
            .system
            .insets()
            .map(|i| i.scaled(1.0 / ctx.pixels_per_point()))
        {
            raw.safe_area_insets = Some(egui::SafeAreaInsets(egui::epaint::MarginF32 {
                left,
                right,
                top,
                bottom,
            }));
            if let Some(phone) = &mut self.phone {
                phone.typing = bottom > KEYBOARD;
            }
        }
    }
}

fn open(dir: &std::path::Path, p: Paired, ctx: &egui::Context) -> Phone {
    let from = vett_client::fingerprint_hex(&p.endpoint.fingerprint);
    let kept = Kept::open(dir, from);
    let client = Client::remote(p.endpoint.clone());
    let link = crate::link::paired(client, kept.clone(), ctx.clone());
    Phone::new(link, Some(p), kept.at())
}

/// The desktop's look, with everything a finger's size.
pub fn style(ctx: &egui::Context) {
    theme::apply(ctx);
    ctx.all_styles_mut(|s| {
        s.spacing.interact_size.y = TOUCH - 4.0;
        s.spacing.button_padding.y = 12.0;
        // A drag scrolls, and a tap on a text is a tap on what it is in.
        s.interaction.selectable_labels = false;
        s.interaction.interact_radius = 8.0;
        // A bar that comes or goes is drawn over the page, which keeps its width.
        s.spacing.scroll.floating = true;
        s.spacing.scroll.floating_allocated_width = 0.0;
    });
}

impl eframe::App for MobileApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.input(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.window(ui);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Behind the system's bars.
        theme::bg0().to_normalized_gamma_f32()
    }
}
