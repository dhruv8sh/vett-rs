//! Dashboard cards: one per custom tab (with its live match count) and the newest bug
//! reports. Everything is read from in-memory state (`App::tabs`, the cached capture list);
//! the capture directory is only read by [`captures::ensure_loaded`] outside of drawing.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::app::{App, ViewId};
use crate::effect::Effect;
use crate::widgets::Nav;
use crate::{captures, tabs};

/// Bug reports listed on the dashboard.
pub const RECENT: usize = 5;
/// Rows a card lists at once (the cursor scrolls past them).
const ROWS: usize = 5;
/// Dashboards shorter than this skip the cards.
const MIN_AREA_HEIGHT: u16 = 22;

/// A custom tab as the dashboard shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabCard {
    pub id: String,
    pub title: String,
    pub base: ViewId,
    pub shortcut: Option<char>,
    /// Rows the tab matches (`None` while its data loads).
    pub count: Option<usize>,
    /// Rows each ordered rule matches (empty when the tab has no rules).
    pub rule_counts: Vec<usize>,
}

/// A saved bug report as the dashboard shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportCard {
    pub path: PathBuf,
    pub note: Option<String>,
    pub age: String,
    /// Tab (or, for older bundles, surface) the report was saved on.
    pub context: String,
    pub steps: usize,
}

/// One card per custom tab, in tab order.
#[must_use]
pub fn tab_cards(app: &App) -> Vec<TabCard> {
    app.tabs()
        .into_iter()
        .filter_map(|t| {
            let spec = t.custom.as_ref()?;
            Some(TabCard {
                id: t.id.clone(),
                title: t.title.clone(),
                base: t.base_view,
                shortcut: t.shortcut,
                count: tabs::tab_match_count(app, spec),
                rule_counts: if spec.rules.is_empty() {
                    Vec::new()
                } else {
                    tabs::tab_rule_counts(app, spec)
                },
            })
        })
        .collect()
}

/// The newest [`RECENT`] cached bug reports.
#[must_use]
pub fn report_cards(app: &App) -> Vec<ReportCard> {
    let now_ms = app.wall.as_millisecond();
    app.settings
        .captures
        .list
        .iter()
        .take(RECENT)
        .map(|c| ReportCard {
            path: c.path.clone(),
            note: c.note.clone(),
            age: age_ms(now_ms, c.created_at_ms),
            context: c.active_tab.clone().unwrap_or_else(|| c.surface.clone()),
            steps: c.steps,
        })
        .collect()
}

/// Total cached bug reports.
#[must_use]
pub fn report_total(app: &App) -> usize {
    app.settings.captures.list.len()
}

fn age_ms(now_ms: i64, at_ms: u64) -> String {
    let at = i64::try_from(at_ms).unwrap_or(i64::MAX);
    let secs = now_ms.saturating_sub(at).max(0) / 1000;
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// Loads the bug report cache the first time the dashboard is shown.
pub fn on_show(app: &mut App) {
    captures::ensure_loaded(app);
}

/// Focusable entries: custom tab cards, then bug reports.
fn entries(app: &App) -> usize {
    tab_cards(app).len() + report_cards(app).len()
}

/// Opens the tab or bug report at flat index `idx` (tab cards first).
pub fn activate(app: &mut App, idx: usize) -> Vec<Effect> {
    let tabs = tab_cards(app);
    if let Some(t) = tabs.get(idx) {
        app.select_tab_id(&t.id);
        return Vec::new();
    }
    match report_cards(app).get(idx - tabs.len().min(idx)) {
        Some(r) => captures::open_browser_at(app, &r.path),
        None => Vec::new(),
    }
}

/// Moves the card cursor (a list key while a card is focused).
pub fn nav(app: &mut App, nav: Nav) {
    let len = entries(app);
    let Some(cur) = app.dashboard.card else {
        return;
    };
    let last = len.saturating_sub(1);
    app.dashboard.card = Some(match nav {
        Nav::Up => cur.saturating_sub(1),
        Nav::Down => (cur + 1).min(last),
        Nav::PageUp => cur.saturating_sub(ROWS),
        Nav::PageDown => (cur + ROWS).min(last),
        Nav::Top => 0,
        Nav::Bottom => last,
    });
}

/// Card keys: `]` / `[` step into and through the cards, Enter opens the highlighted one,
/// Esc returns to the Projects list.
pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    let len = entries(app);
    match (key.code, app.dashboard.card) {
        (KeyCode::Char(']'), cur) if len > 0 => {
            app.dashboard.card = match cur {
                None => Some(0),
                Some(i) if i + 1 < len => Some(i + 1),
                Some(_) => None,
            };
            Some(Vec::new())
        }
        (KeyCode::Char('['), cur) if len > 0 => {
            app.dashboard.card = match cur {
                None => Some(len - 1),
                Some(0) => None,
                Some(i) => Some(i - 1),
            };
            Some(Vec::new())
        }
        (KeyCode::Esc, Some(_)) => {
            app.dashboard.card = None;
            Some(Vec::new())
        }
        (KeyCode::Enter, Some(i)) => Some(activate(app, i.min(len.saturating_sub(1)))),
        _ => None,
    }
}

