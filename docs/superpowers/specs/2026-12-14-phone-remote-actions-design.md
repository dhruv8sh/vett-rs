# Phone remote actions and notifications

The phone app is a client of the daemon running on the PC. All work (reviews, agent
sessions, builds) happens on the PC; the phone triggers it and watches it.

## Goals

- Start a review of a PR from the phone.
- Launch a Claude Code session for a task from the phone, choosing per launch:
  - `window`: a terminal window on the PC desktop, same plan the desktop app uses.
  - `background`: a headless session whose output the phone can follow.
- Receive vett notifications on the phone, including while the app is in the background.

## Non-goals

- Running anything on the phone.
- Third-party push (FCM). Events never leave the phone↔PC link.

## Daemon: launching sessions

New route `POST /tasks/{id}/launch` with `LaunchReq { prompt, mode: window | background }`.

- `window`: builds the launch plan (`vett-launch::plan`) with the configured terminal and
  spawns it. If there is no graphical session (no `DISPLAY`/`WAYLAND_DISPLAY` on Linux),
  returns `invalid` with a hint to use `background`.
- `background`: spawns `claude` (argv from `vett-launch::claude_argv`, headless) in the task
  worktree, output to `<data_dir>/sessions/<id>.log`. Tracked as a running session;
  `GET /sessions/{id}/log` streams the log like review and build logs do.
- In both modes the daemon records the launch (`task.launched`), with `origin: device:<name>`
  when it came over the device listener, and raises a desktop notification
  "Session launched from <device>".

The desktop app keeps launching windows itself; it may move to this route later.

## Daemon: authorization

The launch and session-log routes are served on the device TLS listener only to paired
devices (existing proof-bound auth). Unpaired requests get `unauthorized`.

## Phone: actions

`Action` gains `StartReview { project, pr }` and `LaunchAgent { task, prompt, mode }`.
UI: "Review" on PR rows, "Launch agent" on tasks (sheet with prompt and a window/background
toggle), and a session log view for background sessions.

## Notifications

- `NotifyService` stays the single source of rules (settings, quiet periods). Whenever it
  delivers a desktop notification it also emits a `notification` event (title, body,
  target: review/build/task/session id) on the event stream.
- Setting `notify.phone` (default on) controls whether that event is emitted.
- Event IDs are monotonic. The phone reconnects with `since=<last id>`; the daemon replays
  retained events. Events older than one hour are not replayed individually; the daemon
  sends one summary "N updates while away".

## Phone: Android foreground service

- Holds the TLS event stream open; ongoing low-priority notification
  "Connected to vett on <pc>" with a "Disconnect" action; switch in app settings.
- Reconnect with backoff capped at 60s; ongoing notification reads "Reconnecting…".
- Each `notification` event becomes an Android notification; tapping it opens the app on
  the target screen.
- The service is thin: connect, forward events into the app's existing message path.

## Testing

- Daemon: launch route in both modes with a fake spawner and a fake `claude` script;
  unpaired device refused; notification emitted as event; `since` replay and the summary.
- Phone backend (existing fake-daemon style): new actions, reconnect and replay.
- The Android service itself is not unit tested; it holds no logic beyond forwarding.
