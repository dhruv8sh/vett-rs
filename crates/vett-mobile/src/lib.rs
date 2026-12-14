//! View-models for the vett Android client.
//!
//! Plain state plus `update(msg)`: no UI toolkit and no I/O, so the models are
//! tested on the host and the same code is driven by the egui views on the
//! phone. See `docs/superpowers/plans/2026-12-13-vett-android-egui.md`.
//!
//! The views follow the TUI's (`vett-tui`'s `ViewId`), so the two stay at parity.

pub mod badges;
pub mod inbox;

use vett_api::{
    BuildDto, ItemStateDto, MilestoneDto, PRIORITIES, ProjectDto, PullRequestDto, ReviewDraftDto,
    ReviewDto, SessionDto, SettingsDto, StatusDto, TaskDto, WorktreeRowDto,
};

/// The app's views, in the TUI's tab order.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum View {
    #[default]
    Dashboard,
    Reviews,
    Prs,
    Builds,
    Tasks,
    Milestones,
    Worktrees,
    Settings,
}

impl View {
    pub const ALL: [View; 8] = [
        Self::Dashboard,
        Self::Reviews,
        Self::Prs,
        Self::Builds,
        Self::Tasks,
        Self::Milestones,
        Self::Worktrees,
        Self::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Reviews => "Reviews",
            Self::Prs => "Pull requests",
            Self::Builds => "Builds",
            Self::Tasks => "Tasks",
            Self::Milestones => "Milestones",
            Self::Worktrees => "Worktrees",
            Self::Settings => "Settings",
        }
    }
}

/// A detail screen over the views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    Task {
        id: String,
    },
    Pr {
        repo: String,
        number: u64,
    },
    Review {
        id: String,
    },
    Build {
        id: String,
    },
    Milestone {
        repo: String,
        number: u64,
    },
    /// A build's log, followed while it runs.
    BuildLog {
        id: String,
    },
    /// Launching a task's agent session on the computer: the prompt and where it runs.
    Launch {
        task_id: String,
    },
    /// A background session's output, followed while it runs.
    SessionLog {
        id: String,
    },
}

/// Something that changes state in the daemon. Each is confirmed first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Post a drafted review; the daemon refuses if the draft changed since shown.
    PostReview {
        id: String,
        shown: ReviewDraftDto,
    },
    /// Cancel a queued review, stop a running one, or discard a draft.
    CancelReview {
        id: String,
    },
    CancelBuild {
        id: String,
    },
    RerunBuild {
        id: String,
    },
    SetTaskPriority {
        id: String,
        priority: String,
    },
    SetTaskStatus {
        id: String,
        status: String,
    },
    /// Queue an agent review of a pull request on the computer.
    StartReview {
        repo: String,
        number: u64,
    },
    /// Start a Claude Code session for a task on the computer: a terminal window there,
    /// or a background session whose output the phone follows.
    LaunchAgent {
        task_id: String,
        prompt: String,
        background: bool,
    },
}

impl Action {
    /// The question the confirmation sheet asks.
    pub fn question(&self) -> String {
        match self {
            Self::PostReview { .. } => "Post this review to GitHub?".into(),
            Self::CancelReview { .. } => "Cancel this review (a draft is discarded)?".into(),
            Self::CancelBuild { .. } => "Cancel this build?".into(),
            Self::RerunBuild { .. } => "Run this build again?".into(),
            Self::SetTaskPriority { priority, .. } => format!("Set priority to {priority}?"),
            Self::SetTaskStatus { status, .. } => format!("Mark as {}?", status.replace('_', " ")),
            Self::StartReview { number, .. } => {
                format!("Start an agent review of #{number} on your computer?")
            }
            Self::LaunchAgent {
                background: true, ..
            } => "Run an agent in the background on your computer?".into(),
            Self::LaunchAgent { .. } => "Open an agent session on your computer's screen?".into(),
        }
    }

    /// Whether it cannot be undone (shown in red).
    pub fn destructive(&self) -> bool {
        matches!(
            self,
            Self::PostReview { .. } | Self::CancelReview { .. } | Self::CancelBuild { .. }
        )
    }
}

