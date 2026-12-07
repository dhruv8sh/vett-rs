# vett M3 — Lua Workflow Engine Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let users and projects automate vett with Lua workflows: built-in, user (`~/.config/vett/workflows/*.lua`, `~/.config/vett/init.lua`), project (`.vett/workflows/*.lua`) and local (`.vett/workflows.local/*.lua`) files that start from daemon events, schedules or by hand, call vett's tasks, builds, reviews and agents through a small host API, and ask the user before they spend money or write to GitHub.

**Architecture:** Pure workflow types, run state machine, trigger matching and the `ScriptEngine`, `HostApi`, `WorkflowStore` and `WorkflowFiles` ports live in `vett-core`. A new adapter crate `vett-script-lua` runs scripts with mlua (Lua 5.4, vendored) on blocking threads, one fresh Lua state per evaluation, with a restricted standard library and budgets; it also embeds the built-in workflows. The daemon reads the layers (`workflow_fs.rs`, like `selection_fs.rs`), implements `HostApi` over the existing services (`workflow_host.rs`), runs the dispatcher, pollers and scheduler, and serves `/v1/workflows` and `/v1/workflow-runs`. A new `DevAgent` port (claude adapter) gives workflows a headless coding agent. The CLI gets `vett workflow …`, the TUI a Workflows tab.

**Tech Stack:** Rust 2024 (MSRV 1.89), tokio, axum 0.8, rusqlite 0.43 (bundled), mlua (features `lua54`, `vendored`, `serialize`; pin the newest release at implementation time), `sha2`, `croner` (cron expressions; daemon only), ratatui 0.30, clap 4.

**Specs:** `docs/superpowers/specs/2026-11-26-trd-architecture-design.md` §11.1 (binding where not changed), as changed by `docs/superpowers/specs/2026-12-07-vett-lua-workflows-design.md` (the delta spec; read it first). Also `2026-12-03-vett-profiles-personas-agents-design.md` (selection rules the dev agent uses).

## Global Constraints

