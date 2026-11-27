# vett M2a — Tasks, Worktrees and the Build Queue Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give vett tasks with their own branch and worktree, and a machine-wide build queue with a load guard that humans (`vett build run`) and, later, agents use instead of running builds directly.

**Architecture:** M2 is split into three plans that each ship working software: **M2a** (this plan: tasks, worktrees, build queue, plus the M1 carry-forward fixes), **M2b** (notifications), **M2c** (agents, sessions, MCP bridge, messages and notes). Everything here follows the M1 hexagon: domain types and services in `vett-core` (no tokio, no filesystem), new ports `TaskStore`, `BuildStore`, `SystemLoad` and `BuildRunner`, a new adapter crate `vett-build`, wiring and routes in `vett-daemon`, and CLI commands that talk to the daemon only through `vett-client`.

**Tech Stack:** Rust 2024 (MSRV 1.89), tokio, axum 0.8, rusqlite 0.41 (bundled), sysinfo 0.40, rustix 1, clap 4, serde.

**Spec:** `docs/superpowers/specs/2026-11-26-vett-architecture-design.md` (binding). Relevant sections: §3 architecture and dependency rules, §4 domain model (`Task`, `Worktree`, `BuildJob`, state machines), §5 ports, §6.1 shutdown and version handshake, §6.3 API, §6.4 scheduler and build lock, §6.5 event bus, §8 branch naming, §15 CLI, §15.2 exit codes, §19 errors, §23 M1 carry-forward.

**Base:** branch `m1-foundation` (M1 complete). Work on a new branch `m2a-tasks-builds` created from `workflows-design` (which is `m1-foundation` plus the spec update).

## Global Constraints

- `unsafe_code = "forbid"` in every crate; `clippy::pedantic` warnings must be fixed; CI runs `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check`, `cargo deny check`.
- `vett-core` depends only on `serde`, `serde_json`, `thiserror`, `uuid`, `jiff`, `futures`, `async-trait`. No tokio, no filesystem, no process spawning. Ports are `async-trait` traits used as `Arc<dyn Port>`.
- Adapter crates depend on `vett-core`, `vett-proc`, `vett-paths` and external crates — never on each other or on the daemon. `vett-daemon` is the only composition root.
- `vett-cli` talks to the daemon only through `vett-client` + `vett-api` (the `daemon` subcommand may call `vett_daemon::run`).
- Every port has a fake in `vett-testkit`; stores have a shared contract suite in `vett-testkit::contract` that the fake and the SQLite adapter both pass.
- **Exception (M2a):** `Vcs`, `BuildRunner` and `SystemLoad` have no contract suites yet; their real adapters are tested against real git and `sh`. Revisit in M2c.
- All vett-cli stdout goes through the `out!` macro / `output::print_json` (broken pipe = quiet exit 0). With `--json`, exactly one JSON document on stdout for every outcome; errors as `{"error":{"code","message","hint"}}`.
- Exit codes (§15.2): 0 ok, 1 internal, 2 usage/invalid, 3 not found, 4 refused/conflict, 5 dependency missing/auth, 6 daemon unavailable, 7 unavailable/rate-limited, 10 build finished unsuccessfully (for commands that wait), 130 interrupted by Ctrl-C.
- Every successful state transition emits an `Event`. Events are persisted, then published, in `seq` order.
- Branch naming: `trd/<task-slug>` for tasks without a ticket (tickets arrive in M6 and use `trd/<issue>-<slug>/<task>`). Worktrees live at `<data>/worktrees/<project-name>/<task-slug>/`.
- Build lock defaults (§6.4): `builds.max_concurrent = max(1, cpus/8)`, `builds.max_load_factor = 0.8`, `builds.min_free_mem = "2GiB"`. Priority classes `interactive` > `workflow` > `background`, FIFO within a class.
- Build commands run via `sh -c` in their own process group with stdin closed; stdout and stderr go together into `<data>/logs/builds/<build-id>.log`.
- Tests that start a daemon must stop it; tests that run git use `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_SYSTEM=/dev/null` and `-c user.name/-c user.email/-c commit.gpgsign=false` for their own git helper calls.
- Use `justrust` (not cargo) for check/test/clippy/build; never pipe its output through grep/tail/head. `cargo fmt`, `cargo add`, `cargo deny` stay cargo.

## Spec refinements made by this plan

- **Build logs are fetched by offset, not SSE.** `GET /v1/builds/{id}/log?offset=N` returns the next chunk plus whether the build has finished; `vett build log --follow` and `vett build run` poll it. This is simpler and resumable; an SSE variant can be added for the TUI later.
- **Load guard never starves.** When no build is running, the next queued build starts regardless of load and free memory (the load is not vett's then, and waiting forever helps nobody). Queued builds show why they wait.
- **How `vett build run` reports a build's outcome.** Success: exit 0 (with `--json`, the finished build is the one document). Failure, or cancellation by someone else: exit 10 with error code `build_failed` and a hint to `vett build log`. Ctrl-C: the build is cancelled and vett exits 130 with code `interrupted`. Both codes are new CLI-side `ErrorCode`s, so `--json` still prints exactly one document.
- **Version handshake.** The daemon sends `x-vett-version` on every response (no `/v1/version` or `/daemon/restart` endpoint; `/v1/health` also reports the version). After a command, the CLI replaces only an older daemon, or one that answers without the header (pre-handshake, e.g. M1): `POST /v1/daemon/shutdown?if_idle=true` (409 `conflict` while builds are queued or running), and the next command autostarts the new binary. A newer or unparsable version only prints a stderr warning. The workspace version is 0.2.0.
- **Event kinds.** `task.created` (payload: the task), `task.updated` (`{task, from, to}`), `build.cancelled`; task create/abandon also emit `worktree.created`/`worktree.removed`.
- **API.** `GET /v1/tasks?project=`, `POST /v1/tasks` (`{name, project|cwd, kind, base, owned_paths}`), `GET /v1/tasks/{key}` (id or slug), `POST /v1/tasks/{key}/abandon` (`{remove_worktree, force}`, JSON body required); `GET /v1/builds?all&limit`, `POST /v1/builds`, `GET /v1/builds/{key}`, `POST /v1/builds/{key}/cancel` (`{reason}`), `GET /v1/builds/{key}/log?offset&max`. A build key is the full id or a unique >=4-character prefix or suffix among the 500 newest builds; `short_id` is the last 8 characters (UUIDv7 heads are timestamps); an ambiguous key is `invalid` (exit 2).
- **CLI.** `vett task new/list/show/abandon` (start/stop/input deferred). `vett build run` blocks by default and takes `--detach` (spec: blocks only with `--wait`) and `--priority`; with `VETT_SESSION_ID` set it defaults to `workflow` and `requested_by = agent:<VETT_SESSION_ID>`. `vett build list/log/cancel`; no `vett build fetch`. `vett build log --json` prints one document `{build, data, next_offset}` (with `--follow`, once the build ends).
- **Exit codes.** 130 for Ctrl-C; CLI-side codes `build_failed` (10) and `interrupted` (130); an unknown code from a newer daemon decodes as `unknown` (exit 1); `InvalidTransition` maps to `refused` (exit 4).
- **BuildJob.** `cwd` + `task` instead of `worktree`, no `target` (local only until remote builds); adds `requested_by`, `queued_at`, `started_at`, `finished_at`, `reason`, `log`. `BuildState` also allows Queued→Cancelled and Queued→Failed; transitions are entity methods returning `CoreError::InvalidTransition`.
- **Task.** No `ticket` field until M6; adds `project`, `slug` (<=40 ASCII, unique per project; abandoned slugs stay reserved), `base`, `created_at`, `updated_at`. Blocked may return to Claimed/InProgress/InReview. Ticketless branch `trd/<slug>`, worktree `<data>/worktrees/<project>/<slug>/`; no separate Worktree entity or table in M2a.
- **Ports.** `BuildRunner::start(command, cwd, log) -> StartedBuild { cancel, done }` writes a log file (not a stream; no `fetch_artifacts`); `done` must be polled to completion for `cancel` to apply. `Vcs` gains `branch_exists`/`create_worktree`/`remove_worktree`/`delete_branch`; new `TaskStore` and `BuildStore`; `SystemLoad::snapshot` is synchronous.
- **Contract suites.** Exception to the Global Constraints: no contract suites for `Vcs`, `BuildRunner` or `SystemLoad` in M2a; the real adapters are tested against real git and `sh`. Revisit in M2c.
- **Shutdown.** Queued builds are cancelled ("daemon stopped") and new submissions get `unavailable` (exit 7). Running builds get `[builds] stop_grace_secs` (default 30, max 3600), then SIGTERM to the process group, 5 s, SIGKILL; worst case ≈ grace + 7 s. `vett daemon stop` waits 45 s (sized for the default grace).
- **Startup recovery.** Leftover queued/running rows become `cancelled` ("daemon restarted"); processes left by a crashed daemon are not killed (no pgid is persisted).
- **`[builds]` config.** `max_concurrent` (>=1), `max_load_factor`, `min_free_mem` (B/KiB/MiB/GiB/TiB), `stop_grace_secs` (<=3600); invalid values refuse startup (`invalid`). The load guard holds only while load1 > factor × cpus and never holds when nothing runs; queued builds show the queue head's wait reason.
- **Build attribution.** A build submitted without a task from a cwd equal to or under an active task's worktree belongs to that task and its project; otherwise to the registered project containing cwd. Nothing is registered.
- **Projects.** `vett project remove` is refused (exit 4) while the project has any task, including abandoned ones, until task deletion exists.
- **Status.** `/v1/status` gains `builds_running` and `builds_queued`.

## Review Focus

1. **Two builds at once with one slot.** Two `vett build run` calls with `max_concurrent = 1` → the second is queued, shows why, then runs after the first; both report correct exit codes. Pinned in Task 11 (`second_build_waits_for_the_slot`) and Task 13 (`two_builds_share_one_slot`).
2. **Daemon restarts while a build is queued or running** → after restart no build is left `queued` or `running` forever; they are `cancelled` with reason "daemon restarted". Pinned in Task 11 (`recover_cancels_leftover_builds`) and Task 12 (`builds_left_running_are_cancelled_on_startup`).
3. **Ctrl-C on `vett build run`** cancels the build (like Ctrl-C on the build tool itself) and exits 130; the whole process group is killed, not just `sh`. Pinned in Task 9 (`cancel_kills_the_whole_process_group`) and Task 13 (`ctrl_c_cancels_the_build`).
4. **Task name collides** (branch or worktree already exists, or the same task name twice) → exit 4 with a hint, and no half-created branch, worktree or row is left behind. Pinned in Task 5 (`failed_insert_rolls_back_worktree_and_branch`, `duplicate_slug_is_a_conflict`) and Task 7 (`duplicate_task_is_refused_and_leaves_nothing`).
5. **Build output that is huge, has no trailing newline, or is not UTF-8** → logged in full, streamed back exactly, `vett build log` never splits a multi-byte character mid-stream and never panics. Pinned in Task 9 (`output_without_trailing_newline_is_logged_whole`, `non_utf8_and_large_output_is_logged`), Task 12 (`log_chunks_end_on_char_boundaries`) and Task 13 (`build_run_streams_output_and_reports_failure`).

## File Map

```
crates/vett-core/src/
  ids.rs                 + TaskId, BuildJobId
  error.rs               + CoreError::Conflict, CoreError::InvalidTransition
  event.rs               + task/worktree/build event kinds
  task.rs                NEW  Task, TaskKind, TaskOwner, TaskStatus, slugify, branch_for
  build.rs               NEW  BuildJob, BuildPriority, BuildState, BuildOutcome, StartedBuild,
                              BuildLimits, LoadSnapshot, Admission, next_admission
  ports.rs               + Vcs worktree ops, TaskStore, BuildStore, SystemLoad, BuildRunner
  services/events.rs     ordered publish
  services/tasks.rs      NEW  TaskService
  services/builds.rs     NEW  BuildService
crates/vett-testkit/src/  fakes for the new ports; task and build store contracts
crates/adapters/vett-vcs-git/      worktree create/remove, branch delete
crates/adapters/vett-store-sqlite/ migrations 2 (tasks) and 3 (builds)
crates/adapters/vett-system/       SysinfoLoad
crates/adapters/vett-build/        NEW  LocalRunner
crates/vett-api/src/      ErrorCode::Unknown; task and build DTOs; routes; StatusDto fields
crates/vett-daemon/src/   config [builds]; AppState wiring; routes/tasks.rs, routes/builds.rs;
                         startup recovery, build pump, shutdown grace; version header
crates/vett-client/src/   remembers the daemon's version
crates/vett-cli/src/      vett task …, vett build …, version.rs (check after each command)
```

---
### Task 1: Ordered event publishing and forward-compatible error codes

M1 carry-forward (spec §23). Two concurrent `EventLog::emit` calls could publish seq 2 before seq 1; clients that drop events whose seq is not newer than the last would lose one. And a client that meets an error code it does not know (from a newer daemon) fails to decode the whole envelope.

**Files:**
- Modify: `crates/vett-core/src/services/events.rs`
- Modify: `crates/vett-api/src/error.rs`
- Test: `crates/vett-core/tests/services.rs` (append), `crates/vett-api/tests/api.rs` (append)

**Interfaces:**
- Consumes: `vett_core::ports::{Store, Clock, Publisher}` (M1).
- Produces: `EventLog::emit` publishes in `seq` order (signature unchanged). `vett_api::ErrorCode::Unknown`, `ErrorCode::ALL: [ErrorCode; 12]`, `ErrorCode::as_str(self) -> &'static str`; deserializing any unknown code yields `Unknown` (exit 1, HTTP 500).

- [ ] **Step 1: Write the failing tests**

Append to `crates/vett-core/tests/services.rs`:

```rust
/// Delays the caller of the first append after the row is written, so a second emit can
/// append and publish in between unless `EventLog` serializes append + publish.
struct SlowFirstAppend(Arc<MemStore>);

#[async_trait]
impl Store for SlowFirstAppend {
    async fn insert_project(&self, project: &Project) -> Result<(), PortError> {
        self.0.insert_project(project).await
    }
    async fn list_projects(&self) -> Result<Vec<Project>, PortError> {
        self.0.list_projects().await
    }
    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError> {
        self.0.get_project(id).await
    }
    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        self.0.delete_project(id).await
    }
    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError> {
        let stored = self.0.append_event(at, event).await?;
        if stored.seq == 1 {
            for _ in 0..3 {
                YieldOnce(false).await;
            }
        }
        Ok(stored)
    }
    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError> {
        self.0.events_since(after_seq, limit).await
    }
}

#[tokio::test]
async fn concurrent_emits_publish_in_seq_order() {
    let publisher = Arc::new(RecordingPublisher::default());
    let events = EventLog::new(
        Arc::new(SlowFirstAppend(Arc::new(MemStore::default()))),
        Arc::new(FixedClock::default()),
        publisher.clone(),
    );
    let new = |n: u64| NewEvent {
        kind: EventKind::DaemonStarted,
        project: None,
        payload: serde_json::json!({ "n": n }),
    };
    let (a, b) = futures::join!(events.emit(new(1)), events.emit(new(2)));
    a.unwrap();
    b.unwrap();
    let seqs: Vec<u64> = publisher.events().iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![1, 2]);
}
```

`crates/vett-core/Cargo.toml` already has `futures` as a normal dependency, so `futures::join!` is available to the test. `serde_json` is a normal dependency too.

Append to `crates/vett-api/tests/api.rs`:

```rust
#[test]
fn unknown_error_codes_decode_as_unknown() {
    let body: vett_api::ErrorEnvelope = serde_json::from_str(
        r#"{"error":{"code":"brand_new_code","message":"from the future"}}"#,
    )
    .unwrap();
    assert_eq!(body.error.code, vett_api::ErrorCode::Unknown);
    assert_eq!(body.error.code.exit_code(), 1);
    assert_eq!(body.error.code.http_status(), 500);
}

#[test]
fn every_error_code_round_trips_by_its_name() {
    for code in vett_api::ErrorCode::ALL {
        let text = serde_json::to_string(&code).unwrap();
        assert_eq!(text, format!("\"{}\"", code.as_str()));
        let back: vett_api::ErrorCode = serde_json::from_str(&text).unwrap();
        assert_eq!(back, code);
    }
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-core --test services concurrent_emits_publish_in_seq_order`
Expected: FAIL — `left: [2, 1]`, `right: [1, 2]`.

Run: `justrust test -p vett-api`
Expected: compile errors — no variant `Unknown`, no associated item `ALL`, no method `as_str`.

- [ ] **Step 3: Serialize append and publish**

Replace `crates/vett-core/src/services/events.rs` with:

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
    /// Held from append to publish, so subscribers receive events in `seq` order.
    order: futures::lock::Mutex<()>,
}

impl EventLog {
    pub fn new(
        store: Arc<dyn Store>,
        clock: Arc<dyn Clock>,
        publisher: Arc<dyn Publisher>,
    ) -> Self {
        Self {
            store,
            clock,
            publisher,
            order: futures::lock::Mutex::new(()),
        }
    }

    pub async fn emit(&self, event: NewEvent) -> CoreResult<Event> {
        let _order = self.order.lock().await;
        let stored = self.store.append_event(self.clock.now(), &event).await?;
        self.publisher.publish(&stored);
        Ok(stored)
    }

    pub async fn since(&self, after_seq: u64, limit: u32) -> CoreResult<Vec<Event>> {
        Ok(self.store.events_since(after_seq, limit).await?)
    }
}
```

- [ ] **Step 4: Add `ErrorCode::Unknown`**

In `crates/vett-api/src/error.rs`, replace the `ErrorCode` enum and its `impl` with:

```rust
/// Error categories. Unknown names (from a newer daemon) decode as [`ErrorCode::Unknown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", from = "String")]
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
    /// A code this version of vett does not know.
    Unknown,
}

impl ErrorCode {
    pub const ALL: [ErrorCode; 12] = [
        Self::Internal,
        Self::Usage,
        Self::Invalid,
        Self::NotFound,
        Self::Refused,
        Self::Conflict,
        Self::DependencyMissing,
        Self::Auth,
        Self::DaemonUnavailable,
        Self::Unavailable,
        Self::RateLimited,
        Self::Unknown,
    ];

    /// The wire name (matches the serde name).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::Usage => "usage",
            Self::Invalid => "invalid",
            Self::NotFound => "not_found",
            Self::Refused => "refused",
            Self::Conflict => "conflict",
            Self::DependencyMissing => "dependency_missing",
            Self::Auth => "auth",
            Self::DaemonUnavailable => "daemon_unavailable",
            Self::Unavailable => "unavailable",
            Self::RateLimited => "rate_limited",
            Self::Unknown => "unknown",
        }
    }

    /// Process exit code for the CLI (spec §15.2).
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Internal | Self::Unknown => 1,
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
            Self::Internal | Self::Unknown => 500,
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

impl From<String> for ErrorCode {
    fn from(name: String) -> Self {
        Self::ALL
            .into_iter()
            .find(|code| code.as_str() == name)
            .unwrap_or(Self::Unknown)
    }
}
```

If any `match` on `ErrorCode` elsewhere in the workspace stops compiling because of the new variant, add `Unknown` to the arm that handles `Internal`.

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-core -p vett-api`
Expected: PASS, including `concurrent_emits_publish_in_seq_order`, `unknown_error_codes_decode_as_unknown` and `every_error_code_round_trips_by_its_name`.

Run: `justrust check --workspace --all-targets`
Expected: ok.

- [ ] **Step 6: Commit**

```bash
git add crates/vett-core/src/services/events.rs crates/vett-core/tests/services.rs crates/vett-api/src/error.rs crates/vett-api/tests/api.rs
git commit -m "fix(core,api): publish events in seq order; decode unknown error codes"
```

---

### Task 2: Task domain model

**Files:**
- Modify: `crates/vett-core/src/ids.rs`, `crates/vett-core/src/error.rs`, `crates/vett-core/src/event.rs`, `crates/vett-core/src/lib.rs`
- Create: `crates/vett-core/src/task.rs`
- Modify: `crates/vett-daemon/src/error.rs` (map the new `CoreError` variants)
- Test: `crates/vett-core/tests/task.rs`

**Interfaces:**
- Consumes: `ProjectId`, `Timestamp` (M1).
- Produces:
  - `vett_core::ids::{TaskId, BuildJobId}` (same shape as `ProjectId`: `pub struct TaskId(pub Uuid)`, `Display`, `FromStr`, serde transparent).
  - `CoreError::Conflict { message: String, hint: Option<String> }` → `ErrorCode::Conflict` (exit 4).
  - `CoreError::InvalidTransition { what: String, from: String, to: String }` → `ErrorCode::Refused` (exit 4), message `cannot move {what} from {from} to {to}`.
  - `EventKind` gains `TaskCreated` (`task.created`), `TaskUpdated` (`task.updated`), `WorktreeCreated` (`worktree.created`), `WorktreeRemoved` (`worktree.removed`), `BuildQueued` (`build.queued`), `BuildStarted` (`build.started`), `BuildSucceeded` (`build.succeeded`), `BuildFailed` (`build.failed`), `BuildCancelled` (`build.cancelled`). `EventKind::ALL` has 12 entries.
  - `vett_core::task::{Task, TaskKind, TaskOwner, TaskStatus, slugify, branch_for}`:
    - `TaskKind::{Dev (default), Review, Triage, Custom}`, serde snake_case.
    - `TaskOwner::{Human { login: String }, Agent}`, serde `{"type":"human","login":…}` / `{"type":"agent"}`.
    - `TaskStatus::{Planned, Claimed, InProgress, InReview, Done, Blocked, Abandoned}`, serde snake_case, `ALL`, `as_str`, `parse(&str) -> Option<Self>`, `is_terminal`, `can_move_to`, `Display`.
    - `Task { id, project, name, slug, kind, owner: Option<TaskOwner>, branch, base, worktree: PathBuf, owned_paths: Vec<String>, status, created_at, updated_at }` with `move_to(&mut self, to, at) -> CoreResult<()>`.
    - `slugify(name: &str) -> CoreResult<String>`; `branch_for(slug: &str) -> String` = `trd/<slug>`.

- [ ] **Step 1: Write the failing tests**

`crates/vett-core/tests/task.rs`:

```rust
use std::path::PathBuf;

use vett_core::error::CoreError;
use vett_core::event::EventKind;
use vett_core::ids::{ProjectId, TaskId};
use vett_core::task::{Task, TaskKind, TaskOwner, TaskStatus, branch_for, slugify};
use vett_testkit::builders::ts;
use uuid::Uuid;

#[test]
fn slugify_keeps_ascii_letters_and_digits() {
    assert_eq!(slugify("Fix the Login page!").unwrap(), "fix-the-login-page");
    assert_eq!(slugify("  --CI  flake #42-- ").unwrap(), "ci-flake-42");
    assert_eq!(slugify("café au lait").unwrap(), "caf-au-lait");
    let long = slugify(&"word ".repeat(20)).unwrap();
    assert!(long.len() <= 40 && !long.ends_with('-'), "{long}");
}

#[test]
fn slugify_rejects_names_without_letters_or_digits() {
    match slugify("!!! ---").unwrap_err() {
        CoreError::Invalid { message, hint } => {
            assert!(message.contains("!!! ---"));
            assert!(hint.is_some());
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn branch_names_are_namespaced() {
    assert_eq!(branch_for("fix-login"), "vett/fix-login");
}

#[test]
fn status_transitions_follow_the_state_machine() {
    use TaskStatus::*;
    let allowed = [
        (Planned, Claimed),
        (Claimed, InProgress),
        (InProgress, InReview),
        (InReview, Done),
        (Planned, Blocked),
        (InProgress, Abandoned),
        (Blocked, Claimed),
        (Blocked, InProgress),
        (Blocked, InReview),
        (Blocked, Abandoned),
    ];
    for (from, to) in allowed {
        assert!(from.can_move_to(to), "{from} -> {to} should be allowed");
    }
    let refused = [
        (Planned, InProgress),
        (Claimed, Done),
        (Done, Blocked),
        (Abandoned, Planned),
        (InReview, Planned),
        (Blocked, Done),
        (Claimed, Claimed),
    ];
    for (from, to) in refused {
        assert!(!from.can_move_to(to), "{from} -> {to} should be refused");
    }
    assert!(Done.is_terminal() && Abandoned.is_terminal() && !Blocked.is_terminal());
}

fn task() -> Task {
    Task {
        id: TaskId(Uuid::from_u128(1)),
        project: ProjectId(Uuid::from_u128(2)),
        name: "Fix login".into(),
        slug: "fix-login".into(),
        kind: TaskKind::Dev,
        owner: None,
        branch: "vett/fix-login".into(),
        base: "main".into(),
        worktree: PathBuf::from("/data/worktrees/widget/fix-login"),
        owned_paths: vec!["src/login/**".into()],
        status: TaskStatus::Planned,
        created_at: ts("2026-11-26T12:00:00Z"),
        updated_at: ts("2026-11-26T12:00:00Z"),
    }
}

#[test]
fn move_to_updates_status_and_time_or_explains_the_refusal() {
    let mut t = task();
    t.move_to(TaskStatus::Claimed, ts("2026-11-26T13:00:00Z")).unwrap();
    assert_eq!(t.status, TaskStatus::Claimed);
    assert_eq!(t.updated_at, ts("2026-11-26T13:00:00Z"));

    let err = t.move_to(TaskStatus::Done, ts("2026-11-26T14:00:00Z")).unwrap_err();
    assert_eq!(
        err.to_string(),
        "cannot move task `fix-login` from claimed to done"
    );
    assert!(matches!(err, CoreError::InvalidTransition { .. }));
    assert_eq!(t.status, TaskStatus::Claimed, "a refused move changes nothing");
}

#[test]
fn task_serde_uses_snake_case_names() {
    let mut t = task();
    t.owner = Some(TaskOwner::Human { login: "octocat".into() });
    t.status = TaskStatus::InReview;
    let json = serde_json::to_value(&t).unwrap();
    assert_eq!(json["status"], "in_review");
    assert_eq!(json["kind"], "dev");
    assert_eq!(json["owner"], serde_json::json!({"type": "human", "login": "octocat"}));
    let back: Task = serde_json::from_value(json).unwrap();
    assert_eq!(back, t);
    for status in TaskStatus::ALL {
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            format!("\"{}\"", status.as_str())
        );
        assert_eq!(TaskStatus::parse(status.as_str()), Some(status));
    }
}

#[test]
fn every_event_kind_round_trips_by_its_name() {
    let mut names: Vec<&str> = EventKind::ALL.iter().map(|k| k.as_str()).collect();
    for kind in EventKind::ALL {
        assert_eq!(
            serde_json::to_string(&kind).unwrap(),
            format!("\"{}\"", kind.as_str())
        );
        assert_eq!(EventKind::parse(kind.as_str()), Some(kind));
    }
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), EventKind::ALL.len(), "duplicate event names");
    assert!(EventKind::parse("build.failed").is_some());
}
```

Add `uuid` to `[dev-dependencies]` of `crates/vett-core/Cargo.toml` only if it is not reachable (it is a normal dependency already, so it is).

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-core --test task`
Expected: compile error — unresolved import `vett_core::task`, no `TaskId`.

- [ ] **Step 3: Add ids, errors and event kinds**

Append to `crates/vett-core/src/ids.rs`:

```rust
id_type!(
    /// Identifies a task (one branch + worktree).
    TaskId
);
id_type!(
    /// Identifies a build job in the build queue.
    BuildJobId
);
```

In `crates/vett-core/src/error.rs`, add two variants to `CoreError` (after `Invalid`):

```rust
    #[error("{message}")]
    Conflict {
        message: String,
        hint: Option<String>,
    },
    #[error("cannot move {what} from {from} to {to}")]
    InvalidTransition {
        what: String,
        from: String,
        to: String,
    },
```

Replace the `EventKind` enum and its `impl` in `crates/vett-core/src/event.rs` with:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    #[serde(rename = "daemon.started")]
    DaemonStarted,
    #[serde(rename = "project.registered")]
    ProjectRegistered,
    #[serde(rename = "project.removed")]
    ProjectRemoved,
    #[serde(rename = "task.created")]
    TaskCreated,
    #[serde(rename = "task.updated")]
    TaskUpdated,
    #[serde(rename = "worktree.created")]
    WorktreeCreated,
    #[serde(rename = "worktree.removed")]
    WorktreeRemoved,
    #[serde(rename = "build.queued")]
    BuildQueued,
    #[serde(rename = "build.started")]
    BuildStarted,
    #[serde(rename = "build.succeeded")]
    BuildSucceeded,
    #[serde(rename = "build.failed")]
    BuildFailed,
    #[serde(rename = "build.cancelled")]
    BuildCancelled,
}

impl EventKind {
    pub const ALL: [EventKind; 12] = [
        Self::DaemonStarted,
        Self::ProjectRegistered,
        Self::ProjectRemoved,
        Self::TaskCreated,
        Self::TaskUpdated,
        Self::WorktreeCreated,
        Self::WorktreeRemoved,
        Self::BuildQueued,
        Self::BuildStarted,
        Self::BuildSucceeded,
        Self::BuildFailed,
        Self::BuildCancelled,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DaemonStarted => "daemon.started",
            Self::ProjectRegistered => "project.registered",
            Self::ProjectRemoved => "project.removed",
            Self::TaskCreated => "task.created",
            Self::TaskUpdated => "task.updated",
            Self::WorktreeCreated => "worktree.created",
            Self::WorktreeRemoved => "worktree.removed",
            Self::BuildQueued => "build.queued",
            Self::BuildStarted => "build.started",
            Self::BuildSucceeded => "build.succeeded",
            Self::BuildFailed => "build.failed",
            Self::BuildCancelled => "build.cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}
```

