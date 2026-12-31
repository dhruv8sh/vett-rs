//! Checking a query against a schema, and running it over rows.
//!
//! [`Plan::compile`] resolves every term against the schema once: keys to fields, values to
//! typed operands. Problems (unknown keys or values, values of the wrong type, `OR` with
//! nothing beside it) come back with their spans and suggestions; a term with a problem
//! matches no row, so an invalid query never shows rows it did not ask for.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::Range;

use jiff::Timestamp;
use vett_engine::suggest::{hint, suggest};
use vett_protocol::{Row, Value};

use crate::syntax::{CmpOp, Query, TermKind, Test};
use vett_protocol::{Field, FieldKind, Schema};

const DAY_MS: i64 = 86_400_000;

/// A problem in a query, located in its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub message: String,
    pub span: Range<usize>,
}

/// A typed operand.
#[derive(Debug, Clone, PartialEq)]
enum Operand {
    Num(f64),
    Text(String),
    Bool(bool),
    /// An instant span in ms since the epoch, `[start, end)`; a single instant has `end = start + 1`.
    Time(i64, i64),
    Dur(i64),
}

#[derive(Debug, Clone, PartialEq)]
enum Pred {
    /// Free text over the schema's text fields.
    Text(String),
    Eq(usize, Operand),
    Cmp(usize, CmpOp, Operand),
    Range(usize, Operand, Operand),
    /// The field (an index) is empty.
    Empty(usize),
    /// Has a problem: matches nothing.
    Never,
}

#[derive(Debug, Clone, PartialEq)]
struct Check {
    pred: Pred,
    neg: bool,
}

/// A query compiled against a schema.
#[derive(Debug, Clone)]
pub struct Plan {
    schema: Schema,
    clauses: Vec<Vec<Check>>,
    sort: Option<(usize, bool)>,
    group: Option<usize>,
    problems: Vec<Problem>,
}

fn problem(message: String, span: &Range<usize>) -> Problem {
    Problem {
        message,
        span: span.clone(),
    }
}

/// Parses a number, allowing `#12`, `$3.50`, `1_000`, and `k`/`m` suffixes.
fn parse_num(s: &str) -> Option<f64> {
    let t = s.trim().trim_start_matches(['#', '$']).replace('_', "");
    let (body, mul) = match t.chars().last() {
        Some('k' | 'K') => (&t[..t.len() - 1], 1e3),
        Some('m' | 'M') => (&t[..t.len() - 1], 1e6),
        _ => (t.as_str(), 1.0),
    };
    body.parse::<f64>()
        .ok()
        .map(|n| n * mul)
        .filter(|n| n.is_finite())
}

/// Parses `90s`, `30m`, `2h`, `1d`, `2w`, or plain milliseconds.
fn parse_dur(s: &str) -> Option<i64> {
    let s = s.trim();
    let unit_at = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (n, unit) = s.split_at(unit_at);
    let n: i64 = n.parse().ok()?;
    let mul = match unit {
        "" | "ms" => 1,
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => DAY_MS,
        "w" => 7 * DAY_MS,
        _ => return None,
    };
    n.checked_mul(mul)
}

/// Parses a date (whole UTC day), an RFC 3339 instant, or an age before `now`.
fn parse_time(s: &str, now: Timestamp) -> Option<(i64, i64)> {
    if let Ok(t) = s.parse::<Timestamp>() {
        let ms = t.as_millisecond();
        return Some((ms, ms + 1));
    }
    if let Ok(d) = s.parse::<jiff::civil::Date>() {
        let start = jiff::tz::TimeZone::UTC
            .to_timestamp(d.to_datetime(jiff::civil::Time::midnight()))
            .ok()?
            .as_millisecond();
        return Some((start, start + DAY_MS));
    }
    let ms = now
        .as_millisecond()
        .checked_sub(parse_dur(s).filter(|_| s.ends_with(['s', 'm', 'h', 'd', 'w']))?)?;
    Some((ms, ms + 1))
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "true" | "yes" | "y" | "1" => Some(true),
        "false" | "no" | "n" | "0" => Some(false),
        _ => None,
    }
}

