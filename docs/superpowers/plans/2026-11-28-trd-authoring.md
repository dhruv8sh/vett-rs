# Authoring Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a human draft, edit, confirm, and create task pull requests and repository issues without an automatic remote side effect.

**Architecture:** `vett-core::services::authoring::AuthoringService` owns validation and operation ordering behind Forge/Vcs/DraftWriter ports. Daemon routes convert its results to `vett-api` DTOs; client, CLI, and TUI use those typed endpoints and keep draft from create as two user-visible operations.

**Tech Stack:** Rust 2024, axum, serde, SQLite, `gh`, git, Claude Code, clap, ratatui.

**Spec:** `docs/superpowers/specs/2026-11-28-vett-authoring-design.md`

## Global Constraints

- Use `justrust` rather than cargo for Rust check/test/clippy/build; do not pipe its output.
- Preserve hexagonal boundaries: core has no filesystem/process access; the daemon remains the composition root.
- Every remote mutation requires a separately confirmed create operation; drafts change no local or remote state.
- Never force-push and never create a missing label.
- `--json` writes exactly one `vett-api` DTO or error envelope to stdout.
- Treat repository-derived agent data as untrusted; the writer runs with no tools, MCP, or slash commands.

## Review Focus

1. A task with no commits ahead of base must not push or create a PR; pin this in Task 2.
2. A double PR creation must return the existing PR rather than create a second; pin this in Task 2.
3. A post-create milestone/label/board failure must preserve the successful object and appear as a warning/outcome; pin this in Tasks 2 and 3.
4. A review finding index of zero or a request that supplies both finding and description must be usage-invalid; pin this in Task 3.
5. Every `TaskDto` fixture must set the optional `pr_number`, including TUI fixtures; pin this in Task 4.

## File Map

```
crates/vett-core/src/authoring.rs              draft sanitation and untrusted-context helpers
crates/vett-core/src/services/authoring.rs     PR/issue plan and create sequencing
crates/vett-core/src/ports.rs                  Forge/Vcs/DraftWriter operations
crates/vett-testkit/src/fakes.rs               fake port behavior for unit tests
crates/adapters/vett-agent-claude/src/author.rs safe one-shot DraftWriter
crates/adapters/vett-forge-gh/                 gh create/query/board operations
crates/adapters/vett-vcs-git/                  compare, push, and object-store file reads
crates/vett-api/src/{dto,routes}.rs            stable wire schemas and route constants
crates/vett-daemon/src/routes/authoring.rs     request resolution and DTO conversion
crates/vett-client/src/authoring.rs            typed bounded client calls
crates/vett-cli/src/{cli.rs,commands/}.rs      task-pr and issue commands with confirmation
crates/vett-tui/src/views/                     draft/edit/confirm authoring flows
```

### Task 1: Core authoring model, ports, and safe draft writer

**Files:**
- Create: `crates/vett-core/src/authoring.rs`, `crates/vett-core/src/services/authoring.rs`, `crates/adapters/vett-agent-claude/src/author.rs`
- Modify: `crates/vett-core/src/{lib.rs,ports.rs,event.rs,task.rs}`, `crates/vett-testkit/src/{fakes.rs,builders.rs}`, `crates/adapters/vett-agent-claude/src/lib.rs`
- Test: `crates/vett-core/tests/authoring.rs`, `crates/adapters/vett-agent-claude/src/tests.rs`

**Interfaces:**
- Produces `DraftWriter::write_draft(&DraftRequest, &[ReviewGuide], &AgentProfile) -> Result<Draft, PortError>` and `AuthoringService::{plan_pr,create_pr,plan_issue,create_issue,board}`.
- Extends Forge with `pr_for_head`, `create_pr`, `create_issue`, `board`, and `add_to_board`; extends Vcs with `compare`, `push_branch`, and `files_at`.

- [ ] **Step 1: Write failing core and adapter tests** for title/body cleanup, linked issue extraction, templates, no-tool Claude arguments, untrusted-data framing, and draft JSON parsing.
- [ ] **Step 2: Run targeted tests to confirm failure**

Run: `justrust test -p vett-core --test authoring` and `justrust test -p vett-agent-claude author`

Expected: FAIL because authoring model/service and `DraftWriter` do not exist.

- [ ] **Step 3: Implement pure authoring helpers and the `DraftWriter` port**, then implement the Claude one-shot writer in an empty scratch directory with its JSON schema and 300-second process-group timeout.
- [ ] **Step 4: Implement fake/real Forge and Vcs primitives** without introducing adapter-to-adapter dependencies.
- [ ] **Step 5: Run targeted tests**

Run: `justrust test -p vett-core --test authoring -p vett-agent-claude -p vett-forge-gh -p vett-vcs-git`

Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/vett-core crates/vett-testkit crates/adapters/vett-agent-claude crates/adapters/vett-forge-gh crates/adapters/vett-vcs-git
git commit -m "feat(authoring): add safe PR and issue drafting ports"
```

### Task 2: Core PR and issue creation service

**Files:**
- Modify: `crates/vett-core/src/services/authoring.rs`, `crates/vett-core/src/{event.rs,task.rs,ports.rs}`
- Modify: `crates/vett-testkit/src/fakes.rs`
- Test: `crates/vett-core/tests/authoring.rs`, `crates/vett-core/tests/task.rs`

**Interfaces:**
- Consumes TaskStore, Forge, Vcs, SettingsService, EventLog, and the Task `pr_number` field from Task 1.
- Produces `pr.created` and `issue.created` after successful remote creation, plus `PrCreated { warnings }` and `IssueCreated { board }` results.

- [ ] **Step 1: Add failing service tests** for no-ahead-commits refusal, already-open-head conflict, non-force push conflict, successful task PR number persistence, duplicate-label removal, invalid milestone/label/status refusal, and non-fatal post-create metadata/board failures.
- [ ] **Step 2: Run the authoring core test**

Run: `justrust test -p vett-core --test authoring`

Expected: FAIL on missing service behavior.

- [ ] **Step 3: Implement `AuthoringService` sequencing**: validate first; serialize create operations; create remote data once; persist/event after success; return warnings for only post-create best-effort work.
- [ ] **Step 4: Run the authoring core test**

Run: `justrust test -p vett-core --test authoring`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/vett-core crates/vett-testkit
git commit -m "feat(authoring): create task PRs and repository issues"
```

