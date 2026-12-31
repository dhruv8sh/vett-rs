//! The table, the detail pane with what is still open, and the forms.

use serde_json::{Value, json};
use vett_sdk::protocol::{Surface, ViewContext};
use vett_ui::{
    Model, Page, TableOpts, ViewState, beside_detail, block, button, col, counts, detail_open,
    empty_text, field_spec, fill, form, kv, len, link, list, nothing, on_phone, page, pair, prune,
    s, table, text, title, toolbar,
};

use super::actions::{has_notes, target};
use super::commands::{ask_discard, ask_notes, edit, row_of, show_items};
use super::mobile;
use super::rows::count;
use crate::milestones::due_tone;

const RULES: [(&str, &str, &str); 2] = [
    ("ready", "Ready", "success"),
    ("overdue", "Overdue", "danger"),
];

fn items(n: u64) -> String {
    format!("{n} {}", if n == 1 { "item is" } else { "items are" })
}

/// What is still open in `r`, in a sentence; `None`: nothing.
fn still_open(r: &Value) -> Option<String> {
    let open = count(&r["open"]);
    (open > 0).then(|| format!("{} still open", items(open)))
}

/// What the detail pane says of the open items: the list, or why there is none.
fn open_list(view: &ViewContext, r: &Value) -> Value {
    let model = Model::of(view);
    let id = s(&r["id"]);
    let extras = model.extras();
    if count(&r["open"]) == 0 {
        return nothing(if count(&r["closed"]) == 0 {
            "the milestone is empty"
        } else {
            "nothing: ready to release"
        });
    }
    if s(&r["state"]) != "open" {
        let on_github = if on_phone(view) {
            "Open on GitHub shows them"
        } else {
            "o shows them on GitHub"
        };
        return nothing(format!("closed with these left open: {on_github}"));
    }
    if !extras["failed"][&id].is_null() {
        let why = s(&extras["failed"][&id]);
        return text(format!("could not read the items: {why}"), Some("danger"));
    }
    let Some(found) = extras["items"][&id].as_array() else {
        return nothing("loading…");
    };
    let shown = found.iter().map(|i| {
        let priority = s(&i["priority"]);
        let tone = match priority.as_str() {
            "P0" => Some("danger"),
            "P1" => Some("warning"),
            _ => None,
        };
        let mark = if priority.is_empty() { "  " } else { &priority };
        let pr = if s(&i["kind"]) == "pr" { "PR " } else { "" };
        let line = format!("{mark} {pr}#{} {}", s(&i["number"]), s(&i["title"]));
        json!({ "text": line, "tone": tone, "effect": { "open_url": s(&i["url"]) } })
    });
    list(shown.collect(), None)
}

pub(super) fn detail(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let Some(r) = model.focused() else {
        return block(Some("Release"), nothing("no milestone selected"), None);
    };
    let id = s(&r["id"]);
    let due_tone = due_tone(&r["due"], &r["state"], jiff::Timestamp::now());
    let due: String = s(&r["due"]).chars().take(10).collect();
    let notes = if has_notes(view, &id) {
        "kept here, not released yet"
    } else {
        ""
    };
    let (open, closed) = (count(&r["open"]), count(&r["closed"]));
    let facts = vec![
        pair("project", s(&r["project"]), None),
        pair("due", due, due_tone),
        pair(
            "done",
            format!("{closed} of {} ({}%)", open + closed, count(&r["progress"])),
            None,
        ),
        pair("notes", notes, Some("info")),
        pair("draft release", released(view, &id), Some("success")),
    ];
    let facts = kv(facts);
    let height = facts["pairs"].as_array().map_or(0, Vec::len);
    let left = match open {
        0 => text("still open", Some("muted")),
        _ => text(format!("{open} still open"), Some("warning")),
    };
    let mut children = vec![facts, left, open_list(view, r)];
    let mut sizes = vec![len(u16::try_from(height).unwrap_or(5)), len(1), fill(1)];
    if view.surface == Surface::Tui {
        children.push(text("n notes · e edit · i items", Some("muted")));
        sizes.push(len(1));
    }
    let heading = format!("{} · {}", s(&r["repo"]), s(&r["title"]));
    block(Some(&heading), col(children, sizes), None)
}

/// The draft release made here for row `id` (`""`: none). vett cannot list the others.
pub(super) fn released(view: &ViewContext, id: &str) -> String {
    s(&ViewState::of(view).get("released")[id])
}

/// `lines` of text over a form. A terminal gives each the rows it takes.
fn over(view: &ViewContext, lines: Vec<(String, &str)>, form: Value) -> Value {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a width in cells"
    )]
    let width = ((view.size.width * 0.8) as usize).saturating_sub(4).max(8);
    let (mut children, mut sizes) = (Vec::new(), Vec::new());
    for (line, tone) in lines {
        // Words do not fill every line.
        let rows = (line.chars().count() * 10 / 9).div_ceil(width);
        children.push(text(line, Some(tone)));
        sizes.push(len(u16::try_from(rows).unwrap_or(1)));
    }
    children.push(form);
    sizes.push(fill(1));
    col(children, sizes)
}

