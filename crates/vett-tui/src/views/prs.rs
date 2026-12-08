//! PRs: your open pull requests across projects (review requests are on the Reviews tab,
//! where they can be started); `o` opens the selected PR in the browser. The status column
//! is the PR's GitHub Projects board Status (`-` on no board); the reviews column shows only
//! what needs your action (see [`fmt::needs_action_spans`]), and `enter` the full status.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::{Cell, Paragraph};
use vett_api::{ItemKindDto, ListDto, PullRequestDto, WarningDto};

use crate::app::{Action, App};
use crate::effect::{Effect, ItemRef};
use crate::fmt;
use crate::msg::Resource;
use crate::views::item_edit;
use crate::views::milestones::STATUS_WIDTH;
use crate::widgets::filter::NO_MATCH;
use crate::widgets::{Filter, ListSelection, Nav, PaneId, SelectableTable, TableRow};

pub const SHOWN: &[Resource] = &[Resource::MyPrs];
pub const KEYS: &[(&str, &str)] = &[
    (
        "enter / v",
        "inspect PR status (conflicts, CI checks, all reviews) before opening",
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
        "what needs your action: ✘ who requested changes, ✎ N unresolved threads; blank when nothing",
    ),
    ("m", "set the selected PR's milestone (asks first)"),
    ("L", "add / remove the selected PR's labels (asks first)"),
    ("I", "new issue in the selected PR's repository"),
];

/// Max PRs requested per stream (stream iterates in fast incremental waves until done).
pub const PAGE_SIZE: u32 = 500;

/// Streaming & pagination state for one PR list.
#[derive(Debug, Default)]
pub struct StreamStatus {
    pub streaming: bool,
    pub has_more: bool,
}

#[derive(Debug)]
pub struct PrsState {
    /// Over [`entries`].
    pub sel: ListSelection,
    pub filter: Filter,
    /// Page size for PR and review-request fetches; `M` adds [`PAGE_SIZE`].
    pub page_limit: u32,
    pub mine: StreamStatus,
    /// The review requests stream (shown on the Reviews tab).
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

/// The PR as the milestone and label pickers need it.
fn item(pr: &PullRequestDto) -> ItemRef {
    ItemRef {
        repo: pr.repo.clone(),
        kind: ItemKindDto::Pr,
        number: pr.number,
        milestone: pr.milestone.clone(),
        labels: pr.labels.clone(),
    }
}

/// Whether `/` lets the PR through: its columns (but its relative age), board Status,
/// labels and milestone.
fn matches(pr: &PullRequestDto, filter: &Filter) -> bool {
    let mut fields: Vec<String> = vec![
        format!("#{}", pr.number),
        pr.repo.clone(),
        pr.title.clone(),
        (if pr.draft { "draft" } else { "ready" }).to_string(),
        fmt::board_text(pr.board_status.as_ref()).to_string(),
        fmt::checks_text(&pr.mergeable, pr.ci_status.as_ref()),
        fmt::needs_action_text(pr.review_status.as_ref(), pr.unresolved_threads),
        pr.head_ref.clone(),
    ];
    fields.extend(pr.milestone.iter().cloned());
    fields.extend(pr.labels.iter().cloned());
    filter.matches(fields.iter().map(String::as_str))
}

/// The rows the filter shows.
pub fn entries(app: &App) -> Vec<&PullRequestDto> {
    app.data
        .my_prs
        .as_ref()
        .map_or(&[][..], |l| l.items.as_slice())
        .iter()
        .filter(|pr| app.matches_repo(&pr.repo))
        .filter(|pr| matches(pr, &app.prs.filter))
        .collect()
}

fn selected(app: &App) -> Option<&PullRequestDto> {
    let entries = entries(app);
    app.prs.sel.selected(entries.len()).map(|i| entries[i])
}

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    match key.code {
        KeyCode::Enter | KeyCode::Char('v') => {
            inspect_selected(app);
            Some(Vec::new())
        }
        KeyCode::Char('o') => {
            if let Some(url) = selected(app).map(|pr| pr.url.clone()) {
                app.info(format!("opening {url}"));
                Some(vec![Effect::OpenUrl(url)])
            } else {
                app.info("no PR selected");
                Some(Vec::new())
            }
        }
        KeyCode::Char('m') => {
            let item = selected(app).map(item);
            Some(item_edit::pick_milestone(app, item))
        }
        KeyCode::Char('L') => {
            let item = selected(app).map(item);
            Some(item_edit::pick_labels(app, item))
        }
        KeyCode::Char('I') => {
            let Some(item) = selected(app).map(item) else {
                app.info("no PR selected: its repository gets the issue");
                return Some(Vec::new());
            };
            Some(super::author::open_issue(app, &item.repo, None, None))
        }
        _ => None,
    }
}

