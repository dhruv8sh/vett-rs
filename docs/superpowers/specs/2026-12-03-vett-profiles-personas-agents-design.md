# vett profiles, personas, agents and context design

- **Status:** design approved in part (section 1); sections 2–7 proposed, awaiting review.
- **Scope:** choosing who does a piece of agent work (persona or Claude Code agent), how it runs
  (model, effort, permission mode), and what it sees (context), for tasks, reviews and builds;
  build failure explain/fix. Out of scope: slash commands (`/review`, `/verify`) and
  setup/onboarding, each a later spec.

## Intent

Today one notion, the review "guide", mixes two questions: *who* reviews (a reviewer's voice and
rules, often a `.claude/agents/*review*.md` file) and *what* it reads (files pasted into the
prompt). Since the settings work, the remembered guide is stored as the project's
`context.review` files, which makes the conflation explicit: a persona is being passed off as
context. Model and effort live separately in `agent.<class>.*` settings, and builds have no agent
step at all.

This design separates four independent selectables, lets a named profile bundle them, and applies
the same resolution to tasks, reviews and builds.

## 1. Concepts (approved)

| Selectable | Where it is found | How it is used |
|---|---|---|
| **Persona** | `.vett/personas/*.md` (project clone), `~/.config/vett/personas/*.md` (user), legacy `.vett/prompts/review.md` | Text injected into a dedicated persona section at the top of the prompt. Model-agnostic; no tools, no model. |
| **Agent** | `.claude/agents/*.md` (project clone), `~/.claude/agents/*.md` (user) | Handed to Claude Code natively with `claude --agent <name>`. The agent's own prompt, tools and model apply. |
| **Profile** | `.vett/profiles/*.toml` (project clone), `~/.config/vett/profiles/*.toml` (user); project wins on the same name | Sets persona XOR agent, plus `model`, `effort`, `permission_mode`, `context = [...]`, and `[build] on_fail = "explain" \| "fix" \| "off"`. |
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

The agent flag was verified against the installed Claude Code: `claude --help` lists
`--agent <agent>  Agent for the current session. Overrides the 'agent' setting.` See the error
section for CLIs that lack it.

## 2. Components and crate placement

### Core types (`vett-core`, new module `selection.rs`)

- `WorkKind { Task, Review, Build }`. Maps onto existing settings classes: `Task` reads
  `agent.launch.*` / `context.launch`, `Review` reads `agent.review.*` / `context.review`, `Build`
  gets a new `agent.build.*` triple and `context.build`. These settings remain the **built-in
  defaults** layer (level 5) so nothing a user configured today is lost.
- `ProfileName`, `PersonaRef { origin: Origin, path: String }`, `AgentRef { origin, name }`, where
  `Origin { Project, User }`. Names are validated with the same rules as other names in core
  (`ParseNameError`, no hidden characters): `[A-Za-z0-9._-]+`, taken from the file stem.
- `Profile { name, origin, who: Option<Who>, model, effort, permission_mode, context: Vec<String>,
  build_on_fail: Option<OnFail> }` with `Who = Persona(PersonaRef) | Agent(AgentRef)`. Parsing a
  TOML profile is a pure function `Profile::parse(name, origin, &str)` in core; the persona/agent
  exclusivity is enforced there (`persona` and `agent` keys both present is a parse error).
- `ContextItem = File { path, origin: ContextOrigin } | Generated { label, text }` where
  `ContextOrigin` is `Mention | Flag | Profile(ProfileName) | Default | Automatic`.
- `SelectionRequest`: what the caller asked for (all `Option`s plus `profile`, `context`,
  `no_context_defaults`).
- `ResolvedSelection { kind, profile: Option<(ProfileName, Origin)>, who: Option<Who>, model,
  effort, permission_mode, context: Vec<ContextItem>, on_fail, sources: BTreeMap<Field, Level> }`.
  `sources` records which level supplied each field, mirroring settings' `Source`.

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

