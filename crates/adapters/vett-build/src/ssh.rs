//! Runs builds on a remote host over SSH: the source tree is copied with rsync, the command
//! runs in a process group of its own there, and its output is appended to the local log.
//!
//! Every program is run from an argument vector. The remote side is driven through POSIX
//! `sh` commands whose every variable part is single-quoted. The remote host needs `sh`,
//! `mkdir`, `setsid` (util-linux), `kill`, `realpath` and `rsync`.

use std::fs::OpenOptions;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use rustix::process::{Pid, Signal};
use tokio::sync::Notify;
use vett_core::build::{BuildOutcome, StartedBuild, validate_artifact_path};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ports::{RemoteBuildRunner, RemoteStage, StartedRemoteBuild};
use vett_proc::Cmd;

use crate::{KILL_GRACE, signal_group};

/// How long staging (`mkdir`, the rsync copy) and fetching may take.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long a short remote command (kill, cleanup, a path check) may take.
const SHORT_TIMEOUT: Duration = Duration::from_secs(60);
/// The remote side of a fetch exits with this when a path leaves the tree.
const ESCAPES: i32 = 3;

/// One `[remote.NAME]` of `kind = "ssh"`.
#[derive(Debug, Clone)]
pub struct SshHost {
    /// The configured name (`--remote NAME`).
    pub name: String,
    /// What `ssh` connects to: `user@host`, or an alias from `~/.ssh/config`.
    pub host: String,
    /// Absolute directory on the host under which builds are staged; never `/`.
    pub root: String,
    /// Run the command under `mise exec --`.
    pub use_mise: bool,
    /// rsync `--exclude` patterns, relative.
    pub excludes: Vec<String>,
    /// Local directory for SSH control sockets; created owner-only.
    pub control_dir: PathBuf,
    pub ssh: PathBuf,
    pub rsync: PathBuf,
    /// How long a cancelled build gets after SIGTERM before its group is killed.
    pub kill_grace: Duration,
}

impl SshHost {
    pub fn new(
        name: impl Into<String>,
        host: impl Into<String>,
        root: impl Into<String>,
        control_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            name: name.into(),
            host: host.into(),
            root: root.into(),
            use_mise: false,
            excludes: Vec::new(),
            control_dir: control_dir.into(),
            ssh: PathBuf::from("ssh"),
            rsync: PathBuf::from("rsync"),
            kill_grace: KILL_GRACE,
        }
    }

    /// Refuses settings that could make vett write outside `root` or pass an option as the
    /// host.
    pub fn validate(&self) -> Result<(), PortError> {
        let invalid = |m: String| Err(PortError::new(PortErrorKind::Invalid, m));
        let n = &self.name;
        if self.host.is_empty()
            || self.host.starts_with('-')
            || self.host.contains(char::is_whitespace)
        {
            return invalid(format!("remote `{n}`: `host` must be a host name or alias"));
        }
        let root = self.root.trim_end_matches('/');
        if !self.root.starts_with('/') || root.is_empty() {
            return invalid(format!(
                "remote `{n}`: `root` must be an absolute directory other than `/`"
            ));
        }
        if self.root.split('/').any(|p| p == "..") {
            return invalid(format!("remote `{n}`: `root` must not contain `..`"));
        }
        for pattern in &self.excludes {
            if pattern.is_empty()
                || pattern.starts_with('/')
                || pattern.split('/').any(|p| p == "..")
            {
                return invalid(format!(
                    "remote `{n}`: exclude `{pattern}` must be a relative pattern without `..`"
                ));
            }
        }
        Ok(())
    }
}

pub struct SshRemoteRunner {
    host: SshHost,
}

/// `s` as one single-quoted word for POSIX `sh`.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A directory name made of `[A-Za-z0-9._-]`, never `.` or `..`.
fn dir_name(s: &str) -> String {
    let clean: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim_matches('.');
    if clean.is_empty() {
        "_".to_string()
    } else {
        clean.to_string()
    }
}

