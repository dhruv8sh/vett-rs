//! Who is asking: carried along every chain of requests, so a package calling another, or a
//! primitive, keeps the initiator, dry-run, project and call depth of what started it.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use serde_json::Value;
use vett_engine::{Initiator, MAX_DEPTH, Reach};
use vett_sdk::protocol::Error;

use crate::host::Caller;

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

/// The rows of a package limited to the projects in `wanted`: those whose `project` or
/// `repo` cell names one of them (by anything [`ProjectRef::matches`] accepts, looked up in
/// `known`), and those that name no project at all. `wanted` empty keeps everything.
pub fn scope_rows(rows: Vec<Value>, wanted: &[String], known: &[ProjectRef]) -> Vec<Value> {
    if wanted.is_empty() {
        return rows;
    }
    // A cell is plain text, a link's `label` or a badge's `text`.
    let cell = |row: &Value, key: &str| {
        let v = &row[key];
        v.as_str()
            .or_else(|| v["label"].as_str())
            .or_else(|| v["text"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    rows.into_iter()
        .filter(|row| {
            let (project, repo) = (cell(row, "project"), cell(row, "repo"));
            if project.is_none() && repo.is_none() {
                return true;
            }
            let named = |n: &str| wanted.iter().any(|w| w == n);
            let repo_named = |r: &str| wanted.iter().any(|w| w.eq_ignore_ascii_case(r));
            if project.as_deref().is_some_and(named) || repo.as_deref().is_some_and(repo_named) {
                return true;
            }
            known
                .iter()
                .filter(|p| {
                    project.as_deref().is_some_and(|n| p.name == n || p.id == n)
                        || repo.as_deref().is_some_and(|r| {
                            p.repo
                                .as_deref()
                                .is_some_and(|own| own.eq_ignore_ascii_case(r))
                        })
                })
                .any(|p| wanted.iter().any(|w| p.matches(w)))
        })
        .collect()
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
    /// What the packages further up the chain may do: a called package may do no more.
    ceiling: Option<Caller>,
    /// What whoever asked may do at all, however much the packages may.
    reach: Reach,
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
            ceiling: None,
            reach: Reach::Everything,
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

    /// Limits this and everything it leads to, whatever the packages may do.
    #[must_use]
    pub fn with_reach(mut self, reach: Reach) -> Self {
        self.reach = reach;
        self
    }

    pub fn reach(&self) -> Reach {
        self.reach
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

    /// `caller` with no more than every package that led here has.
    pub(crate) fn limit(&self, caller: &Caller) -> Caller {
        let mut out = caller.clone();
        if let Some(above) = &self.ceiling {
            out.caps &= above.caps;
            out.exec.retain(|p| above.exec.contains(p));
        }
        out
    }

    /// The context of the calls made by whom `caller` calls.
    #[must_use]
    pub(crate) fn limited(mut self, caller: &Caller) -> Self {
        self.ceiling = Some(self.limit(caller));
        self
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_projects_list_limits_the_rows() {
        let known = [ProjectRef {
            id: "1".into(),
            name: "vett".into(),
            root: PathBuf::from("/src/vett"),
            repo: Some("Owner/Vett".into()),
        }];
        let rows = vec![
            json!({"id": "a", "project": "vett"}),
            json!({"id": "b", "project": "other", "repo": "owner/other"}),
            json!({"id": "c", "repo": "owner/vett"}),
            json!({"id": "d", "project": {"label": "vett", "uri": "u"}}),
            json!({"id": "e"}),
        ];
        let ids = |wanted: &str| {
            scope_rows(rows.clone(), &[wanted.to_owned()], &known)
                .iter()
                .map(|r| r["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        for wanted in ["vett", "owner/vett", "/src/vett"] {
            assert_eq!(ids(wanted), ["a", "c", "d", "e"], "{wanted}");
        }
        assert_eq!(ids("nothing"), ["e"]);
        assert_eq!(scope_rows(rows.clone(), &[], &known).len(), 5);
    }
}
