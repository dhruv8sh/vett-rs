//! A small glob matcher (`*`, `**`, `?`, `{a,b}`, `\` escapes) over `/`-separated relative
//! paths, and a bounded walk of a project tree with it.
//!
//! `*` and `?` never cross `/`; `**` as a whole segment matches any number of segments
//! (zero included). Braces are expanded first (nesting allowed, at most
//! [`MAX_ALTERNATIVES`] patterns), so an alternative may contain `/` or wildcards.

use std::path::{Path, PathBuf};

/// The most patterns brace expansion may produce.
pub const MAX_ALTERNATIVES: usize = 64;
/// How deep a walk descends below a project root.
pub const MAX_DEPTH: usize = 32;
/// The most directory entries one walk looks at.
pub const MAX_VISITED: usize = 200_000;
/// Directories never descended into.
pub const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules"];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Lit(char),
    /// `?`
    One,
    /// `*`
    Any,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    /// `**`
    Deep,
    Toks(Vec<Tok>),
}

/// A compiled glob: one or more brace-free alternatives.
#[derive(Debug, Clone)]
pub struct Glob {
    alts: Vec<Vec<Seg>>,
}

impl Glob {
    /// Compiles `pattern`. It must be relative and free of `..` segments.
    pub fn new(pattern: &str) -> Result<Glob, String> {
        if pattern.is_empty() {
            return Err("the pattern is empty".into());
        }
        if pattern.starts_with('/') {
            return Err("the pattern must be relative to the project root".into());
        }
        let mut alts = Vec::new();
        for p in expand_braces(pattern)? {
            let segs = p
                .split('/')
                .filter(|s| !s.is_empty() && *s != ".")
                .map(|s| {
                    if s == ".." {
                        Err("`..` is not allowed in a pattern".to_string())
                    } else if s == "**" {
                        Ok(Seg::Deep)
                    } else {
                        Ok(Seg::Toks(tokens(s)))
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut out: Vec<Seg> = Vec::with_capacity(segs.len());
            for s in segs {
                // `**/**` is `**`.
                if !(s == Seg::Deep && out.last() == Some(&Seg::Deep)) {
                    out.push(s);
                }
            }
            if out.is_empty() {
                return Err("the pattern matches nothing".into());
            }
            alts.push(out);
        }
        Ok(Glob { alts })
    }

    /// Whether the relative path `path` (`/`-separated) matches.
    pub fn matches(&self, path: &str) -> bool {
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        self.alts.iter().any(|a| match_segs(a, &parts))
    }

    /// Whether something below the directory `dir` (relative, `/`-separated) could match:
    /// the walk skips directories for which this is false.
    pub fn could_match_below(&self, dir: &str) -> bool {
        let parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
        self.alts.iter().any(|a| prefix_ok(a, &parts))
    }
}

fn tokens(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '*' => {
                if out.last() == Some(&Tok::Any) {
                    continue;
                }
                Tok::Any
            }
            '?' => Tok::One,
            '\\' => Tok::Lit(chars.next().unwrap_or('\\')),
            c => Tok::Lit(c),
        });
    }
    out
}

/// Expands `{a,b}` groups (nested allowed, `\{` escaped) into patterns without braces or `**` segments. Escapes
/// other than of braces and commas are kept for [`tokens`].
fn expand_braces(p: &str) -> Result<Vec<String>, String> {
    let chars: Vec<char> = p.chars().collect();
    // Find the first top-level `{` and its matching `}`.
    let mut i = 0;
    let mut open = None;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '{' => {
                open = Some(i);
                break;
            }
            '}' => return Err("unbalanced `}` in pattern".into()),
            _ => {}
        }
        i += 1;
    }
    let Some(open) = open else {
        return Ok(vec![p.to_string()]);
    };
    let mut depth = 0usize;
    let mut close = None;
    let mut commas = Vec::new();
    let mut j = open;
    while j < chars.len() {
        match chars[j] {
            '\\' => j += 1,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(j);
                    break;
                }
            }
            ',' if depth == 1 => commas.push(j),
            _ => {}
        }
        j += 1;
    }
    let close = close.ok_or("unbalanced `{` in pattern")?;
    let prefix: String = chars[..open].iter().collect();
    let suffix: String = chars[close + 1..].iter().collect();
    let mut bounds = vec![open];
    bounds.extend(&commas);
    bounds.push(close);
    let mut out = Vec::new();
    for w in bounds.windows(2) {
        let alt: String = chars[w[0] + 1..w[1]].iter().collect();
        for rest in expand_braces(&format!("{prefix}{alt}{suffix}"))? {
            if out.len() >= MAX_ALTERNATIVES {
                return Err(format!(
                    "the pattern expands to more than {MAX_ALTERNATIVES} alternatives"
                ));
            }
            out.push(rest);
        }
    }
    Ok(out)
}

