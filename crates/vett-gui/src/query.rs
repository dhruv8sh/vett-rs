//! GitHub-style list queries: `is:open author:alice -label:wip sort:updated-desc fix login`.
//! Qualifiers (`key:value`, negated with `-`, values quoted when they hold spaces) narrow by a
//! row's fields, other words must appear in its text, and `sort:` orders the rows.

/// One parsed piece of a query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Text(String),
    Qual {
        key: String,
        value: String,
        neg: bool,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub terms: Vec<Term>,
    /// `sort:key` or `sort:key-asc` / `-desc` (descending by default, like GitHub).
    pub sort: Option<(String, bool)>,
}

/// What a row offers to a query: values per qualifier key (several for labels), and text.
pub trait Row {
    fn values(&self, key: &str) -> Vec<String>;
    fn text(&self) -> String;
}

/// Splits on whitespace outside double quotes; quotes are dropped.
fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

impl Query {
    #[allow(clippy::many_single_char_names)] // tokens, keys, values: short-lived
    pub fn parse(s: &str) -> Self {
        let mut q = Query::default();
        for t in tokens(s) {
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
                    } else {
                        q.terms.push(Term::Qual {
                            key,
                            value: v.to_lowercase(),
                            neg,
                        });
                    }
                }
                _ => q.terms.push(Term::Text(t.to_lowercase())),
            }
        }
        q
    }

    pub fn matches(&self, row: &impl Row) -> bool {
        let text = row.text().to_lowercase();
        self.terms.iter().all(|t| match t {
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
        })
    }

    /// `rows` filtered and sorted by the query; each kept with its original index.
    pub fn apply<'a, T: Row>(&self, rows: &'a [T]) -> Vec<(usize, &'a T)> {
        let mut out: Vec<(usize, &T)> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| self.matches(*r))
            .collect();
        if let Some((key, asc)) = &self.sort {
            out.sort_by(|a, b| {
                let va = a.1.values(key).join(",");
                let vb = b.1.values(key).join(",");
                let o = sort_key(&va).cmp(&sort_key(&vb));
                if *asc { o } else { o.reverse() }
            });
        }
        out
    }
}

/// Numbers sort as numbers, the rest as lowercase text.
fn sort_key(v: &str) -> (u8, u64, String) {
    match v.trim_start_matches(['#', '$']).parse::<f64>() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Ok(n) => (0, (n * 100.0) as u64, String::new()),
        Err(_) => (1, 0, v.to_lowercase()),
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
pub fn has(text: &str, key: &str, value: &str) -> bool {
    Query::parse(text).terms.iter().any(|t| {
        matches!(t, Term::Qual { key: k, value: v, neg: false } if k == key && *v == value.to_lowercase())
    })
}

/// Adds `key:value` to the query text, or removes it when there.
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
}
