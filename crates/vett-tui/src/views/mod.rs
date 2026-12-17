//! One module per tab. Each view module provides (as plain functions, dispatched here by
//! [`ViewId`]):
//!
//! - a `…State` struct in [`App`] for its selection/focus,
//! - `SHOWN`: the [`Resource`]s it displays (fetched while it is open, refreshed by `r`),
//! - `KEYS`: its own keys for the help overlay,
//! - `on_key`: view keys, returning `None` to fall through to the global keys,
//! - `nav`: cursor movement (j/k/g/G/arrows),
//! - `draw`.

pub mod author;
pub mod builds;
pub mod dashboard;
pub mod dashboard_cards;
pub mod graph;
pub mod item_edit;
pub mod launch;
pub mod milestones;
pub mod new_task;
pub mod project_views;
pub mod prs;
pub mod review_start;
pub mod reviews;
pub mod settings;
pub mod tasks;
pub mod worktrees;

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;

use crate::app::{App, ViewId};
use crate::effect::{EditTarget, Effect};
use crate::msg::Resource;
use crate::widgets::{Filter, ListSelection, Nav, PaneId};

/// The resources `view` shows.
pub fn shown(view: ViewId) -> &'static [Resource] {
    match view {
        ViewId::Dashboard => dashboard::SHOWN,
        ViewId::Reviews => reviews::SHOWN,
        ViewId::Prs => prs::SHOWN,
        ViewId::Builds => builds::SHOWN,
        ViewId::Tasks => tasks::SHOWN,
        ViewId::Milestones => milestones::SHOWN,
        ViewId::Worktrees => worktrees::SHOWN,
        ViewId::Settings => &[],
        ViewId::Graph => graph::SHOWN,
    }
}

/// `(key, what it does)` for the help overlay, for the view's current mode, with a heading.
pub fn keys(app: &App) -> (&'static str, &'static [(&'static str, &'static str)]) {
    match app.view {
        ViewId::Reviews if app.reviews.editor.is_some() => {
            ("Reviews: draft editor", reviews::EDITOR_KEYS)
        }
        ViewId::Milestones if app.milestones.view.is_some() => {
            ("Milestones: project view", project_views::KEYS)
        }
        view => (view.title(), view_keys(view)),
    }
}

fn view_keys(view: ViewId) -> &'static [(&'static str, &'static str)] {
    match view {
        ViewId::Dashboard => dashboard::KEYS,
        ViewId::Reviews => reviews::KEYS,
        ViewId::Prs => prs::KEYS,
        ViewId::Builds => builds::KEYS,
        ViewId::Tasks => tasks::KEYS,
        ViewId::Milestones => milestones::KEYS,
        ViewId::Worktrees => worktrees::KEYS,
        ViewId::Settings => settings::KEYS,
        ViewId::Graph => graph::KEYS,
    }
}

/// Keys of the current view; `None` when it does not handle `key`.
pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    match app.view {
        ViewId::Dashboard => dashboard::on_key(app, key),
        ViewId::Reviews => reviews::on_key(app, key),
        ViewId::Prs => prs::on_key(app, key),
        ViewId::Builds => builds::on_key(app, key),
        ViewId::Milestones => milestones::on_key(app, key),
        ViewId::Worktrees => worktrees::on_key(app, key),
        ViewId::Tasks => tasks::on_key(app, key),
        ViewId::Settings => settings::on_key(app, key),
        ViewId::Graph => graph::on_key(app, key),
    }
}

pub fn nav(app: &mut App, nav: Nav) {
    match app.view {
        ViewId::Dashboard => dashboard::nav(app, nav),
        ViewId::Reviews => reviews::nav(app, nav),
        ViewId::Prs => prs::nav(app, nav),
        ViewId::Builds => builds::nav(app, nav),
        ViewId::Tasks => tasks::nav(app, nav),
        ViewId::Milestones => milestones::nav(app, nav),
        ViewId::Worktrees => worktrees::nav(app, nav),
        ViewId::Settings => settings::nav(app, nav),
        ViewId::Graph => graph::nav(app, nav),
    }
}

/// Fresh data arrived: keep selections in bounds.
pub fn on_loaded(app: &mut App, resource: Resource) {
    match resource {
        Resource::Projects => dashboard::on_loaded(app),
        Resource::Builds => builds::on_loaded(app),
        Resource::Tasks => tasks::on_loaded(app),
        Resource::MyPrs | Resource::ReviewRequests => prs::on_loaded(app),
        Resource::Milestones => milestones::on_loaded(app),
        Resource::IssueGraph => graph::on_loaded(app),
        Resource::Worktrees | Resource::WorktreeStates => worktrees::on_loaded(app),
        Resource::Status | Resource::Reviews | Resource::Costs | Resource::WorktreeSizes => {}
    }
    reviews::on_loaded(app, resource);
}

