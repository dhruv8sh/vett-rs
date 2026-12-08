//! PRs: open pull requests you authored and those awaiting your review, across projects.
//! One cursor runs over both sections; `o` opens the selected PR in the browser. The status
//! column is the PR's GitHub Projects board Status (`-` on no board); the reviews column is
//! its GitHub review status (see [`fmt::review_status_spans`]).

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::{Cell, Paragraph};
use vett_api::{ItemKindDto, ListDto, PullRequestDto, ReviewRequestDto, WarningDto};

use crate::app::{Action, App, Data};
use crate::effect::{Effect, ItemRef};
use crate::fmt;
use crate::msg::Resource;
use crate::views::item_edit;
use crate::views::milestones::STATUS_WIDTH;
use crate::widgets::filter::NO_MATCH;
use crate::widgets::{Filter, ListSelection, Nav, PaneId, SelectableTable, TableRow};

pub const SHOWN: &[Resource] = &[Resource::MyPrs, Resource::ReviewRequests];
pub const KEYS: &[(&str, &str)] = &[
    (
        "enter / v",
        "inspect PR status (conflicts, CI checks, reviews) before opening",
    ),
    ("o", "open the selected PR in the browser"),
    (
        "status",
        "the GitHub Projects board column (- on no board; colour from the board)",
    ),
    (
        "checks",
        "merge conflicts and CI rollup (red title when CI is failing)",
    ),
    (
        "reviews",
        "✔ approved, ✘ changes requested, ● reviews pending, – none requested; ✎ N comments",
    ),
    ("m", "set the selected PR's milestone (asks first)"),
    ("L", "add / remove the selected PR's labels (asks first)"),
    ("I", "new issue in the selected PR's repository"),
    ("K / J", "jump to the Mine / Review requested pane"),
];

/// Max PRs requested per stream (stream iterates in fast incremental waves until done).
pub const PAGE_SIZE: u32 = 500;

/// Streaming & pagination state for one PR list pane.
#[derive(Debug, Default)]
pub struct StreamStatus {
    pub streaming: bool,
    pub has_more: bool,
}

#[derive(Debug)]
pub struct PrsState {
    /// Over [`entries`]: mine first, then review requested.
    pub sel: ListSelection,
    /// Over both tables.
    pub filter: Filter,
    /// Page size for PR and review-request fetches; `M` adds [`PAGE_SIZE`].
    pub page_limit: u32,
    pub mine: StreamStatus,
    pub requested: StreamStatus,
}

impl Default for PrsState {
    fn default() -> Self {
        Self {
            sel: ListSelection::default(),
            filter: Filter::default(),
            page_limit: PAGE_SIZE,
            mine: StreamStatus::default(),
            requested: StreamStatus::default(),
        }
    }
}

/// A row of the PRs view.
#[derive(Debug, Clone, Copy)]
pub enum Entry<'a> {
    Mine(&'a PullRequestDto),
    Requested(&'a ReviewRequestDto),
}

impl Entry<'_> {
    pub fn url(&self) -> &str {
        match self {
            Self::Mine(pr) => &pr.url,
            Self::Requested(r) => &r.url,
        }
    }

    /// The PR as the milestone and label pickers need it.
    pub fn item(&self) -> ItemRef {
        let (repo, number, milestone, labels) = match self {
            Self::Mine(pr) => (&pr.repo, pr.number, &pr.milestone, &pr.labels),
            Self::Requested(r) => (&r.repo, r.number, &r.milestone, &r.labels),
        };
        ItemRef {
            repo: repo.clone(),
            kind: ItemKindDto::Pr,
            number,
            milestone: milestone.clone(),
            labels: labels.clone(),
        }
    }
}

fn items<T>(list: Option<&ListDto<T>>) -> &[T] {
    list.map_or(&[], |l| l.items.as_slice())
}

/// The review column of a requested PR.
fn review_text(r: &ReviewRequestDto) -> String {
    r.review
        .as_ref()
        .map_or(String::new(), |rv| format!("{} {}", rv.short_id, rv.state))
}

