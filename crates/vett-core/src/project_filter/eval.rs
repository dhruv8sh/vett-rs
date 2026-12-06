use super::parse::{Term, parse_term, tokenize};
use super::value::{iteration_ids, parse_date, parse_number, text_matches};
use super::{EvalCtx, Filter};
use crate::forge::ItemState;
use crate::project_view::{ContentKind, FieldKind, FieldValue, ProjectEntry};

const BUILTIN: &[&str] = &[
    "is",
    "status",
    "label",
    "assignee",
    "author",
    "milestone",
    "repo",
    "reason",
    "type",
    "parent-issue",
    "updated",
    "created",
    "closed",
    "title",
    "no",
    "has",
];

impl Filter {
    pub fn parse(input: &str) -> Filter {
        let mut terms = Vec::new();
        let mut skipped = Vec::new();
        for t in tokenize(input) {
            match parse_term(&t) {
                Ok(term) => terms.push(term),
                Err(raw) => skipped.push(raw),
            }
        }
        Filter { terms, skipped }
    }
    pub fn prepare(&mut self, ctx: &EvalCtx) {
        let known = |q: &str| BUILTIN.contains(&q) || ctx.fields.iter().any(|f| f.is_named(q));
        let (keep, drop): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.terms)
                .into_iter()
                .partition(|t| match t {
                    Term::Text { .. } => true,
                    Term::Qualified {
                        qualifier, values, ..
                    } => {
                        known(qualifier)
                            && (!matches!(qualifier.as_str(), "no" | "has")
                                || values.iter().all(|v| {
                                    known(&v.to_ascii_lowercase()) || is_plural_builtin(v)
                                }))
                            && values_readable(qualifier, values, ctx)
                    }
                });
        self.terms = keep;
        // Unknown-qualifier terms first, then the unparsable ones from `parse`.
        let mut dropped: Vec<String> = drop
            .into_iter()
            .map(|t| match t {
                Term::Qualified { raw, .. } => raw,
                Term::Text { text, .. } => text,
            })
            .collect();
        dropped.append(&mut self.skipped);
        self.skipped = dropped;
    }
    pub fn matches(&self, e: &ProjectEntry, ctx: &EvalCtx) -> bool {
        self.terms.iter().all(|t| match t {
            Term::Text { negated, text } => {
                text_matches(&format!("*{text}*"), &e.title) != *negated
            }
            Term::Qualified {
                negated,
                qualifier,
                values,
                ..
            } => values.iter().any(|v| qualified(qualifier, v, e, ctx)) != *negated,
        })
    }
}

/// Whether every value of `qualifier` can be interpreted against `ctx`. Terms that fail are
/// skipped and reported rather than silently matching nothing.
fn values_readable(qualifier: &str, values: &[String], ctx: &EvalCtx) -> bool {
    let today = ctx.today;
    match qualifier {
        "is" => values.iter().all(|v| {
            matches!(
                v.to_ascii_lowercase().as_str(),
                "open" | "closed" | "merged" | "draft" | "issue" | "pr"
            )
        }),
        "updated" | "created" | "closed" => values.iter().all(|v| parse_date(v, today).is_some()),
        // A built-in that reads a project field is only usable when the project has it.
        "status" => {
            ctx.fields.iter().any(|f| f.is_named("status"))
                && field_values_readable("status", values, ctx)
        }
        "label" | "assignee" | "author" | "milestone" | "repo" | "reason" | "type"
        | "parent-issue" | "title" | "no" | "has" => true,
        field => field_values_readable(field, values, ctx),
    }
}

fn field_values_readable(field: &str, values: &[String], ctx: &EvalCtx) -> bool {
    let Some(def) = ctx.fields.iter().find(|f| f.is_named(field)) else {
        return true;
    };
    match &def.kind {
        FieldKind::Number => values.iter().all(|v| parse_number(v).is_some()),
        FieldKind::Date => values.iter().all(|v| parse_date(v, ctx.today).is_some()),
        FieldKind::Iteration { iterations } => values
            .iter()
            .all(|v| iteration_ids(v, iterations, ctx.today).is_some()),
        _ => true,
    }
}

