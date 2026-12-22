//! Where vett keeps its config, data and runtime files.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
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
    #[error("{} is not a private directory: {reason}", path.display())]
    NotPrivate { path: PathBuf, reason: String },
    #[error("cannot create {}: {source}", path.display())]
    CreateDir { path: PathBuf, source: io::Error },
}

impl PathsError {
    pub fn hint(&self) -> &'static str {
        match self {
            Self::NoHome => "set VETT_HOME to a writable directory",
            Self::SocketTooLong { .. } => {
                "set VETT_RUNTIME_DIR (or VETT_HOME) to a shorter directory"
            }
            Self::NotPrivate { .. } => {
                "set VETT_RUNTIME_DIR to a directory only you can access (yours, mode 0700)"
            }
            Self::CreateDir { .. } => "set VETT_RUNTIME_DIR (or VETT_HOME) to a writable directory",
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
        let mut paths = if let Some(home) = non_empty("VETT_HOME") {
            Self::from_home(Path::new(&home))
        } else {
            let dirs = directories::ProjectDirs::from("", "", "vett").ok_or(PathsError::NoHome)?;
            let runtime_dir = dirs.runtime_dir().map_or_else(
                || {
                    std::env::temp_dir()
                        .join(format!("vett-{}", rustix::process::getuid().as_raw()))
                },
                Path::to_path_buf,
            );
            Self {
                config_dir: dirs.config_dir().to_path_buf(),
                data_dir: dirs.data_dir().to_path_buf(),
                runtime_dir,
            }
        };
        if let Some(runtime) = non_empty("VETT_RUNTIME_DIR") {
            paths.runtime_dir = PathBuf::from(runtime);
        }
        paths.check_socket_len()?;
        Ok(paths)
    }

    pub fn socket(&self) -> PathBuf {
        self.runtime_dir.join("vett.sock")
    }

    /// The tab-model protocol socket (`vett-protocol`, newline-delimited JSON).
    pub fn models_socket(&self) -> PathBuf {
        self.runtime_dir.join("vett-models.sock")
    }

    /// Which project packages the person trusts (`vett trust`).
    pub fn trust_file(&self) -> PathBuf {
        self.data_dir.join("trust.json")
    }

    /// The person's own Luau packages: `<config>/lua/<package>/init.luau`.
    pub fn lua_dir(&self) -> PathBuf {
        self.config_dir.join("lua")
    }

    pub fn pid_file(&self) -> PathBuf {
        self.runtime_dir.join("vett.pid")
    }

    /// Written by a daemon that failed to start, removed by one that started.
    pub fn startup_error_file(&self) -> PathBuf {
        self.runtime_dir.join("startup-error.json")
    }

    /// What loads and where the other config files are.
    pub fn root_config_file(&self) -> PathBuf {
        self.config_dir.join("vett.ron")
    }

    /// Installed packages: `<config>/packages/<name>/`.
    pub fn packages_dir(&self) -> PathBuf {
        self.config_dir.join("packages")
    }

    /// Which package binaries the person approved (`vett package trust`).
    pub fn package_trust_file(&self) -> PathBuf {
        self.data_dir.join("package-trust.json")
    }

    /// The pre-RON config file, migrated to `config.ron` once.
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn db_file(&self) -> PathBuf {
        self.data_dir.join("vett.db")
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

    /// Every socket path fits the platform's limit (checked on the longest name).
    pub fn check_socket_len(&self) -> Result<(), PathsError> {
        for path in [self.socket(), self.models_socket()] {
            let len = path.as_os_str().len();
            if len > MAX_SOCKET_PATH {
                return Err(PathsError::SocketTooLong {
                    path,
                    len,
                    max: MAX_SOCKET_PATH,
                });
            }
        }
        Ok(())
    }
}

/// The user's own profile, persona and agent directories (read, never written, by vett).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserDirs {
    pub profiles: PathBuf,
    pub personas: PathBuf,
    pub agents: PathBuf,
}

/// `<config>/profiles`, `<config>/personas` and `~/.claude/agents`. With `VETT_HOME` set the
/// agents directory is `$VETT_HOME/.claude/agents`, so an isolated vett never reads the real home.
pub fn user_selection_dirs(paths: &Paths) -> Result<UserDirs, PathsError> {
    let home = match std::env::var_os("VETT_HOME").filter(|v| !v.is_empty()) {
        Some(home) => PathBuf::from(home),
        None => directories::BaseDirs::new()
            .ok_or(PathsError::NoHome)?
            .home_dir()
            .to_path_buf(),
    };
    Ok(UserDirs {
        profiles: paths.config_dir.join("profiles"),
        personas: paths.config_dir.join("personas"),
        agents: home.join(".claude/agents"),
    })
}

