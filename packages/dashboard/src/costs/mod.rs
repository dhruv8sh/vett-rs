//! What agent calls cost, by project, action, day and model. The page only reads.

mod mobile;
mod model;
mod view;

use serde_json::{Map, Value, json};
use vett_sdk::egui;
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::ratatui::widgets::Widget;
use vett_sdk::tui::Cells;
use vett_sdk::{Host, Package};

const TAB: &str = "costs";
/// Shown for the moment the table takes to follow the focus.
const FOLLOWING: &str = "loading…";

pub struct Costs;

/// The effect that turns the table to the projects in focus.
fn follow(view: &ViewContext) -> Value {
    view::follow(view).map_or(Value::Null, |query| json!({ "query": query }))
}

impl Package for Costs {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([(TAB.to_owned(), model::tab())]),
            commands: view::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, _tab: &str) -> Result<Vec<Value>, Error> {
        model::source(host)
    }

    fn summary(&self, host: &Host, _tab: &str, rows: Vec<Value>) -> Result<Value, Error> {
        Ok(model::summary(host, &rows))
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        if vett_ui::on_phone(&view) {
            return Ok(mobile::render(&view));
        }
        Ok(view::render(&view))
    }

    fn component(
        &self,
        _host: &Host,
        id: &str,
        view: &ViewContext,
        ui: &mut egui::Ui,
    ) -> Result<Value, Error> {
        match id {
            view::DAYS => crate::gui::cost(ui, &view::days(view), vett_ui::on_phone(view)),
            view::FOLLOW => {
                ui.weak(FOLLOWING);
                return Ok(follow(view));
            }
            _ => return Err(crate::unknown_component(id)),
        }
        Ok(Value::Null)
    }

    fn cells(
        &self,
        _host: &Host,
        id: &str,
        view: &ViewContext,
        cells: &mut Cells<'_>,
    ) -> Result<Value, Error> {
        match id {
            view::DAYS => crate::tui::cost(cells, &view::days(view)),
            view::FOLLOW => {
                FOLLOWING.render(cells.area, cells.buf);
                return Ok(follow(view));
            }
            _ => return Err(crate::unknown_component(id)),
        }
        Ok(Value::Null)
    }

    fn command(
        &self,
        _host: &Host,
        command: &str,
        _args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        view::run_command(command, &view)
    }
}
