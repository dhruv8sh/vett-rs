use serde_json::{Value, json};
use vett_protocol::ModelError;
use vett_sdk::protocol::Surface;

use crate::{FakeHost, Screen};

const MANY: usize = 300;
const FAILURE: &str = "the forge is down";

/// Rows taken for [`check_selection`]: each is highlighted with each other one selected.
const PICKED: usize = 3;

/// Draws `tab` empty, loading, failed, with one row and with many, on every surface it is
/// for and in a small terminal, and after each key the page takes there. A form that opens
/// while one row is highlighted and another selected must be about the selected one, which is
/// what its submit changes. `host` must have rows for it.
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
    let declared = &host.declaration().tabs[tab]["surfaces"];
    // A page is on a phone when it says so.
    let phone = declared
        .as_array()
        .is_some_and(|a| a.iter().any(|s| s == "mobile"));
    for surface in [Surface::Tui, Surface::Gui]
        .into_iter()
        .chain(phone.then_some(Surface::Mobile))
    {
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
        check_selection(host, tab, surface, &rows);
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

/// What opens a form: a key, or the button with a label.
#[derive(Debug, Clone, PartialEq)]
enum Opener {
    Key(String),
    Button(String),
}

/// An open form with the title over it and the values it starts with.
#[derive(Debug, Clone, PartialEq)]
struct Opened {
    title: String,
    form: Value,
    values: Value,
}

/// A form acts on the selected rows and not on the highlighted one, so with another row
/// selected it must be the form that opens for that row alone. One that names its row in the
/// submit's `args` is about that whatever is selected.
fn check_selection(host: &mut FakeHost, tab: &str, surface: Surface, rows: &[Value]) {
    let picked = &rows[..rows.len().min(PICKED)];
    let base = Screen::with_rows(host, tab, surface, picked);
    let extras = host.summary(tab, picked);
    let ids: Vec<String> = base.rows.iter().map(|r| r.id.0.clone()).collect();
    let actions = host.declaration().tabs[tab]["actions"].clone();
    let keys: Vec<Opener> = host
        .declaration()
        .commands
        .iter()
        .filter(|c| c.tab == tab)
        .filter_map(|c| c.keys.first().cloned().map(Opener::Key))
        .collect();
    // As the page starts, and with its detail open, which has buttons of its own.
    for state in [json!({}), json!({ "detail": true })] {
        for highlighted in &ids {
            for selected in ids.iter().filter(|id| *id != highlighted) {
                let screen = |focus: &str, select: &[&str]| {
                    let mut s = Screen::with_rows(host, tab, surface, picked);
                    s.extras = extras.clone();
                    s.state = state.clone();
                    s.focus(focus);
                    s.select(select);
                    s
                };
                let mut mixed = screen(highlighted, &[selected]);
                let mut alone = screen(selected, &[]);
                let mut other = screen(highlighted, &[]);
                let mut openers = keys.clone();
                buttons(&mixed.render(host), &mut openers);
                for opener in &openers {
                    let Some(got) = opened(host, &mut mixed, &state, opener) else {
                        continue;
                    };
                    let submit = &got.form["submit"];
                    let action = submit["action"].as_str().unwrap_or_default();
                    let takes_rows =
                        matches!(actions[action]["rows"].as_str(), Some("one" | "many"));
                    if !takes_rows || submit["args"].is_object() {
                        continue;
                    }
                    let wanted = opened(host, &mut alone, &state, opener);
                    // Alone, the selected row may have no such button, or a key that needs no
                    // form for it: then only it must not be the highlighted row's form.
                    let right = if wanted.is_some() {
                        wanted.as_ref() == Some(&got)
                    } else {
                        opened(host, &mut other, &state, opener).as_ref() != Some(&got)
                    };
                    assert!(
                        right,
                        "{tab} on {surface:?}, {opener:?}: `{highlighted}` is highlighted and \
                         `{selected}` selected, so the form must be about `{selected}`:\n{got:#?}\nand not\n{wanted:#?}"
                    );
                }
            }
        }
    }
}

/// The form `opener` opens on `s` from `state`, if it does.
fn opened(host: &mut FakeHost, s: &mut Screen, state: &Value, opener: &Opener) -> Option<Opened> {
    s.state = state.clone();
    s.forms.clear();
    let effects = match opener {
        Opener::Key(key) => s.press(host, key),
        Opener::Button(label) => {
            let tree = s.render(host);
            let effect = crate::phone::effect_of(&tree, label)?;
            s.apply(&effect);
            effect
        }
    };
    let id = effects["state"]["mode"].as_str()?.to_owned();
    let tree = s.render(host);
    let (title, form) = titled_form(&tree, &id, "")?;
    Some(Opened {
        title,
        form,
        values: json!(s.forms.get(&id)),
    })
}

/// Form `id` with the nearest title over it: a panel's, or on a phone the bold line before it.
fn titled_form(tree: &Value, id: &str, title: &str) -> Option<(String, Value)> {
    match tree {
        Value::Object(o) if o.get("type").is_some_and(|t| t == "form") && tree["id"] == id => {
            Some((title.to_owned(), tree.clone()))
        }
        Value::Object(o) => {
            let title = o.get("title").and_then(Value::as_str).unwrap_or(title);
            o.values().find_map(|v| titled_form(v, id, title))
        }
        Value::Array(a) => {
            let mut title = title.to_owned();
            a.iter().find_map(|v| {
                if v["type"] == "text"
                    && v["bold"] == true
                    && let Some(text) = v["text"].as_str()
                {
                    text.clone_into(&mut title);
                }
                titled_form(v, id, &title)
            })
        }
        _ => None,
    }
}

/// The buttons in `tree` that open a form.
fn buttons(tree: &Value, out: &mut Vec<Opener>) {
    match tree {
        Value::Object(o) => {
            if tree["effect"]["state"]["mode"].is_string()
                && let Some(label) = tree["label"].as_str()
            {
                out.push(Opener::Button(label.to_owned()));
            }
            o.values().for_each(|v| buttons(v, out));
        }
        Value::Array(a) => a.iter().for_each(|v| buttons(v, out)),
        _ => {}
    }
}

fn has_table(tree: &Value) -> bool {
    match tree {
        Value::Object(o) => {
            o.get("type").is_some_and(|t| t == "table" || t == "cards") || o.values().any(has_table)
        }
        Value::Array(a) => a.iter().any(has_table),
        _ => false,
    }
}
