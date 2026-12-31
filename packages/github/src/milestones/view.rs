//! Both tabs' widget trees on both surfaces.

use serde_json::{Value, json};
use vett_sdk::protocol::{Surface, ViewContext};
use vett_ui::{
    Model, Page, TableOpts, ViewState, block, button, col, component, detail_open, draft_wizard,
    empty, field_spec, fill, form, kv, len, link, markdown, nothing, num, on_phone, page, pair,
    prune, s, table, text, title, toolbar, with_toolbar,
};

use super::commands::run;
use super::tabs::due_tone;
use super::{ITEMS, MILESTONES, mobile};

pub(super) const MILESTONE_RULES: [(&str, &str, &str); 2] = [
    ("overdue", "Overdue", "danger"),
    ("done", "Ready to close", "success"),
];

pub(super) const ITEM_RULES: [(&str, &str, &str); 2] = [
    ("blocked", "Blocked", "warning"),
    ("no_pr", "No PR", "muted"),
];

/// The component with how far the highlighted milestone is.
pub(crate) const PROGRESS: &str = "progress";

/// The wizard showing a drafted issue.
pub(crate) const CONFIRM: &str = "issue_confirm";

/// `YYYY-MM-DD` of an RFC 3339 cell.
pub(crate) fn day(cell: &Value) -> String {
    s(cell).chars().take(10).collect()
}

/// Whether the detail pane is open: the milestones' starts open but on a phone, the items'
/// only on the desktop.
pub(crate) fn detail_shown(view: &ViewContext) -> bool {
    if view.tab == MILESTONES {
        ViewState::of(view)
            .bool("detail")
            .unwrap_or(!on_phone(view))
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

/// One count of a milestone.
pub(crate) struct Number {
    pub title: &'static str,
    pub value: String,
    pub about: String,
    pub tone: Option<&'static str>,
}

/// How far a milestone is.
pub(crate) struct Progress {
    pub numbers: Vec<Number>,
    /// 0 to 1.
    pub done: f64,
}

impl Progress {
    pub fn percent(&self) -> String {
        format!("{:.0}%", self.done * 100.0)
    }
}

/// Whether `r` is overdue, and when it is due.
fn due(r: &Value) -> (bool, String) {
    let due = day(&r["due"]);
    let due = if due.is_empty() {
        "no due date".to_owned()
    } else {
        due
    };
    (r["tag"]["rule"] == "overdue", due)
}

pub(crate) fn progress(r: &Value) -> Progress {
    let count = |cell: &Value| {
        Some(s(cell))
            .filter(|c| !c.is_empty())
            .unwrap_or("0".into())
    };
    let open = num(&r["open"]).unwrap_or(0.0) > 0.0;
    let (overdue, due) = due(r);
    let number = |title, value, about, tone| Number {
        title,
        value,
        about,
        tone,
    };
    Progress {
        numbers: vec![
            number(
                "open",
                count(&r["open"]),
                String::new(),
                open.then_some("info"),
            ),
            number(
                "closed",
                count(&r["closed"]),
                String::new(),
                Some("success"),
            ),
            number(
                "overdue",
                if overdue { "yes" } else { "no" }.to_owned(),
                due,
                overdue.then_some("danger"),
            ),
        ],
        done: (num(&r["progress"]).unwrap_or(0.0) / 100.0).clamp(0.0, 1.0),
    }
}

pub(super) fn milestone_detail(r: Option<&Value>, surface: Surface) -> Value {
    let Some(r) = r else {
        return block(Some("Milestone"), nothing("no milestone selected"), None);
    };
    let (_, due_text) = due(r);
    let due_tone = due_tone(&r["due"], &r["state"], jiff::Timestamp::now());
    let state = s(&r["state"]);
    let mut children = vec![
        component(PROGRESS, &[]),
        kv(vec![
            pair("repo", s(&r["repo"]), None),
            pair("project", s(&r["project"]), None),
            pair("title", s(&r["title"]), None),
            pair("state", state.clone(), state_tone(&state)),
            pair("due", due_text, due_tone),
            pair("url", s(&r["url"]), None),
        ]),
    ];
    let height = match surface {
        Surface::Tui => super::tui::HEIGHT,
        Surface::Gui => super::gui::HEIGHT,
        Surface::Mobile => super::gui::PHONE_HEIGHT,
    };
    let mut sizes = vec![len(height), fill(1)];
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

/// Text of several lines.
fn area(key: &str, label: &str, extra: Value) -> Value {
    field_spec(key, label, "area", extra)
}

fn check(key: &str, label: &str, value: bool) -> Value {
    field_spec(key, label, "check", json!({ "value": value }))
}

/// A wizard titled `heading` whose submit runs the action `id`.
fn wizard(heading: &str, id: &str, fields: Vec<Value>, label: &str, tone: Option<&str>) -> Value {
    block(Some(heading), form(id, fields, label, id, None), tone)
}

fn new_milestone(model: Model<'_>) -> Value {
    let bumps = ["patch", "minor", "major"].map(str::to_owned);
    wizard(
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
            area("description", "description", json!({})),
        ],
        "Create milestone",
        None,
    )
}

pub(super) fn milestone_wizard(model: Model<'_>, mode: &str) -> Option<Value> {
    if mode == "new" {
        return Some(new_milestone(model));
    }
    let r = model.target()?;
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
                area(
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
            "Move open items",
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
                "Close milestone",
                Some("warning"),
            )
        }
        "issue" => wizard(
            &format!("New issue in {name}"),
            "issue",
            vec![
                area(
                    "description",
                    "what is it about",
                    json!({ "required": true }),
                ),
                input(
                    "title",
                    "title (empty: the agent drafts the issue)",
                    json!({}),
                ),
                input("labels", LABELS, json!({})),
            ],
            "Create issue",
            None,
        ),
        _ => return None,
    })
}

