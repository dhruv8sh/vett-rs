# trd — trusted-dev architecture design

- **Status:** design complete, approved by delegation ("you recommend") on 2026-11-26
- **Scope:** whole-system architecture + milestone breakdown. Milestone 1 is specified in enough detail to plan; later milestones get their own spec/plan when reached, constrained by this document.

## 1. Purpose

`trd` is a developer tool for orchestrating agentic development and agentic review on GitHub repositories. It must be:

- **Easy for a human** — a CLI with sensible defaults and a ratatui TUI.
- **Reliable for an AI** — every command has `--json` output, stable exit codes, and never prompts when stdin is not a TTY, so an agent can use `trd` to orchestrate other agents (or itself).
- **Trustworthy** — nothing is posted to GitHub without explicit confirmation, every agent action is logged, and repo-provided scripts need a one-time trust approval.

### Non-goals (for now)

- Windows support.
- Sandboxing agents (a no-op `Sandbox` port is reserved).
- Shared/synced ticket state between machines. All `trd` state is local; the only shared medium is ordinary GitHub data (issues, PRs, assignees, reviews) written on explicit user action.
- Forges other than GitHub.
- Agent-suggested assignment (the admin picks the dev).

## 2. Decision summary

| Area | Decision |
|---|---|
| Binary | single `trd` binary (workspace crate `trd-cli`, `[[bin]] name = "trd"`) |
| Platforms | Linux + macOS, x86_64 + aarch64 |
| Install | `dist` (cargo-dist) shell installer from GitHub Releases; `trd self update/uninstall` |
| Architecture | hexagonal: `trd-core` (domain, services, ports) + adapter crates; daemon is the only composition root |
| CLI / TUI | clap (derive) / ratatui + crossterm |
| Daemon | `trd daemon`; owns all state; auto-started by clients; optional systemd/launchd unit |
| Daemon API | HTTP+JSON over a Unix socket (axum), SSE event stream, versioned `/v1`, OpenAPI via utoipa |
| Store | SQLite (rusqlite, bundled) with embedded migrations |
| Agents | `AgentBackend` port; first adapter Claude Code headless (`claude -p --output-format stream-json`) |
| Agent ↔ daemon | MCP server (`trd mcp`, stdio bridge to daemon) **and** equivalent CLI commands |
| Forge | GitHub only, via `gh` CLI (`--json`) |
| Isolation | one git worktree per task; no sandbox |
| Remote builds | built-in SSH runner (rsync up, run, stream, rsync artifacts back) |
| Notifications | shell hooks (event JSON on stdin) + desktop (notify-rust) + webhooks (ntfy, Slack, generic HTTP) |
| Workflows | Lua via mlua, in `.trd/workflows/*.lua` |
| Env/config | mise for tools, env, tasks; trd renders per-worktree config templates |
| GitHub Projects | read-only context |
| Reviews | drafted locally; posted to GitHub only on confirm |

## 3. Architecture

### 3.1 Hexagon

```
              driving adapters                                driven adapters
 ┌──────────┐                                                ┌─────────────────────┐
 │ trd CLI  │──┐                                          ┌──│ trd-agent-claude    │ AgentBackend
 ├──────────┤  │   HTTP/JSON    ┌───────────────────────┐ │  │ trd-forge-gh        │ Forge
 │ trd TUI  │──┼── Unix sock ──▶│ trd-daemon            │ │  │ trd-vcs-git         │ Vcs
 ├──────────┤  │   + SSE        │  axum routes          │ │  │ trd-build           │ BuildRunner
 │ trd mcp  │──┤                │  scheduler / bus      │─┼─▶│ trd-notify          │ Notifier
 ├──────────┤  │                │  ┌─────────────────┐  │ │  │ trd-store-sqlite    │ Store
 │ (GUI)    │──┘                │  │ trd-core        │  │ │  │ trd-script-lua      │ ScriptEngine
 └──────────┘                   │  │ domain+services │  │ │  │ trd-env-mise        │ EnvManager
                                │  │ + port traits   │  │ │  │ (noop)              │ Sandbox
                                │  └─────────────────┘  │ │  │ system              │ Clock, IdGen, SystemLoad
                                └───────────────────────┘ └──└─────────────────────┘
```

### 3.2 Workspace layout

```
Cargo.toml                 (workspace, shared lints, profiles)
crates/
  trd-core/                domain types, application services, port traits, domain events
  trd-api/                 HTTP DTOs, route constants, error envelope, OpenAPI doc
  trd-client/              typed async client over Unix socket; daemon autostart
  trd-daemon/              axum server, composition root, scheduler, event bus, pollers
  trd-cli/                 `trd` binary: clap commands, output rendering, TUI, `trd mcp` bridge
  trd-testkit/             in-memory fakes for every port + fixtures helpers
  trd-proc/                shared infra: run external tools with timeout → PortError (not an adapter)
  trd-paths/               shared infra: config/data/runtime locations, TRD_HOME (not an adapter)
  adapters/
    trd-agent-claude/
    trd-forge-gh/
    trd-vcs-git/
    trd-build/
    trd-notify/
    trd-store-sqlite/
    trd-script-lua/
    trd-env-mise/
    trd-system/            Clock, IdGen, SystemLoad (sysinfo), process helpers
```

