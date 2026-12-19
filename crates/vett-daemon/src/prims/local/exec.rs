//! `exec.run`: one program, argv only (never a shell), in a project, with an allowlisted
//! environment, a timeout that kills its whole process group, and capped output.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};
use vett_engine::{Cx, ErrKind, LuauType, PrimError};

use super::confine::Roots;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Bytes kept of each of stdout and stderr when `max_output` is absent.
pub const DEFAULT_OUTPUT: u64 = 1024 * 1024;
/// The most bytes kept of each stream, whatever `max_output` says.
pub const MAX_OUTPUT: u64 = 16 * 1024 * 1024;

/// Variables passed on from the daemon's environment; everything else is cleared.
const PASSED_ENV: &[&str] = &["PATH", "HOME", "LANG", "TERM", "TMPDIR", "USER"];

/// What to run.
#[derive(Debug, Clone, Default, Serialize, Deserialize, LuauType)]
pub struct ExecReq {
    /// The program and its arguments. `argv[1]` is the program: a name looked up in `PATH`,
    /// or a path. Never run through a shell.
    pub argv: Vec<String>,
    /// The working directory, inside a project; default: the project root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Extra environment variables (on top of PATH, HOME, LANG, LC_*, TERM, TMPDIR, USER).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Default 60000 (one minute), at most 600000 (ten minutes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Bytes kept of each of stdout and stderr; default 1 MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u64>,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub struct ExecDto {
    /// The exit code; `nil` when a signal ended the program (or the timeout did).
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// Whether stdout or stderr was cut at `max_output`.
    pub truncated: bool,
    /// Whether the timeout killed the program.
    pub timed_out: bool,
    pub duration_ms: u64,
}

/// What `exec.run` would run. Environment values are left out: they may be secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub struct ExecPreviewDto {
    pub would_call: String,
    pub program: String,
    pub argv: Vec<String>,
    pub cwd: String,
    pub env_keys: Vec<String>,
    pub timeout_ms: u64,
}

/// A checked run: resolved program, cwd and environment.
#[derive(Debug, Clone)]
pub struct Plan {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    pub timeout: Duration,
    pub max_output: u64,
}

impl Plan {
    pub fn preview(&self, argv: &[String]) -> ExecPreviewDto {
        ExecPreviewDto {
            would_call: "exec.run".into(),
            program: self.program.display().to_string(),
            argv: argv.to_vec(),
            cwd: self.cwd.display().to_string(),
            env_keys: self
                .env
                .iter()
                .map(|(k, _)| k.to_string_lossy().into_owned())
                .collect(),
            timeout_ms: u64::try_from(self.timeout.as_millis()).unwrap_or(u64::MAX),
        }
    }
}

/// Fails with `Denied` unless the caller may run `program` (a project's packages only what
/// `vett trust --allow-exec` listed).
pub fn check_allowed(cx: &Cx, program: &str) -> Result<(), PrimError> {
    if cx.exec_allowed(program) {
        Ok(())
    } else {
        Err(PrimError::new(
            ErrKind::Denied,
            format!(
                "`{program}` is not in this project's exec allowlist; allow it with \
                 `vett trust --allow-exec {program}`"
            ),
        ))
    }
}

/// Whether the daemon's variable `key` is passed on.
fn passed(key: &str) -> bool {
    PASSED_ENV.contains(&key) || key.starts_with("LC_")
}

/// Variables a script may not set: they change which code a program loads.
fn forbidden(key: &str) -> bool {
    key.starts_with("LD_") || key.starts_with("DYLD_")
}

