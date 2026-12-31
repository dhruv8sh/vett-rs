//! Tokens and the parsed query. Parsing never fails: anything it cannot read becomes a term
//! that validation reports and evaluation treats as matching nothing, so a half-typed query
//! in a filter box behaves predictably.

use std::fmt;
use std::ops::Range;

/// A token with its byte span in the source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub text: String,
    pub span: Range<usize>,
    /// Some part was inside double quotes (so `OR` in quotes is text, not an operator).
    pub quoted: bool,
    /// Byte offset in `text` of the first `:` outside quotes: only such a colon makes a
    /// `key:value` term, so `"a:b"` is text.
    pub colon: Option<usize>,
    /// The token starts with a quote, so a leading `-` inside it is text, not negation.
    pub opens_quoted: bool,
}

/// Splits on whitespace outside double quotes. Quotes are removed; an unclosed quote runs to
/// the end of the text.
pub fn tokens(src: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut start = None;
    let mut in_quotes = false;
    let mut quoted = false;
    let mut colon = None;
    let mut opens_quoted = false;
    for (i, c) in src.char_indices() {
        if c == '"' {
            in_quotes = !in_quotes;
            quoted = true;
            if start.is_none() {
                opens_quoted = true;
                start = Some(i);
            }
        } else if c.is_whitespace() && !in_quotes {
            if let Some(s) = start.take() {
                out.push(Token {
                    text: std::mem::take(&mut cur),
                    span: s..i,
                    quoted,
                    colon,
                    opens_quoted,
                });
            }
            quoted = false;
            colon = None;
            opens_quoted = false;
        } else {
            start.get_or_insert(i);
            if c == ':' && !in_quotes && colon.is_none() {
                colon = Some(cur.len());
            }
            cur.push(c);
        }
    }
    if let Some(s) = start {
        out.push(Token {
            text: cur,
            span: s..src.len(),
            quoted,
            colon,
            opens_quoted,
        });
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CmpOp {
    Gt,
    Ge,
    Lt,
    Le,
}

impl CmpOp {
    pub const fn as_str(self) -> &'static str {
        match self {
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
        }
    }

    pub fn holds(self, ord: std::cmp::Ordering) -> bool {
        use std::cmp::Ordering::{Equal, Greater, Less};
        matches!(
            (self, ord),
            (CmpOp::Gt, Greater)
                | (CmpOp::Lt, Less)
                | (CmpOp::Ge, Greater | Equal)
                | (CmpOp::Le, Less | Equal)
        )
    }
}

/// What a `key:` term tests. Values stay text here; the schema gives them a type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Test {
    /// `key:value`.
    Eq(String),
    /// `key:>value`, `key:<=value`, ...
    Cmp(CmpOp, String),
    /// `key:lo..hi`, both ends included.
    Range(String, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermKind {
    /// Free text: matches when any text field contains it.
    Text(String),
    /// `key:test`, lowercased key.
    Field { key: String, test: Test },
    /// `is:value`: a boolean field named `value` is true, or a field that offers `is:` values
    /// has that value.
    Is(String),
    /// `no:key`: the field is empty.
    No(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub kind: TermKind,
    /// `-key:value`: the term must not hold.
    pub neg: bool,
    pub span: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sort {
    pub key: String,
    pub asc: bool,
    pub span: Range<usize>,
}

/// `group:project`: rows of one value stay together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub key: String,
    pub span: Range<usize>,
}

/// A parsed query: clauses joined by `OR`, each a list of terms joined by `AND`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub clauses: Vec<Vec<Term>>,
    pub sort: Option<Sort>,
    pub group: Option<Group>,
    /// `OR` with nothing on one side, `key:` without a value, ...: reported by validation.
    pub stray: Vec<(String, Range<usize>)>,
}

pub use vett_protocol::is_key;

fn test_of(v: &str) -> Option<Test> {
    for (p, op) in [
        (">=", CmpOp::Ge),
        ("<=", CmpOp::Le),
        (">", CmpOp::Gt),
        ("<", CmpOp::Lt),
    ] {
        if let Some(rest) = v.strip_prefix(p) {
            let rest = rest.trim();
            return (!rest.is_empty()).then(|| Test::Cmp(op, rest.to_owned()));
        }
    }
    if let Some((lo, hi)) = v.split_once("..")
        && !lo.is_empty()
        && !hi.is_empty()
    {
        return Some(Test::Range(lo.to_owned(), hi.to_owned()));
    }
    Some(Test::Eq(v.to_owned()))
}

impl Query {
    pub fn parse(src: &str) -> Query {
        let mut q = Query::default();
        let mut clause: Vec<Term> = Vec::new();
        let mut pending_or: Option<Range<usize>> = None;
        for tok in tokens(src) {
            if !tok.quoted && (tok.text == "OR" || tok.text == "||") {
                if clause.is_empty() {
                    q.stray
                        .push(("`OR` needs a term on each side".into(), tok.span.clone()));
                } else {
                    q.clauses.push(std::mem::take(&mut clause));
                }
                pending_or = Some(tok.span);
                continue;
            }
            pending_or = None;
            // `key:value` needs a colon outside quotes after a key (see [`is_key`]); a `-`
            // before such a key negates it.
            let dash = !tok.opens_quoted && tok.text.starts_with('-');
            let split = tok
                .colon
                .map(|c| (&tok.text[usize::from(dash)..c], &tok.text[c + 1..]))
                .filter(|(k, _)| is_key(k));
            let neg = dash && split.is_some();
            let kind = match split {
                Some((k, v)) => {
                    let key = k.to_ascii_lowercase();
                    if v.is_empty() {
                        q.stray
                            .push((format!("`{key}:` needs a value"), tok.span.clone()));
                        continue;
                    }
                    match key.as_str() {
                        "sort" if !neg => {
                            let (field, asc) = match v.rsplit_once('-') {
                                Some((f, "asc")) => (f, true),
                                Some((f, "desc")) => (f, false),
                                _ => (v, false),
                            };
                            q.sort = Some(Sort {
                                key: field.to_ascii_lowercase(),
                                asc,
                                span: tok.span.clone(),
                            });
                            continue;
                        }
                        "group" if !neg => {
                            q.group = Some(Group {
                                key: v.to_ascii_lowercase(),
                                span: tok.span.clone(),
                            });
                            continue;
                        }
                        "is" => TermKind::Is(v.to_lowercase()),
                        "no" => TermKind::No(v.to_ascii_lowercase()),
                        _ => {
                            let Some(test) = test_of(v) else {
                                q.stray.push((
                                    format!("`{key}:{v}` needs a value after `{v}`"),
                                    tok.span.clone(),
                                ));
                                continue;
                            };
                            TermKind::Field { key, test }
                        }
                    }
                }
                None => TermKind::Text(tok.text.to_lowercase()),
            };
            clause.push(Term {
                kind,
                neg,
                span: tok.span,
            });
        }
        if let Some(span) = pending_or {
            q.stray
                .push(("`OR` needs a term on each side".into(), span));
        }
        if !clause.is_empty() {
            q.clauses.push(clause);
        }
        q
    }

    pub fn terms(&self) -> impl Iterator<Item = &Term> {
        self.clauses.iter().flatten()
    }

    pub fn is_empty(&self) -> bool {
        self.clauses.is_empty() && self.sort.is_none() && self.group.is_none()
    }
}

/// Quotes a value that would otherwise read differently: whitespace, `OR`, and (for text)
/// a colon or leading `-`.
fn quote(v: &str) -> String {
    if v.is_empty() || v.contains(char::is_whitespace) || v.eq_ignore_ascii_case("or") || v == "||"
    {
        format!("\"{v}\"")
    } else {
        v.to_owned()
    }
}

fn quote_text(v: &str) -> String {
    if v.contains(':') || v.starts_with('-') {
        format!("\"{v}\"")
    } else {
        quote(v)
    }
}

impl fmt::Display for Test {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Test::Eq(v) => f.write_str(&quote(v)),
            Test::Cmp(op, v) => write!(f, "{}{}", op.as_str(), quote(v)),
            Test::Range(lo, hi) => write!(f, "{}..{}", quote(lo), quote(hi)),
        }
    }
}

