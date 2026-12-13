# vett remote access for paired devices — design

Status: draft spec, not implemented. Branch `vett/gpui-frontend-for-android`.
Driver: the Android client (`docs/superpowers/plans/2026-12-13-vett-android-egui.md`).

## Problem

The daemon serves its API only on a Unix socket under a private directory, and
accepts only peers with the daemon's uid (`PeerCheckedListener`). That is the
whole security model today: *anyone who can reach the socket is the user*.
A phone on the same Wi-Fi must reach the daemon after pairing, without
weakening that model for local clients.

## Requirements (user decisions)

- Reach over the **same local network after pairing**. VPN/tailnet works the
  same way (just another network). No relay in v1.
- v1 phone is **read-only**; write actions come later behind a separate scope.

## Non-goals

- Internet exposure, port forwarding, relays, push via FCM.
- Remote access for the CLI/TUI (they stay on the socket).
- Multi-user daemons.

## Design

Naming: `[remote.NAME]` and "remote" already mean SSH build machines in
vett, so this feature is **devices**: `[devices]` config, `vett device ...`
commands, `/v1/devices/...` routes.

### 1. A second, separate listener

- Off by default. Enabled with `vett device enable` (writes
  `[devices] enabled = true`, `listen = "0.0.0.0:7643"` in daemon config).
  `vett device disable` turns it off and closes the port.
- It serves a **separate axum router** built from an explicit allowlist of
  routes (see 4). It never mounts `routes::app` as a whole, so a new daemon
  route is unreachable remotely until someone adds it on purpose.
- The Unix socket and `PeerCheckedListener` are unchanged.

### 2. TLS with a pinned self-signed certificate

- On first enable, the daemon makes an ECDSA P-256 key and self-signed cert
  (`rcgen`), stored in the state dir with 0600 permissions. Served with
  `rustls` (no OpenSSL; fits `deny.toml`).
- The phone pins the cert's SHA-256 fingerprint at pairing and rejects any
  other cert, so no CA and no hostname check are needed; a changed IP is fine.
- `vett device rotate-cert` makes a new cert; paired devices must re-pair
  (shown clearly in the app as "daemon identity changed").

### 3. Pairing

1. User runs `vett device pair [--name "Pixel"]` on the dev machine.
2. The daemon creates a **one-time pairing code**: 128 bits of randomness,
   valid 5 minutes, single use, kept in memory only.
3. The CLI prints a QR code (and a text form) holding
   `vett://pair?host=<lan-ip>&port=<p>&fp=<sha256>&code=<code>`.
   Several LAN addresses → one QR per address, or the most likely one first.
4. The phone scans it, opens TLS pinned to `fp`, and `POST /v1/devices/pair`
   with `{code, device_name}`.
5. The daemon checks the code (constant-time compare), burns it, and returns a
   **device token** (256 bits, random). It stores only a hash of the token
   (SHA-256; tokens are high-entropy so no slow hash is needed), with device
   id, name, scope, created_at, last_seen.
6. The CLI shows "paired: Pixel (read)" and exits.

Brute force: codes are 128-bit and short-lived; additionally, 5 failed pair
attempts close pairing until the next `vett device pair`.

### 4. Authorization

- Every request on the remote listener needs `Authorization: Bearer <token>`.
  Missing/unknown/revoked → 401 with no hint of which.
- Scopes: `read` (v1 default) and later `review` (start/post/cancel review).
  Route allowlist with the scope each needs:

| Route | Scope |
|---|---|
| `HEALTH`, `STATUS` | read |
| `PROJECTS` (GET) | read |
| tasks list / show (GET) | read |
| `FORGE_PRS`, `FORGE_PRS_STREAM`, `FORGE_ISSUES` (GET) | read |
| reviews list / show (GET) | read |
| `EVENTS` (SSE) | read |
| review start / post / cancel | review (later) |

  Never remote: shutdown, settings, project register/remove, task new/launch,
  merge, labels/milestones writes, worktrees/branches prune/gc, setup.
- Responses are the same DTOs as on the socket; local paths (worktree, root)
  are kept, since the phone only displays them.

### 5. Devices

- `vett device list` lists name, scope, created, last seen, last address.
- `vett device revoke <device>` deletes the token hash; open SSE streams of
  that device are closed at once.
- v1 slice: stored in `<data_dir>/devices/devices.json` (0600, dir 0700) next
  to the cert, holding only token hashes. Moving it into the sqlite store
  behind a `vett-core` port is a follow-up if it needs querying.

### 6. Finding the daemon after the IP changes

- The daemon advertises `_vett._tcp.local` over mDNS while devices are enabled,
  with a TXT record `fp=<first 16 hex of fingerprint>` (no secrets).
- The phone tries the last known address first, then mDNS, and accepts any
  host whose TLS cert matches the pinned fingerprint.
- mDNS crate choice (`mdns-sd`, pure Rust) to be checked against `deny.toml`.

### 7. Client side

- `vett-client` gets a transport enum: `Unix { socket, autostart }` (today) and
  `Remote { addr, fingerprint, token }`. Request/response/SSE code stays shared;
  only `connect()` differs. Autostart is Unix-only.
- The rustls dependency sits behind a `remote` cargo feature so the CLI/TUI
  builds do not grow.
- On Android the token is kept in app-private storage. (Android Keystore
  wrapping is a follow-up; it needs JNI.)

### 8. Abuse and failure cases

- Port open but no token: only 401s; nothing about projects leaks.
- Slow-loris / many connections: limit concurrent remote connections (e.g. 16)
  and set header/idle timeouts.
- Logging: log device id + route, never tokens or codes.
- Daemon not running: the phone shows "offline", retries with backoff. The
  phone cannot autostart the daemon.

## Testing

- Unit: code generation/expiry/single-use, token hashing and lookup, scope
  table (a test fails if a route in `routes::app` is neither allowlisted nor in
  an explicit "never remote" list, so new routes force a decision).
- Integration (`vett-testkit`): loopback TLS, pair → read → revoke → 401;
  wrong fingerprint refused by the client; expired code refused.
- Manual: phone on Wi-Fi, DHCP renew, still connects.

## Rollout

1. `vett-client` transport enum (Unix only), no behavior change. Own PR.
2. Daemon: cert, listener, allowlist router, tokens, pairing, CLI. Own PR.
3. mDNS. Own PR.
4. Android app pairing screen + remote transport.

## Open questions

- Default port: 7643 is arbitrary; any preference?
- Should `vett device enable` bind all interfaces or ask which one?
- Keep paths in remote DTOs, or strip them?
