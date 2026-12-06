# Worktree map: which agent runs where

Date: 2026-12-04
Status: design approved in chat

## Goal

Show every git worktree of every registered project, and which Claude Code sessions run in
each. Worktrees without an agent are listed too (marked idle). Act on them from the CLI and
the TUI: open a terminal, launch claude, prune idle worktrees.

## Scope

In:
- Process detection of any live Claude Code session (launched by vett or not).
- Every worktree of every registered project (`git worktree list`), not only vett tasks.
- CLI `vett worktree list|open|launch|prune`; a TUI Worktrees tab.

Out:
- Sessions in directories that are no worktree of a registered project (not shown).
- Stopping agents.
- Deleting branches (prune keeps them).

## Data

One row per worktree:

| Field | Meaning |
|---|---|
| project | registered project name |
| path | worktree path |
| branch | branch, or `detached <short sha>` |
| kind | `main` (the main checkout), `task` (a vett task's worktree, with the slug), `review` (under vett's review worktrees), `other` |
| dirty | uncommitted changes (`git status --porcelain` non-empty); `None` when the check failed |
| missing | the directory no longer exists (git still lists it) |
| agents | live Claude Code sessions in it: pid, start time, `vett` task slug when vett launched it |
| idle | no agents |

## Process detection

New port `Processes` (`vett-core/src/ports.rs`):
`agents() -> Result<Vec<AgentProcess>, PortError>`,
`AgentProcess { pid, parent: Option<u32>, started: Timestamp, cwd: PathBuf, vett_task: Option<String> }`.

Adapter in `vett-system` with `sysinfo` (already a dependency; Linux and macOS), refreshing
processes with cmd, cwd and environ:

- A process is a Claude Code session when its name is `claude`, or its name is `node` and an
  argument's file name is `claude` or ends in `claude-code/cli.js`.
- Child processes of a session that match too (subagents, tools) are dropped: a match whose
  ancestor is also a match is not a separate session.
- `vett_task`: the `VETT_TASK` environment variable of the process.
- Processes whose cwd cannot be read (other users) are skipped.

Matching to worktrees: a session belongs to the worktree whose path is the longest prefix of
its cwd (canonical paths), so a session in a nested worktree is not counted for the main
checkout.

### Marking vett launches

`vett_launch::plan` runs claude as `env VETT_TASK=<slug> claude …` in the terminal (and in
the launcher script), so the session's environment carries the slug. `claude_argv` is
unchanged.

## Core

`WorktreeService` (`vett-core/src/services/worktrees.rs`) gains `Processes` and a `map(scope)`:
per project, `list_worktrees`, then per worktree `dirty` (new `Vcs::is_dirty(path)`) and
existence, the task by worktree path (`Store` tasks), and the agents. Returns
`Listing<WorktreeRow>`. `list` stays for `vett list worktrees`.

`prune(scope, force, dry_run) -> PruneReport { removed, skipped: Vec<(path, reason)>, failed: Vec<(path, error)> }`:
candidates are idle worktrees that are not `main`; dirty ones are skipped unless `force`;
missing ones are cleaned with `git worktree prune`. Just before removing, it re-reads the
agents and skips any worktree that has one now. Removes with `remove_worktree(root, path, force)`
and `remove_empty_dir` of the parent; branches are kept. A task whose worktree was removed
keeps its record (same as `vett task prune`).

## API, daemon, client

- `GET /v1/worktrees/map?scope…` → `ListDto<WorktreeRowDto>` (agents as `AgentDto`).
- `POST /v1/worktrees/prune` `{ scope, force, dry_run }` → `PruneReportDto`.
- Client methods `worktree_map`, `worktree_prune`.
- Open and launch run client-side (they open windows on the user's display), like task
  launches today.

## CLI

- `vett worktree list [--idle] [--json]`: table `project  path  branch  kind  dirty  agents`;
  agents as `claude 12345 (2h, task fix-login)`; idle rows show `idle`.
- `vett worktree open <path|task>`: a terminal window with `$SHELL` in the worktree
  (`apps.terminal` as for launches).
- `vett worktree launch <path|task> [--yes]`: a task worktree goes through `vett task launch`;
  any other opens `claude` (no prompt) in a terminal there. When the worktree already has an
  agent it asks first; with `--yes` it refuses instead (never two sessions unasked).
- `vett worktree prune [--force] [--yes] [--dry-run]`: lists what it would remove, asks, then
  prints removed, skipped (with reason) and failed.

## TUI

New tab **Worktrees** (resource `Worktrees`, refreshed every 10 s while open, `r` now):

```
project  path                         branch            kind   dirty  agents
vett-rs  ~/Documents/kode/trusted-dev main              main          ● 1 (3h)
vett-rs  …/worktrees/vett-rs/map      vett/map          task   *      ● 1 vett (12m)
vett-rs  …/worktrees/vett-rs/old      vett/old          task          idle
```

Keys: `t` open terminal, `l` launch (task: the launch form; other: plain claude; asks when
an agent runs there), `P` prune idle (confirm modal listing the worktrees), `i` toggle idle
only, `/` filter.

## Errors

- Process scan fails: agents show `?` and a warning row; worktrees still listed.
- A project's `git worktree list` fails: a warning row for that project (existing listing
  warnings).
- `is_dirty` fails for one worktree: dirty `?`.
- Prune: per-worktree failures are reported, the rest continue.

## Testing

- `vett-testkit`: `FakeProcesses`; fake `Vcs::is_dirty`.
- Service: longest-prefix matching, nested worktrees, idle, kinds, task lookup, scan failure,
  prune (main never, dirty skipped unless force, agent appearing at re-check skipped,
  missing cleaned, failure reported).
- Adapter: the matcher on synthetic process lists (claude, node + cli.js, child dedupe,
  `VETT_TASK`); one live test that spawns `sleep` named via a `claude` symlink in a temp dir
  and finds it with its cwd (Linux).
- `vett-launch`: plan carries `env VETT_TASK=<slug>`.
- Daemon route tests; client tests; CLI e2e for `list --json` and `prune --dry-run`.
- TUI: rows, idle toggle, launch confirm when busy, prune confirm.
