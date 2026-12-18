//! What a tab owns of its base view's state besides the filters: cursors and checks, toggles,
//! focus, drill-ins and the graph query. Two tabs on one base view share its state structs,
//! so this is moved out when the tab is left and back in (default when new) on entering it.
//!
//! Each arm destructures its state struct without `..`, so adding a field to a view's state
//! fails to compile here until it is classified as per-tab (moved) or shared (`field: _`).

use std::mem::take;

use crate::app::{App, ViewId};
use crate::views::builds::BuildsState;
use crate::views::dashboard::DashboardState;
use crate::views::graph::GraphState;
use crate::views::milestones::{MilestonesState, OpenMilestone};
use crate::views::project_views::OpenView;
use crate::views::prs::PrsState;
use crate::views::reviews::{DraftEditor, Pane as ReviewsPane, ReviewsState};
use crate::views::settings::{Editor, Pane as SettingsPane, ScopeRef, SettingsState};
use crate::views::tasks::TasksState;
use crate::views::worktrees::WorktreesState;
use crate::widgets::ListSelection;

/// The per-tab, non-filter state of one base view.
#[derive(Debug, Default)]
pub enum ViewTab {
    #[default]
    None,
    Dashboard(ListSelection),
    Prs(ListSelection),
    Builds(ListSelection),
    Tasks(ListSelection),
    Worktrees {
        sel: ListSelection,
        idle_only: bool,
    },
    Reviews {
        focus: ReviewsPane,
        requests: ListSelection,
        runs: ListSelection,
        log_open: bool,
        /// The draft editor stays with the tab it was opened in.
        editor: Option<DraftEditor>,
    },
    Milestones {
        sel: ListSelection,
        open: Option<OpenMilestone>,
        view: Option<OpenView>,
    },
    Graph {
        sel: ListSelection,
        query: String,
    },
    Settings {
        scope: ScopeRef,
        focus: SettingsPane,
        section: usize,
        sel: ListSelection,
        editor: Option<Editor>,
    },
}

impl ViewTab {
    /// Moves `view`'s per-tab state out of `app`, leaving the defaults behind.
    #[allow(clippy::too_many_lines)] // one exhaustive destructuring per view
    pub fn capture(app: &mut App, view: ViewId) -> Self {
        match view {
            ViewId::Dashboard => {
                let DashboardState { sel, card } = &mut app.dashboard;
                // The card cursor is not saved per tab: a tab opens on the Projects list.
                *card = None;
                Self::Dashboard(take(sel))
            }
            ViewId::Prs => {
                let PrsState {
                    sel,
                    filter: _,
                    page_limit: _,
                    mine: _,
                    requested: _,
                } = &mut app.prs;
                Self::Prs(take(sel))
            }
            ViewId::Builds => {
                let BuildsState {
                    sel,
                    log: _,
                    filter: _,
                } = &mut app.builds;
                Self::Builds(take(sel))
            }
            ViewId::Tasks => {
                let TasksState { sel, filter: _ } = &mut app.tasks;
                Self::Tasks(take(sel))
            }
            ViewId::Worktrees => {
                let WorktreesState {
                    sel,
                    filter: _,
                    idle_only,
                    scan_warned: _,
                    removable_hinted: _,
                } = &mut app.worktrees;
                Self::Worktrees {
                    sel: take(sel),
                    idle_only: take(idle_only),
                }
            }
            ViewId::Reviews => {
                let ReviewsState {
                    focus,
                    requests,
                    runs,
                    requests_filter: _,
                    runs_filter: _,
                    log_open,
                    editor,
                    // The log tail is refetched by polling; in-flight starts and posts belong
                    // to the runs they act on, not to a tab.
                    log: _,
                    sessions: _,
                    starting: _,
                    plan: _,
                    last_start: _,
                    bulk: _,
                    too_large_shown: _,
                    requests_limit: _,
                    runs_limit: _,
                    runs_has_more: _,
                } = &mut app.reviews;
                Self::Reviews {
                    focus: take(focus),
                    requests: take(requests),
                    runs: take(runs),
                    log_open: take(log_open),
                    editor: editor.take(),
                }
            }
            ViewId::Milestones => {
                let MilestonesState {
                    sel,
                    filter: _,
                    open,
                    auto_base: _,
                    view,
                    view_counts: _,
                } = &mut app.milestones;
                Self::Milestones {
                    sel: take(sel),
                    open: open.take(),
                    view: view.take(),
                }
            }
            ViewId::Graph => {
                let GraphState {
                    sel,
                    filter: _,
                    query,
                    force: _,
                } = &mut app.graph;
                Self::Graph {
                    sel: take(sel),
                    query: take(query),
                }
            }
            ViewId::Settings => {
                let SettingsState {
                    scope,
                    focus,
                    section,
                    sel,
                    filter: _,
                    editor,
                    cache: _,
                    projects: _,
                    files: _,
                    loading: _,
                    captures: _,
                } = &mut app.settings;
                Self::Settings {
                    scope: take(scope),
                    focus: take(focus),
                    section: take(section),
                    sel: take(sel),
                    editor: editor.take(),
                }
            }
        }
    }