fn kind_name(k: &FieldKind) -> &'static str {
    match k {
        FieldKind::Text => "text",
        FieldKind::Number => "a number",
        FieldKind::Bool => "true or false",
        FieldKind::Time => "a date (2026-01-31), a time (RFC 3339) or an age (7d)",
        FieldKind::Duration => "a duration (90s, 30m, 2h, 1d)",
        FieldKind::Enum { .. } | FieldKind::Tags { .. } => "one of its values",
    }
}

/// The operand for `v` in `field`, or why it is not one.
fn operand(field: &Field, v: &str, now: Timestamp) -> Result<Operand, String> {
    let bad = || {
        format!(
            "`{}` expects {}, not `{v}`",
            field.key,
            kind_name(&field.kind)
        )
    };
    match &field.kind {
        FieldKind::Text => Ok(Operand::Text(v.to_lowercase())),
        FieldKind::Number => parse_num(v).map(Operand::Num).ok_or_else(bad),
        FieldKind::Bool => parse_bool(v).map(Operand::Bool).ok_or_else(bad),
        FieldKind::Time => parse_time(v, now)
            .map(|(a, b)| Operand::Time(a, b))
            .ok_or_else(bad),
        FieldKind::Duration => parse_dur(v).map(Operand::Dur).ok_or_else(bad),
        FieldKind::Enum { .. } | FieldKind::Tags { .. } => match field.closed_values() {
            Some(values) if !values.iter().any(|x| x.eq_ignore_ascii_case(v)) => Err(format!(
                "`{v}` is not a value of `{}`{}; values: {}",
                field.key,
                hint(suggest(v, values.iter().map(String::as_str))),
                values.join(", ")
            )),
            _ => Ok(Operand::Text(v.to_lowercase())),
        },
    }
}

impl Plan {
    /// Compiles `query` against `schema`. `now` anchors ages like `7d`.
    pub fn compile(schema: &Schema, query: &Query, now: Timestamp) -> Plan {
        let mut problems: Vec<Problem> = query
            .stray
            .iter()
            .map(|(m, s)| problem(m.clone(), s))
            .collect();
        let clauses = query
            .clauses
            .iter()
            .map(|clause| {
                clause
                    .iter()
                    .map(|term| {
                        let pred = Self::pred(schema, &term.kind, now).unwrap_or_else(|m| {
                            problems.push(problem(m, &term.span));
                            Pred::Never
                        });
                        Check {
                            pred,
                            neg: term.neg,
                        }
                    })
                    .collect()
            })
            .collect();
        let sort = query.sort.as_ref().and_then(|s| {
            Self::sort(schema, &s.key)
                .map(|i| (i, s.asc))
                .map_err(|m| problems.push(problem(m, &s.span)))
                .ok()
        });
        let group = query.group.as_ref().and_then(|g| {
            Self::index(schema, &g.key)
                .map_err(|m| problems.push(problem(m, &g.span)))
                .ok()
        });
        Plan {
            schema: schema.clone(),
            clauses,
            sort,
            group,
            problems,
        }
    }

    fn index(schema: &Schema, key: &str) -> Result<usize, String> {
        schema
            .field(key)
            .and_then(|f| schema.fields.iter().position(|g| g.key == f.key))
            .ok_or_else(|| {
                format!(
                    "unknown key `{key}`{}; keys: {}",
                    hint(suggest(key, schema.keys())),
                    schema.keys().collect::<Vec<_>>().join(", ")
                )
            })
    }

    fn pred(schema: &Schema, kind: &TermKind, now: Timestamp) -> Result<Pred, String> {
        Ok(match kind {
            TermKind::Text(t) => Pred::Text(t.clone()),
            TermKind::No(key) => Pred::Empty(Self::index(schema, key)?),
            TermKind::Is(v) => Self::is_pred(schema, v).ok_or_else(|| {
                let values = schema.is_values();
                format!(
                    "`is:{v}` is not known{}; is: takes {}",
                    hint(suggest(v, values.iter().copied())),
                    if values.is_empty() {
                        "nothing here".to_owned()
                    } else {
                        values.join(", ")
                    }
                )
            })?,
            TermKind::Field { key, test } => {
                let i = Self::index(schema, key)?;
                let f = &schema.fields[i];
                match test {
                    Test::Eq(v) => Pred::Eq(i, operand(f, v, now)?),
                    Test::Cmp(op, v) => {
                        Self::orderable(f)?;
                        Pred::Cmp(i, *op, operand(f, v, now)?)
                    }
                    Test::Range(lo, hi) => {
                        Self::orderable(f)?;
                        Pred::Range(i, operand(f, lo, now)?, operand(f, hi, now)?)
                    }
                }
            }
        })
    }

