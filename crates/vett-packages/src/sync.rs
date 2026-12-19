//! `vett lua sync`: writes the first-party packages into the user's package directory
//! (`<config>/lua`), where they load like any other package.
//!
//! Every file sync writes is recorded with its hash in `.vett-managed.toml`. A later sync
//! replaces a file only if it still has the recorded hash, so the person's edits are kept
//! (and reported); `force` replaces the named packages anyway. The root file
//! (`init.luau`) is written only when missing.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use vett_lua::{ROOT_FILE, RootConfig};

/// The record of files sync wrote.
pub const MANAGED_FILE: &str = ".vett-managed.toml";
const LOCK_FILE: &str = ".sync.lock";

/// What to sync.
#[derive(Debug, Clone, Default)]
pub struct SyncOptions {
    /// Report what would change, write nothing.
    pub dry_run: bool,
    /// Packages whose files are replaced even if edited.
    pub force: Vec<String>,
}

/// One thing sync did (or would do).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// A file that was missing.
    Wrote(String),
    /// An unedited file with new content.
    Updated(String),
    /// An edited file left alone (the person's change, or a file sync did not write).
    KeptEdit(String),
    /// A file replaced by `force` though edited.
    Forced(String),
    /// An unedited file no longer shipped.
    Removed(String),
    /// An edited file no longer shipped, left alone.
    KeptRemoved(String),
    /// The default root file, written because there was none.
    WroteRoot,
    /// A first-party package the root file's `packages` does not list.
    NotListed(String),
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::Wrote(p) => write!(f, "wrote    {p}"),
            Action::Updated(p) => write!(f, "updated  {p}"),
            Action::KeptEdit(p) => write!(
                f,
                "kept your edit: {p} (`vett lua sync --force {}` replaces it)",
                pkg_of(p)
            ),
            Action::Forced(p) => write!(f, "replaced your edit: {p}"),
            Action::Removed(p) => write!(f, "removed  {p} (no longer shipped)"),
            Action::KeptRemoved(p) => {
                write!(
                    f,
                    "kept your edit: {p} (no longer shipped; delete it if unused)"
                )
            }
            Action::WroteRoot => write!(f, "wrote    {ROOT_FILE}"),
            Action::NotListed(p) => write!(
                f,
                "new package `{p}`: add it to `packages` in {ROOT_FILE} to load it"
            ),
        }
    }
}

fn pkg_of(path: &str) -> &str {
    path.split('/').next().unwrap_or(path)
}

/// Why sync could not run.
#[derive(Debug)]
pub enum SyncError {
    Io(PathBuf, std::io::Error),
    Locked(PathBuf),
    Manifest(PathBuf, String),
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyncError::Io(p, e) => write!(f, "{}: {e}", p.display()),
            SyncError::Locked(p) => write!(
                f,
                "another sync is running ({} exists; remove it if no sync is)",
                p.display()
            ),
            SyncError::Manifest(p, e) => write!(f, "{}: {e}", p.display()),
        }
    }
}

impl std::error::Error for SyncError {}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Managed {
    /// The vett version that last synced.
    #[serde(default)]
    version: String,
    /// `<package>/<file>` → sha256 of what sync wrote.
    #[serde(default)]
    files: BTreeMap<String, String>,
}

/// The state of the managed files, for `vett doctor`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// The directory has a root file.
    pub has_root: bool,
    /// The version that last synced, if any.
    pub synced_version: Option<String>,
    /// What `sync` would do now (a dry run), without `NotListed`.
    pub pending: Vec<Action>,
    /// First-party packages the root file does not list.
    pub not_listed: Vec<String>,
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Every embedded file as `<package>/<file>` → contents.
fn shipped() -> BTreeMap<String, &'static str> {
    let mut out = BTreeMap::new();
    let mut stack: Vec<&include_dir::Dir<'static>> = crate::packages().collect();
    while let Some(d) = stack.pop() {
        stack.extend(d.dirs());
        for f in d.files() {
            let rel = f.path().to_string_lossy().replace('\\', "/");
            if let Some(src) = f.contents_utf8() {
                out.insert(rel, src);
            }
        }
    }
    out
}

fn read_managed(dir: &Path) -> Result<Managed, SyncError> {
    let p = dir.join(MANAGED_FILE);
    match std::fs::read_to_string(&p) {
        Ok(s) => toml::from_str(&s).map_err(|e| SyncError::Manifest(p, e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Managed::default()),
        Err(e) => Err(SyncError::Io(p, e)),
    }
}

/// Writes `bytes` to `path` through a temp file and a rename.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), SyncError> {
    let io = |e| SyncError::Io(path.to_owned(), e);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    let tmp = path.with_extension("vett-sync-tmp");
    std::fs::write(&tmp, bytes).map_err(io)?;
    std::fs::rename(&tmp, path).map_err(io)
}

struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn lock(dir: &Path) -> Result<Lock, SyncError> {
    let p = dir.join(LOCK_FILE);
    match OpenOptions::new().write(true).create_new(true).open(&p) {
        Ok(mut f) => {
            let _ = writeln!(f, "{}", std::process::id());
            Ok(Lock(p))
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(SyncError::Locked(p)),
        Err(e) => Err(SyncError::Io(p, e)),
    }
}

/// Syncs the first-party packages into `dir`, recording them as synced by `version`.
///
/// # Errors
/// When the directory cannot be read or written, the record is unreadable, or another sync
/// holds the lock. Files written before an error stay; the next sync treats them as edits
/// (kept) since the record is written last.
pub fn sync(dir: &Path, version: &str, opts: &SyncOptions) -> Result<Vec<Action>, SyncError> {
    if !opts.dry_run {
        std::fs::create_dir_all(dir).map_err(|e| SyncError::Io(dir.to_owned(), e))?;
    }
    let _lock = if opts.dry_run { None } else { Some(lock(dir)?) };
    let old = read_managed(dir)?;
    let mut new = Managed {
        version: version.to_owned(),
        files: BTreeMap::new(),
    };
    let mut actions = Vec::new();
    let shipped = shipped();
    for (rel, src) in &shipped {
        let path = dir.join(rel);
        let want = hash(src.as_bytes());
        let forced = opts.force.iter().any(|p| p == pkg_of(rel));
        let action = match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Action::Wrote(rel.clone())),
            Err(e) => return Err(SyncError::Io(path, e)),
            Ok(have) => {
                let have = hash(&have);
                let unedited = old.files.get(rel) == Some(&have);
                if have == want {
                    None
                } else if unedited {
                    Some(Action::Updated(rel.clone()))
                } else if forced {
                    Some(Action::Forced(rel.clone()))
                } else {
                    actions.push(Action::KeptEdit(rel.clone()));
                    // Keep the old record so the edit stays an edit.
                    if let Some(h) = old.files.get(rel) {
                        new.files.insert(rel.clone(), h.clone());
                    }
                    continue;
                }
            }
        };
        if let Some(a) = action {
            if !opts.dry_run {
                write_atomic(&path, src.as_bytes())?;
            }
            actions.push(a);
        }
        new.files.insert(rel.clone(), want);
    }
    for (rel, recorded) in &old.files {
        if shipped.contains_key(rel) {
            continue;
        }
        let path = dir.join(rel);
        match std::fs::read(&path) {
            Ok(have) if &hash(&have) == recorded => {
                if !opts.dry_run {
                    std::fs::remove_file(&path).map_err(|e| SyncError::Io(path.clone(), e))?;
                    remove_empty_parents(dir, &path);
                }
                actions.push(Action::Removed(rel.clone()));
            }
            Ok(_) => actions.push(Action::KeptRemoved(rel.clone())),
            Err(_) => {}
        }
    }
    let names = crate::names();
    match RootConfig::load(dir) {
        Ok(None) => {
            if !opts.dry_run {
                write_atomic(
                    &dir.join(ROOT_FILE),
                    RootConfig::default_source(&names).as_bytes(),
                )?;
            }
            actions.push(Action::WroteRoot);
        }
        Ok(Some(root)) => {
            for n in names {
                if !root.packages.contains(&n) && !root.exclude.contains(&n) {
                    actions.push(Action::NotListed(n));
                }
            }
        }
        // An invalid root file is the person's to fix; loading reports it.
        Err(_) => {}
    }
    if !opts.dry_run {
        let s = toml::to_string(&new)
            .map_err(|e| SyncError::Manifest(dir.join(MANAGED_FILE), e.to_string()))?;
        write_atomic(&dir.join(MANAGED_FILE), s.as_bytes())?;
    }
    Ok(actions)
}

fn remove_empty_parents(dir: &Path, file: &Path) {
    let mut p = file.parent();
    while let Some(d) = p {
        if d == dir || std::fs::remove_dir(d).is_err() {
            break;
        }
        p = d.parent();
    }
}

