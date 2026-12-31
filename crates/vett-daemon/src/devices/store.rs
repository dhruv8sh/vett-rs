//! Paired devices on disk: `<dir>/devices.json`, 0600 in a 0700 directory.
//! Only SHA-256 hashes of device tokens are stored (tokens are 256 random
//! bits, so a fast hash is enough: there is nothing to brute-force).

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};
use vett_api::DEFAULT_PORT;
use vett_engine::Reach;

use super::{random_hex, sha256_hex};

/// What a device may do. The person at the computer chooses it when pairing; every request
/// is held to it by [`super::gate`], and by the primitives its package calls reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// See the packages' pages.
    Read,
    /// Also run actions and commands that change something.
    Write,
    /// Also start coding agents on this computer. Never builds or programs.
    Launch,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Launch => "launch",
        }
    }

    /// The scope `vett device pair` asked for; `launch` implies `write`.
    pub fn from_flags(write: bool, launch: bool) -> Self {
        match (write, launch) {
            (_, true) => Self::Launch,
            (true, false) => Self::Write,
            (false, false) => Self::Read,
        }
    }

    /// Whether this scope includes everything `needed` allows.
    pub fn allows(self, needed: Self) -> bool {
        self.rank() >= needed.rank()
    }

    /// How far the primitives its package calls lead to may go.
    pub fn reach(self) -> Reach {
        match self {
            Self::Read => Reach::Read,
            Self::Write => Reach::Change,
            Self::Launch => Reach::Launch,
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Read => 0,
            Self::Write => 1,
            Self::Launch => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub scope: Scope,
    pub created_at: String,
    token_sha256: String,
}

/// Whether the listener runs, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Access {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_port")]
    pub port: u16,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

impl Default for Access {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_PORT,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    access: Access,
    #[serde(default)]
    devices: Vec<Device>,
}

pub struct DeviceStore {
    path: PathBuf,
    file: RwLock<File>,
    /// Set when the file could not be read: refuse everything.
    refusing: bool,
}

impl DeviceStore {
    pub fn open(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let path = dir.join("devices.json");
        let file = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<File>(&bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => File::default(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            path,
            file: RwLock::new(file),
            refusing: false,
        })
    }

    /// A store that authenticates nothing and saves nothing.
    pub fn refusing(dir: &Path) -> Self {
        Self {
            path: dir.join("devices.json"),
            file: RwLock::default(),
            refusing: true,
        }
    }

    /// The device holding `token`, if any.
    pub fn authenticate(&self, token: &str) -> Option<Device> {
        if self.refusing || token.is_empty() {
            return None;
        }
        let hash = sha256_hex(token);
        let file = self.read();
        let mut devices = file.devices.iter();
        devices.find(|d| d.token_sha256 == hash).cloned()
    }

    /// Adds a device; returns it and its token (shown once, never stored).
    pub fn add(
        &self,
        name: &str,
        scope: Scope,
        created_at: String,
    ) -> io::Result<(Device, String)> {
        self.usable()?;
        let token = random_hex(32);
        let device = Device {
            id: random_hex(4),
            name: name.to_string(),
            scope,
            created_at,
            token_sha256: sha256_hex(&token),
        };
        let mut file = self.write();
        let mut next = file.clone();
        next.devices.push(device.clone());
        self.save(&next)?;
        *file = next;
        Ok((device, token))
    }

    pub fn access(&self) -> Access {
        self.read().access
    }

    pub fn set_access(&self, access: Access) -> io::Result<()> {
        self.usable()?;
        let mut file = self.write();
        let next = File {
            access,
            devices: file.devices.clone(),
        };
        self.save(&next)?;
        *file = next;
        Ok(())
    }

    fn usable(&self) -> io::Result<()> {
        if self.refusing {
            return Err(io::Error::other(
                "paired devices are unavailable; see the daemon log",
            ));
        }
        Ok(())
    }

    /// Removes the device with this id, or the only one with this name.
    pub fn revoke(&self, id_or_name: &str) -> io::Result<Option<Device>> {
        let mut file = self.write();
        let devices = &file.devices;
        let by_id = devices.iter().position(|d| d.id == id_or_name);
        let by_name = || {
            let mut named = devices
                .iter()
                .enumerate()
                .filter(|(_, d)| d.name == id_or_name);
            match (named.next(), named.next()) {
                (Some((i, _)), None) => Some(i),
                _ => None,
            }
        };
        let Some(index) = by_id.or_else(by_name) else {
            return Ok(None);
        };
        let mut next = file.clone();
        let removed = next.devices.remove(index);
        self.save(&next)?;
        *file = next;
        Ok(Some(removed))
    }

    pub fn list(&self) -> Vec<Device> {
        self.read().devices.clone()
    }

    fn save(&self, file: &File) -> io::Result<()> {
        let text = serde_json::to_vec_pretty(file)?;
        let tmp = self.path.with_extension("json.tmp");
        let _ = fs::remove_file(&tmp);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(&text)?;
        file.sync_all()?;
        fs::rename(&tmp, &self.path)
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, File> {
        self.file
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, File> {
        self.file
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_authenticate_revoke_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::open(dir.path()).unwrap();
        let (pixel, token) = store.add("Pixel", Scope::Read, "t".into()).unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(store.authenticate(&token), Some(pixel.clone()));
        assert_eq!(store.authenticate("nope"), None);
        assert_eq!(store.authenticate(""), None);

        let text = fs::read_to_string(dir.path().join("devices.json")).unwrap();
        assert!(!text.contains(&token), "the token itself is never stored");
        let mode = fs::metadata(dir.path().join("devices.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        let reopened = DeviceStore::open(dir.path()).unwrap();
        assert_eq!(reopened.authenticate(&token), Some(pixel.clone()));

        assert_eq!(reopened.revoke("Pixel").unwrap(), Some(pixel));
        assert_eq!(reopened.authenticate(&token), None);
        assert_eq!(DeviceStore::open(dir.path()).unwrap().list(), []);
    }

    #[test]
    fn devices_are_off_until_enabled_and_that_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::open(dir.path()).unwrap();
        assert!(!store.access().enabled);
        let on = Access {
            enabled: true,
            port: 9000,
        };
        store.set_access(on).unwrap();
        store.add("Pixel", Scope::Read, "t".into()).unwrap();
        let again = DeviceStore::open(dir.path()).unwrap();
        assert_eq!((again.access(), again.list().len()), (on, 1));
        assert!(DeviceStore::refusing(dir.path()).set_access(on).is_err());
    }

    #[test]
    fn revoke_by_name_needs_a_unique_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = DeviceStore::open(dir.path()).unwrap();
        let (a, _) = store.add("phone", Scope::Read, "t".into()).unwrap();
        store.add("phone", Scope::Read, "t".into()).unwrap();
        assert_eq!(store.revoke("phone").unwrap(), None);
        assert_eq!(store.revoke(&a.id).unwrap(), Some(a));
    }

    #[test]
    fn a_corrupt_file_fails_to_open() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("devices.json"), "{").unwrap();
        assert!(DeviceStore::open(dir.path()).is_err());
        let refusing = DeviceStore::refusing(dir.path());
        assert!(refusing.add("x", Scope::Read, "t".into()).is_err());
    }
}
