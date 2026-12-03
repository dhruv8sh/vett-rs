# vett profiles, personas and context design

- **Status:** approved (section 1 and review answers applied); ready for an implementation plan.
- **Scope:** choosing who does a piece of agent work (a persona), how it runs (model, effort,
  permission mode), and what it sees (context), for tasks, reviews and builds; build failure
  explain/fix; automatic explain of failed PR/issue authoring. Out of scope: slash commands
  (`/review`, `/verify`), native Claude Code agents (`claude --agent`), and setup/onboarding,
  each a later spec.

## Intent

Today one notion, the review "guide", mixes two questions: *who* reviews (a reviewer's voice and
rules, often a `.claude/agents/*review*.md` file) and *what* it reads (files pasted into the
prompt). Since the settings work, the remembered guide is stored as the project's
`context.review` files, which makes the conflation explicit: a persona is being passed off as
context. Model and effort live separately in `agent.<class>.*` settings, and builds have no agent
step at all.

This design separates three independent selectables (persona, profile, context), lets a named
profile bundle them, and applies the same resolution to tasks, reviews and builds.

## 1. Concepts

| Selectable | Where it is found | How it is used |
|---|---|---|
| **Persona** | project clone: `.vett/personas/*.md`, `.claude/agents/*.md`, legacy `.vett/prompts/review.md`; user: `~/.config/vett/personas/*.md`, `~/.claude/agents/*.md` | Text pasted into a dedicated persona section at the top of the prompt. Model-agnostic; no tools, no model. For `.claude/agents/*.md` files the YAML frontmatter (a leading `---` … `---` block) is stripped and only the body is pasted; its `tools`/`model` keys are ignored. |
| **Profile** | `.vett/profiles/*.toml` (project clone), `~/.config/vett/profiles/*.toml` (user); project wins on the same name | Sets `persona`, `model`, `effort`, `permission_mode`, `context = [...]`, and a `[build]` table: `on_fail = "explain" \| "fix" \| "off"`, `rebuild_after_fix = bool` (default `false`). |
| **Context** | `@file` mentions, `--context <path>`, profile `context`, automatic items (build log, PR diff) | Files and generated text attached to the prompt. |

Resolution, per field, first wins:

1. explicit flag or TUI pick,
2. the chosen profile (`--profile`),
3. the project's remembered default profile for that kind of work (task, review, build),
4. the user's default profile for that kind of work,
5. built-in defaults.

Context is additive: the union across levels, deduplicated by path. `--no-context-defaults` drops
context that came from profiles and remembered defaults (levels 2–5); explicit `--context`,
`@file` mentions and automatic items stay.

Profiles apply to tasks, reviews and builds only. Planning, PR/issue authoring and helper work
keep their existing `agent.<class>.*` settings and take no profile (deferred to slash commands).

## 2. Components and crate placement

### Core types (`vett-core`, new module `selection.rs`)

- `WorkKind { Task, Review, Build }`. Maps onto existing settings classes: `Task` reads
  `agent.launch.*` / `context.launch`, `Review` reads `agent.review.*` / `context.review`, `Build`
  gets a new `agent.build.*` triple and `context.build`. These settings remain the **built-in
  defaults** layer (level 5) so nothing a user configured today is lost.
- `ProfileName`, `PersonaRef { origin: Origin, path: String }` with `Origin { Project, User }`.
  Names are validated with the same rules as other names in core (`ParseNameError`, no hidden
  characters): `[A-Za-z0-9._-]+`, taken from the file stem.
- `Profile { name, origin, persona: Option<PersonaRef>, model, effort, permission_mode,
  context: Vec<String>, build: BuildPolicy }` where `BuildPolicy { on_fail: Option<OnFail>,
  rebuild_after_fix: Option<bool> }`. Parsing is a pure function
  `Profile::parse(name, origin, &str)` in core; unknown keys are a parse error.
- `ContextItem = File { path, origin: ContextOrigin } | Generated { label, text }` where
  `ContextOrigin` is `Mention | Flag | Profile(ProfileName) | Default | Automatic`.
- `SelectionRequest`: what the caller asked for (all `Option`s plus `profile`, `context`,
  `no_context_defaults`).
