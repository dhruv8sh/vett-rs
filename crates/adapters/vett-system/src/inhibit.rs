//! Sleep inhibitors. On Linux: `systemd-inhibit`, which takes a logind
//! `sleep:idle` block inhibitor for as long as its child runs. Desktops and idle daemons
//! that honour logind inhibitors (GNOME, KDE, hypridle unless `ignore_dbus_inhibit` is
//! set) then neither idle-sleep nor suspend. Elsewhere, or without `systemd-inhibit`: a
//! no-op inhibitor that warns once.
//!
//! The child is `cat` reading a pipe from the daemon, not `sleep infinity`: when the daemon
//! dies without releasing, the pipe closes, `cat` ends and the inhibitor goes with it.

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::process::{Pid, Signal, kill_process_group};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::{InhibitGuard, SleepInhibitor};

/// Who the inhibitor is for, as logind lists it.
pub const WHO: &str = "vett";
/// What is inhibited.
pub const WHAT: &str = "sleep:idle";

/// `reason` on one line, without control characters, at most 200 characters.
fn clean_reason(reason: &str) -> String {
    let one_line: String = reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect();
    let trimmed = one_line.trim();
    if trimmed.is_empty() {
        "vett is working".to_string()
    } else {
        trimmed.to_string()
    }
}

/// The arguments `systemd-inhibit` gets (after its own name).
pub fn systemd_inhibit_args(reason: &str) -> Vec<OsString> {
    [
        format!("--what={WHAT}"),
        format!("--who={WHO}"),
        format!("--why={}", clean_reason(reason)),
        "--mode=block".to_string(),
        "cat".to_string(),
    ]
    .into_iter()
    .map(OsString::from)
    .collect()
}

/// Takes inhibitors by running `systemd-inhibit` (or a stand-in at `program`).
pub struct SystemdInhibitor {
    program: PathBuf,
}

impl SystemdInhibitor {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }
}

impl SleepInhibitor for SystemdInhibitor {
    fn acquire(&self, reason: &str) -> Result<Box<dyn InhibitGuard>, PortError> {
        let child = Command::new(&self.program)
            .args(systemd_inhibit_args(reason))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| {
                PortError::new(
                    PortErrorKind::Missing,
                    format!("cannot run {}: {e}", self.program.display()),
                )
            })?;
        Ok(Box::new(ChildGuard(Some(child))))
    }
}

/// The running `systemd-inhibit`; ending its process group releases the inhibitor.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn end(&mut self) {
        let Some(mut child) = self.0.take() else {
            return;
        };
        // Closing stdin ends `cat`; the signal makes sure.
        drop(child.stdin.take());
        if let Some(pgid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
            let _ = kill_process_group(pgid, Signal::TERM);
        }
        let _ = child.wait();
    }
}

impl InhibitGuard for ChildGuard {
    fn release(mut self: Box<Self>) {
        self.end();
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.end();
    }
}

/// Keeps nothing awake; warns once (per inhibitor) the first time it is asked.
pub struct NoopInhibitor {
    why: String,
    warned: AtomicBool,
}

impl NoopInhibitor {
    pub fn new(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            warned: AtomicBool::new(false),
        }
    }
}

struct NoGuard;

impl InhibitGuard for NoGuard {}

impl SleepInhibitor for NoopInhibitor {
    fn acquire(&self, _reason: &str) -> Result<Box<dyn InhibitGuard>, PortError> {
        if !self.warned.swap(true, Ordering::SeqCst) {
            tracing::warn!(why = %self.why, "cannot keep the machine awake");
        }
        Ok(Box::new(NoGuard))
    }
}

/// The best inhibitor here: `systemd-inhibit` found on `PATH` (Linux only), else a no-op.
pub fn system_inhibitor() -> Box<dyn SleepInhibitor> {
    if !cfg!(target_os = "linux") {
        return Box::new(NoopInhibitor::new(
            "keeping the machine awake is only supported on Linux",
        ));
    }
    match which::which("systemd-inhibit") {
        Ok(program) => Box::new(SystemdInhibitor::new(program)),
        Err(_) => Box::new(NoopInhibitor::new(
            "systemd-inhibit is not installed (logind is needed to keep the machine awake)",
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn args_ask_logind_for_a_blocking_sleep_and_idle_inhibitor() {
        let args = systemd_inhibit_args("2 reviews running");
        assert_eq!(
            args,
            [
                "--what=sleep:idle",
                "--who=vett",
                "--why=2 reviews running",
                "--mode=block",
                "cat"
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn the_reason_is_one_clean_line() {
        let args = systemd_inhibit_args("a\nb\u{1b}[31m");
        assert_eq!(args[2], OsString::from("--why=a b [31m"));
        assert_eq!(
            systemd_inhibit_args(" \n")[2],
            OsString::from("--why=vett is working")
        );
    }

    fn wait_for(path: &Path, what: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            if what(&text) || Instant::now() > deadline {
                return text;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A fake `systemd-inhibit` records its arguments, then runs `cat` until released.
    #[test]
    fn acquire_runs_the_program_and_release_ends_it() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let fake = dir.path().join("systemd-inhibit");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\necho \"$@\" > '{log}'\ncat\necho ended >> '{log}'\n",
                log = log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let guard = SystemdInhibitor::new(&fake)
            .acquire("1 build running")
            .unwrap();
        let text = wait_for(&log, |t| !t.is_empty());
        assert_eq!(
            text.trim(),
            "--what=sleep:idle --who=vett --why=1 build running --mode=block cat"
        );
        assert!(!text.contains("ended"));
        guard.release();
        // `cat` saw EOF (or the group was signalled): either way the program is gone.
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.starts_with("--what"), "{text}");
    }

    #[test]
    fn a_missing_program_is_missing() {
        let Err(e) = SystemdInhibitor::new("/nonexistent/vett-test/systemd-inhibit").acquire("x")
        else {
            panic!("acquired with a missing program");
        };
        assert_eq!(e.kind, PortErrorKind::Missing);
    }

    #[test]
    fn the_noop_inhibitor_always_succeeds() {
        let noop = NoopInhibitor::new("test");
        noop.acquire("a").unwrap().release();
        noop.acquire("b").unwrap().release();
        assert!(noop.warned.load(Ordering::SeqCst));
    }
}
