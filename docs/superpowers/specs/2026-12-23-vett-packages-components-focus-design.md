# Merged packages, package-owned components, added actions and focus groups

Date: 2026-12-23
Status: design approved in conversation; this text awaits review

Builds on `2026-12-23-vett-package-pages-design.md` ("the pages spec"). Its steps 1 and 2 are
done. Step 1 below does the part of its step 3 that gives actions their page.

## 1. Goal

1. vett ships six packages: Dashboard, Github, Tasks, Git, Rust, Settings.
2. vett has only the widgets that packages share. Everything else a page shows belongs to its
   package, which has its own terminal, desktop and mobile components.
3. A package can add actions to another package's pages. It says so in `package.ron`.
4. A person can name a group of projects and focus on it in either app.

### Not in this spec

A mobile app, pictures in package-drawn components, remembering the focus between starts, and
a command-line interface for groups.

## 2. Packages

| Package | Pages | Was |
|---|---|---|
| `dashboard` | `projects` | the same |
| `github` | `prs`, `requests`, `runs`, `milestones`, `items` | `prs`, `reviews`, `milestones` |
| `tasks` | `tasks` | the same |
| `git` | `worktrees` | `worktrees` |
| `rust` | `builds`, `crates` | `builds`, and the separately installed `crates` |
| `settings` | `settings` | the same |

The default bar stays as it is: Projects · Pull requests · Reviews (Requests, Runs) · Builds ·
Tasks · Milestones (Milestones, Items) · Worktrees · Crates · Settings. A tab is not a package:
Github's pages fill three tabs.

A merged package asks for the permissions its parts had together. `rust` adds `fs_read`, which
the crates page needs to read `Cargo.toml` files.

### Old names

One table in `vett-host` maps each old name to its new one: packages, pages, actions and
exported functions. `reference.rs` applies it wherever a name is read: `vett.ron`,
`keymaps.ron`, `open_tab`, `accepts`, and calls between packages. No file is rewritten.
Diagnostics and `vett doctor` list each old spelling once, with its replacement.

| Old | New |
|---|---|
| `page:prs:prs` | `page:github:prs` |
| `page:reviews:requests`, `page:reviews:runs` | `page:github:requests`, `page:github:runs` |
| `page:milestones:milestones`, `page:milestones:items` | `page:github:milestones`, `page:github:items` |
| `page:worktrees:worktrees` | `page:git:worktrees` |
| `page:builds:builds` | `page:rust:builds` |

Actions follow their page, so `action:prs:prs:merge` becomes `action:github:prs:merge`.

`crates` is not in the table, because the person installed that package themselves. While it is
installed, both its page and Rust's show, and a diagnostic says how to remove it.

### Replacing the installed packages

When vett first installs a merged package, it looks at the packages it replaces:

| The replaced packages | The merged package |
|---|---|
| all as shipped and approved | installed and approved |
| one changed by the person, or its approval revoked | installed, waits for approval; the diagnostic names the reason |
| all disabled | installed, disabled |
| some disabled | enabled; the diagnostic says to leave those pages out of `tabs` |
| all removed from `vett.ron` | not installed |
| limited to the same `projects` | limited to them as well |
| limited to different `projects` | waits for approval, with no limit copied |

vett deletes only files it installed and that are unchanged. A directory with anything else in
it, such as a `config.ron`, stays and is reported. An entry in `vett.ron` for a replaced package
is ignored and reported.

## 3. Shared widgets

vett keeps these, and draws them itself in each app:

- **Content:** text (with styled parts), markdown, badge, key/value, table, list
- **Input:** button, form with its fields
- **Layout:** row, column, split, titled block, scroll, spacer, dialog
- **Drawn by the package:** `component`, section 4

These leave `vett-ui` and both frontends:

| Widget | Used by | Instead |
|---|---|---|
| card, progress | dashboard, milestones | the package's own component |
| grid | dashboard (through the `dashboard` helper), milestones | the package's own component |
| sidebar | settings | a list in a split |
| tree | nobody | nothing |
| tabs | milestones, reviews | the pane switcher of the pages spec |
| canvas | packages that draw | `component` |

The `dashboard` helper moves into the dashboard package. A tree with a removed widget shows an
error that names the widget and what to use.

## 4. Components

### In a package

```text
packages/github/src/
  lib.rs              declaration, permissions, exports
  pages/prs/
    data.rs           rows, fields, rules
    actions.rs        what the keys and buttons do
    tui.rs            the page in the terminal
    gui.rs            the page on the desktop
```

`tui.rs` and `gui.rs` each return a tree of shared widgets with the package's own components
in it. They share `data.rs` and `actions.rs` and nothing else. `mobile.rs` is added when there
is a mobile app; until then the SDK only knows the surface's name. A page without a component
for a surface shows its table there.

### Drawing

The tree places a component; vett lays it out and asks the package to draw it at that size.

```rust
// gui.rs
row(vec![table(view), component("load", Fill(1))])

fn component(&self, id: &str, view: &ViewContext, ui: &mut egui::Ui) -> Effects {
    if ui.button("Refresh").clicked() { refresh() } else { nothing() }
}
```

A new request does this, for the terminal and the desktop:

```text
Frame { view, instance, id, size, scale, time, focused, events }
  -> { same } | { shapes or cells, effects, repaint_after, cursor, copy, wants_keys }
```

- `instance` names one open app. The SDK keeps one egui context per instance, page and
  component, so scroll position, hover, text cursors and open menus last between frames. It
  drops a context when the app disconnects or after 5 minutes without a frame. What must
  survive a restart of the package belongs in `view.state`, as today.
