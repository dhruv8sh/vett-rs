//! Milestones: every milestone of every project, with its progress. `enter` lists the
//! milestone's issues and PRs, where `m`/`L` change an item's milestone or labels.

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::{Cell, Paragraph};
use trd_api::{ForgeItemDto, ItemKindDto, ItemStateDto, MilestoneDto, MilestoneStateDto};

use crate::app::App;
use crate::effect::{Effect, ItemRef};
use crate::fmt;
use crate::msg::Resource;
use crate::refresh::FORGE_INTERVAL;
use crate::views::item_edit;
use crate::widgets::filter::NO_MATCH;
use crate::widgets::{Filter, ListSelection, Nav, PaneId, SelectableTable, TableRow};

pub const SHOWN: &[Resource] = &[Resource::Milestones];
pub const KEYS: &[(&str, &str)] = &[
    ("enter", "list the milestone's issues and PRs"),
    ("o", "open the milestone (or item) in the browser"),
    ("m", "items: set the milestone (asks first)"),
    ("L", "items: add / remove labels (asks first)"),
    ("esc", "items: back to the milestones"),
];

#[derive(Debug, Default)]
pub struct MilestonesState {
    /// Over [`listed`].
    pub sel: ListSelection,
    pub filter: Filter,
    /// The milestone whose items are listed, if any.
    pub open: Option<OpenMilestone>,
}

#[derive(Debug)]
pub struct OpenMilestone {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// `None` until first loaded.
    pub items: Option<Result<Vec<ForgeItemDto>, String>>,
    /// Over [`OpenMilestone::items`].
    pub sel: ListSelection,
    pub filter: Filter,
    pub loading: bool,
    pub fetched_at: Option<Instant>,
    /// Refetch at the next poll (an item changed).
    pub stale: bool,
}

fn kind_text(kind: ItemKindDto) -> &'static str {
    match kind {
        ItemKindDto::Issue => "issue",
        ItemKindDto::Pr => "PR",
    }
}

fn item_state_text(state: ItemStateDto) -> &'static str {
    match state {
        ItemStateDto::Open => "open",
        ItemStateDto::Closed => "closed",
        ItemStateDto::Merged => "merged",
    }
}

impl OpenMilestone {
    fn all_items(&self) -> &[ForgeItemDto] {
        match &self.items {
            Some(Ok(items)) => items,
            _ => &[],
        }
    }

    /// The items the filter shows: matched on their columns (but the relative age), labels
    /// and milestone.
    pub(crate) fn items(&self) -> Vec<&ForgeItemDto> {
        self.all_items()
            .iter()
            .filter(|i| {
                let number = format!("#{}", i.number);
                let mut fields = vec![
                    kind_text(i.kind),
                    &number,
                    &i.title,
                    item_state_text(i.state),
                    &i.author,
                ];
                fields.extend(i.labels.iter().map(String::as_str));
                fields.extend(i.milestone.as_deref());
                self.filter.matches(fields)
            })
            .collect()
    }

    fn selected(&self) -> Option<&ForgeItemDto> {
        let items = self.items();
        self.sel.selected(items.len()).map(|i| items[i])
    }
}

fn all_listed(app: &App) -> &[MilestoneDto] {
    app.data
        .milestones
        .as_ref()
        .map_or(&[], |l| l.items.as_slice())
}

fn milestone_state_text(state: MilestoneStateDto) -> &'static str {
    match state {
        MilestoneStateDto::Open => "open",
        MilestoneStateDto::Closed => "closed",
    }
}

/// The milestones the filter shows (matched on every column).
pub(crate) fn listed(app: &App) -> Vec<&MilestoneDto> {
    all_listed(app)
        .iter()
        .filter(|m| {
            let (due, open, closed) = (
                day(m.due_on.as_deref()),
                m.open_issues.to_string(),
                m.closed_issues.to_string(),
            );
            let progress = format!("{}%", m.percent_complete);
            app.milestones.filter.matches([
                m.repo.as_str(),
                &m.title,
                &due,
                &open,
                &closed,
                &progress,
                milestone_state_text(m.state),
            ])
        })
        .collect()
}

fn key_of(m: &MilestoneDto) -> String {
    format!("{}#{}", m.repo, m.number)
}

