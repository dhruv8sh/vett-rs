//! The pages of a tab and the keys that turn them, the same on every surface: `]` goes to the
//! next page and from a tab's last page to the next tab, `[` the other way. They are the
//! shell's alone: it takes them before the page does ([`GlobalKeys::turns_pages`]). A bare
//! digit is the page's; `ctrl+1` and `alt+1` go to a tab ([`crate::tab_chord`]).

use vett_protocol::{Catalogue, Surface, TabId, TabInfo};

use crate::GlobalKeys;

/// The switcher of the tab being shown.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pages {
    /// In order, by the name the switcher shows; empty when the tab has a single page.
    pub pages: Vec<(TabId, String)>,
    /// Which of them is shown (0-based).
    pub shown: usize,
    /// The keys that turn them (`[ ]`); `None` when there is no such pair.
    pub keys: Option<String>,
}

impl Pages {
    /// The pages of `active`'s tab.
    pub fn of(
        catalogue: &Catalogue,
        active: &TabId,
        surface: &Surface,
        global: &GlobalKeys,
    ) -> Pages {
        let pages: Vec<_> = catalogue
            .pages(active, surface)
            .into_iter()
            .map(name)
            .collect();
        let shown = pages.iter().position(|(id, _)| id == active);
        let Some(shown) = shown.filter(|_| pages.len() > 1) else {
            return Pages::default();
        };
        Pages {
            pages,
            shown,
            keys: global.page_pair(),
        }
    }
}

/// The page `key` goes to from `active`: the one beside it, in its tab or the next one's
/// first or the previous one's last. The order goes round. `None`: no such key, or nowhere
/// else to go.
pub fn turn(
    catalogue: &Catalogue,
    active: &TabId,
    surface: &Surface,
    global: &GlobalKeys,
    key: &str,
) -> Option<TabId> {
    let any = |keys: &[String]| keys.iter().any(|k| k == key);
    let (next, prev) = (any(&global.next_page), any(&global.prev_page));
    if !(next || prev) {
        return None;
    }
    let all: Vec<&TabId> = catalogue
        .bar(surface)
        .into_iter()
        .flat_map(|tab| catalogue.pages(&tab.id, surface))
        .map(|page| &page.id)
        .collect();
    let to = match all.iter().position(|id| *id == active) {
        None => 0,
        Some(at) if next => (at + 1) % all.len(),
        Some(at) => (at + all.len() - 1) % all.len(),
    };
    all.get(to)
        .filter(|id| **id != active)
        .map(|id| (*id).clone())
}

/// Why the page `id` cannot be gone to.
pub fn page_not_shown(id: &str) -> String {
    format!("`page:{id}` is not shown: see `tabs` in vett.ron")
}

fn name(t: &TabInfo) -> (TabId, String) {
    (t.id.clone(), t.page_name().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UiConfig;
    use serde_json::json;

    fn catalogue() -> Catalogue {
        let tab = |id: &str, position: i32, parent: Option<&str>| {
            json!({ "id": id, "title": id, "package": "p", "surfaces": ["tui", "gui"],
                "position": position, "parent": parent })
        };
        serde_json::from_value(json!({ "rev": 1, "tabs": [
            tab("a", 0, None), tab("b", 1, Some("a")), tab("c", 2, Some("a")), tab("alone", 9, None),
        ] }))
        .unwrap()
    }

    fn pages(active: &str) -> Pages {
        let global = UiConfig::default().global;
        Pages::of(&catalogue(), &active.into(), &Surface::Tui, &global)
    }

    fn go(active: &str, key: &str) -> Option<String> {
        let global = UiConfig::default().global;
        let to = turn(&catalogue(), &active.into(), &Surface::Tui, &global, key);
        to.map(|t| t.0)
    }

    #[test]
    fn a_tab_of_several_has_a_switcher() {
        let p = pages("b");
        let names: Vec<&str> = p.pages.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert_eq!((p.shown, p.keys.as_deref()), (1, Some("[ ]")));
        assert_eq!(pages("alone"), Pages::default());
    }

    #[test]
    fn keys_turn_the_pages_and_go_on_in_the_next_tab() {
        for (from, key, to) in [
            ("a", "]", Some("b")),
            ("a", "[", Some("alone")),
            ("c", "]", Some("alone")),
            ("b", "[", Some("a")),
            ("a", "}", None),
            ("a", "3", None),
            ("a", "x", None),
            ("alone", "]", Some("a")),
            ("alone", "[", Some("c")),
            ("alone", "1", None),
        ] {
            assert_eq!(go(from, key).as_deref(), to, "{from} {key}");
        }
    }

    #[test]
    fn remapped_keys_turn_the_pages_and_are_the_ones_named() {
        let keys = |k: &[&str]| k.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>();
        let mut global = UiConfig::default().global;
        global.prev_page = keys(&["<", "left"]);
        global.next_page = keys(&[">", "right"]);
        let p = Pages::of(&catalogue(), &"a".into(), &Surface::Tui, &global);
        assert_eq!(p.keys.as_deref(), Some("< >"));
        for (key, to) in [(">", Some("b")), ("left", Some("alone")), ("]", None)] {
            let at = turn(&catalogue(), &"a".into(), &Surface::Tui, &global, key);
            assert_eq!(at.as_ref().map(|t| t.0.as_str()), to, "{key}");
        }
        assert!(global.turns_pages("left") && !global.turns_pages("]"));
        global.next_page.clear();
        let p = Pages::of(&catalogue(), &"a".into(), &Surface::Tui, &global);
        assert_eq!(p.keys, None, "half a pair is none");
    }

    #[test]
    fn only_the_pages_of_this_surface_count() {
        let mut c = catalogue();
        c.tabs.retain(|t| t.id.0 != "c");
        for t in &mut c.tabs {
            if t.id.0 == "b" {
                t.surfaces = vec![Surface::Gui];
            }
        }
        let global = UiConfig::default().global;
        let on = |surface| Pages::of(&c, &"a".into(), &surface, &global).pages.len();
        assert_eq!((on(Surface::Tui), on(Surface::Gui)), (0, 2));
    }
}
