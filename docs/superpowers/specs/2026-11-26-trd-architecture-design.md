# vett — vett-rs architecture design

- **Status:** design complete, approved by delegation ("you recommend") on 2026-11-26
- **Scope:** whole-system architecture + milestone breakdown. Milestone 1 is specified in enough detail to plan; later milestones get their own spec/plan when reached, constrained by this document.

## 1. Purpose

`vett` is a developer tool for orchestrating agentic development and agentic review on GitHub repositories. It must be:

- **Easy for a human** — a CLI with sensible defaults and a ratatui TUI.
- **Reliable for an AI** — every command has `--json` output, stable exit codes, and never prompts when stdin is not a TTY, so an agent can use `vett` to orchestrate other agents (or itself).
- **Trustworthy** — nothing is posted to GitHub without explicit confirmation, every agent action is logged, and repo-provided scripts need a one-time trust approval.

### Non-goals (for now)

- Windows support.
- Sandboxing agents (a no-op `Sandbox` port is reserved).
- Shared/synced ticket state between machines. All `vett` state is local; the only shared medium is ordinary GitHub data (issues, PRs, assignees, reviews) written on explicit user action.
- Forges other than GitHub.
- Agent-suggested assignment (the admin picks the dev).

## 2. Decision summary

| Area | Decision |
|---|---|
| Binary | single `vett` binary (workspace crate `vett-cli`, `[[bin]] name = "vett"`) |
| Platforms | Linux + macOS, x86_64 + aarch64 |
| Install | `dist` (cargo-dist) shell installer from GitHub Releases; `vett self update/uninstall` |
| Architecture | hexagonal: `vett-core` (domain, services, ports) + adapter crates; daemon is the only composition root |
| CLI / TUI | clap (derive) / ratatui + crossterm |
| Daemon | `vett daemon`; owns all state; auto-started by clients; optional systemd/launchd unit |
| Daemon API | HTTP+JSON over a Unix socket (axum), SSE event stream, versioned `/v1`, OpenAPI via utoipa |
| Store | SQLite (rusqlite, bundled) with embedded migrations |
| Agents | `AgentBackend` port; first adapter Claude Code headless (`claude -p --output-format stream-json`) |
| Agent ↔ daemon | MCP server (`vett mcp`, stdio bridge to daemon) **and** equivalent CLI commands |
| Forge | GitHub only, via `gh` CLI (`--json`) |
| Isolation | one git worktree per task; no sandbox |
| Remote builds | built-in SSH runner (rsync up, run, stream, rsync artifacts back) |
| Notifications | shell hooks (event JSON on stdin) + desktop (notify-rust) + webhooks (ntfy, Slack, generic HTTP) |
| Workflows | Lua via mlua; built-ins embedded in `vett`, plus user, project and local layers; triggers on daemon events, schedules or manual; per-trigger `notify` hook, empty by default |
| Env/config | mise for tools, env, tasks; vett renders per-worktree config templates |
| GitHub Projects | read-only context |
| Reviews | drafted locally; posted to GitHub only on confirm |

## 3. Architecture

### 3.1 Hexagon

```
              driving adapters                                driven adapters
 ┌──────────┐                                                ┌─────────────────────┐
 │ vett CLI  │──┐                                          ┌──│ vett-agent-claude    │ AgentBackend
 ├──────────┤  │   HTTP/JSON    ┌───────────────────────┐ │  │ vett-forge-gh        │ Forge
 │ vett TUI  │──┼── Unix sock ──▶│ vett-daemon            │ │  │ vett-vcs-git         │ Vcs
 ├──────────┤  │   + SSE        │  axum routes          │ │  │ vett-build           │ BuildRunner
 │ vett mcp  │──┤                │  scheduler / bus      │─┼─▶│ vett-notify          │ Notifier
 ├──────────┤  │                │  ┌─────────────────┐  │ │  │ vett-store-sqlite    │ Store
 │ (GUI)    │──┘                │  │ vett-core        │  │ │  │ vett-script-lua      │ ScriptEngine
 └──────────┘                   │  │ domain+services │  │ │  │ vett-env-mise        │ EnvManager
                                │  │ + port traits   │  │ │  │ (noop)              │ Sandbox
                                │  └─────────────────┘  │ │  │ system              │ Clock, IdGen, SystemLoad
                                └───────────────────────┘ └──└─────────────────────┘
```

### 3.2 Workspace layout

```
Cargo.toml                 (workspace, shared lints, profiles)
crates/
  vett-core/                domain types, application services, port traits, domain events
  vett-api/                 HTTP DTOs, route constants, error envelope, OpenAPI doc
  vett-client/              typed async client over Unix socket; daemon autostart
  vett-daemon/              axum server, composition root, scheduler, event bus, pollers
  vett-cli/                 `vett` binary: clap commands, output rendering, TUI, `vett mcp` bridge
  vett-testkit/             in-memory fakes for every port + fixtures helpers
  vett-proc/                shared infra: run external tools with timeout → PortError (not an adapter)
  vett-paths/               shared infra: config/data/runtime locations, VETT_HOME (not an adapter)
  adapters/
    vett-agent-claude/
    vett-forge-gh/
    vett-vcs-git/
    vett-build/
    vett-notify/
    vett-store-sqlite/
    vett-script-lua/
    vett-env-mise/
    vett-system/            Clock, IdGen, SystemLoad (sysinfo), process helpers
```

### 3.3 Dependency rules (enforced by crate boundaries)

