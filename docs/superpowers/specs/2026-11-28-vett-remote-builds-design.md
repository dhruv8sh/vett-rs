# vett remote builds design

- **Status:** implemented (plan `docs/superpowers/plans/2026-11-28-vett-remote-builds.md`).
  The staged source tree is kept after a build so `vett build fetch` can read it; only the
  job's pid file is removed (step 4 below).
- **Scope:** SSH/rsync remote builds, host configuration, artifact retrieval, local fallback,
  per-host concurrency, and the extension boundary for later runner kinds.

## Intent

`vett build` must let a human choose a configured remote machine without making remote execution
leak into core services or CLI code. A remote build remains a normal `BuildJob`: it has a durable
log, an observable queue state, explicit cancellation, and the same result semantics as a local
build. Remote execution is opt-in: an unconfigured or unavailable host never silently receives
project files.

## Chosen approach

The first implementation is a built-in SSH/rsync adapter, selected through a core port registry.
The registry is deliberately keyed by runner kind, so a later custom runner can implement the
same port without changing the build service, API, client, CLI, or TUI. Only `kind = "ssh"` ships
now; unknown kinds refuse startup with a dependency/configuration error rather than falling back.

This is a hybrid design: SSH has a first-class safe implementation and tests, while the port is
the stable custom-runner hook. We do not add a shell-command runner or a plugin loader in this
scope.

## User-facing contract

- `vett build run [--remote NAME | --local] -- COMMAND` selects a host explicitly. The flags are
  mutually exclusive. Without either, the daemon uses that project's `builds.default_remote`, or
  local when no default exists.
- `vett build fetch BUILD --destination DIR PATH...` copies files or directories from a successful
  remote build to an existing local directory. `PATH...` selects outputs relative to the staged
  source tree after the build and preserves their layout beneath `DIR`. Local builds refuse fetch.
  Paths must be relative, normalized, and remain beneath the source tree; `..`, absolute paths,
  and symlink escapes are refused.
- Every submitted job reports `target` (`local` or `remote:<name>`), plus the remote host name
  when applicable. Logs, cancellation, exit codes, and JSON's one-document rule are unchanged.
- A remote host with `fallback_local = true` retries locally only when staging or connection fails
  before a remote process is started. It never retries an exited remote command, a cancellation,
  or an artifact fetch. The final job records that it ran locally and carries a warning explaining
  the fallback.

## Configuration

Global configuration owns available runners; project configuration may choose only a declared
remote as its default.

```toml
[builds]
default_remote = "buildbox" # optional; project override allowed

[remote.buildbox]
kind = "ssh"
host = "builder@example.internal"
root = "/var/tmp/vett-builds"
max_concurrent = 4
use_mise = true
fallback_local = false
excludes = ["target/", "node_modules/", ".venv/"]

[projects."owner/repo".builds]
default_remote = "buildbox" # optional override of [builds].default_remote
```

- Remote names are ASCII identifiers (`[A-Za-z0-9_-]`), unique, and appear in CLI/API errors.
- `host`, an absolute remote `root`, and `max_concurrent >= 1` are required for SSH. `root` may
  not be `/`; excludes are relative patterns and cannot contain `..`.
- A project default lives at `[projects."owner/repo".builds].default_remote`, beside existing
  project settings, and must name a configured host. A CLI `--remote` overrides it; `--local`
  disables it for that invocation.
- Credentials remain SSH's responsibility (agent, config, or host key files). The daemon uses
  batch mode and never prompts. It requires `ssh` and `rsync` only when an SSH host is selected.

## Hexagonal execution model

`vett-core` adds a target-aware build request and a `RemoteBuildRunner` port. `BuildService`
depends on a target selector/registry rather than on SSH details. The daemon is the composition
root: it validates config, constructs `SshRemoteRunner`, registers it under `ssh`, and chooses a
runner for each job. The local adapter continues to satisfy the local runner port. The registry is
an internal extension seam: a future runner adds its own typed daemon configuration and factory;
there is no generic custom-runner TOML blob or plugin protocol in this scope.

The remote port accepts an immutable staging specification (job id, project identity, source root,
working-directory-relative-to-source, command, runner configuration, and log path), returns the
existing cancellable build handle plus an opaque source location, and exposes `fetch_artifacts`.
This lets another adapter implement an alternate runner kind without importing the SSH adapter or changing domain services.
`BuildJob` persists its target and remote execution metadata needed to retrieve artifacts after a
daemon restart; credentials and raw SSH command lines are never stored.

## SSH/rsync protocol

1. The adapter creates an SSH ControlMaster socket under Vett's runtime directory (`0700`) and
   uses `BatchMode=yes`, `ControlMaster=auto`, and `ControlPersist=10m`.
2. A remote build must belong to a registered project or task. Vett stages that task's worktree,
   or otherwise the registered project root, with `rsync -az --delete`, configured excludes, and
   no Vett-supplied credentials. A submitted cwd beneath that root is preserved as a relative
   remote working directory. An unregistered/outside-project cwd is refused for `--remote`.
3. The destination is `<root>/<project>/<build-id>/source`. Vett runs the command through SSH in
   a separate remote process group from the preserved working directory, under `mise exec --`
   only when `use_mise` is true. Combined output is appended to the local build log. Artifacts
   are source-tree files selected later by `fetch`; no special artifacts directory exists.
4. Cancellation sends TERM to that remote process group, waits the configured grace, then KILLs
   it. Cleanup removes only the job's pid file after the process has ended (the staged source
   stays for `fetch`); failure to clean up is logged but does not overwrite the build outcome.
5. Fetch uses rsync with path validation and writes only below the caller-selected local
   destination. It may run only after a successful remote build.

## Queueing and recovery

Local and remote jobs use independent limits. The existing local load guard applies only to local
jobs. Each configured host has a FIFO queue by existing priority class and admits at most its
`max_concurrent`; a blocked host must not block runnable work for another host or local builds.
The status API/TUI show running and queued counts per host in addition to existing totals.

On daemon restart, queued and running jobs retain the current safe policy: they are marked
cancelled with `daemon restarted`; Vett does not attempt to discover or kill remote processes.
Remote staging directories may be garbage-collected only by a future explicit maintenance command.

## Non-goals

- Windows, shared remote queue state between Vett machines, remote shell interactivity, or
  automatic host discovery.
- Fetching arbitrary remote paths, copying secrets back, or automatic retry after a remote command
  began.
- Implementing a custom runner, plugin loading, or a command-string escape hatch; the port is the
  extension boundary, not a promise of those adapters in this milestone.