impl Entry<'_> {
    /// Whether `/` lets the PR through: its columns (but its relative age), board Status,
    /// labels and milestone.
    fn matches(&self, filter: &Filter) -> bool {
        let number = match self {
            Self::Mine(pr) => format!("#{}", pr.number),
            Self::Requested(r) => format!("#{}", r.number),
        };
        let mut fields: Vec<String> = vec![number];
        let (milestone, labels) = match self {
            Self::Mine(pr) => {
                fields.extend([
                    pr.repo.clone(),
                    pr.title.clone(),
                    (if pr.draft { "draft" } else { "ready" }).to_string(),
                    fmt::board_text(pr.board_status.as_ref()).to_string(),
                    fmt::checks_text(&pr.mergeable, pr.ci_status.as_ref()),
                    fmt::review_status_text(pr.review_status.as_ref()),
                    pr.head_ref.clone(),
                ]);
                (&pr.milestone, &pr.labels)
            }
            Self::Requested(r) => {
                fields.extend([
                    r.repo.clone(),
                    r.title.clone(),
                    r.author.clone(),
                    fmt::board_text(r.board_status.as_ref()).to_string(),
                    fmt::checks_text(&r.mergeable, r.ci_status.as_ref()),
                    fmt::review_status_text(r.review_status.as_ref()),
                    review_text(r),
                ]);
                (&r.milestone, &r.labels)
            }
        };
        fields.extend(milestone.iter().cloned());
        fields.extend(labels.iter().cloned());
        filter.matches(fields.iter().map(String::as_str))
    }
}

/// The rows the filter shows: mine, then review requested.
pub fn entries(app: &App) -> Vec<Entry<'_>> {
    let data: &Data = &app.data;
    items(data.my_prs.as_ref())
        .iter()
        .filter(|pr| app.matches_repo(&pr.repo))
        .map(Entry::Mine)
        .chain(
            items(data.review_requests.as_ref())
                .iter()
                .filter(|r| app.matches_project_or_repo(&r.project_id, &r.repo))
                .map(Entry::Requested),
        )
        .filter(|e| e.matches(&app.prs.filter))
        .collect()
}

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    match key.code {
        KeyCode::Char('K') => {
            let entries = entries(app);
            if entries.iter().any(|e| matches!(e, Entry::Mine(_))) {
                app.prs.sel.set_cursor(0, entries.len());
            }
            Some(Vec::new())
        }
        KeyCode::Char('J') => {
            let entries = entries(app);
            let mine_len = entries
                .iter()
                .filter(|e| matches!(e, Entry::Mine(_)))
                .count();
            if entries.len() > mine_len {
                app.prs.sel.set_cursor(mine_len, entries.len());
            }
            Some(Vec::new())
        }
        KeyCode::Enter | KeyCode::Char('v') => {
            inspect_selected(app);
            Some(Vec::new())
        }
        KeyCode::Char('o') => {
            let entries = entries(app);
            let url = app
                .prs
                .sel
                .selected(entries.len())
                .map(|i| entries[i].url().to_string());
            if let Some(url) = url {
                app.info(format!("opening {url}"));
                Some(vec![Effect::OpenUrl(url)])
            } else {
                app.info("no PR selected");
                Some(Vec::new())
            }
        }
        KeyCode::Char('m') => {
            let item = selected_item(app);
            Some(item_edit::pick_milestone(app, item))
        }
        KeyCode::Char('L') => {
            let item = selected_item(app);
            Some(item_edit::pick_labels(app, item))
        }
        KeyCode::Char('I') => {
            let Some(item) = selected_item(app) else {
                app.info("no PR selected: its repository gets the issue");
                return Some(Vec::new());
            };
            Some(super::author::open_issue(app, &item.repo, None, None))
        }
        _ => None,
    }
}

fn inspect_selected(app: &mut App) {
    let entries = entries(app);
    let Some(entry) = app.prs.sel.selected(entries.len()).map(|i| entries[i]) else {
        app.info("no PR selected");
        return;
    };
    let (dialog, url) = match entry {
        Entry::Mine(pr) => (
            fmt::inspect_pr_dialog(
                &pr.repo,
                pr.number,
                &pr.title,
                &pr.author,
                &pr.head_ref,
                &pr.base_ref,
                pr.draft,
                &pr.updated_at,
                app.wall,
                &pr.mergeable,
                pr.ci_status.as_ref(),
                pr.review_status.as_ref(),
                pr.board_status.as_ref(),
                &pr.url,
            ),
            pr.url.clone(),
        ),
        Entry::Requested(r) => (
            fmt::inspect_pr_dialog(
                &r.repo,
                r.number,
                &r.title,
                &r.author,
                &r.head_ref,
                &r.base_ref,
                r.is_draft,
                &r.updated_at,
                app.wall,
                &r.mergeable,
                r.ci_status.as_ref(),
                r.review_status.as_ref(),
                r.board_status.as_ref(),
                &r.url,
            ),
            r.url.clone(),
        ),
    };
    app.confirm(dialog, Action::OpenUrls(vec![url]));
}

