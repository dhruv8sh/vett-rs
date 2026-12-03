# Vett Profiles, Personas and Context Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let tasks, reviews and builds pick a persona, model/effort/permission mode and context through named profiles with layered defaults, and add build explain/fix plus automatic explains of failed PR/issue authoring.

**Architecture:** Pure types, TOML parsing and the five-level `resolve` live in a new `vett-core::selection` module. A `SelectionFiles` port (generalized from `GuideFiles`) is implemented in the daemon by `FsSelection` (evolved from `guides.rs`). Remembered defaults are settings keys. A `SelectionService` in core loads files, resolves, and freezes persona text and context into each job. Explains run through a new `ExplainAgent` port in their own queue.

**Tech Stack:** Rust 2024, Tokio, axum, rusqlite, toml 0.9, clap, ratatui.

**Spec:** `docs/superpowers/specs/2026-12-03-vett-profiles-personas-agents-design.md`

## Global Constraints

- Use `justrust` (`justrust check|test|clippy|build`) instead of cargo; do not pipe its output. `cargo fmt` is fine.
- `vett-core` does no I/O: no filesystem, no processes. Parsing TOML text is allowed (pure).
- Profiles, personas and context files are read only from the project's registered clone and user config dirs; never from PR checkouts, task worktrees, build staging trees or vett's own data dirs.
- Per-file cap: `MAX_GUIDE_BYTES` (256 KiB), renamed `MAX_SELECTION_FILE_BYTES`, same value. Total pasted text (persona + context files) ≤ 4 × that.
- `.claude/agents/*.md` personas: YAML frontmatter stripped, body pasted; unclosed frontmatter is refused.
- No native `claude --agent`. A profile key `agent` is an error pointing at `persona = ".claude/agents/NAME.md"`.
- `persona.review` and `profile.review` are mutually exclusive per scope: setting one clears the other.
- Explains are read-only, run at `low` effort unless effort was set by a flag or profile, and use their own queue limited by `explain.max_concurrent` (default 1).
- At most one automatic fix per failed build; a rebuild after a fix never triggers a fix.
- No audit record: do not persist the resolved selection on tasks/reviews/builds.
- `--json` writes exactly one API DTO or error envelope to stdout.

## Review Focus

1. A PR that adds `.vett/profiles/*.toml` or `.claude/agents/*.md` cannot affect its own review (Task 4, Task 17).
2. `resolve` precedence and context union, including `--no-context-defaults` (Task 2).
3. Migration moves only guide-shaped `context.review` entries (Task 5).
4. Explain/fix never loop (Task 14).
5. PR/issue explains skip classified failures (Task 15).

## File Structure

| File | Responsibility |
|---|---|
| `crates/vett-core/src/selection.rs` (new) | Types, `Profile::parse`, `resolve`, `split_frontmatter` |
| `crates/vett-core/src/services/selection.rs` (new) | Load levels, resolve, freeze persona/context |
| `crates/vett-core/src/services/explain.rs` (new) | Explain queue and triggers |
| `crates/vett-core/src/ports.rs` | `SelectionFiles` replaces `GuideFiles`; new `ExplainAgent` |
| `crates/vett-core/src/settings.rs` | New keys, `AgentClass::Build` |
| `crates/vett-core/src/services/settings.rs` | Mutual exclusion of `persona.review` / `profile.review` |
| `crates/vett-daemon/src/selection_fs.rs` (renamed from `guides.rs`) | `FsSelection` adapter |
| `crates/adapters/vett-store-sqlite/src/lib.rs` | Migration, build explanation columns |
| `crates/adapters/vett-agent-claude/src/explain.rs` (new) | `ExplainAgent` on claude |
| `crates/vett-api/src/dto.rs` | Selection DTOs |
| `crates/vett-daemon/src/routes/selection.rs` (new) | Catalog/profile/defaults/resolve routes |
| `crates/vett-client/src/lib.rs` | Client methods |
| `crates/vett-cli/src/commands/profile.rs` (new), `selection_args.rs` (new) | `vett profile`, shared flags |
| `crates/vett-tui/src/widgets/who.rs` (new) | Who/Context rows |

---

# Phase 1 — Core, adapter, migration, tasks and reviews

### Task 1: Selection types and profile parsing

**Files:**
- Create: `crates/vett-core/src/selection.rs`
- Modify: `crates/vett-core/src/lib.rs` (add `pub mod selection;`), `crates/vett-core/Cargo.toml` (add `toml.workspace = true`)
- Test: `crates/vett-core/tests/selection.rs`

**Interfaces:**
- Produces: `WorkKind`, `Origin`, `ProfileName`, `PersonaRef`, `OnFail`, `BuildPolicy`, `Profile`, `Profile::parse(name: ProfileName, origin: Origin, text: &str) -> Result<Profile, String>`, `split_frontmatter(text: &str) -> Result<&str, String>`, `MAX_SELECTION_FILE_BYTES`.

- [ ] **Step 1: Write the failing tests**

```rust
// crates/vett-core/tests/selection.rs
use vett_core::selection::*;

fn name(s: &str) -> ProfileName { s.parse().unwrap() }

#[test]
fn parses_a_full_profile() {
    let p = Profile::parse(name("strict"), Origin::Project, r#"
persona = ".vett/personas/strict.md"
model = "opus"
effort = "high"
permission_mode = "acceptEdits"
context = ["docs/arch.md"]
[build]
on_fail = "fix"
rebuild_after_fix = true
"#).unwrap();
    assert_eq!(p.persona.unwrap().path, ".vett/personas/strict.md");
    assert_eq!(p.model.as_deref(), Some("opus"));
    assert_eq!(p.effort.as_deref(), Some("high"));
    assert_eq!(p.permission_mode.as_deref(), Some("acceptEdits"));
    assert_eq!(p.context, vec!["docs/arch.md".to_string()]);
    assert_eq!(p.build.on_fail, Some(OnFail::Fix));
    assert_eq!(p.build.rebuild_after_fix, Some(true));
}

#[test]
fn an_agent_key_points_at_persona() {
    let e = Profile::parse(name("x"), Origin::User, "agent = \"reviewer\"").unwrap_err();
    assert!(e.contains("persona = \".claude/agents/reviewer.md\""), "{e}");
}

#[test]
fn unknown_keys_and_bad_enums_are_errors() {
    assert!(Profile::parse(name("x"), Origin::User, "colour = 1").is_err());
    assert!(Profile::parse(name("x"), Origin::User, "effort = \"huge\"").is_err());
    assert!(Profile::parse(name("x"), Origin::User, "permission_mode = \"yolo\"").is_err());
    assert!(Profile::parse(name("x"), Origin::User, "[build]\non_fail = \"retry\"").is_err());
}

#[test]
fn profile_names_reject_paths_and_hidden_chars() {
    assert!("a/b".parse::<ProfileName>().is_err());
    assert!("a\u{200b}b".parse::<ProfileName>().is_err());
    assert!("ok_name-1.2".parse::<ProfileName>().is_ok());
}

#[test]
fn frontmatter_is_split_and_unclosed_is_refused() {
    assert_eq!(split_frontmatter("---\nname: r\n---\n\nBody\n").unwrap(), "Body\n");
    assert_eq!(split_frontmatter("Body only\n").unwrap(), "Body only\n");
    assert!(split_frontmatter("---\nname: r\nBody\n").is_err());
}
```

- [ ] **Step 2: Run to verify failure**