    fn sort(schema: &Schema, key: &str) -> Result<usize, String> {
        let Ok(i) = Self::index(schema, key) else {
            let sortable = schema
                .fields
                .iter()
                .filter(|f| f.sortable)
                .map(|f| f.key.as_str());
            return Err(format!(
                "unknown sort key `{key}`{}",
                hint(suggest(key, sortable))
            ));
        };
        if schema.fields[i].sortable {
            Ok(i)
        } else {
            Err(format!("`{key}` cannot be sorted on"))
        }
    }

    fn is_pred(schema: &Schema, v: &str) -> Option<Pred> {
        schema
            .fields
            .iter()
            .enumerate()
            .find_map(|(i, f)| match &f.kind {
                FieldKind::Bool if f.key.eq_ignore_ascii_case(v) => {
                    Some(Pred::Eq(i, Operand::Bool(true)))
                }
                FieldKind::Enum { values, is: true }
                    if values.iter().any(|x| x.eq_ignore_ascii_case(v)) =>
                {
                    Some(Pred::Eq(i, Operand::Text(v.to_lowercase())))
                }
                _ => None,
            })
    }

    fn orderable(f: &Field) -> Result<(), String> {
        match f.kind {
            FieldKind::Bool | FieldKind::Tags { .. } => Err(format!(
                "`{}` cannot be compared with `<`, `>` or `..`",
                f.key
            )),
            _ => Ok(()),
        }
    }

    /// The problems found compiling; empty when the query is valid.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn is_valid(&self) -> bool {
        self.problems.is_empty()
    }

    /// Whether `row` matches.
    pub fn matches(&self, row: &Row) -> bool {
        self.clauses.is_empty()
            || self
                .clauses
                .iter()
                .any(|c| c.iter().all(|ch| self.check(ch, row) != ch.neg))
    }

    fn check(&self, ch: &Check, row: &Row) -> bool {
        let cell = |i: usize| {
            row.cells
                .get(&self.schema.fields[i].key)
                .unwrap_or(&Value::Null)
        };
        match &ch.pred {
            Pred::Never => false,
            Pred::Text(t) => self.schema.fields.iter().filter(|f| f.text).any(|f| {
                row.cells
                    .get(&f.key)
                    .is_some_and(|v| texts(v).iter().any(|s| s.to_lowercase().contains(t)))
            }),
            Pred::Empty(i) => is_empty(cell(*i)),
            Pred::Eq(i, o) => self.atoms(*i, cell(*i)).iter().any(|a| match (a, o) {
                (Operand::Time(s, _), Operand::Time(a0, a1)) => (*a0..*a1).contains(s),
                _ => compare(a, o) == Some(Ordering::Equal),
            }),
            Pred::Cmp(i, op, o) => self.atoms(*i, cell(*i)).iter().any(|a| {
                let o = match (o, op) {
                    // `>day` means after the whole day; `>=day` from its start.
                    (Operand::Time(_, e), CmpOp::Gt | CmpOp::Le) => &Operand::Time(e - 1, *e),
                    _ => o,
                };
                compare(a, o).is_some_and(|ord| op.holds(ord))
            }),
            Pred::Range(i, lo, hi) => self.atoms(*i, cell(*i)).iter().any(|a| {
                let hi = match hi {
                    Operand::Time(_, e) => &Operand::Time(e - 1, *e),
                    _ => hi,
                };
                compare(a, lo).is_some_and(Ordering::is_ge)
                    && compare(a, hi).is_some_and(Ordering::is_le)
            }),
        }
    }

    /// The cell's values as operands of the field's type (lists give several; a value that
    /// does not read as the type gives none).
    fn atoms(&self, i: usize, v: &Value) -> Vec<Operand> {
        let kind = &self.schema.fields[i].kind;
        let mut out = Vec::new();
        atoms_into(kind, v, &mut out);
        out
    }

    /// The key of the field `group:` names.
    pub fn group(&self) -> Option<&str> {
        self.group.map(|f| self.schema.fields[f].key.as_str())
    }

    /// Filters, sorts and groups `rows`, returning the indices of those kept in display
    /// order. A group is where its first row was sorted to, so what the sort puts first
    /// stays first.
    pub fn apply(&self, rows: &[Row]) -> Vec<usize> {
        let mut kept: Vec<usize> = (0..rows.len())
            .filter(|&i| self.matches(&rows[i]))
            .collect();
        if let Some((f, asc)) = self.sort {
            // Keys computed once; stable so equal rows keep their model order.
            let keys: Vec<Option<Operand>> = kept
                .iter()
                .map(|&r| {
                    self.atoms(
                        f,
                        rows[r]
                            .cells
                            .get(&self.schema.fields[f].key)
                            .unwrap_or(&Value::Null),
                    )
                    .into_iter()
                    .next()
                })
                .collect();
            let mut order: Vec<usize> = (0..kept.len()).collect();
            order.sort_by(|&a, &b| match (&keys[a], &keys[b]) {
                (Some(x), Some(y)) => {
                    let o = compare(x, y).unwrap_or(Ordering::Equal);
                    if asc { o } else { o.reverse() }
                }
                // Empty values last in both directions.
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            });
            kept = order.into_iter().map(|i| kept[i]).collect();
        }
        if let Some(key) = self.group() {
            let mut at: HashMap<String, usize> = HashMap::new();
            let mut groups: Vec<Vec<usize>> = Vec::new();
            for i in kept {
                let g = *at.entry(group_name(&rows[i], key)).or_insert(groups.len());
                if g == groups.len() {
                    groups.push(Vec::new());
                }
                groups[g].push(i);
            }
            kept = groups.concat();
        }
        kept
    }
}

