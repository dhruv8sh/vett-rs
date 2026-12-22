# Packages and configuration

A vett package is an executable. The daemon starts one process per package and talks to it
in JSON lines over its stdin and stdout. The wire protocol and the Rust SDK are the
`vett-sdk` crate. Frontends never talk to a package: they call the daemon.

## Read this first: packages are not sandboxed

A package is an ordinary program. It runs as you and can do anything you can: read your
files, use your network and your credentials, run other programs. Its `permissions` limit
only what it may ask **vett** to do. Approve a package only if you would run its program
yourself.

Approval records the binary's SHA-256 and the permissions. vett runs a private copy of the
binary with that hash. If the binary changes, or `package.ron` asks for more (a permission,
a program in `exec`, a method plugin), the package stops until you approve it again. A method
plugin's program is hashed too when it ships in the package directory; one found on `PATH` or
by absolute path is not. Approval does not cover the package's `config.ron`, or anything else
its binary reads or runs.

Dry runs and read-only loading hold only for what goes through vett: a package's own side
effects are not intercepted.

## Files

Everything is in the config directory (`~/.config/vett` on Linux,
`~/Library/Application Support/vett` on macOS, `$VETT_HOME/config` with `VETT_HOME`).

```text
vett.ron          what loads, and where the other files are
config.ron        settings (was config.toml)
keymaps.ron       key bindings
theme.ron         look
packages/<name>/  package.ron, config.ron, the binary
```

