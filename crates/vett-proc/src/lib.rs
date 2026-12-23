//! Runs external tools with a timeout and maps failures to `PortError`.

pub mod group;

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use vett_core::error::{PortError, PortErrorKind};

#[derive(Debug, Clone)]
pub struct Cmd {
    program: PathBuf,
    args: Vec<OsString>,
    cwd: Option<PathBuf>,
    env_remove: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    timeout: Duration,
    missing_hint: Option<String>,
    stdin: Option<Vec<u8>>,
    keep_last: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl ProcOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

impl Cmd {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env_remove: Vec::new(),
            env: Vec::new(),
            timeout: Duration::from_secs(60),
            missing_hint: None,
            stdin: None,
            keep_last: None,
        }
    }

    #[must_use]
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Removes `key` from the environment the program inherits.
    #[must_use]
    pub fn env_remove(mut self, key: impl Into<OsString>) -> Self {
        self.env_remove.push(key.into());
        self
    }

    /// Sets `key` for the program (after any [`Cmd::env_remove`]).
    #[must_use]
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub fn missing_hint(mut self, hint: impl Into<String>) -> Self {
        self.missing_hint = Some(hint.into());
        self
    }

    /// Feeds `input` to the program's standard input (closed afterwards). Without this
    /// the program's stdin is empty.
    #[must_use]
    pub fn stdin(mut self, input: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    /// Keeps only the last `bytes` of the program's standard output, however much it writes.
    #[must_use]
    pub fn keep_last(mut self, bytes: usize) -> Self {
        self.keep_last = Some(bytes);
        self
    }

    fn name(&self) -> String {
        self.program.file_name().map_or_else(
            || self.program.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    }

    pub async fn output(self) -> Result<ProcOutput, PortError> {
        let name = self.name();
        if let Some(dir) = &self.cwd
            && !dir.is_dir()
        {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("working directory {} does not exist", dir.display()),
            ));
        }
        let mut cmd = tokio::process::Command::new(&self.program);
        cmd.args(&self.args)
            .stdin(if self.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(dir) = &self.cwd {
            cmd.current_dir(dir);
        }
        for key in &self.env_remove {
            cmd.env_remove(key);
        }
        for (key, value) in &self.env {
            cmd.env(key, value);
        }
        let mut child = spawn_retrying(&mut cmd).await.map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                let err = PortError::new(
                    PortErrorKind::Missing,
                    format!("`{name}` is not installed or not on PATH"),
                );
                match &self.missing_hint {
                    Some(hint) => err.with_hint(hint.clone()),
                    None => err,
                }
            } else {
                PortError::internal(format!("cannot run `{name}`: {e}"))
            }
        })?;
        if let (Some(input), Some(mut pipe)) = (self.stdin.clone(), child.stdin.take()) {
            // Written concurrently so a large input cannot deadlock against full output
            // pipes. A program that exits without reading it just breaks the pipe.
            tokio::spawn(async move {
                use tokio::io::AsyncWriteExt;
                let _ = pipe.write_all(&input).await;
            });
        }
        match tokio::time::timeout(self.timeout, collect(child, self.keep_last)).await {
            Ok(Ok(out)) => Ok(ProcOutput {
                code: out.status.code(),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }),
            Ok(Err(e)) => Err(PortError::internal(format!("`{name}` failed: {e}"))),
            Err(_) => Err(PortError::new(
                PortErrorKind::Unavailable,
                format!("`{name}` timed out after {}s", self.timeout.as_secs_f32()),
            )),
        }
    }
}

/// Waits for `child`, reading its output: all of it, or the last `keep_last` bytes of stdout.
async fn collect(
    mut child: tokio::process::Child,
    keep_last: Option<usize>,
) -> io::Result<std::process::Output> {
    let Some((max, stdout)) = keep_last.and_then(|max| Some((max, child.stdout.take()?))) else {
        return child.wait_with_output().await;
    };
    // `wait_with_output` still reads stderr and reaps the child.
    let (out, tail) = tokio::join!(child.wait_with_output(), read_last(stdout, max));
    let mut out = out?;
    out.stdout = tail?;
    Ok(out)
}

