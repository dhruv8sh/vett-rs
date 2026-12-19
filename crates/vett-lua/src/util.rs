//! Small helpers shared by the modules: "did you mean" suggestions and name rules.

/// `[a-z][a-z0-9_-]*`, at most 64 bytes: package, tab, command and view names.
pub(crate) fn is_ident_dash(s: &str) -> bool {
    let mut c = s.chars();
    s.len() <= 64
        && c.next().is_some_and(|f| f.is_ascii_lowercase())
        && c.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-')
}

/// A view name: `<tab>` or `<tab>.<surface>`, each part like [`is_ident_dash`].
pub(crate) fn is_view_name(s: &str) -> bool {
    match s.split_once('.') {
        Some((tab, surface)) => is_ident_dash(tab) && is_ident_dash(surface),
        None => is_ident_dash(s),
    }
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
    use vett_engine::suggest::{edit_distance, hint, suggest};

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
