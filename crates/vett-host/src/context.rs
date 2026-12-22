//! Who is asking: carried along every chain of requests, so a package calling another, or a
//! primitive, keeps the initiator, dry-run, project and call depth of what started it.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use vett_engine::{Initiator, MAX_DEPTH};
use vett_sdk::protocol::Error;

/// How many cross-package calls one request may make in total, so packages that call each
/// other cannot fan out without bound.
pub const CALL_BUDGET: u32 = 128;

/// A registered project, for matching a package's `projects` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRef {
    pub id: String,
    pub name: String,
    pub root: PathBuf,
    /// `owner/name`, when it has a GitHub remote.
    pub repo: Option<String>,
}

impl ProjectRef {
    /// Whether an entry of a `projects` list names this project.
    pub fn matches(&self, wanted: &str) -> bool {
        self.id == wanted
            || self.name == wanted
            || self
                .repo
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(wanted))
            || crate::files::expand_home(wanted) == self.root
    }
}

#[derive(Debug, Clone)]
pub struct Context {
    initiator: Initiator,
    dry_run: bool,
    confirmed: bool,
    project: Option<ProjectRef>,
    depth: u8,
    trace: u64,
    calls: Arc<AtomicU32>,
}

fn next_trace() -> u64 {
    // Above the trace ids anything else journaling in the same daemon counts from.
    static NEXT: AtomicU64 = AtomicU64::new(1 << 48);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Context {
    fn new(initiator: Initiator) -> Self {
        Self {
            initiator,
            dry_run: false,
            confirmed: false,
            project: None,
            depth: 0,
            trace: next_trace(),
            calls: Arc::new(AtomicU32::new(0)),
        }
    }

    /// A person pressed a key, clicked or ran a command.
    pub fn person() -> Self {
        Self::new(Initiator::Person)
    }

    /// Exactly `initiator`, for a caller that does its own confirming (the tab-model
    /// runtime and `vett run`), journaled under `trace`.
    pub fn for_call(initiator: Initiator, dry_run: bool, trace: u64) -> Self {
        let mut context = Self::new(initiator)
            .with_dry_run(dry_run)
            .with_confirmed(true);
        context.trace = trace;
        context
    }

    /// Nobody asked for effects: events, drawing and loading rows.
    pub fn hook() -> Self {
        Self::new(Initiator::Hook)
    }

    #[must_use]
    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    /// The person saw what a destructive call would do and agreed.
    #[must_use]
    pub fn with_confirmed(mut self, confirmed: bool) -> Self {
        self.confirmed = confirmed;
        self
    }

    #[must_use]
    pub fn with_project(mut self, project: Option<ProjectRef>) -> Self {
        self.project = project;
        self
    }

    /// The initiator primitives are gated with. A person who has not confirmed counts as
    /// unattended, so destructive calls are refused with a preview until they do.
    pub fn initiator(&self) -> Initiator {
        match self.initiator {
            Initiator::Person if !self.confirmed => Initiator::Unattended,
            other => other,
        }
    }

    pub fn dry_run(&self) -> bool {
        self.dry_run
    }

    pub fn project(&self) -> Option<&ProjectRef> {
        self.project.as_ref()
    }

    /// How many package calls deep this is.
    pub fn depth(&self) -> u8 {
        self.depth
    }

    /// Identifies the chain, for the journal.
    pub fn trace(&self) -> u64 {
        self.trace
    }

    /// The context of a call one package makes to another.
    pub(crate) fn nested(&self) -> Result<Self, Error> {
        if self.depth >= MAX_DEPTH {
            return Err(Error::new(
                "budget",
                format!(
                    "package calls are {MAX_DEPTH} deep (do packages call each other in a cycle?)"
                ),
            ));
        }
        if self.calls.fetch_add(1, Ordering::Relaxed) >= CALL_BUDGET {
            return Err(Error::new(
                "budget",
                format!("one request made more than {CALL_BUDGET} package calls"),
            ));
        }
        let mut next = self.clone();
        next.depth += 1;
        Ok(next)
    }
}