fn path_str<'a>(p: &'a Path, what: &str) -> Result<&'a str, PortError> {
    p.to_str().ok_or_else(|| {
        PortError::new(
            PortErrorKind::Invalid,
            format!("{what} {} is not valid UTF-8", p.display()),
        )
    })
}

/// The first line of a tool's error output, or its exit code.
fn failure(what: &str, code: Option<i32>, stderr: &str) -> String {
    match stderr.lines().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) => format!("{what}: {line}"),
        None => match code {
            Some(c) => format!("{what} exited with {c}"),
            None => format!("{what} was killed"),
        },
    }
}

impl SshRemoteRunner {
    pub fn new(host: SshHost) -> Result<Self, PortError> {
        host.validate()?;
        Ok(Self { host })
    }

    pub fn name(&self) -> &str {
        &self.host.name
    }

    /// Creates the control socket directory owner-only, and refuses one someone else owns.
    fn control_dir(&self) -> Result<&Path, PortError> {
        let dir = &self.host.control_dir;
        let err = |e: std::io::Error| {
            PortError::internal(format!("cannot prepare {}: {e}", dir.display()))
        };
        std::fs::create_dir_all(dir).map_err(err)?;
        let meta = std::fs::metadata(dir).map_err(err)?;
        if meta.uid() != rustix::process::getuid().as_raw() {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("{} belongs to another user", dir.display()),
            ));
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(err)?;
        Ok(dir)
    }

    /// The `-o` options every ssh call shares.
    fn ssh_options(&self) -> Result<Vec<String>, PortError> {
        let dir = path_str(self.control_dir()?, "control directory")?;
        Ok([
            "BatchMode=yes".to_string(),
            "ControlMaster=auto".to_string(),
            "ControlPersist=10m".to_string(),
            format!("ControlPath={dir}/%C"),
        ]
        .into_iter()
        .flat_map(|o| ["-o".to_string(), o])
        .collect())
    }

    /// `ssh [options] -n -T HOST -- REMOTE`.
    fn ssh_args(&self, remote: &str) -> Result<Vec<String>, PortError> {
        let mut args = self.ssh_options()?;
        args.extend([
            "-n".to_string(),
            "-T".to_string(),
            self.host.host.clone(),
            "--".to_string(),
            remote.to_string(),
        ]);
        Ok(args)
    }

    fn ssh_cmd(&self, remote: &str, timeout: Duration) -> Result<Cmd, PortError> {
        Ok(Cmd::new(&self.host.ssh)
            .args(self.ssh_args(remote)?)
            .timeout(timeout)
            .missing_hint("install OpenSSH's client (`ssh`)"))
    }

    /// Runs a short remote command; `Unavailable` with its error output when it fails.
    async fn ssh_ok(&self, remote: &str, what: &str) -> Result<(), PortError> {
        let out = self.ssh_cmd(remote, SHORT_TIMEOUT)?.output().await?;
        if out.success() {
            Ok(())
        } else {
            Err(PortError::new(
                PortErrorKind::Unavailable,
                failure(
                    &format!("{what} on `{}`", self.host.name),
                    out.code,
                    &out.stderr,
                ),
            ))
        }
    }

    /// The `-e` value rsync runs ssh with, quoted the way rsync splits it.
    fn rsync_shell(&self) -> Result<String, PortError> {
        let ssh = path_str(&self.host.ssh, "ssh program")?;
        let mut words = vec![quote(ssh)];
        words.extend(self.ssh_options()?.iter().map(|o| quote(o)));
        Ok(words.join(" "))
    }

    async fn rsync(&self, args: Vec<String>, what: &str) -> Result<(), PortError> {
        let out = Cmd::new(&self.host.rsync)
            .args(args)
            .timeout(TRANSFER_TIMEOUT)
            .missing_hint("install rsync")
            .output()
            .await?;
        if out.success() {
            Ok(())
        } else {
            Err(PortError::new(
                PortErrorKind::Unavailable,
                failure(
                    &format!("{what} `{}`", self.host.name),
                    out.code,
                    &out.stderr,
                ),
            ))
        }
    }

    /// `<root>/<project>/<job>`.
    fn job_dir(&self, stage: &RemoteStage) -> String {
        format!(
            "{}/{}/{}",
            self.host.root.trim_end_matches('/'),
            dir_name(&stage.project),
            stage.job
        )
    }

    /// The remote command: from the job's working directory, in a new session (so a new
    /// process group whose id is written to `pid_file`), run the build with `sh -c`.
    fn run_script(&self, cwd: &str, pid_file: &str, command: &str) -> String {
        let mise = if self.host.use_mise {
            "mise exec -- "
        } else {
            ""
        };
        let inner = format!("echo $$ > {}; exec {mise}sh -c \"$1\"", quote(pid_file));
        format!(
            "cd {} && exec setsid -w sh -c {} vett {}",
            quote(cwd),
            quote(&inner),
            quote(command)
        )
    }

    /// Waits for the build's ssh process. Cancelling TERMs the remote group, then KILLs it
    /// after the grace period, then kills the local ssh. Afterwards the pid file is removed
    /// (best effort); the staged source stays for `fetch`.
    ///
    /// While it runs, two records next to `log` let a daemon that replaces a dead one stop it
    /// (`reap`): the remote pid file's path, and the local ssh's process group. The first is
    /// forgotten only once the build ended or the host took the kill: a daemon that exits
    /// while it runs, or cannot reach the host, leaves it for the next one.
    fn watch(
        &self,
        mut child: tokio::process::Child,
        pid_file: &str,
        log: &Path,
    ) -> Result<StartedBuild, PortError> {
        let local_group = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        let remote_record = RemoteRecord::new(log, pid_file);
        let local_record = vett_proc::group::Record::of(log, local_group);
        // No `--`: dash's `kill` (Debian's and Ubuntu's `sh`) reads every argument after the
        // signal as a pid, so `--` is an "Illegal number" and nothing is signalled. A leading
        // `-` after the signal is a process group in every shell.
        let kill = |signal: &str| {
            format!(
                "p=$(cat {} 2>/dev/null) && kill -{signal} -\"$p\" 2>/dev/null; true",
                quote(pid_file)
            )
        };
        let term = self.ssh_cmd(&kill("TERM"), SHORT_TIMEOUT)?;
        let hard = self.ssh_cmd(&kill("KILL"), SHORT_TIMEOUT)?;
        let cleanup = self.ssh_cmd(&format!("rm -f -- {}", quote(pid_file)), SHORT_TIMEOUT)?;
        let grace = self.host.kill_grace;
        let name = self.host.name.clone();
        let cancelled = Arc::new(Notify::new());
        let trigger = cancelled.clone();
        let done = async move {
            // Whether nothing can be left running on the host.
            let mut stopped = true;
            let outcome = tokio::select! {
                status = child.wait() => match status {
                    Ok(s) => match (s.code(), s.signal()) {
                        (Some(code), _) => BuildOutcome::Exited(code),
                        (None, Some(sig)) => BuildOutcome::Signalled(sig),
                        (None, None) => BuildOutcome::Error("unknown exit status".into()),
                    },
                    Err(e) => BuildOutcome::Error(e.to_string()),
                },
                () = cancelled.notified() => {
                    stopped = term.output().await.is_ok_and(|o| o.success());
                    if tokio::time::timeout(grace, child.wait()).await.is_err() {
                        stopped |= hard.output().await.is_ok_and(|o| o.success());
                        if tokio::time::timeout(grace, child.wait()).await.is_err() {
                            signal_group(local_group, Signal::KILL);
                            let _ = child.wait().await;
                        }
                    }
                    BuildOutcome::Cancelled
                }
            };
            if stopped {
                match cleanup.output().await {
                    Ok(o) if o.success() => {}
                    Ok(o) => tracing::warn!(remote = %name, "cleanup failed: {}", o.stderr.trim()),
                    Err(e) => tracing::warn!(remote = %name, "cleanup failed: {e}"),
                }
                if let Some(record) = remote_record {
                    record.forget();
                }
            } else {
                // The pid file stays too: `reap` needs it.
                tracing::warn!(remote = %name, "could not stop the build: it may still run");
            }
            drop(local_record);
            outcome
        }
        .boxed();
        Ok(StartedBuild {
            // `notify_one` stores a permit, so a cancel before `done` is polled still counts.
            cancel: Box::new(move || trigger.notify_one()),
            done,
        })
    }

    fn open_log(log: &Path) -> Result<(std::fs::File, std::fs::File), PortError> {
        if let Some(dir) = log.parent() {
            std::fs::create_dir_all(dir).map_err(|e| {
                PortError::internal(format!("cannot create {}: {e}", dir.display()))
            })?;
        }
        let open_err =
            |e: std::io::Error| PortError::internal(format!("cannot open {}: {e}", log.display()));
        // Build output may contain secrets: owner-only.
        let out = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(log)
            .map_err(open_err)?;
        let err = out.try_clone().map_err(open_err)?;
        Ok((out, err))
    }
}

