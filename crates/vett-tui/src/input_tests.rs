//! Mouse and `/` filter tests across views: clicks are mapped through the layout the last
//! frame recorded, so each test renders before it clicks.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use crossterm::event::KeyCode;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use crate::app::{Action, App, DOUBLE_CLICK, Modal, ViewId, step, update};
use crate::effect::Effect;
use crate::msg::{Loaded, Msg};
use crate::testutil::*;
use crate::theme;
use crate::views::{reviews, tasks};
use crate::widgets::hits::{Hover, Layout, TableHit};
use crate::widgets::{ConfirmDialog, PaneId, Picker};

const W: u16 = 120;
const H: u16 = 30;

fn drawn(app: &App, w: u16, h: u16) -> (ratatui::buffer::Buffer, Layout) {
    let buffer = render_buffer(app, w, h);
    (buffer, app.hits.layout())
}

fn table(layout: &Layout, pane: PaneId) -> &TableHit {
    let found = layout.tables.iter().find(|t| t.pane == pane);
    found.unwrap_or_else(|| panic!("no {pane:?} table in {layout:?}"))
}

/// The screen line of `pane`'s row `index` (in whichever of the pane's tables drew it).
fn row_y(layout: &Layout, pane: PaneId, index: usize) -> u16 {
    let row = layout
        .tables
        .iter()
        .filter(|t| t.pane == pane)
        .flat_map(|t| &t.rows)
        .find(|r| r.index == index);
    row.unwrap_or_else(|| panic!("{pane:?} row {index} not drawn: {layout:?}"))
        .area
        .y
}

/// Thirty tasks `t00`..`t29` on the Tasks view.
fn many_tasks() -> App {
    let mut app = app();
    update(&mut app, key('5'));
    let list = (0..30)
        .map(|i| task(&format!("t{i:02}"), "planned"))
        .collect();
    update(&mut app, Msg::Loaded(Loaded::Tasks(list)));
    app
}

fn selected_task(app: &App) -> String {
    let shown = tasks::visible(app);
    let i = app.tasks.sel.selected(shown.len()).unwrap();
    shown[i].slug.clone()
}

/// On the Reviews view with requests loaded, and a second drafted run (`rev00004`, o/c#5).
fn on_reviews() -> App {
    let mut app = app();
    update(&mut app, key('2'));
    update(&mut app, Msg::Loaded(Loaded::ReviewRequests(requests())));
    let mut runs = crate::testutil::reviews();
    let mut other = review("rev00004", "drafted", "o/c", 5);
    other.draft = Some(draft());
    runs.push(other);
    update(&mut app, Msg::Loaded(Loaded::Reviews(runs)));
    app
}

// ---- mouse ----

#[test]
fn a_click_selects_the_row_drawn_there_after_the_table_scrolled() {
    let mut app = many_tasks();
    update(&mut app, key('G'));
    let (buffer, layout) = drawn(&app, 100, 12);
    let t = table(&layout, PaneId::Tasks);
    // 12 lines: tabs, status, borders and header leave 7 rows; the cursor (29) is last.
    assert_eq!(t.rows.len(), 7, "{t:?}");
    assert_eq!(t.rows[0].index, 23);
    let y = row_y(&layout, PaneId::Tasks, 25);
    assert!(
        line_text(&buffer, y).contains("t25"),
        "{}",
        line_text(&buffer, y)
    );
    update(&mut app, click(30, y));
    assert_eq!(selected_task(&app), "t25");
    assert_eq!(app.tasks.sel.cursor(), 25);
}

#[test]
fn clicking_the_header_or_border_selects_nothing() {
    let mut app = many_tasks();
    let (_, layout) = drawn(&app, 100, 12);
    let t = table(&layout, PaneId::Tasks);
    update(&mut app, click(30, t.area.y + 1)); // the header
    update(&mut app, click(t.area.x, t.rows[3].area.y)); // the left border
    assert_eq!(app.tasks.sel.cursor(), 0);
}

#[test]
fn the_wheel_scrolls_the_list_under_the_pointer_without_focusing_it() {
    let mut app = on_reviews();
    let (_, layout) = drawn(&app, W, H);
    let runs = table(&layout, PaneId::Runs);
    let (x, y) = (runs.area.x + 10, runs.area.y + 3);
    update(&mut app, wheel_down(x, y));
    update(&mut app, wheel_down(x, y));
    assert_eq!(app.reviews.runs.cursor(), 2);
    assert_eq!(app.reviews.focus, reviews::Pane::Requests);
    update(&mut app, wheel_up(x, y));
    assert_eq!(app.reviews.runs.cursor(), 1);
    assert_eq!(app.reviews.requests.cursor(), 0);
}