- [ ] **Step 4: Write `task.rs`**

`crates/vett-core/src/task.rs`:

```rust
//! Tasks: one branch and one worktree each, moving through a small state machine.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::error::{CoreError, CoreResult};
use crate::ids::{ProjectId, TaskId};

const MAX_SLUG: usize = 40;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    #[default]
    Dev,
    Review,
    Triage,
    Custom,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Review => "review",
            Self::Triage => "triage",
            Self::Custom => "custom",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Dev, Self::Review, Self::Triage, Self::Custom]
            .into_iter()
            .find(|k| k.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TaskOwner {
    Human { login: String },
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Planned,
    Claimed,
    InProgress,
    InReview,
    Done,
    Blocked,
    Abandoned,
}

impl TaskStatus {
    pub const ALL: [TaskStatus; 7] = [
        Self::Planned,
        Self::Claimed,
        Self::InProgress,
        Self::InReview,
        Self::Done,
        Self::Blocked,
        Self::Abandoned,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Claimed => "claimed",
            Self::InProgress => "in_progress",
            Self::InReview => "in_review",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Abandoned => "abandoned",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.as_str() == s)
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Abandoned)
    }

    /// Forward along Planned → Claimed → InProgress → InReview → Done; `Blocked` and
    /// `Abandoned` from any non-terminal state; from `Blocked` back to Claimed, InProgress or
    /// InReview. Terminal states never move, and a state never "moves" to itself.
    pub fn can_move_to(self, to: Self) -> bool {
        if self.is_terminal() || self == to {
            return false;
        }
        match to {
            Self::Blocked | Self::Abandoned => true,
            Self::Claimed => matches!(self, Self::Planned | Self::Blocked),
            Self::InProgress => matches!(self, Self::Claimed | Self::Blocked),
            Self::InReview => matches!(self, Self::InProgress | Self::Blocked),
            Self::Done => self == Self::InReview,
            Self::Planned => false,
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub project: ProjectId,
    /// What the user typed.
    pub name: String,
    /// Unique within the project; used for the branch and the worktree directory.
    pub slug: String,
    pub kind: TaskKind,
    pub owner: Option<TaskOwner>,
    pub branch: String,
    pub base: String,
    pub worktree: PathBuf,
    /// Globs (relative to the worktree) the task is expected to change.
    pub owned_paths: Vec<String>,
    pub status: TaskStatus,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Task {
    pub fn move_to(&mut self, to: TaskStatus, at: Timestamp) -> CoreResult<()> {
        if !self.status.can_move_to(to) {
            return Err(CoreError::InvalidTransition {
                what: format!("task `{}`", self.slug),
                from: self.status.to_string(),
                to: to.to_string(),
            });
        }
        self.status = to;
        self.updated_at = at;
        Ok(())
    }
}

/// `Fix the Login page!` → `fix-the-login-page`: ASCII letters and digits, lowercased, runs of
/// anything else become one `-`, at most 40 characters, no leading or trailing `-`.
pub fn slugify(name: &str) -> CoreResult<String> {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(MAX_SLUG);
    let slug = slug.trim_end_matches('-').to_string();
    if slug.is_empty() {
        return Err(CoreError::Invalid {
            message: format!("task name `{name}` has no letters or digits"),
            hint: Some("use a name like `fix-login`".to_string()),
        });
    }
    Ok(slug)
}

/// The branch a task without a ticket works on.
pub fn branch_for(slug: &str) -> String {
    format!("vett/{slug}")
}
```

Add `pub mod task;` to `crates/vett-core/src/lib.rs` (keep the list alphabetical).

- [ ] **Step 5: Map the new errors in the daemon**

In `crates/vett-daemon/src/error.rs`, replace `impl From<CoreError> for ApiError` with:

```rust
impl From<CoreError> for ApiError {
    fn from(e: CoreError) -> Self {
        Self(match e {
            CoreError::Port(p) => port_body(p),
            CoreError::NotFound { what } => {
                ErrorBody::new(ErrorCode::NotFound, format!("{what} not found"))
            }
            CoreError::Invalid { message, hint } => ErrorBody {
                code: ErrorCode::Invalid,
                message,
                hint,
            },
            CoreError::Conflict { message, hint } => ErrorBody {
                code: ErrorCode::Conflict,
                message,
                hint,
            },
            e @ CoreError::InvalidTransition { .. } => {
                ErrorBody::new(ErrorCode::Refused, e.to_string())
            }
        })
    }
}
```

- [ ] **Step 6: Run the tests and confirm they pass**

Run: `justrust test -p vett-core`
Expected: PASS (all of `tests/task.rs` plus the M1 suites).

Run: `justrust test -p vett-store-sqlite -p vett-daemon`
Expected: PASS — the store parses event kinds through `EventKind::parse`, so old rows still load.

- [ ] **Step 7: Commit**

```bash
git add crates/vett-core crates/vett-daemon/src/error.rs
git commit -m "feat(core): task model, state machine and new event kinds"
```

---
### Task 3: Worktree and branch operations on the Vcs port

**Files:**
- Modify: `crates/vett-core/src/ports.rs` (extend `Vcs`)
- Modify: `crates/adapters/vett-vcs-git/src/lib.rs`
- Modify: `crates/vett-testkit/src/fakes.rs` (`FakeVcs`)
- Modify: `crates/vett-core/tests/services.rs` (the test-only `Vcs` impls, if any, get the new methods by delegation)
- Test: `crates/adapters/vett-vcs-git/tests/git.rs` (append), `crates/vett-testkit/tests/fake_vcs.rs` (new)

