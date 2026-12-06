# GitHub Projects views in the Milestones screen

Date: 2026-12-03
Status: design approved in chat, awaiting spec review

## Goal

The TUI Milestones screen lists, besides milestones, the **table** views of the GitHub
Projects (v2) boards of each repository. Opening a view lists its issues with the view's
filter and sort applied. Board and roadmap views are not shown.

## Scope

In:
- Listing table views per board, under the milestones.
- A view items table: issues only, fixed columns.
- GitHub applies the view's filter (`ProjectV2.items(query:)`); vett applies the view's
  sort.

Out:
- Board and roadmap layouts, the view's group-by, and its visible-field selection.
- Editing views or project fields.
- CLI commands (a later change can add `vett project view` on the same routes).

## Which boards

For each repository: its configured board (`board` under `[projects]`). A repository with
no configured board lists the projects linked to it (`repository.projectsV2`).

## UI

```
Milestones
  ● v2.1        12/20  60%
  ● v2.2         3/15  20%
Project: vett roadmap
  ▤ Current sprint     14 items
  ▤ Bugs                6 items
```

- One `Project: <title>` heading per board, then one `▤` row per table view. The item
  count is shown once the view's items have been fetched (blank before).
- `enter` on a view opens its items table; `esc` returns to the list.
- Items table columns, in order: **status**, **#**, **prio**, **assignee/author**,
  **title**, **linked PRs**.
  - status: the board Status in the board's colour (`-` when none), as in milestone items.
  - prio: the value of the project's single-select field named `Priority` (configurable:
    `priority_field` under `[projects."owner/name"]`), in its colour; `-` when none.
  - assignee/author: the first assignee (`+N` when more), else the issue's author.
  - linked PRs: the numbers of the pull requests closing the issue, `#12 #15`.
- Only issues are listed. Pull requests on the board are left out, as are draft items.
- Keys `o`, `l`, `m`, `L` and `I` work as in milestone items. `r` refetches the view.
- Footer: the key hints.
- A board that cannot be fetched shows one warning row under its heading; the milestones
  still load.

## Architecture

### Forge port (`vett-core/src/ports.rs`) and gh adapter (`vett-forge-gh`)

- `project_views(repo, board) -> Vec<ProjectView>`: one GraphQL query.
  `ProjectView { number, name, layout, filter: Option<String>, sort: Vec<SortField> }`,
  `SortField { field: String, direction: Asc | Desc }`.
- `project_snapshot(repo, board, filter) -> ProjectSnapshot`: the project's items matching
  the view filter (`items(query: $q)`; all items when there is none), paged
  (`--paginate --slurp`, as the milestone queries) under the long 120 s timeout.
  Per item: content kind (issue / PR / draft), repository, number, title, state and state reason, issue type, parent issue,
  labels, assignees, author, milestone, created / updated / closed dates, closing PRs, and
  every field value (text, number, date, single-select with colour, iteration with start
  and duration). Also the project's field definitions, including each iteration field's
  iterations, so iteration fields sort by start date.
- These need the `read:project` scope; a missing scope reuses the existing hint
  (`gh auth refresh -s project`).

### Core

- `vett-core/src/project_sort.rs`: the view's sort (pure, no I/O), see below.
- `vett-core/src/services/project_views.rs`: `ProjectViews` service.
  - `views(repo)`: the boards per the rules above and their table views
    (`layout == TABLE_LAYOUT`).
  - `view_items(repo, board, view)`: fetch the items matching the view's filter, keep
    issues, sort, map to `ViewItem` rows.
  - Items are cached per (repo, board, filter) for 30 s.
- Config: `priority_field` (default `"Priority"`) under `[projects."owner/name"]`.

### API and daemon

- `GET` project views: per repository, boards with their table views or a warning. Fetched
  with the milestones refresh.
- `GET` view items for (repo, board, view): rows.
- DTOs: `ProjectViewsDto`, `ProjectViewDto`, `ViewItemDto`, `FieldValueDto`.

### TUI

- `milestones.rs` (already ~1400 lines) only adds the grouped heading and view rows to its
  list and hands `enter` on a view to a new module.
- `views/project_views.rs`: the view items table, its keys and footer. Shares the item
  actions with milestone items through `item_edit` and `new_task`.

## Filtering

GitHub applies the view's filter: its string is passed as `ProjectV2.items(query:)`, so
every qualifier GitHub supports (`OR`, `@me`, `@current`, `parent-issue:` …) behaves as on
github.com. Fetching only the matching items keeps large boards fast (a 1300-item board
took ~39 s to fetch whole, past gh's 30 s read limit); the snapshot call still runs under
the 120 s limit, since a filter matching most of a large board can still take a while.

### Sort

`sortByFields` in order, each with its direction, comparing by field type; empty values
last. With no sort, the project's item order is kept.

## Errors

- Board not fetchable (scope, network): warning row under the heading; other boards and
  milestones unaffected.
- View items not fetchable: the items pane shows the error with the scope hint, `r` retries.

## Testing

- `project_sort`: sort per field type and empties last.
- gh adapter: parsing recorded GraphQL JSON for views and items (pages, missing fields);
  `q=` passed only with a filter.
- `vett-testkit`: fake forge methods and builders for views and items; service tests for
  board selection, layout filtering, the view's filter reaching the forge, issues-only,
  priority field config, caching per view filter.
- Daemon API tests for both routes.
- TUI tests: grouped rows, `enter`/`esc`, columns (including author fallback and `-`),
  footer key hints, board warning row.
