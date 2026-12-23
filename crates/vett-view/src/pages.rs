//! The pages of a tab and the keys that turn them, the same on every surface. Shells ask
//! after the view had its chance at a key, so a page that uses `[` itself keeps it, and the
//! switcher names the pair that is left.

use vett_protocol::{Catalogue, Surface, TabId, TabInfo};

use crate::{GlobalKeys, KeyHelp};

/// The switcher of the tab being shown.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pages {
    /// In order, by the name the switcher shows; empty when the tab has a single page.
    pub pages: Vec<(TabId, String)>,
    /// Which of them is shown (0-based).
    pub shown: usize,
    /// The keys that turn them here (`[ ]`); `None` when the page uses all of them itself.
    pub keys: Option<String>,
    /// Whether a digit picks one: only while the first pair turns the pages.
    pub digits: bool,
}

impl Pages {
    /// The pages of `active`'s tab, on a page whose view binds the keys `used`.
    pub fn of(
        catalogue: &Catalogue,
        active: &TabId,
        surface: &Surface,
        global: &GlobalKeys,
        used: &[KeyHelp],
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
        let taken = |key: &str| used.iter().any(|k| k.from_view() && k.key == key);
        let free = |keys: &[String]| keys.iter().find(|k| !taken(k)).cloned();
        let pair = |prev, next| Some(format!("{} {}", free(prev)?, free(next)?));
        let first = pair(&global.prev_page, &global.next_page);
        Pages {
            pages,
            shown,
            digits: first.is_some(),
            keys: first.or_else(|| pair(&global.prev_page_alt, &global.next_page_alt)),
        }
    }

    /// The page `key` goes to.
    pub fn go(&self, key: &str, global: &GlobalKeys) -> Option<&TabId> {
        let n = self.pages.len();
        if n < 2 {
            return None;
        }
        let any = |a: &[String], b: &[String]| a.iter().chain(b).any(|k| k == key);
        let to = if any(&global.next_page, &global.next_page_alt) {
            (self.shown + 1) % n
        } else if any(&global.prev_page, &global.prev_page_alt) {
            (self.shown + n - 1) % n
        } else if self.digits && key.len() == 1 {
            key.parse::<usize>().ok()?.checked_sub(1)?
        } else {
            return None;
        };
        self.pages.get(to).map(|(id, _)| id)
    }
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
    use crate::{Scope, UiConfig};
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

    fn used(keys: &[&str]) -> Vec<KeyHelp> {
        keys.iter()
            .map(|k| KeyHelp {
                key: (*k).to_owned(),
                help: "its own".into(),
                short: None,
                scope: Scope::Package,
                from: None,
            })
            .collect()
    }

    fn pages(active: &str, keys: &[&str]) -> Pages {
        let global = UiConfig::default().global;
        Pages::of(
            &catalogue(),
            &active.into(),
            &Surface::Tui,
            &global,
            &used(keys),
        )
    }

    fn go(active: &str, keys: &[&str], key: &str) -> Option<String> {
        let global = UiConfig::default().global;
        pages(active, keys).go(key, &global).map(|t| t.0.clone())
    }

    #[test]
    fn a_tab_of_several_has_a_switcher() {
        let p = pages("b", &[]);
        let names: Vec<&str> = p.pages.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert_eq!((p.shown, p.keys.as_deref()), (1, Some("[ ]")));
        assert_eq!(pages("alone", &[]), Pages::default());
    }

    #[test]
    fn keys_turn_and_digits_pick() {
        for (from, key, to) in [
            ("a", "]", Some("b")),
            ("a", "[", Some("c")),
            ("c", "}", Some("a")),
            ("b", "{", Some("a")),
            ("a", "3", Some("c")),
            ("a", "4", None),
            ("a", "0", None),
            ("a", "x", None),
            ("alone", "]", None),
            ("alone", "1", None),
        ] {
            assert_eq!(go(from, &[], key).as_deref(), to, "{from} {key}");
        }
    }

    #[test]
    fn a_page_that_uses_the_brackets_leaves_the_other_pair() {
        let p = pages("a", &["]"]);
        assert_eq!(p.keys.as_deref(), Some("{ }"));
        assert_eq!(go("a", &["]"], "2"), None, "digits go with the brackets");
        assert_eq!(go("a", &["]"], "}").as_deref(), Some("b"));
        assert_eq!(pages("a", &["]", "{"]).keys, None);
    }

    #[test]
    fn remapped_keys_turn_the_pages_and_are_the_ones_named() {
        let keys = |k: &[&str]| k.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>();
        let mut global = UiConfig::default().global;
        global.prev_page = keys(&["<", "left"]);
        global.next_page = keys(&[">", "right"]);
        let of =
            |used: &[KeyHelp]| Pages::of(&catalogue(), &"a".into(), &Surface::Tui, &global, used);
        let p = of(&[]);
        assert_eq!(p.keys.as_deref(), Some("< >"));
        for (key, to) in [(">", Some("b")), ("left", Some("c")), ("]", None)] {
            assert_eq!(p.go(key, &global).map(|t| t.0.as_str()), to, "{key}");
        }
        assert_eq!(of(&used(&["<"])).keys.as_deref(), Some("left >"));
        global.next_page.clear();
        let p = Pages::of(&catalogue(), &"a".into(), &Surface::Tui, &global, &[]);
        assert_eq!(p.keys.as_deref(), Some("{ }"), "half a pair is none");
    }

    #[test]
    fn a_digit_reaches_the_ninth_page_and_the_brackets_the_rest() {
        let tabs: Vec<_> = (1..=11)
            .map(|i| {
                json!({ "id": format!("p{i}"), "title": "", "package": "p", "surfaces": ["tui"],
                    "position": i, "parent": (i > 1).then_some("p1") })
            })
            .collect();
        let c: Catalogue = serde_json::from_value(json!({ "rev": 1, "tabs": tabs })).unwrap();
        let global = UiConfig::default().global;
        let go = |from: &str, key| {
            let p = Pages::of(&c, &from.into(), &Surface::Tui, &global, &[]);
            assert_eq!(p.pages.len(), 11);
            p.go(key, &global).unwrap().0.clone()
        };
        assert_eq!(go("p1", "9"), "p9");
        assert_eq!(go("p9", "]"), "p10");
        assert_eq!(go("p1", "["), "p11");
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
        let on = |surface| {
            Pages::of(&c, &"a".into(), &surface, &global, &[])
                .pages
                .len()
        };
        assert_eq!((on(Surface::Tui), on(Surface::Gui)), (0, 2));
    }
}
