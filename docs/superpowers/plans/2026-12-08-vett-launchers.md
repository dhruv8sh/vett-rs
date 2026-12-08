# Plug-and-Play Launchers Implementation Plan (#28)

> **Spec:** `docs/superpowers/specs/2026-12-08-vett-launchers-design.md`

**Goal:** Replace hardcoded Claude-only terminal launching and process detection with a generic, plug-and-play `Launcher` trait + `LauncherRegistry` and `ProcessMatcher` pipeline, ship built-in launchers (`claude`, `codex`, `vscode-claude`, `vscode-codex`), wire `--via <launcher>` and `agent.launch.launcher` through CLI/TUI/settings/API, surface all session types in the worktree map, and expose the `LuaLauncher` extension point.

**Global Constraints:**
- `unsafe_code = "forbid"` in every crate; pass `clippy::pedantic` cleanly (`justrust clippy --workspace --all-targets -- -D warnings`).
- Keep `vett-core` pure (no `tokio`, no filesystem, no process spawning).
- Tests never spawn real `claude`, `codex`, `code`, or clipboard tools — test pure plan generation (`PreparedLaunch`), argv construction, and fake scripts in `tempfile::tempdir()`.
- Preserve 100% backwards compatibility for existing `claude` launch behavior, DTO deserialization, and CLI flags.

---

## File Map

```text
crates/vett-core/src/agent.rs                         changed  add `launcher: String`, `status: Option<String>` to AgentProcess
crates/vett-core/src/settings.rs                      changed  add `agent.launch.launcher` and `apps.vscode`
crates/vett-core/src/task.rs                          changed  add `launcher: Option<String>` to Launch (or keep compatible)
crates/vett-api/src/dto.rs                            changed  add `launcher`, `status` to AgentDto; `launcher` to TaskLaunchedReq
crates/vett-daemon/src/config.rs                      changed  add `[agents] codex: Option<PathBuf>`
crates/vett-daemon/src/convert.rs                     changed  map `launcher` and `status` in AgentDto
crates/vett-daemon/src/routes/tasks.rs                changed  record launcher in task.launched event
crates/adapters/vett-system/src/processes.rs          changed  pluggable ProcessMatcher rules (claude, codex, vscode-claude, vscode-codex)
crates/vett-launch/src/lib.rs                         changed  re-export generic launcher modules alongside existing plan/spawn
crates/vett-launch/src/launcher.rs                    NEW      Launcher trait, LauncherRegistry, LaunchInput, PreparedLaunch, LaunchError
crates/vett-launch/src/clipboard.rs                   NEW      clipboard_argv() and copy() with pbcopy/wl-copy/xclip/xsel + file fallback
crates/vett-launch/src/launchers/mod.rs               NEW      default_registry()
crates/vett-launch/src/launchers/claude_cli.rs        NEW      ClaudeCliLauncher wrapping existing claude_argv + terminal plan/spawn
crates/vett-launch/src/launchers/codex_cli.rs         NEW      CodexCliLauncher (codex argv, mode/effort/model mapping, VETT_TASK, terminal)
crates/vett-launch/src/launchers/vscode.rs            NEW      VscodeLauncher (`vscode-claude`, `vscode-codex`: code + URI + clipboard fallback)
crates/vett-cli/src/cli.rs                            changed  `--via <launcher>` on LaunchArgs & WorktreeCommand::Launch; `vett launcher list`
crates/vett-cli/src/commands/launch.rs                changed  resolve launcher, prepare -> confirm -> execute, print prompt_delivery/warnings
crates/vett-cli/src/commands/worktree.rs              changed  `vett worktree launch --via <launcher>`
crates/vett-cli/src/commands/launcher.rs              NEW      `vett launcher list [--json]`
crates/vett-cli/src/output.rs                         changed  display `a.launcher` + `a.status` in `agents_cell`
crates/vett-tui/src/views/launch.rs                   changed  Launcher field in launch form + capability hints
crates/vett-tui/src/views/worktrees.rs                changed  display `a.launcher` + `a.status`, default launcher support
crates/vett-tui/src/runtime.rs                        changed  execute PreparedLaunch via LauncherRegistry
docs/launchers.md                                     NEW      document built-in launchers, Lua launcher API, and headless limits
```