1. `vett-core` depends only on pure crates: `serde`, `serde_json`, `thiserror`, `uuid`, `jiff`, `futures`, `async-trait` (later `globset`). No tokio, no filesystem, no process spawning. Ports are `async-trait` traits so they can be used as `Arc<dyn Port>`.
2. Adapter crates depend on `vett-core`, the shared infra crates `vett-proc`/`vett-paths`, and external crates — never on each other or on the daemon.
3. `vett-daemon` is the **only** composition root: it constructs adapters and injects them into core services.
4. `vett-cli` talks to the daemon only through `vett-client` + `vett-api`. The `daemon` subcommand links `vett-daemon` and calls its `run()`; nothing else in the CLI touches core services directly.
5. A future GUI depends only on `vett-client` + `vett-api` (or speaks HTTP directly, using the OpenAPI document).
6. Workspace lints: `unsafe_code = "forbid"` everywhere (peer credentials come from tokio's safe `UnixStream::peer_cred`), `clippy::pedantic` warn. `missing_docs` is deferred to M9.

## 4. Domain model (`vett-core`)

All IDs are UUIDv7 newtypes (`TicketId`, `TaskId`, `SessionId`, …) — sortable by creation time.

| Entity | Key fields | Notes |
|---|---|---|
| `Project` | id, name, root path, GitHub `owner/repo`, default branch, settings | A registered local repo. Auto-registered the first time `vett` is used inside a git repo with a GitHub remote. |
| `Collaborator` | login, display name, notes/areas, active | Local roster managed by the admin. |
| `Ticket` | id, project, GitHub issue number (optional), title, status, review rules, project-board fields snapshot | Local object, usually linked to a GitHub issue. |
| `Task` | id, ticket, name, owner (`Human(login)` \| `Agent`), kind (`Dev` \| `Review` \| `Triage` \| `Custom`), priority (`Urgent` \| `High` \| `Normal` (default) \| `Low`), branch, worktree, owned paths (globs), status | One worktree + branch per task. |
| `Worktree` | id, project, path, branch, base, env allocation (port block, db suffix) | Created/removed by `Vcs`. |
| `AgentSession` | id, task, backend, backend session id, effort, state, started/ended, usage (tokens, cost), last activity | One run of an agent. |
| `ProgressReport` | session, phase, step, percent (optional), message, at | Reported via MCP/CLI or derived from the agent stream. |
| `Message` | id, from (`Session` \| `Human` \| `System`), scope (`Task` \| `Ticket` \| `Project`), body, refs, at | Inter-agent communication. |
| `Note` | id, scope, title, body (markdown), author, updated | Shared, durable context. |
| `ReviewDraft` | id, PR ref, head SHA, verdict, summary, comments[{path, line, side, body, severity, included}] | Editable before posting. |
| `ReviewRules` | agent review per task (bool, effort), required human reviewers, path rules [{glob, reviewers, effort}] | Per ticket. |
| `Handoff` | id, task, to, file path, created | The handoff markdown file is the payload. |
| `Recipe` | name, worktree, commands[], params | Worktree-local mise task unless promoted. |
| `WorkflowRun` | id, workflow name + layer + content hash, inputs, trigger (event seq or `manual`), subject key, state (`Pending` \| `Running` \| `Waiting` \| `Succeeded` \| `Failed` \| `Cancelled` \| `Dismissed`), step log | Lua workflow execution. `Pending` = fired by an `ask` trigger, awaiting the user. |
| `BuildJob` | id, project, worktree, command, target (`Local` \| `Remote(host)`), priority, state, exit code, log ref | Goes through the build queue. |
| `TriageResult` | issue ref, verdict (`Relevant` \| `Fixed` \| `Duplicate(n)` \| `Stale` \| `NeedsInfo`), evidence, accepted | From admin triage. |
| `Event` | seq, at, kind, scope, payload | Append-only; drives SSE, notifications, and the TUI. |

### 4.0a Priorities

`TaskPriority` (`urgent`, `high`, `normal`, `low`) orders tasks and the review queue.

- **Tasks:** stored in `tasks.priority` (migration 8, default `normal`); `PUT /v1/tasks/{key}/priority {priority}` changes it and emits `task.updated` with `{priority: {from, to}}`. `vett task new --priority P`, `vett task priority <task> <P>`; `vett task list` has a PRIORITY column and sorts most urgent first, then most recently updated (`--sort created` keeps the old oldest-first order); `--json` carries `priority`. The TUI Tasks view has a marker column (`!!` urgent red, `!` high yellow, blank normal, `↓` low dim), sorts the same way, `+`/`-` raise and lower the highlighted task, `/` matches the priority name, and the new task form (also from a milestone issue) has a priority field (default normal).
- **Reviews:** each run has a queue priority (`reviews.priority`, same migration). Named pull requests (`vett review start N`, the TUI's start) queue at `high`, `--pending` at `normal`; `--priority P` (`priority` in `POST /v1/reviews/start`) overrides it. When agent slots are full the pump starts the most urgent queued run first, then the oldest (`review::next_queued`, pure). A deduplicated start returns the existing run with its own priority. The TUI runs pane shows the priority only when it is not `normal`.

### 4.1 State machines

- **Task:** `Planned → Claimed → InProgress → InReview → Done`, with `Blocked` and `Abandoned` reachable from any non-terminal state.
- **AgentSession:** `Queued → Starting → Running ⇄ WaitingInput → Completed | Failed | Cancelled`. `Stuck` is a derived flag: no event for `agents.stuck_after` (default 10 min) while `Running`.
- **BuildJob:** `Queued → Running → Succeeded | Failed | Cancelled`.
- **Review requests** are `Pending` runs of the `review-pr` workflow keyed by (PR, head SHA) (§11.1); a new head SHA is a new subject and so a new run.

Transitions are methods on the entities and return `Result<_, DomainError::InvalidTransition>`. Every successful transition emits an `Event`.

## 5. Ports

Each port is a trait in `vett-core::ports`, has a fake in `vett-testkit`, and has a shared contract-test suite (`vett-testkit::contract::<port>`) that both the fake and the real adapter must pass.

| Port | Responsibilities |
|---|---|
| `AgentBackend` | `capabilities()`, `start(SessionSpec) -> AgentHandle` (event stream: text, tool use, usage, result), `send(handle, input)` (follow-up turn), `cancel(handle)`. `SessionSpec` carries cwd, prompt, system addendum, effort, MCP endpoint, permission policy, env. |
| `Forge` | list/search issues and PRs with filters, get issue/PR, PR diff and files, set assignees, labels, comments, close, set draft/ready, post review (verdict + inline comments), list repo collaborators, list GitHub Project board items. |
| `Vcs` | discover repo (root, remote, default branch), create/remove/list worktrees, create branches, diff/changed files since base, trial merge into a scratch worktree, fetch PR head. |
| `BuildRunner` | `run(BuildSpec) -> BuildHandle` (output stream + exit), `fetch_artifacts(handle, paths)`. Implementations: local and SSH. |
| `Notifier` | `notify(Notification { title, body, urgency, action_url?, tag, open_with })`, never blocking (§14). |
| `CostStore` | `insert_cost(CostEntry)` / `list_costs(since, project?)`: one row per metered agent call (`cost_entries`, §14a). |
| `StateStore` | `get_state(key)` / `put_state(key, value?)`: small JSON values the daemon keeps across restarts (the seen review requests, the cost cap warnings). |
| `Store` | repositories per aggregate plus `append_event` / `events_since(seq, filter)`; single-writer transactions. |
| `ScriptEngine` | load and validate a workflow, `run(WorkflowRun, HostApi) -> outcome`; `HostApi` is the core-side facade that Lua calls into. |
| `EnvManager` | ensure tools (`mise install`), resolve env (`mise env --json`), write worktree-local env and tasks, run task, render config templates. |
| `Sandbox` | `wrap(Command) -> Command`; noop in v1. |
| `Clock`, `IdGen`, `SystemLoad` | time; UUIDv7; load average, CPU count, available memory. |
| `SleepInhibitor` | `acquire(reason) -> InhibitGuard`; releasing or dropping the guard lets the machine sleep again (§6.4a). |

Every adapter maps its failures into `PortError { kind, message, hint }`, where `kind` is one of `NotFound`, `Missing` (required tool not installed), `Unavailable` (host unreachable or timed out), `Auth`, `Conflict`, `Invalid`, `RateLimited`, `Internal`. `hint` is user-facing (e.g. "run `gh auth login`").

## 6. Daemon

### 6.1 Lifecycle and files

- **Paths** (via the `directories` crate):
  - config: `~/.config/vett/config.toml`
  - data: `~/.local/share/trd/` (`trd.db`, `worktrees/<project>/<task-slug>/`, `tickets/<project>/<n>/handoffs/`, `logs/`)
  - runtime: `$XDG_RUNTIME_DIR/trd/` on Linux, `$TMPDIR/vett-<uid>/` on macOS (`trd.sock`, `trd.pid`)
- **Single instance:** an exclusive `flock` on `trd.pid`.
- **Autostart:** if `vett-client` fails to connect, it spawns `vett daemon --detach` (setsid, stdio sent to `logs/daemon.log`) and polls `/v1/health` for up to 5 s. `VETT_NO_AUTOSTART=1` disables this, for CI or debugging.
- **Service mode:** `vett daemon install|uninstall` writes a systemd user unit (Linux) or a launchd agent plist (macOS).
- **Shutdown:** on SIGTERM, stop accepting work, let running builds finish up to a grace period (30 s), mark running agent sessions `Cancelled` with reason `daemon-shutdown` (they are resumable through the backend's session id), and flush the store.
- **Version handshake:** the client sends `X-Trd-Version`. If the daemon is older than the client, the client asks it to restart (`POST /v1/daemon/restart`) once no work is running, or warns otherwise.

### 6.2 Transport and security

- axum over `tokio::net::UnixListener`. Socket directory `0700`, socket `0600`.
- Peer-credential check on accept (`SO_PEERCRED` on Linux, `getpeereid` on macOS): reject other UIDs.
- An optional TCP listener (`daemon.tcp = "127.0.0.1:7878"`) requires a bearer token from `~/.config/vett/token`. It is off by default and exists for a future GUI.

### 6.3 API shape (`/v1`)

Resource-oriented JSON. Errors use the envelope `{ "error": { "code": "not_found", "message": "...", "hint": "..." } }`.

```
GET  /health                       GET  /version
GET  /status                       (aggregate: agents, tasks, builds, queues, stuck)
GET  /events?scope=&kinds=         (SSE; Last-Event-ID resumes from the event log)
GET  /projects  POST /projects     GET /projects/{id}
GET  /forge/prs?filter...          GET /forge/issues?filter...    (cached pass-through to Forge)
POST /forge/prs/{ref}/draft        POST /forge/prs/{ref}/ready
GET  /worktrees                    POST /worktrees   DELETE /worktrees/{id}
GET  /tickets  POST /tickets       GET/PATCH /tickets/{id}
POST /tickets/{id}/plan            POST /tickets/{id}/tasks
POST /tasks/{id}/claim             POST /tasks/{id}/handoff     POST /handoffs/import
POST /tasks/{id}/sessions          (start agent)  GET /sessions  GET /sessions/{id}
POST /sessions/{id}/input          POST /sessions/{id}/cancel
POST /sessions/{id}/progress       (agent-reported)
GET/POST /messages?scope=          GET/POST /notes?scope=
POST /reviews/start  (one PR + effort; pending requests are `GET /workflow-runs?state=pending&workflow=review-pr`)
GET/PATCH /reviews/drafts/{id}     POST /reviews/drafts/{id}/post
GET  /admin/issues?assigned=       POST /admin/triage  POST /admin/triage/{id}/accept
POST /admin/assign                 GET/POST/DELETE /collaborators
GET  /builds  POST /builds         POST /builds/{id}/cancel   GET /builds/{id}/log (SSE)
GET  /workflows  POST /workflows/{name}/runs   GET /workflow-runs/{id}
GET  /workflow-runs?state=pending   POST /workflow-runs/start (one run or bulk filter + inputs)   POST /workflow-runs/{id}/dismiss
POST /workflows/{name}/eject
POST /recipes/record/start  POST /recipes/record/stop  POST /recipes/{name}/promote
POST /setup/...                    POST /daemon/restart
```

The OpenAPI document is served at `/v1/openapi.json` and `vett api schema` prints it.

### 6.4 Scheduler and resource governance

- **Agent slots:** `agents.max_dev`, `agents.max_review`, `agents.max_total` (global), with optional per-project overrides. Starts beyond a limit join a FIFO queue whose position is visible in `/status`.
  - *As built (#41):* `agents.max_review` (config) caps reviews; the setting `agent.max_concurrent` lowers it globally or limits one project; `[agents.limits]` caps a provider or model across projects. Among equally urgent queued reviews the project running the fewest starts first, and `vett status` lists each queued review with the limit holding it.
- **Build lock:** one machine-wide build queue covering all projects.
  - `builds.max_concurrent` (default `max(1, cpus/8)`).
  - A load guard admits a queued build only when the 1-minute load average is below `builds.max_load_factor × cpus` (default 0.8) and available memory is at least `builds.min_free_mem` (default 2 GiB).
  - Priority classes: `interactive` (a human waiting) > `workflow` > `background` (conflict checks). FIFO within a class.
  - Remote builds bypass the local queue and use a per-host limit `remote.<name>.max_concurrent`.
- **Agent builds go through the queue.** In v1 no PATH shims are installed, so `cargo`/`justrust`/`npm run build`… run directly when an agent calls them itself. Instead, the system addendum instructs agents to run builds and tests with `vett build run -- <cmd>` or the MCP tool `run_build`, which queue through the lock. Transparent PATH shims for configured build commands are a later option.

### 6.4a Keeping the machine awake (`power.keep_awake`)

- **Modes:** `off`, `while_busy` (default), `always`; a global setting in the Toggles section.
- **Busy work:** running and queued reviews, running and queued builds, and agent helper calls in flight (base advice, pull request and issue drafts, counted with a `BusyToken` held for the length of the route). The daemon samples the counts once a second and hands them to `KeepAwakeService::tick`.
- **State machine** (`vett-core::power::KeepAwake`, pure, fake clock in tests): `while_busy` takes one inhibitor when the busy count rises above 0 and releases it after the count has stayed at 0 for 10 s (`RELEASE_DEBOUNCE`); `always` holds it while the daemon runs; `off` releases at once. A failed acquire is reported once per mode and not retried until the mode changes. Shutdown keeps it until builds and reviews have stopped, then releases.
- **Adapter** (`vett-system::inhibit`): on Linux, `systemd-inhibit --what=sleep:idle --who=vett --why=<reason> --mode=block cat` in its own process group; logind holds the inhibitor while it runs. Release closes its stdin and signals the group. `cat` on a pipe instead of `sleep infinity` means a daemon that dies without releasing still drops the inhibitor (the pipe closes). Without `systemd-inhibit`, or off Linux, a no-op inhibitor warns once. Direct logind D-Bus (`zbus`) was not used: it is a large new dependency tree for the same logind inhibitor.
- **Desktops:** anything that honours logind idle inhibitors stays awake. Hyprland's `hypridle` does unless `ignore_dbus_inhibit = true` (default false). There is no Wayland idle-inhibit protocol code.
- **Visibility:** `GET /v1/status` has `keep_awake: {mode, active, reason}`; a `power.keep_awake` event is emitted when it is taken or released or the mode changes. The TUI status line shows `☕` while active, the dashboard summary shows the reason, `vett status` prints an `awake` line.

### 6.5 Event bus

Core services emit `Event`s, which are persisted first (giving each a `seq`) and then broadcast on a tokio `broadcast` channel. Three consumers:

1. **SSE:** filtered by scope and kinds.
2. **Notification router:** matches events against `[[notify.rules]]` and delivers them.
3. **Internal reactors:** stuck detection, conflict checks, and the **trigger dispatcher** (§11.1), which matches events against enabled workflow triggers.

The event kinds are dotted names: `session.started|progress|waiting_input|stuck|completed|failed`, `task.claimed|scope_violation|handoff_created`, `build.queued|started|succeeded|failed`, `review.drafted|posted`, `conflict.detected|cleared`, `workflow.pending|started|step|completed|failed|dismissed`, `github.pr.review_requested|opened|checks_failed|changes_requested|merged`, `github.issue.assigned|opened`, `worktree.created|removed`, `git.checkout|push` (from installed git hooks), `schedule.tick`, `triage.completed`, `daemon.started`.

### 6.6 Pollers

These run in the daemon. Each interval is configurable, and each poller backs off on `RateLimited`.

- **Review requests (implemented):** every `notifications.poll_secs` (default 5 min) while review request notifications are on → `review.requested` once per PR, remembered across restarts (§14).
- **My PRs:** every 5 min, `gh search prs --author=@me --state=open` with checks and review decision → `github.pr.checks_failed`, `github.pr.changes_requested`, `github.pr.merged` (edge-triggered: emitted on transition only).
- **Issues:** every 10 min per project, assigned-to-me and newly opened → `github.issue.assigned`, `github.issue.opened`. Only polled for projects where an enabled trigger subscribes to them.
- **GitHub Project boards:** every 10 min, for configured boards.
- **Conflict checks:** every 15 min per ticket with 2+ active task branches, and on every task push.
- **Stuck detection:** every 1 min.

## 7. Agents

### 7.1 Claude Code adapter

Started as:

```
claude -p <prompt> --output-format stream-json --verbose \
  --session-id <uuid> --effort <level> --permission-mode <mode> \
  --mcp-config <generated.json> --append-system-prompt-file <addendum.md>
```

- The process runs with `cwd` set to the task worktree and with the env from `EnvManager`.
- `generated.json` points to `vett mcp --session <SessionId>`.
- **Follow-up turns** (`send`) use `claude -p <input> --resume <uuid> …`.
- **Stream mapping:** stream-json events map to `AgentEvent`s (assistant text, tool_use, tool_result, usage, result with cost). The adapter derives `progress` from tool activity when the agent hasn't reported progress explicitly.
- **Permission mode:**
  - Defaults to `acceptEdits`, with `agents.claude.allowed_tools` passed through.
  - `bypassPermissions` is allowed only when set explicitly per project. Because agents are not sandboxed, `vett setup` warns when it is set.
- **The system addendum** contains the ticket and task context, the owned paths, how to report progress, how to run builds through `vett`, how to message other agents, and how to ask the human for input.

### 7.2 MCP bridge (`vett mcp --session <id>`)

A stdio MCP server, written with the `rmcp` crate, that forwards each tool call to the daemon API with the session identity attached. Tools:

| Tool | Purpose |
|---|---|
| `report_progress(phase, step, percent?, message)` | Structured progress. |
| `ask_human(question, options?)` | Puts the session into `WaitingInput` and fires a notification. The answer arrives as the next turn. |
| `send_message(scope, body, to?)` | Inter-agent and cross-ticket messaging. |
| `read_inbox()` | Unread messages for this session's task, ticket and project scopes. |
| `post_note(scope, title, body)`, `list_notes(scope)`, `get_note(id)` | Durable shared context. |
| `get_ticket_context()` | The ticket, its tasks, owners, review rules, GitHub Project board fields, recent messages, and the issue body and comments. |
| `run_build(cmd, remote?)` | Queued build through the build lock; returns the exit code and the tail of the log. |
| `submit_review(verdict, summary, comments[])` | Used only by review sessions; creates the `ReviewDraft`. |
| `submit_triage(verdict, evidence)` | Used only by triage sessions. |

Every tool result ends with `"(N unread messages)"` when N > 0, so agents notice messages without polling.

The CLI equivalents (`vett progress`, `vett ask`, `vett msg send|inbox`, `vett note …`, `vett build run`) read `VETT_SESSION_ID` from the environment. That variable is set for every agent process, which keeps non-MCP backends first-class.

### 7.3 Owned paths

After each agent turn, the daemon diffs the worktree against the task's base. A changed file outside the task's owned-path globs emits `task.scope_violation`, a warning that is shown in the TUI and can trigger notifications. This only warns; it never blocks.

## 8. Tickets, tasks, collaboration

- `vett ticket new [--issue N] [--review-rules FILE]` creates a ticket. Interactively it asks for the review rules. Non-interactively it uses `--review-rules`, or the `review.default_rules` in the project config, or fails with exit code 2 if neither is given.
- `vett ticket plan <ticket>` runs a planning agent that proposes tasks (name, description, owned paths). The user edits the proposal (TUI, or `$EDITOR` with TOML) and accepts it.
- `vett claim <ticket>/<task> [--as <login> | --agent]` is local only.
- **Branch naming:** `trd/<issue>-<slug>/<task>`. Each task branches off the ticket's base (the default branch unless overridden).
- **Handoff:** `vett handoff <ticket>/<task> [--to <login>]` writes `tickets/<project>/<n>/handoffs/<task>-<timestamp>.md`.
  - YAML front matter: ticket, task, branch, head commit, base, owned paths, from, to, created.
  - Body sections: Summary, Decisions, Open questions, Failing tests, Next steps, Transcript excerpt (the last N relevant agent turns).
  - The summary is written by a short agent session over the transcript and diff.
  - Emits `task.handoff_created` with the file path. Notification rules route it.
  - `vett handoff import <file>` recreates the task locally: it fetches the branch, creates a worktree, and seeds the first agent turn with the handoff.
- **Conflict detection:** for a ticket with 2+ active task branches, the daemon trial-merges them in a scratch worktree (`git merge --no-commit`).
  - Textual conflicts emit `conflict.detected` with the file list.
  - A clean merge, with `conflicts.build_check = true`, queues a `background` build of the merged tree, and a failure emits `conflict.detected` with `kind = build`.
- **Review rules enforcement:** `vett` tracks gate status per task and per ticket (agent review done? required humans approved? from GitHub reviews). `vett pr ready` and the TUI ready action refuse when a gate is unmet, unless `--force`. GitHub itself is not modified to enforce this.

## 9. Reviews

- **Manual:** `vett review start <pr> [--effort low|medium|high|xhigh]`.
  1. Creates a review worktree at the PR head.
  2. Starts a `Review` session with the configured review prompt. Repos can override it in `.vett/prompts/review.md`.
  3. The agent ends by calling `submit_review`, which creates a `ReviewDraft`.
- **Auto-review** is the built-in `review-pr` workflow (§11.1) with its default trigger `{ on = "github.pr.review_requested", mode = "ask" }`:
  - Each request becomes a `Pending` workflow run, keyed by (PR, head SHA). Starting it asks for the effort (`low|medium|high|xhigh`), or takes it from `--effort`.
  - Runs still `Pending` after `workflows.remind_after` (default 4h) call the trigger's `notify` hook again with `reason = "reminder"`.
  - **Bulk start:** `vett workflow start --pending [--workflow review-pr] [--older-than 4h] --input effort=medium`, or multi-select in the TUI. Bulk starts respect `agents.max_review`; any surplus is queued.
- **Posting:**
  - Drafts are viewed and edited in the TUI (toggle comments, edit text, change the verdict) or via `vett review show|edit <draft>`.
  - On confirm (`vett review post <draft>`, which prompts on a TTY and needs `--yes` otherwise), the draft is posted as one GitHub review with inline comments via `gh api repos/{o}/{r}/pulls/{n}/reviews`.
  - If the PR head moved since the draft, posting is refused unless `--allow-stale`.
- **Draft/ready:** `vett pr draft|ready <pr>` and TUI actions use `gh pr ready [--undo]`.

### 9.1 Authored pull requests and issues

Authoring is deliberately a two-step operation: a **draft** is read-only and returns editable
GitHub Markdown; **create** is the explicit remote side effect. This is shared infrastructure
for task completion, review findings, and later workflows.

- `POST /v1/tasks/{key}/pr/draft` checks that the task is live and has commits ahead of its
  base, then returns a title/body. The configured `agent.pr_issue` profile writes only fields
  the caller did not supply. Its input is the diff/stat, bounded commits, an issue inferred from
  a leading task number when available, one PR template, and `context.pr_create` guidance.
- `POST /v1/tasks/{key}/pr` rechecks the branch, refuses an already-open head, pushes without
  force, opens the PR, records its number on the task, and emits `pr.created`. Milestone/label
  failures after creation are response warnings, not a failed creation.
- `POST /v1/issues/draft` turns either a rough description or one numbered review finding into
  editable text, using issue templates and `context.issue_create` guidance. `POST /v1/issues`
  validates existing milestones, labels, and configured-board Status before it creates an issue
  and emits `issue.created`; a subsequent board-add failure is reported in the successful result.
- Clients: `vett pr create <task> [--draft] [--base] [--title] [--body-file] [--yes]` and
  `vett issue create [--project] [--title] [--body-file] [--milestone] [--label]... [--status]
  [--from-review <run> --comment <n>] [-p "<rough description>"] [--yes]`, both with
  `--agent/--model/--effort` and `--json`. On a terminal the draft opens in the editor (first
  line: the title) and vett asks before creating (and before copying a linked issue's milestone
  and labels); elsewhere `--yes` is required. In the TUI, `p` in Tasks opens the PR form; `I` in
  Milestones (prefilled with the milestone) and PRs, and `i` on a review draft comment (as
  saved), open the issue form. The forms edit the title inline and the body in `$EDITOR`, pick
  only existing milestones, labels and board Statuses, confirm with everything shown, and after
  an issue offer `l` to launch a task for it (the milestone issue launch flow).
  `open_in_browser.on_create_pr|on_create_issue` (resolved by the daemon into the result) opens
  the new item.
- The push happens at create time, after the user confirmed, not before drafting: a draft
  changes nothing, local or remote.
- Agent input from repositories is untrusted. The one-shot writer runs without tools, MCP,
  slash commands, or a checkout, and returns schema-validated JSON. The full contract and
  completion plan are in `2026-11-28-vett-authoring-design.md` and its paired plan.

## 10. Admin panel, collaborators, GitHub Project boards

- **Collaborator roster:**
  - `vett setup` seeds it from `gh api repos/{o}/{r}/collaborators` for registered projects. The admin keeps or removes entries, and can add display names and notes.
  - It is stored locally and editable via `vett admin collaborators add|rm|list` and the TUI.
- **Admin views (TUI panel + `vett admin list [--unassigned|--assigned] [--label] [--milestone] [--project]`):**
  - Issues across registered projects, joined with GitHub Project board fields (status, priority, iteration, custom fields).
  - Checkbox multi-select.
- **Triage:**
  - `vett admin triage <issues…> [--effort]` starts one `Triage` session per issue, subject to the agent limits.
  - Each session ends with `submit_triage`. Results are listed with their evidence.
  - Accepting a result offers the matching GitHub action (label, comment, close as duplicate or completed). Each action needs confirmation, and `--yes` is required when not on a TTY.
- **Assign:** `vett admin assign <issues…> --to <login>`. The login must be in the roster. Assigning calls `gh issue edit --add-assignee`.
- **GitHub Project boards:**
  - Configured in `github.projects = ["owner/N", …]` and read via `gh project item-list N --owner owner --format json`.
  - Fields are cached in the store and refreshed by the poller.
  - Board data feeds admin filters and the ticket context given to agents. It is read-only.

## 11. Workflows (Lua) and recipes

### 11.1 Workflows

`vett` ships common workflows, and developers add their own. What starts a workflow is configurable per workflow, per user and per project.

**Layers.** A workflow is identified by its name. When names collide, the later layer wins:

1. **Built-in:** embedded in the `vett` binary and implicitly trusted. `vett workflow eject <name> [--to user|project|local]` copies one out for editing.
2. **User:** `~/.config/vett/workflows/<name>.lua`, for every project of this user.
3. **Project:** `.vett/workflows/<name>.lua`, committed and shared with the team.
4. **Local:** `.vett/workflows.local/<name>.lua`, untracked, for this checkout only. `vett` adds it to `.git/info/exclude`.

`vett workflow list` shows each workflow's effective layer, the layers it shadows, its triggers and whether it is trusted.

**File shape.** Each file returns a table:

```lua
return {
  name = "review-pr",
  description = "Review a PR with an agent and draft the review locally",
  inputs = { pr = { type = "pr", required = true }, effort = { type = "effort", default = "medium" } },
  triggers = {
    {
      on = "github.pr.review_requested",        -- any daemon event kind (§6.5), "schedule" or "manual"
      where = { repo = "acme/*", draft = false }, -- optional: field match, globs allowed
      when = function(ev) return not ev.pr.title:match("^WIP") end, -- optional predicate
      mode = "ask",                             -- "auto" | "ask"
      inputs = function(ev) return { pr = ev.pr.number } end,     -- map event to inputs
      subject = function(ev) return ev.pr.repo .. "#" .. ev.pr.number .. "@" .. ev.pr.head_sha end,
      notify = function(ev, run) end,           -- optional; empty by default
    },
  },
  run = function(ctx) ... end,
}
```

**Triggers.**

- **Sources:** every trigger subscribes to an event kind on the daemon bus. GitHub changes reach the bus through the pollers (§6.6); worktree, task, session and build events come from the core; `git.checkout`/`git.push` come from git hooks that `vett hooks install` adds per project; `on = "schedule"` takes `cron = "<expr>"` (local time) and fires `schedule.tick`. `manual` is implicit: every workflow can be started with `vett workflow run`, from the TUI, or through MCP, whatever its triggers say.
- **Matching:** `where` compares event fields for equality, with `*` globs for strings and lists matching if any element matches. `when` runs in the restricted Lua state with a 100 ms budget, may only read the event, and its errors disable that trigger until the file changes (reported as `workflow.failed` with the trigger index).
- **Modes:**
  - `auto` starts the run immediately.
  - `ask` creates a `Pending` run and waits for the user: `vett workflow start <run> [--input k=v]`, bulk start (§9), a TUI action, or a desktop notification action. `vett workflow dismiss <run>` drops it.
- **Notify hook:** `notify(ev, run)` is called when the trigger fires (`run.reason = "fired"`) and on reminders for pending runs (`run.reason = "reminder"`). It is empty by default — nothing is sent unless the author or the user writes one. Inside it, `trd.notify{ title=, body=, level=, channels=?, actions=? }` delivers through the channels of §14; `actions` are run-scoped (`start`, `start:<input>=<value>`, `dismiss`). The hook gets the same restricted state and 1 s budget as `when`; its failures are logged and never block the run.
  - A user-wide fallback lives in `~/.config/vett/init.lua` as `notify = function(workflow, ev, run) ... end`, also empty by default. It is used for triggers that don't define their own hook, which is how users get notifications from built-in workflows without ejecting them.
- **Overrides without editing the file** (user config, then project `.vett/config.toml`, then local `.vett/config.local.toml`; later wins):

```toml
[workflows.review-pr]
enabled = true                       # false disables all of its triggers (manual still works)
mode = "auto"                        # override the mode of every trigger
[[workflows.review-pr.triggers]]     # replaces the file's triggers entirely when present
on = "github.pr.review_requested"
where = { repo = "acme/backend" }
mode = "ask"
```

  Config-declared triggers have no `when`, `inputs`, `subject` or `notify` functions; they use the file's first trigger's functions for the same `on`, or the defaults (inputs from matching field names, subject = event subject, no notify hook beyond `init.lua`).
- **Safety:**
  - **Dedup:** at most one non-terminal run per (workflow, subject). The default subject is the event's subject (PR + head SHA, issue, worktree, task); a re-fire for a subject that already has a `Pending` or `Running` run is dropped.
  - **Limits:** per workflow `max_concurrent` (default 2) and `cooldown` (default 0) in its config table; runs beyond the limit wait in `Pending` with reason `queued`.
  - **Trust:** triggers never start an untrusted workflow (§ trust below). Instead the run is created `Pending` with reason `untrusted`, and `vett workflow start` on it requires `vett trust` first.
  - **Loop guard:** events emitted by a workflow run carry its run id; a trigger does not fire on events caused by a run of the same workflow.

**Runtime:** each run gets its own `mlua` `Lua` state (Lua 5.4, vendored) in a dedicated blocking task. The Lua standard library is restricted: no `io`, `os.execute`, `loadfile`, `dofile` or `package` paths. All effects go through the `vett` module, which calls the core's `HostApi`. Async host calls block the Lua thread on a oneshot channel.

**API (v1):**

```lua
trd.step(name, fn)                 -- memoized: on resume, completed steps return their stored result
trd.agent{ task=, prompt=, effort=, kind="dev"|"review" } -> { session, result, usage }
trd.review{ pr=, effort= }          -> draft
trd.build{ cmd=, remote=?, priority=? } -> { ok, code, log_tail }
trd.run{ cmd=, cwd=? }              -- plain command in the task worktree (not build-locked)
trd.mise.task(name)                 -- run a mise task
trd.recipe(name)                    -- run a recipe
trd.gh.*                            -- read-only helpers + explicitly-confirmed writes
trd.notify{ title=, body=, level=, channels=?, actions=? }
trd.wait_for_human{ question=, options= } -> answer
trd.workflow.run(name, inputs)      -- start another workflow as a child run
trd.msg.send{ scope=, body= } / trd.note.post{...}
trd.ticket / trd.task / trd.worktree / trd.event  -- context accessors (`trd.event` is the triggering event or nil)
trd.log(...)
```

- **Resume:** step results are persisted. After a daemon restart, `Running` workflow runs are re-executed from the start, and completed `trd.step`s return their stored results instead of running again. Workflow authors keep side effects inside steps.
- **Trust:** the first time a project's, user's or local workflow is run, and whenever its content hash changes, `vett` requires approval (`vett trust <project> [--workflow <name>]` or a TUI prompt). Built-ins are trusted. Approvals are stored locally per (layer, path, hash). Without a TTY, an untrusted workflow fails with exit code 4 and a hint.
- **API growth:** each `trd.*` function lands in the milestone that builds its subsystem (§22). Calling one that does not exist yet fails the run with a clear "requires vett ≥ x" error, and `vett workflow list` flags workflows that use missing functions.

**Built-in workflows** (each ships in the milestone that provides its API):

| Workflow | Does | Default trigger | Milestone |
|---|---|---|---|
| `setup-worktree` | mise install, env and config templates, port allocation, local recipes | `worktree.created`, `auto` | M3 (env parts M7) |
| `implement-issue` | worktree → dev agent → queued build + tests → self-review agent → draft PR | `github.issue.assigned`, `ask` | M3 |
| `fix-ci` | fetch failing check logs → dev agent in the PR's worktree → build → push after `wait_for_human` | `github.pr.checks_failed` (mine), `ask` | M3 |
| `review-pr` | review agent at chosen effort → local `ReviewDraft` → post on confirm | `github.pr.review_requested`, `ask` | M5 |
| `address-review` | dev agent applies requested changes → build → push after confirm → draft replies | `github.pr.changes_requested` (mine), `ask` | M5 |
| `triage` | relevance and label suggestions for new issues (admin) | `schedule` weekdays 09:00, `ask` | M6 |
| `handoff` | writes the handoff `.md` (§8) | manual only | M6 |

None of the built-ins defines a `notify` hook.

### 11.2 Record mode and recipes

- **Recording:** `vett record start [--name N]` starts the user's shell (bash, zsh or fish) in a pty inside the current worktree, with an injected rc file that logs each command, its cwd and its exit code to a session file. The fish hooks are `fish_preexec` and `fish_postexec`; bash uses `PROMPT_COMMAND` + DEBUG trap; zsh uses `preexec` and `precmd`. Exiting the shell or running `vett record stop` ends the recording.
- **Saving:** on stop, `vett` lists the commands. The user removes any they don't want (all are kept when not on a TTY). Literals matching the worktree path, the allocated ports, the ticket number or the db suffix are replaced with `{{…}}` params.
- **Storage:** the recipe is saved as a mise task in **that worktree's untracked `mise.local.toml`** (`[tasks."vett:<name>"]`), and is listed in the store. It applies to that checkout only.
- **Promotion:** `vett recipe promote <name>` writes `.vett/workflows/recipes/<name>.lua` (a workflow calling the same commands through `trd.run`, with the params as inputs). The user commits it, and from then on it is available in every worktree.

## 12. mise integration

- **Worktree creation:** `EnvManager` runs `mise trust` and `mise install` in the new worktree, then writes the worktree's `mise.local.toml` `[env]` with `vett` allocations:
  - `VETT_PORT_BASE`: a block of 10 ports from `env.port_range` (default 20000–29999), allocated in the store
  - `VETT_DB_SUFFIX`
  - `VETT_TICKET`, `VETT_TASK`, `VETT_WORKTREE`
- **Config templates:** files in `.vett/templates/**/*.tmpl` are rendered with minijinja to the same path without `.tmpl`. Template variables are the `mise env --json` output plus the `vett` allocations. Rendered files must be untracked: `vett` adds them to the worktree's `.git/info/exclude` and refuses to overwrite a tracked file. This handles any config format, not only `.env`.
- `mise.local.toml` is added to `info/exclude` if the repo's `.gitignore` doesn't already cover it.
- **Agents:** agent processes run with `mise env` applied, so tools and versions match the project.

## 13. Remote builds

**Implemented** as designed in `2026-11-28-vett-remote-builds-design.md`, which supersedes the sketch below where they differ (`--remote NAME | --local`, `vett build fetch BUILD --destination DIR PATH...`, `[remote.NAME] kind = "ssh"`).

- **Config:**

```toml
[remote.buildbox]
host = "user@buildbox"
root = "~/vett-builds"
max_concurrent = 4
use_mise = true
excludes = ["target/", "node_modules/", ".venv/"]
```

- **Flow:**
  1. An SSH ControlMaster connection is opened (`-o ControlMaster=auto -o ControlPersist=10m`, socket in the runtime dir).
  2. `rsync -az --delete --exclude-from=…` copies the worktree to `<root>/<project>/<worktree-id>/`.
  3. `ssh host 'cd … && [mise exec --] <cmd>'` runs the command, streaming stdout and stderr back into the build log.
  4. Artifacts are copied back only on request (`vett build fetch <id> <paths…>` or `trd.build{…, fetch={…}}`).
- **Per-command choice:** `--remote <name>` or `--local`. Per-project defaults are set in `.vett/config.toml` `[builds] default_remote`.
- **Failure handling:** an unreachable host is a `PortError::Unavailable`. The build fails with a hint, or falls back to local when `remote.<name>.fallback_local = true`.

## 14. Notifications

**Implemented (desktop only).** The daemon turns events into desktop notifications when `notifications.enabled` (default off) and the event's own toggle are on, each resolved for the event's project (project → global → default), so a project can mute its own:

| Event | Toggle (default on unless noted) | Title / body |
|---|---|---|
| `review.drafted` | `notifications.review_drafted` | `vett: review drafted — owner/repo#N` / verdict and included comment count; the action opens the PR |
| `review.failed` | `notifications.review_failed` | the PR / the first line of the reason |
| `review.requested` | `notifications.review_requested` | the PR / its title and author |
| `build.failed` (`build.succeeded` too with `notifications.build_success`, default off) | `notifications.build_finished` | the command / exit status or reason |
| `pr.created`, `issue.created` | `notifications.created` | the item / its title |
| `cost.cap` | `notifications.cost_cap` | 80% of `cost.daily_cap_usd`, or reached (§14a) |

- **Pure model** (`vett-core::notify`): the text of each event, the toggles, and the `Throttle`: up to 3 notifications within 10 s go out at once; later ones are held and go out as one summary when the window ends (`vett: 5 reviews drafted`, or `vett: 5 notifications` with counts per kind; a single held one goes out as itself). Time comes from the `Clock`, so tests use a fake clock. Only `http(s)` URLs become actions.
- **Service** (`NotifyService`): a daemon task subscribes to the event bus and calls `on_event`, sleeping until held notifications are due to `flush` them.
- **Review request poller:** a second daemon task calls `NotifyService::poll_requests` at start and then every `notifications.poll_secs` (default 300, min 60). It lists the review requests of every project and keeps the set of `owner/repo#N` it has seen in the `StateStore` (`daemon_state`, migration 9), so a restart never re-announces. The first poll after enabling (no set stored) only seeds it; later polls emit `review.requested` for each new key, which notifies like any event. Requests of a repository that failed to list stay remembered. While notifications or `notifications.review_requested` are off globally the set is forgotten, so enabling again seeds again.
- **Adapter** (`vett-system::notify`): `notify-send --app-name=vett --urgency=U --expire-time=MS [--category=vett.<tag>] [--action=open=Open --wait] -- TITLE BODY` as an argument vector, spawned and waited on by a thread of its own (the caller never blocks) and killed after 300 s. When it prints `open` (the action was clicked) the URL is opened with `apps.browser` (split like a shell would, URL last), else `xdg-open`. Without `notify-send` a no-op notifier warns once; there is no D-Bus dependency.
- **Surfaces:** the TUI Settings tab has a Notifications section with these keys; `vett notify test` (`POST /v1/notify/test`, `{sent, enabled}`) sends one test notification through the daemon whatever the settings say.
- **Tests** never show a real notification: the daemon and CLI tests use a `FakeNotifier`, the e2e tests a fake `notify-send` on `PATH` that records its argv, and the adapter tests fake `notify-send` and browser scripts.

**Later (design, not implemented):**

```toml
[notify.channels.desktop]   kind = "desktop"
[notify.channels.phone]     kind = "ntfy"; url = "https://ntfy.sh"; topic_env = "VETT_NTFY_TOPIC"
[notify.channels.team]      kind = "slack"; webhook_env = "VETT_SLACK_WEBHOOK"
[notify.channels.kde]       kind = "shell"; command = "kdeconnect-cli -d $DEVICE --ping-msg \"$(jq -r .title)\""
[notify.channels.hook]      kind = "http"; url = "..."; body_template = "..."; headers = {...}

[[notify.rules]]
events = ["session.stuck", "session.waiting_input", "conflict.detected"]
channels = ["desktop", "phone"]
projects = ["*"]
min_level = "info"
```

- **Shell channel:** the event JSON goes on stdin. `VETT_EVENT_KIND`, `VETT_EVENT_TITLE` and `VETT_EVENT_SCOPE` are set in the environment. The command has a 10 s timeout.
- **Secrets:** read only from environment variables (`*_env` keys) or from `~/.config/vett/secrets.toml`, which must have mode `0600`. `vett` refuses to start if that file is broader than `0600`.
- **Delivery:** failures are retried 3 times with backoff and logged. A delivery failure never fails the originating operation.
- **Desktop actions:** desktop notifications show action buttons on Linux/freedesktop, e.g. "Start review (medium)". Each action calls back into the daemon API. On macOS the notification only informs.

## 14a. Agent cost

**Implemented.** Every agent call vett runs in the background is metered and capped.

- **Recording.** The Claude adapter reads `total_cost_usd`, `usage` (`input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`) and `modelUsage` from claude's JSON result (`parse_usage`; the model is the `modelUsage` entry with the largest `costUSD`). It reads them from error results too; a result without `total_cost_usd` and `usage` records nothing. `BaseAdvisor` and `DraftWriter` return `Metered<T> { value, usage }`; a review's agent leaves its usage in the run's `UsageSlot`. `CostService` writes one `cost_entries` row per call (migration 10): `ts, project_id?, action (review|planning|pr_issue|launch|helper), reference, model, token counts, cost_micros`. Amounts are integer micro-dollars, so sums are exact. A review run also keeps its own `cost_micros` (`cost_usd` in `ReviewDto`), shown by `vett review show` and in the TUI runs pane. References: the review run id, `pr:<task slug>`, `issue:<owner/repo>` or the review finding, `base:<project>` or `base:<owner/repo#N>`.
- **Not tracked:** interactive sessions launched in a terminal (`vett task launch`, the TUI launch form) report no cost to vett. `vett cost` and the dashboard say so. Calls that fail before claude prints a result (a timeout, a crash) record nothing; neither do failed base or draft calls, whose error carries no usage.
- **Totals:** `vett cost [--since today|24h|7d|30d|DATE] [--project P] [--by project|action|day|model] [--json]` (`GET /v1/costs?since=&project=&by=`, `CostReportDto { since, by, rows, total, cap, note }`) prints a table (calls, cost, token counts), the total, today's spending against the cap, and the untracked note. `--since` defaults to `today`; a date starts at its local midnight. The TUI dashboard has an "Agent cost" panel (`GET /v1/costs/summary`): today and the last 7 days, by action, a 7-day sparkline, the cap level, and the untracked note.
- **Daily cap:** `cost.daily_cap_usd` (a money setting; empty means no cap) resolves project → global. A project's own cap compares with that project's spending today; a global cap compares with everyone's. A day is the local day of the daemon's time zone, starting at midnight. When a recorded call takes the spending to 80% or to 100% of the cap, a `cost.cap` event is emitted, once per local day per level and scope (remembered in the `StateStore` under `cost.cap_notified.<scope>.<level>`); it notifies under `notifications.cost_cap`. Once the cap is reached, new background agent calls are refused with `refused` (exit 4): `daily cost cap $X reached (spent $Y); raise cost.daily_cap_usd or wait until midnight`. This covers review starts (named or `--pending`), queued reviews (the pump skips them, so they wait until midnight or a raised cap), base advice (`--base auto`), and PR and issue drafts. Calls already running finish. `--force-over-cap` (`vett review start`, `vett task new --base auto`, `vett pr create`, `vett issue create`; `force_over_cap` in the API) lets one start through, and a forced review run stays forced while it is queued. In the TUI a refused review start asks for confirmation and resends forced.

## 15. CLI surface

Global flags: `--json`, `--project <name|path>`, `--current`, `-q/--quiet`, `-v`, `--yes`, `--no-color`.

```
trd setup                         first-run wizard (also non-interactive: --config FILE)
trd status [--watch]              agents, tasks, builds, queues, stuck flags
trd tui                           (also: bare `vett` on a TTY opens the TUI)
trd list prs|issues|worktrees|my-prs|my-issues|tickets|my-tickets [--closed|--current] [--limit]
trd ticket new|show|plan|close
trd task new|show|start|stop|input
trd claim <ticket>/<task>
trd handoff <ticket>/<task> [--to] | handoff import <file>
trd watch <ticket>                stream a ticket's events
trd agent list|show|logs|cancel
trd msg send|inbox   vett note post|list|show   vett progress   vett ask
trd review start|list|show|edit|post|dismiss
trd cost [--since] [--project] [--by project|action|day|model]
trd notify test
trd pr create <task>              push (never forced) and open the task's PR; agent-drafted
trd issue create                  agent-drafted from -p TEXT or --from-review RUN --comment N
trd pr draft|ready <pr>
trd admin list|triage|accept|assign|collaborators
trd build run|list|log|cancel|fetch
trd workflow list|show|run|start|dismiss|pending|eject   vett trust <project> [--workflow]   vett hooks install|uninstall
trd record start|stop   vett recipe list|run|promote
trd env show|render              mise + template status for a worktree
trd project add|list|remove
trd daemon [--detach] | daemon install|uninstall|restart|logs
trd mcp --session <id>            (internal; used by agents)
trd self update|uninstall|version
trd api schema
```

### 15.1 `vett list`

- **Scope:** all registered projects by default. `--current` restricts the list to the project containing the current directory, and fails with exit code 3 when not inside one.
- **State:** open by default; `--closed` lists closed and merged items instead.
- **Filters:** `my-prs` = `author:@me`, `my-issues` = `assignee:@me`.
- **Worktrees:** `worktrees` lists `vett`-managed worktrees plus any other `git worktree list` entries of registered projects, the latter flagged `external`.
- **Tickets:** `tickets` and `my-tickets` come from the local store. `my-tickets` means tickets with a task claimed by the configured user login.

### 15.1a `vett task launch`

`vett task launch <task> [-p TEXT | --prompt-file F] [--file PATH]... [--mode M] [--effort E] [--yes] [--i-understand-bypass]` (and `vett task new <name> --launch` with the same flags) opens an interactive `claude` session for the task in a **new terminal window**, detached from trd, with the task's worktree as its working directory. It runs `claude [--permission-mode M | --dangerously-skip-permissions] [--effort E] [--add-dir D]... -- PROMPT` (never `-p`); `--mode default` passes no permission flag. Without a prompt on a terminal, `$EDITOR` opens for one.

- **Files:** each `--file` becomes an `@path` reference appended to the prompt (the Claude Code syntax); a file outside the worktree is referenced by its absolute path and its directory is added with `--add-dir`. `@path` references already in the prompt are checked: a missing one is a warning, and it is passed on as written.
- **Terminal:** `command` under `[terminal]` in the config file (a terminal name or path), else `$TERMINAL`, else the first found of kitty, alacritty, foot, wezterm, ghostty, konsole, gnome-terminal, xterm. Each has its own argv template for the working directory, window title (`vett: <task>`) and command; xterm runs a 0700 launcher script from the data directory that deletes itself. An unknown terminal fails with exit code 5 and a hint naming the config key. Arguments are always passed as separate argv entries, never through a shell string.
- **Confirmation:** on a terminal the CLI asks before launching (`--yes` skips it); `bypassPermissions` additionally needs `yes` typed, which `--yes` does not waive. Without a terminal, `--yes` is required and `bypassPermissions` also needs `--i-understand-bypass`.
- **Recording:** the client tells the daemon (`POST /v1/tasks/{key}/launched` with mode, effort and terminal, never the prompt), which emits `task.launched`. `--json` prints one document with the terminal argv and the claude command; `task new --launch --json` prints the created task with that document under `launch`.
- **TUI:** in Tasks, `l` opens the launch form (a multi-line prompt where `@` autocompletes the worktree's files from `git ls-files`, `ctrl-f` to pick several files, mode and effort pickers; a red second confirmation for bypass) and `n` creates a task, optionally opening the form for it.
- **From a milestone:** the Milestones view lists the milestone's issues only (the issues endpoint's `pull_request` entries are dropped, so the API, client and `--json` agree; `kind` stays, always `issue`; the open/closed counts of the milestone list still come from GitHub and include PRs) and each issue with the pull requests that close it as indented `↳ #N title (state, author)` rows (one `gh api graphql` query per milestone over `closedByPullRequestsReferences`, best effort: the items load without them if it fails). `l` on an issue opens the new task form prefilled with `<number>-<title slug>` in the repo's project (`POST /v1/tasks` accepts `owner/name`) and, once created, the launch form with the prompt `Work on <repo>#<n>: <title>`, the URL and the issue body (cut to 2000 characters); every launch confirmation still applies. If a live task of that repo is named `<number>-…`, it offers to launch that task instead (`n`: create a new one). On a `↳` row `l` says it is a linked PR, and in the milestone list it hints to open a milestone first.
- **Auto base:** `vett task new <name> --base auto [--issue owner/repo#N | N]` asks the agent which branch to start from before anything is created (`POST /v1/tasks/suggest-base` with `{project, issue?}` returns `{base, reason, default_branch}`; `dependency_missing` without claude). The daemon gathers the context itself: the issue (title, body, URL), its milestone, the base refs of its linked PRs, the base refs (with counts) of the milestone's other open PRs, the default branch and up to 200 `origin` branches, newest first (`git for-each-ref`). The `BaseAdvisor` port runs `claude -p` with no tools (`--tools ""`), low effort, no settings, MCP servers or slash commands, the context on stdin marked untrusted, a `{base, reason}` JSON schema and a 120 s timeout (process group killed). The pick must be a listed branch or the default branch, else the default branch is used and the reason says so; the reason is one line, hidden characters stripped, at most 200 characters. A base that exists only as `origin/<base>` starts from that remote branch. The CLI prints `suggested base: X (reason)` and asks `use it? [Y/n/edit]` on a terminal; `--yes` accepts it; with neither it refuses (exit 4); `--json` adds `suggested_base` to its one document (also with `--launch`). In the TUI's new task form `space` on the base cycles default branch / auto / a typed branch; auto shows a spinner, then the pick (editable) with its reason, and creating waits for it. From a milestone issue (`l`) the form starts in auto with the issue as context; the choice is remembered per project for the session.
- **Board Status:** milestone items, their `↳` linked PRs, the PRs view and the review-requests pane show a `status` column with the item's GitHub Projects (v2) Status (e.g. Backlog, In Progress, In Review) in the board option's colour, `-` when on no board; the milestone items keep GitHub's open/closed (merged for `↳` PRs) as a one-character marker (`●`/`◆`/`✕`), and `/` matches the Status. The daemon fetches it with one aliased `gh api graphql` query per repository and list (`issueOrPullRequest` × `projectItems(first: 10)` × `fieldValueByName(name: "Status")`, 100 items a query; for a milestone, the items and their linked PRs together), never one per row, and carries it as `board_status { project, name, color }` on the PR, issue, milestone item, linked PR and review request DTOs (`vett list prs|issues` print it as STATUS). An item on several projects shows the board configured with `[projects."owner/name"] board = <number or title>`, else the first project with a Status. A failed fetch (e.g. a token without the `read:project` scope) is best effort: items show their GitHub state and the list carries one warning with `board = true`, which the TUI says once in the status line.

### 15.2 Output and exit codes

- Human output is tables or trees via `comfy-table`, with colour on a TTY.
- `--json` prints a single JSON document on stdout. Every command's JSON shape is a `vett-api` type and appears in the OpenAPI schema.
- With `--json`, errors are printed as the API error envelope on stdout, and the exit code still reflects the failure.

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | unexpected/internal error |
| 2 | usage error / missing required non-interactive input |
| 3 | not found (incl. not inside a project for `--current`) |
| 4 | refused: conflict, unmet gate, untrusted workflow, stale draft, confirmation required, daily cost cap reached (`refused`, §14a; `--force-over-cap` overrides) |
| 5 | dependency missing or unauthenticated (`gh`, `claude`, `mise`, `git`, `ssh`) |
| 6 | daemon unavailable |
| 7 | remote/forge unavailable or rate-limited |
| 10 | workflow / agent / build finished unsuccessfully (for `--wait` commands) |

Commands that start long work return immediately with an id, or block with `--wait` and then exit with the outcome.

## 16. TUI (ratatui + crossterm)

- **Data:** one SSE subscription to the daemon plus REST fetches. The TUI holds no state of its own beyond view state.
- **Views** (switch with number keys or `:` command palette):
  1. **Dashboard:** running and queued agents with progress, stuck flags, build queue, recent events.
  2. **Tickets:** list, then a detail view showing tasks, owners, gates, conflicts and messages. Actions: claim, handoff, start agent, plan.
  3. **Reviews:** pending requests with age, multi-select, start with an effort picker, and bulk start. The draft editor toggles and edits comments, changes the verdict, and posts on confirm; `i` turns a comment into an issue.
  4. **PRs:** mine and review-requested. Toggle draft/ready, with a gate check.
  5. **Admin:** unassigned and assigned issues with GitHub Project board fields, filters, multi-select, triage, accept results, and assign (with a roster picker).
  6. **Builds:** queue, running builds, and live logs.
  7. **Agents:** session list with a live transcript, send input, cancel.
  8. **Messages & notes.**
- **Keys:** vim-style navigation, `space` toggles a checkbox, `enter` opens, `?` shows help. Every GitHub-mutating action shows a confirm dialog that lists exactly what will be posted.

## 17. Setup, install, distribution

- **Install:** `curl -fsSL <release-url>/vett-installer.sh | sh`. The installer is generated by `dist` and puts `vett` in `~/.local/bin`, or `$CARGO_HOME/bin` if present. `cargo install --git …` also works.
- **Releases:** `dist` builds `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `x86_64-apple-darwin` and `aarch64-apple-darwin`, with sha256 checksums and GitHub artifact attestations.
- **`vett self update`** uses `axoupdater`, which matches the `dist` receipts. **`vett self uninstall`** removes the binary, stops and uninstalls the daemon service, and asks before deleting data and config.
- **`vett setup` steps** (each skippable, each re-runnable alone via `vett setup <step>`):
  1. Dependency check: `git`, `gh` (plus `gh auth status`), `claude`, `mise`, `ssh`/`rsync` (only needed for remote builds).
  2. Identity: your GitHub login (from `gh api user`).
  3. Register the current repo as a project.
  4. Collaborator roster (admin).
  5. Notification channels and default rules.
  6. Agent limits and permission mode.
  7. Remote build hosts (optional).
  8. Auto-review on/off.
  9. GitHub Project boards to track.
  10. Install the daemon as a service (optional).
- **Configuration:** written to `~/.config/vett/config.toml`. Per-project overrides go in `<repo>/.vett/config.toml`, which is committed and shared and cannot contain secrets. `--config FILE` runs setup non-interactively.

## 18. Configuration precedence

From highest to lowest: CLI flags > environment variables (`VETT_*`) > `<repo>/.vett/config.toml` > `~/.config/vett/config.toml` > built-in defaults. Config is parsed with `serde` into typed structs, and unknown keys are an error naming the key and file. `vett config show [--effective]` prints the merged result.

```toml
[terminal]
command = "kitty"   # or a path: the global layer of the `apps.terminal` setting (§18.1)

[projects."acme/widget"]
board = 3           # or "Roadmap": the GitHub Projects board whose Status to show
```

### 18.1 Settings (`vett config`, the TUI Settings tab)

User-editable settings resolve **project → global → system default**, and every value reports where it came from (`source`: `system`, `global` or `project`; `from_config` when the global value comes from `config.toml`). They are edited with `vett config list|get|set|unset [--project P] [--json]` and in the TUI Settings tab (key 7). The model is pure and lives in `vett-core::settings` (`SETTINGS`: key, section, type, default, description); `SettingsService` validates and stores; the daemon serves `GET /v1/settings[?project=P]`, `PUT /v1/settings/{key}[?project=P]` (body `{"value": …}`; a string is converted to the setting's type, so `"12"`, `"true"`, `"a.md,b.md"` work) and `DELETE /v1/settings/{key}[?project=P]`.

**Where values live.** UI-editable settings are stored in SQLite (`settings(scope, key, value JSON)`, scope `global` or a project id; migration 5 also moved the remembered review guide into `context.review` and dropped `project_settings`). `config.toml` keeps everything that only the daemon reads (`[agents] max_review|claude|claude_user_settings`, `[agents.limits]` (most runs per provider or model, e.g. `claude = 2`), `[builds]`, `[tools]`, `[user]`, `[projects] board`) and supplies the global layer of one setting: `[terminal] command` is `apps.terminal` (shown as `config`; a stored global value wins). The daemon reads the config file at start; the CLI reads `[terminal]` fresh when it launches.

| Key | Type | Default |
|---|---|---|
| `context.{review,planning,pr_create,issue_create,launch,address_review}` | files | none |
| `agent.{review,planning,pr_issue,launch,helper}.agent` | `claude` | `claude` |
| `agent.{class}.model` | word | agent default |
| `agent.review.effort` / `agent.helper.effort` | low…max | `medium` / `low` |
| `agent.{planning,pr_issue,launch}.effort` | low…max or agent default | agent default |
| `agent.launch.permission_mode` | plan, default, acceptEdits, auto, dontAsk, bypassPermissions | `default` |
| `apps.editor` | command | `$VISUAL`, `$EDITOR`, `vi` |
| `apps.browser` | command | `xdg-open` (`open` on macOS) |
| `apps.terminal` | command | `$TERMINAL`, then the first known terminal found |
| `open_in_browser.{on_create_issue,on_create_pr,after_review_post}` | bool | off |
| `refresh.forge_secs` / `refresh.reviews_secs` | 5–3600 / 2–3600 | 30 / 10 |
| `confirm.bulk` | bool | on |
| `power.keep_awake` | enum | `while_busy` (`off`, `while_busy`, `always`; §6.4a) |
| `notifications.enabled` | bool | off |
| `notifications.{review_drafted,review_failed,review_requested,build_finished,created,cost_cap}` | bool | on |
| `notifications.build_success` | bool | off |
| `notifications.poll_secs` | 60–86400 | 300 |
| `cost.daily_cap_usd` | money (`5`, `$5`, `2.50`; empty or `none`: no cap), 0–1000000 | no cap |
| `review.allow_stale_post` | bool | off |
| `review.max_comments` | 1–200 | 30 |

**Rules.**
- Files are checked like review guides: at a project scope each must be a regular UTF-8 file inside the project's own clone (not vett's directories), within the size cap, stored relative to the root; at the global scope they must be relative paths without `..` and are checked per project when used. Invalid stored values are ignored (the next layer applies).
- Commands are split into words like a shell would (quotes, backslashes) and never run by one; the file or URL is appended as one more word. Environment-dependent defaults are `null` in the API with a `default_hint`; the client resolves them from its own environment.
- Agent profiles: a request's `agent`/`model`/`effort` override the project's profile, which overrides the global one. The review agent gets `--model`/`--effort`; the base advisor runs the `helper` profile (`low` effort by default); `vett task launch` and the TUI launch form use the `launch` profile and attach `context.launch` (removable per launch; `--no-context`). `vett task new --base auto` passes its `--agent/--model/--effort` to both the base pick and the launch.
- Review context: `context.review` is the review guide. One file is used as it is; several are joined (frontmatter stripped, each under a `### path` heading) and capped together at the guide size cap. It is still read from the clone at start, snapshotted per run and passed as a system-prompt file. With a guide, the review prompt drops vett's own reporting and formatting rules (severity list, plain-text summary, no praise) and defers to the guide for depth, finding labels, comment format and review body layout; vett keeps only the verdict mapping (the guide's COMMENT is approve), the skipped steps (fetching, commands, CI, triage, posting), the JSON schema and the anchoring rules. The schema's `severity` is vett's internal ranking and never appears on GitHub. The agent gets the diff as `diff.txt` with each hunk line prefixed by its old and new file line numbers, so it anchors comments without counting lines. Every run appends claude's stdout to the review log, posted or not. `vett review guide set|never|forget` and the first-use "always use this?" question write this setting.
- `review.max_comments` is enforced by the agent adapter: the most severe comments are kept inline, the rest are listed in the summary (like comments outside the diff). The verdict policy is fixed and not a setting.
- `review.allow_stale_post` lets a post go through on a moved head without `--allow-stale`. `confirm.bulk` off skips the TUI's bulk post confirmation; the bypassPermissions confirmation is never configurable. `open_in_browser.after_review_post` opens a posted review's PR (bulk: one question for all, on a terminal only).
- `context.pr_create` and `context.issue_create` are the PR/issue writer's guidance (a system-prompt file); `open_in_browser.on_create_pr` and `on_create_issue` open what was created (CLI and TUI).
- `notifications.*` are read by the daemon for every event (§14).
- `cost.daily_cap_usd` is checked before every background agent call (§14a).
- Other `context.*` actions are stored and editable only, for the features that will read them.

## 19. Error handling

- **Core:** each service returns `Result<T, CoreError>`, where `CoreError` = `Domain(DomainError)` | `Port(PortError)` | `NotFound` | `Refused { reason }`.
- **API:** `CoreError` maps to HTTP status codes (404, 409 for refused/conflict, 422 invalid, 424 dependency, 503 unavailable, 429 rate-limited) and to the error envelope. The `code` is stable snake_case.
- **Client and CLI:** the CLI maps the envelope `code` to the exit-code table in §15.2.
- **Tools:** every external tool call (`gh`, `git`, `claude`, `mise`, `ssh`, `rsync`) runs with a timeout, captured stderr and the tool's version in the log. A missing tool produces kind `Unavailable` with an install hint.
- **Agent crashes:** the session is marked `Failed` with its stderr tail. The task stays in its current state and isn't advanced automatically.

## 20. Testing strategy

- **`vett-core`:** unit tests against `vett-testkit` fakes. State machines are property-tested (`proptest`): random valid and invalid transition sequences.
- **Port contract suites:** `vett-testkit::contract::<port>` holds shared async test suites. Each fake and each real adapter runs them. Real-adapter runs that need external tools are gated behind `VETT_IT=1`.
- **External-tool adapters:**
  - `vett-forge-gh` parses recorded `gh --json` fixtures. A fake `gh` script on `PATH` replays the fixtures for process-level tests.
  - `vett-agent-claude` uses recorded stream-json fixtures plus a fake `claude` script.
  - `vett-vcs-git` runs real git in temp repos, since git is always available.
- **Daemon:** in-process API tests with axum's `tower::ServiceExt::oneshot` and fakes. One test boots the real Unix-socket server in a temp runtime dir.
- **CLI:** `insta` snapshot tests of `--json` and human output against a daemon built with fakes, plus `assert_cmd` tests for exit codes.
- **TUI:** `ratatui::backend::TestBackend` buffer snapshots per view.
- **End-to-end smoke test:** a temp git repo, fake `gh` and `claude` scripts on `PATH`, a real daemon on a temp socket, and `vett list`, `vett task start --wait` and `vett status --json` assertions.
- **CI:** fmt, clippy `-D warnings`, tests on Linux and macOS, `cargo-deny`, and actions pinned by SHA.

## 21. Security notes

- Agents run unsandboxed with the user's permissions. `vett` documents this, and setup warns when `bypassPermissions` is set.
- Workflows and templates from a repo are code: hash-pinned trust approval is required (§11.1).
- The daemon socket is restricted to the owning UID, and the TCP listener needs a token and is off by default.
- Nothing is written to GitHub without an explicit confirmation step (TTY prompt or `--yes`), apart from actions the user directly invokes (`vett pr ready`, `vett admin assign`).
- Secrets are never put in repo config, never logged, and redacted in event payloads.

## 22. Milestones

Each milestone gets its own implementation plan. Later milestones may refine details here, but they must keep §3 (architecture) and §15.2 (CLI contract).

| # | Milestone | Delivers |
|---|---|---|
| **M1** | **Foundation** | Workspace and lints; `vett-core` domain skeleton (Project, Event, errors, ports for Forge/Vcs/Store/Clock/IdGen); `vett-store-sqlite`; `vett-forge-gh` (PR/issue listing); `vett-vcs-git` (discover + list worktrees); `vett-daemon` (Unix socket, peer cred, health/version/status/projects/forge/worktrees/events SSE, autostart, single instance); `vett-client`; `vett` CLI with `--json` and exit codes: `daemon`, `status`, `project add/list`, `list prs/issues/worktrees/my-prs/my-issues [--closed/--current]`; `vett setup` (dependency + identity + project steps); `dist` release config; CI. |
| M2 | Agents & tasks | AgentBackend + Claude adapter; tasks/worktrees creation; scheduler slots; progress, stuck detection; MCP bridge + CLI equivalents; messages/notes; notifications (all three channel kinds + rules); local build queue + load guard. |
| M3 | Workflow engine & triggers | Lua engine (mlua, restricted stdlib), layers, trust, `HostApi` for M1–M2 subsystems (`step`, `agent`, `build`, `run`, `notify`, `wait_for_human`, `workflow.run`, `gh` reads, context accessors); trigger dispatcher, `where`/`when`, `auto`/`ask`, notify hook + `init.lua` fallback, config overrides, dedup/limits/loop guard; pollers for PR/issue events; schedule; `vett hooks install`; pending/start/dismiss/bulk; built-ins `setup-worktree` (minus env), `implement-issue`, `fix-ci`. |
| M4 | TUI | All views backed by M1–M3 APIs, including pending workflow runs; views for later milestones are added as those land. |
| M5 | Reviews | Review sessions, drafts, posting, PR draft/ready; `trd.review`; built-ins `review-pr` (auto-review via trigger) and `address-review`. |
| M6 | Tickets & admin | Tickets, planning, claims, handoff files/import, owned paths, conflict detection, review rules + gates, admin panel, triage, assign, collaborators, GitHub Project boards; `trd.ticket`/`trd.task`; built-ins `triage`, `handoff`. |
| M7 | Env & recipes | mise EnvManager, port allocation, templates (completing `setup-worktree`); `trd.mise`, `trd.recipe`; record mode, recipes, promote. |
| M8 | Remote builds | SSH runner, per-host limits, fetch artifacts, fallback; `trd.build{ remote= }`. |
| M9 | Distribution polish | `self update/uninstall`, daemon service install, installer verification, docs. |

## 23. Open items (non-blocking)

- The GitHub repository and owner that will host releases is not created yet. M1 configures `dist` with a placeholder, which must be set before the first release.
- The built-in workflow set (§11.1) is a starting point; the team's own common workflows may be added as built-ins, and the Lua API in §11.1 may grow to fit them.
- M1 carry-forward for M2: atomic event append+publish (clients drop out-of-order seq; the trigger dispatcher depends on ordering too), an unknown-`ErrorCode` fallback, and a CLI↔daemon version handshake.
- A GUI technology hasn't been chosen. The HTTP API and OpenAPI document are the integration point.
