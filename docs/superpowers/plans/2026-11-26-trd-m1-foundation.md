# vett M1 (Foundation) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship a working `vett` binary whose auto-started daemon serves project registration, GitHub PR/issue listing and worktree listing over a Unix-socket HTTP API, with a scriptable CLI (`--json`, stable exit codes) and a minimal `vett setup`.

**Architecture:** Hexagonal Cargo workspace. `vett-core` holds domain types, port traits and application services with no I/O. Adapter crates implement the ports (`gh`, `git`, SQLite, clock/ids). `vett-daemon` is the only composition root and serves axum over a peer-checked Unix socket. `vett-cli` (the `vett` binary) talks to the daemon only through `vett-client` and `vett-api`.

**Tech Stack:** Rust 2024 edition, tokio, axum 0.8, hyper 1 (client), rusqlite (bundled), clap 4 (derive), comfy-table, dialoguer, serde/serde_json, jiff, uuid v7, thiserror, async-trait, tracing, `dist` (cargo-dist) for releases.

**Spec:** `docs/superpowers/specs/2026-11-26-vett-architecture-design.md`. Read §3, §5, §6, §15 and §22 (the M1 row) before starting.

## Global Constraints

- Binary name is `vett`. The crate is `vett-cli`, with `[[bin]] name = "vett"`.
- Platforms: Linux and macOS only. Use Unix APIs freely; do not add Windows code paths.
- `unsafe_code = "forbid"` in every crate.
- `vett-core` must not depend on tokio, any adapter crate, or perform I/O.
- Adapter crates never depend on each other. Shared infrastructure lives in `vett-proc` (process running) and `vett-paths` (filesystem locations), which are not adapters.
- `vett-cli` depends on `vett-client`, `vett-api` and `vett-paths`. It links `vett-daemon` only so that `vett daemon` can call `vett_daemon::run`.
- Daemon API paths are versioned under `/v1`. Error responses use the envelope `{"error":{"code","message","hint"}}`.
- Exit codes (spec §15.2): 0 ok, 1 internal, 2 usage/invalid, 3 not found, 4 refused/conflict, 5 dependency missing/auth, 6 daemon unavailable, 7 forge unavailable/rate-limited.
- With `--json`, every command prints exactly one JSON document on stdout, including errors (as the envelope).
- `VETT_HOME=<dir>` relocates all state to `<dir>/{config,data,run}`. `VETT_RUNTIME_DIR` overrides only the socket directory. `VETT_NO_AUTOSTART=1` disables daemon autostart. `VETT_LOG` sets the daemon log filter.
- Build and test through `justrust` (`justrust check`, `justrust test -p <crate>`, `justrust clippy`), not raw cargo. `cargo fmt`, `cargo add` and `cargo tree` stay cargo.
- Commit at the end of every task on a feature branch `m1-foundation` (create it in Task 1 before the first commit).

## Review Focus

1. Two `vett` commands started at the same moment with no daemon running: both succeed, and exactly one daemon survives. (Task 11: autostart keeps polling after its own child exits. Task 14: test `concurrent_commands_share_one_daemon`.)
2. `vett list … --current` run from a subdirectory or from a linked git worktree resolves to the owning project, not to a new one. (Task 7: test `discover_from_linked_worktree_returns_main_root`. Task 3: test `register_from_worktree_reuses_project`. Task 14: test `list_from_subdirectory_resolves_the_same_project`.)
3. One registered repo that is deleted or inaccessible: the other repos' results are still shown, with a warning, and the exit code is 0. If every repo fails, the command fails with that error's exit code. (Task 3 tests. Task 9: test `prs_partial_failure_returns_warning`.)
4. A stale socket or pid file left by a crash or `kill -9`: the next command starts a fresh daemon. A second foreground `vett daemon` exits 4 with "already running". (Task 9: lock tests. Task 10: `run_serves_on_a_private_socket_and_refuses_a_second_instance`. Task 14: tests `stale_socket_is_replaced` and `second_foreground_daemon_is_refused`.)
5. `vett daemon stop` while an event-stream client (`vett events`, later the TUI) is connected: the daemon still exits within seconds. (Task 10: test `sse_stream_ends_on_shutdown`. Task 14: test `stop_with_event_client_connected`.)

---

## File Structure

```
Cargo.toml                                  workspace root (virtual manifest)
.gitignore
deny.toml                                   (Task 16)
dist-workspace.toml                         (Task 16)
.github/workflows/ci.yml                    (Task 16)
crates/
  vett-core/src/{lib,ids,error,project,event,forge,vcs,ports}.rs
  vett-core/src/services/{mod,events,projects,forge_query,worktrees}.rs
  vett-core/tests/{model,services}.rs
  vett-testkit/src/{lib,fakes,builders,contract}.rs
  vett-proc/src/lib.rs
  vett-paths/src/lib.rs
  vett-api/src/{lib,error,dto,routes}.rs
  vett-api/tests/api.rs
  vett-testkit/tests/mem_store.rs
  vett-client/src/{lib,error,sse}.rs
  vett-client/tests/client.rs
  vett-daemon/src/{lib,config,lock,listener,bus,state,error,convert,run}.rs
  vett-daemon/src/routes/{mod,system,projects,forge,worktrees,events,setup}.rs
  vett-daemon/tests/api.rs
  vett-cli/src/{main,cli,ctx,output}.rs
  vett-cli/src/commands/{mod,daemon,status,project,list,setup,events}.rs
  vett-cli/tests/e2e.rs
  adapters/vett-system/src/lib.rs
  adapters/vett-store-sqlite/src/lib.rs
  adapters/vett-store-sqlite/tests/store.rs
  adapters/vett-forge-gh/src/{lib,args,parse}.rs
  adapters/vett-forge-gh/tests/{gh,fixtures/pr_list.json,fixtures/issue_list.json}
  adapters/vett-vcs-git/src/{lib,parse}.rs
  adapters/vett-vcs-git/tests/git.rs
```

Workspace members are listed explicitly in the root `Cargo.toml`. Each task that creates a crate adds it to `members` and to `[workspace.dependencies]`.

---

### Task 1: Workspace skeleton and `vett-core` domain types

**Files:**
- Delete: `src/main.rs`
- Replace: `Cargo.toml`
- Create: `.gitignore`, `crates/vett-core/Cargo.toml`, `crates/vett-core/src/{lib,ids,error,project,event,forge,vcs}.rs`, `crates/vett-core/tests/model.rs`

**Interfaces:**
- Produces:
  - `vett_core::ids::ProjectId(pub Uuid)`, with `Display`, `FromStr`, serde transparent
  - `vett_core::error::{PortErrorKind, PortError, CoreError, CoreResult<T>}`
  - `vett_core::project::{RepoSlug, Project, ParseSlugError}`
  - `vett_core::event::{EventKind, NewEvent, Event}`
  - `vett_core::forge::{ItemState, StateFilter, ListQuery, PullRequest, Issue}`
  - `vett_core::vcs::{RepoInfo, WorktreeEntry}`
  - `vett_core::Timestamp`, a re-export of `jiff::Timestamp`

- [ ] **Step 1: Create the branch and replace the root manifest**

```bash
git checkout -b m1-foundation
git rm -q --cached -r src 2>/dev/null; rm -rf src
```

`Cargo.toml`:

```toml
[workspace]
resolver = "3"
members = ["crates/vett-core"]

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.89"
publish = false
repository = "https://github.com/dhruv8sh/vett-rs"

[workspace.lints.rust]
unsafe_code = "forbid"

[workspace.lints.clippy]
pedantic = { level = "warn", priority = -1 }
module_name_repetitions = "allow"
missing_errors_doc = "allow"
missing_panics_doc = "allow"
must_use_candidate = "allow"

[workspace.dependencies]
vett-core = { path = "crates/vett-core" }

anyhow = "1"
async-trait = "0.1"
axum = "0.8"
bytes = "1"
clap = { version = "4.5", features = ["derive", "env"] }
comfy-table = "7"
dialoguer = "0.11"
directories = "6"
futures = "0.3"
http-body-util = "0.1"
hyper = { version = "1", features = ["client", "http1"] }
hyper-util = { version = "0.1", features = ["tokio"] }
jiff = { version = "0.2", features = ["serde"] }
percent-encoding = "2"
rusqlite = { version = "0.37", features = ["bundled"] }
rustix = { version = "1", features = ["process"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
serde_urlencoded = "0.7"
thiserror = "2"
tokio = { version = "1", features = ["full"] }
tokio-stream = { version = "0.1", features = ["sync"] }
toml = "0.9"
tower = { version = "0.5", features = ["util"] }
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
uuid = { version = "1", features = ["v7", "serde"] }
which = "7"

assert_cmd = "2"
tempfile = "3"
```

`.gitignore`:

```
/target
```

`crates/vett-core/Cargo.toml`:

```toml
[package]
name = "vett-core"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
async-trait.workspace = true
futures.workspace = true
jiff.workspace = true
serde.workspace = true
serde_json.workspace = true
thiserror.workspace = true
uuid.workspace = true

[dev-dependencies]
tokio.workspace = true

[lints]
workspace = true
```

- [ ] **Step 2: Write the failing model tests**

`crates/vett-core/tests/model.rs`:

```rust
use vett_core::error::{PortError, PortErrorKind};
use vett_core::event::EventKind;
use vett_core::ids::ProjectId;
use vett_core::project::RepoSlug;

#[test]
fn repo_slug_parses_and_displays() {
    let slug: RepoSlug = "acme/widget".parse().unwrap();
    assert_eq!(slug, RepoSlug::new("acme", "widget"));
    assert_eq!(slug.to_string(), "acme/widget");
}

#[test]
fn repo_slug_rejects_malformed_input() {
    for bad in ["", "acme", "acme/", "/widget", "a/b/c"] {
        assert!(bad.parse::<RepoSlug>().is_err(), "{bad:?} should be rejected");
    }
}

#[test]
fn event_kind_round_trips_through_its_string_form() {
    for kind in EventKind::ALL {
        assert_eq!(EventKind::parse(kind.as_str()), Some(kind));
        let json = serde_json::to_string(&kind).unwrap();
        assert_eq!(json, format!("\"{}\"", kind.as_str()));
    }
    assert_eq!(EventKind::ProjectRegistered.as_str(), "project.registered");
    assert_eq!(EventKind::parse("nope"), None);
}

#[test]
fn port_error_carries_hint() {
    let err = PortError::new(PortErrorKind::Auth, "not logged in").with_hint("run `gh auth login`");
    assert_eq!(err.to_string(), "not logged in");
    assert_eq!(err.hint.as_deref(), Some("run `gh auth login`"));
}

#[test]
fn project_id_parses_its_display_form() {
    let id = ProjectId(uuid::Uuid::from_u128(7));
    assert_eq!(id.to_string().parse::<ProjectId>().unwrap(), id);
}
```

`uuid` and `serde_json` are normal dependencies of `vett-core`, so the integration test can use them without extra dev-dependencies.

- [ ] **Step 3: Run the tests and confirm they fail**

Run: `justrust test -p vett-core`
Expected: compile errors (modules `error`, `event`, `ids`, `project` do not exist).

- [ ] **Step 4: Implement the domain types**

`crates/vett-core/src/lib.rs`:

```rust
//! Domain types, application services and port traits for trd. No I/O lives here.

pub mod error;
pub mod event;
pub mod forge;
pub mod ids;
pub mod project;
pub mod vcs;

pub use jiff::Timestamp;
```

`crates/vett-core/src/ids.rs`:

```rust
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }
    };
}

id_type!(
    /// Identifies a registered project.
    ProjectId
);
```

`crates/vett-core/src/error.rs`:

```rust
use serde::{Deserialize, Serialize};

/// Category of an adapter failure, independent of which tool failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortErrorKind {
    NotFound,
    /// A required external tool is not installed.
    Missing,
    /// A host or service could not be reached, or timed out.
    Unavailable,
    Auth,
    Conflict,
    Invalid,
    RateLimited,
    Internal,
}

/// Error returned by every port. `hint` is shown to the user verbatim.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[error("{message}")]
pub struct PortError {
    pub kind: PortErrorKind,
    pub message: String,
    pub hint: Option<String>,
}

impl PortError {
    pub fn new(kind: PortErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), hint: None }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(PortErrorKind::Internal, message)
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

/// Error returned by application services.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CoreError {
    #[error(transparent)]
    Port(#[from] PortError),
    #[error("{what} not found")]
    NotFound { what: String },
    #[error("{message}")]
    Invalid { message: String, hint: Option<String> },
}

pub type CoreResult<T> = Result<T, CoreError>;
```

`crates/vett-core/src/project.rs`:

```rust
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::ids::ProjectId;

/// A GitHub repository in `owner/name` form.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RepoSlug {
    pub owner: String,
    pub name: String,
}

impl RepoSlug {
    pub fn new(owner: impl Into<String>, name: impl Into<String>) -> Self {
        Self { owner: owner.into(), name: name.into() }
    }
}

impl fmt::Display for RepoSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not an `owner/name` repository")]
pub struct ParseSlugError(pub String);

impl FromStr for RepoSlug {
    type Err = ParseSlugError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.split_once('/') {
            Some((owner, name)) if !owner.is_empty() && !name.is_empty() && !name.contains('/') => {
                Ok(Self::new(owner, name))
            }
            _ => Err(ParseSlugError(s.to_string())),
        }
    }
}

/// A registered local repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub root: PathBuf,
    pub repo: RepoSlug,
    pub default_branch: String,
    pub registered_at: Timestamp,
}
```

`crates/vett-core/src/event.rs`:

```rust
use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::ids::ProjectId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    #[serde(rename = "daemon.started")]
    DaemonStarted,
    #[serde(rename = "project.registered")]
    ProjectRegistered,
    #[serde(rename = "project.removed")]
    ProjectRemoved,
}

impl EventKind {
    pub const ALL: [EventKind; 3] = [Self::DaemonStarted, Self::ProjectRegistered, Self::ProjectRemoved];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DaemonStarted => "daemon.started",
            Self::ProjectRegistered => "project.registered",
            Self::ProjectRemoved => "project.removed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// An event before the store has assigned its sequence number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewEvent {
    pub kind: EventKind,
    pub project: Option<ProjectId>,
    pub payload: serde_json::Value,
}

/// A persisted event. `seq` increases strictly in append order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub at: Timestamp,
    pub kind: EventKind,
    pub project: Option<ProjectId>,
    pub payload: serde_json::Value,
}
```

`crates/vett-core/src/forge.rs`:

```rust
use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::project::RepoSlug;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Open,
    Closed,
    Merged,
}

/// `Closed` means "not open": closed and merged items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateFilter {
    Open,
    Closed,
}

impl StateFilter {
    pub fn matches(self, state: ItemState) -> bool {
        match self {
            Self::Open => state == ItemState::Open,
            Self::Closed => state != ItemState::Open,
        }
    }
}

/// `mine` means "authored by me" for pull requests and "assigned to me" for issues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListQuery {
    pub state: StateFilter,
    pub mine: bool,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: ItemState,
    pub is_draft: bool,
    pub url: String,
    pub head_ref: String,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub assignees: Vec<String>,
    pub state: ItemState,
    pub labels: Vec<String>,
    pub url: String,
    pub updated_at: Timestamp,
}
```

`crates/vett-core/src/vcs.rs`:

```rust
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::project::RepoSlug;

/// What `Vcs::discover` learns about the repository containing a path.
/// `root` is always the main checkout, even when discovered from a linked worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoInfo {
    pub root: PathBuf,
    pub repo: Option<RepoSlug>,
    pub default_branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: String,
    pub detached: bool,
    pub bare: bool,
}
```

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-core`
Expected: 5 tests pass.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml .gitignore crates/vett-core docs
git commit -m "feat(core): workspace skeleton and domain types"
```

---

### Task 2: Port traits and `vett-testkit` fakes with the store contract

**Files:**
- Create: `crates/vett-core/src/ports.rs`
- Modify: `crates/vett-core/src/lib.rs` (add `pub mod ports;`)
- Create: `crates/vett-testkit/Cargo.toml`, `crates/vett-testkit/src/{lib,fakes,builders,contract}.rs`
- Modify: `Cargo.toml` (add member `crates/vett-testkit` and workspace dep `vett-testkit = { path = "crates/vett-testkit" }`)

**Interfaces:**
- Consumes: the Task 1 types.
- Produces:

```rust
// vett_core::ports
pub trait Clock: Send + Sync { fn now(&self) -> Timestamp; }
pub trait IdGen: Send + Sync { fn new_uuid(&self) -> Uuid; }
pub trait Publisher: Send + Sync { fn publish(&self, event: &Event); }
#[async_trait] pub trait Store: Send + Sync {
    async fn insert_project(&self, project: &Project) -> Result<(), PortError>;   // Conflict on duplicate id, name or root
    async fn list_projects(&self) -> Result<Vec<Project>, PortError>;
    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError>;
    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError>;
    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError>;
    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError>;
}
#[async_trait] pub trait Forge: Send + Sync {
    async fn list_prs(&self, repo: &RepoSlug, query: &ListQuery) -> Result<Vec<PullRequest>, PortError>;
    async fn list_issues(&self, repo: &RepoSlug, query: &ListQuery) -> Result<Vec<Issue>, PortError>;
    async fn current_user(&self) -> Result<String, PortError>;
}
#[async_trait] pub trait Vcs: Send + Sync {
    async fn discover(&self, path: &Path) -> Result<RepoInfo, PortError>;      // NotFound when not in a repo
    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError>;
}
```

  - `vett_testkit::fakes::{FixedClock, SeqIds, MemStore, FakeForge, FakeVcs, RecordingPublisher}`
  - `vett_testkit::builders::{ts, slug, pr, issue, repo_info, project, worktree}`
  - `vett_testkit::contract::store_contract`

- [ ] **Step 1: Write the port traits**

`crates/vett-core/src/ports.rs`:

```rust
//! Traits the core calls. Adapters implement them; `vett-testkit` provides fakes.

use std::path::Path;

use async_trait::async_trait;
use uuid::Uuid;

use crate::Timestamp;
use crate::error::PortError;
use crate::event::{Event, NewEvent};
use crate::forge::{Issue, ListQuery, PullRequest};
use crate::ids::ProjectId;
use crate::project::{Project, RepoSlug};
use crate::vcs::{RepoInfo, WorktreeEntry};

pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

pub trait IdGen: Send + Sync {
    fn new_uuid(&self) -> Uuid;
}

/// Receives every event after it has been persisted.
pub trait Publisher: Send + Sync {
    fn publish(&self, event: &Event);
}

#[async_trait]
pub trait Store: Send + Sync {
    /// Fails with `PortErrorKind::Conflict` when the id, name or root is already used.
    async fn insert_project(&self, project: &Project) -> Result<(), PortError>;
    async fn list_projects(&self) -> Result<Vec<Project>, PortError>;
    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError>;
    /// Returns whether a project was deleted.
    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError>;
    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError>;
    /// Events with `seq > after_seq`, oldest first, at most `limit`.
    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError>;
}

#[async_trait]
pub trait Forge: Send + Sync {
    async fn list_prs(&self, repo: &RepoSlug, query: &ListQuery) -> Result<Vec<PullRequest>, PortError>;
    async fn list_issues(&self, repo: &RepoSlug, query: &ListQuery) -> Result<Vec<Issue>, PortError>;
    /// Login of the authenticated user.
    async fn current_user(&self) -> Result<String, PortError>;
}

#[async_trait]
pub trait Vcs: Send + Sync {
    /// Fails with `PortErrorKind::NotFound` when `path` is not inside a git repository.
    async fn discover(&self, path: &Path) -> Result<RepoInfo, PortError>;
    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError>;
}
```

Add `pub mod ports;` to `crates/vett-core/src/lib.rs`.

- [ ] **Step 2: Create the testkit crate**

`crates/vett-testkit/Cargo.toml`:

```toml
[package]
name = "vett-testkit"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
vett-core.workspace = true
async-trait.workspace = true
jiff.workspace = true
serde_json.workspace = true
uuid.workspace = true

[dev-dependencies]
tokio.workspace = true

[lints]
workspace = true
```

`crates/vett-testkit/src/lib.rs`:

```rust
//! In-memory fakes for every vett port, builders for test data, and shared contract suites.

pub mod builders;
pub mod contract;
pub mod fakes;
```

`crates/vett-testkit/src/builders.rs`:

```rust
use std::path::PathBuf;

use vett_core::Timestamp;
use vett_core::forge::{Issue, ItemState, PullRequest};
use vett_core::ids::ProjectId;
use vett_core::project::{Project, RepoSlug};
use vett_core::vcs::{RepoInfo, WorktreeEntry};
use uuid::Uuid;

pub fn ts(s: &str) -> Timestamp {
    s.parse().expect("valid RFC 3339 timestamp")
}

pub fn slug(s: &str) -> RepoSlug {
    s.parse().expect("owner/name")
}

pub fn pr(repo: &str, number: u64, author: &str, state: ItemState, updated: &str) -> PullRequest {
    PullRequest {
        repo: slug(repo),
        number,
        title: format!("PR {number}"),
        author: author.to_string(),
        state,
        is_draft: false,
        url: format!("https://github.com/{repo}/pull/{number}"),
        head_ref: format!("branch-{number}"),
        updated_at: ts(updated),
    }
}

pub fn issue(repo: &str, number: u64, assignees: &[&str], state: ItemState, updated: &str) -> Issue {
    Issue {
        repo: slug(repo),
        number,
        title: format!("Issue {number}"),
        author: "reporter".to_string(),
        assignees: assignees.iter().map(ToString::to_string).collect(),
        state,
        labels: Vec::new(),
        url: format!("https://github.com/{repo}/issues/{number}"),
        updated_at: ts(updated),
    }
}

pub fn repo_info(root: &str, repo: Option<&str>) -> RepoInfo {
    RepoInfo { root: PathBuf::from(root), repo: repo.map(slug), default_branch: "main".to_string() }
}

pub fn project(n: u128, name: &str, root: &str, repo: &str) -> Project {
    Project {
        id: ProjectId(Uuid::from_u128(n)),
        name: name.to_string(),
        root: PathBuf::from(root),
        repo: slug(repo),
        default_branch: "main".to_string(),
        registered_at: ts("2026-11-01T00:00:00Z"),
    }
}

pub fn worktree(path: &str, branch: Option<&str>) -> WorktreeEntry {
    WorktreeEntry {
        path: PathBuf::from(path),
        branch: branch.map(ToString::to_string),
        head: "0123456789abcdef0123456789abcdef01234567".to_string(),
        detached: branch.is_none(),
        bare: false,
    }
}
```

`crates/vett-testkit/src/fakes.rs`:

