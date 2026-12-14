//! A GitHub Projects table view, opened from its `▤` row in Milestones: the view's issues
//! with their board Status, priority, assignee (else author), title and closing PRs.
//! `o`, `l`, `m`, `L` and `I` work as in milestone items; `r` refetches the view.

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::{Cell, Paragraph};
use vett_api::{
    BoardViewsDto, ForgeItemDto, ItemKindDto, ProjectViewDto, ViewItemDto, ViewItemsDto,
};

use crate::app::App;
use crate::effect::{Effect, ItemRef};
use crate::fmt;
use crate::views::item_edit;
use crate::views::milestones::{self, STATUS_WIDTH};
use crate::widgets::filter::NO_MATCH;
use crate::widgets::{Filter, ListSelection, Nav, PaneId, SelectableTable, TableRow};

pub const KEYS: &[(&str, &str)] = &[
    ("enter", "inspect the issue and its actions"),
    ("o", "open the issue in the browser"),
    (
        "l",
        "start a task for the issue and launch claude on it (as in milestone items)",
    ),
    ("m", "set the issue's milestone (asks first)"),
    ("L", "add / remove labels (asks first)"),
    (
        "I",
        "new issue in the repo (the agent drafts it; asks first)",
    ),
    ("r", "refetch the view from GitHub"),
    ("esc", "back to the milestones"),
    ("prio", "the board's Priority field (- when none)"),
];

#[derive(Debug)]
pub struct OpenView {
    pub repo: String,
    pub board: u64,
    pub view: u64,
    /// The board's title.
    pub project: String,
    /// The view's name.
    pub name: String,
    /// `None` until first loaded.
    pub items: Option<Result<ViewItemsDto, String>>,
    pub sel: ListSelection,
    pub filter: Filter,
    pub loading: bool,
    pub fetched_at: Option<Instant>,
    /// Fetch at the next poll.
    pub stale: bool,
    /// The next fetch bypasses the daemon's cached board snapshot.
    pub refresh: bool,
}

impl OpenView {
    pub fn new(board: &BoardViewsDto, view: &ProjectViewDto) -> Self {
        Self {
            repo: board.repo.clone(),
            board: board.board,
            view: view.number,
            project: board.title.clone(),
            name: view.name.clone(),
            items: None,
            sel: ListSelection::default(),
            filter: Filter::default(),
            loading: false,
            fetched_at: None,
            stale: true,
            refresh: false,
        }
    }

    fn all_items(&self) -> &[ViewItemDto] {
        match &self.items {
            Some(Ok(d)) => &d.items,
            _ => &[],
        }
    }

    /// The items the filter shows (matched on every column, labels and milestone).
    pub(crate) fn items(&self) -> Vec<&ViewItemDto> {
        self.all_items()
            .iter()
            .filter(|i| {
                let number = format!("#{}", i.number);
                let prs = linked(i);
                let mut fields = vec![
                    number.as_str(),
                    &i.title,
                    &i.who,
                    fmt::board_text(i.status.as_ref()),
                    fmt::board_text(i.priority.as_ref()),
                    &prs,
                ];
                let links = fmt::links_text(i.parent, &i.blocked_by);
                fields.push(&links);
                fields.extend(i.labels.iter().map(String::as_str));
                fields.extend(i.milestone.as_deref());
                self.filter.matches(fields)
            })
            .collect()
    }

    fn selected(&self) -> Option<&ViewItemDto> {
        let items = self.items();
        self.sel.selected(items.len()).map(|i| items[i])
    }
}

