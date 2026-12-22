use std::collections::BTreeMap;

use jiff::Timestamp;
use proptest::prelude::*;
use vett_protocol::{Row, RowId, Value};
use vett_query::{Field, FieldKind, Query, Schema, compile, edit};

fn schema() -> Schema {
    Schema::new(vec![
        Field::new("title", FieldKind::Text).text(),
        Field::new("author", FieldKind::Text).alias("by").text(),
        Field::new(
            "state",
            FieldKind::Enum {
                values: vec!["open".into(), "closed".into(), "merged".into()],
                is: true,
            },
        ),
        Field::new("draft", FieldKind::Bool),
        Field::new("label", FieldKind::Tags { values: None }),
        Field::new("cost", FieldKind::Number),
        Field::new("updated", FieldKind::Time),
        Field::new("took", FieldKind::Duration),
        Field::new("body", FieldKind::Text).unsortable(),
    ])
}

fn now() -> Timestamp {
    "2026-03-01T00:00:00Z".parse().unwrap()
}

fn row(id: &str, cells: &[(&str, Value)]) -> Row {
    Row {
        id: RowId(id.into()),
        cells: cells
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
        tag: None,
        prompt: None,
        styles: BTreeMap::default(),
    }
}

fn s(v: &str) -> Value {
    Value::String(v.into())
}

fn ts(v: &str) -> Value {
    Value::Timestamp(v.parse().unwrap())
}

fn rows() -> Vec<Row> {
    vec![
        row(
            "a",
            &[
                ("title", s("Fix login race")),
                ("author", s("alice")),
                ("state", s("open")),
                ("draft", Value::Bool(true)),
                ("label", Value::List(vec![s("bug"), s("in progress")])),
                ("cost", Value::Float(1.25)),
                ("updated", ts("2026-02-27T10:00:00Z")),
                ("took", Value::DurationMs(90_000)),
            ],
        ),
        row(
            "b",
            &[
                ("title", s("Add dark mode")),
                ("author", s("bob")),
                ("state", s("merged")),
                ("draft", Value::Bool(false)),
                ("label", Value::List(vec![s("ui")])),
                ("cost", Value::Int(3)),
                ("updated", ts("2026-01-15T00:00:00Z")),
                ("took", Value::DurationMs(3_600_000)),
            ],
        ),
        row(
            "c",
            &[
                ("title", s("Docs: login")),
                ("author", s("carol")),
                ("state", s("closed")),
                ("cost", s("$0.50")),
                ("updated", ts("2026-02-01T23:59:59Z")),
            ],
        ),
    ]
}

fn ids(q: &str) -> Vec<&'static str> {
    let plan = compile(&schema(), q, now());
    assert!(plan.is_valid(), "{q}: {:?}", plan.problems());
    let names = ["a", "b", "c"];
    plan.apply(&rows()).into_iter().map(|i| names[i]).collect()
}

