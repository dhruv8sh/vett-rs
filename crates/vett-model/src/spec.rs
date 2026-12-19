//! A tab model as a package declares it, and its validation.
//!
//! ```luau
//! tabs = {
//!     prs = {
//!         title = "Pull requests", icon = "pr", shortcut = "p", position = 20,
//!         key = "number",                          -- the cell that identifies a row
//!         fields = {                               -- typed, queryable cells
//!             { key = "number", kind = "number" },
//!             { key = "title", kind = "text", text = true },
//!             { key = "state", kind = "enum", values = { "open", "closed" }, is = true },
//!         },
//!         columns = { { key = "number", title = "#", width = 6 }, { key = "title" } },
//!         query = "is:open",                       -- always applied, in the daemon
//!         rules = { { name = "stale", label = "Stale", tone = "warning", when = "updated:<14d" } },
//!         source = function(ctx) return vett.pr.list({}).items end,
//!         map = function(rows) return rows end,    -- optional, once per refresh
//!         actions = { merge = { label = "Merge", key = "m", rows = "one", run = function(ctx) ... end } },
//!         refresh_on = { "pr.*" }, refresh_every = "5m",
//!     },
//! }
//! ```

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use serde::Deserialize;
use vett_protocol::{Column, Field, FieldKind, Schema, Surface, TabId, TabInfo, Tone, ValueKind};
use vett_query::Plan;

/// The shortest `refresh_every`: polling faster only burns API budgets.
pub const MIN_REFRESH: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabSpec {
    pub title: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub shortcut: Option<String>,
    #[serde(default)]
    pub position: i32,
    /// The tab this is a sub-tab of (see `TabInfo::parent`).
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default = "default_surfaces")]
    pub surfaces: Vec<String>,
    #[serde(default = "default_key")]
    pub key: String,
    #[serde(default)]
    pub fields: Vec<Field>,
    #[serde(default)]
    pub columns: Vec<ColumnSpec>,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub rules: Vec<RuleSpec>,
    #[serde(default)]
    pub actions: BTreeMap<String, ActionSpec>,
    #[serde(default)]
    pub refresh_on: Vec<String>,
    #[serde(default)]
    pub refresh_every: Option<String>,
}

fn default_surfaces() -> Vec<String> {
    vec!["tui".into(), "gui".into()]
}

fn default_key() -> String {
    "id".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnSpec {
    pub key: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub width: Option<u16>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSpec {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub tone: Tone,
    /// A query over the row; the first matching rule tags it.
    pub when: String,
    #[serde(default)]
    pub prompt: Option<String>,
}

/// How many selected rows an action takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arity {
    None,
    #[default]
    One,
    Many,
    /// Zero or more.
    Any,
}

/// When a person must confirm an action before it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmPolicy {
    /// When its dry run would make a destructive call.
    #[default]
    Auto,
    /// Always, showing the dry run.
    Always,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionSpec {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub rows: Arity,
    #[serde(default)]
    pub confirm: ConfirmPolicy,
}

/// A rule ready to run.
#[derive(Debug, Clone)]
pub struct Rule {
    pub name: String,
    pub label: String,
    pub tone: Tone,
    pub prompt: Option<String>,
    pub plan: Plan,
}

/// A validated tab model.
#[derive(Debug, Clone)]
pub struct Tab {
    pub id: TabId,
    pub package: String,
    pub spec: TabSpec,
    pub schema: Schema,
    pub columns: Vec<Column>,
    pub base: Plan,
    pub rules: Vec<Rule>,
    pub refresh_every: Option<Duration>,
}

fn value_kind(k: &FieldKind) -> ValueKind {
    match k {
        FieldKind::Number => ValueKind::Float,
        FieldKind::Bool => ValueKind::Bool,
        FieldKind::Time => ValueKind::Timestamp,
        FieldKind::Duration => ValueKind::Duration,
        FieldKind::Tags { .. } => ValueKind::List,
        _ => ValueKind::String,
    }
}

/// Parses `90s`, `5m`, `1h`.
pub fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    let at = s.find(|c: char| !c.is_ascii_digit())?;
    let n: u64 = s[..at].parse().ok()?;
    let secs = match &s[at..] {
        "s" => n,
        "m" => n.checked_mul(60)?,
        "h" => n.checked_mul(3600)?,
        _ => return None,
    };
    Some(Duration::from_secs(secs))
}

/// Whether event `kind` matches `pattern` (`pr.updated`, `pr.*`, `*`).
pub fn event_matches(pattern: &str, kind: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => kind.starts_with(prefix),
        None => pattern == kind,
    }
}