#[test]
fn the_wheel_scrolls_a_build_log_back_and_forth() {
    let mut app = app();
    update(&mut app, key('4'));
    let text = (1..=50).fold(String::new(), |mut s, i| {
        let _ = writeln!(s, "line {i:02}");
        s
    });
    update(
        &mut app,
        Msg::BuildLog {
            id: "build-run00001".into(),
            chunk: log_chunk(0, &text, false),
        },
    );
    let (_, layout) = drawn(&app, 110, 30);
    let (area, _) = layout.logs[0];
    update(&mut app, wheel_up(area.x + 5, area.y + 2));
    assert_eq!(app.builds.log.as_ref().unwrap().back, 3);
    let screen = render(&app, 110, 30);
    assert!(screen.contains("line 47"), "{screen}");
    assert!(!screen.contains("line 50"), "{screen}");
    assert!(screen.contains("(3 lines up)"), "{screen}");
    update(&mut app, wheel_down(area.x + 5, area.y + 2));
    assert!(render(&app, 110, 30).contains("line 50"));
}

#[test]
fn the_wheel_scrolls_a_long_confirm_dialog_and_the_help() {
    let mut app = app();
    let lines = (1..=40).map(|i| format!("item {i}")).collect();
    app.confirm(
        ConfirmDialog::new("Long?", lines),
        Action::CancelBuild { id: "x".into() },
    );
    let (_, layout) = drawn(&app, 80, 20);
    let area = layout.modal.unwrap().area;
    update(&mut app, wheel_down(area.x + 3, area.y + 3));
    let Some(Modal::Confirm { dialog, .. }) = &app.modal else {
        panic!("{:?}", app.modal);
    };
    assert_eq!(dialog.scroll.offset, 1);
    // Outside the dialog the wheel does nothing.
    update(&mut app, wheel_down(0, 0));
    let Some(Modal::Confirm { dialog, .. }) = &app.modal else {
        panic!("{:?}", app.modal);
    };
    assert_eq!(dialog.scroll.offset, 1);

    let mut app = app_with_help();
    let (_, layout) = drawn(&app, 80, 12);
    let area = layout.modal.unwrap().area;
    update(&mut app, wheel_down(area.x + 3, area.y + 3));
    assert!(
        matches!(&app.modal, Some(Modal::Help(s)) if s.offset == 1),
        "{:?}",
        app.modal
    );
}

fn app_with_help() -> App {
    let mut app = app();
    update(&mut app, key('?'));
    app
}

#[test]
fn clicking_a_tab_switches_to_it() {
    let mut app = app();
    let (buffer, _) = drawn(&app, W, H);
    let (x, y) = find_text(&buffer, "3 PRs").unwrap();
    update(&mut app, click(x + 1, y));
    assert_eq!(app.view, ViewId::Prs);
    let (buffer, _) = drawn(&app, W, H);
    let (x, y) = find_text(&buffer, "6 Milestones").unwrap();
    update(&mut app, click(x, y));
    assert_eq!(app.view, ViewId::Milestones);
}

#[test]
fn clicking_a_runs_row_focuses_the_runs_pane() {
    let mut app = on_reviews();
    let (_, layout) = drawn(&app, W, H);
    update(&mut app, click(40, row_y(&layout, PaneId::Runs, 2)));
    assert_eq!(app.reviews.focus, reviews::Pane::Runs);
    assert_eq!(reviews::highlighted_run(&app).unwrap().short_id, "rev00003");
}

#[test]
fn clicking_a_checkbox_toggles_the_row() {
    let mut app = on_reviews();
    let (buffer, layout) = drawn(&app, W, H);
    let t = table(&layout, PaneId::Requests);
    let (from, to) = t.checkbox.unwrap();
    let y = row_y(&layout, PaneId::Requests, 1);
    let drawn: String = (from..to).map(|x| buffer[(x, y)].symbol()).collect();
    assert_eq!(drawn, "[ ]");
    update(&mut app, click(from + 1, y));
    assert!(app.reviews.requests.is_checked("p1#8"));
    assert_eq!(app.reviews.requests.checked_count(), 1);
    update(&mut app, click(from, y));
    assert_eq!(app.reviews.requests.checked_count(), 0);
    // Not a drafted run: no checkbox, nothing checked (the status line says why).
    let y = row_y(&layout, PaneId::Runs, 1);
    update(&mut app, click(from + 1, y));
    assert_eq!(app.reviews.runs.checked_count(), 0);
}

