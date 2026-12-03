# Project Views in Milestones — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The TUI Milestones screen lists the table views of each repository's GitHub Projects boards; `enter` on a view lists its issues with the view's filter (full language) and sort applied.

**Architecture:** The gh adapter fetches a project's views and all of its items (with every field value) through two new `Forge` port methods. A pure `project_filter` module in `vett-core` parses and evaluates GitHub's filter language and sorts items. A `ProjectViewsService` picks boards, keeps table views, filters/sorts/maps items, and caches items per board. Two daemon routes expose it; the TUI adds grouped view rows to the milestone list and a new `views/project_views.rs` items table.

**Tech Stack:** Rust workspace, `async_trait`, `jiff` (dates; `vett_core::Timestamp`), serde, axum (daemon), ratatui (TUI), `gh api graphql`.

**Spec:** `docs/superpowers/specs/2026-12-03-vett-project-views-design.md`

## Global Constraints

- Table layouts only (`TABLE_LAYOUT`); board and roadmap views are never listed.
- Items table lists issues only; PRs and draft items on the board are excluded.
- Items table columns, in order: status, #, prio, assignee/author, title, linked PRs.
- prio = the project single-select field named by `priority_field` (default `"Priority"`), `-` when empty.
- A filter term that cannot be parsed or names a field the project lacks is skipped (treated as matching) and reported; the TUI footer reads `filter: skipped "<term>"`.
- `read:project` scope errors reuse the existing hint text.
- Dates use `jiff` only. No new date crates.
- Config deviation from spec (forced by existing config shape): `priority_field` lives per repository in `[projects."owner/name"]` (`RepoConfig`), since there is no global `[projects]` table and `RepoConfig` is `deny_unknown_fields`. Update the spec's Config line in Task 7.
- Builds and tests: `justrust check` / `justrust test -p <crate>`; before the final commit `cargo fmt --all --check` and `justrust clippy --workspace --all-targets -- -D warnings`.
- Work in the vett task worktree `/home/dhruv8sh/.local/share/vett/worktrees/vett-rs/project-views-in-milestones` (branch `vett/project-views-in-milestones`). Open the PR with `vett pr create`.

## File map

| File | Responsibility |
|---|---|
| `crates/vett-core/src/project.rs` → **new** `crates/vett-core/src/project_view.rs` | Domain types: `ProjectView`, `ViewLayout`, `SortField`, `FieldDef`, `FieldKind`, `Iteration`, `FieldValue`, `ProjectItemContent`, `ProjectEntry`, `ProjectSnapshot`, `ViewItem` |
| **new** `crates/vett-core/src/project_filter/mod.rs` | Public API: `Filter::parse`, `Filter::matches`, `sort_entries`, `EvalCtx` |
| **new** `crates/vett-core/src/project_filter/parse.rs` | Tokenizer + term parser |
| **new** `crates/vett-core/src/project_filter/value.rs` | Value matchers: text/wildcard, number/date comparisons and ranges, `@today±N`, iteration tokens |
| **new** `crates/vett-core/src/project_filter/eval.rs` | Qualifier dispatch over `ProjectEntry` |
| **new** `crates/vett-core/src/project_filter/sort.rs` | Sort by view sort fields |
| `crates/vett-core/src/ports.rs` | 3 new `Forge` methods |
| `crates/vett-testkit/src/fakes.rs`, `builders.rs` | Fake data + builders |
| `crates/adapters/vett-forge-gh/src/{args,parse,lib}.rs`, `tests/gh.rs`, `tests/fixtures/project_views.json`, `project_snapshot.json` | gh queries and parsing |
| **new** `crates/vett-core/src/services/project_views.rs`; `services/mod.rs` | Service |
| `crates/vett-daemon/src/config.rs`, `state.rs` | `priority_field`, wiring |
| `crates/vett-api/src/{routes,dto}.rs`, `crates/vett-daemon/src/{routes/forge.rs,routes/mod.rs,convert.rs}`, `crates/vett-client/src/forge.rs` | Transport |
| `crates/vett-tui/src/{msg,effect,runtime,app}.rs`, `views/milestones.rs`, **new** `views/project_views.rs`, `views/mod.rs`, `testutil.rs` | TUI |
| `README.md` | Docs |

---

### Task 1: Domain types

**Files:**
- Create: `crates/vett-core/src/project_view.rs`
- Modify: `crates/vett-core/src/lib.rs` (add `pub mod project_view;`)

**Interfaces:**
- Produces (used by every later task):

```rust
use serde::{Deserialize, Serialize};
use crate::Timestamp;
use crate::forge::{ItemState, LinkedPr};
use crate::project::RepoSlug;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewLayout { Table, Board, Roadmap }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection { Asc, Desc }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortField { pub field: String, pub direction: SortDirection }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectView {
    pub number: u64,
    pub name: String,
    pub layout: ViewLayout,
    pub filter: Option<String>,
    pub sort: Vec<SortField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Iteration { pub id: String, pub title: String, pub start: jiff::civil::Date, pub days: u32 }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum FieldKind {
    Text,
    Number,
    Date,
    SingleSelect { options: Vec<String> },
    /// `iterations` holds active and completed iterations, any order.
    Iteration { iterations: Vec<Iteration> },
    /// Built-in fields (Title, Assignees, Labels, …): handled by name, not by value.
    Builtin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDef { pub name: String, pub kind: FieldKind }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum FieldValue {
    Text(String),
    Number(f64),
    Date(jiff::civil::Date),
    /// (option name, GitHub colour name such as `GRAY`, may be empty)
    SingleSelect { name: String, color: String },
    /// Iteration title and id.
    Iteration { title: String, id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentKind { Issue, Pr, Draft }

/// One item of a project, with everything filters and the items table need.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub kind: ContentKind,
    /// `None` for drafts.
    pub repo: Option<RepoSlug>,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: ItemState,
    /// `completed`, `not_planned`, `reopened`, lowercase; empty when none.
    pub state_reason: String,
    pub issue_type: Option<String>,
    /// `owner/repo#N`
    pub parent: Option<String>,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub author: String,
    pub milestone: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub closed_at: Option<Timestamp>,
    pub is_draft_pr: bool,
    pub linked_prs: Vec<LinkedPr>,
    /// Field name → value, custom and Status/Priority alike. Empty fields are absent.
    pub fields: std::collections::BTreeMap<String, FieldValue>,
}

/// A project: its fields and items in the project's own order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectSnapshot {
    pub number: u64,
    pub title: String,
    pub fields: Vec<FieldDef>,
    pub entries: Vec<ProjectEntry>,
}

/// A table row of a view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewItem {
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: ItemState,
    pub milestone: Option<String>,
    pub labels: Vec<String>,
    /// First assignee with `+N` for more, else the author.
    pub who: String,
    pub status: Option<crate::forge::BoardStatus>,
    pub priority: Option<crate::forge::BoardStatus>,
    pub linked_prs: Vec<u64>,
}

impl FieldDef {
    pub fn is_named(&self, name: &str) -> bool { self.name.eq_ignore_ascii_case(name) }
}

impl ProjectEntry {
    /// The value of field `name`, case-insensitively.
    pub fn field(&self, name: &str) -> Option<&FieldValue> {
        self.fields.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v)
    }
}
```

- [ ] **Step 1: Write the failing test** (bottom of `project_view.rs`)

```rust
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn field_lookup_ignores_case() {
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("Priority".into(), FieldValue::SingleSelect { name: "P1".into(), color: "RED".into() });
        let e = ProjectEntry {
            kind: ContentKind::Issue, repo: None, number: 1, title: "t".into(), url: String::new(),
            state: ItemState::Open, state_reason: String::new(), issue_type: None, parent: None,
            labels: vec![], assignees: vec![], author: "a".into(), milestone: None,
            created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
            updated_at: "2026-01-01T00:00:00Z".parse().unwrap(), closed_at: None,
            is_draft_pr: false, linked_prs: vec![], fields,
        };
        assert!(matches!(e.field("priority"), Some(FieldValue::SingleSelect { name, .. }) if name == "P1"));
        assert!(e.field("status").is_none());
    }
}
```

- [ ] **Step 2:** `justrust test -p vett-core --lib project_view` → FAIL (module missing).
- [ ] **Step 3:** Add the type code above and `pub mod project_view;` in `lib.rs`. If `jiff`'s `serde` feature does not cover `civil::Date`, it does (feature `serde` enables all types) — no change needed.
- [ ] **Step 4:** `justrust test -p vett-core --lib project_view` → PASS.
- [ ] **Step 5:** `git add crates/vett-core && git commit -m "feat(core): project view domain types"`

---

### Task 2: Filter parser

**Files:**
- Create: `crates/vett-core/src/project_filter/mod.rs`, `crates/vett-core/src/project_filter/parse.rs`
- Modify: `crates/vett-core/src/lib.rs` (`pub mod project_filter;`)

**Interfaces:**
- Produces:

```rust
// parse.rs
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    /// Free text matched against the title.
    Text { negated: bool, text: String },
    /// `[-]qualifier:v1,v2`. `qualifier` is lowercased; values keep case and have quotes removed.
    Qualified { negated: bool, qualifier: String, values: Vec<String>, raw: String },
}