```rust
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use jiff::SignedDuration;
use vett_core::Timestamp;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::event::{Event, NewEvent};
use vett_core::forge::{Issue, ListQuery, PullRequest};
use vett_core::ids::ProjectId;
use vett_core::ports::{Clock, Forge, IdGen, Publisher, Store, Vcs};
use vett_core::project::{Project, RepoSlug};
use vett_core::vcs::{RepoInfo, WorktreeEntry};
use uuid::Uuid;

use crate::builders::{slug, ts};

pub struct FixedClock(Mutex<Timestamp>);

impl FixedClock {
    pub fn at(s: &str) -> Self {
        Self(Mutex::new(ts(s)))
    }
    pub fn advance_secs(&self, secs: i64) {
        let mut now = self.0.lock().unwrap();
        *now = now.checked_add(SignedDuration::from_secs(secs)).unwrap();
    }
}

impl Default for FixedClock {
    fn default() -> Self {
        Self::at("2026-11-26T12:00:00Z")
    }
}

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap()
    }
}

/// Deterministic ids: 1, 2, 3, ...
#[derive(Default)]
pub struct SeqIds(AtomicU64);

impl IdGen for SeqIds {
    fn new_uuid(&self) -> Uuid {
        Uuid::from_u128(u128::from(self.0.fetch_add(1, Ordering::SeqCst) + 1))
    }
}

#[derive(Default)]
pub struct RecordingPublisher(Mutex<Vec<Event>>);

impl RecordingPublisher {
    pub fn events(&self) -> Vec<Event> {
        self.0.lock().unwrap().clone()
    }
}

impl Publisher for RecordingPublisher {
    fn publish(&self, event: &Event) {
        self.0.lock().unwrap().push(event.clone());
    }
}

#[derive(Default)]
pub struct MemStore {
    projects: Mutex<Vec<Project>>,
    events: Mutex<Vec<Event>>,
}

#[async_trait]
impl Store for MemStore {
    async fn insert_project(&self, project: &Project) -> Result<(), PortError> {
        let mut projects = self.projects.lock().unwrap();
        if projects.iter().any(|p| p.id == project.id || p.name == project.name || p.root == project.root) {
            return Err(PortError::new(PortErrorKind::Conflict, "project already exists"));
        }
        projects.push(project.clone());
        Ok(())
    }

    async fn list_projects(&self) -> Result<Vec<Project>, PortError> {
        Ok(self.projects.lock().unwrap().clone())
    }

    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError> {
        Ok(self.projects.lock().unwrap().iter().find(|p| p.id == id).cloned())
    }

    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        let mut projects = self.projects.lock().unwrap();
        let before = projects.len();
        projects.retain(|p| p.id != id);
        Ok(projects.len() != before)
    }

    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError> {
        let mut events = self.events.lock().unwrap();
        let stored = Event {
            seq: events.len() as u64 + 1,
            at,
            kind: event.kind,
            project: event.project,
            payload: event.payload.clone(),
        };
        events.push(stored.clone());
        Ok(stored)
    }

    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError> {
        let events = self.events.lock().unwrap();
        Ok(events.iter().filter(|e| e.seq > after_seq).take(limit as usize).cloned().collect())
    }
}

#[derive(Default)]
struct ForgeData {
    prs: Vec<PullRequest>,
    issues: Vec<Issue>,
    failures: HashMap<RepoSlug, PortError>,
    user: Option<String>,
}

#[derive(Default)]
pub struct FakeForge(Mutex<ForgeData>);

impl FakeForge {
    pub fn with_user(login: &str) -> Self {
        let forge = Self::default();
        forge.0.lock().unwrap().user = Some(login.to_string());
        forge
    }
    pub fn add_pr(&self, pr: PullRequest) {
        self.0.lock().unwrap().prs.push(pr);
    }
    pub fn add_issue(&self, issue: Issue) {
        self.0.lock().unwrap().issues.push(issue);
    }
    pub fn fail_repo(&self, repo: &str, error: PortError) {
        self.0.lock().unwrap().failures.insert(slug(repo), error);
    }
}

#[async_trait]
impl Forge for FakeForge {
    async fn list_prs(&self, repo: &RepoSlug, query: &ListQuery) -> Result<Vec<PullRequest>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .prs
            .iter()
            .filter(|p| &p.repo == repo && query.state.matches(p.state))
            .filter(|p| !query.mine || data.user.as_deref() == Some(p.author.as_str()))
            .take(query.limit as usize)
            .cloned()
            .collect())
    }

    async fn list_issues(&self, repo: &RepoSlug, query: &ListQuery) -> Result<Vec<Issue>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .issues
            .iter()
            .filter(|i| &i.repo == repo && query.state.matches(i.state))
            .filter(|i| !query.mine || data.user.as_ref().is_some_and(|u| i.assignees.contains(u)))
            .take(query.limit as usize)
            .cloned()
            .collect())
    }

    async fn current_user(&self) -> Result<String, PortError> {
        self.0.lock().unwrap().user.clone().ok_or_else(|| {
            PortError::new(PortErrorKind::Auth, "GitHub CLI is not authenticated").with_hint("run `gh auth login`")
        })
    }
}

#[derive(Default)]
pub struct FakeVcs {
    repos: Mutex<Vec<(PathBuf, RepoInfo)>>,
    worktrees: Mutex<HashMap<PathBuf, Result<Vec<WorktreeEntry>, PortError>>>,
}

impl FakeVcs {
    /// Any path under `dir` discovers `info`.
    pub fn add_repo(&self, dir: &str, info: RepoInfo) {
        self.repos.lock().unwrap().push((PathBuf::from(dir), info));
    }
    pub fn set_worktrees(&self, root: &str, entries: Vec<WorktreeEntry>) {
        self.worktrees.lock().unwrap().insert(PathBuf::from(root), Ok(entries));
    }
    pub fn fail_worktrees(&self, root: &str, error: PortError) {
        self.worktrees.lock().unwrap().insert(PathBuf::from(root), Err(error));
    }
}

#[async_trait]
impl Vcs for FakeVcs {
    async fn discover(&self, path: &Path) -> Result<RepoInfo, PortError> {
        let repos = self.repos.lock().unwrap();
        repos
            .iter()
            .filter(|(dir, _)| path.starts_with(dir))
            .max_by_key(|(dir, _)| dir.components().count())
            .map(|(_, info)| info.clone())
            .ok_or_else(|| {
                PortError::new(PortErrorKind::NotFound, format!("{} is not inside a git repository", path.display()))
            })
    }

    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError> {
        self.worktrees.lock().unwrap().get(root).cloned().unwrap_or_else(|| Ok(Vec::new()))
    }
}
```

`crates/vett-testkit/src/contract.rs`:

```rust
//! Behaviour every `Store` implementation must have. Call `store_contract` from the
//! adapter's tests with a factory that returns an empty store.

use std::sync::Arc;

use serde_json::json;
use vett_core::error::PortErrorKind;
use vett_core::event::{EventKind, NewEvent};
use vett_core::ids::ProjectId;
use vett_core::ports::Store;
use vett_core::project::Project;
use uuid::Uuid;

use crate::builders::{project, ts};

pub async fn store_contract(make: impl Fn() -> Arc<dyn Store>) {
    projects_round_trip(&*make()).await;
    duplicates_conflict(&*make()).await;
    events_are_sequenced(&*make()).await;
}

async fn projects_round_trip(store: &dyn Store) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    let gadget = project(2, "gadget", "/src/gadget", "acme/gadget");
    store.insert_project(&widget).await.unwrap();
    store.insert_project(&gadget).await.unwrap();

    let mut all = store.list_projects().await.unwrap();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(all, vec![gadget.clone(), widget.clone()]);
    assert_eq!(store.get_project(widget.id).await.unwrap(), Some(widget.clone()));

    assert!(store.delete_project(widget.id).await.unwrap());
    assert!(!store.delete_project(widget.id).await.unwrap());
    assert_eq!(store.get_project(widget.id).await.unwrap(), None);
}

async fn duplicates_conflict(store: &dyn Store) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    store.insert_project(&widget).await.unwrap();

    let same_root = Project { id: ProjectId(Uuid::from_u128(9)), name: "other".into(), ..widget.clone() };
    assert_eq!(store.insert_project(&same_root).await.unwrap_err().kind, PortErrorKind::Conflict);

    let same_name = Project { id: ProjectId(Uuid::from_u128(10)), root: "/elsewhere".into(), ..widget.clone() };
    assert_eq!(store.insert_project(&same_name).await.unwrap_err().kind, PortErrorKind::Conflict);
}

async fn events_are_sequenced(store: &dyn Store) {
    let first = store
        .append_event(
            ts("2026-11-01T00:00:00Z"),
            &NewEvent { kind: EventKind::DaemonStarted, project: None, payload: json!({ "n": 1 }) },
        )
        .await
        .unwrap();
    let second = store
        .append_event(
            ts("2026-11-01T00:00:01.5Z"),
            &NewEvent {
                kind: EventKind::ProjectRegistered,
                project: Some(ProjectId(Uuid::from_u128(1))),
                payload: json!({ "n": 2 }),
            },
        )
        .await
        .unwrap();

    assert!(second.seq > first.seq);
    assert_eq!(store.events_since(0, 10).await.unwrap(), vec![first.clone(), second.clone()]);
    assert_eq!(store.events_since(first.seq, 10).await.unwrap(), vec![second]);
    assert_eq!(store.events_since(0, 1).await.unwrap(), vec![first]);
}
```

- [ ] **Step 3: Write the contract test for `MemStore`**

Create `crates/vett-testkit/tests/mem_store.rs`:

```rust
use std::sync::Arc;

use vett_testkit::contract::store_contract;
use vett_testkit::fakes::MemStore;

#[tokio::test]
async fn mem_store_satisfies_store_contract() {
    store_contract(|| Arc::new(MemStore::default())).await;
}
```

- [ ] **Step 4: Run it**

Run: `justrust test -p vett-testkit`
Expected: 1 test passes. If clippy-pedantic casts (`as u64`, `as usize`) warn later in Task 16, replace them with `u64::try_from(..).unwrap()` / `usize::try_from(..).unwrap()`.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml crates/vett-core crates/vett-testkit
git commit -m "feat(core): port traits, testkit fakes and store contract"
```

---
### Task 3: Core services — events, projects, forge queries, worktrees

**Files:**
- Create: `crates/vett-core/src/services/{mod,events,projects,forge_query,worktrees}.rs`
- Modify: `crates/vett-core/src/lib.rs` (add `pub mod services;`)
- Modify: `crates/vett-core/Cargo.toml` (`[dev-dependencies]` add `vett-testkit.workspace = true`)
- Test: `crates/vett-core/tests/services.rs`

Service tests are **integration tests** (`tests/`), not `#[cfg(test)]` modules. A unit test inside `vett-core` would see two different copies of `vett-core` (its own and the one `vett-testkit` links), and the types would not match.

**Interfaces:**
- Consumes: Task 1 types, Task 2 ports and fakes.
- Produces:

```rust
// vett_core::services::events
pub struct EventLog;
impl EventLog {
    pub fn new(store: Arc<dyn Store>, clock: Arc<dyn Clock>, publisher: Arc<dyn Publisher>) -> Self;
    pub async fn emit(&self, event: NewEvent) -> CoreResult<Event>;          // persist, then publish
    pub async fn since(&self, after_seq: u64, limit: u32) -> CoreResult<Vec<Event>>;
}
// vett_core::services::projects
pub struct ProjectService;
impl ProjectService {
    pub fn new(store: Arc<dyn Store>, vcs: Arc<dyn Vcs>, clock: Arc<dyn Clock>, ids: Arc<dyn IdGen>, events: Arc<EventLog>) -> Self;
    pub async fn list(&self) -> CoreResult<Vec<Project>>;                    // sorted by name
    pub async fn register(&self, path: &Path) -> CoreResult<Project>;        // idempotent per repo root
    pub async fn resolve_current(&self, cwd: &Path) -> CoreResult<Project>;  // = register
    pub async fn find(&self, selector: &str) -> CoreResult<Project>;         // name, id, or root path
    pub async fn remove(&self, selector: &str) -> CoreResult<Project>;
}
// vett_core::services::forge_query
pub enum Scope { All, Project(Project) }
pub struct RepoWarning { pub repo: RepoSlug, pub error: PortError }
pub struct Listing<T> { pub items: Vec<T>, pub warnings: Vec<RepoWarning> }
pub struct ForgeQueryService;
impl ForgeQueryService {
    pub fn new(store: Arc<dyn Store>, forge: Arc<dyn Forge>) -> Self;
    pub async fn list_prs(&self, scope: Scope, query: ListQuery) -> CoreResult<Listing<PullRequest>>;
    pub async fn list_issues(&self, scope: Scope, query: ListQuery) -> CoreResult<Listing<Issue>>;
}
// vett_core::services::worktrees
pub struct WorktreeView { pub project: String, pub entry: WorktreeEntry, pub managed: bool }
pub struct WorktreeService;
impl WorktreeService {
    pub fn new(store: Arc<dyn Store>, vcs: Arc<dyn Vcs>, managed_root: PathBuf) -> Self;
    pub async fn list(&self, scope: Scope) -> CoreResult<Listing<WorktreeView>>;
}
```

**Rules the tests pin down:**
- Listing across repos: each repo is queried concurrently. Results are merged, sorted by `updated_at` newest first, then truncated to `limit`.
- A failing repo becomes a `RepoWarning`. Only when **every** repo fails is the first error returned.
- Repos registered twice (two clones of the same GitHub repo) are queried once.
- `register` checks for an existing project with the same root **before** requiring a GitHub remote.
- Name collisions: the first `acme/widget` is `widget`, a later `other/widget` is `other-widget`, then `other-widget-2`, and so on.
- Worktree listing hides bare entries, and marks entries under `managed_root` as `managed`.

- [ ] **Step 1: Write the failing tests**

`crates/vett-core/tests/services.rs`:

```rust
use std::path::{Path, PathBuf};
use std::sync::Arc;

use vett_core::error::{CoreError, PortError, PortErrorKind};
use vett_core::event::EventKind;
use vett_core::forge::{ItemState, ListQuery, StateFilter};
use vett_core::services::events::EventLog;
use vett_core::services::forge_query::{ForgeQueryService, Scope};
use vett_core::services::projects::ProjectService;
use vett_core::services::worktrees::WorktreeService;
use vett_testkit::builders::{issue, pr, repo_info, worktree};
use vett_testkit::fakes::{FakeForge, FakeVcs, FixedClock, MemStore, RecordingPublisher, SeqIds};

struct World {
    store: Arc<MemStore>,
    forge: Arc<FakeForge>,
    vcs: Arc<FakeVcs>,
    publisher: Arc<RecordingPublisher>,
    events: Arc<EventLog>,
    projects: ProjectService,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(MemStore::default());
        let forge = Arc::new(FakeForge::with_user("me"));
        let vcs = Arc::new(FakeVcs::default());
        let clock = Arc::new(FixedClock::default());
        let publisher = Arc::new(RecordingPublisher::default());
        let events = Arc::new(EventLog::new(store.clone(), clock.clone(), publisher.clone()));
        let projects =
            ProjectService::new(store.clone(), vcs.clone(), clock, Arc::new(SeqIds::default()), events.clone());
        Self { store, forge, vcs, publisher, events, projects }
    }

    fn forge_query(&self) -> ForgeQueryService {
        ForgeQueryService::new(self.store.clone(), self.forge.clone())
    }

    fn worktrees(&self) -> WorktreeService {
        WorktreeService::new(self.store.clone(), self.vcs.clone(), PathBuf::from("/data/worktrees"))
    }

    async fn with_repo(&self, root: &str, repo: &str) -> vett_core::project::Project {
        self.vcs.add_repo(root, repo_info(root, Some(repo)));
        self.projects.register(Path::new(root)).await.unwrap()
    }
}

fn open(limit: u32) -> ListQuery {
    ListQuery { state: StateFilter::Open, mine: false, limit }
}

#[tokio::test]
async fn register_creates_project_and_emits_event() {
    let w = World::new();
    let p = w.with_repo("/src/widget", "acme/widget").await;
    assert_eq!(p.name, "widget");
    assert_eq!(p.root, PathBuf::from("/src/widget"));
    assert_eq!(p.repo.to_string(), "acme/widget");

    let published = w.publisher.events();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].kind, EventKind::ProjectRegistered);
    assert_eq!(published[0].project, Some(p.id));
    assert_eq!(w.events.since(0, 10).await.unwrap(), published);
}

#[tokio::test]
async fn register_is_idempotent_for_the_same_root() {
    let w = World::new();
    let first = w.with_repo("/src/widget", "acme/widget").await;
    let again = w.projects.register(Path::new("/src/widget/src/lib")).await.unwrap();
    assert_eq!(first, again);
    assert_eq!(w.projects.list().await.unwrap().len(), 1);
    assert_eq!(w.publisher.events().len(), 1);
}

#[tokio::test]
async fn register_from_worktree_reuses_project() {
    let w = World::new();
    let main = w.with_repo("/src/widget", "acme/widget").await;
    // A linked worktree elsewhere on disk discovers the same main root.
    w.vcs.add_repo("/data/worktrees/widget/task", repo_info("/src/widget", Some("acme/widget")));
    let resolved = w.projects.resolve_current(Path::new("/data/worktrees/widget/task")).await.unwrap();
    assert_eq!(resolved, main);
}

#[tokio::test]
async fn register_without_github_remote_is_invalid_with_hint() {
    let w = World::new();
    w.vcs.add_repo("/src/local", repo_info("/src/local", None));
    match w.projects.register(Path::new("/src/local")).await.unwrap_err() {
        CoreError::Invalid { message, hint } => {
            assert!(message.contains("no GitHub remote"), "{message}");
            assert!(hint.unwrap().contains("git remote add origin"));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn register_outside_a_repo_is_not_found() {
    let w = World::new();
    match w.projects.register(Path::new("/tmp/nowhere")).await.unwrap_err() {
        CoreError::Port(e) => assert_eq!(e.kind, PortErrorKind::NotFound),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn name_collisions_get_owner_prefix() {
    let w = World::new();
    assert_eq!(w.with_repo("/a/widget", "acme/widget").await.name, "widget");
    assert_eq!(w.with_repo("/b/widget", "other/widget").await.name, "other-widget");
    assert_eq!(w.with_repo("/c/widget", "other/widget").await.name, "other-widget-2");
}

#[tokio::test]
async fn find_and_remove_by_name_or_id() {
    let w = World::new();
    let p = w.with_repo("/src/widget", "acme/widget").await;
    assert_eq!(w.projects.find(&p.id.to_string()).await.unwrap(), p);
    assert_eq!(w.projects.remove("widget").await.unwrap(), p);
    assert!(w.projects.list().await.unwrap().is_empty());
    assert_eq!(w.publisher.events().last().unwrap().kind, EventKind::ProjectRemoved);
    assert!(matches!(w.projects.remove("widget").await, Err(CoreError::NotFound { .. })));
}

#[tokio::test]
async fn list_prs_merges_sorts_and_limits() {
    let w = World::new();
    w.with_repo("/src/widget", "acme/widget").await;
    w.with_repo("/src/gadget", "acme/gadget").await;
    w.forge.add_pr(pr("acme/widget", 1, "a", ItemState::Open, "2026-11-01T00:00:00Z"));
    w.forge.add_pr(pr("acme/gadget", 2, "b", ItemState::Open, "2026-11-03T00:00:00Z"));
    w.forge.add_pr(pr("acme/widget", 3, "c", ItemState::Open, "2026-11-02T00:00:00Z"));
    w.forge.add_pr(pr("acme/widget", 4, "d", ItemState::Merged, "2026-11-04T00:00:00Z"));

    let listing = w.forge_query().list_prs(Scope::All, open(2)).await.unwrap();
    let numbers: Vec<u64> = listing.items.iter().map(|p| p.number).collect();
    assert_eq!(numbers, vec![2, 3]);
    assert!(listing.warnings.is_empty());
}

#[tokio::test]
async fn list_prs_partial_failure_returns_warning() {
    let w = World::new();
    w.with_repo("/src/widget", "acme/widget").await;
    w.with_repo("/src/gadget", "acme/gadget").await;
    w.forge.add_pr(pr("acme/widget", 1, "a", ItemState::Open, "2026-11-01T00:00:00Z"));
    w.forge.fail_repo("acme/gadget", PortError::new(PortErrorKind::NotFound, "repo gone"));

    let listing = w.forge_query().list_prs(Scope::All, open(30)).await.unwrap();
    assert_eq!(listing.items.len(), 1);
    assert_eq!(listing.warnings.len(), 1);
    assert_eq!(listing.warnings[0].repo.to_string(), "acme/gadget");
    assert_eq!(listing.warnings[0].error.kind, PortErrorKind::NotFound);
}

#[tokio::test]
async fn list_prs_all_failing_returns_the_error() {
    let w = World::new();
    w.with_repo("/src/widget", "acme/widget").await;
    w.forge.fail_repo("acme/widget", PortError::new(PortErrorKind::Missing, "gh missing"));
    match w.forge_query().list_prs(Scope::All, open(30)).await.unwrap_err() {
        CoreError::Port(e) => assert_eq!(e.kind, PortErrorKind::Missing),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn list_prs_with_no_projects_is_empty() {
    let w = World::new();
    let listing = w.forge_query().list_prs(Scope::All, open(30)).await.unwrap();
    assert!(listing.items.is_empty() && listing.warnings.is_empty());
}

#[tokio::test]
async fn list_prs_project_scope_and_dedup() {
    let w = World::new();
    let widget = w.with_repo("/src/widget", "acme/widget").await;
    w.with_repo("/src/widget-clone", "acme/widget").await;
    w.with_repo("/src/gadget", "acme/gadget").await;
    w.forge.add_pr(pr("acme/widget", 1, "a", ItemState::Open, "2026-11-01T00:00:00Z"));
    w.forge.add_pr(pr("acme/gadget", 2, "b", ItemState::Open, "2026-11-01T00:00:00Z"));

    let all = w.forge_query().list_prs(Scope::All, open(30)).await.unwrap();
    assert_eq!(all.items.len(), 2, "the duplicated repo is queried once");

    let scoped = w.forge_query().list_prs(Scope::Project(widget), open(30)).await.unwrap();
    assert_eq!(scoped.items.iter().map(|p| p.number).collect::<Vec<_>>(), vec![1]);
}

#[tokio::test]
async fn list_issues_closed_and_mine() {
    let w = World::new();
    w.with_repo("/src/widget", "acme/widget").await;
    w.forge.add_issue(issue("acme/widget", 1, &["me"], ItemState::Closed, "2026-11-01T00:00:00Z"));
    w.forge.add_issue(issue("acme/widget", 2, &["you"], ItemState::Closed, "2026-11-01T00:00:00Z"));
    w.forge.add_issue(issue("acme/widget", 3, &["me"], ItemState::Open, "2026-11-01T00:00:00Z"));

    let q = ListQuery { state: StateFilter::Closed, mine: true, limit: 30 };
    let listing = w.forge_query().list_issues(Scope::All, q).await.unwrap();
    assert_eq!(listing.items.iter().map(|i| i.number).collect::<Vec<_>>(), vec![1]);
}

#[tokio::test]
async fn worktrees_mark_managed_and_report_failures() {
    let w = World::new();
    w.with_repo("/src/widget", "acme/widget").await;
    w.with_repo("/src/gadget", "acme/gadget").await;
    let mut bare = worktree("/src/widget.git", None);
    bare.bare = true;
    w.vcs.set_worktrees(
        "/src/widget",
        vec![worktree("/src/widget", Some("main")), worktree("/data/worktrees/widget/t1", Some("vett/1-x/t1")), bare],
    );
    w.vcs.fail_worktrees("/src/gadget", PortError::internal("git exploded"));

    let listing = w.worktrees().list(Scope::All).await.unwrap();
    let rows: Vec<(String, bool)> =
        listing.items.iter().map(|v| (v.entry.path.display().to_string(), v.managed)).collect();
    assert_eq!(
        rows,
        vec![("/src/widget".to_string(), false), ("/data/worktrees/widget/t1".to_string(), true)]
    );
    assert_eq!(listing.items[0].project, "widget");
    assert_eq!(listing.warnings.len(), 1);
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-core --test services`
Expected: compile errors (module `services` missing).

- [ ] **Step 3: Implement the services**

`crates/vett-core/src/services/mod.rs`:

```rust
pub mod events;
pub mod forge_query;
pub mod projects;
pub mod worktrees;
```

`crates/vett-core/src/services/events.rs`:

```rust
use std::sync::Arc;

use crate::error::CoreResult;
use crate::event::{Event, NewEvent};
use crate::ports::{Clock, Publisher, Store};

/// Persists events, then hands them to the publisher (the daemon's broadcast bus).
pub struct EventLog {
    store: Arc<dyn Store>,
    clock: Arc<dyn Clock>,
    publisher: Arc<dyn Publisher>,
}

impl EventLog {
    pub fn new(store: Arc<dyn Store>, clock: Arc<dyn Clock>, publisher: Arc<dyn Publisher>) -> Self {
        Self { store, clock, publisher }
    }

    pub async fn emit(&self, event: NewEvent) -> CoreResult<Event> {
        let stored = self.store.append_event(self.clock.now(), &event).await?;
        self.publisher.publish(&stored);
        Ok(stored)
    }

    pub async fn since(&self, after_seq: u64, limit: u32) -> CoreResult<Vec<Event>> {
        Ok(self.store.events_since(after_seq, limit).await?)
    }
}
```

`crates/vett-core/src/services/projects.rs`:

```rust
use std::path::Path;
use std::sync::Arc;

use serde_json::json;

use crate::error::{CoreError, CoreResult};
use crate::event::{EventKind, NewEvent};
use crate::ids::ProjectId;
use crate::ports::{Clock, IdGen, Store, Vcs};
use crate::project::{Project, RepoSlug};
use crate::services::events::EventLog;

pub struct ProjectService {
    store: Arc<dyn Store>,
    vcs: Arc<dyn Vcs>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    events: Arc<EventLog>,
}

impl ProjectService {
    pub fn new(
        store: Arc<dyn Store>,
        vcs: Arc<dyn Vcs>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
        events: Arc<EventLog>,
    ) -> Self {
        Self { store, vcs, clock, ids, events }
    }

    pub async fn list(&self) -> CoreResult<Vec<Project>> {
        let mut projects = self.store.list_projects().await?;
        projects.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(projects)
    }

    /// Registers the repository containing `path`, or returns it if already registered.
    pub async fn register(&self, path: &Path) -> CoreResult<Project> {
        let info = self.vcs.discover(path).await?;
        let existing = self.store.list_projects().await?;
        if let Some(found) = existing.iter().find(|p| p.root == info.root) {
            return Ok(found.clone());
        }
        let Some(repo) = info.repo else {
            return Err(CoreError::Invalid {
                message: format!("{} has no GitHub remote named `origin`", info.root.display()),
                hint: Some("add one with `git remote add origin git@github.com:OWNER/REPO.git`".to_string()),
            });
        };
        let project = Project {
            id: ProjectId(self.ids.new_uuid()),
            name: unique_name(&repo, &existing),
            root: info.root,
            repo,
            default_branch: info.default_branch,
            registered_at: self.clock.now(),
        };
        self.store.insert_project(&project).await?;
        self.events
            .emit(NewEvent {
                kind: EventKind::ProjectRegistered,
                project: Some(project.id),
                payload: json!({
                    "name": project.name,
                    "repo": project.repo.to_string(),
                    "root": project.root.display().to_string(),
                }),
            })
            .await?;
        Ok(project)
    }

    /// The project owning `cwd`, registering it on first use.
    pub async fn resolve_current(&self, cwd: &Path) -> CoreResult<Project> {
        self.register(cwd).await
    }

    pub async fn find(&self, selector: &str) -> CoreResult<Project> {
        self.store
            .list_projects()
            .await?
            .into_iter()
            .find(|p| p.name == selector || p.id.to_string() == selector || p.root == Path::new(selector))
            .ok_or_else(|| CoreError::NotFound { what: format!("project `{selector}`") })
    }

    pub async fn remove(&self, selector: &str) -> CoreResult<Project> {
        let project = self.find(selector).await?;
        self.store.delete_project(project.id).await?;
        self.events
            .emit(NewEvent {
                kind: EventKind::ProjectRemoved,
                project: Some(project.id),
                payload: json!({ "name": project.name }),
            })
            .await?;
        Ok(project)
    }
}

fn unique_name(repo: &RepoSlug, existing: &[Project]) -> String {
    let taken = |name: &str| existing.iter().any(|p| p.name == name);
    if !taken(&repo.name) {
        return repo.name.clone();
    }
    let base = format!("{}-{}", repo.owner, repo.name);
    if !taken(&base) {
        return base;
    }
    (2..).map(|i| format!("{base}-{i}")).find(|n| !taken(n)).expect("an unused name exists")
}
```