/// The open form, by `state.mode`: `KIND:ID`.
pub(super) fn wizard(view: &ViewContext) -> Option<Value> {
    let state = ViewState::of(view);
    let mode = state.mode()?;
    let (kind, id) = mode.split_once(':')?;
    let row = row_of(view, id);
    let draft = &state.get("drafts")[id];
    let of = if draft["for"].is_object() {
        draft["for"].clone()
    } else {
        target(row?)
    };
    let name = s(&of["milestone"]);
    let args = Some(json!({ "for": of }));
    let failed = (state.get("error")["mode"] == mode)
        .then(|| s(&state.get("error")["message"]))
        .map(|why| (why, "danger"));
    let open = row.and_then(still_open);
    Some(match kind {
        "notes" => {
            let capped = failed
                .as_ref()
                .is_some_and(|(why, _)| why.contains("daily cost cap"));
            let mut lines = vec![(
                format!(
                    "An agent reads what was closed and writes the notes. It costs money and can take a few minutes; {} leaves it working. You edit the notes before anything goes to GitHub.",
                    if on_phone(view) { "going back" } else { "esc" }
                ),
                "muted",
            )];
            lines.extend(open.map(|o| (format!("{o}: the notes leave them out."), "warning")));
            lines.extend(failed);
            if capped {
                let how = "Tick the box to draft these notes anyway.";
                lines.push((how.to_owned(), "warning"));
            }
            let over_cap = field_spec(
                "force_over_cap",
                "draft even over the daily cost cap",
                "check",
                json!({ "value": false }),
            );
            let form = form(mode, vec![over_cap], "Draft notes", "notes", args);
            block(
                Some(&format!("Draft the notes of {name}")),
                over(view, lines, form),
                None,
            )
        }
        "release" => {
            let mut lines = vec![(
                format!("Tag {name}. GitHub keeps it as a draft until you publish it there."),
                "muted",
            )];
            lines.extend(open.map(|o| (format!("{o}. You can still go on."), "warning")));
            let url = released(view, id);
            if !url.is_empty() {
                let again = format!("There is a draft release already: {url}. This adds another.");
                lines.push((again, "warning"));
            }
            lines.extend(failed);
            let fields = vec![
                field_spec(
                    "title",
                    "title",
                    "text",
                    json!({ "value": s(&draft["title"]), "required": true }),
                ),
                field_spec(
                    "body",
                    "notes (Markdown)",
                    "area",
                    json!({ "value": s(&draft["body"]), "required": true }),
                ),
            ];
            let form = form(mode, fields, "Create draft release", "release", args);
            block(
                Some(&format!("Release {name} of {}", s(&of["repo"]))),
                over(view, lines, form),
                Some("info"),
            )
        }
        "discard" => {
            let lines = vec![(
                "The notes and your edits to them are gone for good. Nothing changes on GitHub."
                    .to_owned(),
                "warning",
            )];
            let form = form(mode, Vec::new(), "Discard notes", "discard", args);
            block(
                Some(&format!("Discard the notes of {name}")),
                over(view, lines, form),
                Some("warning"),
            )
        }
        _ => return None,
    })
}

/// What the highlighted milestone can do (desktop and phone).
pub(super) fn buttons(view: &ViewContext) -> Vec<Value> {
    let Some(r) = Model::of(view).focused() else {
        return Vec::new();
    };
    let mut out = if has_notes(view, &s(&r["id"])) {
        vec![
            button("Edit release…", edit(view, r)),
            button("Discard notes…", ask_discard(view, r)),
        ]
    } else {
        vec![
            button("Draft notes…", ask_notes(view, r)),
            button("Write notes…", edit(view, r)),
        ]
    };
    out.push(button("Show items", show_items(r)));
    if !s(&r["url"]).is_empty() {
        out.push(link("Open on GitHub", s(&r["url"])));
    }
    out
}

/// The counts, and which repositories could not be read.
pub(super) fn header(model: Model<'_>) -> Value {
    let mut header = counts(model, &RULES);
    let missing = model.extras()["missing"].as_array().into_iter().flatten();
    if let Some(spans) = header["spans"].as_array_mut() {
        spans.extend(missing.map(
            |why| json!({ "text": format!("  could not read {}", s(why)), "tone": "danger" }),
        ));
    }
    header
}

pub(crate) fn render(view: &ViewContext) -> Value {
    if on_phone(view) {
        return mobile::render(view);
    }
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let detailed = detail_open(view);
    let rows = table(
        &empty_text(model, "no milestones: n on the Milestones page creates one"),
        TableOpts {
            align: gui.then_some("left"),
            columns: beside_detail(view, detailed, &["title", "open", "ready"]),
            // The colour of `due` and the column `ready` say it.
            show_tags: Some(false),
            tint: Some(false),
        },
    );
    prune(page(Page {
        header: Some(header(model)),
        main: block(Some(&title(model, model.query())), rows, None),
        detail: detailed.then(|| detail(view)),
        actions: if gui { toolbar(buttons(view)) } else { None },
        wizard: wizard(view),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    }))
}