/// Height the cards panel needs inside an `area_height`-row dashboard (0 hides it).
#[must_use]
pub fn height(app: &App, area_height: u16) -> u16 {
    if area_height < MIN_AREA_HEIGHT {
        return 0;
    }
    let tabs = tab_cards(app).len().min(ROWS);
    let reports = report_cards(app).len().max(1);
    u16::try_from(tabs.max(reports)).unwrap_or(0) + 2
}

/// First row of a `ROWS`-tall window that keeps `cursor` in view.
fn window(cursor: Option<usize>, len: usize) -> usize {
    cursor.map_or(0, |c| {
        (c + 1).saturating_sub(ROWS).min(len.saturating_sub(ROWS))
    })
}

fn rule_chips(counts: &[usize]) -> String {
    counts
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join("/")
}

fn tab_line(t: &TabCard, on: bool) -> Line<'static> {
    let count = t.count.map_or("…".to_string(), |n| n.to_string());
    let mut spans = vec![
        Span::from("● ").magenta(),
        Span::from(t.title.clone()).magenta().bold(),
        Span::from(format!("  {}", t.base.title())).dim(),
    ];
    if let Some(k) = t.shortcut {
        spans.push(Span::from(format!("  [{k}]")).dim());
    }
    spans.push(Span::from(format!("  {count}")).bold());
    if !t.rule_counts.is_empty() {
        spans.push(Span::from(format!(" ({})", rule_chips(&t.rule_counts))).dim());
    }
    let line = Line::from(spans);
    if on { line.reversed() } else { line }
}

fn report_line(r: &ReportCard, on: bool) -> Line<'static> {
    let note = r.note.as_deref().filter(|n| !n.is_empty());
    let line = Line::from(vec![
        Span::from(format!("{:>4}  ", r.age)).dim(),
        Span::from(note.unwrap_or("(no note)").to_string()).bold(),
        Span::from(format!("  {} · {} steps", r.context, r.steps)).dim(),
    ]);
    if on { line.reversed() } else { line }
}

