# Worktree Map Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** List every worktree of every registered project with the Claude Code sessions running in it, and act on them (open terminal, launch claude, prune idle) from the CLI and TUI.

**Architecture:** A new `Processes` port (sysinfo adapter in `vett-system`) finds live claude sessions; `WorktreeService::map` joins them with `git worktree list`, dirty state and tasks by longest path prefix. The daemon serves `/v1/worktrees/map` and `/v1/worktrees/prune`; CLI `vett worktree …` and a TUI Worktrees tab consume them. Open/launch run client-side via `vett-launch`.

**Tech Stack:** Rust workspace, tokio, axum, sysinfo 0.40, ratatui, clap. Build/test with `justrust` (never bare cargo for check/test/clippy; `cargo fmt` is fine).

**Spec:** `docs/superpowers/specs/2026-12-04-vett-worktree-map-design.md`

## Global Constraints

- Use `justrust check|test|clippy` with cargo's arguments; `cargo fmt --all` before each commit.
- `justrust clippy --workspace --all-targets -- -D warnings` must pass at the end of each task.
- Follow existing patterns: ports in `crates/vett-core/src/ports.rs`, fakes in `crates/vett-testkit`, DTOs in `crates/vett-api/src/dto.rs`, routes in `crates/vett-api` route constants + `crates/vett-daemon/src/routes/`, conversions in `crates/vett-daemon/src/convert.rs`.
- Env var name: `VETT_TASK`. Route paths: `/v1/worktrees/map`, `/v1/worktrees/prune`.
- Kinds: `main`, `task`, `review`, `other`. Prune never removes `main`, never a worktree with an agent, never a dirty one without `force`; branches are kept.
- A session belongs to the worktree whose canonical path is the longest prefix of its cwd.
- Claude match: process name `claude`; or name `node` with an argument whose file name is `claude` or which ends in `claude-code/cli.js`. A match with a matching ancestor is not a separate session.
- Commit messages: conventional (`feat(core): …`). No co-author lines beyond the repo's norm.

---

### Task 1: `Processes` port, fake, and `Vcs::is_dirty`

**Files:**
- Modify: `crates/vett-core/src/ports.rs` (new trait `Processes`; `Vcs::is_dirty`)
- Create: `crates/vett-core/src/agent.rs` (`AgentProcess`), register in `crates/vett-core/src/lib.rs`
- Modify: `crates/adapters/vett-vcs-git/src/lib.rs` (implement `is_dirty`: `git -C <path> status --porcelain`, non-empty stdout ⇒ true)
- Modify: `crates/vett-testkit` (fake `Processes` = `FakeProcesses { agents: Mutex<Result<Vec<AgentProcess>, PortError>> }` with setters; fake Vcs `is_dirty` configurable per path, default false)
- Test: vcs-git test creating a repo, asserting clean→false, after writing an untracked file→true.

**Interfaces — Produces:**
```rust
// vett-core/src/agent.rs
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProcess { pub pid: u32, pub parent: Option<u32>, pub started: Timestamp, pub cwd: PathBuf, pub vett_task: Option<String> }
// ports.rs
#[async_trait] pub trait Processes: Send + Sync { async fn agents(&self) -> Result<Vec<AgentProcess>, PortError>; }
// in trait Vcs
/// Whether the worktree at `path` has uncommitted changes (tracked or untracked).
async fn is_dirty(&self, path: &Path) -> Result<bool, PortError>;
```

- [ ] Write failing vcs-git test; implement; add fakes; `justrust test -p vett-vcs-git -p vett-testkit`; clippy; commit `feat(core): Processes port and Vcs::is_dirty`.

### Task 2: sysinfo `Processes` adapter

**Files:**
- Create: `crates/adapters/vett-system/src/processes.rs`; export `SysProcesses` from `lib.rs`.

