//! Desktop notifications: which events notify (and under which settings), what they say, and
//! how bursts are coalesced. Pure: sending is the `Notifier` port, the settings and the seen
//! review requests are read by [`crate::services::notify`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Timestamp;
use crate::event::{Event, EventKind};

/// The master switch.
pub const ENABLED_KEY: &str = "notifications.enabled";
/// How often the daemon polls for new review requests.
pub const POLL_SECS_KEY: &str = "notifications.poll_secs";
/// Toggle of [`EventKind::ReviewRequested`] (and of the poller itself).
pub const REVIEW_REQUESTED_KEY: &str = "notifications.review_requested";
/// Toggle of [`EventKind::ReviewPosted`]: a review and its comments sent to GitHub.
pub const POSTED_KEY: &str = "notifications.posted";
/// Toggle of [`EventKind::WorktreeRemovable`].
pub const WORKTREE_REMOVABLE_KEY: &str = "notifications.worktree_removable";
/// Where the poller keeps the review requests it has seen (a JSON list of `repo#number`).
pub const SEEN_REQUESTS_STATE: &str = "notify.seen_requests";
/// Where the daemon keeps the removable worktree paths it has already announced.
pub const SEEN_REMOVABLE_STATE: &str = "notify.seen_removable";

/// More than this many notifications within [`BURST_WINDOW`] are coalesced into one.
pub const BURST: usize = 3;
pub const BURST_WINDOW: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Urgency {
    Low,
    Normal,
    Critical,
}

impl Urgency {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::Critical => "critical",
        }
    }
}

/// One desktop notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub title: String,
    pub body: String,
    pub urgency: Urgency,
    /// Opened (with `open_with`) when the notification's action is clicked.
    pub action_url: Option<String>,
    /// What it is about, e.g. `review.drafted`; coalesced summaries count by tag.
    pub tag: String,
    /// The browser command (`apps.browser`, split); empty: the system's opener.
    #[serde(default)]
    pub open_with: Vec<String>,
    /// What a phone opens when the notification is tapped; `None` for summaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
}

/// The thing a notification is about, as a phone opens it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// `review`, `build`, `session` or `task`.
    pub kind: String,
    pub id: String,
}

/// The [`Target`] of `event`: its kind's family and the payload's `id`.
pub fn target_for(event: &Event) -> Option<Target> {
    let kind = match event.kind {
        EventKind::ReviewDrafted | EventKind::ReviewFailed | EventKind::ReviewPosted => "review",
        EventKind::BuildFailed | EventKind::BuildSucceeded => "build",
        EventKind::SessionStarted | EventKind::SessionFinished => "session",
        _ => return None,
    };
    let id = text(&event.payload, "id")?;
    Some(Target {
        kind: kind.to_string(),
        id: id.to_string(),
    })
}

impl Notification {
    pub fn new(tag: &str, title: String, body: String, urgency: Urgency) -> Self {
        Self {
            title,
            body,
            urgency,
            action_url: None,
            tag: tag.to_string(),
            open_with: Vec::new(),
            target: None,
        }
    }

    #[must_use]
    pub fn with_url(mut self, url: Option<String>) -> Self {
        self.action_url = url.filter(|u| u.starts_with("https://") || u.starts_with("http://"));
        self
    }
}

/// The settings that must all be on (besides [`ENABLED_KEY`]) for `kind` to notify; empty
/// when it never does.
pub fn toggles(kind: EventKind) -> &'static [&'static str] {
    match kind {
        EventKind::ReviewDrafted => &["notifications.review_drafted"],
        EventKind::ReviewFailed => &["notifications.review_failed"],
        EventKind::ReviewPosted => &[POSTED_KEY],
        EventKind::ReviewRequested => &[REVIEW_REQUESTED_KEY],
        EventKind::BuildFailed => &["notifications.build_finished"],
        EventKind::BuildSucceeded => &[
            "notifications.build_finished",
            "notifications.build_success",
        ],
        EventKind::PrCreated | EventKind::IssueCreated => &["notifications.created"],
        EventKind::PrMerged => &["notifications.merged"],
        EventKind::CostCap => &["notifications.cost_cap"],
        EventKind::WorktreeRemovable => &[WORKTREE_REMOVABLE_KEY],
        EventKind::UpdateAvailable | EventKind::Updated => &[crate::update::NOTIFY_KEY],
        EventKind::SessionFinished => &["notifications.session_finished"],
        EventKind::SessionStarted => &["notifications.session_launched"],
        _ => &[],
    }
}