- Use `justrust check|test|clippy` with cargo's arguments, never bare cargo for those; `cargo fmt --all` before each commit. Never pipe `justrust` output through `grep`/`tail`/`head`.
- End of every task: `justrust clippy --workspace --all-targets -- -D warnings` passes; the task's tests pass.
- `unsafe_code = "forbid"` stays in every crate (mlua's own unsafe is in the dependency). `clippy::pedantic` warnings are fixed, not allowed, except where the workspace already allows them.
- `vett-core` stays pure: no tokio, no filesystem, no processes, no new dependencies beyond the ones it has. Cron parsing and hashing are adapter or daemon work.
- Adapter crates never depend on each other. `vett-script-lua` depends on `vett-core`, `mlua`, `tokio` (for `spawn_blocking` and `Handle::block_on`), `serde_json`, `thiserror`. The daemon is the only composition root.
- Follow existing patterns: ports in `crates/vett-core/src/ports.rs`, fakes in `crates/vett-testkit/src/fakes.rs`, store contracts in `crates/vett-testkit/src/contract.rs`, migrations appended to `MIGRATIONS` in `crates/adapters/vett-store-sqlite/src/lib.rs`, DTOs in `crates/vett-api/src/dto.rs`, route constants in `crates/vett-api/src/routes.rs`, handlers in `crates/vett-daemon/src/routes/`, conversions in `crates/vett-daemon/src/convert.rs`, client methods in `crates/vett-client/src/`.
- Migration numbers below (13, 14, 15) are the next free ones today; use whatever is next when the task lands, and keep one migration per phase.
- Every run state change emits an event, persisted then published (`EventLog::emit`). Event payloads never carry secrets or prompts.
- `--json` prints exactly one document; exit codes per spec §15.2: an untrusted workflow, an unmet confirmation or the cost cap is `refused` (4); a run that ends unsuccessfully under `--wait` is 10.
- Tests never run a real `claude`, `gh` or `notify-send`: fakes from `vett-testkit`, fake scripts on `PATH` for adapter tests, as the review and notify tests do.
- Commit messages: conventional (`feat(core): …`), one commit per task.

## Decisions this plan makes

The delta spec records the decisions that differ from §11.1 and why (layers and trust, overrides as rows, native reviews, the dev agent, the cost cap, suspension, confirmed GitHub writes, event causes, pollers, notifications). Decisions that are only implementation:

- **One dynamic host entry point.** `HostApi::call(HostFn, Value) -> Result<Value, HostError>`, with `HostFn` an enum in core that knows each function's Lua name, the vett version it arrived in and whether it has effects. The Lua crate stays thin, a missing function is found by name, and the daemon's host parses arguments with serde.
- **Steps** are memoized in `workflow_steps`; a step name may be used once per run; answers are steps too (`wait:<key>`).
- **Catalog freshness:** layer directories are rescanned at most every 2 s; only files whose size or mtime changed are re-parsed. No file watcher.
- **Event view:** scripts and `where` see a normalized table per event, built by the pure `workflow::event_view(&Event, project_name)`: `{ kind, seq, at, project, cause, payload, pr?, issue?, task?, build?, review? }`. `where` keys are dotted paths (`["pr.repo"] = "acme/*"`) or nested tables; `*` globs match strings, and a list matches when any element does.

## Review Focus

1. **Sandbox.** A workflow cannot reach `io`, `os.execute`, `require`, `load` of bytecode, `debug`, `package` or the file system, and `string.rep` or an endless loop cannot take the daemon down. Pinned in Phase 2 (`sandbox_has_no_escape_hatches`, `endless_loop_hits_the_budget`, `memory_bomb_hits_the_limit`).
2. **Trust cannot be bypassed** by shadowing a built-in, by editing an approved file, by a symlink out of `.vett/workflows`, by a pull request checkout, or by a tracked file in `.vett/workflows.local`. Pinned in Phase 3 (`edited_project_file_needs_new_approval`, `project_file_shadowing_builtin_needs_approval`, `symlink_out_of_layer_is_refused`, `tracked_local_file_is_refused`) and Phase 7 (`untrusted_trigger_creates_pending_untrusted`).
3. **Resume is idempotent.** Answering a question or restarting the daemon re-executes the script but never repeats a completed step. Pinned in Phase 4 (`answer_reruns_without_repeating_steps`, `running_runs_resume_after_restart`).
4. **No duplicate runs and no loops.** Two events for one subject create one live run, also when they race; a workflow's own events never start it again; chains stop at depth 3. Pinned in Phase 4 (`live_subject_is_unique`) and Phase 7 (`refire_for_live_subject_is_dropped`, `own_events_do_not_fire`, `chain_stops_at_depth_three`).
5. **Money and GitHub.** Every agent call passes the cost cap; nothing is pushed or opened on GitHub without an answered host confirmation, also in `auto` runs. Pinned in Phase 5 (`pr_create_always_asks_first`, `push_always_asks_first`) and Phase 6 (`agent_is_refused_at_the_cap`).

## File Map

```
crates/vett-core/src/workflow/{mod,run,trigger,inputs}.rs  NEW  model, runs, matching, inputs
crates/vett-core/src/{poll.rs, dev.rs}                     NEW  poll diffs, dev agent types
crates/vett-core/src/services/{workflows,dev_agent,forge_poll}.rs  NEW
crates/vett-core/src/{event.rs, ports.rs, notify.rs, settings.rs}  changed
crates/adapters/vett-script-lua/                           NEW  LuaEngine, sandbox, builtin/*.lua
crates/adapters/vett-agent-claude/src/dev.rs               NEW  ClaudeDevAgent
crates/adapters/{vett-forge-gh, vett-store-sqlite, vett-system, vett-vcs-git}  changed
crates/vett-daemon/src/{workflow_fs, workflow_host, schedule, routes/workflows}.rs  NEW
crates/{vett-api, vett-client, vett-cli, vett-tui, vett-paths, vett-testkit}  changed
```

---

## Phase 1 — Workflow model and ports (core only)

Ships nothing visible; everything later builds on these types. One PR.

### Task 1.1: Workflow types and input coercion

**Files:**
- Create: `crates/vett-core/src/workflow/mod.rs`, `workflow/inputs.rs`; register `pub mod workflow;` in `crates/vett-core/src/lib.rs`.
- Test: `crates/vett-core/tests/workflow.rs` (new).

**Produces:**
```rust
pub enum Layer { Builtin, User, Project, Local }          // ordered: later wins
pub struct WorkflowName(String);                         // [a-z0-9][a-z0-9._-]{0,63}, from the file stem
pub struct WorkflowFile { pub name: WorkflowName, pub layer: Layer, pub path: Option<PathBuf>,
    pub source: Arc<str>, pub hash: String, pub error: Option<String> }
pub enum Mode { Auto, Ask }
pub struct TriggerSpec { pub on: String, pub cron: Option<String>, pub r#where: Option<Value>,
    pub mode: Mode, pub has_when: bool, pub has_inputs: bool, pub has_subject: bool, pub has_notify: bool }
pub enum InputType { String, Number, Bool, Pr, Issue, Effort, Task, Enum(Vec<String>) }
pub struct InputSpec { pub ty: InputType, pub required: bool, pub default: Option<Value>, pub description: Option<String> }
pub struct WorkflowDecl { pub name: WorkflowName, pub description: String, pub enabled: bool,
    pub inputs: BTreeMap<String, InputSpec>, pub triggers: Vec<TriggerSpec>,
    pub max_concurrent: u32 /*default 2*/, pub cooldown_secs: u64 /*default 0*/, pub uses: Vec<String> /*vett.* names referenced*/ }
pub struct WorkflowPrefs { pub enabled: Option<bool>, pub mode: Option<Mode>, pub max_concurrent: Option<u32>, pub cooldown_secs: Option<u64> }
/// Validates and fills defaults; `Invalid` names the input and what was expected.
pub fn coerce_inputs(spec: &BTreeMap<String, InputSpec>, given: &BTreeMap<String, Value>) -> CoreResult<BTreeMap<String, Value>>;
```
`Pr` accepts `42`, `"42"`, `"owner/repo#42"` and normalizes to `{repo?, number}`; `Effort` checks `settings::EFFORTS`; unknown given keys are `Invalid`.

- [ ] Write failing tests: name validation (`valid_names`, `hidden_characters_are_refused`), layer order, `coerce_inputs` (`missing_required_input_is_invalid`, `defaults_fill_in`, `pr_forms_normalize`, `unknown_input_is_invalid`, `effort_is_checked`).
- [ ] Implement; `justrust test -p vett-core --test workflow`; clippy; commit `feat(core): workflow declarations and inputs`.

### Task 1.2: Runs and their state machine

**Files:**
- Create: `crates/vett-core/src/workflow/run.rs`; add `WorkflowRunId` to `crates/vett-core/src/ids.rs`.
- Test: `crates/vett-core/tests/workflow.rs` (append).

**Produces:**
```rust
pub enum RunState { Pending, Running, Waiting, Succeeded, Failed, Cancelled, Dismissed }
pub enum PendingReason { Ask, Untrusted, Queued, Cooldown }
pub enum RunTrigger { Manual { by: String }, Event { seq: u64, kind: String, index: usize }, Child { parent: WorkflowRunId } }
pub struct Cause { pub workflow: WorkflowName, pub run: WorkflowRunId }
pub struct Question { pub key: String, pub text: String, pub options: Vec<String>, pub confirm: Option<Value> /*host-made: what will be written*/ }
pub struct WorkflowRun { pub id, pub workflow: WorkflowName, pub layer: Layer, pub path: Option<PathBuf>,
    pub hash: String, pub source: Arc<str>, pub project: Option<ProjectId>, pub inputs: BTreeMap<String, Value>,
    pub trigger: RunTrigger, pub event: Option<Value> /*the event view*/, pub subject: Option<String>,
    pub state: RunState, pub pending: Option<PendingReason>, pub question: Option<Question>,
    pub reason: Option<String>, pub result: Option<Value>, pub depth: u8, pub cause: Option<Cause>,
    pub force_over_cap: bool, pub cost_micros: u64, pub attempt: u32,
    pub created_at, pub started_at: Option<_>, pub finished_at: Option<_>, pub reminded_at: Option<_> }
impl WorkflowRun { pub fn move_to(&mut self, to: RunState, at: Timestamp) -> CoreResult<()>; pub fn is_live(&self) -> bool; }
pub enum RunOutcome { Succeeded(Value), Failed(String), Waiting(Question), Cancelled }
```
Transitions: Pending → Running | Dismissed | Cancelled; Running → Succeeded | Failed | Waiting | Cancelled | Running (restart, `attempt += 1`); Waiting → Running | Cancelled. Everything else is `InvalidTransition`. Live = Pending, Running or Waiting.

- [ ] Failing tests: a table of every (from, to) pair against the rules above (`run_transitions_follow_the_table`), `restart_counts_attempts`, `terminal_states_are_final`.
- [ ] Implement; test; clippy; commit `feat(core): workflow runs`.

### Task 1.3: Host functions, errors and the ports

**Files:**
- Modify: `crates/vett-core/src/workflow/mod.rs` (`HostFn`, `HostError`), `crates/vett-core/src/ports.rs`.
- Modify: `crates/vett-testkit/src/fakes.rs` (`FakeScriptEngine`, `RecordingHost`, `MemWorkflowStore`, `FakeWorkflowFiles`), `crates/vett-testkit/src/contract.rs` (workflow store contract, run part filled in Phase 4).

**Produces:**
```rust
pub enum HostFn { Log, StepGet, StepPut, WaitForHuman, Setting, TaskCreate, TaskGet, Build, Run, Review,
    Agent, GhPr, GhIssue, GhFailedChecks, PrCreate, GitPush, WorkflowRun, Notify }
impl HostFn {
    pub const ALL: [HostFn; 18];
    pub fn lua_name(self) -> Option<&'static str>; // "task.create", "gh.pr", ...; None for StepGet/StepPut, which vett.step uses
    pub fn since(self) -> &'static str;        // "0.3.0" for all of M3
    pub fn effectful(self) -> bool;            // Build, Run, Review, Agent, TaskCreate, PrCreate, GitPush, WorkflowRun, Notify
}
/// Names a script may use that vett does not have yet (`mise.task`, `recipe`, `ticket.*`, `msg.send`, `note.post`) and the milestone that adds them.
pub const LATER: &[(&str, &str)];
pub enum HostError { Refused(String), Invalid(String), NotFound(String), Failed(String), Suspend(Question), Cancelled }

#[async_trait] pub trait HostApi: Send + Sync {
    async fn call(&self, f: HostFn, args: Value) -> Result<Value, HostError>;
}
pub struct TriggerEval { pub fire: bool, pub inputs: Option<BTreeMap<String, Value>>, pub subject: Option<String> }
pub struct NotifyRequest { pub title: String, pub body: String, pub level: Urgency, pub actions: Vec<String> }
#[async_trait] pub trait ScriptEngine: Send + Sync {
    async fn load(&self, file: &WorkflowFile) -> Result<WorkflowDecl, ScriptError>;
    async fn eval_trigger(&self, file: &WorkflowFile, trigger: usize, event: &Value) -> Result<TriggerEval, ScriptError>;
    async fn notify_hook(&self, file: &WorkflowFile, trigger: Option<usize>, event: &Value, run: &Value) -> Result<Vec<NotifyRequest>, ScriptError>;
    async fn run(&self, run: &WorkflowRun, host: Arc<dyn HostApi>, cancel: CancelFlag) -> RunOutcome;
}
pub struct ScriptError { pub kind: ScriptErrorKind /*Syntax|Shape|Runtime|Budget|Memory|Missing*/, pub message: String, pub line: Option<u32> }
#[async_trait] pub trait WorkflowFiles: Send + Sync {
    async fn scan(&self, project: Option<&Path>) -> Result<Vec<WorkflowFile>, PortError>;
    async fn init_file(&self) -> Result<Option<WorkflowFile>, PortError>;
    async fn eject(&self, file: &WorkflowFile, to: Layer, project: Option<&Path>) -> Result<PathBuf, PortError>;
}
```
`notify_hook` with `trigger = None` calls `init.lua`'s `notify(workflow, ev, run)`. `scan` returns every file of every layer the project's clone sees, oldest layer first; `eject` is `Conflict` when the target exists. `CancelFlag` is an `Arc<AtomicBool>` in a small core type. `WorkflowStore` is declared here with the trust and prefs methods (Phase 3) and the run methods (Phase 4); the fake implements all of them in memory.

- [ ] Failing tests: `host_fn_names_are_unique`, `lua_names_parse_back`, `later_names_do_not_collide_with_host_fns`; testkit self-tests for `RecordingHost` (records calls, returns scripted values) and `FakeScriptEngine` (scripted outcomes per workflow name).
- [ ] Implement; `justrust test -p vett-core -p vett-testkit`; clippy; commit `feat(core): workflow ports`.

### Task 1.4: Event kinds and the event view

**Files:**
- Modify: `crates/vett-core/src/event.rs` (new kinds; `EventKind::ALL` grows), create `crates/vett-core/src/workflow/trigger.rs` (`event_view`, `matches_where`, `default_subject`).
- Modify: any exhaustive match on `EventKind` (`notify::toggles`, `notify::notification_for`, the TUI event formatter in `crates/vett-tui/src/fmt.rs`): new kinds notify nothing yet.
- Test: `crates/vett-core/tests/workflow.rs` (append), `crates/vett-core/tests/model.rs`.

New kinds: `workflow.pending|started|step|waiting|succeeded|failed|cancelled|dismissed|trigger_failed`, `pr.checks_failed|changes_requested|merged`, `issue.assigned|opened`, `agent.started|finished|failed`, `schedule.tick`.

`default_subject`: `review.requested` → `repo#n`; `pr.*` → `repo#n@head_sha`; `issue.*` → `repo#n`; `task.*`/`worktree.*` → task id; `build.*` → build id; `review.*` (others) → review id; `schedule.tick` → `schedule:<workflow>:<index>:<minute>`; else none (no dedup).

- [ ] Failing tests: `every_kind_round_trips` (extend the existing one), `event_view_normalizes_review_requested` (gives `ev.pr.repo`, `ev.pr.number`), `where_matches_globs_lists_and_nesting`, `where_on_missing_field_is_false`, `default_subjects`.
- [ ] Implement; test; clippy; commit `feat(core): workflow event kinds and event view`.

---

## Phase 2 — `vett-script-lua`: the engine

One PR. Tested against `RecordingHost`; nothing is wired into the daemon yet.

### Task 2.1: Crate, sandbox and budgets

**Files:**
- Create: `crates/adapters/vett-script-lua/{Cargo.toml,src/lib.rs,src/sandbox.rs,src/budget.rs}`; add to workspace `members` and `[workspace.dependencies]` in `Cargo.toml` (`mlua = { version = "<newest>", features = ["lua54", "vendored", "serialize"] }`).
- Test: `crates/adapters/vett-script-lua/tests/sandbox.rs`.

**Design:**
- `fn new_state(limits: Limits) -> mlua::Result<Lua>`: `Lua::new_with(StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8, LuaOptions::default())`; then remove `dofile`, `loadfile`, `load`, `require` and `collectgarbage`; replace `print` with a function that forwards to `vett.log`; add `os = { time, clock, date }` (read-only functions only). `string.dump` removed.
- `Limits { memory: usize /*64 MiB*/, budget: Duration }`: `lua.set_memory_limit`, and a hook every 10 000 instructions (`HookTriggers::new().every_nth_instruction(10_000)`) that errors with `budget exceeded` once the Lua-side time (wall time minus time spent inside host calls) passes `budget`, or when the cancel flag is set. Budgets: `when`/`inputs`/`subject` 100 ms, `notify` 1 s, a run 10 s of Lua time between host calls (host calls themselves may take hours).
- Each evaluation runs in `tokio::task::spawn_blocking` with a fresh state; `Lua` never crosses threads, so the `send` feature is not needed.

- [ ] Failing tests: `sandbox_has_no_escape_hatches` (each of `io`, `os.execute`, `os.getenv`, `require`, `load`, `loadfile`, `dofile`, `debug`, `package`, `string.dump` is nil), `print_goes_to_the_log`, `endless_loop_hits_the_budget` (`while true do end` fails as `Budget` in about 100 ms), `memory_bomb_hits_the_limit` (`string.rep("x", 1e9)` fails as `Memory`), `cancel_stops_a_loop`.
- [ ] Implement; `justrust test -p vett-script-lua` (and a musl build if the target is installed; CI's `bins.yml` covers it otherwise); clippy; commit `feat(script-lua): sandboxed Lua states with budgets`.

### Task 2.2: Loading and validating a workflow file

**Files:**
- Create: `crates/adapters/vett-script-lua/src/decl.rs`; `LuaEngine` in `lib.rs` implementing `ScriptEngine::load`.
- Test: `crates/adapters/vett-script-lua/tests/load.rs`.

**Rules:** the chunk must return a table. `name` is optional; when present it must equal the file's name. `description` string; `enabled` bool (default true); `inputs` as in Task 1.1; `limits = { max_concurrent, cooldown }` (`cooldown` a number of seconds or `"10m"`/`"2h"`); `triggers` a list, each with `on` (a known event kind, `"schedule"` or `"manual"`), `cron` (required with `schedule`, checked for 5 fields here; the daemon parses it), `where` (a table of plain values only, converted to JSON), `mode` (`auto`|`ask`, default `ask`), and optional functions `when`, `inputs`, `subject`, `notify`; `run` a function. Unknown keys are a `Shape` error naming the key and line. `uses` comes from a lexical scan for `vett.<name>`; names in `LATER` are flagged by `vett workflow list`, and calling one fails with `requires vett <milestone>`.

- [ ] Failing tests: `minimal_workflow_loads`, `name_must_match_file`, `unknown_key_is_a_shape_error_with_line`, `unknown_event_kind_is_refused`, `schedule_needs_cron`, `functions_are_detected`, `later_api_is_listed_in_uses`, `syntax_error_has_a_line`.
- [ ] Implement; test; clippy; commit `feat(script-lua): load workflow declarations`.

### Task 2.3: Trigger functions and notify hooks

**Files:**
- Create: `crates/adapters/vett-script-lua/src/trigger.rs`; implement `eval_trigger` and `notify_hook`.
- Test: `crates/adapters/vett-script-lua/tests/trigger.rs`.

`eval_trigger` loads the file in a fresh state, takes `triggers[i]`, passes the event view (JSON → Lua via `LuaSerdeExt`) read-only (a proxy table whose `__newindex` errors), and calls `when` → bool, `inputs` → table, `subject` → string, each only if present. `notify_hook` exposes only `vett.notify{}` (collected into `Vec<NotifyRequest>`, nothing sent) and `vett.log`; it gets `run` as `{ id, workflow, reason = "fired"|"reminder", inputs, subject, pending }`.

- [ ] Failing tests: `when_false_does_not_fire`, `when_cannot_write_the_event`, `when_cannot_call_effectful_host_functions`, `inputs_and_subject_are_returned`, `when_budget_is_100ms`, `notify_collects_requests`, `init_notify_gets_the_workflow_name`.
- [ ] Implement; test; clippy; commit `feat(script-lua): trigger predicates and notify hooks`.

### Task 2.4: Runs: the `vett` module and suspension

**Files:**
- Create: `crates/adapters/vett-script-lua/src/run.rs`, `src/module.rs` (builds the `vett` table from `HostFn::ALL`).
- Test: `crates/adapters/vett-script-lua/tests/run.rs`.

**Design:**
- `vett.inputs`, `vett.event`, `vett.project` and `vett.run` are set (read-only) before `run(ctx)` is called; `ctx` is the `vett` table.
- Each `HostFn` becomes a Lua function at its dotted name that converts its argument to JSON, calls `Handle::block_on(host.call(f, args))` (the handle is captured before `spawn_blocking`), and converts the result back. The hook's Lua-time clock is paused around the call.
- `vett.step(name, fn)`: `StepGet` → stored value returned as is; else run `fn`, require a JSON-convertible result (tables of strings, numbers, booleans, nil; functions are an error naming the step), `StepPut`. A second step with the same name in one run fails with a hint to add a suffix.
- An effectful call outside any step logs `warning: <fn> outside vett.step runs again on resume` once per function per run.
- `HostError::Suspend(q)` unwinds as a special Lua error the script cannot catch (it is re-raised by a wrapper around `pcall`/`xpcall`, which are replaced by versions that rethrow suspend and cancel errors), giving `RunOutcome::Waiting(q)`. `Cancelled` likewise gives `RunOutcome::Cancelled`. Any other error is `Failed` with the Lua traceback, also written to the log through `Log`.
- `run` returning a value: `Succeeded(json)`; returning nothing: `Succeeded(null)`.

- [ ] Failing tests: `steps_are_memoized` (second run with a host that has the step stored does not call the inner function), `duplicate_step_name_fails`, `step_result_must_be_data`, `suspend_cannot_be_caught_by_pcall`, `refused_can_be_caught_by_pcall`, `missing_function_says_which_vett`, `effectful_call_outside_step_warns_once`, `failure_has_a_traceback`.
- [ ] Implement; test; clippy; commit `feat(script-lua): run workflows against the host API`.

---

## Phase 3 — Layers, trust and the catalog

Ships `vett workflow list|show|trust|eject`. One PR.

### Task 3.1: Trust and prefs storage (migration 14)

Migration 13 is the review runs' `agents`/`too_large` columns (PR #11). Take the next free
numbers when this lands, whatever merged first.

**Files:** `crates/adapters/vett-store-sqlite/src/lib.rs`, `crates/vett-testkit/src/contract.rs`, `crates/adapters/vett-store-sqlite/tests/store.rs`.

```sql
CREATE TABLE workflow_trust (layer TEXT NOT NULL, path TEXT NOT NULL, hash TEXT NOT NULL,
  approved_at TEXT NOT NULL, PRIMARY KEY (layer, path, hash));
CREATE TABLE workflow_prefs (scope TEXT NOT NULL, workflow TEXT NOT NULL, prefs TEXT NOT NULL,
  PRIMARY KEY (scope, workflow));
```
`scope` is `Scope::key()` as for settings. Deleting a project deletes its prefs (in `delete_project`'s transaction, as settings are).

`WorkflowStore` methods: `trusted(layer, path, hash) -> bool`, `trust(layer, path, hash, at)`, `prefs(scope) -> BTreeMap<WorkflowName, WorkflowPrefs>`, `set_prefs(scope, name, Option<&WorkflowPrefs>)`.

- [ ] Contract tests first (`trust_is_per_hash`, `prefs_round_trip_and_clear`, `project_delete_drops_prefs`); run against `MemWorkflowStore` and SQLite; implement; `justrust test -p vett-store-sqlite -p vett-testkit`; clippy; commit `feat(store): workflow trust and prefs`.

### Task 3.2: The layer reader

**Files:**
- Create: `crates/vett-daemon/src/workflow_fs.rs` (`FsWorkflows` implementing `WorkflowFiles`).
- Modify: `crates/vett-paths/src/lib.rs` (`Paths::workflows_dir()` = `<config>/workflows`, `Paths::init_file()` = `<config>/init.lua`).
- Create: `crates/adapters/vett-script-lua/builtin/` (empty list for now) and `pub const BUILTINS: &[(&str, &str)]` in `vett-script-lua` (name, source via `include_str!`); the daemon passes it to `FsWorkflows::new`.
- Test: unit tests in `workflow_fs.rs` with temp dirs, as `selection_fs.rs` does.

**Rules:** reuse `selection_fs.rs`'s helpers (refuse roots inside vett's own directories, open without following symlinks out of the root, reject `..`, size cap: 256 KiB per file, UTF-8 only, no hidden characters). Only `*.lua` directly in the layer directory. The hash is the lowercase hex SHA-256 of the bytes (`sha2`, added to the daemon's dependencies; it is already in `Cargo.lock`). `eject` creates the directory, writes with `create_new`, and for the local layer appends `.vett/workflows.local/` to `<clone>/.git/info/exclude` if missing.

- [ ] Failing tests: `layers_are_scanned_in_order`, `symlink_out_of_layer_is_refused`, `oversized_file_is_an_entry_error`, `eject_to_local_excludes_it`, `eject_refuses_to_overwrite`, `vett_home_isolates_user_workflows`.
- [ ] Implement; `justrust test -p vett-daemon --lib workflow_fs`; clippy; commit `feat(daemon): read workflow layers`.

### Task 3.3: The catalog in `WorkflowService`

**Files:**
- Create: `crates/vett-core/src/services/workflows.rs` (register in `services/mod.rs`).
- Modify: `ports.rs` (`Vcs::is_tracked`), `crates/adapters/vett-vcs-git/src/lib.rs` and its tests, `FakeVcs`.
- Test: `crates/vett-core/tests/workflows.rs`.

**Produces:**
```rust
pub struct CatalogEntry { pub file: WorkflowFile, pub decl: Option<WorkflowDecl>, pub error: Option<String>,
    pub shadows: Vec<(Layer, Option<PathBuf>)>, pub trusted: bool, pub prefs: WorkflowPrefs /*resolved*/,
    pub missing: Vec<(String, String)> /*LATER names used*/ }
impl WorkflowService {
    pub async fn catalog(&self, project: Option<ProjectId>) -> CoreResult<Vec<CatalogEntry>>;
    pub async fn entry(&self, project: Option<ProjectId>, name: &WorkflowName) -> CoreResult<CatalogEntry>;
    pub async fn trust(&self, project: Option<ProjectId>, name: Option<&WorkflowName>) -> CoreResult<Vec<CatalogEntry>>;
    pub async fn eject(&self, project: Option<ProjectId>, name: &WorkflowName, to: Layer) -> CoreResult<PathBuf>;
    pub async fn set_prefs(&self, scope: Scope, name: &WorkflowName, prefs: Option<WorkflowPrefs>) -> CoreResult<()>;
}
```
The effective entry per name is the latest layer's; earlier ones are `shadows`. `trusted` is true for builtin and user, else `WorkflowStore::trusted`. A local-layer file that git tracks (new `Vcs::is_tracked(root, path)`, `git ls-files --error-unmatch`) gets the error `tracked by git; .vett/workflows.local is for untracked files` and is never trusted. A file that fails to load still shadows earlier layers and shows its error, so a broken edit is noticed instead of being silently replaced by the built-in. Parsed declarations are cached by (layer, path, hash); the scan is refreshed at most every 2 s per project (the clock port, so tests control it).

- [ ] Failing tests with `FakeWorkflowFiles` and `FakeScriptEngine`: `later_layer_wins_and_lists_shadows`, `edited_project_file_needs_new_approval`, `project_file_shadowing_builtin_needs_approval`, `user_layer_is_trusted`, `tracked_local_file_is_refused`, `broken_file_shadows_and_reports`, `prefs_project_over_global_over_file`, `trust_all_of_a_project`.
- [ ] Implement; `justrust test -p vett-core --test workflows`; clippy; commit `feat(core): workflow catalog and trust`.

### Task 3.4: API, client and CLI for the catalog

**Files:** `crates/vett-api/src/{dto.rs,routes.rs}`, `crates/vett-daemon/src/routes/workflows.rs` (new), `routes/mod.rs`, `convert.rs`, `state.rs` (construct `LuaEngine`, `FsWorkflows`, `WorkflowService`), `crates/vett-client/src/workflows.rs`, `crates/vett-cli/src/{cli.rs,commands/workflow.rs,output.rs}`.

Routes: `GET /v1/workflows?project=`, `GET /v1/workflows/{name}?project=` (with source), `POST /v1/workflows/trust {project, workflow?}`, `POST /v1/workflows/{name}/eject {project?, to}`, `PUT|DELETE /v1/workflows/{name}/prefs?project=` (`{enabled?, mode?, max_concurrent?, cooldown_secs?}`; no `project` means global). `project` resolves like other routes (`resolve_scope`: name, `owner/repo` or `cwd`).

CLI: `vett workflow list [--project P] [--all]` (columns NAME, LAYER, TRIGGERS, TRUSTED, STATE; shadowed files with `--all`), `vett workflow show NAME` (layer, path, hash, inputs, triggers, prefs, missing APIs, source with `--source`), `vett workflow trust [NAME] [--project P] [--yes]` (on a terminal shows path, layer, hash and line count and asks; without one `--yes` is required, else exit 4), `vett workflow eject NAME --to user|project|local`, `vett workflow enable|disable NAME [--project P | --global]`, `vett workflow mode NAME auto|ask [--project P | --global]`.

- [ ] Failing tests: daemon route tests (`list_shows_layers_and_trust`, `trust_requires_project_for_project_files`, `eject_conflict_is_409`), client test, CLI e2e (`workflow list --json`, `workflow trust` without a terminal or `--yes` exits 4).
- [ ] Implement; `justrust test -p vett-daemon -p vett-client -p vett-cli`; clippy; commit `feat: vett workflow list, show, trust, eject`.

---

## Phase 4 — Runs: storage, execution and manual starts

Ships `vett workflow run|runs|log|cancel|answer` with the host functions that need no subsystem (`log`, `step`, `wait_for_human`, `setting`). One PR.

### Task 4.1: Run storage (migration 15)

**Files:** `crates/adapters/vett-store-sqlite/src/lib.rs`, `crates/vett-testkit/src/{contract.rs,fakes.rs}`, store tests.

```sql
CREATE TABLE workflow_runs (
  id TEXT PRIMARY KEY, workflow TEXT NOT NULL, layer TEXT NOT NULL, path TEXT, hash TEXT NOT NULL,
  source TEXT NOT NULL, project_id TEXT REFERENCES projects(id), inputs TEXT NOT NULL,
  trigger TEXT NOT NULL, event TEXT, subject TEXT, state TEXT NOT NULL, pending TEXT,
  question TEXT, reason TEXT, result TEXT, depth INTEGER NOT NULL DEFAULT 0, cause TEXT,
  force_over_cap INTEGER NOT NULL DEFAULT 0, cost_micros INTEGER NOT NULL DEFAULT 0,
  attempt INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, started_at TEXT,
  finished_at TEXT, reminded_at TEXT);
CREATE UNIQUE INDEX workflow_runs_live_subject
  ON workflow_runs (workflow, IFNULL(project_id, ''), subject)
  WHERE subject IS NOT NULL AND state IN ('pending', 'running', 'waiting');
CREATE INDEX workflow_runs_state ON workflow_runs (state, created_at);
CREATE TABLE workflow_steps (run TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
  name TEXT NOT NULL, result TEXT NOT NULL, at TEXT NOT NULL, PRIMARY KEY (run, name));
```
`IFNULL` makes global runs (no project) deduplicate too; SQLite treats NULLs as distinct in a unique index otherwise. Answers to questions are stored as steps (`wait:<key>`), so no extra column.

`WorkflowStore` run methods: `insert_run` (`Conflict` on the live-subject index), `update_run` (mutable fields only, like `update_review`), `get_run`, `list_runs(filter: RunFilter { states, workflow, project, older_than }, limit)` newest first, `step(run, name)`, `put_step(run, name, value, at)` (`Conflict` if present), `live_count(workflow, project)`, `last_finished(workflow, project)` (for cooldown). A project with runs cannot be deleted while any is live (`Conflict`, like tasks); finished runs are deleted with it.

- [ ] Contract tests first: `live_subject_is_unique` (also two concurrent inserts), `finished_subject_can_run_again`, `global_runs_deduplicate`, `steps_round_trip_and_do_not_overwrite`, `filter_by_state_workflow_project_age`; implement; test; clippy; commit `feat(store): workflow runs and steps`.

### Task 4.2: Executing runs in `WorkflowService`

**Files:** `crates/vett-core/src/services/workflows.rs`, `crates/vett-core/tests/workflows.rs`.

**Produces:**
```rust
pub struct StartRun { pub project: Option<ProjectId>, pub name: WorkflowName, pub inputs: BTreeMap<String, Value>,
    pub by: String, pub force_over_cap: bool }
pub type HostFactory = Arc<dyn Fn(&WorkflowRun, CancelFlag) -> Arc<dyn HostApi> + Send + Sync>;
impl WorkflowService {
    /// `Refused` (with a `vett workflow trust` hint) when untrusted; `Invalid` for bad inputs.
    pub async fn start_manual(&self, start: StartRun) -> CoreResult<WorkflowRun>;
    /// Starts every `pending` run with reason `queued` or `cooldown` whose limit allows it now; one future per started run (spawn each).
    pub async fn pump(self: &Arc<Self>) -> Pumped;
    pub async fn answer(&self, id: WorkflowRunId, answer: &str) -> CoreResult<WorkflowRun>;
    pub async fn cancel(&self, id: WorkflowRunId, reason: String) -> CoreResult<WorkflowRun>;
    /// At startup: `running` runs go back to running (attempt + 1) and are re-executed; `waiting` and `pending` stay.
    pub async fn recover(self: &Arc<Self>) -> CoreResult<Vec<BoxFuture<'static, CoreResult<()>>>>;
    pub async fn get(&self, id) -> CoreResult<WorkflowRun>; pub async fn list(&self, filter, limit) -> CoreResult<Vec<WorkflowRun>>;
    pub async fn resolve(&self, key: &str) -> CoreResult<WorkflowRun>; // full id or ≥4-char prefix/suffix, like builds
}
```
Running a run: `move_to(Running)`, emit `workflow.started`, call `engine.run(&run, host, cancel)`, then map the outcome to `Succeeded`/`Failed`/`Waiting`/`Cancelled` and emit the matching event (`workflow.waiting` carries the question text and options, never answers or step data). `max_concurrent` counts `running` runs of the workflow per project; a manual start over the limit is created `pending` with reason `queued` and started by `pump`. Cancelling sets the run's `CancelFlag` (kept in a map of running runs, like build stop handles) and, for `pending`/`waiting`, moves it straight to `cancelled`.

Answering checks the answer against the question's options (when there are any), stores it with `put_step("wait:<key>")`, moves `Waiting → Running` and re-executes. The host factory is injected so core tests use `RecordingHost`; the daemon passes its own (Task 4.3).

- [ ] Failing tests with `FakeScriptEngine`: `manual_start_runs_and_succeeds`, `untrusted_manual_start_is_refused`, `bad_inputs_are_invalid`, `over_the_limit_waits_queued_then_runs`, `answer_reruns_without_repeating_steps` (engine fake that records which steps ran), `answer_must_be_an_option`, `cancel_running_sets_the_flag`, `running_runs_resume_after_restart`, `events_follow_each_transition`.
- [ ] Implement; test; clippy; commit `feat(core): run workflows`.

### Task 4.3: The daemon host (basic functions) and wiring

**Files:**
- Create: `crates/vett-daemon/src/workflow_host.rs` (`DaemonHost { state: AppState, run: WorkflowRun, cancel: CancelFlag, log: RunLog }`).
- Modify: `crates/vett-daemon/src/state.rs` (`Inner.workflows: Arc<WorkflowService>`, `pump_workflows()`, `start_workflows()` with a 5 s ticker like `start_reviews`; `stop_work` cancels running runs after the grace period: they resume on the next start), `crates/vett-daemon/src/run.rs` (call `start_workflows` after `start_reviews`), `crates/vett-daemon/src/routes/system.rs` (`/v1/status` gets `workflows_pending|running|waiting`).

The run log is `<data>/logs/workflows/<run id>.log`: one line per `vett.log` call, step start and end, host call (function and outcome, no arguments), warning and error (with the traceback). Host functions here: `Log`, `StepGet`, `StepPut`, `WaitForHuman` (stored answer → return it; else `Suspend`), `Setting` (read-only `SettingsService::value` for the run's project; keys under `cost.*` and `notifications.*` included, nothing secret exists in settings). Every other `HostFn` returns `Failed("not available yet")` until its phase.

- [ ] Failing daemon tests (`crates/vett-daemon/tests/api.rs` style, with the real `LuaEngine` and temp user-layer files): `manual_run_logs_and_succeeds`, `wait_for_human_then_answer_completes`, `restart_resumes_running_runs` (stop the state mid-run, recover with a fresh state on the same store).
- [ ] Implement; `justrust test -p vett-daemon`; clippy; commit `feat(daemon): execute workflow runs`.

### Task 4.4: Run routes, client and CLI

**Files:** API DTOs and routes, `routes/workflows.rs`, client, `commands/workflow.rs`, `output.rs`.

Routes: `POST /v1/workflows/{name}/runs {project?, inputs, force_over_cap}`, `GET /v1/workflow-runs?state=&workflow=&project=&limit=`, `GET /v1/workflow-runs/{key}` (with steps' names and times, not their values), `GET /v1/workflow-runs/{key}/log?offset=&max=` (same chunking as build logs: reuse `routes/builds.rs`'s helper), `POST /v1/workflow-runs/{key}/cancel {reason}`, `POST /v1/workflow-runs/{key}/answer {answer}`.

CLI: `vett workflow run NAME [--project P] [--input k=v]... [--wait] [--force-over-cap]` (on a terminal an untrusted workflow offers to trust it first; `--wait` follows the log: exit 0, 10 on failure or cancel, 130 on Ctrl-C after cancelling, 4 with the question printed when the run waits), `vett workflow runs [--state S] [--workflow W] [--all]`, `vett workflow log RUN [--follow]`, `vett workflow cancel RUN`, `vett workflow answer RUN ANSWER` (on a terminal without ANSWER: shows the question and a picker).

- [ ] Failing tests: route tests for each endpoint, CLI e2e `workflow run --wait --json` success and failure exit codes, `workflow answer` resumes.
- [ ] Implement; test; clippy; commit `feat: run workflows from the CLI`.

---

## Phase 5 — Host API over the existing subsystems

One PR. After it, user and project workflows can create tasks, build, run commands, review, read GitHub, open PRs after confirming, start other workflows and notify.

### Task 5.1: Event causes (migration 16)

**Files:** `crates/vett-core/src/event.rs` (`NewEvent.cause`, `Event.cause: Option<Cause>`, `#[serde(default)]`), `services/{tasks,builds,reviews}.rs` (each `emit` helper derives the cause from the entity), `task.rs` (`Task.origin: Option<String>`), `review.rs` (`ReviewRun.requested_by: Option<String>`), `services/tasks.rs` (`NewTask.origin`), `services/reviews.rs` (`StartReview.requested_by`), store adapter and fakes, every `NewEvent { … }` literal (add `cause: None`).

```sql
ALTER TABLE events ADD COLUMN cause TEXT;
ALTER TABLE tasks ADD COLUMN origin TEXT;
ALTER TABLE reviews ADD COLUMN requested_by TEXT;
```
A cause is parsed from `workflow:<name>:<run id>` in those fields (`Cause::parse`, pure). The SSE stream and `EventDto` carry `cause` (optional; old clients ignore it).

- [ ] Failing tests: `build_events_carry_the_requesting_run` (also `build.failed` emitted by the pump later), `task_events_carry_origin`, `review_events_carry_requested_by`, store `events_cause_round_trips`.
- [ ] Implement; `justrust test --workspace`; clippy; commit `feat(core): event causes`.

### Task 5.2: Tasks, builds and plain commands

**Files:** `crates/vett-daemon/src/workflow_host.rs`; move the target and attribution logic of `routes/builds.rs::submit` into `pub(crate) async fn submit_build(s: &AppState, req: BuildRequest) -> Result<BuildJob, ApiError>` used by both; `crates/vett-core/src/services/tasks.rs` and `ports.rs` (tasks on an existing branch).

- `vett.task.create{ name, base?, kind?, priority?, branch? }` → `TaskService::create` with `origin = workflow:<name>:<run>` and the run's project (`Invalid` without one). With `branch`, the task adopts that existing branch (new `NewTask.adopt`, new `Vcs::add_branch_worktree(root, path, branch)`: the local branch, else `origin/<branch>` with tracking; `Conflict` when it is checked out elsewhere). Returns `{ id, slug, branch, base, worktree }`. `vett.task.get(slug)` → the same shape or nil.
- `vett.build{ cmd, task?, cwd?, remote?, ["local"]?, priority? = "workflow", fetch?, destination?, tail? = 50 }` → submits with `requested_by = workflow:<name>:<run>`, waits for the end (polling `BuildService::get` every second, cancelling the build when the run is cancelled), then `fetch` if asked. Returns `{ id, ok, state, code, reason, log_tail }` (the last `tail` lines). `cwd` must be inside the run project's clone or one of its task worktrees.
- `vett.run{ cmd, task?, cwd?, timeout? = 600 }` → the local `BuildRunner` directly (not queued; spec §11.1), output appended to the run log and returned capped at 64 KiB: `{ ok, code, output }`.

- [ ] Failing tests (daemon, fake runner and fake vcs): `task_create_records_origin`, `adopt_existing_branch`, `build_waits_and_returns_the_tail`, `build_uses_the_default_remote`, `cancelling_the_run_cancels_its_build`, `run_outside_the_project_is_refused`; vcs-git test for `add_branch_worktree` (local, remote-only, checked out elsewhere).
- [ ] Implement; test; clippy; commit `feat(daemon): tasks, builds and commands for workflows`.

### Task 5.3: Reviews, GitHub reads and child workflows

**Files:** `workflow_host.rs`; `crates/vett-core/src/services/reviews.rs` only if a getter is missing.

- `vett.review{ pr, effort?, profile?, wait? = true }` → `ReviewService::start` (priority `normal`, `requested_by`, the run's `force_over_cap`), so the queue, head dedup and cost cap apply; waits until `drafted`, `failed` or `cancelled`. Returns `{ id, state, verdict, summary, comments = n, url }`.
- `vett.gh.pr(n)` (`Forge::pull_info` → `{ repo, number, title, author, url, base_ref, head_ref, head_sha, draft, labels }`), `vett.gh.issue(n)` (`Forge::issue`, body cut to 20 000 characters, marked untrusted in the returned table: `untrusted_body`). `n` may be `owner/repo#n` for another registered project's repo.
- `vett.workflow.run(name, inputs, { wait = true })` → a child run (`RunTrigger::Child`, depth + 1, same project, same `force_over_cap`); an untrusted child is created `pending` (`untrusted`) and returned without waiting. Returns `{ id, state, result }`.

- [ ] Failing tests: `review_goes_through_the_queue_and_dedups`, `review_refused_at_the_cap_fails_the_call`, `gh_issue_body_is_marked_untrusted`, `child_run_waits_for_result`, `untrusted_child_stays_pending`.
- [ ] Implement; test; clippy; commit `feat(daemon): reviews, GitHub reads and child workflows`.

### Task 5.4: Confirmed GitHub writes and `vett.notify`

**Files:** `workflow_host.rs`, `crates/vett-core/src/services/notify.rs` (`notify_workflow(project, NotifyRequest, run)`), `crates/vett-core/src/settings.rs` (`notifications.workflows`, `workflows.triggers`, `workflows.remind_after_mins`, `workflows.poll_secs`, `build.command`).

- `vett.pr.create{ task, draft? = true, title?, body?, base? }`: step 1 `AuthoringService::plan_pr` (agent draft, cost gate, `pr_issue` profile) stored as the hidden step `confirm:pr:<task>:plan`; step 2 suspend with a host question `{ key = "confirm:pr:<task>", text = "Push <branch> and open a draft PR into <base>?", options = { "yes", "no" }, confirm = { title, body, branch, base, draft } }`; on `yes`, `create_pr`; on `no`, the call fails with `Refused("declined")`. Returns `{ number, url, warnings }`.
- `vett.git.push{ task }`: same pattern with `Vcs::push_branch` (never forced).
- The confirmation key includes a hash of what will be written, so a re-execution that would write something different asks again.
- `vett.notify{ title, body, level?, actions?, channels? }` → `NotifyService::notify_workflow`: respects `notifications.enabled` and `notifications.workflows` for the project, goes through the throttle, tag `workflow.<name>`. Actions are passed through (applied in Phase 8); `channels` other than `desktop` warn once in the run log.

- [ ] Failing tests: `pr_create_always_asks_first` (also in an `auto` run), `declined_pr_create_fails_the_call`, `changed_draft_asks_again`, `push_always_asks_first`, `notify_respects_the_toggles`.
- [ ] Implement; test; clippy; commit `feat(daemon): confirmed GitHub writes and notifications from workflows`.

---

## Phase 6 — The headless dev agent (`vett.agent`)

One PR.

### Task 6.1: `DevAgent` port and claude adapter

**Files:**
- Modify: `crates/vett-core/src/ports.rs` (`DevAgent`), create `crates/vett-core/src/dev.rs` (`DevSpec`, `DevOutcome`, `StartedDev`).
- Create: `crates/adapters/vett-agent-claude/src/dev.rs` (`ClaudeDevAgent`), export from `lib.rs`; `crates/vett-daemon/src/agent.rs` (`AgentLocator::dev()`, default `Err(missing_claude)`; `ClaudeLocator` and `FixedAgents` implement it).
- Modify: `crates/vett-testkit/src/fakes.rs` (`FakeDevAgent`).
- Test: `crates/adapters/vett-agent-claude/src/tests.rs` (fake `claude` script, as the review tests do).

```rust
pub struct DevSpec { pub cwd: PathBuf, pub prompt: String, pub persona: Option<String>, pub context: Vec<ReviewGuide>,
    pub model: Option<String>, pub effort: Option<Effort>, pub permission_mode: String, pub read_only: bool,
    pub allowed_tools: Vec<String>, pub resume: Option<String>, pub log: PathBuf, pub timeout: Duration }
pub struct DevOutcome { pub session: Option<String>, pub text: String, pub is_error: bool, pub usage: Option<AgentUsage> }
#[async_trait] pub trait DevAgent: Send + Sync { async fn start(&self, spec: &DevSpec) -> Result<StartedDev, PortError>; }
```
Invocation: `claude -p --output-format json --permission-mode <mode> [--model M] [--effort E] [--resume S] --allowedTools <list> --append-system-prompt <vett addendum: work only in this worktree; build and test with `vett build run -- <cmd>`; commit your work; never push>` with the prompt on stdin (persona section first, then the body, then the context files, the order the profiles design gives), cwd the worktree, its own process group, SIGTERM then SIGKILL after `KILL_GRACE` on cancel, stdout capped, stderr to the log. `read_only` uses the review agent's tool set (`Read,Grep,Glob` plus `Bash(git diff:*)`, `Bash(git log:*)`). No user settings file unless `[agents] claude_user_settings`, as for reviews. Usage parsed with the existing `parse_usage`.

- [ ] Failing tests: `dev_argv_has_mode_model_effort_and_tools`, `read_only_has_no_write_tools`, `resume_passes_the_session`, `bypass_is_refused` (`Invalid` before spawning), `cancel_kills_the_group`, `usage_is_parsed`, `timeout_fails_the_run`.
- [ ] Implement; `justrust test -p vett-agent-claude`; clippy; commit `feat(agent-claude): headless dev agent`.

### Task 6.2: `DevAgentService`: slots, selection and cost

**Files:** `crates/vett-core/src/services/dev_agent.rs`, `crates/vett-daemon/src/config.rs` (`[agents] max_dev`, default 2, clamped 1..=16), `state.rs`, `workflow_host.rs` (`Agent`), `crates/vett-core/src/power.rs` + `state.rs::busy` (running dev agents keep the machine awake).

`run(DevRequest { project, task, prompt, kind: Dev|Review, selection: SelectionRequest, resume, cause, force_over_cap })`: resolves the selection with `WorkKind::Build` through `SelectionService` (persona and context read from the clone, frozen), refuses `bypassPermissions`, `CostService::gate`, waits for a slot (a fair FIFO of `max_dev`), emits `agent.started`, runs, records cost (`AgentClass::Build`, reference `workflow:<run>`), adds it to the run's `cost_micros`, emits `agent.finished` or `agent.failed` (payload: task, kind, session, cost; never the prompt or text).

`vett.agent{ task, prompt, kind? = "dev", effort?, model?, profile?, persona?, context?, resume?, timeout? = 3600 }` → `{ session, text, ok, cost_usd }`.

- [ ] Failing tests (core, fakes): `agent_is_refused_at_the_cap`, `slots_queue_the_third_agent`, `selection_uses_the_build_profile`, `cost_is_recorded_on_the_run`, `failed_agent_emits_agent_failed`; daemon: `vett_agent_runs_in_the_task_worktree`.
- [ ] Implement; test; clippy; commit `feat: dev agents for workflows`.

---

## Phase 7 — Triggers: pollers, dispatcher and schedules

The phase that makes workflows start by themselves. Two PRs: 7.1–7.2, then 7.3–7.5.

### Task 7.1: Forge additions and pure poll diffs

**Files:** `crates/vett-core/src/ports.rs` (Forge), `crates/vett-core/src/poll.rs` (new), `crates/adapters/vett-forge-gh/src/{lib.rs,args.rs,parse.rs}` with recorded fixtures in its tests, `FakeForge`.

```rust
pub struct PrStatus { pub number: u64, pub title: String, pub url: String, pub head_ref: String, pub head_sha: String,
    pub is_draft: bool, pub state: ItemState /*open|closed|merged*/, pub checks: Checks /*None|Pending|Passing|Failing*/,
    pub review_decision: Option<String>, pub updated_at: Timestamp }
async fn my_prs(&self, repo: &RepoSlug) -> Result<Vec<PrStatus>, PortError>;
  // gh pr list --repo R --author @me --state all --limit 50 --json number,title,url,headRefName,headRefOid,isDraft,state,statusCheckRollup,reviewDecision,updatedAt
async fn failed_check_logs(&self, repo: &RepoSlug, head_sha: &str, max_bytes: usize) -> Result<Vec<CheckLog>, PortError>;
  // gh run list --commit SHA --json databaseId,name,conclusion,url ; gh run view ID --log-failed (cut to max_bytes, tail kept)
```
`poll.rs` (pure): `PrSnapshot`/`IssueSnapshot` (serializable), `diff_prs(prev: Option<&PrSnapshot>, now) -> Vec<(EventKind, Value)>` (first poll: nothing; `checks_failed` once per (number, head_sha); `changes_requested` on the transition into `CHANGES_REQUESTED`, once per head; `merged` once), `diff_issues(prev, assigned_now, opened_now)` (`issue.assigned` for numbers newly assigned; `issue.opened` for open issues newer than the newest seen).

- [ ] Failing tests: fixture parsing (`my_prs_parses_rollup_and_decision`, `failed_logs_are_cut_from_the_head`), `diff_first_poll_is_silent`, `checks_fail_once_per_head`, `new_head_failing_fires_again`, `merged_once`, `issues_assigned_and_opened`.
- [ ] Implement; `justrust test -p vett-core -p vett-forge-gh`; clippy; commit `feat: forge polling for PR and issue events`.

### Task 7.2: Poll tickers

**Files:** `crates/vett-core/src/services/workflows.rs` (`subscribed_kinds(project) -> BTreeSet<EventKind>` from the catalog and prefs), `crates/vett-core/src/services/notify.rs` (`poll_requests` takes a `wanted_by_triggers: bool`), new `crates/vett-core/src/services/forge_poll.rs` (`ForgePollService::poll(project, kinds)` with snapshots in `StateStore` under `poll.prs.<project id>` and `poll.issues.<project id>`), `crates/vett-daemon/src/state.rs` (`start_forge_polls()` every `workflows.poll_secs`), `workflow_host.rs` (`vett.gh.failed_checks(n)`: the PR's head, then `failed_check_logs`, 64 KiB).

The review request poller now runs when notifications allow it or a trigger subscribes to `review.requested`, and forgets its seen set only when neither does. A project is polled only for the kinds its enabled triggers subscribe to; a repository registered twice is polled once. `RateLimited` doubles that project's interval up to 1 h.

- [ ] Failing tests: `poller_runs_for_triggers_with_notifications_off`, `no_subscriptions_no_gh_calls`, `poll_emits_events_with_project`, `rate_limit_backs_off`.
- [ ] Implement; test; clippy; commit `feat: poll GitHub for workflow triggers`.

### Task 7.3: The dispatcher

**Files:** `crates/vett-core/src/workflow/trigger.rs` (pure: `candidates(&[CatalogEntry], &Event) -> Vec<(entry, trigger index)>` after prefs, `on` and `where`; `loop_guard(&Event, &WorkflowName, depth)`), `services/workflows.rs` (`on_event`), `crates/vett-daemon/src/state.rs` (`start_dispatcher()`: subscribes to the bus before `daemon.started` is emitted, keeps a cursor in `StateStore` `workflows.cursor`, on `Lagged` or at start reads the missed events from the event log).

`on_event(event)`, per candidate: skip (debug log) when `workflows.triggers` is off, the trigger or workflow is disabled, the cause is a run of this workflow, or the cause run's depth is 2 or more. Evaluate `when`/`inputs`/`subject`; an error emits `workflow.trigger_failed {workflow, trigger, error}` and disables the trigger in memory until the file's hash changes. Inputs default to the event's fields of the same name (`pr`, `issue`, `task`, `build`), the subject to `default_subject`; coerce the inputs. Create the run: untrusted → `pending (untrusted)`; `ask` → `pending (ask)` and `workflow.pending`; `auto` → `pending (queued)`, then `pump`. A `Conflict` from the live-subject index drops the fire. An `auto` fire within `cooldown_secs` of the workflow's last finished run in that project is `pending (cooldown)` until the cooldown ends.

- [ ] Failing tests (core, fakes): `ask_trigger_creates_pending`, `auto_trigger_runs`, `where_filters`, `when_error_disables_trigger_until_file_changes`, `refire_for_live_subject_is_dropped`, `own_events_do_not_fire`, `chain_stops_at_depth_three`, `untrusted_trigger_creates_pending_untrusted`, `master_switch_stops_triggers_not_manual_runs`, `mode_pref_overrides_file`, `cooldown_delays_auto_runs`; daemon: `dispatcher_catches_up_after_lag`.
- [ ] Implement; test; clippy; commit `feat: trigger dispatcher`.

### Task 7.4: Schedules

**Files:** `crates/vett-daemon/src/schedule.rs` (new; `croner` added to the daemon), `state.rs` (`start_scheduler()`).

Every minute boundary the scheduler walks the catalog (global, then each project) for enabled `on = "schedule"` triggers, parses `cron` with `croner` (an invalid one is a `workflow.trigger_failed`, once per hash), and for each one due in the past minute (local time, the daemon's time zone) emits `schedule.tick { workflow, trigger, at }` with the project (none for user and built-in layers). The last tick per (project, workflow, trigger) is kept in the `StateStore`, so a restart in the same minute does not tick twice; missed minutes are not caught up. The dispatcher matches a tick only to the workflow it names.

- [ ] Failing tests (fake clock): `weekday_morning_ticks_once`, `restart_does_not_double_tick`, `invalid_cron_is_reported_once`, `tick_fires_only_its_workflow`.
- [ ] Implement; test; clippy; commit `feat(daemon): schedule triggers`.

### Task 7.5: Pending runs: start, dismiss, bulk

**Files:** `services/workflows.rs` (`start_pending(ids | filter { workflow, project, older_than }, inputs, force_over_cap)`, `dismiss(id)`), routes, client, CLI.

Routes: `GET /v1/workflow-runs?state=pending` (exists), `POST /v1/workflow-runs/start { ids?, workflow?, project?, older_than?, inputs, force_over_cap }` (an untrusted run is refused with the trust hint; inputs given here override the trigger's; each run's limit still applies, surplus stays `queued`), `POST /v1/workflow-runs/{key}/dismiss`.

CLI: `vett workflow pending [--workflow W] [--project P]` (AGE, WORKFLOW, SUBJECT, REASON), `vett workflow start RUN... [--input k=v]...`, `vett workflow start --pending [--workflow W] [--older-than 4h] [--input k=v]` (asks on a terminal when `confirm.bulk` is on), `vett workflow dismiss RUN...`.

- [ ] Failing tests: `bulk_start_respects_limits`, `start_untrusted_is_refused`, `dismiss_frees_the_subject`, CLI e2e `workflow pending --json`.
- [ ] Implement; test; clippy; commit `feat: start and dismiss pending workflow runs`.

---

## Phase 8 — Notify hooks, `init.lua` and reminders

One PR.

### Task 8.1: Hooks on fire and on reminder

**Files:** `services/workflows.rs` (`notify_fired(run)`, `remind_due()`), `state.rs` (reminder ticker every minute), `services/notify.rs`.

When a trigger creates a run (any mode), call the trigger's `notify` if it has one, else `init.lua`'s `notify(workflow, ev, run)` if that exists, else nothing (spec: empty by default; the built-ins define none). The hook's `NotifyRequest`s go through `notify_workflow`. Failures are logged on the run (pending runs get a log file too) and never change the run. Every minute, `pending` runs older than `workflows.remind_after_mins` whose `reminded_at` is older than that too get the hook again with `reason = "reminder"`, and `reminded_at` is set.

- [ ] Failing tests: `trigger_hook_wins_over_init`, `init_hook_is_the_fallback`, `no_hook_no_notification`, `hook_failure_does_not_touch_the_run`, `reminder_once_per_interval`, `init_lua_edit_is_picked_up`.
- [ ] Implement; test; clippy; commit `feat: workflow notify hooks and reminders`.

### Task 8.2: Notification actions

**Files:** `crates/vett-core/src/notify.rs` (`Notification.actions: Vec<NotifyAction { key, label }>` replacing the single open action, `action_url` kept for `open`), `ports.rs` (`Notifier` unchanged; new `ActionSink` trait: `fn clicked(&self, tag: &str, action: &str)`), `crates/adapters/vett-system/src/notify.rs` (one `--action=KEY=LABEL` per action, `--wait`, the printed key reported to the sink; `open` handled as today), `state.rs` (the sink sends `(run, action)` to a task that calls `start_pending`/`dismiss`).

Action strings from scripts: `start` ("Start"), `start:<input>=<value>` (label "Start (<value>)"), `dismiss`, `open:<https url>`. Anything else is dropped with a run-log warning. Run actions are only honoured for a run that is still `pending`; an untrusted run's `start` sends a notification saying to trust it first instead.

- [ ] Failing tests: adapter test with a fake `notify-send` that prints a chosen key (`clicked_action_reaches_the_sink`, `several_actions_in_argv`), daemon `start_action_starts_the_pending_run`, `start_with_input_overrides`, `action_on_finished_run_is_ignored`.
- [ ] Implement; test; clippy; commit `feat: notification actions for pending workflow runs`.

---

## Phase 9 — TUI

One PR.

### Task 9.1: Workflows tab

**Files:** `crates/vett-tui/src/views/workflows.rs` (new), `views/mod.rs`, `app.rs` (`ViewId::Workflows` after `Worktrees`, before `Settings`; `ViewId::ALL` grows and the number keys shift: update the help text and `input_tests.rs`), `msg.rs` (`Resource::{Workflows, WorkflowRuns}`, `Loaded::…`), `runtime.rs` (fetches and effects), `refresh.rs` (runs every 5 s while open, catalog every 30 s; any `workflow.*` event refreshes runs), `effect.rs`, `testutil.rs`.

Layout: a runs table (Pending, Waiting, Running, Recent; AGE, WORKFLOW, PROJECT, SUBJECT, STATE/REASON, COST) over a detail pane (inputs, question, steps, log tail); `c` switches to the catalog (NAME, LAYER, TRIGGERS, TRUSTED, ENABLED, MISSING).

Keys (check each against `app.rs` and the other views first): `space` select; `s` start (a form for inputs without a value, the effort picker for `effort`; several selected: bulk, behind `confirm.bulk`); `d` dismiss; `x` cancel; `a` answer (options picker or text; a host confirmation shows exactly what will be pushed or opened, like the PR form); `enter` full log; `c` catalog, where `T` trusts (modal with layer, path, hash, lines), `e` enables or disables (scope picker) and `r` runs.

- [ ] Failing TUI tests (`testutil` buffer and input patterns): `pending_runs_render_with_reasons`, `start_asks_for_missing_inputs`, `bulk_start_confirms`, `answer_shows_the_confirmation`, `trust_modal_shows_hash`, `catalog_marks_missing_apis`.
- [ ] Implement; `justrust test -p vett-tui`; clippy; commit `feat(tui): Workflows tab`.

### Task 9.2: Dashboard and status line

**Files:** `views/dashboard.rs`, `ui.rs`.

The dashboard summary gains `workflows: N pending, N waiting, N running` (from `/v1/status`), and a waiting run shows `?` in the status line with a hint to the Workflows tab.

- [ ] Failing test `dashboard_counts_workflows`; implement; test; clippy; commit `feat(tui): workflow counts on the dashboard`.

---

## Phase 10 — Built-in workflows and docs

One PR. Built-ins are Lua files in `crates/adapters/vett-script-lua/builtin/`, listed in `BUILTINS`, and tested in that crate against `RecordingHost` (each scripted host answer stands for a subsystem) plus one daemon test per built-in with fakes.

### Task 10.1: `implement-issue`

Trigger `{ on = "issue.assigned", mode = "ask" }`. Inputs: `issue` (required), `effort` (default `medium`). Steps: `issue` (`vett.gh.issue`); `task` (`vett.task.create{ name = "<n>-<title>" }`); `implement` (`vett.agent`; the issue body goes under an "untrusted issue text" heading; asks for tests and a commit); `build` when `build.command` is set (on failure, one `fix` agent step with the log tail and one rebuild); `self-review` (`vett.agent{ kind = "review" }` on `git diff <base>...HEAD`; blocking findings get one more `implement` pass); `pr` (`vett.pr.create{ draft = true }`, which asks). Returns `{ task, pr }`.

- [ ] Failing tests: `implement_issue_happy_path` (call order and step names), `skips_build_without_command`, `build_failure_gets_one_fix`, `declined_pr_leaves_the_task`.
- [ ] Implement; test; clippy; commit `feat(workflows): implement-issue built-in`.

### Task 10.2: `fix-ci`

Trigger `{ on = "pr.checks_failed", mode = "ask" }` (the poller only reports my pull requests). Inputs: `pr` (required), `effort` (default `medium`). Steps: `pr` (`vett.gh.pr`), `logs` (`vett.gh.failed_checks`), `task` (`vett.task.create{ name = "fix-ci-<n>", branch = pr.head_ref }`; a live task on that branch is reused via `vett.task.get`), `fix` (`vett.agent` with the failing logs as untrusted context), `build` (when `build.command` is set), `push` (`vett.git.push`, which asks). The subject is `repo#n@head_sha`, so a new failing head after the push is a new run.

- [ ] Failing tests: `fix_ci_happy_path`, `reuses_the_live_task`, `declined_push_ends_without_push`.
- [ ] Implement; test; clippy; commit `feat(workflows): fix-ci built-in`.

### Task 10.3: `review-pr` (opt-in)

`enabled = false` in the file. Trigger `{ on = "review.requested", mode = "ask" }`; inputs `pr`, `effort` (default from `agent.review.effort` via `vett.setting`); run: `vett.review{ pr = …, effort = … }` and return its result. `vett workflow enable review-pr` turns on pending runs for new requests; `vett workflow mode review-pr auto` starts them.

- [ ] Failing tests: `review_pr_is_disabled_by_default`, `enabled_review_pr_creates_pending_runs`, `auto_review_pr_queues_a_review`.
- [ ] Implement; test; clippy; commit `feat(workflows): opt-in review-pr built-in`.

### Task 10.4: End-to-end and docs

**Files:** `crates/vett-cli/tests/e2e.rs`, `README.md`, `docs/superpowers/specs/2026-11-26-trd-architecture-design.md`.

- E2E (fake `gh` and `claude`, real daemon on a temp socket, temp `VETT_HOME`): a user workflow with an `auto` trigger on `task.created` that builds and notifies (a fake `notify-send` records argv); a project workflow refused until `vett workflow trust --yes`; `implement-issue` from an `issue.assigned` poll through `vett workflow start` and `vett workflow answer RUN yes`, with the fake `gh pr create` called once.
- README: a "Workflows" section (layers and paths, trust, a minimal example, the `vett` API, triggers and modes, commands, TUI keys, settings, limits).
- Architecture spec: mark §11.1 implemented as changed by the delta spec; update the M3 row of §22 and the event kinds of §6.5.

- [ ] Write the e2e tests first; make them pass; `justrust test --workspace`; clippy; commit `test(e2e): workflows`, then `docs: workflows`.

---

## Verification at the end of M3

- [ ] `justrust test --workspace` and `justrust clippy --workspace --all-targets -- -D warnings` pass; `cargo fmt --all --check` is clean; `cargo deny check` passes (mlua and lua-src are MIT).
- [ ] The musl release build in `bins.yml` still produces a statically linked `vett` (Lua is compiled in by `lua-src`).
- [ ] Manual check on a real repository: write `~/.config/vett/workflows/hello.lua` with a manual run that logs and waits for an answer; `vett workflow run hello --wait`, answer it from the TUI; enable `review-pr` and see a pending run appear on the next review request.
