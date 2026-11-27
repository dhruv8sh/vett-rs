//! The files of a worktree, for `@` autocompletion and the file picker.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Stdio};

/// Tracked files plus untracked files that are not ignored (`git ls-files`), and every
/// directory containing them (`dir/`), sorted. Empty if git fails.
pub fn list(worktree: &Path) -> Vec<String> {
    let Ok(out) = Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(worktree)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    with_dirs(text.split('\0').filter(|f| !f.is_empty()))
}

/// `files` plus each of their parent directories (with a trailing `/`), sorted, deduped.
pub fn with_dirs<'a>(files: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut all = BTreeSet::new();
    for f in files {
        let mut end = 0;
        while let Some(i) = f[end..].find('/') {
            end += i + 1;
            all.insert(f[..end].to_string());
        }
        all.insert(f.to_string());
    }
    all.into_iter().collect()
}

/// The entries matching `query`, best first, at most `limit`. Ignoring case: entries whose
/// file name starts with the query, then entries containing it, then entries containing its
/// characters in order (fuzzy). Shorter paths first within a group. An empty query keeps the
/// order. The query itself (an entry already typed in full) is not a match.
pub fn filter<'a>(entries: &'a [String], query: &str, limit: usize) -> Vec<&'a str> {
    if query.is_empty() {
        return entries.iter().take(limit).map(String::as_str).collect();
    }
    let q = query.to_lowercase();
    let mut scored: Vec<(u8, usize, &str)> = entries
        .iter()
        .filter_map(|e| {
            let lower = e.to_lowercase();
            if lower == q {
                return None;
            }
            let name = lower.trim_end_matches('/');
            let name = name.rsplit('/').next().unwrap_or(name);
            let rank = if name.starts_with(&q) {
                0
            } else if lower.contains(&q) {
                1
            } else if subsequence(&lower, &q) {
                2
            } else {
                return None;
            };
            Some((rank, e.len(), e.as_str()))
        })
        .collect();
    scored.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
    scored.into_iter().take(limit).map(|(_, _, e)| e).collect()
}

fn subsequence(hay: &str, needle: &str) -> bool {
    let mut it = hay.chars();
    needle.chars().all(|c| it.any(|h| h == c))
}

/// The `@` token being typed at the end of `text`: `Some(query)` if the last word starts
/// with `@` (at the start or after whitespace), without the `@`.
pub fn typing_mention(text: &str) -> Option<&str> {
    let start = text.rfind(char::is_whitespace).map_or(0, |i| {
        i + text[i..].chars().next().map_or(1, char::len_utf8)
    });
    text[start..].strip_prefix('@')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<String> {
        with_dirs([
            "src/main.rs",
            "src/app/main_view.rs",
            "README.md",
            "crates/x/src/lib.rs",
        ])
    }

    #[test]
    fn directories_are_listed_once() {
        assert_eq!(
            entries(),
            [
                "README.md",
                "crates/",
                "crates/x/",
                "crates/x/src/",
                "crates/x/src/lib.rs",
                "src/",
                "src/app/",
                "src/app/main_view.rs",
                "src/main.rs",
            ]
        );
    }

    #[test]
    fn filtering_ranks_name_prefix_then_substring_then_fuzzy() {
        let e = entries();
        assert_eq!(
            filter(&e, "main", 10),
            ["src/main.rs", "src/app/main_view.rs"]
        );
        assert_eq!(filter(&e, "MAIN", 1), ["src/main.rs"]);
        assert_eq!(filter(&e, "cxl", 10), ["crates/x/src/lib.rs"]);
        assert_eq!(filter(&e, "readme", 10), ["README.md"]);
        assert_eq!(filter(&e, "zzz", 10), Vec::<&str>::new());
        assert_eq!(filter(&e, "", 2).len(), 2);
        assert_eq!(filter(&e, "app/", 10)[0], "src/app/");
        assert_eq!(filter(&e, "src/", 10)[0], "src/app/", "not src/ itself");
    }

    #[test]
    fn finds_the_mention_being_typed() {
        assert_eq!(typing_mention("fix @src/ma"), Some("src/ma"));
        assert_eq!(typing_mention("@"), Some(""));
        assert_eq!(typing_mention("fix\n@a"), Some("a"));
        assert_eq!(typing_mention("mail a@b"), None);
        assert_eq!(typing_mention("fix @a.rs "), None);
        assert_eq!(typing_mention(""), None);
    }

    #[test]
    fn lists_tracked_and_untracked_files_of_a_git_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(dir.path())
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        git(&["init", "-q"]);
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.rs"), "").unwrap();
        std::fs::write(dir.path().join("ignored.log"), "").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "*.log\n").unwrap();
        git(&["add", ".gitignore"]);
        assert_eq!(list(dir.path()), [".gitignore", "src/", "src/a.rs"]);
        assert_eq!(list(&dir.path().join("nope")), Vec::<String>::new());
    }
}
