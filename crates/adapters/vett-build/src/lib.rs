//! Runs build commands locally: `sh -c` in a new process group, output appended to a log file.

use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use rustix::process::{Pid, Signal, kill_process_group};
use tokio::sync::Notify;
use vett_core::build::{BuildOutcome, StartedBuild};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::BuildRunner;

mod ssh;

pub use ssh::{SshHost, SshRemoteRunner};

/// How long a cancelled build gets after SIGTERM before its group is killed.
pub const KILL_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, Default, Clone)]
pub struct LocalRunner {
    /// The search path of the commands; none: this process's.
    path: Option<OsString>,
}

impl LocalRunner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Commands that call programs in `dir` find those, also when this process's search path
    /// lacks it. One that has it stays as it is.
    #[must_use]
    pub fn finding(dir: &Path) -> Self {
        let path = std::env::var_os("PATH").unwrap_or_default();
        Self {
            path: with(dir, &path),
        }
    }
}

/// `path` with `dir` first; `None`: it is in it.
fn with(dir: &Path, path: &OsStr) -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = std::env::split_paths(path).collect();
    if dirs.iter().any(|d| d == dir) {
        return None;
    }
    dirs.insert(0, dir.to_owned());
    std::env::join_paths(dirs).ok()
}

pub(crate) fn signal_group(pgid: Option<Pid>, signal: Signal) {
    if let Some(pgid) = pgid {
        // The group may already be gone; nothing to do then.
        let _ = kill_process_group(pgid, signal);
    }
}

#[async_trait]
impl BuildRunner for LocalRunner {
    async fn reap(&self, log: &Path) -> Result<usize, PortError> {
        let log = log.to_path_buf();
        tokio::task::spawn_blocking(move || vett_proc::group::reap(&log))
            .await
            .map_err(|e| PortError::internal(format!("cannot stop leftover builds: {e}")))
    }

    async fn start(
        &self,
        command: &str,
        cwd: &Path,
        log: &Path,
    ) -> Result<StartedBuild, PortError> {
        if !cwd.is_dir() {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("build directory {} does not exist", cwd.display()),
            ));
        }
        if let Some(dir) = log.parent() {
            std::fs::create_dir_all(dir).map_err(|e| {
                PortError::internal(format!("cannot create {}: {e}", dir.display()))
            })?;
        }
        // Build output may contain secrets: owner-only.
        let out = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(log)
            .map_err(|e| PortError::internal(format!("cannot open {}: {e}", log.display())))?;
        let err = out
            .try_clone()
            .map_err(|e| PortError::internal(format!("cannot open {}: {e}", log.display())))?;
        let mut sh = tokio::process::Command::new("sh");
        if let Some(path) = &self.path {
            sh.env("PATH", path);
        }
        let mut child = sh
            .arg("-c")
            .arg(command)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .process_group(0)
            .spawn()
            .map_err(|e| PortError::internal(format!("cannot start sh: {e}")))?;
        // The child leads its own group, so its pid is the group id.
        let pgid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        // The record lets the next daemon stop the group if this one dies while it runs.
        let record = vett_proc::group::Record::of(log, pgid);
        let cancelled = Arc::new(Notify::new());
        let trigger = cancelled.clone();
        let done = async move {
            let _record = record;
            tokio::select! {
                status = child.wait() => match status {
                    Ok(s) => match (s.code(), s.signal()) {
                        (Some(code), _) => BuildOutcome::Exited(code),
                        (None, Some(sig)) => BuildOutcome::Signalled(sig),
                        (None, None) => BuildOutcome::Error("unknown exit status".into()),
                    },
                    Err(e) => BuildOutcome::Error(e.to_string()),
                },
                () = cancelled.notified() => {
                    signal_group(pgid, Signal::TERM);
                    if tokio::time::timeout(KILL_GRACE, child.wait()).await.is_err() {
                        signal_group(pgid, Signal::KILL);
                        let _ = child.wait().await;
                    }
                    // Grandchildren that ignored SIGTERM, still in the group, go too.
                    signal_group(pgid, Signal::KILL);
                    BuildOutcome::Cancelled
                }
            }
        }
        .boxed();
        Ok(StartedBuild {
            // `notify_one` stores a permit, so a cancel before `done` is polled still counts.
            cancel: Box::new(move || trigger.notify_one()),
            done,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_is_put_first_unless_the_path_has_it() {
        let path = OsStr::new("/usr/bin:/bin");
        assert_eq!(with(Path::new("/bin"), path), None);
        let own = with(Path::new("/opt/vett"), path);
        assert_eq!(own.as_deref(), Some(OsStr::new("/opt/vett:/usr/bin:/bin")));
    }
}