#[test]
fn a_double_click_does_what_enter_does() {
    let mut app = on_reviews();
    let (_, layout) = drawn(&app, W, H);
    let y = row_y(&layout, PaneId::Runs, 0);
    let t0 = Instant::now();
    let down = crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left);
    update(&mut app, mouse_at(down, 40, y, t0));
    assert!(app.reviews.editor.is_none());
    // Too slow: two single clicks.
    update(&mut app, mouse_at(down, 40, y, t0 + DOUBLE_CLICK * 2));
    assert!(app.reviews.editor.is_none());
    update(
        &mut app,
        mouse_at(
            down,
            40,
            y,
            t0 + DOUBLE_CLICK * 2 + Duration::from_millis(100),
        ),
    );
    let ed = app
        .reviews
        .editor
        .as_ref()
        .expect("double click opens the draft");
    assert_eq!(ed.short_id, "rev00001");
}

#[test]
fn clicking_dialog_buttons_presses_their_keys() {
    let mut app = app();
    update(&mut app, key('4'));
    update(&mut app, key('c'));
    let (buffer, layout) = drawn(&app, W, H);
    let modal = layout.modal.clone().unwrap();
    // Every button is drawn where it was recorded.
    for (rect, _) in &modal.buttons {
        let text: String = (rect.x..rect.right())
            .map(|x| buffer[(x, rect.y)].symbol())
            .collect();
        assert!(text.starts_with('[') && text.ends_with(']'), "{text:?}");
    }
    let (x, y) = find_text(&buffer, "[n/esc cancel]").unwrap();
    let fx = update(&mut app, click(x + 2, y));
    assert!(!fx.iter().any(|e| matches!(e, Effect::CancelBuild { .. })));
    assert_eq!(app.modal, None);

    update(&mut app, key('c'));
    let (buffer, _) = drawn(&app, W, H);
    let (x, y) = find_text(&buffer, "[y confirm]").unwrap();
    let fx = update(&mut app, click(x + 3, y));
    assert!(fx.contains(&Effect::CancelBuild {
        id: "build-run00001".into()
    }));
    assert_eq!(app.modal, None);
}

#[test]
fn clicking_a_picker_option_selects_it_and_the_button_chooses() {
    let mut app = app();
    app.pick(
        Picker::new("pick", vec!["alpha".into(), "beta".into()]),
        vec![
            Action::CancelBuild { id: "a".into() },
            Action::CancelBuild { id: "b".into() },
        ],
    );
    let (buffer, _) = drawn(&app, W, H);
    let (x, y) = find_text(&buffer, "beta").unwrap();
    let fx = update(&mut app, click(x, y));
    assert!(!fx.iter().any(|e| matches!(e, Effect::CancelBuild { .. })));
    let Some(Modal::Picker { picker, .. }) = &app.modal else {
        panic!("{:?}", app.modal);
    };
    assert_eq!(picker.chosen(), Some(1));
    let (buffer, _) = drawn(&app, W, H);
    let (x, y) = find_text(&buffer, "[enter choose]").unwrap();
    let fx = update(&mut app, click(x + 1, y));
    assert!(fx.contains(&Effect::CancelBuild { id: "b".into() }));
}

#[test]
fn a_click_outside_a_modal_is_ignored() {
    let mut app = app();
    update(&mut app, key('4'));
    let (_, layout) = drawn(&app, W, H);
    let recent_row = row_y(&layout, PaneId::Builds, 2);
    update(&mut app, key('c'));
    let (buffer, layout) = drawn(&app, W, H);
    let modal = layout.modal.unwrap();
    let inside = (modal.area.x + 2, modal.area.y + 1);
    for (x, y) in [(0, 0), (5, recent_row), (2, H - 1), inside] {
        assert!(
            !modal.buttons.iter().any(|(r, _)| r.contains((x, y).into())),
            "{x},{y} is a button: {}",
            line_text(&buffer, y)
        );
        let fx = update(&mut app, click(x, y));
        assert!(fx.is_empty(), "{fx:?}");
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })), "{x},{y}");
    }
    assert_eq!(app.builds.sel.cursor(), 0);
    assert_eq!(app.view, ViewId::Builds);
}

#[test]
fn a_stale_layout_never_clicks_a_row_under_a_new_modal() {
    let mut app = app();
    update(&mut app, key('4'));
    let (_, layout) = drawn(&app, W, H);
    let y = row_y(&layout, PaneId::Builds, 2);
    update(&mut app, key('c')); // not drawn yet
    update(&mut app, click(5, y));
    assert_eq!(app.builds.sel.cursor(), 0);
    assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
}

// ---- hover ----

fn hover_bg() -> Color {
    theme::HOVER.bg.expect("the hover style sets a background")
}