`crates/vett-core/src/services/forge_query.rs`:

```rust
use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::Arc;

use futures::future::join_all;

use crate::Timestamp;
use crate::error::{CoreError, CoreResult, PortError};
use crate::forge::{Issue, ListQuery, PullRequest};
use crate::ports::{Forge, Store};
use crate::project::{Project, RepoSlug};

#[derive(Debug, Clone)]
pub enum Scope {
    All,
    Project(Project),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoWarning {
    pub repo: RepoSlug,
    pub error: PortError,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listing<T> {
    pub items: Vec<T>,
    pub warnings: Vec<RepoWarning>,
}

impl<T> Listing<T> {
    pub fn empty() -> Self {
        Self { items: Vec::new(), warnings: Vec::new() }
    }

    /// Fails with the first warning's error when every source failed.
    pub(crate) fn fail_if_all_failed(mut self, sources: usize) -> CoreResult<Self> {
        if sources > 0 && self.warnings.len() == sources {
            return Err(CoreError::Port(self.warnings.swap_remove(0).error));
        }
        Ok(self)
    }
}

pub(crate) async fn scope_projects(store: &dyn Store, scope: Scope) -> CoreResult<Vec<Project>> {
    Ok(match scope {
        Scope::All => {
            let mut projects = store.list_projects().await?;
            projects.sort_by(|a, b| a.name.cmp(&b.name));
            projects
        }
        Scope::Project(project) => vec![project],
    })
}

pub struct ForgeQueryService {
    store: Arc<dyn Store>,
    forge: Arc<dyn Forge>,
}

impl ForgeQueryService {
    pub fn new(store: Arc<dyn Store>, forge: Arc<dyn Forge>) -> Self {
        Self { store, forge }
    }

    pub async fn list_prs(&self, scope: Scope, query: ListQuery) -> CoreResult<Listing<PullRequest>> {
        let repos = self.repos(scope).await?;
        let results = join_all(repos.iter().map(|r| self.forge.list_prs(r, &query))).await;
        merge(&repos, results, query.limit, |p: &PullRequest| p.updated_at)
    }

    pub async fn list_issues(&self, scope: Scope, query: ListQuery) -> CoreResult<Listing<Issue>> {
        let repos = self.repos(scope).await?;
        let results = join_all(repos.iter().map(|r| self.forge.list_issues(r, &query))).await;
        merge(&repos, results, query.limit, |i: &Issue| i.updated_at)
    }

    async fn repos(&self, scope: Scope) -> CoreResult<Vec<RepoSlug>> {
        let mut seen = HashSet::new();
        Ok(scope_projects(&*self.store, scope)
            .await?
            .into_iter()
            .map(|p| p.repo)
            .filter(|r| seen.insert(r.clone()))
            .collect())
    }
}

fn merge<T>(
    repos: &[RepoSlug],
    results: Vec<Result<Vec<T>, PortError>>,
    limit: u32,
    key: impl Fn(&T) -> Timestamp,
) -> CoreResult<Listing<T>> {
    let mut listing = Listing::empty();
    for (repo, result) in repos.iter().zip(results) {
        match result {
            Ok(items) => listing.items.extend(items),
            Err(error) => listing.warnings.push(RepoWarning { repo: repo.clone(), error }),
        }
    }
    let mut listing = listing.fail_if_all_failed(repos.len())?;
    listing.items.sort_by_key(|item| Reverse(key(item)));
    listing.items.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    Ok(listing)
}
```

`crates/vett-core/src/services/worktrees.rs`:

```rust
use std::path::PathBuf;
use std::sync::Arc;

use futures::future::join_all;

use crate::error::CoreResult;
use crate::ports::{Store, Vcs};
use crate::services::forge_query::{Listing, RepoWarning, Scope, scope_projects};
use crate::vcs::WorktreeEntry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeView {
    pub project: String,
    pub entry: WorktreeEntry,
    /// True when vett created this worktree (it lives under vett's data directory).
    pub managed: bool,
}

pub struct WorktreeService {
    store: Arc<dyn Store>,
    vcs: Arc<dyn Vcs>,
    managed_root: PathBuf,
}

impl WorktreeService {
    pub fn new(store: Arc<dyn Store>, vcs: Arc<dyn Vcs>, managed_root: PathBuf) -> Self {
        Self { store, vcs, managed_root }
    }

    pub async fn list(&self, scope: Scope) -> CoreResult<Listing<WorktreeView>> {
        let projects = scope_projects(&*self.store, scope).await?;
        let results = join_all(projects.iter().map(|p| self.vcs.list_worktrees(&p.root))).await;
        let mut listing = Listing::empty();
        for (project, result) in projects.iter().zip(results) {
            match result {
                Ok(entries) => listing.items.extend(entries.into_iter().filter(|e| !e.bare).map(|entry| {
                    WorktreeView {
                        project: project.name.clone(),
                        managed: entry.path.starts_with(&self.managed_root),
                        entry,
                    }
                })),
                Err(error) => listing.warnings.push(RepoWarning { repo: project.repo.clone(), error }),
            }
        }
        listing.fail_if_all_failed(projects.len())
    }
}
```

Add `pub mod services;` to `crates/vett-core/src/lib.rs`.

- [ ] **Step 4: Run the tests and confirm they pass**

Run: `justrust test -p vett-core`
Expected: all model and service tests pass (5 + 14).

- [ ] **Step 5: Commit**

```bash
git add crates/vett-core
git commit -m "feat(core): project, forge query, worktree and event services"
```

---

### Task 4: Infrastructure crates — `vett-proc`, `vett-paths`, `vett-system`

**Files:**
- Create: `crates/vett-proc/{Cargo.toml,src/lib.rs}`, `crates/vett-paths/{Cargo.toml,src/lib.rs}`, `crates/adapters/vett-system/{Cargo.toml,src/lib.rs}`
- Modify: `Cargo.toml` (members and workspace deps for all three)

**Interfaces:**
- Consumes: `vett_core::error::{PortError, PortErrorKind}`, `vett_core::ports::{Clock, IdGen}`.
- Produces:

```rust
// vett_proc
pub struct Cmd;
impl Cmd {
    pub fn new(program: impl Into<PathBuf>) -> Self;          // default timeout 60 s
    pub fn arg(self, a: impl Into<OsString>) -> Self;
    pub fn args<I: IntoIterator<Item = S>, S: Into<OsString>>(self, args: I) -> Self;
    pub fn cwd(self, dir: impl Into<PathBuf>) -> Self;
    pub fn timeout(self, t: Duration) -> Self;
    pub fn missing_hint(self, hint: impl Into<String>) -> Self;
    pub async fn output(self) -> Result<ProcOutput, PortError>;  // Missing | Unavailable(timeout) | Internal
}
pub struct ProcOutput { pub code: Option<i32>, pub stdout: String, pub stderr: String }
impl ProcOutput { pub fn success(&self) -> bool; }

// vett_paths
pub const MAX_SOCKET_PATH: usize = 100;
pub struct Paths { pub config_dir: PathBuf, pub data_dir: PathBuf, pub runtime_dir: PathBuf }
impl Paths {
    pub fn from_home(home: &Path) -> Self;      // home/{config,data,run}
    pub fn resolve() -> Result<Self, PathsError>;
    pub fn resolve_from(env: impl Fn(&str) -> Option<OsString>) -> Result<Self, PathsError>;
    pub fn socket(&self) -> PathBuf;  pub fn pid_file(&self) -> PathBuf;
    pub fn config_file(&self) -> PathBuf;  pub fn db_file(&self) -> PathBuf;
    pub fn log_dir(&self) -> PathBuf;  pub fn daemon_log(&self) -> PathBuf;
    pub fn managed_worktrees(&self) -> PathBuf;
    pub fn check_socket_len(&self) -> Result<(), PathsError>;
}
pub enum PathsError { NoHome, SocketTooLong { path: PathBuf, len: usize, max: usize } }
impl PathsError { pub fn hint(&self) -> &'static str; }

// vett_system
pub struct SystemClock;   // impl Clock
pub struct UuidV7Ids;     // impl IdGen
```

- [ ] **Step 1: Create the three manifests**

`crates/vett-proc/Cargo.toml`:

```toml
[package]
name = "vett-proc"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
vett-core.workspace = true
tokio.workspace = true

[dev-dependencies]
tempfile.workspace = true

[lints]
workspace = true
```

`crates/vett-paths/Cargo.toml`:

```toml
[package]
name = "vett-paths"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
directories.workspace = true
rustix.workspace = true
thiserror.workspace = true

[lints]
workspace = true
```

`crates/adapters/vett-system/Cargo.toml`:

```toml
[package]
name = "vett-system"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
vett-core.workspace = true
jiff.workspace = true
uuid.workspace = true

[lints]
workspace = true
```

Root `Cargo.toml`: append `"crates/vett-proc", "crates/vett-paths", "crates/adapters/vett-system"` to `members`, and add to `[workspace.dependencies]`:

```toml
vett-proc = { path = "crates/vett-proc" }
vett-paths = { path = "crates/vett-paths" }
vett-system = { path = "crates/adapters/vett-system" }
vett-testkit = { path = "crates/vett-testkit" }
```

(`vett-testkit` may already be there from Task 2.)

- [ ] **Step 2: Write the failing tests**

Append to `crates/vett-proc/src/lib.rs` (the file starts with only this test module; the implementation comes in Step 4):

```rust
#[cfg(test)]
mod tests {
    use std::time::Duration;

    use vett_core::error::PortErrorKind;

    use super::Cmd;

    #[tokio::test]
    async fn captures_stdout_stderr_and_exit_code() {
        let out = Cmd::new("sh").args(["-c", "echo out; echo err >&2; exit 3"]).output().await.unwrap();
        assert_eq!(out.code, Some(3));
        assert_eq!(out.stdout, "out\n");
        assert_eq!(out.stderr, "err\n");
        assert!(!out.success());
    }

    #[tokio::test]
    async fn runs_in_the_given_directory() {
        let dir = tempfile::tempdir().unwrap();
        let out = Cmd::new("pwd").cwd(dir.path()).output().await.unwrap();
        let printed = std::fs::canonicalize(out.stdout.trim()).unwrap();
        assert_eq!(printed, std::fs::canonicalize(dir.path()).unwrap());
    }

    #[tokio::test]
    async fn missing_program_is_reported_with_hint() {
        let err = Cmd::new("vett-definitely-not-installed").missing_hint("install it").output().await.unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Missing);
        assert!(err.message.contains("vett-definitely-not-installed"));
        assert_eq!(err.hint.as_deref(), Some("install it"));
    }

    #[tokio::test]
    async fn timeout_is_unavailable() {
        let err = Cmd::new("sleep").arg("5").timeout(Duration::from_millis(100)).output().await.unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Unavailable);
        assert!(err.message.contains("timed out"));
    }
}
```

`crates/vett-paths/src/lib.rs` test module (implementation in Step 4):

```rust
#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::{Paths, PathsError};

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        move |key| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| OsString::from(v))
    }

    #[test]
    fn vett_home_relocates_everything() {
        let p = Paths::resolve_from(env(&[("VETT_HOME", "/tmp/h")])).unwrap();
        assert_eq!(p, Paths::from_home(Path::new("/tmp/h")));
        assert_eq!(p.socket(), PathBuf::from("/tmp/h/run/trd.sock"));
        assert_eq!(p.db_file(), PathBuf::from("/tmp/h/data/trd.db"));
        assert_eq!(p.config_file(), PathBuf::from("/tmp/h/config/config.toml"));
        assert_eq!(p.daemon_log(), PathBuf::from("/tmp/h/data/logs/daemon.log"));
        assert_eq!(p.managed_worktrees(), PathBuf::from("/tmp/h/data/worktrees"));
    }

    #[test]
    fn runtime_dir_override_applies_on_top() {
        let p = Paths::resolve_from(env(&[("VETT_HOME", "/tmp/h"), ("VETT_RUNTIME_DIR", "/tmp/r")])).unwrap();
        assert_eq!(p.socket(), PathBuf::from("/tmp/r/trd.sock"));
        assert_eq!(p.data_dir, PathBuf::from("/tmp/h/data"));
    }

    #[test]
    fn overlong_socket_path_is_rejected_with_hint() {
        let long = format!("/tmp/{}", "x".repeat(120));
        let err = Paths::resolve_from(env(&[("VETT_HOME", &long)])).unwrap_err();
        assert!(matches!(err, PathsError::SocketTooLong { .. }));
        assert!(err.hint().contains("VETT_RUNTIME_DIR"));
    }
}
```

- [ ] **Step 3: Run the tests and confirm they fail**

Run: `justrust test -p vett-proc -p vett-paths`
Expected: compile errors (`Cmd`, `Paths` undefined).

- [ ] **Step 4: Implement**

`crates/vett-proc/src/lib.rs` (above the test module):

```rust
//! Runs external tools with a timeout and maps failures to `PortError`.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use vett_core::error::{PortError, PortErrorKind};

#[derive(Debug, Clone)]
pub struct Cmd {
    program: PathBuf,
    args: Vec<OsString>,
    cwd: Option<PathBuf>,
    timeout: Duration,
    missing_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl ProcOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

impl Cmd {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), args: Vec::new(), cwd: None, timeout: Duration::from_secs(60), missing_hint: None }
    }

    #[must_use]
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub fn missing_hint(mut self, hint: impl Into<String>) -> Self {
        self.missing_hint = Some(hint.into());
        self
    }

    fn name(&self) -> String {
        self.program
            .file_name()
            .map_or_else(|| self.program.display().to_string(), |n| n.to_string_lossy().into_owned())
    }

    pub async fn output(self) -> Result<ProcOutput, PortError> {
        let name = self.name();
        let mut cmd = tokio::process::Command::new(&self.program);
        cmd.args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(dir) = &self.cwd {
            cmd.current_dir(dir);
        }
        let child = cmd.spawn().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                let err = PortError::new(PortErrorKind::Missing, format!("`{name}` is not installed or not on PATH"));
                match &self.missing_hint {
                    Some(hint) => err.with_hint(hint.clone()),
                    None => err,
                }
            } else {
                PortError::internal(format!("cannot run `{name}`: {e}"))
            }
        })?;
        match tokio::time::timeout(self.timeout, child.wait_with_output()).await {
            Ok(Ok(out)) => Ok(ProcOutput {
                code: out.status.code(),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }),
            Ok(Err(e)) => Err(PortError::internal(format!("`{name}` failed: {e}"))),
            Err(_) => Err(PortError::new(
                PortErrorKind::Unavailable,
                format!("`{name}` timed out after {}s", self.timeout.as_secs_f32()),
            )),
        }
    }
}
```

`crates/vett-paths/src/lib.rs` (above the test module):

```rust
//! Where vett keeps its config, data and runtime files.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Unix socket paths are limited to 104 bytes on macOS and 108 on Linux; stay well under both.
pub const MAX_SOCKET_PATH: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    #[error("cannot determine your home directory")]
    NoHome,
    #[error("socket path {} is {len} bytes long, but the limit is {max}", path.display())]
    SocketTooLong { path: PathBuf, len: usize, max: usize },
}

impl PathsError {
    pub fn hint(&self) -> &'static str {
        match self {
            Self::NoHome => "set VETT_HOME to a writable directory",
            Self::SocketTooLong { .. } => "set VETT_RUNTIME_DIR (or VETT_HOME) to a shorter directory",
        }
    }
}

impl Paths {
    pub fn from_home(home: &Path) -> Self {
        Self { config_dir: home.join("config"), data_dir: home.join("data"), runtime_dir: home.join("run") }
    }

    pub fn resolve() -> Result<Self, PathsError> {
        Self::resolve_from(|key| std::env::var_os(key))
    }

    pub fn resolve_from(env: impl Fn(&str) -> Option<OsString>) -> Result<Self, PathsError> {
        let mut paths = if let Some(home) = env("VETT_HOME") {
            Self::from_home(Path::new(&home))
        } else {
            let dirs = directories::ProjectDirs::from("", "", "vett").ok_or(PathsError::NoHome)?;
            let runtime_dir = dirs.runtime_dir().map_or_else(
                || std::env::temp_dir().join(format!("vett-{}", rustix::process::getuid().as_raw())),
                Path::to_path_buf,
            );
            Self { config_dir: dirs.config_dir().to_path_buf(), data_dir: dirs.data_dir().to_path_buf(), runtime_dir }
        };
        if let Some(runtime) = env("VETT_RUNTIME_DIR") {
            paths.runtime_dir = PathBuf::from(runtime);
        }
        paths.check_socket_len()?;
        Ok(paths)
    }

    pub fn socket(&self) -> PathBuf {
        self.runtime_dir.join("trd.sock")
    }
    pub fn pid_file(&self) -> PathBuf {
        self.runtime_dir.join("trd.pid")
    }
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
    pub fn db_file(&self) -> PathBuf {
        self.data_dir.join("trd.db")
    }
    pub fn log_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }
    pub fn daemon_log(&self) -> PathBuf {
        self.log_dir().join("daemon.log")
    }
    pub fn managed_worktrees(&self) -> PathBuf {
        self.data_dir.join("worktrees")
    }

    pub fn check_socket_len(&self) -> Result<(), PathsError> {
        let path = self.socket();
        let len = path.as_os_str().len();
        if len > MAX_SOCKET_PATH {
            return Err(PathsError::SocketTooLong { path, len, max: MAX_SOCKET_PATH });
        }
        Ok(())
    }
}
```

`crates/adapters/vett-system/src/lib.rs`:

```rust
//! Real clock and id generator.

use vett_core::Timestamp;
use vett_core::ports::{Clock, IdGen};
use uuid::Uuid;

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

pub struct UuidV7Ids;

impl IdGen for UuidV7Ids {
    fn new_uuid(&self) -> Uuid {
        Uuid::now_v7()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_time_ordered() {
        let a = UuidV7Ids.new_uuid();
        let b = UuidV7Ids.new_uuid();
        assert!(a < b);
        assert_eq!(a.get_version_num(), 7);
    }
}
```

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-proc -p vett-paths -p vett-system`
Expected: 4 + 3 + 1 tests pass.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/vett-proc crates/vett-paths crates/adapters/vett-system
git commit -m "feat: process runner, path resolution, system clock and ids"
```

---

### Task 5: SQLite store adapter

**Files:**
- Create: `crates/adapters/vett-store-sqlite/{Cargo.toml,src/lib.rs,tests/store.rs}`
- Modify: `Cargo.toml` (member `crates/adapters/vett-store-sqlite`; workspace dep `vett-store-sqlite = { path = "crates/adapters/vett-store-sqlite" }`)

**Interfaces:**
- Consumes: the `Store` trait and `vett_testkit::contract::store_contract`.
- Produces: `vett_store_sqlite::SqliteStore` with `open(path: &Path) -> Result<Self, PortError>`, `open_in_memory() -> Result<Self, PortError>`, and `impl Store`.

Schema versioning uses `PRAGMA user_version`. Migration *n* (1-based) is `MIGRATIONS[n-1]`. A database whose version is newer than this binary knows about is refused with kind `Invalid` and an upgrade hint; the store never silently writes to it.

- [ ] **Step 1: Manifest**

```toml
[package]
name = "vett-store-sqlite"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
vett-core.workspace = true
async-trait.workspace = true
rusqlite.workspace = true
serde_json.workspace = true
tokio.workspace = true

[dev-dependencies]
vett-testkit.workspace = true
tempfile.workspace = true

[lints]
workspace = true
```

- [ ] **Step 2: Write the failing tests**

`crates/adapters/vett-store-sqlite/tests/store.rs`:

```rust
use std::sync::Arc;

use vett_core::error::PortErrorKind;
use vett_core::ports::Store;
use vett_store_sqlite::SqliteStore;
use vett_testkit::builders::project;
use vett_testkit::contract::store_contract;

#[tokio::test]
async fn sqlite_store_satisfies_store_contract() {
    store_contract(|| Arc::new(SqliteStore::open_in_memory().unwrap())).await;
}

#[tokio::test]
async fn data_survives_reopening_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/trd.db");
    let p = project(1, "widget", "/src/widget", "acme/widget");
    SqliteStore::open(&path).unwrap().insert_project(&p).await.unwrap();
    let reopened = SqliteStore::open(&path).unwrap();
    assert_eq!(reopened.list_projects().await.unwrap(), vec![p]);
}

#[tokio::test]
async fn newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trd.db");
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);

    let Err(err) = SqliteStore::open(&path) else { panic!("expected an error") };
    assert_eq!(err.kind, PortErrorKind::Invalid);
    assert!(err.message.contains("99"));
    assert!(err.hint.is_some());
}
```

Also add `rusqlite.workspace = true` under `[dev-dependencies]`.

- [ ] **Step 3: Run the tests and confirm they fail**

Run: `justrust test -p vett-store-sqlite`
Expected: compile error (`SqliteStore` undefined).

- [ ] **Step 4: Implement**

`crates/adapters/vett-store-sqlite/src/lib.rs`:

```rust
//! `Store` backed by a single SQLite file.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::{Connection, OptionalExtension, params};
use vett_core::Timestamp;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::event::{Event, EventKind, NewEvent};
use vett_core::ids::ProjectId;
use vett_core::ports::Store;
use vett_core::project::{Project, RepoSlug};

const MIGRATIONS: &[&str] = &[r"
CREATE TABLE projects (
    id             TEXT PRIMARY KEY,
    name           TEXT NOT NULL UNIQUE,
    root           TEXT NOT NULL UNIQUE,
    owner          TEXT NOT NULL,
    repo           TEXT NOT NULL,
    default_branch TEXT NOT NULL,
    registered_at  TEXT NOT NULL
);
CREATE TABLE events (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    at         TEXT NOT NULL,
    kind       TEXT NOT NULL,
    project_id TEXT,
    payload    TEXT NOT NULL
);
"];

const PROJECT_COLUMNS: &str = "id, name, root, owner, repo, default_branch, registered_at";

#[derive(Clone)]
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, PortError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| PortError::internal(format!("cannot create {}: {e}", parent.display())))?;
        }
        let conn = Connection::open(path).map_err(sql_err)?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(())).map_err(sql_err)?;
        conn.pragma_update(None, "foreign_keys", "ON").map_err(sql_err)?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(sql_err)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, PortError> {
        Self::init(Connection::open_in_memory().map_err(sql_err)?)
    }

    fn init(mut conn: Connection) -> Result<Self, PortError> {
        migrate(&mut conn)?;
        Ok(Self { conn: Arc::new(Mutex::new(conn)) })
    }

    async fn call<T, F>(&self, f: F) -> Result<T, PortError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, PortError> + Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn.lock().map_err(|_| PortError::internal("store mutex poisoned"))?;
            f(&guard)
        })
        .await
        .map_err(|e| PortError::internal(format!("store task failed: {e}")))?
    }
}

fn migrate(conn: &mut Connection) -> Result<(), PortError> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(sql_err)?;
    let current = usize::try_from(version).map_err(|_| PortError::internal("negative schema version"))?;
    if current > MIGRATIONS.len() {
        return Err(PortError::new(
            PortErrorKind::Invalid,
            format!("database schema version {current} is newer than this vett supports ({})", MIGRATIONS.len()),
        )
        .with_hint("upgrade vett to the latest version"));
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction().map_err(sql_err)?;
        tx.execute_batch(sql).map_err(sql_err)?;
        tx.pragma_update(None, "user_version", i64::try_from(index + 1).expect("few migrations"))
            .map_err(sql_err)?;
        tx.commit().map_err(sql_err)?;
    }
    Ok(())
}

fn sql_err(e: rusqlite::Error) -> PortError {
    if let rusqlite::Error::SqliteFailure(failure, _) = &e {
        if failure.code == rusqlite::ErrorCode::ConstraintViolation {
            return PortError::new(PortErrorKind::Conflict, e.to_string());
        }
    }
    PortError::internal(format!("database error: {e}"))
}

fn corrupt(e: impl Display) -> PortError {
    PortError::internal(format!("corrupt database row: {e}"))
}

struct RawProject {
    id: String,
    name: String,
    root: String,
    owner: String,
    repo: String,
    default_branch: String,
    registered_at: String,
}

fn raw_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawProject> {
    Ok(RawProject {
        id: row.get(0)?,
        name: row.get(1)?,
        root: row.get(2)?,
        owner: row.get(3)?,
        repo: row.get(4)?,
        default_branch: row.get(5)?,
        registered_at: row.get(6)?,
    })
}

impl RawProject {
    fn into_project(self) -> Result<Project, PortError> {
        Ok(Project {
            id: self.id.parse::<ProjectId>().map_err(corrupt)?,
            name: self.name,
            root: PathBuf::from(self.root),
            repo: RepoSlug::new(self.owner, self.repo),
            default_branch: self.default_branch,
            registered_at: self.registered_at.parse::<Timestamp>().map_err(corrupt)?,
        })
    }
}

#[async_trait]
impl Store for SqliteStore {
    async fn insert_project(&self, project: &Project) -> Result<(), PortError> {
        let p = project.clone();
        self.call(move |c| {
            let root = p
                .root
                .to_str()
                .ok_or_else(|| PortError::new(PortErrorKind::Invalid, "project path is not valid UTF-8"))?;
            c.execute(
                &format!("INSERT INTO projects ({PROJECT_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
                params![
                    p.id.to_string(),
                    p.name,
                    root,
                    p.repo.owner,
                    p.repo.name,
                    p.default_branch,
                    p.registered_at.to_string()
                ],
            )
            .map_err(sql_err)?;
            Ok(())
        })
        .await
    }

    async fn list_projects(&self) -> Result<Vec<Project>, PortError> {
        self.call(|c| {
            let mut stmt =
                c.prepare(&format!("SELECT {PROJECT_COLUMNS} FROM projects ORDER BY name")).map_err(sql_err)?;
            let rows = stmt.query_map([], raw_project).map_err(sql_err)?;
            rows.map(|r| r.map_err(sql_err).and_then(RawProject::into_project)).collect()
        })
        .await
    }

    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError> {
        self.call(move |c| {
            c.query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1"),
                [id.to_string()],
                raw_project,
            )
            .optional()
            .map_err(sql_err)?
            .map(RawProject::into_project)
            .transpose()
        })
        .await
    }

    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        self.call(move |c| {
            Ok(c.execute("DELETE FROM projects WHERE id = ?1", [id.to_string()]).map_err(sql_err)? > 0)
        })
        .await
    }

    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError> {
        let event = event.clone();
        self.call(move |c| {
            let payload = serde_json::to_string(&event.payload).map_err(|e| PortError::internal(e.to_string()))?;
            c.execute(
                "INSERT INTO events (at, kind, project_id, payload) VALUES (?1, ?2, ?3, ?4)",
                params![at.to_string(), event.kind.as_str(), event.project.map(|p| p.to_string()), payload],
            )
            .map_err(sql_err)?;
            let seq = u64::try_from(c.last_insert_rowid()).map_err(corrupt)?;
            Ok(Event { seq, at, kind: event.kind, project: event.project, payload: event.payload })
        })
        .await
    }

    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError> {
        self.call(move |c| {
            let mut stmt = c
                .prepare("SELECT seq, at, kind, project_id, payload FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2")
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![i64::try_from(after_seq).unwrap_or(i64::MAX), limit], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .map_err(sql_err)?;
            rows.map(|row| {
                let (seq, at, kind, project, payload) = row.map_err(sql_err)?;
                Ok(Event {
                    seq: u64::try_from(seq).map_err(corrupt)?,
                    at: at.parse().map_err(corrupt)?,
                    kind: EventKind::parse(&kind).ok_or_else(|| corrupt(format!("unknown event kind `{kind}`")))?,
                    project: project.map(|p| p.parse::<ProjectId>()).transpose().map_err(corrupt)?,
                    payload: serde_json::from_str(&payload).map_err(corrupt)?,
                })
            })
            .collect()
        })
        .await
    }
}
```

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-store-sqlite`
Expected: 3 tests pass.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/adapters/vett-store-sqlite
git commit -m "feat(store): SQLite store with migrations"
```

