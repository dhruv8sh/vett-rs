//! What a person configured in `keymaps.ron` and `theme.ron`, as frontends use it (from
//! `GET /v1/ui`).

use std::collections::BTreeMap;

use serde_json::Value;
use vett_api::UiDto;

use crate::keymap::KeyMap;

/// The shell's own keys. An empty list disables one (`ctrl+c` still quits).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalKeys {
    /// Turns the pages of the tab, then of the next one. No page and no component ever gets these keys.
    pub next_page: Vec<String>,
    pub prev_page: Vec<String>,
    pub focus_projects: Vec<String>,
    pub diagnostics: Vec<String>,
    pub refresh: Vec<String>,
    pub help: Vec<String>,
    pub quit: Vec<String>,
}

fn keys(k: &[&str]) -> Vec<String> {
    k.iter().map(|s| (*s).to_owned()).collect()
}

impl GlobalKeys {
    /// The two keys that turn pages, for a hint (`[ ]`); `None` when there is no such pair.
    pub fn page_pair(&self) -> Option<String> {
        let pair = self.prev_page.first().zip(self.next_page.first());
        pair.map(|(prev, next)| format!("{prev} {next}"))
    }

    /// Whether `key` turns the pages of a tab: the shell takes it before anything else does,
    /// also where there is no other page.
    pub fn turns_pages(&self, key: &str) -> bool {
        self.next_page
            .iter()
            .chain(&self.prev_page)
            .any(|k| k == key)
    }
}

impl Default for GlobalKeys {
    fn default() -> Self {
        GlobalKeys {
            next_page: keys(&["]"]),
            prev_page: keys(&["["]),
            focus_projects: keys(&["P", "F"]),
            diagnostics: keys(&["D"]),
            refresh: keys(&["r", "f5"]),
            help: keys(&["?"]),
            quit: keys(&["q", "ctrl+c", "ctrl+q"]),
        }
    }
}

/// Which palette the person asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

/// `theme.ron`. Colors are by name; a frontend ignores the names it has no use for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Theme {
    pub appearance: Appearance,
    pub colors: BTreeMap<String, [u8; 3]>,
}

/// The color names `theme.ron` may override.
pub const COLOR_NAMES: &[&str] = &[
    "accent",
    "info",
    "success",
    "warning",
    "danger",
    "muted",
    "bg",
    "surface",
    "card",
    "raised",
    "line",
    "text",
    "text_dim",
    "text_faint",
    "link",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiConfig {
    pub keymap: KeyMap,
    pub global: GlobalKeys,
    pub theme: Theme,
    /// Entries that were ignored, in words.
    pub problems: Vec<String>,
}

/// `#rrggbb`.
fn color(s: &str) -> Option<[u8; 3]> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let part = |i| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

fn theme(v: &Value, problems: &mut Vec<String>) -> Theme {
    let mut out = Theme::default();
    match v["appearance"].as_str() {
        None | Some("system") => {}
        Some("light") => out.appearance = Appearance::Light,
        Some("dark") => out.appearance = Appearance::Dark,
        Some(other) => problems.push(format!(
            "theme.ron: appearance `{other}` is not \"system\", \"light\" or \"dark\""
        )),
    }
    for (name, value) in v["colors"].as_object().into_iter().flatten() {
        match value.as_str().and_then(color) {
            Some(c) if COLOR_NAMES.contains(&name.as_str()) => {
                out.colors.insert(name.clone(), c);
            }
            Some(_) => problems.push(format!("theme.ron: unknown color `{name}`")),
            None => problems.push(format!("theme.ron: color `{name}` must be \"#rrggbb\"")),
        }
    }
    out
}

impl UiConfig {
    pub fn from_dto(dto: &UiDto) -> Self {
        let mut problems = Vec::new();
        let mut keymap = KeyMap::default();
        for (name, keys) in &dto.builtins {
            let slot = match name.as_str() {
                "up" => &mut keymap.up,
                "down" => &mut keymap.down,
                "top" => &mut keymap.top,
                "bottom" => &mut keymap.bottom,
                "page_up" => &mut keymap.page_up,
                "page_down" => &mut keymap.page_down,
                "toggle_select" => &mut keymap.toggle_select,
                "select_all" => &mut keymap.select_all,
                "select_none" => &mut keymap.select_none,
                "focus_query" => &mut keymap.focus_query,
                other => {
                    problems.push(format!("keymaps.ron: unknown built-in `{other}`"));
                    continue;
                }
            };
            slot.clone_from(keys);
        }
        let mut global = GlobalKeys::default();
        for (name, keys) in &dto.global {
            let slot = match name.as_str() {
                "next_page" => &mut global.next_page,
                "prev_page" => &mut global.prev_page,
                "focus_projects" => &mut global.focus_projects,
                "diagnostics" => &mut global.diagnostics,
                "refresh" => &mut global.refresh,
                "help" => &mut global.help,
                "quit" => &mut global.quit,
                other => {
                    problems.push(format!("keymaps.ron: unknown global key `{other}`"));
                    continue;
                }
            };
            slot.clone_from(keys);
        }
        let theme = theme(&dto.theme, &mut problems);
        UiConfig {
            keymap,
            global,
            theme,
            problems,
        }
    }
}

/// What a frontend with no tab at all says: where the tabs come from and how to get them.
pub const NO_PACKAGES: &str = "no tabs: no packages are installed\n\n\
vett installs its tabs from the vett-pkg-* programs beside `vett`.\n\
In a source checkout: cargo build --bins\n\
Then: vett daemon restart\n\
`vett package list` shows what is installed.";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn overrides_apply_and_mistakes_are_reported() {
        let dto = UiDto {
            builtins: [("down".to_owned(), vec!["n".to_owned()])].into(),
            global: [("quit".to_owned(), vec!["x".to_owned()])].into(),
            theme: json!({"appearance": "light", "colors": {"accent": "#0a0B0c", "nope": "#000000", "text": "red"}}),
        };
        let ui = UiConfig::from_dto(&dto);
        assert_eq!(ui.keymap.down, ["n"]);
        assert_eq!(ui.keymap.up, KeyMap::default().up);
        assert_eq!(ui.global.quit, ["x"]);
        assert_eq!(ui.global.help, ["?"]);
        assert_eq!(ui.theme.appearance, Appearance::Light);
        assert_eq!(ui.theme.colors["accent"], [10, 11, 12]);
        assert_eq!(ui.problems.len(), 2, "{:?}", ui.problems);
    }
}