Run: `justrust test -p vett-core --test selection`
Expected: FAIL to compile (`selection` module missing).

- [ ] **Step 3: Implement**

```rust
// crates/vett-core/src/selection.rs
//! Profiles, personas and context: what a piece of agent work runs as. Pure.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::review::is_hidden_char;
use crate::settings::{EFFORTS, PERMISSION_MODES};

pub const MAX_SELECTION_FILE_BYTES: u64 = crate::review::MAX_GUIDE_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkKind { Task, Review, Build }

impl WorkKind {
    pub const ALL: [WorkKind; 3] = [Self::Task, Self::Review, Self::Build];
    pub fn as_str(self) -> &'static str {
        match self { Self::Task => "task", Self::Review => "review", Self::Build => "build" }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin { Project, User }

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProfileName(String);

impl FromStr for ProfileName {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let ok = !s.is_empty()
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            && !s.chars().any(is_hidden_char)
            && s != "." && s != "..";
        if ok { Ok(Self(s.to_string())) } else { Err(format!("`{s}` is not a valid name (letters, digits, `.`, `_`, `-`)")) }
    }
}
impl TryFrom<String> for ProfileName { type Error = String; fn try_from(s: String) -> Result<Self, String> { s.parse() } }
impl From<ProfileName> for String { fn from(n: ProfileName) -> String { n.0 } }
impl fmt::Display for ProfileName { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) } }
impl ProfileName { pub fn as_str(&self) -> &str { &self.0 } }

/// A persona file: `path` relative to its origin's root (`/`-separated), or a bare name
/// resolved by the adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaRef { pub origin: Option<Origin>, pub path: String }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnFail { Explain, Fix, Off }

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildPolicy { pub on_fail: Option<OnFail>, pub rebuild_after_fix: Option<bool> }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: ProfileName,
    pub origin: Origin,
    pub persona: Option<PersonaRef>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub context: Vec<String>,
    pub build: BuildPolicy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    persona: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    permission_mode: Option<String>,
    #[serde(default)]
    context: Vec<String>,
    #[serde(default)]
    build: WireBuild,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WireBuild { on_fail: Option<OnFail>, rebuild_after_fix: Option<bool> }

impl Profile {
    pub fn parse(name: ProfileName, origin: Origin, text: &str) -> Result<Profile, String> {
        if text.chars().any(is_hidden_char) {
            return Err("the profile contains hidden characters".into());
        }
        let w: Wire = toml::from_str(text).map_err(|e| e.to_string())?;
        if let Some(agent) = w.agent {
            return Err(format!(
                "`agent` is not supported (native agents are not available); use \
                 persona = \".claude/agents/{agent}.md\""
            ));
        }
        if let Some(e) = &w.effort { one_of("effort", e, EFFORTS)?; }
        if let Some(m) = &w.permission_mode { one_of("permission_mode", m, PERMISSION_MODES)?; }
        Ok(Profile {
            name, origin,
            persona: w.persona.map(|path| PersonaRef { origin: None, path }),
            model: w.model.filter(|m| !m.is_empty()),
            effort: w.effort,
            permission_mode: w.permission_mode,
            context: w.context,
            build: BuildPolicy { on_fail: w.build.on_fail, rebuild_after_fix: w.build.rebuild_after_fix },
        })
    }
}

fn one_of(key: &str, v: &str, allowed: &[&str]) -> Result<(), String> {
    if allowed.contains(&v) { Ok(()) } else { Err(format!("{key} = \"{v}\": expected one of {}", allowed.join(", "))) }
}

/// The body of a Markdown file without its YAML frontmatter. Text that does not start with
/// `---` is returned whole; a block that never closes is an error.
pub fn split_frontmatter(text: &str) -> Result<&str, String> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !(body.starts_with("---\n") || body.starts_with("---\r\n")) {
        return Ok(text);
    }
    let stripped = crate::review::strip_frontmatter(text);
    if std::ptr::eq(stripped, text) { Err("the frontmatter block (`---`) is never closed".into()) } else { Ok(stripped) }
}
```

Make `EFFORTS` (already `pub`) and `PERMISSION_MODES` reachable; `is_hidden_char` is already `pub` in `review.rs`.

- [ ] **Step 4: Run tests**

Run: `justrust test -p vett-core --test selection`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/vett-core && git commit -m "feat(core): profile and persona types with TOML parsing"
```

### Task 2: Pure resolution

**Files:**
- Modify: `crates/vett-core/src/selection.rs`
- Test: `crates/vett-core/tests/selection.rs`

**Interfaces:**
- Consumes: Task 1 types.
- Produces:
  - `ContextOrigin { Mention, Flag, Profile(ProfileName), Default, Automatic }`
  - `ContextItem::{File { path: String, origin: ContextOrigin }, Generated { label: String, text: String }}`
  - `SelectionRequest { profile: Option<ProfileName>, persona: Option<String>, model: Option<String>, effort: Option<String>, permission_mode: Option<String>, context: Vec<String>, no_context_defaults: bool, on_fail: Option<OnFail> }` (`Default`)
  - `BuiltinDefaults { model: Option<String>, effort: Option<String>, permission_mode: Option<String>, context: Vec<String> }`
  - `ResolvedSelection { kind, profile: Option<(ProfileName, Origin)>, persona: Option<PersonaRef>, model, effort, permission_mode, context: Vec<ContextItem>, on_fail: OnFail, rebuild_after_fix: bool, effort_explicit: bool }`
  - `resolve(kind, &SelectionRequest, chosen: Option<&Profile>, project_default: Option<&Profile>, user_default: Option<&Profile>, builtin: &BuiltinDefaults) -> ResolvedSelection`

- [ ] **Step 1: Write the failing tests** (append)

```rust
fn prof(n: &str, f: impl FnOnce(&mut Profile)) -> Profile {
    let mut p = Profile::parse(name(n), Origin::Project, "").unwrap();
    f(&mut p); p
}
fn builtin() -> BuiltinDefaults {
    BuiltinDefaults { model: None, effort: Some("medium".into()), permission_mode: Some("default".into()), context: vec!["b.md".into()] }
}

#[test]
fn first_level_wins_per_field() {
    let chosen = prof("c", |p| p.model = Some("opus".into()));
    let proj = prof("p", |p| { p.model = Some("sonnet".into()); p.effort = Some("high".into()); });
    let user = prof("u", |p| p.permission_mode = Some("plan".into()));
    let req = SelectionRequest::default();
    let r = resolve(WorkKind::Task, &req, Some(&chosen), Some(&proj), Some(&user), &builtin());
    assert_eq!(r.model.as_deref(), Some("opus"));
    assert_eq!(r.effort.as_deref(), Some("high"));
    assert_eq!(r.permission_mode.as_deref(), Some("plan"));
    assert_eq!(r.profile.unwrap().0.as_str(), "c");
    assert!(r.effort_explicit);
}

#[test]
fn flags_beat_profiles_and_builtin_effort_is_not_explicit() {
    let req = SelectionRequest { model: Some("haiku".into()), ..Default::default() };
    let p = prof("c", |p| p.model = Some("opus".into()));
    let r = resolve(WorkKind::Build, &req, Some(&p), None, None, &builtin());
    assert_eq!(r.model.as_deref(), Some("haiku"));
    assert_eq!(r.effort.as_deref(), Some("medium"));
    assert!(!r.effort_explicit);
}