/// The screen lines that show the hover style somewhere.
fn hover_lines(buffer: &Buffer) -> Vec<u16> {
    (0..buffer.area.height)
        .filter(|&y| (0..buffer.area.width).any(|x| buffer[(x, y)].bg == hover_bg()))
        .collect()
}

fn row_hover(pane: PaneId, index: usize) -> Hover {
    Hover::Row { pane, index }
}

#[test]
fn moving_over_a_row_highlights_it_without_moving_the_selection() {
    let mut app = many_tasks();
    let (_, layout) = drawn(&app, 100, 12);
    let y = row_y(&layout, PaneId::Tasks, 3);
    update(&mut app, pointer(30, y));
    assert_eq!(app.hovered(), Some(row_hover(PaneId::Tasks, 3)));
    let (buffer, layout) = drawn(&app, 100, 12);
    assert_eq!(hover_lines(&buffer), [y]);
    assert!(line_text(&buffer, y).contains("t03"));
    let row = table(&layout, PaneId::Tasks).rows[3].area;
    assert!((row.x..row.right()).all(|x| buffer[(x, y)].bg == hover_bg()));
    // The selection stays where it was and keeps its look.
    assert_eq!(app.tasks.sel.cursor(), 0);
    let cursor = row_y(&layout, PaneId::Tasks, 0);
    assert!(buffer[(30, cursor)].modifier.contains(Modifier::REVERSED));
}

#[test]
fn the_hover_follows_the_pointer_and_leaves_with_it() {
    let mut app = many_tasks();
    let (_, layout) = drawn(&app, 100, 12);
    let (y3, y5) = (
        row_y(&layout, PaneId::Tasks, 3),
        row_y(&layout, PaneId::Tasks, 5),
    );
    update(&mut app, pointer(30, y3));
    assert_eq!(hover_lines(&render_buffer(&app, 100, 12)), [y3]);
    update(&mut app, pointer(30, y5));
    assert_eq!(app.hovered(), Some(row_hover(PaneId::Tasks, 5)));
    assert_eq!(hover_lines(&render_buffer(&app, 100, 12)), [y5]);
    let t = table(&layout, PaneId::Tasks);
    // The header, the border, the tab bar and the status line hover nothing.
    for (x, y) in [(30, t.area.y + 1), (t.area.x, y5), (5, 0), (5, 11)] {
        update(&mut app, pointer(x, y));
        assert_eq!(app.hovered(), None, "{x},{y}");
        assert_eq!(hover_lines(&render_buffer(&app, 100, 12)), [] as [u16; 0]);
    }
    // Leaving the terminal (it loses focus) ends the hover too.
    update(&mut app, pointer(30, y5));
    update(&mut app, Msg::FocusLost);
    assert_eq!(app.hovered(), None);
    assert_eq!(hover_lines(&render_buffer(&app, 100, 12)), [] as [u16; 0]);
    assert_eq!(app.tasks.sel.cursor(), 0);
}

#[test]
fn hovering_the_selected_row_still_shows_the_selection() {
    let mut app = many_tasks();
    update(&mut app, key('j'));
    update(&mut app, key('j'));
    let (_, layout) = drawn(&app, 100, 12);
    let y = row_y(&layout, PaneId::Tasks, 2);
    update(&mut app, pointer(30, y));
    let buffer = render_buffer(&app, 100, 12);
    assert_eq!(hover_lines(&buffer), [] as [u16; 0]);
    assert!(buffer[(30, y)].modifier.contains(Modifier::REVERSED));
    assert_eq!(app.tasks.sel.cursor(), 2);

    // An unfocused pane's cursor row (underlined) keeps its look as well.
    let mut app = on_reviews();
    let (_, layout) = drawn(&app, W, H);
    let y0 = row_y(&layout, PaneId::Runs, 0);
    update(&mut app, pointer(40, y0));
    let buffer = render_buffer(&app, W, H);
    assert_eq!(hover_lines(&buffer), [] as [u16; 0]);
    assert!(buffer[(40, y0)].modifier.contains(Modifier::UNDERLINED));
    let y1 = row_y(&layout, PaneId::Runs, 1);
    update(&mut app, pointer(40, y1));
    assert_eq!(hover_lines(&render_buffer(&app, W, H)), [y1]);
    assert_eq!(app.reviews.focus, reviews::Pane::Requests);
}

#[test]
fn a_hovered_checked_row_keeps_its_check_mark() {
    let mut app = on_reviews();
    update(&mut app, key(' ')); // checks request 0
    update(&mut app, key('j'));
    let (_, layout) = drawn(&app, W, H);
    let (from, to) = table(&layout, PaneId::Requests).checkbox.unwrap();
    let y = row_y(&layout, PaneId::Requests, 0);
    update(&mut app, pointer(from + 1, y));
    let buffer = render_buffer(&app, W, H);
    assert_eq!(hover_lines(&buffer), [y]);
    let mark: String = (from..to).map(|x| buffer[(x, y)].symbol()).collect();
    assert_eq!(mark, "[x]");
    assert_eq!(app.reviews.requests.cursor(), 1);
    assert_eq!(app.reviews.requests.checked_count(), 1);
}