---

### Task 6: GitHub forge adapter (`gh`)

**Files:**
- Create: `crates/adapters/vett-forge-gh/{Cargo.toml,src/lib.rs,src/args.rs,src/parse.rs}`
- Create: `crates/adapters/vett-forge-gh/tests/gh.rs`, `tests/fixtures/pr_list.json`, `tests/fixtures/issue_list.json`
- Modify: `Cargo.toml` (member and workspace dep `vett-forge-gh = { path = "crates/adapters/vett-forge-gh" }`)

**Interfaces:**
- Consumes: `vett_proc::Cmd`, the `Forge` trait, forge types.
- Produces:
  - `vett_forge_gh::GhForge::new(bin: impl Into<PathBuf>) -> GhForge`, `impl Forge`
  - public helpers (used by the tests): `args::{pr_list_args, issue_list_args}`, `parse::{parse_prs, parse_issues, classify_failure}`

**Command shapes:**
- PRs, open: `gh pr list --repo O/R --limit N --json number,title,author,state,isDraft,url,headRefName,updatedAt --state open [--author @me]`
- PRs, closed: same, but with `--state all --search "is:closed sort:updated-desc"` instead of `--state open`. GitHub search treats merged PRs as closed. The adapter also drops any `OPEN` rows, as a safeguard.
- Issues: `gh issue list --repo O/R --limit N --json number,title,author,assignees,state,labels,url,updatedAt --state open|closed [--assignee @me]`
- Current user: `gh api user --jq .login`

**Failure classification** (from stderr, case-insensitive):

| stderr contains | kind | hint |
|---|---|---|
| `gh auth login`, `authentication`, `not logged in` | `Auth` | run `gh auth login` |
| `could not resolve to a repository`, `http 404` | `NotFound` | check the repository exists and you have access |
| `rate limit` | `RateLimited` | wait a few minutes and retry |
| `could not resolve host`, `connection refused`, `timeout`, `network is unreachable` | `Unavailable` | check your network connection |
| anything else | `Internal` | none (the message includes the first stderr line) |

A missing binary is `Missing` with the hint "install the GitHub CLI from https://cli.github.com and run `gh auth login`".

- [ ] **Step 1: Manifest and fixtures**

```toml
[package]
name = "vett-forge-gh"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
vett-core.workspace = true
vett-proc.workspace = true
async-trait.workspace = true
jiff.workspace = true
serde.workspace = true
serde_json.workspace = true

[dev-dependencies]
tempfile.workspace = true
tokio.workspace = true

[lints]
workspace = true
```

`tests/fixtures/pr_list.json`:

```json
[
  {"number": 12, "title": "Add retry to fetcher", "author": {"login": "octocat"}, "state": "OPEN", "isDraft": true,
   "url": "https://github.com/acme/widget/pull/12", "headRefName": "retry", "updatedAt": "2026-11-20T10:00:00Z"},
  {"number": 9, "title": "Fix 🐛 in parser", "author": null, "state": "MERGED", "isDraft": false,
   "url": "https://github.com/acme/widget/pull/9", "headRefName": "parser-fix", "updatedAt": "2026-11-18T08:30:00Z"}
]
```

`tests/fixtures/issue_list.json`:

```json
[
  {"number": 40, "title": "Crash on empty config", "author": {"login": "reporter"},
   "assignees": [{"login": "octocat"}], "state": "OPEN", "labels": [{"name": "bug"}],
   "url": "https://github.com/acme/widget/issues/40", "updatedAt": "2026-11-21T09:00:00Z"},
  {"number": 41, "title": "Docs typo", "author": {"login": "reporter"},
   "assignees": [], "state": "CLOSED", "labels": [],
   "url": "https://github.com/acme/widget/issues/41", "updatedAt": "2026-11-19T09:00:00Z"}
]
```

- [ ] **Step 2: Write the failing tests**

`crates/adapters/vett-forge-gh/tests/gh.rs`:

```rust
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use vett_core::error::PortErrorKind;
use vett_core::forge::{ItemState, ListQuery, StateFilter};
use vett_core::ports::Forge;
use vett_core::project::RepoSlug;
use vett_forge_gh::GhForge;
use vett_forge_gh::args::{issue_list_args, pr_list_args};
use vett_forge_gh::parse::{classify_failure, parse_issues, parse_prs};

fn repo() -> RepoSlug {
    RepoSlug::new("acme", "widget")
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

fn q(state: StateFilter, mine: bool) -> ListQuery {
    ListQuery { state, mine, limit: 25 }
}

#[test]
fn open_pr_args() {
    let args = pr_list_args(&repo(), &q(StateFilter::Open, true));
    assert_eq!(
        args,
        [
            "pr", "list", "--repo", "acme/widget", "--limit", "25", "--json",
            "number,title,author,state,isDraft,url,headRefName,updatedAt", "--state", "open", "--author", "@me",
        ]
    );
}

#[test]
fn closed_pr_args_use_search() {
    let args = pr_list_args(&repo(), &q(StateFilter::Closed, false));
    let tail: Vec<&str> = args[8..].iter().map(String::as_str).collect();
    assert_eq!(tail, ["--state", "all", "--search", "is:closed sort:updated-desc"]);
}

#[test]
fn issue_args() {
    let args = issue_list_args(&repo(), &q(StateFilter::Closed, true));
    let tail: Vec<&str> = args[8..].iter().map(String::as_str).collect();
    assert_eq!(tail, ["--state", "closed", "--assignee", "@me"]);
    assert_eq!(args[..2], ["issue", "list"]);
}

#[test]
fn parses_prs_including_ghost_author_and_unicode() {
    let prs = parse_prs(&repo(), &std::fs::read_to_string(fixture("pr_list.json")).unwrap()).unwrap();
    assert_eq!(prs.len(), 2);
    assert_eq!(prs[0].number, 12);
    assert!(prs[0].is_draft);
    assert_eq!(prs[0].author, "octocat");
    assert_eq!(prs[0].repo, repo());
    assert_eq!(prs[1].author, "ghost");
    assert_eq!(prs[1].state, ItemState::Merged);
    assert_eq!(prs[1].title, "Fix 🐛 in parser");
}

#[test]
fn parses_issues() {
    let issues = parse_issues(&repo(), &std::fs::read_to_string(fixture("issue_list.json")).unwrap()).unwrap();
    assert_eq!(issues[0].assignees, ["octocat"]);
    assert_eq!(issues[0].labels, ["bug"]);
    assert_eq!(issues[1].state, ItemState::Closed);
}

#[test]
fn garbage_output_is_internal() {
    assert_eq!(parse_prs(&repo(), "not json").unwrap_err().kind, PortErrorKind::Internal);
}

#[test]
fn classifies_failures() {
    let cases = [
        ("To get started with GitHub CLI, please run:  gh auth login", PortErrorKind::Auth),
        ("GraphQL: Could not resolve to a Repository with the name 'acme/nope'.", PortErrorKind::NotFound),
        ("API rate limit exceeded for user", PortErrorKind::RateLimited),
        ("error connecting to api.github.com: could not resolve host", PortErrorKind::Unavailable),
        ("something odd", PortErrorKind::Internal),
    ];
    for (stderr, kind) in cases {
        assert_eq!(classify_failure(stderr).kind, kind, "{stderr}");
    }
    assert_eq!(classify_failure("gh auth login").hint.as_deref(), Some("run `gh auth login`"));
}

fn fake_gh(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("gh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[tokio::test]
async fn runs_gh_and_parses_output() {
    let dir = tempfile::tempdir().unwrap();
    let args_file = dir.path().join("args");
    let gh = fake_gh(
        dir.path(),
        &format!("printf '%s\\n' \"$@\" > '{}'\ncat '{}'", args_file.display(), fixture("pr_list.json").display()),
    );
    let prs = GhForge::new(gh).list_prs(&repo(), &q(StateFilter::Open, false)).await.unwrap();
    assert_eq!(prs.len(), 2);
    let recorded = std::fs::read_to_string(args_file).unwrap();
    assert!(recorded.starts_with("pr\nlist\n--repo\nacme/widget\n"), "{recorded}");
}

#[tokio::test]
async fn gh_failure_is_classified() {
    let dir = tempfile::tempdir().unwrap();
    let gh = fake_gh(dir.path(), "echo 'run gh auth login to authenticate' >&2\nexit 4");
    let err = GhForge::new(gh).list_issues(&repo(), &q(StateFilter::Open, false)).await.unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Auth);
}

#[tokio::test]
async fn missing_gh_has_install_hint() {
    let err = GhForge::new("/nonexistent/gh").current_user().await.unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Missing);
    assert!(err.hint.unwrap().contains("cli.github.com"));
}

#[tokio::test]
async fn current_user_trims_output() {
    let dir = tempfile::tempdir().unwrap();
    let gh = fake_gh(dir.path(), "echo octocat");
    assert_eq!(GhForge::new(gh).current_user().await.unwrap(), "octocat");
}
```

- [ ] **Step 3: Run the tests and confirm they fail**

Run: `justrust test -p vett-forge-gh`
Expected: compile errors (crate items missing).

- [ ] **Step 4: Implement**

`src/args.rs`:

```rust
use vett_core::forge::{ListQuery, StateFilter};
use vett_core::project::RepoSlug;

pub const PR_FIELDS: &str = "number,title,author,state,isDraft,url,headRefName,updatedAt";
pub const ISSUE_FIELDS: &str = "number,title,author,assignees,state,labels,url,updatedAt";

fn base(kind: &str, repo: &RepoSlug, limit: u32, fields: &str) -> Vec<String> {
    vec![
        kind.to_string(),
        "list".to_string(),
        "--repo".to_string(),
        repo.to_string(),
        "--limit".to_string(),
        limit.to_string(),
        "--json".to_string(),
        fields.to_string(),
    ]
}

pub fn pr_list_args(repo: &RepoSlug, query: &ListQuery) -> Vec<String> {
    let mut args = base("pr", repo, query.limit, PR_FIELDS);
    match query.state {
        StateFilter::Open => args.extend(["--state".into(), "open".into()]),
        StateFilter::Closed => args.extend([
            "--state".into(),
            "all".into(),
            "--search".into(),
            "is:closed sort:updated-desc".into(),
        ]),
    }
    if query.mine {
        args.extend(["--author".into(), "@me".into()]);
    }
    args
}

pub fn issue_list_args(repo: &RepoSlug, query: &ListQuery) -> Vec<String> {
    let mut args = base("issue", repo, query.limit, ISSUE_FIELDS);
    let state = match query.state {
        StateFilter::Open => "open",
        StateFilter::Closed => "closed",
    };
    args.extend(["--state".into(), state.into()]);
    if query.mine {
        args.extend(["--assignee".into(), "@me".into()]);
    }
    args
}
```

`src/parse.rs`:

```rust
use serde::Deserialize;
use vett_core::Timestamp;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::forge::{Issue, ItemState, PullRequest};
use vett_core::project::RepoSlug;

#[derive(Deserialize)]
struct GhUser {
    login: String,
}

#[derive(Deserialize)]
struct GhLabel {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhPr {
    number: u64,
    title: String,
    author: Option<GhUser>,
    state: String,
    is_draft: bool,
    url: String,
    head_ref_name: String,
    updated_at: Timestamp,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhIssue {
    number: u64,
    title: String,
    author: Option<GhUser>,
    #[serde(default)]
    assignees: Vec<GhUser>,
    state: String,
    #[serde(default)]
    labels: Vec<GhLabel>,
    url: String,
    updated_at: Timestamp,
}

fn state(s: &str) -> ItemState {
    match s {
        "OPEN" => ItemState::Open,
        "MERGED" => ItemState::Merged,
        _ => ItemState::Closed,
    }
}

fn login(user: Option<GhUser>) -> String {
    user.map_or_else(|| "ghost".to_string(), |u| u.login)
}

fn decode<T: for<'de> Deserialize<'de>>(json: &str) -> Result<T, PortError> {
    serde_json::from_str(json).map_err(|e| PortError::internal(format!("unexpected output from gh: {e}")))
}

pub fn parse_prs(repo: &RepoSlug, json: &str) -> Result<Vec<PullRequest>, PortError> {
    let raw: Vec<GhPr> = decode(json)?;
    Ok(raw
        .into_iter()
        .map(|p| PullRequest {
            repo: repo.clone(),
            number: p.number,
            title: p.title,
            author: login(p.author),
            state: state(&p.state),
            is_draft: p.is_draft,
            url: p.url,
            head_ref: p.head_ref_name,
            updated_at: p.updated_at,
        })
        .collect())
}

pub fn parse_issues(repo: &RepoSlug, json: &str) -> Result<Vec<Issue>, PortError> {
    let raw: Vec<GhIssue> = decode(json)?;
    Ok(raw
        .into_iter()
        .map(|i| Issue {
            repo: repo.clone(),
            number: i.number,
            title: i.title,
            author: login(i.author),
            assignees: i.assignees.into_iter().map(|u| u.login).collect(),
            state: state(&i.state),
            labels: i.labels.into_iter().map(|l| l.name).collect(),
            url: i.url,
            updated_at: i.updated_at,
        })
        .collect())
}

pub fn classify_failure(stderr: &str) -> PortError {
    let text = stderr.trim();
    let lower = text.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    if has(&["gh auth login", "authentication", "not logged in"]) {
        PortError::new(PortErrorKind::Auth, "GitHub CLI is not authenticated").with_hint("run `gh auth login`")
    } else if has(&["could not resolve to a repository", "http 404"]) {
        PortError::new(PortErrorKind::NotFound, first_line(text))
            .with_hint("check the repository exists and you have access")
    } else if has(&["rate limit"]) {
        PortError::new(PortErrorKind::RateLimited, "GitHub API rate limit exceeded")
            .with_hint("wait a few minutes and retry")
    } else if has(&["could not resolve host", "connection refused", "timeout", "network is unreachable"]) {
        PortError::new(PortErrorKind::Unavailable, "cannot reach GitHub").with_hint("check your network connection")
    } else {
        PortError::internal(format!("gh failed: {}", first_line(text)))
    }
}

fn first_line(text: &str) -> String {
    text.lines().next().filter(|l| !l.is_empty()).unwrap_or("no error output").to_string()
}
```

`src/lib.rs`:

```rust
//! `Forge` implemented by shelling out to the GitHub CLI.

pub mod args;
pub mod parse;

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use vett_core::error::PortError;
use vett_core::forge::{Issue, ItemState, ListQuery, PullRequest, StateFilter};
use vett_core::ports::Forge;
use vett_core::project::RepoSlug;
use vett_proc::Cmd;

const MISSING_HINT: &str = "install the GitHub CLI from https://cli.github.com and run `gh auth login`";

pub struct GhForge {
    bin: PathBuf,
    timeout: Duration,
}

impl GhForge {
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self { bin: bin.into(), timeout: Duration::from_secs(30) }
    }

    async fn gh(&self, args: Vec<String>) -> Result<String, PortError> {
        let out = Cmd::new(&self.bin).args(args).timeout(self.timeout).missing_hint(MISSING_HINT).output().await?;
        if out.success() { Ok(out.stdout) } else { Err(parse::classify_failure(&out.stderr)) }
    }
}

#[async_trait]
impl Forge for GhForge {
    async fn list_prs(&self, repo: &RepoSlug, query: &ListQuery) -> Result<Vec<PullRequest>, PortError> {
        let json = self.gh(args::pr_list_args(repo, query)).await?;
        let mut prs = parse::parse_prs(repo, &json)?;
        if query.state == StateFilter::Closed {
            prs.retain(|p| p.state != ItemState::Open);
        }
        Ok(prs)
    }

    async fn list_issues(&self, repo: &RepoSlug, query: &ListQuery) -> Result<Vec<Issue>, PortError> {
        let json = self.gh(args::issue_list_args(repo, query)).await?;
        parse::parse_issues(repo, &json)
    }

    async fn current_user(&self) -> Result<String, PortError> {
        let out = self.gh(vec!["api".into(), "user".into(), "--jq".into(), ".login".into()]).await?;
        Ok(out.trim().to_string())
    }
}
```

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-forge-gh`
Expected: 11 tests pass. If `runs_gh_and_parses_output` fails intermittently with "Text file busy", that is the Linux ETXTBSY race between writing a script and executing it while another test thread forks. Fix it by writing the script to a temp name and `rename`-ing it into place before executing.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/adapters/vett-forge-gh
git commit -m "feat(forge): GitHub adapter over gh CLI"
```

---

### Task 7: Git VCS adapter

**Files:**
- Create: `crates/adapters/vett-vcs-git/{Cargo.toml,src/lib.rs,src/parse.rs,tests/git.rs}`
- Modify: `Cargo.toml` (member and workspace dep `vett-vcs-git = { path = "crates/adapters/vett-vcs-git" }`)

**Interfaces:**
- Consumes: `vett_proc::Cmd`, the `Vcs` trait.
- Produces:
  - `vett_vcs_git::GitVcs::new(bin: impl Into<PathBuf>) -> GitVcs`, `impl Vcs`
  - `vett_vcs_git::parse::{parse_github_remote(&str) -> Option<RepoSlug>, parse_worktree_porcelain(&str) -> Vec<WorktreeEntry>}`

**Behaviour:**
- `discover(path)` runs `git -C <path> rev-parse --path-format=absolute --git-common-dir`.
  - A failure is `NotFound` ("… is not inside a git repository").
  - The root is the parent of the common dir when the common dir is named `.git`. Otherwise the repo is bare, which is `Invalid`.
  - This makes discovery from a linked worktree return the **main** checkout.
- The remote comes from `git -C <root> remote get-url origin`. When there is no remote, or it isn't on GitHub, `repo` is `None`.
- The default branch comes from `git symbolic-ref --quiet --short refs/remotes/origin/HEAD` with the `origin/` prefix stripped. Fallbacks: the current branch, then `main` when HEAD is detached.
- `list_worktrees(root)` parses `git -C <root> worktree list --porcelain`.

- [ ] **Step 1: Manifest**

```toml
[package]
name = "vett-vcs-git"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
vett-core.workspace = true
vett-proc.workspace = true
async-trait.workspace = true

[dev-dependencies]
tempfile.workspace = true
tokio.workspace = true

[lints]
workspace = true
```

- [ ] **Step 2: Write the failing tests**

`crates/adapters/vett-vcs-git/tests/git.rs`:

```rust
use std::path::{Path, PathBuf};
use std::process::Command;

use vett_core::error::PortErrorKind;
use vett_core::ports::Vcs;
use vett_core::project::RepoSlug;
use vett_vcs_git::GitVcs;
use vett_vcs_git::parse::{parse_github_remote, parse_worktree_porcelain};

#[test]
fn parses_github_remotes() {
    let widget = Some(RepoSlug::new("acme", "widget"));
    for url in [
        "https://github.com/acme/widget.git",
        "https://github.com/acme/widget",
        "https://github.com/acme/widget/",
        "git@github.com:acme/widget.git",
        "ssh://git@github.com/acme/widget.git",
    ] {
        assert_eq!(parse_github_remote(url), widget, "{url}");
    }
    assert_eq!(parse_github_remote("https://gitlab.com/acme/widget.git"), None);
    assert_eq!(parse_github_remote("git@github.com:acme"), None);
}

#[test]
fn parses_worktree_porcelain() {
    let text = "worktree /src/widget\nHEAD aaa\nbranch refs/heads/main\n\n\
                worktree /wt/feature\nHEAD bbb\ndetached\n\n\
                worktree /src/bare.git\nbare\n";
    let entries = parse_worktree_porcelain(text);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].path, PathBuf::from("/src/widget"));
    assert_eq!(entries[0].branch.as_deref(), Some("main"));
    assert_eq!(entries[0].head, "aaa");
    assert!(entries[1].detached && entries[1].branch.is_none());
    assert!(entries[2].bare);
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

/// A canonicalized temp dir containing `widget/` with one commit and a GitHub origin.
fn repo() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap().join("widget");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("README.md"), "hi\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "init"]);
    git(&root, &["remote", "add", "origin", "git@github.com:acme/widget.git"]);
    (tmp, root)
}

#[tokio::test]
async fn discover_from_subdirectory() {
    let (_tmp, root) = repo();
    std::fs::create_dir(root.join("src")).unwrap();
    let info = GitVcs::new("git").discover(&root.join("src")).await.unwrap();
    assert_eq!(info.root, root);
    assert_eq!(info.repo, Some(RepoSlug::new("acme", "widget")));
    assert_eq!(info.default_branch, "main");
}

#[tokio::test]
async fn discover_from_linked_worktree_returns_main_root() {
    let (tmp, root) = repo();
    let wt = std::fs::canonicalize(tmp.path()).unwrap().join("wt-feature");
    git(&root, &["worktree", "add", "-q", "-b", "feature", wt.to_str().unwrap()]);
    let info = GitVcs::new("git").discover(&wt).await.unwrap();
    assert_eq!(info.root, root);

    let entries = GitVcs::new("git").list_worktrees(&root).await.unwrap();
    let paths: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
    assert_eq!(paths, vec![root.clone(), wt]);
    assert_eq!(entries[1].branch.as_deref(), Some("feature"));
}

#[tokio::test]
async fn repo_without_origin_has_no_slug() {
    let (_tmp, root) = repo();
    git(&root, &["remote", "remove", "origin"]);
    assert_eq!(GitVcs::new("git").discover(&root).await.unwrap().repo, None);
}

#[tokio::test]
async fn outside_a_repo_is_not_found() {
    let tmp = tempfile::tempdir().unwrap();
    let err = GitVcs::new("git").discover(tmp.path()).await.unwrap_err();
    assert_eq!(err.kind, PortErrorKind::NotFound);
    assert!(err.message.contains("not inside a git repository"));
}
```

- [ ] **Step 3: Run the tests and confirm they fail**

Run: `justrust test -p vett-vcs-git`
Expected: compile errors.

- [ ] **Step 4: Implement**

`src/parse.rs`:

```rust
use std::path::PathBuf;

use vett_core::project::RepoSlug;
use vett_core::vcs::WorktreeEntry;

pub fn parse_github_remote(url: &str) -> Option<RepoSlug> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    rest.parse().ok()
}

pub fn parse_worktree_porcelain(text: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            entries.extend(current.take());
            current = Some(WorktreeEntry {
                path: PathBuf::from(path),
                branch: None,
                head: String::new(),
                detached: false,
                bare: false,
            });
            continue;
        }
        let Some(entry) = current.as_mut() else { continue };
        if let Some(head) = line.strip_prefix("HEAD ") {
            entry.head = head.to_string();
        } else if let Some(branch) = line.strip_prefix("branch ") {
            entry.branch = Some(branch.strip_prefix("refs/heads/").unwrap_or(branch).to_string());
        } else if line == "detached" {
            entry.detached = true;
        } else if line == "bare" {
            entry.bare = true;
        }
    }
    entries.extend(current);
    entries
}
```

`src/lib.rs`:

```rust
//! `Vcs` implemented with the git CLI.

pub mod parse;

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::Vcs;
use vett_core::vcs::{RepoInfo, WorktreeEntry};
use vett_proc::{Cmd, ProcOutput};

pub struct GitVcs {
    bin: PathBuf,
}

impl GitVcs {
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self { bin: bin.into() }
    }

    async fn git(&self, dir: &Path, args: &[&str]) -> Result<ProcOutput, PortError> {
        Cmd::new(&self.bin)
            .arg("-C")
            .arg(dir)
            .args(args)
            .timeout(Duration::from_secs(15))
            .missing_hint("install git from https://git-scm.com/downloads")
            .output()
            .await
    }

    async fn default_branch(&self, root: &Path) -> Result<String, PortError> {
        let origin_head = self.git(root, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]).await?;
        if origin_head.success() {
            let name = origin_head.stdout.trim();
            return Ok(name.strip_prefix("origin/").unwrap_or(name).to_string());
        }
        let head = self.git(root, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
        let name = head.stdout.trim();
        Ok(if head.success() && name != "HEAD" && !name.is_empty() { name.to_string() } else { "main".to_string() })
    }
}

#[async_trait]
impl Vcs for GitVcs {
    async fn discover(&self, path: &Path) -> Result<RepoInfo, PortError> {
        let out = self.git(path, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await?;
        if !out.success() {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("{} is not inside a git repository", path.display()),
            )
            .with_hint("run vett from inside a git checkout, or pass the path of one"));
        }
        let common = PathBuf::from(out.stdout.trim());
        let root = match (common.file_name(), common.parent()) {
            (Some(name), Some(parent)) if name == ".git" => parent.to_path_buf(),
            _ => return Err(PortError::new(PortErrorKind::Invalid, "bare repositories are not supported")),
        };
        let remote = self.git(&root, &["remote", "get-url", "origin"]).await?;
        let repo = if remote.success() { parse::parse_github_remote(remote.stdout.trim()) } else { None };
        let default_branch = self.default_branch(&root).await?;
        Ok(RepoInfo { root, repo, default_branch })
    }

    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError> {
        let out = self.git(root, &["worktree", "list", "--porcelain"]).await?;
        if !out.success() {
            return Err(PortError::internal(format!(
                "git worktree list failed in {}: {}",
                root.display(),
                out.stderr.trim()
            )));
        }
        Ok(parse::parse_worktree_porcelain(&out.stdout))
    }
}
```

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-vcs-git`
Expected: 6 tests pass.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/adapters/vett-vcs-git
git commit -m "feat(vcs): git adapter with worktree-aware discovery"
```

---

### Task 8: `vett-api` — wire types, error envelope, exit codes, routes

**Files:**
- Create: `crates/vett-api/{Cargo.toml,src/lib.rs,src/error.rs,src/dto.rs,src/routes.rs}`
- Modify: `Cargo.toml` (member and workspace dep `vett-api = { path = "crates/vett-api" }`)

`vett-api` does **not** depend on `vett-core`. It is the contract that clients (the CLI, later the TUI and a GUI) compile against. Timestamps are RFC 3339 strings, and ids are strings.

**Interfaces:**
- Produces:

```rust
pub const VERSION: &str;                                    // CARGO_PKG_VERSION
pub enum ErrorCode { Internal, Usage, Invalid, NotFound, Refused, Conflict, DependencyMissing,
                     Auth, DaemonUnavailable, Unavailable, RateLimited }   // serde snake_case
impl ErrorCode { pub fn exit_code(self) -> u8; pub fn http_status(self) -> u16; }
pub struct ErrorBody { pub code: ErrorCode, pub message: String, pub hint: Option<String> }
impl ErrorBody { pub fn new(code, message) -> Self; pub fn with_hint(self, hint) -> Self; pub fn internal(message) -> Self; }
pub struct ErrorEnvelope { pub error: ErrorBody }
// dto
pub struct HealthDto { pub ok: bool, pub version: String, pub pid: u32 }
pub struct StatusDto { pub version: String, pub pid: u32, pub started_at: String, pub uptime_secs: u64,
                       pub projects: usize, pub socket: String }
pub struct ProjectDto { pub id, pub name, pub root, pub repo, pub default_branch, pub registered_at: String }
pub struct RegisterProjectReq { pub path: String }
pub enum ItemStateDto { Open, Closed, Merged }
pub struct PullRequestDto { pub repo: String, pub number: u64, pub title: String, pub author: String,
                            pub state: ItemStateDto, pub draft: bool, pub url: String, pub head_ref: String, pub updated_at: String }
pub struct IssueDto { pub repo, pub number, pub title, pub author, pub assignees: Vec<String>,
                      pub state, pub labels: Vec<String>, pub url, pub updated_at }
pub struct WorktreeDto { pub project: String, pub path: String, pub branch: Option<String>, pub head: String,
                         pub detached: bool, pub managed: bool }
pub struct WarningDto { pub repo: String, pub code: ErrorCode, pub message: String, pub hint: Option<String> }
pub struct ListDto<T> { pub items: Vec<T>, pub warnings: Vec<WarningDto> }
pub struct EventDto { pub seq: u64, pub at: String, pub kind: String, pub project: Option<String>, pub payload: serde_json::Value }
pub struct IdentityDto { pub login: String }
pub struct StopDto { pub stopped: bool }
pub enum ScopeParam { All, Current }                       // default All
pub enum StateParam { Open, Closed }                       // default Open
pub struct ListParams { pub scope: ScopeParam, pub cwd: Option<String>, pub state: StateParam, pub mine: bool, pub limit: u32 } // limit default 30
pub struct ScopeParams { pub scope: ScopeParam, pub cwd: Option<String> }
pub struct EventsParams { pub after: Option<u64> }
// routes
pub const HEALTH, STATUS, SHUTDOWN, PROJECTS, PROJECT, FORGE_PRS, FORGE_ISSUES, WORKTREES, EVENTS, IDENTITY: &str;
pub fn project(selector: &str) -> String;                  // percent-encoded
```

- [ ] **Step 1: Manifest**

```toml
[package]
name = "vett-api"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
percent-encoding.workspace = true
serde.workspace = true
serde_json.workspace = true

[dev-dependencies]
serde_urlencoded.workspace = true

[lints]
workspace = true
```

- [ ] **Step 2: Write the failing tests**

Create `crates/vett-api/tests/api.rs`:

```rust
use vett_api::routes;
use vett_api::{ErrorBody, ErrorCode, ErrorEnvelope, ListParams, ScopeParam, StateParam};

#[test]
fn exit_codes_match_the_spec_table() {
    use ErrorCode::*;
    let table = [
        (Internal, 1), (Usage, 2), (Invalid, 2), (NotFound, 3), (Refused, 4), (Conflict, 4),
        (DependencyMissing, 5), (Auth, 5), (DaemonUnavailable, 6), (Unavailable, 7), (RateLimited, 7),
    ];
    for (code, exit) in table {
        assert_eq!(code.exit_code(), exit, "{code:?}");
    }
    assert_eq!(NotFound.http_status(), 404);
    assert_eq!(Usage.http_status(), 400);
}

#[test]
fn envelope_shape_is_stable() {
    let env = ErrorEnvelope { error: ErrorBody::new(ErrorCode::DependencyMissing, "gh missing").with_hint("install gh") };
    assert_eq!(
        serde_json::to_value(&env).unwrap(),
        serde_json::json!({"error": {"code": "dependency_missing", "message": "gh missing", "hint": "install gh"}})
    );
    let no_hint = serde_json::to_value(ErrorBody::internal("boom")).unwrap();
    assert!(no_hint.get("hint").is_none());
}

#[test]
fn list_params_round_trip_through_a_query_string() {
    let p = ListParams { scope: ScopeParam::Current, cwd: Some("/src/a b".into()), state: StateParam::Closed, mine: true, limit: 5 };
    let qs = serde_urlencoded::to_string(&p).unwrap();
    assert_eq!(serde_urlencoded::from_str::<ListParams>(&qs).unwrap(), p);

    let defaults: ListParams = serde_urlencoded::from_str("").unwrap();
    assert_eq!(defaults, ListParams { scope: ScopeParam::All, cwd: None, state: StateParam::Open, mine: false, limit: 30 });
}

#[test]
fn project_route_encodes_selector() {
    assert_eq!(routes::project("widget"), "/v1/projects/widget");
    assert_eq!(routes::project("a b/c"), "/v1/projects/a%20b%2Fc");
}
```

- [ ] **Step 3: Run the tests and confirm they fail**

Run: `justrust test -p vett-api`
Expected: compile errors.

- [ ] **Step 4: Implement**

`src/lib.rs`:

```rust
//! The daemon's HTTP contract: request/response types, error envelope, routes and exit codes.

mod dto;
mod error;
pub mod routes;

pub use dto::*;
pub use error::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
```

`src/error.rs`:

```rust
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Internal,
    Usage,
    Invalid,
    NotFound,
    Refused,
    Conflict,
    DependencyMissing,
    Auth,
    DaemonUnavailable,
    Unavailable,
    RateLimited,
}

impl ErrorCode {
    /// Process exit code for the CLI (spec §15.2).
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Internal => 1,
            Self::Usage | Self::Invalid => 2,
            Self::NotFound => 3,
            Self::Refused | Self::Conflict => 4,
            Self::DependencyMissing | Self::Auth => 5,
            Self::DaemonUnavailable => 6,
            Self::Unavailable | Self::RateLimited => 7,
        }
    }

    pub fn http_status(self) -> u16 {
        match self {
            Self::Internal => 500,
            Self::Usage => 400,
            Self::Invalid => 422,
            Self::NotFound => 404,
            Self::Refused | Self::Conflict => 409,
            Self::DependencyMissing | Self::Auth => 424,
            Self::DaemonUnavailable | Self::Unavailable => 503,
            Self::RateLimited => 429,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl ErrorBody {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), hint: None }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}
```

`src/dto.rs`:

```rust
use serde::{Deserialize, Serialize};

use crate::ErrorCode;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthDto {
    pub ok: bool,
    pub version: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusDto {
    pub version: String,
    pub pid: u32,
    pub started_at: String,
    pub uptime_secs: u64,
    pub projects: usize,
    pub socket: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDto {
    pub id: String,
    pub name: String,
    pub root: String,
    pub repo: String,
    pub default_branch: String,
    pub registered_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterProjectReq {
    /// Absolute path inside the repository.
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStateDto {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestDto {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: ItemStateDto,
    pub draft: bool,
    pub url: String,
    pub head_ref: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueDto {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub assignees: Vec<String>,
    pub state: ItemStateDto,
    pub labels: Vec<String>,
    pub url: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeDto {
    pub project: String,
    pub path: String,
    pub branch: Option<String>,
    pub head: String,
    pub detached: bool,
    pub managed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarningDto {
    pub repo: String,
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListDto<T> {
    pub items: Vec<T>,
    pub warnings: Vec<WarningDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventDto {
    pub seq: u64,
    pub at: String,
    pub kind: String,
    pub project: Option<String>,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityDto {
    pub login: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopDto {
    pub stopped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeParam {
    #[default]
    All,
    Current,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateParam {
    #[default]
    Open,
    Closed,
}

fn default_limit() -> u32 {
    30
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListParams {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub state: StateParam,
    #[serde(default)]
    pub mine: bool,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScopeParams {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EventsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
}
```

`src/routes.rs`:

```rust
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

pub const HEALTH: &str = "/v1/health";
pub const STATUS: &str = "/v1/status";
pub const SHUTDOWN: &str = "/v1/daemon/shutdown";
pub const PROJECTS: &str = "/v1/projects";
/// axum route pattern; build concrete paths with [`project`].
pub const PROJECT: &str = "/v1/projects/{selector}";
pub const FORGE_PRS: &str = "/v1/forge/prs";
pub const FORGE_ISSUES: &str = "/v1/forge/issues";
pub const WORKTREES: &str = "/v1/worktrees";
pub const EVENTS: &str = "/v1/events";
pub const IDENTITY: &str = "/v1/setup/identity";

pub fn project(selector: &str) -> String {
    format!("/v1/projects/{}", utf8_percent_encode(selector, NON_ALPHANUMERIC))
}
```

`NON_ALPHANUMERIC` also encodes `-`. The test expects `widget` unchanged, which is all alphanumeric. Selectors such as `other-widget` become `other%2Dwidget`, which axum decodes back correctly.

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-api`
Expected: 4 tests pass.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/vett-api
git commit -m "feat(api): wire types, error envelope and exit codes"
```

---

### Task 9: Daemon core — config, instance lock, state, errors, REST routes

**Files:**
- Create: `crates/vett-daemon/Cargo.toml`
- Create: `crates/vett-daemon/src/{lib,config,lock,bus,state,error,convert}.rs`
- Create: `crates/vett-daemon/src/routes/{mod,system,projects,forge,worktrees,setup}.rs`
- Test: `crates/vett-daemon/tests/api.rs`
- Modify: `Cargo.toml` (member and workspace dep `vett-daemon = { path = "crates/vett-daemon" }`)

This task builds the router and everything behind it, all testable in-process with fakes. Task 10 adds the event stream, the Unix-socket listener and `run()`.

**Interfaces:**
- Consumes: the core services, `vett-api` types and routes, `vett_paths::Paths`.
- Produces:

```rust
// vett_daemon::config
pub struct Config { pub user: UserConfig, pub tools: ToolsConfig }      // serde, deny_unknown_fields
pub struct UserConfig { pub login: Option<String> }
pub struct ToolsConfig { pub gh: PathBuf, pub git: PathBuf }            // defaults "gh", "git"
impl Config { pub fn load(path: &Path) -> anyhow::Result<Self>; pub fn save(&self, path: &Path) -> anyhow::Result<()>; }
// vett_daemon::lock
pub struct InstanceLock;  impl InstanceLock { pub fn acquire(path: &Path) -> Result<Self, LockError>; }
pub enum LockError { AlreadyRunning { pid: String }, Io { path: PathBuf, source: io::Error } }
// vett_daemon::state
pub struct Ports { pub store: Arc<dyn Store>, pub forge: Arc<dyn Forge>, pub vcs: Arc<dyn Vcs>, pub clock: Arc<dyn Clock>, pub ids: Arc<dyn IdGen> }
#[derive(Clone)] pub struct AppState;   // Deref<Target = Inner>
pub struct Inner { pub projects: ProjectService, pub forge_query: ForgeQueryService, pub worktrees: WorktreeService,
                   pub events: Arc<EventLog>, pub bus: broadcast::Sender<Event>, pub forge: Arc<dyn Forge>,
                   pub clock: Arc<dyn Clock>, pub config: RwLock<Config>, pub paths: Paths,
                   pub started_at: Timestamp, pub shutdown: watch::Sender<bool> }
impl AppState {
    pub fn new(ports: Ports, paths: Paths, config: Config) -> Self;
    pub fn request_shutdown(&self);
    pub fn shutdown_requested(&self) -> impl Future<Output = ()> + Send + 'static;
}
// vett_daemon::app
pub fn app(state: AppState) -> axum::Router;
```

- [ ] **Step 1: Manifest**

```toml
[package]
name = "vett-daemon"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
vett-api.workspace = true
vett-core.workspace = true
vett-paths.workspace = true
vett-forge-gh.workspace = true
vett-store-sqlite.workspace = true
vett-system.workspace = true
vett-vcs-git.workspace = true
anyhow.workspace = true
axum.workspace = true
futures.workspace = true
rustix.workspace = true
serde.workspace = true
serde_json.workspace = true
thiserror.workspace = true
tokio.workspace = true
tokio-stream.workspace = true
toml.workspace = true
tracing.workspace = true

[dev-dependencies]
vett-testkit.workspace = true
http-body-util.workspace = true
tempfile.workspace = true
tower.workspace = true

[lints]
workspace = true
```

- [ ] **Step 2: Write the failing tests**

`crates/vett-daemon/tests/api.rs`:

```rust
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::forge::ItemState;
use vett_daemon::config::Config;
use vett_daemon::state::{AppState, Ports};
use vett_paths::Paths;
use vett_testkit::builders::{pr, repo_info};
use vett_testkit::fakes::{FakeForge, FakeVcs, FixedClock, MemStore, SeqIds};

pub struct Harness {
    pub _home: tempfile::TempDir,
    pub state: AppState,
    pub app: Router,
    pub forge: Arc<FakeForge>,
    pub vcs: Arc<FakeVcs>,
}

pub fn harness() -> Harness {
    let home = tempfile::tempdir().unwrap();
    let forge = Arc::new(FakeForge::with_user("octocat"));
    let vcs = Arc::new(FakeVcs::default());
    let ports = Ports {
        store: Arc::new(MemStore::default()),
        forge: forge.clone(),
        vcs: vcs.clone(),
        clock: Arc::new(FixedClock::default()),
        ids: Arc::new(SeqIds::default()),
    };
    let state = AppState::new(ports, Paths::from_home(home.path()), Config::default());
    let app = vett_daemon::app(state.clone());
    Harness { _home: home, state, app, forge, vcs }
}

pub async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
    (status, value)
}

impl Harness {
    async fn register(&self, root: &str, repo: &str) -> Value {
        self.vcs.add_repo(root, repo_info(root, Some(repo)));
        let (status, body) = call(&self.app, "POST", "/v1/projects", Some(json!({ "path": root }))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }
}

#[tokio::test]
async fn health_and_status() {
    let h = harness();
    let (status, body) = call(&h.app, "GET", "/v1/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["version"], vett_api::VERSION);

    h.register("/src/widget", "acme/widget").await;
    let (_, status_body) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status_body["projects"], 1);
    assert!(status_body["socket"].as_str().unwrap().ends_with("run/trd.sock"));
}

#[tokio::test]
async fn register_list_and_remove_projects() {
    let h = harness();
    let created = h.register("/src/widget", "acme/widget").await;
    assert_eq!(created["name"], "widget");
    assert_eq!(created["repo"], "acme/widget");

    let (_, list) = call(&h.app, "GET", "/v1/projects", None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    let (status, removed) = call(&h.app, "DELETE", "/v1/projects/widget", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["name"], "widget");

    let (status, err) = call(&h.app, "DELETE", "/v1/projects/widget", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(err["error"]["code"], "not_found");
}

#[tokio::test]
async fn relative_paths_are_rejected() {
    let h = harness();
    let (status, err) = call(&h.app, "POST", "/v1/projects", Some(json!({ "path": "src/widget" }))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["error"]["code"], "invalid");
}

#[tokio::test]
async fn prs_partial_failure_returns_warning() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    h.register("/src/gadget", "acme/gadget").await;
    h.forge.add_pr(pr("acme/widget", 7, "octocat", ItemState::Open, "2026-11-20T00:00:00Z"));
    h.forge.fail_repo(
        "acme/gadget",
        PortError::new(PortErrorKind::Auth, "GitHub CLI is not authenticated").with_hint("run `gh auth login`"),
    );

    let (status, body) = call(&h.app, "GET", "/v1/forge/prs", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["number"], 7);
    assert_eq!(body["items"][0]["state"], "open");
    assert_eq!(body["warnings"][0]["repo"], "acme/gadget");
    assert_eq!(body["warnings"][0]["code"], "auth");
    assert_eq!(body["warnings"][0]["hint"], "run `gh auth login`");
}

#[tokio::test]
async fn all_repos_failing_maps_to_error_status() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    h.forge.fail_repo("acme/widget", PortError::new(PortErrorKind::Missing, "`gh` is not installed"));
    let (status, body) = call(&h.app, "GET", "/v1/forge/issues", None).await;
    assert_eq!(status.as_u16(), 424);
    assert_eq!(body["error"]["code"], "dependency_missing");
}

#[tokio::test]
async fn current_scope_requires_cwd_and_auto_registers() {
    let h = harness();
    let (status, body) = call(&h.app, "GET", "/v1/forge/prs?scope=current", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "usage");

    h.vcs.add_repo("/src/widget", repo_info("/src/widget", Some("acme/widget")));
    h.forge.add_pr(pr("acme/widget", 1, "a", ItemState::Open, "2026-11-20T00:00:00Z"));
    let (status, body) = call(&h.app, "GET", "/v1/forge/prs?scope=current&cwd=%2Fsrc%2Fwidget%2Fsub", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    let (_, projects) = call(&h.app, "GET", "/v1/projects", None).await;
    assert_eq!(projects[0]["name"], "widget");
}

#[tokio::test]
async fn current_scope_outside_repo_is_not_found() {
    let h = harness();
    let (status, body) = call(&h.app, "GET", "/v1/worktrees?scope=current&cwd=%2Ftmp", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
async fn identity_is_saved_to_config() {
    let h = harness();
    let (status, body) = call(&h.app, "POST", "/v1/setup/identity", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["login"], "octocat");
    let saved = Config::load(&h.state.paths.config_file()).unwrap();
    assert_eq!(saved.user.login.as_deref(), Some("octocat"));
}

#[tokio::test]
async fn shutdown_route_signals_shutdown() {
    let h = harness();
    let waiter = tokio::spawn(h.state.shutdown_requested());
    let (status, _) = call(&h.app, "POST", "/v1/daemon/shutdown", None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    tokio::time::timeout(std::time::Duration::from_secs(1), waiter).await.unwrap().unwrap();
}
```

Also add unit tests at the bottom of `src/lock.rs` and `src/config.rs` (written in Step 4).

- [ ] **Step 3: Run the tests and confirm they fail**

Run: `justrust test -p vett-daemon`
Expected: compile errors.

- [ ] **Step 4: Implement**

`src/lib.rs`:

```rust
//! The vett daemon: composition root, HTTP API, event bus.

pub mod bus;
pub mod config;
mod convert;
mod error;
pub mod lock;
mod routes;
pub mod state;

pub use routes::app;
```

`src/config.rs`:

```rust
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub user: UserConfig,
    pub tools: ToolsConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserConfig {
    pub login: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ToolsConfig {
    pub gh: PathBuf,
    pub git: PathBuf,
}

impl Default for ToolsConfig {
    fn default() -> Self {
        Self { gh: PathBuf::from("gh"), git: PathBuf::from("git") }
    }
}

impl Config {
    /// A missing file yields the defaults. Unknown keys are an error naming the file.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("invalid config file {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    /// Writes atomically (temp file + rename).
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let dir = path.parent().context("config path has no parent directory")?;
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?).with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("cannot replace {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults_and_save_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        let mut cfg = Config::default();
        cfg.user.login = Some("octocat".into());
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), cfg);
    }

    #[test]
    fn unknown_keys_name_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[user]\nlogn = \"typo\"\n").unwrap();
        let err = format!("{:#}", Config::load(&path).unwrap_err());
        assert!(err.contains("config.toml") && err.contains("logn"), "{err}");
    }
}
```

`src/lock.rs`:

```rust
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Held for the daemon's lifetime. The OS releases it when the process dies, so a crash never
/// leaves a stale lock behind (the pid file's contents may be stale, the lock never is).
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("vett daemon is already running (pid {pid})")]
    AlreadyRunning { pid: String },
    #[error("cannot lock {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
}

impl InstanceLock {
    pub fn acquire(path: &Path) -> Result<Self, LockError> {
        let io_err = |source| LockError::Io { path: path.to_path_buf(), source };
        let mut file =
            OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path).map_err(io_err)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let pid = std::fs::read_to_string(path).unwrap_or_default().trim().to_string();
                return Err(LockError::AlreadyRunning { pid: if pid.is_empty() { "unknown".into() } else { pid } });
            }
            Err(TryLockError::Error(e)) => return Err(io_err(e)),
        }
        file.set_len(0).map_err(io_err)?;
        write!(file, "{}", std::process::id()).map_err(io_err)?;
        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_reports_the_holder_pid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trd.pid");
        let held = InstanceLock::acquire(&path).unwrap();
        match InstanceLock::acquire(&path).unwrap_err() {
            LockError::AlreadyRunning { pid } => assert_eq!(pid, std::process::id().to_string()),
            other => panic!("unexpected {other:?}"),
        }
        drop(held);
        InstanceLock::acquire(&path).unwrap();
    }

    #[test]
    fn stale_pid_file_without_lock_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trd.pid");
        std::fs::write(&path, "999999").unwrap();
        InstanceLock::acquire(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), std::process::id().to_string());
    }
}
```

`src/bus.rs`:

```rust
use tokio::sync::broadcast;
use vett_core::event::Event;
use vett_core::ports::Publisher;

/// Fans persisted events out to live subscribers (SSE clients). Slow subscribers may lag;
/// they recover through the event log using `Last-Event-ID`.
pub struct BroadcastPublisher(pub broadcast::Sender<Event>);

impl Publisher for BroadcastPublisher {
    fn publish(&self, event: &Event) {
        // An error only means nobody is subscribed right now.
        let _ = self.0.send(event.clone());
    }
}
```

`src/state.rs`:

```rust
use std::future::Future;
use std::ops::Deref;
use std::sync::{Arc, RwLock};

use tokio::sync::{broadcast, watch};
use vett_core::Timestamp;
use vett_core::event::Event;
use vett_core::ports::{Clock, Forge, IdGen, Store, Vcs};
use vett_core::services::events::EventLog;
use vett_core::services::forge_query::ForgeQueryService;
use vett_core::services::projects::ProjectService;
use vett_core::services::worktrees::WorktreeService;
use vett_paths::Paths;

use crate::bus::BroadcastPublisher;
use crate::config::Config;

pub struct Ports {
    pub store: Arc<dyn Store>,
    pub forge: Arc<dyn Forge>,
    pub vcs: Arc<dyn Vcs>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
}

pub struct Inner {
    pub projects: ProjectService,
    pub forge_query: ForgeQueryService,
    pub worktrees: WorktreeService,
    pub events: Arc<EventLog>,
    pub bus: broadcast::Sender<Event>,
    pub forge: Arc<dyn Forge>,
    pub clock: Arc<dyn Clock>,
    pub config: RwLock<Config>,
    pub paths: Paths,
    pub started_at: Timestamp,
    pub shutdown: watch::Sender<bool>,
}

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    pub fn new(ports: Ports, paths: Paths, config: Config) -> Self {
        let (bus, _) = broadcast::channel(1024);
        let publisher = Arc::new(BroadcastPublisher(bus.clone()));
        let events = Arc::new(EventLog::new(ports.store.clone(), ports.clock.clone(), publisher));
        let projects = ProjectService::new(
            ports.store.clone(),
            ports.vcs.clone(),
            ports.clock.clone(),
            ports.ids.clone(),
            events.clone(),
        );
        let forge_query = ForgeQueryService::new(ports.store.clone(), ports.forge.clone());
        let worktrees = WorktreeService::new(ports.store.clone(), ports.vcs.clone(), paths.managed_worktrees());
        let (shutdown, _) = watch::channel(false);
        Self(Arc::new(Inner {
            projects,
            forge_query,
            worktrees,
            events,
            bus,
            forge: ports.forge,
            started_at: ports.clock.now(),
            clock: ports.clock,
            config: RwLock::new(config),
            paths,
            shutdown,
        }))
    }

    pub fn request_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    /// Resolves once shutdown has been requested (immediately if it already was).
    pub fn shutdown_requested(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut rx = self.shutdown.subscribe();
        async move {
            let _ = rx.wait_for(|stopping| *stopping).await;
        }
    }
}
```

`src/error.rs`:

```rust
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use vett_api::{ErrorBody, ErrorCode, ErrorEnvelope};
use vett_core::error::{CoreError, PortError, PortErrorKind};

#[derive(Debug)]
pub struct ApiError(pub ErrorBody);

impl ApiError {
    pub fn usage(message: impl Into<String>) -> Self {
        Self(ErrorBody::new(ErrorCode::Usage, message))
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self(ErrorBody::new(ErrorCode::Invalid, message))
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self(ErrorBody::internal(message))
    }
}

pub fn port_code(kind: PortErrorKind) -> ErrorCode {
    match kind {
        PortErrorKind::NotFound => ErrorCode::NotFound,
        PortErrorKind::Missing => ErrorCode::DependencyMissing,
        PortErrorKind::Unavailable => ErrorCode::Unavailable,
        PortErrorKind::Auth => ErrorCode::Auth,
        PortErrorKind::Conflict => ErrorCode::Conflict,
        PortErrorKind::Invalid => ErrorCode::Invalid,
        PortErrorKind::RateLimited => ErrorCode::RateLimited,
        PortErrorKind::Internal => ErrorCode::Internal,
    }
}

pub fn port_body(e: PortError) -> ErrorBody {
    ErrorBody { code: port_code(e.kind), message: e.message, hint: e.hint }
}

impl From<CoreError> for ApiError {
    fn from(e: CoreError) -> Self {
        Self(match e {
            CoreError::Port(p) => port_body(p),
            CoreError::NotFound { what } => ErrorBody::new(ErrorCode::NotFound, format!("{what} not found")),
            CoreError::Invalid { message, hint } => ErrorBody { code: ErrorCode::Invalid, message, hint },
        })
    }
}

impl From<PortError> for ApiError {
    fn from(e: PortError) -> Self {
        Self(port_body(e))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(ErrorEnvelope { error: self.0 })).into_response()
    }
}
```

`src/convert.rs`:

```rust
use vett_api::{EventDto, IssueDto, ItemStateDto, ListDto, ProjectDto, PullRequestDto, WarningDto, WorktreeDto};
use vett_core::event::Event;
use vett_core::forge::{Issue, ItemState, PullRequest};
use vett_core::project::Project;
use vett_core::services::forge_query::{Listing, RepoWarning};
use vett_core::services::worktrees::WorktreeView;

use crate::error::port_code;

pub fn project(p: &Project) -> ProjectDto {
    ProjectDto {
        id: p.id.to_string(),
        name: p.name.clone(),
        root: p.root.display().to_string(),
        repo: p.repo.to_string(),
        default_branch: p.default_branch.clone(),
        registered_at: p.registered_at.to_string(),
    }
}

fn state(s: ItemState) -> ItemStateDto {
    match s {
        ItemState::Open => ItemStateDto::Open,
        ItemState::Closed => ItemStateDto::Closed,
        ItemState::Merged => ItemStateDto::Merged,
    }
}

pub fn pr(p: PullRequest) -> PullRequestDto {
    PullRequestDto {
        repo: p.repo.to_string(),
        number: p.number,
        title: p.title,
        author: p.author,
        state: state(p.state),
        draft: p.is_draft,
        url: p.url,
        head_ref: p.head_ref,
        updated_at: p.updated_at.to_string(),
    }
}

pub fn issue(i: Issue) -> IssueDto {
    IssueDto {
        repo: i.repo.to_string(),
        number: i.number,
        title: i.title,
        author: i.author,
        assignees: i.assignees,
        state: state(i.state),
        labels: i.labels,
        url: i.url,
        updated_at: i.updated_at.to_string(),
    }
}

pub fn worktree(v: WorktreeView) -> WorktreeDto {
    WorktreeDto {
        project: v.project,
        path: v.entry.path.display().to_string(),
        branch: v.entry.branch,
        head: v.entry.head,
        detached: v.entry.detached,
        managed: v.managed,
    }
}

fn warning(w: RepoWarning) -> WarningDto {
    WarningDto { repo: w.repo.to_string(), code: port_code(w.error.kind), message: w.error.message, hint: w.error.hint }
}

pub fn listing<T, U>(l: Listing<T>, f: impl Fn(T) -> U) -> ListDto<U> {
    ListDto { items: l.items.into_iter().map(f).collect(), warnings: l.warnings.into_iter().map(warning).collect() }
}

pub fn event(e: &Event) -> EventDto {
    EventDto {
        seq: e.seq,
        at: e.at.to_string(),
        kind: e.kind.as_str().to_string(),
        project: e.project.map(|p| p.to_string()),
        payload: e.payload.clone(),
    }
}
```

`src/routes/mod.rs`:

```rust
mod forge;
mod projects;
mod setup;
mod system;
mod worktrees;

use std::path::Path;

use axum::Router;
use axum::routing::{delete, get, post};
use vett_api::{ScopeParam, routes};
use vett_core::services::forge_query::Scope;

use crate::error::ApiError;
use crate::state::AppState;

pub fn app(state: AppState) -> Router {
    Router::new()
        .route(routes::HEALTH, get(system::health))
        .route(routes::STATUS, get(system::status))
        .route(routes::SHUTDOWN, post(system::shutdown))
        .route(routes::PROJECTS, get(projects::list).post(projects::register))
        .route(routes::PROJECT, delete(projects::remove))
        .route(routes::FORGE_PRS, get(forge::prs))
        .route(routes::FORGE_ISSUES, get(forge::issues))
        .route(routes::WORKTREES, get(worktrees::list))
        .route(routes::IDENTITY, post(setup::identity))
        .with_state(state)
}

/// `scope=current` needs `cwd`; it registers the project on first use.
/// `scope=all` with a `cwd` inside an unregistered repo registers it too, best effort,
/// so the very first `vett list prs` inside a repo shows that repo.
pub(crate) async fn resolve_scope(s: &AppState, scope: ScopeParam, cwd: Option<&str>) -> Result<Scope, ApiError> {
    match scope {
        ScopeParam::Current => {
            let cwd = cwd.ok_or_else(|| ApiError::usage("`cwd` is required when scope=current"))?;
            Ok(Scope::Project(s.projects.resolve_current(Path::new(cwd)).await?))
        }
        ScopeParam::All => {
            if let Some(cwd) = cwd {
                if let Err(e) = s.projects.resolve_current(Path::new(cwd)).await {
                    tracing::debug!(%e, cwd, "cwd is not a registrable project");
                }
            }
            Ok(Scope::All)
        }
    }
}
```

`src/routes/system.rs`:

```rust
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use vett_api::{HealthDto, StatusDto, VERSION};

use crate::error::ApiError;
use crate::state::AppState;

pub async fn health() -> Json<HealthDto> {
    Json(HealthDto { ok: true, version: VERSION.to_string(), pid: std::process::id() })
}

pub async fn status(State(s): State<AppState>) -> Result<Json<StatusDto>, ApiError> {
    let uptime = s.clock.now().duration_since(s.started_at).as_secs();
    Ok(Json(StatusDto {
        version: VERSION.to_string(),
        pid: std::process::id(),
        started_at: s.started_at.to_string(),
        uptime_secs: u64::try_from(uptime).unwrap_or(0),
        projects: s.projects.list().await?.len(),
        socket: s.paths.socket().display().to_string(),
    }))
}

pub async fn shutdown(State(s): State<AppState>) -> StatusCode {
    s.request_shutdown();
    StatusCode::ACCEPTED
}
```

`src/routes/projects.rs`:

```rust
use std::path::Path;

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use vett_api::{ProjectDto, RegisterProjectReq};

use crate::convert;
use crate::error::ApiError;
use crate::state::AppState;

pub async fn list(State(s): State<AppState>) -> Result<Json<Vec<ProjectDto>>, ApiError> {
    Ok(Json(s.projects.list().await?.iter().map(convert::project).collect()))
}

pub async fn register(
    State(s): State<AppState>,
    Json(req): Json<RegisterProjectReq>,
) -> Result<Json<ProjectDto>, ApiError> {
    let path = Path::new(&req.path);
    if !path.is_absolute() {
        return Err(ApiError::invalid(format!("path must be absolute, got `{}`", req.path)));
    }
    Ok(Json(convert::project(&s.projects.register(path).await?)))
}

pub async fn remove(State(s): State<AppState>, UrlPath(selector): UrlPath<String>) -> Result<Json<ProjectDto>, ApiError> {
    Ok(Json(convert::project(&s.projects.remove(&selector).await?)))
}
```

`src/routes/forge.rs`:

```rust
use axum::Json;
use axum::extract::{Query, State};
use vett_api::{IssueDto, ListDto, ListParams, PullRequestDto, StateParam};
use vett_core::forge::{ListQuery, StateFilter};

use super::resolve_scope;
use crate::convert;
use crate::error::ApiError;
use crate::state::AppState;

fn query(p: &ListParams) -> ListQuery {
    ListQuery {
        state: match p.state {
            StateParam::Open => StateFilter::Open,
            StateParam::Closed => StateFilter::Closed,
        },
        mine: p.mine,
        limit: p.limit.clamp(1, 500),
    }
}

pub async fn prs(State(s): State<AppState>, Query(p): Query<ListParams>) -> Result<Json<ListDto<PullRequestDto>>, ApiError> {
    let scope = resolve_scope(&s, p.scope, p.cwd.as_deref()).await?;
    let listing = s.forge_query.list_prs(scope, query(&p)).await?;
    Ok(Json(convert::listing(listing, convert::pr)))
}

pub async fn issues(State(s): State<AppState>, Query(p): Query<ListParams>) -> Result<Json<ListDto<IssueDto>>, ApiError> {
    let scope = resolve_scope(&s, p.scope, p.cwd.as_deref()).await?;
    let listing = s.forge_query.list_issues(scope, query(&p)).await?;
    Ok(Json(convert::listing(listing, convert::issue)))
}
```

`src/routes/worktrees.rs`:

```rust
use axum::Json;
use axum::extract::{Query, State};
use vett_api::{ListDto, ScopeParams, WorktreeDto};

use super::resolve_scope;
use crate::convert;
use crate::error::ApiError;
use crate::state::AppState;

pub async fn list(State(s): State<AppState>, Query(p): Query<ScopeParams>) -> Result<Json<ListDto<WorktreeDto>>, ApiError> {
    let scope = resolve_scope(&s, p.scope, p.cwd.as_deref()).await?;
    Ok(Json(convert::listing(s.worktrees.list(scope).await?, convert::worktree)))
}
```

`src/routes/setup.rs`:

```rust
use axum::Json;
use axum::extract::State;
use vett_api::IdentityDto;

use crate::error::ApiError;
use crate::state::AppState;

/// Asks GitHub who the user is and records it in the config file.
pub async fn identity(State(s): State<AppState>) -> Result<Json<IdentityDto>, ApiError> {
    let login = s.forge.current_user().await?;
    let mut config = s.config.read().map_err(|_| ApiError::internal("config lock poisoned"))?.clone();
    config.user.login = Some(login.clone());
    config.save(&s.paths.config_file()).map_err(|e| ApiError::internal(format!("{e:#}")))?;
    *s.config.write().map_err(|_| ApiError::internal("config lock poisoned"))? = config;
    Ok(Json(IdentityDto { login }))
}
```

Add `tempfile.workspace = true` to `[dev-dependencies]` (already listed) for the unit tests in `config.rs` and `lock.rs`.

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-daemon`
Expected: 9 API tests and 4 unit tests pass.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/vett-daemon
git commit -m "feat(daemon): state, config, instance lock and REST routes"
```

---

### Task 10: Daemon event stream, peer-checked socket listener and `run()`

**Files:**
- Create: `crates/vett-daemon/src/routes/events.rs`, `crates/vett-daemon/src/listener.rs`, `crates/vett-daemon/src/run.rs`
- Modify: `crates/vett-daemon/src/routes/mod.rs` (add the `EVENTS` route), `crates/vett-daemon/src/lib.rs` (export `run`, `RunOptions`, `LockError`)
- Test: append to `crates/vett-daemon/tests/api.rs`

**Interfaces:**
- Consumes: the Task 9 state and router.
- Produces:
  - `GET /v1/events[?after=N]`, also honouring `Last-Event-ID`. It replays stored events with `seq > N`, then streams live ones. Each SSE frame has `id: <seq>`, `event: <kind>`, and `data: <EventDto JSON>`. The stream ends when shutdown is requested.
  - `vett_daemon::run(opts: RunOptions) -> anyhow::Result<()>`, with `pub struct RunOptions { pub paths: Paths }`
  - `vett_daemon::listener::PeerCheckedListener`, which implements `axum::serve::Listener` and accepts only connections from the daemon's own UID.

**`run()` sequence:**
1. Check the socket path length.
2. Create the runtime, data, config and log dirs. The runtime dir gets mode `0700`.
3. Acquire `InstanceLock`. Failure is returned as `LockError`, so the CLI can map it to exit 4.
4. Remove any leftover socket file. Holding the lock proves it is stale.
5. Bind the socket, then `chmod 0600` it.
6. Load the config, open the SQLite store, and build the real ports (`GhForge`, `GitVcs`, `SystemClock`, `UuidV7Ids`).
7. Emit `daemon.started`.
8. Serve with graceful shutdown on SIGTERM, SIGINT or `POST /v1/daemon/shutdown`.
9. Remove the socket file.

- [ ] **Step 1: Write the failing tests**

Append to `crates/vett-daemon/tests/api.rs`:

```rust
use std::time::Duration;

use vett_core::event::{EventKind, NewEvent};

async fn read_until(body: &mut Body, needle: &str) -> String {
    let mut seen = String::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !seen.contains(needle) {
            let frame = body.frame().await.expect("stream ended early").unwrap();
            if let Ok(data) = frame.into_data() {
                seen.push_str(&String::from_utf8_lossy(&data));
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {needle:?}; got {seen:?}"));
    seen
}

fn sse_request(last_event_id: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().uri("/v1/events");
    if let Some(id) = last_event_id {
        b = b.header("last-event-id", id);
    }
    b.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn sse_replays_after_last_event_id_then_streams_live() {
    let h = harness();
    for n in 1..=2 {
        h.state
            .events
            .emit(NewEvent { kind: EventKind::DaemonStarted, project: None, payload: json!({ "n": n }) })
            .await
            .unwrap();
    }
    let resp = h.app.clone().oneshot(sse_request(Some("1"))).await.unwrap();
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    let mut body = resp.into_body();

    let replay = read_until(&mut body, "id: 2").await;
    assert!(!replay.contains("id: 1\n"), "event 1 must not be replayed: {replay}");
    assert!(replay.contains("event: daemon.started"));

    h.register("/src/widget", "acme/widget").await;
    let live = read_until(&mut body, "id: 3").await;
    assert!(live.contains("event: project.registered"));
    assert!(live.contains("\"kind\":\"project.registered\""));
}

#[tokio::test]
async fn sse_stream_ends_on_shutdown() {
    let h = harness();
    let mut body = h.app.clone().oneshot(sse_request(None)).await.unwrap().into_body();
    h.state.request_shutdown();
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match body.frame().await {
                None => break,
                Some(Ok(_)) => {}
                Some(Err(e)) => panic!("stream error: {e}"),
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "SSE stream did not end after shutdown");
}

#[tokio::test]
async fn run_serves_on_a_private_socket_and_refuses_a_second_instance() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::Builder::new().prefix("vett").tempdir_in("/tmp").unwrap();
    let paths = Paths::from_home(home.path());
    std::fs::create_dir_all(&paths.runtime_dir).unwrap();
    std::fs::write(paths.socket(), "stale").unwrap();

    let first = tokio::spawn(vett_daemon::run(vett_daemon::RunOptions { paths: paths.clone() }));
    let socket = paths.socket();
    tokio::time::timeout(Duration::from_secs(5), async {
        while tokio::net::UnixStream::connect(&socket).await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("daemon did not start");

    let mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let run_mode = std::fs::metadata(&paths.runtime_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(run_mode, 0o700);

    let second = vett_daemon::run(vett_daemon::RunOptions { paths: paths.clone() }).await.unwrap_err();
    assert!(second.downcast_ref::<vett_daemon::LockError>().is_some(), "{second:#}");

    // Ask the first instance to stop through its own API.
    let stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
    let (mut sender, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.unwrap();
    tokio::spawn(conn);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/daemon/shutdown")
        .header("host", "vett")
        .body(http_body_util::Empty::<bytes::Bytes>::new())
        .unwrap();
    assert_eq!(sender.send_request(req).await.unwrap().status(), StatusCode::ACCEPTED);

    tokio::time::timeout(Duration::from_secs(5), first).await.expect("daemon did not exit").unwrap().unwrap();
    assert!(!socket.exists(), "socket file should be removed on exit");
}
```

Add `hyper.workspace = true`, `hyper-util.workspace = true` and `bytes.workspace = true` to the daemon's `[dev-dependencies]`.

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-daemon --test api`
Expected: 404 for `/v1/events`, and compile errors for `run` / `RunOptions` / `LockError`.

- [ ] **Step 3: Implement the event route**

`src/routes/events.rs`:

```rust
use std::convert::Infallible;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use futures::Stream;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use vett_api::EventsParams;
use vett_core::event::Event;

use crate::convert;
use crate::error::ApiError;
use crate::state::AppState;

const REPLAY_LIMIT: u32 = 1000;

pub async fn stream(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<EventsParams>,
) -> Result<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>, ApiError> {
    let after = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .or(params.after)
        .unwrap_or(0);

    // Subscribe before reading the backlog so nothing falls between the two.
    let live = BroadcastStream::new(s.bus.subscribe());
    let backlog = s.events.since(after, REPLAY_LIMIT).await?;
    let replayed_up_to = backlog.last().map_or(after, |e| e.seq);

    let live = live.filter_map(move |item| item.ok().filter(|e: &Event| e.seq > replayed_up_to));
    let events = tokio_stream::iter(backlog).chain(live).map(|e| Ok(frame(&e)));
    let events = futures::StreamExt::take_until(events, s.shutdown_requested());
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

fn frame(e: &Event) -> SseEvent {
    SseEvent::default()
        .id(e.seq.to_string())
        .event(e.kind.as_str())
        .json_data(convert::event(e))
        .expect("EventDto serializes")
}
```

In `src/routes/mod.rs` add `mod events;` and `.route(routes::EVENTS, get(events::stream))`.

- [ ] **Step 4: Implement the listener**

`src/listener.rs`:

```rust
use std::io;
use std::time::Duration;

use tokio::net::unix::SocketAddr;
use tokio::net::{UnixListener, UnixStream};

/// Accepts only connections whose peer runs as the same user as the daemon.
pub struct PeerCheckedListener {
    inner: UnixListener,
    uid: u32,
}

impl PeerCheckedListener {
    pub fn new(inner: UnixListener) -> Self {
        Self { inner, uid: rustix::process::getuid().as_raw() }
    }
}

impl axum::serve::Listener for PeerCheckedListener {
    type Io = UnixStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.inner.accept().await {
                Ok((stream, addr)) => match stream.peer_cred() {
                    Ok(cred) if cred.uid() == self.uid => return (stream, addr),
                    Ok(cred) => tracing::warn!(uid = cred.uid(), "rejected connection from another user"),
                    Err(e) => tracing::warn!(%e, "peer credential check failed"),
                },
                Err(e) => {
                    tracing::warn!(%e, "accept failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}
```

If the compiler rejects `async fn` for the trait's `impl Future + Send` signature, write it as `fn accept(&mut self) -> impl Future<Output = (Self::Io, Self::Addr)> + Send { async move { … } }`.

- [ ] **Step 5: Implement `run()`**

`src/run.rs`:

```rust
use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use serde_json::json;
use tokio::net::UnixListener;
use tokio::signal::unix::{SignalKind, signal};
use vett_core::event::{EventKind, NewEvent};
use vett_forge_gh::GhForge;
use vett_paths::Paths;
use vett_store_sqlite::SqliteStore;
use vett_system::{SystemClock, UuidV7Ids};
use vett_vcs_git::GitVcs;

use crate::config::Config;
use crate::listener::PeerCheckedListener;
use crate::lock::InstanceLock;
use crate::state::{AppState, Ports};

pub struct RunOptions {
    pub paths: Paths,
}

fn private_dir(dir: &Path) -> anyhow::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    fs::set_permissions(dir, Permissions::from_mode(0o700)).with_context(|| format!("cannot chmod {}", dir.display()))
}

pub async fn run(opts: RunOptions) -> anyhow::Result<()> {
    let paths = opts.paths;
    paths.check_socket_len().map_err(|e| anyhow::anyhow!("{e}; {}", e.hint()))?;
    private_dir(&paths.runtime_dir)?;
    for dir in [&paths.data_dir, &paths.config_dir, &paths.log_dir()] {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }

    let _lock = InstanceLock::acquire(&paths.pid_file())?;

    let socket = paths.socket();
    if socket.exists() {
        fs::remove_file(&socket).with_context(|| format!("cannot remove stale socket {}", socket.display()))?;
    }
    let listener = UnixListener::bind(&socket).with_context(|| format!("cannot bind {}", socket.display()))?;
    fs::set_permissions(&socket, Permissions::from_mode(0o600))?;

    let config = Config::load(&paths.config_file())?;
    let ports = Ports {
        store: Arc::new(SqliteStore::open(&paths.db_file())?),
        forge: Arc::new(GhForge::new(config.tools.gh.clone())),
        vcs: Arc::new(GitVcs::new(config.tools.git.clone())),
        clock: Arc::new(SystemClock),
        ids: Arc::new(UuidV7Ids),
    };
    let state = AppState::new(ports, paths.clone(), config);
    state
        .events
        .emit(NewEvent {
            kind: EventKind::DaemonStarted,
            project: None,
            payload: json!({ "version": vett_api::VERSION, "pid": std::process::id() }),
        })
        .await?;
    tracing::info!(socket = %socket.display(), pid = std::process::id(), "vett daemon listening");

    let mut sigterm = signal(SignalKind::terminate())?;
    let requested = state.shutdown_requested();
    let shutdown_state = state.clone();
    let shutdown = async move {
        tokio::select! {
            _ = sigterm.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
            () = requested => {}
        }
        // Ends open SSE streams so graceful shutdown can finish.
        shutdown_state.request_shutdown();
        tracing::info!("vett daemon shutting down");
    };

    let served = axum::serve(PeerCheckedListener::new(listener), crate::app(state))
        .with_graceful_shutdown(shutdown)
        .await;
    let _ = fs::remove_file(&socket);
    served.context("server error")
}
```

`src/lib.rs` becomes:

```rust
//! The vett daemon: composition root, HTTP API, event bus.

pub mod bus;
pub mod config;
mod convert;
mod error;
pub mod listener;
pub mod lock;
mod routes;
mod run;
pub mod state;

pub use lock::LockError;
pub use routes::app;
pub use run::{RunOptions, run};
```

- [ ] **Step 6: Run the tests and confirm they pass**

Run: `justrust test -p vett-daemon`
Expected: all tests pass, including the 3 new ones.

- [ ] **Step 7: Commit**

```bash
git add crates/vett-daemon
git commit -m "feat(daemon): SSE events, peer-checked unix socket and run loop"
```

---

### Task 11: `vett-client` — typed client with daemon autostart

**Files:**
- Create: `crates/vett-client/{Cargo.toml,src/lib.rs,src/error.rs,src/sse.rs,tests/client.rs}`
- Modify: `Cargo.toml` (member and workspace dep `vett-client = { path = "crates/vett-client" }`)

**Interfaces:**
- Consumes: `vett-api`.
- Produces:

```rust
pub struct Client;
pub struct Autostart { pub program: PathBuf, pub log_file: PathBuf, pub wait: Duration }
impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Self;
    pub fn with_autostart(self, autostart: Autostart) -> Self;
    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError>;
    pub async fn get_query<Q: Serialize, T: DeserializeOwned>(&self, path: &str, query: &Q) -> Result<T, ClientError>;
    pub async fn post<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T, ClientError>;
    pub async fn post_empty<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError>;   // empty body; 202 with empty body → T from `null`
    pub async fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError>;
    pub async fn events(&self, after: Option<u64>) -> Result<EventStream, ClientError>;
}
pub type EventStream = Pin<Box<dyn Stream<Item = Result<EventDto, ClientError>> + Send>>;
pub enum ClientError { DaemonUnavailable { socket: PathBuf, reason: String }, Api(ErrorBody), Protocol(String) }
impl ClientError { pub fn body(&self) -> ErrorBody; }
impl From<ClientError> for ErrorBody;
```

**Autostart rules:**
- Autostart only happens when `connect` fails and an `Autostart` is configured.
- The client spawns `<program> daemon` in a new process group, with stdin set to null and stdout/stderr appended to `log_file` (creating its directory).
- It then polls `connect` every 50 ms until `wait` elapses. It does **not** give up when its own child exits early: that child may have lost the instance lock to a daemon started at the same moment by another `vett` process, and that other daemon will serve us (Review Focus 1).
- On timeout the error names the log file.

- [ ] **Step 1: Manifest**

```toml
[package]
name = "vett-client"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
vett-api.workspace = true
bytes.workspace = true
futures.workspace = true
http-body-util.workspace = true
hyper.workspace = true
hyper-util.workspace = true
serde.workspace = true
serde_json.workspace = true
serde_urlencoded.workspace = true
thiserror.workspace = true
tokio.workspace = true

[dev-dependencies]
axum.workspace = true
tempfile.workspace = true

[lints]
workspace = true
```

- [ ] **Step 2: Write the failing tests**

`crates/vett-client/tests/client.rs`:

```rust
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use futures::StreamExt;
use vett_api::{ErrorBody, ErrorCode, ErrorEnvelope, HealthDto};
use vett_client::{Autostart, Client, ClientError};

async fn serve(dir: &Path, app: Router) -> PathBuf {
    let socket = dir.join("t.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    socket
}

fn app() -> Router {
    Router::new()
        .route("/v1/health", get(|| async { Json(HealthDto { ok: true, version: "9.9.9".into(), pid: 1 }) }))
        .route(
            "/v1/broken",
            get(|| async {
                (
                    StatusCode::CONFLICT,
                    Json(ErrorEnvelope { error: ErrorBody::new(ErrorCode::Conflict, "nope").with_hint("try again") }),
                )
                    .into_response()
            }),
        )
        .route("/v1/plain", get(|| async { (StatusCode::BAD_REQUEST, "bad query").into_response() }))
        .route(
            "/v1/events",
            get(|| async {
                (
                    [("content-type", "text/event-stream")],
                    ": keep-alive\n\nid: 1\nevent: daemon.started\ndata: {\"seq\":1,\"at\":\"2026-11-26T00:00:00Z\",\"kind\":\"daemon.started\",\"project\":null,\"payload\":{}}\n\n",
                )
            }),
        )
}

#[tokio::test]
async fn decodes_success() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(serve(dir.path(), app()).await);
    let health: HealthDto = client.get("/v1/health").await.unwrap();
    assert_eq!(health.version, "9.9.9");
}

#[tokio::test]
async fn decodes_error_envelope() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(serve(dir.path(), app()).await);
    match client.get::<HealthDto>("/v1/broken").await.unwrap_err() {
        ClientError::Api(body) => {
            assert_eq!(body.code, ErrorCode::Conflict);
            assert_eq!(body.hint.as_deref(), Some("try again"));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn non_json_400_is_usage() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(serve(dir.path(), app()).await);
    let err = client.get::<HealthDto>("/v1/plain").await.unwrap_err();
    assert_eq!(err.body().code, ErrorCode::Usage);
    assert!(err.body().message.contains("bad query"));
}

#[tokio::test]
async fn no_daemon_is_daemon_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let err = Client::new(dir.path().join("missing.sock")).get::<HealthDto>("/v1/health").await.unwrap_err();
    assert!(matches!(err, ClientError::DaemonUnavailable { .. }));
    assert_eq!(err.body().code.exit_code(), 6);
}

#[tokio::test]
async fn autostart_that_never_binds_times_out_naming_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("logs/daemon.log");
    let client = Client::new(dir.path().join("missing.sock")).with_autostart(Autostart {
        program: PathBuf::from("true"),
        log_file: log.clone(),
        wait: Duration::from_millis(300),
    });
    let err = client.get::<HealthDto>("/v1/health").await.unwrap_err();
    assert!(err.to_string().contains(&log.display().to_string()), "{err}");
    assert!(log.parent().unwrap().is_dir());
}

#[tokio::test]
async fn parses_event_stream_and_skips_comments() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(serve(dir.path(), app()).await);
    let mut events = client.events(None).await.unwrap();
    let first = tokio::time::timeout(Duration::from_secs(2), events.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(first.seq, 1);
    assert_eq!(first.kind, "daemon.started");
    assert!(events.next().await.is_none());
}
```

- [ ] **Step 3: Run the tests and confirm they fail**

Run: `justrust test -p vett-client`
Expected: compile errors.

- [ ] **Step 4: Implement**

`src/error.rs`:

```rust
use std::path::PathBuf;

use vett_api::{ErrorBody, ErrorCode};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("cannot reach the vett daemon at {}: {reason}", socket.display())]
    DaemonUnavailable { socket: PathBuf, reason: String },
    #[error("{}", .0.message)]
    Api(ErrorBody),
    #[error("unexpected response from the daemon: {0}")]
    Protocol(String),
}

