//! vett's own packages: installed into the config directory from the binaries shipped beside
//! `vett`, updated with it, and trusted only while they are exactly what was shipped.
//!
//! What vett put there is recorded in the data directory. Whatever the person changed since
//! stays as they left it: a removed or disabled package, a revoked approval, a replaced
//! binary or manifest, and `config.ron`, which is never written.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vett_paths::Paths;

use crate::files::{self, FileError, MANIFEST_FILE, Manifest, PackageEntry, RootConfig};
use crate::trust::{Grant, TrustStore, hash_file, hex};

/// The packages vett ships.
#[derive(Debug, Clone)]
pub struct FirstParty {
    /// Where the shipped binaries are (beside `vett`).
    pub bin_dir: PathBuf,
    /// Each package's `package.ron`, as built into vett.
    pub manifests: Vec<&'static str>,
}

/// What vett last put in a package's directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Installed {
    binary: String,
    manifest: String,
}

type Record = BTreeMap<String, Installed>;

fn record_file(paths: &Paths) -> PathBuf {
    paths.data_dir.join("first-party.json")
}

fn load_record(paths: &Paths) -> Result<Record, FileError> {
    let path = record_file(paths);
    match fs::read(&path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| FileError::new(&path, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Record::new()),
        Err(e) => Err(FileError::new(&path, e)),
    }
}

fn save_record(paths: &Paths, record: &Record) -> Result<(), FileError> {
    let path = record_file(paths);
    let bytes = serde_json::to_vec_pretty(record).map_err(|e| FileError::new(&path, e))?;
    files::write_atomic(&path, &bytes)
}

fn text_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(text.as_bytes()))
}

/// Replaces `to` with a copy of `from`, never leaving half a file.
fn place(from: &Path, to: &Path) -> Result<(), FileError> {
    let tmp = to.with_extension(format!("{}.tmp", std::process::id()));
    fs::copy(from, &tmp)
        .and_then(|_| fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)))
        .and_then(|()| fs::rename(&tmp, to))
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            FileError::new(to, e)
        })
}

/// Installs or updates the shipped packages. Returns what went wrong, one line a package.
pub fn sync(paths: &Paths, shipped: &FirstParty) -> Vec<String> {
    let mut problems = Vec::new();
    let mut record = match files::scaffold(paths).and_then(|()| load_record(paths)) {
        Ok(r) => r,
        Err(e) => return vec![e.to_string()],
    };
    for text in &shipped.manifests {
        let manifest: Manifest = match files::parse(Path::new(MANIFEST_FILE), text) {
            Ok(m) => m,
            Err(e) => {
                problems.push(e.to_string());
                continue;
            }
        };
        if let Err(e) = one(paths, &shipped.bin_dir, &manifest, text, &mut record) {
            problems.push(format!("{}: {e}", manifest.name));
        }
    }
    problems
}