fn valid_pattern(p: &str) -> bool {
    let body = p
        .strip_suffix(".*")
        .or_else(|| (p == "*").then_some(""))
        .unwrap_or(p);
    body.is_empty() && p == "*"
        || !body.is_empty()
            && body.split('.').all(|seg| {
                !seg.is_empty()
                    && seg
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            })
}

fn columns(spec: &TabSpec, schema: &Schema, errs: &mut Vec<String>) -> Vec<Column> {
    let mut columns = Vec::with_capacity(spec.columns.len());
    let mut seen = HashSet::new();
    for c in &spec.columns {
        if !seen.insert(c.key.as_str()) {
            errs.push(format!("column `{}` appears twice", c.key));
        }
        match schema.fields.iter().find(|f| f.key == c.key) {
            Some(f) => columns.push(Column {
                key: c.key.clone(),
                title: c.title.clone().unwrap_or_else(|| c.key.clone()),
                kind: value_kind(&f.kind),
                sortable: f.sortable,
                width: c.width,
            }),
            None => errs.push(format!(
                "column `{}` is not a field{}",
                c.key,
                vett_engine::suggest::hint(vett_engine::suggest::suggest(
                    &c.key,
                    schema.fields.iter().map(|f| f.key.as_str())
                ))
            )),
        }
    }
    columns
}

fn check_actions_and_triggers(spec: &TabSpec, errs: &mut Vec<String>) {
    let mut keys = HashSet::new();
    for (name, a) in &spec.actions {
        if !vett_protocol::is_key(name) {
            errs.push(format!("action name `{name}` must be a single word"));
        }
        if let Some(k) = &a.key
            && !keys.insert(k.as_str())
        {
            errs.push(format!("key `{k}` is bound to two actions"));
        }
    }
    for p in &spec.refresh_on {
        if !valid_pattern(p) {
            errs.push(format!(
                "`refresh_on` pattern `{p}` must be `kind.name`, `kind.*` or `*`"
            ));
        }
    }
}

impl Tab {
    /// Validates `spec` for tab `id` of `package`. Every problem is reported, not just the
    /// first.
    pub fn compile(
        id: &str,
        package: &str,
        spec: TabSpec,
        now: jiff::Timestamp,
    ) -> Result<Tab, Vec<String>> {
        let mut errs = Vec::new();
        if spec.title.trim().is_empty() {
            errs.push("`title` is empty".to_owned());
        }
        let schema = Schema::new(spec.fields.clone());
        if let Err(e) = schema.check() {
            errs.push(e);
        }
        if spec.surfaces.is_empty() {
            errs.push("`surfaces` is empty: the tab would show nowhere".to_owned());
        }
        let columns = columns(&spec, &schema, &mut errs);
        let base = vett_query::compile(&schema, &spec.query, now);
        errs.extend(
            base.problems()
                .iter()
                .map(|p| format!("`query`: {}", p.message)),
        );
        let mut rules = Vec::with_capacity(spec.rules.len());
        let mut names = HashSet::new();
        for r in &spec.rules {
            if !names.insert(r.name.as_str()) {
                errs.push(format!("rule `{}` appears twice", r.name));
            }
            let plan = vett_query::compile(&schema, &r.when, now);
            errs.extend(
                plan.problems()
                    .iter()
                    .map(|p| format!("rule `{}`: {}", r.name, p.message)),
            );
            rules.push(Rule {
                name: r.name.clone(),
                label: r.label.clone().unwrap_or_else(|| r.name.clone()),
                tone: r.tone,
                prompt: r.prompt.clone(),
                plan,
            });
        }
        check_actions_and_triggers(&spec, &mut errs);
        let refresh_every = match spec
            .refresh_every
            .as_deref()
            .map(|s| (s, parse_duration(s)))
        {
            None => None,
            Some((_, Some(d))) if d >= MIN_REFRESH => Some(d),
            Some((s, Some(_))) => {
                errs.push(format!(
                    "`refresh_every` `{s}` is under the {}s minimum",
                    MIN_REFRESH.as_secs()
                ));
                None
            }
            Some((s, None)) => {
                errs.push(format!(
                    "`refresh_every` `{s}` is not a duration like `90s`, `5m` or `1h`"
                ));
                None
            }
        };
        if !errs.is_empty() {
            return Err(errs);
        }
        Ok(Tab {
            id: TabId(id.to_owned()),
            package: package.to_owned(),
            spec,
            schema,
            columns,
            base,
            rules,
            refresh_every,
        })
    }

