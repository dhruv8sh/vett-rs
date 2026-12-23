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
        let mut say = |e: String| problems.push(format!("{}: {e}", manifest.name));
        let before = match before_merge(paths, &manifest.name, &record) {
            Ok(before) => before,
            Err(e) => {
                say(e.to_string());
                continue;
            }
        };
        if let Some(why) = before.as_ref().and_then(|b| b.ask.as_ref()) {
            say(format!(
                "{why}: it waits for `vett package trust {}`",
                manifest.name
            ));
        }
        let dir = &shipped.bin_dir;
        match one(paths, dir, &manifest, text, before.as_ref(), &mut record) {
            Ok(true) => problems.extend(retire(paths, &manifest.name, &mut record)),
            Ok(false) => {}
            Err(e) => say(e.to_string()),
        }
    }
    problems
}

/// What the packages a new one is made of come to.
#[derive(Debug, Default, PartialEq, Eq)]
struct Before {
    /// Every one of them was removed from `vett.ron`.
    removed: bool,
    enabled: bool,
    projects: Vec<String>,
    /// Why the person has to approve the new one themselves.
    ask: Option<String>,
}

fn on_disk(paths: &Paths, name: &str, binary: &str) -> Installed {
    let dir = paths.packages_dir().join(name);
    Installed {
        binary: hash_file(&dir.join(binary)).unwrap_or_default(),
        manifest: fs::read_to_string(dir.join(MANIFEST_FILE))
            .map(|t| text_hash(&t))
            .unwrap_or_default(),
    }
}

/// Whether what vett installed as `name` is as vett left it.
fn untouched(paths: &Paths, name: &str, installed: &Installed) -> bool {
    on_disk(paths, name, &format!("vett-pkg-{name}")) == *installed
}

/// How the packages that are part of `name` now were set up; `None` when it is not new or
/// vett had installed none of them.
fn before_merge(paths: &Paths, name: &str, record: &Record) -> Result<Option<Before>, FileError> {
    if record.contains_key(name) {
        return Ok(None);
    }
    let root = RootConfig::load(paths)?;
    let trust = TrustStore::load(paths.package_trust_file())?;
    let mut any = false;
    let mut all: Vec<&PackageEntry> = Vec::new();
    let mut ask = None;
    for part in crate::reference::parts(name) {
        let Some(installed) = record.get(part) else {
            continue;
        };
        any = true;
        let Some(entry) = root.packages.iter().find(|p| p.name == part) else {
            continue;
        };
        all.push(entry);
        if !untouched(paths, part, installed) {
            ask = Some(format!("you changed `{part}`, which is part of it now"));
        } else if trust.get(part).is_none_or(|a| a.hash != installed.binary) {
            ask = Some(format!(
                "`{part}`, which is part of it now, was not approved"
            ));
        }
    }
    if !any {
        return Ok(None);
    }
    let mut projects = all.first().map(|e| e.projects.clone()).unwrap_or_default();
    if all.iter().any(|e| e.projects != projects) {
        ask = Some("its parts were limited to different projects, and it is to none".into());
        projects = Vec::new();
    }
    Ok(Some(Before {
        removed: all.is_empty(),
        enabled: all.iter().any(|e| e.enabled),
        projects,
        ask,
    }))
}

/// Removes the packages that are part of `name` now, as far as they are vett's: what the
/// person changed or added stays. Returns what stayed.
fn retire(paths: &Paths, name: &str, record: &mut Record) -> Vec<String> {
    let mut stayed = Vec::new();
    for part in crate::reference::parts(name) {
        let Some(installed) = record.get(part) else {
            continue;
        };
        let dir = paths.packages_dir().join(part);
        if dir.exists() && !untouched(paths, part, installed) {
            stayed.push(format!(
                "`{part}` is part of `{name}` now, but you changed it, so it stays; \
                 `vett package remove {part}` removes it"
            ));
            continue;
        }
        let gone = || -> Result<(), FileError> {
            files::remove_entry(paths, part)?;
            for file in [format!("vett-pkg-{part}"), MANIFEST_FILE.to_owned()] {
                let file = dir.join(file);
                match fs::remove_file(&file) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => {
                        return Err(FileError::new(&file, e));
                    }
                    _ => {}
                }
            }
            TrustStore::load(paths.package_trust_file())?.forget(part)?;
            Ok(())
        };
        if let Err(e) = gone() {
            stayed.push(format!("{part}: {e}"));
            continue;
        }
        // Only when empty: a `config.ron` in it is the person's.
        if fs::remove_dir(&dir).is_err() && dir.exists() {
            stayed.push(format!(
                "`{part}` is part of `{name}` now; what else you had in {} stays",
                dir.display()
            ));
        }
        record.remove(part);
        if let Err(e) = save_record(paths, record) {
            stayed.push(e.to_string());
        }
    }
    stayed
}