#[test]
fn a_reload_or_scroll_moves_the_hover_to_the_row_now_under_the_pointer() {
    let mut app = many_tasks();
    let (_, layout) = drawn(&app, 100, 12);
    let y = row_y(&layout, PaneId::Tasks, 5);
    update(&mut app, pointer(30, y));
    let buffer = render_buffer(&app, 100, 12);
    assert!(line_text(&buffer, y).contains("t05"));
    // Fewer rows: nothing is under the pointer any more.
    let few = (0..3)
        .map(|i| task(&format!("t{i:02}"), "planned"))
        .collect();
    update(&mut app, Msg::Loaded(Loaded::Tasks(few)));
    assert_eq!(hover_lines(&render_buffer(&app, 100, 12)), [] as [u16; 0]);
    assert_eq!(app.hovered(), None);
    // Other rows: the one now drawn under the pointer is hovered.
    let other = (0..30)
        .map(|i| task(&format!("u{i:02}"), "planned"))
        .collect();
    update(&mut app, Msg::Loaded(Loaded::Tasks(other)));
    let buffer = render_buffer(&app, 100, 12);
    assert_eq!(hover_lines(&buffer), [y]);
    assert!(line_text(&buffer, y).contains("u05"));
    // Scrolling: the hover stays on the pointer's line, on the row drawn there now.
    update(&mut app, key('G'));
    let (buffer, layout) = drawn(&app, 100, 12);
    assert_eq!(hover_lines(&buffer), [y]);
    let row = table(&layout, PaneId::Tasks)
        .rows
        .iter()
        .find(|r| r.area.y == y)
        .unwrap();
    assert_ne!(row.index, 5);
    assert!(line_text(&buffer, y).contains(&format!("u{:02}", row.index)));
    assert_eq!(app.hovered(), Some(row_hover(PaneId::Tasks, row.index)));
}

#[test]
fn hovering_a_picker_option_highlights_it_but_not_the_list_behind() {
    let mut app = many_tasks();
    let (_, layout) = drawn(&app, W, H);
    let behind = row_y(&layout, PaneId::Tasks, 1);
    app.pick(
        Picker::new("pick", vec!["alpha".into(), "beta".into()]),
        vec![
            Action::CancelBuild { id: "a".into() },
            Action::CancelBuild { id: "b".into() },
        ],
    );
    let (buffer, _) = drawn(&app, W, H);
    let (x, y) = find_text(&buffer, "beta").unwrap();
    update(&mut app, pointer(x, y));
    assert_eq!(app.hovered(), Some(Hover::Option(1)));
    assert_eq!(hover_lines(&render_buffer(&app, W, H)), [y]);
    let Some(Modal::Picker { picker, .. }) = &app.modal else {
        panic!("{:?}", app.modal);
    };
    assert_eq!(picker.chosen(), Some(0));
    // The highlighted option shows only its selection.
    let (x, y) = find_text(&buffer, "alpha").unwrap();
    update(&mut app, pointer(x, y));
    assert_eq!(hover_lines(&render_buffer(&app, W, H)), [] as [u16; 0]);
    // A table row behind the dialog is not hovered.
    update(&mut app, pointer(30, behind));
    assert_eq!(app.hovered(), None);
    assert_eq!(hover_lines(&render_buffer(&app, W, H)), [] as [u16; 0]);
}

#[test]
fn only_a_move_onto_another_row_redraws() {
    let mut app = on_reviews();
    let (_, layout) = drawn(&app, W, H);
    let (from, _) = table(&layout, PaneId::Requests).checkbox.unwrap();
    let y0 = row_y(&layout, PaneId::Requests, 0);
    let y1 = row_y(&layout, PaneId::Requests, 1);
    assert!(step(&mut app, pointer(40, y0)).1, "onto a row");
    assert!(!step(&mut app, pointer(60, y0)).1, "along the row");
    assert!(!step(&mut app, pointer(from, y0)).1, "onto its checkbox");
    assert!(step(&mut app, pointer(40, y1)).1, "onto the next row");
    assert!(step(&mut app, pointer(40, 0)).1, "off the rows");
    assert!(!step(&mut app, pointer(41, 0)).1, "still off the rows");
    // Anything else redraws as before.
    assert!(step(&mut app, key('j')).1);
    assert!(step(&mut app, click(40, 0)).1);
}