/// A short message after an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub text: String,
    pub ok: bool,
    /// What tapping it opens (a notification's subject).
    pub open: Option<Screen>,
}

/// Whose log is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogSource {
    #[default]
    Build,
    Session,
}

/// The build or session log being shown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildLog {
    pub id: String,
    pub source: LogSource,
    pub text: String,
    pub next_offset: u64,
    pub finished: bool,
}

/// How often a running build's log is polled.
pub const LOG_POLL_MS: u64 = 1_500;
/// At most this much log is kept (the end of it).
pub const LOG_KEEP_BYTES: usize = 256 * 1024;

/// The state of the link to the daemon, as the phone sees it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Connecting,
    Connected,
    /// Lost or refused; the message is shown to the user.
    Offline(String),
}

/// What the shell can fetch. Project-scoped ones name the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resource {
    Status,
    Projects,
    Tasks {
        project_id: String,
    },
    Prs {
        repo: String,
    },
    Reviews {
        repo: String,
    },
    Builds {
        project_id: String,
    },
    Milestones {
        repo: String,
    },
    Worktrees {
        repo: String,
    },
    Settings {
        project_id: String,
    },
    /// Background agent sessions (all projects).
    Sessions,
}

/// A fetched resource.
#[derive(Debug, Clone, PartialEq)]
pub enum Loaded {
    Status(Box<StatusDto>),
    Projects(Vec<ProjectDto>),
    Tasks(Vec<TaskDto>),
    Prs(Vec<PullRequestDto>),
    Reviews(Vec<ReviewDto>),
    Builds(Vec<BuildDto>),
    Milestones(Vec<MilestoneDto>),
    Worktrees(Vec<WorktreeRowDto>),
    Settings(Box<SettingsDto>),
    Sessions(Vec<SessionDto>),
}

/// An input: a daemon reply, an event, or a tap.
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// A connection attempt started.
    Connecting,
    Connected,
    Disconnected(String),
    Loaded(Loaded),
    SelectProject(String),
    Show(View),
    Open(Screen),
    /// The system back gesture or button.
    Back,
    /// Pull to refresh, or an event saying the data changed.
    Refresh,
    /// Filter the current list (case-insensitive substring).
    Search(String),
    /// Ask to do something: opens the confirmation.
    Ask(Action),
    /// The confirmation's answer.
    Confirm(bool),
    /// An action ended: what to tell the user, or why it failed.
    Done(Result<String, String>),
    DismissToast,
    /// A notification from the daemon arrived while the app is open.
    Notified(inbox::PhoneNotification),
    LogChunk {
        id: String,
        data: String,
        next_offset: u64,
        finished: bool,
    },
}

/// What the shell must do after an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Fetch(Resource),
    Act(Action),
    /// Fetch a build's (or session's) log from `offset` after `delay_ms`.
    FetchBuildLog {
        id: String,
        source: LogSource,
        offset: u64,
        delay_ms: u64,
    },
    /// Drop the current connection and open a new one after `delay_ms`.
    Reconnect {
        delay_ms: u64,
    },
    /// Back on the dashboard: leave the app (Android finishes the activity).
    Exit,
}

/// Wait before reconnect attempt `n` (0-based): 1s, 2s, 4s, ... capped at 30s.
#[must_use]
pub fn reconnect_delay_ms(failures: u32) -> u64 {
    const MAX_MS: u64 = 30_000;
    1_000u64
        .checked_shl(failures.min(15))
        .unwrap_or(MAX_MS)
        .min(MAX_MS)
}

/// The dashboard's numbers: what needs the user now.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Summary {
    pub drafted_reviews: usize,
    pub running_reviews: usize,
    pub prs_needing_attention: usize,
    pub open_prs: usize,
    pub running_builds: usize,
    pub failed_builds: usize,
    pub active_tasks: usize,
}

