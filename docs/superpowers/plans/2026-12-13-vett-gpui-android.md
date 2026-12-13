# vett GPUI frontend for Android — plan

Status: plan + skeleton. Branch `vett/gpui-frontend-for-android`, local only (never pushed).
Sibling work: `vett/gpui-frontend` (desktop GPUI, `crates/vett-gui`) is being done
by another agent. This branch must not touch `crates/vett-gui`; shared code is
agreed and moved deliberately (see "Coordination").

## Goal

A phone client for vett: watch tasks, PRs, reviews and CI on the go; approve /
post / cancel a review; get notified. It is a *remote* client of a daemon running
on the dev machine. It never runs agents, worktrees or git on the phone.

## The two hard problems

### 1. GPUI has no Android backend upstream

Zed's GPUI ships macOS (Metal), Linux (Wayland/X11 + Vulkan via blade) and
Windows platforms. There is no `android` platform module. Options:

| Option | Cost | Risk |
|---|---|---|
| A. Write a GPUI `Platform` for Android (NativeActivity / `android-activity`, blade-graphics Vulkan surface from `ANativeWindow`, text via `cosmic-text` as on Linux, input from `android-activity` events) | Large; maintain a fork/patch of zed's `gpui` | High: GPUI internals change often, no upstream review |
| B. Track a community Android port of GPUI, if one is viable at spike time | Medium | Depends on someone else's fork |
| C. Keep the view-model shared, render Android with a different Rust UI (egui/slint/dioxus-native) | Small–medium | Not GPUI; diverges from desktop look |

**Decision gate (milestone 0):** a spike that gets *one GPUI window with text*
on an emulator via option A or B. If it is not reached in a bounded time-box,
stop and ask the user before falling back to C. Nothing else depends on
the renderer, because of the layering below.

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
                  no GPUI, no I/O; unit-tested on host; builds for android
vett-mobile-app   cdylib: GPUI views + android glue (NativeActivity), gated
                  behind milestone 0; never a default workspace member
```

## Milestones

0. **Spikes (gate).** (a) GPUI-on-Android window spike, outside the workspace.
   (b) `vett-client` transport trait, still Unix-only, no behavior change.
   Write the remote-access spec.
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

## Coordination with the desktop GPUI branch

- Formatting in `vett-tui/src/fmt.rs` is wanted by TUI, desktop and phone. The
  desktop plan proposes a shared `vett-view` crate. Do not create it here;
  until it lands, `vett-mobile` keeps its few helpers private and small.
- Pin the *same* GPUI rev as `vett-gui` once milestone 0 settles the source.
- The `vett-client` transport change benefits both; land it as its own PR.

## Testing

- `justrust test -p vett-mobile` on host: pure models, no device.
- `cargo ndk -t arm64-v8a check -p vett-mobile` for the android target.
- Emulator smoke test for the app shell (manual until CI has an emulator).
- Daemon remote listener: integration tests over loopback TLS.

## Open questions (for the user)

- Accept maintaining a GPUI Android platform fork (option A)?
- Write actions from the phone at all in v1, or read-only first?
- Is a relay (off-LAN reach without VPN) ever in scope?
- No macOS/iOS mobile target planned; iOS would be a separate GPUI question.
