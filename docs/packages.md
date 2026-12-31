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
plugin must be a program in the package; it is checked and copied the same way. An approval
counts only while the checksums of all its programs are on record as confirmed, so packages
installed by a vett that did not confirm them stop until you install them again
(`vett package add NAME --replace`). Approval does not cover the package's `config.ron`, or anything else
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
mobile.ron        the phone app's tabs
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
    mobile: "mobile.ron",
    registry: "dhruv8sh/vett-packages",   // where packages come from by name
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

### Tabs and pages

A package has one or more *pages*. `tabs` in `vett.ron` says which tab each shows in:

```ron
tabs: [
    "page:dashboard:projects",
    (title: "Reviews", key: "r", pages: ["page:github:requests", "page:github:runs", "page:github:drafts"]),
    (title: "Work", key: "w", pages: ["page:tasks:tasks", "page:git:worktrees"]),
],
```

The order is that of the bar. A string is a tab with that one page; a tab with several shows a
switcher (under the bar in the TUI, under the header in the desktop app): `[` and `]` turn the pages, and go on in
the next or previous tab after the last or first. `[` and `]` never reach a package: vett takes them
first, on every page, and leaves out (and reports) a binding of a package or of `keymaps.ron` that
puts anything else on them. For the views inside a page, such as the parts of a detail pane, use `{`
and `}` (`vett_ui::page_commands`). `key` is pressed
with `ctrl`. Tabs do not nest.

`ctrl+enter` sends a form from any of its fields, in a popup also when none has the keys. A
terminal has to tell it from `enter` (kitty, Ghostty, WezTerm, foot and Alacritty do); in the
others use `alt+enter`. In the terminal a popup whose whole content is a form is as tall as
that form, and a titled `block` in an `overlay` is the popup itself.

While a form's action runs, vett shows `ACTION: in progress…` in place of its button and the
form takes no input; in a popup nothing else does either, except `esc`, which hides the popup
while the action goes on. A package's command that does not answer at once shows the same way
in the status line (TUI) or a corner of the window. In the TUI, text too long for its pane
scrolls with the wheel; the pane beside a table never moves the table's highlight.

Without `tabs`, each package has one tab with all its pages, or the tabs its `package.ron`
names: pages with the same `tab` share one, as in `(id: "runs", title: "Runs", tab: "Reviews")`.
A tab the list has no page of comes at the end. When the list has only some of a tab's pages,
the others are hidden.
That, an unknown page, a page placed twice and a `key` used twice are reported in the
diagnostics.

The TUI and the desktop app load every page when they start, the visible one first. After that
only the visible page is kept up to date (sources may ask GitHub); going to another shows the
rows it had and refreshes them.

A package lists its pages in `package.ron`, in the order its own tab shows them:
`pages: [(id: "requests", title: "Requests"), …]`. The ids are those its binary declares as
`tabs`; one that only one side knows is reported and not shown (when none match, the binary is of
another version: its own pages are shown, and the diagnostics say to rebuild it). Without `pages`, every
declared one is offered. Views go to a page with
`{"open_tab": "page:github:runs"}` or `{"open_tab": {"tab": "page:…", "query": "…"}}`.

### mobile.ron

Which tabs the phone app shows, and which pages are in each:

```ron
(
    tabs: [
        "page:github:prs",
        (title: "Work", icon: "tasks", pages: ["page:tasks:tasks", "page:git:worktrees"]),
    ],
)
```

`tabs` works as in `vett.ron`: the order is that of the app, a string is a tab with one page, a tab
the list has no page of comes at the end, and the same mistakes are reported. It differs in this:

- A tab has no `key`, as a phone has none. It may have an `icon`, a name the app knows; without one
  it has its first page's.
