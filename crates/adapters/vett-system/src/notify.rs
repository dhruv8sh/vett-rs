//! Desktop notifications through `notify-send` (libnotify), run with an argument vector,
//! never a shell. Each notification runs detached on a thread of its own and is killed after
//! [`NOTIFY_TIMEOUT`]. A notification with an action URL waits (`--wait`) for its `Open`
//! action and then opens the URL with the browser command (`apps.browser`, else
//! `xdg-open`). Without `notify-send`: a no-op notifier that warns once.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use vett_core::error::{PortError, PortErrorKind};
use vett_core::notify::{Notification, Urgency};
use vett_core::ports::Notifier;

/// The longest a notification process may live (one with an action waits for a click).
pub const NOTIFY_TIMEOUT: Duration = Duration::from_secs(300);
/// The action's id, as `notify-send` prints it when clicked.
pub const ACTION: &str = "open";

fn clean(text: &str, max: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .take(max)
        .collect()
}

/// How long the notification stays up, in milliseconds.
fn expire_ms(urgency: Urgency) -> u32 {
    match urgency {
        Urgency::Low => 5_000,
        Urgency::Normal => 10_000,
        Urgency::Critical => 30_000,
    }
}

/// The arguments `notify-send` gets (after its own name). The title and body come after
/// `--`, so neither is ever read as an option.
pub fn notify_send_args(n: &Notification) -> Vec<OsString> {
    let mut args = vec![
        "--app-name=vett".to_string(),
        format!("--urgency={}", n.urgency.as_str()),
        format!("--expire-time={}", expire_ms(n.urgency)),
    ];
    let tag: String = n
        .tag
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(64)
        .collect();
    if !tag.is_empty() {
        args.push(format!("--category=vett.{tag}"));
    }
    if n.action_url.is_some() {
        args.push(format!("--action={ACTION}=Open"));
        args.push("--wait".to_string());
    }
    args.push("--".to_string());
    args.push(clean(&n.title, 200));
    args.push(clean(&n.body, 1000));
    args.into_iter().map(OsString::from).collect()
}

/// The command that opens `url`: `open_with` (the browser setting) with the URL last, else
/// `xdg-open` (`open` on macOS).
pub fn opener_argv(open_with: &[String], url: &str) -> Vec<String> {
    let mut argv = if open_with.is_empty() {
        vec![
            if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            }
            .to_string(),
        ]
    } else {
        open_with.to_vec()
    };
    argv.push(url.to_string());
    argv
}

/// Shows notifications by running `notify-send` (or a stand-in at `program`).
pub struct NotifySend {
    program: PathBuf,
    timeout: Duration,
}

impl NotifySend {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            timeout: NOTIFY_TIMEOUT,
        }
    }

    /// Replaces [`NOTIFY_TIMEOUT`].
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn program(&self) -> &Path {
        &self.program
    }
}

/// Waits for `child` up to `timeout`, killing it after; true when it exited by itself.
fn wait_or_kill(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Spawns `cmd`, retrying briefly while the executable is busy (ETXTBSY): a program that was
/// just written (or is being replaced) stays "busy" while another thread's fork still holds
/// the write handle it inherited, until that child execs.
fn spawn_retrying(cmd: &mut Command) -> std::io::Result<Child> {
    let mut attempt = 0;
    loop {
        match cmd.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 10 => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

/// Runs the opener for `url`, detached; reaps it on a thread.
fn open_url(open_with: &[String], url: &str) {
    let argv = opener_argv(open_with, url);
    let spawned = spawn_retrying(
        Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    );
    match spawned {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = wait_or_kill(&mut child, Duration::from_secs(60));
            });
        }
        Err(e) => tracing::warn!(%e, opener = %argv[0], "cannot open the notification's URL"),
    }
}

impl Notifier for NotifySend {
    fn notify(&self, n: &Notification) -> Result<(), PortError> {
        let mut child = spawn_retrying(
            Command::new(&self.program)
                .args(notify_send_args(n))
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )
        .map_err(|e| {
            PortError::new(
                PortErrorKind::Missing,
                format!("cannot run {}: {e}", self.program.display()),
            )
        })?;
        let timeout = self.timeout;
        let url = n.action_url.clone();
        let open_with = n.open_with.clone();
        std::thread::spawn(move || {
            let exited = wait_or_kill(&mut child, timeout);
            let mut out = String::new();
            if let Some(mut stdout) = child.stdout.take() {
                let _ = stdout.read_to_string(&mut out);
            }
            if exited
                && let Some(url) = url
                && out.lines().any(|l| l.trim() == ACTION)
            {
                open_url(&open_with, &url);
            }
        });
        Ok(())
    }
}

/// Shows nothing; warns once (per notifier) the first time it is asked.
pub struct NoopNotifier {
    why: String,
    warned: AtomicBool,
}

impl NoopNotifier {
    pub fn new(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            warned: AtomicBool::new(false),
        }
    }
}