#[test]
fn context_is_a_union_and_no_context_defaults_keeps_flags() {
    let c = prof("c", |p| p.context = vec!["c.md".into(), "x.md".into()]);
    let d = prof("d", |p| p.context = vec!["x.md".into()]);
    let req = SelectionRequest { context: vec!["f.md".into()], ..Default::default() };
    let r = resolve(WorkKind::Task, &req, Some(&c), Some(&d), None, &builtin());
    let paths: Vec<_> = r.context.iter().filter_map(|i| match i { ContextItem::File { path, .. } => Some(path.as_str()), _ => None }).collect();
    assert_eq!(paths, ["f.md", "c.md", "x.md", "b.md"]);
    let req = SelectionRequest { context: vec!["f.md".into()], no_context_defaults: true, ..Default::default() };
    let r = resolve(WorkKind::Task, &req, Some(&c), Some(&d), None, &builtin());
    assert_eq!(r.context.len(), 1);
}

#[test]
fn reviews_ignore_permission_mode_and_builds_default_to_explain() {
    let p = prof("c", |p| p.permission_mode = Some("bypassPermissions".into()));
    let r = resolve(WorkKind::Review, &SelectionRequest::default(), Some(&p), None, None, &builtin());
    assert_eq!(r.permission_mode, None);
    let r = resolve(WorkKind::Build, &SelectionRequest::default(), None, None, None, &builtin());
    assert_eq!(r.on_fail, OnFail::Explain);
    assert!(!r.rebuild_after_fix);
}

#[test]
fn explicit_persona_replaces_profile_persona() {
    let p = prof("c", |p| p.persona = Some(PersonaRef { origin: None, path: "a.md".into() }));
    let req = SelectionRequest { persona: Some("b".into()), ..Default::default() };
    let r = resolve(WorkKind::Review, &req, Some(&p), None, None, &builtin());
    assert_eq!(r.persona.unwrap().path, "b");
}
```

- [ ] **Step 2: Run** `justrust test -p vett-core --test selection` — Expected: FAIL to compile.

- [ ] **Step 3: Implement** (append to `selection.rs`)

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "profile", rename_all = "snake_case")]
pub enum ContextOrigin { Mention, Flag, Profile(ProfileName), Default, Automatic }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContextItem {
    File { path: String, origin: ContextOrigin },
    Generated { label: String, text: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionRequest {
    pub profile: Option<ProfileName>,
    pub persona: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub context: Vec<String>,
    pub no_context_defaults: bool,
    pub on_fail: Option<OnFail>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuiltinDefaults {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub context: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSelection {
    pub kind: WorkKind,
    pub profile: Option<(ProfileName, Origin)>,
    pub persona: Option<PersonaRef>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub context: Vec<ContextItem>,
    pub on_fail: OnFail,
    pub rebuild_after_fix: bool,
    pub effort_explicit: bool,
}

pub fn resolve(
    kind: WorkKind,
    req: &SelectionRequest,
    chosen: Option<&Profile>,
    project_default: Option<&Profile>,
    user_default: Option<&Profile>,
    builtin: &BuiltinDefaults,
) -> ResolvedSelection {
    let levels: Vec<&Profile> = [chosen, project_default, user_default].into_iter().flatten().collect();
    let pick = |f: fn(&Profile) -> Option<String>| levels.iter().find_map(|p| f(p));
    let effort_from_levels = req.effort.clone().or_else(|| pick(|p| p.effort.clone()));
    let effort_explicit = effort_from_levels.is_some();
    let mut context: Vec<ContextItem> = Vec::new();
    let mut push = |path: &str, origin: ContextOrigin| {
        if !context.iter().any(|i| matches!(i, ContextItem::File { path: p, .. } if p == path)) {
            context.push(ContextItem::File { path: path.to_string(), origin });
        }
    };
    for p in &req.context { push(p, ContextOrigin::Flag); }
    if !req.no_context_defaults {
        for p in &levels { for c in &p.context { push(c, ContextOrigin::Profile(p.name.clone())); } }
        for c in &builtin.context { push(c, ContextOrigin::Default); }
    }
    ResolvedSelection {
        kind,
        profile: levels.first().map(|p| (p.name.clone(), p.origin)),
        persona: req.persona.clone().map(|path| PersonaRef { origin: None, path })
            .or_else(|| levels.iter().find_map(|p| p.persona.clone())),
        model: req.model.clone().or_else(|| pick(|p| p.model.clone())).or_else(|| builtin.model.clone()),
        effort: effort_from_levels.or_else(|| builtin.effort.clone()),
        permission_mode: match kind {
            WorkKind::Review => None,
            _ => req.permission_mode.clone().or_else(|| pick(|p| p.permission_mode.clone())).or_else(|| builtin.permission_mode.clone()),
        },
        context,
        on_fail: req.on_fail.or_else(|| levels.iter().find_map(|p| p.build.on_fail)).unwrap_or(OnFail::Explain),
        rebuild_after_fix: levels.iter().find_map(|p| p.build.rebuild_after_fix).unwrap_or(false),
        effort_explicit,
    }
}
```

`@file` mentions are added by the task service (Task 8) as `ContextOrigin::Mention`, and automatic items (log, diff) by the explain/fix services, after `resolve`.

- [ ] **Step 4: Run** `justrust test -p vett-core --test selection` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(core): resolve a selection across five levels"`

### Task 3: Settings keys and mutual exclusion

**Files:**
- Modify: `crates/vett-core/src/settings.rs`, `crates/vett-core/src/services/settings.rs`
- Test: `crates/vett-core/tests/settings.rs`

**Interfaces:**
- Produces: keys `profile.task`, `profile.review`, `profile.build` (`Kind::Text`, default `""`, section `Agents`), `persona.review` (`Kind::Text`, default `""`), `agent.build.{agent,model,effort}` via `profile!("build", EFFORTS, "medium")`, `context.build` via `files(...)`, `explain.max_concurrent` (`Kind::Int { min: 1, max: 16 }`, default `1`, global only); `AgentClass::Build` (add to `ALL`, `as_str() == "build"`). `SettingsService::set` returns `Resolved` plus a `cleared: Option<&'static str>` field added to `Resolved` (`None` normally).

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test]
async fn setting_profile_review_clears_persona_review_at_the_same_scope() {
    let (svc, project) = service_with_project().await; // existing helper in this file
    let scope = Scope::Project(project);
    svc.set(scope, "persona.review", json!(".vett/personas/strict.md")).await.unwrap();
    let r = svc.set(scope, "profile.review", json!("strict")).await.unwrap();
    assert_eq!(r.cleared, Some("persona.review"));
    assert_eq!(svc.get(scope, "persona.review").await.unwrap().value, json!(""));
    // other scope untouched
    svc.set(Scope::Global, "persona.review", json!(".vett/prompts/review.md")).await.unwrap();
    svc.set(scope, "persona.review", json!(".vett/personas/strict.md")).await.unwrap();
    assert_eq!(svc.get(scope, "profile.review").await.unwrap().value, json!(""));
    assert_eq!(svc.get(Scope::Global, "persona.review").await.unwrap().value, json!(".vett/prompts/review.md"));
}

#[test]
fn new_keys_exist_with_defaults() {
    for k in ["profile.task", "profile.review", "profile.build", "persona.review",
              "agent.build.agent", "agent.build.model", "agent.build.effort", "context.build",
              "explain.max_concurrent"] {
        assert!(vett_core::settings::def(k).is_some(), "{k}");
    }
}

