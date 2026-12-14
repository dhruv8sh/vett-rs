//! Graph: the dependency graph across issues (sub-issues under their parents, open blockers
//! beside each), filtered like `vett issue graph`, with actions on the highlighted issue.

use std::fmt::Write as _;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::widgets::Cell;
use vett_api::{
    GraphNodeDto, GraphStateParam, IssueGraphDto, IssueGraphParams, ItemKindDto, ItemStateDto,
    NodeStatusDto,
};

use crate::app::{Action, App, Modal};
use crate::effect::{Effect, ItemRef};
use crate::msg::Resource;
use crate::widgets::input::{InputDialog, InputKey, TextField};
use crate::widgets::{
    ConfirmDialog, Filter, ListSelection, Nav, PaneId, SelectableTable, TableRow,
};

pub const SHOWN: &[Resource] = &[Resource::IssueGraph, Resource::Tasks];
pub const KEYS: &[(&str, &str)] = &[
    ("o / enter", "open the issue in the browser"),
    (
        "l",
        "start a task for the issue and launch claude on it (or launch its task)",
    ),
    ("b", "mark the issue as blocked by another (asks first)"),
    ("u", "remove one of the issue's blockers (asks first)"),
    ("m", "set the milestone (asks first)"),
    ("L", "add / remove labels (asks first)"),
    (
        "f",
        "filter on GitHub: milestone:v1 label:bug state:all assignee:@me author:x status:Todo \
         root:44 project:name, and words of the title",
    ),
    ("F", "clear the GitHub filter"),
    (
        "r",
        "refresh from GitHub (skips the daemon's two-minute cache)",
    ),
    (
        "x",
        "export the shown graph: .md (Mermaid in Markdown), .mmd or .dot",
    ),
    (
        "status",
        "ready (nothing open blocks it), blocked, in progress, epic (open sub-issues), done",
    ),
];

#[derive(Debug, Default)]
pub struct GraphState {
    /// Over [`rows`].
    pub sel: ListSelection,
    /// `/`: narrows the rows shown.
    pub filter: Filter,
    /// `f`: the GitHub-side filter, as typed.
    pub query: String,
    /// The next fetch skips the daemon's cache (`r`).
    pub force: bool,
}

/// What a graph input dialog asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphInput {
    /// The GitHub-side filter.
    Filter,
    /// The number of an issue that blocks `item`.
    Blocker(ItemRef),
    /// The file to export to.
    Export,
}

/// The query of the graph fetch: `query` parsed, over the focused `projects` unless it
/// names some.
pub fn params(query: &str, projects: Option<String>) -> Result<IssueGraphParams, String> {
    let mut p = IssueGraphParams {
        projects,
        ..IssueGraphParams::default()
    };
    let mut labels = Vec::new();
    let mut named: Vec<String> = Vec::new();
    let mut words = Vec::new();
    for token in query.split_whitespace() {
        let Some((key, value)) = token.split_once(':').filter(|(_, v)| !v.is_empty()) else {
            words.push(token);
            continue;
        };
        let value = value.to_string();
        match key.to_ascii_lowercase().as_str() {
            "milestone" | "m" => p.milestone = Some(value),
            "label" | "l" => labels.push(value),
            "assignee" | "a" => p.assignee = Some(value),
            "author" => p.author = Some(value),
            "status" => p.status = Some(value),
            "root" => p.root = Some(value),
            "project" | "p" => named.push(value),
            "state" | "s" => {
                p.state = Some(match value.as_str() {
                    "open" => GraphStateParam::Open,
                    "closed" => GraphStateParam::Closed,
                    "all" => GraphStateParam::All,
                    _ => return Err(format!("state is open, closed or all, not `{value}`")),
                });
            }
            other => return Err(format!("unknown filter `{other}:`")),
        }
    }
    if !labels.is_empty() {
        p.labels = Some(labels.join(","));
    }
    if !named.is_empty() {
        p.projects = Some(named.join(","));
    }
    if !words.is_empty() {
        p.query = Some(words.join(" "));
    }
    Ok(p)
}