/// What `dir` looks like against this binary's packages.
///
/// # Errors
/// As [`sync`], for reading.
pub fn status(dir: &Path) -> Result<Status, SyncError> {
    let old = read_managed(dir)?;
    let actions = sync(
        dir,
        "",
        &SyncOptions {
            dry_run: true,
            force: Vec::new(),
        },
    )?;
    let mut st = Status {
        has_root: dir.join(ROOT_FILE).exists(),
        synced_version: (!old.version.is_empty()).then_some(old.version),
        ..Status::default()
    };
    for a in actions {
        match a {
            Action::NotListed(n) => st.not_listed.push(n),
            Action::WroteRoot => {}
            other => st.pending.push(other),
        }
    }
    Ok(st)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path) -> Vec<Action> {
        sync(dir, "1.0.0", &SyncOptions::default()).unwrap()
    }

    fn some_file() -> String {
        shipped()
            .keys()
            .find(|k| k.ends_with("/init.luau"))
            .unwrap()
            .clone()
    }

    #[test]
    fn fresh_dir_gets_every_package_and_a_root() {
        let d = tempfile::tempdir().unwrap();
        let a = run(d.path());
        assert!(a.contains(&Action::WroteRoot));
        let wrote = a.iter().filter(|a| matches!(a, Action::Wrote(_))).count();
        assert_eq!(wrote, shipped().len());
        let root = RootConfig::load(d.path()).unwrap().unwrap();
        assert_eq!(root.packages, crate::names());
        assert!(d.path().join(MANAGED_FILE).exists());
        assert!(!d.path().join(LOCK_FILE).exists());
        // A second sync has nothing to do.
        assert_eq!(run(d.path()), []);
    }

    #[test]
    fn unedited_files_are_updated_and_edits_kept() {
        let d = tempfile::tempdir().unwrap();
        run(d.path());
        let f = some_file();
        // An old shipped version: rewrite file and record together.
        let old = "-- old\n";
        std::fs::write(d.path().join(&f), old).unwrap();
        let mut m = read_managed(d.path()).unwrap();
        m.files.insert(f.clone(), hash(old.as_bytes()));
        std::fs::write(d.path().join(MANAGED_FILE), toml::to_string(&m).unwrap()).unwrap();
        assert_eq!(run(d.path()), [Action::Updated(f.clone())]);
        // The person's edit.
        std::fs::write(d.path().join(&f), "-- mine\n").unwrap();
        assert_eq!(run(d.path()), [Action::KeptEdit(f.clone())]);
        assert_eq!(
            std::fs::read_to_string(d.path().join(&f)).unwrap(),
            "-- mine\n"
        );
        // Still kept on the next run (the record was not replaced by the edit's hash).
        assert_eq!(run(d.path()), [Action::KeptEdit(f.clone())]);
        // Forced.
        let pkg = pkg_of(&f).to_owned();
        let a = sync(
            d.path(),
            "1.0.0",
            &SyncOptions {
                force: vec![pkg],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(a, [Action::Forced(f.clone())]);
        assert_eq!(run(d.path()), []);
    }

    #[test]
    fn files_without_a_record_are_edits() {
        let d = tempfile::tempdir().unwrap();
        let f = some_file();
        std::fs::create_dir_all(d.path().join(&f).parent().unwrap()).unwrap();
        std::fs::write(d.path().join(&f), "-- hand made\n").unwrap();
        let a = run(d.path());
        assert!(a.contains(&Action::KeptEdit(f)), "{a:?}");
    }

    #[test]
    fn files_no_longer_shipped_are_removed_unless_edited() {
        let d = tempfile::tempdir().unwrap();
        run(d.path());
        let mut m = read_managed(d.path()).unwrap();
        for (name, body) in [("gone/a.luau", "a"), ("gone/b.luau", "b")] {
            std::fs::create_dir_all(d.path().join("gone")).unwrap();
            std::fs::write(d.path().join(name), body).unwrap();
            m.files.insert(name.into(), hash(body.as_bytes()));
        }
        std::fs::write(d.path().join(MANAGED_FILE), toml::to_string(&m).unwrap()).unwrap();
        std::fs::write(d.path().join("gone/b.luau"), "edited").unwrap();
        let a = run(d.path());
        assert!(a.contains(&Action::Removed("gone/a.luau".into())), "{a:?}");
        assert!(
            a.contains(&Action::KeptRemoved("gone/b.luau".into())),
            "{a:?}"
        );
        assert!(!d.path().join("gone/a.luau").exists());
        assert!(d.path().join("gone/b.luau").exists());
    }

    #[test]
    fn dry_run_writes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let a = sync(
            d.path(),
            "1",
            &SyncOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(a.contains(&Action::WroteRoot));
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    fn root_file_is_never_overwritten_and_new_packages_reported() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(ROOT_FILE), "return { packages = {} }").unwrap();
        let a = run(d.path());
        assert!(!a.contains(&Action::WroteRoot));
        assert_eq!(
            std::fs::read_to_string(d.path().join(ROOT_FILE)).unwrap(),
            "return { packages = {} }"
        );
        let listed: Vec<_> = a
            .iter()
            .filter(|a| matches!(a, Action::NotListed(_)))
            .collect();
        assert_eq!(listed.len(), crate::names().len());
    }

    #[test]
    fn a_held_lock_refuses_a_second_sync() {
        let d = tempfile::tempdir().unwrap();
        let _held = lock(d.path()).unwrap();
        assert!(matches!(
            sync(d.path(), "1", &SyncOptions::default()),
            Err(SyncError::Locked(_))
        ));
    }

    #[test]
    fn interrupted_sync_keeps_partial_files_as_edits() {
        let d = tempfile::tempdir().unwrap();
        run(d.path());
        std::fs::remove_file(d.path().join(MANAGED_FILE)).unwrap();
        // Identical content is not an edit; nothing to do.
        assert_eq!(run(d.path()), []);
        assert!(d.path().join(MANAGED_FILE).exists());
    }

    #[test]
    fn status_reports_pending_and_unlisted() {
        let d = tempfile::tempdir().unwrap();
        let st = status(d.path()).unwrap();
        assert!(!st.has_root);
        assert_ne!(st.pending.len(), 0);
        run(d.path());
        let st = status(d.path()).unwrap();
        assert!(st.has_root);
        assert_eq!(st.synced_version.as_deref(), Some("1.0.0"));
        assert!(st.pending.is_empty() && st.not_listed.is_empty(), "{st:?}");
    }
}