impl ClientError {
    pub fn body(&self) -> ErrorBody {
        match self {
            Self::DaemonUnavailable { .. } => ErrorBody::new(ErrorCode::DaemonUnavailable, self.to_string())
                .with_hint("start it with `vett daemon --detach`, or read the daemon log"),
            Self::Api(body) => body.clone(),
            Self::Protocol(message) => ErrorBody::internal(message.clone()),
        }
    }
}

impl From<ClientError> for ErrorBody {
    fn from(e: ClientError) -> Self {
        e.body()
    }
}
```

`src/sse.rs`:

```rust
use std::pin::Pin;

use bytes::Bytes;
use futures::{Stream, StreamExt};
use hyper::body::Frame;
use vett_api::EventDto;

use crate::ClientError;

pub type EventStream = Pin<Box<dyn Stream<Item = Result<EventDto, ClientError>> + Send>>;
type Frames = Pin<Box<dyn Stream<Item = Result<Frame<Bytes>, hyper::Error>> + Send>>;

pub(crate) fn events(frames: Frames) -> EventStream {
    Box::pin(futures::stream::unfold((frames, Vec::<u8>::new()), |(mut frames, mut buf)| async move {
        loop {
            if let Some(end) = buf.windows(2).position(|w| w == b"\n\n") {
                let block: Vec<u8> = buf.drain(..end + 2).collect();
                if let Some(item) = parse_block(&String::from_utf8_lossy(&block)) {
                    return Some((item, (frames, buf)));
                }
                continue;
            }
            match frames.next().await {
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        buf.extend_from_slice(&data);
                    }
                }
                Some(Err(e)) => return Some((Err(ClientError::Protocol(e.to_string())), (frames, buf))),
                None => return None,
            }
        }
    }))
}

/// Returns `None` for blocks without data (comments such as keep-alives).
fn parse_block(block: &str) -> Option<Result<EventDto, ClientError>> {
    let data: Vec<&str> =
        block.lines().filter_map(|l| l.strip_prefix("data:")).map(|l| l.strip_prefix(' ').unwrap_or(l)).collect();
    if data.is_empty() {
        return None;
    }
    Some(serde_json::from_str(&data.join("\n")).map_err(|e| ClientError::Protocol(format!("bad event: {e}"))))
}
```

`src/lib.rs`:

```rust
//! Typed client for the vett daemon's Unix-socket API.

mod error;
mod sse;

use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, BodyStream, Full};
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper::header::{CONTENT_TYPE, HOST};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::net::UnixStream;
use vett_api::{ErrorBody, ErrorCode, ErrorEnvelope, VERSION, routes};

pub use error::ClientError;
pub use sse::EventStream;

#[derive(Debug, Clone)]
pub struct Autostart {
    pub program: PathBuf,
    pub log_file: PathBuf,
    pub wait: Duration,
}

#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
    autostart: Option<Autostart>,
}

impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self { socket: socket.into(), autostart: None }
    }

    #[must_use]
    pub fn with_autostart(mut self, autostart: Autostart) -> Self {
        self.autostart = Some(autostart);
        self
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        decode(self.send(Method::GET, path, None).await?).await
    }

    pub async fn get_query<Q: Serialize, T: DeserializeOwned>(&self, path: &str, query: &Q) -> Result<T, ClientError> {
        let qs = serde_urlencoded::to_string(query).map_err(|e| ClientError::Protocol(e.to_string()))?;
        let full = if qs.is_empty() { path.to_string() } else { format!("{path}?{qs}") };
        self.get(&full).await
    }

    pub async fn post<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T, ClientError> {
        let bytes = serde_json::to_vec(body).map_err(|e| ClientError::Protocol(e.to_string()))?;
        decode(self.send(Method::POST, path, Some(bytes)).await?).await
    }

    pub async fn post_empty<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        decode(self.send(Method::POST, path, None).await?).await
    }

    pub async fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        decode(self.send(Method::DELETE, path, None).await?).await
    }

    pub async fn events(&self, after: Option<u64>) -> Result<EventStream, ClientError> {
        let path = match after {
            Some(seq) => format!("{}?after={seq}", routes::EVENTS),
            None => routes::EVENTS.to_string(),
        };
        let resp = self.send(Method::GET, &path, None).await?;
        if !resp.status().is_success() {
            return Err(error_from(resp).await);
        }
        Ok(sse::events(Box::pin(BodyStream::new(resp.into_body()))))
    }

    fn unavailable(&self, reason: impl ToString) -> ClientError {
        ClientError::DaemonUnavailable { socket: self.socket.clone(), reason: reason.to_string() }
    }

    async fn send(&self, method: Method, path: &str, body: Option<Vec<u8>>) -> Result<Response<Incoming>, ClientError> {
        let mut sender = self.connect().await?;
        let mut builder = Request::builder().method(method).uri(path).header(HOST, "vett").header("x-vett-version", VERSION);
        if body.is_some() {
            builder = builder.header(CONTENT_TYPE, "application/json");
        }
        let request = builder
            .body(Full::new(Bytes::from(body.unwrap_or_default())))
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        sender.send_request(request).await.map_err(|e| self.unavailable(e))
    }

    async fn connect(&self) -> Result<SendRequest<Full<Bytes>>, ClientError> {
        let stream = match UnixStream::connect(&self.socket).await {
            Ok(stream) => stream,
            Err(first) => match &self.autostart {
                Some(autostart) => self.start_daemon(autostart).await?,
                None => return Err(self.unavailable(first)),
            },
        };
        let (sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.map_err(|e| self.unavailable(e))?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(sender)
    }

    async fn start_daemon(&self, autostart: &Autostart) -> Result<UnixStream, ClientError> {
        if let Some(dir) = autostart.log_file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| self.unavailable(format!("cannot create {}: {e}", dir.display())))?;
        }
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&autostart.log_file)
            .map_err(|e| self.unavailable(format!("cannot open {}: {e}", autostart.log_file.display())))?;
        let log_err = log.try_clone().map_err(|e| self.unavailable(e))?;
        let mut child = std::process::Command::new(&autostart.program)
            .arg("daemon")
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(log_err)
            .process_group(0)
            .spawn()
            .map_err(|e| self.unavailable(format!("cannot start `{}`: {e}", autostart.program.display())))?;

        let deadline = Instant::now() + autostart.wait;
        loop {
            if let Ok(stream) = UnixStream::connect(&self.socket).await {
                return Ok(stream);
            }
            // Reap our child if it exited (e.g. it lost the lock to a concurrent start),
            // but keep waiting: the winning daemon may still be starting up.
            let _ = child.try_wait();
            if Instant::now() >= deadline {
                return Err(self.unavailable(format!(
                    "the daemon did not start within {:.1}s; see {}",
                    autostart.wait.as_secs_f32(),
                    autostart.log_file.display()
                )));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

async fn read_body(resp: Response<Incoming>) -> Result<(StatusCode, Bytes), ClientError> {
    let status = resp.status();
    let bytes = resp.into_body().collect().await.map_err(|e| ClientError::Protocol(e.to_string()))?.to_bytes();
    Ok((status, bytes))
}

async fn decode<T: DeserializeOwned>(resp: Response<Incoming>) -> Result<T, ClientError> {
    if !resp.status().is_success() {
        return Err(error_from(resp).await);
    }
    let (_, bytes) = read_body(resp).await?;
    let bytes = if bytes.is_empty() { Bytes::from_static(b"null") } else { bytes };
    serde_json::from_slice(&bytes).map_err(|e| ClientError::Protocol(format!("cannot decode response: {e}")))
}

async fn error_from(resp: Response<Incoming>) -> ClientError {
    match read_body(resp).await {
        Ok((status, bytes)) => match serde_json::from_slice::<ErrorEnvelope>(&bytes) {
            Ok(envelope) => ClientError::Api(envelope.error),
            Err(_) => {
                let code = if status.is_client_error() { ErrorCode::Usage } else { ErrorCode::Internal };
                ClientError::Api(ErrorBody::new(code, String::from_utf8_lossy(&bytes).trim().to_string()))
            }
        },
        Err(e) => e,
    }
}
```

The `serve` helper in the test does not remove its socket; `tempdir` cleanup does.

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-client`
Expected: 6 tests pass.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/vett-client
git commit -m "feat(client): typed unix-socket client with autostart and SSE"
```

---

### Task 12: `vett` CLI — daemon, status, project, list, events

**Files:**
- Create: `crates/vett-cli/Cargo.toml`
- Create: `crates/vett-cli/src/{main,cli,ctx,output}.rs`
- Create: `crates/vett-cli/src/commands/{mod,daemon,status,project,list,events}.rs`
- Modify: `Cargo.toml` (member `crates/vett-cli`)

**Interfaces:**
- Consumes: `vett_client::{Client, Autostart, ClientError}`, `vett-api` types and routes, `vett_paths::Paths`, `vett_daemon::{run, RunOptions, LockError}`.
- Produces: the `vett` binary with these commands:

```
trd [--json] daemon [--detach]        foreground daemon, or ensure one is running and return
trd [--json] daemon stop              stop it (exit 0 even if it was not running)
trd [--json] status
trd [--json] project add [PATH] | list | remove <NAME|ID>
trd [--json] list prs|issues|worktrees|my-prs|my-issues [--closed] [--current] [--limit N]
trd [--json] events [--after SEQ]     (hidden) JSON lines until the daemon stops
trd [--json] setup [--yes]            (Task 13)
```

**Behaviour:**
- Usage errors exit 2. With `--json`, they print the envelope `{"error":{"code":"usage",…}}` on stdout.
- `--closed` together with `worktrees` is a usage error.
- Warnings from partial listings go to stderr as `warning: <repo>: <message>` plus `  hint: …`. With `--json` they stay inside the document.
- Titles are truncated to 60 **characters**, never bytes, with `…`.
- `daemon stop` uses a client without autostart, then waits up to 5 s for the socket file to disappear.

- [ ] **Step 1: Manifest**

```toml
[package]
name = "vett-cli"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true
repository.workspace = true
description = "Orchestrate agentic development and review"

[[bin]]
name = "vett"
path = "src/main.rs"

[dependencies]
vett-api.workspace = true
vett-client.workspace = true
vett-daemon.workspace = true
vett-paths.workspace = true
clap.workspace = true
comfy-table.workspace = true
dialoguer.workspace = true
futures.workspace = true
serde.workspace = true
serde_json.workspace = true
tokio.workspace = true
tracing-subscriber.workspace = true
which.workspace = true

[dev-dependencies]
assert_cmd.workspace = true
serde_json.workspace = true
tempfile.workspace = true

[lints]
workspace = true
```

- [ ] **Step 2: Write the failing unit tests**

Put these at the bottom of `src/output.rs` (Step 4 writes the rest of the file):

```rust
#[cfg(test)]
mod tests {
    use super::{fmt_uptime, truncate};

    #[test]
    fn truncates_on_char_boundaries() {
        assert_eq!(truncate("short", 60), "short");
        let long = "🐛".repeat(70);
        let cut = truncate(&long, 60);
        assert_eq!(cut.chars().count(), 60);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn formats_uptime() {
        assert_eq!(fmt_uptime(42), "42s");
        assert_eq!(fmt_uptime(3 * 60 + 5), "3m");
        assert_eq!(fmt_uptime(2 * 3600 + 7 * 60), "2h 7m");
        assert_eq!(fmt_uptime(3 * 86400 + 3600), "3d 1h");
    }
}
```

And at the bottom of `src/cli.rs`:

```rust
#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};

    use super::{Cli, Command, ListWhat};

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_list_with_flags() {
        let cli = Cli::try_parse_from(["vett", "--json", "list", "my-prs", "--closed", "--current", "--limit", "5"]).unwrap();
        assert!(cli.json);
        let Command::List(args) = cli.command else { panic!("expected list") };
        assert!(matches!(args.what, ListWhat::MyPrs));
        assert!(args.closed && args.current);
        assert_eq!(args.limit, 5);
    }

    #[test]
    fn json_flag_is_global() {
        assert!(Cli::try_parse_from(["vett", "status", "--json"]).unwrap().json);
    }

    #[test]
    fn rejects_zero_limit() {
        assert!(Cli::try_parse_from(["vett", "list", "prs", "--limit", "0"]).is_err());
    }
}
```

- [ ] **Step 3: Run the tests and confirm they fail**

Run: `justrust test -p vett-cli --bins`
Expected: compile errors.

- [ ] **Step 4: Implement**

`src/cli.rs` (above the tests):

```rust
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(name = "vett", version, about = "Orchestrate agentic development and review")]
pub struct Cli {
    /// Print one machine-readable JSON document on stdout
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the background daemon, or control it
    Daemon(DaemonArgs),
    /// Show daemon status
    Status,
    /// Manage registered projects
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// List pull requests, issues or worktrees across projects
    List(ListArgs),
    /// First-run setup: check tools, record your GitHub login, register this repo
    Setup(SetupArgs),
    /// Stream daemon events as JSON lines
    #[command(hide = true)]
    Events {
        /// Only events after this sequence number
        #[arg(long)]
        after: Option<u64>,
    },
}

#[derive(Debug, Args)]
pub struct DaemonArgs {
    #[command(subcommand)]
    pub command: Option<DaemonCommand>,
    /// Make sure a daemon is running in the background, then return
    #[arg(long)]
    pub detach: bool,
}

#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    /// Stop the running daemon
    Stop,
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Register the repository containing PATH (default: current directory)
    Add { path: Option<PathBuf> },
    /// List registered projects
    List,
    /// Unregister a project by name or id
    Remove { project: String },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ListWhat {
    Prs,
    Issues,
    Worktrees,
    MyPrs,
    MyIssues,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    pub what: ListWhat,
    /// Closed and merged items instead of open ones
    #[arg(long)]
    pub closed: bool,
    /// Only the project containing the current directory
    #[arg(long)]
    pub current: bool,
    /// Maximum number of items
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=500))]
    pub limit: u32,
}

#[derive(Debug, Args)]
pub struct SetupArgs {
    /// Accept all defaults without prompting
    #[arg(long)]
    pub yes: bool,
}
```

`src/ctx.rs`:

```rust
use std::time::Duration;

use vett_api::{ErrorBody, ErrorCode};
use vett_client::{Autostart, Client};
use vett_paths::Paths;

pub struct Ctx {
    pub json: bool,
    pub paths: Paths,
    /// Starts the daemon on demand (unless VETT_NO_AUTOSTART=1).
    pub client: Client,
    /// Never starts the daemon; for `daemon stop`.
    pub plain_client: Client,
}

impl Ctx {
    pub fn new(json: bool) -> Result<Self, ErrorBody> {
        let paths = Paths::resolve().map_err(|e| ErrorBody::new(ErrorCode::Usage, e.to_string()).with_hint(e.hint()))?;
        let plain_client = Client::new(paths.socket());
        let mut client = plain_client.clone();
        if std::env::var_os("VETT_NO_AUTOSTART").is_none_or(|v| v != "1") {
            let program = std::env::current_exe()
                .map_err(|e| ErrorBody::internal(format!("cannot locate the vett binary: {e}")))?;
            client = client.with_autostart(Autostart { program, log_file: paths.daemon_log(), wait: Duration::from_secs(5) });
        }
        Ok(Self { json, paths, client, plain_client })
    }
}
```

`src/output.rs` (above the tests):

```rust
use comfy_table::{ContentArrangement, Table, presets};
use serde::Serialize;
use vett_api::{ErrorBody, ErrorEnvelope, IssueDto, ItemStateDto, ListDto, ProjectDto, PullRequestDto, WarningDto, WorktreeDto};

pub fn print_json<T: Serialize + ?Sized>(value: &T) {
    println!("{}", serde_json::to_string_pretty(value).expect("output serializes"));
}

pub fn print_error(body: &ErrorBody, json: bool) {
    if json {
        print_json(&ErrorEnvelope { error: body.clone() });
    } else {
        eprintln!("error: {}", body.message);
        if let Some(hint) = &body.hint {
            eprintln!("  hint: {hint}");
        }
    }
}

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn fmt_uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{secs}s"),
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

fn table(header: &[&str]) -> Table {
    let mut t = Table::new();
    t.load_preset(presets::NOTHING).set_content_arrangement(ContentArrangement::Dynamic).set_header(header.to_vec());
    t
}

fn warnings(warnings: &[WarningDto]) {
    for w in warnings {
        eprintln!("warning: {}: {}", w.repo, w.message);
        if let Some(hint) = &w.hint {
            eprintln!("  hint: {hint}");
        }
    }
}

fn state(s: ItemStateDto, draft: bool) -> &'static str {
    match (s, draft) {
        (ItemStateDto::Open, true) => "draft",
        (ItemStateDto::Open, false) => "open",
        (ItemStateDto::Closed, _) => "closed",
        (ItemStateDto::Merged, _) => "merged",
    }
}

fn day(rfc3339: &str) -> &str {
    rfc3339.get(..10).unwrap_or(rfc3339)
}

pub fn prs(json: bool, list: &ListDto<PullRequestDto>) {
    if json {
        return print_json(list);
    }
    warnings(&list.warnings);
    if list.items.is_empty() {
        return println!("No pull requests.");
    }
    let mut t = table(&["REPO", "#", "TITLE", "AUTHOR", "STATE", "UPDATED"]);
    for p in &list.items {
        t.add_row(vec![
            p.repo.clone(),
            p.number.to_string(),
            truncate(&p.title, 60),
            p.author.clone(),
            state(p.state, p.draft).to_string(),
            day(&p.updated_at).to_string(),
        ]);
    }
    println!("{t}");
}

pub fn issues(json: bool, list: &ListDto<IssueDto>) {
    if json {
        return print_json(list);
    }
    warnings(&list.warnings);
    if list.items.is_empty() {
        return println!("No issues.");
    }
    let mut t = table(&["REPO", "#", "TITLE", "ASSIGNEES", "STATE", "UPDATED"]);
    for i in &list.items {
        t.add_row(vec![
            i.repo.clone(),
            i.number.to_string(),
            truncate(&i.title, 60),
            if i.assignees.is_empty() { "-".to_string() } else { i.assignees.join(",") },
            state(i.state, false).to_string(),
            day(&i.updated_at).to_string(),
        ]);
    }
    println!("{t}");
}

pub fn worktrees(json: bool, list: &ListDto<WorktreeDto>) {
    if json {
        return print_json(list);
    }
    warnings(&list.warnings);
    if list.items.is_empty() {
        return println!("No worktrees.");
    }
    let mut t = table(&["PROJECT", "BRANCH", "HEAD", "TRD", "PATH"]);
    for w in &list.items {
        t.add_row(vec![
            w.project.clone(),
            w.branch.clone().unwrap_or_else(|| "(detached)".to_string()),
            w.head.chars().take(8).collect(),
            if w.managed { "yes" } else { "-" }.to_string(),
            w.path.clone(),
        ]);
    }
    println!("{t}");
}

pub fn projects(json: bool, projects: &[ProjectDto]) {
    if json {
        return print_json(projects);
    }
    if projects.is_empty() {
        return println!("No projects registered. Run `vett project add` inside a repository.");
    }
    let mut t = table(&["NAME", "REPO", "BRANCH", "ROOT"]);
    for p in projects {
        t.add_row(vec![p.name.clone(), p.repo.clone(), p.default_branch.clone(), p.root.clone()]);
    }
    println!("{t}");
}
```

`src/commands/mod.rs`:

```rust
mod daemon;
mod events;
mod list;
mod project;
pub mod setup;
mod status;

use vett_api::ErrorBody;

use crate::cli::{Cli, Command};
use crate::ctx::Ctx;

pub type CmdResult = Result<(), ErrorBody>;

pub async fn dispatch(cli: Cli) -> CmdResult {
    let ctx = Ctx::new(cli.json)?;
    match cli.command {
        Command::Daemon(args) => daemon::run(&ctx, args).await,
        Command::Status => status::run(&ctx).await,
        Command::Project { command } => project::run(&ctx, command).await,
        Command::List(args) => list::run(&ctx, args).await,
        Command::Setup(args) => setup::run(&ctx, args).await,
        Command::Events { after } => events::run(&ctx, after).await,
    }
}

pub fn cwd() -> Result<std::path::PathBuf, ErrorBody> {
    std::env::current_dir().map_err(|e| ErrorBody::internal(format!("cannot read the current directory: {e}")))
}
```

`src/commands/daemon.rs`:

```rust
use std::time::{Duration, Instant};

