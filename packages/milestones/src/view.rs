//! Both tabs' widget trees on both surfaces.

use serde_json::{Value, json};
use vett_sdk::protocol::{Surface, ViewContext};
use vett_ui::{
    Model, Page, TableOpts, ViewState, block, button, card, col, counts, detail_open, draft_wizard,
    empty, field_spec, fill, form, grid, kv, len, link, markdown, nothing, num, open, open_tab,
    page, pair, progress_bar, prune, s, table, text, title, toolbar, with_toolbar,
};

use crate::commands::{edit_values, task_values};
use crate::{ITEMS, MILESTONES};

const MILESTONE_RULES: [(&str, &str, &str); 3] = [
    ("overdue", "Overdue", "danger"),
    ("high_open", "P0/P1 open", "warning"),
    ("done", "Ready to close", "success"),
];

const ITEM_RULES: [(&str, &str, &str); 2] = [
    ("blocked", "Blocked", "warning"),
    ("no_pr", "No PR", "muted"),
];

/// Cells of the terminal's progress bar, fitting a quarter of the detail pane.
const BAR: usize = 7;

/// The wizard showing a drafted issue.
pub(crate) const CONFIRM: &str = "issue_confirm";

/// `YYYY-MM-DD` of an RFC 3339 cell.
pub(crate) fn day(cell: &Value) -> String {
    s(cell).chars().take(10).collect()
}

/// Whether the detail pane is open: the milestones' starts open everywhere, the items'
/// only on the desktop.
pub(crate) fn detail_shown(view: &ViewContext) -> bool {
    if view.tab == MILESTONES {
        ViewState::of(view).bool("detail").unwrap_or(true)
    } else {
        detail_open(view)
    }
}

/// The other open milestones of `r`'s repository.
pub(crate) fn others(model: Model<'_>, r: &Value) -> Vec<String> {
    model
        .rows()
        .iter()
        .filter(|o| o["id"] != r["id"] && s(&o["repo"]) == s(&r["repo"]))
        .filter(|o| s(&o["state"]) == "open")
        .map(|o| s(&o["title"]))
        .collect()
}

/// The repositories of the rows, the highlighted row's first, then the other registered
/// ones.
fn repos(model: Model<'_>) -> Vec<String> {
    let mut out = Vec::new();
    let registered = model.extras()["repos"].as_array().into_iter().flatten();
    let rows = model.focused().into_iter().chain(model.rows());
    for repo in rows.map(|r| &r["repo"]).chain(registered) {
        let repo = s(repo);
        if !repo.is_empty() && !out.contains(&repo) {
            out.push(repo);
        }
    }
    out
}

fn state_tone(state: &str) -> Option<&'static str> {
    match state {
        "open" => Some("success"),
        "merged" => Some("info"),
        "closed" => Some("muted"),
        _ => None,
    }
}

/// `value`, or nothing (which a `kv` drops) when the cell is empty.
fn prefixed(prefix: &str, cell: &Value) -> String {
    if empty(cell) {
        String::new()
    } else {
        format!("{prefix}{}", s(cell))
    }
}

