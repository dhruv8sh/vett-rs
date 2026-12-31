# vett

`vett` orchestrates agentic development and agentic code review on GitHub repositories.
It runs coding agents (Claude Code) in isolated git worktrees, drafts pull request reviews
locally for you to edit, and posts nothing to GitHub until you confirm.

It is built for two kinds of user:

- **People**: a CLI with sensible defaults, and a terminal UI.
- **Agents**: every command takes `--json`, exit codes are stable, and nothing prompts when
  stdin is not a terminal, so an agent can drive `vett` to orchestrate other agents.
  
  <a href="https://ferris.love/dhruv8sh/vett-rs"><img src="https://ferris.love/badge/dhruv8sh/vett-rs?show=call_fn%2Cdef_fn%2Cdef_struct%2Cdef_method%2Cdef_trait" alt="Badge showing this repository's Rust code analysis"></a>

## What it does

- **Reviews.** Queue agent reviews of pull requests (the ones that ask for your review, or any
  you name). Each review produces a draft: a verdict, a summary and inline comments anchored to
  the diff. Edit it, then post it. A project's own review guide (for example
  `.claude/agents/pr-reviewer.md`) decides how the agent reviews and how the review reads.
- **Tasks.** One task is one branch (`fix/login`, named as conventional commits are) and one worktree. Launch an interactive
  session (`claude`, `codex`, `vscode-claude`, `vscode-codex`; see [docs/launchers.md](docs/launchers.md))
  for a task with `--via <launcher>`, then open its pull request, with an agent drafting the title
  and body. A task follows its pull request: `in_review` once it is open, `done` once it merged.
- **Issues.** Open issues drafted by an agent from a rough description or a review comment.
- **Milestones.** Create, edit, close, reopen and delete milestones, roll open items to the
  next one, and propose the next version (`milestones.semver` makes titles `vX.Y.Z`).
- **Pull request status.** Pull requests and review requests show merge conflicts and CI
  status, with failing checks highlighted; open one to see its failing checks and reviews
  before going to the browser.
- **Worktree map.** Which Claude Code sessions run in which worktree, with idle ones marked;
  open a terminal, launch claude or prune from the CLI or the TUI.
- **Builds.** A machine-wide build queue, so parallel agents don't all compile at once. Builds
  can also run on remote machines over SSH (`vett build run --remote NAME`), and their outputs
  can be copied back with `vett build fetch`.
- **Cost.** Every agent call's cost is recorded. See totals by project, action, day or model,
  and set a daily cap.
- **Notifications.** Desktop notifications when a review is requested, drafted or fails, or a
  build finishes.

A background daemon owns all state (SQLite) and the agent queue. The CLI and TUI start it
when needed and talk to it over a Unix socket.

A repository without a GitHub remote can be registered too, under its directory name. Tasks,
worktrees and builds work in it; pull requests, reviews and issues need a GitHub `origin`.

## Safety

- Nothing goes to GitHub without explicit confirmation (`vett review post` and
  `vett pr create` ask first; `--yes` is required when there is no terminal).
- Review agents only get read-only tools (`Read`, `Grep`, `Glob`). They load no settings,
  hooks, MCP servers or memory from the pull request's checkout, and the pull request's
  content is treated as untrusted data.
- A branch is never force-pushed.
- Every agent run is logged, together with its output.

## Requirements

