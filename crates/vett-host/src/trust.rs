//! Approved packages: the binary's hash and the capabilities the person agreed to.
//!
//! Package binaries are ordinary programs and are **not sandboxed**: whatever the person
//! can do, they can do. Capabilities only limit what a package may ask vett to do. The
//! hash pins which program was approved; a changed binary, or a manifest asking for more,
//! does not run until approved again.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use vett_engine::Caps;

use crate::files::{FileError, write_atomic};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub hash: String,
    pub permissions: Vec<String>,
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
    pub fn allows(&self, name: &str, hash: &str, caps: Caps) -> bool {
        self.get(name).is_some_and(|a| {
            a.hash == hash && Caps::parse_all(&a.permissions).is_ok_and(|ok| ok.contains(caps))
        })
    }

    pub fn approve(&mut self, name: &str, hash: &str, caps: Caps) -> Result<(), FileError> {
        self.stored.packages.insert(
            name.to_owned(),
            Approval {
                hash: hash.to_owned(),
                permissions: caps.names().map(str::to_owned).collect(),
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
        assert!(!store.allows("p", &hash, Caps::empty()));
        store.approve("p", &hash, Caps::UI | Caps::EXEC).unwrap();
        let mut store = TrustStore::load(file).unwrap();
        assert!(store.allows("p", &hash, Caps::UI));
        assert!(!store.allows("p", &hash, Caps::AGENT), "asks for more");
        assert!(!store.allows("p", "other", Caps::UI));
        assert!(store.forget("p").unwrap());
        assert!(!store.allows("p", &hash, Caps::UI));
    }
}
