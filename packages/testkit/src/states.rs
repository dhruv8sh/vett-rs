use serde_json::{Value, json};
use vett_protocol::ModelError;
use vett_sdk::protocol::Surface;

use crate::{FakeHost, Screen};

const MANY: usize = 300;
const FAILURE: &str = "the forge is down";

/// Draws `tab` empty, loading, failed, with one row and with many, on both surfaces and in a
/// small terminal, and after each key the page takes there. `host` must have rows for it.
pub fn check_every_state(host: &mut FakeHost, tab: &str) {
    let rows = host.source(tab);
    assert!(!rows.is_empty(), "`{tab}` needs rows to draw");
    let key = host.declaration().tabs[tab]["key"].as_str().unwrap_or("id");
    let many: Vec<Value> = (0..MANY)
        .map(|i| {
            let mut row = rows[i % rows.len()].clone();
            row[key] = json!(format!("{}~{i}", row[key].as_str().unwrap_or_default()));
            row
        })
        .collect();
    for surface in [Surface::Tui, Surface::Gui] {
        for rows in [&[], &rows[..1], &rows[..], &many[..]] {
            for (loading, failed) in [(false, false), (true, false), (false, true)] {
                // Many rows are about drawing them: once will do.
                if rows.len() == MANY && (loading || failed) {
                    continue;
                }
                let mut s = Screen::with_rows(host, tab, surface, rows);
                // The summary comes with the first rows.
                if !loading {
                    s.extras = host.summary(tab, rows);
                }
                s.loading = loading;
                s.error = failed.then(|| ModelError {
                    message: FAILURE.into(),
                    kind: None,
                });
                check(host, &mut s, rows.len());
            }
        }
    }
}

fn check(host: &mut FakeHost, s: &mut Screen, rows: usize) {
    let state = format!(
        "{} on {:?}: {rows} rows, loading: {}, failed: {}",
        s.tab(),
        s.surface,
        s.loading,
        s.error.is_some()
    );
    let tree = s.render(host);
    // The frontend's table says that it loads, or why it could not.
    if rows == 0 && (s.loading || s.error.is_some()) {
        assert!(has_table(&tree), "{state}: nothing says so in {tree:#}");
    }
    if s.surface == Surface::Tui {
        let text = s.text(host);
        if s.error.is_some() {
            assert!(text.contains(FAILURE), "{state}:\n{text}");
        }
        if rows == 0 && s.loading {
            assert!(text.contains("loading"), "{state}:\n{text}");
        }
        for size in [(80, 24), (40, 10), (20, 5)] {
            s.size = size;
            s.render(host);
        }
        s.size = (160, 48);
    }
    if rows == MANY {
        return;
    }
    let keys: Vec<String> = host
        .declaration()
        .commands
        .iter()
        // Without a row vett does not run what needs one.
        .filter(|c| c.tab == s.tab() && (rows > 0 || !c.on_item))
        .filter_map(|c| c.keys.first().cloned())
        .collect();
    for key in keys {
        s.state = json!({});
        s.forms.clear();
        s.press(host, &key);
        s.render(host);
    }
}

fn has_table(tree: &Value) -> bool {
    match tree {
        Value::Object(o) => {
            o.get("type").is_some_and(|t| t == "table") || o.values().any(has_table)
        }
        Value::Array(a) => a.iter().any(has_table),
        _ => false,
    }
}
