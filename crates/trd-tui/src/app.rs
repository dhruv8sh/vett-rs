//! The pure application state and its transition function [`update`].
//!
//! Nothing here does I/O: input, time and daemon results arrive as [`Msg`]s, and everything
//! the app wants done is returned as [`Effect`]s for the [runtime](crate::runtime).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use trd_api::{
    BuildDto, EventDto, ListDto, MilestoneDto, PullRequestDto, ReviewDraftDto, ReviewDto,
    ReviewPrRef, ReviewRequestDto, StatusDto, TaskDto,
};

use crate::effect::{Effect, ItemRef};
use crate::msg::{Connection, Done, Loaded, Msg, Resource};
use crate::refresh::Refresh;
use crate::views::{self, builds, item_edit, milestones, prs, reviews, tasks};
use crate::widgets::{ChecklistPicker, ConfirmDialog, Nav, Notice, Picker};

/// Events kept for the dashboard (newest first).
pub const EVENT_HISTORY: usize = 50;
const INFO_TTL: Duration = Duration::from_secs(6);
const ERROR_TTL: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewId {
    Dashboard,
    Reviews,
    Prs,
    Builds,
    Tasks,
    Milestones,
}

impl ViewId {
    /// In tab order; tab `n` (key `n`) is `ALL[n - 1]`.
    pub const ALL: [ViewId; 6] = [
        Self::Dashboard,
        Self::Reviews,
        Self::Prs,
        Self::Builds,
        Self::Tasks,
        Self::Milestones,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Reviews => "Reviews",
            Self::Prs => "PRs",
            Self::Builds => "Builds",
            Self::Tasks => "Tasks",
            Self::Milestones => "Milestones",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
    }

    /// The view of number key `c` (`'1'..='6'`).
    pub fn from_digit(c: char) -> Option<Self> {
        let n = c.to_digit(10)? as usize;
        Self::ALL.get(n.checked_sub(1)?).copied()
    }