/// One line of the tree.
pub struct Row<'a> {
    pub node: &'a GraphNodeDto,
    /// `├─ ` and friends before the key.
    pub prefix: String,
}

/// Adds `node` and its sub-tree to `out`; `prefix` is its own and its children's.
fn walk<'a>(
    out: &mut Vec<Row<'a>>,
    node: &'a GraphNodeDto,
    prefix: (&str, &str),
    children: &dyn Fn(&str) -> Vec<&'a GraphNodeDto>,
    seen: &mut std::collections::HashSet<&'a str>,
) {
    if !seen.insert(node.key.as_str()) {
        return;
    }
    out.push(Row {
        node,
        prefix: prefix.0.to_string(),
    });
    let kids = children(&node.key);
    for (i, kid) in kids.iter().enumerate() {
        let last = i + 1 == kids.len();
        let branch = format!("{}{}", prefix.1, if last { "└─ " } else { "├─ " });
        let more = format!("{}{}", prefix.1, if last { "   " } else { "│  " });
        walk(out, kid, (&branch, &more), children, seen);
    }
}

/// The graph as tree rows (sub-issues under their parent), then the `/` filter.
pub fn rows(app: &App) -> Vec<Row<'_>> {
    let Some(graph) = &app.data.issue_graph else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let present = |k: &str| graph.nodes.iter().any(|n| n.key == k);
    let children = |key: &str| -> Vec<&GraphNodeDto> {
        graph
            .nodes
            .iter()
            .filter(|n| n.parent.as_deref() == Some(key))
            .collect()
    };
    let mut seen = std::collections::HashSet::new();
    for n in graph
        .nodes
        .iter()
        .filter(|n| n.parent.as_deref().is_none_or(|p| !present(p)))
    {
        walk(&mut out, n, ("", ""), &children, &mut seen);
    }
    out.retain(|r| app.graph.filter.matches(fields(r.node)));
    out
}

fn fields(n: &GraphNodeDto) -> Vec<&str> {
    let mut f = vec![
        n.key.as_str(),
        n.title.as_str(),
        n.status.as_str(),
        n.milestone.as_deref().unwrap_or(""),
    ];
    f.extend(n.labels.iter().map(String::as_str));
    f.extend(n.assignees.iter().map(String::as_str));
    f
}

fn selected(app: &App) -> Option<GraphNodeDto> {
    let rows = rows(app);
    app.graph
        .sel
        .selected(rows.len())
        .map(|i| rows[i].node.clone())
}

fn item_ref(n: &GraphNodeDto) -> ItemRef {
    ItemRef {
        repo: n.repo.clone(),
        kind: ItemKindDto::Issue,
        number: n.number,
        milestone: n.milestone.clone(),
        labels: n.labels.clone(),
        parent: n.parent.as_deref().and_then(|k| same_repo(n, k)),
        blocked_by: n
            .blocked_by
            .iter()
            .filter_map(|k| same_repo(n, k))
            .collect(),
    }
}

/// The issue number of graph key `key` (`owner/name#N`) when it is in `n`'s repository.
fn same_repo(n: &GraphNodeDto, key: &str) -> Option<u64> {
    key.strip_prefix(n.repo.as_str())?
        .strip_prefix('#')?
        .parse()
        .ok()
}