- `who` is one field: an explicit `--persona` or `--agent` replaces whatever a profile set,
  including the other kind (an explicit `--agent` over a persona profile yields the agent).
  Explicit `--persona` together with `--agent` is a validation error.
- When `who` is an agent, `model` and `effort` from levels 2–5 are still passed (Claude Code flags
  override the agent's frontmatter model only when given). A profile that sets an agent should
  usually leave `model` empty; empty means "pass none".
- `permission_mode` applies to tasks and build fixes only. Reviews and build explanations always
  run read-only as today; a profile value there is ignored and reported in `sources` as
  `ignored`.
- `on_fail` is only meaningful for `Build`; elsewhere ignored.

Loading files is the service's job; `resolve` never does I/O, so it is unit-testable exhaustively.

### Ports (`vett-core::ports`)

`GuideFiles` generalizes into `SelectionFiles`:

```rust
pub trait SelectionFiles: Send + Sync {
    async fn profiles(&self, project: Option<&Path>) -> Result<Vec<ProfileEntry>, PortError>;
    async fn personas(&self, project: Option<&Path>) -> Result<Vec<PersonaEntry>, PortError>;
    async fn agents(&self, project: Option<&Path>) -> Result<Vec<AgentEntry>, PortError>;
    async fn read_profile(&self, project: Option<&Path>, name: &ProfileName) -> Result<Profile, PortError>;
    async fn read_persona(&self, project: Option<&Path>, r: &PersonaRef) -> Result<String, PortError>;
    // existing GuideFiles methods kept, implemented on top, for the shim and context files:
    async fn read_file(&self, root: &Path, path: &str) -> Result<ReviewGuide, PortError>;
}
```

Entries carry `origin`, path, size, and for profiles a parse error string instead of failing the
whole listing (a broken file shows up as broken, others stay usable). `project` is always the
registered clone path; callers never pass a worktree or PR checkout.

### Daemon adapter (`vett-daemon::selection_fs`, evolved from `guides.rs`)

`FsGuides` becomes `FsSelection`, keeping its existing protections and constants:

- refuses roots inside vett's own directories (`own`),
- opens files without following symlinks out of the root, rejects `..`/absolute paths,
- caps each file at `MAX_GUIDE_BYTES` (renamed `MAX_SELECTION_FILE_BYTES`, same value) and refuses
  hidden characters, as guides do today,
- user-level roots (`~/.config/vett/{profiles,personas}`, `~/.claude/agents`) are resolved through
  `vett-paths`, and the same symlink rule applies relative to each root.

Agents are listed by file stem; the adapter does not parse agent frontmatter beyond confirming the
file is readable, since Claude Code owns that format.

### Remembered defaults (storage)

No new table. Remembered defaults are settings keys, stored and layered by the existing settings
service (project, then global):

- `profile.task`, `profile.review`, `profile.build`: a profile name or `""` (none).
  Project scope is level 3; global scope is level 4.
- `persona.review`: a persona path, used only by the migration (below) when no profile file
  exists. It is treated as an implicit project default review profile with only `persona` set.

New settings for builds: `agent.build.{agent,model,effort}` and `context.build`, with
`agent.build.effort` default `"medium"`.

### Migration from guides

The earlier migration turned remembered guides into `context.review` files. A new store migration
moves entries of `context.review` that are guide-shaped (`.vett/prompts/review.md` or
`.claude/agents/*review*.md`) into `persona.review` for the same scope; remaining files stay in
`context.review`. Effect: an `always <path>` guide becomes a remembered review persona with the
same paste-in behavior (the file's text is pasted into the persona section rather than the context
section); `never` (an empty list) stays empty, meaning no persona. If more than one guide-shaped
file is present, the first moves and the rest stay as context.

The `/v1/projects/{p}/review-guides` routes, `GuideSelectionDto` on review start and
`vett review guide` stay for one release as shims: `set <path>` writes `persona.review`, `forget`
clears it, `GET` lists personas plus `.claude/agents/*review*.md` files as candidates. Each shim
response carries a deprecation warning naming the replacement command.

## 3. API and data flow

### Routes (`vett-api`, versioned `v1`)

- `GET /v1/projects/{p}/selection` → `SelectionCatalogDto { profiles, personas, agents,
  defaults: { task, review, build } }`, each entry with `name`, `origin`, `path`, `error?`.
- `GET /v1/projects/{p}/profiles/{name}` → `ProfileDto` (parsed fields plus source file path).
- `PUT /v1/projects/{p}/defaults/{kind}` body `{ "profile": "name" }`; `DELETE` forgets.
  Global equivalents under `/v1/defaults/{kind}`. These write the `profile.<kind>` settings.
- `POST /v1/projects/{p}/selection/resolve` body `SelectionRequestDto` + `kind` →
  `ResolvedSelectionDto`. Used by CLI `--dry-run` and the TUI preview line; no side effects.

`SelectionRequestDto { profile?, persona?, agent?, model?, effort?, permission_mode?, context: [],
no_context_defaults: bool }` is added (flattened, `#[serde(default)]`) to the existing task
launch, review start and build run requests. Absent means "no explicit choice", so old clients
keep working unchanged.

### Flow

1. The handler builds a `SelectionRequest` and calls the service for that kind.
2. The service loads levels 2–4 through `SelectionFiles` (from the registered clone and user
   dirs) and level 5 from settings, then calls `resolve`.
3. Persona text and context files are read once, at submission, and frozen into the job, as
   reviews already do with `guide_content`. A later edit to the file does not change a queued job.
4. Prompt building (`vett-launch` for tasks, review prompt in `services/reviews.rs`, new build
   prompts) receives a `PromptParts { persona: Option<String>, body, context: Vec<ContextItem> }`
   and renders: persona section first, then the task/review/build body, then context
   (`refs::prompt_with` is reused for file context).
5. The claude invocation receives `--agent <name>` when `who` is an agent, `--model`, `--effort`,
   `--permission-mode` when set. Argument building stays in `vett-launch` / `vett-proc`, the one
   place that already builds claude argv.

### Audit

Tasks, reviews and builds get a `selection TEXT` JSON column holding `ResolvedSelectionDto` minus
file contents (persona path and a SHA-256 of its text, context paths with origins, agent name,
profile name and origin, `sources`). Reviews keep `guide_path`/`guide_content` populated from the
persona during the shim release. `vett task show`, `vett review show`, `vett build show` and the
TUI detail panes print a one-line summary, e.g. `profile strict (project) · agent reviewer ·
opus/high · 3 context files`.

## 4. CLI and TUI

### Flags

On `vett task launch`, `vett review start` and `vett build run`:

`--profile NAME`, `--persona NAME|PATH`, `--agent NAME`, `--model M`, `--effort E`,
`--permission-mode M` (task only), `--context PATH` (repeatable), `--no-context-defaults`,
`--dry-run-selection` (print the resolved selection and exit). `--persona` and `--agent` conflict
in clap. `vett build run` also takes `--on-fail explain|fix|off`.

### Commands

- `vett profile list [--project P]`: profiles, personas and agents with origin and errors.
- `vett profile show NAME [--project P]`: parsed profile and its file.
- `vett profile default {task|review|build} [NAME] [--project P | --global] [--forget]`: show,
  set or forget a remembered default.
- `vett build explain BUILD` and `vett build fix BUILD [selection flags]` (section 5).

JSON output follows the existing one-document rule.

### TUI

Dialogs that start work (launch task, start review, run build) gain two rows, moved between with
`Tab` like other dialog fields, so no new global keys are needed:

- **Who:** one picker listing profiles first, then agents, then personas, each tagged with its
  origin; `none` returns to defaults. Picking a profile shows its fields dimmed beneath, and
  `m`/`e` within the row override model/effort.
- **Context:** the resolved context list with origins; `a` adds a file, `d` removes the selected
  item (removing a profile item is the per-launch equivalent of `--no-context-defaults` for that
  one file).

A preview line at the bottom of each dialog shows the resolved summary from the `resolve` route.
In the build detail view, `E` runs explain and `F` runs fix; neither letter is bound in
`vett-tui` today (checked against `crates/vett-tui/src`).

## 5. Build explain and fix

### Triggers

- Automatic: when a build fails (non-zero exit, not cancelled, not a fallback/staging error), the
  resolved `on_fail` for that build decides: `explain` (default), `fix`, or `off`.
- Manual: `vett build explain BUILD`, `vett build fix BUILD`, TUI `E`/`F`, on any failed build,
  regardless of `on_fail`.

### Explain

A read-only agent run, queued in the same agent queue as reviews. Context is automatic: the last
256 KiB of the build log (the head is dropped with a marker), the command, target, exit code, and
the commit; plus resolved context files. It runs in a read-only checkout at the build's commit,
with the review sandbox rules (no edits, no permission mode). The result is stored on the build
record (`explanation TEXT`, `explanation_state`), shown by `vett build show` and in the TUI build
view. One explanation per build; re-running replaces it.

### Fix

A normal task, created with the build's project, branch and commit, and a prompt naming the
command to make pass. The build log is attached as automatic context, and the task records
`origin_build = <id>`. It runs in its own worktree like any task, under the resolved
permission mode, and finishes with a commit on a branch that goes through the usual task review
flow; vett never pushes or merges it automatically. After the task ends, vett offers (CLI prints,
TUI shows) a rebuild of the same command against the fix commit, on the same target.

### Remote builds

The log is already streamed and stored locally by the daemon, so explain and fix never contact
the remote host. Fix always runs locally in a worktree; the follow-up rebuild uses the original
target (remote or local).

### Limits

- At most one automatic fix per failed build, and none for a build that was itself a fix
  rebuild: an auto-fix never triggers another auto-fix. Manual `vett build fix` stays available.
- Automatic explain/fix are skipped when the agent queue is paused or the project has no
  registered clone.
- An automatic fix with `permission_mode = "bypassPermissions"` still asks first, as launched
  sessions do today.

## 6. Errors and edge cases

- **Invalid profile TOML** or unknown keys: listing shows the entry with its error; using it
  (explicitly or as a default) fails the request with a validation error naming the file and line.
  vett never silently falls back past a broken chosen profile.
- **Persona and agent both set** in one profile: parse error as above. Both given as flags: CLI
  usage error; via API: 400.
- **Remembered default names a missing profile:** validation error naming the setting and how to
  fix it (`vett profile default review --forget`), like the existing remembered-guide error.
- **Agent not found** in project or user agents: validation error listing available agents.
  vett checks before spawning so the failure is immediate rather than inside Claude Code.
- **Claude CLI lacking `--agent`:** the first time an agent is selected, vett runs `claude --help` once and
  caches whether it lists `--agent`. If not, selecting an agent fails with a dependency
  error ("this claude version does not support --agent; upgrade, or use the agent file as a
  persona with --persona .claude/agents/NAME.md"). No silent fallback to persona.
- **Name collisions:** project profile wins over user profile of the same name; the listing shows
  the shadowed one as `shadowed`. A name that is both a persona and an agent is fine (different
  selectables). `--persona NAME` resolves project, then user; `--persona PATH` (contains `/`) is a
  path in the clone.
- **Size:** each persona, profile and context file is capped at the existing guide limit; the
  total pasted text (persona plus context files) is capped at 4× that limit with a clear error.
- **Symlinks / escapes:** refused as today, for every root.
- **Hidden characters** in persona or profile files: refused, as guides are.
- **Effort/model invalid:** validated with the existing settings enums (`EFFORTS`,
  `PERMISSION_MODES`); `model` is free text as today.

## Security

- **Files come only from the registered clone and the user's config dirs.** Never from a PR
  checkout, a task worktree, a build staging tree, or vett's own data dirs. A pull request
  therefore cannot add `.vett/profiles/lenient.toml` or a persona and have it apply to its own
  review: the review reads the clone, which the PR has not changed. The adapter's `own`-directory
  refusal and path/symlink checks enforce this, not caller discipline.
- **Profiles at both levels are fully trusted** (user decision): a project profile may set any
  permission mode, including bypass, and that applies. Consequence worth stating: anyone who can
  get a profile merged into the project's main branch controls how future tasks in that project
  run. The bypass confirmation prompt that launched sessions already show remains the backstop.
- Agent files are executed by Claude Code with their declared tools; vett does not sandbox beyond
  the permission mode and the read-only rule for reviews and explanations.
- Persona text is frozen at submission and recorded by hash, so the audit trail shows exactly
  what steered each run.

## 7. Testing

- **Core unit tests** (`selection.rs`): table-driven `resolve` over every level for every field,
  `who` replacement across persona/agent, context union and `--no-context-defaults`, ignored
  fields per kind, `Profile::parse` (valid, both persona and agent, unknown keys, bad enums).
- **Adapter tests** (`vett-daemon`, temp dirs, like the existing `guides.rs` tests): discovery at
  both levels, shadowing, oversized files, symlink escapes, roots inside vett's own dirs, hidden
  characters, broken TOML surfaced as an entry error.
- **Store tests** (`vett-store-sqlite/tests/store.rs`): the `context.review` → `persona.review`
  migration for guide-shaped and other files; `selection` columns round-trip.
- **API tests:** DTO serde round-trips, absent selection fields deserialize as defaults.
- **E2E via `vett-testkit`** with the fake claude: launch with `--profile` asserts argv contains
  `--agent`/`--model`/`--effort` and the prompt has the persona section first; a review on a PR
  that adds `.vett/profiles/x.toml` does not see it; a failing build produces an explanation;
  `build fix` creates a task with the log attached and no second auto-fix; fake claude without
  `--agent` yields the dependency error; the review-guides shim still works and warns.
- **TUI:** input tests for the Who/Context rows and `E`/`F` in the build view, in
  `input_tests.rs` style.

## Phasing

One plan is feasible but long; if split, use these phases, each shippable:

1. Core types, `resolve`, `SelectionFiles` adapter, settings keys, migration and shim; tasks and
   reviews accept selection flags; audit columns.
2. CLI `vett profile ...` commands and TUI pickers.
3. Builds: `agent.build.*`, explain and fix, `on_fail`, TUI `E`/`F`.

## Future work

- Slash commands (`/review`, `/verify`): they would map onto a `WorkKind` plus a
  `SelectionRequest`, so the resolution and API here are reusable as-is; nothing in this design
  reserves those names or assumes prompt-only invocation.
- Setup/onboarding (creating starter profiles) is a separate spec.

## Open questions

1. The remembered guide already lives in `context.review` (earlier migration). This design moves
   guide-shaped entries into a new `persona.review` setting rather than writing a profile TOML
   into the user's repository. Is a settings-backed implicit default profile acceptable as the
   "project default review profile"?
2. Should `planning`, `pr_issue` and `helper` work (which already have `agent.<class>.*` settings)
   also accept profiles now, or stay out until slash commands?
3. Default `on_fail` is `explain`, which spends agent time on every failed build. Should the
   built-in default be `off` until a user opts in?
4. Build explanations run in the review agent queue; should they have their own concurrency limit
   instead?
5. The audit record stores a hash of persona text, not the text. Is storing the full text
   (as reviews do with `guide_content`) preferred?
6. Fix rebuild after the fix task: offered, not automatic. Should a profile be able to make it
   automatic?