    #[must_use]
    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    #[must_use]
    pub fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// Everything fetched from the daemon; `None` until first loaded.
#[derive(Debug, Clone, Default)]
pub struct Data {
    pub status: Option<StatusDto>,
    /// Queued and running builds plus recent finished ones, newest first.
    pub builds: Option<Vec<BuildDto>>,
    /// Recent review runs (any state), newest first.
    pub reviews: Option<Vec<ReviewDto>>,
    pub tasks: Option<Vec<TaskDto>>,
    pub my_prs: Option<ListDto<PullRequestDto>>,
    pub review_requests: Option<ListDto<ReviewRequestDto>>,
    pub milestones: Option<ListDto<MilestoneDto>>,
}

impl Data {
    fn store(&mut self, loaded: Loaded) {
        match loaded {
            Loaded::Status(v) => self.status = Some(v),
            Loaded::Builds(v) => self.builds = Some(v),
            Loaded::Reviews(v) => self.reviews = Some(v),
            Loaded::Tasks(v) => self.tasks = Some(v),
            Loaded::MyPrs(v) => self.my_prs = Some(v),
            Loaded::ReviewRequests(v) => self.review_requests = Some(v),
            Loaded::Milestones(v) => self.milestones = Some(v),
        }
    }
}

/// Something the user confirmed in a dialog or chose in a picker. [`perform`] turns it into
/// effects (or another modal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    CancelBuild {
        id: String,
    },
    /// Start reviews of `prs` (one bulk call) at `effort`.
    StartReviews {
        prs: Vec<ReviewPrRef>,
        effort: String,
    },
    CancelReview {
        id: String,
    },
    /// Use this guide (`None`: no guide) for `project` in the start being planned, then ask
    /// whether to remember it.
    ChooseGuide {
        project: String,
        path: Option<String>,
    },
    /// Remember `choice` for `project`, then go on with the start being planned.
    RememberGuide {
        project: String,
        choice: trd_api::GuideChoiceDto,
    },
    /// Go on with the start being planned (the next guide picker, or the start).
    ContinueStart,
    /// Post `expected`, the draft the confirm dialog showed.
    PostReview {
        id: String,
        allow_stale: bool,
        expected: ReviewDraftDto,
    },
    /// Post several reviews, each expecting the stored draft the confirm dialog showed.
    PostReviews {
        items: Vec<crate::effect::BulkPostItem>,
        allow_stale: bool,
    },
    /// Close the draft editor, dropping unsaved changes.
    DiscardDraft,
    /// Ask before moving `item` into `milestone` (`None`: out of its milestone).
    ConfirmMilestone {
        item: ItemRef,
        milestone: Option<String>,
    },
    /// Move `item` into `milestone` on GitHub (confirmed).
    SetMilestone {
        item: ItemRef,
        milestone: Option<String>,
    },
    /// Add and remove labels of `item` on GitHub (confirmed).
    EditLabels {
        item: ItemRef,
        add: Vec<String>,
        remove: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // one modal at a time
pub enum Modal {
    Help,
    /// `y` performs `on_yes`; `n` performs `on_no`, if any (esc and q only close); the
    /// dialog's second key, if any, performs `on_alt`.
    Confirm {
        dialog: ConfirmDialog,
        on_yes: Action,
        on_no: Option<Action>,
        on_alt: Option<Box<Action>>,
    },
    /// `enter` performs `actions[chosen]` (one action per option).
    Picker {
        picker: Picker,
        actions: Vec<Action>,
    },
    /// Must be acknowledged with `enter`/`esc`.
    Notice(Notice),
    /// Check the labels `item` should have; `enter` asks to apply the difference.
    LabelPicker {
        item: ItemRef,
        picker: ChecklistPicker,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusMessage {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

#[derive(Debug)]
pub struct App {
    pub view: ViewId,
    pub data: Data,
    pub prs: prs::PrsState,
    pub builds: builds::BuildsState,
    pub tasks: tasks::TasksState,
    pub reviews: reviews::ReviewsState,
    pub milestones: milestones::MilestonesState,
    pub modal: Option<Modal>,
    pub status: Option<StatusMessage>,
    pub connection: Connection,
    /// Daemon events seen, newest first (at most [`EVENT_HISTORY`]).
    pub events: VecDeque<EventDto>,
    pub refresh: Refresh,
    /// Monotonic time of the last tick (for scheduling).
    pub now: Instant,
    /// Wall-clock time of the last tick (for ages).
    pub wall: jiff::Timestamp,
    pub quit: bool,
}

impl App {
    pub fn new(now: Instant, wall: jiff::Timestamp) -> Self {
        Self {
            view: ViewId::Dashboard,
            data: Data::default(),
            prs: prs::PrsState::default(),
            builds: builds::BuildsState::default(),
            tasks: tasks::TasksState::default(),
            reviews: reviews::ReviewsState::default(),
            milestones: milestones::MilestonesState::default(),
            modal: None,
            status: None,
            connection: Connection::Connecting,
            events: VecDeque::new(),
            refresh: Refresh::default(),
            now,
            wall,
            quit: false,
        }
    }

    /// The first fetches.
    pub fn init(&mut self) -> Vec<Effect> {
        poll(self)
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.status = Some(StatusMessage {
            text: text.into(),
            error: false,
            at: self.now,
        });
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.status = Some(StatusMessage {
            text: text.into(),
            error: true,
            at: self.now,
        });
    }

    /// Opens a confirm dialog that performs `on_yes` on `y`.
    pub fn confirm(&mut self, dialog: ConfirmDialog, on_yes: Action) {
        self.modal = Some(Modal::Confirm {
            dialog,
            on_yes,
            on_no: None,
            on_alt: None,
        });
    }

    /// Like [`Self::confirm`], and the dialog's second key performs `on_alt`.
    pub fn confirm_alt(&mut self, dialog: ConfirmDialog, on_yes: Action, on_alt: Action) {
        self.modal = Some(Modal::Confirm {
            dialog,
            on_yes,
            on_no: None,
            on_alt: Some(Box::new(on_alt)),
        });
    }

    /// Like [`Self::confirm`], and `n` performs `on_no`.
    pub fn confirm_or(&mut self, dialog: ConfirmDialog, on_yes: Action, on_no: Action) {
        self.modal = Some(Modal::Confirm {
            dialog,
            on_yes,
            on_no: Some(on_no),
            on_alt: None,
        });
    }

    /// Opens a picker; choosing option `i` performs `actions[i]`.
    pub fn pick(&mut self, picker: Picker, actions: Vec<Action>) {
        debug_assert_eq!(picker.options.len(), actions.len());
        self.modal = Some(Modal::Picker { picker, actions });
    }

    /// Fetch `resources` now (those not already in flight).
    pub fn request(&mut self, resources: &[Resource]) -> Vec<Effect> {
        resources
            .iter()
            .filter(|r| self.refresh.request(**r, self.now))
            .map(|r| Effect::Fetch(*r))
            .collect()
    }
}

/// Applies `msg` to `app` and returns what the runtime should do next.
pub fn update(app: &mut App, msg: Msg) -> Vec<Effect> {
    let mut effects = handle(app, msg);
    views::remember(app);
    if !app.quit {
        effects.extend(poll(app));
    }
    effects
}

fn handle(app: &mut App, msg: Msg) -> Vec<Effect> {
    match msg {
        Msg::Key(key) => on_key(app, key),
        Msg::Tick { now, wall } => {
            app.now = now;
            app.wall = wall;
            expire_status(app);
            Vec::new()
        }
        Msg::Event(event) => {
            on_event(app, event);
            Vec::new()
        }
        Msg::Connection(connection) => {
            let was_down = matches!(app.connection, Connection::Disconnected { .. });
            if connection == Connection::Connected && was_down {
                // Events were missed while disconnected.
                for r in Resource::ALL {
                    app.refresh.mark_dirty(r);
                }
                app.info("daemon reconnected");
            }
            app.connection = connection;
            Vec::new()
        }
        Msg::Loaded(loaded) => {
            let resource = loaded.resource();
            app.refresh.done(resource);
            app.data.store(loaded);
            views::on_loaded(app, resource);
            Vec::new()
        }
        Msg::FetchFailed { resource, error } => {
            app.refresh.done(resource);
            app.error(format!("cannot load {}: {error}", resource.label()));
            Vec::new()
        }
        Msg::BuildLog { id, chunk } => {
            builds::on_log(app, &id, &chunk);
            Vec::new()
        }
        Msg::BuildLogFailed { id, error } => {
            builds::on_log_failed(app, &id, error);
            Vec::new()
        }
        Msg::Done(done) => match done {
            Done::BuildCancelled(build) => {
                app.info(format!(
                    "cancelling build {} ({})",
                    build.short_id, build.command
                ));
                app.request(&[Resource::Builds, Resource::Status])
            }
            Done::ItemUpdated(update) => item_edit::on_updated(app, &update),
            other => reviews::on_done(app, other),
        },
        msg @ (Msg::MilestoneItems { .. }
        | Msg::MilestoneChoices { .. }
        | Msg::LabelChoices { .. }) => handle_forge(app, msg),
        msg @ (Msg::ReviewLog { .. } | Msg::ReviewLogFailed { .. }) => {
            reviews::on_log_msg(app, msg);
            Vec::new()
        }
        Msg::DraftSaveFailed { id, error } => {
            reviews::on_save_failed(app, &id, &error);
            Vec::new()
        }
        Msg::ReviewGuides { results } => reviews::on_guides(app, results),
        Msg::ReviewsStartFailed { error } => {
            reviews::on_start_failed(app, &error);
            Vec::new()
        }
        Msg::ReviewPostFailed {
            id,
            allow_stale,
            expected,
            error,
        } => reviews::on_post_failed(app, &id, allow_stale, expected, &error),
        msg @ (Msg::BulkPostProgress { .. } | Msg::BulkPostFinished { .. }) => {
            reviews::on_bulk_msg(app, msg)
        }
        Msg::Failed { what, error } => {
            app.error(format!("{what}: {}", crate::msg::describe(&error)));
            Vec::new()
        }
        Msg::Resumed { tag, result } => match result {
            Ok(()) => views::on_resumed(app, &tag),
            Err(e) => {
                app.error(e);
                Vec::new()
            }
        },
        Msg::Edited { target, result } => match result {
            Ok(text) => views::on_edited(app, &target, &text),
            Err(e) => {
                app.error(e);
                Vec::new()
            }
        },
    }
}

fn on_event(app: &mut App, event: EventDto) {
    for r in Resource::affected_by(&event.kind) {
        app.refresh.mark_dirty(*r);
    }
    if event.kind.starts_with("forge.") {
        milestones::mark_items_stale(app);
    }
    app.events.push_front(event);
    app.events.truncate(EVENT_HISTORY);
}

/// Answers to the milestone and label effects.
fn handle_forge(app: &mut App, msg: Msg) -> Vec<Effect> {
    match msg {
        Msg::MilestoneItems {
            repo,
            number,
            result,
        } => {
            milestones::on_items(app, &repo, number, result);
            Vec::new()
        }
        Msg::MilestoneChoices { item, result } => {
            item_edit::on_milestone_choices(app, &item, result)
        }
        Msg::LabelChoices { item, result } => item_edit::on_label_choices(app, item, result),
        _ => Vec::new(),
    }
}

/// Scheduled fetches and view polling (e.g. a log tail); runs after every message.
fn poll(app: &mut App) -> Vec<Effect> {
    let mut effects: Vec<Effect> = app
        .refresh
        .due(app.now, views::shown(app.view))
        .into_iter()
        .map(Effect::Fetch)
        .collect();
    effects.extend(views::poll(app));
    effects
}

fn expire_status(app: &mut App) {
    if let Some(s) = &app.status {
        let ttl = if s.error { ERROR_TTL } else { INFO_TTL };
        if app.now.saturating_duration_since(s.at) >= ttl {
            app.status = None;
        }
    }
}

fn on_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.quit = true;
        return Vec::new();
    }
    if app.modal.is_some() {
        return modal_key(app, key);
    }
    if let Some(effects) = views::on_key(app, key) {
        return effects;
    }
    if let Some(nav) = nav_of(key) {
        views::nav(app, nav);
        return Vec::new();
    }
    match key.code {
        KeyCode::Char('q') => app.quit = true,
        KeyCode::Char('?') => app.modal = Some(Modal::Help),
        KeyCode::Char('r') => {
            let mut wanted = views::shown(app.view).to_vec();
            wanted.push(Resource::Status);
            let effects = app.request(&wanted);
            app.info("refreshing…");
            return effects;
        }
        KeyCode::Char(c @ '1'..='9') => {
            if let Some(view) = ViewId::from_digit(c) {
                app.view = view;
            }
        }
        KeyCode::Tab => app.view = app.view.next(),
        KeyCode::BackTab => app.view = app.view.prev(),
        _ => {}
    }
    Vec::new()
}

/// The movement a key means in a list, if any.
pub fn nav_of(key: KeyEvent) -> Option<Nav> {
    Some(match key.code {
        KeyCode::Char('j') | KeyCode::Down => Nav::Down,
        KeyCode::Char('k') | KeyCode::Up => Nav::Up,
        KeyCode::Char('g') | KeyCode::Home => Nav::Top,
        KeyCode::Char('G') | KeyCode::End => Nav::Bottom,
        KeyCode::PageUp => Nav::PageUp,
        KeyCode::PageDown => Nav::PageDown,
        _ => return None,
    })
}

fn modal_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let Some(modal) = app.modal.take() else {
        return Vec::new();
    };
    match modal {
        Modal::Help => Vec::new(),
        Modal::Confirm {
            dialog,
            on_yes,
            on_no,
            on_alt,
        } => match key.code {
            KeyCode::Char(c) if dialog.confirms(c) => perform(app, on_yes),
            KeyCode::Char(c) if dialog.alt_confirms(c) && on_alt.is_some() => {
                on_alt.map(|a| perform(app, *a)).unwrap_or_default()
            }
            KeyCode::Char('n' | 'N') => on_no.map(|a| perform(app, a)).unwrap_or_default(),
            KeyCode::Char('q') | KeyCode::Esc => {
                // Cancelling a guide question cancels the review start it belongs to.
                if on_no == Some(Action::ContinueStart) {
                    app.reviews.plan = None;
                }
                Vec::new()
            }
            _ => {
                let mut dialog = dialog;
                if let Some(nav) = nav_of(key) {
                    dialog.scroll.nav(nav);
                }
                app.modal = Some(Modal::Confirm {
                    dialog,
                    on_yes,
                    on_no,
                    on_alt,
                });
                Vec::new()
            }
        },
        Modal::Picker {
            mut picker,
            mut actions,
        } => match key.code {
            KeyCode::Enter => match picker.chosen() {
                Some(i) if i < actions.len() => perform(app, actions.swap_remove(i)),
                _ => Vec::new(),
            },
            KeyCode::Esc | KeyCode::Char('q') => {
                if actions
                    .iter()
                    .any(|a| matches!(a, Action::ChooseGuide { .. }))
                {
                    app.reviews.plan = None;
                }
                Vec::new()
            }
            _ => {
                if let Some(nav) = nav_of(key) {
                    picker.nav(nav);
                }
                app.modal = Some(Modal::Picker { picker, actions });
                Vec::new()
            }
        },
        Modal::LabelPicker { item, picker } => item_edit::label_picker_key(app, item, picker, key),
        Modal::Notice(mut notice) => {
            if !matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
                if let Some(nav) = nav_of(key) {
                    notice.scroll.nav(nav);
                }
                app.modal = Some(Modal::Notice(notice));
            }
            Vec::new()
        }
    }
}

