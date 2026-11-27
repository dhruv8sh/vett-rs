# Vett Remote Builds Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Run and retrieve builds on configured SSH/rsync hosts while preserving Vett's local build semantics and hexagonal boundaries.

**Architecture:** Add target-aware build domain types and a remote-runner port in `vett-core`. The daemon owns configured runner selection and host admission; `vett-build` supplies the SSH/rsync implementation. Persistence records only target and safe remote staging metadata, while API/client/CLI/TUI use typed build DTOs.

**Tech Stack:** Rust 2024, Tokio, axum, rusqlite, SSH, rsync, clap, ratatui.

**Spec:** `docs/superpowers/specs/2026-11-28-vett-remote-builds-design.md`

## Global Constraints

- Use `justrust` rather than cargo for Rust check/test/clippy/build; do not pipe its output.
- `vett-core` must not spawn processes or access the filesystem; the daemon is the composition root.
- Remote execution is explicit or selected from a validated default; never transmit an unregistered/outside-project cwd.
- SSH uses batch mode and runtime-directory ControlMaster sockets; credentials and raw commands are never persisted.
- Artifact paths are relative to the staged source tree; reject absolute, parent-traversal, and symlink-escape paths.
- A local fallback occurs only before a remote process starts; an exited command, cancellation, or fetch never falls back.
- `--json` writes exactly one API DTO or error envelope to stdout.

## Review Focus

1. An rsync/SSH failure after staging but before process start falls back exactly once when enabled; pin in Task 3.
2. A remote command failure or cancellation never starts a local retry; pin in Task 2 and Task 3.
3. A host at capacity does not block an available host or local build; pin in Task 2 and Task 4.
4. Fetch rejects `../`, absolute, and symlink escape inputs and never writes outside `--destination`; pin in Task 3 and Task 4.
5. A daemon restart cancels remote rows safely and does not attempt remote process discovery; pin in Task 4.

## File Map

```
crates/vett-core/src/build.rs                 target, remote metadata, admission rules
crates/vett-core/src/ports.rs                 remote-runner/fetch port contracts
crates/vett-core/src/services/builds.rs       target selection, independent host queues, fallback
crates/vett-testkit/src/{fakes,builders}.rs   fake remote runners and persisted-job fixtures
crates/adapters/vett-build/src/ssh.rs          SSH/rsync runner and artifact fetch implementation
crates/adapters/vett-build/src/lib.rs          local + SSH adapter exports
crates/adapters/vett-build/tests/ssh.rs        fake ssh/rsync integration tests
crates/adapters/vett-store-sqlite/src/lib.rs   build migration and target persistence
crates/vett-daemon/src/{config,state}.rs       host config, runner registry, composition
crates/vett-daemon/src/routes/builds.rs        submit/fetch endpoint behavior
crates/vett-api/src/{dto,routes}.rs            target and fetch request/response DTOs
crates/vett-client/src/builds.rs               typed submit/fetch methods
crates/vett-cli/src/{cli.rs,commands/build.rs} remote/local selection and fetch command
crates/vett-tui/src/{effect,msg,runtime.rs,views/builds.rs} target visibility and fetch UI
```

### Task 1: Target-aware domain model and durable build storage

**Files:**
- Modify: `crates/vett-core/src/{build.rs,ports.rs}`, `crates/vett-testkit/src/{fakes.rs,builders.rs}`
- Modify: `crates/adapters/vett-store-sqlite/src/lib.rs`
- Test: `crates/vett-core/tests/build.rs`, `crates/adapters/vett-store-sqlite/tests/store.rs`

**Interfaces:**
- Produces `BuildTarget::{Local, Remote { host: String }}`, persisted remote source metadata, and a target-aware `BuildSpec`.
- Extends the build ports with remote start and `fetch_artifacts(job, destination, paths)` contracts; a local runner remains local-only.

- [ ] **Step 1: Write failing model/store tests** for local and remote round trips, target validation, and migration of existing local build rows.
- [ ] **Step 2: Run targeted tests to confirm failure**

Run: `justrust test -p vett-core --test build -p vett-store-sqlite --test store`

Expected: FAIL because target/remote fields and migration are absent.

- [ ] **Step 3: Add domain types, port contracts, fake support, and a SQLite migration**. Existing rows must decode as `BuildTarget::Local`; immutable target metadata is included in insert/select and never in mutable outcome updates.
- [ ] **Step 4: Run targeted tests**

Run: `justrust test -p vett-core --test build -p vett-store-sqlite --test store`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/vett-core crates/vett-testkit crates/adapters/vett-store-sqlite
git commit -m "feat(build): persist local and remote build targets"
```

### Task 2: Core target selection, admission, and fallback sequencing

**Files:**
- Modify: `crates/vett-core/src/services/builds.rs`, `crates/vett-core/src/build.rs`, `crates/vett-testkit/src/fakes.rs`
- Test: `crates/vett-core/tests/builds.rs`

**Interfaces:**
- Consumes target-aware build ports and host limits from the daemon-provided selector.
- Produces independent local/host admission, target-specific wait reasons, and one pre-start fallback transition.

- [ ] **Step 1: Add failing service tests** for host FIFO/priority ordering, independent host/local slots, pre-start-only fallback, no fallback after start/cancel/exit, and per-host wait reasons.
- [ ] **Step 2: Run the core build-service test**

Run: `justrust test -p vett-core --test builds`

Expected: FAIL on missing target-aware selection and admission.

- [ ] **Step 3: Implement `BuildService` target selection and per-target running maps**. Preserve the existing local load guard only for local jobs; select the next runnable queue without allowing a blocked host to starve another target.
- [ ] **Step 4: Run the core build-service test**

Run: `justrust test -p vett-core --test builds`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/vett-core crates/vett-testkit
git commit -m "feat(build): schedule remote hosts independently"
```

