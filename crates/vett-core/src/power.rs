//! Keeping the machine awake while vett works. Pure: the busy count, the mode and the
//! hold/release state machine with its release debounce. The inhibitor itself is the
//! `SleepInhibitor` port; [`crate::services::power`] drives it.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// The setting that picks the mode.
pub const KEEP_AWAKE_KEY: &str = "power.keep_awake";
/// The mode names, as the setting stores them.
pub const KEEP_AWAKE_MODES: &[&str] = &["off", "while_busy", "always"];
/// How long the work must stay idle before a `while_busy` inhibitor is released.
pub const RELEASE_DEBOUNCE: Duration = Duration::from_secs(10);

/// When vett keeps the machine from sleeping.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeepAwakeMode {
    Off,
    #[default]
    WhileBusy,
    Always,
}

impl KeepAwakeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::WhileBusy => "while_busy",
            Self::Always => "always",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Off, Self::WhileBusy, Self::Always]
            .into_iter()
            .find(|m| m.as_str() == s)
    }
}

impl fmt::Display for KeepAwakeMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The work going on right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Busy {
    pub reviews_running: usize,
    pub reviews_queued: usize,
    pub builds_running: usize,
    pub builds_queued: usize,
    /// Agent helper calls in flight (base advice, pull request and issue drafts).
    pub helpers: usize,
    /// Interactive agent sessions, which end with the daemon. They may be open for days, so
    /// they keep it from restarting but not the machine awake.
    pub agents: usize,
}

fn count(n: usize, one: &str, many: &str, what: &str) -> Option<String> {
    match n {
        0 => None,
        1 => Some(format!("1 {one} {what}")),
        n => Some(format!("{n} {many} {what}")),
    }
}

impl Busy {
    pub fn total(&self) -> usize {
        self.reviews_running
            + self.reviews_queued
            + self.builds_running
            + self.builds_queued
            + self.helpers
            + self.agents
    }

    /// E.g. `2 reviews running, 1 build queued`; `None` when idle.
    pub fn reason(&self) -> Option<String> {
        let parts: Vec<String> = [
            count(self.reviews_running, "review", "reviews", "running"),
            count(self.reviews_queued, "review", "reviews", "queued"),
            count(self.builds_running, "build", "builds", "running"),
            count(self.builds_queued, "build", "builds", "queued"),
            count(self.helpers, "agent call", "agent calls", "running"),
            count(self.agents, "agent session", "agent sessions", "open"),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// Counts work that is not in a queue, such as agent helper calls. Each [`BusyToken`] counts
/// once until it is dropped.
#[derive(Debug, Default)]
pub struct BusyCounter(AtomicUsize);

impl BusyCounter {
    pub fn enter(self: &Arc<Self>) -> BusyToken {
        self.0.fetch_add(1, Ordering::SeqCst);
        BusyToken(Arc::clone(self))
    }

    pub fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// One unit of busy work; dropping it ends it.
#[derive(Debug)]
pub struct BusyToken(Arc<BusyCounter>);

impl Drop for BusyToken {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What the caller must do with the inhibitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Take one inhibitor, with this reason.
    Acquire(String),
    /// Let go of the one held.
    Release,
}

/// Whether the machine is kept awake, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeepAwakeState {
    pub mode: KeepAwakeMode,
    pub active: bool,
    pub reason: Option<String>,
}

/// The reason given while `always` holds the inhibitor.
pub const ALWAYS_REASON: &str = "vett daemon running (keep_awake = always)";

/// Holds at most one inhibitor: `off` never, `always` all the time, `while_busy` while the
/// busy count is above 0 and for `debounce` after it reached 0.
#[derive(Debug, Clone)]
pub struct KeepAwake {
    debounce: Duration,
    held: bool,
    mode: KeepAwakeMode,
    /// When the work last became idle while held (`while_busy`).
    idle_since: Option<Timestamp>,
    reason: Option<String>,
}

impl KeepAwake {
    pub fn new(debounce: Duration) -> Self {
        Self {
            debounce,
            held: false,
            mode: KeepAwakeMode::default(),
            idle_since: None,
            reason: None,
        }
    }

    pub fn state(&self) -> KeepAwakeState {
        KeepAwakeState {
            mode: self.mode,
            active: self.held,
            reason: self.reason.clone(),
        }
    }

    /// Call when the caller could not take the inhibitor it was told to: it stays released
    /// (and is asked again at the next step).
    pub fn acquire_failed(&mut self) {
        self.held = false;
        self.reason = None;
    }

    /// Advances to `now` with `mode` and `busy`; returns what to do with the inhibitor.
    pub fn step(&mut self, now: Timestamp, mode: KeepAwakeMode, busy: &Busy) -> Option<Action> {
        self.mode = mode;
        match mode {
            KeepAwakeMode::Off => {
                self.idle_since = None;
                self.reason = None;
                self.release()
            }
            KeepAwakeMode::Always => {
                self.idle_since = None;
                self.reason = Some(ALWAYS_REASON.to_string());
                self.acquire(ALWAYS_REASON.to_string())
            }
            KeepAwakeMode::WhileBusy => match busy.reason() {
                Some(reason) => {
                    self.idle_since = None;
                    self.reason = Some(reason.clone());
                    self.acquire(reason)
                }
                None if !self.held => {
                    self.idle_since = None;
                    self.reason = None;
                    None
                }
                None => {
                    let since = *self.idle_since.get_or_insert(now);
                    let idle = now.duration_since(since);
                    if idle.unsigned_abs() >= self.debounce && !idle.is_negative() {
                        self.idle_since = None;
                        self.reason = None;
                        self.release()
                    } else {
                        None
                    }
                }
            },
        }
    }

    fn acquire(&mut self, reason: String) -> Option<Action> {
        if self.held {
            return None;
        }
        self.held = true;
        Some(Action::Acquire(reason))
    }

    fn release(&mut self) -> Option<Action> {
        if !self.held {
            return None;
        }
        self.held = false;
        Some(Action::Release)
    }
}
