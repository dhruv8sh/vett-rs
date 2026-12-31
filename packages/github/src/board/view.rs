//! Both surfaces' views and keys: the columns, or a table of the same items.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Surface, ViewContext};
use vett_ui::{
    self as ui, Model, Page, TableOpts, ViewState, button, command, merge, notify, on_row, pair, s,
    text,
};

use super::TAB;
use super::mobile;
use super::shown::{self, Shown};
use crate::{issue_text, tasks};

/// The component with the columns.
pub(super) const COLUMNS: &str = "columns";

/// The wizard that chooses the board and view.
const SHOW: &str = "show";

/// A narrower terminal starts with the table.
const NARROW: f32 = 72.0;

pub(super) fn commands() -> Vec<Command> {
    let c = |name, key, short, help, on_item| command(TAB, name, key, short, help, on_item);
    vec![
        c(
            "inspect",
            "enter",
            "inspect",
            "open the item: description, comments and blockers; again closes it",
            true,
        ),
        c(
            "close",
            "esc",
            "close",
            "close the open form, the detail pane or an error",
            false,
        ),
        c(
            "column_prev",
            "left",
            "column left",
            "highlight an item in the column to the left",
            true,
        ),
        c(
            "column_next",
            "right",
            "column right",
            "highlight an item in the column to the right",
            true,
        ),
        c(
            "move_back",
            "<",
            "move back",
            "move the item to the previous status",
            true,
        ),
        c(
            "move_on",
            ">",
            "move on",
            "move the item to the next status",
            true,
        ),
        c("open", "o", "open", "open the item in the browser", true),
        c("copy_url", "y", "copy url", "copy the item's URL", true),
        c("view", "v", "view", "choose the board and view", false),
        c(
            "layout",
            "T",
            "table",
            "switch between columns and a table",
            false,
        ),
        tasks::key(TAB),
    ]
}

/// Whether the page is a table: as chosen, else on a narrow terminal.
pub(super) fn as_table(view: &ViewContext) -> bool {
    ViewState::of(view)
        .bool("table")
        .unwrap_or(view.surface == Surface::Tui && view.size.width < NARROW)
}

/// Closed until asked for: the columns want the width.
pub(super) fn detail_shown(view: &ViewContext) -> bool {
    ViewState::of(view).bool("detail").unwrap_or(false)
}

/// The setting that gives `repo` a board.
fn setting(repo: &str) -> String {
    format!("projects: {{\"{repo}\": (board: \"Title\")}} in config.ron")
}

// ---------------------------------------------------------------- moving

/// Moves `row` to `status`, or says why it cannot go there. The card shows there at once,
/// marked, until GitHub has answered.
pub(super) fn move_to(view: &ViewContext, row: &Value, status: &str) -> Value {
    let state = ViewState::of(view);
    let number = s(&row["number"]);
    if shown::moving(&state, row).is_some() {
        return notify(format!("#{number} is still on its way"));
    }
    if s(&row["status"]) == status {
        return Value::Null;
    }
    // The Status is set on the board configured for the item's repository, whatever this is.
    let repo = s(&row["repo"]);
    let set = s(&Model::of(view).extras()["configured"][&repo]);
    if set.is_empty() {
        return notify(format!("to move #{number}, set {}", setting(&repo)));
    }
    if set != s(&row["board"]) {
        return notify(format!(
            "#{number} cannot move here: the board set for {repo} is {set}"
        ));
    }
    let id = s(&row["id"]);
    let on_way = match state.get("moving") {
        Value::Object(_) => state.get("moving").clone(),
        _ => json!({}),
    };
    json!({
        "state": state.with(json!({ "moving": merge(on_way, json!({ &id: status })) }), &["failed"]),
        "action": "move",
        "rows": [id],
        "args": { "status": status },
    })
}

/// The status before or after that of `row`.
pub(super) fn neighbour(view: &ViewContext, row: &Value, on: bool) -> Option<String> {
    let statuses = shown::statuses(shown::board(view)?);
    let now = s(&row["status"]);
    let to = match statuses.iter().position(|x| *x == now) {
        Some(at) if on => at + 1,
        Some(at) => at.checked_sub(1)?,
        // From "no status" the first is next, and there is none before.
        None if on => 0,
        None => return None,
    };
    statuses.get(to).cloned()
}