### Task 3: SSH/rsync adapter and secure artifact retrieval

**Files:**
- Create: `crates/adapters/vett-build/src/ssh.rs`, `crates/adapters/vett-build/tests/ssh.rs`
- Modify: `crates/adapters/vett-build/src/lib.rs`, `crates/adapters/vett-build/Cargo.toml`

**Interfaces:**
- Produces `SshRemoteRunner` implementing the remote build/fetch port for an SSH host configuration.
- Uses a fake `ssh` and `rsync` placed first on `PATH` in tests; no network host is required.

- [ ] **Step 1: Write failing adapter tests** for exact batch-mode/ControlMaster arguments, stage destination and cwd preservation, combined logs, TERM/KILL cancellation, pre-start failure classification, and validated artifact rsync destinations.
- [ ] **Step 2: Run adapter tests to confirm failure**

Run: `justrust test -p vett-build --test ssh`

Expected: FAIL because `SshRemoteRunner` does not exist.

- [ ] **Step 3: Implement SSH staging, process lifecycle, cleanup, and fetch**. Construct every process with argument vectors; use an owned `0700` control-socket directory; reject unsafe artifact paths before invoking rsync.
- [ ] **Step 4: Run adapter tests**

Run: `justrust test -p vett-build --test ssh -p vett-build --test runner`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/adapters/vett-build
git commit -m "feat(build): add SSH and rsync remote runner"
```

### Task 4: Configuration, daemon wiring, and HTTP API

**Files:**
- Modify: `crates/vett-daemon/src/{config.rs,state.rs,routes/builds.rs,routes/mod.rs}`, `crates/vett-daemon/tests/api.rs`
- Modify: `crates/vett-api/src/{dto.rs,routes.rs}`, `crates/vett-api/tests/api.rs`
- Modify: `crates/vett-client/src/{lib.rs,builds.rs}`, `crates/vett-client/tests/client.rs`

**Interfaces:**
- Produces validated `[remote.NAME]` SSH configuration and `[projects."owner/repo".builds].default_remote` resolution.
- Extends `SubmitBuildReq`/`BuildDto` with target selection/details and adds a typed build-fetch endpoint.

- [ ] **Step 1: Add failing config/API tests** for invalid hosts/defaults, explicit remote/local precedence, refusal of unregistered remote cwd, host status counts, fetch state/path validation, and startup recovery of remote rows.
- [ ] **Step 2: Run focused tests to confirm failure**

Run: `justrust test -p vett-api -p vett-daemon --test api -p vett-client --test client`

Expected: FAIL because remote DTOs, config, routes, and client methods are absent.

- [ ] **Step 3: Implement typed config, AppState runner registry, route conversion, and client calls**. The daemon resolves project defaults, creates adapters, exposes target/status fields, and maps unavailable SSH/rsync tools to dependency errors with install hints.
- [ ] **Step 4: Run focused tests**

Run: `justrust test -p vett-api -p vett-daemon --test api -p vett-client --test client`

Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/vett-api crates/vett-client crates/vett-daemon
git commit -m "feat(daemon): configure and expose remote builds"
```

### Task 5: CLI and TUI remote-build workflows

**Files:**
- Modify: `crates/vett-cli/src/{cli.rs,commands/build.rs,output.rs}`, `crates/vett-cli/tests/e2e.rs`
- Modify: `crates/vett-tui/src/{effect.rs,msg.rs,runtime.rs,views/builds.rs}`, `crates/vett-tui/src/testutil.rs`

**Interfaces:**
- Adds `vett build run --remote NAME|--local` and `vett build fetch BUILD --destination DIR PATH...`.
- Uses only typed client/API calls; frontend code never invokes SSH, rsync, or core services directly.

- [ ] **Step 1: Write failing CLI tests** for flag conflicts, default/explicit target JSON, mandatory destination, one-document JSON fetch output, and errors for local/failed builds.
- [ ] **Step 2: Write TUI reducer/view tests** for target labels, host wait reasons/counts, and fetch refusal/error presentation.
- [ ] **Step 3: Implement CLI commands, renderers, and TUI target/fetch effects**. Keep current Ctrl-C behavior and ensure a fallback warning is visible in both human and JSON output.
- [ ] **Step 4: Run focused frontend tests**

Run: `justrust test -p vett-cli --test e2e -p vett-tui`

Expected: PASS.

- [ ] **Step 5: Run the full gate and commit**

Run: `justrust check --workspace --all-targets`

Run: `justrust test --workspace`

Expected: PASS.

```bash
git add crates/vett-cli crates/vett-tui
git commit -m "feat(cli,tui): select and fetch remote builds"
```

## Self-Review

- Spec coverage: Tasks 1–2 establish target persistence and queue semantics; Task 3 implements the isolated SSH/rsync adapter; Task 4 composes and exposes it; Task 5 supplies all user-facing controls.
- Review focus: each listed failure class is pinned in its owning task before implementation.
- Deliberate boundaries: custom runner loading, remote maintenance/garbage collection, and cross-machine queue coordination remain outside this plan.
