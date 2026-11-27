//! Review guides read from a project's own clone (its registered root). Never from a pull
//! request checkout: a guide is trusted configuration, so it must come from the user.
//!
//! The file is read as it is on disk, whatever is checked out there: if the user has the
//! pull request itself checked out in their clone, the guide is the PR's version. vett's
//! own review worktrees and handoffs are refused (see [`FsGuides::new`]).

use std::fs;
use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::GuideFiles;
use vett_core::review::{GuideCandidate, MAX_GUIDE_BYTES, ReviewGuide};

/// Where agent definitions live; files whose name contains `review` are candidates.
const AGENTS_DIR: &str = ".claude/agents";
/// vett's own guide location.
const VETT_GUIDE: &str = ".vett/prompts/review.md";

/// [`GuideFiles`] on the local file system.
pub struct FsGuides {
    /// vett's own directories (canonical): no guide is read from under them, even when a
    /// project root contains them, since review worktrees and handoffs hold PR content.
    own: Vec<PathBuf>,
}

impl FsGuides {
    /// `own`: vett's data directory and any other directory of its own.
    pub fn new(own: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            own: own
                .into_iter()
                .map(|dir| fs::canonicalize(&dir).unwrap_or(dir))
                .collect(),
        }
    }
}

#[async_trait]
impl GuideFiles for FsGuides {
    async fn candidates(&self, root: &Path) -> Result<Vec<GuideCandidate>, PortError> {
        let (root, own) = (root.to_path_buf(), self.own.clone());
        blocking(move || candidates_except(&root, &own)).await
    }

    async fn read(&self, root: &Path, path: &str) -> Result<ReviewGuide, PortError> {
        let (root, path, own) = (root.to_path_buf(), path.to_string(), self.own.clone());
        blocking(move || read_except(&root, &path, &own)).await
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, PortError> + Send + 'static,
) -> Result<T, PortError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| PortError::internal(format!("review guide task failed: {e}")))?
}

fn invalid(message: String) -> PortError {
    PortError::new(PortErrorKind::Invalid, message)
}

fn canonical_root(root: &Path) -> Result<PathBuf, PortError> {
    fs::canonicalize(root).map_err(|e| {
        PortError::new(
            PortErrorKind::NotFound,
            format!(
                "the project directory {} is not readable: {e}",
                root.display()
            ),
        )
    })
}

#[cfg(test)]
fn candidates(root: &Path) -> Result<Vec<GuideCandidate>, PortError> {
    candidates_except(root, &[])
}

