//! The frontend's Luau host: the same packages the daemon loads, built with the view
//! registry only.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use vett_engine::{LuauType, Services};
use vett_lua::{EmbeddedFiles, ExportKind, Host, HostBuilder, Limits, TrustStore};
use vett_protocol::{Surface, TabInfo};

use crate::view::{Binding, DefaultView, TabView};

/// Builds a [`ViewHost`]. Package sources work exactly as for the daemon's
/// [`HostBuilder`] (which this wraps): trust, overrides and diagnostics included.
pub struct ViewHostBuilder {
    inner: HostBuilder,
    surface: Surface,
}

impl ViewHostBuilder {
    #[must_use]
    pub fn embedded(mut self, pkgs: impl IntoIterator<Item = EmbeddedFiles>) -> Self {
        self.inner = self.inner.embedded(pkgs);
        self
    }

    #[must_use]
    pub fn first_party_dir(mut self, dir: &Path) -> Self {
        self.inner = self.inner.first_party_dir(dir);
        self
    }

    #[must_use]
    pub fn user_dir(mut self, dir: &Path) -> Self {
        self.inner = self.inner.user_dir(dir);
        self
    }

    /// A project's packages; they load only when trusted and unchanged.
    #[must_use]
    pub fn project(mut self, root: &Path, trust: &TrustStore) -> Self {
        self.inner = self.inner.project(root, trust);
        self
    }

    /// Budgets for every view call (render, keys, init).
    #[must_use]
    pub fn limits(mut self, l: Limits) -> Self {
        self.inner = self.inner.limits(l);
        self
    }

    #[must_use]
    pub fn services(mut self, s: Arc<Services>) -> Self {
        self.inner = self.inner.services(s);
        self
    }

    /// Loads the packages. Never fails; see [`Host::diagnostics`].
    pub async fn build(self) -> ViewHost {
        ViewHost {
            host: self.inner.build().await,
            surface: self.surface,
        }
    }
}

/// A frontend's view host for one surface. Cheap to clone.
#[derive(Debug, Clone)]
pub struct ViewHost {
    host: Host,
    surface: Surface,
}

impl ViewHost {
    /// A builder whose host can call only the [view primitives](crate::prims).
    pub fn builder(surface: Surface) -> ViewHostBuilder {
        ViewHostBuilder {
            inner: Host::builder(crate::prims::registry()),
            surface,
        }
    }

    pub fn host(&self) -> &Host {
        &self.host
    }

    pub fn surface(&self) -> &Surface {
        &self.surface
    }

    /// The export that renders `tab` on this surface, if a package provides one. Tried in
    /// order: `"<tab>.<surface>"`, then `"<tab>-<surface>"` (manifest export names may not
    /// contain dots yet; see the crate docs).
    pub fn view_name(&self, tab: &str) -> Option<String> {
        let exports = self.host.exports(ExportKind::View);
        export_names(tab, &self.surface)
            .into_iter()
            .find(|n| exports.iter().any(|e| &e.name == n))
    }

    /// Opens a new instance of `info`'s tab, running the view's `init`. Uses the surface's
    /// [`DefaultView`] when no package has a view for it. An `init` failure is reported by
    /// every [`TabView::render`] of the instance.
    pub async fn open<W>(&self, info: TabInfo) -> TabView<W>
    where
        W: DeserializeOwned + LuauType + DefaultView,
    {
        let binding = match self.view_name(&info.id.0) {
            None => Binding::Default,
            Some(name) => {
                let keys = self
                    .host
                    .export_json(ExportKind::View, &name)
                    .map(|v| view_keys(&v))
                    .unwrap_or_default();
                Binding::Lua { name, keys }
            }
        };
        let mut v = TabView::new(self.clone(), binding, info);
        v.init().await;
        v
    }
}

fn export_names(tab: &str, surface: &Surface) -> [String; 2] {
    [format!("{tab}.{surface}"), format!("{tab}-{surface}")]
}

/// A view's `keys` (functions are dropped by `export_json`, so each entry is its `help`).
/// Keys containing `.` cannot be addressed by the host's dotted export paths and are left
/// out.
fn view_keys(v: &Json) -> BTreeMap<String, Option<String>> {
    let Some(Json::Object(keys)) = v.get("keys") else {
        return BTreeMap::new();
    };
    keys.iter()
        .filter(|(k, _)| !k.contains('.') && !k.is_empty())
        .map(|(k, e)| {
            let help = e.get("help").and_then(Json::as_str).map(str::to_owned);
            (k.clone(), help)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_keep_help_and_skip_dotted() {
        let k = view_keys(&json!({ "keys": { "d": { "help": "delete" }, "x": [], ".": {} } }));
        assert_eq!(k.len(), 2);
        assert_eq!(k["d"].as_deref(), Some("delete"));
        assert_eq!(k["x"], None);
        assert!(view_keys(&json!({})).is_empty());
    }

    #[test]
    fn export_names_try_dot_then_dash() {
        assert_eq!(
            export_names("items", &Surface::Tui),
            ["items.tui", "items-tui"]
        );
    }
}