/// The whole app's state.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Dashboard {
    projects: Vec<ProjectDto>,
    selected: Option<String>,
    status: Option<StatusDto>,
    tasks: Vec<TaskDto>,
    prs: Vec<PullRequestDto>,
    reviews: Vec<ReviewDto>,
    builds: Vec<BuildDto>,
    milestones: Vec<MilestoneDto>,
    worktrees: Vec<WorktreeRowDto>,
    settings: Option<SettingsDto>,
    sessions: Vec<SessionDto>,
    view: View,
    /// Screens opened over the views; the last one is shown.
    stack: Vec<Screen>,
    connection: Connection,
    /// Failed connection attempts since the last success.
    failures: u32,
    search: String,
    confirm: Option<Action>,
    toast: Option<Toast>,
    log: Option<BuildLog>,
}

/// Whether any of `fields` contains `query` (already lowercase), ignoring case.
fn matches(query: &str, fields: &[&str]) -> bool {
    query.is_empty() || fields.iter().any(|f| f.to_lowercase().contains(query))
}

impl Dashboard {
    #[must_use]
    pub fn search(&self) -> &str {
        &self.search
    }

    #[must_use]
    pub fn confirm(&self) -> Option<&Action> {
        self.confirm.as_ref()
    }

    #[must_use]
    pub fn toast(&self) -> Option<&Toast> {
        self.toast.as_ref()
    }

    #[must_use]
    pub fn log(&self) -> Option<&BuildLog> {
        self.log.as_ref()
    }

    fn query(&self) -> String {
        self.search.trim().to_lowercase()
    }

    #[must_use]
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    #[must_use]
    pub fn projects(&self) -> &[ProjectDto] {
        &self.projects
    }

    #[must_use]
    pub fn selected(&self) -> Option<&ProjectDto> {
        let id = self.selected.as_deref()?;
        self.projects.iter().find(|p| p.id == id)
    }

    #[must_use]
    pub fn view(&self) -> View {
        self.view
    }

    /// The detail screen shown, or `None` on a view.
    #[must_use]
    pub fn screen(&self) -> Option<&Screen> {
        self.stack.last()
    }

    #[must_use]
    pub fn status(&self) -> Option<&StatusDto> {
        self.status.as_ref()
    }

    #[must_use]
    pub fn task(&self, id: &str) -> Option<&TaskDto> {
        self.tasks.iter().find(|t| t.id == id)
    }

    #[must_use]
    pub fn pr(&self, repo: &str, number: u64) -> Option<&PullRequestDto> {
        self.prs
            .iter()
            .find(|p| p.repo == repo && p.number == number)
    }

    #[must_use]
    pub fn review(&self, id: &str) -> Option<&ReviewDto> {
        self.reviews.iter().find(|r| r.id == id)
    }

    #[must_use]
    pub fn build(&self, id: &str) -> Option<&BuildDto> {
        self.builds.iter().find(|b| b.id == id)
    }

    #[must_use]
    pub fn milestone(&self, repo: &str, number: u64) -> Option<&MilestoneDto> {
        self.milestones
            .iter()
            .find(|m| m.repo == repo && m.number == number)
    }

    /// The selected project's open PRs matching the search, the ones needing
    /// attention first (failing CI or conflicts, then changes requested, then
    /// the rest, drafts last), then most recently updated.
    #[must_use]
    pub fn prs(&self) -> Vec<&PullRequestDto> {
        self.prs_matching(&self.query())
    }

    fn prs_matching(&self, q: &str) -> Vec<&PullRequestDto> {
        let Some(repo) = self.selected().map(|p| p.repo.as_str()) else {
            return Vec::new();
        };
        self.prs
            .iter()
            .filter(|p| p.repo == repo && p.state == ItemStateDto::Open)
            .filter(|p| {
                matches(
                    q,
                    &[&p.title, &p.author, &p.head_ref, &p.number.to_string()],
                )
            })
            .collect()
    }

    /// The selected project's tasks matching the search, most urgent first,
    /// then most recently updated.
    #[must_use]
    pub fn tasks(&self) -> Vec<&TaskDto> {
        self.tasks_matching(&self.query())
    }

    fn tasks_matching(&self, q: &str) -> Vec<&TaskDto> {
        let Some(id) = self.selected.as_deref() else {
            return Vec::new();
        };
        self.tasks
            .iter()
            .filter(|t| t.project_id == id && matches(q, &[&t.name, &t.branch, &t.status]))
            .collect()
    }

