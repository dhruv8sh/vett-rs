//! Where packages come from: a repository of packages, the index of what it has built, and a
//! record of what was installed from it.
//!
//! A registry publishes one release per SDK protocol, `protocol-<N>`, holding `index.json`
//! and an archive per package and target. A vett reads only the release of the protocol it
//! speaks, so every package it is offered can run in it, and an older vett keeps its own.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use vett_paths::Paths;
use vett_sdk::protocol::PROTOCOL_VERSION;

use crate::files::{self, FileError, Manifest};
use crate::trust::{hash_file, hex};

/// vett's own packages.
pub const DEFAULT_REGISTRY: &str = "dhruv8sh/vett-packages";
/// The version of `index.json` and `registry.json` this vett reads.
pub const SCHEMA: u32 = 1;
pub const INDEX_FILE: &str = "index.json";
/// At the root of a registry's repository.
pub const REGISTRY_FILE: &str = "registry.json";
/// The workflow whose attestation a downloaded package needs.
pub const PUBLISH_WORKFLOW: &str = ".github/workflows/publish.yml";

/// A repository of packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registry {
    /// `owner/name` on GitHub.
    GitHub(String),
    /// A clone on this machine. Its builds are in `dist/`.
    Local(PathBuf),
}

impl fmt::Display for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitHub(repo) => f.write_str(repo),
            Self::Local(dir) => write!(f, "{}", dir.display()),
        }
    }
}

impl Registry {
    /// `owner/name`, its GitHub URL, or a directory written as a path (`/…`, `~/…`, `./…`).
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.starts_with(['/', '.', '~']) {
            let dir = files::expand_home(text);
            return fs::canonicalize(&dir)
                .map(Self::Local)
                .map_err(|e| format!("registry {}: {e}", dir.display()));
        }
        let repo = text
            .strip_prefix("https://github.com/")
            .unwrap_or(text)
            .trim_end_matches('/')
            .trim_end_matches(".git");
        let part = |p: &str| {
            !p.is_empty()
                && !p.starts_with(['-', '.'])
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        match repo.split_once('/') {
            Some((owner, name)) if part(owner) && part(name) => Ok(Self::GitHub(repo.to_owned())),
            _ => Err(format!(
                "`{text}` is no registry: write owner/name, or a directory as ./path"
            )),
        }
    }

    /// What `git clone` takes.
    pub fn clone_url(&self) -> String {
        match self {
            Self::GitHub(repo) => format!("https://github.com/{repo}.git"),
            Self::Local(dir) => dir.display().to_string(),
        }
    }

    /// Where a published file is, for a registry on GitHub.
    pub fn release_url(repo: &str, file: &str) -> String {
        format!("https://github.com/{repo}/releases/download/protocol-{PROTOCOL_VERSION}/{file}")
    }
}

/// `registry.json`: what the repository holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contents {
    pub schema: u32,
    /// The SDK protocol its packages are written for.
    pub protocol: u32,
    /// What `vett setup` offers.
    pub default: Vec<String>,
    /// Each package, in `packages/<name>`, and what it is for.
    pub packages: BTreeMap<String, String>,
}

/// `index.json`: what the registry built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub schema: u32,
    pub protocol: u32,
    pub default: Vec<String>,
    pub packages: BTreeMap<String, Listed>,
}

/// The newest build of a package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub version: Version,
    pub description: String,
    /// The commit it was built from, and what [`source_sha256`] is there.
    pub commit: String,
    pub source_sha256: String,
    pub permissions: Vec<String>,
    /// By target triple.
    pub builds: BTreeMap<String, Build>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Build {
    /// The archive, beside `index.json`.
    pub file: String,
    pub sha256: String,
}

/// The protocol and schema are read first, so a newer file says so and not which field is new.
fn check_versions(text: &str, what: &str) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Versions {
        schema: u32,
        protocol: u32,
    }
    let v: Versions = serde_json::from_str(text).map_err(|e| format!("{what}: {e}"))?;
    if v.schema != SCHEMA {
        return Err(format!(
            "{what} has schema {}, this vett reads {SCHEMA}: update vett",
            v.schema
        ));
    }
    if v.protocol != PROTOCOL_VERSION {
        return Err(format!(
            "{what} is for protocol {}, this vett speaks {PROTOCOL_VERSION}",
            v.protocol
        ));
    }
    Ok(())
}

impl Contents {
    pub fn parse(text: &str) -> Result<Self, String> {
        check_versions(text, REGISTRY_FILE)?;
        serde_json::from_str(text).map_err(|e| format!("{REGISTRY_FILE}: {e}"))
    }
}

