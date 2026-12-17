//! GitHub-style list queries: `is:open author:alice -label:wip sort:updated-desc fix login`,
//! with `OR` clauses (`is:conflicting OR review:changes_requested`) and numeric comparisons
//! (`threads:>0`, `agents:>=1`).

use crate::{
    BuildDto, ProjectDto, PullRequestDto, ReviewDto, ReviewRequestDto, TaskDto, WorktreeRowDto,
};

/// Comparison operator inside a qualifier value (`key:>N`, `key:>=N`, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Gt,
    Ge,
    Lt,
    Le,
}

impl CmpOp {
    fn holds(self, ord: Option<std::cmp::Ordering>) -> bool {
        use std::cmp::Ordering::{Equal, Greater, Less};
        matches!(
            (self, ord),
            (Self::Gt, Some(Greater))
                | (Self::Lt, Some(Less))
                | (Self::Ge, Some(Greater | Equal))
                | (Self::Le, Some(Less | Equal))
        )
    }
}

/// One parsed piece of a query clause.
#[derive(Debug, Clone, PartialEq)]
pub enum Term {
    Text(String),
    Qual {
        key: String,
        value: String,
        neg: bool,
    },
    Cmp {
        key: String,
        op: CmpOp,
        rhs: f64,
        neg: bool,
    },
    /// Comparison whose right-hand side is not a number (`updated:>2026-01-01`): compared
    /// as lowercase text, which orders ISO dates correctly.
    CmpText {
        key: String,
        op: CmpOp,
        rhs: String,
        neg: bool,
    },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    /// Disjunctive clauses (`OR`). Within each clause, all terms must match (`AND`).
    /// An empty `clauses` list matches every row.
    pub clauses: Vec<Vec<Term>>,
    /// `sort:key` or `sort:key-asc` / `-desc` (descending by default, like GitHub).
    pub sort: Option<(String, bool)>,
}

/// What a row offers to a query: values per qualifier key (several for labels), and text.
pub trait Row {
    fn values(&self, key: &str) -> Vec<String>;
    fn text(&self) -> String;
}

/// Splits on whitespace outside double quotes; quotes are dropped.
pub fn tokens(s: &str) -> Vec<String> {
    tokens_quoted(s).into_iter().map(|(t, _)| t).collect()
}

/// Like [`tokens`], also reporting whether any part of the token was quoted.
fn tokens_quoted(s: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut was_quoted = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                was_quoted = true;
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), was_quoted));
                }
                was_quoted = false;
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push((cur, was_quoted));
    }
    out
}

/// A finite number from a row/query value (`#12`, `$3.50`, `-0.5`); `nan`/`inf` are text.
fn parse_num(v: &str) -> Option<f64> {
    v.trim()
        .trim_start_matches(['#', '$'])
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
}

