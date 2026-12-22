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
/// On failure `exe` and `kept` are left as they were.
pub fn install(new: &Path, exe: &Path, current: &str, kept: &Kept) -> io::Result<()> {
    let staged = stage(exe, current, kept)?;
    replace_atomically(new, exe)?;
    staged.commit_or_warn(kept);
    Ok(())
}

/// A copy of the current binary, waiting to become the kept one once it has been replaced.
/// Dropped without [`Staged::commit`], it is removed and the kept binary stays as it was.
pub struct Staged {
    binary: PathBuf,
    previous: Previous,
}

/// Copies `exe` (version `current`) next to the kept binary, leaving the kept one as it is.
pub fn stage(exe: &Path, current: &str, kept: &Kept) -> io::Result<Staged> {
    if let Some(dir) = kept.binary.parent() {
        fs::create_dir_all(dir)?;
    }
    let binary = kept.binary.with_extension("staged");
    let staged = Staged {
        binary,
        previous: Previous {
            version: current.to_string(),
            exe: exe.to_path_buf(),
        },
    };
    fs::copy(exe, &staged.binary)?;
    Ok(staged)
}

impl Staged {
    /// Makes the staged binary the kept one (call once `exe` was replaced).
    pub fn commit(self, kept: &Kept) -> io::Result<()> {
        let meta = serde_json::to_vec_pretty(&self.previous).map_err(io::Error::other)?;
        let meta_tmp = kept.meta.with_extension("tmp");
        fs::write(&meta_tmp, meta)?;
        fs::rename(&self.binary, &kept.binary)?;
        fs::rename(&meta_tmp, &kept.meta)
    }

    /// [`Staged::commit`], warning instead of failing: the binary was replaced already.
    pub fn commit_or_warn(self, kept: &Kept) {
        if let Err(e) = self.commit(kept) {
            eprintln!("vett: could not keep the replaced version for --rollback: {e}");
        }
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.binary);
    }
}

/// The first-party package binaries shipped beside `vett` start with this.
const PACKAGE_PREFIX: &str = "vett-pkg-";

fn package_binaries(dir: &Path) -> Vec<std::ffi::OsString> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name())
        // Not cargo's `.d` files or a staged copy.
        .filter(|n| {
            n.to_str()
                .is_some_and(|n| n.starts_with(PACKAGE_PREFIX) && !n.contains('.'))
        })
        .collect()
}

/// Where the package binaries of the kept version are.
pub fn kept_packages(kept: &Kept) -> PathBuf {
    kept.binary.with_file_name("previous-packages")
}

/// Copies the package binaries in `from` beside `exe`, keeping the ones they replace.
pub fn install_packages(from: &Path, exe: &Path, kept: &Kept) -> io::Result<()> {
    let Some(to) = exe.parent() else {
        return Ok(());
    };
    let names = package_binaries(from);
    // `from` may be the kept directory itself (a rollback): read it before writing there.
    let staging = kept.binary.with_file_name("packages.staged");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    for name in &names {
        if to.join(name).is_file() {
            fs::copy(to.join(name), staging.join(name))?;
        }
    }
    for name in &names {
        replace_atomically(&from.join(name), &to.join(name))?;
    }
    let previous = kept_packages(kept);
    let _ = fs::remove_dir_all(&previous);
    fs::rename(&staging, &previous)
}

/// Keeps the package binaries beside `exe` before something else replaces them.
pub fn keep_packages(exe: &Path, kept: &Kept) -> io::Result<()> {
    let Some(dir) = exe.parent() else {
        return Ok(());
    };
    let previous = kept_packages(kept);
    let _ = fs::remove_dir_all(&previous);
    fs::create_dir_all(&previous)?;
    for name in package_binaries(dir) {
        fs::copy(dir.join(&name), previous.join(&name))?;
    }
    Ok(())
}

/// Puts the kept binary back at `exe` (running `current`) and keeps the replaced one in its
/// place, so a second rollback undoes the first. Returns the version restored. On failure
/// `exe` and the kept binary are left as they were.
pub fn rollback(exe: &Path, current: &str, kept: &Kept) -> io::Result<String> {
    let prev = kept
        .read()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no previous version is kept"))?;
    let restore = kept.binary.with_extension("restore");
    fs::copy(&kept.binary, &restore)?;
    let result = stage(exe, current, kept).and_then(|staged| {
        replace_atomically(&restore, exe)?;
        staged.commit_or_warn(kept);
        Ok(())
    });
    let _ = fs::remove_file(&restore);
    result.map(|()| prev.version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_binaries_follow_vett_and_back() {
        let d = tempfile::tempdir().unwrap();
        let (new, bin, data) = (
            d.path().join("new"),
            d.path().join("bin"),
            d.path().join("data"),
        );
        for dir in [&new, &bin, &data] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(new.join("vett-pkg-a"), "new").unwrap();
        fs::write(new.join("vett-pkg-a.d"), "dep info").unwrap();
        fs::write(bin.join("vett-pkg-a"), "old").unwrap();
        let (exe, kept) = (bin.join("vett"), Kept::in_dir(&data));
        install_packages(&new, &exe, &kept).unwrap();
        assert_eq!(fs::read_to_string(bin.join("vett-pkg-a")).unwrap(), "new");
        assert!(!bin.join("vett-pkg-a.d").exists());
        install_packages(&kept_packages(&kept), &exe, &kept).unwrap();
        assert_eq!(fs::read_to_string(bin.join("vett-pkg-a")).unwrap(), "old");
    }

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

    /// Makes `dir` read-only for the test; `None` when that does not stop writes (root).
    fn read_only(dir: &Path) -> Option<()> {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
        let probe = dir.join(".probe");
        if fs::write(&probe, "").is_ok() {
            let _ = fs::remove_file(&probe);
            fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
            return None;
        }
        Some(())
    }

    #[test]
    fn a_failed_install_keeps_the_previous_rollback_point() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("vett");
        write(&exe, "v1");
        let kept = Kept::in_dir(&dir.path().join("update"));
        let new = dir.path().join("new");
        write(&new, "v2");
        install(&new, &exe, "0.4.0", &kept).unwrap();
        assert_eq!(kept.read().unwrap().version, "0.4.0");

        // The next update cannot write next to the binary.
        write(&new, "v3");
        if read_only(&bin).is_none() {
            return;
        }
        let failed = install(&new, &exe, "0.4.1", &kept);
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(failed.is_err());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "v2");
        assert_eq!(kept.read().unwrap().version, "0.4.0");
        assert_eq!(fs::read_to_string(&kept.binary).unwrap(), "v1");
        assert!(!kept.binary.with_extension("staged").exists());

        // A failed rollback keeps it too.
        read_only(&bin).unwrap();
        let failed = rollback(&exe, "0.4.1", &kept);
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(failed.is_err());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "v2");
        assert_eq!(kept.read().unwrap().version, "0.4.0");
        assert_eq!(fs::read_to_string(&kept.binary).unwrap(), "v1");
        assert_eq!(rollback(&exe, "0.4.1", &kept).unwrap(), "0.4.0");
        assert_eq!(fs::read_to_string(&exe).unwrap(), "v1");
    }
}
