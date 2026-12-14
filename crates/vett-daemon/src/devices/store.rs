//! Paired devices on disk: `<dir>/devices.json`, 0600 in a 0700 directory.
//! Only SHA-256 hashes of device tokens are stored (tokens are 256 random
//! bits, so a fast hash is enough: there is nothing to brute-force).

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use super::{random_hex, sha256_hex};

/// What a device may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Read projects, tasks, PRs, reviews and events.
    Read,
    /// Also post and cancel reviews, cancel builds, change tasks.
    Write,
    /// Also start work on this computer: start reviews, launch agent sessions.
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

#[derive(Default, Serialize, Deserialize)]
struct File {
    devices: Vec<Device>,
}

pub struct DeviceStore {
    path: PathBuf,
    devices: RwLock<Vec<Device>>,
    /// Set when the file could not be read: refuse everything.
    refusing: bool,
}

impl DeviceStore {
    pub fn open(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let path = dir.join("devices.json");
        let devices = match fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice::<File>(&bytes)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
                    .devices
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            path,
            devices: RwLock::new(devices),
            refusing: false,
        })
    }

    /// A store that authenticates nothing and saves nothing.
    pub fn refusing(dir: &Path) -> Self {
        Self {
            path: dir.join("devices.json"),
            devices: RwLock::new(Vec::new()),
            refusing: true,
        }
    }

    /// The device holding `token`, if any.
    pub fn authenticate(&self, token: &str) -> Option<Device> {
        if self.refusing || token.is_empty() {
            return None;
        }
        let hash = sha256_hex(token);
        self.read().iter().find(|d| d.token_sha256 == hash).cloned()
    }

    /// Adds a device; returns it and its token (shown once, never stored).
    pub fn add(
        &self,
        name: &str,
        scope: Scope,
        created_at: String,
    ) -> io::Result<(Device, String)> {
        if self.refusing {
            return Err(io::Error::other(
                "paired devices are unavailable; see the daemon log",
            ));
        }
        let token = random_hex(32);
        let device = Device {
            id: random_hex(4),
            name: name.to_string(),
            scope,
            created_at,
            token_sha256: sha256_hex(&token),
        };
        let mut devices = self.write();
        let mut next = devices.clone();
        next.push(device.clone());
        self.save(&next)?;
        *devices = next;
        Ok((device, token))
    }

    /// Removes the device with this id, or the only one with this name.
    pub fn revoke(&self, id_or_name: &str) -> io::Result<Option<Device>> {
        let mut devices = self.write();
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
        let mut next = devices.clone();
        let removed = next.remove(index);
        self.save(&next)?;
        *devices = next;
        Ok(Some(removed))
    }

    pub fn list(&self) -> Vec<Device> {
        self.read().clone()
    }

    fn save(&self, devices: &[Device]) -> io::Result<()> {
        let text = serde_json::to_vec_pretty(&File {
            devices: devices.to_vec(),
        })?;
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

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Vec<Device>> {
        self.devices
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Vec<Device>> {
        self.devices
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
