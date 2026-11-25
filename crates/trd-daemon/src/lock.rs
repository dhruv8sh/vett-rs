use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Held for the daemon's lifetime. The OS releases it when the process dies, so a crash never
/// leaves a stale lock behind (the pid file's contents may be stale, the lock never is).
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("trd daemon is already running (pid {pid})")]
    AlreadyRunning { pid: String },
    #[error("cannot lock {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
}

impl InstanceLock {
    pub fn acquire(path: &Path) -> Result<Self, LockError> {
        let io_err = |source| LockError::Io {
            path: path.to_path_buf(),
            source,
        };
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .map_err(io_err)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let pid = std::fs::read_to_string(path)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                return Err(LockError::AlreadyRunning {
                    pid: if pid.is_empty() {
                        "unknown".into()
                    } else {
                        pid
                    },
                });
            }
            Err(TryLockError::Error(e)) => return Err(io_err(e)),
        }
        file.set_len(0).map_err(io_err)?;
        write!(file, "{}", std::process::id()).map_err(io_err)?;
        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_reports_the_holder_pid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trd.pid");
        let held = InstanceLock::acquire(&path).unwrap();
        match InstanceLock::acquire(&path).unwrap_err() {
            LockError::AlreadyRunning { pid } => assert_eq!(pid, std::process::id().to_string()),
            other @ LockError::Io { .. } => panic!("unexpected {other:?}"),
        }
        drop(held);
        InstanceLock::acquire(&path).unwrap();
    }

    #[test]
    fn stale_pid_file_without_lock_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trd.pid");
        std::fs::write(&path, "999999").unwrap();
        InstanceLock::acquire(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
    }
}