    /// Puts `saved` (or, for a tab never shown or of another view, the defaults) back into
    /// `view`'s state. Returns whether the graph query changed (the graph must be refetched).
    #[allow(clippy::too_many_lines)] // one arm per view
    pub fn restore(app: &mut App, view: ViewId, saved: Option<Self>) -> bool {
        match (view, saved.unwrap_or_default()) {
            (ViewId::Dashboard, Self::Dashboard(sel)) => app.dashboard.sel = sel,
            (ViewId::Dashboard, _) => app.dashboard.sel = ListSelection::default(),
            (ViewId::Prs, Self::Prs(sel)) => app.prs.sel = sel,
            (ViewId::Prs, _) => app.prs.sel = ListSelection::default(),
            (ViewId::Builds, Self::Builds(sel)) => app.builds.sel = sel,
            (ViewId::Builds, _) => app.builds.sel = ListSelection::default(),
            (ViewId::Tasks, Self::Tasks(sel)) => app.tasks.sel = sel,
            (ViewId::Tasks, _) => app.tasks.sel = ListSelection::default(),
            (ViewId::Worktrees, Self::Worktrees { sel, idle_only }) => {
                app.worktrees.sel = sel;
                app.worktrees.idle_only = idle_only;
            }
            (ViewId::Worktrees, _) => {
                app.worktrees.sel = ListSelection::default();
                app.worktrees.idle_only = false;
            }
            (
                ViewId::Reviews,
                Self::Reviews {
                    focus,
                    requests,
                    runs,
                    log_open,
                    editor,
                },
            ) => {
                app.reviews.focus = focus;
                app.reviews.requests = requests;
                app.reviews.runs = runs;
                app.reviews.log_open = log_open;
                app.reviews.editor = editor;
            }
            (ViewId::Reviews, _) => {
                app.reviews.focus = ReviewsPane::default();
                app.reviews.requests = ListSelection::default();
                app.reviews.runs = ListSelection::default();
                app.reviews.log_open = false;
                app.reviews.editor = None;
            }
            (ViewId::Milestones, Self::Milestones { sel, open, view }) => {
                app.milestones.sel = sel;
                app.milestones.open = open;
                app.milestones.view = view;
            }
            (ViewId::Milestones, _) => {
                app.milestones.sel = ListSelection::default();
                app.milestones.open = None;
                app.milestones.view = None;
            }
            (ViewId::Graph, Self::Graph { sel, query }) => {
                app.graph.sel = sel;
                return std::mem::replace(&mut app.graph.query, query) != app.graph.query;
            }
            (ViewId::Graph, _) => {
                app.graph.sel = ListSelection::default();
                return !take(&mut app.graph.query).is_empty();
            }
            (
                ViewId::Settings,
                Self::Settings {
                    scope,
                    focus,
                    section,
                    sel,
                    editor,
                },
            ) => {
                app.settings.scope = scope;
                app.settings.focus = focus;
                app.settings.section = section;
                app.settings.sel = sel;
                app.settings.editor = editor;
            }
            (ViewId::Settings, _) => {
                app.settings.scope = ScopeRef::default();
                app.settings.focus = SettingsPane::default();
                app.settings.section = 0;
                app.settings.sel = ListSelection::default();
                app.settings.editor = None;
            }
        }
        false
    }
}