// ---- filter ----

#[test]
fn the_filter_narrows_rows_live_and_counts_them_in_the_title() {
    let mut app = on_reviews();
    update(&mut app, key('J'));
    update(&mut app, key('/'));
    type_text(&mut app, "O/A");
    assert_eq!(reviews::visible_runs(&app).len(), 2);
    let screen = render(&app, W, H);
    assert!(screen.contains("Review runs (2/4) /O/A▏"), "{screen}");
    update(&mut app, code(KeyCode::Enter));
    let screen = render(&app, W, H);
    assert!(screen.contains("Review runs (2/4) /O/A "), "{screen}");
    // The requests pane keeps its own (empty) filter.
    assert!(screen.contains("Review requests (2)"), "{screen}");
    // Kept across a refetch.
    update(
        &mut app,
        Msg::Loaded(Loaded::Reviews(crate::testutil::reviews())),
    );
    assert!(render(&app, W, H).contains("Review runs (2/3) /O/A"));
}

#[test]
fn requests_match_labels_and_milestone() {
    let mut app = app();
    update(&mut app, key('2'));
    let mut list = requests();
    list.items[1].labels = vec!["security".into()];
    list.items[0].milestone = Some("v9".into());
    update(&mut app, Msg::Loaded(Loaded::ReviewRequests(list)));
    update(&mut app, key('/'));
    type_text(&mut app, "secur");
    let shown: Vec<u64> = reviews::visible_requests(&app)
        .iter()
        .map(|r| r.number)
        .collect();
    assert_eq!(shown, [8]);
    update(&mut app, code(KeyCode::Esc));
    update(&mut app, key('/'));
    type_text(&mut app, "V9");
    let shown: Vec<u64> = reviews::visible_requests(&app)
        .iter()
        .map(|r| r.number)
        .collect();
    assert_eq!(shown, [7]);
}

#[test]
fn enter_keeps_the_filter_esc_clears_it_and_slash_edits_it() {
    let mut app = app();
    update(&mut app, key('5'));
    update(&mut app, key('/'));
    type_text(&mut app, "doc");
    assert_eq!(tasks::visible(&app).len(), 1);
    update(&mut app, code(KeyCode::Enter));
    assert!(!app.tasks.filter.is_editing());
    assert_eq!(app.tasks.filter.text(), "doc");
    // j/k move within the matching rows.
    update(&mut app, key('j'));
    assert_eq!(selected_task(&app), "docs");
    assert!(render(&app, 140, 12).contains("Tasks (1/2) /doc"));
    update(&mut app, key('/'));
    type_text(&mut app, "s");
    assert_eq!(app.tasks.filter.text(), "docs");
    update(&mut app, code(KeyCode::Esc));
    assert!(!app.tasks.filter.is_editing());
    assert_eq!(app.tasks.filter.text(), "");
    assert_eq!(tasks::visible(&app).len(), 2);
    // The cursor stayed on its row.
    assert_eq!(selected_task(&app), "docs");
    assert!(render(&app, 140, 12).contains("Tasks (2) "));
}

#[test]
fn keys_typed_into_the_filter_trigger_no_shortcuts() {
    let mut app = app();
    update(&mut app, key('4'));
    update(&mut app, key('/'));
    let fx = update(&mut app, key('c'));
    assert!(fx.is_empty() && app.modal.is_none(), "{fx:?}");
    type_text(&mut app, "q2jG?r");
    assert!(!app.quit);
    assert_eq!(app.view, ViewId::Builds);
    assert_eq!(app.modal, None);
    assert_eq!(app.builds.filter.text(), "cq2jG?r");
    assert_eq!(app.builds.sel.cursor(), 0);
    update(&mut app, code(KeyCode::Backspace));
    assert_eq!(app.builds.filter.text(), "cq2jG?");
    // Ctrl-C still quits.
    update(&mut app, ctrl('c'));
    assert!(app.quit);
}

#[test]
fn a_selects_only_the_matching_rows() {
    let mut app = on_reviews();
    update(&mut app, key('/'));
    type_text(&mut app, "another");
    update(&mut app, code(KeyCode::Enter));
    update(&mut app, key('a'));
    assert!(app.reviews.requests.is_checked("p1#8"));
    assert!(!app.reviews.requests.is_checked("p1#7"));
    assert_eq!(app.reviews.requests.checked_count(), 1);
}