/// Checks `req` and resolves it, with `base` the daemon's own environment. Touches nothing.
pub fn plan(
    roots: &Roots,
    req: &ExecReq,
    base: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<Plan, PrimError> {
    let (program, args) = req
        .argv
        .split_first()
        .ok_or_else(|| PrimError::invalid_args("`argv` is empty: name a program"))?;
    if program.is_empty() || req.argv.iter().any(|a| a.contains('\0')) {
        return Err(PrimError::invalid_args(
            "`argv` has an empty program or a NUL byte",
        ));
    }
    let cwd = match &req.cwd {
        Some(c) => roots.existing(c)?,
        None => roots.existing(".")?,
    };
    if !cwd.is_dir() {
        return Err(PrimError::invalid_args(format!(
            "`{}` is not a directory",
            cwd.display()
        )));
    }
    let mut env: Vec<(OsString, OsString)> = base
        .into_iter()
        .filter(|(k, _)| k.to_str().is_some_and(passed))
        .collect();
    // The program is looked up in the daemon's PATH, not one the script sets.
    let path = env
        .iter()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.clone());
    for (k, v) in &req.env {
        if k.is_empty() || k.contains('=') || k.contains('\0') || v.contains('\0') {
            return Err(PrimError::invalid_args(format!(
                "`{k}` is not a valid environment variable"
            )));
        }
        if forbidden(k) {
            return Err(PrimError::new(
                ErrKind::Denied,
                format!("`{k}` may not be set: it changes which code a program loads"),
            ));
        }
        env.retain(|(ek, _)| ek != k.as_str());
        env.push((k.into(), v.into()));
    }
    env.sort();
    let program_path = resolve(program, path, &cwd)?;
    let timeout = req
        .timeout_ms
        .map_or(DEFAULT_TIMEOUT, Duration::from_millis)
        .min(MAX_TIMEOUT);
    Ok(Plan {
        program: program_path,
        args: args.to_vec(),
        cwd,
        env,
        timeout,
        max_output: req.max_output.unwrap_or(DEFAULT_OUTPUT).min(MAX_OUTPUT),
    })
}

fn resolve(program: &str, path: Option<OsString>, cwd: &Path) -> Result<PathBuf, PrimError> {
    let found = if program.contains('/') {
        let p = cwd.join(program);
        which::which_in(&p, None::<&str>, cwd)
    } else {
        which::which_in(program, path, cwd)
    };
    found.map_err(|_| PrimError::not_found(format!("program `{program}` not found")))
}