    /// The selected project's reviews matching the search: drafted (waiting on
    /// the user) first, then running, queued, and the finished ones, newest
    /// first within each.
    #[must_use]
    pub fn reviews(&self) -> Vec<&ReviewDto> {
        self.reviews_matching(&self.query())
    }

    fn reviews_matching(&self, q: &str) -> Vec<&ReviewDto> {
        let Some(repo) = self.selected().map(|p| p.repo.as_str()) else {
            return Vec::new();
        };
        self.reviews
            .iter()
            .filter(|r| r.repo == repo)
            .filter(|r| matches(q, &[&r.title, &r.author, &r.state, &r.number.to_string()]))
            .collect()
    }

    /// Builds matching the search: running, then queued, then finished, newest
    /// first within each.
    #[must_use]
    pub fn builds(&self) -> Vec<&BuildDto> {
        let q = self.query();
        self.builds
            .iter()
            .filter(|b| matches(&q, &[&b.command, &b.state, &b.ran_on]))
            .collect()
    }

    /// Open milestones matching the search, earliest due first (no due date last).
    #[must_use]
    pub fn milestones(&self) -> Vec<&MilestoneDto> {
        let q = self.query();
        self.milestones
            .iter()
            .filter(|m| m.state == vett_api::MilestoneStateDto::Open && matches(&q, &[&m.title]))
            .collect()
    }

    /// Worktrees matching the search: ones with agents first, then dirty, then
    /// suggested for removal.
    #[must_use]
    pub fn worktrees(&self) -> Vec<&WorktreeRowDto> {
        let q = self.query();
        self.worktrees
            .iter()
            .filter(|w| matches(&q, &[&w.path, w.branch.as_deref().unwrap_or(""), &w.kind]))
            .collect()
    }

    /// A task's background sessions, newest first.
    #[must_use]
    pub fn sessions_of(&self, task_id: &str) -> Vec<&SessionDto> {
        self.sessions
            .iter()
            .filter(|s| s.task_id == task_id)
            .collect()
    }

    #[must_use]
    pub fn session(&self, id: &str) -> Option<&SessionDto> {
        self.sessions.iter().find(|s| s.id == id)
    }

    #[must_use]
    pub fn settings(&self) -> Option<&SettingsDto> {
        self.settings.as_ref()
    }