impl Notifier for NoopNotifier {
    fn notify(&self, _n: &Notification) -> Result<(), PortError> {
        if !self.warned.swap(true, Ordering::SeqCst) {
            tracing::warn!(why = %self.why, "cannot show desktop notifications");
        }
        Ok(())
    }
}

/// `notify-send` found on `PATH`, else a no-op.
pub fn system_notifier() -> Box<dyn Notifier> {
    match which::which("notify-send") {
        Ok(path) => Box::new(NotifySend::new(path)),
        Err(_) => Box::new(NoopNotifier::new(
            "notify-send (libnotify) is not installed",
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        let tmp = dir.join(format!(".{name}.tmp"));
        std::fs::write(&tmp, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        path
    }

    fn wait_for(path: &Path) -> String {
        for _ in 0..200 {
            if let Ok(text) = std::fs::read_to_string(path)
                && text.ends_with("<end>\n")
            {
                return text;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{} was never written", path.display());
    }

    fn drafted() -> Notification {
        Notification::new(
            "review.drafted",
            "vett: review drafted — acme/widget#7".into(),
            "request changes · 2 comments".into(),
            Urgency::Normal,
        )
        .with_url(Some("https://github.com/acme/widget/pull/7".into()))
    }

    #[test]
    fn args_carry_app_urgency_expiry_and_the_action() {
        let args: Vec<String> = notify_send_args(&drafted())
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        assert_eq!(
            args,
            [
                "--app-name=vett",
                "--urgency=normal",
                "--expire-time=10000",
                "--category=vett.review.drafted",
                "--action=open=Open",
                "--wait",
                "--",
                "vett: review drafted — acme/widget#7",
                "request changes · 2 comments",
            ]
        );
    }

    #[test]
    fn without_a_url_there_is_no_action_and_no_wait() {
        let mut n = Notification::new("t", "-rf title".into(), "a\u{7}b".into(), Urgency::Low);
        n.action_url = None;
        let args: Vec<String> = notify_send_args(&n)
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        assert!(
            !args
                .iter()
                .any(|a| a == "--wait" || a.starts_with("--action"))
        );
        assert!(args.contains(&"--urgency=low".to_string()));
        // The title comes after `--`, never read as an option.
        let dash = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[dash + 1], "-rf title");
        assert_eq!(args[dash + 2], "a b");
    }

    #[test]
    fn opener_appends_the_url() {
        assert_eq!(
            opener_argv(&["firefox".into(), "--new-tab".into()], "https://x"),
            ["firefox", "--new-tab", "https://x"]
        );
        assert_eq!(opener_argv(&[], "https://x").last().unwrap(), "https://x");
    }

    #[test]
    fn a_fake_notify_send_gets_the_argv_and_a_clicked_action_opens_the_url() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("argv.log");
        let opened = dir.path().join("opened.log");
        let fake = script(
            dir.path(),
            "notify-send",
            &format!(
                "for a in \"$@\"; do printf '%s\\n' \"$a\" >> '{}'; done\necho '<end>' >> '{}'\necho open",
                log.display(),
                log.display()
            ),
        );
        let browser = script(
            dir.path(),
            "browser",
            &format!(
                "printf '%s\\n' \"$@\" > '{0}.tmp'; echo '<end>' >> '{0}.tmp'; mv '{0}.tmp' '{0}'",
                opened.display()
            ),
        );
        let mut n = drafted();
        n.open_with = vec![browser.display().to_string(), "--flag".into()];
        let started = Instant::now();
        NotifySend::new(&fake).notify(&n).unwrap();
        // Never blocks the caller.
        assert!(started.elapsed() < Duration::from_secs(2));
        let argv = wait_for(&log);
        assert!(
            argv.starts_with("--app-name=vett\n--urgency=normal\n"),
            "{argv}"
        );
        assert!(
            argv.contains("--action=open=Open\n--wait\n--\nvett: review drafted"),
            "{argv}"
        );
        assert_eq!(
            wait_for(&opened),
            "--flag\nhttps://github.com/acme/widget/pull/7\n<end>\n"
        );
    }

    #[test]
    fn a_hanging_notify_send_is_killed_after_the_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let fake = script(
            dir.path(),
            "notify-send",
            &format!("echo $$ > '{}'\nexec sleep 30", pid_file.display()),
        );
        let notifier = NotifySend::new(&fake).with_timeout(Duration::from_millis(300));
        notifier.notify(&drafted()).unwrap();
        let mut pid = String::new();
        for _ in 0..100 {
            pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if pid.ends_with('\n') {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid = pid.trim().to_owned();
        for _ in 0..100 {
            // Killed and reaped: `ps` (Linux and macOS) no longer lists it.
            let out = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&out.stdout);
            if state.trim().is_empty() || state.trim().starts_with('Z') {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("notify-send {pid} still runs after the timeout");
    }

    #[test]
    fn a_missing_program_is_reported_and_the_noop_never_fails() {
        let e = NotifySend::new("/nonexistent/vett-test/notify-send")
            .notify(&drafted())
            .unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Missing);
        let noop = NoopNotifier::new("test");
        noop.notify(&drafted()).unwrap();
        noop.notify(&drafted()).unwrap();
    }
}