#[tokio::test]
async fn profile_names_are_validated() {
    let (svc, project) = service_with_project().await;
    assert!(svc.set(Scope::Project(project), "profile.task", json!("a/b")).await.is_err());
}
```

If `service_with_project` does not exist in `tests/settings.rs`, add it there using `vett_testkit::fakes` (`MemStore`, a fake `GuideFiles`) the same way the file's existing service tests construct `SettingsService`.

- [ ] **Step 2: Run** `justrust test -p vett-core --test settings` — Expected: FAIL.
- [ ] **Step 3: Implement**
  - Add the defs to `SETTINGS` next to their sections; add `BUILD_PROFILE` and `AgentClass::Build`; update `keys_are_unique_and_profiles_complete`.
  - In `validate`, for keys starting with `profile.`, a non-empty value must parse as `ProfileName`.
  - `explain.max_concurrent`: refuse `Scope::Project` in `SettingsService::set` with `invalid("explain.max_concurrent is global only")`.
  - In `SettingsService::set`, after storing: 
    ```rust
    let other = match def.key { "persona.review" => Some("profile.review"), "profile.review" => Some("persona.review"), _ => None };
    let non_empty = value.as_str().is_some_and(|s| !s.is_empty());
    let mut cleared = None;
    if let (Some(other), true) = (other, non_empty) {
        if self.store.delete_setting(scope, other).await? { cleared = Some(other); }
    }
    let mut r = self.resolve(scope, def).await?; r.cleared = cleared; Ok(r)
    ```
- [ ] **Step 4: Run** `justrust test -p vett-core` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(settings): profile defaults, review persona, build agent and explain limit"`

### Task 4: `SelectionFiles` port and `FsSelection` adapter

**Files:**
- Modify: `crates/vett-core/src/ports.rs` (rename `GuideFiles` → `SelectionFiles`, extend), all `GuideFiles` users (`services/settings.rs`, `services/reviews.rs`, `services/authoring.rs`, `vett-testkit/src/fakes.rs`)
- Rename: `crates/vett-daemon/src/guides.rs` → `crates/vett-daemon/src/selection_fs.rs`; `FsGuides` → `FsSelection`; update `state.rs`, `lib.rs`
- Test: unit tests inside `selection_fs.rs` (existing pattern)

**Interfaces:**
- Consumes: Task 1 types.
- Produces:
```rust
pub struct ProfileEntry { pub name: ProfileName, pub origin: Origin, pub path: PathBuf, pub shadowed: bool, pub error: Option<String> }
pub struct PersonaEntry { pub name: String, pub origin: Origin, pub path: PathBuf, pub size: u64, pub shadowed: bool }
#[async_trait]
pub trait SelectionFiles: Send + Sync {
    async fn candidates(&self, root: &Path) -> Result<Vec<GuideCandidate>, PortError>; // kept for the shim
    async fn read(&self, root: &Path, path: &str) -> Result<ReviewGuide, PortError>;   // kept: context files
    async fn profiles(&self, project: Option<&Path>) -> Result<Vec<ProfileEntry>, PortError>;
    async fn personas(&self, project: Option<&Path>) -> Result<Vec<PersonaEntry>, PortError>;
    async fn read_profile(&self, project: Option<&Path>, name: &ProfileName) -> Result<Profile, PortError>;
    async fn read_persona(&self, project: Option<&Path>, persona: &PersonaRef) -> Result<String, PortError>;
}
```
`FsSelection::new(own: impl IntoIterator<Item = PathBuf>, user: UserDirs)` where `UserDirs { profiles: PathBuf, personas: PathBuf, agents: PathBuf }` comes from `vett-paths` (`~/.config/vett/profiles`, `~/.config/vett/personas`, `~/.claude/agents`; add `vett_paths::user_selection_dirs()`).

Persona lookup order: project `.vett/personas/NAME.md`, project `.claude/agents/NAME.md`, user `personas/NAME.md`, user `agents/NAME.md`; `.vett/prompts/review.md` is listed as name `review` (legacy) after `.vett/personas/review.md`. A `PersonaRef.path` containing `/` is a path in the clone. Text from any `.claude/agents` file goes through `split_frontmatter`; `Err` → `PortErrorKind::Invalid`. Profiles: project wins, the user entry is listed with `shadowed: true`.

- [ ] **Step 1: Write failing tests** in `selection_fs.rs` `mod tests`, reusing the file's temp-dir helpers:

```rust
#[tokio::test]
async fn personas_from_all_roots_with_shadowing_and_frontmatter_stripped() {
    let (proj, user) = (tempdir(), tempdir());
    write(proj.path(), ".claude/agents/reviewer.md", "---\ntools: Bash\n---\nBe strict.\n");
    write(user.path(), "agents/reviewer.md", "user version");
    write(user.path(), "personas/calm.md", "Be calm.");
    let fs = FsSelection::new([], dirs(user.path()));
    let list = fs.personas(Some(proj.path())).await.unwrap();
    let r: Vec<_> = list.iter().map(|p| (p.name.as_str(), p.origin, p.shadowed)).collect();
    assert!(r.contains(&("reviewer", Origin::Project, false)));
    assert!(r.contains(&("reviewer", Origin::User, true)));
    assert!(r.contains(&("calm", Origin::User, false)));
    let text = fs.read_persona(Some(proj.path()), &PersonaRef { origin: None, path: "reviewer".into() }).await.unwrap();
    assert_eq!(text, "Be strict.\n");
}

#[tokio::test]
async fn unclosed_frontmatter_is_refused() {
    let (proj, user) = (tempdir(), tempdir());
    write(proj.path(), ".claude/agents/bad.md", "---\ntools: x\nbody");
    let fs = FsSelection::new([], dirs(user.path()));
    let e = fs.read_persona(Some(proj.path()), &PersonaRef { origin: None, path: "bad".into() }).await.unwrap_err();
    assert_eq!(e.kind, PortErrorKind::Invalid);
}

#[tokio::test]
async fn broken_profile_is_an_entry_error_and_project_shadows_user() {
    let (proj, user) = (tempdir(), tempdir());
    write(proj.path(), ".vett/profiles/strict.toml", "model = \"opus\"");
    write(user.path(), "profiles/strict.toml", "model = \"haiku\"");
    write(user.path(), "profiles/broken.toml", "model = ");
    let fs = FsSelection::new([], dirs(user.path()));
    let list = fs.profiles(Some(proj.path())).await.unwrap();
    assert!(list.iter().any(|p| p.name.as_str() == "broken" && p.error.is_some()));
    assert!(list.iter().any(|p| p.name.as_str() == "strict" && p.origin == Origin::User && p.shadowed));
    let p = fs.read_profile(Some(proj.path()), &"strict".parse().unwrap()).await.unwrap();
    assert_eq!(p.model.as_deref(), Some("opus"));
}

#[tokio::test]
async fn symlink_escapes_oversize_and_own_dirs_are_refused() {
    let (proj, user, outside) = (tempdir(), tempdir(), tempdir());
    write(outside.path(), "evil.toml", "model = \"x\"");
    std::fs::create_dir_all(proj.path().join(".vett/profiles")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("evil.toml"), proj.path().join(".vett/profiles/evil.toml")).unwrap();
    write(proj.path(), ".vett/personas/big.md", &"x".repeat(MAX_SELECTION_FILE_BYTES as usize + 1));
    let fs = FsSelection::new([proj.path().to_path_buf()], dirs(user.path()));
    assert!(fs.read_profile(Some(proj.path()), &"evil".parse().unwrap()).await.is_err());
    let fs = FsSelection::new([], dirs(user.path()));
    assert!(fs.read_profile(Some(proj.path()), &"evil".parse().unwrap()).await.is_err());
    assert!(fs.read_persona(Some(proj.path()), &PersonaRef { origin: None, path: "big".into() }).await.is_err());
}
```

