//! Disk usage of worktrees and their build output. Blocking filesystem walks; callers run
//! them on a blocking thread.

use std::path::Path;

/// The directory build output goes to (cargo's `target/`). vett only deletes it when it
/// carries cargo's `CACHEDIR.TAG`, so a tracked or hand-made `target/` is never touched.
pub const BUILD_DIR: &str = "target";
const CACHEDIR_TAG: &str = "CACHEDIR.TAG";

/// Bytes a worktree takes: everything, and the part in its build directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sizes {
    pub total: u64,
    pub build: u64,
}

/// Bytes on disk of one file (allocated blocks on Unix, the length elsewhere).
fn file_bytes(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks().saturating_mul(512)
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

/// Bytes under `path`, never following symlinks. Entries that cannot be read count as 0.
pub fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&dir) else {
            continue;
        };
        total = total.saturating_add(file_bytes(&meta));
        if !meta.is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            stack.push(entry.path());
        }
    }
    total
}

/// The sizes of the worktree at `root`.
pub fn sizes(root: &Path) -> Sizes {
    let build = build_dir(root).map_or(0, |b| dir_size(&b));
    Sizes {
        total: dir_size(root),
        build,
    }
}

/// The worktree's build directory, when it exists and is cargo's (has `CACHEDIR.TAG`).
pub fn build_dir(root: &Path) -> Option<std::path::PathBuf> {
    let dir = root.join(BUILD_DIR);
    let meta = std::fs::symlink_metadata(&dir).ok()?;
    (meta.is_dir() && dir.join(CACHEDIR_TAG).is_file()).then_some(dir)
}

/// The [`Disk`](crate::ports::Disk) port done in place, blocking the caller.
#[derive(Debug, Clone, Copy, Default)]
pub struct InlineDisk;

#[async_trait::async_trait]
impl crate::ports::Disk for InlineDisk {
    async fn dir_size(&self, path: &Path) -> u64 {
        dir_size(path)
    }
    async fn sizes(&self, root: &Path) -> Sizes {
        sizes(root)
    }
    async fn build_dir(&self, root: &Path) -> Option<std::path::PathBuf> {
        build_dir(root)
    }
    async fn remove_dir_all(&self, path: &Path) -> Result<(), crate::error::PortError> {
        std::fs::remove_dir_all(path).map_err(|e| {
            crate::error::PortError::internal(format!("cannot remove {}: {e}", path.display()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_count_build_only_with_cachedir_tag() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), vec![1u8; 10_000]).unwrap();
        std::fs::create_dir(dir.path().join("target")).unwrap();
        std::fs::write(dir.path().join("target/big"), vec![1u8; 50_000]).unwrap();
        let untagged = sizes(dir.path());
        assert_eq!(untagged.build, 0, "no CACHEDIR.TAG: not build output");
        assert!(untagged.total >= 60_000);
        std::fs::write(dir.path().join("target/CACHEDIR.TAG"), "Signature").unwrap();
        let tagged = sizes(dir.path());
        assert!(tagged.build >= 50_000);
        assert!(tagged.total >= tagged.build);
    }
}
