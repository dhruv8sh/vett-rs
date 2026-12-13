# vett GPUI frontend — plan

Status: plan only. Branch `vett/gpui-frontend`, local only (never pushed).

## Goal

A native desktop window for vett, built with GPUI, that sits beside the TUI as a
second client of the daemon. It does no domain work itself: like `vett-tui`, it
talks to `vett-daemon` over its socket through `vett-client`, and redraws from
the daemon's SSE event stream.

## Architecture

- New crate `crates/vett-gui` (binary `vett-gui`, plus a library for tests).
  Deps: `gpui`, `vett-api`, `vett-client`, `vett-launch`, `tokio`, `anyhow`.
- **Not a default workspace build target.** GPUI pulls a large native tree
  (Metal on macOS, Vulkan/Wayland/X11 on Linux). Keep it in the workspace but
  out of `default-members`, so `justrust check` / CI for the rest stay fast.
  A separate CI job for it is a later decision.
- **Runtime bridge.** `vett-client` is tokio-based; GPUI has its own executor.
  Run a tokio runtime on a background thread; GPUI entities send requests
  through a channel and receive results back via `cx.spawn` +
  `AsyncApp::update`. One `DaemonHandle` global owns this.
- **Events.** One task subscribes to `client.events(Since::Now)` and maps each
  event to an entity refresh (same mapping as `vett-tui/src/refresh.rs`).
- **Reuse, don't fork.** Pure formatting in `vett-tui/src/fmt.rs` (durations,
  status labels, who/hits) is UI-agnostic. Move it into a small shared crate
  (`vett-view`?) or make it public in `vett-tui`, before the GUI copies it.
- `vett gui` subcommand in `vett-cli` that execs `vett-gui` if installed
  (mirrors `vett tui`), so the CLI does not link GPUI.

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
- GPUI `TestAppContext` for entity wiring; `vett-testkit` for a fake daemon.
- `justrust test -p vett-gui`.

## Open questions

- GPUI source: crates.io release vs git pin to zed. Pin a rev either way.
- Does GPUI's license (Apache-2.0) and dep tree pass `deny.toml`? Check in
  milestone 1 before writing views.
- Shared view-model crate now, or after the GUI proves which bits are shared?
- MSRV: GPUI likely needs newer than 1.89; GUI crate may set its own.