fn inspect_selected(app: &mut App) {
    let Some(pr) = selected(app) else {
        app.info("no PR selected");
        return;
    };
    let dialog = fmt::inspect_pr_dialog(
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
    );
    let url = pr.url.clone();
    app.confirm(dialog, Action::OpenUrls(vec![url]));
}

pub fn nav(app: &mut App, nav: Nav) {
    let len = entries(app).len();
    app.prs.sel.nav(nav, len);
}

/// A stable key for the cursor.
fn cursor_key(pr: &PullRequestDto) -> String {
    format!("mine {}", pr.url)
}

pub fn on_loaded(app: &mut App) {
    let keys: Vec<String> = entries(app).into_iter().map(cursor_key).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.prs.sel.follow(&keys);
}

/// Remembers the highlighted PR so a refetch keeps the cursor on it.
pub fn remember(app: &mut App) {
    let key = selected(app).map(cursor_key);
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

/// Fits `✘ alice +1, ✎ 99`.
const REVIEWS_WIDTH: u16 = 17;
/// Fits `conflict ✘ CI`.
pub const CHECKS_WIDTH: u16 = 13;

fn checks_cell(mergeable: &str, ci: Option<&vett_api::CiStatusDto>) -> Cell<'static> {
    Cell::from(Line::from(fmt::checks_spans(mergeable, ci)))
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let (data, filter) = (&app.data, &app.prs.filter);
    let mine = entries(app);
    let cursor = app.prs.sel.selected(mine.len());
    let warnings: Vec<&WarningDto> = data
        .my_prs
        .iter()
        .flat_map(|l| repo_warnings(&l.warnings))
        .collect();
    let warn_h = u16::try_from(warnings.len().min(3)).unwrap_or(3);
    let [table, warn] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(warn_h)]).areas(area);
    let rows = mine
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
                    Cell::from(Line::from(fmt::needs_action_spans(
                        pr.review_status.as_ref(),
                        pr.unresolved_threads,
                    ))),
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
        rows,
    )
    .cursor(cursor)
    .focused(true)
    .record(&app.hits, PaneId::Prs, 0)
    .empty(if data.my_prs.is_none() || app.prs.mine.streaming {
        "loading…"
    } else if filter.is_active() {
        NO_MATCH
    } else {
        "no open PRs of yours"
    })
    .render(frame, table);

    let lines: Vec<Line> = warnings
        .iter()
        .take(3)
        .map(|w| Line::from(format!("⚠ {}: {}", w.repo, w.message)).yellow())
        .collect();
    frame.render_widget(Paragraph::new(lines), warn);
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color;

    use super::*;
    use crate::app::update;
    use crate::msg::{Loaded, Msg};
    use crate::testutil::*;

    /// Mine: `o/a#1` (approved, 2 unresolved threads, In Review), `o/b#7` (changes requested
    /// by alice, on no board), `o/c#9` (approved, no threads).
    fn three_prs() -> ListDto<PullRequestDto> {
        let mut list = my_prs();
        let mut changes = list.items[0].clone();
        changes.repo = "o/b".into();
        changes.number = 7;
        changes.title = "Fix the bug".into();
        changes.url = "https://github.com/o/b/pull/7".into();
        changes.board_status = None;
        changes.unresolved_threads = Some(0);
        changes.review_status = Some(vett_api::ReviewStatusDto {
            status: "changes_requested".into(),
            comments: 3,
            changes_requested_by: vec!["alice".into()],
            approved_by: Vec::new(),
            pending_from: Vec::new(),
        });
        let mut quiet = list.items[0].clone();
        quiet.repo = "o/c".into();
        quiet.number = 9;
        quiet.title = "Another one".into();
        quiet.url = "https://github.com/o/c/pull/9".into();
        quiet.board_status = None;
        quiet.unresolved_threads = Some(0);
        list.items.extend([changes, quiet]);
        list
    }

    fn on_prs() -> App {
        let mut app = app();
        update(&mut app, key('3'));
        update(&mut app, Msg::Loaded(Loaded::MyPrs(three_prs())));
        app
    }

    fn shown(app: &App) -> Vec<String> {
        entries(app).into_iter().map(cursor_key).collect()
    }

    #[test]
    fn o_opens_the_selected_pr() {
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
    fn shows_only_my_prs_not_review_requests() {
        let mut app = on_prs();
        update(&mut app, Msg::Loaded(Loaded::ReviewRequests(requests())));
        let screen = render(&app, 120, 24);
        assert!(screen.contains("Mine (3)"), "{screen}");
        assert!(!screen.contains("Review requested"), "{screen}");
        assert!(!screen.contains("rev00001"), "{screen}");
        assert_eq!(shown(&app).len(), 3);
    }

    #[test]
    fn renders_my_repo_warnings_under_the_table() {
        let mut app = app();
        update(&mut app, key('3'));
        let mut mine = my_prs();
        mine.warnings.push(WarningDto {
            repo: "o/c".into(),
            code: vett_api::ErrorCode::Internal,
            message: "gh failed".into(),
            hint: None,
            board: false,
        });
        update(&mut app, Msg::Loaded(Loaded::MyPrs(mine)));
        let screen = render(&app, 120, 24);
        assert!(screen.contains("Mine (1, 1 warning)"), "{screen}");
        assert!(screen.contains("o/c: gh failed"), "{screen}");
    }

    #[test]
    fn shows_the_board_status_in_its_colour_at_120_columns() {
        let app = on_prs();
        let buffer = render_buffer(&app, 120, 24);
        assert_eq!(fg_of(&buffer, "In Review"), Color::Magenta);
        let screen = render(&app, 120, 24);
        let mine = screen.lines().find(|l| l.contains("Add a thing")).unwrap();
        for text in ["o/a", "#1", "ready", "In Review", "add-thing", "1h"] {
            assert!(mine.contains(text), "{text}: {mine}");
        }
        let other = screen.lines().find(|l| l.contains("Another one")).unwrap();
        assert!(other.contains(" - "), "on no board: {other}");
    }

    #[test]
    fn the_filter_matches_the_board_status_and_what_needs_action() {
        let mut app = on_prs();
        update(&mut app, key('/'));
        type_text(&mut app, "in review");
        assert_eq!(shown(&app), ["mine https://github.com/o/a/pull/1"]);
        update(&mut app, code(KeyCode::Esc));
        update(&mut app, key('/'));
        type_text(&mut app, "alice");
        assert_eq!(shown(&app), ["mine https://github.com/o/b/pull/7"]);
    }

    #[test]
    fn a_board_warning_goes_to_the_status_line_once_not_the_pane() {
        let mut app = app();
        update(&mut app, key('3'));
        let mut mine = my_prs();
        mine.items[0].board_status = None;
        mine.warnings = vec![board_warning("o/a")];
        update(&mut app, Msg::Loaded(Loaded::MyPrs(mine)));
        let said = app.status.clone().unwrap();
        assert!(
            said.text.contains("⚠ o/a: board status unavailable"),
            "{said:?}"
        );
        let screen = render(&app, 120, 24);
        assert!(screen.contains("Mine (1)"), "{screen}");
        assert_eq!(
            screen.matches("⚠ o/a").count(),
            1,
            "status line only: {screen}"
        );
        let mine = screen.lines().find(|l| l.contains("Add a thing")).unwrap();
        assert!(mine.contains("ready") && mine.contains(" - "), "{mine}");
    }

    #[test]
    fn the_reviews_column_shows_only_change_requests_and_unresolved_threads() {
        let app = on_prs();
        let buffer = render_buffer(&app, 140, 24);
        assert_eq!(fg_of(&buffer, "✎ 2"), Color::Cyan);
        assert_eq!(fg_of(&buffer, "✘ alice"), Color::Red);
        let screen = render(&app, 140, 24);
        assert!(
            !screen.contains("approved"),
            "approvals are dropped: {screen}"
        );
        let threads = screen.lines().find(|l| l.contains("Add a thing")).unwrap();
        assert!(threads.contains("✎ 2"), "{threads}");
        let changes = screen.lines().find(|l| l.contains("Fix the bug")).unwrap();
        assert!(changes.contains("✘ alice"), "{changes}");
        assert!(!changes.contains('✎'), "no unresolved threads: {changes}");
        let quiet = screen.lines().find(|l| l.contains("Another one")).unwrap();
        for mark in ['✔', '✘', '✎', '●'] {
            assert!(!quiet.contains(mark), "nothing to act on: {quiet}");
        }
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
        let mut mine = my_prs();
        let mut other = mine.items[0].clone();
        other.repo = "o/b".into();
        other.number = 7;
        other.title = "Fix the bug".into();
        other.url = "https://github.com/o/b/pull/7".into();
        mine.items.push(other);
        update(&mut app, Msg::Loaded(Loaded::MyPrs(mine)));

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
        let items: Vec<_> = (1..=40)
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
        // At height 20 the table shows ~15 rows; PR item 30 is initially off-screen.
        let before = render(&app, 120, 20);
        assert!(!before.contains("PR item 30"), "{before}");
        for _ in 0..29 {
            update(&mut app, code(KeyCode::Down));
        }
        let after = render(&app, 120, 20);
        assert!(after.contains("PR item 30"), "{after}");
    }
}