The files are [RON](https://github.com/ron-rs/ron). `Some(x)` may be written `x`. The
daemon creates the missing ones when it starts.

### vett.ron

```ron
(
    keymaps: "keymaps.ron",
    config: "config.ron",
    theme: "theme.ron",
    packages: [
        (name: "reviews", enabled: true),
        (name: "guard", projects: ["owner/name", "~/work/thing"]),
    ],
)
```

Only listed packages load. `projects` (project name, root path or `owner/name`) limits a
package to those projects: it receives only their events (and events about no project), and
calls made while handling one do not reach packages scoped elsewhere. It does not restrict
what the package's primitives can touch.

`vett package add` and `remove` edit only the package's own entry.

### config.ron

The settings `config.toml` had, with the same names:

```ron
(
    user: (login: "octocat"),
    builds: (max_concurrent: 3, default_remote: "box"),
    remote: {"box": (host: "me@box", root: "/var/tmp/vett")},
    projects: {"owner/name": (board: "Roadmap")},
)
```

An existing `config.toml` is converted when the daemon first starts, and kept as
`config.toml.bak` (comments are only there). An invalid one is left alone and reported.
When vett itself writes `config.ron` (to record your GitHub login), the previous file is
kept as `config.ron.bak`.

### keymaps.ron

```ron
(
    builtins: {"down": ["j", "down"]},
    global: {"quit": ["q", "ctrl+c"]},
    packages: {"reviews": {"prs.approve": ["a"]}},
)
```

It is created with every default. A package's section is added the first time it runs. vett
never changes a binding that is there; anything left out (such as a command a package gained
later) has its default, and an empty list disables it.

### packages/<name>/package.ron

```ron
(
    name: "reviews",              // the directory's name: [a-z][a-z0-9_-]*
    version: "1.0.0",
    binary: "vett-reviews",       // relative to this directory
    permissions: ["forge_read", "forge_write", "ui"],
    exports: ["open_review"],     // callable as reviews.open_review
    exec: ["git"],                // programs vett may run for it (needs "exec")
    plugins: [(name: "jira", command: ["bin/jira-plugin"], env: ["JIRA_TOKEN"])],
    timeout_secs: 120,            // optional
)
```

`permissions` are `forge_read`, `forge_write`, `vcs_read`, `vcs_write`, `store_read`,
`store_write`, `fs_read`, `fs_write`, `agent`, `build`, `exec`, `plugin`, `ui`, or the groups
`read`, `write`, `all`. Besides what each primitive needs:

- `plugin` is needed to call another package (`Call`). The called function runs with the
  **called** package's permissions.
- `ui` is needed to show a tab (`Open`).
- `exec` allows `exec.run` only for the programs listed in `exec`: a bare name matches by
  name, a path must be written exactly. With none listed, nothing runs.
- `plugins` (needs `plugin`) are method plugins the daemon starts; their methods become
  `plugin.<name>.<method>` primitives. Plugin names are shared by all packages.

`config.ron` beside it is passed to the package at start, as JSON.

## Commands

```text
vett package add <dir> [--binary PATH] [--project P]... [--replace] [--yes]
vett package list
vett package trust <name> [--yes | --revoke]
vett package remove <name> [--purge]
vett package reload
```

The daemon also notices changes to `vett.ron`, approvals, manifests, package configs and
binaries by itself.

## Writing a package

Implement `vett_sdk::Package` and call `vett_sdk::run`. The daemon sets the working
directory to the package's directory and `VETT_PACKAGE` / `VETT_PACKAGE_DIR` in its
environment. stderr is the log (`<data>/logs/packages/<name>.log`); never print to stdout.

Rules the daemon applies:

- Every request from the package must carry, as `parent`, the id of a request the daemon is
  still waiting on (the SDK's `Host` does this). After that request is answered, only
  `invalidate` of the package's own tabs is accepted. The call inherits that request's
  initiator, dry run, project and depth.
- Calls between packages are at most 4 deep, and one request may make at most 128 of them.
- Destructive primitives are refused with `needs_confirmation` unless the person confirmed;
  they are always refused while loading rows, drawing and handling events.
- A request not answered in time (60 s; 10 s for drawing and input; `timeout_secs`
  overrides both) fails. Three in a row and the process is restarted.
- A package that exits or writes something that is not a message is restarted with backoff,
  and left stopped after 5 failures in a row until it or its files change.
- Events are delivered one at a time; past 240 a minute, or 256 waiting, they are dropped.

## How packages appear in the daemon

- A tab a package declares is a tab model like any other: the TUI and desktop app get its
  rows, deltas, actions and confirmation over the tab-model socket. `source` is called as a
  dry run nobody watches; an action is dry-run first and runs live after any confirmation.
  `invalidate` refreshes it. Tab rows are not scoped by project.
- Exported functions are commands: `vett run package.function`, or `POST /v1/scripts/run`.
- Daemon events reach the packages that subscribe to them, except `project.registered` and
  `project.removed`, which reload the packages instead.

### Views

`vett-view` draws tabs through a `ViewSource`. No frontend has a daemon-backed one yet, so
package tabs use each surface's default view and `render`, `command` and `input` below have
no caller. A `ViewSource` over this API needs three things `vett-view` does not give a view
today: the drawing area (`ViewContext.size`), a place to ask the person to confirm a
`needs_confirmation` outcome, and the keys from `GET /v1/packages`. The mapping is
`View::keys` from the tab's commands, `View::render` to `render` (with `ViewInput::model` and
`state`) and `View::key` to `command`, whose result is the effects object.

## The daemon API for frontends

All on the daemon's Unix socket. The types are in `vett-api` (`packages.rs`), the client
methods in `vett-client`. Views keep no state in the package: send `state` with every call,
so any number of frontends can share one process.

| Request | Body | Answer |
|---|---|---|
| `GET /v1/packages` | | `PackagesDto`: state, tabs, commands with effective keys |
| `POST /v1/packages/reload` | | `PackagesDto` |
| `POST /v1/packages/source` | `{tab}` | array of row objects |
| `POST /v1/packages/render` | `ViewContext` | widget tree |
| `POST /v1/packages/command` | `{command, args, view, confirmed}` | outcome |
| `POST /v1/packages/input` | `{view, input, confirmed}` | outcome |
| `POST /v1/packages/action` | `{tab, action, rows, args, dry_run, confirmed}` | outcome |
| `GET /v1/packages/events` | | SSE of `PackageNotice` |
| `GET /v1/ui` | | `UiDto`: built-in and global keys, theme |

An outcome is either `{"outcome":"done","result":...,"effects":[...]}`, where `result` is
what the package answered, or `{"outcome":"needs_confirmation","effects":[...]}`: show the
previews and, if the person agrees, send the same request with `confirmed: true`. The
request then runs again from the start, so a package should make destructive calls before
other changes. Confirmation covers the whole request: the previews are those of the calls
refused before it stopped, and a confirmed request may make further destructive calls. A
package that does several should preview them itself (a dry run, for actions).

Notices are `invalidate {tab}` (fetch rows and drawing again), `open {tab, command, args,
package}` (show the tab and, if a command is given, send it with `confirmed: false`) and
`changed {generation}` (fetch `GET /v1/packages` again).