- `events` are egui's own on the desktop: pointer, wheel, keys, text, paste. In the terminal
  they are keys, clicks and wheel turns.
- `shapes` are what the unfinished branch `vett/packages-draw-with-egui` already produces. Its
  shape conversion and its styles are taken over; its `draw` and `click` functions are not.
- Theme colours travel by name, so the person's theme applies, light or dark.
- In the terminal the package draws cells with ratatui, limited to the terminal's own palette.

### Staying quick

- An app never waits for a frame. It shows the last one until the next arrives.
- One frame per component is under way at a time. Input that arrives meanwhile is merged into
  the next: pointer moves collapse into the last one, wheel turns add up.
- A component gets a frame on input, a change of its data or size, and when `repaint_after`
  is due, which is never sooner than 16 ms. Without any of these it costs nothing.
- The SDK draws on a thread of its own, so a slow source does not hold frames up.
- **Measured before building on it:** with 1,000 table rows' worth of shapes, a hover must
  reach the screen within 16 ms for 95 of 100 events in a release build. If it does not, work
  stops there and the choice of drawing inside the package is looked at again.

### Limits and failures

A frame holds at most 65,536 points and 8 MiB; a larger one is an error. A component that fails
or takes longer than 5 s shows its error in its own area, and the rest of the page keeps
working. Images and custom fonts are refused with a message.

## 5. Actions on other packages' pages

```ron
// packages/tasks/package.ron
depends: ["github"],
adds: [
    (to: "page:github:prs", action: "new_from_pr", key: "T", params: {"title": "{row.title}"}),
],
```

- `action` is one of the package's own, declared as usual. `params` takes the placeholders
  `keymaps.ron` takes.
- `to` must be a page of a package in `depends`. Anything else is an error in the manifest.
- Calling another package's exported function also needs it in `depends`.
- `depends` does not order starting, so two packages may depend on each other.
- The action appears in the page's hints after the page's own, and in help under the name of
  the package that adds it.
- Approving a package shows what it adds and where. A change to `depends` or `adds` needs a
  new approval, as a change of permissions does.

| Case | Result |
|---|---|
| the other package is missing, disabled or not approved | the package runs; the action is not shown; reported |
| the page does not exist | the action is not shown; reported |
| the key is taken by the page | the page keeps it; the action has no key; reported |
| two packages want one key | the first in `vett.ron` gets it; reported |
| the person bound the key in `keymaps.ron` | theirs wins |

`keymaps.ron` can still bind any package's action on any page without `depends`: that is the
person's choice, not the package's.

First uses: Tasks adds "new task" to pull requests, review requests and milestone items; Rust
adds "build" to tasks and worktrees. Actions those pages have today for the same thing move to
the package that does the work, with the same keys.

## 6. Focus groups

A group is a name and a list of projects. The daemon keeps groups in its database, so both apps
and every window have the same ones. The focus itself stays per window, as today.

The projects dialog (`F`) lists the groups above the projects:

```text
┌ Focus ─────────────────────────────┐
│ Groups                             │
│ › Shop           web, api, billing │
│   Tools          cli               │
│ Projects                           │
│ [x] acme/web                       │
│ [ ] acme/cli                       │
│                                    │
│ enter focus  s save as group       │
│ r rename  d delete                 │
└────────────────────────────────────┘
```

- `enter` on a group focuses its projects in place of the current focus. The header then shows
  the group's name.
- `s` asks for a name and saves the ticked projects. An existing name asks before replacing.
- To change a group, focus it, change the ticks and save it under its name. Windows that show
  the group follow.
- Ticking a project after choosing a group is an ordinary focus again.
- `d` asks first. Windows showing the group keep its projects as an ordinary focus.
- A project removed from vett leaves its groups. A group without projects cannot be focused,
  since an empty focus means every project.
- The desktop dialog has the same, with buttons.

Names are 1 to 40 characters and unique, ignoring case.

| Request | Body |
|---|---|
| `GET /v1/focus-groups` | |
| `PUT /v1/focus-groups/{name}` | `{projects, rename_to?}` |
| `DELETE /v1/focus-groups/{name}` | |

A `focus_groups.changed` event tells open windows to read them again.

## 7. Order of work

Each step leaves vett working and is its own pull request.

1. Actions named by page (`action:PACKAGE:PAGE:ACTION`), old spellings kept. The merge needs
   this: today `prs`, `reviews` and `milestones` all have a `row:inspect`.
2. The six packages, the table of old names, replacing the installed ones.
3. `depends` and `adds`, then the first uses.
4. Focus groups. Independent of the others.
5. `Frame`, first with the measurement of section 4, then in the terminal and the desktop.
6. Components per surface, one package at a time. The crates page is first. The widgets of
   section 3 go once nothing uses them, and `vett-sdk`'s protocol version goes up.

## 8. Testing

- **Old names:** every page, action and exported function of the eight packages maps to one
  that exists. Files with the old names behave as before.
- **Replacing:** one test per row of the table in section 2, and one that no changed file is
  deleted.
- **Pages:** the check that draws every page in every state, on both surfaces, runs for the
  merged packages.
- **Added actions:** one test per row of the table in section 5, and one that a changed `adds`
  needs approval.
- **Components:** click, hover, wheel, typing and paste reach the widget under them; two
  windows do not share scroll or hover; merged input ends in the same state as single input; a
  crash or a stuck package leaves the rest of the page usable.
- **Focus groups:** save, replace, rename and delete in both apps; two windows stay in step;
  a removed project leaves its groups.