fn step(view: &ViewContext, on: bool) -> Value {
    on_row(view, "item", |r| match neighbour(view, r, on) {
        Some(status) => move_to(view, r, &status),
        None => notify(format!(
            "#{} is in the {} status",
            s(&r["number"]),
            if on { "last" } else { "first" }
        )),
    })
}

// ---------------------------------------------------------------- effects

/// `query` with its `board:` terms replaced by one for `board`.
fn on_board(query: &str, board: &str) -> String {
    let (mut kept, mut word, mut quoted) = (Vec::new(), String::new(), false);
    for c in query.chars().chain([' ']) {
        quoted ^= c == '"';
        if quoted || !c.is_whitespace() {
            word.push(c);
        } else if !word.is_empty() {
            kept.push(std::mem::take(&mut word));
        }
    }
    // A quote that was never closed.
    if !word.trim().is_empty() {
        kept.push(format!("{}\"", word.trim_end()));
    }
    kept.retain(|w| !w.to_ascii_lowercase().starts_with("board:"));
    kept.push(format!("board:\"{board}\""));
    kept.join(" ")
}

pub(super) fn action_result(view: &ViewContext, result: &Value) -> Value {
    let state = ViewState::of(view);
    let value = &result["value"];
    if result["dry_run"] == true || value["dry_run"] == true {
        return json!({});
    }
    match (result["action"].as_str(), result["ok"] == true) {
        (Some("move"), true) => {
            let mut moving = state.get("moving").clone();
            if let (Some(all), Some(id)) = (moving.as_object_mut(), value["id"].as_str()) {
                all.remove(id);
                if all.is_empty() {
                    moving = Value::Null;
                }
            }
            merge(
                notify(format!(
                    "#{} is in {}",
                    s(&value["number"]),
                    s(&value["status"])
                )),
                state.set(json!({ "moving": moving })),
            )
        }
        // It does not say which, so all go back to where GitHub last had them.
        (Some("move"), false) => json!({
            "state": state.with(json!({ "failed": s(&result["error"]) }), &["moving"]),
        }),
        (Some("show"), true) => {
            let board = s(&value["board"]);
            let state = json!({ "state": state.with(json!({ "board": board }), &["mode"]) });
            if value["of"].as_u64() < Some(2) {
                return state;
            }
            let query = on_board(Model::of(view).query(), &board);
            merge(state, json!({ "query": query }))
        }
        _ => json!({}),
    }
}

/// Whether there is a failure, or a move that is not answered, to put away.
pub(super) fn stuck(view: &ViewContext) -> bool {
    let state = ViewState::of(view);
    ["failed", "moving"].iter().any(|k| match state.get(k) {
        Value::Object(m) => !m.is_empty(),
        other => !other.is_null(),
    })
}

pub(super) fn close(view: &ViewContext) -> Value {
    let state = ViewState::of(view);
    if state.mode().is_none() && stuck(view) {
        return json!({ "state": state.with(json!({}), &["failed", "moving"]) });
    }
    ui::dismiss(view, detail_shown(view))
}

pub(super) fn choose(view: &ViewContext) -> Value {
    let about = Model::of(view).extras();
    match shown::choices(about).len() {
        0 => notify("no view to choose: vett reads the table views of a board"),
        1 => notify("this board has one table view, and it is shown"),
        _ => ui::open(view, SHOW, json!({ "show": now(view) })),
    }
}

/// The view shown, as the form names it.
fn now(view: &ViewContext) -> Option<String> {
    let board = shown::board(view)?;
    shown::choices(Model::of(view).extras())
        .into_iter()
        .find(|c| board["key"] == c.key.as_str() && board["view"] == c.view)
        .map(|c| c.label)
}

/// A click on the card of item `id`: highlights it and opens it, or closes it when it is the
/// highlighted one and open. As a click on a table's row does.
pub(super) fn clicked(view: &ViewContext, id: &str) -> Value {
    let on = Model::of(view).focused().is_some_and(|r| s(&r["id"]) == id);
    let then = if on && issue_text::shown(view, detail_shown(view)) {
        ViewState::of(view).set(json!({ "detail": false }))
    } else {
        json!({ "action": issue_text::ACTION, "rows": [id] })
    };
    ui::merge(ui::highlight(id), then)
}

/// The table in place of the columns, or the columns again.
pub(super) fn other_layout(view: &ViewContext) -> Value {
    ViewState::of(view).set(json!({ "table": !as_table(view) }))
}