- `ResolvedSelection { kind, profile: Option<(ProfileName, Origin)>, persona: Option<PersonaRef>,
  model, effort, permission_mode, context: Vec<ContextItem>, on_fail, rebuild_after_fix,
  effort_explicit: bool }`. `effort_explicit` is true when effort came from a flag or a profile
  (levels 1–4), which the explain rule in section 5 needs.

### Resolution (pure, `vett-core::selection::resolve`)

```rust
pub fn resolve(
    kind: WorkKind,
    request: &SelectionRequest,
    chosen: Option<&Profile>,          // level 2, already loaded
    project_default: Option<&Profile>, // level 3
    user_default: Option<&Profile>,    // level 4
    builtin: &BuiltinDefaults,         // level 5, from settings
) -> CoreResult<ResolvedSelection>
```

Rules beyond "first wins":

- An empty `model` means "pass none" (Claude Code's default).
- `permission_mode` applies to tasks and build fixes only. Reviews and build explanations always
  run read-only as today; a profile value there is ignored.
- `on_fail` and `rebuild_after_fix` are only meaningful for `Build`; elsewhere ignored.

Loading files is the service's job; `resolve` never does I/O, so it is unit-testable exhaustively.

### Ports (`vett-core::ports`)

`GuideFiles` generalizes into `SelectionFiles`:

```rust
pub trait SelectionFiles: Send + Sync {
    async fn profiles(&self, project: Option<&Path>) -> Result<Vec<ProfileEntry>, PortError>;
    async fn personas(&self, project: Option<&Path>) -> Result<Vec<PersonaEntry>, PortError>;
    async fn read_profile(&self, project: Option<&Path>, name: &ProfileName) -> Result<Profile, PortError>;
    /// Persona text, frontmatter already stripped for `.claude/agents` files.
    async fn read_persona(&self, project: Option<&Path>, r: &PersonaRef) -> Result<String, PortError>;
    // existing GuideFiles method kept, for the shim and context files:
    async fn read_file(&self, root: &Path, path: &str) -> Result<ReviewGuide, PortError>;
}
```

Entries carry `origin`, path and size, and for profiles a parse error string instead of failing
the whole listing (a broken file shows up as broken, others stay usable). `project` is always the
registered clone path; callers never pass a worktree or PR checkout.

### Daemon adapter (`vett-daemon::selection_fs`, evolved from `guides.rs`)

`FsGuides` becomes `FsSelection`, keeping its existing protections and constants:

- refuses roots inside vett's own directories (`own`),
- opens files without following symlinks out of the root, rejects `..`/absolute paths,
- caps each file at `MAX_GUIDE_BYTES` (renamed `MAX_SELECTION_FILE_BYTES`, same value) and refuses
  hidden characters, as guides do today,
- user-level roots (`~/.config/vett/{profiles,personas}`, `~/.claude/agents`) are resolved through
  `vett-paths`, and the same symlink rule applies relative to each root,
- strips frontmatter from `.claude/agents/*.md`: if the file starts with a `---` line, everything
  through the next `---` line is dropped. A file whose frontmatter never closes is refused as
  malformed rather than pasted whole. The size cap applies to the whole file before stripping.

### Remembered defaults (storage)

No new table. Remembered defaults are settings keys, stored and layered by the existing settings
service (project, then global):

- `profile.task`, `profile.review`, `profile.build`: a profile name or `""` (none).
  Project scope is level 3; global scope is level 4.
- `persona.review`: a persona path. It acts as an implicit default review profile with only
  `persona` set, at the scope it is stored in, and is used when `profile.review` is empty at that
  scope. It exists for the migration but may also be set directly.

New settings:

- `agent.build.{agent,model,effort}` and `context.build`, `agent.build.effort` default `"medium"`
  (used for build fixes; explains follow the lowest-effort rule in section 5).
- `explain.max_concurrent` (integer, default `1`, global only): how many explain runs (build and
  PR/issue failures) run at once. Explains have their own queue, separate from the review queue.

### Migration from guides

The earlier migration turned remembered guides into `context.review` files. A new store migration
moves entries of `context.review` that are guide-shaped (`.vett/prompts/review.md` or
`.claude/agents/*review*.md`) into `persona.review` for the same scope; remaining files stay in
`context.review`. Effect: an `always <path>` guide becomes a remembered review persona with the
same paste-in behavior (now in the persona section, frontmatter stripped); `never` (an empty list)
stays empty, meaning no persona. If more than one guide-shaped file is present, the first moves
and the rest stay as context.

The `/v1/projects/{p}/review-guides` routes, `GuideSelectionDto` on review start and
`vett review guide` stay for one release as shims: `set <path>` writes `persona.review`, `forget`
clears it, `GET` lists personas as candidates. Each shim response carries a deprecation warning
naming the replacement command. Reviews keep filling `guide_path`/`guide_content` from the persona
during the shim release so existing readers keep working; nothing new is recorded.

## 3. API and data flow

### Routes (`vett-api`, versioned `v1`)

- `GET /v1/projects/{p}/selection` → `SelectionCatalogDto { profiles, personas,
  defaults: { task, review, build } }`, each entry with `name`, `origin`, `path`, `error?`.
- `GET /v1/projects/{p}/profiles/{name}` → `ProfileDto` (parsed fields plus source file path).
- `PUT /v1/projects/{p}/defaults/{kind}` body `{ "profile": "name" }`; `DELETE` forgets.
  Global equivalents under `/v1/defaults/{kind}`. These write the `profile.<kind>` settings.
- `POST /v1/projects/{p}/selection/resolve` body `SelectionRequestDto` + `kind` →
  `ResolvedSelectionDto`. Kept because it only loads files and calls the pure `resolve`; it backs
  the CLI `--dry-run-selection` and the TUI preview line. No side effects, nothing stored.

`SelectionRequestDto { profile?, persona?, model?, effort?, permission_mode?, context: [],
no_context_defaults: bool }` is added (flattened, `#[serde(default)]`) to the existing task
launch, review start and build run requests. Absent means "no explicit choice", so old clients
keep working unchanged.

### Flow

1. The handler builds a `SelectionRequest` and calls the service for that kind.
2. The service loads levels 2–4 through `SelectionFiles` (from the registered clone and user
   dirs) and level 5 from settings, then calls `resolve`.
3. Persona text and context files are read once, at submission, and frozen into the queued job, as
   reviews already do with `guide_content`. A later edit to the file does not change a queued job.
   The resolved selection is not persisted after the job runs.
4. Prompt building (`vett-launch` for tasks, review prompt in `services/reviews.rs`, new build
   prompts) receives a `PromptParts { persona: Option<String>, body, context: Vec<ContextItem> }`
   and renders: persona section first, then the task/review/build body, then context
   (`refs::prompt_with` is reused for file context).
5. The claude invocation receives `--model`, `--effort` and `--permission-mode` when set. Argument
   building stays in `vett-launch` / `vett-proc`, the one place that already builds claude argv.

## 4. CLI and TUI

### Flags

On `vett task launch`, `vett review start` and `vett build run`:

`--profile NAME`, `--persona NAME|PATH`, `--model M`, `--effort E`, `--permission-mode M` (task
only), `--context PATH` (repeatable), `--no-context-defaults`, `--dry-run-selection` (print the
resolved selection and exit). `vett build run` also takes `--on-fail explain|fix|off`.

### Commands

- `vett profile list [--project P]`: profiles and personas with origin and errors.
- `vett profile show NAME [--project P]`: parsed profile and its file.
- `vett profile default {task|review|build} [NAME] [--project P | --global] [--forget]`: show,
  set or forget a remembered default.
- `vett build explain BUILD` and `vett build fix BUILD [selection flags]` (section 5).

JSON output follows the existing one-document rule.

### TUI

Dialogs that start work (launch task, start review, run build) gain two rows, moved between with
`Tab` like other dialog fields, so no new global keys are needed:

- **Who:** one picker listing profiles first, then personas, each tagged with its origin; `none`
  returns to defaults. Picking a profile shows its fields dimmed beneath, and `m`/`e` within the
  row override model/effort.
- **Context:** the resolved context list with origins; `a` adds a file, `d` removes the selected
  item (removing a profile item is the per-launch equivalent of `--no-context-defaults` for that
  one file).

A preview line at the bottom of each dialog shows the resolved summary from the `resolve` route.
In the build detail view, `E` runs explain and `F` runs fix; neither letter is bound in
`vett-tui` today (checked against `crates/vett-tui/src`).

## 5. Explain and fix

### Explain runs (shared)

An explain is a read-only agent run with the review sandbox rules (no edits, no permission mode).
Explains have their own queue, limited by `explain.max_concurrent` (default 1), independent of
the review queue. **Effort:** explains run at the lowest effort level (`low`) unless the build's
resolved selection has `effort_explicit` (a flag or profile set effort); built-in
`agent.build.effort` does not raise it. Model follows the resolved selection (empty: default).

### Build triggers

- Automatic: when a build fails (non-zero exit, not cancelled, not a fallback/staging error), the
  resolved `on_fail` for that build decides: `explain` (default), `fix`, or `off`.
- Manual: `vett build explain BUILD`, `vett build fix BUILD`, TUI `E`/`F`, on any failed build,
  regardless of `on_fail`.

### Build explain

Context is automatic: the last 256 KiB of the build log (the head is dropped with a marker), the
command, target, exit code, and the commit; plus resolved context files. It runs in a read-only
checkout at the build's commit. The result is stored on the build record (`explanation TEXT`,
`explanation_state`), shown by `vett build show` and in the TUI build view. One explanation per
build; re-running replaces it.