- Only pages for a phone count ([On a phone](#on-a-phone)); naming another is reported.
- A page may be here and in no tab of `vett.ron`: then only the phone shows it, and the other way
  round.

Without `tabs`, or without the file, the phone has the tabs of `vett.ron`, with only their pages for
a phone. The terminal and the desktop never read this file.

A phone gets its tabs when it connects, and again whenever this file, `vett.ron` or the packages
change: added, removed, approved, or with other pages. After a mistake that makes the file
unreadable, such as half an edit, the phone keeps the tabs it had, and the diagnostics say where the
mistake is.

For frontends: the models socket sends each client the catalogue of the surface in its `hello`, and
a phone takes its tabs from there. In `GET /v1/packages` the `parent`, `position`, `tab_title`,
`shortcut` and `icon` of a page are those of the terminal and the desktop; its place on a phone is
under `mobile` (`position`, `parent`, `tab_title`, `icon`, and `only` when no tab of `vett.ron` has
the page). A page without `mobile` is not on the phone.

### keymaps.ron

One map, from where a key is pressed to the keys there:

```ron
{
    "global": {
        "j": "shell:list:down",
        "ctrl-t": "action:tasks:tasks:new",
        "q": "shell:app:quit",
    },
    "page:github:requests": {
        "enter": "action:github:requests:inspect",
        // Another package's action, with parameters from the highlighted row.
        "T": (action: "action:tasks:tasks:new_from_pr", params: {"title": "Follow up {row.pr}"}),
        // Goes to another page, with a query if you like.
        "V": (go: "page:github:runs", query: "repo:{row.repo} number:{row.number}"),
        "x": "none",                      // unbinds `x` here
    },
}
```

A group is `global`, `page:PACKAGE:PAGE` or `pane:PACKAGE:PAGE:detail`; a value is a
[reference](#actions) (bare, or `(action: …, params: {…})`), a page to go to (bare, or
`(go: …, query: …)`), or `"none"`. `ctrl-t` and `ctrl+t` are the same key.

Where several groups bind one key, the narrowest wins: `detail`, then `row` (while a row is
highlighted), then `page`, then `global`. A package's key therefore overrides a shell key on
its tab (the project list's `D` removes a project instead of showing diagnostics).

#### References

References start with the kind of thing they name, and groups with the kind of place:

```ron
{
    "global": { "n": "shell:list:down" },
    "page:github:prs": {
        "M": "action:github:prs:merge",
        "T": (action: "action:tasks:tasks:new_from_pr", params: {"title": "{row.title}"}),
    },
    "pane:github:prs:detail": { "f": "action:github:prs:failing_check" },
}
```

| Reference | Names |
|---|---|
| `action:PACKAGE:PAGE:ACTION` | an action, on the tab (page) with that id |
| `shell:list:VERB` | `up`, `down`, `top`, `bottom`, `page_up`, `page_down`, `select`, `select_all`, `clear`, `query` |
| `page:PACKAGE:PAGE` | a page: go there |
| `shell:switch:VERB` | `next`, `prev` page, and from the last or first page the next or previous tab (`]`, `[`) |
| `shell:app:VERB` | `projects`, `diagnostics`, `refresh`, `help`, `quit` |

A `page:` group holds the keys of the page and of its rows, and wins over the
`package:context` groups for the same page. A `pane:` group applies while the detail pane is
open. The earlier spelling (`package:context`, `package:context:action`, `vett:list:…`,
`vett:shell:…`) still works, in one file with the new one; diagnostics and `vett doctor` list
what it is called now. Lines for `shell:tab:…` and `vett:shell:next_tab` (`tab`,
`shift+tab`), which vett used to write into every file, are ignored: `[` and `]` switch tabs too. `accepts` takes `"page:github:prs"` and `"page:github:*"`
too. `page`, `pane`, `action`, `shell`, `global` and `vett` cannot be package names.

The file is created with vett's own keys, and each package's groups are added the first time
it runs, unless the file already mentions that package (its defaults apply all the same). vett never changes a line that is there. An action you do not mention keeps its
default keys; an action you list in its group has only the keys you gave it there.

References that cannot work (unknown package or action, an unknown, missing or mistyped
parameter, an unknown placeholder, a key bound twice) are left out and reported: in the
diagnostics of the TUI and desktop app, in `GET /v1/packages`, and by `vett doctor`.

The desktop app applies the list keys (`shell:list:*`), the shell keys and every package
binding. Its `quit` does nothing while a wizard is open.

### Default keys

| Keys | Everywhere |
|---|---|
| `k` `j` `g` `G` (or arrows, `home`, `end`), `pageup`/`ctrl+u`, `pagedown`/`ctrl+d` | move |
| `space`, `ctrl+a`, `esc` | select, select all, close what is open and then clear the selection |
| `/` | edit the query |
| `]` `[` | next, previous page; past the last page of a tab the next tab, before the first the previous one |
| `}` `{` | next, previous view inside the page, where it has several |
| `ctrl+1`..`ctrl+9`, `ctrl+<tab's letter>` (or `alt+`) | go to a tab |
| ``ctrl+` `` (desktop) | show or hide the terminal; while it has the keyboard it gets every other key |
| `P` or `F`, `D`, `r` or `f5`, `?`, `q` `ctrl+c` `ctrl+q` | focus projects, diagnostics, reload, help, quit |

First-party packages give one verb one key: `enter` inspect, `o` open in the browser, `t`
terminal, `e` editor (also `c`), `x` remove or delete, `y` copy, `l` start a task or agent,
`n` new, `L` labels, `m` milestone, `c` cancel (builds, review runs). A test
(`e2e/tests/default_keys.rs` in vett-packages) fails on any conflicting default.

A changed default does not change a `keymaps.ron` that is already there: the file lists the
keys each action had when it was written, and those stay. Only actions and shell keys the file
does not mention get the current defaults (unless their key is already used in that group). To
take the new keys, edit the lines, or delete a package's groups (they are written again the
next time it runs) or the whole file.

### theme.ron

```ron
(
    appearance: "system",        // or "light", "dark" (desktop)
    colors: {"accent": "#5f87ff", "danger": "#ff5555"},
)
```

Colour roles, used by package views in both frontends: `accent`, `info`, `success`,
`warning`, `danger`, `muted`. The desktop app also takes its own surfaces: `bg`, `surface`,
`card`, `raised`, `line`, `text`, `text_dim`, `text_faint`, `link`. Without an override the
TUI uses your terminal's palette.

### packages/<name>/package.ron

```ron
(
    name: "reviews",              // the directory's name: [a-z][a-z0-9_-]*
    version: "1.0.0",
    binary: "vett-reviews",       // relative to this directory
    permissions: ["forge_read", "forge_write", "ui"],
    exports: ["open_review"],     // callable as reviews.open_review
    actions: [(id: "queue:approve"), (id: "queue:refresh")],   // `page:name`, see Actions
    exec: ["git"],                // programs vett may run for it (needs "exec")
    plugins: [(name: "jira", command: ["bin/jira-plugin"], env: ["JIRA_TOKEN"])],
    depends: ["github"],          // packages it works with
    adds: [                       // its actions on their pages
        (to: "page:github:prs", action: "approve", key: "V", params: {"title": "{row.title}"}),
    ],
    timeout_secs: 120,            // optional
)
```

`permissions` are `forge_read`, `forge_write`, `vcs_read`, `vcs_write`, `store_read`,
`store_write`, `fs_read`, `fs_write`, `agent`, `build`, `exec`, `plugin`, `ui`, or the groups
`read`, `write`, `all`. Besides what each primitive needs:

- `plugin` is needed to call another package (`Call`), which must also be in `depends`. The
  called function runs with the **called** package's permissions.
- `ui` is needed to show a tab (`Open`).
- `exec` allows `exec.run` only for the programs listed in `exec`: a bare name matches by
  name, a path must be written exactly. With none listed, nothing runs.
- `plugins` (needs `plugin`) are method plugins the daemon starts: programs in the package,
  written as `./path` (not `sh` or another program of the system). Their methods become
  `plugin.<name>.<method>` primitives. Plugin names are shared by all packages.

`config.ron` beside it is passed to the package at start, as JSON.

### Working with other packages

`depends` names the packages whose functions it calls and whose pages it adds to. It says
nothing about the order they start in, and two packages may depend on each other. `adds` puts
its own actions on those pages: `to` is a page, `action` one of `actions` (`page:name`, or the
name alone when only one page has it), `params` as in `keymaps.ron`. The action then takes that
page's rows without `accepts`. Its key comes after the page's own in the hints, `?` lists it
under the package's name, and the desktop app shows a button for it: first in the highlighted item's
toolbar (the `row` with `"item": true`, which `vett_ui::with_actions` draws), else above the
page. A filter is `vett_ui::filter`, a check box, not a button.

| Case | Result |
|---|---|
| the other package is not running, or has no such page | the package runs without it; reported |
| the page uses the key | the page keeps it; reported |
| two packages want one key | the first in `vett.ron` has it; reported |
| `keymaps.ron` uses the key, or binds the action on that page | `keymaps.ron` wins |

Approving a package shows both, and asking for more of either needs a new approval.

The packages vett ships use this: Tasks adds `l` (new task) to pull requests, review requests
and milestone items, and Rust adds `b` (build) to tasks and worktrees.

### On a phone

A page is also on a phone when its tab says so: `"surfaces": vett_ui::EVERYWHERE`
([`mobile.ron`](#mobileron) says in which tab). The view call
then has `Surface::Mobile`, a size in points (about 360 to 430 wide) and no keys. Build the page with
`vett_ui::phone`: rows as `vett_ui::cards` (with `only`, a list of ids, for some of them), and the detail or a form in place of the list, with a way
back. Everything a page can do there needs a button. `launch` opens windows on the computer, so a
phone's page leaves it out. Components are drawn by `Package::component` as on the desktop, in a
phone's width, but each step of a scroll is a picture the computer sends: a list there is
`cards`. `vett_pkg_testkit::check_every_state` checks all of this.

A phone paired to only read may draw pages and use their buttons, but the daemon refuses it every
action and every primitive that changes something. It cannot see what a package changes by its own
means, such as a file it writes itself: do that in an action, never in a view or a view's command.

## Actions

Everything a key can run has a name, `action:package:page:name`. Two pages may each have an
action of the same name, with keys of its own. The package's commands and its pages' model
actions are all actions.

Before, the middle was a context: `row` (the highlighted or selected rows), `page`, or a name
the package chose. `package:context:name` still works everywhere.

`prs`, `reviews` and `milestones` are pages of `github` now, `worktrees` of `git` and `builds`
of `rust`. Their earlier names still work in `vett.ron`, `keymaps.ron`, `accepts`, `open_tab`
and calls; diagnostics list each with today's.

`package.ron` lists them, so they are known without running the program. vett compares the
list with what the binary declares and reports any difference. Only listed actions are
**exported**, that is, usable from another package's tab.

```ron
actions: [
    (id: "tasks:inspect"),
    (id: "tasks:new_from_pr", params: [
        (name: "title", type: string, required: true),
        (name: "project", type: string),
    ], accepts: ["page:github:requests", "page:github:prs"]),
],
```

`params` are passed to the command as its arguments. A parameter has a `name`, a `type`
(`string`, `number`, `integer`, `boolean`, `strings`), `required` and optionally `default`.
`accepts` says which other places a row action understands: `"page:github:prs"`,
`"page:github:*"` or `"*"`.

A binding's parameters are literals or text with placeholders:

| Placeholder | Value |
|---|---|
| `{row.FIELD}` | that field of the highlighted row |
| `{selection}`, `{selection.FIELD}` | the selected rows' ids, or that field of each |
| `{tab}`, `{page}` | the tab the key was pressed on |
| `{project}` | the highlighted row's project, else the one focused project |
| `{query}` | the tab's query |

`{{` and `}}` are literal braces. A string that is exactly one placeholder keeps the value's
type. Substitution is one pass over data: nothing is evaluated, and what a row contains is
never read for further placeholders. A placeholder with nothing to stand for is an error
shown to the person, never an empty string. Types are checked when the file is loaded (for
literals) and again when the key is pressed.

### One package using another's action

Running another package's action (bound by the person, or with `Call::Open`) switches to its
tab and runs it there. From a key, its arguments also carry `from`, a typed `ActionContext` (the package,
tab, context, highlighted row, selection, query and focused projects); the target must
`accept` that context, or the person is told why not. The target runs under its own
permissions, and its confirmations show the resolved parameters. Model actions (without a
command) run only on their own tab.

A package asking for this itself is held to more, so that it cannot gain permissions through
the package it calls: it needs `ui`, the action must be exported, the parameters as declared,
and the caller's permissions must include all of the target's. An exported function called
with `Call::Call` runs with no more than what every caller on the way has.

## Commands

```text
vett package search [--registry R]
vett package add <name> [--from-source [--rev REV --sha256 SUM]] [--registry R] [--project P]... [--replace] [--yes]
vett package add ./<dir> --sha256 SUM [--binary PATH] [--project P]... [--replace] [--yes]
vett package update [<name>]... [--check | --yes]
vett package list
vett package trust <name> [--sha256 SUM] [--yes | --revoke]
vett package remove <name> [--purge]
vett package reload
```

The daemon also notices changes to `vett.ron`, approvals, manifests, package configs and
binaries by itself.

## Registries

vett comes with no packages. Its own (`dashboard`, `github`, `tasks`, `git`, `rust`,
`settings`) are in a repository of their own,
[vett-packages](https://github.com/dhruv8sh/vett-packages), and `vett setup` offers them when
none are installed. `registry` in `vett.ron` names another registry: `owner/name` on GitHub, or
a directory (`"~/src/vett-packages"`).

**Nothing is installed or approved until the SHA-256 of every program in it is confirmed.** No
option skips this, `--yes` included.

| Installing | What is checked |
|---|---|
| `vett package add NAME` | the archive's checksum in the registry's index |
| `vett package add NAME --from-source` | the checksum in the index of the source it builds; `Cargo.lock` pins what that depends on |
| `… --from-source --rev REV --sha256 SUM` | the checksum you give of the source at that commit (`cargo xtask source-sum` prints it) |
| `vett package add ./DIR --sha256 SUM` | the checksum you give of the program; one `--sha256` for each program it ships |
| `vett package trust NAME` | that the program is one confirmed above; after changing it by hand, `--sha256 SUM` |
| `vett package update` | as when it was installed, against the index of now |

For a registry on GitHub, `gh` must also confirm, by their attestations, that the index and the
archive were published by the registry's own `publish.yml`, from its `main` branch. Without `gh`
or a sign-in nothing is installed. A registry in a directory has no attestations: its index is
as trustworthy as the directory.

A checksum says that a program is the one its publisher meant, not that it is harmless.
`--from-source` runs the build scripts of the package and of its dependencies before you are
asked for approval.

A registry publishes one GitHub release for each SDK protocol, `protocol-<N>`, with `index.json`
and the archives. vett reads only the one of the protocol it speaks. `vett package update`
installs newer versions only, asks before it replaces each, and leaves a program you replaced
alone. What was confirmed is recorded in `packages.json` in the data directory.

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
  `invalidate` refreshes it. A package limited to `projects` shows only those projects' rows
  (rows with a `project` or `repo`).
- After an action a view started, the package gets `action_result` and may answer with
  effects (open a wizard on a draft, notify, close). `summary` follows `source` and reaches
  the view as `model.extras`.
- Exported functions are commands: `vett run package.function`, or `POST /v1/scripts/run`.
- Daemon events reach the packages that subscribe to them, except `project.registered` and
  `project.removed`, which reload the packages instead.

### Views

The TUI and the desktop app draw a package's tab with its `render`, send keys as `command`
and ask for its components, all through the daemon. Drawing never waits for the package: the
last tree (or `loading…`) is shown until the answer arrives, and a package that does not
answer shows its error in the tab. The view context carries the rows, cursor, selection,
query, focused projects, form values, extras and the drawing area's size.

A form whose id equals `state.mode` is a wizard: it is cleared and closed once its action
succeeds, and takes the keys when it appears.

A form acts on the selected rows, or on the highlighted one when none is selected. Those can be
different rows, so take what it shows from `Model::target` (the one row it acts on) and its title from
`Model::about` (`3 selected issues` when there are several), never from `Model::focused`. Open a form
for one row with `vett_ui::on_one`, which says why when several are selected, and one for all of them
with `on_rows`. Give `vett_ui::open` a value for every field, `""` too: what was typed stays until the
action succeeds, and would be offered for the next row. `check_every_state` checks the first.

A query with `group:FIELD` (`group:project`) shows the table's rows under a heading per value, on both
surfaces: rows keep the order of `sort:` within a group, and the group whose row sorts first comes
first. The field's own column is left out, and with one group there are no headings. It works on every
page when typed; a page can start with it (`initial_query`) and offer it with
`vett_ui::by_project_command` and `vett_ui::by_project_filter`, or with the drop-down
`vett_ui::group_menu` for several fields. The drop-down writes the word into the filter text, and
changes or removes what it wrote; a `group:` that was typed has to be removed by hand first, which it
says when something is picked. vett's Pull requests and Issues pages have the drop-down; none starts grouped.

A column with `cut_middle: true` shortens a text that does not fit in its middle (`trusted…server`).

## The component library

`vett-ui` (`crates/vett-ui`) is what vett's own packages are built from, and is public API for
yours: widgets (tables, forms, lists, layout, badges, overlays), view state and wizards,
effects (notify, open a tab or URL, copy), draft-then-confirm, one call per row that says what was
already changed when one fails (`each`), typed numbers (`typed_number`), what a list lacks
(`counts_noted`), tab specifications and
declared actions and components. Widgets take colour **roles** (`Role::Danger`), never
colours. See the crate's documentation.

A command named `inspect` shows and hides the highlighted row's details (`state.detail`), and a click
on a row runs it: another row's details show, the highlighted row's hide. Mark a command of another
name with `Command::clicked`. A page without one only highlights.

Every table has a check box on each row and one over them for all rows shown, in the terminal by key
(`space`, `ctrl+a`) and in the desktop app also by click; there shift+click selects a range. On a
phone a long press selects a card, and while some are selected a tap does too. `{selection}` includes
selected rows that the query hides.

A desktop toolbar takes buttons, check boxes (`filter`), links and drop-downs. In a toolbar that is
too narrow they move into the `⋯` menu, drop-downs as menus of their own:

```rust
// Actions.
menu("Change", vec![
    menu_item("Close", json!({ "action": "close", "rows": rows })),
    merge(menu_item("Delete", json!({ "action": "delete", "rows": rows })), json!({ "tone": "danger" })),
])
// One value of a field, or any: changes `status:…` in the query and nothing else.
// `statuses` are (what it is called, value); `label` and `labels` would be one field's names.
filter_menu(view, "Status", &["status"], &statuses)
// Rows under headings, by one of these fields or in one list: `group:…` in the query.
group_menu(view, &[("Project", "project"), ("Author", "author")])
// The order: `sort:…` in the query, in place of the one there.
sort_menu(view, &[("Recently updated", "updated-desc"), ("Title", "title-asc")])
// One of several of your own: (label, whether it is set, effect).
choice("By", vec![("action".into(), true, effect_a), ("day".into(), false, effect_b)])
```

An entry runs any effect a button can. The terminal has no toolbars: give it a key for the same.

Form fields are `text`, `area` (several lines: `enter` starts a new one, `ctrl+enter` sends),
`secret`, `select`, `check` and `multi`.

While a form's action runs, its button is replaced by `action: in progress…`. A `submit` with
`"progress": { "text": "Asking the agent…", "when": { "base": "auto" } }` says that text instead
when the named fields have those values (`when` is optional).

### Components

What the shared widgets cannot show, a package draws itself, once for each app:

```rust
// In `render`, for either app; the listed keys go to the component:
component("graph", &["+", "-"])

// Features `egui` and `ratatui` of `vett-sdk`:
fn component(&self, _: &Host, id: &str, view: &ViewContext, ui: &mut egui::Ui)
    -> Result<Value, Error>;
fn cells(&self, _: &Host, id: &str, view: &ViewContext, cells: &mut tui::Cells<'_>)
    -> Result<Value, Error>;
```

- **On the desktop** it is ordinary egui, from the re-exported `vett_sdk::egui`: buttons,
  fields, scroll areas, hover, `request_repaint`. Take colours from
  `vett_sdk::gui::style::DARK`; the person's theme replaces them. Images and fonts of your own
  are refused.
- **In the terminal** draw into `cells.buf` with ratatui. `cells.clicks()`, `keys()` and
  `wheel()` are what happened since the last frame, `cells.memory` is kept until the next, and
  `cells.wants_keys = true` gives the component every key but `ctrl+c` once it was clicked.
  Use the terminal's own sixteen colours: RGB and indexed ones are refused.
- Both answer with effects, as a command does, or `null`.
- Both are called for every frame, pointer moves too, so they must not wait for anything: read
  `view` and leave work to commands. The app never waits for them: it shows the last picture
  meanwhile. Asking for an animation gives at most 60 frames a second.
- A component is as tall as its `height`, else as the `len` its column gives it, else as all
  the space there is.
- egui's own state and `cells.memory` last until the component has not shown for five minutes
  or the package restarts. Keep anything else in the view's state.
- A frame may take 5 seconds and 8 MiB, and hold 65,536 points. One that fails shows its error
  where the component is; the rest of the page keeps working.
- To test one, use `vett_sdk::testing::Local`.

### Moving a package to protocol 2

vett refuses a package built for protocol 1 and says to rebuild it. These went, because
packages draw components now:

| Gone | Use |
|---|---|
| `card`, `progress`, `canvas`, `Package::input`, `tui::draw` | a component |
| `grid`, `dashboard` | a component, or `row` and `col` |
| `sidebar` | `split` |
| `tree` | `list`, or a component |

## The daemon API for frontends

All on the daemon's Unix socket. The types are in `vett-api` (`packages.rs`), the client
methods in `vett-client`. Views keep no state in the package: send `state` with every call,
so any number of frontends can share one process.

| Request | Body | Answer |
|---|---|---|
| `GET /v1/packages` | | `PackagesDto`: state, tabs, commands, the bindings in effect per tab, diagnostics |
| `POST /v1/packages/reload` | | `PackagesDto` |
| `POST /v1/packages/source` | `{tab}` | array of row objects |
| `POST /v1/packages/render` | `ViewContext` | widget tree |
| `POST /v1/packages/command` | `{command, args, view, confirmed}` | outcome |
| `POST /v1/packages/act` | `{action, context, params, view, confirmed}` | outcome: a bound key was pressed |
| `POST /v1/packages/action_result` | `{view, result, confirmed}` | outcome |
| `POST /v1/packages/action` | `{tab, action, rows, args, dry_run, confirmed}` | outcome |
| `GET /v1/packages/events` | | SSE of `PackageNotice` |
| `GET /v1/ui` | | `UiDto`: built-in and global keys, theme |

An outcome is either `{"outcome":"done","result":...,"effects":[...]}`, where `result` is
what the package answered, or `{"outcome":"needs_confirmation","effects":[...]}`: show the
previews (and `params`, the resolved parameters of a bound action) and, if the person agrees, send the same request with `confirmed: true`. The
request then runs again from the start, so a package should make destructive calls before
other changes. Confirmation covers the whole request: the previews are those of the calls
refused before it stopped, and a confirmed request may make further destructive calls. A
package that does several should preview them itself (a dry run, for actions).

Notices are `invalidate {tab}` (fetch rows and drawing again), `open {tab, command, args,
package}` (show the tab and, if a command is given, send it with `confirmed: false`) and
`changed {generation}` (fetch `GET /v1/packages` again).
