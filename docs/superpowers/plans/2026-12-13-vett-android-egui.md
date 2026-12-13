# vett Android client (egui) — plan

Status: plan + skeleton. Branch `vett/gpui-frontend-for-android`, local only (never pushed).
Sibling work: `vett/gpui-frontend` (desktop client, `crates/vett-gui`, switching to egui too) is being done
by another agent. This branch must not touch `crates/vett-gui`; shared code is
agreed and moved deliberately (see "Coordination").

## Goal

A phone client for vett: watch tasks, PRs, reviews and CI on the go; approve /
post / cancel a review; get notified. It is a *remote* client of a daemon running
on the dev machine. It never runs agents, worktrees or git on the phone.

## The two hard problems

### 1. Renderer: egui (decided)

GPUI has no Android backend upstream, so the phone UI uses **egui via eframe**,
which runs on Android through `android-activity` (NativeActivity) with the
wgpu or glow backend. The desktop client (`vett/gpui-frontend`) is switching to egui as well, so
the two can share view-models, DTOs *and* egui widgets; only layout (phone
vs. window) and platform glue differ.

Known egui-on-Android gaps to handle: soft keyboard show/hide for text fields,
safe-area insets (status/nav bars), touch-sized widgets and scaling, lifecycle
(surface lost on pause, recreated on resume), and back-button handling.

### 2. The daemon only listens on a peer-uid-checked Unix socket

`vett-daemon` binds a `UnixListener` behind `PeerCheckedListener`, and
`vett-client` talks over `UnixStream`. A phone cannot reach that. This needs a
new, opt-in remote listener, which is a security boundary and gets its own spec
before code:

- Off by default; enabled in daemon config (`[remote] listen = ...`).
- TLS (rustls) with a self-signed cert pinned on the phone at pairing time.
- Pairing: `vett remote pair` prints a QR (address, cert fingerprint, one-time
  code); phone exchanges the code for a per-device token; `vett remote devices`
  lists / revokes.
- Scoped tokens: a read-only scope by default; posting reviews needs a write scope.
- **Reachability (user decision): the phone reaches the daemon over the same
  local network after pairing.** The listener binds a LAN address; pairing
  stores host + port + cert fingerprint; the phone also re-finds the daemon by
  mDNS (`_vett._tcp`) when its DHCP address changes, and verifies the pinned
  cert, so a changed IP never means re-pairing. VPN/tailnet works the same way
  (it is just another network); no relay service in v1.
- `vett-client` grows a transport abstraction (Unix | TCP+TLS) so the same
  typed client serves TUI, desktop GUI and phone. Autostart stays Unix-only.

## Layering

```
vett-api          (pure DTOs, already builds for android)  -- shared
vett-client       (+ Tls transport, behind a feature)       -- shared
vett-mobile       lib: view-models, update(msg) -> effects, formatting
                  no UI toolkit, no I/O; unit-tested on host; builds for android
vett-mobile-app   cdylib: eframe/egui views + android-activity glue;
                  not a default workspace member
```

## Progress

- [x] `vett-mobile`: dashboard model, host tests, android `check`.
- [x] `vett-mobile-app`: eframe 0.38 (same as `vett-gui`), cdylib with
      `android_main` + `vett-mobile-preview` desktop binary (412x892 window),
      touch style (48pt targets, larger text), dashboard on canned data.
- [x] `packaging/android/build-apk.sh`: gradle-free APK (aapt2 + zipalign +
      apksigner, NativeActivity, arm64-v8a, minSdk 26), debug-key signed.
- [x] Kept out of `default-members`.
- [x] Tasks / Pull requests tabs, task and PR detail screens, back stack
      (Android back = winit `BrowserBack`; Escape in the preview), refresh;
      PRs sorted by attention (failing CI/conflict, changes requested, rest,
      drafts). Badge text/tone in `vett_mobile::badges`, tested on host.
- [x] App data sources: `--demo` canned data, or the local daemon over the
      socket via `vett-client` (preview default; never autostarts). Daemon
      events trigger a refresh. Tested against a fake daemon.