(`write` creates parent dirs; `dirs(root)` builds `UserDirs` under `root`.)

- [ ] **Step 2: Run** `justrust test -p vett-daemon selection_fs` — Expected: FAIL.
- [ ] **Step 3: Implement** by generalizing `locate`/`read_except` to take any root (project clone or a user dir) and reusing them for every file; listing reads each directory with `read_dir`, `.md`/`.toml` extension, stem parsed as `ProfileName` (skip invalid stems). Rename `MAX_GUIDE_BYTES` uses to `MAX_SELECTION_FILE_BYTES`. Keep the existing `candidates`/`read` tests passing.
- [ ] **Step 4: Run** `justrust test -p vett-daemon` and `justrust check` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(daemon): discover profiles and personas from the clone and user dirs"`

### Task 5: Store migration `context.review` → `persona.review`

**Files:**
- Modify: `crates/adapters/vett-store-sqlite/src/lib.rs` (append to `MIGRATIONS`)
- Test: `crates/adapters/vett-store-sqlite/tests/store.rs`

- [ ] **Step 1: Failing test**

```rust
#[test]
fn guide_shaped_review_context_becomes_the_review_persona() {
    let db = open_at_version(MIGRATIONS_BEFORE_PERSONA); // helper: run migrations up to N
    insert_setting(&db, "p1", "context.review", r#"[".claude/agents/code-review.md","docs/x.md",".vett/prompts/review.md"]"#);
    insert_setting(&db, "p2", "context.review", r#"["docs/y.md"]"#);
    insert_setting(&db, "p3", "context.review", "[]");
    migrate(&db);
    assert_eq!(setting(&db, "p1", "persona.review"), Some(r#"".claude/agents/code-review.md""#.into()));
    assert_eq!(setting(&db, "p1", "context.review"), Some(r#"["docs/x.md",".vett/prompts/review.md"]"#.into()));
    assert_eq!(setting(&db, "p2", "persona.review"), None);
    assert_eq!(setting(&db, "p3", "persona.review"), None);
}
```

Add the helpers (`open_at_version`, `insert_setting`, `setting`, `migrate`) to the test file if absent, using a raw `rusqlite::Connection` and the crate's public migration entry point.

- [ ] **Step 2: Run** `justrust test -p vett-store-sqlite --test store guide_shaped` — FAIL.
- [ ] **Step 3: Implement** — append:

```sql
-- The first guide-shaped review context file becomes the review persona.
CREATE TEMP TABLE guide_move AS
SELECT s.scope AS scope, (
    SELECT j.value FROM json_each(s.value) j
    WHERE j.value = '.vett/prompts/review.md'
       OR (j.value LIKE '.claude/agents/%.md' AND lower(substr(j.value, 16)) LIKE '%review%')
    ORDER BY j.key LIMIT 1) AS path
FROM settings s WHERE s.key = 'context.review';
INSERT INTO settings (scope, key, value)
    SELECT scope, 'persona.review', json_quote(path) FROM guide_move WHERE path IS NOT NULL;
UPDATE settings SET value = (
    SELECT json_group_array(j.value) FROM json_each(settings.value) j
    WHERE j.value <> (SELECT path FROM guide_move g WHERE g.scope = settings.scope))
WHERE key = 'context.review'
  AND scope IN (SELECT scope FROM guide_move WHERE path IS NOT NULL);
DROP TABLE guide_move;
```

- [ ] **Step 4: Run** `justrust test -p vett-store-sqlite` — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(store): move remembered review guides to the review persona"`

### Task 6: `SelectionService`

**Files:**
- Create: `crates/vett-core/src/services/selection.rs`; modify `services/mod.rs`
- Test: `crates/vett-core/tests/selection_service.rs`

**Interfaces:**
- Consumes: `SelectionFiles`, `SettingsService`, `resolve`.
- Produces:
```rust
pub struct Prepared { pub selection: ResolvedSelection, pub persona_text: Option<String>, pub context_files: Vec<ReviewGuide> }
impl SelectionService {
    pub fn new(files: Arc<dyn SelectionFiles>, settings: Arc<SettingsService>, store: Arc<dyn Store>) -> Self;
    pub async fn resolve(&self, project: ProjectId, kind: WorkKind, req: &SelectionRequest) -> CoreResult<ResolvedSelection>;
    pub async fn prepare(&self, project: ProjectId, kind: WorkKind, req: &SelectionRequest) -> CoreResult<Prepared>;
}
```
Level 3 = project-scope `profile.<kind>`; for `Review`, when empty, project-scope `persona.review` becomes `Profile { name: "persona.review", persona: Some(..), .. }`. Level 4 = global-scope the same way. Level 5 = `settings.profile(Some(project), class)` + `context_files(project, action)` where `Task→(Launch,"launch")`, `Review→(Review,"review")`, `Build→(Build,"build")`. Errors: a missing named profile → `CoreError::Invalid` with message `profile.<kind> names `{name}`, which does not exist` and hint `vett profile default <kind> --forget`; broken → the parse error with the file path. `prepare` reads persona and each context file; if `persona_text.len() + Σ context sizes > 4 * MAX_SELECTION_FILE_BYTES` → `CoreError::Invalid("the persona and context files total N KiB; the limit is 1024 KiB")`.

- [ ] **Step 1: Failing tests** using a fake `SelectionFiles` (add `FakeSelectionFiles` to `vett-testkit/src/fakes.rs` holding `BTreeMap<String, Profile>` and `BTreeMap<String, String>` personas):

```rust
#[tokio::test]
async fn project_default_profile_applies_and_flag_overrides() { /* set profile.task=strict (model opus) → resolve → opus; with req.model=haiku → haiku */ }
#[tokio::test]
async fn review_persona_setting_is_an_implicit_default() { /* persona.review=a.md, no profile.review → persona a.md; prepare → persona_text from fake */ }
#[tokio::test]
async fn a_missing_default_profile_is_an_error_with_a_forget_hint() { /* profile.build=gone → Invalid, hint contains "--forget" */ }
#[tokio::test]
async fn total_size_over_limit_is_refused() { /* persona 600 KiB + context 600 KiB → Invalid */ }
```

Write each body fully, constructing `SettingsService` with `MemStore` and the fake; assert exact values as the comments state.

- [ ] **Step 2: Run** `justrust test -p vett-core --test selection_service` — FAIL.
- [ ] **Step 3: Implement** as specified above.
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(core): selection service loads, resolves and freezes persona and context"`

### Task 7: Reviews use the selection (and the guide shim)

**Files:**
- Modify: `crates/vett-core/src/review.rs` (`ReviewSpec`: add `persona: Option<String>`, `context: Vec<ReviewGuide>`), `crates/vett-core/src/services/reviews.rs`, `crates/adapters/vett-agent-claude/src/lib.rs` (`build_prompt`), `crates/vett-api/src/dto.rs` (review start request gains `#[serde(flatten, default)] selection: SelectionRequestDto`), `crates/vett-daemon/src/routes/reviews.rs`
- Test: `crates/vett-core/tests/reviews.rs`, `crates/adapters/vett-agent-claude/src/tests.rs`

