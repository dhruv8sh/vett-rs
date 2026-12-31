//! The Projects page on a phone: the numbers over the projects as cards, and what the side
//! panel shows elsewhere (activity, queue, cost) as pages next to them.

use serde_json::{Value, json};
use vett_sdk::protocol::{Surface, ViewContext};
use vett_ui::{
    self as ui, Model, Phone, TabPage, ViewState, block, button, col, fill, filter_menu, len,
    merge, s, sort_menu,
};

use crate::{gui, view};

/// The health is not a number and says the most, so it is first; what may be cut is last.
const LINES: [&[&str]; 2] = [&["health", "work"], &["spent", "last_activity"]];

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let project = model.focused();
    ui::prune(ui::phone(
        view,
        Phone {
            header: None,
            toolbar: tools(view),
            main: pages(view),
            detail: project.map(|r| {
                let title = format!("Project: {}", s(&r["project"]));
                block(
                    Some(&title),
                    merge(view::detail(model, r), json!({ "sizes": null })),
                    None,
                )
            }),
            actions: view::actions(view),
            wizard: wizard(view),
        },
    ))
}

/// The projects, then the pages of the side panel.
fn pages(view: &ViewContext) -> Value {
    let model = Model::of(view);
    if view::no_projects(model) {
        let how = "Tap **Add project** and give its path on the computer.";
        return ui::markdown(format!("{}{how}", view::WELCOME));
    }
    let mut pages = vec![TabPage::new("Projects", Value::Null)];
    pages.extend(view::side_pages(model));
    let shown = ViewState::of(view).int("page").unwrap_or(1);
    ui::paged(pages, shown, "page", |i| match i.checked_sub(1) {
        None => col(
            vec![
                ui::component(view::CARDS, &[]),
                ui::cards("no project matches the query", "project", &LINES),
            ],
            vec![len(gui::PHONE_CARDS), fill(1)],
        ),
        Some(i) => view::side_page(model, i, Surface::Mobile, lines),
    })
}

/// The items of a list as texts that wrap: a list cuts what is longer than its line. The
/// badge comes first.
fn lines(items: Vec<Value>) -> Value {
    let line = |item: Value| {
        let mut spans = Vec::new();
        if let Some(badge) = item["badge"].as_str() {
            let badge = ui::span(format!("{badge}  "), item["tone"].as_str());
            spans.push(merge(badge, json!({ "bold": true })));
            spans.push(ui::span(s(&item["text"]), None));
        } else {
            spans.push(ui::span(s(&item["text"]), item["tone"].as_str()));
        }
        ui::spans(spans)
    };
    col(items.into_iter().map(line).collect(), Vec::new())
}

fn tools(view: &ViewContext) -> Option<Value> {
    let add = button("Add project…", view::add_project_form(view));
    let refresh = button("Refresh", json!({ "refresh": true }));
    if view::no_projects(Model::of(view)) {
        return ui::toolbar(vec![add, refresh]);
    }
    let states = [
        ("Needs attention", "attention"),
        ("Busy", "busy"),
        ("Idle", "idle"),
    ];
    ui::toolbar(vec![
        refresh,
        filter_menu(
            view,
            "State",
            &["health"],
            &states.map(|(label, value)| (label.to_owned(), value.to_owned())),
        ),
        add,
        sort_menu(
            view,
            &[
                ("Last active", "last_activity-desc"),
                ("Most tasks", "tasks-desc"),
                ("Highest cost today", "cost_today-desc"),
            ],
        ),
    ])
}

fn wizard(view: &ViewContext) -> Option<Value> {
    match (ViewState::of(view).mode()?, Model::of(view).focused()) {
        ("add_project", _) => Some(block(Some("Add a project"), view::add_form(), None)),
        ("new_task", Some(r)) => {
            let form = view::task_form(json!({ "project": s(&r["project"]) }));
            let title = format!("New task in {}", s(&r["project"]));
            Some(block(Some(&title), form, None))
        }
        _ => None,
    }
}