/// The `/` filter of the focused list pane, if the view shows one.
pub fn filter_mut(app: &mut App) -> Option<&mut Filter> {
    match app.view {
        ViewId::Dashboard => None,
        ViewId::Reviews if app.reviews.editor.is_some() => None,
        ViewId::Reviews => Some(match app.reviews.focus {
            reviews::Pane::Requests => &mut app.reviews.requests_filter,
            reviews::Pane::Runs => &mut app.reviews.runs_filter,
        }),
        ViewId::Prs => Some(&mut app.prs.filter),
        ViewId::Builds => Some(&mut app.builds.filter),
        ViewId::Tasks => Some(&mut app.tasks.filter),
        ViewId::Worktrees => Some(&mut app.worktrees.filter),
        ViewId::Milestones if app.milestones.view.is_some() => {
            app.milestones.view.as_mut().map(|v| &mut v.filter)
        }
        ViewId::Milestones if app.milestones.open.is_some() => {
            app.milestones.open.as_mut().map(|o| &mut o.filter)
        }
        ViewId::Milestones => Some(&mut app.milestones.filter),
        ViewId::Settings if app.settings.editor.is_some() => None,
        ViewId::Settings => Some(&mut app.settings.filter),
        ViewId::Graph => Some(&mut app.graph.filter),
    }
}

/// Every filter the base `view` owns, in a fixed order (what a tab saves and restores).
pub fn view_filters_mut(app: &mut App, view: ViewId) -> Vec<&mut Filter> {
    match view {
        ViewId::Dashboard => Vec::new(),
        ViewId::Reviews => vec![
            &mut app.reviews.requests_filter,
            &mut app.reviews.runs_filter,
        ],
        ViewId::Prs => vec![&mut app.prs.filter],
        ViewId::Builds => vec![&mut app.builds.filter],
        ViewId::Tasks => vec![&mut app.tasks.filter],
        ViewId::Worktrees => vec![&mut app.worktrees.filter],
        ViewId::Milestones => vec![&mut app.milestones.filter],
        ViewId::Settings => vec![&mut app.settings.filter],
        ViewId::Graph => vec![&mut app.graph.filter],
    }
}

/// Puts every list's cursor back on its row among the rows now shown (a filter changed).
pub fn refollow(app: &mut App) {
    dashboard::on_loaded(app);
    builds::on_loaded(app);
    tasks::on_loaded(app);
    prs::on_loaded(app);
    milestones::on_loaded(app);
    worktrees::on_loaded(app);
    let len = graph::rows(app).len();
    app.graph.sel.clamp(len);
    project_views::follow(app);
    reviews::follow(app);
    let len = settings::rows(app).len();
    app.settings.sel.clamp(len);
}

/// Rows `pane` shows (after its filter).
fn pane_len(app: &App, pane: PaneId) -> usize {
    match pane {
        PaneId::Projects => dashboard::projects_len(app),
        PaneId::Prs => prs::entries(app).len(),
        PaneId::Builds => builds::ordered(app).len(),
        PaneId::Tasks => tasks::visible(app).len(),
        PaneId::Graph => graph::rows(app).len(),
        PaneId::Worktrees => worktrees::visible(app).len(),
        PaneId::Milestones => milestones::list_rows(app).len(),
        PaneId::ViewItems => app.milestones.view.as_ref().map_or(0, |v| v.items().len()),
        PaneId::MilestoneItems => app.milestones.open.as_ref().map_or(0, |o| o.rows().len()),
        PaneId::Requests => reviews::visible_requests(app).len(),
        PaneId::Runs => reviews::visible_runs(app).len(),
        PaneId::Comments => app
            .reviews
            .editor
            .as_ref()
            .map_or(0, |e| e.draft.comments.len()),
        PaneId::SettingsSections | PaneId::SettingsRows => settings::pane_len(app, pane),
    }
}

fn pane_sel(app: &mut App, pane: PaneId) -> Option<&mut ListSelection> {
    Some(match pane {
        PaneId::Projects => &mut app.dashboard.sel,
        PaneId::Prs => &mut app.prs.sel,
        PaneId::Builds => &mut app.builds.sel,
        PaneId::Tasks => &mut app.tasks.sel,
        PaneId::Graph => &mut app.graph.sel,
        PaneId::Worktrees => &mut app.worktrees.sel,
        PaneId::Milestones => &mut app.milestones.sel,
        PaneId::MilestoneItems => &mut app.milestones.open.as_mut()?.sel,
        PaneId::ViewItems => &mut app.milestones.view.as_mut()?.sel,
        PaneId::Requests => &mut app.reviews.requests,
        PaneId::Runs => &mut app.reviews.runs,
        PaneId::Comments => &mut app.reviews.editor.as_mut()?.sel,
        PaneId::SettingsRows => &mut app.settings.sel,
        PaneId::SettingsSections => return None,
    })
}