**Behavior:**
- Review start calls `SelectionService::prepare(project, Review, req)`. When the request has the legacy `guide` (`GuideSelectionDto::Path`), treat it as `req.persona = Some(path)`; `GuideSelectionDto::None` → no persona and skip levels 3–4 persona. The frozen `persona_text` fills `ReviewSpec.persona` and the existing `guide` field (`ReviewGuide { path, content }`) so stored `guide_path`/`guide_content` keep working.
- `build_prompt` renders `## Persona\n\n{text}\n\n` first when `persona` is set, then the existing body, then a `## Context` section listing each context file's content in a fenced block headed by its path. The existing "with a guide the prompt defers to it" behavior applies to the persona.
- Shim: `GET/PUT/DELETE /v1/projects/{p}/review-guides` map to `personas()` / `set persona.review` / `unset persona.review`; responses add `warnings: ["deprecated: use `vett profile default review` or `vett config set persona.review`"]`.

- [ ] **Step 1: Failing tests**
```rust
// vett-agent-claude/src/tests.rs
#[test]
fn the_persona_section_comes_first_and_context_follows_the_body() {
    let mut spec = spec_fixture();
    spec.persona = Some("Be strict.".into());
    spec.context = vec![ReviewGuide { path: "docs/arch.md".into(), content: "ARCH".into() }];
    let p = build_prompt(&spec, Path::new("/in"));
    assert!(p.starts_with("## Persona\n\nBe strict.\n"));
    let body = p.find("## Context").unwrap();
    assert!(p[body..].contains("docs/arch.md") && p[body..].contains("ARCH"));
}
// vett-core/tests/reviews.rs
#[tokio::test]
async fn a_review_profile_sets_model_effort_and_persona() { /* profile.review=strict(model opus, effort high, persona p) → started ReviewSpec has model opus, effort High, persona text */ }
#[tokio::test]
async fn the_review_guides_shim_writes_persona_review() { /* PUT guide path → settings persona.review == path */ }
```
- [ ] **Step 2: Run** `justrust test -p vett-agent-claude -p vett-core` — FAIL.
- [ ] **Step 3: Implement** as described; remove the old `resolve_guides`/`guide_for` context-based lookup in `services/reviews.rs` in favor of `SelectionService`.
- [ ] **Step 4: Run** `justrust test` — PASS (fix existing review tests that assumed `context.review` holds the guide by moving their fixture to `persona.review`).
- [ ] **Step 5: Commit** `git commit -am "feat(review): persona and context from the resolved selection"`

### Task 8: Task launch uses the selection

