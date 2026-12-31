//! The call context: who is calling, what they may do, and how. Built per call from cheap,
//! shared parts (`Arc`s and `Copy` values) so it lives on the stack.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use crate::caps::Caps;
use crate::error::PrimError;
use crate::journal::Journal;
use crate::reach::Reach;
use crate::services::Services;

/// How deep hooks and functions may call each other before the call fails with `Budget`.
pub const MAX_DEPTH: u8 = 4;

/// Where the calling code comes from. Decides the capability ceiling.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// Shipped with vett.
    FirstParty,
    /// The person's own packages.
    UserGlobal,
    /// A repository's own packages. Untrusted until the person grants them.
    Project { root: Arc<Path> },
    /// An out-of-process plugin.
    Plugin { name: Arc<str> },
}

impl Source {
    /// The most a package from this source may be granted before any trust grant.
    pub fn default_ceiling(&self) -> Caps {
        match self {
            Source::FirstParty | Source::UserGlobal => Caps::all(),
            Source::Project { .. } => {
                Caps::FORGE_READ | Caps::VCS_READ | Caps::STORE_READ | Caps::FS_READ
            }
            Source::Plugin { .. } => Caps::empty(),
        }
    }
}

/// What started this chain of calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Initiator {
    /// A person pressed a key, clicked or ran a command: they see and confirm effects.
    Person,
    /// A hook reacting to an event: nobody is watching.
    Hook,
    /// A script run without a person (scheduled, `vett run --yes`).
    Unattended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Live,
    /// Mutating primitives return a preview and change nothing.
    DryRun,
}

/// How a call into package code runs: who started it, live or preview, and the journal
/// chain it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallOpts {
    pub initiator: Initiator,
    pub mode: Mode,
    /// The call chain's id (from [`Journal::new_trace`]) so its journal entries can be found;
    /// `None` takes a fresh one.
    pub trace: Option<u64>,
    pub reach: Reach,
}

impl Default for CallOpts {
    /// A person, live.
    fn default() -> Self {
        CallOpts {
            initiator: Initiator::Person,
            mode: Mode::Live,
            trace: None,
            reach: Reach::Everything,
        }
    }
}

/// The package making a call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Caller {
    pub package: Arc<str>,
    pub source: Source,
}

impl Caller {
    pub fn new(package: impl Into<Arc<str>>, source: Source) -> Self {
        Caller {
            package: package.into(),
            source,
        }
    }
}

#[derive(Clone)]
pub struct Cx {
    services: Arc<Services>,
    caller: Caller,
    grant: Caps,
    /// Destructive primitives this caller may run without a person (from its manifest).
    confirm_free: Arc<[Arc<str>]>,
    /// Programs `exec.run` may run for a limited caller (from its grant).
    exec_allow: Arc<[Arc<str>]>,
    /// Whether `exec_allow` binds this caller whatever its source.
    exec_limited: bool,
    initiator: Initiator,
    mode: Mode,
    journal: Arc<Journal>,
    timeout: Option<Duration>,
    depth: u8,
    trace: u64,
    reach: Reach,
}

impl std::fmt::Debug for Cx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cx")
            .field("caller", &self.caller)
            .field("grant", &self.grant)
            .field("initiator", &self.initiator)
            .field("mode", &self.mode)
            .field("depth", &self.depth)
            .field("trace", &self.trace)
            .finish_non_exhaustive()
    }
}

impl Cx {
    /// A context for `caller`. The grant is clamped to the source's ceiling unless a trust
    /// grant widens it through [`Cx::with_trusted_grant`].
    pub fn new(
        services: Arc<Services>,
        journal: Arc<Journal>,
        caller: Caller,
        grant: Caps,
    ) -> Self {
        let grant = grant & caller.source.default_ceiling();
        Cx {
            services,
            caller,
            grant,
            confirm_free: Arc::from([]),
            exec_allow: Arc::from([]),
            exec_limited: false,
            initiator: Initiator::Person,
            mode: Mode::Live,
            journal,
            timeout: Some(Duration::from_secs(30)),
            depth: 0,
            trace: 0,
            reach: Reach::Everything,
        }
    }