**Interfaces:**
- Consumes: `GitVcs::git(&self, dir: &Path, args: &[&str]) -> Result<ProcOutput, PortError>` (M1 private helper; strips `GIT_DIR` etc., 15 s timeout).
- Produces (new `Vcs` methods; `root` is the project's main checkout):
  - `async fn branch_exists(&self, root: &Path, branch: &str) -> Result<bool, PortError>`
  - `async fn create_worktree(&self, root: &Path, path: &Path, branch: &str, base: &str) -> Result<(), PortError>` — creates `branch` from `base` and checks it out at `path`. `Conflict` if the branch or the path already exists; `NotFound` if `base` does not exist. Creates missing parent directories of `path`.
  - `async fn remove_worktree(&self, root: &Path, path: &Path, force: bool) -> Result<(), PortError>` — `Conflict` (hint: "commit or stash the changes, or pass --force") when the worktree has local changes and `force` is false. Succeeds if `path` is not a worktree any more.
  - `async fn delete_branch(&self, root: &Path, branch: &str) -> Result<(), PortError>` — force-deletes; succeeds if the branch does not exist.
  - `FakeVcs::add_branch(&self, root: &str, branch: &str)`, `FakeVcs::branches(&self, root: &str) -> Vec<String>`, `FakeVcs::worktree_paths(&self, root: &str) -> Vec<PathBuf>`, `FakeVcs::fail_next_create(&self, error: PortError)`, `FakeVcs::set_dirty(&self, path: &str)`. The fake's `create_worktree` also appends a `WorktreeEntry` for `list_worktrees(root)`.

- [ ] **Step 1: Write the failing git tests**

Append to `crates/adapters/vett-vcs-git/tests/git.rs`:

```rust
fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[tokio::test]
async fn create_and_remove_a_worktree_on_a_new_branch() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let wt = std::fs::canonicalize(tmp.path())
        .unwrap()
        .join("worktrees/widget/fix-login");

    assert!(!vcs.branch_exists(&root, "vett/fix-login").await.unwrap());
    vcs.create_worktree(&root, &wt, "vett/fix-login", "main")
        .await
        .unwrap();
    assert!(wt.join("README.md").exists(), "parents created, checkout done");
    assert!(vcs.branch_exists(&root, "vett/fix-login").await.unwrap());
    assert_eq!(
        git_out(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "vett/fix-login"
    );

    vcs.remove_worktree(&root, &wt, false).await.unwrap();
    assert!(!wt.exists());
    vcs.remove_worktree(&root, &wt, false)
        .await
        .expect("removing a removed worktree is fine");
    vcs.delete_branch(&root, "vett/fix-login").await.unwrap();
    assert!(!vcs.branch_exists(&root, "vett/fix-login").await.unwrap());
    vcs.delete_branch(&root, "vett/fix-login")
        .await
        .expect("deleting a missing branch is fine");
}

#[tokio::test]
async fn existing_branch_or_path_is_a_conflict_and_leaves_nothing() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    git(&root, &["branch", "taken"]);

    let err = vcs
        .create_worktree(&root, &base.join("a"), "taken", "main")
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Conflict, "{err:?}");
    assert!(!base.join("a").exists());

    std::fs::create_dir(base.join("occupied")).unwrap();
    std::fs::write(base.join("occupied/file"), "x").unwrap();
    let err = vcs
        .create_worktree(&root, &base.join("occupied"), "fresh", "main")
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Conflict, "{err:?}");
    assert!(!vcs.branch_exists(&root, "fresh").await.unwrap());
}

#[tokio::test]
async fn missing_base_is_not_found() {
    let (tmp, root) = repo();
    let err = GitVcs::new("git")
        .create_worktree(&root, &tmp.path().join("x"), "x", "no-such-base")
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::NotFound, "{err:?}");
    assert!(err.message.contains("no-such-base"));
}

#[tokio::test]
async fn dirty_worktree_needs_force() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let wt = std::fs::canonicalize(tmp.path()).unwrap().join("wt");
    vcs.create_worktree(&root, &wt, "vett/dirty", "main")
        .await
        .unwrap();
    std::fs::write(wt.join("new.txt"), "untracked\n").unwrap();

    let err = vcs.remove_worktree(&root, &wt, false).await.unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Conflict, "{err:?}");
    assert!(err.hint.as_deref().unwrap().contains("--force"));
    assert!(wt.exists());

    vcs.remove_worktree(&root, &wt, true).await.unwrap();
    assert!(!wt.exists());
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-vcs-git`
Expected: compile errors — no method `branch_exists`, `create_worktree`, `remove_worktree`, `delete_branch`.

- [ ] **Step 3: Extend the port**

In `crates/vett-core/src/ports.rs`, replace the `Vcs` trait with:

```rust
#[async_trait]
pub trait Vcs: Send + Sync {
    /// Fails with `PortErrorKind::NotFound` when `path` is not inside a git repository.
    async fn discover(&self, path: &Path) -> Result<RepoInfo, PortError>;
    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError>;
    /// Whether the local branch `branch` exists in the repository at `root`.
    async fn branch_exists(&self, root: &Path, branch: &str) -> Result<bool, PortError>;
    /// Creates `branch` from `base` and checks it out in a new worktree at `path`, creating
    /// missing parent directories. `Conflict` when the branch or a non-empty `path` already
    /// exists, `NotFound` when `base` does not exist. On failure nothing is left behind.
    async fn create_worktree(
        &self,
        root: &Path,
        path: &Path,
        branch: &str,
        base: &str,
    ) -> Result<(), PortError>;
    /// Removes the worktree at `path`. `Conflict` when it has local changes and `force` is
    /// false. Succeeds when `path` is not a worktree (any more).
    async fn remove_worktree(&self, root: &Path, path: &Path, force: bool)
    -> Result<(), PortError>;
    /// Force-deletes the local branch. Succeeds when it does not exist.
    async fn delete_branch(&self, root: &Path, branch: &str) -> Result<(), PortError>;
}
```

- [ ] **Step 4: Implement it in `GitVcs`**

Add to the `impl Vcs for GitVcs` block in `crates/adapters/vett-vcs-git/src/lib.rs`:

```rust
    async fn branch_exists(&self, root: &Path, branch: &str) -> Result<bool, PortError> {
        let refname = format!("refs/heads/{branch}");
        let out = self
            .git(root, &["rev-parse", "--verify", "--quiet", &refname])
            .await?;
        Ok(out.success())
    }

    async fn create_worktree(
        &self,
        root: &Path,
        path: &Path,
        branch: &str,
        base: &str,
    ) -> Result<(), PortError> {
        if self.branch_exists(root, branch).await? {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("branch `{branch}` already exists"),
            )
            .with_hint("pick another task name, or delete the branch with `git branch -D`"));
        }
        let occupied = std::fs::read_dir(path).is_ok_and(|mut d| d.next().is_some());
        if occupied {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("{} already exists and is not empty", path.display()),
            )
            .with_hint("pick another task name, or remove that directory"));
        }
        let base_commit = format!("{base}^{{commit}}");
        if !self
            .git(root, &["rev-parse", "--verify", "--quiet", &base_commit])
            .await?
            .success()
        {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("base `{base}` does not exist in {}", root.display()),
            )
            .with_hint("pass an existing branch, tag or commit as the base"));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                PortError::internal(format!("cannot create {}: {e}", parent.display()))
            })?;
        }
        let path_str = path_arg(path)?;
        let out = self
            .git(root, &["worktree", "add", "-q", "-b", branch, path_str, base])
            .await?;
        if !out.success() {
            // `worktree add` may have created the branch before failing.
            let _ = self.delete_branch(root, branch).await;
            return Err(PortError::internal(format!(
                "git worktree add failed: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    async fn remove_worktree(
        &self,
        root: &Path,
        path: &Path,
        force: bool,
    ) -> Result<(), PortError> {
        let known = self
            .list_worktrees(root)
            .await?
            .iter()
            .any(|e| e.path == path);
        if !known {
            return Ok(());
        }
        let path_str = path_arg(path)?;
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(path_str);
        let out = self.git(root, &args).await?;
        if out.success() {
            return Ok(());
        }
        let stderr = out.stderr.trim();
        if stderr.contains("contains modified or untracked files") || stderr.contains("is dirty") {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("worktree {} has local changes", path.display()),
            )
            .with_hint("commit or stash the changes, or pass --force to discard them"));
        }
        Err(PortError::internal(format!(
            "git worktree remove failed: {stderr}"
        )))
    }

    async fn delete_branch(&self, root: &Path, branch: &str) -> Result<(), PortError> {
        if !self.branch_exists(root, branch).await? {
            return Ok(());
        }
        let out = self.git(root, &["branch", "-D", branch]).await?;
        if out.success() {
            Ok(())
        } else {
            Err(PortError::internal(format!(
                "git branch -D {branch} failed: {}",
                out.stderr.trim()
            )))
        }
    }
```

And at the bottom of the file (outside the impl):

```rust
fn path_arg(path: &Path) -> Result<&str, PortError> {
    path.to_str().ok_or_else(|| {
        PortError::new(
            PortErrorKind::Invalid,
            format!("{} is not valid UTF-8", path.display()),
        )
    })
}
```

`list_worktrees` reports canonical paths; callers always pass paths under vett's data directory, which `Paths` already canonicalizes, so the `e.path == path` comparison holds. (M1 carry-forward "canonicalize roots for the managed flag" is handled in Task 5.)

- [ ] **Step 5: Run the git tests and confirm they pass**

Run: `justrust test -p vett-vcs-git`
Expected: PASS, including the four new tests.

- [ ] **Step 6: Write the failing fake test**

`crates/vett-testkit/tests/fake_vcs.rs`:

```rust
use std::path::{Path, PathBuf};

use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::Vcs;
use vett_testkit::fakes::FakeVcs;

#[tokio::test]
async fn fake_vcs_tracks_branches_and_worktrees() {
    let vcs = FakeVcs::default();
    let root = Path::new("/src/widget");
    let wt = Path::new("/data/worktrees/widget/a");
    vcs.add_branch("/src/widget", "main");

    vcs.create_worktree(root, wt, "vett/a", "main").await.unwrap();
    assert!(vcs.branch_exists(root, "vett/a").await.unwrap());
    assert_eq!(vcs.worktree_paths("/src/widget"), vec![PathBuf::from(wt)]);
    let listed = vcs.list_worktrees(root).await.unwrap();
    assert_eq!(listed[0].branch.as_deref(), Some("vett/a"));

    let again = vcs.create_worktree(root, wt, "vett/b", "main").await.unwrap_err();
    assert_eq!(again.kind, PortErrorKind::Conflict);
    let taken = vcs
        .create_worktree(root, Path::new("/x"), "vett/a", "main")
        .await
        .unwrap_err();
    assert_eq!(taken.kind, PortErrorKind::Conflict);
    let no_base = vcs
        .create_worktree(root, Path::new("/y"), "vett/y", "nope")
        .await
        .unwrap_err();
    assert_eq!(no_base.kind, PortErrorKind::NotFound);

    vcs.set_dirty("/data/worktrees/widget/a");
    let dirty = vcs.remove_worktree(root, wt, false).await.unwrap_err();
    assert_eq!(dirty.kind, PortErrorKind::Conflict);
    vcs.remove_worktree(root, wt, true).await.unwrap();
    assert!(vcs.worktree_paths("/src/widget").is_empty());
    vcs.delete_branch(root, "vett/a").await.unwrap();
    assert_eq!(vcs.branches("/src/widget"), vec!["main".to_string()]);

    vcs.fail_next_create(PortError::internal("disk full"));
    let err = vcs
        .create_worktree(root, Path::new("/z"), "vett/z", "main")
        .await
        .unwrap_err();
    assert_eq!(err.message, "disk full");
    vcs.create_worktree(root, Path::new("/z"), "vett/z", "main")
        .await
        .expect("the failure is one-shot");
}
```

- [ ] **Step 7: Implement the fake**

In `crates/vett-testkit/src/fakes.rs`, replace `FakeVcs` (struct, inherent impl and `impl Vcs`) with:

```rust
#[derive(Default)]
pub struct FakeVcs {
    repos: Mutex<Vec<(PathBuf, RepoInfo)>>,
    worktrees: Mutex<HashMap<PathBuf, Result<Vec<WorktreeEntry>, PortError>>>,
    branches: Mutex<HashMap<PathBuf, Vec<String>>>,
    dirty: Mutex<Vec<PathBuf>>,
    fail_next_create: Mutex<Option<PortError>>,
}

impl FakeVcs {
    /// Any path under `dir` discovers `info`. The repository starts with its default branch.
    pub fn add_repo(&self, dir: &str, info: RepoInfo) {
        self.add_branch(dir, &info.default_branch);
        self.repos.lock().unwrap().push((PathBuf::from(dir), info));
    }
    pub fn set_worktrees(&self, root: &str, entries: Vec<WorktreeEntry>) {
        self.worktrees
            .lock()
            .unwrap()
            .insert(PathBuf::from(root), Ok(entries));
    }
    pub fn fail_worktrees(&self, root: &str, error: PortError) {
        self.worktrees
            .lock()
            .unwrap()
            .insert(PathBuf::from(root), Err(error));
    }
    pub fn add_branch(&self, root: &str, branch: &str) {
        let mut branches = self.branches.lock().unwrap();
        let list = branches.entry(PathBuf::from(root)).or_default();
        if !list.iter().any(|b| b == branch) {
            list.push(branch.to_string());
        }
    }
    pub fn branches(&self, root: &str) -> Vec<String> {
        self.branches
            .lock()
            .unwrap()
            .get(Path::new(root))
            .cloned()
            .unwrap_or_default()
    }
    pub fn worktree_paths(&self, root: &str) -> Vec<PathBuf> {
        match self.worktrees.lock().unwrap().get(Path::new(root)) {
            Some(Ok(entries)) => entries.iter().map(|e| e.path.clone()).collect(),
            _ => Vec::new(),
        }
    }
    /// The next `create_worktree` fails with `error` and changes nothing.
    pub fn fail_next_create(&self, error: PortError) {
        *self.fail_next_create.lock().unwrap() = Some(error);
    }
    /// `remove_worktree(path, force = false)` fails with `Conflict`.
    pub fn set_dirty(&self, path: &str) {
        self.dirty.lock().unwrap().push(PathBuf::from(path));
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
                PortError::new(
                    PortErrorKind::NotFound,
                    format!("{} is not inside a git repository", path.display()),
                )
            })
    }

    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError> {
        self.worktrees
            .lock()
            .unwrap()
            .get(root)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()))
    }

    async fn branch_exists(&self, root: &Path, branch: &str) -> Result<bool, PortError> {
        Ok(self
            .branches
            .lock()
            .unwrap()
            .get(root)
            .is_some_and(|list| list.iter().any(|b| b == branch)))
    }

    async fn create_worktree(
        &self,
        root: &Path,
        path: &Path,
        branch: &str,
        base: &str,
    ) -> Result<(), PortError> {
        if let Some(error) = self.fail_next_create.lock().unwrap().take() {
            return Err(error);
        }
        let mut branches = self.branches.lock().unwrap();
        let list = branches.entry(root.to_path_buf()).or_default();
        if list.iter().any(|b| b == branch) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("branch `{branch}` already exists"),
            ));
        }
        if !list.iter().any(|b| b == base) {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("base `{base}` does not exist"),
            ));
        }
        let mut worktrees = self.worktrees.lock().unwrap();
        let entries = worktrees
            .entry(root.to_path_buf())
            .or_insert_with(|| Ok(Vec::new()))
            .as_mut()
            .map_err(|e| e.clone())?;
        if entries.iter().any(|e| e.path == path) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("{} already exists", path.display()),
            ));
        }
        list.push(branch.to_string());
        entries.push(WorktreeEntry {
            path: path.to_path_buf(),
            branch: Some(branch.to_string()),
            head: "0000000".to_string(),
            detached: false,
            bare: false,
        });
        Ok(())
    }

    async fn remove_worktree(
        &self,
        root: &Path,
        path: &Path,
        force: bool,
    ) -> Result<(), PortError> {
        if !force && self.dirty.lock().unwrap().iter().any(|d| d == path) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("worktree {} has local changes", path.display()),
            )
            .with_hint("commit or stash the changes, or pass --force to discard them"));
        }
        if let Some(Ok(entries)) = self.worktrees.lock().unwrap().get_mut(root) {
            entries.retain(|e| e.path != path);
        }
        Ok(())
    }

    async fn delete_branch(&self, root: &Path, branch: &str) -> Result<(), PortError> {
        if let Some(list) = self.branches.lock().unwrap().get_mut(root) {
            list.retain(|b| b != branch);
        }
        Ok(())
    }
}
```

Note `add_repo` now also registers the default branch; M1 tests that call `add_repo` are unaffected.

- [ ] **Step 8: Run everything and confirm it passes**

Run: `justrust test -p vett-testkit -p vett-vcs-git -p vett-core`
Expected: PASS. If `crates/vett-core/tests/services.rs` defines its own `Vcs` impl, it fails to compile until it delegates the four new methods to the inner fake; add those delegations.

- [ ] **Step 9: Commit**

```bash
git add crates/vett-core/src/ports.rs crates/adapters/vett-vcs-git crates/vett-testkit crates/vett-core/tests
git commit -m "feat(vcs): create and remove worktrees, delete branches"
```

---

### Task 4: Persist tasks

**Files:**
- Modify: `crates/vett-core/src/ports.rs` (new `TaskStore`)
- Modify: `crates/adapters/vett-store-sqlite/src/lib.rs` (migration 2, `impl TaskStore`)
- Modify: `crates/vett-testkit/src/fakes.rs` (`impl TaskStore for MemStore`; `MemStore::delete_project` refuses while tasks exist)
- Modify: `crates/vett-testkit/src/contract.rs` (`task_store_contract`), `crates/vett-testkit/src/builders.rs` (`task`)
- Test: `crates/adapters/vett-store-sqlite/tests/store.rs`, `crates/vett-testkit/tests/mem_store.rs` (append)

**Interfaces:**
- Consumes: `Task`, `TaskStatus`, `TaskKind`, `TaskOwner` (Task 2).
- Produces:
  - `trait TaskStore: Send + Sync` with:
    - `async fn insert_task(&self, task: &Task) -> Result<(), PortError>` — `Conflict` on a duplicate id or `(project, slug)`.
    - `async fn update_task(&self, task: &Task) -> Result<bool, PortError>` — replaces every mutable field (`kind`, `owner`, `owned_paths`, `status`, `updated_at`) of the row with `task.id`; returns whether it existed.
    - `async fn get_task(&self, id: TaskId) -> Result<Option<Task>, PortError>`
    - `async fn list_tasks(&self, project: Option<ProjectId>) -> Result<Vec<Task>, PortError>` — oldest `created_at` first, then slug.
  - `Store::delete_project` now fails with `Conflict` when tasks still reference the project (both stores).
  - `vett_testkit::builders::task(n: u128, project: &Project, slug: &str) -> Task` (status `Planned`, base `main`, worktree `/data/worktrees/<project.name>/<slug>`, created/updated `2026-11-26T12:00:00Z`).
  - `vett_testkit::contract::task_store_contract<S: Store + TaskStore + 'static>(make: impl Fn() -> Arc<S>)`.

- [ ] **Step 1: Write the contract (the failing test)**

Append to `crates/vett-testkit/src/builders.rs`:

```rust
pub fn task(n: u128, project: &Project, slug: &str) -> vett_core::task::Task {
    use vett_core::task::{Task, TaskKind, TaskStatus};
    Task {
        id: vett_core::ids::TaskId(Uuid::from_u128(n)),
        project: project.id,
        name: slug.replace('-', " "),
        slug: slug.to_string(),
        kind: TaskKind::Dev,
        owner: None,
        branch: format!("vett/{slug}"),
        base: "main".to_string(),
        worktree: PathBuf::from(format!("/data/worktrees/{}/{slug}", project.name)),
        owned_paths: Vec::new(),
        status: TaskStatus::Planned,
        created_at: ts("2026-11-26T12:00:00Z"),
        updated_at: ts("2026-11-26T12:00:00Z"),
    }
}
```

Append to `crates/vett-testkit/src/contract.rs`:

```rust
use vett_core::ports::TaskStore;
use vett_core::task::{TaskOwner, TaskStatus};

use crate::builders::task;

/// Behaviour every `TaskStore` must have. `make` returns an empty store.
pub async fn task_store_contract<S: Store + TaskStore + 'static>(make: impl Fn() -> Arc<S>) {
    tasks_round_trip(&*make()).await;
    task_slugs_are_unique_per_project(&*make()).await;
    projects_with_tasks_cannot_be_deleted(&*make()).await;
}

async fn tasks_round_trip<S: Store + TaskStore>(store: &S) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    let gadget = project(2, "gadget", "/src/gadget", "acme/gadget");
    store.insert_project(&widget).await.unwrap();
    store.insert_project(&gadget).await.unwrap();

    let mut a = task(10, &widget, "a");
    a.owned_paths = vec!["src/**".into(), "Cargo.toml".into()];
    a.owner = Some(TaskOwner::Human {
        login: "octocat".into(),
    });
    let mut b = task(11, &widget, "b");
    b.created_at = ts("2026-11-26T13:00:00Z");
    let c = task(12, &gadget, "c");
    for t in [&b, &a, &c] {
        store.insert_task(t).await.unwrap();
    }

    assert_eq!(store.get_task(a.id).await.unwrap(), Some(a.clone()));
    assert_eq!(
        store.list_tasks(Some(widget.id)).await.unwrap(),
        vec![a.clone(), b.clone()]
    );
    assert_eq!(store.list_tasks(None).await.unwrap().len(), 3);

    a.status = TaskStatus::Claimed;
    a.owner = Some(TaskOwner::Agent);
    a.owned_paths.clear();
    a.updated_at = ts("2026-11-26T14:00:00Z");
    assert!(store.update_task(&a).await.unwrap());
    assert_eq!(store.get_task(a.id).await.unwrap(), Some(a.clone()));

    let ghost = task(99, &widget, "ghost");
    assert!(!store.update_task(&ghost).await.unwrap());
    assert_eq!(store.get_task(ghost.id).await.unwrap(), None);
}

async fn task_slugs_are_unique_per_project<S: Store + TaskStore>(store: &S) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    let gadget = project(2, "gadget", "/src/gadget", "acme/gadget");
    store.insert_project(&widget).await.unwrap();
    store.insert_project(&gadget).await.unwrap();
    store.insert_task(&task(10, &widget, "a")).await.unwrap();

    let same_slug = store.insert_task(&task(11, &widget, "a")).await.unwrap_err();
    assert_eq!(same_slug.kind, PortErrorKind::Conflict);
    let same_id = store.insert_task(&task(10, &gadget, "z")).await.unwrap_err();
    assert_eq!(same_id.kind, PortErrorKind::Conflict);
    store
        .insert_task(&task(12, &gadget, "a"))
        .await
        .expect("the same slug in another project is fine");
}

async fn projects_with_tasks_cannot_be_deleted<S: Store + TaskStore>(store: &S) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    store.insert_project(&widget).await.unwrap();
    store.insert_task(&task(10, &widget, "a")).await.unwrap();
    let err = store.delete_project(widget.id).await.unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Conflict);
    assert!(store.get_project(widget.id).await.unwrap().is_some());
}
```

Append to `crates/vett-testkit/tests/mem_store.rs`:

```rust
#[tokio::test]
async fn mem_store_satisfies_task_store_contract() {
    vett_testkit::contract::task_store_contract(|| Arc::new(MemStore::default())).await;
}
```

Append to `crates/adapters/vett-store-sqlite/tests/store.rs`:

```rust
#[tokio::test]
async fn sqlite_store_satisfies_task_store_contract() {
    vett_testkit::contract::task_store_contract(|| Arc::new(SqliteStore::open_in_memory().unwrap()))
        .await;
}

#[tokio::test]
async fn version_1_databases_are_migrated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trd.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE,
            root TEXT NOT NULL UNIQUE, owner TEXT NOT NULL, repo TEXT NOT NULL,
            default_branch TEXT NOT NULL, registered_at TEXT NOT NULL);
         CREATE TABLE events (seq INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL,
            kind TEXT NOT NULL, project_id TEXT, payload TEXT NOT NULL);
         PRAGMA user_version = 1;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    use vett_core::ports::TaskStore;
    assert!(store.list_tasks(None).await.unwrap().is_empty());
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-testkit -p vett-store-sqlite`
Expected: compile errors — no trait `TaskStore`.

- [ ] **Step 3: Add the port**

Append to `crates/vett-core/src/ports.rs` (and add `use crate::ids::TaskId; use crate::task::Task;` — extend the existing `use crate::ids::ProjectId;` to `use crate::ids::{ProjectId, TaskId};`):

```rust
#[async_trait]
pub trait TaskStore: Send + Sync {
    /// `Conflict` when the id, or the slug within the project, is already used.
    async fn insert_task(&self, task: &Task) -> Result<(), PortError>;
    /// Replaces the mutable fields of the task with `task.id`. Returns whether it existed.
    async fn update_task(&self, task: &Task) -> Result<bool, PortError>;
    async fn get_task(&self, id: TaskId) -> Result<Option<Task>, PortError>;
    /// Oldest first (by `created_at`, then slug); all projects when `project` is `None`.
    async fn list_tasks(&self, project: Option<ProjectId>) -> Result<Vec<Task>, PortError>;
}
```

Also change the doc comment on `Store::delete_project` to: `/// Returns whether a project was deleted. Conflict while tasks still belong to it.`

- [ ] **Step 4: Implement it in `MemStore`**

In `crates/vett-testkit/src/fakes.rs`, add a field `tasks: Mutex<Vec<vett_core::task::Task>>` to `MemStore`, change `delete_project` to:

```rust
    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        if self.tasks.lock().unwrap().iter().any(|t| t.project == id) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                "the project still has tasks",
            ));
        }
        let mut projects = self.projects.lock().unwrap();
        let before = projects.len();
        projects.retain(|p| p.id != id);
        Ok(projects.len() < before)
    }
```

(keep whatever the M1 body did after the new guard — the retain logic above is that body), and add:

```rust
#[async_trait]
impl vett_core::ports::TaskStore for MemStore {
    async fn insert_task(&self, task: &vett_core::task::Task) -> Result<(), PortError> {
        let mut tasks = self.tasks.lock().unwrap();
        if tasks
            .iter()
            .any(|t| t.id == task.id || (t.project == task.project && t.slug == task.slug))
        {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("task `{}` already exists", task.slug),
            ));
        }
        tasks.push(task.clone());
        Ok(())
    }

    async fn update_task(&self, task: &vett_core::task::Task) -> Result<bool, PortError> {
        let mut tasks = self.tasks.lock().unwrap();
        let Some(stored) = tasks.iter_mut().find(|t| t.id == task.id) else {
            return Ok(false);
        };
        stored.kind = task.kind;
        stored.owner.clone_from(&task.owner);
        stored.owned_paths.clone_from(&task.owned_paths);
        stored.status = task.status;
        stored.updated_at = task.updated_at;
        Ok(true)
    }

    async fn get_task(
        &self,
        id: vett_core::ids::TaskId,
    ) -> Result<Option<vett_core::task::Task>, PortError> {
        Ok(self.tasks.lock().unwrap().iter().find(|t| t.id == id).cloned())
    }

    async fn list_tasks(
        &self,
        project: Option<ProjectId>,
    ) -> Result<Vec<vett_core::task::Task>, PortError> {
        let mut tasks: Vec<_> = self
            .tasks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| project.is_none_or(|p| t.project == p))
            .cloned()
            .collect();
        tasks.sort_by(|a, b| (a.created_at, &a.slug).cmp(&(b.created_at, &b.slug)));
        Ok(tasks)
    }
}
```

Move the `vett_core::…` paths into the file's `use` block if clippy's `pedantic` lints or the existing style prefer it.

- [ ] **Step 5: Implement it in `SqliteStore`**

In `crates/adapters/vett-store-sqlite/src/lib.rs`, turn `MIGRATIONS` into a two-element array by adding this second string after the first:

```rust
    r"
CREATE TABLE tasks (
    id          TEXT PRIMARY KEY,
    project_id  TEXT NOT NULL REFERENCES projects(id),
    name        TEXT NOT NULL,
    slug        TEXT NOT NULL,
    kind        TEXT NOT NULL,
    owner       TEXT,
    branch      TEXT NOT NULL,
    base        TEXT NOT NULL,
    worktree    TEXT NOT NULL,
    owned_paths TEXT NOT NULL,
    status      TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    UNIQUE (project_id, slug)
);
",
```

`foreign_keys` is already `ON` for file databases; also turn it on in `open_in_memory` (add `conn.pragma_update(None, "foreign_keys", "ON")` before `Self::init`) so the contract holds for both. A foreign-key violation is a `ConstraintViolation`, which `sql_err` already maps to `Conflict`; give `delete_project` a clear message instead of SQLite's text:

```rust
    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        self.call(move |c| {
            let tasks: i64 = c
                .query_row(
                    "SELECT COUNT(*) FROM tasks WHERE project_id = ?1",
                    [id.to_string()],
                    |r| r.get(0),
                )
                .map_err(|e| sql_err(&e))?;
            if tasks > 0 {
                return Err(PortError::new(
                    PortErrorKind::Conflict,
                    "the project still has tasks",
                ));
            }
            Ok(
                c.execute("DELETE FROM projects WHERE id = ?1", [id.to_string()])
                    .map_err(|e| sql_err(&e))?
                    > 0,
            )
        })
        .await
    }
```

Add the task mapping and impl:

```rust
const TASK_COLUMNS: &str = "id, project_id, name, slug, kind, owner, branch, base, worktree, \
                            owned_paths, status, created_at, updated_at";

struct RawTask([String; 13], Option<String>);

fn raw_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawTask> {
    Ok(RawTask(
        [
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            String::new(),
            row.get(6)?,
            row.get(7)?,
            row.get(8)?,
            row.get(9)?,
            row.get(10)?,
            row.get(11)?,
            row.get(12)?,
        ],
        row.get(5)?,
    ))
}

impl RawTask {
    fn into_task(self) -> Result<Task, PortError> {
        let RawTask(
            [id, project, name, slug, kind, _, branch, base, worktree, owned, status, created, updated],
            owner,
        ) = self;
        Ok(Task {
            id: id.parse::<TaskId>().map_err(corrupt)?,
            project: project.parse::<ProjectId>().map_err(corrupt)?,
            name,
            slug,
            kind: TaskKind::parse(&kind).ok_or_else(|| corrupt(format!("task kind {kind}")))?,
            owner: owner
                .map(|o| serde_json::from_str::<TaskOwner>(&o))
                .transpose()
                .map_err(corrupt)?,
            branch,
            base,
            worktree: PathBuf::from(worktree),
            owned_paths: serde_json::from_str(&owned).map_err(corrupt)?,
            status: TaskStatus::parse(&status)
                .ok_or_else(|| corrupt(format!("task status {status}")))?,
            created_at: created.parse::<Timestamp>().map_err(corrupt)?,
            updated_at: updated.parse::<Timestamp>().map_err(corrupt)?,
        })
    }
}

fn json_text<T: serde::Serialize>(value: &T) -> Result<String, PortError> {
    serde_json::to_string(value).map_err(|e| PortError::internal(e.to_string()))
}

#[async_trait]
impl TaskStore for SqliteStore {
    async fn insert_task(&self, task: &Task) -> Result<(), PortError> {
        let t = task.clone();
        self.call(move |c| {
            let worktree = t.worktree.to_str().ok_or_else(|| {
                PortError::new(PortErrorKind::Invalid, "worktree path is not valid UTF-8")
            })?;
            c.execute(
                &format!(
                    "INSERT INTO tasks ({TASK_COLUMNS}) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"
                ),
                params![
                    t.id.to_string(),
                    t.project.to_string(),
                    t.name,
                    t.slug,
                    t.kind.as_str(),
                    t.owner.as_ref().map(json_text).transpose()?,
                    t.branch,
                    t.base,
                    worktree,
                    json_text(&t.owned_paths)?,
                    t.status.as_str(),
                    t.created_at.to_string(),
                    t.updated_at.to_string(),
                ],
            )
            .map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }

    async fn update_task(&self, task: &Task) -> Result<bool, PortError> {
        let t = task.clone();
        self.call(move |c| {
            Ok(c.execute(
                "UPDATE tasks SET kind = ?2, owner = ?3, owned_paths = ?4, status = ?5, \
                 updated_at = ?6 WHERE id = ?1",
                params![
                    t.id.to_string(),
                    t.kind.as_str(),
                    t.owner.as_ref().map(json_text).transpose()?,
                    json_text(&t.owned_paths)?,
                    t.status.as_str(),
                    t.updated_at.to_string(),
                ],
            )
            .map_err(|e| sql_err(&e))?
                > 0)
        })
        .await
    }

    async fn get_task(&self, id: TaskId) -> Result<Option<Task>, PortError> {
        self.call(move |c| {
            c.query_row(
                &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1"),
                [id.to_string()],
                raw_task,
            )
            .optional()
            .map_err(|e| sql_err(&e))?
            .map(RawTask::into_task)
            .transpose()
        })
        .await
    }

    async fn list_tasks(&self, project: Option<ProjectId>) -> Result<Vec<Task>, PortError> {
        self.call(move |c| {
            let mut stmt = c
                .prepare(&format!(
                    "SELECT {TASK_COLUMNS} FROM tasks \
                     WHERE ?1 IS NULL OR project_id = ?1 ORDER BY created_at, slug"
                ))
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map([project.map(|p| p.to_string())], raw_task)
                .map_err(|e| sql_err(&e))?;
            rows.map(|r| r.map_err(|e| sql_err(&e)).and_then(RawTask::into_task))
                .collect()
        })
        .await
    }
}
```

Imports to add: `vett_core::ids::TaskId`, `vett_core::ports::TaskStore`, `vett_core::task::{Task, TaskKind, TaskOwner, TaskStatus}`; add `serde.workspace = true` to `[dependencies]` of `crates/adapters/vett-store-sqlite/Cargo.toml` for the `json_text` bound. `created_at` sorts correctly as text because jiff `Timestamp` displays as fixed-width RFC 3339 UTC (`…Z`); if a test shows otherwise, store and sort by `created_at` as Unix milliseconds instead.

- [ ] **Step 6: Run the tests and confirm they pass**

Run: `justrust test -p vett-testkit -p vett-store-sqlite`
Expected: PASS — both stores pass `store_contract` and `task_store_contract`; `version_1_databases_are_migrated` passes; `newer_schema_is_refused` still passes.

- [ ] **Step 7: Commit**

```bash
git add crates/vett-core/src/ports.rs crates/adapters/vett-store-sqlite crates/vett-testkit
git commit -m "feat(store): persist tasks"
```

---

### Task 5: TaskService

**Files:**
- Create: `crates/vett-core/src/services/tasks.rs`
- Modify: `crates/vett-core/src/services/mod.rs` (`pub mod tasks;`)
- Modify: `crates/vett-core/src/services/worktrees.rs` (managed flag via canonical root — M1 carry-forward)
- Test: `crates/vett-core/tests/tasks.rs`

**Interfaces:**
- Consumes: `Store`, `TaskStore`, `Vcs` (Tasks 3–4), `Clock`, `IdGen`, `EventLog`, `slugify`, `branch_for`, `Task::move_to` (Task 2).
- Produces:
  - `pub struct NewTask { pub project: ProjectId, pub name: String, pub kind: TaskKind, pub base: Option<String>, pub owned_paths: Vec<String> }`
  - `pub struct TaskService` with:
    - `TaskService::new(store: Arc<dyn Store>, tasks: Arc<dyn TaskStore>, vcs: Arc<dyn Vcs>, clock: Arc<dyn Clock>, ids: Arc<dyn IdGen>, events: Arc<EventLog>, worktree_root: PathBuf) -> Self` (`worktree_root` = `Paths::managed_worktrees()`).
    - `async fn create(&self, new: NewTask) -> CoreResult<Task>`
    - `async fn list(&self, project: Option<ProjectId>) -> CoreResult<Vec<Task>>`
    - `async fn get(&self, id: TaskId) -> CoreResult<Task>` — `NotFound { what: "task <id>" }`.
    - `async fn resolve(&self, project: Option<ProjectId>, key: &str) -> CoreResult<Task>` — `key` is a task id, or a slug (unique within `project` when given, or across all projects); an ambiguous slug is `Invalid` with hint "add --project".
    - `async fn abandon(&self, id: TaskId, remove_worktree: bool, force: bool) -> CoreResult<Task>`
  - Events: `worktree.created` `{task, path, branch}`, `task.created` (payload = the task), `task.updated` `{task, from, to}`, `worktree.removed` `{task, path}`; all carry `project`.

- [ ] **Step 1: Write the failing tests**

`crates/vett-core/tests/tasks.rs`:

```rust
use std::path::PathBuf;
use std::sync::Arc;

use vett_core::error::{CoreError, PortError, PortErrorKind};
use vett_core::event::EventKind;
use vett_core::ids::ProjectId;
use vett_core::ports::{Store, TaskStore};
use vett_core::services::events::EventLog;
use vett_core::services::tasks::{NewTask, TaskService};
use vett_core::task::{TaskKind, TaskStatus};
use vett_testkit::builders::{project, repo_info};
use vett_testkit::fakes::{FakeVcs, FixedClock, MemStore, RecordingPublisher, SeqIds};

struct Harness {
    store: Arc<MemStore>,
    vcs: Arc<FakeVcs>,
    publisher: Arc<RecordingPublisher>,
    tasks: TaskService,
    widget: ProjectId,
}

async fn harness() -> Harness {
    let store = Arc::new(MemStore::default());
    let vcs = Arc::new(FakeVcs::default());
    vcs.add_repo("/src/widget", repo_info("/src/widget", Some("acme/widget")));
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    store.insert_project(&widget).await.unwrap();
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(store.clone(), clock.clone(), publisher.clone()));
    let tasks = TaskService::new(
        store.clone(),
        store.clone(),
        vcs.clone(),
        clock,
        Arc::new(SeqIds::default()),
        events,
        PathBuf::from("/data/worktrees"),
    );
    Harness {
        store,
        vcs,
        publisher,
        tasks,
        widget: widget.id,
    }
}

fn new(project: ProjectId, name: &str) -> NewTask {
    NewTask {
        project,
        name: name.to_string(),
        kind: TaskKind::Dev,
        base: None,
        owned_paths: vec!["src/login/**".into()],
    }
}

#[tokio::test]
async fn create_makes_branch_worktree_row_and_events() {
    let h = harness().await;
    let task = h.tasks.create(new(h.widget, "Fix the Login page")).await.unwrap();

    assert_eq!(task.slug, "fix-the-login-page");
    assert_eq!(task.branch, "vett/fix-the-login-page");
    assert_eq!(task.base, "main", "defaults to the project's default branch");
    assert_eq!(
        task.worktree,
        PathBuf::from("/data/worktrees/widget/fix-the-login-page")
    );
    assert_eq!(task.status, TaskStatus::Planned);
    assert_eq!(h.vcs.worktree_paths("/src/widget"), vec![task.worktree.clone()]);
    assert_eq!(h.store.get_task(task.id).await.unwrap(), Some(task.clone()));

    let kinds: Vec<EventKind> = h.publisher.events().iter().map(|e| e.kind).collect();
    assert_eq!(kinds, vec![EventKind::WorktreeCreated, EventKind::TaskCreated]);
    let created = &h.publisher.events()[1];
    assert_eq!(created.project, Some(h.widget));
    assert_eq!(created.payload["slug"], "fix-the-login-page");
}

#[tokio::test]
async fn duplicate_slug_is_a_conflict() {
    let h = harness().await;
    h.tasks.create(new(h.widget, "fix login")).await.unwrap();
    let err = h.tasks.create(new(h.widget, "Fix  Login!")).await.unwrap_err();
    match err {
        CoreError::Conflict { message, hint } => {
            assert!(message.contains("fix-login"), "{message}");
            assert!(hint.is_some());
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(h.vcs.worktree_paths("/src/widget").len(), 1);
}

#[tokio::test]
async fn existing_branch_is_a_conflict_and_creates_nothing() {
    let h = harness().await;
    h.vcs.add_branch("/src/widget", "vett/fix-login");
    let err = h.tasks.create(new(h.widget, "fix login")).await.unwrap_err();
    assert!(
        matches!(&err, CoreError::Port(p) if p.kind == PortErrorKind::Conflict),
        "{err:?}"
    );
    assert!(h.store.list_tasks(None).await.unwrap().is_empty());
    assert!(h.vcs.worktree_paths("/src/widget").is_empty());
    assert!(h.publisher.events().is_empty());
}

/// A store whose task insert always fails, to exercise rollback.
struct FailingTasks(Arc<MemStore>);

#[async_trait::async_trait]
impl TaskStore for FailingTasks {
    async fn insert_task(&self, _: &vett_core::task::Task) -> Result<(), PortError> {
        Err(PortError::internal("disk full"))
    }
    async fn update_task(&self, t: &vett_core::task::Task) -> Result<bool, PortError> {
        self.0.update_task(t).await
    }
    async fn get_task(
        &self,
        id: vett_core::ids::TaskId,
    ) -> Result<Option<vett_core::task::Task>, PortError> {
        self.0.get_task(id).await
    }
    async fn list_tasks(
        &self,
        p: Option<ProjectId>,
    ) -> Result<Vec<vett_core::task::Task>, PortError> {
        self.0.list_tasks(p).await
    }
}

#[tokio::test]
async fn failed_insert_rolls_back_worktree_and_branch() {
    let h = harness().await;
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let tasks = TaskService::new(
        h.store.clone(),
        Arc::new(FailingTasks(h.store.clone())),
        h.vcs.clone(),
        clock.clone(),
        Arc::new(SeqIds::default()),
        Arc::new(EventLog::new(h.store.clone(), clock, publisher.clone())),
        PathBuf::from("/data/worktrees"),
    );
    let err = tasks.create(new(h.widget, "fix login")).await.unwrap_err();
    assert!(err.to_string().contains("disk full"));
    assert!(h.vcs.worktree_paths("/src/widget").is_empty());
    assert_eq!(h.vcs.branches("/src/widget"), vec!["main".to_string()]);
    assert!(publisher.events().is_empty());
}

#[tokio::test]
async fn unknown_project_and_bad_names_are_reported() {
    let h = harness().await;
    let missing = ProjectId(uuid::Uuid::from_u128(77));
    assert!(matches!(
        h.tasks.create(new(missing, "x")).await.unwrap_err(),
        CoreError::NotFound { .. }
    ));
    assert!(matches!(
        h.tasks.create(new(h.widget, "???")).await.unwrap_err(),
        CoreError::Invalid { .. }
    ));
}

#[tokio::test]
async fn resolve_by_id_or_slug() {
    let h = harness().await;
    let gadget = project(2, "gadget", "/src/gadget", "acme/gadget");
    h.store.insert_project(&gadget).await.unwrap();
    h.vcs.add_repo("/src/gadget", repo_info("/src/gadget", Some("acme/gadget")));
    let a = h.tasks.create(new(h.widget, "shared")).await.unwrap();
    let b = h.tasks.create(new(gadget.id, "shared")).await.unwrap();
    let only = h.tasks.create(new(h.widget, "only here")).await.unwrap();

    assert_eq!(h.tasks.resolve(None, &a.id.to_string()).await.unwrap(), a);
    assert_eq!(h.tasks.resolve(None, "only-here").await.unwrap(), only);
    assert_eq!(h.tasks.resolve(Some(gadget.id), "shared").await.unwrap(), b);
    match h.tasks.resolve(None, "shared").await.unwrap_err() {
        CoreError::Invalid { hint, .. } => assert!(hint.unwrap().contains("--project")),
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(
        h.tasks.resolve(None, "nope").await.unwrap_err(),
        CoreError::NotFound { .. }
    ));
}

#[tokio::test]
async fn abandon_keeps_or_removes_the_worktree_and_keeps_the_branch() {
    let h = harness().await;
    let keep = h.tasks.create(new(h.widget, "keep")).await.unwrap();
    let drop = h.tasks.create(new(h.widget, "drop")).await.unwrap();

    let kept = h.tasks.abandon(keep.id, false, false).await.unwrap();
    assert_eq!(kept.status, TaskStatus::Abandoned);
    assert!(h.vcs.worktree_paths("/src/widget").contains(&keep.worktree));

    h.vcs.set_dirty(drop.worktree.to_str().unwrap());
    let refused = h.tasks.abandon(drop.id, true, false).await.unwrap_err();
    assert!(matches!(&refused, CoreError::Port(p) if p.kind == PortErrorKind::Conflict));
    assert_eq!(
        h.store.get_task(drop.id).await.unwrap().unwrap().status,
        TaskStatus::Planned,
        "a refused abandon changes nothing"
    );

    h.tasks.abandon(drop.id, true, true).await.unwrap();
    assert!(!h.vcs.worktree_paths("/src/widget").contains(&drop.worktree));
    assert!(h.vcs.branches("/src/widget").contains(&drop.branch));
    assert!(matches!(
        h.tasks.abandon(drop.id, false, false).await.unwrap_err(),
        CoreError::InvalidTransition { .. }
    ));

    let kinds: Vec<EventKind> = h.publisher.events().iter().map(|e| e.kind).collect();
    assert_eq!(
        &kinds[4..],
        &[
            EventKind::TaskUpdated,
            EventKind::TaskUpdated,
            EventKind::WorktreeRemoved
        ]
    );
}
```

Add `async-trait` to `[dev-dependencies]` of `crates/vett-core/Cargo.toml` if it is not already a normal dependency (it is, so `async_trait::async_trait` resolves).

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-core --test tasks`
Expected: compile error — unresolved import `vett_core::services::tasks`.

- [ ] **Step 3: Implement `TaskService`**

`crates/vett-core/src/services/tasks.rs`:

```rust
//! Creating tasks (branch + worktree + row), finding them and abandoning them.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;

use crate::error::{CoreError, CoreResult};
use crate::event::{EventKind, NewEvent};
use crate::ids::{ProjectId, TaskId};
use crate::ports::{Clock, IdGen, Store, TaskStore, Vcs};
use crate::project::Project;
use crate::services::events::EventLog;
use crate::task::{Task, TaskKind, TaskStatus, branch_for, slugify};

#[derive(Debug, Clone)]
pub struct NewTask {
    pub project: ProjectId,
    pub name: String,
    pub kind: TaskKind,
    /// Defaults to the project's default branch.
    pub base: Option<String>,
    pub owned_paths: Vec<String>,
}

pub struct TaskService {
    store: Arc<dyn Store>,
    tasks: Arc<dyn TaskStore>,
    vcs: Arc<dyn Vcs>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    events: Arc<EventLog>,
    worktree_root: PathBuf,
    /// Serializes create/abandon so two requests cannot race for one slug.
    write_lock: futures::lock::Mutex<()>,
}

impl TaskService {
    pub fn new(
        store: Arc<dyn Store>,
        tasks: Arc<dyn TaskStore>,
        vcs: Arc<dyn Vcs>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
        events: Arc<EventLog>,
        worktree_root: PathBuf,
    ) -> Self {
        Self {
            store,
            tasks,
            vcs,
            clock,
            ids,
            events,
            worktree_root,
            write_lock: futures::lock::Mutex::new(()),
        }
    }

    pub async fn create(&self, new: NewTask) -> CoreResult<Task> {
        let project = self.project(new.project).await?;
        let slug = slugify(&new.name)?;
        let _guard = self.write_lock.lock().await;
        let existing = self.tasks.list_tasks(Some(project.id)).await?;
        if existing.iter().any(|t| t.slug == slug) {
            return Err(CoreError::Conflict {
                message: format!("task `{slug}` already exists in {}", project.name),
                hint: Some("pick another name, or see it with `vett task show`".to_string()),
            });
        }
        let now = self.clock.now();
        let task = Task {
            id: TaskId(self.ids.new_uuid()),
            project: project.id,
            name: new.name,
            branch: branch_for(&slug),
            base: new.base.unwrap_or_else(|| project.default_branch.clone()),
            worktree: self.worktree_root.join(&project.name).join(&slug),
            slug,
            kind: new.kind,
            owner: None,
            owned_paths: new.owned_paths,
            status: TaskStatus::Planned,
            created_at: now,
            updated_at: now,
        };
        self.vcs
            .create_worktree(&project.root, &task.worktree, &task.branch, &task.base)
            .await?;
        if let Err(e) = self.tasks.insert_task(&task).await {
            // Best effort: the original error is what the caller needs to see.
            let _ = self
                .vcs
                .remove_worktree(&project.root, &task.worktree, true)
                .await;
            let _ = self.vcs.delete_branch(&project.root, &task.branch).await;
            return Err(e.into());
        }
        self.emit(
            EventKind::WorktreeCreated,
            &task,
            json!({ "task": task.id, "path": task.worktree, "branch": task.branch }),
        )
        .await?;
        self.emit(EventKind::TaskCreated, &task, serde_json::to_value(&task).unwrap_or_default())
            .await?;
        Ok(task)
    }

    pub async fn list(&self, project: Option<ProjectId>) -> CoreResult<Vec<Task>> {
        Ok(self.tasks.list_tasks(project).await?)
    }

    pub async fn get(&self, id: TaskId) -> CoreResult<Task> {
        self.tasks
            .get_task(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("task {id}"),
            })
    }

    /// `key` is a task id or a slug. A slug must be unique in `project` (or everywhere).
    pub async fn resolve(&self, project: Option<ProjectId>, key: &str) -> CoreResult<Task> {
        if let Ok(id) = key.parse::<TaskId>() {
            return self.get(id).await;
        }
        let matches: Vec<Task> = self
            .tasks
            .list_tasks(project)
            .await?
            .into_iter()
            .filter(|t| t.slug == key)
            .collect();
        match matches.len() {
            0 => Err(CoreError::NotFound {
                what: format!("task `{key}`"),
            }),
            1 => Ok(matches.into_iter().next().expect("one match")),
            n => Err(CoreError::Invalid {
                message: format!("{n} projects have a task named `{key}`"),
                hint: Some("add --project <name> to pick one".to_string()),
            }),
        }
    }

    /// Marks the task abandoned. With `remove_worktree`, removes its worktree first (refused
    /// with `Conflict` if it has local changes, unless `force`). The branch is always kept.
    pub async fn abandon(&self, id: TaskId, remove_worktree: bool, force: bool) -> CoreResult<Task> {
        let _guard = self.write_lock.lock().await;
        let mut task = self.get(id).await?;
        let from = task.status;
        task.move_to(TaskStatus::Abandoned, self.clock.now())?;
        if remove_worktree {
            let project = self.project(task.project).await?;
            self.vcs
                .remove_worktree(&project.root, &task.worktree, force)
                .await?;
        }
        self.tasks.update_task(&task).await?;
        self.emit(
            EventKind::TaskUpdated,
            &task,
            json!({ "task": task.id, "from": from, "to": task.status }),
        )
        .await?;
        if remove_worktree {
            self.emit(
                EventKind::WorktreeRemoved,
                &task,
                json!({ "task": task.id, "path": task.worktree }),
            )
            .await?;
        }
        Ok(task)
    }

    async fn project(&self, id: ProjectId) -> CoreResult<Project> {
        self.store
            .get_project(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("project {id}"),
            })
    }

    async fn emit(&self, kind: EventKind, task: &Task, payload: serde_json::Value) -> CoreResult<()> {
        self.events
            .emit(NewEvent {
                kind,
                project: Some(task.project),
                payload,
            })
            .await?;
        Ok(())
    }
}
```

Events per abandon: `task.updated`, then `worktree.removed` when the worktree was removed. Two creates emit four events, so the test's slice from index 4 is keep's `task.updated` followed by drop's `task.updated` and `worktree.removed`.

Add `pub mod tasks;` to `crates/vett-core/src/services/mod.rs`.

- [ ] **Step 4: Canonical root for the managed flag (carry-forward)**

`WorktreeService::list` compares `git`'s canonical paths against `managed_root`; on macOS `/tmp` is `/private/tmp`, so the flag can be wrong. The daemon will pass an already-canonical root (Task 12 canonicalizes `paths.managed_worktrees()` after creating it). In `crates/vett-core/src/services/worktrees.rs`, document that on the constructor:

```rust
    /// `managed_root` must be canonical (symlinks resolved), because git reports canonical
    /// paths and the `managed` flag is a prefix comparison.
    pub fn new(store: Arc<dyn Store>, vcs: Arc<dyn Vcs>, managed_root: PathBuf) -> Self {
```

The same canonical root is passed to `TaskService` as `worktree_root`.

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-core`
Expected: PASS (all seven tests in `tests/tasks.rs`).

- [ ] **Step 6: Commit**

```bash
git add crates/vett-core
git commit -m "feat(core): TaskService creates, resolves and abandons tasks"
```

---
### Task 6: Task API

**Files:**
- Modify: `crates/vett-api/src/routes.rs`, `crates/vett-api/src/dto.rs`, `crates/vett-api/src/lib.rs` (re-exports)
- Modify: `crates/vett-daemon/src/state.rs` (`Ports.tasks`, `Inner.tasks`, canonical worktree root)
- Modify: `crates/vett-daemon/src/run.rs` (pass the SQLite store as `tasks` too)
- Modify: `crates/vett-daemon/src/convert.rs` (`task`)
- Create: `crates/vett-daemon/src/routes/tasks.rs`
- Modify: `crates/vett-daemon/src/routes/mod.rs`
- Test: `crates/vett-daemon/tests/api.rs` (harness + new tests)

**Interfaces:**
- Consumes: `TaskService` (Task 5), `ProjectService::{find(&str), resolve_current(&Path)}` (M1), `not_a_project` (M1, in `routes/mod.rs`).
- Produces:
  - Routes: `routes::TASKS = "/v1/tasks"` (GET list, POST create), `routes::TASK = "/v1/tasks/{key}"` (GET), `routes::TASK_ABANDON = "/v1/tasks/{key}/abandon"` (POST); builders `routes::task(key: &str) -> String`, `routes::task_abandon(key: &str) -> String` (percent-encoded like `routes::project`).
  - DTOs (all `Serialize + Deserialize + Debug + Clone + PartialEq + Eq`):
    - `TaskDto { id, project, project_id, name, slug, kind, owner: Option<String>, branch, base, worktree, owned_paths: Vec<String>, status, created_at, updated_at }` — all `String` except as noted; `project` is the project name; `owner` is the login, or `"agent"`.
    - `CreateTaskReq { name: String, #[serde(default)] project: Option<String>, #[serde(default)] cwd: Option<String>, #[serde(default)] kind: Option<String>, #[serde(default)] base: Option<String>, #[serde(default)] owned_paths: Vec<String> }` — the project is `project` (name or id) or else the one containing `cwd`.
    - `TaskQuery { #[serde(default)] project: Option<String> }` — for list, show and abandon.
    - `AbandonTaskReq { #[serde(default)] remove_worktree: bool, #[serde(default)] force: bool }`.
  - `Ports { …, tasks: Arc<dyn TaskStore> }`; `Inner.tasks: TaskService`.

- [ ] **Step 1: Write the failing API tests**

In `crates/vett-daemon/tests/api.rs`, change `harness()` to share one `MemStore` as both stores:

```rust
    let store = Arc::new(MemStore::default());
    let ports = Ports {
        store: store.clone(),
        tasks: store,
        forge: forge.clone(),
        vcs: vcs.clone(),
        clock: Arc::new(FixedClock::default()),
        ids: Arc::new(SeqIds::default()),
    };
```

Append the tests:

```rust
#[tokio::test]
async fn task_lifecycle_over_http() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;

    let (status, task) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "Fix login", "project": "widget", "owned_paths": ["src/**"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["slug"], "fix-login");
    assert_eq!(task["project"], "widget");
    assert_eq!(task["status"], "planned");
    assert_eq!(task["branch"], "vett/fix-login");
    assert_eq!(task["owned_paths"], json!(["src/**"]));
    assert!(
        task["worktree"].as_str().unwrap().ends_with("worktrees/widget/fix-login"),
        "{task}"
    );

    let (status, list) = call(&h.app, "GET", "/v1/tasks", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (_, shown) = call(&h.app, "GET", "/v1/tasks/fix-login", None).await;
    assert_eq!(shown, task);
    let by_id = format!("/v1/tasks/{}", task["id"].as_str().unwrap());
    assert_eq!(call(&h.app, "GET", &by_id, None).await.1, task);

    let (status, abandoned) = call(
        &h.app,
        "POST",
        "/v1/tasks/fix-login/abandon",
        Some(json!({ "remove_worktree": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{abandoned}");
    assert_eq!(abandoned["status"], "abandoned");

    let (status, again) = call(&h.app, "POST", "/v1/tasks/fix-login/abandon", Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
    assert_eq!(again["error"]["code"], "refused");
}

#[tokio::test]
async fn task_create_uses_cwd_and_reports_errors() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;

    let (status, task) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "a", "cwd": "/src/widget/src" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["project"], "widget");

    let (status, dup) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "A", "project": "widget" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["error"]["code"], "conflict");
    assert!(dup["error"]["hint"].is_string());

    let (status, neither) = call(&h.app, "POST", "/v1/tasks", Some(json!({ "name": "b" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{neither}");
    assert_eq!(neither["error"]["code"], "usage");

    let (status, kind) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "c", "project": "widget", "kind": "nonsense" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{kind}");

    let (status, missing) = call(&h.app, "GET", "/v1/tasks/nope", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");

    let (status, gone) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "d", "cwd": "/elsewhere" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{gone}");
}

#[tokio::test]
async fn removing_a_project_with_tasks_is_refused() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "a", "project": "widget" })),
    )
    .await;
    let (status, body) = call(&h.app, "DELETE", "/v1/projects/widget", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-daemon --test api`
Expected: compile error — `Ports` has no field `tasks`.

- [ ] **Step 3: API types**

Append to `crates/vett-api/src/routes.rs`:

```rust
pub const TASKS: &str = "/v1/tasks";
/// axum route pattern; build concrete paths with [`task`].
pub const TASK: &str = "/v1/tasks/{key}";
/// axum route pattern; build concrete paths with [`task_abandon`].
pub const TASK_ABANDON: &str = "/v1/tasks/{key}/abandon";

pub fn task(key: &str) -> String {
    format!("/v1/tasks/{}", utf8_percent_encode(key, NON_ALPHANUMERIC))
}

pub fn task_abandon(key: &str) -> String {
    format!("{}/abandon", task(key))
}
```

Append to `crates/vett-api/src/dto.rs`:

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskDto {
    pub id: String,
    /// Project name.
    pub project: String,
    pub project_id: String,
    pub name: String,
    pub slug: String,
    pub kind: String,
    /// The owner's login, or `agent`.
    pub owner: Option<String>,
    pub branch: String,
    pub base: String,
    pub worktree: String,
    pub owned_paths: Vec<String>,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

/// The project is `project` (name or id), or else the one containing `cwd`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTaskReq {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// `dev` (default), `review`, `triage` or `custom`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Defaults to the project's default branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default)]
    pub owned_paths: Vec<String>,
}

/// Narrows task lookups to one project (name or id).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AbandonTaskReq {
    #[serde(default)]
    pub remove_worktree: bool,
    #[serde(default)]
    pub force: bool,
}
```

Re-export the four new DTOs from `crates/vett-api/src/lib.rs` the same way the M1 DTOs are re-exported.

- [ ] **Step 4: Wire the service into the daemon**

In `crates/vett-daemon/src/state.rs`:
- add `pub tasks: Arc<dyn TaskStore>,` to `Ports` and `pub tasks: TaskService,` to `Inner`;
- in `AppState::new`, compute the canonical worktree root once and use it for both services:

```rust
        // git reports canonical paths; compare and create under the canonical root.
        let worktree_root = paths.managed_worktrees();
        let _ = std::fs::create_dir_all(&worktree_root);
        let worktree_root = std::fs::canonicalize(&worktree_root).unwrap_or(worktree_root);
        let worktrees = WorktreeService::new(
            ports.store.clone(),
            ports.vcs.clone(),
            worktree_root.clone(),
        );
        let tasks = TaskService::new(
            ports.store.clone(),
            ports.tasks.clone(),
            ports.vcs.clone(),
            ports.clock.clone(),
            ports.ids.clone(),
            events.clone(),
            worktree_root,
        );
