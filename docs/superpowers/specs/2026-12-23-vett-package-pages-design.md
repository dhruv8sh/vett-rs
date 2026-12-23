# Package pages, tab layout and one reference syntax

Date: 2026-12-23
Status: draft, pending review before implementation

## 1. Goal

1. A package describes **pages**. `vett.ron` decides which tab each page shows in.
2. A tab with several pages gets a page switcher, drawn by vett. One level only.
3. Everything a person can name (pages, panes, actions, vett's own keys) uses one syntax
   whose first word says what it is.
4. Every key hint is drawn where the key acts, once, from the bindings in effect.

The TUI comes first. The desktop app reads the same layout and widgets, and follows in its
own step (section 9).

### Not in this spec

Log pages for builds and review runs, the "Needs you" panel, live task state, pickers and the
new draft editor. Each gets its own design on top of this one.

## 2. Today

- A package declares tabs (`Declaration::tabs`) with a `position` and `shortcut` of its own.
- A tab may name a `parent` in its own package (`TabInfo::parent`, `Catalogue::slot`), as Review
  runs does. It then has no entry in the bar, and nothing on screen says it exists: you reach it
  with a key the package made up (`J`). The person cannot change the grouping.
- `[` and `]` mean "next tab" in the shell, "next page" in the PR detail and "next panel" on
  the project list. Each package implements its own version.
- Actions are `package:context:action`, where the context is `row`, `page` or a name the
  package made up (`run`, `runs`, `item`, `items`).
- Detail panes contain hand-written key lines (`l launch · t terminal`). They do not change
  when a key is rebound.

## 3. Words

| Word | Meaning |
|---|---|
| tab | an entry of the top bar; holds one or more pages |
| page | one table or view a package provides, with its own rows, query, cursor and state |
| pane | a titled part of a page (a detail, a side panel) |
| view | one of several contents a pane switches between (Activity, Queue, Cost) |

A tab holds pages. A page holds panes. A page never holds pages, and a pane never holds panes
that switch.

## 4. Declaring and placing pages

### package.ron

```ron
pages: [
    (id: "requests", title: "Requests"),
    (id: "runs", title: "Runs"),
],
```

Page ids are `[a-z][a-z0-9_-]*` and unique within the package. They must match the page
specifications the binary declares; a difference is reported, and a page only one side knows
is not loaded. When none match, the binary is of another version: its own pages are shown and
the diagnostics say to rebuild it. A manifest without `pages` offers every page its binary declares.

### vett.ron

```ron
tabs: [
    "page:dashboard:projects",
    (title: "Reviews", key: "r", pages: ["page:reviews:requests", "page:reviews:runs"]),
    (title: "Work", key: "t", pages: ["page:tasks:tasks", "page:worktrees:worktrees"]),
],
```

- The order of `tabs` is the order of the bar; the order of `pages` is the order of the
  switcher.
- A bare string is a tab with that one page. Its title and shortcut come from the page's
  specification.
- A tab may mix packages, and a package may have pages in several tabs.
- `pages` takes only `page:` references, so a nested tab cannot be written.

What happens when the list and the packages disagree:

| Case | Result |
|---|---|
| no `tabs` | the default layout, below |
| a package no entry mentions | one tab with all its pages, at the end |
| a package with some pages placed | its other pages are hidden, and listed in diagnostics |
| a page placed twice | the first place counts; the second is reported |
| an unknown or disabled page | left out and reported; a tab left empty is not shown |
| two tabs with one `key` | the first keeps it; the second is reported |

Going to a hidden page says it is not in `tabs` instead of doing nothing.

vett never writes `tabs` into an existing file. A new `vett.ron` gets a commented example.

### Default layout

Projects · Pull requests · Reviews (Requests, Runs) · Builds · Tasks · Milestones
(Milestones, Items) · Worktrees · Settings

`J` on Requests and the "back" action on Items keep working; they become page jumps.

### Identity

The daemon names a page `package:page` everywhere, so two packages may both have a page
called `runs`. `TabInfo` gains the page's title and its place in the tab. `position` and
`parent` stop coming from the package.

## 5. References

| Reference | Names |
|---|---|
| `page:PACKAGE:PAGE` | a page |
| `pane:PACKAGE:PAGE:PANE` | a pane of a page |
| `action:PACKAGE:PAGE:ACTION` | an action of a page |
| `shell:GROUP:VERB` | something vett does itself |

`page`, `pane`, `action`, `shell` and `vett` become reserved package names.

### vett's own

| Reference | Default keys |
|---|---|
| `shell:list:up`, `down`, `top`, `bottom`, `page_up`, `page_down` | as today |
| `shell:list:select`, `select_all`, `clear` | `space`, `ctrl+a`, `esc` |
| `shell:list:query` | `/` |
| `shell:tab:next`, `shell:tab:prev` | `tab`, `shift+tab` |
| `shell:switch:next`, `shell:switch:prev` | `]`, `[` |
| `shell:switch_alt:next`, `shell:switch_alt:prev` | `}`, `{` |
| `shell:app:projects`, `diagnostics`, `refresh`, `help`, `quit` | as today |

### keymaps.ron

A group is `global`, `page:PACKAGE:PAGE` or `pane:PACKAGE:PAGE:PANE`. The narrowest group that
binds a key wins: a visible pane, then the page, then `global`.

```ron
{
    "global": { "q": "shell:app:quit" },
    "page:prs:prs": {
        "M": "action:prs:prs:merge",
        "V": (go: "page:reviews:runs", query: "repo:{row.repo} number:{row.number}"),
        "T": (action: "action:tasks:tasks:new_from_pr", params: {"title": "{row.title}"}),
        "x": "none",
    },
}
```

- A `page:` reference as a value goes to that page. `(go: …, query: …)` also sets its query.
  Placeholders work in `query` as they do in `params`.
- Whether an action needs a row is declared by the action. It is no longer part of the name.
- Two actions of one page may not share a default key. The default-key test checks it.

In `package.ron`, an action's `id` becomes `page:name` (`"runs:post"`), and `accepts` takes
page references: `"page:prs:prs"`, `"page:prs:*"`, `"*"`.

### Old files

Existing `keymaps.ron` files keep working and are not rewritten.

- A reference or group whose first word is not one of the four kinds is read as
  `package:context:action`. `vett:list:…` and `vett:shell:…` map to their new names.
- `row` and `page` mean every page of the package that has the action. For contexts a package
  made up, its command records the old id, as in `was: "run:post"`.
- Diagnostics and `vett doctor` list each old spelling once, with its replacement.
- vett's own scaffold wrote `"]": "vett:shell:next_tab"` and `"[": "vett:shell:prev_tab"` into
  every file. Kept as they are, they would disable the switcher for every current user. Those
  two lines, in that exact spelling, are ignored and reported. `"]": "shell:tab:next"` is
  honoured.

## 6. Switching

There are two pairs of keys: `[ ]` (`shell:switch`) and `{ }` (`shell:switch_alt`).

- A pane with several views **declares which pair it uses**. The default is `[ ]`.
- The tab's page switcher uses `[ ]`, unless a visible pane has claimed it. Then it uses
  `{ }`.
- Each switcher shows the keys it has at that moment, inside itself. A tab with one page has no
  switcher, and a pane with one view shows no switch keys.
- Digits `1`-`9` go to a numbered entry of whatever holds `[ ]`.
- Switching wraps around. A page keeps its cursor, query and state while another is shown.
- While a form is open, it takes these keys.

A page shows at most one switching pane at a time. If it draws two, the second has no keys and
the mistake is reported in diagnostics.

| Shown | `[ ]` | `{ }` |
|---|---|---|
| tab with one page, no switching pane | nothing | nothing |
| tab with several pages | pages | nothing |
| the same, with a pane that declares `[ ]` | pane's views | pages |
| the same, with a pane that declares `{ }` | pages | pane's views |

vett does the switching. `page_commands`, `run_page_command`, the project list's
`next_panel`/`prev_panel` and the settings' `prev`/`next` are removed.

## 7. Pages hand keys to panes

Packages stop writing key hints. A page owns its actions and gives each pane the ones that
belong there; the pane draws what it was given.

```rust
let mut keys = PageKeys::of(view, &commands());

let detail = Pane::new("detail", format!("PR {}", reference(r)))
    .keys(keys.take(&["failing_check", "merge", "draft"]).when(|a| blocked(r, a).is_none()))
    .switch(Switch::Brackets)
    .views(vec![view_of("Overview", overview(r)), view_of("Checks", checks(r))]);

page(Page { main: table_pane, detail: Some(detail), keys, ..Page::default() })
```

- `take` removes the actions from the page's set, so each action is shown in one place. What is
  left goes where it acts: row actions under the table, the rest in the page's line.
- With the detail closed nothing is taken, and the same actions show under the table.
- `when` leaves out actions that do not apply to the row. The key still works and says why, as
  today.
- The widget tree carries action names, not key labels. The frontend looks up the keys in
  effect, so a rebound key is right everywhere and an unbound action shows no hint.
- An action that only makes sense in a pane is declared with `in_pane("detail")`. It is bound
  in that pane's group and works only while the pane is visible.
- The bottom line of the screen holds only vett's own keys.

```text
 Projects  PRs  [Reviews]  Builds  Tasks
 Requests · Runs 3                    { }
┌ Requests ───────────┐┌ PR acme/web#42 ────────┐
│ …                   ││ Overview · Checks  [ ] │
│                     ││ …                      │
│ s start  P post     ││ f failing check        │
└─────────────────────┘└────────────────────────┘
 / query  ? help  q quit
```

A line that does not fit is cut at a whole hint and ends in `… ? more`, as now. The help screen
groups keys the same way: pane, page, vett.

## 8. Code

| Where | Change |
|---|---|
| `vett-host/src/files.rs` | `tabs` in `RootConfig`; `pages` in `Manifest`; reserved names; new key names and scaffold |
| `vett-host/src/reference.rs` (new) | parses and prints references, old spellings included; the only place that does |
| `vett-host/src/layout.rs` (new) | `tabs` + declared pages → placed tabs and problems; pure |
| `vett-host/src/bindings.rs` | groups, precedence and `go`, on top of `reference.rs` |
| `vett-protocol`, `vett-model` | page identity and place in `TabInfo`, `Catalogue::pages(tab)` |
| `vett-sdk`, `vett-ui` | `Command::in_pane`, `was`; `PageKeys`, `Pane`, `Switch`; the `pane` widget; `go` replaces `open_tab` |
| `vett-tui` | page switcher, pane borders with views and keys, switching, precedence |
| `packages/*` | page ids, panes, no hand-written hints |

`vett-sdk`'s protocol version goes up. A package built for the old one is reported as needing a
rebuild.

## 9. Order of work

Each step leaves vett working and is its own pull request.

1. References and old spellings, with no visible change.
2. Pages and layout: `pages`, `tabs`, the switcher and the switch keys.
3. Panes and handed-out keys in `vett-ui` and the TUI, then each first-party package.
4. The desktop app's panes. Its page switcher came with step 2: both frontends take the pages,
   the keys that turn them and the pair shown from `vett_view::Pages`.

## 10. Testing

- `reference.rs`: every form parses and prints back; every old default line maps to its new
  name; reserved package names are refused.
- `layout.rs`: one test per row of the table in section 4.
- `bindings.rs`: pane beats page beats global; an old file keeps its keys; the two scaffolded
  bracket lines are ignored while the new spelling is honoured.
- TUI: each row of the table in section 6; hints follow a rebound key; page state survives
  switching; narrow terminals.
- Packages: for every page, with and without its detail, each action is hinted exactly once. A
  check in `packages/testkit` fails on a hand-written hint line.
- `default_keys.rs` checks conflicts per page and per pane.
