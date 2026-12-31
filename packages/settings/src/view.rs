//! The terminal and desktop views and their keys: the sections beside the table, a detail
//! pane and an editor by value kind.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui as ui;

use crate::TAB;

/// `section` of a setting, and its title, in order.
pub(crate) const SECTIONS: [(&str, &str); 8] = [
    ("context", "Context files"),
    ("agents", "Agents"),
    ("apps", "Apps"),
    ("toggles", "Toggles"),
    ("reviews", "Reviews"),
    ("notifications", "Notifications"),
    ("cost", "Cost"),
    ("ui", "Interface"),
];

pub(crate) fn commands() -> Vec<Command> {
    let c = |name, key, short, help, on_item| ui::command(TAB, name, key, short, help, on_item);
    let also = |mut command: Command, key: &str| {
        command.keys.push(key.into());
        command
    };
    vec![
        also(
            c("prev", "h", "prev", "show the previous section", false),
            "left",
        ),
        also(
            c("next", "l", "next", "show the next section", false),
            "right",
        ),
        c(
            "edit",
            "enter",
            "edit",
            "edit the setting: a toggle flips, a choice opens a picker, text and files an input",
            true,
        ),
        c("about", "i", "about", "show what the setting does", true).clicked(),
        c(
            "reset",
            "x",
            "reset",
            "reset the setting to its inherited value (project → global → system)",
            true,
        ),
        c(
            "scope",
            "s",
            "scope",
            "switch the scope: global, or a project's own settings",
            false,
        ),
        c(
            "close",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
    ]
}

/// The section shown, 1-based into [`SECTIONS`]; 0 is every section.
fn section(view: &ViewContext) -> usize {
    ui::ViewState::of(view)
        .int("section")
        .and_then(|i| usize::try_from(i).ok())
        .filter(|i| *i <= SECTIONS.len())
        .unwrap_or(0)
}

fn scope(view: &ViewContext) -> String {
    ui::ViewState::of(view)
        .str("scope")
        .unwrap_or("global")
        .to_owned()
}

/// The query showing section `i` of `scope`. It ends in a space: what is typed after it is a
/// word of its own.
pub(crate) fn query(i: usize, scope: &str) -> String {
    match i.checked_sub(1).and_then(|i| SECTIONS.get(i)) {
        Some((id, _)) => format!("section:{id} scope:{scope} "),
        None => format!("scope:{scope} "),
    }
}

pub(crate) fn scope_label(scope: &str) -> String {
    if scope == "global" {
        "Global".into()
    } else {
        format!("Project {scope}")
    }
}

/// Every scope known: global first, then those remembered, in the rows and focused.
fn scopes(view: &ViewContext) -> Vec<String> {
    let state = ui::ViewState::of(view);
    let mut out = vec!["global".to_owned()];
    let remembered = state.get("projects").as_array();
    let rows = ui::Model::of(view)
        .rows()
        .iter()
        .map(|r| ui::s(&r["scope"]));
    let focus = view.model["focus"].as_array();
    let names = remembered
        .into_iter()
        .flatten()
        .map(ui::s)
        .chain(rows)
        .chain(focus.into_iter().flatten().map(ui::s));
    for name in names {
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

fn go(view: &ViewContext, i: usize) -> Value {
    json!({
        "state": ui::ViewState::of(view).with(json!({ "section": i }), &[]),
        "query": query(i, &scope(view)),
    })
}

/// Switches to the next scope: global, then each project.
fn next_scope(view: &ViewContext) -> Value {
    let all = scopes(view);
    let current = scope(view);
    let at = all.iter().position(|s| *s == current).unwrap_or(0);
    let next = &all[(at + 1) % all.len()];
    json!({
        "state": ui::ViewState::of(view).with(json!({ "scope": next, "projects": all }), &[]),
        "query": query(section(view), next),
    })
}

/// A value as a person reads it.
pub(crate) fn shown(r: &Value) -> String {
    let v = ui::s(&r["value"]);
    match v.as_str() {
        "" => match ui::s(&r["kind"]).as_str() {
            "files" | "names" => "(none)".into(),
            "text" | "command" => "(agent default)".into(),
            _ => "(unset)".into(),
        },
        "true" => "on".into(),
        "false" => "off".into(),
        _ => v,
    }
}

fn source_tone(s: &str) -> &'static str {
    match s {
        "project" => "success",
        "global" => "info",
        _ => "muted",
    }
}

/// Everything known of a setting but what it does.
pub(crate) fn facts(r: &Value) -> Value {
    let s = |k: &str| ui::s(&r[k]);
    let plain = |label, key: &str| ui::pair(label, s(key), None);
    let src = s("source");
    let from = if src.is_empty() { "default" } else { &src };
    ui::kv(vec![
        ui::pair(
            "value",
            shown(r),
            ui::truthy(&r["changed"]).then_some("info"),
        ),
        ui::pair("from", from, Some(source_tone(&src))),
        plain("section", "section"),
        plain("kind", "kind"),
        plain("choices", "choices"),
        plain("inherited", "inherited"),
        plain("inherited from", "inherited_source"),
        plain("default", "default"),
        ui::pair("scope", scope_label(&s("scope")), None),
    ])
}

pub(crate) fn description(r: &Value) -> Value {
    ui::merge(
        ui::text(ui::s(&r["description"]), Some("muted")),
        json!({ "wrap": true }),
    )
}

fn detail(r: Option<&Value>) -> Value {
    let Some(r) = r else {
        return ui::block(Some("Setting"), ui::nothing("no setting selected"), None);
    };
    ui::block(
        Some(&ui::s(&r["key"])),
        ui::col(
            vec![facts(r), description(r)],
            vec![ui::len(10), ui::fill(1)],
        ),
        None,
    )
}

/// The editor for the setting the form acts on, by its kind.
pub(crate) fn wizard(view: &ViewContext) -> Option<Value> {
    let r = ui::Model::of(view).target()?;
    if ui::ViewState::of(view).mode() != Some("edit") {
        return None;
    }
    let (kind, key, value) = (ui::s(&r["kind"]), ui::s(&r["key"]), ui::s(&r["value"]));
    let (label, field_kind, options) = match kind.as_str() {
        "enum" => {
            let choices = ui::v(&r["choices"]);
            let choices = if choices.is_array() {
                choices
            } else {
                json!([])
            };
            (key.clone(), "select", Some(choices))
        }
        "files" | "names" => (
            format!(
                "{key} (in order, comma separated, quote one with spaces; @ prefixes are dropped)"
            ),
            "text",
            None,
        ),
        "bool" => (key.clone(), "select", Some(json!(["true", "false"]))),
        _ => (format!("{key} ({kind})"), "text", None),
    };
    let field = ui::field_spec(
        "value",
        &label,
        field_kind,
        json!({ "options": options, "value": value }),
    );
    Some(ui::block(
        Some(&format!("{key} — {}", scope_label(&ui::s(&r["scope"])))),
        ui::form("edit", vec![field], "Save", "set", None),
        Some("info"),
    ))
}

pub(crate) fn edit(view: &ViewContext, r: &Value) -> Value {
    ui::open(view, "edit", json!({ "value": ui::s(&r["value"]) }))
}

/// Sets `r`, whatever is selected.
pub(crate) fn set(r: &Value, value: &str) -> Value {
    json!({ "action": "set", "rows": [r["id"]], "args": { "value": value } })
}

/// Turns a toggle on, or off when it is.
pub(crate) fn flip(r: &Value) -> Value {
    let on = ui::s(&r["value"]) == "true";
    set(r, if on { "false" } else { "true" })
}

pub(crate) fn reset(r: &Value) -> Value {
    let label = if ui::s(&r["scope"]) == "global" {
        "Reset to default"
    } else {
        "Reset to inherited"
    };
    ui::button(label, json!({ "action": "reset", "rows": [r["id"]] }))
}

/// What the highlighted setting can do (desktop buttons).
fn actions(view: &ViewContext) -> Option<Value> {
    let r = ui::Model::of(view).focused()?;
    ui::toolbar(vec![
        ui::merge(
            ui::button("Edit…", ui::on_one(view, "setting", |r| edit(view, r))),
            json!({ "variant": "primary" }),
        ),
        reset(r),
    ])
}

pub(crate) fn render(view: &ViewContext) -> Value {
    if ui::on_phone(view) {
        return crate::mobile::render(view);
    }
    let model = ui::Model::of(view);
    let gui = view.surface == Surface::Gui;
    let (at, scope) = (section(view), scope(view));
    let item = |text: &str, id: &str, i| json!({ "text": text, "id": id, "effect": go(view, i) });
    let mut items = vec![item("All", "", 0)];
    items.extend(
        SECTIONS
            .iter()
            .enumerate()
            .map(|(i, (id, title))| item(title, id, i + 1)),
    );
    let sections = ui::block(
        Some(&scope_label(&scope)),
        ui::list(items, Some(at + 1)),
        None,
    );
    let mut title = at
        .checked_sub(1)
        .map_or("Settings", |i| SECTIONS[i].1)
        .to_owned();
    if !model.query().is_empty() && model.query().trim() != query(at, &scope).trim() {
        title = format!("Settings · {}", model.query());
    }
    let table = ui::table(
        "no setting matches",
        ui::TableOpts {
            columns: Some(
                ["key", "value", "source", "scope"]
                    .map(String::from)
                    .to_vec(),
            ),
            align: gui.then_some("left"),
            ..ui::TableOpts::default()
        },
    );
    // The list keeps its width whatever the page's is, and next to the details.
    let width = f64::from(view.size.width) * if ui::detail_open(view) { 0.6 } else { 1.0 };
    let main = ui::split(
        "h",
        (if gui { 180.0 } else { 20.0 } / width.max(1.0)).clamp(0.1, 0.4),
        sections,
        ui::block(Some(&format!("{title} ({})", model.shown())), table, None),
    );
    let page = ui::page(ui::Page {
        item_hints: (!gui).then(|| model.focused().is_some()),
        header: Some(ui::counts_noted(model, &[("changed", "Changed", "info")])),
        main,
        actions: gui.then(|| actions(view)).flatten(),
        detail: ui::detail_open(view).then(|| detail(model.focused())),
        wizard: wizard(view),
        ..ui::Page::default()
    });
    let toolbar = gui
        .then(|| {
            let label = format!("Scope: {}", scope_label(&scope));
            ui::toolbar(vec![ui::button(&label, next_scope(view))])
        })
        .flatten();
    ui::prune(ui::with_toolbar(toolbar, page))
}

pub(crate) fn command(name: &str, view: &ViewContext) -> Result<Value, Error> {
    let count = SECTIONS.len() + 1;
    let out = match name {
        "prev" => go(view, (section(view) + count - 1) % count),
        "next" => go(view, (section(view) + 1) % count),
        "edit" => ui::on_row(view, "setting", |r| {
            if ui::s(&r["kind"]) == "bool" {
                flip(r)
            } else {
                ui::on_one(view, "setting", |r| edit(view, r))
            }
        }),
        "about" => ui::ViewState::of(view).set(json!({ "detail": !ui::detail_open(view) })),
        "reset" => ui::on_row(
            view,
            "setting",
            |r| json!({ "action": "reset", "rows": [r["id"]] }),
        ),
        "scope" => next_scope(view),
        "close" => ui::dismiss(view, ui::detail_open(view)),
        _ => {
            return Err(Error::new("unknown_method", format!("no command `{name}`")));
        }
    };
    Ok(ui::prune(out))
}