#[test]
fn bulk_post_leaves_out_checked_runs_the_filter_hides() {
    let mut app = on_reviews();
    update(&mut app, key('J'));
    update(&mut app, key('a'));
    assert_eq!(app.reviews.runs.checked_count(), 2);
    update(&mut app, key('/'));
    type_text(&mut app, "o/c");
    update(&mut app, code(KeyCode::Enter));
    let screen = render(&app, W, H);
    assert!(
        screen.contains("Review runs (1/4, 1 selected, 1 hidden) /o/c"),
        "{screen}"
    );
    update(&mut app, key('P'));
    let Some(Modal::Confirm { dialog, on_yes, .. }) = &app.modal else {
        panic!("{:?}", app.modal);
    };
    assert_eq!(dialog.title, "Post 1 review to GitHub?");
    let text = dialog.lines.join("\n");
    assert!(text.contains("o/c#5") && !text.contains("o/b#7"), "{text}");
    let Action::PostReviews { items, .. } = on_yes else {
        panic!("{on_yes:?}");
    };
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["review-rev00004"]);
    // The hidden run stays checked for when the filter is cleared.
    assert!(app.reviews.runs.is_checked("review-rev00001"));
}

#[test]
fn bulk_start_leaves_out_checked_requests_the_filter_hides() {
    let mut app = on_reviews();
    update(&mut app, key('a'));
    assert_eq!(app.reviews.requests.checked_count(), 2);
    update(&mut app, key('/'));
    type_text(&mut app, "another");
    update(&mut app, code(KeyCode::Enter));
    update(&mut app, key('s'));
    let form = review_form(&app);
    assert_eq!(form.title, "Review o/b#8");
    let numbers: Vec<u64> = form.prs.iter().map(|p| p.number).collect();
    assert_eq!(numbers, [8]);
}

#[test]
fn a_click_closes_the_filter_input_and_keeps_the_filter() {
    let mut app = many_tasks();
    update(&mut app, key('/'));
    type_text(&mut app, "t1");
    let (_, layout) = drawn(&app, 100, 20);
    update(&mut app, click(30, row_y(&layout, PaneId::Tasks, 3)));
    assert!(!app.tasks.filter.is_editing());
    assert_eq!(app.tasks.filter.text(), "t1");
    assert_eq!(selected_task(&app), "t13");
}

#[test]
fn the_layout_cache_matches_the_rendered_rows() {
    let mut app = on_reviews();
    update(&mut app, key('J'));
    update(&mut app, key('/'));
    type_text(&mut app, "o/a");
    let (buffer, layout) = drawn(&app, W, H);
    let shown: Vec<String> = reviews::visible_runs(&app)
        .iter()
        .map(|r| r.short_id.clone())
        .collect();
    let runs = table(&layout, PaneId::Runs);
    assert_eq!(runs.rows.len(), shown.len());
    for row in &runs.rows {
        let line = line_text(&buffer, row.area.y);
        assert!(line.contains(&shown[row.index]), "{row:?}: {line}");
    }
    let requests = table(&layout, PaneId::Requests);
    for (row, title) in requests.rows.iter().zip(["Fix the bug", "Another one"]) {
        assert!(line_text(&buffer, row.area.y).contains(title));
    }
    for (rect, i) in &layout.tabs {
        let text: String = (rect.x..rect.right())
            .map(|x| buffer[(x, rect.y)].symbol())
            .collect();
        assert_eq!(
            text.trim(),
            format!("{} {}", i + 1, ViewId::ALL[*i].title())
        );
    }
}

// ---- who and context rows ----

fn launch_form(app: &App) -> &crate::views::launch::LaunchForm {
    match &app.modal {
        Some(Modal::Launch(f)) => f,
        other => panic!("no launch form: {other:?}"),
    }
}

fn review_form(app: &App) -> &crate::views::review_start::ReviewStartForm {
    match &app.modal {
        Some(Modal::ReviewStart(f)) => f,
        other => panic!("no review start form: {other:?}"),
    }
}