### Task 3: API, daemon routes, and typed client

**Files:**
- Modify: `crates/vett-api/src/{dto.rs,routes.rs,lib.rs}`, `crates/vett-daemon/src/{state.rs,convert.rs,routes/mod.rs,routes/authoring.rs}`, `crates/vett-client/src/{lib.rs,authoring.rs}`
- Test: `crates/vett-api/tests/api.rs`, `crates/vett-daemon/tests/api.rs`, `crates/vett-client/tests/authoring.rs`

**Interfaces:**
- Produces `PrDraft*`, `CreatePr*`, `IssueDraft*`, `CreateIssue*`, and `Board*` DTOs plus routes defined in the spec.
- Uses `DRAFT_TIMEOUT = 330s` and `CREATE_TIMEOUT = 330s` in the typed client.

- [ ] **Step 1: Write failing API tests** for draft endpoints having no side effects, issue project selection, one-based review comment selection, mutually exclusive description/finding input, and successful board-error responses.
- [ ] **Step 2: Run API/daemon/client tests to confirm failure**

Run: `justrust test -p vett-api -p vett-daemon --test api -p vett-client --test authoring`

Expected: FAIL because the DTOs, routes, or conversions are absent.

- [ ] **Step 3: Add DTOs, route constants, AppState wiring, handlers, and client methods**. Resolve the `agent.pr_issue` profile in the daemon, not in core; retain API errors for invalid input.
- [ ] **Step 4: Run API/daemon/client tests**

Run: `justrust test -p vett-api -p vett-daemon --test api -p vett-client --test authoring`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/vett-api crates/vett-daemon crates/vett-client
git commit -m "feat(api): expose PR and issue authoring"
```

### Task 4: Compatibility and complete test fixtures

**Files:**
- Modify: every `TaskDto { ... }` constructor, including `crates/vett-tui/src/testutil.rs`
- Test: `crates/vett-tui/src/testutil.rs`, affected API/client/TUI tests

**Interfaces:**
- `TaskDto.pr_number: Option<u64>` is serialized only when present and is initialized as `None` in ordinary fixtures.

- [ ] **Step 1: Add an API serialization test** that verifies a task without a PR omits `pr_number`, while a created PR returns it.
- [ ] **Step 2: Update every explicit `TaskDto` initializer** with `pr_number: None` unless the fixture models an authored PR.
- [ ] **Step 3: Run the workspace check**

Run: `justrust check --workspace --all-targets`

Expected: PASS; no TUI test fixture omits the new field.

- [ ] **Step 4: Commit**

```bash
git add crates
git commit -m "fix(authoring): initialize optional task PR fields"
```

### Task 5: CLI and TUI draft/confirm flows

**Files:**
- Modify: `crates/vett-cli/src/{cli.rs,commands/mod.rs,commands/task.rs}`, `crates/vett-cli/tests/e2e.rs`
- Modify: `crates/vett-tui/src/{app.rs,msg.rs,effect.rs,runtime.rs,views/mod.rs}` and add focused authoring views as needed
- Test: `crates/vett-cli/tests/e2e.rs`, `crates/vett-tui/src/*_tests.rs`

**Interfaces:**
- Adds `vett task pr draft|create` and `vett issue draft|create`; create requires final text and confirmation.
- Calls only `vett-client` authoring methods; neither frontend accesses core services or `gh` directly.

- [ ] **Step 1: Write CLI end-to-end tests** that assert draft creates no remote mutation, non-TTY creation refuses without `--yes`, JSON has one DTO, and a successful creation honours the open-in-browser setting.
- [ ] **Step 2: Write TUI reducer/view tests** for draft/edit/confirm/create and an API failure that returns to the editable draft.
- [ ] **Step 3: Implement CLI commands and TUI effects** with the exact two-step workflow; do not make a draft command create remotely.
- [ ] **Step 4: Run focused frontend tests**

Run: `justrust test -p vett-cli --test e2e -p vett-tui`

Expected: PASS.

- [ ] **Step 5: Run the full gate and commit**

Run: `justrust check --workspace --all-targets`

Run: `justrust test --workspace`

Expected: PASS.

```bash
git add crates/vett-cli crates/vett-tui
git commit -m "feat(cli,tui): draft and create PRs and issues"
```

## Self-Review

- Spec coverage: Tasks 1–3 cover the service, safe writer, wire contract, and remote sequencing; Task 4 covers the current DTO compatibility regression; Task 5 supplies the explicitly confirmed user interactions.
- Review focus: each listed failure mode has a test in Tasks 2–4.
- Deliberate gap: ticket/workflow automation remains out of scope; later milestone plans can call the typed API once this plan lands.
