//! Paths as every surface shows them: the person's home directory as `~`.

use std::borrow::Cow;
use std::sync::OnceLock;

/// `text` with the home directory at the start of any path in it written `~`. Only for
/// showing: what is copied, opened or sent keeps the whole path.
pub fn tilde(text: &str) -> Cow<'_, str> {
    static HOME: OnceLock<String> = OnceLock::new();
    let home = HOME.get_or_init(|| std::env::var("HOME").unwrap_or_default());
    under(text, home)
}

fn under<'a>(text: &'a str, home: &str) -> Cow<'a, str> {
    let home = home.trim_end_matches('/');
    if !home.starts_with('/') || !text.contains(home) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(home) {
        let (before, after) = (&rest[..at], &rest[at + home.len()..]);
        out.push_str(before);
        // Not `/mnt/home/me` or `/home/me2`.
        let in_name = |c: char| c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '~');
        let starts = !out.chars().next_back().is_some_and(in_name);
        let ends = after.starts_with('/') || !after.chars().next().is_some_and(in_name);
        out.push_str(if starts && ends { "~" } else { home });
        rest = after;
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_directory_is_a_tilde_where_a_path_starts_with_it() {
        for (text, wanted) in [
            ("/home/me/src/app", "~/src/app"),
            ("/home/me", "~"),
            ("Remove /home/me/a and /home/me/b?", "Remove ~/a and ~/b?"),
            ("/home/me2/src", "/home/me2/src"),
            ("/home/me-old/src", "/home/me-old/src"),
            ("/mnt/home/me/src", "/mnt/home/me/src"),
            ("no path", "no path"),
        ] {
            assert_eq!(under(text, "/home/me"), wanted);
            assert_eq!(under(text, "/home/me/"), wanted);
        }
        for home in ["", "/"] {
            assert_eq!(under("/src/app", home), "/src/app");
        }
    }
}
