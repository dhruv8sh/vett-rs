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
    /// The fields of the tab's rows, for filtering with `vett-query` on the client.
    #[serde(default, skip_serializing_if = "Schema::is_empty")]
    pub schema: Schema,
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
    /// Tabs `surface` can show, sorted by `position` then `id`.
    pub fn for_surface(&self, surface: &Surface) -> Vec<&TabInfo> {
        let mut v: Vec<&TabInfo> = self.tabs.iter().filter(|t| t.supports(surface)).collect();
        v.sort_by(|a, b| a.position.cmp(&b.position).then_with(|| a.id.cmp(&b.id)));
        v
    }
}