fn selected_item(app: &App) -> Option<ItemRef> {
    let entries = entries(app);
    app.prs
        .sel
        .selected(entries.len())
        .map(|i| entries[i].item())
}

pub fn nav(app: &mut App, nav: Nav) {
    let len = entries(app).len();
    app.prs.sel.nav(nav, len);
}

impl Entry<'_> {
    /// A stable key for the cursor.
    pub fn key(&self) -> String {
        match self {
            Self::Mine(pr) => format!("mine {}", pr.url),
            Self::Requested(r) => format!("requested {}", r.url),
        }
    }
}

pub fn on_loaded(app: &mut App) {
    let keys: Vec<String> = entries(app).iter().map(Entry::key).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.prs.sel.follow(&keys);
}

/// Remembers the highlighted PR so a refetch keeps the cursor on it.
pub fn remember(app: &mut App) {
    let entries = entries(app);
    let key = app
        .prs
        .sel
        .selected(entries.len())
        .map(|i| entries[i].key());
    app.prs.sel.remember(key.as_deref());
}

/// The warnings about repositories that could not be listed (a board Status failure is
/// said in the status line instead).
pub fn repo_warnings(warnings: &[WarningDto]) -> impl Iterator<Item = &WarningDto> {
    warnings.iter().filter(|w| !w.board)
}

fn title(
    name: &str,
    list: Option<&ListDto<impl Sized>>,
    shown: usize,
    filter: &Filter,
    streaming: bool,
    has_more: bool,
) -> String {
    let warned = list.map_or(0, |l| repo_warnings(&l.warnings).count());
    let tail = if streaming {
        " · streaming…"
    } else if has_more {
        " · capped"
    } else {
        ""
    };
    match list {
        None if streaming => format!(" {name} (streaming…){} ", filter.suffix()),
        None => format!(" {name}{} ", filter.suffix()),
        Some(l) if warned == 0 => format!(
            " {name} ({}{tail}){} ",
            filter.count(shown, l.items.len()),
            filter.suffix()
        ),
        Some(l) => format!(
            " {name} ({}, {warned} warning{}{tail}){} ",
            filter.count(shown, l.items.len()),
            if warned == 1 { "" } else { "s" },
            filter.suffix()
        ),
    }
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let data = &app.data;
    let shown = entries(app);
    let mine: Vec<&PullRequestDto> = shown
        .iter()
        .filter_map(|e| match e {
            Entry::Mine(pr) => Some(*pr),
            Entry::Requested(_) => None,
        })
        .collect();
    let requested: Vec<&ReviewRequestDto> = shown
        .iter()
        .filter_map(|e| match e {
            Entry::Requested(r) => Some(*r),
            Entry::Mine(_) => None,
        })
        .collect();
    let cursor = app.prs.sel.selected(shown.len());
    let warnings: Vec<&WarningDto> = data
        .my_prs
        .iter()
        .flat_map(|l| repo_warnings(&l.warnings))
        .chain(
            data.review_requests
                .iter()
                .flat_map(|l| repo_warnings(&l.warnings)),
        )
        .collect();
    let warn_h = u16::try_from(warnings.len().min(3)).unwrap_or(3);
    let [top, bottom, warn] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Fill(1),
        Constraint::Length(warn_h),
    ])
    .areas(area);
    draw_mine(app, &mine, requested.len(), cursor, frame, top);
    let requested_cursor = cursor.and_then(|c| c.checked_sub(mine.len()));
    draw_requested(app, &requested, requested_cursor, mine.len(), frame, bottom);

    let lines: Vec<Line> = warnings
        .iter()
        .take(3)
        .map(|w| Line::from(format!("⚠ {}: {}", w.repo, w.message)).yellow())
        .collect();
    frame.render_widget(Paragraph::new(lines), warn);
}