/// `#N` when the graph is of one repository, else `owner/name#N`.
fn short<'a>(graph: Option<&IssueGraphDto>, key: &'a str) -> &'a str {
    let single = graph.is_none_or(|g| {
        g.nodes
            .iter()
            .all(|n| g.nodes.first().is_some_and(|f| f.repo == n.repo))
    });
    match key.rfind('#') {
        Some(i) if single => &key[i..],
        _ => key,
    }
}

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    match key.code {
        KeyCode::Char('r') => {
            app.graph.force = true;
            app.refresh.invalidate(Resource::IssueGraph);
            None
        }
        KeyCode::Char('f') => {
            open_input(app, GraphInput::Filter, None);
            Some(Vec::new())
        }
        KeyCode::Char('F') => {
            if app.graph.query.is_empty() {
                app.info("no GitHub filter set");
            } else {
                app.graph.query.clear();
                app.refresh.invalidate(Resource::IssueGraph);
                app.info("GitHub filter cleared");
            }
            Some(Vec::new())
        }
        KeyCode::Char('x') => {
            if app.data.issue_graph.is_none() {
                app.error("the graph has not loaded yet");
            } else {
                open_input(app, GraphInput::Export, None);
            }
            Some(Vec::new())
        }
        KeyCode::Char('o') | KeyCode::Enter => Some(match selected(app) {
            Some(n) => vec![Effect::OpenUrl(n.url)],
            None => none_selected(app),
        }),
        KeyCode::Char('l') => Some(match selected(app) {
            Some(n) => {
                let issue = vett_api::ForgeItemDto {
                    repo: n.repo.clone(),
                    kind: ItemKindDto::Issue,
                    number: n.number,
                    title: n.title.clone(),
                    author: n.author.clone(),
                    state: n.state,
                    url: n.url.clone(),
                    milestone: n.milestone.clone(),
                    labels: n.labels.clone(),
                    updated_at: String::new(),
                    body: String::new(),
                    linked_prs: Vec::new(),
                    board_status: n.board_status.clone(),
                    parent: n.parent.as_deref().and_then(|k| same_repo(&n, k)),
                    blocked_by: n
                        .blocked_by
                        .iter()
                        .filter_map(|k| same_repo(&n, k))
                        .collect(),
                };
                super::milestones::launch_issue(app, &n.repo, &issue)
            }
            None => none_selected(app),
        }),
        KeyCode::Char('b') => Some(match selected(app) {
            Some(n) => {
                open_input(app, GraphInput::Blocker(item_ref(&n)), None);
                Vec::new()
            }
            None => none_selected(app),
        }),
        KeyCode::Char('u') => Some(match selected(app) {
            Some(n) => pick_unblock(app, &n),
            None => none_selected(app),
        }),
        KeyCode::Char('m') => Some(super::item_edit::pick_milestone(
            app,
            selected(app).as_ref().map(item_ref),
        )),
        KeyCode::Char('L') => Some(super::item_edit::pick_labels(
            app,
            selected(app).as_ref().map(item_ref),
        )),
        _ => None,
    }
}

fn none_selected(app: &mut App) -> Vec<Effect> {
    app.error("no issue selected");
    Vec::new()
}

/// `u`: pick one of the issue's blockers to remove.
fn pick_unblock(app: &mut App, n: &GraphNodeDto) -> Vec<Effect> {
    if n.blocked_by.is_empty() {
        app.info(format!("{} has no blockers in the graph", n.key));
        return Vec::new();
    }
    let graph = app.data.issue_graph.as_ref();
    let options: Vec<String> = n
        .blocked_by
        .iter()
        .map(|b| {
            let title = graph
                .and_then(|g| g.nodes.iter().find(|x| x.key == *b))
                .map_or("", |x| x.title.as_str());
            format!("{} {title}", short(graph, b))
        })
        .collect();
    let actions: Vec<Action> = n
        .blocked_by
        .iter()
        .filter_map(|b| b.rsplit_once('#').and_then(|(_, num)| num.parse().ok()))
        .map(|by| {
            Action::Graph(GraphAction::ConfirmBlockedBy {
                item: item_ref(n),
                by,
                blocked: false,
            })
        })
        .collect();
    if actions.len() != options.len() {
        app.error("cannot read a blocker's number");
        return Vec::new();
    }
    app.pick(
        crate::widgets::Picker::new(format!("Remove a blocker of {}", n.key), options),
        actions,
    );
    Vec::new()
}

/// What a Graph tab dialog or picker does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphAction {
    /// Ask before `item` becomes blocked by `by` (`blocked`), or no longer.
    ConfirmBlockedBy {
        item: ItemRef,
        by: u64,
        blocked: bool,
    },
    /// Make `item` blocked by `by`, or no longer (confirmed).
    SetBlockedBy {
        item: ItemRef,
        by: u64,
        blocked: bool,
    },
}

