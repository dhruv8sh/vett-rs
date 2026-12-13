//! Replacing the vett binary: atomically (a rename next to it), keeping the replaced one for
//! `vett update --rollback`, and checking downloads against their checksums.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The binary kept for `--rollback`, and what it is.
pub struct Kept {
    pub binary: PathBuf,
    pub meta: PathBuf,
}

impl Kept {
    /// In `dir` (vett's `update` data directory).
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            binary: dir.join("vett.previous"),
            meta: dir.join("previous.json"),
        }
    }

    pub fn read(&self) -> Option<Previous> {
        let text = fs::read_to_string(&self.meta).ok()?;
        let prev: Previous = serde_json::from_str(&text).ok()?;
        self.binary.is_file().then_some(prev)
    }
}

/// What the kept binary is: its version, and where it was installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Previous {
    pub version: String,
    pub exe: PathBuf,
}

/// The lowercase hex SHA-256 of the file at `path`.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// The checksum in a `.sha256` file (`<hex>  <name>`, or the hex alone).
pub fn parse_sha256(text: &str) -> Option<String> {
    let hex = text.split_whitespace().next()?.to_ascii_lowercase();
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit())).then_some(hex)
}

/// Copies `from` to a new file next to `exe` and renames it over `exe`, so `exe` is always
/// either the old or the new binary.
fn replace_atomically(from: &Path, exe: &Path) -> io::Result<()> {
    let name = exe
        .file_name()
        .ok_or_else(|| io::Error::other("the binary has no file name"))?
        .to_string_lossy();
    let staged = exe.with_file_name(format!(".{name}.update-{}", std::process::id()));
    let _ = fs::remove_file(&staged);
    let result = (|| {
        fs::copy(from, &staged)?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
        fs::rename(&staged, exe)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

/// Replaces `exe` (version `current`) with `new`, keeping the replaced binary in `kept`.
/// On failure `exe` is left as it was.
pub fn install(new: &Path, exe: &Path, current: &str, kept: &Kept) -> io::Result<()> {
    keep(exe, current, kept)?;
    replace_atomically(new, exe)
}

/// Copies `exe` (version `current`) to `kept`.
pub fn keep(exe: &Path, current: &str, kept: &Kept) -> io::Result<()> {
    if let Some(dir) = kept.binary.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = kept.binary.with_extension("tmp");
    fs::copy(exe, &tmp)?;
    fs::rename(&tmp, &kept.binary)?;
    let meta = serde_json::to_vec_pretty(&Previous {
        version: current.to_string(),
        exe: exe.to_path_buf(),
    })
    .map_err(io::Error::other)?;
    fs::write(&kept.meta, meta)
}

/// Puts the kept binary back at `exe` (running `current`) and keeps the replaced one in its
/// place, so a second rollback undoes the first. Returns the version restored.
pub fn rollback(exe: &Path, current: &str, kept: &Kept) -> io::Result<String> {
    let prev = kept
        .read()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no previous version is kept"))?;
    let restore = kept.binary.with_extension("restore");
    fs::copy(&kept.binary, &restore)?;
    let result = keep(exe, current, kept).and_then(|()| replace_atomically(&restore, exe));
    let _ = fs::remove_file(&restore);
    result.map(|()| prev.version)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::write(path, text).unwrap();
    }

    #[test]
    fn checksums_parse_and_match() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a");
        write(&f, "hello\n");
        let sum = sha256_file(&f).unwrap();
        assert_eq!(
            sum,
            "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03"
        );
        assert_eq!(
            parse_sha256(&format!("{}  vett-rs.tar.xz\n", sum.to_uppercase())),
            Some(sum)
        );
        assert_eq!(parse_sha256("not a checksum"), None);
        assert_eq!(parse_sha256(""), None);
    }

    #[test]
    fn install_keeps_the_old_binary_and_rollback_swaps_back() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("bin/vett");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        write(&exe, "old");
        let new = dir.path().join("new");
        write(&new, "new");
        let kept = Kept::in_dir(&dir.path().join("update"));

        install(&new, &exe, "0.4.0", &kept).unwrap();
        assert_eq!(fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(
            fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(
            kept.read(),
            Some(Previous {
                version: "0.4.0".into(),
                exe: exe.clone()
            })
        );
        // Nothing staged is left next to the binary.
        assert_eq!(fs::read_dir(exe.parent().unwrap()).unwrap().count(), 1);

        assert_eq!(rollback(&exe, "0.4.1", &kept).unwrap(), "0.4.0");
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old");
        assert_eq!(kept.read().unwrap().version, "0.4.1");
        // Rolling back again undoes the rollback.
        assert_eq!(rollback(&exe, "0.4.0", &kept).unwrap(), "0.4.1");
        assert_eq!(fs::read_to_string(&exe).unwrap(), "new");
    }

    #[test]
    fn rollback_without_a_kept_binary_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("vett");
        write(&exe, "current");
        let kept = Kept::in_dir(&dir.path().join("update"));
        let err = rollback(&exe, "0.4.0", &kept).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert_eq!(fs::read_to_string(&exe).unwrap(), "current");
    }

    #[test]
    fn a_failed_install_leaves_the_binary() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("vett");
        write(&exe, "current");
        let kept = Kept::in_dir(&dir.path().join("update"));
        assert!(install(&dir.path().join("missing"), &exe, "0.4.0", &kept).is_err());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "current");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
