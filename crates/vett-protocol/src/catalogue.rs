//! The tab catalogue: which tabs exist and which surfaces can show them.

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
    /// The fields of the tab's rows, for filtering with `vett-query` on the client.
    #[serde(default, skip_serializing_if = "Schema::is_empty")]
    pub schema: Schema,
    /// The query a new tab instance starts with; the user may edit or clear it. Unlike
    /// the tab's base query (applied on the daemon), it is only a starting point.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub initial_query: String,
}

impl TabInfo {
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
            schema: Schema::default(),
            initial_query: String::new(),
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
}