- [x] Reconnect with backoff (1s doubling to 30s, reset on success; pull to
      refresh while offline retries now). One outage = one retry, however
      many requests failed.
- [x] `vett-client` `remote` feature: `Client::remote(RemoteEndpoint)`,
      TLS 1.3 (rustls + ring, Android-friendly) pinned to the paired cert's
      SHA-256, `Authorization: Bearer`, token never in `Debug`. Off by
      default, so CLI/TUI builds are unchanged. Loopback TLS tests: right
      cert works, wrong cert refused before any request, nothing listening.
- [ ] Daemon side of the spec (cert, listener, allowlist router, tokens,
      pairing CLI) — next; largest review surface.
- [x] Remote-access spec: `docs/superpowers/specs/2026-12-13-vett-remote-pairing-design.md`.
- [ ] Run on a device/emulator: none on this machine yet (no system image).
      To try: `packaging/android/build-apk.sh && adb install -r target/android/vett-mobile-debug.apk`.

Defaults taken while the user was away (revisit any time):
- v1 is **read-only** from the phone; write actions stay milestone 5.
- No relay: same LAN (or a VPN the user runs) only.

## TUI parity (user request: everything the TUI does)

Views mirror `vett-tui`'s `ViewId`. Reading is done for all eight; actions
follow, most used first. Actions that change things need the device `review`
(or a broader write) scope on the daemon, so each one lands together with its
scope in the device router's allowlist.

| TUI view | Read on phone | Actions still to do |
|---|---|---|
| Dashboard | ✔ stat tiles, "needs you", daemon status | costs, GitHub budget |
| Reviews | ✔ list (drafted first), draft, comments | start, edit draft, post, cancel, delete, log |
| PRs | ✔ list (attention first), CI, failing checks | review requests list, draft/ready, merge, labels, milestone |
| Builds | ✔ list, detail | log tail, cancel, rerun |
| Tasks | ✔ list, detail | new task, priority, status, abandon, PR draft |
| Milestones | ✔ progress, due, P0/P1 | items, create/close/roll, release notes |
| Worktrees | ✔ agents, dirty, unpushed, suggestions | prune, gc |
| Settings | ✔ grouped values and sources | set / unset |

