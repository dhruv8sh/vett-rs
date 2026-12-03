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
- vett evaluates the view's filter in full (GitHub's API returns the filter string, not the
  matching items) and applies the view's sort.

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
- Footer: `filter: skipped "<term>"…` when any filter term was skipped (see below).
- A board that cannot be fetched shows one warning row under its heading; the milestones
  still load.

## Architecture

### Forge port (`vett-core/src/ports.rs`) and gh adapter (`vett-forge-gh`)

- `project_views(repo, board) -> Vec<ProjectView>`: one GraphQL query.
  `ProjectView { number, name, layout, filter: Option<String>, sort: Vec<SortField> }`,
  `SortField { field: String, direction: Asc | Desc }`.
- `project_view_items(repo, board) -> ProjectItems`: every item of the project, paged
  (`--paginate --slurp`, as the milestone queries). Per item: content kind (issue / PR /
  draft), repository, number, title, state and state reason, issue type, parent issue,
  labels, assignees, author, milestone, created / updated / closed dates, closing PRs, and
  every field value (text, number, date, single-select with colour, iteration with start
  and duration). Also the project's field definitions, including each iteration field's
  iterations, so `@current` can be resolved.
- `viewer_login()`: the gh user, for `@me` (fetched once, cached).
- These need the `read:project` scope; a missing scope reuses the existing hint
  (`gh auth refresh -s project`).

### Core

- `vett-core/src/project_filter/`: pure parser and evaluator (no I/O), see below.
- `vett-core/src/services/project_views.rs`: `ProjectViews` service.
  - `views(repo)`: the boards per the rules above and their table views
    (`layout == TABLE_LAYOUT`).
  - `view_items(repo, board, view)`: fetch items, evaluate the filter, keep issues, sort,
    map to `ViewItem` rows; returns the rows and the skipped filter terms.
  - Items are cached per board for the forge refresh interval.
- Config: `priority_field` (default `"Priority"`) under `[projects."owner/name"]`.

### API and daemon

- `GET` project views: per repository, boards with their table views or a warning. Fetched
  with the milestones refresh.
- `GET` view items for (repo, board, view): rows plus `skipped_terms`.
- DTOs: `ProjectViewsDto`, `ProjectViewDto`, `ViewItemDto`, `FieldValueDto`.

### TUI

- `milestones.rs` (already ~1400 lines) only adds the grouped heading and view rows to its
  list and hands `enter` on a view to a new module.
- `views/project_views.rs`: the view items table, its keys and footer. Shares the item
  actions with milestone items through `item_edit` and `new_task`.

## Filter engine

Evaluated per item; an item is shown when every term matches.

### Syntax

- Terms are separated by whitespace, outside quotes. Terms are ANDed.
- A term is `[-]qualifier:value[,value…]` or free text. Comma values are ORed. A leading
  `-` negates the whole term.
- Values may be quoted: `status:"In progress"`. Qualifier names and text comparisons are
  case-insensitive.
- Free text (no qualifier) matches the item title as a substring.

### Qualifiers

| Qualifier | Matches |
|---|---|
| `is:` | `open`, `closed`, `merged`, `draft`, `issue`, `pr` |
| `status:` | the Status field option |
| `label:` | any of the item's labels |
| `assignee:` | any assignee; `@me` |
| `author:` | the author; `@me` |
| `milestone:` | milestone title |
| `repo:` | `owner/name` |
| `reason:` | state reason (`completed`, `not planned`, `reopened`) |
| `type:` | issue type |
| `parent-issue:` | `owner/repo#N` |
| `updated:`, `created:`, `closed:` | item dates |
| `no:<field>` / `has:<field>` | field is empty / set (built-ins and custom fields) |
| `<custom field>:` | by field type, below |

### Values by field type

- Text: equality; `*` wildcards.
- Single-select: option name.
- Number: equality, `>`, `>=`, `<`, `<=`, ranges `a..b` (either end may be `*`).
- Date: as number, with `YYYY-MM-DD`, `@today`, and offsets `@today-7d`
  (`d`, `w`, `m`, `y`).
- Iteration: iteration title, `@current`, `@next`, `@previous`, offsets `@current+1`;
  resolved from the field's iteration start dates and durations against the clock.

### Unknown terms

A term the parser cannot read, or naming a field the project lacks, is **skipped**
(treated as matching) and reported in `skipped_terms`; the TUI footer shows it. A view is
never empty or wrong without saying so.

### Sort

`sortByFields` in order, each with its direction, comparing by field type; empty values
last. With no sort, the project's item order is kept.

### Clock and user

The evaluator takes `today` and the viewer login as inputs, so tests are deterministic.

## Errors

- Board not fetchable (scope, network): warning row under the heading; other boards and
  milestones unaffected.
- View items not fetchable: the items pane shows the error with the scope hint, `r` retries.

## Testing

- `project_filter`: table tests for each qualifier, negation, OR, quoting, comparisons,
  ranges, `@today` offsets, iteration tokens (fixed clock), `@me`, wildcards, `no:`/`has:`,
  skipped terms; sort per field type and empties last.
- gh adapter: parsing recorded GraphQL JSON for views and items (pages, missing fields).
- `vett-testkit`: fake forge methods and builders for views and items; service tests for
  board selection, layout filtering, issues-only, priority field config, caching.
- Daemon API tests for both routes.
- TUI tests: grouped rows, `enter`/`esc`, columns (including author fallback and `-`),
  footer warning, board warning row.