- Linux or macOS
- [`git`](https://git-scm.com/)
- [`gh`](https://cli.github.com/), signed in (`gh auth login`), for anything on GitHub
- [Claude Code](https://docs.anthropic.com/en/docs/claude-code) (`claude` on your `PATH`), signed in
- Optional, Linux: `notify-send` for desktop notifications, `systemd-inhibit` to keep the
  machine awake while agents run (`power.keep_awake`)

## Install

~~From [crates.io](https://crates.io/crates/vett-rs), with Rust 1.89 or newer:~~

~~```cargo install --locked vett-rs```~~

~~This installs the `vett` binary into `~/.cargo/bin`.~~

**Prebuilt binaries:** each [release](https://github.com/dhruv8sh/vett-rs/releases) has `vett`
for Linux (static, so any distribution) and macOS, on x86_64 and arm64, with a shell installer.

**From source:**

```sh
git clone https://github.com/dhruv8sh/vett-rs
cd vett-rs
cargo install --locked --path crates/vett-cli    # or: cargo install-cli
```

**Arch Linux:** `packaging/arch/PKGBUILD` builds `vett-git` from the latest commit on main,
with completions for bash, zsh and fish:

```sh
mkdir vett-pkg && cp packaging/arch/PKGBUILD vett-pkg/ && cd vett-pkg && makepkg -si
```

**Binaries from CI:** every pull request to `main` builds `vett` for Linux (static, so any
distribution) and macOS, on x86_64 and arm64, plus the Arch package. Download them from the
run's **Artifacts** on the [bins workflow](https://github.com/dhruv8sh/vett-rs/actions/workflows/bins.yml)
page (signed in to GitHub; kept 14 days). On macOS, clear the quarantine flag of a downloaded
binary first: `xattr -d com.apple.quarantine vett`.

### On a phone

An Android app shows the same pages, over the local network. It is off until you turn it on:

```sh
sh packaging/android/build-apk.sh --release    # build the app, then install the APK
vett device enable                             # listen for paired phones (TLS, port 7643)
vett device pair                               # a link and a one-time code; the phone may only read
vett device pair --write                       # ... or also change things
vett device list                               # and `vett device revoke <id>`
```

`mobile.ron` in the config directory sets which tabs it has, in what order (docs/packages.md).

### Updating

The daemon checks for a new release tag on start and every `updates.check_hours` (24), shows
it in `vett status`, the TUI's status line and the desktop app's header, and notifies once per release
(`notifications.update`). `vett update` updates vett the way it was installed:

- **release binary** (the shell installer): downloads the release archive for this machine,
  checks its checksum and replaces the binary in one step;
- **source checkout** (`cargo install --path`, or a clone's `target/` binary): fetches the tag
  and builds it with `--locked` in a separate worktree, never touching your checkout;
- **package manager** (Arch, Homebrew, crates.io): changes nothing and prints the command to run.

```sh
vett update --check        # is a newer release out, and how would this vett update?
vett update                # show the release notes, ask, update
vett update --to v0.4.1    # a specific release (also an older one)
vett update --rollback     # restore the version the last update replaced
```

The daemon restarts on the new binary once no builds, reviews, agent calls or agent sessions are running;
running TUIs reconnect. With `updates.auto = install` vett updates itself at the next idle
moment and notifies afterwards. A failed download, checksum or build leaves the installed
vett as it was. After a downgrade or rollback the daemon keeps running until you run
`vett daemon restart`, since an older vett may not open a newer database.

## Quick start

```sh
cd path/to/your/repo
vett setup                  # check tools, record your GitHub login, register this repo
                            # (offline or without a GitHub remote, it registers it as local)
vett                        # open the terminal UI
```

vett's tabs come from packages, which `vett setup` offers to install. By hand:

```sh
vett package search                   # what the registry has
vett package add github               # its build, once the checksum and publisher are confirmed
vett package add github --from-source # or built here, from source with a confirmed checksum
vett package update
```


Or from the CLI:

```sh
# Reviews
vett review requests                  # pull requests that ask for your review
vett review start 123                 # review PR #123 of the current project
vett review start --pending           # review everything waiting on you
vett review list
vett review show <id>                 # the draft
vett review edit <id>                 # edit it as TOML in $EDITOR
vett review post <id>                 # post it (asks first)
vett review retry <id>                # start a failed or cancelled review again
vett review retry <id> --agents 3     # a PR too large for one agent: split it among 3
vett review open <id>                 # its pull request in the browser
vett review checkout 123              # PR #123's head in a worktree, to review it by hand

# Tasks
vett task new "Fix login"             # branch fix/login + worktree
vett task new --from-issue 42 --launch  # named after issue #42; its PR closes it, the issue is in the session's input
vett task new --pr 21                 # work on open PR #21 on its own branch: `git push` in the worktree updates it
vett task launch fix-login            # Claude Code session in a new terminal
cd "$(vett task path fix-login)"      # into its worktree
vett pr create fix-login              # push and open the PR (asks first); the task is in_review
vett task status fix-login blocked    # set a status by hand (an abandoned task can still be marked done)
vett task sync                        # open PR → in_review, merged PR or branch merged without one → done (the daemon does it every 5 min)
vett task prune                       # remove worktrees abandoned tasks left behind (--done: done tasks' too)
vett branch prune --dry-run           # which local branches are safe to delete, and why not

# Pull requests and issues
vett pr ready 123                     # or `vett pr draft 123`
vett pr merge fix-login               # merge (refused while a draft, conflicting or checks fail/pend; --force), task → done, offers to remove its worktree
vett pr merge 123 --squash --remove-worktree --delete-branch
vett pr label 123 --add bug --remove wip
vett issue milestone 45 v2.1          # or `--none`
vett label create epic --color a2eeef # a new label (`vett label list` lists them)
vett issue parent 46 45               # 46 becomes a sub-issue of 45; `--none` unlinks
vett issue block 46 --by 44           # 46 is blocked by 44; `--unblock` removes it
vett issue status 46 Ready            # board Status of an existing issue (`vett pr status` too)
vett issue create --parent 45 --blocked-by 44 --title "…"
vett pr open 123                      # in the browser; --print just prints the URL

# The dependency graph across issues (parents and blockers)
vett issue graph --current --milestone v0.5.0   # tree with status, ready list and critical path
vett issue graph --root 44 --format mermaid     # 44's sub-tree and what blocks or depends on it
vett issue graph --label bug --diagram graph.md # Mermaid in Markdown; .svg/.png need Graphviz
vett issue ready --assignee @me                 # open issues nothing open blocks
vett issue plan --milestone v0.5.0 --devs 3     # waves and one lane per developer, few hand-offs
vett issue plan --devs alice,bob --diagram plan.md   # assigned issues stay with their assignee
vett issue plan --devs alice,bob --save plan.json    # later: --since plan.json keeps lanes, lists changes
vett issue plan --devs alice,bob --assign       # assign unassigned issues to their lane (asks first)
vett issue graph --milestone v0.5.0 --post 120  # comment the diagram on #120 (shows it, asks first)
# TUI: tab 9 (Graph) shows the same graph; f filters, o opens, l starts a task, b/u set blockers,
# x exports Mermaid or dot.
# Filters combine: --project, --milestone, --label, --state, --assignee, --author, --status,
# --root, -q TEXT. Closed issues show only while they block an open one (--state all: all).

# Milestones
vett milestone create v0.5.0 --due 2027-01-31
vett milestone list                   # every milestone with its open P0/P1 count
vett milestone show v0.4.0            # progress, open P0/P1 count, open items
vett milestone next minor             # create the version after the latest one (asks first)
vett milestone roll v0.4.0 v0.5.0     # move the open items (lists them and asks first)
vett milestone notes v0.4.0 -o NOTES.md  # agent drafts release notes from closed issues and
                                      # merged PRs; edit them in $EDITOR; nothing is posted
vett milestone notes v0.4.0 --release # ...then, once confirmed, a *draft* GitHub release
                                      # tagged v0.4.0 with the edited notes (not published)
vett milestone close v0.4.0           # refused with open items: --roll-to v0.5.0 or --force
# In the TUI's Milestones screen: `n` creates the next version (or a typed title, due date and
# description), `e` edits, `R` rolls, `x` closes
# (rolling or leaving open items); each lists what changes and asks first.

# Builds
vett build run -- cargo test          # through the machine-wide queue
vett build run --detach -- make       # queue it and return
vett build wait <id>                  # follow it; exits with its outcome
vett build rerun <id>                 # same command, place and target again

# Everything else
vett status                           # daemon status, build and review queues, GitHub budget
vett update                           # update vett to the newest release (see Updating)
vett gh limits                        # GitHub REST and GraphQL budgets left, reset times
vett daemon restart                   # e.g. after installing a new vett
vett stop                             # stop the daemon (same as `vett daemon stop`)
vett session list                     # the agents running in it (docs/launchers.md)
vett workflow run fix-login           # an agent suggests steps for the task; approve them and agents do them (docs/workflows.md)
vett device enable                    # let paired phones connect; then `vett device pair`
vett daemon logs -f                   # follow the daemon log
vett cost                             # what agent calls cost
vett config list                      # every setting, its value and where it comes from
```

Run `vett <command> --help` for all options.

Every listing (`vett list …`, `vett worktree list`, `vett task list`, `vett review list|requests`,
`vett cost`) takes `--project` (name, id, root path or `owner/name`) one or more times, e.g.
`vett list prs --project widget --project acme/gadget`; `--json` output is narrowed the same way.

### Shell completions

```sh
vett completions bash > ~/.local/share/bash-completion/completions/vett
vett completions zsh > "${fpath[1]}/_vett"
vett completions fish > ~/.config/fish/completions/vett.fish
```

## Terminal UI

`vett` with no arguments opens the TUI. Switch screens with `[` and `]` or `ctrl+1`–`9`, refresh with `r`,
and press `?` for every key.

- **Project focus.** Press `P` or `F` on any screen to pick the projects you are working on
  (`space` toggles one, `a` is all, `enter` applies). Every screen then shows only those projects, and the
  top bar shows `Focus: …`. The Dashboard's Projects pane does the same (`space` toggles,
  `a` all, `c` clears). Focus lasts for the session; choosing every project is the same as none.
  To start focused, set `vett config set ui.default_projects widget,acme/gadget`.
- **Focus groups.** Projects you work on together can be saved as a group: tick them in the
  same dialog, press `s` and type a name. `enter` on a group focuses it, `r` renames and `d`
  deletes it. Groups are shared by every window; one that shows a group follows its changes.
- **Pull requests.** The `checks` column shows a red `conflict` badge and the CI rollup
  (`✔ CI`, `● CI` pending, `✘ CI` failing); a pull request with failing CI is shown in red.
  `enter` or `v` opens its details (mergeability, failing checks with their links, who
  approved, requested changes or is still asked), `o` opens it in the browser. `K` and `J` jump
  between your pull requests and the ones asking for your review.
- **Stacks** (with Pull requests). Open pull requests that build on each other, bottom first,
  tagged `Holds up`, `Waits`, `Conflict` or `Loop`. `enter` shows why one waits, `V` goes to it
  on the Pull requests page, `M` merges it with everything below it. Whether a branch is behind
  its base is not checked.
- **Merge train** (with Pull requests). The order in which you want to merge, one train per
  repository. `T` on the Pull requests page adds the selected ones; `K` and `J` move, `x` takes
  one out, `M` merges the first once it is ready. The order is kept over restarts, and nothing
  is ever merged by itself.
- **Issues.** Every open issue, in a milestone or not (the 500 changed last), with what blocks
  it. `s` shows those that can start now, `b` the blocked ones and `a` yours; queries take
  `is:ready`, `is:blocked`, `is:in_progress`, `is:epic` and `is:mine`. `enter` opens the
  issue beside the list, here and on the Board: its description and comments. `n` opens or drafts one;
  `L` labels, `m` milestone, `A` assign, `c` comment, `B` blocker, `P` parent (`F` picks the
  focus here), `l` start a task, `V` goes to the task it has. On the Tasks page `I` goes to a
  task's issue and `V` to its pull request.
- **Releases** (with Milestones). How far each milestone is and what is still open. `n` has an
  agent draft the notes, `e` edits them and creates the draft release on GitHub (asks first),
  `x` throws them away. Notes are kept until vett closes.
- **Costs** (with Projects). What agents cost by project, action, day or model: `h` and `l`
  change the grouping, `p` the period, `V` goes to the setting with the daily cap.
- **Loading.** A page says it is loading until everything on it was fetched after you opened
  vett; rows from an earlier session are not listed meanwhile. After that its rows stay on
  screen, and a background refresh replaces them once it is complete.

## Review guides

A review guide is a Markdown file in the project's clone that steers the review agent: what to
check, how findings are labelled, how comments are written and how the review body is laid out.
`vett review start` offers to remember a guide per project. Manage the choice with:

```sh
vett review guide                                   # show the current choice
vett review guide set .claude/agents/pr-reviewer.md # always use this file
vett review guide never                             # never use a guide here
vett review guide forget                            # ask again next time
```

When a guide is set, it decides the review's depth, finding categories and format. vett keeps
control of only what it has to: the verdict is approve or request changes, the agent can't run
commands or post anything, and every inline comment sits on a line of the diff.

## Remote builds

Declare build machines in `config.ron` (see [Files](#files)). vett copies the project or task
tree there with rsync, runs the command over SSH, and streams its output into the usual build
log. SSH must already work without prompting (keys or an agent); the remote needs `rsync` and
`setsid`.

```ron
(
    builds: (default_remote: "buildbox"),    // optional: builds inside a project run here
    remote: {
        "buildbox": (
            host: "builder@buildbox",        // or an alias from ~/.ssh/config
            root: "/var/tmp/vett-builds",
            max_concurrent: 4,
            use_mise: false,
            fallback_local: false,           // run locally if the host can't be reached
            excludes: ["target/", "node_modules/"],
        ),
    },
    projects: {
        "owner/repo": (builds: (default_remote: "buildbox")),   // per-repository override
    },
)
```

```sh
vett build run --remote buildbox -- cargo build --release
vett build run --local -- make       # ignore the default remote this once
vett build fetch <id> --destination out target/release/app
```

## Project views

In the TUI's Milestones screen, each repository's GitHub Projects board is listed below the
milestones, with its table views (`▤`). Press `enter` on a view to list its issues: status, #,
priority, assignee, title and linked PRs. GitHub applies the view's filter, so any filter that
works on github.com works here; vett applies the view's sort.

Reading a project needs the `read:project` scope: run `gh auth refresh -s project`.

The priority column reads a single-select field named `Priority` by default. Point it at another
field per repository in `config.ron` (see [Files](#files)):

```ron
(
    projects: {
        "owner/name": (priority_field: "Priority"),   // the project field shown in the prio column
    },
)
```

## Worktree map

See which Claude Code sessions run in which worktree. Every git worktree of every registered
project is listed (the main checkout, task worktrees, review worktrees and any other), with
its branch, whether it has uncommitted changes, and the sessions running in it, whether vett
launched them or not. A worktree without a session is `idle`; `?` means the process scan
failed (the worktrees are still listed, with a warning).

```
vett worktree list [--idle] [--suggested] [--current]   # table: project path branch kind dirty agents status
vett worktree open <path|task>                          # a terminal with $SHELL in the worktree
vett worktree launch <path|task> [--yes]                # claude in the worktree
vett worktree prune [--force] [--suggested [--delete-branch]] [--yes] [--dry-run]
vett worktree du [--current]                            # disk per worktree, build output (target/) too
vett worktree gc [--dry-run] [--yes]                    # apply the cleanup policy (see below)
```

- `launch` on a task's worktree goes through `vett task launch`; on any other worktree it opens
  claude with no prompt. When a session already runs there it asks first; with `--yes` it
  refuses instead, so two sessions are never started unasked.
- In the TUI, the Worktrees tab (`7`) shows the same table, refreshed every 10 seconds while
  open, with a `size` column (measured every 10 minutes). Keys: `t` open a terminal, `e` editor, `l` launch (asks when a session runs), `x` remove, `X` prune,
  `S` suggest worktrees for removal (clean, pushed/up-to-date, merged/done, idle; asks first), `i` idle only, `/` filter, `r` refresh.
- In the TUI and the desktop app `X` and `S` keep to the focused projects, and a removal says
  what it kept and why. A worktree of an unfinished task stays: finish, abandon or delete the
  task first.
- `--suggested` works completely offline using local git state (clean tree, no unpushed commits,
  and ancestry, cherry-pick, or squash-merge into the default branch) plus locally synced task/PR
  state, moving linked tasks to `done` and optionally deleting their local branches (`--delete-branch`).
  Set `worktree.auto_remove_merged = true` for automatic background removal or
  `notifications.worktree_removable` to control desktop notifications.
- Sessions launched by vett run as `env VETT_TASK=<slug> claude ...`, so the table shows the
  task a session belongs to (`claude 12345 (2h, task fix-login)`).

Prune removes idle worktrees and is careful:

- The main checkout is never removed, and neither is a worktree with a running session
  (checked again right before removing; if the process scan fails, nothing is removed).
- A worktree with uncommitted changes is skipped unless you pass `--force` (the TUI never
  forces).
- A worktree whose directory is already gone is cleaned from git's list.
- Branches are kept, and a task keeps its record (`vett branch prune` deletes branches).

### Pruning branches

```
vett branch prune [--dry-run] [--yes] [--force] [--all] [--current]   # --json for scripts
```

Deletes the local branches of tasks (every local branch with `--all`; never the default one)
that are safe to delete: their pull request merged or closed, no commits beyond the
default branch, or every commit already on a remote. Each kept branch is listed with why:

- the current branch (the main checkout's, or the one you are in): always kept;
- a branch checked out in a worktree with a running agent: always kept;
- a branch checked out in another worktree: kept unless `--force`, which removes that worktree;
- unpushed commits and no pull request: kept unless `--force`.

A deleted branch's task moves to `done` when its pull request merged, else to `abandoned`.
It asks before deleting unless `--yes`.
- It lists what it would remove and asks first (`--yes` skips the question, `--dry-run` only
  lists).

### Cleanup policy

Worktrees and their build output pile up. Two settings (global or per project, both `0`,
off, by default) clean them up:

```sh
vett config set worktree.gc.remove_after_days 14       # done/abandoned tasks' worktrees
vett config set worktree.gc.clean_build_after_days 7   # only target/, the checkout stays
vett worktree gc --dry-run                             # what would go, and why
```

- A worktree of a `done` (merged) or `abandoned` task is removed once the task has not changed
  for `remove_after_days`. The branch is kept.
- A worktree with uncommitted changes or commits no remote has is **never** removed, and
  neither is one where either cannot be checked. A branch deleted on the remote after its
  merge counts as unpushed, so its worktree stays until you remove it.
- Any other task worktree untouched for `clean_build_after_days` loses only its build output:
  a `target/` directory holding cargo's `CACHEDIR.TAG` (a tracked or hand-made `target/` is
  never touched).
- A worktree with a running session is left alone, checked again right before acting.
- The daemon applies the policy hourly (first 5 minutes after it starts) and logs what it did.
  `vett worktree gc` applies it now: it lists what it would do and asks first.

## Settings

Settings live in the daemon's database at two levels: global, and per project (a project value
wins). Change them with `vett config set` or in the TUI's settings view. A project can also commit
its review guide, drafting style and agent/model choices in a neutral `.vett/project.toml`
([docs/project-config.md](docs/project-config.md)). Some examples:

| Setting | What it does |
|---|---|
| `agent.review.effort` | How thorough reviews are (`low` … `max`, default `medium`) |
| `agent.review.model` | The model reviews use |
| `cost.daily_cap_usd` | Refuse new agent runs past this daily spend |
| `power.keep_awake` | Keep the machine awake: `while_busy` (default), `always` or `off` (Linux) |
| `notifications.*` | Which events send desktop notifications |
| `updates.check` | Check for new vett releases (default on) |
| `updates.auto` | On a new release: `off` (status hint only), `notify` (default) or `install` |
| `updates.check_hours` | Hours between release checks (default 24) |
| `updates.prereleases` | Count pre-releases as new releases (default off) |
| `github.poll.task_sync_secs` | How often tasks follow their pull requests (default 300) |
| `github.max_calls_per_hour` | vett's own cap on each GitHub budget (0: GitHub's 5,000) |
| `github.floor_pct` | Below this percent left, background polling pauses (default 10) |

## GitHub API budget

vett and the agents it runs share one GitHub budget per user: 5,000 REST and 5,000 GraphQL
points an hour. vett reads the budgets (free) and:

- slows background polling 2× below half, 4× below a fifth, and pauses it below
  `github.floor_pct` until the budget resets, keeping the rest for commands you run;
- lists pull requests and issues over REST while GraphQL is low (or rate limited) and REST is
  not; REST lists carry no reviews, mergeability or checks;
- reports running out as a `rate_limited` error (exit code 7) with the reset time, never as
  an empty list.

`vett gh limits` (and `vett status`) shows both budgets; `--json` for scripts.

Agents polling GitHub themselves should check `vett gh limits --json` first and treat any
failed `gh` call as "unknown", never as "nothing open" or "done".

## Files

| What | Linux | macOS |
|---|---|---|
| Database, logs, review and task worktrees | `~/.local/share/vett` | `~/Library/Application Support/vett` |
| `vett.ron`, `config.ron`, `keymaps.ron`, `theme.ron`, `mobile.ron`, `packages/` | `~/.config/vett` | `~/Library/Application Support/vett` |
| Daemon socket and pid file | `$XDG_RUNTIME_DIR/vett` | `$TMPDIR/vett-<uid>` |

An older `config.toml` is converted to `config.ron` when the daemon starts, and kept as
`config.toml.bak`. Packages are programs that add tabs and functions; they are **not
sandboxed**, and none is installed without a confirmed SHA-256. See [docs/packages.md](docs/packages.md).

Set `VETT_HOME` to keep everything under one directory, or `VETT_RUNTIME_DIR` to move the
socket.

## Development

The workspace is hexagonal: `vett-core` holds the domain, services and port traits; adapter
crates under `crates/adapters/` implement the ports (Claude Code, GitHub via `gh`, git, SQLite,
builds, system integration); `vett-daemon` wires them together and serves the API; `vett-rs`
(`crates/vett-cli`, the `vett` binary) and `vett-tui` are clients. The full design is in
[`docs/superpowers/specs/2026-11-26-trd-architecture-design.md`](docs/superpowers/specs/2026-11-26-trd-architecture-design.md).

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI runs the same three commands, plus `cargo deny`.

## License

Copyright (C) 2026 dhruv8sh.

vett is free software, licensed under the [GNU General Public License v3.0](LICENSE). You may
use, study, change and share it. If you distribute it or a modified version, you must release
the source under the same license.