pub fn perform(app: &mut App, action: GraphAction) -> Vec<Effect> {
    match action {
        GraphAction::ConfirmBlockedBy { item, by, blocked } => {
            confirm_blocked_by(app, item, by, blocked)
        }
        GraphAction::SetBlockedBy { item, by, blocked } => {
            app.info(format!("changing the blockers of {}…", item.label()));
            vec![Effect::SetBlockedBy { item, by, blocked }]
        }
    }
}

/// A blocker was given or picked: ask before changing it on GitHub.
pub fn confirm_blocked_by(app: &mut App, item: ItemRef, by: u64, blocked: bool) -> Vec<Effect> {
    if blocked && by == item.number {
        app.error("an issue cannot block itself");
        return Vec::new();
    }
    let line = if blocked {
        format!("{} becomes blocked by #{by}", item.label())
    } else {
        format!("{} is no longer blocked by #{by}", item.label())
    };
    app.confirm(
        ConfirmDialog::new("Change the dependency on GitHub?", vec![line]),
        Action::Graph(GraphAction::SetBlockedBy { item, by, blocked }),
    );
    Vec::new()
}

fn open_input(app: &mut App, purpose: GraphInput, error: Option<String>) {
    let (title, field, submit) = match &purpose {
        GraphInput::Filter => (
            "Filter the graph on GitHub".to_string(),
            TextField::new("filter")
                .with_value(app.graph.query.clone())
                .with_hint("milestone:v1 label:bug state:all assignee:@me root:44 text"),
            "filter",
        ),
        GraphInput::Blocker(item) => (
            format!("{} is blocked by", item.label()),
            TextField::new("issue").with_hint("its number, in the same repository"),
            "next",
        ),
        GraphInput::Export => (
            "Export the shown graph".to_string(),
            TextField::new("file")
                .with_value("issue-graph.md")
                .with_hint(".md (Mermaid in Markdown), .mmd or .dot"),
            "export",
        ),
    };
    let mut dialog = InputDialog::new(title, vec![field]).with_submit(submit);
    dialog.error = error;
    app.modal = Some(Modal::GraphInput { dialog, purpose });
}

/// A key in a graph input dialog.
pub fn input_key(
    app: &mut App,
    mut dialog: InputDialog,
    purpose: GraphInput,
    key: KeyEvent,
) -> Vec<Effect> {
    match dialog.key(key) {
        InputKey::Cancel => Vec::new(),
        InputKey::Handled => {
            app.modal = Some(Modal::GraphInput { dialog, purpose });
            Vec::new()
        }
        InputKey::Submit => {
            let value = dialog.value(0).trim().to_string();
            match submit(app, &purpose, &value) {
                Ok(effects) => effects,
                Err(e) => {
                    dialog.error = Some(e);
                    app.modal = Some(Modal::GraphInput { dialog, purpose });
                    Vec::new()
                }
            }
        }
    }
}

fn submit(app: &mut App, purpose: &GraphInput, value: &str) -> Result<Vec<Effect>, String> {
    match purpose {
        GraphInput::Filter => {
            params(value, None)?;
            app.graph.query = value.to_string();
            app.graph.sel = ListSelection::default();
            app.refresh.invalidate(Resource::IssueGraph);
            app.info("filtering the graph…");
            Ok(Vec::new())
        }
        GraphInput::Blocker(item) => {
            let by: u64 = value
                .trim_start_matches('#')
                .parse()
                .map_err(|_| format!("`{value}` is not an issue number"))?;
            Ok(confirm_blocked_by(app, item.clone(), by, true))
        }
        GraphInput::Export => {
            let text = export_text(app, value)?;
            Ok(vec![Effect::WriteFile {
                path: value.to_string(),
                text,
            }])
        }
    }
}