**Design:** split pure matching from scanning.
```rust
pub struct ProcInfo { pub pid: u32, pub parent: Option<u32>, pub name: String, pub cmd: Vec<String>, pub cwd: Option<PathBuf>, pub started: i64 /*unix secs*/, pub vett_task: Option<String> }
/// Claude sessions among `procs` (see Global Constraints), children of a match dropped, cwd-less skipped.
pub fn sessions(procs: &[ProcInfo]) -> Vec<AgentProcess>;
pub struct SysProcesses; // impl Processes: spawn_blocking, System::new(), refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always).with_cwd(UpdateKind::Always).with_environ(UpdateKind::Always)), map to ProcInfo (VETT_TASK from environ), call sessions().
```
Enable whatever sysinfo features are required in workspace `Cargo.toml` (it is `features = ["system"]` already).

- [ ] Unit tests for `sessions`: plain `claude`; `node /x/claude-code/cli.js`; `node /usr/bin/claude`; `node server.js` not matched; child claude under claude dropped; grandchild via non-matching parent dropped too (walk ancestors); no cwd skipped; `VETT_TASK` carried.
- [ ] Linux-only live test (`#[cfg(target_os = "linux")]`): symlink `/bin/sleep` as `<tmp>/claude`, spawn `<tmp>/claude 30` with cwd tmp, call `SysProcesses.agents()`, assert an entry with that pid and canonical cwd; kill child.
- [ ] test, clippy, commit `feat(system): detect Claude Code sessions`.

### Task 3: Mark vett launches with `VETT_TASK`

**Files:** `crates/vett-launch/src/lib.rs`.

