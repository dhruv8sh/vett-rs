//! The app's icons, by meaning: Phosphor (MIT), drawn from a bundled font.
//! Regular icons mix into any text; [`filled`] draws the Fill variant.

use eframe::egui::{self, FontFamily, FontId, RichText};
pub use egui_phosphor::regular as ph;

pub const HOME: &str = ph::HOUSE;
pub const REVIEWS: &str = ph::SEAL_CHECK;
pub const PRS: &str = ph::GIT_PULL_REQUEST;
pub const TASKS: &str = ph::LIST_CHECKS;
pub const MORE: &str = ph::DOTS_THREE_OUTLINE;
pub const BUILDS: &str = ph::HAMMER;
pub const MILESTONES: &str = ph::FLAG_CHECKERED;
pub const WORKTREES: &str = ph::TREE_STRUCTURE;
pub const SETTINGS: &str = ph::GEAR_SIX;

pub const BACK: &str = ph::ARROW_LEFT;
pub const REFRESH: &str = ph::ARROW_CLOCKWISE;
pub const PICK: &str = ph::CARET_DOWN;
pub const OPEN: &str = ph::ARROW_SQUARE_OUT;
pub const INTO: &str = ph::ARROW_RIGHT;

pub const OK: &str = ph::CHECK_CIRCLE;
pub const BAD: &str = ph::X_CIRCLE;
pub const WAIT: &str = ph::CLOCK;
pub const WARN: &str = ph::WARNING;
pub const OFFLINE: &str = ph::WIFI_SLASH;

pub const USER: &str = ph::USER;
pub const WHEN: &str = ph::CALENDAR;
pub const BRANCH: &str = ph::GIT_BRANCH;
pub const COMMIT: &str = ph::GIT_COMMIT;
pub const COMMENTS: &str = ph::CHAT_TEXT;
pub const AGENT: &str = ph::ROBOT;
pub const FILE: &str = ph::FILE_CODE;
pub const FOLDER: &str = ph::FOLDER;
pub const MACHINE: &str = ph::CLOUD;
pub const PRIORITY: &str = ph::LIGHTNING;
pub const LABEL: &str = ph::TAG;
pub const MODEL: &str = ph::SPARKLE;
pub const PULSE: &str = ph::PULSE;
pub const EMPTY: &str = ph::TRAY;

/// The family the Fill variant is registered under.
const FILL: &str = "phosphor-fill";

/// Adds both variants to the fonts: Regular as a fallback for all text
/// (proportional and monospace),
/// Fill under its own family.
pub fn install(fonts: &mut egui::FontDefinitions) {
    egui_phosphor::add_to_fonts(fonts, egui_phosphor::Variant::Regular);
    // Icons also appear in monospace text (commands, paths).
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.push("phosphor".into());
    }
    egui_phosphor::add_font_bytes_as_family(fonts, FILL, egui_phosphor::Variant::Fill.font_bytes());
}

/// `glyph` in the Fill variant (same codepoints as Regular).
pub fn filled(glyph: &str, size: f32) -> RichText {
    RichText::new(glyph).font(FontId::new(size, FontFamily::Name(FILL.into())))
}
