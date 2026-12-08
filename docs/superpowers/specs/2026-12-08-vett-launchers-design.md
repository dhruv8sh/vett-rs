# Plug-and-Play Launchers: CLI, IDE Extensions, Codex, and Lua Launchers (#28)

Date: 2026-12-08
Status: draft, pending review before implementation
Related issues: #28 (Drive agents without their CLI through Lua launchers), #22 (Embedded Lua runtime and hook API), #23 (Agent/provider abstraction)

## 1. Goal

Let `vett` launch interactive task and worktree sessions into **any front-end** — terminal CLIs (`claude`, `codex`), IDE extensions (`vscode-claude`, `vscode-codex`), desktop apps (`claude-desktop`, `codex-app`, `jetbrains`), and user/project **Lua launchers** — through one generic, plug-and-play abstraction, and show all running sessions in the worktree map.

Specifically:
1. Keep the current `claude` CLI terminal launcher working with zero behavior change, implemented as a first-class built-in `Launcher` in the new registry.
2. Add built-in plug-and-play launchers for **Codex CLI** (`codex`), **VS Code + Claude Code extension** (`vscode-claude`), and **VS Code + Codex extension** (`vscode-codex`), with a clear path to `claude-desktop`, `jetbrains`, and future built-in or Lua launchers.
3. Make prompt delivery explicit and reliable: when an IDE/extension launcher cannot pre-fill its chat input via CLI or URI handler (such as `vscode-codex`), open the worktree in VS Code, trigger the extension chat/sidebar URI or command, and copy the full prompt to the clipboard with a clear confirmation/notice — never a silent no-op.
4. Generalize process/session detection so `vett worktree list` and the TUI Worktrees tab display sessions from all launchers side-by-side (`claude`, `codex`, `vscode-claude`, `vscode-codex`, and Lua-detected sessions) and `vett worktree prune` respects all of them.
5. Define the Lua launcher API (`launch(task)`, `detect(procs)`, optional `status(session)`) so it plugs directly into the same `Launcher` and `SessionDetector` traits whether implemented alongside `#22` or via a dedicated launcher Lua bridge.

---

## 2. Non-goals & documented limits

