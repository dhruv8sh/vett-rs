//! System clipboard copy helper with a prompt-file fallback when no clipboard tool exists.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClipboardError {
    #[error("no clipboard tool found (tried pbcopy, wl-copy, xclip, xsel)")]
    NotFound,
    #[error("cannot start clipboard tool `{program}`: {message}")]
    Spawn { program: String, message: String },
    #[error("clipboard tool `{program}` failed: {message}")]
    Failed { program: String, message: String },
}

/// Chooses the clipboard command for the host environment.
pub fn clipboard_command<'a>(
    is_macos: bool,
    has_wayland: bool,
    which: impl Fn(&str) -> Option<PathBuf>,
) -> Option<(PathBuf, &'a [&'a str])> {
    if is_macos {
        return which("pbcopy").map(|p| (p, &[][..]));
    }
    if has_wayland && let Some(p) = which("wl-copy") {
        return Some((p, &[][..]));
    }
    if let Some(p) = which("xclip") {
        return Some((p, &["-selection", "clipboard"][..]));
    }
    if let Some(p) = which("xsel") {
        return Some((p, &["--clipboard", "--input"][..]));
    }
    None
}

/// Copies `text` to the system clipboard using the detected tool.
pub fn copy(text: &str) -> Result<(), ClipboardError> {
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let (program, args) = clipboard_command(cfg!(target_os = "macos"), has_wayland, |name| {
        which::which(name).ok()
    })
    .ok_or(ClipboardError::NotFound)?;
    copy_with(text, &program, args)
}

/// Runs `spawn`, retrying briefly on ETXTBSY ("Text file busy").
///
/// A freshly written executable can be briefly unexecutable while another
/// thread's fork still holds an inherited write fd to it (before its exec
/// closes it). The window is tiny, so a few short retries resolve it.
pub(crate) fn spawn_retrying_busy<T>(
    mut spawn: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut attempt = 0;
    loop {
        match spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 20 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(10 * attempt));
            }
            other => return other,
        }
    }
}

/// Copies `text` using an explicit clipboard `program` and `args`.
pub fn copy_with(text: &str, program: &Path, args: &[&str]) -> Result<(), ClipboardError> {
    let name = program.display().to_string();
    let mut child = spawn_retrying_busy(|| {
        Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    })
    .map_err(|e| ClipboardError::Spawn {
        program: name.clone(),
        message: e.to_string(),
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| ClipboardError::Failed {
                program: name.clone(),
                message: e.to_string(),
            })?;
    }
    let status = child.wait().map_err(|e| ClipboardError::Failed {
        program: name.clone(),
        message: e.to_string(),
    })?;
    if !status.success() {
        return Err(ClipboardError::Failed {
            program: name,
            message: format!("exit status {status}"),
        });
    }
    Ok(())
}

/// Writes `text` to a private file (`0600`) under `dir` when clipboard copy is unavailable.
pub fn write_prompt_fallback(dir: &Path, task: &str, text: &str) -> std::io::Result<PathBuf> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let safe_slug: String = task
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let stem = if safe_slug.is_empty() {
        "task"
    } else {
        &safe_slug
    };
    let path = dir.join(format!("prompt-{stem}.md"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(text.as_bytes())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_platform_clipboard_tools() {
        let found = |want: &'static str| {
            move |name: &str| (name == want).then(|| PathBuf::from(format!("/usr/bin/{name}")))
        };
        assert_eq!(
            clipboard_command(true, false, found("pbcopy")),
            Some((PathBuf::from("/usr/bin/pbcopy"), &[][..]))
        );
        assert_eq!(
            clipboard_command(false, true, found("wl-copy")),
            Some((PathBuf::from("/usr/bin/wl-copy"), &[][..]))
        );
        assert_eq!(
            clipboard_command(false, false, found("xclip")),
            Some((
                PathBuf::from("/usr/bin/xclip"),
                &["-selection", "clipboard"][..]
            ))
        );
        assert_eq!(
            clipboard_command(false, false, found("xsel")),
            Some((
                PathBuf::from("/usr/bin/xsel"),
                &["--clipboard", "--input"][..]
            ))
        );
        assert_eq!(clipboard_command(false, false, |_| None), None);
    }

    #[test]
    fn spawn_retries_text_file_busy_then_succeeds() {
        let mut calls = 0;
        let got = spawn_retrying_busy(|| {
            calls += 1;
            if calls < 3 {
                Err(std::io::Error::from(std::io::ErrorKind::ExecutableFileBusy))
            } else {
                Ok(calls)
            }
        });
        assert_eq!(got.unwrap(), 3);

        let err = spawn_retrying_busy::<()>(|| Err(std::io::ErrorKind::NotFound.into()));
        assert_eq!(err.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn copies_stdin_and_writes_fallback_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("copied");
        let tool = dir.path().join("fake-clip");
        std::fs::write(
            &tool,
            format!(
                "#!/bin/sh\ncat > '{}'\n",
                out.display().to_string().replace('\'', "'\\''")
            ),
        )
        .unwrap();
        std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();

        copy_with("hello codex", &tool, &[]).unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "hello codex");

        let fallback = write_prompt_fallback(&dir.path().join("launchers"), "fix/a", "p").unwrap();
        assert!(fallback.ends_with("prompt-fix-a.md"));
        assert_eq!(std::fs::read_to_string(&fallback).unwrap(), "p");
    }

    #[test]
    fn returns_without_waiting_on_forked_clipboard_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("copied");
        let pidfile = dir.path().join("daemon.pid");
        let tool = dir.path().join("fake-wl-copy");
        std::fs::write(
            &tool,
            format!(
                "#!/bin/sh\ncat > '{}'\nsleep 30 &\necho $! > '{}'\n",
                out.display().to_string().replace('\'', "'\\''"),
                pidfile.display().to_string().replace('\'', "'\\''"),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();

        let start = std::time::Instant::now();
        copy_with("hello wayland", &tool, &[]).unwrap();
        let elapsed = start.elapsed();

        if let Ok(pid) = std::fs::read_to_string(&pidfile)
            && !pid.trim().is_empty()
        {
            let _ = Command::new("kill").arg(pid.trim()).status();
        }
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "copy_with blocked on background child for {elapsed:?}"
        );
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "hello wayland");
    }
}