    /// Sets the grant for a project package whose trust grant allows `trusted` beyond the
    /// default ceiling. The result never exceeds `declared ∩ (ceiling ∪ trusted)`.
    #[must_use]
    pub fn with_trusted_grant(mut self, declared: Caps, trusted: Caps) -> Self {
        self.grant = declared & (self.caller.source.default_ceiling() | trusted);
        self
    }

    /// Limits the caller to `reach`, whatever it was granted.
    #[must_use]
    pub fn with_reach(mut self, reach: Reach) -> Self {
        self.reach = reach;
        self.grant = reach.limit(self.grant);
        self
    }

    #[must_use]
    pub fn with_initiator(mut self, i: Initiator) -> Self {
        self.initiator = i;
        self
    }
    #[must_use]
    pub fn with_mode(mut self, m: Mode) -> Self {
        self.mode = m;
        self
    }
    #[must_use]
    pub fn with_timeout(mut self, t: Option<Duration>) -> Self {
        self.timeout = t;
        self
    }
    #[must_use]
    pub fn with_confirm_free(mut self, names: Arc<[Arc<str>]>) -> Self {
        self.confirm_free = names;
        self
    }
    #[must_use]
    pub fn with_exec_allow(mut self, programs: Arc<[Arc<str>]>) -> Self {
        self.exec_allow = programs;
        self
    }

    /// Limits `exec.run` to `programs` whatever the source, for callers whose grant names
    /// the programs (package executables).
    #[must_use]
    pub fn with_exec_limit(mut self, programs: Arc<[Arc<str>]>) -> Self {
        self.exec_allow = programs;
        self.exec_limited = true;
        self
    }

    /// The context `depth` calls deep, e.g. when a call chain continues in another VM.
    /// Past [`MAX_DEPTH`] it is a `Budget` error, like [`Cx::nested`].
    pub fn with_depth(mut self, depth: u8) -> Result<Cx, PrimError> {
        if depth > MAX_DEPTH {
            return Err(depth_error());
        }
        self.depth = depth;
        Ok(self)
    }

    #[must_use]
    pub fn with_trace(mut self, trace: u64) -> Self {
        self.trace = trace;
        self
    }

    /// The context for a nested call (a hook calling a function calling a primitive).
    pub fn nested(&self) -> Result<Cx, PrimError> {
        if self.depth >= MAX_DEPTH {
            return Err(depth_error());
        }
        let mut cx = self.clone();
        cx.depth += 1;
        Ok(cx)
    }

    pub fn service<T: std::any::Any + Send + Sync>(&self) -> Result<Arc<T>, PrimError> {
        self.services.get::<T>()
    }
    pub fn services(&self) -> &Arc<Services> {
        &self.services
    }
    pub fn caller(&self) -> &Caller {
        &self.caller
    }
    pub fn reach(&self) -> Reach {
        self.reach
    }
    pub fn grant(&self) -> Caps {
        self.grant
    }
    pub fn initiator(&self) -> Initiator {
        self.initiator
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
    pub fn is_dry_run(&self) -> bool {
        self.mode == Mode::DryRun
    }
    pub fn journal(&self) -> &Arc<Journal> {
        &self.journal
    }
    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }
    pub fn depth(&self) -> u8 {
        self.depth
    }
    pub fn trace(&self) -> u64 {
        self.trace
    }
    pub fn is_confirm_free(&self, primitive: &str) -> bool {
        self.confirm_free.iter().any(|n| &**n == primitive)
    }

    /// Whether `program` may run through `exec.run` for this caller. First-party and user
    /// callers are limited only by the `EXEC` cap, unless [`Cx::with_exec_limit`] was used.
    /// Those, and project packages, run only what their grant lists: a bare name (`cargo`) matches by name, a path must be listed exactly.
    pub fn exec_allowed(&self, program: &str) -> bool {
        if !self.exec_limited && !matches!(self.caller.source, Source::Project { .. }) {
            return true;
        }
        self.exec_allow.iter().any(|a| &**a == program)
    }
}