---

## Phase 1 — Core & API Generalization + Pluggable Process Detection

### Task 1.1: Generalize `AgentProcess`, `AgentDto`, settings, and config
- **Files:** `crates/vett-core/src/agent.rs`, `crates/vett-core/src/settings.rs`, `crates/vett-api/src/dto.rs`, `crates/vett-daemon/src/config.rs`, `crates/vett-daemon/src/convert.rs`, `crates/vett-daemon/src/routes/tasks.rs`.
- **Details:**
  - Add `launcher: String` (serde default `"claude"`) and `status: Option<String>` (serde default `None`) to `AgentProcess` and `AgentDto`.
  - Add `agent.launch.launcher` (`Kind::Text`, default `"claude"`) and `apps.vscode` (`Kind::Command`, default `"code"`) to `vett_core::settings::SETTINGS`.
  - Add `pub codex: Option<PathBuf>` to `AgentsConfig` in `vett-daemon/src/config.rs`.
  - Add `#[serde(default)] pub launcher: Option<String>` to `TaskLaunchedReq`.
- **Tests:**
  - Settings round-trip and validation tests in `vett-core/tests/settings.rs`.
  - `AgentDto` backwards-compatible deserialization test (JSON without `launcher` defaults to `"claude"`).
  - `Config` parsing test for `[agents] codex = "/usr/local/bin/codex"`.

### Task 1.2: Pluggable `ProcessMatcher` in `vett-system`
- **Files:** `crates/adapters/vett-system/src/processes.rs`, `crates/vett-cli/src/output.rs`, `crates/vett-tui/src/views/worktrees.rs`.
- **Details:**
  - Define a `ProcessMatcher` trait/descriptor slice in `processes.rs`:
    - `claude` matcher (existing `claude` / `node ... claude-code/cli.js`).
    - `codex` matcher (`codex` binary or `node ... codex/bin/codex.js`).
    - VS Code ancestor inspection: if a matched `claude` or `codex` process has an ancestor whose name is `Code`, `code`, `Cursor`, `Electron`, or cmd contains `--type=extensionHost`, label it `vscode-claude` or `vscode-codex`.
    - Optional `vscode` workspace window fallback? Wait: ensure we don't falsely mark an unrelated VS Code window as an active agent unless it's running the extension/agent process or explicitly requested, OR clearly separate `agent` vs `editor` processes in tests. (Best: match `claude` / `codex` / `vscode-claude` / `vscode-codex` deterministically via ancestor + cmd, and keep Lua `detect()` free to detect any IDE window it wants!)
  - Update `agents_cell` in `vett-cli/src/output.rs` and row formatting in `vett-tui/src/views/worktrees.rs` to render `a.launcher` (and `a.status` if `Some`) rather than hardcoded `"claude"`.
- **Tests:**
  - Synthetic `ProcInfo` tests in `processes.rs`: `matches_codex`, `matches_node_running_codex`, `tags_vscode_ancestor_as_vscode_claude`, `tags_vscode_ancestor_as_vscode_codex`, `deduplicates_descendants_per_session`.
  - Output formatting unit test in `vett-cli/src/output.rs`.

---

## Phase 2 — Generic `Launcher` Trait, `LauncherRegistry`, and Clipboard Helper (`vett-launch`)

### Task 2.1: `Launcher` trait, `LauncherRegistry`, `LaunchInput`, `PreparedLaunch`
- **Files:** `crates/vett-launch/src/launcher.rs`, `crates/vett-launch/src/lib.rs`.
- **Details:**
  - Define `PromptDelivery`, `LauncherCapabilities`, `LauncherSource`, `LaunchEnv`, `LaunchInput`, `LaunchStep`, `PreparedLaunch`, `LaunchOutcome`, `LaunchError`, `Launcher`, and `LauncherRegistry`.
  - Implement `PreparedLaunch::execute(&self, data_dir: &Path) -> Result<LaunchOutcome, LaunchError>` that runs each `LaunchStep` (`SpawnTerminal`, `RunDetached`, `OpenUrl`, `CopyClipboardWithFallback`).
  - Keep existing `vett_launch::plan`, `vett_launch::spawn`, `vett_launch::claude_argv` intact as public API and delegate to them from `ClaudeCliLauncher`.