fn match_toks(t: &[Tok], s: &[char]) -> bool {
    // Iterative wildcard match with one backtrack point (the last `*`).
    let (mut ti, mut si) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        match t.get(ti) {
            Some(Tok::Any) => {
                star = Some((ti, si));
                ti += 1;
            }
            Some(Tok::One) => {
                ti += 1;
                si += 1;
            }
            Some(Tok::Lit(c)) if *c == s[si] => {
                ti += 1;
                si += 1;
            }
            _ => match star {
                Some((st, ss)) => {
                    ti = st + 1;
                    si = ss + 1;
                    star = Some((st, ss + 1));
                }
                None => return false,
            },
        }
    }
    t[ti..].iter().all(|x| *x == Tok::Any)
}

fn seg_matches(t: &[Tok], s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    match_toks(t, &chars)
}

fn match_segs(pat: &[Seg], parts: &[&str]) -> bool {
    match pat.split_first() {
        None => parts.is_empty(),
        Some((Seg::Deep, rest)) => (0..=parts.len()).any(|k| match_segs(rest, &parts[k..])),
        Some((Seg::Toks(t), rest)) => parts
            .split_first()
            .is_some_and(|(p, more)| seg_matches(t, p) && match_segs(rest, more)),
    }
}

/// Whether the directory `parts` could be a proper prefix of a match.
fn prefix_ok(pat: &[Seg], parts: &[&str]) -> bool {
    match (pat.split_first(), parts.split_first()) {
        (_, None) => !pat.is_empty(),
        (None, Some(_)) => false,
        (Some((Seg::Deep, _)), Some(_)) => true,
        (Some((Seg::Toks(t), rest)), Some((p, more))) => seg_matches(t, p) && prefix_ok(rest, more),
    }
}

/// One file or directory a walk matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    /// `/`-separated, relative to the root.
    pub relative: String,
}

/// Why a walk stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Walked {
    pub truncated: bool,
}

/// Walks `root` (not following symlinks) and pushes up to `max` matches into `out`.
/// Skips [`SKIP_DIRS`], stops at [`MAX_DEPTH`] and after [`MAX_VISITED`] entries.
pub fn walk(root: &Path, glob: &Glob, max: usize, out: &mut Vec<Hit>) -> Walked {
    let from = out.len();
    let w = walk_unsorted(root, glob, max, out);
    out[from..].sort_by(|a, b| a.relative.cmp(&b.relative));
    w
}