### Build fix

A normal task, created with the build's project, branch and commit, and a prompt naming the
command to make pass. The build log is attached as automatic context, and the task records
`origin_build = <id>` (needed for the rebuild and loop limits, not an audit record). It runs in
its own worktree like any task, under the resolved permission mode and effort, and finishes with a
commit on a branch that goes through the usual task review flow; vett never pushes or merges it
automatically. After the task ends:

- with `rebuild_after_fix = true` in the resolved selection, vett rebuilds the same command
  against the fix commit on the original target automatically;
- otherwise it offers the rebuild (CLI prints the command, TUI shows a prompt).

### Remote builds

The log is already streamed and stored locally by the daemon, so explain and fix never contact
the remote host. Fix always runs locally in a worktree; the rebuild uses the original target
(remote or local).

### Limits

- At most one automatic fix per failed build. A rebuild after a fix (automatic or offered) never
  triggers an automatic fix; if it fails, only `explain` applies (when `on_fail` is not `off`).
  Manual `vett build fix` stays available.
- Automatic explain/fix are skipped when the agent queue is paused or the project has no
  registered clone.
- An automatic fix with `permission_mode = "bypassPermissions"` still asks first, as launched
  sessions do today.

### PR/issue authoring failures

When an agent run that writes a pull request or issue title/body fails (the agent exits non-zero
or returns an unusable draft), vett always queues an explain, at `low` effort, in the explain
queue. Context: the authoring request, the agent's output/stderr tail, and the `context.pr_create`
or `context.issue_create` files. The explanation is attached to the failed authoring result and
shown wherever that failure is shown today (CLI error output with a `vett ... explain` hint when
it is not ready yet, TUI notification). There is no profile, flag or `on_fail` for this; it is not
retried and never triggers a fix. Planning and helper work get nothing new.