#[test]
fn text_and_fields() {
    assert_eq!(ids(""), ["a", "b", "c"]);
    assert_eq!(ids("login"), ["a", "c"]);
    assert_eq!(ids("LOGIN by:Alice"), ["a"]);
    assert_eq!(ids("is:open"), ["a"]);
    assert_eq!(ids("is:draft"), ["a"]);
    assert_eq!(ids("-is:draft"), ["b", "c"]);
    assert_eq!(ids("draft:no"), ["b"]);
    assert_eq!(ids(r#"label:"in progress""#), ["a"]);
    assert_eq!(ids("no:label"), ["c"]);
    assert_eq!(ids("-no:took"), ["a", "b"]);
}

#[test]
fn or_clauses() {
    assert_eq!(ids("is:merged OR label:bug"), ["a", "b"]);
    assert_eq!(ids("login is:closed OR is:merged"), ["b", "c"]);
}

#[test]
fn typed_comparisons() {
    assert_eq!(ids("cost:>1"), ["a", "b"]);
    assert_eq!(ids("cost:<=0.5"), ["c"]);
    assert_eq!(ids("cost:1..3"), ["a", "b"]);
    assert_eq!(ids("took:>1m"), ["a", "b"]);
    assert_eq!(ids("took:<2m"), ["a"]);
    assert_eq!(ids("updated:>7d"), ["a"]);
    // A date is the whole UTC day.
    assert_eq!(ids("updated:2026-02-01"), ["c"]);
    assert_eq!(ids("updated:>2026-02-01"), ["a"]);
    assert_eq!(ids("updated:>=2026-02-01"), ["a", "c"]);
    assert_eq!(ids("updated:<2026-02-01"), ["b"]);
    assert_eq!(ids("updated:<=2026-02-01"), ["b", "c"]);
    assert_eq!(ids("updated:2026-01-01..2026-02-01"), ["b", "c"]);
}

#[test]
fn sorting_is_typed_and_puts_empty_last() {
    assert_eq!(ids("sort:cost-asc"), ["c", "a", "b"]);
    assert_eq!(ids("sort:cost"), ["b", "a", "c"]);
    assert_eq!(ids("sort:took-asc"), ["a", "b", "c"]);
    assert_eq!(ids("sort:took-desc"), ["b", "a", "c"]);
    assert_eq!(ids("sort:updated-asc"), ["b", "c", "a"]);
}

fn problems(q: &str) -> Vec<String> {
    compile(&schema(), q, now())
        .problems()
        .iter()
        .map(|p| p.message.clone())
        .collect()
}

#[test]
fn problems_name_the_fix() {
    assert!(problems("autor:alice")[0].starts_with("unknown key `autor` (did you mean `author`?)"));
    assert!(problems("is:opne")[0].starts_with("`is:opne` is not known (did you mean `open`?)"));
    assert!(
        problems("state:mergd")[0]
            .starts_with("`mergd` is not a value of `state` (did you mean `merged`?)")
    );
    assert_eq!(
        problems("cost:>lots")[0],
        "`cost` expects a number, not `lots`"
    );
    assert_eq!(
        problems("draft:>1")[0],
        "`draft` cannot be compared with `<`, `>` or `..`"
    );
    assert_eq!(problems("sort:body")[0], "`body` cannot be sorted on");
    assert_eq!(
        problems("sort:cots")[0],
        "unknown sort key `cots` (did you mean `cost`?)"
    );
    assert_eq!(problems("a OR").len(), 1);
    assert_eq!(problems("label:").len(), 1);
}

#[test]
fn problem_spans_point_at_the_term() {
    let text = "is:open autor:alice";
    let plan = compile(&schema(), text, now());
    assert_eq!(&text[plan.problems()[0].span.clone()], "autor:alice");
}

#[test]
fn invalid_terms_match_nothing_even_negated_siblings() {
    let plan = compile(&schema(), "nosuch:x", now());
    assert_eq!(plan.apply(&rows()), Vec::<usize>::new());
    // The other clause still works.
    let plan = compile(&schema(), "nosuch:x OR is:merged", now());
    assert_eq!(plan.apply(&rows()), [1]);
}

#[test]
fn schema_round_trips_through_luau_type_and_json() {
    use vett_engine::LuauType as _;
    let ty = Schema::luau_type();
    assert!(ty.contains("fields"), "{ty}");
    let s = schema();
    let back: Schema = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
    assert_eq!(back, s);
    assert!(s.check().is_ok());
}

proptest! {
    #[test]
    fn parse_never_panics_and_spans_are_in_bounds(text in "\\PC{0,64}") {
        let q = Query::parse(&text);
        for t in q.terms() {
            prop_assert!(text.get(t.span.clone()).is_some());
        }
        let plan = compile(&schema(), &text, now());
        let _ = plan.apply(&rows());
        for p in plan.problems() {
            prop_assert!(text.get(p.span.clone()).is_some());
        }
    }

    #[test]
    fn display_round_trips(text in "[a-zA-Z0-9:<>=._\\-| \"]{0,48}") {
        let q = Query::parse(&text);
        let again = Query::parse(&q.to_string());
        let strip = |q: &Query| (
            q.clauses.iter().map(|c| c.iter().map(|t| (t.neg, t.kind.clone())).collect::<Vec<_>>()).collect::<Vec<_>>(),
            q.sort.as_ref().map(|s| (s.key.clone(), s.asc)),
        );
        prop_assert_eq!(strip(&again), strip(&q));
    }

    #[test]
    fn toggle_twice_is_identity_on_terms(value in "[a-z ]{1,12}", base in "[a-z: ]{0,24}") {
        let once = edit::toggle(&base, "label", &value);
        prop_assume!(!edit::has(&base, "label", &value));
        prop_assert!(edit::has(&once, "label", &value));
        let twice = edit::toggle(&once, "label", &value);
        let kinds = |t: &str| Query::parse(t).terms().map(|t| (t.neg, t.kind.clone())).collect::<Vec<_>>();
        prop_assert_eq!(kinds(&twice), kinds(&base));
    }

    #[test]
    fn filtering_is_a_subset_and_negation_partitions(key in prop::sample::select(vec!["is:open", "label:bug", "cost:>1", "updated:>30d", "login"])) {
        let all = rows();
        let pos = compile(&schema(), key, now()).apply(&all);
        let neg = compile(&schema(), &format!("-{key}"), now()).apply(&all);
        if key.contains(':') {
            let mut both: Vec<usize> = pos.iter().chain(&neg).copied().collect();
            both.sort_unstable();
            prop_assert_eq!(both, vec![0, 1, 2]);
        } else {
            prop_assert!(pos.len() <= all.len());
        }
    }
}