Not on the phone (they act on the dev machine's desktop, not a remote view):
launching an agent session in a terminal or VS Code, opening a worktree in an
editor. The phone can show that a session runs (Worktrees: agents).

Look and feel: Phosphor icons (`egui-phosphor`, MIT/Apache; filled for the
active tab), dark theme, one indigo accent, rounded cards with a status
stripe, tinted status pills with tone icons, a summary banner on the
dashboard, bottom navigation (Home, Reviews, PRs, Tasks, More), project picker
and "More" as bottom sheets. `snapshots` test renders every view at 412x892
(`VETT_SNAPSHOT_DIR=... cargo test -p vett-mobile-app snapshots -- --ignored`);
a glyph test keeps every symbol drawable by the bundled fonts.

## Milestones

0. **Spikes.** (a) eframe hello-world APK on an emulator via `cargo ndk` +
   gradle (soft keyboard, rotate, pause/resume). (b) `vett-client` transport
   trait, still Unix-only, no behavior change. Write the remote-access spec.
1. **View-model skeleton** (started on this branch): `vett-mobile` lib on
   `vett-api` DTOs; dashboard model; host unit tests; `cargo ndk -t arm64-v8a
   check -p vett-mobile` passes.
2. **Remote listener** in the daemon per the spec: TLS, pairing, tokens, scopes,
   tests with `vett-testkit`. Biggest review surface; separate PR.
3. **App shell**: `vett-mobile-app`, APK via `cargo ndk` + gradle wrapper in
   `packaging/android/`; pairing screen; connect + show projects.
4. **Read views**: tasks, PRs (CI status), reviews (draft markdown, findings),
   live via SSE with reconnect/backoff (mobile networks drop).
5. **Write actions**: start / post / cancel review, behind the write scope,
   with confirmation.
6. **Notifications**: foreground-service SSE or polling; Android notification
   on review-ready / CI-failed. (No FCM in v1: no Google dependency.)
7. **Polish**: touch targets, dark theme, back-gesture navigation, release
   signing notes.

## Coordination with the desktop branch

- Formatting in `vett-tui/src/fmt.rs` is wanted by TUI, desktop and phone. The
  desktop plan proposes a shared `vett-view` crate. Do not create it here;
  until it lands, `vett-mobile` keeps its few helpers private and small.
- Both clients are egui now: pin the same `egui`/`eframe` version in
  `[workspace.dependencies]`, and agree on one shared crate (e.g. `vett-view`)
  for view-models + reusable egui widgets (task row, PR/CI badge, review
  markdown). Whichever branch lands first creates it; the other rebases onto it.
  `vett-mobile`'s dashboard model is a candidate to move there.
- The `vett-client` transport change benefits both; land it as its own PR.

## Testing

- `justrust test -p vett-mobile` on host: pure models, no device.
- `cargo ndk -t arm64-v8a check -p vett-mobile` for the android target.
- Emulator smoke test for the app shell (manual until CI has an emulator).
- Daemon remote listener: integration tests over loopback TLS.

## Open questions (for the user)

- **`cargo deny check licenses` fails** on `epaint_default_fonts` (egui's
  bundled fonts: `OFL-1.1`, `Ubuntu-font-1.0`). Affects `vett-gui` too. Options:
  a `[[licenses.exceptions]]` entry for that one crate, or drop the
  `default_fonts` feature and load Android system fonts instead. Not changed
  without the user.

- Write actions from the phone at all in v1, or read-only first?
- Is a relay (off-LAN reach without VPN) ever in scope?
- iOS is not planned; eframe could cover it later with the same view-models.

## Actions, search, build log (2026-12-13)

- Actions, each behind a confirmation sheet with a result toast: post or
  discard a drafted review, cancel a running review, cancel or rerun a
  build, set a task's priority and status. They run against the local
  daemon in the desktop preview; on a phone they need the device listener
  and a write scope (still open: one scope, or reviews separate).
- Search box on every list view (settings included); counts on the
  dashboard ignore it.
- Build log screen, polled every 1.5s while running, keeping the last
  256 KiB.
- Pull to refresh.
- Lists are sorted once when they load; views only filter per frame.
- `packaging/android/build-apk.sh --release` uses `[profile.mobile]`
  (opt-level s, fat LTO, one codegen unit, stripped) and compressed
  libraries: 5.3 MB APK (debug: 15 MB).

## Matching the desktop client (vett-gui, PR #158)

Asked its agent and followed its answer:
- Palette, near-white accent, dark rail, 1.2 px outlines on idle controls
  and 28 pt headings, all from crates/vett-gui/src/theme.rs.
- Markdown through `egui_commonmark` 0.27 (`widgets::md`, same as desktop).
- deny.toml allows BSL-1.0, OFL-1.1 and Ubuntu-font-1.0, the same entries as
  its commit ac32a58 (a trivial conflict is expected on merge).
- Not done: hosting vett-tui's engine as desktop does. The `pub` items it
  relies on (spawn_effect, sse_loop, list_rows, ...) exist only on that
  branch, and the engine expects a local socket and terminal sessions.
  Revisit after #158 merges; vett-mobile's view model stays until then.
- Shared widgets: no vett-egui crate yet; extracting one is the user's call.

## System bars and cutouts (checked on a phone, Android 17)

Android enforces edge to edge, so the app draws under the status bar,
navigation/gesture bar and cutouts. `Insets` (lib.rs) are read every frame
from the activity's content rect, on all four sides, and pad the top bar,
bottom navigation, side margins, bottom sheets and toasts; rotation follows
without a restart. If nothing is reported, 24 dp top and 16 dp bottom are
used. The manifest's NoActionBar theme matters: without it the content rect
also leaves room for a title bar nothing draws (a doubled top gap).
