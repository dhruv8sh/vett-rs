# Interactive Launchers

`vett` launches interactive task and worktree sessions through a plug-and-play `Launcher` registry rather than hardcoding a single CLI or terminal emulator.

## Built-in launchers

List all registered launchers and whether their dependencies are present on your machine:

```sh
vett launcher list
```

| Launcher | Target | Prompt delivery | Mode / Effort / Model |
|---|---|---|---|
| `claude` | Terminal window (`apps.terminal`) running `claude` | CLI argument (`--prefill <prompt>`) | Supported |
| `codex` | Terminal window (`apps.terminal`) running `codex` | Pasted into its input by the daemon | Supported (`max` maps to `xhigh`) |
| `vscode-claude` | VS Code (`apps.vscode`) + `anthropic.claude-code` (`vscode://anthropic.claude-code/open`) | Deep link (`?prompt=…` passed on `code --open-url`; falls back to clipboard + file if > 8192 bytes) | Ignored with warning (managed by extension UI) |
| `vscode-codex` | VS Code (`apps.vscode`) + `openai.chatgpt` (`vscode://openai.chatgpt/open`) | Clipboard (with file fallback if headless) | Ignored with warning (managed by extension UI) |

The prompt is only filled in: read it, change it, and press Enter to send it. Codex shows a long one
as `[Pasted Content …]`.

A task's session is also told that it works on a vett task: which one, its branch and worktree, and
that its pull request opens with `vett pr create`. Claude Code gets this in its system prompt
(`--append-system-prompt`), the others at the start of the prompt.

In the desktop app `claude` and `codex` run in the window's own terminal, unless the launch form
names another one. Terminals open with the shell of `apps.shell` (`vett config set apps.shell fish`),
else `$SHELL`, else the login shell of your account.

If `apps.vscode` points to a VS Code fork (e.g. `cursor`, `code-insiders`, `codium`), the URI scheme adapts automatically (`cursor://`, `vscode-insiders://`, `vscodium://`).

VS Code launchers have two limits worth knowing:

- `code --open-url` takes no folder, so VS Code hands the deep link to its last focused window. vett waits `uri_delay_ms` (1500 ms) after opening the worktree; if the window is slow to open or loses focus, the link (and, for `vscode-claude`, the prompt) lands in another workspace. The launch reports this as a warning.
- `VETT_TASK` is set only on the `code <worktree>` process. When VS Code is already running, that process hands off to the existing instance, so extension-spawned `claude` / `codex` sessions usually lack the variable. They still show under their worktree in the worktree map (which groups agents by working directory), just without the task label.

## Agents run in the daemon

`claude` and `codex` run in the vett daemon, wherever they were launched: closing the window that
shows one, the desktop app or the terminal UI leaves it running, and opening the desktop app again
shows it. They end when they exit, when they are stopped, or with the daemon. The windows talk to
the daemon over `vett-sessions.sock`, which only your user can open. Plain shells belong to the
window they are in, and the VS Code launchers' sessions to the editor.

```sh
vett session list                # the agents running in the daemon
vett session attach fix-login    # show one here; ctrl+\ leaves it running
vett session stop fix-login      # end it
vett daemon restart --force      # `stop` and `restart` refuse while agents run, unless forced
```

In the desktop app, closing an agent's tab stops the agent, after asking; hiding the terminal or
closing the window does not. An update waits with its restart until no agent runs.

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

To add an agent, see [agents.md](agents.md).