/// The name of the group `row` is in when they are grouped by `key`; empty without a value.
pub fn group_name(row: &Row, key: &str) -> String {
    fn text(v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Link { label, .. } => label.clone(),
            Value::Badge { text, .. } => text.clone(),
            Value::Bool(b) => if *b { "yes" } else { "no" }.to_owned(),
            Value::Int(n) => n.to_string(),
            Value::Float(n) => n.to_string(),
            Value::Timestamp(t) => t.strftime("%Y-%m-%d").to_string(),
            Value::List(xs) => xs.iter().map(text).collect::<Vec<_>>().join(", "),
            _ => String::new(),
        }
    }
    row.cells.get(key).map(text).unwrap_or_default()
}

fn atoms_into(kind: &FieldKind, v: &Value, out: &mut Vec<Operand>) {
    match v {
        Value::List(xs) => xs.iter().for_each(|x| atoms_into(kind, x, out)),
        Value::Bool(b) => out.push(match kind {
            FieldKind::Bool => Operand::Bool(*b),
            _ => Operand::Text(b.to_string()),
        }),
        #[allow(clippy::cast_precision_loss)] // counts and ids; exactness beyond 2^53 is moot
        Value::Int(n) => out.push(match kind {
            FieldKind::Duration => Operand::Dur(*n),
            FieldKind::Time => Operand::Time(*n, n.saturating_add(1)),
            FieldKind::Bool => Operand::Bool(*n != 0),
            FieldKind::Number => Operand::Num(*n as f64),
            _ => Operand::Text(n.to_string()),
        }),
        Value::Float(x) => out.push(match kind {
            FieldKind::Number => Operand::Num(*x),
            _ => Operand::Text(x.to_string()),
        }),
        Value::Timestamp(t) => {
            let ms = t.as_millisecond();
            out.push(match kind {
                FieldKind::Time => Operand::Time(ms, ms + 1),
                _ => Operand::Text(t.to_string()),
            });
        }
        Value::DurationMs(d) => {
            let ms = i64::try_from(*d).unwrap_or(i64::MAX);
            out.push(match kind {
                FieldKind::Duration => Operand::Dur(ms),
                #[allow(clippy::cast_precision_loss)]
                FieldKind::Number => Operand::Num(ms as f64),
                _ => Operand::Text(d.to_string()),
            });
        }
        Value::String(_) | Value::Link { .. } | Value::Badge { .. } => {
            let s = texts(v).pop().unwrap_or_default();
            let o = match kind {
                FieldKind::Number => parse_num(&s).map(Operand::Num),
                FieldKind::Bool => parse_bool(&s).map(Operand::Bool),
                FieldKind::Duration => parse_dur(&s).map(Operand::Dur),
                FieldKind::Time => s.parse::<Timestamp>().ok().map(|t| {
                    let ms = t.as_millisecond();
                    Operand::Time(ms, ms + 1)
                }),
                _ => Some(Operand::Text(s.to_lowercase())),
            };
            out.extend(o);
        }
        // Null, maps and kinds from newer peers offer nothing to compare.
        _ => {}
    }
}