/// Draws the cards from in-memory state into `area`.
pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let tabs = tab_cards(app);
    let reports = report_cards(app);
    let cursor = app.dashboard.card;
    let [left, right] = if tabs.is_empty() {
        [Rect::default(), area]
    } else {
        Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]).areas(area)
    };
    if !tabs.is_empty() {
        let start = window(cursor.filter(|c| *c < tabs.len()), tabs.len());
        let lines: Vec<Line> = tabs
            .iter()
            .enumerate()
            .skip(start)
            .take(ROWS)
            .map(|(i, t)| tab_line(t, cursor == Some(i)))
            .collect();
        let block = Block::bordered().title(format!(" Custom tabs ({}) · ]/[ focus ", tabs.len()));
        frame.render_widget(Paragraph::new(lines).block(block), left);
    }
    let rcur = cursor.and_then(|c| c.checked_sub(tabs.len()));
    let start = window(rcur, reports.len());
    let lines: Vec<Line> = if reports.is_empty() {
        vec![Line::from("No bug reports — press ! to save one").dim()]
    } else {
        reports
            .iter()
            .enumerate()
            .skip(start)
            .take(ROWS)
            .map(|(i, r)| report_line(r, rcur == Some(i)))
            .collect()
    };
    let block = Block::bordered().title(format!(
        " Bug reports ({}) · Z all · ! save ",
        report_total(app)
    ));
    frame.render_widget(Paragraph::new(lines).block(block), right);
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use vett_api::flow::{TabBaseView, TabSpec};
    use vett_client::trace::save_bundle;

    use super::*;
    use crate::app::{Modal, update};
    use crate::testutil::{app, code, key, render};

    fn spec(id: &str, base: TabBaseView, query: &str, shortcut: Option<char>) -> TabSpec {
        TabSpec {
            id: id.into(),
            title: format!("T {id}"),
            position: None,
            base_view: base,
            projects: Vec::new(),
            query: query.into(),
            rules: Vec::new(),
            shortcut,
            hidden: false,
        }
    }

    fn write(dir: &Path, ms: u64, note: &str) -> PathBuf {
        let mut b = vett_client::TraceTap::new(4).capture_bundle(
            "tui",
            Some(note.into()),
            Some("prs".into()),
            None,
            None,
            Vec::new(),
            None,
            None,
            serde_json::Value::Null,
        );
        b.created_at_ms = ms;
        save_bundle(dir, None, &b).unwrap()
    }

    fn with_dir() -> (App, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();
        app.captures_dir = Some(dir.path().to_path_buf());
        app.settings.captures.loaded = false;
        (app, dir)
    }

    #[test]
    fn one_card_per_custom_tab_with_counts() {
        let mut app = app();
        assert_eq!(tab_cards(&app), Vec::new());
        assert_eq!(height(&app, 40), 3, "just the empty bug report card");
        app.tab_config
            .upsert(spec("tasks-x", TabBaseView::Tasks, "", Some('y')))
            .unwrap();
        app.tab_config
            .upsert(spec("builds-x", TabBaseView::Builds, "", None))
            .unwrap();
        let cards = tab_cards(&app);
        assert_eq!(cards.len(), 2);
        let tk = cards.iter().find(|c| c.id == "tasks-x").unwrap();
        assert_eq!(tk.base, ViewId::Tasks);
        assert_eq!(tk.shortcut, Some('y'));
        assert_eq!(tk.count, Some(app.data.tasks.as_ref().unwrap().len()));
        let screen = render(&app, 140, 40);
        assert!(screen.contains("Custom tabs (2)"), "{screen}");
        assert!(screen.contains("T tasks-x"), "{screen}");
        assert!(screen.contains("[y]"), "{screen}");
    }

    #[test]
    fn no_tab_card_without_custom_tabs() {
        let app = app();
        assert!(!render(&app, 140, 40).contains("Custom tabs"));
    }

    #[test]
    fn rule_chips_are_compact() {
        assert_eq!(rule_chips(&[3, 0, 12]), "3/0/12");
    }

    #[test]
    fn activating_a_tab_card_goes_through_switch_tab() {
        let mut app = app();
        app.tab_config
            .upsert(spec("tasks-x", TabBaseView::Tasks, "", None))
            .unwrap();
        update(&mut app, key(']'));
        assert_eq!(app.dashboard.card, Some(0));
        update(&mut app, code(crossterm::event::KeyCode::Enter));
        assert_eq!(app.active_tab.as_deref(), Some("tasks-x"));
        assert_eq!(app.view, ViewId::Tasks);
        // The dashboard's own state was saved and its card cursor is not carried over.
        assert_eq!(app.dashboard.card, None);
        app.select_builtin_view(ViewId::Dashboard);
        assert_eq!(app.dashboard.card, None);
    }

    #[test]
    fn bug_reports_list_newest_first_and_open_the_browser() {
        let (mut app, dir) = with_dir();
        let old = write(dir.path(), 1_000, "older");
        let new = write(dir.path(), 2_000, "newer");
        on_show(&mut app);
        let cards = report_cards(&app);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].path, new);
        assert_eq!(cards[0].note.as_deref(), Some("newer"));
        let screen = render(&app, 140, 40);
        assert!(screen.contains("Bug reports (2)"), "{screen}");
        assert!(screen.contains("Z all"), "{screen}");
        assert!(screen.find("newer").unwrap() < screen.find("older").unwrap());
        // `]` once with no tab cards lands on the first report; two presses on the second.
        update(&mut app, key(']'));
        update(&mut app, key(']'));
        update(&mut app, code(crossterm::event::KeyCode::Enter));
        assert_eq!(app.view, ViewId::Settings);
        assert!(captures::is_section(&app));
        assert_eq!(captures::selected(&app).unwrap().path, old);
        assert!(!matches!(app.modal, Some(Modal::CaptureSaved(_))));
    }

    #[test]
    fn empty_state_and_total_count() {
        let (mut app, dir) = with_dir();
        on_show(&mut app);
        assert!(render(&app, 140, 40).contains("No bug reports — press ! to save one"));
        for i in 0..7 {
            write(dir.path(), 1_000 + i, &format!("n{i}"));
        }
        captures::refresh(&mut app);
        assert_eq!(report_cards(&app).len(), RECENT);
        assert!(render(&app, 140, 40).contains("Bug reports (7)"));
    }

    #[test]
    fn drawing_reads_only_the_cache() {
        let (mut app, dir) = with_dir();
        write(dir.path(), 1_000, "cached");
        on_show(&mut app);
        std::fs::remove_dir_all(dir.path()).unwrap();
        // The directory is gone; the card still shows what was loaded.
        assert!(render(&app, 140, 40).contains("cached"));
        // And showing the dashboard again does not re-read it.
        on_show(&mut app);
        assert_eq!(report_total(&app), 1);
    }

    #[test]
    fn small_terminals_skip_the_cards() {
        let app = app();
        assert_eq!(height(&app, 20), 0);
    }
}