fn milestone_detail(r: Option<&Value>, surface: Surface) -> Value {
    let Some(r) = r else {
        return block(Some("Milestone"), nothing("no milestone selected"), None);
    };
    let open_count = num(&r["open"]).unwrap_or(0.0);
    let percent = num(&r["progress"]).unwrap_or(0.0);
    let fraction = (percent / 100.0).clamp(0.0, 1.0);
    let due = day(&r["due"]);
    let overdue = r["tag"]["rule"] == "overdue";
    let due_text = if due.is_empty() {
        "no due date".to_owned()
    } else {
        due
    };
    let count = |cell: &Value| {
        Some(s(cell))
            .filter(|c| !c.is_empty())
            .unwrap_or("0".into())
    };
    let bar = match surface {
        // The terminal's `progress` widget paints its background.
        Surface::Tui => progress_bar(fraction, BAR, None),
        Surface::Gui => json!({ "type": "progress", "value": fraction, "label": "" }),
    };
    let cards = grid(
        vec![
            card(
                "open",
                json!({ "value": count(&r["open"]), "tone": (open_count > 0.0).then_some("info") }),
            ),
            card(
                "closed",
                json!({ "value": count(&r["closed"]), "tone": "success" }),
            ),
            card(
                "overdue",
                json!({
                    "value": if overdue { "yes" } else { "no" },
                    "subtitle": due_text,
                    "tone": overdue.then_some("danger"),
                }),
            ),
            card(
                "progress",
                json!({ "value": format!("{percent:.0}%"), "child": bar }),
            ),
        ],
        4,
        Some(1),
        None,
    );
    let state = s(&r["state"]);
    let high = num(&r["high"]).unwrap_or(0.0);
    let mut children = vec![
        cards,
        kv(vec![
            pair("repo", s(&r["repo"]), None),
            pair("project", s(&r["project"]), None),
            pair("title", s(&r["title"]), None),
            pair("state", state.clone(), state_tone(&state)),
            pair("due", due_text, overdue.then_some("danger")),
            pair("p0/p1", s(&r["high"]), (high > 0.0).then_some("warning")),
            pair("url", s(&r["url"]), None),
        ]),
    ];
    let mut sizes = vec![len(5), fill(1)];
    if !empty(&r["description"]) {
        children.push(block(
            Some("description"),
            markdown(s(&r["description"])),
            None,
        ));
        sizes.push(len(6));
    }
    if surface == Surface::Tui {
        children.push(text(
            "enter items · e edit · R roll · x close · I new issue · o open",
            Some("muted"),
        ));
        sizes.push(len(1));
    }
    let heading = format!("{} · {}", s(&r["repo"]), s(&r["title"]));
    block(Some(&heading), col(children, sizes), None)
}

fn select(key: &str, label: &str, options: &[String], extra: Value) -> Value {
    field_spec(
        key,
        label,
        "select",
        vett_ui::merge(json!({ "options": options }), extra),
    )
}

fn input(key: &str, label: &str, extra: Value) -> Value {
    field_spec(key, label, "text", extra)
}

fn check(key: &str, label: &str, value: bool) -> Value {
    field_spec(key, label, "check", json!({ "value": value }))
}

/// A wizard titled `heading` whose submit runs the action `id`.
fn wizard(heading: &str, id: &str, fields: Vec<Value>, label: &str, tone: Option<&str>) -> Value {
    block(Some(heading), form(id, fields, label, id, None), tone)
}

fn milestone_wizard(model: Model<'_>, mode: &str) -> Option<Value> {
    if mode == "new" {
        let bumps = ["patch", "minor", "major"].map(str::to_owned);
        return Some(wizard(
            "New milestone",
            "new",
            vec![
                select(
                    "repo",
                    "repo",
                    &repos(model),
                    // A select submits only a value it was given.
                    json!({ "value": repos(model).first(), "required": true }),
                ),
                input("title", "title (empty: the next version)", json!({})),
                select(
                    "bump",
                    "next version bump",
                    &bumps,
                    json!({ "value": "minor" }),
                ),
                input("due_on", "due (YYYY-MM-DD)", json!({})),
                input("description", "description", json!({})),
            ],
            "Create (asks first)",
            None,
        ));
    }
    let r = model.focused()?;
    let name = s(&r["title"]);
    Some(match mode {
        "edit" => wizard(
            &format!("Edit {name} in {}", s(&r["repo"])),
            "edit",
            vec![
                input("title", "title", json!({ "value": name })),
                input(
                    "due_on",
                    "due (YYYY-MM-DD)",
                    json!({ "value": day(&r["due"]) }),
                ),
                check("clear_due", "clear the due date", false),
                input(
                    "description",
                    "description",
                    json!({ "value": s(&r["description"]) }),
                ),
            ],
            "Save",
            None,
        ),
        "roll" => wizard(
            &format!("Roll the open items of {name} into"),
            "roll",
            vec![select(
                "to",
                "milestone",
                &others(model, r),
                json!({ "required": true }),
            )],
            "Move",
            None,
        ),
        "close" => {
            let mut options = vec![String::new()];
            options.extend(others(model, r));
            wizard(
                &format!("Close {name}: {} open", s(&r["open"])),
                "close",
                vec![
                    select(
                        "roll_to",
                        "roll open items into (empty: leave them)",
                        &options,
                        json!({ "value": "" }),
                    ),
                    check("force", "close with open items", false),
                ],
                "Close (asks first)",
                Some("warning"),
            )
        }
        "issue" => wizard(
            &format!("New issue in {name} (the agent drafts it)"),
            "issue",
            vec![
                input(
                    "description",
                    "what is it about",
                    json!({ "required": true }),
                ),
                input("title", "title (empty: drafted)", json!({})),
                input("labels", "labels", json!({})),
            ],
            "Draft it, or open with a title (asks first)",
            None,
        ),
        _ => return None,
    })
}