/// Orders two values: finite numbers numerically (before text), everything else as
/// lowercase text. Shared by every surface so sorting agrees everywhere.
#[must_use]
pub fn compare_values(a: &str, b: &str) -> std::cmp::Ordering {
    match (parse_num(a), parse_num(b)) {
        // `+ 0.0` folds -0.0 into 0.0.
        (Some(x), Some(y)) => (x + 0.0).total_cmp(&(y + 0.0)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

enum CmpRhs {
    Num(f64),
    Text(String),
}

fn parse_cmp(v: &str) -> Option<(CmpOp, CmpRhs)> {
    let (op, rest) = if let Some(r) = v.strip_prefix(">=") {
        (CmpOp::Ge, r)
    } else if let Some(r) = v.strip_prefix("<=") {
        (CmpOp::Le, r)
    } else if let Some(r) = v.strip_prefix('>') {
        (CmpOp::Gt, r)
    } else {
        let r = v.strip_prefix('<')?;
        (CmpOp::Lt, r)
    };
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    let rhs = parse_num(rest).map_or_else(|| CmpRhs::Text(rest.to_lowercase()), CmpRhs::Num);
    Some((op, rhs))
}

impl Query {
    #[allow(clippy::many_single_char_names)] // tokens, keys, values: short-lived
    #[must_use]
    pub fn parse(s: &str) -> Self {
        let mut q = Query::default();
        let mut current: Vec<Term> = Vec::new();
        for (t, was_quoted) in tokens_quoted(s) {
            if !was_quoted && (t == "OR" || t == "||") {
                if !current.is_empty() {
                    q.clauses.push(std::mem::take(&mut current));
                }
                continue;
            }
            let (neg, body) = match t.strip_prefix('-') {
                Some(rest) if rest.contains(':') => (true, rest),
                _ => (false, t.as_str()),
            };
            match body.split_once(':') {
                Some((k, v)) if !k.is_empty() && !v.is_empty() => {
                    let key = k.to_ascii_lowercase();
                    if key == "sort" && !neg {
                        let (field, asc) = match v.rsplit_once('-') {
                            Some((f, "asc")) => (f, true),
                            Some((f, "desc")) => (f, false),
                            _ => (v, false),
                        };
                        q.sort = Some((field.to_ascii_lowercase(), asc));
                    } else if let Some((op, rhs)) = parse_cmp(v) {
                        current.push(match rhs {
                            CmpRhs::Num(rhs) => Term::Cmp { key, op, rhs, neg },
                            CmpRhs::Text(rhs) => Term::CmpText { key, op, rhs, neg },
                        });
                    } else {
                        current.push(Term::Qual {
                            key,
                            value: v.to_lowercase(),
                            neg,
                        });
                    }
                }
                _ => current.push(Term::Text(t.to_lowercase())),
            }
        }
        if !current.is_empty() {
            q.clauses.push(current);
        }
        q
    }

    /// All terms across clauses, in order.
    pub fn terms(&self) -> impl Iterator<Item = &Term> {
        self.clauses.iter().flat_map(|c| c.iter())
    }

    pub fn matches(&self, row: &impl Row) -> bool {
        if self.clauses.is_empty() {
            return true;
        }
        let text = row.text().to_lowercase();
        self.clauses.iter().any(|clause| {
            clause.iter().all(|t| match t {
                Term::Text(w) => text.contains(w.as_str()),
                Term::Qual { key, value, neg } => {
                    let vals = row.values(key);
                    // GitHub's `no:label` style: no:<key> holds when the row has no value.
                    let hit = if key == "no" {
                        row.values(value).iter().all(String::is_empty)
                    } else {
                        vals.iter().any(|v| v.to_lowercase() == *value)
                    };
                    hit != *neg
                }
                Term::Cmp { key, op, rhs, neg } => {
                    let hit = row
                        .values(key)
                        .iter()
                        .filter_map(|v| parse_num(v))
                        .any(|lhs| op.holds(lhs.partial_cmp(rhs)));
                    hit != *neg
                }
                Term::CmpText { key, op, rhs, neg } => {
                    let hit = row
                        .values(key)
                        .iter()
                        .any(|v| op.holds(Some(v.trim().to_lowercase().as_str().cmp(rhs))));
                    hit != *neg
                }
            })
        })
    }

    /// `rows` filtered and sorted by the query; each kept with its original index.
    pub fn apply<'a, T: Row>(&self, rows: &'a [T]) -> Vec<(usize, &'a T)> {
        let mut out: Vec<(usize, &T)> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| self.matches(*r))
            .collect();
        if self.sort.is_some() {
            out.sort_by(|a, b| self.sort_cmp(a.1, b.1).unwrap_or(std::cmp::Ordering::Equal));
        }
        out
    }

    /// Orders two rows by the query's `sort:` (`None` when the query has none). Numbers
    /// sort numerically, the rest as lowercase text.
    pub fn sort_cmp(&self, a: &impl Row, b: &impl Row) -> Option<std::cmp::Ordering> {
        let (key, asc) = self.sort.as_ref()?;
        let o = compare_values(&a.values(key).join(","), &b.values(key).join(","));
        Some(if *asc { o } else { o.reverse() })
    }
}

/// Quotes `value` when it holds spaces.
fn qual(key: &str, value: &str) -> String {
    if value.contains(char::is_whitespace) {
        format!("{key}:\"{value}\"")
    } else {
        format!("{key}:{value}")
    }
}

/// Whether the query text has `key:value` (not negated).
#[must_use]
pub fn has(text: &str, key: &str, value: &str) -> bool {
    Query::parse(text).terms().any(|t| {
        matches!(t, Term::Qual { key: k, value: v, neg: false } if k == key && *v == value.to_lowercase())
    })
}

/// Adds `key:value` to the query text, or removes it when there.
#[must_use]
pub fn toggle(text: &str, key: &str, value: &str) -> String {
    let want = value.to_lowercase();
    let mut kept = Vec::new();
    let mut found = false;
    for t in tokens(text) {
        let body = t.as_str();
        let is_it = body
            .split_once(':')
            .is_some_and(|(k, v)| k.eq_ignore_ascii_case(key) && v.to_lowercase() == want);
        if is_it {
            found = true;
        } else {
            kept.push(if t.contains(char::is_whitespace) {
                match t.split_once(':') {
                    Some((k, v)) => qual(k, v),
                    None => format!("\"{t}\""),
                }
            } else {
                t
            });
        }
    }
    if !found {
        kept.push(qual(key, value));
    }
    kept.join(" ")
}

/// Sets the query's single `key:` qualifier to `value` (`None` removes it), e.g. `sort:`.
#[must_use]
pub fn set(text: &str, key: &str, value: Option<&str>) -> String {
    let mut kept: Vec<String> = tokens(text)
        .into_iter()
        .filter(|t| {
            !t.split_once(':')
                .is_some_and(|(k, _)| k.eq_ignore_ascii_case(key))
        })
        .map(|t| match t.split_once(':') {
            Some((k, v)) if v.contains(char::is_whitespace) => qual(k, v),
            _ => t,
        })
        .collect();
    if let Some(v) = value {
        kept.push(qual(key, v));
    }
    kept.join(" ")
}

/// Lowercased `true` key names for `is:` qualifiers.
#[must_use]
pub fn is(flags: &[(&str, bool)]) -> Vec<String> {
    flags
        .iter()
        .filter(|(_, on)| *on)
        .map(|(k, _)| (*k).to_string())
        .collect()
}

#[must_use]
pub fn one(v: &str) -> Vec<String> {
    vec![v.to_string()]
}

#[must_use]
pub fn opt(v: Option<&str>) -> Vec<String> {
    v.map(|s| vec![s.to_string()]).unwrap_or_default()
}

fn short_repo(repo: &str) -> &str {
    repo.rsplit('/').next().unwrap_or(repo)
}

impl Row for PullRequestDto {
    fn values(&self, key: &str) -> Vec<String> {
        match key {
            "repo" => vec![short_repo(&self.repo).to_string(), self.repo.clone()],
            "status" => opt(self.board_status.as_ref().map(|b| b.name.as_str())),
            "ci" => opt(self.ci_status.as_ref().and_then(|c| c.state.as_deref())),
            "review" => opt(self.review_status.as_ref().map(|r| r.status.as_str())),
            "mergeable" => one(&self.mergeable),
            "threads" => self
                .unresolved_threads
                .map(|n| vec![n.to_string()])
                .unwrap_or_default(),
            "label" => self.labels.clone(),
            "milestone" => opt(self.milestone.as_deref()),
            "is" => is(&[
                ("draft", self.draft),
                ("ready", !self.draft),
                ("open", true),
                (
                    "conflicting",
                    self.mergeable.eq_ignore_ascii_case("conflicting"),
                ),
            ]),
            "has" => is(&[
                (
                    "conflicts",
                    self.mergeable.eq_ignore_ascii_case("conflicting"),
                ),
                ("threads", self.unresolved_threads.is_some_and(|n| n > 0)),
                ("milestone", self.milestone.is_some()),
                ("labels", !self.labels.is_empty()),
            ]),
            "updated" => one(&self.updated_at),
            "number" => one(&self.number.to_string()),
            "title" => one(&self.title),
            "head" | "branch" => one(&self.head_ref),
            "base" => one(&self.base_ref),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!(
            "{} {} #{} {}",
            self.title, self.repo, self.number, self.head_ref
        )
    }
}

impl Row for WorktreeRowDto {
    fn values(&self, key: &str) -> Vec<String> {
        let agents = self.agents.as_ref().map_or(0, Vec::len);
        match key {
            "project" => one(&self.project),
            "kind" => one(&self.kind),
            "is" | "state" => is(&[
                ("missing", self.missing),
                ("dirty", self.dirty == Some(true)),
                ("clean", self.dirty == Some(false)),
                ("detached", self.detached),
                ("active", agents > 0),
                ("idle", agents == 0),
                ("unpushed", self.unpushed.is_some_and(|n| n > 0)),
                ("stale", self.suggestion.is_some()),
            ]),
            "suggestion" => opt(self.suggestion.as_deref()),
            "task" => opt(self.task.as_deref()),
            "task_status" => opt(self.task_status.as_deref()),
            "pr_state" => opt(self.pr_state.as_deref()),
            "branch" => opt(self.branch.as_deref()),
            "agents" => one(&agents.to_string()),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!(
            "{} {} {}",
            self.branch.as_deref().unwrap_or(""),
            self.path,
            self.project
        )
    }
}

impl Row for TaskDto {
    fn values(&self, key: &str) -> Vec<String> {
        match key {
            "status" | "is" => one(&self.status),
            "priority" => one(&self.priority),
            "project" => one(&self.project),
            "kind" => one(&self.kind),
            "owner" => opt(self.owner.as_deref()),
            "updated" => one(&self.updated_at),
            "created" => one(&self.created_at),
            "name" => one(&self.name),
            "pr" => self
                .pr_number
                .map(|n| vec![n.to_string()])
                .unwrap_or_default(),
            "has" => is(&[
                ("pr", self.pr_number.is_some()),
                ("issue", self.issue.is_some()),
            ]),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!("{} {} {}", self.name, self.branch, self.project)
    }
}

impl Row for BuildDto {
    fn values(&self, key: &str) -> Vec<String> {
        match key {
            "state" | "is" => one(&self.state),
            "project" => opt(self.project.as_deref()),
            "where" => one(&self.ran_on),
            "by" => one(&self.requested_by),
            "task" => opt(self.task.as_deref()),
            "queued" => one(&self.queued_at),
            "exit" => self
                .exit_code
                .map(|c| vec![c.to_string()])
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!("{} {} {}", self.command, self.short_id, self.cwd)
    }
}

impl Row for ReviewRequestDto {
    fn values(&self, key: &str) -> Vec<String> {
        match key {
            "repo" => vec![short_repo(&self.repo).to_string(), self.repo.clone()],
            "author" => one(&self.author),
            "ci" => opt(self.ci_status.as_ref().and_then(|c| c.state.as_deref())),
            "agent" => opt(self.review.as_ref().map(|r| r.state.as_str())),
            "label" => self.labels.clone(),
            "milestone" => opt(self.milestone.as_deref()),
            "is" => is(&[
                ("draft", self.is_draft),
                ("ready", !self.is_draft),
                ("reviewed", self.review.is_some()),
            ]),
            "updated" => one(&self.updated_at),
            "number" => one(&self.number.to_string()),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!(
            "{} {} #{} {}",
            self.title, self.repo, self.number, self.author
        )
    }
}

impl Row for ReviewDto {
    fn values(&self, key: &str) -> Vec<String> {
        match key {
            "state" | "is" => one(&self.state),
            "repo" => vec![short_repo(&self.repo).to_string(), self.repo.clone()],
            "author" => one(&self.author),
            "verdict" => opt(self.draft.as_ref().map(|d| d.verdict.as_str())),
            "effort" => one(&self.effort),
            "model" => opt(self.model.as_deref()),
            "queued" => one(&self.queued_at),
            "cost" => self
                .cost_usd
                .map(|c| vec![format!("{c:.4}")])
                .unwrap_or_default(),
            "number" => one(&self.number.to_string()),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!(
            "{} {} #{} {}",
            self.title, self.repo, self.number, self.short_id
        )
    }
}

impl Row for ProjectDto {
    fn values(&self, key: &str) -> Vec<String> {
        match key {
            "name" | "project" => one(&self.name),
            "repo" => vec![short_repo(&self.repo).to_string(), self.repo.clone()],
            "branch" => one(&self.default_branch),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!("{} {} {}", self.name, self.repo, self.root)
    }
}

// ---- validation ----

const PR_KEYS: &[&str] = &[
    "repo",
    "status",
    "ci",
    "review",
    "mergeable",
    "threads",
    "label",
    "milestone",
    "is",
    "has",
    "updated",
    "number",
    "title",
    "head",
    "branch",
    "base",
];
const WORKTREE_KEYS: &[&str] = &[
    "project",
    "kind",
    "is",
    "state",
    "suggestion",
    "task",
    "task_status",
    "pr_state",
    "branch",
    "agents",
];
const TASK_KEYS: &[&str] = &[
    "status", "is", "priority", "project", "kind", "owner", "updated", "created", "name", "pr",
    "has",
];
const BUILD_KEYS: &[&str] = &[
    "state", "is", "project", "where", "by", "task", "queued", "exit",
];
/// Reviews lists review requests and agent reviews: the union of both row types.
const REVIEW_KEYS: &[&str] = &[
    "repo",
    "author",
    "ci",
    "agent",
    "label",
    "milestone",
    "is",
    "updated",
    "number",
    "state",
    "verdict",
    "effort",
    "model",
    "queued",
    "cost",
];

/// Qualifier keys the parser itself understands in any query.
const GENERIC_KEYS: &[&str] = &["sort", "no"];

/// The qualifier keys rows of `base` answer to (`None`: the view's rows are not filtered by
/// queries, so keys are not checked).
fn known_keys(base: crate::flow::TabBaseView) -> Option<&'static [&'static str]> {
    use crate::flow::TabBaseView as B;
    match base {
        B::Prs => Some(PR_KEYS),
        B::Worktrees => Some(WORKTREE_KEYS),
        B::Tasks => Some(TASK_KEYS),
        B::Builds => Some(BUILD_KEYS),
        B::Reviews => Some(REVIEW_KEYS),
        B::Dashboard | B::Milestones | B::Settings | B::Graph => None,
    }
}

const CI_STATES: &[&str] = &["success", "failure", "pending", "neutral"];
const PR_STATES: &[&str] = &["open", "closed", "merged"];
/// `vett-core`'s `BuildState::as_str` values.
const BUILD_STATES: &[&str] = &["queued", "running", "succeeded", "failed", "cancelled"];
const REVIEW_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const REVIEW_IS: &[&str] = &[
    "draft",
    "ready",
    "reviewed",
    // `ReviewDto` maps `is:` to its state.
    "queued",
    "running",
    "drafted",
    "posted",
    "failed",
    "cancelled",
];

/// The closed value set of `key` on `base`'s rows, mirroring the `Row` impls above and the
/// DTO docs. `None` for free-form keys (labels, repo, title, board status, dates, numbers).
/// Matching is exact, so a typo in one of these values silently matches nothing: keep in
/// step when a DTO gains a value.
fn closed_values(base: crate::flow::TabBaseView, key: &str) -> Option<&'static [&'static str]> {
    use crate::dto::{PRIORITIES, REVIEW_STATES, TASK_STATUSES};
    use crate::flow::TabBaseView as B;
    Some(match (base, key) {
        (B::Prs, "is") => &["draft", "ready", "open", "conflicting"],
        (B::Prs, "has") => &["conflicts", "threads", "milestone", "labels"],
        (B::Prs, "review") => &["approved", "changes_requested", "pending", "none"],
        (B::Prs, "mergeable") => &["mergeable", "conflicting", "unknown"],
        (B::Prs | B::Reviews, "ci") => CI_STATES,
        (B::Worktrees, "is" | "state") => &[
            "missing", "dirty", "clean", "detached", "active", "idle", "unpushed", "stale",
        ],
        (B::Worktrees, "kind") => &["main", "task", "review", "other"],
        (B::Worktrees, "suggestion") => &["removable", "probably_done"],
        (B::Worktrees, "pr_state") => PR_STATES,
        (B::Worktrees, "task_status") | (B::Tasks, "status" | "is") => &TASK_STATUSES,
        (B::Tasks, "priority") => &PRIORITIES,
        (B::Tasks, "has") => &["pr", "issue"],
        (B::Builds, "state" | "is") => BUILD_STATES,
        (B::Reviews, "is") => REVIEW_IS,
        (B::Reviews, "state" | "agent") => REVIEW_STATES,
        (B::Reviews, "verdict") => &["approve", "request_changes"],
        (B::Reviews, "effort") => REVIEW_EFFORTS,
        _ => return None,
    })
}

/// A redacted skeleton of a query: known qualifier keys, operators (`AND`/`OR`/`NOT`, `-`,
/// parentheses) and closed values (`is:conflicting`, `review:changes_requested`, sort fields)
/// stay verbatim; free text and open values become `<text>`.
///
/// `author:alice fix login` becomes `author:<text> <text>`. Without a `base` view no key is
/// known, so only operators survive.
#[must_use]
pub fn query_shape(text: &str, base: Option<crate::flow::TabBaseView>) -> String {
    let keys = base.and_then(known_keys);
    let mut out: Vec<String> = Vec::new();
    for (token, was_quoted) in tokens_quoted(text) {
        let shaped = token_shape(&token, was_quoted, base, keys);
        // Adjacent free words are one run of text.
        if shaped == "<text>" && out.last().is_some_and(|l| l == "<text>") {
            continue;
        }
        out.push(shaped);
    }
    out.join(" ")
}

fn token_shape(
    token: &str,
    was_quoted: bool,
    base: Option<crate::flow::TabBaseView>,
    keys: Option<&[&str]>,
) -> String {
    let open = token.len() - token.trim_start_matches('(').len();
    let core_end = token.trim_end_matches(')');
    let close = token.len() - core_end.len();
    if open + close >= token.len() {
        return token.to_string();
    }
    let core = &token[open..token.len() - close];
    let (lead, trail) = ("(".repeat(open), ")".repeat(close));
    let shaped = if !was_quoted && matches!(core, "AND" | "OR" | "NOT" | "||" | "&&" | "-" | "!") {
        core.to_string()
    } else {
        qualifier_shape(core, base, keys)
    };
    format!("{lead}{shaped}{trail}")
}

fn qualifier_shape(
    core: &str,
    base: Option<crate::flow::TabBaseView>,
    keys: Option<&[&str]>,
) -> String {
    let (neg, body) = match core.strip_prefix('-') {
        Some(rest) if rest.contains(':') => ("-", rest),
        _ => ("", core),
    };
    let Some((key, value)) = body.split_once(':') else {
        return "<text>".to_string();
    };
    let key = key.to_ascii_lowercase();
    let known =
        keys.is_some_and(|k| k.contains(&key.as_str()) || GENERIC_KEYS.contains(&key.as_str()));
    if !known || value.is_empty() {
        return "<text>".to_string();
    }
    let v = value.to_ascii_lowercase();
    let keep = if key == "sort" {
        let field = match v.rsplit_once('-') {
            Some((f, "asc" | "desc")) => f,
            _ => v.as_str(),
        };
        keys.is_some_and(|k| k.contains(&field))
    } else if key == "no" {
        keys.is_some_and(|k| k.contains(&v.as_str()))
    } else if parse_cmp_prefix(&v) {
        parse_cmp(&v).is_some_and(|(_, rhs)| matches!(rhs, CmpRhs::Num(_)))
    } else {
        base.and_then(|b| closed_values(b, &key))
            .is_some_and(|allowed| allowed.contains(&v.as_str()))
    };
    if keep {
        format!("{neg}{key}:{v}")
    } else {
        format!("{neg}{key}:<text>")
    }
}

fn unknown_value(key: &str, value: &str, allowed: &[&str]) -> String {
    let best = allowed.iter().map(|v| (distance(value, v), *v)).min();
    let hint = match best {
        Some((d, v)) if d <= 3 => format!(" (did you mean `{key}:{v}`?)"),
        _ => String::new(),
    };
    format!(
        "unknown value `{value}` for `{key}:`{hint}; expected one of: {}",
        allowed.join(", ")
    )
}

/// Levenshtein distance (small inputs only).
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn unknown_key(key: &str, keys: &[&str], base: crate::flow::TabBaseView) -> String {
    let best = keys
        .iter()
        .chain(GENERIC_KEYS)
        .map(|k| (distance(key, k), *k))
        .min();
    let hint = match best {
        Some((d, k)) if d <= 2 => format!(" (did you mean `{k}`?)"),
        _ => String::new(),
    };
    format!(
        "unknown qualifier `{key}` for {}{hint}; known: {}",
        base.as_str(),
        keys.join(", ")
    )
}

/// Checks a tab/rule query for mistakes [`Query::parse`] silently tolerates: unbalanced
/// quotes, `key:` without a value, comparisons without a right-hand side, and qualifier keys
/// the `base` view's rows do not have. The message names the offending token.
///
/// # Errors
/// The first problem found.
pub fn validate_query(text: &str, base: crate::flow::TabBaseView) -> Result<(), String> {
    if text.chars().filter(|c| *c == '"').count() % 2 == 1 {
        return Err("unbalanced quote `\"`".to_string());
    }
    let keys = known_keys(base);
    for (token, was_quoted) in tokens_quoted(text) {
        if !was_quoted && (token == "OR" || token == "||") {
            continue;
        }
        let body = match token.strip_prefix('-') {
            Some(rest) if rest.contains(':') => rest,
            _ => token.as_str(),
        };
        let Some((key, value)) = body.split_once(':') else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        let key = key.to_ascii_lowercase();
        if value.trim().is_empty() {
            return Err(format!("empty value after `{key}:`"));
        }
        if parse_cmp_prefix(value) && parse_cmp(value).is_none() {
            return Err(format!(
                "comparison `{key}:{value}` has no value to compare"
            ));
        }
        let Some(keys) = keys else {
            continue;
        };
        if !keys.contains(&key.as_str()) && !GENERIC_KEYS.contains(&key.as_str()) {
            return Err(unknown_key(&key, keys, base));
        }
        if key == "sort" {
            let field = match value.rsplit_once('-') {
                Some((f, "asc" | "desc")) => f,
                _ => value,
            };
            if !keys.contains(&field.to_ascii_lowercase().as_str()) {
                return Err(unknown_key(&field.to_ascii_lowercase(), keys, base));
            }
        } else if key == "no" && !keys.contains(&value.to_ascii_lowercase().as_str()) {
            return Err(unknown_key(&value.to_ascii_lowercase(), keys, base));
        } else if let Some(allowed) = closed_values(base, &key)
            && !parse_cmp_prefix(value)
        {
            let v = value.to_ascii_lowercase();
            if !allowed.contains(&v.as_str()) {
                return Err(unknown_value(&key, &v, allowed));
            }
        }
    }
    Ok(())
}

fn parse_cmp_prefix(v: &str) -> bool {
    v.starts_with(['>', '<'])
}

#[cfg(test)]
mod tests {
    use super::*;

    struct R {
        state: &'static str,
        labels: Vec<&'static str>,
        title: &'static str,
        n: u32,
    }

    impl Row for R {
        fn values(&self, key: &str) -> Vec<String> {
            match key {
                "state" | "is" => vec![self.state.into()],
                "label" => self.labels.iter().map(|l| (*l).to_string()).collect(),
                "number" => vec![self.n.to_string()],
                _ => Vec::new(),
            }
        }
        fn text(&self) -> String {
            self.title.into()
        }
    }

    fn rows() -> Vec<R> {
        vec![
            R {
                state: "open",
                labels: vec!["bug", "good first"],
                title: "Fix login",
                n: 3,
            },
            R {
                state: "closed",
                labels: vec![],
                title: "Add logout",
                n: 10,
            },
            R {
                state: "open",
                labels: vec!["wip"],
                title: "Refactor",
                n: 7,
            },
        ]
    }

    fn ids(q: &str) -> Vec<usize> {
        Query::parse(q)
            .apply(&rows())
            .iter()
            .map(|(i, _)| *i)
            .collect()
    }

    #[test]
    fn qualifiers_negation_quotes_and_text() {
        assert_eq!(ids("is:open"), [0, 2]);
        assert_eq!(ids("-label:wip is:open"), [0]);
        assert_eq!(ids("label:\"good first\""), [0]);
        assert_eq!(ids("log"), [0, 1]);
        assert_eq!(ids("no:label"), [1]);
        assert_eq!(ids(""), [0, 1, 2]);
    }

    #[test]
    fn or_clauses_and_numeric_comparisons() {
        assert_eq!(ids("label:bug OR is:closed"), [0, 1]);
        assert_eq!(ids("is:open number:>5"), [2]);
        assert_eq!(ids("number:<=3 OR number:>=10"), [0, 1]);
    }

    #[test]
    fn sort_is_descending_by_default_and_numeric() {
        assert_eq!(ids("sort:number"), [1, 2, 0]);
        assert_eq!(ids("sort:number-asc"), [0, 2, 1]);
    }

    #[test]
    fn toggle_and_set_edit_the_text() {
        assert_eq!(toggle("is:open", "label", "bug"), "is:open label:bug");
        assert_eq!(toggle("is:open label:bug", "label", "bug"), "is:open");
        assert_eq!(toggle("", "label", "good first"), "label:\"good first\"");
        assert!(has("label:\"good first\" x", "label", "good first"));
        assert_eq!(
            set("is:open sort:updated", "sort", Some("created-asc")),
            "is:open sort:created-asc"
        );
        assert_eq!(set("is:open sort:updated", "sort", None), "is:open");
    }

    #[test]
    fn decimals_negatives_and_text_compare_and_sort_correctly() {
        use std::cmp::Ordering::{Equal, Greater, Less};
        assert_eq!(compare_values("-2", "1"), Less);
        assert_eq!(compare_values("0.5", "0.25"), Greater);
        assert_eq!(compare_values("$3.50", "#3.5"), Equal);
        assert_eq!(compare_values("-0", "0"), Equal);
        assert_eq!(compare_values("9", "abc"), Less);
        assert_eq!(compare_values("inf", "nan"), Less);
        assert_eq!(compare_values("nan", "5"), Greater);
    }

    struct C(&'static str);
    impl Row for C {
        fn values(&self, key: &str) -> Vec<String> {
            match key {
                "cost" | "updated" => vec![self.0.into()],
                _ => Vec::new(),
            }
        }
        fn text(&self) -> String {
            "OR thing".into()
        }
    }

    fn count(q: &str, rows: &[C]) -> usize {
        Query::parse(q).apply(rows).len()
    }

    #[test]
    fn float_comparisons_and_sort_on_decimals() {
        let rows = [C("0.1234"), C("0.75"), C("-1.5")];
        assert_eq!(count("cost:>0.5", &rows), 1);
        assert_eq!(count("cost:<0", &rows), 1);
        assert_eq!(count("cost:>=-1.5", &rows), 3);
        let order: Vec<usize> = Query::parse("sort:cost-asc")
            .apply(&rows)
            .iter()
            .map(|(i, _)| *i)
            .collect();
        assert_eq!(order, [2, 0, 1]);
    }

    #[test]
    fn non_numeric_rhs_compares_as_text() {
        let rows = [C("2025-12-31T10:00:00Z"), C("2026-03-04T00:00:00Z")];
        assert_eq!(count("updated:>2026-01-01", &rows), 1);
        assert_eq!(count("updated:<=2026-01-01", &rows), 1);
        assert!(matches!(
            Query::parse("updated:>2026-01-01").clauses[0][0],
            Term::CmpText { .. }
        ));
    }

    #[test]
    fn quoted_or_is_text_and_or_only_query_matches_all() {
        let q = Query::parse("\"OR\" thing");
        assert_eq!(q.clauses.len(), 1);
        assert_eq!(q.clauses[0][0], Term::Text("or".into()));
        // Documented: a query of only `OR` tokens has no terms, so it matches every row.
        let q = Query::parse("OR OR ||");
        assert_eq!(q.terms().count(), 0);
        assert_eq!(count("OR OR", &[C("1"), C("2")]), 2);
    }

    #[test]
    fn validate_query_accepts_known_keys_and_presets() {
        use crate::flow::TabBaseView as B;
        for (q, b) in [
            ("is:conflicting OR review:changes_requested", B::Prs),
            ("review:approved threads:>0 sort:updated-desc", B::Prs),
            ("title:\"PR #2\" -label:wip no:milestone", B::Prs),
            ("is:clean -kind:main agents:>=1", B::Worktrees),
            ("", B::Prs),
            ("anything:goes", B::Dashboard),
        ] {
            assert_eq!(validate_query(q, b), Ok(()), "{q}");
        }
    }

    #[test]
    fn validate_query_reports_unknown_values_of_closed_keys() {
        use crate::flow::TabBaseView as B;
        // The user's typo: the OR branch silently matched nothing before.
        let e = validate_query("is:conflicting OR review:changes_requeste", B::Prs).unwrap_err();
        assert!(
            e.contains("unknown value `changes_requeste` for `review:`"),
            "{e}"
        );
        assert!(
            e.contains("did you mean `review:changes_requested`?"),
            "{e}"
        );
        assert!(validate_query("is:conflictng", B::Prs).is_err());
        assert!(validate_query("-ci:sucess", B::Prs).is_err());
        assert!(validate_query("is:dirtyy", B::Worktrees).is_err());
        assert!(validate_query("status:in-progress", B::Tasks).is_err());
        assert!(validate_query("state:passed", B::Builds).is_err());
        assert!(validate_query("verdict:approved", B::Reviews).is_err());
        // Closed values are case-insensitive, like matching; free-form keys stay free.
        for (q, b) in [
            (
                "review:Changes_Requested -ci:failure mergeable:conflicting",
                B::Prs,
            ),
            ("label:anything status:\"In Review\" repo:x", B::Prs),
            (
                "is:stale kind:task pr_state:merged task_status:in_progress",
                B::Worktrees,
            ),
            ("status:in_progress priority:urgent has:pr", B::Tasks),
            ("state:succeeded", B::Builds),
            (
                "is:reviewed state:drafted verdict:request_changes effort:xhigh",
                B::Reviews,
            ),
        ] {
            assert_eq!(validate_query(q, b), Ok(()), "{q}");
        }
    }

    #[test]
    fn validate_query_reports_unknown_key_with_suggestion() {
        use crate::flow::TabBaseView as B;
        let e = validate_query("is:open staus:open", B::Prs).unwrap_err();
        assert!(e.contains("unknown qualifier `staus`"), "{e}");
        assert!(e.contains("did you mean `status`?"), "{e}");
        let e = validate_query("zzzzzz:1", B::Tasks).unwrap_err();
        assert!(!e.contains("did you mean"), "{e}");
        assert!(validate_query("sort:bogus", B::Prs).is_err());
        assert!(validate_query("no:bogus", B::Prs).is_err());
    }

    #[test]
    fn validate_query_reports_syntax_problems() {
        use crate::flow::TabBaseView as B;
        assert!(
            validate_query("title:\"open", B::Prs)
                .unwrap_err()
                .contains("unbalanced quote")
        );
        assert!(
            validate_query("is:", B::Prs)
                .unwrap_err()
                .contains("empty value after `is:`")
        );
        assert!(
            validate_query("threads:>", B::Prs)
                .unwrap_err()
                .contains("no value to compare")
        );
        assert!(validate_query("threads:>=", B::Prs).is_err());
    }

    #[test]
    fn tab_spec_validation_names_the_rule() {
        use crate::flow::TabSpec;
        let spec: TabSpec = serde_json::from_str(
            r#"{"id":"t","title":"T","base_view":"prs","rules":[{"name":"conflicts","query":"staus:x","action":"inspect"}]}"#,
        )
        .unwrap();
        let e = spec.validate().unwrap_err();
        assert!(
            e.contains("rule `conflicts`") && e.contains("`status`"),
            "{e}"
        );
    }

    #[test]
    fn shape_keeps_closed_values_and_redacts_free_text() {
        use crate::flow::TabBaseView::Prs;
        let q = "is:conflicting OR review:changes_requested AND sort:updated";
        assert_eq!(query_shape(q, Some(Prs)), q);
        assert_eq!(
            query_shape("label:alice fix login", Some(Prs)),
            "label:<text> <text>"
        );
        assert_eq!(
            query_shape(
                "-is:draft (label:secret OR NOT has:threads) threads:>2",
                Some(Prs)
            ),
            "-is:draft (label:<text> OR NOT has:threads) threads:>2"
        );
        assert_eq!(
            query_shape("is:nonsense \"quoted OR\"", Some(Prs)),
            "is:<text> <text>"
        );
        assert_eq!(query_shape("is:draft", None), "<text>");
        assert_eq!(query_shape("", Some(Prs)), "");
    }
}