fn depth_error() -> PrimError {
    PrimError::new(
        crate::ErrKind::Budget,
        format!("call depth {MAX_DEPTH} exceeded (a hook or function calls itself?)"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx(source: Source, grant: Caps) -> Cx {
        Cx::new(
            Arc::new(Services::new()),
            Arc::new(Journal::new(8)),
            Caller::new("pkg", source),
            grant,
        )
    }

    #[test]
    fn grant_is_clamped_to_source_ceiling() {
        let root: Arc<Path> = Arc::from(Path::new("/r"));
        let c = cx(Source::Project { root }, Caps::all());
        assert_eq!(
            c.grant(),
            Source::Project {
                root: Arc::from(Path::new("/r"))
            }
            .default_ceiling()
        );
        assert!(!c.grant().contains(Caps::EXEC));
        assert_eq!(
            cx(Source::Plugin { name: "p".into() }, Caps::all()).grant(),
            Caps::empty()
        );
        assert_eq!(cx(Source::UserGlobal, Caps::EXEC).grant(), Caps::EXEC);
    }

    #[test]
    fn trust_widens_only_what_was_declared() {
        let root: Arc<Path> = Arc::from(Path::new("/r"));
        let c = cx(Source::Project { root }, Caps::empty())
            .with_trusted_grant(Caps::EXEC | Caps::FORGE_READ, Caps::EXEC | Caps::AGENT);
        assert_eq!(c.grant(), Caps::EXEC | Caps::FORGE_READ);
    }

    #[test]
    fn nesting_stops_at_max_depth() {
        let mut c = cx(Source::FirstParty, Caps::all());
        for _ in 0..MAX_DEPTH {
            c = c.nested().unwrap();
        }
        assert_eq!(c.depth(), MAX_DEPTH);
        assert_eq!(c.nested().unwrap_err().kind, crate::ErrKind::Budget);
    }

    #[test]
    fn an_exec_limit_binds_any_source() {
        let c = cx(Source::UserGlobal, Caps::EXEC)
            .with_exec_limit(Arc::from([Arc::<str>::from("git")]));
        assert!(c.exec_allowed("git"));
        assert!(!c.exec_allowed("rm"));
        assert!(!c.nested().unwrap().exec_allowed("rm"));
    }

    #[test]
    fn confirm_free_matches_exact_names() {
        let c = cx(Source::FirstParty, Caps::all())
            .with_confirm_free(Arc::from([Arc::<str>::from("worktree.remove")]));
        assert!(c.is_confirm_free("worktree.remove"));
        assert!(!c.is_confirm_free("worktree"));
    }

    #[test]
    fn with_depth_is_bounded() {
        let c = cx(Source::FirstParty, Caps::all());
        assert_eq!(c.clone().with_depth(MAX_DEPTH).unwrap().depth(), MAX_DEPTH);
        assert_eq!(
            c.with_depth(MAX_DEPTH + 1).unwrap_err().kind,
            crate::ErrKind::Budget
        );
    }

    #[test]
    fn exec_allowlist_applies_to_projects_only() {
        let allow: Arc<[Arc<str>]> =
            Arc::from([Arc::<str>::from("cargo"), Arc::<str>::from("/opt/x/lint")]);
        let root: Arc<Path> = Arc::from(Path::new("/r"));
        let p = cx(Source::Project { root }, Caps::all()).with_exec_allow(allow);
        assert!(p.exec_allowed("cargo"));
        assert!(p.exec_allowed("/opt/x/lint"));
        assert!(
            !p.exec_allowed("/tmp/evil/cargo"),
            "a path must be listed exactly"
        );
        assert!(!p.exec_allowed("./cargo"));
        assert!(!p.exec_allowed("rm"));
        assert!(!p.exec_allowed("lint"));
        assert!(cx(Source::UserGlobal, Caps::all()).exec_allowed("anything"));
    }

    #[test]
    fn defaults_are_safe() {
        let c = cx(Source::FirstParty, Caps::all());
        assert_eq!(c.mode(), Mode::Live);
        assert_eq!(c.initiator(), Initiator::Person);
        assert_eq!(c.timeout(), Some(Duration::from_secs(30)));
    }

    #[test]
    fn stays_on_the_stack() {
        assert!(
            std::mem::size_of::<Cx>() <= 128,
            "{}",
            std::mem::size_of::<Cx>()
        );
    }
}