fn glyph(state: &str) -> &'static str {
    match state {
        "merged" => "◆",
        "closed" => "✕",
        _ => "●",
    }
}

fn item_detail(r: Option<&Value>, surface: Surface) -> Value {
    let Some(r) = r else {
        return block(Some("Item"), nothing("no item selected"), None);
    };
    let kind = if s(&r["kind"]) == "pr" { "PR" } else { "Issue" };
    let state = s(&r["state"]);
    let mut children = vec![kv(vec![
        pair("title", s(&r["title"]), None),
        pair(
            "state",
            format!("{} {state}", glyph(&state)),
            state_tone(&state),
        ),
        pair("author", prefixed("@", &r["author"]), None),
        pair("milestone", s(&r["milestone"]), None),
        pair("labels", s(&r["labels"]), None),
        pair("board", s(&r["status"]), None),
        pair("parent", prefixed("#", &r["parent"]), None),
        pair("blocked by", s(&r["blocked_by"]), Some("warning")),
        pair("PRs", s(&r["prs"]), None),
        pair("URL", s(&r["url"]), None),
    ])];
    let mut sizes = vec![fill(1)];
    if surface == Surface::Tui {
        children.push(text(
            "l task · m milestone · L labels · P parent · B blocker · o open",
            Some("muted"),
        ));
        sizes.push(len(1));
    }
    let heading = format!("{kind} {}#{}", s(&r["repo"]), s(&r["number"]));
    block(Some(&heading), col(children, sizes), None)
}

fn item_wizard(model: Model<'_>, mode: &str) -> Option<Value> {
    let r = model.focused()?;
    let what = format!("{}#{}", s(&r["repo"]), s(&r["number"]));
    Some(match mode {
        "milestone" => wizard(
            &format!("Milestone of {what}"),
            "milestone",
            vec![input(
                "milestone",
                "milestone (empty: none)",
                json!({ "value": s(&r["milestone"]) }),
            )],
            "Set (asks first)",
            None,
        ),
        "labels" => wizard(
            &format!("Labels of {what}: {}", s(&r["labels"])),
            "labels",
            vec![input("edit", "+add -remove", json!({ "required": true }))],
            "Apply",
            None,
        ),
        "parent" => wizard(
            &format!("Parent of {what}"),
            "parent",
            vec![input(
                "parent",
                "parent issue #",
                json!({ "value": s(&r["parent"]), "required": true }),
            )],
            "Set",
            None,
        ),
        "blocker" => wizard(
            &format!("Blockers of {what}: {}", s(&r["blocked_by"])),
            "blocker",
            vec![
                input("by", "issue #", json!({ "required": true })),
                check("blocked", "blocked by it (off: remove)", true),
            ],
            "Apply",
            None,
        ),
        "task" => {
            let prefill = task_values(r);
            let priorities = ["urgent", "high", "normal", "low"].map(str::to_owned);
            wizard(
                &format!("Task for {what}"),
                "task",
                vec![
                    input("name", "name", json!({ "value": prefill["name"] })),
                    input(
                        "base",
                        "base (empty: default, auto: the agent picks)",
                        json!({ "value": prefill["base"] }),
                    ),
                    select(
                        "priority",
                        "priority",
                        &priorities,
                        json!({ "value": prefill["priority"] }),
                    ),
                ],
                "Create task",
                None,
            )
        }
        _ => return None,
    })
}

