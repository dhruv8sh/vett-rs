# First-party Lua packages live in the config dir

Date: 2026-12-20

## Goal

First-party packages behave exactly like third-party ones: they are directories under
`<config>/lua/`, written there by `vett lua sync`. A root file in that directory decides
which packages load and which tabs show. The binary no longer loads packages from itself.

## Today

- First-party packages are embedded (`vett_packages::first_party()`) and load as
  `Layer::FirstParty`; the user's from `<config>/lua/<pkg>/init.luau` as
  `Layer::UserGlobal`; trusted projects' as `Layer::Project`.
- Every package found loads. A later layer replaces an earlier symbol only through
  `overrides`.
- Tab order comes from the catalogue; nothing configures which tabs show.

## Layout

```
<config>/lua/
  init.luau            -- root file (data only)
  .vett-managed.toml   -- per managed file: hash written, vett version
  .sync.lock
  dashboard/  prs/  tasks/  ...   -- first-party, written by sync
  my-thing/                       -- the person's own
```

The root file is `init.luau`, matching every package's entry point and the loader's
`.luau` resolution.

`Layer::FirstParty` and the `HostBuilder::embedded` call in the daemon, TUI and GUI are
removed. Synced first-party packages load as `Layer::UserGlobal`. `vett-packages` keeps
embedding the sources, now only as the input to sync. Within the user layer, the
`overrides` rules still apply between packages, in `packages` order.

## Root file

```lua
return {
  packages = { "dashboard", "prs", "tasks", "my-thing" },
  exclude  = { "some-project-pkg" },
  tabs     = { "dashboard", "prs", "tasks" },
}
```

- Evaluated in the restricted runtime; it must return a table whose values are lists of
  strings. Any other key, or a value of another shape, is an error diagnostic and nothing
  loads (the shell shows the diagnostic).
- `packages` (required): the user-layer packages to load, in load order. A directory under
  `<config>/lua/` that is not listed does not load and gets a warning. A listed name with
  no directory gets a warning; the rest loads.
- `exclude` (optional): package names of any layer that do not load. Its main use is
  turning off a trusted project's package. A name both in `packages` and `exclude` is an
  error.
- Project packages load when their project is trusted, unless excluded, after the user
  layer.
- `tabs` (optional): tab ids to show, in order; tabs not named are hidden. Without it, the
  bar shows every loaded package's tabs in load order (project tabs last). A named tab no
  package provides gets a warning.
- `vett lua check` checks the root file along with the packages.

## Missing root file

No packages load. The TUI and GUI show one screen: "no packages: run `vett lua sync`".
Nothing is written or loaded implicitly.

## `vett lua sync`

Runs only when asked. Holds `.sync.lock` for its duration; a second sync waits briefly,
then fails with "another sync is running".

For each file of each embedded first-party package:

| On disk | Manifest | Action |
|---|---|---|
| missing | any | write it, record hash |
| present, hash = recorded | recorded | replace with the embedded version, record new hash |
| present, hash ≠ recorded | recorded | keep, report "kept your edit: `<pkg>/<file>`" |
| present | not recorded | keep, report as edited (a file vett did not write) |

- A recorded file no longer embedded is deleted if unedited, kept and reported otherwise.
- `--force <pkg>...` replaces the named packages' files whatever their state.
- `--dry-run` prints the actions and writes nothing.
- Root file: written only if missing, listing every first-party package, without `tabs`.
  An existing root file is never changed; a first-party package not in its `packages` is
  reported: "new package `x`: add it to packages in init.luau to load it".
- Writes go to a temp file then rename, and the manifest is written last, so an interrupted
  sync leaves files the next sync treats as edited (kept) or missing (written), never a
  wrong "unedited" record.
- Output: one line per action; exit 0 when done, even with kept edits.

## `vett doctor`

Reports:
- no root file (fix: `vett lua sync`);
- managed files older than this binary's (fix: `vett lua sync`);
- kept edits, with the version they were made against;
- directories not in `packages`, and `packages`/`tabs` names that resolve to nothing.

## Testing

- Sync, against a temp config dir: fresh dir; untouched upgrade; kept edit; unrecorded
  file; `--force`; file removed from the binary (edited and unedited); `--dry-run` writes
  nothing; interrupted sync (manifest absent) then a second sync; root file never
  overwritten; new-package report; concurrent sync refused.
- Root file parsing: valid shapes; unknown key; wrong value types; name in both `packages`
  and `exclude`; missing required `packages`.
- Host loading: only listed user packages load, in order; unlisted directory warns; project
  package excluded; `overrides` across user packages follows `packages` order.
- Shell: empty-state screen without a root file (TUI and GUI snapshots); `tabs` order and
  hiding; default order with project tabs last.
- `vett lua check` reports root-file errors.
- Existing tests that build a host with `embedded(first_party())` sync into a temp config
  dir instead.

## Out of scope

- Fetching third-party packages from anywhere.
- Per-project root files.
- Merging edits with upstream changes (sync keeps or replaces, never merges).