pub(super) fn run_command(name: &str, view: &ViewContext) -> Option<Value> {
    let beside = |right: bool| {
        if as_table(view) {
            return ui::pass();
        }
        if ui::on_phone(view) {
            return mobile::beside(view, right);
        }
        let shown = Shown::of(view);
        let to = shown.as_ref().and_then(|b| b.beside(right));
        to.map_or(json!({}), ui::highlight)
    };
    Some(ui::prune(match name {
        "close" => close(view),
        "column_prev" => beside(false),
        "column_next" => beside(true),
        "move_back" => step(view, false),
        "move_on" => step(view, true),
        "open" => on_row(view, "item", |r| ui::open_url(&s(&r["url"]))),
        "copy_url" => on_row(view, "item", |r| ui::copy(&s(&r["url"]))),
        "task" => on_row(view, "item", tasks::show),
        "view" => choose(view),
        "layout" => other_layout(view),
        _ => return None,
    }))
}

// ---------------------------------------------------------------- drawing

/// What an empty table says.
pub(super) fn nothing_there(view: &ViewContext) -> String {
    let about = Model::of(view).extras();
    let Some(board) = shown::board(view) else {
        let repos = about["repos"].as_array().map_or(0, Vec::len);
        return if repos == 0 {
            "no GitHub repository yet: add a project with one on the Project List tab".into()
        } else {
            "no board yet: the line above says how to set one".into()
        };
    };
    let label = s(&board["label"]);
    match shown::view_of(board) {
        Some(v) => {
            let key = if ui::on_phone(view) {
                "Choose view"
            } else {
                "v"
            };
            format!("no issues in the view {v} of {label}: {key} shows another view")
        }
        None => format!("{label} has no table view, the only kind vett reads: add one on GitHub"),
    }
}

/// The line above the items: what is wrong, else what to know.
pub(super) fn header(view: &ViewContext) -> Value {
    let (model, state) = (Model::of(view), ViewState::of(view));
    let about = model.extras();
    if model.failed() {
        let why = s(&model.0["error"]["message"]);
        return text(format!("could not refresh: {why}"), Some("danger"));
    }
    if let Some(why) = state.str("failed") {
        return text(why, Some("danger"));
    }
    let moving = model.rows().iter().find_map(|r| {
        let to = shown::moving(&state, r)?;
        Some(format!("moving #{} to {to}…", s(&r["number"])))
    });
    if let Some(moving) = moving {
        return text(moving, Some("info"));
    }
    if let Some([first, rest @ ..]) = about["problems"].as_array().map(Vec::as_slice) {
        let more = match rest.len() {
            0 => String::new(),
            n => format!(" (and {n} more)"),
        };
        return text(format!("{}{more}", s(first)), Some("warning"));
    }
    if model.loading() {
        return text("loading…", Some("muted"));
    }
    let unset = |repo: &String| about["configured"][repo].is_null();
    if let Some(repo) = model.focused().map(|r| s(&r["repo"])).filter(unset) {
        let how = format!("to move items, set {}", setting(&repo));
        return text(how, Some("muted"));
    }
    let mut repos = about["repos"].as_array().into_iter().flatten().map(s);
    match repos.find(unset) {
        Some(repo) if shown::boards(about).is_empty() => {
            text(format!("set {}", setting(&repo)), Some("warning"))
        }
        _ => text("", None),
    }
}

pub(super) fn detail(view: &ViewContext) -> Value {
    let Some(r) = Model::of(view).focused() else {
        return ui::block(Some("Item"), ui::nothing("no item selected"), None);
    };
    let to = shown::moving(&ViewState::of(view), r);
    let status = match (to, s(&r["status"])) {
        (Some(to), now) => format!("{now} → {to}…"),
        (None, now) if now.is_empty() => shown::NO_STATUS.to_owned(),
        (None, now) => now,
    };
    let parent = s(&r["parent"]);
    let parent = if parent.is_empty() {
        parent
    } else {
        format!("#{parent}")
    };
    let facts = vec![
        pair("title", s(&r["title"]), None),
        pair("status", status, None),
        pair("priority", s(&r["priority"]), None),
        pair("state", s(&r["state"]), None),
        pair("who", s(&r["who"]), None),
        pair("milestone", s(&r["milestone"]), None),
        pair("labels", s(&r["labels"]), None),
        pair("blocked by", s(&r["blocked_by"]), Some("warning")),
        pair("parent", parent, None),
        pair("pull requests", s(&r["prs"]), None),
        pair("task", s(&r["task"]), None),
        pair("board", s(&r["board"]), None),
        pair("project", s(&r["project"]), None),
        pair("url", s(&r["url"]), Some("muted")),
    ];
    let title = format!("{}#{}", s(&r["repo"]), s(&r["number"]));
    issue_text::pane(view, r, &title, facts)
}

