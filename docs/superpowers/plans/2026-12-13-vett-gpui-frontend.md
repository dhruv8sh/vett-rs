# vett desktop frontend (egui) — plan

Status: in progress. Branch `vett/gpui-frontend`, local only (never pushed).

## Goal

A native desktop window for vett, built with egui/eframe (GPUI was tried first:
its crates.io release needs Rust 1.100 and does not build on stable), that sits beside the TUI as a
second client of the daemon. It does no domain work itself: like `vett-tui`, it
talks to `vett-daemon` over its socket through `vett-client`, and redraws from
the daemon's SSE event stream.

## Architecture

- New crate `crates/vett-gui` (binary `vett-gui`, plus a library for tests).
  Deps: `eframe`, `vett-api`, `vett-client`, `vett-launch`, `tokio`, `anyhow`.
- **Not a default workspace build target.** eframe pulls winit, glow and
  Wayland/X11. Keep it in the workspace but
  out of `default-members`, so `justrust check` / CI for the rest stay fast.
  A separate CI job for it is a later decision.
- **Runtime bridge.** `vett-client` is tokio-based; egui repaints on the main
  thread. A tokio runtime runs on background threads; each reply comes back
  as a `Msg` on a channel and calls `request_repaint`. `App` drains it each
  frame.
- **Events.** One task subscribes to `client.events(Since::Now)` and maps each
  event to an entity refresh (same mapping as `vett-tui/src/refresh.rs`).
- **Reuse, don't fork.** Pure formatting in `vett-tui/src/fmt.rs` (durations,
  status labels, who/hits) is UI-agnostic. Move it into a small shared crate
  (`vett-view`?) or make it public in `vett-tui`, before the GUI copies it.
- `vett gui` subcommand in `vett-cli` that execs `vett-gui` if installed
  (mirrors `vett tui`), so the CLI does not link eframe.

## Milestones

1. **Skeleton** — crate, window opens, connects to daemon (autostart), shows
   daemon version + project list. Error state when the daemon is unreachable.
2. **Dashboard** — project switcher, tasks list, live via SSE.
3. **PRs & reviews** — PR list, review list, review detail (draft markdown,
   findings), actions: start / post / cancel review.
4. **Tasks** — new task, launch session (via `vett-launch`), worktrees view.
5. **Milestones, builds, settings** — parity with remaining TUI views.
6. **Polish** — keybindings matching the TUI, theme (light/dark), packaging
   (`dist` / `packaging/`), Linux + macOS verification.

Each milestone is its own commit series on this branch; ordering follows the
most-used TUI views first.

## Testing

- Keep view state in plain structs with update functions, tested without a
  window (as `vett-tui`'s `msg`/`effect` split does).
- `egui_kittest` for widget tests; `vett-testkit` for a fake daemon.
- `justrust test -p vett-gui`.

## Open questions

- Does eframe's dep tree pass `deny.toml`?
- Shared view-model crate now, or after the GUI proves which bits are shared?
- A mobile egui frontend is being planned on another branch: share a view crate with it.

## Progress

- [x] Milestone 1 skeleton, plus the start of 2: status bar (daemon version,
  pid, socket), projects sidebar, tasks grid coloured by status, live event
  console. Devtools look: near-black panels, monospace throughout.
- [x] Reviews tab (state, PR, verdict, author), inspector panel for the
  selected task or review (fields, draft comments by severity, raw JSON),
  post (behind a confirm dialog, guarded by the shown draft) and
  cancel/discard. Filter box, `j`/`k`/`1`/`2`/`/`/`r`/`esc` keys.
- [x] `vett gui` opens `vett-gui` from beside vett or PATH.
- [x] Parity with the TUI by hosting it: the GUI runs `vett_tui::app::App`,
  `step` and `runtime::spawn_effect` (now public), so every view, dialog,
  form and key works as in the TUI. The current view is the TUI's own frame,
  painted cell by cell in the GUI font and palette (box drawing as real
  rounded lines), with keys, clicks, hover and the wheel passed through.
  Native top bar, view sidebar with counts, focus bar. The earlier native
  tasks/reviews tables were replaced by this.
- [x] Design pass after Qccom (an Apache-2.0 egui app; ideas only, no code):
  layered backgrounds and hairlines, cyan accent for focus, Inter/Noto Sans
  for the interface and JetBrains Mono for content, icon activity bar,
  collapsible sidebar (Ctrl+B) with daemon stats, command palette
  (Ctrl+Shift+P / Ctrl+K), toasts from the app's status messages, shadowed
  popups.
- [x] Native component views for Dashboard, Reviews, PRs, Builds, Tasks,
  Milestones and Worktrees: tables (`egui_extras`), an inspector with action
  buttons, stat tiles, progress bars, log panes. Rows come from the TUI's
  own lists; a click moves the TUI cursor; buttons press the TUI's keys or
  run its effects. A "Classic view" toggle shows the TUI drawing.
- [x] GitHub-style filters on every list: a query field (`is:open
  label:bug -author:bot no:label sort:updated-asc "quoted words"`) plus
  dropdowns per qualifier, listing the values present with counts, and a
  sort menu; ticking edits the query text.
- [x] Native dialogs: launch form (prompt, profile/persona picker, model,
  effort, permission mode, launcher, context files and file picker, the
  confirm and bypass steps), review start, new task, PR/issue author (body
  edited in the window, no terminal editor), milestone input, confirms,
  pickers, notices, label/project checklists, help. Each edits the TUI's
  dialog state and submits by pressing the TUI's key.
- [x] Settings native: scope picker, sections, search, a control per kind (toggle, choice, number, text, command, file list), reset to inherited.
- [x] Markdown rendering (egui_commonmark) for review drafts, milestone descriptions and the PR/issue body (Write / Preview).
- [x] TUI boxes painted as rounded cards with a header strip (accent when
  the pane has focus).
- [x] Terminal dock: launched agent sessions and "open shell" run in the
  window on a pty (`portable-pty` + `vt100`) instead of a terminal window,
  via `vett_tui::Options::embed` (the TUI passes `None`). Tabs, focus ring,
  scrollback, copy, maximise, Ctrl+` toggle, new shells. Mouse selection
  (drag, double-click a word), Ctrl+Shift+C or right-click to copy, Ctrl+C
  copies a selection else interrupts, Ctrl+Shift+V pastes.
- [ ] Terminal-bound effects: `Suspend`/`Edit` run detached, so a
  terminal-only `apps.editor` cannot work from the window yet.