/// The text a value shows.
fn texts(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Link { label, .. } => vec![label.clone()],
        Value::Badge { text, .. } => vec![text.clone()],
        Value::List(xs) => xs.iter().flat_map(texts).collect(),
        Value::Int(n) => vec![n.to_string()],
        Value::Float(x) => vec![x.to_string()],
        _ => Vec::new(),
    }
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Null | Value::Unsupported => true,
        Value::String(s) => s.is_empty(),
        Value::List(xs) => xs.iter().all(is_empty),
        Value::Map(m) => m.is_empty(),
        _ => false,
    }
}

fn compare(a: &Operand, b: &Operand) -> Option<Ordering> {
    match (a, b) {
        (Operand::Num(x), Operand::Num(y)) => Some((x + 0.0).total_cmp(&(y + 0.0))),
        (Operand::Text(x), Operand::Text(y)) => Some(x.cmp(y)),
        (Operand::Bool(x), Operand::Bool(y)) => Some(x.cmp(y)),
        (Operand::Time(x, _), Operand::Time(y, _)) | (Operand::Dur(x), Operand::Dur(y)) => {
            Some(x.cmp(y))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_keep_the_sort_and_come_in_its_order() {
        let schema = Schema::new(vec![
            Field::new("project", FieldKind::Text),
            Field::new("n", FieldKind::Number),
        ]);
        let row = |p: &str, n: i64| Row::new(format!("{p}{n}")).cell("project", p).cell("n", n);
        let rows = [
            row("a", 1),
            row("b", 9),
            row("a", 5),
            Row::new("c"),
            row("b", 2),
        ];
        let plan = |q: &str| Plan::compile(&schema, &Query::parse(q), Timestamp::UNIX_EPOCH);
        let p = plan("group:project sort:n-desc");
        assert_eq!(
            (p.group(), p.apply(&rows)),
            (Some("project"), vec![1, 4, 2, 0, 3])
        );
        assert_eq!(plan("sort:n-desc").apply(&rows), [1, 2, 4, 0, 3]);
        let bad = plan("group:projct");
        assert!(bad.problems()[0].message.contains("project"));
        assert_eq!(bad.apply(&rows).len(), 5, "it hides nothing");
    }

    #[test]
    fn numbers_durations_times_parse() {
        assert_eq!(parse_num("#12"), Some(12.0));
        assert_eq!(parse_num("$3.50"), Some(3.5));
        assert_eq!(parse_num("1.5k"), Some(1500.0));
        assert_eq!(parse_num("1_000"), Some(1000.0));
        assert_eq!(parse_num("nan"), None);
        assert_eq!(parse_dur("90s"), Some(90_000));
        assert_eq!(parse_dur("2w"), Some(14 * DAY_MS));
        assert_eq!(parse_dur("5y"), None);
        assert_eq!(parse_dur("99999999999999999w"), None);
        let now: Timestamp = "2026-02-10T00:00:00Z".parse().unwrap();
        let (s, e) = parse_time("2026-02-01", now).unwrap();
        assert_eq!(e - s, DAY_MS);
        assert_eq!(
            parse_time("7d", now).unwrap().0,
            now.as_millisecond() - 7 * DAY_MS
        );
        assert_eq!(parse_time("1500", now), None, "bare numbers are not ages");
    }
}
