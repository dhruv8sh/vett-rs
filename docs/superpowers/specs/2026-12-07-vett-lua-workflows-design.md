# vett Lua workflows (M3): changes to the architecture spec

- **Status:** draft, written with the M3 plan (`docs/superpowers/plans/2026-12-07-vett-lua-workflows.md`); the open questions at the end need answers before Phase 7 of the plan.
- **Scope:** what M3 builds differently from `2026-11-26-trd-architecture-design.md` §11.1 (and the parts of §4.1, §6.5, §6.6, §9, §14, §15 and the M3 row of §22 that it touches), and why. Everything not named here stands as §11.1 says, with `trd.*` read as `vett.*`.

## 1. Names

- The Lua module is the global table `vett` (`vett.step`, `vett.agent`, ...).
- Event kinds follow today's style, without a `github.` prefix: `review.requested` (exists), and new `pr.checks_failed`, `pr.changes_requested`, `pr.merged`, `issue.assigned`, `issue.opened`, `schedule.tick`, `agent.started|finished|failed`, `workflow.pending|started|step|waiting|succeeded|failed|cancelled|dismissed|trigger_failed`. A trigger's `on` takes these names; an unknown kind is an error on that trigger, shown by `vett workflow list`.
- Run states stay as §4 says: `pending`, `running`, `waiting`, `succeeded`, `failed`, `cancelled`, `dismissed`.

## 2. Layers, files and trust

| Layer | Where | Trust |
|---|---|---|
| `builtin` | embedded in the binary | trusted |
| `user` | `<config dir>/workflows/<name>.lua` (`~/.config/vett/workflows` on Linux) | trusted |
| `project` | `<registered clone>/.vett/workflows/<name>.lua` | approval pinned to the content hash |
| `local` | `<registered clone>/.vett/workflows.local/<name>.lua`, added to `.git/info/exclude` | approval pinned to the content hash; a file git tracks is refused |

- `init.lua` is `<config dir>/init.lua`, user layer, trusted. `<config dir>` is the directory of `config.toml` and of the user's profiles (`vett_paths::Paths::config_dir`), so `VETT_HOME` isolates workflows too.
- Project and local files are read from the project's registered clone only, never from a task worktree, a review checkout or a build staging tree: the rule `SelectionFiles` already enforces for profiles and personas (no symlink escapes, size cap, no hidden characters). A pull request cannot change the workflows that run on it.
- **User workflows need no approval.** §11.1 asked for one. The profiles design already treats the user's config directories as trusted configuration, and approving one's own file after every edit protects nothing: whatever can write `~/.config/vett` can write `config.toml` or a shell rc file.
- The hash is SHA-256 of the file's bytes. Approvals are stored per (layer, path, hash). A project file that shadows a trusted built-in of the same name still needs its own approval.
- A run stores its source text and hash when it is created. Re-execution (after an answer, after a restart) uses that snapshot, never the file as it is now.

## 3. Overrides

