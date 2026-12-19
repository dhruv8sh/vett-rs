//! Project trust. `vett trust` records the SHA-256 of a project's `.vett/` tree with the
//! capabilities and programs it grants. A project's packages load only while the tree still
//! hashes the same.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use vett_engine::Caps;

/// The directory inside a project that trust covers.
pub const PROJECT_DIR: &str = ".vett";

#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}: not a valid trust store: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("{0} has no .vett directory to trust")]
    NothingToTrust(PathBuf),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> TrustError + '_ {
    move |source| TrustError::Io {
        path: path.to_owned(),
        source,
    }
}

/// What was granted to one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustEntry {
    /// Hex SHA-256 of the `.vett/` tree when it was trusted.
    pub hash: String,
    /// Capabilities granted beyond the project ceiling.
    pub caps: Caps,
    /// Program names `vett.exec` may run for this project.
    #[serde(default)]
    pub exec: Vec<String>,
}

/// Whether a project's packages may load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustStatus {
    Trusted(TrustEntry),
    /// Never trusted.
    Untrusted,
    /// Trusted once, but the tree changed since.
    Changed {
        trusted: String,
        current: String,
    },
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    projects: BTreeMap<String, TrustEntry>,
}

/// Trust grants, persisted as JSON at a path of the caller's choosing.
#[derive(Debug)]
pub struct TrustStore {
    path: PathBuf,
    projects: BTreeMap<String, TrustEntry>,
}

impl TrustStore {
    /// Reads the store at `path`; a missing file is an empty store.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, TrustError> {
        let path = path.into();
        let projects = match std::fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice::<File>(&bytes)
                    .map_err(|source| TrustError::Parse {
                        path: path.clone(),
                        source,
                    })?
                    .projects
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(io(&path)(e)),
        };
        Ok(TrustStore { path, projects })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes the store atomically (temporary file, fsync, rename), readable only by the
    /// owner on unix.
    pub fn save(&self) -> Result<(), TrustError> {
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(dir).map_err(io(dir))?;
        let body = serde_json::to_vec_pretty(&File {
            version: 1,
            projects: self.projects.clone(),
        })
        .map_err(|source| TrustError::Parse {
            path: self.path.clone(),
            source,
        })?;
        let file_name = self
            .path
            .file_name()
            .map_or_else(|| "trust.json".into(), |n| n.to_string_lossy().into_owned());
        let tmp = dir.join(format!(".{file_name}.{}.tmp", std::process::id()));
        let res = (|| {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts.open(&tmp).map_err(io(&tmp))?;
            f.write_all(&body).map_err(io(&tmp))?;
            f.sync_all().map_err(io(&tmp))?;
            drop(f);
            std::fs::rename(&tmp, &self.path).map_err(io(&self.path))
        })();
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res
    }

    fn key(root: &Path) -> Result<String, TrustError> {
        Ok(root
            .canonicalize()
            .map_err(io(root))?
            .to_string_lossy()
            .into_owned())
    }

    /// Trusts `root` as it is now: hashes its `.vett/` tree and records the grant. Call
    /// [`TrustStore::save`] to persist.
    pub fn trust(
        &mut self,
        root: &Path,
        caps: Caps,
        exec: Vec<String>,
    ) -> Result<TrustEntry, TrustError> {
        let dir = root.join(PROJECT_DIR);
        if !dir.is_dir() {
            return Err(TrustError::NothingToTrust(root.to_owned()));
        }
        let mut exec = exec;
        exec.sort();
        exec.dedup();
        let entry = TrustEntry {
            hash: tree_hash(&dir)?,
            caps,
            exec,
        };
        self.projects.insert(Self::key(root)?, entry.clone());
        Ok(entry)
    }

    /// Forgets `root`. Returns whether it was trusted.
    pub fn revoke(&mut self, root: &Path) -> Result<bool, TrustError> {
        Ok(self.projects.remove(&Self::key(root)?).is_some())
    }

    /// The recorded grant, whether or not it still matches.
    pub fn entry(&self, root: &Path) -> Option<&TrustEntry> {
        Self::key(root).ok().and_then(|k| self.projects.get(&k))
    }

    /// Whether `root`'s packages may load now.
    pub fn check(&self, root: &Path) -> Result<TrustStatus, TrustError> {
        let Some(entry) = self.entry(root) else {
            return Ok(TrustStatus::Untrusted);
        };
        let current = tree_hash(&root.join(PROJECT_DIR))?;
        if current == entry.hash {
            Ok(TrustStatus::Trusted(entry.clone()))
        } else {
            Ok(TrustStatus::Changed {
                trusted: entry.hash.clone(),
                current,
            })
        }
    }
}