/// `pane`'s cursor row (read-only twin of the selection lookup).
#[must_use]
pub fn pane_cursor(app: &App, pane: PaneId) -> Option<usize> {
    Some(match pane {
        PaneId::Projects => app.dashboard.sel.cursor(),
        PaneId::Prs => app.prs.sel.cursor(),
        PaneId::Builds => app.builds.sel.cursor(),
        PaneId::Tasks => app.tasks.sel.cursor(),
        PaneId::Graph => app.graph.sel.cursor(),
        PaneId::Worktrees => app.worktrees.sel.cursor(),
        PaneId::Milestones => app.milestones.sel.cursor(),
        PaneId::Requests => app.reviews.requests.cursor(),
        PaneId::Runs => app.reviews.runs.cursor(),
        PaneId::SettingsRows => app.settings.sel.cursor(),
        _ => return None,
    })
}

/// The texts of every filter the base `view` owns, in [`view_filters_mut`] order.
#[must_use]
pub fn view_filter_texts(app: &App, view: ViewId) -> Vec<String> {
    let t = |f: &Filter| f.text().to_string();
    match view {
        ViewId::Dashboard => Vec::new(),
        ViewId::Reviews => vec![t(&app.reviews.requests_filter), t(&app.reviews.runs_filter)],
        ViewId::Prs => vec![t(&app.prs.filter)],
        ViewId::Builds => vec![t(&app.builds.filter)],
        ViewId::Tasks => vec![t(&app.tasks.filter)],
        ViewId::Worktrees => vec![t(&app.worktrees.filter)],
        ViewId::Milestones => vec![t(&app.milestones.filter)],
        ViewId::Settings => vec![t(&app.settings.filter)],
        ViewId::Graph => vec![t(&app.graph.filter)],
    }
}

/// Moves `pane`'s cursor (the wheel over it), without focusing it.
pub fn pane_nav(app: &mut App, pane: PaneId, nav: Nav) {
    if pane == PaneId::SettingsSections {
        app.settings.focus = settings::Pane::Sections;
        settings::nav(app, nav);
        return;
    }
    let len = pane_len(app, pane);
    if let Some(sel) = pane_sel(app, pane) {
        sel.nav(nav, len);
    }
}

/// Focuses `pane` (a click on it).
pub fn focus(app: &mut App, pane: PaneId) {
    match pane {
        PaneId::Requests => app.reviews.focus = reviews::Pane::Requests,
        PaneId::Runs => app.reviews.focus = reviews::Pane::Runs,
        PaneId::SettingsSections => app.settings.focus = settings::Pane::Sections,
        PaneId::SettingsRows => app.settings.focus = settings::Pane::Rows,
        _ => {}
    }
}

/// Focuses `pane` and puts its cursor on row `index` (a click on the row).
pub fn select(app: &mut App, pane: PaneId, index: usize) {
    if pane == PaneId::SettingsSections {
        settings::select_section(app, index);
        return;
    }
    focus(app, pane);
    let len = pane_len(app, pane);
    if let Some(sel) = pane_sel(app, pane) {
        sel.set_cursor(index, len);
    }
}

/// Lets every list remember its highlighted row (after each message), so the next refetch
/// keeps the cursor on that row.
pub fn remember(app: &mut App) {
    dashboard::remember(app);
    builds::remember(app);
    prs::remember(app);
    tasks::remember(app);
    worktrees::remember(app);
    reviews::remember(app);
    milestones::remember(app);
    graph::remember(app);
}

/// Per-view polling after every message (e.g. the selected build's log).
pub fn poll(app: &mut App) -> Vec<Effect> {
    match app.view {
        ViewId::Builds => builds::poll(app),
        ViewId::Reviews => reviews::poll(app),
        ViewId::Milestones => {
            let mut fx = milestones::poll(app);
            fx.extend(project_views::poll(app));
            fx
        }
        ViewId::Settings => settings::on_show(app),
        ViewId::Dashboard => {
            dashboard_cards::on_show(app);
            Vec::new()
        }
        _ => Vec::new(),
    }
}

/// An `Effect::Suspend` with this `tag` finished successfully.
pub fn on_resumed(app: &mut App, tag: &str) -> Vec<Effect> {
    reviews::on_resumed(app, tag)
}

/// An `Effect::Edit` of `target` returned `text`.
pub fn on_edited(app: &mut App, target: &EditTarget, text: &str) -> Vec<Effect> {
    match target {
        EditTarget::ReviewComment { .. } | EditTarget::ReviewSummary { .. } => {
            reviews::on_edited(app, target, text)
        }
        EditTarget::AuthorBody { session } => author::on_edited(app, *session, text),
        EditTarget::Workflow(name) => crate::workflows::on_edited(app, name.as_deref(), text),
    }
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    match app.view {
        ViewId::Dashboard => dashboard::draw(app, frame, area),
        ViewId::Reviews => reviews::draw(app, frame, area),
        ViewId::Prs => prs::draw(app, frame, area),
        ViewId::Builds => builds::draw(app, frame, area),
        ViewId::Tasks => tasks::draw(app, frame, area),
        ViewId::Milestones => milestones::draw(app, frame, area),
        ViewId::Worktrees => worktrees::draw(app, frame, area),
        ViewId::Settings => settings::draw(app, frame, area),
        ViewId::Graph => graph::draw(app, frame, area),
    }
}