impl Index {
    pub fn parse(text: &str) -> Result<Self, String> {
        check_versions(text, INDEX_FILE)?;
        let index: Self = serde_json::from_str(text).map_err(|e| format!("{INDEX_FILE}: {e}"))?;
        for (name, listed) in &index.packages {
            files::check_name(name)?;
            let hex = |s: &str, len| s.len() == len && s.chars().all(|c| c.is_ascii_hexdigit());
            if !hex(&listed.commit, 40) || !hex(&listed.source_sha256, 64) {
                return Err(format!("{INDEX_FILE}: `{name}` has an invalid source"));
            }
            for build in listed.builds.values() {
                // They become parts of paths and URLs.
                let plain = !build.file.starts_with(['.', '-'])
                    && build
                        .file
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'));
                if build.file.is_empty() || !plain || !hex(&build.sha256, 64) {
                    return Err(format!("{INDEX_FILE}: `{name}` has an invalid build"));
                }
            }
        }
        Ok(index)
    }
}

/// An installed package, and the programs in it whose checksums were confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// `None` for one installed from a directory.
    #[serde(default)]
    pub registry: Option<FromRegistry>,
    pub version: String,
    /// The SHA-256 of each program, by its path in the package. Only these can be approved.
    pub programs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FromRegistry {
    pub name: String,
    /// The commit it was built from; unknown for what an earlier vett shipped.
    #[serde(default)]
    pub commit: Option<String>,
    /// Built on this machine.
    pub from_source: bool,
}

/// The SHA-256 of a checkout: of the mode, path and content of every file in `listing`, which
/// is what `git ls-tree -r -z --full-tree HEAD` printed there. It is read from the files a
/// build would use.
pub fn source_sha256(checkout: &Path, listing: &[u8]) -> Result<String, String> {
    let mut all = Sha256::new();
    for line in listing.split(|b| *b == 0).filter(|l| !l.is_empty()) {
        let line = std::str::from_utf8(line).map_err(|_| "a path is not UTF-8")?;
        let (meta, path) = line.split_once('\t').ok_or("unexpected `git ls-tree`")?;
        let mode = meta.split(' ').next().unwrap_or_default();
        let file = checkout.join(path);
        let failed = |e: io::Error| format!("{path}: {e}");
        let kind = fs::symlink_metadata(&file).map_err(failed)?.file_type();
        // A link could lead outside the checkout, and a submodule is not in it.
        if !matches!(mode, "100644" | "100755") || !kind.is_file() {
            return Err(format!("{path} is no plain file"));
        }
        let sum = hash_file(&file).map_err(failed)?;
        all.update(format!("{mode} {sum} {path}\0"));
    }
    Ok(hex(&all.finalize()))
}

/// Every installed package's [`Origin`], in the data directory.
#[derive(Debug, Clone)]
pub struct Origins {
    path: PathBuf,
    pub packages: BTreeMap<String, Origin>,
}

/// What a vett that shipped its packages recorded of them.
#[derive(Deserialize)]
struct Shipped {
    binary: String,
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> Result<T, FileError> {
    match fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| FileError::new(path, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(FileError::new(path, e)),
    }
}

impl Origins {
    /// Packages an earlier vett shipped and installed count as installed from the default
    /// registry, as long as nobody replaced them.
    pub fn load(paths: &Paths) -> Result<Self, FileError> {
        let path = paths.data_dir.join("packages.json");
        let mut packages: BTreeMap<String, Origin> = read_json(&path)?;
        let shipped: BTreeMap<String, Shipped> =
            read_json(&paths.data_dir.join("first-party.json"))?;
        for (name, Shipped { binary }) in shipped {
            if packages.contains_key(&name) || files::check_name(&name).is_err() {
                continue;
            }
            let dir = paths.packages_dir().join(&name);
            let Ok(manifest) = Manifest::load(&dir, Some(&name)) else {
                continue;
            };
            if hash_file(&dir.join(&manifest.binary)).is_ok_and(|h| h == binary) {
                let origin = Origin {
                    registry: Some(FromRegistry {
                        name: DEFAULT_REGISTRY.to_owned(),
                        commit: None,
                        from_source: false,
                    }),
                    version: manifest.version,
                    programs: BTreeMap::from([(manifest.binary, binary)]),
                };
                packages.insert(name, origin);
            }
        }
        Ok(Self { path, packages })
    }