fn primary(label: &str, effect: Value) -> Value {
    vett_ui::merge(button(label, effect), json!({ "variant": "primary" }))
}

fn github(r: &Value) -> Option<Value> {
    (!empty(&r["url"])).then(|| link("Open on GitHub", s(&r["url"])))
}

/// What the highlighted milestone can do (desktop).
fn milestone_actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let mut items = vec![
        button("Items", open_tab(ITEMS)),
        button("Edit", open(view, "edit", edit_values(r))),
        button("New issue", open(view, "issue", json!({}))),
    ];
    items.push(if s(&r["state"]) == "closed" {
        button("Reopen", json!({ "action": "reopen", "rows": [r["id"]] }))
    } else {
        button(
            "Close",
            open(view, "close", json!({ "roll_to": "", "force": false })),
        )
    });
    items.extend(github(r));
    toolbar(items)
}

/// What the highlighted issue or pull request can do (desktop).
fn item_actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let mut items = Vec::new();
    if s(&r["kind"]) != "pr" {
        items.push(primary("Task", open(view, "task", task_values(r))));
    }
    items.push(button(
        "Milestone",
        open(
            view,
            "milestone",
            json!({ "milestone": s(&r["milestone"]) }),
        ),
    ));
    items.push(button("Labels", open(view, "labels", json!({}))));
    items.extend(github(r));
    toolbar(items)
}

pub(crate) fn render(view: &ViewContext) -> Option<Value> {
    let milestones = match view.tab.as_str() {
        MILESTONES => true,
        ITEMS => false,
        _ => return None,
    };
    let model = Model::of(view);
    let state = ViewState::of(view);
    let mode = state.mode().unwrap_or("");
    let gui = view.surface == Surface::Gui;
    let (rules, nothing_here): (&[_], _) = if milestones {
        (&MILESTONE_RULES, "no milestones: n creates one")
    } else {
        (&ITEM_RULES, "no open milestone items")
    };
    let rows = table(
        &vett_ui::empty_text(model, nothing_here),
        TableOpts {
            align: gui.then_some("left"),
            columns: vett_ui::beside_detail(
                view,
                detail_shown(view),
                if milestones {
                    &["title", "open"]
                } else {
                    &["number", "title"]
                },
            ),
            ..TableOpts::default()
        },
    );
    let detail = detail_shown(view).then(|| {
        if milestones {
            milestone_detail(model.focused(), view.surface)
        } else {
            item_detail(model.focused(), view.surface)
        }
    });
    let actions = match (gui, milestones) {
        (false, _) => None,
        (true, true) => milestone_actions(view),
        (true, false) => item_actions(view),
    };
    let body = page(Page {
        header: Some(counts(model, rules)),
        main: block(Some(&title(model, model.query())), rows, None),
        detail,
        actions,
        wizard: if milestones {
            draft_wizard(
                view,
                CONFIRM,
                "The drafted issue",
                "Open issue (asks first)",
                "issue",
            )
            .or_else(|| milestone_wizard(model, mode))
        } else {
            item_wizard(model, mode)
        },
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    });
    let top = gui
        .then(|| {
            toolbar(vec![if milestones {
                primary(
                    "New milestone",
                    open(view, "new", json!({ "bump": "minor" })),
                )
            } else {
                button("Milestones", open_tab(MILESTONES))
            }])
        })
        .flatten();
    Some(prune(with_toolbar(top, body)))
}
