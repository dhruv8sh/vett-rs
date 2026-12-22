//! Reads a unified diff to learn which (path, side, line) positions GitHub accepts a review
//! comment on, and runs the three-dot diff itself.

use std::collections::HashSet;
use std::path::Path;

use vett_core::review::Side;

/// What a diff covers: the comment positions GitHub accepts, and the changed files.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DiffInfo {
    /// `Right` lines are added or context lines of the new file, `Left` lines are removed or
    /// context lines of the old file.
    pub valid: HashSet<(String, Side, u32)>,
    /// Changed paths (new path, or the old one for deletions), in diff order.
    pub files: Vec<String>,
}

impl DiffInfo {
    pub fn contains(&self, path: &str, side: Side, line: u32) -> bool {
        self.valid.contains(&(path.to_string(), side, line))
    }
}

/// Largest diff one agent is given.
pub const MAX_DIFF_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub enum DiffError {
    /// The diff is larger than the cap it was read with; carries its size in bytes.
    TooLarge(usize),
    Failed(String),
}

/// The flags that make `git diff` output independent of user config. With `attr_source`
/// (git 2.40+), attributes are read from `base`, not from the checkout: the pull request's
/// own `.gitattributes` (e.g. `*.rs -diff`) cannot turn its changes into "Binary files
/// differ".
pub fn diff_args(base: &str, head: &str, attr_source: bool) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    if attr_source {
        args.push(format!("--attr-source={base}"));
    }
    args.extend(
        [
            "-c",
            "core.quotepath=off",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            // GitHub's hunks, whatever `diff.context` says: comments outside them are refused.
            "--unified=3",
            "--inter-hunk-context=0",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ]
        .map(String::from),
    );
    args.push(format!("{base}...{head}"));
    args
}

/// `(major, minor)` from `git --version` output.
pub fn parse_git_version(text: &str) -> Option<(u32, u32)> {
    let version = text.trim().strip_prefix("git version ")?;
    let mut parts = version.split(['.', ' ']);
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// Whether `git` takes `--attr-source` (2.40+). Asked once per process; an unknown version
/// counts as no.
pub(crate) async fn supports_attr_source() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if let Some(known) = SUPPORTED.get() {
        return *known;
    }
    let version = tokio::process::Command::new("git")
        .arg("--version")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .ok()
        .and_then(|o| parse_git_version(&String::from_utf8_lossy(&o.stdout)));
    *SUPPORTED.get_or_init(|| version.is_some_and(|v| v >= (2, 40)))
}

/// `git diff base...head` in `cwd`, the way GitHub computes a PR diff. Reads at most `cap`
/// bytes; a larger diff is counted, not kept.
pub async fn run_git_diff(
    cwd: &Path,
    base: &str,
    head: &str,
    cap: usize,
) -> Result<String, DiffError> {
    use tokio::io::AsyncReadExt as _;
    let fail = |m: String| DiffError::Failed(m);
    let mut child = tokio::process::Command::new("git")
        .args(diff_args(base, head, supports_attr_source().await))
        .current_dir(cwd)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| fail(format!("cannot run git diff: {e}")))?;
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let err_task = tokio::spawn(async move {
        let mut b = Vec::new();
        let _ = (&mut stderr).take(64 * 1024).read_to_end(&mut b).await;
        b
    });
    let mut kept = Vec::new();
    let mut total = 0usize;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = stdout
            .read(&mut chunk)
            .await
            .map_err(|e| fail(format!("reading git diff failed: {e}")))?;
        if n == 0 {
            break;
        }
        total += n;
        if kept.len() < cap {
            kept.extend_from_slice(&chunk[..n.min(cap - kept.len())]);
        }
    }
    let status = child
        .wait()
        .await
        .map_err(|e| fail(format!("waiting for git diff failed: {e}")))?;
    let stderr = err_task.await.unwrap_or_default();
    if !status.success() {
        return Err(fail(format!(
            "git diff {base}...{head} failed: {}",
            String::from_utf8_lossy(&stderr).trim()
        )));
    }
    if total > cap {
        return Err(DiffError::TooLarge(total));
    }
    Ok(String::from_utf8_lossy(&kept).into_owned())
}

pub(crate) fn clean_path(raw: &str) -> Option<String> {
    let p = raw.split('\t').next().unwrap_or(raw).trim_end();
    let p = p
        .strip_prefix('"')
        .and_then(|p| p.strip_suffix('"'))
        .unwrap_or(p);
    if p == "/dev/null" {
        return None;
    }
    let p = p
        .strip_prefix("a/")
        .or_else(|| p.strip_prefix("b/"))
        .unwrap_or(p);
    Some(p.to_string())
}

