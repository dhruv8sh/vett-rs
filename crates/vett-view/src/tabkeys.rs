//! Tab switching chords, the same on every surface: `ctrl+1`..`ctrl+9` go to a tab of the
//! bar by place, `ctrl+<shortcut>` to the tab with that one-key shortcut. `ctrl+` is Cmd on
//! macOS in the desktop app; `alt+` works as well, for terminals that cannot send
//! `ctrl+1` or `ctrl+,`. Shells check these before a view's keys, so they never collide.

use vett_protocol::{TabId, TabInfo};

/// The tab `key` (a key name such as `ctrl+2` or `alt+p`) switches to, if any.
pub fn tab_chord(key: &str, bar: &[&TabInfo]) -> Option<TabId> {
    let rest = key
        .strip_prefix("ctrl+")
        .or_else(|| key.strip_prefix("alt+"))?;
    if rest.len() == 1
        && let Some(d) = rest.chars().next().and_then(|c| c.to_digit(10))
        && d >= 1
    {
        return bar.get(d as usize - 1).map(|t| t.id.clone());
    }
    bar.iter()
        .find(|t| t.shortcut.as_deref() == Some(rest) && !rest.contains(' '))
        .map(|t| t.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vett_protocol::Schema;

    fn tab(id: &str, shortcut: Option<&str>) -> TabInfo {
        TabInfo {
            id: id.into(),
            title: id.into(),
            package: "p".into(),
            surfaces: vec![],
            icon: None,
            shortcut: shortcut.map(str::to_owned),
            position: 0,
            parent: None,
            tab_title: None,
            page_title: None,
            schema: Schema::default(),
            initial_query: String::new(),
            action_labels: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn chords_pick_tabs_by_place_or_shortcut() {
        let (a, b) = (tab("prs", Some("p")), tab("settings", Some(",")));
        let bar = [&a, &b];
        let id = |k| tab_chord(k, &bar).map(|t| t.0);
        assert_eq!(id("ctrl+2").as_deref(), Some("settings"));
        assert_eq!(id("alt+1").as_deref(), Some("prs"));
        assert_eq!(id("ctrl+p").as_deref(), Some("prs"));
        assert_eq!(id("alt+,").as_deref(), Some("settings"));
        assert_eq!(id("ctrl+9"), None);
        assert_eq!(id("ctrl+0"), None);
        // Bare keys are the view's.
        assert_eq!(id("p"), None);
        assert_eq!(id("2"), None);
    }
}