#[test]
fn tab_reaches_who_and_enter_picks_a_profile() {
    use crate::views::launch::Field;
    let mut app = app();
    update(&mut app, key('5'));
    let fx = update(&mut app, key('l'));
    assert!(
        fx.contains(&Effect::FetchSelection {
            project: "p1".into()
        }),
        "{fx:?}"
    );
    update(
        &mut app,
        Msg::Selection {
            project: "p1".into(),
            result: Ok(selection_catalog()),
        },
    );
    update(&mut app, code(KeyCode::Tab));
    assert_eq!(launch_form(&app).focus, Field::Who);
    update(&mut app, code(KeyCode::Enter));
    let screen = render(&app, W, H);
    assert!(screen.contains("none (defaults)"), "{screen}");
    assert!(screen.contains("fast (project)"), "{screen}");
    assert!(screen.contains("terse (user)"), "{screen}");
    assert!(
        screen.contains("broken (user)") && screen.contains("bad toml"),
        "{screen}"
    );
    assert!(
        !screen.contains("fast (user)"),
        "shadowed entries are hidden: {screen}"
    );
    update(&mut app, code(KeyCode::Down));
    let fx = update(&mut app, code(KeyCode::Enter));
    let selection = &launch_form(&app).who.selection;
    assert_eq!(selection.profile.as_deref(), Some("fast"));
    assert!(
        fx.contains(&Effect::LaunchPlan {
            task_id: "task-fix-login".into(),
            project: "vett".into(),
            mentions: Vec::new(),
            seq: 2,
            selection: vett_api::SelectionRequestDto {
                profile: Some("fast".into()),
                ..Default::default()
            },
        }),
        "{fx:?}"
    );

    // The review start dialog: the same row, previewed through the resolve call.
    let mut app = on_reviews();
    update(&mut app, key('j'));
    let fx = update(&mut app, key('s'));
    assert!(
        fx.contains(&Effect::FetchSelection {
            project: "p1".into()
        }),
        "{fx:?}"
    );
    update(
        &mut app,
        Msg::Selection {
            project: "p1".into(),
            result: Ok(selection_catalog()),
        },
    );
    update(&mut app, code(KeyCode::Tab));
    update(&mut app, code(KeyCode::Enter));
    update(&mut app, code(KeyCode::Down));
    let fx = update(&mut app, code(KeyCode::Enter));
    assert_eq!(
        review_form(&app)
            .who
            .as_ref()
            .unwrap()
            .selection
            .profile
            .as_deref(),
        Some("fast")
    );
    assert!(
        fx.iter().any(|e| matches!(
            e,
            Effect::ResolveSelection { kind, selection, .. }
                if kind == "review" && selection.profile.as_deref() == Some("fast")
        )),
        "{fx:?}"
    );
}

#[test]
fn removing_a_profile_context_item_switches_to_explicit_context() {
    let mut app = on_reviews();
    update(&mut app, key('j'));
    update(&mut app, key('s'));
    let seq = review_form(&app).seq;
    update(
        &mut app,
        Msg::SelectionResolved {
            seq,
            result: Ok(resolved(&[("a", "flag"), ("b", "profile:fast")])),
        },
    );
    update(&mut app, code(KeyCode::Tab));
    update(&mut app, code(KeyCode::Tab));
    update(&mut app, code(KeyCode::Down));
    let fx = update(&mut app, key('d'));
    let selection = &review_form(&app).who.as_ref().unwrap().selection;
    assert!(selection.no_context_defaults);
    assert_eq!(selection.context, ["a"]);
    assert!(
        fx.iter().any(|e| matches!(
            e,
            Effect::ResolveSelection { selection, .. } if selection.no_context_defaults
        )),
        "{fx:?}"
    );
}

/// Opens the review dialog on the second request, picks the profile `fast`, and answers the
/// resolve with `effort`.
fn review_dialog_with_resolved_effort(effort: &str) -> App {
    let mut app = on_reviews();
    update(&mut app, key('j'));
    update(&mut app, key('s'));
    update(
        &mut app,
        Msg::Selection {
            project: "p1".into(),
            result: Ok(selection_catalog()),
        },
    );
    update(&mut app, code(KeyCode::Tab));
    update(&mut app, code(KeyCode::Enter));
    update(&mut app, code(KeyCode::Down));
    update(&mut app, code(KeyCode::Enter));
    let seq = review_form(&app).seq;
    let mut r = resolved(&[]);
    r.profile = Some("fast".into());
    r.effort = Some(effort.into());
    update(&mut app, Msg::SelectionResolved { seq, result: Ok(r) });
    app
}

#[test]
fn review_dialog_keeps_the_profiles_effort_unless_touched() {
    let mut app = review_dialog_with_resolved_effort("high");
    let screen = render(&app, W, H);
    assert!(screen.contains("‹ high ›"), "{screen}");
    assert!(screen.contains("from profile fast"), "{screen}");
    assert!(screen.contains("effort high"), "preview: {screen}");
    update(&mut app, code(KeyCode::Tab));
    update(&mut app, code(KeyCode::Enter));
    let plan = app.reviews.plan.as_ref().expect("the start was planned");
    assert_eq!(plan.effort, None);

    // Touching the Effort row sends the chosen value (stepping from the shown one).
    let mut app = review_dialog_with_resolved_effort("high");
    update(&mut app, code(KeyCode::BackTab));
    update(&mut app, code(KeyCode::Left));
    update(&mut app, code(KeyCode::Enter));
    let plan = app.reviews.plan.as_ref().expect("the start was planned");
    assert_eq!(plan.effort.as_deref(), Some("medium"));
}
