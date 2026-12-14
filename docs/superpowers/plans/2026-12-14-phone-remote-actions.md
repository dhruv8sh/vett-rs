# Phone remote actions and notifications Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** From the paired phone, start reviews and launch Claude Code sessions (window or background) on the PC, and receive vett notifications on the phone, including in the background.

**Architecture:** The daemon gains a launch route that does on the PC what `vett task launch` does today (window), or runs `claude -p` headless with a log (background). A new device scope `launch` gates everything that starts processes. `NotifyService` emits a `notification.sent` event whenever it delivers, so the phone reuses the desktop rules over the existing replayable event stream. On Android a small Java foreground service keeps a native event loop running and posts notifications.

**Tech Stack:** Rust (axum daemon, vett-core services, vett-launch, egui mobile app), Java (one Android `Service`, compiled with javac + d8 in `packaging/android/build-apk.sh`).

**Spec:** `docs/superpowers/specs/2026-12-14-phone-remote-actions-design.md`

## Global Constraints

- Everything runs on the PC; the phone only calls the daemon.
- No third-party push; events travel only over the device TLS listener.
- Routes that start processes are reachable from a device only with scope `launch` (new; opt-in at pairing with `vett device pair --launch`). Deviation from the spec's "paired devices": a stolen phone with `write` must not be able to run commands on the PC.
- Every launch from a device is recorded with `origin = "device:<name>"` and raises a desktop notification.
- Setting `notify.phone` (bool, default true) controls `notification.sent`.
- Rust builds/tests through `justrust`; Linux and macOS portable (window launch uses vett-launch's existing terminal detection).

---

### Task 1: Device scope `launch` and the gate

**Files:** Modify `crates/vett-daemon/src/devices/store.rs` (Scope), `devices/gate.rs`, `devices/service.rs` (insert `DeviceOrigin` extension, refusal text), `crates/vett-cli/src/cli.rs` + `commands/device.rs` (`--launch` implies `--write`), `crates/vett-api` (`DevicePairingReq.scope`).

**Interfaces — Produces:**
- `Scope::Launch` (serde `"launch"`), ordered `Read < Write < Launch`; `Scope::allows(self, needed: Scope) -> bool`.
- `pub struct DeviceOrigin { pub name: String }` request extension, present on every request that came through the device listener.

- [ ] Tests in `gate.rs`: `launch` scope may `POST /v1/reviews/start`, `POST /v1/tasks/{id}/launch`, `GET /v1/sessions[/..]`; `write` scope may not; `read` may `GET /v1/sessions` (reading a log starts nothing).
- [ ] Implement; run `justrust test -p vett-daemon gate`; commit.

### Task 2: Core events and phone notifications

**Files:** `crates/vett-core/src/event.rs`, `notify.rs`, `services/notify.rs`, `settings` registry (`notify.phone`).

**Produces:** `EventKind::{SessionStarted, SessionFinished, NotificationSent}` (`session.started`, `session.finished`, `notification.sent`). Payload of `notification.sent`: `{ "title", "body", "tag", "target": { "kind": "review"|"build"|"task"|"session"|"pr", "id" } | null }`. `notification_for(session.finished)` = "vett: session finished — <task>" (exit status in body); `session.started` with `origin` from a device notifies "vett: session launched from <device>".

- [ ] Test: `NotifyService::on_event` with a fake notifier and `notify.phone` on appends one `notification.sent` per notification sent; off appends none; the `notification.sent` event itself never produces a notification (no loop).
- [ ] Implement `send` → emit after successful notify; commit.

### Task 3: Daemon launch route and background sessions

**Files:** Create `crates/vett-daemon/src/sessions.rs` (registry + runner), `routes/sessions.rs`; modify `routes/tasks.rs` (factor `launch_plan` body into `pub(crate) async fn plan(&AppState, &Task, SelectionRequestDto, &[String]) -> Result<TaskLaunchPlanDto, ApiError>`, add `launch`), `routes/mod.rs`, `state.rs`; `crates/vett-api` (`TaskRemoteLaunchReq { prompt, mode: LaunchKind }`, `LaunchKind::{Window, Background}`, `SessionDto { id, task, project, state, started_at, finished_at, exit_code, origin }`, routes `TASK_LAUNCH`, `SESSIONS`, `SESSION`, `SESSION_LOG`).

**Behavior:**
- `window`: needs a graphical session (`DISPLAY`/`WAYLAND_DISPLAY` on Linux; always on macOS) else `invalid` with hint "use background". Builds `LaunchInput` from the plan (persona, model, effort, mode, issue prepended) and runs the `claude-cli` launcher's `prepare` + `execute` in `spawn_blocking`. Modes that need confirmation (`bypass`) are refused from devices.
- `background`: runs `claude -p` (+ mode/effort/model args) with `VETT_TASK` set, cwd worktree, stdout+stderr to `<data_dir>/sessions/<id>.log`; emits `session.started`, then `session.finished` with exit code. Sessions are kept in memory plus a `sessions.json` index.
- Both record `task.launched` with `launcher` `claude-cli`/`claude-headless` and `origin`.
- `GET /v1/sessions/{id}/log?offset=` same shape as the build log route.

- [ ] Tests with a fake `claude` script (env `VETT_CLAUDE_BIN`-style config used by `LaunchEnv.claude_bin`): background writes the log and emits both events; window without display is refused; bypass from a device refused.
- [ ] Implement; `justrust test -p vett-daemon`; commit.

### Task 4: Phone actions and screens

**Files:** `crates/vett-mobile-app/src/backend.rs` (`Action::StartReview { project, pr }`, `Action::LaunchAgent { task, prompt, background }`), `views.rs`/`ui.rs` (Review button on PR rows, Launch sheet on task detail, Sessions list + log view), `crates/vett-mobile` models for sessions.

- [ ] Backend tests against the fake daemon: each action hits the right route with the right body.
- [ ] UI wired; snapshot updated; commit.

### Task 5: In-app notifications

**Files:** `crates/vett-mobile/src/inbox.rs` (pure): `Inbox::push(event) -> Option<PhoneNotification>`; dedupe by seq; `catch_up(events, now)` collapses events older than 1h into one summary.

- [ ] Unit tests for dedupe, target mapping, summary; banner in the app; commit.

### Task 6: Android foreground service

**Files:** Create `packaging/android/java/dev/vett/mobile/VettService.java`, `Boot.java` not needed; modify `AndroidManifest.xml` (`hasCode=true`, `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_DATA_SYNC`, `POST_NOTIFICATIONS`, `<service android:foregroundServiceType="dataSync">`), `build-apk.sh` (javac against android.jar, d8 → classes.dex, add to APK), `crates/vett-mobile-app/src/android_service.rs` (JNI: `Java_dev_vett_mobile_VettService_nativeRun(env, this, data_dir)` runs the event loop with `Inbox`, calls back `post(title, body, target)` and `status(text)`).

- [ ] `cargo ndk -t arm64-v8a check -p vett-mobile-app`; `build-apk.sh` produces an APK containing `classes.dex`; commit.
- [ ] Manual check on device (not automatable here): noted in PR.