/// What the highlighted item can do (desktop).
fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let url = s(&r["url"]);
    let mut items = Vec::new();
    for (on, says) in [(false, "Move back to"), (true, "Move to")] {
        if let Some(status) = neighbour(view, r, on) {
            items.push(button(
                &format!("{says} {status}"),
                move_to(view, r, &status),
            ));
        }
    }
    let details = if issue_text::shown(view, detail_shown(view)) {
        let hide = ViewState::of(view).set(json!({ "detail": false }));
        button("Hide details", hide)
    } else {
        let load = json!({ "action": issue_text::ACTION, "rows": [r["id"]] });
        button("Details", load)
    };
    items.extend(tasks::go(r));
    items.extend([
        button("Open on GitHub", ui::open_url(&url)),
        button("Copy URL", ui::copy(&url)),
        details,
    ]);
    ui::toolbar(items)
}

/// The form that chooses the board and view.
pub(super) fn wizard(view: &ViewContext) -> Option<Value> {
    if ViewState::of(view).mode() != Some(SHOW) {
        return None;
    }
    let labels: Vec<String> = shown::choices(Model::of(view).extras())
        .into_iter()
        .map(|c| c.label)
        .collect();
    let field = ui::field_spec(
        "show",
        "view",
        "select",
        json!({ "options": labels, "value": now(view), "required": true }),
    );
    let form = ui::form(SHOW, vec![field], "Show", SHOW, None);
    Some(ui::block(Some("Show a view"), form, Some("info")))
}

/// The board and its view.
pub(super) fn board_name(view: &ViewContext) -> String {
    let shown = shown::board(view).map(|b| match shown::view_of(b) {
        Some(v) => format!("{} · {v}", s(&b["label"])),
        None => s(&b["label"]),
    });
    shown.unwrap_or_default()
}

pub(super) fn render(view: &ViewContext) -> Value {
    if ui::on_phone(view) {
        return mobile::render(view);
    }
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let table = as_table(view);
    // Only a table says that it loads, or why it is empty.
    let columns = !table && !model.rows().is_empty() && Shown::of(view).is_some();
    let detail = detail_shown(view).then(|| detail(view));
    let items = if columns {
        ui::component(COLUMNS, &[])
    } else {
        ui::table(
            &ui::empty_text(model, &nothing_there(view)),
            TableOpts {
                align: gui.then_some("left"),
                columns: ui::beside_detail(view, detail.is_some(), &["number", "title"])
                    .or_else(|| narrow(view)),
                ..TableOpts::default()
            },
        )
    };
    let title = ui::title(model, &board_name(view));
    let page = ui::page(Page {
        header: Some(header(view)),
        main: ui::block(Some(&title), items, None),
        detail,
        actions: gui.then(|| actions(view)).flatten(),
        wizard: wizard(view),
        // Text wants more room than facts.
        ratio: issue_text::shown(view, detail_shown(view)).then_some(0.5),
        wizard_size: Some(50),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    });
    let top = gui
        .then(|| {
            let layout = if table { "Columns" } else { "Table" };
            ui::toolbar(vec![
                button("Choose view…", choose(view)),
                button(layout, other_layout(view)),
            ])
        })
        .flatten();
    ui::prune(ui::with_toolbar(top, page))
}

/// The table's columns that fit a narrow terminal.
fn narrow(view: &ViewContext) -> Option<Vec<String>> {
    (view.surface == Surface::Tui && view.size.width < NARROW)
        .then(|| ["status", "number", "title"].map(str::to_owned).to_vec())
}

#[cfg(test)]
mod tests {
    use super::on_board;

    #[test]
    fn a_board_replaces_the_one_in_the_query_and_keeps_the_rest() {
        assert_eq!(on_board("", "A b"), r#"board:"A b""#);
        assert_eq!(
            on_board(r#"fix "two words" board:"Old one" is:open"#, "New"),
            r#"fix "two words" is:open board:"New""#
        );
        assert_eq!(on_board("board:x \"open", "New"), r#""open" board:"New""#);
    }
}