fn linked(i: &ViewItemDto) -> String {
    i.linked_prs
        .iter()
        .map(|n| format!("#{n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The item as the pickers need it.
pub fn item_ref(i: &ViewItemDto) -> ItemRef {
    ItemRef {
        repo: i.repo.clone(),
        kind: ItemKindDto::Issue,
        number: i.number,
        milestone: i.milestone.clone(),
        labels: i.labels.clone(),
        parent: i.parent,
        blocked_by: i.blocked_by.clone(),
    }
}

/// The item as [`milestones::launch_issue`] takes it (no body: the prompt links the issue).
fn as_forge_item(i: &ViewItemDto) -> ForgeItemDto {
    ForgeItemDto {
        repo: i.repo.clone(),
        kind: ItemKindDto::Issue,
        number: i.number,
        title: i.title.clone(),
        author: String::new(),
        state: i.state,
        url: i.url.clone(),
        milestone: i.milestone.clone(),
        labels: i.labels.clone(),
        updated_at: String::new(),
        body: String::new(),
        linked_prs: Vec::new(),
        board_status: i.status.clone(),
        parent: i.parent,
        blocked_by: i.blocked_by.clone(),
    }
}

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    let view = app.milestones.view.as_mut()?;
    match key.code {
        KeyCode::Esc | KeyCode::Backspace => {
            app.milestones.view = None;
            Some(Vec::new())
        }
        KeyCode::Char('r') => {
            view.stale = true;
            view.refresh = true;
            app.info("refreshing…");
            Some(Vec::new())
        }
        KeyCode::Char('o') => {
            let Some(url) = view.selected().map(|i| i.url.clone()) else {
                app.info("nothing selected");
                return Some(Vec::new());
            };
            app.info(format!("opening {url}"));
            Some(vec![Effect::OpenUrl(url)])
        }
        KeyCode::Enter => {
            let Some(item) = view.selected().cloned() else {
                app.info("nothing selected");
                return Some(Vec::new());
            };
            let priority = item
                .priority
                .as_ref()
                .map(|p| fmt::board_text(Some(p)).to_string());
            let forge = as_forge_item(&item);
            milestones::inspect_forge_item(app, &item.repo, &forge, priority.as_deref());
            Some(Vec::new())
        }
        KeyCode::Char('l') => {
            let Some(issue) = view.selected().map(as_forge_item) else {
                app.info("no issue selected");
                return Some(Vec::new());
            };
            let repo = issue.repo.clone();
            Some(milestones::launch_issue(app, &repo, &issue))
        }
        KeyCode::Char('m') => {
            let item = view.selected().map(item_ref);
            Some(item_edit::pick_milestone(app, item))
        }
        KeyCode::Char('L') => {
            let item = view.selected().map(item_ref);
            Some(item_edit::pick_labels(app, item))
        }
        KeyCode::Char('P') => {
            let item = view.selected().map(item_ref);
            Some(item_edit::pick_parent(app, item))
        }
        KeyCode::Char('B') => {
            let item = view.selected().map(item_ref);
            Some(item_edit::pick_blockers(app, item))
        }
        KeyCode::Char('I') => {
            let repo = view.repo.clone();
            Some(super::author::open_issue(app, &repo, None, None))
        }
        _ => None,
    }
}

pub fn nav(app: &mut App, nav: Nav) {
    if let Some(view) = app.milestones.view.as_mut() {
        let len = view.items().len();
        view.sel.nav(nav, len);
    }
}

pub fn remember(app: &mut App) {
    if let Some(view) = app.milestones.view.as_mut() {
        let key = view.selected().map(|i| i.url.clone());
        view.sel.remember(key.as_deref());
    }
}

/// Keeps the cursor on its row among the rows now shown.
pub fn follow(app: &mut App) {
    if let Some(view) = app.milestones.view.as_mut() {
        let keys: Vec<String> = view.items().iter().map(|i| i.url.clone()).collect();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        view.sel.follow(&keys);
    }
}

/// A view's items arrived: counted for its `▤` row, and shown if it is the open view.
pub fn on_items(
    app: &mut App,
    repo: &str,
    board: u64,
    view: u64,
    result: Result<ViewItemsDto, String>,
) {
    if let Ok(d) = &result {
        app.milestones
            .view_counts
            .insert((repo.to_string(), board, view), d.items.len());
    }
    let now = app.now;
    let Some(open) = app.milestones.view.as_mut() else {
        return;
    };
    if open.repo != repo || open.board != board || open.view != view {
        return;
    }
    open.loading = false;
    open.fetched_at = Some(now);
    open.items = Some(result);
    follow(app);
}

/// Fetches the open view's items when first opened and when stale.
pub fn poll(app: &mut App) -> Vec<Effect> {
    let Some(open) = app.milestones.view.as_mut() else {
        return Vec::new();
    };
    if open.loading || !open.stale {
        return Vec::new();
    }
    let refresh = open.refresh;
    open.loading = true;
    open.stale = false;
    open.refresh = false;
    vec![Effect::FetchViewItems {
        repo: open.repo.clone(),
        board: open.board,
        view: open.view,
        refresh,
    }]
}

pub fn draw(app: &App, open: &OpenView, frame: &mut Frame, area: Rect) {
    let [table, foot] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
    let items = open.items();
    let rows = items
        .iter()
        .map(|i| {
            TableRow::new(
                i.url.clone(),
                [
                    Cell::from(fmt::board_span(i.status.as_ref())),
                    Cell::from(format!("#{}", i.number)),
                    Cell::from(fmt::board_span(i.priority.as_ref())),
                    Cell::from(i.who.as_str()),
                    Cell::from(fmt::title_with_links(&i.title, i.parent, &i.blocked_by)),
                    Cell::from(linked(i)),
                ],
            )
        })
        .collect();
    let title = format!(
        " {} › {} ({}){} ",
        open.project,
        open.name,
        open.filter.count(items.len(), open.all_items().len()),
        open.filter.suffix()
    );
    let empty = match &open.items {
        None => "loading…".to_string(),
        Some(Err(e)) => format!("cannot load the view: {e} · r: retry"),
        Some(Ok(_)) if open.filter.is_active() => NO_MATCH.to_string(),
        Some(Ok(_)) => "no issues in this view".to_string(),
    };
    SelectableTable::new(
        title,
        &["status", "#", "prio", "who", "title", "PRs"],
        vec![
            Constraint::Length(STATUS_WIDTH),
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(14),
            Constraint::Min(20),
            Constraint::Length(12),
        ],
        rows,
    )
    .cursor(open.sel.selected(items.len()))
    .record(&app.hits, PaneId::ViewItems, 0)
    .empty(&empty)
    .render(frame, table);
    let footer = Line::from(
        " esc back · enter inspect · o open · l launch issue · m milestone · L labels · P parent · B blockers · / filter · r refresh",
    )
    .dim();
    frame.render_widget(Paragraph::new(footer), foot);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::update;
    use crate::msg::{Loaded, Msg, Resource};
    use crate::testutil::*;

    fn on_milestones() -> App {
        let mut app = app();
        let fx = update(&mut app, key('6'));
        assert!(fx.contains(&Effect::Fetch(Resource::Milestones)), "{fx:?}");
        update(&mut app, Msg::Loaded(Loaded::Milestones(milestones())));
        update(&mut app, Msg::Loaded(Loaded::ProjectViews(board_views())));
        app
    }

    fn on_view() -> App {
        let mut app = on_milestones();
        // milestones() has 3 rows; then heading (skipped), then "Bugs".
        for _ in 0..3 {
            update(&mut app, key('j'));
        }
        let fx = update(&mut app, code(KeyCode::Enter));
        assert_eq!(
            fx,
            vec![Effect::FetchViewItems {
                repo: "o/a".into(),
                board: 7,
                view: 1,
                refresh: false
            }]
        );
        update(
            &mut app,
            Msg::ViewItems {
                repo: "o/a".into(),
                board: 7,
                view: 1,
                result: Ok(view_items()),
            },
        );
        app
    }

    #[test]
    fn list_groups_views_under_project_heading() {
        let app = on_milestones();
        let out = render(&app, 120, 20);
        assert!(out.contains("Project: Roadmap"), "{out}");
        assert!(out.contains("▤ Bugs") && out.contains("▤ Backlog"), "{out}");
    }

    #[test]
    fn view_items_columns() {
        let app = on_view();
        let out = render(&app, 120, 20);
        assert!(out.contains("Roadmap › Bugs (2)"), "{out}");
        for want in [
            "In Progress",
            "#1613",
            "P1",
            "ann +1",
            "Crash on start",
            "#30 #31",
            "rep",
        ] {
            assert!(out.contains(want), "{want}\n{out}");
        }
    }

    #[test]
    fn count_shows_on_the_view_row_after_a_fetch() {
        let mut app = on_view();
        update(&mut app, code(KeyCode::Esc));
        assert!(render(&app, 120, 20).contains("2 items"));
    }

    #[test]
    fn keys_and_back() {
        let mut app = on_view();
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl(
            "https://github.com/o/a/issues/1613".into()
        )));
        let fx = update(&mut app, key('r'));
        let fx = [fx, tick(&mut app, std::time::Duration::from_millis(10))].concat();
        assert!(
            fx.contains(&Effect::FetchViewItems {
                repo: "o/a".into(),
                board: 7,
                view: 1,
                refresh: true
            }),
            "{fx:?}"
        );
        update(&mut app, code(KeyCode::Esc));
        assert!(app.milestones.view.is_none());
        assert!(render(&app, 120, 20).contains("Milestones (3)"));
    }

    #[test]
    fn edit_keys_use_the_issue() {
        let mut app = on_view();
        let fx = update(&mut app, key('L'));
        assert_eq!(
            fx,
            vec![Effect::LoadLabelChoices {
                item: ItemRef {
                    repo: "o/a".into(),
                    kind: ItemKindDto::Issue,
                    number: 1613,
                    milestone: Some("v2.1".into()),
                    labels: vec!["bug".into()],
                    parent: None,
                    blocked_by: Vec::new(),
                }
            }]
        );
    }

    #[test]
    fn footer_shows_key_hints() {
        let mut app = on_milestones();
        for _ in 0..3 {
            update(&mut app, key('j'));
        }
        update(&mut app, code(KeyCode::Enter));
        update(
            &mut app,
            Msg::ViewItems {
                repo: "o/a".into(),
                board: 7,
                view: 1,
                result: Ok(view_items()),
            },
        );
        let screen = render(&app, 120, 20);
        assert!(screen.contains("esc back"), "{screen}");
        assert!(!screen.contains("skipped"), "{screen}");
    }

    #[test]
    fn board_warning_row() {
        let mut app = on_milestones();
        let mut bv = board_views();
        bv.items.clear();
        let mut warning = board_warning("o/a");
        warning.message = "no scope".into();
        warning.hint = Some("gh auth refresh -s project".into());
        bv.warnings = vec![warning];
        update(&mut app, Msg::Loaded(Loaded::ProjectViews(bv)));
        let screen = render(&app, 120, 20);
        assert!(screen.contains("⚠"), "{screen}");
        assert!(screen.contains("gh auth refresh -s project"), "{screen}");
    }

    #[test]
    fn enter_on_view_item_opens_inspect_popup_with_actions() {
        let mut app = on_view();
        update(&mut app, code(KeyCode::Enter));
        let screen = render(&app, 120, 24);
        assert!(screen.contains("Issue o/a#1613"), "{screen}");
        assert!(screen.contains("launch"), "{screen}");
        assert!(screen.contains("milestone"), "{screen}");
        assert!(screen.contains("labels"), "{screen}");
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl(
            "https://github.com/o/a/issues/1613".into()
        )));
        assert!(app.modal.is_none());
    }
}