- `.vett/config.toml` and `.vett/config.local.toml` do not exist: project settings already live in the daemon's database, per machine, so the project scope is already local. Per-workflow overrides are stored per scope (global or project) in a `workflow_prefs` table and set with `vett workflow enable|disable|mode <name> [--project P | --global]` or the TUI. Fields: `enabled`, `mode` (`auto|ask`), `max_concurrent`, `cooldown_secs`. The project value wins over the global one, which wins over the file.
- **Config-declared triggers are dropped** (`[[workflows.X.triggers]]`, which replaced a file's triggers and borrowed functions from "the first trigger with the same `on`"). Those merge rules are hard to explain and to test; to change what starts a workflow, eject it to the user or local layer and edit it.
- New global settings: `workflows.triggers` (bool, default on; off stops every automatic trigger, manual runs still work), `workflows.remind_after_mins` (default 240), `workflows.poll_secs` (default 300, min 60), `notifications.workflows` (bool, default on). A new project setting `build.command` (the project's build and test command, default empty) is what the built-ins build with.

## 4. Reviews stay native

§4.1 and §9 make every review request a `pending` run of `review-pr`. vett implemented reviews natively instead: `ReviewService` with its queue, priorities, deduplication by head, cost cap, `vett review start --pending` and the Reviews tab, fed by the review request poller. M3 does not migrate them. `review-pr` ships as a built-in whose trigger (`review.requested`, `ask`) is disabled by default; `vett workflow enable review-pr` (and `vett workflow mode review-pr auto`) gives automatic reviews through `vett.review{}`, which uses the same queue. Pending review requests are still listed by `GET /v1/reviews/requests`.

## 5. Agents

- There is no `AgentBackend` or session subsystem: M2c was not built. Reviews, base advice and drafts are one-shot `claude -p` calls, and interactive sessions are launched in terminals and not tracked. `vett.agent` therefore needs a new port, `DevAgent`: one headless `claude -p` run in a task's worktree with write tools, resolved like a build agent (`WorkKind::Build`: `profile.build`, `agent.build.*`, `context.build`), limited by `[agents] max_dev` (default 2), metered and capped like reviews.
- There are no follow-up turns and no MCP bridge in M3. A workflow continues a conversation with `vett.agent{ resume = result.session, ... }` (`claude -p --resume`).
- `bypassPermissions` is refused for workflow agents: a run has no terminal to confirm it in. The default permission mode is `acceptEdits`, with Bash limited to a short allow list (open question 4).
- Self-review in the built-ins is `vett.agent{ kind = "review" }`: the same port with read-only tools, not a `ReviewRun` (those need a pull request).

## 6. Cost cap

Every agent call a run makes (`vett.agent`, `vett.review`, the drafting in `vett.pr.create`) passes `CostService::gate` for the run's project first. At the cap the call fails with `refused`, which fails the run unless the script catches it with `pcall`. A run started with `--force-over-cap` passes that to each call. Costs are recorded with the reference `workflow:<run id>`, and the run keeps its own total (`cost_micros`). `ask` triggers cost nothing until someone starts the run.

## 7. Waiting and GitHub writes

- `vett.wait_for_human` does not block a thread for hours or days. The run stops in `waiting` with its question stored; an answer re-executes the script from the start, completed `vett.step`s return their stored results, and the wait returns the answer. Resuming after a daemon restart works the same way. Code outside steps therefore runs again on every resume; an effectful host call outside a step is allowed but logged with a warning.
- Host calls that write to GitHub (`vett.pr.create`, `vett.git.push`) always stop the run for a confirmation the host writes itself, showing exactly what will be pushed or opened. A script cannot skip it. §21 ("nothing is written to GitHub without an explicit confirmation step") thus holds for workflows, including `auto` ones.

## 8. Causes and the loop guard

- Events gain an optional `cause` (`{workflow, run}`), stored in a new `events.cause` column. Services set it from the entity they emit about: a build's `requested_by = "workflow:<run>"` (exists), a task's new `origin`, a review's new `requested_by`. Later events about the same entity (a build failing an hour later) keep the cause.
- As §11.1 says, a trigger never fires on an event caused by a run of its own workflow. In addition, a run has a `depth` (its cause's depth + 1, manual runs 0), and triggers do not fire at depth 3 or more, which stops A → B → A chains. A skipped fire is logged, not an error.

## 9. Pollers

- The review request poller runs only while notifications are on. M3 runs it when notifications or an enabled `review.requested` trigger need it, and forgets its seen set only when neither does.
- New edge-triggered pollers: my open pull requests (checks failing on a head, changes requested, merged) and issues (assigned to me, newly opened), every `workflows.poll_secs`, only for projects where an enabled trigger subscribes to one of those kinds. The first poll seeds its state silently (as the review poller does). State lives in the `StateStore`.
- `Forge` gains `my_prs(repo)` (number, head SHA, checks rollup, review decision, state) and `failed_check_logs(repo, head_sha, max_bytes)`. Issues use the existing `list_issues` with `mine`.

## 10. Notifications

- §6.5's notification router (`[[notify.rules]]`) and the ntfy/Slack/shell/HTTP channels do not exist; the implemented notifier is desktop-only, behind `notifications.enabled` and per-kind toggles, with a burst throttle. `vett.notify{}` goes through `NotifyService` (the master switch, the new `notifications.workflows` toggle, the same throttle). `channels` is accepted; anything but `desktop` is ignored with one warning per run until channels exist.
- Actions: `start`, `start:<input>=<value>`, `dismiss` and `open:<url>`. The `notify-send` adapter passes one `--action` per action and reports the clicked one to an action sink the daemon gives it; the daemon applies it to the run. On macOS notifications only inform.

## 11. Remote builds

Remote builds shipped, so `vett.build{}` supports them from the start: `remote = "name"` or `["local"] = true`, else the project's default remote, resolved by the same function as `POST /v1/builds` (moved out of the route). `fetch = {paths}` with `destination` maps to `BuildService::fetch`.

## 12. Not in M3

- The `setup-worktree` built-in: everything it does (mise, ports, templates, recipes) is M7, so it ships with M7.
- `vett hooks install` and the `git.checkout`/`git.push` events: no M3 built-in needs them.
- `vett.mise`, `vett.recipe`, `vett.ticket`, `vett.msg`, `vett.note`: their subsystems do not exist. They are listed as "requires a later vett" (§11.1 API growth).
- `address-review`: it needs the pull request's review comments, which the forge port cannot fetch yet.
- Starting workflows over MCP: there is no MCP bridge.
- A top-level `vett trust`: M3 has `vett workflow trust`; templates (M7) may add the top-level form.
- Catching up on schedule ticks missed while the daemon was down.

## 13. Open questions

1. User workflows trusted without approval (proposed, section 2), or approval as §11.1 says?
2. On macOS `<config dir>` is `~/Library/Application Support/vett`. Should workflows and `init.lua` live in `~/.config/vett` there too?
3. Built-in triggers: `implement-issue` and `fix-ci` default to enabled in `ask` mode, which costs nothing but makes vett poll each project's issues and pull requests. Keep that, or ship every built-in trigger disabled until the user enables it?
4. Which Bash commands may a workflow's dev agent run without asking? Proposed: `vett build run`, `git status|diff|log|add|commit`, read-only `ls`/`cat`-like tools. Tests through `vett build run` only.
5. Should workflow files be able to `require` shared code (a `lib/` directory per layer)? Not planned for M3.
6. Should `review-pr` ever replace the native pending-review flow, as §9 intended, or stay opt-in?
7. Chain depth limit of 3 (section 8): right number?