/// Guides under `root` (see [`GuideFiles::candidates`]). Files that would not pass
/// [`read_except`]'s checks (outside the root, too large, not regular) are left out.
fn candidates_except(root: &Path, own: &[PathBuf]) -> Result<Vec<GuideCandidate>, PortError> {
    let root = canonical_root(root)?;
    let mut names = Vec::new();
    if let Ok(entries) = fs::read_dir(root.join(AGENTS_DIR)) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let markdown = Path::new(name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md"));
            if markdown && name.to_ascii_lowercase().contains("review") {
                names.push(format!("{AGENTS_DIR}/{name}"));
            }
        }
    }
    names.push(VETT_GUIDE.to_string());
    let mut out: Vec<GuideCandidate> = names
        .iter()
        .filter_map(|name| locate(&root, name, own).ok())
        .map(|found| GuideCandidate {
            path: found.relative,
            size: found.size,
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out.dedup_by(|a, b| a.path == b.path);
    Ok(out)
}

/// A guide file that passed every check but reading it.
struct Located {
    canonical: PathBuf,
    /// Relative to the canonical root, `/`-separated.
    relative: String,
    size: u64,
    dev: u64,
    ino: u64,
}

/// Resolves `path` (relative to `root`, or absolute) and checks that it is a regular file
/// inside `root` (symlinks followed), not under any of `own`, of at most
/// [`MAX_GUIDE_BYTES`].
fn locate(root: &Path, path: &str, own: &[PathBuf]) -> Result<Located, PortError> {
    if path.trim().is_empty() {
        return Err(invalid("the review guide path is empty".to_string()));
    }
    let given = Path::new(path);
    let joined = if given.is_absolute() {
        given.to_path_buf()
    } else {
        root.join(given)
    };
    let canonical = fs::canonicalize(&joined).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            PortError::new(
                PortErrorKind::NotFound,
                format!("no review guide at `{path}` in {}", root.display()),
            )
        } else {
            invalid(format!("cannot open the review guide `{path}`: {e}"))
        }
    })?;
    let Ok(rest) = canonical.strip_prefix(root) else {
        return Err(invalid(format!(
            "the review guide `{path}` is outside the project ({} resolves to {})",
            root.display(),
            canonical.display()
        ))
        .with_hint("review guides must live in the project's own clone"));
    };
    if let Some(dir) = own.iter().find(|dir| canonical.starts_with(dir)) {
        return Err(invalid(format!(
            "the review guide `{path}` is in vett's own directory {} (it resolves to {})",
            dir.display(),
            canonical.display()
        ))
        .with_hint("review worktrees and handoffs hold pull request content, not guides"));
    }
    let relative = rest
        .components()
        .map(|c| match c {
            Component::Normal(part) => part.to_str().map(str::to_string),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .filter(|parts| !parts.is_empty())
        .ok_or_else(|| invalid(format!("the review guide path `{path}` is not usable")))?
        .join("/");
    let meta = fs::metadata(&canonical)
        .map_err(|e| invalid(format!("cannot open the review guide `{path}`: {e}")))?;
    if !meta.is_file() {
        return Err(invalid(format!(
            "the review guide `{path}` is not a regular file"
        )));
    }
    if meta.len() > MAX_GUIDE_BYTES {
        return Err(too_large(path, meta.len()));
    }
    Ok(Located {
        canonical,
        relative,
        size: meta.len(),
        dev: meta.dev(),
        ino: meta.ino(),
    })
}

fn too_large(path: &str, size: u64) -> PortError {
    invalid(format!(
        "the review guide `{path}` is {size} bytes; review guides may be at most {} KiB",
        MAX_GUIDE_BYTES / 1024
    ))
}

#[cfg(test)]
fn read(root: &Path, path: &str) -> Result<ReviewGuide, PortError> {
    read_except(root, path, &[])
}

/// Reads the guide at `path` (see [`GuideFiles::read`]), not from under any of `own`.
fn read_except(root: &Path, path: &str, own: &[PathBuf]) -> Result<ReviewGuide, PortError> {
    let root = canonical_root(root)?;
    let found = locate(&root, path, own)?;
    let file = fs::File::open(&found.canonical)
        .map_err(|e| invalid(format!("cannot open the review guide `{path}`: {e}")))?;
    // The file checked must be the file read.
    let meta = file
        .metadata()
        .map_err(|e| invalid(format!("cannot read the review guide `{path}`: {e}")))?;
    if !meta.is_file() || meta.dev() != found.dev || meta.ino() != found.ino {
        return Err(invalid(format!(
            "the review guide `{path}` changed while it was read; try again"
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_GUIDE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| invalid(format!("cannot read the review guide `{path}`: {e}")))?;
    if bytes.len() as u64 > MAX_GUIDE_BYTES {
        return Err(too_large(path, bytes.len() as u64));
    }
    let content = String::from_utf8(bytes)
        .map_err(|_| invalid(format!("the review guide `{path}` is not valid UTF-8 text")))?;
    Ok(ReviewGuide {
        path: found.relative,
        content,
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn project() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap().join("repo");
        fs::create_dir_all(root.join(".claude/agents")).unwrap();
        (dir, root)
    }

    fn write(root: &Path, path: &str, text: &[u8]) {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    #[test]
    fn reads_a_guide_by_relative_or_absolute_path() {
        let (_dir, root) = project();
        write(&root, ".claude/agents/pr-reviewer.md", b"# Standards\n");
        let guide = read(&root, ".claude/agents/pr-reviewer.md").unwrap();
        assert_eq!(guide.path, ".claude/agents/pr-reviewer.md");
        assert_eq!(guide.content, "# Standards\n");
        let abs = root.join(".claude/agents/pr-reviewer.md");
        assert_eq!(read(&root, abs.to_str().unwrap()).unwrap(), guide);
        assert_eq!(
            read(&root, "./.claude/agents/../agents/pr-reviewer.md").unwrap(),
            guide
        );
    }

    #[test]
    fn a_missing_guide_is_not_found() {
        let (_dir, root) = project();
        let e = read(&root, "nope.md").unwrap_err();
        assert_eq!(e.kind, PortErrorKind::NotFound, "{e}");
    }

    #[test]
    fn paths_escaping_the_root_are_invalid() {
        let (dir, root) = project();
        let outside = dir.path().join("secret.md");
        fs::write(&outside, "secret").unwrap();
        let e = read(&root, "../secret.md").unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid, "{e}");
        assert!(e.message.contains("outside the project"), "{e}");
        let e = read(&root, outside.to_str().unwrap()).unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid, "{e}");

        // A symlink inside the root that points outside it.
        symlink(&outside, root.join(".claude/agents/review.md")).unwrap();
        let e = read(&root, ".claude/agents/review.md").unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid, "{e}");
        assert_eq!(candidates(&root).unwrap(), vec![]);

        // A symlinked directory that leads outside.
        symlink(dir.path(), root.join("up")).unwrap();
        let e = read(&root, "up/secret.md").unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid, "{e}");
    }

    #[test]
    fn a_symlink_inside_the_root_is_followed() {
        let (_dir, root) = project();
        write(&root, "docs/review.md", b"guide");
        symlink(
            root.join("docs/review.md"),
            root.join(".claude/agents/review.md"),
        )
        .unwrap();
        let guide = read(&root, ".claude/agents/review.md").unwrap();
        assert_eq!(guide.path, "docs/review.md");
        assert_eq!(guide.content, "guide");
    }

    #[test]
    fn directories_large_files_and_binary_files_are_invalid() {
        let (_dir, root) = project();
        let e = read(&root, ".claude").unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid, "{e}");
        assert!(e.message.contains("not a regular file"), "{e}");

        let limit = usize::try_from(MAX_GUIDE_BYTES).unwrap();
        write(&root, "ok.md", &vec![b'a'; limit]);
        assert_eq!(read(&root, "ok.md").unwrap().size(), MAX_GUIDE_BYTES);
        write(&root, "big.md", &vec![b'a'; limit + 1]);
        let e = read(&root, "big.md").unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid, "{e}");
        assert!(e.message.contains("256 KiB"), "{e}");

        write(&root, "bin.md", b"ok \xff\xfe");
        let e = read(&root, "bin.md").unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid, "{e}");
        assert!(e.message.contains("UTF-8"), "{e}");

        let e = read(&root, " ").unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid, "{e}");
    }

    #[test]
    fn candidates_are_review_agents_and_the_vett_guide() {
        let (_dir, root) = project();
        write(&root, ".claude/agents/pr-reviewer.md", b"12345");
        write(&root, ".claude/agents/Code-REVIEW.MD", b"1");
        write(&root, ".claude/agents/planner.md", b"no");
        write(&root, ".claude/agents/review-notes.txt", b"no");
        write(&root, ".claude/agents/nested/review.md", b"no");
        fs::create_dir_all(root.join(".claude/agents/review-dir.md")).unwrap();
        write(&root, ".vett/prompts/review.md", b"vett");
        write(&root, "REVIEW.md", b"not a candidate");
        let found = candidates(&root).unwrap();
        let paths: Vec<(&str, u64)> = found.iter().map(|c| (c.path.as_str(), c.size)).collect();
        assert_eq!(
            paths,
            vec![
                (".claude/agents/Code-REVIEW.MD", 1),
                (".claude/agents/pr-reviewer.md", 5),
                (".vett/prompts/review.md", 4),
            ]
        );
    }

    #[test]
    fn guides_under_trds_own_directories_are_invalid_even_inside_the_project() {
        let (_dir, root) = project();
        // A project whose root contains vett's data directory (say, a dotfiles repo).
        let data = root.join(".local/share/vett");
        write(&data, "reviews/0192/input/review.md", b"PR content");
        write(
            &data,
            "reviews/0192/work/.claude/agents/review.md",
            b"PR content",
        );
        write(&root, ".claude/agents/pr-reviewer.md", b"ok");
        let guides = FsGuides::new([data.clone()]);
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for path in [
            ".local/share/vett/reviews/0192/input/review.md",
            &data
                .join("reviews/0192/work/.claude/agents/review.md")
                .display()
                .to_string(),
        ] {
            let e = rt.block_on(guides.read(&root, path)).unwrap_err();
            assert_eq!(e.kind, PortErrorKind::Invalid, "{e}");
            assert!(e.message.contains("vett's own directory"), "{e}");
        }
        // A symlink into it from a candidate location is refused too.
        symlink(
            data.join("reviews/0192/input/review.md"),
            root.join(".claude/agents/review.md"),
        )
        .unwrap();
        let e = rt
            .block_on(guides.read(&root, ".claude/agents/review.md"))
            .unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid, "{e}");
        let found = rt.block_on(guides.candidates(&root)).unwrap();
        assert_eq!(
            found.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
            vec![".claude/agents/pr-reviewer.md"]
        );
        assert_eq!(
            rt.block_on(guides.read(&root, ".claude/agents/pr-reviewer.md"))
                .unwrap()
                .content,
            "ok"
        );
    }

    #[test]
    fn a_project_without_guides_has_no_candidates() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(candidates(dir.path()).unwrap(), vec![]);
        let e = candidates(&dir.path().join("gone")).unwrap_err();
        assert_eq!(e.kind, PortErrorKind::NotFound);
    }
}
