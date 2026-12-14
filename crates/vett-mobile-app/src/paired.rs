//! The computer this phone is paired with, kept in the app's private storage
//! (`paired.json` in Android's internal data directory, which other apps
//! cannot read). The token in it is the phone's credential.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vett_client::RemoteEndpoint;

#[derive(Serialize, Deserialize)]
struct Saved {
    addr: String,
    fingerprint: String,
    token: String,
    /// `read` or `write`.
    scope: String,
}

/// A saved pairing.
#[derive(Debug, Clone)]
pub struct Paired {
    pub endpoint: RemoteEndpoint,
    pub scope: String,
}

fn file(dir: &Path) -> PathBuf {
    dir.join("paired.json")
}

/// The saved pairing in `dir`, if there is a readable one.
pub fn load(dir: &Path) -> Option<Paired> {
    let saved: Saved = serde_json::from_slice(&std::fs::read(file(dir)).ok()?).ok()?;
    Some(Paired {
        endpoint: RemoteEndpoint {
            addr: saved.addr,
            fingerprint: vett_client::parse_fingerprint(&saved.fingerprint)?,
            token: saved.token,
        },
        scope: saved.scope,
    })
}

pub fn save(dir: &Path, paired: &Paired) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let saved = Saved {
        addr: paired.endpoint.addr.clone(),
        fingerprint: vett_client::fingerprint_hex(&paired.endpoint.fingerprint),
        token: paired.endpoint.token.clone(),
        scope: paired.scope.clone(),
    };
    let tmp = dir.join("paired.json.tmp");
    write_private(
        &tmp,
        &serde_json::to_vec_pretty(&saved).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(tmp, file(dir))
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?
        .write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_round_trips_privately() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).is_none());
        let paired = Paired {
            endpoint: RemoteEndpoint {
                addr: "192.168.1.5:7643".into(),
                fingerprint: [7; 32],
                token: "t0k".into(),
            },
            scope: "write".into(),
        };
        save(dir.path(), &paired).unwrap();
        let back = load(dir.path()).unwrap();
        assert_eq!(back.endpoint, paired.endpoint);
        assert_eq!(back.scope, "write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(file(dir.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