/// The shown graph (after `/`) as the file `path` holds it.
fn export_text(app: &App, path: &str) -> Result<String, String> {
    let graph = app
        .data
        .issue_graph
        .as_ref()
        .ok_or("the graph has not loaded yet")?;
    let shown: std::collections::HashSet<&str> =
        rows(app).iter().map(|r| r.node.key.as_str()).collect();
    let mut graph = graph.clone();
    graph.nodes.retain(|n| shown.contains(n.key.as_str()));
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "md" | "markdown" => Ok(format!(
            "```mermaid\n{}```\n",
            vett_api::graph_mermaid(&graph)
        )),
        "mmd" | "mermaid" => Ok(vett_api::graph_mermaid(&graph)),
        "dot" | "gv" => Ok(vett_api::graph_dot(&graph)),
        _ => Err("use a .md, .mmd or .dot file (`vett issue graph --diagram` draws .svg)".into()),
    }
}

pub fn nav(app: &mut App, nav: Nav) {
    let len = rows(app).len();
    app.graph.sel.nav(nav, len);
}

pub fn on_loaded(app: &mut App) {
    let keys: Vec<String> = rows(app).iter().map(|r| r.node.key.clone()).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.graph.sel.follow(&keys);
    let cycles = app
        .data
        .issue_graph
        .as_ref()
        .map(|g| g.cycles.clone())
        .unwrap_or_default();
    if let Some(cycle) = cycles.first() {
        app.error(format!(
            "blocker cycle: {} block each other (u removes a blocker)",
            cycle.join(", ")
        ));
    }
}

pub fn remember(app: &mut App) {
    let rows = rows(app);
    let key = app
        .graph
        .sel
        .selected(rows.len())
        .map(|i| rows[i].node.key.clone());
    app.graph.sel.remember(key.as_deref());
}

