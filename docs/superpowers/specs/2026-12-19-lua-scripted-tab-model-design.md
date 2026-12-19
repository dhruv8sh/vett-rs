# Lua-scripted tab model and crate restructure

Status: approved direction (option 1, split runtime, plugins, `vett trust`). Decisions below
were made to the project's long-term benefit; none are deferred.

## Goals

1. Every tab, command and GUI page is defined in Luau: structure, row source, filters, maps,
   rules, key bindings, actions and hooks. First-party tabs use the same API as users.
2. All functionality is Rust. Luau only calls Rust *primitives* registered in one place.
   Users extend vett with Luau functions, hooks and out-of-process plugins, all of which
   reach the world only through the primitive registry.
3. Views are written per surface (TUI, GUI, mobile, ...) against that surface's widget set.
   Models (data, rules, hooks) run once, in the daemon.
4. Ultimate power without foot-guns: capabilities, trust, dry-run, confirmations, budgets,
   and readable errors are enforced by Rust, not by convention.
5. Stack before heap in the registry and binding layers.

## Non-goals

- Lua drawing primitives. Views compose a fixed, typed widget set; Rust draws.
- Native (dlopen) plugins. Plugins are processes speaking JSON-RPC.

## Crate layout

```
vett-core              domain types + adapter traits (unchanged role)
adapters/*             agent-*, forge-gh, vcs-git, build, store-sqlite, system (+ fs in engine)
vett-primitive-macro   #[primitive] proc macro
vett-engine            primitive registry, Cx, caps, errors, dry-run journal, erased dispatch
vett-plugin            JSON-RPC plugin host; plugin methods become primitives
vett-lua               Luau host: sandbox, loader, budgets, fn + hook registry, bindings
vett-protocol          wire types: model snapshots/deltas, actions, events, view state
vett-daemon            event bus, model runtime (vett-lua + vett-engine), pushes snapshots
vett-client            protocol client
vett-view              per-tab view runtime shared by frontends (view Luau, state, dispatch)
vett-tui / vett-gui    surface widget sets + renderers; no dependency on each other
lua/                   first-party packages (embedded with include_dir)
```

`vett-gui -> vett-tui` is removed. `vett-api` keeps the existing REST DTOs; primitives use
them as argument and result types where they already exist.

## Primitive registry (`vett-engine`, `vett-primitive-macro`)

- `#[primitive(ns = "pr", name = "list", caps = FORGE_READ, effect = Read)]` on an
  `async fn(cx: &Cx, args: A) -> Result<R, PrimError>` emits a `pub const` `PrimitiveDef`
  and a monomorphic Luau binding. Modules export `const PRIMITIVES: &[PrimitiveDef]`;
  the engine concatenates them into one `&'static` table. No linker sections, no
  life-before-main: the workspace forbids `unsafe`, and the table works on every target.
- Registry invariants are tested: names unique, sorted after build, `ns.name` matches
  `[a-z][a-z0-9_]*`, every mutating primitive supports dry-run, every primitive documented.
- `PrimitiveDef` is plain static data: names `&'static str`, `Caps` a `u64` bitflag set,
  `Effect` (`Read | Write | Destructive | External`), a `&'static Signature` for stubs/docs.
- Stack first: arguments decode with generated `FromLua`, borrowing strings; results encode
  with generated `IntoLua` straight into Luau tables; `Cx` is a stack value passed by
  reference; `PrimError` holds `Cow<'static, str>`. The type-erased path (plugins,
  `vett run`, protocol) stores futures in `StackFuture<_, 4096>`; an oversize future is a
  compile error unless the primitive is marked `boxed`. Luau's own values live on Luau's GC
  heap and mlua boxes async futures internally: documented, measured, not hidden.
- Tests: unit per primitive against `vett-testkit` fakes, trybuild UI tests for the macro,
  a registry snapshot (signature changes need a stubs update), a counting-allocator test
  for the binding layer.

## Capabilities, trust and safety (`vett-engine`)

- Sources: `FirstParty`, `UserGlobal`, `Project(root)`, `Plugin(name)`.
- Each package declares the caps it needs in its manifest. Granted = declared ∩ ceiling(source).
  Ceilings: first-party and user-global: all; project: read-only unless trusted;
  trusted project: what `vett trust` granted (`--allow exec,plugin,write,destructive`).