## 6. Errors and edge cases

- **Invalid profile TOML** or unknown keys: listing shows the entry with its error; using it
  (explicitly or as a default) fails the request with a validation error naming the file and line.
  vett never silently falls back past a broken chosen profile.
- **Old `agent = ...` key in a profile:** an unknown-key error that says native agents are not
  supported and to use `persona = ".claude/agents/NAME.md"` instead.
- **Remembered default names a missing profile or persona:** validation error naming the setting
  and how to fix it (`vett profile default review --forget`), like the existing remembered-guide
  error.
- **Name collisions:** project profile wins over user profile of the same name; the listing shows
  the shadowed one as `shadowed`. Persona names resolve project before user, and within a level
  `.vett/personas` before `.claude/agents`; the shadowed one is listed as such. `--persona PATH`
  (contains `/`) is a path in the clone.
- **Malformed frontmatter** in a `.claude/agents` persona: refused with a validation error.
- **Size:** each persona, profile and context file is capped at the existing guide limit; the
  total pasted text (persona plus context files) is capped at 4× that limit with a clear error.
- **Symlinks / escapes:** refused as today, for every root.
- **Hidden characters** in persona or profile files: refused, as guides are.
- **Effort/permission mode invalid:** validated with the existing settings enums (`EFFORTS`,
  `PERMISSION_MODES`); `model` is free text as today.