    #[must_use]
    pub fn summary(&self) -> Summary {
        // Counts ignore the search box.
        let prs = self.prs_matching("");
        let reviews = self.reviews_matching("");
        Summary {
            drafted_reviews: reviews.iter().filter(|r| r.state == "drafted").count(),
            running_reviews: reviews
                .iter()
                .filter(|r| matches!(r.state.as_str(), "running" | "queued"))
                .count(),
            prs_needing_attention: prs.iter().filter(|p| badges::pr_attention(p) < 2).count(),
            open_prs: prs.len(),
            running_builds: self
                .builds
                .iter()
                .filter(|b| matches!(b.state.as_str(), "running" | "queued"))
                .count(),
            failed_builds: self.builds.iter().filter(|b| b.state == "failed").count(),
            active_tasks: self
                .tasks_matching("")
                .iter()
                .filter(|t| matches!(t.status.as_str(), "claimed" | "in_progress" | "in_review"))
                .count(),
        }
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::Connecting => {
                self.connection = Connection::Connecting;
                Vec::new()
            }
            Msg::Connected => {
                self.connection = Connection::Connected;
                self.failures = 0;
                vec![
                    Effect::Fetch(Resource::Status),
                    Effect::Fetch(Resource::Projects),
                ]
            }
            Msg::Disconnected(why) => {
                // Several requests failing together are one outage: one reconnect.
                let already = matches!(self.connection, Connection::Offline(_));
                self.connection = Connection::Offline(why);
                if already {
                    return Vec::new();
                }
                let delay_ms = reconnect_delay_ms(self.failures);
                self.failures = self.failures.saturating_add(1);
                vec![Effect::Reconnect { delay_ms }]
            }
            Msg::Loaded(loaded) => self.loaded(loaded),
            Msg::SelectProject(id) => {
                if !self.projects.iter().any(|p| p.id == id)
                    || self.selected.as_deref() == Some(&id)
                {
                    return Vec::new();
                }
                self.selected = Some(id);
                self.stack.clear();
                self.fetch_project()
            }
            Msg::Show(view) => {
                self.view = view;
                self.stack.clear();
                self.search.clear();
                self.log = None;
                Vec::new()
            }
            msg @ (Msg::Open(_) | Msg::Back) => self.navigate(msg),
            Msg::Search(query) => {
                self.search = query;
                Vec::new()
            }
            Msg::Ask(action) => {
                self.confirm = Some(action);
                Vec::new()
            }
            Msg::Confirm(yes) => match self.confirm.take() {
                Some(action) if yes => vec![Effect::Act(action)],
                _ => Vec::new(),
            },
            Msg::Done(result) => {
                let ok = result.is_ok();
                self.toast = Some(match result {
                    Ok(text) => Toast {
                        text,
                        ok: true,
                        open: None,
                    },
                    Err(text) => Toast {
                        text,
                        ok: false,
                        open: None,
                    },
                });
                if ok {
                    // A launched agent shows up in its task's sessions: go back there.
                    self.stack.pop_if(|s| matches!(s, Screen::Launch { .. }));
                    self.update(Msg::Refresh)
                } else {
                    Vec::new()
                }
            }
            Msg::DismissToast => {
                self.toast = None;
                Vec::new()
            }
            Msg::Notified(n) => {
                self.notified(n);
                Vec::new()
            }
            Msg::LogChunk {
                id,
                data,
                next_offset,
                finished,
            } => self.log_chunk(id, &data, next_offset, finished),
            Msg::Refresh => match self.connection {
                Connection::Connected => {
                    let mut fx = vec![Effect::Fetch(Resource::Status)];
                    fx.extend(self.fetch_project());
                    fx
                }
                // Pull to refresh while offline: try again now.
                Connection::Offline(_) => vec![Effect::Reconnect { delay_ms: 0 }],
                Connection::Connecting => Vec::new(),
            },
        }
    }

    fn navigate(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::Open(screen) => {
                if self.stack.last() == Some(&screen) {
                    return Vec::new();
                }
                let log = match &screen {
                    Screen::BuildLog { id } => Some((id, LogSource::Build)),
                    Screen::SessionLog { id } => Some((id, LogSource::Session)),
                    _ => None,
                };
                let fx = match log {
                    Some((id, source)) => {
                        self.log = Some(BuildLog {
                            id: id.clone(),
                            source,
                            ..BuildLog::default()
                        });
                        vec![Effect::FetchBuildLog {
                            id: id.clone(),
                            source,
                            offset: 0,
                            delay_ms: 0,
                        }]
                    }
                    None => Vec::new(),
                };
                self.stack.push(screen);
                fx
            }
            Msg::Back if self.confirm.is_some() => {
                self.confirm = None;
                Vec::new()
            }
            Msg::Back => {
                if let Some(Screen::BuildLog { .. } | Screen::SessionLog { .. }) = self.stack.last()
                {
                    self.log = None;
                }
                if self.stack.pop().is_some() {
                    Vec::new()
                } else if self.view != View::Dashboard {
                    self.view = View::Dashboard;
                    Vec::new()
                } else {
                    vec![Effect::Exit]
                }
            }
            _ => Vec::new(),
        }
    }

    fn notified(&mut self, n: inbox::PhoneNotification) {
        let text = if n.body.is_empty() {
            n.title
        } else {
            format!("{} · {}", n.title, n.body)
        };
        self.toast = Some(Toast {
            text,
            ok: true,
            open: n.open,
        });
    }

    fn log_chunk(
        &mut self,
        id: String,
        data: &str,
        next_offset: u64,
        finished: bool,
    ) -> Vec<Effect> {
        let Some(log) = self.log.as_mut().filter(|l| l.id == id) else {
            return Vec::new(); // closed meanwhile
        };
        log.text.push_str(data);
        if log.text.len() > LOG_KEEP_BYTES {
            let mut cut = log.text.len() - LOG_KEEP_BYTES;
            while !log.text.is_char_boundary(cut) {
                cut += 1;
            }
            log.text.drain(..cut);
        }
        log.next_offset = next_offset;
        log.finished = finished;
        if finished {
            Vec::new()
        } else {
            vec![Effect::FetchBuildLog {
                id,
                source: log.source,
                offset: next_offset,
                delay_ms: LOG_POLL_MS,
            }]
        }
    }

    fn loaded(&mut self, loaded: Loaded) -> Vec<Effect> {
        match loaded {
            Loaded::Status(s) => self.status = Some(*s),
            Loaded::Projects(projects) => {
                self.projects = projects;
                let still_there = self
                    .selected
                    .as_deref()
                    .is_some_and(|id| self.projects.iter().any(|p| p.id == id));
                if !still_there {
                    self.selected = self.projects.first().map(|p| p.id.clone());
                }
                return self.fetch_project();
            }
            // Sorted once here, so the views only filter each frame.
            Loaded::Tasks(mut v) => {
                v.sort_by(|a, b| {
                    priority_rank(&a.priority)
                        .cmp(&priority_rank(&b.priority))
                        .then_with(|| b.updated_at.cmp(&a.updated_at))
                });
                self.tasks = v;
            }
            Loaded::Prs(mut v) => {
                v.sort_by(|a, b| {
                    badges::pr_attention(a)
                        .cmp(&badges::pr_attention(b))
                        .then_with(|| b.updated_at.cmp(&a.updated_at))
                });
                self.prs = v;
            }
            Loaded::Reviews(mut v) => {
                v.sort_by(|a, b| {
                    review_rank(&a.state)
                        .cmp(&review_rank(&b.state))
                        .then_with(|| b.queued_at.cmp(&a.queued_at))
                });
                self.reviews = v;
            }
            Loaded::Builds(mut v) => {
                v.sort_by(|a, b| {
                    build_rank(&a.state)
                        .cmp(&build_rank(&b.state))
                        .then_with(|| b.queued_at.cmp(&a.queued_at))
                });
                self.builds = v;
            }
            Loaded::Milestones(mut v) => {
                v.sort_by(|a, b| match (&a.due_on, &b.due_on) {
                    (Some(x), Some(y)) => x.cmp(y),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => a.title.cmp(&b.title),
                });
                self.milestones = v;
            }
            Loaded::Worktrees(mut v) => {
                v.sort_by_cached_key(|w| {
                    let busy = w.agents.as_ref().is_some_and(|a| !a.is_empty());
                    (
                        !busy,
                        w.dirty != Some(true),
                        w.suggestion.is_some(),
                        w.path.clone(),
                    )
                });
                self.worktrees = v;
            }
            Loaded::Settings(s) => self.settings = Some(*s),
            Loaded::Sessions(v) => self.sessions = v,
        }
        Vec::new()
    }

    /// Everything the selected project's views show.
    fn fetch_project(&self) -> Vec<Effect> {
        let Some(p) = self.selected() else {
            return Vec::new();
        };
        let (id, repo) = (p.id.clone(), p.repo.clone());
        [
            Resource::Tasks {
                project_id: id.clone(),
            },
            Resource::Prs { repo: repo.clone() },
            Resource::Reviews { repo: repo.clone() },
            Resource::Builds {
                project_id: id.clone(),
            },
            Resource::Milestones { repo: repo.clone() },
            Resource::Worktrees { repo },
            Resource::Settings { project_id: id },
            Resource::Sessions,
        ]
        .into_iter()
        .map(Effect::Fetch)
        .collect()
    }
}

/// Unknown priorities sort after every known one.
fn priority_rank(priority: &str) -> usize {
    PRIORITIES
        .iter()
        .position(|p| *p == priority)
        .unwrap_or(PRIORITIES.len())
}

fn review_rank(state: &str) -> u8 {
    match state {
        "drafted" => 0,
        "running" => 1,
        "queued" => 2,
        _ => 3,
    }
}

fn build_rank(state: &str) -> u8 {
    match state {
        "running" => 0,
        "queued" => 1,
        _ => 2,
    }
}

#[cfg(test)]
mod tests;