```

and put `tasks` into `Inner`. Imports: `vett_core::ports::TaskStore`, `vett_core::services::tasks::TaskService`.

In `crates/vett-daemon/src/run.rs`, open the store once and pass it twice:

```rust
    let store = Arc::new(SqliteStore::open(&paths.db_file())?);
    let ports = Ports {
        store: store.clone(),
        tasks: store,
        forge: Arc::new(GhForge::new(config.tools.gh.clone())),
        vcs: Arc::new(GitVcs::new(config.tools.git.clone())),
        clock: Arc::new(SystemClock),
        ids: Arc::new(UuidV7Ids),
    };
```

Append to `crates/vett-daemon/src/convert.rs`:

```rust
pub fn task(t: &vett_core::task::Task, project: &str) -> vett_api::TaskDto {
    use vett_core::task::TaskOwner;
    vett_api::TaskDto {
        id: t.id.to_string(),
        project: project.to_string(),
        project_id: t.project.to_string(),
        name: t.name.clone(),
        slug: t.slug.clone(),
        kind: t.kind.as_str().to_string(),
        owner: t.owner.as_ref().map(|o| match o {
            TaskOwner::Human { login } => login.clone(),
            TaskOwner::Agent => "agent".to_string(),
        }),
        branch: t.branch.clone(),
        base: t.base.clone(),
        worktree: t.worktree.display().to_string(),
        owned_paths: t.owned_paths.clone(),
        status: t.status.as_str().to_string(),
        created_at: t.created_at.to_string(),
        updated_at: t.updated_at.to_string(),
    }
}
```

- [ ] **Step 5: Routes**

`crates/vett-daemon/src/routes/tasks.rs`:

```rust
use std::collections::HashMap;
use std::path::Path;

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use vett_api::{AbandonTaskReq, CreateTaskReq, TaskDto, TaskQuery};
use vett_core::ids::ProjectId;
use vett_core::services::tasks::NewTask;
use vett_core::task::{Task, TaskKind};

use super::not_a_project;
use crate::convert;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

pub async fn list(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<TaskQuery>,
) -> Result<Json<Vec<TaskDto>>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let tasks = s.tasks.list(project).await?;
    dtos(&s, &tasks).await.map(Json)
}

pub async fn create(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<CreateTaskReq>,
) -> Result<Json<TaskDto>, ApiError> {
    let project = match (&req.project, &req.cwd) {
        (Some(selector), _) => s.projects.find(selector).await?,
        (None, Some(cwd)) => s
            .projects
            .resolve_current(Path::new(cwd))
            .await
            .map_err(|e| not_a_project(ApiError::from(e)))?,
        (None, None) => {
            return Err(ApiError::usage(
                "pass `project`, or a `cwd` inside a registered repository",
            ));
        }
    };
    let kind = match req.kind.as_deref() {
        None => TaskKind::default(),
        Some(k) => TaskKind::parse(k).ok_or_else(|| {
            ApiError::invalid(format!(
                "unknown task kind `{k}`; use dev, review, triage or custom"
            ))
        })?,
    };
    let task = s
        .tasks
        .create(NewTask {
            project: project.id,
            name: req.name,
            kind,
            base: req.base,
            owned_paths: req.owned_paths,
        })
        .await?;
    Ok(Json(convert::task(&task, &project.name)))
}

pub async fn show(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
) -> Result<Json<TaskDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    one(&s, &task).await.map(Json)
}

pub async fn abandon(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
    ApiJson(req): ApiJson<AbandonTaskReq>,
) -> Result<Json<TaskDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    let task = s
        .tasks
        .abandon(task.id, req.remove_worktree, req.force)
        .await?;
    one(&s, &task).await.map(Json)
}

async fn project_filter(s: &AppState, selector: Option<&str>) -> Result<Option<ProjectId>, ApiError> {
    match selector {
        Some(sel) => Ok(Some(s.projects.find(sel).await?.id)),
        None => Ok(None),
    }
}

async fn one(s: &AppState, task: &Task) -> Result<TaskDto, ApiError> {
    Ok(dtos(s, std::slice::from_ref(task)).await?.remove(0))
}

async fn dtos(s: &AppState, tasks: &[Task]) -> Result<Vec<TaskDto>, ApiError> {
    let names: HashMap<ProjectId, String> = s
        .projects
        .list()
        .await?
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();
    Ok(tasks
        .iter()
        .map(|t| {
            let name = names.get(&t.project).map_or("?", String::as_str);
            convert::task(t, name)
        })
        .collect())
}
```

If `ApiQuery` cannot be combined with `ApiJson` in one handler because of extractor ordering, keep `ApiJson` last (it consumes the body) — that is already the order above. If `ProjectService::list` returns a different shape than `Vec<Project>`, adapt `dtos` to it.

In `crates/vett-daemon/src/routes/mod.rs`, add `mod tasks;` and these routes before `.fallback`:

```rust
        .route(routes::TASKS, get(tasks::list).post(tasks::create))
        .route(routes::TASK, get(tasks::show))
        .route(routes::TASK_ABANDON, post(tasks::abandon))
```

`ProjectService::remove` passes the store's `Conflict` through (HTTP 409, code `conflict`). Give it a clear message in `crates/vett-core/src/services/projects.rs`: when `delete_project` fails with `PortErrorKind::Conflict`, return `CoreError::Conflict { message: format!("project `{}` still has tasks", project.name), hint: Some("projects with tasks cannot be removed yet".to_string()) }`. Tasks are never deleted in M2a, so any task blocks removal.

- [ ] **Step 6: Run the tests and confirm they pass**

Run: `justrust test -p vett-daemon -p vett-api`
Expected: PASS, including the three new API tests and every M1 API test.

- [ ] **Step 7: Commit**

```bash
git add crates/vett-api crates/vett-daemon crates/vett-core/src/services/projects.rs
git commit -m "feat(daemon): task API"
```

---

### Task 7: `vett task` commands

**Files:**
- Modify: `crates/vett-cli/src/cli.rs` (`Task` subcommand)
- Create: `crates/vett-cli/src/commands/task.rs`
- Modify: `crates/vett-cli/src/commands/mod.rs`, `crates/vett-cli/src/output.rs` (`tasks`, `task`)
- Modify: `crates/vett-client/src/lib.rs` (add `post_query` if it does not exist — see Step 3)
- Test: `crates/vett-cli/tests/e2e.rs` (append), `crates/vett-cli/src/cli.rs` unit tests

**Interfaces:**
- Consumes: routes and DTOs from Task 6; `Client::{get_query, post}` (M1).
- Produces: CLI
  - `vett task new <NAME> [--project P] [--kind dev|review|triage|custom] [--base REF] [--owns GLOB]...`
  - `vett task list [--project P]`
  - `vett task show <TASK> [--project P]`
  - `vett task abandon <TASK> [--project P] [--remove-worktree] [--force]`
  - `<TASK>` is a slug or task id. Without `--project`, `new` uses the project containing the current directory.
  - `Client::post_query<Q: Serialize, B: Serialize, T: DeserializeOwned>(&self, path: &str, query: &Q, body: &B) -> Result<T, ClientError>`.

- [ ] **Step 1: Write the failing tests**

Append to the `tests` module in `crates/vett-cli/src/cli.rs`:

```rust
    #[test]
    fn parses_task_new_with_repeated_owns() {
        let cli = Cli::try_parse_from([
            "vett", "task", "new", "Fix login", "--owns", "src/**", "--owns", "Cargo.toml",
            "--kind", "review",
        ])
        .unwrap();
        let Command::Task { command: super::TaskCommand::New(args) } = cli.command else {
            panic!("expected task new")
        };
        assert_eq!(args.name, "Fix login");
        assert_eq!(args.owns, vec!["src/**", "Cargo.toml"]);
        assert!(matches!(args.kind, super::TaskKindArg::Review));
    }