/// Installs or updates one package. `before`: it is new and made of these. Returns whether
/// this vett ships it.
fn one(
    paths: &Paths,
    bin_dir: &Path,
    manifest: &Manifest,
    text: &str,
    from: Option<&Before>,
    record: &mut Record,
) -> Result<bool, FileError> {
    let name = &manifest.name;
    let source = bin_dir.join(&manifest.binary);
    // A build without the package binaries ships nothing.
    if !source.is_file() {
        return Ok(false);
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
    let on_disk = on_disk(paths, name, &manifest.binary);
    let before = record.get(name).cloned();
    match &before {
        // Removed from `vett.ron`: stays removed.
        Some(_) if !listed => return Ok(true),
        // Theirs, not ours: a package of this name we did not install.
        None if (listed || dir.exists()) && on_disk != shipped => return Ok(true),
        // Changed since we put it there: theirs now.
        Some(old) if on_disk != *old && on_disk != shipped => return Ok(true),
        _ => {}
    }
    if from.is_some_and(|b| b.removed) {
        record.insert(name.clone(), shipped);
        save_record(paths, record)?;
        return Ok(true);
    }
    let mut trust = TrustStore::load(paths.package_trust_file())?;
    // Approve a new install, or move an approval we gave along with the update. One the
    // person revoked, or gave to something else, is left as it is.
    let approve = match (&before, trust.get(name)) {
        (None, _) => from.is_none_or(|b| b.ask.is_none()),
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
                enabled: from.is_none_or(|b| b.enabled),
                projects: from.map(|b| b.projects.clone()).unwrap_or_default(),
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
    Ok(true)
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

    /// A home where an earlier vett installed `prs`, `reviews` and `milestones`.
    struct Merge(Setup);

    const PARTS: [&str; 3] = ["prs", "reviews", "milestones"];

    fn manifest(name: &str) -> String {
        format!(
            r#"(name: "{name}", version: "1.0.0", binary: "vett-pkg-{name}", permissions: ["ui"])"#
        )
    }

    impl Merge {
        fn new() -> Self {
            let s = Self(Setup::new());
            assert_eq!(s.ship(&PARTS), Vec::<String>::new());
            s
        }

        fn ship(&self, names: &[&str]) -> Vec<String> {
            let bin_dir = self.0.dir.path().join("bin");
            for name in names {
                fs::write(bin_dir.join(format!("vett-pkg-{name}")), *name).unwrap();
            }
            let manifests = names.iter().map(|n| &*manifest(n).leak()).collect();
            sync(&self.0.paths, &FirstParty { bin_dir, manifests })
        }

        fn merge(&self) -> Vec<String> {
            self.ship(&["github"])
        }

        fn edit(&self, from: &str, to: &str) {
            let root = self.0.paths.root_config_file();
            let text = fs::read_to_string(&root).unwrap();
            assert!(text.contains(from), "{text}");
            fs::write(&root, text.replace(from, to)).unwrap();
        }

        fn states(&self) -> Vec<(String, vett_api::PackageState)> {
            let all = crate::install::list(&self.0.paths).unwrap().packages;
            all.into_iter().map(|p| (p.name, p.state)).collect()
        }

        fn dir(&self, name: &str) -> PathBuf {
            self.0.paths.packages_dir().join(name)
        }
    }

    #[test]
    fn a_package_takes_the_place_of_its_parts() {
        let s = Merge::new();
        assert_eq!(s.merge(), Vec::<String>::new());
        assert_eq!(s.states(), [("github".to_owned(), Ready)]);
        for part in PARTS {
            assert!(!s.dir(part).exists(), "{part}");
        }
        // Again, and after an update, there is nothing more to do.
        assert_eq!(s.merge(), Vec::<String>::new());
        assert_eq!(s.states(), [("github".to_owned(), Ready)]);
    }

    #[test]
    fn what_the_person_changed_stays_and_is_asked_about() {
        let s = Merge::new();
        fs::write(s.dir("prs").join("vett-pkg-prs"), "mine").unwrap();
        fs::write(s.dir("reviews").join("config.ron"), "(a: 1)").unwrap();
        let said = s.merge().join("\n");
        assert!(said.contains("you changed `prs`"), "{said}");
        assert!(said.contains("vett package remove prs"), "{said}");
        let kept = fs::read_to_string(s.dir("prs").join("vett-pkg-prs")).unwrap();
        assert_eq!(kept, "mine");
        assert!(s.dir("reviews").join("config.ron").exists());
        assert!(!s.dir("reviews").join("package.ron").exists());
        let mut states = s.states();
        states.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            states,
            [
                ("github".to_owned(), NeedsApproval),
                ("prs".to_owned(), NeedsApproval)
            ]
        );
    }

    #[test]
    fn a_revoked_part_leaves_the_whole_to_be_approved() {
        let s = Merge::new();
        let mut trust = TrustStore::load(s.0.paths.package_trust_file()).unwrap();
        trust.forget("milestones").unwrap();
        assert!(s.merge().join("\n").contains("`milestones`"));
        assert_eq!(s.states(), [("github".to_owned(), NeedsApproval)]);
        // Not approved behind the person's back later either.
        s.merge();
        assert_eq!(s.states(), [("github".to_owned(), NeedsApproval)]);
    }

    #[test]
    fn disabled_removed_and_limited_parts_carry_over() {
        let s = Merge::new();
        s.edit("enabled: true", "enabled: false");
        s.merge();
        assert_eq!(s.states(), [("github".to_owned(), Disabled)]);

        // One of them on: the whole is.
        let s = Merge::new();
        s.edit("\"prs\", enabled: true", "\"prs\", enabled: false");
        s.merge();
        assert_eq!(s.states(), [("github".to_owned(), Ready)]);

        let s = Merge::new();
        for part in PARTS {
            crate::install::remove(&s.0.paths, part, false).unwrap();
        }
        s.merge();
        assert_eq!(s.states(), []);
        assert!(!s.dir("github").exists());
        s.merge();
        assert_eq!(s.states(), [], "stays removed");

        let limits = |s: &Merge| {
            let root = RootConfig::load(&s.0.paths).unwrap();
            root.packages[0].projects.clone()
        };
        let s = Merge::new();
        s.edit("enabled: true", "enabled: true, projects: [\"o/a\"]");
        s.merge();
        assert_eq!(limits(&s), ["o/a"]);
        assert_eq!(s.states(), [("github".to_owned(), Ready)]);

        let s = Merge::new();
        s.edit(
            "\"prs\", enabled: true",
            "\"prs\", enabled: true, projects: [\"o/a\"]",
        );
        assert!(s.merge().join("\n").contains("different projects"));
        assert_eq!(limits(&s), Vec::<String>::new());
        assert_eq!(s.states(), [("github".to_owned(), NeedsApproval)]);
    }

    #[test]
    fn a_persons_own_package_of_a_parts_name_is_left_alone() {
        let s = Merge(Setup::new());
        fs::create_dir_all(s.dir("prs")).unwrap();
        fs::write(s.dir("prs").join("package.ron"), manifest("prs")).unwrap();
        fs::write(s.dir("prs").join("vett-pkg-prs"), "theirs").unwrap();
        assert_eq!(s.merge(), Vec::<String>::new());
        assert_eq!(s.states(), [("github".to_owned(), Ready)]);
        assert!(s.dir("prs").join("vett-pkg-prs").exists());
    }
}