/// Splits on whitespace outside double quotes; never fails (bad quoting closes at end).
pub fn tokenize(input: &str) -> Vec<String>;
/// One token → one term. A token with an empty qualifier or no values (`status:`) → `Err(raw)`.
pub fn parse_term(token: &str) -> Result<Term, String>;
```

- [ ] **Step 1: Failing tests** (in `parse.rs`):

```rust
#[cfg(test)]
mod tests {
    use super::*;
    fn q(neg: bool, k: &str, v: &[&str], raw: &str) -> Term {
        Term::Qualified { negated: neg, qualifier: k.into(), values: v.iter().map(|s| s.to_string()).collect(), raw: raw.into() }
    }
    #[test]
    fn tokenize_respects_quotes() {
        assert_eq!(tokenize(r#"status:"In progress" label:bug  crash"#),
            vec![r#"status:"In progress""#, "label:bug", "crash"]);
        assert_eq!(tokenize(r#"title:"unterminated x"#), vec![r#"title:"unterminated x"#]);
    }
    #[test]
    fn terms() {
        assert_eq!(parse_term("-label:bug,wip").unwrap(), q(true, "label", &["bug", "wip"], "-label:bug,wip"));
        assert_eq!(parse_term(r#"Status:"In progress",Done"#).unwrap(),
            q(false, "status", &["In progress", "Done"], r#"Status:"In progress",Done"#));
        assert_eq!(parse_term("crash").unwrap(), Term::Text { negated: false, text: "crash".into() });
        assert_eq!(parse_term("-crash").unwrap(), Term::Text { negated: true, text: "crash".into() });
        assert_eq!(parse_term(r#""two words""#).unwrap(), Term::Text { negated: false, text: "two words".into() });
        assert_eq!(parse_term("status:"), Err("status:".into()));
        assert_eq!(parse_term(":x"), Err(":x".into()));
        assert_eq!(parse_term("updated:>=@today-7d").unwrap(), q(false, "updated", &[">=@today-7d"], "updated:>=@today-7d"));
    }
}
```

- [ ] **Step 2:** `justrust test -p vett-core --lib project_filter::parse` → FAIL.
- [ ] **Step 3: Implement**

```rust
pub fn tokenize(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in input.chars() {
        match c {
            '"' => { quoted = !quoted; cur.push(c); }
            c if c.is_whitespace() && !quoted => { if !cur.is_empty() { out.push(std::mem::take(&mut cur)); } }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() { out.push(cur); }
    out
}

/// Splits `s` on commas outside quotes and strips the quotes.
fn split_values(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().filter(|v| !v.is_empty()).collect()
}

pub fn parse_term(token: &str) -> Result<Term, String> {
    let raw = token.to_string();
    let (negated, body) = match token.strip_prefix('-') { Some(b) if !b.is_empty() => (true, b), _ => (false, token) };
    // A qualifier is the text before the first ':' that is outside quotes.
    let colon = {
        let mut quoted = false;
        body.char_indices().find(|&(_, c)| { if c == '"' { quoted = !quoted; } c == ':' && !quoted }).map(|(i, _)| i)
    };
    match colon {
        None => Ok(Term::Text { negated, text: body.trim_matches('"').to_string() }),
        Some(0) => Err(raw),
        Some(i) => {
            let values = split_values(&body[i + 1..]);
            if values.is_empty() { return Err(raw); }
            Ok(Term::Qualified { negated, qualifier: body[..i].to_ascii_lowercase(), values, raw })
        }
    }
}
```

`mod.rs` for now: `mod parse; pub use parse::{Term, parse_term, tokenize};`

- [ ] **Step 4:** run → PASS.
- [ ] **Step 5:** `git commit -am "feat(core): project filter tokenizer and term parser"` (add new files first with `git add`).

---

### Task 3: Value matchers (text, number, date, iteration)

**Files:**
- Create: `crates/vett-core/src/project_filter/value.rs`

**Interfaces:**
- Consumes: `Iteration` (Task 1).
- Produces:

```rust
use jiff::civil::Date;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmp { Eq, Gt, Ge, Lt, Le }

/// `>=5`, `<@today`, `1..10`, `2026-01-01..*`, `5`: parsed into bounds over `T`.
#[derive(Debug, Clone, PartialEq)]
pub enum Bound<T> { Cmp(Cmp, T), Range(Option<T>, Option<T>) }

impl<T: PartialOrd> Bound<T> { pub fn test(&self, v: &T) -> bool; }

/// Text equality ignoring case, with `*` wildcards anywhere.
pub fn text_matches(pattern: &str, value: &str) -> bool;
pub fn parse_number(s: &str) -> Option<Bound<f64>>;
/// Dates: `YYYY-MM-DD`, `@today`, `@today±N[d|w|m|y]` (no unit = days).
pub fn parse_date(s: &str, today: Date) -> Option<Bound<Date>>;
/// Iteration token → the matching iteration ids. `@current` is the iteration whose
/// [start, start+days) contains `today`; `@next`/`@previous` the neighbours by start date;
/// `@current+N`/`-N` move N iterations; anything else matches titles (with wildcards).
/// `None` when the token is `@…` but unknown.
pub fn iteration_ids(token: &str, iterations: &[Iteration], today: Date) -> Option<Vec<String>>;
```

- [ ] **Step 1: Failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_view::Iteration;
    fn d(s: &str) -> Date { s.parse().unwrap() }
    #[test]
    fn text() {
        assert!(text_matches("bug", "BUG"));
        assert!(text_matches("cr*sh", "Crash"));
        assert!(text_matches("*fix", "hotfix"));
        assert!(!text_matches("fix", "hotfix"));
    }
    #[test]
    fn numbers() {
        assert!(parse_number(">=3").unwrap().test(&3.0));
        assert!(!parse_number(">3").unwrap().test(&3.0));
        assert!(parse_number("1..5").unwrap().test(&5.0));
        assert!(parse_number("*..5").unwrap().test(&-9.0));
        assert!(parse_number("4").unwrap().test(&4.0));
        assert!(parse_number("x").is_none());
    }
    #[test]
    fn dates() {
        let today = d("2026-12-03");
        assert!(parse_date("@today", today).unwrap().test(&today));
        assert!(parse_date(">=@today-7d", today).unwrap().test(&d("2026-11-26")));
        assert!(!parse_date(">=@today-1w", today).unwrap().test(&d("2026-11-25")));
        assert!(parse_date("<@today+1m", today).unwrap().test(&d("2027-01-02")));
        assert!(parse_date("2026-01-01..2026-12-31", today).unwrap().test(&today));
        assert!(parse_date("@yesterday", today).is_none());
    }
    #[test]
    fn iterations() {
        let its = vec![
            Iteration { id: "a".into(), title: "Sprint 1".into(), start: d("2026-11-16"), days: 14 },
            Iteration { id: "b".into(), title: "Sprint 2".into(), start: d("2026-11-30"), days: 14 },
            Iteration { id: "c".into(), title: "Sprint 3".into(), start: d("2026-12-14"), days: 14 },
        ];
        let t = d("2026-12-03");
        assert_eq!(iteration_ids("@current", &its, t), Some(vec!["b".into()]));
        assert_eq!(iteration_ids("@next", &its, t), Some(vec!["c".into()]));
        assert_eq!(iteration_ids("@previous", &its, t), Some(vec!["a".into()]));
        assert_eq!(iteration_ids("@current+1", &its, t), Some(vec!["c".into()]));
        assert_eq!(iteration_ids("@current-2", &its, t), Some(vec![]));
        assert_eq!(iteration_ids("sprint*", &its, t).unwrap().len(), 3);
        assert_eq!(iteration_ids("@later", &its, t), None);
    }
}
```

- [ ] **Step 2:** `justrust test -p vett-core --lib project_filter::value` → FAIL.
- [ ] **Step 3: Implement**

```rust
use jiff::ToSpan;
use crate::project_view::Iteration;

impl<T: PartialOrd> Bound<T> {
    pub fn test(&self, v: &T) -> bool {
        match self {
            Bound::Cmp(Cmp::Eq, x) => v == x,
            Bound::Cmp(Cmp::Gt, x) => v > x,
            Bound::Cmp(Cmp::Ge, x) => v >= x,
            Bound::Cmp(Cmp::Lt, x) => v < x,
            Bound::Cmp(Cmp::Le, x) => v <= x,
            Bound::Range(lo, hi) => lo.as_ref().is_none_or(|lo| v >= lo) && hi.as_ref().is_none_or(|hi| v <= hi),
        }
    }
}

pub fn text_matches(pattern: &str, value: &str) -> bool {
    let (p, v) = (pattern.to_lowercase(), value.to_lowercase());
    let parts: Vec<&str> = p.split('*').collect();
    if parts.len() == 1 { return p == v; }
    let mut rest = v.as_str();
    for (i, part) in parts.iter().enumerate() {
        if i == 0 { match rest.strip_prefix(part) { Some(r) => rest = r, None => return false } }
        else if i == parts.len() - 1 { return rest.ends_with(part); }
        else { match rest.find(part) { Some(j) => rest = &rest[j + part.len()..], None => return false } }
    }
    true
}

fn parse_bound<T>(s: &str, one: impl Fn(&str) -> Option<T>) -> Option<Bound<T>> {
    if let Some((lo, hi)) = s.split_once("..") {
        let side = |x: &str| if x == "*" { Some(None) } else { one(x).map(Some) };
        return Some(Bound::Range(side(lo)?, side(hi)?));
    }
    for (p, c) in [(">=", Cmp::Ge), ("<=", Cmp::Le), (">", Cmp::Gt), ("<", Cmp::Lt)] {
        if let Some(r) = s.strip_prefix(p) { return one(r).map(|v| Bound::Cmp(c, v)); }
    }
    one(s).map(|v| Bound::Cmp(Cmp::Eq, v))
}

pub fn parse_number(s: &str) -> Option<Bound<f64>> { parse_bound(s, |x| x.parse().ok()) }

fn one_date(s: &str, today: Date) -> Option<Date> {
    let Some(rest) = s.strip_prefix("@today") else { return s.parse().ok() };
    if rest.is_empty() { return Some(today); }
    let (sign, rest) = match rest.as_bytes()[0] { b'+' => (1i64, &rest[1..]), b'-' => (-1, &rest[1..]), _ => return None };
    let (n, unit) = match rest.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((i, _)) => (&rest[..i], &rest[i..]), None => (rest, "d"),
    };
    let n: i64 = n.parse().ok()?;
    let span = match unit { "d" => (sign * n).days(), "w" => (sign * n).weeks(), "m" => (sign * n).months(), "y" => (sign * n).years(), _ => return None };
    today.checked_add(span).ok()
}

pub fn parse_date(s: &str, today: Date) -> Option<Bound<Date>> { parse_bound(s, |x| one_date(x, today)) }

pub fn iteration_ids(token: &str, iterations: &[Iteration], today: Date) -> Option<Vec<String>> {
    let Some(rel) = token.strip_prefix('@') else {
        return Some(iterations.iter().filter(|i| text_matches(token, &i.title)).map(|i| i.id.clone()).collect());
    };
    let mut sorted: Vec<&Iteration> = iterations.iter().collect();
    sorted.sort_by_key(|i| i.start);
    let current = sorted.iter().position(|i| {
        let end = i.start.checked_add((i.days as i64).days()).unwrap_or(i.start);
        i.start <= today && today < end
    });
    let (base, offset): (&str, i64) = match rel.find(['+', '-']) {
        Some(i) => (&rel[..i], rel[i..].parse().ok()?),
        None => (rel, 0),
    };
    let shift = match base { "current" => 0, "next" => 1, "previous" => -1, _ => return None } + offset;
    let Some(cur) = current else { return Some(vec![]) };
    let idx = cur as i64 + shift;
    Some(usize::try_from(idx).ok().and_then(|i| sorted.get(i)).map(|i| vec![i.id.clone()]).unwrap_or_default())
}
```

Add `mod value; pub use value::*;` to `mod.rs` (keep `pub(crate)` if clippy complains about unused pub).

- [ ] **Step 4:** run → PASS.
- [ ] **Step 5:** `git add -A crates/vett-core && git commit -m "feat(core): project filter value matchers"`

---

### Task 4: Evaluator and sort

**Files:**
- Create: `crates/vett-core/src/project_filter/eval.rs`, `crates/vett-core/src/project_filter/sort.rs`
- Modify: `crates/vett-core/src/project_filter/mod.rs`

**Interfaces:**
- Consumes: Tasks 1–3.
- Produces (public API of the module):

```rust
pub struct EvalCtx<'a> { pub today: jiff::civil::Date, pub me: &'a str, pub fields: &'a [FieldDef] }

pub struct Filter { terms: Vec<Term>, pub skipped: Vec<String> }
impl Filter {
    /// Parses `input`; terms that fail to parse go to `skipped`. Terms naming an unknown
    /// field are found at `prepare` time.
    pub fn parse(input: &str) -> Filter;
    /// Moves terms whose qualifier is neither built-in nor a field in `ctx.fields` to `skipped`.
    pub fn prepare(&mut self, ctx: &EvalCtx);
    pub fn matches(&self, e: &ProjectEntry, ctx: &EvalCtx) -> bool;
}
pub fn sort_entries(entries: &mut [&ProjectEntry], sort: &[SortField], fields: &[FieldDef]);
```

Built-in qualifiers: `is`, `status` (alias of the `Status` field), `label`, `assignee`, `author`, `milestone`, `repo`, `reason`, `type`, `parent-issue`, `updated`, `created`, `closed`, `title`, `no`, `has`.

- [ ] **Step 1: Failing tests** (`eval.rs`)

```rust
#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::forge::ItemState;
    use crate::project_view::*;
    use std::collections::BTreeMap;

    fn fields() -> Vec<FieldDef> {
        vec![
            FieldDef { name: "Status".into(), kind: FieldKind::SingleSelect { options: vec!["Todo".into(), "In progress".into(), "Done".into()] } },
            FieldDef { name: "Priority".into(), kind: FieldKind::SingleSelect { options: vec!["P0".into(), "P1".into()] } },
            FieldDef { name: "Estimate".into(), kind: FieldKind::Number },
            FieldDef { name: "Due".into(), kind: FieldKind::Date },
            FieldDef { name: "Sprint".into(), kind: FieldKind::Iteration { iterations: vec![
                Iteration { id: "s2".into(), title: "Sprint 2".into(), start: "2026-11-30".parse().unwrap(), days: 14 }] } },
        ]
    }
    fn entry(n: u64) -> ProjectEntry {
        let mut f = BTreeMap::new();
        f.insert("Status".into(), FieldValue::SingleSelect { name: "In progress".into(), color: "YELLOW".into() });
        f.insert("Estimate".into(), FieldValue::Number(3.0));
        f.insert("Due".into(), FieldValue::Date("2026-12-05".parse().unwrap()));
        f.insert("Sprint".into(), FieldValue::Iteration { title: "Sprint 2".into(), id: "s2".into() });
        ProjectEntry {
            kind: ContentKind::Issue, repo: Some("o/a".parse().unwrap()), number: n, title: "Crash on start".into(),
            url: format!("https://github.com/o/a/issues/{n}"), state: ItemState::Open, state_reason: String::new(),
            issue_type: Some("Bug".into()), parent: None, labels: vec!["bug".into()], assignees: vec!["me".into()],
            author: "rep".into(), milestone: Some("v2.1".into()),
            created_at: "2026-11-01T00:00:00Z".parse().unwrap(), updated_at: "2026-12-01T00:00:00Z".parse().unwrap(),
            closed_at: None, is_draft_pr: false, linked_prs: vec![], fields: f,
        }
    }
    fn check(filter: &str) -> (bool, Vec<String>) {
        let fields = fields();
        let ctx = EvalCtx { today: "2026-12-03".parse().unwrap(), me: "me", fields: &fields };
        let mut f = Filter::parse(filter);
        f.prepare(&ctx);
        (f.matches(&entry(1), &ctx), f.skipped.clone())
    }
    #[test]
    fn qualifiers() {
        for (filter, want) in [
            ("is:open is:issue", true), ("is:closed", false), ("-is:pr", true),
            ("status:todo,\"in progress\"", true), ("-status:Done", true),
            ("label:bug", true), ("label:wip", false), ("assignee:@me", true), ("author:rep", true),
            ("milestone:v2.1", true), ("repo:o/a", true), ("type:bug", true),
            ("no:priority", true), ("has:priority", false), ("no:assignee", false), ("has:label", true),
            ("estimate:>=3", true), ("estimate:1..2", false), ("due:<=@today+7d", true),
            ("sprint:@current", true), ("sprint:@next", false), ("updated:>=@today-7d", true),
            ("crash", true), ("-crash", false), ("crash label:bug -status:Done", true),
        ] {
            assert_eq!(check(filter).0, want, "{filter}");
        }
    }
    #[test]
    fn unknown_terms_are_skipped_and_match() {
        let (ok, skipped) = check("label:bug colour:red status:");
        assert!(ok);
        assert_eq!(skipped, vec!["colour:red".to_string(), "status:".to_string()]);
    }
}
```

Sort test (`sort.rs`):

```rust
#[cfg(test)]
mod tests {
    // Build 3 entries with Priority P1, none, P0 and Estimate 2, 1, 3 (reuse a local `entry` helper
    // copied from eval.rs tests). Sort by [Priority asc] → P0, P1, none (option order, empties last).
    // Sort by [Estimate desc] → 3, 2, 1. Empty sort → input order kept.
}
```

Write those three assertions out in full in the test, using the option order `["P0","P1"]` from `fields()`.

- [ ] **Step 2:** `justrust test -p vett-core --lib project_filter` → FAIL.
- [ ] **Step 3: Implement `eval.rs`**

```rust
use super::parse::{Term, parse_term, tokenize};
use super::value::*;
use crate::forge::ItemState;
use crate::project_view::*;

const BUILTIN: &[&str] = &["is","status","label","assignee","author","milestone","repo","reason","type",
    "parent-issue","updated","created","closed","title","no","has"];

impl Filter {
    pub fn parse(input: &str) -> Filter {
        let mut terms = Vec::new();
        let mut skipped = Vec::new();
        for t in tokenize(input) {
            match parse_term(&t) { Ok(term) => terms.push(term), Err(raw) => skipped.push(raw) }
        }
        Filter { terms, skipped }
    }
    pub fn prepare(&mut self, ctx: &EvalCtx) {
        let known = |q: &str| BUILTIN.contains(&q) || ctx.fields.iter().any(|f| f.is_named(q));
        let (keep, drop): (Vec<_>, Vec<_>) = std::mem::take(&mut self.terms).into_iter().partition(|t| match t {
            Term::Text { .. } => true,
            Term::Qualified { qualifier, values, .. } => known(qualifier)
                && (!matches!(qualifier.as_str(), "no" | "has") || values.iter().all(|v| known(&v.to_ascii_lowercase()) || is_plural_builtin(v))),
        });
        self.terms = keep;
        // Unknown-qualifier terms first, then the unparsable ones from `parse`.
        let mut dropped: Vec<String> = drop.into_iter().map(|t| match t { Term::Qualified { raw, .. } => raw, Term::Text { text, .. } => text }).collect();
        dropped.append(&mut self.skipped);
        self.skipped = dropped;
    }
    pub fn matches(&self, e: &ProjectEntry, ctx: &EvalCtx) -> bool {
        self.terms.iter().all(|t| match t {
            Term::Text { negated, text } => text_matches(&format!("*{text}*"), &e.title) != *negated,
            Term::Qualified { negated, qualifier, values, .. } =>
                values.iter().any(|v| qualified(qualifier, v, e, ctx)) != *negated,
        })
    }
}

/// `no:assignee`, `has:labels`… accept singular and plural built-in names.
fn is_plural_builtin(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "assignee"|"assignees"|"label"|"labels"|"milestone"|"type"|"parent-issue")
}

fn has(field: &str, e: &ProjectEntry) -> bool {
    match field.to_ascii_lowercase().as_str() {
        "assignee" | "assignees" => !e.assignees.is_empty(),
        "label" | "labels" => !e.labels.is_empty(),
        "milestone" => e.milestone.is_some(),
        "type" => e.issue_type.is_some(),
        "parent-issue" => e.parent.is_some(),
        _ => e.field(field).is_some(),
    }
}

fn qualified(q: &str, v: &str, e: &ProjectEntry, ctx: &EvalCtx) -> bool {
    let me = |v: &str| if v == "@me" { ctx.me.to_string() } else { v.to_string() };
    let day = |t: &crate::Timestamp| t.to_zoned(jiff::tz::TimeZone::UTC).date();
    match q {
        "is" => match v.to_ascii_lowercase().as_str() {
            "open" => e.state == ItemState::Open,
            "closed" => e.state == ItemState::Closed,
            "merged" => e.state == ItemState::Merged,
            "draft" => e.kind == ContentKind::Draft || e.is_draft_pr,
            "issue" => e.kind == ContentKind::Issue,
            "pr" => e.kind == ContentKind::Pr,
            _ => false,
        },
        "label" => e.labels.iter().any(|l| text_matches(v, l)),
        "assignee" => e.assignees.iter().any(|a| text_matches(&me(v), a)),
        "author" => text_matches(&me(v), &e.author),
        "milestone" => e.milestone.as_deref().is_some_and(|m| text_matches(v, m)),
        "repo" => e.repo.as_ref().is_some_and(|r| text_matches(v, &r.to_string())),
        "reason" => text_matches(&v.replace(' ', "_"), &e.state_reason),
        "type" => e.issue_type.as_deref().is_some_and(|t| text_matches(v, t)),
        "parent-issue" => e.parent.as_deref().is_some_and(|p| text_matches(v, p)),
        "title" => text_matches(&format!("*{v}*"), &e.title),
        "updated" => parse_date(v, ctx.today).is_some_and(|b| b.test(&day(&e.updated_at))),
        "created" => parse_date(v, ctx.today).is_some_and(|b| b.test(&day(&e.created_at))),
        "closed" => e.closed_at.is_some_and(|c| parse_date(v, ctx.today).is_some_and(|b| b.test(&day(&c)))),
        "no" => !has(v, e),
        "has" => has(v, e),
        field => {
            let Some(def) = ctx.fields.iter().find(|f| f.is_named(field)) else { return true };
            let Some(val) = e.field(&def.name) else { return false };
            match (&def.kind, val) {
                (_, FieldValue::Text(t)) => text_matches(v, t),
                (_, FieldValue::SingleSelect { name, .. }) => text_matches(v, name),
                (_, FieldValue::Number(n)) => parse_number(v).is_some_and(|b| b.test(n)),
                (_, FieldValue::Date(d)) => parse_date(v, ctx.today).is_some_and(|b| b.test(d)),
                (FieldKind::Iteration { iterations }, FieldValue::Iteration { id, .. }) =>
                    iteration_ids(v, iterations, ctx.today).is_some_and(|ids| ids.contains(id)),
                (_, FieldValue::Iteration { title, .. }) => text_matches(v, title),
            }
        }
    }
}
```

Note: `status` is not special-cased: `prepare` keeps it as built-in, and `qualified` falls through to the field branch. The `match q` must have no `"status"` arm.

- [ ] **Step 4: Implement `sort.rs`**

```rust
use std::cmp::Ordering;
use crate::project_view::*;

fn key_cmp(a: Option<&FieldValue>, b: Option<&FieldValue>, def: Option<&FieldDef>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, _) => Ordering::Greater,
        (_, None) => Ordering::Less,
        (Some(a), Some(b)) => match (a, b) {
            (FieldValue::Number(x), FieldValue::Number(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
            (FieldValue::Date(x), FieldValue::Date(y)) => x.cmp(y),
            (FieldValue::SingleSelect { name: x, .. }, FieldValue::SingleSelect { name: y, .. }) => {
                let pos = |n: &str| match def.map(|d| &d.kind) {
                    Some(FieldKind::SingleSelect { options }) => options.iter().position(|o| o == n).unwrap_or(usize::MAX),
                    _ => usize::MAX,
                };
                pos(x).cmp(&pos(y)).then_with(|| x.cmp(y))
            }
            (FieldValue::Iteration { id: x, .. }, FieldValue::Iteration { id: y, .. }) => {
                let start = |id: &str| match def.map(|d| &d.kind) {
                    Some(FieldKind::Iteration { iterations }) => iterations.iter().find(|i| i.id == id).map(|i| i.start),
                    _ => None,
                };
                start(x).cmp(&start(y))
            }
            (FieldValue::Text(x), FieldValue::Text(y)) => x.to_lowercase().cmp(&y.to_lowercase()),
            _ => Ordering::Equal,
        },
    }
}

fn builtin(e: &ProjectEntry, name: &str) -> Option<FieldValue> {
    match name.to_ascii_lowercase().as_str() {
        "title" => Some(FieldValue::Text(e.title.clone())),
        "assignees" => e.assignees.first().map(|a| FieldValue::Text(a.clone())),
        "milestone" => e.milestone.clone().map(FieldValue::Text),
        "repository" => e.repo.as_ref().map(|r| FieldValue::Text(r.to_string())),
        "number" => Some(FieldValue::Number(e.number as f64)),
        _ => None,
    }
}

pub fn sort_entries(entries: &mut [&ProjectEntry], sort: &[SortField], fields: &[FieldDef]) {
    entries.sort_by(|a, b| {
        for s in sort {
            let def = fields.iter().find(|f| f.is_named(&s.field));
            let (va, vb) = (a.field(&s.field).cloned().or_else(|| builtin(a, &s.field)),
                            b.field(&s.field).cloned().or_else(|| builtin(b, &s.field)));
            let mut o = key_cmp(va.as_ref(), vb.as_ref(), def);
            // Empties stay last in both directions.
            if s.direction == SortDirection::Desc && va.is_some() && vb.is_some() { o = o.reverse(); }
            if o != Ordering::Equal { return o; }
        }
        Ordering::Equal
    });
}
```

`sort_by` is stable, so an empty `sort` keeps project order.

`mod.rs`:

```rust
mod eval; mod parse; mod sort; mod value;
pub use parse::{Term, parse_term, tokenize};
pub use sort::sort_entries;
pub use value::{Bound, Cmp, iteration_ids, parse_date, parse_number, text_matches};
use crate::project_view::FieldDef;

pub struct EvalCtx<'a> { pub today: jiff::civil::Date, pub me: &'a str, pub fields: &'a [FieldDef] }

#[derive(Debug, Clone, Default)]
pub struct Filter { terms: Vec<Term>, pub skipped: Vec<String> }
```

- [ ] **Step 5:** `justrust test -p vett-core --lib project_filter` → PASS. Commit: `git add -A crates/vett-core && git commit -m "feat(core): evaluate and sort GitHub Projects view filters"`

---

### Task 5: Forge port and fake

**Files:**
- Modify: `crates/vett-core/src/ports.rs` (after `add_to_board`, ~line 221)
- Modify: `crates/vett-testkit/src/fakes.rs` (`ForgeData`, `FakeForge` setters and impl), `crates/vett-testkit/src/builders.rs`

**Interfaces:**
- Produces:

```rust
// ports.rs, in trait Forge
    /// The projects linked to `repo` (`repository.projectsV2`), as (number, title).
    async fn linked_boards(&self, repo: &RepoSlug) -> Result<Vec<(u64, String)>, PortError>;
    /// The views of project `board` (resolved like [`Forge::board`]).
    async fn project_views(&self, repo: &RepoSlug, board: &BoardRef) -> Result<Vec<ProjectView>, PortError>;
    /// Every item of project `board` with its field values, and the project's fields.
    async fn project_snapshot(&self, repo: &RepoSlug, board: &BoardRef) -> Result<ProjectSnapshot, PortError>;
    /// The signed-in user's login (`@me`).
    async fn viewer_login(&self) -> Result<String, PortError>;
```

Check whether `FakeForge::with_user` already backs a `viewer`/`current_user` method on `Forge`; if the trait already has a "who am I" method, use that instead of adding `viewer_login` and drop it from this list (and from Tasks 6/7).

- Testkit:

```rust
// ForgeData
    linked_boards: HashMap<RepoSlug, Vec<(u64, String)>>,
    views: HashMap<(RepoSlug, u64), Vec<ProjectView>>,
    snapshots: HashMap<(RepoSlug, u64), ProjectSnapshot>,
    snapshot_calls: usize,
    fail_views: HashMap<RepoSlug, PortError>,
// FakeForge
    pub fn link_board(&self, repo: &str, number: u64, title: &str);
    pub fn add_views(&self, repo: &str, board: u64, views: Vec<ProjectView>);
    pub fn set_snapshot(&self, repo: &str, snapshot: ProjectSnapshot); // keyed by snapshot.number
    pub fn snapshot_calls(&self) -> usize;
    pub fn fail_views(&self, repo: &str, e: PortError);
// builders.rs
    pub fn view(number: u64, name: &str, layout: ViewLayout, filter: Option<&str>) -> ProjectView; // no sort
    pub fn project_entry(repo: &str, kind: ContentKind, number: u64) -> ProjectEntry; // title "Item {n}", author "reporter", open, created/updated ts("2026-11-01T00:00:00Z"), no fields
```

Fake impl: `project_views`/`project_snapshot` resolve `BoardRef::Number(n)` directly and `BoardRef::Title(t)` through `boards` (existing `find_board`) or `linked_boards`, return `PortError::new(PortErrorKind::NotFound, "no such board")` otherwise; honour `fail_views` for both; `project_snapshot` increments `snapshot_calls`. `viewer_login` returns the `with_user` login (or `"me"` when unset).

- [ ] **Step 1:** Add the methods to the trait. `justrust check` → compile errors in `GhForge` and `FakeForge` (that is the "failing test" for an interface task).
- [ ] **Step 2:** Implement the fake. In `GhForge` add temporary bodies returning `Err(PortError::internal("not yet implemented"))` — Task 6 replaces them in the same PR; do not merge between tasks.
- [ ] **Step 3:** Add a testkit unit test in `fakes.rs`' existing test module (or `crates/vett-testkit/tests/` if that's where fake tests live):

```rust
#[tokio::test]
async fn fake_project_views_resolve_by_title_and_fail() {
    let f = FakeForge::default();
    f.link_board("o/a", 7, "Roadmap");
    f.add_views("o/a", 7, vec![view(1, "Bugs", ViewLayout::Table, Some("label:bug"))]);
    let r = slug("o/a");
    assert_eq!(f.project_views(&r, &BoardRef::Title("roadmap".into())).await.unwrap().len(), 1);
    f.fail_views("o/a", PortError::internal("boom"));
    assert!(f.project_views(&r, &BoardRef::Number(7)).await.is_err());
}
```

- [ ] **Step 4:** `justrust test -p vett-testkit` → PASS; `justrust check --workspace` → OK.
- [ ] **Step 5:** `git commit -am "feat(core): forge port for project views and snapshots"`

---

### Task 6: gh adapter

**Files:**
- Modify: `crates/adapters/vett-forge-gh/src/args.rs`, `src/parse.rs`, `src/lib.rs`
- Create: `crates/adapters/vett-forge-gh/tests/fixtures/project_views.json`, `tests/fixtures/project_snapshot.json`
- Test: `crates/adapters/vett-forge-gh/tests/gh.rs` (new `mod project_views`)

**Interfaces:**
- Consumes: Task 1 types, Task 5 trait.
- Produces:

```rust
// args.rs
pub const VIEWS_FRAGMENT: &str;
pub fn project_views_args(repo: &RepoSlug) -> Vec<String>;
pub fn project_snapshot_query(org: bool) -> String;
pub fn project_snapshot_args(login: &str, org: bool, number: u64) -> Vec<String>;
pub fn viewer_args() -> Vec<String>; // ["api","user","--jq",".login"]
// parse.rs
pub fn parse_linked_boards(json: &str) -> Result<Vec<(u64, String)>, PortError>; // from boards_query output, repository.projectsV2 only
pub fn parse_project_views(json: &str, repo: &RepoSlug, board: &BoardRef) -> Result<Vec<ProjectView>, PortError>;
pub fn parse_project_snapshot(json: &str) -> Result<ProjectSnapshot, PortError>;
// BoardDetail gains `pub owner_is_org: bool` (from `__typename` added to BOARD_FRAGMENT's owner)
```

Queries. Both reuse the shape of `boards_query()` (repository projects + owner projects, then pick the board with the same matching as `parse_board`, so `BoardRef::Title` works). Extract the matching from `parse_board` into `fn find_project<'a, T>(nodes: impl Iterator<Item=&'a T>, board: &BoardRef, number: impl Fn(&T)->u64, title: impl Fn(&T)->&str) -> Option<&'a T>` and reuse it in all three parsers; keep `parse_board`'s NotFound hint text identical.

```rust
pub const VIEWS_FRAGMENT: &str = "fragment V on ProjectV2 { number title views(first: 50) { nodes { number name layout filter sortByFields(first: 10) { nodes { direction field { ... on ProjectV2FieldCommon { name } } } } } } }";

pub fn project_views_args(repo: &RepoSlug) -> Vec<String> {
    let q = format!("query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ projectsV2(first: 50) {{ nodes {{ ...V }} }} }} repositoryOwner(login: $owner) {{ ... on ProjectV2Owner {{ projectsV2(first: 100) {{ nodes {{ ...V }} }} }} }} }} {VIEWS_FRAGMENT}");
    vec!["api".into(), "graphql".into(), "-f".into(), format!("query={q}"),
         "-f".into(), format!("owner={}", repo.owner), "-f".into(), format!("name={}", repo.name)]
}
```


The snapshot needs the board number first (pagination needs one connection). `GhForge::project_snapshot` therefore: (1) runs `boards_args(repo)` + `parse_board` to get `BoardDetail.info.number` and owner login and whether it is an org or user — extend `BOARD_FRAGMENT`'s owner selection with `__typename` and `BoardDetail` with `owner_is_org: bool`; (2) runs:

```rust
pub fn project_snapshot_query(org: bool) -> String {
    let owner = if org { "organization" } else { "user" };
    format!("query($login: String!, $number: Int!, $endCursor: String) {{ {owner}(login: $login) {{ projectV2(number: $number) {{ number title \
fields(first: 50) {{ nodes {{ __typename ... on ProjectV2FieldCommon {{ name dataType }} ... on ProjectV2SingleSelectField {{ options {{ name }} }} \
... on ProjectV2IterationField {{ configuration {{ iterations {{ id title startDate duration }} completedIterations {{ id title startDate duration }} }} }} }} }} \
items(first: 100, after: $endCursor) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ isArchived \
fieldValues(first: 30) {{ nodes {{ __typename \
... on ProjectV2ItemFieldTextValue {{ text field {{ ... on ProjectV2FieldCommon {{ name }} }} }} \
... on ProjectV2ItemFieldNumberValue {{ number field {{ ... on ProjectV2FieldCommon {{ name }} }} }} \
... on ProjectV2ItemFieldDateValue {{ date field {{ ... on ProjectV2FieldCommon {{ name }} }} }} \
... on ProjectV2ItemFieldSingleSelectValue {{ name color field {{ ... on ProjectV2FieldCommon {{ name }} }} }} \
... on ProjectV2ItemFieldIterationValue {{ title iterationId field {{ ... on ProjectV2FieldCommon {{ name }} }} }} }} }} \
content {{ __typename \
... on DraftIssue {{ title createdAt updatedAt author: creator {{ login }} }} \
... on Issue {{ number title url state stateReason createdAt updatedAt closedAt repository {{ nameWithOwner }} author {{ login }} \
  assignees(first: 10) {{ nodes {{ login }} }} labels(first: 20) {{ nodes {{ name }} }} milestone {{ title }} issueType {{ name }} \
  parent {{ number repository {{ nameWithOwner }} }} \
  closedByPullRequestsReferences(first: 20, includeClosedPrs: true) {{ nodes {{ number title state url baseRefName author {{ login }} }} }} }} \
... on PullRequest {{ number title url state isDraft createdAt updatedAt closedAt repository {{ nameWithOwner }} author {{ login }} \
  assignees(first: 10) {{ nodes {{ login }} }} labels(first: 20) {{ nodes {{ name }} }} milestone {{ title }} }} }} }} }} }} }} }}")
}
pub fn project_snapshot_args(login: &str, org: bool, number: u64) -> Vec<String> {
    vec!["api".into(), "graphql".into(), "--paginate".into(), "--slurp".into(),
         "-f".into(), format!("query={}", project_snapshot_query(org)),
         "-f".into(), format!("login={login}"), "-F".into(), format!("number={number}")]
}
```

(`parse_project_snapshot` reads the slurped pages, taking `number`/`title`/`fields` from page 1 and concatenating `items` across pages. Skip `isArchived` items. Status and every other single-select field land in `fields` by field name; `dataType` values `TITLE`, `ASSIGNEES`, `LABELS`, `MILESTONE`, `REPOSITORY`, `LINKED_PULL_REQUESTS`, `REVIEWERS`, `PARENT_ISSUE`, `SUB_ISSUES_PROGRESS`, `TRACKS`, `TRACKED_BY` map to `FieldKind::Builtin`; `TEXT`→Text, `NUMBER`→Number, `DATE`→Date, `SINGLE_SELECT`→SingleSelect, `ITERATION`→Iteration. Unknown dataType → Builtin. Layout strings `TABLE_LAYOUT`/`BOARD_LAYOUT`/`ROADMAP_LAYOUT` → `ViewLayout`; unknown layouts → `Board` (never listed). `stateReason` `NOT_PLANNED`→`not_planned`. Issue `state` `OPEN|CLOSED`, PR `OPEN|CLOSED|MERGED` → `ItemState`. Iteration `duration` is days; `startDate` is `YYYY-MM-DD`. Use the existing `login()` helper for authors.)

- [ ] **Step 1: Fixtures.** Write `project_views.json`: one page with `data.repository.projectsV2.nodes = [{number:7,title:"Roadmap",views:{nodes:[{number:1,name:"Bugs",layout:"TABLE_LAYOUT",filter:"label:bug -status:Done",sortByFields:{nodes:[{direction:"DESC",field:{name:"Priority"}}]}},{number:2,name:"Board",layout:"BOARD_LAYOUT",filter:null,sortByFields:{nodes:[]}}]}}]` and `data.repositoryOwner.projectsV2.nodes = []`. Write `project_snapshot.json`: a JSON array of two pages, each `{"data":{"organization":{"projectV2":{…}}}}`; page 1 has fields Status (SINGLE_SELECT, options Todo/In progress/Done), Priority (SINGLE_SELECT P0/P1), Estimate (NUMBER), Sprint (ITERATION with one active and one completed iteration), Title (TITLE); items: issue #12 (Status "In progress" YELLOW, Priority P1 RED, assignee "ann", label "bug", one closing PR #30), a PR #30, a draft; page 2: issue #13 with no field values, and an archived issue #14.
- [ ] **Step 2: Failing tests** in `tests/gh.rs`:

```rust
mod project_views {
    use super::*;
    use vett_core::project_view::*;
    use vett_forge_gh::parse::{parse_project_views, parse_project_snapshot};

    #[test]
    fn views_of_the_board_by_title() {
        let views = parse_project_views(&fixture("project_views.json"), &slug("o/a"), &BoardRef::Title("roadmap".into())).unwrap();
        assert_eq!(views.len(), 2);
        assert_eq!(views[0], ProjectView { number: 1, name: "Bugs".into(), layout: ViewLayout::Table,
            filter: Some("label:bug -status:Done".into()),
            sort: vec![SortField { field: "Priority".into(), direction: SortDirection::Desc }] });
        assert_eq!(views[1].layout, ViewLayout::Board);
    }
    #[test]
    fn unknown_board_is_not_found_with_hint() {
        let e = parse_project_views(&fixture("project_views.json"), &slug("o/a"), &BoardRef::Number(99)).unwrap_err();
        assert_eq!(e.kind, PortErrorKind::NotFound);
        assert!(format!("{e:?}").contains("read:project"));
    }
    #[test]
    fn snapshot_pages_fields_and_items() {
        let s = parse_project_snapshot(&fixture("project_snapshot.json")).unwrap();
        assert_eq!((s.number, s.title.as_str()), (7, "Roadmap"));
        assert!(matches!(s.fields.iter().find(|f| f.name == "Sprint").unwrap().kind, FieldKind::Iteration { ref iterations } if iterations.len() == 2));
        let nums: Vec<_> = s.entries.iter().map(|e| (e.kind, e.number)).collect();
        assert_eq!(nums, vec![(ContentKind::Issue, 12), (ContentKind::Pr, 30), (ContentKind::Draft, 0), (ContentKind::Issue, 13)]);
        let e = &s.entries[0];
        assert_eq!(e.field("Priority"), Some(&FieldValue::SingleSelect { name: "P1".into(), color: "RED".into() }));
        assert_eq!(e.assignees, vec!["ann".to_string()]);
        assert_eq!(e.linked_prs[0].number, 30);
    }
    #[tokio::test]
    async fn snapshot_resolves_board_then_pages() {
        let dir = tempfile::tempdir().unwrap();
        let boards = dir.path().join("boards.json");
        std::fs::write(&boards, fixture("boards.json")).unwrap();
        let snap = dir.path().join("snap.json");
        std::fs::write(&snap, fixture("project_snapshot.json")).unwrap();
        let gh = fake_gh(dir.path(), &format!(
            "echo x >> {calls}\ncase \"$*\" in *--paginate*) cat {snap};; *) cat {boards};; esac",
            calls = dir.path().join("calls").display(), snap = snap.display(), boards = boards.display()));
        let forge = GhForge::new(gh);
        let s = forge.project_snapshot(&slug(BOARDS_REPO), &BoardRef::Number(BOARDS_NUMBER)).await.unwrap();
        assert_eq!(s.entries.len(), 4);
        assert_eq!(std::fs::read_to_string(dir.path().join("calls")).unwrap().lines().count(), 2);
    }
}
```

Set `BOARDS_REPO`/`BOARDS_NUMBER` to a repo slug and board number that exist in the existing `boards.json` fixture (read it; reuse whatever the existing board tests use). Add `__typename` to that fixture's owner objects if Step 3 extends `BOARD_FRAGMENT`. Check `tempfile` is already a dev-dependency (the existing fake-gh tests use a temp dir; reuse whatever they use).

- [ ] **Step 3:** `justrust test -p vett-forge-gh project_views` → FAIL.
- [ ] **Step 4:** Implement args, parsers (serde structs mirroring the JSON with `#[serde(rename_all = "camelCase")]`, `#[serde(tag = "__typename")]` enums for field values/content, `Option` everywhere GitHub can null), and `GhForge` methods:

```rust
async fn linked_boards(&self, repo: &RepoSlug) -> Result<Vec<(u64, String)>, PortError> {
    let json = self.gh(args::boards_args(repo)).await?;
    parse::parse_linked_boards(&json)
}
async fn project_views(&self, repo: &RepoSlug, board: &BoardRef) -> Result<Vec<ProjectView>, PortError> {
    let json = self.gh(args::project_views_args(repo)).await?;
    parse::parse_project_views(&json, repo, board)
}
async fn project_snapshot(&self, repo: &RepoSlug, board: &BoardRef) -> Result<ProjectSnapshot, PortError> {
    let detail = parse::parse_board(&self.gh(args::boards_args(repo)).await?, repo, board)?;
    let json = self.gh(args::project_snapshot_args(&detail.info.owner, detail.owner_is_org, detail.info.number)).await?;
    parse::parse_project_snapshot(&json)
}
async fn viewer_login(&self) -> Result<String, PortError> {
    Ok(self.gh(args::viewer_args()).await?.trim().to_string())
}
```

- [ ] **Step 5:** `justrust test -p vett-forge-gh` → PASS (all, including existing board tests). Commit: `git add -A crates/adapters && git commit -m "feat(forge-gh): project views and snapshots"`

---

### Task 7: Service, config, wiring

**Files:**
- Create: `crates/vett-core/src/services/project_views.rs`; modify `services/mod.rs`
- Modify: `crates/vett-daemon/src/config.rs` (`RepoConfig.priority_field`, `Config::priority_fields()`), `crates/vett-daemon/src/state.rs` (construct + `Inner.project_views`)
- Modify: spec Config line → "`priority_field` under `[projects."owner/name"]`"
- Test: `crates/vett-core/tests/project_views.rs`

**Interfaces:**
- Consumes: Tasks 1, 4, 5; `Boards`/`BoardPrefs`, `Listing`, `RepoWarning`, `Scope`, `Clock`.
- Produces:

```rust
#[derive(Debug, Clone, PartialEq)]
pub struct BoardViews { pub repo: RepoSlug, pub board: u64, pub title: String, pub views: Vec<ProjectView> }

#[derive(Debug, Clone, PartialEq)]
pub struct ViewItems { pub items: Vec<ViewItem>, pub skipped_terms: Vec<String> }

pub type PriorityFields = HashMap<RepoSlug, String>;

#[derive(Clone)]
pub struct ProjectViewsService { /* store, forge, clock, prefs: Arc<BoardPrefs>, priority: Arc<PriorityFields>, cache: Arc<Mutex<HashMap<(RepoSlug,u64),(Timestamp, Arc<ProjectSnapshot>)>>>, me: Arc<Mutex<Option<String>>> */ }

impl ProjectViewsService {
    pub fn new(store: Arc<dyn Store>, forge: Arc<dyn Forge>, clock: Arc<dyn Clock>) -> Self;
    #[must_use] pub fn with_board_prefs(self, prefs: BoardPrefs) -> Self;
    #[must_use] pub fn with_priority_fields(self, p: PriorityFields) -> Self;
    /// Per repo of `scope`: its configured board, else its linked boards; table views only.
    /// A repo whose views cannot be fetched → a `RepoWarning` with `board: true`.
    pub async fn views(&self, scope: Scope) -> CoreResult<Listing<BoardViews>>;
    /// `refresh` bypasses the cache. Cache TTL: 30 s (`CACHE_SECS`).
    pub async fn view_items(&self, repo: &RepoSlug, board: u64, view: u64, refresh: bool) -> CoreResult<ViewItems>;
}
pub const CACHE_SECS: i64 = 30;
```

`view_items` steps: `project_of(repo)` check (copy `ForgeMetaService`'s helper behaviour: NotFound when unregistered); get views via `forge.project_views(repo, &BoardRef::Number(board))`, find `view` (NotFound otherwise); get snapshot (cache by `(repo, board)`, compare `clock.now()`); `me` = cached `viewer_login()` (on error use `""` so `@me` matches nothing); `Filter::parse(view.filter.unwrap_or_default())`, `prepare`; keep entries with `kind == Issue` that match; `sort_entries`; map to `ViewItem`:

```rust
fn to_row(e: &ProjectEntry, project: &str, priority_field: &str) -> Option<ViewItem> {
    let select = |name: &str| match e.field(name) {
        Some(FieldValue::SingleSelect { name, color }) => Some(BoardStatus { project: project.into(), name: name.clone(), color: color.clone() }),
        _ => None,
    };
    let who = match e.assignees.as_slice() {
        [] => e.author.clone(),
        [one] => one.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()),
    };
    Some(ViewItem {
        repo: e.repo.clone()?, number: e.number, title: e.title.clone(), url: e.url.clone(), state: e.state,
        milestone: e.milestone.clone(), labels: e.labels.clone(), who,
        status: select("Status"), priority: select(priority_field),
        linked_prs: e.linked_prs.iter().map(|p| p.number).collect(),
    })
}
```

The `today` for filters is `clock.now().to_zoned(jiff::tz::TimeZone::system()).date()`.

- [ ] **Step 1: Failing tests** `crates/vett-core/tests/project_views.rs` — build a `World` like `tests/forge_meta.rs` (copy its `world()` setup: `MemStore`, register `acme/widget`, `FakeForge`, `FixedClock::at("2026-12-03T12:00:00Z")`). Tests:

```rust
#[tokio::test] async fn lists_table_views_of_configured_board() {
    // fake: add_board("acme/widget", 7, "Roadmap", &["Todo"]); add_views(7, [Table "Bugs", Board "Kanban", Roadmap "Plan"]);
    // service.with_board_prefs({acme/widget: Number(7)}).views(Scope::All)
    // assert one BoardViews { board: 7, title: "Roadmap", views: ["Bugs"] }
}
#[tokio::test] async fn falls_back_to_linked_boards() {
    // no prefs; link_board(3,"A"), link_board(4,"B") each with one table view → two BoardViews in that order
}
#[tokio::test] async fn view_failure_is_a_board_warning() {
    // fail_views → listing.items empty for that repo, warnings[0].board == true
}
#[tokio::test] async fn view_items_filters_sorts_and_maps() {
    // snapshot 7 with: issue 1 (label bug, Priority P1, Status Todo, assignees [ann, bob]),
    //   issue 2 (label bug, Priority P0, no assignees, author "rep", linked PR 30),
    //   issue 3 (label docs), PR 4 (label bug), draft.
    // view filter "label:bug", sort Priority asc (options P0,P1).
    // assert numbers [2, 1]; row 1 who "ann +1", status Some(Todo), priority Some(P1); row 2 who "rep", linked_prs [30]
}
#[tokio::test] async fn skipped_terms_are_reported() {
    // filter "label:bug colour:red" → skipped_terms == ["colour:red"]
}
#[tokio::test] async fn priority_field_is_configurable() {
    // with_priority_fields({acme/widget: "Urgency"}) and an entry with Urgency=High → priority name "High"
}
#[tokio::test] async fn snapshot_is_cached_until_refresh_or_ttl() {
    // view_items twice → snapshot_calls()==1; refresh=true → 2; clock.advance_secs(31) → 3
}
```

Write every test body out fully with the builders from Task 5 (`project_entry`, `view`) — the comments above state the exact data and assertions.

- [ ] **Step 2:** `justrust test -p vett-core --test project_views` → FAIL.
- [ ] **Step 3:** Implement the service. Config:

```rust
// RepoConfig
    /// The single-select field shown as `prio` in project views. Default `Priority`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority_field: Option<String>,
// Config
    pub fn priority_fields(&self) -> Result<PriorityFields, ConfigError> { /* like board_prefs */ }
```

Add a `config.rs` unit test: parsing `[projects."o/a"]\npriority_field = "Urgency"` yields it. In `state.rs`, next to `forge_meta`: `let project_views = ProjectViewsService::new(ports.store.clone(), ports.forge.clone(), ports.clock.clone()).with_board_prefs(boards.clone()).with_priority_fields(config.priority_fields()?);` and add `pub project_views: ProjectViewsService` to `Inner`. Default when no entry: `"Priority"`.
- [ ] **Step 4:** `justrust test -p vett-core -p vett-daemon` → PASS.
- [ ] **Step 5:** `git add -A && git commit -m "feat(core): project views service; priority_field config"`

---

### Task 8: API, daemon routes, client

**Files:**
- Modify: `crates/vett-api/src/routes.rs`, `crates/vett-api/src/dto.rs`, `crates/vett-daemon/src/routes/forge.rs`, `crates/vett-daemon/src/routes/mod.rs`, `crates/vett-daemon/src/convert.rs`, `crates/vett-client/src/forge.rs`
- Test: `crates/vett-daemon/tests/api.rs` (new `mod project_views`), `crates/vett-client/tests/forge.rs`

**Interfaces:**
- Produces:

```rust
// routes.rs
pub const FORGE_PROJECT_VIEWS: &str = "/v1/forge/project-views";
pub const FORGE_PROJECT_VIEW_ITEMS: &str = "/v1/forge/project-views/items";
// dto.rs (derive Debug, Clone, PartialEq, Eq, Serialize, Deserialize like neighbours)
pub struct ProjectViewDto { pub number: u64, pub name: String, pub filter: Option<String> }
pub struct BoardViewsDto { pub repo: String, pub board: u64, pub title: String, pub views: Vec<ProjectViewDto> }
pub struct ViewItemDto { pub repo: String, pub number: u64, pub title: String, pub url: String, pub state: ItemStateDto,
    pub milestone: Option<String>, pub labels: Vec<String>, pub who: String,
    pub status: Option<BoardStatusDto>, pub priority: Option<BoardStatusDto>, pub linked_prs: Vec<u64> }
pub struct ViewItemsDto { pub items: Vec<ViewItemDto>, pub skipped_terms: Vec<String> }
pub struct ViewItemsParams { pub repo: String, pub board: u64, pub view: u64, #[serde(default)] pub refresh: bool }
// client
pub async fn project_views(&self, params: &ForgeMetaParams) -> Result<ListDto<BoardViewsDto>, ClientError>;
pub async fn project_view_items(&self, params: &ViewItemsParams) -> Result<ViewItemsDto, ClientError>;
```

- [ ] **Step 1: Failing daemon tests** (`mod project_views` in `crates/vett-daemon/tests/api.rs`, following `mod milestones_and_labels` setup):

```rust
// GET /v1/forge/project-views → 200, body.items[0].views[0].name == "Bugs", only table views
// GET /v1/forge/project-views/items?repo=acme/widget&board=7&view=1 → items numbers [2,1], skipped_terms []
// GET …/items?repo=nope/x&board=7&view=1 → 404 (unregistered)
// GET …/items with view=99 → 404
```

Write each as a full `#[tokio::test]` using that module's `call(&h.app, "GET", path, None)` helper and the harness's fake forge setters.
- [ ] **Step 2:** `justrust test -p vett-daemon project_views` → FAIL.
- [ ] **Step 3: Implement** handlers mirroring `milestones`/`milestone_items`:

```rust
/// `GET /v1/forge/project-views`: each repository's boards with their table views.
pub async fn project_views(State(s): State<AppState>, ApiQuery(p): ApiQuery<ForgeMetaParams>)
    -> Result<Json<ListDto<BoardViewsDto>>, ApiError> {
    let scope = meta_scope(&s, &p).await?; // match how `milestones` calls it (await or not)
    let listing = s.project_views.views(scope).await?;
    Ok(Json(convert::listing(listing, convert::board_views)))
}
/// `GET /v1/forge/project-views/items?repo=&board=&view=&refresh=`: the view's issues.
pub async fn project_view_items(State(s): State<AppState>, ApiQuery(p): ApiQuery<ViewItemsParams>)
    -> Result<Json<ViewItemsDto>, ApiError> {
    let repo = parse_repo(&p.repo)?;
    let v = s.project_views.view_items(&repo, p.board, p.view, p.refresh).await?;
    Ok(Json(ViewItemsDto { items: v.items.into_iter().map(convert::view_item).collect(), skipped_terms: v.skipped_terms }))
}
```

Register both in `routes/mod.rs` next to `FORGE_MILESTONES`. Add `convert::board_views` and `convert::view_item` (use the existing private `state()` and `board_status()`; status/priority map with `board_status(Some(x))`). Client methods use `get_query`. Add a client test in `crates/vett-client/tests/forge.rs` following the `milestone_items` test there.
- [ ] **Step 4:** `justrust test -p vett-api -p vett-daemon -p vett-client` → PASS.
- [ ] **Step 5:** `git add -A && git commit -m "feat(daemon): project views routes and client"`

---

### Task 9: TUI — view rows in Milestones and the view items table

**Files:**
- Create: `crates/vett-tui/src/views/project_views.rs`
- Modify: `crates/vett-tui/src/msg.rs`, `effect.rs`, `runtime.rs`, `app.rs`, `views/milestones.rs`, `views/mod.rs`, `testutil.rs`

**Interfaces:**
- Consumes: Task 8 DTOs and client methods.
- Produces:

```rust
// msg.rs
Loaded::ProjectViews(ListDto<BoardViewsDto>)                       // fetched with Resource::Milestones
Msg::ViewItems { repo: String, board: u64, view: u64, result: Result<ViewItemsDto, String> }
// effect.rs
Effect::FetchViewItems { repo: String, board: u64, view: u64, refresh: bool }
// app.rs Data
pub project_views: Option<ListDto<BoardViewsDto>>,
// views/project_views.rs
#[derive(Debug)]
pub struct OpenView { pub repo: String, pub board: u64, pub view: u64, pub project: String, pub name: String,
    pub items: Option<Result<ViewItemsDto, String>>, pub sel: ListSelection, pub filter: Filter,
    pub loading: bool, pub fetched_at: Option<Instant>, pub stale: bool, pub refresh: bool }
pub const KEYS: &[(&str, &str)];
pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>>;
pub fn on_items(app: &mut App, repo: &str, board: u64, view: u64, result: Result<ViewItemsDto, String>);
pub fn poll(app: &mut App) -> Vec<Effect>;
pub fn draw(app: &App, open: &OpenView, frame: &mut Frame, area: Rect);
pub fn item_ref(i: &ViewItemDto) -> ItemRef;  // kind Issue
// views/milestones.rs
pub enum ListRow<'a> { Milestone(&'a MilestoneDto), Heading { title: &'a str, warning: Option<&'a str> }, View { board: &'a BoardViewsDto, view: &'a ProjectViewDto } }
pub(crate) fn list_rows(app: &App) -> Vec<ListRow<'_>>;   // milestones (filtered as now), then per board a Heading + its views
// MilestonesState gains
pub view: Option<project_views::OpenView>,
```

Fetching: `runtime.rs` fetch for `Resource::Milestones` fetches milestones and project views concurrently (`futures::join!`) and sends both `Loaded` messages; a project-views error becomes a warning on the board group (store `Err` text as a `ListDto` with one `WarningDto { board: true, … }` built in the runtime) — milestones still load. `execute_forge` handles `FetchViewItems` → `client.project_view_items(&ViewItemsParams{…})` → `Msg::ViewItems`.

Keys: in `milestones::on_key`, if `app.milestones.view.is_some()` delegate to `project_views::on_key` first. `enter` on a `ListRow::View` sets `view = Some(OpenView { stale: true, items: None, … })`; on `Heading` it does nothing. Selection keys use `list_rows` instead of `listed`; headings are skipped by `j`/`k` (move past them). In `project_views::on_key`: `esc`/`backspace` → `view = None`; `r` → `stale = true; refresh = true`; `o` → `OpenUrl(item.url)`; `m`/`L` → `LoadMilestoneChoices`/`LoadLabelChoices` with `item_ref`; `l` → `milestones::launch_issue(app, repo, issue)` — check its parameter types; if it takes `&ForgeItemDto`, build one from the `ViewItemDto` (kind Issue, body "") in a helper `as_forge_item`; `I` → same effect as the milestone `I`, with milestone `None`.

Drawing (`project_views::draw`): title `"{project} › {name} ({count})"`; headers `["status", "#", "prio", "who", "title", "PRs"]`; constraints `[Length(STATUS_WIDTH), Length(6), Length(6), Length(14), Min(20), Length(12)]`; cells: `fmt::board_span(i.status.as_ref())`, `format!("#{}", i.number)`, `fmt::board_span(i.priority.as_ref())` (shows name; `-` when none — check `board_span` prints `-` for `None`, it does per milestones), `i.who`, `i.title`, `i.linked_prs.iter().map(|n| format!("#{n}")).join(" ")`. Footer: when `skipped_terms` non-empty, yellow `filter: skipped "a", "b"`, else the dim key hints. Error → the error text and `r: retry`. In `draw_list`, `Heading` renders `Project: {title}` bold spanning the first cell (other cells empty) and a `⚠ {warning}` yellow cell when present; `View` renders `  ▤ {name}` and the item count when that view's items are loaded (keep a `HashMap<(String,u64,u64), usize>` of counts in `MilestonesState`, filled by `on_items`).

`PaneId`: add `PaneId::ViewItems`; record hits like `MilestoneItems`.

`testutil.rs` additions:

```rust
pub fn board_views() -> ListDto<BoardViewsDto> {
    ListDto { items: vec![BoardViewsDto { repo: "o/a".into(), board: 7, title: "Roadmap".into(), views: vec![
        ProjectViewDto { number: 1, name: "Bugs".into(), filter: Some("label:bug".into()) },
        ProjectViewDto { number: 2, name: "Backlog".into(), filter: None }] }], warnings: vec![] }
}
pub fn view_items() -> ViewItemsDto {
    ViewItemsDto { skipped_terms: vec![], items: vec![
        ViewItemDto { repo: "o/a".into(), number: 1613, title: "Crash on start".into(), url: "https://github.com/o/a/issues/1613".into(),
            state: ItemStateDto::Open, milestone: Some("v2.1".into()), labels: vec!["bug".into()], who: "ann +1".into(),
            status: Some(board("In Progress", "YELLOW")), priority: Some(BoardStatusDto { project: "Roadmap".into(), name: "P1".into(), color: "RED".into() }),
            linked_prs: vec![30, 31] },
        ViewItemDto { repo: "o/a".into(), number: 9, title: "Fix the typo".into(), url: "https://github.com/o/a/issues/9".into(),
            state: ItemStateDto::Open, milestone: None, labels: vec![], who: "rep".into(), status: None, priority: None, linked_prs: vec![] }] }
}
```

- [ ] **Step 1: Failing tests** (in `views/project_views.rs` `#[cfg(test)] mod tests`, `use crate::testutil::*;`):

```rust
fn on_milestones() -> App {
    let mut app = app();
    let fx = update(&mut app, key('6'));
    assert!(fx.contains(&Effect::Fetch(Resource::Milestones)), "{fx:?}");
    update(&mut app, Msg::Loaded(Loaded::Milestones(milestones())));
    update(&mut app, Msg::Loaded(Loaded::ProjectViews(board_views())));
    app
}
fn on_view() -> App {
    let mut app = on_milestones();
    // milestones() has 3 rows; then heading (skipped), then "Bugs".
    for _ in 0..3 { update(&mut app, key('j')); }
    let fx = update(&mut app, code(KeyCode::Enter));
    assert_eq!(fx, vec![Effect::FetchViewItems { repo: "o/a".into(), board: 7, view: 1, refresh: false }]);
    update(&mut app, Msg::ViewItems { repo: "o/a".into(), board: 7, view: 1, result: Ok(view_items()) });
    app
}
#[test] fn list_groups_views_under_project_heading() {
    let app = on_milestones();
    let out = render(&app, 120, 20);
    assert!(out.contains("Project: Roadmap"));
    assert!(out.contains("▤ Bugs") && out.contains("▤ Backlog"));
}
#[test] fn view_items_columns() {
    let app = on_view();
    let out = render(&app, 120, 20);
    assert!(out.contains("Roadmap › Bugs (2)"));
    for want in ["In Progress", "#1613", "P1", "ann +1", "Crash on start", "#30 #31", "rep"] { assert!(out.contains(want), "{want}\n{out}"); }
}
#[test] fn keys_and_back() {
    let mut app = on_view();
    let fx = update(&mut app, key('o'));
    assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/a/issues/1613".into())));
    let fx = update(&mut app, key('r'));
    let fx = [fx, tick(&mut app, std::time::Duration::from_millis(10))].concat();
    assert!(fx.contains(&Effect::FetchViewItems { repo: "o/a".into(), board: 7, view: 1, refresh: true }), "{fx:?}");
    update(&mut app, code(KeyCode::Esc));
    assert!(app.milestones.view.is_none());
    assert!(render(&app, 120, 20).contains("Milestones (3)"));
}
#[test] fn skipped_filter_terms_show_in_footer() {
    let mut app = on_milestones();
    for _ in 0..3 { update(&mut app, key('j')); }
    update(&mut app, code(KeyCode::Enter));
    let mut items = view_items(); items.skipped_terms = vec!["colour:red".into()];
    update(&mut app, Msg::ViewItems { repo: "o/a".into(), board: 7, view: 1, result: Ok(items) });
    assert!(render(&app, 120, 20).contains(r#"filter: skipped "colour:red""#));
}
#[test] fn board_warning_row() {
    let mut app = on_milestones();
    let mut bv = board_views(); bv.items.clear(); bv.warnings = vec![board_warning("o/a")];
    update(&mut app, Msg::Loaded(Loaded::ProjectViews(bv)));
    assert!(render(&app, 120, 20).contains("⚠"));
}
```

If the existing `milestones.rs` tests rely on `key('j')` counts that change because of the new rows, they shouldn't: new rows come after the milestones. Run the whole milestones test module too.
- [ ] **Step 2:** `justrust test -p vett-tui project_views` → FAIL.
- [ ] **Step 3:** Implement as specified in Interfaces. Wire `views/mod.rs` `KEYS` (show `project_views::KEYS` when a view is open), `filter_mut` (the open view's `filter`), `nav`, `poll` (`project_views::poll` returns `FetchViewItems` when `stale && !loading`, then clears `stale`/`refresh` and sets `loading`), `draw` (draw the view when open). `app.rs` `handle_forge` routes `Msg::ViewItems` to `project_views::on_items`; `on_event` marks an open view stale on `forge.*` events like `mark_items_stale`. Add `ViewItems` to the `Effect` label list in `runtime.rs` near line 219 (`"a project view fetch"`).
- [ ] **Step 4:** `justrust test -p vett-tui` → PASS (all TUI tests).
- [ ] **Step 5:** `git add -A && git commit -m "feat(tui): GitHub Projects table views in Milestones"`

---

### Task 10: Docs, full verification, PR

**Files:**
- Modify: `README.md` (Milestones/TUI section and config section)

- [ ] **Step 1:** README: under the TUI's Milestones description add: "Below the milestones, each repository's GitHub Projects board lists its table views (`▤`); `enter` lists the view's issues — status, #, prio, assignee, title, linked PRs — with the view's filter and sort applied. Filter terms vett cannot apply are skipped and named in the footer." Under config add `priority_field = "Priority"` to the `[projects."owner/name"]` example with a one-line comment. Mention `gh auth refresh -s project` is needed.
- [ ] **Step 2:** Run `cargo fmt --all --check`, `justrust clippy --workspace --all-targets -- -D warnings`, `justrust test --workspace`. All must pass; fix and re-run otherwise.
- [ ] **Step 3:** Manual check against a real board: `target/debug/vett` TUI → Milestones; confirm views appear and a view's items match GitHub's web view for the same filter.
- [ ] **Step 4:** `git commit -am "docs: project views in Milestones"`; push the branch and open the PR with `vett pr create` (it asks before posting). Then watch CI for the pushed sha.