### 3.3 Dependency rules (enforced by crate boundaries)

1. `trd-core` depends only on pure crates: `serde`, `serde_json`, `thiserror`, `uuid`, `jiff`, `futures`, `async-trait` (later `globset`). No tokio, no filesystem, no process spawning. Ports are `async-trait` traits so they can be used as `Arc<dyn Port>`.
2. Adapter crates depend on `trd-core`, the shared infra crates `trd-proc`/`trd-paths`, and external crates — never on each other or on the daemon.
3. `trd-daemon` is the **only** composition root: it constructs adapters and injects them into core services.
4. `trd-cli` talks to the daemon only through `trd-client` + `trd-api`. The `daemon` subcommand links `trd-daemon` and calls its `run()`; nothing else in the CLI touches core services directly.
5. A future GUI depends only on `trd-client` + `trd-api` (or speaks HTTP directly, using the OpenAPI document).
6. Workspace lints: `unsafe_code = "forbid"` everywhere (peer credentials come from tokio's safe `UnixStream::peer_cred`), `clippy::pedantic` warn. `missing_docs` is deferred to M8.

## 4. Domain model (`trd-core`)

All IDs are UUIDv7 newtypes (`TicketId`, `TaskId`, `SessionId`, …) — sortable by creation time.

| Entity | Key fields | Notes |
|---|---|---|
| `Project` | id, name, root path, GitHub `owner/repo`, default branch, settings | A registered local repo. Auto-registered the first time `trd` is used inside a git repo with a GitHub remote. |
| `Collaborator` | login, display name, notes/areas, active | Local roster managed by the admin. |
| `Ticket` | id, project, GitHub issue number (optional), title, status, review rules, project-board fields snapshot | Local object, usually linked to a GitHub issue. |
| `Task` | id, ticket, name, owner (`Human(login)` \| `Agent`), kind (`Dev` \| `Review` \| `Triage` \| `Custom`), branch, worktree, owned paths (globs), status | One worktree + branch per task. |
| `Worktree` | id, project, path, branch, base, env allocation (port block, db suffix) | Created/removed by `Vcs`. |
| `AgentSession` | id, task, backend, backend session id, effort, state, started/ended, usage (tokens, cost), last activity | One run of an agent. |
| `ProgressReport` | session, phase, step, percent (optional), message, at | Reported via MCP/CLI or derived from the agent stream. |
| `Message` | id, from (`Session` \| `Human` \| `System`), scope (`Task` \| `Ticket` \| `Project`), body, refs, at | Inter-agent communication. |
| `Note` | id, scope, title, body (markdown), author, updated | Shared, durable context. |
| `ReviewRequest` | PR ref, head SHA, requested at, state (`Pending` \| `Started` \| `Drafted` \| `Posted` \| `Dismissed`) | From the auto-review poller. |
| `ReviewDraft` | id, PR ref, head SHA, verdict, summary, comments[{path, line, side, body, severity, included}] | Editable before posting. |
| `ReviewRules` | agent review per task (bool, effort), required human reviewers, path rules [{glob, reviewers, effort}] | Per ticket. |
| `Handoff` | id, task, to, file path, created | The handoff markdown file is the payload. |
| `Recipe` | name, worktree, commands[], params | Worktree-local mise task unless promoted. |
| `WorkflowRun` | id, workflow path + content hash, inputs, state, step log | Lua workflow execution. |
| `BuildJob` | id, project, worktree, command, target (`Local` \| `Remote(host)`), priority, state, exit code, log ref | Goes through the build queue. |
| `TriageResult` | issue ref, verdict (`Relevant` \| `Fixed` \| `Duplicate(n)` \| `Stale` \| `NeedsInfo`), evidence, accepted | From admin triage. |
| `Event` | seq, at, kind, scope, payload | Append-only; drives SSE, notifications, and the TUI. |

### 4.1 State machines

- **Task:** `Planned → Claimed → InProgress → InReview → Done`, with `Blocked` and `Abandoned` reachable from any non-terminal state.
- **AgentSession:** `Queued → Starting → Running ⇄ WaitingInput → Completed | Failed | Cancelled`. `Stuck` is a derived flag: no event for `agents.stuck_after` (default 10 min) while `Running`.
- **BuildJob:** `Queued → Running → Succeeded | Failed | Cancelled`.
- **ReviewRequest:** `Pending → Started → Drafted → Posted`, or `Dismissed`. A new head SHA on a `Posted` or `Dismissed` request creates a new `Pending` request.

Transitions are methods on the entities and return `Result<_, DomainError::InvalidTransition>`. Every successful transition emits an `Event`.

## 5. Ports

Each port is a trait in `trd-core::ports`, has a fake in `trd-testkit`, and has a shared contract-test suite (`trd-testkit::contract::<port>`) that both the fake and the real adapter must pass.

| Port | Responsibilities |
|---|---|
| `AgentBackend` | `capabilities()`, `start(SessionSpec) -> AgentHandle` (event stream: text, tool use, usage, result), `send(handle, input)` (follow-up turn), `cancel(handle)`. `SessionSpec` carries cwd, prompt, system addendum, effort, MCP endpoint, permission policy, env. |
| `Forge` | list/search issues and PRs with filters, get issue/PR, PR diff and files, set assignees, labels, comments, close, set draft/ready, post review (verdict + inline comments), list repo collaborators, list GitHub Project board items. |
| `Vcs` | discover repo (root, remote, default branch), create/remove/list worktrees, create branches, diff/changed files since base, trial merge into a scratch worktree, fetch PR head. |
| `BuildRunner` | `run(BuildSpec) -> BuildHandle` (output stream + exit), `fetch_artifacts(handle, paths)`. Implementations: local and SSH. |
| `Notifier` | `deliver(Notification, Channel)`. |
| `Store` | repositories per aggregate plus `append_event` / `events_since(seq, filter)`; single-writer transactions. |
| `ScriptEngine` | load and validate a workflow, `run(WorkflowRun, HostApi) -> outcome`; `HostApi` is the core-side facade that Lua calls into. |
| `EnvManager` | ensure tools (`mise install`), resolve env (`mise env --json`), write worktree-local env and tasks, run task, render config templates. |
| `Sandbox` | `wrap(Command) -> Command`; noop in v1. |
| `Clock`, `IdGen`, `SystemLoad` | time; UUIDv7; load average, CPU count, available memory. |

Every adapter maps its failures into `PortError { kind, message, hint }`, where `kind` is one of `NotFound`, `Missing` (required tool not installed), `Unavailable` (host unreachable or timed out), `Auth`, `Conflict`, `Invalid`, `RateLimited`, `Internal`. `hint` is user-facing (e.g. "run `gh auth login`").

## 6. Daemon

### 6.1 Lifecycle and files

- **Paths** (via the `directories` crate):
  - config: `~/.config/trd/config.toml`
  - data: `~/.local/share/trd/` (`trd.db`, `worktrees/<project>/<task-slug>/`, `tickets/<project>/<n>/handoffs/`, `logs/`)
  - runtime: `$XDG_RUNTIME_DIR/trd/` on Linux, `$TMPDIR/trd-<uid>/` on macOS (`trd.sock`, `trd.pid`)
- **Single instance:** an exclusive `flock` on `trd.pid`.
- **Autostart:** if `trd-client` fails to connect, it spawns `trd daemon --detach` (setsid, stdio sent to `logs/daemon.log`) and polls `/v1/health` for up to 5 s. `TRD_NO_AUTOSTART=1` disables this, for CI or debugging.
- **Service mode:** `trd daemon install|uninstall` writes a systemd user unit (Linux) or a launchd agent plist (macOS).
- **Shutdown:** on SIGTERM, stop accepting work, let running builds finish up to a grace period (30 s), mark running agent sessions `Cancelled` with reason `daemon-shutdown` (they are resumable through the backend's session id), and flush the store.
- **Version handshake:** the client sends `X-Trd-Version`. If the daemon is older than the client, the client asks it to restart (`POST /v1/daemon/restart`) once no work is running, or warns otherwise.

### 6.2 Transport and security

- axum over `tokio::net::UnixListener`. Socket directory `0700`, socket `0600`.
- Peer-credential check on accept (`SO_PEERCRED` on Linux, `getpeereid` on macOS): reject other UIDs.
- An optional TCP listener (`daemon.tcp = "127.0.0.1:7878"`) requires a bearer token from `~/.config/trd/token`. It is off by default and exists for a future GUI.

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
GET  /reviews/requests             POST /reviews/start  (one PR or bulk filter + effort)
GET/PATCH /reviews/drafts/{id}     POST /reviews/drafts/{id}/post
GET  /admin/issues?assigned=       POST /admin/triage  POST /admin/triage/{id}/accept
POST /admin/assign                 GET/POST/DELETE /collaborators
GET  /builds  POST /builds         POST /builds/{id}/cancel   GET /builds/{id}/log (SSE)
GET  /workflows  POST /workflows/{name}/runs   GET /workflow-runs/{id}
POST /recipes/record/start  POST /recipes/record/stop  POST /recipes/{name}/promote
POST /setup/...                    POST /daemon/restart
```

The OpenAPI document is served at `/v1/openapi.json` and `trd api schema` prints it.

### 6.4 Scheduler and resource governance

- **Agent slots:** `agents.max_dev`, `agents.max_review`, `agents.max_total` (global), with optional per-project overrides. Starts beyond a limit join a FIFO queue whose position is visible in `/status`.
- **Build lock:** one machine-wide build queue covering all projects.
  - `builds.max_concurrent` (default `max(1, cpus/8)`).
  - A load guard admits a queued build only when the 1-minute load average is below `builds.max_load_factor × cpus` (default 0.8) and available memory is at least `builds.min_free_mem` (default 2 GiB).
  - Priority classes: `interactive` (a human waiting) > `workflow` > `background` (conflict checks). FIFO within a class.
  - Remote builds bypass the local queue and use a per-host limit `remote.<name>.max_concurrent`.
- **Agent builds go through the queue.** In v1 no PATH shims are installed, so `cargo`/`justrust`/`npm run build`… run directly when an agent calls them itself. Instead, the system addendum instructs agents to run builds and tests with `trd build run -- <cmd>` or the MCP tool `run_build`, which queue through the lock. Transparent PATH shims for configured build commands are a later option.

### 6.5 Event bus

Core services emit `Event`s, which are persisted first (giving each a `seq`) and then broadcast on a tokio `broadcast` channel. Three consumers:

1. **SSE:** filtered by scope and kinds.
2. **Notification router:** matches events against `[[notify.rules]]` and delivers them.
3. **Internal reactors:** stuck detection, auto-review reminders, conflict checks.

The event kinds are dotted names: `session.started|progress|waiting_input|stuck|completed|failed`, `task.claimed|scope_violation|handoff_created`, `build.queued|started|succeeded|failed`, `review.requested|reminder|drafted|posted`, `conflict.detected|cleared`, `workflow.started|step|completed|failed`, `triage.completed`, `daemon.started`.

### 6.6 Pollers

These run in the daemon. Each interval is configurable, and each poller backs off on `RateLimited`.

- **Review requests:** every 5 min, `gh search prs --review-requested=@me --state=open`.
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
- `generated.json` points to `trd mcp --session <SessionId>`.
- **Follow-up turns** (`send`) use `claude -p <input> --resume <uuid> …`.
- **Stream mapping:** stream-json events map to `AgentEvent`s (assistant text, tool_use, tool_result, usage, result with cost). The adapter derives `progress` from tool activity when the agent hasn't reported progress explicitly.
- **Permission mode:**
  - Defaults to `acceptEdits`, with `agents.claude.allowed_tools` passed through.
  - `bypassPermissions` is allowed only when set explicitly per project. Because agents are not sandboxed, `trd setup` warns when it is set.
- **The system addendum** contains the ticket and task context, the owned paths, how to report progress, how to run builds through `trd`, how to message other agents, and how to ask the human for input.

### 7.2 MCP bridge (`trd mcp --session <id>`)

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

The CLI equivalents (`trd progress`, `trd ask`, `trd msg send|inbox`, `trd note …`, `trd build run`) read `TRD_SESSION_ID` from the environment. That variable is set for every agent process, which keeps non-MCP backends first-class.

### 7.3 Owned paths

After each agent turn, the daemon diffs the worktree against the task's base. A changed file outside the task's owned-path globs emits `task.scope_violation`, a warning that is shown in the TUI and can trigger notifications. This only warns; it never blocks.

## 8. Tickets, tasks, collaboration

- `trd ticket new [--issue N] [--review-rules FILE]` creates a ticket. Interactively it asks for the review rules. Non-interactively it uses `--review-rules`, or the `review.default_rules` in the project config, or fails with exit code 2 if neither is given.
- `trd ticket plan <ticket>` runs a planning agent that proposes tasks (name, description, owned paths). The user edits the proposal (TUI, or `$EDITOR` with TOML) and accepts it.
- `trd claim <ticket>/<task> [--as <login> | --agent]` is local only.
- **Branch naming:** `trd/<issue>-<slug>/<task>`. Each task branches off the ticket's base (the default branch unless overridden).
- **Handoff:** `trd handoff <ticket>/<task> [--to <login>]` writes `tickets/<project>/<n>/handoffs/<task>-<timestamp>.md`.
  - YAML front matter: ticket, task, branch, head commit, base, owned paths, from, to, created.
  - Body sections: Summary, Decisions, Open questions, Failing tests, Next steps, Transcript excerpt (the last N relevant agent turns).
  - The summary is written by a short agent session over the transcript and diff.
  - Emits `task.handoff_created` with the file path. Notification rules route it.
  - `trd handoff import <file>` recreates the task locally: it fetches the branch, creates a worktree, and seeds the first agent turn with the handoff.
- **Conflict detection:** for a ticket with 2+ active task branches, the daemon trial-merges them in a scratch worktree (`git merge --no-commit`).
  - Textual conflicts emit `conflict.detected` with the file list.
  - A clean merge, with `conflicts.build_check = true`, queues a `background` build of the merged tree, and a failure emits `conflict.detected` with `kind = build`.
- **Review rules enforcement:** `trd` tracks gate status per task and per ticket (agent review done? required humans approved? from GitHub reviews). `trd pr ready` and the TUI ready action refuse when a gate is unmet, unless `--force`. GitHub itself is not modified to enforce this.

## 9. Reviews

- **Manual:** `trd review start <pr> [--effort low|medium|high|xhigh]`.
  1. Creates a review worktree at the PR head.
  2. Starts a `Review` session with the configured review prompt. Repos can override it in `.trd/prompts/review.md`.
  3. The agent ends by calling `submit_review`, which creates a `ReviewDraft`.
- **Auto-review mode** (`reviews.auto = true`):
  - The poller creates `ReviewRequest`s, keyed by (PR, head SHA), and notifies `review.requested` with the actions "start low/medium/high / dismiss". Desktop notification actions are used where the platform supports them; otherwise the TUI or CLI is used.
  - Requests still `Pending` after `reviews.remind_after` (default 4h) trigger `review.reminder`.
  - **Bulk start:** `trd review start --pending [--older-than 4h] --effort medium`, or multi-select in the TUI. Bulk starts respect `agents.max_review`; any surplus is queued.
- **Posting:**
  - Drafts are viewed and edited in the TUI (toggle comments, edit text, change the verdict) or via `trd review show|edit <draft>`.
  - On confirm (`trd review post <draft>`, which prompts on a TTY and needs `--yes` otherwise), the draft is posted as one GitHub review with inline comments via `gh api repos/{o}/{r}/pulls/{n}/reviews`.
  - If the PR head moved since the draft, posting is refused unless `--allow-stale`.
- **Draft/ready:** `trd pr draft|ready <pr>` and TUI actions use `gh pr ready [--undo]`.

## 10. Admin panel, collaborators, GitHub Project boards

- **Collaborator roster:**
  - `trd setup` seeds it from `gh api repos/{o}/{r}/collaborators` for registered projects. The admin keeps or removes entries, and can add display names and notes.
  - It is stored locally and editable via `trd admin collaborators add|rm|list` and the TUI.
- **Admin views (TUI panel + `trd admin list [--unassigned|--assigned] [--label] [--milestone] [--project]`):**
  - Issues across registered projects, joined with GitHub Project board fields (status, priority, iteration, custom fields).
  - Checkbox multi-select.
- **Triage:**
  - `trd admin triage <issues…> [--effort]` starts one `Triage` session per issue, subject to the agent limits.
  - Each session ends with `submit_triage`. Results are listed with their evidence.
  - Accepting a result offers the matching GitHub action (label, comment, close as duplicate or completed). Each action needs confirmation, and `--yes` is required when not on a TTY.
- **Assign:** `trd admin assign <issues…> --to <login>`. The login must be in the roster. Assigning calls `gh issue edit --add-assignee`.
- **GitHub Project boards:**
  - Configured in `github.projects = ["owner/N", …]` and read via `gh project item-list N --owner owner --format json`.
  - Fields are cached in the store and refreshed by the poller.
  - Board data feeds admin filters and the ticket context given to agents. It is read-only.

## 11. Workflows (Lua) and recipes

### 11.1 Workflows

- Workflows are files in `.trd/workflows/<name>.lua`, each returning a table: `{ name, description, inputs = {...}, run = function(ctx) ... end }`.
- **Runtime:** each run gets its own `mlua` `Lua` state (Lua 5.4, vendored) in a dedicated blocking task. The Lua standard library is restricted: no `io`, `os.execute`, `loadfile`, `dofile` or `package` paths. All effects go through the `trd` module, which calls the core's `HostApi`. Async host calls block the Lua thread on a oneshot channel.
- **API (v1):**

```lua
trd.step(name, fn)                 -- memoized: on resume, completed steps return their stored result
trd.agent{ task=, prompt=, effort=, kind="dev"|"review" } -> { session, result, usage }
trd.review{ pr=, effort= }          -> draft
trd.build{ cmd=, remote=?, priority=? } -> { ok, code, log_tail }
trd.run{ cmd=, cwd=? }              -- plain command in the task worktree (not build-locked)
trd.mise.task(name)                 -- run a mise task
trd.recipe(name)                    -- run a recipe
trd.gh.*                            -- read-only helpers + explicitly-confirmed writes
trd.notify{ title=, body=, level= }
trd.wait_for_human{ question=, options= } -> answer
trd.msg.send{ scope=, body= } / trd.note.post{...}
trd.ticket / trd.task / trd.worktree  -- context accessors
trd.log(...)
```

- **Resume:** step results are persisted. After a daemon restart, `Running` workflow runs are re-executed from the start, and completed `trd.step`s return their stored results instead of running again. Workflow authors keep side effects inside steps.
- **Trust:** the first time a project's workflow is run, and whenever its content hash changes, `trd` requires approval (`trd trust <project>` or a TUI prompt). Approvals are stored locally per (project, file, hash). Without a TTY, an untrusted workflow fails with exit code 4 and a hint.
- The user will supply the actual workflows later. The API above is the contract they will target, and additions are expected.

### 11.2 Record mode and recipes

- **Recording:** `trd record start [--name N]` starts the user's shell (bash, zsh or fish) in a pty inside the current worktree, with an injected rc file that logs each command, its cwd and its exit code to a session file. The fish hooks are `fish_preexec` and `fish_postexec`; bash uses `PROMPT_COMMAND` + DEBUG trap; zsh uses `preexec` and `precmd`. Exiting the shell or running `trd record stop` ends the recording.
- **Saving:** on stop, `trd` lists the commands. The user removes any they don't want (all are kept when not on a TTY). Literals matching the worktree path, the allocated ports, the ticket number or the db suffix are replaced with `{{…}}` params.
- **Storage:** the recipe is saved as a mise task in **that worktree's untracked `mise.local.toml`** (`[tasks."trd:<name>"]`), and is listed in the store. It applies to that checkout only.
- **Promotion:** `trd recipe promote <name>` writes `.trd/workflows/recipes/<name>.lua` (a workflow calling the same commands through `trd.run`, with the params as inputs). The user commits it, and from then on it is available in every worktree.

## 12. mise integration

- **Worktree creation:** `EnvManager` runs `mise trust` and `mise install` in the new worktree, then writes the worktree's `mise.local.toml` `[env]` with `trd` allocations:
  - `TRD_PORT_BASE`: a block of 10 ports from `env.port_range` (default 20000–29999), allocated in the store
  - `TRD_DB_SUFFIX`
  - `TRD_TICKET`, `TRD_TASK`, `TRD_WORKTREE`
- **Config templates:** files in `.trd/templates/**/*.tmpl` are rendered with minijinja to the same path without `.tmpl`. Template variables are the `mise env --json` output plus the `trd` allocations. Rendered files must be untracked: `trd` adds them to the worktree's `.git/info/exclude` and refuses to overwrite a tracked file. This handles any config format, not only `.env`.
- `mise.local.toml` is added to `info/exclude` if the repo's `.gitignore` doesn't already cover it.
- **Agents:** agent processes run with `mise env` applied, so tools and versions match the project.

## 13. Remote builds

- **Config:**

```toml
[remote.buildbox]
host = "user@buildbox"
root = "~/trd-builds"
max_concurrent = 4
use_mise = true
excludes = ["target/", "node_modules/", ".venv/"]
```

- **Flow:**
  1. An SSH ControlMaster connection is opened (`-o ControlMaster=auto -o ControlPersist=10m`, socket in the runtime dir).
  2. `rsync -az --delete --exclude-from=…` copies the worktree to `<root>/<project>/<worktree-id>/`.
  3. `ssh host 'cd … && [mise exec --] <cmd>'` runs the command, streaming stdout and stderr back into the build log.
  4. Artifacts are copied back only on request (`trd build fetch <id> <paths…>` or `trd.build{…, fetch={…}}`).
- **Per-command choice:** `--remote <name>` or `--local`. Per-project defaults are set in `.trd/config.toml` `[builds] default_remote`.
- **Failure handling:** an unreachable host is a `PortError::Unavailable`. The build fails with a hint, or falls back to local when `remote.<name>.fallback_local = true`.

## 14. Notifications

```toml
[notify.channels.desktop]   kind = "desktop"
[notify.channels.phone]     kind = "ntfy"; url = "https://ntfy.sh"; topic_env = "TRD_NTFY_TOPIC"
[notify.channels.team]      kind = "slack"; webhook_env = "TRD_SLACK_WEBHOOK"
[notify.channels.kde]       kind = "shell"; command = "kdeconnect-cli -d $DEVICE --ping-msg \"$(jq -r .title)\""
[notify.channels.hook]      kind = "http"; url = "..."; body_template = "..."; headers = {...}

[[notify.rules]]
events = ["session.stuck", "session.waiting_input", "review.requested", "conflict.detected"]
channels = ["desktop", "phone"]
projects = ["*"]
min_level = "info"
```

- **Shell channel:** the event JSON goes on stdin. `TRD_EVENT_KIND`, `TRD_EVENT_TITLE` and `TRD_EVENT_SCOPE` are set in the environment. The command has a 10 s timeout.
- **Secrets:** read only from environment variables (`*_env` keys) or from `~/.config/trd/secrets.toml`, which must have mode `0600`. `trd` refuses to start if that file is broader than `0600`.
- **Delivery:** failures are retried 3 times with backoff and logged. A delivery failure never fails the originating operation.
- **Desktop actions:** desktop notifications show action buttons on Linux/freedesktop, e.g. "Start review (medium)". Each action calls back into the daemon API. On macOS the notification only informs.

## 15. CLI surface

Global flags: `--json`, `--project <name|path>`, `--current`, `-q/--quiet`, `-v`, `--yes`, `--no-color`.

```
trd setup                         first-run wizard (also non-interactive: --config FILE)
trd status [--watch]              agents, tasks, builds, queues, stuck flags
trd tui                           (also: bare `trd` on a TTY opens the TUI)
trd list prs|issues|worktrees|my-prs|my-issues|tickets|my-tickets [--closed|--current] [--limit]
trd ticket new|show|plan|close
trd task new|show|start|stop|input
trd claim <ticket>/<task>
trd handoff <ticket>/<task> [--to] | handoff import <file>
trd watch <ticket>                stream a ticket's events
trd agent list|show|logs|cancel
trd msg send|inbox   trd note post|list|show   trd progress   trd ask
trd review start|list|show|edit|post|dismiss
trd pr draft|ready <pr>
trd admin list|triage|accept|assign|collaborators
trd build run|list|log|cancel|fetch
trd workflow list|run|show   trd trust <project>
trd record start|stop   trd recipe list|run|promote
trd env show|render              mise + template status for a worktree
trd project add|list|remove
trd daemon [--detach] | daemon install|uninstall|restart|logs
trd mcp --session <id>            (internal; used by agents)
trd self update|uninstall|version
trd api schema
```

### 15.1 `trd list`

- **Scope:** all registered projects by default. `--current` restricts the list to the project containing the current directory, and fails with exit code 3 when not inside one.
- **State:** open by default; `--closed` lists closed and merged items instead.
- **Filters:** `my-prs` = `author:@me`, `my-issues` = `assignee:@me`.
- **Worktrees:** `worktrees` lists `trd`-managed worktrees plus any other `git worktree list` entries of registered projects, the latter flagged `external`.
- **Tickets:** `tickets` and `my-tickets` come from the local store. `my-tickets` means tickets with a task claimed by the configured user login.

### 15.2 Output and exit codes

- Human output is tables or trees via `comfy-table`, with colour on a TTY.
- `--json` prints a single JSON document on stdout. Every command's JSON shape is a `trd-api` type and appears in the OpenAPI schema.
- With `--json`, errors are printed as the API error envelope on stdout, and the exit code still reflects the failure.

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | unexpected/internal error |
| 2 | usage error / missing required non-interactive input |
| 3 | not found (incl. not inside a project for `--current`) |
| 4 | refused: conflict, unmet gate, untrusted workflow, stale draft, confirmation required |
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
  3. **Reviews:** pending requests with age, multi-select, start with an effort picker, and bulk start. The draft editor toggles and edits comments, changes the verdict, and posts on confirm.
  4. **PRs:** mine and review-requested. Toggle draft/ready, with a gate check.
  5. **Admin:** unassigned and assigned issues with GitHub Project board fields, filters, multi-select, triage, accept results, and assign (with a roster picker).
  6. **Builds:** queue, running builds, and live logs.
  7. **Agents:** session list with a live transcript, send input, cancel.
  8. **Messages & notes.**
- **Keys:** vim-style navigation, `space` toggles a checkbox, `enter` opens, `?` shows help. Every GitHub-mutating action shows a confirm dialog that lists exactly what will be posted.

## 17. Setup, install, distribution

- **Install:** `curl -fsSL <release-url>/trd-installer.sh | sh`. The installer is generated by `dist` and puts `trd` in `~/.local/bin`, or `$CARGO_HOME/bin` if present. `cargo install --git …` also works.
- **Releases:** `dist` builds `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `x86_64-apple-darwin` and `aarch64-apple-darwin`, with sha256 checksums and GitHub artifact attestations.
- **`trd self update`** uses `axoupdater`, which matches the `dist` receipts. **`trd self uninstall`** removes the binary, stops and uninstalls the daemon service, and asks before deleting data and config.
- **`trd setup` steps** (each skippable, each re-runnable alone via `trd setup <step>`):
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
- **Configuration:** written to `~/.config/trd/config.toml`. Per-project overrides go in `<repo>/.trd/config.toml`, which is committed and shared and cannot contain secrets. `--config FILE` runs setup non-interactively.

## 18. Configuration precedence

From highest to lowest: CLI flags > environment variables (`TRD_*`) > `<repo>/.trd/config.toml` > `~/.config/trd/config.toml` > built-in defaults. Config is parsed with `serde` into typed structs, and unknown keys are an error naming the key and file. `trd config show [--effective]` prints the merged result.

## 19. Error handling

- **Core:** each service returns `Result<T, CoreError>`, where `CoreError` = `Domain(DomainError)` | `Port(PortError)` | `NotFound` | `Refused { reason }`.
- **API:** `CoreError` maps to HTTP status codes (404, 409 for refused/conflict, 422 invalid, 424 dependency, 503 unavailable, 429 rate-limited) and to the error envelope. The `code` is stable snake_case.
- **Client and CLI:** the CLI maps the envelope `code` to the exit-code table in §15.2.
- **Tools:** every external tool call (`gh`, `git`, `claude`, `mise`, `ssh`, `rsync`) runs with a timeout, captured stderr and the tool's version in the log. A missing tool produces kind `Unavailable` with an install hint.
- **Agent crashes:** the session is marked `Failed` with its stderr tail. The task stays in its current state and isn't advanced automatically.

## 20. Testing strategy

- **`trd-core`:** unit tests against `trd-testkit` fakes. State machines are property-tested (`proptest`): random valid and invalid transition sequences.
- **Port contract suites:** `trd-testkit::contract::<port>` holds shared async test suites. Each fake and each real adapter runs them. Real-adapter runs that need external tools are gated behind `TRD_IT=1`.
- **External-tool adapters:**
  - `trd-forge-gh` parses recorded `gh --json` fixtures. A fake `gh` script on `PATH` replays the fixtures for process-level tests.
  - `trd-agent-claude` uses recorded stream-json fixtures plus a fake `claude` script.
  - `trd-vcs-git` runs real git in temp repos, since git is always available.
- **Daemon:** in-process API tests with axum's `tower::ServiceExt::oneshot` and fakes. One test boots the real Unix-socket server in a temp runtime dir.
- **CLI:** `insta` snapshot tests of `--json` and human output against a daemon built with fakes, plus `assert_cmd` tests for exit codes.
- **TUI:** `ratatui::backend::TestBackend` buffer snapshots per view.
- **End-to-end smoke test:** a temp git repo, fake `gh` and `claude` scripts on `PATH`, a real daemon on a temp socket, and `trd list`, `trd task start --wait` and `trd status --json` assertions.
- **CI:** fmt, clippy `-D warnings`, tests on Linux and macOS, `cargo-deny`, and actions pinned by SHA.

## 21. Security notes

- Agents run unsandboxed with the user's permissions. `trd` documents this, and setup warns when `bypassPermissions` is set.
- Workflows and templates from a repo are code: hash-pinned trust approval is required (§11.1).
- The daemon socket is restricted to the owning UID, and the TCP listener needs a token and is off by default.
- Nothing is written to GitHub without an explicit confirmation step (TTY prompt or `--yes`), apart from actions the user directly invokes (`trd pr ready`, `trd admin assign`).
- Secrets are never put in repo config, never logged, and redacted in event payloads.

## 22. Milestones

Each milestone gets its own implementation plan. Later milestones may refine details here, but they must keep §3 (architecture) and §15.2 (CLI contract).

| # | Milestone | Delivers |
|---|---|---|
| **M1** | **Foundation** | Workspace and lints; `trd-core` domain skeleton (Project, Event, errors, ports for Forge/Vcs/Store/Clock/IdGen); `trd-store-sqlite`; `trd-forge-gh` (PR/issue listing); `trd-vcs-git` (discover + list worktrees); `trd-daemon` (Unix socket, peer cred, health/version/status/projects/forge/worktrees/events SSE, autostart, single instance); `trd-client`; `trd` CLI with `--json` and exit codes: `daemon`, `status`, `project add/list`, `list prs/issues/worktrees/my-prs/my-issues [--closed/--current]`; `trd setup` (dependency + identity + project steps); `dist` release config; CI. |
| M2 | Agents & tasks | AgentBackend + Claude adapter; tasks/worktrees creation; scheduler slots; progress, stuck detection; MCP bridge + CLI equivalents; messages/notes; notifications (all three channel kinds + rules); local build queue + load guard. |
| M3 | TUI | All views backed by M1/M2 APIs; views for later milestones are added as those land. |
| M4 | Reviews | Manual + auto-review, drafts, posting, PR draft/ready, reminders, bulk start. |
| M5 | Tickets & admin | Tickets, planning, claims, handoff files/import, owned paths, conflict detection, review rules + gates, admin panel, triage, assign, collaborators, GitHub Project boards. |
| M6 | Workflows & env | Lua engine + API + trust; mise EnvManager, port allocation, templates; record mode, recipes, promote. |
| M7 | Remote builds | SSH runner, per-host limits, fetch artifacts, fallback. |
| M8 | Distribution polish | `self update/uninstall`, daemon service install, installer verification, docs. |

## 23. Open items (non-blocking)

- The GitHub repository and owner that will host releases is not created yet. M1 configures `dist` with a placeholder, which must be set before the first release.
- The user will provide workflows after M6's API exists. The Lua API in §11.1 may grow to fit them.
- A GUI technology hasn't been chosen. The HTTP API and OpenAPI document are the integration point.