/// The item as the pickers need it.
pub fn item_ref(item: &ForgeItemDto) -> ItemRef {
    ItemRef {
        repo: item.repo.clone(),
        kind: item.kind,
        number: item.number,
        milestone: item.milestone.clone(),
        labels: item.labels.clone(),
    }
}

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    if app.milestones.open.is_some() {
        return items_key(app, key);
    }
    match key.code {
        KeyCode::Enter => {
            let list = listed(app);
            let Some(m) = app.milestones.sel.selected(list.len()).map(|i| list[i]) else {
                app.info("no milestone selected");
                return Some(Vec::new());
            };
            app.milestones.open = Some(OpenMilestone {
                repo: m.repo.clone(),
                number: m.number,
                title: m.title.clone(),
                url: m.url.clone(),
                items: None,
                sel: ListSelection::default(),
                filter: Filter::default(),
                loading: false,
                fetched_at: None,
                stale: true,
            });
            Some(Vec::new())
        }
        KeyCode::Char('o') => {
            let list = listed(app);
            let url = app
                .milestones
                .sel
                .selected(list.len())
                .map(|i| list[i].url.clone());
            Some(open_url(app, url))
        }
        _ => None,
    }
}

fn items_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    let open = app.milestones.open.as_mut()?;
    match key.code {
        KeyCode::Esc | KeyCode::Backspace => {
            app.milestones.open = None;
            Some(Vec::new())
        }
        KeyCode::Char('o') | KeyCode::Enter => {
            let url = open.selected().map(|i| i.url.clone());
            Some(open_url(app, url))
        }
        KeyCode::Char('r') => {
            open.stale = true;
            let effects = app.request(SHOWN);
            app.info("refreshing…");
            Some(effects)
        }
        KeyCode::Char('m') => {
            let item = open.selected().map(item_ref);
            Some(item_edit::pick_milestone(app, item))
        }
        KeyCode::Char('L') => {
            let item = open.selected().map(item_ref);
            Some(item_edit::pick_labels(app, item))
        }
        _ => None,
    }
}

fn open_url(app: &mut App, url: Option<String>) -> Vec<Effect> {
    if let Some(url) = url {
        app.info(format!("opening {url}"));
        vec![Effect::OpenUrl(url)]
    } else {
        app.info("nothing selected");
        Vec::new()
    }
}

pub fn nav(app: &mut App, nav: Nav) {
    if let Some(open) = app.milestones.open.as_mut() {
        let len = open.items().len();
        open.sel.nav(nav, len);
    } else {
        let len = listed(app).len();
        app.milestones.sel.nav(nav, len);
    }
}

pub fn on_loaded(app: &mut App) {
    let keys: Vec<String> = listed(app).iter().map(|m| key_of(m)).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.milestones.sel.follow(&keys);
    if let Some(open) = app.milestones.open.as_mut() {
        follow_items(open);
    }
}

pub fn remember(app: &mut App) {
    let list = listed(app);
    let key = app
        .milestones
        .sel
        .selected(list.len())
        .map(|i| key_of(list[i]));
    app.milestones.sel.remember(key.as_deref());
    if let Some(open) = app.milestones.open.as_mut() {
        let key = open.selected().map(|i| i.url.clone());
        open.sel.remember(key.as_deref());
    }
}

/// The open milestone's items arrived.
pub fn on_items(app: &mut App, repo: &str, number: u64, result: Result<Vec<ForgeItemDto>, String>) {
    let now = app.now;
    let Some(open) = app.milestones.open.as_mut() else {
        return;
    };
    if open.repo != repo || open.number != number {
        return;
    }
    open.loading = false;
    open.fetched_at = Some(now);
    open.items = Some(result);
    follow_items(open);
}

fn follow_items(open: &mut OpenMilestone) {
    let keys: Vec<String> = open.items().iter().map(|i| i.url.clone()).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    open.sel.follow(&keys);
}

/// An item changed (here or elsewhere): refetch the open milestone's items.
pub fn mark_items_stale(app: &mut App) {
    if let Some(open) = app.milestones.open.as_mut() {
        open.stale = true;
    }
}

/// Fetches the open milestone's items when first opened, when stale, and on the slow
/// forge timer.
pub fn poll(app: &mut App) -> Vec<Effect> {
    let now = app.now;
    let Some(open) = app.milestones.open.as_mut() else {
        return Vec::new();
    };
    if open.loading {
        return Vec::new();
    }
    let due = open.stale
        || open
            .fetched_at
            .is_none_or(|at| now.saturating_duration_since(at) >= FORGE_INTERVAL);
    if !due {
        return Vec::new();
    }
    open.loading = true;
    open.stale = false;
    vec![Effect::FetchMilestoneItems {
        repo: open.repo.clone(),
        number: open.number,
    }]
}

/// `███████░░░  70%`.
pub fn progress_bar(percent: u8, width: usize) -> String {
    let filled = usize::from(percent.min(100)) * width / 100;
    format!(
        "{}{} {percent:>3}%",
        "█".repeat(filled),
        "░".repeat(width - filled)
    )
}

fn day(rfc3339: Option<&str>) -> String {
    rfc3339.map_or("-".to_string(), |d| d.get(..10).unwrap_or(d).to_string())
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    match &app.milestones.open {
        Some(open) => draw_items(app, open, frame, area),
        None => draw_list(app, frame, area),
    }
}