    pub fn save(&self) -> Result<(), FileError> {
        let bytes =
            serde_json::to_vec_pretty(&self.packages).map_err(|e| FileError::new(&self.path, e))?;
        files::write_atomic(&self.path, &bytes)
    }
}

/// Whether the registry's `listed` is newer than the installed `version`. One that is no
/// semantic version is older than all.
pub fn is_newer(listed: &Version, version: &str) -> bool {
    Version::parse(version).map_or(true, |v| *listed > v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(file: &str, protocol: u32) -> String {
        let (hash, commit) = ("a".repeat(64), "b".repeat(40));
        format!(
            r#"{{"schema":1,"protocol":{protocol},"default":["git"],"packages":{{"git":{{
                "version":"1.2.0","description":"d","commit":"{commit}",
                "source_sha256":"{hash}","permissions":["ui"],
                "builds":{{"t":{{"file":"{file}","sha256":"{hash}"}}}}}}}}}}"#
        )
    }

    #[test]
    fn registries_are_repositories_or_directories() {
        let github = Registry::GitHub("o/r".into());
        for text in [
            "o/r",
            "https://github.com/o/r",
            "https://github.com/o/r.git",
        ] {
            assert_eq!(Registry::parse(text).as_ref(), Ok(&github), "{text}");
        }
        for text in [
            "o",
            "o/r/x",
            "-o/r",
            "o/../r",
            "http://x.y/o/r",
            "o/r?x",
            "",
        ] {
            assert!(Registry::parse(text).is_err(), "{text}");
        }
        let dir = tempfile::tempdir().unwrap();
        let real = fs::canonicalize(dir.path()).unwrap();
        assert_eq!(
            Registry::parse(dir.path().to_str().unwrap()),
            Ok(Registry::Local(real))
        );
        assert!(Registry::parse("./no/such/dir").is_err());
    }

    #[test]
    fn an_index_is_for_this_protocol_and_names_plain_files() {
        let ok = Index::parse(&index("git-1.2.0-t.tar.gz", PROTOCOL_VERSION)).unwrap();
        assert_eq!(ok.packages["git"].version, Version::new(1, 2, 0));
        let other = Index::parse(&index("a.tar.gz", PROTOCOL_VERSION + 1)).unwrap_err();
        assert!(other.contains("this vett speaks"), "{other}");
        for file in ["../x", "a/b", "", "-o", ".x", "a?b"] {
            assert!(
                Index::parse(&index(file, PROTOCOL_VERSION)).is_err(),
                "{file}"
            );
        }
        let newer = format!(r#"{{"schema":2,"protocol":{PROTOCOL_VERSION}}}"#);
        assert!(Index::parse(&newer).unwrap_err().contains("update vett"));
    }

    #[test]
    fn a_source_sum_changes_with_any_file_and_takes_no_links() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), "one").unwrap();
        let sum = |listing: &str| source_sha256(dir.path(), listing.as_bytes());
        let first = sum("100644 blob x\ta\0").unwrap();
        assert_ne!(first, sum("100755 blob x\ta\0").unwrap(), "the mode");
        fs::write(dir.path().join("a"), "two").unwrap();
        assert_ne!(first, sum("100644 blob x\ta\0").unwrap(), "the content");
        std::os::unix::fs::symlink("a", dir.path().join("l")).unwrap();
        assert!(sum("120000 blob x\tl\0").is_err());
        assert!(sum("100644 blob x\tl\0").is_err());
        assert!(sum("100644 blob x\tgone\0").is_err());
    }

    #[test]
    fn only_newer_versions_are_updates() {
        let v = Version::new(1, 2, 0);
        assert!(is_newer(&v, "1.1.9") && is_newer(&v, "not a version"));
        assert!(!is_newer(&v, "1.2.0") && !is_newer(&v, "2.0.0"));
    }

    #[test]
    fn packages_an_earlier_vett_shipped_are_known_unless_replaced() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let dir = paths.packages_dir().join("git");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&paths.data_dir).unwrap();
        fs::write(dir.join("bin"), "shipped").unwrap();
        fs::write(
            dir.join("package.ron"),
            r#"(name: "git", version: "1.0.0", binary: "bin")"#,
        )
        .unwrap();
        let hash = hash_file(&dir.join("bin")).unwrap();
        let record = format!(r#"{{"git":{{"binary":"{hash}","manifest":"m"}}}}"#);
        fs::write(paths.data_dir.join("first-party.json"), record).unwrap();
        let known = Origins::load(&paths).unwrap();
        assert_eq!(known.packages["git"].version, "1.0.0");
        known.save().unwrap();
        assert_eq!(Origins::load(&paths).unwrap().packages, known.packages);

        fs::remove_file(paths.data_dir.join("packages.json")).unwrap();
        fs::write(dir.join("bin"), "mine").unwrap();
        assert!(Origins::load(&paths).unwrap().packages.is_empty());
    }
}