```

Append to `crates/vett-cli/tests/e2e.rs`:

```rust
fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let out = StdCommand::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn task_new_creates_branch_and_worktree() {
    let env = Env::new();
    let (code, task) = env.json(&["task", "new", "Fix login", "--owns", "src/**"]);
    assert_eq!(code, 0, "{task}");
    assert_eq!(task["slug"], "fix-login");
    assert_eq!(task["project"], "widget");
    let wt = PathBuf::from(task["worktree"].as_str().unwrap());
    assert!(wt.join("README.md").exists(), "{}", wt.display());
    assert!(wt.starts_with(std::fs::canonicalize(env.home.path()).unwrap()));
    assert_eq!(
        git_stdout(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "vett/fix-login"
    );

    let (_, listed) = env.json(&["list", "worktrees"]);
    let managed: Vec<&Value> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["managed"] == true)
        .collect();
    assert_eq!(managed.len(), 1, "{listed}");

    let out = env.trd().args(["task", "list"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("fix-login") && text.contains("planned"), "{text}");

    let (code, shown) = env.json(&["task", "show", "fix-login"]);
    assert_eq!(code, 0);
    assert_eq!(shown["id"], task["id"]);
}

#[test]
fn duplicate_task_is_refused_and_leaves_nothing() {
    let env = Env::new();
    git(&env.repo, &["branch", "vett/taken"]);
    let (code, body) = env.json(&["task", "new", "taken"]);
    assert_eq!(code, 4, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    assert!(body["error"]["hint"].is_string(), "{body}");
    let (_, tasks) = env.json(&["task", "list"]);
    assert_eq!(tasks.as_array().unwrap().len(), 0);
    assert!(!env.home.path().join("data/worktrees/widget/taken").exists());

    env.json(&["task", "new", "fresh"]);
    let (code, again) = env.json(&["task", "new", "Fresh!"]);
    assert_eq!(code, 4, "{again}");
}

#[test]
fn abandon_can_remove_the_worktree_but_keeps_the_branch() {
    let env = Env::new();
    let (_, task) = env.json(&["task", "new", "scratch"]);
    let wt = PathBuf::from(task["worktree"].as_str().unwrap());
    std::fs::write(wt.join("wip.txt"), "work in progress\n").unwrap();

    let (code, refused) = env.json(&["task", "abandon", "scratch", "--remove-worktree"]);
    assert_eq!(code, 4, "{refused}");
    assert!(refused["error"]["hint"].as_str().unwrap().contains("--force"));
    assert!(wt.exists());

    let (code, done) = env.json(&["task", "abandon", "scratch", "--remove-worktree", "--force"]);
    assert_eq!(code, 0, "{done}");
    assert_eq!(done["status"], "abandoned");
    assert!(!wt.exists());
    assert!(git_stdout(&env.repo, &["branch", "--list", "vett/scratch"]).contains("vett/scratch"));
}

#[test]
fn task_outside_a_project_exits_3() {
    let env = Env::new();
    let outside = env.home.path().join("user");
    let out = env
        .trd()
        .current_dir(&outside)
        .args(["--json", "task", "new", "x"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
}
```

`Env::new` does not register the project; `task new` inside the repo registers it on first use through `resolve_current` (M1 behaviour), which the first test relies on.

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-cli`
Expected: compile errors — no variant `Command::Task`.

- [ ] **Step 3: Client support for a query plus a body**

If `crates/vett-client/src/lib.rs` has no way to POST with a query string, add next to `post`:

```rust
    pub async fn post_query<Q: Serialize, B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        query: &Q,
        body: &B,
    ) -> Result<T, ClientError> {
        let query = serde_urlencoded::to_string(query)
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        let path = if query.is_empty() {
            path.to_string()
        } else {
            format!("{path}?{query}")
        };
        self.post(&path, body).await
    }
```

`get_query` already encodes queries this way; reuse its encoder if it uses a different crate.

- [ ] **Step 4: CLI definition**

In `crates/vett-cli/src/cli.rs`, add to `Command`:

```rust
    /// Create and manage tasks (one branch and worktree each)
    Task {
        #[command(subcommand)]
        command: TaskCommand,
    },
```

and the types:

```rust
#[derive(Debug, Subcommand)]
pub enum TaskCommand {
    /// Create a task: a branch `trd/<slug>` and a worktree for it
    New(TaskNewArgs),
    /// List tasks
    List {
        /// Only this project (name or id)
        #[arg(long)]
        project: Option<String>,
    },
    /// Show one task
    Show {
        /// Task slug or id
        task: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Mark a task abandoned (its branch is kept)
    Abandon {
        /// Task slug or id
        task: String,
        #[arg(long)]
        project: Option<String>,
        /// Also remove the task's worktree
        #[arg(long)]
        remove_worktree: bool,
        /// Remove the worktree even if it has local changes (they are lost)
        #[arg(long, requires = "remove_worktree")]
        force: bool,
    },
}

#[derive(Debug, Args)]
pub struct TaskNewArgs {
    /// What the task is, e.g. "Fix login"
    pub name: String,
    /// Project name or id (default: the project containing the current directory)
    #[arg(long)]
    pub project: Option<String>,
    #[arg(long, value_enum, default_value_t = TaskKindArg::Dev)]
    pub kind: TaskKindArg,
    /// Branch, tag or commit to start from (default: the project's default branch)
    #[arg(long)]
    pub base: Option<String>,
    /// Paths (globs) this task is expected to change; repeatable
    #[arg(long = "owns", value_name = "GLOB")]
    pub owns: Vec<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum TaskKindArg {
    Dev,
    Review,
    Triage,
    Custom,
}

impl TaskKindArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Review => "review",
            Self::Triage => "triage",
            Self::Custom => "custom",
        }
    }
}
```

- [ ] **Step 5: Command and output**

`crates/vett-cli/src/commands/task.rs`:

```rust
use vett_api::{AbandonTaskReq, CreateTaskReq, TaskDto, TaskQuery, routes};

use super::{CmdResult, cwd};
use crate::cli::TaskCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: TaskCommand) -> CmdResult {
    match command {
        TaskCommand::New(args) => {
            let req = CreateTaskReq {
                name: args.name,
                cwd: match args.project {
                    Some(_) => None,
                    None => Some(cwd()?.display().to_string()),
                },
                project: args.project,
                kind: Some(args.kind.as_str().to_string()),
                base: args.base,
                owned_paths: args.owns,
            };
            let task: TaskDto = ctx.client.post(routes::TASKS, &req).await?;
            if ctx.json {
                output::print_json(&task);
            } else {
                out!("Created task {} in {} on branch {}", task.slug, task.project, task.branch);
                out!("  worktree: {}", task.worktree);
            }
        }
        TaskCommand::List { project } => {
            let tasks: Vec<TaskDto> = ctx
                .client
                .get_query(routes::TASKS, &TaskQuery { project })
                .await?;
            output::tasks(ctx.json, &tasks);
        }
        TaskCommand::Show { task, project } => {
            let task: TaskDto = ctx
                .client
                .get_query(&routes::task(&task), &TaskQuery { project })
                .await?;
            output::task(ctx.json, &task);
        }
        TaskCommand::Abandon {
            task,
            project,
            remove_worktree,
            force,
        } => {
            let task: TaskDto = ctx
                .client
                .post_query(
                    &routes::task_abandon(&task),
                    &TaskQuery { project },
                    &AbandonTaskReq {
                        remove_worktree,
                        force,
                    },
                )
                .await?;
            if ctx.json {
                output::print_json(&task);
            } else if remove_worktree {
                out!("Abandoned {}; removed {} (branch {} kept)", task.slug, task.worktree, task.branch);
            } else {
                out!("Abandoned {} (worktree and branch kept)", task.slug);
            }
        }
    }
    Ok(())
}
```

Register it in `crates/vett-cli/src/commands/mod.rs`: `mod task;` and `Command::Task { command } => task::run(&ctx, command).await,`. If `CmdResult`'s `?` on `ClientError` needs a conversion, use the same one the other commands use.

Append to `crates/vett-cli/src/output.rs`:

```rust
pub fn tasks(json: bool, tasks: &[vett_api::TaskDto]) {
    if json {
        return print_json(tasks);
    }
    if tasks.is_empty() {
        return out!("No tasks. Create one with `vett task new <name>`.");
    }
    let mut t = table(&["PROJECT", "TASK", "STATUS", "KIND", "BRANCH", "CREATED"]);
    for task in tasks {
        t.add_row(vec![
            task.project.clone(),
            task.slug.clone(),
            task.status.clone(),
            task.kind.clone(),
            task.branch.clone(),
            day(&task.created_at).to_string(),
        ]);
    }
    out!("{t}");
}

pub fn task(json: bool, task: &vett_api::TaskDto) {
    if json {
        return print_json(task);
    }
    out!("{} ({})", task.name, task.slug);
    out!("  project:  {}", task.project);
    out!("  status:   {}", task.status);
    out!("  kind:     {}", task.kind);
    out!("  owner:    {}", task.owner.as_deref().unwrap_or("-"));
    out!("  branch:   {} (from {})", task.branch, task.base);
    out!("  worktree: {}", task.worktree);
    if !task.owned_paths.is_empty() {
        out!("  owns:     {}", task.owned_paths.join(", "));
    }
    out!("  id:       {}", task.id);
}
```

- [ ] **Step 6: Run the tests and confirm they pass**

Run: `justrust test -p vett-cli`
Expected: PASS, including the four new e2e tests and the new clap test.

- [ ] **Step 7: Commit**

```bash
git add crates/vett-cli crates/vett-client
git commit -m "feat(cli): vett task new, list, show and abandon"
```

---
### Task 8: Build model, admission policy and build ports

The queue's decisions are a pure function, so they are tested without processes or clocks.

**Files:**
- Create: `crates/vett-core/src/build.rs`
- Modify: `crates/vett-core/src/lib.rs` (`pub mod build;`), `crates/vett-core/src/ports.rs` (`SystemLoad`, `BuildRunner`, `BuildStore`)
- Test: `crates/vett-core/tests/build.rs`

**Interfaces:**
- Consumes: `BuildJobId`, `ProjectId`, `TaskId` (Task 2), `Timestamp`.
- Produces (`vett_core::build`):
  - `BuildPriority::{Interactive, Workflow, Background}` — `Ord` with `Interactive < Workflow < Background` (smaller runs first); serde snake_case; `as_str`, `parse`.
  - `BuildState::{Queued, Running, Succeeded, Failed, Cancelled}` — serde snake_case; `as_str`, `parse`, `is_finished`.
  - `BuildJob { id: BuildJobId, project: Option<ProjectId>, task: Option<TaskId>, command: String, cwd: PathBuf, priority: BuildPriority, state: BuildState, requested_by: String, queued_at: Timestamp, started_at: Option<Timestamp>, finished_at: Option<Timestamp>, exit_code: Option<i32>, reason: Option<String>, log: PathBuf }` (`Serialize, Deserialize, Clone, Debug, PartialEq, Eq`).
  - `BuildOutcome::{Exited(i32), Signalled(i32), Cancelled, Error(String)}`.
  - `StartedBuild { pub cancel: Box<dyn Fn() + Send + Sync>, pub done: futures::future::BoxFuture<'static, BuildOutcome> }`.
  - `BuildLimits { max_concurrent: usize, max_load_factor: f64, min_free_mem: u64 }` with `BuildLimits::for_cpus(cpus: usize) -> Self` (defaults: `max(1, cpus / 8)`, `0.8`, `2 GiB`).
  - `LoadSnapshot { cpus: usize, load1: f64, free_mem: u64 }`.
  - `Admission::{Start(BuildJobId), Wait(String), Idle}`.
  - `fn queue_order(jobs: &mut [BuildJob])` — priority, then `queued_at`, then id.
  - `fn next_admission(queued: &[BuildJob], running: usize, limits: &BuildLimits, load: &LoadSnapshot) -> Admission`.
- Ports (`vett_core::ports`):
  - `trait SystemLoad: Send + Sync { fn snapshot(&self) -> LoadSnapshot; }`
  - `#[async_trait] trait BuildRunner: Send + Sync { async fn start(&self, command: &str, cwd: &Path, log: &Path) -> Result<StartedBuild, PortError>; }` — runs `command` with `sh -c` in `cwd`, stdout and stderr appended to `log`; `cancel` ends the whole process tree and makes `done` resolve to `Cancelled`.
  - `#[async_trait] trait BuildStore: Send + Sync` with `insert_build(&BuildJob)`, `update_build(&BuildJob) -> bool`, `get_build(BuildJobId) -> Option<BuildJob>`, `list_builds(states: &[BuildState], limit: u32) -> Vec<BuildJob>` (newest `queued_at` first; all states when `states` is empty). All return `Result<_, PortError>`.

- [ ] **Step 1: Write the failing tests**

`crates/vett-core/tests/build.rs`:

```rust
use std::path::PathBuf;

use vett_core::build::{
    Admission, BuildJob, BuildLimits, BuildPriority, BuildState, LoadSnapshot, next_admission,
    queue_order,
};
use vett_core::ids::BuildJobId;
use vett_testkit::builders::ts;
use uuid::Uuid;

const GIB: u64 = 1024 * 1024 * 1024;

fn job(n: u128, priority: BuildPriority, queued: &str) -> BuildJob {
    BuildJob {
        id: BuildJobId(Uuid::from_u128(n)),
        project: None,
        task: None,
        command: format!("make {n}"),
        cwd: PathBuf::from("/src/widget"),
        priority,
        state: BuildState::Queued,
        requested_by: "octocat".into(),
        queued_at: ts(queued),
        started_at: None,
        finished_at: None,
        exit_code: None,
        reason: None,
        log: PathBuf::from(format!("/logs/{n}.log")),
    }
}

fn idle_machine() -> LoadSnapshot {
    LoadSnapshot {
        cpus: 16,
        load1: 1.0,
        free_mem: 32 * GIB,
    }
}

fn limits(max: usize) -> BuildLimits {
    BuildLimits {
        max_concurrent: max,
        max_load_factor: 0.8,
        min_free_mem: 2 * GIB,
    }
}

#[test]
fn default_limits_scale_with_cpus() {
    assert_eq!(BuildLimits::for_cpus(4).max_concurrent, 1);
    assert_eq!(BuildLimits::for_cpus(16).max_concurrent, 2);
    assert_eq!(BuildLimits::for_cpus(64).max_concurrent, 8);
    assert_eq!(BuildLimits::for_cpus(0).max_concurrent, 1);
    let l = BuildLimits::for_cpus(8);
    assert!((l.max_load_factor - 0.8).abs() < f64::EPSILON);
    assert_eq!(l.min_free_mem, 2 * GIB);
}

#[test]
fn priority_then_fifo() {
    let mut jobs = vec![
        job(1, BuildPriority::Background, "2026-11-26T12:00:00Z"),
        job(2, BuildPriority::Workflow, "2026-11-26T12:00:02Z"),
        job(3, BuildPriority::Interactive, "2026-11-26T12:00:03Z"),
        job(4, BuildPriority::Workflow, "2026-11-26T12:00:01Z"),
    ];
    queue_order(&mut jobs);
    let order: Vec<u128> = jobs.iter().map(|j| j.id.0.as_u128()).collect();
    assert_eq!(order, vec![3, 4, 2, 1]);
}

#[test]
fn admits_the_head_of_the_queue() {
    let queued = vec![
        job(1, BuildPriority::Background, "2026-11-26T12:00:00Z"),
        job(2, BuildPriority::Interactive, "2026-11-26T12:00:05Z"),
    ];
    assert_eq!(
        next_admission(&queued, 0, &limits(1), &idle_machine()),
        Admission::Start(BuildJobId(Uuid::from_u128(2)))
    );
    assert_eq!(next_admission(&[], 0, &limits(1), &idle_machine()), Admission::Idle);
}

#[test]
fn full_slots_wait_with_a_reason() {
    let queued = vec![job(1, BuildPriority::Interactive, "2026-11-26T12:00:00Z")];
    let Admission::Wait(reason) = next_admission(&queued, 2, &limits(2), &idle_machine()) else {
        panic!("expected to wait")
    };
    assert_eq!(reason, "all 2 build slots are busy");
}

#[test]
fn load_guard_applies_only_while_something_runs() {
    let queued = vec![job(1, BuildPriority::Interactive, "2026-11-26T12:00:00Z")];
    let busy = LoadSnapshot {
        cpus: 10,
        load1: 9.5,
        free_mem: 32 * GIB,
    };
    let Admission::Wait(reason) = next_admission(&queued, 1, &limits(4), &busy) else {
        panic!("expected to wait")
    };
    assert_eq!(reason, "system load 9.5 is above 8.0 (0.8 x 10 CPUs)");
    assert!(matches!(
        next_admission(&queued, 0, &limits(4), &busy),
        Admission::Start(_)
    ));

    let low_mem = LoadSnapshot {
        cpus: 10,
        load1: 0.5,
        free_mem: GIB / 2,
    };
    let Admission::Wait(reason) = next_admission(&queued, 1, &limits(4), &low_mem) else {
        panic!("expected to wait")
    };
    assert_eq!(reason, "only 0.5 GiB of memory free, need 2.0 GiB");
    assert!(matches!(
        next_admission(&queued, 0, &limits(4), &low_mem),
        Admission::Start(_)
    ));
}

#[test]
fn names_round_trip() {
    for p in [
        BuildPriority::Interactive,
        BuildPriority::Workflow,
        BuildPriority::Background,
    ] {
        assert_eq!(BuildPriority::parse(p.as_str()), Some(p));
        assert_eq!(serde_json::to_string(&p).unwrap(), format!("\"{}\"", p.as_str()));
    }
    for s in [
        BuildState::Queued,
        BuildState::Running,
        BuildState::Succeeded,
        BuildState::Failed,
        BuildState::Cancelled,
    ] {
        assert_eq!(BuildState::parse(s.as_str()), Some(s));
        assert_eq!(
            s.is_finished(),
            !matches!(s, BuildState::Queued | BuildState::Running)
        );
    }
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-core --test build`
Expected: compile error — unresolved import `vett_core::build`.

- [ ] **Step 3: Implement `build.rs`**

`crates/vett-core/src/build.rs`:

```rust
//! Build jobs and the pure rules deciding which queued build may start.

use std::path::PathBuf;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::ids::{BuildJobId, ProjectId, TaskId};

const GIB: u64 = 1024 * 1024 * 1024;

/// Smaller runs first: interactive before workflow before background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildPriority {
    Interactive,
    Workflow,
    Background,
}

impl BuildPriority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Workflow => "workflow",
            Self::Background => "background",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Interactive, Self::Workflow, Self::Background]
            .into_iter()
            .find(|p| p.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl BuildState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::Queued,
            Self::Running,
            Self::Succeeded,
            Self::Failed,
            Self::Cancelled,
        ]
        .into_iter()
        .find(|state| state.as_str() == s)
    }

    pub fn is_finished(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildJob {
    pub id: BuildJobId,
    pub project: Option<ProjectId>,
    pub task: Option<TaskId>,
    /// Run with `sh -c`.
    pub command: String,
    pub cwd: PathBuf,
    pub priority: BuildPriority,
    pub state: BuildState,
    /// Login of the human, or `agent:<session>`.
    pub requested_by: String,
    pub queued_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub exit_code: Option<i32>,
    /// Why it was cancelled, or why it could not run.
    pub reason: Option<String>,
    /// Combined stdout and stderr.
    pub log: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildOutcome {
    Exited(i32),
    /// Killed by a signal vett did not send.
    Signalled(i32),
    /// Ended because `cancel` was called.
    Cancelled,
    /// The process could not be waited for.
    Error(String),
}

/// A running build: `done` resolves when it ends; `cancel` asks it to end early.
pub struct StartedBuild {
    pub cancel: Box<dyn Fn() + Send + Sync>,
    pub done: BoxFuture<'static, BuildOutcome>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BuildLimits {
    pub max_concurrent: usize,
    /// New builds wait while the 1-minute load average exceeds this times the CPU count.
    pub max_load_factor: f64,
    /// New builds wait while less memory than this (bytes) is available.
    pub min_free_mem: u64,
}

impl BuildLimits {
    pub fn for_cpus(cpus: usize) -> Self {
        Self {
            max_concurrent: (cpus / 8).max(1),
            max_load_factor: 0.8,
            min_free_mem: 2 * GIB,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadSnapshot {
    pub cpus: usize,
    pub load1: f64,
    /// Available memory in bytes.
    pub free_mem: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Start(BuildJobId),
    /// Something is queued but must wait; the reason is shown to users.
    Wait(String),
    Idle,
}

pub fn queue_order(jobs: &mut [BuildJob]) {
    jobs.sort_by(|a, b| (a.priority, a.queued_at, a.id).cmp(&(b.priority, b.queued_at, b.id)));
}

/// Which queued build may start now. The load and memory guards only hold builds back while
/// another build runs: with nothing running the load is not vett's, and waiting would never end.
#[allow(clippy::cast_precision_loss)] // CPU counts and byte counts are far below 2^52.
pub fn next_admission(
    queued: &[BuildJob],
    running: usize,
    limits: &BuildLimits,
    load: &LoadSnapshot,
) -> Admission {
    let mut order: Vec<&BuildJob> = queued.iter().collect();
    order.sort_by(|a, b| (a.priority, a.queued_at, a.id).cmp(&(b.priority, b.queued_at, b.id)));
    let Some(head) = order.first() else {
        return Admission::Idle;
    };
    if running >= limits.max_concurrent {
        return Admission::Wait(format!(
            "all {} build slots are busy",
            limits.max_concurrent
        ));
    }
    if running > 0 {
        let ceiling = limits.max_load_factor * load.cpus as f64;
        if load.load1 > ceiling {
            return Admission::Wait(format!(
                "system load {:.1} is above {ceiling:.1} ({} x {} CPUs)",
                load.load1, limits.max_load_factor, load.cpus
            ));
        }
        if load.free_mem < limits.min_free_mem {
            return Admission::Wait(format!(
                "only {:.1} GiB of memory free, need {:.1} GiB",
                load.free_mem as f64 / GIB as f64,
                limits.min_free_mem as f64 / GIB as f64
            ));
        }
    }
    Admission::Start(head.id)
}
```

`BuildJobId` must derive `PartialOrd, Ord` for the sort key. If the M1 `id_type!` macro does not derive them, add `PartialOrd, Ord` to the macro's derive list (all id types get them; that is harmless).

- [ ] **Step 4: Add the ports**

Append to `crates/vett-core/src/ports.rs` (imports: `crate::build::{BuildJob, BuildState, LoadSnapshot, StartedBuild}`, `crate::ids::BuildJobId`):

```rust
/// CPU count, load average and available memory of the machine.
pub trait SystemLoad: Send + Sync {
    fn snapshot(&self) -> LoadSnapshot;
}

#[async_trait]
pub trait BuildRunner: Send + Sync {
    /// Runs `command` with `sh -c` in `cwd`, appending stdout and stderr to `log`.
    /// `cancel` ends the whole process tree; `done` then resolves to `Cancelled`.
    async fn start(&self, command: &str, cwd: &Path, log: &Path)
    -> Result<StartedBuild, PortError>;
}

#[async_trait]
pub trait BuildStore: Send + Sync {
    async fn insert_build(&self, job: &BuildJob) -> Result<(), PortError>;
    /// Replaces the row with `job.id`; returns whether it existed.
    async fn update_build(&self, job: &BuildJob) -> Result<bool, PortError>;
    async fn get_build(&self, id: BuildJobId) -> Result<Option<BuildJob>, PortError>;
    /// Newest `queued_at` first, at most `limit`; every state when `states` is empty.
    async fn list_builds(&self, states: &[BuildState], limit: u32)
    -> Result<Vec<BuildJob>, PortError>;
}
```

Add `pub mod build;` to `crates/vett-core/src/lib.rs`.

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-core`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/vett-core
git commit -m "feat(core): build jobs, queue admission policy and build ports"
```

---

### Task 9: Local build runner and system load

**Files:**
- Create: `crates/adapters/vett-build/Cargo.toml`, `crates/adapters/vett-build/src/lib.rs`
- Modify: workspace `Cargo.toml` (member, `vett-build` and `sysinfo` in `[workspace.dependencies]`)
- Modify: `crates/adapters/vett-system/Cargo.toml`, `crates/adapters/vett-system/src/lib.rs` (`SysinfoLoad`)
- Test: `crates/adapters/vett-build/tests/runner.rs`, unit test in `vett-system`

**Interfaces:**
- Consumes: `BuildRunner`, `SystemLoad`, `StartedBuild`, `BuildOutcome`, `LoadSnapshot` (Task 8).
- Produces: `vett_build::LocalRunner` (`LocalRunner::new()`, `Default`; `impl BuildRunner`), `vett_build::KILL_GRACE: Duration = 5 s`; `vett_system::SysinfoLoad` (`SysinfoLoad::new()`; `impl SystemLoad`).

- [ ] **Step 1: Create the crate and write the failing tests**

Workspace `Cargo.toml`: add `"crates/adapters/vett-build"` to `members`; under `[workspace.dependencies]` add `vett-build = { path = "crates/adapters/vett-build" }` and `sysinfo = { version = "0.40", default-features = false, features = ["system"] }`.

`crates/adapters/vett-build/Cargo.toml`:

```toml
[package]
name = "vett-build"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
vett-core.workspace = true
async-trait.workspace = true
futures.workspace = true
rustix.workspace = true
tokio.workspace = true

[dev-dependencies]
tempfile.workspace = true

[lints]
workspace = true
```

`crates/adapters/vett-build/tests/runner.rs`:

```rust
use std::path::Path;
use std::time::{Duration, Instant};

use vett_build::LocalRunner;
use vett_core::build::BuildOutcome;
use vett_core::ports::BuildRunner;

async fn run(cmd: &str, dir: &Path) -> (BuildOutcome, Vec<u8>) {
    let log = dir.join("out.log");
    let started = LocalRunner::new().start(cmd, dir, &log).await.unwrap();
    let outcome = started.done.await;
    (outcome, std::fs::read(&log).unwrap())
}

#[tokio::test]
async fn exit_codes_and_combined_output() {
    let dir = tempfile::tempdir().unwrap();
    let (outcome, log) = run("echo out; echo err >&2; exit 3", dir.path()).await;
    assert_eq!(outcome, BuildOutcome::Exited(3));
    let text = String::from_utf8(log).unwrap();
    assert!(text.contains("out\n") && text.contains("err\n"), "{text}");

    let (outcome, _) = run("pwd > where.txt", dir.path()).await;
    assert_eq!(outcome, BuildOutcome::Exited(0));
    let where_ = std::fs::read_to_string(dir.path().join("where.txt")).unwrap();
    assert_eq!(
        Path::new(where_.trim()).canonicalize().unwrap(),
        dir.path().canonicalize().unwrap()
    );
}

#[tokio::test]
async fn output_without_trailing_newline_is_logged_whole() {
    let dir = tempfile::tempdir().unwrap();
    let (_, log) = run("printf 'line1\\nno newline at end'", dir.path()).await;
    assert_eq!(log, b"line1\nno newline at end");
}

#[tokio::test]
async fn non_utf8_and_large_output_is_logged() {
    let dir = tempfile::tempdir().unwrap();
    let (outcome, log) = run(
        "printf '\\377\\376bad'; head -c 3000000 /dev/zero | tr '\\0' x",
        dir.path(),
    )
    .await;
    assert_eq!(outcome, BuildOutcome::Exited(0));
    assert_eq!(&log[..5], b"\xff\xfebad");
    assert_eq!(log.len(), 5 + 3_000_000);
}

#[tokio::test]
async fn stdin_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (outcome, _) = run("cat", dir.path()).await;
    assert_eq!(outcome, BuildOutcome::Exited(0), "cat must see EOF, not hang");
}

#[tokio::test]
async fn cancel_kills_the_whole_process_group() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("child.pid");
    let log = dir.path().join("out.log");
    let started = LocalRunner::new()
        .start(
            "sleep 300 & echo $! > child.pid; wait",
            dir.path(),
            &log,
        )
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pid_file.exists() || std::fs::read_to_string(&pid_file).unwrap().trim().is_empty() {
        assert!(Instant::now() < deadline, "child never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let child: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();

    (started.cancel)();
    let outcome = tokio::time::timeout(Duration::from_secs(10), started.done)
        .await
        .expect("cancel ends the build");
    assert_eq!(outcome, BuildOutcome::Cancelled);
    let gone = Instant::now() + Duration::from_secs(5);
    while Path::new(&format!("/proc/{child}")).exists() && cfg!(target_os = "linux") {
        // A zombie reaped by init disappears shortly after the kill.
        assert!(Instant::now() < gone, "grandchild {child} survived cancel");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn missing_directory_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let err = LocalRunner::new()
        .start("true", &dir.path().join("nope"), &dir.path().join("x.log"))
        .await
        .err()
        .expect("start fails");
    assert!(err.message.contains("nope"), "{err:?}");
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-build`
Expected: compile error — `vett_build::LocalRunner` does not exist (create `src/lib.rs` with just `//! Local build runner.` first so the crate builds).

- [ ] **Step 3: Implement `LocalRunner`**

`crates/adapters/vett-build/src/lib.rs`:

```rust
//! Runs build commands locally: `sh -c` in a new process group, output appended to a log file.

use std::fs::OpenOptions;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use rustix::process::{Pid, Signal, kill_process_group};
use tokio::sync::Notify;
use vett_core::build::{BuildOutcome, StartedBuild};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::BuildRunner;

/// How long a cancelled build gets after SIGTERM before its group is killed.
pub const KILL_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, Default, Clone)]
pub struct LocalRunner;

impl LocalRunner {
    pub fn new() -> Self {
        Self
    }
}

fn signal_group(pgid: Option<Pid>, signal: Signal) {
    if let Some(pgid) = pgid {
        // The group may already be gone; nothing to do then.
        let _ = kill_process_group(pgid, signal);
    }
}

#[async_trait]
impl BuildRunner for LocalRunner {
    async fn start(
        &self,
        command: &str,
        cwd: &Path,
        log: &Path,
    ) -> Result<StartedBuild, PortError> {
        if !cwd.is_dir() {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("build directory {} does not exist", cwd.display()),
            ));
        }
        if let Some(dir) = log.parent() {
            std::fs::create_dir_all(dir).map_err(|e| {
                PortError::internal(format!("cannot create {}: {e}", dir.display()))
            })?;
        }
        let out = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .map_err(|e| PortError::internal(format!("cannot open {}: {e}", log.display())))?;
        let err = out
            .try_clone()
            .map_err(|e| PortError::internal(format!("cannot open {}: {e}", log.display())))?;
        let mut child = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .process_group(0)
            .spawn()
            .map_err(|e| PortError::internal(format!("cannot start sh: {e}")))?;
        // The child leads its own group, so its pid is the group id.
        let pgid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        let cancelled = Arc::new(Notify::new());
        let trigger = cancelled.clone();
        let done = async move {
            tokio::select! {
                status = child.wait() => match status {
                    Ok(s) => match (s.code(), s.signal()) {
                        (Some(code), _) => BuildOutcome::Exited(code),
                        (None, Some(sig)) => BuildOutcome::Signalled(sig),
                        (None, None) => BuildOutcome::Error("unknown exit status".into()),
                    },
                    Err(e) => BuildOutcome::Error(e.to_string()),
                },
                () = cancelled.notified() => {
                    signal_group(pgid, Signal::TERM);
                    if tokio::time::timeout(KILL_GRACE, child.wait()).await.is_err() {
                        signal_group(pgid, Signal::KILL);
                        let _ = child.wait().await;
                    }
                    // Grandchildren that ignored SIGTERM, still in the group, go too.
                    signal_group(pgid, Signal::KILL);
                    BuildOutcome::Cancelled
                }
            }
        }
        .boxed();
        Ok(StartedBuild {
            // `notify_one` stores a permit, so a cancel before `done` is polled still counts.
            cancel: Box::new(move || trigger.notify_one()),
            done,
        })
    }
}
```

If `rustix` in the workspace lacks `kill_process_group` under the `process` feature, check `rustix::process` docs for the 1.x name (it is `kill_process_group(pgid: Pid, sig: Signal)` in rustix 1.1); `Pid::from_raw` returns `Option<Pid>`. If `Signal::TERM`/`Signal::KILL` are named `Signal::Term`/`Signal::Kill` in the pinned rustix version, use those (M1's `lock.rs` uses `Signal::TERM`, so the uppercase form is expected).

- [ ] **Step 4: Run the runner tests and confirm they pass**

Run: `justrust test -p vett-build`
Expected: PASS (6 tests).

- [ ] **Step 5: `SysinfoLoad`**

Add to `crates/adapters/vett-system/Cargo.toml` `[dependencies]`: `sysinfo.workspace = true`.

Append to `crates/adapters/vett-system/src/lib.rs`:

```rust
use std::sync::Mutex;

use sysinfo::{MemoryRefreshKind, RefreshKind, System};
use vett_core::build::LoadSnapshot;
use vett_core::ports::SystemLoad;

/// Live CPU count, 1-minute load average and available memory.
pub struct SysinfoLoad {
    system: Mutex<System>,
    cpus: usize,
}

impl SysinfoLoad {
    pub fn new() -> Self {
        let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        Self {
            system: Mutex::new(System::new_with_specifics(
                RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
            )),
            cpus,
        }
    }
}

impl Default for SysinfoLoad {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemLoad for SysinfoLoad {
    fn snapshot(&self) -> LoadSnapshot {
        let mut system = self
            .system
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        LoadSnapshot {
            cpus: self.cpus,
            load1: System::load_average().one,
            free_mem: system.available_memory(),
        }
    }
}
```

and to its `tests` module:

```rust
    #[test]
    fn load_snapshot_is_plausible() {
        let snap = SysinfoLoad::new().snapshot();
        assert!(snap.cpus >= 1);
        assert!(snap.load1 >= 0.0);
        assert!(snap.free_mem > 0);
    }
```

If sysinfo 0.40 names the refresh-kind constructors differently (`new()` instead of `nothing()`), follow the 0.40 docs; the behaviour needed is "refresh RAM only".

- [ ] **Step 6: Run and confirm**

Run: `justrust test -p vett-system -p vett-build`
Expected: PASS. Then `cargo deny check` — expected: ok (sysinfo is MIT).

- [ ] **Step 7: Commit**

```bash
git add Cargo.toml Cargo.lock crates/adapters/vett-build crates/adapters/vett-system
git commit -m "feat(build): local runner in its own process group; sysinfo load"
```

---
### Task 10: Persist build jobs; fake runner and fake load

**Files:**
- Modify: `crates/adapters/vett-store-sqlite/src/lib.rs` (migration 3, `impl BuildStore`)
- Modify: `crates/vett-testkit/src/fakes.rs` (`impl BuildStore for MemStore`, `FakeRunner`, `FakeLoad`), `crates/vett-testkit/src/builders.rs` (`build_job`), `crates/vett-testkit/src/contract.rs` (`build_store_contract`), `crates/vett-testkit/Cargo.toml` (`futures`)
- Test: `crates/adapters/vett-store-sqlite/tests/store.rs`, `crates/vett-testkit/tests/mem_store.rs`, `crates/vett-testkit/tests/fake_runner.rs`

**Interfaces:**
- Consumes: `BuildStore`, `BuildRunner`, `SystemLoad`, `BuildJob`, `BuildState`, `BuildOutcome`, `StartedBuild`, `LoadSnapshot` (Task 8).
- Produces:
  - `impl BuildStore for SqliteStore` and `for MemStore`.
  - `vett_testkit::builders::build_job(n: u128, command: &str, queued: &str) -> BuildJob` (state `Queued`, priority `Interactive`, cwd `/src/widget`, requested_by `octocat`, log `/logs/<n>.log`, no project or task).
  - `vett_testkit::contract::build_store_contract<S: BuildStore + 'static>(make: impl Fn() -> Arc<S>)`.
  - `FakeRunner` (`Default`): `started(&self) -> Vec<String>` (commands, in start order), `finish(&self, command: &str, outcome: BuildOutcome)` (resolves that build's `done`; panics if it is not running), `fail_next_start(&self, error: PortError)`. Its `cancel` resolves `done` with `BuildOutcome::Cancelled`.
  - `FakeLoad`: `FakeLoad::idle()` (16 CPUs, load 0.0, 64 GiB free), `set(&self, snapshot: LoadSnapshot)`.

- [ ] **Step 1: Write the failing tests**

Append to `crates/vett-testkit/src/builders.rs`:

```rust
pub fn build_job(n: u128, command: &str, queued: &str) -> vett_core::build::BuildJob {
    use vett_core::build::{BuildJob, BuildPriority, BuildState};
    BuildJob {
        id: vett_core::ids::BuildJobId(Uuid::from_u128(n)),
        project: None,
        task: None,
        command: command.to_string(),
        cwd: PathBuf::from("/src/widget"),
        priority: BuildPriority::Interactive,
        state: BuildState::Queued,
        requested_by: "octocat".to_string(),
        queued_at: ts(queued),
        started_at: None,
        finished_at: None,
        exit_code: None,
        reason: None,
        log: PathBuf::from(format!("/logs/{n}.log")),
    }
}
```

Append to `crates/vett-testkit/src/contract.rs`:

```rust
use vett_core::build::{BuildPriority, BuildState};
use vett_core::ports::BuildStore;

use crate::builders::build_job;

/// Behaviour every `BuildStore` must have. `make` returns an empty store.
pub async fn build_store_contract<S: BuildStore + 'static>(make: impl Fn() -> Arc<S>) {
    let store = make();
    let mut a = build_job(1, "make a", "2026-11-26T12:00:00Z");
    a.project = Some(ProjectId(Uuid::from_u128(7)));
    a.task = Some(vett_core::ids::TaskId(Uuid::from_u128(8)));
    a.priority = BuildPriority::Background;
    let b = build_job(2, "make b", "2026-11-26T12:00:01Z");
    let c = build_job(3, "make c", "2026-11-26T12:00:02Z");
    for job in [&a, &b, &c] {
        store.insert_build(job).await.unwrap();
    }
    assert_eq!(store.get_build(a.id).await.unwrap(), Some(a.clone()));
    let dup = store.insert_build(&a).await.unwrap_err();
    assert_eq!(dup.kind, PortErrorKind::Conflict);

    let all: Vec<_> = store
        .list_builds(&[], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|j| j.id)
        .collect();
    assert_eq!(all, vec![c.id, b.id, a.id], "newest first");
    assert_eq!(store.list_builds(&[], 2).await.unwrap().len(), 2);

    let mut done = b.clone();
    done.state = BuildState::Failed;
    done.started_at = Some(ts("2026-11-26T12:00:05Z"));
    done.finished_at = Some(ts("2026-11-26T12:00:09Z"));
    done.exit_code = Some(2);
    done.reason = Some("why".into());
    assert!(store.update_build(&done).await.unwrap());
    assert_eq!(store.get_build(b.id).await.unwrap(), Some(done.clone()));

    let queued: Vec<_> = store
        .list_builds(&[BuildState::Queued], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|j| j.id)
        .collect();
    assert_eq!(queued, vec![c.id, a.id]);
    let finished = store
        .list_builds(&[BuildState::Failed, BuildState::Succeeded], 10)
        .await
        .unwrap();
    assert_eq!(finished, vec![done]);

    let ghost = build_job(99, "x", "2026-11-26T12:00:00Z");
    assert!(!store.update_build(&ghost).await.unwrap());
}
```

Append to `crates/vett-testkit/tests/mem_store.rs`:

```rust
#[tokio::test]
async fn mem_store_satisfies_build_store_contract() {
    vett_testkit::contract::build_store_contract(|| Arc::new(MemStore::default())).await;
}
```

Append to `crates/adapters/vett-store-sqlite/tests/store.rs`:

```rust
#[tokio::test]
async fn sqlite_store_satisfies_build_store_contract() {
    vett_testkit::contract::build_store_contract(|| {
        Arc::new(SqliteStore::open_in_memory().unwrap())
    })
    .await;
}
```

`crates/vett-testkit/tests/fake_runner.rs`:

```rust
use std::path::Path;

use vett_core::build::{BuildOutcome, LoadSnapshot};
use vett_core::error::PortError;
use vett_core::ports::{BuildRunner, SystemLoad};
use vett_testkit::fakes::{FakeLoad, FakeRunner};

#[tokio::test]
async fn fake_runner_is_driven_by_the_test() {
    let runner = FakeRunner::default();
    let a = runner.start("make a", Path::new("/w"), Path::new("/l")).await.unwrap();
    let b = runner.start("make b", Path::new("/w"), Path::new("/l")).await.unwrap();
    assert_eq!(runner.started(), vec!["make a", "make b"]);

    runner.finish("make a", BuildOutcome::Exited(2));
    assert_eq!(a.done.await, BuildOutcome::Exited(2));
    (b.cancel)();
    assert_eq!(b.done.await, BuildOutcome::Cancelled);

    runner.fail_next_start(PortError::internal("no sh"));
    assert!(runner.start("make c", Path::new("/w"), Path::new("/l")).await.is_err());
    assert_eq!(runner.started().len(), 2, "a failed start is not recorded");
}

#[test]
fn fake_load_is_settable() {
    let load = FakeLoad::idle();
    assert_eq!(load.snapshot().cpus, 16);
    load.set(LoadSnapshot {
        cpus: 2,
        load1: 5.0,
        free_mem: 1,
    });
    assert_eq!(load.snapshot().cpus, 2);
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-testkit -p vett-store-sqlite`
Expected: compile errors — `BuildStore` not implemented, no `FakeRunner`/`FakeLoad`.

- [ ] **Step 3: SQLite**

Add a third element to `MIGRATIONS` in `crates/adapters/vett-store-sqlite/src/lib.rs`:

```rust
    r"
CREATE TABLE builds (
    id           TEXT PRIMARY KEY,
    project_id   TEXT,
    task_id      TEXT,
    command      TEXT NOT NULL,
    cwd          TEXT NOT NULL,
    priority     TEXT NOT NULL,
    state        TEXT NOT NULL,
    requested_by TEXT NOT NULL,
    queued_at    TEXT NOT NULL,
    started_at   TEXT,
    finished_at  TEXT,
    exit_code    INTEGER,
    reason       TEXT,
    log          TEXT NOT NULL
);
CREATE INDEX builds_by_state ON builds (state, queued_at);
",
```

`project_id`/`task_id` have no foreign keys on purpose: build history must survive a project being removed.

Implementation:

```rust
const BUILD_COLUMNS: &str = "id, project_id, task_id, command, cwd, priority, state, \
                             requested_by, queued_at, started_at, finished_at, exit_code, \
                             reason, log";

fn path_text(p: &Path, what: &str) -> Result<String, PortError> {
    p.to_str().map(str::to_string).ok_or_else(|| {
        PortError::new(PortErrorKind::Invalid, format!("{what} path is not valid UTF-8"))
    })
}

fn opt_ts(s: Option<String>) -> Result<Option<Timestamp>, PortError> {
    s.map(|v| v.parse::<Timestamp>().map_err(corrupt)).transpose()
}

fn build_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<BuildJob, PortError>> {
    let id: String = row.get(0)?;
    let project: Option<String> = row.get(1)?;
    let task: Option<String> = row.get(2)?;
    let priority: String = row.get(5)?;
    let state: String = row.get(6)?;
    let queued_at: String = row.get(8)?;
    let started_at: Option<String> = row.get(9)?;
    let finished_at: Option<String> = row.get(10)?;
    let cwd: String = row.get(4)?;
    let log: String = row.get(13)?;
    let command: String = row.get(3)?;
    let requested_by: String = row.get(7)?;
    let exit_code: Option<i32> = row.get(11)?;
    let reason: Option<String> = row.get(12)?;
    Ok((|| {
        Ok(BuildJob {
            id: id.parse::<BuildJobId>().map_err(corrupt)?,
            project: project
                .map(|p| p.parse::<ProjectId>().map_err(corrupt))
                .transpose()?,
            task: task.map(|t| t.parse::<TaskId>().map_err(corrupt)).transpose()?,
            command,
            cwd: PathBuf::from(cwd),
            priority: BuildPriority::parse(&priority)
                .ok_or_else(|| corrupt(format!("build priority {priority}")))?,
            state: BuildState::parse(&state)
                .ok_or_else(|| corrupt(format!("build state {state}")))?,
            requested_by,
            queued_at: queued_at.parse::<Timestamp>().map_err(corrupt)?,
            started_at: opt_ts(started_at)?,
            finished_at: opt_ts(finished_at)?,
            exit_code,
            reason,
            log: PathBuf::from(log),
        })
    })())
}

#[async_trait]
impl BuildStore for SqliteStore {
    async fn insert_build(&self, job: &BuildJob) -> Result<(), PortError> {
        let j = job.clone();
        self.call(move |c| {
            c.execute(
                &format!(
                    "INSERT INTO builds ({BUILD_COLUMNS}) VALUES \
                     (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
                ),
                params![
                    j.id.to_string(),
                    j.project.map(|p| p.to_string()),
                    j.task.map(|t| t.to_string()),
                    j.command,
                    path_text(&j.cwd, "build directory")?,
                    j.priority.as_str(),
                    j.state.as_str(),
                    j.requested_by,
                    j.queued_at.to_string(),
                    j.started_at.map(|t| t.to_string()),
                    j.finished_at.map(|t| t.to_string()),
                    j.exit_code,
                    j.reason,
                    path_text(&j.log, "log")?,
                ],
            )
            .map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }

    async fn update_build(&self, job: &BuildJob) -> Result<bool, PortError> {
        let j = job.clone();
        self.call(move |c| {
            Ok(c.execute(
                "UPDATE builds SET priority = ?2, state = ?3, started_at = ?4, \
                 finished_at = ?5, exit_code = ?6, reason = ?7 WHERE id = ?1",
                params![
                    j.id.to_string(),
                    j.priority.as_str(),
                    j.state.as_str(),
                    j.started_at.map(|t| t.to_string()),
                    j.finished_at.map(|t| t.to_string()),
                    j.exit_code,
                    j.reason,
                ],
            )
            .map_err(|e| sql_err(&e))?
                > 0)
        })
        .await
    }

    async fn get_build(&self, id: BuildJobId) -> Result<Option<BuildJob>, PortError> {
        self.call(move |c| {
            c.query_row(
                &format!("SELECT {BUILD_COLUMNS} FROM builds WHERE id = ?1"),
                [id.to_string()],
                build_row,
            )
            .optional()
            .map_err(|e| sql_err(&e))?
            .transpose()
        })
        .await
    }

    async fn list_builds(
        &self,
        states: &[BuildState],
        limit: u32,
    ) -> Result<Vec<BuildJob>, PortError> {
        let states: Vec<&'static str> = states.iter().map(|s| s.as_str()).collect();
        self.call(move |c| {
            let filter = if states.is_empty() {
                String::new()
            } else {
                let marks = vec!["?"; states.len()].join(", ");
                format!("WHERE state IN ({marks})")
            };
            let mut stmt = c
                .prepare(&format!(
                    "SELECT {BUILD_COLUMNS} FROM builds {filter} \
                     ORDER BY queued_at DESC, id DESC LIMIT {limit}"
                ))
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(states.iter()), build_row)
                .map_err(|e| sql_err(&e))?;
            rows.map(|r| r.map_err(|e| sql_err(&e)).and_then(|j| j))
                .collect()
        })
        .await
    }
}
```

Imports to add: `vett_core::build::{BuildJob, BuildPriority, BuildState}`, `vett_core::ids::BuildJobId`, `vett_core::ports::BuildStore`. `limit` is a `u32`, so formatting it into the SQL is injection-free.

- [ ] **Step 4: MemStore, FakeRunner, FakeLoad**

Add `futures.workspace = true` to `[dependencies]` of `crates/vett-testkit/Cargo.toml`. In `crates/vett-testkit/src/fakes.rs`, add a field `builds: Mutex<Vec<BuildJob>>` to `MemStore`, and:

```rust
#[async_trait]
impl BuildStore for MemStore {
    async fn insert_build(&self, job: &BuildJob) -> Result<(), PortError> {
        let mut builds = self.builds.lock().unwrap();
        if builds.iter().any(|b| b.id == job.id) {
            return Err(PortError::new(PortErrorKind::Conflict, "build id already used"));
        }
        builds.push(job.clone());
        Ok(())
    }

    async fn update_build(&self, job: &BuildJob) -> Result<bool, PortError> {
        let mut builds = self.builds.lock().unwrap();
        match builds.iter_mut().find(|b| b.id == job.id) {
            Some(stored) => {
                *stored = job.clone();
                Ok(true)
            }
            None => Ok(false),
        }
    }

    async fn get_build(&self, id: BuildJobId) -> Result<Option<BuildJob>, PortError> {
        Ok(self.builds.lock().unwrap().iter().find(|b| b.id == id).cloned())
    }

    async fn list_builds(
        &self,
        states: &[BuildState],
        limit: u32,
    ) -> Result<Vec<BuildJob>, PortError> {
        let mut out: Vec<BuildJob> = self
            .builds
            .lock()
            .unwrap()
            .iter()
            .filter(|b| states.is_empty() || states.contains(&b.state))
            .cloned()
            .collect();
        out.sort_by(|a, b| (b.queued_at, b.id).cmp(&(a.queued_at, a.id)));
        out.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(out)
    }
}

/// A `BuildRunner` the test drives: builds run until `finish` or `cancel`.
#[derive(Default)]
pub struct FakeRunner {
    running: Arc<Mutex<Vec<(String, futures::channel::oneshot::Sender<BuildOutcome>)>>>,
    started: Mutex<Vec<String>>,
    fail_next: Mutex<Option<PortError>>,
}

impl FakeRunner {
    pub fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }

    /// Ends the oldest running build with this command.
    pub fn finish(&self, command: &str, outcome: BuildOutcome) {
        let mut running = self.running.lock().unwrap();
        let index = running
            .iter()
            .position(|(c, _)| c == command)
            .unwrap_or_else(|| panic!("`{command}` is not running"));
        let (_, tx) = running.remove(index);
        let _ = tx.send(outcome);
    }

    pub fn fail_next_start(&self, error: PortError) {
        *self.fail_next.lock().unwrap() = Some(error);
    }
}

#[async_trait]
impl BuildRunner for FakeRunner {
    async fn start(
        &self,
        command: &str,
        _cwd: &Path,
        _log: &Path,
    ) -> Result<StartedBuild, PortError> {
        if let Some(error) = self.fail_next.lock().unwrap().take() {
            return Err(error);
        }
        let (tx, rx) = futures::channel::oneshot::channel();
        self.started.lock().unwrap().push(command.to_string());
        self.running.lock().unwrap().push((command.to_string(), tx));
        let running = self.running.clone();
        let cancel_command = command.to_string();
        Ok(StartedBuild {
            // Tests use distinct commands, so the command identifies the build.
            cancel: Box::new(move || {
                let mut running = running.lock().unwrap();
                if let Some(i) = running.iter().position(|(c, _)| *c == cancel_command) {
                    let (_, tx) = running.remove(i);
                    let _ = tx.send(BuildOutcome::Cancelled);
                }
            }),
            done: Box::pin(async move {
                rx.await
                    .unwrap_or_else(|_| BuildOutcome::Error("fake runner dropped".into()))
            }),
        })
    }
}

pub struct FakeLoad(Mutex<LoadSnapshot>);

impl FakeLoad {
    pub fn idle() -> Self {
        Self(Mutex::new(LoadSnapshot {
            cpus: 16,
            load1: 0.0,
            free_mem: 64 * 1024 * 1024 * 1024,
        }))
    }

    pub fn set(&self, snapshot: LoadSnapshot) {
        *self.0.lock().unwrap() = snapshot;
    }
}

impl SystemLoad for FakeLoad {
    fn snapshot(&self) -> LoadSnapshot {
        self.0.lock().unwrap().clone()
    }
}
```

Imports: `std::sync::Arc`, `vett_core::build::{BuildJob, BuildOutcome, BuildState, LoadSnapshot, StartedBuild}`, `vett_core::ids::BuildJobId`, `vett_core::ports::{BuildRunner, BuildStore, SystemLoad}`.

- [ ] **Step 5: Run the tests and confirm they pass**

Run: `justrust test -p vett-testkit -p vett-store-sqlite`
Expected: PASS — both stores pass all three store contracts; the fake runner test passes.

- [ ] **Step 6: Commit**

```bash
git add crates/adapters/vett-store-sqlite crates/vett-testkit
git commit -m "feat(store): persist build jobs; fake runner and load"
```

---

### Task 11: BuildService

**Files:**
- Create: `crates/vett-core/src/services/builds.rs`
- Modify: `crates/vett-core/src/services/mod.rs` (`pub mod builds;`)
- Test: `crates/vett-core/tests/builds.rs`

**Interfaces:**
- Consumes: everything from Task 8; `FakeRunner`, `FakeLoad`, `MemStore` as `BuildStore` (Task 10); `EventLog`.
- Produces:
  - `pub struct NewBuild { pub project: Option<ProjectId>, pub task: Option<TaskId>, pub command: String, pub cwd: PathBuf, pub priority: BuildPriority, pub requested_by: String }`
  - `pub struct BuildService` with:
    - `BuildService::new(store: Arc<dyn BuildStore>, runner: Arc<dyn BuildRunner>, load: Arc<dyn SystemLoad>, clock: Arc<dyn Clock>, ids: Arc<dyn IdGen>, events: Arc<EventLog>, log_dir: PathBuf, limits: BuildLimits) -> Self`
    - `async fn submit(&self, new: NewBuild) -> CoreResult<BuildJob>` — `Invalid` for an empty command; emits `build.queued`.
    - `async fn pump(self: &Arc<Self>) -> CoreResult<Vec<BoxFuture<'static, ()>>>` — starts every build the policy admits; each returned future must be spawned; it resolves after the build ended and its outcome was recorded. The caller should call `pump` again after one resolves.
    - `async fn cancel(&self, id: BuildJobId, reason: String) -> CoreResult<BuildJob>` — queued: cancelled now; running: asks the runner (state becomes `cancelled` when the future records it); finished: `InvalidTransition`.
    - `async fn recover(&self) -> CoreResult<usize>` — marks every `queued`/`running` row `cancelled` with reason `daemon restarted`; returns how many.
    - `async fn shutdown(&self) -> CoreResult<()>` — cancels queued builds (reason `daemon stopped`) and asks running ones to stop.
    - `async fn running_count(&self) -> usize`, `async fn queued_count(&self) -> CoreResult<usize>`, `fn wait_reason(&self) -> Option<String>`.
    - `async fn get(&self, id: BuildJobId) -> CoreResult<BuildJob>`, `async fn list(&self, states: &[BuildState], limit: u32) -> CoreResult<Vec<BuildJob>>`, `async fn resolve(&self, key: &str) -> CoreResult<BuildJob>` (full id, or a unique prefix of at least 4 characters among the 500 newest).
  - Outcome mapping: `Exited(0)` → `succeeded`; `Exited(n)` → `failed`, `exit_code = n`; `Signalled(s)` → `failed`, reason `killed by signal s`; `Error(e)` → `failed`, reason `e`; `Cancelled` → `cancelled`, reason kept from `cancel` (default `cancelled`). A start failure → `failed` with the error message as reason. Events: `build.started`, `build.succeeded`, `build.failed`, `build.cancelled`, each with the job as payload and `project` set.

- [ ] **Step 1: Write the failing tests**

`crates/vett-core/tests/builds.rs`:

```rust
use std::path::PathBuf;
use std::sync::Arc;

use vett_core::build::{BuildLimits, BuildOutcome, BuildPriority, BuildState, LoadSnapshot};
use vett_core::error::{CoreError, PortError};
use vett_core::event::EventKind;
use vett_core::ports::BuildStore;
use vett_core::services::builds::{BuildService, NewBuild};
use vett_core::services::events::EventLog;
use vett_testkit::builders::build_job;
use vett_testkit::fakes::{FakeLoad, FakeRunner, FixedClock, MemStore, RecordingPublisher, SeqIds};

struct H {
    store: Arc<MemStore>,
    runner: Arc<FakeRunner>,
    load: Arc<FakeLoad>,
    publisher: Arc<RecordingPublisher>,
    builds: Arc<BuildService>,
}

fn harness(max: usize) -> H {
    let store = Arc::new(MemStore::default());
    let runner = Arc::new(FakeRunner::default());
    let load = Arc::new(FakeLoad::idle());
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(store.clone(), clock.clone(), publisher.clone()));
    let mut limits = BuildLimits::for_cpus(16);
    limits.max_concurrent = max;
    let builds = Arc::new(BuildService::new(
        store.clone(),
        runner.clone(),
        load.clone(),
        clock,
        Arc::new(SeqIds::default()),
        events,
        PathBuf::from("/logs"),
        limits,
    ));
    H {
        store,
        runner,
        load,
        publisher,
        builds,
    }
}

fn new(command: &str, priority: BuildPriority) -> NewBuild {
    NewBuild {
        project: None,
        task: None,
        command: command.to_string(),
        cwd: PathBuf::from("/src/widget"),
        priority,
        requested_by: "octocat".to_string(),
    }
}

fn kinds(h: &H) -> Vec<EventKind> {
    h.publisher.events().iter().map(|e| e.kind).collect()
}

#[tokio::test]
async fn second_build_waits_for_the_slot() {
    let h = harness(1);
    let a = h.builds.submit(new("make a", BuildPriority::Interactive)).await.unwrap();
    let b = h.builds.submit(new("make b", BuildPriority::Interactive)).await.unwrap();
    assert_eq!(a.log, PathBuf::from(format!("/logs/{}.log", a.id)));

    let running = h.builds.pump().await.unwrap();
    assert_eq!(running.len(), 1);
    assert_eq!(h.runner.started(), vec!["make a"]);
    assert_eq!(h.builds.get(a.id).await.unwrap().state, BuildState::Running);
    assert_eq!(h.builds.get(b.id).await.unwrap().state, BuildState::Queued);
    assert_eq!(
        h.builds.wait_reason().as_deref(),
        Some("all 1 build slots are busy")
    );
    assert_eq!((h.builds.running_count().await, h.builds.queued_count().await.unwrap()), (1, 1));

    let task = tokio::spawn(running.into_iter().next().unwrap());
    h.runner.finish("make a", BuildOutcome::Exited(0));
    task.await.unwrap();
    let a = h.builds.get(a.id).await.unwrap();
    assert_eq!(a.state, BuildState::Succeeded);
    assert_eq!(a.exit_code, Some(0));
    assert!(a.finished_at.is_some());

    assert_eq!(h.builds.pump().await.unwrap().len(), 1);
    assert_eq!(h.runner.started(), vec!["make a", "make b"]);
    assert_eq!(h.builds.wait_reason(), None);
    assert_eq!(
        kinds(&h),
        vec![
            EventKind::BuildQueued,
            EventKind::BuildQueued,
            EventKind::BuildStarted,
            EventKind::BuildSucceeded,
            EventKind::BuildStarted
        ]
    );
}

#[tokio::test]
async fn interactive_builds_jump_the_queue() {
    let h = harness(1);
    h.builds.submit(new("background", BuildPriority::Background)).await.unwrap();
    h.builds.submit(new("interactive", BuildPriority::Interactive)).await.unwrap();
    h.builds.pump().await.unwrap();
    assert_eq!(h.runner.started(), vec!["interactive"]);
}

#[tokio::test]
async fn load_guard_holds_back_only_the_second_build() {
    let h = harness(4);
    h.load.set(LoadSnapshot {
        cpus: 4,
        load1: 10.0,
        free_mem: 64 << 30,
    });
    h.builds.submit(new("a", BuildPriority::Interactive)).await.unwrap();
    h.builds.submit(new("b", BuildPriority::Interactive)).await.unwrap();
    assert_eq!(h.builds.pump().await.unwrap().len(), 1, "nothing running: load ignored");
    assert!(h.builds.wait_reason().unwrap().starts_with("system load 10.0"));
}

#[tokio::test]
async fn failures_are_recorded_with_reasons() {
    let h = harness(4);
    let exit = h.builds.submit(new("exit", BuildPriority::Interactive)).await.unwrap();
    let sig = h.builds.submit(new("sig", BuildPriority::Interactive)).await.unwrap();
    let futures = h.builds.pump().await.unwrap();
    let handles: Vec<_> = futures.into_iter().map(tokio::spawn).collect();
    h.runner.finish("exit", BuildOutcome::Exited(2));
    h.runner.finish("sig", BuildOutcome::Signalled(9));
    for handle in handles {
        handle.await.unwrap();
    }
    let exit = h.builds.get(exit.id).await.unwrap();
    assert_eq!((exit.state, exit.exit_code), (BuildState::Failed, Some(2)));
    let sig = h.builds.get(sig.id).await.unwrap();
    assert_eq!(sig.state, BuildState::Failed);
    assert_eq!(sig.reason.as_deref(), Some("killed by signal 9"));

    h.runner.fail_next_start(PortError::internal("cannot start sh"));
    let broken = h.builds.submit(new("broken", BuildPriority::Interactive)).await.unwrap();
    let next = h.builds.submit(new("next", BuildPriority::Interactive)).await.unwrap();
    h.builds.pump().await.unwrap();
    let broken = h.builds.get(broken.id).await.unwrap();
    assert_eq!(broken.state, BuildState::Failed);
    assert_eq!(broken.reason.as_deref(), Some("cannot start sh"));
    assert_eq!(h.builds.get(next.id).await.unwrap().state, BuildState::Running);
}

#[tokio::test]
async fn cancel_queued_running_and_finished() {
    let h = harness(1);
    let a = h.builds.submit(new("a", BuildPriority::Interactive)).await.unwrap();
    let b = h.builds.submit(new("b", BuildPriority::Interactive)).await.unwrap();
    let running = h.builds.pump().await.unwrap();

    let b = h.builds.cancel(b.id, "cancelled by octocat".into()).await.unwrap();
    assert_eq!(b.state, BuildState::Cancelled);
    assert_eq!(b.reason.as_deref(), Some("cancelled by octocat"));

    let task = tokio::spawn(running.into_iter().next().unwrap());
    let pending = h.builds.cancel(a.id, "interrupted".into()).await.unwrap();
    assert_eq!(pending.state, BuildState::Running, "the runner records the end");
    task.await.unwrap();
    let a = h.builds.get(a.id).await.unwrap();
    assert_eq!(a.state, BuildState::Cancelled);
    assert_eq!(a.reason.as_deref(), Some("interrupted"));
    assert_eq!(h.builds.running_count().await, 0);

    assert!(matches!(
        h.builds.cancel(a.id, "again".into()).await.unwrap_err(),
        CoreError::InvalidTransition { .. }
    ));
}

#[tokio::test]
async fn recover_cancels_leftover_builds() {
    let h = harness(1);
    let mut running = build_job(1, "was running", "2026-11-26T11:00:00Z");
    running.state = BuildState::Running;
    let queued = build_job(2, "was queued", "2026-11-26T11:00:01Z");
    let mut done = build_job(3, "was done", "2026-11-26T11:00:02Z");
    done.state = BuildState::Succeeded;
    for job in [&running, &queued, &done] {
        h.store.insert_build(job).await.unwrap();
    }
    assert_eq!(h.builds.recover().await.unwrap(), 2);
    for id in [running.id, queued.id] {
        let job = h.builds.get(id).await.unwrap();
        assert_eq!(job.state, BuildState::Cancelled);
        assert_eq!(job.reason.as_deref(), Some("daemon restarted"));
        assert!(job.finished_at.is_some());
    }
    assert_eq!(h.builds.get(done.id).await.unwrap().state, BuildState::Succeeded);
    assert!(h.builds.pump().await.unwrap().is_empty(), "nothing is restarted");
}

#[tokio::test]
async fn shutdown_cancels_everything() {
    let h = harness(1);
    let a = h.builds.submit(new("a", BuildPriority::Interactive)).await.unwrap();
    let b = h.builds.submit(new("b", BuildPriority::Interactive)).await.unwrap();
    let task = tokio::spawn(h.builds.pump().await.unwrap().into_iter().next().unwrap());
    h.builds.shutdown().await.unwrap();
    task.await.unwrap();
    assert_eq!(h.builds.get(a.id).await.unwrap().state, BuildState::Cancelled);
    let b = h.builds.get(b.id).await.unwrap();
    assert_eq!(b.state, BuildState::Cancelled);
    assert_eq!(b.reason.as_deref(), Some("daemon stopped"));
}

#[tokio::test]
async fn resolve_by_prefix_and_reject_empty_commands() {
    let h = harness(1);
    let a = h.builds.submit(new("a", BuildPriority::Interactive)).await.unwrap();
    let full = a.id.to_string();
    assert_eq!(h.builds.resolve(&full).await.unwrap().id, a.id);
    // SeqIds ids differ only in the last digit; while `a` is the only build, a prefix is unique.
    assert_eq!(h.builds.resolve(&full[..full.len() - 1]).await.unwrap().id, a.id);
    h.builds.submit(new("b", BuildPriority::Interactive)).await.unwrap();
    assert!(matches!(
        h.builds.resolve(&full[..8]).await.unwrap_err(),
        CoreError::Invalid { .. }
    ));
    assert!(matches!(
        h.builds.resolve("abc").await.unwrap_err(),
        CoreError::Invalid { .. }
    ));
    assert!(matches!(
        h.builds.resolve("ffffffff").await.unwrap_err(),
        CoreError::NotFound { .. }
    ));
    assert!(matches!(
        h.builds.submit(new("   ", BuildPriority::Interactive)).await.unwrap_err(),
        CoreError::Invalid { .. }
    ));
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-core --test builds`
Expected: compile error — unresolved import `vett_core::services::builds`.

- [ ] **Step 3: Implement `BuildService`**

`crates/vett-core/src/services/builds.rs`:

```rust
//! The machine-wide build queue: admits builds by priority and load, runs them through the
//! `BuildRunner` port, and records how they ended.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use futures::future::BoxFuture;

use crate::build::{
    Admission, BuildJob, BuildLimits, BuildOutcome, BuildPriority, BuildState, next_admission,
};
use crate::error::{CoreError, CoreResult};
use crate::event::{EventKind, NewEvent};
use crate::ids::{BuildJobId, ProjectId, TaskId};
use crate::ports::{BuildRunner, BuildStore, Clock, IdGen, SystemLoad};
use crate::services::events::EventLog;

/// More queued builds than this is not a queue any more; `pump` looks at this many.
const QUEUE_WINDOW: u32 = 10_000;
const RESOLVE_WINDOW: u32 = 500;
const MIN_PREFIX: usize = 4;

#[derive(Debug, Clone)]
pub struct NewBuild {
    pub project: Option<ProjectId>,
    pub task: Option<TaskId>,
    pub command: String,
    pub cwd: PathBuf,
    pub priority: BuildPriority,
    pub requested_by: String,
}

type Cancel = Box<dyn Fn() + Send + Sync>;

pub struct BuildService {
    store: Arc<dyn BuildStore>,
    runner: Arc<dyn BuildRunner>,
    load: Arc<dyn SystemLoad>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    events: Arc<EventLog>,
    log_dir: PathBuf,
    limits: BuildLimits,
    /// Running builds' cancel handles. Held while admitting, cancelling and finishing, so
    /// those never interleave.
    running: futures::lock::Mutex<HashMap<BuildJobId, Cancel>>,
    wait_reason: Mutex<Option<String>>,
}

impl BuildService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<dyn BuildStore>,
        runner: Arc<dyn BuildRunner>,
        load: Arc<dyn SystemLoad>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
        events: Arc<EventLog>,
        log_dir: PathBuf,
        limits: BuildLimits,
    ) -> Self {
        Self {
            store,
            runner,
            load,
            clock,
            ids,
            events,
            log_dir,
            limits,
            running: futures::lock::Mutex::new(HashMap::new()),
            wait_reason: Mutex::new(None),
        }
    }

    pub async fn submit(&self, new: NewBuild) -> CoreResult<BuildJob> {
        if new.command.trim().is_empty() {
            return Err(CoreError::Invalid {
                message: "the build command is empty".to_string(),
                hint: Some("pass the command after `--`, e.g. `vett build run -- make`".to_string()),
            });
        }
        let id = BuildJobId(self.ids.new_uuid());
        let job = BuildJob {
            id,
            project: new.project,
            task: new.task,
            command: new.command,
            cwd: new.cwd,
            priority: new.priority,
            state: BuildState::Queued,
            requested_by: new.requested_by,
            queued_at: self.clock.now(),
            started_at: None,
            finished_at: None,
            exit_code: None,
            reason: None,
            log: self.log_dir.join(format!("{id}.log")),
        };
        self.store.insert_build(&job).await?;
        self.emit(EventKind::BuildQueued, &job).await?;
        Ok(job)
    }

    pub async fn pump(self: &Arc<Self>) -> CoreResult<Vec<BoxFuture<'static, ()>>> {
        let mut running = self.running.lock().await;
        let mut started = Vec::new();
        loop {
            let queued = self
                .store
                .list_builds(&[BuildState::Queued], QUEUE_WINDOW)
                .await?;
            let admission =
                next_admission(&queued, running.len(), &self.limits, &self.load.snapshot());
            let id = match admission {
                Admission::Idle => {
                    self.set_wait_reason(None);
                    break;
                }
                Admission::Wait(reason) => {
                    self.set_wait_reason(Some(reason));
                    break;
                }
                Admission::Start(id) => id,
            };
            let mut job = queued
                .into_iter()
                .find(|j| j.id == id)
                .expect("admitted job is queued");
            let now = self.clock.now();
            job.started_at = Some(now);
            match self.runner.start(&job.command, &job.cwd, &job.log).await {
                Err(e) => {
                    job.state = BuildState::Failed;
                    job.finished_at = Some(now);
                    job.reason = Some(e.message);
                    self.store.update_build(&job).await?;
                    self.emit(EventKind::BuildFailed, &job).await?;
                }
                Ok(build) => {
                    job.state = BuildState::Running;
                    self.store.update_build(&job).await?;
                    self.emit(EventKind::BuildStarted, &job).await?;
                    running.insert(id, build.cancel);
                    let this = Arc::clone(self);
                    let done = build.done;
                    started.push(
                        async move {
                            let outcome = done.await;
                            // Nothing above the service can act on a failure to record it.
                            let _ = this.finish(id, outcome).await;
                        }
                        .boxed(),
                    );
                }
            }
        }
        Ok(started)
    }

    async fn finish(&self, id: BuildJobId, outcome: BuildOutcome) -> CoreResult<()> {
        let mut running = self.running.lock().await;
        running.remove(&id);
        let mut job = self.get(id).await?;
        job.finished_at = Some(self.clock.now());
        let kind = match outcome {
            BuildOutcome::Exited(0) => {
                job.state = BuildState::Succeeded;
                job.exit_code = Some(0);
                EventKind::BuildSucceeded
            }
            BuildOutcome::Exited(code) => {
                job.state = BuildState::Failed;
                job.exit_code = Some(code);
                EventKind::BuildFailed
            }
            BuildOutcome::Signalled(signal) => {
                job.state = BuildState::Failed;
                job.reason = Some(format!("killed by signal {signal}"));
                EventKind::BuildFailed
            }
            BuildOutcome::Error(e) => {
                job.state = BuildState::Failed;
                job.reason = Some(e);
                EventKind::BuildFailed
            }
            BuildOutcome::Cancelled => {
                job.state = BuildState::Cancelled;
                job.reason.get_or_insert_with(|| "cancelled".to_string());
                EventKind::BuildCancelled
            }
        };
        self.store.update_build(&job).await?;
        self.emit(kind, &job).await
    }

    pub async fn cancel(&self, id: BuildJobId, reason: String) -> CoreResult<BuildJob> {
        let running = self.running.lock().await;
        let mut job = self.get(id).await?;
        match job.state {
            BuildState::Queued => {
                job.state = BuildState::Cancelled;
                job.finished_at = Some(self.clock.now());
                job.reason = Some(reason);
                self.store.update_build(&job).await?;
                self.emit(EventKind::BuildCancelled, &job).await?;
            }
            BuildState::Running => {
                job.reason = Some(reason);
                self.store.update_build(&job).await?;
                if let Some(cancel) = running.get(&id) {
                    cancel();
                }
            }
            finished => {
                return Err(CoreError::InvalidTransition {
                    what: format!("build {id}"),
                    from: finished.as_str().to_string(),
                    to: BuildState::Cancelled.as_str().to_string(),
                });
            }
        }
        Ok(job)
    }

    pub async fn recover(&self) -> CoreResult<usize> {
        let _running = self.running.lock().await;
        let leftover = self
            .store
            .list_builds(&[BuildState::Queued, BuildState::Running], QUEUE_WINDOW)
            .await?;
        let now = self.clock.now();
        for mut job in leftover.iter().cloned() {
            job.state = BuildState::Cancelled;
            job.finished_at = Some(now);
            job.reason = Some("daemon restarted".to_string());
            self.store.update_build(&job).await?;
            self.emit(EventKind::BuildCancelled, &job).await?;
        }
        Ok(leftover.len())
    }

    pub async fn shutdown(&self) -> CoreResult<()> {
        let queued = self
            .store
            .list_builds(&[BuildState::Queued], QUEUE_WINDOW)
            .await?;
        for job in queued {
            self.cancel(job.id, "daemon stopped".to_string()).await?;
        }
        let ids: Vec<BuildJobId> = self.running.lock().await.keys().copied().collect();
        for id in ids {
            // A build that ended meanwhile is fine to skip.
            let _ = self.cancel(id, "daemon stopped".to_string()).await;
        }
        Ok(())
    }

    pub async fn running_count(&self) -> usize {
        self.running.lock().await.len()
    }

    pub async fn queued_count(&self) -> CoreResult<usize> {
        Ok(self
            .store
            .list_builds(&[BuildState::Queued], QUEUE_WINDOW)
            .await?
            .len())
    }

    /// Why the head of the queue is not running, as of the last `pump`.
    pub fn wait_reason(&self) -> Option<String> {
        self.wait_reason
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub async fn get(&self, id: BuildJobId) -> CoreResult<BuildJob> {
        self.store
            .get_build(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("build {id}"),
            })
    }

    pub async fn list(&self, states: &[BuildState], limit: u32) -> CoreResult<Vec<BuildJob>> {
        Ok(self.store.list_builds(states, limit).await?)
    }

    /// A full build id, or a unique prefix of at least four characters of a recent one.
    pub async fn resolve(&self, key: &str) -> CoreResult<BuildJob> {
        if let Ok(id) = key.parse::<BuildJobId>() {
            return self.get(id).await;
        }
        if key.len() < MIN_PREFIX {
            return Err(CoreError::Invalid {
                message: format!("build id `{key}` is too short"),
                hint: Some("use at least the first 4 characters of the id".to_string()),
            });
        }
        let matches: Vec<BuildJob> = self
            .store
            .list_builds(&[], RESOLVE_WINDOW)
            .await?
            .into_iter()
            .filter(|j| j.id.to_string().starts_with(key))
            .collect();
        match matches.len() {
            0 => Err(CoreError::NotFound {
                what: format!("build `{key}`"),
            }),
            1 => Ok(matches.into_iter().next().expect("one match")),
            n => Err(CoreError::Invalid {
                message: format!("{n} builds start with `{key}`"),
                hint: Some("use more characters of the id".to_string()),
            }),
        }
    }

    fn set_wait_reason(&self, reason: Option<String>) {
        *self
            .wait_reason
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = reason;
    }

    async fn emit(&self, kind: EventKind, job: &BuildJob) -> CoreResult<()> {
        self.events
            .emit(NewEvent {
                kind,
                project: job.project,
                payload: serde_json::to_value(job).unwrap_or_default(),
            })
            .await?;
        Ok(())
    }
}
```

`shutdown` calls `cancel`, which takes the `running` lock itself, so it must not hold that lock across the calls — the code above releases it after copying the ids.

- [ ] **Step 4: Run the tests and confirm they pass**

Run: `justrust test -p vett-core`
Expected: PASS (8 tests in `tests/builds.rs` plus everything earlier).

- [ ] **Step 5: Commit**

```bash
git add crates/vett-core
git commit -m "feat(core): BuildService queue with priorities, load guard, cancel and recovery"
```

---
### Task 12: Builds in the daemon

**Files:**
- Modify: `crates/vett-daemon/Cargo.toml` (`vett-build`), `crates/vett-daemon/src/config.rs` (`[builds]`), `crates/vett-daemon/src/state.rs`, `crates/vett-daemon/src/run.rs`, `crates/vett-daemon/src/convert.rs`, `crates/vett-daemon/src/routes/mod.rs`, `crates/vett-daemon/src/routes/system.rs`
- Create: `crates/vett-daemon/src/routes/builds.rs`
- Modify: `crates/vett-api/src/routes.rs`, `crates/vett-api/src/dto.rs`, `crates/vett-api/src/lib.rs`
- Test: `crates/vett-daemon/tests/api.rs`, unit tests in `config.rs` and `routes/builds.rs`

**Interfaces:**
- Consumes: `BuildService`, `NewBuild` (Task 11); `LocalRunner` (Task 9); `SysinfoLoad` (Task 9); `SqliteStore` as `BuildStore` (Task 10); fakes (Task 10).
- Produces:
  - Config `[builds]`: `max_concurrent` (optional integer, default `max(1, cpus/8)`), `max_load_factor` (float, default `0.8`), `min_free_mem` (string, default `"2GiB"`; units `B`, `KiB`, `MiB`, `GiB`, `TiB`, or none for bytes). `BuildsConfig::limits(&self, cpus: usize) -> Result<BuildLimits, ConfigError>`; `Config::load` validates it, so a bad value is a startup error (`invalid`, exit 2). `Config` no longer derives `Eq` (it holds an `f64`).
  - `Ports` gains `builds: Arc<dyn BuildStore>`, `runner: Arc<dyn BuildRunner>`, `load: Arc<dyn SystemLoad>`. `Inner.builds: Arc<BuildService>`. `AppState::new` now returns `anyhow::Result<Self>` (the config's build limits can be invalid). `AppState::pump_builds(&self)`; `AppState::start_builds(&self) -> anyhow::Result<usize>` (recover + 1 s pump ticker; returns how many leftovers were cancelled); `AppState::stop_builds(&self)` (cancel all, wait up to `KILL_GRACE + 2 s` for running builds to be recorded).
  - Routes: `BUILDS = "/v1/builds"` (GET list, POST submit), `BUILD = "/v1/builds/{key}"` (GET), `BUILD_CANCEL = "/v1/builds/{key}/cancel"` (POST), `BUILD_LOG = "/v1/builds/{key}/log"` (GET); builders `routes::build(key)`, `routes::build_cancel(key)`, `routes::build_log(key)`.
  - DTOs:
    - `BuildDto { id, short_id, project: Option<String>, task: Option<String>, command, cwd, priority, state, requested_by, queued_at, started_at: Option<String>, finished_at: Option<String>, exit_code: Option<i32>, reason: Option<String>, log, waiting: Option<String> }` — `short_id` is the first 8 characters of `id`; `project` is the name; `waiting` is set only while queued.
    - `SubmitBuildReq { command: String, cwd: String, #[serde(default)] priority: Option<String>, #[serde(default)] task: Option<String>, #[serde(default)] requested_by: Option<String> }` — `cwd` must be absolute; the project is the registered project containing `cwd`, if any.
    - `BuildListParams { #[serde(default)] all: bool, #[serde(default = "default_build_limit")] limit: u32 }` (default 20) — without `all`, only queued and running builds.
    - `CancelBuildReq { #[serde(default)] reason: Option<String> }`.
    - `BuildLogParams { #[serde(default)] offset: u64, #[serde(default)] max: Option<u32> }` (max default 64 KiB, capped at 1 MiB).
    - `BuildLogDto { offset: u64, next_offset: u64, data: String, finished: bool, state: String }`.
    - `StatusDto` gains `#[serde(default)] builds_running: usize` and `#[serde(default)] builds_queued: usize`.
  - `pub fn decode_chunk(bytes: &[u8], eof: bool) -> (String, usize)` in `routes/builds.rs` (`pub(crate)`): the text and how many bytes it consumed; never splits a UTF-8 sequence unless `eof`; invalid bytes become U+FFFD.

- [ ] **Step 1: Write the failing tests**

Config tests, appended to the `tests` module of `crates/vett-daemon/src/config.rs`:

```rust
    #[test]
    fn builds_section_parses_sizes_and_defaults() {
        let cfg: Config = toml::from_str("").unwrap();
        let l = cfg.builds.limits(32).unwrap();
        assert_eq!(l.max_concurrent, 4);
        assert_eq!(l.min_free_mem, 2 << 30);

        let cfg: Config = toml::from_str(
            "[builds]\nmax_concurrent = 3\nmax_load_factor = 1.5\nmin_free_mem = \"512MiB\"\n",
        )
        .unwrap();
        let l = cfg.builds.limits(32).unwrap();
        assert_eq!(l.max_concurrent, 3);
        assert!((l.max_load_factor - 1.5).abs() < f64::EPSILON);
        assert_eq!(l.min_free_mem, 512 << 20);

        for bad in [
            "[builds]\nmin_free_mem = \"lots\"\n",
            "[builds]\nmax_concurrent = 0\n",
            "[builds]\nmax_load_factor = 0.0\n",
        ] {
            let cfg: Config = toml::from_str(bad).unwrap();
            assert!(cfg.builds.limits(8).is_err(), "{bad}");
        }
    }

    #[test]
    fn invalid_builds_config_fails_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[builds]\nmin_free_mem = \"2 gigs\"\n").unwrap();
        let err = Config::load(&path).unwrap_err();
        assert!(format!("{err:#}").contains("min_free_mem"), "{err:#}");
    }
```

Unit tests at the bottom of `crates/vett-daemon/src/routes/builds.rs` (create the file with just these tests and an empty `decode_chunk` stub returning `(String::new(), 0)` so it compiles):

```rust
#[cfg(test)]
mod tests {
    use super::decode_chunk;

    #[test]
    fn log_chunks_end_on_char_boundaries() {
        let text = "héllo €".as_bytes();
        // Cut inside the 3-byte euro sign: the partial sequence is left for the next chunk.
        let cut = text.len() - 1;
        let (first, used) = decode_chunk(&text[..cut], false);
        assert_eq!(first, "héllo ");
        assert_eq!(used, cut - 2);
        let (rest, used2) = decode_chunk(&text[used..], false);
        assert_eq!(rest, "€");
        assert_eq!(used + used2, text.len());
    }

    #[test]
    fn invalid_bytes_are_replaced_and_consumed() {
        let (text, used) = decode_chunk(b"a\xffb", false);
        assert_eq!(text, "a\u{fffd}b");
        assert_eq!(used, 3);
    }

    #[test]
    fn a_truncated_sequence_at_eof_is_consumed() {
        let (text, used) = decode_chunk(b"ok\xe2\x82", true);
        assert_eq!(text, "ok\u{fffd}");
        assert_eq!(used, 4);
    }
}
```

API tests: change `harness()` in `crates/vett-daemon/tests/api.rs` to build the new ports and expose the fakes:

```rust
pub struct Harness {
    _home: tempfile::TempDir,
    pub state: AppState,
    pub app: Router,
    pub forge: Arc<FakeForge>,
    pub vcs: Arc<FakeVcs>,
    pub store: Arc<MemStore>,
    pub runner: Arc<FakeRunner>,
}

pub fn harness() -> Harness {
    let home = tempfile::tempdir().unwrap();
    let forge = Arc::new(FakeForge::with_user("octocat"));
    let vcs = Arc::new(FakeVcs::default());
    let store = Arc::new(MemStore::default());
    let runner = Arc::new(FakeRunner::default());
    let ports = Ports {
        store: store.clone(),
        tasks: store.clone(),
        builds: store.clone(),
        runner: runner.clone(),
        load: Arc::new(FakeLoad::idle()),
        forge: forge.clone(),
        vcs: vcs.clone(),
        clock: Arc::new(FixedClock::default()),
        ids: Arc::new(SeqIds::default()),
    };
    let mut config = Config::default();
    config.builds.max_concurrent = Some(1);
    let state = AppState::new(ports, Paths::from_home(home.path()), config).unwrap();
    let app = vett_daemon::app(state.clone());
    Harness {
        _home: home,
        state,
        app,
        forge,
        vcs,
        store,
        runner,
    }
}
```

Every M1 test that called `AppState::new(…)` directly needs `.unwrap()`. Append:

```rust
async fn wait_for_state(app: &Router, id: &str, want: &str) -> Value {
    for _ in 0..200 {
        let (_, job) = call(app, "GET", &format!("/v1/builds/{id}"), None).await;
        if job["state"] == want {
            return job;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("build {id} never reached {want}");
}

fn submit(command: &str) -> Value {
    json!({ "command": command, "cwd": "/tmp", "requested_by": "octocat" })
}

#[tokio::test]
async fn builds_queue_run_and_report() {
    let h = harness();
    let (status, a) = call(&h.app, "POST", "/v1/builds", Some(submit("make a"))).await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(a["short_id"].as_str().unwrap().len(), 8);
    let a_id = a["id"].as_str().unwrap().to_string();
    wait_for_state(&h.app, &a_id, "running").await;

    let (_, b) = call(&h.app, "POST", "/v1/builds", Some(submit("make b"))).await;
    let b_id = b["id"].as_str().unwrap().to_string();
    // The pump after submit runs in the background; wait for it to record why `b` waits.
    let mut queued = Value::Null;
    for _ in 0..200 {
        queued = call(&h.app, "GET", &format!("/v1/builds/{b_id}"), None).await.1;
        if queued["waiting"].is_string() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(queued["state"], "queued");
    assert_eq!(queued["waiting"], "all 1 build slots are busy");

    let (_, status_dto) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status_dto["builds_running"], 1);
    assert_eq!(status_dto["builds_queued"], 1);

    h.runner.finish("make a", vett_core::build::BuildOutcome::Exited(3));
    let done = wait_for_state(&h.app, &a_id, "failed").await;
    assert_eq!(done["exit_code"], 3);
    wait_for_state(&h.app, &b_id, "running").await;

    let (status, cancelled) = call(
        &h.app,
        "POST",
        &format!("/v1/builds/{b_id}/cancel"),
        Some(json!({ "reason": "cancelled by octocat" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    let b = wait_for_state(&h.app, &b_id, "cancelled").await;
    assert_eq!(b["reason"], "cancelled by octocat");

    let (_, active) = call(&h.app, "GET", "/v1/builds", None).await;
    assert_eq!(active.as_array().unwrap().len(), 0);
    let (_, all) = call(&h.app, "GET", "/v1/builds?all=true", None).await;
    assert_eq!(all.as_array().unwrap().len(), 2);

    let (status, again) = call(&h.app, "POST", &format!("/v1/builds/{b_id}/cancel"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
}

#[tokio::test]
async fn build_log_is_read_by_offset() {
    let h = harness();
    let (_, a) = call(&h.app, "POST", "/v1/builds", Some(submit("make a"))).await;
    let id = a["id"].as_str().unwrap().to_string();
    let log = std::path::PathBuf::from(a["log"].as_str().unwrap());
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "line one\nline two\n").unwrap();

    let (status, chunk) = call(&h.app, "GET", &format!("/v1/builds/{id}/log?max=9"), None).await;
    assert_eq!(status, StatusCode::OK, "{chunk}");
    assert_eq!(chunk["data"], "line one\n");
    assert_eq!(chunk["next_offset"], 9);
    assert_eq!(chunk["finished"], false);

    wait_for_state(&h.app, &id, "running").await;
    h.runner.finish("make a", vett_core::build::BuildOutcome::Exited(0));
    wait_for_state(&h.app, &id, "succeeded").await;
    let (_, rest) = call(&h.app, "GET", &format!("/v1/builds/{id}/log?offset=9"), None).await;
    assert_eq!(rest["data"], "line two\n");
    assert_eq!(rest["finished"], true);
    let (_, end) = call(&h.app, "GET", &format!("/v1/builds/{id}/log?offset=18"), None).await;
    assert_eq!(end["data"], "");

    let short = &id[..6];
    let (status, _) = call(&h.app, "GET", &format!("/v1/builds/{short}"), None).await;
    assert_eq!(status, StatusCode::OK, "prefixes resolve");
}

#[tokio::test]
async fn build_requests_are_validated() {
    let h = harness();
    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/builds",
        Some(json!({ "command": "make", "cwd": "relative" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/builds",
        Some(json!({ "command": "make", "cwd": "/tmp", "priority": "urgent" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, _) = call(&h.app, "POST", "/v1/builds", Some(json!({ "command": " ", "cwd": "/tmp" }))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn builds_left_running_are_cancelled_on_startup() {
    use vett_core::build::BuildState;
    use vett_core::ports::BuildStore;
    let h = harness();
    let mut leftover = vett_testkit::builders::build_job(500, "old", "2026-11-25T10:00:00Z");
    leftover.state = BuildState::Running;
    h.store.insert_build(&leftover).await.unwrap();

    assert_eq!(h.state.start_builds().await.unwrap(), 1);
    let (_, job) = call(&h.app, "GET", &format!("/v1/builds/{}", leftover.id), None).await;
    assert_eq!(job["state"], "cancelled");
    assert_eq!(job["reason"], "daemon restarted");
    assert!(h.runner.started().is_empty());
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-daemon`
Expected: compile errors — no field `builds` on `Config`, no fields `builds`/`runner`/`load` on `Ports`.

- [ ] **Step 3: Config**

In `crates/vett-daemon/src/config.rs`, remove `Eq` from the derives of `Config` (keep `PartialEq`), add `pub builds: BuildsConfig,` to `Config`, and add:

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BuildsConfig {
    /// Default: one build per 8 CPUs, at least one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_concurrent: Option<usize>,
    pub max_load_factor: f64,
    pub min_free_mem: String,
}

impl Default for BuildsConfig {
    fn default() -> Self {
        Self {
            max_concurrent: None,
            max_load_factor: 0.8,
            min_free_mem: "2GiB".to_string(),
        }
    }
}

impl BuildsConfig {
    pub fn limits(&self, cpus: usize) -> Result<vett_core::build::BuildLimits, ConfigError> {
        let mut limits = vett_core::build::BuildLimits::for_cpus(cpus);
        if let Some(max) = self.max_concurrent {
            if max == 0 {
                return Err(ConfigError("builds.max_concurrent must be at least 1".into()));
            }
            limits.max_concurrent = max;
        }
        if !(self.max_load_factor > 0.0 && self.max_load_factor.is_finite()) {
            return Err(ConfigError(
                "builds.max_load_factor must be a positive number".into(),
            ));
        }
        limits.max_load_factor = self.max_load_factor;
        limits.min_free_mem = parse_size(&self.min_free_mem).ok_or_else(|| {
            ConfigError(format!(
                "builds.min_free_mem `{}` is not a size like \"2GiB\" or \"512MiB\"",
                self.min_free_mem
            ))
        })?;
        Ok(limits)
    }
}

/// `"2GiB"` → 2147483648. Units: B, KiB, MiB, GiB, TiB (powers of 1024), or none for bytes.
fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (digits, unit) = s.split_at(split);
    let n: u64 = digits.parse().ok()?;
    let shift = match unit.trim() {
        "" | "B" => 0,
        "KiB" => 10,
        "MiB" => 20,
        "GiB" => 30,
        "TiB" => 40,
        _ => return None,
    };
    n.checked_mul(1u64 << shift)
}
```

In `Config::load`, validate after parsing (the CPU count does not matter for validation):

```rust
            Ok(text) => {
                let cfg: Self = toml::from_str(&text)
                    .with_context(|| format!("invalid config file {}", path.display()))?;
                cfg.builds
                    .limits(1)
                    .with_context(|| format!("invalid config file {}", path.display()))?;
                Ok(cfg)
            }
```

- [ ] **Step 4: API types**

Append to `crates/vett-api/src/routes.rs`:

```rust
pub const BUILDS: &str = "/v1/builds";
pub const BUILD: &str = "/v1/builds/{key}";
pub const BUILD_CANCEL: &str = "/v1/builds/{key}/cancel";
pub const BUILD_LOG: &str = "/v1/builds/{key}/log";

pub fn build(key: &str) -> String {
    format!("/v1/builds/{}", utf8_percent_encode(key, NON_ALPHANUMERIC))
}

pub fn build_cancel(key: &str) -> String {
    format!("{}/cancel", build(key))
}

pub fn build_log(key: &str) -> String {
    format!("{}/log", build(key))
}
```

Append to `crates/vett-api/src/dto.rs`:

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildDto {
    pub id: String,
    /// First 8 characters of `id`; accepted wherever a build id is.
    pub short_id: String,
    /// Project name, when `cwd` is inside a registered project.
    pub project: Option<String>,
    pub task: Option<String>,
    pub command: String,
    pub cwd: String,
    pub priority: String,
    pub state: String,
    pub requested_by: String,
    pub queued_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub exit_code: Option<i32>,
    pub reason: Option<String>,
    pub log: String,
    /// Why a queued build is not running yet.
    pub waiting: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitBuildReq {
    pub command: String,
    /// Absolute directory to run in.
    pub cwd: String,
    /// `interactive` (default), `workflow` or `background`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<String>,
}

fn default_build_limit() -> u32 {
    20
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildListParams {
    /// Finished builds too (newest first); otherwise only queued and running ones.
    #[serde(default)]
    pub all: bool,
    #[serde(default = "default_build_limit")]
    pub limit: u32,
}

impl Default for BuildListParams {
    fn default() -> Self {
        Self {
            all: false,
            limit: default_build_limit(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CancelBuildReq {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BuildLogParams {
    #[serde(default)]
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

/// A slice of a build's log. Keep requesting from `next_offset`; once `finished` is true and
/// `data` comes back empty, the whole log has been read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildLogDto {
    pub offset: u64,
    pub next_offset: u64,
    pub data: String,
    pub finished: bool,
    pub state: String,
}
```

Add to `StatusDto`:

```rust
    #[serde(default)]
    pub builds_running: usize,
    #[serde(default)]
    pub builds_queued: usize,
```

Re-export the new DTOs from `crates/vett-api/src/lib.rs`.

- [ ] **Step 5: State, startup and shutdown**

Add `vett-build.workspace = true` to `crates/vett-daemon/Cargo.toml`.

In `crates/vett-daemon/src/state.rs`:
- `Ports` gains `pub builds: Arc<dyn BuildStore>, pub runner: Arc<dyn BuildRunner>, pub load: Arc<dyn SystemLoad>,`;
- `Inner` gains `pub builds: Arc<BuildService>,`;
- `AppState::new` returns `anyhow::Result<Self>`; before building `Inner`:

```rust
        let limits = config
            .builds
            .limits(ports.load.snapshot().cpus)
            .map_err(|e| anyhow::anyhow!(e))?;
        let builds = Arc::new(BuildService::new(
            ports.builds.clone(),
            ports.runner.clone(),
            ports.load.clone(),
            ports.clock.clone(),
            ports.ids.clone(),
            events.clone(),
            paths.log_dir().join("builds"),
            limits,
        ));
```

and ends with `Ok(Self(Arc::new(Inner { …, builds, … })))`. Add:

```rust
    /// Starts every build the queue admits now; each one, when it ends, pumps again.
    pub fn pump_builds(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            match state.builds.pump().await {
                Ok(started) => {
                    for done in started {
                        let state = state.clone();
                        tokio::spawn(async move {
                            done.await;
                            if !state.is_shutting_down() {
                                state.pump_builds();
                            }
                        });
                    }
                }
                Err(e) => tracing::warn!(%e, "build queue pump failed"),
            }
        });
    }

    /// Cancels builds a previous daemon left queued or running, then re-checks the queue every
    /// second (load changes even when no build ends). Returns how many builds were cancelled.
    pub async fn start_builds(&self) -> anyhow::Result<usize> {
        let leftover = self.builds.recover().await?;
        let state = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = tick.tick() => state.pump_builds(),
                    () = state.shutdown_requested() => break,
                }
            }
        });
        Ok(leftover)
    }

    /// Cancels queued builds and stops running ones, waiting until their ends are recorded.
    pub async fn stop_builds(&self) {
        if let Err(e) = self.builds.shutdown().await {
            tracing::warn!(%e, "cancelling builds failed");
        }
        let deadline =
            tokio::time::Instant::now() + vett_build::KILL_GRACE + std::time::Duration::from_secs(2);
        while self.builds.running_count().await > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
```

`CoreError` converts into `anyhow::Error` through `std::error::Error` (it derives `thiserror::Error`), so `?` on `recover()` works.

In `crates/vett-daemon/src/run.rs`:
- create the build log dir with the others: add `&paths.log_dir().join("builds")` to the `for dir in [...]` list;
- build the ports:

```rust
    let store = Arc::new(SqliteStore::open(&paths.db_file())?);
    let ports = Ports {
        store: store.clone(),
        tasks: store.clone(),
        builds: store,
        runner: Arc::new(vett_build::LocalRunner::new()),
        load: Arc::new(vett_system::SysinfoLoad::new()),
        forge: Arc::new(GhForge::new(config.tools.gh.clone())),
        vcs: Arc::new(GitVcs::new(config.tools.git.clone())),
        clock: Arc::new(SystemClock),
        ids: Arc::new(UuidV7Ids),
    };
```

- `let state = AppState::new(ports, paths.clone(), config)?;` — note `AppState::new` must run *before* the socket is bound only if it can fail for config reasons; move the `AppState::new` call above the socket-binding block so an invalid `[builds]` section never leaves a socket (the lock-then-config-then-bind order of M1). The `daemon.started` emit stays after binding.
- after emitting `daemon.started`: 

```rust
    let leftover = state.start_builds().await?;
    if leftover > 0 {
        tracing::info!(leftover, "cancelled builds left over by the previous daemon");
    }
```

- in `run`'s shutdown future, after `shutdown_state.request_shutdown();` add `shutdown_state.stop_builds().await;`.

- [ ] **Step 6: Routes and conversion**

Append to `crates/vett-daemon/src/convert.rs`:

```rust
pub fn build(
    j: &vett_core::build::BuildJob,
    project: Option<&str>,
    waiting: Option<&str>,
) -> vett_api::BuildDto {
    let id = j.id.to_string();
    vett_api::BuildDto {
        short_id: id.chars().take(8).collect(),
        id,
        project: project.map(str::to_string),
        task: j.task.map(|t| t.to_string()),
        command: j.command.clone(),
        cwd: j.cwd.display().to_string(),
        priority: j.priority.as_str().to_string(),
        state: j.state.as_str().to_string(),
        requested_by: j.requested_by.clone(),
        queued_at: j.queued_at.to_string(),
        started_at: j.started_at.map(|t| t.to_string()),
        finished_at: j.finished_at.map(|t| t.to_string()),
        exit_code: j.exit_code,
        reason: j.reason.clone(),
        log: j.log.display().to_string(),
        waiting: (j.state == vett_core::build::BuildState::Queued)
            .then(|| waiting.map(str::to_string))
            .flatten(),
    }
}
```

Replace the stub `crates/vett-daemon/src/routes/builds.rs` with (keeping the `tests` module from Step 1 at the bottom):

```rust
use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use vett_api::{
    BuildDto, BuildListParams, BuildLogDto, BuildLogParams, CancelBuildReq, SubmitBuildReq,
};
use vett_core::build::{BuildJob, BuildPriority, BuildState};
use vett_core::ids::{ProjectId, TaskId};
use vett_core::services::builds::NewBuild;

use crate::convert;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

const DEFAULT_CHUNK: u32 = 64 * 1024;
const MAX_CHUNK: u32 = 1024 * 1024;

pub async fn list(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<BuildListParams>,
) -> Result<Json<Vec<BuildDto>>, ApiError> {
    let states: &[BuildState] = if q.all {
        &[]
    } else {
        &[BuildState::Queued, BuildState::Running]
    };
    let jobs = s.builds.list(states, q.limit.clamp(1, 500)).await?;
    dtos(&s, &jobs).await.map(Json)
}

pub async fn submit(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<SubmitBuildReq>,
) -> Result<Json<BuildDto>, ApiError> {
    let cwd = PathBuf::from(&req.cwd);
    if !cwd.is_absolute() {
        return Err(ApiError::invalid(format!(
            "cwd must be absolute, got `{}`",
            req.cwd
        )));
    }
    let priority = match req.priority.as_deref() {
        None => BuildPriority::Interactive,
        Some(p) => BuildPriority::parse(p).ok_or_else(|| {
            ApiError::invalid(format!(
                "unknown priority `{p}`; use interactive, workflow or background"
            ))
        })?,
    };
    let task = req
        .task
        .as_deref()
        .map(|t| {
            t.parse::<TaskId>()
                .map_err(|_| ApiError::invalid(format!("`{t}` is not a task id")))
        })
        .transpose()?;
    // A build outside any registered project is fine; it just has no project.
    let project = s.projects.resolve_current(&cwd).await.ok().map(|p| p.id);
    let requested_by = req.requested_by.unwrap_or_else(|| {
        s.config
            .read()
            .ok()
            .and_then(|c| c.user.login.clone())
            .unwrap_or_else(|| "unknown".to_string())
    });
    let job = s
        .builds
        .submit(NewBuild {
            project,
            task,
            command: req.command,
            cwd,
            priority,
            requested_by,
        })
        .await?;
    s.pump_builds();
    one(&s, &job).await.map(Json)
}

pub async fn show(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<BuildDto>, ApiError> {
    let job = s.builds.resolve(&key).await?;
    one(&s, &job).await.map(Json)
}

pub async fn cancel(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiJson(req): ApiJson<CancelBuildReq>,
) -> Result<Json<BuildDto>, ApiError> {
    let job = s.builds.resolve(&key).await?;
    let reason = req.reason.unwrap_or_else(|| "cancelled".to_string());
    let job = s.builds.cancel(job.id, reason).await?;
    one(&s, &job).await.map(Json)
}

pub async fn log(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<BuildLogParams>,
) -> Result<Json<BuildLogDto>, ApiError> {
    // Read the state before the file: if the build had finished, everything is on disk.
    let job = s.builds.resolve(&key).await?;
    let max = q.max.unwrap_or(DEFAULT_CHUNK).clamp(1, MAX_CHUNK);
    let bytes = read_from(&job.log, q.offset, max).await?;
    let eof = job.state.is_finished() && bytes.len() < max as usize;
    let (data, used) = decode_chunk(&bytes, eof);
    Ok(Json(BuildLogDto {
        offset: q.offset,
        next_offset: q.offset + used as u64,
        data,
        finished: job.state.is_finished(),
        state: job.state.as_str().to_string(),
    }))
}

async fn read_from(path: &Path, offset: u64, max: u32) -> Result<Vec<u8>, ApiError> {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(f) => f,
        // Not started yet, or failed before writing anything.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(ApiError::internal(format!("cannot read {}: {e}", path.display()))),
    };
    file.seek(SeekFrom::Start(offset))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let mut buf = Vec::with_capacity(max as usize);
    file.take(u64::from(max))
        .read_to_end(&mut buf)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(buf)
}

/// Decodes `bytes` as UTF-8, replacing invalid bytes with U+FFFD. An incomplete sequence at
/// the end is left unconsumed (it may complete in the next chunk) unless `eof`.
pub(crate) fn decode_chunk(bytes: &[u8], eof: bool) -> (String, usize) {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    loop {
        match std::str::from_utf8(&bytes[i..]) {
            Ok(text) => {
                out.push_str(text);
                return (out, bytes.len());
            }
            Err(e) => {
                let good = e.valid_up_to();
                out.push_str(std::str::from_utf8(&bytes[i..i + good]).expect("valid prefix"));
                i += good;
                match e.error_len() {
                    Some(bad) => {
                        out.push('\u{fffd}');
                        i += bad;
                    }
                    None if eof => {
                        out.push('\u{fffd}');
                        return (out, bytes.len());
                    }
                    None => return (out, i),
                }
            }
        }
    }
}

async fn one(s: &AppState, job: &BuildJob) -> Result<BuildDto, ApiError> {
    Ok(dtos(s, std::slice::from_ref(job)).await?.remove(0))
}

async fn dtos(s: &AppState, jobs: &[BuildJob]) -> Result<Vec<BuildDto>, ApiError> {
    let names: HashMap<ProjectId, String> = s
        .projects
        .list()
        .await?
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();
    let waiting = s.builds.wait_reason();
    Ok(jobs
        .iter()
        .map(|j| {
            let project = j.project.and_then(|p| names.get(&p)).map(String::as_str);
            convert::build(j, project, waiting.as_deref())
        })
        .collect())
}
```

If `ApiError::internal` does not exist, use the M1 constructor for internal errors (the route files use `ApiError::usage`, `::invalid`, `::not_found`; add `internal` next to them if missing, mapping to `ErrorCode::Internal`).

In `crates/vett-daemon/src/routes/mod.rs` add `mod builds;` and the routes:

```rust
        .route(routes::BUILDS, get(builds::list).post(builds::submit))
        .route(routes::BUILD, get(builds::show))
        .route(routes::BUILD_CANCEL, post(builds::cancel))
        .route(routes::BUILD_LOG, get(builds::log))
```

In `crates/vett-daemon/src/routes/system.rs`, fill the new `StatusDto` fields:

```rust
        builds_running: s.builds.running_count().await,
        builds_queued: s.builds.queued_count().await?,
```

- [ ] **Step 7: Run the tests and confirm they pass**

Run: `justrust test -p vett-daemon -p vett-api`
Expected: PASS — config, `decode_chunk` and the four new API tests, plus every M1 test.

Run: `justrust test -p vett-cli`
Expected: PASS — the e2e suite still starts real daemons (now with `LocalRunner` and `SysinfoLoad`).

- [ ] **Step 8: Commit**

```bash
git add crates/vett-api crates/vett-daemon
git commit -m "feat(daemon): build queue API, startup recovery and graceful stop"
```

---
### Task 13: `vett build` commands

**Files:**
- Modify: `crates/vett-api/src/error.rs` (`BuildFailed`, `Interrupted`)
- Modify: `crates/vett-cli/src/cli.rs`, `crates/vett-cli/src/commands/mod.rs`, `crates/vett-cli/src/output.rs`, `crates/vett-cli/src/commands/daemon.rs` (`STOP_WAIT`)
- Create: `crates/vett-cli/src/commands/build.rs`
- Modify: `crates/vett-cli/Cargo.toml` (dev-dependency `jiff`)
- Test: `crates/vett-api/tests/api.rs`, `crates/vett-cli/src/commands/build.rs` (unit), `crates/vett-cli/tests/e2e.rs`

**Interfaces:**
- Consumes: build routes and DTOs (Task 12); `Client::{get_query, post}`.
- Produces:
  - `ErrorCode::BuildFailed` (`build_failed`, exit 10, HTTP 422) and `ErrorCode::Interrupted` (`interrupted`, exit 130, HTTP 400); `ErrorCode::ALL: [ErrorCode; 14]`.
  - CLI:
    - `vett build run [--priority interactive|workflow|background] [--detach] -- <COMMAND>...` — one argument is used as a shell command line as-is (`vett build run -- 'make && make test'`); several are shell-quoted and joined. Runs in the current directory. Priority defaults to `workflow` when `VETT_SESSION_ID` is set, else `interactive`; `requested_by` is `agent:<VETT_SESSION_ID>` when set. Streams the log to stdout (not with `--json`), prints why it waits on stderr, exits 0 on success, 10 when the build fails or is cancelled elsewhere, 130 after Ctrl-C (which cancels the build). With `--json`: the finished build as one document, or an error envelope (`build_failed` / `interrupted`). `--detach`: prints the queued build and returns.
    - `vett build list [--all]` — queued and running builds (all recent ones with `--all`).
    - `vett build log <BUILD> [--follow]` — prints the log so far; `--follow` keeps going until the build ends.
    - `vett build cancel <BUILD>`.
    - `<BUILD>` is an id or a unique prefix of at least 4 characters (the 8-character `short_id` works).
  - `fn shell_join(args: &[String]) -> String` (in `commands/build.rs`).

- [ ] **Step 1: Write the failing tests**

Append to `crates/vett-api/tests/api.rs`:

```rust
#[test]
fn build_outcome_codes_have_their_own_exit_codes() {
    assert_eq!(vett_api::ErrorCode::BuildFailed.exit_code(), 10);
    assert_eq!(vett_api::ErrorCode::Interrupted.exit_code(), 130);
    assert_eq!(vett_api::ErrorCode::BuildFailed.as_str(), "build_failed");
    assert_eq!(vett_api::ErrorCode::ALL.len(), 14);
}
```

Unit tests at the bottom of `crates/vett-cli/src/commands/build.rs` (create the file with a stub `pub fn shell_join(_: &[String]) -> String { String::new() }` and these tests):

```rust
#[cfg(test)]
mod tests {
    use super::shell_join;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn one_argument_is_a_command_line() {
        assert_eq!(shell_join(&s(&["make && make test"])), "make && make test");
    }

    #[test]
    fn several_arguments_are_quoted() {
        assert_eq!(
            shell_join(&s(&["cargo", "test", "--", "it's here", "a b", "x=1", "plain/path.rs"])),
            "cargo test -- 'it'\\''s here' 'a b' x=1 plain/path.rs"
        );
        assert_eq!(shell_join(&s(&["echo", ""])), "echo ''");
    }
}
```

Append to `crates/vett-cli/tests/e2e.rs` (add `jiff.workspace = true` to `[dev-dependencies]` of `crates/vett-cli/Cargo.toml`):

```rust
impl Env {
    fn write_config(&self, text: &str) {
        let dir = self.home.path().join("config");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), text).unwrap();
    }
}

fn ts(v: &Value) -> jiff::Timestamp {
    v.as_str().unwrap().parse().unwrap()
}

#[test]
fn build_run_streams_output_and_reports_failure() {
    let env = Env::new();
    let out = env
        .trd()
        .args(["build", "run", "--", "echo hello from the build; printf 'no newline'"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("hello from the build\nno newline"), "{stdout}");

    let (code, body) = env.json(&["build", "run", "--", "echo failing; exit 3"]);
    assert_eq!(code, 10, "{body}");
    assert_eq!(body["error"]["code"], "build_failed");
    assert!(body["error"]["message"].as_str().unwrap().contains("exit code 3"), "{body}");
    assert!(body["error"]["hint"].as_str().unwrap().contains("vett build log"), "{body}");

    let (code, ok) = env.json(&["build", "run", "--", "true"]);
    assert_eq!(code, 0, "{ok}");
    assert_eq!(ok["state"], "succeeded");
    assert_eq!(ok["project"], "widget");

    let (_, all) = env.json(&["build", "list", "--all"]);
    assert_eq!(all.as_array().unwrap().len(), 3, "{all}");
    let failed = &all.as_array().unwrap()[1];
    let log = env.trd().args(["build", "log", failed["short_id"].as_str().unwrap()]).output().unwrap();
    assert_eq!(String::from_utf8(log.stdout).unwrap(), "failing\n");
}

#[test]
fn two_builds_share_one_slot() {
    let env = Env::new();
    env.write_config("[builds]\nmax_concurrent = 1\n");
    env.trd().args(["daemon", "--detach"]).assert().success();
    let spawn = || {
        env.std_trd()
            .args(["--json", "build", "run", "--", "sleep 1; echo done"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let (a, b) = (spawn(), spawn());
    for child in [a, b] {
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0));
    }
    let (_, all) = env.json(&["build", "list", "--all"]);
    let mut jobs: Vec<&Value> = all.as_array().unwrap().iter().collect();
    jobs.sort_by_key(|j| ts(&j["started_at"]));
    assert_eq!(jobs.len(), 2);
    assert!(
        ts(&jobs[1]["started_at"]) >= ts(&jobs[0]["finished_at"]),
        "builds overlapped: {all}"
    );
}

#[test]
fn ctrl_c_cancels_the_build() {
    let env = Env::new();
    let marker = env.home.path().join("started");
    let cmd = format!("touch {}; sleep 300", marker.display());
    let mut child = env
        .std_trd()
        .args(["build", "run", "--", &cmd])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !marker.exists() {
        assert!(Instant::now() < deadline, "build never started");
        std::thread::sleep(Duration::from_millis(50));
    }
    let killed = StdCommand::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(started.elapsed() < Duration::from_secs(15), "vett did not exit");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(130));
    let (_, all) = env.json(&["build", "list", "--all"]);
    assert_eq!(all[0]["state"], "cancelled", "{all}");
    assert_eq!(all[0]["reason"], "interrupted", "{all}");
}

#[test]
fn build_cancel_and_unknown_ids() {
    let env = Env::new();
    let (code, queued) = env.json(&["build", "run", "--detach", "--", "sleep 300"]);
    assert_eq!(code, 0, "{queued}");
    let short = queued["short_id"].as_str().unwrap().to_string();
    let (code, cancelled) = env.json(&["build", "cancel", &short]);
    assert_eq!(code, 0, "{cancelled}");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let (_, job) = env.json(&["build", "list", "--all"]);
        if job[0]["state"] == "cancelled" {
            break;
        }
        assert!(Instant::now() < deadline, "{job}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let (code, body) = env.json(&["build", "cancel", "ffffffff"]);
    assert_eq!(code, 3, "{body}");
    let (code, body) = env.json(&["build", "cancel", "abc"]);
    assert_eq!(code, 2, "{body}");
}
```

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-api -p vett-cli`
Expected: compile errors — no variants `BuildFailed`/`Interrupted`, no `build` subcommand.

- [ ] **Step 3: Error codes**

In `crates/vett-api/src/error.rs`: add the variants `BuildFailed` and `Interrupted` before `Unknown`; extend `ALL` to `[ErrorCode; 14]` with both; `as_str`: `"build_failed"`, `"interrupted"`; `exit_code`: `Self::BuildFailed => 10`, `Self::Interrupted => 130`; `http_status`: `Self::BuildFailed => 422`, `Self::Interrupted => 400`. The daemon never sends these; they exist so the CLI can report a build's own outcome through the normal error path.

- [ ] **Step 4: CLI definition**

In `crates/vett-cli/src/cli.rs`, add to `Command`:

```rust
    /// Run builds through the machine-wide build queue
    Build {
        #[command(subcommand)]
        command: BuildCommand,
    },
```

and:

```rust
#[derive(Debug, Subcommand)]
pub enum BuildCommand {
    /// Queue a build in the current directory and stream its output until it ends
    Run(BuildRunArgs),
    /// List queued and running builds
    List {
        /// Recent finished builds too
        #[arg(long)]
        all: bool,
    },
    /// Print a build's output
    Log {
        /// Build id or prefix (at least 4 characters)
        build: String,
        /// Keep printing until the build ends
        #[arg(long, short = 'f')]
        follow: bool,
    },
    /// Cancel a queued or running build
    Cancel {
        /// Build id or prefix (at least 4 characters)
        build: String,
    },
}

#[derive(Debug, Args)]
pub struct BuildRunArgs {
    /// Default: workflow inside an agent session (VETT_SESSION_ID set), else interactive
    #[arg(long, value_enum)]
    pub priority: Option<BuildPriorityArg>,
    /// Queue the build and return without waiting
    #[arg(long)]
    pub detach: bool,
    /// The command; a single argument is run as a shell command line
    #[arg(last = true, required = true, num_args = 1..)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BuildPriorityArg {
    Interactive,
    Workflow,
    Background,
}

impl BuildPriorityArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Workflow => "workflow",
            Self::Background => "background",
        }
    }
}
```

- [ ] **Step 5: The command**

`crates/vett-cli/src/commands/build.rs` (keep the `tests` module from Step 1):

```rust
use std::time::Duration;

use vett_api::{
    BuildDto, BuildListParams, BuildLogDto, BuildLogParams, CancelBuildReq, ErrorBody, ErrorCode,
    SubmitBuildReq, routes,
};

use super::{CmdResult, cwd};
use crate::cli::{BuildCommand, BuildRunArgs};
use crate::ctx::Ctx;
use crate::output;

const POLL: Duration = Duration::from_millis(200);
/// After Ctrl-C, how long to wait for the daemon to record the cancellation.
const CANCEL_WAIT: Duration = Duration::from_secs(10);

pub async fn run(ctx: &Ctx, command: BuildCommand) -> CmdResult {
    match command {
        BuildCommand::Run(args) => run_build(ctx, args).await,
        BuildCommand::List { all } => {
            let builds: Vec<BuildDto> = ctx
                .client
                .get_query(routes::BUILDS, &BuildListParams { all, ..Default::default() })
                .await?;
            output::builds(ctx.json, &builds);
            Ok(())
        }
        BuildCommand::Log { build, follow } => {
            let job: BuildDto = ctx.client.get(&routes::build(&build)).await?;
            let mut offset = 0;
            loop {
                let chunk = next_chunk(ctx, &job.id, offset).await?;
                offset = chunk.next_offset;
                output::emit_raw(&chunk.data);
                if chunk.data.is_empty() {
                    if !follow || chunk.finished {
                        return Ok(());
                    }
                    tokio::time::sleep(POLL).await;
                }
            }
        }
        BuildCommand::Cancel { build } => {
            let job: BuildDto = ctx
                .client
                .post(
                    &routes::build_cancel(&build),
                    &CancelBuildReq {
                        reason: Some("cancelled from the command line".to_string()),
                    },
                )
                .await?;
            if ctx.json {
                output::print_json(&job);
            } else {
                out!("Cancelling build {} ({})", job.short_id, job.command);
            }
            Ok(())
        }
    }
}

async fn run_build(ctx: &Ctx, args: BuildRunArgs) -> CmdResult {
    let session = std::env::var("VETT_SESSION_ID").ok().filter(|s| !s.is_empty());
    let priority = args.priority.map_or_else(
        || if session.is_some() { "workflow" } else { "interactive" },
        |p| p.as_str(),
    );
    let job: BuildDto = ctx
        .client
        .post(
            routes::BUILDS,
            &SubmitBuildReq {
                command: shell_join(&args.command),
                cwd: cwd()?.display().to_string(),
                priority: Some(priority.to_string()),
                task: None,
                requested_by: session.map(|s| format!("agent:{s}")),
            },
        )
        .await?;
    if args.detach {
        if ctx.json {
            output::print_json(&job);
        } else {
            out!("Queued build {} ({})", job.short_id, job.command);
        }
        return Ok(());
    }

    let mut offset = 0;
    let mut said_waiting: Option<String> = None;
    let mut interrupted = false;
    let mut interrupted_at = None;
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    loop {
        let chunk = next_chunk(ctx, &job.id, offset).await?;
        offset = chunk.next_offset;
        if !ctx.json {
            output::emit_raw(&chunk.data);
        }
        if chunk.finished && chunk.data.is_empty() {
            break;
        }
        if chunk.state == "queued" {
            let now: BuildDto = ctx.client.get(&routes::build(&job.id)).await?;
            if now.waiting.is_some() && now.waiting != said_waiting {
                eprintln!("vett: build {} is waiting: {}", job.short_id, now.waiting.as_deref().unwrap_or(""));
                said_waiting = now.waiting;
            }
        }
        if interrupted_at.is_some_and(|t: tokio::time::Instant| t.elapsed() > CANCEL_WAIT) {
            break;
        }
        if chunk.data.is_empty() {
            tokio::select! {
                () = tokio::time::sleep(POLL) => {}
                _ = &mut ctrl_c, if !interrupted => {
                    interrupted = true;
                    interrupted_at = Some(tokio::time::Instant::now());
                    let _: BuildDto = ctx
                        .client
                        .post(
                            &routes::build_cancel(&job.id),
                            &CancelBuildReq { reason: Some("interrupted".to_string()) },
                        )
                        .await?;
                }
            }
        }
    }

    let done: BuildDto = ctx.client.get(&routes::build(&job.id)).await?;
    if interrupted {
        return Err(ErrorBody::new(
            ErrorCode::Interrupted,
            format!("cancelled build {}", done.short_id),
        ));
    }
    match done.state.as_str() {
        "succeeded" => {
            if ctx.json {
                output::print_json(&done);
            }
            Ok(())
        }
        _ => {
            let what = match (done.exit_code, &done.reason) {
                (Some(code), _) => format!("failed with exit code {code}"),
                (None, Some(reason)) => format!("{}: {reason}", done.state),
                (None, None) => done.state.clone(),
            };
            Err(ErrorBody::new(
                ErrorCode::BuildFailed,
                format!("build {} {what}", done.short_id),
            )
            .with_hint(format!("see the output with `vett build log {}`", done.short_id)))
        }
    }
}

async fn next_chunk(ctx: &Ctx, id: &str, offset: u64) -> Result<BuildLogDto, ErrorBody> {
    Ok(ctx
        .client
        .get_query(&routes::build_log(id), &BuildLogParams { offset, max: None })
        .await?)
}

/// One argument is a command line as typed; several are quoted for `sh` and joined.
pub fn shell_join(args: &[String]) -> String {
    if let [line] = args {
        return line.clone();
    }
    args.iter()
        .map(|a| {
            let safe = !a.is_empty()
                && a.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c));
            if safe {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
```

`ErrorBody::with_hint` takes `impl Into<String>` in M1; if it takes `&str`, pass `&format!(…)`. If `?` on a `ClientError` does not convert to `ErrorBody` inside `next_chunk`, use the same conversion the other commands use.

Register in `crates/vett-cli/src/commands/mod.rs`: `mod build;` and `Command::Build { command } => build::run(&ctx, command).await,`.

Append to `crates/vett-cli/src/output.rs`:

```rust
/// Writes text to stdout as-is (no newline added). A closed pipe is a quiet success.
pub fn emit_raw(text: &str) {
    if text.is_empty() {
        return;
    }
    let mut out = std::io::stdout().lock();
    let result = out.write_all(text.as_bytes()).and_then(|()| out.flush());
    if let Some(code) = write_outcome(&result) {
        std::process::exit(code);
    }
}

pub fn builds(json: bool, builds: &[vett_api::BuildDto]) {
    if json {
        return print_json(builds);
    }
    if builds.is_empty() {
        return out!("No builds.");
    }
    let mut t = table(&["BUILD", "STATE", "PRIORITY", "PROJECT", "QUEUED", "COMMAND", "NOTE"]);
    for b in builds {
        let note = match (b.state.as_str(), b.exit_code) {
            ("queued", _) => b.waiting.clone().unwrap_or_default(),
            (_, Some(code)) if code != 0 => format!("exit {code}"),
            _ => b.reason.clone().unwrap_or_default(),
        };
        t.add_row(vec![
            b.short_id.clone(),
            b.state.clone(),
            b.priority.clone(),
            b.project.clone().unwrap_or_else(|| "-".to_string()),
            b.queued_at.get(11..19).unwrap_or(&b.queued_at).to_string(),
            truncate(&b.command, 50),
            note,
        ]);
    }
    out!("{t}");
}
```

In `crates/vett-cli/src/commands/daemon.rs`, raise `STOP_WAIT` to 10 seconds: the daemon now gives running builds up to 7 seconds to stop before it exits. Update its doc comment to say so.

- [ ] **Step 6: Run the tests and confirm they pass**

Run: `justrust test -p vett-api -p vett-cli`
Expected: PASS, including the four new e2e tests.

- [ ] **Step 7: Commit**

```bash
git add crates/vett-api crates/vett-cli
git commit -m "feat(cli): vett build run, list, log and cancel"
```

---

### Task 14: Version handshake

An upgraded `vett` binary must not keep talking to an old daemon forever (spec §6.1).

**Files:**
- Modify: `crates/vett-daemon/src/routes/mod.rs` (response header)
- Modify: `crates/vett-client/src/lib.rs` (remember the daemon's version)
- Create: `crates/vett-cli/src/version.rs`
- Modify: `crates/vett-cli/src/main.rs` (`mod version;`), `crates/vett-cli/src/commands/mod.rs` (call it after each command)
- Test: `crates/vett-daemon/tests/api.rs`, `crates/vett-cli/src/version.rs` (unit)

**Interfaces:**
- Consumes: `vett_api::VERSION`, `StatusDto.builds_running/builds_queued` (Task 12), `routes::SHUTDOWN`.
- Produces:
  - Every daemon response carries `x-vett-version: <daemon version>`.
  - `Client::daemon_version(&self) -> Option<String>` — the version from the last response (shared by clones of the client).
  - `vett_cli::version::{VersionAction, decide}`: `decide(daemon: Option<&str>, ours: &str, busy: bool) -> VersionAction` with `VersionAction::{Nothing, Restart, Warn}`.
  - After every command except `daemon …`, if the daemon's version differs from the CLI's: when no build is queued or running, the CLI stops the daemon (the next command autostarts the new one) and says so on stderr; otherwise it warns on stderr. Nothing is written to stdout and the exit code is unchanged.

- [ ] **Step 1: Write the failing tests**

Append to `crates/vett-daemon/tests/api.rs`:

```rust
#[tokio::test]
async fn responses_carry_the_daemon_version() {
    let h = harness();
    for uri in ["/v1/health", "/v1/no-such-route"] {
        let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let resp = h.app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp.headers().get("x-vett-version").unwrap(),
            vett_api::VERSION,
            "{uri}"
        );
    }
}
```

`crates/vett-cli/src/version.rs`:

```rust
//! Replaces a daemon left running by an older (or newer) vett binary.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionAction {
    Nothing,
    /// Stop the daemon; the next command starts the matching one.
    Restart,
    /// It is busy with builds; tell the user instead.
    Warn,
}

pub fn decide(daemon: Option<&str>, ours: &str, busy: bool) -> VersionAction {
    VersionAction::Nothing
}

#[cfg(test)]
mod tests {
    use super::{VersionAction, decide};

    #[test]
    fn restarts_an_idle_daemon_of_another_version() {
        assert_eq!(decide(Some("0.1.0"), "0.1.0", false), VersionAction::Nothing);
        assert_eq!(decide(None, "0.2.0", false), VersionAction::Nothing);
        assert_eq!(decide(Some("0.1.0"), "0.2.0", false), VersionAction::Restart);
        assert_eq!(decide(Some("0.3.0"), "0.2.0", false), VersionAction::Restart);
        assert_eq!(decide(Some("0.1.0"), "0.2.0", true), VersionAction::Warn);
    }
}
```

Add `mod version;` to `crates/vett-cli/src/main.rs`.

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `justrust test -p vett-daemon --test api responses_carry_the_daemon_version`
Expected: FAIL — header missing.

Run: `justrust test -p vett-cli version`
Expected: FAIL — `decide` returns `Nothing` for a mismatch.

- [ ] **Step 3: Header on every response**

In `crates/vett-daemon/src/routes/mod.rs`, add before `.with_state(state)` in `app`:

```rust
        .layer(axum::middleware::map_response(add_version_header))
```

and:

```rust
async fn add_version_header(mut response: axum::response::Response) -> axum::response::Response {
    response.headers_mut().insert(
        "x-vett-version",
        axum::http::HeaderValue::from_static(vett_api::VERSION),
    );
    response
}
```

`.layer` placed after `.fallback(...)` wraps the fallbacks too, which the test checks. `vett_api::VERSION` must be a `&'static str` const (it is `env!("CARGO_PKG_VERSION")` in M1).

- [ ] **Step 4: Client remembers the version**

In `crates/vett-client/src/lib.rs`, add a field `daemon_version: Arc<std::sync::Mutex<Option<String>>>` to `Client` (initialized empty in `Client::new`; clones share it). In `send`, after `send_request` succeeds:

```rust
        let response = sender
            .send_request(request)
            .await
            .map_err(|e| self.unavailable(e))?;
        if let Some(v) = response
            .headers()
            .get("x-vett-version")
            .and_then(|v| v.to_str().ok())
        {
            *self
                .daemon_version
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(v.to_string());
        }
        Ok(response)
```

and the accessor:

```rust
    /// The version the daemon reported on the last response, if any.
    pub fn daemon_version(&self) -> Option<String> {
        self.daemon_version
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
```

- [ ] **Step 5: Decide and act**

Replace the stub `decide` in `crates/vett-cli/src/version.rs` and add `check`:

```rust
use vett_api::{StatusDto, VERSION, routes};

use crate::ctx::Ctx;

pub fn decide(daemon: Option<&str>, ours: &str, busy: bool) -> VersionAction {
    match daemon {
        Some(v) if v != ours => {
            if busy {
                VersionAction::Warn
            } else {
                VersionAction::Restart
            }
        }
        _ => VersionAction::Nothing,
    }
}

/// Best effort, after a command: never fails the command and never writes to stdout.
pub async fn check(ctx: &Ctx) {
    let Some(theirs) = ctx.client.daemon_version() else {
        return;
    };
    if theirs == VERSION {
        return;
    }
    let busy = match ctx.plain_client.get::<StatusDto>(routes::STATUS).await {
        Ok(s) => s.builds_running + s.builds_queued > 0,
        Err(_) => return,
    };
    match decide(Some(&theirs), VERSION, busy) {
        VersionAction::Nothing => {}
        VersionAction::Restart => {
            if ctx
                .plain_client
                .post_empty::<serde_json::Value>(routes::SHUTDOWN)
                .await
                .is_ok()
            {
                eprintln!(
                    "vett: stopped the daemon from vett {theirs}; the next command starts vett {VERSION}"
                );
            }
        }
        VersionAction::Warn => eprintln!(
            "vett: the daemon is from vett {theirs} (this is {VERSION}); it will be replaced \
             once no builds are queued or running, or stop it with `vett daemon stop`"
        ),
    }
}
```

The shutdown endpoint answers `202` with an empty body; if `post_empty::<Value>` fails to decode that, use whatever `daemon stop` uses for the same request (it calls `post_empty::<serde_json::Value>(routes::SHUTDOWN)` in M1, so this matches).

In `crates/vett-cli/src/commands/mod.rs`, change `dispatch`:

```rust
pub async fn dispatch(cli: Cli) -> CmdResult {
    let ctx = Ctx::new(cli.json)?;
    let check_version = !matches!(cli.command, Command::Daemon(_));
    let result = match cli.command {
        // … the existing arms, unchanged …
    };
    if check_version {
        crate::version::check(&ctx).await;
    }
    result
}
```

- [ ] **Step 6: Run the tests and confirm they pass**

Run: `justrust test -p vett-daemon -p vett-client -p vett-cli`
Expected: PASS. The e2e suite runs CLI and daemon from the same build, so versions match and nothing extra is printed.

- [ ] **Step 7: Full verification and commit**

Run: `justrust test --workspace`
Expected: PASS.
Run: `justrust clippy --workspace --all-targets -- -D warnings`
Expected: no warnings.
Run: `cargo fmt --all --check && cargo deny check`
Expected: clean.

```bash
git add crates/vett-daemon crates/vett-client crates/vett-cli
git commit -m "feat: version handshake; replace an idle daemon from another vett version"
```

---

## Not in this plan

- **M2b** (notifications) and **M2c** (agents, sessions, MCP bridge, messages, notes, owned-path scope warnings) get their own plans once this one lands. `TaskOwner::Agent`, the `workflow` build priority and `requested_by = agent:<session>` are already in place for them.
- **Remaining M1 carry-forward items**, deferred to M9 (polish) because none blocks M2: git discovery under the project register lock (a throughput issue, not a correctness one), `daemon.log` rotation, autostart using `process_group(0)` instead of `setsid`, `vett project remove .` not canonicalizing, the `gh` "authentication" substring precedence, CI without an MSRV job and with unpinned release actions, and the unverified repository URL in `Cargo.toml`.
- **SSE for build logs** (see "Spec refinements"): the TUI (M4) can add it next to the offset endpoint.