fn draw_list(app: &App, frame: &mut Frame, area: Rect) {
    let data = app.data.milestones.as_ref();
    let warnings = data.map_or(&[][..], |l| l.warnings.as_slice());
    let warn_h = u16::try_from(warnings.len().min(3)).unwrap_or(3);
    let [table, warn] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(warn_h)]).areas(area);
    let list = listed(app);
    let filter = &app.milestones.filter;
    let rows = list
        .iter()
        .map(|m| {
            let state = match m.state {
                MilestoneStateDto::Open => Cell::from("open").green(),
                MilestoneStateDto::Closed => Cell::from("closed").dim(),
            };
            TableRow::new(
                key_of(m),
                [
                    Cell::from(m.repo.as_str()),
                    Cell::from(m.title.as_str()),
                    Cell::from(day(m.due_on.as_deref())),
                    Cell::from(m.open_issues.to_string()),
                    Cell::from(m.closed_issues.to_string()),
                    Cell::from(progress_bar(m.percent_complete, 10)),
                    state,
                ],
            )
        })
        .collect();
    let title = match data {
        None => format!(" Milestones{} ", filter.suffix()),
        Some(l) if l.warnings.is_empty() => format!(
            " Milestones ({}){} ",
            filter.count(list.len(), l.items.len()),
            filter.suffix()
        ),
        Some(l) => format!(
            " Milestones ({}, {} warning{}){} ",
            filter.count(list.len(), l.items.len()),
            l.warnings.len(),
            if l.warnings.len() == 1 { "" } else { "s" },
            filter.suffix()
        ),
    };
    SelectableTable::new(
        title,
        &[
            "repo", "title", "due", "open", "closed", "progress", "state",
        ],
        vec![
            Constraint::Fill(1),
            Constraint::Fill(2),
            Constraint::Length(10),
            Constraint::Length(5),
            Constraint::Length(6),
            Constraint::Length(15),
            Constraint::Length(6),
        ],
        rows,
    )
    .cursor(app.milestones.sel.selected(list.len()))
    .record(&app.hits, PaneId::Milestones, 0)
    .empty(if data.is_none() {
        "loading…"
    } else if filter.is_active() {
        NO_MATCH
    } else {
        "no milestones in any project"
    })
    .render(frame, table);
    let lines: Vec<Line> = warnings
        .iter()
        .take(3)
        .map(|w| Line::from(format!("⚠ {}: {}", w.repo, w.message)).yellow())
        .collect();
    frame.render_widget(Paragraph::new(lines), warn);
}