- `vett trust` stores the SHA-256 of the project's `.vett/` tree with the grant. Any change
  to the tree invalidates trust; the package does not load and the UI says why.
- Every `Write`/`Destructive`/`External` call goes through the dry-run journal: in dry-run
  the primitive records what it would do and returns a typed preview. `vett run --dry-run`
  and the UI's preview use this.
- `Destructive` calls outside an interactive action (hooks, `vett run` without `--yes`)
  require the manifest to list them under `confirm_free`; otherwise they fail with
  `NeedsConfirmation` carrying the preview.
- Budgets per call: instruction budget (Luau interrupt), wall-clock timeout, memory limit
  per runtime, hook recursion depth 4. Exceeding one is a typed error, never a hang.
- `vett.exec(cmd, args)`: no shell, argv only, cwd within the project, environment
  allowlisted, logged as an event, allowed by the `EXEC` cap and the per-project command
  allowlist in the trust grant.

## Luau host (`vett-lua`)

- Luau with `sandbox(true)`, `ALL_SAFE` stdlib, no `io`/`os.execute`/file `require`.
  `require` resolves only package-relative modules through the vett loader.
- Package = directory with `init.luau` returning `vett.package{ name, version, caps,
  confirm_free, plugins, tabs, commands, fns, hooks }`. Load order: first-party, user
  global (`<config>/lua`), project (`<repo>/.vett/lua`). Later packages may override a tab
  or fn by name only when they declare `overrides = { "tab:prs" }`; silent shadowing is an error.
- Registries: `vett.fn.register(name, fn)`, `vett.hook.on(event_kind, fn)`; names are
  namespaced by package (`pkg.name`), callable from rules, keys, other packages and
  `vett run pkg.name`.
- Type stubs (`vett.d.luau`) generated from the registry; `vett api stubs` writes them,
  `vett lua check` type-checks packages with them.
- Errors carry package, file, line and a Luau traceback; load errors never stop the daemon.

## Plugins (`vett-plugin`)

- Declared in a package manifest: `plugins = { jira = { cmd = { "vett-jira" } } }`.
  Requires the `PLUGIN` cap (trusted projects only when declared at project level).
- JSON-RPC 2.0 over stdio with `Content-Length` framing. `initialize` returns methods with
  argument/result schemas, effects and caps; they are registered as `plugin.<name>.<method>`
  primitives and get the same cap checks, dry-run contract and budgets.
- Supervised: per-call timeout, restart with exponential backoff, crash surfaced as an event.

## Models and views

- A tab model (daemon) declares: `source` (a primitive returning rows), `columns`,
  `query` (the shared query language), `rules` (first match tags a row, may prefill a
  prompt), `maps` (derived fields), `actions` (named, bound to primitives or fns) and
  `refresh_on` (event kinds). The daemon evaluates and pushes `ModelSnapshot`/`ModelDelta`.
- A tab view (frontend, per surface) is a Luau function from (snapshot, view state) to a
  widget tree from that surface's widget set, plus key bindings mapping to actions.
- Each tab instance owns its view state table: per-tab isolation is structural.
- First-party tabs (dashboard, reviews, prs, builds, tasks, milestones, worktrees, settings,
  graph) are packages under `lua/` with `model.luau`, `tui.luau`, `gui.luau`.

## Testing

- Rust: unit tests per crate, property tests for codecs (proptest), trybuild for macros,
  integration tests that load packages in a real Luau host against fakes.
- Luau: `vett lua test` runs `*_test.luau` with a `vett.test` harness and fake primitives.
- End to end: daemon + TUI script runs over first-party packages.

## Widget vocabulary (views)

Each surface defines its widget set as a serde enum tagged by `type` (with `LuauType`), and
renders it. TUI and GUI share this core vocabulary, so a tab's `tui.luau` and `gui.luau`
read alike; a surface may add widgets (the GUI adds `button` and `link`), never drop core
ones.