/// `no:assignee`, `has:labels`… accept singular and plural built-in names.
fn is_plural_builtin(v: &str) -> bool {
    matches!(
        v.to_ascii_lowercase().as_str(),
        "assignee" | "assignees" | "label" | "labels" | "milestone" | "type" | "parent-issue"
    )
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
    let me = |v: &str| {
        if v == "@me" {
            ctx.me.to_string()
        } else {
            v.to_string()
        }
    };
    let day = |t: &crate::Timestamp| t.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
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
        "repo" => e
            .repo
            .as_ref()
            .is_some_and(|r| text_matches(v, &r.to_string())),
        "reason" => text_matches(&v.replace(' ', "_"), &e.state_reason),
        "type" => e.issue_type.as_deref().is_some_and(|t| text_matches(v, t)),
        "parent-issue" => e.parent.as_deref().is_some_and(|p| text_matches(v, p)),
        "title" => text_matches(&format!("*{v}*"), &e.title),
        "updated" => parse_date(v, ctx.today).is_some_and(|b| b.test(&day(&e.updated_at))),
        "created" => parse_date(v, ctx.today).is_some_and(|b| b.test(&day(&e.created_at))),
        "closed" => e
            .closed_at
            .is_some_and(|c| parse_date(v, ctx.today).is_some_and(|b| b.test(&day(&c)))),
        "no" => !has(v, e),
        "has" => has(v, e),
        field => {
            let Some(def) = ctx.fields.iter().find(|f| f.is_named(field)) else {
                return true;
            };
            let Some(val) = e.field(&def.name) else {
                return false;
            };
            match (&def.kind, val) {
                (_, FieldValue::Text(t)) => text_matches(v, t),
                (_, FieldValue::SingleSelect { name, .. }) => text_matches(v, name),
                (_, FieldValue::Number(n)) => parse_number(v).is_some_and(|b| b.test(n)),
                (_, FieldValue::Date(d)) => parse_date(v, ctx.today).is_some_and(|b| b.test(d)),
                (FieldKind::Iteration { iterations }, FieldValue::Iteration { id, .. }) => {
                    iteration_ids(v, iterations, ctx.today).is_some_and(|ids| ids.contains(id))
                }
                (_, FieldValue::Iteration { title, .. }) => text_matches(v, title),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::forge::ItemState;
    use crate::project_view::*;
    use std::collections::BTreeMap;

    fn fields() -> Vec<FieldDef> {
        vec![
            FieldDef {
                name: "Status".into(),
                kind: FieldKind::SingleSelect {
                    options: vec!["Todo".into(), "In progress".into(), "Done".into()],
                },
            },
            FieldDef {
                name: "Priority".into(),
                kind: FieldKind::SingleSelect {
                    options: vec!["P0".into(), "P1".into()],
                },
            },
            FieldDef {
                name: "Estimate".into(),
                kind: FieldKind::Number,
            },
            FieldDef {
                name: "Due".into(),
                kind: FieldKind::Date,
            },
            FieldDef {
                name: "Sprint".into(),
                kind: FieldKind::Iteration {
                    iterations: vec![Iteration {
                        id: "s2".into(),
                        title: "Sprint 2".into(),
                        start: "2026-11-30".parse().unwrap(),
                        days: 14,
                    }],
                },
            },
        ]
    }
    fn entry(n: u64) -> ProjectEntry {
        let mut f = BTreeMap::new();
        f.insert(
            "Status".into(),
            FieldValue::SingleSelect {
                name: "In progress".into(),
                color: "YELLOW".into(),
            },
        );
        f.insert("Estimate".into(), FieldValue::Number(3.0));
        f.insert(
            "Due".into(),
            FieldValue::Date("2026-12-05".parse().unwrap()),
        );
        f.insert(
            "Sprint".into(),
            FieldValue::Iteration {
                title: "Sprint 2".into(),
                id: "s2".into(),
            },
        );
        ProjectEntry {
            kind: ContentKind::Issue,
            repo: Some("o/a".parse().unwrap()),
            number: n,
            title: "Crash on start".into(),
            url: format!("https://github.com/o/a/issues/{n}"),
            state: ItemState::Open,
            state_reason: String::new(),
            issue_type: Some("Bug".into()),
            parent: None,
            labels: vec!["bug".into()],
            assignees: vec!["me".into()],
            author: "rep".into(),
            milestone: Some("v2.1".into()),
            created_at: "2026-11-01T00:00:00Z".parse().unwrap(),
            updated_at: "2026-12-01T00:00:00Z".parse().unwrap(),
            closed_at: None,
            is_draft_pr: false,
            linked_prs: vec![],
            fields: f,
        }
    }
    fn check(filter: &str) -> (bool, Vec<String>) {
        let fields = fields();
        let ctx = EvalCtx {
            today: "2026-12-03".parse().unwrap(),
            me: "me",
            fields: &fields,
        };
        let mut f = Filter::parse(filter);
        f.prepare(&ctx);
        (f.matches(&entry(1), &ctx), f.skipped.clone())
    }
    #[test]
    fn qualifiers() {
        for (filter, want) in [
            ("is:open is:issue", true),
            ("is:closed", false),
            ("-is:pr", true),
            ("status:todo,\"in progress\"", true),
            ("-status:Done", true),
            ("label:bug", true),
            ("label:wip", false),
            ("assignee:@me", true),
            ("author:rep", true),
            ("milestone:v2.1", true),
            ("repo:o/a", true),
            ("type:bug", true),
            ("no:priority", true),
            ("has:priority", false),
            ("no:assignee", false),
            ("has:label", true),
            ("estimate:>=3", true),
            ("estimate:1..2", false),
            ("due:<=@today+7d", true),
            ("sprint:@current", true),
            ("sprint:@next", false),
            ("updated:>=@today-7d", true),
            ("crash", true),
            ("-crash", false),
            ("crash label:bug -status:Done", true),
        ] {
            assert_eq!(check(filter).0, want, "{filter}");
        }
    }
    #[test]
    fn unreadable_values_are_skipped_and_match() {
        for t in [
            "updated:foo",
            "estimate:abc",
            "sprint:@later",
            "is:foo",
            "-estimate:abc",
        ] {
            let (ok, skipped) = check(t);
            assert!(ok, "{t}");
            assert_eq!(skipped, vec![t.to_string()], "{t}");
        }
    }
    #[test]
    fn status_needs_a_status_field() {
        let fields: Vec<FieldDef> = fields()
            .into_iter()
            .filter(|f| f.name != "Status")
            .collect();
        let ctx = EvalCtx {
            today: "2026-12-03".parse().unwrap(),
            me: "me",
            fields: &fields,
        };
        let mut f = Filter::parse("-status:Done");
        f.prepare(&ctx);
        assert!(f.matches(&entry(1), &ctx));
        assert_eq!(f.skipped, vec!["-status:Done".to_string()]);
    }
    #[test]
    fn unknown_terms_are_skipped_and_match() {
        let (ok, skipped) = check("label:bug colour:red status:");
        assert!(ok);
        assert_eq!(
            skipped,
            vec!["colour:red".to_string(), "status:".to_string()]
        );
    }
}