fn draw_items(app: &App, open: &OpenMilestone, frame: &mut Frame, area: Rect) {
    let [table, foot] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
    let items = open.items();
    let rows = items
        .iter()
        .map(|i| {
            let kind = kind_text(i.kind);
            let state = match i.state {
                ItemStateDto::Open => Cell::from("open").green(),
                ItemStateDto::Closed => Cell::from("closed").dim(),
                ItemStateDto::Merged => Cell::from("merged").magenta(),
            };
            TableRow::new(
                i.url.clone(),
                [
                    Cell::from(kind),
                    Cell::from(format!("#{}", i.number)),
                    Cell::from(i.title.as_str()),
                    state,
                    Cell::from(i.labels.join(", ")),
                    Cell::from(i.author.as_str()),
                    Cell::from(fmt::age(&i.updated_at, app.wall)),
                ],
            )
        })
        .collect();
    let title = format!(
        " {} · {} ({}){} ",
        open.repo,
        open.title,
        open.filter.count(items.len(), open.all_items().len()),
        open.filter.suffix()
    );
    let empty = match &open.items {
        None => "loading…".to_string(),
        Some(Err(e)) => format!("cannot load the items: {e}"),
        Some(Ok(_)) if open.filter.is_active() => NO_MATCH.to_string(),
        Some(Ok(_)) => "no issues or PRs in this milestone".to_string(),
    };
    SelectableTable::new(
        title,
        &["", "#", "title", "state", "labels", "author", "updated"],
        vec![
            Constraint::Length(5),
            Constraint::Length(7),
            Constraint::Fill(3),
            Constraint::Length(6),
            Constraint::Fill(1),
            Constraint::Length(12),
            Constraint::Length(7),
        ],
        rows,
    )
    .cursor(open.sel.selected(items.len()))
    .record(&app.hits, PaneId::MilestoneItems, 0)
    .empty(&empty)
    .render(frame, table);
    frame.render_widget(
        Paragraph::new(
            " esc back · enter/o open · m milestone · L labels · / filter · r refresh".dim(),
        ),
        foot,
    );
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::app::update;
    use crate::msg::{Loaded, Msg};
    use crate::testutil::*;

    fn on_milestones() -> App {
        let mut app = app();
        let fx = update(&mut app, key('6'));
        assert!(fx.contains(&Effect::Fetch(Resource::Milestones)), "{fx:?}");
        update(&mut app, Msg::Loaded(Loaded::Milestones(milestones())));
        app
    }

    fn with_items() -> App {
        let mut app = on_milestones();
        let fx = update(&mut app, code(KeyCode::Enter));
        assert_eq!(
            fx,
            vec![Effect::FetchMilestoneItems {
                repo: "o/a".into(),
                number: 3
            }]
        );
        update(
            &mut app,
            Msg::MilestoneItems {
                repo: "o/a".into(),
                number: 3,
                result: Ok(milestone_items()),
            },
        );
        app
    }

    #[test]
    fn progress_bars() {
        assert_eq!(progress_bar(25, 10), "██░░░░░░░░  25%");
        assert_eq!(progress_bar(100, 4), "████ 100%");
        assert_eq!(progress_bar(0, 4), "░░░░   0%");
    }

    #[test]
    fn renders_milestones_with_due_dates_counts_and_progress() {
        let app = on_milestones();
        let screen = render(&app, 120, 20);
        assert!(screen.contains("6 Milestones"), "{screen}");
        assert!(screen.contains("Milestones (3)"), "{screen}");
        for text in [
            "repo",
            "due",
            "progress",
            "v2.1",
            "2026-12-15",
            "██░░░░░░░░  25%",
            "closed",
        ] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
    }

    #[test]
    fn renders_loading_before_data() {
        let mut app = app();
        update(&mut app, key('6'));
        assert!(render(&app, 100, 20).contains("loading…"));
    }

    #[test]
    fn o_opens_the_milestone_and_enter_its_items() {
        let mut app = on_milestones();
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl(
            "https://github.com/o/a/milestone/3".into()
        )));
        let app = with_items();
        let screen = render(&app, 120, 20);
        assert!(screen.contains("o/a · v2.1 (2)"), "{screen}");
        assert!(screen.contains("Crash on start"));
        assert!(screen.contains("merged"));
        assert!(screen.contains("wip"));
        assert!(screen.contains("esc back"));
    }

    #[test]
    fn items_open_edit_and_go_back() {
        let mut app = with_items();
        update(&mut app, key('j'));
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/a/issues/9".into())));
        update(&mut app, key('k'));
        let fx = update(&mut app, key('L'));
        assert_eq!(
            fx,
            vec![Effect::LoadLabelChoices {
                item: ItemRef {
                    repo: "o/a".into(),
                    kind: ItemKindDto::Issue,
                    number: 1613,
                    milestone: Some("v2.1".into()),
                    labels: vec!["wip".into()],
                }
            }]
        );
        let fx = update(&mut app, key('m'));
        assert!(matches!(fx[..], [Effect::LoadMilestoneChoices { .. }]));
        update(&mut app, code(KeyCode::Esc));
        assert!(app.milestones.open.is_none());
        assert!(render(&app, 120, 20).contains("Milestones (3)"));
    }

    #[test]
    fn items_refetch_after_an_update_event_and_on_the_slow_timer() {
        let mut app = with_items();
        assert!(
            !tick(&mut app, Duration::from_secs(1))
                .iter()
                .any(|e| matches!(e, Effect::FetchMilestoneItems { .. }))
        );
        let fx = update(&mut app, Msg::Event(event(9, "forge.item_updated")));
        assert!(
            fx.contains(&Effect::FetchMilestoneItems {
                repo: "o/a".into(),
                number: 3
            }),
            "{fx:?}"
        );
        update(
            &mut app,
            Msg::MilestoneItems {
                repo: "o/a".into(),
                number: 3,
                result: Ok(vec![]),
            },
        );
        let fx = tick(&mut app, FORGE_INTERVAL);
        assert!(
            fx.contains(&Effect::FetchMilestoneItems {
                repo: "o/a".into(),
                number: 3
            }),
            "{fx:?}"
        );
    }

    #[test]
    fn r_refreshes_items_and_milestones() {
        let mut app = with_items();
        let fx = update(&mut app, key('r'));
        assert!(
            fx.contains(&Effect::FetchMilestoneItems {
                repo: "o/a".into(),
                number: 3
            }),
            "{fx:?}"
        );
    }

    #[test]
    fn a_failed_item_load_is_shown() {
        let mut app = on_milestones();
        update(&mut app, code(KeyCode::Enter));
        update(
            &mut app,
            Msg::MilestoneItems {
                repo: "o/a".into(),
                number: 3,
                result: Err("gh failed".into()),
            },
        );
        assert!(render(&app, 120, 20).contains("cannot load the items: gh failed"));
    }
}
