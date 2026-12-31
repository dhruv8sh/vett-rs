//! The page on a phone.

use serde_json::{Value, json};
use vett_sdk::protocol::{Surface, ViewContext};
use vett_ui::{Model, Phone, ViewState, button, copy, phone, prune, s, text, toolbar};

use super::view::{
    about, actions, failing_filter, foot, header, jobs, loaded, no_runs, only_failing,
};
use crate::prs::mobile as shared;

fn detail(view: &ViewContext, r: &Value) -> Value {
    let l = loaded(&ViewState::of(view), r);
    let mut rest = vec![about(r)];
    rest.push(match &l {
        Some(l) => jobs(l, view),
        None => text("its jobs are not loaded yet", Some("muted")),
    });
    rest.extend(foot(r, l.as_ref(), Surface::Mobile).map(|f| text(f, Some("muted"))));
    let name = format!("{} · {}", s(&r["workflow"]), s(&r["repo"]));
    shared::about(&name, &s(&r["title"]), rest)
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let mut tools = vec![failing_filter(model)];
    if !model.selected().is_empty() {
        let label = shared::counted("Re-run failed jobs…", model);
        tools.insert(0, button(&label, json!({ "action": "rerun" })));
    }
    let empty = if only_failing(model.query()) && model.total() > 0 {
        "no failing runs: untick Failing for all runs".to_owned()
    } else {
        no_runs(model)
    };
    let r = model.focused();
    let lines: [&[&str]; 2] = [
        &["result", "project", "workflow"],
        &["started", "took", "branch"],
    ];
    prune(phone(
        view,
        Phone {
            header: Some(header(model)),
            toolbar: toolbar(tools),
            main: shared::plain_cards(&empty, "title", &lines),
            detail: r.map(|r| detail(view, r)),
            actions: r.and_then(|r| {
                let mut items = actions(view, r);
                items.push(button("Copy URL", copy(&s(&r["url"]))));
                toolbar(items)
            }),
            ..Phone::default()
        },
    ))
}