/// The last `max` bytes of `from`, holding at most about twice that.
async fn read_last(mut from: impl tokio::io::AsyncRead + Unpin, max: usize) -> io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut tail = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let n = from.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        tail.extend_from_slice(&chunk[..n]);
        if tail.len() > max.saturating_mul(2) {
            tail.drain(..tail.len() - max);
        }
    }
    tail.drain(..tail.len().saturating_sub(max));
    Ok(tail)
}

/// Spawns `cmd`, retrying briefly while the executable is busy (ETXTBSY): a program that
/// was just written can stay "busy" while another thread's fork still holds the write
/// handle it inherited, until that child execs.
async fn spawn_retrying(cmd: &mut tokio::process::Command) -> io::Result<tokio::process::Child> {
    let mut attempt = 0;
    loop {
        match cmd.spawn() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && attempt < 10 => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use vett_core::error::PortErrorKind;

    use super::Cmd;

    #[tokio::test]
    async fn captures_stdout_stderr_and_exit_code() {
        let out = Cmd::new("sh")
            .args(["-c", "echo out; echo err >&2; exit 3"])
            .output()
            .await
            .unwrap();
        assert_eq!(out.code, Some(3));
        assert_eq!(out.stdout, "out\n");
        assert_eq!(out.stderr, "err\n");
        assert!(!out.success());
    }

    #[tokio::test]
    async fn keeps_only_the_end_of_a_large_output() {
        let out = Cmd::new("sh")
            .args([
                "-c",
                "i=0; while [ $i -lt 20000 ]; do echo line $i; i=$((i+1)); done; echo err >&2; exit 2",
            ])
            .keep_last(20)
            .output()
            .await
            .unwrap();
        assert_eq!(out.stdout, "ne 19998\nline 19999\n");
        assert_eq!((out.code, out.stderr.as_str()), (Some(2), "err\n"));
        let short = Cmd::new("echo").arg("hi").keep_last(100).output().await;
        assert_eq!(short.unwrap().stdout, "hi\n");
    }

    #[tokio::test]
    async fn feeds_stdin() {
        let out = Cmd::new("cat")
            .stdin("hello \u{1f600}\n")
            .output()
            .await
            .unwrap();
        assert_eq!(out.stdout, "hello \u{1f600}\n");
    }

    #[tokio::test]
    async fn runs_in_the_given_directory() {
        let dir = tempfile::tempdir().unwrap();
        let out = Cmd::new("pwd").cwd(dir.path()).output().await.unwrap();
        let printed = std::fs::canonicalize(out.stdout.trim()).unwrap();
        assert_eq!(printed, std::fs::canonicalize(dir.path()).unwrap());
    }

    #[tokio::test]
    async fn removes_requested_env_vars() {
        // HOME is set in any normal test environment; the child must not see it.
        assert!(std::env::var_os("HOME").is_some());
        let out = Cmd::new("sh")
            .args(["-c", "echo \"${HOME-unset}\""])
            .env_remove("HOME")
            .output()
            .await
            .unwrap();
        assert_eq!(out.stdout, "unset\n");
    }

    #[tokio::test]
    async fn sets_requested_env_vars() {
        let out = Cmd::new("sh")
            .args(["-c", "echo \"$VETT_PROC_TEST\""])
            .env_remove("VETT_PROC_TEST")
            .env("VETT_PROC_TEST", "set")
            .output()
            .await
            .unwrap();
        assert_eq!(out.stdout, "set\n");
    }

    #[tokio::test]
    async fn missing_program_is_reported_with_hint() {
        let err = Cmd::new("vett-definitely-not-installed")
            .missing_hint("install it")
            .output()
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Missing);
        assert!(err.message.contains("vett-definitely-not-installed"));
        assert_eq!(err.hint.as_deref(), Some("install it"));
    }

    #[tokio::test]
    async fn missing_cwd_is_reported_as_invalid() {
        let err = Cmd::new("pwd")
            .cwd("/nonexistent/vett-test-dir")
            .output()
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Invalid);
        assert!(err.message.contains("/nonexistent/vett-test-dir"));
    }

    #[tokio::test]
    async fn timeout_is_unavailable() {
        let err = Cmd::new("sleep")
            .arg("5")
            .timeout(Duration::from_millis(100))
            .output()
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Unavailable);
        assert!(err.message.contains("timed out"));
    }
}