fn text<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

/// `owner/name#number` from a payload's `repo` and `number`.
fn item_ref(payload: &Value) -> String {
    let repo = text(payload, "repo").unwrap_or("?");
    match payload.get("number").and_then(Value::as_u64) {
        Some(n) => format!("{repo}#{n}"),
        None => repo.to_string(),
    }
}

/// The first line of `s`, at most `max` characters, without control characters.
pub fn one_line(s: &str, max: usize) -> String {
    let line = s
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let mut out: String = line.chars().filter(|c| !c.is_control()).take(max).collect();
    if line.chars().count() > max {
        out.push('…');
    }
    out
}

fn verdict_words(verdict: &str) -> &str {
    match verdict {
        "approve" => "approve",
        "request_changes" => "request changes",
        "comment" => "comment",
        other => other,
    }
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What `event` says as a notification; `None` for events that never notify.
#[allow(clippy::too_many_lines)]
pub fn notification_for(event: &Event) -> Option<Notification> {
    let p = &event.payload;
    let tag = event.kind.as_str();
    let url = |key: &str| text(p, key).map(str::to_string);
    let n = match event.kind {
        EventKind::ReviewDrafted => {
            let verdict = verdict_words(text(p, "verdict").unwrap_or("drafted"));
            let comments = p.get("comments").and_then(Value::as_u64).unwrap_or(0);
            Notification::new(
                tag,
                format!("vett: review drafted — {}", item_ref(p)),
                format!("{verdict} · {}", plural(comments, "comment", "comments")),
                Urgency::Normal,
            )
            .with_url(url("pr_url"))
        }
        EventKind::ReviewFailed => Notification::new(
            tag,
            format!("vett: review failed — {}", item_ref(p)),
            one_line(text(p, "reason").unwrap_or("the review failed"), 160),
            Urgency::Normal,
        )
        .with_url(url("pr_url")),
        EventKind::ReviewPosted => {
            let verdict = verdict_words(text(p, "verdict").unwrap_or("posted"));
            let comments = p.get("comments").and_then(Value::as_u64).unwrap_or(0);
            Notification::new(
                tag,
                format!("vett: review posted — {}", item_ref(p)),
                format!(
                    "{verdict} · {} sent",
                    plural(comments, "comment", "comments")
                ),
                Urgency::Low,
            )
            .with_url(url("url").or_else(|| url("pr_url")))
        }
        EventKind::ReviewRequested => Notification::new(
            tag,
            format!("vett: review requested — {}", item_ref(p)),
            match (text(p, "title"), text(p, "author")) {
                (Some(t), Some(a)) => format!("{} (by {a})", one_line(t, 120)),
                (Some(t), None) => one_line(t, 120),
                _ => "a pull request awaits your review".to_string(),
            },
            Urgency::Normal,
        )
        .with_url(url("url")),
        EventKind::BuildFailed | EventKind::BuildSucceeded => {
            let ok = event.kind == EventKind::BuildSucceeded;
            let command = one_line(text(p, "command").unwrap_or("build"), 60);
            let body = if ok {
                "succeeded".to_string()
            } else {
                match (
                    p.get("exit_code").and_then(Value::as_i64),
                    text(p, "reason"),
                ) {
                    (_, Some(reason)) => one_line(reason, 160),
                    (Some(code), None) => format!("exited with status {code}"),
                    (None, None) => "failed".to_string(),
                }
            };
            Notification::new(
                tag,
                format!(
                    "vett: build {} — {command}",
                    if ok { "succeeded" } else { "failed" }
                ),
                body,
                if ok { Urgency::Low } else { Urgency::Normal },
            )
        }
        EventKind::PrCreated | EventKind::IssueCreated => {
            let what = if event.kind == EventKind::PrCreated {
                "pull request opened"
            } else {
                "issue created"
            };
            Notification::new(
                tag,
                format!("vett: {what} — {}", item_ref(p)),
                one_line(text(p, "title").unwrap_or(""), 160),
                Urgency::Low,
            )
            .with_url(url("url"))
        }
        EventKind::PrMerged => {
            let method = text(p, "method").unwrap_or("?");
            let body = match text(p, "task_slug") {
                Some(slug) => format!("merged with {method} · task {slug} is done"),
                None => format!("merged with {method}"),
            };
            let web = match (text(p, "repo"), p.get("number").and_then(Value::as_u64)) {
                (Some(repo), Some(n)) => Some(format!("https://github.com/{repo}/pull/{n}")),
                _ => None,
            };
            Notification::new(
                tag,
                format!("vett: pull request merged — {}", item_ref(p)),
                body,
                Urgency::Low,
            )
            .with_url(web)
        }
        EventKind::CostCap => {
            let reached = text(p, "level") == Some("reached");
            let cap = text(p, "cap").unwrap_or("?");
            let spent = text(p, "spent").unwrap_or("?");
            let scope = text(p, "scope").unwrap_or("all projects");
            Notification::new(
                tag,
                if reached {
                    format!("vett: daily cost cap ${cap} reached")
                } else {
                    format!("vett: 80% of the daily cost cap (${cap})")
                },
                format!(
                    "${spent} spent today ({scope}){}",
                    if reached {
                        "; new background agent calls are refused until midnight"
                    } else {
                        ""
                    }
                ),
                if reached {
                    Urgency::Critical
                } else {
                    Urgency::Normal
                },
            )
        }
        EventKind::WorktreeRemovable => {
            let project = text(p, "project").unwrap_or("?");
            let branch = text(p, "branch");
            let path = text(p, "path").unwrap_or("");
            let reason = text(p, "reason").unwrap_or("merged");
            let title = match branch {
                Some(b) => format!("vett: worktree removable — {project} ({b})"),
                None => format!("vett: worktree removable — {project}"),
            };
            Notification::new(tag, title, format!("{path} ({reason})"), Urgency::Low)
        }
        EventKind::UpdateAvailable => {
            let latest = text(p, "latest").unwrap_or("?");
            let current = text(p, "current").unwrap_or("?");
            let body = if text(p, "auto") == Some("install") {
                format!("vett {current} is running; it updates itself once vett is idle")
            } else {
                format!("vett {current} is running; update with `vett update`")
            };
            Notification::new(
                tag,
                format!("vett: version {latest} is available"),
                body,
                Urgency::Low,
            )
            .with_url(url("notes_url"))
        }
        EventKind::Updated => {
            let from = text(p, "from").unwrap_or("?");
            let to = text(p, "to").unwrap_or("?");
            let rolled_back = p.get("rolled_back").and_then(Value::as_bool) == Some(true);
            Notification::new(
                tag,
                if rolled_back {
                    format!("vett: rolled back to {to}")
                } else {
                    format!("vett: updated to {to}")
                },
                format!(
                    "from {from}; the daemon restarts on it once idle{}",
                    if rolled_back {
                        ""
                    } else {
                        " · see what changed"
                    }
                ),
                Urgency::Low,
            )
            .with_url(url("notes_url"))
        }
        // Only launches from a phone are announced: someone else may be holding it.
        EventKind::SessionStarted => {
            let origin = text(p, "origin")?.strip_prefix("device:")?;
            Notification::new(
                tag,
                format!("vett: {origin} launched a session"),
                format!(
                    "{} · {}",
                    text(p, "task").unwrap_or("?"),
                    text(p, "how").unwrap_or("window")
                ),
                Urgency::Normal,
            )
        }
        EventKind::SessionFinished => {
            let body = match p.get("exit_code").and_then(Value::as_i64) {
                Some(0) => "finished".to_string(),
                Some(code) => format!("exited with status {code}"),
                None => "stopped".to_string(),
            };
            Notification::new(
                tag,
                format!("vett: session ended — {}", text(p, "task").unwrap_or("?")),
                body,
                Urgency::Normal,
            )
        }
        _ => return None,
    };
    Some(n)
}

/// `(singular, plural)` of what a tag counts, for summaries.
fn noun(tag: &str) -> (&'static str, &'static str) {
    match tag {
        "review.drafted" => ("review drafted", "reviews drafted"),
        "session.started" => ("session launched", "sessions launched"),
        "session.finished" => ("session ended", "sessions ended"),
        "review.failed" => ("review failed", "reviews failed"),
        "review.posted" => ("review posted", "reviews posted"),
        "review.requested" => ("review requested", "reviews requested"),
        "build.failed" => ("build failed", "builds failed"),
        "build.succeeded" => ("build succeeded", "builds succeeded"),
        "pr.created" => ("pull request opened", "pull requests opened"),
        "pr.merged" => ("pull request merged", "pull requests merged"),
        "issue.created" => ("issue created", "issues created"),
        "cost.cap" => ("cost cap warning", "cost cap warnings"),
        "worktree.removable" => ("worktree removable", "worktrees removable"),
        "vett.update_available" => ("update available", "updates available"),
        "vett.updated" => ("update installed", "updates installed"),
        _ => ("notification", "notifications"),
    }
}

/// One notification standing for `held` (at least two): `vett: 5 reviews drafted`, or with
/// several kinds `vett: 5 notifications` and the counts in the body.
pub fn summary(held: &[Notification]) -> Notification {
    let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
    for n in held {
        *counts.entry(n.tag.as_str()).or_default() += 1;
    }
    let total = held.len() as u64;
    let urgency = held
        .iter()
        .map(|n| n.urgency)
        .max()
        .unwrap_or(Urgency::Normal);
    let parts: Vec<String> = counts
        .iter()
        .map(|(tag, n)| {
            let (one, many) = noun(tag);
            plural(*n, one, many)
        })
        .collect();
    let (title, tag) = if counts.len() == 1 {
        (format!("vett: {}", parts[0]), held[0].tag.clone())
    } else {
        (
            format!("vett: {total} notifications"),
            "summary".to_string(),
        )
    };
    let body = if counts.len() == 1 {
        held.iter()
            .take(5)
            .map(|n| n.title.trim_start_matches("vett: ").to_string())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        parts.join(", ")
    };
    Notification {
        title,
        body,
        urgency,
        action_url: None,
        tag,
        open_with: held[0].open_with.clone(),
        target: None,
    }
}

/// Coalesces bursts: up to [`BURST`] notifications within [`BURST_WINDOW`] go out at once;
/// later ones are held and go out as one [`summary`] when the window ends (a single held
/// one goes out as itself). Time comes from the caller, so tests drive it with a fake clock.
#[derive(Debug, Default)]
pub struct Throttle {
    sent: VecDeque<Timestamp>,
    held: Vec<Notification>,
    flush_at: Option<Timestamp>,
}

fn plus_window(t: Timestamp) -> Timestamp {
    t.checked_add(jiff::SignedDuration::try_from(BURST_WINDOW).unwrap_or_default())
        .unwrap_or(t)
}

impl Throttle {
    /// What to send now for `n` arriving at `now`.
    pub fn push(&mut self, now: Timestamp, n: Notification) -> Vec<Notification> {
        let mut out = self.flush(now);
        while self.sent.front().is_some_and(|t| plus_window(*t) <= now) {
            self.sent.pop_front();
        }
        if self.held.is_empty() && self.sent.len() < BURST {
            self.sent.push_back(now);
            out.push(n);
            return out;
        }
        self.held.push(n);
        if self.flush_at.is_none() {
            self.flush_at = Some(plus_window(now));
        }
        out
    }

    /// When held notifications are due.
    pub fn due(&self) -> Option<Timestamp> {
        self.flush_at
    }

    /// What is due at `now`: the held ones as one summary, once the window has ended.
    pub fn flush(&mut self, now: Timestamp) -> Vec<Notification> {
        match self.flush_at {
            Some(at) if at <= now => {}
            _ => return Vec::new(),
        }
        self.flush_at = None;
        let held = std::mem::take(&mut self.held);
        self.sent.push_back(now);
        match held.len() {
            0 => Vec::new(),
            1 => held,
            _ => vec![summary(&held)],
        }
    }
}

/// The key a review request is remembered by.
pub fn request_key(repo: &str, number: u64) -> String {
    format!("{repo}#{number}")
}

/// The review requests of `current` not in `seen`. `None` (never polled since notifications
/// were enabled) seeds: nothing is new.
pub fn new_requests(seen: Option<&BTreeSet<String>>, current: &BTreeSet<String>) -> Vec<String> {
    match seen {
        None => Vec::new(),
        Some(seen) => current.difference(seen).cloned().collect(),
    }
}
