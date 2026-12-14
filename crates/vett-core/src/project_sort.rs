//! Sorting a project view's entries by the view's sort fields (GitHub applies the filter).

use crate::project_view::{
    FieldDef, FieldKind, FieldValue, ProjectEntry, SortDirection, SortField,
};
use std::cmp::Ordering;

fn key_cmp(a: Option<&FieldValue>, b: Option<&FieldValue>, def: Option<&FieldDef>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, _) => Ordering::Greater,
        (_, None) => Ordering::Less,
        (Some(a), Some(b)) => match (a, b) {
            (FieldValue::Number(x), FieldValue::Number(y)) => {
                x.partial_cmp(y).unwrap_or(Ordering::Equal)
            }
            (FieldValue::Date(x), FieldValue::Date(y)) => x.cmp(y),
            (
                FieldValue::SingleSelect { name: x, .. },
                FieldValue::SingleSelect { name: y, .. },
            ) => {
                let pos = |n: &str| match def.map(|d| &d.kind) {
                    Some(FieldKind::SingleSelect { options }) => {
                        options.iter().position(|o| o == n).unwrap_or(usize::MAX)
                    }
                    _ => usize::MAX,
                };
                pos(x).cmp(&pos(y)).then_with(|| x.cmp(y))
            }
            (FieldValue::Iteration { id: x, .. }, FieldValue::Iteration { id: y, .. }) => {
                let start = |id: &str| match def.map(|d| &d.kind) {
                    Some(FieldKind::Iteration { iterations }) => {
                        iterations.iter().find(|i| i.id == id).map(|i| i.start)
                    }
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
        "number" => {
            #[allow(clippy::cast_precision_loss)]
            // Item numbers are far below 2^52.
            Some(FieldValue::Number(e.number as f64))
        }
        _ => None,
    }
}

pub fn sort_entries(entries: &mut [&ProjectEntry], sort: &[SortField], fields: &[FieldDef]) {
    entries.sort_by(|a, b| {
        for s in sort {
            let def = fields.iter().find(|f| f.is_named(&s.field));
            let (va, vb) = (
                a.field(&s.field).cloned().or_else(|| builtin(a, &s.field)),
                b.field(&s.field).cloned().or_else(|| builtin(b, &s.field)),
            );
            let mut o = key_cmp(va.as_ref(), vb.as_ref(), def);
            // Empties stay last in both directions.
            if s.direction == SortDirection::Desc && va.is_some() && vb.is_some() {
                o = o.reverse();
            }
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::ItemState;
    use crate::project_view::ContentKind;
    use std::collections::BTreeMap;

    fn fields() -> Vec<FieldDef> {
        vec![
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
        ]
    }

    fn entry(n: u64, priority: Option<&str>, estimate: f64) -> ProjectEntry {
        let mut f = BTreeMap::new();
        if let Some(p) = priority {
            f.insert(
                "Priority".into(),
                FieldValue::SingleSelect {
                    name: p.into(),
                    color: String::new(),
                },
            );
        }
        f.insert("Estimate".into(), FieldValue::Number(estimate));
        ProjectEntry {
            kind: ContentKind::Issue,
            repo: Some("o/a".parse().unwrap()),
            number: n,
            title: format!("t{n}"),
            url: String::new(),
            state: ItemState::Open,
            state_reason: String::new(),
            issue_type: None,
            parent: None,
            blocked_by: Vec::new(),
            labels: vec![],
            assignees: vec![],
            author: "a".into(),
            milestone: None,
            created_at: "2026-11-01T00:00:00Z".parse().unwrap(),
            updated_at: "2026-12-01T00:00:00Z".parse().unwrap(),
            closed_at: None,
            is_draft_pr: false,
            linked_prs: vec![],
            fields: f,
        }
    }

    fn numbers(v: &[&ProjectEntry]) -> Vec<u64> {
        v.iter().map(|e| e.number).collect()
    }

    #[test]
    fn sorts_by_option_order_number_and_keeps_input_order_when_empty() {
        let fields = fields();
        let es = [
            entry(1, Some("P1"), 2.0),
            entry(2, None, 1.0),
            entry(3, Some("P0"), 3.0),
        ];
        let sf = |field: &str, direction| {
            vec![SortField {
                field: field.into(),
                direction,
            }]
        };

        let mut v: Vec<&ProjectEntry> = es.iter().collect();
        sort_entries(&mut v, &sf("Priority", SortDirection::Asc), &fields);
        assert_eq!(numbers(&v), vec![3, 1, 2]);

        let mut v: Vec<&ProjectEntry> = es.iter().collect();
        sort_entries(&mut v, &sf("Estimate", SortDirection::Desc), &fields);
        assert_eq!(
            v.iter()
                .map(|e| e.field("Estimate").cloned())
                .collect::<Vec<_>>(),
            vec![
                Some(FieldValue::Number(3.0)),
                Some(FieldValue::Number(2.0)),
                Some(FieldValue::Number(1.0))
            ]
        );

        let mut v: Vec<&ProjectEntry> = es.iter().collect();
        sort_entries(&mut v, &[], &fields);
        assert_eq!(numbers(&v), vec![1, 2, 3]);
    }
}