- **Headless actions stay headless-adapter work (#23).** Pull request reviews (`vett review`), PR/issue drafting (`vett pr create`, `vett issue draft`), and `--base auto` base advice require structured, non-interactive, read-only/sandboxed runs. GUI/IDE launchers (`vscode-claude`, `vscode-codex`, `claude-desktop`, `jetbrains`, and Lua launchers) are **interactive-only** (`capabilities.headless == false`). Selecting a GUI launcher for a headless action is refused with a clear error pointing to headless adapters.
- **Worktree-less sessions are still hidden.** As in `2026-12-04-vett-worktree-map-design.md`, sessions whose directory does not match a worktree of a registered project are not shown in the worktree map.
- **Closing IDE windows on `vett worktree prune` is out of scope.** `prune` only inspects live sessions and skips non-idle worktrees.

---

## 3. Current state & gap analysis

Today:
- `crates/vett-launch/src/lib.rs` defines `Request`, `claude_argv`, `plan`, and `spawn` specifically for running `claude` inside one of 8 known terminal emulators (`crates/vett-launch/src/terminal.rs`).
- `crates/vett-cli/src/commands/launch.rs` rejects any `--agent` other than `"claude"`, builds a `vett_launch::Request`, spawns a terminal, and records `{ mode, effort, terminal }` via `POST /v1/tasks/{key}/launched`.
- `crates/vett-cli/src/commands/worktree.rs` (`launch_plain`) hardcodes `claude` in a terminal.
- `crates/vett-core/src/agent.rs` defines `AgentProcess { pid, parent, started, cwd, vett_task }` with no agent/launcher name or status.
- `crates/adapters/vett-system/src/processes.rs` only matches `claude` and `node ... claude-code/cli.js`.
- `crates/vett-cli/src/output.rs` (`agents_cell`) and `crates/vett-tui/src/views/worktrees.rs` hardcode `"claude"` when formatting running agents.
- Issue `#22` (embedded Lua runtime) is **not merged yet** (`mlua` is not in `Cargo.toml` and `crates/adapters/vett-script-lua` does not exist yet).

Because `#22` is not yet on `main`, the design decouples the **generic plug-and-play launcher & detector architecture** (which works immediately for built-in Rust launchers) from the **Lua script backend** (which implements the exact same Rust traits once `mlua` is wired in).

---

## 4. Architecture: Plug-and-Play Launcher & Detector

### 4.1 Core concepts

| Concept | Responsibility | Where |
|---|---|---|
| **Launcher id** | Stable lowercase identifier (`[a-z0-9][a-z0-9._-]{0,63}`), e.g. `claude`, `codex`, `vscode-claude`, `vscode-codex`, or custom Lua file stem. | `vett-launch` / `vett-core` |
| **`Launcher` trait** | Knows its metadata, capabilities, pre-flight checks, confirmation rules, and how to build/execute a launch plan (`LaunchContext -> LaunchOutcome`). | `vett-launch` |
| **`LauncherRegistry`** | Holds built-in launchers + dynamically registered launchers (e.g. Lua launchers). Resolves by id, lists available launchers, checks availability. | `vett-launch` |
| **`LaunchRequest` (generic)** | Agent-agnostic launch input: task slug, worktree path, prompt, attached files, persona, mode, effort, model, binary/app overrides, launcher options. | `vett-launch` |
| **`PromptDelivery`** | How the prompt actually reached the target: `CliArg`, `DeepLink`, `Clipboard`, `None` (no prompt), or `Combined`. | `vett-launch` |
| **`SessionMatcher` / `SessionDetector`** | Maps running OS processes (and optional launcher-specific state) to `AgentProcess` records tagged with `launcher` id and optional `status`. | `vett-core` + `vett-system` |

### 4.2 `Launcher` trait & capabilities (`crates/vett-launch/src/launcher.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptDelivery {
    /// Passed directly on the CLI (e.g. `claude -- <prompt>`, `codex <prompt>`).
    CliArg,
    /// Encoded in a URI / deep link (e.g. `vscode://vscode.chat/open?prompt=...`).
    DeepLink,
    /// Copied to the system clipboard because the app/extension URI accepts no prompt.
    Clipboard,
    /// No prompt was provided (e.g. `vett worktree launch` on a non-task worktree).
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LauncherCapabilities {
    /// Interactive vs headless (always `false` for #28 GUI/IDE/Lua launchers).
    pub interactive: bool,
    pub headless: bool,
    /// Primary prompt delivery mechanism, and whether clipboard fallback is used when prompt != "".
    pub prompt_delivery: PromptDelivery,
    pub supports_mode: bool,
    pub supports_effort: bool,
    pub supports_model: bool,
    pub supports_persona: bool,
    pub supports_add_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchInput {
    pub task: String,
    pub worktree: PathBuf,
    pub prompt: String,
    pub attached: Vec<Attached>,
    pub mode: Mode,
    pub effort: Option<String>,
    pub model: Option<String>,
    pub persona: Option<String>,
    pub project: Option<String>,
    /// Resolved executable overrides (e.g. `[agents] claude`, `[agents] codex`, `apps.terminal`, `apps.vscode`).
    pub env: LaunchEnv,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaunchOutcome {
    pub launcher: String,
    /// Human-readable target description (e.g. `kitty`, `vscode (openai.chatgpt)`).
    pub target: String,
    pub pid: Option<u32>,
    /// Commands executed (for `--json` output and debugging).
    pub commands: Vec<Vec<String>>,
    pub prompt_delivery: PromptDelivery,
    /// Non-fatal notices (e.g. unsupported flags ignored, prompt copied to clipboard).
    pub warnings: Vec<String>,
}
```

And the trait itself:

```rust
pub trait Launcher: Send + Sync {
    fn id(&self) -> &str;
    fn description(&self) -> &str;
    fn source(&self) -> LauncherSource; // Builtin | Lua { layer, path }
    fn capabilities(&self) -> &LauncherCapabilities;

    /// Validates input before prompting the user for confirmation (e.g. prompt length,
    /// required binaries on PATH, terminal availability, unsupported flags warnings).
    fn prepare(&self, input: &LaunchInput) -> Result<PreparedLaunch, LaunchError>;
}
```

Where `PreparedLaunch` is a self-contained plan (either an in-process Rust execution closure/plan or a structured list of `Step`s: `SpawnTerminal(Plan)`, `RunCommand { program, args, cwd }`, `OpenUri(String)`, `CopyClipboard(String)`, or `LuaLaunch(...)`). Separating `prepare()` from `execute()` guarantees:
1. Confirmation prompts (`Launch?`, bypass confirmation) run **after** validating binaries, terminal, and prompt length, and **before** any window or URI opens.
2. Tests can inspect `PreparedLaunch` deterministically without spawning real terminals, VS Code, or clipboard tools!

### 4.3 `LauncherRegistry`: Plug-and-play registration

`LauncherRegistry` holds `Vec<Arc<dyn Launcher>>` (ordered by precedence so a user/local Lua launcher of the same name can override a built-in if trusted, or fail clearly if untrusted):

- Built-in launchers register at startup:
  - `claude` — Claude Code CLI in a terminal (`crates/vett-launch/src/launchers/claude_cli.rs`)
  - `codex` — OpenAI Codex CLI in a terminal (`crates/vett-launch/src/launchers/codex_cli.rs`)
  - `vscode-claude` — VS Code + `anthropic.claude-code` (`crates/vett-launch/src/launchers/vscode.rs`)
  - `vscode-codex` — VS Code + `openai.chatgpt` (`crates/vett-launch/src/launchers/vscode.rs`)
  - (Future / Phase 3+ examples: `claude-desktop`, `codex-app`, `jetbrains`)
- Lua launchers register via `LuaLauncher::load_all(...)` into the same `LauncherRegistry` using the exact same `Launcher` trait.
- Adding a new launcher in the future (either a Rust struct or a `.lua` file) requires **zero changes** to `vett-cli`, `vett-tui`, `vett-daemon`, or `WorktreeService`.

---

## 5. Built-in Launchers Design

### 5.1 `claude` (Existing terminal CLI, preserved unchanged)
- Uses the exact existing `claude_argv` (`--permission-mode` / `--dangerously-skip-permissions`, `--effort`, `--model`, `--add-dir`, `-- <prompt>`), `env VETT_TASK=<slug>`, `Terminal` resolution (`apps.terminal` -> `$TERMINAL` -> `KNOWN`), and `spawn` (detached process group, xterm self-deleting script).
- Capabilities: `interactive: true, headless: false, prompt_delivery: CliArg, supports_mode: true, supports_effort: true, supports_model: true, supports_persona: true, supports_add_dir: true`.
- Target: `<terminal.kind.name()>`.

### 5.2 `codex` (OpenAI Codex CLI in a terminal)
- Program: `[agents] codex` in `config.toml` (default `"codex"`), verified on `PATH` in `prepare()` so a missing `codex` binary yields `ErrorCode::DependencyMissing` with an install hint instead of opening a terminal that immediately exits.
- Invocation inside the chosen terminal (`apps.terminal` -> `$TERMINAL` -> `KNOWN`), tagged with `env VETT_TASK=<slug>`:
  - Mode mapping (`vett_launch::Mode` -> Codex CLI flags):
    - `Plan` -> `--ask-for-approval on-request --sandbox read-only` (or `--sandbox read-only` / read-only approval)
    - `Default` -> no override (Codex CLI's default approval/sandbox policy)
    - `AcceptEdits` -> `--ask-for-approval on-request --sandbox workspace-write`
    - `Auto` -> `--full-auto`
    - `DontAsk` -> `--ask-for-approval never --sandbox workspace-write`
    - `BypassPermissions` -> `--dangerously-bypass-approvals-and-sandbox` (still gated by `confirmations()` and `--i-understand-bypass`!)
  - Model: `--model <model>` when `input.model` is set.
  - Effort: Codex CLI configures reasoning effort via `-c model_reasoning_effort=<level>` (or warns if an unsupported Claude-only effort like `"max"` is passed, mapping `low|medium|high|xhigh` cleanly).
  - Prompt: `full_prompt` passed as the final positional argument after `--` (if non-empty).
  - Note on `--add-dir`: Codex CLI supports `--add-dir <DIR>` (in newer versions) or warns if not supported; we pass `--add-dir` for external attached directories, and still include `@path` mentions in `full_prompt`.
  - Prompt length check: same `MAX_PROMPT_BYTES` (120 KiB) guard before spawning.

### 5.3 `vscode-claude` (VS Code + Claude Code extension)
- Binary: `apps.vscode` setting (default `"code"`), verified via `which` during `prepare()`. (Also works with VS Code forks if the user sets `apps.vscode = "cursor"` or `"codium"`, with matching URI scheme derived or configurable via `apps.vscode_uri_scheme`, default `"vscode"`.)
- Steps:
  1. **Open worktree**: `code <worktree>` (or `code --new-window <worktree>`? Default `code <worktree>` reuses/opens that folder window cleanly without clutter; configurable).
  2. **Trigger Claude Code extension chat**: open URI `vscode://anthropic.claude-code/open` via system URL opener (`apps.browser` or OS default `open` on macOS / `xdg-open` on Linux, or `code --open-url` if supported; using OS URL opener matches `vett-launch::apps::default_browser()` and works across macOS/Linux).
  3. **Prompt delivery**:
     - If `full_prompt` is non-empty: copy `full_prompt` to the system clipboard (macOS `pbcopy`; Linux `wl-copy` if `WAYLAND_DISPLAY` and found, else `xclip -selection clipboard`, else `xsel --clipboard --input`), emit a clear warning/notice (`"Copied prompt to clipboard — paste it into the Claude Code panel in VS Code"`), and record `prompt_delivery: PromptDelivery::Clipboard`.
     - If clipboard tool is missing, fall back cleanly with an explicit warning (do not silently pretend the prompt was sent; write the prompt to a temp/data file under `<data_dir>/launchers/prompt-<slug>.txt` and include its path in the warning/hint!).
- Capabilities: `supports_mode: false, supports_effort: false, supports_model: false, supports_persona: true (included in prompt), supports_add_dir: false`. If the user explicitly passed `--mode` (other than default) or `--effort` or `--model`, emit a warning listing the flags that the VS Code extension manages via its own UI.

### 5.4 `vscode-codex` (VS Code + Codex extension `openai.chatgpt`)
- Binary: `apps.vscode` (default `"code"`), verified during `prepare()`.
- Steps:
  1. **Open worktree**: `code <worktree>`.
  2. **Trigger Codex / OpenAI extension chat window**:
     - Primary URI: `vscode://openai.chatgpt/open` (routes to the `openai.chatgpt` extension URI handler in VS Code).
     - Note: Some versions of `openai.chatgpt` only register `registerUriHandler` for auth callbacks and expose the chat window via the `chatgpt.openSidebar` command rather than a `/open` URI path. To make this reliable and configurable:
       - Attempt `vscode://openai.chatgpt/open` (or a configurable `apps.vscode_codex_uri` / extension scheme), and if the user wants VS Code's native chat URI (`vscode://vscode.chat/open?prompt=...`), support it as an opt-in or fallback? Wait: `vscode.chat` opens GitHub Copilot Chat, NOT the Codex (`openai.chatgpt`) chat window! Opening Copilot Chat when the user asked for Codex would be wrong.
       - Therefore, `vscode-codex` opens `code <worktree>`, invokes `vscode://openai.chatgpt/open` (and documents in `--help`/hints that if the installed extension version doesn't activate its sidebar via URI, `Cmd+L` / `chatgpt.openSidebar` focuses it), **and** copies `full_prompt` to the clipboard (when non-empty) with a clear notice (`"Opened worktree in VS Code and triggered Codex extension; prompt copied to clipboard"`).
     - If `code` is missing on `PATH`, `prepare()` fails immediately with `ErrorCode::DependencyMissing` and hint (`"install VS Code's `code` CLI in PATH or set `apps.vscode`"`).
     - If the clipboard tool is missing, emit an explicit warning and save the prompt text to `<data_dir>/launchers/<slug>-prompt.txt` so the user never loses their composed prompt + persona + context.

### 5.5 Future / example launchers (Issue #28 examples)
Because everything goes through `Launcher` + `LauncherRegistry`, adding:
- `claude-desktop` (opens `claude://` deep link or Claude Desktop app on the worktree + clipboard prompt),
- `codex-app` (opens `codex://threads/new?prompt=...&path=<worktree>`),
- `jetbrains` (`idea <worktree>` / `rustrover <worktree>` / `goland <worktree>` + clipboard prompt)
is a single small struct (or a single `.lua` file) registered in `LauncherRegistry`.

---

## 6. Clipboard helper (`crates/vett-launch/src/clipboard.rs`)

Because multiple GUI/IDE launchers need reliable clipboard prompt delivery:
- Pure command selection (`clipboard_argv` testable without OS side effects):
  - macOS (`cfg(target_os = "macos")`): `pbcopy`
  - Linux/BSD: if `WAYLAND_DISPLAY` is set and `wl-copy` is on `PATH` -> `wl-copy`; else if `xclip` on `PATH` -> `xclip -selection clipboard`; else if `xsel` on `PATH` -> `xsel --clipboard --input`; else `Err(ClipboardError::NotFound)`
- `copy(text)` writes `text` to stdin of the chosen tool and checks exit status.
- On failure (e.g. headless SSH session with no clipboard), `vscode-claude` / `vscode-codex` writes the prompt to `<data_dir>/launchers/<task>-prompt.md` and returns a visible warning with that path — never silently dropping the prompt.

---

## 7. Generic Session Detection & Worktree Map

### 7.1 Core & API model changes

`crates/vett-core/src/agent.rs`:
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProcess {
    pub pid: u32,
    pub parent: Option<u32>,
    pub started: Timestamp,
    /// Working directory (or mapped workspace path) of the session.
    pub cwd: PathBuf,
    /// The task slug from `VETT_TASK`, when vett launched it.
    pub vett_task: Option<String>,
    /// Which launcher / agent kind owns this session (e.g. "claude", "codex",
    /// "vscode-claude", "vscode-codex", or a Lua launcher name).
    #[serde(default = "default_launcher")]
    pub launcher: String,
    /// Optional short status string (e.g. from a Lua launcher's `status(session)` hook).
    #[serde(default)]
    pub status: Option<String>,
}
```
(`default_launcher()` returns `"claude"` for backwards compatibility with any serialized fixtures.)

`crates/vett-api/src/dto.rs`:
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDto {
    pub pid: u32,
    pub started: String,
    #[serde(default)]
    pub vett_task: Option<String>,
    #[serde(default = "default_launcher")]
    pub launcher: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}
```

### 7.2 Pluggable `ProcessMatcher` in `vett-system`

Replace the hardcoded `is_claude()` in `crates/adapters/vett-system/src/processes.rs` with a composable list of `ProcessMatcher` rules:
1. **`claude`**: `name == "claude"`, or `name == "node"` with arg basename `"claude"` or suffix `"claude-code/cli.js"`.
2. **`codex`**: `name == "codex"`, or `name == "node"` with arg basename `"codex"` or suffix `"@openai/codex/bin/codex.js"` / `"codex/bin/codex.js"`.
3. **IDE / Extension Host detection (`vscode-claude`, `vscode-codex`, `vscode`)**:
   - VS Code spawns Electron renderer / extensionHost processes whose `cmd` contains `--folder-uri=file://<worktree>` or positional workspace folder paths, OR child extension processes (e.g. Claude Code extension spawns a `claude` / `node ... claude-code` child process; Codex extension spawns a `codex` / `codex-app-server` child process!).
   - **Important insight**:
     - When VS Code's Claude Code extension runs an active agent, it spawns `claude` (or `node ... claude-code`) with `cwd = <worktree>` and an ancestor named `Code` / `code` / `Electron` / `Cursor` (or `--type=extensionHost`). By checking ancestor process names (`is_vscode_ancestor`), we can tag that child session as `launcher = "vscode-claude"` instead of plain `"claude"`!
     - Similarly, when VS Code's Codex extension runs its `codex` backend / app-server with an ancestor in VS Code (or `cwd` in the worktree), we tag it as `launcher = "vscode-codex"`!
     - And for an idle open VS Code window on a worktree (even before a prompt is submitted, or when detected via `--folder-uri` / workspace path in `cmd` or `cwd`), we can optionally detect open VS Code workspace processes or delegate to a `SessionDetector` hook (including Lua `detect()`).
   - Ancestor deduplication (`has_matching_ancestor`) stays scoped so a session doesn't double-count its own sub-processes, while still allowing VS Code's extension host -> agent child relationship to resolve cleanly to the agent session.

### 7.3 Lua `detect()` & `status()` integration in `WorktreeService` (daemon-side)

When Lua launchers exist (Phase 4 / `#22`):
- `Processes::agents()` remains the OS process scan, OR `WorktreeService::scan` combines `Processes::agents()` with any active `SessionDetector`s (such as trusted Lua launchers' `detect()` hooks).
- Deduplication rule: if both the OS matcher and a Lua `detect()` return the same `pid`, the Lua launcher's entry (if configured/trusted) enriches or overrides the `launcher` and `status` fields rather than showing duplicates.
- Any error in a single detector becomes a warning (mirroring `agents_error`), never breaking the worktree map.

### 7.4 Formatting in CLI & TUI

- `crates/vett-cli/src/output.rs` (`agents_cell`):
  Format each agent using `a.launcher` instead of hardcoded `"claude"`:
  `codex 12345 (2h, task fix-login)`, `vscode-codex 45678 (5m, busy)`, etc.
- `crates/vett-tui/src/views/worktrees.rs`:
  Display the launcher badge/name next to the age/task (e.g. `● 1 codex vett (12m)`, `● 1 vscode-claude (3m)`).

---

## 8. CLI, Config, Settings, API, and TUI Surface

### 8.1 CLI (`crates/vett-cli`)
- `vett task launch <task> [--via <launcher>] ...`
- `vett task new ... --launch [--via <launcher>] ...`
- `vett worktree launch <path|task> [--via <launcher>] [--yes]`
- `vett launcher list [--json]` — lists all registered launchers (built-in + Lua), their source (`builtin` / `user` / `project` / `local`), trust status (for Lua), availability on this machine (`available: true/false`, reason if missing), and capabilities (`prompt_delivery`, `supports_mode`, `headless: false`).
- Keep `--agent` working for backwards compatibility / `#23`:
  - `--agent` continues to mean the underlying coding agent (`claude`, `codex` when `#23` lands); `--via` selects the interactive launcher (`claude`, `codex`, `vscode-claude`, `vscode-codex`, or a Lua launcher name).
  - If `--via` is omitted, resolve:
    1. `agent.launch.launcher` setting (project -> global -> default `"claude"`),
    2. or if `--agent <name>` was explicitly passed and `--via` wasn't, default to the matching CLI launcher `<name>` (e.g. `--agent codex` -> `--via codex`).
  - If both `--via` and `--agent` conflict (e.g. `--via vscode-codex --agent claude`), return `ErrorCode::Usage` clearly.

### 8.2 Settings & Config
- New layered settings in `crates/vett-core/src/settings.rs`:
  - `agent.launch.launcher` (`Kind::Text`, default `"claude"`, section `Agents`): "Default launcher for `vett task launch` and `vett worktree launch` (e.g. claude, codex, vscode-claude, vscode-codex, or a Lua launcher)".
  - `apps.vscode` (`Kind::Command`, default `"code"`, section `Apps`): "VS Code CLI command for `vscode-*` launchers".
- New fields in `AgentsConfig` (`crates/vett-daemon/src/config.rs`):
  - `codex: Option<PathBuf>` (alongside `claude: Option<PathBuf>`): path or binary name for Codex CLI (default `"codex"`).
- `TaskLaunchedReq` (`crates/vett-api/src/dto.rs`):
  - Add `#[serde(default)] pub launcher: Option<String>` (defaulting to `"claude"` on older clients) while keeping `terminal` (set to the launcher target, e.g. `"kitty"` or `"vscode (openai.chatgpt)"`) so existing daemon DB/event payloads remain backwards-compatible!

### 8.3 TUI (`crates/vett-tui`)
- Launch form (`crates/vett-tui/src/views/launch.rs`):
  - Add `Field::Launcher` (or cycle with key `L` / left-right on the Launcher row) initialized from `agent.launch.launcher`.
  - When a non-CLI launcher is chosen (where `supports_mode == false` / `supports_effort == false`), gray out or mark Mode/Effort as `(managed by IDE)` so the user knows upfront!
- Worktrees tab (`crates/vett-tui/src/views/worktrees.rs`):
  - Show `a.launcher` in the Agents column, and allow `l` on a non-task worktree to launch using the configured default launcher (or open a quick launcher picker).

---

## 9. Lua Launcher API & Sandbox Contract (#28 + #22)

When the Lua runtime (`mlua`, Lua 5.4 vendored) is wired in (either with `#22` or as a `vett-launch-lua` / `vett-script-lua` adapter implementing `Launcher` + `SessionDetector`):

### 9.1 Discovery & Trust
Follows `2026-12-07-vett-lua-workflows-design.md` §2:
- **User**: `<config_dir>/launchers/<name>.lua` — trusted.
- **Project**: `<registered_clone>/.vett/launchers/<name>.lua` — hash-pinned approval required (`vett launcher trust <name>`). Untrusted project launchers refuse to execute with `ErrorCode::Refused` and a hint telling the user the exact trust command.
- **Local**: `<registered_clone>/.vett/launchers.local/<name>.lua` (excluded via `.git/info/exclude`, never git-tracked) — hash-pinned approval required.
- Safe file reading via `SelectionFiles`-style checks (no symlink escapes, size cap, no hidden characters).

### 9.2 Script Structure
A Lua launcher returns a table describing itself and its hooks:

```lua
return {
  name = "cursor-claude",
  description = "Open worktree in Cursor with Claude Code",
  capabilities = {
    prompt_delivery = "clipboard", -- "cli" | "deep_link" | "clipboard" | "none"
    supports_mode = false,
    supports_effort = false,
    supports_model = false,
    supports_persona = true,
  },

  -- Required: open the worktree for `task`.
  -- `task` = { slug, name, worktree, branch, base, project, prompt, full_prompt,
  --            persona, mode, effort, model, attached = { ... } }
  -- Returns `{ ok = true, target = "...", pid = 1234, prompt_delivery = "clipboard", warnings = {} }`
  -- or errors / returns `{ ok = false, error = "...", hint = "..." }`.
  launch = function(task)
    vett.exec("cursor", { task.worktree })
    if task.full_prompt ~= "" then
      vett.clipboard.set(task.full_prompt)
    end
    vett.open_url("cursor://anthropic.claude-code/open")
    return { target = "cursor", prompt_delivery = "clipboard" }
  end,

  -- Optional: inspect snapshot of running OS processes `procs` and return matching sessions.
  -- `procs` = { { pid, parent, name, cmd, cwd, started, env_task }, ... }
  -- Returns `{ { pid = p.pid, cwd = p.cwd, vett_task = p.env_task, status = "busy" }, ... }`
  detect = function(procs)
    ...
  end,

  -- Optional: enrich a detected session with status text.
  status = function(session)
    return "active"
  end,
}
```

### 9.3 Host Sandbox for Lua Launchers
- Restricted Lua 5.4 stdlib (`io`, `os.execute`, `debug`, `package.loadlib` removed).
- CPU instruction budget and memory limit per `launch()` / `detect()` call.
- Controlled `vett.*` host functions exposed only to trusted launchers:
  - `vett.exec(program, args, opts?)` — spawns without shell interpolation (returns pid or exit error),
  - `vett.spawn_detached(program, args, cwd)` — detached GUI/terminal spawn,
  - `vett.open_url(url)` — uses `apps.browser` / OS opener,
  - `vett.clipboard.set(text)` — uses `clipboard::copy`,
  - `vett.which(program)` — checks `PATH`,
  - `vett.platform()` — `"macos"` | `"linux"`,
  - `vett.log(level, msg)`.
- Any Lua runtime error, timeout, or missing dependency surfaces as a structured `LaunchError` (`ErrorCode::DependencyMissing` / `ErrorCode::Invalid` / `ErrorCode::Refused`) — **never a silent no-op**.

---

## 10. Open Questions to Confirm Before Coding

1. **Lua runtime timing (`mlua`)**: Should Phase 1–3 land the generic Rust `Launcher` trait/registry + `claude` + `codex` + `vscode-claude` + `vscode-codex` + generic worktree map first (with Lua launchers as Phase 4 once `#22` lands), or should Phase 4 embed `mlua` specifically for launchers immediately without waiting on `#22`?
2. **VS Code window reuse**: Should `vscode-claude` and `vscode-codex` run `code <worktree>` (lets VS Code focus an existing window for that worktree or open one) or `code --new-window <worktree>`?
3. **`codex` CLI effort/mode flags**: Confirm target Codex CLI version flags (modern `codex` uses `-c model_reasoning_effort=...`, `--ask-for-approval`, `--sandbox`, `--full-auto`, `--dangerously-bypass-approvals-and-sandbox`). We should verify against the locally installed `codex` binary (`codex --help`) during implementation if present.
