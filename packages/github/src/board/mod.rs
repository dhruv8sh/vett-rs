//! GitHub Projects boards: the issues of a view of each, in a column for every status.

mod gui;
mod load;
mod mobile;
mod shown;
mod tui;
mod view;

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::tui::Cells;
use vett_sdk::{Host, Package, egui};
use vett_ui::{column, declared_action, field, on_phone, s};

use crate::issue_text;
use shown::Shown;

const TAB: &str = "board";

/// What outlives a request. Losing it (the package restarts) costs a choice of views.
#[derive(Default)]
struct Kept {
    /// The view shown of each board that is not on its first.
    views: HashMap<String, u64>,
    /// What the last `source` found besides the rows, for the `summary` that follows it.
    about: Option<Value>,
}

#[derive(Default)]
pub struct Board(Mutex<Kept>);

impl Board {
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The rows; what the boards are is kept.
    fn load(&self, host: &Host) -> Result<Vec<Value>, Error> {
        let views = self.kept().views.clone();
        let (rows, about) = load::load(host, &views)?;
        self.kept().about = Some(about);
        Ok(rows)
    }

    /// What the last load found, or that of one made now.
    fn about(&self, host: &Host) -> Result<Value, Error> {
        if let Some(about) = &self.kept().about {
            return Ok(about.clone());
        }
        self.load(host)?;
        Ok(self.kept().about.clone().unwrap_or_default())
    }

    /// Shows another view, `args.show` as the form offers it.
    fn show(&self, host: &Host, args: &Value, dry_run: bool) -> Result<Value, Error> {
        let wanted = s(&args["show"]);
        let about = self.about(host)?;
        let choice = shown::choices(&about)
            .into_iter()
            .find(|c| c.label == wanted)
            .ok_or_else(|| Error::new("bad_request", format!("no view `{wanted}`")))?;
        if !dry_run {
            let mut kept = self.kept();
            kept.views.insert(choice.key, choice.view);
        }
        Ok(json!({ "board": choice.board, "of": shown::boards(&about).len() }))
    }
}

/// Sets the Status of `row` to `args.status`.
fn move_item(host: &Host, row: &Value, args: &Value) -> Result<Value, Error> {
    let (number, status) = (s(&row["number"]), s(&args["status"]));
    host.primitive(
        "forge.set_status",
        json!({
            "repo": s(&row["repo"]),
            "number": vett_ui::v(&row["number"]),
            "kind": "issue",
            "status": status,
        }),
    )
    .map_err(|e| {
        let why = format!("#{number} was not moved to {status}: {}", e.message);
        Error::new(e.code, why)
    })?;
    Ok(json!({ "id": row["id"], "number": number, "status": status }))
}

fn tab() -> Value {
    let plain = |key| field(key, "text", json!({}));
    let text = |key| field(key, "text", json!({ "text": true }));
    let number = |key| field(key, "number", json!({}));
    json!({
        "title": "Board",
        "icon": "board",
        "position": 36,
        "key": "id",
        "surfaces": vett_ui::EVERYWHERE,
        "fields": [
            text("project"),
            plain("repo"),
            plain("board"),
            number("number"),
            field("ref", "text", json!({ "sortable": false })),
            text("title"),
            text("status"),
            field("state", "enum", json!({ "values": ["open", "closed"], "is": true })),
            plain("priority"),
            field("who", "text", json!({ "text": true, "aliases": ["by"] })),
            text("milestone"),
            field("labels", "tags", json!({ "aliases": ["label"] })),
            field("prs", "tags", json!({})),
            crate::tasks::declared(),
            number("parent"),
            field("blocked_by", "tags", json!({})),
            field("url", "text", json!({ "sortable": false })),
        ],
        "columns": [
            column("status", "status", Some(14)),
            column("number", "#", Some(6)),
            column("title", "title", None),
            column("priority", "priority", Some(8)),
            column("who", "who", Some(14)),
            column("labels", "labels", None),
            column("project", "project", Some(12)),
        ],
        "actions": {
            "details": declared_action("Show description", "enter", "one", false),
            "move": declared_action("Move item", ">", "one", false),
            "show": declared_action("Show view", "v", "any", false),
        },
        "refresh_on": ["forge.*", "issue.*", "pr.merged", "task.created", "task.deleted"],
        "refresh_every": "2m",
    })
}

impl Package for Board {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([(TAB.to_owned(), tab())]),
            commands: view::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, _tab: &str) -> Result<Vec<Value>, Error> {
        self.load(host)
    }

    fn summary(&self, host: &Host, _tab: &str, _rows: Vec<Value>) -> Result<Value, Error> {
        self.about(host)
    }

    fn action(
        &self,
        host: &Host,
        _tab: &str,
        action: &str,
        rows: Vec<Value>,
        args: Value,
        dry_run: bool,
    ) -> Result<Value, Error> {
        match (action, rows.first()) {
            ("show", _) => self.show(host, &args, dry_run),
            ("move", Some(row)) => move_item(host, row, &args),
            (issue_text::ACTION, Some(row)) => issue_text::load(host, row),
            (issue_text::ACTION, None) => Err(Error::new("bad_request", "no issue to show")),
            ("move", None) => Err(Error::new("bad_request", "no item to move")),
            _ => Err(unknown(format!("no action `{action}`"))),
        }
    }

    fn action_result(
        &self,
        _host: &Host,
        view: ViewContext,
        result: Value,
    ) -> Result<Value, Error> {
        Ok(issue_text::action_result(&view, &result)
            .unwrap_or_else(|| view::action_result(&view, &result)))
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        Ok(view::render(&view))
    }

    fn command(
        &self,
        host: &Host,
        command: &str,
        _args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        if command == "inspect" && on_phone(&view) {
            return Ok(mobile::inspect(&view));
        }
        if command == "inspect" {
            return issue_text::inspect(host, &view, view::detail_shown(&view));
        }
        view::run_command(command, &view)
            .ok_or_else(|| unknown(format!("no command `{command}` on `{}`", view.tab)))
    }

    fn component(
        &self,
        _host: &Host,
        id: &str,
        view: &ViewContext,
        ui: &mut egui::Ui,
    ) -> Result<Value, Error> {
        known(id)?;
        Ok(Shown::of(view).map_or(Value::Null, |b| gui::draw(ui, view, &b)))
    }

    fn cells(
        &self,
        _host: &Host,
        id: &str,
        view: &ViewContext,
        cells: &mut Cells<'_>,
    ) -> Result<Value, Error> {
        known(id)?;
        Ok(Shown::of(view).map_or(Value::Null, |b| tui::draw(cells, view, &b)))
    }
}

fn known(id: &str) -> Result<(), Error> {
    if id == view::COLUMNS {
        Ok(())
    } else {
        Err(unknown(format!("no component `{id}`")))
    }
}

fn unknown(message: String) -> Error {
    Error::new("unknown_method", message)
}