fn walk_unsorted(root: &Path, glob: &Glob, max: usize, out: &mut Vec<Hit>) -> Walked {
    let mut visited = 0usize;
    let mut stack: Vec<(PathBuf, String, usize)> = vec![(root.to_path_buf(), String::new(), 0)];
    while let Some((dir, rel, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
        // Reverse name order on the stack gives a sorted, depth-first result.
        entries.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
        let mut subdirs = Vec::new();
        for e in entries {
            visited += 1;
            if visited > MAX_VISITED {
                return Walked { truncated: true };
            }
            let Some(name) = e.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let child_rel = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if glob.matches(&child_rel) {
                if out.len() >= max {
                    return Walked { truncated: true };
                }
                out.push(Hit {
                    path: e.path(),
                    relative: child_rel.clone(),
                });
            }
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            if is_dir
                && depth + 1 < MAX_DEPTH
                && !SKIP_DIRS.contains(&name.as_str())
                && glob.could_match_below(&child_rel)
            {
                subdirs.push((e.path(), child_rel, depth + 1));
            }
        }
        // Visit subdirectories in name order after this level's own matches.
        stack.extend(subdirs);
    }
    Walked { truncated: false }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, path: &str) -> bool {
        Glob::new(p).unwrap().matches(path)
    }

    #[test]
    fn stars_and_questions() {
        assert!(m("*.rs", "lib.rs"));
        assert!(!m("*.rs", "src/lib.rs"), "`*` does not cross `/`");
        assert!(m("src/*.rs", "src/lib.rs"));
        assert!(m("?ib.rs", "lib.rs"));
        assert!(!m("?ib.rs", "ib.rs"));
        assert!(m("*", "anything"));
        assert!(m("a*b*c", "aXXbYYc"));
        assert!(!m("a*b*c", "aXXbYY"));
        assert!(m("*.tar.*", "x.tar.gz"));
        assert!(m("ü*", "über"));
    }

    #[test]
    fn double_star() {
        assert!(m("**/Cargo.toml", "Cargo.toml"));
        assert!(m("**/Cargo.toml", "crates/a/Cargo.toml"));
        assert!(!m("**/Cargo.toml", "crates/a/Cargo.lock"));
        assert!(m("crates/**", "crates/a/b"));
        assert!(m("a/**/b", "a/b"));
        assert!(m("a/**/b", "a/x/y/b"));
        assert!(!m("a/**/b", "a/x/y/c"));
        assert!(m("**/**/x", "x"));
        assert!(m("**", "a/b/c"));
    }

    #[test]
    fn braces() {
        assert!(m("*.{rs,toml}", "a.rs"));
        assert!(m("*.{rs,toml}", "a.toml"));
        assert!(!m("*.{rs,toml}", "a.md"));
        assert!(m("{src,tests}/**/*.rs", "tests/x/y.rs"));
        assert!(m("a{b,c{d,e}}f", "acef"));
        assert!(m("a{,x}b", "ab"));
        assert!(m("{a/b,c}", "a/b"));
        assert!(Glob::new("a{b").is_err());
        assert!(Glob::new("a}b").is_err());
        let many = "{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}";
        assert!(Glob::new(many).is_err(), "128 alternatives is too many");
    }

    #[test]
    fn escapes() {
        assert!(m(r"\*.rs", "*.rs"));
        assert!(!m(r"\*.rs", "a.rs"));
        assert!(m(r"a\{b\}", "a{b}"));
        assert!(m(r"a\?", "a?"));
        assert!(!m(r"a\?", "ab"));
    }

    #[test]
    fn bad_patterns() {
        assert!(Glob::new("").is_err());
        assert!(Glob::new("/etc/*").is_err());
        assert!(Glob::new("../*").is_err());
        assert!(Glob::new("a/../b").is_err());
        assert!(Glob::new("./").is_err());
    }

    #[test]
    fn prefixes_prune() {
        let g = Glob::new("crates/*/Cargo.toml").unwrap();
        assert!(g.could_match_below(""));
        assert!(g.could_match_below("crates"));
        assert!(g.could_match_below("crates/a"));
        assert!(!g.could_match_below("crates/a/src"));
        assert!(!g.could_match_below("docs"));
        assert!(Glob::new("**/x").unwrap().could_match_below("a/b/c"));
    }

    /// A naive reference matcher: recursive over chars, `/`-aware. Agrees with [`Glob`] on
    /// patterns without braces or `**` segments.
    fn reference(p: &[char], s: &[char]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some('*') => (0..=s.len())
                .take_while(|&i| i == 0 || s[i - 1] != '/')
                .any(|i| reference(&p[1..], &s[i..])),
            Some('?') => s.first().is_some_and(|c| *c != '/') && reference(&p[1..], &s[1..]),
            Some(c) => s.first() == Some(c) && reference(&p[1..], &s[1..]),
        }
    }

    #[test]
    fn agrees_with_a_reference_matcher() {
        // Exhaustive over a small alphabet: patterns and paths up to a few symbols.
        let patterns = [
            "a", "*", "?", "a*", "*a", "a?b", "*/a", "a/*", "*/*", "?/?", "a*b", "*a*", "**a",
            "a/b", "*/?/*", "??",
        ];
        let alphabet = ['a', 'b', '/'];
        let mut paths = vec![String::new()];
        for _ in 0..5 {
            let mut next = Vec::new();
            for p in &paths {
                for c in alphabet {
                    next.push(format!("{p}{c}"));
                }
            }
            paths.extend(next);
            paths.sort();
            paths.dedup();
        }
        // Only well-formed paths: no empty segments.
        let paths: Vec<_> = paths
            .into_iter()
            .filter(|p| !p.is_empty() && p.split('/').all(|s| !s.is_empty()))
            .collect();
        for pat in patterns {
            let g = Glob::new(pat).unwrap();
            let pc: Vec<char> = pat.chars().collect();
            for path in &paths {
                let sc: Vec<char> = path.chars().collect();
                assert_eq!(
                    g.matches(path),
                    reference(&pc, &sc),
                    "pattern `{pat}` on `{path}`"
                );
            }
        }
    }

    #[test]
    fn walk_finds_skips_and_bounds() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        for d in ["crates/a/src", "crates/b", "target/debug", ".git", "docs"] {
            std::fs::create_dir_all(r.join(d)).unwrap();
        }
        for f in [
            "Cargo.toml",
            "crates/a/Cargo.toml",
            "crates/b/Cargo.toml",
            "target/debug/Cargo.toml",
            ".git/Cargo.toml",
            "crates/a/src/lib.rs",
        ] {
            std::fs::write(r.join(f), "").unwrap();
        }
        let g = Glob::new("**/Cargo.toml").unwrap();
        let mut out = Vec::new();
        let w = walk(r, &g, 100, &mut out);
        assert!(!w.truncated);
        let rels: Vec<_> = out.iter().map(|h| h.relative.as_str()).collect();
        assert_eq!(
            rels,
            ["Cargo.toml", "crates/a/Cargo.toml", "crates/b/Cargo.toml"]
        );
        let mut out = Vec::new();
        assert!(walk(r, &g, 2, &mut out).truncated);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn walk_does_not_follow_symlinks() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("root")).unwrap();
        std::fs::create_dir_all(t.path().join("elsewhere")).unwrap();
        std::fs::write(t.path().join("elsewhere/f.txt"), "").unwrap();
        std::os::unix::fs::symlink(t.path().join("elsewhere"), t.path().join("root/link")).unwrap();
        let mut out = Vec::new();
        walk(
            &t.path().join("root"),
            &Glob::new("**/*.txt").unwrap(),
            10,
            &mut out,
        );
        assert_eq!(out, Vec::<Hit>::new());
    }
}