use vett_api::{ErrorBody, ErrorCode, HealthDto, StopDto, routes};
use vett_client::ClientError;
use vett_daemon::{LockError, RunOptions};

use super::CmdResult;
use crate::cli::{DaemonArgs, DaemonCommand};
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, args: DaemonArgs) -> CmdResult {
    match (args.command, args.detach) {
        (Some(DaemonCommand::Stop), _) => stop(ctx).await,
        (None, true) => {
            let health: HealthDto = ctx.client.get(routes::HEALTH).await?;
            if ctx.json {
                output::print_json(&health);
            } else {
                println!("vett daemon running (pid {})", health.pid);
            }
            Ok(())
        }
        (None, false) => foreground(ctx).await,
    }
}

async fn foreground(ctx: &Ctx) -> CmdResult {
    let filter = tracing_subscriber::EnvFilter::try_from_env("VETT_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).try_init();
    vett_daemon::run(RunOptions { paths: ctx.paths.clone() }).await.map_err(|e| match e.downcast_ref::<LockError>() {
        Some(LockError::AlreadyRunning { .. }) => {
            ErrorBody::new(ErrorCode::Conflict, e.to_string()).with_hint("stop it with `vett daemon stop`")
        }
        _ => ErrorBody::internal(format!("{e:#}")),
    })
}

async fn stop(ctx: &Ctx) -> CmdResult {
    let stopped = match ctx.plain_client.post_empty::<serde_json::Value>(routes::SHUTDOWN).await {
        Ok(_) => true,
        Err(ClientError::DaemonUnavailable { .. }) => false,
        Err(e) => return Err(e.into()),
    };
    if stopped {
        let socket = ctx.paths.socket();
        let deadline = Instant::now() + Duration::from_secs(5);
        while socket.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    if ctx.json {
        output::print_json(&StopDto { stopped });
    } else if stopped {
        println!("vett daemon stopped");
    } else {
        println!("vett daemon was not running");
    }
    Ok(())
}
```

`src/commands/status.rs`:

```rust
use vett_api::{StatusDto, routes};

use super::CmdResult;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx) -> CmdResult {
    let status: StatusDto = ctx.client.get(routes::STATUS).await?;
    if ctx.json {
        output::print_json(&status);
    } else {
        println!("daemon    running (pid {}, up {})", status.pid, output::fmt_uptime(status.uptime_secs));
        println!("version   {}", status.version);
        println!("projects  {}", status.projects);
        println!("socket    {}", status.socket);
    }
    Ok(())
}
```

`src/commands/project.rs`:

```rust
use vett_api::{ProjectDto, RegisterProjectReq, routes};

use super::{CmdResult, cwd};
use crate::cli::ProjectCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: ProjectCommand) -> CmdResult {
    match command {
        ProjectCommand::Add { path } => {
            let base = cwd()?;
            let path = std::path::absolute(base.join(path.unwrap_or_default()))
                .map_err(|e| vett_api::ErrorBody::internal(e.to_string()))?;
            let project: ProjectDto = ctx
                .client
                .post(routes::PROJECTS, &RegisterProjectReq { path: path.display().to_string() })
                .await?;
            if ctx.json {
                output::print_json(&project);
            } else {
                println!("Registered {} ({}) at {}", project.name, project.repo, project.root);
            }
        }
        ProjectCommand::List => {
            let projects: Vec<ProjectDto> = ctx.client.get(routes::PROJECTS).await?;
            output::projects(ctx.json, &projects);
        }
        ProjectCommand::Remove { project } => {
            let removed: ProjectDto = ctx.client.delete(&routes::project(&project)).await?;
            if ctx.json {
                output::print_json(&removed);
            } else {
                println!("Removed {} ({})", removed.name, removed.repo);
            }
        }
    }
    Ok(())
}
```

`src/commands/list.rs`:

```rust
use vett_api::{ErrorBody, ErrorCode, IssueDto, ListDto, ListParams, PullRequestDto, ScopeParam, ScopeParams, StateParam, WorktreeDto, routes};

use super::{CmdResult, cwd};
use crate::cli::{ListArgs, ListWhat};
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, args: ListArgs) -> CmdResult {
    let scope = if args.current { ScopeParam::Current } else { ScopeParam::All };
    let cwd = Some(cwd()?.display().to_string());
    let params = |mine| ListParams {
        scope,
        cwd: cwd.clone(),
        state: if args.closed { StateParam::Closed } else { StateParam::Open },
        mine,
        limit: args.limit,
    };
    match args.what {
        ListWhat::Worktrees => {
            if args.closed {
                return Err(ErrorBody::new(ErrorCode::Usage, "--closed does not apply to worktrees"));
            }
            let list: ListDto<WorktreeDto> =
                ctx.client.get_query(routes::WORKTREES, &ScopeParams { scope, cwd: cwd.clone() }).await?;
            output::worktrees(ctx.json, &list);
        }
        ListWhat::Prs | ListWhat::MyPrs => {
            let list: ListDto<PullRequestDto> =
                ctx.client.get_query(routes::FORGE_PRS, &params(matches!(args.what, ListWhat::MyPrs))).await?;
            output::prs(ctx.json, &list);
        }
        ListWhat::Issues | ListWhat::MyIssues => {
            let list: ListDto<IssueDto> =
                ctx.client.get_query(routes::FORGE_ISSUES, &params(matches!(args.what, ListWhat::MyIssues))).await?;
            output::issues(ctx.json, &list);
        }
    }
    Ok(())
}
```

`src/commands/events.rs`:

```rust
use futures::StreamExt;

use super::CmdResult;
use crate::ctx::Ctx;

/// Always JSON lines, one event per line, until the daemon closes the stream.
pub async fn run(ctx: &Ctx, after: Option<u64>) -> CmdResult {
    let mut events = ctx.client.events(after).await?;
    while let Some(event) = events.next().await {
        println!("{}", serde_json::to_string(&event?).expect("event serializes"));
    }
    Ok(())
}
```

`src/commands/setup.rs`, a placeholder that compiles so the binary builds. Task 13 replaces it with the real command:

```rust
use vett_api::{ErrorBody, ErrorCode};

use super::CmdResult;
use crate::cli::SetupArgs;
use crate::ctx::Ctx;

pub async fn run(_ctx: &Ctx, _args: SetupArgs) -> CmdResult {
    Err(ErrorBody::new(ErrorCode::Internal, "setup is implemented in the next task"))
}
```

`src/main.rs`:

```rust
mod cli;
mod commands;
mod ctx;
mod output;

use std::process::ExitCode;

use clap::Parser;
use clap::error::ErrorKind;
use vett_api::{ErrorBody, ErrorCode};

fn main() -> ExitCode {
    let json_requested = std::env::args().any(|a| a == "--json");
    let cli = match cli::Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            let informational = matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion);
            if informational || !json_requested {
                e.exit();
            }
            let message = e.to_string().lines().next().unwrap_or("invalid usage").trim_start_matches("error: ").to_string();
            output::print_error(&ErrorBody::new(ErrorCode::Usage, message).with_hint("run `vett --help`"), true);
            return ExitCode::from(ErrorCode::Usage.exit_code());
        }
    };
    let json = cli.json;
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            output::print_error(&ErrorBody::internal(format!("cannot start the async runtime: {e}")), json);
            return ExitCode::from(1);
        }
    };
    match runtime.block_on(commands::dispatch(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(body) => {
            output::print_error(&body, json);
            ExitCode::from(body.code.exit_code())
        }
    }
}
```

- [ ] **Step 5: Run the tests and a smoke check**

Run: `justrust test -p vett-cli --bins`
Expected: 6 unit tests pass.

Run: `justrust run -p vett-cli -- --json list frobs; echo "exit=$?"`
Expected: a `{"error":{"code":"usage",…}}` document and `exit=2`.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/vett-cli
git commit -m "feat(cli): vett binary with daemon, status, project, list and events"
```

---

### Task 13: `vett setup` (dependencies, identity, project)

**Files:**
- Replace: `crates/vett-cli/src/commands/setup.rs`

**Behaviour:**
1. **Dependencies.** Look each tool up on `PATH` with `which`: `git` (required), `gh` (required), `claude` (optional), `mise` (optional). Print a ✓/✗ line per tool with an install URL for missing ones.
2. If a required tool is missing, stop with exit 5 (`dependency_missing`), naming the tools and URLs. Only one JSON document is allowed, so with `--json` only the error envelope is printed, and its `hint` lists the install URLs.
3. **Identity.** `POST /v1/setup/identity` asks the daemon to resolve and save the GitHub login. An `auth` error (exit 5) passes through unchanged.
4. **Project.** Interactive only when stdin is a TTY, `--json` is off and `--yes` is not given. In that case, ask "Register <cwd> as a vett project?" (default yes). Otherwise register without asking. A `not_found` result (not inside a repo) or `invalid` result (no GitHub remote) is not an error: the report records `project: null` with a note.
5. **Output.** With `--json`: `{"dependencies":[{"name","required","path","install"}],"login":"…","project":<ProjectDto|null>,"note":<string|null>}`. Otherwise, a short human summary.

The behaviour is covered end to end in Task 14 (`setup_registers_identity_and_project`, `setup_outside_repo_still_succeeds`), because it depends on PATH and the daemon.

- [ ] **Step 1: Implement**

```rust
use std::io::IsTerminal;

use serde::Serialize;
use vett_api::{ErrorBody, ErrorCode, IdentityDto, ProjectDto, RegisterProjectReq, routes};
use vett_client::ClientError;

use super::{CmdResult, cwd};
use crate::cli::SetupArgs;
use crate::ctx::Ctx;
use crate::output;

const TOOLS: [(&str, bool, &str); 4] = [
    ("git", true, "https://git-scm.com/downloads"),
    ("gh", true, "https://cli.github.com"),
    ("claude", false, "https://claude.com/claude-code"),
    ("mise", false, "https://mise.jdx.dev"),
];

#[derive(Serialize)]
struct Dependency {
    name: &'static str,
    required: bool,
    path: Option<String>,
    install: &'static str,
}

#[derive(Serialize)]
struct SetupReport {
    dependencies: Vec<Dependency>,
    login: String,
    project: Option<ProjectDto>,
    note: Option<String>,
}

pub async fn run(ctx: &Ctx, args: SetupArgs) -> CmdResult {
    let dependencies: Vec<Dependency> = TOOLS
        .iter()
        .map(|&(name, required, install)| Dependency {
            name,
            required,
            path: which::which(name).ok().map(|p| p.display().to_string()),
            install,
        })
        .collect();

    if !ctx.json {
        for d in &dependencies {
            match &d.path {
                Some(p) => println!("✓ {:<7} {p}", d.name),
                None if d.required => println!("✗ {:<7} missing (required) — {}", d.name, d.install),
                None => println!("- {:<7} missing (optional) — {}", d.name, d.install),
            }
        }
    }
    let missing: Vec<&Dependency> = dependencies.iter().filter(|d| d.required && d.path.is_none()).collect();
    if !missing.is_empty() {
        let names: Vec<&str> = missing.iter().map(|d| d.name).collect();
        let hint: Vec<String> = missing.iter().map(|d| format!("{}: {}", d.name, d.install)).collect();
        return Err(ErrorBody::new(ErrorCode::DependencyMissing, format!("missing required tools: {}", names.join(", ")))
            .with_hint(format!("install {}", hint.join("; "))));
    }

    let identity: IdentityDto = ctx.client.post_empty(routes::IDENTITY).await?;
    if !ctx.json {
        println!("✓ GitHub login: {}", identity.login);
    }

    let here = cwd()?;
    let interactive = std::io::stdin().is_terminal() && !ctx.json && !args.yes;
    let register = if interactive {
        dialoguer::Confirm::new()
            .with_prompt(format!("Register {} as a vett project?", here.display()))
            .default(true)
            .interact()
            .map_err(|e| ErrorBody::internal(format!("prompt failed: {e}")))?
    } else {
        true
    };

    let (project, note) = if register {
        let req = RegisterProjectReq { path: here.display().to_string() };
        match ctx.client.post::<_, ProjectDto>(routes::PROJECTS, &req).await {
            Ok(p) => (Some(p), None),
            Err(ClientError::Api(body)) if matches!(body.code, ErrorCode::NotFound | ErrorCode::Invalid) => {
                (None, Some(format!("no project registered: {}", body.message)))
            }
            Err(e) => return Err(e.into()),
        }
    } else {
        (None, Some("skipped project registration".to_string()))
    };

    if ctx.json {
        output::print_json(&SetupReport { dependencies, login: identity.login, project, note });
    } else {
        match (&project, &note) {
            (Some(p), _) => println!("✓ project: {} ({})", p.name, p.repo),
            (None, Some(n)) => println!("- {n}"),
            (None, None) => {}
        }
        println!("Setup complete.");
    }
    Ok(())
}
```

- [ ] **Step 2: Build**

Run: `justrust check -p vett-cli`
Expected: no errors.

- [ ] **Step 3: Commit**

```bash
git add crates/vett-cli/src/commands/setup.rs
git commit -m "feat(cli): vett setup with dependency check, identity and project registration"
```

---

### Task 14: End-to-end tests

**Files:**
- Create: `crates/vett-cli/tests/e2e.rs`, `crates/vett-cli/tests/fixtures/{prs.json,issues.json}`

Each test gets its own `VETT_HOME` under `/tmp`, which keeps the socket path short on macOS, where `$TMPDIR` is long. A fake `gh` comes first on `PATH`, and a real git repo has an `acme/widget` origin. The daemon is the real one, auto-started by the CLI. `Drop` stops it.

- [ ] **Step 1: Fixtures**

`tests/fixtures/prs.json`:

```json
[{"number": 5, "title": "Teach vett to fly", "author": {"login": "octocat"}, "state": "OPEN", "isDraft": false,
  "url": "https://github.com/acme/widget/pull/5", "headRefName": "fly", "updatedAt": "2026-11-25T10:00:00Z"}]
```

`tests/fixtures/issues.json`:

```json
[{"number": 8, "title": "Wings too small", "author": {"login": "reporter"}, "assignees": [{"login": "octocat"}],
  "state": "OPEN", "labels": [], "url": "https://github.com/acme/widget/issues/8", "updatedAt": "2026-11-24T10:00:00Z"}]
```

- [ ] **Step 2: Write the tests**

`crates/vett-cli/tests/e2e.rs`:

```rust
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::Command;
use serde_json::Value;

struct Env {
    home: tempfile::TempDir,
    repo: PathBuf,
    bin: PathBuf,
}

const FAKE_GH: &str = r#"#!/bin/sh
case "$1 $2" in
  "pr list") cat "$VETT_FAKE_GH_DIR/prs.json" ;;
  "issue list") cat "$VETT_FAKE_GH_DIR/issues.json" ;;
  "api user") echo octocat ;;
  *) echo "fake gh: unsupported: $*" >&2; exit 1 ;;
esac
"#;

fn git(dir: &Path, args: &[&str]) {
    let ok = StdCommand::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

impl Env {
    fn new() -> Self {
        let home = tempfile::Builder::new().prefix("vett").tempdir_in("/tmp").unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let gh = bin.join("gh");
        std::fs::write(&gh, FAKE_GH).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let repo = std::fs::canonicalize(home.path()).unwrap().join("widget");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "hi\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(&repo, &["remote", "add", "origin", "https://github.com/acme/widget.git"]);
        Self { home, repo, bin }
    }

    fn path_var(&self) -> String {
        format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap_or_default())
    }

    fn fixtures(&self) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn std_trd(&self) -> StdCommand {
        let mut cmd = StdCommand::new(assert_cmd::cargo::cargo_bin("vett"));
        cmd.env("VETT_HOME", self.home.path())
            .env("PATH", self.path_var())
            .env("VETT_FAKE_GH_DIR", self.fixtures())
            .env_remove("VETT_RUNTIME_DIR")
            .env_remove("VETT_NO_AUTOSTART")
            .current_dir(&self.repo);
        cmd
    }

    fn trd(&self) -> Command {
        Command::from_std(self.std_trd())
    }

    fn json(&self, args: &[&str]) -> (i32, Value) {
        let out = self.trd().arg("--json").args(args).output().unwrap();
        let value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}", String::from_utf8_lossy(&out.stdout)));
        (out.status.code().unwrap(), value)
    }

    fn socket(&self) -> PathBuf {
        self.home.path().join("run/trd.sock")
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = self.trd().args(["daemon", "stop"]).output();
    }
}

#[test]
fn list_prs_current_autostarts_daemon_and_returns_json() {
    let env = Env::new();
    let (code, body) = env.json(&["list", "prs", "--current"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["items"][0]["number"], 5);
    assert_eq!(body["items"][0]["repo"], "acme/widget");
    assert!(env.socket().exists());

    let (_, projects) = env.json(&["project", "list"]);
    assert_eq!(projects[0]["name"], "widget");
}

#[test]
fn list_from_subdirectory_resolves_the_same_project() {
    let env = Env::new();
    let sub = env.repo.join("src");
    std::fs::create_dir(&sub).unwrap();
    env.trd().args(["list", "issues", "--current"]).assert().success();
    let out = env.trd().current_dir(&sub).args(["--json", "list", "my-issues", "--current"]).output().unwrap();
    assert!(out.status.success());
    let (_, projects) = env.json(&["project", "list"]);
    assert_eq!(projects.as_array().unwrap().len(), 1);
}

#[test]
fn human_output_is_a_table() {
    let env = Env::new();
    let out = env.trd().args(["list", "prs"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("REPO") && text.contains("Teach vett to fly"), "{text}");
}

#[test]
fn usage_errors_exit_2_with_json_envelope() {
    let env = Env::new();
    let (code, body) = env.json(&["list", "frobs"]);
    assert_eq!(code, 2);
    assert_eq!(body["error"]["code"], "usage");

    let (code, body) = env.json(&["list", "worktrees", "--closed"]);
    assert_eq!(code, 2);
    assert_eq!(body["error"]["code"], "usage");
}

#[test]
fn current_outside_a_repo_exits_3() {
    let env = Env::new();
    let elsewhere = env.home.path().join("bin");
    let out = env.trd().current_dir(&elsewhere).args(["--json", "list", "prs", "--current"]).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn daemon_stop_without_daemon_is_ok() {
    let env = Env::new();
    let (code, body) = env.json(&["daemon", "stop"]);
    assert_eq!(code, 0);
    assert_eq!(body["stopped"], false);
}

#[test]
fn no_autostart_reports_daemon_unavailable() {
    let env = Env::new();
    let out = env.trd().env("VETT_NO_AUTOSTART", "1").args(["--json", "status"]).output().unwrap();
    assert_eq!(out.status.code(), Some(6));
}

#[test]
fn stale_socket_is_replaced() {
    let env = Env::new();
    std::fs::create_dir_all(env.home.path().join("run")).unwrap();
    std::fs::write(env.socket(), "not a socket").unwrap();
    std::fs::write(env.home.path().join("run/trd.pid"), "999999").unwrap();
    let (code, body) = env.json(&["status"]);
    assert_eq!(code, 0, "{body}");
}

#[test]
fn second_foreground_daemon_is_refused() {
    let env = Env::new();
    env.trd().args(["daemon", "--detach"]).assert().success();
    let out = env.trd().args(["--json", "daemon"]).output().unwrap();
    assert_eq!(out.status.code(), Some(4));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "conflict");
}

#[test]
fn concurrent_commands_share_one_daemon() {
    let env = Env::new();
    let children: Vec<_> = (0..4)
        .map(|_| env.std_trd().args(["--json", "status"]).stdout(Stdio::piped()).spawn().unwrap())
        .collect();
    let pids: Vec<u64> = children
        .into_iter()
        .map(|c| {
            let out = c.wait_with_output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
            serde_json::from_slice::<Value>(&out.stdout).unwrap()["pid"].as_u64().unwrap()
        })
        .collect();
    assert!(pids.windows(2).all(|w| w[0] == w[1]), "different daemons answered: {pids:?}");
}

#[test]
fn stop_with_event_client_connected() {
    let env = Env::new();
    env.trd().args(["daemon", "--detach"]).assert().success();
    let mut events = env.std_trd().arg("events").stdout(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(300));

    let started = Instant::now();
    env.trd().args(["daemon", "stop"]).assert().success();
    assert!(!env.socket().exists(), "socket still present after stop");
    assert!(started.elapsed() < Duration::from_secs(5));

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if events.try_wait().unwrap().is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "`vett events` did not exit after the daemon stopped");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn setup_registers_identity_and_project() {
    let env = Env::new();
    let (code, body) = env.json(&["setup", "--yes"]);
    if code == 5 {
        // A required tool (git) is genuinely missing on this machine; nothing else to check.
        assert_eq!(body["error"]["code"], "dependency_missing");
        return;
    }
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["login"], "octocat");
    assert_eq!(body["project"]["repo"], "acme/widget");
    let config = std::fs::read_to_string(env.home.path().join("config/config.toml")).unwrap();
    assert!(config.contains("octocat"));
}

#[test]
fn setup_outside_repo_still_succeeds() {
    let env = Env::new();
    let out = env.trd().current_dir(env.home.path().join("bin")).args(["--json", "setup", "--yes"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(body["project"].is_null());
    assert!(body["note"].as_str().unwrap().contains("no project registered"));
}
```

- [ ] **Step 3: Run them**

Run: `justrust test -p vett-cli --test e2e`
Expected: 13 tests pass. If one fails, read `<VETT_HOME>/data/logs/daemon.log` (print it from the test while debugging) before changing code.

- [ ] **Step 4: Commit**

```bash
git add crates/vett-cli/tests
git commit -m "test(cli): end-to-end tests against a real daemon and fake gh"
```

---

### Task 15: Release packaging and CI

**Files:**
- Create: `dist-workspace.toml` (generated, then edited), `.github/workflows/release.yml` (generated), `.github/workflows/ci.yml`, `deny.toml`
- Modify: `Cargo.toml` (`[profile.dist]`, added by `dist init`)

- [ ] **Step 1: Install and initialise dist**

```bash
cargo install cargo-dist --locked
dist init --yes
```

Then edit the `[dist]` table in `dist-workspace.toml` so it contains (keep the `cargo-dist-version` that `dist init` wrote):

```toml
ci = "github"
installers = ["shell"]
targets = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "x86_64-apple-darwin", "aarch64-apple-darwin"]
install-path = "~/.local/bin"
github-attestations = true
```

Run: `dist generate && dist plan`
Expected: `dist plan` lists one app, `vett-cli`, with a `vett` binary for the four targets and a shell installer. The repository URL comes from `workspace.package.repository`. If the real GitHub repo ends up somewhere else, update that one line (spec §23 open item).

- [ ] **Step 2: Resolve action SHAs for pinning**

```bash
git ls-remote https://github.com/actions/checkout 'refs/tags/v4^{}' refs/tags/v4 | tail -1 | cut -f1
git ls-remote https://github.com/dtolnay/rust-toolchain refs/heads/stable | cut -f1
git ls-remote https://github.com/EmbarkStudios/cargo-deny-action 'refs/tags/v2^{}' refs/tags/v2 | tail -1 | cut -f1
```

The `^{}` line (if present) is the peeled commit. Use it in place of `<CHECKOUT_SHA>`, `<TOOLCHAIN_SHA>` and `<DENY_SHA>` below.

- [ ] **Step 3: CI workflow**

`.github/workflows/ci.yml`:

```yaml
name: ci
on:
  push:
    branches: [main]
  pull_request:
permissions:
  contents: read
jobs:
  test:
    strategy:
      fail-fast: false
      matrix:
        os: [ubuntu-latest, macos-latest]
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@<CHECKOUT_SHA> # v4
      - uses: dtolnay/rust-toolchain@<TOOLCHAIN_SHA> # stable
        with:
          components: rustfmt, clippy
      - run: cargo fmt --all --check
      - run: cargo clippy --workspace --all-targets -- -D warnings
      - run: cargo test --workspace
  deny:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@<CHECKOUT_SHA> # v4
      - uses: EmbarkStudios/cargo-deny-action@<DENY_SHA> # v2
```

CI uses plain cargo because `justrust` is a local tool.

`deny.toml`:

```toml
[advisories]
version = 2

[licenses]
version = 2
allow = ["MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause",
         "ISC", "Unicode-3.0", "Zlib", "MPL-2.0", "CC0-1.0"]

[licenses.private]
ignore = true

[bans]
multiple-versions = "warn"

[sources]
unknown-registry = "deny"
unknown-git = "deny"
```

- [ ] **Step 4: Run the full local gate**

```bash
cargo fmt --all
justrust clippy --workspace --all-targets -- -D warnings
justrust test --workspace
```

Expected: clippy is clean and all tests pass. Fix pedantic lints in place: the usual ones are `cast_possible_truncation` (use `try_from`), `doc_markdown` (add backticks) and `needless_pass_by_value` (borrow). Do not add new `allow`s to the workspace lint table without noting why in the commit message.

- [ ] **Step 5: Commit**

```bash
git add dist-workspace.toml Cargo.toml .github deny.toml
git commit -m "ci: test matrix, cargo-deny and dist release config"
```

---

## Done criteria for M1

- `cargo fmt --check`, `justrust clippy --workspace --all-targets -- -D warnings` and `justrust test --workspace` all pass.
- In a real GitHub checkout, with `gh` logged in:
  - `vett setup` reports the tools, your login and the project.
  - `vett list prs`, `vett list my-issues --current` and `vett list worktrees` show real data.
  - `vett status` shows the daemon.
  - `vett daemon stop` stops it.
- `dist plan` succeeds.