/// Fits `✘ changes, ✎ 99`.
const REVIEWS_WIDTH: u16 = 17;
/// Fits `conflict ✘ CI`.
pub const CHECKS_WIDTH: u16 = 13;

fn reviews_cell(status: Option<&vett_api::ReviewStatusDto>) -> Cell<'static> {
    Cell::from(Line::from(fmt::review_status_spans(status)))
}

fn checks_cell(mergeable: &str, ci: Option<&vett_api::CiStatusDto>) -> Cell<'static> {
    Cell::from(Line::from(fmt::checks_spans(mergeable, ci)))
}

/// The PRs you authored; `cursor` when it is on one of them.
fn draw_mine(
    app: &App,
    mine: &[&PullRequestDto],
    requested_len: usize,
    cursor: Option<usize>,
    frame: &mut Frame,
    area: Rect,
) {
    let (data, filter) = (&app.data, &app.prs.filter);
    let mine_rows = mine
        .iter()
        .map(|pr| {
            let failing = fmt::is_ci_failing(pr.ci_status.as_ref());
            let num_cell = Cell::from(format!("#{}", pr.number));
            let title_cell = Cell::from(pr.title.as_str());
            let (num_cell, title_cell) = if failing {
                (num_cell.red(), title_cell.red())
            } else {
                (num_cell, title_cell)
            };
            TableRow::new(
                pr.url.clone(),
                [
                    Cell::from(pr.repo.as_str()),
                    num_cell,
                    title_cell,
                    Cell::from(if pr.draft { "draft" } else { "ready" }),
                    Cell::from(fmt::board_span(pr.board_status.as_ref())),
                    checks_cell(&pr.mergeable, pr.ci_status.as_ref()),
                    reviews_cell(pr.review_status.as_ref()),
                    Cell::from(pr.head_ref.as_str()),
                    Cell::from(fmt::age(&pr.updated_at, app.wall)),
                ],
            )
        })
        .collect();
    SelectableTable::new(
        title(
            "Mine",
            data.my_prs.as_ref(),
            mine.len(),
            filter,
            app.prs.mine.streaming,
            app.prs.mine.has_more,
        ),
        &[
            "repo", "#", "title", "", "status", "checks", "reviews", "branch", "updated",
        ],
        vec![
            Constraint::Fill(1),
            Constraint::Length(6),
            Constraint::Fill(3),
            Constraint::Length(5),
            Constraint::Length(STATUS_WIDTH),
            Constraint::Length(CHECKS_WIDTH),
            Constraint::Length(REVIEWS_WIDTH),
            Constraint::Fill(1),
            Constraint::Length(7),
        ],
        mine_rows,
    )
    .cursor(cursor.filter(|c| *c < mine.len()))
    .focused((mine.is_empty() && requested_len == 0) || cursor.is_some_and(|c| c < mine.len()))
    .record(&app.hits, PaneId::Prs, 0)
    .empty(if data.my_prs.is_none() || app.prs.mine.streaming {
        "loading…"
    } else if filter.is_active() {
        NO_MATCH
    } else {
        "no open PRs of yours"
    })
    .render(frame, area);
}