/// `<log>.remote`: names the remote pid file of the build logging to `log` while it runs.
fn remote_record_path(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".remote");
    PathBuf::from(name)
}

/// Names a running build's remote pid file until it is known to have ended. Dropping it
/// keeps it: a daemon that stops waiting for a build has not stopped it.
struct RemoteRecord(PathBuf);

impl RemoteRecord {
    /// `None` when it cannot be written: the build then runs unrecorded.
    fn new(log: &Path, pid_file: &str) -> Option<Self> {
        let path = remote_record_path(log);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok()?;
        }
        std::fs::write(&path, pid_file).ok()?;
        Some(Self(path))
    }

    fn forget(self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[async_trait]
impl RemoteBuildRunner for SshRemoteRunner {
    /// Stops the remote group a dead daemon's build left running, as a cancel does: TERM,
    /// then KILL once the grace period passes, then removes the pid file. Forgets the record,
    /// unless the host could not be reached: the next daemon then tries again.
    async fn reap(&self, log: &Path) -> Result<usize, PortError> {
        let record = remote_record_path(log);
        let pid_file = match std::fs::read_to_string(&record) {
            Ok(p) => p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => {
                return Err(PortError::internal(format!(
                    "cannot read {}: {e}",
                    record.display()
                )));
            }
        };
        // Only a pid file this runner names: `<root>/<project>/<job>/pid`.
        let root = format!("{}/", self.host.root.trim_end_matches('/'));
        if !pid_file.starts_with(&root) || !pid_file.ends_with("/pid") {
            let _ = std::fs::remove_file(&record);
            return Ok(0);
        }
        let k = self.host.kill_grace;
        let grace = (k.as_secs() + u64::from(k.subsec_nanos() > 0)).max(1);
        let p = quote(&pid_file);
        // As in `watch`: no `--` before the group (dash's `kill`).
        let script = format!(
            "p=$(cat {p} 2>/dev/null) && kill -TERM -\"$p\" 2>/dev/null && {{ i=0; \
             while kill -0 -\"$p\" 2>/dev/null && [ $i -lt {grace} ]; do sleep 1; i=$((i+1)); done; \
             kill -KILL -\"$p\" 2>/dev/null; echo stopped; }}; rm -f -- {p}; true"
        );
        let out = self
            .ssh_cmd(&script, SHORT_TIMEOUT + self.host.kill_grace)?
            .output()
            .await?;
        if !out.success() {
            return Err(PortError::new(
                PortErrorKind::Unavailable,
                failure(
                    &format!("cannot stop a leftover build on `{}`", self.host.name),
                    out.code,
                    &out.stderr,
                ),
            ));
        }
        let _ = std::fs::remove_file(&record);
        Ok(usize::from(out.stdout.lines().any(|l| l == "stopped")))
    }

    async fn start(&self, stage: &RemoteStage) -> Result<StartedRemoteBuild, PortError> {
        if !stage.source_root.is_dir() {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("{} does not exist", stage.source_root.display()),
            ));
        }
        let job_dir = self.job_dir(stage);
        let source = format!("{job_dir}/source");
        let rel = path_str(&stage.rel_cwd, "working directory")?;
        let cwd = if rel.is_empty() {
            source.clone()
        } else {
            format!("{source}/{rel}")
        };
        let pid_file = format!("{job_dir}/pid");

        // 1. Make the job's directory (this also opens the shared connection).
        self.ssh_ok(
            &format!("mkdir -p -- {}", quote(&source)),
            "cannot prepare the build",
        )
        .await?;

        // 2. Copy the tree. `-s` passes paths without the remote shell reading them.
        let mut args = vec![
            "-az".to_string(),
            "--delete".to_string(),
            "-s".to_string(),
            "-e".to_string(),
            self.rsync_shell()?,
        ];
        args.extend(self.host.excludes.iter().map(|e| format!("--exclude={e}")));
        args.push(format!("{}/", path_str(&stage.source_root, "source")?));
        args.push(format!("{}:{source}/", self.host.host));
        self.rsync(args, "cannot copy the source to").await?;

        // 3. Run it. From here the command runs: errors are its outcome, not start errors.
        let (out, err) = Self::open_log(&stage.log)?;
        let child = tokio::process::Command::new(&self.host.ssh)
            .args(self.ssh_args(&self.run_script(&cwd, &pid_file, &stage.command))?)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    PortError::new(
                        PortErrorKind::Missing,
                        "`ssh` is not installed or not on PATH",
                    )
                } else {
                    PortError::internal(format!("cannot start ssh: {e}"))
                }
            })?;
        let build = self.watch(child, &pid_file, &stage.log)?;
        Ok(StartedRemoteBuild { build, source })
    }

    async fn fetch_artifacts(
        &self,
        source: &str,
        destination: &Path,
        paths: &[PathBuf],
    ) -> Result<(), PortError> {
        if !destination.is_dir() {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("{} is not an existing directory", destination.display()),
            ));
        }
        let dest = path_str(destination, "destination")?;
        let mut checked = Vec::with_capacity(paths.len());
        for path in paths {
            let text = path_str(path, "artifact path")?;
            let clean = validate_artifact_path(text)
                .map_err(|e| PortError::new(PortErrorKind::Invalid, e.to_string()))?;
            checked.push(path_str(&clean, "artifact path")?.to_string());
        }
        // Resolve every path on the host (following symlinks) and refuse any outside the tree.
        let checks: Vec<String> = checked
            .iter()
            .map(|p| {
                format!(
                    "r=$(realpath -e -- {}) || exit 1; \
                     case \"$r\" in \"$root\"|\"$root\"/*) ;; *) echo {} >&2; exit {ESCAPES} ;; esac",
                    quote(p),
                    quote(p),
                )
            })
            .collect();
        let script = format!(
            "cd {} && root=$(pwd -P) && {}",
            quote(source),
            checks.join("; ")
        );
        let out = self.ssh_cmd(&script, SHORT_TIMEOUT)?.output().await?;
        match out.code {
            Some(0) => {}
            Some(ESCAPES) => {
                return Err(PortError::new(
                    PortErrorKind::Invalid,
                    format!(
                        "artifact `{}` resolves outside the build's source tree",
                        out.stderr.trim()
                    ),
                ));
            }
            code => {
                return Err(PortError::new(
                    PortErrorKind::Unavailable,
                    failure(
                        &format!("cannot find the artifacts on `{}`", self.host.name),
                        code,
                        &out.stderr,
                    ),
                ));
            }
        }
        // `-R` with `/./` keeps each path's layout below the destination; `--safe-links`
        // skips symlinks inside a copied directory that point out of it.
        let args = vec![
            "-az".to_string(),
            "-R".to_string(),
            "-s".to_string(),
            "--safe-links".to_string(),
            "-e".to_string(),
            self.rsync_shell()?,
        ];
        for path in &checked {
            let mut one = args.clone();
            one.push(format!("{}:{source}/./{path}", self.host.host));
            one.push(format!("{dest}/"));
            self.rsync(one, "cannot fetch artifacts from").await?;
        }
        Ok(())
    }
}