In `plan`, the command run in the terminal becomes `["env", "VETT_TASK=<req.task>", ...claude]` (and the script's exec line gets the same via `script_text(&req.worktree, &env_cmd)`). `Plan.claude` stays `claude_argv(req)` (unchanged). Update existing tests that assert the terminal args; add a test asserting both terminal args (non-script kind) and script text contain `VETT_TASK=<slug>` before the claude program.

Also add for Task 6:
```rust
/// Terminal invocation opening `shell` (the user's $SHELL, else /bin/sh) in `dir`, titled `vett: <title>`.
pub fn shell_plan(dir: &Path, title: &str, shell: &Path, terminal: &Terminal, script_dir: &Path) -> Plan;
```
built like `plan` with `cmd = [shell]` (script when `needs_script`), `claude` empty vec. Test it.

- [ ] test `-p vett-launch`, clippy, commit `feat(launch): tag sessions with VETT_TASK; shell plans`.

### Task 4: `WorktreeService::map` and `prune`

**Files:** `crates/vett-core/src/services/worktrees.rs`; wiring of `WorktreeService::new` callers (daemon state construction, tests) to pass `Arc<dyn Processes>` and the review worktree root.

**Produces:**
```rust
pub enum WorktreeKind { Main, Task(String /*slug*/), Review, Other }
pub struct WorktreeRow { pub project: String, pub repo: Option<RepoSlug>, pub entry: WorktreeEntry, pub kind: WorktreeKind, pub dirty: Option<bool>, pub missing: bool, pub agents: Option<Vec<AgentProcess>> /*None = scan failed*/ }
pub struct WorktreeMap { pub rows: Listing<WorktreeRow>, pub agents_error: Option<PortError> }
pub async fn map(&self, scope: Scope) -> CoreResult<WorktreeMap>;
pub struct PruneReport { pub removed: Vec<PathBuf>, pub skipped: Vec<(PathBuf, String)>, pub failed: Vec<(PathBuf, PortError)> }
pub async fn prune(&self, scope: Scope, force: bool, dry_run: bool) -> CoreResult<PruneReport>;
```
Rules: kind Main when `entry.path == project.root`; Task when a task of the project has `worktree == entry.path`; Review when under the review worktree root (find where review worktrees live: grep `add_detached_worktree` callers and reuse that root); else Other. `missing` = `!path.exists()` (dirty None then). Agents assigned by longest canonical prefix across ALL rows of all projects. Prune: candidates = idle, not Main; dry_run returns would-remove in `removed`; dirty → skipped "local changes" unless force; before each removal re-scan agents, skip "agent running" if one is in it now; missing → `remove_worktree(root, path, true)` (git prunes stale entries); failures go to `failed`. Use existing `Listing`/warnings behavior.

- [ ] Service tests with testkit fakes covering every rule above (see spec Testing). test, clippy, commit `feat(core): worktree map and prune`.

### Task 5: API, daemon routes, client

**Files:** `crates/vett-api/src/dto.rs` (+ route consts), `crates/vett-daemon/src/routes/worktrees.rs`, route registration in `routes/mod.rs`, `convert.rs`, daemon state (build `SysProcesses`), `crates/vett-client` methods.

DTOs:
```rust
pub struct AgentDto { pub pid: u32, pub started: Timestamp-as-existing-convention, pub vett_task: Option<String> }
pub struct WorktreeRowDto { pub project: String, pub path: String, pub branch: Option<String>, pub head: String, pub detached: bool, pub kind: String /*main|task|review|other*/, pub task: Option<String>, pub dirty: Option<bool>, pub missing: bool, pub agents: Option<Vec<AgentDto>> }
pub struct WorktreeMapDto { pub items: Vec<WorktreeRowDto>, pub warnings: Vec<WarningDto>, pub agents_error: Option<ErrorBody> }
pub struct PruneReq { pub scope: Option<String>, pub cwd: Option<String>, pub force: bool, pub dry_run: bool }  // mirror ScopeParams fields
pub struct PruneReportDto { pub removed: Vec<String>, pub skipped: Vec<SkippedDto{path,reason}>, pub failed: Vec<FailedDto{path, error: ErrorBody}> }
```
Client: `worktree_map(scope params) -> WorktreeMapDto`, `worktree_prune(PruneReq) -> PruneReportDto`.

- [ ] Daemon route tests (pattern of existing route tests) + client test. test, clippy, commit `feat(daemon): worktree map and prune routes`.

### Task 6: CLI `vett worktree`

**Files:** `crates/vett-cli/src/cli.rs` (new `Worktree(WorktreeCmd)` with `List{idle}`, `Open{target}`, `Launch{target, yes}`, `Prune{force, yes, dry_run}`), `crates/vett-cli/src/commands/worktree.rs`, `output.rs` table.

- target resolves: an existing path (canonicalized; must be a row path) else a task slug (via the map's `task` field).
- open: `vett_launch::shell_plan` with `$SHELL`, terminal from `apps.terminal` like `commands/launch.rs`.
- launch: task row → reuse the `vett task launch` code path for that slug; other → `vett_launch::plan` with an empty prompt and `task` = worktree dir name. If row has agents: interactive confirm (existing confirm helper in CLI); with `--yes` refuse with error "an agent is already running in <path>".
- prune: call with dry_run=true, print list, confirm (skip with `--yes`), call for real, print removed/skipped/failed; `--dry-run` stops after the list.
- list output columns per spec; `agents` formatted `claude <pid> (<age>[, task <slug>])`, `idle` when empty, `?` when agents None; agents_error printed as warning.

- [ ] CLI e2e tests following existing e2e pattern: `worktree list --json` and `worktree prune --dry-run`. test, clippy, commit `feat(cli): vett worktree`.

### Task 7: TUI Worktrees tab

**Files:** `crates/vett-tui/src/views/worktrees.rs`, `views/mod.rs`, `app.rs` (`ViewId::Worktrees`, state), `msg.rs` (`Resource::Worktrees`, `Loaded::Worktrees`), `runtime.rs` (fetch, open/launch effects), `refresh.rs` (10 s while open), `effect.rs`.

Columns per spec; keys `t` (Effect::OpenShell{path, project}), `l` (task row → existing `launch::open` with the TaskDto found in `app.data.tasks`; other → Effect::LaunchPlain{path, project}; when agents non-empty, a confirm first), `P` (Effect prune dry-run → confirm modal listing → real prune → info message with counts), `i` idle-only toggle, `/` filter like other tabs. Reuse existing confirm modal and table widgets.

- [ ] TUI tests (testutil pattern): rows render with idle/agents/dirty, `i` toggles, `l` on busy row asks, `P` shows the confirm. test, clippy, commit `feat(tui): Worktrees tab`.

### Task 8: Docs

**Files:** `README.md` — a "Worktree map" section: CLI commands, TUI tab keys, `VETT_TASK`, prune safety rules.

- [ ] commit `docs: worktree map`.
