#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    /// Free text matched against the title.
    Text { negated: bool, text: String },
    /// `[-]qualifier:v1,v2`. `qualifier` is lowercased; values keep case and have quotes removed.
    Qualified {
        negated: bool,
        qualifier: String,
        values: Vec<String>,
        raw: String,
    },
}

pub fn tokenize(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in input.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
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
    let (negated, body) = match token.strip_prefix('-') {
        Some(b) if !b.is_empty() => (true, b),
        _ => (false, token),
    };
    // A qualifier is the text before the first ':' that is outside quotes.
    let colon = {
        let mut quoted = false;
        body.char_indices()
            .find(|&(_, c)| {
                if c == '"' {
                    quoted = !quoted;
                }
                c == ':' && !quoted
            })
            .map(|(i, _)| i)
    };
    match colon {
        None => Ok(Term::Text {
            negated,
            text: body.trim_matches('"').to_string(),
        }),
        Some(0) => Err(raw),
        Some(i) => {
            let values = split_values(&body[i + 1..]);
            if values.is_empty() {
                return Err(raw);
            }
            Ok(Term::Qualified {
                negated,
                qualifier: body[..i].to_ascii_lowercase(),
                values,
                raw,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn q(neg: bool, k: &str, v: &[&str], raw: &str) -> Term {
        Term::Qualified {
            negated: neg,
            qualifier: k.into(),
            values: v.iter().map(ToString::to_string).collect(),
            raw: raw.into(),
        }
    }
    #[test]
    fn tokenize_respects_quotes() {
        assert_eq!(
            tokenize(r#"status:"In progress" label:bug  crash"#),
            vec![r#"status:"In progress""#, "label:bug", "crash"]
        );
        assert_eq!(
            tokenize(r#"title:"unterminated x"#),
            vec![r#"title:"unterminated x"#]
        );
    }
    #[test]
    fn terms() {
        assert_eq!(
            parse_term("-label:bug,wip").unwrap(),
            q(true, "label", &["bug", "wip"], "-label:bug,wip")
        );
        assert_eq!(
            parse_term(r#"Status:"In progress",Done"#).unwrap(),
            q(
                false,
                "status",
                &["In progress", "Done"],
                r#"Status:"In progress",Done"#
            )
        );
        assert_eq!(
            parse_term("crash").unwrap(),
            Term::Text {
                negated: false,
                text: "crash".into()
            }
        );
        assert_eq!(
            parse_term("-crash").unwrap(),
            Term::Text {
                negated: true,
                text: "crash".into()
            }
        );
        assert_eq!(
            parse_term(r#""two words""#).unwrap(),
            Term::Text {
                negated: false,
                text: "two words".into()
            }
        );
        assert_eq!(parse_term("status:"), Err("status:".into()));
        assert_eq!(parse_term(":x"), Err(":x".into()));
        assert_eq!(
            parse_term("updated:>=@today-7d").unwrap(),
            q(false, "updated", &[">=@today-7d"], "updated:>=@today-7d")
        );
    }
}