**Files:**
- Modify: `crates/vett-launch/src/lib.rs` (`Request`: add `persona: Option<String>`; `full_prompt` prepends `## Persona\n\n{text}\n\n` when set; `claude_argv` unchanged order), `crates/vett-daemon/src/agent.rs` and `crates/vett-daemon/src/routes/tasks.rs` (launch request gains flattened `SelectionRequestDto`), `crates/vett-cli/src/commands/launch.rs` (builds the request through the daemon's resolved selection)
- Test: `crates/vett-launch/src/lib.rs` tests, `crates/vett-daemon` route test

**Behavior:** the launch handler calls `prepare(project, Task, req)`; `@file` mentions from the prompt (`refs::extract`) are added as `ContextItem::File { origin: Mention }` before profile items; context files become `Attached` via `refs::attach`; `mode` from `permission_mode` (bypass still asks, existing `confirmations`); `effort`, `model` from the selection.

- [ ] **Step 1: Failing tests**
```rust
#[test]
fn the_persona_comes_before_the_prompt() {
    let mut req = request_fixture();
    req.persona = Some("Be terse.".into());
    assert!(req.full_prompt().starts_with("## Persona\n\nBe terse.\n\n"));
}
```
plus a daemon route test: a project with `.vett/profiles/fast.toml` (`model = "haiku"`, `effort = "low"`) and `profile.task = "fast"` launches with argv containing `--model haiku --effort low` (use the existing fake terminal/launch capture in daemon tests).
- [ ] **Step 2: Run** `justrust test -p vett-launch -p vett-daemon` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(launch): tasks take profile, persona and context"`

### Task 9: Selection API, routes and client

**Files:**
- Modify: `crates/vett-api/src/dto.rs`; create `crates/vett-daemon/src/routes/selection.rs`, register in `routes/mod.rs`; modify `crates/vett-client/src/lib.rs`
- Test: `crates/vett-api` serde tests; `crates/vett-daemon` route tests

**Interfaces (DTOs):**
```rust
pub struct SelectionRequestDto { #[serde(default)] pub profile: Option<String>, pub persona: Option<String>, pub model: Option<String>, pub effort: Option<String>, pub permission_mode: Option<String>, #[serde(default)] pub context: Vec<String>, #[serde(default)] pub no_context_defaults: bool, pub on_fail: Option<String> }
pub struct SelectionEntryDto { pub name: String, pub origin: String, pub path: String, pub shadowed: bool, pub error: Option<String> }
pub struct SelectionCatalogDto { pub profiles: Vec<SelectionEntryDto>, pub personas: Vec<SelectionEntryDto>, pub defaults: BTreeMap<String, String> }
pub struct ProfileDto { /* Profile fields as strings */ pub path: String }
pub struct ResolveRequestDto { pub kind: String, #[serde(flatten)] pub selection: SelectionRequestDto }
pub struct ResolvedSelectionDto { pub profile: Option<String>, pub profile_origin: Option<String>, pub persona: Option<String>, pub model: Option<String>, pub effort: Option<String>, pub permission_mode: Option<String>, pub context: Vec<ContextItemDto>, pub on_fail: String, pub rebuild_after_fix: bool }
pub struct ContextItemDto { pub path: String, pub origin: String }
```
Routes: `GET /v1/projects/{p}/selection`, `GET /v1/projects/{p}/profiles/{name}`, `PUT|DELETE /v1/projects/{p}/defaults/{kind}` and `/v1/defaults/{kind}` (body `{ "profile": "name" }`, writes `profile.<kind>`; response includes `cleared` when `persona.review` was cleared), `POST /v1/projects/{p}/selection/resolve`. Client: `selection(project)`, `profile(project, name)`, `set_default(scope, kind, name)`, `forget_default(scope, kind)`, `resolve_selection(project, ResolveRequestDto)`.

- [ ] **Step 1: Failing tests:** DTO round-trip (`SelectionRequestDto` from `{}` equals `Default`); route tests for each endpoint against a temp project with one project and one user profile, asserting JSON fields.
- [ ] **Step 2: Run** `justrust test -p vett-api -p vett-daemon` — FAIL.
- [ ] **Step 3: Implement** following `routes/settings.rs` and `routes/reviews.rs` conventions.
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(api): selection catalog, defaults and resolve preview"`

---

# Phase 2 — CLI and TUI

### Task 10: CLI selection flags and `vett profile`

**Files:**
- Create: `crates/vett-cli/src/commands/selection_args.rs` (clap `Args`), `crates/vett-cli/src/commands/profile.rs`
- Modify: `commands/mod.rs`, `commands/task.rs`/`launch.rs`, `commands/review.rs`, `commands/build.rs`, `commands/review_guide.rs` (print deprecation warning)
- Test: CLI parse tests in each module; `crates/vett-cli/tests` if present

**Interfaces:**
```rust
#[derive(clap::Args, Debug, Default)]
pub struct SelectionArgs {
    #[arg(long)] pub profile: Option<String>,
    #[arg(long)] pub persona: Option<String>,
    #[arg(long)] pub model: Option<String>,
    #[arg(long)] pub effort: Option<String>,
    #[arg(long = "context")] pub context: Vec<String>,
    #[arg(long)] pub no_context_defaults: bool,
    #[arg(long)] pub dry_run_selection: bool,
}
impl SelectionArgs { pub fn to_dto(&self) -> SelectionRequestDto; }
```
`--permission-mode` only on task launch; `--on-fail explain|fix|off` only on `build run`. `vett profile list|show NAME|default KIND [NAME] [--global] [--forget]` with `--project` like other commands. `--dry-run-selection` calls `resolve_selection` and prints it (human: one line per field; `--json`: the DTO) then exits 0.

- [ ] **Step 1: Failing tests**
```rust
#[test]
fn selection_flags_parse_into_the_request() {
    let cli = Cli::try_parse_from(["vett","task","launch","t","--profile","fast","--context","a.md","--context","b.md","--no-context-defaults"]).unwrap();
    let dto = selection_of(&cli).to_dto();
    assert_eq!(dto.profile.as_deref(), Some("fast"));
    assert_eq!(dto.context, ["a.md","b.md"]);
    assert!(dto.no_context_defaults);
}
#[test]
fn on_fail_is_only_on_build_run() {
    assert!(Cli::try_parse_from(["vett","build","run","--on-fail","fix","--","make"]).is_ok());
    assert!(Cli::try_parse_from(["vett","review","start","1","--on-fail","fix"]).is_err());
}
#[test]
fn profile_default_parses() {
    assert!(Cli::try_parse_from(["vett","profile","default","review","strict","--global"]).is_ok());
    assert!(Cli::try_parse_from(["vett","profile","default","review","--forget"]).is_ok());
}
```
(Adjust argv for the actual subcommand spellings in `commands/mod.rs`.)
- [ ] **Step 2: Run** `justrust test -p vett-cli` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(cli): selection flags and vett profile"`

### Task 11: TUI Who and Context rows

**Files:**
- Create: `crates/vett-tui/src/widgets/who.rs`
- Modify: the launch/review/build dialogs in `crates/vett-tui/src/views/`, `msg.rs`, `effect.rs`, `refresh.rs` (fetch catalog), `input_tests.rs`

**Behavior:** In each start dialog, `Tab` moves to a **Who** row (picker: `none`, then profiles, then personas, each `name (project|user)`; `m`/`e` edit model/effort overrides inside the row) and a **Context** row (list with origins; `a` opens the existing file picker, `d` removes the selected item; the API has no per-item exclusion, so removing a profile or default item sets `no_context_defaults = true` and re-adds the remaining items as flags). A preview line shows the `resolve` result, refreshed on change (debounced through an `Effect`).

- [ ] **Step 1: Failing input tests** in `input_tests.rs`:
```rust
#[test]
fn tab_reaches_who_and_enter_picks_a_profile() { /* open launch dialog with catalog [profile fast]; Tab to Who; Enter; Down; Enter → dialog.selection.profile == Some("fast") and an Effect::ResolveSelection is emitted */ }
#[test]
fn removing_a_profile_context_item_switches_to_explicit_context() { /* context [a(flag), b(profile)]; select b; 'd' → selection.no_context_defaults && selection.context == ["a"] */ }
```
Write them fully with the existing `testutil.rs` builders.
- [ ] **Step 2: Run** `justrust test -p vett-tui` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(tui): who and context rows in start dialogs"`

---

# Phase 3 — Explain queue, build explain/fix, PR/issue explains

### Task 12: `ExplainAgent` port, claude adapter and explain queue

**Files:**
- Modify: `crates/vett-core/src/ports.rs`; create `crates/vett-core/src/services/explain.rs`, `crates/adapters/vett-agent-claude/src/explain.rs`; wire in `crates/vett-daemon/src/state.rs`; add fake in `vett-testkit/src/fakes.rs`
- Test: `crates/vett-core/tests/explain.rs`

**Interfaces:**
```rust
pub struct ExplainSpec { pub cwd: PathBuf, pub subject: String, pub persona: Option<String>, pub context: Vec<ContextItem>, pub context_files: Vec<ReviewGuide>, pub model: Option<String>, pub effort: String, pub log: PathBuf }
#[async_trait] pub trait ExplainAgent: Send + Sync { async fn explain(&self, spec: &ExplainSpec) -> Result<String, PortError>; }
pub enum ExplainTarget { Build(BuildJobId), Authoring { project: ProjectId, action: String } }
impl ExplainService {
    pub fn new(agent: Arc<dyn ExplainAgent>, settings: Arc<SettingsService>, builds: Arc<dyn BuildStore>, events: Arc<dyn Publisher>) -> Self;
    pub async fn enqueue(&self, target: ExplainTarget, spec: ExplainSpec) -> CoreResult<()>;
    pub fn running(&self) -> usize;
}
pub fn explain_effort(sel: &ResolvedSelection) -> String { if sel.effort_explicit { sel.effort.clone().unwrap_or_else(|| "low".into()) } else { "low".into() } }
```
The queue is a `tokio::sync::Semaphore` sized from `explain.max_concurrent` read at each `enqueue` (resize by adding permits when the setting rises; never below 1). The claude adapter runs `claude -p --permission-mode plan --effort E [--model M]` in `cwd` with the prompt on stdin (reuse the review agent's process helpers), returning the final text.

- [ ] **Step 1: Failing tests**
```rust
#[test]
fn explain_effort_is_low_unless_explicit() {
    let mut s = resolved_fixture(); s.effort = Some("medium".into()); s.effort_explicit = false;
    assert_eq!(explain_effort(&s), "low");
    s.effort = Some("high".into()); s.effort_explicit = true;
    assert_eq!(explain_effort(&s), "high");
}
#[tokio::test]
async fn max_concurrent_one_serializes_explains() {
    let agent = FakeExplainAgent::blocking(); // completes when released
    let svc = service(agent.clone(), /*max*/ 1);
    svc.enqueue(build_target(1), spec()).await.unwrap();
    svc.enqueue(build_target(2), spec()).await.unwrap();
    agent.wait_started(1).await;
    assert_eq!(svc.running(), 1);
    agent.release_one();
    agent.wait_started(2).await;
}
```
- [ ] **Step 2: Run** `justrust test -p vett-core --test explain` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `justrust test -p vett-core -p vett-agent-claude` — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(explain): read-only explain agent with its own queue"`

### Task 13: Build explain (automatic and manual)

**Files:**
- Modify: `crates/adapters/vett-store-sqlite/src/lib.rs` (migration: `ALTER TABLE builds ADD COLUMN explanation TEXT; ALTER TABLE builds ADD COLUMN explanation_state TEXT; ALTER TABLE builds ADD COLUMN on_fail TEXT; ALTER TABLE builds ADD COLUMN rebuild_after_fix INTEGER NOT NULL DEFAULT 0; ALTER TABLE builds ADD COLUMN fix_of TEXT;` — `on_fail`/`rebuild_after_fix`/`fix_of` are behavior inputs, not audit), `crates/vett-core/src/build.rs` (`BuildJob` fields `explanation: Option<String>`, `explanation_state: Option<ExplainState>` = `Queued|Running|Done|Failed`, `on_fail: OnFail`, `rebuild_after_fix: bool`, `fix_of: Option<BuildJobId>`), `crates/vett-core/src/services/builds.rs` (`submit` takes the resolved selection; `finish` on `BuildFailed` triggers), routes/DTOs (`POST /v1/builds/{id}/explain`)
- Test: `crates/vett-core/tests/builds.rs`, store round-trip

**Behavior:** In `finish`, when the outcome is a command failure (not cancel, not staging/fallback error) and `on_fail != Off`: `Explain` → enqueue explain; `Fix` → Task 14. Explain context: `Generated { label: "build log (tail)", text: last 256 KiB of the log with "[… earlier output dropped …]\n" prefix when truncated }`, `Generated { label: "build", text: "command: …\ntarget: …\nexit code: …\ncommit: …" }`, plus resolved context files. `cwd`: a read-only detached worktree at the build's commit created through the existing `Vcs` port (as reviews do), removed after. Result stored with `explanation_state = Done`; re-run replaces. Event `build.explained`.

- [ ] **Step 1: Failing tests:** `a_failed_build_is_explained_at_low_effort`, `on_fail_off_does_not_explain`, `a_cancelled_build_is_not_explained`, `manual_explain_replaces_the_explanation`, `the_log_tail_is_capped_at_256_kib` — each with the `FakeExplainAgent` recording its `ExplainSpec`.
- [ ] **Step 2: Run** `justrust test -p vett-core --test builds` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `justrust test -p vett-core -p vett-store-sqlite -p vett-daemon` — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(build): explain failed builds"`

### Task 14: Build fix and rebuild after fix

**Files:**
- Modify: `crates/vett-core/src/services/builds.rs`, `crates/vett-core/src/services/tasks.rs` (create a task with `origin_build`), `crates/vett-core/src/task.rs` (`origin_build: Option<BuildJobId>`), store migration (`ALTER TABLE tasks ADD COLUMN origin_build TEXT;`), routes (`POST /v1/builds/{id}/fix` with flattened `SelectionRequestDto`)
- Test: `crates/vett-core/tests/builds.rs`

**Behavior:**
- Fix creates a task on the build's project at its branch/commit, prompt `Make \`{command}\` pass. The build log is attached.`, attaches the log tail as context, resolves with `WorkKind::Build` (so `permission_mode` and effort apply), and launches it like a task.
- When a task with `origin_build` finishes with a new commit: if the build's `rebuild_after_fix`, submit a rebuild (same command, target, commit = fix commit) with `fix_of = Some(origin)`; else publish `build.rebuild_offered` with the command.
- Loop guard: automatic fix only when `fix_of.is_none()` and no task with `origin_build == id` exists. A failed build with `fix_of.is_some()` and `on_fail == Fix` is treated as `Explain`.

- [ ] **Step 1: Failing tests:**
```rust
#[tokio::test] async fn on_fail_fix_creates_one_task_with_the_log() { /* fail build → one task, origin_build set, context has log */ }
#[tokio::test] async fn a_second_failure_of_the_same_build_does_not_fix_again() { /* call finish twice → still one task */ }
#[tokio::test] async fn rebuild_after_fix_rebuilds_once_and_its_failure_only_explains() { /* rebuild fails → explain enqueued, no new task */ }
#[tokio::test] async fn without_rebuild_after_fix_a_rebuild_is_offered() { /* event build.rebuild_offered */ }
#[tokio::test] async fn remote_build_fix_runs_locally() { /* remote build fails → fix task worktree is local; rebuild target remote:<name> */ }
```
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `justrust test -p vett-core` — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(build): fix failed builds once, rebuild on opt-in"`

### Task 15: Explain failed PR/issue authoring

**Files:**
- Modify: `crates/vett-core/src/services/authoring.rs`, `crates/vett-core/src/event.rs` (`EventKind::AuthoringExplained` = `"authoring.explained"`), `crates/vett-core/src/services/notify.rs`
- Test: `crates/vett-core/tests/authoring.rs`

**Behavior:** When the `DraftWriter` fails with a non-classified error, enqueue `ExplainTarget::Authoring` at effort `low` with context: request summary (`Generated`), the writer's error/stderr tail (`Generated`), and `context.pr_create` / `context.issue_create` files. Classified failures — `PortErrorKind::Unauthorized`, `PortErrorKind::Unavailable` (network), and any error raised by the `Forge` port — are not explained. The explanation is published as an `authoring.explained` event (payload: project, action, text) and sent to the `Notifier`; nothing is stored.

- [ ] **Step 1: Failing tests:** `an_agent_failure_writing_a_pr_is_explained_at_low_effort`, `an_auth_failure_is_not_explained`, `a_network_failure_is_not_explained`, `a_forge_api_failure_is_not_explained`, `the_explanation_is_an_event_and_a_notification`.
  Check the actual `PortErrorKind` variants first (`grep -n "pub enum PortErrorKind" -A15 crates/vett-core/src/error.rs`) and use the ones that mean auth and network.
- [ ] **Step 2: Run** `justrust test -p vett-core --test authoring` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(authoring): explain agent failures writing PRs and issues"`

### Task 16: CLI and TUI for explain/fix

**Files:**
- Modify: `crates/vett-cli/src/commands/build.rs` (`vett build explain BUILD`, `vett build fix BUILD [SelectionArgs]`, `build show` prints explanation), `crates/vett-client/src/lib.rs`, `crates/vett-tui/src/views/` build detail (`E`, `F`), `crates/vett-tui/src/input_tests.rs`
- Test: CLI parse tests; TUI input tests

- [ ] **Step 1: Failing tests:**
```rust
#[test] fn build_explain_and_fix_parse() {
    assert!(Cli::try_parse_from(["vett","build","explain","b1"]).is_ok());
    assert!(Cli::try_parse_from(["vett","build","fix","b1","--profile","fixer"]).is_ok());
}
#[test] fn e_and_f_in_build_view_emit_effects() { /* failed build selected; 'E' → Effect::ExplainBuild(id); 'F' → Effect::FixBuild(id); on a succeeded build both are no-ops with a status message */ }
```
- [ ] **Step 2: Run** `justrust test -p vett-cli -p vett-tui` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(cli,tui): build explain and fix"`

### Task 17: End-to-end tests

**Files:**
- Modify: `crates/vett-testkit/src/fakes.rs` (fake claude records argv and stdin), `crates/vett-testkit/tests/` new `selection_e2e.rs`

- [ ] **Step 1: Write the tests:**
  - `launch_with_profile_passes_model_effort_and_persona_first` — argv has `--model`/`--effort`; prompt starts with `## Persona` and has no frontmatter.
  - `a_pr_adding_a_profile_or_agent_file_cannot_change_its_own_review` — PR head adds `.vett/profiles/lenient.toml` and `.claude/agents/lenient.md`; `profile.review = "lenient"` → review start fails with the missing-profile error; persona text never contains the PR's file.
  - `failed_build_explains_at_low_then_profile_effort` — two builds, second with profile `effort = "high"`.
  - `fix_then_rebuild_never_loops` — `on_fail = "fix"`, `rebuild_after_fix = true`, rebuild fails → one task, one explain.
  - `explains_do_not_take_review_slots` — review running with review limit 1, explain still runs.
  - `pr_agent_failure_is_explained_but_gh_auth_failure_is_not`.
  - `review_guides_shim_still_works_and_warns`.
- [ ] **Step 2: Run** `justrust test -p vett-testkit` — fix any failures in the owning task's code.
- [ ] **Step 3: Run** `justrust clippy --all-targets` and `cargo fmt --check` — clean.
- [ ] **Step 4: Commit** `git commit -am "test(e2e): profiles, personas, explain and fix"`