/// Runs `plan`. Its process group is killed when the timeout passes (and once the program
/// exits, so nothing it started outlives the call).
pub async fn run(plan: Plan) -> Result<ExecDto, PrimError> {
    let mut cmd = tokio::process::Command::new(&plan.program);
    cmd.args(&plan.args)
        .current_dir(&plan.cwd)
        .env_clear()
        .envs(plan.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let started = Instant::now();
    let mut child = cmd.spawn().map_err(|e| {
        PrimError::external(format!("cannot start `{}`: {e}", plan.program.display()))
            .retryable(false)
    })?;
    // The child leads its own group, so its pid is the group id.
    let pgid = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(rustix::process::Pid::from_raw);
    let out = child.stdout.take();
    let err = child.stderr.take();
    let cap = plan.max_output;
    let work = async {
        let (o, e, status) = tokio::join!(capped(out, cap), capped(err, cap), child.wait());
        (o, e, status)
    };
    let result = tokio::time::timeout(plan.timeout, work).await;
    if let Some(pgid) = pgid {
        // The group may already be gone; nothing to do then.
        let _ = rustix::process::kill_process_group(pgid, rustix::process::Signal::KILL);
    }
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    #[allow(clippy::single_match_else, reason = "two outcomes, both spelled out")]
    match result {
        Ok(((stdout, t1), (stderr, t2), status)) => {
            let status = status.map_err(|e| PrimError::external(format!("wait failed: {e}")))?;
            Ok(ExecDto {
                status: status.code(),
                stdout,
                stderr,
                truncated: t1 || t2,
                timed_out: false,
                duration_ms,
            })
        }
        Err(_) => {
            let _ = child.wait().await;
            Ok(ExecDto {
                status: None,
                stdout: String::new(),
                stderr: format!("killed after {}ms (timeout)", plan.timeout.as_millis()),
                truncated: false,
                timed_out: true,
                duration_ms,
            })
        }
    }
}

/// Reads `r` to the end, keeping the first `cap` bytes (the rest is drained so the program
/// never blocks on a full pipe).
async fn capped<R: AsyncRead + Unpin>(r: Option<R>, cap: u64) -> (String, bool) {
    let Some(mut r) = r else {
        return (String::new(), false);
    };
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut chunk = vec![0u8; 8192];
    loop {
        match r.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = usize::try_from(cap)
                    .unwrap_or(usize::MAX)
                    .saturating_sub(kept.len());
                if n > room {
                    truncated = true;
                }
                kept.extend_from_slice(&chunk[..n.min(room)]);
            }
        }
    }
    (String::from_utf8_lossy(&kept).into_owned(), truncated)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use vett_engine::{Caller, Caps, Journal, Services, Source};

    use super::super::confine::tests::setup;
    use super::*;

    fn req(argv: &[&str]) -> ExecReq {
        ExecReq {
            argv: argv.iter().map(|s| (*s).to_string()).collect(),
            ..ExecReq::default()
        }
    }

    fn base() -> Vec<(OsString, OsString)> {
        std::env::vars_os().collect()
    }

    fn cx(source: Source, allow: &[&str]) -> Cx {
        let allow: Arc<[Arc<str>]> = allow.iter().map(|a| Arc::<str>::from(*a)).collect();
        Cx::new(
            Arc::new(Services::new()),
            Arc::new(Journal::new(4)),
            Caller::new("t", source),
            Caps::all(),
        )
        .with_exec_allow(allow)
    }

    #[test]
    fn project_callers_run_only_allowlisted_programs() {
        let root: Arc<Path> = Arc::from(Path::new("/r"));
        let p = cx(Source::Project { root }, &["cargo"]);
        assert!(check_allowed(&p, "cargo").is_ok());
        let e = check_allowed(&p, "rm").unwrap_err();
        assert_eq!(e.kind, ErrKind::Denied);
        assert!(e.message.contains("`rm`") && e.message.contains("vett trust --allow-exec"));
        assert!(check_allowed(&p, "/usr/bin/cargo").is_err());
        assert!(check_allowed(&cx(Source::UserGlobal, &[]), "rm").is_ok());
        assert!(check_allowed(&cx(Source::FirstParty, &[]), "anything").is_ok());
    }

    #[test]
    fn plans_check_argv_cwd_and_env() {
        let (t, r) = setup();
        assert_eq!(
            plan(&r, &req(&[]), base()).unwrap_err().kind,
            ErrKind::InvalidArgs
        );
        let mut q = req(&["sh", "-c", "true"]);
        q.cwd = Some("../outside".into());
        assert_eq!(plan(&r, &q, base()).unwrap_err().kind, ErrKind::Denied);
        q.cwd = Some("src/lib.rs".into());
        assert_eq!(plan(&r, &q, base()).unwrap_err().kind, ErrKind::InvalidArgs);
        q.cwd = Some("src".into());
        let p = plan(&r, &q, base()).unwrap();
        assert_eq!(p.cwd, t.path().join("proj/src").canonicalize().unwrap());
        assert!(p.program.is_absolute());
        q.env.insert("LD_PRELOAD".into(), "/x.so".into());
        assert_eq!(plan(&r, &q, base()).unwrap_err().kind, ErrKind::Denied);
        q.env.clear();
        q.env.insert("A=B".into(), "x".into());
        assert_eq!(plan(&r, &q, base()).unwrap_err().kind, ErrKind::InvalidArgs);
        assert_eq!(
            plan(&r, &req(&["no-such-program-vett"]), base())
                .unwrap_err()
                .kind,
            ErrKind::NotFound
        );
    }

    #[test]
    fn timeouts_are_bounded_and_preview_hides_env_values() {
        let (_t, r) = setup();
        let mut q = req(&["sh"]);
        q.timeout_ms = Some(u64::MAX);
        q.env.insert("TOKEN".into(), "hunter2".into());
        let p = plan(&r, &q, base()).unwrap();
        assert_eq!(p.timeout, MAX_TIMEOUT);
        let pv = p.preview(&q.argv);
        assert!(pv.env_keys.contains(&"TOKEN".to_string()));
        assert!(!serde_json::to_string(&pv).unwrap().contains("hunter2"));
    }

    #[test]
    fn the_program_is_looked_up_in_the_daemons_path_not_the_scripts() {
        let (t, r) = setup();
        let evil = t.path().join("proj/bin");
        std::fs::create_dir_all(&evil).unwrap();
        let mut q = req(&["ls"]);
        q.env.insert("PATH".into(), evil.display().to_string());
        let base = vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))];
        let p = plan(&r, &q, base).unwrap();
        assert!(!p.program.starts_with(&evil));
        // The script's PATH is still what the program sees.
        assert!(
            p.env
                .iter()
                .any(|(k, v)| k == "PATH" && *v == *evil.as_os_str())
        );
    }

    #[tokio::test]
    async fn runs_with_a_cleared_environment() {
        let (_t, r) = setup();
        let mut q = req(&["sh", "-c", "env"]);
        q.env.insert("VETT_X".into(), "1".into());
        let base = vec![
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (OsString::from("HOME"), OsString::from("/h")),
            (OsString::from("LC_ALL"), OsString::from("C")),
            (OsString::from("SECRET_TOKEN"), OsString::from("nope")),
            (OsString::from("SSH_AUTH_SOCK"), OsString::from("/s")),
        ];
        let out = run(plan(&r, &q, base).unwrap()).await.unwrap();
        assert_eq!(out.status, Some(0));
        assert!(out.stdout.contains("VETT_X=1"));
        assert!(out.stdout.contains("HOME=/h"));
        assert!(out.stdout.contains("LC_ALL=C"));
        assert!(!out.stdout.contains("SECRET_TOKEN"));
        assert!(!out.stdout.contains("SSH_AUTH_SOCK"));
    }

    #[tokio::test]
    async fn reports_status_and_stderr() {
        let (_t, r) = setup();
        let out = run(plan(&r, &req(&["sh", "-c", "echo oops >&2; exit 3"]), base()).unwrap())
            .await
            .unwrap();
        assert_eq!(out.status, Some(3));
        assert_eq!(out.stderr, "oops\n");
        assert!(!out.timed_out && !out.truncated);
    }

    #[tokio::test]
    async fn no_shell_is_involved() {
        let (_t, r) = setup();
        let out = run(plan(&r, &req(&["echo", "$HOME", ";", "rm"]), base()).unwrap())
            .await
            .unwrap();
        assert_eq!(out.stdout, "$HOME ; rm\n");
    }

    #[tokio::test]
    async fn output_is_truncated() {
        let (_t, r) = setup();
        let mut q = req(&["sh", "-c", "head -c 100000 /dev/zero | tr '\\0' x"]);
        q.max_output = Some(10);
        let out = run(plan(&r, &q, base()).unwrap()).await.unwrap();
        assert_eq!(out.stdout, "xxxxxxxxxx");
        assert!(out.truncated);
        assert_eq!(out.status, Some(0), "the rest was drained, not blocked on");
    }

    #[tokio::test]
    async fn timeout_kills_the_process_group() {
        let (t, r) = setup();
        let marker = t.path().join("proj/marker");
        // A grandchild that would write the marker after the timeout.
        let script = format!("(sleep 1; touch {}) & sleep 30", marker.display());
        let mut q = req(&["sh", "-c", &script]);
        q.timeout_ms = Some(200);
        let started = Instant::now();
        let out = run(plan(&r, &q, base()).unwrap()).await.unwrap();
        assert!(out.timed_out);
        assert_eq!(out.status, None);
        assert!(started.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!marker.exists(), "the grandchild was killed with its group");
    }
}