fn status_style(s: NodeStatusDto) -> Style {
    match s {
        NodeStatusDto::Ready => Style::new().green(),
        NodeStatusDto::Blocked => Style::new().red(),
        NodeStatusDto::InProgress => Style::new().yellow(),
        NodeStatusDto::Epic => Style::new().blue(),
        NodeStatusDto::Done => Style::new().dim(),
    }
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let graph = app.data.issue_graph.as_ref();
    let rows = rows(app);
    let total = graph.map_or(0, |g| g.nodes.len());
    let open = |k: &str| {
        graph.is_some_and(|g| {
            g.nodes
                .iter()
                .any(|n| n.key == k && n.state == ItemStateDto::Open)
        })
    };
    let table_rows = rows
        .iter()
        .map(|r| {
            let n = r.node;
            let blockers: Vec<&str> = n
                .blocked_by
                .iter()
                .filter(|b| open(b))
                .map(|b| short(graph, b))
                .collect();
            let mut title = n.title.clone();
            if n.context {
                title.push_str("  (outside the filter)");
            }
            TableRow::new(
                n.key.clone(),
                [
                    Cell::from(format!("{}{}", r.prefix, short(graph, &n.key))),
                    Cell::from(title),
                    Cell::from(n.status.as_str()).style(status_style(n.status)),
                    Cell::from(n.milestone.clone().unwrap_or_default()),
                    Cell::from(blockers.join(", ")).red(),
                    Cell::from(n.assignees.join(", ")).dim(),
                ],
            )
        })
        .collect();
    let summary = graph.map_or(String::new(), |g| {
        let mut s = format!(" · {} ready · {} blocked", g.ready.len(), g.blocked.len());
        if let Some(c) = g.critical_paths.first() {
            let path: Vec<&str> = c.path.iter().map(|k| short(graph, k)).collect();
            let _ = write!(s, " · critical {}", path.join("→"));
        }
        s
    });
    let query = if app.graph.query.is_empty() {
        String::new()
    } else {
        format!(" · f: {}", app.graph.query)
    };
    let filter = &app.graph.filter;
    SelectableTable::new(
        format!(
            " Issue graph ({}){summary}{query}{} ",
            filter.count(rows.len(), total),
            filter.suffix()
        ),
        &[
            "issue",
            "title",
            "status",
            "milestone",
            "blocked by",
            "assignees",
        ],
        vec![
            Constraint::Fill(1),
            Constraint::Fill(4),
            Constraint::Length(11),
            Constraint::Length(10),
            Constraint::Fill(1),
            Constraint::Fill(1),
        ],
        table_rows,
    )
    .cursor(app.graph.sel.selected(rows.len()))
    .record(&app.hits, PaneId::Graph, 0)
    .empty(if graph.is_none() {
        "loading… (asks GitHub)"
    } else if filter.is_active() {
        crate::widgets::filter::NO_MATCH
    } else {
        "no issues match; F clears the GitHub filter"
    })
    .render(frame, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::update;
    use crate::msg::{Loaded, Msg};
    use crate::testutil::*;

    fn node(n: u64, status: NodeStatusDto) -> GraphNodeDto {
        GraphNodeDto {
            key: format!("o/a#{n}"),
            repo: "o/a".into(),
            number: n,
            title: format!("Issue {n}"),
            state: if status == NodeStatusDto::Done {
                ItemStateDto::Closed
            } else {
                ItemStateDto::Open
            },
            status,
            url: format!("https://github.com/o/a/issues/{n}"),
            author: "ann".into(),
            assignees: Vec::new(),
            labels: Vec::new(),
            milestone: Some("v1".into()),
            board_status: None,
            parent: None,
            blocked_by: Vec::new(),
            closing_prs: Vec::new(),
            size: 1,
            context: false,
        }
    }

    /// Epic 1 with sub-issues 2 and 3 (3 blocked by 2); 4 alone.
    fn graph() -> IssueGraphDto {
        IssueGraphDto {
            nodes: vec![
                node(1, NodeStatusDto::Epic),
                GraphNodeDto {
                    parent: Some("o/a#1".into()),
                    ..node(2, NodeStatusDto::Ready)
                },
                GraphNodeDto {
                    parent: Some("o/a#1".into()),
                    blocked_by: vec!["o/a#2".into()],
                    ..node(3, NodeStatusDto::Blocked)
                },
                node(4, NodeStatusDto::Ready),
            ],
            ready: vec!["o/a#2".into(), "o/a#4".into()],
            blocked: Vec::new(),
            critical_paths: vec![vett_api::CriticalPathDto {
                milestone: Some("v1".into()),
                path: vec!["o/a#2".into(), "o/a#3".into()],
            }],
            cycles: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn graph_app() -> App {
        let mut app = app();
        update(&mut app, key('9'));
        update(&mut app, Msg::Loaded(Loaded::IssueGraph(graph())));
        app
    }

    #[test]
    fn the_tab_fetches_the_graph_and_draws_the_tree() {
        let mut app = app();
        let fx = update(&mut app, key('9'));
        assert!(fx.contains(&Effect::Fetch(Resource::IssueGraph)), "{fx:?}");
        update(&mut app, Msg::Loaded(Loaded::IssueGraph(graph())));
        let screen = render(&app, 150, 14);
        assert!(screen.contains("Issue graph (4)"), "{screen}");
        assert!(screen.contains("2 ready"), "{screen}");
        assert!(screen.contains("critical #2→#3"), "{screen}");
        assert!(screen.contains("├─ #2"), "{screen}");
        assert!(screen.contains("└─ #3"), "{screen}");
        let row3 = screen.lines().find(|l| l.contains("Issue 3")).unwrap();
        assert!(row3.contains("blocked") && row3.contains("#2"), "{screen}");
    }

    #[test]
    fn enter_opens_the_issue_and_l_offers_a_task() {
        let mut app = graph_app();
        update(&mut app, key('j'));
        let fx = update(&mut app, key('o'));
        assert_eq!(
            fx,
            [Effect::OpenUrl("https://github.com/o/a/issues/2".into())]
        );
        update(&mut app, key('l'));
        assert!(
            matches!(app.modal, Some(Modal::NewTask(_))),
            "{:?}",
            app.modal
        );
    }

    #[test]
    fn b_asks_for_a_blocker_then_confirms() {
        let mut app = graph_app();
        update(&mut app, key('G'));
        update(&mut app, key('b'));
        assert!(matches!(app.modal, Some(Modal::GraphInput { .. })));
        type_text(&mut app, "x");
        update(&mut app, code(KeyCode::Enter));
        let Some(Modal::GraphInput { dialog, .. }) = &app.modal else {
            panic!("{:?}", app.modal)
        };
        assert!(dialog.error.is_some());
        update(&mut app, code(KeyCode::Backspace));
        type_text(&mut app, "#2");
        update(&mut app, code(KeyCode::Enter));
        assert!(
            matches!(app.modal, Some(Modal::Confirm { .. })),
            "{:?}",
            app.modal
        );
        let fx = update(&mut app, key('y'));
        assert_eq!(
            fx,
            [Effect::SetBlockedBy {
                item: item_ref(&node(4, NodeStatusDto::Ready)),
                by: 2,
                blocked: true,
            }]
        );
    }

    #[test]
    fn u_removes_a_blocker_after_asking() {
        let mut app = graph_app();
        update(&mut app, key('j'));
        update(&mut app, key('j'));
        update(&mut app, key('u'));
        assert!(
            matches!(app.modal, Some(Modal::Picker { .. })),
            "{:?}",
            app.modal
        );
        update(&mut app, code(KeyCode::Enter));
        let fx = update(&mut app, key('y'));
        assert!(
            matches!(&fx[..], [Effect::SetBlockedBy { by: 2, blocked: false, item }] if item.number == 3),
            "{fx:?}"
        );
    }

    #[test]
    fn the_github_filter_is_parsed_and_refetches() {
        let p = params(
            "milestone:v1 label:bug label:ui state:all root:44 flaky test",
            None,
        )
        .unwrap();
        assert_eq!(p.milestone.as_deref(), Some("v1"));
        assert_eq!(p.labels.as_deref(), Some("bug,ui"));
        assert_eq!(p.state, Some(GraphStateParam::All));
        assert_eq!(p.root.as_deref(), Some("44"));
        assert_eq!(p.query.as_deref(), Some("flaky test"));
        assert!(params("state:nope", None).is_err());
        assert!(params("color:red", None).is_err());

        let mut app = graph_app();
        update(&mut app, key('f'));
        type_text(&mut app, "milestone:v1");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert_eq!(app.graph.query, "milestone:v1");
        assert!(fx.contains(&Effect::Fetch(Resource::IssueGraph)), "{fx:?}");
        let opts = app.prepare_fetch_for(&Effect::Fetch(Resource::IssueGraph));
        assert_eq!(opts.graph.milestone.as_deref(), Some("v1"));
    }

    #[test]
    fn r_skips_the_daemon_cache_once() {
        let mut app = graph_app();
        let fx = update(&mut app, key('r'));
        assert!(fx.contains(&Effect::Fetch(Resource::IssueGraph)), "{fx:?}");
        let opts = app.prepare_fetch_for(&Effect::Fetch(Resource::IssueGraph));
        assert!(opts.graph.refresh);
        let opts = app.prepare_fetch_for(&Effect::Fetch(Resource::IssueGraph));
        assert!(!opts.graph.refresh);
    }

    #[test]
    fn x_exports_the_shown_rows() {
        let mut app = graph_app();
        update(&mut app, key('/'));
        type_text(&mut app, "Issue 4");
        update(&mut app, code(KeyCode::Enter));
        update(&mut app, key('x'));
        let fx = update(&mut app, code(KeyCode::Enter));
        let [Effect::WriteFile { path, text }] = &fx[..] else {
            panic!("{fx:?}")
        };
        assert_eq!(path, "issue-graph.md");
        assert!(text.starts_with("```mermaid\nflowchart LR"), "{text}");
        assert!(
            text.contains("i_o_a_4") && !text.contains("i_o_a_1"),
            "{text}"
        );
    }
}