| `type` | fields | notes |
|---|---|---|
| `col`, `row` | `children`, `sizes?` (`{fill=n}`, `{len=n}`, `{pct=n}` each), `gap?` | layout |
| `block` | `child`, `title?`, `border?` (default true), `tone?` | panel |
| `split` | `dir` (`"h"`/`"v"`), `ratio` (0..1), `a`, `b` | two panes |
| `table` | `columns?` (keys; default the model's), `show_tags?`, `empty?`, `lines?` (rules between columns, default true), `align?` (`left`/`center`/`right`, default `center`) | the model's rows, cursor and selection |
| `list` | `items` (`{text, tone?, badge?, id?}`), `cursor?` | |
| `text` | `text`, `tone?`, `bold?`, `dim?`, `wrap?` | |
| `spans` | `spans` (`{text, tone?, bold?, dim?}`) | one rich line |
| `markdown` | `text` | |
| `badge` | `text`, `tone?` | |
| `kv` | `pairs` (`{key, value, tone?}`) | details |
| `progress` | `value` (0..1), `label?` | |
| `tree` | `nodes` (`{text, tone?, children?, id?}`), `cursor?` | dependency graphs |
| `form` | `id`, `fields` (`{key, label, kind: text/secret/select/check/multi, options?, value?, required?}`), `submit` (`{label, action, args?}`) | input; on submit the field values merge into the action's `args` |
| `hints` | none | the key help of the view's `keys` and built-ins |
| `empty` | `text` | |
| `grid` | `children`, `columns` (whole number from 1), `gap?`, `row_height?` | children left to right, top to bottom, in equal-width cells (card dashboards) |
| `tabs` | `pages` (`{title, child, badge?, tone?}`), `selected` (1-based), `select?` (`{state_key}`) | sub-pages; the view's state picks the page, the widget draws the titles and that page only (`walk`/`forms` see only it). GUI: with `select`, clicking a title sets `state[state_key] = index` through `run_effects`. TUI: the view binds keys (`ui.page_keys`); `select` is accepted and ignored |
| `scroll` | `child`, `offset?` (TUI rows), `max_height?` | a scrollable region. TUI: the child clipped from `offset`, with a scrollbar. GUI: `egui::ScrollArea` (ignores `offset`) |
| `card` | `title`, `value?` (big text), `subtitle?`, `tone?`, `child?` | a stat or summary tile, usually in a `grid` |
| `sidebar` | `side`, `main`, `width?` (TUI cells, default 24; GUI points, default 200), `position?` (`"left"` default / `"right"`) | a fixed-width side panel beside a flexible main area |
| `overlay` | `child` (the base), `top` (drawn centred over it), `width?`/`height?` (percent; default 60/50), `title?` | modal-style panels inside a tab (the shell's confirmation dialog is separate) |
| `spacer` | `size?` | empty space; in a `col`/`row` with no size for it, `size` cells (TUI) or points (GUI) |
| `button` (GUI) | `label`, `effect` (an effect table) | |
| `link` (GUI) | `text`, `url` | |

Rows never overflow. TUI: a `row` of short widgets (`badge`, one-line `text`, `spans`)
with no `sizes` lays each out at its own width and ends in `…` where the rest does not
fit, never cutting inside a character. GUI: a `row` whose children are all `button`s and
`link`s is a toolbar: items are measured, and those that do not fit move into a trailing
`⋯` menu whose items run the same effects (`ui.toolbar(buttons)` builds one).

Keys have a `short` name (one or two words) and a full `help`. `hints` shows the short
names (falling back to the first word of `help`; built-ins have short names too). When
they do not fit, the TUI shows as many as fit, in order, then `… ? more` (`?` opens the
help overlay); the GUI moves the rest into a `⋯` popup listing every key with its full
help. The help overlay (TUI) and that list (GUI) wrap each help to at most two lines and
cut the rest with `…`.

Tones are `info`, `success`, `warning`, `danger`, `muted`. A form's typing state lives in
Rust, per tab instance and form `id`; the view sees `state.forms[id]` (the current values).

The shells (TUI, GUI) own only: the tab bar from the catalogue, the query bar, focus
(projects), the confirmation dialog for `NeedsConfirmation`, notifications, and the effects
`copy`, `open_url`, `open_tab`. Everything inside a tab is its view.
