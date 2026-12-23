//! The tab catalogue: which tabs exist and which surfaces can show them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::TabId;
use crate::schema::Schema;
use crate::version::Surface;

/// One tab the daemon offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabInfo {
    /// Tab id, used in [`ClientMsg::Subscribe`](crate::ClientMsg::Subscribe).
    pub id: TabId,
    /// Display title.
    pub title: String,
    /// The package that provides it.
    pub package: String,
    /// Surfaces with a view for it (encoded as strings). A client hides tabs its surface
    /// is not listed for.
    #[serde(default)]
    pub surfaces: Vec<Surface>,
    /// Icon name, surface-interpreted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Suggested key shortcut, e.g. `"g p"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    /// Sort key for tab order; ties break by id.
    #[serde(default)]
    pub position: i32,
    /// A sub-tab of this tab: it has no place of its own in the tab bar, and opens in its
    /// parent's (which stays highlighted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<TabId>,
    /// The bar's name for the tab this page is the first of, when it is not `title`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_title: Option<String>,
    /// The page switcher's name for this page, when it is not `title`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_title: Option<String>,
    /// The fields of the tab's rows, for filtering with `vett-query` on the client.
    #[serde(default, skip_serializing_if = "Schema::is_empty")]
    pub schema: Schema,
    /// The query a new tab instance starts with; the user may edit or clear it. Unlike
    /// the tab's base query (applied on the daemon), it is only a starting point.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub initial_query: String,
    /// What the tab's actions are called, by name, for the buttons of a question.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub action_labels: BTreeMap<String, String>,
}

impl TabInfo {
    /// Its name in the tab bar.
    pub fn bar_name(&self) -> &str {
        self.tab_title.as_deref().unwrap_or(&self.title)
    }

    /// Its name among the pages of its tab.
    pub fn page_name(&self) -> &str {
        self.page_title.as_deref().unwrap_or(&self.title)
    }

    /// Whether `surface` has a view for this tab.
    pub fn supports(&self, surface: &Surface) -> bool {
        self.surfaces.contains(surface)
    }
}

/// Every tab, sent after [`Welcome`](crate::Welcome) and whenever packages change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalogue {
    /// The tabs, in no guaranteed order (sort by `position`, then `id`).
    pub tabs: Vec<TabInfo>,
    /// Increases each time the catalogue changes.
    pub rev: u64,
}

impl Catalogue {
    /// What action `name` of `tab` is called; made from its name when it has no label.
    pub fn action_label(&self, tab: &TabId, name: &str) -> String {
        // A package that goes on after an action asks under this name.
        let name = name.strip_prefix("result of ").unwrap_or(name);
        let info = self.tabs.iter().find(|t| &t.id == tab);
        if let Some(label) = info.and_then(|t| t.action_labels.get(name)) {
            return label.clone();
        }
        let words = name.replace('_', " ");
        let mut chars = words.chars();
        let first = chars.next().map(|c| c.to_uppercase().to_string());
        first.unwrap_or_default() + chars.as_str()
    }

    /// The tab bar for `surface`: [`Catalogue::for_surface`] without sub-tabs.
    pub fn bar(&self, surface: &Surface) -> Vec<&TabInfo> {
        self.for_surface(surface)
            .into_iter()
            .filter(|t| t.parent.is_none())
            .collect()
    }

    /// The bar tab `id` shows in: its parent for a sub-tab, else itself.
    pub fn slot<'a>(&'a self, id: &'a TabId) -> &'a TabId {
        self.tabs
            .iter()
            .find(|t| &t.id == id)
            .and_then(|t| t.parent.as_ref())
            .unwrap_or(id)
    }

    /// The pages of the bar tab that `id` shows in, in order: the tab's first page, then its
    /// sub-tabs.
    pub fn pages(&self, id: &TabId, surface: &Surface) -> Vec<&TabInfo> {
        let slot = self.slot(id);
        self.for_surface(surface)
            .into_iter()
            .filter(|t| self.slot(&t.id) == slot)
            .collect()
    }

    /// Tabs `surface` can show (sub-tabs included), sorted by `position` then `id`.
    pub fn for_surface(&self, surface: &Surface) -> Vec<&TabInfo> {
        let mut v: Vec<&TabInfo> = self.tabs.iter().filter(|t| t.supports(surface)).collect();
        v.sort_by(|a, b| a.position.cmp(&b.position).then_with(|| a.id.cmp(&b.id)));
        v
    }
}

#[cfg(test)]
mod sub_tab_tests {
    use super::*;

    fn tab(id: &str, parent: Option<&str>) -> TabInfo {
        TabInfo {
            id: id.into(),
            title: id.into(),
            package: "p".into(),
            surfaces: vec![Surface::Tui],
            icon: None,
            shortcut: None,
            position: 0,
            parent: parent.map(TabId::from),
            tab_title: None,
            page_title: None,
            schema: Schema::default(),
            initial_query: String::new(),
            action_labels: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn sub_tabs_leave_the_bar_and_show_in_their_parents_slot() {
        let c = Catalogue {
            tabs: vec![tab("reviews", None), tab("review_runs", Some("reviews"))],
            rev: 1,
        };
        let bar: Vec<&str> = c
            .bar(&Surface::Tui)
            .iter()
            .map(|t| t.id.0.as_str())
            .collect();
        assert_eq!(bar, ["reviews"]);
        assert_eq!(c.for_surface(&Surface::Tui).len(), 2);
        assert_eq!(c.slot(&TabId::from("review_runs")).0, "reviews");
        assert_eq!(c.slot(&TabId::from("reviews")).0, "reviews");
    }

    #[test]
    fn an_action_goes_by_its_label_else_its_name() {
        let mut prs = tab("prs", None);
        prs.action_labels = BTreeMap::from([("post".into(), "Post review".into())]);
        let c = Catalogue {
            tabs: vec![tab("other", None), prs],
            rev: 1,
        };
        for (of, name, label) in [
            ("prs", "post", "Post review"),
            ("prs", "result of post", "Post review"),
            ("prs", "build_here", "Build here"),
            ("other", "post", "Post"),
            ("gone", "", ""),
        ] {
            assert_eq!(c.action_label(&TabId::from(of), name), label, "{of} {name}");
        }
    }

    #[test]
    fn pages_are_those_of_the_tab_in_order() {
        let at = |id: &str, parent, position| TabInfo {
            position,
            ..tab(id, parent)
        };
        let c = Catalogue {
            tabs: vec![
                at("z", Some("a"), 1),
                at("b", Some("a"), 2),
                at("a", None, 0),
                at("alone", None, 100),
            ],
            rev: 1,
        };
        let id = |s: &str| TabId::from(s);
        for of in ["a", "z", "b"] {
            let pages = c.pages(&id(of), &Surface::Tui);
            let ids: Vec<&str> = pages.iter().map(|t| t.id.0.as_str()).collect();
            assert_eq!(ids, ["a", "z", "b"], "{of}");
        }
    }
}
