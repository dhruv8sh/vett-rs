# Interactive Launchers

`vett` launches interactive task and worktree sessions through a plug-and-play `Launcher` registry rather than hardcoding a single CLI or terminal emulator.

## Built-in launchers

List all registered launchers and whether their dependencies are present on your machine:

```sh
vett launcher list
```

| Launcher | Target | Prompt delivery | Mode / Effort / Model |
|---|---|---|---|
| `claude` | Terminal window (`apps.terminal`) running `claude` | CLI argument (`-- <prompt>`) | Supported |
| `codex` | Terminal window (`apps.terminal`) running `codex` | CLI argument (`-- <prompt>`) | Supported (`max` maps to `xhigh`) |
| `vscode-claude` | VS Code (`apps.vscode`) + `anthropic.claude-code` (`vscode://anthropic.claude-code/open`) | Deep link (`?prompt=…` passed on `code --open-url`; falls back to clipboard + file if > 8192 bytes) | Ignored with warning (managed by extension UI) |
| `vscode-codex` | VS Code (`apps.vscode`) + `openai.chatgpt` (`vscode://openai.chatgpt/open`) | Clipboard (with file fallback if headless) | Ignored with warning (managed by extension UI) |

If `apps.vscode` points to a VS Code fork (e.g. `cursor`, `code-insiders`, `codium`), the URI scheme adapts automatically (`cursor://`, `vscode-insiders://`, `vscodium://`).

VS Code launchers have two limits worth knowing:

- `code --open-url` takes no folder, so VS Code hands the deep link to its last focused window. vett waits `uri_delay_ms` (1500 ms) after opening the worktree; if the window is slow to open or loses focus, the link (and, for `vscode-claude`, the prompt) lands in another workspace. The launch reports this as a warning.
- `VETT_TASK` is set only on the `code <worktree>` process. When VS Code is already running, that process hands off to the existing instance, so extension-spawned `claude` / `codex` sessions usually lack the variable. They still show under their worktree in the worktree map (which groups agents by working directory), just without the task label.

## Selecting a launcher

Pass `--via <launcher>` to `vett task launch`, `vett task new --launch`, or `vett worktree launch`:

```sh
vett task launch fix-login --via codex
vett task launch fix-login --via vscode-codex -p "Implement token refresh"
vett worktree launch fix-login --via vscode-claude
```

Set a default launcher globally or per project with `agent.launch.launcher`:

```sh
vett config set agent.launch.launcher vscode-codex
vett config set agent.launch.launcher codex --project my-repo
```

In the TUI launch form (`l` on a task), move to the `via` row (`Tab` / `Shift+Tab`) and use `Left`/`Right` to pick a launcher.

## Worktree map detection

`vett worktree list` and the TUI **Worktrees** tab report sessions from all detected launchers (`claude`, `codex`, `vscode-claude`, `vscode-codex`, and open VS Code `--folder-uri` windows), and `vett worktree prune` refuses to remove any worktree that has an active session.

## Limits: headless actions

Interactive launchers open a worktree for human-driven sessions. **Headless actions** — pull request reviews (`vett review`), PR/issue drafting (`vett pr create`, `vett issue draft`), and `--base auto` — still require a headless-capable agent adapter (`claude` today) because they rely on non-interactive execution, structured output, cost/token accounting, and read-only tool sandboxing.