/// Creates `dir` with mode 0700 if it does not exist; otherwise requires it to be private
/// (see [`check_private_dir`]). A directory vett did not create is never chmod-ed.
pub fn ensure_private_dir(dir: &Path) -> Result<(), PathsError> {
    let create_err = |path: &Path| {
        let path = path.to_path_buf();
        move |source| PathsError::CreateDir { path, source }
    };
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent).map_err(create_err(parent))?;
    }
    match DirBuilder::new().mode(0o700).create(dir) {
        // Ours: undo whatever the umask took away.
        Ok(()) => {
            fs::set_permissions(dir, Permissions::from_mode(0o700)).map_err(create_err(dir))?;
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(create_err(dir)(e)),
    }
    check_private_dir(dir).map(|_| ())
}

/// Read-only check that `dir` is a real directory (not a symlink), owned by the current user,
/// with mode exactly 0700. `Ok(false)` if it does not exist.
pub fn check_private_dir(dir: &Path) -> Result<bool, PathsError> {
    let refuse = |reason: String| PathsError::NotPrivate {
        path: dir.to_path_buf(),
        reason,
    };
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(refuse(format!("cannot inspect it: {e}"))),
    };
    if meta.file_type().is_symlink() {
        return Err(refuse("it is a symbolic link".into()));
    }
    if !meta.is_dir() {
        return Err(refuse("it is not a directory".into()));
    }
    let uid = rustix::process::getuid().as_raw();
    if meta.uid() != uid {
        return Err(refuse(format!(
            "it is owned by uid {}, not by you (uid {uid})",
            meta.uid()
        )));
    }
    let mode = meta.mode() & 0o777;
    if mode != 0o700 {
        return Err(refuse(format!("its mode is {mode:04o}, not 0700")));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::{Paths, PathsError, check_private_dir, ensure_private_dir};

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
    fn vett_home_relocates_everything() {
        let p = Paths::resolve_from(env(&[("VETT_HOME", "/tmp/h")])).unwrap();
        assert_eq!(p, Paths::from_home(Path::new("/tmp/h")));
        assert_eq!(p.socket(), PathBuf::from("/tmp/h/run/vett.sock"));
        assert_eq!(p.db_file(), PathBuf::from("/tmp/h/data/vett.db"));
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
            ("VETT_HOME", "/tmp/h"),
            ("VETT_RUNTIME_DIR", "/tmp/r"),
        ]))
        .unwrap();
        assert_eq!(p.socket(), PathBuf::from("/tmp/r/vett.sock"));
        assert_eq!(p.data_dir, PathBuf::from("/tmp/h/data"));
    }

    #[test]
    fn empty_env_values_are_ignored() {
        let p =
            Paths::resolve_from(env(&[("VETT_HOME", "/tmp/h"), ("VETT_RUNTIME_DIR", "")])).unwrap();
        assert_eq!(p.socket(), PathBuf::from("/tmp/h/run/vett.sock"));
    }

    #[test]
    fn overlong_socket_path_is_rejected_with_hint() {
        let long = format!("/tmp/{}", "x".repeat(120));
        let err = Paths::resolve_from(env(&[("VETT_HOME", &long)])).unwrap_err();
        assert!(matches!(err, PathsError::SocketTooLong { .. }));
        assert!(err.hint().contains("VETT_RUNTIME_DIR"));
    }

    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    fn dir_with_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new().mode(mode).create(path).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn ensure_private_dir_creates_missing_dirs_as_0700() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("a/run");
        assert!(!check_private_dir(&dir).unwrap());
        ensure_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert!(check_private_dir(&dir).unwrap());
    }

    #[test]
    fn existing_private_dir_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("run");
        dir_with_mode(&dir, 0o700);
        ensure_private_dir(&dir).unwrap();
        assert!(check_private_dir(&dir).unwrap());
    }

    #[test]
    fn existing_dir_with_wrong_mode_is_refused_and_not_chmodded() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("run");
        dir_with_mode(&dir, 0o755);
        let err = ensure_private_dir(&dir).unwrap_err();
        assert!(matches!(err, PathsError::NotPrivate { .. }), "{err}");
        assert!(err.to_string().contains("0755"), "{err}");
        assert!(err.hint().contains("VETT_RUNTIME_DIR"));
        assert_eq!(mode(&dir), 0o755);
        assert!(check_private_dir(&dir).is_err());
    }

    #[test]
    fn symlink_is_refused_even_to_a_private_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("real");
        dir_with_mode(&target, 0o700);
        let link = tmp.path().join("run");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let err = ensure_private_dir(&link).unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert!(check_private_dir(&link).is_err());
    }

    #[test]
    fn regular_file_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("run");
        std::fs::write(&file, "").unwrap();
        let err = check_private_dir(&file).unwrap_err();
        assert!(err.to_string().contains("not a directory"), "{err}");
    }

    // A directory owned by another user cannot be created without root, so the ownership
    // check is not covered here.
}
