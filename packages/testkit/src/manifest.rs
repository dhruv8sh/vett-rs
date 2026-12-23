use std::collections::BTreeSet;

use serde::Deserialize;
use vett_model::{Tab, TabSpec};

use crate::FakeHost;

/// A package's `package.ron`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub binary: String,
    pub permissions: Vec<String>,
    #[serde(default)]
    pub exports: Vec<String>,
    #[serde(default)]
    pub actions: Vec<vett_host::files::ActionEntry>,
    #[serde(default)]
    pub pages: Vec<vett_host::files::PageEntry>,
}

/// Checks `package.ron` against the running package: the binary's name, known capability
/// names, exported functions that exist, the pages it lists, tab specifications vett accepts,
/// and commands bound to declared tabs with one key each.
pub fn check_package(ron_text: &str, binary: &str, host: &mut FakeHost) -> Manifest {
    let manifest: Manifest = ron::from_str(ron_text).expect("package.ron parses");
    assert_eq!(manifest.binary, binary);
    assert!(!manifest.name.is_empty() && !manifest.version.is_empty());
    let known: BTreeSet<&str> = vett_engine::caps::CAP_NAMES.iter().map(|c| c.0).collect();
    for p in &manifest.permissions {
        assert!(known.contains(p.as_str()), "unknown capability `{p}`");
    }
    for f in &manifest.exports {
        // Only that it exists: the arguments are empty and primitives may refuse them.
        if let Err(e) = host.invoke(f, serde_json::json!({})) {
            assert_ne!(e.code, "unknown_method", "export `{f}`: {e}");
        }
    }
    host.take_calls();
    let declared = host.declaration().clone();
    let listed: BTreeSet<&String> = manifest.pages.iter().map(|p| &p.id).collect();
    assert_eq!(
        listed,
        declared.tabs.keys().collect(),
        "package.ron's pages are those the binary declares"
    );
    for (id, spec) in &declared.tabs {
        let spec: TabSpec =
            serde_json::from_value(spec.clone()).unwrap_or_else(|e| panic!("tab `{id}`: {e}"));
        Tab::compile(id, &manifest.name, spec, jiff::Timestamp::now())
            .unwrap_or_else(|e| panic!("tab `{id}`: {e:#?}"));
    }
    // package.ron exports exactly what the binary declares, and every default key has one
    // meaning where it is pressed.
    let mut catalog = vett_host::bindings::Catalog::default();
    let problems = catalog.add(&manifest.name, &declared, &manifest.actions);
    assert!(problems.is_empty(), "{problems:#?}");
    let mut where_pressed = std::collections::BTreeMap::new();
    for c in &declared.commands {
        for k in &c.keys {
            let action = c.id();
            let other = where_pressed.insert((c.context().to_owned(), k.clone()), action.clone());
            assert!(
                other.as_ref().is_none_or(|o| *o == action),
                "key `{k}` in context `{}` runs both {other:?} and {action}",
                c.context()
            );
        }
    }
    let (mut keys, mut names) = (BTreeSet::new(), BTreeSet::new());
    for c in &declared.commands {
        assert!(declared.tabs.contains_key(&c.tab), "{c:?}: no such tab");
        assert!(!c.short.is_empty() && !c.help.is_empty(), "{c:?}");
        assert!(
            names.insert((&c.tab, &c.name)),
            "command `{}` twice on `{}`",
            c.name,
            c.tab
        );
        for k in &c.keys {
            assert!(keys.insert((&c.tab, k)), "key `{k}` twice on `{}`", c.tab);
        }
    }
    manifest
}