/// SHA-256 over a directory tree: entries sorted by relative path (`/`-separated), each
/// framed with its kind and length; file bytes are hashed, symlinks contribute their target
/// text and are never followed. A missing directory hashes as empty.
pub fn tree_hash(dir: &Path) -> Result<String, TrustError> {
    let mut entries: Vec<(String, std::fs::FileType, PathBuf)> = Vec::new();
    if dir.exists() {
        let mut stack = vec![(dir.to_owned(), String::new())];
        while let Some((d, prefix)) = stack.pop() {
            for ent in std::fs::read_dir(&d).map_err(io(&d))? {
                let ent = ent.map_err(io(&d))?;
                let name = ent.file_name().to_string_lossy().into_owned();
                let rel = if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}/{name}")
                };
                let ft = ent.file_type().map_err(io(&ent.path()))?;
                if ft.is_dir() {
                    stack.push((ent.path(), rel.clone()));
                }
                entries.push((rel, ft, ent.path()));
            }
        }
    }
    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut h = Sha256::new();
    h.update(b"vett-trust-v1\0");
    let frame = |h: &mut Sha256, tag: u8, rel: &str, body: &[u8]| {
        h.update([tag]);
        h.update((rel.len() as u64).to_le_bytes());
        h.update(rel.as_bytes());
        h.update((body.len() as u64).to_le_bytes());
        h.update(body);
    };
    for (rel, ft, path) in entries {
        if ft.is_symlink() {
            let target = std::fs::read_link(&path).map_err(io(&path))?;
            frame(&mut h, b'l', &rel, target.to_string_lossy().as_bytes());
        } else if ft.is_dir() {
            frame(&mut h, b'd', &rel, &[]);
        } else if ft.is_file() {
            let bytes = std::fs::read(&path).map_err(io(&path))?;
            frame(&mut h, b'f', &rel, &bytes);
        } else {
            frame(&mut h, b'o', &rel, &[]);
        }
    }
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".vett/lua/p")).unwrap();
        std::fs::write(d.path().join(".vett/lua/p/init.luau"), "return 1").unwrap();
        d
    }

    #[test]
    fn hash_is_deterministic_and_hex() {
        let a = project();
        let b = project();
        let ha = tree_hash(&a.path().join(".vett")).unwrap();
        assert_eq!(ha.len(), 64);
        assert!(ha.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(ha, tree_hash(&a.path().join(".vett")).unwrap());
        // Same content in a different place hashes the same.
        assert_eq!(ha, tree_hash(&b.path().join(".vett")).unwrap());
    }

    #[test]
    fn hash_sees_every_change() {
        let p = project();
        let dir = p.path().join(".vett");
        let base = tree_hash(&dir).unwrap();
        std::fs::write(dir.join("lua/p/init.luau"), "return 2").unwrap();
        let edited = tree_hash(&dir).unwrap();
        assert_ne!(base, edited);
        std::fs::write(dir.join("notes.txt"), "").unwrap();
        let added = tree_hash(&dir).unwrap();
        assert_ne!(edited, added);
        std::fs::create_dir(dir.join("empty")).unwrap();
        let with_dir = tree_hash(&dir).unwrap();
        assert_ne!(added, with_dir);
        std::fs::remove_file(dir.join("notes.txt")).unwrap();
        std::fs::remove_dir(dir.join("empty")).unwrap();
        assert_eq!(tree_hash(&dir).unwrap(), edited);
        // Renaming changes the hash even when content is the same.
        std::fs::rename(dir.join("lua/p/init.luau"), dir.join("lua/p/main.luau")).unwrap();
        assert_ne!(tree_hash(&dir).unwrap(), edited);
    }

    #[test]
    fn framing_prevents_ambiguity() {
        let a = tempfile::tempdir().unwrap();
        std::fs::write(a.path().join("ab"), "c").unwrap();
        let b = tempfile::tempdir().unwrap();
        std::fs::write(b.path().join("a"), "bc").unwrap();
        assert_ne!(tree_hash(a.path()).unwrap(), tree_hash(b.path()).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_hash_as_targets_not_followed() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("x"), "1").unwrap();
        let p = project();
        let dir = p.path().join(".vett");
        std::os::unix::fs::symlink(outside.path().join("x"), dir.join("link")).unwrap();
        let before = tree_hash(&dir).unwrap();
        // Changing the target's content does not change the hash: the link is not followed.
        std::fs::write(outside.path().join("x"), "2").unwrap();
        assert_eq!(tree_hash(&dir).unwrap(), before);
        // Re-pointing the link does.
        std::fs::remove_file(dir.join("link")).unwrap();
        std::os::unix::fs::symlink("/elsewhere", dir.join("link")).unwrap();
        assert_ne!(tree_hash(&dir).unwrap(), before);
        // A symlinked directory is not walked.
        std::os::unix::fs::symlink(outside.path(), dir.join("d")).unwrap();
        let h = tree_hash(&dir).unwrap();
        std::fs::write(outside.path().join("y"), "new").unwrap();
        assert_eq!(tree_hash(&dir).unwrap(), h);
    }

    #[test]
    fn trust_check_change_revoke_round_trip() {
        let cfg = tempfile::tempdir().unwrap();
        let path = cfg.path().join("sub/trust.json");
        let p = project();
        let mut s = TrustStore::load(&path).unwrap();
        assert_eq!(s.check(p.path()).unwrap(), TrustStatus::Untrusted);
        let e = s
            .trust(
                p.path(),
                Caps::EXEC,
                vec!["make".into(), "cargo".into(), "make".into()],
            )
            .unwrap();
        assert_eq!(e.exec, ["cargo", "make"]);
        s.save().unwrap();

        let s = TrustStore::load(&path).unwrap();
        match s.check(p.path()).unwrap() {
            TrustStatus::Trusted(e) => {
                assert_eq!(e.caps, Caps::EXEC);
                assert_eq!(e.exec, ["cargo", "make"]);
            }
            other => panic!("{other:?}"),
        }
        std::fs::write(p.path().join(".vett/lua/p/init.luau"), "return 666").unwrap();
        assert!(matches!(
            s.check(p.path()).unwrap(),
            TrustStatus::Changed { .. }
        ));
        let mut s = s;
        assert!(s.revoke(p.path()).unwrap());
        assert!(!s.revoke(p.path()).unwrap());
        assert_eq!(s.check(p.path()).unwrap(), TrustStatus::Untrusted);
    }

    #[cfg(unix)]
    #[test]
    fn store_is_private_and_atomic() {
        use std::os::unix::fs::PermissionsExt;
        let cfg = tempfile::tempdir().unwrap();
        let path = cfg.path().join("trust.json");
        let p = project();
        let mut s = TrustStore::load(&path).unwrap();
        s.trust(p.path(), Caps::empty(), vec![]).unwrap();
        s.save().unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // No temporary files left behind.
        let names: Vec<_> = std::fs::read_dir(cfg.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }

    #[test]
    fn errors_are_typed() {
        let cfg = tempfile::tempdir().unwrap();
        let path = cfg.path().join("trust.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(matches!(
            TrustStore::load(&path),
            Err(TrustError::Parse { .. })
        ));
        let mut s = TrustStore::load(cfg.path().join("none.json")).unwrap();
        let bare = tempfile::tempdir().unwrap();
        assert!(matches!(
            s.trust(bare.path(), Caps::empty(), vec![]),
            Err(TrustError::NothingToTrust(_))
        ));
    }
}
