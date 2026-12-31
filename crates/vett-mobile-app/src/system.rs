//! What the app needs from the phone's system that egui does not get by itself: typed text,
//! the clipboard, links, insets. On a desktop egui has all of it.

use eframe::egui::{self, Event, Key, Modifiers, OutputCommand};

/// Space the system takes on each side of the window, in pixels: status and
/// navigation bars, display cutouts, gesture areas.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Insets {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

impl Insets {
    /// Used when the system reports nothing: the common status bar (24 dp)
    /// and gesture bar (16 dp) heights, in density-independent pixels.
    pub const FALLBACK_DP: Self = Self {
        top: 24.0,
        bottom: 16.0,
        left: 0.0,
        right: 0.0,
    };

    /// From one unit to pixels at `scale` (pixels per unit).
    #[must_use]
    pub fn scaled(self, scale: f32) -> Self {
        Self {
            top: self.top * scale,
            bottom: self.bottom * scale,
            left: self.left * scale,
            right: self.right * scale,
        }
    }

    /// The insets a window of `width` x `height` pixels has when the part
    /// free of system UI is `free` = (left, top, right, bottom); `None` if
    /// that rect is empty or outside the window (not reported).
    #[must_use]
    pub fn from_content_rect(width: i32, height: i32, free: (i32, i32, i32, i32)) -> Option<Self> {
        let (left, top, right, bottom) = free;
        let valid = width > 0
            && height > 0
            && left < right
            && top < bottom
            && left >= 0
            && top >= 0
            && right <= width
            && bottom <= height;
        #[allow(clippy::cast_precision_loss)] // screen sizes are far below 2^24
        valid.then(|| Self {
            top: top as f32,
            bottom: (height - bottom) as f32,
            left: left as f32,
            right: (width - right) as f32,
        })
    }
}

/// Something the system told the app.
#[derive(Debug, Clone, PartialEq)]
pub enum FromSystem {
    /// The keyboard: `back` characters before the cursor go, then `text` comes.
    Text { back: usize, text: String },
    /// The keyboard's enter key.
    Enter,
    /// A `vett://pair` link was opened, or pasted text asked for with [`System::paste`].
    Link(String),
    /// The person came back to the app.
    Resumed,
}

pub trait System {
    /// What happened since the last call.
    fn events(&mut self) -> Vec<FromSystem> {
        Vec::new()
    }
    /// The parts of the window the system covers, the keyboard included, in pixels.
    fn insets(&self) -> Option<Insets> {
        None
    }
    /// Shows or hides the on-screen keyboard.
    fn keyboard(&self, _show: bool) {}
    /// Carries out what egui asks for, and returns what is left for eframe.
    fn output(&self, commands: Vec<OutputCommand>) -> Vec<OutputCommand> {
        commands
    }
    /// Asks for the clipboard's text. `false`: egui delivers it to the focused field.
    fn paste(&self) -> bool {
        false
    }
    /// Leaves the app as the home button does.
    fn leave(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// The preview's window.
pub struct Desktop;

impl System for Desktop {}

fn press(key: Key) -> [Event; 2] {
    [true, false].map(|pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    })
}

/// What the keyboard typed, as egui events.
pub fn typed(back: usize, text: &str) -> Vec<Event> {
    let mut out: Vec<Event> = std::iter::repeat_n(press(Key::Backspace), back)
        .flatten()
        .collect();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.extend(press(Key::Enter));
        }
        if !line.is_empty() {
            out.push(Event::Text(line.to_owned()));
        }
    }
    out
}

pub fn enter() -> [Event; 2] {
    press(Key::Enter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insets_come_from_the_free_part_of_the_window() {
        // Portrait phone: status bar 126 px, gesture bar 56 px.
        let i = Insets::from_content_rect(1080, 2392, (0, 126, 1080, 2336)).unwrap();
        assert_eq!(
            i,
            Insets {
                top: 126.0,
                bottom: 56.0,
                left: 0.0,
                right: 0.0
            }
        );
        // Landscape with the cutout on the left and navigation on the right.
        let i = Insets::from_content_rect(2392, 1080, (110, 60, 2260, 1080)).unwrap();
        assert_eq!(
            i,
            Insets {
                top: 60.0,
                bottom: 0.0,
                left: 110.0,
                right: 132.0
            }
        );
    }

    #[test]
    fn an_unreported_or_odd_rect_means_unknown() {
        assert_eq!(Insets::from_content_rect(1080, 2392, (0, 0, 0, 0)), None);
        assert_eq!(Insets::from_content_rect(0, 0, (0, 0, 0, 0)), None);
        assert_eq!(
            Insets::from_content_rect(1080, 2392, (0, 0, 1200, 2392)),
            None
        );
    }

    #[test]
    fn the_fallback_scales_with_density() {
        let i = Insets::FALLBACK_DP.scaled(2.0);
        assert_eq!((i.top, i.bottom), (48.0, 32.0));
    }

    #[test]
    fn typed_text_becomes_keys_and_text() {
        let events = typed(2, "né\nx");
        let keys = |k: Key| {
            let is = |e: &&Event| matches!(e, Event::Key { key, pressed: true, .. } if *key == k);
            events.iter().filter(is).count()
        };
        assert_eq!((keys(Key::Backspace), keys(Key::Enter)), (2, 1));
        assert_eq!(events[4], Event::Text("né".into()));
        assert_eq!(events.last(), Some(&Event::Text("x".into())));
    }
}