/// Carries out a confirmed or picked [`Action`].
pub fn perform(app: &mut App, action: Action) -> Vec<Effect> {
    match action {
        Action::CancelBuild { id } => {
            app.info("cancelling build…");
            vec![Effect::CancelBuild { id }]
        }
        Action::StartReviews { prs, effort } => reviews::plan_start(app, prs, effort),
        Action::ChooseGuide { project, path } => reviews::choose_guide(app, project, path),
        Action::RememberGuide { project, choice } => {
            let mut effects = vec![Effect::RememberGuide { project, choice }];
            effects.extend(reviews::continue_start(app));
            effects
        }
        Action::ContinueStart => reviews::continue_start(app),
        Action::CancelReview { id } => {
            app.info("cancelling review…");
            vec![Effect::CancelReview { id }]
        }
        Action::PostReview {
            id,
            allow_stale,
            expected,
        } => reviews::post(app, id, allow_stale, expected),
        Action::PostReviews { items, allow_stale } => reviews::post_many(app, items, allow_stale),
        Action::DiscardDraft => {
            app.reviews.editor = None;
            app.info("discarded the unsaved changes");
            Vec::new()
        }
        Action::ConfirmMilestone { item, milestone } => {
            item_edit::confirm_milestone(app, item, milestone)
        }
        Action::SetMilestone { item, milestone } => {
            app.info(format!("setting the milestone of {}…", item.label()));
            vec![Effect::SetMilestone { item, milestone }]
        }
        Action::EditLabels { item, add, remove } => {
            app.info(format!("changing the labels of {}…", item.label()));
            vec![Effect::EditLabels { item, add, remove }]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    #[test]
    fn number_keys_and_tab_switch_views() {
        let mut app = app();
        update(&mut app, key('4'));
        assert_eq!(app.view, ViewId::Builds);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(app.view, ViewId::Tasks);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(app.view, ViewId::Milestones);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(app.view, ViewId::Dashboard);
        update(&mut app, code(KeyCode::BackTab));
        assert_eq!(app.view, ViewId::Milestones);
        update(&mut app, key('9'));
        assert_eq!(app.view, ViewId::Milestones);
        update(&mut app, key('6'));
        assert_eq!(app.view, ViewId::Milestones);
        update(&mut app, key('2'));
        assert_eq!(app.view, ViewId::Reviews);
    }

    #[test]
    fn q_and_ctrl_c_quit() {
        let mut app = app();
        update(&mut app, key('q'));
        assert!(app.quit);
        let mut app = app_with_modal();
        update(&mut app, ctrl('c'));
        assert!(app.quit);
    }

    fn app_with_modal() -> App {
        let mut app = app();
        update(&mut app, key('?'));
        assert_eq!(app.modal, Some(Modal::Help));
        app
    }

    #[test]
    fn help_closes_on_any_key_and_swallows_it() {
        let mut app = app_with_modal();
        update(&mut app, key('q'));
        assert!(!app.quit);
        assert_eq!(app.modal, None);
    }

    #[test]
    fn init_fetches_local_data_but_not_github() {
        let mut app = app_fresh();
        let fx = app.init();
        for r in [
            Resource::Status,
            Resource::Builds,
            Resource::Reviews,
            Resource::Tasks,
        ] {
            assert!(fx.contains(&Effect::Fetch(r)), "{r:?}");
        }
        assert!(!fx.contains(&Effect::Fetch(Resource::MyPrs)));
    }

    #[test]
    fn switching_to_prs_fetches_github_data_once() {
        let mut app = app();
        let fx = update(&mut app, key('3'));
        assert!(fx.contains(&Effect::Fetch(Resource::MyPrs)));
        assert!(fx.contains(&Effect::Fetch(Resource::ReviewRequests)));
        assert_eq!(update(&mut app, key('3')), vec![]);
    }

    #[test]
    fn r_refetches_the_views_resources() {
        let mut app = app();
        update(&mut app, key('4'));
        let fx = update(&mut app, key('r'));
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)), "{fx:?}");
        assert!(fx.contains(&Effect::Fetch(Resource::Status)));
        // Still in flight: a second `r` waits for the answer, then refetches.
        assert!(!update(&mut app, key('r')).contains(&Effect::Fetch(Resource::Builds)));
        let fx = update(&mut app, Msg::Loaded(Loaded::Builds(vec![])));
        assert!(fx.is_empty(), "gap not over yet: {fx:?}");
        let fx = tick(&mut app, Duration::from_secs(2));
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)));
    }

    #[test]
    fn events_mark_affected_resources_for_refetch() {
        let mut app = app();
        assert_eq!(tick(&mut app, Duration::from_secs(2)), vec![]);
        let fx = update(&mut app, Msg::Event(event(7, "build.started")));
        assert_eq!(app.events.front().map(|e| e.seq), Some(7));
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)), "{fx:?}");
        assert!(fx.contains(&Effect::Fetch(Resource::Status)));
        // A burst right after is coalesced until the gap has passed.
        assert_eq!(
            update(&mut app, Msg::Event(event(8, "build.succeeded"))),
            vec![]
        );
        update(&mut app, Msg::Loaded(Loaded::Builds(vec![])));
        assert_eq!(tick(&mut app, Duration::from_millis(100)), vec![]);
        let fx = tick(&mut app, Duration::from_secs(1));
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)), "{fx:?}");
        assert!(!fx.contains(&Effect::Fetch(Resource::Tasks)));
    }

    #[test]
    fn reconnect_refetches_everything() {
        let mut app = app();
        update(
            &mut app,
            Msg::Connection(Connection::Disconnected {
                reason: "gone".into(),
            }),
        );
        update(&mut app, Msg::Connection(Connection::Connected));
        let fx = tick(&mut app, Duration::from_secs(2));
        assert!(fx.contains(&Effect::Fetch(Resource::Tasks)));
        assert_eq!(app.connection, Connection::Connected);
    }

    #[test]
    fn fetch_errors_show_in_the_status_line_and_expire() {
        let mut app = app();
        update(
            &mut app,
            Msg::FetchFailed {
                resource: Resource::Tasks,
                error: "boom".into(),
            },
        );
        let status = app.status.clone().unwrap();
        assert!(status.error);
        assert!(status.text.contains("boom"));
        tick(&mut app, ERROR_TTL);
        assert_eq!(app.status, None);
    }

    #[test]
    fn picker_performs_the_chosen_action() {
        let mut app = app();
        app.pick(
            Picker::new("pick", vec!["a".into(), "b".into()]),
            vec![
                Action::CancelBuild { id: "a".into() },
                Action::CancelBuild { id: "b".into() },
            ],
        );
        update(&mut app, key('j'));
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(fx.contains(&Effect::CancelBuild { id: "b".into() }));
        assert_eq!(app.modal, None);
    }

    #[test]
    fn edited_and_resumed_errors_are_reported() {
        let mut app = app();
        update(
            &mut app,
            Msg::Edited {
                target: crate::effect::EditTarget::ReviewSummary {
                    review_id: "x".into(),
                    session: 0,
                },
                result: Err("editor exited with 1".into()),
            },
        );
        assert!(app.status.as_ref().unwrap().text.contains("editor"));
    }
}