/// The PRs awaiting your review, numbered on from `base` in the PRs cursor.
fn draw_requested(
    app: &App,
    requested: &[&ReviewRequestDto],
    cursor: Option<usize>,
    base: usize,
    frame: &mut Frame,
    area: Rect,
) {
    let (data, filter) = (&app.data, &app.prs.filter);
    let requested_rows = requested
        .iter()
        .map(|r| {
            let review = review_text(r);
            let failing = fmt::is_ci_failing(r.ci_status.as_ref());
            let num_cell = Cell::from(format!("#{}", r.number));
            let title_cell = Cell::from(r.title.as_str());
            let (num_cell, title_cell) = if failing {
                (num_cell.red(), title_cell.red())
            } else {
                (num_cell, title_cell)
            };
            TableRow::new(
                r.url.clone(),
                [
                    Cell::from(r.repo.as_str()),
                    num_cell,
                    title_cell,
                    Cell::from(fmt::board_span(r.board_status.as_ref())),
                    checks_cell(&r.mergeable, r.ci_status.as_ref()),
                    reviews_cell(r.review_status.as_ref()),
                    Cell::from(r.author.as_str()),
                    Cell::from(fmt::age(&r.updated_at, app.wall)),
                    Cell::from(review),
                ],
            )
        })
        .collect();
    SelectableTable::new(
        title(
            "Review requested",
            data.review_requests.as_ref(),
            requested.len(),
            filter,
            app.prs.requested.streaming,
            app.prs.requested.has_more,
        ),
        &[
            "repo", "#", "title", "status", "checks", "reviews", "author", "updated", "review",
        ],
        vec![
            Constraint::Fill(1),
            Constraint::Length(6),
            Constraint::Fill(3),
            Constraint::Length(STATUS_WIDTH),
            Constraint::Length(CHECKS_WIDTH),
            Constraint::Length(REVIEWS_WIDTH),
            Constraint::Length(12),
            Constraint::Length(7),
            Constraint::Length(18),
        ],
        requested_rows,
    )
    .cursor(cursor)
    .focused(cursor.is_some())
    .record(&app.hits, PaneId::Prs, base)
    .empty(
        if data.review_requests.is_none() || app.prs.requested.streaming {
            "loading…"
        } else if filter.is_active() {
            NO_MATCH
        } else {
            "no PRs awaiting your review"
        },
    )
    .render(frame, area);
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color;

    use super::*;
    use crate::app::update;
    use crate::msg::{Loaded, Msg};
    use crate::testutil::*;

    fn on_prs() -> App {
        let mut app = app();
        update(&mut app, key('3'));
        update(&mut app, Msg::Loaded(Loaded::MyPrs(my_prs())));
        update(&mut app, Msg::Loaded(Loaded::ReviewRequests(requests())));
        app
    }

    #[test]
    fn o_opens_the_selected_pr_across_sections() {
        let mut app = on_prs();
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/a/pull/1".into())));
        update(&mut app, key('j'));
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/b/pull/7".into())));
        update(&mut app, key('j'));
        update(&mut app, key('j'));
        assert_eq!(app.prs.sel.cursor(), 2);
    }

    #[test]
    fn o_with_nothing_loaded_says_so() {
        let mut app = app();
        update(&mut app, key('3'));
        let fx = update(&mut app, key('o'));
        assert!(!fx.iter().any(|e| matches!(e, Effect::OpenUrl(_))));
    }

    #[test]
    fn renders_both_sections_and_warnings() {
        let app = on_prs();
        let screen = render(&app, 120, 24);
        assert!(screen.contains("Mine (1)"), "{screen}");
        assert!(screen.contains("Review requested (2, 1 warning)"));
        assert!(screen.contains("Add a thing"));
        assert!(screen.contains("Fix the bug"));
        assert!(screen.contains("rev00001 drafted"));
        assert!(screen.contains("o/c: gh failed"));
    }

    #[test]
    fn both_sections_show_the_board_status_in_its_colour_at_120_columns() {
        let app = on_prs();
        let buffer = render_buffer(&app, 120, 24);
        assert_eq!(fg_of(&buffer, "In Review"), Color::Magenta);
        assert_eq!(fg_of(&buffer, "Backlog"), Color::Green);
        let screen = render(&app, 120, 24);
        let mine = screen.lines().find(|l| l.contains("Add a thing")).unwrap();
        for text in ["o/a", "#1", "ready", "In Review", "add-thing", "1h"] {
            assert!(mine.contains(text), "{text}: {mine}");
        }
        let fixed = screen.lines().find(|l| l.contains("Fix the bug")).unwrap();
        for text in ["o/b", "#7", "Backlog", "bob", "rev00001 drafted"] {
            assert!(fixed.contains(text), "{text}: {fixed}");
        }
        let other = screen.lines().find(|l| l.contains("Another one")).unwrap();
        assert!(other.contains(" - "), "on no board: {other}");
    }

    #[test]
    fn the_filter_matches_the_board_status() {
        let mut app = on_prs();
        update(&mut app, key('/'));
        type_text(&mut app, "in review");
        let shown: Vec<String> = entries(&app).iter().map(Entry::key).collect();
        assert_eq!(shown, ["mine https://github.com/o/a/pull/1"]);
        update(&mut app, code(crossterm::event::KeyCode::Esc));
        update(&mut app, key('/'));
        type_text(&mut app, "backlog");
        let shown: Vec<String> = entries(&app).iter().map(Entry::key).collect();
        assert_eq!(shown, ["requested https://github.com/o/b/pull/7"]);
    }

    #[test]
    fn a_board_warning_goes_to_the_status_line_once_not_the_pane() {
        let mut app = app();
        update(&mut app, key('3'));
        let mut mine = my_prs();
        mine.items[0].board_status = None;
        mine.warnings = vec![board_warning("o/a")];
        let mut reqs = requests();
        reqs.items[0].board_status = None;
        reqs.warnings.push(board_warning("o/b"));
        update(&mut app, Msg::Loaded(Loaded::MyPrs(mine)));
        let said = app.status.clone().unwrap();
        assert!(
            said.text.contains("⚠ o/a: board status unavailable"),
            "{said:?}"
        );
        update(&mut app, Msg::Loaded(Loaded::ReviewRequests(reqs)));
        assert_eq!(app.status, Some(said), "one warning, not one per list");
        let screen = render(&app, 120, 24);
        assert!(screen.contains("Mine (1)"), "{screen}");
        assert!(
            screen.contains("Review requested (2, 1 warning)"),
            "{screen}"
        );
        assert!(screen.contains("o/c: gh failed"), "{screen}");
        assert!(!screen.contains("⚠ o/b"), "{screen}");
        let mine = screen.lines().find(|l| l.contains("Add a thing")).unwrap();
        assert!(mine.contains("ready") && mine.contains(" - "), "{mine}");
    }

    #[test]
    fn the_reviews_column_shows_the_status_and_comments_in_colour() {
        let app = on_prs();
        let buffer = render_buffer(&app, 140, 24);
        assert_eq!(fg_of(&buffer, "✔ approved"), Color::Green);
        assert_eq!(fg_of(&buffer, "✎ 2"), Color::Cyan);
        assert_eq!(fg_of(&buffer, "✘ changes"), Color::Red);
        let screen = render(&app, 140, 24);
        let mine = screen.lines().find(|l| l.contains("Add a thing")).unwrap();
        assert!(mine.contains("✔ approved, ✎ 2"), "{mine}");
        let other = screen.lines().find(|l| l.contains("Another one")).unwrap();
        assert!(other.contains("–"), "unknown shows a dash: {other}");
    }

    #[test]
    fn renders_loading_before_data() {
        let mut app = app();
        update(&mut app, key('3'));
        let screen = render(&app, 100, 20);
        assert!(screen.contains("loading…"), "{screen}");
    }

    #[test]
    fn conflict_badge_and_ci_failure_highlight_row_red() {
        let mut app = app();
        update(&mut app, key('3'));
        let mut prs = my_prs();
        prs.items[0].mergeable = "conflicting".into();
        prs.items[0].ci_status = Some(vett_api::CiStatusDto {
            state: Some("failure".into()),
            failed: vec![vett_api::CiCheckDto {
                name: "rustfmt".into(),
                state: "failure".into(),
                detail: "diff found".into(),
                url: None,
            }],
            total: 2,
            pending: 0,
        });
        update(&mut app, Msg::Loaded(Loaded::MyPrs(prs)));
        let buffer = render_buffer(&app, 140, 24);
        assert_eq!(fg_of(&buffer, "conflict"), Color::Red);
        assert_eq!(fg_of(&buffer, "✘ CI"), Color::Red);
        assert_eq!(fg_of(&buffer, "Add a thing"), Color::Red);
        assert_eq!(fg_of(&buffer, "#1"), Color::Red);
    }

    #[test]
    fn enter_inspects_conflicts_ci_and_reviews_before_opening() {
        let mut app = app();
        update(&mut app, key('3'));
        let mut prs = my_prs();
        prs.items[0].mergeable = "conflicting".into();
        prs.items[0].ci_status = Some(vett_api::CiStatusDto {
            state: Some("failure".into()),
            failed: vec![vett_api::CiCheckDto {
                name: "unit-tests".into(),
                state: "failure".into(),
                detail: String::new(),
                url: None,
            }],
            total: 1,
            pending: 0,
        });
        if let Some(rs) = prs.items[0].review_status.as_mut() {
            rs.status = "changes_requested".into();
            rs.changes_requested_by = vec!["alice".into()];
        }
        update(&mut app, Msg::Loaded(Loaded::MyPrs(prs)));

        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.is_empty(),
            "Enter must show inspect modal first, not open"
        );
        let screen = render(&app, 100, 30);
        assert!(screen.contains("conflict"), "{screen}");
        assert!(screen.contains("unit-tests"), "{screen}");
        assert!(screen.contains("alice"), "{screen}");

        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/a/pull/1".into())));
    }

    #[test]
    fn focus_modal_selects_repos_and_renders_header_bar() {
        let mut app = app();
        update(
            &mut app,
            Msg::Loaded(Loaded::Projects(vec![
                vett_api::ProjectDto {
                    id: "focus-1".into(),
                    name: "a".into(),
                    root: "/tmp/a".into(),
                    repo: "o/a".into(),
                    default_branch: "main".into(),
                    registered_at: "2026-01-01T00:00:00Z".into(),
                },
                vett_api::ProjectDto {
                    id: "focus-2".into(),
                    name: "b".into(),
                    root: "/tmp/b".into(),
                    repo: "o/b".into(),
                    default_branch: "main".into(),
                    registered_at: "2026-01-01T00:00:00Z".into(),
                },
            ])),
        );
        update(&mut app, key('3'));
        update(&mut app, Msg::Loaded(Loaded::MyPrs(my_prs())));
        update(&mut app, Msg::Loaded(Loaded::ReviewRequests(requests())));

        // Default: all projects shown, no Focus line above tabs.
        let before = render(&app, 120, 24);
        assert!(!before.contains("Focus:"), "{before}");

        // Open Focus modal with `F`, toggle first repo (`o/a`), press Enter.
        update(&mut app, key('F'));
        assert!(matches!(
            app.modal,
            Some(crate::app::Modal::FocusProjects(_))
        ));
        update(&mut app, key(' '));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(app.focused_projects, vec!["focus-1".to_string()]);

        let after = render(&app, 120, 24);
        assert!(after.contains("Focus: o/a"), "{after}");
        assert!(after.contains("Add a thing"), "{after}");
        assert!(!after.contains("Fix the bug"), "o/b should be filtered out");

        // Clearing selection returns to All and hides the Focus line.
        update(&mut app, key('F'));
        update(&mut app, key('c'));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(app.focused_projects, Vec::<String>::new());
        let cleared = render(&app, 120, 24);
        assert!(!cleared.contains("Focus:"), "{cleared}");
        assert!(cleared.contains("Fix the bug"), "{cleared}");
    }

    #[test]
    fn stream_merges_waves_incrementally_until_done() {
        let mut app = app();
        update(&mut app, key('3'));
        let fx = [Effect::Fetch(Resource::MyPrs)];
        let opts = app.prepare_fetch_for(&fx[0]);
        assert!(app.prs.mine.streaming);

        let mut p1 = my_prs().items.into_iter().next().unwrap();
        p1.repo = "o/fast".into();
        p1.title = "Fast PR".into();
        p1.updated_at = "2026-04-01T10:00:00Z".into();

        let mut p2 = p1.clone();
        p2.repo = "o/slow".into();
        p2.title = "Slow PR".into();
        p2.number = 2;
        p2.url = "https://github.com/o/slow/pull/2".into();
        p2.updated_at = "2026-04-02T10:00:00Z".into();

        // Wave 1 from o/fast renders immediately without waiting for o/slow.
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts.prs_seq,
                result: Ok(vett_api::StreamFrameDto::Batch {
                    repo: "o/fast".into(),
                    items: vec![p1.clone()],
                    warnings: vec![],
                }),
            },
        );
        let mid = render(&app, 120, 24);
        assert!(mid.contains("Fast PR"), "{mid}");
        assert!(mid.contains("streaming"), "{mid}");

        // Wave 2 for o/fast replaces its earlier wave with the complete list, plus o/slow arrives.
        let mut p1_extra = p1.clone();
        p1_extra.number = 3;
        p1_extra.title = "Wave2 PR".into();
        p1_extra.url = "https://github.com/o/fast/pull/3".into();
        p1_extra.updated_at = "2026-04-03T10:00:00Z".into();
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts.prs_seq,
                result: Ok(vett_api::StreamFrameDto::Batch {
                    repo: "o/fast".into(),
                    items: vec![p1_extra, p1],
                    warnings: vec![],
                }),
            },
        );
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts.prs_seq,
                result: Ok(vett_api::StreamFrameDto::Batch {
                    repo: "o/slow".into(),
                    items: vec![p2],
                    warnings: vec![],
                }),
            },
        );
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts.prs_seq,
                result: Ok(vett_api::StreamFrameDto::Done { has_more: false }),
            },
        );
        assert!(!app.prs.mine.streaming);
        assert!(!app.prs.mine.has_more);
        let done = render(&app, 120, 24);
        assert!(done.contains("Wave2 PR"), "{done}");
        assert!(done.contains("Slow PR"), "{done}");
        assert!(done.contains("Mine (3)"), "{done}");
    }

    #[test]
    fn empty_streaming_batch_stays_loading_and_down_never_fetches() {
        let mut app = app();
        update(&mut app, key('3'));
        let fx = [Effect::Fetch(Resource::MyPrs)];
        let opts = app.prepare_fetch_for(&fx[0]);

        // An empty first repo while streaming must stay in "loading…", never flashing "no open PRs".
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts.prs_seq,
                result: Ok(vett_api::StreamFrameDto::Batch {
                    repo: "o/empty".into(),
                    items: vec![],
                    warnings: vec![],
                }),
            },
        );
        let screen = render(&app, 120, 24);
        assert!(screen.contains("loading…"), "{screen}");
        assert!(!screen.contains("no open PRs of yours"), "{screen}");

        let p = my_prs().items.into_iter().next().unwrap();
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts.prs_seq,
                result: Ok(vett_api::StreamFrameDto::Batch {
                    repo: p.repo.clone(),
                    items: vec![p],
                    warnings: vec![],
                }),
            },
        );
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts.prs_seq,
                result: Ok(vett_api::StreamFrameDto::Done { has_more: true }),
            },
        );
        let screen = render(&app, 120, 24);
        assert!(screen.contains("[F] focus"), "{screen}");

        // Scrolling with Down / PageDown must never trigger a network fetch.
        let fx = update(&mut app, code(KeyCode::Down));
        assert!(fx.is_empty(), "scrolling must not fetch: {fx:?}");
    }

    #[test]
    fn down_scrolls_long_mine_table_past_viewport() {
        let mut app = app();
        update(&mut app, key('3'));
        let template = my_prs().items.into_iter().next().unwrap();
        let items: Vec<_> = (1..=15)
            .map(|n| {
                let mut p = template.clone();
                p.number = n;
                p.title = format!("PR item {n:02}");
                p.url = format!("https://github.com/o/a/pull/{n}");
                p
            })
            .collect();
        update(
            &mut app,
            Msg::Loaded(Loaded::MyPrs(ListDto {
                items,
                warnings: vec![],
            })),
        );
        // At height 20, top pane shows ~6 rows; PR item 12 is initially off-screen.
        let before = render(&app, 120, 20);
        assert!(!before.contains("PR item 12"), "{before}");
        for _ in 0..11 {
            update(&mut app, code(KeyCode::Down));
        }
        let after = render(&app, 120, 20);
        assert!(after.contains("PR item 12"), "{after}");
    }

    #[test]
    fn prs_focus_border_and_kj_switch_between_upper_and_lower_panes() {
        let mut app = on_prs();
        // Cursor starts on top pane (Mine).
        let buf = render_buffer(&app, 120, 24);
        assert_eq!(fg_of(&buf, "Mine (1)"), Color::Cyan);
        assert_ne!(fg_of(&buf, "Review requested (2, 1 warning)"), Color::Cyan);

        // `J` jumps focus to bottom pane (Review requested).
        update(&mut app, key('J'));
        let buf = render_buffer(&app, 120, 24);
        assert_ne!(fg_of(&buf, "Mine (1)"), Color::Cyan);
        assert_eq!(fg_of(&buf, "Review requested (2, 1 warning)"), Color::Cyan);

        // `K` jumps focus back to top pane (Mine).
        update(&mut app, key('K'));
        let buf = render_buffer(&app, 120, 24);
        assert_eq!(fg_of(&buf, "Mine (1)"), Color::Cyan);
    }
}