- **Tests:**
  - `LauncherRegistry` lookup, duplicate override precedence, unknown launcher error with available launcher names in hint.

### Task 2.2: Cross-platform clipboard helper (`pbcopy` / `wl-copy` / `xclip` / `xsel`)
- **Files:** `crates/vett-launch/src/clipboard.rs`.
- **Details:**
  - Pure `clipboard_command(is_macos: bool, has_wayland: bool, which: impl Fn(&str) -> Option<PathBuf>) -> Option<(&'static str, &'static [&'static str])>` for unit testing.
  - `copy(text: &str) -> Result<(), ClipboardError>` spawning the command and piping `text` to stdin.
  - Prompt file fallback helper: writes `<data_dir>/launchers/<task>-prompt.md` with mode `0600` if clipboard is unavailable, returning a clear warning with the file path.
- **Tests:**
  - Pure `clipboard_command` matrix tests for macOS, Wayland, X11 (`xclip`, `xsel`), and headless (none found).
  - Live stdin round-trip test using a fake script in `tempfile::tempdir()`.

---

## Phase 3 — Built-in Launchers (`claude`, `codex`, `vscode-claude`, `vscode-codex`)

### Task 3.1: `ClaudeCliLauncher` (`claude`)
- **Files:** `crates/vett-launch/src/launchers/claude_cli.rs`.
- **Details:**
  - Wraps existing `Request`, `plan()`, `spawn()`, `Mode`, `EFFORTS`.
  - Verifies `claude` binary exists (or records clear `DependencyMissing` error if spawn fails) and `Terminal::choose_here`.
- **Tests:**
  - Verify `PreparedLaunch` matches existing `vett_launch::plan` output byte-for-byte.