fn one(
    paths: &Paths,
    bin_dir: &Path,
    manifest: &Manifest,
    text: &str,
    record: &mut Record,
) -> Result<(), FileError> {
    let name = &manifest.name;
    let source = bin_dir.join(&manifest.binary);
    // A build without the package binaries ships nothing.
    if !source.is_file() {
        return Ok(());
    }
    let shipped = Installed {
        binary: hash_file(&source).map_err(|e| FileError::new(&source, e))?,
        manifest: text_hash(text),
    };
    let dir = paths.packages_dir().join(name);
    let binary = dir.join(&manifest.binary);
    let manifest_file = dir.join(MANIFEST_FILE);
    let listed = RootConfig::load(paths)?
        .packages
        .iter()
        .any(|p| &p.name == name);
    let on_disk = Installed {
        binary: hash_file(&binary).unwrap_or_default(),
        manifest: fs::read_to_string(&manifest_file)
            .map(|t| text_hash(&t))
            .unwrap_or_default(),
    };
    let before = record.get(name).cloned();
    match &before {
        // Removed from `vett.ron`: stays removed.
        Some(_) if !listed => return Ok(()),
        // Theirs, not ours: a package of this name we did not install.
        None if (listed || dir.exists()) && on_disk != shipped => return Ok(()),
        // Changed since we put it there: theirs now.
        Some(old) if on_disk != *old && on_disk != shipped => return Ok(()),
        _ => {}
    }
    let mut trust = TrustStore::load(paths.package_trust_file())?;
    // Approve a new install, or move an approval we gave along with the update. One the
    // person revoked, or gave to something else, is left as it is.
    let approve = match (&before, trust.get(name)) {
        (None, _) => true,
        (Some(old), Some(a)) => a.hash == old.binary,
        (Some(_), None) => false,
    };
    if on_disk != shipped {
        fs::create_dir_all(binary.parent().unwrap_or(&dir)).map_err(|e| FileError::new(&dir, e))?;
        place(&source, &binary)?;
        files::write_atomic(&manifest_file, text.as_bytes())?;
    }
    if before.as_ref() != Some(&shipped) {
        record.insert(name.clone(), shipped.clone());
        save_record(paths, record)?;
    }
    if !listed {
        files::add_entry(
            paths,
            &PackageEntry {
                name: name.clone(),
                enabled: true,
                projects: Vec::new(),
            },
        )?;
    }
    if approve {
        // What runs is what was hashed: a binary swapped under us is not approved.
        let hash = hash_file(&binary).map_err(|e| FileError::new(&binary, e))?;
        if hash == shipped.binary {
            let grant = Grant::of(&dir, manifest).map_err(|e| FileError::new(&dir, e))?;
            if !trust.allows(name, &hash, &grant) {
                trust.approve(name, &hash, &grant)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str =
        r#"(name: "reviews", version: "1.0.0", binary: "vett-pkg-reviews", permissions: ["ui"])"#;

    struct Setup {
        dir: tempfile::TempDir,
        paths: Paths,
    }

    impl Setup {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let paths = Paths::from_home(dir.path());
            fs::create_dir_all(dir.path().join("bin")).unwrap();
            Self { dir, paths }
        }

        fn ship(&self, binary: &str) -> Vec<String> {
            let bin_dir = self.dir.path().join("bin");
            fs::write(bin_dir.join("vett-pkg-reviews"), binary).unwrap();
            sync(
                &self.paths,
                &FirstParty {
                    bin_dir,
                    manifests: vec![MANIFEST],
                },
            )
        }

        fn package(&self, file: &str) -> PathBuf {
            self.paths.packages_dir().join("reviews").join(file)
        }

        fn state(&self) -> Option<vett_api::PackageState> {
            crate::install::list(&self.paths)
                .unwrap()
                .packages
                .first()
                .map(|p| p.state)
        }
    }

    use vett_api::PackageState::{Disabled, NeedsApproval, Ready};

    #[test]
    fn installs_updates_and_trusts_what_was_shipped() {
        let s = Setup::new();
        assert_eq!(s.ship("one"), Vec::<String>::new());
        assert_eq!(s.state(), Some(Ready));
        fs::write(s.package("config.ron"), "(a: 1)").unwrap();
        assert_eq!(s.ship("two"), Vec::<String>::new());
        assert_eq!(
            fs::read_to_string(s.package("vett-pkg-reviews")).unwrap(),
            "two"
        );
        assert_eq!(
            fs::read_to_string(s.package("config.ron")).unwrap(),
            "(a: 1)"
        );
        assert_eq!(s.state(), Some(Ready));
    }

    #[test]
    fn leaves_what_the_person_changed() {
        let s = Setup::new();
        s.ship("one");
        // Their own binary: not overwritten, and not trusted.
        fs::write(s.package("vett-pkg-reviews"), "mine").unwrap();
        s.ship("two");
        assert_eq!(
            fs::read_to_string(s.package("vett-pkg-reviews")).unwrap(),
            "mine"
        );
        assert_eq!(s.state(), Some(NeedsApproval));

        // Revoked stays revoked through an update.
        let s = Setup::new();
        s.ship("one");
        TrustStore::load(s.paths.package_trust_file())
            .unwrap()
            .forget("reviews")
            .unwrap();
        s.ship("two");
        assert_eq!(s.state(), Some(NeedsApproval));

        // Disabled stays disabled; removed stays removed.
        let s = Setup::new();
        s.ship("one");
        let root = s.paths.root_config_file();
        let text = fs::read_to_string(&root).unwrap();
        fs::write(&root, text.replace("enabled: true", "enabled: false")).unwrap();
        s.ship("two");
        assert_eq!(s.state(), Some(Disabled));
        crate::install::remove(&s.paths, "reviews", false).unwrap();
        s.ship("three");
        assert_eq!(s.state(), None);
    }

    #[test]
    fn a_package_of_the_same_name_is_not_taken_over() {
        let s = Setup::new();
        fs::create_dir_all(s.package("")).unwrap();
        fs::write(s.package("vett-pkg-reviews"), "theirs").unwrap();
        s.ship("one");
        assert_eq!(
            fs::read_to_string(s.package("vett-pkg-reviews")).unwrap(),
            "theirs"
        );
        assert_eq!(s.state(), None);
    }
}
