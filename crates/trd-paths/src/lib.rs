//! Where trd keeps its config, data and runtime files.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Unix socket paths are limited to 104 bytes on macOS and 108 on Linux; stay well under both.
pub const MAX_SOCKET_PATH: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    #[error("cannot determine your home directory")]
    NoHome,
    #[error("socket path {} is {len} bytes long, but the limit is {max}", path.display())]
    SocketTooLong {
        path: PathBuf,
        len: usize,
        max: usize,
    },
}

impl PathsError {
    pub fn hint(&self) -> &'static str {
        match self {
            Self::NoHome => "set TRD_HOME to a writable directory",
            Self::SocketTooLong { .. } => {
                "set TRD_RUNTIME_DIR (or TRD_HOME) to a shorter directory"
            }
        }
    }
}

impl Paths {
    pub fn from_home(home: &Path) -> Self {
        Self {
            config_dir: home.join("config"),
            data_dir: home.join("data"),
            runtime_dir: home.join("run"),
        }
    }

    pub fn resolve() -> Result<Self, PathsError> {
        Self::resolve_from(|key| std::env::var_os(key))
    }

    pub fn resolve_from(env: impl Fn(&str) -> Option<OsString>) -> Result<Self, PathsError> {
        let non_empty = |key: &str| env(key).filter(|v| !v.is_empty());
        let mut paths = if let Some(home) = non_empty("TRD_HOME") {
            Self::from_home(Path::new(&home))
        } else {
            let dirs = directories::ProjectDirs::from("", "", "trd").ok_or(PathsError::NoHome)?;
            let runtime_dir = dirs.runtime_dir().map_or_else(
                || std::env::temp_dir().join(format!("trd-{}", rustix::process::getuid().as_raw())),
                Path::to_path_buf,
            );
            Self {
                config_dir: dirs.config_dir().to_path_buf(),
                data_dir: dirs.data_dir().to_path_buf(),
                runtime_dir,
            }
        };
        if let Some(runtime) = non_empty("TRD_RUNTIME_DIR") {
            paths.runtime_dir = PathBuf::from(runtime);
        }
        paths.check_socket_len()?;
        Ok(paths)
    }

    pub fn socket(&self) -> PathBuf {
        self.runtime_dir.join("trd.sock")
    }

    pub fn pid_file(&self) -> PathBuf {
        self.runtime_dir.join("trd.pid")
    }

    /// Written by a daemon that failed to start, removed by one that started.
    pub fn startup_error_file(&self) -> PathBuf {
        self.runtime_dir.join("startup-error.json")
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn db_file(&self) -> PathBuf {
        self.data_dir.join("trd.db")
    }

    pub fn log_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn daemon_log(&self) -> PathBuf {
        self.log_dir().join("daemon.log")
    }

    pub fn managed_worktrees(&self) -> PathBuf {
        self.data_dir.join("worktrees")
    }

    pub fn check_socket_len(&self) -> Result<(), PathsError> {
        let path = self.socket();
        let len = path.as_os_str().len();
        if len > MAX_SOCKET_PATH {
            return Err(PathsError::SocketTooLong {
                path,
                len,
                max: MAX_SOCKET_PATH,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::{Paths, PathsError};

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn trd_home_relocates_everything() {
        let p = Paths::resolve_from(env(&[("TRD_HOME", "/tmp/h")])).unwrap();
        assert_eq!(p, Paths::from_home(Path::new("/tmp/h")));
        assert_eq!(p.socket(), PathBuf::from("/tmp/h/run/trd.sock"));
        assert_eq!(p.db_file(), PathBuf::from("/tmp/h/data/trd.db"));
        assert_eq!(p.config_file(), PathBuf::from("/tmp/h/config/config.toml"));
        assert_eq!(p.daemon_log(), PathBuf::from("/tmp/h/data/logs/daemon.log"));
        assert_eq!(
            p.managed_worktrees(),
            PathBuf::from("/tmp/h/data/worktrees")
        );
    }

    #[test]
    fn runtime_dir_override_applies_on_top() {
        let p = Paths::resolve_from(env(&[
            ("TRD_HOME", "/tmp/h"),
            ("TRD_RUNTIME_DIR", "/tmp/r"),
        ]))
        .unwrap();
        assert_eq!(p.socket(), PathBuf::from("/tmp/r/trd.sock"));
        assert_eq!(p.data_dir, PathBuf::from("/tmp/h/data"));
    }

    #[test]
    fn empty_env_values_are_ignored() {
        let p =
            Paths::resolve_from(env(&[("TRD_HOME", "/tmp/h"), ("TRD_RUNTIME_DIR", "")])).unwrap();
        assert_eq!(p.socket(), PathBuf::from("/tmp/h/run/trd.sock"));
    }

    #[test]
    fn overlong_socket_path_is_rejected_with_hint() {
        let long = format!("/tmp/{}", "x".repeat(120));
        let err = Paths::resolve_from(env(&[("TRD_HOME", &long)])).unwrap_err();
        assert!(matches!(err, PathsError::SocketTooLong { .. }));
        assert!(err.hint().contains("TRD_RUNTIME_DIR"));
    }
}
