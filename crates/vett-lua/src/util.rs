//! Small helpers shared by the modules: "did you mean" suggestions and name rules.

/// Levenshtein distance over bytes. Only used on error paths.
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != cb);
            cur[j + 1] = sub.min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// The closest candidate within a distance that scales with the name's length.
pub(crate) fn suggest<'a, I>(name: &str, candidates: I) -> Option<&'a str>
where
    I: IntoIterator<Item = &'a str>,
{
    let max = (name.len() / 3).clamp(1, 3);
    candidates
        .into_iter()
        .map(|c| (c, edit_distance(name, c)))
        .filter(|(_, d)| *d <= max)
        .min_by_key(|(_, d)| *d)
        .map(|(c, _)| c)
}

/// `" (did you mean `x`?)"` or nothing.
pub(crate) fn hint(s: Option<&str>) -> String {
    s.map(|s| format!(" (did you mean `{s}`?)"))
        .unwrap_or_default()
}

/// `[a-z][a-z0-9_-]*`, at most 64 bytes: package, tab, command and view names.
pub(crate) fn is_ident_dash(s: &str) -> bool {
    let mut c = s.chars();
    s.len() <= 64
        && c.next().is_some_and(|f| f.is_ascii_lowercase())
        && c.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-')
}

/// `[a-z_][a-z0-9_]*`, at most 64 bytes: function names (one segment).
pub(crate) fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    s.len() <= 64
        && c.next().is_some_and(|f| f.is_ascii_lowercase() || f == '_')
        && c.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_are_close_only() {
        let c = ["tabs", "commands", "views"];
        assert_eq!(suggest("tab", c), Some("tabs"));
        assert_eq!(suggest("comands", c), Some("commands"));
        assert_eq!(suggest("zzzzzz", c), None);
        assert_eq!(hint(Some("x")), " (did you mean `x`?)");
        assert_eq!(hint(None), "");
    }

    #[test]
    fn identifiers() {
        assert!(is_ident_dash("my-pkg_2"));
        assert!(!is_ident_dash("2pkg"));
        assert!(!is_ident_dash("Pkg"));
        assert!(!is_ident_dash(""));
        assert!(!is_ident_dash(&"a".repeat(65)));
        assert!(is_ident("_private"));
        assert!(is_ident("list_all2"));
        assert!(!is_ident("list-all"));
        assert!(!is_ident("a.b"));
    }

    #[test]
    fn edit_distance_basics() {
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("same", "same"), 0);
    }
}