/// Parses `a[,b] +c[,d] @@` after the leading `@@ -`.
fn parse_hunk_header(rest: &str) -> Option<(u32, u32, u32, u32)> {
    let (old, rest) = rest.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let range = |s: &str| -> Option<(u32, u32)> {
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let (a, b) = range(old)?;
    let (c, d) = range(new)?;
    Some((a, b, c, d))
}

/// GitHub's review API takes the new path for both sides, so a renamed file's old-side lines
/// count under both names.
fn insert_left(info: &mut DiffInfo, old: Option<&String>, new: Option<&String>, line: u32) {
    for p in old.into_iter().chain(new) {
        info.valid.insert((p.clone(), Side::Left, line));
    }
}

#[cfg(test)]
pub fn parse_diff(diff: &str) -> DiffInfo {
    walk(diff, None)
}

/// The diff with each hunk line prefixed by its old- and new-file line numbers and a `│`
/// (blank where the line has none), so the agent never counts lines itself. Header lines are
/// unchanged. Also returns what [`parse_diff`] does.
pub fn number_diff(diff: &str) -> (String, DiffInfo) {
    let mut out = String::with_capacity(diff.len() + diff.len() / 2);
    let info = walk(diff, Some(&mut out));
    (out, info)
}

fn number_line(out: &mut String, old: Option<u32>, new: Option<u32>, line: &str) {
    use std::fmt::Write as _;
    let col = |n: Option<u32>| n.map_or_else(String::new, |n| n.to_string());
    let _ = writeln!(out, "{:>6} {:>6} \u{2502}{line}", col(old), col(new));
}

fn walk(diff: &str, mut numbered: Option<&mut String>) -> DiffInfo {
    let mut info = DiffInfo::default();
    let mut old_path: Option<String> = None;
    let mut new_path: Option<String> = None;
    // Position and remaining line counts of the hunk being read.
    let (mut old_line, mut new_line) = (0u32, 0u32);
    let (mut old_left, mut new_left) = (0u32, 0u32);
    let mut file_recorded = false;
    for line in diff.lines() {
        if old_left > 0 || new_left > 0 {
            // Inside a hunk, so "--- x" is a removed line, not a header.
            match line.as_bytes().first() {
                Some(b'+') => {
                    if let Some(out) = numbered.as_deref_mut() {
                        number_line(out, None, Some(new_line), line);
                    }
                    if let Some(p) = &new_path {
                        info.valid.insert((p.clone(), Side::Right, new_line));
                    }
                    new_line += 1;
                    new_left = new_left.saturating_sub(1);
                }
                Some(b'-') => {
                    if let Some(out) = numbered.as_deref_mut() {
                        number_line(out, Some(old_line), None, line);
                    }
                    insert_left(&mut info, old_path.as_ref(), new_path.as_ref(), old_line);
                    old_line += 1;
                    old_left = old_left.saturating_sub(1);
                }
                Some(b'\\') => {
                    if let Some(out) = numbered.as_deref_mut() {
                        number_line(out, None, None, line);
                    }
                }
                _ => {
                    if let Some(out) = numbered.as_deref_mut() {
                        number_line(out, Some(old_line), Some(new_line), line);
                    }
                    // Context line (an empty line is a context line whose space was trimmed).
                    insert_left(&mut info, old_path.as_ref(), new_path.as_ref(), old_line);
                    if let Some(p) = &new_path {
                        info.valid.insert((p.clone(), Side::Right, new_line));
                    }
                    old_line += 1;
                    new_line += 1;
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                }
            }
            continue;
        }
        if let Some(out) = numbered.as_deref_mut() {
            out.push_str(line);
            out.push('\n');
        }
        if line.starts_with("diff --git ") {
            old_path = None;
            new_path = None;
            file_recorded = false;
        } else if let Some(p) = line.strip_prefix("--- ") {
            old_path = clean_path(p);
        } else if let Some(p) = line.strip_prefix("+++ ") {
            new_path = clean_path(p);
        } else if let Some(p) = line.strip_prefix("rename from ") {
            old_path = clean_path(p);
        } else if let Some(p) = line.strip_prefix("rename to ") {
            new_path = clean_path(p);
        } else if let Some(h) = line.strip_prefix("@@ -")
            && let Some((a, b, c, d)) = parse_hunk_header(h)
        {
            (old_line, old_left, new_line, new_left) = (a, b, c, d);
            if !file_recorded {
                file_recorded = true;
                if let Some(p) = new_path.clone().or_else(|| old_path.clone()) {
                    info.files.push(p);
                }
            }
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(i: &DiffInfo, p: &str, s: Side, l: u32) -> bool {
        i.contains(p, s, l)
    }

    #[test]
    fn modified_file_with_two_hunks() {
        let d = "diff --git a/x.rs b/x.rs\nindex 1..2 100644\n--- a/x.rs\n+++ b/x.rs\n\
@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -10,2 +10,3 @@ fn f()\n j\n+new\n k\n";
        let i = parse_diff(d);
        assert_eq!(i.files, ["x.rs"]);
        for l in 1..=3 {
            assert!(has(&i, "x.rs", Side::Right, l));
            assert!(has(&i, "x.rs", Side::Left, l));
        }
        assert!(has(&i, "x.rs", Side::Right, 11));
        assert!(has(&i, "x.rs", Side::Right, 12));
        assert!(!has(&i, "x.rs", Side::Left, 12));
        assert!(!has(&i, "x.rs", Side::Right, 4));
        assert!(!has(&i, "x.rs", Side::Right, 9));
    }

    #[test]
    fn numbered_diff_gives_each_hunk_line_its_file_line_numbers() {
        let d = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n\
@@ -10,3 +10,3 @@ fn f()\n a\n-b\n+B\n c\n\\ No newline at end of file\n";
        let (text, info) = number_diff(d);
        assert_eq!(info, parse_diff(d));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[3], "@@ -10,3 +10,3 @@ fn f()");
        assert_eq!(lines[4], "    10     10 \u{2502} a");
        assert_eq!(lines[5], "    11        \u{2502}-b");
        assert_eq!(lines[6], "           11 \u{2502}+B");
        assert_eq!(lines[7], "    12     12 \u{2502} c");
        // After the hunk's last line, so it stays a header-like line.
        assert_eq!(lines[8], "\\ No newline at end of file");
        assert_eq!(lines[0], "diff --git a/x.rs b/x.rs");
    }

    #[test]
    fn new_file_is_right_only() {
        let d = "diff --git a/n.txt b/n.txt\nnew file mode 100644\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n";
        let i = parse_diff(d);
        assert_eq!(i.files, ["n.txt"]);
        assert!(has(&i, "n.txt", Side::Right, 1) && has(&i, "n.txt", Side::Right, 2));
        assert!(!has(&i, "n.txt", Side::Right, 3));
        assert!(!has(&i, "n.txt", Side::Left, 1));
    }

    #[test]
    fn deleted_file_is_left_only() {
        let d = "diff --git a/d.txt b/d.txt\ndeleted file mode 100644\n--- a/d.txt\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-one\n-two\n";
        let i = parse_diff(d);
        assert_eq!(i.files, ["d.txt"]);
        assert!(has(&i, "d.txt", Side::Left, 2));
        assert!(!has(&i, "d.txt", Side::Right, 1));
    }

    #[test]
    fn rename_with_edit_uses_each_path_per_side() {
        let d = "diff --git a/old.rs b/new.rs\nsimilarity index 80%\nrename from old.rs\nrename to new.rs\n--- a/old.rs\n+++ b/new.rs\n@@ -1,2 +1,2 @@\n-x\n+y\n z\n";
        let i = parse_diff(d);
        assert_eq!(i.files, ["new.rs"]);
        assert!(has(&i, "old.rs", Side::Left, 1));
        // GitHub takes the new path for both sides.
        assert!(has(&i, "new.rs", Side::Left, 1));
        assert!(has(&i, "new.rs", Side::Right, 1));
        assert!(has(&i, "new.rs", Side::Right, 2));
        assert!(!has(&i, "new.rs", Side::Left, 3));
        assert!(!has(&i, "old.rs", Side::Right, 1));
    }

    #[test]
    fn pure_rename_and_binary_have_no_lines() {
        let d = "diff --git a/a b/b\nsimilarity index 100%\nrename from a\nrename to b\ndiff --git a/i.png b/i.png\nBinary files a/i.png and b/i.png differ\n";
        let i = parse_diff(d);
        assert!(i.valid.is_empty());
        assert_eq!(i.files.len(), 0);
    }

    #[test]
    fn no_newline_marker_does_not_shift_lines() {
        let d = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n\\ No newline at end of file\n";
        let i = parse_diff(d);
        assert!(has(&i, "f", Side::Right, 2));
        assert!(has(&i, "f", Side::Left, 2));
        assert!(!has(&i, "f", Side::Right, 3));
        assert!(!has(&i, "f", Side::Left, 3));
    }

    #[test]
    fn removed_line_that_looks_like_a_header_is_not_a_header() {
        // The removed line is "-- x" so the diff line is "--- x".
        let d =
            "diff --git a/s.sql b/s.sql\n--- a/s.sql\n+++ b/s.sql\n@@ -1,2 +1,1 @@\n--- x\n y\n";
        let i = parse_diff(d);
        assert!(has(&i, "s.sql", Side::Left, 1));
        assert!(has(&i, "s.sql", Side::Left, 2));
        assert!(has(&i, "s.sql", Side::Right, 1));
        assert!(!has(&i, "x", Side::Left, 1));
    }

    #[test]
    fn default_hunk_counts_are_one() {
        let d = "diff --git a/o b/o\n--- a/o\n+++ b/o\n@@ -3 +3 @@\n-a\n+b\n";
        let i = parse_diff(d);
        assert!(has(&i, "o", Side::Left, 3) && has(&i, "o", Side::Right, 3));
    }
}
