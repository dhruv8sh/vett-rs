use jiff::civil::Date;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmp {
    Eq,
    Gt,
    Ge,
    Lt,
    Le,
}

/// `>=5`, `<@today`, `1..10`, `2026-01-01..*`, `5`: parsed into bounds over `T`.
#[derive(Debug, Clone, PartialEq)]
pub enum Bound<T> {
    Cmp(Cmp, T),
    Range(Option<T>, Option<T>),
}

use crate::project_view::Iteration;
use jiff::ToSpan;

impl<T: PartialOrd> Bound<T> {
    pub fn test(&self, v: &T) -> bool {
        match self {
            Bound::Cmp(Cmp::Eq, x) => v == x,
            Bound::Cmp(Cmp::Gt, x) => v > x,
            Bound::Cmp(Cmp::Ge, x) => v >= x,
            Bound::Cmp(Cmp::Lt, x) => v < x,
            Bound::Cmp(Cmp::Le, x) => v <= x,
            Bound::Range(lo, hi) => {
                lo.as_ref().is_none_or(|lo| v >= lo) && hi.as_ref().is_none_or(|hi| v <= hi)
            }
        }
    }
}

pub fn text_matches(pattern: &str, value: &str) -> bool {
    let (p, v) = (pattern.to_lowercase(), value.to_lowercase());
    let parts: Vec<&str> = p.split('*').collect();
    if parts.len() == 1 {
        return p == v;
    }
    let mut rest = v.as_str();
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            match rest.strip_prefix(part) {
                Some(r) => rest = r,
                None => return false,
            }
        } else if i == parts.len() - 1 {
            return rest.ends_with(part);
        } else {
            match rest.find(part) {
                Some(j) => rest = &rest[j + part.len()..],
                None => return false,
            }
        }
    }
    true
}

fn parse_bound<T>(s: &str, one: impl Fn(&str) -> Option<T>) -> Option<Bound<T>> {
    if let Some((lo, hi)) = s.split_once("..") {
        let side = |x: &str| {
            if x == "*" {
                Some(None)
            } else {
                one(x).map(Some)
            }
        };
        return Some(Bound::Range(side(lo)?, side(hi)?));
    }
    for (p, c) in [
        (">=", Cmp::Ge),
        ("<=", Cmp::Le),
        (">", Cmp::Gt),
        ("<", Cmp::Lt),
    ] {
        if let Some(r) = s.strip_prefix(p) {
            return one(r).map(|v| Bound::Cmp(c, v));
        }
    }
    one(s).map(|v| Bound::Cmp(Cmp::Eq, v))
}

pub fn parse_number(s: &str) -> Option<Bound<f64>> {
    parse_bound(s, |x| x.parse().ok())
}

fn one_date(s: &str, today: Date) -> Option<Date> {
    let Some(rest) = s.strip_prefix("@today") else {
        return s.parse().ok();
    };
    if rest.is_empty() {
        return Some(today);
    }
    let (sign, rest) = match rest.as_bytes()[0] {
        b'+' => (1i64, &rest[1..]),
        b'-' => (-1, &rest[1..]),
        _ => return None,
    };
    let (n, unit) = match rest.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((i, _)) => (&rest[..i], &rest[i..]),
        None => (rest, "d"),
    };
    let n: i64 = n.parse().ok()?;
    let span = match unit {
        "d" => (sign * n).days(),
        "w" => (sign * n).weeks(),
        "m" => (sign * n).months(),
        "y" => (sign * n).years(),
        _ => return None,
    };
    today.checked_add(span).ok()
}

pub fn parse_date(s: &str, today: Date) -> Option<Bound<Date>> {
    parse_bound(s, |x| one_date(x, today))
}

pub fn iteration_ids(token: &str, iterations: &[Iteration], today: Date) -> Option<Vec<String>> {
    let Some(rel) = token.strip_prefix('@') else {
        return Some(
            iterations
                .iter()
                .filter(|i| text_matches(token, &i.title))
                .map(|i| i.id.clone())
                .collect(),
        );
    };
    let mut sorted: Vec<&Iteration> = iterations.iter().collect();
    sorted.sort_by_key(|i| i.start);
    let current = sorted.iter().position(|i| {
        let end = i
            .start
            .checked_add(i64::from(i.days).days())
            .unwrap_or(i.start);
        i.start <= today && today < end
    });
    let (base, offset): (&str, i64) = match rel.find(['+', '-']) {
        Some(i) => (&rel[..i], rel[i..].parse().ok()?),
        None => (rel, 0),
    };
    let shift = match base {
        "current" => 0,
        "next" => 1,
        "previous" => -1,
        _ => return None,
    } + offset;
    let Some(cur) = current else {
        return Some(vec![]);
    };
    let idx = i64::try_from(cur).ok()? + shift;
    Some(
        usize::try_from(idx)
            .ok()
            .and_then(|i| sorted.get(i))
            .map(|i| vec![i.id.clone()])
            .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_view::Iteration;
    fn d(s: &str) -> Date {
        s.parse().unwrap()
    }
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
        assert!(
            parse_date(">=@today-7d", today)
                .unwrap()
                .test(&d("2026-11-26"))
        );
        assert!(
            !parse_date(">=@today-1w", today)
                .unwrap()
                .test(&d("2026-11-25"))
        );
        assert!(
            parse_date("<@today+1m", today)
                .unwrap()
                .test(&d("2027-01-02"))
        );
        assert!(
            parse_date("2026-01-01..2026-12-31", today)
                .unwrap()
                .test(&today)
        );
        assert!(parse_date("@yesterday", today).is_none());
    }
    #[test]
    fn iterations() {
        let its = vec![
            Iteration {
                id: "a".into(),
                title: "Sprint 1".into(),
                start: d("2026-11-16"),
                days: 14,
            },
            Iteration {
                id: "b".into(),
                title: "Sprint 2".into(),
                start: d("2026-11-30"),
                days: 14,
            },
            Iteration {
                id: "c".into(),
                title: "Sprint 3".into(),
                start: d("2026-12-14"),
                days: 14,
            },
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