/// The form with the issue an agent drafted.
pub(super) fn drafted(view: &ViewContext) -> Option<Value> {
    draft_wizard(view, CONFIRM, "The drafted issue", "Create issue", "issue")
}

fn glyph(state: &str) -> &'static str {
    match state {
        "merged" => "◆",
        "closed" => "✕",
        _ => "●",
    }
}

pub(super) fn item_detail(r: Option<&Value>, surface: Surface) -> Value {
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
        pair("task", s(&r["task"]), None),
        pair("URL", s(&r["url"]), None),
    ])];
    let mut sizes = vec![fill(1)];
    if surface == Surface::Tui {
        children.push(text(
            "m milestone · L labels · P parent · B blocker · o open",
            Some("muted"),
        ));
        sizes.push(len(1));
    }
    let heading = format!("{kind} {}#{}", s(&r["repo"]), s(&r["number"]));
    block(Some(&heading), col(children, sizes), None)
}

/// How several labels are typed, one of them maybe with spaces.
pub(crate) const LABELS: &str = "labels (quote one with spaces)";

/// The field of a label edit.
pub(crate) fn label_field() -> Value {
    input(
        "edit",
        "+add -remove (quote one with spaces)",
        json!({ "required": true }),
    )
}

/// The fields and submit label of the form of an item's action `mode`, prefilled from `r`.
pub(crate) fn item_fields(r: &Value, mode: &str) -> Option<(Vec<Value>, &'static str)> {
    Some(match mode {
        "milestone" => (
            vec![input(
                "milestone",
                "milestone (empty: none)",
                json!({ "value": s(&r["milestone"]) }),
            )],
            "Set milestone",
        ),
        "labels" => (vec![label_field()], "Change labels"),
        "parent" => (
            vec![input(
                "parent",
                "parent issue # (empty: none)",
                json!({ "value": s(&r["parent"]) }),
            )],
            "Set parent",
        ),
        "blocker" => (
            vec![
                input("by", "issue #", json!({ "required": true })),
                check("blocked", "blocked by it (off: remove)", true),
            ],
            "Save blocker",
        ),
        _ => return None,
    })
}

