//! Everything that can happen to the [`App`](crate::app::App): input, time, daemon events and
//! the results of [`Effect`](crate::effect::Effect)s.

use std::time::Instant;

use crossterm::event::KeyEvent;
use trd_api::{
    BuildDto, BuildLogDto, EventDto, ListDto, PullRequestDto, ReviewDto, ReviewRequestDto,
    StatusDto, TaskDto,
};

/// A piece of daemon data the TUI fetches as a whole and keeps in
/// [`Data`](crate::app::Data).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Resource {
    Status,
    Builds,
    Reviews,
    Tasks,
    /// Open PRs authored by the current user, across projects (asks GitHub).
    MyPrs,
    /// Open PRs awaiting the current user's review, across projects (asks GitHub).
    ReviewRequests,
}

impl Resource {
    pub const ALL: [Resource; 6] = [
        Self::Status,
        Self::Builds,
        Self::Reviews,
        Self::Tasks,
        Self::MyPrs,
        Self::ReviewRequests,
    ];

    /// Backed by GitHub (`gh`): slow and rate limited, so only fetched while a view shows it.
    pub fn is_forge(self) -> bool {
        matches!(self, Self::MyPrs | Self::ReviewRequests)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Builds => "builds",
            Self::Reviews => "reviews",
            Self::Tasks => "tasks",
            Self::MyPrs => "my PRs",
            Self::ReviewRequests => "review requests",
        }
    }

    /// The resources a daemon event of `kind` may have changed.
    pub fn affected_by(kind: &str) -> &'static [Resource] {
        let family = kind.split('.').next().unwrap_or(kind);
        match family {
            "build" => &[Self::Builds, Self::Status],
            "review" => &[Self::Reviews, Self::Status, Self::ReviewRequests],
            "task" | "worktree" => &[Self::Tasks],
            "project" | "daemon" => &Self::ALL,
            _ => &[],
        }
    }
}

/// A fetched resource.
#[derive(Debug, Clone, PartialEq)]
pub enum Loaded {
    Status(StatusDto),
    Builds(Vec<BuildDto>),
    Reviews(Vec<ReviewDto>),
    Tasks(Vec<TaskDto>),
    MyPrs(ListDto<PullRequestDto>),
    ReviewRequests(ListDto<ReviewRequestDto>),
}

impl Loaded {
    pub fn resource(&self) -> Resource {
        match self {
            Self::Status(_) => Resource::Status,
            Self::Builds(_) => Resource::Builds,
            Self::Reviews(_) => Resource::Reviews,
            Self::Tasks(_) => Resource::Tasks,
            Self::MyPrs(_) => Resource::MyPrs,
            Self::ReviewRequests(_) => Resource::ReviewRequests,
        }
    }
}

/// State of the daemon event stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Connected,
    /// The stream dropped (or never opened); the runtime retries with backoff.
    Disconnected {
        reason: String,
    },
}

/// The outcome of a mutating [`Effect`](crate::effect::Effect).
#[derive(Debug, Clone, PartialEq)]
pub enum Done {
    BuildCancelled(Box<BuildDto>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Key(KeyEvent),
    /// Sent a few times a second; drives periodic refreshes and log polling.
    Tick {
        now: Instant,
        wall: jiff::Timestamp,
    },
    /// A daemon event from the SSE stream.
    Event(EventDto),
    Connection(Connection),
    Loaded(Loaded),
    FetchFailed {
        resource: Resource,
        error: String,
    },
    BuildLog {
        id: String,
        chunk: BuildLogDto,
    },
    BuildLogFailed {
        id: String,
        error: String,
    },
    Done(Done),
    /// A mutating effect, or opening a URL, failed. `what` says what was attempted.
    Failed {
        what: String,
        error: String,
    },
    /// An [`Effect::Suspend`](crate::effect::Effect::Suspend) command finished.
    Resumed {
        tag: String,
        result: Result<(), String>,
    },
    /// An [`Effect::Edit`](crate::effect::Effect::Edit) finished: the edited text, or why
    /// there is none (editor failed, file unreadable).
    Edited {
        tag: String,
        result: Result<String, String>,
    },
}