impl fmt::Display for Term {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.neg {
            f.write_str("-")?;
        }
        match &self.kind {
            TermKind::Text(t) => f.write_str(&quote_text(t)),
            TermKind::Field { key, test } => write!(f, "{key}:{test}"),
            TermKind::Is(v) => write!(f, "is:{}", quote(v)),
            TermKind::No(k) => write!(f, "no:{k}"),
        }
    }
}

/// The canonical text of a query: parsing it gives the same clauses, grouping and sort.
impl fmt::Display for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for (i, clause) in self.clauses.iter().enumerate() {
            if i > 0 {
                f.write_str(" OR")?;
            }
            for t in clause {
                if !first {
                    f.write_str(" ")?;
                }
                first = false;
                write!(f, "{t}")?;
            }
        }
        if let Some(g) = &self.group {
            if !first {
                f.write_str(" ")?;
            }
            first = false;
            write!(f, "group:{}", g.key)?;
        }
        if let Some(s) = &self.sort {
            if !first {
                f.write_str(" ")?;
            }
            write!(f, "sort:{}-{}", s.key, if s.asc { "asc" } else { "desc" })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(q: &Query) -> Vec<Vec<(bool, TermKind)>> {
        q.clauses
            .iter()
            .map(|c| c.iter().map(|t| (t.neg, t.kind.clone())).collect())
            .collect()
    }

    #[test]
    fn tokens_keep_spans_and_quotes() {
        let t = tokens(r#"  a "b c"  label:"in progress""#);
        assert_eq!(
            t.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(),
            ["a", "b c", "label:in progress"]
        );
        assert_eq!(t[0].span, 2..3);
        assert_eq!(t[1].span, 4..9);
        assert!(t[1].quoted && !t[0].quoted);
        assert_eq!(tokens(r#"a "unclosed rest"#)[1].text, "unclosed rest");
    }

    #[test]
    fn parses_every_term_kind() {
        let q =
            Query::parse("fix -label:wip is:open no:assignee cost:>0.5 n:1..5 sort:updated-asc");
        assert_eq!(
            kinds(&q),
            vec![vec![
                (false, TermKind::Text("fix".into())),
                (
                    true,
                    TermKind::Field {
                        key: "label".into(),
                        test: Test::Eq("wip".into())
                    }
                ),
                (false, TermKind::Is("open".into())),
                (false, TermKind::No("assignee".into())),
                (
                    false,
                    TermKind::Field {
                        key: "cost".into(),
                        test: Test::Cmp(CmpOp::Gt, "0.5".into())
                    }
                ),
                (
                    false,
                    TermKind::Field {
                        key: "n".into(),
                        test: Test::Range("1".into(), "5".into())
                    }
                ),
            ]]
        );
        assert_eq!(
            q.sort.as_ref().map(|s| (s.key.as_str(), s.asc)),
            Some(("updated", true))
        );
    }

    #[test]
    fn or_splits_clauses_and_strays_are_reported() {
        let q = Query::parse("is:draft OR review:approved");
        assert_eq!(q.clauses.len(), 2);
        assert_eq!(q.stray, []);
        assert_eq!(Query::parse("OR a").stray.len(), 1);
        assert_eq!(Query::parse("a OR").stray.len(), 1);
        assert_eq!(Query::parse("label:").stray[0].0, "`label:` needs a value");
        // Quoted OR is text.
        assert_eq!(
            kinds(&Query::parse("\"OR\"")),
            vec![vec![(false, TermKind::Text("or".into()))]]
        );
    }

    #[test]
    fn display_is_canonical() {
        let q = Query::parse("Fix  -LABEL:Wip   OR \"two words\" sort:x");
        assert_eq!(q.to_string(), "fix -label:Wip OR \"two words\" sort:x-desc");
        let q = Query::parse("sort:x GROUP:Project fix");
        assert_eq!(q.to_string(), "fix group:project sort:x-desc");
        assert_eq!(kinds(&Query::parse(&q.to_string())), kinds(&q));
    }
}
