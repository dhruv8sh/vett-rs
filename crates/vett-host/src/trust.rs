//! Approved packages: the binary's hash and the capabilities the person agreed to.
//!
//! Package binaries are ordinary programs and are **not sandboxed**: whatever the person
//! can do, they can do. Capabilities only limit what a package may ask vett to do. The
//! hash pins which program was approved; a changed binary, or a manifest asking for more,
//! does not run until approved again.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use vett_engine::Caps;

use crate::files::{AddEntry, FileError, Manifest, write_atomic};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub hash: String,
    pub permissions: Vec<String>,
    #[serde(default)]
    pub exec: Vec<String>,
    #[serde(default)]
    pub plugins: Vec<String>,
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default)]
    pub adds: Vec<String>,
}

/// What a package asks vett for, as the person approves it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grant {
    pub caps: Caps,
    /// Programs it may run.
    pub exec: BTreeSet<String>,
    /// Method plugins: name, command line, and the hash of a program the package ships.
    pub plugins: BTreeSet<String>,
    /// Packages it adds to and calls.
    pub depends: BTreeSet<String>,
    /// What it adds to their pages.
    pub adds: BTreeSet<String>,
}

/// Before the hash of a plugin the package ships, at the end of how the plugin is written.
const PLUGIN_SUM: &str = " [sha256 ";

impl Grant {
    /// The hashes of the method plugins the package ships.
    pub(crate) fn plugin_sums(&self) -> impl Iterator<Item = &str> {
        self.plugins
            .iter()
            .filter_map(|p| p.rsplit_once(PLUGIN_SUM)?.1.strip_suffix(']'))
    }

    /// What `manifest` (in `dir`) asks for.
    pub fn of(dir: &Path, manifest: &Manifest) -> Result<Self, String> {
        let plugins = manifest
            .plugins
            .iter()
            .map(|p| {
                let mut wanted = p.describe();
                if let Some(program) = p.local_program(dir) {
                    let hash =
                        hash_file(&program).map_err(|e| format!("{}: {e}", program.display()))?;
                    let _ = write!(wanted, "{PLUGIN_SUM}{hash}]");
                }
                Ok(wanted)
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            caps: manifest.caps()?,
            exec: manifest.exec.iter().cloned().collect(),
            plugins,
            depends: manifest.depends.iter().cloned().collect(),
            adds: manifest.adds.iter().map(AddEntry::describe).collect(),
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    packages: BTreeMap<String, Approval>,
}

#[derive(Debug, Clone)]
pub struct TrustStore {
    path: PathBuf,
    stored: Stored,
}

impl TrustStore {
    /// A missing file is an empty store.
    pub fn load(path: PathBuf) -> Result<Self, FileError> {
        let stored = match fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| FileError::new(&path, e))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Stored::default(),
            Err(e) => return Err(FileError::new(&path, e)),
        };
        Ok(Self { path, stored })
    }

    pub fn get(&self, name: &str) -> Option<&Approval> {
        self.stored.packages.get(name)
    }

    /// Whether the binary is the approved one and asks for no more than was approved.
    pub fn allows(&self, name: &str, hash: &str, grant: &Grant) -> bool {
        self.get(name).is_some_and(|a| {
            a.hash == hash
                && Caps::parse_all(&a.permissions).is_ok_and(|ok| ok.contains(grant.caps))
                && grant.exec.iter().all(|p| a.exec.contains(p))
                && grant.plugins.iter().all(|p| a.plugins.contains(p))
                && grant.depends.iter().all(|p| a.depends.contains(p))
                && grant.adds.iter().all(|p| a.adds.contains(p))
        })
    }

    pub fn approve(&mut self, name: &str, hash: &str, grant: &Grant) -> Result<(), FileError> {
        self.stored.packages.insert(
            name.to_owned(),
            Approval {
                hash: hash.to_owned(),
                permissions: grant.caps.names().map(str::to_owned).collect(),
                exec: grant.exec.iter().cloned().collect(),
                plugins: grant.plugins.iter().cloned().collect(),
                depends: grant.depends.iter().cloned().collect(),
                adds: grant.adds.iter().cloned().collect(),
            },
        );
        self.save()
    }

    pub fn forget(&mut self, name: &str) -> Result<bool, FileError> {
        let had = self.stored.packages.remove(name).is_some();
        if had {
            self.save()?;
        }
        Ok(had)
    }

    fn save(&self) -> Result<(), FileError> {
        let bytes =
            serde_json::to_vec_pretty(&self.stored).map_err(|e| FileError::new(&self.path, e))?;
        write_atomic(&self.path, &bytes)
    }
}

/// SHA-256 of the file, in hex.
pub fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buf)? {
            0 => break,
            n => hasher.update(&buf[..n]),
        }
    }
    Ok(hex(&hasher.finalize()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_pins_the_hash_and_the_permissions() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("bin");
        fs::write(&bin, b"abc").unwrap();
        let hash = hash_file(&bin).unwrap();
        assert!(hash.starts_with("ba7816bf"), "{hash}");
        let file = d.path().join("trust.json");
        let mut store = TrustStore::load(file.clone()).unwrap();
        let grant = |caps| Grant {
            caps,
            ..Grant::default()
        };
        assert!(!store.allows("p", &hash, &grant(Caps::empty())));
        store
            .approve("p", &hash, &grant(Caps::UI | Caps::EXEC))
            .unwrap();
        let mut store = TrustStore::load(file).unwrap();
        assert!(store.allows("p", &hash, &grant(Caps::UI)));
        assert!(
            !store.allows("p", &hash, &grant(Caps::AGENT)),
            "asks for more"
        );
        assert!(!store.allows("p", "other", &grant(Caps::UI)));
        let more = Grant {
            exec: ["rm".to_owned()].into(),
            ..grant(Caps::EXEC)
        };
        assert!(!store.allows("p", &hash, &more), "a new program");
        for more in [
            Grant {
                depends: ["github".to_owned()].into(),
                ..grant(Caps::UI)
            },
            Grant {
                adds: ["`new` on page:github:prs, key T".to_owned()].into(),
                ..grant(Caps::UI)
            },
        ] {
            assert!(!store.allows("p", &hash, &more), "{more:?}");
            store.approve("p", &hash, &more).unwrap();
            assert!(store.allows("p", &hash, &more));
        }
        assert!(store.forget("p").unwrap());
        assert!(!store.allows("p", &hash, &grant(Caps::UI)));
    }
}