    /// The tab's catalogue entry.
    pub fn info(&self) -> TabInfo {
        TabInfo {
            id: self.id.clone(),
            title: self.spec.title.clone(),
            package: self.package.clone(),
            surfaces: self
                .spec
                .surfaces
                .iter()
                .map(|s| Surface::from(s.as_str()))
                .collect(),
            icon: self.spec.icon.clone(),
            shortcut: self.spec.shortcut.clone(),
            position: self.spec.position,
            parent: self.spec.parent.as_deref().map(TabId::from),
            schema: self.schema.clone(),
        }
    }

    /// Whether an event of `kind` should refresh this tab.
    pub fn refreshes_on(&self, kind: &str) -> bool {
        self.spec.refresh_on.iter().any(|p| event_matches(p, kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> jiff::Timestamp {
        "2026-03-01T00:00:00Z".parse().unwrap()
    }

    fn spec(v: serde_json::Value) -> TabSpec {
        serde_json::from_value(v).unwrap()
    }

    fn good() -> serde_json::Value {
        json!({
            "title": "PRs",
            "key": "number",
            "fields": [
                {"key": "number", "kind": "number"},
                {"key": "title", "kind": "text", "text": true},
                {"key": "state", "kind": "enum", "values": ["open", "closed"], "is": true}
            ],
            "columns": [{"key": "number", "title": "#", "width": 6}, {"key": "title"}],
            "query": "is:open",
            "rules": [{"name": "big", "when": "number:>100", "tone": "warning"}],
            "actions": {"merge": {"key": "m", "rows": "many"}},
            "refresh_on": ["pr.*", "task.created"],
            "refresh_every": "5m"
        })
    }

    #[test]
    fn compiles_a_good_spec() {
        let t = Tab::compile("prs", "core", spec(good()), now()).unwrap();
        assert_eq!(t.columns[0].title, "#");
        assert_eq!(t.columns[1].title, "title");
        assert_eq!(t.columns[0].kind, ValueKind::Float);
        assert_eq!(t.rules[0].label, "big");
        assert_eq!(t.refresh_every, Some(Duration::from_secs(300)));
        assert!(t.refreshes_on("pr.updated") && t.refreshes_on("task.created"));
        assert!(!t.refreshes_on("task.updated"));
        let info = t.info();
        assert_eq!(info.surfaces, [Surface::Tui, Surface::Gui]);
        assert_eq!(info.schema.fields.len(), 3);
    }

    #[test]
    fn reports_every_problem() {
        let mut v = good();
        v["title"] = json!(" ");
        v["columns"] = json!([{"key": "titel"}, {"key": "number"}, {"key": "number"}]);
        v["query"] = json!("is:opne");
        v["rules"] = json!([{"name": "a", "when": "x:1"}, {"name": "a", "when": ""}]);
        v["actions"] = json!({"a b": {"key": "m"}, "c": {"key": "m"}});
        v["refresh_on"] = json!(["PR.updated", "pr.", "*"]);
        v["refresh_every"] = json!("1s");
        let errs = Tab::compile("prs", "core", spec(v), now()).unwrap_err();
        let all = errs.join("\n");
        for want in [
            "`title` is empty",
            "column `titel` is not a field (did you mean `title`?)",
            "column `number` appears twice",
            "`query`: `is:opne` is not known (did you mean `open`?)",
            "rule `a`: unknown key `x`",
            "rule `a` appears twice",
            "action name `a b` must be a single word",
            "key `m` is bound to two actions",
            "`refresh_on` pattern `PR.updated`",
            "`refresh_on` pattern `pr.`",
            "`refresh_every` `1s` is under the 5s minimum",
        ] {
            assert!(all.contains(want), "missing {want:?} in:\n{all}");
        }
        assert!(!all.contains("pattern `*`"), "{all}");
    }

    #[test]
    fn unknown_spec_fields_are_rejected() {
        let mut v = good();
        v["colums"] = json!([]);
        let e = serde_json::from_value::<TabSpec>(v)
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown field `colums`"), "{e}");
    }

    #[test]
    fn durations_and_patterns() {
        assert_eq!(parse_duration("90s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("2h"), Some(Duration::from_secs(7200)));
        assert_eq!(parse_duration("2d"), None);
        assert_eq!(parse_duration("m"), None);
        assert!(event_matches("*", "anything.at_all"));
        assert!(event_matches("pr.*", "pr.updated"));
        assert!(!event_matches("pr.*", "prx.updated"));
        assert!(valid_pattern("pr.updated") && valid_pattern("pr.*") && valid_pattern("*"));
        assert!(!valid_pattern("pr..x") && !valid_pattern(".*") && !valid_pattern("pr*"));
    }
}