### Task 3.2: `CodexCliLauncher` (`codex`)
- **Files:** `crates/vett-launch/src/launchers/codex_cli.rs`.
- **Details:**
  - Pure `codex_argv(input: &LaunchInput, codex_bin: &Path) -> (Vec<OsString>, Vec<String>)` returning `(argv, warnings)`:
    - Maps `Mode` (`Plan`, `Default`, `AcceptEdits`, `Auto`, `DontAsk`, `BypassPermissions`) to Codex CLI flags.
    - Maps `--model` (`-m` / `--model`), `--effort` (`-c model_reasoning_effort=...`, warning if `"max"` is passed since Codex doesn't have `"max"`), external `--add-dir` if applicable, and `full_prompt` as final arg after `--`.
    - Wraps in `env VETT_TASK=<slug>` inside `Terminal` plan (`build_plan`), enforcing `MAX_PROMPT_BYTES`.
  - Pre-flight `which` check on `codex` binary in `prepare()` so missing `codex` errors cleanly before opening a terminal window.
- **Tests:**
  - `codex_argv` unit tests covering every `Mode`, model, effort, `"max"` effort warning, hostile characters in prompt, and `VETT_TASK` env tagging.
  - Missing `codex` binary returns `LaunchError::DependencyMissing` with actionable hint.

### Task 3.3: `VscodeLauncher` (`vscode-claude` and `vscode-codex`)
- **Files:** `crates/vett-launch/src/launchers/vscode.rs`.
- **Details:**
  - Parameterized struct `VscodeLauncher { id, extension_id, uri, description }` (no duplicated logic between `vscode-claude` and `vscode-codex`!):
    - `vscode-claude`: extension `"anthropic.claude-code"`, URI `"vscode://anthropic.claude-code/open"`.
    - `vscode-codex`: extension `"openai.chatgpt"`, URI `"vscode://openai.chatgpt/open"`.
  - `prepare()`:
    1. Resolve VS Code CLI (`apps.vscode`, default `"code"`), check via `which` (fail cleanly with `DependencyMissing` + hint if missing).
    2. Warn if user passed CLI-only options (`mode != Default`, `effort.is_some()`, `model.is_some()`) since IDE extensions manage those inside VS Code.
    3. Build `PreparedLaunch` steps:
       - `RunDetached`: `code <worktree>` (with `VETT_TASK=<slug>` in env).
       - `OpenUrl`: `<browser/open> <extension_uri>` (supports custom URI scheme if user uses `cursor` / `codium` via `apps.vscode`).
       - If `full_prompt` is non-empty: `CopyClipboardWithFallback(full_prompt)` + clear notice (`"Prompt copied to clipboard; paste it into the <Extension> chat window in VS Code"`).
- **Tests:**
  - Unit tests verifying `PreparedLaunch` steps, URI scheme adaptation, unsupported flag warnings, clipboard fallback path, and missing `code` CLI error.

---

## Phase 4 — CLI, Settings, TUI Integration, and Docs

### Task 4.1: CLI (`--via`, `vett launcher list`, `vett worktree launch --via`)
- **Files:** `crates/vett-cli/src/cli.rs`, `crates/vett-cli/src/commands/launch.rs`, `crates/vett-cli/src/commands/worktree.rs`, `crates/vett-cli/src/commands/launcher.rs`, `crates/vett-cli/src/commands/mod.rs`.
- **Details:**
  - Add `--via <LAUNCHER>` to `LaunchArgs` and `WorktreeCommand::Launch`.
  - Add `vett launcher list [--json]` showing id, source, availability, prompt delivery, and capabilities.
  - Resolve launcher: `--via` -> `agent.launch.launcher` setting -> inferred from `--agent` if set -> `"claude"`.
  - Validate `--via` vs `--agent` conflicts cleanly (`ErrorCode::Usage`).
  - Surface `LaunchOutcome` fields (`launcher`, `target`, `prompt_delivery`, `commands`, `warnings`) in both human output and `--json`.
- **Tests:**
  - CLI parsing tests and e2e tests (`vett launcher list --json`, `--via unknown` error exit code & hint).

### Task 4.2: TUI Launch Form & Worktrees Tab
- **Files:** `crates/vett-tui/src/views/launch.rs`, `crates/vett-tui/src/views/worktrees.rs`, `crates/vett-tui/src/effect.rs`, `crates/vett-tui/src/runtime.rs`.
- **Details:**
  - Add `Launcher` selector to `LaunchForm` (`Field::Launcher`), initialized from `agent.launch.launcher`, and show capability notes when a non-CLI launcher is selected.
  - Execute launches in `runtime.rs` through `vett_launch::launchers::default_registry()`.
  - Update `Worktrees` view to display `a.launcher` and `a.status`.
- **Tests:**
  - TUI input tests for cycling launchers in `launch.rs` and rendering multi-launcher rows in `worktrees.rs`.

### Task 4.3: Documentation
- **Files:** `docs/launchers.md`, `README.md`.
- **Details:**
  - Document built-in launchers (`claude`, `codex`, `vscode-claude`, `vscode-codex`), prompt delivery modes, settings (`agent.launch.launcher`, `apps.vscode`, `[agents] codex`), and explicitly document that headless actions (reviews, PR/issue drafting, `--base auto`) require a headless-capable adapter (`#23`), not an interactive/GUI launcher.

---

## Phase 5 — Lua Launcher Backend (Plugs into `#22` when ready, or standalone `mlua`)

### Task 5.1: `LuaLauncher` & `LuaSessionDetector`
- **Files:** `crates/adapters/vett-script-lua/` (from `#22`) or `crates/vett-launch-lua/`, `crates/vett-cli/`, `crates/vett-daemon/`.
- **Details:**
  - Discover user (`<config_dir>/launchers/*.lua`), project (`.vett/launchers/*.lua`), and local (`.vett/launchers.local/*.lua`) scripts with hash-pinned trust (`vett launcher trust <name>`).
  - Run `launch(task)`, `detect(procs)`, and optional `status(session)` inside the sandboxed Lua 5.4 VM with memory/instruction budgets.
  - Register each trusted Lua launcher into `LauncherRegistry` and `WorktreeService`'s detector list.
  - Add `claude-desktop`, `codex-app`, and `jetbrains` example launchers.
- **Tests:**
  - Sandbox escape tests, untrusted project launcher refusal test, `launch(task)` / `detect(procs)` / `status(session)` round-trip tests.