pub(super) fn item_wizard(model: Model<'_>, mode: &str) -> Option<Value> {
    // Several share no values to start from; blockers are of one.
    let r = match model.target() {
        Some(r) => r,
        None if mode == "blocker" || model.action_rows().is_empty() => return None,
        None => &Value::Null,
    };
    let what = model.about(|r| format!("{}#{}", s(&r["repo"]), s(&r["number"])), "item");
    let now = |key: &str| {
        if empty(&r[key]) {
            String::new()
        } else {
            format!(": {}", s(&r[key]))
        }
    };
    let (fields, label) = item_fields(r, mode)?;
    let heading = match mode {
        "milestone" => format!("Milestone of {what}"),
        "labels" => format!("Labels of {what}{}", now("labels")),
        "parent" => format!("Parent of {what}"),
        _ => format!("Blockers of {what}{}", now("blocked_by")),
    };
    Some(wizard(&heading, mode, fields, label, None))
}

pub(super) fn primary(label: &str, effect: Value) -> Value {
    vett_ui::merge(button(label, effect), json!({ "variant": "primary" }))
}

pub(super) fn github(r: &Value) -> Option<Value> {
    (!empty(&r["url"])).then(|| link("Open on GitHub", s(&r["url"])))
}

/// What the highlighted milestone can do (desktop).
fn milestone_actions(view: &ViewContext) -> Option<Value> {
    let model = Model::of(view);
    let r = model.focused()?;
    let does = |name: &str| run(view, name).unwrap_or_default();
    let mut items = vec![
        button("Show items", does("items")),
        button("Edit…", does("edit")),
        button("New issue…", does("issue")),
    ];
    if num(&r["open"]).unwrap_or(0.0) > 0.0 && !others(model, r).is_empty() {
        items.push(button("Move open items…", does("roll")));
    }
    items.push(if s(&r["state"]) == "closed" {
        button(
            "Reopen milestone",
            json!({ "action": "reopen", "rows": [r["id"]] }),
        )
    } else {
        button("Close milestone…", does("close"))
    });
    items.extend(github(r));
    toolbar(items)
}

/// What the highlighted issue or pull request can do (desktop).
fn item_actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let does = |name: &str| run(view, name).unwrap_or_default();
    let mut items = vec![
        button("Set milestone…", does("milestone")),
        button("Edit labels…", does("labels")),
    ];
    // Pull requests have no parents or blockers.
    if s(&r["kind"]) != "pr" {
        items.push(button("Set parent…", does("parent")));
        items.push(button("Edit blockers…", does("blocker")));
    }
    items.extend(crate::tasks::go(r));
    items.extend(github(r));
    toolbar(items)
}

pub(crate) fn render(view: &ViewContext) -> Option<Value> {
    let milestones = match view.tab.as_str() {
        MILESTONES => true,
        ITEMS => false,
        _ => return None,
    };
    if on_phone(view) {
        return Some(if milestones {
            mobile::milestones(view)
        } else {
            mobile::items(view)
        });
    }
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
            // The colour of `due` says it, and the counts over the table.
            show_tags: milestones.then_some(false),
            tint: milestones.then_some(false),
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
        header: Some(vett_ui::counts_noted(model, rules)),
        main: block(Some(&title(model, model.query())), rows, None),
        detail,
        actions,
        wizard: if milestones {
            drafted(view).or_else(|| milestone_wizard(model, mode))
        } else {
            item_wizard(model, mode)
        },
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    });
    let top = (gui && milestones)
        .then(|| {
            toolbar(vec![primary(
                "New milestone…",
                run(view, "new").unwrap_or_default(),
            )])
        })
        .flatten();
    Some(prune(with_toolbar(top, body)))
}
