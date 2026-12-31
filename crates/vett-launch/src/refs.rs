//! `@path` file references, the syntax Claude Code itself uses to put a file in context.

use std::path::{Component, Path, PathBuf};

/// The `@` references in `prompt`, without the `@`: an `@` at the start or after
/// whitespace, up to the next whitespace (`@"a b"` for paths with spaces). Trailing
/// sentence punctuation is not part of the path. E-mail addresses are not references.
pub fn extract(prompt: &str) -> Vec<String> {
    let mut refs = Vec::new();
    let mut prev_space = true;
    let mut chars = prompt.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '@' && prev_space {
            let rest = &prompt[i + 1..];
            if let Some(end) = rest.strip_prefix('"').and_then(|q| q.find('"')) {
                if end > 0 {
                    refs.push(rest[1..=end].to_string());
                }
                for _ in 0..rest[..end + 2].chars().count() {
                    chars.next();
                }
                prev_space = false;
                continue;
            }
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let token = rest[..end].trim_end_matches([',', ';', ':', '!', '?', ')', '.']);
            if !token.is_empty() {
                refs.push(token.to_string());
            }
        }
        prev_space = c.is_whitespace();
    }
    refs
}

/// The `@` mention of `path` (relative to the worktree, or absolute): quoted if it has
/// whitespace.
pub fn mention(path: &str) -> String {
    if path.contains(char::is_whitespace) {
        format!("@\"{path}\"")
    } else {
        format!("@{path}")
    }
}

/// A file the user attached, as it goes into the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attached {
    /// The `@` reference appended to the prompt.
    pub mention: String,
    /// For a file outside the worktree: the directory `--add-dir` must allow.
    pub add_dir: Option<PathBuf>,
}

/// `file` (relative to `cwd`, or absolute) as an attachment to a session in `worktree`:
/// `@relative/path` inside the worktree, else `@/absolute/path` plus its directory for
/// `--add-dir`. Paths are normalized lexically (`..` and `.`), not resolved on disk.
pub fn attach(worktree: &Path, cwd: &Path, file: &Path) -> Attached {
    let abs = normalize(&cwd.join(file));
    let worktree = normalize(worktree);
    if let Ok(rel) = abs.strip_prefix(&worktree) {
        let mut rel = rel.to_string_lossy().into_owned();
        if rel.is_empty() {
            rel = ".".to_string();
        } else if abs.is_dir() && !rel.ends_with('/') {
            rel.push('/');
        }
        return Attached {
            mention: mention(&rel),
            add_dir: None,
        };
    }
    let dir = if abs.is_dir() {
        abs.clone()
    } else {
        abs.parent().map_or_else(|| abs.clone(), Path::to_path_buf)
    };
    Attached {
        mention: mention(&abs.to_string_lossy()),
        add_dir: Some(dir),
    }
}

/// The references in `prompt` that name nothing on disk (relative ones are relative to
/// `worktree`).
pub fn missing(worktree: &Path, prompt: &str) -> Vec<String> {
    extract(prompt)
        .into_iter()
        .filter(|r| !worktree.join(r).exists())
        .collect()
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The `context` files of a launch plan, then `attached`, each once; and a warning for each
/// context file the worktree does not have.
pub fn with_context(
    worktree: &Path,
    context: &[String],
    attached: Vec<Attached>,
) -> (Vec<Attached>, Vec<String>) {
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    for file in context {
        if worktree.join(file).exists() {
            files.push(attach(worktree, worktree, Path::new(file)));
        } else {
            warnings.push(format!(
                "context file {file} does not exist in the worktree; not attached"
            ));
        }
    }
    files.extend(attached);
    let mut seen: Vec<Attached> = Vec::new();
    for a in files {
        if !seen.contains(&a) {
            seen.push(a);
        }
    }
    (seen, warnings)
}

/// The task's issue first, then what the user wrote.
pub fn with_issue(issue: Option<&str>, prompt: String) -> String {
    match issue.map(str::trim) {
        Some(issue) if !issue.is_empty() && prompt.is_empty() => issue.to_string(),
        Some(issue) if !issue.is_empty() => format!("{issue}\n\n{prompt}"),
        _ => prompt,
    }
}

/// The prompt Claude Code receives: the user's text, then one line with every attached
/// file's mention not already in the text.
pub fn prompt_with(text: &str, attached: &[Attached]) -> String {
    let present = extract(text);
    let extra: Vec<&str> = attached
        .iter()
        .map(|a| a.mention.as_str())
        .filter(|m| {
            let bare = m.trim_start_matches('@').trim_matches('"');
            !present.iter().any(|p| p == bare)
        })
        .collect();
    let text = text.trim_end();
    match (text.is_empty(), extra.is_empty()) {
        (_, true) => text.to_string(),
        (true, false) => extra.join(" "),
        (false, false) => format!("{text}\n\n{}", extra.join(" ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_references() {
        assert_eq!(
            extract("fix @src/main.rs and @docs/, see @\"my notes.md\". mail a@b.c"),
            ["src/main.rs", "docs/", "my notes.md"]
        );
        assert_eq!(extract("@a.rs, @b.rs."), ["a.rs", "b.rs"]);
        assert_eq!(extract("@ alone"), Vec::<String>::new());
        assert_eq!(extract("line\n@x"), ["x"]);
        assert_eq!(extract("@\"unterminated"), ["\"unterminated"]);
    }

    #[test]
    fn attaches_inside_and_outside_the_worktree() {
        let wt = Path::new("/wt/task");
        assert_eq!(
            attach(wt, Path::new("/wt/task/src"), Path::new("lib.rs")),
            Attached {
                mention: "@src/lib.rs".into(),
                add_dir: None
            }
        );
        assert_eq!(
            attach(wt, Path::new("/home/me"), Path::new("/wt/task/a b.rs")),
            Attached {
                mention: "@\"a b.rs\"".into(),
                add_dir: None
            }
        );
        assert_eq!(
            attach(wt, Path::new("/wt/task"), Path::new("../other/x.rs")),
            Attached {
                mention: "@/wt/other/x.rs".into(),
                add_dir: Some(PathBuf::from("/wt/other"))
            }
        );
    }

    #[test]
    fn directories_get_a_trailing_slash() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        let a = attach(dir.path(), dir.path(), Path::new("src"));
        assert_eq!(a.mention, "@src/");
    }

    #[test]
    fn missing_references_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("here.rs"), "").unwrap();
        assert_eq!(missing(dir.path(), "@here.rs and @gone.rs"), ["gone.rs"]);
    }

    #[test]
    fn prompt_appends_new_mentions_once() {
        let a = |m: &str| Attached {
            mention: m.into(),
            add_dir: None,
        };
        assert_eq!(
            prompt_with("fix @a.rs\n", &[a("@a.rs"), a("@b.rs")]),
            "fix @a.rs\n\n@b.rs"
        );
        assert_eq!(prompt_with("", &[a("@b.rs")]), "@b.rs");
        assert_eq!(prompt_with("hi", &[]), "hi");
    }
}