- **Explain queue full:** explains wait; they never take a review slot.

## Security

- **Files come only from the registered clone and the user's config dirs.** Never from a PR
  checkout, a task worktree, a build staging tree, or vett's own data dirs. A pull request
  therefore cannot add `.vett/profiles/lenient.toml` or a persona (including a
  `.claude/agents/*.md` file) and have it apply to its own review: the review reads the clone,
  which the PR has not changed. The adapter's `own`-directory refusal and path/symlink checks
  enforce this, not caller discipline.
- **Profiles at both levels are fully trusted** (user decision): a project profile may set any
  permission mode, including bypass, and that applies. Consequence worth stating: anyone who can
  get a profile merged into the project's main branch controls how future tasks in that project
  run. The bypass confirmation prompt that launched sessions already show remains the backstop.
- Personas are text only. Because `.claude/agents` frontmatter is stripped, a persona cannot
  grant tools or change the model.

## 7. Testing

- **Core unit tests** (`selection.rs`): table-driven `resolve` over every level for every field,
  context union and `--no-context-defaults`, ignored fields per kind, `effort_explicit`,
  `Profile::parse` (valid, unknown keys including `agent`, bad enums, `[build]` table).
- **Adapter tests** (`vett-daemon`, temp dirs, like the existing `guides.rs` tests): discovery at
  both levels and all persona roots, shadowing, frontmatter stripping (present, absent,
  unclosed), oversized files, symlink escapes, roots inside vett's own dirs, hidden characters,
  broken TOML surfaced as an entry error.
- **Store tests** (`vett-store-sqlite/tests/store.rs`): the `context.review` → `persona.review`
  migration for guide-shaped and other files; build `explanation` columns.
- **API tests:** DTO serde round-trips, absent selection fields deserialize as defaults.
- **E2E via `vett-testkit`** with the fake claude: launch with `--profile` asserts argv contains
  `--model`/`--effort` and the prompt has the persona section first with frontmatter removed; a
  review on a PR that adds `.vett/profiles/x.toml` does not see it; a failing build produces an
  explanation at `low` effort, and at the profile's effort when set; `build fix` creates a task
  with the log attached and no second auto-fix; `rebuild_after_fix` triggers one rebuild whose
  failure only explains; a failing PR-authoring run queues a `low`-effort explain;
  `explain.max_concurrent = 1` serializes two explains while a review still runs; the
  review-guides shim still works and warns.
- **TUI:** input tests for the Who/Context rows and `E`/`F` in the build view, in
  `input_tests.rs` style.

## Phasing

One plan is feasible but long; if split, use these phases, each shippable:

1. Core types, `resolve`, `SelectionFiles` adapter, settings keys, migration and shim; tasks and
   reviews accept selection flags.
2. CLI `vett profile ...` commands and TUI pickers.
3. Explain queue, build explain/fix, `on_fail`, `rebuild_after_fix`, PR/issue failure explain,
   TUI `E`/`F`.

## Future work

- Slash commands (`/review`, `/verify`): they would map onto a `WorkKind` plus a
  `SelectionRequest`, so the resolution and API here are reusable as-is; nothing in this design
  reserves those names or assumes prompt-only invocation. Profile support for planning, PR/issue
  and helper work is deferred to that spec.
- Native Claude Code agents (`claude --agent <name>`, with the agent's own tools and model) could
  return later as a separate selectable alongside personas; profiles would then gain an `agent`
  key exclusive with `persona`.
- Setup/onboarding (creating starter profiles) is a separate spec.

## Open questions

1. PR/issue failure explains run even when the failure is a missing `gh` login or network error,
   where an explanation adds little. Should vett skip the explain for failures it can already
   classify (auth, network, forge API errors) and only explain agent failures?
2. Where should a PR/issue failure explanation live after the notification: on a persisted
   authoring record (none exists today for failed runs), or only in the event log?
3. `persona.review` and `profile.review` can both be set at one scope; this design lets the
   profile win. Should setting one clear the other instead, to avoid a hidden persona?
